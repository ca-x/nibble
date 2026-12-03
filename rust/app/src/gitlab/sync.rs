use std::collections::HashSet;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set, TransactionTrait, sea_query::Expr,
};
use serde::{Deserialize, Serialize};

use super::{
    Remote, browser_user, configured, connection, credential, remote,
    remote::{CreateError, snippet_id},
    required_connection,
    store::{account, intent, link},
};
use crate::{
    App,
    auth::{self, User},
    db::{self, gist},
    error::{Error, Result},
    gists::{self, Edit, Visibility},
    snippet_sync::{RemoteSnippets, Snapshot, push_linked},
};

#[derive(Default, Serialize)]
pub(super) struct SyncResult {
    imported: usize,
    updated: usize,
    pushed: usize,
    conflicts: usize,
    skipped: usize,
    #[serde(skip)]
    conflicted: HashSet<String>,
}

impl SyncResult {
    fn conflict(&mut self, gist_id: String) {
        if self.conflicted.insert(gist_id) {
            self.conflicts += 1;
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Pull,
    Push,
    Both,
}

impl Mode {
    fn from_account(row: &account::Model) -> Option<Self> {
        match (row.auto_pull, row.auto_push) {
            (true, true) => Some(Self::Both),
            (true, false) => Some(Self::Pull),
            (false, true) => Some(Self::Push),
            (false, false) => None,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct RunQuery {
    mode: Option<Mode>,
}

pub(super) async fn run(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<RunQuery>,
) -> Result<Json<SyncResult>> {
    let user = browser_user(&app, &headers).await?;
    let _serial = app.gitlab.serial.lock().await;
    let remote = remote(&app).await?;
    let account = required_connection(&app, &user.id).await?;
    let mode = query
        .mode
        .or_else(|| Mode::from_account(&account))
        .unwrap_or(Mode::Pull);
    Ok(Json(
        record_sync(&app, &remote, &user, &account, mode).await?,
    ))
}

pub(crate) async fn scheduled(app: &App, remote: &Remote) -> anyhow::Result<()> {
    let accounts = account::Entity::find()
        .filter(
            sea_orm::Condition::any()
                .add(account::Column::AutoPull.eq(true))
                .add(account::Column::AutoPush.eq(true)),
        )
        .all(&app.db)
        .await?;
    for candidate in accounts.iter().filter(|row| due(row)) {
        let _serial = app.gitlab.serial.lock().await;
        if !configured(app)
            .await
            .map_err(|error| anyhow::anyhow!("checking GitLab plugin: {error:?}"))?
        {
            break;
        }
        let row = connection(app, &candidate.account_id)
            .await
            .map_err(|error| anyhow::anyhow!("reading GitLab account: {error:?}"))?;
        if let Some(row) = row.filter(due)
            && let Some(mode) = Mode::from_account(&row)
            && let Ok(Some(user)) = auth::user_by_id(app, &row.account_id).await
        {
            let _ = record_sync(app, remote, &user, &row, mode).await;
        }
    }
    Ok(())
}

fn due(row: &account::Model) -> bool {
    row.last_sync
        .as_deref()
        .and_then(|date| chrono::DateTime::parse_from_rfc3339(date).ok())
        .is_none_or(|time| {
            chrono::Utc::now().signed_duration_since(time).num_minutes()
                >= i64::from(row.interval_minutes)
        })
}

async fn record_sync(
    app: &App,
    remote: &Remote,
    user: &User,
    row: &account::Model,
    mode: Mode,
) -> Result<SyncResult> {
    let result = synchronize(app, remote, user, row, mode).await;
    let error = match &result {
        Ok(report) if report.conflicts > 0 || report.skipped > 0 => Some(format!(
            "{} conflict(s), {} skipped",
            report.conflicts, report.skipped
        )),
        Ok(_) => None,
        Err(_) => Some("GitLab sync failed. Check the connection and try again.".to_owned()),
    };
    account::Entity::update_many()
        .filter(account::Column::AccountId.eq(&row.account_id))
        .filter(account::Column::Namespace.eq(&row.namespace))
        .filter(account::Column::Credential.eq(&row.credential))
        .col_expr(account::Column::LastSync, Expr::value(Some(db::now())))
        .col_expr(account::Column::Error, Expr::value(error))
        .exec(&app.db)
        .await?;
    result
}

async fn synchronize(
    app: &App,
    remote: &Remote,
    user: &User,
    row: &account::Model,
    mode: Mode,
) -> Result<SyncResult> {
    let access = credential(app, row)?;
    let mut report = SyncResult::default();
    if matches!(mode, Mode::Pull | Mode::Both) {
        pull_all(app, remote, user, row, &access, &mut report).await?;
    }
    if matches!(mode, Mode::Push | Mode::Both) {
        push_changes(app, remote, user, row, &access, &mut report).await?;
    }
    Ok(report)
}

async fn pull_all(
    app: &App,
    remote: &Remote,
    user: &User,
    row: &account::Model,
    access: &str,
    report: &mut SyncResult,
) -> Result<()> {
    let remote_owner = snippet_id(&row.remote_user_id)?;
    for page in 1..=1000 {
        remote_enabled(app, row).await?;
        let page = remote.list(access, &row.remote_user_id, page).await?;
        for id in page.ids {
            let snapshot = match remote.snapshot(access, &id, Some(remote_owner)).await {
                Ok(value) => value,
                Err(error) if error.is_client_error() => {
                    report.skipped += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            remote_enabled(app, row).await?;
            let _writer = app.writer.lock().await;
            match apply_pull(app, user, row, &id, snapshot, report).await {
                Ok(()) => (),
                Err(error) if error.is_client_error() => report.skipped += 1,
                Err(error) => return Err(error),
            }
        }
        if page.last {
            return Ok(());
        }
    }
    Err(Error::upstream(
        "GitLab Snippets pagination exceeded the supported length",
    ))
}

async fn remote_enabled(app: &App, row: &account::Model) -> Result<()> {
    if configured(app).await?
        && connection(app, &row.account_id)
            .await?
            .is_some_and(|current| current.credential == row.credential)
    {
        Ok(())
    } else {
        Err(Error::conflict("GitLab connection changed during sync"))
    }
}

async fn local_snapshot(app: &App, row: &gist::Model) -> Result<Snapshot> {
    Ok(Snapshot {
        title: Some(if row.title.is_empty() {
            "Untitled snippet".to_owned()
        } else {
            row.title.clone()
        }),
        description: row.description.clone(),
        public: row.visibility == "public",
        files: gists::snapshot(app, row).await?,
    })
}

async fn apply_pull(
    app: &App,
    user: &User,
    account: &account::Model,
    id: &str,
    remote: Snapshot,
    report: &mut SyncResult,
) -> Result<()> {
    let remote_hash = remote.hash()?;
    let key = (user.id.clone(), account.namespace.clone(), id.to_owned());
    if let Some(link) = link::Entity::find_by_id(key).one(&app.db).await? {
        if remote_hash == link.remote_digest {
            return Ok(());
        }
        let row = match gists::model(app, &link.gist_id).await {
            Ok(row) if row.owner_id == user.id && !row.archived => row,
            Ok(_) => return Ok(()),
            Err(error) if error.is_client_error() => return Ok(()),
            Err(error) => return Err(error),
        };
        let row = gists::refresh_locked(app, row).await?;
        let local = local_snapshot(app, &row).await?;
        let local_hash = local.hash()?;
        if local_hash == remote_hash {
            update_link(app, &link, local_hash, remote_hash).await?;
            return Ok(());
        }
        if local_hash != link.local_digest {
            report.conflict(row.id);
            return Ok(());
        }
        let visibility = if !remote.public && row.visibility == "public" {
            Visibility::Private
        } else {
            Visibility::parse(&row.visibility)
        };
        let edit = Edit {
            title: remote.title.unwrap_or_default(),
            description: remote.description,
            visibility,
            topics: serde_json::from_value(row.topics.clone())?,
            files: remote.files,
            message: "Pull from GitLab".into(),
            archived: None,
            revision: row.revision.clone(),
            version: Some(row.updated_at.clone()),
            expires_at: row.expires_at.clone(),
        };
        let changed = gists::edit_locked(app, user, row, edit).await?;
        update_link(
            app,
            &link,
            local_snapshot(app, &changed).await?.hash()?,
            remote_hash,
        )
        .await?;
        report.updated += 1;
        return Ok(());
    }
    let pending = intent::Entity::find()
        .filter(intent::Column::OwnerId.eq(&user.id))
        .filter(intent::Column::Namespace.eq(&account.namespace))
        .filter(
            sea_orm::Condition::any()
                .add(intent::Column::RemoteId.eq(id))
                .add(
                    sea_orm::Condition::all()
                        .add(intent::Column::RemoteId.is_null())
                        .add(intent::Column::LocalDigest.eq(&remote_hash)),
                ),
        )
        .one(&app.db)
        .await?;
    if pending.is_some() {
        // A pull must not create a second local gist while its export is unsettled.
        report.skipped += 1;
        return Ok(());
    }
    let fixed_id = auth::digest(&format!("gitlab\0{}\0{}\0{id}", user.id, account.namespace));
    let local_id = &fixed_id[..32];
    let visibility = if remote.public {
        Visibility::Public
    } else {
        Visibility::Private
    };
    let edit = Edit {
        title: remote.title.unwrap_or_default(),
        description: remote.description,
        visibility,
        topics: vec![],
        files: remote.files,
        message: "Import from GitLab".into(),
        archived: None,
        revision: None,
        version: None,
        expires_at: None,
    };
    let row = gists::create_locked(app, user, edit, None, Some(local_id.to_owned())).await?;
    let local_hash = local_snapshot(app, &row).await?.hash()?;
    if local_hash != remote_hash {
        // A prior import may have been committed before the link. Do not infer a baseline when they now differ.
        report.conflict(row.id);
        return Ok(());
    }
    insert_link(&app.db, account, id, &row.id, local_hash, remote_hash).await?;
    report.imported += 1;
    Ok(())
}

async fn insert_link(
    db: &impl sea_orm::ConnectionTrait,
    account: &account::Model,
    id: &str,
    gist_id: &str,
    local_digest: String,
    remote_digest: String,
) -> Result<()> {
    link::ActiveModel {
        owner_id: Set(account.account_id.clone()),
        namespace: Set(account.namespace.clone()),
        remote_id: Set(id.to_owned()),
        gist_id: Set(gist_id.to_owned()),
        local_digest: Set(local_digest),
        remote_digest: Set(remote_digest),
    }
    .insert(db)
    .await?;
    Ok(())
}

async fn update_link(app: &App, link: &link::Model, local: String, remote: String) -> Result<()> {
    if local == link.local_digest && remote == link.remote_digest {
        return Ok(());
    }
    let result = link::Entity::update_many()
        .filter(link::Column::GistId.eq(&link.gist_id))
        .filter(link::Column::LocalDigest.eq(&link.local_digest))
        .filter(link::Column::RemoteDigest.eq(&link.remote_digest))
        .col_expr(link::Column::LocalDigest, Expr::value(local))
        .col_expr(link::Column::RemoteDigest, Expr::value(remote))
        .exec(&app.db)
        .await?;
    if result.rows_affected == 0 {
        return Err(Error::conflict("GitLab sync baseline changed. Try again."));
    }
    Ok(())
}

async fn push_changes(
    app: &App,
    remote: &Remote,
    user: &User,
    account: &account::Model,
    access: &str,
    report: &mut SyncResult,
) -> Result<()> {
    let links = link::Entity::find()
        .filter(link::Column::OwnerId.eq(&user.id))
        .filter(link::Column::Namespace.eq(&account.namespace))
        .all(&app.db)
        .await?;
    for link in links {
        if report.conflicted.contains(&link.gist_id) {
            continue;
        }
        remote_enabled(app, account).await?;
        let _writer = app.writer.lock().await;
        let row = match gists::model(app, &link.gist_id).await {
            Ok(row) if row.owner_id == user.id && !row.archived && row.visibility != "private" => {
                row
            }
            Ok(_) => continue,
            Err(error) if error.is_client_error() => continue,
            Err(error) => return Err(error),
        };
        let row = gists::refresh_locked(app, row).await?;
        if row.visibility == "private" || row.archived || row.owner_id != user.id {
            continue;
        }
        let local = match local_snapshot(app, &row).await {
            Ok(local) => local,
            Err(error) if error.is_client_error() => {
                report.skipped += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        let local_hash = local.hash()?;
        if local_hash == link.local_digest {
            continue;
        }
        match update_remote(app, remote, access, &link, &local, local_hash).await {
            Ok(()) => report.pushed += 1,
            Err(error) if error.is_conflict() => report.conflict(link.gist_id),
            Err(error) if error.is_client_error() => report.skipped += 1,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

async fn update_remote(
    app: &App,
    remote: &Remote,
    access: &str,
    link: &link::Model,
    local: &Snapshot,
    local_hash: String,
) -> Result<()> {
    let remote_hash = push_linked(
        remote,
        access,
        &link.remote_id,
        &link.remote_digest,
        local,
        &local_hash,
    )
    .await?;
    update_link(app, link, local_hash, remote_hash).await
}

#[derive(Serialize)]
pub(super) struct Export {
    url: String,
}

#[derive(Serialize)]
pub(super) struct ExportState {
    url: Option<String>,
    recovery_required: bool,
}

pub(super) async fn export_state(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<ExportState>> {
    let user = browser_user(&app, &headers).await?;
    let row = gists::model(&app, &id).await?;
    if row.owner_id != user.id || row.archived || row.visibility == "private" {
        return Err(Error::missing());
    }
    let remote = remote(&app).await?;
    let account = required_connection(&app, &user.id).await?;
    let linked = link::Entity::find()
        .filter(link::Column::GistId.eq(&id))
        .filter(link::Column::OwnerId.eq(&user.id))
        .filter(link::Column::Namespace.eq(&account.namespace))
        .one(&app.db)
        .await?;
    let pending = intent::Entity::find_by_id(&id).one(&app.db).await?;
    Ok(Json(ExportState {
        url: linked.map(|row| remote.snippet_url(&row.remote_id)),
        recovery_required: pending
            .is_some_and(|row| row.owner_id == user.id && row.namespace == account.namespace),
    }))
}

pub(super) async fn push(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Export>> {
    let user = browser_user(&app, &headers).await?;
    let _serial = app.gitlab.serial.lock().await;
    let remote = remote(&app).await?;
    let account = required_connection(&app, &user.id).await?;
    let access = credential(&app, &account)?;
    let _writer = app.writer.lock().await;
    let local = snapshot_for_push(&app, &user, &id).await?;
    let local_hash = local.hash()?;
    if let Some(link) = link::Entity::find()
        .filter(link::Column::GistId.eq(&id))
        .one(&app.db)
        .await?
    {
        if link.owner_id != user.id || link.namespace != account.namespace {
            return Err(Error::conflict(
                "This snippet is linked to a different GitLab account",
            ));
        }
        update_remote(&app, &remote, &access, &link, &local, local_hash).await?;
        return Ok(Json(Export {
            url: remote.snippet_url(&link.remote_id),
        }));
    }
    if let Some(pending) = intent::Entity::find_by_id(&id).one(&app.db).await? {
        if pending.owner_id == user.id
            && pending.namespace == account.namespace
            && let Some(remote_id) = &pending.remote_id
        {
            return confirm_export(&app, &remote, &account, &access, &pending, remote_id).await;
        }
        return Err(Error::conflict(
            "GitLab did not confirm the earlier export. Enter its snippet ID to recover the link.",
        ));
    }
    let pending = intent::ActiveModel {
        gist_id: Set(id.clone()),
        owner_id: Set(user.id),
        namespace: Set(account.namespace.clone()),
        local_digest: Set(local_hash.clone()),
        remote_id: Set(None),
    }
    .insert(&app.db)
    .await?;
    let remote_id = match remote.create(&access, &local).await {
        Ok(id) => id,
        Err(CreateError::Rejected(error)) => {
            intent::Entity::delete_by_id(id).exec(&app.db).await?;
            return Err(error);
        }
        Err(CreateError::Unconfirmed(error)) => return Err(error),
    };
    let mut receipt = intent::ActiveModel::from(pending);
    receipt.remote_id = Set(Some(remote_id.clone()));
    let pending = receipt.update(&app.db).await?;
    confirm_export(&app, &remote, &account, &access, &pending, &remote_id).await
}

#[derive(Deserialize)]
pub(super) struct Link {
    remote_id: String,
}

pub(super) async fn recover_link(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Link>,
) -> Result<Json<Export>> {
    let user = browser_user(&app, &headers).await?;
    let _serial = app.gitlab.serial.lock().await;
    let remote = remote(&app).await?;
    let account = required_connection(&app, &user.id).await?;
    let access = credential(&app, &account)?;
    let remote_id = input.remote_id.trim();
    snippet_id(remote_id)?;
    let _writer = app.writer.lock().await;
    row_for_push(&app, &user, &id).await?;
    let pending = intent::Entity::find_by_id(&id)
        .one(&app.db)
        .await?
        .ok_or_else(|| Error::bad("There is no pending GitLab export for this snippet"))?;
    if pending.owner_id != user.id
        || pending.namespace != account.namespace
        || pending
            .remote_id
            .as_deref()
            .is_some_and(|expected| expected != remote_id)
    {
        return Err(Error::conflict(
            "The selected GitLab snippet does not match the pending export",
        ));
    }
    confirm_export(&app, &remote, &account, &access, &pending, remote_id).await
}

async fn confirm_export(
    app: &App,
    remote: &Remote,
    account: &account::Model,
    access: &str,
    pending: &intent::Model,
    remote_id: &str,
) -> Result<Json<Export>> {
    let remote_owner = snippet_id(&account.remote_user_id)?;
    let owned_hash = remote
        .snapshot(access, remote_id, Some(remote_owner))
        .await?
        .hash()?;
    if owned_hash != pending.local_digest {
        return Err(Error::conflict(
            "The selected GitLab snippet does not match the pending export",
        ));
    }
    finish_export(
        app,
        account,
        &pending.gist_id,
        remote_id,
        pending.local_digest.clone(),
        owned_hash,
    )
    .await?;
    Ok(Json(Export {
        url: remote.snippet_url(remote_id),
    }))
}

async fn snapshot_for_push(app: &App, user: &User, id: &str) -> Result<Snapshot> {
    let row = row_for_push(app, user, id).await?;
    local_snapshot(app, &row).await
}

async fn row_for_push(app: &App, user: &User, id: &str) -> Result<gist::Model> {
    let row = gists::model(app, id).await?;
    gists::can_write(user, &row)?;
    if row.archived || row.visibility == "private" {
        return Err(Error::bad(
            "Only active public or unlisted snippets can be pushed to GitLab",
        ));
    }
    let row = gists::refresh_locked(app, row).await?;
    gists::can_write(user, &row)?;
    if row.archived || row.visibility == "private" {
        return Err(Error::bad(
            "Only active public or unlisted snippets can be pushed to GitLab",
        ));
    }
    Ok(row)
}

async fn finish_export(
    app: &App,
    account: &account::Model,
    id: &str,
    remote_id: &str,
    local: String,
    remote: String,
) -> Result<()> {
    let tx = app.db.begin().await?;
    insert_link(&tx, account, remote_id, id, local, remote).await?;
    intent::Entity::delete_by_id(id).exec(&tx).await?;
    tx.commit().await?;
    Ok(())
}
