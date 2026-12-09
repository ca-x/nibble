use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use hawdb_core::vector::PreparedVectorQuery;
use hawdb_search::{SearchDocument, SearchIndex, SearchMode};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Semaphore};

use super::{Match, Query, Source, embedding::Embeddings, fingerprint, preview};
use crate::{App, db::gist};

const MAX_ROWS: usize = 512;
const MAX_CHUNKS: usize = 512;
const MAX_FILE_BYTES: usize = 128 * 1024;
const MAX_TREE_BYTES: usize = 256 * 1024;
const CHUNK_BYTES: usize = 1200;
const CHUNK_LINES: usize = 24;
const BATCH_SIZE: usize = 16;
const TOP_SEMANTIC_GISTS: usize = 100;
const RRF_K: f64 = 60.0;

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::gists) enum Status {
    Keyword,
    Indexing,
    Unavailable,
    Hybrid,
    Refreshing,
}

pub(super) struct Semantic {
    provider: Embeddings,
    public: Arc<Mutex<Slot>>,
    account: Arc<Mutex<Slot>>,
    builds: Arc<Semaphore>,
    queries: Semaphore,
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    account: Option<String>,
    source: [u8; 32],
}

#[derive(Default)]
enum Slot {
    #[default]
    Empty,
    Building(Key),
    Ready(Key, Arc<Projection>),
    Failed(Key, Instant),
}

struct Projection {
    lexical: SearchIndex,
    chunks: Vec<Chunk>,
    dimension: usize,
}

struct Chunk {
    gist: String,
    location: Match,
    embedding: Vec<f32>,
}

struct Draft {
    source: Source,
    location: Match,
    input: String,
}

#[derive(Default)]
pub(in crate::gists) struct Ranks {
    keyword: Vec<String>,
    semantic: Vec<String>,
    pub(in crate::gists) locations: HashMap<String, Vec<Match>>,
}

impl Semantic {
    pub(super) fn new(provider: Embeddings) -> Self {
        Self {
            provider,
            public: Arc::default(),
            account: Arc::default(),
            builds: Arc::new(Semaphore::new(1)),
            queries: Semaphore::new(4),
        }
    }

    pub(super) fn download(&self) -> super::embedding::Download {
        self.provider.download()
    }

    pub(super) async fn ensure_installed(&self) -> anyhow::Result<()> {
        match &self.provider.config.backend {
            super::embedding::Backend::Local {
                model,
                source,
                root,
            } => self.provider.ensure_installed(*model, *source, root).await,
            _ => Ok(()),
        }
    }

    pub(super) async fn rank(
        self: &Arc<Self>,
        app: &App,
        account: Option<&str>,
        rows: &[gist::Model],
        query: &Query,
    ) -> (Status, Ranks) {
        let Some(projection) = self.projection(app, account, rows).await else {
            return (Status::Unavailable, Ranks::default());
        };
        let projection = match projection {
            Ok(projection) => projection,
            Err(status) => return (status, Ranks::default()),
        };
        if projection.chunks.is_empty() {
            return (Status::Hybrid, Ranks::default());
        }
        let Ok(_permit) = self.queries.try_acquire() else {
            return (Status::Unavailable, Ranks::default());
        };
        let text = prefix(&query.text, CHUNK_BYTES).to_owned();
        let Ok(results) = self.provider.embed(&[&text]).await else {
            return (Status::Unavailable, Ranks::default());
        };
        let floor = self.provider.config.min_similarity;
        match tokio::task::spawn_blocking(move || projection.rank(&text, &results[0], floor)).await
        {
            Ok(Ok(ranks)) => (Status::Hybrid, ranks),
            _ => (Status::Unavailable, Ranks::default()),
        }
    }

    async fn projection(
        self: &Arc<Self>,
        app: &App,
        account: Option<&str>,
        rows: &[gist::Model],
    ) -> Option<Result<Arc<Projection>, Status>> {
        let eligible = rows
            .iter()
            .filter(|row| {
                row.visibility == "public"
                    || (self.provider.config.private && account == Some(row.owner_id.as_str()))
            })
            .take(MAX_ROWS + 1)
            .collect::<Vec<_>>();
        if eligible.is_empty() {
            return Some(Err(Status::Keyword));
        }
        if eligible.len() > MAX_ROWS {
            return None;
        }
        let key = Key {
            account: account.map(str::to_owned),
            source: fingerprint(eligible.iter().copied()),
        };
        let slot = if account.is_some() {
            &self.account
        } else {
            &self.public
        };
        let mut state = slot.lock().await;
        match &*state {
            Slot::Ready(existing, index) if existing == &key => return Some(Ok(index.clone())),
            Slot::Building(_) => return Some(Err(Status::Indexing)),
            Slot::Failed(existing, retry) if existing == &key && *retry > Instant::now() => {
                return Some(Err(Status::Unavailable));
            }
            _ => *state = Slot::Empty,
        }
        let Ok(permit) = self.builds.clone().try_acquire_owned() else {
            return Some(Err(Status::Indexing));
        };
        *state = Slot::Building(key.clone());
        let runtime = self.clone();
        let slot = slot.clone();
        let app = app.clone();
        let rows = eligible.into_iter().map(DraftSource::from).collect();
        tokio::spawn(async move {
            let result =
                tokio::time::timeout(Duration::from_secs(90), runtime.build(&app, rows)).await;
            let mut state = slot.lock().await;
            if matches!(&*state, Slot::Building(existing) if existing == &key) {
                *state = match result {
                    Ok(Ok(projection)) => Slot::Ready(key, Arc::new(projection)),
                    Ok(Err(error)) => {
                        tracing::debug!(%error, "semantic search projection unavailable");
                        Slot::Failed(key, Instant::now() + Duration::from_secs(20))
                    }
                    Err(_) => Slot::Failed(key, Instant::now() + Duration::from_secs(20)),
                };
            }
            drop(permit);
        });
        Some(Err(Status::Indexing))
    }

