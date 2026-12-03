//! Tests use a fresh SQLite database unless `NIBBLE_DB_URI` names a disposable database.

use std::{collections::HashMap, path::Path, sync::Arc};

use axum::{
    Form, Json, Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chrono::{Duration, Utc};
use openidconnect::{
    AccessToken, Audience, EmptyAdditionalClaims, EndUserEmail, EndUserUsername, IssuerUrl, Nonce,
    PrivateSigningKey, StandardClaims, SubjectIdentifier,
    core::{CoreEdDsaPrivateSigningKey, CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm},
};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DbBackend, EntityTrait, PaginatorTrait, Set,
    TransactionTrait,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, task::JoinHandle};
use tower::ServiceExt;
use url::Url;

use crate::{App, config::Config, db, invite::invitation, router};

const REGISTER: &str = "/api/auth/oauth/register";
const EXTERNAL_URL: &str = "http://nibble.test";

struct MockProvider {
    origin: String,
    server: JoinHandle<()>,
}

impl MockProvider {
    async fn start() -> anyhow::Result<Self> {
        #[derive(Deserialize)]
        struct Exchange {
            code: u64,
            code_verifier: String,
        }

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let provider = Router::new()
            .merge(oidc_provider(&origin)?)
            .route(
                "/login/oauth/access_token",
                post(async |Form(input): Form<Exchange>| {
                    assert_eq!(input.code_verifier.len(), 43);
                    Json(json!({"access_token": input.code.to_string()}))
                }),
            )
            .route(
                "/api/v1/user",
                get(async |headers: HeaderMap| {
                    let id = headers[header::AUTHORIZATION]
                        .to_str()
                        .unwrap()
                        .strip_prefix("Bearer ")
                        .unwrap()
                        .parse::<u64>()
                        .unwrap();
                    Json(json!({
                        "id": id, "login": format!("remote-{id}"), "name": "Provider Name",
                        "email": "contact@example.test"
                    }))
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
        Ok(Self { origin, server })
    }
}

fn oidc_provider(origin: &str) -> anyhow::Result<Router> {
    // PKCS#8 prefix for an Ed25519 seed. This fixed test seed keeps the fixture self-contained.
    let mut der = vec![
        0x30, 0x2e, 0x02, 0x01, 0, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
    ];
    der.extend_from_slice(&[42; 32]);
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der)
    );
    let key = Arc::new(
        CoreEdDsaPrivateSigningKey::from_ed25519_pem(&pem, None).map_err(anyhow::Error::msg)?,
    );
    let jwks = json!({"keys": [key.as_verification_key()]});
    let metadata = json!({
        "issuer": origin,
        "authorization_endpoint": format!("{origin}/authorize"),
        "token_endpoint": format!("{origin}/token"),
        "jwks_uri": format!("{origin}/jwks"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["EdDSA"],
        "token_endpoint_auth_methods_supported": ["client_secret_post"],
    });
    let issuer = IssuerUrl::new(origin.into())?;
    Ok(Router::new()
        .route("/.well-known/openid-configuration", get(async move || Json(metadata)))
        .route("/jwks", get(async move || Json(jwks)))
        .route("/token", post(async move |Form(input): Form<HashMap<String, String>>| {
            let mut code = input["code"].split('.');
            let subject = code.next().unwrap();
            let nonce = code.next().unwrap();
            let challenge = code.next().unwrap();
            let actual = URL_SAFE_NO_PAD.encode(Sha256::digest(input["code_verifier"].as_bytes()));
            if challenge != actual {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"}))).into_response();
            }
            let now = Utc::now();
            let access_token = AccessToken::new("mock-access-token".into());
            let token = CoreIdToken::new(
                CoreIdTokenClaims::new(
                    issuer.clone(), vec![Audience::new("test-client".into())], now + Duration::minutes(5), now,
                    StandardClaims::new(SubjectIdentifier::new(subject.into()))
                        .set_preferred_username(Some(EndUserUsername::new("oidc-user".into())))
                        .set_email(Some(EndUserEmail::new("oidc@example.test".into()))),
                    EmptyAdditionalClaims {},
                ).set_nonce(Some(Nonce::new(nonce.into()))),
                key.as_ref(), CoreJwsSigningAlgorithm::EdDsa, Some(&access_token), None,
            ).expect("sign a test identity");
            Json(json!({"id_token": token.to_string(), "access_token": access_token.secret(), "token_type": "Bearer"})).into_response()
        })))
}

impl Drop for MockProvider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn app(root: &Path, provider: &MockProvider) -> anyhow::Result<App> {
    let config = root.join("config.yml");
    std::fs::write(
        &config,
        serde_yaml::to_string(&json!({
            "data-dir": root,
            "external-url": EXTERNAL_URL,
            "ssh.git-enabled": "disabled",
            "disable-signup": true,
            "gitea.client-key": "test-client",
            "gitea.secret": "test-client-key",
            "gitea.url": provider.origin,
            "oidc.client-key": "test-client",
            "oidc.secret": "test-client-key",
            "oidc.discovery-url": format!("{}/.well-known/openid-configuration", provider.origin),
        }))?,
    )?;
    App::new(Config::load(Some(&config))?).await
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn check(&self, status: StatusCode) {
        assert_eq!(
            self.status,
            status,
            "{}",
            String::from_utf8_lossy(&self.body)
        );
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("JSON response")
    }

    fn cookie(&self, name: &str) -> Option<&str> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .find_map(|line| {
                let (cookie, _) = line.to_str().ok()?.split_once(';')?;
                let (key, _) = cookie.split_once('=')?;
                (name == key).then_some(cookie)
            })
    }
}

async fn send(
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
        request = request
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, EXTERNAL_URL);
        Body::from(serde_json::to_vec(&payload)?)
    } else {
        Body::empty()
    };
    let (response, body) = router
        .clone()
        .oneshot(request.body(body)?)
        .await?
        .into_parts();
    Ok(Reply {
        status: response.status,
        headers: response.headers,
        body: to_bytes(body, 8192).await?.to_vec(),
    })
}

