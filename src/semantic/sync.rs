//! Staleness detection and incremental indexing for semantic search.
//!
//! Detects changed files by comparing content hashes and re-indexes only what's needed.
//! Uses parallel file parsing for performance.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use blake3::Hasher;
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use rayon::prelude::*;

use crate::analyzers::complexity::analyze_symbols_complexity;
use crate::core::progress::is_tty;
use crate::core::{is_dot_h, Error, FileSet, HeaderLanguage, Result, SourceFile};
use crate::index::extract::extract_file;

use super::cache::{CachedSymbol, EmbeddingCache};
use super::chunking::{
    definition_ordinals, extract_chunks, format_chunk_text, searchable_symbols, Chunk,
};

/// Intermediate structure for a parsed chunk ready for caching.
struct ParsedChunk {
    file_path: String,
    symbol_name: String,
    symbol_type: String,
    parent_name: Option<String>,
    signature: String,
    definition_line: u32,
    definition_ordinal: u32,
    start_line: u32,
    end_line: u32,
    chunk_index: u32,
    total_chunks: u32,
    enriched_text: String,
    content_hash: String,
    cyclomatic_complexity: Option<u32>,
    cognitive_complexity: Option<u32>,
}

/// Result of parsing a single file.
struct ParsedFile {
    rel_path: String,
    file_hash: String,
    chunks: Vec<ParsedChunk>,
}

/// Sync manager for incremental indexing.
pub struct SyncManager<'a> {
    cache: &'a EmbeddingCache,
}

impl<'a> SyncManager<'a> {
    /// Create a new sync manager.
    pub fn new(cache: &'a EmbeddingCache) -> Self {
        Self { cache }
    }

    /// Sync the index with the current file set.
    /// Returns the number of files that were re-indexed.
    pub fn sync(&self, file_set: &FileSet, root_path: &Path) -> Result<SyncStats> {
        let stats = self.update(file_set, root_path)?;
        self.cache.record_index_run()?;
        Ok(stats)
    }

