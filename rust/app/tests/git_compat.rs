#[path = "../src/git.rs"]
mod git;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Barrier};
use std::thread;

use anyhow::{Context, Result, ensure};
use git::{
    GitHttpOperation, GitHttpRequest, GitService, GitSshIo, GitStore, GitStoreError, PushContext,
    ReceivedPush, Revision, RevisionDiff, git_name, parse_ssh_command,
};

fn snapshot(files: &[(&str, &str)]) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|(name, content)| ((*name).into(), (*content).into()))
        .collect()
}

fn checked(output: Output) -> Result<Vec<u8>> {
    ensure!(
        output.status.success(),
        "git exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

fn git(directory: &Path, args: &[&str]) -> Result<Vec<u8>> {
    checked(
        Command::new("git")
            .current_dir(directory)
            .args(args)
            .output()?,
    )
}

fn git_text(directory: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(git(directory, args)?)?.trim().to_owned())
}

fn local_commit(directory: &Path, message: &str) -> Result<()> {
    git(directory, &["add", "--all"])?;
    git(
        directory,
        &[
            "-c",
            "user.name=Native Git",
            "-c",
            "user.email=git@example.test",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-m",
            message,
        ],
    )?;
    Ok(())
}

#[test]
fn creates_edits_and_reads_immutable_snapshots() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = GitStore::new(directory.path().join("repos"));
    let before = snapshot(&[
        ("README.md", "before\r\n"),
        ("notes/测试\t name\n.txt", "x"),
        ("-option", ""),
    ]);
    store.create("first", &before, "Alice <alice@example.test>")?;
    let old = store.head("first")?;
    assert_eq!(store.files("first", None)?, before);
    assert_eq!(
        store.read("first", Some(&old), "notes/测试\t name\n.txt")?,
        b"x"
    );

    let after = snapshot(&[("README.md", "new\n"), ("sample.rs", "fn main() {}")]);
    let next = store.commit_at("first", &old, &after, "Bob", "Title\n\nParagraph")?;
    assert_ne!(old, next);
    assert_eq!(store.files("first", None)?, after);
    assert_eq!(store.files("first", Some(&old))?, before);
    assert!(
        store
            .read("first", None, "notes/测试\t name\n.txt")
            .is_err()
    );
    assert_eq!(store.read("first", None, "README.md")?, b"new\n");

    let history: Vec<Revision> = store.history("first")?;
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].sha, next);
    assert_eq!(history[0].author, "Bob");
    assert_eq!(history[0].message, "Title\n\nParagraph");
    assert_eq!(history[1].author, "Alice");
    assert_eq!(history[1].sha, old);
    serde_json::from_value::<String>(serde_json::to_value(&history[0])?["date"].clone())?;
    assert!(history[0].date.ends_with('Z'));
    let archive = store.archive("first", Some(&old))?;
    assert_eq!(&archive[..4], b"PK\x03\x04");
    assert!(
        archive
            .windows(b"README.md".len())
            .any(|name| name == b"README.md")
    );
    assert!(
        !archive
            .windows(b"sample.rs".len())
            .any(|name| name == b"sample.rs")
    );
    assert_eq!(
        git_text(
            &directory.path().join("repos/first"),
            &["symbolic-ref", "HEAD"]
        )?,
        "refs/heads/main"
    );
    Ok(())
}

