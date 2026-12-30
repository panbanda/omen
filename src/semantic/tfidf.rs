//! Pure-Rust TF-IDF engine for semantic code search.
//!
//! Uses sublinear TF (1 + ln(tf)), smooth IDF (sklearn-compatible), unigram + bigram
//! tokenization, and L2-normalized sparse vectors for cosine similarity via dot product.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, OnceLock};

use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::tokenize::tokenize;

/// Metadata for an indexed document.
#[derive(Debug, Clone)]
pub struct DocMeta {
    pub file_path: String,
    pub symbol_name: String,
    pub symbol_type: String,
    pub signature: String,
    /// The first line of the definition. A sub-chunk has its own `start_line`.
    pub definition_line: u32,
    /// The position of the definition among the definitions of one name on one line.
    pub definition_ordinal: u32,
    /// The first line of the definition, not of the chunk.
    pub start_line: u32,
    pub end_line: u32,
    pub cyclomatic_complexity: Option<u32>,
    pub cognitive_complexity: Option<u32>,
    /// The definition is test code. See `crate::index::test_code`.
    pub is_test: bool,
}

/// The terms that a search compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchBasis {
    /// Each full word: `DoubledReal` is one word.
    Words,
    /// Each part of an identifier, and the full identifier: `DoubledReal` has
    /// `doubled`, `real`, and `doubledreal`. See [`super::tokenize`].
    IdentifierParts,
}

impl MatchBasis {
    fn words_of(self, text: &str) -> Vec<Cow<'_, str>> {
        match self {
            Self::Words => words_of(text),
            Self::IdentifierParts => tokenize(text).into_iter().map(Cow::Owned).collect(),
        }
    }

    /// True if a document has a word of the query. The answer is that of
    /// `has_term_of` of an engine with these documents, because a pair of
    /// words is in a document only when each of its words is. The function
    /// makes no engine, thus it is much faster.
    fn has_word_of(self, query: &str, docs: &[(String, DocMeta)]) -> bool {
        let wanted: HashSet<Cow<'_, str>> = self.words_of(query).into_iter().collect();
        !wanted.is_empty()
            && docs.par_iter().any(|(text, _)| {
                let mut words = self.words_of(text).into_iter();
                words.any(|word| wanted.contains(&word))
            })
    }
}

/// Sparse vector: parallel arrays of column indices and values.
#[derive(Debug, Clone)]
struct SparseVec {
    indices: Vec<u32>,
    values: Vec<f32>,
}

impl SparseVec {
    fn dot(&self, other: &SparseVec) -> f32 {
        let mut sum = 0.0f32;
        let (mut i, mut j) = (0, 0);
        while i < self.indices.len() && j < other.indices.len() {
            match self.indices[i].cmp(&other.indices[j]) {
                std::cmp::Ordering::Equal => {
                    sum += self.values[i] * other.values[j];
                    i += 1;
                    j += 1;
                }
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
            }
        }
        sum
    }

    fn l2_normalize(&mut self) {
        let norm: f32 = self.values.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 {
            for v in &mut self.values {
                *v /= norm;
            }
        }
    }
}

/// A term of the corpus: one word, or two consecutive words. The value has the
/// number of the first word, and the number of the second word plus 1. The
/// second part is 0 for one word. Thus the order of the keys is the byte order
/// of the terms, because a space comes before each word character.
type TermKey = (u32, u32);

/// TF-IDF engine. Fits a vocabulary from a corpus, then supports search queries.
pub struct TfidfEngine {
    basis: MatchBasis,
    /// Each word of the corpus, in byte order. The position is the word number.
    words: Vec<String>,
    /// Each term of the corpus, in the order of the keys, with its column.
    terms: Vec<(TermKey, u32)>,
    /// The position in `terms` of the first term of each word, and the length
    /// of `terms` at the end.
    first_terms: Vec<usize>,
    idf: Vec<f32>,
    doc_vectors: Vec<SparseVec>,
    doc_meta: Vec<DocMeta>,
}

