//! The language of a file with the extension `.h`, which C and C++ share.
//!
//! The rule reads only the file, thus each analyzer and the index have the
//! same answer:
//!
//! - A file that is correct C is C. This needs one parse, thus the headers of a
//!   C repository have no second parse.
//! - Each other file is C++ when the tree of the C++ grammar has a construct
//!   that C does not have, such as a namespace, a reference, or a method with a
//!   body, and one of these conditions is true: C++ finds fewer errors than C,
//!   or C uses a keyword of C++ as the name of a type or of a value.
//! - All the other files are C. The macros of a C header are errors in the two
//!   grammars, thus the number of errors alone does not show C++.
//!
//! The C grammar reads `namespace a { ... }` as a function whose return type is
//! `namespace`, and it finds no error there. Such a type is not correct C. The
//! same applies to `delete p;` and to `static_cast<int>(a)`.
//!
//! The code in `#ifdef __cplusplus` is not evidence, because a C compiler does
//! not read it. When a file has no other code, a C compiler reads nothing from
//! the file, and this code gives the language.
//!
//! The key `h` of the `[languages]` table replaces the rule.

use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;

use regex::bytes::Regex;
use tree_sitter::{Node, Tree};

use super::{walk_preorder, Walk};
use crate::core::{is_dot_h, HeaderLanguage, Language, Result};

/// The keywords of C++ that the C grammar reads as the name of a type. It reads
/// `delete p;` as the declaration of `p`.
const CPP_KEYWORDS: [&str; 6] = [
    "class",
    "delete",
    "namespace",
    "template",
    "typename",
    "using",
];

/// The casts of C++. The C grammar reads `static_cast<int>(a)` as two
/// comparisons, without an error.
const CPP_CASTS: [&str; 4] = [
    "const_cast",
    "dynamic_cast",
    "reinterpret_cast",
    "static_cast",
];

/// The node kinds of the C++ grammar for the constructs that C does not have.
/// The grammar also gives a kind such as `condition_clause` for code that is
/// correct C, and `trailing_return_type` for the cast in `(int32_t) r->c`. Such
/// a kind is not in the list.
pub(super) const CPP_CONSTRUCTS: &[&str] = &[
    "abstract_reference_declarator",
    "access_specifier",
    "alias_declaration",
    "base_class_clause",
    "catch_clause",
    "class_specifier",
    "default_method_clause",
    "delete_expression",
    "delete_method_clause",
    "destructor_name",
    "explicit_function_specifier",
    "field_initializer_list",
    "for_range_loop",
    "friend_declaration",
    "lambda_expression",
    "namespace_definition",
    "new_expression",
    "operator_name",
    "optional_parameter_declaration",
    "qualified_identifier",
    "reference_declarator",
    "template_declaration",
    "template_type",
    "throw_statement",
    "try_statement",
    "using_declaration",
];

/// The constructs that are evidence also when the grammar cannot read a part
/// of them. They start with a keyword or with `&`.
const CLEAR_CONSTRUCTS: &[&str] = &[
    "class_specifier",
    "namespace_definition",
    "reference_declarator",
    "template_declaration",
];

/// The tree and the language of a file with the text `source`, which C reads as
/// `as_c`. `parse_cpp` gives the tree of the C++ grammar.
pub(super) fn select(
    setting: HeaderLanguage,
    path: &Path,
    source: &[u8],
    as_c: Tree,
    parse_cpp: impl FnOnce() -> Result<Tree>,
) -> Result<(Tree, Language)> {
    if !is_dot_h(path) || setting != HeaderLanguage::Auto {
        return Ok((as_c, Language::C));
    }
    let has_keyword_name = has_keyword_name(&as_c, source);
    if !as_c.root_node().has_error() && !has_keyword_name {
        return Ok((as_c, Language::C));
    }
    let as_cpp = parse_cpp()?;
    if has_cpp_construct(&as_cpp, source)
        && (has_keyword_name || error_count(&as_cpp) < error_count(&as_c))
    {
        Ok((as_cpp, Language::Cpp))
    } else {
        Ok((as_c, Language::C))
    }
}

/// The number of the nodes that the grammar cannot read or that it added.
fn error_count(tree: &Tree) -> usize {
    let mut count = 0;
    walk_preorder(tree.root_node(), |node| {
        if node.is_error() || node.is_missing() {
            count += 1;
        }
        if node.has_error() {
            Walk::Children
        } else {
            Walk::SkipChildren
        }
    });
    count
}

