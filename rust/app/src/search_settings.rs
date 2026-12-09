//! Instance-wide semantic search settings edited from the administration page.
//! Configuration-file search settings take precedence over these values.
use axum::{
    Json, Router,
    extract::{Path as UrlPath, State},
    http::HeaderMap,
    routing::{delete, get, post},
};
use sea_orm::{DatabaseConnection, EntityTrait, Set, entity::prelude::*, sea_query::OnConflict};
use serde::{Deserialize, Serialize};

use crate::{
    App, db,
    error::{Error, Result as AppResult},
    gists::{
        Download, EmbeddingConfig,
        models::{self, LocalModel, ModelSource},
    },
    plugins::administrator,
};

pub(crate) const INSTANCE: i32 = 1;
pub(crate) const REVISION_INITIAL: &str = "0";
const DEFAULT_MIN_SIMILARITY: f64 = 0.35;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "search_settings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i32,
    /// `auto`, `ollama`, `local`, `provider` or `off`.
    pub backend: String,
    pub ollama_url: Option<String>,
    pub ollama_model: Option<String>,
    /// `minilm` or `qwen3`.
    pub local_model: String,
    /// `huggingface` or `modelscope`.
    pub model_source: String,
    pub embed_private: bool,
    pub revision: String,
    /// Embedding model used with the shared AI configuration (`provider` backend).
    pub ai_model: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}
impl ActiveModelBehavior for ActiveModel {}

pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    db::create_table(db, Entity).await?;
    Entity::insert(ActiveModel {
        id: Set(INSTANCE),
        backend: Set("auto".into()),
        ollama_url: Set(None),
        ollama_model: Set(None),
        local_model: Set("minilm".into()),
        model_source: Set("huggingface".into()),
        embed_private: Set(false),
        revision: Set(REVISION_INITIAL.into()),
        ai_model: Set(None),
    })
    .on_conflict(OnConflict::column(Column::Id).do_nothing().to_owned())
    .do_nothing()
    .exec(db)
    .await?;
    Ok(())
}

pub(crate) async fn current(db: &DatabaseConnection) -> anyhow::Result<Model> {
    Entity::find_by_id(INSTANCE)
        .one(db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("search settings row is missing"))
}

/// The effective backend: configuration file first, then the saved settings.
/// `auto` without file configuration keeps semantic search off, so nothing downloads unasked.
pub(crate) fn resolve(
    app_config: &crate::config::Config,
    saved: &Model,
    ai: &crate::ai_settings::Model,
) -> anyhow::Result<Option<EmbeddingConfig>> {
    if let Some(file) = &app_config.search_embeddings {
        return Ok(Some(file.clone()));
    }
    let semantic = match saved.backend.as_str() {
        "local" => Some(EmbeddingConfig::local(
            LocalModel::parse(&saved.local_model)?,
            ModelSource::parse(&saved.model_source)?,
            &app_config.data_dir,
            saved.embed_private,
            DEFAULT_MIN_SIMILARITY,
        )),
        "ollama" => match (&saved.ollama_url, &saved.ollama_model) {
            (Some(url), Some(model)) => Some(EmbeddingConfig::ollama(
                url,
                model.clone(),
                None,
                saved.embed_private,
                DEFAULT_MIN_SIMILARITY,
            )?),
            _ => None,
        },
        "provider" => match (
            crate::ai_settings::provider(app_config, ai)?,
            &saved.ai_model,
        ) {
            (Some(provider), Some(model)) => Some(EmbeddingConfig::provider(
                &provider.name,
                provider.base_url,
                provider.api_key,
                model.clone(),
                saved.embed_private,
                DEFAULT_MIN_SIMILARITY,
            )?),
            _ => None,
        },
        "auto" => {
            // With an assistant configured, the saved AI provider also gives
            // ordinary code search a semantic backend. The embedding model is
            // explicit: reusing the chat model would silently reindex on every
            // model change and would not all providers expose embeddings.
            match (
                crate::ai_settings::provider(app_config, ai)?,
                &saved.ai_model,
            ) {
                (Some(provider), Some(model))
                    if crate::gists::supports_embeddings(&provider.name)
                        && !model.trim().is_empty() =>
                {
                    Some(EmbeddingConfig::provider(
                        &provider.name,
                        provider.base_url,
                        provider.api_key,
                        model.clone(),
                        false,
                        DEFAULT_MIN_SIMILARITY,
                    )?)
                }
                _ => None,
            }
        }
        _ => None,
    };
    Ok(semantic)
}

