use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Client, StatusCode};
use sea_orm::{ActiveModelTrait, EntityTrait, Set};
use serde_json::Value;

use crate::{App, auth, config::Config, db, router};

use super::{canonical_name, reconcile_push_options, resolve_repository};

async fn fixture() -> Result<(
    tempfile::TempDir,
    App,
    String,
    Client,
    tokio::task::JoinHandle<()>,
)> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("config.yaml");
    let config = serde_json::json!({ "data-dir": directory.path(), "ssh.git-enabled": "disabled" });
    fs::write(&path, serde_yaml::to_string(&config)?)?;
    let app = App::new(Config::load(Some(&path))?).await?;
    super::migrate(&app.db).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let routes = router(app.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, routes).await.expect("serve Git test");
    });
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    Ok((directory, app, origin, client, server))
}

async fn owner(app: &App, name: &str) -> Result<(String, String)> {
    let user = auth::cli_create(app, name, "a local test passphrase".into(), false)
        .await
        .map_err(|error| anyhow::anyhow!("test account: {error:?}"))?;
    let token = format!("nbl_{}", auth::random_secret());
    db::access_token::ActiveModel {
        id: Set(uuid::Uuid::new_v4().to_string()),
        account_id: Set(user.id.clone()),
        name: Set("Git test".into()),
        digest: Set(auth::digest(&token)),
        scope: Set("write".into()),
        created_at: Set(db::now()),
    }
    .insert(&app.db)
    .await?;
    Ok((user.id, token))
}

fn git(work: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git").current_dir(work).args(args).output()?;
    ensure!(
        output.status.success(),
        "git exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn commit(work: &Path, text: &str) -> Result<()> {
    fs::write(work.join("readme.md"), text)?;
    git(work, &["add", "--all"])?;
    git(
        work,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-m",
            text,
        ],
    )
}

async fn push(work: &Path, origin: &str, token: &str, options: &[&str]) -> Result<()> {
    let work = work.to_owned();
    let extra_header = format!(
        "http.extraHeader=Authorization: Basic {}",
        STANDARD.encode(format!("alice:{token}"))
    );
    let origin = origin.to_owned();
    let options: Vec<_> = options.iter().map(|option| (*option).to_owned()).collect();
    tokio::task::spawn_blocking(move || {
        let mut args = vec!["-c", extra_header.as_str(), "push"];
        for option in &options {
            args.extend(["-o", option.as_str()]);
        }
        args.extend([&origin, "HEAD:refs/heads/master"]);
        git(&work, &args)
    })
    .await?
}

