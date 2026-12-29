//! Query engine for semantic search using TF-IDF.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::core::Result;

use super::cache::{CachedSymbol, EmbeddingCache};
use super::tfidf::{DocMeta, MatchBasis, TfidfEngine};

/// The definitions in which a search looks.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    /// The functions, the methods, and the constructors.
    #[default]
    Function,
    /// The classes, the structs, the interfaces, the traits, the enums, the
    /// type aliases, and the Ruby modules.
    Type,
}

/// A search result with similarity score and optional quality metrics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    /// File path relative to repository root.
    pub file: String,
    /// Symbol name.
    pub symbol_name: String,
    /// `function`, or the kind of a type: `class`, `struct`, `interface`,
    /// `trait`, `enum`, `type_alias`, or `module`.
    pub symbol_type: String,
    /// The definition is test code. See `docs/TEST_CODE.md`.
    pub is_test: bool,
    /// Symbol signature.
    pub signature: String,
    /// Start line in file (1-indexed).
    pub start_line: u32,
    /// End line in file (1-indexed).
    pub end_line: u32,
    /// Similarity score (0-1, higher is more similar).
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub score: f32,
    /// Cyclomatic complexity (if computed during indexing).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cyclomatic_complexity: Option<u32>,
    /// Cognitive complexity (if computed during indexing).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cognitive_complexity: Option<u32>,
}

/// Search engine for semantic code search.
pub struct SearchEngine<'a> {
    cache: &'a EmbeddingCache,
}

impl<'a> SearchEngine<'a> {
    /// Create a new search engine.
    pub fn new(cache: &'a EmbeddingCache) -> Self {
        Self { cache }
    }

    /// Search for symbols matching the query.
    ///
    /// When a symbol has multiple chunks, only the best-scoring chunk is
    /// returned so each symbol appears at most once in the results.
    pub fn search(&self, query: &str, top_k: usize) -> Result<Vec<SearchResult>> {
        self.search_filtered(query, top_k, &SearchFilters::default())
    }

    /// Search for symbols with a minimum score threshold.
    pub fn search_with_threshold(
        &self,
        query: &str,
        top_k: usize,
        min_score: f32,
    ) -> Result<Vec<SearchResult>> {
        let filters = SearchFilters {
            min_score,
            ..SearchFilters::default()
        };
        self.search_filtered(query, top_k, &filters)
    }

    /// Search with combined filters.
    pub fn search_filtered(
        &self,
        query: &str,
        top_k: usize,
        filters: &SearchFilters,
    ) -> Result<Vec<SearchResult>> {
        let mut found = self.find(query, filters, |_| true)?;
        found.results.truncate(top_k);
        Ok(found.results)
    }

    /// Search within specific files.
    pub fn search_in_files(
        &self,
        query: &str,
        file_paths: &[&str],
        top_k: usize,
    ) -> Result<Vec<SearchResult>> {
        let filters = SearchFilters::default();
        let mut found = self.find(query, &filters, |file| file_paths.contains(&file))?;
        found.results.truncate(top_k);
        Ok(found.results)
    }

    /// All the definitions of the cache that the filters accept.
    pub(super) fn find(
        &self,
        query: &str,
        filters: &SearchFilters,
        accepts_file: impl Fn(&str) -> bool,
    ) -> Result<Found> {
        find(query, filters, accepts_file, |kind, basis| {
            let docs = documents(self.cache, kind, None)?;
            Ok(Arc::new(TfidfEngine::fit_by(basis, &docs)))
        })
    }
}

/// The definitions that a search finds, without the cut to the first results.
#[derive(Debug, Clone)]
pub struct Found {
    /// The number of documents in which the search looked.
    pub total_symbols: usize,
    /// The terms that the search compared. It is `None` when no definition has
    /// a term of the query.
    pub matched: Option<MatchBasis>,
    /// The definitions that each filter accepts, the best first.
    pub results: Vec<SearchResult>,
    /// The types that agree with the query, when no function has a word of it.
    pub types: Option<Matches>,
    /// The number of test definitions that `exclude_tests` removed, when the
    /// other filters accept them. It is `None` without `exclude_tests`.
    pub tests_excluded: Option<usize>,
}

/// The rows of one list, with the terms that the search compared for them.
#[derive(Debug, Clone)]
pub struct Matches {
    pub matched: MatchBasis,
    pub results: Vec<SearchResult>,
}

