mod ai_settings;
mod assistant;
mod auth;
mod branding;
mod builtin_ssh;
mod compat_api;
mod config;
mod db;
mod error;
mod gists;
mod git;
mod github;
mod gitlab;
mod invite;
mod mcp;
mod mcp_settings;
mod oauth;
mod oidc;
mod plugins;
mod search_settings;
mod secrets;
mod shares;
mod snippet_sync;
mod totp;
mod transport;

use std::{
    fs::{self, OpenOptions},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
};

use anyhow::{Context, Result};
use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderName, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use clap::{Parser, Subcommand};
use config::Config;
use git::GitStore;
use github::Github;
use sea_orm::DatabaseConnection;
use tokio::sync::{Mutex, Semaphore};
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(version, about, propagate_version = true)]
struct Args {
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    Serve,
    Admin {
        #[command(subcommand)]
        command: Admin,
    },
    /// Run a Git command restricted to a registered SSH key.
    SshShell {
        #[arg(long)]
        fingerprint: String,
    },
}

#[derive(Subcommand)]
enum Admin {
    CreateUser {
        username: String,
        #[arg(long)]
        admin: bool,
    },
    Reconcile,
}

#[derive(Clone)]
pub(crate) struct App {
    config: Arc<Config>,
    db: DatabaseConnection,
    git: Arc<GitStore>,
    github: Arc<Github>,
    gitlab: Arc<gitlab::Gitlab>,
    plugins: plugins::Runtime,
    oauth: Arc<oauth::Flows>,
    oidc: Arc<oidc::Flows>,
    shares: Arc<shares::Checks>,
    search: Arc<gists::Search>,
    writer: Arc<Mutex<()>>,
    account_writer: Arc<Mutex<()>>,
    password_checks: Arc<Semaphore>,
}

impl App {
    async fn new(config: Config) -> Result<Self> {
        let db = db::connect(&config).await?;
        let git = GitStore::new(config.data_dir.join("repos"));
        let gitlab = gitlab::Gitlab::new(config.gitlab_base_url.clone())?;
        let search = gists::Search::new(config.search_embeddings.clone())?;
        Ok(Self {
            git: Arc::new(git),
            config: Arc::new(config),
            db,
            github: Arc::new(Github::new()?),
            gitlab: Arc::new(gitlab),
            plugins: plugins::Runtime::new(),
            oauth: Arc::default(),
            oidc: Arc::default(),
            shares: Arc::default(),
            search: Arc::new(search),
            writer: Arc::default(),
            account_writer: Arc::default(),
            password_checks: Arc::new(Semaphore::new(4)),
        })
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let config = Config::load(args.config.as_deref())?;
    let log =
        EnvFilter::try_from_default_env().or_else(|_| EnvFilter::try_new(&config.log_level))?;
    tracing_subscriber::fmt()
        .with_env_filter(log)
        .with_writer(std::io::stderr)
        .init();
    if let Some(Command::SshShell { fingerprint }) = args.command {
        return transport::host_shell(App::new(config).await?, &fingerprint).await;
    }
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(config.data_dir.join("instance.lock"))?;
    lock.try_lock()
        .context("another Nibble server is using this data directory")?;
    let app = App::new(config).await?;
    search_settings::apply(&app).await?;
    match args.command {
        None | Some(Command::Serve) => serve(app).await?,
        Some(Command::Admin {
            command: Admin::CreateUser { username, admin },
        }) => {
            use std::io::BufRead;
            let mut input = String::new();
            std::io::stdin().lock().read_line(&mut input)?;
            let user = auth::cli_create(
                &app,
                &username,
                input.trim_end_matches(['\r', '\n']).into(),
                admin,
            )
            .await
            .map_err(|error| anyhow::anyhow!("could not create account: {error:?}"))?;
            println!("Created account {}", user.username);
        }
        Some(Command::Admin {
            command: Admin::Reconcile,
        }) => {
            let count = reconcile(&app).await?;
            println!("Checked {count} repositories");
        }
        Some(Command::SshShell { .. }) => unreachable!("SSH mode returned before locking"),
    }
    Ok(())
}

async fn serve(app: App) -> Result<()> {
    auth::bootstrap(&app)
        .await
        .map_err(|error| anyhow::anyhow!("instance setup failed: {error:?}"))?;
    reconcile(&app).await?;
    app.plugins.refresh(&app).await?;
    let plugins = app.plugins.clone();
    let ssh = builtin_ssh::listen(&app).await?;
    let metrics = if app.config.metrics_enabled {
        let metrics = tokio::net::TcpListener::bind((
            app.config.metrics_host.as_str(),
            app.config.metrics_port,
        ))
        .await?;
        Some(tokio::spawn(async move {
            let router = Router::new().route(
                "/metrics",
                get(|| async { "# TYPE nibble_up gauge\nnibble_up 1\n" }),
            );
            if let Err(error) = axum::serve(metrics, router).await {
                tracing::warn!(%error, "metrics listener stopped");
            }
        }))
    } else {
        None
    };
    let host = app.config.http_host.clone();
    let port = app.config.http_port;
    let router = router(app);
    let result = if host.starts_with('/') {
        #[cfg(unix)]
        {
            if let Ok(metadata) = fs::symlink_metadata(&host) {
                use std::os::unix::fs::FileTypeExt;
                anyhow::ensure!(
                    metadata.file_type().is_socket(),
                    "HTTP socket path is occupied"
                );
                anyhow::ensure!(
                    std::os::unix::net::UnixStream::connect(&host).is_err(),
                    "HTTP socket is in use"
                );
                fs::remove_file(&host)?;
            }
            let listener = tokio::net::UnixListener::bind(&host)?;
            tracing::info!(path = host, "Nibble is listening");
            let result = axum::serve(listener, router)
                .with_graceful_shutdown(shutdown())
                .await;
            if let Err(error) = fs::remove_file(&host) {
                tracing::warn!(%error, "could not remove HTTP socket");
            }
            result
        }
        #[cfg(not(unix))]
        anyhow::bail!("HTTP Unix socket requires a Unix host")
    } else {
        let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
        let address: SocketAddr = listener.local_addr()?;
        tracing::info!(%address, "Nibble is listening");
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown())
            .await
    };
    plugins.shutdown().await?;
    if let Some(ssh) = ssh {
        ssh.abort();
    }
    if let Some(metrics) = metrics {
        metrics.abort();
    }
    result.context("serving HTTP")
}

