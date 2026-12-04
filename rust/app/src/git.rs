//! Bare Git storage for snippets. All caller-provided file names stay in Git trees.

#[path = "git/dumb.rs"]
mod dumb;
#[path = "git/history.rs"]
mod history;
#[path = "git/init_ticket.rs"]
mod init_ticket;
#[path = "git/push.rs"]
mod push;
#[path = "git/revision_diff.rs"]
mod revision_diff;
#[path = "git/transport.rs"]
mod transport;

pub(crate) use self::dumb::{DumbPayload, DumbResource};
pub(crate) use self::history::{CommitDetail, Revision};
pub(crate) use self::transport::{
    GitHttpOperation, GitHttpRequest, GitService, GitSshIo, parse_ssh_command,
};

pub(crate) use self::push::{PushContext, ReceivedPush, git_name};
pub(crate) use self::revision_diff::RevisionDiff;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;

use anyhow::{Context, Result, bail, ensure};
const DEFAULT_BRANCH: &str = "main";
const NULL_OID: &str = "0000000000000000000000000000000000000000";
const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// Storage outcomes that the application can map to status codes and retries.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GitStoreError {
    RepositoryNotFound,
    RepositoryExists,
    EmptyRepository,
    UnsupportedContent {
        path: String,
    },
    Conflict {
        expected: String,
        actual: Option<String>,
    },
}

impl fmt::Display for GitStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RepositoryNotFound => formatter.write_str("repository not found"),
            Self::RepositoryExists => formatter.write_str("repository already exists"),
            Self::EmptyRepository => formatter.write_str("repository has no HEAD commit"),
            Self::UnsupportedContent { path } => write!(formatter, "file {path:?} is binary"),
            Self::Conflict { expected, actual } => write!(
                formatter,
                "repository HEAD changed from {expected} to {}",
                actual.as_deref().unwrap_or("unborn HEAD")
            ),
        }
    }
}

impl std::error::Error for GitStoreError {}

/// Synchronous storage and transport for app-owned bare repositories.
#[derive(Debug, Clone)]
pub(crate) struct GitStore {
    root: PathBuf,
}

impl GitStore {
    /// The app passes its `data_dir.join("repos")` here.
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Publishes a repository with its initial snapshot once the commit is complete.
    pub(crate) fn create(
        &self,
        id: &str,
        files: &BTreeMap<String, String>,
        author: &str,
    ) -> Result<()> {
        self.create_repository(id, |repository| {
            init_bare(repository)?;
            self.write_commit(repository, None, files, author, "Initial commit")?;
            Ok(())
        })
    }

    /// Publishes an empty bare repository for the first native push.
    pub(crate) fn init_empty(&self, id: &str) -> Result<()> {
        self.create_repository(id, init_bare)
    }

    /// Returns the current default-branch commit, or `GitStoreError::EmptyRepository`.
    pub(crate) fn head(&self, id: &str) -> Result<String> {
        self.head_optional(id)?
            .ok_or_else(|| GitStoreError::EmptyRepository.into())
    }

    /// Distinguishes an unborn HEAD from a missing repository.
    pub(crate) fn head_optional(&self, id: &str) -> Result<Option<String>> {
        let _lock = self.lock_repo(id, RepoAccess::Read)?;
        head_oid(&self.repository(id)?)
    }

    /// Selects a default branch for an unborn HEAD after an external receive-pack.
    pub(crate) fn ensure_head(&self, id: &str) -> Result<Option<String>> {
        let _lock = self.lock_repo(id, RepoAccess::Write)?;
        ensure_head_at(&self.repository(id)?)
    }

    /// Replaces the entire default-branch tree using the HEAD observed under the write lock.
    #[cfg(test)]
    pub(crate) fn commit(
        &self,
        id: &str,
        files: &BTreeMap<String, String>,
        author: &str,
        message: &str,
    ) -> Result<()> {
        let _lock = self.lock_repo(id, RepoAccess::Write)?;
        let repository = self.repository(id)?;
        let parent = head_oid(&repository)?;
        self.write_commit(&repository, parent.as_deref(), files, author, message)?;
        Ok(())
    }