/// Whether the C grammar reads a keyword of C++ as the name of a type, or a cast
/// of C++ as a comparison. The tag of `struct class` is not such a name. A C
/// file can also define the name with `typedef struct class class;`.
fn has_keyword_name(as_c: &Tree, source: &[u8]) -> bool {
    // A search of the text is much cheaper than a walk of the tree.
    static KEYWORD: LazyLock<Regex> = LazyLock::new(|| {
        let names = [&CPP_KEYWORDS[..], &CPP_CASTS[..]].concat().join("|");
        Regex::new(&format!(r"\b(?:{names})\b")).expect("valid regex")
    });
    if !KEYWORD.is_match(source) {
        return false;
    }
    let cpp_only = ranges_without_evidence(source);
    let (mut is_used, mut is_defined) = (false, false);
    walk_preorder(as_c.root_node(), |node| {
        let names = match node.kind() {
            "type_identifier" => &CPP_KEYWORDS[..],
            "identifier" => &CPP_CASTS[..],
            _ => return Walk::Children,
        };
        let is_keyword = node
            .utf8_text(source)
            .is_ok_and(|name| names.contains(&name));
        // The search for the parent starts at the root, thus only a keyword has one.
        if let Some(parent) = is_keyword.then(|| node.parent()).flatten() {
            match parent.kind() {
                kind if node.kind() == "identifier" => {
                    is_used |= kind == "binary_expression" && !is_in(&cpp_only, node);
                }
                "struct_specifier" | "union_specifier" | "enum_specifier" => {}
                "type_definition" if parent.child_by_field_name("type") != Some(node) => {
                    is_defined = true;
                }
                _ => is_used |= !is_in(&cpp_only, node),
            }
        }
        Walk::Children
    });
    is_used && !is_defined
}

/// Whether the C++ tree has a construct that C does not have.
fn has_cpp_construct(as_cpp: &Tree, source: &[u8]) -> bool {
    let cpp_only = ranges_without_evidence(source);
    let mut found = false;
    // For each body around the node, its end and whether it is the body of a
    // class or of a structure. The nearest body is the last.
    let mut in_fields: Vec<(usize, bool)> = Vec::new();
    walk_preorder(as_cpp.root_node(), |node| {
        let kind = node.kind();
        while in_fields
            .last()
            .is_some_and(|(end, _)| *end <= node.start_byte())
        {
            in_fields.pop();
        }
        let is_construct = CPP_CONSTRUCTS.contains(&kind)
            // `enum class E` and `enum struct E`.
            || kind == "enum_specifier"
                && node
                    .child(1)
                    .is_some_and(|child| matches!(child.kind(), "class" | "struct"))
            // `static_cast<int>(a)`. The grammar can also read the two
            // comparisons of `a < b && c > (d)` as such a node.
            || kind == "template_function"
                && node
                    .child_by_field_name("name")
                    .and_then(|name| name.utf8_text(source).ok())
                    .is_some_and(|name| CPP_CASTS.contains(&name))
            // A method with a body in a structure.
            || kind == "function_definition"
                && in_fields.last().is_some_and(|(_, in_fields)| *in_fields);
        if is_construct
            && (!node.has_error() || CLEAR_CONSTRUCTS.contains(&kind))
            && !is_in(&cpp_only, node)
        {
            found = true;
            return Walk::Stop;
        }
        match kind {
            "field_declaration_list" => in_fields.push((node.end_byte(), true)),
            "compound_statement" => in_fields.push((node.end_byte(), false)),
            _ => {}
        }
        Walk::Children
    });
    found
}

/// The ranges are in order, and no range is in a different range.
fn is_in(ranges: &[Range<usize>], node: Node<'_>) -> bool {
    let after = ranges.partition_point(|range| range.start <= node.start_byte());
    after > 0 && node.start_byte() < ranges[after - 1].end
}

/// The ranges that are only for a C++ compiler in a file that has other code.
fn ranges_without_evidence(source: &[u8]) -> Vec<Range<usize>> {
    static NOT_CODE: LazyLock<Regex> = LazyLock::new(|| {
        let comment = r"/\*(?s:.*?)\*/";
        // A directive continues after a `\` at the end of a line.
        let directive = format!(r"(?m:^)[ \t]*#(?:{comment}|\\\r?\n|[^\n])*");
        // The text of a comment is not always UTF-8.
        Regex::new(&format!(r"(?-u){comment}|//[^\n]*|{directive}")).expect("valid regex")
    });
    let ranges = cpp_only_ranges(source);
    if ranges.is_empty() {
        return ranges;
    }
    let mut other_text = Vec::new();
    let mut end = 0;
    for range in &ranges {
        other_text.extend_from_slice(&source[end..range.start]);
        end = range.end;
    }
    other_text.extend_from_slice(&source[end..]);
    let has_other_code = !NOT_CODE
        .replace_all(&other_text, &b""[..])
        .trim_ascii()
        .is_empty();
    if has_other_code {
        ranges
    } else {
        Vec::new()
    }
}

