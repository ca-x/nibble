use std::{collections::BTreeMap, fs};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
    response::IntoResponse,
};
use sea_orm::{ActiveModelTrait, ConnectionTrait, EntityTrait, Set};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

use crate::{App, config::Config, db, gists, reconcile, router, transport};

mod ai_settings;
mod assistant;
mod contracts;
mod history;
mod identity_brand;
mod mcp;
mod search;

pub(super) async fn fixture() -> anyhow::Result<(TempDir, App)> {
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
    headers: HeaderMap,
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
    let (response, body) = router
        .clone()
        .oneshot(request.body(body)?)
        .await?
        .into_parts();
    let cookie = response
        .headers
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|line| line.split(';').next())
        .map(str::to_owned);
    let body = to_bytes(body, 4 * 1024 * 1024).await?.to_vec();
    Ok(Reply {
        status: response.status,
        headers: response.headers,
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
async fn user_discovery_accepts_an_explicit_page_with_filters() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let owner = register(&router, "page-owner").await?;
    request(
        &router,
        "POST",
        "/api/gists",
        Some(&owner),
        Some(gist("public", "Owner's snippet", "fn main() {}\n")),
    )
    .await?
    .check(StatusCode::CREATED);

    for (page, expected_count) in [(1, 1), (2, 0)] {
        let reply = request(
            &router,
            "GET",
            &format!("/api/discovery/users?q=page-owner&sort=username&order=asc&page={page}"),
            None,
            None,
        )
        .await?;
        reply.check(StatusCode::OK);
        let result = reply.json()?;
        assert_eq!(result["total"], 1);
        assert_eq!(result["users"].as_array().unwrap().len(), expected_count);
    }
    Ok(())
}

#[tokio::test]
async fn topic_discovery_counts_the_same_snippets_it_lists() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let owner = register(&router, "topic-owner").await?;
    let visitor = register(&router, "topic-visitor").await?;
    for visibility in ["public", "unlisted", "private"] {
        request(
            &router,
            "POST",
            "/api/gists",
            Some(&owner),
            Some(gist(visibility, visibility, "fn main() {}\n")),
        )
        .await?
        .check(StatusCode::CREATED);
    }

    for (cookie, count) in [
        (Some(owner.as_str()), 3),
        (Some(visitor.as_str()), 1),
        (None, 1),
    ] {
        let directory = request(&router, "GET", "/api/discovery/topics", cookie, None).await?;
        directory.check(StatusCode::OK);
        assert_eq!(
            directory.json()?["topics"],
            json!([{"topic": "rust", "count": count}])
        );
        let detail = request(
            &router,
            "GET",
            "/api/gists?scope=topics&topic=rust",
            cookie,
            None,
        )
        .await?;
        detail.check(StatusCode::OK);
        assert_eq!(detail.json()?["total"], count);
    }
    Ok(())
}

#[tokio::test]
async fn session_reports_gist_write_for_the_current_scope() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let guest = request(&router, "GET", "/api/session", None, None).await?;
    guest.check(StatusCode::OK);
    assert_eq!(guest.json()?["gist_write"], false);

    let cookie = register(&router, "session-scope").await?;
    let session = request(&router, "GET", "/api/session", Some(&cookie), None).await?;
    session.check(StatusCode::OK);
    assert_eq!(session.json()?["gist_write"], true);

    for (scope, can_write) in [("read", false), ("write", true), ("all", true)] {
        let token = request(
            &router,
            "POST",
            "/api/settings/tokens",
            Some(&cookie),
            Some(json!({"name": scope, "scope": scope})),
        )
        .await?;
        token.check(StatusCode::CREATED);
        let token = token.json()?;
        let response = router
            .clone()
            .oneshot(
                Request::get("/api/session")
                    .header(header::COOKIE, &cookie)
                    .header(
                        header::AUTHORIZATION,
                        format!("Bearer {}", token["token"].as_str().unwrap()),
                    )
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let session: Value = serde_json::from_slice(&to_bytes(response.into_body(), 8192).await?)?;
        assert_eq!(session["user"]["username"], "session-scope");
        assert_eq!(session["gist_write"], can_write, "scope {scope}");
    }
    Ok(())
}

