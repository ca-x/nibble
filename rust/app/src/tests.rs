use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use sea_orm::{ActiveModelTrait, EntityTrait, Set};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

use crate::{App, config::Config, db, gists, router};

async fn fixture() -> anyhow::Result<(TempDir, App)> {
    let root = tempfile::tempdir()?;
    let config = root.path().join("config.yml");
    let mut values = serde_yaml::Mapping::new();
    values.insert(
        "data-dir".into(),
        root.path().to_string_lossy().as_ref().into(),
    );
    values.insert("ssh.git-enabled".into(), "disabled".into());
    std::fs::write(&config, serde_yaml::to_string(&values)?)?;
    let app = App::new(Config::load(Some(&config))?).await?;
    Ok((root, app))
}

struct Reply {
    status: StatusCode,
    cookie: Option<String>,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> anyhow::Result<Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }
    fn check(&self, expected: StatusCode) {
        assert_eq!(
            self.status,
            expected,
            "{}",
            String::from_utf8_lossy(&self.body)
        );
    }
}

async fn request(
    router: &Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    payload: Option<Value>,
) -> anyhow::Result<Reply> {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let body = if let Some(payload) = payload {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&payload)?)
    } else {
        Body::empty()
    };
    let response = router.clone().oneshot(request.body(body)?).await?;
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|line| line.split(';').next())
        .map(str::to_owned);
    let status = response.status();
    let body = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await?
        .to_vec();
    Ok(Reply {
        status,
        cookie,
        body,
    })
}

async fn register(router: &Router, username: &str) -> anyhow::Result<String> {
    let credentials = json!({"username": username, "password": "fixture-passphrase-only"});
    let reply = request(
        router,
        "POST",
        "/api/auth/register",
        None,
        Some(credentials),
    )
    .await?;
    reply.check(StatusCode::OK);
    reply
        .cookie
        .ok_or_else(|| anyhow::anyhow!("session cookie missing"))
}

fn gist(visibility: &str, title: &str, source: &str) -> Value {
    json!({"title":title, "visibility":visibility, "topics":["rust"], "files":{"main.rs":source,"docs/guide.md":"# Guide\n"}})
}

#[tokio::test]
async fn visibility_and_history_match_git_storage() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let a = register(&router, "alice").await?;
    let b = register(&router, "bob").await?;
    let first = request(
        &router,
        "POST",
        "/api/gists",
        Some(&a),
        Some(gist("private", "Private unicode", "old 🦀\n")),
    )
    .await?;
    first.check(StatusCode::CREATED);
    let first = first.json()?;
    let id = first["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing gist id"))?;
    let revision = first["revision"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing initial revision"))?;
    let endpoint = format!("/api/gists/{id}");
    request(&router, "GET", &endpoint, None, None)
        .await?
        .check(StatusCode::NOT_FOUND);
    request(&router, "GET", &endpoint, Some(&b), None)
        .await?
        .check(StatusCode::NOT_FOUND);
    let mut edit = gist("unlisted", "Unlisted unicode", "new 🦀\n");
    edit["revision"] = revision.into();
    request(&router, "PATCH", &endpoint, Some(&a), Some(edit.clone()))
        .await?
        .check(StatusCode::OK);
    request(&router, "PATCH", &endpoint, Some(&a), Some(edit))
        .await?
        .check(StatusCode::CONFLICT);
    request(&router, "GET", &endpoint, None, None)
        .await?
        .check(StatusCode::OK);
    let list = request(&router, "GET", "/api/gists?scope=public", None, None)
        .await?
        .json()?;
    assert_eq!(list["total"], 0);
    let raw = request(
        &router,
        "GET",
        &format!("{endpoint}/raw/main.rs?revision={revision}"),
        None,
        None,
    )
    .await?;
    raw.check(StatusCode::OK);
    assert_eq!(raw.body, "old 🦀\n".as_bytes());
    let archive = request(
        &router,
        "GET",
        &format!("{endpoint}/archive"),
        Some(&a),
        None,
    )
    .await?;
    archive.check(StatusCode::OK);
    assert!(archive.body.starts_with(b"PK"));
    let commits = request(
        &router,
        "GET",
        &format!("{endpoint}/commits"),
        Some(&a),
        None,
    )
    .await?
    .json()?;
    assert_eq!(commits.as_array().map(Vec::len), Some(2));
    request(
        &router,
        "POST",
        &format!("{endpoint}/comments"),
        Some(&b),
        Some(json!({"body":"Looks good"})),
    )
    .await?
    .check(StatusCode::CREATED);
    let star = request(&router, "PUT", &format!("{endpoint}/star"), Some(&b), None)
        .await?
        .json()?;
    assert_eq!(star["starred"], true);
    let fork = request(
        &router,
        "POST",
        &format!("{endpoint}/forks"),
        Some(&b),
        None,
    )
    .await?;
    fork.check(StatusCode::CREATED);
    assert_eq!(fork.json()?["files"]["main.rs"], "new 🦀\n");
    request(&router, "DELETE", &endpoint, Some(&a), None)
        .await?
        .check(StatusCode::NO_CONTENT);
    request(&router, "GET", &endpoint, Some(&a), None)
        .await?
        .check(StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn restart_finishes_an_intent_after_git_accepted_the_commit() -> anyhow::Result<()> {
    let (root, app) = fixture().await?;
    let router = router(app.clone());
    let cookie = register(&router, "alice").await?;
    let first = request(
        &router,
        "POST",
        "/api/gists",
        Some(&cookie),
        Some(gist("public", "Old title", "old")),
    )
    .await?
    .json()?;
    let id = first["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing id"))?;
    let parent = first["revision"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing revision"))?;
    let mut edit: gists::Edit = serde_json::from_value(gist("private", "New title", "new"))?;
    edit.revision = Some(parent.into());
    let row = db::gist::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing metadata"))?;
    let mut intent = db::gist::ActiveModel::from(row);
    intent.pending = Set(Some(json!({"edit": edit, "author": "alice", "fork": null})));
    intent.update(&app.db).await?;
    let new = app
        .git
        .commit_at(id, parent, &edit.files, "alice", "Recover me")?;
    drop(router);
    drop(app);
    let config = root.path().join("config.yml");
    let restarted = App::new(Config::load(Some(&config))?).await?;
    gists::reconcile(&restarted)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    let published = db::gist::Entity::find_by_id(id)
        .one(&restarted.db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing recovered metadata"))?;
    assert!(published.pending.is_none());
    assert_eq!(published.revision.as_deref(), Some(new.as_str()));
    assert_eq!(published.visibility, "private");
    assert_eq!(published.title, "New title");
    assert_eq!(restarted.git.history(id)?.len(), 2);
    Ok(())
}
