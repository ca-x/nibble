use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use sea_orm::TransactionTrait;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::db;

#[tokio::test]
async fn filters_escape_literals_and_empty_credentials_never_bind() -> Result<()> {
    let settings = |key: &str| match key {
        "ldap.url" => Some("ldap://127.0.0.1:1".into()),
        "ldap.start-tls" => Some("false".into()),
        "ldap.search-base" => Some("dc=fixture,dc=test".into()),
        "ldap.search-filter" => Some("(&(objectClass=person)(uid=%s))".into()),
        _ => None,
    };
    let directory = configure(settings)?.unwrap();
    assert_eq!(
        directory.filter("first.last"),
        "(&(objectClass=person)(uid=first.last))"
    );
    assert_eq!(
        directory.filter("a*)(uid=b"),
        r"(&(objectClass=person)(uid=a\2a\29\28uid=b))"
    );
    assert!(directory.authenticate("anyone", "").await?.is_none());
    Ok(())
}

#[test]
fn directory_identifiers_support_both_textual_and_binary_attributes() {
    let entry = SearchEntry {
        dn: "uid=alice,dc=fixture,dc=test".into(),
        attrs: [("entryUUID".into(), vec!["stable-id".into()])].into(),
        bin_attrs: [("objectGUID".into(), vec![vec![1, 2, 3, 255]])].into(),
    };
    assert_eq!(
        stable_subject(&entry, "entryUUID").as_deref(),
        Some("entryuuid:c3RhYmxlLWlk")
    );
    assert_eq!(
        stable_subject(&entry, "objectGUID").as_deref(),
        Some("objectguid:AQID_w")
    );
}

#[tokio::test]
#[ignore = "requires the OpenLDAP fixture in NIBBLE_TEST_LDAP_URL"]
async fn openldap_binds_provisions_once_and_preserves_registration_policy() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("nibble.yml");
    let contents = serde_yaml::to_string(&json!({
        "data-dir": root.path(),
        "ssh.git-enabled": "disabled",
        "ldap.url": std::env::var("NIBBLE_TEST_LDAP_URL")?,
        "ldap.start-tls": false,
        "ldap.search-base": "dc=fixture,dc=test",
        "ldap.bind-dn": "cn=reader,dc=fixture,dc=test",
        "ldap.bind-credentials": "fixture-reader-secret",
    }))?;
    std::fs::write(&path, contents)?;
    let app = App::new(crate::config::Config::load(Some(&path))?).await?;
    let router = crate::router(app.clone());
    let login = |name: &str, credential: &str| {
        let body = json!({"username": name, "password": credential});
        router.clone().oneshot(
            Request::post("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    let credential = "fixture-user-secret";
    let local = auth::insert_account(&app.db, "collision", String::new(), false).await?;
    assert_eq!(
        login("collision", credential).await?.status(),
        StatusCode::CONFLICT
    );
    assert!(!has_identity(&app, &app.db, &local.id).await?);
    assert_eq!(login("alice", "").await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        login("alice", "wrong").await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        login("twins", credential).await?.status(),
        StatusCode::UNAUTHORIZED
    );

    let first = login("alice", credential).await?;
    assert_eq!(first.status(), StatusCode::OK);
    let first: Value = serde_json::from_slice(&to_bytes(first.into_body(), 4096).await?)?;
    let id = first["id"].as_str().unwrap();
    assert!(has_identity(&app, &app.db, id).await?);

    db::setting::Entity::insert(db::setting::ActiveModel {
        key: sea_orm::Set("registration_open".into()),
        value: sea_orm::Set(false),
    })
    .exec(&app.db)
    .await?;
    assert_eq!(
        login("bob", credential).await?.status(),
        StatusCode::FORBIDDEN
    );
    let tx = app.db.begin().await?;
    registration::set_open(&tx, true).await?;
    tx.commit().await?;
    assert_eq!(login("bob", credential).await?.status(), StatusCode::OK);

    let tx = app.db.begin().await?;
    registration::set_open(&tx, false).await?;
    tx.commit().await?;
    assert_eq!(
        login("collision", credential).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert!(!has_identity(&app, &app.db, &local.id).await?);
    let linked = login("alice", credential).await?;
    assert_eq!(linked.status(), StatusCode::OK);
    let linked: Value = serde_json::from_slice(&to_bytes(linked.into_body(), 4096).await?)?;
    assert_eq!(linked["id"], id);
    Ok(())
}
