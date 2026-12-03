//! OpenGist `/api/v1` compatibility surface.
//!
//! This module mirrors routes and wire shapes from OpenGist's
//! `internal/web/handlers/api/v1` package at commit 272e300. OpenGist mounted
//! those handlers at `/api`; Nibble keeps its existing `/api` handlers and
//! serves this adapter under `/api/v1` so current clients are unaffected.
//!
//! Authorization, visibility and content all come from Nibble's effective
//! permissions and Git storage. Differences Nibble's data model cannot express
//! yet are called out inline and tracked in `docs/opengist-parity.md`.

mod cli;
mod comments;
mod gist_writes;
mod interactions;
mod public_json;

pub(crate) use public_json::gist_json;

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, FromRequest, OriginalUri, Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use sea_orm::{ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    App,
    auth::{self, User},
    db::{self, account, comment, gist, star},
    error::Error,
    gists,
};

/// OpenGist's default and maximum page sizes for every v1 list endpoint.
const DEFAULT_PER_PAGE: usize = 30;
const MAX_PER_PAGE: usize = 100;
/// OpenGist caps a gist-detail file listing at 50 entries and marks the gist
/// truncated past that. Individual text bodies are capped at 2<<18 bytes.
const MAX_FILES: usize = 50;
const TRUNCATE_LIMIT: usize = 2 << 18;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/openapi.yaml", get(openapi))
        .route("/api/v3/gists/{uuid}", get(cli::view).post(cli::edit))
        .route("/api/graphql", post(cli::query))
        .route("/api/v1/embed.css", get(public_json::stylesheet))
        .route("/api/v1/gists", get(list_gists).post(gist_writes::create))
        .route("/api/v1/gists/public", get(list_public))
        .route("/api/v1/gists/liked", get(interactions::list_liked))
        .route("/api/v1/gists/starred", get(interactions::list_liked))
        .route("/api/v1/gists/forked", get(interactions::list_forked))
        .route(
            "/api/v1/gists/{uuid}",
            get(get_gist)
                .patch(gist_writes::update)
                .delete(gist_writes::delete),
        )
        .route("/api/v1/gists/{uuid}/commits", get(list_commits))
        .route(
            "/api/v1/gists/{uuid}/like",
            get(interactions::check_like).put(interactions::toggle_like),
        )
        .route(
            "/api/v1/gists/{uuid}/star",
            get(interactions::check_like).put(interactions::toggle_like),
        )
        .route(
            "/api/v1/gists/{uuid}/forks",
            get(interactions::list_forks).post(interactions::fork),
        )
        .route(
            "/api/v1/gists/{uuid}/comments",
            get(comments::list).post(comments::create),
        )
        .route(
            "/api/v1/gists/{uuid}/comments/{id}",
            get(comments::get)
                .patch(comments::update)
                .delete(comments::delete),
        )
        .route(
            "/api/v1/gists/{uuid}/files/{sha}/{*filename}",
            get(raw_file),
        )
        .route("/api/v1/gists/{uuid}/{sha}", get(get_revision))
        .route("/api/v1/user", get(get_user))
        .route("/api/v1/user/{id}", get(get_user_by_id))
        .route("/api/v1/users/{username}", get(get_user_by_username))
        .route("/api/v1/users/{username}/gists", get(list_user_gists))
        .route("/api/v1/users/{username}/liked", get(list_user_liked))
        .route("/api/v1/users/{username}/starred", get(list_user_liked))
        .route("/api/v1/users/{username}/forked", get(list_user_forked))
        .layer(DefaultBodyLimit::max(gists::MAX_TEXT_BYTES + 64 * 1024))
}

async fn openapi() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/yaml; charset=utf-8")],
        include_str!("compat_api/openapi.yaml"),
    )
}

/// An OpenGist-shaped error response: `{"message": ..., "status": <code>}`.
struct Api(StatusCode, String);

impl Api {
    fn new(code: StatusCode, message: impl Into<String>) -> Self {
        Self(code, message.into())
    }

    /// The message OpenGist's `makeApiCheckRequireLogin` returns for guests.
    fn unauthenticated() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Requires authentication")
    }

    fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The server could not finish the request",
        )
    }

    fn validation(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, message)
    }

    fn forbidden(message: &'static str) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }
}

impl IntoResponse for Api {
    fn into_response(self) -> Response {
        let status = self.0.as_u16();
        (
            self.0,
            Json(serde_json::json!({"message": self.1, "status": status})),
        )
            .into_response()
    }
}

/// Logs the underlying error and produces OpenGist's opaque 500 body. Accepts a
/// `Debug` bound because `crate::error::Error` implements only `Debug`.
fn internal(error: impl std::fmt::Debug) -> Api {
    tracing::error!(?error, "compat API request failed");
    Api::internal()
}

fn write_error(error: Error, failure: &'static str) -> Api {
    match error.into_response().status() {
        StatusCode::UNAUTHORIZED => Api::unauthenticated(),
        StatusCode::BAD_REQUEST => Api::validation("Invalid gist data"),
        StatusCode::CONFLICT => Api::new(
            StatusCode::CONFLICT,
            "This gist changed. Reload it before saving.",
        ),
        StatusCode::NOT_FOUND => Api::new(StatusCode::NOT_FOUND, "Gist not found"),
        _ => Api::new(StatusCode::INTERNAL_SERVER_ERROR, failure),
    }
}