/// The ranges of the text between `#ifdef __cplusplus` and its `#endif`, in the
/// forms `#ifdef`, `#ifndef`, and `defined(__cplusplus)`. A comparison such as
/// `__cplusplus >= 201703L` selects a version of C++, and it is not such a range.
/// The text gives the ranges, because the grammars often cannot read a
/// condition that contains one half of a block.
fn cpp_only_ranges(source: &[u8]) -> Vec<Range<usize>> {
    static CONDITIONAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^[ \t]*#[ \t]*(ifdef|ifndef|if|endif)\b([^\n]*)").expect("valid regex")
    });
    static DEFINED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\bdefined[ \t]*\(?[ \t]*__cplusplus\b").expect("valid regex")
    });
    let mut ranges = Vec::new();
    // The conditions around the text: the start of each that is about C++.
    let mut around: Vec<Option<usize>> = Vec::new();
    for directive in CONDITIONAL.captures_iter(source) {
        let (name, condition) = (&directive[1], &directive[2]);
        if name == b"endif" {
            if let Some(Some(start)) = around.pop() {
                // A range in a different range adds nothing.
                if around.iter().all(Option::is_none) {
                    ranges.push(start..directive.get(0).map_or(start, |all| all.end()));
                }
            }
            continue;
        }
        let is_about_cpp = match name {
            b"if" => DEFINED.is_match(condition),
            _ => condition.trim_ascii_start().starts_with(b"__cplusplus"),
        };
        around.push(is_about_cpp.then(|| directive.get(0).map_or(0, |all| all.start())));
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;

    fn language_of(file: &str, source: &str) -> Language {
        let path = Path::new(file);
        let language = Language::detect(path).unwrap();
        Parser::new()
            .parse(source.as_bytes(), language, path)
            .unwrap()
            .language
    }

    #[test]
    fn test_the_content_of_a_dot_h_file_gives_the_language() {
        let cases = [
            ("namespace a { class B { public: int f() const; }; }\n", Language::Cpp),
            ("template <typename T> T f(T a) { return a; }\n", Language::Cpp),
            // `class` is a name in C, and a keyword in C++.
            ("static int f(int class) { return class; }\n", Language::C),
            ("int f(int a);\n", Language::C),
            ("struct s { int class; int using; };\nint namespace(int template);\n", Language::C),
            // The C grammar finds no error in these files.
            ("namespace a {\nint f(int x) { return x; }\n}\n", Language::Cpp),
            ("class B { int x; };\n", Language::Cpp),
            ("class API_EXPORT B {\npublic:\n  int f() { return 1; }\n};\n", Language::Cpp),
            ("class API_EXPORT(1) B {\npublic:\n  int f() { return 1; }\n};\n", Language::Cpp),
            ("using X = int;\n", Language::Cpp),
            ("enum class E { A, B };\n", Language::Cpp),
            ("struct A { int f() { return y; } int y; };\n", Language::Cpp),
            ("struct A : B { int x; };\n", Language::Cpp),
            ("struct A { explicit A(int x) : y(x) {} int y; };\n", Language::Cpp),
            ("int f(const std::string& x = \"\");\n", Language::Cpp),
            ("", Language::C),
            // One construct of C++, in the body of a function.
            ("inline int f(int* a) { for (auto x : a) { if (x) return 1; } return 0; }\n", Language::Cpp),
            ("inline int f() { auto g = [](int a) { return a ? 1 : 2; }; return g(1); }\n", Language::Cpp),
            ("inline int f() { try { g(); } catch (int e) { } return 0; }\n", Language::Cpp),
            ("inline int f(int a) { if (a) { throw 1; } return 0; }\n", Language::Cpp),
            ("inline int *f() { return new int(1); }\n", Language::Cpp),
            ("inline void f(int *p) { delete p; }\n", Language::Cpp),
            ("inline void f(int *p) { delete[] p; }\n", Language::Cpp),
            ("inline int f(double d) { return static_cast<int>(d); }\n", Language::Cpp),
            ("inline int *f(void *p) { return reinterpret_cast<int *>(p); }\n", Language::Cpp),
            // The C++ grammar reads the cast as a function with a trailing return
            // type, and the C grammar cannot read the macro.
            (
                "int f(struct p *r)\n__contract__(\n  requires(forall(k, 0, N, (int32_t) r->c[k] <= MAX))\n);\n",
                Language::C,
            ),
            // These names are correct in C.
            (
                "struct ops { int (*delete)(int new); int try; int catch; };\nint f(int a, int b, int c) { return a < b > (c); }\n",
                Language::C,
            ),
            ("typedef struct delete delete;\ndelete *f(delete *p) API_ATTR(1);\n", Language::C),
            (
                "int f(int a) { return a +; }\n#ifdef __cplusplus\ninline int g(double d) { return static_cast<int>(d); }\n#endif\n",
                Language::C,
            ),
            // The guards of a C header that C++ also reads.
            (
                "#ifdef __cplusplus\nextern \"C\" {\n#endif\nint f(int a);\n#ifdef __cplusplus\n}\n#endif\n",
                Language::C,
            ),
            // The same errors in the two grammars.
            ("int f(int a) { return a +; }\n", Language::C),
            // C++ has fewer errors, and the file has no construct of C++.
            (
                "struct s {\n  int a;\n  API_ALIGN(8) int b;\n  API_ALIGN(8) int c;\n};\nAPI_EXTERN int f(void) API_THROW __nonnull((1));\n",
                Language::C,
            ),
            // The tag of a C structure is not a keyword of C++.
            (
                "struct class { int a; };\nstruct class *f(struct class *k) API_ATTR(1);\n",
                Language::C,
            ),
            ("typedef struct class class;\nclass *f(class *k);\n", Language::C),
            // A C compiler does not read this part.
            (
                "int f(int a) { return a +; }\n#ifdef __cplusplus\nnamespace a { class B {}; }\n#endif\n",
                Language::C,
            ),
            (
                "int f(int a);\n#if defined(__cplusplus) && !defined(NO_CPP)\ntemplate <typename T> T g(T &a);\n#endif\n",
                Language::C,
            ),
            // A C compiler reads nothing from this file.
            (
                "/* int f; */\n#ifndef A_H\n#define A_H \\\n  1 // one\n#include <stddef.h>\n#ifdef __cplusplus\nnamespace a { class B {}; }\n#endif\n#endif\n",
                Language::Cpp,
            ),
            (
                "#ifdef __cplusplus\ntemplate <typename T> T g(T &a);\n#endif\n",
                Language::Cpp,
            ),
            // The macros of a C header with guards.
            (
                "#ifdef __cplusplus\nextern \"C\" {\n#endif\n#define A 1\n#ifdef __cplusplus\n}\n#endif\n",
                Language::C,
            ),
            // A condition on the version of C++ is in a C++ file.
            (
                "#if __cplusplus >= 201703L\nnamespace a { class B {}; }\n#endif\n",
                Language::Cpp,
            ),
        ];
        for (source, expected) in cases {
            for file in ["a.h", "a.H"] {
                assert_eq!(language_of(file, source), expected, "{source}");
            }
        }
    }

    #[test]
    fn test_a_cpp_header_with_errors_is_cpp() {
        // The macro is an error in the two grammars.
        let source = "namespace a {\nclass API_EXPORT(1) B { public: int f() const { return 1; } };\nint g(int a) { return a +; }\n}\n";
        let as_cpp =
            Parser::parse_text(source.as_bytes(), Language::Cpp, Path::new("a.h")).unwrap();
        assert!(error_count(&as_cpp) > 0);
        assert_eq!(language_of("a.h", source), Language::Cpp);
    }

    #[test]
    fn test_only_a_dot_h_file_has_two_languages() {
        let source = "namespace a { class B { public: int f() const; }; }\n";
        assert_eq!(language_of("a.c", source), Language::C);
        assert_eq!(language_of("a.hpp", "int f(int a);\n"), Language::Cpp);
    }

    #[test]
    fn test_a_correct_c_header_needs_one_parse() {
        let parse = |text: &str| {
            Parser::parse_text(text.as_bytes(), Language::C, Path::new("a.h")).unwrap()
        };
        let no_parse = || -> Result<Tree> { panic!("a second parse") };
        let auto = HeaderLanguage::Auto;
        let path = Path::new("a.h");
        let source = "/* a class */\nint f(int class);\n";
        let (_, language) = select(auto, path, source.as_bytes(), parse(source), no_parse).unwrap();
        assert_eq!(language, Language::C);
        // The configuration replaces the rule.
        let source = "namespace a { class B {}; }\n";
        let (_, language) = select(
            HeaderLanguage::C,
            path,
            source.as_bytes(),
            parse(source),
            no_parse,
        )
        .unwrap();
        assert_eq!(language, Language::C);
    }
}
