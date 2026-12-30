//! The node kinds of each language that omen can evaluate in a test.
//!
//! The tables are lists of what is known. A node that is in no list makes
//! the answer "not known": it can fail in a way that omen does not see.

use crate::core::Language;

/// What a node of the syntax tree means for the question "can this fail?".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// The node cannot fail. Its children can.
    Through,
    /// The node cannot fail, and no part of it runs.
    Skip,
    /// The node always fails when it runs.
    Fails,
    /// A call.
    Call,
    /// The language module looks at the node.
    Special,
    Unknown,
}

pub(super) fn is_ecma(language: Language) -> bool {
    matches!(
        language,
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx
    )
}

/// A language that finds the types before the program runs. A test in it can
/// be a test of the compiler.
pub(super) fn is_static(language: Language) -> bool {
    !matches!(
        language,
        Language::JavaScript
            | Language::Jsx
            | Language::Python
            | Language::Ruby
            | Language::Php
            | Language::Bash
    )
}

/// The kinds that more than one language has.
fn common(kind: &str) -> Option<Step> {
    Some(match kind {
        "identifier" => Step::Special,
        "parenthesized_expression"
        | "if_statement"
        | "else_clause"
        | "while_statement"
        | "return_statement"
        | "expression_statement"
        | "block"
        | "do_statement" => Step::Through,
        "binary_expression" | "unary_expression" => Step::Special,
        "break_statement" | "continue_statement" | "empty_statement" | "true" | "false"
        | "string_content" | "string_fragment" | "escape_sequence" => Step::Skip,
        _ => return None,
    })
}

pub(super) fn step(language: Language, kind: &str) -> Step {
    let own = match language {
        Language::Rust => rust(kind),
        Language::Python => python(kind),
        Language::Go => go(kind),
        Language::Java => java(kind),
        Language::CSharp => csharp(kind),
        Language::C | Language::Cpp => c(kind, language == Language::Cpp),
        Language::Ruby => ruby(kind),
        Language::Php => php(kind),
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx => ecma(kind),
        // Each command of a Bash test gives its exit status to the runner.
        Language::Bash => bash(kind),
    };
    own.or_else(|| (language != Language::Bash).then(|| common(kind)).flatten())
        .unwrap_or(Step::Unknown)
}

fn rust(kind: &str) -> Option<Step> {
    Some(match kind {
        "tuple_expression"
        | "array_expression"
        | "reference_expression"
        | "if_expression"
        | "loop_expression"
        | "while_expression"
        | "match_expression"
        | "match_block"
        | "assignment_expression"
        | "return_expression"
        | "break_expression"
        | "continue_expression"
        | "range_expression"
        | "type_cast_expression"
        | "await_expression"
        | "async_block"
        | "let_condition"
        | "let_chain"
        | "field_initializer_list"
        | "arguments" => Step::Through,
        "let_declaration"
        | "for_expression"
        | "compound_assignment_expr"
        | "closure_expression"
        | "field_expression"
        | "struct_expression"
        | "field_initializer"
        | "match_arm"
        | "macro_invocation" => Step::Special,
        "integer_literal"
        | "float_literal"
        | "string_literal"
        | "raw_string_literal"
        | "char_literal"
        | "boolean_literal"
        | "negative_literal"
        | "unit_expression"
        | "self"
        | "scoped_identifier"
        | "shorthand_field_initializer"
        | "field_identifier"
        | "type_identifier"
        | "primitive_type"
        | "reference_type"
        | "generic_type"
        | "scoped_type_identifier"
        | "tuple_type"
        | "array_type"
        | "pointer_type"
        | "function_type"
        | "unit_type"
        | "mutable_specifier"
        | "label" => Step::Skip,
        "try_expression" => Step::Fails,
        "call_expression" => Step::Call,
        _ => return None,
    })
}