impl TfidfEngine {
    /// Build a TF-IDF engine that compares full words.
    pub fn fit(docs: &[(String, DocMeta)]) -> Self {
        Self::fit_by(MatchBasis::Words, docs)
    }

    /// Build a TF-IDF engine from a corpus of (text, metadata) pairs.
    ///
    /// The vocabulary has each term of the corpus. A term that only one
    /// document has, such as the name of a function, selects that document.
    pub fn fit_by(basis: MatchBasis, docs: &[(String, DocMeta)]) -> Self {
        let n = docs.len() as f32;

        let doc_words: Vec<Vec<Cow<'_, str>>> = docs
            .par_iter()
            .map(|(text, _)| basis.words_of(text))
            .collect();
        let mut words: Vec<&str> = doc_words
            .par_iter()
            .fold(HashSet::new, |mut seen: HashSet<&str>, words| {
                seen.extend(words.iter().map(|word| &**word));
                seen
            })
            .reduce(HashSet::new, |mut left, mut right| {
                if left.len() < right.len() {
                    std::mem::swap(&mut left, &mut right);
                }
                left.extend(right);
                left
            })
            .into_iter()
            .collect();
        words.par_sort_unstable();
        let numbers: HashMap<&str, u32> = words
            .iter()
            .enumerate()
            .map(|(number, word)| (*word, number as u32))
            .collect();

        // The terms of each document, with the number of their occurrences.
        let doc_terms: Vec<Vec<(TermKey, u32)>> = doc_words
            .par_iter()
            .map(|words| {
                let numbers: Vec<Option<u32>> = words
                    .iter()
                    .map(|word| numbers.get(&**word).copied())
                    .collect();
                count_equal(term_keys(&numbers))
            })
            .collect();

        // The number of documents that have each term.
        let mut keys: Vec<TermKey> = Vec::with_capacity(doc_terms.iter().map(Vec::len).sum());
        keys.extend(doc_terms.iter().flatten().map(|(key, _)| *key));
        keys.par_sort_unstable();
        let frequencies = count_equal_sorted(&keys);
        drop(keys);

        // The column order is the document frequency, highest first, and then
        // the term. A sum of `f32` values depends on the order of its parts,
        // so this order is a part of the score.
        let mut columns: Vec<u32> = (0..frequencies.len() as u32).collect();
        columns.par_sort_by_key(|position| Reverse(frequencies[*position as usize].1));
        // Smooth IDF: ln(1 + n/(1+df)) + 1
        let idf: Vec<f32> = columns
            .iter()
            .map(|position| {
                let frequency = frequencies[*position as usize].1;
                (1.0 + n / (1.0 + frequency as f32)).ln() + 1.0
            })
            .collect();
        let mut terms: Vec<(TermKey, u32)> = frequencies.iter().map(|(key, _)| (*key, 0)).collect();
        for (column, position) in columns.iter().enumerate() {
            terms[*position as usize].1 = column as u32;
        }
        let mut first_terms = Vec::with_capacity(words.len() + 1);
        for number in 0..=words.len() as u32 {
            first_terms.push(terms.partition_point(|((first, _), _)| *first < number));
        }

        let mut engine = Self {
            basis,
            words: words.into_iter().map(str::to_string).collect(),
            terms,
            first_terms,
            idf,
            doc_vectors: Vec::new(),
            doc_meta: docs.iter().map(|(_, meta)| meta.clone()).collect(),
        };
        engine.doc_vectors = doc_terms
            .par_iter()
            .map(|terms| engine.vector(terms))
            .collect();
        engine
    }

    /// The number of documents.
    pub fn len(&self) -> usize {
        self.doc_meta.len()
    }

    /// True if the engine has no documents.
    pub fn is_empty(&self) -> bool {
        self.doc_meta.is_empty()
    }

