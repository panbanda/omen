//! Tree-sitter queries for various analyses.

use crate::core::Language;

/// Get decision point node types for cyclomatic complexity.
///
/// A `switch` or `match` with N branches has N outgoing edges, so it adds
/// N - 1 decision points. The table has the case kinds and not the `switch`
/// kinds. `is_default_branch` removes the default case of each one.
pub fn get_decision_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Go => &[
            "if_statement",
            "for_statement",
            "expression_case",
            "type_case",
            "communication_case",
        ],
        Language::Rust => &[
            "if_expression",
            "match_arm",
            "for_expression",
            // while_expression covers both `while cond` and `while let pat = expr`
            // in tree-sitter-rust 0.23+, which uses let_condition as a child node
            // rather than a separate while_let_expression node type.
            "while_expression",
            "loop_expression",
        ],
        Language::Python => &[
            "if_statement",
            "for_statement",
            "while_statement",
            "elif_clause",
            "except_clause",
            "case_clause",
            // Each `for` and each `if` of a comprehension. The guard of a
            // `case` is also an `if_clause`, see `is_guard_of_case`.
            "for_in_clause",
            "if_clause",
            "conditional_expression",
        ],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => &[
            "if_statement",
            "for_statement",
            "for_in_statement",
            "while_statement",
            "do_statement",
            "ternary_expression",
            "catch_clause",
            "switch_case",
        ],
        Language::Java => &[
            "if_statement",
            "for_statement",
            "enhanced_for_statement",
            "while_statement",
            "do_statement",
            "switch_label",
            "catch_clause",
            "ternary_expression",
        ],
        Language::CSharp => &[
            "if_statement",
            "for_statement",
            "foreach_statement",
            "while_statement",
            "do_statement",
            "switch_section",
            "switch_expression_arm",
            "catch_clause",
            "conditional_expression",
        ],
        Language::C => &[
            "if_statement",
            "for_statement",
            "while_statement",
            "do_statement",
            "case_statement",
            "conditional_expression",
            "seh_except_clause",
        ],
        Language::Cpp => &[
            "if_statement",
            "for_statement",
            "for_range_loop",
            "while_statement",
            "do_statement",
            "case_statement",
            "catch_clause",
            "seh_except_clause",
            "conditional_expression",
        ],
        Language::Ruby => &[
            "if",
            "unless",
            "while",
            "until",
            "for",
            "when",
            "in_clause",
            "rescue",
            "elsif",
            "conditional",
            "if_modifier",
            "unless_modifier",
            "while_modifier",
            "until_modifier",
            "rescue_modifier",
        ],
        Language::Php => &[
            "if_statement",
            "for_statement",
            "foreach_statement",
            "while_statement",
            "do_statement",
            "case_statement",
            "match_conditional_expression",
            "catch_clause",
            "else_if_clause",
            "conditional_expression",
        ],
        Language::Bash => &[
            "if_statement",
            "for_statement",
            "c_style_for_statement",
            "while_statement",
            "case_item",
            "elif_clause",
            "ternary_expression",
        ],
    }
}