async fn json_input<T: Default + DeserializeOwned>(app: &App, request: Request) -> Result<T, Api> {
    let Json(body) = Json::<Option<T>>::from_request(request, app)
        .await
        .map_err(|_| Api::validation("could not bind data"))?;
    Ok(body.unwrap_or_default())
}

fn with_location(
    status: StatusCode,
    location: String,
    body: impl Serialize,
) -> Result<Response, Api> {
    let mut response = (status, Json(body)).into_response();
    put_header(response.headers_mut(), "location", location)?;
    Ok(response)
}

fn gist_location(base: &str, id: &str) -> String {
    format!("{base}/api/v1/gists/{id}")
}

fn require_unarchived(row: &gist::Model) -> Result<(), Api> {
    if row.archived {
        return Err(Api::forbidden("This gist is archived and is read-only"));
    }
    Ok(())
}

#[derive(Serialize)]
struct SimpleUser {
    /// Nibble account IDs are UUID strings. OpenGist uses numeric IDs, which
    /// Nibble does not have yet; see `docs/opengist-parity.md`.
    id: String,
    login: String,
    username: String,
    /// Nibble has no avatar or Gravatar support, so this is always empty.
    avatar_url: String,
    #[serde(rename = "type")]
    kind: String,
    created_at: String,
}

#[derive(Serialize)]
struct PrivateUser {
    #[serde(flatten)]
    user: SimpleUser,
    email: String,
}

#[derive(Serialize)]
struct GistFile {
    filename: String,
    #[serde(rename = "type")]
    mime: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    size: u64,
    truncated: bool,
    content: String,
    encoding: String,
}

#[derive(Serialize)]
struct GistSimple {
    id: String,
    slug_url: String,
    owner: SimpleUser,
    title: String,
    html_url: String,
    description: String,
    public: bool,
    visibility: String,
    like_count: u64,
    fork_count: u64,
    comment_count: u64,
    clone_url: String,
    ssh_url: String,
    topics: Vec<String>,
    archived: bool,
    created_at: String,
    updated_at: String,
    expires_at: Option<String>,
}

#[derive(Serialize)]
struct GistDetails {
    #[serde(flatten)]
    simple: GistSimple,
    fork_of: Option<GistSimple>,
    forks: Vec<GistSimple>,
    files: BTreeMap<String, GistFile>,
    commits: Vec<GistCommit>,
    truncated: bool,
}

#[derive(Serialize)]
struct CommitAuthor {
    name: String,
    email: String,
}

#[derive(Serialize)]
struct CommitChangeStatus {
    files_changed: u64,
    additions: u64,
    deletions: u64,
    total: u64,
}

#[derive(Serialize)]
struct GistCommit {
    version: String,
    author: CommitAuthor,
    user: Option<SimpleUser>,
    change_status: CommitChangeStatus,
    committed_at: String,
}

fn simple_user(item: &account::Model) -> SimpleUser {
    SimpleUser {
        id: item.id.clone(),
        login: item.username.clone(),
        username: item.username.clone(),
        avatar_url: String::new(),
        kind: "User".into(),
        created_at: item.created_at.clone(),
    }
}

fn private_user(item: &account::Model) -> PrivateUser {
    PrivateUser {
        user: simple_user(item),
        email: item.email.clone(),
    }
}

/// The scheme + host root the caller sees, matching OpenGist's `apiBaseURL`.
fn base_url(app: &App, headers: &HeaderMap) -> String {
    if let Some(url) = &app.config.external_url {
        return url.origin().ascii_serialization();
    }
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .filter(|value| value.eq_ignore_ascii_case("https"))
        .map_or("http", |_| "https");
    match headers
        .get(header::HOST)
        .or_else(|| headers.get(":authority"))
        .and_then(|value| value.to_str().ok())
    {
        Some(host) => format!("{scheme}://{host}"),
        None => format!("http://localhost:{}", app.config.http_port),
    }
}

/// OpenGist's scp-style HTTP(S)/SSH clone URLs. HTTP is empty when the Git HTTP
/// transport is off, SSH is empty when the built-in SSH server is disabled.
fn ssh_url(app: &App, base: &str, owner: &str, id: &str) -> String {
    if app.config.ssh_mode == "disabled" {
        return String::new();
    }
    let host = app
        .config
        .external_ssh_domain
        .clone()
        .or_else(|| {
            url::Url::parse(base)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
        })
        .unwrap_or_else(|| "localhost".into());
    let login = app
        .config
        .ssh_user
        .as_deref()
        .map(|name| format!("{name}@"))
        .unwrap_or_default();
    let path = format!("{owner}/{id}.git");
    if app.config.ssh_port == 22 {
        format!("{login}{host}:{path}")
    } else {
        format!("ssh://{login}{host}:{}/{path}", app.config.ssh_port)
    }
}

/// The visibility condition shared with `gists::select`: not deleted, published
/// and not expired.
fn visible() -> Condition {
    Condition::all()
        .add(gist::Column::DeletedAt.is_null())
        .add(gist::Column::Revision.is_not_null())
        .add(
            Condition::any()
                .add(gist::Column::ExpiresAt.is_null())
                .add(gist::Column::ExpiresAt.gt(db::now())),
        )
}