fn python(kind: &str) -> Option<Step> {
    Some(match kind {
        "boolean_operator"
        | "not_operator"
        | "conditional_expression"
        | "elif_clause"
        | "try_statement"
        | "except_clause"
        | "finally_clause"
        | "list"
        | "tuple"
        | "set"
        | "dictionary"
        | "pair"
        | "expression_list"
        | "concatenated_string"
        | "argument_list" => Step::Through,
        "assignment"
        | "augmented_assignment"
        | "binary_operator"
        | "comparison_operator"
        | "unary_operator"
        | "attribute"
        | "keyword_argument"
        | "for_statement"
        | "lambda"
        | "string"
        | "assert_statement" => Step::Special,
        "integer" | "float" | "none" | "ellipsis" | "pass_statement" | "string_start"
        | "string_end" => Step::Skip,
        "raise_statement" => Step::Fails,
        "call" => Step::Call,
        _ => return None,
    })
}

fn go(kind: &str) -> Option<Step> {
    Some(match kind {
        "statement_list"
        | "short_var_declaration"
        | "var_declaration"
        | "var_spec_list"
        | "const_declaration"
        | "const_spec"
        | "assignment_statement"
        | "expression_list"
        | "for_statement"
        | "for_clause"
        | "inc_statement"
        | "dec_statement"
        | "literal_value"
        | "keyed_element"
        | "literal_element"
        | "expression_switch_statement"
        | "expression_case"
        | "default_case"
        | "argument_list" => Step::Through,
        "var_spec"
        | "func_literal"
        | "composite_literal"
        | "type_conversion_expression"
        | "range_clause" => Step::Special,
        "int_literal"
        | "float_literal"
        | "imaginary_literal"
        | "rune_literal"
        | "interpreted_string_literal"
        | "raw_string_literal"
        | "nil"
        | "iota"
        | "field_identifier"
        | "type_identifier"
        | "qualified_type"
        | "pointer_type"
        | "slice_type"
        | "array_type"
        | "map_type"
        | "function_type"
        | "interface_type"
        | "struct_type"
        | "channel_type"
        | "generic_type"
        | "label_name" => Step::Skip,
        "call_expression" => Step::Call,
        _ => return None,
    })
}

fn java(kind: &str) -> Option<Step> {
    Some(match kind {
        "local_variable_declaration"
        | "ternary_expression"
        | "for_statement"
        | "try_statement"
        | "finally_clause"
        | "argument_list"
        | "array_initializer" => Step::Through,
        "variable_declarator"
        | "assignment_expression"
        | "update_expression"
        | "lambda_expression"
        | "catch_clause"
        | "field_access"
        | "assert_statement" => Step::Special,
        "decimal_integer_literal"
        | "hex_integer_literal"
        | "octal_integer_literal"
        | "binary_integer_literal"
        | "decimal_floating_point_literal"
        | "hex_floating_point_literal"
        | "string_literal"
        | "character_literal"
        | "null_literal"
        | "class_literal"
        | "this"
        | "modifiers"
        | "integral_type"
        | "floating_point_type"
        | "boolean_type"
        | "void_type"
        | "type_identifier"
        | "generic_type"
        | "scoped_type_identifier"
        | "array_type"
        | "dimensions" => Step::Skip,
        "throw_statement" => Step::Fails,
        "method_invocation" | "object_creation_expression" => Step::Call,
        _ => return None,
    })
}

fn csharp(kind: &str) -> Option<Step> {
    Some(match kind {
        "local_declaration_statement"
        | "conditional_expression"
        | "for_statement"
        | "try_statement"
        | "finally_clause"
        | "arrow_expression_clause"
        | "await_expression"
        | "argument_list"
        | "argument" => Step::Through,
        "variable_declaration"
        | "variable_declarator"
        | "assignment_expression"
        | "prefix_unary_expression"
        | "postfix_unary_expression"
        | "interpolated_string_expression"
        | "lambda_expression"
        | "catch_clause"
        | "member_access_expression" => Step::Special,
        "integer_literal"
        | "real_literal"
        | "string_literal"
        | "verbatim_string_literal"
        | "raw_string_literal"
        | "character_literal"
        | "boolean_literal"
        | "null_literal"
        | "this"
        | "predefined_type"
        | "implicit_type"
        | "modifier" => Step::Skip,
        "throw_statement" | "throw_expression" => Step::Fails,
        "invocation_expression" | "object_creation_expression" => Step::Call,
        _ => return None,
    })
}

