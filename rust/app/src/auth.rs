use std::{fmt::Write, time::Duration};

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD},
};
use chrono::Utc;
use rand::{RngCore, rngs::OsRng};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait,
    PaginatorTrait, QueryFilter, QueryOrder, Set, SqlErr, TransactionTrait, sea_query::Expr,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    App,
    db::{self, access_token, account, session, ssh_key},
    error::{Error, Result},
};

const SESSION: &str = "nibble_session";
const SESSION_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub(crate) mod ldap;
pub(crate) mod names;
pub(crate) mod passkey;
pub(crate) mod registration;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct User {
    pub(crate) id: String,
    pub(crate) username: String,
    pub(crate) admin: bool,
    pub(crate) email: String,
    pub(crate) display_name: String,
    #[serde(skip)]
    scope: Option<String>,
}

impl From<account::Model> for User {
    fn from(item: account::Model) -> Self {
        Self {
            id: item.id,
            username: item.username,
            admin: item.admin,
            email: item.email,
            display_name: item.display_name,
            scope: None,
        }
    }
}

impl User {
    pub(crate) fn is_owner(&self, id: &str) -> bool {
        self.id == id
    }

    pub(crate) fn allow(&self, scope: &str) -> Result<()> {
        if self.scope.as_deref().is_none_or(|current| {
            current == "all" || current == scope || (current == "write" && scope == "read")
        }) {
            Ok(())
        } else {
            Err(Error::forbidden())
        }
    }

    pub(crate) fn session_only(&self) -> Result<()> {
        if self.scope.is_none() {
            Ok(())
        } else {
            Err(Error::forbidden())
        }
    }
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .merge(passkey::routes())
        .route("/api/session", get(session_state))
        .route("/api/auth/register", post(register))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route(
            "/api/settings/account",
            patch(update_account).delete(delete_account),
        )
        .route("/api/admin/users/{id}", delete(admin_delete))
        .route("/api/settings/tokens", get(list_tokens).post(create_token))
        .route("/api/settings/tokens/{id}", delete(remove_token))
        .route("/api/settings/ssh-keys", get(list_ssh).post(add_ssh))
        .route("/api/settings/ssh-keys/{id}", delete(remove_ssh))
}

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: String,
}

#[derive(Deserialize)]
struct Registration {
    #[serde(flatten)]
    credentials: Credentials,
    invite: Option<String>,
}

async fn session_state(State(app): State<App>, headers: HeaderMap) -> Result<Json<Value>> {
    let branding = crate::branding::current(&app).await?;
    let user = current(&app, &headers).await?;
    let gist_write = user
        .as_ref()
        .is_some_and(|user| user.allow("write").is_ok());
    let github_enabled = crate::github::enabled(&app).await?;
    let registration_policy = registration::policy(&app, &app.db).await?;
    Ok(Json(json!({
        "user": user,
        "gist_write": gist_write,
        "registration_open": registration_policy == registration::Policy::Open,
        "registration_policy": registration_policy,
        "require_login": gists_policy(&app).await?,
        "github_device_enabled": github_enabled,
        "enabled_plugins": crate::plugins::enabled(&app, github_enabled).await?,
        "comments_enabled": app.config.comments_enabled,
        "upload_enabled": app.config.upload_enabled,
        "instance_name": branding.name(&app),
        "instance_logo": branding.logo_url(),
        "build": {
            "version": env!("CARGO_PKG_VERSION"),
            "repository": env!("CARGO_PKG_REPOSITORY"),
        },
        "oauth_providers": crate::oauth::links(&app),
        "passkey_enabled": passkey::enabled(&app, &headers),
        "ai_enabled": crate::ai_settings::current(&app.db).await?.provider.is_some(),
    })))
}

pub(crate) async fn gists_policy(app: &App) -> Result<bool> {
    Ok(db::setting::Entity::find_by_id("require_login")
        .one(&app.db)
        .await?
        .map_or(app.config.require_login, |setting| setting.value))
}