fn query_pairs(uri: &Uri) -> Vec<(String, String)> {
    uri.query()
        .map(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default()
}

fn query_value(uri: &Uri, key: &str) -> Option<String> {
    query_pairs(uri)
        .into_iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

fn parse_page(uri: &Uri) -> usize {
    query_value(uri, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value >= 1)
        .map_or(1, |value| value as usize)
}

fn parse_per_page(uri: &Uri) -> usize {
    match query_value(uri, "per_page").and_then(|value| value.parse::<i64>().ok()) {
        Some(value) if value >= 1 => (value as usize).min(MAX_PER_PAGE),
        _ => DEFAULT_PER_PAGE,
    }
}

/// OpenGist parses `since` as RFC 3339 and answers a malformed value with a 400
/// carrying the (verbatim) `GistSimple not found` message.
fn parse_since(uri: &Uri) -> Result<Option<DateTime<Utc>>, Api> {
    match query_value(uri, "since") {
        None => Ok(None),
        Some(value) if value.is_empty() => Ok(None),
        Some(value) => DateTime::parse_from_rfc3339(&value)
            .map(|time| Some(time.with_timezone(&Utc)))
            .map_err(|_| Api::new(StatusCode::BAD_REQUEST, "GistSimple not found")),
    }
}

/// OpenGist accepts a partial or full SHA-1 as 4–40 hex characters. The bound
/// also keeps non-hex input from reaching `git` as a possible option.
fn is_sha(value: &str) -> bool {
    (4..=40).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn put_header(headers: &mut HeaderMap, name: &'static str, value: String) -> Result<(), Api> {
    headers.insert(name, HeaderValue::from_str(&value).map_err(internal)?);
    Ok(())
}

fn link_header(base: &str, uri: &Uri, page: usize, has_more: bool) -> Option<String> {
    if !has_more && page <= 1 {
        return None;
    }
    let build = |target: usize| {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in query_pairs(uri) {
            if name != "page" {
                query.append_pair(&name, &value);
            }
        }
        query.append_pair("page", &target.to_string());
        format!(
            "{}{}?{}",
            base.trim_end_matches('/'),
            uri.path(),
            query.finish()
        )
    };
    let mut links = Vec::new();
    if has_more {
        links.push(format!("<{}>; rel=\"next\"", build(page + 1)));
    }
    if page > 1 {
        links.push(format!("<{}>; rel=\"prev\"", build(page - 1)));
    }
    Some(links.join(", "))
}

fn pagination_headers(
    base: &str,
    uri: &Uri,
    page: usize,
    per_page: usize,
    has_more: bool,
    total: Option<usize>,
) -> Result<HeaderMap, Api> {
    let mut headers = HeaderMap::new();
    put_header(&mut headers, "x-page", page.to_string())?;
    put_header(&mut headers, "x-per-page", per_page.to_string())?;
    if let Some(total) = total {
        put_header(&mut headers, "x-total", total.to_string())?;
        put_header(
            &mut headers,
            "x-total-pages",
            total.div_ceil(per_page.max(1)).to_string(),
        )?;
    }
    if let Some(link) = link_header(base, uri, page, has_more) {
        put_header(&mut headers, "link", link)?;
    }
    Ok(headers)
}

async fn current(app: &App, headers: &HeaderMap) -> Result<Option<User>, Api> {
    let Some(authorization) = headers
        .get(header::AUTHORIZATION)
        .filter(|value| !value.is_empty())
    else {
        return auth::current(app, headers).await.map_err(internal);
    };
    let bad_credentials = || Api::new(StatusCode::UNAUTHORIZED, "Bad crendentials");
    let value = authorization.to_str().map_err(|_| bad_credentials())?;
    let (scheme, token) = value.split_once(' ').ok_or_else(bad_credentials)?;
    if !scheme.eq_ignore_ascii_case("Bearer") && !scheme.eq_ignore_ascii_case("Token") {
        return Err(bad_credentials());
    }
    let mut bearer =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| bad_credentials())?;
    bearer.set_sensitive(true);
    let mut token_headers = HeaderMap::new();
    token_headers.insert(header::AUTHORIZATION, bearer);
    auth::current(app, &token_headers)
        .await
        .map_err(internal)?
        .map(Some)
        .ok_or_else(bad_credentials)
}

async fn authenticated(app: &App, headers: &HeaderMap) -> Result<User, Api> {
    current(app, headers)
        .await?
        .ok_or_else(Api::unauthenticated)
}

fn check_write_scope(user: &User) -> Result<(), Api> {
    user.allow("write")
        .map_err(|_| Api::forbidden("token lacks required scope/permission"))
}

/// Enforces the instance's `require-login` policy for anonymous readers, using
/// the same setting the web UI consults through `auth::gists_policy`.
async fn require_login(app: &App, user: &Option<User>) -> Result<(), Api> {
    if user.is_none() && auth::gists_policy(app).await.map_err(internal)? {
        return Err(Api::unauthenticated());
    }
    Ok(())
}

/// Loads a gist and applies OpenGist's per-gist visibility rule: public and
/// unlisted gists are readable by anyone; private gists resolve only for their
/// owner. Hidden and missing gists are both a 404 so existence never leaks.
async fn load_visible(app: &App, user: Option<&User>, uuid: &str) -> Result<gist::Model, Api> {
    let row = gists::model(app, uuid)
        .await
        .map_err(|_| Api::new(StatusCode::NOT_FOUND, "Gist not found"))?;
    if let Err(error) = gists::can_read(app, user, &row).await {
        return Err(if error.is_unauthenticated() {
            Api::unauthenticated()
        } else {
            Api::new(StatusCode::NOT_FOUND, "Gist not found")
        });
    }
    Ok(row)
}

async fn load_user(app: &App, username: &str) -> Result<account::Model, Api> {
    account::Entity::find()
        .filter(account::Column::Username.eq(username))
        .one(&app.db)
        .await
        .map_err(internal)?
        .ok_or_else(|| Api::new(StatusCode::NOT_FOUND, "User not found"))
}

async fn gist_owner(app: &App, owner_id: &str) -> Result<account::Model, Api> {
    account::Entity::find_by_id(owner_id)
        .one(&app.db)
        .await
        .map_err(internal)?
        .ok_or_else(|| {
            Api::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to serialize gist",
            )
        })
}

async fn simple(app: &App, base: &str, row: &gist::Model) -> Result<GistSimple, Api> {
    let owner = gist_owner(app, &row.owner_id).await?;
    let like_count = star::Entity::find()
        .filter(star::Column::GistId.eq(&row.id))
        .count(&app.db)
        .await
        .map_err(internal)?;
    let fork_count = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::ForkOf.eq(&row.id))
        .count(&app.db)
        .await
        .map_err(internal)?;
    let comment_count = comment::Entity::find()
        .filter(comment::Column::GistId.eq(&row.id))
        .count(&app.db)
        .await
        .map_err(internal)?;
    let topics: Vec<String> = serde_json::from_value(row.topics.clone()).unwrap_or_default();
    let id = row.id.clone();
    let owner_name = owner.username.clone();
    let slug = crate::transport::canonical_name(app, &row.owner_id, &id)
        .await
        .map_err(internal)?
        .unwrap_or_else(|| id.clone());
    let clone_url = if app.config.git_http {
        format!("{base}/{owner_name}/{slug}.git")
    } else {
        String::new()
    };
    Ok(GistSimple {
        html_url: format!("{base}/{owner_name}/{slug}"),
        clone_url,
        ssh_url: ssh_url(app, base, &owner_name, &slug),
        slug_url: slug,
        owner: simple_user(&owner),
        id,
        title: row.title.clone(),
        description: row.description.clone(),
        public: row.visibility == "public",
        visibility: row.visibility.clone(),
        like_count,
        fork_count,
        comment_count,
        topics,
        archived: row.archived,
        created_at: row.created_at.clone(),
        updated_at: row.updated_at.clone(),
        expires_at: row.expires_at.clone(),
    })
}

