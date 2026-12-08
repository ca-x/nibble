use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use reqwest::Client;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{fixture, gist, register, request};
use crate::router;

/// One stateless Streamable HTTP exchange: every JSON-RPC message is its own POST.
async fn rpc(
    router: &Router,
    token: Option<&str>,
    method: &str,
    params: Value,
) -> anyhow::Result<(StatusCode, Value)> {
    let mut request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, "localhost")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = router
        .clone()
        .oneshot(request.body(Body::from(serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        }))?))?)
        .await?;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024).await?;
    let parsed = serde_json::from_slice(&body)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&body).to_string() }));
    Ok((status, parsed))
}

async fn token(router: &Router, cookie: &str, scope: &str) -> anyhow::Result<String> {
    let reply = request(
        router,
        "POST",
        "/api/settings/tokens",
        Some(cookie),
        Some(json!({"name": format!("mcp-{scope}"), "scope": scope})),
    )
    .await?;
    reply.check(StatusCode::CREATED);
    Ok(reply.json()?["token"].as_str().unwrap().to_owned())
}

async fn enable(router: &Router, cookie: &str, action: Value) -> anyhow::Result<()> {
    request(
        router,
        "PUT",
        "/api/admin/plugins/mcp",
        Some(cookie),
        Some(action),
    )
    .await?
    .check(StatusCode::OK);
    Ok(())
}

async fn http_rpc(
    client: &Client,
    origin: &str,
    token: Option<&str>,
    method: &str,
    params: Value,
) -> anyhow::Result<(reqwest::StatusCode, Value)> {
    let mut request = client
        .post(format!("{origin}/mcp"))
        .header(header::ACCEPT, "application/json, text/event-stream")
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await?;
    let status = response.status();
    let text = response.text().await?;
    let parsed = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
    Ok((status, parsed))
}