    fn update(&self, file_set: &FileSet, root_path: &Path) -> Result<SyncStats> {
        let mut stats = SyncStats::default();
        let show_progress = is_tty();

        // Get current files
        let current_files: HashSet<PathBuf> = file_set.files().iter().cloned().collect();

        // Get indexed files
        let indexed_files = self.cache.file_hashes()?;

        // Find files to remove (deleted or moved)
        for indexed_path in indexed_files.keys() {
            if !current_files.contains(Path::new(indexed_path)) {
                self.cache.remove_file(indexed_path)?;
                stats.removed += 1;
            }
        }

        // Check each current file for changes. A file that omen cannot read
        // counts as changed, and the parse then reports it.
        let mut files_to_index: Vec<_> = current_files
            .par_iter()
            .filter_map(|path| {
                let full_path = root_path.join(path);
                let indexed_hash = indexed_files.get(path.to_string_lossy().as_ref());
                let unchanged = hash_file(&full_path).is_ok_and(|hash| Some(&hash) == indexed_hash);
                (!unchanged).then_some(full_path)
            })
            .collect();

        // A set has a random order. A fixed order gives the same row order in
        // the cache in each run.
        files_to_index.sort();

        stats.checked = current_files.len();

        if files_to_index.is_empty() {
            return Ok(stats);
        }

        // Set up progress bars
        let multi = if show_progress {
            Some(MultiProgress::new())
        } else {
            None
        };

        let progress_style = ProgressStyle::default_bar()
            .template("{prefix:.bold} [{bar:30.cyan/blue}] {pos}/{len} {msg}")
            .expect("valid template")
            .progress_chars("#>-");

        // Phase 1: Parse all files in parallel and extract symbols
        let parse_bar = multi.as_ref().map(|m| {
            let bar = m.add(ProgressBar::new(files_to_index.len() as u64));
            bar.set_style(progress_style.clone());
            bar.set_prefix("Parsing");
            bar.set_message("files...");
            bar
        });

        let root = root_path.to_path_buf();
        let parse_counter = Arc::new(AtomicUsize::new(0));

        let mut parsed_files: Vec<_> = files_to_index
            .par_iter()
            .filter_map(|path| {
                let result = match parse_file(path, &root) {
                    Ok(parsed) => Some(parsed),
                    Err(e) => {
                        eprintln!("Warning: Failed to parse {}: {}", path.display(), e);
                        None
                    }
                };

                let count = parse_counter.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(ref bar) = parse_bar {
                    bar.set_position(count as u64);
                }

                result
            })
            .collect();

        if let Some(bar) = parse_bar {
            bar.finish_with_message("done");
        }

        // Collect all chunks
        let mut all_chunks: Vec<ParsedChunk> = Vec::new();
        for parsed_file in &mut parsed_files {
            all_chunks.append(&mut parsed_file.chunks);
        }
        let chunk_count = all_chunks.len();
        let transaction = self.cache.transaction()?;

        // Delete existing symbols for all files being re-indexed (must happen
        // before the empty check so that removed functions don't persist).
        for parsed_file in &parsed_files {
            transaction.delete_file_symbols(&parsed_file.rel_path)?;
        }

        if all_chunks.is_empty() {
            for parsed_file in &parsed_files {
                transaction.record_file_indexed(&parsed_file.rel_path, &parsed_file.file_hash)?;
                stats.indexed += 1;
            }
            transaction.commit()?;
            return Ok(stats);
        }

        // Phase 2: Write all chunks to cache
        let write_bar = multi.as_ref().map(|m| {
            let bar = m.add(ProgressBar::new(all_chunks.len() as u64));
            bar.set_style(progress_style);
            bar.set_prefix("Writing");
            bar.set_message("to cache...");
            bar
        });

        for (i, chunk) in all_chunks.into_iter().enumerate() {
            let cached_symbol = CachedSymbol {
                file_path: chunk.file_path,
                symbol_name: chunk.symbol_name,
                symbol_type: chunk.symbol_type,
                parent_name: chunk.parent_name,
                signature: chunk.signature,
                definition_line: chunk.definition_line,
                definition_ordinal: chunk.definition_ordinal,
                start_line: chunk.start_line,
                end_line: chunk.end_line,
                chunk_index: chunk.chunk_index,
                total_chunks: chunk.total_chunks,
                content_hash: chunk.content_hash,
                enriched_text: chunk.enriched_text,
                cyclomatic_complexity: chunk.cyclomatic_complexity,
                cognitive_complexity: chunk.cognitive_complexity,
            };
            transaction.upsert_symbol(&cached_symbol)?;

            if let Some(ref bar) = write_bar {
                bar.set_position((i + 1) as u64);
            }
        }

        if let Some(bar) = write_bar {
            bar.finish_with_message("done");
        }

        // Record all files as indexed
        for parsed_file in &parsed_files {
            transaction.record_file_indexed(&parsed_file.rel_path, &parsed_file.file_hash)?;
            stats.indexed += 1;
        }
        stats.symbols = chunk_count;
        transaction.commit()?;

        stats.errors = files_to_index.len() - parsed_files.len();

        Ok(stats)
    }
}