/// Applies saved settings at startup. A bad row degrades to keyword search.
pub(crate) async fn apply(app: &App) -> anyhow::Result<()> {
    let saved = current(&app.db).await?;
    let ai = crate::ai_settings::current(&app.db).await?;
    match resolve(&app.config, &saved, &ai) {
        Ok(config) => app.search.reconfigure(config)?,
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "ignoring invalid search settings")
        }
    }
    Ok(())
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/admin/search", get(show).put(update))
        .route("/api/admin/search/model/install", post(install))
        .route("/api/admin/search/models/{model}", delete(remove))
}

#[derive(Serialize)]
struct ModelStatus {
    id: &'static str,
    label: &'static str,
    dimension: usize,
    total_bytes: u64,
    downloaded_bytes: u64,
    installed: bool,
}

#[derive(Serialize)]
struct View {
    backend: String,
    ollama_url: Option<String>,
    ollama_model: Option<String>,
    local_model: String,
    model_source: String,
    embed_private: bool,
    revision: String,
    /// True when the configuration file pins the search backend.
    managed: bool,
    download: Option<Download>,
    models: Vec<ModelStatus>,
    ai_model: Option<String>,
    /// Provider chosen in the shared AI configuration, if any.
    ai_provider: Option<String>,
}

async fn view(app: &App, saved: Model) -> AppResult<View> {
    let root = app.config.data_dir.join("models");
    let mut statuses = Vec::new();
    for model in [LocalModel::Minilm, LocalModel::Qwen3] {
        let package = models::package(model);
        statuses.push(ModelStatus {
            id: model.id(),
            label: package.label,
            dimension: package.dimension,
            total_bytes: package.total_bytes(),
            downloaded_bytes: package.downloaded_bytes(&root).await?,
            installed: package.installed(&root).await?,
        });
    }
    Ok(View {
        backend: saved.backend,
        ollama_url: saved.ollama_url,
        ollama_model: saved.ollama_model,
        local_model: saved.local_model,
        model_source: saved.model_source,
        embed_private: saved.embed_private,
        revision: saved.revision,
        managed: app.config.search_embeddings.is_some(),
        download: app.search.download().filter(|d| !d.state.is_empty()),
        models: statuses,
        ai_model: saved.ai_model,
        ai_provider: crate::ai_settings::current(&app.db).await?.provider,
    })
}

async fn show(State(app): State<App>, headers: HeaderMap) -> AppResult<Json<View>> {
    administrator(&app, &headers).await?;
    let saved = current(&app.db).await?;
    Ok(Json(view(&app, saved).await?))
}

#[derive(Deserialize)]
struct Update {
    backend: String,
    ollama_url: Option<String>,
    ollama_model: Option<String>,
    local_model: String,
    model_source: String,
    embed_private: bool,
    revision: String,
    #[serde(default)]
    ai_model: Option<String>,
}