    /// Replaces the tree only if HEAD still matches the caller's full commit ID.
    pub(crate) fn commit_at(
        &self,
        id: &str,
        parent: &str,
        files: &BTreeMap<String, String>,
        author: &str,
        message: &str,
    ) -> Result<String> {
        ensure!(
            parent.len() == 40 && parent.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "expected a full SHA-1 commit ID"
        );
        let parent = parent.to_ascii_lowercase();
        let _lock = self.lock_repo(id, RepoAccess::Write)?;
        let repository = self.repository(id)?;
        let actual = head_oid(&repository)?;
        if actual.as_deref() != Some(&parent) {
            return Err(GitStoreError::Conflict {
                expected: parent,
                actual,
            }
            .into());
        }
        self.write_commit(&repository, Some(&parent), files, author, message)
    }

    /// Reads all text files from the requested revision, including nested files.
    /// Binary blobs are available through `read` and `archive`.
    pub(crate) fn files(
        &self,
        id: &str,
        revision: Option<&str>,
    ) -> Result<BTreeMap<String, String>> {
        let (files, binary) = self.view_files(id, revision)?;
        if let Some(path) = binary.into_iter().next() {
            return Err(GitStoreError::UnsupportedContent { path }.into());
        }
        Ok(files)
    }

    /// Returns text and the names of binary blobs for a read-only view of the tree.
    pub(crate) fn view_files(
        &self,
        id: &str,
        revision: Option<&str>,
    ) -> Result<(BTreeMap<String, String>, Vec<String>)> {
        self.view_tree(id, revision, None)
    }

    /// Reads complete text blobs within the search projection's per-file and tree byte budgets.
    pub(crate) fn search_files(
        &self,
        id: &str,
        revision: &str,
        max_file: usize,
        max_tree: usize,
    ) -> Result<BTreeMap<String, String>> {
        Ok(self
            .view_tree(id, Some(revision), Some((max_file, max_tree)))?
            .0)
    }

    fn view_tree(
        &self,
        id: &str,
        revision: Option<&str>,
        budget: Option<(usize, usize)>,
    ) -> Result<(BTreeMap<String, String>, Vec<String>)> {
        let _lock = self.lock_repo(id, RepoAccess::Read)?;
        let repository = self.repository(id)?;
        let Some(oid) = revision_oid(&repository, revision)? else {
            return Ok((BTreeMap::new(), Vec::new()));
        };
        let mut entries = tree_entries(&repository, &oid, budget.is_some())?;
        if let Some((max_file, mut remaining)) = budget {
            entries.retain(|entry| {
                let Some(size) = entry
                    .size
                    .filter(|&size| size <= max_file && size <= remaining)
                else {
                    return false;
                };
                remaining -= size;
                true
            });
        }
        if entries.is_empty() {
            return Ok((BTreeMap::new(), Vec::new()));
        }
        let mut request = Vec::new();
        for entry in &entries {
            writeln!(request, "{}", entry.oid)?;
        }
        let bytes = run_git(
            repository_command(&repository, &["cat-file", "--batch"]),
            &request,
        )?;
        let mut output = bytes.as_slice();
        let mut files = BTreeMap::new();
        let mut binary = Vec::new();
        for entry in entries {
            let newline = output
                .iter()
                .position(|&byte| byte == b'\n')
                .context("missing blob header")?;
            let header = std::str::from_utf8(&output[..newline]).context("invalid blob header")?;
            let prefix = format!("{} blob ", entry.oid);
            let size: usize = header
                .strip_prefix(&prefix)
                .context("unexpected blob header")?
                .parse()?;
            output = &output[newline + 1..];
            ensure!(
                output.get(size) == Some(&b'\n'),
                "truncated Git blob output"
            );
            if let Some(text) = text_blob(&output[..size]) {
                files.insert(entry.path, text.to_owned());
            } else {
                binary.push(entry.path);
            }
            output = &output[size + 1..];
        }
        ensure!(output.is_empty(), "unexpected extra Git blob output");
        binary.sort_unstable();
        Ok((files, binary))
    }