    async fn build(&self, app: &App, rows: Vec<DraftSource>) -> Result<Projection> {
        let git = app.git.clone();
        let drafts = tokio::task::spawn_blocking(move || drafts(&git, rows)).await??;
        let mut index = SearchIndex::in_memory();
        let mut chunks = Vec::with_capacity(drafts.len());
        let mut dimension = 0;
        for batch in drafts.chunks(BATCH_SIZE) {
            // Recheck the inputs before sending source text to the configured trusted provider.
            let ids = batch
                .iter()
                .map(|draft| draft.source.id.as_str())
                .collect::<HashSet<_>>();
            let current = gist::Entity::find()
                .filter(super::super::query_visible())
                .filter(gist::Column::Id.is_in(ids))
                .all(&app.db)
                .await?
                .into_iter()
                .map(|row| (row.id.clone(), Source::from(&row)))
                .collect::<HashMap<_, _>>();
            ensure!(
                batch
                    .iter()
                    .all(|draft| current.get(&draft.source.id) == Some(&draft.source)),
                "search source changed while indexing"
            );
            let texts = batch
                .iter()
                .map(|draft| draft.input.as_str())
                .collect::<Vec<_>>();
            let vectors = self.provider.embed(&texts).await?;
            for (draft, embedding) in batch.iter().zip(vectors) {
                if dimension == 0 {
                    dimension = embedding.len();
                }
                ensure!(
                    embedding.len() == dimension,
                    "embedding model changed dimension"
                );
                let content_hash = format!("{:x}", Sha256::digest(draft.input.as_bytes()));
                let location = &draft.location;
                let metadata = BTreeMap::from([
                    ("gist_id".into(), draft.source.id.clone()),
                    ("owner_id".into(), draft.source.owner_id.clone()),
                    ("visibility".into(), draft.source.visibility.clone()),
                    ("updated_at".into(), draft.source.updated_at.clone()),
                    ("topics".into(), draft.source.topics.to_string()),
                    (
                        "revision".into(),
                        draft.source.revision.clone().unwrap_or_default(),
                    ),
                    ("filename".into(), location.filename.clone()),
                    (
                        "language".into(),
                        Path::new(&location.filename)
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .unwrap_or_default()
                            .to_ascii_lowercase(),
                    ),
                    (
                        "start_line".into(),
                        location.line.unwrap_or_default().to_string(),
                    ),
                    (
                        "end_line".into(),
                        location.end_line.unwrap_or_default().to_string(),
                    ),
                    ("content_hash".into(), content_hash),
                    ("embedding_model".into(), self.provider.config.model.clone()),
                    (
                        "embedding_version".into(),
                        self.provider.config.version.clone(),
                    ),
                ]);
                index.upsert(SearchDocument {
                    id: format!("{:04}", chunks.len()),
                    title: location.filename.clone(),
                    content: draft.input.clone(),
                    embedding: None,
                    metadata,
                })?;
                chunks.push(Chunk {
                    gist: draft.source.id.clone(),
                    location: location.clone(),
                    embedding,
                });
            }
        }
        Ok(Projection {
            lexical: index,
            chunks,
            dimension,
        })
    }
}

