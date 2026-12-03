use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use super::{Github, GithubUser, decode};
use crate::{
    error::{Error, Result},
    snippet_sync::{RemotePage, RemoteSnippets, Snapshot},
};

const MAX_FILE_BYTES: usize = crate::gists::MAX_TEXT_BYTES;
const API: &str = "https://api.github.com";

pub(super) fn api_request(
    http: &reqwest::Client,
    method: reqwest::Method,
    path: &str,
    token: &str,
) -> reqwest::RequestBuilder {
    http.request(method, format!("{API}{path}"))
        .bearer_auth(token)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
}

#[derive(Deserialize)]
struct RemoteListItem {
    id: String,
    owner: Option<GithubUser>,
}

#[derive(Deserialize)]
pub(super) struct RemoteGist {
    id: String,
    description: Option<String>,
    public: bool,
    files: BTreeMap<String, RemoteFile>,
}

#[derive(Deserialize)]
struct RemoteFile {
    content: Option<String>,
    raw_url: Option<String>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Clone)]
pub(crate) struct GithubRemote {
    http: reqwest::Client,
}

impl GithubRemote {
    pub(crate) fn new(github: &Github) -> Self {
        Self {
            http: github.http.clone(),
        }
    }
}

impl RemoteSnippets for GithubRemote {
    async fn list(&self, credential: &str, owner: &str, page: usize) -> Result<RemotePage> {
        let items: Vec<RemoteListItem> = decode(api_request(
            &self.http,
            reqwest::Method::GET,
            &format!("/gists?per_page=100&page={page}"),
            credential,
        ))
        .await?;
        let last = items.len() < 100;
        let ids = items
            .into_iter()
            .filter(|item| {
                item.owner
                    .as_ref()
                    .is_some_and(|account| account.id.to_string() == owner)
            })
            .map(|item| item.id)
            .collect();
        Ok(RemotePage { ids, last })
    }

    async fn get(&self, credential: &str, id: &str) -> Result<Snapshot> {
        let id = remote_id(id)?;
        let raw: RemoteGist = decode(api_request(
            &self.http,
            reqwest::Method::GET,
            &format!("/gists/{id}"),
            credential,
        ))
        .await?;
        if raw.id != id {
            return Err(Error::upstream("GitHub returned a different Gist ID"));
        }
        Ok(complete_remote(&self.http, raw).await?.1)
    }

    async fn update(
        &self,
        credential: &str,
        id: &str,
        before: &Snapshot,
        after: &Snapshot,
    ) -> Result<Snapshot> {
        if before.public != after.public {
            return Err(Error::conflict(
                "GitHub does not allow changing Gist visibility after creation",
            ));
        }
        let mut files = payload_files(after);
        for name in before
            .files
            .keys()
            .filter(|name| !after.files.contains_key(*name))
        {
            files.insert(name.clone(), Value::Null);
        }
        let id = remote_id(id)?;
        let response: RemoteGist = decode(
            api_request(
                &self.http,
                reqwest::Method::PATCH,
                &format!("/gists/{id}"),
                credential,
            )
            .json(&json!({"description": after.description, "files": files})),
        )
        .await?;
        if response.id != id {
            return Err(Error::upstream("GitHub returned a different Gist ID"));
        }
        Ok(complete_remote(&self.http, response).await?.1)
    }
}

pub(super) fn payload_files(snapshot: &Snapshot) -> BTreeMap<String, Value> {
    snapshot
        .files
        .iter()
        .map(|(name, content)| (name.clone(), json!({"content": content})))
        .collect()
}

fn remote_id(id: &str) -> Result<&str> {
    if (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(id)
    } else {
        Err(Error::upstream("GitHub returned an invalid Gist ID"))
    }
}

pub(super) async fn complete_remote(
    http: &reqwest::Client,
    raw: RemoteGist,
) -> Result<(String, Snapshot)> {
    remote_id(&raw.id)?;
    let mut files = BTreeMap::new();
    let mut bytes = 0;
    for (name, file) in raw.files {
        let content =
            match file.content.filter(|_| !file.truncated) {
                Some(content) => content,
                None => {
                    let url = file
                        .raw_url
                        .as_deref()
                        .and_then(|raw| Url::parse(raw).ok())
                        .ok_or_else(|| Error::upstream("GitHub did not supply the full file"))?;
                    if url.scheme() != "https"
                        || url.host_str() != Some("gist.githubusercontent.com")
                        || !url.username().is_empty()
                        || url.port().is_some()
                    {
                        return Err(Error::upstream("GitHub supplied an invalid raw file URL"));
                    }
                    let mut response =
                        http.get(url).send().await.map_err(|_| {
                            Error::upstream("Could not download a GitHub Gist file")
                        })?;
                    if !response.status().is_success() {
                        return Err(Error::upstream(
                            "Could not download the full GitHub Gist file",
                        ));
                    }
                    let mut body = Vec::new();
                    while let Some(chunk) = response.chunk().await.map_err(|_| {
                        Error::upstream("Could not download the full GitHub Gist file")
                    })? {
                        if bytes + body.len() + chunk.len() > MAX_FILE_BYTES {
                            return Err(Error::bad("GitHub Gist exceeds the local size limit"));
                        }
                        body.extend_from_slice(&chunk);
                    }
                    String::from_utf8(body)
                        .map_err(|_| Error::bad("GitHub Gist has a non-text file"))?
                }
            };
        bytes += content.len();
        if bytes > MAX_FILE_BYTES {
            return Err(Error::bad("GitHub Gist exceeds the local size limit"));
        }
        files.insert(name, content);
    }
    Ok((
        raw.id,
        Snapshot {
            title: None,
            description: raw.description.unwrap_or_default(),
            public: raw.public,
            files,
        },
    ))
}
