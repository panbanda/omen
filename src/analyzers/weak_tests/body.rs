//! What the source of one body says: can the body fail, what does it call,
//! and which part does omen not know.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use tree_sitter::Node;

use super::syntax::{
    is_ecma, is_harmless, is_library_check, is_output, is_probe, names_a_check, step, Implicit,
    Step,
};
use super::Reason;
use crate::core::Language;
use crate::index::test_cases::{callee_of, items, text};

/// A definition of the repository that a call can run: the position of its
/// file and its position in the symbols of the file.
pub(super) type Target = (usize, usize);

/// A call of a body to definitions of the repository.
#[derive(Debug, Clone)]
pub(super) struct Edge {
    pub target: Target,
    /// The name says that the function checks something. When its body shows
    /// no check, the check is in a part that omen does not see.
    pub names_a_check: bool,
}

/// What one body says.
#[derive(Debug, Clone, Default)]
pub(super) struct Body {
    /// A part of the body fails on a wrong result.
    pub fails: bool,
    /// The first part, in source order, that omen does not know.
    pub not_known: Option<Reason>,
    /// The first assertion that holds for each result: its line and its text.
    pub tautology: Option<(u32, String)>,
    /// The first return without a message that depends on a file, a program,
    /// or a variable of the environment: its line and its text.
    pub silent_return: Option<(u32, String)>,
    pub edges: Vec<Edge>,
    /// The body has no statement.
    pub empty: bool,
}

impl Body {
    fn unknown(&mut self, reason: Reason) {
        self.not_known.get_or_insert(reason);
    }
}

/// The facts of one file that each body of the file uses.
pub(super) struct Facts<'a> {
    pub language: Language,
    pub source: &'a [u8],
    /// The names of assertion functions from the configuration.
    pub assertions: &'a HashSet<String>,
    pub implicit: &'a Implicit,
    /// The names of the methods of the repository in this language. A member
    /// with one of these names can be a property that runs code.
    pub methods: &'a HashSet<&'a str>,
    /// The definitions that each call can run, by the bytes of the call. An
    /// empty list is a call that omen does not resolve.
    pub calls: HashMap<(usize, usize), Vec<Target>>,
    /// The bodies of the definitions of the file. A definition in a body is
    /// not a part of that body: its calls are.
    pub definitions: HashSet<(usize, usize)>,
    /// The number of each word of the file. The first question fills it.
    pub words: OnceCell<HashMap<Vec<u8>, usize>>,
}

/// The kind of the body that `Facts::body` reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Test,
    Function,
}

/// The local names of a test that have one literal value.
type Constants = HashMap<String, String>;

struct Walk<'a, 'tree> {
    facts: &'a Facts<'a>,
    role: Role,
    constants: Constants,
    /// The local names of a Ruby body. The other names are calls.
    locals: HashSet<&'a str>,
    stack: Vec<Node<'tree>>,
    found: Body,
}

/// The object of an access to a member.
fn part_of_member(node: Node<'_>) -> Option<Node<'_>> {
    node.child_by_field_name("object")
        .or_else(|| node.child_by_field_name("expression"))
}

fn line_of(node: Node<'_>) -> u32 {
    node.start_position().row as u32 + 1
}

/// The source of a node in one line, for a short output.
fn snippet(node: Node<'_>, source: &[u8]) -> String {
    let words: Vec<&str> = text(node, source).split_whitespace().collect();
    let line = words.join(" ");
    let mut short: String = line.chars().take(120).collect();
    if short.len() < line.len() {
        short.push_str("...");
    }
    short
}

fn is_literal(kind: &str) -> bool {
    matches!(
        kind,
        "integer_literal"
            | "float_literal"
            | "string_literal"
            | "raw_string_literal"
            | "char_literal"
            | "character_literal"
            | "boolean_literal"
            | "negative_literal"
            | "int_literal"
            | "rune_literal"
            | "interpreted_string_literal"
            | "decimal_integer_literal"
            | "hex_integer_literal"
            | "decimal_floating_point_literal"
            | "real_literal"
            | "verbatim_string_literal"
            | "number_literal"
            | "null_literal"
            | "number"
            | "integer"
            | "float"
            | "string"
            | "encapsed_string"
            | "true"
            | "false"
            | "none"
            | "nil"
            | "null"
            | "undefined"
            | "boolean"
            | "simple_symbol"
    )
}

/// The text of a literal without a part that the program computes.
fn literal(node: Node<'_>, source: &[u8]) -> Option<String> {
    let mut node = node;
    while matches!(node.kind(), "parenthesized_expression" | "argument") && items(node).len() == 1 {
        node = node.named_child(0)?;
    }
    // The text of a string has no other part than its content.
    let is_text = |part: &Node<'_>| {
        [
            "content",
            "fragment",
            "escape",
            "string_start",
            "string_end",
            "character",
        ]
        .iter()
        .any(|kind| part.kind().contains(kind))
    };
    let is_plain =
        (is_literal(node.kind()) || node.kind() == "word") && items(node).iter().all(is_text);
    is_plain.then(|| text(node, source).to_string())
}

