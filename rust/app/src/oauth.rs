use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use axum::{
    Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sea_orm::{ActiveModelTrait, EntityTrait, Set, TransactionTrait};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use url::Url;

use crate::{
    App, auth,
    db::{self, account, oauth_identity},
    error::{Error, Result},
};

const COOKIE: &str = "nibble_oauth_state";
const MAX_AGE: u64 = 600;

pub(crate) struct Provider {
    pub(crate) name: String,
    pub(crate) label: String,
    client_id: String,
    secret: String,
    authorize: Url,
    access_token: Url,
    user: Url,
    scope: &'static str,
    pkce: bool,
}

pub(crate) fn providers(value: impl Fn(&str) -> Option<String>) -> anyhow::Result<Vec<Provider>> {
    let mut result = Vec::new();
    for (name, default_label, default_root, authorize, access_token, user, scope, pkce) in [
        (
            "github",
            "GitHub",
            "https://github.com",
            "/login/oauth/authorize",
            "/login/oauth/access_token",
            "https://api.github.com/user",
            "read:user",
            true,
        ),
        (
            "gitlab",
            "GitLab",
            "https://gitlab.com",
            "/oauth/authorize",
            "/oauth/token",
            "/api/v4/user",
            "read_user",
            true,
        ),
        (
            "gitea",
            "Gitea",
            "https://gitea.com",
            "/login/oauth/authorize",
            "/login/oauth/access_token",
            "/api/v1/user",
            "read:user",
            true,
        ),
    ] {
        let (id, secret) = (
            value(&format!("{name}.client-key")),
            value(&format!("{name}.secret")),
        );
        let (Some(client_id), Some(secret)) = (id, secret) else {
            continue;
        };
        let root = value(&format!("{name}.url")).unwrap_or_else(|| default_root.into());
        let parsed = Url::parse(&root)?;
        anyhow::ensure!(
            matches!(parsed.scheme(), "https" | "http")
                && parsed.has_host()
                && parsed.username().is_empty()
                && parsed.query().is_none()
                && parsed.fragment().is_none(),
            "invalid OAuth provider URL"
        );
        let join = |path: &str| -> anyhow::Result<Url> {
            Ok(if path.starts_with("https://") {
                Url::parse(path)?
            } else {
                Url::parse(&format!("{}{path}", root.trim_end_matches('/')))?
            })
        };
        result.push(Provider {
            name: name.into(),
            label: value(&format!("{name}.name")).unwrap_or_else(|| default_label.into()),
            client_id,
            secret,
            authorize: join(authorize)?,
            access_token: join(access_token)?,
            user: join(user)?,
            scope,
            pkce,
        });
    }
    Ok(result)
}

#[derive(Default)]
pub(crate) struct Flows(Mutex<HashMap<String, Flow>>);

struct Flow {
    name: String,
    verifier: String,
    expires: Instant,
}

#[derive(Serialize)]
pub(crate) struct Link<'a> {
    name: &'a str,
    label: &'a str,
}

pub(crate) fn links(app: &App) -> Vec<Link<'_>> {
    if app.config.external_url.is_none() {
        return Vec::new();
    }
    let oauth = app.config.oauth_providers.iter().map(|p| Link {
        name: &p.name,
        label: &p.label,
    });
    let oidc = app.config.oidc_provider.iter().map(|p| Link {
        name: p.name,
        label: &p.label,
    });
    oauth.chain(oidc).collect()
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/oauth/{name}", get(begin))
        .route("/oauth/{name}/callback", get(finish))
}

fn provider<'a>(app: &'a App, name: &str) -> Result<(&'a Provider, String)> {
    let provider = app
        .config
        .oauth_providers
        .iter()
        .find(|item| item.name == name)
        .ok_or_else(Error::missing)?;
    let origin = app
        .config
        .external_url
        .as_ref()
        .ok_or_else(|| Error::bad("Set an external URL before enabling OAuth sign-in"))?;
    let callback = format!(
        "{}/oauth/{name}/callback",
        origin.origin().ascii_serialization()
    );
    Ok((provider, callback))
}

fn state_cookie(app: &App, token: &str, age: u64) -> Result<HeaderValue> {
    let secure = if app
        .config
        .external_url
        .as_ref()
        .is_some_and(|url| url.scheme() == "https")
    {
        "; Secure"
    } else {
        ""
    };
    Ok(HeaderValue::from_str(&format!(
        "{COOKIE}={token}; Path=/oauth; HttpOnly; SameSite=Lax; Max-Age={age}{secure}"
    ))?)
}

async fn begin(State(app): State<App>, Path(name): Path<String>) -> Result<Response> {
    let (provider, callback) = provider(&app, &name)?;
    let state = auth::random_secret();
    let verifier = auth::random_secret();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = provider.authorize.clone();
    url.query_pairs_mut()
        .append_pair("client_id", &provider.client_id)
        .append_pair("redirect_uri", &callback)
        .append_pair("response_type", "code")
        .append_pair("scope", provider.scope)
        .append_pair("state", &state);
    if provider.pkce {
        url.query_pairs_mut()
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
    }
    let now = Instant::now();
    let mut flows = app.oauth.0.lock().await;
    flows.retain(|_, value| value.expires > now);
    if flows.len() >= 2000 {
        return Err(Error::bad("Too many sign-in attempts. Try again later."));
    }
    flows.insert(
        auth::digest(&state),
        Flow {
            name,
            verifier,
            expires: now + Duration::from_secs(MAX_AGE),
        },
    );
    Ok((
        [(header::SET_COOKIE, state_cookie(&app, &state, MAX_AGE)?)],
        Redirect::to(url.as_str()),
    )
        .into_response())
}

