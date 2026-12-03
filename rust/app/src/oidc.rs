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
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
};
use openidconnect::{
    AccessTokenHash, AdditionalClaims, AuthType, AuthenticationFlow, AuthorizationCode, Client,
    ClientId, ClientSecret, CsrfToken, EmptyExtraTokenFields, EndpointMaybeSet, EndpointNotSet,
    EndpointSet, IdTokenClaims, IdTokenFields, IssuerUrl, Nonce, OAuth2TokenResponse as _,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope, StandardErrorResponse,
    StandardTokenResponse, UserInfoClaims, UserInfoError,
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

pub(crate) const NAME: &str = "openid-connect";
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

type TokenClaims = IdTokenClaims<ProviderClaims, CoreGenderClaim>;
type UserInfo = UserInfoClaims<ProviderClaims, CoreGenderClaim>;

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
    username_claim: Option<String>,
    display_name_claim: Option<String>,
    group_claim: Option<String>,
    admin_group: Option<String>,
}

impl Provider {
    pub(crate) fn issuer(&self) -> &str {
        self.issuer.as_str()
    }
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
        username_claim: value("oidc.username-claim"),
        display_name_claim: value("oidc.display-name-claim"),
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
    intent: oauth::Intent,
    expires: Instant,
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route(ROUTE, get(begin))
        .route(CALLBACK, get(finish))
}

async fn begin(State(app): State<App>) -> Result<Response> {
    Ok(authorize(&app, oauth::Intent::SignIn(None))
        .await?
        .redirect())
}

pub(crate) async fn authorize(app: &App, intent: oauth::Intent) -> Result<oauth::Authorization> {
    let provider = app
        .config
        .oidc_provider
        .as_ref()
        .ok_or_else(Error::missing)?;
    let client = discover(app, provider).await?;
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
            intent,
            expires: now + STATE_AGE,
        },
    );
    Ok(oauth::Authorization {
        url,
        cookie: oauth::flow_cookie(app, STATE_COOKIE, ROUTE, state.secret(), STATE_AGE)?,
    })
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
    let cookie = auth::cookie(&headers, STATE_COOKIE).ok_or_else(Error::forbidden)?;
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
    flow.intent.check_browser(&headers)?;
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
    let info: Option<UserInfo> = if flow.client.user_info_url().is_some() {
        let response = flow
            .client
            .user_info(token.access_token().clone(), Some(claims.subject().clone()))
            .map_err(|_| unverified())?
            .request_async(app.github.oauth_client())
            .await;
        optional_user_info(response)?
    } else {
        None
    };
    let (username, display_name) = profile_names(provider, info.as_ref(), claims)?;
    let email = info
        .as_ref()
        .and_then(|info| info.email())
        .or_else(|| claims.email())
        .map(|email| email.as_str());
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
    flow.intent
        .complete(
            &app,
            oauth::Identity {
                issuer: claims.issuer().as_str().into(),
                subject: subject.into(),
                username,
                display_name,
                email: email.unwrap_or_default().into(),
                promote_admin: is_admin,
            },
            oauth::flow_cookie(&app, STATE_COOKIE, ROUTE, "", Duration::ZERO)?,
        )
        .await
}

fn profile_names(
    provider: &Provider,
    info: Option<&UserInfo>,
    claims: &TokenClaims,
) -> Result<(String, String)> {
    let subject = claims.subject().as_str();
    let info = serde_json::to_value(info)?;
    let claims = serde_json::to_value(claims)?;
    // Try each configured or standard claim in verified UserInfo and then in the ID token.
    let values = |keys: &[Option<&str>]| {
        keys.iter()
            .flatten()
            .flat_map(|key| [info.get(*key), claims.get(*key)])
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != subject)
            .collect::<Vec<_>>()
    };
    let username = values(&[
        provider.username_claim.as_deref(),
        Some("preferred_username"),
    ])
    .into_iter()
    .find_map(|value| auth::normalize_username(value).ok())
    .unwrap_or_default();
    let display_name = values(&[
        provider.display_name_claim.as_deref(),
        Some("name"),
        Some("nickname"),
    ])
    .into_iter()
    .next()
    .unwrap_or(&username)
    .to_owned();
    Ok((username, display_name))
}

fn optional_user_info<E: std::error::Error + 'static>(
    response: std::result::Result<UserInfo, UserInfoError<E>>,
) -> Result<Option<UserInfo>> {
    match response {
        Ok(info) => Ok(Some(info)),
        // The ID token has already been verified. Some providers grant sign-in without UserInfo.
        Err(UserInfoError::Response(
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND,
            _,
            _,
        )) => Ok(None),
        Err(_) => Err(unverified()),
    }
}

fn unverified() -> Error {
    Error::upstream("The OpenID Connect provider returned an unverified identity")
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidconnect::ClaimsVerificationError;
    use serde_json::json;
    use std::convert::Infallible;

    #[test]
    fn unavailable_user_info_falls_back_to_verified_token_claims() {
        for status in [
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
        ] {
            let response = UserInfoError::<Infallible>::Response(status, Vec::new(), String::new());
            assert!(optional_user_info(Err(response)).unwrap().is_none());
        }
    }

    #[test]
    fn user_info_subject_mismatch_still_fails_sign_in() {
        let response = UserInfoError::<Infallible>::ClaimsVerification(
            ClaimsVerificationError::InvalidSubject("unexpected subject".into()),
        );
        assert!(optional_user_info(Err(response)).is_err());
    }

    #[test]
    fn profile_claims_fall_back_without_using_the_subject_as_a_name() -> anyhow::Result<()> {
        let mut provider = provider(|key| match key {
            "oidc.client-key" => Some("client".into()),
            "oidc.discovery-url" => {
                Some("https://oidc.test/.well-known/openid-configuration".into())
            }
            _ => None,
        })?
        .unwrap();
        let subject = "opaque-subject-with-a-long-identifier";
        let token: TokenClaims = serde_json::from_value(json!({
            "iss": "https://oidc.test", "sub": subject, "aud": ["client"],
            "iat": 12345, "exp": 12500, "preferred_username": "token-user",
            "nickname": "昵称", "account_name": "Token-Override"
        }))?;
        let info = json!({
            "sub": subject, "preferred_username": subject, "display_label": "   ",
            "account_name": "invalid username", "name": subject, "name#zh": "本地化名称"
        });
        let info =
            UserInfo::from_json::<Infallible>(&serde_json::to_vec(&info)?, Some(token.subject()))?;

        assert_eq!(
            profile_names(&provider, Some(&info), &token).unwrap(),
            ("token-user".into(), "昵称".into())
        );
        provider.username_claim = Some("account_name".into());
        provider.display_name_claim = Some("display_label".into());
        assert_eq!(
            profile_names(&provider, Some(&info), &token).unwrap(),
            ("token-override".into(), "昵称".into())
        );
        provider.display_name_claim = Some("name#zh".into());
        assert_eq!(
            profile_names(&provider, Some(&info), &token).unwrap(),
            ("token-override".into(), "本地化名称".into())
        );
        Ok(())
    }
}
