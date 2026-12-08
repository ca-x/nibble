use axum::{
    Json, Router, body::Bytes, extract::State, http::StatusCode, response::IntoResponse,
    routing::post,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

use super::{fixture, register, request};
use crate::router;

#[derive(Default)]
struct ChatFixture {
    bodies: Mutex<Vec<Value>>,
}

async fn completions(State(fixture): State<Arc<ChatFixture>>, body: Bytes) -> impl IntoResponse {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    fixture.bodies.lock().unwrap().push(parsed);
    Json(json!({
        "id": "chatcmpl-fixture",
        "object": "chat.completion",
        "created": 0,
        "model": "fixture",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "Use a fenced block:\n```rust\nfn main() {}\n```"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
    }))
}

async fn chat_server() -> anyhow::Result<(String, Arc<ChatFixture>, tokio::task::JoinHandle<()>)> {
    let fixture = Arc::new(ChatFixture::default());
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let service = Router::new()
        .route("/v1/chat/completions", post(completions))
        .with_state(fixture.clone());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, service).await;
    });
    Ok((endpoint, fixture, server))
}

async fn configure(
    router: &Router,
    cookie: &str,
    provider: &str,
    base_url: Option<&str>,
    model: Option<&str>,
) -> anyhow::Result<()> {
    let settings = request(router, "GET", "/api/admin/ai", Some(cookie), None).await?;
    settings.check(StatusCode::OK);
    let revision = settings.json()?["revision"].as_str().unwrap().to_owned();
    let reply = request(
        router,
        "PUT",
        "/api/admin/ai",
        Some(cookie),
        Some(json!({
            "provider": provider,
            "base_url": base_url,
            "api_key": null,
            "clear_key": false,
            "model": model,
            "revision": revision,
        })),
    )
    .await?;
    reply.check(StatusCode::OK);
    Ok(())
}

async fn chat(
    router: &Router,
    cookie: Option<&str>,
    messages: Value,
) -> anyhow::Result<super::Reply> {
    request(
        router,
        "POST",
        "/api/assistant/chat",
        cookie,
        Some(json!({"messages": messages})),
    )
    .await
}

#[tokio::test]
async fn assistant_chat_answers_with_the_configured_provider_and_model() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "assistant-admin").await?;
    let (endpoint, fixture, server) = chat_server().await?;
    configure(
        &router,
        &admin,
        "ollama",
        Some(&format!("{endpoint}/v1")),
        Some("fixture-model"),
    )
    .await?;

    let reply = chat(
        &router,
        Some(&admin),
        json!([
            {"role": "user", "content": "How do I write hello world in Rust?"}
        ]),
    )
    .await?;
    reply.check(StatusCode::OK);
    let body = reply.json()?;
    assert!(body["text"].as_str().unwrap().contains("fn main()"));

    let sent = fixture.bodies.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["model"], "fixture-model");
    let roles: Vec<&str> = sent[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles.first().copied(), Some("system"));
    assert!(roles.contains(&"user"));
    assert!(
        sent[0]
            .to_string()
            .contains("How do I write hello world in Rust?")
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn assistant_chat_sends_the_whole_conversation() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "assistant-history").await?;
    let (endpoint, fixture, server) = chat_server().await?;
    configure(
        &router,
        &admin,
        "ollama",
        Some(&format!("{endpoint}/v1")),
        Some("fixture-model"),
    )
    .await?;

    let reply = chat(
        &router,
        Some(&admin),
        json!([
            {"role": "user", "content": "first question"},
            {"role": "assistant", "content": "first answer"},
            {"role": "user", "content": "second question"}
        ]),
    )
    .await?;
    reply.check(StatusCode::OK);

    let sent = fixture.bodies.lock().unwrap().clone();
    let roles: Vec<&str> = sent[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, vec!["system", "user", "assistant", "user"]);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn assistant_chat_requires_a_signed_in_reader() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let anonymous = chat(&router, None, json!([{"role": "user", "content": "hi"}])).await?;
    anonymous.check(StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn assistant_chat_rejects_requests_without_a_configured_provider() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "assistant-unconfigured").await?;
    let reply = chat(
        &router,
        Some(&admin),
        json!([{"role": "user", "content": "hi"}]),
    )
    .await?;
    reply.check(StatusCode::BAD_REQUEST);
    assert!(
        reply.json()?["error"]
            .as_str()
            .unwrap()
            .contains("provider")
    );
    Ok(())
}

#[tokio::test]
async fn assistant_chat_requires_a_model() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "assistant-no-model").await?;
    let (endpoint, _fixture, server) = chat_server().await?;
    configure(
        &router,
        &admin,
        "ollama",
        Some(&format!("{endpoint}/v1")),
        None,
    )
    .await?;
    let reply = chat(
        &router,
        Some(&admin),
        json!([{"role": "user", "content": "hi"}]),
    )
    .await?;
    reply.check(StatusCode::BAD_REQUEST);
    assert!(reply.json()?["error"].as_str().unwrap().contains("model"));
    server.abort();
    Ok(())
}

#[tokio::test]
async fn assistant_chat_validates_the_conversation() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "assistant-invalid").await?;

    let empty = chat(&router, Some(&admin), json!([])).await?;
    empty.check(StatusCode::BAD_REQUEST);

    let blank = chat(
        &router,
        Some(&admin),
        json!([{"role": "user", "content": "   "}]),
    )
    .await?;
    blank.check(StatusCode::BAD_REQUEST);

    let role = chat(
        &router,
        Some(&admin),
        json!([{"role": "system", "content": "hi"}]),
    )
    .await?;
    role.check(StatusCode::BAD_REQUEST);

    let trailing = chat(
        &router,
        Some(&admin),
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "hello"}
        ]),
    )
    .await?;
    trailing.check(StatusCode::BAD_REQUEST);

    let long = chat(
        &router,
        Some(&admin),
        json!([{"role": "user", "content": "x".repeat(9 * 1024)}]),
    )
    .await?;
    long.check(StatusCode::BAD_REQUEST);

    let many = chat(
        &router,
        Some(&admin),
        json!(
            (0..21)
                .map(|index| json!({"role": "user", "content": format!("message {index}")}))
                .collect::<Vec<_>>()
        ),
    )
    .await?;
    many.check(StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn assistant_chat_reports_an_unreachable_provider() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "assistant-unreachable").await?;
    // Port 1 on loopback refuses connections, so the provider call fails fast.
    configure(
        &router,
        &admin,
        "ollama",
        Some("http://127.0.0.1:1/v1"),
        Some("fixture-model"),
    )
    .await?;
    let reply = chat(
        &router,
        Some(&admin),
        json!([{"role": "user", "content": "hi"}]),
    )
    .await?;
    reply.check(StatusCode::BAD_GATEWAY);
    let message = reply.json()?["error"].as_str().unwrap().to_owned();
    assert!(!message.contains("127.0.0.1"), "leaked address: {message}");
    Ok(())
}
