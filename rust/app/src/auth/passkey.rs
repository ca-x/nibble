//! WebAuthn enrollment and authentication with single-use server-side ceremonies.

use std::{collections::BTreeMap, time::Duration};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Response},
    routing::{delete, get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, Set, SqlErr,
    TransactionTrait,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;
use webauthn_rs::prelude::{
    AuthenticationResult, Passkey, PublicKeyCredential, RegisterPublicKeyCredential, Webauthn,
    WebauthnBuilder,
};
use webauthn_rs_proto::ResidentKeyRequirement;

use crate::{
    App, auth, db,
    error::{Error, Result},
    oauth, totp,
};

mod store;

use store::{AGE, Ceremony, Challenge, FirstFactor, Version, credential};
pub(crate) use store::{migrate, remove_for_account};

#[cfg(test)]
mod tests;

const SETTINGS: &str = "/api/settings/passkeys";
const LOGIN: &str = "/api/auth/passkey";
const MFA: &str = "/api/auth/mfa";
const REGISTRATION_COOKIE: &str = "nibble_passkey_registration";
const LOGIN_COOKIE: &str = "nibble_passkey_login";
const MFA_COOKIE: &str = "nibble_passkey_mfa";
const ASSERTION_COOKIE: &str = "nibble_passkey_assertion";
const TOTP_COOKIE: &str = "nibble_totp_pending";

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route(SETTINGS, get(list))
        .route("/api/settings/passkeys/{id}", delete(revoke))
        .route("/api/settings/passkeys/begin", post(begin_registration))
        .route("/api/settings/passkeys/finish", post(finish_registration))
        .route("/api/auth/passkey/begin", post(begin_login))
        .route("/api/auth/passkey/finish", post(finish_login))
        .route("/api/auth/mfa/methods", get(methods))
        .route("/api/auth/mfa/passkey/begin", post(begin_mfa))
        .route("/api/auth/mfa/passkey/finish", post(finish_mfa))
}

fn origin(app: &App) -> Option<Url> {
    let url = app
        .config
        .external_url
        .clone()
        .or_else(|| Url::parse(&format!("http://localhost:{}", app.config.http_port)).ok())?;
    let host = url.domain()?;
    (url.scheme() == "https" || (url.scheme() == "http" && host == "localhost")).then_some(url)
}

pub(crate) fn enabled(app: &App, headers: &HeaderMap) -> bool {
    if app.config.external_url.is_some() {
        return origin(app).is_some();
    }
    let localhost = format!("localhost:{}", app.config.http_port);
    headers
        .get(header::HOST)
        .is_some_and(|value| value == localhost.as_str())
}

fn webauthn(app: &App, headers: &HeaderMap) -> Result<Webauthn> {
    if !enabled(app, headers) {
        return Err(Error::bad("Set an HTTPS external URL to use passkeys"));
    }
    let origin =
        origin(app).ok_or_else(|| Error::bad("Set an HTTPS external URL to use passkeys"))?;
    let host = origin
        .domain()
        .ok_or_else(|| Error::bad("Passkeys require a domain name"))?;
    Ok(WebauthnBuilder::new(host, &origin)?
        .rp_name(&app.config.instance_name)
        .timeout(Duration::from_secs(AGE as u64))
        .build()?)
}

fn user_handle(account_id: &str) -> Uuid {
    Uuid::parse_str(account_id).unwrap_or_else(|_| {
        // LazyCat accounts have opaque IDs. Keep their handles stable across username changes.
        let hash = Sha256::digest(account_id.as_bytes());
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&hash[..16]);
        uuid::Builder::from_custom_bytes(bytes).into_uuid()
    })
}

fn credential_key(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}

fn cookie_key(headers: &HeaderMap, name: &str) -> Option<String> {
    auth::cookie(headers, name)
        .filter(|token| token.len() == 43)
        .map(auth::digest)
}

fn cookie(app: &App, name: &str, path: &str, token: &str) -> Result<HeaderValue> {
    oauth::flow_cookie(
        app,
        name,
        path,
        token,
        if token.is_empty() {
            Duration::ZERO
        } else {
            Duration::from_secs(AGE as u64)
        },
    )
}

async fn read_challenge(app: &App, headers: &HeaderMap, name: &str) -> Result<(String, Challenge)> {
    let digest = cookie_key(headers, name).ok_or_else(Error::unauthenticated)?;
    let challenge = store::load(app, &digest)
        .await?
        .ok_or_else(Error::unauthenticated)?;
    Ok((digest, challenge))
}

