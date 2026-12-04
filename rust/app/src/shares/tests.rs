use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
};
use chrono::Utc;
use sea_orm::{ActiveModelTrait, EntityTrait, Set};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt;

use super::{format_expiry, store::share};
use crate::{App, auth, config::Config, db, router, tests::fixture};

const VIEWER_PASSWORD: &str = "test share viewer";

#[derive(Default)]
pub(super) struct VerificationGate {
    pub(super) arrived: Notify,
    pub(super) resume: Notify,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn expect(self, status: StatusCode) -> Self {
        assert_eq!(self.status, status);
        self
    }

    fn json(&self) -> Result<Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }

    fn cookie(&self) -> Result<String> {
        Ok(self
            .headers
            .get(header::SET_COOKIE)
            .context("set-cookie missing")?
            .to_str()?
            .split(';')
            .next()
            .context("cookie missing")?
            .to_owned())
    }

    fn private_headers(&self) {
        assert_eq!(self.headers[header::CACHE_CONTROL], "private, no-store");
        assert_eq!(self.headers[header::REFERRER_POLICY], "no-referrer");
        assert!(
            self.headers["x-robots-tag"]
                .to_str()
                .unwrap()
                .contains("noindex")
        );
    }
}

async fn send(
    router: &Router,
    method: &str,
    url: &str,
    cookie: Option<&str>,
    body: Option<Value>,
    extra: Option<(&str, &str)>,
) -> Result<Reply> {
    let mut request = Request::builder().method(method).uri(url);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    if let Some((name, value)) = extra {
        request = request.header(name, value);
    }
    let body = if let Some(body) = body {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&body)?)
    } else {
        Body::empty()
    };
    let (parts, body) = router
        .clone()
        .oneshot(request.body(body)?)
        .await?
        .into_parts();
    Ok(Reply {
        status: parts.status,
        headers: parts.headers,
        body: to_bytes(body, 4 * 1024 * 1024).await?.to_vec(),
    })
}

