//! SDL (Statement Deletion) mutation operator.
//!
//! This operator deletes or skips statements:
//! - Delete entire statements (assignments, function calls, expressions)
//! - Skip control flow statements (if, while, for bodies)
//! - Replace statement with empty block or comment equivalent
//!
//! Kill probability estimate: ~65-75%
//! Statement deletion mutations are typically well-caught by tests because
//! removing a statement often causes observable changes in program behavior.
//! However, dead code and logging statements may survive.

use crate::core::Language;
use crate::parser::ParseResult;

use super::super::operator::MutationOperator;
use super::super::Mutant;
use super::{mutant_from_node, mutant_from_nodes, walk_and_collect_mutants};

/// SDL (Statement Deletion) operator.
///
/// Generates mutations by deleting statements or replacing them with no-ops.
pub struct StatementOperator;

impl MutationOperator for StatementOperator {
    fn name(&self) -> &'static str {
        "SDL"
    }

    fn description(&self) -> &'static str {
        "Statement Deletion - removes or skips statements"
    }

    fn generate_mutants(&self, result: &ParseResult, mutant_id_prefix: &str) -> Vec<Mutant> {
        let statement_types = get_statement_node_types(result.language);
        let control_flow_types = get_control_flow_node_types(result.language);
        let mut counter = 0;
        walk_and_collect_mutants(result, |node| {
            let kind = node.kind();
            let mut mutants = Vec::new();

            if statement_types.contains(&kind) && is_statement_position(&node, result.language) {
                if let Ok(text) = node.utf8_text(&result.source) {
                    if is_deletable_statement(text, result.language) {
                        counter += 1;
                        let id = format!("{}-{}", mutant_id_prefix, counter);
                        let replacement = get_empty_replacement(result.language);

                        mutants.push(mutant_from_node(
                            id,
                            result.path.clone(),
                            self.name(),
                            &node,
                            text,
                            replacement.clone(),
                            format!("Delete statement: {}", truncate_description(text)),
                        ));
                    }
                }
            }

            if control_flow_types.contains(&kind) {
                if let Some((first, last)) = find_control_flow_body(&node, result.language) {
                    let body = &result.source[first.start_byte()..last.end_byte()];
                    if let Ok(body_text) = std::str::from_utf8(body) {
                        counter += 1;
                        let id = format!("{}-{}", mutant_id_prefix, counter);
                        let replacement = get_empty_block_replacement(result.language);

                        mutants.push(mutant_from_nodes(
                            id,
                            result.path.clone(),
                            self.name(),
                            (&first, &last),
                            body_text,
                            replacement,
                            format!("Skip {} body", kind),
                        ));
                    }
                }
            }

            mutants
        })
    }

    fn supports_language(&self, _lang: Language) -> bool {
        true
    }
}

/// Get node types that represent deletable statements.
pub(super) fn get_statement_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Rust => &["expression_statement", "let_declaration"],
        Language::Go => &[
            "expression_statement",
            "short_var_declaration",
            "assignment_statement",
            "inc_statement",
            "dec_statement",
        ],
        Language::Python | Language::Php => &["expression_statement"],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => &[
            "expression_statement",
            "variable_declaration",
            "lexical_declaration",
        ],
        Language::Java => &["expression_statement", "local_variable_declaration"],
        Language::CSharp => &["expression_statement", "local_declaration_statement"],
        Language::C | Language::Cpp => &["expression_statement", "declaration"],
        Language::Ruby => &["assignment", "operator_assignment", "call"],
        Language::Bash => &["command", "variable_assignment", "declaration_command"],
    }
}

/// Get the parents in which one of these nodes is a statement. An empty list
/// is for a language in which the node is always a statement.
pub(super) fn get_statement_parent_types(lang: Language) -> &'static [&'static str] {
    match lang {
        // An item macro has the same node type as an expression statement.
        Language::Rust => &["block"],
        // The clauses of `if`, `for`, and `switch` have the same node types.
        Language::Go => &["statement_list"],
        // The clauses of `for` have the same node types.
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => &[
            "program",
            "statement_block",
            "switch_case",
            "switch_default",
            "if_statement",
            "else_clause",
            "while_statement",
            "for_statement",
            "for_in_statement",
        ],
        Language::Java => &[
            "block",
            "constructor_body",
            "switch_block_statement_group",
            "if_statement",
            "while_statement",
            "for_statement",
            "enhanced_for_statement",
        ],
        // A declaration is not a statement in a namespace or in a file.
        Language::C | Language::Cpp => &[
            "compound_statement",
            "case_statement",
            "if_statement",
            "else_clause",
            "while_statement",
            "for_statement",
        ],
        // The grammar has no node type for a statement.
        Language::Ruby => &[
            "program",
            "body_statement",
            "block_body",
            "then",
            "else",
            "do",
            "begin",
            "ensure",
        ],
        // An assignment can be the environment of a command.
        Language::Bash => &[
            "program",
            "compound_statement",
            "subshell",
            "do_group",
            "if_statement",
            "elif_clause",
            "else_clause",
            "case_item",
            "list",
            "redirected_statement",
        ],
        Language::Python | Language::Php | Language::CSharp => &[],
    }
}

