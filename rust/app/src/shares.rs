//! Private gist snapshots published only through the browser share page.

mod store;
mod visitor;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    routing::{get, patch, post},
};
use chrono::{DateTime, SecondsFormat, Utc};
use rand::rngs::OsRng;
use sea_orm::{
    ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set, sea_query::Expr,
};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::sync::Semaphore;
use uuid::{Uuid, Version};

use crate::{
    App,
    auth::{self, User},
    db::{self, gist},
    error::{Error, Result},
};

use store::{ShareRow, share};
pub(crate) use store::{erase_account, migrate};

const MIN_PASSWORD_BYTES: usize = 8;
const MAX_PASSWORD_BYTES: usize = 1024;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/gists/{id}/shares", post(create))
        .route("/api/settings/shares", get(list))
        .route("/api/settings/shares/{id}", patch(edit).delete(revoke))
        .route("/api/settings/shares/{id}/url", post(copy_url))
        .route("/api/web-shares/{id}/open", post(visitor::open))
        .layer(DefaultBodyLimit::max(8 * 1024))
}

pub(crate) fn is_share_id(id: &str) -> bool {
    id.len() == 36
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f' | b'-'))
        && Uuid::try_parse(id).is_ok_and(|uuid| uuid.get_version() == Some(Version::Random))
}

#[derive(Clone, Copy)]
pub(crate) enum ResponsePolicy {
    Default,
    Api,
    Document,
}

impl ResponsePolicy {
    pub(crate) fn for_path(path: &str) -> Self {
        let creates_share = path
            .strip_prefix("/api/gists/")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(_, endpoint)| endpoint == "shares");
        if is_document_path(path) {
            Self::Document
        } else if path.starts_with("/api/web-shares/")
            || path == "/api/settings/shares"
            || path.starts_with("/api/settings/shares/")
            || creates_share
        {
            Self::Api
        } else {
            Self::Default
        }
    }

    pub(crate) fn is_api(self) -> bool {
        matches!(self, Self::Api)
    }

    pub(crate) fn apply(self, headers: &mut HeaderMap) {
        if matches!(self, Self::Default) {
            return;
        }
        for (name, value) in [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                HeaderName::from_static("x-robots-tag"),
                "noindex, nofollow, noarchive, nosnippet",
            ),
            (
                HeaderName::from_static("cross-origin-resource-policy"),
                "same-origin",
            ),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        if matches!(self, Self::Document) {
            headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
            headers.insert(
                HeaderName::from_static("content-security-policy"),
                HeaderValue::from_static(concat!(
                    "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; ",
                    "img-src 'self' data:; font-src 'self'; connect-src 'self'; form-action 'self'; ",
                    "frame-ancestors 'none'; base-uri 'none'"
                )),
            );
        }
    }
}

pub(crate) fn is_document_path(path: &str) -> bool {
    path.strip_prefix("/share/").is_some_and(is_share_id)
}

pub(crate) struct Checks {
    slots: Arc<Semaphore>,
    git_reads: Arc<Semaphore>,
    #[cfg(test)]
    before_final_check: tokio::sync::Mutex<Option<Arc<tests::VerificationGate>>>,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(2)),
            git_reads: Arc::new(Semaphore::new(4)),
            #[cfg(test)]
            before_final_check: Default::default(),
        }
    }
}

impl Checks {
    async fn hash(&self, password: String) -> Result<String> {
        if !(MIN_PASSWORD_BYTES..=MAX_PASSWORD_BYTES).contains(&password.len()) {
            return Err(Error::bad("Use a share password between 8 and 1024 bytes"));
        }
        let permit = self.slots.clone().acquire_owned().await?;
        Ok(tokio::task::spawn_blocking(move || {
            let _permit = permit;
            Argon2::default()
                .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
                .map(|hash| hash.to_string())
                .map_err(|error| anyhow::anyhow!("hashing share credential: {error}"))
        })
        .await??)
    }
}

#[derive(Deserialize)]
struct Create {
    expires_at: Option<String>,
    password: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(tag = "action", content = "value", rename_all = "snake_case")]
enum PasswordChange {
    #[default]
    Keep,
    Clear,
    Set(String),
}

