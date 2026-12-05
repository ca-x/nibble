//! Executable form of the deployment and design contracts that used to live
//! only in prose. Each test names the claim it replaces.

use super::*;

/// README: every documented YAML key is read by the configuration loader.
#[test]
fn readme_configuration_table_matches_the_loader() -> anyhow::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or_else(|| anyhow::anyhow!("repository root"))?
        .to_path_buf();
    let mut sources = String::new();
    fn collect(dir: &std::path::Path, out: &mut String) -> anyhow::Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                collect(&path, out)?;
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push_str(&fs::read_to_string(&path)?);
            }
        }
        Ok(())
    }
    collect(&root.join("rust/app/src"), &mut sources)?;
    for readme in ["README.md", "README.zh-CN.md"] {
        let text = fs::read_to_string(root.join(readme))?;
        let mut checked = 0;
        for line in text.lines() {
            let mut cells = line.split('|').map(str::trim);
            if cells.next() != Some("") {
                continue;
            }
            let Some(key) = cells.next() else { continue };
            let Some(env) = cells.next() else { continue };
            let (Some(key), Some(env)) = (
                key.strip_prefix('`').and_then(|k| k.strip_suffix('`')),
                env.strip_prefix('`').and_then(|e| e.strip_suffix('`')),
            ) else {
                continue;
            };
            if !key.contains(['.', '-']) || !(env.starts_with("NIBBLE_") || env.starts_with("OG_"))
            {
                continue;
            }
            assert!(
                sources.contains(&format!("\"{key}\"")),
                "{readme} documents `{key}` but no loader reads it"
            );
            let alias = env
                .trim_start_matches("NIBBLE_")
                .trim_start_matches("OG_")
                .to_ascii_lowercase()
                .replace('_', "-");
            let normalized = key.replace('.', "-");
            assert!(
                alias == normalized || alias == normalized.replace('-', "_"),
                "{readme}: `{env}` does not follow the prefix rule for `{key}`"
            );
            checked += 1;
        }
        assert!(checked >= 25, "{readme} table lost rows: {checked}");
    }
    Ok(())
}

/// design.md: HawDB is pinned to 0.42 and the lockfile binds Zstandard 1.5.7.
#[test]
fn hawdb_and_zstd_versions_stay_pinned_together() -> anyhow::Result<()> {
    let manifest = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))?;
    assert!(manifest.contains("hawdb-core = { version = \"=0.42.0\""));
    assert!(manifest.contains("hawdb-search = { version = \"=0.42.0\""));
    let lock = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"))?;
    assert!(
        lock.contains("version = \"2.1.3+zstd.1.5.7\""),
        "Cargo.lock must keep the zstd-sys ABI HawDB 0.42 was built against"
    );
    Ok(())
}

/// README: the documented schema version is the version the migrator installs.
#[test]
fn readme_schema_version_matches_the_migrator() -> anyhow::Result<()> {
    let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/db.rs"))?;
    let version = source
        .split("const VERSION: i32 = ")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .ok_or_else(|| anyhow::anyhow!("schema VERSION constant"))?
        .trim();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or_else(|| anyhow::anyhow!("repository root"))?
        .to_path_buf();
    for (file, needle) in [
        ("README.md", format!("schema is at version {version}")),
        ("README.zh-CN.md", format!("版本为 {version}")),
    ] {
        let text = fs::read_to_string(root.join(file))?;
        assert!(
            text.contains(&needle),
            "{file} must document schema {version}"
        );
    }
    Ok(())
}

/// design.md: semantic search is opt-in; private content needs a second flag.
#[test]
fn semantic_search_defaults_are_off_and_private_embedding_is_explicit() -> anyhow::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let none = crate::gists::EmbeddingConfig::load(|_| None, root)?;
    assert!(none.is_none());
    let enabled = crate::gists::EmbeddingConfig::load(|key| match key {
        "search.ollama-url" => Some("http://127.0.0.1:11434".into()),
        "search.embedding-model" => Some("bge-m3".into()),
        "search.embedding-version" => Some("1".into()),
        _ => None,
    }, root)?
    .ok_or_else(|| anyhow::anyhow!("configured embeddings"))?;
    let (private, floor) = enabled.policy();
    assert!(!private, "search.embed-private must default to false");
    assert_eq!(floor, 0.35);
    let private = crate::gists::EmbeddingConfig::load(|key| match key {
        "search.ollama-url" => Some("http://127.0.0.1:11434".into()),
        "search.embedding-model" => Some("bge-m3".into()),
        "search.embedding-version" => Some("1".into()),
        "search.embed-private" => Some("true".into()),
        _ => None,
    }, root)?
    .ok_or_else(|| anyhow::anyhow!("configured embeddings"))?;
    assert!(private.policy().0);
    Ok(())
}