#[tokio::test]
async fn administrator_registration_override_takes_precedence_across_instances()
-> anyhow::Result<()> {
    let (root, app) = fixture().await?;
    let first = router(app.clone());
    let mut config = Config::load(Some(&root.path().join("config.yml")))?;
    config.registration_open = false;
    let second = router(App::new(config).await?);
    let admin = register(&second, "admin").await?;
    let member = register(&first, "member").await?;
    let settings = "/api/admin/registration";
    let registration = "/api/auth/register";
    let invitations = "/api/admin/invitations";
    let code = request(
        &first,
        "POST",
        invitations,
        Some(&admin),
        Some(json!({"max_uses": 1})),
    )
    .await?;
    code.check(StatusCode::CREATED);
    let invite = code.json()?;
    let invited = json!({"username": "invited", "password": "fixture-passphrase-only", "invite": invite["code"]});

    let defaults = request(
        &second,
        "PUT",
        settings,
        Some(&admin),
        Some(json!({"require_login": false})),
    )
    .await?;
    defaults.check(StatusCode::OK);
    assert_eq!(defaults.json()?["registration_policy"], "invitation_only");
    request(
        &first,
        "PUT",
        settings,
        Some(&member),
        Some(json!({"open": false})),
    )
    .await?
    .check(StatusCode::FORBIDDEN);
    request(
        &first,
        "PUT",
        settings,
        Some(&admin),
        Some(json!({"open": false})),
    )
    .await?
    .check(StatusCode::OK);
    let denied = request(&second, "POST", registration, None, Some(invited.clone())).await?;
    denied.check(StatusCode::FORBIDDEN);
    assert!(denied.cookie.is_none());
    let state = request(&second, "GET", "/api/session", None, None)
        .await?
        .json()?;
    assert_eq!(state["registration_policy"], "closed");
    assert_eq!(state["registration_open"], false);
    let rows = request(&second, "GET", invitations, Some(&admin), None)
        .await?
        .json()?;
    assert_eq!(rows[0]["id"], invite["id"]);
    assert_eq!(rows[0]["uses"], 0);

    let login = request(
        &second,
        "POST",
        "/api/auth/login",
        None,
        Some(json!({"username": "member", "password": "fixture-passphrase-only"})),
    )
    .await?;
    login.check(StatusCode::OK);
    assert!(login.cookie.is_some());
    request(
        &second,
        "PUT",
        settings,
        Some(&admin),
        Some(json!({"require_login": true})),
    )
    .await?
    .check(StatusCode::OK);
    let state = request(&first, "GET", "/api/session", None, None)
        .await?
        .json()?;
    assert_eq!(state["registration_policy"], "closed");
    assert_eq!(state["require_login"], true);

    request(
        &first,
        "PUT",
        settings,
        Some(&admin),
        Some(json!({"open": true})),
    )
    .await?
    .check(StatusCode::OK);
    let mut config = Config::load(Some(&root.path().join("config.yml")))?;
    config.registration_open = false;
    let restarted = router(App::new(config).await?);
    register(&restarted, "public-account").await?;
    request(&restarted, "POST", registration, None, Some(invited))
        .await?
        .check(StatusCode::OK);
    let rows = request(&first, "GET", invitations, Some(&admin), None)
        .await?
        .json()?;
    assert_eq!(rows[0]["uses"], 1);
    Ok(())
}

#[tokio::test]
async fn registration_override_controls_new_gateway_accounts() -> anyhow::Result<()> {
    let (root, _) = fixture().await?;
    let mut config = Config::load(Some(&root.path().join("config.yml")))?;
    config.registration_open = false;
    let gateway_key = "test gateway credential";
    config.lazycat_trust_key = Some(gateway_key.into());
    let router = router(App::new(config).await?);
    let admin = register(&router, "admin").await?;
    let gateway_session = |uid: &str| {
        router.clone().oneshot(
            Request::get("/api/session")
                .header("x-nibble-lazycat-token", gateway_key)
                .header("x-nibble-lazycat-uid", uid)
                .body(Body::empty())
                .unwrap(),
        )
    };

    let linked: Value = serde_json::from_slice(
        &to_bytes(gateway_session("existing").await?.into_body(), 8192).await?,
    )?;
    assert!(linked["user"]["id"].as_str().is_some());
    request(
        &router,
        "PUT",
        "/api/admin/registration",
        Some(&admin),
        Some(json!({"open": false})),
    )
    .await?
    .check(StatusCode::OK);
    for (uid, user) in [("existing", &linked["user"]), ("new", &Value::Null)] {
        let response = gateway_session(uid).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let state: Value = serde_json::from_slice(&to_bytes(response.into_body(), 8192).await?)?;
        assert_eq!(&state["user"], user);
    }
    Ok(())
}