pub(crate) fn normalize_username(value: &str) -> Result<String> {
    let name = value.trim().to_ascii_lowercase();
    if !(2..=39).contains(&name.len())
        || !name.as_bytes()[0].is_ascii_alphanumeric()
        || !name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_'))
    {
        return Err(Error::bad(
            "Use 2–39 letters, numbers, dashes or underscores for the username",
        ));
    }
    Ok(name)
}

async fn hash(incoming: String) -> Result<String> {
    if !(8..=1024).contains(&incoming.len()) {
        return Err(Error::bad("Use a password between 8 and 1024 bytes"));
    }
    Ok(tokio::task::spawn_blocking(move || {
        Argon2::default()
            .hash_password(incoming.as_bytes(), &SaltString::generate(&mut OsRng))
            .map(|value| value.to_string())
            .map_err(|error| anyhow::anyhow!("hashing credential: {error}"))
    })
    .await??)
}

async fn verify(candidate: String, hash: String) -> Result<bool> {
    if candidate.len() > 1024 {
        return Ok(false);
    }
    Ok(tokio::task::spawn_blocking(move || {
        PasswordHash::new(&hash).is_ok_and(|expected| {
            Argon2::default()
                .verify_password(candidate.as_bytes(), &expected)
                .is_ok()
        })
    })
    .await?)
}

async fn account(
    db: &sea_orm::DatabaseConnection,
    username: &str,
) -> Result<Option<account::Model>> {
    Ok(account::Entity::find()
        .filter(account::Column::Username.eq(username))
        .one(db)
        .await?)
}

async fn create_account(app: &App, username: &str, secret: String, admin: bool) -> Result<User> {
    normalize_username(username)?;
    let hash = hash(secret).await?;
    insert_account(&app.db, username, hash, admin).await
}

async fn insert_account(
    db: &sea_orm::DatabaseConnection,
    username: &str,
    hash: String,
    admin: bool,
) -> Result<User> {
    let tx = db.begin().await?;
    let user = NewAccount::local(username, hash, admin).insert(&tx).await?;
    tx.commit().await?;
    Ok(user)
}

/// Initial account data shared by local and provider registration.
pub(crate) struct NewAccount<'a> {
    pub(crate) username: &'a str,
    pub(crate) display_name: &'a str,
    pub(crate) email: &'a str,
    pub(crate) credential_hash: String,
    pub(crate) admin: bool,
}

impl<'a> NewAccount<'a> {
    fn local(username: &'a str, hash: String, admin: bool) -> Self {
        Self {
            username,
            display_name: username.trim(),
            email: "",
            credential_hash: hash,
            admin,
        }
    }

    pub(crate) async fn insert(self, tx: &DatabaseTransaction) -> Result<User> {
        self.insert_with_id(tx, Uuid::new_v4().to_string()).await
    }

    async fn insert_with_id(self, tx: &DatabaseTransaction, id: String) -> Result<User> {
        let username = normalize_username(self.username)?;
        names::claim(tx, &username, &id).await?;
        let model = account::ActiveModel {
            id: Set(id),
            username: Set(username),
            display_name: Set(self.display_name.into()),
            email: Set(self.email.into()),
            password_hash: Set(self.credential_hash),
            admin: Set(self.admin),
            created_at: Set(db::now()),
        };
        match model.insert(tx).await {
            Ok(item) => Ok(item.into()),
            Err(err) if matches!(err.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) => {
                Err(Error::conflict("This username is already in use"))
            }
            Err(err) => Err(err.into()),
        }
    }
}

pub(crate) async fn bootstrap(app: &App) -> Result<()> {
    if let (Some(name), Some(secret)) = (&app.config.bootstrap_user, &app.config.bootstrap_password)
        && account::Entity::find().count(&app.db).await? == 0
    {
        create_account(app, name, secret.clone(), true).await?;
        tracing::info!(username = name, "created administrator");
    }
    Ok(())
}

pub(crate) async fn cli_create(
    app: &App,
    username: &str,
    secret: String,
    admin: bool,
) -> Result<User> {
    let _guard = app.account_writer.lock().await;
    create_account(app, username, secret, admin).await
}