async fn provision_admin(router: &Router) -> anyhow::Result<String> {
    let reply = send(
        router,
        "POST",
        "/api/auth/register",
        None,
        Some(json!({"username": "owner", "password": "test account credential"})),
    )
    .await?;
    reply.check(StatusCode::OK);
    Ok(reply.cookie("nibble_session").unwrap().to_owned())
}

async fn set_signup(router: &Router, admin: &str, open: bool) -> anyhow::Result<()> {
    send(
        router,
        "PUT",
        "/api/admin/registration",
        Some(admin),
        Some(json!({"open": open})),
    )
    .await?
    .check(StatusCode::OK);
    Ok(())
}

async fn invite(router: &Router, admin: &str) -> anyhow::Result<(String, String)> {
    let reply = send(
        router,
        "POST",
        "/api/admin/invitations",
        Some(admin),
        Some(json!({"max_uses": 1})),
    )
    .await?;
    reply.check(StatusCode::CREATED);
    let data = reply.json();
    Ok((
        data["id"].as_str().unwrap().into(),
        data["code"].as_str().unwrap().into(),
    ))
}

async fn uses(app: &App, id: &str) -> anyhow::Result<i64> {
    Ok(invitation::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .unwrap()
        .uses)
}

async fn oauth_callback(
    router: &Router,
    remote: u64,
    invitation: Option<&str>,
) -> anyhow::Result<Reply> {
    let (reply, url) = if let Some(invitation) = invitation {
        let reply = send(
            router,
            "POST",
            "/api/auth/oauth/gitea/begin",
            None,
            Some(json!({"invite": invitation})),
        )
        .await?;
        reply.check(StatusCode::OK);
        let url = reply.json()["authorization_url"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            !url.contains(invitation),
            "the provider must not receive the invitation"
        );
        (reply, Url::parse(&url)?)
    } else {
        let reply = send(router, "GET", "/oauth/gitea", None, None).await?;
        reply.check(StatusCode::SEE_OTHER);
        let url = Url::parse(reply.headers[header::LOCATION].to_str()?)?;
        (reply, url)
    };
    let state = url
        .query_pairs()
        .find(|(name, _)| name == "state")
        .unwrap()
        .1;
    let callback = format!("/oauth/gitea/callback?code={remote}&state={state}");
    send(
        router,
        "GET",
        &callback,
        reply.cookie("nibble_oauth_state"),
        None,
    )
    .await
}