async fn request(
    router: &Router,
    method: &str,
    url: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> Result<Reply> {
    send(router, method, url, cookie, body, None).await
}

async fn register(router: &Router, username: &str) -> Result<String> {
    request(
        router,
        "POST",
        "/api/auth/register",
        None,
        Some(json!({"username": username, "password": "test owner credential"})),
    )
    .await?
    .expect(StatusCode::OK)
    .cookie()
}

fn gist_body(visibility: &str, title: &str, contents: &str) -> Value {
    json!({"visibility": visibility, "title": title, "description": title, "files": {"main.rs": contents}})
}

async fn gist(router: &Router, owner: &str, visibility: &str) -> Result<Value> {
    request(
        router,
        "POST",
        "/api/gists",
        Some(owner),
        Some(gist_body(
            visibility,
            "Original private title",
            "original private content",
        )),
    )
    .await?
    .expect(StatusCode::CREATED)
    .json()
}

struct Link {
    id: String,
    token: String,
    url: String,
    version: String,
}

impl Link {
    fn owner_path(&self) -> String {
        format!("/api/settings/shares/{}", self.id)
    }

    fn visitor_path(&self) -> String {
        format!("/api/web-shares/{}/open", self.id)
    }

    fn body(&self, password: Option<&str>) -> Value {
        json!({"token": self.token, "password": password})
    }

    async fn open(
        &self,
        router: &Router,
        cookie: Option<&str>,
        password: Option<&str>,
    ) -> Result<Reply> {
        request(
            router,
            "POST",
            &self.visitor_path(),
            cookie,
            Some(self.body(password)),
        )
        .await
    }

    async fn patch(
        &self,
        router: &Router,
        owner: &str,
        expires_at: Option<String>,
        password: Value,
    ) -> Result<Reply> {
        request(
            router,
            "PATCH",
            &self.owner_path(),
            Some(owner),
            Some(json!({"version": self.version, "expires_at": expires_at, "password": password})),
        )
        .await
    }
}

async fn share(router: &Router, cookie: &str, gist_id: &str, payload: Value) -> Result<Link> {
    let response = request(
        router,
        "POST",
        &format!("/api/gists/{gist_id}/shares"),
        Some(cookie),
        Some(payload),
    )
    .await?
    .expect(StatusCode::CREATED);
    response.private_headers();
    let body = response.json()?;
    let id = body["share"]["id"].as_str().context("share id")?.to_owned();
    let version = body["share"]["version"]
        .as_str()
        .context("share version")?
        .to_owned();
    let url = body["url"].as_str().context("share URL")?.to_owned();
    let (page, token) = url.split_once('#').context("missing fragment")?;
    assert_eq!(page, format!("/share/{id}"));
    assert_eq!(token.len(), 43);
    Ok(Link {
        id,
        token: token.to_owned(),
        url,
        version,
    })
}

#[tokio::test]
async fn protected_snapshot_is_pinned_and_grant_stays_in_the_browser_route() -> Result<()> {
    let (root, app) = fixture().await?;
    let routes = router(app.clone());
    let admin = register(&routes, "share-admin").await?;
    let owner = register(&routes, "share-owner").await?;
    let initial = gist(&routes, &owner, "private").await?;
    let gist_id = initial["id"].as_str().context("gist id")?;
    let link = share(
        &routes,
        &owner,
        gist_id,
        json!({"password": VIEWER_PASSWORD}),
    )
    .await?;
    let second = share(&routes, &owner, gist_id, json!({})).await?;
    assert_ne!(link.token, second.token);

    for (method, path) in [
        ("POST", format!("/api/gists/{gist_id}/shares")),
        ("POST", format!("{}/url", link.owner_path())),
        ("DELETE", link.owner_path()),
    ] {
        let body = (method == "POST" && path.ends_with("/shares")).then(|| json!({}));
        request(&routes, method, &path, Some(&admin), body)
            .await?
            .expect(StatusCode::NOT_FOUND);
    }
    assert_eq!(
        request(&routes, "GET", "/api/settings/shares", Some(&admin), None)
            .await?
            .expect(StatusCode::OK)
            .json()?,
        json!([])
    );
    request(&routes, "GET", "/api/settings/shares", None, None)
        .await?
        .expect(StatusCode::UNAUTHORIZED);

    let pat = request(
        &routes,
        "POST",
        "/api/settings/tokens",
        Some(&owner),
        Some(json!({"name": "Fixture", "scope": "all"})),
    )
    .await?
    .expect(StatusCode::CREATED)
    .json()?;
    let bearer = format!("Bearer {}", pat["token"].as_str().context("access token")?);
    send(
        &routes,
        "GET",
        "/api/settings/shares",
        None,
        None,
        Some(("authorization", &bearer)),
    )
    .await?
    .expect(StatusCode::FORBIDDEN);
    let list = request(&routes, "GET", "/api/settings/shares", Some(&owner), None)
        .await?
        .expect(StatusCode::OK);
    list.private_headers();
    let listed = list.json()?;
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("url").is_none()
                && row.get("token").is_none()
                && row.get("password_hash").is_none())
    );
    let stored = share::Entity::find_by_id(&link.id)
        .one(&app.db)
        .await?
        .context("share row")?;
    assert_eq!(stored.token_digest, auth::digest(&link.token));
    assert!(!stored.token_seal.contains(&link.token));
    assert!(
        stored
            .password_hash
            .is_some_and(|hash| hash.starts_with("$argon2id$"))
    );

    db::setting::ActiveModel {
        key: Set("require_login".into()),
        value: Set(true),
    }
    .insert(&app.db)
    .await?;
    let challenge = link
        .open(&routes, None, None)
        .await?
        .expect(StatusCode::UNAUTHORIZED);
    challenge.private_headers();
    assert_eq!(challenge.json()?["code"], "password_required");
    assert!(!std::str::from_utf8(&challenge.body)?.contains("Original"));
    assert!(!challenge.headers.contains_key(header::SET_COOKIE));
    send(
        &routes,
        "POST",
        &link.visitor_path(),
        None,
        Some(link.body(Some(VIEWER_PASSWORD))),
        Some(("sec-fetch-site", "cross-site")),
    )
    .await?
    .expect(StatusCode::FORBIDDEN)
    .private_headers();
    let guest = link
        .open(&routes, None, Some(VIEWER_PASSWORD))
        .await?
        .expect(StatusCode::OK);
    guest.private_headers();
    let browser_cookie = guest.cookie()?;
    let set_cookie = guest.headers[header::SET_COOKIE].to_str()?;
    assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"));
    assert!(set_cookie.contains(&format!("Path={}", link.visitor_path())));
    for original in [
        format!("/api/gists/{gist_id}"),
        format!("/api/gists/{gist_id}/raw/main.rs"),
        format!("/api/gists/{gist_id}/archive"),
        format!("/api/v1/gists/{gist_id}"),
        format!("/git/share-owner/{gist_id}.git/info/refs?service=git-upload-pack"),
        format!("/git/share-owner/{gist_id}.git/info/refs?service=git-receive-pack"),
    ] {
        let anonymous = request(&routes, "GET", &original, None, None).await?;
        let as_guest = request(&routes, "GET", &original, Some(&browser_cookie), None).await?;
        assert!(!anonymous.status.is_success());
        assert_eq!(as_guest.status, anonymous.status, "{original}");
    }
    assert!(
        crate::transport::access(
            &app,
            None,
            "share-owner",
            gist_id,
            crate::git::GitService::UploadPack
        )
        .await
        .is_err()
    );
    request(
        &routes,
        "POST",
        &link.visitor_path(),
        Some(&browser_cookie),
        Some(json!({"token": second.token})),
    )
    .await?
    .expect(StatusCode::NOT_FOUND);
    second
        .open(&routes, None, None)
        .await?
        .expect(StatusCode::OK);

    let document_path = link.url.split_once('#').unwrap().0;
    let document = request(&routes, "GET", document_path, None, None).await?;
    assert_eq!(
        document.status,
        if cfg!(nibble_web) {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        }
    );
    document.private_headers();
    assert!(
        document.headers["content-security-policy"]
            .to_str()?
            .contains("frame-ancestors 'none'")
    );
    assert!(!std::str::from_utf8(&document.body)?.contains("Original private"));

    request(
        &routes,
        "PATCH",
        &format!("/api/gists/{gist_id}"),
        Some(&owner),
        Some(gist_body("private", "Current title", "current content")),
    )
    .await?
    .expect(StatusCode::OK);
    let restarted = router(App::new(Config::load(Some(&root.path().join("config.yml")))?).await?);
    let pinned = link
        .open(&restarted, Some(&browser_cookie), None)
        .await?
        .expect(StatusCode::OK)
        .json()?;
    assert_eq!(pinned["revision"], initial["revision"]);
    assert_eq!(pinned["title"], "Original private title");
    assert_eq!(pinned["files"]["main.rs"], "original private content");
    for enabled in [false, true] {
        request(
            &restarted,
            "PUT",
            &format!("/api/gists/{gist_id}/history"),
            Some(&owner),
            Some(json!({"enabled": enabled})),
        )
        .await?
        .expect(StatusCode::OK);
        link.open(&restarted, Some(&browser_cookie), None)
            .await?
            .expect(if enabled {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            });
    }
    let recovered = request(
        &restarted,
        "POST",
        &format!("{}/url", link.owner_path()),
        Some(&owner),
        None,
    )
    .await?
    .expect(StatusCode::OK);
    recovered.private_headers();
    assert_eq!(recovered.json()?["url"], link.url);
    Ok(())
}

