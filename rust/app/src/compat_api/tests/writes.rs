use std::collections::BTreeMap;

use anyhow::Context as _;
use axum::{
    Router,
    http::{StatusCode, header},
};
use chrono::{SecondsFormat, Utc};
use sea_orm::EntityTrait as _;
use serde_json::{Value, json};

use crate::{db, gists, router};

use super::{Reply, create_gist, fixture, register, request};

const GISTS: &str = "/api/v1/gists";

impl Reply {
    fn check(&self, status: StatusCode) {
        assert_eq!(
            self.status,
            status,
            "{}",
            String::from_utf8_lossy(&self.body)
        );
    }

    fn api_error(&self, status: StatusCode, message: &str) {
        self.check(status);
        assert_eq!(
            self.json(),
            json!({"message": message, "status": status.as_u16()})
        );
    }
}

async fn token(router: &Router, cookie: &str, scope: &str) -> anyhow::Result<String> {
    let response = request(
        router,
        "POST",
        "/api/settings/tokens",
        Some(cookie),
        Some(json!({"name": scope, "scope": scope})),
    )
    .await?;
    response.check(StatusCode::CREATED);
    Ok(response.json()["token"]
        .as_str()
        .context("missing token")?
        .to_owned())
}

#[tokio::test]
async fn create_gist_contract() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app.clone());
    let owner = register(&http, "owner").await?;
    let bearer = format!("Bearer {}", token(&http, &owner, "write").await?);
    let expires_at =
        (Utc::now() + chrono::Duration::days(3)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let response = request(
        &http,
        "POST",
        GISTS,
        Some(&bearer),
        Some(json!({
            "description": " example ",
            "visibility": "secret",
            "expire": "never",
            "expires_at": expires_at,
            "files": {
                "": {"content": "unnamed", "filename": "ignored.txt"},
                "absent.txt": null,
                "empty.txt": {"content": ""},
                "notes/新.md": {"content": "你好\n"}
            }
        })),
    )
    .await?;
    response.check(StatusCode::CREATED);
    let created = response.json();
    let id = created["id"].as_str().context("missing gist ID")?;
    let location = response.headers[header::LOCATION].to_str()?;
    assert_eq!(url::Url::parse(location)?.path(), format!("{GISTS}/{id}"));
    assert_eq!(created["title"], "gistfile1.txt");
    assert_eq!(created["description"], " example ");
    assert_eq!(created["visibility"], "public");
    assert_eq!(created["public"], true);
    assert_eq!(created["owner"]["login"], "owner");
    assert_eq!(
        created["files"].as_object().context("files shape")?.len(),
        2
    );
    assert_eq!(created["files"]["新.md"]["content"], "你好\n");
    assert_eq!(created["files"]["gistfile1.txt"]["content"], "unnamed");
    assert_eq!(created["fork_of"], Value::Null);
    assert_eq!(created["forks"], json!([]));
    assert_eq!(
        created["commits"]
            .as_array()
            .context("commits shape")?
            .len(),
        1
    );
    assert_eq!(
        chrono::DateTime::parse_from_rfc3339(created["expires_at"].as_str().context("expiry")?)?,
        chrono::DateTime::parse_from_rfc3339(&expires_at)?
    );
    let row = gists::model(&app, id).await.expect("published gist");
    assert!(row.pending.is_none());
    assert_eq!(
        row.revision.as_deref(),
        created["commits"][0]["version"].as_str()
    );
    assert_eq!(
        request(&http, "GET", url::Url::parse(location)?.path(), None, None)
            .await?
            .json(),
        created
    );

    for invalid in [
        json!({}),
        json!({"files":{"empty.txt":{"content":""}}}),
        json!({"files":{"file.txt":{"content":42}}}),
        json!({"title":"x".repeat(251),"files":{"file.txt":{"content":"x"}}}),
        json!({"description":"x".repeat(1001),"files":{"file.txt":{"content":"x"}}}),
        json!({"expires_at":"2000-01-01T00:00:00Z","files":{"file.txt":{"content":"x"}}}),
    ] {
        let response = request(&http, "POST", GISTS, Some(&bearer), Some(invalid)).await?;
        response.check(StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response.json()["status"], 422);
    }
    assert_eq!(db::gist::Entity::find().all(&app.db).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn update_gist_merges_files_and_edits_metadata() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app.clone());
    let owner = register(&http, "owner").await?;
    let response = request(
        &http,
        "POST",
        GISTS,
        Some(&owner),
        Some(json!({"files":{
            "edit.txt":{"content":"edit me"}, "rename.txt":{"content":"same"},
            "delete.txt":{"content":"delete me"}, "keep.txt":{"content":"untouched"}
        }})),
    )
    .await?;
    response.check(StatusCode::CREATED);
    let created = response.json();
    let id = created["id"].as_str().context("missing gist ID")?;
    let endpoint = format!("{GISTS}/{id}");
    for invalid in [
        json!({}),
        json!({"files":{}}),
        json!({"files":{"edit.txt":{"filename":"keep.txt"}}}),
        json!({"files":{"edit.txt":null, "rename.txt":{}, "delete.txt":null, "keep.txt":null}}),
    ] {
        let response = request(&http, "PATCH", &endpoint, Some(&owner), Some(invalid)).await?;
        response.check(StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response.json()["status"], 422);
    }
    assert_eq!(app.git.history(id)?.len(), 1);

    let response = request(
        &http,
        "PATCH",
        &endpoint,
        Some(&owner),
        Some(json!({"files":{
            "edit.txt":{"content":""}, "rename.txt":{"filename":"renamed.txt"},
            "delete.txt":null, "does-not-exist.txt":null, "new.txt":{"content":"new"}
        }})),
    )
    .await?;
    response.check(StatusCode::OK);
    let edited = response.json();
    assert_eq!(edited["title"], created["title"]);
    assert_eq!(edited["files"].as_object().context("files shape")?.len(), 4);
    assert_eq!(edited["files"]["edit.txt"]["content"], "");
    assert_eq!(edited["files"]["renamed.txt"]["content"], "same");
    assert_eq!(edited["files"]["keep.txt"]["content"], "untouched");
    assert_eq!(edited["files"]["new.txt"]["content"], "new");
    assert_eq!(app.git.history(id)?.len(), 2);

    let response = request(
        &http,
        "PATCH",
        &endpoint,
        Some(&owner),
        Some(json!({
            "title":"", "description":" changed ", "visibility":"2", "expire":"1hour"
        })),
    )
    .await?;
    response.check(StatusCode::OK);
    let metadata = response.json();
    assert_eq!(metadata["title"], "");
    assert_eq!(metadata["description"], " changed ");
    assert_eq!(metadata["visibility"], "private");
    assert_eq!(metadata["expires_at"], Value::Null);
    assert_eq!(metadata["files"], edited["files"]);
    assert_eq!(metadata["commits"], edited["commits"]);
    assert_ne!(metadata["updated_at"], edited["updated_at"]);
    request(&http, "GET", &endpoint, None, None)
        .await?
        .check(StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn gist_write_access_and_tombstone() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app.clone());
    let admin = register(&http, "admin").await?;
    let owner = register(&http, "owner").await?;
    let other = register(&http, "other").await?;
    let read = format!("Bearer {}", token(&http, &owner, "read").await?);
    let write = format!("Token {}", token(&http, &owner, "write").await?);
    let invalid = Some(json!({"description":42}));
    let valid = Some(json!({"files":{"file.txt":{"content":"text"}}}));
    request(&http, "POST", GISTS, None, valid.clone())
        .await?
        .api_error(StatusCode::UNAUTHORIZED, "Requires authentication");
    request(&http, "POST", GISTS, Some(&read), valid)
        .await?
        .api_error(
            StatusCode::FORBIDDEN,
            "token lacks required scope/permission",
        );

    for visibility in ["public", "unlisted", "private"] {
        let id = create_gist(&http, &owner, visibility).await?;
        let endpoint = format!("{GISTS}/{id}");
        for (method, body) in [("PATCH", invalid.clone()), ("DELETE", None)] {
            request(&http, method, &endpoint, None, body.clone())
                .await?
                .api_error(StatusCode::UNAUTHORIZED, "Requires authentication");
            request(&http, method, &endpoint, Some(&read), body.clone())
                .await?
                .api_error(
                    StatusCode::FORBIDDEN,
                    "token lacks required scope/permission",
                );
            for caller in [&other, &admin] {
                let response =
                    request(&http, method, &endpoint, Some(caller), body.clone()).await?;
                if visibility == "private" {
                    response.api_error(StatusCode::NOT_FOUND, "Gist not found");
                } else {
                    response.api_error(StatusCode::FORBIDDEN, "You are not the owner of this gist");
                }
            }
        }
        let response = request(&http, "DELETE", &endpoint, Some(&write), None).await?;
        response.check(StatusCode::NO_CONTENT);
        assert!(response.body.is_empty());
        request(&http, "DELETE", &endpoint, Some(&write), None)
            .await?
            .api_error(StatusCode::NOT_FOUND, "Gist not found");
        let row = db::gist::Entity::find_by_id(&id)
            .one(&app.db)
            .await?
            .context("missing tombstone")?;
        assert!(row.deleted_at.is_some() && row.pending.is_none());
        assert!(app.git.head(&id).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn gist_patch_conflicts_with_unpublished_git_head() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app.clone());
    let owner = register(&http, "owner").await?;
    let id = create_gist(&http, &owner, "public").await?;
    let original = gists::model(&app, &id).await.expect("published gist");
    let parent = original
        .revision
        .as_deref()
        .context("missing base revision")?;
    let files = BTreeMap::from([("file.txt".to_owned(), "git change".to_owned())]);
    let pushed = app
        .git
        .commit_at(&id, parent, &files, "owner", "native Git change")?;

    let endpoint = format!("{GISTS}/{id}");
    let visible = request(&http, "GET", &endpoint, None, None).await?;
    visible.check(StatusCode::OK);
    assert_eq!(visible.json()["files"]["file.txt"]["content"], "hello\n");
    assert_eq!(visible.json()["commits"][0]["version"], parent);
    let history = request(&http, "GET", &format!("{endpoint}/commits"), None, None).await?;
    history.check(StatusCode::OK);
    assert_eq!(history.json(), visible.json()["commits"]);
    for (path, message) in [
        (format!("{endpoint}/{pushed}"), "Revision not found"),
        (
            format!("{endpoint}/files/{pushed}/file.txt"),
            "File not found",
        ),
    ] {
        request(&http, "GET", &path, None, None)
            .await?
            .api_error(StatusCode::NOT_FOUND, message);
    }
    let response = request(
        &http,
        "PATCH",
        &endpoint,
        Some(&owner),
        Some(json!({
            "title":"concurrent metadata", "visibility":"private",
            "files":{"file.txt":{"content":"git change"}}
        })),
    )
    .await?;
    response.check(StatusCode::CONFLICT);
    assert_eq!(response.json()["status"], 409);
    let published = gists::model(&app, &id).await.expect("reconciled gist");
    assert!(published.pending.is_none());
    assert_eq!(published.revision.as_deref(), Some(pushed.as_str()));
    assert_eq!(published.title, original.title);
    assert_eq!(published.visibility, original.visibility);
    assert_eq!(app.git.history(&id)?.len(), 2);

    let commits = format!("{endpoint}/commits?per_page=1");
    let page = request(&http, "GET", &commits, None, None).await?;
    page.check(StatusCode::OK);
    assert_eq!(page.json()[0]["version"], pushed);
    assert_eq!(
        page.json()[0]["change_status"],
        json!({
            "files_changed": 1, "additions": 1, "deletions": 1, "total": 2
        })
    );
    assert!(page.headers.get("x-total").is_none());
    assert!(page.headers["link"].to_str()?.contains("rel=\"next\""));
    let page = request(&http, "GET", &format!("{commits}&page=2"), None, None).await?;
    page.check(StatusCode::OK);
    assert_eq!(page.json()[0]["version"], parent);
    assert!(page.headers["link"].to_str()?.contains("rel=\"prev\""));
    let revision = request(
        &http,
        "GET",
        &format!("{endpoint}/{}", &parent[..7]),
        None,
        None,
    )
    .await?;
    revision.check(StatusCode::OK);
    assert_eq!(revision.json()["commits"], page.json());

    let response = request(
        &http,
        "PATCH",
        &endpoint,
        Some(&owner),
        Some(json!({
            "files":{"other.txt":{"content":"after reload"}}
        })),
    )
    .await?;
    response.check(StatusCode::OK);
    assert_eq!(
        response.json()["files"]["file.txt"]["content"],
        "git change"
    );
    Ok(())
}

#[tokio::test]
async fn comment_write_permissions_and_locations() -> anyhow::Result<()> {
    let (root, app) = fixture().await?;
    let http = router(app.clone());
    let admin = register(&http, "admin").await?;
    let owner = register(&http, "owner").await?;
    let author = register(&http, "author").await?;
    let stranger = register(&http, "stranger").await?;
    let read = format!("Bearer {}", token(&http, &author, "read").await?);
    let public = create_gist(&http, &owner, "public").await?;
    let private = create_gist(&http, &owner, "private").await?;
    let endpoint = format!("{GISTS}/{public}/comments");
    let private_endpoint = format!("{GISTS}/{private}/comments");
    let body = json!({"body":"\r\n    indented\r\nsecond line \t\r\n"});
    request(&http, "POST", &endpoint, None, Some(body.clone()))
        .await?
        .api_error(StatusCode::UNAUTHORIZED, "Requires authentication");
    request(&http, "POST", &endpoint, Some(&read), Some(body.clone()))
        .await?
        .api_error(
            StatusCode::FORBIDDEN,
            "token lacks required scope/permission",
        );
    request(
        &http,
        "POST",
        &private_endpoint,
        Some(&author),
        Some(body.clone()),
    )
    .await?
    .api_error(StatusCode::NOT_FOUND, "Gist not found");
    for invalid in [
        json!({}),
        json!({"body":"  \t\r\n"}),
        json!({"body":"字".repeat(3001)}),
    ] {
        request(&http, "POST", &endpoint, Some(&author), Some(invalid))
            .await?
            .check(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let posted = request(&http, "POST", &endpoint, Some(&author), Some(body.clone())).await?;
    posted.check(StatusCode::CREATED);
    let comment = posted.json();
    let location = posted.headers[header::LOCATION].to_str()?;
    let path = url::Url::parse(location)?.path().to_owned();
    let id = comment["id"].as_str().context("missing comment ID")?;
    assert_eq!(path, format!("{endpoint}/{id}"));
    assert_eq!(comment["url"], location);
    assert_eq!(comment["body"], "    indented\nsecond line");
    assert_eq!(comment["user"]["username"], "author");
    assert_eq!(comment["created_at"], comment["updated_at"]);
    let permalink = url::Url::parse(comment["html_url"].as_str().context("missing permalink")?)?;
    assert_eq!(permalink.path(), format!("/owner/{public}/comments/{id}"));

    request(
        &http,
        "GET",
        &format!("{private_endpoint}/{id}"),
        Some(&owner),
        None,
    )
    .await?
    .api_error(StatusCode::NOT_FOUND, "Comment not found");
    for caller in [&owner, &admin] {
        request(&http, "PATCH", &path, Some(caller), Some(body.clone()))
            .await?
            .api_error(
                StatusCode::FORBIDDEN,
                "You are not the author of this comment",
            );
    }
    request(&http, "DELETE", &path, Some(&stranger), None)
        .await?
        .api_error(
            StatusCode::FORBIDDEN,
            "You are not allowed to delete this comment",
        );
    let edit = request(
        &http,
        "PATCH",
        &path,
        Some(&author),
        Some(json!({"body":"updated"})),
    )
    .await?;
    edit.check(StatusCode::OK);
    let edit = edit.json();
    assert_eq!(edit["body"], "updated");
    assert_eq!(edit["created_at"], comment["created_at"]);
    let edited_at = edit["updated_at"].as_str().context("missing edit time")?;
    assert!(
        edited_at
            > comment["created_at"]
                .as_str()
                .context("missing creation time")?
    );
    assert_eq!(edit, request(&http, "GET", &path, None, None).await?.json());
    let native_path = format!("/api/gists/{public}/comments/{id}");
    let native = request(&http, "GET", &native_path, None, None).await?;
    native.check(StatusCode::OK);
    assert_eq!(native.json()["updated_at"], edited_at);
    let native = request(
        &http,
        "PATCH",
        &native_path,
        Some(&author),
        Some(json!({"body":"native edit"})),
    )
    .await?;
    native.check(StatusCode::OK);
    let native = native.json();
    let response = request(&http, "GET", &path, None, None).await?;
    response.check(StatusCode::OK);
    let edit = response.json();
    assert_eq!(edit["body"], "native edit");
    assert_eq!(edit["created_at"], comment["created_at"]);
    assert_eq!(edit["updated_at"], native["updated_at"]);
    assert!(
        edit["updated_at"]
            .as_str()
            .context("missing native edit time")?
            > edited_at
    );

    let second = request(
        &http,
        "POST",
        &endpoint,
        Some(&owner),
        Some(json!({"body":"second"})),
    )
    .await?;
    second.check(StatusCode::CREATED);
    let first_page = request(&http, "GET", &format!("{endpoint}?per_page=1"), None, None).await?;
    first_page.check(StatusCode::OK);
    assert_eq!(first_page.json(), json!([edit]));
    assert_eq!(first_page.headers["x-total"], "2");
    assert!(
        first_page.headers["link"]
            .to_str()?
            .contains("rel=\"next\"")
    );
    let next_page = request(
        &http,
        "GET",
        &format!("{endpoint}?per_page=1&page=2"),
        None,
        None,
    )
    .await?;
    assert_eq!(next_page.json(), json!([second.json()]));

    let archived = request(
        &http,
        "PATCH",
        &format!("/api/gists/{public}"),
        Some(&owner),
        Some(json!({
            "title":"Test", "visibility":"public", "archived":true, "files":{"file.txt":"hello\n"}
        })),
    )
    .await?;
    archived.check(StatusCode::OK);
    let archived_error = "This gist is archived and is read-only";
    request(
        &http,
        "PATCH",
        &format!("{GISTS}/{public}"),
        Some(&owner),
        Some(json!({"title":"new"})),
    )
    .await?
    .api_error(StatusCode::FORBIDDEN, archived_error);
    request(&http, "POST", &endpoint, Some(&author), Some(body.clone()))
        .await?
        .api_error(StatusCode::FORBIDDEN, archived_error);
    request(&http, "PATCH", &path, Some(&author), Some(body))
        .await?
        .api_error(StatusCode::FORBIDDEN, archived_error);
    let deleted = request(&http, "DELETE", &path, Some(&owner), None).await?;
    deleted.check(StatusCode::NO_CONTENT);
    assert!(deleted.body.is_empty());
    request(&http, "GET", &path, None, None)
        .await?
        .api_error(StatusCode::NOT_FOUND, "Comment not found");
    let list = request(&http, "GET", &endpoint, None, None).await?;
    assert_eq!(list.headers["x-total"], "1");
    let second_path = url::Url::parse(second.headers[header::LOCATION].to_str()?)?
        .path()
        .to_owned();
    request(&http, "DELETE", &second_path, Some(&admin), None)
        .await?
        .check(StatusCode::NO_CONTENT);
    assert_eq!(
        request(&http, "GET", &endpoint, None, None).await?.json(),
        json!([])
    );

    let mut config = crate::config::Config::load(Some(&root.path().join("config.yml")))?;
    config.comments_enabled = false;
    let mut disabled = app;
    disabled.config = std::sync::Arc::new(config);
    let disabled = router(disabled);
    for (method, uri) in [
        ("GET", endpoint.as_str()),
        ("POST", endpoint.as_str()),
        ("PATCH", path.as_str()),
        ("DELETE", path.as_str()),
    ] {
        request(&disabled, method, uri, Some(&author), None)
            .await?
            .api_error(StatusCode::FORBIDDEN, "Comments are disabled");
    }
    Ok(())
}

#[tokio::test]
async fn like_aliases_toggle_with_no_content() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app.clone());
    let owner = register(&http, "owner").await?;
    let viewer = register(&http, "viewer").await?;
    let read = format!("Bearer {}", token(&http, &viewer, "read").await?);
    let public = create_gist(&http, &owner, "public").await?;
    let private = create_gist(&http, &owner, "private").await?;
    let like = format!("{GISTS}/{public}/like");
    let star = format!("{GISTS}/{public}/star");
    request(&http, "PUT", &like, None, None)
        .await?
        .api_error(StatusCode::UNAUTHORIZED, "Requires authentication");
    request(&http, "PUT", &like, Some(&read), None)
        .await?
        .api_error(
            StatusCode::FORBIDDEN,
            "token lacks required scope/permission",
        );
    for (method, path) in [
        ("GET", like.as_str()),
        ("PUT", &format!("{GISTS}/{private}/star")),
        ("PUT", "/api/v1/gists/unknown/like"),
    ] {
        let response = request(&http, method, path, Some(&viewer), None).await?;
        response.check(StatusCode::NOT_FOUND);
        assert!(response.body.is_empty());
    }
    let added = request(&http, "PUT", &star, Some(&viewer), None).await?;
    added.check(StatusCode::NO_CONTENT);
    assert!(added.body.is_empty());
    request(&http, "GET", &like, Some(&read), None)
        .await?
        .check(StatusCode::NO_CONTENT);
    assert_eq!(
        request(
            &http,
            "GET",
            &format!("{GISTS}/starred"),
            Some(&viewer),
            None
        )
        .await?
        .json()[0]["id"],
        public
    );
    assert_eq!(
        request(&http, "GET", &format!("{GISTS}/{public}"), None, None)
            .await?
            .json()["like_count"],
        1
    );
    let removed = request(&http, "PUT", &like, Some(&viewer), None).await?;
    removed.check(StatusCode::NO_CONTENT);
    assert!(removed.body.is_empty());
    request(&http, "GET", &star, Some(&viewer), None)
        .await?
        .check(StatusCode::NOT_FOUND);
    assert_eq!(
        request(&http, "GET", &format!("{GISTS}/liked"), Some(&viewer), None)
            .await?
            .json(),
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn fork_retries_share_the_published_repository() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app.clone());
    let owner = register(&http, "owner").await?;
    let viewer = register(&http, "viewer").await?;
    let read = format!("Bearer {}", token(&http, &viewer, "read").await?);
    let source = create_gist(&http, &owner, "unlisted").await?;
    let private = create_gist(&http, &owner, "private").await?;
    let endpoint = format!("{GISTS}/{source}/forks");
    request(&http, "POST", &endpoint, None, None)
        .await?
        .api_error(StatusCode::UNAUTHORIZED, "Requires authentication");
    request(&http, "POST", &endpoint, Some(&read), None)
        .await?
        .api_error(
            StatusCode::FORBIDDEN,
            "token lacks required scope/permission",
        );
    request(&http, "POST", &endpoint, Some(&owner), None)
        .await?
        .api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "cannot fork your own gist",
        );
    request(
        &http,
        "POST",
        &format!("{GISTS}/{private}/forks"),
        Some(&viewer),
        None,
    )
    .await?
    .api_error(StatusCode::NOT_FOUND, "Gist not found");
    let (first, second) = tokio::try_join!(
        request(&http, "POST", &endpoint, Some(&viewer), None),
        request(&http, "POST", &endpoint, Some(&viewer), None),
    )?;
    let (created, existing) = if first.status == StatusCode::CREATED {
        (first, second)
    } else {
        (second, first)
    };
    created.check(StatusCode::CREATED);
    existing.check(StatusCode::OK);
    assert_eq!(created.json(), existing.json());
    assert_eq!(
        created.headers[header::LOCATION],
        existing.headers[header::LOCATION]
    );
    let fork = created.json();
    let id = fork["id"].as_str().context("missing fork ID")?;
    assert_eq!(fork["owner"]["login"], "viewer");
    assert_eq!(fork["visibility"], "unlisted");
    assert_eq!(fork["public"], false);
    assert!(
        !fork
            .as_object()
            .context("fork is not an object")?
            .contains_key("files")
    );
    assert_eq!(app.git.head(id)?, app.git.head(&source)?);
    let fork_row = gists::model(&app, id).await.expect("published fork");
    assert!(fork_row.pending.is_none());
    assert_eq!(fork_row.fork_of.as_deref(), Some(source.as_str()));
    let url = url::Url::parse(created.headers[header::LOCATION].to_str()?)?;
    assert_eq!(url.path(), format!("{GISTS}/{id}"));
    assert_eq!(
        request(&http, "GET", &format!("{GISTS}/{source}"), None, None)
            .await?
            .json()["fork_count"],
        1
    );
    assert_eq!(
        request(&http, "GET", &endpoint, Some(&viewer), None)
            .await?
            .json(),
        json!([fork])
    );
    assert_eq!(
        request(&http, "GET", &endpoint, None, None).await?.json(),
        json!([])
    );
    assert_eq!(
        request(
            &http,
            "GET",
            &format!("{GISTS}/forked"),
            Some(&viewer),
            None
        )
        .await?
        .json(),
        json!([fork])
    );
    let made_private = request(
        &http,
        "PATCH",
        &format!("{GISTS}/{source}"),
        Some(&owner),
        Some(json!({"visibility":"private"})),
    )
    .await?;
    made_private.check(StatusCode::OK);
    assert_eq!(
        request(&http, "GET", url.path(), Some(&viewer), None)
            .await?
            .json()["fork_of"],
        Value::Null
    );
    request(&http, "POST", &endpoint, Some(&viewer), None)
        .await?
        .api_error(StatusCode::NOT_FOUND, "Gist not found");
    Ok(())
}