fn char_boundary(text: &str, limit: usize) -> usize {
    let mut end = limit.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

async fn file_tree(
    app: &App,
    id: &str,
    revision: &str,
) -> Result<(BTreeMap<String, String>, Vec<String>), Api> {
    let id_owned = id.to_owned();
    let revision_owned = revision.to_owned();
    gists::git_call(app, move |git| {
        git.view_files(&id_owned, Some(&revision_owned))
    })
    .await
    .map_err(|_| Api::new(StatusCode::INTERNAL_SERVER_ERROR, "failed to list files"))
}

/// Builds the `files` object for a revision, applying OpenGist's truncation
/// limits: at most 50 entries (the gist is marked truncated past that) and at
/// most `TRUNCATE_LIMIT` bytes per text file. Binary blobs are base64 encoded.
async fn files_at(
    app: &App,
    id: &str,
    revision: &str,
) -> Result<(BTreeMap<String, GistFile>, bool), Api> {
    let (text, binary) = file_tree(app, id, revision).await?;

    let mut entries: Vec<(String, bool)> = text
        .keys()
        .map(|name| (name.clone(), true))
        .chain(binary.iter().map(|name| (name.clone(), false)))
        .collect();
    entries.sort();
    let truncated = entries.len() > MAX_FILES;
    entries.truncate(MAX_FILES);

    let mut files = BTreeMap::new();
    for (name, is_text) in entries {
        let file = if is_text {
            let content = text.get(&name).cloned().unwrap_or_default();
            let size = content.len() as u64;
            let file_truncated = content.len() > TRUNCATE_LIMIT;
            let content = if file_truncated {
                let end = char_boundary(&content, TRUNCATE_LIMIT);
                content[..end].to_owned()
            } else {
                content
            };
            GistFile {
                filename: name.clone(),
                mime: mime_guess::from_path(&name)
                    .first_or_text_plain()
                    .to_string(),
                language: None,
                size,
                truncated: file_truncated,
                content,
                encoding: "utf-8".into(),
            }
        } else {
            let id_owned = id.to_owned();
            let revision_owned = revision.to_owned();
            let filename = name.clone();
            let bytes = gists::git_call(app, move |git| {
                git.read(&id_owned, Some(&revision_owned), &filename)
            })
            .await
            .map_err(|_| Api::new(StatusCode::INTERNAL_SERVER_ERROR, "failed to read file"))?;
            GistFile {
                filename: name.clone(),
                mime: mime_guess::from_path(&name)
                    .first_or_octet_stream()
                    .to_string(),
                language: None,
                size: bytes.len() as u64,
                truncated: false,
                content: STANDARD.encode(&bytes),
                encoding: "base64".into(),
            }
        };
        files.insert(name, file);
    }
    Ok((files, truncated))
}

async fn commit(app: &App, revision: crate::git::CommitDetail) -> Result<GistCommit, Api> {
    let user = if revision.email.is_empty() {
        None
    } else {
        account::Entity::find()
            .filter(account::Column::Email.eq(&revision.email))
            .one(&app.db)
            .await
            .map_err(internal)?
            .map(|item| simple_user(&item))
    };
    Ok(GistCommit {
        version: revision.sha,
        author: CommitAuthor {
            name: revision.author,
            email: revision.email,
        },
        user,
        change_status: CommitChangeStatus {
            files_changed: revision.files_changed,
            additions: revision.additions,
            deletions: revision.deletions,
            total: revision.additions + revision.deletions,
        },
        committed_at: revision.date,
    })
}

async fn history_page(
    app: &App,
    id: &str,
    revision: &str,
    offset: u64,
    limit: u64,
) -> Result<Vec<crate::git::CommitDetail>, Api> {
    let (id, revision) = (id.to_owned(), revision.to_owned());
    gists::git_call(app, move |git| {
        git.history_page(&id, &revision, offset, limit)
    })
    .await
    .map_err(|_| {
        Api::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to read commit log",
        )
    })
}

