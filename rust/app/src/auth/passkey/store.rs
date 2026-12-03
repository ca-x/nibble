use std::collections::BTreeMap;

use chrono::Utc;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, EntityTrait,
    PaginatorTrait, QueryFilter, QueryOrder, Schema, Set, TransactionTrait, sea_query::Expr,
};
use serde::{Deserialize, Serialize};
use webauthn_rs::prelude::{
    DiscoverableAuthentication, PasskeyAuthentication, PasskeyRegistration,
};

use crate::{
    App, auth,
    error::{Error, Result},
};

const MAX_PENDING: u64 = 10_000;
pub(super) const AGE: i64 = 300;

pub(super) mod credential {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "webauthn_credentials")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        #[sea_orm(indexed)]
        pub account_id: String,
        pub name: String,
        pub data: Json,
        pub generation: String,
        pub revision: i64,
        pub created_at: String,
        pub last_used_at: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

mod pending {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "webauthn_challenges")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub digest: String,
        #[sea_orm(indexed)]
        pub account_id: Option<String>,
        #[sea_orm(indexed)]
        pub expires_at: i64,
        pub state: Json,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// Creates both tables before the schema version is advanced.
pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    let backend = db.get_database_backend();
    let schema = Schema::new(backend);
    for mut table in [
        schema.create_table_from_entity(credential::Entity),
        schema.create_table_from_entity(pending::Entity),
    ] {
        db.execute(backend.build(table.if_not_exists())).await?;
    }
    for mut index in schema
        .create_index_from_entity(credential::Entity)
        .into_iter()
        .chain(schema.create_index_from_entity(pending::Entity))
    {
        if backend == DbBackend::MySql {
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

#[derive(Debug, Deserialize, Serialize)]
pub(super) enum Ceremony {
    Registration(PasskeyRegistration),
    Discoverable(DiscoverableAuthentication),
    FirstFactor,
    SecondFactor {
        proof: FirstFactor,
        assertion: PasskeyAuthentication,
        versions: BTreeMap<String, Version>,
    },
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Version {
    generation: String,
    revision: i64,
}

impl Version {
    pub fn of(row: &credential::Model) -> Self {
        Self {
            generation: row.generation.clone(),
            revision: row.revision,
        }
    }

    pub fn matches(&self, row: &credential::Model) -> bool {
        self.generation == row.generation && self.revision == row.revision
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) enum FirstFactor {
    Totp(String),
    Passkey(String),
}

#[derive(Debug)]
pub(super) struct Challenge {
    pub account_id: Option<String>,
    pub ceremony: Ceremony,
}

pub(super) async fn issue(
    app: &App,
    account_id: Option<&str>,
    replacing: Option<&str>,
    ceremony: Ceremony,
) -> Result<String> {
    let token = auth::random_secret();
    let state = serde_json::to_value(ceremony)?;
    let now = Utc::now().timestamp();
    let tx = app.db.begin().await?;
    pending::Entity::delete_many()
        .filter(pending::Column::ExpiresAt.lte(now))
        .exec(&tx)
        .await?;
    if let Some(digest) = replacing {
        pending::Entity::delete_by_id(digest).exec(&tx).await?;
    }
    if pending::Entity::find().count(&tx).await? >= MAX_PENDING {
        return Err(Error::bad("Too many passkey requests. Try again shortly."));
    }
    pending::Entity::insert(pending::ActiveModel {
        digest: Set(auth::digest(&token)),
        account_id: Set(account_id.map(str::to_owned)),
        expires_at: Set(now + AGE),
        state: Set(state),
    })
    .exec(&tx)
    .await?;
    tx.commit().await?;
    Ok(token)
}

pub(super) async fn load(app: &App, digest: &str) -> Result<Option<Challenge>> {
    let row = pending::Entity::find_by_id(digest)
        .filter(pending::Column::ExpiresAt.gt(Utc::now().timestamp()))
        .one(&app.db)
        .await?;
    row.map(|row| {
        Ok(Challenge {
            account_id: row.account_id,
            ceremony: serde_json::from_value(row.state)?,
        })
    })
    .transpose()
}

pub(super) async fn consume(tx: &DatabaseTransaction, digest: &str) -> Result<()> {
    let deleted = pending::Entity::delete_many()
        .filter(pending::Column::Digest.eq(digest))
        .filter(pending::Column::ExpiresAt.gt(Utc::now().timestamp()))
        .exec(tx)
        .await?;
    if deleted.rows_affected != 1 {
        return Err(Error::unauthenticated());
    }
    Ok(())
}

pub(super) fn credentials(account_id: &str) -> sea_orm::Select<credential::Entity> {
    credential::Entity::find()
        .filter(credential::Column::AccountId.eq(account_id))
        .order_by_asc(credential::Column::CreatedAt)
}

pub(super) async fn record_use(
    tx: &DatabaseTransaction,
    row: &credential::Model,
    data: serde_json::Value,
) -> Result<()> {
    let result = credential::Entity::update_many()
        .col_expr(credential::Column::Data, Expr::value(data))
        .col_expr(
            credential::Column::Revision,
            Expr::col(credential::Column::Revision).add(1),
        )
        .col_expr(
            credential::Column::LastUsedAt,
            Expr::value(crate::db::now()),
        )
        .filter(credential::Column::Id.eq(&row.id))
        .filter(credential::Column::AccountId.eq(&row.account_id))
        .filter(credential::Column::Generation.eq(&row.generation))
        .filter(credential::Column::Revision.eq(row.revision))
        .exec(tx)
        .await?;
    if result.rows_affected != 1 {
        return Err(Error::conflict(
            "This passkey changed. Start sign-in again.",
        ));
    }
    Ok(())
}

pub(crate) async fn remove_for_account(tx: &DatabaseTransaction, account_id: &str) -> Result<()> {
    pending::Entity::delete_many()
        .filter(pending::Column::AccountId.eq(account_id))
        .exec(tx)
        .await?;
    credential::Entity::delete_many()
        .filter(credential::Column::AccountId.eq(account_id))
        .exec(tx)
        .await?;
    Ok(())
}