    /// The column of a term, if the corpus has the term.
    fn column(&self, key: TermKey) -> Option<u32> {
        let first = key.0 as usize;
        let range = self.first_terms[first]..self.first_terms[first + 1];
        let terms = &self.terms[range];
        let position = terms.binary_search_by_key(&key, |(key, _)| *key).ok()?;
        Some(terms[position].1)
    }

    /// The TF-IDF vector of counted terms, L2-normalized. A term that the
    /// corpus does not have is not in the vector.
    fn vector(&self, terms: &[(TermKey, u32)]) -> SparseVec {
        let mut columns: Vec<(u32, u32)> = terms
            .iter()
            .filter_map(|(key, count)| Some((self.column(*key)?, *count)))
            .collect();
        columns.sort_unstable();
        let mut vector = SparseVec {
            indices: columns.iter().map(|(column, _)| *column).collect(),
            // Sublinear TF: 1 + ln(tf)
            values: columns
                .iter()
                .map(|(column, count)| (1.0 + (*count as f32).ln()) * self.idf[*column as usize])
                .collect(),
        };
        vector.l2_normalize();
        vector
    }

    /// The vector of a query.
    fn query_vector(&self, query: &str) -> SparseVec {
        let numbers: Vec<Option<u32>> = self
            .basis
            .words_of(query)
            .iter()
            .map(|word| {
                let position = self
                    .words
                    .binary_search_by(|known| known.as_str().cmp(&**word))
                    .ok()?;
                Some(position as u32)
            })
            .collect();
        self.vector(&count_equal(term_keys(&numbers)))
    }

    /// True if a document has a term of the query.
    pub fn has_term_of(&self, query: &str) -> bool {
        !self.query_vector(query).indices.is_empty()
    }

    /// A total order for two hits: the higher score first, then the file, the
    /// line, the name, the ordinal, and the chunk line. Thus equal scores give
    /// one order in each run.
    fn compare_hits(&self, left: (usize, f32), right: (usize, f32)) -> std::cmp::Ordering {
        let key = |index: usize| {
            let meta = &self.doc_meta[index];
            (
                &meta.file_path,
                meta.definition_line,
                &meta.symbol_name,
                meta.definition_ordinal,
                meta.start_line,
            )
        };
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| key(left.0).cmp(&key(right.0)))
    }

    /// Each document that has a term of the query, with its score. The best
    /// document is first.
    pub(super) fn ranked(&self, query: &str) -> Vec<(&DocMeta, f32)> {
        let query_vec = self.query_vector(query);
        if query_vec.indices.is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(usize, f32)> = self
            .doc_vectors
            .par_iter()
            .enumerate()
            .map(|(i, doc_vec)| (i, query_vec.dot(doc_vec)))
            .filter(|(_, score)| *score > 0.0)
            .collect();
        scored.par_sort_by(|a, b| self.compare_hits(*a, *b));
        scored
            .into_iter()
            .map(|(i, score)| (&self.doc_meta[i], score))
            .collect()
    }

    /// Search for the top-k documents most similar to the query.
    pub fn search(&self, query: &str, top_k: usize) -> Vec<(DocMeta, f32)> {
        self.ranked(query)
            .into_iter()
            .take(top_k)
            .map(|(meta, score)| (meta.clone(), score))
            .collect()
    }

    /// Search within a specific set of files.
    pub fn search_in_files(
        &self,
        query: &str,
        files: &[&str],
        top_k: usize,
    ) -> Vec<(DocMeta, f32)> {
        self.ranked(query)
            .into_iter()
            .filter(|(meta, _)| files.contains(&meta.file_path.as_str()))
            .take(top_k)
            .map(|(meta, score)| (meta.clone(), score))
            .collect()
    }
}

/// The documents of one search, and the engines that omen fitted from them.
/// The fit is most of the time of a search, thus omen fits an engine only when
/// a query needs it.
pub struct Corpus {
    docs: Vec<(String, DocMeta)>,
    words: OnceLock<TfidfEngine>,
    parts: OnceLock<TfidfEngine>,
}