#[test]
fn rejects_invalid_input_and_keeps_create_fork_and_remove_consistent() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = GitStore::new(directory.path().to_owned());
    let text = snapshot(&[("file", "one")]);
    for path in [
        "../outside",
        "/tmp/out",
        "no\\file",
        "foo/.Git/config",
        "foo//bar",
        "foo/./bar",
    ] {
        assert!(
            store
                .create("source", &snapshot(&[(path, "bad")]), "Alice")
                .is_err(),
            "path {path:?}"
        );
        assert!(!directory.path().join("source").exists());
    }
    assert!(
        store
            .create(
                "source",
                &snapshot(&[("dir", "file"), ("dir/file", "conflict")]),
                "Alice"
            )
            .is_err()
    );
    assert!(store.create("../other", &text, "Alice").is_err());
    assert!(store.remove(".staging").is_err());
    assert_eq!(
        store
            .create("source", &snapshot(&[("binary", "a\0b")]), "Alice")
            .unwrap_err()
            .downcast_ref(),
        Some(&GitStoreError::UnsupportedContent {
            path: "binary".into()
        }),
    );
    store.create("source", &text, "Alice")?;
    assert!(store.create("source", &text, "Alice").is_err());
    assert!(
        store
            .files("source", Some("--output=/tmp/invalid"))
            .is_err()
    );
    let old = store.head("source")?;
    store.fork("source", "fork")?;
    assert_eq!(store.head("fork")?, old);
    store.commit_at(
        "fork",
        &old,
        &snapshot(&[("file", "forked")]),
        "Bob",
        "Fork change",
    )?;
    assert_eq!(store.head("source")?, old);
    let fork_history = store.history("fork")?;
    assert_eq!(fork_history.len(), 2);
    assert_eq!(fork_history[1].sha, old);
    store.remove("source")?;
    store.remove("source")?;
    assert_eq!(store.read("fork", Some(&old), "file")?, b"one");
    assert_eq!(store.files("fork", None)?["file"], "forked");
    assert_eq!(
        store.head("source").unwrap_err().downcast_ref(),
        Some(&GitStoreError::RepositoryNotFound),
    );
    store.create("source", &BTreeMap::new(), "Alice")?;
    assert_eq!(store.history("source")?.len(), 1);
    assert!(store.files("source", None)?.is_empty());
    Ok(())
}

#[test]
fn one_expected_parent_wins_across_separate_store_handles() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = GitStore::new(directory.path().to_owned());
    store.create("concurrent", &snapshot(&[("file", "initial")]), "Alice")?;
    let old = store.head("concurrent")?;
    let barrier = Arc::new(Barrier::new(6));
    let mut threads = Vec::new();
    for candidate in 0..6 {
        let barrier = Arc::clone(&barrier);
        let root = directory.path().to_owned();
        let expected = old.clone();
        threads.push(thread::spawn(move || {
            let store = GitStore::new(root);
            barrier.wait();
            store.commit_at(
                "concurrent",
                &expected,
                &snapshot(&[("file", &candidate.to_string())]),
                "Alice",
                "Parallel update",
            )
        }));
    }
    let outcomes: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().expect("write thread panicked"))
        .collect();
    let winner = &store.head("concurrent")?;
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| outcome.as_ref().ok() == Some(winner))
            .count(),
        1
    );
    assert_eq!(outcomes.iter().filter(|outcome| {
        matches!(outcome.as_ref().err().and_then(|error| error.downcast_ref()), Some(GitStoreError::Conflict { expected, actual: Some(actual) }) if expected == &old && actual == winner)
    }).count(), 5);
    assert_eq!(store.history("concurrent")?.len(), 2);
    Ok(())
}

#[test]
fn observes_native_push_before_web_cas_and_preserves_binary_raw() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let repos = directory.path().join("repos");
    let work = directory.path().join("work");
    let store = GitStore::new(repos.clone());
    store.create("source", &snapshot(&[("file", "old")]), "Alice")?;
    let old = store.head("source")?;
    git(
        directory.path(),
        &[
            "clone",
            repos.join("source").to_str().context("test clone path")?,
            "work",
        ],
    )?;
    fs::write(work.join("raw.bin"), [0, 0xff, 0x80, b'A'])?;
    local_commit(&work, "changed through git")?;
    git(&work, &["push", "origin", "main"])?;
    let oid = git_text(&work, &["rev-parse", "HEAD"])?;
    let conflict = store
        .commit_at(
            "source",
            &old,
            &snapshot(&[("file", "stale web edit")]),
            "Editor",
            "Web edit",
        )
        .unwrap_err();
    assert_eq!(
        conflict.downcast_ref(),
        Some(&GitStoreError::Conflict {
            expected: old,
            actual: Some(oid.clone())
        })
    );
    assert_eq!(store.head("source")?, oid);
    assert_eq!(
        store.read("source", None, "raw.bin")?,
        [0, 0xff, 0x80, b'A']
    );
    assert_eq!(
        store.files("source", None).unwrap_err().downcast_ref(),
        Some(&GitStoreError::UnsupportedContent {
            path: "raw.bin".into()
        }),
    );
    let web = store.commit_at(
        "source",
        &oid,
        &snapshot(&[("file", "web edit")]),
        "Editor",
        "Web wins",
    )?;
    fs::write(work.join("file"), "stale native edit")?;
    local_commit(&work, "stale native push")?;
    let force = Command::new("git")
        .current_dir(&work)
        .args(["push", "--force", "origin", "main"])
        .output()?;
    assert!(!force.status.success());
    assert!(String::from_utf8_lossy(&force.stderr).contains("denying non-fast-forward"));
    assert_eq!(store.head("source")?, web);
    Ok(())
}

