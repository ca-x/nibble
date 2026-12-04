use chrono::{DateTime, Utc};
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait,
    FromQueryResult, JoinType, QueryFilter, QuerySelect, QueryTrait, RelationTrait, Select,
    TransactionTrait,
    sea_query::{Expr, SelectStatement},
};

use crate::{
    db::{self, gist},
    error::{Error, Result},
};

use super::is_share_id;

pub(super) mod share {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "gist_web_shares")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        #[sea_orm(indexed)]
        pub owner_id: String,
        #[sea_orm(indexed)]
        pub gist_id: String,
        pub title: String,
        pub revision: String,
        #[sea_orm(column_type = "Text")]
        pub description: String,
        pub token_digest: String,
        pub token_seal: String,
        pub password_hash: Option<String>,
        pub created_at: String,
        pub expires_at: Option<i64>,
        pub version: String,
        pub attempt_count: i32,
        pub attempt_window_end: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::db::gist::Entity",
            from = "Column::GistId",
            to = "crate::db::gist::Column::Id",
            on_delete = "Cascade"
        )]
        Gist,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    db::create_table(db, share::Entity).await?;

    // Apply invalidation with the source update, including writers outside the web process.
    match db.get_database_backend() {
        DbBackend::Sqlite => {
            db.execute_unprepared(
                "CREATE TRIGGER IF NOT EXISTS nibble_drop_gist_web_shares
                 AFTER UPDATE OF owner_id, visibility, archived, deleted_at, expires_at ON gists
                 FOR EACH ROW WHEN OLD.owner_id IS NOT NEW.owner_id
                     OR OLD.visibility IS NOT NEW.visibility OR OLD.archived IS NOT NEW.archived
                     OR OLD.deleted_at IS NOT NEW.deleted_at OR OLD.expires_at IS NOT NEW.expires_at
                 BEGIN
                     DELETE FROM gist_web_shares WHERE gist_id = OLD.id;
                 END",
            )
            .await?;
        }
        DbBackend::Postgres => {
            db.execute_unprepared(
                "CREATE OR REPLACE FUNCTION nibble_drop_gist_web_shares() RETURNS trigger
                 LANGUAGE plpgsql AS $$ BEGIN
                     DELETE FROM gist_web_shares WHERE gist_id = OLD.id;
                     RETURN NEW;
                 END $$",
            )
            .await?;
            db.execute_unprepared(
                "DO $$ BEGIN
                     CREATE TRIGGER nibble_drop_gist_web_shares
                     AFTER UPDATE OF owner_id, visibility, archived, deleted_at, expires_at ON gists
                     FOR EACH ROW WHEN (OLD.owner_id IS DISTINCT FROM NEW.owner_id
                         OR OLD.visibility IS DISTINCT FROM NEW.visibility
                         OR OLD.archived IS DISTINCT FROM NEW.archived
                         OR OLD.deleted_at IS DISTINCT FROM NEW.deleted_at
                         OR OLD.expires_at IS DISTINCT FROM NEW.expires_at)
                     EXECUTE FUNCTION nibble_drop_gist_web_shares();
                 EXCEPTION WHEN duplicate_object THEN NULL;
                 END $$",
            )
            .await?;
        }
        DbBackend::MySql => {
            let result = db.execute_unprepared(
                "CREATE TRIGGER nibble_drop_gist_web_shares AFTER UPDATE ON gists FOR EACH ROW
                 DELETE FROM gist_web_shares WHERE gist_id = OLD.id AND (
                     NOT (OLD.owner_id <=> NEW.owner_id) OR NOT (OLD.visibility <=> NEW.visibility)
                     OR NOT (OLD.archived <=> NEW.archived) OR NOT (OLD.deleted_at <=> NEW.deleted_at)
                     OR NOT (OLD.expires_at <=> NEW.expires_at))",
            ).await;
            match result {
                Err(error) if error.to_string().contains("Trigger already exists") => {}
                result => {
                    result?;
                }
            }
        }
    }
    Ok(())
}

pub(crate) async fn erase_account(db: &impl ConnectionTrait, owner_id: &str) -> Result<()> {
    share::Entity::delete_many()
        .filter(share::Column::OwnerId.eq(owner_id))
        .exec(db)
        .await?;
    Ok(())
}

pub(super) fn eligible_source() -> Condition {
    crate::gists::query_visible()
        .add(gist::Column::Visibility.eq("private"))
        .add(gist::Column::Archived.eq(false))
}

