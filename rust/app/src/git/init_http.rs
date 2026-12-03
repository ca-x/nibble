use axum::{
    Router,
    body::Bytes,
    extract::{OriginalUri, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};

use crate::{
    App,
    auth::{self, User},
    error::{Error, Result},
    gists,
    git::{GitHttpOperation, GitService},
};

use super::{git_challenge, prepare_repository, reserve_repository, serve_http};

const RECEIVE_SERVICE: &str = "service=git-receive-pack";
const CACHE_POLICY: &str = "private, no-store";

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/init/info/refs", get(start))
        .route("/init/{token}/info/refs", get(advertise))
        .route("/init/{token}/git-receive-pack", post(receive))
        .route("/init/git-receive-pack", post(legacy_receive))
}

async fn start(
    State(app): State<App>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let user = writer(&app, &headers, uri.query() == Some(RECEIVE_SERVICE)).await?;
        let _guard = app.writer.lock().await;
        let row = reserve_repository(&app, &user.id, None).await?;
        prepare_repository(&app, &row).await?;
        let token =
            gists::git_call(&app, move |git| git.create_init_ticket(&user.id, &row.id)).await?;
        let target = format!("../{token}/info/refs?{RECEIVE_SERVICE}");
        Ok((
            StatusCode::FOUND,
            [
                (header::LOCATION, target),
                (header::CACHE_CONTROL, CACHE_POLICY.to_owned()),
            ],
        )
            .into_response())
    }
    .await;
    result.unwrap_or_else(respond_error)
}

async fn advertise(
    State(app): State<App>,
    Path(token): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    if uri.query() != Some(RECEIVE_SERVICE) {
        return Error::missing().into_response();
    }
    dispatch(
        &app,
        Some(token),
        GitHttpOperation::Advertise(GitService::ReceivePack),
        headers,
        Bytes::new(),
    )
    .await
}

async fn receive(
    State(app): State<App>,
    Path(token): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Error::missing().into_response();
    }
    dispatch(
        &app,
        Some(token),
        GitHttpOperation::Rpc(GitService::ReceivePack),
        headers,
        body,
    )
    .await
}

async fn legacy_receive(
    State(app): State<App>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Error::missing().into_response();
    }
    dispatch(
        &app,
        None,
        GitHttpOperation::Rpc(GitService::ReceivePack),
        headers,
        body,
    )
    .await
}

async fn writer(app: &App, headers: &HeaderMap, valid: bool) -> Result<User> {
    if !app.config.git_http || !valid {
        return Err(Error::missing());
    }
    let user = auth::git_user(app, headers)
        .await?
        .ok_or_else(Error::unauthenticated)?;
    user.allow("write")?;
    Ok(user)
}

async fn dispatch(
    app: &App,
    token: Option<String>,
    operation: GitHttpOperation,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let result = async {
        let user = writer(app, &headers, true).await?;
        let _guard = app.writer.lock().await;
        let owner = user.id.clone();
        let consume = matches!(operation, GitHttpOperation::Rpc(_));
        let Some(id) = gists::git_call(app, move |git| {
            git.init_ticket(&owner, token.as_deref(), consume)
        })
        .await?
        else {
            return Ok((
                StatusCode::NOT_FOUND,
                [(header::CACHE_CONTROL, CACHE_POLICY)],
                "Unknown or expired init token",
            )
                .into_response());
        };
        let row = gists::model(app, &id).await?;
        gists::can_write(&user, &row)?;
        if row.archived || row.revision.is_some() {
            return Err(Error::missing());
        }
        prepare_repository(app, &row).await?;
        Ok(serve_http(app, row, operation, headers, body).await)
    }
    .await;
    result.unwrap_or_else(respond_error)
}

fn respond_error(error: Error) -> Response {
    if error.is_unauthenticated() {
        git_challenge()
    } else {
        error.into_response()
    }
}
