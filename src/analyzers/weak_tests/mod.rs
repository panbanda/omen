//! Weak tests: tests that cannot fail on a wrong result.
//!
//! For each test there are three answers: a part of it can fail on a wrong
//! result, no part of it can, or omen does not know. Only the second answer
//! is a finding. Omen knows an answer only when it can evaluate each part of
//! the test and of the functions that the test calls: a call that leaves the
//! repository, a call that the index does not resolve, and a construct that
//! is not in the tables of `syntax` give the answer "not known". The summary
//! has the number of these tests.
//!
//! A test that the source disables, and a test that returns without a message
//! to the runner when a file, a program, or a variable is not there, are
//! findings of their own kinds.

mod body;
mod syntax;

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use self::body::{Body, Edge, Facts, Role, Target};
use self::syntax::{is_ecma, is_hook, is_hook_call, is_static, Implicit};
use crate::core::{AnalysisContext, Analyzer as AnalyzerTrait, Language, Result};
use crate::index::build::CodeIndex;
use crate::index::extract::FileSymbols;
use crate::index::model::{ResolutionStatus, Symbol, SymbolKind, TestRole};
use crate::index::test_cases::{callee_of, items, text, Declared, TestCase};
use crate::index::test_code::{rust_attribute_text, RUST_INERT_ATTRIBUTES, RUST_TEST_ATTRIBUTES};
use crate::index::view::DEFAULT_MIN_BASIS;

/// The kind of a weak test.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum Kind {
    /// No part of the test can fail on a wrong result.
    NoAssertion,
    /// Each assertion of the test holds for each result, as `assert!(true)` does.
    Tautology,
    /// The test returns before its checks, without a message to the runner,
    /// when a file, a program, or a variable of the environment is not there.
    ConditionalSkip,
    /// The source disables the test without a condition.
    Disabled,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoAssertion => "no_assertion",
            Self::Tautology => "tautology",
            Self::ConditionalSkip => "conditional_skip",
            Self::Disabled => "disabled",
        }
    }

    /// The rank in the list. A test that passes and checks nothing is first:
    /// a runner does not show it.
    fn rank(self) -> u8 {
        match self {
            Self::NoAssertion | Self::Tautology => 0,
            Self::ConditionalSkip => 1,
            Self::Disabled => 2,
        }
    }
}

/// Why omen does not know if a test can fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// A call leaves the repository, or the index does not resolve it.
    Call,
    /// A part of the source can fail in a way that omen does not evaluate.
    Syntax,
    /// A fixture, an attribute, a base class, or a hook can have a check.
    Declaration,
}

impl Reason {
    const EACH: [Self; 3] = [Self::Call, Self::Syntax, Self::Declaration];

    fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Syntax => "syntax",
            Self::Declaration => "declaration",
        }
    }
}

/// One weak test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeakTest {
    pub file: String,
    /// The first line of the test.
    pub line: u32,
    pub end_line: u32,
    /// The name of the test in its file. A test that is a callback has the
    /// titles of its suites and its own title.
    pub name: String,
    /// The key of the symbol. A test that is a callback has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    pub language: Language,
    pub kind: Kind,
    pub reason: String,
    /// The part of the source that is the evidence: the assertion, the
    /// condition, or the form that disables the test.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_line: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    /// `disabled`, `no_assertion`, `tautology`, `can_fail`, and `not_known`
    /// give the sum. `conditional_skip` counts tests of the last two again.
    pub total_tests: usize,
    pub findings: usize,
    pub no_assertion: usize,
    pub tautology: usize,
    pub conditional_skip: usize,
    pub disabled: usize,
    /// The tests with a part that can fail on a wrong result.
    pub can_fail: usize,
    /// The tests for which omen does not know the answer. They are not findings.
    pub not_known: usize,
    /// The number of tests of `not_known` for each reason.
    pub not_known_reasons: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Analysis {
    pub weak_tests: Vec<WeakTest>,
    pub summary: Summary,
}

/// Finds the weak tests.
#[derive(Debug, Clone, Default)]
pub struct Analyzer {
    assertions: HashSet<String>,
    only: Option<HashSet<String>>,
}

