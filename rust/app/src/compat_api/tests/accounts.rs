use anyhow::Context as _;
use axum::{
    Router,
    http::{StatusCode, header},
};
use sea_orm::ConnectionTrait;
use serde_json::json;

use crate::{App, config::Config};

use super::{create_gist, fixture, register, request};

async fn token(http: &Router, session: &str, scope: &str) -> anyhow::Result<String> {
    let response = request(
        http,
        "POST",
        "/api/settings/tokens",
        Some(session),
        Some(json!({"name": scope, "scope": scope})),
    )
    .await?;
    assert_eq!(response.status, StatusCode::CREATED);
    Ok(format!(
        "Token {}",
        response.json()["token"].as_str().context("token")?
    ))
}

#[tokio::test]
async fn account_patch_preserves_identity_routes_and_credentials() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = crate::router(app);
    let owner = register(&http, "old-owner").await?;
    let guest = register(&http, "other-owner").await?;
    let id = create_gist(&http, &owner, "public").await?;
    let current = request(&http, "GET", "/api/v1/user", Some(&owner), None)
        .await?
        .json();
    let all = token(&http, &owner, "all").await?;
    let read = token(&http, &owner, "read").await?;
    let write = token(&http, &owner, "write").await?;

    for (scheme, status) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some(read.as_str()), StatusCode::FORBIDDEN),
        (Some(write.as_str()), StatusCode::FORBIDDEN),
    ] {
        let result = request(
            &http,
            "PATCH",
            "/api/user",
            scheme,
            Some(json!({"username":"new-owner"})),
        )
        .await?;
        assert_eq!(result.status, status);
        assert_eq!(result.json()["status"], status.as_u16());
    }
    for invalid in [
        json!({}),
        json!({"email": 123}),
        json!({"username":"api"}),
        json!({"username":"with_underscore"}),
    ] {
        assert_eq!(
            request(&http, "PATCH", "/api/v1/user", Some(&owner), Some(invalid))
                .await?
                .status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let collision = request(
        &http,
        "PATCH",
        "/api/user",
        Some(&owner),
        Some(json!({"username":"OTHER-OWNER","email":"rejected@example.org"})),
    )
    .await?;
    assert_eq!(collision.status, StatusCode::CONFLICT);
    assert_eq!(
        request(&http, "GET", "/api/user", Some(&owner), None)
            .await?
            .json(),
        current
    );

    let response = request(
        &http,
        "PATCH",
        "/api/user",
        Some(&all),
        Some(json!({"username":"New-Owner","email":" Owner@Example.org "})),
    )
    .await?;
    assert_eq!(response.status, StatusCode::OK);
    let answer = response.json();
    assert_eq!(answer["id"], current["id"]);
    assert_eq!(answer["login"], "new-owner");
    assert_eq!(answer["username"], "new-owner");
    assert_eq!(answer["email"], "owner@example.org");

    assert_eq!(
        request(&http, "GET", "/api/v1/user", Some(&owner), None)
            .await?
            .json(),
        answer
    );
    for url in [
        "/api/users/OLD-OWNER".to_owned(),
        "/api/v1/users/new-owner".to_owned(),
        format!(
            "/api/user/{}",
            answer["id"].as_str().context("stable account id")?
        ),
    ] {
        let lookup = request(&http, "GET", &url, None, None).await?;
        assert_eq!(lookup.status, StatusCode::OK, "{url}");
        assert_eq!(lookup.json()["id"], current["id"]);
        assert!(lookup.json().get("email").is_none());
    }
    let old_web = request(&http, "GET", &format!("/old-owner/{id}"), None, None).await?;
    assert_eq!(old_web.status, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(old_web.headers[header::LOCATION], format!("/gists/{id}"));
    let json_alias = request(&http, "GET", &format!("/old-owner/{id}.json"), None, None).await?;
    assert_eq!(json_alias.json()["owner"], "new-owner");
    let list = request(
        &http,
        "GET",
        "/api/users/old-owner/gists?per_page=1",
        None,
        None,
    )
    .await?;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.json()[0]["id"], id);
    let latest = request(
        &http,
        "GET",
        &format!("/api/v1/gists/{id}/commits"),
        None,
        None,
    )
    .await?
    .json();
    let sha = latest[0]["version"].as_str().context("commit SHA")?;
    let revision = request(&http, "GET", &format!("/api/gists/{id}/{sha}"), None, None).await?;
    assert_eq!(revision.status, StatusCode::OK);
    assert_eq!(revision.json()["id"], id);

    let steal = request(
        &http,
        "PATCH",
        "/api/user",
        Some(&guest),
        Some(json!({"username":"old-owner"})),
    )
    .await?;
    assert_eq!(steal.status, StatusCode::CONFLICT);
    let clear = request(
        &http,
        "PATCH",
        "/api/user",
        Some(&owner),
        Some(json!({"email":""})),
    )
    .await?;
    assert_eq!(clear.json()["login"], "new-owner");
    assert_eq!(clear.json()["email"], "");
    Ok(())
}

#[tokio::test]
async fn legacy_names_survive_migration_and_competing_renames() -> anyhow::Result<()> {
    let (root, app) = fixture().await?;
    let http = crate::router(app.clone());
    let first = register(&http, "legacy-first").await?;
    let second = register(&http, "legacy-second").await?;
    let id = create_gist(&http, &first, "public").await?;
    create_gist(&http, &second, "public").await?;
    app.db
        .execute_unprepared("DROP TABLE account_names")
        .await?;
    app.db
        .execute_unprepared("DELETE FROM nibble_schema_versions WHERE version > 6")
        .await?;
    app.db
        .execute_unprepared(
            "INSERT INTO nibble_schema_versions (version, applied_at) VALUES (6, 'fixture')",
        )
        .await?;
    drop(http);
    drop(app);

    let config = root.path().join("config.yml");
    let app = App::new(Config::load(Some(&config))?).await?;
    let left = crate::router(app.clone());
    let right = crate::router(App::new(Config::load(Some(&config))?).await?);
    let responses = tokio::try_join!(
        request(
            &left,
            "PATCH",
            "/api/user",
            Some(&first),
            Some(json!({"username":"same-name"}))
        ),
        request(
            &right,
            "PATCH",
            "/api/v1/user",
            Some(&second),
            Some(json!({"username":"same-name"}))
        ),
    )?;
    let mut statuses = [responses.0.status, responses.1.status];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
    let owner = request(&left, "GET", "/api/v1/user", Some(&first), None)
        .await?
        .json();
    let old_alias = request(&right, "GET", "/api/users/legacy-first", None, None)
        .await?
        .json();
    assert_eq!(old_alias["id"], owner["id"]);

    let (renamed, previous) = if responses.0.status == StatusCode::OK {
        (&first, "legacy-first")
    } else {
        (&second, "legacy-second")
    };
    let duplicate = request(
        &right,
        "POST",
        "/api/auth/register",
        None,
        Some(json!({"username":previous,"password":format!("test-{}", uuid::Uuid::new_v4())})),
    )
    .await?;
    assert_eq!(duplicate.status, StatusCode::CONFLICT);
    app.db
        .execute_unprepared("DELETE FROM nibble_schema_versions WHERE version = 7")
        .await?;
    crate::db::migrate(&app.db).await?;
    let account = request(&left, "GET", &format!("/api/users/{previous}"), None, None)
        .await?
        .json();
    assert_eq!(account["username"], "same-name");
    assert_eq!(
        request(&left, "GET", &format!("/legacy-first/{id}"), None, None)
            .await?
            .status,
        StatusCode::TEMPORARY_REDIRECT
    );
    let reclaimed = request(
        &right,
        "PATCH",
        "/api/user",
        Some(renamed),
        Some(json!({"username":previous})),
    )
    .await?;
    assert_eq!(reclaimed.status, StatusCode::OK);
    assert_eq!(reclaimed.json()["username"], previous);
    Ok(())
}