async fn register(State(app): State<App>, Json(input): Json<Registration>) -> Result<Response> {
    normalize_username(&input.credentials.username)?;
    let slot = app
        .password_checks
        .try_acquire()
        .map_err(|_| Error::bad("Too many registration requests. Try again shortly."))?;
    let hash = hash(input.credentials.password).await?;
    drop(slot);
    let _guard = app.account_writer.lock().await;
    let tx = registration::begin(&app.db).await?;
    let initial = account::Entity::find().count(&tx).await? == 0;
    if !initial {
        match registration::policy(&app, &tx).await? {
            registration::Policy::Closed => return Err(Error::forbidden()),
            registration::Policy::InvitationOnly if input.invite.is_none() => {
                return Err(Error::forbidden());
            }
            _ => {}
        }
    }
    if let Some(code) = &input.invite {
        crate::invite::consume(&app, &tx, code).await?;
    }
    let user = NewAccount::local(&input.credentials.username, hash, initial)
        .insert(&tx)
        .await?;
    let cookie = new_session_on(&app, &user, &tx).await?;
    tx.commit().await?;
    Ok(([(header::SET_COOKIE, cookie)], Json(user)).into_response())
}

async fn login(State(app): State<App>, Json(input): Json<Credentials>) -> Result<Response> {
    let model = match normalize_username(&input.username) {
        Ok(username) => account(&app.db, &username).await?,
        Err(_) => None,
    };
    let _slot = app
        .password_checks
        .try_acquire()
        .map_err(|_| Error::bad("Too many sign-in requests. Try again shortly."))?;
    if let Some(model) = model.filter(|model| !model.password_hash.is_empty()) {
        if !verify(input.password, model.password_hash.clone()).await? {
            return Err(Error::unauthenticated());
        }
        return finish_login(&app, model.into()).await;
    }
    ldap::login(&app, input.username.trim(), &input.password).await
}

async fn finish_login(app: &App, user: User) -> Result<Response> {
    if let Some([pending, clear]) = passkey::challenge(app, &user).await? {
        return Ok((
            StatusCode::ACCEPTED,
            AppendHeaders([(header::SET_COOKIE, pending), (header::SET_COOKIE, clear)]),
            Json(json!({"mfa_required": true, "expires_in": 300})),
        )
            .into_response());
    }
    sign_in(app, user).await
}

async fn sign_in(app: &App, user: User) -> Result<Response> {
    Ok((
        [(header::SET_COOKIE, new_session(app, &user).await?)],
        Json(user),
    )
        .into_response())
}

pub(crate) async fn new_session(app: &App, user: &User) -> Result<HeaderValue> {
    new_session_on(app, user, &app.db).await
}

pub(crate) async fn new_session_on<C: sea_orm::ConnectionTrait>(
    app: &App,
    user: &User,
    db: &C,
) -> Result<HeaderValue> {
    let value = random_secret();
    session::ActiveModel {
        digest: Set(digest(&value)),
        account_id: Set(user.id.clone()),
        expires_at: Set(Utc::now().timestamp() + SESSION_AGE.as_secs() as i64),
    }
    .insert(db)
    .await?;
    Ok(HeaderValue::from_str(&session_cookie(
        app,
        &value,
        SESSION_AGE.as_secs(),
    ))?)
}

fn session_cookie(app: &App, token: &str, max_age: u64) -> String {
    let secure = if app
        .config
        .external_url
        .as_ref()
        .is_some_and(|url| url.scheme() == "https")
    {
        "; Secure"
    } else {
        ""
    };
    format!("{SESSION}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> Result<Response> {
    if let Some(value) = cookie(&headers, SESSION) {
        session::Entity::delete_by_id(digest(value))
            .exec(&app.db)
            .await?;
    }
    Ok((
        StatusCode::NO_CONTENT,
        [(
            header::SET_COOKIE,
            HeaderValue::from_str(&session_cookie(&app, "", 0))?,
        )],
    )
        .into_response())
}

pub(crate) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|item| {
            item.trim()
                .split_once('=')
                .filter(|(key, _)| *key == name)
                .map(|(_, value)| value)
        })
}

pub(crate) fn browser_session_key(headers: &HeaderMap) -> Result<String> {
    cookie(headers, SESSION)
        .filter(|token| token.len() == 43)
        .map(digest)
        .ok_or_else(Error::unauthenticated)
}