    /// Reads the exact bytes of a blob without following links or applying filters.
    pub(crate) fn read(&self, id: &str, revision: Option<&str>, filename: &str) -> Result<Vec<u8>> {
        validate_file(filename)?;
        let _lock = self.lock_repo(id, RepoAccess::Read)?;
        let repository = self.repository(id)?;
        let oid = revision_oid(&repository, revision)?.ok_or(GitStoreError::EmptyRepository)?;
        let blob = format!("{oid}:{filename}");
        run_git(
            repository_command(&repository, &["cat-file", "blob", &blob]),
            &[],
        )
    }

    /// Builds a ZIP archive rooted at the selected revision's tree.
    pub(crate) fn archive(&self, id: &str, revision: Option<&str>) -> Result<Vec<u8>> {
        let _lock = self.lock_repo(id, RepoAccess::Read)?;
        let repository = self.repository(id)?;
        let oid = revision_oid(&repository, revision)?.ok_or(GitStoreError::EmptyRepository)?;
        run_git(
            repository_command(&repository, &["archive", "--format=zip", &oid]),
            &[],
        )
    }

    /// Detaches a repository from its ID before deleting its Git data.
    pub(crate) fn remove(&self, id: &str) -> Result<()> {
        let _lock = self.lock_repo(id, RepoAccess::Write)?;
        let repository = match self.repository(id) {
            Ok(repository) => repository,
            Err(error)
                if error.downcast_ref::<GitStoreError>()
                    == Some(&GitStoreError::RepositoryNotFound) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let staging = self.staging()?;
        fs::rename(repository, staging.path().join("repo")).context("detach repository")?;
        staging.close().context("delete repository data")
    }

    /// Copies branches, tags and object data to an independently writable bare repository.
    pub(crate) fn fork(&self, source: &str, dest: &str) -> Result<()> {
        self.fork_repository(source, dest, |source, repository| {
            let source = source.canonicalize().context("resolve fork source")?;
            let mut command = git_command();
            command
                .args(["clone", "--bare", "--no-local", "--template=", "--"])
                .arg(source)
                .arg(repository);
            run_git(command, &[])?;
            configure_repository(repository)
        })
    }

    /// Forks a published tree without copying its parent commits or other refs.
    pub(crate) fn fork_snapshot(
        &self,
        source: &str,
        dest: &str,
        revision: &str,
        author: &str,
    ) -> Result<()> {
        self.fork_repository(source, dest, |source, repository| {
            let oid = oid_from_output(revision.as_bytes().to_vec())?;
            let tree = oid_from_output(run_git(
                repository_command(
                    source,
                    &["rev-parse", "--verify", &format!("{oid}^{{tree}}")],
                ),
                &[],
            )?)?;
            init_bare(repository)?;
            // Ask the local source only for the tree, including modes and binary blobs.
            let mut fetch = repository_command(
                repository,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--upload-pack=git -c uploadpack.allowAnySHA1InWant=true upload-pack",
                    "--",
                ],
            );
            fetch.arg(source.canonicalize()?).arg(&tree);
            run_git(fetch, &[])?;
            Self::commit_tree(repository, None, &tree, author, "Fork snippet")?;
            Ok(())
        })
    }

    fn fork_repository(
        &self,
        source: &str,
        dest: &str,
        build: impl FnOnce(&Path, &Path) -> Result<()>,
    ) -> Result<()> {
        let source_slot = lock_slot(source)?;
        let dest_slot = lock_slot(dest)?;
        if source == dest {
            return Err(GitStoreError::RepositoryExists.into());
        }
        let _first = self.lock_slot(source_slot.min(dest_slot), RepoAccess::Write)?;
        let _second = (source_slot != dest_slot)
            .then(|| self.lock_slot(source_slot.max(dest_slot), RepoAccess::Write))
            .transpose()?;
        let source = self.repository(source)?;
        self.publish(dest, |repository| build(&source, repository))
    }

    fn create_repository(&self, id: &str, build: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        let _lock = self.lock_repo(id, RepoAccess::Write)?;
        self.publish(id, build)
    }

