use std::{collections::BTreeMap, time::Duration};

use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::Url;

use crate::{
    error::{Error, Result},
    gists::MAX_TEXT_BYTES,
    snippet_sync::{RemotePage, RemoteSnippets, Snapshot},
};

const PAGE_SIZE: usize = 50;
const MAX_FILES: usize = 10;
const MAX_JSON_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Remote {
    http: Client,
    base: Url,
}

#[derive(Deserialize)]
pub(super) struct Profile {
    pub(super) id: u64,
    pub(super) username: String,
}

#[derive(Deserialize)]
struct Snippet {
    id: u64,
    author: Profile,
    project_id: Option<u64>,
    title: String,
    description: Option<String>,
    visibility: String,
    updated_at: String,
    file_name: Option<String>,
    files: Option<Vec<File>>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct File {
    path: String,
}

pub(super) enum CreateError {
    Rejected(Error),
    Unconfirmed(Error),
}

pub(crate) fn deployment_url(input: &str) -> anyhow::Result<Url> {
    let base = Url::parse(input)?;
    anyhow::ensure!(
        base.scheme() == "https"
            && base.host_str().is_some()
            && base.username().is_empty()
            && base.password().is_none()
            && base.query().is_none()
            && base.fragment().is_none(),
        "gitlab.base-url must be an HTTPS URL without credentials, query or fragment"
    );
    let mut base = base;
    base.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("missing GitLab URL path"))?
        .pop_if_empty();
    Ok(base)
}

