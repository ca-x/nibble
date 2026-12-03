use anyhow::Context as _;
use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::{create_gist, fixture, register, request};

#[tokio::test]
async fn openapi_serves_the_compatibility_contract() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = crate::router(app);
    let reply = request(&http, "GET", "/api/openapi.yaml", None, None).await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.headers[header::CONTENT_TYPE],
        "application/yaml; charset=utf-8"
    );
    let spec: Value = serde_yaml::from_slice(&reply.body)?;
    assert_eq!(spec["openapi"], "3.1.0");
    assert_eq!(spec["servers"][0]["url"], "/");
    let paths = spec["paths"].as_object().context("missing paths")?;
    for (path, verbs) in [
        ("/api/openapi.yaml", &["get"][..]),
        ("/api/v1/gists", &["get", "post"]),
        ("/api/v1/gists/{uuid}", &["get", "patch", "delete"]),
        ("/api/v1/gists/{uuid}/files/{sha}/{filename}", &["get"]),
        (
            "/api/v1/gists/{uuid}/comments/{id}",
            &["get", "patch", "delete"],
        ),
        ("/api/v1/gists/{uuid}/star", &["get", "put"]),
        ("/api/v1/user", &["get", "patch"]),
        ("/api/user", &["get", "patch"]),
        ("/api/users/{username}/gists", &["get"]),
        ("/api/gists/{uuid}/{sha}", &["get"]),
        ("/{owner}/{identifier}.json", &["get"]),
        ("/api/v3/gists/{uuid}", &["get", "post"]),
        ("/api/graphql", &["post"]),
    ] {
        for verb in verbs {
            assert!(paths[path][verb]["responses"].is_object(), "{verb} {path}");
        }
    }
    assert_eq!(
        spec["components"]["schemas"]["Comment"]["properties"]["id"]["type"],
        "string"
    );
    assert!(!paths.contains_key("/api/gists/{uuid}"));
    assert!(paths["/api/v3/gists/{uuid}"]["post"]["responses"]["409"].is_object());
    assert_refs(&spec, &spec)?;
    Ok(())
}

fn assert_refs(root: &Value, value: &Value) -> anyhow::Result<()> {
    match value {
        Value::Object(fields) => {
            if let Some(reference) = fields.get("$ref") {
                let local = reference
                    .as_str()
                    .and_then(|s| s.strip_prefix('#'))
                    .context("expected a local reference")?;
                anyhow::ensure!(
                    root.pointer(local).is_some(),
                    "unresolved OpenAPI reference {local}"
                );
            }
            for value in fields.values() {
                assert_refs(root, value)?;
            }
        }
        Value::Array(values) => {
            for value in values {
                assert_refs(root, value)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[tokio::test]
async fn since_and_starred_lists_match_the_reference() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = crate::router(app);
    let owner = register(&http, "owner").await?;
    let other = register(&http, "other").await?;
    let public = create_gist(&http, &other, "public").await?;
    let other_unlisted = create_gist(&http, &other, "unlisted").await?;
    let own_unlisted = create_gist(&http, &owner, "unlisted").await?;
    for id in [&public, &other_unlisted, &own_unlisted] {
        assert_eq!(
            request(
                &http,
                "PUT",
                &format!("/api/v1/gists/{id}/star"),
                Some(&owner),
                None
            )
            .await?
            .status,
            StatusCode::NO_CONTENT
        );
    }
    let gist = request(&http, "GET", &format!("/api/v1/gists/{public}"), None, None)
        .await?
        .json();
    let updated = gist["updated_at"].as_str().context("updated at")?;
    let second = chrono::DateTime::parse_from_rfc3339(updated)?.timestamp();
    let since =
        chrono::DateTime::from_timestamp(second, 999_999_999).context("construct timestamp")?;
    let since = since.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let result = request(
        &http,
        "GET",
        &format!("/api/v1/gists/public?since={since}"),
        None,
        None,
    )
    .await?;
    assert_eq!(result.status, StatusCode::OK);
    assert_eq!(result.headers["x-total"], "1");
    assert_eq!(result.json()[0]["id"], public);

    let result = request(
        &http,
        "GET",
        "/api/users/owner/starred?per_page=1",
        Some(&owner),
        None,
    )
    .await?;
    assert_eq!(result.headers["x-total"], "2");
    let result = request(&http, "GET", "/api/users/owner/starred", Some(&owner), None).await?;
    let list = result.json();
    let ids: Vec<_> = list
        .as_array()
        .context("starred list")?
        .iter()
        .filter_map(|entry| entry["id"].as_str())
        .collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&public.as_str()));
    assert!(ids.contains(&own_unlisted.as_str()));
    let hidden = request(&http, "GET", "/api/users/owner/starred", Some(&other), None).await?;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);

    create_gist(&http, &owner, "public").await?;
    let outside = request(&http, "GET", "/api/users/owner/starred", Some(&other), None).await?;
    assert_eq!(outside.status, StatusCode::OK);
    assert_eq!(outside.json()[0]["id"], public);
    assert_eq!(outside.headers["x-total"], "1");
    Ok(())
}

