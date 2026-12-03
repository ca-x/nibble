use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::{Client, Url, redirect::Policy};
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub(crate) struct EmbeddingConfig {
    endpoint: Url,
    pub(super) model: String,
    pub(super) version: String,
    pub(super) private: bool,
    pub(super) min_similarity: f64,
}

impl EmbeddingConfig {
    pub(crate) fn load(value: impl Fn(&str) -> Option<String>) -> Result<Option<Self>> {
        let Some(base) = value("search.ollama-url") else {
            return Ok(None);
        };
        let mut endpoint = Url::parse(&base).context("invalid search.ollama-url")?;
        ensure!(
            matches!(endpoint.scheme(), "http" | "https")
                && endpoint.host().is_some()
                && endpoint.path() == "/"
                && endpoint.query().is_none()
                && endpoint.fragment().is_none()
                && endpoint.username().is_empty()
                && endpoint.password().is_none(),
            "search.ollama-url must be an HTTP or HTTPS origin"
        );
        endpoint.set_path("/api/embed");
        let model = value("search.embedding-model").context("set search.embedding-model")?;
        let version = value("search.embedding-version").context("set search.embedding-version")?;
        ensure!(
            !model.trim().is_empty() && !version.trim().is_empty(),
            "search.embedding-model and search.embedding-version must be nonempty"
        );
        let min_similarity: f64 = value("search.min-similarity")
            .as_deref()
            .unwrap_or("0.35")
            .parse()
            .context("invalid search.min-similarity")?;
        ensure!(
            (0.0..=1.0).contains(&min_similarity),
            "search.min-similarity must be between 0 and 1"
        );
        let private = value("search.embed-private")
            .as_deref()
            .unwrap_or("false")
            .parse()
            .context("invalid search.embed-private")?;
        Ok(Some(Self {
            endpoint,
            model,
            version,
            private,
            min_similarity,
        }))
    }
}

pub(super) struct Embeddings {
    client: Client,
    pub(super) config: EmbeddingConfig,
}

#[derive(Serialize)]
struct EmbedRequest<'a> {
    model: &'a str,
    input: &'a [&'a str],
}

#[derive(Deserialize)]
struct EmbedResponse {
    model: String,
    embeddings: Vec<Vec<f32>>,
}

impl Embeddings {
    pub(super) fn new(config: EmbeddingConfig) -> Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(12))
            .build()?;
        Ok(Self { client, config })
    }

    pub(super) async fn embed(&self, input: &[&str]) -> Result<Vec<Vec<f32>>> {
        const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
        // Surface coarse errors without incorporating URLs, prompts or provider response text.
        let mut response = self
            .client
            .post(self.config.endpoint.clone())
            .json(&EmbedRequest {
                model: &self.config.model,
                input,
            })
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("embedding provider is unreachable"))?;
        ensure!(
            response.status().is_success(),
            "embedding provider returned an error"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow::anyhow!("embedding response interrupted"))?
        {
            ensure!(
                bytes.len() + chunk.len() <= MAX_RESPONSE_BYTES,
                "embedding response too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        let payload: EmbedResponse = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid embedding response"))?;
        let expected = self.config.model.as_str();
        let returned = payload.model.as_str();
        ensure!(
            returned == expected
                || returned.strip_suffix(":latest") == Some(expected)
                || expected.strip_suffix(":latest") == Some(returned),
            "embedding provider returned a different model"
        );
        let dimension = payload.embeddings.first().map_or(0, Vec::len);
        ensure!(
            (1..=4096).contains(&dimension)
                && payload.embeddings.len() == input.len()
                && payload.embeddings.iter().all(|vector| {
                    vector.len() == dimension
                        && vector.iter().all(|value| value.is_finite())
                        && vector.iter().any(|value| *value != 0.0)
                }),
            "embedding provider returned invalid vectors"
        );
        Ok(payload.embeddings)
    }
}