fn c(kind: &str, cpp: bool) -> Option<Step> {
    Some(match kind {
        "compound_statement"
        | "conditional_expression"
        | "condition_clause"
        | "for_statement"
        | "switch_statement"
        | "case_statement"
        | "comma_expression"
        | "initializer_list"
        | "argument_list" => Step::Through,
        "declaration"
        | "init_declarator"
        | "assignment_expression"
        | "update_expression"
        | "pointer_expression"
        | "cast_expression" => Step::Special,
        "number_literal"
        | "string_literal"
        | "raw_string_literal"
        | "concatenated_string"
        | "char_literal"
        | "null"
        | "sizeof_expression"
        | "primitive_type"
        | "sized_type_specifier"
        | "type_descriptor"
        | "type_qualifier"
        | "storage_class_specifier" => Step::Skip,
        "call_expression" => Step::Call,
        "throw_statement" if cpp => Step::Fails,
        "try_statement" if cpp => Step::Through,
        "catch_clause" | "lambda_expression" if cpp => Step::Special,
        "qualified_identifier" | "this" | "placeholder_type_specifier" if cpp => Step::Skip,
        _ => return None,
    })
}

fn ruby(kind: &str) -> Option<Step> {
    Some(match kind {
        "body_statement"
        | "block_body"
        | "conditional"
        | "if"
        | "unless"
        | "elsif"
        | "else"
        | "then"
        | "while"
        | "until"
        | "while_modifier"
        | "until_modifier"
        | "if_modifier"
        | "unless_modifier"
        | "do"
        | "begin"
        | "ensure"
        | "return"
        | "break"
        | "next"
        | "parenthesized_statements"
        | "array"
        | "hash"
        | "pair"
        | "argument_list" => Step::Through,
        "assignment"
        | "operator_assignment"
        | "binary"
        | "unary"
        | "string"
        | "do_block"
        | "lambda"
        | "rescue" => Step::Special,
        "constant" | "integer" | "float" | "simple_symbol" | "hash_key_symbol" | "nil" | "self"
        | "instance_variable" | "global_variable" | "character" | "block_parameters"
        | "string_array" | "symbol_array" => Step::Skip,
        "call" => Step::Call,
        _ => return None,
    })
}

fn php(kind: &str) -> Option<Step> {
    Some(match kind {
        "compound_statement"
        | "conditional_expression"
        | "else_if_clause"
        | "for_statement"
        | "try_statement"
        | "finally_clause"
        | "arguments"
        | "argument"
        | "array_creation_expression"
        | "array_element_initializer" => Step::Through,
        "assignment_expression"
        | "augmented_assignment_expression"
        | "update_expression"
        | "unary_op_expression"
        | "echo_statement"
        | "encapsed_string"
        | "anonymous_function"
        | "arrow_function"
        | "catch_clause"
        | "member_access_expression" => Step::Special,
        "variable_name" | "integer" | "float" | "string" | "boolean" | "null" | "name"
        | "qualified_name" => Step::Skip,
        "throw_expression" | "throw_statement" => Step::Fails,
        "function_call_expression"
        | "member_call_expression"
        | "scoped_call_expression"
        | "object_creation_expression" => Step::Call,
        _ => return None,
    })
}

