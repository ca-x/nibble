mod embedding;
pub(crate) mod models;
mod native;
mod semantic;

pub(crate) use embedding::Download;
pub(crate) use embedding::{
    EMBEDDING_PROVIDERS, EmbeddingConfig, KEYLESS_PROVIDERS, supports_embeddings,
};
pub(super) use semantic::Status;

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{Arc, Mutex},
};

use hawdb_search::{SearchDocument, SearchIndex, SearchMode};
use sea_orm::FromQueryResult;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::db::gist;

// Larger result sets still use the authoritative SQL projection. This only bounds the cache.
const MAX_INDEX_ROWS: usize = 512;
const MAX_INDEX_BYTES: usize = 256 * 1024;
const MAX_LOCATIONS: usize = 8;

#[derive(Default)]
pub(crate) struct Search {
    public: Mutex<Option<Projection>>,
    account: Mutex<Option<Projection>>,
    // Swapped as a whole on reconfiguration so projections never mix models.
    semantic: std::sync::RwLock<Option<Arc<semantic::Semantic>>>,
}

struct Projection {
    account: Option<String>,
    source: [u8; 32],
    index: SearchIndex,
}

#[derive(Clone)]
pub(super) struct Query {
    text: String,
    terms: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Match {
    filename: String,
    line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_line: Option<usize>,
    preview: String,
}

#[derive(Clone, PartialEq, Eq, FromQueryResult)]
pub(super) struct Source {
    pub(super) id: String,
    owner_id: String,
    updated_at: String,
    revision: Option<String>,
    visibility: String,
    archived: bool,
    expires_at: Option<String>,
    pub(super) topics: serde_json::Value,
}

impl From<&gist::Model> for Source {
    fn from(row: &gist::Model) -> Self {
        Self {
            id: row.id.clone(),
            owner_id: row.owner_id.clone(),
            updated_at: row.updated_at.clone(),
            revision: row.revision.clone(),
            visibility: row.visibility.clone(),
            archived: row.archived,
            expires_at: row.expires_at.clone(),
            topics: row.topics.clone(),
        }
    }
}

impl Search {
    pub(crate) fn new(config: Option<EmbeddingConfig>) -> anyhow::Result<Self> {
        let search = Self::default();
        search.reconfigure(config)?;
        Ok(search)
    }

    /// Replaces the semantic backend; `None` falls back to keyword search.
    pub(crate) fn reconfigure(&self, config: Option<EmbeddingConfig>) -> anyhow::Result<()> {
        let semantic = config
            .map(embedding::Embeddings::new)
            .transpose()?
            .map(semantic::Semantic::new)
            .map(Arc::new);
        let previous = std::mem::replace(
            &mut *self
                .semantic
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            semantic,
        );
        if previous.is_some() {
            native::evict();
        }
        Ok(())
    }

