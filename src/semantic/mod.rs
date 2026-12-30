//! Semantic search module for natural language code queries.
//!
//! Uses TF-IDF with sublinear TF and bigram tokenization for fast, accurate code search.
//! No external model download required -- pure Rust implementation.
//!
//! # Architecture
//!
//! - **tfidf**: TF-IDF engine (vocabulary, IDF, sparse vector search)
//! - **chunking**: AST-aware chunking of long functions at statement boundaries, and the documents of types
//! - **embed**: Text formatting for enriched symbol representation
//! - **cache**: SQLite storage for symbols and staleness tracking
//! - **sync**: Incremental indexing and staleness detection
//! - **search**: Query engine wrapping TF-IDF over cached symbols
//! - **multi_repo**: The projects of one search, and the fitted engines that a server keeps

pub mod cache;
pub mod chunking;
pub mod multi_repo;
pub mod search;
pub mod sync;
pub mod tfidf;
pub mod tokenize;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::core::{FileSet, NotAnalyzed, Result};

pub use cache::EmbeddingCache;
pub use search::{SearchEngine, SearchFilters, SearchKind, SearchOutput, SearchResult};
pub use sync::{PendingWork, SyncManager, SyncStats};
pub use tfidf::TfidfEngine;

/// Configuration for semantic search.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchConfig {
    /// Path to the cache database (default: .omen/search.db)
    pub cache_path: Option<PathBuf>,
    /// Maximum number of results to return
    pub max_results: usize,
    /// Minimum similarity score (0-1). A symbol that has no term of the query has score 0 and is never a result.
    pub min_score: f32,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            cache_path: None,
            max_results: 20,
            min_score: 0.0,
        }
    }
}

/// High-level semantic search interface.
pub struct SemanticSearch {
    cache: EmbeddingCache,
    root_path: PathBuf,
    config: SearchConfig,
}

/// The file of the index. The function makes its directory if it can.
fn cache_file(config: &SearchConfig, root_path: &Path) -> PathBuf {
    let file = config
        .cache_path
        .clone()
        .unwrap_or_else(|| root_path.join(".omen").join("search.db"));
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    file
}

impl SemanticSearch {
    /// Create a new semantic search instance.
    pub fn new(config: &SearchConfig, root_path: impl AsRef<Path>) -> Result<Self> {
        let root_path = root_path.as_ref().to_path_buf();
        let cache = EmbeddingCache::open(&cache_file(config, &root_path))?;
        Ok(Self {
            cache,
            root_path,
            config: config.clone(),
        })
    }

    /// Builds the full index again. The old index stays until the new one is
    /// complete, thus a search at the same time is correct. Only a file that
    /// SQLite cannot read is deleted.
    pub fn rebuild(
        config: &SearchConfig,
        root_path: impl AsRef<Path>,
        files: &FileSet,
    ) -> Result<(Self, SyncStats)> {
        let root_path = root_path.as_ref();
        let cache_file = cache_file(config, root_path);
        let build = || {
            let search = Self {
                cache: EmbeddingCache::connect(&cache_file)?,
                root_path: root_path.to_path_buf(),
                config: config.clone(),
            };
            let stats = SyncManager::new(&search.cache).rebuild(files, root_path)?;
            Ok((search, stats))
        };
        match build() {
            Err(_) if cache::is_damaged(&cache_file) => {
                eprintln!("Removed the damaged index: {}", cache_file.display());
                cache::delete_files(&cache_file)?;
                build()
            }
            built => built,
        }
    }