/// Whether a case node of `get_decision_node_types` is the default branch of
/// its `switch` or `match`. The default branch adds no decision point.
pub fn is_default_branch(node: &tree_sitter::Node<'_>, source: &[u8], lang: Language) -> bool {
    let first_token = || node.child(0).map(|child| child.kind());
    let text = |child: tree_sitter::Node<'_>| child.utf8_text(source).unwrap_or("");
    match (lang, node.kind()) {
        (Language::C | Language::Cpp, "case_statement") | (Language::CSharp, "switch_section") => {
            first_token() == Some("default")
        }
        // The grammar has no rule for `case null, default`, and it reads the
        // keyword as an identifier. No Java name can be `default`.
        (Language::Java, "switch_label") => {
            first_token() == Some("default")
                || named_children_of_kind(node, "identifier")
                    .into_iter()
                    .any(|name| text(name) == "default")
        }
        // `_` or `var name` with no `when` matches each remaining value.
        (Language::CSharp, "switch_expression_arm") => {
            let guarded = !named_children_of_kind(node, "when_clause").is_empty();
            let catches_all = node.named_child(0).is_some_and(|pattern| {
                pattern.kind() == "discard"
                    || (pattern.kind() == "declaration_pattern"
                        && pattern
                            .child_by_field_name("type")
                            .is_some_and(|kind| kind.kind() == "implicit_type")
                        && pattern
                            .child_by_field_name("name")
                            .is_some_and(|name| name.kind() == "identifier"))
            });
            !guarded && catches_all
        }
        // A `match` is exhaustive, so the last arm is the default.
        (Language::Rust, "match_arm") => {
            let mut sibling = node.next_named_sibling();
            while let Some(next) = sibling {
                if next.kind() == "match_arm" {
                    return false;
                }
                sibling = next.next_named_sibling();
            }
            true
        }
        // `case _:` or a bare capture such as `case rest:`, with no guard. Two
        // patterns, as in `case _, _:`, are a sequence pattern.
        (Language::Python, "case_clause") => {
            let patterns = named_children_of_kind(node, "case_pattern");
            node.child_by_field_name("guard").is_none()
                && patterns.len() == 1
                && (text(patterns[0]) == "_" || is_bare_capture(patterns[0]))
        }
        (Language::Bash, "case_item") => {
            let mut cursor = node.walk();
            let values: Vec<_> = node.children_by_field_name("value", &mut cursor).collect();
            values.iter().any(|value| text(*value) == "*")
        }
        _ => false,
    }
}

/// Whether the node is the short ternary `a ?: b` of C, C++, or PHP. It has
/// no middle operand.
pub fn is_short_ternary(node: &tree_sitter::Node<'_>, lang: Language) -> bool {
    let middle = match lang {
        Language::C | Language::Cpp => "consequence",
        Language::Php => "body",
        _ => return false,
    };
    node.kind() == "conditional_expression" && node.child_by_field_name(middle).is_none()
}

/// Whether a Python case pattern is one name, which captures any value.
/// A dotted name such as `Color.RED` is a value pattern.
fn is_bare_capture(pattern: tree_sitter::Node<'_>) -> bool {
    pattern.named_child_count() == 1
        && pattern
            .named_child(0)
            .is_some_and(|name| name.kind() == "dotted_name" && name.named_child_count() == 1)
}

fn named_children_of_kind<'tree>(
    node: &tree_sitter::Node<'tree>,
    kind: &str,
) -> Vec<tree_sitter::Node<'tree>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| child.kind() == kind)
        .collect()
}

/// Get nesting node types for cognitive complexity.
///
/// Each kind adds 1 plus the nesting, and raises the nesting level of its
/// children. The ternary kinds include the short ternary `a ?: b` of C, C++,
/// and PHP. The walk does not count it, see `is_short_ternary`.
pub fn get_nesting_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Ruby => &[
            "if",
            "unless",
            "while",
            "until",
            "for",
            "case",
            "case_match",
            "rescue",
            "conditional",
            "if_modifier",
            "unless_modifier",
            "while_modifier",
            "until_modifier",
            "rescue_modifier",
        ],
        Language::Go => &[
            "if_statement",
            "for_statement",
            "select_statement",
            "type_switch_statement",
            "expression_switch_statement",
        ],
        Language::Python => &[
            "if_statement",
            "for_statement",
            "while_statement",
            "except_clause",
            "match_statement",
            "conditional_expression",
        ],
        Language::Rust => &[
            "if_expression",
            "match_expression",
            "for_expression",
            "while_expression",
            "loop_expression",
        ],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => &[
            "if_statement",
            "for_statement",
            "for_in_statement",
            "while_statement",
            "do_statement",
            "switch_statement",
            "catch_clause",
            "ternary_expression",
        ],
        Language::Java => &[
            "if_statement",
            "for_statement",
            "enhanced_for_statement",
            "while_statement",
            "do_statement",
            "switch_expression",
            "catch_clause",
            "ternary_expression",
        ],
        Language::CSharp => &[
            "if_statement",
            "for_statement",
            "foreach_statement",
            "while_statement",
            "do_statement",
            "switch_statement",
            "switch_expression",
            "catch_clause",
            "conditional_expression",
        ],
        Language::C => &[
            "if_statement",
            "for_statement",
            "while_statement",
            "do_statement",
            "switch_statement",
            "conditional_expression",
            "seh_except_clause",
        ],
        Language::Cpp => &[
            "if_statement",
            "for_statement",
            "for_range_loop",
            "while_statement",
            "do_statement",
            "switch_statement",
            "catch_clause",
            "seh_except_clause",
            "conditional_expression",
        ],
        Language::Php => &[
            "if_statement",
            "for_statement",
            "foreach_statement",
            "while_statement",
            "do_statement",
            "switch_statement",
            "match_expression",
            "catch_clause",
            "conditional_expression",
        ],
        Language::Bash => &[
            "if_statement",
            "for_statement",
            "c_style_for_statement",
            "while_statement",
            "case_statement",
            "ternary_expression",
        ],
    }
}

