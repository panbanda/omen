//! Staleness detection and incremental indexing for semantic search.
//!
//! Detects changed files by comparing content hashes and re-indexes only what's needed.
//! Uses parallel file parsing for performance.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use blake3::Hasher;
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use rayon::prelude::*;

use crate::analyzers::complexity::analyze_symbols_complexity;
use crate::core::progress::is_tty;
use crate::core::{is_dot_h, Error, FileSet, HeaderLanguage, Result, SourceFile};
use crate::index::extract::extract_file;
use crate::index::test_code::{module_declarations, ModuleDeclaration};

use super::cache::{CachedSymbol, EmbeddingCache};
use super::chunking::{
    definition_ordinals, extract_chunks, format_chunk_text, searchable_symbols, type_chunks,
    FUNCTION_TYPE,
};

/// Result of parsing a single file.
struct ParsedFile {
    rel_path: String,
    file_hash: String,
    symbols: Vec<CachedSymbol>,
    /// The module declarations of a Rust file.
    modules: Vec<ModuleDeclaration>,
    syntax_error: bool,
}

/// The work that an update of an index has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingWork {
    /// The files that are new or different, and the files that omen could not
    /// read the last time.
    pub changed: usize,
    /// The files of the index that the project does not have now.
    pub removed: usize,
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
        self.sync_with_notice(file_set, root_path, &mut |_| {})
    }

    /// Syncs the index. `notice` gets the work before it starts, and only when
    /// the index is not up to date.
    pub fn sync_with_notice(
        &self,
        file_set: &FileSet,
        root_path: &Path,
        notice: &mut dyn FnMut(PendingWork),
    ) -> Result<SyncStats> {
        let stats = self.update(file_set, root_path, false, notice)?;
        self.cache.record_index_run()?;
        Ok(stats)
    }

    /// Reads each file again and replaces the full index in one transaction.
    /// A search of a different process sees the old index or the new index,
    /// and never a part of one.
    pub(crate) fn rebuild(&self, file_set: &FileSet, root_path: &Path) -> Result<SyncStats> {
        let stats = self.update(file_set, root_path, true, &mut |_| {})?;
        self.cache.record_index_run()?;
        Ok(stats)
    }

    fn update(
        &self,
        file_set: &FileSet,
        root_path: &Path,
        rebuild: bool,
        notice: &mut dyn FnMut(PendingWork),
    ) -> Result<SyncStats> {
        let mut stats = SyncStats::default();

        // Get current files
        let current_files: HashSet<PathBuf> = file_set.files().iter().cloned().collect();
        stats.checked = current_files.len();

        // Get indexed files
        let indexed_files = if rebuild {
            HashMap::new()
        } else {
            self.cache.file_hashes()?
        };

        // Find files to remove (deleted or moved)
        let removed: Vec<&String> = indexed_files
            .keys()
            .filter(|path| !current_files.contains(Path::new(path)))
            .collect();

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

        if !rebuild && removed.is_empty() && files_to_index.is_empty() {
            return Ok(stats);
        }
        notice(PendingWork {
            changed: files_to_index.len(),
            removed: removed.len(),
        });

        // Set up progress bars
        let multi = is_tty().then(MultiProgress::new);
        let bar_of = |length: usize, prefix: &'static str, message: &'static str| {
            multi.as_ref().map(|multi| {
                let bar = multi.add(ProgressBar::new(length as u64));
                bar.set_style(
                    ProgressStyle::default_bar()
                        .template("{prefix:.bold} [{bar:30.cyan/blue}] {pos}/{len} {msg}")
                        .expect("valid template")
                        .progress_chars("#>-"),
                );
                bar.set_prefix(prefix);
                bar.set_message(message);
                bar
            })
        };

        // Phase 1: Parse all files in parallel and extract symbols
        let parse_bar = bar_of(files_to_index.len(), "Parsing", "files...");
        let parsed_files: Vec<std::result::Result<ParsedFile, String>> = files_to_index
            .par_iter()
            .map(|path| {
                let parsed = parse_file(path, root_path).map_err(|e| {
                    eprintln!("Warning: Failed to parse {}: {}", path.display(), e);
                    relative_path(path, root_path)
                });
                if let Some(ref bar) = parse_bar {
                    bar.inc(1);
                }
                parsed
            })
            .collect();
        if let Some(bar) = parse_bar {
            bar.finish_with_message("done");
        }

        // Phase 2: Write all chunks to cache
        let chunk_count = parsed_files
            .iter()
            .flatten()
            .map(|file| file.symbols.len())
            .sum();
        let write_bar = bar_of(chunk_count, "Writing", "to cache...");
        let transaction = self.cache.write_transaction()?;
        if rebuild {
            transaction.clear()?;
        }
        for path in &removed {
            transaction.remove_file(path)?;
        }
        for parsed in &parsed_files {
            let file = match parsed {
                Ok(file) => file,
                Err(path) => {
                    // The old symbols of a file that omen cannot read now are
                    // not facts about the file.
                    transaction.remove_file(path)?;
                    stats.errors += 1;
                    continue;
                }
            };
            transaction.delete_file_symbols(&file.rel_path)?;
            for symbol in &file.symbols {
                transaction.upsert_symbol(symbol)?;
                if let Some(ref bar) = write_bar {
                    bar.inc(1);
                }
            }
            transaction.record_file_indexed(
                &file.rel_path,
                &file.file_hash,
                &file.modules,
                file.syntax_error,
            )?;
            stats.indexed += 1;
        }
        transaction.commit()?;
        if let Some(bar) = write_bar {
            bar.finish_with_message("done");
        }

        stats.removed = removed.len();
        stats.symbols = chunk_count;
        Ok(stats)
    }
}