/// Tells if a literal counts as true. `None` when omen does not decide.
fn truth(value: &str) -> Option<bool> {
    match value {
        "true" | "True" | "TRUE" => Some(true),
        "false" | "False" | "FALSE" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

/// The name of an assertion in lower case, without the separators.
fn plain(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase()
}

fn asserts_true(name: &str) -> bool {
    matches!(
        name,
        "assert"
            | "asserttrue"
            | "istrue"
            | "true"
            | "ok"
            | "truthy"
            | "expecttrue"
            | "check"
            | "require"
            | "expect"
            | "testassert"
            | "testasserttrue"
            | "debugassert"
            | "cuassert"
            | "cuasserttrue"
            | "ckassert"
            | "crassert"
            | "boosttest"
            | "boostcheck"
            | "boostrequire"
    )
}

fn asserts_false(name: &str) -> bool {
    matches!(
        name,
        "assertfalse"
            | "isfalse"
            | "false"
            | "falsy"
            | "refute"
            | "expectfalse"
            | "notok"
            | "checkfalse"
            | "requirefalse"
            | "testassertfalse"
            | "cuassertfalse"
    )
}

fn asserts_equal(name: &str) -> bool {
    matches!(
        name,
        "assertequals"
            | "assertequal"
            | "asserteq"
            | "debugasserteq"
            | "equal"
            | "equals"
            | "strictequal"
            | "deepequal"
            | "deepstrictequal"
            | "areequal"
            | "assertsame"
            | "assertis"
            | "same"
            | "is"
            | "expecteq"
            | "expectstreq"
            | "assertstreq"
            | "testassertequal"
            | "testassertequalint"
            | "testassertequalstring"
            | "assertintequal"
            | "assertstringequal"
            | "ckassertinteq"
            | "ckassertstreq"
            | "crasserteq"
    )
}

/// The matchers of a chain, such as `toBe` in `expect(1).toBe(1)`.
fn matches_equal(name: &str) -> bool {
    matches!(
        name,
        "tobe"
            | "toequal"
            | "tostrictequal"
            | "equal"
            | "equals"
            | "eq"
            | "eql"
            | "be"
            | "isequalto"
            | "mustequal"
            | "deepequal"
    )
}

impl<'a> Facts<'a> {
    /// Reads the body `node` of the definition or of the block `parent`.
    pub fn body(&self, node: Node<'_>, parent: Option<Node<'_>>, role: Role) -> Body {
        let constants = if role == Role::Test {
            self.constants(node)
        } else {
            Constants::new()
        };
        let mut walk = Walk {
            facts: self,
            role,
            constants,
            locals: self.ruby_locals(node, parent),
            stack: Vec::new(),
            found: Body::default(),
        };
        if node.has_error() {
            walk.found.unknown(Reason::Syntax);
        }
        walk.found.empty = is_empty(node);
        walk.push(node);
        while let Some(next) = walk.stack.pop() {
            walk.visit(next);
            if walk.found.fails {
                break;
            }
        }
        if role == Role::Test {
            walk.found.silent_return = self.silent_return(node);
        }
        walk.found
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        text(node, self.source)
    }

    /// The names that a Ruby body assigns, and the parameters of the method
    /// and of the blocks in it.
    fn ruby_locals(&self, body: Node<'_>, parent: Option<Node<'_>>) -> HashSet<&'a str> {
        let mut names = HashSet::new();
        if self.language != Language::Ruby {
            return names;
        }
        let parameters = parent.and_then(|parent| parent.child_by_field_name("parameters"));
        let mut stack = vec![(body, false)];
        stack.extend(parameters.map(|parameters| (parameters, true)));
        while let Some((node, binds)) = stack.pop() {
            if node.kind() == "identifier" && binds {
                names.insert(text(node, self.source));
            }
            let target = match node.kind() {
                "assignment" | "operator_assignment" => node.child_by_field_name("left"),
                "exception_variable" => node.named_child(0),
                _ => None,
            };
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                // The default value of a parameter is not a name that it binds.
                let is_value = node.child_by_field_name("value") == Some(child);
                let child_binds = matches!(child.kind(), "block_parameters" | "lambda_parameters")
                    || Some(child) == target
                    || (binds && !is_value && node.kind() != "call");
                stack.push((child, child_binds));
            }
        }
        names
    }

    /// The local names that the body gives one literal value and that it then
    /// uses in assertions only.
    fn constants(&self, body: Node<'_>) -> Constants {
        let mut values: HashMap<&str, Vec<String>> = HashMap::new();
        let mut other_uses: HashSet<&str> = HashSet::new();
        let mut stack = vec![(body, false)];
        while let Some((node, in_check)) = stack.pop() {
            let kind = node.kind();
            let mut in_check = in_check;
            let target = match kind {
                "let_declaration" => node.child_by_field_name("pattern"),
                "variable_declarator" => node.child_by_field_name("name"),
                "assignment" | "short_var_declaration" | "assignment_expression" => {
                    node.child_by_field_name("left")
                }
                "init_declarator" => node.child_by_field_name("declarator"),
                _ => None,
            };
            let single = target.and_then(|target| match target.kind() {
                "identifier" | "variable_name" => Some(target),
                "expression_list" if target.named_child_count() == 1 => target.named_child(0),
                _ => None,
            });
            let value = node
                .child_by_field_name("value")
                .or(node.child_by_field_name("right"));
            let value = value.and_then(|value| match value.kind() {
                "expression_list" if value.named_child_count() == 1 => value.named_child(0),
                "expression_list" => None,
                _ => Some(value),
            });
            let bound = single
                .zip(value)
                .and_then(|(name, value)| Some((name, literal(value, self.source)?)));
            if let Some((name, value)) = bound {
                values
                    .entry(text(name, self.source))
                    .or_default()
                    .push(value);
                continue;
            }
            if matches!(kind, "identifier" | "variable_name") && !in_check {
                other_uses.insert(text(node, self.source));
            }
            if !in_check {
                in_check = matches!(kind, "assert_statement")
                    || callee_of(node, self.source).is_some_and(|callee| {
                        names_a_check(callee.name)
                            || callee.receiver.is_some_and(|receiver| {
                                let root = text(receiver, self.source);
                                matches!(root, "assert" | "Assert" | "require" | "t")
                            })
                    });
            }
            let mut cursor = node.walk();
            stack.extend(
                node.named_children(&mut cursor)
                    .map(|child| (child, in_check)),
            );
        }
        values
            .into_iter()
            .filter(|(name, _)| !other_uses.contains(name))
            .filter_map(|(name, mut values)| {
                (values.len() == 1).then(|| (name.to_string(), values.remove(0)))
            })
            .collect()
    }
}

/// A body without a statement. A docstring, `pass`, and a comment are not
/// statements that run.
fn is_empty(node: Node<'_>) -> bool {
    let container = matches!(
        node.kind(),
        "block"
            | "statement_block"
            | "compound_statement"
            | "body_statement"
            | "do_block"
            | "block_body"
            | "statement_list"
            | "class_body"
            | "declaration_list"
    );
    container
        && items(node).iter().all(|child| match child.kind() {
            "pass_statement" | "empty_statement" | "attribute_item" => true,
            "expression_statement" => child
                .named_child(0)
                .is_some_and(|inner| matches!(inner.kind(), "string" | "ellipsis")),
            "statement_list" | "block_body" => is_empty(*child),
            _ => false,
        })
}

