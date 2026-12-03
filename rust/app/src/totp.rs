use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use rand::{RngCore, rngs::OsRng};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, QuerySelect,
    QueryTrait, Schema, Set, TransactionTrait,
    sea_query::{Expr, OnConflict},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use totp_rs::{Algorithm, Secret, TOTP};
use uuid::Uuid;

use crate::{
    App,
    auth::{self, User},
    error::{Error, Result},
};

const COOKIE: &str = "nibble_totp_pending";
const CHALLENGE_SECONDS: i64 = 300;
const SETUP_SECONDS: i64 = 600;
const TOTP_STEP: u64 = 30;
const DIGITS: usize = 6;
const ATTEMPT_LIMIT: i32 = 5;
const ATTEMPT_WINDOW: i64 = 300;
const RECOVERY_COUNT: usize = 5;
const RECOVERY_BYTES: usize = 10;
const RECOVERY_LEN: usize = 16;

mod factor {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "totp_factors")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub account_id: String,
        pub generation: String,
        pub revision: i64,
        pub encrypted_seed: String,
        pub enabled: bool,
        pub setup_expires_at: i64,
        pub recovery: Json,
        pub last_step: i64,
        pub failed_attempts: i32,
        pub attempt_window_until: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

mod pending_login {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "totp_pending_logins")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub account_id: String,
        #[sea_orm(unique)]
        pub digest: String,
        pub factor_generation: String,
        pub expires_at: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    let backend = db.get_database_backend();
    let schema = Schema::new(backend);
    for mut table in [
        schema.create_table_from_entity(factor::Entity),
        schema.create_table_from_entity(pending_login::Entity),
    ] {
        db.execute(backend.build(table.if_not_exists())).await?;
    }
    Ok(())
}

