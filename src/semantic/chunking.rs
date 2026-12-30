//! Chunking for semantic search.
//!
//! Splits long functions at statement boundaries so each chunk has focused
//! vocabulary for better TF-IDF relevance. Short functions remain as single
//! chunks. Each chunk carries its parent type (class/struct/impl) when applicable.
//!
//! A type gives one document, for the search with the kind `type`. The document
//! has no body of a function, because a method is a document of its own.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::index::extract::FileSymbols;
use crate::index::model::{Symbol, SymbolKind};

/// The `symbol_type` of each function, method, and constructor.
pub const FUNCTION_TYPE: &str = "function";

/// Maximum characters per chunk. Functions longer than this get split at
/// statement boundaries.
const MAX_CHUNK_CHARS: usize = 500;

/// A chunk of code ready for indexing.
#[derive(Debug, Clone)]
pub struct Chunk {
    pub file_path: String,
    pub symbol_name: String,
    pub symbol_type: String,
    pub parent_name: Option<String>,
    pub signature: String,
    pub content: String,
    /// The first line of the definition. A sub-chunk has its own `start_line`.
    pub definition_line: u32,
    /// The position of the definition among the definitions of one name on one line.
    pub definition_ordinal: u32,
    pub start_line: u32,
    pub end_line: u32,
    pub chunk_index: u32,
    pub total_chunks: u32,
    /// The path or the syntax of the file makes the definition test code.
    pub is_test: bool,
}

/// The definitions of a file that the search indexes: the functions, the
/// methods, and the constructors, in source order. The index holds only
/// definitions that have a name, because a search result needs a name.
pub fn searchable_symbols(facts: &FileSymbols) -> Vec<&Symbol> {
    facts
        .symbols
        .iter()
        .filter(|symbol| {
            symbol.is_callable()
                && (symbol.body_range.is_some() || facts.language == crate::core::Language::Ruby)
        })
        .collect()
}

/// Extract chunks from the facts of a file.
///
/// Each function becomes one or more chunks. Long functions are split at
/// statement boundaries. The enclosing class/struct/impl name is attached
/// as `parent_name` when the function is nested inside one.
pub fn extract_chunks(source: &[u8], facts: &FileSymbols, rel_path: &str) -> Vec<Chunk> {
    let source = String::from_utf8_lossy(source);
    let lines: Vec<&str> = source.lines().collect();
    let functions = searchable_symbols(facts);

    let mut all_chunks = Vec::new();

    for (func, definition_ordinal) in functions.iter().zip(definition_ordinals(&functions)) {
        let parent_name = parent_name(facts, func);
        let start_line = func.range.start_line;
        let end_line = func.range.end_line;

        let start = (start_line as usize).saturating_sub(1);
        let end = (end_line as usize).min(lines.len());

        let body = if start < end && start < lines.len() {
            lines[start..end].join("\n")
        } else {
            func.signature.clone()
        };

        if body.len() <= MAX_CHUNK_CHARS {
            all_chunks.push(Chunk {
                file_path: rel_path.to_string(),
                symbol_name: func.name.clone(),
                symbol_type: FUNCTION_TYPE.to_string(),
                parent_name: parent_name.clone(),
                signature: func.signature.clone(),
                content: body,
                definition_line: start_line,
                definition_ordinal,
                start_line,
                end_line,
                chunk_index: 0,
                total_chunks: 1,
                is_test: func.is_test(),
            });
        } else {
            let sub_chunks = split_at_statement_boundaries(&body, start_line);
            let total = sub_chunks.len() as u32;
            for (i, (chunk_body, chunk_start, chunk_end)) in sub_chunks.into_iter().enumerate() {
                all_chunks.push(Chunk {
                    file_path: rel_path.to_string(),
                    symbol_name: func.name.clone(),
                    symbol_type: FUNCTION_TYPE.to_string(),
                    parent_name: parent_name.clone(),
                    signature: func.signature.clone(),
                    content: chunk_body,
                    definition_line: start_line,
                    definition_ordinal,
                    start_line: chunk_start,
                    end_line: chunk_end,
                    chunk_index: i as u32,
                    total_chunks: total,
                    is_test: func.is_test(),
                });
            }
        }
    }

    all_chunks
}