impl Remote {
    pub(crate) fn new(base: Url) -> anyhow::Result<Self> {
        let http = Client::builder()
            .user_agent(concat!("Nibble/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self { http, base })
    }

    pub(super) fn origin(&self) -> &str {
        self.base.as_str()
    }

    fn url(&self, segments: &[&str]) -> Url {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("validated GitLab URL")
            .pop_if_empty()
            .extend(segments);
        url
    }

    pub(super) fn snippet_url(&self, id: &str) -> String {
        self.url(&["-", "snippets", id]).to_string()
    }

    fn request(&self, method: Method, segments: &[&str], credential: &str) -> RequestBuilder {
        let mut path = vec!["api", "v4"];
        path.extend(segments);
        self.http
            .request(method, self.url(&path))
            .bearer_auth(credential)
    }

    pub(super) async fn profile(&self, credential: &str) -> Result<Profile> {
        read_json(send(self.request(Method::GET, &["user"], credential)).await?).await
    }

    async fn metadata(&self, credential: &str, id: &str) -> Result<Snippet> {
        let expected = snippet_id(id)?;
        let snippet: Snippet =
            read_json(send(self.request(Method::GET, &["snippets", id], credential)).await?)
                .await?;
        if snippet.id != expected || snippet.project_id.is_some() {
            return Err(Error::bad(
                "GitLab did not return the requested personal snippet",
            ));
        }
        Ok(snippet)
    }

    pub(super) async fn snapshot(
        &self,
        credential: &str,
        id: &str,
        owner: Option<u64>,
    ) -> Result<Snapshot> {
        let snippet = self.metadata(credential, id).await?;
        if owner.is_some_and(|owner| owner != snippet.author.id) {
            return Err(Error::bad(
                "Select a personal snippet owned by your GitLab account",
            ));
        }
        let mut files = BTreeMap::new();
        let mut left = MAX_TEXT_BYTES;
        if let Some(entries) = &snippet.files {
            if entries.is_empty() || entries.len() > MAX_FILES {
                return Err(Error::bad(
                    "GitLab snippets must contain between 1 and 10 files",
                ));
            }
            for entry in entries {
                let response = send(self.request(
                    Method::GET,
                    &["snippets", id, "files", "HEAD", &entry.path, "raw"],
                    credential,
                ))
                .await?;
                let content = text(response, left).await?;
                left -= content.len();
                if files.insert(entry.path.clone(), content).is_some() {
                    return Err(Error::bad("GitLab returned duplicate file paths"));
                }
            }
        } else if let Some(name) = &snippet.file_name {
            let response =
                send(self.request(Method::GET, &["snippets", id, "raw"], credential)).await?;
            files.insert(name.clone(), text(response, left).await?);
        } else {
            return Err(Error::bad("GitLab did not return any snippet files"));
        }
        let confirmed = self.metadata(credential, id).await?;
        if confirmed.updated_at != snippet.updated_at
            || confirmed.files != snippet.files
            || confirmed.file_name != snippet.file_name
            || confirmed.visibility != snippet.visibility
            || confirmed.title != snippet.title
            || confirmed.description != snippet.description
        {
            return Err(Error::conflict(
                "The GitLab snippet changed during download. Try again.",
            ));
        }
        let title = snippet.title.trim();
        let title = if title.is_empty() {
            files
                .first_key_value()
                .map_or("Untitled snippet", |(name, _)| name)
        } else {
            title
        };
        Ok(Snapshot {
            title: Some(title.to_owned()),
            description: snippet
                .description
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            public: snippet.visibility == "public",
            files,
        })
    }

    pub(super) async fn create(
        &self,
        credential: &str,
        snapshot: &Snapshot,
    ) -> std::result::Result<String, CreateError> {
        if let Err(error) = validate(snapshot) {
            return Err(CreateError::Rejected(error));
        }
        let files: Vec<_> = snapshot
            .files
            .iter()
            .map(|(path, content)| json!({"file_path": path, "content": content}))
            .collect();
        let response = self.request(Method::POST, &["snippets"], credential)
            .json(&json!({"title": snapshot.title, "description": snapshot.description, "visibility": visibility(snapshot), "files": files}))
            .send().await.map_err(|_| CreateError::Unconfirmed(Error::upstream("GitLab did not confirm snippet creation")))?;
        if matches!(
            response.status().as_u16(),
            400 | 401 | 403 | 404 | 422 | 429
        ) {
            return Err(CreateError::Rejected(status_error(response.status())));
        }
        let created: Snippet = read_json(check(response).map_err(CreateError::Unconfirmed)?)
            .await
            .map_err(CreateError::Unconfirmed)?;
        if created.id == 0 || created.project_id.is_some() {
            return Err(CreateError::Unconfirmed(Error::upstream(
                "Invalid GitLab creation receipt",
            )));
        }
        Ok(created.id.to_string())
    }
}

impl RemoteSnippets for Remote {
    async fn list(&self, credential: &str, owner: &str, page: usize) -> Result<RemotePage> {
        let response = send(
            self.request(Method::GET, &["snippets"], credential)
                .query(&[("per_page", PAGE_SIZE), ("page", page)]),
        )
        .await?;
        let next = response
            .headers()
            .get("x-next-page")
            .and_then(|value| value.to_str().ok())
            .map(str::is_empty);
        let snippets: Vec<Snippet> = read_json(response).await?;
        Ok(RemotePage {
            last: next.unwrap_or(snippets.len() < PAGE_SIZE),
            ids: snippets
                .into_iter()
                .filter(|item| {
                    item.project_id.is_none() && item.author.id.to_string() == owner && item.id > 0
                })
                .map(|item| item.id.to_string())
                .collect(),
        })
    }

    async fn get(&self, credential: &str, id: &str) -> Result<Snapshot> {
        self.snapshot(credential, id, None).await
    }

    async fn update(
        &self,
        credential: &str,
        id: &str,
        before: &Snapshot,
        after: &Snapshot,
    ) -> Result<Snapshot> {
        snippet_id(id)?;
        validate(after)?;
        let mut changes = Vec::new();
        for path in before
            .files
            .keys()
            .filter(|path| !after.files.contains_key(*path))
        {
            changes.push(json!({"action":"delete","file_path":path}));
        }
        for (path, content) in &after.files {
            if before.files.get(path) != Some(content) {
                changes.push(json!({"action":if before.files.contains_key(path) {"update"} else {"create"},"file_path":path,"content":content}));
            }
        }
        let mut body = json!({"title":after.title,"description":after.description});
        if before.public != after.public {
            body["visibility"] = json!(visibility(after));
        }
        if !changes.is_empty() {
            body["files"] = Value::Array(changes);
        }
        let response = send(
            self.request(Method::PUT, &["snippets", id], credential)
                .json(&body),
        )
        .await?;
        let updated: Snippet = read_json(response).await?;
        if updated.id != snippet_id(id)? {
            return Err(Error::upstream("Invalid GitLab update receipt"));
        }
        // A different result can mean a concurrent edit after our write. Keep the old baseline.
        let accepted = self.get(credential, id).await?;
        if &accepted != after {
            return Err(Error::conflict(
                "GitLab returned a different snapshot after the update",
            ));
        }
        Ok(accepted)
    }
}

fn visibility(snapshot: &Snapshot) -> &'static str {
    if snapshot.public { "public" } else { "private" }
}

pub(super) fn snippet_id(id: &str) -> Result<u64> {
    id.parse::<u64>()
        .ok()
        .filter(|value| *value > 0 && value.to_string() == id)
        .ok_or_else(|| Error::bad("Enter the numeric GitLab snippet ID"))
}

fn validate(snapshot: &Snapshot) -> Result<()> {
    if !(1..=MAX_FILES).contains(&snapshot.files.len()) {
        return Err(Error::bad(
            "GitLab snippets must contain between 1 and 10 files",
        ));
    }
    Ok(())
}

async fn send(request: RequestBuilder) -> Result<Response> {
    check(
        request
            .send()
            .await
            .map_err(|_| Error::upstream("Could not reach GitLab"))?,
    )
}

fn check(response: Response) -> Result<Response> {
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(status_error(response.status()))
    }
}

fn status_error(status: StatusCode) -> Error {
    match status.as_u16() {
        400 | 422 => Error::bad("GitLab rejected the snippet or file"),
        401 | 403 => Error::upstream("GitLab denied access. Check your token and its API scope."),
        404 => Error::missing(),
        409 => Error::conflict("GitLab changed the snippet before the update"),
        _ => Error::upstream(format!("GitLab returned HTTP {}", status.as_u16())),
    }
}

async fn read_json<T: DeserializeOwned>(response: Response) -> Result<T> {
    let body = bytes(response, MAX_JSON_BYTES).await?;
    serde_json::from_slice(&body)
        .map_err(|_| Error::upstream("GitLab returned an unreadable response"))
}

async fn text(response: Response, max_size: usize) -> Result<String> {
    let content = bytes(response, max_size).await?;
    if content.contains(&0) {
        return Err(Error::bad("GitLab snippet contains a binary file"));
    }
    String::from_utf8(content).map_err(|_| Error::bad("GitLab snippet contains a binary file"))
}

async fn bytes(mut response: Response, max_size: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::upstream("GitLab response was interrupted"))?
    {
        if chunk.len() > max_size.saturating_sub(out.len()) {
            return Err(Error::bad("GitLab snippet exceeds the size limit"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}