pub(super) fn eligible_source_ids(owner: &str) -> SelectStatement {
    gist::Entity::find()
        .select_only()
        .column(gist::Column::Id)
        .filter(gist::Column::OwnerId.eq(owner))
        .filter(eligible_source())
        .into_query()
}

pub(super) async fn create(
    db: &DatabaseConnection,
    source_version: &str,
    draft: share::ActiveModel,
) -> Result<()> {
    let id = draft.gist_id.as_ref();
    let owner = draft.owner_id.as_ref();
    let revision = draft.revision.as_ref();
    let tx = db.begin().await?;
    // Acquire the source-row write lock before reading. SQLite ignores FOR UPDATE.
    gist::Entity::update_many()
        .col_expr(gist::Column::Id, Expr::col(gist::Column::Id).into())
        .filter(gist::Column::Id.eq(id))
        .filter(gist::Column::OwnerId.eq(owner))
        .exec(&tx)
        .await?;
    let Some(source_expires_at) = gist::Entity::find_by_id(id)
        .filter(gist::Column::OwnerId.eq(owner))
        .filter(gist::Column::UpdatedAt.eq(source_version))
        .filter(gist::Column::Revision.eq(revision))
        .filter(eligible_source())
        .select_only()
        .column(gist::Column::ExpiresAt)
        .into_tuple::<Option<String>>()
        .one(&tx)
        .await?
    else {
        return Err(Error::conflict(
            "The private snippet changed. Reload before sharing.",
        ));
    };
    check_deadlines(*draft.expires_at.as_ref(), source_expires_at.as_deref())?;
    share::Entity::insert(draft)
        .exec_without_returning(&tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

fn joined(query: Select<share::Entity>) -> Select<share::Entity> {
    query
        .join(JoinType::InnerJoin, share::Relation::Gist.def())
        .filter(
            Expr::col((gist::Entity, gist::Column::OwnerId))
                .equals((share::Entity, share::Column::OwnerId)),
        )
}

pub(super) fn available(id: &str) -> Select<share::Entity> {
    joined(share::Entity::find_by_id(id))
        .filter(eligible_source())
        .filter(
            Condition::any()
                .add(gist::Column::HistoryEnabled.eq(true))
                .add(
                    Expr::col((gist::Entity, gist::Column::Revision))
                        .equals((share::Entity, share::Column::Revision)),
                ),
        )
        .filter(
            Condition::any()
                .add(share::Column::ExpiresAt.is_null())
                .add(share::Column::ExpiresAt.gt(Utc::now().timestamp())),
        )
}

pub(super) fn check_deadlines(
    expires: Option<i64>,
    source_expires: Option<&str>,
) -> Result<Option<i64>> {
    let now = Utc::now();
    let source = source_expires
        .map(DateTime::parse_from_rfc3339)
        .transpose()?;
    if expires.is_some_and(|deadline| deadline <= now.timestamp())
        || source.is_some_and(|deadline| deadline <= now)
    {
        return Err(Error::missing());
    }
    Ok(expires
        .into_iter()
        .chain(source.map(|deadline| deadline.timestamp()))
        .min())
}

#[derive(FromQueryResult)]
pub(super) struct ShareRow {
    pub(super) id: String,
    pub(super) gist_id: String,
    pub(super) title: String,
    pub(super) revision: String,
    pub(super) created_at: String,
    pub(super) expires_at: Option<i64>,
    pub(super) password_protected: bool,
    pub(super) version: String,
    pub(super) source_expires_at: Option<String>,
}

pub(super) fn summaries(owner_id: &str) -> Select<share::Entity> {
    joined(share::Entity::find())
        .filter(share::Column::OwnerId.eq(owner_id))
        .select_only()
        .column(share::Column::Id)
        .column(share::Column::GistId)
        .column(share::Column::Title)
        .column(share::Column::Revision)
        .column(share::Column::CreatedAt)
        .column(share::Column::ExpiresAt)
        .column(share::Column::Version)
        .column_as(
            share::Column::PasswordHash.is_not_null(),
            "password_protected",
        )
        .column_as(gist::Column::ExpiresAt, "source_expires_at")
}

pub(super) async fn owner_share(
    db: &DatabaseConnection,
    owner: &str,
    id: &str,
) -> Result<ShareRow> {
    if !is_share_id(id) {
        return Err(Error::missing());
    }
    summaries(owner)
        .filter(share::Column::Id.eq(id))
        .filter(eligible_source())
        .into_model::<ShareRow>()
        .one(db)
        .await?
        .ok_or_else(Error::missing)
}
