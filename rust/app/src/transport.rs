#[path = "git/init_http.rs"]
mod init_http;
#[path = "git/names.rs"]
mod names;
pub(crate) use names::canonical_names;
#[path = "git/revision_http.rs"]
mod revision_http;
#[path = "git/web_alias.rs"]
mod web_alias;

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, OriginalUri, Path, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set,
    TransactionTrait,
};
use serde_json::json;

use crate::{
    App,
    auth::{self, User},
    db::{self, gist, ssh_key},
    error::{Error, Result},
    gist_id, gists,
    git::{
        DumbPayload, DumbResource, GitHttpOperation, GitHttpRequest, GitService, GitSshIo,
        PushContext, ReceivedPush, git_name, parse_ssh_command,
    },
};

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/git/{owner}/{repo}/{*endpoint}", any(git_http))
        .route("/{owner}/{repo}/info/refs", any(compat_advertise))
        .route("/{owner}/{repo}/git-upload-pack", any(compat_upload))
        .route("/{owner}/{repo}/git-receive-pack", any(compat_receive))
        .route("/{owner}/{repo}/HEAD", get(compat_head))
        .route("/{owner}/{repo}/objects/{*object}", get(compat_object))
        .route("/{owner}/{repo}", get(web_alias::show))
        .route("/{owner}/{repo}/revisions", get(web_alias::revisions))
        .route("/{owner}/{repo}/rev/{sha}", get(web_alias::snapshot))
        .route(
            "/{owner}/{repo}/comments/{comment}",
            get(web_alias::comment),
        )
        .merge(revision_http::routes())
        .merge(init_http::routes())
        .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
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

async fn compat_head(
    State(app): State<App>,
    Path((owner, repo)): Path<(String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    match DumbResource::parse(method.as_str(), "HEAD", uri.query()) {
        Some(resource) => dumb_response(&app, &owner, &repo, &headers, resource).await,
        None => Error::missing().into_response(),
    }
}

async fn compat_object(
    State(app): State<App>,
    Path((owner, repo, object)): Path<(String, String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let path = format!("objects/{object}");
    match DumbResource::parse(method.as_str(), &path, uri.query()) {
        Some(resource) => dumb_response(&app, &owner, &repo, &headers, resource).await,
        None => Error::missing().into_response(),
    }
}

async fn dumb_response(
    app: &App,
    owner: &str,
    repo: &str,
    headers: &HeaderMap,
    resource: DumbResource,
) -> Response {
    if !app.config.git_http {
        return Error::missing().into_response();
    }
    let content_type = resource.content_type();
    let result = async {
        let user = auth::git_user(app, headers).await?;
        let row = access(app, user.as_ref(), owner, repo, GitService::UploadPack).await?;
        let payload = gists::git_call(app, move |git| git.dumb(&row.id, resource)).await?;
        payload.ok_or_else(Error::missing)
    }
    .await;
    let (len, body) = match result {
        Ok(DumbPayload::Text(text)) => (text.len() as u64, Body::from(text)),
        Ok(DumbPayload::File { file, len }) => {
            let file = tokio::fs::File::from_std(file);
            (
                len,
                Body::from_stream(tokio_util::io::ReaderStream::new(file)),
            )
        }
        Err(error) if error.is_unauthenticated() => return git_challenge(),
        Err(error) => return error.into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CONTENT_LENGTH, len.to_string()),
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        body,
    )
        .into_response()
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
        if let Some(resource) = DumbResource::parse(method.as_str(), target.2, query) {
            return dumb_response(app, &target.0, &target.1, &headers, resource).await;
        }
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
    serve_http(app, row, operation, headers, body).await
}

async fn serve_http(
    app: &App,
    row: gist::Model,
    operation: GitHttpOperation,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let id = row.id.clone();
    let receiving = operation == GitHttpOperation::Rpc(GitService::ReceivePack);
    let push_context = receiving.then(|| push_context(&row));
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
                push_context,
            },
        )
    })
    .await;
    let mut result = match call {
        Ok(result) => result,
        Err(error) => return error.into_response(),
    };
    if let Some(push) = result.push.take()
        && let Err(error) = publish_push_options(app, push).await
    {
        return error.into_response();
    }
    if receiving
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

