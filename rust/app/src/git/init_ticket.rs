use std::{fs, io::Write as _, path::Path};

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::{GitStore, RepoAccess, validate_id};

const TICKET_LIFETIME: Duration = Duration::minutes(30);

#[derive(Deserialize, Serialize)]
struct Ticket {
    gist_id: String,
    created_at: DateTime<Utc>,
}

impl GitStore {
    /// Records a first-push correlation token on the same storage as the repository.
    pub(crate) fn create_init_ticket(&self, owner: &str, gist_id: &str) -> Result<String> {
        validate_id(gist_id)?;
        let _lock = self.lock_repo(owner, RepoAccess::Write)?;
        let directory = self.root.join(".init-tickets").join(owner);
        fs::create_dir_all(&directory).context("create initialization ticket directory")?;
        let now = Utc::now();
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            if valid_ticket_name(&entry.file_name().to_string_lossy()) {
                let _ = read_live_ticket(&entry.path(), now)?;
            }
        }
        let ticket = Ticket {
            gist_id: gist_id.to_owned(),
            created_at: now,
        };
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        serde_json::to_writer(&mut file, &ticket)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist_noclobber(directory.join(&token))?;
        sync_ticket_directory(&directory)?;
        Ok(token)
    }

    /// Resolves an owner-bound ticket, optionally consuming it under the host lock.
    pub(crate) fn init_ticket(
        &self,
        owner: &str,
        token: Option<&str>,
        consume: bool,
    ) -> Result<Option<String>> {
        let _lock = self.lock_repo(owner, RepoAccess::Write)?;
        let directory = self.root.join(".init-tickets").join(owner);
        let now = Utc::now();
        let selected = match token {
            Some(token) if valid_ticket_name(token) => {
                let path = directory.join(token);
                read_live_ticket(&path, now)?.map(|ticket| (path, ticket))
            }
            None if consume => {
                let dir = match fs::read_dir(&directory) {
                    Ok(dir) => dir,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(error) => return Err(error).context("list initialization tickets"),
                };
                let mut oldest = None;
                for entry in dir {
                    let entry = entry?;
                    if valid_ticket_name(&entry.file_name().to_string_lossy()) {
                        let path = entry.path();
                        if let Some(ticket) = read_live_ticket(&path, now)?
                            && oldest.as_ref().is_none_or(
                                |(current_path, current): &(_, Ticket)| {
                                    (ticket.created_at, &path) < (current.created_at, current_path)
                                },
                            )
                        {
                            oldest = Some((path, ticket));
                        }
                    }
                }
                oldest
            }
            _ => return Ok(None),
        };
        let Some((path, ticket)) = selected else {
            return Ok(None);
        };
        if consume {
            fs::remove_file(path).context("consume initialization ticket")?;
            sync_ticket_directory(&directory)?;
        }
        Ok(Some(ticket.gist_id))
    }
}

fn sync_ticket_directory(directory: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

fn valid_ticket_name(name: &str) -> bool {
    name.len() == 32
        && name
            .bytes()
            .all(|value| matches!(value, b'0'..=b'9' | b'a'..=b'f'))
}

fn read_live_ticket(path: &Path, now: DateTime<Utc>) -> Result<Option<Ticket>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("read initialization ticket"),
    };
    let ticket: Ticket = serde_json::from_slice(&bytes).context("parse initialization ticket")?;
    if now - ticket.created_at >= TICKET_LIFETIME {
        fs::remove_file(path).context("remove expired initialization ticket")?;
        return Ok(None);
    }
    Ok(Some(ticket))
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;

    #[test]
    fn initialization_ticket_is_bound_to_owner_and_consumed_once_across_handles() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let first = GitStore::new(directory.path().to_owned());
        let second = GitStore::new(directory.path().to_owned());
        let token = first.create_init_ticket("alice", "snippet1")?;
        let next = first.create_init_ticket("alice", "snippet2")?;
        assert!(second.init_ticket("bob", Some(&token), true)?.is_none());
        assert_eq!(
            second.init_ticket("alice", Some(&token), false)?.as_deref(),
            Some("snippet1")
        );
        let barrier = Barrier::new(2);
        let (one, two) = std::thread::scope(|scope| {
            let consume = |store: GitStore| {
                let token = &token;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    store.init_ticket("alice", Some(token), true)
                })
            };
            let one = consume(first.clone());
            let two = consume(second.clone());
            (one.join().unwrap(), two.join().unwrap())
        });
        let claimed: Vec<_> = [one?, two?].into_iter().flatten().collect();
        assert_eq!(claimed, ["snippet1"]);
        assert_eq!(
            first.init_ticket("alice", None, true)?.as_deref(),
            Some("snippet2")
        );
        assert!(second.init_ticket("alice", Some(&next), false)?.is_none());

        let expired = first.create_init_ticket("alice", "snippet3")?;
        let path = directory.path().join(".init-tickets/alice").join(&expired);
        fs::write(
            &path,
            serde_json::to_vec(&Ticket {
                gist_id: "snippet3".into(),
                created_at: Utc::now() - TICKET_LIFETIME,
            })?,
        )?;
        assert!(
            second
                .init_ticket("alice", Some(&expired), false)?
                .is_none()
        );
        assert!(!path.exists());
        Ok(())
    }
}