/// Runs one query. The CLI, the MCP tool, and the library use this function,
/// thus they give the same results.
///
/// The search compares full words. Only when no document has a word of the
/// query does it compare the parts of the identifiers. A search for functions
/// then also gives the types that agree, in a list of their own, thus a type
/// never changes the rank of a function. The filters do not start the second
/// search: a definition that they remove was found. `engine_of` gives the
/// engine for a kind and a basis.
pub fn find(
    query: &str,
    filters: &SearchFilters,
    accepts_file: impl Fn(&str) -> bool,
    mut engine_of: impl FnMut(SearchKind, MatchBasis) -> Result<Arc<TfidfEngine>>,
) -> Result<Found> {
    let mut tests_excluded = 0;
    let mut accepted = |engine: &TfidfEngine| {
        let mut results = ranked_definitions(engine, query, usize::MAX, |meta, score| {
            filters.accept(meta, score) && accepts_file(&meta.file_path)
        });
        if filters.exclude_tests {
            let before = results.len();
            results.retain(|result| !result.is_test);
            tests_excluded += before - results.len();
        }
        results
    };
    let (engine, matched) = matching_engine(query, |basis| engine_of(filters.kind, basis))?;
    let results = accepted(&engine);
    let mut types = None;
    if filters.kind == SearchKind::Function && matched != Some(MatchBasis::Words) {
        let (engine, matched) = matching_engine(query, |basis| engine_of(SearchKind::Type, basis))?;
        if let Some(matched) = matched {
            let results = accepted(&engine);
            types = (!results.is_empty()).then_some(Matches { matched, results });
        }
    }
    Ok(Found {
        total_symbols: engine.len(),
        matched,
        results,
        types,
        tests_excluded: filters.exclude_tests.then_some(tests_excluded),
    })
}

/// The first engine that has a term of the query, with its basis.
fn matching_engine(
    query: &str,
    mut engine_of: impl FnMut(MatchBasis) -> Result<Arc<TfidfEngine>>,
) -> Result<(Arc<TfidfEngine>, Option<MatchBasis>)> {
    let words = engine_of(MatchBasis::Words)?;
    if words.has_term_of(query) {
        return Ok((words, Some(MatchBasis::Words)));
    }
    let parts = engine_of(MatchBasis::IdentifierParts)?;
    let matched = parts
        .has_term_of(query)
        .then_some(MatchBasis::IdentifierParts);
    Ok((parts, matched))
}

/// The definitions that agree best with the query, the best first.
///
/// A long definition has more than one chunk, and only its best chunk is a
/// result. The filter applies to each definition before the cut to `top_k`.
/// Thus a second chunk or a definition that the filter removes does not take
/// the place of a result.
pub fn ranked_definitions(
    engine: &TfidfEngine,
    query: &str,
    top_k: usize,
    accepts: impl Fn(&DocMeta, f32) -> bool,
) -> Vec<SearchResult> {
    // The file, the name, the first line, and the ordinal identify a
    // definition. Two definitions with one name in one file stay separate.
    let mut seen: HashSet<(&str, &str, u32, u32)> = HashSet::new();
    engine
        .ranked(query)
        .into_iter()
        .filter(|(meta, _)| {
            seen.insert((
                &meta.file_path,
                &meta.symbol_name,
                meta.definition_line,
                meta.definition_ordinal,
            ))
        })
        .filter(|(meta, score)| accepts(meta, *score))
        .take(top_k)
        .map(|(meta, score)| to_search_result(meta, score))
        .collect()
}

fn to_search_result(meta: &DocMeta, score: f32) -> SearchResult {
    SearchResult {
        file: meta.file_path.clone(),
        symbol_name: meta.symbol_name.clone(),
        symbol_type: meta.symbol_type.clone(),
        is_test: meta.is_test,
        signature: meta.signature.clone(),
        start_line: meta.start_line,
        end_line: meta.end_line,
        score,
        cyclomatic_complexity: meta.cyclomatic_complexity,
        cognitive_complexity: meta.cognitive_complexity,
    }
}

/// Filters for search results.
#[derive(Debug, Clone, Default)]
pub struct SearchFilters {
    /// Minimum similarity score (0-1).
    pub min_score: f32,
    /// Maximum cyclomatic complexity. Symbols above this are excluded.
    pub max_complexity: Option<u32>,
    /// Remove the definitions that are test code.
    pub exclude_tests: bool,
    /// The definitions in which to look.
    pub kind: SearchKind,
}