#[tokio::test]
async fn mcp_server_answers_stateless_requests_for_a_read_token() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "mcp-admin").await?;
    let other = register(&router, "mcp-other").await?;
    let created = request(
        &router,
        "POST",
        "/api/gists",
        Some(&admin),
        Some(gist("private", "MCP private snippet", "fn main() {}\n")),
    )
    .await?;
    created.check(StatusCode::CREATED);
    let id = created.json()?["id"].as_str().unwrap().to_owned();
    enable(&router, &admin, json!({"action": "install"})).await?;
    enable(
        &router,
        &admin,
        json!({"action": "configure", "enabled": true}),
    )
    .await?;
    let read = token(&router, &admin, "read").await?;

    let (status, initialized) = rpc(
        &router,
        Some(&read),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "nibble-test", "version": "1.0.0"},
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{initialized}");
    assert_eq!(initialized["result"]["serverInfo"]["name"], "nibble");
    assert!(initialized["result"]["capabilities"]["tools"].is_object());

    let (status, listed) = rpc(&router, Some(&read), "tools/list", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let mut names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, vec!["get_snippet", "list_topics", "search_snippets"]);

    let (status, found) = rpc(
        &router,
        Some(&read),
        "tools/call",
        json!({"name": "search_snippets", "arguments": {"query": "private", "limit": 5}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["result"]["isError"], false);
    assert_eq!(
        found["result"]["structuredContent"]["snippets"][0]["id"],
        id.as_str()
    );

    let (status, snippet) = rpc(
        &router,
        Some(&read),
        "tools/call",
        json!({"name": "get_snippet", "arguments": {"id": id}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{snippet}");
    assert_eq!(
        snippet["result"]["structuredContent"]["contents"]["main.rs"],
        "fn main() {}\n"
    );

    let (status, topics) = rpc(
        &router,
        Some(&read),
        "tools/call",
        json!({"name": "list_topics", "arguments": {}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{topics}");
    assert_eq!(
        topics["result"]["structuredContent"]["topics"],
        json!([{"name": "rust", "count": 1}])
    );

    // Another account's private snippet stays invisible to this token.
    let hidden = request(
        &router,
        "POST",
        "/api/gists",
        Some(&other),
        Some(gist("private", "Hidden snippet", "fn hidden() {}\n")),
    )
    .await?;
    hidden.check(StatusCode::CREATED);
    let hidden_id = hidden.json()?["id"].as_str().unwrap().to_owned();
    let (status, denied) = rpc(
        &router,
        Some(&read),
        "tools/call",
        json!({"name": "get_snippet", "arguments": {"id": hidden_id}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{denied}");
    assert_eq!(denied["result"]["isError"], true);
    Ok(())
}

#[tokio::test]
async fn mcp_server_enforces_the_plugin_switch_and_token_scope() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let admin = register(&router, "mcp-guard").await?;
    let read = token(&router, &admin, "read").await?;
    let write = token(&router, &admin, "write").await?;

    // The plugin is not installed yet, so the endpoint stays closed.
    let (status, _) = rpc(&router, Some(&read), "tools/list", json!({})).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let premature = request(
        &router,
        "PUT",
        "/api/admin/plugins/mcp",
        Some(&admin),
        Some(json!({"action": "configure", "enabled": true})),
    )
    .await?;
    premature.check(StatusCode::BAD_REQUEST);
    enable(&router, &admin, json!({"action": "install"})).await?;
    let (status, _) = rpc(&router, Some(&read), "tools/list", json!({})).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    enable(
        &router,
        &admin,
        json!({"action": "configure", "enabled": true}),
    )
    .await?;
    let (status, _) = rpc(&router, None, "tools/list", json!({})).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A write token may read as well: the scopes are read ⊂ write ⊂ all.
    let (status, _) = rpc(&router, Some(&write), "tools/list", json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = rpc(&router, Some("nbl_not-a-token"), "tools/list", json!({})).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The transport only speaks POST in stateless mode.
    let response = router
        .clone()
        .oneshot(
            Request::get("/mcp")
                .header(header::HOST, "localhost")
                .header(header::AUTHORIZATION, format!("Bearer {read}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);

    enable(&router, &admin, json!({"action": "uninstall"})).await?;
    let (status, _) = rpc(&router, Some(&read), "tools/list", json!({})).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn mcp_server_answers_over_real_http() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let routes = router(app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let served = routes.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, served).await;
    });
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;

    let admin = register(&routes, "mcp-http").await?;
    let created = request(
        &routes,
        "POST",
        "/api/gists",
        Some(&admin),
        Some(gist("private", "Real HTTP snippet", "fn http() {}\n")),
    )
    .await?;
    created.check(StatusCode::CREATED);
    let id = created.json()?["id"].as_str().unwrap().to_owned();
    enable(&routes, &admin, json!({"action": "install"})).await?;
    enable(
        &routes,
        &admin,
        json!({"action": "configure", "enabled": true}),
    )
    .await?;
    let read = token(&routes, &admin, "read").await?;

    let (status, initialized) = http_rpc(
        &client,
        &origin,
        Some(&read),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "nibble-http-test", "version": "1.0.0"},
        }),
    )
    .await?;
    assert_eq!(status, reqwest::StatusCode::OK, "{initialized}");
    assert_eq!(initialized["result"]["serverInfo"]["name"], "nibble");

    let (status, listed) = http_rpc(&client, &origin, Some(&read), "tools/list", json!({})).await?;
    assert_eq!(status, reqwest::StatusCode::OK, "{listed}");
    let mut names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, vec!["get_snippet", "list_topics", "search_snippets"]);

    let (status, found) = http_rpc(
        &client,
        &origin,
        Some(&read),
        "tools/call",
        json!({"name": "search_snippets", "arguments": {"query": "snippet", "limit": 5}}),
    )
    .await?;
    assert_eq!(status, reqwest::StatusCode::OK, "{found}");
    assert_eq!(found["result"]["isError"], false);
    assert_eq!(
        found["result"]["structuredContent"]["snippets"][0]["id"],
        id.as_str()
    );

    let (status, denied) = http_rpc(&client, &origin, None, "tools/list", json!({})).await?;
    assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED, "{denied}");
    server.abort();
    Ok(())
}
