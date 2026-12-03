use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::Serialize;

use super::{GitStore, RepoAccess, head_oid, oid_from_output, repository_command, run_git};

/// An immutable revision on the repository's default branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Revision {
    pub(crate) sha: String,
    pub(crate) message: String,
    pub(crate) author: String,
    pub(crate) date: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CommitDetail {
    pub(crate) sha: String,
    pub(crate) message: String,
    pub(crate) author: String,
    pub(crate) email: String,
    pub(crate) date: String,
    pub(crate) files_changed: u64,
    pub(crate) additions: u64,
    pub(crate) deletions: u64,
}

impl GitStore {
    /// Walks the default branch from newest to oldest with RFC 3339 author dates.
    pub(crate) fn history(&self, id: &str) -> Result<Vec<Revision>> {
        let _lock = self.lock_repo(id, RepoAccess::Read)?;
        let repository = self.repository(id)?;
        let Some(oid) = head_oid(&repository)? else {
            return Ok(Vec::new());
        };
        let history = read_history(&repository, &oid, &[])?;
        parse_history(&history, |revision, _| Ok(revision))
    }

    /// Reads a page of commits from a fixed, authorized full object ID.
    pub(crate) fn history_page(
        &self,
        id: &str,
        revision: &str,
        skip: u64,
        limit: u64,
    ) -> Result<Vec<CommitDetail>> {
        let oid = oid_from_output(revision.as_bytes().to_vec())?;
        let _lock = self.lock_repo(id, RepoAccess::Read)?;
        let repository = self.repository(id)?;
        let skip = format!("--skip={skip}");
        let limit = format!("--max-count={limit}");
        let history = read_history(&repository, &oid, &[&skip, &limit])?;
        parse_history(&history, |revision, email| {
            let stats = changes(&repository, &revision.sha)?;
            Ok(CommitDetail {
                sha: revision.sha,
                message: revision.message,
                author: revision.author,
                email: String::from_utf8_lossy(email).into_owned(),
                date: revision.date,
                files_changed: stats.files,
                additions: stats.additions,
                deletions: stats.deletions,
            })
        })
    }
}

fn read_history(repository: &Path, oid: &str, options: &[&str]) -> Result<Vec<u8>> {
    let mut command = repository_command(
        repository,
        &[
            "log",
            "-z",
            "--no-notes",
            "--no-show-signature",
            "--format=%H%x00%B%x00%an%x00%at%x00%ae",
        ],
    );
    command.args(options).args(["--end-of-options", oid, "--"]);
    run_git(command, &[])
}

