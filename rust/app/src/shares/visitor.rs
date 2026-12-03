use std::collections::BTreeMap;

use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use hmac::{Hmac, Mac};
use sea_orm::{
    ColumnTrait, EntityTrait, FromQueryResult, QueryFilter, QuerySelect, sea_query::Expr,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::{
    App, auth,
    db::gist,
    error::{Error, Result},
    gists,
};

use super::{
    MAX_PASSWORD_BYTES, MIN_PASSWORD_BYTES, format_expiry, is_share_id,
    store::{self, share},
};

const GRANT_AGE: i64 = 30 * 60;
const ATTEMPT_WINDOW: i64 = 60;
const ATTEMPTS_PER_WINDOW: i32 = 5;

#[derive(Deserialize)]
pub(super) struct Open {
    token: String,
    password: Option<String>,
}

#[derive(FromQueryResult)]
struct Guard {
    token_digest: String,
    password_hash: Option<String>,
    version: String,
    gist_id: String,
    revision: String,
    expires_at: Option<i64>,
    source_expires_at: Option<String>,
}

#[derive(FromQueryResult)]
struct PublishedShare {
    title: String,
    description: String,
    expires_at: Option<i64>,
    source_expires_at: Option<String>,
}

#[derive(Serialize)]
struct View {
    title: String,
    description: String,
    revision: String,
    files: BTreeMap<String, String>,
    binary_files: Vec<String>,
    expires_at: Option<String>,
}

enum Grant {
    LinkOnly,
    Existing(i64),
    Verified,
}

pub(super) async fn open(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Open>,
) -> Result<Response> {
    if !is_share_id(&id)
        || input.token.len() != 43
        || !input
            .token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(Error::missing());
    }
    let guard = store::available(&id)
        .select_only()
        .column(share::Column::TokenDigest)
        .column(share::Column::PasswordHash)
        .column(share::Column::Version)
        .column(share::Column::GistId)
        .column(share::Column::Revision)
        .column(share::Column::ExpiresAt)
        .column_as(gist::Column::ExpiresAt, "source_expires_at")
        .into_model::<Guard>()
        .one(&app.db)
        .await?
        .ok_or_else(Error::missing)?;
    if !bool::from(
        guard
            .token_digest
            .as_bytes()
            .ct_eq(auth::digest(&input.token).as_bytes()),
    ) {
        return Err(Error::missing());
    }
    store::check_deadlines(guard.expires_at, guard.source_expires_at.as_deref())?;

    let existing = existing_grant(&app, &headers, &id, &guard.version);
    let grant = match (guard.password_hash, existing) {
        (None, _) => Grant::LinkOnly,
        (Some(_), Some(until)) => Grant::Existing(until),
        (Some(hash), None) => {
            let Some(candidate) = input.password else {
                return Ok(password_required());
            };
            if !(MIN_PASSWORD_BYTES..=MAX_PASSWORD_BYTES).contains(&candidate.len()) {
                return Ok(invalid_password());
            }
            let Ok(permit) = app.shares.slots.clone().try_acquire_owned() else {
                return Ok(rate_limited(1));
            };
            if !reserve_attempt(&app, &id, &guard.version).await? {
                return Ok(rate_limited(ATTEMPT_WINDOW));
            }
            let verified = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                PasswordHash::new(&hash).is_ok_and(|expected| {
                    Argon2::default()
                        .verify_password(candidate.as_bytes(), &expected)
                        .is_ok()
                })
            })
            .await?;
            if !verified {
                return Ok(invalid_password());
            }
            Grant::Verified
        }
    };

    let Ok(permit) = app.shares.git_reads.clone().try_acquire_owned() else {
        return Ok(rate_limited(1));
    };
    let revision = guard.revision.clone();
    let files = gists::git_call(&app, move |git| {
        let _permit = permit;
        git.view_files(&guard.gist_id, Some(&revision))
    })
    .await;

    #[cfg(test)]
    {
        let gate = app.shares.before_final_check.lock().await.clone();
        if let Some(gate) = gate {
            gate.arrived.notify_one();
            gate.resume.notified().await;
        }
    }

    // Git I/O and Argon2 run outside SQL. This fresh read is the authorization point.
    let share = store::available(&id)
        .filter(share::Column::Version.eq(&guard.version))
        .select_only()
        .column(share::Column::Title)
        .column(share::Column::Description)
        .column(share::Column::ExpiresAt)
        .column_as(gist::Column::ExpiresAt, "source_expires_at")
        .into_model::<PublishedShare>()
        .one(&app.db)
        .await?
        .ok_or_else(Error::missing)?;
    let expires = store::check_deadlines(share.expires_at, share.source_expires_at.as_deref())?;
    if matches!(grant, Grant::Existing(until) if until <= Utc::now().timestamp()) {
        return Ok(password_required());
    }

    let (files, binary_files) = files?;
    let mut response = Json(View {
        title: share.title,
        description: share.description,
        revision: guard.revision,
        files,
        binary_files,
        expires_at: expires.and_then(format_expiry),
    })
    .into_response();
    if matches!(grant, Grant::Verified) {
        let now = Utc::now().timestamp();
        let until = expires.map_or(now + GRANT_AGE, |expiry| expiry.min(now + GRANT_AGE));
        if until > now {
            response.headers_mut().insert(
                header::SET_COOKIE,
                grant_cookie(&app, &id, &guard.version, now, until)?,
            );
        }
    }
    Ok(response)
}