pub(crate) async fn remove_for_account<C: ConnectionTrait>(db: &C, account_id: &str) -> Result<()> {
    factor::Entity::delete_by_id(account_id.to_owned())
        .exec(db)
        .await?;
    pending_login::Entity::delete_by_id(account_id.to_owned())
        .exec(db)
        .await?;
    Ok(())
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/auth/mfa", post(finish_login))
        .route("/api/settings/totp", get(settings).delete(disable))
        .route("/api/settings/totp/setup", post(setup))
        .route("/api/settings/totp/confirm", post(enable))
        .route("/api/settings/totp/recovery", post(regenerate))
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

#[derive(Serialize)]
struct Status {
    enabled: bool,
    recovery_codes_remaining: usize,
}

#[derive(Serialize)]
struct Enrollment {
    secret: String,
    uri: String,
    expires_in: i64,
}

#[derive(Serialize)]
struct Recovery {
    recovery_codes: Vec<String>,
}

async fn settings(State(app): State<App>, headers: HeaderMap) -> Result<Json<Status>> {
    let user = settings_user(&app, &headers).await?;
    let enabled = active_factor(&app.db, &user.id).await?;
    let count = match &enabled {
        Some(row) => recovery_digests(row)?.len(),
        None => 0,
    };
    Ok(Json(Status {
        enabled: enabled.is_some(),
        recovery_codes_remaining: count,
    }))
}

async fn settings_user(app: &App, headers: &HeaderMap) -> Result<User> {
    let user = auth::require(app, headers).await?;
    user.session_only()?;
    Ok(user)
}

async fn active_factor<C: ConnectionTrait>(db: &C, id: &str) -> Result<Option<factor::Model>> {
    Ok(factor::Entity::find_by_id(id.to_owned())
        .filter(factor::Column::Enabled.eq(true))
        .one(db)
        .await?)
}

async fn setup(State(app): State<App>, headers: HeaderMap) -> Result<Response> {
    let user = settings_user(&app, &headers).await?;
    let now = Utc::now().timestamp();
    let existing = factor::Entity::find_by_id(user.id.clone())
        .one(&app.db)
        .await?;
    if let Some(row) = &existing {
        if row.enabled {
            return Err(Error::conflict("Authenticator is already enabled"));
        }
        if row.setup_expires_at > now {
            let seed = open_seed(&app.config.key, row)?;
            return enrollment_response(&user, seed, row.setup_expires_at - now);
        }
    }
    let generation = Uuid::new_v4().to_string();
    let seed = new_random::<20>().to_vec();
    let encrypted_seed = seal_seed(&app.config.key, &user.id, &generation, &seed)?;
    let expires = now + SETUP_SECONDS;
    match existing {
        Some(row) => {
            let result = factor_update(&row)
                .col_expr(factor::Column::Generation, Expr::value(generation))
                .col_expr(factor::Column::EncryptedSeed, Expr::value(encrypted_seed))
                .col_expr(factor::Column::SetupExpiresAt, Expr::value(expires))
                .col_expr(factor::Column::FailedAttempts, Expr::value(0))
                .col_expr(factor::Column::AttemptWindowUntil, Expr::value(0_i64))
                .exec(&app.db)
                .await?;
            check_updated(result.rows_affected)?;
        }
        None => {
            let row = factor::ActiveModel {
                account_id: Set(user.id.clone()),
                generation: Set(generation.clone()),
                revision: Set(0),
                encrypted_seed: Set(encrypted_seed),
                enabled: Set(false),
                setup_expires_at: Set(expires),
                recovery: Set(serde_json::json!([])),
                last_step: Set(-1),
                failed_attempts: Set(0),
                attempt_window_until: Set(0),
            };
            let inserted = factor::Entity::insert(row)
                .on_conflict(
                    OnConflict::column(factor::Column::AccountId)
                        .do_nothing_on([factor::Column::AccountId])
                        .to_owned(),
                )
                .exec_without_returning(&app.db)
                .await?;
            // MySQL can report an unchanged conflict as an affected row, depending on driver flags.
            let selected = factor::Entity::find_by_id(user.id.clone())
                .one(&app.db)
                .await?;
            if inserted == 0 || selected.is_none_or(|row| row.generation != generation) {
                return Err(factor_changed());
            }
        }
    }
    enrollment_response(&user, seed, SETUP_SECONDS)
}

fn enrollment_response(user: &User, seed: Vec<u8>, expires_in: i64) -> Result<Response> {
    let encoded = Secret::Raw(seed.clone()).to_encoded().to_string();
    let uri = authenticator(seed, &user.username)?.get_url();
    Ok(no_store(Enrollment {
        secret: encoded,
        uri,
        expires_in,
    }))
}

async fn enable(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Code>,
) -> Result<Response> {
    let user = settings_user(&app, &headers).await?;
    let transaction = app.db.begin().await?;
    let now = Utc::now().timestamp();
    let row = factor::Entity::find_by_id(user.id.clone())
        .one(&transaction)
        .await?
        .filter(|row| !row.enabled && row.setup_expires_at > now)
        .ok_or_else(|| Error::conflict("Start a new authenticator setup"))?;
    check_rate(&row, now)?;
    let Some(proof) = verify_code(&app.config.key, &row, &input.code, now)? else {
        record_failure(&transaction, &row, now).await?;
        transaction.commit().await?;
        return Err(invalid_code());
    };
    let (codes, hashes) = recovery_codes(&user.id);
    let result = accepted_update(&row, proof, hashes)?
        .col_expr(factor::Column::Enabled, Expr::value(true))
        .col_expr(factor::Column::SetupExpiresAt, Expr::value(0_i64))
        .exec(&transaction)
        .await?;
    check_updated(result.rows_affected)?;
    transaction.commit().await?;
    Ok(no_store(Recovery {
        recovery_codes: codes,
    }))
}

pub(crate) async fn challenge(app: &App, user: &User) -> Result<Option<HeaderValue>> {
    let Some(row) = active_factor(&app.db, &user.id).await? else {
        return Ok(None);
    };
    let now = Utc::now().timestamp();
    check_rate(&row, now)?;
    let token = URL_SAFE_NO_PAD.encode(new_random::<32>());
    let cookie = pending_cookie(app, &token, CHALLENGE_SECONDS)?;
    pending_login::Entity::insert(pending_login::ActiveModel {
        account_id: Set(user.id.clone()),
        digest: Set(digest("login", "", &token)),
        factor_generation: Set(row.generation),
        expires_at: Set(now + CHALLENGE_SECONDS),
    })
    .on_conflict(
        OnConflict::column(pending_login::Column::AccountId)
            .update_columns([
                pending_login::Column::Digest,
                pending_login::Column::FactorGeneration,
                pending_login::Column::ExpiresAt,
            ])
            .to_owned(),
    )
    .exec_without_returning(&app.db)
    .await?;
    Ok(Some(cookie))
}

async fn pending_on(
    db: &impl ConnectionTrait,
    digest: &str,
    now: i64,
) -> Result<Option<pending_login::Model>> {
    Ok(pending_login::Entity::find()
        .filter(pending_login::Column::Digest.eq(digest))
        .filter(pending_login::Column::ExpiresAt.gt(now))
        .one(db)
        .await?)
}

/// Resolves the verified primary login shared by the TOTP and Passkey flows.
pub(crate) async fn passkey_pending_account(
    app: &App,
    headers: &HeaderMap,
) -> Result<Option<String>> {
    let Some(token) = pending_token(headers) else {
        return Ok(None);
    };
    let Some(pending) =
        pending_on(&app.db, &digest("login", "", token), Utc::now().timestamp()).await?
    else {
        return Ok(None);
    };
    let valid = active_factor(&app.db, &pending.account_id)
        .await?
        .is_some_and(|factor| factor.generation == pending.factor_generation);
    Ok(valid.then_some(pending.account_id))
}

/// Consumes the primary login inside the transaction that records the Passkey and session.
pub(crate) async fn consume_passkey_pending(
    db: &sea_orm::DatabaseTransaction,
    headers: &HeaderMap,
    account_id: &str,
) -> Result<()> {
    let token = pending_token(headers).ok_or_else(Error::unauthenticated)?;
    consume_pending(db, account_id, &digest("login", "", token)).await
}

async fn consume_pending(
    db: &sea_orm::DatabaseTransaction,
    account_id: &str,
    digest: &str,
) -> Result<()> {
    let generation = factor::Entity::find()
        .select_only()
        .column(factor::Column::Generation)
        .filter(factor::Column::AccountId.eq(account_id))
        .filter(factor::Column::Enabled.eq(true));
    let deleted = pending_login::Entity::delete_many()
        .filter(pending_login::Column::AccountId.eq(account_id))
        .filter(pending_login::Column::Digest.eq(digest))
        .filter(pending_login::Column::ExpiresAt.gt(Utc::now().timestamp()))
        .filter(pending_login::Column::FactorGeneration.in_subquery(generation.into_query()))
        .exec(db)
        .await?;
    if deleted.rows_affected != 1 {
        return Err(Error::unauthenticated());
    }
    Ok(())
}

async fn finish_login(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Code>,
) -> Result<Response> {
    let token = pending_token(&headers).ok_or_else(Error::unauthenticated)?;
    let digest = digest("login", "", token);
    let initial = pending_on(&app.db, &digest, Utc::now().timestamp())
        .await?
        .ok_or_else(Error::unauthenticated)?;
    let transaction = app.db.begin().await?;
    let user = User::from(auth::lock_account(&transaction, &initial.account_id).await?);
    let now = Utc::now().timestamp();
    let pending = pending_on(&transaction, &digest, now)
        .await?
        .filter(|item| item.account_id == user.id)
        .ok_or_else(Error::unauthenticated)?;
    let row = active_factor(&transaction, &pending.account_id)
        .await?
        .filter(|row| row.generation == pending.factor_generation)
        .ok_or_else(Error::unauthenticated)?;
    check_rate(&row, now)?;
    let Some(proof) = verify_code(&app.config.key, &row, &input.code, now)? else {
        record_failure(&transaction, &row, now).await?;
        transaction.commit().await?;
        return Err(invalid_code());
    };
    let recovery = match proof {
        Proof::Totp(_) => recovery_digests(&row)?,
        Proof::Recovery(index) => {
            let mut hashes = recovery_digests(&row)?;
            hashes.remove(index);
            hashes
        }
    };
    let result = accepted_update(&row, proof, recovery)?
        .exec(&transaction)
        .await?;
    check_updated(result.rows_affected)?;
    consume_pending(&transaction, &user.id, &digest).await?;
    let cookie = auth::new_session_on(&app, &user, &transaction).await?;
    let expired = clear_pending_cookie(&app)?;
    // A database failure before commit must leave both the recovery code and login reusable.
    transaction.commit().await?;
    let mut response = no_store(user);
    response.headers_mut().append(header::SET_COOKIE, cookie);
    response.headers_mut().append(header::SET_COOKIE, expired);
    Ok(response)
}

async fn disable(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Code>,
) -> Result<Response> {
    manage_factor(&app, &headers, &input.code, FactorChange::Disable).await
}

async fn regenerate(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Code>,
) -> Result<Response> {
    manage_factor(&app, &headers, &input.code, FactorChange::Regenerate).await
}

enum FactorChange {
    Disable,
    Regenerate,
}

async fn manage_factor(
    app: &App,
    headers: &HeaderMap,
    code: &str,
    change: FactorChange,
) -> Result<Response> {
    let user = settings_user(app, headers).await?;
    let transaction = app.db.begin().await?;
    let now = Utc::now().timestamp();
    let row = active_factor(&transaction, &user.id)
        .await?
        .ok_or_else(Error::missing)?;
    check_rate(&row, now)?;
    let Some(proof) = verify_code(&app.config.key, &row, code, now)? else {
        record_failure(&transaction, &row, now).await?;
        transaction.commit().await?;
        return Err(invalid_code());
    };
    let response = match change {
        FactorChange::Disable => {
            let deleted = factor::Entity::delete_many()
                .filter(factor_match(&row))
                .exec(&transaction)
                .await?;
            check_updated(deleted.rows_affected)?;
            pending_login::Entity::delete_by_id(user.id)
                .exec(&transaction)
                .await?;
            StatusCode::NO_CONTENT.into_response()
        }
        FactorChange::Regenerate => {
            let (codes, hashes) = recovery_codes(&user.id);
            let result = accepted_update(&row, proof, hashes)?
                .exec(&transaction)
                .await?;
            check_updated(result.rows_affected)?;
            no_store(Recovery {
                recovery_codes: codes,
            })
        }
    };
    transaction.commit().await?;
    Ok(response)
}

fn factor_update(row: &factor::Model) -> sea_orm::UpdateMany<factor::Entity> {
    factor::Entity::update_many()
        .filter(factor_match(row))
        .col_expr(factor::Column::Revision, Expr::value(row.revision + 1))
}

fn factor_match(row: &factor::Model) -> sea_orm::Condition {
    // Re-enrollment starts a new generation and concurrent verification changes the revision.
    sea_orm::Condition::all()
        .add(factor::Column::AccountId.eq(row.account_id.clone()))
        .add(factor::Column::Generation.eq(row.generation.clone()))
        .add(factor::Column::Revision.eq(row.revision))
}

fn check_updated(rows: u64) -> Result<()> {
    if rows == 1 {
        Ok(())
    } else {
        Err(factor_changed())
    }
}

fn factor_changed() -> Error {
    Error::conflict("Authenticator settings changed. Try again.")
}

fn invalid_code() -> Error {
    Error::bad("Invalid, expired, or already used verification code")
}

fn check_rate(row: &factor::Model, now: i64) -> Result<()> {
    if now < row.attempt_window_until && row.failed_attempts >= ATTEMPT_LIMIT {
        Err(Error::bad(
            "Too many verification attempts. Try again in a few minutes.",
        ))
    } else {
        Ok(())
    }
}

async fn record_failure<C: ConnectionTrait>(db: &C, row: &factor::Model, now: i64) -> Result<()> {
    let (attempts, expires) = if row.attempt_window_until <= now {
        (1, now + ATTEMPT_WINDOW)
    } else {
        (row.failed_attempts + 1, row.attempt_window_until)
    };
    let result = factor_update(row)
        .col_expr(factor::Column::FailedAttempts, Expr::value(attempts))
        .col_expr(factor::Column::AttemptWindowUntil, Expr::value(expires))
        .exec(db)
        .await?;
    check_updated(result.rows_affected)
}

fn accepted_update(
    row: &factor::Model,
    proof: Proof,
    hashes: Vec<String>,
) -> Result<sea_orm::UpdateMany<factor::Entity>> {
    let last_step = match proof {
        Proof::Totp(step) => step,
        Proof::Recovery(_) => row.last_step,
    };
    Ok(factor_update(row)
        .col_expr(factor::Column::LastStep, Expr::value(last_step))
        .col_expr(
            factor::Column::Recovery,
            Expr::value(serde_json::to_value(hashes)?),
        )
        .col_expr(factor::Column::FailedAttempts, Expr::value(0))
        .col_expr(factor::Column::AttemptWindowUntil, Expr::value(0_i64)))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Proof {
    Totp(i64),
    Recovery(usize),
}

fn verify_code(
    key: &[u8; 32],
    row: &factor::Model,
    value: &str,
    now: i64,
) -> Result<Option<Proof>> {
    let value = value.trim();
    if value.len() == DIGITS && value.bytes().all(|byte| byte.is_ascii_digit()) {
        let authenticator = authenticator(open_seed(key, row)?, "verification")?;
        let step = now / TOTP_STEP as i64;
        for candidate in [step - 1, step, step + 1] {
            if candidate > row.last_step
                && candidate >= 0
                && authenticator.check(value, candidate as u64 * TOTP_STEP)
            {
                return Ok(Some(Proof::Totp(candidate)));
            }
        }
        return Ok(None);
    }
    if !row.enabled
        || value.len() > RECOVERY_LEN + 3
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Ok(None);
    }
    let normalized = value.replace('-', "").to_ascii_uppercase();
    if normalized.len() != RECOVERY_LEN {
        return Ok(None);
    }
    let digest = digest("recovery", &row.account_id, &normalized);
    Ok(recovery_digests(row)?
        .iter()
        .position(|stored| bool::from(stored.as_bytes().ct_eq(digest.as_bytes())))
        .map(Proof::Recovery))
}

fn recovery_digests(row: &factor::Model) -> Result<Vec<String>> {
    Ok(serde_json::from_value(row.recovery.clone())?)
}

fn recovery_codes(account_id: &str) -> (Vec<String>, Vec<String>) {
    (0..RECOVERY_COUNT)
        .map(|_| {
            let normalized = Secret::Raw(new_random::<RECOVERY_BYTES>().to_vec())
                .to_encoded()
                .to_string();
            let formatted = normalized
                .as_bytes()
                .chunks(4)
                .map(|chunk| String::from_utf8_lossy(chunk))
                .collect::<Vec<_>>()
                .join("-");
            (formatted, digest("recovery", account_id, &normalized))
        })
        .unzip()
}

fn authenticator(seed: Vec<u8>, username: &str) -> Result<TOTP> {
    TOTP::new(
        Algorithm::SHA1,
        DIGITS,
        0,
        TOTP_STEP,
        seed,
        Some("Nibble".into()),
        username.into(),
    )
    .map_err(|error| anyhow::anyhow!("initializing TOTP: {error}").into())
}

fn new_random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

fn digest(purpose: &str, account_id: &str, token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"nibble/totp/");
    hasher.update(purpose.as_bytes());
    hasher.update(b"\0");
    hasher.update(account_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(token.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn seed_context(account_id: &str, generation: &str) -> String {
    format!("nibble/totp/v1\0{account_id}\0{generation}")
}

fn seal_seed(key: &[u8; 32], account_id: &str, generation: &str, seed: &[u8]) -> Result<String> {
    let nonce = new_random::<12>();
    let encrypted = Aes256Gcm::new(key.into())
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: seed,
                aad: seed_context(account_id, generation).as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("encrypting authenticator seed"))?;
    Ok(URL_SAFE_NO_PAD.encode([nonce.as_slice(), encrypted.as_slice()].concat()))
}

fn open_seed(key: &[u8; 32], row: &factor::Model) -> Result<Vec<u8>> {
    let buffer = URL_SAFE_NO_PAD.decode(&row.encrypted_seed)?;
    let (nonce, encrypted) = buffer
        .split_first_chunk::<12>()
        .ok_or_else(|| anyhow::anyhow!("authenticator seed is incomplete"))?;
    Ok(Aes256Gcm::new(key.into())
        .decrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: encrypted,
                aad: seed_context(&row.account_id, &row.generation).as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("decrypting authenticator seed"))?)
}

fn pending_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .filter_map(|part| part.trim().split_once('='))
        .find_map(|(name, value)| (name == COOKIE && value.len() == 43).then_some(value))
}