/// Get flat (non-nesting) node types for cognitive complexity.
///
/// Per SonarSource cognitive complexity spec, these constructs add +1 to complexity
/// but do NOT increment the nesting level. This includes:
/// - else/elif/elseif clauses (already inside a nesting if)
/// - `goto`, and `break` or `continue` to a label (see `is_jump_without_label`)
///
/// Reference: https://www.sonarsource.com/docs/CognitiveComplexity.pdf
pub fn get_flat_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        // Ruby, Python, C#, C, and C++ have no `break` or `continue` to a label.
        Language::Ruby => &["elsif", "else"],
        Language::Python => &["else_clause", "elif_clause"],
        // Go keeps the `else` body in the `alternative` field of `if_statement`.
        Language::Go => &["break_statement", "continue_statement", "goto_statement"],
        Language::Rust => &[
            "else_clause",
            // match_arm contributes to flat complexity (each arm is +1 like case)
            "break_expression",
            "continue_expression",
        ],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => {
            &["else_clause", "break_statement", "continue_statement"]
        }
        Language::Java => &["break_statement", "continue_statement"],
        Language::CSharp => &["goto_statement"],
        Language::C | Language::Cpp => &["else_clause", "goto_statement"],
        Language::Php => &[
            "else_clause",
            "else_if_clause",
            "break_statement",
            "continue_statement",
            "goto_statement",
        ],
        Language::Bash => &["elif_clause", "else_clause"],
    }
}

/// Get node kinds that introduce a nested function-like scope: named nested
/// functions/methods, closures, lambdas, and arrow functions.
///
/// The task context stops at these scopes when it reads the uses of one
/// function. The complexity analysis does not use this list: it reads
/// `parser::is_function_node` and `parser::is_anonymous_function`.
pub fn get_nested_scope_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Go => &["func_literal"],
        Language::Rust => &["function_item", "closure_expression"],
        Language::Python => &["function_definition", "lambda"],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => &[
            "function_declaration",
            "function_expression",
            "arrow_function",
            "method_definition",
            "generator_function",
            "generator_function_declaration",
        ],
        Language::Java => &[
            "method_declaration",
            "constructor_declaration",
            "lambda_expression",
        ],
        Language::CSharp => &[
            "method_declaration",
            "constructor_declaration",
            "lambda_expression",
            "local_function_statement",
            "anonymous_method_expression",
        ],
        Language::C => &[],
        Language::Cpp => &["lambda_expression"],
        // `block`/`do_block` are deliberately excluded: in Ruby, `items.each do |x|
        // ... end` and `items.each { |x| ... }` are ordinary call blocks, not
        // anonymous function definitions -- they share the enclosing method's
        // scope (they can even reassign local variables from that scope), so
        // control flow inside them is control flow of the enclosing method.
        // `lambda`/`->() {}` genuinely creates a new function scope and stays.
        Language::Ruby => &["method", "singleton_method", "lambda"],
        Language::Php => &[
            "function_definition",
            "method_declaration",
            "anonymous_function",
            "arrow_function",
        ],
        Language::Bash => &["function_definition"],
    }
}

