use axum::{
    extract::{OriginalUri, Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait,
};

use crate::{
    App,
    auth::User,
    db::{self, gist, star},
    gists,
};

use super::{
    Api, authenticated, base_url, check_write_scope, current, gist_location, gist_page, internal,
    list_response, load_visible, require_login, simple, visible, with_location, write_error,
};

pub(super) async fn check_like(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, Api> {
    let user = authenticated(&app, &headers).await?;
    if !like_target(&app, &user, &id).await? {
        return Ok(StatusCode::NOT_FOUND);
    }
    let liked = star::Entity::find_by_id((id, user.id))
        .one(&app.db)
        .await
        .map_err(internal)?
        .is_some();
    Ok(if liked {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    })
}

pub(super) async fn toggle_like(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, Api> {
    let user = authenticated(&app, &headers).await?;
    check_write_scope(&user)?;
    let _guard = app.writer.lock().await;
    if !like_target(&app, &user, &id).await? {
        return Ok(StatusCode::NOT_FOUND);
    }
    gists::toggle_star_locked(&app, &id, &user)
        .await
        .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn like_target(app: &App, user: &User, id: &str) -> Result<bool, Api> {
    match load_visible(app, Some(user), id).await {
        Ok(_) => Ok(true),
        Err(Api(StatusCode::NOT_FOUND, _)) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) async fn list_liked(
    State(app): State<App>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let user = authenticated(&app, &headers).await?;
    let liked = star::Entity::find()
        .select_only()
        .column(star::Column::GistId)
        .filter(star::Column::AccountId.eq(&user.id))
        .into_query();
    let rows = gist::Entity::find()
        .filter(visible())
        .filter(public_or_owned(Some(&user)))
        .filter(gist::Column::Id.in_subquery(liked))
        .all(&app.db)
        .await
        .map_err(internal)?;
    list_response(&app, &headers, &uri, rows).await
}

pub(super) async fn list_forked(
    State(app): State<App>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let user = authenticated(&app, &headers).await?;
    let rows = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::OwnerId.eq(&user.id))
        .filter(gist::Column::ForkOf.is_not_null())
        .all(&app.db)
        .await
        .map_err(internal)?;
    list_response(&app, &headers, &uri, rows).await
}

pub(super) async fn list_forks(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, Api> {
    let viewer = current(&app, &headers).await?;
    require_login(&app, &viewer).await?;
    load_visible(&app, viewer.as_ref(), &id).await?;
    let rows = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::ForkOf.eq(id))
        .filter(public_or_owned(viewer.as_ref()))
        .all(&app.db)
        .await
        .map_err(internal)?;
    gist_page(&app, &headers, &uri, rows).await
}

fn public_or_owned(viewer: Option<&User>) -> Condition {
    Condition::any()
        .add(gist::Column::Visibility.eq("public"))
        .add_option(viewer.map(|user| gist::Column::OwnerId.eq(&user.id)))
}

pub(super) async fn fork(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Api> {
    let user = authenticated(&app, &headers).await?;
    check_write_scope(&user)?;
    let _guard = app.writer.lock().await;
    let source = load_visible(&app, Some(&user), &id).await?;
    if user.is_owner(&source.owner_id) {
        return Err(Api::validation("cannot fork your own gist"));
    }
    let existing = gist::Entity::find()
        .filter(gist::Column::ForkOf.eq(&id))
        .filter(gist::Column::OwnerId.eq(&user.id))
        .filter(gist::Column::DeletedAt.is_null())
        .filter(
            Condition::any()
                .add(gist::Column::ExpiresAt.is_null())
                .add(gist::Column::ExpiresAt.gt(db::now())),
        )
        .filter(
            Condition::any()
                .add(gist::Column::Revision.is_not_null())
                .add(gist::Column::Pending.is_not_null()),
        )
        .order_by_asc(gist::Column::CreatedAt)
        .order_by_asc(gist::Column::Id)
        .one(&app.db)
        .await
        .map_err(internal)?;
    let (status, fork) = match existing {
        // A fork whose response was interrupted retains its intent and stable ID.
        Some(row) if row.revision.is_none() => {
            let resumed = gists::refresh_locked(&app, row)
                .await
                .map_err(|error| write_error(error, "failed to finish fork"))?;
            (StatusCode::OK, resumed)
        }
        Some(row) => (StatusCode::OK, row),
        None => {
            let created = gists::fork_locked(&app, &user, source)
                .await
                .map_err(|error| write_error(error, "failed to create fork"))?;
            (StatusCode::CREATED, created)
        }
    };
    let base = base_url(&app, &headers);
    with_location(
        status,
        gist_location(&base, &fork.id),
        simple(&app, &base, &fork).await?,
    )
}
