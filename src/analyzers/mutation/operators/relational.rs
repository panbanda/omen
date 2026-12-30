//! ROR (Relational Operator Replacement) mutation operator.
//!
//! This operator replaces relational operators:
//! - < -> <=, >, >=, ==, !=
//! - <= -> <, >, >=, ==, !=
//! - > -> <, <=, >=, ==, !=
//! - >= -> <, <=, >, ==, !=
//! - == -> <, <=, >, >=, !=
//! - != -> <, <=, >, >=, ==
//!
//! In a Bash test, `-lt`, `-le`, `-gt`, `-ge`, `-eq`, and `-ne` replace each
//! other, and the string operators change to the opposite operator.

use crate::core::Language;
use crate::parser::queries::get_comparison_expression_types;
use crate::parser::ParseResult;

use super::super::operator::MutationOperator;
use super::super::Mutant;
use super::{generate_binary_operator_mutants, is_in_bash_test, operator_changes};

/// ROR (Relational Operator Replacement) operator.
pub struct RelationalOperator;

impl MutationOperator for RelationalOperator {
    fn name(&self) -> &'static str {
        "ROR"
    }

    fn description(&self) -> &'static str {
        "Relational Operator Replacement - replaces comparison operators"
    }

    fn generate_mutants(&self, result: &ParseResult, mutant_id_prefix: &str) -> Vec<Mutant> {
        let node_types = get_comparison_expression_types(result.language);
        generate_binary_operator_mutants(
            result,
            mutant_id_prefix,
            self.name(),
            node_types,
            |kind| match result.language {
                Language::Bash => is_relational_operator(kind) || is_bash_test_operator(kind),
                _ => is_relational_operator(kind),
            },
            |node, op| {
                let replacements = if result.language == Language::Bash && is_in_bash_test(node) {
                    get_bash_test_replacements(op)
                } else {
                    get_relational_replacements(op)
                };
                operator_changes(replacements)
            },
        )
    }

    fn supports_language(&self, _lang: Language) -> bool {
        true
    }
}

/// Check if a node kind is a relational operator.
fn is_relational_operator(kind: &str) -> bool {
    matches!(kind, "<" | ">" | "<=" | ">=" | "==" | "!=")
}

/// Check if a node kind can be a relational operator of a Bash test.
fn is_bash_test_operator(kind: &str) -> bool {
    matches!(kind, "test_operator" | "=")
}

/// Get replacement operators for a relational operator.
fn get_relational_replacements(op: &str) -> Vec<String> {
    const OPERATORS: [&str; 6] = ["<", "<=", ">", ">=", "==", "!="];
    if !OPERATORS.contains(&op) {
        return Vec::new();
    }
    super::replacements_excluding_self(&OPERATORS, op)
}

/// Get replacement operators for a relational operator in `[ ]` or `[[ ]]`.
fn get_bash_test_replacements(op: &str) -> Vec<String> {
    const NUMERIC: [&str; 6] = ["-lt", "-le", "-gt", "-ge", "-eq", "-ne"];
    match op {
        "=" | "==" => vec!["!=".to_string()],
        "!=" => vec!["=".to_string()],
        "<" => vec![">".to_string()],
        ">" => vec!["<".to_string()],
        _ if NUMERIC.contains(&op) => super::replacements_excluding_self(&NUMERIC, op),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::test_utils::parse_code;
    #[test]
    fn test_relational_operator_name() {
        let op = RelationalOperator;
        assert_eq!(op.name(), "ROR");
    }

    #[test]
    fn test_get_relational_replacements_less_than() {
        let replacements = get_relational_replacements("<");
        assert_eq!(replacements.len(), 5);
        assert!(!replacements.contains(&"<".to_string()));
        assert!(replacements.contains(&"<=".to_string()));
        assert!(replacements.contains(&">".to_string()));
        assert!(replacements.contains(&">=".to_string()));
        assert!(replacements.contains(&"==".to_string()));
        assert!(replacements.contains(&"!=".to_string()));
    }

    #[test]
    fn test_get_relational_replacements_equals() {
        let replacements = get_relational_replacements("==");
        assert_eq!(replacements.len(), 5);
        assert!(!replacements.contains(&"==".to_string()));
        assert!(replacements.contains(&"<".to_string()));
    }

    #[test]
    fn test_generate_mutants_rust_comparison() {
        let code = b"fn check(x: i32) -> bool { x < 10 }";
        let result = parse_code(code, Language::Rust);
        let op = RelationalOperator;

        let mutants = op.generate_mutants(&result, "test");

        // Should find mutations for <
        let lt_mutants: Vec<_> = mutants.iter().filter(|m| m.original == "<").collect();
        assert!(!lt_mutants.is_empty());
    }

    #[test]
    fn test_is_relational_operator() {
        assert!(is_relational_operator("<"));
        assert!(is_relational_operator("<="));
        assert!(is_relational_operator(">"));
        assert!(is_relational_operator(">="));
        assert!(is_relational_operator("=="));
        assert!(is_relational_operator("!="));
        assert!(!is_relational_operator("+"));
    }
}
