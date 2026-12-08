use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use serde_json::json;

use super::{fixture, register, request};
use crate::{db, router};
use axum::{Router, http::StatusCode};

async fn search(
    router: &Router,
    scope: &str,
    cookie: Option<&str>,
) -> anyhow::Result<serde_json::Value> {
    let uri = format!("/api/gists?scope={scope}&query=mon");
    let response = request(router, "GET", &uri, cookie, None).await?;
    response.check(StatusCode::OK);
    response.json()
}

#[tokio::test]
async fn search_positions_follow_the_published_revision_and_authoritative_access()
-> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app.clone());
    let owner = register(&router, "search-owner").await?;
    let other = register(&router, "other-owner").await?;
    let response = request(&router, "POST", "/api/gists", Some(&owner), Some(json!({
        "title":"Search fixture", "visibility":"public",
        "files":{"a.rs":"header\r\nMonitor result\r\nlast\r\n", "dir/month.md":"# Common\n", "monitor.txt":"filename only"}
    }))).await?;
    response.check(StatusCode::CREATED);
    let created = response.json()?;
    let id = created["id"].as_str().unwrap();
    let listed = search(&router, "public", None).await?;
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["gists"][0]["revision"], created["revision"]);
    assert_eq!(
        listed["gists"][0]["matches"],
        json!([
            {"filename":"a.rs","line":2,"preview":"Monitor result"},
            {"filename":"dir/month.md","line":1,"preview":"# Common"},
            {"filename":"monitor.txt","line":null,"preview":""}
        ])
    );
    assert_eq!(search(&router, "mine", Some(&other)).await?["total"], 0);

    // The unchanged SHA remains readable by the owner, but it stops belonging to the public index.
    let mut row: db::gist::ActiveModel = db::gist::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .unwrap()
        .into();
    row.visibility = Set("private".into());
    let row = row.update(&app.db).await?;
    assert_eq!(search(&router, "public", None).await?["total"], 0);
    assert_eq!(search(&router, "mine", Some(&other)).await?["total"], 0);
    assert_eq!(search(&router, "mine", Some(&owner)).await?["total"], 1);

    // An archived, unlisted or expired result never reuses the warmed public snapshot.
    let mut row: db::gist::ActiveModel = row.into();
    row.visibility = Set("unlisted".into());
    let row = row.update(&app.db).await?;
    assert_eq!(search(&router, "public", Some(&owner)).await?["total"], 0);
    let mut row: db::gist::ActiveModel = row.into();
    row.visibility = Set("public".into());
    row.archived = Set(true);
    let row = row.update(&app.db).await?;
    assert_eq!(search(&router, "public", None).await?["total"], 0);
    let mut row: db::gist::ActiveModel = row.into();
    row.archived = Set(false);
    row.expires_at = Set(Some("2000-01-01T00:00:00.000Z".into()));
    let row = row.update(&app.db).await?;
    assert_eq!(search(&router, "mine", Some(&owner)).await?["total"], 0);

    // Reconciliation of a new Git head invalidates the old match, and the pinned old SHA still works.
    let mut row: db::gist::ActiveModel = row.into();
    row.expires_at = Set(None);
    let row = row.update(&app.db).await?;
    let expected = row.revision.as_deref().unwrap();
    let head = app.git.commit_at(
        id,
        expected,
        &[("a.rs".to_owned(), "new\ntext\nmonitor moved\n".to_owned())].into(),
        "search-owner",
        "new head",
    )?;
    crate::gists::refresh_locked(&app, row)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    let updated = search(&router, "public", None).await?;
    assert_eq!(updated["gists"][0]["revision"], head);
    assert_eq!(updated["gists"][0]["matches"][0]["line"], 3);
    let old = created["revision"].as_str().unwrap();
    let pinned = request(
        &router,
        "GET",
        &format!("/api/gists/{id}/revisions/{old}"),
        None,
        None,
    )
    .await?;
    pinned.check(StatusCode::OK);
    assert!(
        pinned.json()?["files"]["a.rs"]
            .as_str()
            .unwrap()
            .contains("Monitor result")
    );

    request(
        &router,
        "DELETE",
        &format!("/api/gists/{id}"),
        Some(&owner),
        None,
    )
    .await?
    .check(StatusCode::NO_CONTENT);
    assert_eq!(search(&router, "public", None).await?["total"], 0);
    Ok(())
}