/// Parse a single file and extract chunks.
/// This is a free function to allow parallel execution with rayon.
fn parse_file(path: &Path, root_path: &Path) -> Result<ParsedFile> {
    let rel_path = path
        .strip_prefix(root_path)
        .unwrap_or(path)
        .to_string_lossy()
        .to_string();

    let file_hash = hash_file(path)?;

    let source_file = SourceFile::load(path)?;
    let parse_result = crate::index::headers::parse(
        &source_file.path,
        source_file.language,
        &source_file.content,
    )
    .ok_or_else(|| Error::UnsupportedLanguage {
        path: path.to_path_buf(),
    })?;
    let facts = extract_file(&parse_result, &rel_path);

    // Search results are only useful if the symbol has a name to search for.
    let functions = searchable_symbols(&facts);

    // Compute complexity per function. A chunk matches a function by name and
    // by the first line of the definition.
    let complexity_entries: HashMap<(String, u32, u32), (u32, u32)> = functions
        .iter()
        .zip(definition_ordinals(&functions))
        .zip(analyze_symbols_complexity(
            functions.iter().copied(),
            &parse_result,
        ))
        .map(|((func, ordinal), metrics)| {
            (
                (func.name.clone(), func.range.start_line, ordinal),
                (metrics.cyclomatic, metrics.cognitive),
            )
        })
        .collect();

    let chunks: Vec<Chunk> = extract_chunks(&parse_result.source, &facts, &rel_path);

    let parsed_chunks: Vec<ParsedChunk> = chunks
        .iter()
        .map(|chunk| {
            let enriched_text = format_chunk_text(chunk);
            let content_hash = hash_string(&enriched_text);

            // Look up the complexity of the definition of the chunk.
            let complexity = complexity_entries.get(&(
                chunk.symbol_name.clone(),
                chunk.definition_line,
                chunk.definition_ordinal,
            ));

            ParsedChunk {
                file_path: chunk.file_path.clone(),
                symbol_name: chunk.symbol_name.clone(),
                symbol_type: chunk.symbol_type.clone(),
                parent_name: chunk.parent_name.clone(),
                signature: chunk.signature.clone(),
                definition_line: chunk.definition_line,
                definition_ordinal: chunk.definition_ordinal,
                start_line: chunk.start_line,
                end_line: chunk.end_line,
                chunk_index: chunk.chunk_index,
                total_chunks: chunk.total_chunks,
                enriched_text,
                content_hash,
                cyclomatic_complexity: complexity.map(|(cyclomatic, _)| *cyclomatic),
                cognitive_complexity: complexity.map(|(_, cognitive)| *cognitive),
            }
        })
        .collect();

    Ok(ParsedFile {
        rel_path,
        file_hash,
        chunks: parsed_chunks,
    })
}

/// Statistics from a sync operation.
#[derive(Debug, Default, Clone)]
pub struct SyncStats {
    /// Number of files checked.
    pub checked: usize,
    /// Number of files indexed (new or changed).
    pub indexed: usize,
    /// Number of files removed from index.
    pub removed: usize,
    /// Number of symbols indexed.
    pub symbols: usize,
    /// Number of errors encountered.
    pub errors: usize,
}

/// Hash a file's contents. The hash of a `.h` file also has the language that
/// the configuration gives it, because the chunks of the file depend on it.
pub fn hash_file(path: &Path) -> Result<String> {
    let mut contents = std::fs::read(path)
        .map_err(|e| Error::analysis(format!("Failed to read {}: {}", path.display(), e)))?;
    let header_language = HeaderLanguage::of_process();
    if is_dot_h(path) && header_language != HeaderLanguage::Auto {
        contents.push(header_language as u8);
    }
    Ok(hash_bytes(&contents))
}

/// Hash a byte slice.
pub fn hash_bytes(data: &[u8]) -> String {
    let mut hasher = Hasher::new();
    hasher.update(data);
    hasher.finalize().to_hex().to_string()
}

