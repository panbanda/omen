//! RVR (Return Value Replacement) mutation operator.
//!
//! This operator replaces return values with alternative values:
//! - `return x` -> `return 0`, `return 1`, `return -1`
//! - `return true` -> `return false`, vice versa
//! - `return Some(x)` -> `return None` (Rust)
//! - `return Ok(x)` -> `return Err(Default::default())` (Rust)
//! - `return nil` -> `return errors.New("mutant")` (Go)
//! - `return null` -> `return ""` (Java/C#/PHP)
//!
//! In a Go return with more than one value, each mutant replaces one value.
//!
//! Kill probability estimate: ~70-85%
//! Return value mutations are highly effective because they directly affect
//! function outputs. Tests that verify return values will catch these mutations.
//! Lower kill rates occur with unused return values or void-like functions.

use crate::core::Language;
use crate::parser::ParseResult;

use super::super::operator::MutationOperator;
use super::super::Mutant;
use super::{mutant_from_node, walk_and_collect_mutants};

/// RVR (Return Value Replacement) operator.
///
/// Generates mutations by replacing return values with boundary cases.
pub struct ReturnValueOperator;

impl MutationOperator for ReturnValueOperator {
    fn name(&self) -> &'static str {
        "RVR"
    }

    fn description(&self) -> &'static str {
        "Return Value Replacement - replaces return values with boundary cases"
    }

    fn generate_mutants(&self, result: &ParseResult, mutant_id_prefix: &str) -> Vec<Mutant> {
        let return_types = get_return_node_types(result.language);
        let mut counter = 0;
        walk_and_collect_mutants(result, |node| {
            if !return_types.contains(&node.kind()) {
                return Vec::new();
            }
            let text = match node.utf8_text(&result.source) {
                Ok(t) => t,
                Err(_) => return Vec::new(),
            };
            let replacements = match result.language {
                Language::Bash if !is_bash_return(&node, &result.source) => Vec::new(),
                Language::Go => generate_go_return_replacements(&node, text, &result.source),
                _ => generate_return_replacements(text, result.language),
            };
            replacements
                .into_iter()
                .map(|replacement| {
                    counter += 1;
                    let id = format!("{}-{}", mutant_id_prefix, counter);
                    mutant_from_node(
                        id,
                        result.path.clone(),
                        self.name(),
                        &node,
                        text,
                        replacement.clone(),
                        format!("Replace return with {}", truncate_replacement(&replacement)),
                    )
                })
                .collect()
        })
    }

    fn supports_language(&self, _lang: Language) -> bool {
        true
    }
}

/// Get node types for return statements.
pub(super) fn get_return_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Rust => &["return_expression"],
        Language::Go => &["return_statement"],
        Language::Python => &["return_statement"],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => {
            &["return_statement"]
        }
        Language::Java => &["return_statement"],
        Language::CSharp => &["return_statement"],
        Language::C | Language::Cpp => &["return_statement"],
        Language::Ruby => &["return"],
        Language::Php => &["return_statement"],
        Language::Bash => &["command"],
    }
}

/// Check if a Bash command is `return`.
fn is_bash_return(node: &tree_sitter::Node, source: &[u8]) -> bool {
    node.child_by_field_name("name")
        .and_then(|name| name.utf8_text(source).ok())
        == Some("return")
}

/// Generate replacements for a Go return. Each replacement of a return with
/// more than one value changes one value and keeps the other values.
fn generate_go_return_replacements(
    node: &tree_sitter::Node,
    text: &str,
    source: &[u8],
) -> Vec<String> {
    let values = node
        .named_child(0)
        .filter(|list| list.named_child_count() > 1);
    let Some(values) = values else {
        return generate_return_replacements(text, Language::Go);
    };
    let start = node.start_byte();
    let mut replacements = Vec::new();
    for value in values.named_children(&mut values.walk()) {
        let Ok(value_text) = value.utf8_text(source) else {
            continue;
        };
        let before = &text[..value.start_byte() - start];
        let after = &text[value.end_byte() - start..];
        for changed in generate_return_replacements(&format!("return {value_text}"), Language::Go) {
            let changed = changed.trim_start_matches("return ");
            replacements.push(format!("{before}{changed}{after}"));
        }
    }
    replacements
}

