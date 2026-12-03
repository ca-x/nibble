//! Journals push options across the boundary between Git ref updates and metadata.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Duration, Local, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{GitStore, RepoAccess, git_text, validate_id};

const UNBORN: &str = "0000000000000000000000000000000000000000";
const PRE_RECEIVE: &str = r#"#!/bin/sh
set -eu
count=${GIT_PUSH_OPTION_COUNT:-0}
case "$count" in 0) exit 0;; ''|*[!0-9]*) exit 1;; esac
if [ "$count" -gt 128 ]; then
    printf '%s\n' 'Too many Git push options.' >&2
    exit 1
fi
cd "$NIBBLE_GIT_PUSH_JOURNAL"
cat > requested
index=0
while [ "$index" -lt "$count" ]; do
    eval 'value=${GIT_PUSH_OPTION_'"$index"'}'
    printf '%s\000' "$value"
    index=$((index+1))
done > options.tmp
mv options.tmp options
"#;
const POST_RECEIVE: &str = r#"#!/bin/sh
set -eu
cd "$NIBBLE_GIT_PUSH_JOURNAL"
[ -f options ] || exit 0
cat > accepted.tmp
mv accepted.tmp accepted
"#;

/// Identifies the authorized metadata snapshot at the beginning of a push.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PushContext {
    pub(crate) owner_id: String,
    pub(crate) version: String,
    pub(crate) started_at: DateTime<Utc>,
}

/// Valid push options from an accepted ref update.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PushOptions {
    pub(crate) name: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) visibility: Option<&'static str>,
    pub(crate) topics: Option<Vec<String>>,
    pub(crate) expires_at: Option<DateTime<Utc>>,
}

impl PushOptions {
    fn parse(bytes: &[u8], at: DateTime<Utc>) -> Self {
        let values: BTreeMap<_, _> = bytes
            .split(|byte| *byte == 0)
            .filter_map(|part| std::str::from_utf8(part).ok()?.split_once('='))
            .collect();
        let nonempty = |key, max| {
            values
                .get(key)
                .filter(|value| {
                    !value.is_empty()
                        && value.chars().count() <= max
                        && !value.chars().any(char::is_control)
                })
                .map(|value| (*value).to_owned())
        };
        let topics = values.get("topics").and_then(|value| {
            let names: Vec<_> = value.split_whitespace().collect();
            (!names.is_empty()
                && names.len() <= 10
                && names.iter().all(|name| {
                    name.len() <= 50 && name.chars().all(|c| c.is_alphanumeric() || c == '-')
                }))
            .then(|| names.into_iter().map(str::to_owned).collect())
        });
        Self {
            name: values.get("url").and_then(|name| git_name(name)),
            title: nonempty("title", 250),
            description: nonempty("description", 1000),
            visibility: match values.get("visibility").copied() {
                Some("public") => Some("public"),
                Some("unlisted") => Some("unlisted"),
                Some("private") => Some("private"),
                _ => None,
            },
            topics,
            expires_at: values.get("expire").and_then(|value| expiration(value, at)),
        }
    }
}

/// Normalizes owner-scoped aliases consistently across database collations.
pub(crate) fn git_name(name: &str) -> Option<String> {
    (!name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
    .then(|| name.to_ascii_lowercase())
}

fn expiration(value: &str, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let hours = match value {
        "1hour" => 1,
        "12hours" => 12,
        "1day" => 24,
        "7days" => 168,
        "15days" => 360,
        other => {
            let timestamp = DateTime::parse_from_rfc3339(other)
                .ok()
                .map(|date| date.to_utc())
                .or_else(|| {
                    ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S"]
                        .iter()
                        .find_map(|format| {
                            NaiveDateTime::parse_from_str(other, format)
                                .ok()?
                                .and_local_timezone(Local)
                                .single()
                                .map(|date| date.to_utc())
                        })
                })?;
            return (timestamp > at).then_some(timestamp);
        }
    };
    at.checked_add_signed(Duration::hours(hours))
}

/// A Git-accepted push whose option metadata still needs to be published.
#[derive(Debug)]
pub(crate) struct ReceivedPush {
    directory: PathBuf,
    pub(crate) id: String,
    pub(crate) context: PushContext,
    pub(crate) options: PushOptions,
}

impl ReceivedPush {
    /// Drops the journal only after the application resolves its metadata write.
    pub(crate) fn acknowledge(self, store: &GitStore) -> Result<()> {
        let _lock = store.lock_repo(&self.id, RepoAccess::Write)?;
        remove_journal(&self.directory)
    }
}

#[derive(Debug)]
pub(super) struct PushJournal {
    directory: PathBuf,
}

impl PushJournal {
    pub(super) fn begin(store: &GitStore, id: &str, context: &PushContext) -> Result<Self> {
        let path = std::path::absolute(store.root.join(".push-options").join(id))?;
        fs::create_dir_all(&path).context("create push-options directory")?;
        let working = tempfile::Builder::new()
            .prefix("request-")
            .tempdir_in(path)?;
        for (name, script) in [("pre-receive", PRE_RECEIVE), ("post-receive", POST_RECEIVE)] {
            let hook = working.path().join(name);
            fs::write(&hook, script)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(hook, fs::Permissions::from_mode(0o700))?;
            }
        }
        fs::write(
            working.path().join("context.json"),
            serde_json::to_vec(context)?,
        )?;
        Ok(Self {
            directory: working.keep(),
        })
    }

    pub(super) fn configure(&self, command: &mut Command) {
        let mut config = std::ffi::OsString::from("core.hooksPath=");
        config.push(&self.directory);
        command
            .arg("-c")
            .arg(config)
            .env("NIBBLE_GIT_PUSH_JOURNAL", &self.directory);
    }

    pub(super) fn finish(self, store: &GitStore, id: &str) -> Result<Option<ReceivedPush>> {
        if !verified_receipt(&self.directory)? {
            if !store.requested_ref_matches(id, &self.directory)? {
                remove_journal(&self.directory)?;
            }
            return Ok(None);
        }
        load_push(self.directory, id)
    }
}