    fn publish(&self, id: &str, build: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        let target = self.root.join(id);
        match target.symlink_metadata() {
            Ok(_) => return Err(GitStoreError::RepositoryExists.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("check destination repository"),
        }
        let staging = self.staging()?;
        let repository = staging.path().join("repo");
        build(&repository)?;
        fs::rename(repository, target).context("publish bare repository")
    }

    fn staging(&self) -> Result<tempfile::TempDir> {
        let path = self.root.join(".staging");
        fs::create_dir_all(&path).context("create Git staging directory")?;
        tempfile::tempdir_in(path).context("create Git working directory")
    }

    fn repository(&self, id: &str) -> Result<PathBuf> {
        validate_id(id)?;
        let repository = self.root.join(id);
        match repository.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() && repository.join("HEAD").is_file() => {
                Ok(repository)
            }
            Ok(_) => Err(GitStoreError::RepositoryNotFound.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Err(GitStoreError::RepositoryNotFound.into())
            }
            Err(error) => Err(error).context("inspect bare repository"),
        }
    }

    fn write_commit(
        &self,
        repository: &Path,
        parent: Option<&str>,
        files: &BTreeMap<String, String>,
        author: &str,
        message: &str,
    ) -> Result<String> {
        validate_snapshot(files)?;
        let entries = match parent {
            Some(parent) => tree_entries(repository, parent, false)?,
            None => Vec::new(),
        };
        let modes: BTreeMap<_, _> = entries
            .into_iter()
            .map(|entry| (entry.path, entry.mode))
            .collect();
        let staging = self.staging()?;
        let index = fs::canonicalize(staging.path())?.join("index");
        let mut index_entries = Vec::new();
        for (path, content) in files {
            let command = repository_command(repository, &["hash-object", "-w", "--stdin"]);
            let oid = oid_from_output(run_git(command, content.as_bytes())?)?;
            let mode = modes.get(path).map_or("100644", String::as_str);
            write!(index_entries, "{mode} {oid}\t{path}\0")?;
        }
        let mut populate = repository_command(repository, &["update-index", "-z", "--index-info"]);
        populate.env("GIT_INDEX_FILE", &index);
        run_git(populate, &index_entries)?;
        let mut write_tree = repository_command(repository, &["write-tree"]);
        write_tree.env("GIT_INDEX_FILE", &index);
        let tree = oid_from_output(run_git(write_tree, &[])?)?;
        Self::commit_tree(repository, parent, &tree, author, message)
    }

    fn commit_tree(
        repository: &Path,
        parent: Option<&str>,
        tree: &str,
        author: &str,
        message: &str,
    ) -> Result<String> {
        let (author_name, author_email) = identity(author)?;
        ensure!(!message.contains('\0'), "commit message contains NUL");
        let mut commit = repository_command(repository, &["commit-tree", tree, "-F", "-"]);
        if let Some(parent) = parent {
            commit.args(["-p", parent]);
        }
        commit
            .env("GIT_AUTHOR_NAME", author_name)
            .env("GIT_AUTHOR_EMAIL", author_email)
            .env("GIT_COMMITTER_NAME", author_name)
            .env("GIT_COMMITTER_EMAIL", author_email);
        let oid = oid_from_output(run_git(commit, message.as_bytes())?)?;
        let expected = parent.unwrap_or(NULL_OID);
        match run_git(
            repository_command(repository, &["update-ref", "HEAD", &oid, expected]),
            &[],
        ) {
            Ok(_) => Ok(oid),
            Err(error) => {
                let actual = head_oid(repository)?;
                if actual.as_deref() != parent {
                    return Err(GitStoreError::Conflict {
                        expected: expected.to_owned(),
                        actual,
                    }
                    .into());
                }
                Err(error)
            }
        }
    }

    fn lock_repo(&self, id: &str, access: RepoAccess) -> Result<File> {
        self.lock_slot(lock_slot(id)?, access)
    }

    fn lock_slot(&self, slot: u8, access: RepoAccess) -> Result<File> {
        // Lock a stable file outside the repo so remove/recreate cannot split the lock.
        let directory = self.root.join(".locks");
        fs::create_dir_all(&directory).context("create Git lock directory")?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(directory.join(format!("{slot:02x}")))
            .context("open repository lock")?;
        match access {
            RepoAccess::Read => file.lock_shared(),
            RepoAccess::Write => file.lock(),
        }
        .context("lock repository")?;
        Ok(file)
    }
}

#[derive(Clone, Copy)]
enum RepoAccess {
    Read,
    Write,
}

