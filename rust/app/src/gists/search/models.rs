//! Revision-pinned local embedding models. Every file is verified by size and
//! SHA-256 before an installation becomes visible.
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, Url, header};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LocalModel {
    Minilm,
    Qwen3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ModelSource {
    Huggingface,
    Modelscope,
}

impl LocalModel {
    pub(crate) fn parse(value: &str) -> Result<Self> {
        match value {
            "minilm" => Ok(Self::Minilm),
            "qwen3" => Ok(Self::Qwen3),
            _ => bail!("search.local-model must be minilm or qwen3"),
        }
    }
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Minilm => "minilm",
            Self::Qwen3 => "qwen3",
        }
    }
}

impl ModelSource {
    pub(crate) fn parse(value: &str) -> Result<Self> {
        match value {
            "huggingface" => Ok(Self::Huggingface),
            "modelscope" => Ok(Self::Modelscope),
            _ => bail!("search.model-source must be huggingface or modelscope"),
        }
    }
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Huggingface => "huggingface",
            Self::Modelscope => "modelscope",
        }
    }
    fn base(self) -> Result<Url> {
        let (env, default) = match self {
            Self::Huggingface => ("NIBBLE_HF_ENDPOINT", "https://huggingface.co/"),
            Self::Modelscope => ("NIBBLE_MODELSCOPE_ENDPOINT", "https://modelscope.cn/"),
        };
        let raw = std::env::var(env).unwrap_or_else(|_| default.into());
        let mut url = Url::parse(&raw).with_context(|| format!("invalid {env}"))?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "{env} must be an HTTP(S) origin"
        );
        let path = format!("{}/", url.path().trim_end_matches('/'));
        url.set_path(&path);
        Ok(url)
    }
}

pub(crate) struct Artifact {
    pub(crate) name: &'static str,
    remote: &'static str,
    repository: &'static str,
    hf_revision: &'static str,
    ms_revision: &'static str,
    pub(crate) bytes: u64,
    sha256: &'static str,
}

pub(crate) struct Package {
    pub(crate) model: LocalModel,
    pub(crate) label: &'static str,
    pub(crate) dimension: usize,
    /// Stable index identity: weights digest plus pooling protocol.
    pub(crate) identity: &'static str,
    pub(crate) files: &'static [Artifact],
}

const MINILM_REPO: &str = "sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2";
const MINILM_HF: &str = "e8f8c211226b894fcb81acc59f3b34ba3efd5f42";
const MINILM_MS: &str = "5f5b1cee6aeb8bd07d715a425dbe588f6c29d7df";
const QWEN_REPO: &str = "Mungert/Qwen3-Embedding-0.6B-GGUF";
const QWEN_TOKENIZER_REPO: &str = "Qwen/Qwen3-Embedding-0.6B";

static MINILM: Package = Package {
    model: LocalModel::Minilm,
    label: "Multilingual MiniLM-L12-v2",
    dimension: 384,
    identity: "local:minilm:eaa086f0ffee582a:masked-mean-128-stride24",
    files: &[
        Artifact {
            name: "config.json",
            remote: "config.json",
            repository: MINILM_REPO,
            hf_revision: MINILM_HF,
            ms_revision: MINILM_MS,
            bytes: 645,
            sha256: "6300193cb75e01cf80c96decef7187dfb33094d97cc1490b7ead6ff134476e4e",
        },
        Artifact {
            name: "tokenizer.json",
            remote: "tokenizer.json",
            repository: MINILM_REPO,
            hf_revision: MINILM_HF,
            ms_revision: MINILM_MS,
            bytes: 9_081_518,
            sha256: "2c3387be76557bd40970cec13153b3bbf80407865484b209e655e5e4729076b8",
        },
        Artifact {
            name: "model.safetensors",
            remote: "model.safetensors",
            repository: MINILM_REPO,
            hf_revision: MINILM_HF,
            ms_revision: MINILM_MS,
            bytes: 470_641_600,
            sha256: "eaa086f0ffee582aeb45b36e34cdd1fe2d6de2bef61f8a559a1bbc9bd955917b",
        },
    ],
};

static QWEN3: Package = Package {
    model: LocalModel::Qwen3,
    label: "Qwen3-Embedding-0.6B Q4_K_M",
    dimension: 1024,
    identity: "local:qwen3:c608745221a03d45:eot-last-512-stride64",
    files: &[
        Artifact {
            name: "tokenizer.json",
            remote: "tokenizer.json",
            repository: QWEN_TOKENIZER_REPO,
            hf_revision: "97b0c614be4d77ee51c0cef4e5f07c00f9eb65b3",
            ms_revision: "dd3e37eb506b3addbd930037796e25d349ae9010",
            bytes: 11_423_705,
            sha256: "def76fb086971c7867b829c23a26261e38d9d74e02139253b38aeb9df8b4b50a",
        },
        Artifact {
            name: "model.gguf",
            remote: "Qwen3-Embedding-0.6B-q4_k_m.gguf",
            repository: QWEN_REPO,
            hf_revision: "48ccc6bc9fd9edd966b973ea8b588f59c1f1904a",
            ms_revision: "0f751794ee0d67dbfb2e3d875026af707599b741",
            bytes: 394_704_832,
            sha256: "c608745221a03d45ee7328aab5ae180ef5db54c9a47eda43ef05f73156ba824b",
        },
    ],
};

pub(crate) fn package(model: LocalModel) -> &'static Package {
    match model {
        LocalModel::Minilm => &MINILM,
        LocalModel::Qwen3 => &QWEN3,
    }
}

