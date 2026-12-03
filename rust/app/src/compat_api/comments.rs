use axum::{
    Json,
    extract::{OriginalUri, Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::{Deserialize, Serialize};

use crate::{
    App,
    auth::User,
    db::{account, comment, gist},
    gists,
};

use super::{
    Api, SimpleUser, base_url, check_write_scope, current, gist_location, internal, json_input,
    load_visible, pagination_headers, parse_page, parse_per_page, require_login,
    require_unarchived, simple_user, with_location, write_error,
};

#[derive(Deserialize, Default)]
struct CommentInput {
    body: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Comment {
    id: String,
    url: String,
    html_url: String,
    body: String,
    user: SimpleUser,
    created_at: String,
    updated_at: String,
}

pub(super) async fn list(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let viewer = viewer(&app, &headers).await?;
    let gist = load_visible(&app, viewer.as_ref(), &id).await?;
    let page = parse_page(&uri);
    let per_page = parse_per_page(&uri);
    let offset = (page - 1).saturating_mul(per_page);
    let query = comment::Entity::find().filter(comment::Column::GistId.eq(&id));
    let total = query.clone().count(&app.db).await.map_err(internal)? as usize;
    let rows = if offset < total {
        query
            .order_by_asc(comment::Column::CreatedAt)
            .order_by_asc(comment::Column::Id)
            .offset(offset as u64)
            .limit(per_page as u64)
            .all(&app.db)
            .await
            .map_err(internal)?
    } else {
        Vec::new()
    };
    let base = base_url(&app, &headers);
    let mut response = Vec::with_capacity(rows.len());
    if !rows.is_empty() {
        let owner = account(&app, &gist.owner_id).await?;
        for row in rows {
            response.push(present(&app, &base, &owner.username, row).await?);
        }
    }
    let pagination = pagination_headers(
        &base,
        &uri,
        page,
        per_page,
        total > offset.saturating_add(per_page),
        Some(total),
    )?;
    Ok((pagination, Json(response)).into_response())
}

pub(super) async fn get(
    State(app): State<App>,
    headers: HeaderMap,
    Path((id, comment_id)): Path<(String, String)>,
) -> Result<Json<Comment>, Api> {
    let viewer = viewer(&app, &headers).await?;
    let gist = load_visible(&app, viewer.as_ref(), &id).await?;
    let row = find(&app, &id, &comment_id).await?;
    Ok(Json(present_on_gist(&app, &headers, &gist, row).await?))
}

pub(super) async fn create(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, Api> {
    let user = writer(&app, &headers).await?;
    let input = json_input::<CommentInput>(&app, request).await;
    let _guard = app.writer.lock().await;
    let gist = load_visible(&app, Some(&user), &id).await?;
    require_unarchived(&gist)?;
    let row = gists::add_comment_locked(&app, &id, &user, comment_body(input?)?)
        .await
        .map_err(|error| write_error(error, "failed to create comment"))?;
    let response = present_on_gist(&app, &headers, &gist, row).await?;
    with_location(StatusCode::CREATED, response.url.clone(), response)
}

pub(super) async fn update(
    State(app): State<App>,
    headers: HeaderMap,
    Path((id, comment_id)): Path<(String, String)>,
    request: Request,
) -> Result<Json<Comment>, Api> {
    let user = writer(&app, &headers).await?;
    let input = json_input::<CommentInput>(&app, request).await;
    let _guard = app.writer.lock().await;
    let gist = load_visible(&app, Some(&user), &id).await?;
    let row = find(&app, &id, &comment_id).await?;
    if !user.is_owner(&row.account_id) {
        return Err(Api::forbidden("You are not the author of this comment"));
    }
    require_unarchived(&gist)?;
    let saved = gists::update_comment(&app, row, comment_body(input?)?)
        .await
        .map_err(|error| write_error(error, "failed to update comment"))?;
    Ok(Json(present_on_gist(&app, &headers, &gist, saved).await?))
}

pub(super) async fn delete(
    State(app): State<App>,
    headers: HeaderMap,
    Path((id, comment_id)): Path<(String, String)>,
) -> Result<StatusCode, Api> {
    let user = writer(&app, &headers).await?;
    let _guard = app.writer.lock().await;
    let gist = load_visible(&app, Some(&user), &id).await?;
    let row = find(&app, &id, &comment_id).await?;
    if !user.is_owner(&row.account_id) && !user.is_owner(&gist.owner_id) && !user.admin {
        return Err(Api::forbidden("You are not allowed to delete this comment"));
    }
    comment::Entity::delete_by_id(row.id)
        .exec(&app.db)
        .await
        .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn viewer(app: &App, headers: &HeaderMap) -> Result<Option<User>, Api> {
    let viewer = current(app, headers).await?;
    require_login(app, &viewer).await?;
    if !app.config.comments_enabled {
        return Err(Api::forbidden("Comments are disabled"));
    }
    Ok(viewer)
}

async fn writer(app: &App, headers: &HeaderMap) -> Result<User, Api> {
    let user = viewer(app, headers)
        .await?
        .ok_or_else(Api::unauthenticated)?;
    check_write_scope(&user)?;
    Ok(user)
}

async fn find(app: &App, id: &str, comment_id: &str) -> Result<comment::Model, Api> {
    gists::find_comment(app, id, comment_id)
        .await
        .map_err(|error| {
            if error.is_client_error() {
                Api::new(StatusCode::NOT_FOUND, "Comment not found")
            } else {
                internal(error)
            }
        })
}

fn comment_body(input: CommentInput) -> Result<String, Api> {
    let body = input.body.unwrap_or_default().replace("\r\n", "\n");
    let body = body
        .trim_end_matches([' ', '\t', '\r', '\n'])
        .trim_start_matches('\n');
    if body.trim().is_empty() {
        return Err(Api::validation("Content should not be empty"));
    }
    if body.chars().count() > 3000 {
        return Err(Api::validation("Content is too long"));
    }
    Ok(body.to_owned())
}

async fn account(app: &App, id: &str) -> Result<account::Model, Api> {
    account::Entity::find_by_id(id)
        .one(&app.db)
        .await
        .map_err(internal)?
        .ok_or_else(Api::internal)
}

async fn present_on_gist(
    app: &App,
    headers: &HeaderMap,
    gist: &gist::Model,
    row: comment::Model,
) -> Result<Comment, Api> {
    let owner = account(app, &gist.owner_id).await?;
    present(app, &base_url(app, headers), &owner.username, row).await
}

async fn present(app: &App, base: &str, owner: &str, row: comment::Model) -> Result<Comment, Api> {
    let author = account(app, &row.account_id).await?;
    let id = row.id;
    let gist = row.gist_id;
    Ok(Comment {
        url: format!("{}/comments/{id}", gist_location(base, &gist)),
        html_url: format!("{base}/{owner}/{gist}/comments/{id}"),
        id,
        body: row.body,
        user: simple_user(&author),
        updated_at: row.updated_at.unwrap_or_else(|| row.created_at.clone()),
        created_at: row.created_at,
    })
}