/// Generate replacement values for a return statement.
fn generate_return_replacements(text: &str, lang: Language) -> Vec<String> {
    let text = text.trim();

    // Generate replacements based on the return value type
    let replacements = match extract_return_value(text, lang) {
        None => generate_empty_return_replacements(lang),
        Some(value) if lang == Language::Bash => generate_bash_replacements(value),
        Some(value) if is_boolean_value(value, lang) => {
            generate_boolean_replacements(value, text, lang)
        }
        Some(value) if is_numeric_value(value) => generate_numeric_replacements(value, text, lang),
        Some(value) if is_null_value(value, lang) && lang != Language::Rust => {
            generate_null_replacements(value, text, lang)
        }
        Some(value) if is_string_value(value) && has_string_quotes(value, lang) => {
            generate_string_replacements(value, text)
        }
        Some(value) => {
            let constructors = match lang {
                Language::Rust => generate_rust_option_result_replacements(value, text),
                _ => Vec::new(),
            };
            if constructors.is_empty() {
                generate_default_replacements(text, lang)
            } else {
                constructors
            }
        }
    };

    // Keep the end of the statement as it is in the source.
    let end = if text.ends_with(';') { ";" } else { "" };
    replacements
        .into_iter()
        .map(|replacement| format!("{}{}", replacement.trim_end_matches(';'), end))
        .collect()
}

/// Extract the return value from a return statement.
fn extract_return_value(text: &str, _lang: Language) -> Option<&str> {
    let rest = text.trim().strip_prefix("return")?;
    if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let value = rest.trim_end_matches(';').trim();
    (!value.is_empty()).then_some(value)
}

/// Generate replacements for the exit status of a Bash function.
fn generate_bash_replacements(value: &str) -> Vec<String> {
    ["0", "1"]
        .into_iter()
        .filter(|status| *status != value)
        .map(|status| format!("return {status}"))
        .collect()
}

/// Check if a value is a boolean.
fn is_boolean_value(value: &str, lang: Language) -> bool {
    match lang {
        Language::Python => matches!(value, "True" | "False"),
        _ => matches!(value.to_lowercase().as_str(), "true" | "false"),
    }
}

/// Check if a value is numeric.
fn is_numeric_value(value: &str) -> bool {
    // Try parsing as integer or float
    value.parse::<i64>().is_ok() || value.parse::<f64>().is_ok()
}

/// Check if a value is null/nil.
fn is_null_value(value: &str, lang: Language) -> bool {
    match lang {
        Language::Go => value == "nil",
        Language::Python => value == "None",
        Language::Ruby => value == "nil",
        Language::Rust => value == "None" || value.starts_with("Err("),
        _ => matches!(value, "null" | "NULL" | "nullptr"),
    }
}

/// Check if a value is a string literal.
fn is_string_value(value: &str) -> bool {
    (value.starts_with('"') && value.ends_with('"'))
        || (value.starts_with('\'') && value.ends_with('\''))
        || (value.starts_with('`') && value.ends_with('`'))
}

/// Check if the quotes of a value make a string, and not a character.
fn has_string_quotes(value: &str, lang: Language) -> bool {
    match lang {
        Language::Rust
        | Language::Go
        | Language::Java
        | Language::CSharp
        | Language::C
        | Language::Cpp => !value.starts_with('\''),
        _ => true,
    }
}

/// Generate boolean replacements.
fn generate_boolean_replacements(value: &str, original: &str, lang: Language) -> Vec<String> {
    let mut replacements = Vec::new();

    let (true_val, false_val) = match lang {
        Language::Python => ("True", "False"),
        _ => ("true", "false"),
    };

    if value.to_lowercase() == "true" {
        replacements.push(original.replace(value, false_val));
    } else {
        replacements.push(original.replace(value, true_val));
    }

    replacements
}

/// Generate numeric replacements.
fn generate_numeric_replacements(value: &str, original: &str, lang: Language) -> Vec<String> {
    let mut replacements = Vec::new();

    if let Ok(n) = value.parse::<i64>() {
        match n {
            0 => {
                replacements.push(original.replace(value, "1"));
                replacements.push(original.replace(value, "-1"));
            }
            1 => {
                replacements.push(original.replace(value, "0"));
                replacements.push(original.replace(value, "-1"));
            }
            -1 => {
                replacements.push(original.replace(value, "0"));
                replacements.push(original.replace(value, "1"));
            }
            _ => {
                replacements.push(original.replace(value, "0"));
                replacements.push(original.replace(value, "1"));
                replacements.push(original.replace(value, "-1"));
            }
        }
    } else if value.parse::<f64>().is_ok() {
        let zero = match lang {
            Language::Rust | Language::Go => "0.0",
            _ => "0",
        };
        let one = match lang {
            Language::Rust | Language::Go => "1.0",
            _ => "1",
        };
        replacements.push(original.replace(value, zero));
        replacements.push(original.replace(value, one));
    }

    replacements
}

