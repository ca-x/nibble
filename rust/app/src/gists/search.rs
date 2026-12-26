mod embedding;
pub(crate) mod models;
mod native;
mod semantic;

pub(crate) use embedding::Download;
pub(crate) use embedding::{
    EMBEDDING_PROVIDERS, EmbeddingConfig, KEYLESS_PROVIDERS, supports_embeddings,
};
pub(super) use semantic::Status;

use std::{collections::BTreeMap, sync::Arc};

use sea_orm::FromQueryResult;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::db::gist;

const MAX_LOCATIONS: usize = 8;

#[derive(Default)]
pub(crate) struct Search {
    // Swapped as a whole on reconfiguration so projections never mix models.
    semantic: std::sync::RwLock<Option<Arc<semantic::Semantic>>>,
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
        self.locations_in(
            files
                .iter()
                .map(|(name, text)| (name.as_str(), text.as_str()))
                .chain(binary.iter().map(|name| (name.as_str(), ""))),
        )
    }

    // projection() writes name + LF + contents + LF. A UTF-8 boundary can
    // leave up to three bytes unused even when contents were truncated.
    pub(super) fn projected_locations(&self, row: &gist::Model) -> Option<Vec<Match>> {
        if row.file_count != 1 || row.search_text.len() + 4 >= super::SEARCH_BYTES {
            return None;
        }
        let name = row.preview_filename.as_str();
        let content = row
            .search_text
            .strip_prefix(name)?
            .strip_prefix('\n')?
            .strip_suffix('\n')?;
        Some(self.locations_in([(name, content)]))
    }

    fn locations_in<'a>(&self, files: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<Match> {
        let mut matches = Vec::new();
        let mut additional = Vec::new();
        for (filename, content) in files {
            let mut locations = content.lines().enumerate().filter_map(|(line, source)| {
                let lowered = source.to_lowercase();
                let offset = self.first_match(&lowered)?;
                Some(Match {
                    filename: filename.to_owned(),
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
                    filename: filename.to_owned(),
                    line: None,
                    end_line: None,
                    preview: String::new(),
                });
            }
            if matches.len() == MAX_LOCATIONS {
                return matches;
            }
        }
        matches.extend(additional.into_iter().take(MAX_LOCATIONS - matches.len()));
        matches
    }
}

fn fields(row: &gist::Model) -> [&str; 3] {
    [&row.title, &row.description, &row.search_text]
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
    fn literal_search_verifies_all_terms_against_the_current_corpus() {
        let row = document("one", "片段代码\nMONkey contains C++");
        for term in ["mon", "片段代", "C++", "MON ++", "++"] {
            let query = Query::new(term);
            assert!(query.matches(&row), "{term}");
            assert!(!query.matches(&document("two", "September")));
        }
        assert!(!Query::new("MON missing").matches(&row));
    }

    #[test]
    fn complete_projection_matches_git_including_filename_only_hits() {
        let query = Query::new("config");
        for content in ["", "\r\nCONFIG\r\n\r\n", "配置 config\nconfig\n", "config"] {
            let mut row = document("one", &format!("config.rs\n{content}\n"));
            row.preview_filename = "config.rs".into();
            let files = BTreeMap::from([("config.rs".into(), content.into())]);
            let matches = query.projected_locations(&row).unwrap();
            assert_eq!(matches, query.locations(&files, &[]));
            if content.is_empty() {
                assert_eq!(
                    matches,
                    query.locations(&BTreeMap::new(), &["config.rs".into()])
                );
            }
            row.file_count = 2;
            assert!(query.projected_locations(&row).is_none());
        }
        let mut row = document("one", "a\nconfig");
        row.preview_filename = "a".into();
        assert!(query.projected_locations(&row).is_none());
        row.search_text = format!("a\n{}\n", "x".repeat(super::super::SEARCH_BYTES - 6));
        assert!(query.projected_locations(&row).is_none());
    }
}