impl Analyzer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_config(config: &crate::config::Config) -> Self {
        Self::new().with_assertions(config.weak_tests.assertions.iter().cloned())
    }

    /// Adds names of functions that check something.
    pub fn with_assertions(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.assertions.extend(names);
        self
    }

    /// Reports the tests of these files only. The index still has each file:
    /// a helper that a test calls can be in a different file.
    pub fn with_files(mut self, files: impl IntoIterator<Item = String>) -> Self {
        self.only = Some(files.into_iter().collect());
        self
    }
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "weak-tests"
    }

    fn description(&self) -> &'static str {
        "Find tests that cannot fail on a wrong result"
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Analysis> {
        let index = ctx.code_index()?;
        let read = |file: &str| ctx.read_file(Path::new(file));
        let repository = Repository::of(&index, &self.assertions, &read);
        let in_scope = |file: &FileSymbols| {
            self.only
                .as_ref()
                .is_none_or(|only| only.contains(&file.file))
        };
        let tests: Vec<(usize, usize)> = index
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| in_scope(file))
            .flat_map(|(position, file)| {
                (0..file.test_cases.len()).map(move |case| (position, case))
            })
            .collect();
        repository.report(&tests)
    }
}

type Read<'a> = &'a (dyn Fn(&str) -> Result<Vec<u8>> + Sync);

/// The languages whose definitions can be used together.
fn family(language: Language) -> Language {
    match language {
        Language::Cpp => Language::C,
        _ if is_ecma(language) => Language::JavaScript,
        other => other,
    }
}

/// The facts of all the files of one family of languages.
struct FamilyFacts<'a> {
    implicit: Implicit,
    methods: HashSet<&'a str>,
}

/// The bodies of one file.
struct FileBodies {
    /// By the position of the symbol.
    symbols: HashMap<usize, Body>,
    /// In the order of `FileSymbols::test_cases`.
    tests: Vec<Body>,
    /// The hooks that are calls with a block, as one body.
    hooks: Body,
    /// A fixture of pytest that each test uses.
    has_fixture_for_each_test: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    CanFail,
    NotKnown(Reason),
    ChecksNothing,
}

struct Repository<'a> {
    index: &'a CodeIndex,
    assertions: &'a HashSet<String>,
    read: Read<'a>,
    by_key: HashMap<&'a str, Target>,
    families: HashMap<Language, FamilyFacts<'a>>,
    /// The type and the name of each method that a subtype defines again. A
    /// call of one of these methods can run a different body.
    overridden: HashSet<(&'a str, &'a str)>,
}

fn last_name(path: &str) -> &str {
    let path = path.split(['<', '(', '[']).next().unwrap_or(path);
    path.rsplit([':', '.', '\\']).next().unwrap_or(path).trim()
}

fn is_function(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
    )
}

fn is_constructor(symbol: &Symbol) -> bool {
    symbol.kind == SymbolKind::Constructor
        || matches!(
            symbol.name.as_str(),
            "__init__" | "__new__" | "constructor" | "initialize" | "__construct"
        )
}

/// The classes of one file.
struct Classes<'a> {
    by_name: HashMap<&'a str, usize>,
    /// The constructors, by the name of their class.
    constructors: HashMap<&'a str, Vec<usize>>,
    /// The first byte of each Python definition that has a decorator, and
    /// of each Rust function that has an attribute macro.
    decorated: HashSet<usize>,
}

impl<'a> Classes<'a> {
    fn of(file: &'a FileSymbols) -> Self {
        let mut classes = Self {
            by_name: HashMap::new(),
            constructors: HashMap::new(),
            decorated: HashSet::new(),
        };
        for (position, symbol) in file.symbols.iter().enumerate() {
            if matches!(symbol.kind, SymbolKind::Class | SymbolKind::Struct) {
                classes.by_name.entry(&symbol.name).or_insert(position);
            }
            let Some(container) = symbol.container.as_deref() else {
                continue;
            };
            if is_function(symbol.kind) && (is_constructor(symbol) || symbol.name == container) {
                classes
                    .constructors
                    .entry(container)
                    .or_default()
                    .push(position);
            }
        }
        classes
    }
}

/// The nodes that the walk of a file looks for.
#[derive(Clone, Copy)]
enum Wanted {
    Symbol(usize),
    Test(usize),
}

