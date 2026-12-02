//! OpenID Connect authorization code flow for instance-configured identity providers.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, ensure};
use axum::{
    Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use openidconnect::{
    AccessTokenHash, AdditionalClaims, AuthType, AuthenticationFlow, AuthorizationCode, Client,
    ClientId, ClientSecret, CsrfToken, EmptyExtraTokenFields, EndpointMaybeSet, EndpointNotSet,
    EndpointSet, IdTokenFields, IssuerUrl, Nonce, OAuth2TokenResponse as _, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, Scope, StandardErrorResponse, StandardTokenResponse,
    UserInfoClaims,
    core::{
        CoreAuthDisplay, CoreAuthPrompt, CoreClientAuthMethod, CoreErrorResponseType,
        CoreGenderClaim, CoreJsonWebKey, CoreJweContentEncryptionAlgorithm,
        CoreJwsSigningAlgorithm, CoreProviderMetadata, CoreResponseType, CoreRevocableToken,
        CoreRevocationErrorResponse, CoreTokenIntrospectionResponse, CoreTokenType,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use tokio::sync::Mutex;
use url::Url;

use crate::{
    App, auth,
    error::{Error, Result},
    oauth,
};

const NAME: &str = "openid-connect";
const ROUTE: &str = "/oauth/openid-connect";
const CALLBACK: &str = "/oauth/openid-connect/callback";
const DISCOVERY_SUFFIX: &str = "/.well-known/openid-configuration";
const STATE_COOKIE: &str = "nibble_oidc_state";
const STATE_AGE: Duration = Duration::from_secs(600);
const DISCOVERY_CACHE_AGE: Duration = Duration::from_secs(300);
const MAX_PENDING_FLOWS: usize = 2000;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct ProviderClaims(HashMap<String, serde_json::Value>);
impl AdditionalClaims for ProviderClaims {}

type TokenFields = IdTokenFields<
    ProviderClaims,
    EmptyExtraTokenFields,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJwsSigningAlgorithm,
>;
type OidcClient = Client<
    ProviderClaims,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    StandardTokenResponse<TokenFields, CoreTokenType>,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

pub(crate) struct Provider {
    pub(crate) name: &'static str,
    pub(crate) label: String,
    issuer: IssuerUrl,
    client_id: ClientId,
    client_secret: Option<ClientSecret>,
    group_claim: Option<String>,
    admin_group: Option<String>,
}

pub(crate) fn provider(value: impl Fn(&str) -> Option<String>) -> anyhow::Result<Option<Provider>> {
    let client_id = value("oidc.client-key").map(ClientId::new);
    let client_secret = value("oidc.secret").map(ClientSecret::new);
    let discovery = value("oidc.discovery-url");
    if client_id.is_none() && client_secret.is_none() && discovery.is_none() {
        return Ok(None);
    }
    let client_id = client_id.context("set oidc.client-key when using OpenID Connect")?;
    let discovery = discovery.context("set oidc.discovery-url when using OpenID Connect")?;
    let issuer = discovery
        .strip_suffix(DISCOVERY_SUFFIX)
        .context("oidc.discovery-url must end in /.well-known/openid-configuration")?;
    let parsed = Url::parse(issuer).context("invalid OpenID Connect issuer URL")?;
    ensure!(
        matches!(parsed.scheme(), "https" | "http")
            && parsed.has_host()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none(),
        "invalid OpenID Connect issuer URL"
    );
    Ok(Some(Provider {
        name: NAME,
        label: value("oidc.provider-name").unwrap_or_else(|| "OpenID Connect".to_owned()),
        issuer: IssuerUrl::new(issuer.to_owned())?,
        client_id,
        client_secret,
        group_claim: value("oidc.group-claim-name"),
        admin_group: value("oidc.admin-group"),
    }))
}

#[derive(Default)]
pub(crate) struct Flows {
    pending: Mutex<HashMap<String, Flow>>,
    discovery: Mutex<Option<CachedDiscovery>>,
}

struct CachedDiscovery {
    client: Arc<OidcClient>,
    expires: Instant,
}

struct Flow {
    client: Arc<OidcClient>,
    verifier: PkceCodeVerifier,
    nonce: Nonce,
    expires: Instant,
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route(ROUTE, get(begin))
        .route(CALLBACK, get(finish))
}

async fn begin(State(app): State<App>) -> Result<Response> {
    let provider = app
        .config
        .oidc_provider
        .as_ref()
        .ok_or_else(Error::missing)?;
    let client = discover(&app, provider).await?;
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let mut authorization = client
        .authorize_url(
            AuthenticationFlow::<CoreResponseType>::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .add_scope(Scope::new("profile".into()))
        .add_scope(Scope::new("email".into()))
        .set_pkce_challenge(challenge);
    if let Some(group) = provider
        .group_claim
        .as_ref()
        .filter(|value| !matches!(value.as_str(), "openid" | "email" | "profile"))
    {
        authorization = authorization.add_scope(Scope::new(group.clone()));
    }
    let (url, state, nonce) = authorization.url();
    let now = Instant::now();
    let mut flows = app.oidc.pending.lock().await;
    flows.retain(|_, flow| flow.expires > now);
    if flows.len() >= MAX_PENDING_FLOWS {
        return Err(Error::bad("Too many sign-in attempts. Try again later."));
    }
    flows.insert(
        auth::digest(state.secret()),
        Flow {
            client,
            verifier,
            nonce,
            expires: now + STATE_AGE,
        },
    );
    Ok((
        [(
            header::SET_COOKIE,
            state_cookie(&app, state.secret(), STATE_AGE.as_secs())?,
        )],
        Redirect::to(url.as_str()),
    )
        .into_response())
}

async fn discover(app: &App, provider: &Provider) -> Result<Arc<OidcClient>> {
    let mut cache = app.oidc.discovery.lock().await;
    if let Some(cached) = cache
        .as_ref()
        .filter(|value| value.expires > Instant::now())
    {
        return Ok(Arc::clone(&cached.client));
    }
    let external_url =
        app.config.external_url.as_ref().ok_or_else(|| {
            Error::bad("Set an external URL before enabling OpenID Connect sign-in")
        })?;
    let redirect = RedirectUrl::new(format!(
        "{}{CALLBACK}",
        external_url.origin().ascii_serialization()
    ))?;
    let metadata =
        CoreProviderMetadata::discover_async(provider.issuer.clone(), app.github.oauth_client())
            .await
            .map_err(|_| Error::upstream("Could not discover the OpenID Connect provider"))?;
    if metadata.token_endpoint().is_none() {
        return Err(Error::upstream(
            "The OpenID Connect provider has no token endpoint",
        ));
    }
    let use_post = metadata
        .token_endpoint_auth_methods_supported()
        .is_some_and(|methods| {
            !methods.contains(&CoreClientAuthMethod::ClientSecretBasic)
                && methods.contains(&CoreClientAuthMethod::ClientSecretPost)
        });
    let mut client = OidcClient::from_provider_metadata(
        metadata,
        provider.client_id.clone(),
        provider.client_secret.clone(),
    )
    .set_redirect_uri(redirect);
    if use_post {
        client = client.set_auth_type(AuthType::RequestBody);
    }
    let client = Arc::new(client);
    *cache = Some(CachedDiscovery {
        client: Arc::clone(&client),
        expires: Instant::now() + DISCOVERY_CACHE_AGE,
    });
    Ok(client)
}

#[derive(Deserialize)]
struct Callback {
    code: Option<String>,
    state: Option<String>,
}

async fn finish(
    State(app): State<App>,
    Query(callback): Query<Callback>,
    headers: HeaderMap,
) -> Result<Response> {
    let provider = app
        .config
        .oidc_provider
        .as_ref()
        .ok_or_else(Error::missing)?;
    let state = callback
        .state
        .ok_or_else(|| Error::bad("OpenID Connect sign-in was cancelled"))?;
    let cookie = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|value| {
            value
                .trim()
                .split_once('=')
                .filter(|(name, _)| *name == STATE_COOKIE)
                .map(|(_, cookie)| cookie)
        })
        .ok_or_else(Error::forbidden)?;
    if !bool::from(Sha256::digest(state.as_bytes()).ct_eq(&Sha256::digest(cookie.as_bytes()))) {
        return Err(Error::forbidden());
    }
    let flow = app
        .oidc
        .pending
        .lock()
        .await
        .remove(&auth::digest(&state))
        .filter(|flow| flow.expires > Instant::now())
        .ok_or_else(|| Error::bad("This sign-in request expired. Start again."))?;
    let code = callback
        .code
        .ok_or_else(|| Error::bad("OpenID Connect sign-in was cancelled"))?;
    let token = flow
        .client
        .exchange_code(AuthorizationCode::new(code))
        .map_err(|_| Error::upstream("The OpenID Connect provider has no token endpoint"))?
        .set_pkce_verifier(flow.verifier)
        .request_async(app.github.oauth_client())
        .await
        .map_err(|_| Error::upstream("The OpenID Connect token exchange failed"))?;
    let id_token = token.extra_fields().id_token().ok_or_else(unverified)?;
    let verifier = flow.client.id_token_verifier();
    let claims = id_token
        .claims(&verifier, &flow.nonce)
        .map_err(|_| unverified())?;
    if let Some(expected) = claims.access_token_hash() {
        let algorithm = id_token.signing_alg().map_err(|_| unverified())?;
        let key = id_token.signing_key(&verifier).map_err(|_| unverified())?;
        let actual = AccessTokenHash::from_token(token.access_token(), algorithm, key)
            .map_err(|_| unverified())?;
        if actual != *expected {
            return Err(unverified());
        }
    }
    let subject = claims.subject().as_str();
    if subject.is_empty() || subject.len() > 255 || !subject.is_ascii() {
        return Err(unverified());
    }
    let info: Option<UserInfoClaims<ProviderClaims, CoreGenderClaim>> =
        if flow.client.user_info_url().is_some() {
            Some(
                flow.client
                    .user_info(token.access_token().clone(), Some(claims.subject().clone()))
                    .map_err(|_| unverified())?
                    .request_async(app.github.oauth_client())
                    .await
                    .map_err(|_| unverified())?,
            )
        } else {
            None
        };
    let display_name = info
        .as_ref()
        .and_then(|info| info.name())
        .or_else(|| claims.name())
        .and_then(|names| names.get(None))
        .map(|name| name.as_str())
        .or_else(|| {
            info.as_ref()
                .and_then(|info| info.preferred_username())
                .map(|name| name.as_str())
        })
        .or_else(|| claims.preferred_username().map(|name| name.as_str()))
        .unwrap_or(subject);
    let is_admin = provider
        .group_claim
        .as_deref()
        .zip(provider.admin_group.as_deref())
        .is_some_and(|(claim, group)| {
            info.as_ref()
                .and_then(|info| info.additional_claims().0.get(claim))
                .or_else(|| claims.additional_claims().0.get(claim))
                .and_then(serde_json::Value::as_array)
                .is_some_and(|values| values.iter().any(|value| value.as_str() == Some(group)))
        });
    let user = oauth::find_or_create_identity(
        &app,
        claims.issuer().as_str(),
        subject,
        "oidc",
        display_name,
        is_admin,
    )
    .await?;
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
        "{STATE_COOKIE}={token}; Path={ROUTE}; HttpOnly; SameSite=Lax; Max-Age={age}{secure}"
    ))?)
}

fn unverified() -> Error {
    Error::upstream("The OpenID Connect provider returned an unverified identity")
}