fn parse_history<T>(
    output: &[u8],
    mut entry: impl FnMut(Revision, &[u8]) -> Result<T>,
) -> Result<Vec<T>> {
    if output.is_empty() {
        return Ok(Vec::new());
    }
    let fields: Vec<_> = output
        .strip_suffix(b"\0")
        .context("incomplete Git history")?
        .split(|&byte| byte == 0)
        .collect();
    let (records, remainder) = fields.as_chunks::<5>();
    ensure!(remainder.is_empty(), "invalid Git history record");
    records
        .iter()
        .map(|[sha, message, author, timestamp, email]| {
            let revision = Revision {
                sha: std::str::from_utf8(sha)?.to_owned(),
                message: String::from_utf8_lossy(message)
                    .trim_end_matches('\n')
                    .to_owned(),
                author: String::from_utf8_lossy(author).into_owned(),
                date: chrono::DateTime::from_timestamp(std::str::from_utf8(timestamp)?.parse()?, 0)
                    .context("Git author date is out of range")?
                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            };
            entry(revision, email)
        })
        .collect()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Changes {
    files: u64,
    additions: u64,
    deletions: u64,
}

fn changes(repository: &Path, sha: &str) -> Result<Changes> {
    let output = run_git(
        repository_command(
            repository,
            &[
                "diff-tree",
                "--root",
                "--no-commit-id",
                "--no-ext-diff",
                "--no-textconv",
                "--find-renames",
                "--numstat",
                "-r",
                "-z",
                sha,
                "--",
            ],
        ),
        &[],
    )?;
    let mut totals = Changes::default();
    if output.is_empty() {
        return Ok(totals);
    }
    let mut records = output
        .strip_suffix(b"\0")
        .context("incomplete Git diff statistics")?
        .split(|&byte| byte == 0);
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, |&byte| byte == b'\t');
        let additions = fields.next().context("missing Git additions")?;
        let deletions = fields.next().context("missing Git deletions")?;
        let path = fields.next().context("missing Git diff path")?;
        if path.is_empty() {
            // With -z, rename statistics are followed by two separate path records.
            ensure!(
                records.next().is_some() && records.next().is_some(),
                "incomplete Git rename"
            );
        }
        totals.files += 1;
        if additions != b"-" || deletions != b"-" {
            totals.additions += std::str::from_utf8(additions)?.parse::<u64>()?;
            totals.deletions += std::str::from_utf8(deletions)?.parse::<u64>()?;
        }
    }
    Ok(totals)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::git::CommitDetail;

    #[test]
    fn history_pages_are_pinned_and_count_binary_and_rename_records() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let store = GitStore::new(temporary.path().join("repos"));
        let initial = BTreeMap::from([
            ("old.txt".into(), "will move\n".into()),
            ("demo.txt".into(), "before\n".into()),
        ]);
        store.create("snippet", &initial, "Alice")?;
        let first = store.head("snippet")?;
        let edited = BTreeMap::from([
            ("new.txt".into(), "will move\n".into()),
            ("demo.txt".into(), "after\nextra\n".into()),
        ]);
        let second = store.commit_at("snippet", &first, &edited, "Bob", "Move and edit")?;

        let newest: Vec<CommitDetail> = store.history_page("snippet", &second, 0, 1)?;
        let [record] = newest.as_slice() else {
            anyhow::bail!("expected one commit")
        };
        assert_eq!(
            (&record.sha, record.author.as_str(), record.message.as_str()),
            (&second, "Bob", "Move and edit")
        );
        assert!(record.email.contains('@'));
        assert!(chrono::DateTime::parse_from_rfc3339(&record.date).is_ok());
        assert_eq!(
            (record.files_changed, record.additions, record.deletions),
            (2, 2, 1)
        );
        let older = store.history_page("snippet", &first, 0, 10)?;
        assert_eq!(older, store.history_page("snippet", &second, 1, 10)?);
        assert_eq!(
            (
                older[0].files_changed,
                older[0].additions,
                older[0].deletions
            ),
            (2, 2, 0)
        );
        assert!(store.history_page("snippet", &second, 2, 10)?.is_empty());
        assert!(store.history_page("snippet", &second, 0, 0)?.is_empty());
        assert!(store.history_page("snippet", "HEAD", 0, 1).is_err());
        assert_eq!(
            store.published_revision("snippet", &second, &first[..4])?,
            Some(first.clone())
        );
        assert_eq!(store.published_revision("snippet", &first, &second)?, None);
        assert_eq!(store.published_revision("snippet", &second, "HEAD")?, None);

        let repository = store.repository("snippet")?;
        let blob = oid_from_output(run_git(
            repository_command(&repository, &["hash-object", "-w", "--stdin"]),
            b"a\0\xff",
        )?)?;
        let tree = oid_from_output(run_git(
            repository_command(&repository, &["mktree"]),
            format!("100644 blob {blob}\tasset.bin\n").as_bytes(),
        )?)?;
        let binary = oid_from_output(run_git(
            repository_command(
                &repository,
                &[
                    "-c",
                    "user.name=Alice",
                    "-c",
                    "user.email=alice@example.test",
                    "commit-tree",
                    &tree,
                    "-m",
                    "Binary root",
                ],
            ),
            &[],
        )?)?;
        let counts = store.history_page("snippet", &binary, 0, 1)?;
        assert_eq!(
            (
                counts[0].files_changed,
                counts[0].additions,
                counts[0].deletions
            ),
            (1, 0, 0)
        );
        assert_eq!(store.published_revision("snippet", &second, &binary)?, None);
        Ok(())
    }
}