async fn select_revision(app: &App, row: &gist::Model, sha: &str) -> Result<Option<String>, Api> {
    if !is_sha(sha) {
        return Err(Api::new(StatusCode::BAD_REQUEST, "Invalid revision format"));
    }
    let published = row.revision.as_deref().ok_or_else(Api::internal)?;
    if sha.eq_ignore_ascii_case(published) {
        return Ok(Some(published.to_owned()));
    }
    let (id, published, sha) = (
        row.id.clone(),
        published.to_owned(),
        sha.to_ascii_lowercase(),
    );
    gists::git_call(app, move |git| {
        git.published_revision(&id, &published, &sha)
    })
    .await
    .map_err(internal)
}

async fn public_forks(app: &App, base: &str, id: &str) -> Result<Vec<GistSimple>, Api> {
    let mut rows = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::ForkOf.eq(id))
        .filter(gist::Column::Visibility.eq("public"))
        .all(&app.db)
        .await
        .map_err(internal)?;
    rows.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then(left.id.cmp(&right.id))
    });
    let mut forks = Vec::with_capacity(rows.len().min(10));
    for row in rows.iter().take(10) {
        forks.push(simple(app, base, row).await?);
    }
    Ok(forks)
}

async fn detail(
    app: &App,
    base: &str,
    viewer: Option<&User>,
    row: &gist::Model,
    revision: &str,
) -> Result<GistDetails, Api> {
    let summary = simple(app, base, row).await?;
    let (files, truncated) = files_at(app, &row.id, revision).await?;
    let history = history_page(app, &row.id, revision, 0, 10).await?;
    let mut commits = Vec::with_capacity(history.len());
    for revision in history {
        commits.push(commit(app, revision).await?);
    }
    let fork_of = match row.fork_of.as_deref() {
        Some(parent_id) => match load_visible(app, viewer, parent_id).await {
            Ok(parent) => Some(simple(app, base, &parent).await?),
            Err(Api(StatusCode::NOT_FOUND, _)) => None,
            Err(error) => return Err(error),
        },
        None => None,
    };
    let forks = public_forks(app, base, &row.id).await?;
    Ok(GistDetails {
        simple: summary,
        fork_of,
        forks,
        files,
        commits,
        truncated,
    })
}

/// Shared list plumbing: filtering by `since`, ordering, paging and the
/// `X-*` / `Link` response headers.
async fn list_response(
    app: &App,
    headers: &HeaderMap,
    uri: &Uri,
    mut rows: Vec<gist::Model>,
) -> Result<Response, Api> {
    if let Some(since) = parse_since(uri)? {
        rows.retain(|row| {
            DateTime::parse_from_rfc3339(&row.updated_at)
                .map(|time| time.with_timezone(&Utc) > since)
                .unwrap_or(false)
        });
    }
    gist_page(app, headers, uri, rows).await
}

async fn gist_page(
    app: &App,
    headers: &HeaderMap,
    uri: &Uri,
    mut rows: Vec<gist::Model>,
) -> Result<Response, Api> {
    let page = parse_page(uri);
    let per_page = parse_per_page(uri);
    rows.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then(left.id.cmp(&right.id))
    });
    let total = rows.len();
    let offset = (page - 1).saturating_mul(per_page);
    let has_more = total > offset.saturating_add(per_page);
    let base = base_url(app, headers);
    let mut out = Vec::with_capacity(per_page.min(total));
    for row in rows.iter().skip(offset).take(per_page) {
        out.push(simple(app, &base, row).await?);
    }
    let mut response = Json(out).into_response();
    let pagination = pagination_headers(&base, uri, page, per_page, has_more, Some(total))?;
    response.headers_mut().extend(pagination);
    Ok(response)
}

async fn list_gists(
    State(app): State<App>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let user = current(&app, &headers).await?;
    require_login(&app, &user).await?;
    let mut query = gist::Entity::find().filter(visible());
    match &user {
        // Every Nibble token scope includes read, so an authenticated caller
        // sees all of their own gists, matching OpenGist's `gist:read` path.
        Some(user) => query = query.filter(gist::Column::OwnerId.eq(&user.id)),
        // Anonymous callers get every public gist, like `/gists/public`.
        None => query = query.filter(gist::Column::Visibility.eq("public")),
    }
    let rows = query.all(&app.db).await.map_err(internal)?;
    list_response(&app, &headers, &uri, rows).await
}

async fn list_public(
    State(app): State<App>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let user = current(&app, &headers).await?;
    require_login(&app, &user).await?;
    let rows = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::Visibility.eq("public"))
        .all(&app.db)
        .await
        .map_err(internal)?;
    list_response(&app, &headers, &uri, rows).await
}