/// Get class/struct node types.
pub fn get_class_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Go => &["type_declaration"],
        Language::Rust => &["struct_item", "enum_item", "impl_item"],
        Language::Python => &["class_definition"],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => {
            &["class_declaration", "class"]
        }
        Language::Java | Language::CSharp => &["class_declaration", "interface_declaration"],
        Language::C => &["struct_specifier"],
        Language::Cpp => &["class_specifier", "struct_specifier"],
        Language::Ruby => &["class", "module"],
        Language::Php => &[
            "class_declaration",
            "interface_declaration",
            "trait_declaration",
        ],
        Language::Bash => &[],
    }
}

/// Get node types for binary arithmetic/bitwise expressions.
///
/// Used by AOR and BOR mutation operators to find binary expression nodes.
pub fn get_binary_expression_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Rust => &["binary_expression"],
        Language::Go => &["binary_expression"],
        Language::Python => &["binary_operator"],
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => {
            &["binary_expression"]
        }
        Language::Java | Language::CSharp => &["binary_expression"],
        Language::C | Language::Cpp => &["binary_expression"],
        Language::Ruby => &["binary"],
        Language::Php => &["binary_expression"],
        Language::Bash => &["binary_expression"],
    }
}

/// Get node types for boolean/logical expressions.
///
/// Used by COR mutation operator. Differs from `get_binary_expression_types`
/// because Python uses `boolean_operator` for `and`/`or` rather than `binary_operator`,
/// and Bash uses `list` for commands that `&&` or `||` joins.
pub fn get_boolean_expression_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Python => &["boolean_operator"],
        Language::Bash => &["binary_expression", "list"],
        _ => get_binary_expression_types(lang),
    }
}

/// Get node types for the expressions whose `&&`, `||`, `and`, or `or` tokens
/// are decision points. The complexity counts the tokens, because a Rust
/// `let_chain` has one node for `a && b && c`.
///
/// A Bash `list` is `a && b` or `a || b` for two commands: the second command
/// runs only for one result of the first. The C# pattern `> 2 and < 4` has a kind
/// for each operator.
pub fn get_logical_expression_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Rust => &["binary_expression", "let_chain"],
        Language::Bash => &["binary_expression", "list"],
        Language::CSharp => &["binary_expression", "and_pattern", "or_pattern"],
        _ => get_boolean_expression_types(lang),
    }
}

/// Get node types for the parts of a function that the compiler evaluates: an
/// annotation or an attribute, and the C++ `noexcept(...)`, `requires`, and
/// `static_assert`. An operator in them is not a decision of the function.
pub fn get_constant_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Java => &["annotation"],
        Language::CSharp | Language::Php => &["attribute_list"],
        Language::Cpp => &[
            "attribute_declaration",
            "noexcept",
            "requires_clause",
            "static_assert_declaration",
        ],
        Language::Go
        | Language::Rust
        | Language::Python
        | Language::TypeScript
        | Language::JavaScript
        | Language::Tsx
        | Language::Jsx
        | Language::C
        | Language::Ruby
        | Language::Bash => &[],
    }
}

/// Whether the node is the guard of a Python `case`, which has the kind of
/// the `if` of a comprehension. A guard adds no decision point: the `case`
/// adds the one of its branch, as a guarded branch of a `switch` does.
pub fn is_guard_of_case(kind: &str, parent_kind: &str) -> bool {
    kind == "if_clause" && parent_kind == "case_clause"
}

