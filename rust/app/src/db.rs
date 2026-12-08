use anyhow::Result;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseConnection, EntityTrait,
    QueryFilter, QueryOrder, QuerySelect, Schema, Set,
    sea_query::{ColumnDef, Table},
};

use crate::config::Config;

mod schema_version {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "nibble_schema_versions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub version: i32,
        pub applied_at: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod account {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "accounts")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) id: String,
        #[sea_orm(unique)]
        pub(crate) username: String,
        pub(crate) display_name: String,
        pub(crate) email: String,
        pub(crate) password_hash: String,
        pub(crate) admin: bool,
        pub(crate) created_at: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod oauth_identity {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "oauth_identities")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) id: String,
        #[sea_orm(indexed)]
        pub(crate) account_id: String,
        #[sea_orm(column_type = "Text")]
        pub(crate) issuer: String,
        pub(crate) subject: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod session {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "sessions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) digest: String,
        #[sea_orm(indexed)]
        pub(crate) account_id: String,
        pub(crate) expires_at: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod access_token {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "access_tokens")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) id: String,
        #[sea_orm(unique)]
        pub(crate) digest: String,
        #[sea_orm(indexed)]
        pub(crate) account_id: String,
        pub(crate) name: String,
        pub(crate) scope: String,
        pub(crate) created_at: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod ssh_key {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "ssh_keys")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) id: String,
        #[sea_orm(indexed)]
        pub(crate) account_id: String,
        pub(crate) name: String,
        #[sea_orm(column_type = "Text")]
        pub(crate) key: String,
        #[sea_orm(unique)]
        pub(crate) fingerprint: String,
        pub(crate) created_at: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod gist {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "gists")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) id: String,
        #[sea_orm(indexed)]
        pub(crate) owner_id: String,
        #[sea_orm(indexed)]
        pub(crate) visibility: String,
        pub(crate) title: String,
        #[sea_orm(column_type = "Text")]
        pub(crate) description: String,
        pub(crate) topics: Json,
        pub(crate) archived: bool,
        #[sea_orm(default_value = true)]
        pub(crate) history_enabled: bool,
        pub(crate) fork_of: Option<String>,
        pub(crate) revision: Option<String>,
        pub(crate) file_count: i32,
        pub(crate) preview_filename: String,
        #[sea_orm(column_type = "Text")]
        pub(crate) preview: String,
        #[sea_orm(column_type = "Text")]
        pub(crate) search_text: String,
        pub(crate) created_at: String,
        #[sea_orm(indexed)]
        pub(crate) updated_at: String,
        pub(crate) expires_at: Option<String>,
        pub(crate) deleted_at: Option<String>,
        pub(crate) pending: Option<Json>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod star {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "stars")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) gist_id: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) account_id: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod comment {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "comments")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) id: String,
        #[sea_orm(indexed)]
        pub(crate) gist_id: String,
        pub(crate) account_id: String,
        #[sea_orm(column_type = "Text")]
        pub(crate) body: String,
        pub(crate) created_at: String,
        pub(crate) updated_at: Option<String>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod github_account {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "github_connections")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) account_id: String,
        pub(crate) github_user_id: String,
        pub(crate) username: String,
        pub(crate) credential: String,
        pub(crate) auto_pull: bool,
        pub(crate) auto_push: bool,
        pub(crate) interval_minutes: i32,
        pub(crate) last_sync: Option<String>,
        pub(crate) error: Option<String>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod github_link {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "github_gist_links")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) account_id: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) github_user_id: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) github_id: String,
        #[sea_orm(unique)]
        pub(crate) gist_id: String,
        pub(crate) local_digest: String,
        pub(crate) remote_digest: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod github_push {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "github_pushes")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) gist_id: String,
        pub(crate) account_id: String,
        pub(crate) github_user_id: String,
        pub(crate) local_digest: String,
        pub(crate) created_at: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod setting {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "instance_settings")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub(crate) key: String,
        pub(crate) value: bool,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) async fn connect(config: &Config) -> Result<DatabaseConnection> {
    let sqlite = config.database_url.starts_with("sqlite:");
    let mut opts = ConnectOptions::new(config.database_url.clone());
    opts.max_connections(if sqlite { 1 } else { 8 })
        .sqlx_logging(false);
    let db = Database::connect(opts).await?;
    if sqlite {
        for command in [
            format!("PRAGMA journal_mode = {}", config.sqlite_journal),
            "PRAGMA busy_timeout = 5000".into(),
            "PRAGMA synchronous = FULL".into(),
        ] {
            db.execute_unprepared(&command).await?;
        }
    }
    migrate(&db).await?;
    Ok(db)
}

pub(crate) async fn create_table<E: EntityTrait>(db: &DatabaseConnection, entity: E) -> Result<()> {
    let backend = db.get_database_backend();
    let schema = Schema::new(backend);
    let table = schema
        .create_table_from_entity(entity)
        .if_not_exists()
        .to_owned();
    db.execute(backend.build(&table)).await?;
    for mut index in schema.create_index_from_entity(entity) {
        if matches!(backend, sea_orm::DbBackend::MySql) {
            match db.execute(backend.build(&index)).await {
                Err(error) if error.to_string().contains("Duplicate key name") => {}
                result => {
                    result?;
                }
            }
        } else {
            db.execute(backend.build(index.if_not_exists())).await?;
        }
    }
    Ok(())
}