impl Corpus {
    pub fn new(docs: Vec<(String, DocMeta)>) -> Self {
        Self {
            docs,
            words: OnceLock::new(),
            parts: OnceLock::new(),
        }
    }

    /// The number of documents.
    pub fn len(&self) -> usize {
        self.docs.len()
    }

    /// True if the corpus has no documents.
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    /// The engine that compares the terms of a basis.
    pub fn engine(&self, basis: MatchBasis) -> &TfidfEngine {
        let fitted = self.fitted(basis);
        if let Some(engine) = fitted.get() {
            return engine;
        }
        // Fitting uses Rayon, which can schedule another query on this thread.
        // Finish the parallel work before taking the initialization lock.
        let engine = TfidfEngine::fit_by(basis, &self.docs);
        fitted.get_or_init(|| engine)
    }

    fn fitted(&self, basis: MatchBasis) -> &OnceLock<TfidfEngine> {
        match basis {
            MatchBasis::Words => &self.words,
            MatchBasis::IdentifierParts => &self.parts,
        }
    }

    /// The first basis for which a document has a term of the query, with its
    /// engine: the full words, and then the parts of the identifiers.
    pub fn matching(&self, query: &str) -> Option<(&TfidfEngine, MatchBasis)> {
        [MatchBasis::Words, MatchBasis::IdentifierParts]
            .into_iter()
            .find(|basis| match self.fitted(*basis).get() {
                Some(engine) => engine.has_term_of(query),
                None => basis.has_word_of(query, &self.docs),
            })
            .map(|basis| (self.engine(basis), basis))
    }
}

/// The words of a text in lowercase. A word is a sequence of word characters:
/// letters, digits, and underscores.
fn words_of(text: &str) -> Vec<Cow<'_, str>> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").expect("valid regex"));

    if text.is_ascii() {
        // The ASCII characters of `\w` are these. The division is much faster
        // than the expression.
        return text
            .split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
            .filter(|word| !word.is_empty())
            .map(|word| {
                if word.bytes().any(|byte| byte.is_ascii_uppercase()) {
                    Cow::Owned(word.to_ascii_lowercase())
                } else {
                    Cow::Borrowed(word)
                }
            })
            .collect();
    }
    WORD.find_iter(text)
        .map(|word| Cow::Owned(word.as_str().to_lowercase()))
        .collect()
}

/// The terms of a sequence of words: each word, and each pair of consecutive
/// words. `None` is a word that the corpus does not have.
fn term_keys(words: &[Option<u32>]) -> Vec<TermKey> {
    let mut keys: Vec<TermKey> = words.iter().flatten().map(|word| (*word, 0)).collect();
    keys.extend(
        words
            .windows(2)
            .filter_map(|pair| Some((pair[0]?, pair[1]? + 1))),
    );
    keys
}

/// Each different key with the number of its occurrences, in the order of the keys.
fn count_equal(mut keys: Vec<TermKey>) -> Vec<(TermKey, u32)> {
    keys.sort_unstable();
    count_equal_sorted(&keys)
}