/// Check if a node with a statement type is in the position of a statement.
fn is_statement_position(node: &tree_sitter::Node, lang: Language) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    let parents = get_statement_parent_types(lang);
    if !parents.is_empty() && !parents.contains(&parent.kind()) {
        return false;
    }
    // The init clause of `for` is not a statement.
    if parent.child_by_field_name("initializer") == Some(*node)
        || parent.child_by_field_name("init") == Some(*node)
        || parent.child_by_field_name("condition") == Some(*node)
    {
        return false;
    }
    // A statement that is only a string is a docstring or a directive.
    let is_string = node.kind() == "expression_statement"
        && node.named_child_count() == 1
        && node
            .named_child(0)
            .is_some_and(|child| child.kind() == "string");
    !is_string
}

/// Get node types for control flow statements.
pub(super) fn get_control_flow_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Rust => &[
            "if_expression",
            "while_expression",
            "for_expression",
            "loop_expression",
        ],
        Language::Go => &["if_statement", "for_statement"],
        Language::Python => &["if_statement", "while_statement", "for_statement"],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => &[
            "if_statement",
            "while_statement",
            "for_statement",
            "for_in_statement",
        ],
        Language::Java => &[
            "if_statement",
            "while_statement",
            "for_statement",
            "enhanced_for_statement",
        ],
        Language::CSharp | Language::Php => &[
            "if_statement",
            "while_statement",
            "for_statement",
            "foreach_statement",
        ],
        Language::C => &["if_statement", "while_statement", "for_statement"],
        Language::Cpp => &[
            "if_statement",
            "while_statement",
            "for_statement",
            "for_range_loop",
        ],
        Language::Ruby => &["if", "unless", "while", "until", "for"],
        Language::Bash => &[
            "if_statement",
            "while_statement",
            "for_statement",
            "c_style_for_statement",
        ],
    }
}

/// Find the first node and the last node of the body of a control flow
/// statement. An empty body gives `None`.
fn find_control_flow_body<'a>(
    node: &tree_sitter::Node<'a>,
    lang: Language,
) -> Option<(tree_sitter::Node<'a>, tree_sitter::Node<'a>)> {
    let body = node
        .child_by_field_name("body")
        .or_else(|| node.child_by_field_name("consequence"));
    match lang {
        // The `then` and `do` nodes can contain the words `then`, `do`, and `end`.
        Language::Ruby | Language::Bash => {
            let is_word = |child: &tree_sitter::Node| !child.is_named();
            let statements: Vec<_> = match body {
                Some(body) => body
                    .children(&mut body.walk())
                    .filter(|child| !is_word(child))
                    .collect(),
                // The grammar of Bash has no node for the first branch of `if`.
                None => node
                    .children(&mut node.walk())
                    .skip_while(|child| child.kind() != "then")
                    .skip(1)
                    .take_while(|child| {
                        !matches!(child.kind(), "elif_clause" | "else_clause" | "fi")
                    })
                    .filter(|child| !is_word(child))
                    .collect(),
            };
            Some((*statements.first()?, *statements.last()?))
        }
        _ => {
            let body = body?;
            let is_empty = body.kind() != "expression_statement"
                && body.child(0).is_some_and(|child| child.kind() == "{")
                && body.named_child_count() == 0;
            (!is_empty).then_some((body, body))
        }
    }
}

/// Check if a statement is deletable (not a control structure itself).
fn is_deletable_statement(text: &str, lang: Language) -> bool {
    let text = text.trim();

    // Skip empty statements
    if text.is_empty() || text == ";" || text == "{}" {
        return false;
    }

    // Skip single-line comments
    if text.starts_with("//") || text.starts_with("#") {
        return false;
    }

    // Skip statements that are just blocks
    if text.starts_with('{') && text.ends_with('}') && text.len() < 5 {
        return false;
    }

    // Language-specific filters
    match lang {
        Language::Python => {
            // Skip pass statements and docstrings
            text != "pass" && !text.starts_with("\"\"\"") && !text.starts_with("'''")
        }
        Language::Rust => {
            // Skip unsafe blocks and attribute macros by themselves
            !text.starts_with("unsafe") && !text.starts_with("#[")
        }
        _ => true,
    }
}