impl SearchFilters {
    /// True if a definition with this score passes the score filter and the
    /// complexity filter. [`find`] applies `exclude_tests`, because it counts
    /// the definitions that the filter removes.
    pub fn accept(&self, meta: &DocMeta, score: f32) -> bool {
        score >= self.min_score
            && self.max_complexity.is_none_or(|max| {
                meta.cyclomatic_complexity
                    .is_none_or(|complexity| complexity <= max)
            })
    }
}

/// The documents of the symbols of a cache for the TF-IDF engine.
///
/// A long definition has more than one chunk. The `start_line` and the
/// `end_line` of each document are the lines of the definition, not of the
/// chunk. Thus a result gives the line that `get_symbol` accepts. `label` goes
/// before the path of each file.
pub(super) fn documents(
    cache: &EmbeddingCache,
    kind: SearchKind,
    label: Option<&str>,
) -> Result<Vec<(String, DocMeta)>> {
    let symbols = cache.symbols_of(kind)?;
    let test_files = cache.test_module_files()?;
    let mut last_lines: HashMap<DefinitionKey, u32> = HashMap::new();
    for symbol in &symbols {
        let last = last_lines.entry(definition_key(symbol)).or_insert(0);
        *last = (*last).max(symbol.end_line);
    }
    Ok(symbols
        .into_iter()
        .map(|symbol| {
            let is_test = symbol.is_test || test_files.contains(&symbol.file_path);
            let end_line = last_lines[&definition_key(&symbol)];
            let file_path = match label {
                Some(label) => format!("[{label}] {}", symbol.file_path),
                None => symbol.file_path,
            };
            let meta = DocMeta {
                file_path,
                symbol_name: symbol.symbol_name,
                symbol_type: symbol.symbol_type,
                signature: symbol.signature,
                definition_line: symbol.definition_line,
                definition_ordinal: symbol.definition_ordinal,
                start_line: symbol.definition_line,
                end_line,
                cyclomatic_complexity: symbol.cyclomatic_complexity,
                cognitive_complexity: symbol.cognitive_complexity,
                is_test,
            };
            (symbol.enriched_text, meta)
        })
        .collect())
}

fn definition_key(symbol: &CachedSymbol) -> DefinitionKey {
    (
        symbol.file_path.clone(),
        symbol.symbol_name.clone(),
        symbol.definition_line,
        symbol.definition_ordinal,
    )
}

/// The file, the name, the first line, and the ordinal of a definition.
type DefinitionKey = (String, String, u32, u32);

/// Overall search result container.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchOutput {
    /// The original query.
    pub query: String,
    /// The directory that the search used as its root.
    pub root: String,
    /// Number of indexed symbols searched.
    pub total_symbols: usize,
    /// The definitions in which the search looked.
    pub kind: SearchKind,
    /// The terms that the search compared: `words`, or `identifier_parts` when
    /// no symbol has a word of the query. `null` when the two find nothing.
    #[serde(rename = "match")]
    pub matched: Option<MatchBasis>,
    /// Search results.
    pub results: Vec<SearchResult>,
    /// The types that agree with the query. The list is present only in a
    /// search for functions, when no function has a word of the query.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<SearchResult>,
    /// The terms that the search compared for `types`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub types_match: Option<MatchBasis>,
    /// The number of test definitions that `exclude_tests` removed. Absent
    /// without `exclude_tests`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tests_excluded: Option<usize>,
}

impl SearchOutput {
    /// The output of one search, with the first `count` rows of each list.
    pub fn new(query: &str, root: &Path, kind: SearchKind, found: Found, count: usize) -> Self {
        let (types_match, mut types) = match found.types {
            Some(types) => (Some(types.matched), types.results),
            None => (None, Vec::new()),
        };
        types.truncate(count);
        let mut results = found.results;
        results.truncate(count);
        Self {
            query: query.to_string(),
            root: root
                .canonicalize()
                .unwrap_or_else(|_| root.to_path_buf())
                .to_string_lossy()
                .into_owned(),
            total_symbols: found.total_symbols,
            kind,
            matched: found.matched,
            results,
            types,
            types_match,
            tests_excluded: found.tests_excluded,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::cache::CachedSymbol;

    #[test]
    fn test_search_result_serialization() {
        let result = SearchResult {
            file: "src/main.rs".to_string(),
            symbol_name: "main".to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            signature: "fn main()".to_string(),
            start_line: 1,
            end_line: 10,
            score: 0.95,
            cyclomatic_complexity: Some(5),
            cognitive_complexity: Some(3),
        };

        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("main"));
        assert!(json.contains("0.95"));

        let deserialized: SearchResult = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.symbol_name, "main");
    }