    fn semantic(&self) -> Option<Arc<semantic::Semantic>> {
        self.semantic
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Local model download progress, if the active backend is a built-in model.
    pub(crate) fn download(&self) -> Option<embedding::Download> {
        self.semantic().map(|semantic| semantic.download())
    }

    pub(crate) async fn ensure_active_model_installed(&self) -> anyhow::Result<()> {
        let Some(semantic) = self.semantic() else {
            return Ok(());
        };
        semantic.ensure_installed().await
    }

    pub(super) async fn rank(
        &self,
        app: &crate::App,
        account: Option<&str>,
        rows: &[gist::Model],
        query: &Query,
    ) -> (Status, semantic::Ranks) {
        if let Some(semantic) = self.semantic() {
            semantic.rank(app, account, rows, query).await
        } else {
            (Status::Keyword, semantic::Ranks::default())
        }
    }

    pub(super) fn filter(
        &self,
        account: Option<&str>,
        rows: Vec<gist::Model>,
        query: &Query,
    ) -> Vec<gist::Model> {
        let candidates = self.candidates(account, &rows, query);
        rows.into_iter()
            .filter(|row| candidates.as_ref().is_none_or(|ids| ids.contains(&row.id)))
            .filter(|row| query.matches(row))
            .collect()
    }

    pub(super) fn literal_ids(
        &self,
        account: Option<&str>,
        rows: &[gist::Model],
        query: &Query,
    ) -> Vec<String> {
        let candidates = self.candidates(account, rows, query);
        rows.iter()
            .filter(|row| candidates.as_ref().is_none_or(|ids| ids.contains(&row.id)))
            .filter(|row| query.matches(row))
            .map(|row| row.id.clone())
            .collect()
    }

    fn candidates(
        &self,
        account: Option<&str>,
        rows: &[gist::Model],
        query: &Query,
    ) -> Option<HashSet<String>> {
        // One mandatory trigram gives a complete candidate set even for symbol-heavy code.
        // Literal verification checks the entire query, including terms shorter than three chars.
        let token = query.terms.iter().find_map(|term| trigrams(term).next())?;
        if rows.is_empty() {
            return Some(HashSet::new());
        }
        if rows.len() > MAX_INDEX_ROWS
            || rows.iter().map(document_bytes).sum::<usize>() > MAX_INDEX_BYTES
        {
            return None;
        }
        let source = fingerprint(rows);
        let slot = if account.is_some() {
            &self.account
        } else {
            &self.public
        };
        let mut cached = slot.lock().ok()?;
        if !cached.as_ref().is_some_and(|projection| {
            projection.account.as_deref() == account && projection.source == source
        }) {
            let index = build(rows).ok()?;
            *cached = Some(Projection {
                account: account.map(str::to_owned),
                source,
                index,
            });
        }
        let report = cached
            .as_ref()?
            .index
            .search_with_report(&token, None, SearchMode::Text, rows.len())
            .ok()?;
        if report.truncated || report.total_hits != report.hits.len() {
            return None;
        }
        Some(report.hits.into_iter().map(|hit| hit.id).collect())
    }
}

impl Query {
    pub(super) fn new(text: &str) -> Self {
        Self {
            text: text.trim().to_owned(),
            terms: text
                .to_lowercase()
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    pub(super) fn matches(&self, row: &gist::Model) -> bool {
        let fields = fields(row).map(str::to_lowercase);
        self.terms
            .iter()
            .all(|term| fields.iter().any(|field| field.contains(term)))
    }

    fn first_match(&self, text: &str) -> Option<usize> {
        self.terms.iter().filter_map(|term| text.find(term)).min()
    }

    pub(super) fn locations(
        &self,
        files: &BTreeMap<String, String>,
        binary: &[String],
    ) -> Vec<Match> {
        let mut matches = Vec::new();
        let mut additional = Vec::new();
        for (filename, content) in files {
            let mut locations = content.lines().enumerate().filter_map(|(line, source)| {
                let lowered = source.to_lowercase();
                let offset = self.first_match(&lowered)?;
                Some(Match {
                    filename: filename.clone(),
                    line: Some(line + 1),
                    end_line: None,
                    preview: preview(source, lowered[..offset].chars().count()),
                })
            });
            if let Some(first) = locations.next() {
                matches.push(first);
                additional.extend(locations.take(MAX_LOCATIONS - additional.len()));
            } else if self.first_match(&filename.to_lowercase()).is_some() {
                matches.push(Match {
                    filename: filename.clone(),
                    line: None,
                    end_line: None,
                    preview: String::new(),
                });
            }
            if matches.len() == MAX_LOCATIONS {
                return matches;
            }
        }
        matches.extend(
            binary
                .iter()
                .filter(|name| self.first_match(&name.to_lowercase()).is_some())
                .take(MAX_LOCATIONS - matches.len())
                .map(|filename| Match {
                    filename: filename.clone(),
                    line: None,
                    end_line: None,
                    preview: String::new(),
                }),
        );
        matches.extend(additional.into_iter().take(MAX_LOCATIONS - matches.len()));
        matches
    }
}

fn fields(row: &gist::Model) -> [&str; 3] {
    [&row.title, &row.description, &row.search_text]
}

fn document_bytes(row: &gist::Model) -> usize {
    fields(row).iter().map(|field| field.len()).sum()
}

fn fingerprint<'a>(rows: impl IntoIterator<Item = &'a gist::Model>) -> [u8; 32] {
    let mut ordered = rows.into_iter().collect::<Vec<_>>();
    ordered.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    let mut hash = Sha256::new();
    for row in ordered {
        for field in [
            row.id.as_str(),
            row.updated_at.as_str(),
            row.owner_id.as_str(),
            row.visibility.as_str(),
            row.revision.as_deref().unwrap_or(""),
            row.expires_at.as_deref().unwrap_or(""),
            if row.archived { "archived" } else { "active" },
            &row.topics.to_string(),
        ]
        .into_iter()
        .chain(fields(row))
        {
            hash.update((field.len() as u64).to_le_bytes());
            hash.update(field);
        }
    }
    hash.finalize().into()
}

fn build(rows: &[gist::Model]) -> anyhow::Result<SearchIndex> {
    let mut index = SearchIndex::in_memory();
    for row in rows {
        let mut grams = BTreeSet::new();
        for field in fields(row) {
            grams.extend(trigrams(&field.to_lowercase()));
        }
        index.upsert(SearchDocument {
            id: row.id.clone(),
            title: String::new(),
            content: grams.into_iter().collect::<Vec<_>>().join(" "),
            embedding: None,
            metadata: BTreeMap::new(),
        })?;
    }
    Ok(index)
}

fn trigrams(text: &str) -> impl Iterator<Item = String> + '_ {
    text.chars()
        .zip(text.chars().skip(1))
        .zip(text.chars().skip(2))
        .map(|((a, b), c)| {
            let mut token = String::with_capacity(19);
            // Use a fixed-width alphabetic encoding. The analyzer splits numeric runs.
            token.push('x');
            for character in [a, b, c] {
                let codepoint = u32::from(character);
                for digit in (0..6).rev() {
                    token.push((b'a' + ((codepoint >> (digit * 4)) & 0xf) as u8) as char);
                }
            }
            token
        })
}

fn preview(source: &str, offset: usize) -> String {
    let start = offset
        .saturating_sub(35)
        .min(source.chars().count().saturating_sub(1));
    let mut chars = source.chars().skip(start);
    let snippet = chars.by_ref().take(150).collect::<String>();
    let prefix = if start == 0 { "" } else { "…" };
    let suffix = if chars.next().is_none() { "" } else { "…" };
    format!("{prefix}{snippet}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(id: &str, source: &str) -> gist::Model {
        gist::Model {
            id: id.into(),
            owner_id: "owner".into(),
            visibility: "public".into(),
            title: String::new(),
            description: String::new(),
            topics: serde_json::json!([]),
            archived: false,
            history_enabled: true,
            fork_of: None,
            revision: Some("sha".into()),
            file_count: 1,
            preview_filename: String::new(),
            preview: String::new(),
            search_text: source.into(),
            created_at: String::new(),
            updated_at: String::new(),
            expires_at: None,
            deleted_at: None,
            pending: None,
        }
    }

    #[test]
    fn hawdb_preserves_literal_recall_and_does_not_reuse_another_corpus() {
        let search = Search::default();
        let rows = vec![
            document("one", "片段代码\nMONkey contains C++"),
            document("two", "Unrelated"),
        ];
        for term in ["mon", "片段代", "C++"] {
            let query = Query::new(term);
            assert_eq!(
                search.candidates(None, &rows, &query),
                Some(HashSet::from(["one".into()])),
                "unexpected candidates for {term:?}"
            );
        }
        let query = Query::new("MON ++");
        assert_eq!(search.filter(None, rows.clone(), &query)[0].id, "one");
        let query = Query::new("++");
        assert!(search.candidates(None, &rows, &query).is_none());
        assert_eq!(search.filter(None, rows.clone(), &query)[0].id, "one");

        let query = Query::new("mon");
        assert!(
            search
                .filter(Some("first owner"), rows, &query)
                .iter()
                .any(|row| row.id == "one")
        );
        let replacement = vec![document("three", "September")];
        assert!(
            search
                .filter(Some("second owner"), replacement.clone(), &query)
                .is_empty()
        );
        assert!(search.filter(None, replacement, &query).is_empty());
    }
}