async fn reconcile(app: &App) -> Result<usize> {
    async fn push_options(app: &App) -> Result<()> {
        transport::reconcile_push_options(app)
            .await
            .map_err(|error| anyhow::anyhow!("Git push options reconciliation failed: {error:?}"))
    }
    push_options(app).await?;
    let count = gists::reconcile(app)
        .await
        .map_err(|error| anyhow::anyhow!("Git reconciliation failed: {error:?}"))?;
    push_options(app).await?;
    Ok(count)
}

fn router(app: App) -> Router {
    Router::new()
        .route("/healthcheck", get(health))
        .route("/gists/by-name/{owner}/{repo}", get(gists::named_http))
        .merge(auth::routes())
        .merge(branding::routes())
        .merge(compat_api::routes())
        .merge(gists::routes())
        .merge(github::routes())
        .merge(gitlab::routes())
        .merge(invite::routes())
        .merge(oauth::routes())
        .merge(oidc::routes())
        .merge(plugins::routes())
        .merge(mcp_settings::routes())
        .merge(search_settings::routes())
        .merge(ai_settings::routes())
        .merge(assistant::routes())
        .merge(shares::routes())
        .merge(totp::routes())
        .merge(transport::routes())
        .route(mcp::ENDPOINT, any(mcp::http))
        .fallback(frontend)
        .layer(middleware::from_fn_with_state(app.clone(), request_policy))
        .layer(TraceLayer::new_for_http())
        .with_state(app)
}

async fn health(State(app): State<App>) -> StatusCode {
    if app.db.ping().await.is_ok() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

async fn request_policy(State(app): State<App>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let is_api = path.starts_with("/api/");
    let share_policy = shares::ResponsePolicy::for_path(path);
    let forbidden = || {
        let mut response = error::Error::forbidden().into_response();
        share_policy.apply(response.headers_mut());
        response
    };
    if is_api && !request.method().is_safe() {
        let headers = request.headers();
        if headers.get("sec-fetch-site").is_some_and(|value| {
            value == "cross-site" || (share_policy.is_api() && value == "same-site")
        }) {
            return forbidden();
        }
        if let Some(origin) = headers.get(header::ORIGIN) {
            let matching = origin
                .to_str()
                .ok()
                .and_then(|raw| url::Url::parse(raw).ok())
                .is_some_and(|origin| {
                    if let Some(url) = &app.config.external_url {
                        return origin.origin() == url.origin();
                    }
                    let local = headers
                        .get(header::HOST)
                        .or_else(|| headers.get(":authority"))
                        .and_then(|host| host.to_str().ok());
                    let request_origin = local.and_then(|host| {
                        url::Url::parse(&format!("{}://{host}", origin.scheme())).ok()
                    });
                    request_origin.is_some_and(|target| origin.origin() == target.origin())
                });
            if !matching {
                return forbidden();
            }
        }
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    if is_api {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
    share_policy.apply(headers);
    response
}

#[cfg(nibble_web)]
#[derive(rust_embed::RustEmbed)]
#[folder = "$CARGO_MANIFEST_DIR/../../web/dist/"]
struct Web;

async fn frontend(request: Request) -> Response {
    let path = request.uri().path().trim_start_matches('/');
    if !request.method().is_safe() || path.starts_with("api/") || path.starts_with("git/") {
        return error::Error::missing().into_response();
    }
    #[cfg(nibble_web)]
    {
        let is_asset = path
            .rsplit('/')
            .next()
            .is_some_and(|part| part.contains('.'));
        let file = if is_asset { path } else { "index.html" };
        if let Some(asset) = Web::get(file) {
            let mime = mime_guess::from_path(file).first_or_octet_stream();
            let cache = if file.starts_with("assets/") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            let mut response = Response::new(Body::from(asset.data));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(mime.as_ref())
                    .unwrap_or(HeaderValue::from_static("application/octet-stream")),
            );
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
            if !request.uri().path().starts_with("/embed/") {
                response.headers_mut().insert(
                    HeaderName::from_static("content-security-policy"),
                    HeaderValue::from_static(
                        "frame-ancestors 'self'; base-uri 'self'; object-src 'none'",
                    ),
                );
            }
            response
        } else {
            error::Error::missing().into_response()
        }
    }
    #[cfg(not(nibble_web))]
    (
        StatusCode::SERVICE_UNAVAILABLE,
        "Build the Nibble web app using npm run build in web/.",
    )
        .into_response()
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

pub(crate) fn gist_id(value: &str) -> bool {
    (1..=100).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

#[cfg(test)]
mod tests;
