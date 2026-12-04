use axum::{
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::{
    App,
    auth::{self, User},
    db::{comment, gist},
    error::{Error, Result},
    gists,
};

pub(super) async fn show(
    State(app): State<App>,
    Path((owner, repo)): Path<(String, String)>,
    request: Request,
) -> Response {
    if crate::shares::is_document_path(request.uri().path()) {
        return crate::frontend(request).await;
    }
    if reserved_owner(&owner) {
        return gists::named_http(State(app), Path((owner, repo)), request).await;
    }
    if let Some(repo) = repo.strip_suffix(".json") {
        return crate::compat_api::gist_json(State(app), Path((owner, repo.to_owned())), request)
            .await;
    }
    let Some(repo) = repo.strip_suffix(".js") else {
        return gists::named_http(State(app), Path((owner, repo)), request).await;
    };

    let response = async {
        let row = visible_alias(&app, &owner, repo, None).await?;
        let path = serde_json::to_string(&format!("/embed/{}", row.id))?;
        let script = format!(
            r#"(() => {{
  const script = document.currentScript;
  if (!script) return;
  const embed = new URL({path}, script.src);
  embed.search = new URL(script.src).search;
  const frame = document.createElement('iframe');
  frame.src = embed.href;
  frame.title = 'Nibble snippet';
  frame.width = '100%';
  frame.height = '400';
  frame.loading = 'lazy';
  if (!document.head.contains(script)) {{
    script.after(frame);
  }} else if (document.body) {{
    document.body.append(frame);
  }} else {{
    document.addEventListener('DOMContentLoaded', () => document.body.append(frame), {{ once: true }});
  }}
}})();
"#
        );
        Ok::<_, Error>((
            [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
            script,
        ))
    }
    .await;
    (
        [(header::CACHE_CONTROL, "private, no-store")],
        response.map_or_else(IntoResponse::into_response, IntoResponse::into_response),
    )
        .into_response()
}

pub(super) async fn revisions(
    State(app): State<App>,
    Path((owner, repo)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let user = auth::current(&app, &headers).await?;
    let row = visible_alias(&app, &owner, &repo, user.as_ref()).await?;
    if !row.history_enabled {
        return Err(Error::missing());
    }
    Ok(redirect(format!("/gists/{}?tab=history", row.id)))
}

pub(super) async fn snapshot(
    State(app): State<App>,
    Path((owner, repo, sha)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let user = auth::current(&app, &headers).await?;
    let row = visible_alias(&app, &owner, &repo, user.as_ref()).await?;
    let base = format!("/gists/{}", row.id);
    if sha == "HEAD" {
        Ok(redirect(base))
    } else if (7..=40).contains(&sha.len()) && sha.bytes().all(|value| value.is_ascii_hexdigit()) {
        gists::web_revision(&row, Some(&sha))?;
        Ok(redirect(format!("{base}?revision={sha}")))
    } else {
        Err(Error::missing())
    }
}

pub(super) async fn comment(
    State(app): State<App>,
    Path((owner, repo, comment_id)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    if !app.config.comments_enabled {
        return Err(Error::missing());
    }
    let user = auth::current(&app, &headers).await?;
    let row = visible_alias(&app, &owner, &repo, user.as_ref()).await?;
    let comment = comment::Entity::find_by_id(comment_id)
        .filter(comment::Column::GistId.eq(&row.id))
        .one(&app.db)
        .await?
        .ok_or_else(Error::missing)?;
    let anchor: String = url::form_urlencoded::byte_serialize(comment.id.as_bytes()).collect();
    Ok(redirect(format!(
        "/gists/{}?tab=discussion#comment-{anchor}",
        row.id
    )))
}

async fn visible_alias(
    app: &App,
    owner: &str,
    repo: &str,
    user: Option<&User>,
) -> Result<gist::Model> {
    if reserved_owner(owner) {
        return Err(Error::missing());
    }
    let owner = auth::names::resolve(&app.db, owner)
        .await?
        .ok_or_else(Error::missing)?;
    let row = super::resolve_repository(app, &owner.id, repo)
        .await?
        .ok_or_else(Error::missing)?;
    let row = gists::model(app, &row.id).await?;
    gists::can_read(app, user, &row).await?;
    Ok(row)
}

fn reserved_owner(owner: &str) -> bool {
    matches!(
        owner,
        "api" | "assets" | "embed" | "git" | "gists" | "library" | "settings"
    )
}

fn redirect(target: String) -> Response {
    (
        StatusCode::TEMPORARY_REDIRECT,
        [
            (header::LOCATION, target),
            (header::CACHE_CONTROL, "private, no-store".into()),
        ],
    )
        .into_response()
}
