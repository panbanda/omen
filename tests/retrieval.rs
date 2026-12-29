//! Retrieval gate. `tests/fixtures/retrieval/corpus.json` holds labelled
//! search queries for the truth fixture cases. This test runs the search
//! engine for each query and compares the results with the labels.
//!
//! `expected_failures.json` lists the queries for which the engine does not
//! give an acceptable symbol. The test fails if a failure is not in the list,
//! or if a listed query is now correct.
//!
//! `ranks.json` holds the rank of the best acceptable symbol of each query.
//! The test fails if a rank is worse or better than the recorded rank.
//!
//! To write the two files again from the current results, run:
//!
//! ```sh
//! OMEN_TRUTH_BLESS=1 cargo test --test retrieval
//! ```
//!
//! Then examine the diff. A new entry is permitted only for a new query.
//!
//! A query of the base branch must not change, and each label that it expects
//! must keep its file, name, and start line in `labels.json`. Thus a change of
//! a truth fixture that moves a symbol needs new queries. To correct a query,
//! move it to `retired` in the corpus, with its type, text, expected labels,
//! their locations in the base labels, and a reason. Then add a new query with
//! a new id. A query that has the text and the expected locations of a retired
//! query is not a new query.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use omen::benchmark::accepted::{check_accepted_ranks, load_accepted, AcceptedRankRegression};
use omen::benchmark::retrieval::{
    assertions, check_ranks, expected_locations, ledger_growth_accepting,
    metrics_by_language_and_type, rank_baseline, rank_regressions, render_table, validate,
    worst_case_order, Corpus, Outcome, RankEntry, Revision,
};
use omen::benchmark::truth::{bless, check_ledger, Labels, LedgerEntry, Location};
use omen::config::Config;
use omen::semantic::search::{SearchFilters, SearchKind, SearchOutput, SearchResult};
use omen::semantic::tfidf::MatchBasis;
use omen::semantic::{SearchConfig, SemanticSearch};

const CORPUS_FILE: &str = "corpus.json";
const LEDGER_FILE: &str = "expected_failures.json";
const RANKS_FILE: &str = "ranks.json";
const BLESS_TRACKING: &str = "phase-4-search";

fn retrieval_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/retrieval")
}

fn truth_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/truth")
}

