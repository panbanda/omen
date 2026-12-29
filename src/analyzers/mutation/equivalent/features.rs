//! Feature extraction for mutant equivalence detection.
//!
//! Extracts features from mutants that can be used to determine if they
//! are likely equivalent (i.e., cannot be killed by any test).

use crate::core::Language;
use crate::parser::ParseResult;

use super::super::Mutant;

/// Features extracted from a mutant for equivalence analysis.
#[derive(Debug, Clone, Default)]
pub struct MutantFeatures {
    /// The mutation operator type (e.g., "CRR", "ROR", "AOR").
    pub operator_type: String,
    /// Whether the mutant is in dead/unreachable code.
    pub in_dead_code: bool,
    /// Whether the mutant is in a logging/debug statement.
    pub in_logging: bool,
    /// Whether the mutation affects a return value.
    pub affects_return: bool,
    /// Change in code complexity (positive = more complex).
    pub complexity_delta: i32,
    /// Depth of the mutated node in the AST.
    pub ast_depth: u32,
    /// Number of sibling nodes at the same level.
    pub sibling_count: u32,
}

impl MutantFeatures {
    /// Extract features from a mutant using its parse context.
    pub fn extract(mutant: &Mutant, parse_result: &ParseResult) -> Self {
        let root = parse_result.root_node();

        // Find the node at the mutant's byte range
        let (start_byte, _end_byte) = mutant.byte_range;
        let node = root.descendant_for_byte_range(start_byte, start_byte + 1);

        let (ast_depth, sibling_count, in_dead_code, in_logging, affects_return) = match node {
            Some(n) => {
                let depth = calculate_depth(&n);
                let siblings = calculate_siblings(&n);
                let dead = is_in_dead_code(&n, parse_result.language);
                let logging =
                    is_in_logging_statement(&n, &parse_result.source, parse_result.language);
                let returns = affects_return_value(&n);
                (depth, siblings, dead, logging, returns)
            }
            None => (0, 0, false, false, false),
        };

        let complexity_delta = calculate_complexity_delta(&mutant.original, &mutant.replacement);

        Self {
            operator_type: mutant.operator.clone(),
            in_dead_code,
            in_logging,
            affects_return,
            complexity_delta,
            ast_depth,
            sibling_count,
        }
    }
}

/// Calculate the depth of a node in the AST.
fn calculate_depth(node: &tree_sitter::Node<'_>) -> u32 {
    let mut depth = 0u32;
    let mut current = *node;
    while let Some(parent) = current.parent() {
        depth += 1;
        current = parent;
    }
    depth
}

/// Calculate the number of siblings a node has.
fn calculate_siblings(node: &tree_sitter::Node<'_>) -> u32 {
    match node.parent() {
        Some(parent) => parent.child_count().saturating_sub(1),
        None => 0,
    }
}

/// Check if a node is in dead/unreachable code.
fn is_in_dead_code(node: &tree_sitter::Node<'_>, lang: Language) -> bool {
    let mut current = *node;

    while let Some(parent) = current.parent() {
        let parent_kind = parent.kind();

        // Check for return statement - code after return is dead
        if is_after_return(&current, &parent, lang) {
            return true;
        }

        // Check for dead branches (if false, while false, etc.)
        if is_in_dead_branch(&current, &parent, lang) {
            return true;
        }

        // Check for unreachable code markers
        if is_unreachable_marker(parent_kind, lang) {
            return true;
        }

        current = parent;
    }

    false
}

/// Check if node is after a return statement in the same block. A jump can
/// reach a label after the statement, and code before the statement can use a
/// declaration after it.
fn is_after_return(
    node: &tree_sitter::Node<'_>,
    parent: &tree_sitter::Node<'_>,
    lang: Language,
) -> bool {
    let block_kinds = get_block_kinds(lang);
    if !block_kinds.contains(&parent.kind()) {
        return false;
    }

    let mut found_return = false;
    for child in parent.children(&mut parent.walk()) {
        let kind = child.kind();
        if kind.contains("label") {
            found_return = false;
        }
        if child == *node {
            let is_declaration = kind.contains("function") || kind.ends_with("_item");
            return found_return && !is_declaration;
        }
        // In Rust, `return x;` is an expression with a semicolon.
        let statement = match child.child(0) {
            Some(inner) if kind == "expression_statement" => inner,
            _ => child,
        };
        found_return |= is_return_statement(statement.kind(), lang);
    }

    false
}