#[derive(Deserialize)]
struct Edit {
    version: String,
    #[serde(deserialize_with = "required_nullable")]
    expires_at: Option<String>,
    #[serde(default)]
    password: PasswordChange,
}

fn required_nullable<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    Option::<String>::deserialize(deserializer)
}

#[derive(Serialize)]
struct ShareUrl {
    url: String,
}

#[derive(Serialize)]
struct CreatedShare {
    share: ShareSummary,
    url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ShareStatus {
    Active,
    Expired,
    Unavailable,
}

#[derive(Serialize)]
struct ShareSummary {
    id: String,
    gist_id: String,
    title: String,
    revision: String,
    created_at: String,
    expires_at: Option<String>,
    password_protected: bool,
    version: String,
    status: ShareStatus,
}

impl From<ShareRow> for ShareSummary {
    fn from(row: ShareRow) -> Self {
        let status = if row
            .source_expires_at
            .as_ref()
            .is_some_and(|deadline| *deadline <= db::now())
        {
            ShareStatus::Unavailable
        } else if row
            .expires_at
            .is_some_and(|deadline| deadline <= Utc::now().timestamp())
        {
            ShareStatus::Expired
        } else {
            ShareStatus::Active
        };
        Self {
            id: row.id,
            gist_id: row.gist_id,
            title: row.title,
            revision: row.revision,
            created_at: row.created_at,
            expires_at: row.expires_at.and_then(format_expiry),
            password_protected: row.password_protected,
            version: row.version,
            status,
        }
    }
}

fn format_expiry(timestamp: i64) -> Option<String> {
    DateTime::from_timestamp(timestamp, 0)
        .map(|value| value.to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn expiry(value: Option<&str>) -> Result<Option<i64>> {
    value
        .map(|text| {
            DateTime::parse_from_rfc3339(text)
                .map(|time| time.timestamp())
                .map_err(|_| Error::bad("Use an RFC 3339 expiry date"))
        })
        .transpose()
}

async fn owner(app: &App, headers: &HeaderMap) -> Result<User> {
    let user = auth::require(app, headers).await?;
    user.session_only()?;
    Ok(user)
}

fn seal_binding(owner_id: &str, id: &str) -> String {
    format!("nibble:web-share:v1:{owner_id}:{id}")
}

fn url(id: &str, token: &str) -> String {
    format!("/share/{id}#{token}")
}

async fn create(
    State(app): State<App>,
    headers: HeaderMap,
    Path(gist_id): Path<String>,
    Json(input): Json<Create>,
) -> Result<(StatusCode, Json<CreatedShare>)> {
    let user = owner(&app, &headers).await?;
    let row = gist::Entity::find_by_id(&gist_id)
        .filter(gist::Column::OwnerId.eq(&user.id))
        .filter(store::eligible_source())
        .one(&app.db)
        .await?
        .ok_or_else(Error::missing)?;
    let expires_at = expiry(input.expires_at.as_deref())?;
    if expires_at.is_some_and(|deadline| deadline <= Utc::now().timestamp()) {
        return Err(Error::bad("Choose a future expiry date"));
    }
    let password_hash = match input.password {
        Some(password) => Some(app.shares.hash(password).await?),
        None => None,
    };
    let protected = password_hash.is_some();
    let revision = row.revision.clone().ok_or_else(Error::missing)?;
    let id = Uuid::new_v4().to_string();
    let token = auth::random_secret();
    let seal = crate::secrets::encrypt(&app.config.key, &seal_binding(&user.id, &id), &token)?;
    let created = db::now();
    let version = Uuid::new_v4().to_string();
    store::create(
        &app.db,
        &row.updated_at,
        share::ActiveModel {
            id: Set(id.clone()),
            owner_id: Set(user.id),
            gist_id: Set(gist_id.clone()),
            title: Set(row.title.clone()),
            revision: Set(revision.clone()),
            description: Set(row.description),
            token_digest: Set(auth::digest(&token)),
            token_seal: Set(seal),
            password_hash: Set(password_hash),
            created_at: Set(created.clone()),
            expires_at: Set(expires_at),
            version: Set(version.clone()),
            attempt_count: Set(0),
            attempt_window_end: Set(0),
        },
    )
    .await?;
    let share = ShareRow {
        id: id.clone(),
        gist_id,
        title: row.title,
        revision,
        created_at: created,
        expires_at,
        password_protected: protected,
        version,
        source_expires_at: row.expires_at,
    }
    .into();
    Ok((
        StatusCode::CREATED,
        Json(CreatedShare {
            share,
            url: url(&id, &token),
        }),
    ))
}

async fn list(State(app): State<App>, headers: HeaderMap) -> Result<Json<Vec<ShareSummary>>> {
    let user = owner(&app, &headers).await?;
    let rows = store::summaries(&user.id)
        .order_by_desc(share::Column::CreatedAt)
        .order_by_desc(share::Column::Id)
        .into_model::<ShareRow>()
        .all(&app.db)
        .await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

async fn edit(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Edit>,
) -> Result<Json<ShareSummary>> {
    let user = owner(&app, &headers).await?;
    let current = store::owner_share(&app.db, &user.id, &id).await?;
    if current.version != input.version {
        return Err(Error::conflict("The share changed. Reload before saving."));
    }
    let expires_at = expiry(input.expires_at.as_deref())?;
    if expires_at != current.expires_at
        && expires_at.is_some_and(|deadline| deadline <= Utc::now().timestamp())
    {
        return Err(Error::bad("Choose a future expiry date"));
    }
    let hash = match input.password {
        PasswordChange::Keep => None,
        PasswordChange::Clear => Some(None),
        PasswordChange::Set(password) => Some(Some(app.shares.hash(password).await?)),
    };
    if expires_at == current.expires_at
        && (hash.is_none() || matches!(hash, Some(None)) && !current.password_protected)
    {
        return Ok(Json(current.into()));
    }
    let version = Uuid::new_v4().to_string();
    let mut update = share::Entity::update_many()
        .col_expr(share::Column::ExpiresAt, Expr::value(expires_at))
        .col_expr(share::Column::Version, Expr::value(&version))
        .filter(share::Column::Id.eq(&id))
        .filter(share::Column::OwnerId.eq(&user.id))
        .filter(share::Column::Version.eq(&input.version))
        .filter(share::Column::GistId.in_subquery(store::eligible_source_ids(&user.id)));
    let mut protected = current.password_protected;
    if let Some(hash) = hash {
        protected = hash.is_some();
        update = update
            .col_expr(share::Column::PasswordHash, Expr::value(hash))
            .col_expr(share::Column::AttemptCount, Expr::value(0))
            .col_expr(share::Column::AttemptWindowEnd, Expr::value(0));
    }
    if update.exec(&app.db).await?.rows_affected == 0 {
        store::owner_share(&app.db, &user.id, &id).await?;
        return Err(Error::conflict("The share changed. Reload before saving."));
    }
    Ok(Json(
        ShareRow {
            expires_at,
            version,
            password_protected: protected,
            ..current
        }
        .into(),
    ))
}

async fn copy_url(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<ShareUrl>> {
    let user = owner(&app, &headers).await?;
    if !is_share_id(&id) {
        return Err(Error::missing());
    }
    let (seal, expires_at, source_expires_at) = store::available(&id)
        .filter(share::Column::OwnerId.eq(&user.id))
        .select_only()
        .column(share::Column::TokenSeal)
        .column(share::Column::ExpiresAt)
        .column_as(gist::Column::ExpiresAt, "source_expires_at")
        .into_tuple::<(String, Option<i64>, Option<String>)>()
        .one(&app.db)
        .await?
        .ok_or_else(Error::missing)?;
    store::check_deadlines(expires_at, source_expires_at.as_deref())?;
    let token = crate::secrets::decrypt(&app.config.key, &seal_binding(&user.id, &id), &seal)
        .map_err(|_| Error::conflict("The share URL cannot be recovered. Create a new share."))?;
    Ok(Json(ShareUrl {
        url: url(&id, &token),
    }))
}

async fn revoke(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let user = owner(&app, &headers).await?;
    if !is_share_id(&id) {
        return Err(Error::missing());
    }
    if share::Entity::delete_by_id(id)
        .filter(share::Column::OwnerId.eq(&user.id))
        .exec(&app.db)
        .await?
        .rows_affected
        == 0
    {
        return Err(Error::missing());
    }
    Ok(StatusCode::NO_CONTENT)
}