fn pending_cookie(app: &App, token: &str, seconds: i64) -> Result<HeaderValue> {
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
    Ok(HeaderValue::from_str(&format!(
        "{COOKIE}={token}; Path=/api/auth/mfa; HttpOnly; SameSite=Lax; Max-Age={seconds}{secure}"
    ))?)
}

pub(crate) fn clear_pending_cookie(app: &App) -> Result<HeaderValue> {
    pending_cookie(app, "", 0)
}

fn no_store<T: Serialize>(value: T) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()
}

#[cfg(test)]
mod tests {
    use sea_orm::{ActiveModelTrait, ConnectOptions, Database};

    use super::*;

    const TEST_KEY: [u8; 32] = [0x5a; 32];
    const TEST_SEED: &[u8] = b"12345678901234567890";

    fn sample() -> Result<factor::Model> {
        let account_id = String::from("test-account");
        let generation = String::from("test-generation");
        let encrypted_seed = seal_seed(&TEST_KEY, &account_id, &generation, TEST_SEED)?;
        Ok(factor::Model {
            account_id,
            generation,
            encrypted_seed,
            revision: 0,
            enabled: true,
            setup_expires_at: 0,
            recovery: serde_json::json!([]),
            last_step: -1,
            failed_attempts: 0,
            attempt_window_until: 0,
        })
    }