/// Check if node is the part of a branch that does not execute. The condition
/// and the `else` part execute.
fn is_in_dead_branch(
    node: &tree_sitter::Node<'_>,
    parent: &tree_sitter::Node<'_>,
    lang: Language,
) -> bool {
    let is_false = |condition: tree_sitter::Node<'_>| {
        matches!(condition.kind(), "false" | "False")
            || (condition.kind() == "boolean_literal"
                && condition
                    .child(0)
                    .is_some_and(|child| child.kind() == "false"))
    };
    is_conditional_kind(parent.kind(), lang)
        && parent
            .child_by_field_name("condition")
            .is_some_and(is_false)
        && ["consequence", "body"]
            .iter()
            .any(|field| parent.child_by_field_name(field) == Some(*node))
}

fn is_conditional_kind(kind: &str, _lang: Language) -> bool {
    matches!(
        kind,
        "if_statement" | "if_expression" | "while_statement" | "while_expression"
    )
}

fn is_return_statement(kind: &str, _lang: Language) -> bool {
    matches!(kind, "return_statement" | "return_expression" | "return")
}

fn get_block_kinds(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Rust => &["block"],
        Language::Go => &["statement_list"],
        Language::Python => &["block"],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => {
            &["statement_block"]
        }
        Language::Java | Language::CSharp => &["block"],
        Language::C | Language::Cpp => &["compound_statement"],
        Language::Ruby => &["body_statement", "then"],
        Language::Php => &["compound_statement"],
        // The grammar has a `return` as a command.
        Language::Bash => &[],
    }
}

fn is_unreachable_marker(kind: &str, _lang: Language) -> bool {
    matches!(kind, "unreachable" | "panic" | "todo")
}

/// Check if a node is inside a logging statement.
fn is_in_logging_statement(node: &tree_sitter::Node<'_>, source: &[u8], lang: Language) -> bool {
    let mut current = *node;

    while let Some(parent) = current.parent() {
        if is_logging_call(&parent, source, lang) {
            return true;
        }
        current = parent;
    }

    false
}

/// Check if a node is a logging function call.
fn is_logging_call(node: &tree_sitter::Node<'_>, source: &[u8], lang: Language) -> bool {
    let call_kinds = get_call_kinds(lang);
    if !call_kinds.contains(&node.kind()) {
        return false;
    }

    // Get the function name being called
    let callee = get_callee_name(node, source, lang);
    if let Some(name) = callee {
        return is_logging_function(&name, lang);
    }

    false
}

fn get_call_kinds(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Rust => &["call_expression", "macro_invocation"],
        Language::Go => &["call_expression"],
        Language::Python => &["call"],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => {
            &["call_expression"]
        }
        Language::Java | Language::CSharp => &["method_invocation", "invocation_expression"],
        Language::C | Language::Cpp => &["call_expression"],
        Language::Ruby => &["call"],
        Language::Php => &["function_call_expression", "member_call_expression"],
        Language::Bash => &["command"],
    }
}

/// The name of the function that a call names, with its receiver.
fn get_callee_name(node: &tree_sitter::Node<'_>, source: &[u8], _lang: Language) -> Option<String> {
    let text = |field: &str| {
        let part = node.child_by_field_name(field)?;
        part.utf8_text(source).ok().map(str::to_string)
    };
    // The grammars of Java, Ruby, and PHP split a method call.
    let receiver = text("object").or_else(|| text("receiver"));
    let name = text("macro")
        .or_else(|| text("function"))
        .or_else(|| text("name"))
        .or_else(|| text("method"))?;
    Some(match receiver {
        Some(receiver) => format!("{receiver}.{name}"),
        None => name,
    })
}