fn count_equal_sorted(keys: &[TermKey]) -> Vec<(TermKey, u32)> {
    keys.chunk_by(PartialEq::eq)
        .map(|equal| (equal[0], equal.len() as u32))
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn concurrent_queries_share_the_first_fitted_engine() {
        let (done, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let docs = (0..64)
                .map(|_| ("some_value".to_string(), make_meta("some_value")))
                .collect();
            let corpus = Corpus::new(docs);
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap();
            let shared = pool.install(|| {
                let engines: Vec<_> = (0..16)
                    .into_par_iter()
                    .map(|_| corpus.engine(MatchBasis::Words))
                    .collect();
                engines
                    .iter()
                    .all(|engine| std::ptr::eq(*engine, engines[0]))
            });
            done.send(shared).unwrap();
        });
        assert!(result
            .recv_timeout(std::time::Duration::from_secs(30))
            .unwrap());
    }
    use super::*;

    #[test]
    fn a_part_of_an_identifier_is_a_term_only_by_identifier_parts() {
        let docs = [
            ("doubledReal(value)".to_string(), make_meta("doubledReal")),
            ("other_name(value)".to_string(), make_meta("other_name")),
        ];
        let words = TfidfEngine::fit(&docs);
        let parts = TfidfEngine::fit_by(MatchBasis::IdentifierParts, &docs);
        assert!(!words.has_term_of("real"));
        assert!(words.search("real", 10).is_empty());
        assert!(words.has_term_of("doubledreal"));
        assert!(parts.has_term_of("real"));
        let found = parts.search("real", 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0.symbol_name, "doubledReal");
        assert!(!parts.has_term_of("absent"));
        assert!(!parts.has_term_of(""));
    }

    /// The scan of the documents agrees with the engine for each query, and a
    /// query that finds nothing makes no engine.
    #[test]
    fn a_corpus_selects_the_basis_that_the_engines_select() {
        let docs = || {
            ["doubledReal(value) größe", "_hidden(other_name)", ""]
                .map(|text| (text.to_string(), make_meta("f")))
                .to_vec()
        };
        let engines = [MatchBasis::Words, MatchBasis::IdentifierParts]
            .map(|basis| (TfidfEngine::fit_by(basis, &docs()), basis));
        for query in [
            "",
            "+",
            "real",
            "REAL value",
            "doubledreal",
            "value absent",
            "absent value",
            "absent",
            "hidden",
            "_hidden",
            "name",
            "other name",
            "größe",
            "GRÖSSE",
            "real größe",
        ] {
            let expected = engines
                .iter()
                .find(|(engine, _)| engine.has_term_of(query))
                .map(|(_, basis)| *basis);
            let corpus = Corpus::new(docs());
            let basis = || corpus.matching(query).map(|(_, basis)| basis);
            assert_eq!(basis(), expected, "{query:?}");
            let fitted = [&corpus.words, &corpus.parts].map(|engine| engine.get().is_some());
            let wanted = |basis| expected == Some(basis);
            let wanted = [MatchBasis::Words, MatchBasis::IdentifierParts].map(wanted);
            assert_eq!(fitted, wanted, "{query:?}");
            // The answer of the engines that the corpus keeps is the same.
            for one in [MatchBasis::Words, MatchBasis::IdentifierParts] {
                corpus.engine(one);
            }
            assert_eq!(basis(), expected, "{query:?}");
        }
    }

    fn make_meta(name: &str) -> DocMeta {
        DocMeta {
            file_path: "test.rs".to_string(),
            symbol_name: name.to_string(),
            symbol_type: "function".to_string(),
            signature: format!("fn {}()", name),
            definition_line: 1,
            definition_ordinal: 0,
            start_line: 1,
            end_line: 5,
            cyclomatic_complexity: None,
            cognitive_complexity: None,
            is_test: false,
        }
    }

    /// The definition of the scores: a plain fit with text terms, one text at
    /// a time, with a hash map for each step.
    struct PlainEngine {
        vocab: HashMap<String, u32>,
        idf: Vec<f32>,
        doc_vectors: Vec<SparseVec>,
    }

    impl PlainEngine {
        fn tokens(text: &str) -> Vec<String> {
            let words: Vec<String> = Regex::new(r"\w+")
                .unwrap()
                .find_iter(text)
                .map(|word| word.as_str().to_lowercase())
                .collect();
            let mut tokens = words.clone();
            tokens.extend(words.windows(2).map(|pair| pair.join(" ")));
            tokens
        }

        fn fit(texts: &[&str]) -> Self {
            let mut frequencies: HashMap<String, u32> = HashMap::new();
            for text in texts {
                for term in Self::tokens(text).into_iter().collect::<HashSet<_>>() {
                    *frequencies.entry(term).or_insert(0) += 1;
                }
            }
            let mut terms: Vec<(String, u32)> = frequencies.into_iter().collect();
            terms.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let n = texts.len() as f32;
            let mut engine = Self {
                idf: terms
                    .iter()
                    .map(|(_, count)| (1.0 + n / (1.0 + *count as f32)).ln() + 1.0)
                    .collect(),
                vocab: terms
                    .into_iter()
                    .enumerate()
                    .map(|(column, (term, _))| (term, column as u32))
                    .collect(),
                doc_vectors: Vec::new(),
            };
            engine.doc_vectors = texts.iter().map(|text| engine.vector(text)).collect();
            engine
        }

        fn vector(&self, text: &str) -> SparseVec {
            let mut counts: std::collections::BTreeMap<u32, u32> = Default::default();
            for token in Self::tokens(text) {
                if let Some(column) = self.vocab.get(&token) {
                    *counts.entry(*column).or_insert(0) += 1;
                }
            }
            let mut vector = SparseVec {
                indices: counts.keys().copied().collect(),
                values: counts
                    .iter()
                    .map(|(column, count)| {
                        (1.0 + (*count as f32).ln()) * self.idf[*column as usize]
                    })
                    .collect(),
            };
            vector.l2_normalize();
            vector
        }
    }

    /// The scores must be equal in each bit, because a different last bit can
    /// change the order of two results.
    #[test]
    fn the_scores_are_equal_to_the_scores_of_the_plain_fit() {
        // The functions of this file and texts that are not ASCII.
        let source = include_str!("tfidf.rs");
        let mut texts: Vec<&str> = source.split("\n\n").collect();
        texts.extend([
            "",
            "???",
            "fn größe(ΣΑΣ: Übung) { naïve ΣΑΣ ﬁn }",
            "İstanbul ISTANBUL istanbul e\u{301}tude",
            "一二 三 snake_case _x __ a_b a b",
            "a b a b a",
        ]);
        let docs: Vec<(String, DocMeta)> = texts
            .iter()
            .enumerate()
            .map(|(index, text)| (text.to_string(), make_meta(&format!("d{index:04}"))))
            .collect();
        let engine = TfidfEngine::fit(&docs);
        let plain = PlainEngine::fit(&texts);
        assert_eq!(engine.terms.len(), plain.vocab.len());
        for (index, (left, right)) in engine
            .doc_vectors
            .iter()
            .zip(&plain.doc_vectors)
            .enumerate()
        {
            assert_eq!(left.indices, right.indices, "{}", texts[index]);
            let bits = |vector: &SparseVec| -> Vec<u32> {
                vector.values.iter().map(|value| value.to_bits()).collect()
            };
            assert_eq!(bits(left), bits(right), "{}", texts[index]);
        }
        for query in ["fit the engine", "ΣΑΣ größe", "unknownword a b", "a_b", ""] {
            let (left, right) = (engine.query_vector(query), plain.vector(query));
            assert_eq!(left.indices, right.indices, "{query}");
            assert_eq!(left.values, right.values, "{query}");
        }
    }

    #[test]
    fn a_word_is_a_sequence_of_word_characters_in_lowercase() {
        assert_eq!(words_of("Hello, WORLD!"), ["hello", "world"]);
        assert_eq!(
            words_of("parse_file_content(x9)"),
            ["parse_file_content", "x9"]
        );
        assert_eq!(words_of("Straße-ÉTUDE"), ["straße", "étude"]);
        assert!(words_of("").is_empty());
        assert!(words_of("+-* ()").is_empty());
    }

    #[test]
    fn a_query_agrees_with_a_pair_of_words() {
        let docs = vec![
            ("alpha beta gamma".to_string(), make_meta("pair")),
            ("beta alpha gamma".to_string(), make_meta("reverse")),
        ];
        let results = TfidfEngine::fit(&docs).search("alpha beta", 2);
        assert_eq!(results[0].0.symbol_name, "pair");
        assert!(results[0].1 > results[1].1);
    }

    #[test]
    fn test_sparse_vec_dot_identical() {
        let a = SparseVec {
            indices: vec![0, 1],
            values: vec![1.0, 0.0],
        };
        let b = SparseVec {
            indices: vec![0, 1],
            values: vec![1.0, 0.0],
        };
        assert!((a.dot(&b) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_sparse_vec_dot_orthogonal() {
        let a = SparseVec {
            indices: vec![0],
            values: vec![1.0],
        };
        let b = SparseVec {
            indices: vec![1],
            values: vec![1.0],
        };
        assert!(a.dot(&b).abs() < 1e-6);
    }

    #[test]
    fn test_sparse_vec_l2_normalize() {
        let mut v = SparseVec {
            indices: vec![0, 1],
            values: vec![3.0, 4.0],
        };
        v.l2_normalize();
        let norm: f32 = v.values.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_sparse_vec_l2_normalize_zero() {
        let mut v = SparseVec {
            indices: vec![0],
            values: vec![0.0],
        };
        v.l2_normalize();
        assert_eq!(v.values[0], 0.0);
    }

    #[test]
    fn test_fit_empty_corpus() {
        let engine = TfidfEngine::fit(&[]);
        assert!(engine.doc_vectors.is_empty());
        assert!(engine.doc_meta.is_empty());
    }

    #[test]
    fn test_fit_single_doc() {
        let docs = vec![("parse file".to_string(), make_meta("parse_file"))];
        let engine = TfidfEngine::fit(&docs);
        assert_eq!(engine.doc_vectors.len(), 1);
        assert_eq!(engine.doc_meta.len(), 1);
        assert!(!engine.terms.is_empty());
    }

    #[test]
    fn test_search_returns_results() {
        let docs = vec![
            (
                "fn parse_source_code(source: &str) { tree_sitter_parse(source) }".to_string(),
                make_meta("parse_source_code"),
            ),
            (
                "fn format_output(data: &Data) { println!(\"{}\", data) }".to_string(),
                make_meta("format_output"),
            ),
            (
                "fn compute_hash(input: &[u8]) -> Hash { blake3::hash(input) }".to_string(),
                make_meta("compute_hash"),
            ),
        ];

        let engine = TfidfEngine::fit(&docs);
        let results = engine.search("parse source code", 2);

        assert!(!results.is_empty());
        assert_eq!(results[0].0.symbol_name, "parse_source_code");
    }

    #[test]
    fn test_search_respects_top_k() {
        let docs: Vec<_> = (0..10)
            .map(|i| {
                (
                    format!("fn func_{i}() {{ code_{i} }}"),
                    make_meta(&format!("func_{i}")),
                )
            })
            .collect();

        let engine = TfidfEngine::fit(&docs);
        let results = engine.search("func", 3);
        assert!(results.len() <= 3);
    }

    #[test]
    fn a_document_without_a_query_term_is_not_a_result() {
        let docs = vec![
            ("alpha beta".to_string(), make_meta("a")),
            ("gamma delta".to_string(), make_meta("b")),
        ];
        let engine = TfidfEngine::fit(&docs);
        let names: Vec<String> = engine
            .search("alpha", 10)
            .into_iter()
            .map(|(meta, _)| meta.symbol_name)
            .collect();
        assert_eq!(names, vec!["a"]);
        assert!(engine.search("omega", 10).is_empty());
        assert!(engine.search_in_files("omega", &["test.rs"], 10).is_empty());
    }

    #[test]
    fn equal_scores_are_in_the_order_of_file_line_and_name() {
        let place = |file: &str, line: u32, name: &str| {
            let mut meta = make_meta(name);
            meta.file_path = file.to_string();
            meta.definition_line = line;
            ("same text".to_string(), meta)
        };
        let docs = vec![
            place("z.rs", 1, "a"),
            place("a.rs", 9, "b"),
            place("a.rs", 2, "z"),
            place("a.rs", 2, "c"),
        ];
        let engine = TfidfEngine::fit(&docs);
        let order = |hits: Vec<(DocMeta, f32)>| -> Vec<(String, u32, String)> {
            hits.into_iter()
                .map(|(meta, _)| (meta.file_path, meta.definition_line, meta.symbol_name))
                .collect()
        };
        let expected: Vec<(String, u32, String)> = vec![
            ("a.rs".to_string(), 2, "c".to_string()),
            ("a.rs".to_string(), 2, "z".to_string()),
            ("a.rs".to_string(), 9, "b".to_string()),
            ("z.rs".to_string(), 1, "a".to_string()),
        ];
        assert_eq!(order(engine.search("same", 10)), expected);
        let files = ["a.rs", "z.rs"];
        assert_eq!(order(engine.search_in_files("same", &files, 10)), expected);
    }

    #[test]
    fn test_search_in_files() {
        let docs = vec![
            ("parse file".to_string(), {
                let mut m = make_meta("parse_file");
                m.file_path = "src/parser.rs".to_string();
                m
            }),
            ("parse config".to_string(), {
                let mut m = make_meta("parse_config");
                m.file_path = "src/config.rs".to_string();
                m
            }),
        ];

        let engine = TfidfEngine::fit(&docs);
        let results = engine.search_in_files("parse", &["src/parser.rs"], 10);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0.file_path, "src/parser.rs");
    }

    #[test]
    fn test_search_empty_query() {
        let docs = vec![("fn foo() {}".to_string(), make_meta("foo"))];
        let engine = TfidfEngine::fit(&docs);
        // Punctuation-only query produces no word tokens
        let results = engine.search("???", 10);
        // Should not panic; scores will be 0
        for (_, score) in &results {
            assert!(*score == 0.0);
        }
    }

    #[test]
    fn test_idf_discriminates() {
        // "common" appears in all docs, "rare" in only one.
        // Searching for "rare" should rank the doc containing it first.
        let docs = vec![
            ("common word alpha".to_string(), make_meta("a")),
            ("common word beta".to_string(), make_meta("b")),
            ("common word rare gamma".to_string(), make_meta("c")),
        ];

        let engine = TfidfEngine::fit(&docs);
        let results = engine.search("rare", 3);

        assert_eq!(results[0].0.symbol_name, "c");
    }

    #[test]
    fn test_normalized_vectors_have_unit_length() {
        let docs = vec![
            ("fn alpha() { code }".to_string(), make_meta("alpha")),
            ("fn beta() { more code }".to_string(), make_meta("beta")),
        ];

        let engine = TfidfEngine::fit(&docs);
        for vec in &engine.doc_vectors {
            if !vec.values.is_empty() {
                let norm: f32 = vec.values.iter().map(|v| v * v).sum::<f32>().sqrt();
                assert!(
                    (norm - 1.0).abs() < 1e-5,
                    "vector not unit length: {}",
                    norm
                );
            }
        }
    }

    #[test]
    fn a_term_of_one_document_selects_it_in_a_large_corpus() {
        // Many documents have the terms of the first kind, and only one
        // document has the name.
        let mut docs: Vec<(String, DocMeta)> = (0..300)
            .map(|index| {
                let text: String = (0..100)
                    .map(|word| format!("shared{} ", (index * 100 + word) % 12_000))
                    .collect();
                (text, make_meta(&format!("f{index}")))
            })
            .collect();
        docs.extend(docs.clone());
        docs.push((
            "fn is_safe_fixture_path() {}".to_string(),
            make_meta("rare"),
        ));
        let engine = TfidfEngine::fit(&docs);
        assert!(engine.terms.len() > 10_000, "{}", engine.terms.len());
        let results = engine.search("is_safe_fixture_path", 3);
        let names: Vec<&str> = results
            .iter()
            .map(|(meta, _)| meta.symbol_name.as_str())
            .collect();
        assert_eq!(names, ["rare"]);
    }
}