/// The `symbol_type` of a type, or `None` for a symbol that is not a type. A
/// module is a type only in Ruby. In the other languages it groups definitions.
fn type_kind(symbol: &Symbol, facts: &FileSymbols) -> Option<&'static str> {
    match symbol.kind {
        SymbolKind::TypeAlias => Some("type_alias"),
        _ if !symbol.is_class_like(facts.language) => None,
        SymbolKind::Struct => Some("struct"),
        SymbolKind::Interface => Some("interface"),
        SymbolKind::Trait => Some("trait"),
        SymbolKind::Enum => Some("enum"),
        SymbolKind::Module => Some("module"),
        _ => Some("class"),
    }
}

/// One document for each type of a file: the documentation, the declaration
/// without the bodies of its functions and of its nested types, and the names
/// of the members that the declaration does not have. Such a member is a method
/// of a Rust `impl` block or of a Go receiver, or a field that a constructor
/// sets. Only the members of the same file are in the document.
pub fn type_chunks(source: &[u8], facts: &FileSymbols, rel_path: &str) -> Vec<Chunk> {
    let types: Vec<(&Symbol, &'static str)> = facts
        .symbols
        .iter()
        .filter_map(|symbol| Some((symbol, type_kind(symbol, facts)?)))
        .collect();
    if types.is_empty() {
        return Vec::new();
    }
    // The key of a member is the key of its type and its name.
    let type_keys: HashSet<&str> = types
        .iter()
        .map(|(symbol, _)| without_ordinal(&symbol.key))
        .collect();
    let mut members: HashMap<&str, Vec<&Symbol>> = HashMap::new();
    for symbol in &facts.symbols {
        let owner = without_ordinal(&symbol.key)
            .strip_suffix(symbol.name.as_str())
            .and_then(|path| path.strip_suffix('.'));
        if let Some(owner) = owner.filter(|owner| type_keys.contains(owner)) {
            members.entry(owner).or_default().push(symbol);
        }
    }
    let mut bodies: Vec<Range<usize>> = facts
        .symbols
        .iter()
        .filter(|symbol| symbol.is_callable() || type_kind(symbol, facts).is_some())
        .filter_map(|symbol| symbol.body_range)
        .map(|body| body.start_byte..body.end_byte)
        .collect();
    bodies.sort_by_key(|body| (body.start, std::cmp::Reverse(body.end)));

    let symbols: Vec<&Symbol> = types.iter().map(|(symbol, _)| *symbol).collect();
    types
        .iter()
        .zip(definition_ordinals(&symbols))
        .map(|((symbol, kind), definition_ordinal)| {
            let parts = declaration_parts(symbol, &bodies);
            let mut content = symbol.doc.clone().unwrap_or_default();
            for part in &parts {
                content.push('\n');
                content.push_str(&String::from_utf8_lossy(&source[part.clone()]));
            }
            let mut names = HashSet::new();
            let key = without_ordinal(&symbol.key);
            for member in members.get(key).into_iter().flatten() {
                let start = member.name_range.start_byte;
                let next = parts.partition_point(|part| part.start <= start);
                let shown = next > 0 && parts[next - 1].contains(&start);
                if !shown && names.insert(member.name.as_str()) {
                    content.push('\n');
                    content.push_str(&member.name);
                }
            }
            Chunk {
                file_path: rel_path.to_string(),
                symbol_name: symbol.name.clone(),
                symbol_type: (*kind).to_string(),
                parent_name: symbol.container.clone(),
                signature: symbol.signature.clone(),
                content,
                definition_line: symbol.range.start_line,
                definition_ordinal,
                start_line: symbol.range.start_line,
                end_line: symbol.range.end_line,
                chunk_index: 0,
                total_chunks: 1,
                is_test: symbol.is_test(),
            }
        })
        .collect()
}

/// The key without the `~2` that the second symbol of one path has.
fn without_ordinal(key: &str) -> &str {
    match key.rsplit_once('~') {
        Some((path, ordinal)) if ordinal.parse::<usize>().is_ok() => path,
        _ => key,
    }
}

/// The parts of the declaration of a type that are not in the body of a
/// function or of a nested type, in source order. `bodies` has the bodies of
/// the file by their start, and the outer body first. The time is linear in the
/// number of the direct members, because the search for the next body goes over
/// the bodies in a body.
fn declaration_parts(symbol: &Symbol, bodies: &[Range<usize>]) -> Vec<Range<usize>> {
    let end = symbol.range.end_byte;
    let mut start = symbol.range.start_byte;
    let own_start = symbol.body_range.map_or(start, |body| body.start_byte);
    let mut from = own_start + 1;
    let mut parts = Vec::new();
    loop {
        let next = bodies.partition_point(|body| body.start < from);
        match bodies.get(next).filter(|body| body.start < end) {
            Some(body) => {
                parts.push(start..body.start);
                start = body.end.min(end);
                from = body.end.max(from + 1);
            }
            None => {
                parts.push(start..end);
                return parts;
            }
        }
    }
}

/// The position of each function among the functions that have its name and
/// its first line. A line can have more than one definition of one name.
pub fn definition_ordinals(functions: &[&Symbol]) -> Vec<u32> {
    let mut seen: HashMap<(&str, u32), u32> = HashMap::new();
    functions
        .iter()
        .map(|func| {
            let count = seen
                .entry((func.name.as_str(), func.range.start_line))
                .or_insert(0);
            let ordinal = *count;
            *count += 1;
            ordinal
        })
        .collect()
}

/// The name of the type to which a function belongs: the receiver type of a
/// Rust `impl` block or of a Go receiver, or the innermost class-like
/// definition that contains the function.
fn parent_name(facts: &FileSymbols, function: &Symbol) -> Option<String> {
    if let Some(receiver) = &function.receiver_type {
        return Some(receiver.clone());
    }
    facts
        .symbols
        .iter()
        .filter(|symbol| symbol.is_class_like(facts.language))
        .filter(|symbol| {
            symbol.range.start_byte <= function.range.start_byte
                && function.range.end_byte <= symbol.range.end_byte
                && symbol.key != function.key
        })
        .min_by_key(|symbol| symbol.range.end_byte - symbol.range.start_byte)
        .map(|symbol| symbol.name.clone())
}

/// Split a function body into chunks at statement boundaries.
///
/// Returns (chunk_text, start_line, end_line) tuples.
fn split_at_statement_boundaries(body: &str, base_line: u32) -> Vec<(String, u32, u32)> {
    let lines: Vec<&str> = body.lines().collect();
    if lines.is_empty() {
        return vec![(body.to_string(), base_line, base_line)];
    }

    // Find split points: lines that look like statement boundaries.
    // A line is a boundary candidate if it starts at the same or lower
    // indentation as the second line (first line of the body after the
    // signature) and is non-empty.
    let body_indent = lines
        .iter()
        .skip(1) // skip signature line
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);

    let mut chunks: Vec<(String, u32, u32)> = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut chunk_start_idx: usize = 0;

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();

        // At a statement boundary if we're at body indent level and
        // the current chunk is already large enough.
        let at_boundary =
            i > 0 && !trimmed.is_empty() && indent <= body_indent && !current_lines.is_empty();

        let current_len: usize = current_lines.iter().map(|l| l.len() + 1).sum();

        if at_boundary && current_len >= MAX_CHUNK_CHARS {
            let text = current_lines.join("\n");
            let start = base_line + chunk_start_idx as u32;
            let end = base_line + (i - 1) as u32;
            chunks.push((text, start, end));
            current_lines.clear();
            chunk_start_idx = i;
        }

        current_lines.push(line);
    }

    // Remaining lines form the last chunk
    if !current_lines.is_empty() {
        let text = current_lines.join("\n");
        let start = base_line + chunk_start_idx as u32;
        let end = base_line + (lines.len() - 1) as u32;
        chunks.push((text, start, end));
    }

    // If we ended up with a single chunk, just return it
    if chunks.is_empty() {
        chunks.push((
            body.to_string(),
            base_line,
            base_line + lines.len() as u32 - 1,
        ));
    }

    chunks
}

