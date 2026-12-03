//! Verify directory credentials before resolving or creating a local account.

use std::{net::IpAddr, time::Duration};

use anyhow::{Context, ensure};
use axum::{
    Json,
    http::header,
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ldap3::{
    DerefAliases, Ldap, LdapConnAsync, LdapConnSettings, Scope, SearchEntry, SearchOptions,
    ldap_escape,
};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, TransactionTrait};
use url::{Host, Url};

use crate::{
    App, auth,
    db::{account, oauth_identity},
    error::{Error, Result},
    oauth,
};

const TIMEOUT: Duration = Duration::from_secs(8);

#[cfg(test)]
mod tests;

pub(crate) struct Config {
    url: Url,
    bind: Option<(String, String)>,
    base: String,
    filter: String,
    id_attribute: Option<String>,
    start_tls: bool,
    issuer: String,
}

pub(crate) fn configure(value: impl Fn(&str) -> Option<String>) -> anyhow::Result<Option<Config>> {
    let Some(url) = value("ldap.url") else {
        return Ok(None);
    };
    let url = Url::parse(&url).context("invalid ldap.url")?;
    ensure!(
        matches!(url.scheme(), "ldap" | "ldaps")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(url.path(), "" | "/")
            && url.query().is_none()
            && url.fragment().is_none(),
        "ldap.url must be an LDAP server URL"
    );
    let start_tls = match value("ldap.start-tls") {
        Some(setting) => setting.parse::<bool>().context("invalid ldap.start-tls")?,
        None => url.scheme() == "ldap",
    };
    let loopback = match url.host() {
        Some(Host::Ipv4(addr)) => addr.is_loopback(),
        Some(Host::Ipv6(addr)) => addr.is_loopback(),
        Some(Host::Domain(host)) => {
            host == "localhost" || host.parse::<IpAddr>().is_ok_and(|addr| addr.is_loopback())
        }
        None => false,
    };
    ensure!(
        !(url.scheme() == "ldaps" && start_tls),
        "Use either LDAPS or LDAP StartTLS"
    );
    ensure!(
        url.scheme() == "ldaps" || start_tls || loopback,
        "Use LDAPS or StartTLS for remote LDAP"
    );
    let bind = (value("ldap.bind-dn"), value("ldap.bind-credentials"));
    ensure!(
        bind.0.is_some() == bind.1.is_some(),
        "Set both ldap.bind-dn and ldap.bind-credentials"
    );
    let base = value("ldap.search-base").context("ldap.search-base is required")?;
    let filter =
        value("ldap.search-filter").unwrap_or_else(|| "(&(objectClass=person)(uid=%s))".into());
    ensure!(
        filter.matches("%s").count() == 1,
        "ldap.search-filter requires one %s placeholder"
    );
    let id_attribute = value("ldap.id-attribute");
    if let Some(attribute) = &id_attribute {
        ensure!(
            !attribute.is_empty()
                && attribute
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'.')),
            "invalid ldap.id-attribute"
        );
    }
    let issuer = format!(
        "urn:nibble:ldap:{}",
        auth::digest(&format!("{url}\0{base}"))
    );
    Ok(Some(Config {
        url,
        bind: bind.0.zip(bind.1),
        base,
        filter,
        id_attribute,
        start_tls,
        issuer,
    }))
}

impl Config {
    fn filter(&self, username: &str) -> String {
        self.filter
            .replacen("%s", ldap_escape(username).as_ref(), 1)
    }

    async fn authenticate(&self, username: &str, secret: &str) -> Result<Option<String>> {
        if secret.is_empty() || secret.len() > 1024 {
            return Ok(None);
        }
        tokio::time::timeout(TIMEOUT, self.exchange(username, secret))
            .await
            .map_err(|_| Error::upstream("The LDAP directory did not respond in time"))?
    }

    async fn exchange(&self, username: &str, secret: &str) -> Result<Option<String>> {
        let settings = LdapConnSettings::new()
            .set_conn_timeout(TIMEOUT)
            .set_starttls(self.start_tls);
        let (connection, mut ldap) = LdapConnAsync::from_url_with_settings(settings, &self.url)
            .await
            .map_err(|_| directory_error())?;
        let task = tokio::spawn(connection.drive());
        let result = self.verify(&mut ldap, username, secret).await;
        let _ = ldap.unbind().await;
        task.abort();
        result
    }

