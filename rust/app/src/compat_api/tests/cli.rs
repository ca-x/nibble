use std::collections::BTreeMap;

use anyhow::Context as _;
use axum::http::StatusCode;
use serde_json::{Value, json};

use super::{create_gist, fixture, register, request};
use crate::gists;

// Request bodies emitted by gh v2.106.0 against an enterprise host.
const GIST_LIST: &str = concat!(
    "query GistList($endCursor:String$includeContent:Boolean!$per_page:Int!$visibility:GistPrivacy!)",
    "{viewer{gists(first: $per_page, after: $endCursor, privacy: $visibility, ",
    "orderBy: {field: CREATED_AT, direction: DESC})",
    "{nodes{description,files{name,text @include(if: $includeContent)},isPublic,name,updatedAt},",
    "pageInfo{hasNextPage,endCursor}}}}"
);
const USER_CURRENT: &str = "query UserCurrent{viewer{login}}";

#[tokio::test]
async fn gh_list_has_cursor_pagination_and_owner_visibility() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = crate::router(app);
    let owner = register(&http, "owner").await?;
    let other = register(&http, "other").await?;
    let public = create_gist(&http, &owner, "public").await?;
    let unlisted = create_gist(&http, &owner, "unlisted").await?;
    let private = create_gist(&http, &owner, "private").await?;
    create_gist(&http, &other, "public").await?;

    let graphql = "/api/graphql";
    let list = |privacy, include_content, cursor: Value| {
        let query = if cursor.is_string() {
            GIST_LIST.replace("$endCursor:String$", "$endCursor:String!$")
        } else {
            GIST_LIST.to_owned()
        };
        Some(json!({
            "query": query,
            "variables": {
                "per_page": 1, "endCursor": cursor,
                "visibility": privacy, "includeContent": include_content,
            },
        }))
    };
    let response = request(
        &http,
        "POST",
        graphql,
        None,
        list("ALL", false, Value::Null),
    )
    .await?;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = request(
        &http,
        "POST",
        graphql,
        Some(&owner),
        Some(json!({"query": USER_CURRENT})),
    )
    .await?;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response.json(),
        json!({"data":{"viewer":{"login":"owner"}}})
    );

    let mut cursor = Value::Null;
    for (expected, next) in [(&private, true), (&unlisted, true), (&public, false)] {
        let response = request(
            &http,
            "POST",
            graphql,
            Some(&owner),
            list("ALL", false, cursor),
        )
        .await?;
        assert_eq!(response.status, StatusCode::OK);
        let data = response.json();
        let page = &data["data"]["viewer"]["gists"];
        assert_eq!(page["nodes"].as_array().context("missing nodes")?.len(), 1);
        let gist = &page["nodes"][0];
        assert_eq!(gist["name"], *expected);
        assert_eq!(gist["isPublic"], expected == &public);
        assert_eq!(gist["files"], json!([{"name":"file.txt"}]));
        assert_eq!(page["pageInfo"]["hasNextPage"], next);
        cursor = page["pageInfo"]["endCursor"].clone();
        assert!(cursor.is_string());
    }

    for (privacy, expected) in [("SECRET", &private), ("PUBLIC", &public)] {
        let response = request(
            &http,
            "POST",
            graphql,
            Some(&owner),
            list(privacy, true, Value::Null),
        )
        .await?;
        assert_eq!(response.status, StatusCode::OK);
        let data = response.json();
        let gist = &data["data"]["viewer"]["gists"]["nodes"][0];
        assert_eq!(gist["name"], *expected);
        assert_eq!(gist["files"], json!([{"name":"file.txt","text":"hello\n"}]));
    }

    for invalid in [
        Some(json!({"query":"query UserCurrent{viewer{login,email}}"})),
        list("ALL", false, json!("bad cursor")),
    ] {
        let response = request(&http, "POST", graphql, Some(&owner), invalid).await?;
        assert_eq!(response.status, StatusCode::BAD_REQUEST);
    }
    Ok(())
}