impl<'a, 'tree> Walk<'a, 'tree> {
    fn push(&mut self, node: Node<'tree>) {
        self.stack.push(node);
    }

    fn push_field(&mut self, node: Node<'tree>, field: &str) {
        if let Some(child) = node.child_by_field_name(field) {
            self.push(child);
        }
    }

    /// Adds the children in the reverse order, thus the walk is in source order.
    fn push_children(&mut self, node: Node<'tree>) {
        let start = self.stack.len();
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.is_extra() {
                // A `@ts-expect-error` comment is a check of the compiler.
                if self.role == Role::Test && self.facts.text(child).contains("@ts-") {
                    self.found.unknown(Reason::Syntax);
                }
                continue;
            }
            self.stack.push(child);
        }
        self.stack[start..].reverse();
    }

    fn unknown(&mut self, node: Node<'tree>) {
        tracing::trace!(
            kind = node.kind(),
            language = ?self.facts.language,
            line = line_of(node),
            "weak-tests does not know the node"
        );
        self.found.unknown(Reason::Syntax);
        // A check in the part that omen does not know is a check.
        self.push_children(node);
    }

    fn operator(&self, node: Node<'tree>) -> &'a str {
        node.child_by_field_name("operator")
            .map_or("", |operator| self.facts.text(operator))
    }

    fn visit(&mut self, node: Node<'tree>) {
        if node.is_error() || node.is_missing() {
            self.found.unknown(Reason::Syntax);
            return;
        }
        let bytes = (node.start_byte(), node.end_byte());
        if self.facts.definitions.contains(&bytes) && !self.stack.is_empty() {
            return;
        }
        match step(self.facts.language, node.kind()) {
            Step::Through => self.push_children(node),
            Step::Skip => {}
            Step::Fails => self.found.fails = true,
            Step::Call => self.call(node),
            Step::Special => self.special(node),
            Step::Unknown => self.unknown(node),
        }
    }

    fn special(&mut self, node: Node<'tree>) {
        let language = self.facts.language;
        match node.kind() {
            "identifier" => self.identifier(node),
            "macro_invocation" => self.rust_macro(node),
            "assert_statement" => self.assert_statement(node),
            "binary_expression"
            | "binary_operator"
            | "comparison_operator"
            | "binary"
            | "augmented_assignment"
            | "compound_assignment_expr"
            | "operator_assignment"
            | "augmented_assignment_expression" => self.binary(node),
            "unary_expression"
            | "unary_operator"
            | "unary"
            | "prefix_unary_expression"
            | "postfix_unary_expression"
            | "unary_op_expression"
            | "update_expression"
            | "pointer_expression" => self.unary(node),
            "string" | "template_string" | "interpolated_string_expression" | "encapsed_string" => {
                self.interpolated(node);
            }
            "echo_statement" => {
                self.formatted(items(node));
            }
            "member_expression" | "member_access_expression" | "field_access" | "attribute" => {
                self.member(node);
            }
            // The access to a field of a Rust value cannot fail.
            "field_expression" => self.push_field(node, "value"),
            "field_initializer" | "keyword_argument" => self.push_field(node, "value"),
            "closure_expression"
            | "lambda"
            | "lambda_expression"
            | "func_literal"
            | "arrow_function"
            | "function_expression"
            | "anonymous_function"
            | "do_block"
            | "catch_clause" => self.push_field(node, "body"),
            "rescue" => self.push_field(node, "body"),
            "let_declaration" => self.rust_let(node),
            "match_arm" => {
                self.push_field(node, "value");
                if let Some(guard) = node
                    .child_by_field_name("pattern")
                    .and_then(|pattern| pattern.child_by_field_name("condition"))
                {
                    self.push(guard);
                }
            }
            "for_expression" => {
                let value = node.child_by_field_name("value");
                if !value.is_some_and(|value| {
                    matches!(value.kind(), "range_expression" | "array_expression")
                }) {
                    self.found.unknown(Reason::Syntax);
                }
                self.push_field(node, "body");
                self.push_field(node, "value");
            }
            "for_statement" => {
                self.push_field(node, "alternative");
                self.push_field(node, "body");
                self.push_field(node, "right");
                self.push_field(node, "left");
            }
            "struct_expression" => {
                if self.facts.implicit.destructors {
                    self.found.unknown(Reason::Syntax);
                }
                self.push_field(node, "body");
            }
            "assignment" | "assignment_expression" => {
                self.push_field(node, "right");
                self.assigned(node.child_by_field_name("left"));
            }
            "variable_declarator" => self.declarator(node),
            "init_declarator" => {
                self.push_field(node, "value");
                self.assigned(node.child_by_field_name("declarator"));
            }
            "variable_declaration" => {
                let mut cursor = node.walk();
                let declarators: Vec<Node<'tree>> = node
                    .named_children(&mut cursor)
                    .filter(|child| child.kind() == "variable_declarator")
                    .collect();
                self.stack.extend(declarators);
            }
            "declaration" => self.c_declaration(node),
            "var_spec" => {
                let blank = node
                    .child_by_field_name("name")
                    .is_some_and(|name| self.facts.text(name) == "_");
                if blank {
                    self.found.unknown(Reason::Syntax);
                }
                self.push_field(node, "value");
            }
            "composite_literal" => self.push_field(node, "body"),
            "type_conversion_expression" => self.push_field(node, "operand"),
            "range_clause" => self.push_field(node, "right"),
            "cast_expression" if language == Language::C => self.push_field(node, "value"),
            "cast_expression" => {
                self.push_field(node, "value");
                let is_primitive = node
                    .child_by_field_name("type")
                    .and_then(|kind| kind.child_by_field_name("type"))
                    .is_some_and(|kind| kind.kind() == "primitive_type");
                if !is_primitive {
                    self.found.unknown(Reason::Syntax);
                }
            }
            // A cast in a test of TypeScript can be a test of a type.
            "as_expression" => {
                if self.role == Role::Test {
                    self.found.unknown(Reason::Syntax);
                }
                if let Some(value) = node.named_child(0) {
                    self.push(value);
                }
            }
            "await_expression" => self.push_children(node),
            _ => self.unknown(node),
        }
    }

    fn identifier(&mut self, node: Node<'tree>) {
        let name = self.facts.text(node);
        match self.facts.language {
            // A name without a receiver can be a call without parentheses.
            Language::Ruby => {
                if self.locals.contains(name) {
                    return;
                }
                if let Some(targets) = self.facts.calls.get(&(node.start_byte(), node.end_byte())) {
                    self.resolved_or_named(targets.clone(), "", name);
                }
            }
            // A name can be a macro.
            Language::C | Language::Cpp => {
                let is_macro = name.len() > 1 && !name.contains(|c: char| c.is_ascii_lowercase());
                if is_macro && !matches!(name, "NULL" | "TRUE" | "FALSE" | "EOF") {
                    self.found.unknown(Reason::Syntax);
                }
            }
            // A name can be a property of the class.
            Language::CSharp if self.facts.methods.contains(name) => {
                self.found.unknown(Reason::Syntax);
            }
            _ => {}
        }
    }

    /// Adds the edges of a call with targets. Without a target, the name
    /// gives the answer.
    fn resolved_or_named(&mut self, targets: Vec<Target>, receiver: &str, name: &str) {
        if !targets.is_empty() {
            let names_a_check = names_a_check(name);
            self.found
                .edges
                .extend(targets.into_iter().map(|target| Edge {
                    target,
                    names_a_check,
                }));
        } else if is_library_check(self.facts.language, receiver, name) {
            self.found.fails = true;
        } else {
            tracing::trace!(name, receiver, "weak-tests does not know the call");
            self.found.unknown(Reason::Call);
        }
    }

    fn call(&mut self, node: Node<'tree>) {
        let language = self.facts.language;
        let constructed = matches!(node.kind(), "new_expression" | "object_creation_expression");
        let targets = self
            .facts
            .calls
            .get(&(node.start_byte(), node.end_byte()))
            .cloned()
            .unwrap_or_default();
        if constructed {
            if targets.is_empty() || self.facts.implicit.destructors {
                self.found.unknown(Reason::Call);
            }
            self.resolved(targets);
            self.push_children_of_arguments(node);
            return;
        }
        let Some(callee) = callee_of(node, self.facts.source) else {
            self.found.unknown(Reason::Call);
            self.push_children(node);
            return;
        };
        let name = callee.name;
        let receiver = callee
            .receiver
            .map_or("", |receiver| self.facts.text(receiver).trim());
        if self.facts.assertions.contains(name) {
            self.found.fails = true;
            return;
        }
        // A type argument can be a test of the compiler.
        let has_type_arguments = node.child_by_field_name("type_arguments").is_some()
            || node
                .child_by_field_name("function")
                .is_some_and(|function| {
                    matches!(
                        function.kind(),
                        "generic_function" | "generic_name" | "template_function"
                    )
                });
        if self.role == Role::Test && has_type_arguments {
            self.found.unknown(Reason::Syntax);
        }
        if targets.is_empty() {
            match self.tautology_of_call(node, callee.receiver, name) {
                Some(true) => {
                    self.found
                        .tautology
                        .get_or_insert((line_of(node), snippet(node, self.facts.source)));
                    return;
                }
                Some(false) => {
                    self.found.fails = true;
                    return;
                }
                None => {}
            }
        }
        let capitalised = name.starts_with(|first: char| first.is_ascii_uppercase());
        if targets.is_empty() && is_library_check(language, receiver, name) {
            self.found.fails = true;
            return;
        }
        if targets.is_empty() && is_output(language, receiver, name) {
            let arguments = node
                .child_by_field_name("arguments")
                .map(items)
                .unwrap_or_default();
            self.formatted(arguments);
            return;
        }
        let is_constructor = language == Language::Rust && capitalised;
        if targets.is_empty() && !is_constructor && !is_harmless(language, receiver, name) {
            tracing::trace!(
                name,
                receiver,
                ?language,
                "weak-tests does not know the call"
            );
            self.found.unknown(Reason::Call);
        }
        let names_a_check = names_a_check(name);
        self.found
            .edges
            .extend(targets.into_iter().map(|target| Edge {
                target,
                names_a_check,
            }));
        self.push_children_of_arguments(node);
        // The receiver of a method runs too. A name alone, `self`, and the
        // parts of a path do not.
        if let Some(receiver) = callee.receiver {
            if !matches!(
                receiver.kind(),
                "identifier"
                    | "self"
                    | "this"
                    | "constant"
                    | "scoped_identifier"
                    | "name"
                    | "relative_scope"
                    | "variable_name"
                    | "namespace_identifier"
                    | "crate"
                    | "super"
                    | "metavariable"
                    | "type_identifier"
            ) && receiver.kind() != "qualified_name"
            {
                self.push(receiver);
            }
        }
        if let Some(block) = node.child_by_field_name("block") {
            self.push(block);
        }
    }

    fn resolved(&mut self, targets: Vec<Target>) {
        self.found
            .edges
            .extend(targets.into_iter().map(|target| Edge {
                target,
                names_a_check: false,
            }));
    }

    fn push_children_of_arguments(&mut self, node: Node<'tree>) {
        let arguments = node.child_by_field_name("arguments");
        if let Some(arguments) = arguments {
            self.push(arguments);
            return;
        }
        let mut cursor = node.walk();
        let others: Vec<Node<'tree>> = node
            .named_children(&mut cursor)
            .filter(|child| {
                matches!(
                    child.kind(),
                    "arguments" | "argument_list" | "class_body" | "initializer_expression"
                )
            })
            .collect();
        self.stack.extend(others);
    }

    /// The literal value of an argument, or of a local name that has one value.
    fn constant(&self, node: Node<'_>) -> Option<String> {
        if matches!(node.kind(), "identifier" | "variable_name") {
            return self.constants.get(self.facts.text(node)).cloned();
        }
        if node.kind() == "argument" {
            return self.constant(node.named_child(0)?);
        }
        literal(node, self.facts.source)
    }

    /// `Some(true)` for an assertion that holds for each result, and
    /// `Some(false)` for an assertion of literals that always fails.
    fn tautology_of_call(
        &self,
        node: Node<'tree>,
        receiver: Option<Node<'tree>>,
        name: &str,
    ) -> Option<bool> {
        let language = self.facts.language;
        let mut arguments: Vec<Node<'_>> = match language {
            Language::Bash => {
                let mut cursor = node.walk();
                node.children_by_field_name("argument", &mut cursor)
                    .collect()
            }
            _ => node
                .child_by_field_name("arguments")
                .map(items)
                .unwrap_or_default(),
        };
        let matcher = plain(name);
        if let Some((subject, _)) = receiver.and_then(|receiver| self.subject(receiver)) {
            return self.tautology_of_chain(&subject, &matcher, &arguments);
        }
        if language == Language::Go
            && arguments
                .first()
                .is_some_and(|first| self.facts.text(*first) == "t")
        {
            arguments.remove(0);
        }
        let known_receiver = receiver.is_none_or(|receiver| {
            matches!(
                self.facts.text(receiver),
                "self"
                    | "$this"
                    | "static"
                    | "assert"
                    | "Assert"
                    | "Assertions"
                    | "require"
                    | "t"
                    | "is"
                    | "StaticAssert"
            )
        });
        if !known_receiver {
            return None;
        }
        // `ok(true)` alone is an assertion only with a receiver.
        if receiver.is_none()
            && ![
                "assert", "expect", "check", "require", "refute", "cu", "ck", "cr", "test", "boost",
            ]
            .iter()
            .any(|start| matcher.starts_with(start))
        {
            return None;
        }
        // `expect(true)` without a matcher is not an assertion.
        if matcher == "expect" && (is_ecma(language) || language == Language::Ruby) {
            return None;
        }
        if language == Language::Rust {
            return None;
        }
        self.tautology_of(&matcher, &arguments)
    }

    fn tautology_of(&self, name: &str, arguments: &[Node<'_>]) -> Option<bool> {
        let value = |position: usize| self.constant(*arguments.get(position)?);
        if self.facts.language == Language::Bash {
            // `assertTrue` of shUnit2 reads an exit status or a command.
            return match name {
                "asserttrue" => (value(0)? == "0" || value(0)? == "true").then_some(true),
                "assertequals" if arguments.len() == 2 => Some(value(0)? == value(1)?),
                _ => None,
            };
        }
        if asserts_true(name) {
            return truth(&value(0)?);
        }
        if asserts_false(name) {
            return truth(&value(0)?).map(|holds| !holds);
        }
        if asserts_equal(name) {
            return Some(value(0)? == value(1)?);
        }
        None
    }

    /// The value in `expect(1)` or in `assertThat(1)` at the start of a chain
    /// such as `expect(1).to`.
    fn subject(&self, receiver: Node<'tree>) -> Option<(String, Node<'tree>)> {
        let mut node = receiver;
        while matches!(node.kind(), "member_expression") {
            // `expect(1).not.toBe(2)` is the opposite.
            let property = self.facts.text(node.child_by_field_name("property")?);
            if !matches!(property, "to" | "be" | "is" | "and" | "that" | "a" | "an") {
                return None;
            }
            node = node.child_by_field_name("object")?;
        }
        let callee = callee_of(node, self.facts.source)?;
        if !matches!(callee.name, "expect" | "assertThat") {
            return None;
        }
        let arguments = items(node.child_by_field_name("arguments")?);
        let [argument] = arguments[..] else {
            return None;
        };
        Some((self.constant(argument)?, node))
    }

    fn tautology_of_chain(
        &self,
        subject: &str,
        matcher: &str,
        arguments: &[Node<'_>],
    ) -> Option<bool> {
        if self.facts.language == Language::Ruby {
            // `expect(1).to eq(1)`, `expect(true).to be true`.
            if matcher != "to" {
                return None;
            }
            let inner = *arguments.first()?;
            if inner.kind() == "identifier" {
                return match self.facts.text(inner) {
                    "be_truthy" => truth(subject),
                    "be_falsey" | "be_falsy" => truth(subject).map(|holds| !holds),
                    _ => None,
                };
            }
            let callee = callee_of(inner, self.facts.source)?;
            if callee.receiver.is_some() || !matches_equal(&plain(callee.name)) {
                return None;
            }
            let expected = items(inner.child_by_field_name("arguments")?);
            return Some(self.constant(*expected.first()?)? == subject);
        }
        match matcher {
            "tobetruthy" | "istrue" => truth(subject),
            "tobefalsy" | "isfalse" => truth(subject).map(|holds| !holds),
            _ if matches_equal(matcher) => Some(self.constant(*arguments.first()?)? == subject),
            _ => None,
        }
    }

    fn assert_statement(&mut self, node: Node<'tree>) {
        let condition = items(node).first().copied();
        // `assert (value, "message")` of Python is always true.
        let is_tuple = condition.is_some_and(|condition| {
            condition.kind() == "tuple" && condition.named_child_count() > 0
        });
        let value = condition.and_then(|condition| self.constant(condition));
        let holds = is_tuple || value.as_deref().and_then(truth) == Some(true);
        if holds {
            self.found
                .tautology
                .get_or_insert((line_of(node), snippet(node, self.facts.source)));
        } else {
            self.found.fails = true;
        }
    }

    /// The parts of the text of a macro: each list has the tokens between two
    /// commas of the outer level.
    fn macro_arguments(&self, tokens: Node<'tree>) -> Vec<Vec<Node<'tree>>> {
        let mut arguments = vec![Vec::new()];
        let mut cursor = tokens.walk();
        for token in tokens.children(&mut cursor) {
            match token.kind() {
                "," => arguments.push(Vec::new()),
                "(" | ")" | "[" | "]" | "{" | "}" => {}
                _ if token.is_extra() => {}
                _ => arguments.last_mut().expect("an argument").push(token),
            }
        }
        arguments
    }

    fn rust_macro(&mut self, node: Node<'tree>) {
        let Some(callee) = callee_of(node, self.facts.source) else {
            self.unknown(node);
            return;
        };
        let name = callee.name;
        let mut cursor = node.walk();
        let tokens = node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "token_tree");
        let Some(tokens) = tokens else {
            self.found.unknown(Reason::Syntax);
            return;
        };
        let arguments = self.macro_arguments(tokens);
        let constant = |position: usize| match arguments.get(position).map(Vec::as_slice) {
            Some([token]) => self.constant(*token),
            _ => None,
        };
        let matcher = plain(name);
        let holds = if matches!(name, "assert" | "debug_assert") {
            constant(0).as_deref().and_then(truth)
        } else if matches!(name, "assert_eq" | "debug_assert_eq") {
            constant(0)
                .zip(constant(1))
                .map(|(left, right)| left == right)
        } else {
            None
        };
        if holds == Some(true) {
            self.found
                .tautology
                .get_or_insert((line_of(node), snippet(node, self.facts.source)));
            return;
        }
        if holds == Some(false)
            || is_library_check(Language::Rust, "", name)
            || matcher.contains("assert")
            || matcher.contains("snapshot")
            || self.facts.assertions.contains(name)
        {
            self.found.fails = true;
            return;
        }
        let mut names_values = false;
        let mut has_unknown = false;
        let mut stack = vec![tokens];
        while let Some(token) = stack.pop() {
            match token.kind() {
                "identifier" => {
                    let text = self.facts.text(token);
                    if matches!(text, "unwrap" | "expect" | "unwrap_err" | "panic") {
                        self.found.fails = true;
                    }
                    names_values = true;
                }
                "?" => self.found.fails = true,
                // The names in the text of a format, as `"{value}"`.
                "string_literal" | "raw_string_literal" => {
                    let text = self.facts.text(token).replace("{{", "");
                    names_values |= text.split('{').skip(1).any(|part| !part.starts_with('}'));
                }
                "token_tree" if token.id() != tokens.id() => has_unknown = true,
                _ => {}
            }
            let mut cursor = token.walk();
            stack.extend(token.children(&mut cursor));
        }
        let is_text = is_output(Language::Rust, "", name) || name == "format";
        let is_known = is_text || name == "vec" || name == "matches";
        if !is_known || has_unknown || (is_text && names_values && self.facts.implicit.conversions)
        {
            self.found.unknown(if is_known {
                Reason::Syntax
            } else {
                Reason::Call
            });
        }
    }

    fn rust_let(&mut self, node: Node<'tree>) {
        self.push_field(node, "alternative");
        self.push_field(node, "value");
        // `let _: Type = value` and `let _name: Type = value` can be a test
        // of the type.
        let is_unused = node
            .child_by_field_name("pattern")
            .is_some_and(|pattern| self.facts.text(pattern).starts_with('_'));
        if self.role == Role::Test && is_unused && node.child_by_field_name("type").is_some() {
            self.found.unknown(Reason::Syntax);
        }
    }

    /// The target of an assignment. A local name cannot fail. A part of an
    /// object can run code, and a list of names can have the wrong length.
    fn assigned(&mut self, target: Option<Node<'tree>>) {
        let Some(target) = target else {
            return;
        };
        match target.kind() {
            "identifier" | "variable_name" | "instance_variable" | "global_variable" | "_" => {}
            _ if self.is_own_member(target) => {}
            // Rust writes a field of a value without a call.
            "field_expression" if self.facts.language == Language::Rust => self.push(target),
            "field_expression" if self.facts.language == Language::C => self.push(target),
            "unary_expression" if self.facts.language == Language::Rust => self.push(target),
            "pointer_declarator" | "array_declarator" => {}
            _ => self.found.unknown(Reason::Syntax),
        }
    }

    fn declarator(&mut self, node: Node<'tree>) {
        let mut cursor = node.walk();
        let name = node
            .child_by_field_name("name")
            .or_else(|| node.named_child(0));
        self.assigned(name);
        // A type in a test of TypeScript can be a test of the compiler.
        if self.role == Role::Test
            && is_ecma(self.facts.language)
            && node.child_by_field_name("type").is_some()
        {
            self.found.unknown(Reason::Syntax);
        }
        let values: Vec<Node<'tree>> = node
            .named_children(&mut cursor)
            .filter(|child| !child.is_extra())
            .filter(|child| Some(*child) != name && child.kind() != "type_annotation")
            .collect();
        self.stack.extend(values);
    }

    /// A declaration of an object of a class runs its constructor and its destructor.
    fn c_declaration(&mut self, node: Node<'tree>) {
        let has_primitive_type = node.child_by_field_name("type").is_some_and(|kind| {
            matches!(
                kind.kind(),
                "primitive_type" | "sized_type_specifier" | "placeholder_type_specifier"
            ) || self.facts.language == Language::C
        });
        if !has_primitive_type {
            self.found.unknown(Reason::Syntax);
        }
        let mut cursor = node.walk();
        let declarators: Vec<Node<'tree>> = node
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        for declarator in declarators {
            match declarator.kind() {
                "init_declarator" => self.push(declarator),
                "identifier" | "pointer_declarator" | "array_declarator" => {}
                _ => self.found.unknown(Reason::Syntax),
            }
        }
    }

    /// A member of the object itself that is not a property with code.
    fn is_own_member(&self, node: Node<'_>) -> bool {
        let (object, member) = match node.kind() {
            "attribute" => ("object", "attribute"),
            "member_expression" => ("object", "property"),
            "member_access_expression" if self.facts.language == Language::Php => {
                ("object", "name")
            }
            "member_access_expression" => ("expression", "name"),
            "field_access" => ("object", "field"),
            _ => return false,
        };
        let part = |field: &str| {
            node.child_by_field_name(field)
                .map(|part| self.facts.text(part))
        };
        part(object).is_some_and(|object| matches!(object, "self" | "this" | "$this"))
            && !self.facts.implicit.attributes
            && part(member).is_some_and(|member| !self.facts.methods.contains(member))
    }

    fn member(&mut self, node: Node<'tree>) {
        if self.is_own_member(node) {
            return;
        }
        // `expect(value).to.be.true` of Chai is an assertion.
        let mut root = node;
        while let Some(object) = (root.kind() == node.kind())
            .then(|| part_of_member(root))
            .flatten()
        {
            root = object;
        }
        let is_chain = callee_of(root, self.facts.source)
            .is_some_and(|callee| matches!(callee.name, "expect" | "should"))
            || self.facts.text(node).contains(".should.");
        if is_chain {
            let property = node.child_by_field_name("property");
            let property = property.map_or("", |property| self.facts.text(property));
            let subject = node
                .child_by_field_name("object")
                .and_then(|object| self.subject(object));
            if property == "true" && subject.is_some_and(|(value, _)| value == "true") {
                self.found
                    .tautology
                    .get_or_insert((line_of(node), snippet(node, self.facts.source)));
            } else {
                self.found.fails = true;
            }
            return;
        }
        self.found.unknown(Reason::Syntax);
        self.push(root);
    }

    fn binary(&mut self, node: Node<'tree>) {
        let operator = self.operator(node);
        let left = node.child_by_field_name("left");
        let right = node.child_by_field_name("right");
        let literals = [left, right]
            .into_iter()
            .flatten()
            .all(|side| is_literal(side.kind()));
        let divides = matches!(operator, "/" | "%" | "/=" | "%=" | "//" | "//=" | "**");
        let not_known = (self.facts.implicit.operators && !literals)
            || (divides && !right.is_some_and(|right| is_literal(right.kind())))
            || matches!(operator, "instanceof" | "in" | "=~" | "??")
            // A shift of a stream in C++, and a shift by too many bits in Rust.
            || (matches!(operator, "<<" | ">>") && !literals);
        if not_known {
            self.found.unknown(Reason::Syntax);
        }
        self.push_children(node);
    }

    fn unary(&mut self, node: Node<'tree>) {
        let text = self.facts.text(node);
        let reads_pointer = text.starts_with('*') || text.starts_with("<-");
        let is_place = self.facts.language == Language::Rust
            && node.named_child(0).is_some_and(|inner| {
                matches!(inner.kind(), "identifier" | "self")
                    && !self
                        .facts
                        .text(inner)
                        .starts_with(|c: char| c.is_ascii_uppercase())
            });
        if (reads_pointer && !is_place) || text.starts_with("defined") {
            self.found.unknown(Reason::Syntax);
        }
        self.push_children(node);
    }

    fn interpolated(&mut self, node: Node<'tree>) {
        let parts: Vec<Node<'tree>> = items(node)
            .into_iter()
            .filter(|part| {
                matches!(
                    part.kind(),
                    "interpolation" | "template_substitution" | "variable_name"
                )
            })
            .flat_map(|part| match part.kind() {
                "variable_name" => vec![part],
                _ => items(part),
            })
            .collect();
        self.formatted(parts);
    }

    /// Values that the program converts to text.
    fn formatted(&mut self, values: Vec<Node<'tree>>) {
        let literals = values.iter().all(|value| is_literal(value.kind()));
        if !literals && self.facts.implicit.conversions {
            self.found.unknown(Reason::Syntax);
        }
        self.stack.extend(values);
    }
}

/// The parts of a statement that can end the test before its checks.
struct Guard<'tree> {
    condition: Range<usize>,
    then: Node<'tree>,
}