/// Check if a function writes to a log or to the terminal, from its name. The
/// name has the receiver, for example `self.logger.info`. A function that
/// gives its argument back, such as `dbg!`, or that stops the program is not
/// a logging function.
fn is_logging_function(name: &str, lang: Language) -> bool {
    let segments: Vec<&str> = name
        .split(['.', ':', '>', '?', '$'])
        .map(|segment| segment.trim_matches('-'))
        .filter(|segment| !segment.is_empty())
        .collect();
    let Some((&function, receivers)) = segments.split_last() else {
        return false;
    };

    // For example `log.Printf`, `tracing::info`, and `LOGGER.warn`.
    if let Some(receiver) = receivers.last() {
        let is_logger = words(receiver).iter().any(|word| {
            matches!(
                word.as_str(),
                "log" | "logger" | "logging" | "slog" | "tracing" | "console"
            )
        });
        let function = words(function);
        let writes = function.first().is_some_and(|word| {
            matches!(
                word.as_str(),
                "log"
                    | "debug"
                    | "trace"
                    | "info"
                    | "warn"
                    | "warning"
                    | "error"
                    | "print"
                    | "println"
                    | "printf"
            )
        });
        if is_logger && writes {
            return true;
        }
    }

    // Language-specific patterns
    match lang {
        Language::Rust => {
            matches!(
                name,
                "println"
                    | "print"
                    | "eprintln"
                    | "eprint"
                    | "trace"
                    | "debug"
                    | "info"
                    | "warn"
                    | "error"
            )
        }
        Language::Go => matches!(name, "fmt.Println" | "fmt.Printf" | "fmt.Print"),
        Language::Python => matches!(name, "print" | "pprint" | "logging"),
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => {
            matches!(name, "console" | "log")
        }
        Language::Java => name.starts_with("System.out.") || name.starts_with("System.err."),
        Language::C | Language::Cpp => matches!(name, "printf" | "puts" | "perror"),
        Language::CSharp => name.starts_with("Console.Write"),
        Language::Ruby => matches!(name, "puts" | "print"),
        Language::Php => matches!(name, "error_log" | "var_dump"),
        Language::Bash => false,
    }
}

/// The words of an identifier, in lowercase.
fn words(identifier: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut previous_is_lowercase = false;
    for part in identifier.split(|character: char| !character.is_alphanumeric()) {
        let mut is_start = true;
        for character in part.chars() {
            if is_start || (character.is_uppercase() && previous_is_lowercase) {
                words.push(String::new());
            }
            if let Some(word) = words.last_mut() {
                word.extend(character.to_lowercase());
            }
            is_start = false;
            previous_is_lowercase = character.is_lowercase();
        }
    }
    words
}

/// Check if mutation affects a return value.
fn affects_return_value(node: &tree_sitter::Node<'_>) -> bool {
    let mut current = *node;

    while let Some(parent) = current.parent() {
        let kind = parent.kind();
        if matches!(kind, "return_statement" | "return_expression" | "return") {
            return true;
        }
        // In Rust, the last expression in a block is implicitly returned
        if kind == "block" {
            if let Some(last_child) = parent.child(parent.child_count().saturating_sub(2)) {
                if last_child.start_byte() <= current.start_byte()
                    && current.end_byte() <= last_child.end_byte()
                {
                    // Check if this block is a function body
                    if let Some(grandparent) = parent.parent() {
                        if matches!(
                            grandparent.kind(),
                            "function_item" | "function_definition" | "closure_expression"
                        ) {
                            return true;
                        }
                    }
                }
            }
        }
        current = parent;
    }

    false
}

/// Calculate complexity delta between original and replacement.
fn calculate_complexity_delta(original: &str, replacement: &str) -> i32 {
    let orig_complexity = estimate_complexity(original);
    let repl_complexity = estimate_complexity(replacement);
    repl_complexity - orig_complexity
}