#[tokio::test]
async fn invitation_registration_is_atomic_and_requires_a_usable_code() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app.clone());
    let admin = register(&router, "admin").await?;
    let member = register(&router, "member").await?;
    let code_path = "/api/admin/invitations";
    let registration_path = "/api/auth/register";
    request(&router, "GET", code_path, Some(&member), None)
        .await?
        .check(StatusCode::FORBIDDEN);
    db::setting::Entity::insert(db::setting::ActiveModel {
        key: Set("registration_open".into()),
        value: Set(false),
    })
    .exec(&app.db)
    .await?;
    let session = request(&router, "GET", "/api/session", None, None)
        .await?
        .json()?;
    assert_eq!(session["registration_policy"], "invitation_only");

    let credentials =
        |username: &str| json!({"username": username, "password": "fixture-passphrase-only"});
    request(
        &router,
        "POST",
        registration_path,
        None,
        Some(credentials("closed")),
    )
    .await?
    .check(StatusCode::FORBIDDEN);
    let reply = request(
        &router,
        "POST",
        code_path,
        Some(&admin),
        Some(json!({"max_uses":1})),
    )
    .await?;
    reply.check(StatusCode::CREATED);
    let invite = reply.json()?;
    let id = invite["id"].as_str().unwrap();
    let code = invite["code"].clone();
    let with_code = |username: &str| {
        let mut values = credentials(username);
        values["invite"] = code.clone();
        values
    };

    request(
        &router,
        "POST",
        registration_path,
        None,
        Some(with_code("member")),
    )
    .await?
    .check(StatusCode::CONFLICT);
    use crate::invite::invitation;
    let used = invitation::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .unwrap()
        .uses;
    assert_eq!(
        used, 0,
        "a failed account insert must roll back the redemption"
    );

    let (a, b) = tokio::try_join!(
        request(
            &router,
            "POST",
            registration_path,
            None,
            Some(with_code("invited-a"))
        ),
        request(
            &router,
            "POST",
            registration_path,
            None,
            Some(with_code("invited-b"))
        ),
    )?;
    let result = [a.status, b.status];
    assert!(result.contains(&StatusCode::OK) && result.contains(&StatusCode::BAD_REQUEST));
    let row = invitation::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .unwrap();
    assert_eq!(row.uses, 1);
    assert!(a.cookie.is_some() ^ b.cookie.is_some());

    let unlimited = request(
        &router,
        "POST",
        code_path,
        Some(&admin),
        Some(json!({"max_uses":0})),
    )
    .await?
    .json()?;
    let path = format!("{code_path}/{}", unlimited["id"].as_str().unwrap());
    let listed = request(&router, "GET", code_path, Some(&admin), None).await?;
    assert_eq!(listed.headers[header::CACHE_CONTROL], "private, no-store");
    assert!(
        listed
            .json()?
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["code"] == unlimited["code"])
    );
    request(&router, "DELETE", &path, Some(&admin), None)
        .await?
        .check(StatusCode::NO_CONTENT);
    let mut revoked = credentials("revoked");
    revoked["invite"] = unlimited["code"].clone();
    request(&router, "POST", registration_path, None, Some(revoked))
        .await?
        .check(StatusCode::BAD_REQUEST);
    let listed = request(&router, "GET", code_path, Some(&admin), None)
        .await?
        .json()?;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["code"].is_null())
    );
    Ok(())
}

