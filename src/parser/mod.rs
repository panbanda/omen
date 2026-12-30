//! Tree-sitter based multi-language parser.

pub mod header;
pub mod queries;
pub mod vue;

#[cfg(test)]
pub(crate) mod deep;

#[cfg(test)]
mod kind_lint;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use tree_sitter::{Language as TsLanguage, Parser as TsParser, Tree};

use crate::core::{Error, HeaderLanguage, Language, Result, SourceFile};

// Thread-local parser cache to avoid lock contention in parallel parsing.
// Each rayon worker thread gets its own set of parsers.
thread_local! {
    static THREAD_PARSERS: RefCell<HashMap<Language, TsParser>> = RefCell::new(HashMap::new());
}

/// Thread-safe parser for multi-language parsing.
/// Uses thread-local storage to enable lock-free parallel parsing.
pub struct Parser;

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    /// Create a new parser.
    pub fn new() -> Self {
        Self
    }

    /// Parse a file and return the syntax tree.
    pub fn parse_file(&self, path: impl AsRef<Path>) -> Result<ParseResult> {
        let file = SourceFile::load(path)?;
        self.parse_source(&file)
    }

    /// Parse source content.
    pub fn parse_source(&self, file: &SourceFile) -> Result<ParseResult> {
        self.parse(&file.content, file.language, &file.path)
    }

    /// Parse content with explicit language.
    ///
    /// For a `.h` file, C means that the content selects C or C++, see
    /// `header`. `ParseResult::language` is the language of the tree.
    pub fn parse(&self, content: &[u8], lang: Language, path: &Path) -> Result<ParseResult> {
        if vue::is_component(path) {
            return self.parse_component(content, path);
        }
        let mut tree = Self::parse_text(content, lang, path)?;
        let mut language = lang;
        if lang == Language::C {
            let setting = HeaderLanguage::of_process();
            (tree, language) = header::select(setting, path, content, tree, || {
                Self::parse_text(content, Language::Cpp, path)
            })?;
        }
        Ok(ParseResult {
            tree: Arc::new(tree),
            source: content.to_vec(),
            language,
            path: path.to_path_buf(),
            component: None,
        })
    }

    /// Parses the translation of a component. See `vue`. When the code of the
    /// template does not parse, the tree has only the script.
    fn parse_component(&self, content: &[u8], path: &Path) -> Result<ParseResult> {
        let translation = vue::translate(content).ok_or_else(|| Error::Parse {
            path: path.to_path_buf(),
            message: "The script of the component has a language that is not supported".to_string(),
        })?;
        let language = translation.language;
        let mut abstention = translation.abstention.clone();
        let mut source = translation.text.clone();
        let mut tree = Self::parse_text(&source, language, path)?;
        if let Some(template) = &translation.template {
            if has_error_in(tree.root_node(), template) {
                abstention = Some("the code of the template does not parse".to_string());
                source = translation.script_text();
                tree = Self::parse_text(&source, language, path)?;
            } else if !translation.uses.is_empty() {
                let bindings = vue::top_level_bindings(tree.root_node(), &source);
                let unbound = |used: &&vue::ScriptUse| match used.kind {
                    vue::UseKind::Directive => !bindings.values.contains(&used.name),
                    vue::UseKind::Component => !bindings.imports.contains(&used.name),
                };
                if translation
                    .uses
                    .iter()
                    .any(|used| used.kind == vue::UseKind::Component && unbound(&used))
                {
                    abstention = Some("the template has a dynamic component".to_string());
                    source = translation.script_text();
                    tree = Self::parse_text(&source, language, path)?;
                } else {
                    let mut blanked = false;
                    for used in translation.uses.iter().filter(unbound) {
                        source[used.range.clone()].fill(b' ');
                        blanked = true;
                    }
                    if blanked {
                        tree = Self::parse_text(&source, language, path)?;
                    }
                }
            }
        }
        Ok(ParseResult {
            tree: Arc::new(tree),
            source,
            language,
            path: path.to_path_buf(),
            component: Some(vue::Facts {
                content_hash: *blake3::hash(content).as_bytes(),
                abstention,
            }),
        })
    }

    /// Parses `content`, which is the source of `original` after `edit`. The
    /// parser uses the parts of the tree of `original` that did not change, so
    /// the work does not grow with the size of the file.
    pub fn parse_edited(
        &self,
        original: &ParseResult,
        content: &[u8],
        edit: &tree_sitter::InputEdit,
    ) -> Result<Tree> {
        let mut tree = Tree::clone(&original.tree);
        tree.edit(edit);
        Self::parse_after(content, original.language, &original.path, Some(&tree))
    }

    fn parse_text(content: &[u8], lang: Language, path: &Path) -> Result<Tree> {
        Self::parse_after(content, lang, path, None)
    }

    fn parse_after(
        content: &[u8],
        lang: Language,
        path: &Path,
        earlier: Option<&Tree>,
    ) -> Result<Tree> {
        let ts_lang = get_tree_sitter_language(lang)?;
        THREAD_PARSERS.with(|parsers| {
            let mut parsers = parsers.borrow_mut();
            let parser = parsers.entry(lang).or_insert_with(|| {
                let mut p = TsParser::new();
                p.set_language(&ts_lang).expect("Language should be valid");
                p
            });

            parser.parse(content, earlier).ok_or_else(|| Error::Parse {
                path: path.to_path_buf(),
                message: "Failed to parse file".to_string(),
            })
        })
    }
}

/// A node of the tree in `range` is an error, or a node that the parser added.
fn has_error_in(node: tree_sitter::Node<'_>, range: &std::ops::Range<usize>) -> bool {
    let can_hold = |node: &tree_sitter::Node<'_>| {
        node.has_error() && node.end_byte() > range.start && node.start_byte() < range.end
    };
    // A stack in place of recursion, because a template expression can nest to any depth.
    let mut pending: Vec<tree_sitter::Node<'_>> = Some(node).filter(can_hold).into_iter().collect();
    while let Some(node) = pending.pop() {
        if node.is_error() || node.is_missing() {
            return true;
        }
        let mut cursor = node.walk();
        pending.extend(node.children(&mut cursor).filter(can_hold));
    }
    false
}

/// Result of parsing a source file.
#[derive(Debug, Clone)]
pub struct ParseResult {
    /// The parsed syntax tree.
    pub tree: Arc<Tree>,
    /// The text that the tree is of. For a Vue component it is the translation
    /// of the file, see `vue`: it has the length of the file, and each byte of
    /// the script is at its position.
    pub source: Vec<u8>,
    /// Detected language.
    pub language: Language,
    /// File path.
    pub path: std::path::PathBuf,
    /// The facts of a Vue component, or `None` for a file of a language.
    pub component: Option<vue::Facts>,
}

impl ParseResult {
    /// Get the root node of the tree.
    pub fn root_node(&self) -> tree_sitter::Node<'_> {
        self.tree.root_node()
    }

    /// Get text for a node.
    pub fn node_text(&self, node: &tree_sitter::Node<'_>) -> &str {
        node.utf8_text(&self.source).unwrap_or("")
    }
}

/// Get tree-sitter language for a Language enum value.
pub fn get_tree_sitter_language(lang: Language) -> Result<TsLanguage> {
    let ts_lang = match lang {
        Language::Go => tree_sitter_go::LANGUAGE,
        Language::Rust => tree_sitter_rust::LANGUAGE,
        Language::Python => tree_sitter_python::LANGUAGE,
        Language::TypeScript | Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX,
        Language::JavaScript | Language::Jsx => tree_sitter_javascript::LANGUAGE,
        Language::Java => tree_sitter_java::LANGUAGE,
        Language::C => tree_sitter_c::LANGUAGE,
        Language::Cpp => tree_sitter_cpp::LANGUAGE,
        Language::CSharp => tree_sitter_c_sharp::LANGUAGE,
        Language::Ruby => tree_sitter_ruby::LANGUAGE,
        Language::Php => tree_sitter_php::LANGUAGE_PHP,
        Language::Bash => tree_sitter_bash::LANGUAGE,
    };
    Ok(ts_lang.into())
}

