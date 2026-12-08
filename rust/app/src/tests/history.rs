use super::*;

#[tokio::test]
async fn revision_setting_migrates_and_allows_only_the_current_snapshot() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app.clone());
    let owner = register(&http, "history-owner").await?;
    let visitor = register(&http, "history-visitor").await?;
    let mut input = gist("public", "History option", "old version\n");
    input["slug"] = json!("history-gate");
    let reply = request(&http, "POST", "/api/gists", Some(&owner), Some(input)).await?;
    reply.check(StatusCode::CREATED);
    let initial = reply.json()?;
    let id = initial["id"].as_str().unwrap();
    let old = initial["revision"].as_str().unwrap();
    let path = format!("/api/gists/{id}");

    app.db
        .execute_unprepared("ALTER TABLE gists DROP COLUMN history_enabled")
        .await?;
    app.db
        .execute_unprepared("UPDATE nibble_schema_versions SET version = 9 WHERE version = (SELECT MAX(version) FROM nibble_schema_versions)")
        .await?;
    db::migrate(&app.db).await?;
    let migrated = request(&http, "GET", &path, None, None).await?;
    migrated.check(StatusCode::OK);
    assert_eq!(migrated.json()?["history_enabled"], true);

    let setting = format!("{path}/history");
    for (cookie, status) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some(visitor.as_str()), StatusCode::NOT_FOUND),
        (Some(owner.as_str()), StatusCode::OK),
        (Some(owner.as_str()), StatusCode::OK),
    ] {
        request(
            &http,
            "PUT",
            &setting,
            cookie,
            Some(json!({"enabled": false})),
        )
        .await?
        .check(status);
    }
    let mut edit = gist("public", "History option", "current version\n");
    edit["version"] = initial["version"].clone();
    edit["revision"] = initial["revision"].clone();
    let reply = request(&http, "PATCH", &path, Some(&owner), Some(edit)).await?;
    reply.check(StatusCode::OK);
    let latest = reply.json()?;
    let head = latest["revision"].as_str().unwrap();
    assert_ne!(head, old);
    assert_eq!(latest["history_enabled"], false);

    for url in [
        format!("{path}/commits"),
        format!("/api/v1/gists/{id}/commits"),
    ] {
        let reply = request(&http, "GET", &url, None, None).await?;
        reply.check(StatusCode::OK);
        assert_eq!(reply.json()?, json!([]));
    }
    let reply = request(&http, "GET", &format!("/api/v1/gists/{id}"), None, None).await?;
    reply.check(StatusCode::OK);
    assert_eq!(reply.json()?["commits"], json!([]));

    for url in [
        format!("{path}/revisions/{old}"),
        format!("{path}/revisions/{head}/diff"),
        format!("{path}/raw/main.rs?revision={old}"),
        format!("{path}/files/{old}/main.rs"),
        format!("{path}/archive?revision={old}"),
        format!("/api/v1/gists/{id}/{old}"),
        format!("/api/v1/gists/{id}/files/{old}/main.rs"),
        format!("/history-owner/history-gate/rev/{old}"),
        "/history-owner/history-gate/revisions".into(),
    ] {
        request(&http, "GET", &url, None, None)
            .await?
            .check(StatusCode::NOT_FOUND);
    }
    let raw = request(
        &http,
        "GET",
        &format!("{path}/raw/main.rs?revision={}", &head[..8]),
        None,
        None,
    )
    .await?;
    raw.check(StatusCode::OK);
    assert_eq!(raw.body, b"current version\n");

    let fork = request(
        &http,
        "POST",
        &format!("{path}/forks"),
        Some(&visitor),
        None,
    )
    .await?;
    fork.check(StatusCode::CREATED);
    let fork = fork.json()?;
    let fork_id = fork["id"].as_str().unwrap();
    assert_eq!(fork["files"], latest["files"]);
    assert_eq!(app.git.history(fork_id)?.len(), 1);
    assert!(app.git.read(fork_id, Some(old), "main.rs").is_err());
    assert_eq!(app.git.history(id)?.len(), 2);

    request(
        &http,
        "PUT",
        &setting,
        Some(&owner),
        Some(json!({"enabled": true})),
    )
    .await?
    .check(StatusCode::OK);
    let revision = request(&http, "GET", &format!("{path}/revisions/{old}"), None, None).await?;
    revision.check(StatusCode::OK);
    assert_eq!(revision.json()?["files"]["main.rs"], "old version\n");
    Ok(())
}