fn lock_slot(id: &str) -> Result<u8> {
    validate_id(id)?;
    Ok(id.bytes().fold(37u8, |hash, byte| {
        hash.wrapping_mul(167) ^ byte.to_ascii_lowercase()
    }))
}

fn validate_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 128
            && !id.starts_with('.')
            && !id.ends_with('.')
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
        "invalid repository ID"
    );
    Ok(())
}

fn validate_file(path: &str) -> Result<()> {
    ensure!(
        !path.contains(['\\', '\0'])
            && path.split('/').all(|part| !part.is_empty()
                && part != "."
                && part != ".."
                && !part.eq_ignore_ascii_case(".git")),
        "invalid Git file path {path:?}"
    );
    Ok(())
}

fn validate_snapshot(files: &BTreeMap<String, String>) -> Result<()> {
    for (path, content) in files {
        validate_file(path)?;
        if content.contains('\0') {
            return Err(GitStoreError::UnsupportedContent { path: path.clone() }.into());
        }
        for (index, _) in path.match_indices('/') {
            ensure!(
                !files.contains_key(&path[..index]),
                "file path {path:?} collides with a directory"
            );
        }
    }
    Ok(())
}

fn text_blob(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
}

fn identity(author: &str) -> Result<(&str, &str)> {
    let author = author.trim();
    ensure!(!author.contains(['\0', '\n', '\r']), "invalid Git identity");
    let (name, email) = author
        .strip_suffix('>')
        .and_then(|value| value.rsplit_once('<'))
        .map_or((author, "noreply@nibble.local"), |(name, email)| {
            (name.trim(), email.trim())
        });
    ensure!(
        !name.is_empty()
            && !name.contains(['<', '>'])
            && !email.is_empty()
            && !email.contains(['<', '>'])
            && !email.chars().any(char::is_whitespace),
        "invalid Git identity"
    );
    Ok((name, email))
}

fn init_bare(repository: &Path) -> Result<()> {
    let mut command = git_command();
    command
        .args([
            "init",
            "--bare",
            "--template=",
            "--initial-branch",
            DEFAULT_BRANCH,
            "--",
        ])
        .arg(repository);
    run_git(command, &[])?;
    configure_repository(repository)
}

fn configure_repository(repository: &Path) -> Result<()> {
    // A forced push must not erase revisions that are exposed as permanent links.
    run_git(
        repository_command(
            repository,
            &["config", "receive.denyNonFastForwards", "true"],
        ),
        &[],
    )?;
    run_git(
        repository_command(
            repository,
            &["config", "receive.denyDeleteCurrent", "refuse"],
        ),
        &[],
    )?;
    Ok(())
}

fn head_oid(repository: &Path) -> Result<Option<String>> {
    let mut command = repository_command(
        repository,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            "HEAD^{commit}",
        ],
    );
    let output = command.output().context("resolve HEAD")?;
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    Ok(Some(oid_from_output(checked_output(&command, output)?)?))
}

fn ensure_head_at(repository: &Path) -> Result<Option<String>> {
    if let Some(oid) = head_oid(repository)? {
        return Ok(Some(oid));
    }
    let refs = git_text(
        repository,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "--sort=refname",
            "refs/heads/",
        ],
    )?;
    let preferred = format!("refs/heads/{DEFAULT_BRANCH}");
    let branch = refs
        .lines()
        .find(|reference| *reference == preferred)
        .or_else(|| {
            refs.lines()
                .find(|reference| *reference == "refs/heads/master")
        })
        .or_else(|| refs.lines().next());
    if let Some(branch) = branch {
        run_git(
            repository_command(repository, &["symbolic-ref", "HEAD", branch]),
            &[],
        )?;
        return head_oid(repository);
    }
    Ok(None)
}

fn revision_oid(repository: &Path, revision: Option<&str>) -> Result<Option<String>> {
    let Some(revision) = revision else {
        return head_oid(repository);
    };
    ensure!(!revision.is_empty(), "invalid empty revision");
    let revision = format!("{revision}^{{commit}}");
    let command = repository_command(
        repository,
        &["rev-parse", "--verify", "--end-of-options", &revision],
    );
    Ok(Some(oid_from_output(run_git(command, &[])?)?))
}