fn ecma(kind: &str) -> Option<Step> {
    Some(match kind {
        "statement_block"
        | "lexical_declaration"
        | "variable_declaration"
        | "array"
        | "object"
        | "pair"
        | "ternary_expression"
        | "for_statement"
        | "switch_statement"
        | "switch_body"
        | "switch_case"
        | "switch_default"
        | "try_statement"
        | "finally_clause"
        | "sequence_expression"
        | "arguments" => Step::Through,
        "variable_declarator"
        | "assignment_expression"
        | "augmented_assignment_expression"
        | "update_expression"
        | "await_expression"
        | "template_string"
        | "arrow_function"
        | "function_expression"
        | "catch_clause"
        | "member_expression"
        | "as_expression" => Step::Special,
        "number"
        | "string"
        | "regex"
        | "null"
        | "undefined"
        | "this"
        | "property_identifier"
        | "shorthand_property_identifier" => Step::Skip,
        "throw_statement" => Step::Fails,
        "call_expression" | "new_expression" => Step::Call,
        _ => return None,
    })
}

fn bash(kind: &str) -> Option<Step> {
    Some(match kind {
        "compound_statement" => Step::Through,
        "command" => Step::Call,
        _ => return None,
    })
}

/// The words at the start of the name of a function that checks something.
const CHECK_WORDS: [&str; 12] = [
    "assert", "expect", "verify", "ensure", "validate", "check", "must", "should", "require",
    "refute", "fail", "wont",
];

/// Tells if the name of a function says that the function checks something.
pub(super) fn names_a_check(name: &str) -> bool {
    let lower = name.trim_start_matches(['_', '$']).to_ascii_lowercase();
    CHECK_WORDS.iter().any(|word| lower.starts_with(word))
        || lower.contains("assert")
        || lower.contains("expect")
}

/// The function of a test library or of the language that fails, by its name
/// and the text of its receiver. The name is not a function of the repository.
pub(super) fn is_library_check(language: Language, receiver: &str, name: &str) -> bool {
    if names_a_check(name) {
        return true;
    }
    let root = receiver.split(['.', '(', ':', '-']).next().unwrap_or("");
    match language {
        Language::Rust => matches!(
            name,
            "unwrap"
                | "unwrap_err"
                | "panic"
                | "unreachable"
                | "todo"
                | "unimplemented"
                | "bail"
                | "exit"
                | "abort"
                | "resume_unwind"
                | "panic_any"
        ),
        Language::Go => {
            name == "panic"
                || matches!(
                    root,
                    "assert" | "require" | "is" | "qt" | "autogold" | "cmp"
                )
                || (matches!(
                    name,
                    "Error" | "Errorf" | "Fatal" | "Fatalf" | "Fail" | "FailNow"
                ) && matches!(receiver, "t" | "tt" | "tb" | "b"))
        }
        Language::Python => {
            name == "raises" || matches!(name, "exit" | "_exit") || root == "assert_"
        }
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx => {
            matches!(root, "assert" | "expect" | "should" | "expectTypeOf")
                || receiver.ends_with(".should")
                || receiver.contains(".should.")
                || (root == "t"
                    && matches!(
                        name,
                        "is" | "not"
                            | "ok"
                            | "equal"
                            | "same"
                            | "deepEqual"
                            | "true"
                            | "false"
                            | "truthy"
                            | "falsy"
                            | "throws"
                            | "throwsAsync"
                            | "snapshot"
                            | "like"
                            | "regex"
                            | "match"
                            | "strictSame"
                            | "strictEqual"
                    ))
        }
        Language::Java | Language::CSharp => {
            matches!(
                root,
                "Assert" | "Assertions" | "StringAssert" | "CollectionAssert"
            )
        }
        Language::Php => matches!(name, "exit" | "trigger_error"),
        Language::Ruby => {
            matches!(
                name,
                "raise" | "flunk" | "abort" | "exit" | "to_not" | "not_to"
            ) || root == "is_expected"
        }
        Language::C | Language::Cpp => {
            matches!(name, "abort" | "exit" | "_exit" | "FAIL" | "SUCCEED_IF")
                || [
                    "TEST_", "CU_", "ck_", "cr_", "BOOST_", "EXPECT", "ASSERT", "REQUIRE", "CHECK",
                ]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        }
        Language::Bash => matches!(name, "fail" | "exit" | "false"),
    }
}

