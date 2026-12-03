use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::{AppendHeaders, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set, SqlErr,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use url::Url;

use crate::{
    App, auth,
    auth::registration::Policy,
    db::{account, oauth_identity},
    error::{Error, Result},
    invite::VerifiedCode,
};

mod bindings;

const COOKIE: &str = "nibble_oauth_state";
const SIGNUP_COOKIE: &str = "nibble_oauth_signup";
const REGISTER: &str = "/api/auth/oauth/register";
const FLOW_AGE: Duration = Duration::from_secs(600);
const MAX_PENDING_FLOWS: usize = 2000;

#[cfg(test)]
mod tests;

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
pub(crate) struct Flows {
    pending: Mutex<HashMap<String, Flow>>,
    signups: Mutex<HashMap<String, Arc<PendingSignup>>>,
}

struct Flow {
    name: String,
    verifier: String,
    intent: Intent,
    expires: Instant,
}

pub(crate) enum Intent {
    SignIn(Option<VerifiedCode>),
    Bind(bindings::Session),
}

impl Intent {
    pub(crate) fn check_browser(&self, headers: &HeaderMap) -> Result<()> {
        if let Self::Bind(binding) = self {
            binding.check_browser(headers)?;
        }
        Ok(())
    }

    pub(crate) async fn complete(
        self,
        app: &App,
        identity: Identity,
        clear: HeaderValue,
    ) -> Result<Response> {
        match self {
            Self::SignIn(invite) => complete_sign_in(app, identity, invite, clear).await,
            Self::Bind(binding) => bindings::complete(app, binding, identity, clear).await,
        }
    }
}

/// Identity and profile from a verified provider response.
pub(crate) struct Identity {
    pub(crate) issuer: String,
    pub(crate) subject: String,
    pub(crate) username: String,
    pub(crate) display_name: String,
    pub(crate) email: String,
    pub(crate) promote_admin: bool,
}

struct PendingSignup {
    identity: Identity,
    invite: Option<VerifiedCode>,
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

pub(crate) async fn has_enabled_identity(
    app: &App,
    db: &impl ConnectionTrait,
    account_id: &str,
) -> Result<bool> {
    if app.config.external_url.is_none() {
        return Ok(false);
    }
    let issuers = app
        .config
        .oauth_providers
        .iter()
        .map(|p| p.authorize.as_str())
        .chain(
            app.config
                .oidc_provider
                .iter()
                .map(crate::oidc::Provider::issuer),
        )
        .collect::<Vec<_>>();
    if issuers.is_empty() {
        return Ok(false);
    }
    Ok(oauth_identity::Entity::find()
        .filter(oauth_identity::Column::AccountId.eq(account_id))
        .filter(oauth_identity::Column::Issuer.is_in(issuers))
        .one(db)
        .await?
        .is_some())
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .merge(bindings::routes())
        .route("/oauth/{name}", get(begin))
        .route("/oauth/{name}/callback", get(finish))
        .route("/api/auth/oauth/{name}/begin", post(begin_invited))
        .route(REGISTER, get(registration).post(register))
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

pub(crate) fn flow_cookie(
    app: &App,
    name: &str,
    path: &str,
    token: &str,
    age: Duration,
) -> Result<HeaderValue> {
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
        "{name}={token}; Path={path}; HttpOnly; SameSite=Lax; Max-Age={}{secure}",
        age.as_secs()
    ))?)
}

pub(crate) struct Authorization {
    pub(crate) url: Url,
    pub(crate) cookie: HeaderValue,
}

impl Authorization {
    pub(crate) fn redirect(self) -> Response {
        (
            [(header::SET_COOKIE, self.cookie)],
            Redirect::to(self.url.as_str()),
        )
            .into_response()
    }
}

async fn begin(State(app): State<App>, Path(name): Path<String>) -> Result<Response> {
    Ok(authorize(&app, &name, Intent::SignIn(None))
        .await?
        .redirect())
}

#[derive(Deserialize)]
struct InvitationInput {
    invite: String,
}

async fn begin_invited(
    State(app): State<App>,
    Path(name): Path<String>,
    Json(input): Json<InvitationInput>,
) -> Result<Response> {
    dispatch_authorization(
        &app,
        &name,
        Intent::SignIn(VerifiedCode::verify(&app, &input.invite)),
    )
    .await
}

async fn dispatch_authorization(app: &App, name: &str, intent: Intent) -> Result<Response> {
    let authorization = if name == crate::oidc::NAME {
        crate::oidc::authorize(app, intent).await?
    } else {
        authorize(app, name, intent).await?
    };
    Ok((
        [(header::SET_COOKIE, authorization.cookie)],
        Json(json!({"authorization_url": authorization.url.as_str()})),
    )
        .into_response())
}