pub(crate) async fn check_browser_session(
    db: &impl ConnectionTrait,
    account_id: &str,
    key: &str,
) -> Result<()> {
    session::Entity::find_by_id(key)
        .filter(session::Column::AccountId.eq(account_id))
        .filter(session::Column::ExpiresAt.gt(Utc::now().timestamp()))
        .one(db)
        .await?
        .ok_or_else(Error::unauthenticated)?;
    Ok(())
}

pub(crate) async fn current(app: &App, headers: &HeaderMap) -> Result<Option<User>> {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    {
        return by_token(app, value).await;
    }
    if let Some(user) = lazycat_user(app, headers).await? {
        return Ok(Some(user));
    }
    let Some(value) = cookie(headers, SESSION) else {
        return Ok(None);
    };
    let Some(session) = session::Entity::find_by_id(digest(value))
        .one(&app.db)
        .await?
    else {
        return Ok(None);
    };
    if session.expires_at <= Utc::now().timestamp() {
        return Ok(None);
    }
    user_by_id(app, &session.account_id).await
}

async fn lazycat_user(app: &App, headers: &HeaderMap) -> Result<Option<User>> {
    use subtle::ConstantTimeEq;
    let Some(expected) = &app.config.lazycat_trust_key else {
        return Ok(None);
    };
    let Some(token) = headers
        .get("x-nibble-lazycat-token")
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(None);
    };
    if !bool::from(Sha256::digest(token.as_bytes()).ct_eq(&Sha256::digest(expected.as_bytes()))) {
        return Err(Error::forbidden());
    }
    let Some(uid) = headers
        .get("x-nibble-lazycat-uid")
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(None);
    };
    if uid.is_empty()
        || uid.len() > 128
        || !uid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::forbidden());
    }
    let identity = digest(&format!("lazycat\0{uid}"));
    let id = format!("lzc-{}", &identity[..32]);
    if let Some(user) = user_by_id(app, &id).await? {
        return Ok(Some(user));
    }
    let _guard = app.account_writer.lock().await;
    let tx = registration::begin(&app.db).await?;
    if let Some(user) = account::Entity::find_by_id(&id).one(&tx).await? {
        tx.rollback().await?;
        return Ok(Some(user.into()));
    }
    let admin = account::Entity::find().count(&tx).await? == 0;
    if !admin && registration::policy(app, &tx).await? == registration::Policy::Closed {
        tx.rollback().await?;
        return Ok(None);
    }
    let user = NewAccount {
        username: &format!("lzc-{}", &identity[..20]),
        display_name: "LazyCat",
        email: "",
        credential_hash: String::new(),
        admin,
    }
    .insert_with_id(&tx, id)
    .await?;
    tx.commit().await?;
    Ok(Some(user))
}

pub(crate) async fn require(app: &App, headers: &HeaderMap) -> Result<User> {
    current(app, headers)
        .await?
        .ok_or_else(Error::unauthenticated)
}

pub(crate) async fn user_by_id(app: &App, id: &str) -> Result<Option<User>> {
    Ok(account::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .map(Into::into))
}

pub(crate) async fn git_user(app: &App, headers: &HeaderMap) -> Result<Option<User>> {
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|auth| auth.to_str().ok());
    if let Some(encoded) = authorization.and_then(|auth| auth.strip_prefix("Basic ")) {
        let Ok(raw) = STANDARD.decode(encoded) else {
            return Ok(None);
        };
        let Ok(text) = String::from_utf8(raw) else {
            return Ok(None);
        };
        let Some((login, secret)) = text.split_once(':') else {
            return Ok(None);
        };
        let Some(user) = by_token(app, secret).await? else {
            return Ok(None);
        };
        if user.username.eq_ignore_ascii_case(login) || login == "x-access-token" {
            return Ok(Some(user));
        }
        return Ok(names::resolve(&app.db, login)
            .await?
            .is_some_and(|account| account.id == user.id)
            .then_some(user));
    }
    current(app, headers).await
}