async fn reserve_attempt(app: &App, id: &str, version: &str) -> Result<bool> {
    let now = Utc::now().timestamp();
    let update = || {
        share::Entity::update_many()
            .filter(share::Column::Id.eq(id))
            .filter(share::Column::Version.eq(version))
    };
    if update()
        .filter(share::Column::AttemptWindowEnd.lte(now))
        .col_expr(
            share::Column::AttemptWindowEnd,
            Expr::value(now + ATTEMPT_WINDOW),
        )
        .col_expr(share::Column::AttemptCount, Expr::value(1))
        .exec(&app.db)
        .await?
        .rows_affected
        == 1
    {
        return Ok(true);
    }
    // The conditional increment prevents two verifiers from both taking the last slot.
    Ok(update()
        .filter(share::Column::AttemptWindowEnd.gt(now))
        .filter(share::Column::AttemptCount.lt(ATTEMPTS_PER_WINDOW))
        .col_expr(
            share::Column::AttemptCount,
            Expr::col(share::Column::AttemptCount).add(1),
        )
        .exec(&app.db)
        .await?
        .rows_affected
        == 1)
}

fn password_required() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"code": "password_required", "error": "Enter the share password"})),
    )
        .into_response()
}

fn invalid_password() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({"code": "invalid_password", "error": "The share password is incorrect"})),
    )
        .into_response()
}

fn rate_limited(seconds: i64) -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, HeaderValue::from(seconds))],
        Json(json!({"code": "rate_limited", "error": "Try opening the share again later"})),
    )
        .into_response()
}

fn cookie_policy(app: &App) -> (&'static str, &'static str) {
    if app
        .config
        .external_url
        .as_ref()
        .is_some_and(|url| url.scheme() == "https")
    {
        ("__Secure-nibble_web_share", "; Secure")
    } else {
        ("nibble_web_share", "")
    }
}

fn grant_mac(app: &App, id: &str, version: &str, until: i64) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(&app.config.key).expect("HMAC accepts any key length");
    mac.update(b"nibble:web-share-grant:v1\0");
    mac.update(id.as_bytes());
    mac.update(version.as_bytes());
    mac.update(&until.to_be_bytes());
    mac
}

fn grant_cookie(app: &App, id: &str, version: &str, now: i64, until: i64) -> Result<HeaderValue> {
    let (name, secure) = cookie_policy(app);
    let signature =
        URL_SAFE_NO_PAD.encode(grant_mac(app, id, version, until).finalize().into_bytes());
    let age = until - now;
    Ok(HeaderValue::from_str(&format!(
        "{name}={until}.{signature}; Path=/api/web-shares/{id}/open; HttpOnly; SameSite=Strict; Max-Age={age}{secure}"
    ))?)
}

fn existing_grant(app: &App, headers: &HeaderMap, id: &str, version: &str) -> Option<i64> {
    let (name, _) = cookie_policy(app);
    let (until, signature) = auth::cookie(headers, name)?.split_once('.')?;
    let until = until.parse::<i64>().ok()?;
    let now = Utc::now().timestamp();
    if until <= now || until > now + GRANT_AGE || signature.len() != 43 {
        return None;
    }
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    grant_mac(app, id, version, until)
        .verify_slice(&signature)
        .ok()?;
    Some(until)
}
