use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

use super::{fixture, register, request};
use crate::router;

#[derive(Default)]
struct Catalog {
    authorized: Mutex<Vec<Option<String>>>,
}

/// The model list every provider fixture serves.
fn models() -> Value {
    json!({
        "object": "list",
        "data": [
            {"id": "zeta-7b", "owned_by": "fixture", "created": 7, "context_length": 8192},
            {"id": "alpha-3b", "owned_by": "fixture"},
            {"id": "alpha-3b"},
            {"id": "   "},
        ],
    })
}

/// A local provider: it needs no key, which is what `ollama` and friends do.
async fn open_catalog(State(state): State<Arc<Catalog>>, headers: HeaderMap) -> Json<Value> {
    state.authorized.lock().unwrap().push(bearer(&headers));
    Json(models())
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

/// A hosted provider: it refuses any request without its key.
async fn keyed_catalog(State(state): State<Arc<Catalog>>, headers: HeaderMap) -> impl IntoResponse {
    let seen = bearer(&headers);
    state.authorized.lock().unwrap().push(seen.clone());
    if seen.as_deref() != Some("Bearer sk-fixture-secret") {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "missing API key"}})),
        )
            .into_response();
    }
    Json(models()).into_response()
}

async fn provider_server() -> anyhow::Result<(String, Arc<Catalog>, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let state = Arc::new(Catalog::default());
    let service = Router::new()
        .route("/v1/models", get(open_catalog))
        .route("/keyed/models", get(keyed_catalog))
        .with_state(state.clone());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, service).await;
    });
    Ok((origin, state, server))
}

async fn revision(router: &Router, cookie: &str) -> anyhow::Result<String> {
    let settings = request(router, "GET", "/api/admin/ai", Some(cookie), None).await?;
    settings.check(axum::http::StatusCode::OK);
    Ok(settings.json()?["revision"].as_str().unwrap().to_owned())
}

async fn save(router: &Router, cookie: &str, body: Value) -> anyhow::Result<super::Reply> {
    request(
        router,
        "PUT",
        "/api/admin/ai",
        Some(cookie),
        Some(json!({
            "provider": body["provider"],
            "base_url": body["base_url"],
            "api_key": body["api_key"],
            "clear_key": false,
            "model": body["model"],
            "revision": body["revision"],
        })),
    )
    .await
}

