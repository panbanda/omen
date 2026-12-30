//! Ground-truth gate. Each case under `tests/fixtures/truth/<language>/<case>/`
//! holds source files and a `labels.json`. This test compares the facts that
//! omen reports with the labels.
//!
//! `expected_failures.json` lists the facts that omen reports incorrectly. The
//! test fails if a failure is not in the list, or if a listed fact is now
//! correct.
//!
//! To write the list again from the current results, run:
//!
//! ```sh
//! OMEN_TRUTH_BLESS=1 cargo test --test truth
//! ```
//!
//! Then examine the diff. A new entry is permitted only for a new label.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use omen::benchmark::accepted::{check_accepted_facts, load_accepted, AcceptedFact};
use omen::benchmark::truth::{
    bless, check_ledger, compare, coverage_gaps, label_assertion_ids, ledger_growth,
    render_sink_table, render_table, summarize, summarize_sinks, Assertion, ImportedName, Kind,
    Labels, LedgerEntry, Location, Observed, ObservedCall, ObservedEntryPoint, ObservedImport,
    ObservedPath, ObservedReference, ObservedSink, ObservedSymbol, ObservedTemplateUse,
    ObservedTestLines, ObservedTestSymbol,
};
use omen::core::Language;
use omen::index::extract::{extract_file, link_files, FileSymbols};
use omen::index::imports::{resolve_imports, Manifests};
use omen::index::model::{
    Exported, ImportBinding, ImportKind as IndexImportKind, ImportTarget, ResolutionStatus, Symbol,
    SymbolKind, TestRole,
};
use omen::index::resolve::resolve_references_with;
use omen::index::security::analysis::analyze_files;
use omen::index::security::entry::find_entry_points;
use omen::index::security::find_sinks;
use omen::parser::Parser;

const LABELS_FILE: &str = "labels.json";
const LEDGER_FILE: &str = "expected_failures.json";
const BLESS_TRACKING: &str = "phase-2-shared-index";
const SINK_TRACKING: &str = "phase-5-security";

fn truth_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/truth")
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    entries
}

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for path in sorted_entries(dir) {
        if path.is_dir() {
            source_files(&path, out);
        } else if Language::is_source_path(&path) {
            out.push(path);
        }
    }
}