/// A security setting can be changed from an authenticated account session.
async fn session_user(app: &App, headers: &HeaderMap) -> Result<auth::User> {
    let user = auth::require(app, headers).await?;
    user.session_only()?;
    Ok(user)
}

#[derive(Serialize)]
struct PasskeySummary {
    id: String,
    name: String,
    created_at: String,
    last_used_at: Option<String>,
}

#[derive(Serialize)]
struct PasskeySettings {
    rp_id: Option<String>,
    credentials: Vec<PasskeySummary>,
}

async fn list(State(app): State<App>, headers: HeaderMap) -> Result<Json<PasskeySettings>> {
    let user = session_user(&app, &headers).await?;
    let credentials = store::credentials(&user.id).all(&app.db).await?;
    let credentials = credentials
        .into_iter()
        .map(|row| {
            let passkey: Passkey = serde_json::from_value(row.data)?;
            Ok(PasskeySummary {
                id: URL_SAFE_NO_PAD.encode(passkey.cred_id()),
                name: row.name,
                created_at: row.created_at,
                last_used_at: row.last_used_at,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Json(PasskeySettings {
        rp_id: origin(&app)
            .filter(|_| enabled(&app, &headers))
            .and_then(|url| url.domain().map(str::to_owned)),
        credentials,
    }))
}

async fn begin_registration(State(app): State<App>, headers: HeaderMap) -> Result<Response> {
    let user = session_user(&app, &headers).await?;
    let exclude = store::credentials(&user.id)
        .all(&app.db)
        .await?
        .into_iter()
        .map(|row| {
            let passkey: Passkey = serde_json::from_value(row.data)?;
            Ok(passkey.cred_id().clone())
        })
        .collect::<Result<Vec<_>>>()?;
    let (mut options, state) = webauthn(&app, &headers)?.start_passkey_registration(
        user_handle(&user.id),
        &user.username,
        &user.display_name,
        Some(exclude),
    )?;
    let selection = options
        .public_key
        .authenticator_selection
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("WebAuthn omitted authenticator selection"))?;
    selection.require_resident_key = true;
    selection.resident_key = Some(ResidentKeyRequirement::Required);
    let replacing = cookie_key(&headers, REGISTRATION_COOKIE);
    let token = store::issue(
        &app,
        Some(&user.id),
        replacing.as_deref(),
        Ceremony::Registration(state),
    )
    .await?;
    Ok((
        [(
            header::SET_COOKIE,
            cookie(&app, REGISTRATION_COOKIE, SETTINGS, &token)?,
        )],
        Json(options),
    )
        .into_response())
}

#[derive(Deserialize)]
struct Registration {
    #[serde(default)]
    name: String,
    credential: RegisterPublicKeyCredential,
}

async fn finish_registration(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Registration>,
) -> Result<Response> {
    let user = session_user(&app, &headers).await?;
    let (digest, challenge) = read_challenge(&app, &headers, REGISTRATION_COOKIE).await?;
    if challenge.account_id.as_deref() != Some(&user.id) {
        return Err(Error::forbidden());
    }
    let Ceremony::Registration(state) = challenge.ceremony else {
        return Err(Error::unauthenticated());
    };
    let name = input.name.trim();
    if name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(Error::bad("Use up to 80 characters for the passkey name"));
    }
    let name = if name.is_empty() { "Passkey" } else { name };
    let passkey = webauthn(&app, &headers)?
        .finish_passkey_registration(&input.credential, &state)
        .map_err(|_| Error::forbidden())?;
    let tx = app.db.begin().await?;
    auth::lock_account(&tx, &user.id).await?;
    store::consume(&tx, &digest).await?;
    let inserted = credential::Entity::insert(credential::ActiveModel {
        id: Set(credential_key(passkey.cred_id().as_ref())),
        account_id: Set(user.id),
        name: Set(name.to_owned()),
        data: Set(serde_json::to_value(passkey)?),
        generation: Set(Uuid::new_v4().to_string()),
        revision: Set(0),
        created_at: Set(db::now()),
        last_used_at: Set(None),
    })
    .exec(&tx)
    .await;
    if let Err(error) = inserted {
        if matches!(error.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) {
            return Err(Error::conflict("This passkey is already registered"));
        }
        return Err(error.into());
    }
    tx.commit().await?;
    Ok((
        StatusCode::NO_CONTENT,
        [(
            header::SET_COOKIE,
            cookie(&app, REGISTRATION_COOKIE, SETTINGS, "")?,
        )],
    )
        .into_response())
}

async fn revoke(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let user = session_user(&app, &headers).await?;
    let raw = URL_SAFE_NO_PAD.decode(id).map_err(|_| Error::missing())?;
    let tx = app.db.begin().await?;
    let account = auth::lock_account(&tx, &user.id).await?;
    let deleted = credential::Entity::delete_many()
        .filter(credential::Column::Id.eq(credential_key(&raw)))
        .filter(credential::Column::AccountId.eq(&user.id))
        .exec(&tx)
        .await?;
    if deleted.rows_affected != 1 {
        return Err(Error::missing());
    }
    if store::credentials(&user.id).count(&tx).await? == 0
        && !auth::has_primary_login(&app, &tx, &account).await?
    {
        return Err(Error::conflict(
            "Keep another sign-in method before removing your last passkey",
        ));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn begin_login(State(app): State<App>, headers: HeaderMap) -> Result<Response> {
    let (mut options, state) = webauthn(&app, &headers)?.start_discoverable_authentication()?;
    options.mediation = None;
    let replacing = cookie_key(&headers, LOGIN_COOKIE);
    let token = store::issue(
        &app,
        None,
        replacing.as_deref(),
        Ceremony::Discoverable(state),
    )
    .await?;
    Ok((
        [(
            header::SET_COOKIE,
            cookie(&app, LOGIN_COOKIE, LOGIN, &token)?,
        )],
        Json(options),
    )
        .into_response())
}

async fn finish_login(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<PublicKeyCredential>,
) -> Result<Response> {
    let (digest, challenge) = read_challenge(&app, &headers, LOGIN_COOKIE).await?;
    let Ceremony::Discoverable(state) = challenge.ceremony else {
        return Err(Error::unauthenticated());
    };
    let wa = webauthn(&app, &headers)?;
    let (handle, id) = wa
        .identify_discoverable_authentication(&input)
        .map_err(|_| Error::forbidden())?;
    let (row, passkey) = credential(&app, id).await?;
    if handle != user_handle(&row.account_id) {
        return Err(Error::forbidden());
    }
    let result = wa
        .finish_discoverable_authentication_v2(&input, state, &passkey)
        .map_err(|_| Error::forbidden())?;
    complete(&app, &headers, &digest, row, passkey, result, None).await
}

async fn credential(app: &App, raw_id: &[u8]) -> Result<(credential::Model, Passkey)> {
    let row = credential::Entity::find_by_id(credential_key(raw_id))
        .one(&app.db)
        .await?
        .ok_or_else(Error::forbidden)?;
    let passkey = serde_json::from_value(row.data.clone())?;
    Ok((row, passkey))
}

pub(crate) async fn has_keys_on(db: &impl ConnectionTrait, account_id: &str) -> Result<bool> {
    Ok(store::credentials(account_id).one(db).await?.is_some())
}

/// Starts the second-factor step after a primary credential succeeds.
pub(crate) async fn challenge(app: &App, user: &auth::User) -> Result<Option<[HeaderValue; 2]>> {
    if let Some(pending) = totp::challenge(app, user).await? {
        return Ok(Some([pending, cookie(app, MFA_COOKIE, MFA, "")?]));
    }
    if !has_keys_on(&app.db, &user.id).await? {
        return Ok(None);
    }
    let token = store::issue(app, Some(&user.id), None, Ceremony::FirstFactor).await?;
    Ok(Some([
        cookie(app, MFA_COOKIE, MFA, &token)?,
        totp::clear_pending_cookie(app)?,
    ]))
}

async fn first_factor(app: &App, headers: &HeaderMap) -> Result<(String, FirstFactor)> {
    if let Some(digest) = cookie_key(headers, TOTP_COOKIE)
        && let Some(account_id) = totp::passkey_pending_account(app, headers).await?
    {
        return Ok((account_id, FirstFactor::Totp(digest)));
    }
    let (digest, pending) = read_challenge(app, headers, MFA_COOKIE).await?;
    match pending {
        Challenge {
            account_id: Some(id),
            ceremony: Ceremony::FirstFactor,
        } => Ok((id, FirstFactor::Passkey(digest))),
        _ => Err(Error::unauthenticated()),
    }
}

#[derive(Serialize)]
struct Methods {
    totp: bool,
    passkey: bool,
}

async fn methods(State(app): State<App>, headers: HeaderMap) -> Result<Json<Methods>> {
    let (account_id, proof) = first_factor(&app, &headers).await?;
    Ok(Json(Methods {
        totp: matches!(proof, FirstFactor::Totp(_)),
        passkey: enabled(&app, &headers) && has_keys_on(&app.db, &account_id).await?,
    }))
}

async fn begin_mfa(State(app): State<App>, headers: HeaderMap) -> Result<Response> {
    let (account_id, proof) = first_factor(&app, &headers).await?;
    let rows = store::credentials(&account_id).all(&app.db).await?;
    if rows.is_empty() {
        return Err(Error::forbidden());
    }
    let mut versions = BTreeMap::new();
    let mut passkeys = Vec::with_capacity(rows.len());
    for row in rows {
        versions.insert(row.id.clone(), Version::of(&row));
        passkeys.push(serde_json::from_value(row.data)?);
    }
    let (options, assertion) = webauthn(&app, &headers)?.start_passkey_authentication(&passkeys)?;
    let replacing = cookie_key(&headers, ASSERTION_COOKIE);
    let token = store::issue(
        &app,
        Some(&account_id),
        replacing.as_deref(),
        Ceremony::SecondFactor {
            proof,
            assertion,
            versions,
        },
    )
    .await?;
    Ok((
        [(
            header::SET_COOKIE,
            cookie(&app, ASSERTION_COOKIE, MFA, &token)?,
        )],
        Json(options),
    )
        .into_response())
}

async fn finish_mfa(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<PublicKeyCredential>,
) -> Result<Response> {
    let (digest, challenge) = read_challenge(&app, &headers, ASSERTION_COOKIE).await?;
    let Challenge {
        account_id: Some(account_id),
        ceremony:
            Ceremony::SecondFactor {
                proof,
                assertion,
                versions,
            },
    } = challenge
    else {
        return Err(Error::unauthenticated());
    };
    let (row, passkey) = credential(&app, input.get_credential_id()).await?;
    if row.account_id != account_id
        || input
            .get_user_unique_id()
            .is_some_and(|handle| handle != user_handle(&account_id).as_bytes())
    {
        return Err(Error::forbidden());
    }
    // The library's assertion state contains the credential counter from begin_mfa.
    if versions
        .get(&row.id)
        .is_none_or(|version| !version.matches(&row))
    {
        return Err(Error::conflict(
            "This passkey changed. Start sign-in again.",
        ));
    }
    let result = webauthn(&app, &headers)?
        .finish_passkey_authentication(&input, &assertion)
        .map_err(|_| Error::forbidden())?;
    complete(&app, &headers, &digest, row, passkey, result, Some(proof)).await
}

async fn complete(
    app: &App,
    headers: &HeaderMap,
    digest: &str,
    row: credential::Model,
    mut passkey: Passkey,
    result: AuthenticationResult,
    first_factor: Option<FirstFactor>,
) -> Result<Response> {
    // A concurrent sign-in may have advanced the credential since signature verification.
    passkey
        .update_credential(&result)
        .ok_or_else(Error::forbidden)?;
    let tx = app.db.begin().await?;
    let user: auth::User = auth::lock_account(&tx, &row.account_id).await?.into();
    store::consume(&tx, digest).await?;
    let (flow, primary) = match first_factor {
        Some(FirstFactor::Totp(expected))
            if cookie_key(headers, TOTP_COOKIE).as_deref() == Some(&expected) =>
        {
            totp::consume_passkey_pending(&tx, headers, &user.id).await?;
            (
                cookie(app, ASSERTION_COOKIE, MFA, "")?,
                Some(totp::clear_pending_cookie(app)?),
            )
        }
        Some(FirstFactor::Passkey(expected))
            if cookie_key(headers, MFA_COOKIE).as_deref() == Some(&expected) =>
        {
            store::consume(&tx, &expected).await?;
            (
                cookie(app, ASSERTION_COOKIE, MFA, "")?,
                Some(cookie(app, MFA_COOKIE, MFA, "")?),
            )
        }
        Some(_) => return Err(Error::unauthenticated()),
        None => (cookie(app, LOGIN_COOKIE, LOGIN, "")?, None),
    };
    store::record_use(&tx, &row, serde_json::to_value(passkey)?).await?;
    let session = auth::new_session_on(app, &user, &tx).await?;
    tx.commit().await?;
    let mut response = (
        AppendHeaders([(header::SET_COOKIE, session), (header::SET_COOKIE, flow)]),
        Json(user),
    )
        .into_response();
    if let Some(primary) = primary {
        response.headers_mut().append(header::SET_COOKIE, primary);
    }
    Ok(response)
}