#[tokio::test]
async fn ai_model_list_is_sorted_deduplicated_and_admin_only() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "ai-models-admin").await?;
    let member = register(&router, "ai-models-member").await?;
    let (origin, _catalog, server) = provider_server().await?;
    let base_url = format!("{origin}/v1");

    let query = format!("/api/admin/ai/models?provider=ollama&base_url={base_url}");
    let denied = request(&router, "GET", &query, Some(&member), None).await?;
    denied.check(axum::http::StatusCode::FORBIDDEN);
    let anonymous = request(&router, "GET", &query, None, None).await?;
    anonymous.check(axum::http::StatusCode::UNAUTHORIZED);

    let listed = request(&router, "GET", &query, Some(&admin), None).await?;
    listed.check(axum::http::StatusCode::OK);
    let body = listed.json()?;
    assert_eq!(body["provider"], "ollama");
    let ids: Vec<&str> = body["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["alpha-3b", "zeta-7b"]);
    let context = body["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == "zeta-7b")
        .unwrap();
    assert_eq!(context["context"], 8192);
    assert_eq!(context["owned_by"], "fixture");

    // The query falls back to the saved provider when none is named.
    let fallback = format!("/api/admin/ai/models?base_url={base_url}");
    let unconfigured = request(&router, "GET", &fallback, Some(&admin), None).await?;
    unconfigured.check(axum::http::StatusCode::BAD_REQUEST);

    let unknown = request(
        &router,
        "GET",
        "/api/admin/ai/models?provider=not-a-provider",
        Some(&admin),
        None,
    )
    .await?;
    unknown.check(axum::http::StatusCode::BAD_REQUEST);

    for address in [
        "ftp://example.test/v1",
        "http://user:secret@example.test/v1",
        "http://example.test/v1?token=secret",
    ] {
        let rejected = request(
            &router,
            "GET",
            &format!("/api/admin/ai/models?provider=ollama&base_url={address}"),
            Some(&admin),
            None,
        )
        .await?;
        rejected.check(axum::http::StatusCode::BAD_REQUEST);
        assert!(!String::from_utf8_lossy(&rejected.body).contains("secret"));
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn ai_model_selection_is_saved_and_validated() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "ai-model-save").await?;

    let initial = request(&router, "GET", "/api/admin/ai", Some(&admin), None).await?;
    initial.check(axum::http::StatusCode::OK);
    let initial = initial.json()?;
    assert_eq!(initial["model"], Value::Null);
    assert_eq!(initial["has_key"], false);
    let first_revision = initial["revision"].as_str().unwrap().to_owned();

    // A model without a provider cannot be stored.
    let orphan = save(
        &router,
        &admin,
        json!({"provider": null, "base_url": null, "api_key": null, "model": "alpha-3b", "revision": first_revision}),
    )
    .await?;
    orphan.check(axum::http::StatusCode::BAD_REQUEST);

    let saved = save(
        &router,
        &admin,
        json!({"provider": "Ollama", "base_url": "http://127.0.0.1:11434/v1", "api_key": null, "model": "  alpha-3b  ", "revision": first_revision}),
    )
    .await?;
    saved.check(axum::http::StatusCode::OK);
    let saved = saved.json()?;
    assert_eq!(saved["provider"], "ollama");
    assert_eq!(saved["model"], "alpha-3b");
    assert_ne!(saved["revision"], first_revision);

    let reloaded = request(&router, "GET", "/api/admin/ai", Some(&admin), None).await?;
    reloaded.check(axum::http::StatusCode::OK);
    assert_eq!(reloaded.json()?["model"], "alpha-3b");

    // A stale revision never overwrites the stored model.
    let stale = save(
        &router,
        &admin,
        json!({"provider": "ollama", "base_url": "http://127.0.0.1:11434/v1", "api_key": null, "model": "zeta-7b", "revision": first_revision}),
    )
    .await?;
    stale.check(axum::http::StatusCode::BAD_REQUEST);
    let kept = request(&router, "GET", "/api/admin/ai", Some(&admin), None).await?;
    assert_eq!(kept.json()?["model"], "alpha-3b");

    // The model can be cleared again.
    let current = revision(&router, &admin).await?;
    let cleared = save(
        &router,
        &admin,
        json!({"provider": "ollama", "base_url": "http://127.0.0.1:11434/v1", "api_key": null, "model": "", "revision": current}),
    )
    .await?;
    cleared.check(axum::http::StatusCode::OK);
    assert_eq!(cleared.json()?["model"], Value::Null);

    // An over-long model name is refused.
    let current = revision(&router, &admin).await?;
    let long = save(
        &router,
        &admin,
        json!({"provider": "ollama", "base_url": "http://127.0.0.1:11434/v1", "api_key": null, "model": "m".repeat(201), "revision": current}),
    )
    .await?;
    long.check(axum::http::StatusCode::BAD_REQUEST);

    // A provider that needs a key is refused without one.
    let current = revision(&router, &admin).await?;
    let keyless = save(
        &router,
        &admin,
        json!({"provider": "openai", "base_url": null, "api_key": null, "model": "gpt-4o-mini", "revision": current}),
    )
    .await?;
    keyless.check(axum::http::StatusCode::BAD_REQUEST);

    // A saved key is never echoed back to the browser.
    let current = revision(&router, &admin).await?;
    let keyed = save(
        &router,
        &admin,
        json!({"provider": "openai", "base_url": null, "api_key": "sk-fixture-secret", "model": "gpt-4o-mini", "revision": current}),
    )
    .await?;
    keyed.check(axum::http::StatusCode::OK);
    let keyed = keyed.json()?;
    assert_eq!(keyed["has_key"], true);
    assert_eq!(keyed["model"], "gpt-4o-mini");
    assert!(!keyed.to_string().contains("sk-fixture-secret"));
    Ok(())
}

#[tokio::test]
async fn ai_model_list_uses_the_saved_key_only_for_the_saved_target() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "ai-key-scope").await?;
    let (origin, catalog, server) = provider_server().await?;
    let base_url = format!("{origin}/keyed");

    let current = revision(&router, &admin).await?;
    let saved = save(
        &router,
        &admin,
        json!({"provider": "openai", "base_url": base_url, "api_key": "sk-fixture-secret", "model": null, "revision": current}),
    )
    .await?;
    saved.check(axum::http::StatusCode::OK);
    assert_eq!(saved.json()?["has_key"], true);

    // The same target reuses the stored key and lists the provider's models.
    let listed = request(
        &router,
        "GET",
        &format!("/api/admin/ai/models?provider=openai&base_url={base_url}"),
        Some(&admin),
        None,
    )
    .await?;
    listed.check(axum::http::StatusCode::OK);
    assert_eq!(listed.json()?["models"][0]["id"], "alpha-3b");

    // The stored key is never sent to another address. A provider without its
    // own key can only fall back to the environment, so the request either
    // fails before it leaves or reaches the fixture without the stored key.
    let elsewhere = request(
        &router,
        "GET",
        &format!("/api/admin/ai/models?provider=openai&base_url={origin}/v1"),
        Some(&admin),
        None,
    )
    .await?;
    let body = String::from_utf8_lossy(&elsewhere.body).to_string();
    assert!(!body.contains("fixture-secret"), "{body}");
    let seen = catalog.authorized.lock().unwrap().clone();
    assert!(!seen.is_empty(), "{seen:?}");
    assert_eq!(seen[0].as_deref(), Some("Bearer sk-fixture-secret"));
    assert!(
        seen[1..]
            .iter()
            .all(|header| header.as_deref() != Some("Bearer sk-fixture-secret")),
        "{seen:?}"
    );
    server.abort();
    Ok(())
}
