use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, OriginalUri, Path, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use serde_json::json;

use crate::{
    App,
    auth::{self, User},
    db::{self, account, gist, ssh_key},
    error::{Error, Result},
    gist_id, gists,
    git::{GitHttpOperation, GitHttpRequest, GitService, GitSshIo, parse_ssh_command},
};

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/git/{owner}/{repo}/{*endpoint}", any(git_http))
        .route("/init/info/refs", get(init_http))
        .route("/{owner}/{repo}/info/refs", any(compat_advertise))
        .route("/{owner}/{repo}/git-upload-pack", any(compat_upload))
        .route("/{owner}/{repo}/git-receive-pack", any(compat_receive))
        .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
}

async fn init_http(
    State(app): State<App>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    if !app.config.git_http || uri.query() != Some("service=git-receive-pack") {
        return Error::missing().into_response();
    }
    let user = match auth::git_user(&app, &headers).await {
        Ok(Some(user)) => user,
        Ok(None) => return git_challenge(),
        Err(error) => return error.into_response(),
    };
    let _guard = app.writer.lock().await;
    let id = uuid::Uuid::new_v4().simple().to_string();
    if let Err(error) = access(
        &app,
        Some(&user),
        &user.username,
        &id,
        GitService::ReceivePack,
    )
    .await
    {
        return error.into_response();
    }
    let target = format!(
        "/git/{}/{id}.git/info/refs?service=git-receive-pack",
        user.username
    );
    (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, target)]).into_response()
}

fn git_challenge() -> Response {
    let mut response = Error::unauthenticated().into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"Nibble Git\""),
    );
    response
}