async fn get_gist(
    State(app): State<App>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
) -> Result<Response, Api> {
    let user = current(&app, &headers).await?;
    let row = load_visible(&app, user.as_ref(), &uuid).await?;
    let base = base_url(&app, &headers);
    let revision = row.revision.as_deref().ok_or_else(Api::internal)?;
    Ok(Json(detail(&app, &base, user.as_ref(), &row, revision).await?).into_response())
}

async fn get_revision(
    State(app): State<App>,
    headers: HeaderMap,
    Path((uuid, sha)): Path<(String, String)>,
) -> Result<Response, Api> {
    let user = current(&app, &headers).await?;
    let row = load_visible(&app, user.as_ref(), &uuid).await?;
    let sha = select_revision(&app, &row, &sha)
        .await?
        .ok_or_else(|| Api::new(StatusCode::NOT_FOUND, "Revision not found"))?;
    let base = base_url(&app, &headers);
    detail(&app, &base, user.as_ref(), &row, &sha)
        .await
        .map(|details| Json(details).into_response())
}

async fn list_commits(
    State(app): State<App>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let user = current(&app, &headers).await?;
    let row = load_visible(&app, user.as_ref(), &uuid).await?;
    let page = parse_page(&uri);
    let per_page = parse_per_page(&uri);
    let published = row.revision.as_deref().ok_or_else(Api::internal)?;
    let offset = (page - 1).saturating_mul(per_page);
    // Git's skip parameter is bounded by a signed int.
    let history = if offset <= i32::MAX as usize {
        history_page(
            &app,
            &row.id,
            published,
            offset as u64,
            (per_page + 1) as u64,
        )
        .await?
    } else {
        Vec::new()
    };
    let has_more = history.len() > per_page;
    let mut out = Vec::with_capacity(history.len().min(per_page));
    for revision in history.into_iter().take(per_page) {
        out.push(commit(&app, revision).await?);
    }
    let base = base_url(&app, &headers);
    let mut response = Json(out).into_response();
    // Commits deliberately omit X-Total / X-Total-Pages, like OpenGist.
    let pagination = pagination_headers(&base, &uri, page, per_page, has_more, None)?;
    response.headers_mut().extend(pagination);
    Ok(response)
}

async fn raw_file(
    State(app): State<App>,
    headers: HeaderMap,
    Path((uuid, sha, filename)): Path<(String, String, String)>,
) -> Result<Response, Api> {
    let user = current(&app, &headers).await?;
    let row = load_visible(&app, user.as_ref(), &uuid).await?;
    let missing = || Api::new(StatusCode::NOT_FOUND, "File not found");
    let revision = select_revision(&app, &row, &sha)
        .await?
        .ok_or_else(missing)?;
    let id = row.id;
    let filename_owned = filename.clone();
    let bytes = gists::git_call(&app, move |git| {
        git.read(&id, Some(&revision), &filename_owned)
    })
    .await
    .map_err(|_| missing())?;
    Ok(raw_response(bytes, &filename))
}

fn raw_response(bytes: Vec<u8>, filename: &str) -> Response {
    let display = filename.rsplit('/').next().unwrap_or(filename);
    let guess = mime_guess::from_path(filename).first_or_octet_stream();
    let essence = guess.essence_str().to_owned();
    let is_text = std::str::from_utf8(&bytes).is_ok() && !bytes.contains(&0);
    let embeddable = essence.starts_with("image/") || essence == "application/pdf";
    let content_type = if embeddable {
        guess.to_string()
    } else if is_text {
        "text/plain; charset=utf-8".into()
    } else {
        "application/octet-stream".into()
    };

    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&content_type) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let escaped =
        percent_encoding::utf8_percent_encode(display, percent_encoding::NON_ALPHANUMERIC);
    if let Ok(value) = HeaderValue::from_str(&format!("inline; filename=\"{escaped}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    if essence == "image/svg+xml" {
        headers.insert(
            "content-security-policy",
            HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
        );
    } else if essence == "application/pdf" {
        headers.insert(
            "content-security-policy",
            HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'"),
        );
    }
    response
}

async fn get_user(State(app): State<App>, headers: HeaderMap) -> Result<Response, Api> {
    let user = current(&app, &headers)
        .await?
        .ok_or_else(Api::unauthenticated)?;
    let item = account::Entity::find_by_id(&user.id)
        .one(&app.db)
        .await
        .map_err(internal)?
        .ok_or_else(|| Api::new(StatusCode::NOT_FOUND, "User not found"))?;
    Ok(Json(private_user(&item)).into_response())
}