/// A function extracted from the AST.
///
/// `name` is for display. `binding_name` is the name callers can actually
/// reach the function by, which is not always the same thing: in
/// `const h = function named() {}` callers use `h`, while `named` is only
/// visible inside the body. Anything that indexes symbols -- dead code, the
/// repo map, outlines, semantic search -- must key off `binding_name` and
/// skip functions where it is `None`. Complexity, which measures code
/// rather than names, uses every function regardless.
#[derive(Debug, Clone, Default)]
pub struct FunctionNode {
    /// Function name, for display. Falls back to the intrinsic name and then
    /// to `<anonymous>:<line>` when there is no binding.
    pub name: String,
    /// The externally callable name, or `None` for a callback or an IIFE.
    pub binding_name: Option<String>,
    /// Whether this function has a `binding_name`.
    pub is_bound: bool,
    /// Start line (1-indexed).
    pub start_line: u32,
    /// End line (1-indexed).
    pub end_line: u32,
    /// Byte range of the function body (start, end).
    pub body_byte_range: Option<(usize, usize)>,
}

/// Extract functions from a parse result.
pub fn extract_functions(result: &ParseResult) -> Vec<FunctionNode> {
    let mut functions = Vec::new();
    // The ancestors of the node of the cursor, the nearest last. `Node::parent` searches from
    // the root, so the walk gives the ancestors that it knows.
    let mut ancestors: Vec<tree_sitter::Node<'_>> = Vec::new();
    // The number of functions around the node, and for each ancestor whether it is a function.
    let mut functions_around = 0usize;
    let mut is_function: Vec<bool> = Vec::new();
    let mut cursor = result.root_node().walk();
    loop {
        let node = cursor.node();
        let parents = ancestors.iter().rev().copied();
        let function = function_at(&node, functions_around > 0, parents, result);
        let found = function.is_some();
        functions.extend(function);
        if cursor.goto_first_child() {
            ancestors.push(node);
            is_function.push(found);
            functions_around += usize::from(found);
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return functions;
            }
            ancestors.pop();
            functions_around -= usize::from(is_function.pop().unwrap_or(false));
        }
    }
}

/// The function that starts at the node, or `None` when the node does not
/// start a function of its own.
///
/// An anonymous function in a different function is a part of that function.
/// Outside each function it is a function of its own, with the name
/// `<anonymous>:<line>`. In JavaScript and TypeScript, each function value is
/// a function of its own. `ancestors` gives the parent of the node, then the
/// parent of the parent, and so on.
pub fn function_at<'tree>(
    node: &tree_sitter::Node<'tree>,
    in_function: bool,
    ancestors: impl IntoIterator<Item = tree_sitter::Node<'tree>>,
    result: &ParseResult,
) -> Option<FunctionNode> {
    if is_function_node(node, &result.source, result.language) {
        return extract_function_info(node, ancestors, &result.source, result.language);
    }
    if in_function || !is_anonymous_function(node, &result.source, result.language) {
        return None;
    }
    let start_line = node.start_position().row as u32 + 1;
    Some(FunctionNode {
        name: format!("<anonymous>:{start_line}"),
        binding_name: None,
        is_bound: false,
        start_line,
        end_line: node.end_position().row as u32 + 1,
        body_byte_range: function_body_byte_range(node),
    })
}

/// Whether the node is a function that the reports show as its own function.
///
/// A C# accessor without a body, as in `{ get; set; }`, has no code. A C#
/// property is a function only when it has the body of its `get` accessor, as
/// `int Size => count;` has. A C or C++ node without a function name comes
/// from a macro that the grammar cannot read.
pub fn is_function_node(node: &tree_sitter::Node<'_>, source: &[u8], lang: Language) -> bool {
    let kind = node.kind();
    if !get_function_node_types(lang).contains(&kind) {
        return false;
    }
    match (lang, kind) {
        (Language::CSharp, "property_declaration" | "indexer_declaration") => {
            expression_body(node).is_some()
        }
        (Language::CSharp, "accessor_declaration") | (Language::Php, "property_hook") => {
            node.child_by_field_name("body").is_some()
        }
        (Language::C | Language::Cpp, _) => extract_c_function_name(node, source).is_some(),
        _ => true,
    }
}

/// Whether the node is a function value without a name that is a part of the
/// function that contains it: a closure or a lambda. A Ruby block is not one:
/// it shares the scope of its method.
pub fn is_anonymous_function(node: &tree_sitter::Node<'_>, source: &[u8], lang: Language) -> bool {
    let kind = node.kind();
    if !node.is_named() || !get_anonymous_function_node_types(lang).contains(&kind) {
        return false;
    }
    // The Ruby calls `lambda { }`, `proc { }`, and `Proc.new { }` make a
    // function value from their block.
    if lang == Language::Ruby && kind == "call" {
        if node.child_by_field_name("block").is_none() {
            return false;
        }
        let text = |field: &str| {
            node.child_by_field_name(field)
                .and_then(|part| part.utf8_text(source).ok())
        };
        return matches!(
            (text("receiver"), text("method")),
            (None, Some("lambda" | "proc")) | (Some("Proc"), Some("new"))
        );
    }
    true
}

/// The body of a C# property or indexer that has only the expression of its
/// `get` accessor.
fn expression_body<'tree>(node: &tree_sitter::Node<'tree>) -> Option<tree_sitter::Node<'tree>> {
    node.child_by_field_name("value")
        .filter(|value| value.kind() == "arrow_expression_clause")
}

/// What a walk does after it visits a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Walk {
    /// Go into the children of the node.
    Children,
    /// Do not go into the children of the node.
    SkipChildren,
    /// Stop the walk.
    Stop,
}

/// Visit `root` and each node below it in pre-order, which is the order of a
/// recursive walk. The walk uses a cursor and not recursion, because generated
/// source can have a very deep tree.
pub fn walk_preorder<'tree>(
    root: tree_sitter::Node<'tree>,
    mut visit: impl FnMut(tree_sitter::Node<'tree>) -> Walk,
) {
    let mut cursor = root.walk();
    loop {
        match visit(cursor.node()) {
            Walk::Stop => return,
            Walk::Children if cursor.goto_first_child() => continue,
            _ => {}
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

/// The first node in pre-order, `root` or a node below it, for which `test`
/// is true.
pub fn find_preorder<'tree>(
    root: tree_sitter::Node<'tree>,
    mut test: impl FnMut(tree_sitter::Node<'tree>) -> bool,
) -> Option<tree_sitter::Node<'tree>> {
    let mut found = None;
    walk_preorder(root, |node| {
        if test(node) {
            found = Some(node);
            Walk::Stop
        } else {
            Walk::Children
        }
    });
    found
}

/// The node kinds of the functions that the reports show as their own
/// function. `is_function_node` gives the conditions that some kinds have.
pub fn get_function_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Go => &["function_declaration", "method_declaration"],
        Language::Rust => &["function_item"],
        Language::Python => &["function_definition"],
        // TypeScript's bodyless `function_signature`, `method_signature`
        // and `abstract_method_signature` are deliberately absent: they
        // declare a type, not an implementation, so there is no body to
        // measure.
        Language::TypeScript | Language::JavaScript | Language::Tsx | Language::Jsx => &[
            "function_declaration",
            "generator_function_declaration",
            "method_definition",
            "arrow_function",
            "function_expression",
            "generator_function",
        ],
        Language::Java => &[
            "method_declaration",
            "constructor_declaration",
            "compact_constructor_declaration",
        ],
        Language::CSharp => &[
            "method_declaration",
            "constructor_declaration",
            "destructor_declaration",
            "operator_declaration",
            "conversion_operator_declaration",
            "local_function_statement",
            "accessor_declaration",
            "property_declaration",
            "indexer_declaration",
        ],
        Language::C | Language::Cpp => &["function_definition"],
        Language::Ruby => &["method", "singleton_method"],
        Language::Php => &["function_definition", "method_declaration", "property_hook"],
        Language::Bash => &["function_definition"],
    }
}