/// Hash a string.
pub fn hash_string(s: &str) -> String {
    hash_bytes(s.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_file_extracts_chunks_with_complexity() {
        let temp = tempfile::tempdir().unwrap();
        let file_path = temp.path().join("test.rs");
        std::fs::write(
            &file_path,
            "fn simple() { return; }\nfn branchy(x: i32) { if x > 0 { if x > 10 { return; } } }\n",
        )
        .unwrap();

        let parsed = parse_file(&file_path, temp.path()).unwrap();
        assert!(
            !parsed.chunks.is_empty(),
            "should extract at least one chunk"
        );

        let simple = parsed
            .chunks
            .iter()
            .find(|c| c.symbol_name == "simple")
            .expect("should find 'simple' chunk");
        assert!(simple.cyclomatic_complexity.is_some());
        assert!(simple.cognitive_complexity.is_some());
        // simple() has no branches
        assert_eq!(simple.cyclomatic_complexity, Some(1));

        let branchy = parsed
            .chunks
            .iter()
            .find(|c| c.symbol_name == "branchy")
            .expect("should find 'branchy' chunk");
        assert!(branchy.cyclomatic_complexity.is_some());
        // branchy() has 2 if-branches -> cyclomatic >= 3
        assert!(branchy.cyclomatic_complexity.unwrap() >= 3);
    }

    #[test]
    fn test_parse_file_enriched_text_format() {
        let temp = tempfile::tempdir().unwrap();
        let file_path = temp.path().join("lib.rs");
        std::fs::write(&file_path, "fn hello() { println!(\"hi\"); }\n").unwrap();

        let parsed = parse_file(&file_path, temp.path()).unwrap();
        assert_eq!(parsed.chunks.len(), 1);

        let chunk = &parsed.chunks[0];
        assert_eq!(chunk.file_path, "lib.rs");
        assert_eq!(chunk.symbol_name, "hello");
        assert!(chunk.enriched_text.contains("[lib.rs]"));
        assert!(chunk.enriched_text.contains("hello"));
        assert!(!chunk.content_hash.is_empty());
    }

    #[test]
    fn test_hash_string_deterministic() {
        let hash1 = hash_string("hello world");
        let hash2 = hash_string("hello world");
        assert_eq!(hash1, hash2);
    }

    #[test]
    fn test_hash_string_different_inputs() {
        let hash1 = hash_string("hello");
        let hash2 = hash_string("world");
        assert_ne!(hash1, hash2);
    }

    #[test]
    fn test_hash_bytes() {
        let hash = hash_bytes(b"test data");
        assert!(!hash.is_empty());
        assert_eq!(hash.len(), 64);
    }

    #[test]
    fn test_sync_stats_default() {
        let stats = SyncStats::default();
        assert_eq!(stats.checked, 0);
        assert_eq!(stats.indexed, 0);
        assert_eq!(stats.removed, 0);
        assert_eq!(stats.symbols, 0);
        assert_eq!(stats.errors, 0);
    }

    #[test]
    fn test_sync_removes_deleted_files_from_index() {
        let temp = tempfile::tempdir().unwrap();
        let file_path = temp.path().join("to_delete.rs");
        std::fs::write(&file_path, "fn will_be_deleted() {}\n").unwrap();

        let config = crate::config::Config::default();
        let cache = EmbeddingCache::in_memory().unwrap();
        let sync = SyncManager::new(&cache);

        // First sync: file exists and gets indexed
        let file_set = FileSet::from_path(temp.path(), &config).unwrap();
        let stats1 = sync.sync(&file_set, temp.path()).unwrap();
        assert_eq!(stats1.checked, 1);
        assert_eq!(stats1.indexed, 1);

        // Delete the file
        std::fs::remove_file(&file_path).unwrap();

        // Second sync: file is gone, should be removed from index
        let file_set2 = FileSet::from_path(temp.path(), &config).unwrap();
        let stats2 = sync.sync(&file_set2, temp.path()).unwrap();
        assert_eq!(
            stats2.removed, 1,
            "deleted file should be removed from index"
        );
        assert_eq!(stats2.checked, 0, "no files remain to check");
    }

    #[test]
    fn test_sync_does_not_reindex_unchanged_files() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("stable.rs"), "fn stable_function() {}\n").unwrap();

        let config = crate::config::Config::default();
        let cache = EmbeddingCache::in_memory().unwrap();
        let sync = SyncManager::new(&cache);

        let file_set = FileSet::from_path(temp.path(), &config).unwrap();

        // First sync: indexes the file
        let stats1 = sync.sync(&file_set, temp.path()).unwrap();
        assert_eq!(stats1.indexed, 1);

        // Second sync with same content: should not re-index
        let file_set2 = FileSet::from_path(temp.path(), &config).unwrap();
        let stats2 = sync.sync(&file_set2, temp.path()).unwrap();
        assert_eq!(
            stats2.indexed, 0,
            "unchanged file should not be re-indexed on second sync"
        );
        assert_eq!(stats2.checked, 1);
        assert_eq!(stats2.removed, 0);
    }

    /// Omen 5.1.0 wrote the index version 1. The chunks of a file that did not
    /// change are different now, so its index is not valid.
    #[test]
    fn test_sync_builds_the_index_of_omen_5_1_again() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("search.db");
        std::fs::create_dir(temp.path().join("src")).unwrap();
        std::fs::write(
            temp.path().join("src/a.rb"),
            "def pick(a, b, c, d)\n  if (a && b) || c\n    d ? 1 : 2\n  end\nend\n",
        )
        .unwrap();
        let file_set = FileSet::from_path(temp.path(), &crate::config::Config::default()).unwrap();
        let sync = |cache: &EmbeddingCache| {
            let stats = SyncManager::new(cache)
                .sync(&file_set, temp.path())
                .unwrap();
            let symbols = cache.get_all_symbols().unwrap();
            (stats.indexed, symbols[0].cognitive_complexity)
        };
        assert_eq!(sync(&EmbeddingCache::open(&path).unwrap()), (1, Some(5)));

        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "UPDATE symbols SET cognitive_complexity = 1; \
                 UPDATE meta SET value = '1' WHERE key = 'index_version';",
            )
            .unwrap();
        assert_eq!(sync(&EmbeddingCache::open(&path).unwrap()), (1, Some(5)));
        assert_eq!(sync(&EmbeddingCache::open(&path).unwrap()), (0, Some(5)));
    }

    #[test]
    fn test_sync_reindexes_modified_files() {
        let temp = tempfile::tempdir().unwrap();
        let file_path = temp.path().join("modified.rs");
        std::fs::write(&file_path, "fn original() {}\n").unwrap();

        let config = crate::config::Config::default();
        let cache = EmbeddingCache::in_memory().unwrap();
        let sync = SyncManager::new(&cache);

        let file_set = FileSet::from_path(temp.path(), &config).unwrap();
        let stats1 = sync.sync(&file_set, temp.path()).unwrap();
        assert_eq!(stats1.indexed, 1);

        // Modify the file
        std::fs::write(&file_path, "fn original() {}\nfn added() {}\n").unwrap();

        let file_set2 = FileSet::from_path(temp.path(), &config).unwrap();
        let stats2 = sync.sync(&file_set2, temp.path()).unwrap();
        assert_eq!(stats2.indexed, 1, "modified file should be re-indexed");
    }

    #[test]
    fn test_sync_indexes_files_relative_to_root_path() {
        let temp = tempfile::tempdir().unwrap();
        let nested = temp.path().join("only_in_temp");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(
            nested.join("unique_semantic_sync_fixture.rs"),
            "fn indexed_symbol() {}\n",
        )
        .unwrap();

        let config = crate::config::Config::default();
        let file_set = FileSet::from_path(temp.path(), &config).unwrap();
        let cache = EmbeddingCache::in_memory().unwrap();
        let sync = SyncManager::new(&cache);

        let stats = sync.sync(&file_set, temp.path()).unwrap();

        assert_eq!(stats.checked, 1);
        assert_eq!(stats.indexed, 1);
        assert_eq!(stats.errors, 0);
        assert_eq!(cache.symbol_count().unwrap(), 1);

        let stats2 = sync.sync(&file_set, temp.path()).unwrap();
        assert_eq!(stats2.checked, 1);
        assert_eq!(stats2.indexed, 0);
        assert_eq!(stats2.removed, 0);
        assert_eq!(stats2.errors, 0);
        assert_eq!(cache.symbol_count().unwrap(), 1);
    }
}