async fn authorize(app: &App, name: &str, intent: Intent) -> Result<Authorization> {
    let (provider, callback) = provider(app, name)?;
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
    let mut flows = app.oauth.pending.lock().await;
    flows.retain(|_, value| value.expires > now);
    if flows.len() >= MAX_PENDING_FLOWS {
        return Err(Error::bad("Too many sign-in attempts. Try again later."));
    }
    flows.insert(
        auth::digest(&state),
        Flow {
            name: name.into(),
            verifier,
            intent,
            expires: now + FLOW_AGE,
        },
    );
    Ok(Authorization {
        url,
        cookie: flow_cookie(app, COOKIE, "/oauth", &state, FLOW_AGE)?,
    })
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
    email: Option<String>,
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
    let cookie = auth::cookie(&headers, COOKIE).ok_or_else(Error::forbidden)?;
    if !bool::from(Sha256::digest(cookie.as_bytes()).ct_eq(&Sha256::digest(state.as_bytes()))) {
        return Err(Error::forbidden());
    }
    let flow = app
        .oauth
        .pending
        .lock()
        .await
        .remove(&auth::digest(&state))
        .filter(|item| item.name == name && item.expires > Instant::now())
        .ok_or_else(|| Error::bad("This sign-in request expired. Start again."))?;
    flow.intent.check_browser(&headers)?;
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
    let identity = Identity {
        issuer: provider.authorize.as_str().into(),
        subject: remote.id.to_string(),
        display_name: remote
            .name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| remote.login.clone()),
        username: remote.login,
        email: remote.email.unwrap_or_default(),
        promote_admin: false,
    };
    flow.intent
        .complete(
            &app,
            identity,
            flow_cookie(&app, COOKIE, "/oauth", "", Duration::ZERO)?,
        )
        .await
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

impl Identity {
    pub(crate) fn key(&self) -> String {
        auth::digest(&format!("{}\0{}", self.issuer, self.subject))
    }
}

pub(crate) async fn insert_link(
    db: &impl ConnectionTrait,
    account_id: &str,
    identity: &Identity,
) -> std::result::Result<(), sea_orm::DbErr> {
    oauth_identity::Entity::insert(oauth_identity::ActiveModel {
        id: Set(identity.key()),
        account_id: Set(account_id.to_owned()),
        issuer: Set(identity.issuer.clone()),
        subject: Set(identity.subject.clone()),
    })
    .exec(db)
    .await?;
    Ok(())
}

fn duplicate_identity(error: &sea_orm::DbErr) -> bool {
    matches!(error.sql_err(), Some(SqlErr::UniqueConstraintViolation(_)))
}

