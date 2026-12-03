use std::{collections::BTreeMap, future::Future};

use serde::Serialize;

use crate::{
    auth,
    error::{Error, Result},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Snapshot {
    pub(crate) description: String,
    pub(crate) public: bool,
    pub(crate) files: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
}

impl Snapshot {
    pub(crate) fn hash(&self) -> Result<String> {
        Ok(auth::digest(&serde_json::to_string(self)?))
    }
}

pub(crate) struct RemotePage {
    pub(crate) ids: Vec<String>,
    pub(crate) last: bool,
}

/// Remote snippet operations. The caller owns credentials, local access checks and sync baselines.
pub(crate) trait RemoteSnippets: Send + Sync {
    fn list(
        &self,
        credential: &str,
        owner: &str,
        page: usize,
    ) -> impl Future<Output = Result<RemotePage>> + Send;

    fn get(&self, credential: &str, id: &str) -> impl Future<Output = Result<Snapshot>> + Send;

    fn update(
        &self,
        credential: &str,
        id: &str,
        before: &Snapshot,
        after: &Snapshot,
    ) -> impl Future<Output = Result<Snapshot>> + Send;
}

pub(crate) async fn push_linked(
    remote: &impl RemoteSnippets,
    credential: &str,
    id: &str,
    previous_remote: &str,
    local: &Snapshot,
    local_hash: &str,
) -> Result<String> {
    let current = remote.get(credential, id).await?;
    let remote_hash = current.hash()?;
    if remote_hash == local_hash {
        // The remote may already have accepted a previous attempt.
        return Ok(remote_hash);
    }
    if remote_hash != previous_remote {
        return Err(Error::conflict(
            "The remote snippet changed. Pull it before pushing local edits.",
        ));
    }
    remote.update(credential, id, &current, local).await?.hash()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_support_preserves_existing_github_snapshot_hashes() -> Result<()> {
        let mut snapshot = Snapshot {
            description: "Example".into(),
            public: true,
            files: BTreeMap::from([("example.txt".into(), "hello\n".into())]),
            title: None,
        };
        let previous = auth::digest(
            r#"{"description":"Example","public":true,"files":{"example.txt":"hello\n"}}"#,
        );
        assert_eq!(snapshot.hash()?, previous);
        snapshot.title = Some("GitLab title".into());
        assert_ne!(snapshot.hash()?, previous);
        Ok(())
    }
}