fn trimmed(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

async fn update(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Update>,
) -> AppResult<Json<View>> {
    administrator(&app, &headers).await?;
    if !matches!(
        input.backend.as_str(),
        "auto" | "ollama" | "local" | "provider" | "off"
    ) || LocalModel::parse(&input.local_model).is_err()
        || ModelSource::parse(&input.model_source).is_err()
    {
        return Err(Error::bad("Unsupported search settings"));
    }
    let _guard = app.writer.lock().await;
    let saved = current(&app.db).await?;
    if saved.revision != input.revision {
        return Err(Error::bad(
            "Search settings changed elsewhere. Reload and try again.",
        ));
    }
    let ai = crate::ai_settings::current(&app.db).await?;
    if input.backend == "provider"
        && (ai.provider.is_none() || trimmed(input.ai_model.clone()).is_none())
    {
        return Err(Error::bad(
            "Set up the AI configuration first and enter the embedding model",
        ));
    }
    let next = Model {
        id: INSTANCE,
        ai_model: trimmed(input.ai_model),
        backend: input.backend,
        ollama_url: trimmed(input.ollama_url),
        ollama_model: trimmed(input.ollama_model),
        local_model: input.local_model,
        model_source: input.model_source,
        embed_private: input.embed_private,
        revision: (saved.revision.parse::<u64>().unwrap_or(0) + 1).to_string(),
    };
    if next.backend == "ollama" && (next.ollama_url.is_none() || next.ollama_model.is_none()) {
        return Err(Error::bad("Enter the Ollama address and model"));
    }
    // Validate before persisting so a bad URL never reaches the database.
    let resolved = resolve(&app.config, &next, &ai).map_err(|e| Error::bad(format!("{e:#}")))?;
    Entity::update(ActiveModel {
        id: sea_orm::ActiveValue::Unchanged(INSTANCE),
        backend: Set(next.backend.clone()),
        ollama_url: Set(next.ollama_url.clone()),
        ollama_model: Set(next.ollama_model.clone()),
        local_model: Set(next.local_model.clone()),
        model_source: Set(next.model_source.clone()),
        embed_private: Set(next.embed_private),
        revision: Set(next.revision.clone()),
        ai_model: Set(next.ai_model.clone()),
    })
    .exec(&app.db)
    .await?;
    if app.config.search_embeddings.is_none() {
        app.search.reconfigure(resolved)?;
    }
    Ok(Json(view(&app, next).await?))
}

async fn remove(
    State(app): State<App>,
    headers: HeaderMap,
    UrlPath(model): UrlPath<String>,
) -> AppResult<Json<View>> {
    administrator(&app, &headers).await?;
    let model = LocalModel::parse(&model).map_err(|_| Error::bad("Unknown model"))?;
    let _guard = app.writer.lock().await;
    let saved = current(&app.db).await?;
    // Drop the backend first so no search holds the files open, then restore it.
    let ai = crate::ai_settings::current(&app.db).await?;
    let config = resolve(&app.config, &saved, &ai).ok().flatten();
    app.search.reconfigure(None)?;
    let result = models::package(model)
        .remove(&app.config.data_dir.join("models"))
        .await;
    app.search.reconfigure(config)?;
    result?;
    let saved = current(&app.db).await?;
    Ok(Json(view(&app, saved).await?))
}

#[derive(Deserialize)]
struct Install {
    #[serde(default)]
    backend: Option<String>,
    #[serde(default)]
    local_model: Option<String>,
    #[serde(default)]
    model_source: Option<String>,
}

async fn install(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Install>,
) -> AppResult<Json<View>> {
    administrator(&app, &headers).await?;
    let _guard = app.writer.lock().await;
    let saved = current(&app.db).await?;
    if app.config.search_embeddings.is_some() {
        return Err(Error::bad(
            "The configuration file sets the search backend. Edit it there and restart Nibble.",
        ));
    }
    let backend = input.backend.as_deref().unwrap_or(&saved.backend);
    let model = LocalModel::parse(input.local_model.as_deref().unwrap_or(&saved.local_model))
        .map_err(|error| Error::bad(format!("{error:#}")))?;
    let source = ModelSource::parse(input.model_source.as_deref().unwrap_or(&saved.model_source))
        .map_err(|error| Error::bad(format!("{error:#}")))?;
    if backend == "local" {
        let ai = crate::ai_settings::current(&app.db).await?;
        let next = Model {
            local_model: model.id().to_owned(),
            model_source: source.id().to_owned(),
            ..saved.clone()
        };
        let resolved =
            resolve(&app.config, &next, &ai).map_err(|error| Error::bad(format!("{error:#}")))?;
        app.search.reconfigure(resolved)?;
        Entity::update(ActiveModel {
            id: sea_orm::ActiveValue::Unchanged(INSTANCE),
            local_model: Set(next.local_model.clone()),
            model_source: Set(next.model_source.clone()),
            ..Default::default()
        })
        .exec(&app.db)
        .await?;
    }
    app.search.ensure_active_model_installed().await?;
    let saved = current(&app.db).await?;
    Ok(Json(view(&app, saved).await?))
}