/// The node kinds of the functions without a name that are a part of the
/// function that contains them. See `is_anonymous_function`. JavaScript and
/// TypeScript have none, because each function value is its own function.
pub fn get_anonymous_function_node_types(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Go => &["func_literal"],
        Language::Rust => &["closure_expression"],
        Language::Python => &["lambda"],
        Language::Java | Language::Cpp => &["lambda_expression"],
        Language::CSharp => &["lambda_expression", "anonymous_method_expression"],
        Language::Ruby => &["lambda", "call"],
        Language::Php => &["anonymous_function", "arrow_function"],
        Language::TypeScript
        | Language::JavaScript
        | Language::Tsx
        | Language::Jsx
        | Language::C
        | Language::Bash => &[],
    }
}

/// Whether `lang` uses the JavaScript/TypeScript grammar family.
fn is_js_family(lang: Language) -> bool {
    matches!(
        lang,
        Language::JavaScript | Language::TypeScript | Language::Tsx | Language::Jsx
    )
}

/// The JS-family node kinds whose own `name` field *is* their binding, because
/// the declaration introduces the name into the surrounding scope.
const JS_DECLARATION_KINDS: &[&str] = &[
    "function_declaration",
    "generator_function_declaration",
    "method_definition",
];

/// A JS/TS function's externally visible binding.
struct JsBinding {
    name: String,
}

/// Whether `child` occupies `parent`'s `field` slot.
fn occupies_field(
    parent: &tree_sitter::Node<'_>,
    field: &str,
    child: &tree_sitter::Node<'_>,
) -> bool {
    parent
        .child_by_field_name(field)
        .is_some_and(|slot| slot.id() == child.id())
}

/// Resolve the name a JS/TS function expression is bound to in its enclosing
/// scope, e.g. `f` in `const f = () => {}`.
///
/// The walk is deliberately shallow and guarded: it ascends only through
/// wrappers that do not change what the expression is bound to, and then
/// inspects exactly one parent, requiring that the function occupies that
/// parent's value slot. Searching further up would name the callback in
/// `const f = xs.map(x => x)` after `f`.
///
/// `ancestors` gives the parent of the node, then the parent of the parent,
/// and so on. `Node::parent` searches from the root, so a walk gives the
/// ancestors that it knows.
fn resolve_js_binding<'tree>(
    node: &tree_sitter::Node<'tree>,
    ancestors: impl IntoIterator<Item = tree_sitter::Node<'tree>>,
    source: &[u8],
) -> Option<JsBinding> {
    let mut current = *node;
    let mut ancestors = ancestors.into_iter();
    let parent = loop {
        let parent = ancestors.next()?;
        match parent.kind() {
            "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression" => current = parent,
            _ => break parent,
        }
    };
    let name = match parent.kind() {
        "variable_declarator" if occupies_field(&parent, "value", &current) => {
            let name_node = parent.child_by_field_name("name")?;
            // A destructuring pattern binds no single name.
            if name_node.kind() != "identifier" {
                return None;
            }
            node_text(&name_node, source)?
        }
        // An object-literal property is only reachable through its object,
        // and usage collection tracks bare identifiers rather than property
        // access -- so binding these would make every entry of a mock or
        // config object read as "no references found".
        "pair" => return None,
        // TypeScript and JavaScript name the class-field slot differently.
        "public_field_definition" if occupies_field(&parent, "value", &current) => {
            static_property_name(&parent.child_by_field_name("name")?, source)?
        }
        "field_definition" if occupies_field(&parent, "value", &current) => {
            static_property_name(&parent.child_by_field_name("property")?, source)?
        }
        "assignment_expression" if occupies_field(&parent, "right", &current) => {
            let left = parent.child_by_field_name("left")?;
            match left.kind() {
                "identifier" => node_text(&left, source)?,
                "member_expression" => node_text(&left.child_by_field_name("property")?, source)?,
                // `obj[k] = ...` has no static name.
                _ => return None,
            }
        }
        // Only a default export fills the `value` slot. TypeScript's
        // `export = () => {}` attaches the function as an unnamed child, so
        // the field guard correctly excludes it.
        "export_statement" if occupies_field(&parent, "value", &current) => "default".to_string(),
        _ => return None,
    };

    Some(JsBinding { name })
}

/// A property key usable as a static name, or `None` for anything callers
/// cannot reach with plain `obj.name` syntax.
///
/// Computed keys (`[makeName()]`) are not names at all. String keys are names
/// but can only be called as `obj["k"]()`, which the call-graph consumers do
/// not resolve -- binding one would make the function look dead.
fn static_property_name(key: &tree_sitter::Node<'_>, source: &[u8]) -> Option<String> {
    match key.kind() {
        "property_identifier" | "private_property_identifier" => node_text(key, source),
        _ => None,
    }
}

fn node_text(node: &tree_sitter::Node<'_>, source: &[u8]) -> Option<String> {
    node.utf8_text(source).ok().map(|text| text.to_string())
}

/// The name a function-like node is bound to in its enclosing scope, or
/// `None` when it has no external binding.
///
/// Exposed so consumers that track a call graph can name the function a call
/// was made from, which for `const f = () => { ... }` lives on the binding
/// rather than on the function node.
///
/// `ancestors` gives the parent of the node, then the parent of the parent,
/// and so on. Only a JavaScript or TypeScript node reads them.
pub fn function_binding_name<'tree>(
    node: &tree_sitter::Node<'tree>,
    ancestors: impl IntoIterator<Item = tree_sitter::Node<'tree>>,
    source: &[u8],
    lang: Language,
) -> Option<String> {
    if is_js_family(lang) {
        resolve_js_binding(node, ancestors, source)
            .map(|binding| binding.name)
            .or_else(|| {
                JS_DECLARATION_KINDS
                    .contains(&node.kind())
                    .then(|| find_child_by_field(node, "name", source))?
            })
    } else {
        find_child_by_field(node, "name", source)
    }
}

fn extract_function_info<'tree>(
    node: &tree_sitter::Node<'tree>,
    ancestors: impl IntoIterator<Item = tree_sitter::Node<'tree>>,
    source: &[u8],
    lang: Language,
) -> Option<FunctionNode> {
    let start_line = node.start_position().row as u32 + 1;

    let (name, binding_name) = if is_js_family(lang) {
        // The function's own name, where the grammar gives it one. Note this
        // must not fall back to a bare `identifier` child the way the other
        // languages do: an arrow function's single unparenthesised parameter
        // is exactly such a child, and matching it names the function after
        // its own parameter.
        let intrinsic = find_child_by_field(node, "name", source);
        let binding = resolve_js_binding(node, ancestors, source);

        let binding_name = binding.as_ref().map(|b| b.name.clone()).or_else(|| {
            if !JS_DECLARATION_KINDS.contains(&node.kind()) {
                return None;
            }
            // `class C { [makeName()]() {} }` declares no static name.
            if node.kind() == "method_definition" {
                static_property_name(&node.child_by_field_name("name")?, source)
            } else {
                intrinsic.clone()
            }
        });

        let name = binding_name
            .clone()
            .or_else(|| intrinsic.clone())
            .unwrap_or_else(|| format!("<anonymous>:{start_line}"));

        (name, binding_name)
    } else {
        let name = member_function_name(node, ancestors, source)
            .or_else(|| find_child_by_field(node, "name", source))
            .or_else(|| find_named_child(node, "identifier", source))
            .or_else(|| find_named_child(node, "property_identifier", source))
            .or_else(|| {
                // C and C++ place the function name inside a declarator chain:
                // function_definition -> declarator (function_declarator) -> declarator (identifier)
                // Walk the declarator chain until we find an identifier.
                if matches!(lang, Language::C | Language::Cpp) {
                    extract_c_function_name(node, source)
                } else {
                    None
                }
            })?;

        (name.clone(), Some(name))
    };

    Some(FunctionNode {
        name,
        is_bound: binding_name.is_some(),
        binding_name,
        start_line,
        end_line: node.end_position().row as u32 + 1,
        body_byte_range: function_body_byte_range(node),
    })
}

