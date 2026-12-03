//! GitHub CLI Gist requests sent to a GitHub Enterprise host.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{App, auth::User, db::gist};

use super::{
    Api, MAX_PER_PAGE, SimpleUser, TRUNCATE_LIMIT, authenticated, base_url, char_boundary,
    check_write_scope, current, file_tree, gist_location, gist_owner, gist_writes, internal,
    json_input, load_visible, simple_user, visible,
};

#[derive(Serialize)]
pub(super) struct CliGist {
    id: String,
    owner: SimpleUser,
    description: String,
    public: bool,
    html_url: String,
    updated_at: String,
    files: BTreeMap<String, CliFile>,
}

#[derive(Serialize)]
struct CliFile {
    filename: String,
    #[serde(rename = "type")]
    mime: String,
    content: String,
    raw_url: String,
    truncated: bool,
}

pub(super) async fn view(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<CliGist>, Api> {
    let user = current(&app, &headers).await?;
    let row = load_visible(&app, user.as_ref(), &id).await?;
    Ok(Json(gist(&app, &headers, &row).await?))
}

pub(super) async fn edit(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    request: Request,
) -> Result<Json<CliGist>, Api> {
    let user = authenticated(&app, &headers).await?;
    check_write_scope(&user)?;
    let input = json_input(&app, request).await;
    let _guard = app.writer.lock().await;
    let row = gist_writes::update_locked(&app, &user, &id, input).await?;
    Ok(Json(gist(&app, &headers, &row).await?))
}

async fn gist(app: &App, headers: &HeaderMap, row: &gist::Model) -> Result<CliGist, Api> {
    let base = base_url(app, headers);
    let revision = row.revision.as_deref().ok_or_else(Api::internal)?;
    let owner = simple_user(&gist_owner(app, &row.owner_id).await?);
    let (text, binary) = file_tree(app, &row.id, revision).await?;
    let raw_base = format!("{}/files/{revision}", gist_location(&base, &row.id));
    let files = text
        .into_iter()
        .map(|(name, text)| (name, Some(text)))
        .chain(binary.into_iter().map(|name| (name, None)))
        .map(|(filename, text)| {
            let mime = mime_guess::from_path(&filename);
            let mime = if text.is_some() {
                mime.first_or_text_plain()
            } else {
                mime.first_or_octet_stream()
            };
            // Binary files also use Raw so gh can inspect the original bytes.
            let truncated = text.as_ref().is_none_or(|text| text.len() > TRUNCATE_LIMIT);
            let mut content = text.unwrap_or_default();
            content.truncate(char_boundary(&content, TRUNCATE_LIMIT));
            let encoded = utf8_percent_encode(&filename, NON_ALPHANUMERIC);
            let raw_url = format!("{raw_base}/{encoded}");
            (
                filename.clone(),
                CliFile {
                    filename,
                    mime: mime.to_string(),
                    content,
                    raw_url,
                    truncated,
                },
            )
        })
        .collect();
    Ok(CliGist {
        // gh extracts the second URL segment as the ID. Use the stable ID
        // since a vanity alias alone does not identify its owner.
        html_url: format!("{base}/{}/{}", owner.login, row.id),
        id: row.id.clone(),
        owner,
        description: row.description.clone(),
        public: row.visibility == "public",
        updated_at: row.updated_at.clone(),
        files,
    })
}

// The stock client sends only these two named GraphQL documents for Gist
// selection and editing. Ignore formatting and GraphQL's insignificant commas.
const GIST_LIST_TAIL: &str = ", $includeContent: Boolean!, $per_page: Int!, $visibility: GistPrivacy!) {
        viewer {
            gists(first: $per_page, after: $endCursor, privacy: $visibility, orderBy: {field: CREATED_AT, direction: DESC}) {
                nodes { description files { name text @include(if: $includeContent) } isPublic name updatedAt }
                pageInfo { hasNextPage endCursor }
            }
        }
    }";
const USER_CURRENT: &str = "query UserCurrent { viewer { login } }";

