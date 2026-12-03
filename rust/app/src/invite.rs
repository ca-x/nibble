use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use hmac::{Hmac, Mac};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, DatabaseTransaction, EntityTrait,
    QueryFilter, QueryOrder, Set, sea_query::Expr,
};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

use crate::{
    App, auth,
    error::{Error, Result},
};

pub(crate) mod invitation {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "invitations")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub max_uses: i64,
        pub uses: i64,
        pub expires_at: i64,
        pub created_at: i64,
        pub revoked_at: Option<i64>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/admin/invitations", get(list).post(create))
        .route("/api/admin/invitations/{id}", delete(revoke))
}

#[derive(Deserialize)]
struct Input {
    max_uses: Option<i64>,
    expires_at: Option<i64>,
}

#[derive(Serialize)]
struct Summary {
    id: String,
    code: Option<String>,
    max_uses: i64,
    uses: i64,
    expires_at: i64,
    revoked: bool,
}

fn mac(app: &App, id: &str) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(&app.config.key).expect("HMAC accepts a 32-byte key");
    mac.update(b"nibble invitation v1\0");
    mac.update(id.as_bytes());
    mac
}

fn summary(app: &App, row: invitation::Model) -> Summary {
    let revoked = row.revoked_at.is_some();
    let available = !revoked
        && row.expires_at > Utc::now().timestamp()
        && (row.max_uses == 0 || row.uses < row.max_uses);
    let code = available.then(|| {
        let value = URL_SAFE_NO_PAD.encode(mac(app, &row.id).finalize().into_bytes());
        format!("{}.{value}", row.id)
    });
    Summary {
        id: row.id,
        code,
        max_uses: row.max_uses,
        uses: row.uses,
        expires_at: row.expires_at,
        revoked,
    }
}

async fn administrator(app: &App, headers: &HeaderMap) -> Result<()> {
    let user = auth::require(app, headers).await?;
    user.session_only()?;
    if !user.admin {
        return Err(Error::forbidden());
    }
    Ok(())
}

fn no_store<T: Serialize>(status: StatusCode, value: T) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()
}

async fn list(State(app): State<App>, headers: HeaderMap) -> Result<Response> {
    administrator(&app, &headers).await?;
    let rows = invitation::Entity::find()
        .order_by_desc(invitation::Column::CreatedAt)
        .order_by_asc(invitation::Column::Id)
        .all(&app.db)
        .await?;
    Ok(no_store(
        StatusCode::OK,
        rows.into_iter()
            .map(|row| summary(&app, row))
            .collect::<Vec<_>>(),
    ))
}

async fn create(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Input>,
) -> Result<Response> {
    administrator(&app, &headers).await?;
    let now = Utc::now().timestamp();
    let expires_at = input.expires_at.unwrap_or(now + 7 * 24 * 60 * 60);
    let max_uses = input.max_uses.unwrap_or(10);
    if expires_at <= now
        || chrono::DateTime::from_timestamp(expires_at, 0).is_none()
        || max_uses < 0
    {
        return Err(Error::bad(
            "Choose a future expiration and a non-negative usage limit",
        ));
    }
    let row = invitation::ActiveModel {
        id: Set(Uuid::new_v4().to_string()),
        max_uses: Set(max_uses),
        uses: Set(0),
        expires_at: Set(expires_at),
        created_at: Set(now),
        revoked_at: Set(None),
    }
    .insert(&app.db)
    .await?;
    Ok(no_store(StatusCode::CREATED, summary(&app, row)))
}

async fn revoke(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    administrator(&app, &headers).await?;
    invitation::Entity::update_many()
        .col_expr(
            invitation::Column::RevokedAt,
            Expr::value(Utc::now().timestamp()),
        )
        .filter(invitation::Column::Id.eq(id))
        .filter(invitation::Column::RevokedAt.is_null())
        .exec(&app.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn consume(app: &App, tx: &DatabaseTransaction, code: &str) -> Result<()> {
    let invalid = || Error::bad("This invitation is unavailable or expired");
    let code = VerifiedCode::verify(app, code).ok_or_else(invalid)?;
    if !code.redeem(tx).await? {
        return Err(invalid());
    }
    Ok(())
}

/// Claims to an invitation whose code was authenticated against the instance key.
pub(crate) struct VerifiedCode(String);

impl VerifiedCode {
    pub(crate) fn verify(app: &App, code: &str) -> Option<Self> {
        let (id, proof) = code
            .split_once('.')
            .filter(|(id, proof)| id.len() == 36 && proof.len() == 43)?;
        let bytes = URL_SAFE_NO_PAD.decode(proof).ok()?;
        mac(app, id).verify_slice(&bytes).ok()?;
        Some(Self(id.to_owned()))
    }

    pub(crate) async fn available(&self, db: &impl ConnectionTrait) -> Result<bool> {
        Ok(invitation::Entity::find()
            .filter(self.usable())
            .one(db)
            .await?
            .is_some())
    }

    /// Claims a use in the caller's transaction. A concurrent redemption may win first.
    pub(crate) async fn redeem(&self, tx: &DatabaseTransaction) -> Result<bool> {
        let changed = invitation::Entity::update_many()
            .col_expr(
                invitation::Column::Uses,
                Expr::col(invitation::Column::Uses).add(1),
            )
            .filter(self.usable())
            .exec(tx)
            .await?;
        Ok(changed.rows_affected == 1)
    }

    fn usable(&self) -> Condition {
        Condition::all()
            .add(invitation::Column::Id.eq(self.0.as_str()))
            .add(invitation::Column::RevokedAt.is_null())
            .add(invitation::Column::ExpiresAt.gt(Utc::now().timestamp()))
            .add(invitation::Column::Uses.lt(i64::MAX))
            .add(Condition::any().add(invitation::Column::MaxUses.eq(0)).add(
                Expr::col(invitation::Column::Uses).lt(Expr::col(invitation::Column::MaxUses)),
            ))
    }
}