impl GitStore {
    /// Replays accepted receipts and retains unmatched intents for investigation.
    pub(crate) fn recover_push_options(&self) -> Result<Vec<ReceivedPush>> {
        let Some(repositories) = directory_entries(&self.root.join(".push-options"))? else {
            return Ok(Vec::new());
        };
        let mut pending = Vec::new();
        for entry in repositories {
            let id = entry.file_name();
            let Some(id) = id.to_str().filter(|id| validate_id(id).is_ok()) else {
                continue;
            };
            pending.extend(self.recover_repository_push_options(id)?);
        }
        pending.sort_by_key(|push| push.context.started_at);
        Ok(pending)
    }

    /// Reads receipts for one gist while the application already holds its writer lock.
    pub(crate) fn recover_repository_push_options(&self, id: &str) -> Result<Vec<ReceivedPush>> {
        let _lock = self.lock_repo(id, RepoAccess::Write)?;
        let mut pending = Vec::new();
        let Some(journals) = directory_entries(&self.root.join(".push-options").join(id))? else {
            return Ok(pending);
        };
        for journal in journals {
            let path = journal.path();
            if !path.is_dir() {
                continue;
            }
            if verified_receipt(&path)? {
                if let Some(push) = load_push(path, id)? {
                    pending.push(push);
                }
            } else if !path.join("options").is_file() {
                remove_journal(&path)?;
            }
        }
        pending.sort_by_key(|push| push.context.started_at);
        Ok(pending)
    }

    fn requested_ref_matches(&self, id: &str, path: &Path) -> Result<bool> {
        if !path.join("options").is_file() {
            return Ok(false);
        }
        let Ok(repo) = self.repository(id) else {
            return Ok(false);
        };
        let requested = fs::read_to_string(path.join("requested"))?;
        for line in requested.lines() {
            let fields: Vec<_> = line.split_whitespace().collect();
            let [old, new, name] = fields.as_slice() else {
                continue;
            };
            if old != new
                && *new != UNBORN
                && name.starts_with("refs/")
                && git_text(&repo, &["show-ref", "--verify", "--hash", name])
                    .as_deref()
                    .is_ok_and(|oid| oid == *new)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn verified_receipt(path: &Path) -> Result<bool> {
    let accepted = match fs::read(path.join("accepted")) {
        Ok(accepted) => accepted,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let requested = match fs::read(path.join("requested")) {
        Ok(requested) => requested,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let references: std::collections::BTreeSet<_> = requested
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    Ok(accepted
        .split(|byte| *byte == b'\n')
        .any(|line| references.contains(line)))
}

fn load_push(directory: PathBuf, id: &str) -> Result<Option<ReceivedPush>> {
    let context =
        serde_json::from_slice::<PushContext>(&fs::read(directory.join("context.json"))?)?;
    let options_path = directory.join("options");
    let options = fs::read(&options_path)?;
    ensure!(
        options.ends_with(&[0]),
        "incomplete Git push options journal"
    );
    let options = PushOptions::parse(&options, context.started_at);
    if options == PushOptions::default() {
        remove_journal(&directory)?;
        return Ok(None);
    }
    for path in [
        options_path,
        directory.join("accepted"),
        directory.join("context.json"),
    ] {
        fs::File::open(path)?.sync_all()?;
    }
    #[cfg(unix)]
    fs::File::open(&directory)?.sync_all()?;
    Ok(Some(ReceivedPush {
        directory,
        id: id.to_owned(),
        context,
        options,
    }))
}

fn directory_entries(path: &Path) -> Result<Option<Vec<fs::DirEntry>>> {
    match fs::read_dir(path) {
        Ok(entries) => Ok(Some(entries.collect::<io::Result<_>>()?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            Err(error).with_context(|| format!("read push journals at {}", path.display()))
        }
    }
}

fn remove_journal(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(error).with_context(|| format!("remove push journal at {}", path.display()))
        }
    }
}
