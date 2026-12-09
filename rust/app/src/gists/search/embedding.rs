use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::{
    models::{self, LocalModel, ModelSource},
    native,
};

#[derive(Clone)]
pub(crate) enum Backend {
    Ollama {
        endpoint: Url,
    },
    Local {
        model: LocalModel,
        source: ModelSource,
        root: PathBuf,
    },
    /// Any aimux provider that implements embeddings (OpenAI, Cohere, Google, Mistral,
    /// Voyage and the OpenAI-compatible presets).
    Provider {
        provider: String,
        base_url: Option<String>,
        api_key: Option<String>,
    },
}

/// Providers verified to implement `embedding_model` in aimux-providers 0.7.0:
/// native packages first, then OpenAI-compatible registry presets.
pub(crate) const EMBEDDING_PROVIDERS: [&str; 11] = [
    "openai",
    "cohere",
    "google",
    "mistral",
    "voyage",
    "ollama",
    "lmstudio",
    "localai",
    "openrouter",
    "siliconflow",
    "fireworks",
];

/// Local servers that accept requests without an API key.
pub(crate) const KEYLESS_PROVIDERS: [&str; 3] = ["ollama", "lmstudio", "localai"];

pub(crate) fn supports_embeddings(name: &str) -> bool {
    EMBEDDING_PROVIDERS.contains(&name)
}

#[derive(Clone)]
pub(crate) struct EmbeddingConfig {
    pub(crate) backend: Backend,
    pub(super) model: String,
    pub(super) version: String,
    pub(super) private: bool,
    pub(super) min_similarity: f64,
}

fn ollama_endpoint(base: &str) -> Result<Url> {
    let mut endpoint = Url::parse(base).context("invalid search.ollama-url")?;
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
    Ok(endpoint)
}

impl EmbeddingConfig {
    /// Policy defaults the deployment contract tests assert against.
    #[cfg(test)]
    pub(crate) fn policy(&self) -> (bool, f64) {
        (self.private, self.min_similarity)
    }

    /// Ollama takes precedence; otherwise `search.local-model` selects a built-in model.
    pub(crate) fn load(
        value: impl Fn(&str) -> Option<String>,
        data_dir: &Path,
    ) -> Result<Option<Self>> {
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
        if let Some(base) = value("search.ollama-url") {
            let endpoint = ollama_endpoint(&base)?;
            let model = value("search.embedding-model").context("set search.embedding-model")?;
            let version =
                value("search.embedding-version").context("set search.embedding-version")?;
            ensure!(
                !model.trim().is_empty() && !version.trim().is_empty(),
                "search.embedding-model and search.embedding-version must be nonempty"
            );
            return Ok(Some(Self {
                backend: Backend::Ollama { endpoint },
                model,
                version,
                private,
                min_similarity,
            }));
        }
        let Some(local) = value("search.local-model") else {
            return Ok(None);
        };
        let model = LocalModel::parse(&local)?;
        let source = ModelSource::parse(
            value("search.model-source")
                .as_deref()
                .unwrap_or("huggingface"),
        )?;
        Ok(Some(Self::local(
            model,
            source,
            data_dir,
            private,
            min_similarity,
        )))
    }

    pub(crate) fn local(
        model: LocalModel,
        source: ModelSource,
        data_dir: &Path,
        private: bool,
        min_similarity: f64,
    ) -> Self {
        let identity = models::package(model).identity.to_owned();
        Self {
            backend: Backend::Local {
                model,
                source,
                root: data_dir.join("models"),
            },
            model: identity.clone(),
            version: identity,
            private,
            min_similarity,
        }
    }

    pub(crate) fn ollama(
        base: &str,
        model: String,
        data_version: Option<String>,
        private: bool,
        min_similarity: f64,
    ) -> Result<Self> {
        ensure!(!model.trim().is_empty(), "Ollama model must be nonempty");
        let version = data_version.unwrap_or_else(|| model.clone());
        Ok(Self {
            backend: Backend::Ollama {
                endpoint: ollama_endpoint(base)?,
            },
            model,
            version,
            private,
            min_similarity,
        })
    }

    /// A generic aimux provider. The version binds indexed vectors to provider and model.
    pub(crate) fn provider(
        provider: &str,
        base_url: Option<String>,
        api_key: Option<String>,
        model: String,
        private: bool,
        min_similarity: f64,
    ) -> Result<Self> {
        ensure!(
            supports_embeddings(provider),
            "this AI provider does not support embeddings"
        );
        ensure!(
            !model.trim().is_empty() && model.len() <= 256,
            "enter the embedding model name"
        );
        ensure!(
            api_key.is_some() || KEYLESS_PROVIDERS.contains(&provider),
            "enter the API key for this provider"
        );
        if let Some(url) = &base_url {
            let parsed = Url::parse(url).context("invalid AI provider address")?;
            ensure!(
                matches!(parsed.scheme(), "http" | "https")
                    && parsed.host().is_some()
                    && parsed.username().is_empty()
                    && parsed.password().is_none()
                    && parsed.query().is_none()
                    && parsed.fragment().is_none(),
                "the AI provider address must be an HTTP or HTTPS URL"
            );
        }
        let version = format!("{provider}:{model}");
        Ok(Self {
            backend: Backend::Provider {
                provider: provider.to_owned(),
                base_url,
                api_key,
            },
            model,
            version,
            private,
            min_similarity,
        })
    }
}