impl<'a> Repository<'a> {
    fn of(index: &'a CodeIndex, assertions: &'a HashSet<String>, read: Read<'a>) -> Self {
        let mut by_key = HashMap::new();
        let mut names: HashMap<Language, Vec<&'a Symbol>> = HashMap::new();
        for (file, facts) in index.files.iter().enumerate() {
            names
                .entry(family(facts.language))
                .or_default()
                .extend(&facts.symbols);
            for (position, symbol) in facts.symbols.iter().enumerate() {
                by_key.insert(&*symbol.key, (file, position));
            }
        }
        let families = names
            .into_iter()
            .map(|(language, symbols)| {
                let kind = if language == Language::C {
                    Language::Cpp
                } else {
                    language
                };
                let traits: Vec<&'a str> = index
                    .files
                    .iter()
                    .filter(|file| file.language == language)
                    .flat_map(|file| &file.implementations)
                    .map(|(_, implemented)| last_name(implemented))
                    .collect();
                let functions = || {
                    symbols
                        .iter()
                        .filter(|symbol| {
                            is_function(symbol.kind)
                                || (language == Language::CSharp
                                    && symbol.kind == SymbolKind::Field)
                        })
                        .map(|symbol| symbol.name.as_str())
                };
                let facts = FamilyFacts {
                    implicit: if language == Language::Rust {
                        Implicit::of(kind, traits.into_iter())
                    } else {
                        Implicit::of(kind, functions())
                    },
                    methods: functions().collect(),
                };
                (language, facts)
            })
            .collect();
        Self {
            index,
            assertions,
            read,
            by_key,
            families,
            overridden: overridden(index),
        }
    }

