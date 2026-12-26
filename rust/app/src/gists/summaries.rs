//! Enrich authorized rows in page-sized batches; never share viewer state across requests.
use std::collections::{HashMap, HashSet};

use axum::http::HeaderMap;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};

use super::{Summary, origin, public_listing, query_visible};
use crate::{
    App,
    auth::User,
    db::{account, gist, github_link, star},
    error::{Error, Result},
};

// Keep page order and bound SQL parameters even for unpaginated admin/fork lists.
pub(super) async fn summaries(
    app: &App,
    headers: &HeaderMap,
    user: Option<&User>,
    rows: Vec<gist::Model>,
) -> Result<Vec<Summary>> {
    let mut result = Vec::with_capacity(rows.len());
    let mut remaining = rows.into_iter();
    while remaining.len() > 0 {
        let batch = remaining.by_ref().take(256).collect::<Vec<_>>();
        let mut metadata = SummaryBatch::load(app, headers, user, &batch).await?;
        for row in batch {
            result.push(metadata.summary(row)?);
        }
    }
    Ok(result)
}

#[derive(Default)]
pub(super) struct SummaryBatch {
    origin: String,
    ssh_prefix: Option<String>,
    accounts: HashMap<String, (String, String)>,
    visible: HashSet<String>,
    stars: HashMap<String, i64>,
    forks: HashMap<String, i64>,
    starred: HashSet<String>,
    links: HashMap<String, String>,
    names: HashMap<String, (String, String)>,
}

impl SummaryBatch {
    pub(super) async fn load(
        app: &App,
        headers: &HeaderMap,
        user: Option<&User>,
        batch: &[gist::Model],
    ) -> Result<Self> {
        if batch.is_empty() {
            return Ok(Self::default());
        }
        let origin = origin(app, headers);
        let ssh_prefix = (app.config.ssh_mode != "disabled").then(|| {
            let parsed = url::Url::parse(&origin).ok();
            let host = app
                .config
                .external_ssh_domain
                .as_deref()
                .or_else(|| parsed.as_ref().and_then(url::Url::host_str))
                .unwrap_or("localhost");
            let login = app.config.ssh_user.as_deref().unwrap_or("git");
            format!("ssh://{login}@{host}:{}", app.config.ssh_port)
        });
        let ids = batch.iter().map(|r| r.id.as_str()).collect::<Vec<_>>();
        let owners = batch
            .iter()
            .map(|r| r.owner_id.as_str())
            .collect::<HashSet<_>>();
        let accounts = account::Entity::find()
            .filter(account::Column::Id.is_in(owners))
            .select_only()
            .columns([
                account::Column::Id,
                account::Column::Username,
                account::Column::DisplayName,
            ])
            .into_tuple::<(String, String, String)>()
            .all(&app.db)
            .await?
            .into_iter()
            .map(|(id, name, display)| (id, (name, display)))
            .collect::<HashMap<_, _>>();
        let stars = star::Entity::find()
            .filter(star::Column::GistId.is_in(ids.iter().copied()))
            .select_only()
            .column(star::Column::GistId)
            .column_as(star::Column::AccountId.count(), "total")
            .group_by(star::Column::GistId)
            .into_tuple::<(String, i64)>()
            .all(&app.db)
            .await?
            .into_iter()
            .collect::<HashMap<_, _>>();
        let forks = gist::Entity::find()
            .filter(query_visible())
            .filter(public_listing())
            .filter(gist::Column::ForkOf.is_in(ids.iter().copied()))
            .select_only()
            .column(gist::Column::ForkOf)
            .column_as(gist::Column::Id.count(), "total")
            .group_by(gist::Column::ForkOf)
            .into_tuple::<(String, i64)>()
            .all(&app.db)
            .await?
            .into_iter()
            .collect::<HashMap<_, _>>();
        let mut starred = HashSet::new();
        let mut links = HashMap::new();
        if let Some(user) = user {
            starred.extend(
                star::Entity::find()
                    .filter(star::Column::AccountId.eq(&user.id))
                    .filter(star::Column::GistId.is_in(ids.iter().copied()))
                    .select_only()
                    .column(star::Column::GistId)
                    .into_tuple::<String>()
                    .all(&app.db)
                    .await?,
            );
            links.extend(
                github_link::Entity::find()
                    .filter(github_link::Column::AccountId.eq(&user.id))
                    .filter(github_link::Column::GistId.is_in(ids.iter().copied()))
                    .select_only()
                    .columns([github_link::Column::GistId, github_link::Column::GithubId])
                    .into_tuple::<(String, String)>()
                    .all(&app.db)
                    .await?,
            );
        }
        let names = crate::transport::canonical_names(&app.db, &ids)
            .await?
            .into_iter()
            .map(|(id, owner, name)| (id, (owner, name)))
            .collect::<HashMap<_, _>>();
        let mut visible = batch
            .iter()
            .filter(|r| {
                (r.visibility == "public" && !r.archived)
                    || user.is_some_and(|u| u.admin || u.id == r.owner_id)
            })
            .map(|r| r.owner_id.clone())
            .collect::<HashSet<_>>();
        let unknown = batch
            .iter()
            .filter(|r| !visible.contains(&r.owner_id))
            .map(|r| r.owner_id.as_str())
            .collect::<HashSet<_>>();
        if !unknown.is_empty() {
            visible.extend(
                gist::Entity::find()
                    .filter(query_visible())
                    .filter(public_listing())
                    .filter(gist::Column::OwnerId.is_in(unknown))
                    .select_only()
                    .distinct()
                    .column(gist::Column::OwnerId)
                    .into_tuple::<String>()
                    .all(&app.db)
                    .await?,
            );
        }
        Ok(Self {
            origin,
            ssh_prefix,
            accounts,
            visible,
            stars,
            forks,
            starred,
            links,
            names,
        })
    }

