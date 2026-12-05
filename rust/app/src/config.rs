use std::{
    env, fs,
    net::IpAddr,
    path::{Path, PathBuf},
    str::FromStr,
};

use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};
use serde_yaml::{Mapping, Value};
use sha2::{Digest, Sha256};
use url::Url;

pub(crate) struct Config {
    pub(crate) data_dir: PathBuf,
    pub(crate) database_url: String,
    pub(crate) key: [u8; 32],
    pub(crate) http_host: String,
    pub(crate) http_port: u16,
    pub(crate) external_url: Option<Url>,
    pub(crate) git_http: bool,
    pub(crate) ssh_mode: String,
    pub(crate) ssh_host: IpAddr,
    pub(crate) ssh_port: u16,
    pub(crate) ssh_user: Option<String>,
    pub(crate) external_ssh_domain: Option<String>,
    pub(crate) lazycat_trust_key: Option<String>,
    pub(crate) require_login: bool,
    pub(crate) search_embeddings: Option<crate::gists::EmbeddingConfig>,
    pub(crate) registration_open: bool,
    pub(crate) comments_enabled: bool,
    pub(crate) upload_enabled: bool,
    pub(crate) ldap: Option<crate::auth::ldap::Config>,
    pub(crate) oidc_provider: Option<crate::oidc::Provider>,
    pub(crate) oauth_providers: Vec<crate::oauth::Provider>,
    pub(crate) github_client_id: Option<String>,
    pub(crate) gitlab_base_url: Url,
    pub(crate) log_level: String,
    pub(crate) sqlite_journal: String,
    pub(crate) metrics_enabled: bool,
    pub(crate) metrics_host: String,
    pub(crate) metrics_port: u16,
    pub(crate) instance_name: String,
    pub(crate) bootstrap_user: Option<String>,
    pub(crate) bootstrap_password: Option<String>,
}

impl Config {
    pub(crate) fn load(path: Option<&Path>) -> Result<Self> {
        let values = match path {
            Some(path) => {
                let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
                serde_yaml::from_slice::<Option<Mapping>>(&data)?.unwrap_or_default()
            }
            None => Mapping::new(),
        };
        let value = |key: &str| setting(&values, key);
        let data_dir = value("data-dir")
            .or_else(|| value("opengist-home"))
            .map_or_else(default_data_dir, PathBuf::from);
        fs::create_dir_all(&data_dir).context("creating Nibble data directory")?;
        let database_url = database_url(
            &value("db-uri").unwrap_or_else(|| "nibble.db".into()),
            &data_dir,
        )?;
        let key = match value("secret-key") {
            Some(secret) => Sha256::digest(secret.as_bytes()).into(),
            None => read_or_create_key(&data_dir)?,
        };
        let external_url = value("external-url")
            .or_else(|| {
                value("lazycat.trust-key")
                    .and_then(|_| env::var("APPDOMAIN").ok())
                    .map(|host| format!("https://{host}"))
            })
            .map(|raw| parse_external_url(&raw))
            .transpose()?;
        let ssh_mode = value("ssh.git-enabled").unwrap_or_else(|| "builtin".into());
        if !matches!(ssh_mode.as_str(), "builtin" | "host" | "disabled") {
            bail!("ssh.git-enabled must be builtin, host or disabled");
        }
        let (bootstrap_user, bootstrap_password) =
            (value("admin.username"), value("admin.password"));
        if bootstrap_user.is_some() != bootstrap_password.is_some() {
            bail!("set both NIBBLE_ADMIN_USERNAME and NIBBLE_ADMIN_PASSWORD for unattended setup");
        }
        let sqlite_journal = value("sqlite.journal-mode")
            .unwrap_or_else(|| "WAL".into())
            .to_ascii_uppercase();
        if !matches!(
            sqlite_journal.as_str(),
            "DELETE" | "TRUNCATE" | "PERSIST" | "MEMORY" | "WAL" | "OFF"
        ) {
            bail!("invalid sqlite.journal-mode");
        }
        let search_embeddings = crate::gists::EmbeddingConfig::load(value, &data_dir)?;
        Ok(Self {
            data_dir,
            database_url,
            key,
            http_host: value("http.host").unwrap_or_else(|| "0.0.0.0".into()),
            http_port: parsed(value("http.port"), "http.port", 6157)?,
            external_url,
            git_http: parsed(value("http.git-enabled"), "http.git-enabled", true)?,
            ssh_mode,
            ssh_host: parsed(value("ssh.host"), "ssh.host", IpAddr::from([0, 0, 0, 0]))?,
            ssh_port: parsed(value("ssh.port"), "ssh.port", 2222)?,
            ssh_user: value("ssh.username"),
            external_ssh_domain: value("ssh.external-domain"),
            lazycat_trust_key: value("lazycat.trust-key"),
            search_embeddings,
            require_login: parsed(value("require-login"), "require-login", false)?,
            registration_open: !parsed(value("disable-signup"), "disable-signup", false)?,
            comments_enabled: !parsed(value("disable-comments"), "disable-comments", false)?,
            upload_enabled: !parsed(value("disable-file-upload"), "disable-file-upload", false)?,
            ldap: crate::auth::ldap::configure(value)?,
            oidc_provider: crate::oidc::provider(value)?,
            oauth_providers: crate::oauth::providers(value)?,
            github_client_id: value("github.device-client-id")
                .or_else(|| value("github.client-key")),
            gitlab_base_url: crate::gitlab::deployment_url(
                &value("gitlab.base-url").unwrap_or_else(|| "https://gitlab.com".into()),
            )?,
            log_level: value("log-level").unwrap_or_else(|| "info".into()),
            sqlite_journal,
            metrics_enabled: parsed(value("metrics.enabled"), "metrics.enabled", false)?,
            metrics_host: value("metrics.host").unwrap_or_else(|| "127.0.0.1".into()),
            metrics_port: parsed(value("metrics.port"), "metrics.port", 6158)?,
            instance_name: value("custom.name").unwrap_or_else(|| "Nibble".into()),
            bootstrap_user,
            bootstrap_password,
        })
    }
}