/// A function that only writes text. It cannot fail when its arguments cannot.
pub(super) fn is_output(language: Language, receiver: &str, name: &str) -> bool {
    match language {
        Language::Rust => matches!(name, "println" | "print" | "eprintln" | "eprint" | "dbg"),
        Language::Go => {
            (receiver == "fmt" && matches!(name, "Println" | "Printf" | "Print"))
                || (receiver == "log" && matches!(name, "Println" | "Printf" | "Print"))
                || (receiver == "t" && matches!(name, "Log" | "Logf"))
        }
        Language::Python => receiver.is_empty() && name == "print",
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx => {
            receiver == "console" && matches!(name, "log" | "info" | "debug" | "warn" | "error")
        }
        Language::Java => {
            matches!(receiver, "System.out" | "System.err") && matches!(name, "println" | "print")
        }
        Language::CSharp => receiver == "Console" && matches!(name, "WriteLine" | "Write"),
        Language::Ruby => receiver.is_empty() && matches!(name, "puts" | "print" | "p"),
        // The result of `printf` depends on its format.
        Language::Cpp | Language::C => matches!(name, "puts" | "putchar"),
        Language::Php | Language::Bash => false,
    }
}

/// A call that changes nothing about the result of the test.
pub(super) fn is_harmless(language: Language, receiver: &str, name: &str) -> bool {
    match language {
        Language::Go => {
            (receiver == "t" && matches!(name, "Parallel" | "Helper" | "Run" | "Cleanup"))
                || (receiver.is_empty() && matches!(name, "len" | "cap" | "new" | "append"))
        }
        Language::Rust => {
            receiver.is_empty() && matches!(name, "Some" | "Ok" | "Err")
                || matches!(receiver, "String" | "Vec") && name == "new"
        }
        Language::Python => receiver.is_empty() && matches!(name, "range"),
        Language::Bash => matches!(name, ":" | "true"),
        _ => false,
    }
}

/// The names of the functions that ask if a file, a program, or a variable
/// of the environment is present.
pub(super) fn is_probe(language: Language, receiver: &str, name: &str) -> bool {
    match language {
        Language::Rust => match name {
            "exists" | "try_exists" | "is_file" | "is_dir" => true,
            "var" | "var_os" => receiver.is_empty() || receiver.ends_with("env"),
            "which" => true,
            _ => false,
        },
        Language::Python => {
            matches!(
                name,
                "exists" | "is_file" | "isfile" | "is_dir" | "isdir" | "which"
            ) || matches!(name, "getenv")
                || (name == "get" && receiver.ends_with("environ"))
        }
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx => {
            matches!(name, "existsSync" | "pathExistsSync")
        }
        Language::Go => {
            (receiver == "os" && matches!(name, "Getenv" | "LookupEnv" | "Stat" | "Lstat"))
                || (receiver == "exec" && name == "LookPath")
        }
        Language::Java => {
            (receiver == "System" && name == "getenv")
                || matches!(name, "exists" | "isFile" | "isDirectory")
        }
        Language::CSharp => {
            name == "GetEnvironmentVariable"
                || (name == "Exists"
                    && (receiver.ends_with("File") || receiver.ends_with("Directory")))
        }
        Language::Ruby => {
            matches!(name, "exist?" | "file?" | "directory?")
                || (receiver == "ENV" && name == "key?")
        }
        Language::Php => matches!(
            name,
            "getenv" | "file_exists" | "is_file" | "is_dir" | "extension_loaded" | "is_readable"
        ),
        Language::C | Language::Cpp => matches!(name, "getenv" | "access" | "exists"),
        Language::Bash => false,
    }
}

/// The names of the functions that the runner calls before and after each
/// test, in lower case and without `_`.
const HOOKS: [&str; 16] = [
    "setup",
    "teardown",
    "setupmethod",
    "teardownmethod",
    "setupclass",
    "teardownclass",
    "asyncsetup",
    "asyncteardown",
    "setupbeforeclass",
    "teardownafterclass",
    "onetimesetup",
    "onetimeteardown",
    "beforeeach",
    "aftereach",
    "beforeall",
    "afterall",
];

