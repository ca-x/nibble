mod remote;
mod settings;
mod sync;

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use url::Url;

use crate::{
    App,
    auth::{self, User},
    db::{self, github_account, github_link, github_push},
    error::{Error, Result},
    gists::{self, Gist},
    snippet_sync,
};

pub(crate) use remote::GithubRemote;
use remote::{api_request, complete_remote, payload_files};
pub(crate) use settings::{Settings, catalog_entry, configured, migrate};
pub(crate) use sync::scheduled;
use sync::{local_snapshot, provider};

pub(crate) async fn enabled(app: &App) -> Result<bool> {
    Ok(settings::client_id(app).await?.is_some())
}

const DEFAULT_INTERVAL: i32 = 30;
const OAUTH: &str = "https://github.com/login";

pub(crate) struct Github {
    http: reqwest::Client,
    devices: Mutex<HashMap<String, Device>>,
    serial: Mutex<()>,
}

struct Device {
    code: String,
    interval: Duration,
    next: Instant,
    expires: Instant,
    polling: bool,
}

impl Github {
    pub(crate) fn new() -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("Nibble/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(25))
            .build()?;
        Ok(Self {
            http,
            devices: Mutex::new(HashMap::new()),
            serial: Mutex::new(()),
        })
    }

    pub(crate) fn oauth_client(&self) -> &reqwest::Client {
        &self.http
    }

    fn request(&self, method: reqwest::Method, path: &str, token: &str) -> reqwest::RequestBuilder {
        api_request(&self.http, method, path, token)
    }
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/api/admin/plugins/github-gist",
            axum::routing::put(settings::put),
        )
        .route(
            "/api/github",
            get(status).patch(preferences).delete(disconnect),
        )
        .route("/api/github/device", post(begin))
        .route("/api/github/device/poll", post(poll))
        .route("/api/github/pull", post(sync::pull))
        .route("/api/github/sync", post(sync::sync_now))
        .route("/api/gists/{id}/github/push", post(push))
}

async fn browser_user(app: &App, headers: &HeaderMap) -> Result<User> {
    let user = auth::require(app, headers).await?;
    user.session_only()?;
    Ok(user)
}

#[derive(Serialize)]
struct Status {
    enabled: bool,
    connected: bool,
    username: Option<String>,
    auto_pull: bool,
    auto_push: bool,
    interval_minutes: i32,
    last_sync: Option<String>,
    error: Option<String>,
}

async fn status(State(app): State<App>, headers: HeaderMap) -> Result<Json<Status>> {
    let user = browser_user(&app, &headers).await?;
    status_for(&app, &user.id).await
}

async fn status_for(app: &App, owner: &str) -> Result<Json<Status>> {
    let enabled = enabled(app).await?;
    let result = github_account::Entity::find_by_id(owner)
        .one(&app.db)
        .await?;
    Ok(Json(match result {
        Some(row) => Status {
            enabled,
            connected: true,
            username: Some(row.username),
            auto_pull: row.auto_pull,
            auto_push: row.auto_push,
            interval_minutes: row.interval_minutes,
            last_sync: row.last_sync,
            error: row.error,
        },
        None => Status {
            enabled,
            connected: false,
            username: None,
            auto_pull: false,
            auto_push: false,
            interval_minutes: DEFAULT_INTERVAL,
            last_sync: None,
            error: None,
        },
    }))
}

#[derive(Deserialize)]
struct DeviceCode {
    device_code: String,
    user_code: String,
    verification_uri: String,
    interval: u64,
    expires_in: u64,
}