/// Estimate complexity of a code snippet.
fn estimate_complexity(code: &str) -> i32 {
    let mut complexity = 0i32;

    // More operators = more complex
    complexity += code.matches("&&").count() as i32;
    complexity += code.matches("||").count() as i32;
    complexity += code.matches("?").count() as i32;

    // Nesting indicators
    complexity += code.matches('(').count() as i32;

    complexity
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;
    use std::path::Path;

    fn parse_rust(code: &str) -> ParseResult {
        let parser = Parser::new();
        parser
            .parse(code.as_bytes(), Language::Rust, Path::new("test.rs"))
            .unwrap()
    }

    fn parse_js(code: &str) -> ParseResult {
        let parser = Parser::new();
        parser
            .parse(code.as_bytes(), Language::JavaScript, Path::new("test.js"))
            .unwrap()
    }

    fn parse_python(code: &str) -> ParseResult {
        let parser = Parser::new();
        parser
            .parse(code.as_bytes(), Language::Python, Path::new("test.py"))
            .unwrap()
    }

    fn create_mutant(
        operator: &str,
        original: &str,
        replacement: &str,
        byte_range: (usize, usize),
    ) -> Mutant {
        Mutant::new(
            "test-1",
            "test.rs",
            operator,
            1,
            1,
            original,
            replacement,
            "test mutation",
            byte_range,
        )
    }

    #[test]
    fn test_extract_basic_features() {
        let code = "fn main() { let x = 42; }";
        let result = parse_rust(code);
        let mutant = create_mutant("CRR", "42", "0", (20, 22));

        let features = MutantFeatures::extract(&mutant, &result);

        assert_eq!(features.operator_type, "CRR");
        assert!(!features.in_dead_code);
        assert!(!features.in_logging);
    }

    #[test]
    fn test_extract_features_in_logging_rust() {
        let code = r#"fn main() { println!("value: {}", 42); }"#;
        let result = parse_rust(code);
        // The 42 is inside the println! macro
        let mutant = create_mutant("CRR", "42", "0", (34, 36));

        let features = MutantFeatures::extract(&mutant, &result);

        assert!(features.in_logging);
    }

    #[test]
    fn test_extract_features_in_logging_js() {
        let code = "function foo() { console.log(42); }";
        let result = parse_js(code);
        let mutant = create_mutant("CRR", "42", "0", (29, 31));

        let features = MutantFeatures::extract(&mutant, &result);

        assert!(features.in_logging);
    }

    #[test]
    fn test_extract_features_in_logging_python() {
        let code = "def foo():\n    print(42)";
        let result = parse_python(code);
        let mutant = create_mutant("CRR", "42", "0", (21, 23));

        let features = MutantFeatures::extract(&mutant, &result);

        assert!(features.in_logging);
    }

    #[test]
    fn test_extract_features_not_in_logging() {
        let code = "fn main() { let x = calculate(42); }";
        let result = parse_rust(code);
        let mutant = create_mutant("CRR", "42", "0", (30, 32));

        let features = MutantFeatures::extract(&mutant, &result);

        assert!(!features.in_logging);
    }

    #[test]
    fn test_extract_features_affects_return() {
        let code = "fn get_value() -> i32 { 42 }";
        let result = parse_rust(code);
        let mutant = create_mutant("CRR", "42", "0", (24, 26));

        let features = MutantFeatures::extract(&mutant, &result);

        assert!(features.affects_return);
    }

    #[test]
    fn test_extract_features_explicit_return() {
        let code = "fn get_value() -> i32 { return 42; }";
        let result = parse_rust(code);
        let mutant = create_mutant("CRR", "42", "0", (31, 33));

        let features = MutantFeatures::extract(&mutant, &result);

        assert!(features.affects_return);
    }

    #[test]
    fn test_complexity_delta_simple() {
        let mutant = create_mutant("AOR", "+", "-", (10, 11));
        let code = "fn add(a: i32, b: i32) -> i32 { a + b }";
        let result = parse_rust(code);

        let features = MutantFeatures::extract(&mutant, &result);

        // Simple operator swap has no complexity change
        assert_eq!(features.complexity_delta, 0);
    }

    #[test]
    fn test_complexity_delta_increase() {
        // Replacing simple with complex
        let delta = calculate_complexity_delta("x", "x && y");
        assert!(delta > 0);
    }

    #[test]
    fn test_complexity_delta_decrease() {
        // Replacing complex with simple
        let delta = calculate_complexity_delta("x && y || z", "x");
        assert!(delta < 0);
    }

    #[test]
    fn test_ast_depth_calculation() {
        let code = "fn main() { if true { let x = 42; } }";
        let result = parse_rust(code);
        // 42 is nested inside: source_file > function_item > block > if_expression > block > let_declaration > integer_literal
        let mutant = create_mutant("CRR", "42", "0", (30, 32));

        let features = MutantFeatures::extract(&mutant, &result);

        // Should have significant depth due to nesting
        assert!(features.ast_depth > 3);
    }

    #[test]
    fn test_sibling_count() {
        let code = "fn main() { let a = 1; let b = 2; let c = 3; }";
        let result = parse_rust(code);
        let mutant = create_mutant("CRR", "2", "0", (31, 32));

        let features = MutantFeatures::extract(&mutant, &result);

        // The integer literal has siblings in its parent context
        assert!(features.sibling_count > 0);
    }

    #[test]
    fn test_is_logging_function_rust() {
        assert!(is_logging_function("println", Language::Rust));
        assert!(is_logging_function("eprintln", Language::Rust));
        assert!(is_logging_function("tracing::info", Language::Rust));
        // `dbg!` gives its argument back, thus a change has an effect.
        assert!(!is_logging_function("dbg", Language::Rust));
        assert!(!is_logging_function("calculate", Language::Rust));
    }

    #[test]
    fn test_is_logging_function_js() {
        assert!(is_logging_function("console.log", Language::JavaScript));
        assert!(is_logging_function("console", Language::JavaScript));
        assert!(is_logging_function("log", Language::JavaScript));
        assert!(!is_logging_function("fetch", Language::JavaScript));
    }

    #[test]
    fn test_is_logging_function_python() {
        assert!(is_logging_function("print", Language::Python));
        assert!(is_logging_function("logging", Language::Python));
        assert!(!is_logging_function("calculate", Language::Python));
    }

    /// The features at `text`, which occurs one time in `code`.
    fn features_at(code: &str, language: Language, text: &str) -> MutantFeatures {
        let result = Parser::new()
            .parse(code.as_bytes(), language, Path::new("code"))
            .unwrap();
        assert_eq!(code.matches(text).count(), 1, "{code}");
        let start = code.find(text).unwrap();
        let mutant = create_mutant("CRR", text, "0", (start, start + text.len()));
        MutantFeatures::extract(&mutant, &result)
    }

    #[test]
    fn test_a_logging_call_in_each_language() {
        for (language, logging, other) in [
            (
                Language::Go,
                "package a\nfunc f() { log.Printf(\"%d\", 42) }",
                "package a\nfunc f() { errors.New(42) }",
            ),
            (
                Language::Rust,
                "fn f() { tracing::warn!(\"{}\", 42); }",
                "fn f() { login(42); }",
            ),
            (
                Language::Python,
                "self.logger.info('a', 42)",
                "math.log(42)",
            ),
            (Language::JavaScript, "console.error(42)", "Math.log(42)"),
            (
                Language::TypeScript,
                "this.logger.debug(42)",
                "api.getInfo(42)",
            ),
            (Language::Jsx, "console.log(42)", "dialog.show(42)"),
            (Language::Tsx, "console.log(42)", "catalog.print(42)"),
            (
                Language::Java,
                "class A { void f() { LOG.info(42); } }",
                "class A { void f() { blog.post(42); } }",
            ),
            (
                Language::CSharp,
                "class A { void F() { _logger.LogInformation(42); } }",
                "class A { void F() { Info(42); } }",
            ),
            (
                Language::C,
                "void f() { printf(\"%d\", 42); }",
                "void f() { error(42); }",
            ),
            (
                Language::Cpp,
                "void f() { logger->info(42); }",
                "void f() { std::log(42); }",
            ),
            (
                Language::Ruby,
                "Rails.logger.warn(42)",
                "request_log.push(42)",
            ),
            (
                Language::Php,
                "<?php $this->logger->error(42);",
                "<?php log(42);",
            ),
        ] {
            assert!(features_at(logging, language, "42").in_logging, "{logging}");
            assert!(!features_at(other, language, "42").in_logging, "{other}");
        }
        // The output of `echo` is the result of a Bash function.
        assert!(!features_at("echo 42", Language::Bash, "42").in_logging);
    }

    #[test]
    fn test_only_code_that_does_not_run_is_dead_code() {
        for (language, code, dead) in [
            (
                Language::Go,
                "package a\nfunc f() int { return 1; return 42 }",
                true,
            ),
            (Language::Rust, "fn f() { return 1; g(42); }", true),
            (
                Language::Python,
                "def f():\n    return 1\n    g(42)\n",
                true,
            ),
            (
                Language::JavaScript,
                "function f() { return 1; g(42); }",
                true,
            ),
            (Language::Jsx, "function f() { return 1; g(42); }", true),
            (
                Language::TypeScript,
                "function f() { return 1; g(42); }",
                true,
            ),
            (Language::Tsx, "function f() { return 1; g(42); }", true),
            (
                Language::Java,
                "class A { int f() { return 1; g(42); } }",
                true,
            ),
            (
                Language::CSharp,
                "class A { int F() { return 1; G(42); } }",
                true,
            ),
            (Language::C, "int f() { return 1; g(42); }", true),
            (Language::Cpp, "int f() { return 1; g(42); }", true),
            (Language::Ruby, "def f\n  return 1\n  g(42)\nend\n", true),
            (
                Language::Php,
                "<?php function f() { return 1; g(42); }",
                true,
            ),
            // A `return` in a shorter block, and code before a `return`.
            (
                Language::Go,
                "package a\nfunc f() int { if x { return 1 }; return 42 }",
                false,
            ),
            (
                Language::Rust,
                "fn f() { if x { return 1; } g(42); }",
                false,
            ),
            (
                Language::JavaScript,
                "function f() { g(42); return 1; }",
                false,
            ),
            (
                Language::Ruby,
                "def f\n  return 1 if x\n  g(42)\nend\n",
                false,
            ),
            (Language::Bash, "f() {\n  return 1\n  g 42\n}\n", false),
            // A declaration and a label after a `return`.
            (
                Language::JavaScript,
                "function f() { return g(); function g() { return 42; } }",
                false,
            ),
            (
                Language::C,
                "int f() { goto end; return 1; end: return 42; }",
                false,
            ),
            // A branch that does not execute.
            (Language::Rust, "fn f() { if false { g(42); } }", true),
            (
                Language::Rust,
                "fn f() { if false { g(1); } else { g(42); } }",
                false,
            ),
            (Language::Python, "if False:\n    g(42)\n", true),
        ] {
            assert_eq!(
                features_at(code, language, "42").in_dead_code,
                dead,
                "{code}"
            );
        }
        assert!(!features_at("fn f() { while false {} }", Language::Rust, "false").in_dead_code);
    }

    #[test]
    fn test_default_features() {
        let features = MutantFeatures::default();

        assert!(features.operator_type.is_empty());
        assert!(!features.in_dead_code);
        assert!(!features.in_logging);
        assert!(!features.affects_return);
        assert_eq!(features.complexity_delta, 0);
        assert_eq!(features.ast_depth, 0);
        assert_eq!(features.sibling_count, 0);
    }
}