#[tokio::test]
async fn public_json_respects_visibility_and_selects_a_file() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = crate::router(app);
    let owner = register(&http, "owner").await?;
    let response = request(&http, "POST", "/api/gists", Some(&owner), Some(json!({
        "title":"<title>", "topics":["guide","sample"],
        "files":{"file.txt":"hello world", "size.txt":"x".repeat(1024), "新 #.md":"<script>text</script>"}
    }))).await?;
    assert_eq!(response.status, StatusCode::CREATED);
    let seed = response.json();
    let id = seed["id"].as_str().context("missing gist ID")?;
    let endpoint = format!("/owner/{id}.json");
    let response = request(&http, "GET", &endpoint, None, None).await?;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.headers[header::CACHE_CONTROL], "private, no-store");
    assert!(
        !response
            .headers
            .contains_key("cross-origin-resource-policy")
    );
    let gist = response.json();
    assert_eq!(gist["owner"], "owner");
    assert_eq!(gist["id"], id);
    assert_eq!(gist["uuid"], id);
    assert_eq!(gist["title"], "<title>");
    assert_eq!(gist["topics"], json!(["guide", "sample"]));
    assert_eq!(
        gist["files"][0],
        json!({"filename":"file.txt","size":11,"human_size":"11 B","content":"hello world","truncated":false,"type":"Text"})
    );
    assert_eq!(gist["files"][1]["human_size"], "1.0 KiB");
    let restricted = request(
        &http,
        "GET",
        &format!("{endpoint}?file=%E6%96%B0+%23.md"),
        None,
        None,
    )
    .await?;
    assert_eq!(restricted.status, StatusCode::OK);
    let data = restricted.json();
    assert_eq!(data["files"].as_array().context("missing files")?.len(), 1);
    assert_eq!(data["files"][0]["filename"], "新 #.md");
    assert_eq!(data["files"][0]["type"], "Markdown");
    assert_eq!(data["files"][0]["content"], "<script>text</script>");
    let html = data["embed"]["html"]
        .as_str()
        .context("missing embed HTML")?;
    assert!(html.contains("&lt;script&gt;text&lt;/script&gt;"));
    assert!(!html.contains("<script>"));
    let dark = url::Url::parse(
        data["embed"]["js_dark"]
            .as_str()
            .context("missing dark script")?,
    )?;
    assert_eq!(dark.path(), format!("/owner/{id}.js"));
    assert_eq!(
        dark.query_pairs().collect::<Vec<_>>(),
        [
            ("file".into(), "新 #.md".into()),
            ("dark".into(), "".into())
        ]
    );
    let css = url::Url::parse(data["embed"]["css"].as_str().context("missing CSS")?)?;
    let stylesheet = request(&http, "GET", css.path(), None, None).await?;
    assert_eq!(stylesheet.status, StatusCode::OK);
    assert!(
        stylesheet.headers[header::CONTENT_TYPE]
            .to_str()?
            .starts_with("text/css")
    );
    for target in [
        format!("{endpoint}?file=absent"),
        format!("/someone/{id}.json"),
    ] {
        assert_eq!(
            request(&http, "GET", &target, None, None).await?.status,
            StatusCode::NOT_FOUND
        );
    }

    let unlisted = create_gist(&http, &owner, "unlisted").await?;
    assert_eq!(
        request(&http, "GET", &format!("/owner/{unlisted}.json"), None, None)
            .await?
            .status,
        StatusCode::OK
    );
    let private = create_gist(&http, &owner, "private").await?;
    let endpoint = format!("/owner/{private}.json");
    assert_eq!(
        request(&http, "GET", &endpoint, None, None).await?.status,
        StatusCode::NOT_FOUND
    );
    let response = request(&http, "GET", &endpoint, Some(&owner), None).await?;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response.headers["cross-origin-resource-policy"],
        "same-origin"
    );
    let response = request(
        &http,
        "POST",
        "/api/settings/tokens",
        Some(&owner),
        Some(json!({
            "name":"JSON read", "scope":"read",
        })),
    )
    .await?;
    assert_eq!(response.status, StatusCode::CREATED);
    let token = response.json();
    let token = format!(
        "Token {}",
        token["token"].as_str().context("missing token")?
    );
    for (kind, credential, site, dest, status) in [
        (
            header::COOKIE,
            owner.as_str(),
            "same-site",
            "",
            StatusCode::NOT_FOUND,
        ),
        (
            header::COOKIE,
            owner.as_str(),
            "cross-site",
            "",
            StatusCode::NOT_FOUND,
        ),
        (
            header::COOKIE,
            owner.as_str(),
            "cross-site",
            "document",
            StatusCode::OK,
        ),
        (header::COOKIE, owner.as_str(), "", "", StatusCode::OK),
        (
            header::AUTHORIZATION,
            token.as_str(),
            "cross-site",
            "",
            StatusCode::OK,
        ),
        (
            header::AUTHORIZATION,
            "Token invalidtoken",
            "same-origin",
            "",
            StatusCode::NOT_FOUND,
        ),
    ] {
        let response = http
            .clone()
            .oneshot(
                Request::get(&endpoint)
                    .header(kind, credential)
                    .header("sec-fetch-site", site)
                    .header("sec-fetch-dest", dest)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), status, "{site:?} / {dest:?}");
        if status == StatusCode::OK {
            assert_eq!(
                response.headers()["cross-origin-resource-policy"],
                "same-origin"
            );
        }
    }
    Ok(())
}