    async fn test_database() -> Result<DatabaseConnection> {
        let url = std::env::var("NIBBLE_DB_URI").unwrap_or_else(|_| "sqlite::memory:".into());
        let mut options = ConnectOptions::new(url);
        options.max_connections(1);
        let db = Database::connect(options).await?;
        migrate(&db).await?;
        Ok(db)
    }

    #[test]
    fn known_sha1_code_accepts_one_window_and_rejects_replay() -> Result<()> {
        let mut row = sample()?;
        assert_eq!(
            verify_code(&TEST_KEY, &row, "287082", 59)?,
            Some(Proof::Totp(1))
        );
        assert_eq!(
            verify_code(&TEST_KEY, &row, "287082", 89)?,
            Some(Proof::Totp(1))
        );
        assert_eq!(verify_code(&TEST_KEY, &row, "287082", 119)?, None);
        row.last_step = 1;
        assert_eq!(verify_code(&TEST_KEY, &row, "287082", 59)?, None);
        Ok(())
    }

    #[test]
    fn encrypted_seed_cannot_be_transplanted_to_another_account() -> Result<()> {
        let mut row = sample()?;
        assert_eq!(open_seed(&TEST_KEY, &row)?, TEST_SEED);
        row.account_id = "other-account".into();
        assert!(open_seed(&TEST_KEY, &row).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_recovery_snapshots_can_commit_only_once() -> Result<()> {
        let db = test_database().await?;
        migrate(&db).await?;
        let mut row = sample()?;
        let (codes, mut hashes) = recovery_codes(&row.account_id);
        row.recovery = serde_json::to_value(&hashes)?;
        assert_eq!(codes.len(), RECOVERY_COUNT);
        assert_ne!(&codes[0], &hashes[0]);
        let initial: factor::ActiveModel = row.clone().into();
        initial.insert(&db).await?;
        let proof = verify_code(&TEST_KEY, &row, &codes[0].to_ascii_lowercase(), 100)?;
        assert_eq!(proof, Some(Proof::Recovery(0)));
        let proof = proof.ok_or_else(invalid_code)?;
        hashes.remove(0);
        assert_eq!(
            accepted_update(&row, proof, hashes.clone())?
                .exec(&db)
                .await?
                .rows_affected,
            1
        );
        assert_eq!(
            accepted_update(&row, proof, hashes)?
                .exec(&db)
                .await?
                .rows_affected,
            0
        );
        let current = active_factor(&db, &row.account_id)
            .await?
            .ok_or_else(Error::missing)?;
        assert_eq!(verify_code(&TEST_KEY, &current, &codes[0], 100)?, None);
        assert!(verify_code(&TEST_KEY, &current, &codes[1], 100)?.is_some());
        pending_login::Entity::insert(pending_login::ActiveModel {
            account_id: Set(row.account_id.clone()),
            digest: Set("test-challenge".into()),
            factor_generation: Set(row.generation.clone()),
            expires_at: Set(1234),
        })
        .exec(&db)
        .await?;
        remove_for_account(&db, &row.account_id).await?;
        assert!(active_factor(&db, &row.account_id).await?.is_none());
        assert!(
            pending_login::Entity::find_by_id(row.account_id)
                .one(&db)
                .await?
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn attempts_are_limited_across_requests_and_reset_after_the_window() -> Result<()> {
        let db = test_database().await?;
        let initial: factor::ActiveModel = sample()?.into();
        let initial = initial.insert(&db).await?;
        let id = &initial.account_id;
        for _ in 0..ATTEMPT_LIMIT {
            let current = active_factor(&db, id).await?.ok_or_else(Error::missing)?;
            check_rate(&current, 100)?;
            record_failure(&db, &current, 100).await?;
        }
        let current = active_factor(&db, id).await?.ok_or_else(Error::missing)?;
        assert!(check_rate(&current, 100).is_err());
        let later = 100 + ATTEMPT_WINDOW;
        check_rate(&current, later)?;
        record_failure(&db, &current, later).await?;
        let next = active_factor(&db, id).await?.ok_or_else(Error::missing)?;
        assert_eq!(next.failed_attempts, 1);
        Ok(())
    }

    #[tokio::test]
    async fn passkey_consumes_only_the_current_unexpired_primary_login() -> Result<()> {
        let db = test_database().await?;
        let active: factor::ActiveModel = sample()?.into();
        let active = active.insert(&db).await?;
        let token = URL_SAFE_NO_PAD.encode([7_u8; 32]);
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{COOKIE}={token}"))?,
        );
        let now = Utc::now().timestamp();
        let pending = pending_login::ActiveModel {
            account_id: Set(active.account_id.clone()),
            digest: Set(digest("login", "", &token)),
            factor_generation: Set(active.generation.clone()),
            expires_at: Set(now + CHALLENGE_SECONDS),
        };
        pending.clone().insert(&db).await?;
        let tx = db.begin().await?;
        assert!(
            consume_passkey_pending(&tx, &headers, "other-account")
                .await
                .is_err_and(|e| e.is_unauthenticated())
        );
        consume_passkey_pending(&tx, &headers, &active.account_id).await?;
        tx.rollback().await?;
        let tx = db.begin().await?;
        consume_passkey_pending(&tx, &headers, &active.account_id).await?;
        tx.commit().await?;
        let tx = db.begin().await?;
        assert!(
            consume_passkey_pending(&tx, &headers, &active.account_id)
                .await
                .is_err_and(|e| e.is_unauthenticated())
        );
        tx.rollback().await?;
        for pending in [
            pending_login::ActiveModel {
                factor_generation: Set("stale generation".into()),
                ..pending.clone()
            },
            pending_login::ActiveModel {
                expires_at: Set(now),
                ..pending
            },
        ] {
            pending.insert(&db).await?;
            let tx = db.begin().await?;
            assert!(
                consume_passkey_pending(&tx, &headers, &active.account_id)
                    .await
                    .is_err_and(|e| e.is_unauthenticated())
            );
            tx.rollback().await?;
            pending_login::Entity::delete_by_id(active.account_id.clone())
                .exec(&db)
                .await?;
        }
        Ok(())
    }
}