    async fn verify(
        &self,
        ldap: &mut Ldap,
        username: &str,
        secret: &str,
    ) -> Result<Option<String>> {
        let (bind_dn, bind_secret) = self
            .bind
            .as_ref()
            .map_or(("", ""), |(dn, key)| (dn.as_str(), key.as_str()));
        ldap.simple_bind(bind_dn, bind_secret)
            .await
            .and_then(|r| r.success())
            .map_err(|_| directory_error())?;
        let attributes = match &self.id_attribute {
            Some(attribute) => vec![attribute.as_str()],
            None => vec!["entryUUID", "objectGUID"],
        };
        let ldap_options = SearchOptions::new().deref(DerefAliases::Never).sizelimit(2);
        let ldap3::SearchResult(entries, search) = ldap
            .with_search_options(ldap_options)
            .search(
                &self.base,
                Scope::Subtree,
                &self.filter(username),
                &attributes,
            )
            .await
            .map_err(|_| directory_error())?;
        if search.rc == 4 || !search.refs.is_empty() {
            return Ok(None);
        }
        search.success().map_err(|_| directory_error())?;
        let Ok([entry]) = <[_; 1]>::try_from(entries) else {
            return Ok(None);
        };
        let entry = SearchEntry::construct(entry);
        if entry.dn.is_empty() {
            return Ok(None);
        }
        let verified = ldap
            .simple_bind(&entry.dn, secret)
            .await
            .map_err(|_| directory_error())?;
        if verified.rc != 0 {
            return Ok(None);
        }
        let subject = attributes
            .into_iter()
            .find_map(|attribute| stable_subject(&entry, attribute))
            .ok_or_else(|| {
                Error::upstream("The LDAP directory did not return a stable account identifier")
            })?;
        Ok(Some(subject))
    }
}

fn stable_subject(entry: &SearchEntry, attribute: &str) -> Option<String> {
    let bytes = entry
        .attrs
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(attribute))
        .and_then(|(_, values)| match values.as_slice() {
            [value] => Some(value.as_bytes()),
            _ => None,
        })
        .or_else(|| {
            entry
                .bin_attrs
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(attribute))
                .and_then(|(_, values)| match values.as_slice() {
                    [value] => Some(value.as_slice()),
                    _ => None,
                })
        })?;
    (!bytes.is_empty()).then(|| {
        format!(
            "{}:{}",
            attribute.to_ascii_lowercase(),
            URL_SAFE_NO_PAD.encode(bytes)
        )
    })
}

fn directory_error() -> Error {
    Error::upstream("The LDAP directory could not complete sign-in")
}

pub(super) async fn has_identity(app: &App, db: &impl ConnectionTrait, id: &str) -> Result<bool> {
    let Some(config) = &app.config.ldap else {
        return Ok(false);
    };
    Ok(oauth_identity::Entity::find()
        .filter(oauth_identity::Column::AccountId.eq(id))
        .filter(oauth_identity::Column::Issuer.eq(&config.issuer))
        .one(db)
        .await?
        .is_some())
}

pub(super) async fn login(app: &App, username: &str, secret: &str) -> Result<Response> {
    let directory = app
        .config
        .ldap
        .as_ref()
        .ok_or_else(Error::unauthenticated)?;
    if username.is_empty() || username.len() > 254 || username.chars().any(char::is_control) {
        return Err(Error::unauthenticated());
    }
    let subject = directory
        .authenticate(username, secret)
        .await?
        .ok_or_else(Error::unauthenticated)?;
    let identity = oauth::Identity {
        issuer: directory.issuer.clone(),
        subject,
        username: String::new(),
        display_name: String::new(),
        email: String::new(),
        promote_admin: false,
    };
    let _guard = app.account_writer.lock().await;
    if let Some(user) = linked_user(app, &identity).await? {
        return auth::finish_login(app, user).await;
    }
    if !auth::registration_open(app).await? {
        return Err(Error::forbidden());
    }
    let local_name = auth::normalize_username(username)
        .unwrap_or_else(|_| format!("ldap-{}", &identity.key()[..16]));
    let tx = app.db.begin().await?;
    let provisioned = async {
        // Acquire the writer before reading the registration switch in this transaction.
        let user = auth::NewAccount {
            username: &local_name,
            display_name: &username.chars().take(100).collect::<String>(),
            email: "",
            credential_hash: String::new(),
            admin: false,
        }
        .insert(&tx)
        .await?;
        if !auth::registration_open_on(app, &tx).await? {
            return Err(Error::forbidden());
        }
        oauth::insert_link(&tx, &user.id, &identity).await?;
        let session = auth::new_session_on(app, &user, &tx).await?;
        Ok::<_, Error>((session, user))
    }
    .await;
    match provisioned {
        Ok((session, user)) => {
            tx.commit().await?;
            Ok(([(header::SET_COOKIE, session)], Json(user)).into_response())
        }
        Err(error) => {
            tx.rollback().await?;
            if let Some(user) = linked_user(app, &identity).await? {
                return auth::finish_login(app, user).await;
            }
            Err(error)
        }
    }
}

async fn linked_user(app: &App, identity: &oauth::Identity) -> Result<Option<auth::User>> {
    let Some(link) = oauth_identity::Entity::find_by_id(identity.key())
        .one(&app.db)
        .await?
    else {
        return Ok(None);
    };
    let user = account::Entity::find_by_id(link.account_id)
        .one(&app.db)
        .await?
        .ok_or_else(Error::unauthenticated)?;
    Ok(Some(user.into()))
}
