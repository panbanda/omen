//! Built-in mutation operators.
//!
//! Operators are named using standard mutation testing conventions:
//! - CRR: Constant Replacement (LiteralOperator)
//! - ROR: Relational Operator Replacement
//! - AOR: Arithmetic Operator Replacement
//! - COR: Conditional Operator Replacement
//! - UOR: Unary Operator Replacement
//! - SDL: Statement Deletion
//! - RVR: Return Value Replacement
//! - BVO: Boundary Value Operator
//! - BOR: Bitwise Operator Replacement
//! - ASR: Assignment Operator Replacement

use crate::parser::ParseResult;

use super::Mutant;

mod arithmetic;
mod assignment;
mod bitwise;
mod boundary;
mod conditional;
pub mod go;
mod literal;
pub mod python;
mod relational;
mod return_value;
pub mod ruby;
pub mod rust;
mod statement;
pub mod typescript;
mod unary;

pub use arithmetic::ArithmeticOperator;
pub use assignment::AssignmentOperator;
pub use bitwise::BitwiseOperator;
pub use boundary::BoundaryOperator;
pub use conditional::ConditionalOperator;
pub use go::{GoErrorOperator, GoNilOperator};
pub use literal::LiteralOperator;
pub use python::{PythonComprehensionOperator, PythonIdentityOperator};
pub use relational::RelationalOperator;
pub use return_value::ReturnValueOperator;
pub use ruby::{RubyNilOperator, RubySymbolOperator};
pub use rust::{BorrowOperator, OptionOperator, ResultOperator};
pub use statement::StatementOperator;
pub use typescript::{TypeScriptEqualityOperator, TypeScriptOptionalOperator};
pub use unary::UnaryOperator;

use super::operator::OperatorRegistry;

/// Build a list of replacement operators by returning all `ops` except `current`.
pub fn replacements_excluding_self(ops: &[&str], current: &str) -> Vec<String> {
    ops.iter()
        .filter(|&&o| o != current)
        .map(|&o| o.to_string())
        .collect()
}

/// Create a single `Mutant` from a tree-sitter node.
///
/// Centralizes the common pattern of extracting position and byte range from a node
/// and constructing a `Mutant`. Used by operators that build mutants from individual
/// AST nodes (literal, return value, statement, boundary, etc.).
pub fn mutant_from_node(
    id: String,
    path: std::path::PathBuf,
    operator_name: &'static str,
    node: &tree_sitter::Node,
    original: impl Into<String>,
    replacement: impl Into<String>,
    description: impl Into<String>,
) -> Mutant {
    mutant_from_nodes(
        id,
        path,
        operator_name,
        (node, node),
        original,
        replacement,
        description,
    )
}

/// Create a `Mutant` that replaces the source from the first node to the last node.
pub fn mutant_from_nodes(
    id: String,
    path: std::path::PathBuf,
    operator_name: &'static str,
    (first, last): (&tree_sitter::Node, &tree_sitter::Node),
    original: impl Into<String>,
    replacement: impl Into<String>,
    description: impl Into<String>,
) -> Mutant {
    let start = first.start_position();
    Mutant::new(
        id,
        path,
        operator_name,
        (start.row + 1) as u32,
        (start.column + 1) as u32,
        original,
        replacement,
        description,
        (first.start_byte(), last.end_byte()),
    )
}

/// What a binary operator mutant replaces.
pub enum BinaryChange {
    /// Replace the operator token.
    Operator(String),
    /// Replace the full expression, for example with a constant.
    Expression(String),
}

/// Changes that replace the operator token with each of the given operators.
pub fn operator_changes(operators: Vec<String>) -> Vec<BinaryChange> {
    operators.into_iter().map(BinaryChange::Operator).collect()
}

/// Whether a Bash expression is in `[ ]` or `[[ ]]`, and not in an arithmetic
/// expression.
pub fn is_in_bash_test(node: &tree_sitter::Node) -> bool {
    let mut parent = node.parent();
    while let Some(node) = parent {
        match node.kind() {
            "test_command" => return true,
            "arithmetic_expansion" | "compound_statement" | "c_style_for_statement" => {
                return false
            }
            _ => parent = node.parent(),
        }
    }
    false
}