async fn get_user_by_id(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Api> {
    require_login(&app, &current(&app, &headers).await?).await?;
    let item = account::Entity::find_by_id(&id)
        .one(&app.db)
        .await
        .map_err(internal)?
        .ok_or_else(|| Api::new(StatusCode::NOT_FOUND, "User not found"))?;
    Ok(Json(simple_user(&item)).into_response())
}

async fn get_user_by_username(
    State(app): State<App>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Result<Response, Api> {
    require_login(&app, &current(&app, &headers).await?).await?;
    Ok(Json(simple_user(&load_user(&app, &username).await?)).into_response())
}

/// Only the named user themselves see past public visibility, matching
/// OpenGist's `userVisibleAs` soft-scope rule.
fn visibility_scope(viewer: &Option<User>, target: &account::Model) -> Condition {
    if viewer.as_ref().is_some_and(|user| user.id == target.id) {
        Condition::all()
    } else {
        Condition::all().add(gist::Column::Visibility.eq("public"))
    }
}

async fn list_user_gists(
    State(app): State<App>,
    headers: HeaderMap,
    Path(username): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let viewer = current(&app, &headers).await?;
    require_login(&app, &viewer).await?;
    let target = load_user(&app, &username).await?;
    let rows = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::OwnerId.eq(&target.id))
        .filter(visibility_scope(&viewer, &target))
        .all(&app.db)
        .await
        .map_err(internal)?;
    list_response(&app, &headers, &uri, rows).await
}

async fn list_user_liked(
    State(app): State<App>,
    headers: HeaderMap,
    Path(username): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let viewer = current(&app, &headers).await?;
    require_login(&app, &viewer).await?;
    let target = load_user(&app, &username).await?;
    let ids: Vec<String> = star::Entity::find()
        .filter(star::Column::AccountId.eq(&target.id))
        .all(&app.db)
        .await
        .map_err(internal)?
        .into_iter()
        .map(|item| item.gist_id)
        .collect();
    let rows = if ids.is_empty() {
        Vec::new()
    } else {
        gist::Entity::find()
            .filter(visible())
            .filter(gist::Column::Id.is_in(ids))
            .filter(visibility_scope(&viewer, &target))
            .all(&app.db)
            .await
            .map_err(internal)?
    };
    list_response(&app, &headers, &uri, rows).await
}

async fn list_user_forked(
    State(app): State<App>,
    headers: HeaderMap,
    Path(username): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let viewer = current(&app, &headers).await?;
    require_login(&app, &viewer).await?;
    let target = load_user(&app, &username).await?;
    let rows = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::OwnerId.eq(&target.id))
        .filter(gist::Column::ForkOf.is_not_null())
        .filter(visibility_scope(&viewer, &target))
        .all(&app.db)
        .await
        .map_err(internal)?;
    list_response(&app, &headers, &uri, rows).await
}