#[tokio::test]
async fn profile_renames_atomically_and_named_creation_keeps_old_links() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app.clone());
    let owner = register(&router, "old_owner").await?;
    register(&router, "taken").await?;
    let before = request(&router, "GET", "/api/session", Some(&owner), None)
        .await?
        .json()?;
    let before = &before["user"];
    let settings = "/api/settings/account";
    request(
        &router,
        "PATCH",
        settings,
        Some(&owner),
        Some(json!({"username":"taken", "email":"wrong@example.test", "display_name":"wrong"})),
    )
    .await?
    .check(StatusCode::CONFLICT);
    let unchanged = request(&router, "GET", "/api/session", Some(&owner), None)
        .await?
        .json()?;
    assert_eq!(&unchanged["user"], before);

    let edit =
        json!({"visibility":"unlisted", "slug":"Demo-URL", "files":{"main.rs":"fn main() {}\n"}});
    let created = request(
        &router,
        "POST",
        "/api/gists",
        Some(&owner),
        Some(edit.clone()),
    )
    .await?;
    created.check(StatusCode::CREATED);
    let created = created.json()?;
    let id = created["id"].as_str().unwrap();
    assert_eq!(created["named_path"], "/gists/by-name/old_owner/demo-url");
    assert_eq!(created["title"], "main.rs");
    let duplicate = request(&router, "POST", "/api/gists", Some(&owner), Some(edit)).await?;
    duplicate.check(StatusCode::CONFLICT);
    assert_eq!(db::gist::Entity::find().all(&app.db).await?.len(), 1);

    let after = request(&router, "PATCH", settings, Some(&owner), Some(json!({"username":"New-Owner", "display_name":"Display name", "email":"profile@example.test"}))).await?;
    after.check(StatusCode::OK);
    let after = after.json()?;
    assert_eq!(after["username"], "new-owner");
    assert_eq!(after["id"], before["id"]);
    assert_eq!(after["email"], "profile@example.test");
    for name in ["old_owner", "new-owner"] {
        let redirect = request(
            &router,
            "GET",
            &format!("/gists/by-name/{name}/demo-url"),
            None,
            None,
        )
        .await?;
        redirect.check(StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(redirect.headers[header::LOCATION], format!("/gists/{id}"));
        request(
            &router,
            "GET",
            &format!("/git/{name}/demo-url.git/info/refs?service=git-upload-pack"),
            None,
            None,
        )
        .await?
        .check(StatusCode::OK);
    }
    Ok(())
}