fn pending_signup(reply: &Reply) -> &str {
    reply.check(StatusCode::SEE_OTHER);
    assert_eq!(reply.headers[header::LOCATION], "/signup?oauth=register");
    assert_eq!(reply.cookie("nibble_session"), None);
    reply
        .cookie("nibble_oauth_signup")
        .expect("pending registration cookie")
}

async fn confirm(router: &Router, pending: Option<&str>, username: &str) -> anyhow::Result<Reply> {
    send(
        router,
        "POST",
        REGISTER,
        pending,
        Some(json!({"username": username, "email": "confirmed@example.test"})),
    )
    .await
}

#[tokio::test]
async fn oauth_invitation_authorizes_only_verified_first_registration() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let provider = MockProvider::start().await?;
    let app = app(root.path(), &provider).await?;
    let router = router(app.clone());
    let admin = provision_admin(&router).await?;

    let denied = oauth_callback(&router, 101, None).await?;
    denied.check(StatusCode::SEE_OTHER);
    assert_eq!(
        denied.headers[header::LOCATION],
        "/signin?oauth=signup-unavailable"
    );
    assert_eq!(denied.cookie("nibble_oauth_signup"), None);
    confirm(&router, None, "unverified")
        .await?
        .check(StatusCode::UNAUTHORIZED);

    let (id, code) = invite(&router, &admin).await?;
    let forged = format!("{id}.{}", "A".repeat(43));
    let denied = oauth_callback(&router, 101, Some(&forged)).await?;
    denied.check(StatusCode::SEE_OTHER);
    assert_eq!(
        denied.headers[header::LOCATION],
        "/signin?oauth=signup-unavailable"
    );
    let accepted = oauth_callback(&router, 101, Some(&code)).await?;
    let pending = pending_signup(&accepted);
    let form = send(&router, "GET", REGISTER, Some(pending), None).await?;
    form.check(StatusCode::OK);
    assert_eq!(
        form.json(),
        json!({"username": "remote-101", "email": "contact@example.test"})
    );
    assert_eq!(uses(&app, &id).await?, 0);
    assert_eq!(db::oauth_identity::Entity::find().count(&app.db).await?, 0);
    let cross_site = router
        .clone()
        .oneshot(
            Request::post(REGISTER)
                .header(header::COOKIE, pending)
                .header(header::ORIGIN, "https://other.example.test")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"username":"cross-site"}"#))?,
        )
        .await?;
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);
    let (unused_id, unused_code) = invite(&router, &admin).await?;
    let duplicate = oauth_callback(&router, 101, Some(&unused_code)).await?;
    let duplicate_pending = pending_signup(&duplicate);

    confirm(&router, Some(pending), "owner")
        .await?
        .check(StatusCode::CONFLICT);
    assert_eq!(
        uses(&app, &id).await?,
        0,
        "a username conflict must roll back the redemption"
    );
    let registered = confirm(&router, Some(pending), "Agreed-Name").await?;
    registered.check(StatusCode::OK);
    let user = registered.json();
    assert_eq!(user["username"], "agreed-name");
    assert_eq!(user["email"], "confirmed@example.test");
    assert_eq!(user["display_name"], "Provider Name");
    assert_eq!(uses(&app, &id).await?, 1);
    let session = send(
        &router,
        "GET",
        "/api/session",
        registered.cookie("nibble_session"),
        None,
    )
    .await?;
    assert_eq!(session.json()["user"], user);
    confirm(&router, Some(pending), "replayed")
        .await?
        .check(StatusCode::UNAUTHORIZED);
    let duplicate = confirm(&router, Some(duplicate_pending), "second-username").await?;
    duplicate.check(StatusCode::CONFLICT);
    assert_eq!(duplicate.cookie("nibble_session"), None);

    set_signup(&router, &admin, false).await?;
    for invitation in [None, Some(unused_code.as_str()), Some(code.as_str())] {
        let linked = oauth_callback(&router, 101, invitation).await?;
        linked.check(StatusCode::SEE_OTHER);
        assert_eq!(linked.headers[header::LOCATION], "/");
        assert_eq!(linked.cookie("nibble_oauth_signup"), None);
        let session = send(
            &router,
            "GET",
            "/api/session",
            linked.cookie("nibble_session"),
            None,
        )
        .await?;
        assert_eq!(session.json()["user"], user);
    }
    assert_eq!(
        uses(&app, &unused_id).await?,
        0,
        "sign-in leaves invitations untouched"
    );
    assert_eq!(db::account::Entity::find().count(&app.db).await?, 2);
    assert_eq!(db::oauth_identity::Entity::find().count(&app.db).await?, 1);
    Ok(())
}