/// Format a chunk into enriched text for TF-IDF indexing.
pub fn format_chunk_text(chunk: &Chunk) -> String {
    let parent_prefix = match &chunk.parent_name {
        Some(parent) => format!("{}::", parent),
        None => String::new(),
    };

    let chunk_suffix = if chunk.total_chunks > 1 {
        format!(" ({}/{})", chunk.chunk_index + 1, chunk.total_chunks)
    } else {
        String::new()
    };

    format!(
        "[{}] {}{}{}\n{}",
        chunk.file_path, parent_prefix, chunk.symbol_name, chunk_suffix, chunk.content
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Language;
    use std::path::Path;

    /// Each type of a source, as `kind Container::Name`, with the words of its
    /// document that start with `w_`, in lowercase.
    fn types_of(source: &str, language: Language, name: &str) -> Vec<(String, Vec<String>)> {
        type_chunks(
            source.as_bytes(),
            &facts_of(source.as_bytes(), language, name),
            name,
        )
        .into_iter()
        .map(|chunk| {
            let title = match &chunk.parent_name {
                Some(parent) => format!("{} {parent}::{}", chunk.symbol_type, chunk.symbol_name),
                None => format!("{} {}", chunk.symbol_type, chunk.symbol_name),
            };
            let words = chunk
                .content
                .to_lowercase()
                .split(|character: char| !(character.is_alphanumeric() || character == '_'))
                .filter(|word| word.starts_with("w_"))
                .map(str::to_string)
                .collect();
            (title, words)
        })
        .collect()
    }

    /// The document of a type has its documentation, its members, and the
    /// members that are outside its declaration. It does not have the word
    /// `w_body`, which only the bodies of the functions have.
    #[test]
    fn a_type_document_has_the_members_and_not_the_bodies() {
        /// The kind and the name of a type, and the words of its document.
        type Document<'a> = (&'a str, &'a [&'a str]);
        let cases: &[(Language, &str, &str, &[Document])] = &[
            (
                Language::C,
                "a.h",
                "/* w_doc */\nstruct Box { int w_field; };\nenum Unit { W_ONE, W_TWO };\ntypedef double Scale;\nstruct Box;\n",
                &[
                    ("struct Box", &["w_doc", "w_field"]),
                    ("enum Unit", &["w_one", "w_two"]),
                    ("type_alias Scale", &[]),
                ],
            ),
            (
                Language::Cpp,
                "a.hpp",
                "namespace space {\n// w_doc\nclass Box {\n  int w_field;\n  int w_method() { return w_body; }\n  struct Inner { int w_inner; };\n};\n}\n",
                &[
                    ("class space::Box", &["w_doc", "w_field", "w_method"]),
                    ("struct Box::Inner", &["w_inner"]),
                ],
            ),
            (
                Language::CSharp,
                "a.cs",
                "/// w_doc\nclass Box {\n  int w_field;\n  int w_method() { return w_body; }\n}\ninterface IBox { void w_method(); }\nenum Unit { W_One }\nstruct Point { public int w_x; }\nrecord Size(int w_width);\n",
                &[
                    ("class Box", &["w_doc", "w_field", "w_method"]),
                    ("interface IBox", &["w_method"]),
                    ("enum Unit", &["w_one"]),
                    ("struct Point", &["w_x"]),
                    ("class Size", &["w_width"]),
                ],
            ),
            (
                Language::Go,
                "a.go",
                "package a\n\n// w_doc\ntype Box struct {\n\tw_field int\n}\n\nfunc (b *Box) w_method() int { return w_body }\n\ntype Shape interface {\n\tw_area() int\n}\n\ntype Scale = int\n",
                &[
                    ("struct Box", &["w_doc", "w_field", "w_method"]),
                    ("interface Shape", &["w_area"]),
                    ("type_alias Scale", &[]),
                ],
            ),
            (
                Language::Java,
                "A.java",
                "/** w_doc */\nclass Box {\n  int w_field;\n  int w_method() { return w_body; }\n  enum Unit { W_ONE }\n}\ninterface Shape { int w_area(); }\nrecord Point(int w_x) {}\n",
                &[
                    ("class Box", &["w_doc", "w_field", "w_method"]),
                    ("enum Box::Unit", &["w_one"]),
                    ("interface Shape", &["w_area"]),
                    ("class Point", &["w_x"]),
                ],
            ),
            (
                Language::JavaScript,
                "a.js",
                "/** w_doc */\nclass Box {\n  w_field = 1;\n  w_method() { return w_body; }\n}\n",
                &[("class Box", &["w_doc", "w_field", "w_method"])],
            ),
            (
                Language::Jsx,
                "a.jsx",
                "/** w_doc */\nclass Box {\n  w_field = 1;\n  render() { return <b>{w_body}</b>; }\n}\n",
                &[("class Box", &["w_doc", "w_field"])],
            ),
            (
                Language::TypeScript,
                "a.ts",
                "/** w_doc */\nclass Box {\n  w_field: number = 1;\n  w_method(): number { return w_body; }\n}\ninterface Shape { w_area(): number; w_name: string }\nenum Unit { W_One }\ntype Scale = number;\n",
                &[
                    ("class Box", &["w_doc", "w_field", "w_method"]),
                    ("interface Shape", &["w_area", "w_name"]),
                    ("enum Unit", &["w_one"]),
                    ("type_alias Scale", &[]),
                ],
            ),
            (
                Language::Tsx,
                "a.tsx",
                "/** w_doc */\ninterface Props { w_label: string }\nclass Box {\n  render() { return <b>{w_body}</b>; }\n}\n",
                &[("interface Props", &["w_doc", "w_label"]), ("class Box", &[])],
            ),
            (
                Language::Php,
                "a.php",
                "<?php\n/** w_doc */\nclass Box {\n  private $w_field;\n  function w_method() { return w_body; }\n}\ninterface Shape { function w_area(); }\ntrait Named { function w_name() {} }\nenum Unit { case W_One; }\n",
                &[
                    ("class Box", &["w_doc", "w_field", "w_method"]),
                    ("interface Shape", &["w_area"]),
                    ("trait Named", &["w_name"]),
                    ("enum Unit", &["w_one"]),
                ],
            ),
            (
                Language::Python,
                "a.py",
                "class Box:\n    w_field = 1\n\n    def w_method(self):\n        return w_body\n\n    class Inner:\n        w_inner = 2\n",
                &[
                    ("class Box", &["w_field", "w_method"]),
                    ("class Box::Inner", &["w_inner"]),
                ],
            ),
            (
                Language::Ruby,
                "a.rb",
                "# w_doc\nmodule Tools\n  class Box\n    attr_reader :w_field\n    def w_method\n      w_body\n    end\n  end\nend\n",
                &[
                    ("module Tools", &["w_doc"]),
                    ("class Tools::Box", &["w_field", "w_method"]),
                ],
            ),
            (
                Language::Rust,
                "a.rs",
                "/// w_doc\nstruct Box { w_field: u32 }\nimpl Box { fn w_method(&self) -> u32 { w_body } }\ntrait Shape { fn w_area(&self) -> u32 { w_body } }\nenum Unit { W_One }\ntype Scale = u32;\nmod inner { struct Box { w_other: u32 } }\n",
                &[
                    ("struct Box", &["w_doc", "w_field", "w_method"]),
                    ("trait Shape", &["w_area"]),
                    ("enum Unit", &["w_one"]),
                    ("type_alias Scale", &[]),
                    ("struct inner::Box", &["w_other"]),
                ],
            ),
        ];
        for (language, file, source, expected) in cases {
            let expected: Vec<(String, Vec<String>)> = expected
                .iter()
                .map(|(title, words)| {
                    let words = words.iter().map(|word| (*word).to_string()).collect();
                    ((*title).to_string(), words)
                })
                .collect();
            assert_eq!(types_of(source, *language, file), expected, "{language:?}");
        }
        assert!(types_of("greet() {\n  echo hi\n}\n", Language::Bash, "a.sh").is_empty());
    }

    fn facts_of(source: &[u8], language: Language, name: &str) -> FileSymbols {
        let parsed = crate::index::headers::parse(Path::new(name), language, source).unwrap();
        crate::index::extract::extract_file(&parsed, name)
    }

    fn chunks_of(source: &[u8], language: Language, name: &str) -> Vec<Chunk> {
        extract_chunks(source, &facts_of(source, language, name), name)
    }

    fn parent_of(source: &[u8], language: Language, name: &str) -> Option<String> {
        let chunks = chunks_of(source, language, name);
        assert_eq!(chunks.len(), 1, "{name}: {chunks:?}");
        chunks[0].parent_name.clone()
    }

    #[test]
    fn test_short_function_single_chunk() {
        let chunks = chunks_of(b"fn foo() {\n    x + 1\n}", Language::Rust, "src/lib.rs");

        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].chunk_index, 0);
        assert_eq!(chunks[0].total_chunks, 1);
        assert_eq!(chunks[0].symbol_name, "foo");
        assert_eq!(chunks[0].file_path, "src/lib.rs");
    }

    #[test]
    fn test_long_function_splits() {
        let mut body = String::from("fn long_func() {\n");
        for i in 0..60 {
            body.push_str(&format!("    let x{i} = {i};\n"));
        }
        body.push('}');

        let chunks = chunks_of(body.as_bytes(), Language::Rust, "src/lib.rs");

        assert!(
            chunks.len() > 1,
            "expected multiple chunks, got {}",
            chunks.len()
        );
        assert!(chunks.iter().all(|c| c.total_chunks == chunks.len() as u32));
        assert!(chunks.iter().all(|c| c.symbol_name == "long_func"));
        for (i, chunk) in chunks.iter().enumerate() {
            assert_eq!(chunk.chunk_index, i as u32);
        }
    }

    #[test]
    fn test_parent_name_from_impl() {
        let source = b"struct Foo {}\nimpl Foo {\n    fn bar() {\n        1\n    }\n}";
        assert_eq!(
            parent_of(source, Language::Rust, "src/lib.rs").as_deref(),
            Some("Foo")
        );
    }

    #[test]
    fn test_no_parent_for_free_function() {
        assert!(parent_of(b"fn free() { 1 }", Language::Rust, "src/lib.rs").is_none());
    }

    #[test]
    fn test_format_chunk_text_simple() {
        let chunk = Chunk {
            file_path: "src/lib.rs".to_string(),
            symbol_name: "foo".to_string(),
            symbol_type: "function".to_string(),
            parent_name: None,
            signature: "fn foo()".to_string(),
            content: "fn foo() { 1 }".to_string(),
            definition_line: 1,
            definition_ordinal: 0,
            start_line: 1,
            end_line: 1,
            chunk_index: 0,
            total_chunks: 1,
            is_test: false,
        };

        let text = format_chunk_text(&chunk);
        assert_eq!(text, "[src/lib.rs] foo\nfn foo() { 1 }");
    }

    #[test]
    fn test_format_chunk_text_with_parent_and_index() {
        let chunk = Chunk {
            file_path: "src/lib.rs".to_string(),
            symbol_name: "bar".to_string(),
            symbol_type: "function".to_string(),
            parent_name: Some("Foo".to_string()),
            signature: "fn bar()".to_string(),
            content: "fn bar() { code }".to_string(),
            definition_line: 5,
            definition_ordinal: 0,
            start_line: 5,
            end_line: 10,
            chunk_index: 1,
            total_chunks: 3,
            is_test: false,
        };

        let text = format_chunk_text(&chunk);
        assert!(text.starts_with("[src/lib.rs] Foo::bar (2/3)\n"));
    }

    #[test]
    fn test_split_at_boundaries_short() {
        let body = "fn foo() {\n    x + 1\n}";
        let result = split_at_statement_boundaries(body, 1);
        assert_eq!(result.len(), 1);
    }

    #[test]
    fn test_file_without_functions_has_no_chunks() {
        assert!(chunks_of(b"const LIMIT: u32 = 1;\n", Language::Rust, "test.rs").is_empty());
    }

    #[test]
    fn test_parent_detection_go() {
        let source = b"package main\ntype Server struct{}\nfunc (s *Server) Start() {\n\treturn\n}";
        assert_eq!(
            parent_of(source, Language::Go, "main.go").as_deref(),
            Some("Server")
        );
    }

    #[test]
    fn test_parent_detection_python() {
        let source = b"class Foo:\n    def bar(self):\n        pass\n";
        assert_eq!(
            parent_of(source, Language::Python, "test.py").as_deref(),
            Some("Foo")
        );
    }

    #[test]
    fn test_parent_detection_typescript() {
        let source = b"class Widget {\n    render() {\n        return 1;\n    }\n}";
        assert_eq!(
            parent_of(source, Language::TypeScript, "test.ts").as_deref(),
            Some("Widget")
        );
    }

    #[test]
    fn test_parent_detection_tsx_and_jsx() {
        let source = b"class Widget {\n    render() {\n        return 1;\n    }\n}";
        for (language, name) in [(Language::Tsx, "test.tsx"), (Language::Jsx, "test.jsx")] {
            assert_eq!(
                parent_of(source, language, name).as_deref(),
                Some("Widget"),
                "{name}"
            );
        }
    }

    #[test]
    fn test_parent_detection_javascript() {
        let source = b"class Widget {\n    render() {\n        return 1;\n    }\n}";
        assert_eq!(
            parent_of(source, Language::JavaScript, "test.js").as_deref(),
            Some("Widget")
        );
    }

    #[test]
    fn test_parent_detection_java() {
        let source = b"class Service {\n    void run() {\n        return;\n    }\n}";
        assert_eq!(
            parent_of(source, Language::Java, "Test.java").as_deref(),
            Some("Service")
        );
    }

    #[test]
    fn test_parent_detection_cpp() {
        let source = b"class Engine {\npublic:\n    void start() {\n        return;\n    }\n};";
        assert_eq!(
            parent_of(source, Language::Cpp, "test.cpp").as_deref(),
            Some("Engine")
        );
    }

    #[test]
    fn test_parent_detection_c_struct() {
        let source = b"struct Point { int x; int y; };\nvoid draw() { return; }";
        assert!(parent_of(source, Language::C, "test.c").is_none());
    }

    #[test]
    fn test_parent_detection_ruby() {
        let source = b"class Dog\n  def bark\n    puts 'woof'\n  end\nend";
        assert_eq!(
            parent_of(source, Language::Ruby, "test.rb").as_deref(),
            Some("Dog")
        );
    }

    #[test]
    fn test_parent_detection_php() {
        let source =
            b"<?php\nclass Controller {\n    function index() {\n        return 1;\n    }\n}";
        assert_eq!(
            parent_of(source, Language::Php, "test.php").as_deref(),
            Some("Controller")
        );
    }

    #[test]
    fn test_parent_detection_csharp() {
        let source = b"class Handler {\n    void Process() {\n        return;\n    }\n}";
        assert_eq!(
            parent_of(source, Language::CSharp, "test.cs").as_deref(),
            Some("Handler")
        );
    }

    #[test]
    fn test_parent_detection_bash_none() {
        let source = b"#!/bin/bash\nmy_func() {\n    echo hello\n}";
        assert!(parent_of(source, Language::Bash, "test.sh").is_none());
    }

    #[test]
    fn test_impl_trait_for_type_uses_type_not_trait() {
        let source =
            b"trait Display {}\nimpl Display for Foo {\n    fn fmt() {\n        return;\n    }\n}";
        assert_eq!(
            parent_of(source, Language::Rust, "src/lib.rs").as_deref(),
            Some("Foo")
        );
    }

    #[test]
    fn test_two_definitions_of_one_name_on_one_line_have_two_ordinals() {
        let source = b"function same() {} function same() {}\n";
        let facts = facts_of(source, Language::JavaScript, "test.js");
        let symbols = searchable_symbols(&facts);

        assert_eq!(definition_ordinals(&symbols), [0, 1]);
    }
}
