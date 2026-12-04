use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::get,
};

use crate::{
    App, auth,
    error::{Error, Result},
    gists,
    git::RevisionDiff,
};

pub(super) fn routes() -> Router<App> {
    Router::new().route("/api/gists/{id}/revisions/{sha}/diff", get(revision_diff))
}

async fn revision_diff(
    State(app): State<App>,
    Path((id, sha)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<RevisionDiff>> {
    if !(7..=40).contains(&sha.len()) || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::bad("Invalid revision"));
    }
    let user = auth::current(&app, &headers).await?;
    let row = gists::model(&app, &id).await?;
    gists::can_read(&app, user.as_ref(), &row).await?;
    if !row.history_enabled {
        return Err(Error::missing());
    }
    let published_head = row.revision.ok_or_else(Error::missing)?;
    let diff = gists::git_call(&app, move |git| {
        git.revision_diff(&id, &published_head, &sha)
    })
    .await?;
    diff.map(Json).ok_or_else(Error::missing)
}