async fn begin(State(app): State<App>, headers: HeaderMap) -> Result<Json<Value>> {
    let user = browser_user(&app, &headers).await?;
    let client_id = settings::required_client_id(&app).await?;
    let info: DeviceCode = decode(
        app.github
            .http
            .post(format!("{OAUTH}/device/code"))
            .header("Accept", "application/json")
            .form(&[("client_id", client_id.as_str()), ("scope", "gist")]),
    )
    .await?;
    let uri = Url::parse(&info.verification_uri)
        .map_err(|_| Error::upstream("GitHub returned an invalid verification URL"))?;
    if uri.scheme() != "https"
        || uri.host_str() != Some("github.com")
        || uri.path() != "/login/device"
    {
        return Err(Error::upstream(
            "GitHub returned an invalid verification URL",
        ));
    }
    let at = Instant::now();
    let interval = Duration::from_secs(info.interval.clamp(1, 120));
    let expires_in = info.expires_in.min(3600);
    let mut pending = app.github.devices.lock().await;
    if settings::client_id(&app).await?.as_deref() != Some(&client_id) {
        return Err(Error::conflict(
            "GitHub device authorization settings changed",
        ));
    }
    pending.retain(|_, item| item.expires > at);
    pending.insert(
        user.id,
        Device {
            code: info.device_code,
            interval,
            next: at + interval,
            expires: at + Duration::from_secs(expires_in),
            polling: false,
        },
    );
    Ok(Json(
        json!({"user_code": info.user_code, "verification_uri": uri.as_str(), "interval": interval.as_secs(), "expires_in": expires_in}),
    ))
}

#[derive(Deserialize)]
struct OAuthToken {
    access_token: Option<String>,
    error: Option<String>,
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct GithubUser {
    id: u64,
    login: String,
}

fn poll_json(status: &str, interval: Duration) -> Json<Value> {
    Json(json!({"status": status, "interval": interval.as_secs().max(1)}))
}

async fn poll(State(app): State<App>, headers: HeaderMap) -> Result<Json<Value>> {
    let user = browser_user(&app, &headers).await?;
    let client_id = settings::required_client_id(&app).await?;
    let code = {
        let mut pending = app.github.devices.lock().await;
        let Some(device) = pending.get_mut(&user.id) else {
            return Ok(poll_json("expired", Duration::ZERO));
        };
        let now = Instant::now();
        if device.expires <= now {
            pending.remove(&user.id);
            return Ok(poll_json("expired", Duration::ZERO));
        }
        if device.polling || device.next > now {
            return Ok(poll_json("pending", device.interval));
        }
        device.polling = true;
        device.code.clone()
    };
    let result: Result<OAuthToken> = decode(
        app.github
            .http
            .post(format!("{OAUTH}/oauth/access_token"))
            .header("Accept", "application/json")
            .form(&[
                ("client_id", client_id.as_str()),
                ("device_code", code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ]),
    )
    .await;
    let mut pending = app.github.devices.lock().await;
    let Some(device) = pending.get_mut(&user.id).filter(|item| item.code == code) else {
        return Ok(poll_json("expired", Duration::ZERO));
    };
    device.polling = false;
    device.next = Instant::now() + device.interval;
    let reply = result?;
    let interval = device.interval;
    let Some(token) = reply.access_token else {
        return match reply.error.as_deref() {
            Some("authorization_pending") => Ok(poll_json("pending", interval)),
            Some("slow_down") => {
                device.interval = Duration::from_secs(
                    reply
                        .interval
                        .unwrap_or(interval.as_secs() + 5)
                        .max(interval.as_secs() + 5),
                );
                device.next = Instant::now() + device.interval;
                Ok(poll_json("slow_down", device.interval))
            }
            Some("expired_token" | "access_denied") => {
                pending.remove(&user.id);
                Ok(poll_json(
                    if reply.error.as_deref() == Some("expired_token") {
                        "expired"
                    } else {
                        "denied"
                    },
                    interval,
                ))
            }
            _ => Err(Error::upstream(
                "GitHub could not complete device authorization",
            )),
        };
    };
    drop(pending);
    let profile: GithubUser =
        decode(app.github.request(reqwest::Method::GET, "/user", &token)).await?;
    let _guard = app.github.serial.lock().await;
    let mut pending = app.github.devices.lock().await;
    if pending
        .get(&user.id)
        .is_none_or(|device| device.code != code)
    {
        return Ok(poll_json("expired", interval));
    }
    let credential = encrypt(&app.config.key, &user.id, &token)?;
    let remote_user_id = profile.id.to_string();
    match github_account::Entity::find_by_id(&user.id)
        .one(&app.db)
        .await?
    {
        Some(row) => {
            let same_account = row.github_user_id == remote_user_id;
            let mut active = github_account::ActiveModel::from(row);
            active.github_user_id = Set(remote_user_id);
            active.username = Set(profile.login);
            active.credential = Set(credential);
            active.error = Set(None);
            if !same_account {
                active.auto_pull = Set(false);
                active.auto_push = Set(false);
                active.last_sync = Set(None);
            }
            active.update(&app.db).await?;
        }
        None => {
            github_account::ActiveModel {
                account_id: Set(user.id.clone()),
                github_user_id: Set(remote_user_id),
                username: Set(profile.login),
                credential: Set(credential),
                auto_pull: Set(false),
                auto_push: Set(false),
                interval_minutes: Set(DEFAULT_INTERVAL),
                last_sync: Set(None),
                error: Set(None),
            }
            .insert(&app.db)
            .await?;
        }
    }
    pending.remove(&user.id);
    Ok(poll_json("connected", interval))
}

fn encrypt(key: &[u8; 32], owner: &str, token: &str) -> Result<String> {
    let cipher = Aes256Gcm::new(key.into());
    let mut nonce = [0_u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let body = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: token.as_bytes(),
                aad: owner.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("encrypting GitHub credential"))?;
    Ok(URL_SAFE_NO_PAD.encode([nonce.as_slice(), &body].concat()))
}

fn token(app: &App, row: &github_account::Model) -> Result<String> {
    let body = URL_SAFE_NO_PAD.decode(&row.credential)?;
    let (nonce, ciphertext) = body
        .split_at_checked(12)
        .ok_or_else(|| anyhow::anyhow!("missing GitHub credential nonce"))?;
    let cipher = Aes256Gcm::new((&app.config.key).into());
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: row.account_id.as_bytes(),
            },
        )
        .map_err(|_| Error::conflict("Reconnect GitHub to restore access to this account"))?;
    Ok(String::from_utf8(plaintext)?)
}