impl Facts<'_> {
    /// The first statement of the test that returns without a message to the
    /// runner when a file, a program, or a variable of the environment is not
    /// there. A statement that comes after a check is not one.
    fn silent_return(&self, body: Node<'_>) -> Option<(u32, String)> {
        // A program that a test starts can be the test itself.
        let source = text(body, self.source);
        if ["exit(", "Exit(", "HELPER_PROCESS", "current_exe", "abort("]
            .iter()
            .any(|word| source.contains(word))
        {
            return None;
        }
        let mut statements = items(body);
        if self.language == Language::Go {
            statements = statements
                .into_iter()
                .find(|list| list.kind() == "statement_list")
                .map(items)
                .unwrap_or_default();
        }
        // The local names that have the result of a probe.
        let mut probed: HashSet<&str> = HashSet::new();
        for statement in statements {
            if let Some(guard) = self.guard(statement) {
                let probes = self.reads_probe(statement, &guard.condition, &probed);
                if probes && self.is_silent_return(guard.then) {
                    let first_line = text(statement, self.source).lines().next().unwrap_or("");
                    let line = first_line.trim_end_matches(['{', ' ']).to_string();
                    return Some((line_of(statement), line));
                }
            }
            if self.may_check(statement) {
                return None;
            }
            let whole = statement.byte_range();
            if self.reads_probe(statement, &whole, &probed) {
                probed.extend(self.bound_names(statement));
            }
        }
        None
    }

    /// The condition and the consequence of a statement that has no alternative.
    fn guard<'tree>(&self, statement: Node<'tree>) -> Option<Guard<'tree>> {
        let mut statement = statement;
        if statement.kind() == "expression_statement" {
            statement = statement.named_child(0)?;
        }
        if statement.kind() == "let_declaration" {
            return Some(Guard {
                condition: statement.child_by_field_name("value")?.byte_range(),
                then: statement.child_by_field_name("alternative")?,
            });
        }
        let is_if = matches!(
            statement.kind(),
            "if_statement" | "if_expression" | "if" | "unless" | "if_modifier" | "unless_modifier"
        );
        if !is_if || statement.child_by_field_name("alternative").is_some() {
            return None;
        }
        let condition = statement.child_by_field_name("condition")?;
        let then = statement
            .child_by_field_name("consequence")
            .or(statement.child_by_field_name("body"))?;
        // `if dir := os.Getenv("X"); dir == ""` has the probe before the condition.
        Some(Guard {
            condition: statement.start_byte()..condition.end_byte(),
            then,
        })
    }

    /// The block writes text at most, and then it returns nothing.
    fn is_silent_return(&self, then: Node<'_>) -> bool {
        let mut statements = vec![then];
        while let [only] = statements[..] {
            let is_block = matches!(
                only.kind(),
                "block" | "statement_block" | "compound_statement" | "then" | "statement_list"
            );
            if !is_block {
                break;
            }
            statements = items(only);
        }
        let Some((last, others)) = statements.split_last() else {
            return false;
        };
        let returned = text(*last, self.source);
        let returned = returned.trim_end_matches([';', ' ']).trim();
        matches!(returned, "return" | "return Ok(())" | "return nil")
            && others.iter().all(|statement| {
                let call = match statement.kind() {
                    "expression_statement" => statement.named_child(0),
                    _ => Some(*statement),
                };
                call.and_then(|call| callee_of(call, self.source))
                    .is_some_and(|callee| {
                        let receiver = callee.receiver.map_or("", |node| text(node, self.source));
                        is_output(self.language, receiver, callee.name) || callee.name == "printf"
                    })
            })
    }

    /// Tells if the bytes `range` of `node` call a probe or name a local
    /// value that has the result of a probe.
    fn reads_probe(&self, node: Node<'_>, range: &Range<usize>, probed: &HashSet<&str>) -> bool {
        let mut stack = vec![node];
        while let Some(node) = stack.pop() {
            if node.start_byte() >= range.end || node.end_byte() <= range.start {
                continue;
            }
            if matches!(node.kind(), "identifier" | "variable_name")
                && probed.contains(text(node, self.source))
            {
                return true;
            }
            if let Some(callee) = callee_of(node, self.source) {
                let receiver = callee.receiver.map_or("", |node| text(node, self.source));
                if is_probe(self.language, receiver, callee.name) && self.is_from_outside(node) {
                    return true;
                }
            }
            let content = text(node, self.source);
            let reads_environment =
                matches!(node.kind(), "member_expression" | "subscript_expression")
                    && is_ecma(self.language)
                    && content.starts_with("process.env.");
            if reads_environment && self.occurs_once(content.trim_start_matches("process.env.")) {
                return true;
            }
            let mut cursor = node.walk();
            stack.extend(node.named_children(&mut cursor));
        }
        false
    }

    /// The test that starts itself in a new process sets the variable that it
    /// reads. Then the file has the name of the variable two times.
    fn is_from_outside(&self, probe: Node<'_>) -> bool {
        let name = text(probe, self.source);
        let reads_variable = ["env", "Env", "ENV"].iter().any(|word| name.contains(word));
        if !reads_variable {
            return true;
        }
        let Some(argument) = probe
            .child_by_field_name("arguments")
            .and_then(|arguments| items(arguments).first().copied())
        else {
            return false;
        };
        literal(argument, self.source)
            .is_some_and(|name| self.occurs_once(name.trim_matches(['"', '\''])))
    }

    /// The file has the word `name` one time only.
    fn occurs_once(&self, name: &str) -> bool {
        let words = self.words.get_or_init(|| {
            let mut words: HashMap<Vec<u8>, usize> = HashMap::new();
            for word in self
                .source
                .split(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_'))
            {
                *words.entry(word.to_vec()).or_default() += 1;
            }
            words
        });
        words.get(name.as_bytes()) == Some(&1)
    }

    /// The names that a declaration or an assignment gives a value.
    fn bound_names(&self, statement: Node<'_>) -> Vec<&str> {
        let mut names = Vec::new();
        let mut stack = vec![statement];
        while let Some(node) = stack.pop() {
            let target = node
                .child_by_field_name("left")
                .or(node.child_by_field_name("pattern"))
                .or(node.child_by_field_name("name"))
                .or(node.child_by_field_name("declarator"));
            match target {
                Some(target) if matches!(target.kind(), "identifier" | "variable_name") => {
                    names.push(text(target, self.source));
                }
                Some(target) if target.kind() == "expression_list" => {
                    names.extend(items(target).iter().map(|name| text(*name, self.source)));
                }
                _ => {
                    let mut cursor = node.walk();
                    stack.extend(node.named_children(&mut cursor).filter(|child| {
                        child.kind().contains("declarat") || child.kind() == "assignment"
                    }));
                }
            }
        }
        names.retain(|name| *name != "_");
        names
    }

    /// The text of the statement can have a check. Omen then does not say
    /// that the return comes before each check.
    fn may_check(&self, statement: Node<'_>) -> bool {
        let source = text(statement, self.source).to_ascii_lowercase();
        [
            "assert", "expect", "require", "check", "verify", "unwrap", "fatal", "panic", "throw",
        ]
        .iter()
        .any(|word| source.contains(word))
    }

    /// Reads the body of a class: the initial values of its fields. A method
    /// runs only when a call names it.
    pub fn class_body(&self, node: Node<'_>) -> Body {
        let mut walk = Walk {
            facts: self,
            role: Role::Function,
            constants: Constants::new(),
            locals: HashSet::new(),
            stack: Vec::new(),
            found: Body::default(),
        };
        for member in items(node) {
            walk.class_member(member);
        }
        while let Some(next) = walk.stack.pop() {
            walk.visit(next);
        }
        walk.found
    }
}