/// PORTING.md: unlisted snippets stay out of public lists but open by link.
#[tokio::test]
async fn unlisted_links_work_while_public_lists_stay_clean() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app);
    let owner = register(&http, "unlisted-owner").await?;
    let mut input = gist("unlisted", "By link only", "link body\n");
    input["slug"] = json!("by-link");
    let created = request(&http, "POST", "/api/gists", Some(&owner), Some(input)).await?;
    created.check(StatusCode::CREATED);
    let id = created.json()?["id"].as_str().unwrap().to_owned();
    for url in [
        "/api/gists?scope=public".to_owned(),
        "/api/gists/public".to_owned(),
        "/api/v1/gists/public".to_owned(),
    ] {
        let list = request(&http, "GET", &url, None, None).await?;
        list.check(StatusCode::OK);
        let body = list.json()?;
        let rows = body["gists"].as_array().cloned().unwrap_or_default();
        assert!(
            rows.iter().all(|row| row["id"] != json!(id.clone())),
            "{url} leaked an unlisted snippet"
        );
    }
    request(&http, "GET", &format!("/api/gists/{id}"), None, None)
        .await?
        .check(StatusCode::OK);
    Ok(())
}

/// PORTING.md: the first local account becomes the administrator.
#[tokio::test]
async fn first_local_account_is_the_administrator() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app);
    let first = register(&http, "first-user").await?;
    let second = register(&http, "second-user").await?;
    for (cookie, admin) in [(&first, true), (&second, false)] {
        let session = request(&http, "GET", "/api/session", Some(cookie), None).await?;
        session.check(StatusCode::OK);
        assert_eq!(session.json()?["user"]["admin"], json!(admin));
    }
    Ok(())
}

/// plan: a repeated save with unchanged content preserves the latest revision.
#[tokio::test]
async fn unchanged_save_keeps_the_published_revision() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app);
    let owner = register(&http, "stable-save").await?;
    let created = request(
        &http,
        "POST",
        "/api/gists",
        Some(&owner),
        Some(gist("public", "Stable", "same bytes\n")),
    )
    .await?;
    created.check(StatusCode::CREATED);
    let initial = created.json()?;
    let id = initial["id"].as_str().unwrap();
    let mut edit = gist("public", "Stable", "same bytes\n");
    edit["revision"] = initial["revision"].clone();
    edit["version"] = initial["version"].clone();
    let saved = request(
        &http,
        "PATCH",
        &format!("/api/gists/{id}"),
        Some(&owner),
        Some(edit),
    )
    .await?;
    saved.check(StatusCode::OK);
    assert_eq!(saved.json()?["revision"], initial["revision"]);
    Ok(())
}

/// design.md: two saves racing the same parent produce one win, one conflict.
#[tokio::test]
async fn concurrent_saves_of_one_parent_yield_one_conflict() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app.clone());
    let owner = register(&http, "race-owner").await?;
    let created = request(
        &http,
        "POST",
        "/api/gists",
        Some(&owner),
        Some(gist("public", "Race", "base\n")),
    )
    .await?;
    let initial = created.json()?;
    let id = initial["id"].as_str().unwrap().to_owned();
    let mut edit = gist("public", "Race", "winner\n");
    edit["revision"] = initial["revision"].clone();
    edit["version"] = initial["version"].clone();
    let url = format!("/api/gists/{id}");
    let (first, second) = tokio::join!(
        request(&http, "PATCH", &url, Some(&owner), Some(edit.clone())),
        request(&http, "PATCH", &url, Some(&owner), Some(edit)),
    );
    let statuses = [first?.status, second?.status];
    assert!(
        statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::CONFLICT),
        "expected one success and one conflict, got {statuses:?}"
    );
    Ok(())
}

/// design.md: share grants last at most 30 minutes; five Argon2 tries per minute.
#[test]
fn share_visitor_budgets_match_the_design_contract() -> anyhow::Result<()> {
    let source = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/shares/visitor.rs"
    ))?;
    for constant in [
        "const GRANT_AGE: i64 = 30 * 60;",
        "const ATTEMPT_WINDOW: i64 = 60;",
        "const ATTEMPTS_PER_WINDOW: i32 = 5;",
    ] {
        assert!(
            source.contains(constant),
            "visitor budget changed: {constant}"
        );
    }
    let shares = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/shares.rs"))?;
    assert!(shares.contains("slots: Arc::new(Semaphore::new(2))"));
    assert!(shares.contains("git_reads: Arc::new(Semaphore::new(4))"));
    Ok(())
}