#[tokio::test]
async fn gh_view_raw_and_edit_share_the_published_snapshot_and_cas() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = crate::router(app.clone());
    let owner = register(&http, "owner").await?;
    let other = register(&http, "other").await?;
    let token = request(
        &http,
        "POST",
        "/api/settings/tokens",
        Some(&owner),
        Some(json!({"name":"view only", "scope":"read"})),
    )
    .await?;
    assert_eq!(token.status, StatusCode::CREATED);
    let read = format!(
        "token {}",
        token.json()["token"].as_str().context("missing token")?
    );
    let long = format!("{}字\n", "x".repeat(super::super::TRUNCATE_LIMIT - 1));
    let file = "notes/新 #.txt";
    let created = request(
        &http,
        "POST",
        "/api/gists",
        Some(&owner),
        Some(json!({
            "title":"fixture", "description":"description", "visibility":"private",
            "files":{(file):long,"keep.txt":"keep bytes\r\n"},
        })),
    )
    .await?;
    assert_eq!(created.status, StatusCode::CREATED);
    let created = created.json();
    let id = created["id"].as_str().context("missing gist ID")?;
    let parent = created["revision"].as_str().context("missing revision")?;
    let target = format!("/api/v3/gists/{id}");

    for guest in [None, Some(other.as_str())] {
        assert_eq!(
            request(&http, "GET", &target, guest, None).await?.status,
            StatusCode::NOT_FOUND
        );
    }
    let response = request(&http, "GET", &target, Some(&read), None).await?;
    assert_eq!(response.status, StatusCode::OK);
    let gist = response.json();
    assert_eq!(gist["id"], id);
    assert_eq!(gist["owner"]["login"], "owner");
    assert_eq!(gist["description"], "description");
    assert_eq!(gist["public"], false);
    assert_eq!(gist["files"][file]["filename"], file);
    assert_eq!(gist["files"][file]["type"], "text/plain");
    assert_eq!(gist["files"][file]["truncated"], true);
    assert_eq!(
        gist["files"][file]["content"],
        &long[..super::super::TRUNCATE_LIMIT - 1]
    );
    let raw = url::Url::parse(
        gist["files"][file]["raw_url"]
            .as_str()
            .context("missing raw URL")?,
    )?;
    assert!(
        raw.path()
            .starts_with(&format!("/api/v1/gists/{id}/files/{parent}/"))
    );
    assert_eq!(
        request(&http, "GET", raw.path(), None, None).await?.status,
        StatusCode::NOT_FOUND
    );
    let response = request(&http, "GET", raw.path(), Some(&read), None).await?;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, long.as_bytes());

    let edit = Some(json!({"description":"edited", "files":{(file):{
        "filename": file, "content": "edited body\n",
    }}}));
    for (credential, expected) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some(read.as_str()), StatusCode::FORBIDDEN),
        (Some(other.as_str()), StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            request(&http, "POST", &target, credential, edit.clone())
                .await?
                .status,
            expected
        );
    }
    let external = BTreeMap::from([
        (file.to_owned(), "from git\n".to_owned()),
        ("keep.txt".to_owned(), "keep bytes\r\n".to_owned()),
    ]);
    let pushed = app
        .git
        .commit_at(id, parent, &external, "owner", "Git edit")?;
    let response = request(&http, "POST", &target, Some(&owner), edit.clone()).await?;
    assert_eq!(response.status, StatusCode::CONFLICT);
    let row = gists::model(&app, id).await.expect("published gist");
    assert!(row.pending.is_none());
    assert_eq!(row.revision.as_deref(), Some(pushed.as_str()));
    assert_eq!(row.description, "description");
    assert_eq!(app.git.history(id)?.len(), 2);

    let response = request(&http, "POST", &target, Some(&owner), edit).await?;
    assert_eq!(response.status, StatusCode::OK);
    let updated = response.json();
    assert_eq!(updated["description"], "edited");
    assert_eq!(updated["files"][file]["truncated"], false);
    assert_eq!(updated["files"][file]["content"], "edited body\n");
    assert_eq!(updated["files"]["keep.txt"]["content"], "keep bytes\r\n");
    assert_eq!(
        request(&http, "GET", raw.path(), Some(&owner), None)
            .await?
            .body,
        long.as_bytes()
    );
    let reloaded = request(&http, "GET", &target, Some(&owner), None).await?;
    assert_eq!(reloaded.json(), updated);
    Ok(())
}
