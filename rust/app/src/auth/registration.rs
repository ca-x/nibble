use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, EntityTrait,
    QueryFilter, Set, TransactionTrait, sea_query::OnConflict,
};
use serde::Serialize;

use crate::{App, db::setting, error::Result};

const OPEN: &str = "registration_open";
const OVERRIDE: &str = "registration_override";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Policy {
    Open,
    InvitationOnly,
    Closed,
}

pub(crate) async fn policy(app: &App, db: &impl ConnectionTrait) -> Result<Policy> {
    let settings = setting::Entity::find()
        .filter(setting::Column::Key.is_in([OPEN, OVERRIDE]))
        .all(db)
        .await?;
    let mut open = app.config.registration_open;
    let mut overridden = false;
    for item in settings {
        match item.key.as_str() {
            OPEN => open = item.value,
            OVERRIDE => overridden = item.value,
            _ => {}
        }
    }
    Ok(match (open, overridden) {
        (true, _) => Policy::Open,
        (false, false) => Policy::InvitationOnly,
        (false, true) => Policy::Closed,
    })
}

pub(crate) async fn begin(db: &DatabaseConnection) -> Result<DatabaseTransaction> {
    let tx = db.begin().await?;
    // Take the same row lock as set_open before a snapshot read or invitation redemption.
    // Creating the row with false preserves the deployment policy until an administrator acts.
    setting::Entity::insert(setting::ActiveModel {
        key: Set(OVERRIDE.into()),
        value: Set(false),
    })
    .on_conflict(
        OnConflict::column(setting::Column::Key)
            .update_column(setting::Column::Key)
            .to_owned(),
    )
    .exec_without_returning(&tx)
    .await?;
    Ok(tx)
}

pub(crate) async fn set_open(
    tx: &DatabaseTransaction,
    open: bool,
) -> std::result::Result<(), sea_orm::DbErr> {
    for (key, value) in [(OVERRIDE, true), (OPEN, open)] {
        setting::Entity::insert(setting::ActiveModel {
            key: Set(key.into()),
            value: Set(value),
        })
        .on_conflict(
            OnConflict::column(setting::Column::Key)
                .update_column(setting::Column::Value)
                .to_owned(),
        )
        .exec_without_returning(tx)
        .await?;
    }
    Ok(())
}