async fn git_http(
    State(app): State<App>,
    Path((owner, repo, endpoint)): Path<(String, String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    request(
        &app,
        (owner, repo, &endpoint),
        &method,
        uri.query(),
        headers,
        body,
    )
    .await
}

async fn compat_advertise(
    State(app): State<App>,
    Path((owner, repo)): Path<(String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    request(
        &app,
        (owner, repo, "info/refs"),
        &method,
        uri.query(),
        headers,
        body,
    )
    .await
}

async fn compat_upload(
    State(app): State<App>,
    Path((owner, repo)): Path<(String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    request(
        &app,
        (owner, repo, "git-upload-pack"),
        &method,
        uri.query(),
        headers,
        body,
    )
    .await
}

async fn compat_receive(
    State(app): State<App>,
    Path((owner, repo)): Path<(String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    request(
        &app,
        (owner, repo, "git-receive-pack"),
        &method,
        uri.query(),
        headers,
        body,
    )
    .await
}

async fn request(
    app: &App,
    target: (String, String, &str),
    method: &Method,
    query: Option<&str>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !app.config.git_http {
        return Error::missing().into_response();
    }
    let Some(operation) = GitHttpOperation::parse(method.as_str(), target.2, query) else {
        return Error::missing().into_response();
    };
    let user = match auth::git_user(app, &headers).await {
        Ok(user) => user,
        Err(error) => return error.into_response(),
    };
    let write = operation.service() == GitService::ReceivePack;
    let _guard = if write {
        Some(app.writer.lock().await)
    } else {
        None
    };
    let row = match access(
        app,
        user.as_ref(),
        &target.0,
        &target.1,
        operation.service(),
    )
    .await
    {
        Err(error) if user.is_none() && (write || error.is_unauthenticated()) => {
            return git_challenge();
        }
        Ok(row) => row,
        Err(error) => return error.into_response(),
    };
    let id = row.id.clone();
    let call = gists::git_call(app, move |git| {
        let header = |name| headers.get(name).and_then(|value| value.to_str().ok());
        git.http(
            &id,
            GitHttpRequest {
                operation,
                protocol: header("git-protocol"),
                content_type: header("content-type"),
                content_encoding: header("content-encoding"),
                body: &body,
            },
        )
    })
    .await;
    let result = match call {
        Ok(result) => result,
        Err(error) => return error.into_response(),
    };
    if write
        && *method == Method::POST
        && result.status == 200
        && let Err(error) = refresh(app, row).await
    {
        tracing::warn!(?error, "Git write requires metadata reconciliation");
    }
    let status = StatusCode::from_u16(result.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response = Response::new(Body::from(result.body));
    *response.status_mut() = status;
    for (name, value) in result.headers {
        if let (Ok(name), Ok(value)) = (HeaderName::try_from(name), HeaderValue::from_str(&value)) {
            response.headers_mut().append(name, value);
        }
    }
    response
}

pub(crate) async fn access(
    app: &App,
    user: Option<&User>,
    owner: &str,
    repo: &str,
    service: GitService,
) -> Result<gist::Model> {
    let id = repo.strip_suffix(".git").unwrap_or(repo);
    if !gist_id(id) {
        return Err(Error::missing());
    }
    let owner_row = account::Entity::find()
        .filter(account::Column::Username.eq(owner))
        .one(&app.db)
        .await?
        .ok_or_else(Error::missing)?;
    if service == GitService::ReceivePack {
        let user = user.ok_or_else(Error::unauthenticated)?;
        if user.id != owner_row.id {
            return Err(Error::missing());
        }
        user.allow("write")?;
    }
    if gist::Entity::find_by_id(id).one(&app.db).await?.is_none()
        && service == GitService::ReceivePack
    {
        let owner = owner_row.id.clone();
        let now = db::now();
        gist::ActiveModel {
            id: Set(id.into()),
            owner_id: Set(owner),
            visibility: Set("unlisted".into()),
            title: Set(id.into()),
            description: Set(String::new()),
            topics: Set(json!([])),
            archived: Set(false),
            fork_of: Set(None),
            revision: Set(None),
            file_count: Set(0),
            preview_filename: Set(String::new()),
            preview: Set(String::new()),
            search_text: Set(String::new()),
            created_at: Set(now.clone()),
            updated_at: Set(now),
            expires_at: Set(None),
            deleted_at: Set(None),
            pending: Set(None),
        }
        .insert(&app.db)
        .await?;
        let id = id.to_owned();
        gists::git_call(app, move |git| git.init_empty(&id)).await?;
    }
    let row = gists::model(app, id).await?;
    if row.owner_id != owner_row.id {
        return Err(Error::missing());
    }
    if service == GitService::UploadPack {
        if row.visibility == "private" && user.is_none() {
            return Err(Error::unauthenticated());
        }
        gists::can_read(app, user, &row).await?;
    } else if row.archived {
        return Err(Error::conflict("This snippet is archived"));
    } else if row.revision.is_none() {
        let id = row.id.clone();
        gists::git_call(app, move |git| {
            if let Err(error) = git.init_empty(&id)
                && !matches!(
                    error.downcast_ref::<crate::git::GitStoreError>(),
                    Some(crate::git::GitStoreError::RepositoryExists)
                )
            {
                return Err(error);
            }
            Ok(())
        })
        .await?;
    }
    Ok(row)
}

pub(crate) async fn refresh(app: &App, row: gist::Model) -> Result<()> {
    let id = row.id.clone();
    let head = gists::git_call(app, move |git| git.ensure_head(&id)).await?;
    if head.is_some() {
        gists::refresh_locked(app, row).await?;
    }
    Ok(())
}

pub(crate) async fn by_fingerprint(app: &App, fingerprint: &str) -> Result<Option<User>> {
    let key = ssh_key::Entity::find()
        .filter(ssh_key::Column::Fingerprint.eq(fingerprint))
        .one(&app.db)
        .await?;
    if let Some(key) = key {
        auth::user_by_id(app, &key.account_id).await
    } else {
        Ok(None)
    }
}

pub(crate) async fn host_shell(app: App, fingerprint: &str) -> anyhow::Result<()> {
    anyhow::ensure!(app.config.ssh_mode == "host", "host SSH mode is disabled");
    let command = std::env::var("SSH_ORIGINAL_COMMAND")?;
    let command =
        parse_ssh_command(&command).ok_or_else(|| anyhow::anyhow!("unsupported SSH command"))?;
    let user = by_fingerprint(&app, fingerprint)
        .await
        .map_err(|error| anyhow::anyhow!("SSH authentication failed: {error:?}"))?
        .ok_or_else(|| anyhow::anyhow!("SSH key is not registered"))?;
    let row = access(
        &app,
        Some(&user),
        command.owner,
        command.repository,
        command.service,
    )
    .await
    .map_err(|error| anyhow::anyhow!("Git repository unavailable: {error:?}"))?;
    let protocol = std::env::var("GIT_PROTOCOL").ok();
    let id = row.id.clone();
    let service = command.service;
    let status = gists::git_call(&app, move |git| {
        git.ssh(&id, service, protocol.as_deref(), GitSshIo::inherit())
    })
    .await
    .map_err(|error| anyhow::anyhow!("Git service failed: {error:?}"))?;
    if service == GitService::ReceivePack && status.success() {
        let _ = refresh(&app, row).await;
    }
    anyhow::ensure!(status.success(), "Git service exited with {status}");
    Ok(())
}