    fn symbol(&self, (file, position): Target) -> &'a Symbol {
        &self.index.files[file].symbols[position]
    }

    /// The definitions that a reference can run. An empty list is a call that
    /// omen does not know.
    fn targets(&self, reference: &crate::index::model::Reference) -> Vec<Target> {
        let resolution = &reference.resolution;
        let is_edge = matches!(
            resolution.status,
            ResolutionStatus::Resolved | ResolutionStatus::UniqueCandidate
        ) && resolution
            .basis
            .is_some_and(|basis| basis.rank() >= DEFAULT_MIN_BASIS.rank());
        if !is_edge {
            return Vec::new();
        }
        let mut targets = Vec::with_capacity(resolution.candidates.len());
        for candidate in &resolution.candidates {
            let Some(&target) = self.by_key.get(&**candidate) else {
                return Vec::new();
            };
            let symbol = self.symbol(target);
            let is_type = matches!(symbol.kind, SymbolKind::Class | SymbolKind::Struct);
            let owner = symbol.container.as_deref().unwrap_or("");
            // A test does not call a test. Such an edge is a wrong answer of
            // the resolver, or the runner does more than omen knows.
            if !(is_function(symbol.kind) || is_type)
                || symbol.test_role == TestRole::Entry
                || self.overridden.contains(&(owner, symbol.name.as_str()))
            {
                return Vec::new();
            }
            targets.push(target);
        }
        targets
    }

    /// Reads each body of a file one time.
    fn bodies_of(&self, position: usize) -> Result<FileBodies> {
        let file = &self.index.files[position];
        let parsed = crate::index::headers::parse_unchanged(
            file,
            || (self.read)(&file.file),
            |content| crate::index::headers::parse(Path::new(&file.file), file.language, content),
        )?;
        let mut bodies = FileBodies {
            symbols: HashMap::new(),
            tests: vec![
                Body {
                    not_known: Some(Reason::Syntax),
                    ..Body::default()
                };
                file.test_cases.len()
            ],
            hooks: Body::default(),
            has_fixture_for_each_test: false,
        };
        let Some(parsed) = parsed else {
            return Ok(bodies);
        };
        let source = parsed.source.as_slice();
        bodies.has_fixture_for_each_test = file.language == Language::Python
            && std::str::from_utf8(source).is_ok_and(|text| text.contains("autouse"));

        let mut calls: HashMap<(usize, usize), Vec<Target>> = HashMap::new();
        for (reference, facts) in file.references.iter().zip(&file.reference_facts) {
            let targets = self.targets(reference);
            calls
                .entry((facts.start_byte, facts.end_byte))
                .and_modify(|known| {
                    // Two references of one call: omen knows both, or it does not know the call.
                    if targets.is_empty() || known.is_empty() {
                        known.clear();
                    } else {
                        known.extend(&targets);
                    }
                })
                .or_insert(targets);
        }
        let mut wanted: HashMap<(usize, usize), Vec<Wanted>> = HashMap::new();
        let mut definitions = HashSet::new();
        for (symbol_position, symbol) in file.symbols.iter().enumerate() {
            let is_type = matches!(symbol.kind, SymbolKind::Class | SymbolKind::Struct);
            if !(is_function(symbol.kind) || is_type) {
                continue;
            }
            let Some(range) = symbol.body_range.as_ref() else {
                continue;
            };
            let bytes = (range.start_byte, range.end_byte);
            wanted
                .entry(bytes)
                .or_default()
                .push(Wanted::Symbol(symbol_position));
            if is_function(symbol.kind) {
                definitions.insert(bytes);
            }
        }
        for (case_position, case) in file.test_cases.iter().enumerate() {
            match &case.body {
                Some(range) => wanted
                    .entry((range.start, range.end))
                    .or_default()
                    .push(Wanted::Test(case_position)),
                // An empty method of Ruby has no body in the tree.
                None if file.language == Language::Ruby => {
                    bodies.tests[case_position] = Body {
                        empty: true,
                        ..Body::default()
                    };
                }
                None => {}
            }
        }
        let family = &self.families[&family(file.language)];
        let facts = Facts {
            language: file.language,
            source,
            assertions: self.assertions,
            implicit: &family.implicit,
            methods: &family.methods,
            calls,
            definitions,
            words: OnceCell::new(),
        };
        let mut classes = Classes::of(file);
        // The depth of an attribute macro of Rust that waits for its item.
        let mut attribute_macro: Option<usize> = None;
        let mut parents: Vec<Node<'_>> = Vec::new();
        let mut cursor = parsed.root_node().walk();
        loop {
            let node = cursor.node();
            let parent = parents.last().copied();
            if node.kind() == "decorated_definition" {
                if let Some(definition) = node.child_by_field_name("definition") {
                    classes.decorated.insert(definition.start_byte());
                }
            }
            if file.language == Language::Rust {
                let depth = parents.len();
                if node.kind() == "attribute_item" {
                    let is_inert = rust_attribute_text(node, source).is_some_and(|(path, _)| {
                        RUST_INERT_ATTRIBUTES.contains(&path)
                            || RUST_TEST_ATTRIBUTES.contains(&last_name(path))
                    });
                    if !is_inert {
                        attribute_macro = Some(depth);
                    }
                } else if attribute_macro == Some(depth) && !node.is_extra() {
                    classes.decorated.insert(node.start_byte());
                    attribute_macro = None;
                }
            }
            if let Some(found) = wanted.remove(&(node.start_byte(), node.end_byte())) {
                for item in found {
                    match item {
                        Wanted::Test(case) => {
                            bodies.tests[case] = self.test_body(&facts, file, case, (node, parent));
                        }
                        Wanted::Symbol(symbol) => {
                            let body = self.symbol_body(
                                &facts,
                                position,
                                symbol,
                                (node, parent),
                                &classes,
                            );
                            bodies.symbols.insert(symbol, body);
                        }
                    }
                }
            }
            if let Some(hook) = hook_block(node, &facts) {
                merge(
                    &mut bodies.hooks,
                    facts.body(hook, Some(node), Role::Function),
                );
            }
            if cursor.goto_first_child() {
                parents.push(node);
                continue;
            }
            loop {
                if cursor.goto_next_sibling() {
                    break;
                }
                if !cursor.goto_parent() {
                    return Ok(bodies);
                }
                parents.pop();
            }
        }
    }

    fn test_body(
        &self,
        facts: &Facts<'_>,
        file: &FileSymbols,
        case: usize,
        (node, parent): (Node<'_>, Option<Node<'_>>),
    ) -> Body {
        let mut body = facts.body(node, parent, Role::Test);
        let symbol = file.test_cases[case]
            .symbol
            .map(|position| &file.symbols[position]);
        if is_static(file.language) {
            let is_constant = file.language == Language::Rust
                && symbol.is_some_and(|symbol| symbol.signature.contains("const fn "));
            // A body that only names values and types is a test for the
            // compiler. An author can also say that in a comment.
            let is_for_the_compiler = is_constant
                || (!body.empty && !runs_code(node, facts.source))
                || names_a_build(text(node, facts.source));
            if is_for_the_compiler {
                body.not_known.get_or_insert(Reason::Syntax);
            }
        }
        // The runner reads the result of a Rust test.
        let has_result = file.language == Language::Rust
            && symbol.is_some_and(|symbol| symbol.signature.contains("->"));
        if has_result {
            let source = text(node, facts.source);
            let tail = items(node)
                .last()
                .map_or("", |tail| text(*tail, facts.source));
            let returns_result = source
                .split("return ")
                .skip(1)
                .any(|value| !value.starts_with("Ok(())"));
            if tail != "Ok(())" || returns_result || source.contains("Err(") {
                body.not_known.get_or_insert(Reason::Syntax);
            }
        }
        body
    }

    fn symbol_body(
        &self,
        facts: &Facts<'_>,
        file: usize,
        position: usize,
        (node, parent): (Node<'_>, Option<Node<'_>>),
        classes: &Classes<'_>,
    ) -> Body {
        let symbol = &self.index.files[file].symbols[position];
        let mut body = if is_function(symbol.kind) {
            let mut body = facts.body(node, parent, Role::Function);
            // A constructor also runs the initial values of the fields.
            if is_constructor(symbol) {
                let class = symbol.container.as_deref();
                let class = class.and_then(|class| classes.by_name.get(class));
                body.edges.extend(class.map(|class| Edge {
                    target: (file, *class),
                    names_a_check: false,
                }));
            }
            body
        } else {
            let mut body = facts.class_body(node);
            if !symbol.supertypes.is_empty() {
                body.not_known.get_or_insert(Reason::Declaration);
            }
            let constructors = classes.constructors.get(symbol.name.as_str());
            body.edges
                .extend(constructors.into_iter().flatten().map(|method| Edge {
                    target: (file, *method),
                    names_a_check: false,
                }));
            body
        };
        let is_python_method = symbol.kind == SymbolKind::Method
            && self.index.files[file].language == Language::Python;
        let is_changed = classes.decorated.contains(&symbol.range.start_byte)
            || parent.is_some_and(|parent| classes.decorated.contains(&parent.start_byte()));
        if is_changed && !is_python_method {
            body.not_known.get_or_insert(Reason::Declaration);
        }
        body
    }

    /// The hooks of the tests of a file: the definitions that the runner calls
    /// before and after a test, by the name of the container.
    fn hooks_of(file: &FileSymbols) -> HashMap<Option<&str>, Vec<usize>> {
        let tests: HashSet<usize> = file
            .test_cases
            .iter()
            .filter_map(|case| case.symbol)
            .collect();
        let mut hooks: HashMap<Option<&str>, Vec<usize>> = HashMap::new();
        for (position, symbol) in file.symbols.iter().enumerate() {
            let is_marked = symbol.test_role == TestRole::Entry
                && matches!(file.language, Language::Java | Language::CSharp);
            if is_function(symbol.kind)
                && !tests.contains(&position)
                && (is_hook(&symbol.name) || is_marked)
            {
                hooks
                    .entry(symbol.container.as_deref())
                    .or_default()
                    .push(position);
            }
        }
        hooks
    }

    fn report(&self, tests: &[(usize, usize)]) -> Result<Analysis> {
        let files = &self.index.files;
        let mut bodies: Vec<Option<FileBodies>> = files.iter().map(|_| None).collect();
        let active =
            |&&(file, case): &&(usize, usize)| files[file].test_cases[case].disabled.is_none();

        // The files with a test, and the files of pytest that give a fixture
        // to each test of their directory.
        let mut missing: Vec<usize> = tests.iter().filter(active).map(|(file, _)| *file).collect();
        let has_python = missing
            .iter()
            .any(|file| files[*file].language == Language::Python);
        if has_python {
            let conftests = files.iter().enumerate().filter(|(_, file)| {
                file.file == "conftest.py" || file.file.ends_with("/conftest.py")
            });
            missing.extend(conftests.map(|(position, _)| position));
        }
        let mut hooks: HashMap<usize, HashMap<Option<&str>, Vec<usize>>> = HashMap::new();
        for (file, _) in tests.iter().filter(active) {
            hooks
                .entry(*file)
                .or_insert_with(|| Self::hooks_of(&files[*file]));
        }

        // Reads the files that the tests reach, one round for each distance.
        let mut reached: HashSet<Target> = HashSet::new();
        let mut waiting: Vec<Target> = hooks
            .iter()
            .flat_map(|(file, hooks)| hooks.values().flatten().map(|hook| (*file, *hook)))
            .collect();
        let mut is_first = true;
        loop {
            missing.extend(waiting.iter().map(|(file, _)| *file));
            missing.sort_unstable();
            missing.dedup();
            missing.retain(|file| bodies[*file].is_none());
            let read: Vec<(usize, FileBodies)> = missing
                .par_iter()
                .map(|file| Ok((*file, self.bodies_of(*file)?)))
                .collect::<Result<_>>()?;
            missing.clear();
            for (file, found) in read {
                bodies[file] = Some(found);
            }
            let mut next: Vec<Target> = Vec::new();
            if is_first {
                is_first = false;
                for (file, case) in tests.iter().filter(active) {
                    if let Some(found) = &bodies[*file] {
                        next.extend(found.tests[*case].edges.iter().map(|edge| edge.target));
                        next.extend(found.hooks.edges.iter().map(|edge| edge.target));
                    }
                }
            }
            for target in waiting {
                if !reached.insert(target) {
                    continue;
                }
                let body = bodies[target.0]
                    .as_ref()
                    .and_then(|found| found.symbols.get(&target.1));
                next.extend(
                    body.iter()
                        .flat_map(|body| &body.edges)
                        .map(|edge| edge.target),
                );
            }
            next.retain(|target| !reached.contains(target));
            if next.is_empty() {
                break;
            }
            waiting = next;
        }
        let answers = self.answers(&reached, &bodies);

        // The packages of Go with a `TestMain`, which can check something.
        let directory =
            |file: &'a str| file.rsplit_once('/').map_or("", |(directory, _)| directory);
        let go_mains: HashSet<&str> = files
            .iter()
            .filter(|file| file.language == Language::Go)
            .filter(|file| file.symbols.iter().any(|symbol| symbol.name == "TestMain"))
            .map(|file| directory(&file.file))
            .collect();
        let fixture_directories: HashSet<&str> = files
            .iter()
            .zip(&bodies)
            .filter(|(file, bodies)| {
                last_name_of_path(&file.file) == "conftest.py"
                    && bodies
                        .as_ref()
                        .is_some_and(|bodies| bodies.has_fixture_for_each_test)
            })
            .map(|(file, _)| directory(&file.file))
            .collect();
        // The files in which something that the test does not name runs with
        // each test.
        let fixtures: Vec<bool> = files
            .iter()
            .zip(&bodies)
            .map(|(file, bodies)| match file.language {
                Language::Go => go_mains.contains(directory(&file.file)),
                Language::Python => {
                    let outer = std::iter::successors(Some(directory(&file.file)), |inner| {
                        (!inner.is_empty()).then(|| directory(inner))
                    });
                    bodies
                        .as_ref()
                        .is_some_and(|bodies| bodies.has_fixture_for_each_test)
                        || outer
                            .into_iter()
                            .any(|outer| fixture_directories.contains(outer))
                }
                _ => false,
            })
            .collect();
        let hook_answers: Vec<Answer> = bodies
            .iter()
            .map(|bodies| match bodies {
                Some(bodies) => answer_of(&bodies.hooks, &answers),
                None => Answer::ChecksNothing,
            })
            .collect();

        let mut analysis = Analysis::default();
        for &(position, case_position) in tests {
            let file = &files[position];
            let case = &file.test_cases[case_position];
            analysis.summary.total_tests += 1;
            if let Some(disabled) = &case.disabled {
                analysis.summary.disabled += 1;
                analysis.weak_tests.push(row(
                    file,
                    case,
                    Kind::Disabled,
                    format!("the source disables the test with `{}`", disabled.form),
                    Some((disabled.line, disabled.form.clone())),
                ));
                continue;
            }
            let Some(found) = &bodies[position] else {
                continue;
            };
            let mut body = found.tests[case_position].clone();
            let container = case
                .symbol
                .and_then(|symbol| file.symbols[symbol].container.as_deref());
            let hooks = hooks
                .get(&position)
                .filter(|_| case.symbol.is_some())
                .and_then(|hooks| hooks.get(&container));
            body.edges
                .extend(hooks.into_iter().flatten().map(|hook| Edge {
                    target: (position, *hook),
                    names_a_check: false,
                }));
            if case.declared == Declared::NotKnown
                || fixtures[position]
                || (is_static(file.language) && names_a_build(&case.name))
            {
                body.not_known = Some(Reason::Declaration);
            }
            body.fails |= case.declared == Declared::Check;
            let answer = match (answer_of(&body, &answers), hook_answers[position]) {
                (Answer::CanFail, _) | (_, Answer::CanFail) => Answer::CanFail,
                (Answer::ChecksNothing, hook) => hook,
                (not_known, _) => not_known,
            };
            let skip = body
                .silent_return
                .clone()
                .filter(|_| case.declared != Declared::NotKnown);
            let summary = &mut analysis.summary;
            match answer {
                Answer::CanFail => summary.can_fail += 1,
                Answer::NotKnown(reason) => {
                    summary.not_known += 1;
                    *summary
                        .not_known_reasons
                        .entry(reason.as_str().to_string())
                        .or_default() += 1;
                }
                Answer::ChecksNothing => {
                    let (kind, reason) = match &body.tautology {
                        Some((_, assertion)) => {
                            summary.tautology += 1;
                            (
                                Kind::Tautology,
                                format!("each assertion holds for each result: `{assertion}`"),
                            )
                        }
                        None => {
                            summary.no_assertion += 1;
                            let part = if body.empty {
                                "the test has no statement"
                            } else {
                                "no part of the test can fail on a wrong result"
                            };
                            (Kind::NoAssertion, format!("no assertion found: {part}"))
                        }
                    };
                    let row = row(file, case, kind, reason, body.tautology.clone());
                    analysis.weak_tests.push(row);
                    continue;
                }
            }
            if let Some((line, condition)) = skip {
                summary.conditional_skip += 1;
                analysis.weak_tests.push(row(
                    file,
                    case,
                    Kind::ConditionalSkip,
                    format!("the test passes without a check when this condition ends it: `{condition}`"),
                    Some((line, condition)),
                ));
            }
        }
        analysis.weak_tests.sort_by(|left, right| {
            (left.kind.rank(), &left.file, left.line, &left.name).cmp(&(
                right.kind.rank(),
                &right.file,
                right.line,
                &right.name,
            ))
        });
        analysis.summary.findings = analysis.weak_tests.len();
        Ok(analysis)
    }

    /// The answer for each definition that a test reaches. The answers go from
    /// each callee to its callers: first "can fail", then "not known".
    fn answers(
        &self,
        reached: &HashSet<Target>,
        bodies: &[Option<FileBodies>],
    ) -> HashMap<Target, Answer> {
        let mut order: Vec<Target> = reached.iter().copied().collect();
        order.sort_unstable();
        let mut answers: HashMap<Target, Answer> = HashMap::with_capacity(order.len());
        let mut callers: HashMap<Target, Vec<Target>> = HashMap::new();
        for &target in &order {
            let (file, position) = target;
            let symbol = self.symbol(target);
            let found = bodies[file].as_ref();
            let body = found.and_then(|found| found.symbols.get(&position));
            let Some(body) = body else {
                // A Rust struct with a list of types is its own constructor,
                // and an empty method of Ruby has no body in the tree.
                let language = self.index.files[file].language;
                let is_empty = (symbol.kind == SymbolKind::Struct && language == Language::Rust)
                    || language == Language::Ruby;
                let answer = if is_empty {
                    Answer::ChecksNothing
                } else {
                    Answer::NotKnown(Reason::Call)
                };
                answers.insert(target, answer);
                continue;
            };
            for edge in &body.edges {
                callers.entry(edge.target).or_default().push(target);
            }
            // The call of an empty function in the test code of a compiled
            // language is a test of the types.
            let is_type_check = body.empty
                && is_static(self.index.files[file].language)
                && symbol.test_role == TestRole::Support
                && is_function(symbol.kind);
            let answer = if body.fails {
                Answer::CanFail
            } else if let Some(reason) = body.not_known {
                Answer::NotKnown(reason)
            } else if is_type_check || body.edges.iter().any(|edge| edge.names_a_check) {
                Answer::NotKnown(Reason::Call)
            } else {
                Answer::ChecksNothing
            };
            answers.insert(target, answer);
        }
        let sources = std::iter::once(Answer::CanFail).chain(Reason::EACH.map(Answer::NotKnown));
        for source in sources {
            let mut queue: VecDeque<Target> = order
                .iter()
                .copied()
                .filter(|target| answers[target] == source)
                .collect();
            while let Some(target) = queue.pop_front() {
                for caller in callers.get(&target).into_iter().flatten() {
                    let known = answers[caller];
                    let changes = match source {
                        Answer::CanFail => known != Answer::CanFail,
                        _ => known == Answer::ChecksNothing,
                    };
                    if changes {
                        answers.insert(*caller, source);
                        queue.push_back(*caller);
                    }
                }
            }
        }
        answers
    }
}