fn language_name(language: Language) -> String {
    serde_json::to_value(language)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

struct Case {
    id: String,
    dir: PathBuf,
    labels: Labels,
}

fn load_cases(root: &Path) -> Vec<Case> {
    let mut cases = Vec::new();
    for language_dir in sorted_entries(root) {
        // With `OMEN_TRUTH_LANGUAGE`, do not read the cases of other languages.
        // An author can then work while another case is not complete.
        let other_language = std::env::var("OMEN_TRUTH_LANGUAGE").is_ok_and(|only| {
            language_dir
                .file_name()
                .is_some_and(|name| name != only.as_str())
        });
        if !language_dir.is_dir() || other_language {
            continue;
        }
        for dir in sorted_entries(&language_dir) {
            let labels_path = dir.join(LABELS_FILE);
            let text = std::fs::read_to_string(&labels_path)
                .unwrap_or_else(|error| panic!("{}: {error}", labels_path.display()));
            let labels: Labels = serde_json::from_str(&text)
                .unwrap_or_else(|error| panic!("{}: {error}", labels_path.display()));
            let language = language_dir.file_name().unwrap().to_string_lossy();
            assert_eq!(
                language,
                labels
                    .host
                    .clone()
                    .unwrap_or_else(|| language_name(labels.language)),
                "{}: the directory name and the label host or language must agree",
                labels_path.display()
            );
            let case = dir.file_name().unwrap().to_string_lossy();
            cases.push(Case {
                id: format!("{language}/{case}"),
                dir,
                labels,
            });
        }
    }
    cases
}

fn load_ledger(root: &Path) -> Vec<LedgerEntry> {
    match std::fs::read_to_string(root.join(LEDGER_FILE)) {
        Ok(text) => serde_json::from_str(&text).expect("the ledger must be valid JSON"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("{LEDGER_FILE}: {error}"),
    }
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

/// The label model has no kind for a field, a constant, a variable, or a macro.
fn label_kind(kind: SymbolKind) -> Option<Kind> {
    match kind {
        SymbolKind::Function => Some(Kind::Function),
        SymbolKind::Method => Some(Kind::Method),
        SymbolKind::Constructor => Some(Kind::Constructor),
        SymbolKind::Class => Some(Kind::Class),
        SymbolKind::Struct => Some(Kind::Struct),
        SymbolKind::Interface => Some(Kind::Interface),
        SymbolKind::Trait => Some(Kind::Trait),
        SymbolKind::Enum => Some(Kind::Enum),
        SymbolKind::Module => Some(Kind::Module),
        SymbolKind::TypeAlias => Some(Kind::TypeAlias),
        SymbolKind::Field | SymbolKind::Constant | SymbolKind::Variable | SymbolKind::Macro => None,
    }
}

fn observed_symbol(file: &str, symbol: Symbol) -> Option<ObservedSymbol> {
    Some(ObservedSymbol {
        kind: Some(label_kind(symbol.kind)?),
        location: Location {
            file: file.to_string(),
            name: symbol.name,
            start_line: symbol.range.start_line,
        },
        container: symbol.container,
        end_line: symbol.range.end_line,
        exported: match symbol.exported {
            Exported::Exported => Some(true),
            Exported::NotExported => Some(false),
            Exported::Unknown(_) => None,
        },
    })
}

/// Reads each `go.mod` file and each `.gemspec` file below `dir`.
fn read_manifests(root: &Path, dir: &Path, manifests: &mut Manifests) {
    for path in sorted_entries(dir) {
        if path.is_dir() {
            read_manifests(root, &path, manifests);
        } else if omen::index::build::is_manifest(&path) {
            let text = std::fs::read_to_string(&path).unwrap();
            manifests.add(&relative(root, &path), &text);
        }
    }
}

/// A label describes one import statement and one path. Thus the adapter
/// puts the bindings with the same line and the same path in one import.
fn observed_imports(bindings: &[ImportBinding]) -> Vec<ObservedImport> {
    let mut imports: Vec<ObservedImport> = Vec::new();
    for binding in bindings {
        // A Rust `mod name;` declares a module. The labels have no category for it.
        if binding.kind == IndexImportKind::ModuleDeclaration {
            continue;
        }
        let line = binding.range.start_line;
        let position = imports
            .iter()
            .position(|import| import.line == line && import.path == binding.module_path);
        let position = position.unwrap_or_else(|| {
            imports.push(ObservedImport {
                file: binding.file.clone(),
                line,
                path: binding.module_path.clone(),
                names: Vec::new(),
                resolved_files: Vec::new(),
            });
            imports.len() - 1
        });
        // Each binding can target a different file.
        let targets = match &binding.target_file {
            ImportTarget::Resolved(file) => vec![file.clone()],
            ImportTarget::Package(files) => files.clone(),
            // An ambiguous import has candidates, but it names no file.
            ImportTarget::Ambiguous(_) | ImportTarget::External | ImportTarget::Unresolved => {
                Vec::new()
            }
        };
        for target in targets {
            if !imports[position].resolved_files.contains(&target) {
                imports[position].resolved_files.push(target);
            }
        }
        if let Some(name) = &binding.imported_name {
            imports[position].names.push(ImportedName {
                name: name.clone(),
                alias: binding.local_name.clone().filter(|local| local != name),
            });
        }
    }
    imports
}

/// The calls of the shared index. A call without an enclosing definition has
/// no caller, and the labels do not describe it. An edge exists only for one
/// candidate that the rules selected.
fn observed_calls(files: &[FileSymbols]) -> Vec<ObservedCall> {
    let locations: BTreeMap<&str, Location> = files
        .iter()
        .flat_map(|file| {
            file.symbols.iter().map(|symbol| {
                let location = Location {
                    file: file.file.clone(),
                    name: symbol.name.clone(),
                    start_line: symbol.range.start_line,
                };
                (symbol.key.as_str(), location)
            })
        })
        .collect();
    let mut calls = Vec::new();
    for reference in files.iter().flat_map(|file| &file.references) {
        let Some(caller) = reference.enclosing.as_deref() else {
            continue;
        };
        let candidates: Vec<Location> = reference
            .resolution
            .candidates
            .iter()
            .map(|key| locations[key.as_str()].clone())
            .collect();
        let edge = matches!(
            reference.resolution.status,
            ResolutionStatus::Resolved | ResolutionStatus::UniqueCandidate
        );
        let edges = if edge { candidates.clone() } else { Vec::new() };
        // A definition that a later definition replaces is a candidate, but not an edge.
        let superseded = &reference.resolution.superseded;
        let offered = candidates
            .into_iter()
            .chain(superseded.iter().map(|key| locations[key.as_str()].clone()))
            .collect();
        calls.push(ObservedCall {
            caller: locations[caller].clone(),
            call: reference.name.clone(),
            position: (
                reference.name_range.start_line,
                reference.name_range.start_column,
            ),
            edges,
            candidates: offered,
            external: vec![reference.resolution.status == ResolutionStatus::External],
        });
    }
    calls
}

/// The sinks of the security matcher. A label names the line on which a sink starts.
fn observed_sinks(trees: &[omen::parser::ParseResult], files: &[FileSymbols]) -> Vec<ObservedSink> {
    find_sinks(trees, files)
        .into_iter()
        .map(|sink| ObservedSink {
            file: sink.file,
            line: sink.range.start_line,
            column: sink.range.start_column,
            category: sink.category.name().to_string(),
            basis: sink.basis.name().to_string(),
            in_test: sink.flags.in_test,
            in_generated: sink.flags.in_generated,
            constant_argument: sink.flags.constant_argument,
        })
        .collect()
}

fn observed_entry_points(
    trees: &[omen::parser::ParseResult],
    files: &[FileSymbols],
) -> Vec<ObservedEntryPoint> {
    find_entry_points(trees, files)
        .into_iter()
        .map(|entry| ObservedEntryPoint {
            file: entry.file,
            line: entry.range.start_line,
            kind: entry.kind.name().to_string(),
            framework: entry.framework,
            method: entry.route.as_ref().map(|route| route.method.clone()),
            path: entry.route.as_ref().and_then(|route| route.path.clone()),
            parameters: entry
                .route
                .map(|route| route.parameters)
                .unwrap_or_default(),
            guards: entry.guards,
            symbol: entry.symbol,
            guards_complete: entry.guards_complete,
            guards_unknown_reason: entry
                .guards_unknown_reason
                .map(|reason| reason.name().to_string()),
        })
        .collect()
}

/// Convert the facts that omen reports for one case into the label model.
///
/// The symbols, the imports, and the calls come from the shared index.
///
/// If omen does not report a fact, the adapter gives `None`. It does not
/// calculate a value that omen does not report.
fn index_case(dir: &Path) -> (Vec<omen::parser::ParseResult>, Vec<FileSymbols>) {
    let mut files = Vec::new();
    source_files(dir, &mut files);
    let mut index_files = Vec::new();
    let mut trees = Vec::new();
    for path in &files {
        let file = relative(dir, path);
        let content = std::fs::read(path).expect("read");
        let language = Language::detect_with_content(path, &content).expect("language");
        let parsed = Parser::new()
            .parse(&content, language, path)
            .expect("parse");
        index_files.push(extract_file(&parsed, &file));
        trees.push(parsed);
    }

    link_files(&mut index_files);
    let mut manifests = Manifests::default();
    read_manifests(dir, dir, &mut manifests);
    resolve_imports(&mut index_files, &manifests);
    omen::index::test_code::link_files(&mut index_files);
    resolve_references_with(&mut index_files, &manifests);
    (trees, index_files)
}

/// The uses of a function as a value. An edge exists only for one candidate
/// that the rules selected.
fn observed_references(files: &[FileSymbols]) -> Vec<ObservedReference> {
    let mut references = Vec::new();
    for reference in files.iter().flat_map(|file| &file.function_references) {
        let Some(user) = reference.enclosing.as_deref() else {
            continue;
        };
        let edge = matches!(
            reference.resolution.status,
            ResolutionStatus::Resolved | ResolutionStatus::UniqueCandidate
        );
        let candidates = reference.resolution.candidates.iter();
        references.push(ObservedReference {
            user: user.to_string(),
            line: reference.name_range.start_line,
            name: reference.name.clone(),
            edges: candidates
                .filter(|_| edge)
                .map(|key| key.to_string())
                .collect(),
        });
    }
    references
}

/// The key of an entry point or of a sink is `file:line:column:name`, and an HTTP handler
/// has a method after the name. The file comes first, then two numbers.
fn place_of(key: &str) -> (String, u32) {
    let parts: Vec<&str> = key.split(':').collect();
    let position = (1..parts.len().saturating_sub(1))
        .find(|position| {
            parts[*position].parse::<u32>().is_ok() && parts[*position + 1].parse::<u32>().is_ok()
        })
        .unwrap_or(1);
    (
        parts[..position].join(":"),
        parts[position].parse().unwrap_or(0),
    )
}

/// The paths and the choke points of the security analysis of one case.
fn observed_paths(dir: &Path) -> Vec<ObservedPath> {
    let mut files = Vec::new();
    source_files(dir, &mut files);
    let analysis = analyze_files(dir, &files).unwrap();
    let paths = analysis
        .reachability
        .paths
        .iter()
        .map(|path| {
            let (entry_file, entry_line) = place_of(&path.entry);
            let (sink_file, sink_line) = place_of(&path.sink);
            let guards = analysis
                .entry_points
                .iter()
                .find(|entry| entry.key == path.entry)
                .map(|entry| entry.guards.clone())
                .unwrap_or_default();
            ObservedPath {
                entry_file,
                entry_line,
                sink_file,
                sink_line,
                steps: path.steps.iter().map(|step| step.symbol.clone()).collect(),
                weakest_basis: path.weakest_basis.map(|basis| basis.name().to_string()),
                path_count: path.path_count,
                guards,
                choke_points: analysis
                    .reachability
                    .choke_points
                    .iter()
                    .filter(|point| point.sink_keys.contains(&path.sink))
                    .filter(|point| path.steps.iter().any(|step| step.symbol == point.symbol))
                    .map(|point| point.symbol.clone())
                    .collect(),
                function_references: path.function_references,
            }
        })
        .collect();
    paths
}

/// The uses of names in the templates of Vue components: the references of
/// top-level code of a component.
fn observed_template_uses(files: &[FileSymbols]) -> Vec<ObservedTemplateUse> {
    let components = files.iter().filter(|file| file.component.is_some());
    let mut uses = Vec::new();
    for file in components {
        for reference in file.references.iter().chain(&file.function_references) {
            if reference.enclosing.is_some() {
                continue;
            }
            let edge = matches!(
                reference.resolution.status,
                ResolutionStatus::Resolved | ResolutionStatus::UniqueCandidate
            );
            let candidates = reference.resolution.candidates.iter();
            uses.push(ObservedTemplateUse {
                file: file.file.clone(),
                line: reference.name_range.start_line,
                name: reference.name.clone(),
                edges: candidates
                    .filter(|_| edge)
                    .map(|key| key.to_string())
                    .collect(),
            });
        }
    }
    uses
}

/// The definitions that the dead code analysis reports at each confidence.
fn observed_dead_code(dir: &Path) -> Vec<Location> {
    use omen::core::Analyzer as _;
    let config = omen::config::Config::default();
    let files = omen::core::FileSet::from_path(dir, &config).unwrap();
    let ctx = omen::core::AnalysisContext::new(&files, &config, Some(dir));
    let analysis = omen::analyzers::deadcode::Analyzer::new()
        .with_confidence(0.0)
        .analyze(&ctx)
        .unwrap();
    analysis
        .items
        .into_iter()
        .map(|item| Location {
            file: item.file,
            name: item.name,
            start_line: item.line,
        })
        .collect()
}

fn observe(dir: &Path, with_paths: bool, with_dead_code: bool) -> Observed {
    let (trees, index_files) = index_case(dir);
    let template_uses = observed_template_uses(&index_files);
    let dead_code = if with_dead_code {
        observed_dead_code(dir)
    } else {
        Vec::new()
    };
    let paths = if with_paths {
        observed_paths(dir)
    } else {
        Vec::new()
    };
    let mut imports = Vec::new();
    let calls = observed_calls(&index_files);
    let references = observed_references(&index_files);
    let sinks = observed_sinks(&trees, &index_files);
    let entry_points = observed_entry_points(&trees, &index_files);
    let mut symbols = Vec::new();
    let mut test_symbols = Vec::new();
    let mut test_lines = Vec::new();
    for (index_file, tree) in index_files.into_iter().zip(&trees) {
        imports.extend(observed_imports(&index_file.imports));
        test_symbols.extend(index_file.symbols.iter().map(|symbol| {
            ObservedTestSymbol {
                location: Location {
                    file: index_file.file.clone(),
                    name: symbol.name.clone(),
                    start_line: symbol.range.start_line,
                },
                role: match symbol.test_role {
                    TestRole::Entry => "entry",
                    TestRole::Support => "support",
                    TestRole::None => "none",
                }
                .to_string(),
            }
        }));
        let line_of = |byte: usize| {
            let before = &tree.source[..byte.min(tree.source.len())];
            before.iter().filter(|byte| **byte == b'\n').count() as u32 + 1
        };
        if index_file.test_file {
            test_lines.push(ObservedTestLines {
                file: index_file.file.clone(),
                start_line: 1,
                end_line: u32::MAX,
            });
        }
        test_lines.extend(
            index_file
                .test_ranges
                .iter()
                .map(|range| ObservedTestLines {
                    file: index_file.file.clone(),
                    start_line: line_of(range.start),
                    end_line: line_of(range.end.saturating_sub(1)),
                }),
        );
        let file = index_file.file;
        symbols.extend(
            index_file
                .symbols
                .into_iter()
                .filter_map(|symbol| observed_symbol(&file, symbol)),
        );
    }

    Observed {
        symbols,
        calls,
        imports,
        sinks,
        entry_points,
        paths,
        test_symbols,
        test_lines,
        references,
        template_uses,
        dead_code,
    }
}

fn run_cases(cases: &[Case]) -> Vec<Assertion> {
    let mut assertions = Vec::new();
    for case in cases {
        let observed = observe(
            &case.dir,
            !case.labels.paths.is_empty(),
            !case.labels.dead_code.is_empty(),
        );
        assertions.extend(
            compare(&case.id, &case.labels, &observed)
                .unwrap_or_else(|error| panic!("{}: {error}", case.id)),
        );
    }
    let mut seen = BTreeSet::new();
    for assertion in &assertions {
        assert!(
            seen.insert(&assertion.id),
            "duplicate assertion {}",
            assertion.id
        );
    }
    assertions
}

#[test]
fn reported_facts_agree_with_labels_or_the_ledger() {
    let root = truth_root();
    let mut cases = load_cases(&root);
    assert!(!cases.is_empty(), "no fixture cases in {}", root.display());

    // An author who writes a new case uses this mode to see each failure of one
    // language. This mode does not read or enforce the ledger.
    if let Ok(language) = std::env::var("OMEN_TRUTH_LANGUAGE") {
        cases.retain(|case| {
            case.labels
                .host
                .clone()
                .unwrap_or_else(|| language_name(case.labels.language))
                == language
        });
        assert!(!cases.is_empty(), "no fixture cases for {language}");
        let assertions = run_cases(&cases);
        println!("{}", render_table(&summarize(&assertions)));
        println!("{}", render_sink_table(&summarize_sinks(&assertions)));
        for assertion in assertions.iter().filter(|assertion| !assertion.passed) {
            println!("{}\t{}", assertion.id, assertion.detail);
        }
        return;
    }

    let assertions = run_cases(&cases);

    if std::env::var_os("OMEN_TRUTH_BLESS").is_some() {
        let mut blessed = bless(&assertions, &load_ledger(&root), BLESS_TRACKING);
        for entry in &mut blessed {
            if entry.id.contains("/sinks/") && entry.tracking == BLESS_TRACKING {
                entry.tracking = SINK_TRACKING.to_string();
            }
        }
        let mut text = serde_json::to_string_pretty(&blessed).unwrap();
        text.push('\n');
        std::fs::write(root.join(LEDGER_FILE), text).unwrap();
    }

    println!("{}", render_table(&summarize(&assertions)));
    println!("{}", render_sink_table(&summarize_sinks(&assertions)));
    let violations = check_ledger(&assertions, &load_ledger(&root));
    let report: Vec<String> = violations.iter().map(ToString::to_string).collect();
    assert!(
        violations.is_empty(),
        "{} ledger violations:\n{}",
        violations.len(),
        report.join("\n")
    );
}

/// The secret in the fixtures. A sink must not hold it, or a part of it.
const FIXTURE_SECRET: &str = "AKIAJ3KD92LQ7MZP5XWB";

#[test]
fn no_sink_holds_a_fixture_secret() {
    let mut sources_with_secret = 0;
    let tail = &FIXTURE_SECRET[4..];
    for case in load_cases(&truth_root()) {
        let (trees, files) = index_case(&case.dir);
        sources_with_secret += trees
            .iter()
            .filter(|tree| String::from_utf8_lossy(&tree.source).contains(FIXTURE_SECRET))
            .count();
        let serialized = serde_json::to_string(&find_sinks(&trees, &files)).unwrap();
        assert!(!serialized.contains(FIXTURE_SECRET), "{}", case.id);
        for start in 0..=tail.len() - 6 {
            let part = &tail[start..start + 6];
            assert!(
                !serialized.contains(part),
                "{}: a sink holds a part of the secret: {part}",
                case.id
            );
        }
    }
    assert!(
        sources_with_secret > 10,
        "the fixtures must hold the secret"
    );
}

#[test]
fn each_language_labels_each_category() {
    let cases = load_cases(&truth_root());
    let mut by_language: BTreeMap<String, Vec<&Labels>> = BTreeMap::new();
    for case in &cases {
        by_language
            .entry(language_name(case.labels.language))
            .or_default()
            .push(&case.labels);
    }
    let gaps: Vec<String> = by_language
        .iter()
        .flat_map(|(language, labels)| {
            coverage_gaps(labels)
                .into_iter()
                .map(move |gap| format!("{language}: {gap}"))
        })
        .collect();
    assert!(
        gaps.is_empty(),
        "label each category, or add a `not_applicable` entry with a reason:\n{}",
        gaps.join("\n")
    );
}

const LANGUAGES: [Language; 14] = [
    Language::Go,
    Language::Rust,
    Language::Python,
    Language::TypeScript,
    Language::JavaScript,
    Language::Tsx,
    Language::Jsx,
    Language::Java,
    Language::C,
    Language::Cpp,
    Language::CSharp,
    Language::Ruby,
    Language::Php,
    Language::Bash,
];

/// A new `Language` variant does not compile here until `LANGUAGES` has it.
fn listed(language: Language) -> bool {
    match language {
        Language::Go
        | Language::Rust
        | Language::Python
        | Language::TypeScript
        | Language::JavaScript
        | Language::Tsx
        | Language::Jsx
        | Language::Java
        | Language::C
        | Language::Cpp
        | Language::CSharp
        | Language::Ruby
        | Language::Php
        | Language::Bash => LANGUAGES.contains(&language),
    }
}

#[test]
fn each_supported_language_has_a_case() {
    if std::env::var_os("OMEN_TRUTH_LANGUAGE").is_some() {
        return;
    }
    let with_case: BTreeSet<String> = load_cases(&truth_root())
        .iter()
        .map(|case| language_name(case.labels.language))
        .collect();
    let missing: Vec<String> = LANGUAGES
        .iter()
        .filter(|language| listed(**language))
        .map(|language| language_name(*language))
        .filter(|name| !with_case.contains(name))
        .collect();
    assert!(missing.is_empty(), "no fixture case for: {missing:?}");
}

/// A base directory without the truth cases of the base branch fails the
/// comparison. A pass would hide that no comparison was made.
#[test]
fn ledger_comparison_fails_without_base_cases() {
    let fixtures = truth_root().parent().unwrap().to_path_buf();
    for base in [fixtures.clone(), fixtures.join("missing")] {
        let message = ledger_comparison_failure(&base);
        assert!(message.contains("OMEN_TRUTH_BASE_DIR"), "{message}");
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
    let ledger = truth_root().join(LEDGER_FILE);
    assert!(
        ledger.is_file(),
        "{} is missing: keep it, with [] for an empty ledger",
        ledger.display()
    );
}

/// A base directory with an empty ledger and without truth cases fails the
/// comparison: the ledger alone does not prove that it is the base branch.
#[test]
fn ledger_comparison_fails_with_a_ledger_and_no_cases() {
    let base = tempfile::tempdir().unwrap();
    std::fs::write(base.path().join(LEDGER_FILE), "[]").unwrap();
    let message = ledger_comparison_failure(base.path());
    assert!(message.contains("has no truth cases"), "{message}");
}

/// CI runs this test with `OMEN_TRUTH_BASE_DIR` set to the fixture directory of
/// the base branch.
#[test]
#[ignore = "needs OMEN_TRUTH_BASE_DIR"]
fn ledger_never_grows() {
    let base =
        PathBuf::from(std::env::var_os("OMEN_TRUTH_BASE_DIR").expect("set OMEN_TRUTH_BASE_DIR"));
    ledger_never_grows_from(&base);
}

fn ledger_never_grows_from(base: &Path) {
    assert!(
        base.join(LEDGER_FILE).is_file(),
        "{} has no {LEDGER_FILE}: set OMEN_TRUTH_BASE_DIR to tests/fixtures/truth of the base branch",
        base.display()
    );
    let base_cases = load_cases(base);
    assert!(
        !base_cases.is_empty(),
        "{} has no truth cases: set OMEN_TRUTH_BASE_DIR to tests/fixtures/truth of the base branch",
        base.display()
    );
    let mut base_ids = BTreeSet::new();
    for case in &base_cases {
        base_ids.extend(label_assertion_ids(&case.id, &case.labels).unwrap());
    }
    let base_case_ids = base_cases.iter().map(|case| case.id.clone()).collect();
    let grown = ledger_growth(
        &base_ids,
        &base_case_ids,
        &load_ledger(base),
        &load_ledger(&truth_root()),
    );
    let accepted: Vec<AcceptedFact> = load_accepted(&truth_root()).unwrap();
    let base_accepted: Vec<AcceptedFact> = load_accepted(base).unwrap();
    let report = check_accepted_facts(&grown, &accepted, &base_accepted);
    for note in &report.notes {
        println!("note: {note}");
    }
    let grown = report.problems;
    assert!(
        grown.is_empty(),
        "these facts were correct on the base branch and are now in the ledger, or an accepted entry is stale:\n{}",
        grown.join("\n")
    );
}

/// `from pkg import left, right` has one import statement and two bindings. A
/// binding can target a different file. The import keeps each target.
#[test]
fn observed_imports_keep_each_target_of_a_grouped_import() {
    let span = omen::index::model::Span {
        start_byte: 0,
        end_byte: 0,
        start_line: 1,
        start_column: 0,
        end_line: 1,
        end_column: 0,
    };
    let binding = |name: &str, target: &str| ImportBinding {
        file: "main.py".to_string(),
        range: span,
        module_path: "pkg".to_string(),
        kind: IndexImportKind::Named,
        imported_name: Some(name.to_string()),
        local_name: Some(name.to_string()),
        target_file: ImportTarget::Resolved(target.to_string()),
        target_symbol: None,
        type_only: false,
        names_module: false,
        owner: None,
        block: None,
    };
    let bindings = [
        binding("left", "pkg/left.py"),
        binding("right", "pkg/right.py"),
        binding("again", "pkg/right.py"),
    ];
    let imports = observed_imports(&bindings);
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].resolved_files, ["pkg/left.py", "pkg/right.py"]);
    assert_eq!(imports[0].names.len(), 3);
}

/// The file must parse, have ascending ids, and give a reason for each entry.
#[test]
fn accepted_regressions_file_is_valid() {
    let accepted: Vec<AcceptedFact> = load_accepted(&truth_root()).unwrap();
    let ids: Vec<String> = accepted.iter().map(|entry| entry.id.clone()).collect();
    assert_eq!(
        check_accepted_facts(&ids, &accepted, &[]).problems,
        Vec::<String>::new()
    );
}

/// The oracle of each `test_code` case states that tree-sitter gives no error
/// node. The C grammar has no macro expansion, thus the use of a test macro
/// in C is the one exception.
#[test]
fn test_code_cases_have_valid_syntax() {
    let mut with_errors = Vec::new();
    for case in load_cases(&truth_root()) {
        if !case.id.ends_with("/test_code") {
            continue;
        }
        let mut files = Vec::new();
        source_files(&case.dir, &mut files);
        for path in files {
            let parsed = Parser::new().parse_file(&path).expect("parse");
            if parsed.root_node().has_error() {
                with_errors.push(format!("{}/{}", case.id, relative(&case.dir, &path)));
            }
        }
    }
    assert_eq!(with_errors, ["c/test_code/src/checks.c"]);
}
