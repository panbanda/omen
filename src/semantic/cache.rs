//! SQLite cache for symbol metadata and enriched text.
//!
//! Stores symbols keyed by (file_path, symbol_name, content_hash) for efficient
//! retrieval and staleness detection.

use std::collections::HashSet;
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::core::{Error, Result};
use crate::index::test_code::{test_module_files, ModuleDeclaration, ModuleFile};

use super::search::SearchKind;

/// SQLite cache for semantic search symbols.
pub struct EmbeddingCache {
    conn: Connection,
}

const UPSERT_SYMBOL_SQL: &str = r#"
    INSERT INTO symbols (file_path, symbol_name, symbol_type, parent_name, signature, start_line, end_line, chunk_index, total_chunks, content_hash, enriched_text, cyclomatic_complexity, cognitive_complexity, definition_line, definition_ordinal, is_test)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
    ON CONFLICT(file_path, symbol_name, symbol_type, definition_line, definition_ordinal, chunk_index) DO UPDATE SET
        symbol_type = excluded.symbol_type,
        parent_name = excluded.parent_name,
        signature = excluded.signature,
        start_line = excluded.start_line,
        end_line = excluded.end_line,
        total_chunks = excluded.total_chunks,
        content_hash = excluded.content_hash,
        enriched_text = excluded.enriched_text,
        cyclomatic_complexity = excluded.cyclomatic_complexity,
        cognitive_complexity = excluded.cognitive_complexity,
        is_test = excluded.is_test,
        created_at = CURRENT_TIMESTAMP
"#;

/// Change this value when the tables change, or when the chunks that omen
/// makes for one source file change. A cache of a different version then has
/// rows that are not valid for files that did not change, so omen makes the
/// tables again and builds the index again.
const INDEX_VERSION: u32 = 5;

const SCHEMA_SQL: &str = r#"
    CREATE TABLE IF NOT EXISTS symbols (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        file_path TEXT NOT NULL,
        symbol_name TEXT NOT NULL,
        symbol_type TEXT NOT NULL,
        parent_name TEXT,
        signature TEXT NOT NULL,
        start_line INTEGER NOT NULL,
        end_line INTEGER NOT NULL,
        chunk_index INTEGER NOT NULL DEFAULT 0,
        total_chunks INTEGER NOT NULL DEFAULT 1,
        content_hash TEXT NOT NULL,
        enriched_text TEXT NOT NULL,
        cyclomatic_complexity INTEGER,
        cognitive_complexity INTEGER,
        definition_line INTEGER NOT NULL,
        definition_ordinal INTEGER NOT NULL DEFAULT 0,
        is_test INTEGER NOT NULL,
        created_at TEXT DEFAULT CURRENT_TIMESTAMP,
        UNIQUE(file_path, symbol_name, symbol_type, definition_line, definition_ordinal, chunk_index)
    );

    CREATE INDEX IF NOT EXISTS idx_symbols_file_path ON symbols(file_path);
    CREATE INDEX IF NOT EXISTS idx_symbols_content_hash ON symbols(content_hash);

    CREATE TABLE IF NOT EXISTS files (
        file_path TEXT PRIMARY KEY,
        file_hash TEXT NOT NULL,
        modules TEXT NOT NULL,
        syntax_error INTEGER NOT NULL,
        indexed_at TEXT DEFAULT CURRENT_TIMESTAMP
    );

    CREATE TABLE IF NOT EXISTS meta (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
"#;

const RECORD_FILE_SQL: &str = r#"
    INSERT INTO files (file_path, file_hash, modules, syntax_error)
    VALUES (?1, ?2, ?3, ?4)
    ON CONFLICT(file_path) DO UPDATE SET
        file_hash = excluded.file_hash,
        modules = excluded.modules,
        syntax_error = excluded.syntax_error,
        indexed_at = CURRENT_TIMESTAMP
"#;

fn upsert_symbol_on(conn: &Connection, symbol: &CachedSymbol) -> Result<()> {
    conn.prepare_cached(UPSERT_SYMBOL_SQL)
        .and_then(|mut stmt| {
            stmt.execute(params![
                symbol.file_path,
                symbol.symbol_name,
                symbol.symbol_type,
                symbol.parent_name,
                symbol.signature,
                symbol.start_line,
                symbol.end_line,
                symbol.chunk_index,
                symbol.total_chunks,
                symbol.content_hash,
                symbol.enriched_text,
                symbol.cyclomatic_complexity,
                symbol.cognitive_complexity,
                symbol.definition_line,
                symbol.definition_ordinal,
                symbol.is_test,
            ])
        })
        .map_err(|e| Error::analysis(format!("Failed to upsert symbol: {e}")))?;
    Ok(())
}

fn delete_file_symbols_on(conn: &Connection, file_path: &str) -> Result<()> {
    conn.prepare_cached("DELETE FROM symbols WHERE file_path = ?1")
        .and_then(|mut stmt| stmt.execute(params![file_path]))
        .map_err(|e| Error::analysis(format!("Failed to delete symbols: {e}")))?;
    Ok(())
}

fn remove_file_on(conn: &Connection, file_path: &str) -> Result<()> {
    conn.prepare_cached("DELETE FROM files WHERE file_path = ?1")
        .and_then(|mut stmt| stmt.execute(params![file_path]))
        .map_err(|e| Error::analysis(format!("Failed to remove file: {e}")))?;
    delete_file_symbols_on(conn, file_path)
}

fn record_file_indexed_on(
    conn: &Connection,
    file_path: &str,
    file_hash: &str,
    modules: &[ModuleDeclaration],
    syntax_error: bool,
) -> Result<()> {
    let modules = serde_json::to_string(modules)?;
    conn.prepare_cached(RECORD_FILE_SQL)
        .and_then(|mut stmt| stmt.execute(params![file_path, file_hash, modules, syntax_error]))
        .map_err(|e| Error::analysis(format!("Failed to record file indexed: {e}")))?;
    Ok(())
}

fn drop_tables_on(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DROP TABLE IF EXISTS symbols; DROP TABLE IF EXISTS files; DROP TABLE IF EXISTS meta;",
    )
    .map_err(|e| Error::analysis(format!("Failed to remove the old tables: {e}")))
}