#[test]
fn mixed_git_tree_can_be_viewed_and_binary_blobs_stay_byte_exact() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let repos = directory.path().join("repos");
    let work = directory.path().join("work");
    let store = GitStore::new(repos.clone());
    let text = snapshot(&[("README.md", "你好\r\n")]);
    store.create("mixed", &text, "Alice")?;
    let previous = store.head("mixed")?;
    git(
        directory.path(),
        &[
            "clone",
            repos.join("mixed").to_str().context("test clone path")?,
            "work",
        ],
    )?;
    fs::create_dir(work.join("nested"))?;
    let invalid_utf8 = [0xff, 0x80];
    let embedded_nul = b"A\0Z";
    fs::write(work.join("nested/invalid.bin"), invalid_utf8)?;
    fs::write(work.join("nul.txt"), embedded_nul)?;
    local_commit(&work, "Add two binary files")?;
    git(&work, &["push", "origin", "main"])?;
    let current = store.head("mixed")?;

    let expected = (
        text.clone(),
        vec!["nested/invalid.bin".into(), "nul.txt".into()],
    );
    assert_eq!(store.view_files("mixed", Some(&current))?, expected);
    assert_eq!(store.view_files("mixed", None)?, expected);
    assert_eq!(store.search_files("mixed", &current, 8, 8)?, text);
    assert!(store.search_files("mixed", &current, 7, 32)?.is_empty());
    assert!(store.search_files("mixed", &current, 32, 7)?.is_empty());
    assert_eq!(
        store.view_files("mixed", Some(&previous))?,
        (text, Vec::new())
    );
    assert_eq!(
        store.files("mixed", None).unwrap_err().downcast_ref(),
        Some(&GitStoreError::UnsupportedContent {
            path: "nested/invalid.bin".into()
        }),
    );
    assert_eq!(
        store.read("mixed", Some(&current), "nested/invalid.bin")?,
        invalid_utf8
    );
    assert_eq!(
        store.read("mixed", Some(&current), "nul.txt")?,
        embedded_nul
    );
    store.fork_snapshot("mixed", "current-only", &current, "Bob")?;
    assert_eq!(store.view_files("current-only", None)?, expected);
    assert_eq!(
        store.read("current-only", None, "nested/invalid.bin")?,
        invalid_utf8
    );
    assert_eq!(store.read("current-only", None, "nul.txt")?, embedded_nul);
    assert_eq!(store.history("current-only")?.len(), 1);
    assert!(
        store
            .read("current-only", Some(&previous), "README.md")
            .is_err()
    );
    let archive = store.archive("mixed", Some(&current))?;
    for path in [b"nested/invalid.bin".as_slice(), b"nul.txt"] {
        assert!(archive.windows(path.len()).any(|name| name == path));
    }
    let diff: RevisionDiff = store
        .revision_diff("mixed", &current, &current)?
        .context("new binary files in the Git history")?;
    assert_eq!(diff.sha, current);
    assert!(
        diff.patch
            .contains("Binary files /dev/null and b/nul.txt differ")
    );
    assert!(!diff.patch.contains('\0'));
    assert!(!diff.truncated);
    Ok(())
}

#[test]
fn revision_diff_bounds_large_output_at_a_line_boundary() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = GitStore::new(directory.path().to_owned());
    let source = "A long but ordinary line of text.\n".repeat(4_000);
    store.create("long", &snapshot(&[("long.txt", &source)]), "Alice")?;
    let sha = store.head("long")?;
    let diff = store.revision_diff("long", &sha, &sha)?.context("patch")?;
    assert!(diff.truncated);
    assert!(diff.patch.ends_with("+A long but ordinary line of text.\n"));
    assert!(diff.patch.len() <= 80 * 1024);
    Ok(())
}

fn packet(payload: &[u8], output: &mut Vec<u8>) -> Result<()> {
    write!(output, "{:04x}", payload.len() + 4)?;
    output.extend_from_slice(payload);
    Ok(())
}

fn send_pack(directory: &Path, branch: &str) -> Result<(String, Vec<u8>)> {
    send_pack_with_options(directory, branch, &[])
}