#[tokio::test]
async fn oauth_final_registration_waits_for_override_to_commit() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let provider = MockProvider::start().await?;
    let first = app(root.path(), &provider).await?;
    let second = app(root.path(), &provider).await?;
    let first_router = router(first.clone());
    let second_router = router(second);
    let admin = provision_admin(&first_router).await?;
    set_signup(&first_router, &admin, true).await?;
    let (id, code) = invite(&first_router, &admin).await?;
    let public = oauth_callback(&second_router, 201, None).await?;
    let invited = oauth_callback(&second_router, 202, Some(&code)).await?;
    let public_pending = pending_signup(&public);
    let invited_pending = pending_signup(&invited);
    send(&second_router, "GET", REGISTER, Some(invited_pending), None)
        .await?
        .check(StatusCode::OK);

    let tx = first.db.begin().await?;
    crate::auth::registration::set_open(&tx, false).await?;
    let submission = confirm(&second_router, Some(invited_pending), "invited-account");
    tokio::pin!(submission);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut submission)
            .await
            .is_err()
    );
    tx.commit().await?;
    let denied = submission.await?;
    denied.check(StatusCode::FORBIDDEN);
    assert_eq!(denied.cookie("nibble_session"), None);
    send(&second_router, "GET", REGISTER, Some(invited_pending), None)
        .await?
        .check(StatusCode::FORBIDDEN);
    confirm(&second_router, Some(public_pending), "public-account")
        .await?
        .check(StatusCode::FORBIDDEN);
    let denied = oauth_callback(&second_router, 203, Some(&code)).await?;
    denied.check(StatusCode::SEE_OTHER);
    assert_eq!(
        denied.headers[header::LOCATION],
        "/signin?oauth=signup-unavailable"
    );
    assert_eq!(denied.cookie("nibble_oauth_signup"), None);
    assert_eq!(uses(&first, &id).await?, 0);
    assert_eq!(db::account::Entity::find().count(&first.db).await?, 1);
    assert_eq!(
        db::oauth_identity::Entity::find().count(&first.db).await?,
        0
    );
    assert_eq!(db::session::Entity::find().count(&first.db).await?, 1);

    set_signup(&first_router, &admin, true).await?;
    confirm(&second_router, Some(invited_pending), "invited-account")
        .await?
        .check(StatusCode::OK);
    assert_eq!(uses(&first, &id).await?, 1);
    Ok(())
}

