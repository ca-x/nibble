use std::{io::Read as _, process::Stdio};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use super::{GitStore, RepoAccess, checked_output, oid_from_output, repository_command};

const MAX_PATCH_BYTES: usize = 80 * 1024;

#[derive(Debug, Serialize)]
pub(crate) struct RevisionDiff {
    pub(crate) sha: String,
    pub(crate) patch: String,
    pub(crate) truncated: bool,
}

impl GitStore {
    /// Resolves a hexadecimal commit ID in the history of a published snapshot.
    pub(crate) fn published_revision(
        &self,
        id: &str,
        published_head: &str,
        revision: &str,
    ) -> Result<Option<String>> {
        let _lock = self.lock_repo(id, RepoAccess::Read)?;
        resolve_published_revision(&self.repository(id)?, published_head, revision)
    }

    /// Returns a bounded patch for a commit in the snapshot published by the app.
    pub(crate) fn revision_diff(
        &self,
        id: &str,
        published_head: &str,
        revision: &str,
    ) -> Result<Option<RevisionDiff>> {
        ensure!(
            (7..=40).contains(&revision.len())
                && revision.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid revision"
        );
        let _lock = self.lock_repo(id, RepoAccess::Read)?;
        let repository = self.repository(id)?;
        let Some(sha) = resolve_published_revision(&repository, published_head, revision)? else {
            return Ok(None);
        };

        let mut child = repository_command(
            &repository,
            &[
                "diff-tree",
                "--root",
                "--no-commit-id",
                "-r",
                "--patch",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--find-renames",
                "-l200",
                &sha,
                "--",
            ],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("start Git revision diff")?;
        let stdout = child.stdout.take().context("Git diff stdout unavailable")?;
        let mut bytes = Vec::new();
        let read = stdout
            .take(MAX_PATCH_BYTES as u64 + 1)
            .read_to_end(&mut bytes);
        let truncated = bytes.len() > MAX_PATCH_BYTES;
        if truncated || read.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().context("wait for Git revision diff")?;
        read.context("read Git revision diff")?;
        if truncated {
            let last_line = bytes[..MAX_PATCH_BYTES]
                .iter()
                .rposition(|&byte| byte == b'\n');
            bytes.truncate(last_line.map_or(0, |index| index + 1));
        } else if !status.success() {
            bail!("git diff-tree exited with {status}");
        }
        Ok(Some(RevisionDiff {
            sha,
            patch: String::from_utf8_lossy(&bytes).into_owned(),
            truncated,
        }))
    }
}

fn resolve_published_revision(
    repository: &std::path::Path,
    published_head: &str,
    revision: &str,
) -> Result<Option<String>> {
    if !(4..=40).contains(&revision.len()) || !revision.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Ok(None);
    }
    ensure!(
        published_head.len() == 40 && published_head.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid published Git SHA"
    );
    let ref_expr = format!("{revision}^{{commit}}");
    let mut resolve = repository_command(
        repository,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &ref_expr,
        ],
    );
    let output = resolve.output().context("resolve Git revision")?;
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    let sha = oid_from_output(checked_output(&resolve, output)?)?;
    if !sha[..revision.len()].eq_ignore_ascii_case(revision) {
        return Ok(None);
    }
    let mut ancestor = repository_command(
        repository,
        &["merge-base", "--is-ancestor", "--", &sha, published_head],
    );
    let output = ancestor.output().context("check published Git history")?;
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    checked_output(&ancestor, output)?;
    Ok(Some(sha))
}