/// Creates the independent owner-scoped mapping table alongside the application schema.
pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    names::migrate(db).await
}

/// Reads a repository by stable ID or by one of its owner-scoped aliases.
pub(crate) async fn resolve_repository(
    app: &App,
    owner: &str,
    repo: &str,
) -> Result<Option<gist::Model>> {
    if gist_id(repo)
        && let Some(row) = gist::Entity::find_by_id(repo)
            .filter(gist::Column::OwnerId.eq(owner))
            .one(&app.db)
            .await?
    {
        return Ok(Some(row));
    }
    let Some(name) = git_name(repo) else {
        return Ok(None);
    };
    let Some(id) = names::resolve(&app.db, owner, &name).await? else {
        return Ok(None);
    };
    Ok(gist::Entity::find_by_id(id)
        .filter(gist::Column::OwnerId.eq(owner))
        .one(&app.db)
        .await?)
}

/// Returns the preferred clone name without invalidating previous aliases.
pub(crate) async fn canonical_name(app: &App, owner: &str, id: &str) -> Result<Option<String>> {
    Ok(names::canonical(&app.db, owner, id).await?)
}

pub(crate) async fn claim_name(
    db: &sea_orm::DatabaseTransaction,
    owner: &str,
    id: &str,
    name: &str,
) -> Result<()> {
    if !names::claim(db, owner, id, name).await? {
        return Err(Error::conflict("This custom URL is already in use"));
    }
    Ok(())
}

pub(crate) async fn access(
    app: &App,
    user: Option<&User>,
    owner: &str,
    repo: &str,
    service: GitService,
) -> Result<gist::Model> {
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if !gist_id(repo) && git_name(repo).is_none() {
        return Err(Error::missing());
    }
    let owner_row = auth::names::resolve(&app.db, owner)
        .await?
        .ok_or_else(Error::missing)?;
    let write = service == GitService::ReceivePack;
    if write {
        let user = user.ok_or_else(Error::unauthenticated)?;
        if user.id != owner_row.id {
            return Err(Error::missing());
        }
        user.allow("write")?;
    }
    let resolved = resolve_repository(app, &owner_row.id, repo).await?;
    let row = match resolved {
        Some(row) => gists::model(app, &row.id).await?,
        None if write => {
            let name = git_name(repo).ok_or_else(Error::missing)?;
            reserve_repository(app, &owner_row.id, Some(&name)).await?
        }
        None => return Err(Error::missing()),
    };
    if write {
        if row.archived {
            return Err(Error::conflict("This snippet is archived"));
        }
        prepare_repository(app, &row).await?;
    } else {
        if row.visibility == "private" && user.is_none() {
            return Err(Error::unauthenticated());
        }
        gists::can_read(app, user, &row).await?;
    }
    Ok(row)
}

async fn reserve_repository(app: &App, owner: &str, name: Option<&str>) -> Result<gist::Model> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let now = db::now();
    let txn = app.db.begin().await?;
    let row = gist::ActiveModel {
        id: Set(id.clone()),
        owner_id: Set(owner.to_owned()),
        visibility: Set("unlisted".into()),
        title: Set(name.map_or_else(|| format!("gist:{id}"), str::to_owned)),
        description: Set(String::new()),
        topics: Set(json!([])),
        archived: Set(false),
        history_enabled: Set(true),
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
    .insert(&txn)
    .await?;
    if let Some(name) = name
        && !names::claim(&txn, owner, &id, name).await?
    {
        txn.rollback().await?;
        let existing = resolve_repository(app, owner, name)
            .await?
            .ok_or_else(Error::missing)?;
        return gists::model(app, &existing.id).await;
    }
    txn.commit().await?;
    Ok(row)
}

async fn prepare_repository(app: &App, row: &gist::Model) -> Result<()> {
    if row.revision.is_some() {
        return Ok(());
    }
    let id = row.id.clone();
    gists::git_call(app, move |git| match git.init_empty(&id) {
        Err(error)
            if matches!(
                error.downcast_ref(),
                Some(crate::git::GitStoreError::RepositoryExists)
            ) =>
        {
            Ok(())
        }
        result => result,
    })
    .await
}

pub(crate) fn push_context(row: &gist::Model) -> PushContext {
    PushContext {
        owner_id: row.owner_id.clone(),
        version: row.updated_at.clone(),
        started_at: chrono::Utc::now(),
    }
}

