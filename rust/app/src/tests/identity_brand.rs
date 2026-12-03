use std::io::Cursor;

use base64::{Engine, engine::general_purpose::STANDARD};
use sea_orm::{ColumnTrait, QueryFilter, sea_query::Expr};

use super::*;

#[tokio::test]
async fn public_people_require_a_listable_snippet() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app.clone());
    let admin = register(&router, "person-admin").await?;
    let mut public_id = String::new();
    let mut unlisted_id = String::new();

    for (kind, visibility, archived) in [
        ("public", "public", false),
        ("private", "private", false),
        ("unlisted", "unlisted", false),
        ("archived", "public", true),
        ("expired", "public", false),
        ("empty", "", false),
    ] {
        let username = format!("person-{kind}");
        let cookie = register(&router, &username).await?;
        let own = request(&router, "GET", "/api/session", Some(&cookie), None)
            .await?
            .json()?;
        let account_id = own["user"]["id"].as_str().unwrap();
        if !visibility.is_empty() {
            let mut document = gist(visibility, kind, "fn main() {}\n");
            document["archived"] = json!(archived);
            let created =
                request(&router, "POST", "/api/gists", Some(&cookie), Some(document)).await?;
            created.check(StatusCode::CREATED);
            let body = created.json()?;
            let id = body["id"].as_str().unwrap();
            match kind {
                "public" => public_id = id.to_owned(),
                "unlisted" => unlisted_id = id.to_owned(),
                "expired" => {
                    db::gist::Entity::update_many()
                        .col_expr(
                            db::gist::Column::ExpiresAt,
                            Expr::value("2022-01-01T00:00:00Z"),
                        )
                        .filter(db::gist::Column::Id.eq(id))
                        .exec(&app.db)
                        .await?;
                }
                "archived" => assert_eq!(body["archived"], true),
                _ => {}
            }
        }
        let profile = format!("/api/discovery/users/{username}");
        let status = if kind == "public" {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        };
        let compat_user = format!("/api/v1/users/{username}");
        for path in [
            profile.clone(),
            compat_user.clone(),
            format!("{compat_user}/gists"),
            format!("{compat_user}/starred"),
            format!("{compat_user}/forked"),
            format!("/api/v1/user/{account_id}"),
            format!("/api/gists?scope=stars&user={username}"),
            format!("/api/gists?scope=public&owner={username}"),
        ] {
            request(&router, "GET", &path, None, None)
                .await?
                .check(status);
        }
        for viewer in [&cookie, &admin] {
            request(&router, "GET", &profile, Some(viewer), None)
                .await?
                .check(StatusCode::OK);
        }
        if kind != "public" {
            request(
                &router,
                "PUT",
                &format!("/api/gists/{public_id}/star"),
                Some(&cookie),
                None,
            )
            .await?
            .check(StatusCode::OK);
        }
    }
    let directory = request(&router, "GET", "/api/discovery/users?q=person-", None, None)
        .await?
        .json()?;
    assert_eq!(directory["total"], 1);
    assert_eq!(directory["users"][0]["username"], "person-public");
    assert_eq!(directory["users"][0]["gist_count"], 1);
    let stars = request(
        &router,
        "GET",
        &format!("/api/discovery/gists/{public_id}/stars"),
        None,
        None,
    )
    .await?
    .json()?;
    assert_eq!(stars["total"], 0);
    let unlisted = request(
        &router,
        "GET",
        &format!("/api/gists/{unlisted_id}"),
        None,
        None,
    )
    .await?;
    unlisted.check(StatusCode::OK);
    assert_eq!(unlisted.json()?["owner_profile_visible"], false);
    Ok(())
}

