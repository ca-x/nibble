//! CPU inference for the pinned local embedding models, ported from StarStack.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result, anyhow, ensure};
use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::bert::{BertModel, Config};
use tokenizers::{Encoding, PaddingParams, Tokenizer, TruncationParams};

use super::models::LocalModel;

mod qwen;

const MINILM_DIMENSION: usize = 384;
const MINILM_TOKENS: usize = 128;

/// Pools independently normalized window vectors into one unit vector.
#[derive(Default)]
pub(super) struct Mean {
    sum: Vec<f64>,
}

impl Mean {
    pub(super) fn push_weighted(&mut self, vector: &[f32], weight: f64) -> Result<()> {
        let norm = vector
            .iter()
            .map(|&x| f64::from(x).powi(2))
            .sum::<f64>()
            .sqrt();
        ensure!(
            norm.is_finite() && norm > 0.0,
            "model returned an empty or non-finite vector"
        );
        if self.sum.is_empty() {
            self.sum.resize(vector.len(), 0.0);
        }
        ensure!(self.sum.len() == vector.len(), "model changed dimension");
        for (sum, &x) in self.sum.iter_mut().zip(vector) {
            *sum += weight * f64::from(x) / norm;
        }
        Ok(())
    }

    pub(super) fn finish(self) -> Result<Vec<f32>> {
        let norm = self.sum.iter().map(|x| x * x).sum::<f64>().sqrt();
        ensure!(norm.is_finite() && norm > 0.0, "pooled vector is zero");
        Ok(self.sum.into_iter().map(|x| (x / norm) as f32).collect())
    }
}

struct Bert {
    tokenizer: Tokenizer,
    padding: PaddingParams,
    model: BertModel,
}

enum Loaded {
    Bert(Box<Bert>),
    Qwen(Box<qwen::Encoder>),
}

// One warm model per process; the lock also bounds CPU activation memory.
static CACHE: Mutex<Option<(PathBuf, Loaded)>> = Mutex::new(None);

pub(super) fn evict() {
    CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
}

/// Blocking; call from `spawn_blocking`.
pub(super) fn embed(dir: &Path, model: LocalModel, texts: &[String]) -> Result<Vec<Vec<f32>>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let mut cache = CACHE
        .lock()
        .map_err(|_| anyhow!("local model lock poisoned"))?;
    if cache.as_ref().is_none_or(|(path, _)| path != dir) {
        cache.take();
        let loaded = match model {
            LocalModel::Minilm => Loaded::Bert(Box::new(load_bert(dir)?)),
            LocalModel::Qwen3 => Loaded::Qwen(Box::new(qwen::Encoder::load(dir)?)),
        };
        *cache = Some((dir.to_owned(), loaded));
    }
    let texts = texts.iter().map(String::as_str).collect::<Vec<_>>();
    match &cache.as_ref().context("local model unavailable")?.1 {
        Loaded::Bert(bert) => embed_bert(bert, &texts),
        Loaded::Qwen(qwen) => qwen.embed(&texts),
    }
}

fn load_bert(dir: &Path) -> Result<Bert> {
    let config: Config = serde_json::from_slice(&fs::read(dir.join("config.json"))?)?;
    ensure!(
        config.model_type.as_deref() == Some("bert")
            && config.hidden_size == MINILM_DIMENSION
            && config.max_position_embeddings >= MINILM_TOKENS,
        "model configuration is not the pinned MiniLM"
    );
    let mut tokenizer =
        Tokenizer::from_file(dir.join("tokenizer.json")).map_err(|e| anyhow!("{e}"))?;
    tokenizer
        .with_truncation(Some(TruncationParams {
            max_length: MINILM_TOKENS,
            stride: 24,
            ..Default::default()
        }))
        .map_err(|e| anyhow!("{e}"))?;
    let padding = tokenizer
        .get_padding()
        .cloned()
        .unwrap_or_else(|| PaddingParams {
            pad_id: tokenizer
                .token_to_id("<pad>")
                .unwrap_or(config.pad_token_id as u32),
            ..Default::default()
        });
    tokenizer.with_padding(None);
    let bytes = fs::read(dir.join("model.safetensors")).context("reading MiniLM weights")?;
    let vb = VarBuilder::from_buffered_safetensors(bytes, DType::F32, &Device::Cpu)?;
    let model = BertModel::load(vb, &config).context("loading MiniLM weights")?;
    Ok(Bert {
        tokenizer,
        padding,
        model,
    })
}

fn embed_bert(bert: &Bert, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
    let encodings = bert
        .tokenizer
        .encode_batch(texts.to_vec(), true)
        .map_err(|e| anyhow!("{e}"))?;
    let mut windows = Vec::new();
    for (text, mut first) in encodings.into_iter().enumerate() {
        let rest = first.take_overflowing();
        for window in std::iter::once(first).chain(rest) {
            windows.push((text, window));
        }
    }
    // Right padding keeps positions, so grouping similar lengths only saves padding work.
    windows.sort_by_key(|(_, window)| window.len());
    let mut means = (0..texts.len())
        .map(|_| Mean::default())
        .collect::<Vec<_>>();
    for batch in windows.chunks_mut(16) {
        let vectors = infer_bert(bert, batch)?;
        for ((text, window), vector) in batch.iter().zip(vectors) {
            means[*text].push_weighted(&vector, window.len() as f64)?;
        }
    }
    means.into_iter().map(Mean::finish).collect()
}

fn infer_bert(bert: &Bert, batch: &mut [(usize, Encoding)]) -> Result<Vec<Vec<f32>>> {
    let width = batch.iter().map(|(_, w)| w.len()).max().unwrap_or(0);
    ensure!((1..=MINILM_TOKENS).contains(&width), "invalid token window");
    let p = &bert.padding;
    for (_, window) in batch.iter_mut() {
        window.pad(width, p.pad_id, p.pad_type_id, &p.pad_token, p.direction);
    }
    let shape = (batch.len(), width);
    let collect = |f: fn(&Encoding) -> &[u32]| {
        batch
            .iter()
            .flat_map(|(_, e)| f(e).iter().copied())
            .collect::<Vec<_>>()
    };
    let tokens = Tensor::from_vec(collect(Encoding::get_ids), shape, &Device::Cpu)?;
    let types = Tensor::from_vec(collect(Encoding::get_type_ids), shape, &Device::Cpu)?;
    let mask = Tensor::from_vec(collect(Encoding::get_attention_mask), shape, &Device::Cpu)?;
    let hidden = bert.model.forward(&tokens, &types, Some(&mask))?;
    let weights = mask.to_dtype(DType::F32)?.unsqueeze(2)?;
    let pooled = hidden
        .broadcast_mul(&weights)?
        .sum(1)?
        .broadcast_div(&weights.sum(1)?.clamp(1e-9, f32::MAX)?)?;
    let vectors = pooled.to_vec2::<f32>()?;
    ensure!(
        vectors.len() == batch.len() && vectors.iter().all(|v| v.len() == MINILM_DIMENSION),
        "MiniLM returned an invalid shape"
    );
    Ok(vectors)
}
