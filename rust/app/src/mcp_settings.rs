//! Install and enable state for the built-in MCP server plugin.
use axum::{Json, Router, extract::State, http::HeaderMap, routing::put};
use sea_orm::{DatabaseConnection, EntityTrait, Set, entity::prelude::*, sea_query::OnConflict};
use serde::{Deserialize, Serialize};

use crate::{
    App, db,
    error::{Error, Result as AppResult},
    plugins::{self, Descriptor, MCP},
};

const INSTANCE: i32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "mcp_settings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i32,
    pub installed: bool,
    pub enabled: bool,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}
impl ActiveModelBehavior for ActiveModel {}

pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    db::create_table(db, Entity).await?;
    Entity::insert(ActiveModel {
        id: Set(INSTANCE),
        installed: Set(false),
        enabled: Set(false),
    })
    .on_conflict(OnConflict::column(Column::Id).do_nothing().to_owned())
    .do_nothing()
    .exec(db)
    .await?;
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct Settings {
    #[serde(flatten)]
    plugin: Descriptor,
    installed: bool,
    enabled: bool,
    managed: bool,
    /// Path the Streamable HTTP transport is served from.
    endpoint: &'static str,
}

pub(crate) async fn catalog_entry(app: &App) -> AppResult<Settings> {
    let row = Entity::find_by_id(INSTANCE).one(&app.db).await?;
    Ok(Settings {
        plugin: MCP,
        installed: row.as_ref().is_some_and(|row| row.installed),
        enabled: row.is_some_and(|row| row.installed && row.enabled),
        managed: false,
        endpoint: crate::mcp::ENDPOINT,
    })
}

/// True when the plugin is installed and switched on, so `/mcp` answers.
pub(crate) async fn enabled(app: &App) -> AppResult<bool> {
    Ok(catalog_entry(app).await?.enabled)
}

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/api/admin/plugins/mcp", put(configure))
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
) -> AppResult<Json<Settings>> {
    plugins::administrator(&app, &headers).await?;
    let _guard = app.writer.lock().await;
    let previous = catalog_entry(&app).await?;
    let (installed, enabled) = match input {
        Change::Install => (true, previous.enabled),
        Change::Uninstall => (false, false),
        Change::Configure { enabled } if previous.installed => (true, enabled),
        Change::Configure { .. } => {
            return Err(Error::bad("Install the MCP server before enabling it"));
        }
    };
    Entity::insert(ActiveModel {
        id: Set(INSTANCE),
        installed: Set(installed),
        enabled: Set(enabled),
    })
    .on_conflict(
        OnConflict::column(Column::Id)
            .update_columns([Column::Installed, Column::Enabled])
            .to_owned(),
    )
    .exec(&app.db)
    .await?;
    drop(_guard);
    Ok(Json(catalog_entry(&app).await?))
}
