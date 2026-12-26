use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::get,
};
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, FromQueryResult, JoinType, PaginatorTrait, QueryFilter,
    QueryOrder, QuerySelect, QueryTrait,
    sea_query::{Alias, Expr, Func, LikeExpr},
};
use serde::{Deserialize, Serialize};

use crate::{
    App,
    auth::{self, User},
    db::{account, gist, star},
    error::{Error, Result},
};

use super::{
    Summary, active_row, can_show_owner, public_listing, public_owners, query_visible, summaries,
};

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/discovery/users", get(users))
        .route("/api/discovery/users/{username}", get(profile))
        .route("/api/discovery/topics", get(topics))
        .route("/api/discovery/gists/{id}/stars", get(stargazers))
        .route("/api/discovery/gists/{id}/forks", get(forks))
}

pub(super) async fn viewer(app: &App, headers: &HeaderMap) -> Result<Option<User>> {
    let user = auth::current(app, headers).await?;
    match &user {
        Some(user) => user.allow("read")?,
        None if auth::gists_policy(app).await? => return Err(Error::unauthenticated()),
        None => {}
    }
    Ok(user)
}

/// Limit discoverable rows to public snippets and snippets owned by the viewer.
pub(super) fn listed(user: Option<&User>) -> Condition {
    let mut condition = Condition::any().add(public_listing());
    if let Some(user) = user {
        condition = condition.add(gist::Column::OwnerId.eq(&user.id));
    }
    condition
}

pub(super) fn starred_by(owner: Option<&str>) -> sea_orm::sea_query::SimpleExpr {
    let mut stars = star::Entity::find()
        .select_only()
        .column(star::Column::GistId);
    if let Some(owner) = owner {
        stars = stars.filter(star::Column::AccountId.eq(owner));
    }
    gist::Column::Id.in_subquery(stars.into_query())
}

pub(super) async fn feed(
    app: &App,
    user: Option<&User>,
    scope: &str,
    username: Option<&str>,
) -> Result<Condition> {
    let base = Condition::all().add(listed(user));
    let owner = match username {
        Some(username) => Some(find_account(app, username, user).await?.id),
        None => None,
    };
    Ok(match (scope, owner.as_deref()) {
        ("stars", owner) => base.add(starred_by(owner)),
        ("profile", Some(owner)) => base.add(gist::Column::OwnerId.eq(owner)),
        ("forks", Some(owner)) => base
            .add(gist::Column::OwnerId.eq(owner))
            .add(gist::Column::ForkOf.is_not_null()),
        ("forks", None) => {
            let sources = gist::Entity::find()
                .select_only()
                .column(gist::Column::ForkOf)
                .filter(query_visible())
                .filter(listed(user))
                .filter(gist::Column::ForkOf.is_not_null());
            base.add(gist::Column::Id.in_subquery(sources.into_query()))
        }
        _ => return Err(Error::bad("Choose a user for this profile")),
    })
}

#[derive(Deserialize)]
struct PageQuery {
    page: Option<u64>,
}

fn page_index(page: Option<u64>) -> u64 {
    page.unwrap_or(1).saturating_sub(1)
}

#[derive(Deserialize)]
struct UsersQuery {
    page: Option<u64>,
    #[serde(default, alias = "query")]
    q: String,
    #[serde(default)]
    sort: String,
    #[serde(default)]
    order: String,
}

#[derive(Serialize)]
struct UserPage {
    users: Vec<UserCard>,
    total: u64,
}

#[derive(FromQueryResult, Serialize)]
struct UserCard {
    username: String,
    display_name: String,
    created_at: String,
    gist_count: i64,
}

async fn users(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<UsersQuery>,
) -> Result<Json<UserPage>> {
    const PER_PAGE: u64 = 10;
    const GIST_COUNT: &str = "gist_count";
    viewer(&app, &headers).await?;
    let term = query.q.trim().to_lowercase();
    let owner_stats = Alias::new("owner_stats");
    let snippets = gist::Entity::find()
        .select_only()
        .column(gist::Column::OwnerId)
        .column_as(gist::Column::Id.count(), GIST_COUNT)
        .filter(query_visible())
        .filter(public_listing())
        .group_by(gist::Column::OwnerId);
    let mut accounts = account::Entity::find()
        .select_only()
        .columns([
            account::Column::Username,
            account::Column::DisplayName,
            account::Column::CreatedAt,
        ])
        .expr_as(
            Expr::col((owner_stats.clone(), Alias::new(GIST_COUNT))),
            GIST_COUNT,
        );
    QueryTrait::query(&mut accounts).join_subquery(
        JoinType::InnerJoin,
        snippets.into_query(),
        owner_stats.clone(),
        Expr::col((account::Entity, account::Column::Id))
            .equals((owner_stats, gist::Column::OwnerId)),
    );
    if !term.is_empty() {
        let escaped = term
            .replace('!', "!!")
            .replace('%', "!%")
            .replace('_', "!_");
        let pattern = || LikeExpr::new(format!("%{escaped}%")).escape('!');
        accounts = accounts.filter(
            Condition::any()
                .add(account::Column::Username.like(pattern()))
                .add(
                    Expr::expr(Func::lower(Expr::col((
                        account::Entity,
                        account::Column::DisplayName,
                    ))))
                    .like(pattern()),
                ),
        );
    }
    let sort = if query.sort == "joined" {
        account::Column::CreatedAt
    } else {
        account::Column::Username
    };
    let accounts = if query.order == "desc" {
        accounts.order_by_desc(sort)
    } else {
        accounts.order_by_asc(sort)
    };
    let pages = accounts
        .order_by_asc(account::Column::Id)
        .into_model::<UserCard>()
        .paginate(&app.db, PER_PAGE);
    let total = pages.num_items().await?;
    let page = page_index(query.page);
    let users = if page < total.div_ceil(PER_PAGE) {
        pages.fetch_page(page).await?
    } else {
        Vec::new()
    };
    Ok(Json(UserPage { users, total }))
}