struct TreeEntry {
    mode: String,
    oid: String,
    path: String,
    size: Option<usize>,
}

fn tree_entries(repository: &Path, revision: &str, sizes: bool) -> Result<Vec<TreeEntry>> {
    let options = if sizes { "-rlz" } else { "-rz" };
    let output = run_git(
        repository_command(repository, &["ls-tree", options, "--full-tree", revision]),
        &[],
    )?;
    let mut entries = Vec::new();
    for line in output
        .split(|&byte| byte == 0)
        .filter(|line| !line.is_empty())
    {
        let tab = line
            .iter()
            .position(|&byte| byte == b'\t')
            .context("invalid Git tree entry")?;
        let header = std::str::from_utf8(&line[..tab])?;
        let mut fields = header.split_ascii_whitespace();
        let mode = fields.next().context("missing Git tree mode")?;
        let kind = fields.next().context("missing Git object type")?;
        if kind != "blob" {
            continue;
        }
        let oid = fields.next().context("missing Git blob ID")?;
        let size = fields.next().map(str::parse).transpose()?;
        let path =
            std::str::from_utf8(&line[tab + 1..]).context("Git tree has a non-UTF-8 path")?;
        entries.push(TreeEntry {
            mode: mode.to_owned(),
            oid: oid.to_owned(),
            path: path.to_owned(),
            size,
        });
    }
    Ok(entries)
}

fn git_text(repository: &Path, args: &[&str]) -> Result<String> {
    let output = run_git(repository_command(repository, args), &[])?;
    Ok(String::from_utf8(output)?.trim_end_matches('\n').to_owned())
}

fn oid_from_output(output: Vec<u8>) -> Result<String> {
    let text = String::from_utf8(output)?;
    let oid = text.trim_end_matches('\n');
    ensure!(
        oid.len() == 40 && oid.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Git SHA-1 object ID"
    );
    Ok(oid.to_owned())
}

fn git_command() -> Command {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
        .env("GIT_CONFIG_SYSTEM", NULL_DEVICE)
        .env("GIT_TERMINAL_PROMPT", "0")
        .arg("--no-replace-objects")
        .arg("-c")
        .arg(format!("core.hooksPath={NULL_DEVICE}"))
        .arg("-c")
        .arg("gc.auto=0")
        .stdin(Stdio::null());
    command
}

fn repository_command(repository: &Path, args: &[&str]) -> Command {
    let mut command = git_command();
    command.arg("--git-dir").arg(repository).args(args);
    command
}

fn operation_name(command: &Command) -> String {
    let mut args = command.get_args();
    while let Some(arg) = args.next() {
        if arg == OsStr::new("-c") || arg == OsStr::new("--git-dir") {
            args.next();
        } else if !arg.to_string_lossy().starts_with('-') {
            return arg.to_string_lossy().into_owned();
        }
    }
    "Git".into()
}

fn checked_output(command: &Command, output: Output) -> Result<Vec<u8>> {
    if output.status.success() {
        return Ok(output.stdout);
    }
    bail!(
        "git {} exited with {}: {}",
        operation_name(command),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
}

fn run_git(mut command: Command, input: &[u8]) -> Result<Vec<u8>> {
    if input.is_empty() {
        let output = command
            .output()
            .with_context(|| format!("run git {}", operation_name(&command)))?;
        return checked_output(&command, output);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("start git {}", operation_name(&command)))?;
    let mut stdin = child.stdin.take().context("Git stdin unavailable")?;
    let (output, written) = thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input));
        (child.wait_with_output(), writer.join())
    });
    let output = checked_output(&command, output.context("wait for Git process")?)?;
    match written.map_err(|_| anyhow::anyhow!("Git input writer panicked"))? {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
        result => result.context("send data to Git")?,
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use anyhow::Result;

    use super::GitStore;

    #[test]
    fn commits_to_an_initialized_empty_repository() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = GitStore::new(directory.path().to_owned());
        store.init_empty("empty")?;
        let files = BTreeMap::from([("README.md".into(), "hello".into())]);
        store.commit("empty", &files, "Alice", "First commit")?;
        assert_eq!(store.files("empty", None)?, files);
        assert_eq!(store.history("empty")?.len(), 1);
        Ok(())
    }
}
