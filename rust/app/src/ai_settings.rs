//! Instance-wide AI provider configuration shared by every AI feature (search embeddings first).
//! The API key is stored sealed with AES-GCM and is never returned to the browser.
use axum::{
    Json, Router,
    extract::{Query, State},
    http::HeaderMap,
    routing::get,
};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, EntityTrait, QuerySelect, Set,
    entity::prelude::*,
    sea_query::{ColumnDef, OnConflict, Table},
};
use serde::{Deserialize, Serialize};

use crate::{
    App, db,
    error::{Error, Result as AppResult},
    gists::{EMBEDDING_PROVIDERS, KEYLESS_PROVIDERS},
    plugins::administrator,
};

const INSTANCE: i32 = 1;
const KEY_BINDING: &str = "nibble:ai-provider-key:v1:instance";
const MAX_MODEL_BYTES: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "ai_settings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i32,
    /// aimux provider name; `None` means AI is not configured.
    pub provider: Option<String>,
    pub base_url: Option<String>,
    /// AES-GCM sealed API key, bound to [`KEY_BINDING`].
    pub api_key: Option<String>,
    /// Preferred model id for features that do not name one themselves.
    pub model: Option<String>,
    pub revision: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}
impl ActiveModelBehavior for ActiveModel {}

/// Decrypted provider settings for use by AI features.
pub(crate) struct Provider {
    pub(crate) name: String,
    pub(crate) base_url: Option<String>,
    pub(crate) api_key: Option<String>,
}

pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    db::create_table(db, Entity).await?;
    Entity::insert(ActiveModel {
        id: Set(INSTANCE),
        provider: Set(None),
        base_url: Set(None),
        api_key: Set(None),
        model: Set(None),
        revision: Set("0".into()),
    })
    .on_conflict(OnConflict::column(Column::Id).do_nothing().to_owned())
    .do_nothing()
    .exec(db)
    .await?;
    Ok(())
}

/// Adds the `model` column to installations created before model selection existed.
pub(crate) async fn migrate_model(db: &DatabaseConnection) -> anyhow::Result<()> {
    db::create_table(db, Entity).await?;
    async fn check(db: &DatabaseConnection) -> Result<(), sea_orm::DbErr> {
        Entity::find()
            .select_only()
            .column(Column::Model)
            .filter(Column::Id.is_null())
            .into_tuple::<Option<String>>()
            .one(db)
            .await?;
        Ok(())
    }
    if check(db).await.is_ok() {
        return Ok(());
    }
    let mut alter = Table::alter();
    alter
        .table(Entity)
        .add_column(ColumnDef::new(Column::Model).string().null());
    if let Err(error) = db.execute(db.get_database_backend().build(&alter)).await {
        // Another process may have installed the column after the first check.
        check(db).await.map_err(|_| error)?;
    }
    Ok(())
}

pub(crate) async fn current(db: &DatabaseConnection) -> anyhow::Result<Model> {
    Entity::find_by_id(INSTANCE)
        .one(db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("AI settings row is missing"))
}

/// The configured provider with its key decrypted, or `None` when AI is not set up.
pub(crate) fn provider(
    app_config: &crate::config::Config,
    saved: &Model,
) -> anyhow::Result<Option<Provider>> {
    let Some(name) = saved.provider.clone() else {
        return Ok(None);
    };
    let api_key = saved
        .api_key
        .as_deref()
        .map(|value| crate::secrets::decrypt(&app_config.key, KEY_BINDING, value))
        .transpose()
        .map_err(|_| anyhow::anyhow!("the saved AI provider key cannot be decrypted"))?;
    Ok(Some(Provider {
        name,
        base_url: saved.base_url.clone(),
        api_key,
    }))
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/admin/ai", get(show).put(update))
        .route("/api/admin/ai/models", get(models))
}

#[derive(Serialize)]
struct ProviderOption {
    id: &'static str,
    requires_key: bool,
}

#[derive(Serialize)]
struct View {
    provider: Option<String>,
    base_url: Option<String>,
    /// Whether a sealed key is stored; the key itself is never returned.
    has_key: bool,
    model: Option<String>,
    revision: String,
    providers: Vec<ProviderOption>,
}

fn view(saved: Model) -> View {
    View {
        has_key: saved.api_key.is_some(),
        provider: saved.provider,
        base_url: saved.base_url,
        model: saved.model,
        revision: saved.revision,
        providers: EMBEDDING_PROVIDERS
            .iter()
            .map(|id| ProviderOption {
                id,
                requires_key: !KEYLESS_PROVIDERS.contains(id),
            })
            .collect(),
    }
}

async fn show(State(app): State<App>, headers: HeaderMap) -> AppResult<Json<View>> {
    administrator(&app, &headers).await?;
    Ok(Json(view(current(&app.db).await?)))
}

#[derive(Serialize)]
struct ModelOption {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    owned_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    created: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<u64>,
}

#[derive(Serialize)]
struct ModelList {
    provider: String,
    models: Vec<ModelOption>,
}

#[derive(Deserialize, Default)]
struct ModelQuery {
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
}