#[cfg(test)]
mod tests {
    mod cli;
    mod contract;
    mod writes;

    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{HeaderMap, Request, StatusCode, header},
    };
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tower::ServiceExt;

    use crate::{App, config::Config};

    async fn fixture() -> anyhow::Result<(TempDir, App)> {
        let root = tempfile::tempdir()?;
        let config = root.path().join("config.yml");
        let mut values = serde_yaml::Mapping::new();
        values.insert(
            "data-dir".into(),
            root.path().to_string_lossy().as_ref().into(),
        );
        values.insert("ssh.git-enabled".into(), "disabled".into());
        if let Some(uri) = std::env::var_os("NIBBLE_COMPAT_TEST_DB_URI") {
            values.insert("db-uri".into(), uri.to_string_lossy().as_ref().into());
        }
        std::fs::write(&config, serde_yaml::to_string(&values)?)?;
        let app = App::new(Config::load(Some(&config))?).await?;
        Ok((root, app))
    }

    fn compat_router(app: App) -> Router {
        Router::new()
            .merge(crate::auth::routes())
            .merge(crate::gists::routes())
            .merge(super::routes())
            .with_state(app)
    }

    struct Reply {
        status: StatusCode,
        headers: HeaderMap,
        cookie: Option<String>,
        body: Vec<u8>,
    }

    impl Reply {
        fn json(&self) -> Value {
            serde_json::from_slice(&self.body).expect("json body")
        }
    }

    async fn request(
        router: &Router,
        method: &str,
        uri: &str,
        credential: Option<&str>,
        payload: Option<Value>,
    ) -> anyhow::Result<Reply> {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(value) = credential {
            let name = if value.split_once(' ').is_some_and(|(scheme, _)| {
                scheme.eq_ignore_ascii_case("Bearer") || scheme.eq_ignore_ascii_case("Token")
            }) {
                header::AUTHORIZATION
            } else {
                header::COOKIE
            };
            builder = builder.header(name, value);
        }
        let body = if let Some(payload) = payload {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&payload)?)
        } else {
            Body::empty()
        };
        let response = router.clone().oneshot(builder.body(body)?).await?;
        let cookie = response
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .and_then(|line| line.split(';').next())
            .map(str::to_owned);
        let status = response.status();
        let headers = response.headers().clone();
        let body = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await?
            .to_vec();
        Ok(Reply {
            status,
            headers,
            cookie,
            body,
        })
    }

    async fn register(router: &Router, username: &str) -> anyhow::Result<String> {
        let reply = request(
            router,
            "POST",
            "/api/auth/register",
            None,
            Some(json!({"username": username, "password": "fixture-passphrase-only"})),
        )
        .await?;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        reply
            .cookie
            .ok_or_else(|| anyhow::anyhow!("missing session cookie"))
    }

    async fn create_gist(
        router: &Router,
        cookie: &str,
        visibility: &str,
    ) -> anyhow::Result<String> {
        let reply = request(
            router,
            "POST",
            "/api/gists",
            Some(cookie),
            Some(json!({
                "title": "Test",
                "visibility": visibility,
                "files": {"file.txt": "hello\n"}
            })),
        )
        .await?;
        assert_eq!(
            reply.status,
            StatusCode::CREATED,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        reply.json()["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("missing gist id"))
    }

    #[tokio::test]
    async fn gist_detail_shape_and_visibility() -> anyhow::Result<()> {
        let (_root, app) = fixture().await?;
        let router = compat_router(app);
        let alice = register(&router, "alice").await?;

        let public = create_gist(&router, &alice, "public").await?;
        let reply = request(
            &router,
            "GET",
            &format!("/api/v1/gists/{public}"),
            None,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
        let body = reply.json();
        assert_eq!(body["id"], json!(public));
        assert_eq!(body["owner"]["login"], json!("alice"));
        assert!(!body["owner"]["id"].as_str().unwrap_or_default().is_empty());
        assert_eq!(body["visibility"], json!("public"));
        assert_eq!(body["slug_url"], json!(public));
        assert_eq!(body["fork_of"], Value::Null);
        assert_eq!(body["files"]["file.txt"]["content"], json!("hello\n"));

        // Unlisted is URL-shareable: readable by anyone with the id.
        let unlisted = create_gist(&router, &alice, "unlisted").await?;
        let reply = request(
            &router,
            "GET",
            &format!("/api/v1/gists/{unlisted}"),
            None,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);

        // Private is hidden from guests but resolves for its owner.
        let private = create_gist(&router, &alice, "private").await?;
        let reply = request(
            &router,
            "GET",
            &format!("/api/v1/gists/{private}"),
            None,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        assert_eq!(reply.json()["message"], json!("Gist not found"));

        let reply = request(
            &router,
            "GET",
            &format!("/api/v1/gists/{private}"),
            Some(&alice),
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
        Ok(())
    }

    #[tokio::test]
    async fn public_list_pagination() -> anyhow::Result<()> {
        let (_root, app) = fixture().await?;
        let router = compat_router(app);
        let alice = register(&router, "alice").await?;
        for _ in 0..3 {
            create_gist(&router, &alice, "public").await?;
        }

        let reply = request(
            &router,
            "GET",
            "/api/v1/gists/public?per_page=2",
            None,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json().as_array().map(Vec::len), Some(2));
        assert_eq!(reply.headers.get("x-total").unwrap().to_str()?, "3");
        assert_eq!(reply.headers.get("x-total-pages").unwrap().to_str()?, "2");
        let link = reply.headers.get("link").unwrap().to_str()?;
        assert!(link.contains("rel=\"next\""), "{link}");
        assert!(link.contains("page=2"), "{link}");

        let reply = request(
            &router,
            "GET",
            "/api/v1/gists/public?per_page=2&page=2",
            None,
            None,
        )
        .await?;
        assert_eq!(reply.json().as_array().map(Vec::len), Some(1));
        let link = reply.headers.get("link").unwrap().to_str()?;
        assert!(link.contains("rel=\"prev\""), "{link}");
        Ok(())
    }

    #[tokio::test]
    async fn revision_commits_and_raw() -> anyhow::Result<()> {
        let (_root, app) = fixture().await?;
        let router = compat_router(app);
        let alice = register(&router, "alice").await?;
        let id = create_gist(&router, &alice, "public").await?;

        let reply = request(
            &router,
            "GET",
            &format!("/api/v1/gists/{id}/commits"),
            None,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
        let commits = reply.json();
        let sha = commits[0]["version"].as_str().unwrap().to_owned();
        assert_eq!(sha.len(), 40);
        assert_eq!(
            commits[0]["author"],
            json!({
                "name": "alice", "email": "noreply@nibble.local"
            })
        );
        assert_eq!(
            commits[0]["change_status"],
            json!({
                "files_changed": 1, "additions": 1, "deletions": 0, "total": 1
            })
        );

        let reply = request(
            &router,
            "GET",
            &format!("/api/v1/gists/{id}/{sha}"),
            None,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            reply.json()["files"]["file.txt"]["content"],
            json!("hello\n")
        );

        let reply = request(
            &router,
            "GET",
            &format!("/api/v1/gists/{id}/zzzz"),
            None,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(reply.json()["message"], json!("Invalid revision format"));

        let reply = request(
            &router,
            "GET",
            &format!("/api/v1/gists/{id}/files/{sha}/file.txt"),
            None,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body, b"hello\n");
        assert_eq!(
            reply
                .headers
                .get("x-content-type-options")
                .unwrap()
                .to_str()?,
            "nosniff"
        );

        let reply = request(
            &router,
            "GET",
            &format!("/api/v1/gists/{id}/files/{sha}/missing.txt"),
            None,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        Ok(())
    }

    #[tokio::test]
    async fn user_listing() -> anyhow::Result<()> {
        let (_root, app) = fixture().await?;
        let router = compat_router(app);
        let alice = register(&router, "alice").await?;
        let id = create_gist(&router, &alice, "public").await?;

        let reply = request(&router, "GET", "/api/v1/users/alice", None, None).await?;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json()["login"], json!("alice"));

        let reply = request(&router, "GET", "/api/v1/users/nobody", None, None).await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);

        let reply = request(&router, "GET", "/api/v1/user", None, None).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert_eq!(reply.json()["message"], json!("Requires authentication"));

        let reply = request(&router, "GET", "/api/v1/user", Some(&alice), None).await?;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(reply.json().get("email").is_some());

        let reply = request(&router, "GET", "/api/v1/users/alice/gists", None, None).await?;
        assert_eq!(reply.status, StatusCode::OK);
        let body = reply.json();
        assert_eq!(body.as_array().map(Vec::len), Some(1));
        assert_eq!(body[0]["id"], json!(id));
        Ok(())
    }
}
