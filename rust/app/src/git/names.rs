//! Stable, owner-scoped names for Git URLs and their historical aliases.

use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbErr, EntityTrait,
    IntoActiveModel, QueryFilter, QuerySelect, Schema, Set,
    sea_query::{Expr, LockType, OnConflict},
};

use crate::db::gist;

mod alias {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "git_names")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub owner_id: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub git_name: String,
        pub gist_id: String,
        pub canonical: bool,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(super) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    let backend = db.get_database_backend();
    let table = Schema::new(backend)
        .create_table_from_entity(alias::Entity)
        .if_not_exists()
        .to_owned();
    db.execute(backend.build(&table)).await?;
    Ok(())
}

pub(super) async fn resolve<C: ConnectionTrait>(
    db: &C,
    owner: &str,
    name: &str,
) -> Result<Option<String>, DbErr> {
    Ok(
        alias::Entity::find_by_id((owner.to_owned(), name.to_owned()))
            .one(db)
            .await?
            .map(|alias| alias.gist_id),
    )
}

pub(super) async fn canonical<C: ConnectionTrait>(
    db: &C,
    owner: &str,
    id: &str,
) -> Result<Option<String>, DbErr> {
    Ok(alias::Entity::find()
        .filter(alias::Column::OwnerId.eq(owner))
        .filter(alias::Column::GistId.eq(id))
        .filter(alias::Column::Canonical.eq(true))
        .one(db)
        .await?
        .map(|alias| alias.git_name))
}

pub(crate) async fn canonical_names(
    db: &DatabaseConnection,
    ids: &[&str],
) -> Result<Vec<(String, String, String)>, DbErr> {
    alias::Entity::find()
        .filter(alias::Column::GistId.is_in(ids.iter().copied()))
        .filter(alias::Column::Canonical.eq(true))
        .select_only()
        .columns([
            alias::Column::GistId,
            alias::Column::OwnerId,
            alias::Column::GitName,
        ])
        .into_tuple()
        .all(db)
        .await
}

/// Claims an alias and updates the canonical marker within the caller's transaction.
/// Aliases owned by another gist and existing stable-ID URLs are reserved.
pub(super) async fn claim<C: ConnectionTrait>(
    db: &C,
    owner: &str,
    id: &str,
    name: &str,
) -> Result<bool, DbErr> {
    if gist::Entity::find_by_id(name)
        .filter(gist::Column::OwnerId.eq(owner))
        .one(db)
        .await?
        .is_some_and(|row| row.id != id)
    {
        return Ok(false);
    }
    alias::Entity::insert(alias::ActiveModel {
        owner_id: Set(owner.to_owned()),
        git_name: Set(name.to_owned()),
        gist_id: Set(id.to_owned()),
        canonical: Set(false),
    })
    .on_conflict(
        OnConflict::columns([alias::Column::OwnerId, alias::Column::GitName])
            .update_column(alias::Column::GitName)
            .to_owned(),
    )
    .exec(db)
    .await?;
    let row = alias::Entity::find_by_id((owner.to_owned(), name.to_owned()))
        .lock(LockType::Update)
        .one(db)
        .await?
        .ok_or(DbErr::RecordNotFound("Git name reservation".into()))?;
    if row.gist_id != id {
        return Ok(false);
    }
    if row.canonical {
        return Ok(true);
    }
    alias::Entity::update_many()
        .col_expr(alias::Column::Canonical, Expr::value(false))
        .filter(alias::Column::OwnerId.eq(owner))
        .filter(alias::Column::GistId.eq(id))
        .filter(alias::Column::Canonical.eq(true))
        .exec(db)
        .await?;
    let mut active = row.into_active_model();
    active.canonical = Set(true);
    active.update(db).await?;
    Ok(true)
}