/// Helper function for generating mutants from binary operators.
///
/// All binary operator mutators (AOR, ROR, COR, BOR, ASR) share the same tree traversal
/// pattern. This function abstracts that pattern so individual operators only provide:
/// - `node_types`: Which AST node types contain binary operations (varies by language)
/// - `is_target_operator`: Predicate to identify target operator tokens
/// - `get_changes`: Function to get the changes for an expression and its operator
pub fn generate_binary_operator_mutants<F, G>(
    result: &ParseResult,
    mutant_id_prefix: &str,
    operator_name: &'static str,
    node_types: &[&str],
    is_target_operator: F,
    get_changes: G,
) -> Vec<Mutant>
where
    F: Fn(&str) -> bool,
    G: Fn(&tree_sitter::Node, &str) -> Vec<BinaryChange>,
{
    let mut counter = 0;
    walk_and_collect_mutants(result, |node| {
        let mut mutants = Vec::new();
        if !node_types.contains(&node.kind()) {
            return mutants;
        }
        for child in node.children(&mut node.walk()) {
            if !is_target_operator(child.kind()) {
                continue;
            }
            let Ok(op_text) = child.utf8_text(&result.source) else {
                continue;
            };
            for change in get_changes(&node, op_text) {
                let (range_node, original, replacement, description) = match change {
                    BinaryChange::Operator(replacement) => {
                        let description = format!("Replace {op_text} with {replacement}");
                        (child, op_text, replacement, description)
                    }
                    BinaryChange::Expression(replacement) => {
                        let text = node.utf8_text(&result.source).unwrap_or(op_text);
                        let description = format!("Replace `{text}` with {replacement}");
                        (node, text, replacement, description)
                    }
                };
                counter += 1;
                mutants.push(mutant_from_node(
                    format!("{mutant_id_prefix}-{counter}"),
                    result.path.clone(),
                    operator_name,
                    &range_node,
                    original,
                    replacement,
                    description,
                ));
            }
        }
        mutants
    })
}

/// Walk the AST and collect mutants by calling a visitor on each node.
///
/// This is the general-purpose tree traversal used by language-specific operators
/// (Go error/nil, Rust Option/Result, Python identity, etc.) that match on
/// specific node kinds and delegate to handler methods.
pub fn walk_and_collect_mutants<F>(result: &ParseResult, mut visitor: F) -> Vec<Mutant>
where
    F: FnMut(tree_sitter::Node<'_>) -> Vec<Mutant>,
{
    let mut mutants = Vec::new();
    let root = result.root_node();
    let mut cursor = root.walk();

    loop {
        let node = cursor.node();
        mutants.extend(visitor(node));

        if cursor.goto_first_child() {
            continue;
        }

        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return mutants;
            }
        }
    }
}

/// Create a registry with default operators (CRR, ROR, AOR).
///
/// These are the most commonly used operators that work across all languages
/// and provide good mutation coverage with reasonable execution time.
pub fn default_registry() -> OperatorRegistry {
    let mut registry = OperatorRegistry::new();
    registry.register(Box::new(LiteralOperator));
    registry.register(Box::new(RelationalOperator));
    registry.register(Box::new(ArithmeticOperator));
    registry
}

/// Create a registry with all available operators.
///
/// Includes language-specific operators and all mutation categories.
/// Use this for thorough mutation testing when execution time is not a concern.
pub fn full_registry() -> OperatorRegistry {
    let mut registry = default_registry();
    registry.register(Box::new(ConditionalOperator));
    registry.register(Box::new(UnaryOperator));
    registry.register(Box::new(BoundaryOperator));
    registry.register(Box::new(BitwiseOperator));
    registry.register(Box::new(AssignmentOperator));
    registry.register(Box::new(StatementOperator));
    registry.register(Box::new(ReturnValueOperator));
    // Language-specific operators
    rust::register_rust_operators(&mut registry);
    register_go_operators(&mut registry);
    register_typescript_operators(&mut registry);
    register_python_operators(&mut registry);
    register_ruby_operators(&mut registry);
    registry
}

