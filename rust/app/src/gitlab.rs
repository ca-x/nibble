mod remote;
mod store;
mod sync;

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set, sea_query::OnConflict};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use url::Url;

use crate::{
    App,
    auth::{self, User},
    error::{Error, Result},
    plugins::{self, Descriptor, GITLAB_SNIPPETS},
    secrets::{decrypt, encrypt},
};
use store::{account, intent, link, settings};

pub(crate) use remote::{Remote, deployment_url};
pub(crate) use store::migrate;
pub(crate) use sync::scheduled;

const INSTANCE: i32 = 1;
const DEFAULT_INTERVAL: i32 = 30;

pub(crate) struct Gitlab {
    pub(crate) remote: Remote,
    serial: Mutex<()>,
}

impl Gitlab {
    pub(crate) fn new(base: Url) -> anyhow::Result<Self> {
        Ok(Self {
            remote: Remote::new(base)?,
            serial: Mutex::new(()),
        })
    }
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/admin/plugins/gitlab-snippets", put(configure))
        .route(
            "/api/gitlab",
            get(status)
                .put(connect)
                .patch(preferences)
                .delete(disconnect),
        )
        .route("/api/gitlab/sync", post(sync::run))
        .route("/api/gists/{id}/gitlab", get(sync::export_state))
        .route("/api/gists/{id}/gitlab/push", post(sync::push))
        .route("/api/gists/{id}/gitlab/link", post(sync::recover_link))
}

#[derive(Serialize)]
pub(crate) struct Settings {
    #[serde(flatten)]
    plugin: Descriptor,
    installed: bool,
    enabled: bool,
    managed: bool,
    base_url: String,
}

pub(crate) async fn catalog_entry(app: &App) -> Result<Settings> {
    let row = settings::Entity::find_by_id(INSTANCE).one(&app.db).await?;
    Ok(Settings {
        plugin: GITLAB_SNIPPETS,
        installed: row.as_ref().is_some_and(|row| row.installed),
        enabled: row.is_some_and(|row| row.installed && row.enabled),
        managed: false,
        base_url: app.gitlab.remote.origin().to_owned(),
    })
}

pub(crate) async fn configured(app: &App) -> Result<bool> {
    Ok(catalog_entry(app).await?.enabled)
}