/// Get the empty replacement for a statement (language-specific).
fn get_empty_replacement(lang: Language) -> String {
    match lang {
        Language::Python => "pass".to_string(),
        Language::Rust => "{}".to_string(),
        Language::Go => "{}".to_string(),
        Language::Ruby => "nil".to_string(),
        Language::Bash => ":".to_string(),
        _ => ";".to_string(),
    }
}

/// Get the empty block replacement for control flow bodies.
fn get_empty_block_replacement(lang: Language) -> String {
    match lang {
        Language::Python => "pass".to_string(),
        Language::Rust => "{ }".to_string(),
        Language::Go => "{ }".to_string(),
        Language::Ruby => "nil".to_string(),
        Language::Bash => ":".to_string(),
        _ => "{ }".to_string(),
    }
}

/// Truncate a description for display.
fn truncate_description(text: &str) -> String {
    let text = text.trim().replace('\n', " ");
    if text.len() > 40 {
        let end = text.floor_char_boundary(37);
        format!("{}...", &text[..end])
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::test_utils::parse_code;
    #[test]
    fn test_statement_operator_name() {
        let op = StatementOperator;
        assert_eq!(op.name(), "SDL");
    }

    #[test]
    fn test_statement_operator_description() {
        let op = StatementOperator;
        assert!(op.description().contains("Statement Deletion"));
    }

    #[test]
    fn test_statement_operator_supports_all_languages() {
        let op = StatementOperator;
        assert!(op.supports_language(Language::Rust));
        assert!(op.supports_language(Language::Go));
        assert!(op.supports_language(Language::Python));
        assert!(op.supports_language(Language::JavaScript));
        assert!(op.supports_language(Language::Java));
        assert!(op.supports_language(Language::CSharp));
        assert!(op.supports_language(Language::C));
        assert!(op.supports_language(Language::Cpp));
        assert!(op.supports_language(Language::Ruby));
        assert!(op.supports_language(Language::Php));
    }

    #[test]
    fn test_generate_mutants_rust_expression_statement() {
        let code = b"fn main() { println!(\"hello\"); }";
        let result = parse_code(code, Language::Rust);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        // Should find the println statement
        assert!(!mutants.is_empty());
        assert!(mutants.iter().any(|m| m.original.contains("println")));
    }

    #[test]
    fn test_generate_mutants_rust_let_declaration() {
        let code = b"fn main() { let x = 42; }";
        let result = parse_code(code, Language::Rust);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        // Should find the let declaration
        let let_mutants: Vec<_> = mutants
            .iter()
            .filter(|m| m.original.contains("let"))
            .collect();
        assert!(!let_mutants.is_empty());
    }

    #[test]
    fn test_generate_mutants_rust_if_body() {
        let code = b"fn main() { if true { do_something(); } }";
        let result = parse_code(code, Language::Rust);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        // Should find mutation for the if body
        let body_mutants: Vec<_> = mutants
            .iter()
            .filter(|m| m.description.contains("Skip if"))
            .collect();
        assert!(!body_mutants.is_empty());
    }

    #[test]
    fn test_generate_mutants_go_assignment() {
        let code = b"package main\n\nfunc main() { x := 10\n x = 20 }";
        let result = parse_code(code, Language::Go);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        // Should find assignments
        assert!(!mutants.is_empty());
    }

    #[test]
    fn test_generate_mutants_python_assignment() {
        let code = b"x = 42\ny = x + 1";
        let result = parse_code(code, Language::Python);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        // Should find assignments, replacement should be 'pass'
        assert!(!mutants.is_empty());
        assert!(mutants.iter().all(|m| m.replacement == "pass"));
    }

    #[test]
    fn test_generate_mutants_js_expression() {
        let code = b"function foo() { console.log('test'); }";
        let result = parse_code(code, Language::JavaScript);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        // Should find the console.log statement
        assert!(!mutants.is_empty());
    }

    #[test]
    fn test_generate_mutants_java_statement() {
        let code = b"class Foo { void bar() { System.out.println(\"test\"); } }";
        let result = parse_code(code, Language::Java);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        // Should find the println statement
        let println_mutants: Vec<_> = mutants
            .iter()
            .filter(|m| m.original.contains("System.out"))
            .collect();
        assert!(!println_mutants.is_empty());
    }

    #[test]
    fn test_is_deletable_statement_filters_empty() {
        assert!(!is_deletable_statement("", Language::Rust));
        assert!(!is_deletable_statement(";", Language::Rust));
        assert!(!is_deletable_statement("{}", Language::Rust));
    }

    #[test]
    fn test_is_deletable_statement_filters_comments() {
        assert!(!is_deletable_statement("// comment", Language::Rust));
        assert!(!is_deletable_statement("# comment", Language::Python));
    }

    #[test]
    fn test_is_deletable_statement_filters_pass() {
        assert!(!is_deletable_statement("pass", Language::Python));
    }

    #[test]
    fn test_get_empty_replacement_by_language() {
        assert_eq!(get_empty_replacement(Language::Python), "pass");
        assert_eq!(get_empty_replacement(Language::Rust), "{}");
        assert_eq!(get_empty_replacement(Language::Go), "{}");
        assert_eq!(get_empty_replacement(Language::JavaScript), ";");
        assert_eq!(get_empty_replacement(Language::Ruby), "nil");
        assert_eq!(get_empty_replacement(Language::Bash), ":");
    }

    #[test]
    fn test_get_empty_block_replacement_by_language() {
        assert_eq!(get_empty_block_replacement(Language::Python), "pass");
        assert_eq!(get_empty_block_replacement(Language::Rust), "{ }");
        assert_eq!(get_empty_block_replacement(Language::Go), "{ }");
    }

    #[test]
    fn test_truncate_description_short() {
        let result = truncate_description("short text");
        assert_eq!(result, "short text");
    }

    #[test]
    fn test_truncate_description_long() {
        let long_text =
            "this is a very long statement that should be truncated for display purposes";
        let result = truncate_description(long_text);
        assert!(result.len() <= 43);
        assert!(result.ends_with("..."));
    }

    #[test]
    fn test_truncate_description_multibyte_utf8() {
        // 37 ASCII + a 3-byte CJK char at the truncation boundary
        let mut text = "a".repeat(37);
        text.push('\u{4e16}'); // 3 bytes
        text.push_str("extra");
        let result = truncate_description(&text);
        assert!(result.ends_with("..."));
    }

    #[test]
    fn test_mutant_byte_range_correct() {
        let code = b"fn main() { let x = 42; }";
        let result = parse_code(code, Language::Rust);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        for mutant in &mutants {
            let (start, end) = mutant.byte_range;
            assert!(start < end);
            assert!(end <= code.len());
        }
    }

    #[test]
    fn test_mutant_positions_are_one_indexed() {
        let code = b"fn main() {\n    let x = 42;\n}";
        let result = parse_code(code, Language::Rust);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        for mutant in &mutants {
            assert!(mutant.line >= 1);
            assert!(mutant.column >= 1);
        }
    }

    #[test]
    fn test_control_flow_while_body() {
        let code = b"fn main() { while x > 0 { x -= 1; } }";
        let result = parse_code(code, Language::Rust);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        let while_mutants: Vec<_> = mutants
            .iter()
            .filter(|m| m.description.contains("Skip while"))
            .collect();
        assert!(!while_mutants.is_empty());
    }

    #[test]
    fn test_control_flow_for_body() {
        let code = b"fn main() { for i in 0..10 { println!(\"{}\", i); } }";
        let result = parse_code(code, Language::Rust);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        let for_mutants: Vec<_> = mutants
            .iter()
            .filter(|m| m.description.contains("Skip for"))
            .collect();
        assert!(!for_mutants.is_empty());
    }

    #[test]
    fn test_multiple_statements_generate_multiple_mutants() {
        let code = b"fn main() {\n    let a = 1;\n    let b = 2;\n    let c = 3;\n}";
        let result = parse_code(code, Language::Rust);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        // Should generate at least one mutant per let statement
        let let_mutants: Vec<_> = mutants
            .iter()
            .filter(|m| m.original.contains("let"))
            .collect();
        assert!(let_mutants.len() >= 3);
    }

    #[test]
    fn test_mutant_ids_are_unique() {
        let code = b"fn main() {\n    let a = 1;\n    let b = 2;\n}";
        let result = parse_code(code, Language::Rust);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        let ids: Vec<_> = mutants.iter().map(|m| &m.id).collect();
        let unique_ids: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(ids.len(), unique_ids.len());
    }

    #[test]
    fn test_operator_field_is_sdl() {
        let code = b"fn main() { let x = 1; }";
        let result = parse_code(code, Language::Rust);
        let op = StatementOperator;

        let mutants = op.generate_mutants(&result, "test");

        for mutant in &mutants {
            assert_eq!(mutant.operator, "SDL");
        }
    }
}