/// The name of a C# or PHP function that has no name of its own: an accessor
/// (`Size.get`, `this[].set`), a destructor (`~Shop`), an operator
/// (`operator +`), a conversion (`operator int`), and a PHP property hook
/// (`size.get`).
fn member_function_name<'tree>(
    node: &tree_sitter::Node<'tree>,
    ancestors: impl IntoIterator<Item = tree_sitter::Node<'tree>>,
    source: &[u8],
) -> Option<String> {
    let of_property = |property: tree_sitter::Node<'_>| match property.kind() {
        "indexer_declaration" => Some("this[]".to_string()),
        _ => find_child_by_field(&property, "name", source),
    };
    match node.kind() {
        "destructor_declaration" => {
            find_child_by_field(node, "name", source).map(|name| format!("~{name}"))
        }
        "operator_declaration" => {
            find_child_by_field(node, "operator", source).map(|name| format!("operator {name}"))
        }
        "conversion_operator_declaration" => {
            find_child_by_field(node, "type", source).map(|name| format!("operator {name}"))
        }
        "property_declaration" | "indexer_declaration" => {
            of_property(*node).map(|name| format!("{name}.get"))
        }
        "accessor_declaration" => {
            let accessor = find_child_by_field(node, "name", source)?;
            // The accessor list is the parent.
            let property = ancestors.into_iter().nth(1)?;
            of_property(property).map(|name| format!("{name}.{accessor}"))
        }
        "property_hook" => {
            let hook = find_named_child(node, "name", source)?;
            let property = ancestors.into_iter().nth(1)?;
            let name = find_child_by_field(&property, "name", source).or_else(|| {
                let element = find_node_child(&property, "property_element")?;
                find_child_by_field(&element, "name", source)
            })?;
            Some(format!("{}.{hook}", name.trim_start_matches('$')))
        }
        _ => None,
    }
}

/// Get a function-like node's body node, if present.
///
/// Shared by `extract_function_info` (to populate
/// `FunctionNode::body_byte_range`) and by the complexity analyzer (to
/// re-locate the exact same AST node later by byte range). Using the same
/// lookup in both places guarantees the two stay in sync.
fn function_body_node<'a>(node: &tree_sitter::Node<'a>) -> Option<tree_sitter::Node<'a>> {
    node.child_by_field_name("body")
        .or_else(|| find_node_child(node, "block"))
        .or_else(|| expression_body(node))
}

/// Get the byte range of a function-like node's body, if present.
///
/// This uniquely identifies the specific function/method definition a
/// `FunctionNode` was extracted from, even when several functions share a
/// start line -- e.g. multiple functions on one line in minified/generated
/// code, or a nested function whose declaration starts on the same line as
/// its enclosing function. Line numbers alone cannot disambiguate those
/// cases; byte ranges always can.
pub fn function_body_byte_range(node: &tree_sitter::Node<'_>) -> Option<(usize, usize)> {
    function_body_node(node).map(|b| (b.start_byte(), b.end_byte()))
}

/// Recursively walk a C/C++ declarator chain to find the function name.
///
/// In tree-sitter-c/cpp, `function_definition` has a `declarator` field that
/// points to a `function_declarator`.  That node in turn has a `declarator`
/// field that is the actual `identifier`.  This function recurses through
/// `function_declarator` and `pointer_declarator` nodes until it reaches an
/// `identifier`.
fn extract_c_function_name(node: &tree_sitter::Node<'_>, source: &[u8]) -> Option<String> {
    fn recurse_declarator(decl: tree_sitter::Node<'_>, source: &[u8]) -> Option<String> {
        // A stack in place of recursion, because a declarator can have any
        // number of pointer levels. The flag tells that a function declarator
        // contains the node.
        let mut pending = vec![(decl, false)];
        while let Some((decl, in_function)) = pending.pop() {
            match decl.kind() {
                // A method in a class body has a `field_identifier`. The index gives
                // these names too, so the two reports name a function the same way.
                "identifier" | "field_identifier" | "destructor_name" | "operator_name" => {
                    if let Ok(name) = decl.utf8_text(source) {
                        return Some(name.to_string());
                    }
                }
                // `A::B::m` and `free<int>` are named by their last name.
                "qualified_identifier" | "template_function" => {
                    pending.extend(
                        decl.child_by_field_name("name")
                            .map(|name| (name, in_function)),
                    );
                }
                // `operator const int*()` has the type in place of a name.
                "operator_cast" => return operator_cast_name(decl, source),
                // Without a function declarator, as in a misparse of the macro
                // call `if ISZERO(dn) {`, the name in the parentheses is not the
                // name of a function.
                "parenthesized_declarator" if !in_function => {}
                "function_declarator"
                | "pointer_declarator"
                | "reference_declarator"
                | "parenthesized_declarator"
                | "abstract_declarator" => {
                    let in_function = in_function || decl.kind() == "function_declarator";
                    // Try the named `declarator` field first, then each named child
                    if let Some(inner) = decl.child_by_field_name("declarator") {
                        pending.push((inner, in_function));
                    } else {
                        let children: Vec<_> = decl.named_children(&mut decl.walk()).collect();
                        pending
                            .extend(children.into_iter().rev().map(|child| (child, in_function)));
                    }
                }
                _ => {}
            }
        }
        None
    }

    // Walk the `declarator` field of the function_definition
    if let Some(decl) = node.child_by_field_name("declarator") {
        return recurse_declarator(decl, source);
    }
    None
}