/// Download progress shared with the administration API.
#[derive(Clone, Default, Serialize)]
pub(crate) struct Download {
    pub(crate) state: &'static str,
    pub(crate) downloaded: u64,
    pub(crate) error: Option<String>,
}

pub(super) struct Embeddings {
    client: Client,
    pub(super) config: EmbeddingConfig,
    download: Arc<std::sync::Mutex<Download>>,
    starting: Mutex<()>,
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
        Ok(Self {
            client,
            config,
            download: Arc::default(),
            starting: Mutex::new(()),
        })
    }

    pub(super) fn download(&self) -> Download {
        self.download
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) async fn ensure_installed(
        &self,
        model: LocalModel,
        source: ModelSource,
        root: &Path,
    ) -> Result<()> {
        let package = models::package(model);
        if package.installed(root).await? {
            return Ok(());
        }
        let _guard = self.starting.lock().await;
        if package.installed(root).await? {
            return Ok(());
        }
        let current = self.download();
        if current.state == "downloading" {
            return Ok(());
        }
        *self
            .download
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Download {
            state: "downloading",
            downloaded: 0,
            error: None,
        };
        let status = self.download.clone();
        let root = root.to_owned();
        tokio::spawn(async move {
            let progress_status = status.clone();
            let progress = move |n: u64| {
                progress_status
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .downloaded = n;
            };
            let result = package.install(&root, source, &progress).await;
            let mut state = status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *state = match result {
                Ok(_) => Download {
                    state: "ready",
                    downloaded: package.total_bytes(),
                    error: None,
                },
                Err(error) => {
                    tracing::warn!(error = %format!("{error:#}"), "embedding model download failed");
                    Download {
                        state: "error",
                        downloaded: state.downloaded,
                        error: Some(format!("{error:#}")),
                    }
                }
            };
        });
        Ok(())
    }

    pub(super) async fn embed(&self, input: &[&str]) -> Result<Vec<Vec<f32>>> {
        let vectors = match &self.config.backend {
            Backend::Ollama { endpoint } => self.ollama(endpoint, input).await?,
            Backend::Local {
                model,
                source,
                root,
            } => self.local(*model, *source, root, input).await?,
            Backend::Provider {
                provider,
                base_url,
                api_key,
            } => {
                self.provider(provider, base_url.clone(), api_key.clone(), input)
                    .await?
            }
        };
        let dimension = vectors.first().map_or(0, Vec::len);
        ensure!(
            (1..=4096).contains(&dimension)
                && vectors.len() == input.len()
                && vectors.iter().all(|vector| {
                    vector.len() == dimension
                        && vector.iter().all(|value| value.is_finite())
                        && vector.iter().any(|value| *value != 0.0)
                }),
            "embedding provider returned invalid vectors"
        );
        Ok(vectors)
    }

    async fn local(
        &self,
        model: LocalModel,
        source: ModelSource,
        root: &Path,
        input: &[&str],
    ) -> Result<Vec<Vec<f32>>> {
        let package = models::package(model);
        if !package.installed(root).await? {
            // Start one detached download; it survives the projection build timeout and resumes.
            self.ensure_installed(model, source, root).await?;
            bail!("local embedding model is not installed yet");
        }
        let dir = package.ready_dir(root);
        let texts = input
            .iter()
            .map(|text| (*text).to_owned())
            .collect::<Vec<_>>();
        tokio::task::spawn_blocking(move || native::embed(&dir, model, &texts)).await?
    }

    async fn provider(
        &self,
        name: &str,
        base_url: Option<String>,
        api_key: Option<String>,
        input: &[&str],
    ) -> Result<Vec<Vec<f32>>> {
        ensure!(
            supports_embeddings(name),
            "this AI provider does not support embeddings"
        );
        // Never fall back to process environment variables for the key.
        let api_key = api_key.or_else(|| KEYLESS_PROVIDERS.contains(&name).then(String::new));
        let provider = aimux_providers::create_provider(
            name,
            aimux_providers::PresetSettings {
                api_key: api_key.map(Into::into),
                base_url,
                ..Default::default()
            },
        )
        .map_err(|_| anyhow::anyhow!("embedding provider is misconfigured"))?;
        let model = provider
            .embedding_model(&self.config.model)
            .map_err(|_| anyhow::anyhow!("embedding model is unavailable"))?;
        let options = aimux_core::embedding_model::EmbeddingCallOptions {
            values: input.iter().map(|text| (*text).to_owned()).collect(),
            abort_signal: None,
            max_retries: Some(0),
            timeout: Some(aimux_core::options::TimeoutConfiguration {
                total_ms: Some(12_000),
                ..Default::default()
            }),
            provider_options: None,
            headers: None,
        };
        // Coarse errors only: no URLs, keys or provider response text.
        let result = aimux_core::embedding_model::embed(model.as_ref(), options)
            .await
            .map_err(|error| match error.status_code() {
                Some(401 | 403) => anyhow::anyhow!("embedding provider rejected the API key"),
                Some(429) => anyhow::anyhow!("embedding provider rate limit reached"),
                Some(_) => anyhow::anyhow!("embedding provider returned an error"),
                None => anyhow::anyhow!("embedding provider is unreachable"),
            })?;
        Ok(result.embeddings)
    }

    async fn ollama(&self, endpoint: &Url, input: &[&str]) -> Result<Vec<Vec<f32>>> {
        const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
        // Surface coarse errors without incorporating URLs, prompts or provider response text.
        let mut response = self
            .client
            .post(endpoint.clone())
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
        Ok(payload.embeddings)
    }
}
