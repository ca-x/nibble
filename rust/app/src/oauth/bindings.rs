use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{delete, get, post},
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, TransactionTrait};
use serde::Serialize;

use crate::{
    App, auth,
    db::oauth_identity,
    error::{Error, Result},
};

use super::{Identity, Intent, dispatch_authorization, duplicate_identity, insert_link};

const SETTINGS: &str = "/api/settings/auth/providers";

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route(SETTINGS, get(list))
        .route("/api/settings/auth/providers/{name}/begin", post(begin))
        .route("/api/settings/auth/providers/{name}", delete(unlink))
}

pub(crate) struct Session {
    account_id: String,
    key: String,
}

impl Session {
    pub(super) fn check_browser(&self, headers: &HeaderMap) -> Result<()> {
        if auth::browser_session_key(headers)? == self.key {
            Ok(())
        } else {
            Err(Error::forbidden())
        }
    }
}

struct Provider<'a> {
    name: &'a str,
    label: &'a str,
    issuer: &'a str,
}

fn providers(app: &App) -> impl Iterator<Item = Provider<'_>> {
    let oauth = app.config.oauth_providers.iter().map(|provider| Provider {
        name: &provider.name,
        label: &provider.label,
        issuer: provider.authorize.as_str(),
    });
    let oidc = app.config.oidc_provider.iter().map(|provider| Provider {
        name: provider.name,
        label: &provider.label,
        issuer: provider.issuer(),
    });
    oauth
        .chain(oidc)
        .filter(|_| app.config.external_url.is_some())
}

#[derive(Serialize)]
struct ProviderState<'a> {
    name: &'a str,
    label: &'a str,
    linked: bool,
}

async fn list(State(app): State<App>, headers: HeaderMap) -> Result<Response> {
    let user = auth::require(&app, &headers).await?;
    user.session_only()?;
    let rows = oauth_identity::Entity::find()
        .filter(oauth_identity::Column::AccountId.eq(user.id))
        .all(&app.db)
        .await?;
    let states = providers(&app)
        .map(|provider| ProviderState {
            name: provider.name,
            label: provider.label,
            linked: rows.iter().any(|row| row.issuer == provider.issuer),
        })
        .collect::<Vec<_>>();
    Ok(Json(states).into_response())
}

async fn begin(
    State(app): State<App>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<Response> {
    let user = auth::require(&app, &headers).await?;
    user.session_only()?;
    let key = auth::browser_session_key(&headers)?;
    auth::check_browser_session(&app.db, &user.id, &key).await?;
    dispatch_authorization(
        &app,
        &name,
        Intent::Bind(Session {
            account_id: user.id,
            key,
        }),
    )
    .await
}

pub(super) async fn complete(
    app: &App,
    session: Session,
    identity: Identity,
    clear: HeaderValue,
) -> Result<Response> {
    let tx = app.db.begin().await?;
    auth::lock_account(&tx, &session.account_id).await?;
    auth::check_browser_session(&tx, &session.account_id, &session.key).await?;
    let key = identity.key();
    let current = oauth_identity::Entity::find_by_id(&key).one(&tx).await?;
    if let Some(current) = current {
        if current.account_id != session.account_id {
            return Ok(binding_redirect(
                "/settings/security?provider=conflict",
                clear,
            ));
        }
    } else {
        let links = oauth_identity::Entity::find()
            .filter(oauth_identity::Column::AccountId.eq(&session.account_id))
            .all(&tx)
            .await?;
        if links.iter().any(|link| link.issuer == identity.issuer) {
            return Ok(binding_redirect(
                "/settings/security?provider=conflict",
                clear,
            ));
        }
        if let Err(error) = insert_link(&tx, &session.account_id, &identity).await {
            if duplicate_identity(&error) {
                return Ok(binding_redirect(
                    "/settings/security?provider=conflict",
                    clear,
                ));
            }
            return Err(error.into());
        }
    }
    tx.commit().await?;
    Ok(binding_redirect(
        "/settings/security?provider=linked",
        clear,
    ))
}

fn binding_redirect(destination: &str, clear: HeaderValue) -> Response {
    (
        [
            (header::SET_COOKIE, clear),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        Redirect::to(destination),
    )
        .into_response()
}

async fn unlink(
    State(app): State<App>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode> {
    let user = auth::require(&app, &headers).await?;
    user.session_only()?;
    let provider = providers(&app)
        .find(|provider| provider.name == name)
        .ok_or_else(Error::missing)?;
    let tx = app.db.begin().await?;
    let account = auth::lock_account(&tx, &user.id).await?;
    let links = oauth_identity::Entity::find()
        .filter(oauth_identity::Column::AccountId.eq(&user.id))
        .all(&tx)
        .await?;
    let ids = links
        .into_iter()
        .filter(|row| row.issuer == provider.issuer)
        .map(|row| row.id)
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return Err(Error::missing());
    }
    oauth_identity::Entity::delete_many()
        .filter(oauth_identity::Column::Id.is_in(ids))
        .exec(&tx)
        .await?;
    if !(auth::has_primary_login(&app, &tx, &account).await?
        || (auth::passkey::enabled(&app, &headers)
            && auth::passkey::has_keys_on(&tx, &user.id).await?))
    {
        return Err(Error::conflict(
            "Keep another sign-in method before disconnecting this provider",
        ));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