pub(super) fn is_hook(name: &str) -> bool {
    let lower = name.replace('_', "").to_ascii_lowercase();
    HOOKS.contains(&lower.as_str())
}

/// The calls that register a hook with a block, in ECMAScript and in RSpec.
pub(super) fn is_hook_call(language: Language, name: &str) -> bool {
    match language {
        Language::Ruby => matches!(
            name,
            "before"
                | "after"
                | "around"
                | "let!"
                | "subject!"
                | "setup"
                | "teardown"
                | "append_after"
                | "prepend_before"
                | "shared_context"
                | "include_context"
        ),
        _ if is_ecma(language) => matches!(
            name,
            "before"
                | "after"
                | "beforeEach"
                | "afterEach"
                | "beforeAll"
                | "afterAll"
                | "setup"
                | "teardown"
        ),
        _ => false,
    }
}

/// Tells if a method of the repository with one of these names runs without a
/// call in the source: the operators, the conversions to text, and the
/// functions at the end of the life of an object.
pub(super) struct Implicit {
    pub operators: bool,
    pub conversions: bool,
    pub destructors: bool,
    pub attributes: bool,
}

impl Implicit {
    pub fn of<'a>(language: Language, names: impl Iterator<Item = &'a str>) -> Self {
        let mut found = Self {
            operators: false,
            conversions: false,
            destructors: false,
            attributes: false,
        };
        for name in names {
            match language {
                // The names are the traits that the types implement.
                Language::Rust => {
                    found.operators |= matches!(
                        name,
                        "Add"
                            | "Sub"
                            | "Mul"
                            | "Div"
                            | "Rem"
                            | "Neg"
                            | "Not"
                            | "PartialEq"
                            | "PartialOrd"
                            | "Ord"
                            | "Deref"
                            | "DerefMut"
                            | "BitAnd"
                            | "BitOr"
                            | "BitXor"
                            | "Shl"
                            | "Shr"
                    ) || name.ends_with("Assign");
                    found.conversions |= matches!(name, "Display" | "Debug" | "Pointer")
                        || name.ends_with("Hex")
                        || name.ends_with("Exp");
                    found.destructors |= name == "Drop";
                }
                Language::Python => {
                    let special = name.starts_with("__") && name.ends_with("__");
                    let known = matches!(name, "__init__" | "__new__" | "__str__" | "__repr__");
                    found.operators |= special && !known;
                    found.conversions |= matches!(name, "__str__" | "__repr__" | "__format__");
                    found.destructors |= name == "__del__";
                    found.attributes |= matches!(
                        name,
                        "__setattr__" | "__getattr__" | "__getattribute__" | "__get__" | "__set__"
                    );
                }
                Language::Cpp => {
                    found.operators |= name.starts_with("operator");
                    found.destructors |= name.starts_with('~');
                }
                Language::CSharp => {
                    found.operators |= name.starts_with("op_") || name.contains("operator");
                    found.conversions |= name == "ToString";
                }
                Language::Ruby => {
                    found.operators |= !name.starts_with(|c: char| c.is_alphabetic() || c == '_');
                    found.conversions |= matches!(name, "to_s" | "inspect");
                    found.attributes |= name == "method_missing";
                }
                Language::Go => {
                    found.conversions |= matches!(name, "String" | "Error" | "Format" | "GoString")
                }
                Language::Java => found.conversions |= name == "toString",
                Language::Php => {
                    found.conversions |= name == "__toString";
                    found.attributes |= matches!(name, "__get" | "__set");
                }
                _ if is_ecma(language) => {
                    found.conversions |= matches!(name, "toString" | "valueOf" | "toPrimitive");
                }
                _ => {}
            }
        }
        // `a == b` and `a + b` of ECMAScript convert the objects.
        found.operators |= is_ecma(language) && found.conversions;
        found
    }
}
