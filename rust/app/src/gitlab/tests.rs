use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Path, State},
    http::{HeaderMap, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use sea_orm::EntityTrait;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tower::ServiceExt;
use url::Url;

use super::{
    Gitlab,
    store::{account, intent, link},
};
use crate::{router, tests::fixture};

#[derive(Clone)]
struct Snippet {
    title: String,
    description: String,
    visibility: String,
    updated: usize,
    files: BTreeMap<String, String>,
    author: u64,
}

impl Snippet {
    fn json(&self, id: u64) -> Value {
        json!({"id": id, "author": {"id": self.author, "username":"gitlab-owner"}, "project_id":null,
            "title":self.title,"description":self.description,"visibility":self.visibility,
            "updated_at":self.updated.to_string(),"files":self.files.keys().map(|path|json!({"path":path})).collect::<Vec<_>>()})
    }
}

#[derive(Default)]
struct GitlabFixture {
    rows: BTreeMap<u64, Snippet>,
    lose_create_receipt: bool,
    fail_file_once: Option<u64>,
    creates: usize,
}

type Upstream = Arc<Mutex<GitlabFixture>>;

async fn upstream_request(State(state): State<Upstream>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    assert_eq!(
        parts.headers[header::AUTHORIZATION],
        "Bearer gitlab-fixture-token"
    );
    let mut state = state.lock().await;
    if parts.uri.path() == "/api/v4/user" {
        return Json(json!({"id": 42, "username":"gitlab-owner"})).into_response();
    }
    let body = to_bytes(body, 4 * 1024 * 1024).await.unwrap();
    let input: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    match (parts.method.as_str(), parts.uri.path()) {
        ("GET", "/api/v4/snippets") => (
            [("x-next-page", "")],
            Json(
                state
                    .rows
                    .iter()
                    .map(|(id, row)| row.json(*id))
                    .collect::<Vec<_>>(),
            ),
        )
            .into_response(),
        ("POST", "/api/v4/snippets") => {
            let id = state.rows.last_key_value().map_or(1, |(id, _)| id + 1);
            let row = Snippet {
                title: text(&input["title"]),
                description: text(&input["description"]),
                visibility: text(&input["visibility"]),
                updated: 1,
                author: 42,
                files: input["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|file| (text(&file["file_path"]), text(&file["content"])))
                    .collect(),
            };
            let response = row.json(id);
            state.rows.insert(id, row);
            state.creates += 1;
            if state.lose_create_receipt {
                StatusCode::BAD_GATEWAY.into_response()
            } else {
                (StatusCode::CREATED, Json(response)).into_response()
            }
        }
        ("PUT", uri) => {
            let id = uri.rsplit('/').next().unwrap().parse().unwrap();
            let row = state.rows.get_mut(&id).unwrap();
            row.title = text(&input["title"]);
            row.description = text(&input["description"]);
            if let Some(visibility) = input["visibility"].as_str() {
                row.visibility = visibility.to_owned();
            }
            if let Some(files) = input["files"].as_array() {
                for file in files {
                    let path = text(&file["file_path"]);
                    if file["action"] == "delete" {
                        assert!(row.files.remove(&path).is_some());
                    } else {
                        row.files.insert(path, text(&file["content"]));
                    }
                }
            }
            row.updated += 1;
            Json(row.json(id)).into_response()
        }
        ("GET", uri) => {
            let id = uri.rsplit('/').next().unwrap().parse().unwrap();
            state.rows.get(&id).map_or_else(
                || StatusCode::NOT_FOUND.into_response(),
                |row| Json(row.json(id)).into_response(),
            )
        }
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn upstream_file(
    State(state): State<Upstream>,
    Path((id, reference, file)): Path<(u64, String, String)>,
    headers: HeaderMap,
) -> Response {
    assert_eq!(
        headers[header::AUTHORIZATION],
        "Bearer gitlab-fixture-token"
    );
    assert_eq!(reference, "HEAD");
    let mut state = state.lock().await;
    if state.fail_file_once == Some(id) {
        state.fail_file_once = None;
        return StatusCode::BAD_GATEWAY.into_response();
    }
    state
        .rows
        .get(&id)
        .and_then(|row| row.files.get(&file))
        .map_or_else(
            || StatusCode::NOT_FOUND.into_response(),
            |content| content.clone().into_response(),
        )
}

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

async fn call(
    router: &Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    input: Value,
    expected: StatusCode,
) -> (Value, Option<String>) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let body = if input.is_null() {
        Body::empty()
    } else {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(input.to_string())
    };
    let response = router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, 4 * 1024 * 1024).await.unwrap();
    assert_eq!(
        parts.status,
        expected,
        "{method} {uri}: {}",
        String::from_utf8_lossy(&body)
    );
    let session = parts.headers.get(header::SET_COOKIE).map(|value| {
        value
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    });
    (
        if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        },
        session,
    )
}

#[tokio::test]
async fn gitlab_plugin_syncs_over_http_and_recovers_a_lost_creation_receipt() -> anyhow::Result<()>
{
    let (root, mut app) = fixture().await?;
    let upstream: Upstream = Arc::default();
    upstream.lock().await.rows.insert(
        100,
        Snippet {
            title: "Remote snippet".into(),
            description: "From GitLab  ".into(),
            visibility: "private".into(),
            updated: 1,
            author: 42,
            files: [
                ("docs/nested.md".into(), "alpha\n".into()),
                ("old.txt".into(), "old\n".into()),
            ]
            .into(),
        },
    );
    upstream.lock().await.rows.insert(
        102,
        Snippet {
            title: "Other user".into(),
            description: String::new(),
            visibility: "public".into(),
            updated: 1,
            author: 111,
            files: [("other.txt".into(), "excluded".into())].into(),
        },
    );
    let http = Router::new()
        .route(
            "/api/v4/snippets/{id}/files/{reference}/{file}/raw",
            get(upstream_file),
        )
        .fallback(upstream_request)
        .with_state(upstream.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let http_server = tokio::spawn(async move { axum::serve(listener, http).await.unwrap() });
    app.gitlab = Arc::new(Gitlab::new(base.clone())?);
    let api = router(app.clone());
    let plugin = "/api/admin/plugins/gitlab-snippets";
    let (_, cookie) = call(
        &api,
        "POST",
        "/api/auth/register",
        None,
        json!({"username":"ownerlab","password":"local fixture passphrase"}),
        StatusCode::OK,
    )
    .await;
    let cookie = cookie.as_deref();
    let (state, _) = call(
        &api,
        "GET",
        "/api/session",
        cookie,
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(state["enabled_plugins"], json!([]));
    call(
        &api,
        "PUT",
        "/api/gitlab",
        cookie,
        json!({"token":"gitlab-fixture-token"}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    call(
        &api,
        "PUT",
        plugin,
        cookie,
        json!({"action":"install"}),
        StatusCode::OK,
    )
    .await;
    call(
        &api,
        "PUT",
        plugin,
        cookie,
        json!({"action":"configure","enabled":true}),
        StatusCode::OK,
    )
    .await;
    let (state, _) = call(
        &api,
        "GET",
        "/api/session",
        cookie,
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(state["enabled_plugins"], json!(["gitlab-snippets"]));
    let (status, _) = call(
        &api,
        "PUT",
        "/api/gitlab",
        cookie,
        json!({"token":"gitlab-fixture-token"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(status["username"], "gitlab-owner");
    assert!(!status.to_string().contains("gitlab-fixture-token"));
    let saved = account::Entity::find().one(&app.db).await?.unwrap();
    assert!(!saved.credential.contains("gitlab-fixture-token"));
    assert!(!format!("{saved:?}").contains(&saved.credential));
    let (report, _) = call(
        &api,
        "POST",
        "/api/gitlab/sync?mode=pull",
        cookie,
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(report["imported"], 1);
    let imported = link::Entity::find().one(&app.db).await?.unwrap();
    let path = format!("/api/gists/{}", imported.gist_id);
    let (gist, _) = call(&api, "GET", &path, cookie, Value::Null, StatusCode::OK).await;
    assert_eq!(gist["visibility"], "private");
    assert_eq!(gist["files"]["docs/nested.md"], "alpha\n");
    call(&api, "GET", &path, None, Value::Null, StatusCode::NOT_FOUND).await;
    call(
        &api,
        "POST",
        &format!("{path}/gitlab/push"),
        cookie,
        Value::Null,
        StatusCode::BAD_REQUEST,
    )
    .await;
    {
        let mut state = upstream.lock().await;
        let row = state.rows.get_mut(&100).unwrap();
        row.files
            .insert("docs/nested.md".into(), "updated remotely\n".into());
        row.updated += 1;
    }
    let (report, _) = call(
        &api,
        "POST",
        "/api/gitlab/sync?mode=pull",
        cookie,
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(report["updated"], 1);
    let (gist, _) = call(&api, "GET", &path, cookie, Value::Null, StatusCode::OK).await;
    call(&api,"PATCH",&path,cookie,json!({"title":"Local edit","description":"From GitLab","visibility":"unlisted","topics":[],"files":{"docs/nested.md":"local\n","new.txt":"new\n"},"revision":gist["revision"],"version":gist["version"]}),StatusCode::OK).await;
    let (report, _) = call(
        &api,
        "POST",
        "/api/gitlab/sync?mode=push",
        cookie,
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(report["pushed"], 1);
    {
        let mut state = upstream.lock().await;
        let row = state.rows.get_mut(&100).unwrap();
        assert_eq!(row.visibility, "private");
        assert_eq!(row.title, "Local edit");
        assert_eq!(row.files["new.txt"], "new\n");
        assert!(!row.files.contains_key("old.txt"));
        row.files
            .insert("new.txt".into(), "remote divergence".into());
        row.updated += 1;
    }
    let (gist, _) = call(&api, "GET", &path, cookie, Value::Null, StatusCode::OK).await;
    call(&api,"PATCH",&path,cookie,json!({"title":"Another local edit","description":"From GitLab","visibility":"unlisted","topics":[],"files":{"new.txt":"local divergence"},"revision":gist["revision"],"version":gist["version"]}),StatusCode::OK).await;
    let (report, _) = call(
        &api,
        "POST",
        "/api/gitlab/sync?mode=both",
        cookie,
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(report["conflicts"], 1);
    assert_eq!(
        upstream.lock().await.rows[&100].files["new.txt"],
        "remote divergence"
    );

    let (created,_)=call(&api,"POST","/api/gists",cookie,json!({"title":"New export","visibility":"public","topics":[],"files":{"out.txt":"data\n"}}),StatusCode::CREATED).await;
    let id = created["id"].as_str().unwrap();
    let status = format!("/api/gists/{id}/gitlab");
    upstream.lock().await.lose_create_receipt = true;
    let push = format!("{status}/push");
    call(
        &api,
        "POST",
        &push,
        cookie,
        Value::Null,
        StatusCode::BAD_GATEWAY,
    )
    .await;
    call(
        &api,
        "POST",
        &push,
        cookie,
        Value::Null,
        StatusCode::CONFLICT,
    )
    .await;
    let (pending, _) = call(&api, "GET", &status, cookie, Value::Null, StatusCode::OK).await;
    assert_eq!(pending["recovery_required"], true);
    assert_eq!(upstream.lock().await.creates, 1);
    assert!(intent::Entity::find_by_id(id).one(&app.db).await?.is_some());
    let (report, _) = call(
        &api,
        "POST",
        "/api/gitlab/sync?mode=pull",
        cookie,
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(report["imported"], 0);
    assert_eq!(report["skipped"], 1);
    let mut restarted = crate::App::new(crate::config::Config::load(Some(
        &root.path().join("config.yml"),
    ))?)
    .await?;
    restarted.gitlab = Arc::new(Gitlab::new(base)?);
    restarted.plugins.refresh(&restarted).await?;
    let api = router(restarted.clone());
    let (response, _) = call(
        &api,
        "POST",
        &format!("{status}/link"),
        cookie,
        json!({"remote_id":"103"}),
        StatusCode::OK,
    )
    .await;
    assert!(
        response["url"]
            .as_str()
            .unwrap()
            .ends_with("/-/snippets/103")
    );
    assert!(intent::Entity::find_by_id(id).one(&app.db).await?.is_none());
    let (linked, _) = call(&api, "GET", &status, cookie, Value::Null, StatusCode::OK).await;
    assert_eq!(linked["url"], response["url"]);
    assert_eq!(linked["recovery_required"], false);
    let (created, _) = call(&api, "POST", "/api/gists", cookie, json!({"title":"Confirmed export","visibility":"unlisted","topics":[],"files":{"confirmed.txt":"data\n"}}), StatusCode::CREATED).await;
    let id = created["id"].as_str().unwrap();
    let push = format!("/api/gists/{id}/gitlab/push");
    {
        let mut state = upstream.lock().await;
        state.lose_create_receipt = false;
        state.fail_file_once = Some(104);
    }
    call(
        &api,
        "POST",
        &push,
        cookie,
        Value::Null,
        StatusCode::BAD_GATEWAY,
    )
    .await;
    assert_eq!(
        intent::Entity::find_by_id(id)
            .one(&app.db)
            .await?
            .unwrap()
            .remote_id
            .as_deref(),
        Some("104")
    );
    let (confirmed, _) = call(&api, "POST", &push, cookie, Value::Null, StatusCode::OK).await;
    assert!(
        confirmed["url"]
            .as_str()
            .unwrap()
            .ends_with("/-/snippets/104")
    );
    assert_eq!(upstream.lock().await.creates, 2);
    assert_eq!(upstream.lock().await.rows[&104].visibility, "private");
    call(
        &api,
        "PUT",
        plugin,
        cookie,
        json!({"action":"configure","enabled":false}),
        StatusCode::OK,
    )
    .await;
    call(
        &api,
        "POST",
        "/api/gitlab/sync",
        cookie,
        Value::Null,
        StatusCode::BAD_REQUEST,
    )
    .await;
    http_server.abort();
    Ok(())
}