async fn by_token(app: &App, value: &str) -> Result<Option<User>> {
    if !value.starts_with("nbl_") {
        return Ok(None);
    }
    let Some(token) = access_token::Entity::find()
        .filter(access_token::Column::Digest.eq(digest(value)))
        .one(&app.db)
        .await?
    else {
        return Ok(None);
    };
    Ok(user_by_id(app, &token.account_id).await?.map(|mut user| {
        user.scope = Some(token.scope);
        user
    }))
}

pub(crate) fn random_secret() -> String {
    let mut value = [0_u8; 32];
    OsRng.fill_bytes(&mut value);
    URL_SAFE_NO_PAD.encode(value)
}

pub(crate) fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            let _ = write!(&mut out, "{byte:02x}");
            out
        })
}

#[derive(Deserialize)]
struct UpdateAccount {
    username: Option<String>,
    email: Option<String>,
    display_name: Option<String>,
    current_password: Option<String>,
    password: Option<String>,
}

async fn update_account(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<UpdateAccount>,
) -> Result<Json<User>> {
    let user = require(&app, &headers).await?;
    user.session_only()?;
    let email = if let Some(email) = input.email {
        if email.len() > 254 || (!email.is_empty() && !email.contains('@')) {
            return Err(Error::bad("Enter a valid email address"));
        }
        Some(email.trim().to_owned())
    } else {
        None
    };
    let display_name = input.display_name.map(|name| name.trim().to_owned());
    if display_name
        .as_ref()
        .is_some_and(|name| name.chars().count() > 100 || name.chars().any(char::is_control))
    {
        return Err(Error::bad("Use up to 100 characters for the display name"));
    }
    let credential = if let Some(secret) = input.password {
        let existing = account::Entity::find_by_id(&user.id)
            .one(&app.db)
            .await?
            .ok_or_else(Error::missing)?
            .password_hash;
        if !verify(input.current_password.unwrap_or_default(), existing.clone()).await? {
            return Err(Error::bad("Current password is incorrect"));
        }
        Some((existing, hash(secret).await?))
    } else {
        None
    };
    let tx = app.db.begin().await?;
    let row = lock_account(&tx, &user.id).await?;
    let mut model = account::ActiveModel::from(row);
    if let Some((existing, next)) = credential {
        if model.password_hash.as_ref() != &existing {
            return Err(Error::conflict("The credential changed. Try again."));
        }
        model.password_hash = Set(next);
    }
    names::rename(&tx, &mut model, &user.id, input.username.as_deref()).await?;
    if let Some(email) = email {
        model.email = Set(email);
    }
    if let Some(display_name) = display_name {
        model.display_name = Set(display_name);
    }
    let updated = model.update(&tx).await?;
    tx.commit().await?;
    Ok(Json(updated.into()))
}

#[derive(Deserialize)]
struct DeleteAccount {
    confirmation: String,
}