#[derive(Deserialize)]
struct Preferences {
    auto_pull: bool,
    auto_push: Option<bool>,
    interval_minutes: i32,
}

async fn preferences(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Preferences>,
) -> Result<Json<Status>> {
    let user = browser_user(&app, &headers).await?;
    if !(5..=1440).contains(&input.interval_minutes) {
        return Err(Error::bad("Use a sync interval between 5 and 1440 minutes"));
    }
    let _lock = app.github.serial.lock().await;
    settings::required_client_id(&app).await?;
    let mut row = github_account::ActiveModel::from(connection(&app, &user).await?);
    row.auto_pull = Set(input.auto_pull);
    if let Some(auto_push) = input.auto_push {
        row.auto_push = Set(auto_push);
    }
    row.interval_minutes = Set(input.interval_minutes);
    row.update(&app.db).await?;
    status_for(&app, &user.id).await
}

async fn disconnect(State(app): State<App>, headers: HeaderMap) -> Result<StatusCode> {
    let user = browser_user(&app, &headers).await?;
    let _lock = app.github.serial.lock().await;
    app.github.devices.lock().await.remove(&user.id);
    github_account::Entity::delete_by_id(user.id)
        .exec(&app.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn connection(app: &App, user: &User) -> Result<github_account::Model> {
    github_account::Entity::find_by_id(&user.id)
        .one(&app.db)
        .await?
        .ok_or_else(|| Error::conflict("Connect a GitHub account first"))
}

async fn decode<T: serde::de::DeserializeOwned>(request: reqwest::RequestBuilder) -> Result<T> {
    let response = request
        .send()
        .await
        .map_err(|_| Error::upstream("Could not reach GitHub"))?;
    if !response.status().is_success() {
        let code = response.status().as_u16();
        return Err(Error::upstream(format!("GitHub returned HTTP {code}")));
    }
    response
        .json()
        .await
        .map_err(|_| Error::upstream("GitHub returned an unreadable response"))
}

async fn push(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Gist>> {
    let user = browser_user(&app, &headers).await?;
    let _serial = app.github.serial.lock().await;
    let provider = provider(&app).await?;
    let connection = connection(&app, &user).await?;
    let access = token(&app, &connection)?;
    let (row, local, link) = {
        let _writer = app.writer.lock().await;
        let row = gists::model(&app, &id).await?;
        gists::can_write(&user, &row)?;
        if row.visibility == "private" {
            return Err(Error::bad(
                "Change the snippet to Unlisted before sending it to GitHub. Anyone with the GitHub link can read a secret Gist.",
            ));
        }
        let row = gists::refresh_locked(&app, row).await?;
        let local = local_snapshot(&app, &row).await?;
        if local.files.keys().any(|name| name.contains('/')) {
            return Err(Error::bad(
                "GitHub Gist does not accept folders in file names",
            ));
        }
        let link = github_link::Entity::find()
            .filter(github_link::Column::GistId.eq(&id))
            .one(&app.db)
            .await?;
        (row, local, link)
    };
    let local_hash = local.hash()?;
    let (remote_id, remote_hash) = if let Some(link) = &link {
        if link.github_user_id != connection.github_user_id || link.account_id != user.id {
            return Err(Error::conflict(
                "This snippet is linked to a different GitHub account",
            ));
        }
        let digest = snippet_sync::push_linked(
            &*provider,
            &access,
            &link.github_id,
            &link.remote_digest,
            &local,
            &local_hash,
        )
        .await?;
        (link.github_id.clone(), digest)
    } else {
        if github_push::Entity::find_by_id(&id)
            .one(&app.db)
            .await?
            .is_some()
        {
            return Err(Error::conflict(
                "The outcome of a previous GitHub create is unknown. Check GitHub before resolving the pending push.",
            ));
        }
        github_push::ActiveModel {
            gist_id: Set(id.clone()),
            account_id: Set(user.id.clone()),
            github_user_id: Set(connection.github_user_id.clone()),
            local_digest: Set(local_hash.clone()),
            created_at: Set(db::now()),
        }
        .insert(&app.db)
        .await?;
        let request = app.github.request(reqwest::Method::POST, "/gists", &access).json(&json!({"description": local.description, "files": payload_files(&local), "public": local.public}));
        let response = request.send().await.map_err(|_| {
            Error::upstream("GitHub did not confirm creation. Check GitHub before trying again.")
        })?;
        if !response.status().is_success() {
            let status = response.status();
            if matches!(status.as_u16(), 400 | 401 | 403 | 404 | 422 | 429) {
                github_push::Entity::delete_by_id(&id).exec(&app.db).await?;
            }
            return Err(Error::upstream(format!(
                "GitHub returned HTTP {}",
                status.as_u16()
            )));
        }
        let created = response.json().await.map_err(|_| {
            Error::upstream("GitHub did not confirm creation with a readable Gist receipt")
        })?;
        let (id, after) = complete_remote(&app.github.http, created).await?;
        (id, after.hash()?)
    };
    let tx = app.db.begin().await?;
    if let Some(link) = link {
        let mut active = github_link::ActiveModel::from(link);
        active.local_digest = Set(local_hash);
        active.remote_digest = Set(remote_hash);
        active.update(&tx).await?;
    } else {
        github_link::ActiveModel {
            account_id: Set(user.id.clone()),
            github_user_id: Set(connection.github_user_id),
            github_id: Set(remote_id),
            gist_id: Set(id.clone()),
            local_digest: Set(local_hash),
            remote_digest: Set(remote_hash),
        }
        .insert(&tx)
        .await?;
        github_push::Entity::delete_by_id(&id).exec(&tx).await?;
    }
    tx.commit().await?;
    Ok(Json(gists::full(&app, &headers, Some(&user), row).await?))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_tokens_are_bound_to_the_local_account() -> anyhow::Result<()> {
        let key = [56_u8; 32];
        let token = "a credential that should never be returned";
        let encrypted = encrypt(&key, "account-one", token)
            .map_err(|_| anyhow::anyhow!("encryption failed"))?;
        let raw = URL_SAFE_NO_PAD.decode(encrypted)?;
        let (nonce, data) = raw.split_at(12);
        let cipher = Aes256Gcm::new((&key).into());
        assert!(
            cipher
                .decrypt(
                    Nonce::from_slice(nonce),
                    Payload {
                        msg: data,
                        aad: b"account-two"
                    }
                )
                .is_err()
        );
        let roundtrip = cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: data,
                    aad: b"account-one",
                },
            )
            .map_err(|_| anyhow::anyhow!("decryption failed"))?;
        assert_eq!(roundtrip, token.as_bytes());
        Ok(())
    }
}
