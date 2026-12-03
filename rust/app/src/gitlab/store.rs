use sea_orm::DatabaseConnection;

pub(super) mod settings {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "gitlab_settings")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i32,
        pub installed: bool,
        pub enabled: bool,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(super) mod account {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "gitlab_connections")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub account_id: String,
        pub namespace: String,
        pub remote_user_id: String,
        pub username: String,
        pub credential: String,
        pub auto_pull: bool,
        pub auto_push: bool,
        pub interval_minutes: i32,
        pub last_sync: Option<String>,
        pub error: Option<String>,
    }

    impl std::fmt::Debug for Model {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("GitlabConnection")
                .field("account_id", &self.account_id)
                .field("namespace", &self.namespace)
                .finish_non_exhaustive()
        }
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(super) mod link {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "gitlab_snippet_links")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub owner_id: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub namespace: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub remote_id: String,
        #[sea_orm(unique)]
        pub gist_id: String,
        pub local_digest: String,
        pub remote_digest: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(super) mod intent {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "gitlab_push_intents")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub gist_id: String,
        pub owner_id: String,
        pub namespace: String,
        pub local_digest: String,
        pub remote_id: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    crate::db::create_table(db, settings::Entity).await?;
    crate::db::create_table(db, account::Entity).await?;
    crate::db::create_table(db, link::Entity).await?;
    crate::db::create_table(db, intent::Entity).await?;
    Ok(())
}