    pub(super) fn summary(&mut self, row: gist::Model) -> Result<Summary> {
        let (owner, owner_display_name) = self
            .accounts
            .get(&row.owner_id)
            .ok_or_else(Error::missing)?
            .clone();
        let owner_profile_visible = self.visible.contains(&row.owner_id);
        let stars = self.stars.get(&row.id).copied().unwrap_or_default() as u64;
        let forks = self.forks.get(&row.id).copied().unwrap_or_default() as u64;
        let starred = self.starred.contains(&row.id);
        let github_id = self.links.remove(&row.id);
        let canonical = self
            .names
            .remove(&row.id)
            .filter(|(owner, _)| *owner == row.owner_id)
            .map(|(_, name)| name);
        let clone_name = canonical.as_deref().unwrap_or(&row.id);
        let clone_url = format!("{}/git/{owner}/{clone_name}.git", self.origin);
        let named_path = canonical
            .as_deref()
            .map(|name| format!("/gists/by-name/{owner}/{name}"));
        let ssh_url = self
            .ssh_prefix
            .as_ref()
            .map(|prefix| format!("{prefix}/{owner}/{clone_name}.git"));
        Ok(Summary {
            version: row.updated_at.clone(),
            id: row.id,
            title: row.title,
            description: row.description,
            visibility: row.visibility,
            topics: serde_json::from_value(row.topics)?,
            owner,
            owner_display_name,
            owner_profile_visible,
            updated_at: row.updated_at,
            created_at: row.created_at,
            archived: row.archived,
            history_enabled: row.history_enabled,
            stars,
            forks,
            file_count: row.file_count,
            preview_filename: row.preview_filename,
            preview: row.preview,
            starred,
            github_id,
            revision: row.revision.unwrap_or_default(),
            clone_url,
            named_path,
            ssh_url,
            expires_at: row.expires_at,
            fork_of: row.fork_of,
            matches: Vec::new(),
        })
    }
}