#[derive(Deserialize)]
struct Callback {
    code: Option<String>,
    state: Option<String>,
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
}

#[derive(Deserialize)]
struct RemoteUser {
    id: u64,
    #[serde(default, alias = "username")]
    login: String,
    name: Option<String>,
}

async fn finish(
    State(app): State<App>,
    Path(name): Path<String>,
    Query(input): Query<Callback>,
    headers: HeaderMap,
) -> Result<Response> {
    use subtle::ConstantTimeEq;
    let (provider, callback) = provider(&app, &name)?;
    let state = input
        .state
        .ok_or_else(|| Error::bad("OAuth authorization was cancelled"))?;
    let code = input
        .code
        .ok_or_else(|| Error::bad("OAuth authorization was cancelled"))?;
    let cookie = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|item| item.to_str().ok())
        .flat_map(|item| item.split(';'))
        .find_map(|item| {
            item.trim()
                .strip_prefix(COOKIE)
                .and_then(|item| item.strip_prefix('='))
        })
        .ok_or_else(Error::forbidden)?;
    if !bool::from(Sha256::digest(cookie.as_bytes()).ct_eq(&Sha256::digest(state.as_bytes()))) {
        return Err(Error::forbidden());
    }
    let flow = app
        .oauth
        .0
        .lock()
        .await
        .remove(&auth::digest(&state))
        .filter(|item| item.name == name && item.expires > Instant::now())
        .ok_or_else(|| Error::bad("This sign-in request expired. Start again."))?;
    let http = app.github.oauth_client();
    let mut fields = vec![
        ("client_id", provider.client_id.as_str()),
        ("client_secret", provider.secret.as_str()),
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", &callback),
    ];
    if provider.pkce {
        fields.push(("code_verifier", flow.verifier.as_str()));
    }
    let token: Token = read(
        http.post(provider.access_token.clone())
            .header("Accept", "application/json")
            .form(&fields),
    )
    .await?;
    let remote: RemoteUser = read(
        http.get(provider.user.clone())
            .header("Accept", "application/json")
            .bearer_auth(token.access_token),
    )
    .await?;
    let user = find_or_create(&app, provider, remote).await?;
    let (destination, cookie) = if let Some(cookie) = crate::totp::challenge(&app, &user).await? {
        ("/signin?mfa=totp", cookie)
    } else {
        ("/", auth::new_session(&app, &user).await?)
    };
    let mut response = Redirect::to(destination).into_response();
    response.headers_mut().append(header::SET_COOKIE, cookie);
    response
        .headers_mut()
        .append(header::SET_COOKIE, state_cookie(&app, "", 0)?);
    Ok(response)
}

async fn read<T: serde::de::DeserializeOwned>(request: reqwest::RequestBuilder) -> Result<T> {
    let response = request
        .send()
        .await
        .map_err(|_| Error::upstream("Could not reach the sign-in provider"))?;
    if !response.status().is_success() {
        return Err(Error::upstream("The sign-in provider rejected the request"));
    }
    response
        .json()
        .await
        .map_err(|_| Error::upstream("The sign-in provider did not return the expected identity"))
}

async fn find_or_create(app: &App, provider: &Provider, remote: RemoteUser) -> Result<auth::User> {
    let display_name = remote
        .name
        .filter(|name| !name.is_empty())
        .unwrap_or(remote.login);
    find_or_create_identity(
        app,
        provider.authorize.as_str(),
        &remote.id.to_string(),
        &provider.name,
        &display_name,
        false,
    )
    .await
}

pub(crate) async fn find_or_create_identity(
    app: &App,
    issuer: &str,
    subject: &str,
    username_prefix: &str,
    display_name: &str,
    promote_admin: bool,
) -> Result<auth::User> {
    let identity = auth::digest(&format!("{issuer}\0{subject}"));
    let _guard = app.account_writer.lock().await;
    if let Some(link) = oauth_identity::Entity::find_by_id(&identity)
        .one(&app.db)
        .await?
    {
        let row = account::Entity::find_by_id(&link.account_id)
            .one(&app.db)
            .await?
            .ok_or_else(Error::missing)?;
        if promote_admin && !row.admin {
            let mut account: account::ActiveModel = row.into();
            account.admin = Set(true);
            return Ok(account.update(&app.db).await?.into());
        }
        return Ok(row.into());
    }
    if !auth::registration_open(app).await? {
        return Err(Error::forbidden());
    }
    let username = format!("{username_prefix}-{}", &identity[..20]);
    let display_name = display_name.chars().take(100).collect();
    let tx = app.db.begin().await?;
    let row = account::ActiveModel {
        id: Set(uuid::Uuid::new_v4().to_string()),
        username: Set(username),
        display_name: Set(display_name),
        email: Set(String::new()),
        password_hash: Set(String::new()),
        admin: Set(promote_admin),
        created_at: Set(db::now()),
    }
    .insert(&tx)
    .await?;
    oauth_identity::Entity::insert(oauth_identity::ActiveModel {
        id: Set(identity),
        account_id: Set(row.id.clone()),
        issuer: Set(issuer.into()),
        subject: Set(subject.to_owned()),
    })
    .exec(&tx)
    .await?;
    tx.commit().await?;
    Ok(row.into())
}