/// Generate Rust-specific Option/Result replacements.
fn generate_rust_option_result_replacements(value: &str, original: &str) -> Vec<String> {
    let mut replacements = Vec::new();

    // Some(x) -> None
    if value.starts_with("Some(") {
        replacements.push(original.replace(value, "None"));
    }
    // None -> Some(Default::default())
    else if value == "None" {
        replacements.push(original.replace(value, "Some(Default::default())"));
    }
    // Ok(x) -> Err(Default::default())
    else if value.starts_with("Ok(") {
        replacements.push(original.replace(value, "Err(Default::default())"));
    }
    // Err(x) -> Ok(Default::default())
    else if value.starts_with("Err(") {
        replacements.push(original.replace(value, "Ok(Default::default())"));
    }

    replacements
}

/// Generate replacements for null/nil values.
fn generate_null_replacements(value: &str, original: &str, lang: Language) -> Vec<String> {
    let values: &[&str] = match lang {
        Language::Go => &["errors.New(\"mutant\")"],
        Language::Python | Language::Ruby | Language::Php => &["0", "\"\""],
        Language::Java | Language::CSharp => &["\"\""],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => {
            &["undefined", "{}"]
        }
        // `0` is the null pointer also.
        Language::C | Language::Cpp => &[],
        Language::Rust | Language::Bash => &[],
    };
    values
        .iter()
        .map(|new_value| original.replace(value, new_value))
        .collect()
}

/// Generate string replacements.
fn generate_string_replacements(value: &str, original: &str) -> Vec<String> {
    let is_empty = value.len() == 2;
    let new_value = if is_empty { "\"mutant\"" } else { "\"\"" };
    vec![original.replace(value, new_value)]
}

/// Generate default replacements for unknown types.
fn generate_default_replacements(original: &str, lang: Language) -> Vec<String> {
    let mut replacements = Vec::new();

    match lang {
        Language::Rust => {
            if original.len() > "return ".len() {
                replacements.push("return Default::default()".to_string());
            }
        }
        Language::Go => {
            // For Go, we can't easily determine the type, so provide common defaults
            replacements.push("return 0".to_string());
            replacements.push("return nil".to_string());
        }
        Language::Python => {
            replacements.push("return None".to_string());
            replacements.push("return 0".to_string());
        }
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => {
            replacements.push("return null".to_string());
            replacements.push("return undefined".to_string());
            replacements.push("return 0".to_string());
        }
        Language::Java | Language::CSharp => {
            replacements.push("return null;".to_string());
            replacements.push("return 0;".to_string());
        }
        Language::C | Language::Cpp => {
            replacements.push("return 0;".to_string());
        }
        Language::Ruby => {
            replacements.push("return nil".to_string());
            replacements.push("return 0".to_string());
        }
        Language::Php => {
            replacements.push("return null;".to_string());
            replacements.push("return 0;".to_string());
        }
        Language::Bash => {
            replacements.push("return 0".to_string());
            replacements.push("return 1".to_string());
        }
    }

    replacements
}

/// Generate replacements for empty returns.
fn generate_empty_return_replacements(lang: Language) -> Vec<String> {
    match lang {
        Language::Python | Language::Ruby | Language::Php => vec!["return 0".to_string()],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => {
            vec!["return null".to_string(), "return 0".to_string()]
        }
        Language::Bash => vec!["return 0".to_string(), "return 1".to_string()],
        // The function has no return value, or the values have names.
        Language::Rust
        | Language::Go
        | Language::Java
        | Language::CSharp
        | Language::C
        | Language::Cpp => Vec::new(),
    }
}