#[derive(Default)]
struct ModelFixture {
    prompts: std::sync::Mutex<Vec<String>>,
    fail: std::sync::atomic::AtomicBool,
    pause_query: std::sync::atomic::AtomicBool,
    query_started: tokio::sync::Notify,
    resume_query: tokio::sync::Notify,
}

const SEMANTIC_QUERY: &str = "keep browser connections alive";

async fn embed(
    axum::extract::State(model): axum::extract::State<std::sync::Arc<ModelFixture>>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> Result<axum::Json<serde_json::Value>, StatusCode> {
    use std::sync::atomic::Ordering;

    if model.fail.load(Ordering::Relaxed) {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let input = body["input"].as_array().unwrap();
    let mut embeddings = Vec::new();
    for prompt in input {
        let prompt = prompt.as_str().unwrap();
        model.prompts.lock().unwrap().push(prompt.to_owned());
        if prompt == SEMANTIC_QUERY && model.pause_query.swap(false, Ordering::Relaxed) {
            model.query_started.notify_one();
            model.resume_query.notified().await;
        }
        embeddings.push(
            if prompt == SEMANTIC_QUERY || prompt.contains("proxy_http_version") {
                [1.0, 0.0]
            } else {
                [0.0, 1.0]
            },
        );
    }
    Ok(axum::Json(
        json!({"model": body["model"], "embeddings": embeddings}),
    ))
}

async fn semantic_search(
    router: &Router,
    scope: &str,
    cookie: Option<&str>,
) -> anyhow::Result<serde_json::Value> {
    let uri = format!(
        "/api/gists?scope={scope}&query={}",
        SEMANTIC_QUERY.replace(' ', "+")
    );
    let response = request(router, "GET", &uri, cookie, None).await?;
    response.check(StatusCode::OK);
    response.json()
}

async fn semantic_ready(
    router: &Router,
    scope: &str,
    cookie: Option<&str>,
) -> anyhow::Result<serde_json::Value> {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let result = semantic_search(router, scope, cookie).await?;
            if result["search_mode"] != "indexing" {
                return Ok(result);
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await?
}

#[tokio::test]
async fn hybrid_search_rechecks_visibility_ownership_and_revision() -> anyhow::Result<()> {
    use std::{
        sync::{Arc, atomic::Ordering},
        time::Duration,
    };

    let (root, initial) = fixture().await?;
    drop(initial);
    let fixture = Arc::new(ModelFixture::default());
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let service = Router::new()
        .route("/api/embed", axum::routing::post(embed))
        .with_state(fixture.clone());
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let config_path = root.path().join("config.yml");
    let make_config = |private: bool, version: &str| -> anyhow::Result<crate::config::Config> {
        let mut config = crate::config::Config::load(Some(&config_path))?;
        config.search_embeddings = crate::gists::EmbeddingConfig::load(
            |key| match key {
                "search.ollama-url" => Some(endpoint.clone()),
                "search.embedding-model" => Some("fixture".into()),
                "search.embedding-version" => Some(version.into()),
                "search.embed-private" => Some(private.to_string()),
                _ => None,
            },
            root.path(),
        )?;
        Ok(config)
    };
    let app = crate::App::new(make_config(false, "first")?).await?;
    let routes = router(app.clone());
    let owner = register(&routes, "hybrid-owner").await?;
    let other = register(&routes, "hybrid-other").await?;
    let candidate = request(&routes, "POST", "/api/gists", Some(&owner), Some(json!({
        "title":"Sample", "visibility":"public",
        "files":{"nested/edge.conf":"location /ws {\n  proxy_http_version 1.1;\n  proxy_set_header Upgrade $http_upgrade;\n}\n"}
    }))).await?;
    candidate.check(StatusCode::CREATED);
    let created = candidate.json()?;
    let id = created["id"].as_str().unwrap();
    let hidden = request(&routes, "POST", "/api/gists", Some(&other), Some(json!({
        "title":"Hidden", "visibility":"private", "files":{"separate.conf":"proxy_http_version hidden-marker;"}
    }))).await?;
    hidden.check(StatusCode::CREATED);
    let first = semantic_ready(&routes, "public", None).await?;
    assert_eq!(first["search_mode"], "hybrid");
    assert_eq!(first["total"], 1);
    assert_eq!(first["gists"][0]["revision"], created["revision"]);
    assert_eq!(
        first["gists"][0]["matches"][0]["filename"],
        "nested/edge.conf"
    );
    assert_eq!(first["gists"][0]["matches"][0]["line"], 1);
    assert_eq!(first["gists"][0]["matches"][0]["end_line"], 4);
    assert_eq!(
        semantic_ready(&routes, "mine", Some(&other)).await?["total"],
        0
    );
    assert!(
        !fixture
            .prompts
            .lock()
            .unwrap()
            .iter()
            .any(|prompt| prompt.contains("hidden-marker"))
    );

    // Pause a query after it has acquired the previously authorized public projection.
    fixture.pause_query.store(true, Ordering::Relaxed);
    let running = tokio::spawn({
        let routes = routes.clone();
        async move { semantic_search(&routes, "public", None).await }
    });
    tokio::time::timeout(Duration::from_secs(5), fixture.query_started.notified()).await?;
    let mut row: db::gist::ActiveModel = db::gist::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .unwrap()
        .into();
    row.visibility = Set("private".into());
    let row = row.update(&app.db).await?;
    fixture.resume_query.notify_one();
    let during_change = running.await??;
    assert_eq!(during_change["search_mode"], "refreshing");
    assert_eq!(during_change["total"], 0);
    assert_eq!(during_change["gists"], json!([]));
    assert_eq!(semantic_ready(&routes, "public", None).await?["total"], 0);

    // Explicit administrator opt-in makes private chunks searchable only by their owner.
    let restarted = crate::App::new(make_config(true, "second")?).await?;
    let routes = router(restarted.clone());
    assert_eq!(semantic_ready(&routes, "public", None).await?["total"], 0);
    assert_eq!(
        semantic_ready(&routes, "mine", Some(&owner)).await?["gists"][0]["id"],
        id
    );
    let other_results = semantic_ready(&routes, "mine", Some(&other)).await?;
    assert_eq!(other_results["total"], 1);
    assert_ne!(other_results["gists"][0]["id"], id);

    let mut row: db::gist::ActiveModel = row.into();
    row.owner_id = Set(db::account::Entity::find()
        .filter(db::account::Column::Username.eq("hybrid-other"))
        .one(&app.db)
        .await?
        .unwrap()
        .id);
    let row = row.update(&app.db).await?;
    assert_eq!(
        semantic_ready(&routes, "mine", Some(&owner)).await?["total"],
        0
    );
    assert_eq!(
        semantic_ready(&routes, "mine", Some(&other)).await?["total"],
        2
    );

    let mut row: db::gist::ActiveModel = row.into();
    row.visibility = Set("public".into());
    let row = row.update(&app.db).await?;
    assert_eq!(
        semantic_ready(&routes, "public", None).await?["gists"][0]["id"],
        id
    );
    let new_head = app.git.commit_at(
        id,
        row.revision.as_deref().unwrap(),
        &[("edge.conf".to_owned(), "plain configuration\n".to_owned())].into(),
        "hybrid-other",
        "replace content",
    )?;
    let row = crate::gists::refresh_locked(&restarted, row)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    assert_eq!(row.revision.as_deref(), Some(new_head.as_str()));
    assert_eq!(semantic_ready(&routes, "public", None).await?["total"], 0);

    fixture.fail.store(true, Ordering::Relaxed);
    let keyword = request(
        &routes,
        "GET",
        "/api/gists?scope=public&query=configuration",
        None,
        None,
    )
    .await?
    .json()?;
    assert_eq!(keyword["search_mode"], "unavailable");
    assert_eq!(keyword["gists"][0]["revision"], new_head);
    request(
        &routes,
        "DELETE",
        &format!("/api/gists/{id}"),
        Some(&other),
        None,
    )
    .await?
    .check(StatusCode::NO_CONTENT);
    assert_eq!(semantic_ready(&routes, "public", None).await?["total"], 0);
    server.abort();
    Ok(())
}