/// The text of a conversion operator before its parameters, with each run of
/// spaces as one space: `operator const int*() const` gives `operator const int*`.
fn operator_cast_name(cast: tree_sitter::Node<'_>, source: &[u8]) -> Option<String> {
    let mut declarator = cast.child_by_field_name("declarator")?;
    let parameters = loop {
        if let Some(parameters) = declarator.child_by_field_name("parameters") {
            break parameters;
        }
        declarator = declarator.child_by_field_name("declarator")?;
    };
    let text = std::str::from_utf8(source.get(cast.start_byte()..parameters.start_byte())?).ok()?;
    Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn find_child_by_field(node: &tree_sitter::Node<'_>, field: &str, source: &[u8]) -> Option<String> {
    node.child_by_field_name(field)
        .and_then(|n| n.utf8_text(source).ok())
        .map(|s| s.to_string())
}

fn find_named_child(node: &tree_sitter::Node<'_>, kind: &str, source: &[u8]) -> Option<String> {
    for child in node.children(&mut node.walk()) {
        if child.kind() == kind {
            return child.utf8_text(source).ok().map(|s| s.to_string());
        }
    }
    None
}

fn find_node_child<'a>(node: &tree_sitter::Node<'a>, kind: &str) -> Option<tree_sitter::Node<'a>> {
    node.children(&mut node.walk())
        .find(|&child| child.kind() == kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The time of `extract_functions` on `size` nested arrow functions, without the parse.
    fn functions_of_nested_arrows_at(size: usize) -> std::time::Duration {
        let source = format!("const f = {}1;\n", "() => ".repeat(size));
        let result = Parser::new()
            .parse(source.as_bytes(), Language::TypeScript, Path::new("a.ts"))
            .unwrap();
        let started = crate::index::timing::Stopwatch::start();
        let functions = extract_functions(&result);
        let elapsed = started.elapsed();
        assert_eq!(functions.len(), size);
        assert_eq!(functions[0].name, "f");
        elapsed
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_nested_arrow_functions_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly(
            "nested arrow functions",
            5_000,
            functions_of_nested_arrows_at,
        );
    }

    #[test]
    fn test_parser_default() {
        let parser = Parser;
        let content = b"fn main() {}";
        let result = parser.parse(content, Language::Rust, Path::new("main.rs"));
        assert!(result.is_ok());
    }

    #[test]
    fn test_a_component_parses_with_the_grammar_of_its_script() {
        let content = "<template>\n  <MyButton :label=\"title\" @click=\"save\"/>\n</template>\n\n<script setup lang=\"ts\">\nimport MyButton from './MyButton.vue';\nconst title: string = 'a';\nfunction save() {}\n</script>\n";
        let result = Parser::new()
            .parse(
                content.as_bytes(),
                Language::TypeScript,
                Path::new("App.vue"),
            )
            .unwrap();
        assert_eq!(result.language, Language::TypeScript);
        assert_eq!(result.source.len(), content.len());
        assert!(!result.root_node().has_error());
        let component = result.component.as_ref().unwrap();
        assert_eq!(component.abstention, None);
        assert_eq!(
            component.content_hash,
            *blake3::hash(content.as_bytes()).as_bytes()
        );
        let save = content.find("function save").unwrap();
        let node = result
            .root_node()
            .descendant_for_byte_range(save, save + 8)
            .unwrap();
        assert_eq!(node.start_position().row, 7);
    }

    #[test]
    fn test_a_template_that_does_not_parse_abstains_and_keeps_the_script() {
        let content = "<template><p>{{ a + }}</p></template>\n<script setup lang=\"ts\">\nconst a = 1\n</script>\n";
        let result = Parser::new()
            .parse(
                content.as_bytes(),
                Language::TypeScript,
                Path::new("App.vue"),
            )
            .unwrap();
        let component = result.component.as_ref().unwrap();
        assert!(component
            .abstention
            .as_deref()
            .unwrap()
            .contains("does not parse"));
        assert!(!result.root_node().has_error());
    }

    #[test]
    fn test_a_deeply_nested_template_error_abstains_without_recursion() {
        use super::deep::{nest, on_small_stack};
        let content = format!(
            "<template><p>{{{{ {} }}}}</p></template>\n<script setup lang=\"ts\">\nconst a = 1\n</script>\n",
            nest("(", "a +", ")")
        );
        let abstention = on_small_stack(move || {
            Parser::new()
                .parse(
                    content.as_bytes(),
                    Language::TypeScript,
                    Path::new("App.vue"),
                )
                .unwrap()
                .component
                .unwrap()
                .abstention
        });
        assert!(abstention.unwrap().contains("does not parse"));
    }

    fn component(template: &str, script: &str) -> ParseResult {
        let content = format!(
            "<template>{template}</template>\n<script setup lang=\"ts\">\n{script}\n</script>\n"
        );
        Parser::new()
            .parse(
                content.as_bytes(),
                Language::TypeScript,
                Path::new("App.vue"),
            )
            .unwrap()
    }

    /// The translation of the template, which is at the start of the file.
    fn template_text(result: &ParseResult, template: &str) -> String {
        let end = "<template>".len() + template.len();
        String::from_utf8(result.source[..end].to_vec()).unwrap()
    }

    #[test]
    fn test_a_dynamic_component_of_an_imported_name_is_a_use() {
        let template = "<component :is=\"Card\"/>";
        let result = component(template, "import Card from './Card.vue';");
        assert_eq!(result.component.as_ref().unwrap().abstention, None);
        assert!(template_text(&result, template).contains("Card"));
        assert!(!result.root_node().has_error());
    }

    #[test]
    fn test_a_dynamic_component_of_a_name_that_is_not_imported_abstains() {
        for script in [
            "import Card from './Card.vue';\nconst current = Card;",
            "import type { current } from './types';",
            "",
        ] {
            let template = "<component :is=\"current\"/>";
            let result = component(template, script);
            let abstention = result.component.as_ref().unwrap().abstention.clone();
            assert!(
                abstention
                    .as_deref()
                    .unwrap_or_default()
                    .contains("dynamic component"),
                "{script}: {abstention:?}"
            );
            assert!(
                !template_text(&result, template).contains("current"),
                "{script}"
            );
        }
    }

    #[test]
    fn test_a_directive_name_that_is_not_utf8_makes_the_template_abstain() {
        let mut content = b"<template><input v-".to_vec();
        content.extend_from_slice(&[0xff; 100]);
        content.extend_from_slice(
            b"=\"value\"></template>\n<script setup lang=\"ts\">\nconst value = 1;\n</script>\n",
        );
        let result = Parser::new()
            .parse(&content, Language::TypeScript, Path::new("App.vue"))
            .unwrap();
        let component = result.component.as_ref().unwrap();
        assert!(component.abstention.is_some());
        assert!(!result.root_node().has_error());
    }

    #[test]
    fn test_a_custom_directive_uses_a_binding_of_the_script() {
        for script in [
            "import { vFocus } from './focus';",
            "import { focus as vFocus } from './focus';",
            "import vFocus from './focus';",
            "const vFocus = { mounted() {} };",
            "function vFocus() {}",
        ] {
            let result = component("<input v-focus=\"value\">", script);
            assert_eq!(result.component.as_ref().unwrap().abstention, None);
            let template = template_text(&result, "<input v-focus=\"value\">");
            assert!(template.contains("vFocus"), "{script}: {template}");
            assert!(template.contains("value"), "{script}");
            assert!(!result.root_node().has_error(), "{script}");
        }
    }

    #[test]
    fn test_a_custom_directive_without_a_binding_is_global() {
        for script in [
            "",
            "import { vOther } from './focus';",
            "function run() {\n  const vFocus = {};\n}",
        ] {
            let result = component("<input v-focus=\"value\">", script);
            assert_eq!(result.component.as_ref().unwrap().abstention, None);
            let template = template_text(&result, "<input v-focus=\"value\">");
            assert!(!template.contains("vFocus"), "{script}: {template}");
            assert!(template.contains("value"), "{script}");
            assert!(!result.root_node().has_error(), "{script}");
        }
    }

    #[test]
    fn test_a_file_that_is_not_a_component_has_no_component_facts() {
        let result = Parser::new()
            .parse(b"const a = 1;\n", Language::TypeScript, Path::new("a.ts"))
            .unwrap();
        assert!(result.component.is_none());
        assert_eq!(result.source, b"const a = 1;\n");
    }

    #[test]
    fn test_parse_go() {
        let parser = Parser::new();
        let content = b"package main\n\nfunc main() {\n\tprintln(\"Hello\")\n}\n";
        let result = parser
            .parse(content, Language::Go, Path::new("main.go"))
            .unwrap();

        assert_eq!(result.language, Language::Go);
        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        assert_eq!(functions[0].name, "main");
    }

    #[test]
    fn test_parse_rust() {
        let parser = Parser::new();
        let content = b"fn main() {\n    println!(\"Hello\");\n}\n";
        let result = parser
            .parse(content, Language::Rust, Path::new("main.rs"))
            .unwrap();

        assert_eq!(result.language, Language::Rust);
        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        assert_eq!(functions[0].name, "main");
    }

    #[test]
    fn test_parse_python() {
        let parser = Parser::new();
        let content = b"def hello():\n    print(\"Hello\")\n";
        let result = parser
            .parse(content, Language::Python, Path::new("main.py"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        assert_eq!(functions[0].name, "hello");
    }

    #[test]
    fn test_parse_typescript() {
        let parser = Parser::new();
        let content = b"function greet() { console.log('hi'); }";
        let result = parser
            .parse(content, Language::TypeScript, Path::new("main.ts"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        assert_eq!(functions[0].name, "greet");
    }

    #[test]
    fn test_parse_javascript() {
        let parser = Parser::new();
        let content = b"function test() { return 42; }";
        let result = parser
            .parse(content, Language::JavaScript, Path::new("main.js"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        assert_eq!(functions[0].name, "test");
    }

    #[test]
    fn test_parse_java() {
        let parser = Parser::new();
        let content = b"public class Main { public void hello() {} }";
        let result = parser
            .parse(content, Language::Java, Path::new("Main.java"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
    }

    #[test]
    fn test_parse_c() {
        let parser = Parser::new();
        let content = b"int main() { return 0; }";
        let result = parser
            .parse(content, Language::C, Path::new("main.c"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1, "C should extract 1 function");
        assert_eq!(
            functions[0].name, "main",
            "C function name should be 'main'"
        );
    }

    #[test]
    fn test_parse_cpp() {
        let parser = Parser::new();
        let content = b"int main() { return 0; }";
        let result = parser
            .parse(content, Language::Cpp, Path::new("main.cpp"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1, "C++ should extract 1 function");
        assert_eq!(
            functions[0].name, "main",
            "C++ function name should be 'main'"
        );
    }

    #[test]
    fn test_parse_ruby() {
        let parser = Parser::new();
        let content = b"def hello\n  puts 'hi'\nend";
        let result = parser
            .parse(content, Language::Ruby, Path::new("main.rb"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        assert_eq!(functions[0].name, "hello");
    }

    #[test]
    fn test_parse_php() {
        let parser = Parser::new();
        let content = b"<?php function hello() { echo 'hi'; }";
        let result = parser
            .parse(content, Language::Php, Path::new("main.php"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
    }

    #[test]
    fn test_parse_bash() {
        let parser = Parser::new();
        let content = b"hello() { echo hi; }";
        let result = parser
            .parse(content, Language::Bash, Path::new("script.sh"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
    }

    #[test]
    fn test_parse_csharp() {
        let parser = Parser::new();
        let content = b"class Main { public void Hello() {} }";
        let result = parser
            .parse(content, Language::CSharp, Path::new("Main.cs"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
    }

    #[test]
    fn test_parse_tsx() {
        let parser = Parser::new();
        let content = b"function Component() { return <div />; }";
        let result = parser
            .parse(content, Language::Tsx, Path::new("component.tsx"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
    }

    #[test]
    fn test_parse_jsx() {
        let parser = Parser::new();
        let content = b"function App() { return <div />; }";
        let result = parser
            .parse(content, Language::Jsx, Path::new("app.jsx"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
    }

    #[test]
    fn test_extract_functions_in_deeply_nested_source() {
        deep::on_small_stack(|| {
            for (_, parsed) in deep::parsed_deep_sources() {
                extract_functions(parsed);
            }
        });
    }

    fn function_names(language: Language, file: &str, source: &str) -> Vec<String> {
        let parsed = Parser::new()
            .parse(source.as_bytes(), language, Path::new(file))
            .unwrap();
        extract_functions(&parsed)
            .into_iter()
            .map(|function| function.name)
            .collect()
    }

    /// Each C++ function definition gives a name, whatever the kind of its declarator.
    /// The name is the name that the index gives the same definition.
    #[test]
    fn test_each_cpp_function_definition_has_a_name() {
        let source = r#"
namespace A { struct B { void m(); }; }
void A::B::m() {}

class C {
 public:
  C() {}
  ~C() {}
  int operator+(int k) { return k; }
  operator bool() const { return true; }
  int& reference() { return a; }
  int* pointer();
  template <typename T> T member_template(T v) { return v; }
  int a;
};

int* C::pointer() { return &a; }
C::~C() {}

struct S { int f() { return 1; } };

template <typename T> T free_template(T v) { return v; }
template <> int free_template<int>(int v) { return v; }
int& free_reference(int& r) { return r; }
const char** free_pointer_pointer() { return 0; }
"#;
        assert_eq!(
            function_names(Language::Cpp, "a.cpp", source),
            [
                "m",
                "C",
                "~C",
                "operator+",
                "operator bool",
                "reference",
                "member_template",
                "pointer",
                "~C",
                "f",
                "free_template",
                "free_template",
                "free_reference",
                "free_pointer_pointer",
            ]
        );
    }

    /// Where the index has a definition at the start line of a function, the two names are equal.
    #[test]
    fn test_cpp_function_names_are_the_names_of_the_index() {
        let source = r#"
namespace A { struct B { void m(); }; }
void A::B::m() {}
class C {
 public:
  C() {}
  ~C() {}
  int operator+(int k) { return k; }
  int& reference() { return a; }
  int* pointer();
  int a;
};
int* C::pointer() { return &a; }
C::~C() {}
struct S { int f() { return 1; } };
int& free_reference(int& r) { return r; }
"#;
        let parsed = Parser::new()
            .parse(source.as_bytes(), Language::Cpp, Path::new("a.cpp"))
            .unwrap();
        let index = crate::index::extract::extract_file(&parsed, "a.cpp");
        let index_names: std::collections::HashMap<u32, &str> = index
            .symbols
            .iter()
            .filter(|symbol| symbol.body_range.is_some())
            .map(|symbol| (symbol.range.start_line, symbol.name.as_str()))
            .collect();
        let pairs: Vec<(String, Option<&str>)> = extract_functions(&parsed)
            .into_iter()
            .map(|function| {
                let index_name = index_names.get(&function.start_line).copied();
                (function.name, index_name)
            })
            .collect();
        assert_eq!(pairs.len(), 9, "{pairs:?}");
        for (name, index_name) in &pairs {
            assert_eq!(Some(name.as_str()), *index_name, "{pairs:?}");
        }
    }

    /// A parenthesized declarator names a function only inside a function declarator. Without
    /// one, the definition is a misparse, for example of a macro call before a block, and the
    /// name in the parentheses is an argument.
    #[test]
    fn test_a_c_misparse_with_a_parenthesized_name_is_not_named_after_the_argument() {
        let misparse = "static void finish(int *dn) {\n  if (!dn) {\n    if ISZERO(dn) {\n      return;\n    }\n  }\n}\n";
        assert_eq!(function_names(Language::C, "a.c", misparse), ["finish"]);
        let pointer = "void (*signal2(int s, void (*handler)(int)))(int) { return 0; }\n";
        assert_eq!(function_names(Language::C, "a.c", pointer), ["signal2"]);
    }

    /// The name of a conversion operator is its text before `(`, so that `operator const int*`
    /// and `operator int` are two names.
    #[test]
    fn test_each_cpp_conversion_operator_has_its_full_type_in_its_name() {
        let source = r#"
struct S {
  operator const int*() const { return 0; }
  operator int() { return 0; }
  operator   unsigned
    long() { return 0; }
};
"#;
        assert_eq!(
            function_names(Language::Cpp, "a.cpp", source),
            [
                "operator const int*",
                "operator int",
                "operator unsigned long"
            ]
        );
    }

    /// The name of a C function is below pointer and parenthesized declarators.
    #[test]
    fn test_each_c_function_definition_has_a_name() {
        let source = r#"
int plain(void) { return 0; }
char *pointer(void) { return 0; }
int (parenthesized)(int v) { return v; }
int (*returns_function_pointer(int v))(int) { return 0; }
static int **double_pointer(void) { return 0; }
"#;
        assert_eq!(
            function_names(Language::C, "a.c", source),
            [
                "plain",
                "pointer",
                "parenthesized",
                "returns_function_pointer",
                "double_pointer",
            ]
        );
    }

    /// The function name is at the end of a chain of `DEPTH` pointer declarators.
    #[test]
    fn test_c_function_name_below_deeply_nested_pointers() {
        let names = deep::on_small_stack(|| {
            [(Language::C, "a.c"), (Language::Cpp, "a.cpp")].map(|(language, file)| {
                let source = format!("int {}f(void) {{ return 0; }}\n", "*".repeat(deep::DEPTH));
                let parsed = Parser::new()
                    .parse(source.as_bytes(), language, Path::new(file))
                    .unwrap();
                extract_functions(&parsed)
                    .into_iter()
                    .map(|function| function.name)
                    .collect::<Vec<_>>()
            })
        });
        assert_eq!(names, [vec!["f".to_string()], vec!["f".to_string()]]);
    }

    #[test]
    fn test_parse_result_root_node() {
        let parser = Parser::new();
        let content = b"fn main() {}";
        let result = parser
            .parse(content, Language::Rust, Path::new("main.rs"))
            .unwrap();

        let root = result.root_node();
        assert_eq!(root.kind(), "source_file");
    }

    #[test]
    fn test_parse_result_node_text() {
        let parser = Parser::new();
        let content = b"fn hello() {}";
        let result = parser
            .parse(content, Language::Rust, Path::new("main.rs"))
            .unwrap();

        let root = result.root_node();
        let text = result.node_text(&root);
        assert!(text.contains("fn hello()"));
    }

    #[test]
    fn test_get_tree_sitter_language_all() {
        assert!(get_tree_sitter_language(Language::Go).is_ok());
        assert!(get_tree_sitter_language(Language::Rust).is_ok());
        assert!(get_tree_sitter_language(Language::Python).is_ok());
        assert!(get_tree_sitter_language(Language::TypeScript).is_ok());
        assert!(get_tree_sitter_language(Language::JavaScript).is_ok());
        assert!(get_tree_sitter_language(Language::Tsx).is_ok());
        assert!(get_tree_sitter_language(Language::Jsx).is_ok());
        assert!(get_tree_sitter_language(Language::Java).is_ok());
        assert!(get_tree_sitter_language(Language::C).is_ok());
        assert!(get_tree_sitter_language(Language::Cpp).is_ok());
        assert!(get_tree_sitter_language(Language::CSharp).is_ok());
        assert!(get_tree_sitter_language(Language::Ruby).is_ok());
        assert!(get_tree_sitter_language(Language::Php).is_ok());
        assert!(get_tree_sitter_language(Language::Bash).is_ok());
    }

    #[test]
    fn test_function_line_numbers() {
        let parser = Parser::new();
        let content = b"fn first() {}\n\nfn second() {\n  println!(\"hi\");\n}";
        let result = parser
            .parse(content, Language::Rust, Path::new("main.rs"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 2);
        assert_eq!(functions[0].start_line, 1);
        assert_eq!(functions[1].start_line, 3);
    }

    #[test]
    fn test_java_public_method() {
        let parser = Parser::new();
        let content = b"class Main { public void hello() {} private void secret() {} }";
        let result = parser
            .parse(content, Language::Java, Path::new("Main.java"))
            .unwrap();

        let functions = extract_functions(&result);
        assert!(!functions.is_empty());
    }

    #[test]
    fn test_parser_reuse() {
        let parser = Parser::new();

        // Parse multiple files with same parser instance
        let result1 = parser.parse(b"fn a() {}", Language::Rust, Path::new("a.rs"));
        let result2 = parser.parse(b"fn b() {}", Language::Rust, Path::new("b.rs"));
        let result3 = parser.parse(b"def c(): pass", Language::Python, Path::new("c.py"));

        assert!(result1.is_ok());
        assert!(result2.is_ok());
        assert!(result3.is_ok());
    }

    #[test]
    fn test_arrow_function_typescript() {
        let parser = Parser::new();
        let content = b"const greet = () => { console.log('hi'); };";
        let result = parser
            .parse(content, Language::TypeScript, Path::new("main.ts"))
            .unwrap();

        // Arrow functions are in tree but may not have extractable names
        // Just verify parsing works
        assert!(result.root_node().kind() == "program");
    }

    #[test]
    fn test_method_definition_js() {
        let parser = Parser::new();
        let content = b"class Foo { bar() { return 1; } }";
        let result = parser
            .parse(content, Language::JavaScript, Path::new("main.js"))
            .unwrap();

        let functions = extract_functions(&result);
        assert!(!functions.is_empty());
    }

    #[test]
    fn test_empty_file() {
        let parser = Parser::new();
        let content = b"";
        let result = parser.parse(content, Language::Rust, Path::new("empty.rs"));
        assert!(result.is_ok());
        let functions = extract_functions(&result.unwrap());
        assert!(functions.is_empty());
    }

    #[test]
    fn test_parse_result_clone() {
        let parser = Parser::new();
        let content = b"fn main() {}";
        let result = parser
            .parse(content, Language::Rust, Path::new("main.rs"))
            .unwrap();

        let cloned = result.clone();
        assert_eq!(cloned.language, result.language);
        assert_eq!(cloned.path, result.path);
    }

    #[test]
    fn test_body_byte_range_rust() {
        let parser = Parser::new();
        let content = b"fn hello() {\n    println!(\"hi\");\n}\n";
        let result = parser
            .parse(content, Language::Rust, Path::new("main.rs"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        let (start, end) = functions[0].body_byte_range.expect("should have body");
        let body_text = std::str::from_utf8(&content[start..end]).unwrap();
        assert!(body_text.contains("println!"));
    }

    #[test]
    fn test_body_byte_range_go() {
        let parser = Parser::new();
        let content = b"package main\n\nfunc hello() {\n\tfmt.Println(\"hi\")\n}\n";
        let result = parser
            .parse(content, Language::Go, Path::new("main.go"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        let (start, end) = functions[0].body_byte_range.expect("should have body");
        let body_text = std::str::from_utf8(&content[start..end]).unwrap();
        assert!(body_text.contains("Println"));
    }

    #[test]
    fn test_body_byte_range_python() {
        let parser = Parser::new();
        let content = b"def hello():\n    print(\"hi\")\n";
        let result = parser
            .parse(content, Language::Python, Path::new("main.py"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        let (start, end) = functions[0].body_byte_range.expect("should have body");
        let body_text = std::str::from_utf8(&content[start..end]).unwrap();
        assert!(body_text.contains("print"));
    }

    #[test]
    fn test_body_byte_range_typescript() {
        let parser = Parser::new();
        let content = b"function greet() { console.log('hi'); }";
        let result = parser
            .parse(content, Language::TypeScript, Path::new("main.ts"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        let (start, end) = functions[0].body_byte_range.expect("should have body");
        let body_text = std::str::from_utf8(&content[start..end]).unwrap();
        assert!(body_text.contains("console.log"));
    }

    #[test]
    fn test_body_byte_range_javascript() {
        let parser = Parser::new();
        let content = b"function test() { return 42; }";
        let result = parser
            .parse(content, Language::JavaScript, Path::new("main.js"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        let (start, end) = functions[0].body_byte_range.expect("should have body");
        let body_text = std::str::from_utf8(&content[start..end]).unwrap();
        assert!(body_text.contains("return 42"));
    }

    #[test]
    fn test_body_byte_range_java() {
        let parser = Parser::new();
        let content = b"public class Main { public void hello() { System.out.println(\"hi\"); } }";
        let result = parser
            .parse(content, Language::Java, Path::new("Main.java"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 1);
        let (start, end) = functions[0].body_byte_range.expect("should have body");
        let body_text = std::str::from_utf8(&content[start..end]).unwrap();
        assert!(body_text.contains("System.out"));
    }

    #[test]
    fn test_body_byte_range_c() {
        let parser = Parser::new();
        let content = b"int add(int a, int b) { return a + b; }";
        let result = parser
            .parse(content, Language::C, Path::new("main.c"))
            .unwrap();

        let functions = extract_functions(&result);
        if !functions.is_empty() {
            if let Some((start, end)) = functions[0].body_byte_range {
                let body_text = std::str::from_utf8(&content[start..end]).unwrap();
                assert!(body_text.contains("return"));
            }
        }
    }

    #[test]
    fn test_body_byte_range_cpp() {
        let parser = Parser::new();
        let content = b"int add(int a, int b) { return a + b; }";
        let result = parser
            .parse(content, Language::Cpp, Path::new("main.cpp"))
            .unwrap();

        let functions = extract_functions(&result);
        if !functions.is_empty() {
            if let Some((start, end)) = functions[0].body_byte_range {
                let body_text = std::str::from_utf8(&content[start..end]).unwrap();
                assert!(body_text.contains("return"));
            }
        }
    }

    #[test]
    fn test_body_none_for_declaration_without_body() {
        let parser = Parser::new();
        // Java abstract method has no body
        let content = b"public abstract class Foo { abstract void bar(); }";
        let result = parser
            .parse(content, Language::Java, Path::new("Foo.java"))
            .unwrap();

        let functions = extract_functions(&result);
        for func in &functions {
            if func.name == "bar" {
                assert!(
                    func.body_byte_range.is_none(),
                    "abstract method should have no body"
                );
            }
        }
    }

    #[test]
    fn test_body_byte_range_multiple_functions() {
        let parser = Parser::new();
        let content = b"fn first() { let a = 1; }\nfn second() { let b = 2; }";
        let result = parser
            .parse(content, Language::Rust, Path::new("main.rs"))
            .unwrap();

        let functions = extract_functions(&result);
        assert_eq!(functions.len(), 2);

        let (s1, e1) = functions[0]
            .body_byte_range
            .expect("first should have body");
        let body1 = std::str::from_utf8(&content[s1..e1]).unwrap();
        assert!(body1.contains("let a"));

        let (s2, e2) = functions[1]
            .body_byte_range
            .expect("second should have body");
        let body2 = std::str::from_utf8(&content[s2..e2]).unwrap();
        assert!(body2.contains("let b"));
    }

    // --- Issue #495: JS/TS anonymous function naming ---------------------

    /// Extract functions from a JS-family snippet under one language.
    fn js_functions(lang: Language, ext: &str, source: &str) -> Vec<FunctionNode> {
        let parser = Parser::new();
        let result = parser
            .parse(source.as_bytes(), lang, Path::new(&format!("t.{ext}")))
            .expect("parse should succeed");
        extract_functions(&result)
    }

    /// The JS-family languages, with a file extension for each.
    const JS_FAMILY: &[(Language, &str)] = &[
        (Language::JavaScript, "js"),
        (Language::TypeScript, "ts"),
        (Language::Tsx, "tsx"),
        (Language::Jsx, "jsx"),
    ];

    fn find_by_name<'a>(funcs: &'a [FunctionNode], name: &str) -> &'a FunctionNode {
        funcs
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("no function named {name}, got {:?}", names(funcs)))
    }

    fn names(funcs: &[FunctionNode]) -> Vec<&str> {
        funcs.iter().map(|f| f.name.as_str()).collect()
    }

    #[test]
    fn test_js_binding_names_across_languages() {
        // (source, expected binding names -- every other extracted function must be unbound)
        let cases: &[(&str, &[&str])] = &[
            ("const f = () => {};", &["f"]),
            ("const f = (a, b) => a + b;", &["f"]),
            ("let g = function () {};", &["g"]),
            ("function* gen() {}", &["gen"]),
            ("obj.method = () => {};", &["method"]),
            ("handler = () => {};", &["handler"]),
            ("export default () => {};", &["default"]),
        ];

        for (lang, ext) in JS_FAMILY {
            for (source, expected) in cases {
                let funcs = js_functions(*lang, ext, source);
                let bound: Vec<&str> = funcs
                    .iter()
                    .filter_map(|f| f.binding_name.as_deref())
                    .collect();
                assert_eq!(
                    bound,
                    *expected,
                    "{lang:?}: bindings for {source:?} (all: {:?})",
                    names(&funcs)
                );
            }
        }
    }

    #[test]
    fn test_js_unbound_functions_are_not_named_after_context() {
        // Each of these has exactly one function, and it has no external binding.
        let cases = &[
            "xs.map(x => x + 1);",
            "xs.map((x) => x + 1);",
            "(function () {})();",
            "(() => {})();",
            // An object-literal property is reachable only through its
            // object, and usage collection tracks bare identifiers rather
            // than property access -- so binding these would make every entry
            // of a mock or config object read as "no references found".
            "const o = { m: () => {} };",
            "const o = { [k]: () => {} };",
            "const o = { \"q-k\": () => {} };",
            "obj[k] = () => {};",
        ];

        for (lang, ext) in JS_FAMILY {
            for source in cases {
                let funcs = js_functions(*lang, ext, source);
                assert_eq!(
                    funcs.len(),
                    1,
                    "{lang:?}: {source:?} -> {:?}",
                    names(&funcs)
                );
                let func = &funcs[0];
                assert!(
                    !func.is_bound && func.binding_name.is_none(),
                    "{lang:?}: {source:?} should be unbound, got {:?}",
                    func.binding_name
                );
                assert!(
                    func.name.starts_with("<anonymous>:"),
                    "{lang:?}: {source:?} should be anonymous, got {:?}",
                    func.name
                );
            }
        }
    }

    #[test]
    fn test_js_arrow_is_not_named_after_its_own_parameter() {
        // The pre-fix bug: `x => ...` reported the function under its parameter's name.
        for (lang, ext) in JS_FAMILY {
            let funcs = js_functions(*lang, ext, "xs.map(x => x + 1);");
            assert_eq!(funcs.len(), 1);
            assert_ne!(funcs[0].name, "x", "{lang:?}: named after its parameter");
        }
    }

    #[test]
    fn test_js_callback_inside_a_binding_does_not_steal_the_binding() {
        // The binding walk must not ascend past the callback's own argument slot.
        for (lang, ext) in JS_FAMILY {
            let funcs = js_functions(*lang, ext, "const f = xs.map(x => x);");
            assert_eq!(funcs.len(), 1, "{lang:?}: {:?}", names(&funcs));
            assert!(
                !funcs[0].is_bound,
                "{lang:?}: callback wrongly bound to {:?}",
                funcs[0].binding_name
            );
        }
    }

    #[test]
    fn test_js_named_function_expression_binds_to_its_variable() {
        // Callers invoke `h`; `named` is only visible inside the body.
        for (lang, ext) in JS_FAMILY {
            let funcs = js_functions(*lang, ext, "const h = function named() {};");
            assert_eq!(funcs.len(), 1, "{lang:?}: {:?}", names(&funcs));
            assert_eq!(funcs[0].binding_name.as_deref(), Some("h"), "{lang:?}");
        }
    }

    #[test]
    fn test_js_named_function_expression_without_binding_is_unbound() {
        // `mapper` is a display name, but nothing outside can call it.
        for (lang, ext) in JS_FAMILY {
            let funcs = js_functions(*lang, ext, "xs.map(function mapper() {});");
            assert_eq!(funcs.len(), 1, "{lang:?}: {:?}", names(&funcs));
            assert_eq!(funcs[0].name, "mapper", "{lang:?}");
            assert!(!funcs[0].is_bound, "{lang:?}: mapper should be unbound");
        }
    }

    #[test]
    fn test_js_computed_names_are_not_bindings() {
        // `[makeName()]` is not a static name, so nothing can address it.
        for (lang, ext) in JS_FAMILY {
            for source in [
                "class A { [makeName()] = () => {} }",
                "class A { [makeName()]() {} }",
            ] {
                let funcs = js_functions(*lang, ext, source);
                assert_eq!(funcs.len(), 1, "{lang:?}: {source:?}");
                assert!(
                    !funcs[0].is_bound,
                    "{lang:?}: {source:?} wrongly bound to {:?}",
                    funcs[0].binding_name
                );
            }
        }
    }

    #[test]
    fn test_js_class_property_arrow_takes_the_field_name() {
        // JS uses `field_definition.property`; TS uses `public_field_definition.name`.
        for (lang, ext) in JS_FAMILY {
            let funcs = js_functions(*lang, ext, "class A { f = () => {} }");
            let f = find_by_name(&funcs, "f");
            assert_eq!(f.binding_name.as_deref(), Some("f"), "{lang:?}");
        }
    }

    #[test]
    fn test_ts_export_assignment_is_not_named_default() {
        // `export = () => {}` is a TS export assignment, not a default export.
        let funcs = js_functions(Language::TypeScript, "ts", "export = () => {};");
        assert_eq!(funcs.len(), 1, "{:?}", names(&funcs));
        assert_ne!(funcs[0].name, "default");
        assert!(!funcs[0].is_bound);
    }

    #[test]
    fn test_non_js_languages_report_declarations_as_bound() {
        let parser = Parser::new();
        let result = parser
            .parse(b"fn main() {}", Language::Rust, Path::new("main.rs"))
            .unwrap();
        let funcs = extract_functions(&result);
        assert_eq!(funcs.len(), 1);
        assert_eq!(funcs[0].binding_name.as_deref(), Some("main"));
        assert!(funcs[0].is_bound);
    }
}
