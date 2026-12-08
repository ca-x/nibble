use std::{sync::Arc, time::Duration};

use axum::{Json, Router, extract::State, http::HeaderMap, routing::get};
use rutis::{
    Ctx, Plugin,
    host::{CtxHost, FiberView},
};
use serde::Serialize;
use tokio::sync::Mutex;

use crate::{
    App, auth,
    error::{Error, Result},
    github::{self, GithubRemote},
    gitlab,
};

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Descriptor {
    pub(crate) id: &'static str,
    category: &'static str,
    version: &'static str,
}

pub(crate) const GITHUB_GIST: Descriptor = Descriptor {
    id: "github-gist",
    category: "sync",
    version: "0.1.0",
};

pub(crate) const GITLAB_SNIPPETS: Descriptor = Descriptor {
    id: "gitlab-snippets",
    category: "sync",
    version: "0.1.0",
};

pub(crate) const MCP: Descriptor = Descriptor {
    id: "mcp",
    category: "ai",
    version: "0.1.0",
};

pub(crate) async fn enabled(app: &App, github_enabled: bool) -> Result<Vec<&'static str>> {
    let mut ids = Vec::new();
    if github_enabled {
        ids.push(GITHUB_GIST.id);
    }
    if gitlab::enabled(app).await? {
        ids.push(GITLAB_SNIPPETS.id);
    }
    if crate::mcp_settings::enabled(app).await? {
        ids.push(MCP.id);
    }
    Ok(ids)
}

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/api/admin/plugins", get(catalog))
}

pub(crate) async fn administrator(app: &App, headers: &HeaderMap) -> Result<()> {
    let user = auth::require(app, headers).await?;
    user.session_only()?;
    if !user.admin {
        return Err(Error::forbidden());
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(untagged)]
enum CatalogEntry {
    Github(github::Settings),
    Gitlab(gitlab::Settings),
    Mcp(crate::mcp_settings::Settings),
}

async fn catalog(State(app): State<App>, headers: HeaderMap) -> Result<Json<Vec<CatalogEntry>>> {
    administrator(&app, &headers).await?;
    Ok(Json(vec![
        CatalogEntry::Github(github::catalog_entry(&app).await?),
        CatalogEntry::Gitlab(gitlab::catalog_entry(&app).await?),
        CatalogEntry::Mcp(crate::mcp_settings::catalog_entry(&app).await?),
    ]))
}

#[derive(Clone)]
pub(crate) struct Runtime {
    ctx: Ctx,
    github: Arc<Mutex<Option<FiberView>>>,
    gitlab: Arc<Mutex<Option<FiberView>>>,
}

impl Runtime {
    pub(crate) fn new() -> Self {
        Self {
            ctx: Ctx::root_with(tokio::runtime::Handle::current()),
            github: Arc::default(),
            gitlab: Arc::default(),
        }
    }

    pub(crate) fn github(&self) -> Option<Arc<GithubRemote>> {
        self.ctx.get::<GithubRemote>()
    }

    pub(crate) fn gitlab(&self) -> Option<Arc<gitlab::Remote>> {
        self.ctx.get::<gitlab::Remote>()
    }

    pub(crate) async fn refresh(&self, app: &App) -> anyhow::Result<()> {
        self.refresh_github(app).await?;
        let mut mounted = self.gitlab.lock().await;
        if gitlab::configured(app)
            .await
            .map_err(|error| anyhow::anyhow!("reading GitLab plugin settings: {error:?}"))?
        {
            if mounted.is_none() {
                let view = self.ctx.plugin(GitlabSnippets(app.clone()));
                view.clone().await?;
                *mounted = Some(view);
            }
        } else if let Some(view) = mounted.take() {
            view.dispose().await?;
        }
        Ok(())
    }

    async fn refresh_github(&self, app: &App) -> anyhow::Result<()> {
        let mut mounted = self.github.lock().await;
        if github::configured(app).await? {
            if mounted.is_none() {
                let view = self.ctx.plugin(GithubGist(app.clone()));
                view.clone().await?;
                *mounted = Some(view);
            }
        } else if let Some(view) = mounted.take() {
            view.dispose().await?;
        }
        Ok(())
    }

    pub(crate) async fn shutdown(&self) -> anyhow::Result<()> {
        self.ctx.shutdown().await?;
        Ok(())
    }
}

struct GitlabSnippets(App);

impl Plugin for GitlabSnippets {
    type Deps = ();

    fn name(&self) -> &str {
        GITLAB_SNIPPETS.id
    }

    async fn apply(&self, ctx: &Ctx, (): ()) -> rutis::Result {
        let remote = self.0.gitlab.remote.clone();
        ctx.provide(remote.clone())?;
        let app = self.0.clone();
        ctx.interval(Duration::from_secs(60), move || {
            let app = app.clone();
            let remote = remote.clone();
            async move {
                if let Err(error) = gitlab::scheduled(&app, &remote).await {
                    tracing::warn!(?error, "running GitLab sync schedule");
                }
                Ok(())
            }
        })?;
        Ok(())
    }
}

struct GithubGist(App);

impl Plugin for GithubGist {
    type Deps = ();

    fn name(&self) -> &str {
        GITHUB_GIST.id
    }

    async fn apply(&self, ctx: &Ctx, (): ()) -> rutis::Result {
        let remote = GithubRemote::new(&self.0.github);
        ctx.provide(remote.clone())?;
        let app = self.0.clone();
        ctx.interval(Duration::from_secs(60), move || {
            let app = app.clone();
            let remote = remote.clone();
            async move {
                if let Err(error) = github::scheduled(&app, &remote).await {
                    tracing::warn!(?error, "running GitHub sync schedule");
                }
                Ok(())
            }
        })?;
        Ok(())
    }
}