#[tokio::test]
async fn in_flight_unlock_fails_after_settings_change_and_revocation() -> Result<()> {
    let (_root, app) = fixture().await?;
    let routes = router(app.clone());
    let owner = register(&routes, "race-owner").await?;
    let gist = gist(&routes, &owner, "private").await?;
    let gist_id = gist["id"].as_str().context("gist id")?;
    let mut link = share(
        &routes,
        &owner,
        gist_id,
        json!({"password": VIEWER_PASSWORD}),
    )
    .await?;
    let unlocked = link
        .open(&routes, None, Some(VIEWER_PASSWORD))
        .await?
        .expect(StatusCode::OK)
        .cookie()?;

    for revoke in [false, true] {
        let gate = Arc::new(VerificationGate::default());
        *app.shares.before_final_check.lock().await = Some(gate.clone());
        let viewer_routes = routes.clone();
        let url = link.visitor_path();
        let body = link.body(Some(VIEWER_PASSWORD));
        let task =
            tokio::spawn(
                async move { request(&viewer_routes, "POST", &url, None, Some(body)).await },
            );
        tokio::time::timeout(Duration::from_secs(20), gate.arrived.notified()).await?;
        if revoke {
            request(&routes, "DELETE", &link.owner_path(), Some(&owner), None)
                .await?
                .expect(StatusCode::NO_CONTENT);
        } else {
            let futures = format_expiry(Utc::now().timestamp() + 600);
            let changed = link
                .patch(&routes, &owner, futures, json!({"action":"keep"}))
                .await?
                .expect(StatusCode::OK)
                .json()?;
            let version = changed["version"].as_str().context("new version")?;
            assert_ne!(version, link.version);
            link.patch(&routes, &owner, None, json!({"action":"keep"}))
                .await?
                .expect(StatusCode::CONFLICT);
            link.version = version.to_owned();
        }
        *app.shares.before_final_check.lock().await = None;
        gate.resume.notify_one();
        let rejected = tokio::time::timeout(Duration::from_secs(20), task)
            .await???
            .expect(StatusCode::NOT_FOUND);
        rejected.private_headers();
        assert!(!rejected.headers.contains_key(header::SET_COOKIE));
        assert!(!std::str::from_utf8(&rejected.body)?.contains("Original private"));
        let expected = if revoke {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::UNAUTHORIZED
        };
        link.open(&routes, Some(&unlocked), None)
            .await?
            .expect(expected);
    }
    assert!(
        share::Entity::find_by_id(&link.id)
            .one(&app.db)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn share_policy_changes_expiry_and_account_erasure_are_enforced() -> Result<()> {
    let (_root, app) = fixture().await?;
    let routes = router(app.clone());
    register(&routes, "fixture-admin").await?;
    let owner = register(&routes, "lifecycle-owner").await?;
    let result = gist(&routes, &owner, "private").await?;
    let gist_id = result["id"].as_str().context("gist id")?;
    let gist_path = format!("/api/gists/{gist_id}");
    let create_path = format!("{gist_path}/shares");

    for (change, restore) in [
        (
            gist_body("public", "Published", "current"),
            gist_body("private", "Reopened", "next"),
        ),
        (
            {
                let mut input = gist_body("private", "Archived", "current");
                input["archived"] = json!(true);
                input
            },
            {
                let mut input = gist_body("private", "Unarchived", "next");
                input["archived"] = json!(false);
                input
            },
        ),
    ] {
        let link = share(&routes, &owner, gist_id, json!({})).await?;
        request(&routes, "PATCH", &gist_path, Some(&owner), Some(change))
            .await?
            .expect(StatusCode::OK);
        request(&routes, "POST", &create_path, Some(&owner), Some(json!({})))
            .await?
            .expect(StatusCode::NOT_FOUND);
        request(&routes, "PATCH", &gist_path, Some(&owner), Some(restore))
            .await?
            .expect(StatusCode::OK);
        link.open(&routes, None, None)
            .await?
            .expect(StatusCode::NOT_FOUND);
        assert!(
            share::Entity::find_by_id(&link.id)
                .one(&app.db)
                .await?
                .is_none()
        );
    }

    let mut link = share(
        &routes,
        &owner,
        gist_id,
        json!({"password": VIEWER_PASSWORD}),
    )
    .await?;
    let old_cookie = link
        .open(&routes, None, Some(VIEWER_PASSWORD))
        .await?
        .expect(StatusCode::OK)
        .cookie()?;
    let changed = link
        .patch(
            &routes,
            &owner,
            None,
            json!({"action":"set", "value":"new test share credential"}),
        )
        .await?
        .expect(StatusCode::OK)
        .json()?;
    link.version = changed["version"]
        .as_str()
        .context("new version")?
        .to_owned();
    link.open(&routes, Some(&old_cookie), None)
        .await?
        .expect(StatusCode::UNAUTHORIZED);
    link.open(&routes, None, Some(VIEWER_PASSWORD))
        .await?
        .expect(StatusCode::FORBIDDEN);
    link.open(&routes, None, Some("new test share credential"))
        .await?
        .expect(StatusCode::OK);
    link.patch(&routes, &owner, None, json!({"action":"clear"}))
        .await?
        .expect(StatusCode::OK);
    link.open(&routes, None, None).await?.expect(StatusCode::OK);

    let expiring = share(
        &routes,
        &owner,
        gist_id,
        json!({"expires_at": format_expiry(Utc::now().timestamp() + 60)}),
    )
    .await?;
    let stored = share::Entity::find_by_id(&expiring.id)
        .one(&app.db)
        .await?
        .context("share row")?;
    let mut expired = share::ActiveModel::from(stored);
    expired.expires_at = Set(Some(Utc::now().timestamp() - 1));
    expired.update(&app.db).await?;
    expiring
        .open(&routes, None, None)
        .await?
        .expect(StatusCode::NOT_FOUND);
    request(
        &routes,
        "POST",
        &format!("{}/url", expiring.owner_path()),
        Some(&owner),
        None,
    )
    .await?
    .expect(StatusCode::NOT_FOUND);
    let renewed = expiring
        .patch(&routes, &owner, None, json!({"action":"keep"}))
        .await?
        .expect(StatusCode::OK)
        .json()?;
    assert_eq!(renewed["status"], "active");
    expiring
        .open(&routes, None, None)
        .await?
        .expect(StatusCode::OK);

    request(&routes, "DELETE", &gist_path, Some(&owner), None)
        .await?
        .expect(StatusCode::NO_CONTENT);
    expiring
        .open(&routes, None, None)
        .await?
        .expect(StatusCode::NOT_FOUND);
    let account_gist = gist(&routes, &owner, "private").await?;
    let account_link = share(
        &routes,
        &owner,
        account_gist["id"].as_str().context("gist id")?,
        json!({}),
    )
    .await?;
    request(
        &routes,
        "DELETE",
        "/api/settings/account",
        Some(&owner),
        Some(json!({"confirmation":"lifecycle-owner"})),
    )
    .await?
    .expect(StatusCode::NO_CONTENT);
    account_link
        .open(&routes, None, None)
        .await?
        .expect(StatusCode::NOT_FOUND);
    assert!(share::Entity::find().all(&app.db).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn attempt_limit_is_atomic_per_share_and_survives_restart() -> Result<()> {
    let (root, app) = fixture().await?;
    let routes = router(app.clone());
    let owner = register(&routes, "limit-owner").await?;
    let gist = gist(&routes, &owner, "private").await?;
    let gist_id = gist["id"].as_str().context("gist id")?;
    let link = share(
        &routes,
        &owner,
        gist_id,
        json!({"password": VIEWER_PASSWORD}),
    )
    .await?;
    let independent = share(
        &routes,
        &owner,
        gist_id,
        json!({"password": VIEWER_PASSWORD}),
    )
    .await?;
    let stored = share::Entity::find_by_id(&link.id)
        .one(&app.db)
        .await?
        .context("share row")?;
    let mut attempts = share::ActiveModel::from(stored);
    attempts.attempt_count = Set(4);
    attempts.attempt_window_end = Set(Utc::now().timestamp() + 60);
    attempts.update(&app.db).await?;

    let too_big = "x".repeat(8193);
    link.open(&routes, None, Some(&too_big))
        .await?
        .expect(StatusCode::PAYLOAD_TOO_LARGE);
    let (first, second) = tokio::join!(
        link.open(&routes, None, Some("wrong test phrase")),
        link.open(&routes, None, Some("other test phrase")),
    );
    let first = first?;
    let second = second?;
    let mut statuses = [first.status, second.status];
    statuses.sort_unstable();
    assert_eq!(
        statuses,
        [StatusCode::FORBIDDEN, StatusCode::TOO_MANY_REQUESTS]
    );
    let restarted = router(App::new(Config::load(Some(&root.path().join("config.yml")))?).await?);
    let throttled = link
        .open(&restarted, None, Some(VIEWER_PASSWORD))
        .await?
        .expect(StatusCode::TOO_MANY_REQUESTS);
    assert!(throttled.headers.contains_key(header::RETRY_AFTER));
    throttled.private_headers();
    independent
        .open(&restarted, None, Some(VIEWER_PASSWORD))
        .await?
        .expect(StatusCode::OK);
    Ok(())
}