impl<'tree> Walk<'_, 'tree> {
    fn class_member(&mut self, member: Node<'tree>) {
        match member.kind() {
            "method_definition"
            | "method_declaration"
            | "constructor_declaration"
            | "destructor_declaration"
            | "function_definition"
            | "decorated_definition"
            | "method"
            | "singleton_method"
            | "class_declaration"
            | "class_definition"
            | "class"
            | "module"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "struct_declaration"
            | "access_specifier"
            | "const_declaration"
            | "decorator"
            | "method_signature"
            | "abstract_method_signature"
            | "alias"
            | "identifier"
            | "assignment"
            | "pass_statement" => {}
            "expression_statement" | "static_initializer" | "block" => self.push(member),
            "field_definition" | "public_field_definition" => self.push_field(member, "value"),
            "property_declaration" if self.facts.language == Language::CSharp => {
                self.push_field(member, "value");
            }
            // The initial value of a property of PHP is a constant expression.
            "property_declaration" => {}
            "field_declaration" if self.facts.language == Language::Cpp => {
                let is_primitive = member.child_by_field_name("type").is_some_and(|kind| {
                    matches!(kind.kind(), "primitive_type" | "sized_type_specifier")
                });
                if !is_primitive {
                    self.found.unknown(Reason::Syntax);
                }
                self.push_field(member, "default_value");
            }
            "field_declaration" if self.facts.language == Language::Rust => {}
            "field_declaration" => {
                let mut cursor = member.walk();
                let declarators: Vec<Node<'tree>> = member
                    .named_children(&mut cursor)
                    .filter(|child| {
                        matches!(child.kind(), "variable_declarator" | "variable_declaration")
                    })
                    .collect();
                self.stack.extend(declarators);
            }
            // A module in a class of Ruby can change its constructor.
            "call" if self.facts.language == Language::Ruby => {
                let name = callee_of(member, self.facts.source).map_or("", |callee| callee.name);
                if matches!(name, "include" | "prepend" | "extend") {
                    self.found.unknown(Reason::Declaration);
                }
            }
            _ => self.found.unknown(Reason::Declaration),
        }
    }
}