fn last_name_of_path(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The name says that the test is for the compiler: the build is the check.
fn names_a_build(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "compil",
        "typecheck",
        "type_check",
        "builds",
        "links",
        "instantiat",
        "is_send",
        "is_sync",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// Tells if a body has a call, a macro, or a new object.
fn runs_code(body: Node<'_>, source: &[u8]) -> bool {
    let mut stack = vec![body];
    while let Some(node) = stack.pop() {
        let runs = matches!(node.kind(), "macro_invocation" | "new_expression")
            || node.kind().contains("object_creation")
            || callee_of(node, source).is_some();
        if runs {
            return true;
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
    false
}

fn answer_of(body: &Body, answers: &HashMap<Target, Answer>) -> Answer {
    let answer = |edge: &Edge| {
        answers
            .get(&edge.target)
            .copied()
            .unwrap_or(Answer::NotKnown(Reason::Call))
    };
    if body.fails
        || body
            .edges
            .iter()
            .any(|edge| answer(edge) == Answer::CanFail)
    {
        return Answer::CanFail;
    }
    if let Some(reason) = body.not_known {
        return Answer::NotKnown(reason);
    }
    let from_callees = body.edges.iter().find_map(|edge| match answer(edge) {
        Answer::NotKnown(reason) => Some(reason),
        _ if edge.names_a_check => Some(Reason::Call),
        _ => None,
    });
    from_callees.map_or(Answer::ChecksNothing, Answer::NotKnown)
}

/// Adds the facts of a hook to a body.
fn merge(body: &mut Body, hook: Body) {
    body.fails |= hook.fails;
    if let Some(reason) = hook.not_known {
        body.not_known.get_or_insert(reason);
    }
    body.edges.extend(hook.edges);
}

fn row(
    file: &FileSymbols,
    case: &TestCase,
    kind: Kind,
    reason: String,
    evidence: Option<(u32, String)>,
) -> WeakTest {
    let (evidence_line, evidence) = evidence.unzip();
    WeakTest {
        file: file.file.clone(),
        line: case.range.start_line,
        end_line: case.range.end_line,
        name: case.name.clone(),
        symbol: case
            .symbol
            .map(|symbol| file.symbols[symbol].key.to_string()),
        language: file.language,
        kind,
        reason,
        evidence,
        evidence_line,
    }
}

/// The body of the block of a call such as `beforeEach(() => { ... })`.
fn hook_block<'tree>(node: Node<'tree>, facts: &Facts<'_>) -> Option<Node<'tree>> {
    if !matches!(node.kind(), "call_expression" | "call") {
        return None;
    }
    let callee = callee_of(node, facts.source)?;
    if !is_hook_call(facts.language, callee.name) {
        return None;
    }
    if let Some(block) = node.child_by_field_name("block") {
        return Some(block);
    }
    let arguments = items(node.child_by_field_name("arguments")?);
    let callback = arguments.last().copied()?;
    // A hook without a block, as `before(helper)`, is not known: the walk of
    // the arguments then finds a name only.
    Some(callback.child_by_field_name("body").unwrap_or(node))
}

/// The type and the name of each method that a subtype defines again.
fn overridden(index: &CodeIndex) -> HashSet<(&str, &str)> {
    let mut supertypes: HashMap<&str, Vec<&str>> = HashMap::new();
    for file in &index.files {
        for symbol in &file.symbols {
            if !symbol.supertypes.is_empty() {
                supertypes
                    .entry(&symbol.name)
                    .or_default()
                    .extend(symbol.supertypes.iter().map(|name| last_name(name)));
            }
        }
        for (implementor, implemented) in &file.implementations {
            supertypes
                .entry(last_name(implementor))
                .or_default()
                .push(last_name(implemented));
        }
    }
    for list in supertypes.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    let mut found = HashSet::new();
    for file in &index.files {
        for symbol in &file.symbols {
            if !is_function(symbol.kind) || is_constructor(symbol) {
                continue;
            }
            let Some(container) = symbol.container.as_deref() else {
                continue;
            };
            let mut seen = HashSet::new();
            let mut waiting = vec![container];
            while let Some(name) = waiting.pop() {
                for parent in supertypes.get(name).into_iter().flatten() {
                    if seen.insert(*parent) {
                        found.insert((*parent, symbol.name.as_str()));
                        waiting.push(parent);
                    }
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests;