pub(crate) async fn enabled(app: &App) -> Result<bool> {
    Ok(app.plugins.gitlab().is_some() && configured(app).await?)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Change {
    Install,
    Uninstall,
    Configure { enabled: bool },
}

async fn configure(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Change>,
) -> Result<Json<Settings>> {
    plugins::administrator(&app, &headers).await?;
    {
        let _serial = app.gitlab.serial.lock().await;
        let previous = catalog_entry(&app).await?;
        let (installed, enabled) = match input {
            Change::Install => (true, previous.enabled),
            Change::Uninstall => (false, false),
            Change::Configure { enabled } if previous.installed => (true, enabled),
            Change::Configure { .. } => {
                return Err(Error::bad("Install GitLab Snippets before enabling it"));
            }
        };
        settings::Entity::insert(settings::ActiveModel {
            id: Set(INSTANCE),
            installed: Set(installed),
            enabled: Set(enabled),
        })
        .on_conflict(
            OnConflict::column(settings::Column::Id)
                .update_columns([settings::Column::Installed, settings::Column::Enabled])
                .to_owned(),
        )
        .exec(&app.db)
        .await?;
    }
    app.plugins.refresh(&app).await?;
    Ok(Json(catalog_entry(&app).await?))
}

async fn browser_user(app: &App, headers: &HeaderMap) -> Result<User> {
    let user = auth::require(app, headers).await?;
    user.session_only()?;
    Ok(user)
}

fn namespace(base: &str, remote_id: &str) -> String {
    auth::digest(&format!("gitlab\0{base}\0{remote_id}"))
}

fn binding(owner: &str, namespace: &str) -> String {
    format!("gitlab\0{owner}\0{namespace}")
}

async fn connection(app: &App, owner: &str) -> Result<Option<account::Model>> {
    let row = account::Entity::find_by_id(owner).one(&app.db).await?;
    Ok(row
        .filter(|row| row.namespace == namespace(app.gitlab.remote.origin(), &row.remote_user_id)))
}

async fn required_connection(app: &App, owner: &str) -> Result<account::Model> {
    connection(app, owner)
        .await?
        .ok_or_else(|| Error::conflict("Connect a GitLab account first"))
}

fn credential(app: &App, row: &account::Model) -> Result<String> {
    decrypt(
        &app.config.key,
        &binding(&row.account_id, &row.namespace),
        &row.credential,
    )
    .map_err(|_| Error::conflict("Reconnect GitLab to restore access to this account"))
}

async fn remote(app: &App) -> Result<std::sync::Arc<Remote>> {
    if configured(app).await?
        && let Some(remote) = app.plugins.gitlab()
    {
        return Ok(remote);
    }
    Err(Error::bad("GitLab sync is disabled"))
}

#[derive(Serialize)]
struct Status {
    enabled: bool,
    connected: bool,
    base_url: String,
    username: Option<String>,
    auto_pull: bool,
    auto_push: bool,
    interval_minutes: i32,
    last_sync: Option<String>,
    error: Option<String>,
}

async fn status_for(app: &App, owner: &str) -> Result<Json<Status>> {
    let row = connection(app, owner).await?;
    Ok(Json(Status {
        enabled: enabled(app).await?,
        connected: row.is_some(),
        base_url: app.gitlab.remote.origin().to_owned(),
        username: row.as_ref().map(|row| row.username.clone()),
        auto_pull: row.as_ref().is_some_and(|row| row.auto_pull),
        auto_push: row.as_ref().is_some_and(|row| row.auto_push),
        interval_minutes: row
            .as_ref()
            .map_or(DEFAULT_INTERVAL, |row| row.interval_minutes),
        last_sync: row.as_ref().and_then(|row| row.last_sync.clone()),
        error: row.and_then(|row| row.error),
    }))
}

async fn status(State(app): State<App>, headers: HeaderMap) -> Result<Json<Status>> {
    status_for(&app, &browser_user(&app, &headers).await?.id).await
}

#[derive(Deserialize)]
struct Connect {
    token: String,
}

async fn connect(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Connect>,
) -> Result<Json<Status>> {
    let user = browser_user(&app, &headers).await?;
    let value = input.token.trim();
    if value.is_empty() || value.len() > 512 || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(Error::bad("Enter a valid GitLab personal access token"));
    }
    let _serial = app.gitlab.serial.lock().await;
    let remote = remote(&app).await?;
    let profile = remote.profile(value).await?;
    if profile.id == 0 || profile.username.is_empty() {
        return Err(Error::upstream("GitLab returned an invalid user profile"));
    }
    let remote_id = profile.id.to_string();
    let namespace = namespace(remote.origin(), &remote_id);
    let sealed = encrypt(&app.config.key, &binding(&user.id, &namespace), value)?;
    let _writer = app.writer.lock().await;
    if auth::user_by_id(&app, &user.id).await?.is_none() {
        return Err(Error::unauthenticated());
    }
    let previous = account::Entity::find_by_id(&user.id).one(&app.db).await?;
    let same = previous.filter(|row| row.namespace == namespace);
    account::Entity::insert(account::ActiveModel {
        account_id: Set(user.id.clone()),
        namespace: Set(namespace),
        remote_user_id: Set(remote_id),
        username: Set(profile.username),
        credential: Set(sealed),
        auto_pull: Set(same.as_ref().is_some_and(|row| row.auto_pull)),
        auto_push: Set(same.as_ref().is_some_and(|row| row.auto_push)),
        interval_minutes: Set(same
            .as_ref()
            .map_or(DEFAULT_INTERVAL, |row| row.interval_minutes)),
        last_sync: Set(same.and_then(|row| row.last_sync)),
        error: Set(None),
    })
    .on_conflict(
        OnConflict::column(account::Column::AccountId)
            .update_columns([
                account::Column::Namespace,
                account::Column::RemoteUserId,
                account::Column::Username,
                account::Column::Credential,
                account::Column::AutoPull,
                account::Column::AutoPush,
                account::Column::IntervalMinutes,
                account::Column::LastSync,
                account::Column::Error,
            ])
            .to_owned(),
    )
    .exec(&app.db)
    .await?;
    status_for(&app, &user.id).await
}

#[derive(Deserialize)]
struct Preferences {
    auto_pull: bool,
    auto_push: bool,
    interval_minutes: i32,
}

async fn preferences(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Preferences>,
) -> Result<Json<Status>> {
    use sea_orm::sea_query::Expr;
    let user = browser_user(&app, &headers).await?;
    if !(5..=1440).contains(&input.interval_minutes) {
        return Err(Error::bad("Use a sync interval between 5 and 1440 minutes"));
    }
    let _serial = app.gitlab.serial.lock().await;
    remote(&app).await?;
    let row = required_connection(&app, &user.id).await?;
    account::Entity::update_many()
        .filter(account::Column::AccountId.eq(&row.account_id))
        .filter(account::Column::Namespace.eq(&row.namespace))
        .col_expr(account::Column::AutoPull, Expr::value(input.auto_pull))
        .col_expr(account::Column::AutoPush, Expr::value(input.auto_push))
        .col_expr(
            account::Column::IntervalMinutes,
            Expr::value(input.interval_minutes),
        )
        .exec(&app.db)
        .await?;
    status_for(&app, &user.id).await
}

async fn disconnect(State(app): State<App>, headers: HeaderMap) -> Result<StatusCode> {
    let user = browser_user(&app, &headers).await?;
    let _serial = app.gitlab.serial.lock().await;
    account::Entity::delete_by_id(user.id).exec(&app.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn erase_account(db: &impl ConnectionTrait, id: &str) -> Result<()> {
    account::Entity::delete_by_id(id).exec(db).await?;
    link::Entity::delete_many()
        .filter(link::Column::OwnerId.eq(id))
        .exec(db)
        .await?;
    intent::Entity::delete_many()
        .filter(intent::Column::OwnerId.eq(id))
        .exec(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