fn create_tables_on(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA_SQL)
        .and_then(|()| {
            conn.execute(
                "INSERT OR IGNORE INTO meta (key, value) VALUES ('index_version', ?1)",
                params![INDEX_VERSION.to_string()],
            )
        })
        .map_err(|e| Error::analysis(format!("Failed to initialize cache schema: {e}")))?;
    Ok(())
}

/// True if SQLite cannot read the file: it is not a database, or its content
/// is damaged. A file that a different process locks is not damaged.
pub(crate) fn is_damaged(path: &Path) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    let answer = Connection::open(path).and_then(|conn| {
        conn.query_row("PRAGMA quick_check(1)", [], |row| row.get::<_, String>(0))
    });
    match answer {
        Ok(answer) => answer != "ok",
        Err(e) => matches!(e.sqlite_error_code(), Some(DatabaseCorrupt | NotADatabase)),
    }
}

/// Deletes the file of a cache, with the two files that SQLite makes for it.
pub(crate) fn delete_files(path: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm", ""] {
        let mut file = path.as_os_str().to_os_string();
        file.push(suffix);
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(Error::Io(e)),
            _ => {}
        }
    }
    Ok(())
}

pub(crate) struct CacheTransaction<'connection> {
    transaction: Transaction<'connection>,
}

impl CacheTransaction<'_> {
    /// Makes the tables again, without rows. A different process sees the old
    /// rows until the commit, and then the new rows.
    pub(crate) fn clear(&self) -> Result<()> {
        drop_tables_on(&self.transaction)?;
        create_tables_on(&self.transaction)
    }

    pub(crate) fn upsert_symbol(&self, symbol: &CachedSymbol) -> Result<()> {
        upsert_symbol_on(&self.transaction, symbol)
    }

    pub(crate) fn delete_file_symbols(&self, file_path: &str) -> Result<()> {
        delete_file_symbols_on(&self.transaction, file_path)
    }

    pub(crate) fn remove_file(&self, file_path: &str) -> Result<()> {
        remove_file_on(&self.transaction, file_path)
    }

    pub(crate) fn record_file_indexed(
        &self,
        file_path: &str,
        file_hash: &str,
        modules: &[ModuleDeclaration],
        syntax_error: bool,
    ) -> Result<()> {
        record_file_indexed_on(
            &self.transaction,
            file_path,
            file_hash,
            modules,
            syntax_error,
        )
    }

    pub(crate) fn commit(self) -> Result<()> {
        self.transaction
            .commit()
            .map_err(|e| Error::analysis(format!("Failed to commit cache transaction: {e}")))
    }
}

/// A cached symbol with its enriched text for TF-IDF search.
#[derive(Debug, Clone)]
pub struct CachedSymbol {
    pub file_path: String,
    pub symbol_name: String,
    pub symbol_type: String,
    pub parent_name: Option<String>,
    pub signature: String,
    pub start_line: u32,
    pub end_line: u32,
    pub chunk_index: u32,
    pub total_chunks: u32,
    pub content_hash: String,
    pub enriched_text: String,
    pub cyclomatic_complexity: Option<u32>,
    pub cognitive_complexity: Option<u32>,
    /// The first line of the definition. A chunk of a long definition has its own
    /// `start_line`, so this line is the identity of the definition.
    pub definition_line: u32,
    /// The position of the definition among the definitions of one name on one line.
    pub definition_ordinal: u32,
    /// The path or the syntax of the file makes the definition test code.
    /// [`EmbeddingCache::test_module_files`] gives the files that a
    /// `#[cfg(test)] mod name;` of a different file makes test code.
    pub is_test: bool,
}

fn row_to_symbol(row: &rusqlite::Row<'_>) -> rusqlite::Result<CachedSymbol> {
    Ok(CachedSymbol {
        file_path: row.get(0)?,
        symbol_name: row.get(1)?,
        symbol_type: row.get(2)?,
        parent_name: row.get(3)?,
        signature: row.get(4)?,
        start_line: row.get(5)?,
        end_line: row.get(6)?,
        chunk_index: row.get(7)?,
        total_chunks: row.get(8)?,
        content_hash: row.get(9)?,
        enriched_text: row.get(10)?,
        cyclomatic_complexity: row.get(11)?,
        cognitive_complexity: row.get(12)?,
        definition_line: row.get(13)?,
        definition_ordinal: row.get(14)?,
        is_test: row.get(15)?,
    })
}

