mod discovery;
mod search;

pub(crate) use search::{
    Download, EMBEDDING_PROVIDERS, EmbeddingConfig, KEYLESS_PROVIDERS, Search, models,
    supports_embeddings,
};

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, QueryTrait, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    App,
    auth::{self, User},
    db::{self, account, comment, gist, github_link, star},
    error::{Error, Result},
    git::GitStore,
};

const PAGE_SIZE: usize = 24;
pub(crate) const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;
const SEARCH_BYTES: usize = 48 * 1024;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Visibility {
    #[default]
    Public,
    Unlisted,
    Private,
}

impl Visibility {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Unlisted => "unlisted",
            Self::Private => "private",
        }
    }

    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "public" => Self::Public,
            "unlisted" => Self::Unlisted,
            _ => Self::Private,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct Edit {
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) visibility: Visibility,
    #[serde(default)]
    pub(crate) topics: Vec<String>,
    pub(crate) files: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) message: String,
    pub(crate) archived: Option<bool>,
    pub(crate) revision: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) expires_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Pending {
    edit: Edit,
    author: String,
    fork: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fork_revision: Option<String>,
    #[serde(default)]
    files: IntentFiles,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum IntentFiles {
    #[default]
    Replace,
    Keep,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IntentRun {
    FirstAttempt,
    Resume,
}

/// A validated compatibility edit against the row used to merge the file patch.
#[derive(Debug, Default)]
pub(crate) struct CompatPatch {
    pub(crate) title: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) visibility: Option<Visibility>,
    pub(crate) files: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Summary {
    id: String,
    title: String,
    description: String,
    visibility: String,
    topics: Vec<String>,
    owner: String,
    owner_display_name: String,
    owner_profile_visible: bool,
    updated_at: String,
    created_at: String,
    archived: bool,
    history_enabled: bool,
    stars: u64,
    forks: u64,
    file_count: i32,
    preview_filename: String,
    preview: String,
    starred: bool,
    github_id: Option<String>,
    revision: String,
    version: String,
    clone_url: String,
    named_path: Option<String>,
    ssh_url: Option<String>,
    expires_at: Option<String>,
    fork_of: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    matches: Vec<search::Match>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Gist {
    #[serde(flatten)]
    summary: Summary,
    pub(crate) files: BTreeMap<String, String>,
    binary_files: Vec<String>,
}

#[derive(Deserialize)]
struct ListQuery {
    scope: Option<String>,
    query: Option<String>,
    topic: Option<String>,
    owner: Option<String>,
    page: Option<usize>,
    user: Option<String>,
    order: Option<String>,
    sort: Option<String>,
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/gists", get(list).post(create))
        .route("/api/gists/public", get(list_public))
        .route("/api/gists/starred", get(list_starred))
        .route("/api/gists/liked", get(list_starred))
        .route("/api/gists/forked", get(list_forked))
        .route(
            "/api/gists/{id}",
            get(get_gist).patch(update).delete(remove),
        )
        .route("/api/gists/{id}/commits", get(commits))
        .route("/api/gists/{id}/history", put(update_history))
        .route("/api/gists/{id}/revisions/{sha}", get(revision))
        .route("/api/gists/{id}/archive", get(archive))
        .route("/api/gists/{id}/raw/{*file}", get(raw))
        .route("/api/gists/{id}/files/{revision}/{*file}", get(raw_compat))
        .route("/api/gists/{id}/star", get(status_star).put(toggle_star))
        .route("/api/gists/{id}/like", get(status_star).put(toggle_star))
        .route("/api/gists/{id}/forks", get(forks).post(fork))
        .merge(discovery::routes())
        .route(
            "/api/gists/{id}/comments",
            get(list_comments).post(write_comment),
        )
        .route(
            "/api/gists/{id}/comments/{comment}",
            get(read_comment).patch(edit_comment).delete(delete_comment),
        )
        .route("/api/admin/registration", put(registration))
        .route("/api/admin/users", get(users))
        .route("/api/admin/gists", get(admin_gists))
        .route("/api/admin/reconcile", post(admin_reconcile))
        .layer(DefaultBodyLimit::max(MAX_TEXT_BYTES + 64 * 1024))
}

pub(crate) async fn git_call<T, F>(app: &App, operation: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&GitStore) -> anyhow::Result<T> + Send + 'static,
{
    let git = app.git.clone();
    Ok(tokio::task::spawn_blocking(move || operation(&git)).await??)
}

fn normalize(mut edit: Edit, allow_empty_files: bool) -> Result<Edit> {
    edit.title = edit.title.trim().into();
    edit.description = edit.description.trim().into();
    edit.message = edit.message.trim().into();
    if edit.title.len() > 240 || edit.description.len() > 16_000 || edit.message.len() > 1000 {
        return Err(Error::bad(
            "The title, description or commit message is too long",
        ));
    }
    if (!allow_empty_files && edit.files.is_empty())
        || edit.files.values().any(|text| text.contains('\0'))
        || edit.files.len() > 100
        || edit.files.values().map(String::len).sum::<usize>() > MAX_TEXT_BYTES
    {
        return Err(Error::bad(
            "Use 1–100 files and keep their total size under 2 MiB",
        ));
    }
    for name in edit.files.keys() {
        if name.len() > 240
            || name.split('/').any(|part| {
                part.is_empty()
                    || part == "."
                    || part == ".."
                    || part.eq_ignore_ascii_case(".git")
                    || part.ends_with(['.', ' '])
                    || part.chars().any(|ch| {
                        ch.is_control()
                            || matches!(ch, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                    })
            })
        {
            return Err(Error::bad("Use valid relative paths for file names"));
        }
    }
    if edit.title.is_empty() {
        edit.title = edit
            .files
            .first_key_value()
            .map_or("Untitled snippet", |(name, _)| name)
            .into();
    }
    edit.topics.retain(|topic| !topic.trim().is_empty());
    for topic in &mut edit.topics {
        *topic = topic.trim().to_lowercase();
        if topic.len() > 35
            || !topic
                .chars()
                .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_')
        {
            return Err(Error::bad(
                "Use letters, numbers, dashes or underscores in topics",
            ));
        }
    }
    edit.topics.sort_unstable();
    edit.topics.dedup();
    if edit.topics.len() > 20 {
        return Err(Error::bad("Use up to 20 topics"));
    }
    if let Some(expires_at) = &mut edit.expires_at {
        *expires_at = chrono::DateTime::parse_from_rfc3339(expires_at)
            .map_err(|_| Error::bad("Use an RFC 3339 expiry date"))?
            .with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    }
    Ok(edit)
}

pub(crate) async fn model(app: &App, id: &str) -> Result<gist::Model> {
    let row = gist::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .ok_or_else(Error::missing)?;
    if row.deleted_at.is_some() || row.expires_at.as_ref().is_some_and(|t| *t <= db::now()) {
        return Err(Error::missing());
    }
    Ok(row)
}

pub(crate) async fn can_read(app: &App, user: Option<&User>, row: &gist::Model) -> Result<()> {
    if let Some(user) = user {
        user.allow("read")?;
    }
    let require_login = auth::gists_policy(app).await?;
    if require_login && user.is_none() {
        return Err(Error::unauthenticated());
    }
    if row.visibility == "private" && !user.is_some_and(|user| user.is_owner(&row.owner_id)) {
        return Err(Error::missing());
    }
    if row.revision.is_none() {
        return Err(Error::missing());
    }
    Ok(())
}

/// Resolves old and canonical Git names to the stable Web route after checking visibility.
pub(crate) async fn named_http(
    State(app): State<App>,
    Path((owner, repo)): Path<(String, String)>,
    request: Request,
) -> Response {
    if !request.uri().path().starts_with("/gists/by-name/")
        && matches!(
            owner.as_str(),
            "api" | "assets" | "embed" | "git" | "gists" | "library" | "settings"
        )
    {
        return crate::frontend(request).await;
    }
    let (parts, _) = request.into_parts();
    let redirect = async {
        let owner = auth::names::resolve(&app.db, &owner)
            .await?
            .ok_or_else(Error::missing)?;
        let row = crate::transport::resolve_repository(&app, &owner.id, &repo)
            .await?
            .ok_or_else(Error::missing)?;
        let row = model(&app, &row.id).await?;
        let user = auth::current(&app, &parts.headers).await?;
        can_read(&app, user.as_ref(), &row).await?;
        let mut target = format!("/gists/{}", row.id);
        if let Some(query) = parts.uri.query() {
            target.push('?');
            target.push_str(query);
        }
        Ok::<_, Error>(
            (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, target)]).into_response(),
        )
    }
    .await;
    let mut response = redirect.unwrap_or_else(IntoResponse::into_response);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

pub(crate) fn can_write(user: &User, row: &gist::Model) -> Result<()> {
    user.allow("write")?;
    if user.is_owner(&row.owner_id) {
        Ok(())
    } else {
        Err(Error::missing())
    }
}

async fn active_row(app: &App, id: &str, user: Option<&User>) -> Result<gist::Model> {
    let row = model(app, id).await?;
    can_read(app, user, &row).await?;
    Ok(row)
}

pub(crate) fn query_visible() -> Condition {
    Condition::all()
        .add(gist::Column::DeletedAt.is_null())
        .add(gist::Column::Revision.is_not_null())
        .add(
            Condition::any()
                .add(gist::Column::ExpiresAt.is_null())
                .add(gist::Column::ExpiresAt.gt(db::now())),
        )
}

pub(crate) fn public_listing() -> Condition {
    Condition::all()
        .add(gist::Column::Visibility.eq("public"))
        .add(gist::Column::Archived.eq(false))
}

pub(crate) fn public_owners() -> sea_orm::sea_query::SelectStatement {
    gist::Entity::find()
        .select_only()
        .column(gist::Column::OwnerId)
        .filter(query_visible())
        .filter(public_listing())
        .into_query()
}

pub(crate) async fn can_show_owner(
    app: &App,
    viewer: Option<&User>,
    owner_id: &str,
) -> std::result::Result<bool, sea_orm::DbErr> {
    if viewer.is_some_and(|user| user.id == owner_id || user.admin) {
        return Ok(true);
    }
    gist::Entity::find()
        .filter(gist::Column::OwnerId.eq(owner_id))
        .filter(query_visible())
        .filter(public_listing())
        .select_only()
        .column(gist::Column::Id)
        .into_tuple::<String>()
        .one(&app.db)
        .await
        .map(|row| row.is_some())
}

fn origin(app: &App, headers: &HeaderMap) -> String {
    if let Some(url) = &app.config.external_url {
        return url.origin().ascii_serialization();
    }
    headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|host| url::Url::parse(&format!("http://{host}")).ok())
        .map_or_else(
            || format!("http://localhost:{}", app.config.http_port),
            |url| url.origin().ascii_serialization(),
        )
}

async fn summary(
    app: &App,
    headers: &HeaderMap,
    user: Option<&User>,
    row: gist::Model,
) -> Result<Summary> {
    let account = account::Entity::find_by_id(&row.owner_id)
        .one(&app.db)
        .await?
        .ok_or_else(Error::missing)?;
    let owner = account.username;
    let owner_profile_visible = (row.visibility == "public" && !row.archived)
        || can_show_owner(app, user, &row.owner_id).await?;
    let stars = star::Entity::find()
        .filter(star::Column::GistId.eq(&row.id))
        .count(&app.db)
        .await?;
    let forks = gist::Entity::find()
        .filter(query_visible())
        .filter(gist::Column::ForkOf.eq(&row.id))
        .filter(public_listing())
        .count(&app.db)
        .await?;
    let (starred, github_id) = match user {
        Some(user) => {
            let starred = star::Entity::find_by_id((row.id.clone(), user.id.clone()))
                .one(&app.db)
                .await?
                .is_some();
            let github_id = github_link::Entity::find()
                .filter(github_link::Column::GistId.eq(&row.id))
                .filter(github_link::Column::AccountId.eq(&user.id))
                .one(&app.db)
                .await?
                .map(|link| link.github_id);
            (starred, github_id)
        }
        None => (false, None),
    };
    let origin = origin(app, headers);
    let canonical = crate::transport::canonical_name(app, &row.owner_id, &row.id).await?;
    let clone_name = canonical.as_deref().unwrap_or(&row.id);
    let clone_url = format!("{origin}/git/{owner}/{clone_name}.git");
    let named_path = canonical
        .as_deref()
        .map(|name| format!("/gists/by-name/{owner}/{name}"));
    let ssh_url = (app.config.ssh_mode != "disabled").then(|| {
        let parsed = url::Url::parse(&origin).ok();
        let host = app
            .config
            .external_ssh_domain
            .as_deref()
            .or_else(|| parsed.as_ref().and_then(url::Url::host_str))
            .unwrap_or("localhost");
        let login = app.config.ssh_user.as_deref().unwrap_or("git");
        format!(
            "ssh://{login}@{host}:{}/{owner}/{clone_name}.git",
            app.config.ssh_port
        )
    });
    Ok(Summary {
        version: row.updated_at.clone(),
        id: row.id,
        title: row.title,
        description: row.description,
        visibility: row.visibility,
        topics: serde_json::from_value(row.topics)?,
        owner,
        owner_display_name: account.display_name,
        owner_profile_visible,
        updated_at: row.updated_at,
        created_at: row.created_at,
        archived: row.archived,
        history_enabled: row.history_enabled,
        stars,
        forks,
        file_count: row.file_count,
        preview_filename: row.preview_filename,
        preview: row.preview,
        starred,
        github_id,
        revision: row.revision.unwrap_or_default(),
        clone_url,
        named_path,
        ssh_url,
        expires_at: row.expires_at,
        fork_of: row.fork_of,
        matches: Vec::new(),
    })
}

pub(crate) async fn full(
    app: &App,
    headers: &HeaderMap,
    user: Option<&User>,
    row: gist::Model,
) -> Result<Gist> {
    let (files, binary_files) = view(app, &row).await?;
    Ok(Gist {
        summary: summary(app, headers, user, row).await?,
        files,
        binary_files,
    })
}

async fn view(app: &App, row: &gist::Model) -> Result<(BTreeMap<String, String>, Vec<String>)> {
    let id = row.id.clone();
    let revision = row.revision.clone().ok_or_else(Error::missing)?;
    git_call(app, move |git| git.view_files(&id, Some(&revision))).await
}

pub(crate) async fn snapshot(app: &App, row: &gist::Model) -> Result<BTreeMap<String, String>> {
    let id = row.id.clone();
    let revision = row.revision.clone().ok_or_else(Error::missing)?;
    let text = git_call(app, move |git| match git.files(&id, Some(&revision)) {
        Ok(files) => Ok(Some(files)),
        Err(error)
            if matches!(
                error.downcast_ref::<crate::git::GitStoreError>(),
                Some(crate::git::GitStoreError::UnsupportedContent { .. })
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    })
    .await?;
    text.ok_or_else(|| Error::conflict("This snippet contains binary files. Use Git to edit it."))
}

/// Restricted snippet lookup for the assistant. Only the signed-in user's own
/// snippets are exposed, never another user's private or unlisted content.
pub(crate) async fn assistant_search(app: &App, user: &User, query: &str) -> Result<Value> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(json!({"gists": [], "total": 0}));
    }
    let search_query = search::Query::new(trimmed);
    let rows = gist::Entity::find()
        .filter(query_visible())
        .filter(gist::Column::OwnerId.eq(&user.id))
        .order_by_desc(gist::Column::UpdatedAt)
        .limit(50)
        .all(&app.db)
        .await?;
    let gists = rows
        .into_iter()
        .filter(|row| search_query.matches(row))
        .take(5)
        .map(|row| {
            json!({
                "id": row.id,
                "title": row.title,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"gists": gists, "total": gists.len()}))
}

async fn list(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>> {
    select(&app, &headers, query).await
}

async fn list_public(
    State(app): State<App>,
    headers: HeaderMap,
    Query(mut query): Query<ListQuery>,
) -> Result<Json<Value>> {
    query.scope = Some("public".into());
    select(&app, &headers, query).await
}

async fn list_starred(
    State(app): State<App>,
    headers: HeaderMap,
    Query(mut query): Query<ListQuery>,
) -> Result<Json<Value>> {
    query.scope = Some("starred".into());
    select(&app, &headers, query).await
}

async fn list_forked(
    State(app): State<App>,
    headers: HeaderMap,
    Query(mut query): Query<ListQuery>,
) -> Result<Json<Value>> {
    query.scope = Some("forked".into());
    select(&app, &headers, query).await
}

async fn select(app: &App, headers: &HeaderMap, query: ListQuery) -> Result<Json<Value>> {
    let user = discovery::viewer(app, headers).await?;
    let scope = query.scope.as_deref().unwrap_or("public");
    let topic = query.topic.map(|topic| topic.trim().to_lowercase());
    let by_relevance = matches!(query.sort.as_deref(), None | Some("relevance"));
    let mut rows = gist::Entity::find().filter(query_visible());
    match scope {
        "public" => rows = rows.filter(public_listing()),
        "topics" if topic.as_ref().is_some_and(|topic| !topic.is_empty()) => {
            rows = rows.filter(discovery::listed(user.as_ref()));
        }
        "mine" | "forked" => {
            let user = user.as_ref().ok_or_else(Error::unauthenticated)?;
            rows = rows.filter(gist::Column::OwnerId.eq(&user.id));
            if scope == "forked" {
                rows = rows.filter(gist::Column::ForkOf.is_not_null());
            }
        }
        "starred" => {
            let user = user.as_ref().ok_or_else(Error::unauthenticated)?;
            rows = rows.filter(discovery::starred_by(Some(&user.id))).filter(
                Condition::any()
                    .add(gist::Column::Visibility.ne("private"))
                    .add(gist::Column::OwnerId.eq(&user.id)),
            );
        }
        "stars" | "forks" | "profile" => {
            rows = rows
                .filter(discovery::feed(app, user.as_ref(), scope, query.user.as_deref()).await?);
        }
        _ => return Err(Error::bad("Unknown library filter")),
    }
    if let Some(owner) = query.owner {
        let account = auth::names::resolve(&app.db, &owner)
            .await?
            .ok_or_else(Error::missing)?;
        if !can_show_owner(app, user.as_ref(), &account.id).await? {
            return Err(Error::missing());
        }
        rows = rows.filter(gist::Column::OwnerId.eq(account.id));
    }
    let search_query = search::Query::new(query.query.as_deref().unwrap_or_default());
    let access = rows.clone();
    let search_account = if scope == "public" {
        None
    } else {
        user.as_ref().map(|user| user.id.clone())
    };
    let discovery_feed = matches!(scope, "stars" | "forks" | "profile");
    let sort = match (query.sort.as_deref(), discovery_feed, query.user.is_some()) {
        (_, true, false) | (Some("created"), _, _) | (None, true, _) => gist::Column::CreatedAt,
        (Some("name"), _, _) => gist::Column::Title,
        _ => gist::Column::UpdatedAt,
    };
    let ascending = (query.user.is_some() || !discovery_feed)
        && (query.order.as_deref() == Some("asc")
            || matches!(query.sort.as_deref(), Some("oldest" | "name")));
    let rows = if ascending {
        rows.order_by_asc(sort)
    } else {
        rows.order_by_desc(sort)
    }
    .order_by_asc(gist::Column::Id);
    let page = query.page.unwrap_or(1).max(1).saturating_sub(1) as u64;
    if topic.is_none() && search_query.is_empty() {
        let pages = rows.paginate(&app.db, PAGE_SIZE as u64);
        let total = pages.num_items().await?;
        let mut result = Vec::new();
        if page < total.div_ceil(PAGE_SIZE as u64) {
            for row in pages.fetch_page(page).await? {
                result.push(summary(app, headers, user.as_ref(), row).await?);
            }
        }
        return Ok(Json(json!({"gists": result, "total": total})));
    }
    let topic_matches = |topics: &Value| {
        topic.as_ref().is_none_or(|topic| {
            topics
                .as_array()
                .is_some_and(|values| values.iter().any(|field| field.as_str() == Some(topic)))
        })
    };
    let eligible = rows
        .all(&app.db)
        .await?
        .into_iter()
        .filter(|row| topic_matches(&row.topics))
        .collect::<Vec<_>>();
    let mut source = Vec::new();
    let mut locations = Default::default();
    let mut status = search::Status::Keyword;
    let filtered = if search_query.is_empty() {
        eligible
    } else {
        source = eligible.iter().map(search::Source::from).collect();
        let (mode, mut ranks) = app
            .search
            .rank(app, search_account.as_deref(), &eligible, &search_query)
            .await;
        status = mode;
        let index = app.search.clone();
        let query = search_query.clone();
        let filtered = tokio::task::spawn_blocking(move || {
            if matches!(mode, search::Status::Hybrid) {
                let literal = index.literal_ids(search_account.as_deref(), &eligible, &query);
                let scores = ranks.order(literal);
                let mut filtered = eligible
                    .into_iter()
                    .filter(|row| scores.contains_key(&row.id))
                    .collect::<Vec<_>>();
                if by_relevance {
                    filtered.sort_by(|left, right| scores[&right.id].total_cmp(&scores[&left.id]));
                }
                (filtered, std::mem::take(&mut ranks.locations))
            } else {
                (
                    index.filter(search_account.as_deref(), eligible, &query),
                    Default::default(),
                )
            }
        })
        .await?;
        locations = filtered.1;
        filtered.0
    };
    let total = filtered.len();
    let mut result = Vec::with_capacity(PAGE_SIZE.min(total));
    for row in filtered
        .into_iter()
        .skip((page as usize).saturating_mul(PAGE_SIZE))
        .take(PAGE_SIZE)
    {
        let ranked_locations = locations.remove(&row.id);
        let matches = if search_query.is_empty() {
            Vec::new()
        } else if let Some(matches) = ranked_locations.as_ref()
            && !search_query.matches(&row)
        {
            matches.clone()
        } else {
            let id = row.id.clone();
            let revision = row.revision.clone().ok_or_else(Error::missing)?;
            let query = search_query.clone();
            let exact = git_call(app, move |git| {
                let (files, binary) = git.view_files(&id, Some(&revision))?;
                Ok(query.locations(&files, &binary))
            })
            .await;
            match exact {
                Ok(matches) if !matches.is_empty() => matches,
                Ok(_) => ranked_locations.unwrap_or_default(),
                // Concurrent removal or reconciliation is checked against the same authority below.
                Err(error) => {
                    tracing::debug!(?error, "search match locations unavailable");
                    Vec::new()
                }
            }
        };
        let mut item = summary(app, headers, user.as_ref(), row).await?;
        item.matches = matches;
        result.push(item);
    }
    if !search_query.is_empty() {
        let current_viewer = discovery::viewer(app, headers).await?;
        if current_viewer.as_ref().map(|viewer| &viewer.id)
            != user.as_ref().map(|viewer| &viewer.id)
        {
            return Err(Error::unauthenticated());
        }
        let mut current = access
            .filter(query_visible())
            .select_only()
            .columns([
                gist::Column::Id,
                gist::Column::OwnerId,
                gist::Column::UpdatedAt,
                gist::Column::Revision,
                gist::Column::Visibility,
                gist::Column::Archived,
                gist::Column::ExpiresAt,
                gist::Column::Topics,
            ])
            .into_model::<search::Source>()
            .all(&app.db)
            .await?
            .into_iter()
            .filter(|row| topic_matches(&row.topics))
            .collect::<Vec<_>>();
        source.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        current.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        if current != source {
            return Ok(Json(
                json!({"gists": [], "total": 0, "search_mode": search::Status::Refreshing}),
            ));
        }
    }
    Ok(Json(
        json!({"gists": result, "total": total, "search_mode": status}),
    ))
}

async fn get_gist(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Gist>> {
    let user = auth::current(&app, &headers).await?;
    let row = active_row(&app, &id, user.as_ref()).await?;
    Ok(Json(full(&app, &headers, user.as_ref(), row).await?))
}

#[derive(Deserialize)]
struct Create {
    #[serde(flatten)]
    edit: Edit,
    slug: Option<String>,
}

async fn create(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Create>,
) -> Result<(StatusCode, Json<Gist>)> {
    let user = auth::require(&app, &headers).await?;
    let _guard = app.writer.lock().await;
    let slug = input
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            crate::git::git_name(value).ok_or_else(|| {
                Error::bad("Use up to 32 letters, numbers or dashes for the custom URL")
            })
        })
        .transpose()?;
    let edit = normalize(input.edit, false)?;
    let row = create_intent_locked(&app, &user, edit, None, None, slug.as_deref()).await?;
    Ok((
        StatusCode::CREATED,
        Json(full(&app, &headers, Some(&user), row).await?),
    ))
}

pub(crate) async fn create_locked(
    app: &App,
    user: &User,
    edit: Edit,
    fixed_id: Option<String>,
) -> Result<gist::Model> {
    user.allow("write")?;
    let edit = normalize(edit, false)?;
    create_intent_locked(app, user, edit, None, fixed_id, None).await
}

/// Creates a Gist from an OpenGist request that has already passed wire validation.
pub(crate) async fn create_compat_locked(
    app: &App,
    user: &User,
    edit: Edit,
) -> Result<gist::Model> {
    create_intent_locked(app, user, edit, None, None, None).await
}

async fn create_intent_locked(
    app: &App,
    user: &User,
    mut edit: Edit,
    fork: Option<ForkSource>,
    fixed_id: Option<String>,
    slug: Option<&str>,
) -> Result<gist::Model> {
    user.allow("write")?;
    if auth::user_by_id(app, &user.id).await?.is_none() {
        return Err(Error::unauthenticated());
    }
    edit.revision = None;
    let id = fixed_id.unwrap_or_else(|| Uuid::new_v4().simple().to_string());
    if let Some(row) = gist::Entity::find_by_id(&id).one(&app.db).await? {
        if row.owner_id != user.id || row.deleted_at.is_some() {
            return Err(Error::conflict("This snippet ID is already in use"));
        }
        if row.pending.is_none() {
            return Ok(row);
        }
        return finish(app, row).await;
    }
    let now = db::now();
    let draft = gist::ActiveModel {
        id: Set(id),
        owner_id: Set(user.id.clone()),
        visibility: Set(edit.visibility.text().into()),
        title: Set(edit.title.clone()),
        description: Set(String::new()),
        topics: Set(json!([])),
        archived: Set(false),
        history_enabled: Set(true),
        fork_of: Set(fork.as_ref().map(|source| source.id.clone())),
        revision: Set(None),
        file_count: Set(0),
        preview_filename: Set(String::new()),
        preview: Set(String::new()),
        search_text: Set(String::new()),
        created_at: Set(now.clone()),
        updated_at: Set(now),
        expires_at: Set(None),
        deleted_at: Set(None),
        pending: Set(Some(serde_json::to_value(Pending {
            edit,
            author: user.username.clone(),
            fork_revision: fork.as_ref().and_then(|source| source.snapshot.clone()),
            fork: fork.map(|source| source.id),
            files: IntentFiles::Replace,
        })?)),
    };
    let row = if let Some(slug) = slug {
        let tx = app.db.begin().await?;
        let row = draft.insert(&tx).await?;
        crate::transport::claim_name(&tx, &user.id, &row.id, slug).await?;
        tx.commit().await?;
        row
    } else {
        draft.insert(&app.db).await?
    };
    finish(app, row).await
}

async fn update(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(edit): Json<Edit>,
) -> Result<Json<Gist>> {
    let user = auth::require(&app, &headers).await?;
    let _guard = app.writer.lock().await;
    let row = model(&app, &id).await?;
    let row = edit_locked(&app, &user, row, edit).await?;
    Ok(Json(full(&app, &headers, Some(&user), row).await?))
}

pub(crate) async fn edit_locked(
    app: &App,
    user: &User,
    mut row: gist::Model,
    mut edit: Edit,
) -> Result<gist::Model> {
    can_write(user, &row)?;
    if row.pending.is_some() {
        row = finish(app, row).await?;
    }
    if (edit.revision.is_some() && edit.revision != row.revision)
        || edit
            .version
            .as_ref()
            .is_some_and(|version| version != &row.updated_at)
    {
        return Err(Error::conflict(
            "This snippet changed. Reload it before saving.",
        ));
    }
    if !view(app, &row).await?.1.is_empty() {
        return Err(Error::conflict(
            "This snippet contains binary files. Use Git to edit it.",
        ));
    }
    if edit.expires_at.is_none() {
        edit.expires_at.clone_from(&row.expires_at);
    }
    let edit = normalize(edit, false)?;
    claim_edit(app, user, row, edit, IntentFiles::Replace).await
}

/// Saves a compatibility patch with the version and revision of its merged snapshot.
pub(crate) async fn edit_compat_locked(
    app: &App,
    user: &User,
    row: gist::Model,
    patch: CompatPatch,
) -> Result<gist::Model> {
    can_write(user, &row)?;
    let (files, mode) = match patch.files {
        Some(files) => (files, IntentFiles::Replace),
        None => (BTreeMap::new(), IntentFiles::Keep),
    };
    let edit = Edit {
        title: patch.title.unwrap_or_else(|| row.title.clone()),
        description: patch.description.unwrap_or_else(|| row.description.clone()),
        visibility: patch
            .visibility
            .unwrap_or_else(|| Visibility::parse(&row.visibility)),
        topics: serde_json::from_value(row.topics.clone())?,
        files,
        message: String::new(),
        archived: None,
        revision: None,
        version: None,
        expires_at: row.expires_at.clone(),
    };
    claim_edit(app, user, row, edit, mode).await
}

async fn claim_edit(
    app: &App,
    user: &User,
    mut row: gist::Model,
    mut edit: Edit,
    files: IntentFiles,
) -> Result<gist::Model> {
    edit.revision.clone_from(&row.revision);
    let revision = row.revision.as_deref().ok_or_else(Error::missing)?;
    let pending = serde_json::to_value(Pending {
        edit,
        author: user.username.clone(),
        fork: None,
        fork_revision: None,
        files,
    })?;
    let claimed = gist::Entity::update_many()
        .set(gist::ActiveModel {
            pending: Set(Some(pending.clone())),
            ..Default::default()
        })
        .filter(gist::Column::Id.eq(&row.id))
        .filter(gist::Column::Revision.eq(revision))
        .filter(gist::Column::UpdatedAt.eq(&row.updated_at))
        .filter(gist::Column::Pending.is_null())
        .filter(gist::Column::DeletedAt.is_null())
        .exec(&app.db)
        .await?;
    if claimed.rows_affected == 0 {
        return Err(Error::conflict(
            "This snippet changed. Reload it before saving.",
        ));
    }
    row.pending = Some(pending);
    finish_intent(app, row, IntentRun::FirstAttempt).await
}

async fn finish(app: &App, row: gist::Model) -> Result<gist::Model> {
    finish_intent(app, row, IntentRun::Resume).await
}

async fn finish_intent(app: &App, row: gist::Model, run: IntentRun) -> Result<gist::Model> {
    let pending: Pending = serde_json::from_value(
        row.pending
            .clone()
            .ok_or_else(|| anyhow::anyhow!("write intent missing"))?,
    )?;
    let id = row.id.clone();
    let files = pending.edit.files.clone();
    let expected = pending.edit.revision.clone();
    let author = pending.author;
    let message = if pending.edit.message.is_empty() {
        "Update snippet".into()
    } else {
        pending.edit.message.clone()
    };
    let fork_id = pending.fork;
    let expected_git = expected.clone();
    let history = git_call(app, move |git| {
        let current = git.head_optional(&id);
        let current = match current {
            Ok(value) => value,
            Err(error)
                if matches!(
                    error.downcast_ref::<crate::git::GitStoreError>(),
                    Some(crate::git::GitStoreError::RepositoryNotFound)
                ) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        let head = if let Some(head) = current {
            let at_expected = expected_git.as_deref() == Some(head.as_str());
            if !at_expected
                && (matches!(pending.files, IntentFiles::Keep) || run == IntentRun::FirstAttempt)
            {
                return Ok(None);
            }
            if fork_id.is_some() || matches!(pending.files, IntentFiles::Keep) {
                head
            } else {
                let (actual, binary) = git.view_files(&id, Some(&head))?;
                if binary.is_empty() && actual == files {
                    return Ok(Some((head, actual, binary)));
                }
                if !at_expected || !binary.is_empty() {
                    return Ok(None);
                }
                match git.commit_at(&id, &head, &files, &author, &message) {
                    Ok(revision) => revision,
                    Err(error)
                        if matches!(
                            error.downcast_ref::<crate::git::GitStoreError>(),
                            Some(crate::git::GitStoreError::Conflict { .. })
                        ) =>
                    {
                        return Ok(None);
                    }
                    Err(error) => return Err(error),
                }
            }
        } else {
            if expected_git.is_some() {
                anyhow::bail!("previously published Git head is unavailable");
            }
            if let Some(source) = fork_id {
                if let Some(revision) = pending.fork_revision {
                    git.fork_snapshot(&source, &id, &revision, &author)?;
                } else {
                    git.fork(&source, &id)?;
                }
            } else {
                git.create(&id, &files, &author)?;
            }
            git.head(&id)?
        };
        let (text, binary) = git.view_files(&id, Some(&head))?;
        Ok(Some((head, text, binary)))
    })
    .await?;
    let Some((revision, files, binary)) = history else {
        let mut active = gist::ActiveModel::from(row);
        active.pending = Set(None);
        let cleared = active.update(&app.db).await?;
        crate::transport::reconcile_repository_push_options(app, &cleared.id).await?;
        let cleared = model(app, &cleared.id).await?;
        if let Err(error) = project_head(app, cleared).await {
            tracing::warn!(?error, "Git conflict requires reconciliation");
        }
        return Err(Error::conflict(
            "Git changed while this snippet was being edited",
        ));
    };
    let edit = pending.edit;
    let mut active = gist::ActiveModel::from(row);
    active.title = Set(edit.title);
    active.description = Set(edit.description);
    active.visibility = Set(edit.visibility.text().into());
    active.topics = Set(serde_json::to_value(edit.topics)?);
    if let Some(archived) = edit.archived {
        active.archived = Set(archived);
    }
    active.expires_at = Set(edit.expires_at);
    active.pending = Set(None);
    projection(&mut active, revision, &files, &binary);
    Ok(active.update(&app.db).await?)
}

fn projection(
    active: &mut gist::ActiveModel,
    revision: String,
    files: &BTreeMap<String, String>,
    binary: &[String],
) {
    let mut search = String::new();
    let binary_only = binary.iter().map(|name| (name.as_str(), ""));
    for (name, content) in files
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .chain(binary_only)
    {
        for part in [name, "\n", content, "\n"] {
            let space = SEARCH_BYTES.saturating_sub(search.len());
            let mut end = space.min(part.len());
            while !part.is_char_boundary(end) {
                end -= 1;
            }
            search.push_str(&part[..end]);
        }
        if search.len() + 4 >= SEARCH_BYTES {
            break;
        }
    }
    let (name, preview) = files.first_key_value().map_or(
        (binary.first().map_or("", String::as_str), ""),
        |(name, text)| (name.as_str(), text.as_str()),
    );
    active.revision = Set(Some(revision));
    active.file_count = Set(i32::try_from(files.len() + binary.len()).unwrap_or(i32::MAX));
    active.preview_filename = Set(name.into());
    active.preview = Set(preview.chars().take(900).collect());
    active.search_text = Set(search);
    active.updated_at = Set(db::next_version(active.updated_at.as_ref()));
}

pub(crate) async fn refresh_locked(app: &App, row: gist::Model) -> Result<gist::Model> {
    if row.pending.is_some() {
        return finish(app, row).await;
    }
    project_head(app, row).await
}

async fn project_head(app: &App, row: gist::Model) -> Result<gist::Model> {
    let id = row.id.clone();
    let expected = row.revision.clone();
    let refreshed = git_call(app, move |git| {
        let head = git.head(&id)?;
        if expected.as_ref() == Some(&head) {
            return Ok(None);
        }
        let (files, binary) = git.view_files(&id, Some(&head))?;
        Ok(Some((head, files, binary)))
    })
    .await?;
    if let Some((head, files, binary)) = refreshed {
        let id = row.id.clone();
        let version = row.updated_at.clone();
        let mut active = gist::ActiveModel::from(row);
        projection(&mut active, head, &files, &binary);
        gist::Entity::update_many()
            .set(active)
            .filter(gist::Column::Id.eq(&id))
            .filter(gist::Column::UpdatedAt.eq(version))
            .filter(gist::Column::Pending.is_null())
            .filter(gist::Column::DeletedAt.is_null())
            .exec(&app.db)
            .await?;
        return model(app, &id).await;
    }
    Ok(row)
}

pub(crate) async fn reconcile(app: &App) -> Result<usize> {
    let _guard = app.writer.lock().await;
    let rows = gist::Entity::find().all(&app.db).await?;
    let count = rows.len();
    for row in rows {
        if row.deleted_at.is_some() {
            let id = row.id;
            if git_call(app, move |git| git.remove(&id)).await.is_err() {
                tracing::warn!("unable to remove a tombstoned Git repository");
            }
        } else if row.revision.is_none() && row.pending.is_none() {
            if let Err(error) = crate::transport::refresh(app, row).await {
                tracing::debug!(?error, "empty Git repository was not published");
            }
        } else {
            let id = row.id.clone();
            if refresh_locked(app, row).await.is_err() {
                tracing::warn!(gist = %id, "repository needs reconciliation");
            }
        }
    }
    Ok(count)
}

async fn remove(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let user = auth::require(&app, &headers).await?;
    let _guard = app.writer.lock().await;
    let row = model(&app, &id).await?;
    if !user.admin {
        can_write(&user, &row)?;
    }
    user.allow("write")?;
    delete_locked(&app, row).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Commits the tombstone and related SQL cleanup before detaching the repository.
pub(crate) async fn delete_locked(app: &App, row: gist::Model) -> Result<()> {
    let id = row.id.clone();
    let tx = app.db.begin().await?;
    tombstone(&tx, row).await?;
    tx.commit().await?;
    let _ = git_call(app, move |git| git.remove(&id)).await;
    Ok(())
}

pub(crate) async fn tombstone<C: sea_orm::ConnectionTrait>(db: &C, row: gist::Model) -> Result<()> {
    let id = row.id.clone();
    let mut active = gist::ActiveModel::from(row);
    active.deleted_at = Set(Some(db::now()));
    active.pending = Set(None);
    active.preview = Set(String::new());
    active.preview_filename = Set(String::new());
    active.description = Set(String::new());
    active.title = Set(String::new());
    active.topics = Set(json!([]));
    active.search_text = Set(String::new());
    active.update(db).await?;
    comment::Entity::delete_many()
        .filter(comment::Column::GistId.eq(&id))
        .exec(db)
        .await?;
    star::Entity::delete_many()
        .filter(star::Column::GistId.eq(&id))
        .exec(db)
        .await?;
    Ok(())
}

async fn commits(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Vec<crate::git::Revision>>> {
    let user = auth::current(&app, &headers).await?;
    let row = active_row(&app, &id, user.as_ref()).await?;
    if !row.history_enabled {
        return Ok(Json(Vec::new()));
    }
    Ok(Json(git_call(&app, move |git| git.history(&id)).await?))
}

#[derive(Deserialize, Serialize)]
struct HistorySetting {
    enabled: bool,
}

async fn update_history(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(setting): Json<HistorySetting>,
) -> Result<Json<HistorySetting>> {
    let user = auth::require(&app, &headers).await?;
    let _guard = app.writer.lock().await;
    let row = model(&app, &id).await?;
    can_write(&user, &row)?;
    if row.revision.is_none() {
        return Err(Error::missing());
    }
    if row.history_enabled != setting.enabled {
        let changed = gist::Entity::update_many()
            .col_expr(gist::Column::HistoryEnabled, setting.enabled.into())
            .filter(gist::Column::Id.eq(&id))
            .filter(gist::Column::OwnerId.eq(user.id))
            .filter(query_visible())
            .exec(&app.db)
            .await?;
        if changed.rows_affected == 0 && model(&app, &id).await?.history_enabled != setting.enabled
        {
            return Err(Error::conflict("The revision history setting changed"));
        }
    }
    Ok(Json(setting))
}

fn check_revision(sha: &str) -> Result<()> {
    if (7..=64).contains(&sha.len()) && sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(Error::bad("Invalid revision"))
    }
}

pub(crate) fn web_revision<'a>(
    row: &'a gist::Model,
    requested: Option<&'a str>,
) -> Result<&'a str> {
    let head = row.revision.as_deref().ok_or_else(Error::missing)?;
    let Some(sha) = requested else {
        return Ok(head);
    };
    check_revision(sha)?;
    if row.history_enabled {
        return Ok(sha);
    }
    head.starts_with(&sha.to_ascii_lowercase())
        .then_some(head)
        .ok_or_else(Error::missing)
}

async fn revision(
    State(app): State<App>,
    headers: HeaderMap,
    Path((id, sha)): Path<(String, String)>,
) -> Result<Json<Gist>> {
    check_revision(&sha)?;
    let user = auth::current(&app, &headers).await?;
    let mut row = active_row(&app, &id, user.as_ref()).await?;
    row.revision = Some(web_revision(&row, Some(&sha))?.to_owned());
    Ok(Json(full(&app, &headers, user.as_ref(), row).await?))
}

#[derive(Deserialize)]
struct RawQuery {
    revision: Option<String>,
    download: Option<bool>,
}

async fn raw(
    State(app): State<App>,
    headers: HeaderMap,
    Path((id, file)): Path<(String, String)>,
    Query(query): Query<RawQuery>,
) -> Result<Response> {
    raw_response(&app, &headers, id, file, query).await
}

async fn raw_compat(
    State(app): State<App>,
    headers: HeaderMap,
    Path((id, revision, file)): Path<(String, String, String)>,
) -> Result<Response> {
    raw_response(
        &app,
        &headers,
        id,
        file,
        RawQuery {
            revision: (revision != "HEAD").then_some(revision),
            download: None,
        },
    )
    .await
}

async fn raw_response(
    app: &App,
    headers: &HeaderMap,
    id: String,
    file: String,
    query: RawQuery,
) -> Result<Response> {
    let user = auth::current(app, headers).await?;
    let row = active_row(app, &id, user.as_ref()).await?;
    let revision = web_revision(&row, query.revision.as_deref())?.to_owned();
    let filename = file.rsplit('/').next().unwrap_or("snippet.txt").to_owned();
    let bytes = git_call(app, move |git| git.read(&id, Some(&revision), &file))
        .await
        .map_err(|_| Error::missing())?;
    let attachment = query.download.unwrap_or(false)
        || std::str::from_utf8(&bytes).is_err()
        || bytes.contains(&0);
    binary_response(
        bytes,
        if attachment {
            "application/octet-stream"
        } else {
            "text/plain; charset=utf-8"
        },
        attachment.then_some(&filename),
    )
}

async fn archive(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<RawQuery>,
) -> Result<Response> {
    let user = auth::current(&app, &headers).await?;
    let row = active_row(&app, &id, user.as_ref()).await?;
    let revision = web_revision(&row, query.revision.as_deref())?.to_owned();
    let filename = format!("{id}.zip");
    let bytes = git_call(&app, move |git| git.archive(&id, Some(&revision))).await?;
    binary_response(bytes, "application/zip", Some(&filename))
}

fn binary_response(
    bytes: Vec<u8>,
    content_type: &'static str,
    filename: Option<&str>,
) -> Result<Response> {
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Some(filename) = filename {
        let encoded =
            percent_encoding::utf8_percent_encode(filename, percent_encoding::NON_ALPHANUMERIC);
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{encoded}"))?,
        );
    }
    Ok(response)
}

async fn status_star(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let user = auth::require(&app, &headers).await?;
    active_row(&app, &id, Some(&user)).await?;
    let value = star::Entity::find_by_id((id, user.id))
        .one(&app.db)
        .await?
        .is_some();
    Ok(Json(json!({"starred": value})))
}

async fn toggle_star(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let user = auth::require(&app, &headers).await?;
    user.allow("write")?;
    let _guard = app.writer.lock().await;
    active_row(&app, &id, Some(&user)).await?;
    let starred = toggle_star_locked(&app, &id, &user).await?;
    Ok(Json(json!({"starred": starred})))
}

/// Toggles the authenticated user's star under the shared writer lock.
pub(crate) async fn toggle_star_locked(app: &App, id: &str, user: &User) -> Result<bool> {
    let deleted = star::Entity::delete_by_id((id.to_owned(), user.id.clone()))
        .exec(&app.db)
        .await?;
    let starred = deleted.rows_affected == 0;
    if starred {
        star::ActiveModel {
            gist_id: Set(id.to_owned()),
            account_id: Set(user.id.clone()),
        }
        .insert(&app.db)
        .await?;
    }
    Ok(starred)
}

async fn fork(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Gist>)> {
    let user = auth::require(&app, &headers).await?;
    let _guard = app.writer.lock().await;
    let source = active_row(&app, &id, Some(&user)).await?;
    let row = fork_locked(&app, &user, source).await?;
    Ok((
        StatusCode::CREATED,
        Json(full(&app, &headers, Some(&user), row).await?),
    ))
}

struct ForkSource {
    id: String,
    snapshot: Option<String>,
}

/// Forks an authorized source through the same persisted intent as Gist creation.
pub(crate) async fn fork_locked(
    app: &App,
    user: &User,
    source: gist::Model,
) -> Result<gist::Model> {
    let edit = Edit {
        title: source.title,
        description: source.description,
        visibility: Visibility::parse(&source.visibility),
        topics: serde_json::from_value(source.topics)?,
        files: BTreeMap::new(),
        message: String::new(),
        archived: None,
        revision: None,
        version: None,
        expires_at: None,
    };
    let snapshot = if source.history_enabled {
        None
    } else {
        Some(source.revision.ok_or_else(Error::missing)?)
    };
    let fork = ForkSource {
        id: source.id,
        snapshot,
    };
    create_intent_locked(app, user, edit, Some(fork), None, None).await
}

async fn forks(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Vec<Summary>>> {
    let user = auth::current(&app, &headers).await?;
    active_row(&app, &id, user.as_ref()).await?;
    let rows = gist::Entity::find()
        .filter(query_visible())
        .filter(gist::Column::ForkOf.eq(id))
        .filter(public_listing())
        .all(&app.db)
        .await?;
    let mut response = Vec::with_capacity(rows.len());
    for row in rows {
        response.push(summary(&app, &headers, user.as_ref(), row).await?);
    }
    Ok(Json(response))
}

#[derive(Deserialize)]
struct CommentInput {
    body: String,
}

#[derive(Serialize)]
struct Comment {
    id: String,
    body: String,
    author: String,
    author_display_name: String,
    created_at: String,
    updated_at: String,
}

async fn present_comment(app: &App, comment: comment::Model) -> Result<Comment> {
    let (author, author_display_name) = account::Entity::find_by_id(&comment.account_id)
        .one(&app.db)
        .await?
        .map_or_else(
            || ("Deleted account".into(), String::new()),
            |user| (user.username, user.display_name),
        );
    Ok(Comment {
        id: comment.id,
        body: comment.body,
        author,
        author_display_name,
        updated_at: comment
            .updated_at
            .unwrap_or_else(|| comment.created_at.clone()),
        created_at: comment.created_at,
    })
}

async fn comment_gist(
    app: &App,
    headers: &HeaderMap,
    id: &str,
) -> Result<(gist::Model, Option<User>)> {
    if !app.config.comments_enabled {
        return Err(Error::missing());
    }
    let user = auth::current(app, headers).await?;
    Ok((active_row(app, id, user.as_ref()).await?, user))
}

fn comment_body(input: CommentInput) -> Result<String> {
    let body = input.body.trim();
    if body.is_empty() || body.len() > 16_000 {
        return Err(Error::bad("Use 1–16000 bytes for a comment"));
    }
    Ok(body.into())
}

async fn list_comments(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Vec<Comment>>> {
    comment_gist(&app, &headers, &id).await?;
    let rows = comment::Entity::find()
        .filter(comment::Column::GistId.eq(id))
        .order_by_asc(comment::Column::CreatedAt)
        .all(&app.db)
        .await?;
    let mut response = Vec::with_capacity(rows.len());
    for row in rows {
        response.push(present_comment(&app, row).await?);
    }
    Ok(Json(response))
}

async fn write_comment(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<CommentInput>,
) -> Result<(StatusCode, Json<Comment>)> {
    let _guard = app.writer.lock().await;
    let (gist, user) = comment_gist(&app, &headers, &id).await?;
    let user = user.ok_or_else(Error::unauthenticated)?;
    user.allow("write")?;
    if gist.archived {
        return Err(Error::conflict("This snippet is archived"));
    }
    let row = add_comment_locked(&app, &id, &user, comment_body(input)?).await?;
    Ok((StatusCode::CREATED, Json(present_comment(&app, row).await?)))
}

/// Inserts a validated comment under the writer lock, in posting order.
pub(crate) async fn add_comment_locked(
    app: &App,
    id: &str,
    user: &User,
    body: String,
) -> Result<comment::Model> {
    let latest = comment::Entity::find()
        .filter(comment::Column::GistId.eq(id))
        .order_by_desc(comment::Column::CreatedAt)
        .one(&app.db)
        .await?;
    let created_at = latest.map_or_else(db::now, |row| db::next_version(&row.created_at));
    let row = comment::ActiveModel {
        id: Set(Uuid::new_v4().to_string()),
        gist_id: Set(id.to_owned()),
        account_id: Set(user.id.clone()),
        body: Set(body),
        created_at: Set(created_at),
        updated_at: Set(None),
    }
    .insert(&app.db)
    .await?;
    Ok(row)
}

/// Looks up a comment by both its identity and the Gist that owns it.
pub(crate) async fn find_comment(app: &App, id: &str, comment_id: &str) -> Result<comment::Model> {
    comment::Entity::find_by_id(comment_id)
        .filter(comment::Column::GistId.eq(id))
        .one(&app.db)
        .await?
        .ok_or_else(Error::missing)
}

/// Publishes the body and edit time together and rejects a stale concurrent edit.
pub(crate) async fn update_comment(
    app: &App,
    mut row: comment::Model,
    body: String,
) -> Result<comment::Model> {
    let version = match row.updated_at.as_deref() {
        Some(previous) => comment::Column::UpdatedAt.eq(previous),
        None => comment::Column::UpdatedAt.is_null(),
    };
    let next = db::next_version(row.updated_at.as_deref().unwrap_or(&row.created_at));
    let updated = comment::Entity::update_many()
        .col_expr(
            comment::Column::Body,
            sea_orm::sea_query::Expr::value(&body),
        )
        .col_expr(
            comment::Column::UpdatedAt,
            sea_orm::sea_query::Expr::value(&next),
        )
        .filter(comment::Column::Id.eq(&row.id))
        .filter(comment::Column::GistId.eq(&row.gist_id))
        .filter(comment::Column::AccountId.eq(&row.account_id))
        .filter(version)
        .exec(&app.db)
        .await?;
    if updated.rows_affected != 1 {
        return Err(Error::conflict(
            "This comment changed. Reload it before editing.",
        ));
    }
    row.body = body;
    row.updated_at = Some(next);
    Ok(row)
}

async fn read_comment(
    State(app): State<App>,
    headers: HeaderMap,
    Path((id, comment_id)): Path<(String, String)>,
) -> Result<Json<Comment>> {
    comment_gist(&app, &headers, &id).await?;
    Ok(Json(
        present_comment(&app, find_comment(&app, &id, &comment_id).await?).await?,
    ))
}

async fn edit_comment(
    State(app): State<App>,
    headers: HeaderMap,
    Path((id, comment_id)): Path<(String, String)>,
    Json(input): Json<CommentInput>,
) -> Result<Json<Comment>> {
    let _guard = app.writer.lock().await;
    let (gist, user) = comment_gist(&app, &headers, &id).await?;
    let user = user.ok_or_else(Error::unauthenticated)?;
    user.allow("write")?;
    if gist.archived {
        return Err(Error::conflict("This snippet is archived"));
    }
    let row = find_comment(&app, &id, &comment_id).await?;
    if row.account_id != user.id {
        return Err(Error::forbidden());
    }
    let row = update_comment(&app, row, comment_body(input)?).await?;
    Ok(Json(present_comment(&app, row).await?))
}

async fn delete_comment(
    State(app): State<App>,
    headers: HeaderMap,
    Path((id, comment_id)): Path<(String, String)>,
) -> Result<StatusCode> {
    let _guard = app.writer.lock().await;
    let (gist, user) = comment_gist(&app, &headers, &id).await?;
    let user = user.ok_or_else(Error::unauthenticated)?;
    user.allow("write")?;
    let row = find_comment(&app, &id, &comment_id).await?;
    if row.account_id != user.id && gist.owner_id != user.id && !user.admin {
        return Err(Error::forbidden());
    }
    comment::Entity::delete_by_id(row.id).exec(&app.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn admin(app: &App, headers: &HeaderMap) -> Result<User> {
    let user = auth::require(app, headers).await?;
    user.session_only()?;
    if !user.admin {
        return Err(Error::forbidden());
    }
    Ok(user)
}

#[derive(Deserialize)]
struct Registration {
    open: Option<bool>,
    require_login: Option<bool>,
}

async fn registration(
    State(app): State<App>,
    headers: HeaderMap,
    Json(registration): Json<Registration>,
) -> Result<Json<Value>> {
    admin(&app, &headers).await?;
    let tx = app.db.begin().await?;
    if let Some(open) = registration.open {
        auth::registration::set_open(&tx, open).await?;
    }
    if let Some(value) = registration.require_login {
        db::setting::Entity::insert(db::setting::ActiveModel {
            key: Set("require_login".into()),
            value: Set(value),
        })
        .on_conflict(
            sea_orm::sea_query::OnConflict::column(db::setting::Column::Key)
                .update_column(db::setting::Column::Value)
                .to_owned(),
        )
        .exec_without_returning(&tx)
        .await?;
    }
    let policy = auth::registration::policy(&app, &tx).await?;
    tx.commit().await?;
    Ok(Json(json!({
        "registration_open": policy == auth::registration::Policy::Open,
        "registration_policy": policy,
        "require_login": registration.require_login,
    })))
}

async fn users(State(app): State<App>, headers: HeaderMap) -> Result<Json<Vec<User>>> {
    admin(&app, &headers).await?;
    Ok(Json(
        account::Entity::find()
            .order_by_asc(account::Column::Username)
            .all(&app.db)
            .await?
            .into_iter()
            .map(Into::into)
            .collect(),
    ))
}

async fn admin_gists(State(app): State<App>, headers: HeaderMap) -> Result<Json<Vec<Summary>>> {
    let user = admin(&app, &headers).await?;
    let rows = gist::Entity::find()
        .filter(query_visible())
        .order_by_desc(gist::Column::UpdatedAt)
        .all(&app.db)
        .await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        result.push(summary(&app, &headers, Some(&user), row).await?);
    }
    Ok(Json(result))
}

async fn admin_reconcile(State(app): State<App>, headers: HeaderMap) -> Result<Json<Value>> {
    admin(&app, &headers).await?;
    Ok(Json(json!({"repositories": crate::reconcile(&app).await?})))
}
