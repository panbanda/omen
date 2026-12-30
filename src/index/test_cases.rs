//! The tests of a file: the unit that a test runner reports.
//!
//! `test_code` tells if a definition is test code. This module reads the
//! definitions and the blocks for which that rule says yes, and gives each
//! test its name, its body, and two facts of the source: if the source
//! disables the test without a condition, and if the declaration of the test
//! says how it can fail. A hook, a fixture, a benchmark, a fuzz target, and a
//! documentation example are not tests.
//!
//! In ECMAScript and in RSpec a test is a call with a title and a callback.
//! Such a test has no symbol.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use tree_sitter::Node;

use super::model::{ImportBinding, Span, Symbol, TestRole};
use super::test_code::{
    is_in_ranges, last_segment, names_test_path, rust_attribute_runs, rust_attribute_text,
    CSHARP_TEST_METHODS, C_TEST_MACROS, JAVA_TEST_METHODS, RUST_INERT_ATTRIBUTES,
    RUST_TEST_ATTRIBUTES,
};
use crate::core::Language;

/// The separator between the title of a suite and the title of a test.
const TITLE_SEPARATOR: &str = " > ";

/// The most bytes that the name of a test has. The titles of the outer suites
/// are cut first.
const NAME_BYTES: usize = 1024;

/// The part of the source that disables a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disabled {
    /// The form without its arguments, such as `#[ignore]`, `@Disabled`, or `it.skip`.
    pub form: String,
    /// The line of the form. Lines start at 1.
    pub line: u32,
}

/// What the declaration of a test says about the ways in which it can fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Declared {
    /// Nothing. The body gives the answer.
    #[default]
    Nothing,
    /// The declaration has a part that omen does not know, such as a custom
    /// attribute, a fixture, or a base class. That part can check something.
    NotKnown,
    /// The declaration has a check, such as an expected exception or an expected result.
    Check,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestCase {
    /// The name in its file: the key of the symbol without the file, the
    /// titles of the suites and of the test, or `Suite.Name` of a C++ macro.
    pub name: String,
    /// The definition, or the call that registers the test.
    pub range: Span,
    /// The bytes of the body. For a callback, this is the body of the callback.
    pub body: Option<Range<usize>>,
    /// The position in `FileSymbols::symbols`, when the test is a symbol.
    pub symbol: Option<usize>,
    pub disabled: Option<Disabled>,
    pub declared: Declared,
}

/// A block or a class that contains tests. The two marks are for this suite
/// and for each suite around it.
struct Suite {
    end_byte: usize,
    title: Option<String>,
    disabled: Option<Disabled>,
    declared: Declared,
}

/// What the attributes of a definition, or the parts of a call, say.
#[derive(Default)]
struct Marks {
    is_test: bool,
    /// Pytest gives the result of the function to its tests.
    is_fixture: bool,
    disabled: Option<Disabled>,
    declared: Declared,
}

impl Marks {
    fn disable(&mut self, form: impl Into<String>, node: Node<'_>) {
        if self.disabled.is_none() {
            self.disabled = Some(Disabled {
                form: form.into(),
                line: line_of(node),
            });
        }
    }

    fn declare(&mut self, declared: Declared) {
        self.declared = self.declared.max(declared);
    }
}

/// The parts of a call: what it is called on, and its name.
#[derive(Debug, Clone, Copy)]
pub struct Callee<'tree, 'source> {
    pub receiver: Option<Node<'tree>>,
    pub name: &'source str,
}

fn line_of(node: Node<'_>) -> u32 {
    node.start_position().row as u32 + 1
}

pub(crate) fn text<'source>(node: Node<'_>, source: &'source [u8]) -> &'source str {
    node.utf8_text(source).unwrap_or("")
}

/// The named children that are not comments, in one pass of a cursor.
pub(crate) fn items<'tree>(node: Node<'tree>) -> Vec<Node<'tree>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| !child.is_extra())
        .collect()
}

/// The receiver and the name of the call `call`. `None` when the callee is
/// not a name, as in `make()()`.
pub(crate) fn callee_of<'tree, 'source>(
    call: Node<'tree>,
    source: &'source [u8],
) -> Option<Callee<'tree, 'source>> {
    let named = |receiver: Option<Node<'tree>>, name: Option<Node<'tree>>| {
        name.map(|name| Callee {
            receiver,
            name: text(name, source),
        })
    };
    match call.kind() {
        // Java, PHP, and Ruby have the parts in the call.
        "method_invocation" => {
            return named(
                call.child_by_field_name("object"),
                call.child_by_field_name("name"),
            )
        }
        "member_call_expression" | "nullsafe_member_call_expression" => {
            return named(
                call.child_by_field_name("object"),
                call.child_by_field_name("name"),
            )
        }
        "scoped_call_expression" => {
            return named(
                call.child_by_field_name("scope"),
                call.child_by_field_name("name"),
            )
        }
        "call" if call.child_by_field_name("method").is_some() => {
            return named(
                call.child_by_field_name("receiver"),
                call.child_by_field_name("method"),
            )
        }
        "command" => {
            return named(
                None,
                call.child_by_field_name("name")
                    .and_then(|name| name.named_child(0)),
            )
        }
        "macro_invocation" => {
            return call.child_by_field_name("macro").map(|name| Callee {
                receiver: None,
                name: last_segment(text(name, source)),
            })
        }
        _ => {}
    }
    let mut function = call.child_by_field_name("function")?;
    if function.kind() == "generic_function" {
        function = function.child_by_field_name("function")?;
    }
    let part = |name: &str| function.child_by_field_name(name);
    match function.kind() {
        "identifier" | "field_identifier" | "name" | "simple_identifier" => {
            named(None, Some(function))
        }
        // Rust `a.b`, C and C++ `a.b` and `a->b`.
        "field_expression" => named(part("value").or(part("argument")), part("field")),
        "selector_expression" => named(part("operand"), part("field")),
        "attribute" => named(part("object"), part("attribute")),
        "member_expression" => named(part("object"), part("property")),
        "member_access_expression" => named(part("expression"), part("name")),
        "scoped_identifier" => named(part("path"), part("name")),
        "qualified_identifier" | "qualified_name" => Some(Callee {
            receiver: part("scope"),
            name: last_segment(text(function, source)),
        }),
        "generic_name" | "template_function" => Some(Callee {
            receiver: None,
            name: text(function, source)
                .split('<')
                .next()
                .unwrap_or("")
                .trim(),
        }),
        _ => None,
    }
}

/// The source of a callee such as `it.skip`, for a short output.
fn callee_text(call: Node<'_>, source: &[u8]) -> String {
    let end = call
        .child_by_field_name("arguments")
        .map_or(call.end_byte(), |arguments| arguments.start_byte());
    let end = end.min(call.start_byte() + 80);
    String::from_utf8_lossy(&source[call.start_byte()..end])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first statement that the body runs. A docstring is not a statement
/// that runs, and `t.Parallel()` and `t.Helper()` of Go change no result.
fn first_statement<'tree>(
    body: Node<'tree>,
    language: Language,
    source: &[u8],
) -> Option<Node<'tree>> {
    let is_expression = matches!(
        language,
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx
    ) && body.kind() != "statement_block";
    if is_expression {
        return Some(body);
    }
    let mut statements = items(body);
    if language == Language::Go {
        statements = statements
            .into_iter()
            .find(|list| list.kind() == "statement_list")
            .map(items)
            .unwrap_or_default();
    }
    for statement in statements {
        let inner = match statement.kind() {
            "expression_statement" | "return_statement" => statement.named_child(0),
            _ => Some(statement),
        };
        let Some(inner) = inner else {
            return Some(statement);
        };
        if language == Language::Python && inner.kind() == "string" {
            continue;
        }
        if language == Language::Go && inner.kind() == "call_expression" {
            let name = callee_of(inner, source).map_or("", |callee| callee.name);
            if matches!(name, "Parallel" | "Helper") {
                continue;
            }
        }
        return Some(inner);
    }
    None
}

fn is_literal_false(node: Option<Node<'_>>, source: &[u8]) -> bool {
    node.is_some_and(|node| text(node, source).trim() == "false")
}