#[tokio::test]
async fn nicknames_are_returned_without_changing_login_or_snippet_paths() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let router = router(app);
    let owner = register(&router, "alias-user").await?;
    request(
        &router,
        "PATCH",
        "/api/settings/account",
        Some(&owner),
        Some(json!({"display_name": "  代码伙伴  "})),
    )
    .await?
    .check(StatusCode::OK);
    let snippet = request(
        &router,
        "POST",
        "/api/gists",
        Some(&owner),
        Some(gist("public", "One", "fn main() {}\n")),
    )
    .await?
    .json()?;
    assert_eq!(snippet["owner"], "alias-user");
    assert_eq!(snippet["owner_display_name"], "代码伙伴");
    assert!(
        snippet["clone_url"]
            .as_str()
            .unwrap()
            .contains("/git/alias-user/")
    );
    let directory = request(
        &router,
        "GET",
        "/api/discovery/users?q=%E4%BB%A3%E7%A0%81%E4%BC%99%E4%BC%B4",
        None,
        None,
    )
    .await?
    .json()?;
    assert_eq!(directory["total"], 1);
    assert_eq!(directory["users"][0]["username"], "alias-user");
    let id = snippet["id"].as_str().unwrap();
    let comment = request(
        &router,
        "POST",
        &format!("/api/gists/{id}/comments"),
        Some(&owner),
        Some(json!({"body":"Hello"})),
    )
    .await?;
    comment.check(StatusCode::CREATED);
    assert_eq!(comment.json()?["author_display_name"], "代码伙伴");
    let clear = request(
        &router,
        "PATCH",
        "/api/settings/account",
        Some(&owner),
        Some(json!({"display_name":""})),
    )
    .await?
    .json()?;
    assert_eq!(clear["display_name"], "");
    assert_eq!(clear["username"], "alias-user");
    Ok(())
}

#[tokio::test]
async fn branding_is_admin_only_persists_and_rejects_conflicting_edits() -> anyhow::Result<()> {
    let (root, app) = fixture().await?;
    let service = router(app);
    let admin = register(&service, "brand-admin").await?;
    let reader = register(&service, "brand-reader").await?;
    let path = "/api/admin/branding";
    request(&service, "GET", path, None, None)
        .await?
        .check(StatusCode::UNAUTHORIZED);
    request(&service, "GET", path, Some(&reader), None)
        .await?
        .check(StatusCode::FORBIDDEN);
    let initial = request(&service, "GET", path, Some(&admin), None)
        .await?
        .json()?;
    assert_eq!(initial["logo_url"], "/nibble.png");
    let stale =
        json!({"name":"First change", "revision":initial["revision"], "logo":{"action":"keep"}});
    request(&service, "PUT", path, Some(&reader), Some(stale.clone()))
        .await?
        .check(StatusCode::FORBIDDEN);
    let bad = json!({"name":"Invalid", "revision":initial["revision"], "logo":{"action":"replace", "data":STANDARD.encode(b"<svg></svg>")}});
    request(&service, "PUT", path, Some(&admin), Some(bad))
        .await?
        .check(StatusCode::BAD_REQUEST);

    let mut logo = Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(160, 90).write_to(&mut logo, image::ImageFormat::Png)?;
    let change = json!({"name":"  Studio snippets  ", "revision":initial["revision"], "logo":{"action":"replace", "data":STANDARD.encode(logo.into_inner())}});
    let changed = request(&service, "PUT", path, Some(&admin), Some(change)).await?;
    changed.check(StatusCode::OK);
    let changed = changed.json()?;
    let logo_url = changed["logo_url"].as_str().unwrap();
    assert!(logo_url.starts_with("/assets/site-logo/"));
    let logo = request(&service, "GET", logo_url, None, None).await?;
    logo.check(StatusCode::OK);
    assert_eq!(logo.headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(logo.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(
        logo.headers[header::CACHE_CONTROL]
            .to_str()?
            .contains("immutable")
    );
    let decoded = image::load_from_memory(&logo.body)?;
    assert_eq!(decoded.width(), 120);
    request(&service, "PUT", path, Some(&admin), Some(stale))
        .await?
        .check(StatusCode::CONFLICT);

    drop(service);
    let service = router(App::new(Config::load(Some(&root.path().join("config.yml")))?).await?);
    let session = request(&service, "GET", "/api/session", None, None)
        .await?
        .json()?;
    assert_eq!(session["instance_name"], "Studio snippets");
    assert_eq!(session["instance_logo"], logo_url);
    let rename =
        json!({"name":"Studio notes", "revision":changed["revision"], "logo":{"action":"keep"}});
    let renamed = request(&service, "PUT", path, Some(&admin), Some(rename))
        .await?
        .json()?;
    assert_eq!(renamed["logo_url"], logo_url);
    let reset = json!({"name":null, "revision":renamed["revision"], "logo":{"action":"reset"}});
    let reset = request(&service, "PUT", path, Some(&admin), Some(reset))
        .await?
        .json()?;
    assert_eq!(reset["logo_url"], "/nibble.png");
    assert_eq!(reset["name"], Value::Null);
    request(&service, "GET", logo_url, None, None)
        .await?
        .check(StatusCode::NOT_FOUND);
    Ok(())
}