#[tokio::test]
async fn oauth_rechecks_invitation_on_form_and_registration() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let provider = MockProvider::start().await?;
    let app = app(root.path(), &provider).await?;
    let router = router(app.clone());
    let admin = provision_admin(&router).await?;
    for (remote, invalidate) in [(202, "expired"), (203, "exhausted"), (204, "revoked")] {
        let (id, code) = invite(&router, &admin).await?;
        let accepted = oauth_callback(&router, remote, Some(&code)).await?;
        let pending = pending_signup(&accepted);
        send(&router, "GET", REGISTER, Some(pending), None)
            .await?
            .check(StatusCode::OK);
        let mut model: invitation::ActiveModel = invitation::Entity::find_by_id(id.as_str())
            .one(&app.db)
            .await?
            .unwrap()
            .into();
        match invalidate {
            "expired" => model.expires_at = Set(0),
            "exhausted" => model.uses = Set(1),
            "revoked" => model.revoked_at = Set(Some(1)),
            _ => unreachable!(),
        }
        model.update(&app.db).await?;
        send(&router, "GET", REGISTER, Some(pending), None)
            .await?
            .check(StatusCode::FORBIDDEN);
        confirm(&router, Some(pending), invalidate)
            .await?
            .check(StatusCode::FORBIDDEN);
    }
    assert_eq!(db::account::Entity::find().count(&app.db).await?, 1);
    assert_eq!(db::oauth_identity::Entity::find().count(&app.db).await?, 0);
    assert_eq!(db::session::Entity::find().count(&app.db).await?, 1);

    set_signup(&router, &admin, true).await?;
    let public = oauth_callback(&router, 205, Some("invalid-invitation")).await?;
    confirm(
        &router,
        Some(pending_signup(&public)),
        "public-registration",
    )
    .await?
    .check(StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn oauth_registration_rolls_back_account_identity_and_invitation_on_session_failure()
-> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let provider = MockProvider::start().await?;
    let app = app(root.path(), &provider).await?;
    let router = router(app.clone());
    let admin = provision_admin(&router).await?;
    let (id, code) = invite(&router, &admin).await?;
    let accepted = oauth_callback(&router, 301, Some(&code)).await?;
    let pending = pending_signup(&accepted);

    let (create, drop) = match app.db.get_database_backend() {
        DbBackend::Sqlite => (
            "CREATE TRIGGER fail_session BEFORE INSERT ON sessions BEGIN SELECT RAISE(ABORT, 'test session failure'); END",
            "DROP TRIGGER fail_session",
        ),
        DbBackend::MySql => (
            "CREATE TRIGGER fail_session BEFORE INSERT ON sessions FOR EACH ROW SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'test session failure'",
            "DROP TRIGGER fail_session",
        ),
        DbBackend::Postgres => {
            app.db.execute_unprepared("CREATE FUNCTION fail_session() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'test session failure'; END; $$").await?;
            (
                "CREATE TRIGGER fail_session BEFORE INSERT ON sessions FOR EACH ROW EXECUTE FUNCTION fail_session()",
                "DROP TRIGGER fail_session ON sessions",
            )
        }
    };
    app.db.execute_unprepared(create).await?;
    let failed = confirm(&router, Some(pending), "retry-after-error").await?;
    failed.check(StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(failed.cookie("nibble_session"), None);
    assert_eq!(uses(&app, &id).await?, 0);
    assert_eq!(db::account::Entity::find().count(&app.db).await?, 1);
    assert_eq!(db::oauth_identity::Entity::find().count(&app.db).await?, 0);
    assert_eq!(db::session::Entity::find().count(&app.db).await?, 1);

    app.db.execute_unprepared(drop).await?;
    confirm(&router, Some(pending), "retry-after-error")
        .await?
        .check(StatusCode::OK);
    assert_eq!(uses(&app, &id).await?, 1);
    Ok(())
}

#[tokio::test]
async fn oauth_last_invitation_use_has_one_winner_across_app_instances() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let provider = MockProvider::start().await?;
    let first = app(root.path(), &provider).await?;
    let second = app(root.path(), &provider).await?;
    let first_router = router(first.clone());
    let second_router = router(second);
    let admin = provision_admin(&first_router).await?;
    let (id, code) = invite(&first_router, &admin).await?;
    let a = oauth_callback(&first_router, 401, Some(&code)).await?;
    let b = oauth_callback(&second_router, 402, Some(&code)).await?;
    let pending_a = pending_signup(&a);
    let pending_b = pending_signup(&b);

    let (a, b) = tokio::try_join!(
        confirm(&first_router, Some(pending_a), "racer-a"),
        confirm(&second_router, Some(pending_b), "racer-b"),
    )?;
    let (winner, loser) = if a.status == StatusCode::OK {
        (a, b)
    } else {
        (b, a)
    };
    winner.check(StatusCode::OK);
    loser.check(StatusCode::FORBIDDEN);
    assert!(winner.cookie("nibble_session").is_some());
    assert_eq!(loser.cookie("nibble_session"), None);
    assert_eq!(uses(&first, &id).await?, 1);
    assert_eq!(db::account::Entity::find().count(&first.db).await?, 2);
    assert_eq!(
        db::oauth_identity::Entity::find().count(&first.db).await?,
        1
    );
    assert_eq!(db::session::Entity::find().count(&first.db).await?, 2);

    let (id, code) = invite(&first_router, &admin).await?;
    let reply = oauth_callback(&first_router, 403, Some(&code)).await?;
    let pending = pending_signup(&reply);
    let (provider, local) = tokio::try_join!(
        confirm(&first_router, Some(pending), "oauth-racer"),
        send(
            &second_router,
            "POST",
            "/api/auth/register",
            None,
            Some(
                json!({"username": "local-racer", "password": "test account credential", "invite": code})
            )
        ),
    )?;
    if provider.status == StatusCode::OK {
        local.check(StatusCode::BAD_REQUEST);
    } else {
        provider.check(StatusCode::FORBIDDEN);
        local.check(StatusCode::OK);
    }
    assert!(provider.cookie("nibble_session").is_some() ^ local.cookie("nibble_session").is_some());
    assert_eq!(uses(&first, &id).await?, 1);
    assert_eq!(db::account::Entity::find().count(&first.db).await?, 3);
    assert_eq!(db::session::Entity::find().count(&first.db).await?, 3);
    Ok(())
}