/// The calls that end a test and tell the runner that it did not run.
///
/// `call` is the first statement of the test. A skip with a condition as its
/// argument is not a skip without a condition.
fn skip_form(call: Node<'_>, language: Language, source: &[u8]) -> Option<String> {
    let mut call = call;
    // `GTEST_SKIP() << "reason"`.
    while language == Language::Cpp && call.kind() == "binary_expression" {
        call = call.child_by_field_name("left")?;
    }
    if call.kind() == "identifier" {
        // Ruby has no parentheses: `skip`.
        let name = text(call, source);
        return (language == Language::Ruby && matches!(name, "skip" | "omit"))
            .then(|| name.to_string());
    }
    if language == Language::Python && call.kind() == "raise_statement" {
        let raised = call.named_child(0)?;
        let path = text(raised, source).split('(').next()?.trim();
        return matches!(last_segment(path), "SkipTest" | "Skipped")
            .then(|| format!("raise {path}"));
    }
    if language == Language::Java && call.kind() == "throw_statement" {
        let raised = call.named_child(0)?.child_by_field_name("type")?;
        let name = last_segment(text(raised, source));
        return matches!(
            name,
            "SkipException" | "TestAbortedException" | "TestSkippedException"
        )
        .then(|| format!("throw new {name}"));
    }
    let callee = callee_of(call, source)?;
    let arguments: Vec<Node<'_>> = call
        .child_by_field_name("arguments")
        .map(items)
        .unwrap_or_default();
    let receiver = callee
        .receiver
        .map_or("", |receiver| text(receiver, source).trim());
    let name = callee.name;
    let is_skip = match language {
        Language::Go => {
            matches!(name, "Skip" | "Skipf" | "SkipNow") && matches!(receiver, "t" | "tt" | "tb")
        }
        Language::Python => {
            (name == "skip" && receiver == "pytest") || (name == "skipTest" && receiver == "self")
        }
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx => {
            // `test.skip(condition, reason)` of Playwright has a condition.
            let unconditional = arguments.first().is_none_or(|first| {
                matches!(first.kind(), "string" | "template_string")
                    || text(*first, source) == "true"
            });
            matches!(name, "skip" | "fixme")
                && unconditional
                && matches!(receiver, "this" | "t" | "ctx" | "context" | "test" | "it")
        }
        Language::Java => {
            (name == "abort" && matches!(receiver, "Assumptions" | ""))
                || (name == "assumeTrue"
                    && (is_literal_false(arguments.first().copied(), source)
                        || is_literal_false(arguments.get(1).copied(), source)))
        }
        Language::CSharp => {
            receiver == "Assert" && matches!(name, "Ignore" | "Inconclusive" | "Skip")
        }
        Language::Ruby => receiver.is_empty() && matches!(name, "skip" | "omit"),
        Language::Php => matches!(name, "markTestSkipped" | "markTestIncomplete"),
        Language::Cpp | Language::C => {
            matches!(
                name,
                "GTEST_SKIP" | "SKIP" | "TEST_IGNORE" | "TEST_IGNORE_MESSAGE" | "cr_skip_test"
            ) || (name == "skip" && arguments.is_empty())
        }
        Language::Bash => name == "startSkipping",
        Language::Rust => false,
    };
    is_skip.then(|| callee_text(call, source))
}

/// The walk of one tree that finds the tests.
struct Finder<'a, 'tree> {
    language: Language,
    source: &'a [u8],
    symbols: &'a [Symbol],
    /// The position of each symbol, by the first byte of its name.
    by_name: HashMap<usize, usize>,
    test_ranges: &'a [Range<usize>],
    test_file: bool,
    ancestors: Vec<Node<'tree>>,
    suites: Vec<Suite>,
    /// The classes and the functions that contain the node, the nearest last.
    owners: Vec<Node<'tree>>,
    /// The end of the last test. A test in a test is a part of the outer test.
    last_end: usize,
    /// The nodes whose Rust attributes the walk read.
    read_parents: HashSet<usize>,
    /// The use of a test macro that has its body in the next statement.
    pending_macro: Option<Node<'tree>>,
    /// The base class `TestCase` of PHP is the class of PHPUnit.
    phpunit: bool,
    found: Vec<TestCase>,
}

/// The tests of a file, in source order.
pub(crate) fn test_cases(
    root: Node<'_>,
    source: &[u8],
    language: Language,
    symbols: &[Symbol],
    imports: &[ImportBinding],
    test_ranges: &[Range<usize>],
    test_file: bool,
) -> Vec<TestCase> {
    if !test_file && test_ranges.is_empty() {
        return Vec::new();
    }
    let phpunit = language == Language::Php
        && imports
            .iter()
            .any(|import| import.module_path.contains("PHPUnit\\Framework"));
    let mut finder = Finder {
        language,
        source,
        symbols,
        by_name: symbols
            .iter()
            .enumerate()
            .map(|(position, symbol)| (symbol.name_range.start_byte, position))
            .collect(),
        test_ranges,
        test_file,
        ancestors: Vec::new(),
        suites: Vec::new(),
        owners: Vec::new(),
        last_end: 0,
        read_parents: HashSet::new(),
        pending_macro: None,
        phpunit,
        found: Vec::new(),
    };
    finder.suites.extend(finder.module_suite(root));
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        if node.is_named() && !node.is_extra() {
            finder.visit(node);
        }
        if cursor.goto_first_child() {
            finder.ancestors.push(node);
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                finder
                    .found
                    .sort_by_key(|case| (case.range.start_byte, case.range.end_byte));
                return finder.found;
            }
            finder.ancestors.pop();
        }
    }
}