fn setting(values: &Mapping, key: &str) -> Option<String> {
    setting_with(values, key, |name| env::var(name).ok())
}

fn setting_with(
    values: &Mapping,
    key: &str,
    env: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let env_key = key.replace(['-', '.'], "_").to_ascii_uppercase();
    for prefix in ["NIBBLE", "OG"] {
        if let Some(value) = env(&format!("{prefix}_{env_key}")).filter(|value| !value.is_empty()) {
            return Some(value);
        }
    }
    let yaml = values.get(key).or_else(|| {
        let mut parts = key.split('.');
        let mut node = values.get(parts.next()?)?;
        for part in parts {
            node = node.get(part)?;
        }
        Some(node)
    });
    match yaml {
        Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
        Some(Value::Bool(value)) => Some(value.to_string()),
        Some(Value::Number(value)) => Some(value.to_string()),
        _ => None,
    }
}

fn parsed<T: FromStr>(value: Option<String>, label: &str, default: T) -> Result<T> {
    match value {
        Some(input) => input
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid {label}")),
        None => Ok(default),
    }
}

fn default_data_dir() -> PathBuf {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map_or_else(
            || PathBuf::from(".nibble"),
            |home| PathBuf::from(home).join(".nibble"),
        )
}

fn database_url(raw: &str, data_dir: &Path) -> Result<String> {
    if raw == "sqlite::memory:"
        || raw.starts_with("postgres://")
        || raw.starts_with("postgresql://")
        || raw.starts_with("mysql://")
    {
        return Ok(raw.into());
    }
    if let Some(url) = raw.strip_prefix("sqlite://") {
        return Ok(if url.contains('?') {
            raw.into()
        } else {
            format!("{raw}?mode=rwc")
        });
    }
    let raw = raw.strip_prefix("file:").unwrap_or(raw);
    let (path, params) = raw.split_once('?').unwrap_or((raw, "mode=rwc"));
    let path = data_dir.join(path);
    let path = std::path::absolute(path).context("resolving database path")?;
    let uri = Url::from_file_path(path).map_err(|()| anyhow::anyhow!("invalid SQLite path"))?;
    let path = uri.path();
    #[cfg(windows)]
    let path = path.strip_prefix('/').unwrap_or(path);
    Ok(format!("sqlite://{path}?{params}"))
}