#[derive(Default, Deserialize)]
struct Query {
    query: String,
    #[serde(rename = "operationName")]
    operation: Option<String>,
    #[serde(default)]
    variables: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListVariables {
    #[serde(rename = "per_page")]
    per_page: usize,
    end_cursor: Option<String>,
    visibility: Privacy,
    include_content: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum Privacy {
    All,
    Public,
    Secret,
}

pub(super) async fn query(
    State(app): State<App>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Value>, Api> {
    let user = authenticated(&app, &headers).await?;
    let input: Query = json_input(&app, request).await?;
    let data = match input.operation.as_deref() {
        None | Some("UserCurrent") if query_chars(&input.query).eq(query_chars(USER_CURRENT)) => {
            json!({"login": user.username})
        }
        None | Some("GistList") if is_gist_list(&input.query) => {
            let variables = serde_json::from_value(input.variables)
                .map_err(|_| Api::validation("Invalid GistList variables"))?;
            json!({"gists": list(&app, &user, variables).await?})
        }
        _ => {
            return Err(Api::new(
                StatusCode::BAD_REQUEST,
                "Unsupported GraphQL query",
            ));
        }
    };
    Ok(Json(json!({"data": {"viewer": data}})))
}

fn is_gist_list(query: &str) -> bool {
    // gh first sends a nullable cursor and declares a non-null string on subsequent pages.
    ["String", "String!"].into_iter().any(|cursor_type| {
        let expected = query_chars("query GistList($endCursor:")
            .chain(cursor_type.chars())
            .chain(query_chars(GIST_LIST_TAIL));
        query_chars(query).eq(expected)
    })
}

fn query_chars(query: &str) -> impl Iterator<Item = char> + '_ {
    query
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace() && *ch != ',')
}

#[derive(Serialize)]
struct ListFile {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

async fn list(app: &App, user: &User, variables: ListVariables) -> Result<Value, Api> {
    if !(1..=MAX_PER_PAGE).contains(&variables.per_page) {
        return Err(Api::validation("per_page must be between 1 and 100"));
    }
    let mut rows = gist::Entity::find()
        .filter(visible())
        .filter(gist::Column::OwnerId.eq(&user.id));
    rows = match variables.visibility {
        Privacy::All => rows,
        Privacy::Public => rows.filter(gist::Column::Visibility.eq("public")),
        Privacy::Secret => rows.filter(gist::Column::Visibility.ne("public")),
    };
    if let Some(cursor) = variables.end_cursor.as_deref() {
        let (created_at, id) = decode_cursor(cursor)?;
        rows = rows.filter(
            Condition::any()
                .add(gist::Column::CreatedAt.lt(&created_at))
                .add(
                    Condition::all()
                        .add(gist::Column::CreatedAt.eq(created_at))
                        .add(gist::Column::Id.lt(id)),
                ),
        );
    }
    let mut rows = rows
        .order_by_desc(gist::Column::CreatedAt)
        .order_by_desc(gist::Column::Id)
        .limit((variables.per_page + 1) as u64)
        .all(&app.db)
        .await
        .map_err(internal)?;
    let has_next_page = rows.len() > variables.per_page;
    rows.truncate(variables.per_page);
    let cursor = rows
        .last()
        .map(|row| URL_SAFE_NO_PAD.encode(format!("{}|{}", row.created_at, row.id)));
    let mut nodes = Vec::with_capacity(rows.len());
    for row in rows {
        let revision = row.revision.as_deref().ok_or_else(Api::internal)?;
        let (text, binary) = file_tree(app, &row.id, revision).await?;
        let mut files: Vec<_> = text
            .into_iter()
            .map(|(name, text)| ListFile {
                name,
                text: variables.include_content.then_some(text),
            })
            .chain(binary.into_iter().map(|name| ListFile { name, text: None }))
            .collect();
        files.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        nodes.push(json!({
            "description": row.description,
            "files": files,
            "isPublic": row.visibility == "public",
            "name": row.id,
            "updatedAt": row.updated_at,
        }));
    }
    Ok(json!({"nodes": nodes, "pageInfo": {"hasNextPage": has_next_page, "endCursor": cursor}}))
}

fn decode_cursor(cursor: &str) -> Result<(String, String), Api> {
    let invalid = || Api::new(StatusCode::BAD_REQUEST, "Invalid GistList cursor");
    if cursor.len() > 128 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| invalid())?;
    let decoded = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let (created_at, id) = decoded.split_once('|').ok_or_else(invalid)?;
    if chrono::DateTime::parse_from_rfc3339(created_at).is_err()
        || id.len() != 32
        || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(invalid());
    }
    Ok((created_at.to_owned(), id.to_owned()))
}