impl<'a, 'tree> Finder<'a, 'tree> {
    fn text(&self, node: Node<'_>) -> &'a str {
        text(node, self.source)
    }

    fn visit(&mut self, node: Node<'tree>) {
        while self
            .suites
            .last()
            .is_some_and(|suite| suite.end_byte <= node.start_byte())
        {
            self.suites.pop();
        }
        while self
            .owners
            .last()
            .is_some_and(|owner| owner.end_byte() <= node.start_byte())
        {
            self.owners.pop();
        }
        self.visit_kind(node);
        if matches!(
            node.kind(),
            "class_definition" | "class_declaration" | "function_definition" | "function_item"
        ) {
            self.owners.push(node);
        }
    }

    fn visit_kind(&mut self, node: Node<'tree>) {
        match (self.language, node.kind()) {
            (Language::Rust, "attribute_item") => self.rust(),
            (Language::Python, "function_definition") => self.python_function(node),
            (Language::Python, "class_definition") => {
                let mut marks = self.python_decorators();
                let bases = node
                    .child_by_field_name("superclasses")
                    .map(items)
                    .unwrap_or_default();
                let known = |base: &Node<'_>| {
                    matches!(
                        self.text(*base),
                        "object"
                            | "TestCase"
                            | "unittest.TestCase"
                            | "IsolatedAsyncioTestCase"
                            | "unittest.IsolatedAsyncioTestCase"
                    )
                };
                if !bases.iter().all(known) {
                    marks.declare(Declared::NotKnown);
                }
                self.open_suite(node, None, marks);
            }
            (
                Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx,
                "call_expression",
            ) => self.ecma(node),
            (Language::Go, "function_declaration") => self.go(node),
            (Language::Java, "class_declaration") => {
                let mut marks = self.java_annotations(node);
                let base = node
                    .child_by_field_name("superclass")
                    .and_then(|base| base.named_child(0));
                if base.is_some_and(|base| last_segment(self.text(base)) != "TestCase") {
                    marks.declare(Declared::NotKnown);
                }
                if self.java_has_rule(node) {
                    marks.declare(Declared::NotKnown);
                }
                self.open_suite(node, None, marks);
            }
            (Language::Java, "method_declaration") => self.java_method(node),
            (Language::CSharp, "class_declaration") => {
                let mut marks = self.csharp_attributes(node);
                if items(node).iter().any(|child| child.kind() == "base_list") {
                    marks.declare(Declared::NotKnown);
                }
                self.open_suite(node, None, marks);
            }
            (Language::CSharp, "method_declaration") => self.csharp_method(node),
            (Language::Ruby, "class") => {
                let mut marks = Marks::default();
                let base = node
                    .child_by_field_name("superclass")
                    .map_or("", |base| self.text(base).trim_start_matches('<').trim());
                if !matches!(
                    base.trim_start_matches("::"),
                    "Minitest::Test"
                        | "Minitest::Spec"
                        | "Test::Unit::TestCase"
                        | "ActiveSupport::TestCase"
                ) {
                    marks.declare(Declared::NotKnown);
                }
                let name = node
                    .child_by_field_name("name")
                    .map(|name| self.text(name).to_string());
                self.open_suite(node, name, marks);
            }
            (Language::Ruby, "method") => {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |name| self.text(name));
                if name.starts_with("test_") {
                    self.add_symbol(node, node, Marks::default());
                }
            }
            (Language::Ruby, "call") => self.ruby_block(node),
            (Language::Php, "class_declaration") => {
                let mut marks = Marks::default();
                let base = items(node)
                    .into_iter()
                    .find(|child| child.kind() == "base_clause")
                    .map(|base| self.text(base).trim_start_matches("extends").trim());
                let known = base.is_some_and(|base| {
                    base.trim_start_matches('\\') == "PHPUnit\\Framework\\TestCase"
                        || base == "PHPUnit_Framework_TestCase"
                        || (base == "TestCase" && self.phpunit)
                });
                if !known {
                    marks.declare(Declared::NotKnown);
                }
                self.open_suite(node, None, marks);
            }
            (Language::Php, "method_declaration") => self.php_method(node),
            (Language::C | Language::Cpp, _) => self.c(node),
            (Language::Bash, "function_definition") => {
                self.add_symbol(node, node, Marks::default());
            }
            _ => {}
        }
    }

    fn open_suite(&mut self, node: Node<'tree>, title: Option<String>, marks: Marks) {
        self.push_suite(node.end_byte(), title, marks);
    }

    fn push_suite(&mut self, end_byte: usize, title: Option<String>, marks: Marks) {
        let outer = self.suites.last();
        let declared = outer.map_or(Declared::Nothing, |outer| outer.declared);
        let disabled = marks
            .disabled
            .or_else(|| outer.and_then(|outer| outer.disabled.clone()));
        self.suites.push(Suite {
            end_byte,
            title,
            disabled,
            declared: declared.max(marks.declared),
        });
    }

    /// Adds the test, with what the suites around it say.
    fn add(
        &mut self,
        node: Node<'tree>,
        name: String,
        symbol: Option<usize>,
        body: Option<Node<'tree>>,
        mut marks: Marks,
    ) {
        if node.start_byte() < self.last_end {
            return;
        }
        if marks.disabled.is_none() {
            let first = body.and_then(|body| first_statement(body, self.language, self.source));
            if let Some(first) = first {
                if let Some(form) = skip_form(first, self.language, self.source) {
                    marks.disable(form, first);
                }
            }
        }
        let suite = self.suites.last();
        let disabled = marks
            .disabled
            .or_else(|| suite.and_then(|suite| suite.disabled.clone()));
        let declared = suite
            .map_or(Declared::Nothing, |suite| suite.declared)
            .max(marks.declared);
        self.last_end = node.end_byte();
        self.found.push(TestCase {
            name,
            range: Span::of(&node),
            body: body.map(|body| body.byte_range()),
            symbol,
            disabled,
            declared,
        });
    }

    /// Adds the test that is the symbol of `definition`, when the rule of
    /// `test_code` makes it a test entry.
    fn add_symbol(&mut self, definition: Node<'tree>, named: Node<'tree>, marks: Marks) {
        let Some(name) = named.child_by_field_name("name") else {
            return;
        };
        let Some(position) = self.by_name.get(&name.start_byte()).copied() else {
            return;
        };
        let symbol = &self.symbols[position];
        if symbol.test_role != TestRole::Entry || !symbol.is_callable() {
            return;
        }
        let name = key_name(symbol);
        let body = definition.child_by_field_name("body");
        self.add(definition, name, Some(position), body, marks);
    }

    /// The titles of the suites, and then `title`.
    fn title_path(&self, title: &str) -> String {
        let mut parts = vec![title];
        let mut bytes = title.len();
        for suite in self.suites.iter().rev().take(NAME_BYTES) {
            if let Some(outer) = suite.title.as_deref() {
                bytes += outer.len() + TITLE_SEPARATOR.len();
                if bytes > NAME_BYTES {
                    break;
                }
                parts.push(outer);
            }
        }
        parts.reverse();
        parts.join(TITLE_SEPARATOR)
    }

    fn in_test_code(&self, node: Node<'_>) -> bool {
        self.test_file || is_in_ranges(self.test_ranges, node.start_byte())
    }

    /// The text of a title, without its quotation marks and on one line.
    fn title_of(&self, node: Node<'_>) -> String {
        let text = self.text(node);
        let inner = match node.kind() {
            "string" | "template_string" | "string_literal" => {
                let quote = text.chars().next().unwrap_or('"');
                text.strip_prefix(quote)
                    .and_then(|text| text.strip_suffix(quote))
                    .unwrap_or(text)
            }
            _ => text,
        };
        let mut title = inner.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.len() > NAME_BYTES / 4 {
            let end = (0..=NAME_BYTES / 4)
                .rev()
                .find(|end| title.is_char_boundary(*end))
                .unwrap_or(0);
            title.truncate(end);
        }
        title
    }

    /// The suite of the whole file: a statement of the file can disable each test.
    fn module_suite(&self, root: Node<'tree>) -> Option<Suite> {
        if self.language != Language::Python {
            return None;
        }
        let mut marks = Marks::default();
        for statement in items(root) {
            let Some(inner) = (match statement.kind() {
                "expression_statement" => statement.named_child(0),
                "raise_statement" => Some(statement),
                _ => None,
            }) else {
                continue;
            };
            if inner.kind() == "assignment" {
                let is_mark = inner
                    .child_by_field_name("left")
                    .is_some_and(|left| self.text(left) == "pytestmark");
                let value = inner.child_by_field_name("right").filter(|_| is_mark);
                let values = match value {
                    Some(value) if matches!(value.kind(), "list" | "tuple") => items(value),
                    Some(value) => vec![value],
                    None => Vec::new(),
                };
                for value in values {
                    self.python_mark(self.text(value), value, &mut marks);
                }
            } else if let Some(form) = skip_form(inner, self.language, self.source) {
                marks.disable(form, inner);
            }
        }
        Some(Suite {
            end_byte: usize::MAX,
            title: None,
            disabled: marks.disabled,
            declared: marks.declared,
        })
    }

    // ----- Rust -----

    /// Reads the attributes of each function of the nearest ancestor. The
    /// first attribute of a parent gives all its runs in one pass. A function
    /// in a function is not a test.
    fn rust(&mut self) {
        let Some(parent) = self.ancestors.last().copied() else {
            return;
        };
        let in_function = self
            .owners
            .last()
            .is_some_and(|owner| owner.kind() == "function_item");
        if !self.read_parents.insert(parent.id()) || in_function {
            return;
        }
        for (attributes, function) in rust_attribute_runs(parent) {
            if function.kind() != "function_item" {
                continue;
            }
            let marks = self.rust_attributes(&attributes, function);
            if marks.is_test {
                self.add_symbol(function, function, marks);
                // The functions of one parent come before the modules between them.
                self.last_end = 0;
            }
        }
    }

    fn rust_attributes(&self, attributes: &[Node<'_>], function: Node<'_>) -> Marks {
        /// The attributes that register a test and add no check of their own.
        const PLAIN_TESTS: [&str; 14] = [
            "test",
            "core::prelude::v1::test",
            "std::prelude::v1::test",
            "tokio::test",
            "async_std::test",
            "smol_potat::test",
            "actix_rt::test",
            "actix_web::test",
            "test_log::test",
            "wasm_bindgen_test",
            "rstest",
            "rstest::rstest",
            "test_case",
            "test_case::test_case",
        ];
        /// The attributes of a test that change no result.
        const PLAIN_MARKS: [&str; 7] = [
            "case",
            "values",
            "serial",
            "parallel",
            "trace",
            "test_matrix",
            "parameterized",
        ];
        let mut marks = Marks::default();
        let mut parameters_are_values = false;
        for attribute in attributes {
            let Some((path, arguments)) = rust_attribute_text(*attribute, self.source) else {
                continue;
            };
            let name = last_segment(path);
            if name == "bench" {
                return Marks::default();
            }
            let registers = RUST_TEST_ATTRIBUTES.contains(&name) || names_test_path(arguments);
            marks.is_test |= registers;
            parameters_are_values |=
                matches!(name, "test_case" | "test_matrix" | "parameterized" | "case");
            match name {
                "ignore" => marks.disable("#[ignore]", *attribute),
                "should_panic" | "quickcheck" | "proptest" => marks.declare(Declared::Check),
                "test_case" | "test_matrix" if arguments.contains("=>") => {
                    marks.declare(Declared::Check);
                }
                "timeout" => marks.declare(Declared::NotKnown),
                _ if PLAIN_TESTS.contains(&path)
                    || PLAIN_MARKS.contains(&name)
                    || RUST_INERT_ATTRIBUTES.contains(&name) => {}
                _ => marks.declare(Declared::NotKnown),
            }
        }
        // A parameter without a value is a fixture of `rstest`.
        let has_parameters = function
            .child_by_field_name("parameters")
            .is_some_and(|parameters| {
                items(parameters)
                    .iter()
                    .any(|parameter| parameter.kind() == "parameter")
            });
        if has_parameters && !parameters_are_values {
            marks.declare(Declared::NotKnown);
        }
        marks
    }

    // ----- Python -----

    /// The decorators of the definition that the walk is at.
    fn python_decorators(&self) -> Marks {
        let mut marks = Marks::default();
        let Some(parent) = self
            .ancestors
            .last()
            .filter(|parent| parent.kind() == "decorated_definition")
        else {
            return marks;
        };
        for decorator in items(*parent) {
            if decorator.kind() == "decorator" {
                let text = self.text(decorator).trim_start_matches('@').trim();
                self.python_mark(text, decorator, &mut marks);
            }
        }
        marks
    }

    /// Reads one decorator or one element of `pytestmark`.
    fn python_mark(&self, text: &str, node: Node<'_>, marks: &mut Marks) {
        let (path, arguments) = text.split_once('(').unwrap_or((text, ""));
        let path = path.trim();
        let first = arguments.split([',', ')']).next().unwrap_or("").trim();
        let form = || format!("@{path}");
        match last_segment(path) {
            "skip" => marks.disable(form(), node),
            "skipif" | "skipIf" if matches!(first, "True" | "1") => marks.disable(form(), node),
            "skipUnless" if matches!(first, "False" | "0") => marks.disable(form(), node),
            "skipif" | "skipIf" | "skipUnless" => {}
            "expectedFailure" => marks.declare(Declared::Check),
            // These marks select a test or give it values.
            "parametrize" | "asyncio" | "anyio" | "slow" | "unit" | "integration" | "smoke"
            | "fast" | "django_db" => {}
            "staticmethod" | "classmethod" => {}
            "fixture" => marks.is_fixture = true,
            _ => marks.declare(Declared::NotKnown),
        }
    }

    fn python_function(&mut self, node: Node<'tree>) {
        let name = node
            .child_by_field_name("name")
            .map_or("", |name| self.text(name));
        if !name.starts_with("test") {
            return;
        }
        // Pytest and unittest do not call a function in a function.
        let nested = self
            .owners
            .last()
            .is_some_and(|owner| owner.kind() == "function_definition");
        if nested {
            return;
        }
        let mut marks = self.python_decorators();
        if marks.is_fixture {
            return;
        }
        if self.python_needs_fixtures(node) {
            marks.declare(Declared::NotKnown);
        }
        self.add_symbol(node, node, marks);
    }

    /// A parameter that is not a value of `parametrize` is a fixture. A
    /// fixture that omen does not know can check something at its end.
    fn python_needs_fixtures(&self, function: Node<'_>) -> bool {
        const PLAIN_FIXTURES: [&str; 10] = [
            "self",
            "cls",
            "tmp_path",
            "tmpdir",
            "tmp_path_factory",
            "monkeypatch",
            "capsys",
            "capfd",
            "caplog",
            "request",
        ];
        let Some(parameters) = function.child_by_field_name("parameters") else {
            return false;
        };
        let decorators = self
            .ancestors
            .last()
            .filter(|parent| parent.kind() == "decorated_definition")
            .map(|parent| {
                let end = function.start_byte();
                String::from_utf8_lossy(&self.source[parent.start_byte()..end]).into_owned()
            })
            .unwrap_or_default();
        let values: std::collections::HashSet<&str> = decorators
            .split(|character: char| !character.is_alphanumeric() && character != '_')
            .collect();
        items(parameters).into_iter().any(|parameter| {
            let name = match parameter.kind() {
                "identifier" => self.text(parameter),
                "typed_parameter" => parameter.named_child(0).map_or("", |name| self.text(name)),
                // A parameter with a default value is not a fixture.
                _ => return false,
            };
            !PLAIN_FIXTURES.contains(&name) && !values.contains(name)
        })
    }

    // ----- ECMAScript -----

    fn ecma(&mut self, call: Node<'tree>) {
        let Some(arguments) = call.child_by_field_name("arguments") else {
            return;
        };
        // The rule of `test_code` accepts only a call with a title and a
        // callback. The test of the arguments comes first, because the read
        // of the callee costs the length of its chain.
        let values = items(arguments);
        let Some(title) = values
            .first()
            .filter(|title| matches!(title.kind(), "string" | "template_string"))
        else {
            return;
        };
        let Some(callback) = values.iter().rev().find(|value| {
            matches!(
                value.kind(),
                "arrow_function" | "function_expression" | "function" | "generator_function"
            )
        }) else {
            return;
        };
        if !self.in_test_code(call) {
            return;
        }
        let Some((root, members)) = self.ecma_chain(call) else {
            return;
        };
        let known = |member: &&str| {
            matches!(
                *member,
                "only"
                    | "skip"
                    | "each"
                    | "for"
                    | "concurrent"
                    | "sequential"
                    | "serial"
                    | "parallel"
                    | "failing"
                    | "fails"
                    | "fixme"
                    | "describe"
                    | "skipIf"
                    | "runIf"
                    | "if"
                    | "todoIf"
                    | "todo"
            )
        };
        if !members.iter().all(known) {
            return;
        }
        let is_suite = match root {
            "describe" | "fdescribe" | "xdescribe" | "context" | "xcontext" | "suite" => true,
            "it" | "test" | "fit" | "xit" | "xtest" => members.contains(&"describe"),
            _ => return,
        };
        let mut marks = Marks::default();
        if matches!(root, "xdescribe" | "xcontext" | "xit" | "xtest")
            || members.contains(&"skip")
            || members.contains(&"fixme")
        {
            let form = std::iter::once(root)
                .chain(members.iter().copied())
                .collect::<Vec<_>>()
                .join(".");
            marks.disable(form, call);
        }
        for options in values.iter().filter(|value| value.kind() == "object") {
            for pair in items(*options) {
                let key = pair
                    .child_by_field_name("key")
                    .map_or("", |key| self.text(key));
                let skips = pair.child_by_field_name("value").is_some_and(|value| {
                    self.text(value) == "true"
                        || (value.kind() == "string" && value.byte_range().len() > 2)
                });
                if key == "skip" && skips {
                    marks.disable("skip: true", pair);
                }
            }
        }
        let title = self.title_of(*title);
        if is_suite {
            self.open_suite(call, Some(title), marks);
            return;
        }
        if members.contains(&"failing") || members.contains(&"fails") {
            marks.declare(Declared::Check);
        }
        // The callback of a table gets the values of the table. In a
        // different test, a parameter is `done`, a test context, or a fixture.
        let has_parameters = callback.child_by_field_name("parameter").is_some()
            || callback
                .child_by_field_name("parameters")
                .is_some_and(|parameters| {
                    items(parameters)
                        .iter()
                        .any(|parameter| !self.text(*parameter).starts_with("this"))
                });
        if has_parameters && !members.contains(&"each") {
            marks.declare(Declared::NotKnown);
        }
        let name = self.title_path(&title);
        let body = callback.child_by_field_name("body");
        self.add(call, name, None, body, marks);
    }

    /// The first name of the callee and the names after it: `it.skip.each(table)`
    /// gives `it`, `skip`, `each`. The callee of a test is short.
    fn ecma_chain(&self, call: Node<'tree>) -> Option<(&'a str, Vec<&'a str>)> {
        const LONGEST: usize = 8;
        let mut members = Vec::new();
        let mut current = call.child_by_field_name("function")?;
        for _ in 0..LONGEST {
            current = match current.kind() {
                "identifier" => {
                    members.reverse();
                    return Some((self.text(current), members));
                }
                "member_expression" => {
                    members.push(self.text(current.child_by_field_name("property")?));
                    current.child_by_field_name("object")?
                }
                "call_expression" => current.child_by_field_name("function")?,
                _ => return None,
            };
        }
        None
    }

    // ----- Go -----

    fn go(&mut self, node: Node<'tree>) {
        let name = node
            .child_by_field_name("name")
            .map_or("", |name| self.text(name));
        // `TestMain` is the entry of the test binary.
        let takes_t = node
            .child_by_field_name("parameters")
            .is_some_and(|parameters| self.text(parameters).contains("testing.T"));
        if name.starts_with("Test") && name != "TestMain" && takes_t {
            self.add_symbol(node, node, Marks::default());
        }
    }

    // ----- Java -----

    fn java_annotations(&self, node: Node<'_>) -> Marks {
        /// The annotations that register a test, select it, or give it values.
        const PLAIN: [&str; 28] = [
            "Test",
            "ParameterizedTest",
            "RepeatedTest",
            "TestFactory",
            "DisplayName",
            "DisplayNameGeneration",
            "Tag",
            "Tags",
            "Order",
            "TestMethodOrder",
            "TestInstance",
            "Nested",
            "Category",
            "ValueSource",
            "CsvSource",
            "CsvFileSource",
            "MethodSource",
            "EnumSource",
            "NullSource",
            "EmptySource",
            "NullAndEmptySource",
            "ArgumentsSource",
            "Override",
            "SuppressWarnings",
            "Deprecated",
            "FixMethodOrder",
            "Disabled",
            "Ignore",
        ];
        let mut marks = Marks::default();
        let Some(modifiers) = items(node)
            .into_iter()
            .find(|child| child.kind() == "modifiers")
        else {
            return marks;
        };
        for annotation in items(modifiers) {
            if !matches!(annotation.kind(), "marker_annotation" | "annotation") {
                continue;
            }
            let name = annotation
                .child_by_field_name("name")
                .map_or("", |name| last_segment(self.text(name)));
            marks.is_test |= JAVA_TEST_METHODS.contains(&name);
            if matches!(name, "Disabled" | "Ignore") {
                marks.disable(format!("@{name}"), annotation);
            }
            // The runner reads a condition such as `@DisabledOnOs`.
            let is_condition = name.starts_with("Enabled") || name.starts_with("Disabled");
            if !PLAIN.contains(&name) && !is_condition {
                marks.declare(Declared::NotKnown);
            }
            let arguments = annotation
                .child_by_field_name("arguments")
                .map(items)
                .unwrap_or_default();
            for argument in arguments.iter().filter(|_| name == "Test") {
                let key = argument
                    .child_by_field_name("key")
                    .map_or("", |key| self.text(key));
                match key {
                    "enabled"
                        if is_literal_false(argument.child_by_field_name("value"), self.source) =>
                    {
                        marks.disable("@Test(enabled = false)", *argument);
                    }
                    "expected" | "expectedExceptions" => marks.declare(Declared::Check),
                    "enabled" | "description" | "groups" | "priority" => {}
                    _ => marks.declare(Declared::NotKnown),
                }
            }
        }
        marks
    }

    /// The class has a rule or an extension of JUnit. It can check something
    /// after each test.
    fn java_has_rule(&self, class: Node<'_>) -> bool {
        let Some(body) = class.child_by_field_name("body") else {
            return false;
        };
        items(body)
            .into_iter()
            .filter(|member| member.kind() == "field_declaration")
            .filter_map(|field| field.named_child(0))
            .filter(|modifiers| modifiers.kind() == "modifiers")
            .any(|modifiers| {
                let text = self.text(modifiers);
                text.contains("Rule") || text.contains("RegisterExtension")
            })
    }

    fn java_method(&mut self, node: Node<'tree>) {
        let mut marks = self.java_annotations(node);
        let is_void = node
            .child_by_field_name("type")
            .is_some_and(|returns| returns.kind() == "void_type");
        if !is_void {
            marks.declare(Declared::NotKnown);
        }
        // JUnit 3 finds a test by its name in a subclass of `TestCase`.
        let is_junit3 = || {
            let name = node
                .child_by_field_name("name")
                .map_or("", |name| self.text(name));
            let class = self.owners.last();
            name.starts_with("test")
                && class
                    .and_then(|class| class.child_by_field_name("superclass"))
                    .is_some_and(|base| self.text(base).trim_end().ends_with("TestCase"))
        };
        if marks.is_test || is_junit3() {
            self.add_symbol(node, node, marks);
        }
    }

    // ----- C# -----

    fn csharp_attributes(&self, node: Node<'_>) -> Marks {
        /// The attributes that register a test, select it, or give it values.
        const PLAIN: [&str; 32] = [
            "Test",
            "TestCase",
            "TestCaseSource",
            "Fact",
            "Theory",
            "TestMethod",
            "DataTestMethod",
            "InlineData",
            "MemberData",
            "ClassData",
            "DataRow",
            "DynamicData",
            "Category",
            "TestCategory",
            "Trait",
            "Description",
            "Order",
            "Priority",
            "Author",
            "Owner",
            "Platform",
            "TestFixture",
            "TestClass",
            "Parallelizable",
            "NonParallelizable",
            "Collection",
            "DisplayName",
            "Obsolete",
            "SuppressMessage",
            "Ignore",
            "Explicit",
            "ExcludeFromCodeCoverage",
        ];
        let mut marks = Marks::default();
        let lists = items(node)
            .into_iter()
            .filter(|child| child.kind() == "attribute_list");
        for attribute in lists.flat_map(items) {
            let name = attribute
                .child_by_field_name("name")
                .map_or("", |name| last_segment(self.text(name)));
            let name = name.strip_suffix("Attribute").unwrap_or(name);
            marks.is_test |= CSHARP_TEST_METHODS.contains(&name);
            if matches!(name, "Ignore" | "Explicit") {
                marks.disable(format!("[{name}]"), attribute);
            }
            if name == "ExpectedException" {
                marks.declare(Declared::Check);
            } else if !PLAIN.contains(&name) {
                marks.declare(Declared::NotKnown);
            }
            let arguments = items(attribute)
                .into_iter()
                .filter(|child| child.kind() == "attribute_argument_list")
                .flat_map(items);
            for argument in arguments {
                let key = argument
                    .child_by_field_name("name")
                    .map_or("", |key| self.text(key));
                match (name, key) {
                    ("Fact" | "Theory", "Skip") if !self.text(argument).ends_with("null") => {
                        marks.disable(format!("[{name}(Skip)]"), argument);
                    }
                    (_, "ExpectedResult") => marks.declare(Declared::Check),
                    (_, "Timeout") => marks.declare(Declared::NotKnown),
                    _ => {}
                }
            }
        }
        marks
    }

    fn csharp_method(&mut self, node: Node<'tree>) {
        let mut marks = self.csharp_attributes(node);
        if !marks.is_test {
            return;
        }
        let returns = node
            .child_by_field_name("returns")
            .map_or("void", |returns| self.text(returns));
        if !matches!(returns, "void" | "Task" | "ValueTask") {
            marks.declare(Declared::NotKnown);
        }
        self.add_symbol(node, node, marks);
    }

    // ----- Ruby -----

    fn ruby_block(&mut self, call: Node<'tree>) {
        let Some(block) = call.child_by_field_name("block") else {
            return;
        };
        let name = call
            .child_by_field_name("method")
            .map_or("", |method| self.text(method));
        let is_suite = matches!(
            name,
            "describe"
                | "context"
                | "feature"
                | "xdescribe"
                | "xcontext"
                | "xfeature"
                | "shared_examples"
                | "shared_examples_for"
                | "shared_context"
        );
        let is_test = matches!(
            name,
            "it" | "specify"
                | "example"
                | "scenario"
                | "test"
                | "its"
                | "should"
                | "fit"
                | "xit"
                | "xspecify"
                | "xexample"
                | "xscenario"
                | "skip"
        );
        if !(is_suite || is_test) || !self.in_test_code(call) {
            return;
        }
        let receiver = call
            .child_by_field_name("receiver")
            .map(|receiver| self.text(receiver));
        if receiver.is_some_and(|receiver| !(is_suite && receiver == "RSpec")) {
            return;
        }
        let arguments = call
            .child_by_field_name("arguments")
            .map(items)
            .unwrap_or_default();
        let mut marks = Marks::default();
        if name.starts_with('x') || name == "skip" {
            marks.disable(name, call);
        }
        for argument in &arguments {
            match argument.kind() {
                "simple_symbol" if self.text(*argument) == ":skip" => {
                    marks.disable(":skip", *argument);
                }
                "pair" => {
                    let part = |field: &str| {
                        argument
                            .child_by_field_name(field)
                            .map_or("", |part| self.text(part))
                    };
                    let value = part("value");
                    if part("key").trim_matches(':') == "skip"
                        && (value == "true" || value.starts_with(['"', '\'']))
                    {
                        marks.disable("skip: true", *argument);
                    }
                }
                _ => {}
            }
        }
        let title = arguments
            .first()
            .filter(|first| !matches!(first.kind(), "pair" | "simple_symbol"))
            .map(|first| self.title_of(*first));
        if is_suite {
            // Shared examples run in the group that includes them.
            if name.starts_with("shared") {
                marks.declare(Declared::NotKnown);
            }
            self.open_suite(call, title, marks);
            return;
        }
        // `test "x" do` and `should "x" do` need a class, and `skip` needs a group.
        if matches!(name, "test" | "should" | "skip") && (self.suites.is_empty() || title.is_none())
        {
            return;
        }
        if !matches!(
            name,
            "it" | "specify" | "example" | "fit" | "test" | "scenario"
        ) {
            marks.declare(Declared::NotKnown);
        }
        let body = block.child_by_field_name("body");
        let title = title.unwrap_or_else(|| body.map_or(String::new(), |body| self.title_of(body)));
        let name = self.title_path(&title);
        self.add(call, name, None, body, marks);
    }

    // ----- PHP -----

    fn php_method(&mut self, node: Node<'tree>) {
        let name = node
            .child_by_field_name("name")
            .map_or("", |name| self.text(name));
        let mut marks = Marks::default();
        let mut named_by_mark = false;
        for list in items(node) {
            if list.kind() != "attribute_list" {
                continue;
            }
            for attribute in items(list).into_iter().flat_map(items) {
                let path = self.text(attribute).split('(').next().unwrap_or("").trim();
                match last_segment(path) {
                    "Test" => named_by_mark = true,
                    "DataProvider"
                    | "DataProviderExternal"
                    | "TestWith"
                    | "TestDox"
                    | "Group"
                    | "CoversClass"
                    | "CoversMethod"
                    | "CoversNothing"
                    | "Small"
                    | "Medium"
                    | "Large"
                    | "Override" => {}
                    _ => marks.declare(Declared::NotKnown),
                }
            }
        }
        // The walk visits the comment just before the method, but it is an
        // extra node. `prev_sibling` reads the parent from its first child,
        // thus the class body gives the comment only for a method of a test class.
        let comment = self.php_comment_before(node);
        for word in
            comment.split(|character: char| !character.is_alphanumeric() && character != '@')
        {
            match word {
                "@test" => named_by_mark = true,
                "@expectedException" => marks.declare(Declared::Check),
                "@doesNotPerformAssertions" => marks.declare(Declared::NotKnown),
                _ => {}
            }
        }
        if name.starts_with("test") || named_by_mark {
            self.add_symbol(node, node, marks);
        }
    }

    /// The documentation comment that ends just before `node`.
    fn php_comment_before(&self, node: Node<'_>) -> &'a str {
        let before = self.source[..node.start_byte()].trim_ascii_end();
        let Some(inner) = before.strip_suffix(b"*/") else {
            return "";
        };
        inner
            .windows(2)
            .rposition(|pair| pair == b"/*")
            .and_then(|start| std::str::from_utf8(&inner[start..]).ok())
            .unwrap_or("")
    }

    // ----- C and C++ -----

    fn c(&mut self, node: Node<'tree>) {
        let parent = self.ancestors.last().copied();
        if let Some(use_of_macro) = self.pending_macro.take() {
            // The body is the next statement of the same parent. A node in
            // the call itself keeps the call.
            if node.start_byte() < use_of_macro.end_byte() {
                self.pending_macro = Some(use_of_macro);
            } else if node.kind() == "compound_statement" {
                self.c_macro(use_of_macro, node, Some(node));
                return;
            }
        }
        match node.kind() {
            "preproc_if" => {
                let is_zero = node
                    .child_by_field_name("condition")
                    .is_some_and(|condition| self.text(condition).trim() == "0");
                if is_zero {
                    let mut marks = Marks::default();
                    marks.disable("#if 0", node);
                    // The branch of `#else` is not disabled.
                    let end = node
                        .child_by_field_name("alternative")
                        .map_or(node.end_byte(), |alternative| alternative.start_byte());
                    self.push_suite(end, None, marks);
                }
            }
            "expression_statement" => {
                let in_body = parent.is_some_and(|parent| parent.kind() == "compound_statement");
                let macro_name = node
                    .named_child(0)
                    .filter(|call| !in_body && call.kind() == "call_expression")
                    .and_then(|call| call.child_by_field_name("function"))
                    .map_or("", |name| self.text(name));
                if C_TEST_MACROS.contains(&macro_name) {
                    self.pending_macro = Some(node);
                }
            }
            "function_definition" => {
                let in_class =
                    parent.is_some_and(|parent| parent.kind() == "field_declaration_list");
                let declarator = node
                    .child_by_field_name("declarator")
                    .filter(|declarator| declarator.kind() == "function_declarator");
                let name_node =
                    declarator.and_then(|declarator| declarator.child_by_field_name("declarator"));
                let name = name_node.map_or("", |name| self.text(name));
                if C_TEST_MACROS.contains(&name)
                    && !in_class
                    && node.child_by_field_name("type").is_none()
                {
                    self.c_macro(node, node, node.child_by_field_name("body"));
                } else if self.language == Language::C && name.starts_with("test") {
                    self.c_function(node, declarator, name_node);
                }
            }
            _ => {}
        }
    }

    /// A function of a C test file whose name starts with `test`.
    fn c_function(
        &mut self,
        node: Node<'tree>,
        declarator: Option<Node<'tree>>,
        name: Option<Node<'tree>>,
    ) {
        let parameters = declarator
            .and_then(|declarator| declarator.child_by_field_name("parameters"))
            .map_or("", |parameters| self.text(parameters));
        let parameters: String = parameters.split_whitespace().collect();
        // Cmocka gives each test the parameter `void **state`.
        if !(matches!(parameters.as_str(), "()" | "(void)") || parameters.starts_with("(void**")) {
            return;
        }
        let Some(position) = name.and_then(|name| self.by_name.get(&name.start_byte()).copied())
        else {
            return;
        };
        let symbol = &self.symbols[position];
        if symbol.test_role != TestRole::Entry {
            return;
        }
        let mut marks = Marks::default();
        let returns = node
            .child_by_field_name("type")
            .map_or("", |returns| self.text(returns));
        if returns != "void" {
            marks.declare(Declared::NotKnown);
        }
        let name = key_name(symbol);
        let body = node.child_by_field_name("body");
        self.add(node, name, Some(position), body, marks);
    }

    /// The use of a test macro: `TEST(Suite, Name) { ... }` or
    /// `TEST_CASE("title", "[tag]") { ... }`. `head` has the arguments.
    fn c_macro(&mut self, head: Node<'tree>, last: Node<'tree>, body: Option<Node<'tree>>) {
        let (macro_name, list, name_start) = if head.kind() == "function_definition" {
            let declarator = head.child_by_field_name("declarator");
            let name = declarator.and_then(|node| node.child_by_field_name("declarator"));
            (
                name.map_or("", |name| self.text(name)),
                declarator.and_then(|node| node.child_by_field_name("parameters")),
                name.map(|name| name.start_byte()),
            )
        } else {
            let call = head.named_child(0);
            (
                call.and_then(|call| call.child_by_field_name("function"))
                    .map_or("", |name| self.text(name)),
                call.and_then(|call| call.child_by_field_name("arguments")),
                None,
            )
        };
        let Some(list) = list else {
            return;
        };
        let arguments = items(list);
        let mut marks = Marks::default();
        let compact: String = self.text(list).split_whitespace().collect();
        let title = match macro_name {
            "TEST_CASE" | "SCENARIO" => {
                let strings: Vec<Node<'_>> = arguments
                    .iter()
                    .copied()
                    .filter(|argument| argument.kind() == "string_literal")
                    .collect();
                let tags = strings.get(1).map_or("", |tags| self.text(*tags));
                if tags.contains("[.") {
                    marks.disable("[.]", list);
                }
                if tags.contains("[!") || compact.contains("doctest::") {
                    marks.declare(Declared::NotKnown);
                }
                if compact.contains("doctest::skip()") || compact.contains("doctest::skip(true)") {
                    marks.disable("doctest::skip", list);
                }
                let title = strings.first().copied().or_else(|| {
                    // `TEST_CASE("title" * doctest::skip())`.
                    let mut first = arguments.first().copied();
                    while let Some(node) = first.filter(|node| node.kind() == "binary_expression") {
                        first = node.child_by_field_name("left");
                    }
                    first
                });
                title.map_or(String::new(), |title| self.title_of(title))
            }
            _ => {
                let names: Vec<&str> = arguments
                    .iter()
                    .map(|argument| self.text(*argument).trim())
                    .filter(|name| {
                        !name.is_empty()
                            && name
                                .chars()
                                .all(|character| character.is_alphanumeric() || character == '_')
                    })
                    .collect();
                let expected = match macro_name {
                    "BOOST_AUTO_TEST_CASE" => 1,
                    _ => 2,
                };
                if arguments.len() != expected {
                    marks.declare(Declared::NotKnown);
                }
                names[..names.len().min(2)].join(".")
            }
        };
        if macro_name == "IGNORE_TEST" {
            marks.disable("IGNORE_TEST", list);
        }
        let is_google_test = matches!(
            macro_name,
            "TEST" | "TEST_F" | "TEST_P" | "TYPED_TEST" | "TYPED_TEST_P"
        );
        if is_google_test && title.split('.').any(|part| part.starts_with("DISABLED_")) {
            marks.disable("DISABLED_", list);
        }
        if compact.contains("boost::unit_test::disabled()") || compact.contains("*disabled()") {
            marks.disable("boost::unit_test::disabled", list);
        }
        if compact.contains(".disabled=true") || compact.contains(".disabled=1") {
            marks.disable(".disabled = true", list);
        }
        // The other macros take a fixture, which can check something at its end.
        if !matches!(
            macro_name,
            "TEST" | "IGNORE_TEST" | "TEST_CASE" | "SCENARIO" | "BOOST_AUTO_TEST_CASE" | "Test"
        ) {
            marks.declare(Declared::NotKnown);
        }
        let symbol = name_start.and_then(|start| self.by_name.get(&start).copied());
        let before = self.found.len();
        self.add(head, title, symbol, body, marks);
        if let Some(case) = self.found.get_mut(before) {
            case.range = Span::between(&head, &last);
            self.last_end = last.end_byte();
        }
    }
}

/// The key of a symbol without its file.
fn key_name(symbol: &Symbol) -> String {
    let key = symbol.key.as_str();
    key.split_once('#')
        .map_or(key, |(_, name)| name)
        .to_string()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::index::extract::{extract_file, FileSymbols};
    use crate::parser::Parser;

    fn facts(language: Language, file: &str, source: &str) -> FileSymbols {
        let parsed = Parser::new()
            .parse(source.as_bytes(), language, Path::new(file))
            .unwrap();
        extract_file(&parsed, file)
    }

    /// The name and the disabling form of each test. An active test has an empty form.
    fn tests_of(language: Language, file: &str, source: &str) -> Vec<(String, String)> {
        facts(language, file, source)
            .test_cases
            .into_iter()
            .map(|case| {
                let form = case
                    .disabled
                    .map_or(String::new(), |disabled| disabled.form);
                (case.name, form)
            })
            .collect()
    }

    fn assert_tests(language: Language, file: &str, source: &str, expected: &[(&str, &str)]) {
        let found = tests_of(language, file, source);
        let found: Vec<(&str, &str)> = found
            .iter()
            .map(|(name, form)| (name.as_str(), form.as_str()))
            .collect();
        assert_eq!(found, expected, "{language:?}");
    }

    fn declared(language: Language, file: &str, source: &str) -> Vec<(String, Declared)> {
        facts(language, file, source)
            .test_cases
            .into_iter()
            .map(|case| (case.name, case.declared))
            .collect()
    }

    #[test]
    fn test_rust_tests() {
        assert_tests(
            Language::Rust,
            "src/lib.rs",
            r#"
pub fn run() {}
#[cfg(test)]
mod tests {
    #[test]
    fn active() { super::run(); }
    /// Text.
    #[test]
    #[ignore = "slow"]
    fn ignored() {}
    #[tokio::test]
    #[ignore]
    async fn ignored_too() {}
    #[test]
    #[cfg_attr(miri, ignore)]
    fn conditional() {}
    #[bench]
    fn bench(b: &mut Bencher) {}
    fn helper() {
        #[test]
        fn nested() {}
    }
    mod inner {
        #[test]
        fn deep() {}
    }
}
"#,
            &[
                ("tests.active", ""),
                ("tests.ignored", "#[ignore]"),
                ("tests.ignored_too", "#[ignore]"),
                ("tests.conditional", ""),
                ("tests.inner.deep", ""),
            ],
        );
    }

    #[test]
    fn test_python_tests() {
        assert_tests(
            Language::Python,
            "tests/test_app.py",
            r#"
import pytest, unittest

def test_active():
    pytest.importorskip("numpy")

@pytest.mark.skip(reason="later")
def test_marked(): pass

@pytest.mark.skipif(sys.platform == "win32", reason="x")
def test_conditional(): pass

@pytest.mark.skipif(True, reason="x")
def test_constant(): pass

def test_first_statement():
    """Text."""
    pytest.skip("later")

def test_later_statement():
    if missing():
        pytest.skip("no fixture")

def helper():
    def test_nested(): pass

@pytest.fixture
def test_data(): return 1

class TestThings:
    def setup_method(self): pass
    def test_method(self): pass

@unittest.skip("all")
class SkippedCase(unittest.TestCase):
    def setUp(self): pass
    def test_in_class(self): pass

class Case(unittest.TestCase):
    def test_skips(self):
        self.skipTest("later")
    def test_raises(self):
        raise unittest.SkipTest("later")
"#,
            &[
                ("test_active", ""),
                ("test_marked", "@pytest.mark.skip"),
                ("test_conditional", ""),
                ("test_constant", "@pytest.mark.skipif"),
                ("test_first_statement", "pytest.skip"),
                ("test_later_statement", ""),
                ("TestThings.test_method", ""),
                ("SkippedCase.test_in_class", "@unittest.skip"),
                ("Case.test_skips", "self.skipTest"),
                ("Case.test_raises", "raise unittest.SkipTest"),
            ],
        );
    }

    #[test]
    fn test_python_module_mark_disables_each_test() {
        for (line, form) in [
            (
                "pytestmark = pytest.mark.skip(reason=\"x\")",
                "@pytest.mark.skip",
            ),
            (
                "pytestmark = [pytest.mark.slow, pytest.mark.skip]",
                "@pytest.mark.skip",
            ),
            ("pytest.skip(\"x\", allow_module_level=True)", "pytest.skip"),
            ("raise unittest.SkipTest(\"x\")", "raise unittest.SkipTest"),
            ("pytestmark = pytest.mark.slow", ""),
        ] {
            let source = format!("{line}\ndef test_a(): pass\n");
            assert_tests(Language::Python, "test_a.py", &source, &[("test_a", form)]);
        }
    }

    #[test]
    fn test_ecmascript_tests_have_their_titles() {
        let source = r#"
describe("cart", () => {
  beforeEach(() => { reset(); });
  it("adds", () => { add(1, 2); });
  it.skip("skips", () => {});
  xit("old", function () {});
  it.each([[1, 2]])("adds %s", (a, b) => { add(a, b); });
  it("has options", { skip: true }, () => {});
  it("has a condition", { skip: isWindows }, () => {});
  it("skips itself", function () { this.skip(); });
  it("skips later", function () { if (missing) this.skip(); });
  it.todo("later");
  describe("inner", () => { test(`with ${name}`, async () => {}); });
});
describe.skip("off", () => { it("is off", () => {}); });
xdescribe("off too", () => { it("is off", () => {}); });
test.step("part", () => {});
test.describe("page", () => { test.fixme("opens", async ({ page }) => {}); });
test("arrow", () => t.skip());
"#;
        let expected = [
            ("cart > adds", ""),
            ("cart > skips", "it.skip"),
            ("cart > old", "xit"),
            ("cart > adds %s", ""),
            ("cart > has options", "skip: true"),
            ("cart > has a condition", ""),
            ("cart > skips itself", "this.skip"),
            ("cart > skips later", ""),
            ("cart > inner > with ${name}", ""),
            ("off > is off", "describe.skip"),
            ("off too > is off", "xdescribe"),
            ("page > opens", "test.fixme"),
            ("arrow", "t.skip"),
        ];
        for (language, file) in [
            (Language::JavaScript, "a.test.js"),
            (Language::Jsx, "a.test.jsx"),
            (Language::TypeScript, "a.test.ts"),
            (Language::Tsx, "a.test.tsx"),
        ] {
            assert_tests(language, file, source, &expected);
        }
    }

    #[test]
    fn test_go_tests() {
        assert_tests(
            Language::Go,
            "a_test.go",
            r#"package a
func TestActive(t *testing.T) { t.Parallel(); add(1, 2) }
func TestSkipped(t *testing.T) {
	t.Parallel()
	t.Skip("later")
}
func TestConditional(t *testing.T) { if testing.Short() { t.Skip("short") } }
func TestSubtest(t *testing.T) { t.Run("a", func(t *testing.T) { t.Skip() }) }
func TestMain(m *testing.M) {}
func BenchmarkAdd(b *testing.B) {}
func FuzzAdd(f *testing.F) {}
func ExampleAdd() {}
"#,
            &[
                ("TestActive", ""),
                ("TestSkipped", "t.Skip"),
                ("TestConditional", ""),
                ("TestSubtest", ""),
            ],
        );
    }

    #[test]
    fn test_java_tests() {
        assert_tests(
            Language::Java,
            "src/test/java/ATest.java",
            r#"
class ATest {
  @BeforeEach void before() {}
  @Test void active() { add(1, 2); }
  @Disabled("later") @Test void disabled() {}
  @Ignore @Test public void ignored() {}
  @Test(enabled = false) public void off() {}
  @Test @DisabledOnOs(OS.WINDOWS) void conditional() {}
  @Test void aborts() { Assumptions.abort("later"); }
  @Test void assumes() { assumeTrue(false); }
  @Test void assumesCondition() { assumeTrue(ready()); }
  void testHelper() {}
  @Disabled class Inner { @Test void inner() {} }
}
class OldTest extends TestCase { public void testOld() {} }
"#,
            &[
                ("ATest.active", ""),
                ("ATest.disabled", "@Disabled"),
                ("ATest.ignored", "@Ignore"),
                ("ATest.off", "@Test(enabled = false)"),
                ("ATest.conditional", ""),
                ("ATest.aborts", "Assumptions.abort"),
                ("ATest.assumes", "assumeTrue"),
                ("ATest.assumesCondition", ""),
                ("ATest.Inner.inner", "@Disabled"),
                ("OldTest.testOld", ""),
            ],
        );
    }

    #[test]
    fn test_csharp_tests() {
        assert_tests(
            Language::CSharp,
            "ATests.cs",
            r#"
class ATests {
  [SetUp] public void Before() {}
  [Test] public void Active() { Add(1, 2); }
  [Fact(Skip = "later")] public void Skipped() {}
  [Fact(DisplayName = "x")] public void Named() {}
  [Test, Ignore("later")] public void Ignored() {}
  [Test] [Explicit] public void OnRequest() {}
  [TestMethod] public void Stops() { Assert.Inconclusive("later"); }
}
[Ignore("all")] class Off { [Test] public void Inner() {} }
"#,
            &[
                ("ATests.Active", ""),
                ("ATests.Skipped", "[Fact(Skip)]"),
                ("ATests.Named", ""),
                ("ATests.Ignored", "[Ignore]"),
                ("ATests.OnRequest", "[Explicit]"),
                ("ATests.Stops", "Assert.Inconclusive"),
                ("Off.Inner", "[Ignore]"),
            ],
        );
    }

    #[test]
    fn test_ruby_tests() {
        assert_tests(
            Language::Ruby,
            "spec/cart_spec.rb",
            r#"
class CartTest < Minitest::Test
  def setup; end
  def test_active
    add(1, 2)
  end
  def test_skipped
    skip "later"
  end
  def test_conditional
    skip "x" if windows?
  end
end
class RailsTest < ActiveSupport::TestCase
  test "adds a line" do
    add(1, 2)
  end
end
RSpec.describe Cart do
  before { reset }
  it "adds" do
    add(1, 2)
  end
  xit "old" do
    add(1, 2)
  end
  it "has metadata", skip: "later" do
    add(1, 2)
  end
  it "has a tag", :skip do
    add(1, 2)
  end
  it "has a condition", skip: windows? do
    add(1, 2)
  end
  context "inner" do
    it { is_expected.to be_empty }
  end
  xcontext "off" do
    it("is off") { add(1, 2) }
  end
  it "is pending"
end
"#,
            &[
                ("CartTest.test_active", ""),
                ("CartTest.test_skipped", "skip"),
                ("CartTest.test_conditional", ""),
                ("RailsTest > adds a line", ""),
                ("Cart > adds", ""),
                ("Cart > old", "xit"),
                ("Cart > has metadata", "skip: true"),
                ("Cart > has a tag", ":skip"),
                ("Cart > has a condition", ""),
                ("Cart > inner > is_expected.to be_empty", ""),
                ("Cart > off > is off", "xcontext"),
            ],
        );
    }

    #[test]
    fn test_php_tests() {
        assert_tests(
            Language::Php,
            "tests/ATest.php",
            r#"<?php
use PHPUnit\Framework\TestCase;
class ATest extends TestCase {
  protected function setUp(): void {}
  public function testActive(): void { add(1, 2); }
  public function testSkipped(): void { $this->markTestSkipped('later'); }
  public function testIncomplete(): void { self::markTestIncomplete(); }
  public function testConditional(): void { if (!ready()) { $this->markTestSkipped('x'); } }
  #[Test] public function marked(): void {}
  /** @test */
  public function documented(): void {}
  #[DataProvider('rows')] public function testRows(): void {}
  public static function rows(): array { return []; }
}
"#,
            &[
                ("ATest.testActive", ""),
                ("ATest.testSkipped", "$this->markTestSkipped"),
                ("ATest.testIncomplete", "self::markTestIncomplete"),
                ("ATest.testConditional", ""),
                ("ATest.marked", ""),
                ("ATest.documented", ""),
                ("ATest.testRows", ""),
            ],
        );
    }

    #[test]
    fn test_cpp_tests() {
        assert_tests(
            Language::Cpp,
            "tests/a_test.cpp",
            r#"
TEST(Math, Adds) { add(1, 2); }
TEST(Math, DISABLED_Old) { add(1, 2); }
TEST(DISABLED_Suite, Name) { add(1, 2); }
TEST(Math, Skips) { GTEST_SKIP() << "later"; }
TEST_CASE("adds", "[math]") { add(1, 2); }
namespace {
TEST_CASE("hidden", "[.][math]") { add(1, 2); }
}
TEST_CASE("off" * doctest::skip()) { add(1, 2); }
BOOST_AUTO_TEST_CASE(boost_off, * boost::unit_test::disabled()) { add(1, 2); }
BOOST_AUTO_TEST_CASE(boost_on) { add(1, 2); }
#if 0
TEST(Math, Removed) { add(1, 2); }
#else
TEST(Math, Present) { add(1, 2); }
#endif
"#,
            &[
                ("Math.Adds", ""),
                ("Math.DISABLED_Old", "DISABLED_"),
                ("DISABLED_Suite.Name", "DISABLED_"),
                ("Math.Skips", "GTEST_SKIP"),
                ("adds", ""),
                ("hidden", "[.]"),
                ("off", "doctest::skip"),
                ("boost_off", "boost::unit_test::disabled"),
                ("boost_on", ""),
                ("Math.Removed", "#if 0"),
                ("Math.Present", ""),
            ],
        );
    }

    #[test]
    fn test_c_tests() {
        assert_tests(
            Language::C,
            "tests/test_a.c",
            r#"
void setUp(void) {}
void test_active(void) { add(1, 2); }
void test_ignored(void) { TEST_IGNORE(); }
void test_ignored_with_text(void) { TEST_IGNORE_MESSAGE("later"); }
static void test_cmocka(void **state) { skip(); }
int test_helper(int value) { return value; }
Test(math, adds) { add(1, 2); }
Test(math, off, .disabled = true) { add(1, 2); }
IGNORE_TEST(math, ignored) { add(1, 2); }
"#,
            &[
                ("test_active", ""),
                ("test_ignored", "TEST_IGNORE"),
                ("test_ignored_with_text", "TEST_IGNORE_MESSAGE"),
                ("test_cmocka", "skip"),
                ("math.adds", ""),
                ("math.off", ".disabled = true"),
                ("math.ignored", "IGNORE_TEST"),
            ],
        );
    }

    #[test]
    fn test_bash_tests() {
        assert_tests(
            Language::Bash,
            "tests/test_a.sh",
            "setUp() { :; }\ntestActive() { add 1 2; }\ntestSkipped() {\n  startSkipping\n  add 1 2\n}\ntestConditional() { [ -n \"$CI\" ] && startSkipping; }\n",
            &[
                ("testActive", ""),
                ("testSkipped", "startSkipping"),
                ("testConditional", ""),
            ],
        );
    }

    #[test]
    fn test_definition_outside_test_code_is_not_a_test() {
        assert_tests(
            Language::JavaScript,
            "src/iterator.js",
            "function* walk(it) { it.next(\"a\", () => {}); }\n",
            &[],
        );
        assert_tests(
            Language::Python,
            "src/app.py",
            "def test_connection(): pass\n",
            &[],
        );
        assert_tests(
            Language::Go,
            "a.go",
            "package a\nfunc TestX(t *testing.T) {}\n",
            &[],
        );
    }

    #[test]
    fn test_line_of_the_form_and_range_of_the_test() {
        let source = "describe('a', () => {\n  it('b', () => {\n    this.skip();\n  });\n});\n";
        let case = facts(Language::JavaScript, "a.test.js", source)
            .test_cases
            .remove(0);
        assert_eq!((case.range.start_line, case.range.end_line), (2, 4));
        assert_eq!(case.disabled.map(|disabled| disabled.line), Some(3));
        assert_eq!(case.symbol, None);
        let body = case.body.unwrap();
        assert!(source[body].starts_with("{\n    this.skip"));
    }

    #[test]
    fn test_declaration_that_has_a_check_or_an_unknown_part() {
        use Declared::{Check, NotKnown, Nothing};
        let cases: [(Language, &str, &str, &[Declared]); 8] = [
            (
                Language::Rust,
                "tests/a.rs",
                "#[test]\nfn a() {}\n#[test]\n#[should_panic]\nfn b() {}\n#[sqlx::test]\nfn c() {}\n#[quickcheck]\nfn d(x: u8) {}\n#[test_case(1 => 2)]\nfn e(x: u8) {}\n#[test_case(1)]\nfn f(x: u8) {}\n#[rstest]\nfn g(database: Db) {}\n",
                &[Nothing, Check, NotKnown, Check, Check, Nothing, NotKnown],
            ),
            (
                Language::Python,
                "test_a.py",
                "def test_a(): pass\ndef test_b(tmp_path): pass\ndef test_c(database): pass\n@pytest.mark.parametrize('x, y', [(1, 2)])\ndef test_d(x, y): pass\n@given(st.integers())\ndef test_e(): pass\nclass TestF(Base):\n    def test_f(self): pass\n",
                &[Nothing, Nothing, NotKnown, Nothing, NotKnown, NotKnown],
            ),
            (
                Language::TypeScript,
                "a.test.ts",
                "test('a', () => {});\ntest('b', (done) => {});\ntest.each([1])('c', (x) => {});\ntest.failing('d', () => {});\n",
                &[Nothing, NotKnown, Nothing, Check],
            ),
            (
                Language::Java,
                "ATest.java",
                "class A { @Test void a() {} @Test(expected = X.class) void b() {} @Test @Timeout(1) void c() {} }\n@SpringBootTest class B { @Test void d() {} }\nclass C extends Base { @Test void e() {} }\nclass D { @Rule public Mock m = x(); @Test void f() {} }\n",
                &[Nothing, Check, NotKnown, NotKnown, NotKnown, NotKnown],
            ),
            (
                Language::CSharp,
                "ATests.cs",
                "class A { [Test] public void A1() {} [Test, ExpectedException] public void B() {} [TestCase(1, ExpectedResult = 2)] public int C(int x) => x; [Theory, AutoData] public void D() {} }\nclass E : IDisposable { [Fact] public void E1() {} }\n",
                &[Nothing, Check, Check, NotKnown, NotKnown],
            ),
            (
                Language::Php,
                "tests/ATest.php",
                "<?php\nuse PHPUnit\\Framework\\TestCase;\nclass A extends TestCase { public function testA() {} /** @expectedException X */ public function testB() {} #[Depends('x')] public function testC() {} }\nclass B extends BaseTestCase { public function testD() {} }\n",
                &[Nothing, Check, NotKnown, NotKnown],
            ),
            (
                Language::Ruby,
                "test/a_test.rb",
                "class A < Minitest::Test\n  def test_a; end\nend\nclass B < BaseTestCase\n  def test_b; end\nend\n",
                &[Nothing, NotKnown],
            ),
            (
                Language::Cpp,
                "tests/a.cpp",
                "TEST(A, B) {}\nTEST_F(A, C) {}\nTEST_CASE(\"d\", \"[!mayfail]\") {}\n",
                &[Nothing, NotKnown, NotKnown],
            ),
        ];
        for (language, file, source, expected) in cases {
            let found = declared(language, file, source);
            let kinds: Vec<Declared> = found.iter().map(|(_, declared)| *declared).collect();
            assert_eq!(kinds, expected, "{language:?}: {found:?}");
        }
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_the_tests_of_a_file_are_read_in_linear_time() {
        crate::index::timing::assert_scales_linearly("test cases", 4_000, |count| {
            let mut source = String::new();
            for _ in 0..count / 8 {
                source.push_str("describe('a', () => {\n");
            }
            for number in 0..count {
                source.push_str(&format!("it('b{number}', () => {{ run(); }});\n"));
            }
            source.push_str(&"});\n".repeat(count / 8));
            let parsed = Parser::new()
                .parse(
                    source.as_bytes(),
                    Language::JavaScript,
                    Path::new("a.test.js"),
                )
                .unwrap();
            let started = crate::index::timing::Stopwatch::start();
            let found = test_cases(
                parsed.root_node(),
                &parsed.source,
                Language::JavaScript,
                &[],
                &[],
                &[],
                true,
            );
            assert_eq!(found.len(), count);
            started.elapsed()
        });
    }
}