impl Projection {
    fn rank(&self, text: &str, embedding: &[f32], floor: f64) -> Result<Ranks> {
        ensure!(
            embedding.len() == self.dimension,
            "embedding model changed dimension"
        );
        let prepared = PreparedVectorQuery::new(embedding)?;
        let mut vector_hits = Vec::new();
        for chunk in &self.chunks {
            if let Some(score) = prepared.positive_cosine_similarity(&chunk.embedding)?
                && score >= floor
                && score > 0.0
            {
                vector_hits.push((score, chunk));
            }
        }
        vector_hits.sort_by(|left, right| right.0.total_cmp(&left.0));
        let lexical = self
            .lexical
            .search(text, None, SearchMode::Text, self.chunks.len())?;
        let mut seen = HashSet::new();
        let mut ranks = Ranks::default();
        for hit in lexical {
            let chunk = &self.chunks[hit.id.parse::<usize>()?];
            if seen.insert(&chunk.gist) {
                ranks.keyword.push(chunk.gist.clone());
            }
            ranks.add_location(chunk);
        }
        seen.clear();
        // Prefer the strongest semantic location when there is no exact line match.
        let mut semantic = Ranks::default();
        for (_, chunk) in vector_hits {
            if seen.insert(&chunk.gist) {
                semantic.semantic.push(chunk.gist.clone());
                if semantic.semantic.len() > TOP_SEMANTIC_GISTS {
                    semantic.semantic.pop();
                    break;
                }
            }
            semantic.add_location(chunk);
        }
        ranks.semantic = semantic.semantic;
        for (id, locations) in semantic.locations {
            ranks.locations.insert(id, locations);
        }
        Ok(ranks)
    }
}

impl Ranks {
    fn add_location(&mut self, chunk: &Chunk) {
        let matches = self.locations.entry(chunk.gist.clone()).or_default();
        if matches.len() < super::MAX_LOCATIONS && !matches.contains(&chunk.location) {
            matches.push(chunk.location.clone());
        }
    }

    pub(in crate::gists) fn order(&self, literal: Vec<String>) -> HashMap<String, f64> {
        let mut scores = HashMap::new();
        let mut seen = HashSet::new();
        for (rank, id) in literal
            .into_iter()
            .chain(self.keyword.iter().cloned())
            .filter(|id| seen.insert(id.clone()))
            .enumerate()
        {
            *scores.entry(id).or_default() += 1.0 / (RRF_K + 1.0 + rank as f64);
        }
        for (rank, id) in self.semantic.iter().enumerate() {
            *scores.entry(id.clone()).or_default() += 1.0 / (RRF_K + 1.0 + rank as f64);
        }
        scores
    }
}

struct DraftSource {
    source: Source,
    title: String,
    description: String,
}

impl From<&gist::Model> for DraftSource {
    fn from(row: &gist::Model) -> Self {
        Self {
            source: Source::from(row),
            title: row.title.clone(),
            description: row.description.clone(),
        }
    }
}

fn drafts(git: &crate::git::GitStore, rows: Vec<DraftSource>) -> Result<Vec<Draft>> {
    let mut output = Vec::new();
    for row in rows {
        let revision = row
            .source
            .revision
            .as_deref()
            .context("search input has no revision")?;
        for (filename, content) in
            git.search_files(&row.source.id, revision, MAX_FILE_BYTES, MAX_TREE_BYTES)?
        {
            for (start, end, body) in split(&content) {
                ensure!(
                    output.len() < MAX_CHUNKS,
                    "semantic search corpus exceeds the chunk budget"
                );
                let input = format!(
                    "{}\n{}\n{}\n{}",
                    prefix(&row.title, 240),
                    prefix(&row.description, 400),
                    prefix(&filename, 240),
                    body
                );
                output.push(Draft {
                    source: row.source.clone(),
                    location: Match {
                        filename: filename.clone(),
                        line: Some(start),
                        end_line: Some(end),
                        preview: preview(
                            body.lines()
                                .find(|line| !line.trim().is_empty())
                                .unwrap_or_default(),
                            0,
                        ),
                    },
                    input,
                });
            }
        }
    }
    Ok(output)
}

fn split(text: &str) -> Vec<(usize, usize, String)> {
    let mut lines = text.lines().enumerate().peekable();
    let mut chunks = Vec::new();
    let mut body = String::new();
    let mut start = 1;
    let mut end = 1;
    let small = text.len() <= CHUNK_BYTES && text.lines().count() <= CHUNK_LINES;
    while let Some((index, line)) = lines.next() {
        let number = index + 1;
        if !body.is_empty()
            && (body.len() + line.len() + 1 > CHUNK_BYTES || number - start >= CHUNK_LINES)
        {
            chunks.push((start, end, std::mem::take(&mut body)));
        }
        if body.is_empty() {
            start = number;
        }
        end = number;
        let mut line = line;
        while line.len() >= CHUNK_BYTES {
            let part = prefix(line, CHUNK_BYTES);
            chunks.push((number, number, part.to_owned()));
            line = &line[part.len()..];
        }
        if !line.is_empty() || !body.is_empty() {
            body.push_str(line);
            if lines.peek().is_some() {
                body.push('\n');
            }
        }
        if !small && line.trim().is_empty() && !body.trim().is_empty() {
            chunks.push((start, end, std::mem::take(&mut body)));
        }
    }
    if !body.trim().is_empty() {
        chunks.push((start, end, body));
    }
    chunks
}

fn prefix(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes)]
}
