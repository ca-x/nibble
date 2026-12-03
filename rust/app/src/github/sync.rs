use std::collections::HashSet;

use axum::{Json, extract::State, http::HeaderMap};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use serde::Serialize;

use super::{GithubRemote, browser_user, connection, settings, token};
use crate::{
    App,
    auth::{self, User},
    db::{self, gist, github_account, github_link},
    error::{Error, Result},
    gists::{self, Edit, Visibility},
    snippet_sync::{self, RemotePage, RemoteSnippets, Snapshot},
};

pub(super) async fn local_snapshot(app: &App, row: &gist::Model) -> Result<Snapshot> {
    Ok(Snapshot {
        title: None,
        description: row.description.clone(),
        public: row.visibility == "public",
        files: gists::snapshot(app, row).await?,
    })
}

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
    fn conflict(&mut self, id: String) {
        if self.conflicted.insert(id) {
            self.conflicts += 1;
        }
    }
}

#[derive(Clone, Copy)]
struct Direction {
    pull: bool,
    push: bool,
}

impl Direction {
    fn scheduled(row: &github_account::Model) -> Self {
        Self {
            pull: row.auto_pull,
            push: row.auto_push,
        }
    }
}

pub(super) async fn pull(State(app): State<App>, headers: HeaderMap) -> Result<Json<SyncResult>> {
    sync_request(&app, &headers, true).await
}

pub(super) async fn sync_now(
    State(app): State<App>,
    headers: HeaderMap,
) -> Result<Json<SyncResult>> {
    sync_request(&app, &headers, false).await
}

async fn sync_request(app: &App, headers: &HeaderMap, pull_only: bool) -> Result<Json<SyncResult>> {
    let user = browser_user(app, headers).await?;
    let _lock = app.github.serial.lock().await;
    let provider = provider(app).await?;
    let row = connection(app, &user).await?;
    let mut direction = Direction::scheduled(&row);
    if pull_only || !(direction.pull || direction.push) {
        direction = Direction {
            pull: true,
            push: false,
        };
    }
    Ok(Json(
        sync_recorded(app, &*provider, &user, row, direction).await?,
    ))
}

pub(super) async fn provider(app: &App) -> Result<std::sync::Arc<GithubRemote>> {
    settings::required_client_id(app).await?;
    app.plugins
        .github()
        .ok_or_else(|| Error::bad("GitHub sync is disabled"))
}

async fn sync_recorded(
    app: &App,
    provider: &impl RemoteSnippets,
    user: &User,
    row: github_account::Model,
    direction: Direction,
) -> Result<SyncResult> {
    let result = sync_for(app, provider, user, &row, direction).await;
    let mut row = github_account::ActiveModel::from(row);
    row.last_sync = Set(Some(db::now()));
    row.error = Set(match &result {
        Ok(report) if report.conflicts > 0 || report.skipped > 0 => Some(format!(
            "{} conflict(s), {} skipped",
            report.conflicts, report.skipped,
        )),
        Ok(_) => None,
        Err(_) => Some("GitHub sync failed. Check the connection and try again.".into()),
    });
    row.update(&app.db).await?;
    result
}

async fn sync_for(
    app: &App,
    provider: &impl RemoteSnippets,
    user: &User,
    row: &github_account::Model,
    direction: Direction,
) -> Result<SyncResult> {
    let access = token(app, row)?;
    let mut report = SyncResult::default();
    if direction.pull {
        pull_for(app, provider, user, row, &access, &mut report).await?;
    }
    if direction.push {
        push_changed(app, provider, user, row, &access, &mut report).await?;
    }
    Ok(report)
}