/// Truncate a replacement for display.
fn truncate_replacement(text: &str) -> String {
    let text = text.trim();
    if text.len() > 30 {
        let end = text.floor_char_boundary(27);
        format!("{}...", &text[..end])
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::test_utils::parse_code;
    #[test]
    fn test_return_value_operator_name() {
        let op = ReturnValueOperator;
        assert_eq!(op.name(), "RVR");
    }

    #[test]
    fn test_return_value_operator_description() {
        let op = ReturnValueOperator;
        assert!(op.description().contains("Return Value Replacement"));
    }

    #[test]
    fn test_return_value_operator_supports_all_languages() {
        let op = ReturnValueOperator;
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
    fn test_generate_mutants_rust_return_integer() {
        let code = b"fn foo() -> i32 { return 42; }";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        let replacements: Vec<String> = mutants.iter().map(|m| m.replacement.clone()).collect();
        assert_eq!(
            replacements,
            vec![
                "return 0".to_string(),
                "return 1".to_string(),
                "return -1".to_string(),
            ]
        );
    }

    #[test]
    fn test_generate_mutants_rust_return_bool() {
        let code = b"fn foo() -> bool { return true; }";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        let replacements: Vec<String> = mutants.iter().map(|m| m.replacement.clone()).collect();
        assert_eq!(replacements, vec!["return false".to_string()]);
    }

    #[test]
    fn test_generate_mutants_rust_return_option_some() {
        let code = b"fn foo() -> Option<i32> { return Some(42); }";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        let replacements: Vec<String> = mutants.iter().map(|m| m.replacement.clone()).collect();
        assert_eq!(replacements, vec!["return None".to_string()]);
    }

    #[test]
    fn test_generate_mutants_rust_return_option_none() {
        let code = b"fn foo() -> Option<i32> { return None; }";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        let replacements: Vec<String> = mutants.iter().map(|m| m.replacement.clone()).collect();
        assert_eq!(
            replacements,
            vec!["return Some(Default::default())".to_string()]
        );
    }

    #[test]
    fn test_generate_mutants_rust_return_result_ok() {
        let code = b"fn foo() -> Result<i32, String> { return Ok(42); }";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        let replacements: Vec<String> = mutants.iter().map(|m| m.replacement.clone()).collect();
        assert_eq!(
            replacements,
            vec!["return Err(Default::default())".to_string()]
        );
    }

    #[test]
    fn test_generate_mutants_rust_return_result_err() {
        let code = b"fn foo() -> Result<i32, String> { return Err(\"error\".to_string()); }";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        let replacements: Vec<String> = mutants.iter().map(|m| m.replacement.clone()).collect();
        assert_eq!(
            replacements,
            vec!["return Ok(Default::default())".to_string()]
        );
    }

    #[test]
    fn test_generate_mutants_python_return_true() {
        let code = b"def foo():\n    return True";
        let result = parse_code(code, Language::Python);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        let replacements: Vec<String> = mutants.iter().map(|m| m.replacement.clone()).collect();
        assert_eq!(replacements, vec!["return False".to_string()]);
    }

    #[test]
    fn test_generate_mutants_go_return_nil() {
        let code = b"package main\n\nfunc foo() error { return nil }";
        let result = parse_code(code, Language::Go);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        let replacements: Vec<String> = mutants.iter().map(|m| m.replacement.clone()).collect();
        assert_eq!(
            replacements,
            vec!["return errors.New(\"mutant\")".to_string()]
        );
    }

    #[test]
    fn test_generate_mutants_js_return_null() {
        let code = b"function foo() { return null; }";
        let result = parse_code(code, Language::JavaScript);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        let replacements: Vec<String> = mutants.iter().map(|m| m.replacement.clone()).collect();
        assert_eq!(
            replacements,
            vec!["return undefined;".to_string(), "return {};".to_string(),]
        );
    }

    #[test]
    fn test_extract_return_value() {
        assert_eq!(
            extract_return_value("return 42;", Language::Rust),
            Some("42")
        );
        assert_eq!(
            extract_return_value("return true", Language::Python),
            Some("true")
        );
        assert_eq!(extract_return_value("return;", Language::C), None);
        assert_eq!(extract_return_value("return", Language::Go), None);
    }

    #[test]
    fn test_is_boolean_value() {
        assert!(is_boolean_value("true", Language::Rust));
        assert!(is_boolean_value("false", Language::JavaScript));
        assert!(is_boolean_value("True", Language::Python));
        assert!(is_boolean_value("False", Language::Python));
        assert!(!is_boolean_value("1", Language::Rust));
    }

    #[test]
    fn test_is_numeric_value() {
        assert!(is_numeric_value("42"));
        assert!(is_numeric_value("-1"));
        assert!(is_numeric_value("3.14"));
        assert!(!is_numeric_value("true"));
        assert!(!is_numeric_value("hello"));
    }

    #[test]
    fn test_is_null_value() {
        assert!(is_null_value("nil", Language::Go));
        assert!(is_null_value("None", Language::Python));
        assert!(is_null_value("null", Language::Java));
        assert!(is_null_value("nullptr", Language::Cpp));
        assert!(!is_null_value("0", Language::C));
    }

    #[test]
    fn test_is_string_value() {
        assert!(is_string_value("\"hello\""));
        assert!(is_string_value("'hello'"));
        assert!(is_string_value("`hello`"));
        assert!(!is_string_value("hello"));
        assert!(!is_string_value("42"));
    }

    #[test]
    fn test_mutant_byte_range_correct() {
        let code = b"fn foo() -> i32 { return 42; }";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        for mutant in &mutants {
            let (start, end) = mutant.byte_range;
            assert!(start < end);
            assert!(end <= code.len());
        }
    }

    #[test]
    fn test_mutant_positions_are_one_indexed() {
        let code = b"fn foo() -> bool {\n    return true;\n}";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        for mutant in &mutants {
            assert!(mutant.line >= 1);
            assert!(mutant.column >= 1);
        }
    }

    #[test]
    fn test_mutant_ids_are_unique() {
        let code = b"fn foo() -> i32 { return 42; }\nfn bar() -> i32 { return 10; }";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        let ids: Vec<_> = mutants.iter().map(|m| &m.id).collect();
        let unique_ids: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(ids.len(), unique_ids.len());
    }

    #[test]
    fn test_operator_field_is_rvr() {
        let code = b"fn foo() -> i32 { return 1; }";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        for mutant in &mutants {
            assert_eq!(mutant.operator, "RVR");
        }
    }

    #[test]
    fn test_truncate_replacement_short() {
        let result = truncate_replacement("return 0");
        assert_eq!(result, "return 0");
    }

    #[test]
    fn test_truncate_replacement_long() {
        let long_text = "return Some(very_long_complex_expression_here)";
        let result = truncate_replacement(long_text);
        assert!(result.len() <= 33);
        assert!(result.ends_with("..."));
    }

    #[test]
    fn test_truncate_replacement_multibyte_utf8() {
        // 27 ASCII + a 4-byte emoji at the truncation boundary
        let mut text = "a".repeat(27);
        text.push('\u{1F600}'); // 4 bytes
        text.push_str("tail");
        let result = truncate_replacement(&text);
        assert!(result.ends_with("..."));
    }

    #[test]
    fn test_generate_return_replacements_zero() {
        let replacements = generate_return_replacements("return 0;", Language::Rust);
        assert_eq!(
            replacements,
            vec!["return 1;".to_string(), "return -1;".to_string()]
        );
    }

    #[test]
    fn rust_default_replacement_function_call() {
        let r = generate_default_replacements("return foo()", Language::Rust);
        assert_eq!(r, vec!["return Default::default()".to_string()]);
    }

    #[test]
    fn rust_default_replacement_short_value() {
        let r = generate_default_replacements("return x", Language::Rust);
        assert_eq!(r, vec!["return Default::default()".to_string()]);
    }

    #[test]
    fn rust_default_replacement_repeated_substring() {
        // Guards against a wrong fix that uses original.replace(value, ...),
        // which would replace both occurrences of the substring.
        let r = generate_default_replacements("return abcabc", Language::Rust);
        assert_eq!(r, vec!["return Default::default()".to_string()]);
    }

    #[test]
    fn test_java_return_statement() {
        let code = b"class Foo { int bar() { return 42; } }";
        let result = parse_code(code, Language::Java);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        assert!(!mutants.is_empty());
    }

    #[test]
    fn test_multiple_returns_generate_multiple_mutants() {
        let code = b"fn foo(x: bool) -> i32 {\n    if x { return 1; }\n    return 0;\n}";
        let result = parse_code(code, Language::Rust);
        let op = ReturnValueOperator;

        let mutants = op.generate_mutants(&result, "test");

        // Should have mutants for both return statements
        assert!(mutants.len() >= 2);
    }
}