async fn dumb_clone(directory: &Path, remote: String, target: &'static str) -> Result<()> {
    let directory = directory.to_owned();
    tokio::task::spawn_blocking(move || {
        let output = Command::new("git")
            .current_dir(directory)
            .env("GIT_SMART_HTTP", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["clone", &remote, target])
            .output()?;
        ensure!(
            output.status.success(),
            "Dumb HTTP clone exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn native_dumb_http_clones_loose_and_packed_objects_with_gist_permissions() -> Result<()> {
    let (directory, app, origin, client, server) = fixture().await?;
    let (owner_id, token) = owner(&app, "alice").await?;
    let (_, other_token) = owner(&app, "bob").await?;
    let remote = format!("{origin}/alice/dumb-example.git");
    let work = directory.path().join("source");
    fs::create_dir(&work)?;
    git(&work, &["init", "--initial-branch=master", "."])?;
    commit(&work, "first version\n")?;
    push(&work, &remote, &token, &["visibility=public"]).await?;
    let row = resolve_repository(&app, &owner_id, "dumb-example")
        .await
        .map_err(|error| anyhow::anyhow!("resolve public gist: {error:?}"))?
        .context("initialized gist")?;
    let first = row.revision.context("initial commit")?;
    let loose = format!("objects/{}/{}", &first[..2], &first[2..]);
    let object = client
        .get(format!("{remote}/{loose}"))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(
        object.headers()["content-type"],
        "application/x-git-loose-object"
    );
    assert_eq!(object.headers()["cache-control"], "private, no-store");
    assert!(!object.bytes().await?.is_empty());
    dumb_clone(directory.path(), remote.clone(), "loose").await?;
    assert_eq!(
        fs::read(directory.path().join("loose/readme.md"))?,
        b"first version\n"
    );

    let repository = directory.path().join("repos").join(&row.id);
    git(&repository, &["repack", "-a", "-d"])?;
    assert!(!repository.join(&loose).exists());
    let canonical = format!("{origin}/git/alice/{}.git", row.id);
    dumb_clone(directory.path(), canonical, "packed").await?;
    assert_eq!(
        fs::read(directory.path().join("packed/readme.md"))?,
        b"first version\n"
    );

    commit(&work, "now private\n")?;
    push(&work, &remote, &token, &["visibility=private"]).await?;
    for suffix in ["info/refs", "HEAD", "objects/info/packs"] {
        let url = format!("{remote}/{suffix}");
        let response = client.get(&url).send().await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{suffix}");
        assert!(response.headers().contains_key("www-authenticate"));
        assert_eq!(
            client
                .get(&url)
                .basic_auth("bob", Some(&other_token))
                .send()
                .await?
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            client
                .get(&url)
                .basic_auth("alice", Some(&token))
                .send()
                .await?
                .status(),
            StatusCode::OK
        );
    }
    let forbidden = client
        .get(format!("{remote}/objects/info/alternates"))
        .basic_auth("alice", Some(token))
        .send()
        .await?;
    assert_eq!(forbidden.status(), StatusCode::NOT_FOUND);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn native_init_redirect_is_owner_bound_and_consumed_once() -> Result<()> {
    let (directory, app, origin, client, server) = fixture().await?;
    let (owner_id, token) = owner(&app, "alice").await?;
    let (_, other) = owner(&app, "bob").await?;
    let start = format!("{origin}/init/info/refs?service=git-receive-pack");
    let first = client
        .get(&start)
        .basic_auth("alice", Some(&token))
        .send()
        .await?;
    let second = client
        .get(&start)
        .basic_auth("alice", Some(&token))
        .send()
        .await?;
    let redirect = |response: &reqwest::Response| -> Result<url::Url> {
        assert_eq!(response.status(), StatusCode::FOUND);
        let location = response.headers()["location"].to_str()?;
        assert!(location.starts_with("../"));
        Ok(response.url().join(location)?)
    };
    let first = redirect(&first)?;
    let second = redirect(&second)?;
    assert_ne!(first, second);
    assert_eq!(
        client
            .get(first.clone())
            .basic_auth("bob", Some(&other))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(first.clone())
            .basic_auth("alice", Some(&token))
            .send()
            .await?
            .status(),
        StatusCode::OK
    );

    let work = directory.path().join("source");
    fs::create_dir(&work)?;
    git(&work, &["init", "--initial-branch=master", "."])?;
    commit(&work, "initialized via the second ticket\n")?;
    let remote = second
        .as_str()
        .split_once("/info/refs")
        .context("packed ticket URL")?
        .0;
    push(&work, remote, &token, &["url=ticket-claimed"]).await?;
    let row = resolve_repository(&app, &owner_id, "ticket-claimed")
        .await
        .unwrap()
        .context("published gist")?;
    assert!(row.revision.is_some());
    assert_eq!(
        client
            .get(second)
            .basic_auth("alice", Some(&token))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(first)
            .basic_auth("alice", Some(&token))
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn revision_diff_uses_published_history_and_gist_permissions() -> Result<()> {
    let (directory, app, origin, client, server) = fixture().await?;
    let (owner_id, token) = owner(&app, "alice").await?;
    let (_, other_token) = owner(&app, "bob").await?;
    let remote = format!("{origin}/alice/diff-example.git");
    let work = directory.path().join("diff-work");
    fs::create_dir(&work)?;
    git(&work, &["init", "--initial-branch=master", "."])?;
    commit(&work, "before\n")?;
    push(&work, &remote, &token, &["visibility=private"]).await?;
    let first = resolve_repository(&app, &owner_id, "diff-example")
        .await
        .unwrap()
        .context("initialized gist")?;
    let first_sha = first.revision.context("initial commit")?;

    commit(&work, "after\n")?;
    push(&work, &remote, &token, &[]).await?;
    let second = resolve_repository(&app, &owner_id, "diff-example")
        .await
        .unwrap()
        .context("updated gist")?;
    let second_sha = second.revision.context("published commit")?;
    let gist_url = format!("{origin}/api/gists/{}", first.id);
    let diff_url = |sha: &str| format!("{gist_url}/revisions/{sha}/diff");

    let path = diff_url(&second_sha);
    assert_eq!(
        client.get(&path).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(&path)
            .bearer_auth(other_token)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    let diff = client
        .get(&path)
        .bearer_auth(&token)
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(diff["sha"], second_sha);
    assert_eq!(diff["truncated"], false);
    assert!(
        diff["patch"]
            .as_str()
            .context("patch")?
            .contains("-before\n+after\n")
    );

    let initial = client
        .get(diff_url(&first_sha[..12]))
        .bearer_auth(&token)
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(initial["sha"], first_sha);
    assert!(
        initial["patch"]
            .as_str()
            .context("initial patch")?
            .contains("\n+before\n")
    );

    assert_eq!(
        client
            .get(diff_url("main~1"))
            .bearer_auth(&token)
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    let pending = app.git.commit_at(
        &first.id,
        &second_sha,
        &[("readme.md".into(), "unpublished\n".into())].into(),
        "alice",
        "Unpublished write",
    )?;
    assert_eq!(
        client
            .get(diff_url(&pending))
            .bearer_auth(&token)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn real_http_git_push_names_repository_and_publishes_options() -> Result<()> {
    let (directory, app, origin, client, server) = fixture().await?;
    let (owner_id, token) = owner(&app, "alice").await?;
    let (_, bob) = owner(&app, "bob").await?;
    let named = format!("{origin}/alice/my-gist.git");
    let advertisement = format!("{named}/info/refs?service=git-receive-pack");
    let wrong = client
        .get(&advertisement)
        .basic_auth("bob", Some(bob))
        .send()
        .await?;
    assert_eq!(wrong.status(), StatusCode::NOT_FOUND);
    let reserved = client
        .get(&advertisement)
        .basic_auth("alice", Some(&token))
        .send()
        .await?;
    assert_eq!(reserved.status(), StatusCode::OK);
    let unborn = resolve_repository(&app, &owner_id, "my-gist")
        .await
        .map_err(|error| anyhow::anyhow!("resolve reserved repository: {error:?}"))?
        .context("reserved name")?;
    assert_eq!(unborn.title, "my-gist");
    assert_ne!(unborn.id, "my-gist");
    assert!(unborn.revision.is_none());
    let upload = format!("{named}/info/refs?service=git-upload-pack");
    assert_eq!(
        client.get(upload).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(format!("{origin}/api/gists/{}", unborn.id))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(format!("{origin}/alice/my-gist"))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );

    let work = directory.path().join("work");
    fs::create_dir(&work)?;
    git(&work, &["init", "--initial-branch=master", "."])?;
    commit(&work, "first")?;
    push(
        &work,
        &named,
        &token,
        &[
            "url=New-Name",
            "title=My title",
            "description=one = two",
            "visibility=unlisted",
            "topics=rust dev-ops",
            "expire=1day",
        ],
    )
    .await?;
    let path = format!("{origin}/api/gists/{}", unborn.id);
    let response = client
        .get(&path)
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(response["title"], "My title");
    assert_eq!(response["description"], "one = two");
    assert_eq!(response["visibility"], "unlisted");
    assert_eq!(response["topics"], serde_json::json!(["rust", "dev-ops"]));
    assert!(
        response["clone_url"]
            .as_str()
            .is_some_and(|url| url.ends_with("/alice/new-name.git"))
    );
    let expiration = response["expires_at"].clone();
    assert!(expiration.is_string());
    for name in ["my-gist", "new-name"] {
        let page = client.get(format!("{origin}/alice/{name}")).send().await?;
        assert_eq!(page.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(page.headers()["location"], format!("/gists/{}", unborn.id));
    }
    let embed_url = format!("{origin}/alice/new-name.js?file=readme.md&dark");
    let embed = client.get(&embed_url).send().await?.error_for_status()?;
    assert_eq!(
        embed.headers()["content-type"],
        "text/javascript; charset=utf-8"
    );
    assert_eq!(embed.headers()["cache-control"], "private, no-store");
    let script = embed.text().await?;
    assert!(script.contains(&format!("/embed/{}", unborn.id)));
    assert!(script.contains("script.after(frame)"));

    let alias = format!("{origin}/alice/my-gist");
    let first_sha = response["revision"].as_str().context("initial revision")?;
    for (suffix, query) in [
        ("revisions".to_owned(), "?tab=history".to_owned()),
        (format!("rev/{first_sha}"), format!("?revision={first_sha}")),
    ] {
        let response = client.get(format!("{alias}/{suffix}")).send().await?;
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            response.headers()["location"],
            format!("/gists/{}{query}", unborn.id)
        );
    }
    let comment: Value = client
        .post(format!("{path}/comments"))
        .bearer_auth(&token)
        .json(&serde_json::json!({"body": "A comment with a permalink"}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let comment_id = comment["id"].as_str().context("comment ID")?;
    let comment_url = format!("{alias}/comments/{comment_id}");
    let comment_link = client.get(&comment_url).send().await?;
    assert_eq!(comment_link.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        comment_link.headers()["location"],
        format!("/gists/{}?tab=discussion#comment-{comment_id}", unborn.id)
    );
    let taken = format!("{origin}/alice/taken");
    push(&work, &taken, &token, &[]).await?;
    commit(&work, "second")?;
    push(
        &work,
        &named,
        &token,
        &[
            "url=taken",
            "title=Updated",
            "expire=7days",
            "visibility=private",
        ],
    )
    .await?;
    assert_eq!(
        client.get(&path).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    let private = client
        .get(&path)
        .bearer_auth(&token)
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(private["title"], "Updated");
    assert_eq!(
        client
            .get(&embed_url)
            .bearer_auth(&token)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client.get(&comment_url).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(private["expires_at"], expiration);
    assert_eq!(
        canonical_name(&app, &owner_id, &unborn.id)
            .await
            .unwrap()
            .as_deref(),
        Some("new-name")
    );
    let other = resolve_repository(&app, &owner_id, "taken")
        .await
        .unwrap()
        .context("taken alias")?;
    assert_ne!(other.id, unborn.id);
    assert_eq!(
        client
            .get(format!("{origin}/alice/my-gist"))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    reconcile_push_options(&app).await.unwrap();
    let unchanged = db::gist::Entity::find_by_id(&unborn.id)
        .one(&app.db)
        .await?
        .context("updated repository")?;
    assert_eq!(unchanged.title, "Updated");
    push(
        &work,
        &format!("{origin}/init"),
        &token,
        &["url=from-init", "title=Automatic init"],
    )
    .await?;
    let initialized = resolve_repository(&app, &owner_id, "from-init")
        .await
        .unwrap()
        .context("auto-initialized repository")?;
    assert_ne!(initialized.id, unborn.id);
    assert!(initialized.revision.is_some());
    assert_eq!(initialized.title, "Automatic init");
    server.abort();
    Ok(())
}

#[tokio::test]
async fn separate_host_app_instances_preserve_name_uniqueness_and_metadata_versions() -> Result<()>
{
    let (directory, app, _origin, _client, server) = fixture().await?;
    let (owner_id, _) = owner(&app, "alice").await?;
    let (bob_id, _) = owner(&app, "bob").await?;
    let other_process =
        App::new(Config::load(Some(&directory.path().join("config.yaml")))?).await?;
    let (one, two) = tokio::join!(
        super::reserve_repository(&app, &owner_id, Some("same-name")),
        super::reserve_repository(&other_process, &owner_id, Some("same-name")),
    );
    let one = one.unwrap();
    let two = two.unwrap();
    assert_eq!(
        one.id, two.id,
        "same owner racing the same name must converge"
    );
    let bob = super::reserve_repository(&other_process, &bob_id, Some("same-name"))
        .await
        .unwrap();
    assert_ne!(one.id, bob.id, "names are owner-scoped");

    // Recreate the files committed by independent Git hook processes before either SQL publication.
    let root = directory.path().join("repos/.push-options").join(&one.id);
    let context = serde_json::to_vec(&super::push_context(&one))?;
    let refs = format!("{} {} refs/heads/main\n", "0".repeat(40), "1".repeat(40));
    for (request, title) in [
        ("request-one", "First publication"),
        ("request-two", "Another publication"),
    ] {
        let path = root.join(request);
        fs::create_dir_all(&path)?;
        fs::write(path.join("context.json"), &context)?;
        fs::write(path.join("requested"), &refs)?;
        fs::write(path.join("accepted"), &refs)?;
        fs::write(path.join("options"), format!("title={title}\0"))?;
    }
    let mut receipts = app.git.recover_repository_push_options(&one.id)?;
    assert_eq!(receipts.len(), 2);
    let first = receipts.pop().context("first receipt")?;
    let second = receipts.pop().context("second receipt")?;
    let (first_result, second_result) = tokio::join!(
        super::publish_push_options(&app, first),
        super::publish_push_options(&other_process, second),
    );
    assert!(
        first_result.is_ok() || second_result.is_ok(),
        "neither process published"
    );
    let before_replay = db::gist::Entity::find_by_id(&one.id)
        .one(&app.db)
        .await?
        .context("published gist")?;
    assert!(before_replay.updated_at > one.updated_at);
    assert!(matches!(
        before_replay.title.as_str(),
        "First publication" | "Another publication"
    ));
    reconcile_push_options(&other_process).await.unwrap();
    let after_replay = db::gist::Entity::find_by_id(&one.id)
        .one(&app.db)
        .await?
        .context("reconciled gist")?;
    assert_eq!(after_replay.title, before_replay.title);
    assert_eq!(after_replay.updated_at, before_replay.updated_at);
    assert!(app.git.recover_repository_push_options(&one.id)?.is_empty());
    server.abort();
    Ok(())
}