#[derive(Clone, Copy)]
enum OidcAttempt {
    Valid,
    WrongChallenge,
    WrongNonce,
}

async fn oidc_callback(
    router: &Router,
    invite: Option<&str>,
    attempt: OidcAttempt,
) -> anyhow::Result<Reply> {
    let (reply, url) = if let Some(invite) = invite {
        let reply = send(
            router,
            "POST",
            "/api/auth/oauth/openid-connect/begin",
            None,
            Some(json!({"invite": invite})),
        )
        .await?;
        reply.check(StatusCode::OK);
        let url = reply.json()["authorization_url"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(!url.contains(invite));
        (reply, Url::parse(&url)?)
    } else {
        let reply = send(router, "GET", "/oauth/openid-connect", None, None).await?;
        reply.check(StatusCode::SEE_OTHER);
        let url = Url::parse(reply.headers[header::LOCATION].to_str()?)?;
        (reply, url)
    };
    let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(params["code_challenge_method"], "S256");
    let challenge = if matches!(attempt, OidcAttempt::WrongChallenge) {
        "different-challenge"
    } else {
        &params["code_challenge"]
    };
    let nonce = if matches!(attempt, OidcAttempt::WrongNonce) {
        "different-nonce"
    } else {
        &params["nonce"]
    };
    let callback = format!(
        "/oauth/openid-connect/callback?code=unique-subject.{nonce}.{challenge}&state={}",
        params["state"]
    );
    send(router, "GET", &callback, None, None)
        .await?
        .check(StatusCode::FORBIDDEN);
    let cookie = reply.cookie("nibble_oidc_state");
    let response = send(router, "GET", &callback, cookie, None).await?;
    send(router, "GET", &callback, cookie, None)
        .await?
        .check(StatusCode::BAD_REQUEST);
    Ok(response)
}

#[tokio::test]
async fn oidc_invitation_preserves_pkce_nonce_and_linked_sign_in() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let provider = MockProvider::start().await?;
    let app = app(root.path(), &provider).await?;
    let router = router(app.clone());
    let admin = provision_admin(&router).await?;

    let denied = oidc_callback(&router, None, OidcAttempt::Valid).await?;
    denied.check(StatusCode::SEE_OTHER);
    assert_eq!(
        denied.headers[header::LOCATION],
        "/signin?oauth=signup-unavailable"
    );
    let (id, code) = invite(&router, &admin).await?;
    for attempt in [OidcAttempt::WrongChallenge, OidcAttempt::WrongNonce] {
        let rejected = oidc_callback(&router, Some(&code), attempt).await?;
        rejected.check(StatusCode::BAD_GATEWAY);
        assert_eq!(rejected.cookie("nibble_oauth_signup"), None);
        assert_eq!(uses(&app, &id).await?, 0);
    }
    let verified = oidc_callback(&router, Some(&code), OidcAttempt::Valid).await?;
    let pending = pending_signup(&verified);
    let profile = send(&router, "GET", REGISTER, Some(pending), None).await?;
    profile.check(StatusCode::OK);
    assert_eq!(
        profile.json(),
        json!({"username": "oidc-user", "email": "oidc@example.test"})
    );
    set_signup(&router, &admin, false).await?;
    confirm(&router, Some(pending), "oidc-confirmed")
        .await?
        .check(StatusCode::FORBIDDEN);
    assert_eq!(uses(&app, &id).await?, 0);
    set_signup(&router, &admin, true).await?;
    let registered = confirm(&router, Some(pending), "oidc-confirmed").await?;
    registered.check(StatusCode::OK);
    assert_eq!(uses(&app, &id).await?, 1);

    set_signup(&router, &admin, false).await?;
    let linked = oidc_callback(&router, None, OidcAttempt::Valid).await?;
    linked.check(StatusCode::SEE_OTHER);
    assert_eq!(linked.headers[header::LOCATION], "/");
    let session = send(
        &router,
        "GET",
        "/api/session",
        linked.cookie("nibble_session"),
        None,
    )
    .await?;
    assert_eq!(session.json()["user"], registered.json());

    let session_cookie = linked.cookie("nibble_session");
    let setup = send(
        &router,
        "POST",
        "/api/settings/totp/setup",
        session_cookie,
        None,
    )
    .await?;
    setup.check(StatusCode::OK);
    let authenticator = totp_rs::TOTP::from_url(setup.json()["uri"].as_str().unwrap())?;
    let confirmation = json!({"code": authenticator.generate_current()?});
    send(
        &router,
        "POST",
        "/api/settings/totp/confirm",
        session_cookie,
        Some(confirmation),
    )
    .await?
    .check(StatusCode::OK);
    let (unused_id, unused_code) = invite(&router, &admin).await?;
    let challenge = oidc_callback(&router, Some(&unused_code), OidcAttempt::Valid).await?;
    challenge.check(StatusCode::SEE_OTHER);
    assert_eq!(challenge.headers[header::LOCATION], "/signin?mfa=totp");
    assert!(challenge.cookie("nibble_totp_pending").is_some());
    assert_eq!(challenge.cookie("nibble_session"), None);
    assert_eq!(uses(&app, &unused_id).await?, 0);
    Ok(())
}