fn load_corpus(root: &Path) -> Corpus {
    let path = root.join(CORPUS_FILE);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn load_ledger(root: &Path) -> Vec<LedgerEntry> {
    match std::fs::read_to_string(root.join(LEDGER_FILE)) {
        Ok(text) => serde_json::from_str(&text).expect("the ledger must be valid JSON"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("{LEDGER_FILE}: {error}"),
    }
}

fn load_ranks(root: &Path) -> Vec<RankEntry> {
    match std::fs::read_to_string(root.join(RANKS_FILE)) {
        Ok(text) => serde_json::from_str(&text).expect("the rank baseline must be valid JSON"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("{RANKS_FILE}: {error}"),
    }
}

/// The labels of each case of the corpus, with the `case` value as the key.
fn load_labels(corpus: &Corpus) -> BTreeMap<String, Labels> {
    load_labels_from(&truth_root(), corpus)
}

/// The labels of each case of the corpus below the truth fixture directory
/// `truth`.
fn load_labels_from(truth: &Path, corpus: &Corpus) -> BTreeMap<String, Labels> {
    corpus
        .cases
        .iter()
        .map(|case| {
            let path = truth.join(&case.case).join("labels.json");
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let labels = serde_json::from_str(&text)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            (case.case.clone(), labels)
        })
        .collect()
}

/// Run each query of the corpus through the search engine.
///
/// The source files of a case are the documents. The index is in a temporary
/// directory, so the fixture directory does not change.
fn run_engine(corpus: &Corpus, labels: &BTreeMap<String, Labels>) -> Vec<Outcome> {
    let mut outcomes = Vec::new();
    for case in &corpus.cases {
        let index_directory = tempfile::tempdir().unwrap();
        let config = SearchConfig {
            cache_path: Some(index_directory.path().join("search.db")),
            ..SearchConfig::default()
        };
        let search = SemanticSearch::new(&config, truth_root().join(&case.case)).unwrap();
        search.index(&Config::default()).unwrap();

        for query in &case.queries {
            // The complete list, with the default minimum score of the engine.
            // The cut at a rank occurs after the worst-case order.
            let search_in = |kind| {
                let filters = SearchFilters {
                    kind,
                    ..SearchFilters::default()
                };
                search
                    .search_filtered(&query.query, Some(usize::MAX), &filters)
                    .unwrap()
            };
            let output = search_in(query.kind);
            check_the_list_of_types(&output, &search_in(SearchKind::Type), &query.id);
            let expected = expected_locations(query, &labels[&case.case]);
            // The engine has no rule for results of equal score, and their
            // order changes between runs. The worst-case order makes the gate
            // give one result.
            let scored = output
                .results
                .into_iter()
                .map(|result| {
                    let location = Location {
                        file: result.file,
                        name: result.symbol_name,
                        start_line: result.start_line,
                    };
                    (result.score, location)
                })
                .collect();
            outcomes.push(Outcome {
                language: case.language.clone(),
                id: query.id.clone(),
                query_type: query.query_type,
                ranked: worst_case_order(scored, &expected),
                expected,
            });
        }
    }
    outcomes
}

/// A search for functions gives the types only when no function has a word of
/// the query. The list is then the result of the search for types. A negative
/// query finds nothing in the two lists.
fn check_the_list_of_types(output: &SearchOutput, types: &SearchOutput, id: &str) {
    let rows = |results: &[SearchResult]| serde_json::to_value(results).unwrap();
    let functions_have_a_word = output.matched == Some(MatchBasis::Words);
    if output.kind == SearchKind::Type || functions_have_a_word {
        assert!(output.types.is_empty(), "{id}");
    } else {
        assert_eq!(rows(&output.types), rows(&types.results), "{id}");
        assert_eq!(output.types_match, types.matched, "{id}");
    }
    if id.starts_with("x-") {
        assert!(types.results.is_empty(), "{id}");
    }
}

/// The cases of the directory have a `host`, as Vue components do. The
/// semantic search does not read the files of a host yet.
fn is_host_directory(directory: &std::path::Path) -> bool {
    std::fs::read_dir(directory).unwrap().any(|case| {
        let labels = case.unwrap().path().join("labels.json");
        std::fs::read_to_string(labels)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|labels| labels.get("host").is_some())
    })
}

#[test]
fn the_corpus_is_complete_for_each_language() {
    let corpus = load_corpus(&retrieval_root());
    let problems = validate(&corpus, &load_labels(&corpus));
    assert!(problems.is_empty(), "{}", problems.join("\n"));

    // Each truth case is a document set. A new language needs queries.
    let with_queries: BTreeSet<&str> = corpus.cases.iter().map(|case| case.case.as_str()).collect();
    let mut without_queries = Vec::new();
    for language in std::fs::read_dir(truth_root()).unwrap() {
        let language = language.unwrap().path();
        if !language.is_dir() || is_host_directory(&language) {
            continue;
        }
        let case = format!("{}/basics", language.file_name().unwrap().to_string_lossy());
        if !with_queries.contains(case.as_str()) {
            without_queries.push(case);
        }
    }
    without_queries.sort();
    assert!(
        without_queries.is_empty(),
        "add queries for: {without_queries:?}"
    );
}

#[test]
fn search_results_agree_with_the_labels_or_the_ledger() {
    let root = retrieval_root();
    let corpus = load_corpus(&root);
    let outcomes = run_engine(&corpus, &load_labels(&corpus));
    let assertions = assertions(&outcomes);

    if std::env::var_os("OMEN_TRUTH_BLESS").is_some() {
        let blessed = bless(&assertions, &load_ledger(&root), BLESS_TRACKING);
        let mut text = serde_json::to_string_pretty(&blessed).unwrap();
        text.push('\n');
        std::fs::write(root.join(LEDGER_FILE), text).unwrap();

        let mut text = serde_json::to_string_pretty(&rank_baseline(&outcomes)).unwrap();
        text.push('\n');
        std::fs::write(root.join(RANKS_FILE), text).unwrap();
    }

    // The table does not pool the searches for functions and for types.
    for kind in [SearchKind::Function, SearchKind::Type] {
        let of_kind: BTreeSet<String> = corpus
            .cases
            .iter()
            .flat_map(|case| {
                let queries = case.queries.iter().filter(|query| query.kind == kind);
                queries.map(|query| format!("{}/{}", case.language, query.id))
            })
            .collect();
        let outcomes: Vec<Outcome> = outcomes
            .iter()
            .filter(|outcome| of_kind.contains(&format!("{}/{}", outcome.language, outcome.id)))
            .cloned()
            .collect();
        println!("{kind:?}");
        println!("{}", render_table(&metrics_by_language_and_type(&outcomes)));
    }

    let violations = check_ledger(&assertions, &load_ledger(&root));
    let mut report: Vec<String> = violations.iter().map(ToString::to_string).collect();
    // The ledger sees a change only at rank 1 and at rank 10. The rank
    // baseline sees each change of rank.
    let rank_violations = check_ranks(&outcomes, &load_ranks(&root));
    report.extend(rank_violations.iter().map(ToString::to_string));
    assert!(
        report.is_empty(),
        "{} ledger violations and {} rank violations:\n{}",
        violations.len(),
        rank_violations.len(),
        report.join("\n")
    );
}

#[test]
fn search_results_have_one_order() {
    let corpus = load_corpus(&retrieval_root());
    let labels = load_labels(&corpus);
    let first = run_engine(&corpus, &labels);
    let second = run_engine(&corpus, &labels);
    let different: Vec<String> = first
        .iter()
        .zip(&second)
        .filter(|(left, right)| left != right)
        .map(|(left, right)| {
            format!(
                "{}/{}\n  {:?}\n  {:?}",
                left.language, left.id, left.ranked, right.ranked
            )
        })
        .collect();
    assert!(different.is_empty(), "{}", different.join("\n"));
}

/// A base directory without the retrieval corpus of the base branch fails the
/// comparison. A pass would hide that no comparison was made.
#[test]
fn ledger_comparison_fails_without_base_cases() {
    let fixtures = retrieval_root().parent().unwrap().to_path_buf();
    for base in [fixtures.clone(), fixtures.join("missing")] {
        let message = ledger_comparison_failure(&base);
        assert!(message.contains("OMEN_RETRIEVAL_BASE_DIR"), "{message}");
    }
}

/// The message of the failure of the comparison with `base`. A pass fails the test.
fn ledger_comparison_failure(base: &Path) -> String {
    let failure = std::panic::catch_unwind(|| ledger_never_grows_from(base))
        .expect_err(&format!("{} passed", base.display()));
    failure
        .downcast_ref::<String>()
        .cloned()
        .unwrap_or_default()
}

/// The comparison requires the ledger of the base branch, thus each fixture
/// directory keeps its ledger file, also when the ledger is empty.
#[test]
fn fixture_directory_keeps_its_ledger_file() {
    let ledger = retrieval_root().join(LEDGER_FILE);
    assert!(
        ledger.is_file(),
        "{} is missing: keep it, with [] for an empty ledger",
        ledger.display()
    );
}

/// The failure of the comparison with a base directory that has only `present`.
fn failure_with_only(present: &str) -> String {
    let base = tempfile::tempdir().unwrap();
    std::fs::write(base.path().join(present), "[]").unwrap();
    ledger_comparison_failure(base.path())
}

/// A base directory needs both the corpus and the ledger. The ledger alone
/// fails the comparison.
#[test]
fn ledger_comparison_fails_with_a_ledger_and_no_corpus() {
    let message = failure_with_only(LEDGER_FILE);
    assert!(
        message.contains(&format!("has no {CORPUS_FILE}")),
        "{message}"
    );
}

/// A base directory needs both the corpus and the ledger. The corpus alone
/// fails the comparison.
#[test]
fn ledger_comparison_fails_with_a_corpus_and_no_ledger() {
    let message = failure_with_only(CORPUS_FILE);
    assert!(
        message.contains(&format!("or no {LEDGER_FILE}")),
        "{message}"
    );
}

/// The ledger must not get an entry for a query of the base branch, a query
/// of the base branch must not change or go without a `retired` entry, and a
/// rank must not get worse. A label that a base query uses must keep its
/// definition. CI runs this test with `OMEN_RETRIEVAL_BASE_DIR` set to
/// `tests/fixtures/retrieval` of the base branch. CI also extracts
/// `tests/fixtures/truth` of the base branch, next to it, for the base labels.
#[test]
#[ignore = "needs OMEN_RETRIEVAL_BASE_DIR"]
fn ledger_never_grows() {
    let base = PathBuf::from(
        std::env::var_os("OMEN_RETRIEVAL_BASE_DIR").expect("set OMEN_RETRIEVAL_BASE_DIR"),
    );
    ledger_never_grows_from(&base);
}

fn ledger_never_grows_from(base: &Path) {
    assert!(
        base.join(CORPUS_FILE).is_file() && base.join(LEDGER_FILE).is_file(),
        "{} has no {CORPUS_FILE} or no {LEDGER_FILE}: set OMEN_RETRIEVAL_BASE_DIR to tests/fixtures/retrieval of the base branch",
        base.display()
    );
    let root = retrieval_root();
    let base_corpus = load_corpus(base);
    let base_labels = load_labels_from(&base.join("../truth"), &base_corpus);
    let base_ledger = load_ledger(base);
    let corpus = load_corpus(&root);
    let labels = load_labels(&corpus);
    let ledger = load_ledger(&root);
    let accepted: Vec<AcceptedRankRegression> = load_accepted(&root).unwrap();
    let accepted_queries = accepted.iter().map(|entry| entry.id.clone()).collect();
    let mut grown = ledger_growth_accepting(
        &Revision {
            corpus: &base_corpus,
            labels: &base_labels,
            ledger: &base_ledger,
        },
        &Revision {
            corpus: &corpus,
            labels: &labels,
            ledger: &ledger,
        },
        &accepted_queries,
    );
    let base_accepted: Vec<AcceptedRankRegression> = load_accepted(base).unwrap();
    let report = check_accepted_ranks(
        &rank_regressions(&base_corpus, &load_ranks(base), &load_ranks(&root)),
        &accepted,
        &base_accepted,
    );
    for note in &report.notes {
        println!("note: {note}");
    }
    grown.extend(report.problems);
    assert!(
        grown.is_empty(),
        "these queries are worse than on the base branch, hide a failure, or have a stale accepted entry:\n{}",
        grown.join("\n")
    );
}

/// The file must parse, have ascending ids, and give a reason for each entry.
#[test]
fn accepted_regressions_file_is_valid() {
    let accepted: Vec<AcceptedRankRegression> = load_accepted(&retrieval_root()).unwrap();
    let regressions: Vec<_> = accepted
        .iter()
        .map(|entry| omen::benchmark::accepted::RankRegression {
            id: entry.id.clone(),
            base_rank: entry.base_rank,
            rank: entry.rank,
        })
        .collect();
    assert_eq!(
        check_accepted_ranks(&regressions, &accepted, &[]).problems,
        Vec::<String>::new()
    );
}