    /// An index that is only in memory. It is empty before the first run of
    /// [`Self::index`].
    pub fn in_memory(config: &SearchConfig, root_path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            cache: EmbeddingCache::in_memory()?,
            root_path: root_path.as_ref().to_path_buf(),
            config: config.clone(),
        })
    }

    /// Index the repository (or update the index).
    pub fn index(&self, file_config: &Config) -> Result<SyncStats> {
        let files = FileSet::from_path(&self.root_path, file_config)?;
        self.index_files(&files, &mut |_| {})
    }

    /// Updates the index with the files of the project. `notice` gets the work
    /// before it starts, and only when the index is not up to date.
    pub fn index_files(
        &self,
        files: &FileSet,
        notice: &mut dyn FnMut(PendingWork),
    ) -> Result<SyncStats> {
        SyncManager::new(&self.cache).sync_with_notice(files, &self.root_path, notice)
    }

    /// The files that the index does not have, or whose tree has a syntax
    /// error. `files` made the index. `name` gives the name of a file in the
    /// block, and only the files with a name that `accepts` accepts are there.
    pub fn not_analyzed(
        &self,
        files: &FileSet,
        name: impl Fn(&str) -> String,
        accepts: impl Fn(&str) -> bool,
    ) -> Result<NotAnalyzed> {
        let syntax_errors: Vec<String> = self
            .cache
            .syntax_errors()?
            .iter()
            .map(|file| name(file))
            .filter(|file| accepts(file))
            .collect();
        let files = files.retain(|file| accepts(&name(&file.to_string_lossy())));
        Ok(NotAnalyzed::of_files(&files, &syntax_errors))
    }

    /// Search for symbols matching the query.
    pub fn search(&self, query: &str, top_k: Option<usize>) -> Result<SearchOutput> {
        let filters = SearchFilters {
            min_score: self.config.min_score,
            ..SearchFilters::default()
        };
        self.search_filtered(query, top_k, &filters)
    }

    /// Search with combined filters.
    pub fn search_filtered(
        &self,
        query: &str,
        top_k: Option<usize>,
        filters: &SearchFilters,
    ) -> Result<SearchOutput> {
        self.output(query, top_k, filters, |_| true)
    }

    /// Search within specific files.
    pub fn search_in_files(
        &self,
        query: &str,
        file_paths: &[&str],
        top_k: Option<usize>,
    ) -> Result<SearchOutput> {
        self.output(query, top_k, &SearchFilters::default(), |file| {
            file_paths.contains(&file)
        })
    }

    fn output(
        &self,
        query: &str,
        top_k: Option<usize>,
        filters: &SearchFilters,
        accepts_file: impl Fn(&str) -> bool,
    ) -> Result<SearchOutput> {
        let found = SearchEngine::new(&self.cache).find(query, filters, accepts_file)?;
        let count = top_k.unwrap_or(self.config.max_results);
        Ok(SearchOutput::new(
            query,
            &self.root_path,
            filters.kind,
            found,
            count,
        ))
    }

    /// True if an index run read the project. The index of a project without
    /// source files is empty.
    pub fn has_index(&self) -> Result<bool> {
        self.cache.has_index()
    }

    /// Get the number of indexed symbols.
    pub fn symbol_count(&self) -> Result<usize> {
        self.cache.symbol_count()
    }

    /// Get the root path.
    pub fn root_path(&self) -> &Path {
        &self.root_path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_search_config_default() {
        let config = SearchConfig::default();
        assert_eq!(config.max_results, 20);
        assert_eq!(config.min_score, 0.0);
        assert!(config.cache_path.is_none());
    }

    #[test]
    fn test_search_config_serialization() {
        let config = SearchConfig {
            cache_path: Some(PathBuf::from("/tmp/search.db")),
            max_results: 10,
            min_score: 0.5,
        };

        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains("10"));
        assert!(json.contains("0.5"));

        let deserialized: SearchConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.max_results, 10);
    }

    #[test]
    fn test_semantic_search_search_filtered() {
        use crate::semantic::cache::CachedSymbol;

        let temp = tempfile::tempdir().unwrap();
        let cache_path = temp.path().join("search.db");
        let config = SearchConfig {
            cache_path: Some(cache_path.clone()),
            max_results: 20,
            min_score: 0.0,
        };
        let search = SemanticSearch::new(&config, temp.path()).unwrap();

        // Manually insert symbols with different complexities
        let cache = cache::EmbeddingCache::open(&cache_path).unwrap();
        cache
            .upsert_symbol(&CachedSymbol {
                file_path: "src/a.rs".to_string(),
                symbol_name: "low_complexity".to_string(),
                symbol_type: "function".to_string(),
                is_test: false,
                parent_name: None,
                signature: "fn low_complexity()".to_string(),
                start_line: 1,
                end_line: 5,
                chunk_index: 0,
                definition_line: 0,
                definition_ordinal: 0,
                total_chunks: 1,
                content_hash: "h1".to_string(),
                enriched_text: "[src/a.rs] low_complexity\nfn low_complexity() { return }"
                    .to_string(),
                cyclomatic_complexity: Some(1),
                cognitive_complexity: Some(0),
            })
            .unwrap();
        cache
            .upsert_symbol(&CachedSymbol {
                file_path: "src/b.rs".to_string(),
                symbol_name: "high_complexity".to_string(),
                symbol_type: "function".to_string(),
                is_test: false,
                parent_name: None,
                signature: "fn high_complexity()".to_string(),
                start_line: 1,
                end_line: 50,
                chunk_index: 0,
                definition_line: 0,
                definition_ordinal: 0,
                total_chunks: 1,
                content_hash: "h2".to_string(),
                enriched_text: "[src/b.rs] high_complexity\nfn high_complexity() { return }"
                    .to_string(),
                cyclomatic_complexity: Some(20),
                cognitive_complexity: Some(25),
            })
            .unwrap();

        // Without filter: both appear
        let all = search.search("return", Some(10)).unwrap();
        assert_eq!(all.results.len(), 2);

        // With max_complexity=5: only low_complexity
        let filters = SearchFilters {
            min_score: 0.0,
            max_complexity: Some(5),
            ..SearchFilters::default()
        };
        let filtered = search
            .search_filtered("return", Some(10), &filters)
            .unwrap();
        assert_eq!(filtered.results.len(), 1);
        assert_eq!(filtered.results[0].symbol_name, "low_complexity");
    }
}