impl EmbeddingCache {
    /// Open or create a cache at the given path.
    pub fn open(path: &Path) -> Result<Self> {
        let cache = Self::connect(path)?;
        cache.prepare_tables()?;
        Ok(cache)
    }

    /// Opens a cache whose tables the caller makes again with
    /// [`CacheTransaction::clear`]. The function does not read them.
    pub(crate) fn connect(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).map_err(|e| {
            Error::analysis(format!(
                "Failed to open cache database {}: {}",
                path.display(),
                e
            ))
        })?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")
            .map_err(|e| Error::analysis(format!("Failed to configure cache database: {e}")))?;

        Ok(Self { conn })
    }

    /// Create an in-memory cache (useful for testing).
    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()
            .map_err(|e| Error::analysis(format!("Failed to create in-memory database: {}", e)))?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")
            .map_err(|e| Error::analysis(format!("Failed to configure cache database: {e}")))?;

        let cache = Self { conn };
        cache.prepare_tables()?;
        Ok(cache)
    }

    /// Makes the tables, unless the cache has the tables of this version. One
    /// transaction does the change, because a different process can open the
    /// same new cache at the same time.
    fn prepare_tables(&self) -> Result<()> {
        if self.is_current()? {
            return Ok(());
        }
        let fail =
            |e: rusqlite::Error| Error::analysis(format!("Failed to prepare the cache: {e}"));
        let transaction =
            Transaction::new_unchecked(&self.conn, rusqlite::TransactionBehavior::Immediate)
                .map_err(fail)?;
        // A different process can have made the tables before the transaction.
        // The rows of a different version of omen are out of date, and the
        // file hashes do not show it. The next index run reads each file again.
        if !self.is_current()? {
            drop_tables_on(&transaction)?;
            create_tables_on(&transaction)?;
        }
        transaction.commit().map_err(fail)
    }

    /// True if this version of omen made the tables.
    fn is_current(&self) -> Result<bool> {
        let fail =
            |e: rusqlite::Error| Error::analysis(format!("Failed to check the cache version: {e}"));
        let has_meta: bool = self
            .conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')",
                [],
                |row| row.get(0),
            )
            .map_err(fail)?;
        if !has_meta {
            return Ok(false);
        }
        let stored: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'index_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(fail)?;
        Ok(stored == Some(INDEX_VERSION.to_string()))
    }

    /// Record that an index run read the full project. A project without
    /// source files then has an index that is empty. An index that is up to
    /// date gets no write.
    pub(crate) fn record_index_run(&self) -> Result<()> {
        let fail =
            |e: rusqlite::Error| Error::analysis(format!("Failed to record the index run: {e}"));
        let recorded: bool = self
            .conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'indexed')",
                [],
                |row| row.get(0),
            )
            .map_err(fail)?;
        if !recorded {
            self.conn
                .execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES ('indexed', '1')",
                    [],
                )
                .map_err(fail)?;
        }
        Ok(())
    }

    /// True if an index run of this index version read the project.
    pub(crate) fn has_index(&self) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'indexed') \
                 OR EXISTS (SELECT 1 FROM symbols) OR EXISTS (SELECT 1 FROM files)",
                [],
                |row| row.get(0),
            )
            .map_err(|e| Error::analysis(format!("Failed to check the index: {e}")))
    }

    /// Insert or update a symbol in the cache.
    pub fn upsert_symbol(&self, symbol: &CachedSymbol) -> Result<()> {
        upsert_symbol_on(&self.conn, symbol)
    }

    pub(crate) fn transaction(&self) -> Result<CacheTransaction<'_>> {
        let transaction = self
            .conn
            .unchecked_transaction()
            .map_err(|e| Error::analysis(format!("Failed to start cache transaction: {e}")))?;
        Ok(CacheTransaction { transaction })
    }

    /// A transaction that writes. It waits for the transaction of a different
    /// process before it reads.
    pub(crate) fn write_transaction(&self) -> Result<CacheTransaction<'_>> {
        let transaction =
            Transaction::new_unchecked(&self.conn, rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| Error::analysis(format!("Failed to start cache transaction: {e}")))?;
        Ok(CacheTransaction { transaction })
    }

    /// Get a symbol from the cache by file path, symbol name, definition line, and chunk index.
    pub fn get_symbol(
        &self,
        file_path: &str,
        symbol_name: &str,
        definition_line: u32,
        chunk_index: u32,
    ) -> Result<Option<CachedSymbol>> {
        let result = self
            .conn
            .prepare_cached(
                "SELECT file_path, symbol_name, symbol_type, parent_name, signature, start_line, end_line, chunk_index, total_chunks, content_hash, enriched_text, cyclomatic_complexity, cognitive_complexity, definition_line, definition_ordinal, is_test FROM symbols WHERE file_path = ?1 AND symbol_name = ?2 AND definition_line = ?3 AND chunk_index = ?4",
            )
            .and_then(|mut stmt| {
                stmt.query_row(params![file_path, symbol_name, definition_line, chunk_index], row_to_symbol)
                    .optional()
            })
            .map_err(|e| Error::analysis(format!("Failed to get symbol: {}", e)))?;

        Ok(result)
    }

    /// Get all symbols from the cache.
    pub fn get_all_symbols(&self) -> Result<Vec<CachedSymbol>> {
        self.symbols_where("1")
    }

    /// The symbols of one kind.
    pub fn symbols_of(&self, kind: SearchKind) -> Result<Vec<CachedSymbol>> {
        self.symbols_where(match kind {
            SearchKind::Function => "symbol_type = 'function'",
            SearchKind::Type => "symbol_type <> 'function'",
        })
    }

    fn symbols_where(&self, condition: &'static str) -> Result<Vec<CachedSymbol>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT file_path, symbol_name, symbol_type, parent_name, signature, start_line, end_line, chunk_index, total_chunks, content_hash, enriched_text, cyclomatic_complexity, cognitive_complexity, definition_line, definition_ordinal, is_test FROM symbols WHERE {condition} ORDER BY file_path, definition_line, definition_ordinal, symbol_name, chunk_index"
            ))
            .and_then(|mut stmt| stmt.query_map([], row_to_symbol)?.collect())
            .map_err(|e| Error::analysis(format!("Failed to query symbols: {e}")))
    }

    /// Get all symbols for a specific file.
    pub fn get_symbols_for_file(&self, file_path: &str) -> Result<Vec<CachedSymbol>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT file_path, symbol_name, symbol_type, parent_name, signature, start_line, end_line, chunk_index, total_chunks, content_hash, enriched_text, cyclomatic_complexity, cognitive_complexity, definition_line, definition_ordinal, is_test FROM symbols WHERE file_path = ?1")
            .map_err(|e| Error::analysis(format!("Failed to prepare query: {}", e)))?;

        let symbols = stmt
            .query_map(params![file_path], row_to_symbol)
            .and_then(|rows| rows.collect())
            .map_err(|e| Error::analysis(format!("Failed to query symbols: {}", e)))?;

        Ok(symbols)
    }

    /// Delete all symbols for a file.
    pub fn delete_file_symbols(&self, file_path: &str) -> Result<()> {
        delete_file_symbols_on(&self.conn, file_path)
    }

    /// Record that a file has been indexed.
    pub fn record_file_indexed(&self, file_path: &str, file_hash: &str) -> Result<()> {
        record_file_indexed_on(&self.conn, file_path, file_hash, &[], false)
    }

    /// The Rust files that a `#[cfg(test)] mod name;` of a different file makes
    /// test code. The answer needs all the files of the project, so the row of
    /// a symbol cannot have it.
    pub(crate) fn test_module_files(&self) -> Result<HashSet<String>> {
        let files: Vec<(String, String)> = self
            .conn
            .prepare_cached("SELECT file_path, modules FROM files WHERE file_path LIKE '%.rs'")
            .and_then(|mut stmt| {
                stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect()
            })
            .map_err(|e| Error::analysis(format!("Failed to query files: {e}")))?;
        let modules = files
            .iter()
            .map(|(file, modules)| {
                Ok(ModuleFile {
                    file,
                    declarations: serde_json::from_str(modules)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(test_module_files(&modules)
            .into_iter()
            .map(str::to_string)
            .collect())
    }

    /// Get the stored hash for a file.
    pub fn get_file_hash(&self, file_path: &str) -> Result<Option<String>> {
        let result = self
            .conn
            .prepare_cached("SELECT file_hash FROM files WHERE file_path = ?1")
            .and_then(|mut stmt| {
                stmt.query_row(params![file_path], |row| row.get(0))
                    .optional()
            })
            .map_err(|e| Error::analysis(format!("Failed to get file hash: {}", e)))?;

        Ok(result)
    }

    /// Remove a file from the files table.
    pub fn remove_file(&self, file_path: &str) -> Result<()> {
        remove_file_on(&self.conn, file_path)
    }

    /// Get all indexed file paths.
    pub fn get_all_indexed_files(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT file_path FROM files")
            .map_err(|e| Error::analysis(format!("Failed to prepare query: {}", e)))?;

        let files = stmt
            .query_map([], |row| row.get(0))
            .map_err(|e| Error::analysis(format!("Failed to query files: {}", e)))?
            .filter_map(|r| r.ok())
            .collect();

        Ok(files)
    }

    /// The files whose tree has a syntax error, in path order. The cache can
    /// miss symbols of them.
    pub(crate) fn syntax_errors(&self) -> Result<Vec<String>> {
        self.conn
            .prepare_cached("SELECT file_path FROM files WHERE syntax_error ORDER BY file_path")
            .and_then(|mut stmt| stmt.query_map([], |row| row.get(0))?.collect())
            .map_err(|e| Error::analysis(format!("Failed to query files: {e}")))
    }

    /// The content hash of each indexed file.
    pub(crate) fn file_hashes(&self) -> Result<std::collections::HashMap<String, String>> {
        self.conn
            .prepare_cached("SELECT file_path, file_hash FROM files")
            .and_then(|mut stmt| {
                stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect()
            })
            .map_err(|e| Error::analysis(format!("Failed to query files: {e}")))
    }

    /// A hash of the names and the content hashes of the indexed files. The
    /// symbols of the cache come from these files alone, so two states with
    /// one digest have the same symbols.
    pub(crate) fn files_digest(&self) -> Result<blake3::Hash> {
        let mut files: Vec<(String, String)> = self.file_hashes()?.into_iter().collect();
        files.sort_unstable();
        let mut hasher = blake3::Hasher::new();
        for (path, hash) in files {
            for part in [path, hash] {
                hasher.update(&(part.len() as u64).to_le_bytes());
                hasher.update(part.as_bytes());
            }
        }
        Ok(hasher.finalize())
    }

    /// Get the number of cached symbols.
    pub fn symbol_count(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .prepare_cached("SELECT COUNT(*) FROM symbols")
            .and_then(|mut stmt| stmt.query_row([], |row| row.get(0)))
            .map_err(|e| Error::analysis(format!("Failed to count symbols: {}", e)))?;
        Ok(count as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_symbol() -> CachedSymbol {
        CachedSymbol {
            file_path: "src/main.rs".to_string(),
            symbol_name: "test_func".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn test_func()".to_string(),
            start_line: 1,
            end_line: 5,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "abc123".to_string(),
            enriched_text: "[src/main.rs] test_func\nfn test_func() { }".to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        }
    }

    fn filled_cache_file(path: &Path) {
        let cache = EmbeddingCache::open(path).unwrap();
        let symbol = create_test_symbol();
        cache.upsert_symbol(&symbol).unwrap();
        cache
            .record_file_indexed(&symbol.file_path, "hash123")
            .unwrap();
    }

    #[test]
    fn test_cache_of_the_same_index_version_is_kept() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("search.db");
        filled_cache_file(&path);

        let cache = EmbeddingCache::open(&path).unwrap();

        assert_eq!(cache.symbol_count().unwrap(), 1);
        assert_eq!(cache.get_all_indexed_files().unwrap().len(), 1);
    }

    #[test]
    fn test_an_index_run_leaves_a_mark_that_an_older_version_does_not_keep() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("search.db");
        assert!(!EmbeddingCache::open(&path).unwrap().has_index().unwrap());

        let cache = EmbeddingCache::open(&path).unwrap();
        cache.record_index_run().unwrap();
        assert!(cache.has_index().unwrap());
        drop(cache);
        assert!(EmbeddingCache::open(&path).unwrap().has_index().unwrap());

        Connection::open(&path)
            .unwrap()
            .execute_batch("UPDATE meta SET value = '1' WHERE key = 'index_version'")
            .unwrap();
        assert!(!EmbeddingCache::open(&path).unwrap().has_index().unwrap());
    }

    #[test]
    fn test_cache_with_an_older_index_version_is_rebuilt() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("search.db");
        filled_cache_file(&path);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL); \
                 INSERT OR REPLACE INTO meta (key, value) VALUES ('index_version', '0');",
            )
            .unwrap();
        drop(connection);

        let cache = EmbeddingCache::open(&path).unwrap();

        assert_eq!(cache.symbol_count().unwrap(), 0);
        assert!(cache.get_all_indexed_files().unwrap().is_empty());
    }

    #[test]
    fn test_cache_without_an_index_version_is_rebuilt() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("search.db");
        filled_cache_file(&path);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("DROP TABLE IF EXISTS meta;")
            .unwrap();
        drop(connection);

        let cache = EmbeddingCache::open(&path).unwrap();

        assert_eq!(cache.symbol_count().unwrap(), 0);
        assert!(cache.get_all_indexed_files().unwrap().is_empty());
    }

    #[test]
    fn test_cache_creation() {
        let cache = EmbeddingCache::in_memory().unwrap();
        assert_eq!(cache.symbol_count().unwrap(), 0);
    }

    #[test]
    fn test_upsert_and_get_symbol() {
        let cache = EmbeddingCache::in_memory().unwrap();
        let symbol = create_test_symbol();

        cache.upsert_symbol(&symbol).unwrap();

        let retrieved = cache
            .get_symbol(&symbol.file_path, &symbol.symbol_name, 0, 0)
            .unwrap()
            .unwrap();
        assert_eq!(retrieved.file_path, symbol.file_path);
        assert_eq!(retrieved.symbol_name, symbol.symbol_name);
        assert_eq!(retrieved.enriched_text, symbol.enriched_text);
        assert_eq!(retrieved.chunk_index, 0);
        assert_eq!(retrieved.total_chunks, 1);
        assert!(retrieved.parent_name.is_none());
    }

    #[test]
    fn test_upsert_updates_existing() {
        let cache = EmbeddingCache::in_memory().unwrap();
        let mut symbol = create_test_symbol();

        cache.upsert_symbol(&symbol).unwrap();

        symbol.content_hash = "new_hash".to_string();
        symbol.enriched_text = "updated text".to_string();
        cache.upsert_symbol(&symbol).unwrap();

        let retrieved = cache
            .get_symbol(&symbol.file_path, &symbol.symbol_name, 0, 0)
            .unwrap()
            .unwrap();
        assert_eq!(retrieved.content_hash, "new_hash");
        assert_eq!(retrieved.enriched_text, "updated text");
        assert_eq!(cache.symbol_count().unwrap(), 1);
    }

    #[test]
    fn test_get_nonexistent_symbol() {
        let cache = EmbeddingCache::in_memory().unwrap();
        let result = cache.get_symbol("nonexistent", "func", 0, 0).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_get_all_symbols() {
        let cache = EmbeddingCache::in_memory().unwrap();

        let symbol1 = CachedSymbol {
            file_path: "src/a.rs".to_string(),
            symbol_name: "func_a".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn func_a()".to_string(),
            start_line: 1,
            end_line: 5,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "hash1".to_string(),
            enriched_text: "[src/a.rs] func_a\nfn func_a() {}".to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        };

        let symbol2 = CachedSymbol {
            file_path: "src/b.rs".to_string(),
            symbol_name: "func_b".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn func_b()".to_string(),
            start_line: 1,
            end_line: 5,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "hash2".to_string(),
            enriched_text: "[src/b.rs] func_b\nfn func_b() {}".to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        };

        cache.upsert_symbol(&symbol1).unwrap();
        cache.upsert_symbol(&symbol2).unwrap();

        let all_symbols = cache.get_all_symbols().unwrap();
        assert_eq!(all_symbols.len(), 2);
    }

    #[test]
    fn test_get_symbols_for_file() {
        let cache = EmbeddingCache::in_memory().unwrap();

        let symbol1 = CachedSymbol {
            file_path: "src/main.rs".to_string(),
            symbol_name: "func_a".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn func_a()".to_string(),
            start_line: 1,
            end_line: 5,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "hash1".to_string(),
            enriched_text: "text1".to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        };

        let symbol2 = CachedSymbol {
            file_path: "src/main.rs".to_string(),
            symbol_name: "func_b".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn func_b()".to_string(),
            start_line: 10,
            end_line: 15,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "hash2".to_string(),
            enriched_text: "text2".to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        };

        let symbol3 = CachedSymbol {
            file_path: "src/other.rs".to_string(),
            symbol_name: "func_c".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn func_c()".to_string(),
            start_line: 1,
            end_line: 5,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "hash3".to_string(),
            enriched_text: "text3".to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        };

        cache.upsert_symbol(&symbol1).unwrap();
        cache.upsert_symbol(&symbol2).unwrap();
        cache.upsert_symbol(&symbol3).unwrap();

        let main_symbols = cache.get_symbols_for_file("src/main.rs").unwrap();
        assert_eq!(main_symbols.len(), 2);
    }

    #[test]
    fn test_delete_file_symbols() {
        let cache = EmbeddingCache::in_memory().unwrap();
        let symbol = create_test_symbol();

        cache.upsert_symbol(&symbol).unwrap();
        assert_eq!(cache.symbol_count().unwrap(), 1);

        cache.delete_file_symbols(&symbol.file_path).unwrap();
        assert_eq!(cache.symbol_count().unwrap(), 0);
    }

    #[test]
    fn test_file_hash_tracking() {
        let cache = EmbeddingCache::in_memory().unwrap();

        cache.record_file_indexed("src/main.rs", "hash123").unwrap();

        let hash = cache.get_file_hash("src/main.rs").unwrap();
        assert_eq!(hash, Some("hash123".to_string()));

        let missing = cache.get_file_hash("nonexistent.rs").unwrap();
        assert!(missing.is_none());
    }

    #[test]
    fn test_remove_file() {
        let cache = EmbeddingCache::in_memory().unwrap();
        let symbol = create_test_symbol();

        cache.upsert_symbol(&symbol).unwrap();
        cache
            .record_file_indexed(&symbol.file_path, "hash123")
            .unwrap();

        cache.remove_file(&symbol.file_path).unwrap();

        assert_eq!(cache.symbol_count().unwrap(), 0);
        assert!(cache.get_file_hash(&symbol.file_path).unwrap().is_none());
    }

    #[test]
    fn test_get_all_indexed_files() {
        let cache = EmbeddingCache::in_memory().unwrap();

        cache.record_file_indexed("src/a.rs", "hash1").unwrap();
        cache.record_file_indexed("src/b.rs", "hash2").unwrap();

        let files = cache.get_all_indexed_files().unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.contains(&"src/a.rs".to_string()));
        assert!(files.contains(&"src/b.rs".to_string()));
    }

    #[test]
    fn test_migration_from_old_schema() {
        // Simulate old schema with embedding column
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE symbols (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_path TEXT NOT NULL,
                symbol_name TEXT NOT NULL,
                symbol_type TEXT NOT NULL,
                signature TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                content_hash TEXT NOT NULL,
                embedding BLOB NOT NULL,
                created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                UNIQUE(file_path, symbol_name)
            );
            CREATE TABLE files (
                file_path TEXT PRIMARY KEY,
                file_hash TEXT NOT NULL,
                indexed_at TEXT DEFAULT CURRENT_TIMESTAMP
            );
        "#,
        )
        .unwrap();

        // Wrap in EmbeddingCache -- migration should drop and recreate
        let cache = EmbeddingCache { conn };
        cache.prepare_tables().unwrap();

        // Should work with new schema
        let symbol = CachedSymbol {
            file_path: "test.rs".to_string(),
            symbol_name: "foo".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn foo()".to_string(),
            start_line: 1,
            end_line: 3,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "h".to_string(),
            enriched_text: "text".to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        };
        cache.upsert_symbol(&symbol).unwrap();
        assert_eq!(cache.symbol_count().unwrap(), 1);
    }

    #[test]
    fn test_migration_from_pre_chunking_schema() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE symbols (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_path TEXT NOT NULL,
                symbol_name TEXT NOT NULL,
                symbol_type TEXT NOT NULL,
                signature TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                content_hash TEXT NOT NULL,
                enriched_text TEXT NOT NULL,
                created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                UNIQUE(file_path, symbol_name)
            );
            CREATE TABLE files (
                file_path TEXT PRIMARY KEY,
                file_hash TEXT NOT NULL,
                indexed_at TEXT DEFAULT CURRENT_TIMESTAMP
            );
        "#,
        )
        .unwrap();

        let cache = EmbeddingCache { conn };
        cache.prepare_tables().unwrap();

        // Should accept chunk fields
        let symbol = CachedSymbol {
            file_path: "test.rs".to_string(),
            symbol_name: "bar".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: Some("Foo".to_string()),
            signature: "fn bar()".to_string(),
            start_line: 5,
            end_line: 10,
            chunk_index: 1,
            definition_line: 5,
            definition_ordinal: 0,
            total_chunks: 3,
            content_hash: "h".to_string(),
            enriched_text: "text".to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        };
        cache.upsert_symbol(&symbol).unwrap();
        let retrieved = cache.get_symbol("test.rs", "bar", 5, 1).unwrap().unwrap();
        assert_eq!(retrieved.parent_name.as_deref(), Some("Foo"));
        assert_eq!(retrieved.chunk_index, 1);
        assert_eq!(retrieved.total_chunks, 3);
    }

    #[test]
    fn test_multiple_chunks_same_symbol() {
        let cache = EmbeddingCache::in_memory().unwrap();

        for i in 0..3 {
            cache
                .upsert_symbol(&CachedSymbol {
                    file_path: "src/lib.rs".to_string(),
                    symbol_name: "big_func".to_string(),
                    symbol_type: "function".to_string(),
                    is_test: false,
                    parent_name: Some("MyStruct".to_string()),
                    signature: "fn big_func()".to_string(),
                    start_line: 10 + i * 20,
                    end_line: 10 + (i + 1) * 20,
                    chunk_index: i,
                    definition_line: 0,
                    definition_ordinal: 0,
                    total_chunks: 3,
                    content_hash: format!("h{i}"),
                    enriched_text: format!("chunk {i}"),
                    cyclomatic_complexity: None,
                    cognitive_complexity: None,
                })
                .unwrap();
        }

        assert_eq!(cache.symbol_count().unwrap(), 3);

        let syms = cache.get_symbols_for_file("src/lib.rs").unwrap();
        assert_eq!(syms.len(), 3);

        // Delete all for the file
        cache.delete_file_symbols("src/lib.rs").unwrap();
        assert_eq!(cache.symbol_count().unwrap(), 0);
    }

    #[test]
    fn a_cache_without_definition_lines_is_rebuilt() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE symbols (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_path TEXT NOT NULL,
                symbol_name TEXT NOT NULL,
                symbol_type TEXT NOT NULL,
                parent_name TEXT,
                signature TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                chunk_index INTEGER NOT NULL DEFAULT 0,
                total_chunks INTEGER NOT NULL DEFAULT 1,
                content_hash TEXT NOT NULL,
                enriched_text TEXT NOT NULL,
                cyclomatic_complexity INTEGER,
                cognitive_complexity INTEGER,
                created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                UNIQUE(file_path, symbol_name, chunk_index)
            );
            CREATE TABLE files (
                file_path TEXT PRIMARY KEY,
                file_hash TEXT NOT NULL,
                indexed_at TEXT DEFAULT CURRENT_TIMESTAMP
            );
            INSERT INTO files (file_path, file_hash) VALUES ('a.rs', 'old');
        "#,
        )
        .unwrap();

        let cache = EmbeddingCache { conn };
        cache.prepare_tables().unwrap();

        assert!(cache.get_file_hash("a.rs").unwrap().is_none());
        let mut symbol = CachedSymbol {
            file_path: "a.rs".to_string(),
            symbol_name: "area".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn area()".to_string(),
            start_line: 1,
            end_line: 3,
            chunk_index: 0,
            definition_line: 1,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "h".to_string(),
            enriched_text: "text".to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        };
        cache.upsert_symbol(&symbol).unwrap();
        symbol.definition_line = 9;
        cache.upsert_symbol(&symbol).unwrap();
        assert_eq!(cache.symbol_count().unwrap(), 2);
    }

    fn write_cache_without_definition_lines(path: &std::path::Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE symbols (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_path TEXT NOT NULL,
                symbol_name TEXT NOT NULL,
                symbol_type TEXT NOT NULL,
                parent_name TEXT,
                signature TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                chunk_index INTEGER NOT NULL DEFAULT 0,
                total_chunks INTEGER NOT NULL DEFAULT 1,
                content_hash TEXT NOT NULL,
                enriched_text TEXT NOT NULL,
                cyclomatic_complexity INTEGER,
                cognitive_complexity INTEGER,
                created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                UNIQUE(file_path, symbol_name, chunk_index)
            );
            CREATE INDEX idx_symbols_file_path ON symbols(file_path);
            CREATE INDEX idx_symbols_content_hash ON symbols(content_hash);
            CREATE TABLE files (
                file_path TEXT PRIMARY KEY,
                file_hash TEXT NOT NULL,
                indexed_at TEXT DEFAULT CURRENT_TIMESTAMP
            );
            INSERT INTO symbols (file_path, symbol_name, symbol_type, signature, start_line, end_line, chunk_index, total_chunks, content_hash, enriched_text)
            VALUES ('a.rs', 'long_one', 'function', 'fn long_one()', 5, 8, 0, 2, 'h0', 'long one alpha'),
                   ('a.rs', 'long_one', 'function', 'fn long_one()', 9, 12, 1, 2, 'h1', 'long one beta'),
                   ('a.rs', 'short_one', 'function', 'fn short_one()', 20, 22, 0, 1, 'h2', 'short one gamma');
            INSERT INTO files (file_path, file_hash) VALUES ('a.rs', 'old');
        "#,
        )
        .unwrap();
    }

    /// A row of an old cache has no answer for the test code, and the file of
    /// the row can be absent now. Thus the rows are not kept: the index run
    /// that comes before each search makes them again.
    #[test]
    fn an_old_cache_is_rebuilt_from_the_files_of_the_project() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("search.db");
        write_cache_without_definition_lines(&path);
        std::fs::write(
            directory.path().join("b.rs"),
            "fn other() { gamma(); }\n#[cfg(test)]\nmod tests {\n    fn checks() { gamma(); }\n}\n",
        )
        .unwrap();
        let config = crate::semantic::SearchConfig {
            cache_path: Some(path),
            ..crate::semantic::SearchConfig::default()
        };

        let search = crate::semantic::SemanticSearch::new(&config, directory.path()).unwrap();
        assert!(!search.has_index().unwrap());
        search.index(&crate::config::Config::default()).unwrap();
        let rows: Vec<(String, bool)> = search
            .search("gamma", Some(10))
            .unwrap()
            .results
            .into_iter()
            .map(|result| (result.symbol_name, result.is_test))
            .collect();

        assert_eq!(
            rows,
            [("other".to_string(), false), ("checks".to_string(), true)]
        );
    }

    /// The version of omen before this one is not released, and its caches
    /// have no column for the test code.
    #[test]
    fn a_cache_of_version_2_gets_the_tables_of_this_version() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("search.db");
        write_cache_without_definition_lines(&path);
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "ALTER TABLE symbols ADD COLUMN definition_line INTEGER NOT NULL DEFAULT 1; \
                 ALTER TABLE symbols ADD COLUMN definition_ordinal INTEGER NOT NULL DEFAULT 0; \
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL); \
                 INSERT INTO meta VALUES ('index_version', '2'), ('indexed', '1');",
            )
            .unwrap();

        let cache = EmbeddingCache::open(&path).unwrap();

        assert!(!cache.has_index().unwrap());
        cache.upsert_symbol(&create_test_symbol()).unwrap();
        assert_eq!(cache.symbol_count().unwrap(), 1);
    }

    #[test]
    fn test_migration_from_pre_metric_schema() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE symbols (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_path TEXT NOT NULL,
                symbol_name TEXT NOT NULL,
                symbol_type TEXT NOT NULL,
                parent_name TEXT,
                signature TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                chunk_index INTEGER NOT NULL DEFAULT 0,
                total_chunks INTEGER NOT NULL DEFAULT 1,
                content_hash TEXT NOT NULL,
                enriched_text TEXT NOT NULL,
                created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                UNIQUE(file_path, symbol_name, chunk_index)
            );
            CREATE TABLE files (
                file_path TEXT PRIMARY KEY,
                file_hash TEXT NOT NULL,
                indexed_at TEXT DEFAULT CURRENT_TIMESTAMP
            );
        "#,
        )
        .unwrap();

        let cache = EmbeddingCache { conn };
        cache.prepare_tables().unwrap();

        let symbol = CachedSymbol {
            file_path: "test.rs".to_string(),
            symbol_name: "complex_fn".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn complex_fn()".to_string(),
            start_line: 1,
            end_line: 20,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "h".to_string(),
            enriched_text: "text".to_string(),
            cyclomatic_complexity: Some(8),
            cognitive_complexity: Some(12),
        };
        cache.upsert_symbol(&symbol).unwrap();
        let retrieved = cache
            .get_symbol("test.rs", "complex_fn", 0, 0)
            .unwrap()
            .unwrap();
        assert_eq!(retrieved.cyclomatic_complexity, Some(8));
        assert_eq!(retrieved.cognitive_complexity, Some(12));
    }

    #[test]
    fn test_complexity_round_trip() {
        let cache = EmbeddingCache::in_memory().unwrap();

        let symbol = CachedSymbol {
            file_path: "src/lib.rs".to_string(),
            symbol_name: "complex".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn complex()".to_string(),
            start_line: 1,
            end_line: 50,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "h".to_string(),
            enriched_text: "text".to_string(),
            cyclomatic_complexity: Some(15),
            cognitive_complexity: Some(20),
        };
        cache.upsert_symbol(&symbol).unwrap();

        let retrieved = cache
            .get_symbol("src/lib.rs", "complex", 0, 0)
            .unwrap()
            .unwrap();
        assert_eq!(retrieved.cyclomatic_complexity, Some(15));
        assert_eq!(retrieved.cognitive_complexity, Some(20));

        // None values should round-trip as None
        let simple = CachedSymbol {
            file_path: "src/lib.rs".to_string(),
            symbol_name: "simple".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: "fn simple()".to_string(),
            start_line: 60,
            end_line: 65,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: "h2".to_string(),
            enriched_text: "text2".to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        };
        cache.upsert_symbol(&simple).unwrap();

        let retrieved = cache
            .get_symbol("src/lib.rs", "simple", 0, 0)
            .unwrap()
            .unwrap();
        assert_eq!(retrieved.cyclomatic_complexity, None);
        assert_eq!(retrieved.cognitive_complexity, None);
    }
}