/// Get node types for comparison/relational expressions.
///
/// Used by ROR and BVO mutation operators. Differs from `get_binary_expression_types`
/// because Python uses `comparison_operator` for `<`, `>`, `==`, etc.
pub fn get_comparison_expression_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Python => &["comparison_operator"],
        _ => get_binary_expression_types(lang),
    }
}

/// Check if a node type represents a logical operator.
pub fn is_logical_operator(node_type: &str) -> bool {
    matches!(node_type, "&&" | "||" | "and" | "or")
}

/// Get comment node types for a language.
///
/// Used by the `stubs` analyzer to extract comment text via the AST (rather
/// than string-matching whole files), so string/char literals containing
/// comment-like text never produce false positives.
pub fn get_comment_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Rust => &["line_comment", "block_comment"],
        Language::Java => &["line_comment", "block_comment"],
        Language::Go
        | Language::Python
        | Language::TypeScript
        | Language::JavaScript
        | Language::Tsx
        | Language::Jsx
        | Language::C
        | Language::Cpp
        | Language::Ruby
        | Language::Php
        | Language::Bash => &["comment"],
        // One node has all the `///` lines before a declaration.
        Language::CSharp => &["comment", "documentation_comment"],
    }
}

/// Get the operator from a binary expression.
/// Returns a borrowed string slice to avoid allocation.
pub fn get_operator<'a>(node: &tree_sitter::Node<'a>, source: &'a [u8]) -> Option<&'a str> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let kind = child.kind();
        if kind == "&&" || kind == "||" || kind == "and" || kind == "or" {
            return Some(kind);
        }
        if kind == "operator" {
            return child.utf8_text(source).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every language must have an explicit arm in get_nesting_node_types (no catch-all).
    #[test]
    fn test_nesting_node_types_per_language() {
        let all_languages = [
            Language::Go,
            Language::Rust,
            Language::Python,
            Language::TypeScript,
            Language::JavaScript,
            Language::Tsx,
            Language::Jsx,
            Language::Java,
            Language::CSharp,
            Language::C,
            Language::Cpp,
            Language::Ruby,
            Language::Php,
            Language::Bash,
        ];
        for lang in all_languages {
            let types = get_nesting_node_types(lang);
            assert!(!types.is_empty(), "{lang} should have nesting node types");
        }
    }

    /// Every language must have an explicit arm in get_flat_node_types (no catch-all).
    #[test]
    fn test_flat_node_types_per_language() {
        let all_languages = [
            Language::Go,
            Language::Rust,
            Language::Python,
            Language::TypeScript,
            Language::JavaScript,
            Language::Tsx,
            Language::Jsx,
            Language::Java,
            Language::CSharp,
            Language::C,
            Language::Cpp,
            Language::Ruby,
            Language::Php,
            Language::Bash,
        ];
        for lang in all_languages {
            let types = get_flat_node_types(lang);
            assert!(!types.is_empty(), "{lang} should have flat node types");
        }
    }

    #[test]
    fn test_nesting_types_language_specific() {
        // Rust uses _expression suffix, not _statement
        let rust_types = get_nesting_node_types(Language::Rust);
        assert!(rust_types.contains(&"if_expression"));
        assert!(!rust_types.contains(&"if_statement"));

        // Go uses _statement suffix
        let go_types = get_nesting_node_types(Language::Go);
        assert!(go_types.contains(&"if_statement"));
        assert!(go_types.contains(&"select_statement"));

        // Ruby uses bare keywords
        let ruby_types = get_nesting_node_types(Language::Ruby);
        assert!(ruby_types.contains(&"if"));
        assert!(ruby_types.contains(&"unless"));

        // C/C++ should include do_statement
        let c_types = get_nesting_node_types(Language::C);
        assert!(c_types.contains(&"do_statement"));

        // PHP should include foreach_statement
        let php_types = get_nesting_node_types(Language::Php);
        assert!(php_types.contains(&"foreach_statement"));
    }

    #[test]
    fn test_flat_types_language_specific() {
        // Rust uses break_expression / continue_expression, not _statement
        let rust_types = get_flat_node_types(Language::Rust);
        assert!(rust_types.contains(&"break_expression"));
        assert!(rust_types.contains(&"continue_expression"));
        assert!(!rust_types.contains(&"break_statement"));

        // The Go grammar has no `else_clause` kind. Go has jumps to a label.
        assert!(!get_flat_node_types(Language::Go).contains(&"else_clause"));
        assert!(get_flat_node_types(Language::Go).contains(&"goto_statement"));

        // Ruby has elsif. A `rescue` nests, as a `catch` does.
        let ruby_types = get_flat_node_types(Language::Ruby);
        assert!(ruby_types.contains(&"elsif"));
        assert!(get_nesting_node_types(Language::Ruby).contains(&"rescue"));

        // C/C++ should include goto_statement
        let c_types = get_flat_node_types(Language::C);
        assert!(c_types.contains(&"goto_statement"));

        // PHP should include else_if_clause
        let php_types = get_flat_node_types(Language::Php);
        assert!(php_types.contains(&"else_if_clause"));

        // Bash should have elif_clause
        let bash_types = get_flat_node_types(Language::Bash);
        assert!(bash_types.contains(&"elif_clause"));
    }

    #[test]
    fn test_comment_node_types_per_language() {
        let all_languages = [
            Language::Go,
            Language::Rust,
            Language::Python,
            Language::TypeScript,
            Language::JavaScript,
            Language::Tsx,
            Language::Jsx,
            Language::Java,
            Language::CSharp,
            Language::C,
            Language::Cpp,
            Language::Ruby,
            Language::Php,
            Language::Bash,
        ];
        for lang in all_languages {
            let types = get_comment_node_types(lang);
            assert!(!types.is_empty(), "{lang} should have comment node types");
        }

        // Rust and Java distinguish line vs block comments; everyone else uses "comment".
        assert_eq!(
            get_comment_node_types(Language::Rust),
            &["line_comment", "block_comment"]
        );
        assert_eq!(
            get_comment_node_types(Language::Java),
            &["line_comment", "block_comment"]
        );
        assert_eq!(get_comment_node_types(Language::Go), &["comment"]);
    }
}