async fn find_account(app: &App, username: &str, viewer: Option<&User>) -> Result<account::Model> {
    let account = auth::names::resolve(&app.db, username)
        .await?
        .ok_or_else(Error::missing)?;
    if !can_show_owner(app, viewer, &account.id).await? {
        return Err(Error::missing());
    }
    Ok(account)
}

#[derive(Serialize)]
struct Profile {
    #[serde(flatten)]
    user: UserCard,
    stars_count: u64,
    forks_count: u64,
}

async fn profile(
    State(app): State<App>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Result<Json<Profile>> {
    let viewer = viewer(&app, &headers).await?;
    let account = find_account(&app, &username, viewer.as_ref()).await?;
    let base = gist::Entity::find()
        .filter(query_visible())
        .filter(listed(viewer.as_ref()));
    let owned = base.clone().filter(gist::Column::OwnerId.eq(&account.id));
    let gist_count = owned.clone().count(&app.db).await?;
    let forks_count = owned
        .filter(gist::Column::ForkOf.is_not_null())
        .count(&app.db)
        .await?;
    let stars_count = base
        .filter(starred_by(Some(&account.id)))
        .count(&app.db)
        .await?;
    Ok(Json(Profile {
        user: UserCard {
            username: account.username,
            display_name: account.display_name,
            created_at: account.created_at,
            gist_count: i64::try_from(gist_count).map_err(anyhow::Error::from)?,
        },
        stars_count,
        forks_count,
    }))
}

#[derive(Serialize)]
struct TopicCount {
    topic: String,
    count: u64,
}

#[derive(Serialize)]
struct TopicsPage {
    topics: Vec<TopicCount>,
    total: usize,
}

async fn topics(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<PageQuery>,
) -> Result<Json<TopicsPage>> {
    const PER_PAGE: usize = 20;
    let user = viewer(&app, &headers).await?;
    let tags = gist::Entity::find()
        .select_only()
        .column(gist::Column::Topics)
        .filter(query_visible())
        .filter(listed(user.as_ref()))
        .into_tuple::<serde_json::Value>()
        .all(&app.db)
        .await?;
    let mut counts = BTreeMap::<String, u64>::new();
    for value in tags {
        for topic in serde_json::from_value::<Vec<String>>(value)? {
            *counts.entry(topic).or_default() += 1;
        }
    }
    let total = counts.len();
    let mut topics: Vec<_> = counts
        .into_iter()
        .map(|(topic, count)| TopicCount { topic, count })
        .collect();
    topics.sort_unstable_by(|a, b| b.count.cmp(&a.count).then_with(|| a.topic.cmp(&b.topic)));
    let page = usize::try_from(page_index(query.page)).unwrap_or(usize::MAX);
    let topics = topics
        .into_iter()
        .skip(page.saturating_mul(PER_PAGE))
        .take(PER_PAGE)
        .collect();
    Ok(Json(TopicsPage { topics, total }))
}

#[derive(Serialize)]
struct Stargazer {
    username: String,
    display_name: String,
}

#[derive(Serialize)]
struct StargazersPage {
    users: Vec<Stargazer>,
    total: u64,
}

async fn stargazers(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<PageQuery>,
) -> Result<Json<StargazersPage>> {
    const PER_PAGE: u64 = 30;
    let user = auth::current(&app, &headers).await?;
    active_row(&app, &id, user.as_ref()).await?;
    let stars = star::Entity::find()
        .select_only()
        .column(star::Column::AccountId)
        .filter(star::Column::GistId.eq(id));
    let pages = account::Entity::find()
        .filter(account::Column::Id.in_subquery(stars.into_query()))
        .filter(account::Column::Id.in_subquery(public_owners()))
        .order_by_asc(account::Column::Username)
        .paginate(&app.db, PER_PAGE);
    let total = pages.num_items().await?;
    let index = page_index(query.page);
    let mut users = Vec::new();
    if index < total.div_ceil(PER_PAGE) {
        for item in pages.fetch_page(index).await? {
            users.push(Stargazer {
                username: item.username,
                display_name: item.display_name,
            });
        }
    }
    Ok(Json(StargazersPage { users, total }))
}

pub(super) fn fork_copies(id: &str, user: Option<&User>) -> sea_orm::Select<gist::Entity> {
    gist::Entity::find()
        .filter(query_visible())
        .filter(gist::Column::ForkOf.eq(id))
        .filter(listed(user))
}

#[derive(Serialize)]
struct ForksPage {
    gists: Vec<Summary>,
    total: u64,
}

async fn forks(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<PageQuery>,
) -> Result<Json<ForksPage>> {
    const PER_PAGE: u64 = 10;
    let user = auth::current(&app, &headers).await?;
    active_row(&app, &id, user.as_ref()).await?;
    let pages = fork_copies(&id, user.as_ref())
        .order_by_desc(gist::Column::UpdatedAt)
        .order_by_asc(gist::Column::Id)
        .paginate(&app.db, PER_PAGE);
    let total = pages.num_items().await?;
    let index = page_index(query.page);
    let gists = if index < total.div_ceil(PER_PAGE) {
        summaries(
            &app,
            &headers,
            user.as_ref(),
            pages.fetch_page(index).await?,
        )
        .await?
    } else {
        Vec::new()
    };
    Ok(Json(ForksPage { gists, total }))
}