async fn pull_for(
    app: &App,
    provider: &impl RemoteSnippets,
    user: &User,
    row: &github_account::Model,
    access: &str,
    report: &mut SyncResult,
) -> Result<()> {
    // Start every sweep at page one so interruptions cannot advance an incomplete cursor.
    for page in 1..=1000 {
        let RemotePage { ids, last } = provider.list(access, &row.github_user_id, page).await?;
        for id in ids {
            let snapshot = match provider.get(access, &id).await {
                Ok(snapshot) => snapshot,
                Err(error) if error.is_client_error() => {
                    report.skipped += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let _writer = app.writer.lock().await;
            apply_pull(app, user, &row.github_user_id, id, snapshot, report).await?;
        }
        if last {
            return Ok(());
        }
    }
    Err(Error::upstream(
        "GitHub Gist pagination exceeded the supported length",
    ))
}

async fn apply_pull(
    app: &App,
    user: &User,
    owner: &str,
    id: String,
    remote: Snapshot,
    report: &mut SyncResult,
) -> Result<()> {
    let key = (user.id.clone(), owner.to_owned(), id.clone());
    let hash = remote.hash()?;
    let current = github_link::Entity::find_by_id(key).one(&app.db).await?;
    if let Some(link) = current {
        let Some(mut row) = gist::Entity::find_by_id(&link.gist_id).one(&app.db).await? else {
            return Ok(());
        };
        if row.deleted_at.is_some()
            || row
                .expires_at
                .as_ref()
                .is_some_and(|time| time <= &db::now())
        {
            return Ok(());
        }
        if hash == link.remote_digest {
            return Ok(());
        }
        row = gists::refresh_locked(app, row).await?;
        let local = match local_snapshot(app, &row).await {
            Ok(snapshot) => snapshot,
            Err(error) if error.is_client_error() => {
                report.skipped += 1;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let local_hash = local.hash()?;
        if local_hash != link.local_digest && local_hash != hash {
            report.conflict(link.gist_id);
            return Ok(());
        }
        let visibility = Visibility::parse(&row.visibility);
        let edit = Edit {
            title: row.title.clone(),
            description: remote.description,
            visibility,
            topics: serde_json::from_value(row.topics.clone())?,
            files: remote.files,
            message: "Pull from GitHub".into(),
            archived: None,
            revision: row.revision.clone(),
            version: Some(row.updated_at.clone()),
            expires_at: row.expires_at.clone(),
        };
        let changed = match gists::edit_locked(app, user, row, edit).await {
            Ok(row) => row,
            Err(error) if error.is_client_error() => {
                report.skipped += 1;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let mut link = github_link::ActiveModel::from(link);
        link.local_digest = Set(local_snapshot(app, &changed).await?.hash()?);
        link.remote_digest = Set(hash);
        link.update(&app.db).await?;
        report.updated += 1;
        return Ok(());
    }
    let fixed_id = auth::digest(&format!("github\0{}\0{owner}\0{id}", user.id));
    let title = remote
        .description
        .lines()
        .next()
        .filter(|value| !value.trim().is_empty())
        .map_or_else(String::new, |value| value.chars().take(60).collect());
    let visibility = if remote.public {
        Visibility::Public
    } else {
        Visibility::Private
    };
    let edit = Edit {
        title,
        description: remote.description,
        visibility,
        topics: vec![],
        files: remote.files,
        message: "Import from GitHub".into(),
        archived: None,
        revision: None,
        version: None,
        expires_at: None,
    };
    let row = match gists::create_locked(app, user, edit, None, Some(fixed_id[..32].into())).await {
        Ok(row) => row,
        Err(error) if error.is_client_error() => {
            report.skipped += 1;
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let local = local_snapshot(app, &row).await?.hash()?;
    github_link::ActiveModel {
        account_id: Set(user.id.clone()),
        github_user_id: Set(owner.into()),
        github_id: Set(id),
        gist_id: Set(row.id),
        local_digest: Set(local),
        remote_digest: Set(hash),
    }
    .insert(&app.db)
    .await?;
    report.imported += 1;
    Ok(())
}

async fn push_changed(
    app: &App,
    provider: &impl RemoteSnippets,
    user: &User,
    account: &github_account::Model,
    access: &str,
    report: &mut SyncResult,
) -> Result<()> {
    let links = github_link::Entity::find()
        .filter(github_link::Column::AccountId.eq(&user.id))
        .filter(github_link::Column::GithubUserId.eq(&account.github_user_id))
        .all(&app.db)
        .await?;
    for link in links {
        if report.conflicted.contains(&link.gist_id) {
            continue;
        }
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
            Ok(snapshot) if !snapshot.files.keys().any(|name| name.contains('/')) => snapshot,
            Ok(_) => continue,
            Err(error) if error.is_client_error() => {
                report.skipped += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        let hash = local.hash()?;
        if hash == link.local_digest {
            continue;
        }
        let remote_hash = match snippet_sync::push_linked(
            provider,
            access,
            &link.github_id,
            &link.remote_digest,
            &local,
            &hash,
        )
        .await
        {
            Ok(digest) => digest,
            Err(error) if error.is_conflict() => {
                report.conflict(link.gist_id);
                continue;
            }
            Err(error) if error.is_client_error() => {
                report.skipped += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        let mut active = github_link::ActiveModel::from(link);
        active.local_digest = Set(hash);
        active.remote_digest = Set(remote_hash);
        active.update(&app.db).await?;
        report.pushed += 1;
    }
    Ok(())
}

pub(crate) async fn scheduled(app: &App, provider: &GithubRemote) -> anyhow::Result<()> {
    let rows = github_account::Entity::find()
        .filter(
            sea_orm::Condition::any()
                .add(github_account::Column::AutoPull.eq(true))
                .add(github_account::Column::AutoPush.eq(true)),
        )
        .all(&app.db)
        .await?;
    for row in rows.into_iter().filter(due) {
        let _serial = app.github.serial.lock().await;
        if !settings::configured(app).await? {
            break;
        }
        let active = github_account::Entity::find_by_id(&row.account_id)
            .one(&app.db)
            .await?;
        if let Some(active) =
            active.filter(|account| (account.auto_pull || account.auto_push) && due(account))
            && let Ok(Some(user)) = auth::user_by_id(app, &row.account_id).await
        {
            let direction = Direction::scheduled(&active);
            let _ = sync_recorded(app, provider, &user, active, direction).await;
        }
    }
    Ok(())
}

fn due(row: &github_account::Model) -> bool {
    row.last_sync
        .as_deref()
        .and_then(|date| chrono::DateTime::parse_from_rfc3339(date).ok())
        .is_none_or(|time| {
            chrono::Utc::now().signed_duration_since(time).num_minutes()
                >= i64::from(row.interval_minutes)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::encrypt;
    use std::collections::BTreeMap;
    use tokio::sync::Mutex;

    struct Remote(Mutex<Snapshot>);

    fn snapshot(content: &str) -> Snapshot {
        Snapshot {
            title: None,
            description: String::new(),
            public: true,
            files: BTreeMap::from([("test.txt".into(), content.into())]),
        }
    }

    impl RemoteSnippets for Remote {
        async fn list(&self, _: &str, _: &str, _: usize) -> Result<RemotePage> {
            Ok(RemotePage {
                ids: vec!["a1".into()],
                last: true,
            })
        }
        async fn get(&self, _: &str, _: &str) -> Result<Snapshot> {
            let current = self.0.lock().await;
            Ok(current.clone())
        }
        async fn update(
            &self,
            _: &str,
            _: &str,
            before: &Snapshot,
            after: &Snapshot,
        ) -> Result<Snapshot> {
            let mut current = self.0.lock().await;
            assert_eq!(&*current, before);
            *current = after.clone();
            Ok(after.clone())
        }
    }

    async fn local_edit(
        app: &App,
        user: &User,
        id: &str,
        content: &str,
        visibility: Visibility,
    ) -> anyhow::Result<()> {
        let row = gists::model(app, id)
            .await
            .map_err(|error| anyhow::anyhow!("reading test Gist: {error:?}"))?;
        let edit = Edit {
            title: row.title.clone(),
            description: row.description.clone(),
            visibility,
            topics: vec![],
            files: snapshot(content).files,
            message: "Local edit".into(),
            archived: None,
            revision: row.revision.clone(),
            version: Some(row.updated_at.clone()),
            expires_at: None,
        };
        gists::edit_locked(app, user, row, edit)
            .await
            .map_err(|error| anyhow::anyhow!("editing test Gist: {error:?}"))?;
        Ok(())
    }

    #[tokio::test]
    async fn sync_modes_preserve_conflicts_and_never_export_private_snippets() -> anyhow::Result<()>
    {
        let (_root, app) = crate::tests::fixture().await?;
        let user = auth::cli_create(&app, "github-test", "example-passphrase".into(), true)
            .await
            .map_err(|error| anyhow::anyhow!("creating test user: {error:?}"))?;
        let account = github_account::Model {
            account_id: user.id.clone(),
            github_user_id: "1".into(),
            username: "remote".into(),
            credential: encrypt(&app.config.key, &user.id, "fixture")
                .map_err(|error| anyhow::anyhow!("encrypting test credential: {error:?}"))?,
            auto_pull: false,
            auto_push: false,
            interval_minutes: 30,
            last_sync: None,
            error: None,
        };
        let remote = Remote(Mutex::new(snapshot("original")));
        let sync = async |pull, push| {
            sync_for(&app, &remote, &user, &account, Direction { pull, push })
                .await
                .map_err(|error| anyhow::anyhow!("sync with test provider: {error:?}"))
        };
        assert_eq!(sync(true, false).await?.imported, 1);
        let link = github_link::Entity::find().one(&app.db).await?.unwrap();
        let id = &link.gist_id;
        local_edit(&app, &user, id, "local only", Visibility::Public).await?;
        assert_eq!(sync(false, true).await?.pushed, 1);
        assert_eq!(*remote.0.lock().await, snapshot("local only"));

        *remote.0.lock().await = snapshot("remote only");
        assert_eq!(sync(true, true).await?.updated, 1);
        local_edit(&app, &user, id, "local conflict", Visibility::Public).await?;
        *remote.0.lock().await = snapshot("remote conflict");
        let conflict = sync(true, true).await?;
        assert_eq!(
            (conflict.conflicts, conflict.updated, conflict.pushed),
            (1, 0, 0)
        );
        assert_eq!(*remote.0.lock().await, snapshot("remote conflict"));
        let current = app.git.files(id, None)?;
        assert_eq!(current["test.txt"], "local conflict");

        local_edit(&app, &user, id, "private text", Visibility::Private).await?;
        assert_eq!(sync(false, true).await?.pushed, 0);
        assert_eq!(*remote.0.lock().await, snapshot("remote conflict"));
        Ok(())
    }
}