pub(crate) async fn migrate(db: &DatabaseConnection) -> Result<()> {
    const VERSION: i32 = 12;
    create_table(db, schema_version::Entity).await?;
    let installed = schema_version::Entity::find()
        .order_by_desc(schema_version::Column::Version)
        .one(db)
        .await?
        .map_or(0, |row| row.version);
    anyhow::ensure!(
        installed <= VERSION,
        "database schema {installed} is newer than Nibble supports ({VERSION})"
    );
    if installed == VERSION {
        return Ok(());
    }
    if installed < 1 {
        create_table(db, account::Entity).await?;
        create_table(db, oauth_identity::Entity).await?;
        create_table(db, session::Entity).await?;
        create_table(db, access_token::Entity).await?;
        create_table(db, ssh_key::Entity).await?;
        create_table(db, gist::Entity).await?;
        create_table(db, star::Entity).await?;
        create_table(db, comment::Entity).await?;
        create_table(db, github_account::Entity).await?;
        create_table(db, github_link::Entity).await?;
        create_table(db, github_push::Entity).await?;
        create_table(db, setting::Entity).await?;
    }
    if installed < 2 {
        crate::totp::migrate(db).await?;
    }
    if installed < 3 {
        create_table(db, crate::invite::invitation::Entity).await?;
    }
    if installed < 4 {
        crate::transport::migrate(db).await?;
    }
    if installed < 5 {
        crate::auth::passkey::migrate(db).await?;
    }
    if installed < 6 {
        migrate_comment_edits(db).await?;
    }
    if installed < 7 {
        crate::auth::names::migrate(db).await?;
    }
    if installed < 8 {
        crate::github::migrate(db).await?;
    }
    if installed < 9 {
        crate::branding::migrate(db).await?;
        crate::gitlab::migrate(db).await?;
        crate::shares::migrate(db).await?;
    }
    if installed < 10 {
        migrate_gist_history(db).await?;
    }
    if installed < 11 {
        crate::ai_settings::migrate(db).await?;
        crate::search_settings::migrate(db).await?;
    }
    if installed < 12 {
        crate::ai_settings::migrate_model(db).await?;
        crate::mcp_settings::migrate(db).await?;
    }
    schema_version::Entity::insert(schema_version::ActiveModel {
        version: Set(VERSION),
        applied_at: Set(now()),
    })
    .on_conflict(
        sea_orm::sea_query::OnConflict::column(schema_version::Column::Version)
            .update_column(schema_version::Column::Version)
            .to_owned(),
    )
    .exec(db)
    .await?;
    Ok(())
}

async fn migrate_comment_edits(db: &DatabaseConnection) -> Result<()> {
    async fn check(db: &DatabaseConnection) -> Result<(), sea_orm::DbErr> {
        comment::Entity::find()
            .select_only()
            .column(comment::Column::UpdatedAt)
            .filter(comment::Column::Id.is_null())
            .into_tuple::<Option<String>>()
            .one(db)
            .await?;
        Ok(())
    }
    if check(db).await.is_ok() {
        return Ok(());
    }
    let mut alter = Table::alter();
    alter
        .table(comment::Entity)
        .add_column(ColumnDef::new(comment::Column::UpdatedAt).string().null());
    if let Err(error) = db.execute(db.get_database_backend().build(&alter)).await {
        // Another process may have installed the column after the first check.
        check(db).await.map_err(|_| error)?;
    }
    Ok(())
}

async fn migrate_gist_history(db: &DatabaseConnection) -> Result<()> {
    async fn check(db: &DatabaseConnection) -> Result<(), sea_orm::DbErr> {
        gist::Entity::find()
            .select_only()
            .column(gist::Column::HistoryEnabled)
            .filter(gist::Column::Id.is_null())
            .into_tuple::<bool>()
            .one(db)
            .await?;
        Ok(())
    }
    if check(db).await.is_ok() {
        return Ok(());
    }
    let mut alter = Table::alter();
    alter.table(gist::Entity).add_column(
        ColumnDef::new(gist::Column::HistoryEnabled)
            .boolean()
            .not_null()
            .default(true),
    );
    if let Err(error) = db.execute(db.get_database_backend().build(&alter)).await {
        check(db).await.map_err(|_| error)?;
    }
    Ok(())
}

pub(crate) fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Allocates a monotonic row version, including when two writes share a clock tick.
pub(crate) fn next_version(previous: &str) -> String {
    let now = Utc::now();
    let next = DateTime::parse_from_rfc3339(previous)
        .ok()
        .map(|value| value.with_timezone(&Utc) + Duration::milliseconds(1))
        .map_or(now, |minimum| now.max(minimum));
    next.to_rfc3339_opts(SecondsFormat::Millis, true)
}