/// Register Go-specific operators.
pub fn register_go_operators(registry: &mut OperatorRegistry) {
    registry.register(Box::new(GoErrorOperator));
    registry.register(Box::new(GoNilOperator));
}

/// Register TypeScript/JavaScript-specific operators.
pub fn register_typescript_operators(registry: &mut OperatorRegistry) {
    registry.register(Box::new(TypeScriptEqualityOperator));
    registry.register(Box::new(TypeScriptOptionalOperator));
}

/// Register Python-specific operators.
pub fn register_python_operators(registry: &mut OperatorRegistry) {
    registry.register(Box::new(PythonIdentityOperator));
    registry.register(Box::new(PythonComprehensionOperator));
}

/// Register Ruby-specific operators.
pub fn register_ruby_operators(registry: &mut OperatorRegistry) {
    registry.register(Box::new(RubyNilOperator));
    registry.register(Box::new(RubySymbolOperator));
}

/// The tables of node kinds of the operators, with the name of each table.
#[cfg(test)]
pub(crate) fn node_kind_tables(
    lang: crate::core::Language,
) -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        (
            "mutation_literal",
            literal::get_literal_node_types(lang).to_vec(),
        ),
        (
            "mutation_boolean",
            literal::get_boolean_node_types(lang).to_vec(),
        ),
        (
            "mutation_unary",
            unary::get_unary_expression_types(lang).to_vec(),
        ),
        (
            "mutation_subscript",
            vec![boundary::subscript_expression_type(lang)],
        ),
        (
            "mutation_assignment",
            assignment::get_assignment_expression_types(lang).to_vec(),
        ),
        (
            "mutation_statement",
            statement::get_statement_node_types(lang).to_vec(),
        ),
        (
            "mutation_statement_parent",
            statement::get_statement_parent_types(lang).to_vec(),
        ),
        (
            "mutation_control_flow",
            statement::get_control_flow_node_types(lang).to_vec(),
        ),
        (
            "mutation_return",
            return_value::get_return_node_types(lang).to_vec(),
        ),
    ]
}

/// Create a registry optimized for fast execution.
///
/// Uses only the most effective operators and excludes those that tend
/// to produce many equivalent mutants.
pub fn fast_registry() -> OperatorRegistry {
    let mut registry = OperatorRegistry::new();
    registry.register(Box::new(RelationalOperator));
    registry.register(Box::new(ArithmeticOperator));
    // Literal operator excluded in fast mode as it tends to produce
    // more equivalent mutants
    registry
}

#[cfg(test)]
pub(crate) mod test_utils {
    use crate::core::Language;
    use crate::parser::{ParseResult, Parser};
    use std::path::Path;

    /// Parse source code for testing. Accepts any language.
    pub fn parse_code(code: &[u8], lang: Language) -> ParseResult {
        let parser = Parser::new();
        parser.parse(code, lang, Path::new("test.rs")).unwrap()
    }

    pub fn parse_rust(code: &[u8]) -> ParseResult {
        parse_code(code, Language::Rust)
    }

    pub fn parse_go(code: &[u8]) -> ParseResult {
        parse_code(code, Language::Go)
    }

    pub fn parse_py(code: &[u8]) -> ParseResult {
        parse_code(code, Language::Python)
    }

    pub fn parse_ts(code: &[u8]) -> ParseResult {
        parse_code(code, Language::TypeScript)
    }

    pub fn parse_js(code: &[u8]) -> ParseResult {
        parse_code(code, Language::JavaScript)
    }

