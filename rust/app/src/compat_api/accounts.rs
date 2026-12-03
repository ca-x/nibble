use axum::{
    Json, Router,
    extract::{OriginalUri, Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, QueryTrait};
use serde::Deserialize;

use crate::{
    App,
    auth::{self, User},
    db::{account, gist, star},
    gists,
};

use super::{
    Api, authenticated, current, internal, json_input, list_response, load_user, private_user,
    public_or_owned, require_login, simple_user, visible,
};

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/user", get(get_user).patch(update_user))
        .route("/user/{id}", get(get_user_by_id))
        .route("/users/{username}", get(get_user_by_username))
        .route("/users/{username}/gists", get(list_user_gists))
        .route("/users/{username}/liked", get(list_user_liked))
        .route("/users/{username}/starred", get(list_user_liked))
        .route("/users/{username}/forked", get(list_user_forked))
}

async fn get_user(State(app): State<App>, headers: HeaderMap) -> Result<Response, Api> {
    let user = current(&app, &headers)
        .await?
        .ok_or_else(Api::unauthenticated)?;
    let item = account::Entity::find_by_id(&user.id)
        .one(&app.db)
        .await
        .map_err(internal)?
        .ok_or_else(|| Api::new(StatusCode::NOT_FOUND, "User not found"))?;
    Ok(Json(private_user(&item)).into_response())
}

#[derive(Default, Deserialize)]
struct UpdateUser {
    username: Option<String>,
    email: Option<String>,
}

async fn update_user(
    State(app): State<App>,
    headers: HeaderMap,
    request: Request,
) -> Result<Response, Api> {
    let user = authenticated(&app, &headers).await?;
    user.allow("all")
        .map_err(|_| Api::forbidden("token lacks required scope/permission"))?;
    let input: UpdateUser = json_input(&app, request).await?;
    if input.username.is_none() && input.email.is_none() {
        return Err(Api::validation(
            "at least one of username or email must be set",
        ));
    }
    let email = input.email.map(|email| email.trim().to_lowercase());
    if email.as_ref().is_some_and(|email| {
        email.len() > 254
            || (!email.is_empty() && !email.contains('@'))
            || email.chars().any(char::is_control)
    }) {
        return Err(Api::validation("Enter a valid email address"));
    }
    let updated = auth::names::update_profile(&app.db, &user.id, input.username.as_deref(), email)
        .await
        .map_err(|error| match error.into_response().status() {
            StatusCode::BAD_REQUEST => Api::validation("Invalid username"),
            StatusCode::CONFLICT => Api::new(StatusCode::CONFLICT, "username already taken"),
            StatusCode::NOT_FOUND => Api::new(StatusCode::NOT_FOUND, "User not found"),
            _ => Api::internal(),
        })?;
    Ok(Json(private_user(&updated)).into_response())
}

async fn get_user_by_id(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Api> {
    let viewer = current(&app, &headers).await?;
    require_login(&app, &viewer).await?;
    let item = account::Entity::find_by_id(&id)
        .one(&app.db)
        .await
        .map_err(internal)?
        .ok_or_else(|| Api::new(StatusCode::NOT_FOUND, "User not found"))?;
    allow_profile(&app, viewer.as_ref(), &item.id).await?;
    Ok(Json(simple_user(&item)).into_response())
}

async fn get_user_by_username(
    State(app): State<App>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Result<Response, Api> {
    let viewer = current(&app, &headers).await?;
    require_login(&app, &viewer).await?;
    let target = load_profile(&app, viewer.as_ref(), &username).await?;
    Ok(Json(simple_user(&target)).into_response())
}

async fn allow_profile(app: &App, viewer: Option<&User>, id: &str) -> Result<(), Api> {
    if gists::can_show_owner(app, viewer, id)
        .await
        .map_err(internal)?
    {
        Ok(())
    } else {
        Err(Api::new(StatusCode::NOT_FOUND, "User not found"))
    }
}

async fn load_profile(
    app: &App,
    viewer: Option<&User>,
    username: &str,
) -> Result<account::Model, Api> {
    let target = load_user(app, username).await?;
    allow_profile(app, viewer, &target.id).await?;
    Ok(target)
}

/// Only the named user themselves see past public visibility, matching
/// OpenGist's `userVisibleAs` soft-scope rule.
fn view_as<'a>(viewer: Option<&User>, target: &'a account::Model) -> Option<&'a str> {
    viewer
        .is_some_and(|user| user.id == target.id)
        .then_some(target.id.as_str())
}

async fn list_user_gists(
    State(app): State<App>,
    headers: HeaderMap,
    Path(username): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let viewer = current(&app, &headers).await?;
    require_login(&app, &viewer).await?;
    let target = load_profile(&app, viewer.as_ref(), &username).await?;
    let query = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::OwnerId.eq(&target.id))
        .filter(public_or_owned(view_as(viewer.as_ref(), &target)));
    list_response(&app, &headers, &uri, query).await
}

async fn list_user_liked(
    State(app): State<App>,
    headers: HeaderMap,
    Path(username): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let viewer = current(&app, &headers).await?;
    require_login(&app, &viewer).await?;
    let target = load_profile(&app, viewer.as_ref(), &username).await?;
    let liked = star::Entity::find()
        .select_only()
        .column(star::Column::GistId)
        .filter(star::Column::AccountId.eq(&target.id))
        .into_query();
    let query = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::Id.in_subquery(liked))
        .filter(public_or_owned(view_as(viewer.as_ref(), &target)));
    list_response(&app, &headers, &uri, query).await
}

async fn list_user_forked(
    State(app): State<App>,
    headers: HeaderMap,
    Path(username): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let viewer = current(&app, &headers).await?;
    require_login(&app, &viewer).await?;
    let target = load_profile(&app, viewer.as_ref(), &username).await?;
    let query = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::OwnerId.eq(&target.id))
        .filter(gist::Column::ForkOf.is_not_null())
        .filter(public_or_owned(view_as(viewer.as_ref(), &target)));
    list_response(&app, &headers, &uri, query).await
}
