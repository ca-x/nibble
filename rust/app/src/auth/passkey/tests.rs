use axum::{body::Body, http::Request};
use sea_orm::{DbBackend, Statement};
use serde_json::json;
use tempfile::TempDir;
use tower::ServiceExt;

use super::*;
use crate::config::Config;

async fn fixture() -> Result<(TempDir, App)> {
    let root = tempfile::tempdir()?;
    let config = root.path().join("nibble.yml");
    let contents = serde_yaml::to_string(&json!({
        "data-dir": root.path(),
        "external-url": "https://nibble.example",
        "ssh.git-enabled": "disabled",
    }))?;
    std::fs::write(&config, contents)?;
    let app = App::new(Config::load(Some(&config))?).await?;
    Ok((root, app))
}

async fn account_session(app: &App, username: &str) -> Result<(auth::User, String)> {
    let user = auth::insert_account(&app.db, username, String::new(), false).await?;
    let cookie = auth::new_session(app, &user).await?;
    Ok((user, cookie_pair(&cookie)?.to_owned()))
}

fn cookie_pair(value: &HeaderValue) -> anyhow::Result<&str> {
    value
        .to_str()?
        .split(';')
        .next()
        .ok_or_else(|| anyhow::anyhow!("no cookie pair"))
}

async fn request(
    app: &App,
    method: &str,
    path: &str,
    cookies: &str,
    body: serde_json::Value,
) -> anyhow::Result<Response> {
    Ok(crate::router(app.clone())
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::COOKIE, cookies)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))?,
        )
        .await?)
}

#[tokio::test]
async fn enrollment_requires_the_account_that_started_it() -> Result<()> {
    let (_root, app) = fixture().await?;
    let (_, owner) = account_session(&app, "owner").await?;
    let (_, other) = account_session(&app, "other").await?;
    let begin = "/api/settings/passkeys/begin";
    assert_eq!(
        request(&app, "POST", begin, "", json!(null))
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = request(&app, "POST", begin, &owner, json!(null)).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let header = &response.headers()[header::SET_COOKIE];
    assert!(
        header
            .to_str()?
            .contains("; HttpOnly; SameSite=Lax; Max-Age=300; Secure")
    );
    let flow = cookie_pair(header)?;
    let response = request(&app, "POST", "/api/settings/passkeys/finish", &format!("{other}; {flow}"), json!({
        "credential": {"id": "", "rawId": "", "type": "public-key", "response": {"attestationObject": "", "clientDataJSON": ""}},
    })).await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(credential::Entity::find().count(&app.db).await?, 0);
    Ok(())
}

#[tokio::test]
async fn revoke_is_ownership_scoped_and_keeps_a_primary_login() -> Result<()> {
    let (_root, app) = fixture().await?;
    let (owner, session) = account_session(&app, "owner").await?;
    let (_, other) = account_session(&app, "other").await?;
    let id = credential_key(b"fixture-id");
    credential::Entity::insert(credential::ActiveModel {
        id: Set(id.clone()),
        account_id: Set(owner.id.clone()),
        name: Set("Fixture".into()),
        data: Set(json!({})),
        generation: Set(Uuid::new_v4().to_string()),
        revision: Set(0),
        created_at: Set(db::now()),
        last_used_at: Set(None),
    })
    .exec(&app.db)
    .await?;
    let path = format!("{SETTINGS}/{}", URL_SAFE_NO_PAD.encode(b"fixture-id"));
    assert_eq!(
        request(&app, "DELETE", &path, &other, json!(null))
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(&app, "DELETE", &path, &session, json!(null))
            .await?
            .status(),
        StatusCode::CONFLICT
    );
    assert!(
        credential::Entity::find_by_id(&id)
            .one(&app.db)
            .await?
            .is_some()
    );

    let account = db::account::Entity::find_by_id(owner.id)
        .one(&app.db)
        .await?
        .unwrap();
    let mut account: db::account::ActiveModel = account.into();
    account.password_hash = Set(auth::hash("fixture-credential".into()).await?);
    sea_orm::ActiveModelTrait::update(account, &app.db).await?;
    assert_eq!(
        request(&app, "DELETE", &path, &session, json!(null))
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(
        credential::Entity::find_by_id(&id)
            .one(&app.db)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn failed_session_write_restores_consumed_challenge() -> Result<()> {
    let (_root, app) = fixture().await?;
    let (user, _) = account_session(&app, "owner").await?;
    let pending = store::issue(&app, Some(&user.id), None, Ceremony::FirstFactor).await?;
    let digest = auth::digest(&pending);
    app.db.execute(Statement::from_string(DbBackend::Sqlite, "CREATE TRIGGER deny_new_session BEFORE INSERT ON sessions BEGIN SELECT RAISE(ABORT, 'fixture'); END")).await?;

    let tx = app.db.begin().await?;
    auth::lock_account(&tx, &user.id).await?;
    store::consume(&tx, &digest).await?;
    assert!(auth::new_session_on(&app, &user, &tx).await.is_err());
    tx.rollback().await?;
    assert!(store::load(&app, &digest).await?.is_some());

    app.db
        .execute_unprepared("DROP TRIGGER deny_new_session")
        .await?;
    let tx = app.db.begin().await?;
    auth::lock_account(&tx, &user.id).await?;
    store::consume(&tx, &digest).await?;
    auth::new_session_on(&app, &user, &tx).await?;
    tx.commit().await?;
    let tx = app.db.begin().await?;
    assert!(
        store::consume(&tx, &digest)
            .await
            .is_err_and(|error| error.is_unauthenticated())
    );
    Ok(())
}

#[tokio::test]
async fn upgrades_an_existing_database_and_preserves_its_sessions() -> Result<()> {
    let (root, app) = fixture().await?;
    let (_, session) = account_session(&app, "existing").await?;
    for sql in [
        "DROP TABLE webauthn_credentials",
        "DROP TABLE webauthn_challenges",
        "DELETE FROM nibble_schema_versions WHERE version >= 4",
        "INSERT INTO nibble_schema_versions (version, applied_at) VALUES (4, 'fixture')",
    ] {
        app.db.execute_unprepared(sql).await?;
    }
    drop(app);

    let restarted = App::new(Config::load(Some(&root.path().join("nibble.yml")))?).await?;
    db::migrate(&restarted.db).await?;
    let response = request(&restarted, "GET", SETTINGS, &session, json!(null)).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let response = request(
        &restarted,
        "POST",
        "/api/auth/passkey/begin",
        "",
        json!(null),
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    Ok(())
}