    pub fn parse_rb(code: &[u8]) -> ParseResult {
        parse_code(code, Language::Ruby)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Language;

    use super::test_utils::parse_code;

    #[test]
    fn test_generate_binary_operator_mutants_basic() {
        let code = b"fn add(a: i32, b: i32) -> i32 { a + b }";
        let result = parse_code(code, Language::Rust);

        let mutants = generate_binary_operator_mutants(
            &result,
            "test",
            "TEST",
            &["binary_expression"],
            |kind| matches!(kind, "+" | "-" | "*"),
            |_, _| operator_changes(vec!["-".to_string(), "*".to_string()]),
        );

        assert_eq!(mutants.len(), 2);
        assert!(mutants.iter().all(|m| m.operator == "TEST"));
        // Both replacements target only the operator token
        assert!(mutants.iter().all(|m| m.original == "+"));
        let replacements: Vec<_> = mutants.iter().map(|m| m.replacement.as_str()).collect();
        assert!(replacements.contains(&"-"));
        assert!(replacements.contains(&"*"));
    }

    #[test]
    fn test_generate_binary_operator_mutants_no_matches() {
        let code = b"fn empty() {}";
        let result = parse_code(code, Language::Rust);

        let mutants = generate_binary_operator_mutants(
            &result,
            "test",
            "TEST",
            &["binary_expression"],
            |kind| kind == "+",
            |_, _| operator_changes(vec!["-".to_string()]),
        );

        assert!(mutants.is_empty());
    }

    #[test]
    fn test_generate_binary_operator_mutants_unique_ids() {
        let code = b"fn calc(a: i32, b: i32, c: i32) -> i32 { a + b + c }";
        let result = parse_code(code, Language::Rust);

        let mutants = generate_binary_operator_mutants(
            &result,
            "test",
            "TEST",
            &["binary_expression"],
            |kind| matches!(kind, "+" | "-"),
            |_, _| operator_changes(vec!["-".to_string()]),
        );

        let mut ids: Vec<_> = mutants.iter().map(|m| &m.id).collect();
        let len_before = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), len_before, "IDs should be unique");
    }

    #[test]
    fn test_generate_binary_operator_mutants_byte_range() {
        let code = b"fn add(a: i32, b: i32) -> i32 { a + b }";
        let result = parse_code(code, Language::Rust);

        let mutants = generate_binary_operator_mutants(
            &result,
            "test",
            "TEST",
            &["binary_expression"],
            |kind| matches!(kind, "+" | "-"),
            |_, _| operator_changes(vec!["-".to_string()]),
        );

        assert!(!mutants.is_empty());
        let mutant = &mutants[0];
        let (start, end) = mutant.byte_range;
        assert_eq!(&code[start..end], b"+");
    }

    #[test]
    fn test_default_registry_has_three_operators() {
        let registry = default_registry();
        assert_eq!(registry.operators().len(), 3);
    }

    #[test]
    fn test_default_registry_operator_names() {
        let registry = default_registry();
        let names: Vec<&str> = registry.operators().iter().map(|op| op.name()).collect();
        assert!(names.contains(&"CRR"));
        assert!(names.contains(&"ROR"));
        assert!(names.contains(&"AOR"));
    }

    #[test]
    fn test_full_registry_includes_default() {
        let full = full_registry();
        let default = default_registry();
        assert!(full.operators().len() >= default.operators().len());
    }

    #[test]
    fn test_fast_registry_is_subset() {
        let fast = fast_registry();
        let default = default_registry();
        assert!(fast.operators().len() <= default.operators().len());
    }

    #[test]
    fn test_fast_registry_has_ror_and_aor() {
        let registry = fast_registry();
        let names: Vec<&str> = registry.operators().iter().map(|op| op.name()).collect();
        assert!(names.contains(&"ROR"));
        assert!(names.contains(&"AOR"));
    }

    #[test]
    fn test_walk_and_collect_mutants_basic() {
        let code = b"fn add(a: i32, b: i32) -> i32 { a + b }";
        let result = parse_code(code, Language::Rust);

        let mutants = walk_and_collect_mutants(&result, |node| {
            let mut found = Vec::new();
            if node.kind() == "binary_expression" {
                for child in node.children(&mut node.walk()) {
                    if child.kind() == "+" {
                        if let Ok(op_text) = child.utf8_text(&result.source) {
                            let start = child.start_position();
                            found.push(Mutant::new(
                                "test-1",
                                result.path.clone(),
                                "TEST",
                                (start.row + 1) as u32,
                                (start.column + 1) as u32,
                                op_text,
                                "-",
                                "Replace + with -",
                                (child.start_byte(), child.end_byte()),
                            ));
                        }
                    }
                }
            }
            found
        });

        assert_eq!(mutants.len(), 1);
        assert_eq!(mutants[0].original, "+");
        assert_eq!(mutants[0].replacement, "-");
    }

    #[test]
    fn test_walk_and_collect_mutants_empty() {
        let code = b"fn empty() {}";
        let result = parse_code(code, Language::Rust);

        let mutants = walk_and_collect_mutants(&result, |_node| Vec::new());
        assert!(mutants.is_empty());
    }

    /// One mutant of an operator: its name, the original text, and the
    /// replacement.
    type Sample = (&'static str, &'static str, &'static str);

    /// The operators of `COMMON` have the same mutants in each language.
    const COMMON: [Sample; 7] = [
        ("CRR", "7", "8"),
        ("ROR", "<", "<="),
        ("AOR", "-", "+"),
        ("COR", "&&", "||"),
        ("BVO", "10", "11"),
        ("BOR", "&", "|"),
        ("ASR", "+=", "-="),
    ];

    /// The body of a function in the languages with the syntax of C.
    fn c_like_body(declaration: &str) -> String {
        format!("{declaration} t = a - 7; t += b; if (!on && a < 10) {{ t = b & 3; }} return true;")
    }

    /// The operators that have a mutant are the operators that the language
    /// supports, and each operator has its sample.
    #[test]
    fn test_each_operator_has_a_mutant_in_each_language() {
        let body = c_like_body("int");
        let script = format!("function f(a, b, on) {{ {} }}\n", c_like_body("let"));
        let script_samples: &[Sample] = &[
            ("UOR", "!on", "on"),
            ("SDL", "t += b;", ";"),
            ("RVR", "return true;", "return false;"),
            ("TER", "===", "=="),
            ("TOR", "?.", "."),
        ];
        let c_samples: &[Sample] = &[
            ("UOR", "!on", "on"),
            ("SDL", "t += b;", ";"),
            ("RVR", "return true;", "return false;"),
        ];
        let cases: Vec<(Language, String, &[Sample])> = vec![
            (
                Language::Go,
                "package a\nfunc f(a, b int, on bool) error {\n\tt := a - 7\n\tt += b\n\tif !on && a < 10 {\n\t\tt = b & 3\n\t}\n\tif err != nil {\n\t\treturn err\n\t}\n\treturn nil\n}\n".to_string(),
                &[
                    ("UOR", "!on", "on"),
                    ("SDL", "t += b", "{}"),
                    ("RVR", "return err", "return nil"),
                    ("GER", "!=", "=="),
                    ("GNR", "!=", "=="),
                ],
            ),
            (
                Language::Rust,
                "fn f(a: i32, b: i32, on: bool) -> Option<i32> {\n    let mut t = a - 7;\n    t += b;\n    if !on && a < 10 {\n        t = b & 3;\n    }\n    g(&t);\n    if h()? {\n        return None;\n    }\n    Some(t)\n}\nfn h() -> Result<i32, i32> { Ok(1) }\n".to_string(),
                &[
                    ("UOR", "!on", "on"),
                    ("SDL", "t += b;", "{}"),
                    ("RVR", "return None", "return Some(Default::default())"),
                    ("RustOption", "Some(t)", "None"),
                    ("RustResult", "Ok(1)", "Err(Default::default())"),
                    ("RustBorrow", "&t", "&mut t"),
                ],
            ),
            (
                Language::Python,
                "def f(a, b, on):\n    t = a - 7\n    t += b\n    if not on and a < 10:\n        t = b & 3\n    if a is None:\n        return True\n    return [x for x in b if x]\n".to_string(),
                &[
                    ("COR", "and", "or"),
                    ("UOR", "not on", "on"),
                    ("SDL", "t += b", "pass"),
                    ("RVR", "return True", "return False"),
                    ("PIR", "is", "=="),
                    ("PCR", "[x for x in b if x]", "[x for x in b]"),
                ],
            ),
            (Language::JavaScript, format!("{script}g(a === b, a?.b);\n"), script_samples),
            (Language::Jsx, format!("{script}g(a === b, a?.b);\n"), script_samples),
            (Language::TypeScript, format!("{script}g(a === b, a?.b);\n"), script_samples),
            (Language::Tsx, format!("{script}g(a === b, a?.b);\n"), script_samples),
            (
                Language::Java,
                format!("class A {{ boolean f(int a, int b, boolean on) {{ {body} }} }}\n"),
                c_samples,
            ),
            (
                Language::CSharp,
                format!("class A {{ bool F(int a, int b, bool on) {{ {body} }} }}\n"),
                c_samples,
            ),
            (Language::C, format!("bool f(int a, int b, bool on) {{ {body} }}\n"), c_samples),
            (Language::Cpp, format!("bool f(int a, int b, bool on) {{ {body} }}\n"), c_samples),
            (
                Language::Ruby,
                "def f(a, b, on)\n  t = a - 7\n  t += b\n  if !on && a < 10\n    t = b & 3\n  end\n  g(:name, b&.c)\n  return true\nend\n".to_string(),
                &[
                    ("UOR", "!on", "on"),
                    ("SDL", "t += b", "nil"),
                    ("RVR", "return true", "return false"),
                    ("RNR", "&.", "."),
                    ("RSM", ":name", "\"name\""),
                ],
            ),
            (
                Language::Php,
                "<?php function f($a, $b, $on) { $t = $a - 7; $t += $b; if (!$on && $a < 10) { $t = $b & 3; } return true; }\n".to_string(),
                &[
                    ("UOR", "!$on", "$on"),
                    ("SDL", "$t += $b;", ";"),
                    ("RVR", "return true;", "return false;"),
                ],
            ),
            (
                Language::Bash,
                "f() {\n  t=$(( a - 7 ))\n  (( t += b ))\n  if [[ $1 == a && $2 -lt 10 ]]; then\n    t=$(( b & 3 ))\n  fi\n  if (( t < 5 )); then\n    ! g\n  fi\n  return 1\n}\n".to_string(),
                &[
                    ("ROR", "-lt", "-ge"),
                    ("UOR", "! g", "g"),
                    ("SDL", "! g", ":"),
                    ("RVR", "return 1", "return 0"),
                ],
            ),
        ];

        for (language, source, samples) in &cases {
            let result = parse_code(source.as_bytes(), *language);
            assert!(!result.root_node().has_error(), "{language:?}: {source}");
            let mut with_mutants = Vec::new();
            for operator in full_registry().into_operators() {
                let name = operator.name();
                let is_supported = operator.supports_language(*language);
                let generator = crate::analyzers::mutation::MutantGenerator::new(vec![operator]);
                let mutants = generator.generate_from_parse_result(&result);
                assert_eq!(!mutants.is_empty(), is_supported, "{language:?} {name}");
                if !is_supported {
                    continue;
                }
                with_mutants.push(name);
                let own: Vec<&Sample> = samples.iter().filter(|sample| sample.0 == name).collect();
                let common = COMMON
                    .iter()
                    .filter(|sample| sample.0 == name && own.is_empty());
                let expected: Vec<&Sample> = own.iter().copied().chain(common).collect();
                assert!(!expected.is_empty(), "{language:?} {name} has no sample");
                for (_, original, replacement) in expected {
                    let found = mutants.iter().any(|mutant| {
                        mutant.original == *original && mutant.replacement == *replacement
                    });
                    let all: Vec<_> = mutants
                        .iter()
                        .map(|mutant| (&mutant.original, &mutant.replacement))
                        .collect();
                    assert!(
                        found,
                        "{language:?} {name}: {original} to {replacement}: {all:?}"
                    );
                }
            }
            assert!(with_mutants.len() >= 10, "{language:?}: {with_mutants:?}");
        }
        assert_eq!(full_registry().operators().len(), 21);
    }
}