    #[test]
    fn test_search_output_serialization() {
        let output = SearchOutput {
            query: "test query".to_string(),
            root: "/work/app".to_string(),
            total_symbols: 100,
            kind: SearchKind::Function,
            types: Vec::new(),
            types_match: None,
            matched: Some(MatchBasis::Words),
            results: vec![SearchResult {
                file: "src/main.rs".to_string(),
                symbol_name: "test".to_string(),
                symbol_type: "function".to_string(),
                is_test: false,
                signature: "fn test()".to_string(),
                start_line: 1,
                end_line: 5,
                score: 0.8,
                cyclomatic_complexity: None,
                cognitive_complexity: None,
            }],
            tests_excluded: None,
        };

        let json = serde_json::to_string(&output).unwrap();
        assert!(json.contains("test query"));
        assert!(json.contains("100"));
    }

    fn test_symbol(file_path: &str, name: &str, enriched_text: &str, hash: &str) -> CachedSymbol {
        CachedSymbol {
            file_path: file_path.to_string(),
            symbol_name: name.to_string(),
            symbol_type: "function".to_string(),
            is_test: false,
            parent_name: None,
            signature: format!("fn {name}()"),
            start_line: 1,
            end_line: 5,
            chunk_index: 0,
            definition_line: 0,
            definition_ordinal: 0,
            total_chunks: 1,
            content_hash: hash.to_string(),
            enriched_text: enriched_text.to_string(),
            cyclomatic_complexity: None,
            cognitive_complexity: None,
        }
    }

    #[test]
    fn test_search_engine_with_cache() {
        let cache = EmbeddingCache::in_memory().unwrap();

        cache
            .upsert_symbol(&test_symbol(
                "src/parser.rs",
                "parse_source_code",
                "[src/parser.rs] parse_source_code\nfn parse_source_code(source: &str) { tree_sitter::parse(source) }",
                "h1",
            ))
            .unwrap();

        cache
            .upsert_symbol(&test_symbol(
                "src/output.rs",
                "format_json",
                "[src/output.rs] format_json\nfn format_json(data: &Value) { serde_json::to_string(data) }",
                "h2",
            ))
            .unwrap();

        let engine = SearchEngine::new(&cache);
        let results = engine.search("parse source code", 10).unwrap();
        assert!(!results.is_empty());
        assert_eq!(results[0].symbol_name, "parse_source_code");
    }

    #[test]
    fn test_search_with_threshold() {
        let cache = EmbeddingCache::in_memory().unwrap();

        cache
            .upsert_symbol(&test_symbol(
                "test.rs",
                "foo",
                "[test.rs] foo\nfn foo() {}",
                "h",
            ))
            .unwrap();

        let engine = SearchEngine::new(&cache);
        let results = engine
            .search_with_threshold("completely unrelated query about elephants", 10, 0.99)
            .unwrap();
        assert!(results.is_empty());
    }