fn relative_path(path: &Path, root_path: &Path) -> String {
    path.strip_prefix(root_path)
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

/// Parse a single file and extract chunks.
/// This is a free function to allow parallel execution with rayon.
fn parse_file(path: &Path, root_path: &Path) -> Result<ParsedFile> {
    let rel_path = relative_path(path, root_path);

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

    let symbols = extract_chunks(&parse_result.source, &facts, &rel_path)
        .into_iter()
        .chain(type_chunks(&parse_result.source, &facts, &rel_path))
        .map(|chunk| {
            let enriched_text = format_chunk_text(&chunk);

            // Look up the complexity of the definition of the chunk. A type
            // has no complexity, and it can have the name and the line of its
            // constructor.
            let complexity = (chunk.symbol_type == FUNCTION_TYPE)
                .then(|| {
                    complexity_entries.get(&(
                        chunk.symbol_name.clone(),
                        chunk.definition_line,
                        chunk.definition_ordinal,
                    ))
                })
                .flatten();

            CachedSymbol {
                content_hash: hash_string(&enriched_text),
                enriched_text,
                cyclomatic_complexity: complexity.map(|(cyclomatic, _)| *cyclomatic),
                cognitive_complexity: complexity.map(|(_, cognitive)| *cognitive),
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
                is_test: chunk.is_test,
            }
        })
        .collect();

    Ok(ParsedFile {
        modules: module_declarations(&facts),
        syntax_error: facts.syntax_error,
        rel_path,
        file_hash,
        symbols,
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
    use crate::semantic::search::SearchKind;

    /// The class and its constructor have one name and one line.
    #[test]
    fn a_type_does_not_get_the_complexity_of_its_constructor() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("A.java");
        std::fs::write(&path, "class A { A(int x) { if (x > 0) { x++; } } }\n").unwrap();
        let parsed = parse_file(&path, directory.path()).unwrap();
        let rows: Vec<(&str, Option<u32>)> = parsed
            .symbols
            .iter()
            .map(|symbol| (symbol.symbol_type.as_str(), symbol.cyclomatic_complexity))
            .collect();
        assert_eq!(rows, [("function", Some(2)), ("class", None)]);

        let cache = EmbeddingCache::in_memory().unwrap();
        for symbol in &parsed.symbols {
            cache.upsert_symbol(symbol).unwrap();
        }
        assert_eq!(cache.symbols_of(SearchKind::Function).unwrap().len(), 1);
        assert_eq!(cache.symbols_of(SearchKind::Type).unwrap().len(), 1);
    }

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
            !parsed.symbols.is_empty(),
            "should extract at least one chunk"
        );

        let simple = parsed
            .symbols
            .iter()
            .find(|c| c.symbol_name == "simple")
            .expect("should find 'simple' chunk");
        assert!(simple.cyclomatic_complexity.is_some());
        assert!(simple.cognitive_complexity.is_some());
        // simple() has no branches
        assert_eq!(simple.cyclomatic_complexity, Some(1));

        let branchy = parsed
            .symbols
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
        assert_eq!(parsed.symbols.len(), 1);

        let chunk = &parsed.symbols[0];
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