#[tokio::test]
async fn native_plugin_catalog_controls_rutis_and_restores_after_restart() -> anyhow::Result<()> {
    let (root, app) = fixture().await?;
    let routes = router(app.clone());
    let admin = register(&routes, "plugin-admin").await?;
    let member = register(&routes, "plugin-member").await?;
    let catalog = "/api/admin/plugins";
    let path = "/api/admin/plugins/github-gist";
    let status = "/api/github";
    let config = json!({"action":"configure","enabled":true,"client_id":"sample-client-id"});
    for (method, uri, payload) in [("GET", catalog, None), ("PUT", path, Some(config.clone()))] {
        request(&routes, method, uri, Some(&member), payload)
            .await?
            .check(StatusCode::FORBIDDEN);
    }
    let listed = request(&routes, "GET", catalog, Some(&admin), None)
        .await?
        .json()?;
    assert_eq!(listed[0]["category"], "sync");
    assert_eq!(listed[0]["version"], "0.1.0");
    assert_eq!(listed[0]["installed"], false);
    request(&routes, "PUT", path, Some(&admin), Some(config.clone()))
        .await?
        .check(StatusCode::BAD_REQUEST);

    let installed = request(
        &routes,
        "PUT",
        path,
        Some(&admin),
        Some(json!({"action":"install"})),
    )
    .await?
    .json()?;
    assert_eq!(installed["installed"], true);
    assert!(app.plugins.github().is_none());
    request(&routes, "PUT", path, Some(&admin), Some(config))
        .await?
        .check(StatusCode::OK);
    assert!(app.plugins.github().is_some());
    let repeated = request(
        &routes,
        "PUT",
        path,
        Some(&admin),
        Some(json!({"action":"install"})),
    )
    .await?
    .json()?;
    assert_eq!(repeated["enabled"], true);
    assert_eq!(
        request(&routes, "GET", status, Some(&member), None)
            .await?
            .json()?["enabled"],
        true
    );
    app.plugins.shutdown().await?;

    let restarted = App::new(Config::load(Some(&root.path().join("config.yml")))?).await?;
    restarted.plugins.refresh(&restarted).await?;
    assert!(restarted.plugins.github().is_some());
    let routes = router(restarted.clone());
    request(
        &routes,
        "PUT",
        path,
        Some(&admin),
        Some(json!({"action":"uninstall"})),
    )
    .await?
    .check(StatusCode::OK);
    assert!(restarted.plugins.github().is_none());
    let session = request(&routes, "GET", "/api/session", Some(&member), None)
        .await?
        .json()?;
    assert_eq!(session["enabled_plugins"], json!([]));
    assert_eq!(session["build"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(session["build"]["repository"], env!("CARGO_PKG_REPOSITORY"));
    request(&routes, "POST", "/api/github/sync", Some(&member), None)
        .await?
        .check(StatusCode::BAD_REQUEST);
    restarted.plugins.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn schema_seven_keeps_existing_pull_preferences() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    // Recreate the schema-7 shape with a scheduled pull and no installation record.
    for statement in [
        "DROP TABLE github_settings",
        "ALTER TABLE github_connections DROP COLUMN auto_push",
        "DELETE FROM nibble_schema_versions",
        "INSERT INTO nibble_schema_versions (version, applied_at) VALUES (7, '2026-12-03T00:00:00.000Z')",
        "INSERT INTO github_connections (account_id, github_user_id, username, credential, auto_pull, interval_minutes) VALUES ('old', '1', 'remote', 'fixture', TRUE, 15)",
    ] {
        app.db.execute_unprepared(statement).await?;
    }
    db::migrate(&app.db).await?;
    db::migrate(&app.db).await?;
    let connection = db::github_account::Entity::find_by_id("old")
        .one(&app.db)
        .await?
        .unwrap();
    assert!(connection.auto_pull);
    assert!(!connection.auto_push);
    assert_eq!(connection.interval_minutes, 15);
    assert!(!crate::github::configured(&app).await?);
    Ok(())
}

#[tokio::test]
async fn list_batches_keep_counts_names_and_viewer_state_separate() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app.clone());
    let alice = register(&router, "alice").await?;
    let bob = register(&router, "bob").await?;
    let created = request(
        &router,
        "POST",
        "/api/gists",
        Some(&alice),
        Some(gist("public", "Original", "fn main() {}")),
    )
    .await?
    .json()?;
    let id = created["id"].as_str().unwrap();
    let original = db::gist::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .unwrap();
    db::github_link::ActiveModel {
        account_id: Set(original.owner_id),
        github_user_id: Set("12".into()),
        github_id: Set("external".into()),
        gist_id: Set(id.to_owned()),
        local_digest: Set(String::new()),
        remote_digest: Set(String::new()),
    }
    .insert(&app.db)
    .await?;
    request(
        &router,
        "PUT",
        &format!("/api/gists/{id}/star"),
        Some(&bob),
        None,
    )
    .await?
    .check(StatusCode::OK);
    let fork = request(
        &router,
        "POST",
        &format!("/api/gists/{id}/forks"),
        Some(&bob),
        None,
    )
    .await?
    .json()?;
    let copy_id = fork["id"].as_str().unwrap();
    for (viewer, starred, github) in [
        (Some(alice.as_str()), false, json!("external")),
        (Some(bob.as_str()), true, Value::Null),
        (None, false, Value::Null),
    ] {
        let list = request(
            &router,
            "GET",
            "/api/gists?scope=public&topic=rust",
            viewer,
            None,
        )
        .await?
        .json()?;
        assert_eq!(list["total"], 2);
        let items = list["gists"].as_array().unwrap();
        let source = items.iter().find(|g| g["id"] == id).unwrap();
        let copy = items.iter().find(|g| g["id"] == copy_id).unwrap();
        assert_eq!(source["owner"], "alice");
        assert_eq!(source["clone_url"], created["clone_url"]);
        assert_eq!(source["stars"], 1);
        assert_eq!(source["forks"], 1);
        assert_eq!(source["starred"], starred);
        assert_eq!(source["github_id"], github);
        assert_eq!(copy["owner"], "bob");
        assert_eq!(copy["clone_url"], fork["clone_url"]);
        assert_eq!(copy["stars"], 0);
        assert_eq!(copy["forks"], 0);
        assert_eq!(copy["starred"], false);
        assert_eq!(copy["github_id"], Value::Null);
    }
    let mut hidden: db::gist::ActiveModel = db::gist::Entity::find_by_id(copy_id)
        .one(&app.db)
        .await?
        .unwrap()
        .into();
    hidden.visibility = Set("private".into());
    hidden.update(&app.db).await?;
    let public = request(&router, "GET", "/api/gists?scope=public", None, None)
        .await?
        .json()?;
    assert_eq!(public["total"], 1);
    assert_eq!(public["gists"][0]["forks"], 0);
    Ok(())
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
    reconcile(&restarted).await?;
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

#[tokio::test]
async fn restart_preserves_a_confirmed_git_push_when_a_web_edit_conflicts() -> anyhow::Result<()> {
    let (root, app) = fixture().await?;
    let http = router(app.clone());
    let cookie = register(&http, "library").await?;
    let first = request(
        &http,
        "POST",
        "/api/gists",
        Some(&cookie),
        Some(gist("public", "Old title", "old")),
    )
    .await?;
    first.check(StatusCode::CREATED);
    let first = first.json()?;
    let id = first["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing id"))?;
    let parent = first["revision"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing revision"))?;
    let original = db::gist::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing metadata"))?;
    let context = transport::push_context(&original);
    let mut edit: gists::Edit = serde_json::from_value(gist("public", "Web title", "web"))?;
    edit.revision = Some(parent.into());
    let mut intent = db::gist::ActiveModel::from(original);
    intent.pending = Set(Some(
        json!({"edit": edit, "author": "library", "fork": null}),
    ));
    intent.update(&app.db).await?;

    let files = BTreeMap::from([("main.rs".to_owned(), "git".to_owned())]);
    let revision = app
        .git
        .commit_at(id, parent, &files, "library", "Git push")?;
    let journal = root
        .path()
        .join("repos/.push-options")
        .join(id)
        .join("request-test");
    fs::create_dir_all(&journal)?;
    fs::write(journal.join("context.json"), serde_json::to_vec(&context)?)?;
    fs::write(
        journal.join("options"),
        b"url=renamed\0title=Git title\0visibility=private\0",
    )?;
    let ref_update = format!("{parent} {revision} refs/heads/main\n");
    fs::write(journal.join("requested"), &ref_update)?;
    fs::write(journal.join("accepted"), ref_update)?;
    drop(http);
    drop(app);

    let config = root.path().join("config.yml");
    let restarted = App::new(Config::load(Some(&config))?).await?;
    assert_eq!(reconcile(&restarted).await?, 1);
    assert!(!journal.exists());
    let http = router(restarted.clone());
    let alias = "/gists/by-name/library/renamed?file=main.rs";
    let anonymous = request(&http, "GET", alias, None, None).await?;
    anonymous.check(StatusCode::NOT_FOUND);
    assert!(!anonymous.headers.contains_key(header::LOCATION));
    let own = request(&http, "GET", alias, Some(&cookie), None).await?;
    own.check(StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        own.headers[header::LOCATION],
        format!("/gists/{id}?file=main.rs")
    );
    assert_eq!(own.headers[header::CACHE_CONTROL], "private, no-store");
    let detail = request(
        &http,
        "GET",
        &format!("/api/gists/{id}"),
        Some(&cookie),
        None,
    )
    .await?;
    detail.check(StatusCode::OK);
    let detail = detail.json()?;
    assert_eq!(detail["title"], "Git title");
    assert_eq!(detail["revision"], revision);
    assert_eq!(detail["files"]["main.rs"], "git");
    assert!(
        detail["clone_url"]
            .as_str()
            .is_some_and(|url| url.ends_with("/library/renamed.git"))
    );
    Ok(())
}

#[tokio::test]
async fn upgrades_the_git_name_schema_without_changing_existing_ids() -> anyhow::Result<()> {
    let (root, app) = fixture().await?;
    let http = router(app.clone());
    let cookie = register(&http, "alice").await?;
    let created = request(
        &http,
        "POST",
        "/api/gists",
        Some(&cookie),
        Some(gist("public", "Older gist", "old")),
    )
    .await?;
    created.check(StatusCode::CREATED);
    let existing = created.json()?;
    let id = existing["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing id"))?;
    app.db.execute_unprepared("DROP TABLE git_names").await?;
    app.db
        .execute_unprepared("DELETE FROM nibble_schema_versions WHERE version >= 3")
        .await?;
    app.db
        .execute_unprepared(
            "INSERT INTO nibble_schema_versions (version, applied_at) VALUES (3, 'fixture')",
        )
        .await?;
    drop(http);
    drop(app);

    let restarted = App::new(Config::load(Some(&root.path().join("config.yml")))?).await?;
    db::migrate(&restarted.db).await?;
    let http = router(restarted);
    let alias = request(&http, "GET", &format!("/alice/{id}"), None, None).await?;
    alias.check(StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(alias.headers[header::LOCATION], format!("/gists/{id}"));
    let migrated = request(&http, "GET", &format!("/api/gists/{id}"), None, None).await?;
    migrated.check(StatusCode::OK);
    let migrated = migrated.json()?;
    assert_eq!(migrated["id"], existing["id"]);
    assert_eq!(migrated["revision"], existing["revision"]);
    assert_eq!(migrated["files"], existing["files"]);
    assert_eq!(migrated["clone_url"], existing["clone_url"]);
    Ok(())
}

#[tokio::test]
async fn upgrades_legacy_comments_and_rejects_a_stale_edit_across_instances()
-> crate::error::Result<()> {
    let (root, app) = fixture().await?;
    let http = router(app.clone());
    let cookie = register(&http, "alice").await?;
    let created = request(
        &http,
        "POST",
        "/api/gists",
        Some(&cookie),
        Some(gist("public", "Old comments", "hello")),
    )
    .await?;
    created.check(StatusCode::CREATED);
    let created = created.json()?;
    let id = created["id"].as_str().unwrap();
    let endpoint = format!("/api/gists/{id}/comments");
    let comment = request(
        &http,
        "POST",
        &endpoint,
        Some(&cookie),
        Some(json!({"body": "Old body"})),
    )
    .await?;
    comment.check(StatusCode::CREATED);
    let comment = comment.json()?;
    let comment_id = comment["id"].as_str().unwrap();
    app.db
        .execute_unprepared("ALTER TABLE comments DROP COLUMN updated_at")
        .await?;
    app.db
        .execute_unprepared("DELETE FROM nibble_schema_versions WHERE version >= 5")
        .await?;
    app.db
        .execute_unprepared(
            "INSERT INTO nibble_schema_versions (version, applied_at) VALUES (5, 'fixture')",
        )
        .await?;
    drop(http);
    drop(app);

    let config = root.path().join("config.yml");
    let restarted = App::new(Config::load(Some(&config))?).await?;
    // A committed DDL change can outlive a crash before the version is recorded.
    restarted
        .db
        .execute_unprepared("DELETE FROM nibble_schema_versions WHERE version >= 6")
        .await?;
    db::migrate(&restarted.db).await?;
    let second = App::new(Config::load(Some(&config))?).await?;
    let http = router(restarted.clone());
    let endpoint = format!("{endpoint}/{comment_id}");
    let restored = request(&http, "GET", &endpoint, None, None).await?;
    restored.check(StatusCode::OK);
    let restored = restored.json()?;
    assert_eq!(restored["body"], "Old body");
    assert_eq!(restored["created_at"], comment["created_at"]);
    assert_eq!(restored["updated_at"], restored["created_at"]);
    let first = gists::find_comment(&restarted, id, comment_id).await?;
    let stale = gists::find_comment(&second, id, comment_id).await?;
    assert!(first.updated_at.is_none());
    let (first, second_edit) = tokio::join!(
        gists::update_comment(&restarted, first, "First edit".into()),
        gists::update_comment(&second, stale, "Second edit".into()),
    );
    let winning = match (first, second_edit) {
        (Ok(row), Err(error)) | (Err(error), Ok(row)) => {
            assert_eq!(error.into_response().status(), StatusCode::CONFLICT);
            row
        }
        pair => panic!("expected exactly one concurrent edit, got {pair:?}"),
    };
    let restored = request(&http, "GET", &endpoint, None, None).await?.json()?;
    assert_eq!(restored["body"], winning.body);
    assert_eq!(restored["updated_at"], winning.updated_at.unwrap());
    assert!(restored["updated_at"].as_str() > restored["created_at"].as_str());
    Ok(())
}