async fn delete_account(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<DeleteAccount>,
) -> Result<Response> {
    let user = require(&app, &headers).await?;
    user.session_only()?;
    if input.confirmation != user.username {
        return Err(Error::bad("Enter your username to confirm deletion"));
    }
    erase_account(&app, &user.id).await?;
    let cookie = HeaderValue::from_str(&session_cookie(&app, "", 0))?;
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

async fn admin_delete(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let user = require(&app, &headers).await?;
    user.session_only()?;
    if !user.admin {
        return Err(Error::forbidden());
    }
    if user.id == id {
        return Err(Error::bad(
            "Use your account settings to delete your own account",
        ));
    }
    erase_account(&app, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn erase_account(app: &App, id: &str) -> Result<()> {
    use crate::{
        db::{comment, gist, github_account, github_link, github_push, oauth_identity, star},
        gists,
    };
    let _account_guard = app.account_writer.lock().await;
    let _guard = app.writer.lock().await;
    let tx = app.db.begin().await?;
    let existing = lock_account(&tx, id).await?;
    if existing.admin
        && account::Entity::find()
            .filter(account::Column::Admin.eq(true))
            .count(&tx)
            .await?
            == 1
    {
        return Err(Error::conflict(
            "Assign another administrator before deleting this account",
        ));
    }
    let affected = gist::Entity::find()
        .filter(gist::Column::OwnerId.eq(id))
        .filter(gist::Column::DeletedAt.is_null())
        .all(&tx)
        .await?;
    let repositories: Vec<_> = affected.iter().map(|row| row.id.clone()).collect();
    for row in affected {
        gists::tombstone(&tx, row).await?;
    }
    session::Entity::delete_many()
        .filter(session::Column::AccountId.eq(id))
        .exec(&tx)
        .await?;
    access_token::Entity::delete_many()
        .filter(access_token::Column::AccountId.eq(id))
        .exec(&tx)
        .await?;
    ssh_key::Entity::delete_many()
        .filter(ssh_key::Column::AccountId.eq(id))
        .exec(&tx)
        .await?;
    oauth_identity::Entity::delete_many()
        .filter(oauth_identity::Column::AccountId.eq(id))
        .exec(&tx)
        .await?;
    github_link::Entity::delete_many()
        .filter(github_link::Column::AccountId.eq(id))
        .exec(&tx)
        .await?;
    github_push::Entity::delete_many()
        .filter(github_push::Column::AccountId.eq(id))
        .exec(&tx)
        .await?;
    github_account::Entity::delete_by_id(id).exec(&tx).await?;
    crate::gitlab::erase_account(&tx, id).await?;
    crate::shares::erase_account(&tx, id).await?;
    comment::Entity::delete_many()
        .filter(comment::Column::AccountId.eq(id))
        .exec(&tx)
        .await?;
    star::Entity::delete_many()
        .filter(star::Column::AccountId.eq(id))
        .exec(&tx)
        .await?;
    crate::totp::remove_for_account(&tx, id).await?;
    passkey::remove_for_account(&tx, id).await?;
    names::remove_for_account(&tx, id).await?;
    account::Entity::delete_by_id(id).exec(&tx).await?;
    tx.commit().await?;
    for id in repositories {
        let _ = gists::git_call(app, move |git| git.remove(&id)).await;
    }
    Ok(())
}

/// Serializes changes to an account's sign-in methods across application instances.
pub(crate) async fn lock_account(tx: &DatabaseTransaction, id: &str) -> Result<account::Model> {
    // A write also acquires SQLite's writer before this transaction reads a snapshot.
    account::Entity::update_many()
        .col_expr(
            account::Column::CreatedAt,
            Expr::col(account::Column::CreatedAt).into(),
        )
        .filter(account::Column::Id.eq(id))
        .exec(tx)
        .await?;
    account::Entity::find_by_id(id)
        .one(tx)
        .await?
        .ok_or_else(Error::missing)
}

pub(crate) async fn has_primary_login(
    app: &App,
    tx: &DatabaseTransaction,
    account: &account::Model,
) -> Result<bool> {
    if !account.password_hash.is_empty()
        || (app.config.lazycat_trust_key.is_some() && account.id.starts_with("lzc-"))
    {
        return Ok(true);
    }
    Ok(ldap::has_identity(app, tx, &account.id).await?
        || crate::oauth::has_enabled_identity(app, tx, &account.id).await?)
}

#[derive(Deserialize)]
struct NewToken {
    name: String,
    #[serde(default = "default_scope")]
    scope: String,
}

fn default_scope() -> String {
    "all".into()
}

async fn list_tokens(State(app): State<App>, headers: HeaderMap) -> Result<Json<Vec<Value>>> {
    let user = require(&app, &headers).await?;
    user.session_only()?;
    let rows = access_token::Entity::find()
        .filter(access_token::Column::AccountId.eq(user.id))
        .order_by_desc(access_token::Column::CreatedAt)
        .all(&app.db)
        .await?;
    Ok(Json(rows.into_iter().map(|item| json!({ "id": item.id, "name": item.name, "scope": item.scope, "created_at": item.created_at })).collect()))
}

async fn create_token(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<NewToken>,
) -> Result<(StatusCode, Json<Value>)> {
    let user = require(&app, &headers).await?;
    user.session_only()?;
    let name = input.name.trim();
    if name.is_empty() || name.len() > 100 {
        return Err(Error::bad("Use 1–100 bytes for the token name"));
    }
    if !matches!(input.scope.as_str(), "read" | "write" | "all") {
        return Err(Error::bad("Unknown access token scope"));
    }
    let token = format!("nbl_{}", random_secret());
    let model = access_token::ActiveModel {
        id: Set(Uuid::new_v4().to_string()),
        digest: Set(digest(&token)),
        account_id: Set(user.id),
        name: Set(name.into()),
        scope: Set(input.scope),
        created_at: Set(db::now()),
    }
    .insert(&app.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(
            json!({"id": model.id, "name": model.name, "scope": model.scope, "created_at": model.created_at, "token":token}),
        ),
    ))
}

async fn remove_token(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let user = require(&app, &headers).await?;
    user.session_only()?;
    access_token::Entity::delete_many()
        .filter(access_token::Column::Id.eq(id))
        .filter(access_token::Column::AccountId.eq(user.id))
        .exec(&app.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct NewSshKey {
    name: String,
    key: String,
}

#[derive(Serialize)]
struct SshKey {
    id: String,
    name: String,
    key: String,
    fingerprint: String,
    created_at: String,
}

impl From<ssh_key::Model> for SshKey {
    fn from(item: ssh_key::Model) -> Self {
        Self {
            id: item.id,
            name: item.name,
            key: item.key,
            fingerprint: item.fingerprint,
            created_at: item.created_at,
        }
    }
}

async fn list_ssh(State(app): State<App>, headers: HeaderMap) -> Result<Json<Vec<SshKey>>> {
    let user = require(&app, &headers).await?;
    user.session_only()?;
    let rows = ssh_key::Entity::find()
        .filter(ssh_key::Column::AccountId.eq(user.id))
        .order_by_desc(ssh_key::Column::CreatedAt)
        .all(&app.db)
        .await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

async fn add_ssh(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<NewSshKey>,
) -> Result<(StatusCode, Json<SshKey>)> {
    let user = require(&app, &headers).await?;
    user.session_only()?;
    let name = input.name.trim();
    let key = input.key.trim();
    if name.is_empty() || name.len() > 100 || key.len() > 4096 || key.contains(['\r', '\n']) {
        return Err(Error::bad("Use a valid name and an OpenSSH public key"));
    }
    let mut parts = key.split_whitespace();
    let kind = parts.next().unwrap_or_default();
    let encoded = parts.next().unwrap_or_default();
    let decoded = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))
        .map_err(|_| Error::bad("Invalid OpenSSH public key"))?;
    let kind_size = u32::try_from(kind.len())
        .map_err(|_| Error::bad("Invalid key"))?
        .to_be_bytes();
    if ![
        "ssh-ed25519",
        "ssh-rsa",
        "ecdsa-sha2-nistp256",
        "ecdsa-sha2-nistp384",
        "ecdsa-sha2-nistp521",
    ]
    .contains(&kind)
        || !decoded.starts_with(&[kind_size.as_slice(), kind.as_bytes()].concat())
        || decoded.len() < 16
    {
        return Err(Error::bad("Invalid OpenSSH public key"));
    }
    let fingerprint = format!(
        "SHA256:{}",
        STANDARD_NO_PAD.encode(Sha256::digest(&decoded))
    );
    if ssh_key::Entity::find()
        .filter(ssh_key::Column::Fingerprint.eq(&fingerprint))
        .one(&app.db)
        .await?
        .is_some()
    {
        return Err(Error::conflict("This SSH key is already registered"));
    }
    let row = ssh_key::ActiveModel {
        id: Set(Uuid::new_v4().to_string()),
        account_id: Set(user.id),
        name: Set(name.into()),
        key: Set(key.into()),
        fingerprint: Set(fingerprint),
        created_at: Set(db::now()),
    }
    .insert(&app.db)
    .await?;
    Ok((StatusCode::CREATED, Json(row.into())))
}

async fn remove_ssh(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let user = require(&app, &headers).await?;
    user.session_only()?;
    ssh_key::Entity::delete_many()
        .filter(ssh_key::Column::Id.eq(id))
        .filter(ssh_key::Column::AccountId.eq(user.id))
        .exec(&app.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