    #[test]
    fn test_search_in_files() {
        let cache = EmbeddingCache::in_memory().unwrap();

        cache
            .upsert_symbol(&test_symbol(
                "src/a.rs",
                "parse_a",
                "[src/a.rs] parse_a\nfn parse_a() { parse }",
                "h1",
            ))
            .unwrap();

        cache
            .upsert_symbol(&test_symbol(
                "src/b.rs",
                "parse_b",
                "[src/b.rs] parse_b\nfn parse_b() { parse }",
                "h2",
            ))
            .unwrap();

        let engine = SearchEngine::new(&cache);
        let results = engine.search_in_files("parse", &["src/a.rs"], 10).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].file, "src/a.rs");
    }

    /// A document of a definition in `src/lib.rs`, with one chunk of its text.
    fn chunk(name: &str, line: u32, ordinal: u32, text: &str) -> (String, DocMeta) {
        let meta = DocMeta {
            file_path: "src/lib.rs".to_string(),
            symbol_name: name.to_string(),
            symbol_type: "function".to_string(),
            signature: format!("fn {name}()"),
            definition_line: line,
            definition_ordinal: ordinal,
            start_line: line,
            end_line: line + 3,
            cyclomatic_complexity: None,
            cognitive_complexity: None,
            is_test: false,
        };
        (text.to_string(), meta)
    }

    fn lines_and_scores(chunks: &[(String, DocMeta)]) -> Vec<(u32, f32)> {
        ranked_definitions(&TfidfEngine::fit(chunks), "area", usize::MAX, |_, _| true)
            .iter()
            .map(|result| (result.start_line, result.score))
            .collect()
    }

    #[test]
    fn definitions_with_one_name_stay_separate() {
        let one_file = [
            chunk("area", 10, 0, "area"),
            chunk("area", 20, 0, "area other"),
        ];
        let lines: Vec<u32> = lines_and_scores(&one_file)
            .iter()
            .map(|(line, _)| *line)
            .collect();
        assert_eq!(lines, [10, 20]);
        let one_line = [
            chunk("area", 10, 0, "area"),
            chunk("area", 10, 1, "area other"),
        ];
        assert_eq!(lines_and_scores(&one_line).len(), 2);
    }

    #[test]
    fn a_definition_has_the_score_of_its_best_chunk() {
        let best = chunk("area", 10, 0, "area");
        let results = lines_and_scores(&[
            chunk("area", 10, 0, "area with many other words"),
            best.clone(),
            chunk("area", 20, 0, "area other"),
        ]);
        assert_eq!(results[0], (10, 1.0));
        assert_eq!(results[1].0, 20);
        assert_eq!(results.len(), 2);
    }

    /// A function with many chunks that agree with the query, and ten other
    /// functions that agree less.
    fn cache_with_a_long_function() -> EmbeddingCache {
        let cache = EmbeddingCache::in_memory().unwrap();
        for index in 0..60 {
            cache
                .upsert_symbol(&CachedSymbol {
                    chunk_index: index,
                    total_chunks: 60,
                    cyclomatic_complexity: Some(90),
                    ..test_symbol("long.rs", "parse_big", "parse widget", "h")
                })
                .unwrap();
        }
        for index in 0..10 {
            let name = format!("small_{index}");
            let text = format!("[small.rs] {name} calls the parse of a widget");
            cache
                .upsert_symbol(&CachedSymbol {
                    cyclomatic_complexity: Some(1),
                    ..test_symbol("small.rs", &name, &text, "h")
                })
                .unwrap();
        }
        cache
    }

    #[test]
    fn the_chunks_of_one_function_do_not_take_the_place_of_other_results() {
        let cache = cache_with_a_long_function();
        let engine = SearchEngine::new(&cache);
        for top in [1, 3, 5, 10, 11] {
            let results = engine.search("parse widget", top).unwrap();
            assert_eq!(results.len(), top);
            assert_eq!(results[0].symbol_name, "parse_big");
        }
        assert_eq!(engine.search("parse widget", 50).unwrap().len(), 11);
        let files = ["long.rs", "small.rs"];
        let in_files = engine.search_in_files("parse widget", &files, 5).unwrap();
        assert_eq!(in_files.len(), 5);
    }

    #[test]
    fn a_filter_applies_before_the_cut() {
        let cache = cache_with_a_long_function();
        let engine = SearchEngine::new(&cache);
        let filters = SearchFilters {
            min_score: 0.0,
            max_complexity: Some(10),
            ..SearchFilters::default()
        };
        let results = engine
            .search_filtered("parse widget", 10, &filters)
            .unwrap();
        assert_eq!(results.len(), 10);
        let best = engine.search("parse widget", 1).unwrap()[0].score;
        let results = engine
            .search_with_threshold("parse widget", 10, best)
            .unwrap();
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn exclude_tests_removes_the_test_definitions_before_the_cut_and_counts_them() {
        let cache = EmbeddingCache::in_memory().unwrap();
        for index in 0..4 {
            let name = format!("widget_{index}");
            let text = format!("[a.rs] {name} widget");
            cache
                .upsert_symbol(&CachedSymbol {
                    is_test: index < 3,
                    cyclomatic_complexity: Some(index),
                    ..test_symbol("a.rs", &name, &text, "h")
                })
                .unwrap();
        }
        let engine = SearchEngine::new(&cache);
        let mut filters = SearchFilters::default();
        let all = engine.find("widget", &filters, |_| true).unwrap();
        let flags: Vec<bool> = all.results.iter().map(|result| result.is_test).collect();
        assert_eq!(flags, [true, true, true, false]);
        assert_eq!(all.tests_excluded, None);

        filters.exclude_tests = true;
        let found = engine.search_filtered("widget", 1, &filters).unwrap();
        assert_eq!(found[0].symbol_name, "widget_3");
        let excluded = |filters: &SearchFilters, file: &str| {
            let found = engine.find("widget", filters, |path| path == file);
            found.unwrap().tests_excluded
        };
        assert_eq!(excluded(&filters, "a.rs"), Some(3));
        // The count has only the definitions that the other filters accept.
        assert_eq!(excluded(&filters, "b.rs"), Some(0));
        filters.max_complexity = Some(1);
        assert_eq!(excluded(&filters, "a.rs"), Some(2));
    }

    #[test]
    fn the_parts_of_identifiers_are_compared_only_when_no_word_agrees() {
        let cache = EmbeddingCache::in_memory().unwrap();
        for (name, is_test) in [("DoubledReal", false), ("RealTest", true), ("plain", false)] {
            let text = format!("[a.rs] {name}\nvalue");
            cache
                .upsert_symbol(&CachedSymbol {
                    is_test,
                    ..test_symbol("a.rs", name, &text, "h")
                })
                .unwrap();
        }
        let engine = SearchEngine::new(&cache);
        let find = |query: &str, filters: &SearchFilters| {
            let found = engine.find(query, filters, |_| true).unwrap();
            let names: Vec<String> = found
                .results
                .into_iter()
                .map(|result| result.symbol_name)
                .collect();
            (found.matched, names, found.tests_excluded)
        };
        let all = SearchFilters::default();
        let (matched, mut names, _) = find("real", &all);
        names.sort();
        assert_eq!(matched, Some(MatchBasis::IdentifierParts));
        assert_eq!(names, ["DoubledReal", "RealTest"]);

        // `plain` is a full word, so the search does not look at `real`.
        let words = Some(MatchBasis::Words);
        assert_eq!(find("real plain", &all).0, words);
        assert_eq!(find("real plain", &all).1, ["plain"]);
        // A filter removes the only result. The words of the query agree, thus
        // the search does not look for the parts.
        let none = SearchFilters {
            min_score: 1.5,
            ..SearchFilters::default()
        };
        assert_eq!(find("plain", &none), (words, vec![], None));
        assert_eq!(find("absent", &all), (None, vec![], None));

        let production = SearchFilters {
            exclude_tests: true,
            ..SearchFilters::default()
        };
        assert_eq!(
            find("real", &production),
            (
                Some(MatchBasis::IdentifierParts),
                vec!["DoubledReal".to_string()],
                Some(1)
            )
        );
    }

    /// A type is in a list of its own, thus it does not change the results for
    /// a function, and it does not hide that no function agrees.
    #[test]
    fn types_come_only_when_no_function_has_a_word_of_the_query() {
        let cache = EmbeddingCache::in_memory().unwrap();
        for (name, symbol_type, words) in [
            ("area", "function", "circle radius"),
            ("DrawSquare", "function", "value"),
            ("Circle", "struct", "radius"),
            ("Square", "struct", "side"),
        ] {
            let text = format!("[a.rs] {name}\n{words}");
            cache
                .upsert_symbol(&CachedSymbol {
                    symbol_type: symbol_type.to_string(),
                    ..test_symbol("a.rs", name, &text, "h")
                })
                .unwrap();
        }
        let engine = SearchEngine::new(&cache);
        let names = |results: &[SearchResult]| -> Vec<String> {
            let names = results.iter().map(|result| result.symbol_name.clone());
            names.collect()
        };
        let find = |query: &str, kind: SearchKind| {
            let filters = SearchFilters {
                kind,
                ..SearchFilters::default()
            };
            engine.find(query, &filters, |_| true).unwrap()
        };

        let found = find("circle", SearchKind::Function);
        assert_eq!(names(&found.results), ["area"]);
        assert!(found.types.is_none());
        assert_eq!(found.total_symbols, 2);

        // No function has the word `square`. A function has it as a part.
        let found = find("square", SearchKind::Function);
        assert_eq!(found.matched, Some(MatchBasis::IdentifierParts));
        assert_eq!(names(&found.results), ["DrawSquare"]);
        let types = found.types.unwrap();
        assert_eq!(types.matched, MatchBasis::Words);
        assert_eq!(names(&types.results), ["Square"]);
        assert_eq!(types.results[0].symbol_type, "struct");

        let found = find("circle", SearchKind::Type);
        assert_eq!(names(&found.results), ["Circle"]);
        assert_eq!(found.matched, Some(MatchBasis::Words));
        assert!(found.types.is_none());
        assert_eq!(found.total_symbols, 2);
        assert!(find("absent", SearchKind::Function).types.is_none());
    }

    #[test]
    fn test_deduplicate_chunks() {
        let cache = EmbeddingCache::in_memory().unwrap();

        // Insert two chunks of the same function with different content
        for i in 0..2 {
            cache
                .upsert_symbol(&CachedSymbol {
                    file_path: "src/lib.rs".to_string(),
                    symbol_name: "big_func".to_string(),
                    symbol_type: "function".to_string(),
                    is_test: false,
                    parent_name: Some("MyStruct".to_string()),
                    signature: "fn big_func()".to_string(),
                    start_line: 1 + i * 10,
                    end_line: 10 + i * 10,
                    chunk_index: i,
                    definition_line: 0,
                    definition_ordinal: 0,
                    total_chunks: 2,
                    content_hash: format!("h{i}"),
                    enriched_text: format!(
                        "[src/lib.rs] MyStruct::big_func ({}/2)\nfn big_func() {{ chunk {i} with big_func code }}",
                        i + 1
                    ),
                    cyclomatic_complexity: None,
                    cognitive_complexity: None,
                })
                .unwrap();
        }

        // Insert a different function
        cache
            .upsert_symbol(&test_symbol(
                "src/lib.rs",
                "other_func",
                "[src/lib.rs] other_func\nfn other_func() {}",
                "h3",
            ))
            .unwrap();

        let engine = SearchEngine::new(&cache);
        let results = engine.search("big_func", 10).unwrap();

        // big_func should appear once (best chunk), not twice
        let big_func_count = results
            .iter()
            .filter(|r| r.symbol_name == "big_func")
            .count();
        assert_eq!(big_func_count, 1);
    }

    #[test]
    fn test_search_filtered_by_complexity() {
        let cache = EmbeddingCache::in_memory().unwrap();

        // Low complexity function
        cache
            .upsert_symbol(&CachedSymbol {
                file_path: "src/a.rs".to_string(),
                symbol_name: "simple_parse".to_string(),
                symbol_type: "function".to_string(),
                is_test: false,
                parent_name: None,
                signature: "fn simple_parse()".to_string(),
                start_line: 1,
                end_line: 5,
                chunk_index: 0,
                definition_line: 0,
                definition_ordinal: 0,
                total_chunks: 1,
                content_hash: "h1".to_string(),
                enriched_text: "[src/a.rs] simple_parse\nfn simple_parse() { parse }".to_string(),
                cyclomatic_complexity: Some(2),
                cognitive_complexity: Some(1),
            })
            .unwrap();

        // High complexity function
        cache
            .upsert_symbol(&CachedSymbol {
                file_path: "src/b.rs".to_string(),
                symbol_name: "complex_parse".to_string(),
                symbol_type: "function".to_string(),
                is_test: false,
                parent_name: None,
                signature: "fn complex_parse()".to_string(),
                start_line: 1,
                end_line: 100,
                chunk_index: 0,
                definition_line: 0,
                definition_ordinal: 0,
                total_chunks: 1,
                content_hash: "h2".to_string(),
                enriched_text: "[src/b.rs] complex_parse\nfn complex_parse() { parse }".to_string(),
                cyclomatic_complexity: Some(25),
                cognitive_complexity: Some(30),
            })
            .unwrap();

        let engine = SearchEngine::new(&cache);

        // Without filter: both appear
        let all = engine.search("parse", 10).unwrap();
        assert_eq!(all.len(), 2);

        // With max_complexity=10: only simple_parse
        let filters = SearchFilters {
            min_score: 0.0,
            max_complexity: Some(10),
            ..SearchFilters::default()
        };
        let filtered = engine.search_filtered("parse", 10, &filters).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].symbol_name, "simple_parse");
        assert_eq!(filtered[0].cyclomatic_complexity, Some(2));
    }
}
