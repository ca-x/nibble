use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction,
    EntityTrait, IntoActiveModel, QueryFilter, QuerySelect, QueryTrait, Set, TransactionTrait,
    sea_query::{LockType, OnConflict, Query},
};

use crate::{
    db::account,
    error::{Error, Result},
};

mod name {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "account_names")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub username: String,
        #[sea_orm(indexed)]
        pub account_id: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    crate::db::create_table(db, name::Entity).await?;
    let accounts = account::Entity::find()
        .select_only()
        .column(account::Column::Username)
        .column(account::Column::Id)
        // SQLite uses WHERE to distinguish an upsert from a JOIN's ON clause.
        .filter(account::Column::Username.is_not_null())
        .into_query();
    let insert = Query::insert()
        .into_table(name::Entity)
        .columns([name::Column::Username, name::Column::AccountId])
        .select_from(accounts)?
        .on_conflict(preserve_name())
        .to_owned();
    db.execute(db.get_database_backend().build(&insert)).await?;
    Ok(())
}

pub(crate) async fn update_profile(
    db: &DatabaseConnection,
    id: &str,
    username: Option<&str>,
    email: Option<String>,
) -> Result<account::Model> {
    let tx = db.begin().await?;
    let row = super::lock_account(&tx, id).await?;
    let mut profile = row.into_active_model();
    rename(&tx, &mut profile, id, username).await?;
    if let Some(email) = email {
        profile.email = Set(email);
    }
    let updated = profile.update(&tx).await?;
    tx.commit().await?;
    Ok(updated)
}

pub(super) async fn rename(
    tx: &DatabaseTransaction,
    profile: &mut account::ActiveModel,
    id: &str,
    username: Option<&str>,
) -> Result<()> {
    if let Some(proposed) =
        username.filter(|proposed| !profile.username.as_ref().eq_ignore_ascii_case(proposed))
    {
        let name = normalize_rename(proposed)?;
        claim(tx, &name, id).await?;
        if profile.display_name.as_ref() == profile.username.as_ref() {
            profile.display_name = Set(String::new());
        }
        profile.username = Set(name);
    }
    Ok(())
}

fn normalize_rename(value: &str) -> Result<String> {
    let name = super::normalize_username(value)?;
    if value.len() != name.len()
        || name.len() > 24
        || name.contains('_')
        || matches!(
            name.as_str(),
            "api"
                | "assets"
                | "embed"
                | "git"
                | "gists"
                | "healthcheck"
                | "init"
                | "library"
                | "metrics"
                | "mfa"
                | "oauth"
                | "preview"
                | "settings"
                | "webauthn"
        )
    {
        return Err(Error::bad(
            "Use an available username with 2–24 letters, numbers or dashes",
        ));
    }
    Ok(name)
}

fn preserve_name() -> OnConflict {
    OnConflict::column(name::Column::Username)
        .update_column(name::Column::Username)
        .to_owned()
}

/// Reserve a name for an account within the transaction that creates or renames it.
pub(super) async fn claim(tx: &DatabaseTransaction, username: &str, id: &str) -> Result<()> {
    name::Entity::insert(name::ActiveModel {
        username: Set(username.to_owned()),
        account_id: Set(id.to_owned()),
    })
    .on_conflict(preserve_name())
    .exec_without_returning(tx)
    .await?;
    let reserved = name::Entity::find_by_id(username)
        .lock(LockType::Update)
        .one(tx)
        .await?;
    if reserved.is_some_and(|row| row.account_id == id) {
        Ok(())
    } else {
        Err(Error::conflict("This username is already in use"))
    }
}

/// Resolves current or historical names for public URLs and Git credentials.
pub(crate) async fn resolve(
    db: &DatabaseConnection,
    username: &str,
) -> Result<Option<account::Model>> {
    let owner = name::Entity::find()
        .select_only()
        .column(name::Column::AccountId)
        .filter(name::Column::Username.eq(username.to_ascii_lowercase()))
        .into_query();
    Ok(account::Entity::find()
        .filter(account::Column::Id.in_subquery(owner))
        .one(db)
        .await?)
}

pub(super) async fn remove_for_account(tx: &DatabaseTransaction, id: &str) -> Result<()> {
    name::Entity::delete_many()
        .filter(name::Column::AccountId.eq(id))
        .exec(tx)
        .await?;
    Ok(())
}