impl Package {
    pub(crate) fn total_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.bytes).sum()
    }
    pub(crate) fn ready_dir(&self, root: &Path) -> PathBuf {
        root.join(self.model.id())
            .join(&self.files.last().map_or("", |f| f.sha256)[..16])
    }
    fn stage_dir(&self, root: &Path) -> PathBuf {
        root.join(self.model.id()).join(".partial")
    }

    /// Cheap readiness check by size; the digest was verified before the atomic rename.
    pub(crate) async fn installed(&self, root: &Path) -> Result<bool> {
        let dir = self.ready_dir(root);
        for file in self.files {
            if size(&dir.join(file.name)).await? != Some(file.bytes) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(crate) async fn downloaded_bytes(&self, root: &Path) -> Result<u64> {
        if self.installed(root).await? {
            return Ok(self.total_bytes());
        }
        let stage = self.stage_dir(root);
        let mut sum = 0;
        for file in self.files {
            sum += size(&stage.join(file.name))
                .await?
                .unwrap_or(0)
                .min(file.bytes);
        }
        Ok(sum)
    }

    pub(crate) async fn remove(&self, root: &Path) -> Result<()> {
        let base = root.join(self.model.id());
        match tokio::fs::remove_dir_all(&base).await {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    pub(crate) async fn install(
        &self,
        root: &Path,
        source: ModelSource,
        progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<PathBuf> {
        let ready = self.ready_dir(root);
        if self.installed(root).await? {
            return Ok(ready);
        }
        let stage = self.stage_dir(root);
        tokio::fs::create_dir_all(&stage).await?;
        let client = Client::builder()
            .user_agent("Nibble embedding model downloader")
            .redirect(reqwest::redirect::Policy::limited(5))
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(1800))
            .build()?;
        let base = source.base()?;
        let mut prior = 0;
        for file in self.files {
            let (prefix, revision) = match source {
                ModelSource::Huggingface => ("", file.hf_revision),
                ModelSource::Modelscope => ("models/", file.ms_revision),
            };
            let url = base.join(&format!(
                "{prefix}{}/resolve/{revision}/{}",
                file.repository, file.remote
            ))?;
            let path = stage.join(file.name);
            let mut attempt = 1;
            loop {
                if digest(&path, file.bytes).await?.as_deref() == Some(file.sha256) {
                    break;
                }
                match fetch(&client, &url, &path, file.bytes, &|n| progress(prior + n)).await {
                    Ok(()) if digest(&path, file.bytes).await?.as_deref() == Some(file.sha256) => {
                        break;
                    }
                    Ok(()) => {
                        tokio::fs::remove_file(&path).await?;
                        ensure!(
                            attempt < 3,
                            "{} does not match the pinned SHA-256",
                            file.name
                        );
                    }
                    Err(error) if attempt < 3 => {
                        tracing::debug!(%error, file = file.name, "model download interrupted");
                        tokio::time::sleep(Duration::from_secs(attempt)).await;
                    }
                    Err(error) => return Err(error.context(format!("downloading {}", file.name))),
                }
                attempt += 1;
            }
            prior += file.bytes;
            progress(prior);
        }
        if let Some(parent) = ready.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::rename(&stage, &ready)
            .await
            .context("installing verified model files")?;
        Ok(ready)
    }
}

async fn size(path: &Path) -> Result<Option<u64>> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) => {
            ensure!(
                meta.is_file(),
                "model path is not a regular file: {}",
                path.display()
            );
            Ok(Some(meta.len()))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

async fn digest(path: &Path, expected: u64) -> Result<Option<String>> {
    if size(path).await? != Some(expected) {
        return Ok(None);
    }
    let mut file = tokio::fs::File::open(path).await?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let n = file.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(Some(format!("{:x}", hash.finalize())))
}

async fn fetch(
    client: &Client,
    url: &Url,
    path: &Path,
    expected: u64,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> Result<()> {
    let mut start = size(path).await?.unwrap_or(0);
    if start > expected {
        tokio::fs::remove_file(path).await?;
        start = 0;
    }
    if start == expected {
        return Ok(());
    }
    let mut request = client
        .get(url.clone())
        .header(header::ACCEPT_ENCODING, "identity");
    if start > 0 {
        request = request.header(header::RANGE, format!("bytes={start}-"));
    }
    let mut response = request.send().await.map_err(reqwest::Error::without_url)?;
    let status = response.status();
    if status == StatusCode::RANGE_NOT_SATISFIABLE {
        tokio::fs::remove_file(path).await?;
        bail!("source rejected the resume range");
    }
    ensure!(
        matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT),
        "model source returned HTTP {status}"
    );
    let append = status == StatusCode::PARTIAL_CONTENT;
    if append {
        let range = response
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        ensure!(
            range.starts_with(&format!("bytes {start}-"))
                && range.ends_with(&format!("/{expected}")),
            "model source returned an inconsistent resume range"
        );
    }
    let mut written = if append { start } else { 0 };
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .append(append)
        .truncate(!append)
        .open(path)
        .await?;
    let mut reported = written;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            chunk.len() as u64 <= expected - written,
            "model download is larger than the pinned file"
        );
        file.write_all(&chunk).await?;
        written += chunk.len() as u64;
        if written - reported >= 4 * 1024 * 1024 {
            progress(written);
            reported = written;
        }
    }
    file.sync_all().await?;
    ensure!(
        written == expected,
        "incomplete transfer ({written}/{expected} bytes)"
    );
    progress(written);
    Ok(())
}