fn parse_external_url(raw: &str) -> Result<Url> {
    let mut url = Url::parse(raw).context("invalid external-url")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
    {
        bail!("external-url must be an HTTP or HTTPS origin");
    }
    url.set_path("");
    Ok(url)
}

fn read_or_create_key(data_dir: &Path) -> Result<[u8; 32]> {
    use std::io::{ErrorKind, Write};
    let path = data_dir.join("instance.key");
    let decode = |text: String| -> Result<[u8; 32]> {
        URL_SAFE_NO_PAD
            .decode(text.trim())
            .context("decoding instance.key")?
            .try_into()
            .map_err(|_| anyhow::anyhow!("instance.key must contain 32 bytes"))
    };
    match fs::read_to_string(&path) {
        Ok(value) => return decode(value),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("reading instance.key"),
    }
    let mut key = [0_u8; 32];
    OsRng.fill_bytes(&mut key);
    let mut temporary = tempfile::NamedTempFile::new_in(data_dir)?;
    temporary.write_all(URL_SAFE_NO_PAD.encode(key).as_bytes())?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(&path) {
        Ok(_) => Ok(key),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
            decode(fs::read_to_string(&path)?)
        }
        Err(error) => Err(error.error).context("persisting instance.key"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_documented_deployment_contract() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join("config.yml");
        fs::write(
            &config,
            format!(
                "data-dir: {}\nssh.git-enabled: disabled\n",
                dir.path().display()
            ),
        )?;
        let loaded = Config::load(Some(&config))?;
        assert_eq!(loaded.http_port, 6157);
        assert_eq!(loaded.http_host, "0.0.0.0");
        assert!(loaded.git_http);
        assert_eq!(loaded.ssh_port, 2222);
        assert_eq!(loaded.ssh_host, IpAddr::from([0, 0, 0, 0]));
        assert_eq!(loaded.ssh_mode, "disabled");
        assert_eq!(loaded.log_level, "info");
        assert_eq!(loaded.sqlite_journal, "WAL");
        assert!(!loaded.require_login);
        assert!(loaded.registration_open);
        assert!(loaded.comments_enabled);
        assert!(loaded.upload_enabled);
        assert_eq!(loaded.instance_name, "Nibble");
        assert_eq!(loaded.gitlab_base_url.as_str(), "https://gitlab.com/");
        assert!(loaded.search_embeddings.is_none());
        assert!(
            loaded.database_url.contains("nibble.db"),
            "{}",
            loaded.database_url
        );
        Ok(())
    }

    #[test]
    fn nibble_environment_wins_over_og_environment_and_yaml() -> Result<()> {
        let values: Mapping = serde_yaml::from_str("http.port: 7001\n")?;
        let env = |name: &str| match name {
            "NIBBLE_HTTP_PORT" => Some("7003".to_owned()),
            "OG_HTTP_PORT" => Some("7002".to_owned()),
            _ => None,
        };
        assert_eq!(
            setting_with(&values, "http.port", env).as_deref(),
            Some("7003")
        );
        assert_eq!(
            setting_with(&values, "http.port", |name| {
                (name == "OG_HTTP_PORT").then(|| "7002".to_owned())
            })
            .as_deref(),
            Some("7002")
        );
        assert_eq!(
            setting_with(&values, "http.port", |_| None).as_deref(),
            Some("7001")
        );
        // Empty environment assignments fall through, matching deployment docs.
        assert_eq!(
            setting_with(&values, "http.port", |_| Some(String::new())).as_deref(),
            Some("7001")
        );
        Ok(())
    }

    #[test]
    fn original_yaml_keys_support_flat_and_nested_notation() -> Result<()> {
        let config = serde_yaml::from_str(
            "http.port: 8123\nhttp:\n  host: localhost\nssh.git-enabled: disabled\n",
        )?;
        assert_eq!(setting(&config, "http.port").as_deref(), Some("8123"));
        assert_eq!(setting(&config, "http.host").as_deref(), Some("localhost"));
        assert_eq!(
            setting(&config, "ssh.git-enabled").as_deref(),
            Some("disabled")
        );
        Ok(())
    }

    #[test]
    fn stable_installation_key_survives_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(
            read_or_create_key(dir.path())?,
            read_or_create_key(dir.path())?
        );
        Ok(())
    }
}