fn send_pack_with_options(
    directory: &Path,
    branch: &str,
    options: &[&str],
) -> Result<(String, Vec<u8>)> {
    let oid = git_text(directory, &["rev-parse", "HEAD"])?;
    let mut pack = Command::new("git")
        .current_dir(directory)
        .args(["pack-objects", "--stdout", "--revs"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    writeln!(pack.stdin.take().context("pack stdin")?, "{oid}")?;
    let pack = checked(pack.wait_with_output()?)?;
    let mut request = Vec::new();
    let capabilities = if options.is_empty() {
        "report-status"
    } else {
        "report-status push-options"
    };
    packet(
        format!(
            "{} {oid} refs/heads/{branch}\0 {capabilities}\n",
            "0".repeat(40)
        )
        .as_bytes(),
        &mut request,
    )?;
    request.extend_from_slice(b"0000");
    if !options.is_empty() {
        for option in options {
            packet(option.as_bytes(), &mut request)?;
        }
        request.extend_from_slice(b"0000");
    }
    request.extend_from_slice(&pack);
    Ok((oid, request))
}

#[test]
fn accepted_push_options_survive_restart_and_require_a_git_receipt() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().join("repos");
    let store = GitStore::new(root.clone());
    store.init_empty("receipt")?;
    let client = directory.path().join("client");
    fs::create_dir(&client)?;
    initial_worktree(&client)?;
    let started_at = chrono::DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")?.to_utc();
    let (oid, body) = send_pack_with_options(
        &client,
        "master",
        &[
            "title=old",
            "unknown=a",
            "title=Test title",
            "description=x = y",
            "url=New-Name",
            "visibility=private",
            "topics=rust dev-ops",
            "expire=1day",
        ],
    )?;
    let response = store.http(
        "receipt",
        GitHttpRequest {
            operation: GitHttpOperation::Rpc(GitService::ReceivePack),
            protocol: None,
            content_type: Some("application/x-git-receive-pack-request"),
            content_encoding: None,
            body: &body,
            push_context: Some(PushContext {
                owner_id: "owner".into(),
                version: "v1".into(),
                started_at,
            }),
        },
    )?;
    assert!(String::from_utf8_lossy(&response.body).contains("ok refs/heads/master"));
    assert_eq!(store.head("receipt")?, oid);
    let assert_receipt = |receipt: &ReceivedPush| {
        assert_eq!(receipt.id, "receipt");
        assert_eq!(receipt.context.version, "v1");
        assert_eq!(receipt.options.name, git_name("New-Name"));
        assert_eq!(receipt.options.title.as_deref(), Some("Test title"));
        assert_eq!(receipt.options.description.as_deref(), Some("x = y"));
        assert_eq!(receipt.options.visibility, Some("private"));
        assert_eq!(
            receipt.options.topics,
            Some(vec!["rust".into(), "dev-ops".into()])
        );
        assert_eq!(
            receipt.options.expires_at,
            Some(started_at + chrono::Duration::days(1))
        );
    };
    assert_receipt(&response.push.context("missing push receipt")?);
    let restarted = GitStore::new(root.clone());
    let receipts = restarted.recover_push_options()?;
    let [receipt] = receipts.as_slice() else {
        anyhow::bail!("expected exactly one recovery receipt");
    };
    assert_receipt(receipt);
    let journal = fs::read_dir(root.join(".push-options/receipt"))?
        .next()
        .context("journal directory")??
        .path();
    fs::rename(journal.join("accepted"), journal.join("test-saved-receipt"))?;
    assert!(restarted.recover_push_options()?.is_empty());
    assert!(
        journal.join("options").is_file(),
        "unproven intent should remain for investigation"
    );
    fs::rename(journal.join("test-saved-receipt"), journal.join("accepted"))?;
    receipts
        .into_iter()
        .next()
        .context("missing receipt")?
        .acknowledge(&restarted)?;
    assert!(restarted.recover_push_options()?.is_empty());

    let rejected = store.http(
        "receipt",
        GitHttpRequest {
            operation: GitHttpOperation::Rpc(GitService::ReceivePack),
            protocol: None,
            content_type: Some("application/x-git-receive-pack-request"),
            content_encoding: None,
            body: &body,
            push_context: Some(PushContext {
                owner_id: "owner".into(),
                version: "v2".into(),
                started_at,
            }),
        },
    )?;
    assert_eq!(rejected.status, 200);
    assert!(String::from_utf8_lossy(&rejected.body).contains("ng refs/heads/master"));
    assert!(rejected.push.is_none());
    assert!(restarted.recover_push_options()?.is_empty());
    Ok(())
}

fn initial_worktree(directory: &Path) -> Result<()> {
    git(directory, &["init", "--initial-branch=master", "."])?;
    fs::write(directory.join("file"), "pushed through pack\n")?;
    local_commit(directory, "First Git push")
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

#[test]
fn smart_http_advertises_protocols_and_accepts_a_native_git_pack() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = GitStore::new(directory.path().join("repos"));
    let http = |operation, protocol, content_type, content_encoding, body: &[u8]| {
        store.http(
            "test",
            GitHttpRequest {
                operation,
                protocol,
                content_type,
                content_encoding,
                body,
                push_context: None,
            },
        )
    };
    store.init_empty("test")?;
    assert_eq!(store.head_optional("test")?, None);
    assert_eq!(store.history("test")?, []);
    assert_eq!(store.ensure_head("test")?, None);
    assert_eq!(
        store.head("test").unwrap_err().downcast_ref(),
        Some(&GitStoreError::EmptyRepository)
    );
    assert!(GitHttpOperation::parse("GET", "info/refs", None).is_none());
    assert!(
        GitHttpOperation::parse(
            "GET",
            "info/refs",
            Some("service=git-upload-pack&service=git-receive-pack")
        )
        .is_none()
    );
    assert!(
        GitHttpOperation::parse("POST", "git-upload-pack", Some("service=git-receive-pack"))
            .is_none()
    );
    assert!(GitHttpOperation::parse("POST", "../git-receive-pack", None).is_none());
    let advertise_push =
        GitHttpOperation::parse("GET", "info/refs", Some("service=git-receive-pack"))
            .context("push advertisement route")?;
    assert_eq!(advertise_push.service(), GitService::ReceivePack);
    let response = http(advertise_push, None, None, None, &[])?;
    assert_eq!(response.status, 200);
    assert_eq!(
        header(&response.headers, "Content-Type"),
        Some("application/x-git-receive-pack-advertisement")
    );
    assert!(
        response
            .body
            .starts_with(b"001f# service=git-receive-pack\n0000")
    );

    let push =
        GitHttpOperation::parse("POST", "git-receive-pack", None).context("push RPC route")?;
    assert_eq!(http(push, None, Some("text/plain"), None, &[])?.status, 415);
    assert_eq!(
        http(
            push,
            None,
            Some("application/x-git-receive-pack-request"),
            Some("br"),
            &[]
        )?
        .status,
        415
    );
    let client = directory.path().join("client");
    fs::create_dir(&client)?;
    initial_worktree(&client)?;
    let (oid, body) = send_pack(&client, "master")?;
    let response = http(
        push,
        None,
        Some("application/x-git-receive-pack-request"),
        None,
        &body,
    )?;
    assert_eq!(response.status, 200);
    assert_eq!(
        header(&response.headers, "Content-Type"),
        Some("application/x-git-receive-pack-result")
    );
    let status = std::str::from_utf8(&response.body)?;
    assert!(
        status.contains("unpack ok\n") && status.contains("ok refs/heads/master\n"),
        "{status}"
    );
    assert_eq!(store.head("test")?, oid);
    assert_eq!(store.read("test", None, "file")?, b"pushed through pack\n");

    let advertise_pull =
        GitHttpOperation::parse("GET", "/info/refs", Some("service=git-upload-pack"))
            .context("pull advertisement route")?;
    let response = http(advertise_pull, Some("version=2"), None, None, &[])?;
    assert_eq!(response.status, 200);
    assert_eq!(
        header(&response.headers, "Content-Type"),
        Some("application/x-git-upload-pack-advertisement")
    );
    assert!(response.body.starts_with(b"000eversion 2\n"));
    let response = http(advertise_pull, None, None, None, &[])?;
    assert!(
        response
            .body
            .starts_with(b"001e# service=git-upload-pack\n0000")
    );
    assert!(String::from_utf8_lossy(&response.body).contains("symref=HEAD:refs/heads/master"));

    let mut request = Vec::new();
    packet(b"command=ls-refs\n", &mut request)?;
    request.extend_from_slice(b"0001");
    packet(b"symrefs\n", &mut request)?;
    packet(b"ref-prefix HEAD\n", &mut request)?;
    request.extend_from_slice(b"0000");
    let pull =
        GitHttpOperation::parse("POST", "git-upload-pack", None).context("pull RPC route")?;
    let response = http(
        pull,
        Some("version=2"),
        Some("application/x-git-upload-pack-request"),
        None,
        &request,
    )?;
    assert_eq!(response.status, 200);
    assert_eq!(
        header(&response.headers, "Content-Type"),
        Some("application/x-git-upload-pack-result")
    );
    assert!(
        std::str::from_utf8(&response.body)?
            .contains(&format!("{oid} HEAD symref-target:refs/heads/master"))
    );

    let mut fetch = Vec::new();
    packet(b"command=fetch\n", &mut fetch)?;
    fetch.extend_from_slice(b"0001");
    packet(format!("want {oid}\n").as_bytes(), &mut fetch)?;
    packet(b"done\n", &mut fetch)?;
    fetch.extend_from_slice(b"0000");
    let response = http(
        pull,
        Some("version=2"),
        Some("application/x-git-upload-pack-request"),
        None,
        &fetch,
    )?;
    assert_eq!(response.status, 200);
    assert!(
        response
            .body
            .windows(5)
            .any(|payload| payload == b"\x01PACK")
    );
    Ok(())
}

#[test]
fn ssh_only_accepts_a_restricted_target_and_transfers_pack_bytes() -> Result<()> {
    let upload = parse_ssh_command("git-upload-pack '/owner/gist.git'")
        .context("valid SSH upload command")?;
    assert_eq!(
        (upload.service, upload.owner, upload.repository),
        (GitService::UploadPack, "owner", "gist")
    );
    let receive =
        parse_ssh_command("git-receive-pack owner/gist").context("valid SSH receive command")?;
    assert_eq!(
        (receive.service, receive.owner, receive.repository),
        (GitService::ReceivePack, "owner", "gist")
    );
    for command in [
        "sh",
        "git-upload-archive 'owner/gist'",
        "git-upload-pack '../gist'",
        "git-upload-pack 'owner/../gist'",
        "git-upload-pack '//owner/gist'",
        "git-upload-pack 'owner/gist'; id",
        "git-upload-pack --strict owner/gist",
        "git-upload-pack 'owner/$(id)'",
        "git-upload-pack 'owner/gist\n'",
        "git-upload-pack 'owner/gist' 'owner/other'",
    ] {
        assert!(parse_ssh_command(command).is_none(), "accepted {command:?}");
    }
    let directory = tempfile::tempdir()?;
    let store = GitStore::new(directory.path().join("repos"));
    store.init_empty("test")?;
    let client = directory.path().join("client");
    fs::create_dir(&client)?;
    initial_worktree(&client)?;
    let (oid, body) = send_pack_with_options(&client, "feature", &["title=Sent over SSH"])?;
    let input = directory.path().join("git-input");
    let output = directory.path().join("git-output");
    fs::write(&input, body)?;
    let _forced_command_stdio = GitSshIo::inherit();
    let status = store.ssh(
        "test",
        GitService::ReceivePack,
        None,
        GitSshIo {
            stdin: fs::File::open(&input)?.into(),
            stdout: fs::File::create(&output)?.into(),
            stderr: Stdio::inherit(),
        },
        Some(PushContext {
            owner_id: "owner".into(),
            version: "metadata-v1".into(),
            started_at: chrono::Utc::now(),
        }),
    )?;
    assert!(status.status.success());
    let push = status.push.context("SSH push options receipt")?;
    assert_eq!(push.options.title.as_deref(), Some("Sent over SSH"));
    push.acknowledge(&store)?;
    assert!(String::from_utf8_lossy(&fs::read(&output)?).contains("ok refs/heads/feature\n"));
    assert_eq!(store.head_optional("test")?.as_deref(), Some(oid.as_str()));

    fs::write(&input, b"0000")?;
    let status = store.ssh(
        "test",
        GitService::UploadPack,
        None,
        GitSshIo {
            stdin: fs::File::open(&input)?.into(),
            stdout: fs::File::create(&output)?.into(),
            stderr: Stdio::inherit(),
        },
        None,
    )?;
    assert!(status.status.success());
    let advertisement = fs::read(&output)?;
    let advertisement = std::str::from_utf8(&advertisement)?;
    assert!(advertisement.contains(&format!("{oid} HEAD")));
    assert!(advertisement.contains("symref=HEAD:refs/heads/feature"));
    Ok(())
}