/// SATD (Self-Admitted Technical Debt) comment markers.
pub mod satd {
    /// Design debt markers.
    pub const DESIGN: &[&str] = &["HACK", "KLUDGE", "SMELL", "WORKAROUND", "UGLY", "REFACTOR"];

    /// Defect debt markers.
    pub const DEFECT: &[&str] = &["BUG", "FIXME", "BROKEN", "FAILS", "ERROR"];

    /// Requirement debt markers.
    pub const REQUIREMENT: &[&str] = &["TODO", "FEAT", "IMPLEMENT", "NEED", "TBD"];

    /// Test debt markers.
    pub const TEST: &[&str] = &["FAILING", "SKIP", "DISABLED", "IGNORE", "PENDING"];

    /// Performance debt markers.
    pub const PERFORMANCE: &[&str] = &["SLOW", "OPTIMIZE", "PERF", "BOTTLENECK", "INEFFICIENT"];

    /// Security debt markers. Each one is debt only as a tag at the start of
    /// the comment, because the same words also explain code. omen:ignore
    pub const SECURITY: &[&str] = &["VULN", "UNSAFE", "XXX", "INSECURE"];

    /// Documentation debt markers.
    pub const DOCUMENTATION: &[&str] = &["DOC", "UNDOCUMENTED", "DOCUMENT", "NODOC", "UNDOC"];

    /// All marker categories with their severity weights.
    pub fn all_categories() -> &'static [(&'static str, &'static [&'static str], f64)] {
        &[
            ("security", SECURITY, 4.0),
            ("defect", DEFECT, 2.0),
            ("design", DESIGN, 1.0),
            ("performance", PERFORMANCE, 1.0),
            ("documentation", DOCUMENTATION, 0.5),
            ("requirement", REQUIREMENT, 0.25),
            ("test", TEST, 0.25),
        ]
    }
}
