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
    let enabled = crate::gists::EmbeddingConfig::load(
        |key| match key {
            "search.ollama-url" => Some("http://127.0.0.1:11434".into()),
            "search.embedding-model" => Some("bge-m3".into()),
            "search.embedding-version" => Some("1".into()),
            _ => None,
        },
        root,
    )?
    .ok_or_else(|| anyhow::anyhow!("configured embeddings"))?;
    let (private, floor) = enabled.policy();
    assert!(!private, "search.embed-private must default to false");
    assert_eq!(floor, 0.35);
    let private = crate::gists::EmbeddingConfig::load(
        |key| match key {
            "search.ollama-url" => Some("http://127.0.0.1:11434".into()),
            "search.embedding-model" => Some("bge-m3".into()),
            "search.embedding-version" => Some("1".into()),
            "search.embed-private" => Some("true".into()),
            _ => None,
        },
        root,
    )?
    .ok_or_else(|| anyhow::anyhow!("configured embeddings"))?;
    assert!(private.policy().0);
    Ok(())
}

/// Every feature listed in the release notes has a reachable server surface.
#[test]
fn assistant_mcp_and_ai_configuration_are_wired() -> anyhow::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let main = fs::read_to_string(root.join("src/main.rs"))?;
    for mount in [
        "mod assistant;",
        "mod ai_settings;",
        "mod mcp;",
        "merge(assistant::routes())",
        "merge(ai_settings::routes())",
        "merge(mcp_settings::routes())",
        "merge(search_settings::routes())",
        ".route(mcp::ENDPOINT, any(mcp::http))",
    ] {
        assert!(
            main.contains(mount),
            "release feature is not mounted: {mount}"
        );
    }
    let assistant = fs::read_to_string(root.join("src/assistant.rs"))?;
    assert!(assistant.contains("async fn chat("));
    assert!(assistant.contains("generate_text("));
    Ok(())
}

/// The assistant has no unauthenticated shortcut, even before configuration.
#[tokio::test]
async fn assistant_chat_requires_a_session() -> anyhow::Result<()> {
    let (_root, app) = fixture().await?;
    let http = router(app);
    let anonymous = request(
        &http,
        "POST",
        "/api/assistant/chat",
        None,
        Some(json!({ "messages": [{ "role": "user", "content": "hello" }] })),
    )
    .await?;
    assert!(
        anonymous.status == StatusCode::UNAUTHORIZED || anonymous.status == StatusCode::FORBIDDEN,
        "assistant chat must require a session"
    );
    Ok(())
}

/// The administration page has an explicit install action for local search models.
#[test]
fn semantic_search_has_an_explicit_model_install_api() -> anyhow::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let settings = fs::read_to_string(root.join("src/search_settings.rs"))?;
    assert!(
        settings.contains(".route(\"/api/admin/search/model/install\", post(install))"),
        "the local model needs an explicit administrator install route"
    );
    assert!(settings.contains("async fn install("));
    assert!(settings.contains("ensure_active_model_installed"));
    let frontend = fs::read_to_string(root.join("../../web/src/search-settings.tsx"))?;
    assert!(frontend.contains("/admin/search/model/install"));
    assert!(frontend.contains("downloadModel"));
    Ok(())
}

/// Semantic search via the assistant provider is strictly opt-in.
#[test]
fn assistant_provider_search_requires_configuration() -> anyhow::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let settings = fs::read_to_string(root.join("src/search_settings.rs"))?;
    assert!(
        settings.contains("match (\n                crate::ai_settings::provider(app_config, ai)?,\n                &saved.ai_model,\n            )"),
        "automatic provider search must require both provider and embedding model"
    );
    assert!(
        settings.contains("crate::gists::supports_embeddings(&provider.name)"),
        "automatic provider search must verify embedding support"
    );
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

/// design.md: keyword search projects at most 48 KiB of text per snippet.
#[test]
fn keyword_projection_budget_is_48_kib() -> anyhow::Result<()> {
    let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/gists.rs"))?;
    assert!(source.contains("const SEARCH_BYTES: usize = 48 * 1024;"));
    Ok(())
}

/// design.md: semantic budgets are 128 KiB per file, 256 KiB per tree,
/// 512 gists, 512 chunks, 1,200-byte / 24-line chunks, top 100, eight locations.
#[test]
fn semantic_budgets_match_the_design_contract() -> anyhow::Result<()> {
    let semantic = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/gists/search/semantic.rs"
    ))?;
    for constant in [
        "const MAX_ROWS: usize = 512;",
        "const MAX_CHUNKS: usize = 512;",
        "const MAX_FILE_BYTES: usize = 128 * 1024;",
        "const MAX_TREE_BYTES: usize = 256 * 1024;",
        "const CHUNK_BYTES: usize = 1200;",
        "const CHUNK_LINES: usize = 24;",
        "const TOP_SEMANTIC_GISTS: usize = 100;",
    ] {
        assert!(
            semantic.contains(constant),
            "semantic budget changed: {constant}"
        );
    }
    let search = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/gists/search.rs"))?;
    assert!(search.contains("const MAX_LOCATIONS: usize = 8;"));
    Ok(())
}

/// parity doc: revision diffs load at most an 80 KiB Git patch.
#[test]
fn revision_diff_budget_is_80_kib() -> anyhow::Result<()> {
    let source = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/git/revision_diff.rs"
    ))?;
    assert!(source.contains("const MAX_PATCH_BYTES: usize = 80 * 1024;"));
    Ok(())
}

/// parity doc: OpenGist detail listings cap at 50 files and 512 KiB per body.
#[test]
fn compat_listing_caps_match_the_reference() -> anyhow::Result<()> {
    let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/compat_api.rs"))?;
    assert!(source.contains("const MAX_FILES: usize = 50;"));
    assert!(source.contains("const TRUNCATE_LIMIT: usize = 2 << 18;"));
    assert!(source.contains("const DEFAULT_PER_PAGE: usize = 30;"));
    assert!(source.contains("const MAX_PER_PAGE: usize = 100;"));
    Ok(())
}

/// design.md: the instance holds one data directory; the README build story
/// must keep the CI toolchain floor and the package version in sync.
#[test]
fn release_metadata_stays_consistent() -> anyhow::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or_else(|| anyhow::anyhow!("repository root"))?
        .to_path_buf();
    let manifest = fs::read_to_string(root.join("rust/app/Cargo.toml"))?;
    let version = manifest
        .split("version = \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .ok_or_else(|| anyhow::anyhow!("package version"))?;
    let floor = manifest
        .split("rust-version = \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .ok_or_else(|| anyhow::anyhow!("rust-version"))?;
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    assert!(
        ci.contains(&format!("rustup toolchain install {floor}")),
        "CI toolchain must match the Cargo rust-version floor"
    );
    let package = fs::read_to_string(root.join("web/package.json"))?;
    assert!(
        package.contains(&format!("\"version\": \"{version}\"")),
        "web/package.json must track the Cargo version"
    );
    for readme in ["README.md", "README.zh-CN.md"] {
        let text = fs::read_to_string(root.join(readme))?;
        assert!(
            text.contains(&format!("v{version}")),
            "{readme} must reference the current release v{version}"
        );
        assert!(
            text.contains(floor),
            "{readme} must document the Rust floor {floor}"
        );
    }
    Ok(())
}
