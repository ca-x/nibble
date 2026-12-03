use axum::{Json, extract::State, http::HeaderMap};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, EntityTrait, QuerySelect, Set,
    sea_query::{ColumnDef, OnConflict, Table},
};
use serde::{Deserialize, Serialize};

use crate::{
    App,
    db::github_account,
    error::{Error, Result as AppResult},
    plugins::{Descriptor, GITHUB_GIST, administrator},
};

#[derive(Clone, Debug, PartialEq, Eq, sea_orm::DeriveEntityModel)]
#[sea_orm(table_name = "github_settings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i32,
    pub installed: bool,
    pub enabled: bool,
    pub client_id: Option<String>,
}

use sea_orm::entity::prelude::*;

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}
impl ActiveModelBehavior for ActiveModel {}

const INSTANCE: i32 = 1;

pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    async fn check(db: &DatabaseConnection) -> std::result::Result<(), DbErr> {
        github_account::Entity::find()
            .select_only()
            .column(github_account::Column::AutoPush)
            .limit(0)
            .into_tuple::<bool>()
            .all(db)
            .await?;
        Ok(())
    }
    crate::db::create_table(db, Entity).await?;
    if check(db).await.is_err() {
        let mut alter = Table::alter();
        alter.table(github_account::Entity).add_column(
            ColumnDef::new(github_account::Column::AutoPush)
                .boolean()
                .not_null()
                .default(false),
        );
        if let Err(error) = db.execute(db.get_database_backend().build(&alter)).await {
            check(db).await.map_err(|_| error)?;
        }
    }
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct Settings {
    #[serde(flatten)]
    plugin: Descriptor,
    installed: bool,
    enabled: bool,
    managed: bool,
    client_id: Option<String>,
}

pub(crate) async fn catalog_entry(app: &App) -> AppResult<Settings> {
    let row = Entity::find_by_id(INSTANCE).one(&app.db).await?;
    let managed = app.config.github_client_id.is_some();
    let installed = row.as_ref().map_or(managed, |row| row.installed);
    let enabled = row.as_ref().map_or(managed, |row| row.enabled);
    let client_id = app
        .config
        .github_client_id
        .clone()
        .or_else(|| row.and_then(|row| row.client_id));
    Ok(Settings {
        plugin: GITHUB_GIST,
        installed,
        enabled: installed && enabled && client_id.is_some(),
        managed,
        client_id,
    })
}

pub(crate) async fn configured(app: &App) -> anyhow::Result<bool> {
    catalog_entry(app)
        .await
        .map(|settings| settings.enabled)
        .map_err(|error| anyhow::anyhow!("reading GitHub plugin settings: {error:?}"))
}

pub(super) async fn client_id(app: &App) -> AppResult<Option<String>> {
    let settings = catalog_entry(app).await?;
    Ok(if settings.enabled && app.plugins.github().is_some() {
        settings.client_id
    } else {
        None
    })
}

pub(super) async fn required_client_id(app: &App) -> AppResult<String> {
    client_id(app)
        .await?
        .ok_or_else(|| Error::bad("GitHub device authorization is disabled"))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum Input {
    Install,
    Uninstall,
    Configure {
        enabled: bool,
        client_id: Option<String>,
    },
}

pub(super) async fn put(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Input>,
) -> AppResult<Json<Settings>> {
    administrator(&app, &headers).await?;
    {
        let _serial = app.github.serial.lock().await;
        let mut devices = app.github.devices.lock().await;
        let managed = app.config.github_client_id.is_some();
        let previous = Entity::find_by_id(INSTANCE)
            .one(&app.db)
            .await?
            .unwrap_or(Model {
                id: INSTANCE,
                installed: managed,
                enabled: managed,
                client_id: None,
            });
        let mut next = previous.clone();
        match input {
            Input::Install => next.installed = true,
            Input::Uninstall => {
                next.installed = false;
                next.enabled = false;
            }
            Input::Configure { enabled, client_id } => {
                if !previous.installed {
                    return Err(Error::bad(
                        "Install the GitHub Gist plugin before configuring it",
                    ));
                }
                if let Some(client_id) = client_id {
                    if managed {
                        return Err(Error::conflict(
                            "GitHub device authorization is managed by deployment configuration",
                        ));
                    }
                    let value = client_id.trim();
                    if value.len() > 128
                        || !value
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                    {
                        return Err(Error::bad("Enter a valid GitHub OAuth App client ID"));
                    }
                    next.client_id = (!value.is_empty()).then(|| value.to_owned());
                }
                if enabled && next.client_id.is_none() && !managed {
                    return Err(Error::bad(
                        "Enter the GitHub OAuth App client ID before enabling the plugin",
                    ));
                }
                next.enabled = enabled;
            }
        }
        if next != previous {
            Entity::insert(ActiveModel {
                id: Set(INSTANCE),
                installed: Set(next.installed),
                enabled: Set(next.enabled),
                client_id: Set(next.client_id),
            })
            .on_conflict(
                OnConflict::column(Column::Id)
                    .update_columns([Column::Installed, Column::Enabled, Column::ClientId])
                    .to_owned(),
            )
            .exec_without_returning(&app.db)
            .await?;
            devices.clear();
        }
    }
    app.plugins.refresh(&app).await?;
    Ok(Json(catalog_entry(&app).await?))
}