fn trimmed(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// Coarse provider failures only: never surface keys, addresses or response bodies.
fn model_error(error: &aimux_core::error::AiMuxError) -> Error {
    match error.status_code() {
        Some(401 | 403) => Error::bad("The AI provider rejected the API key"),
        Some(429) => Error::bad("The AI provider rate limit was reached"),
        Some(_) => Error::upstream("The AI provider returned an error"),
        None => Error::upstream("The AI provider is unreachable"),
    }
}

async fn models(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<ModelQuery>,
) -> AppResult<Json<ModelList>> {
    administrator(&app, &headers).await?;
    let saved = current(&app.db).await?;
    let name = trimmed(query.provider)
        .map(|value| value.to_lowercase())
        .or_else(|| saved.provider.clone())
        .ok_or_else(|| Error::bad("Choose an AI provider first"))?;
    if !EMBEDDING_PROVIDERS.contains(&name.as_str()) {
        return Err(Error::bad("Unsupported AI provider"));
    }
    let base_url = trimmed(query.base_url).or_else(|| saved.base_url.clone());
    if let Some(url) = &base_url {
        let parsed = url::Url::parse(url).map_err(|_| Error::bad("Invalid AI provider address"))?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(Error::bad(
                "The AI provider address must be an HTTP or HTTPS URL",
            ));
        }
    }
    // The saved key only applies to the address and provider it was stored for.
    let same_target =
        saved.provider.as_deref() == Some(name.as_str()) && saved.base_url == base_url;
    let api_key = if same_target {
        crate::ai_settings::provider(&app.config, &saved)?.and_then(|value| value.api_key)
    } else {
        None
    };
    let api_key = api_key.or_else(|| KEYLESS_PROVIDERS.contains(&name.as_str()).then(String::new));
    let provider = aimux_providers::create_provider(
        &name,
        aimux_providers::PresetSettings {
            api_key: api_key.map(Into::into),
            base_url,
            ..Default::default()
        },
    )
    .map_err(|_| Error::bad("Unsupported AI provider"))?;
    let discovery = provider.discovery().ok_or_else(|| {
        Error::bad("This AI provider does not publish a model list. Enter the model name.")
    })?;
    let listed = discovery
        .list_models()
        .await
        .map_err(|error| model_error(&error))?;
    let mut models: Vec<ModelOption> = listed
        .into_iter()
        .filter(|model| !model.id.trim().is_empty() && model.id.len() <= MAX_MODEL_BYTES)
        .map(|model| ModelOption {
            owned_by: model.owned_by,
            created: model.created,
            context: model.limits.as_ref().and_then(|limits| limits.context),
            output: model.limits.as_ref().and_then(|limits| limits.output),
            id: model.id,
        })
        .collect();
    models.sort_by(|left, right| left.id.cmp(&right.id));
    models.dedup_by(|left, right| left.id == right.id);
    Ok(Json(ModelList {
        provider: name,
        models,
    }))
}

#[derive(Deserialize)]
struct Update {
    provider: Option<String>,
    base_url: Option<String>,
    /// A new key; empty keeps the saved one for the same provider and address.
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    clear_key: bool,
    #[serde(default)]
    model: Option<String>,
    revision: String,
}

async fn update(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Update>,
) -> AppResult<Json<View>> {
    administrator(&app, &headers).await?;
    let provider = trimmed(input.provider).map(|p| p.to_lowercase());
    if provider
        .as_deref()
        .is_some_and(|p| !EMBEDDING_PROVIDERS.contains(&p))
    {
        return Err(Error::bad("Unsupported AI provider"));
    }
    let base_url = trimmed(input.base_url);
    if let Some(url) = &base_url {
        let parsed = url::Url::parse(url).map_err(|_| Error::bad("Invalid AI provider address"))?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(Error::bad(
                "The AI provider address must be an HTTP or HTTPS URL",
            ));
        }
    }
    let new_key = trimmed(input.api_key);
    if new_key.as_ref().is_some_and(|k| k.len() > 8192) {
        return Err(Error::bad("API key is too long"));
    }
    let model = trimmed(input.model);
    if model
        .as_ref()
        .is_some_and(|value| value.len() > MAX_MODEL_BYTES)
    {
        return Err(Error::bad("Model name is too long"));
    }
    if provider.is_none() && model.is_some() {
        return Err(Error::bad("Choose an AI provider before naming a model"));
    }
    let _guard = app.writer.lock().await;
    let saved = current(&app.db).await?;
    if saved.revision != input.revision {
        return Err(Error::bad(
            "AI settings changed elsewhere. Reload and try again.",
        ));
    }
    let api_key = match new_key {
        Some(key) => Some(
            crate::secrets::encrypt(&app.config.key, KEY_BINDING, &key)
                .map_err(|_| Error::bad("The AI provider key cannot be encrypted"))?,
        ),
        None if input.clear_key || provider.is_none() => None,
        None if saved.provider == provider && saved.base_url == base_url => saved.api_key.clone(),
        None => None,
    };
    if let Some(name) = &provider
        && api_key.is_none()
        && !KEYLESS_PROVIDERS.contains(&name.as_str())
    {
        return Err(Error::bad("Enter the API key for this provider"));
    }
    let next = Model {
        id: INSTANCE,
        provider,
        base_url,
        api_key,
        model,
        revision: (saved.revision.parse::<u64>().unwrap_or(0) + 1).to_string(),
    };
    Entity::update(ActiveModel {
        id: sea_orm::ActiveValue::Unchanged(INSTANCE),
        provider: Set(next.provider.clone()),
        base_url: Set(next.base_url.clone()),
        api_key: Set(next.api_key.clone()),
        model: Set(next.model.clone()),
        revision: Set(next.revision.clone()),
    })
    .exec(&app.db)
    .await?;
    drop(_guard);
    // Search may depend on this provider; re-apply so it picks up the change.
    if let Err(error) = crate::search_settings::apply(&app).await {
        tracing::warn!(error = %format!("{error:#}"), "re-applying search settings after AI change failed");
    }
    Ok(Json(view(next)))
}