/// Signs in a linked identity, or hands a verified first-time identity to the signup form.
pub(crate) async fn complete_sign_in(
    app: &App,
    identity: Identity,
    invite: Option<VerifiedCode>,
    clear_state: HeaderValue,
) -> Result<Response> {
    let mut response = if let Some(user) = linked_account(app, &identity).await? {
        if let Some([pending, clear]) = auth::passkey::challenge(app, &user).await? {
            (
                AppendHeaders([(header::SET_COOKIE, pending), (header::SET_COOKIE, clear)]),
                Redirect::to("/signin?mfa=totp"),
            )
                .into_response()
        } else {
            (
                [(header::SET_COOKIE, auth::new_session(app, &user).await?)],
                Redirect::to("/"),
            )
                .into_response()
        }
    } else if signup_allowed(app, invite.as_ref()).await? {
        start_signup(app, identity, invite).await?
    } else {
        Redirect::to("/signin?oauth=signup-unavailable").into_response()
    };
    response
        .headers_mut()
        .append(header::SET_COOKIE, clear_state);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn linked_account(app: &App, identity: &Identity) -> Result<Option<auth::User>> {
    let _guard = app.account_writer.lock().await;
    let Some(link) = oauth_identity::Entity::find_by_id(identity.key())
        .one(&app.db)
        .await?
    else {
        return Ok(None);
    };
    let row = account::Entity::find_by_id(&link.account_id)
        .one(&app.db)
        .await?
        .ok_or_else(Error::missing)?;
    if identity.promote_admin && !row.admin {
        let mut account: account::ActiveModel = row.into();
        account.admin = Set(true);
        return Ok(Some(account.update(&app.db).await?.into()));
    }
    Ok(Some(row.into()))
}

async fn signup_allowed(app: &App, invite: Option<&VerifiedCode>) -> Result<bool> {
    match auth::registration::policy(app, &app.db).await? {
        Policy::Open => Ok(true),
        Policy::InvitationOnly => match invite {
            Some(invite) => invite.available(&app.db).await,
            None => Ok(false),
        },
        Policy::Closed => Ok(false),
    }
}

async fn start_signup(
    app: &App,
    identity: Identity,
    invite: Option<VerifiedCode>,
) -> Result<Response> {
    let token = auth::random_secret();
    let cookie = flow_cookie(app, SIGNUP_COOKIE, REGISTER, &token, FLOW_AGE)?;
    let now = Instant::now();
    let mut signups = app.oauth.signups.lock().await;
    signups.retain(|_, signup| signup.expires > now);
    if signups.len() >= MAX_PENDING_FLOWS {
        return Err(Error::bad("Too many sign-in attempts. Try again later."));
    }
    signups.insert(
        auth::digest(&token),
        Arc::new(PendingSignup {
            identity,
            invite,
            expires: now + FLOW_AGE,
        }),
    );
    Ok((
        [(header::SET_COOKIE, cookie)],
        Redirect::to("/signup?oauth=register"),
    )
        .into_response())
}

fn signup_key(headers: &HeaderMap) -> Result<String> {
    let token = auth::cookie(headers, SIGNUP_COOKIE)
        .filter(|token| token.len() == 43)
        .ok_or_else(Error::unauthenticated)?;
    Ok(auth::digest(token))
}

async fn pending_signup(app: &App, key: &str) -> Result<Arc<PendingSignup>> {
    app.oauth
        .signups
        .lock()
        .await
        .get(key)
        .filter(|signup| signup.expires > Instant::now())
        .cloned()
        .ok_or_else(Error::unauthenticated)
}

async fn registration(State(app): State<App>, headers: HeaderMap) -> Result<Json<Registration>> {
    let signup = pending_signup(&app, &signup_key(&headers)?).await?;
    if !signup_allowed(&app, signup.invite.as_ref()).await? {
        return Err(Error::forbidden());
    }
    let identity = &signup.identity;
    let email = identity.email.trim();
    let email = if valid_email(email) { email } else { "" };
    let username = auth::normalize_username(&identity.username)
        .ok()
        .or_else(|| {
            email
                .split_once('@')
                .and_then(|(local, _)| auth::normalize_username(local).ok())
        })
        .unwrap_or_default();
    Ok(Json(Registration {
        username,
        email: email.into(),
    }))
}

#[derive(Deserialize, Serialize)]
struct Registration {
    username: String,
    #[serde(default)]
    email: String,
}

async fn register(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Registration>,
) -> Result<Response> {
    let key = signup_key(&headers)?;
    let email = input.email.trim();
    if !email.is_empty() && !valid_email(email) {
        return Err(Error::bad("Enter a valid email address"));
    }
    let clear_signup = flow_cookie(&app, SIGNUP_COOKIE, REGISTER, "", Duration::ZERO)?;
    let _guard = app.account_writer.lock().await;
    let signup = pending_signup(&app, &key).await?;
    let identity = &signup.identity;
    let display_name = if identity.display_name.trim().is_empty() {
        input.username.trim()
    } else {
        identity.display_name.trim()
    };
    let display_name: String = display_name.chars().take(100).collect();
    let tx = auth::registration::begin(&app.db).await?;
    let policy = auth::registration::policy(&app, &tx).await?;
    if policy == Policy::Closed {
        return Err(Error::forbidden());
    }
    let invited = if let Some(invite) = &signup.invite {
        invite.redeem(&tx).await?
    } else {
        false
    };
    if !invited && policy == Policy::InvitationOnly {
        return Err(Error::forbidden());
    }
    let user = auth::NewAccount {
        username: &input.username,
        display_name: &display_name,
        email,
        credential_hash: String::new(),
        admin: identity.promote_admin,
    }
    .insert(&tx)
    .await?;
    if let Err(error) = insert_link(&tx, &user.id, identity).await {
        return Err(if duplicate_identity(&error) {
            Error::conflict("This provider account is already registered")
        } else {
            error.into()
        });
    }
    let session = auth::new_session_on(&app, &user, &tx).await?;
    tx.commit().await?;
    app.oauth.signups.lock().await.remove(&key);
    Ok((
        AppendHeaders([
            (header::SET_COOKIE, session),
            (header::SET_COOKIE, clear_signup),
        ]),
        Json(user),
    )
        .into_response())
}

fn valid_email(email: &str) -> bool {
    email.len() <= 254
        && !email
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
        && email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && !domain.is_empty() && !domain.contains('@')
        })
}
