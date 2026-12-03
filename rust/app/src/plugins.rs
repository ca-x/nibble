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

async fn catalog(
    State(app): State<App>,
    headers: HeaderMap,
) -> Result<Json<Vec<github::Settings>>> {
    administrator(&app, &headers).await?;
    Ok(Json(vec![github::catalog_entry(&app).await?]))
}

#[derive(Clone)]
pub(crate) struct Runtime {
    ctx: Ctx,
    github: Arc<Mutex<Option<FiberView>>>,
}

impl Runtime {
    pub(crate) fn new() -> Self {
        Self {
            ctx: Ctx::root_with(tokio::runtime::Handle::current()),
            github: Arc::default(),
        }
    }

    pub(crate) fn github(&self) -> Option<Arc<GithubRemote>> {
        self.ctx.get::<GithubRemote>()
    }

    pub(crate) async fn refresh(&self, app: &App) -> anyhow::Result<()> {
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