/// Applies a push receipt once by comparing the authorized row version in the database.
pub(crate) async fn publish_push_options(app: &App, push: ReceivedPush) -> Result<()> {
    let txn = app.db.begin().await?;
    let row = gist::Entity::find_by_id(&push.id).one(&txn).await?;
    if row.as_ref().is_some_and(|row| {
        row.owner_id == push.context.owner_id
            && row.updated_at == push.context.version
            && row.pending.is_some()
    }) {
        txn.rollback().await?;
        return Ok(());
    }
    if let Some(row) = row.filter(|row| {
        row.owner_id == push.context.owner_id
            && row.updated_at == push.context.version
            && row.deleted_at.is_none()
            && !row.archived
            && row.pending.is_none()
            && row
                .expires_at
                .as_ref()
                .is_none_or(|expiry| expiry > &db::now())
    }) {
        let initial = row.revision.is_none();
        let mut update = gist::ActiveModel::from(row);
        if let Some(value) = &push.options.title {
            update.title = Set(value.clone());
        }
        if let Some(value) = &push.options.description {
            update.description = Set(value.clone());
        }
        if let Some(value) = push.options.visibility {
            update.visibility = Set(value.into());
        }
        if let Some(value) = &push.options.topics {
            update.topics = Set(json!(value));
        }
        if initial && let Some(value) = push.options.expires_at {
            update.expires_at = Set(Some(
                value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            ));
        }
        update.updated_at = Set(db::next_version(&push.context.version));
        let updated = gist::Entity::update_many()
            .set(update)
            .filter(gist::Column::Id.eq(&push.id))
            .filter(gist::Column::OwnerId.eq(&push.context.owner_id))
            .filter(gist::Column::UpdatedAt.eq(&push.context.version))
            .filter(gist::Column::Pending.is_null())
            .filter(gist::Column::DeletedAt.is_null())
            .exec(&txn)
            .await?;
        if updated.rows_affected == 1
            && let Some(name) = &push.options.name
        {
            names::claim(&txn, &push.context.owner_id, &push.id, name).await?;
        }
    }
    txn.commit().await?;
    gists::git_call(app, move |git| push.acknowledge(git)).await
}

/// Recovers receipts written before process interruption, without replaying newer metadata.
pub(crate) async fn reconcile_push_options(app: &App) -> Result<()> {
    let _guard = app.writer.lock().await;
    let pushes = gists::git_call(app, |git| git.recover_push_options()).await?;
    for push in pushes {
        publish_push_options(app, push).await?;
    }
    Ok(())
}

/// Replays one gist after its Web write intent was cleared while holding the writer.
pub(crate) async fn reconcile_repository_push_options(app: &App, id: &str) -> Result<()> {
    let id = id.to_owned();
    let pushes = gists::git_call(app, move |git| git.recover_repository_push_options(&id)).await?;
    for push in pushes {
        publish_push_options(app, push).await?;
    }
    Ok(())
}

pub(crate) async fn refresh(app: &App, row: gist::Model) -> Result<()> {
    let id = row.id.clone();
    let head = gists::git_call(app, move |git| git.ensure_head(&id)).await?;
    if head.is_some() {
        let current = gists::model(app, &row.id).await?;
        if current.pending.is_none() {
            gists::refresh_locked(app, current).await?;
        }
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
    let context = (service == GitService::ReceivePack).then(|| push_context(&row));
    let result = gists::git_call(&app, move |git| {
        git.ssh(
            &id,
            service,
            protocol.as_deref(),
            GitSshIo::inherit(),
            context,
        )
    })
    .await
    .map_err(|error| anyhow::anyhow!("Git service failed: {error:?}"))?;
    if let Some(push) = result.push {
        publish_push_options(&app, push).await.map_err(|error| {
            anyhow::anyhow!("Git push metadata pending reconciliation: {error:?}")
        })?;
    }
    if service == GitService::ReceivePack && result.status.success() {
        let _ = refresh(&app, row).await;
    }
    anyhow::ensure!(
        result.status.success(),
        "Git service exited with {}",
        result.status
    );
    Ok(())
}

#[cfg(test)]
#[path = "git/app_tests.rs"]
mod tests;
