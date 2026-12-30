//! Symbol extraction. One walk of the syntax tree gives the symbols of a file.
//!
//! A [`LanguageSpec`] supplies a table of definition node kinds. The hook
//! methods of the specification are only for syntax that the table cannot
//! describe.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use tree_sitter::Node;

use crate::parser::Walk;

use super::calls::{split_type, Argument, Call, CallSyntax, LocalName, ValueSyntax, ValueUse};
use super::flow::{self, Region, RegionKind};
use super::lang;
use super::members::{self, MemberFacts, PendingBlock, Recorder, SymbolRow};
use super::model::{
    symbol_key, Exported, ImportBinding, ImportKind, ImportTarget, Receiver, Reference,
    ReferenceKind, Resolution, ResolutionStatus, SharedStr, Span, Symbol, SymbolKind, TestRole,
    NO_ARITY,
};
use super::name_path::NamePath;
use super::test_cases::{test_cases, TestCase};
use super::test_code::{self, MarkContext, MarkTable, TestMark};
use crate::core::Language;
use crate::parser::ParseResult;

/// Tells where the name of a definition is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameRule {
    /// The name is the child with this field name.
    Field(&'static str),
    /// [`LanguageSpec::name_node`] finds the name.
    Hook,
}

/// One row of the definition table of a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefinitionRule {
    pub node_kind: &'static str,
    pub kind: SymbolKind,
    /// The kind when the nearest container is a type.
    pub kind_in_type: SymbolKind,
    pub name: NameRule,
}

impl DefinitionRule {
    pub const fn new(node_kind: &'static str, kind: SymbolKind, name: NameRule) -> Self {
        Self {
            node_kind,
            kind,
            kind_in_type: kind,
            name,
        }
    }

    /// A function that is a method when a type contains it.
    pub const fn function(node_kind: &'static str, name: NameRule) -> Self {
        Self {
            node_kind,
            kind: SymbolKind::Function,
            kind_in_type: SymbolKind::Method,
            name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeRole {
    Type,
    Function,
    /// A module is a container, but a function in it is not a method.
    Module,
    /// A namespace is a part of the key of a symbol, but it is not a container.
    Namespace,
}

/// A syntax node that contains definitions.
#[derive(Debug, Clone)]
pub struct Scope<'tree> {
    pub node: Node<'tree>,
    pub name: String,
    pub role: ScopeRole,
    /// The kind of the symbol that opened this scope, if a symbol opened it.
    pub kind: Option<SymbolKind>,
    pub exported: Exported,
    /// The names of the scopes that contain this scope, and then the name of this scope.
    pub path: NamePath,
}

/// A symbol before the extraction gives it a key.
#[derive(Debug, Clone)]
pub struct Draft<'tree> {
    pub node: Node<'tree>,
    pub name_node: Node<'tree>,
    pub name: String,
    pub kind: SymbolKind,
    pub container: Option<String>,
    pub container_path: NamePath,
    pub receiver_type: Option<String>,
    pub supertypes: Vec<String>,
    /// For C#, the number of type arguments of each supertype.
    pub supertype_arguments: Vec<usize>,
    pub span: Span,
    pub body: Option<Node<'tree>>,
    /// The role of the scope that this definition opens for its children.
    pub role: ScopeRole,
    /// The number of declared parameters, if the language links definitions
    /// to declarations.
    pub parameter_count: Option<usize>,
    /// The least and the most number of arguments. See `ParameterList::arity`.
    pub arity: Option<(usize, Option<usize>)>,
    /// The declared type of each parameter, without white space. A parameter
    /// without a declared type has an empty text.
    pub parameter_types: Option<Vec<String>>,
    /// The node ID of the nearest definition that contains this definition.
    pub owner: Option<usize>,
    /// The declared type of the result, as the source has it.
    pub return_type: Option<String>,
    /// The names of the type parameters of a generic definition, in order.
    pub type_parameters: Vec<String>,
    /// For a member whose result type has a type parameter of the type that
    /// contains it: the names that stand at each type argument of that type.
    /// It is `["K", "T"]` for `fn get(&self) -> T` in `impl<K, T> Map<K, T>`.
    /// The list is empty when the type parameter is of the member itself.
    pub owner_parameters: Arc<[String]>,
    /// The definition implements a member of a trait or an interface in a
    /// block that is not the body of its type, as a Rust `impl Trait for Type` does.
    pub trait_implementation: bool,
    /// A Rust method of `impl<T> Trait for T` or `for &mut T`. Its container
    /// `T` is a type parameter and not a type.
    pub blanket_implementation: bool,
    /// The definition is the default export of its module.
    pub default_export: bool,
    /// The definition is a function value that a variable holds, in a
    /// language where a variable and a function do not share names.
    pub function_value: bool,
    /// A C++ function in `extern "C"`. It has the linkage of a C function.
    pub c_linkage: bool,
    /// A C++ explicit specialization of a function template, as
    /// `template <> int f<int>(int)` is. A call names the primary template.
    pub specialization: bool,
    /// A named type that owns methods although its kind is `TypeAlias`, as a
    /// Go defined type `type Count int` does.
    pub defined_type: bool,
    /// The modules that a Ruby `prepend` adds. They come before the type in
    /// the search for a method.
    pub prepends: Vec<String>,
    /// The name of the class that the type extends.
    pub bases: Vec<String>,
    /// The function has the name of the variable or the field that holds it.
    pub named_by_binding: bool,
    /// The `cfg` attributes that control the definition.
    pub condition: Option<Condition>,
    /// A method that a call defines without a body of its own, as Ruby
    /// `attr_reader :name` does. One node can define several of them.
    pub generated: Option<GeneratedFor>,
    /// The signature, when it is not the first text of the span.
    pub signature: Option<String>,
    /// The method to which the definition gives a second name.
    pub alias_of: Option<AliasOf>,
    /// The wrapper type of the `self` parameter of a Rust method, as `Arc`
    /// for `self: &Arc<Self>`.
    pub self_wrapper: Option<&'static str>,
    /// A Ruby method of the class object, as `def self.name` and a method in
    /// `class << self` are. Its instance variables are those of the class
    /// object.
    pub singleton: bool,
    /// A C# type declaration with `partial`. The other declarations with
    /// `partial` are parts of the same type.
    pub partial: bool,
    /// A C++ member function that its class declares as `public` or
    /// `protected`, without `static`. A definition outside the class does not
    /// have this fact.
    pub open_member: bool,
}

/// The method to which Ruby `alias` or PHP `use Trait { name as other; }`
/// gives a second name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasOf {
    pub name: String,
    /// The PHP trait that the clause names.
    pub owner: Option<String>,
}

/// The objects that have a method that a call generates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeneratedFor {
    /// The objects of the type, as Ruby `attr_reader :name` in a class body gives.
    Instances,
    /// The type itself, as Ruby `attr_reader :name` in `class << self` gives.
    Type,
}

/// The `cfg` attributes that control a Rust definition. Two definitions of
/// one name in one scope are legal only when no build has the two.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Condition {
    /// For the definition and for each item that contains it and has `cfg`
    /// attributes, from the outer item, the ID of the text of these
    /// attributes without white space. The IDs are of one file.
    pub attributes: Vec<usize>,
    /// The ID of the text of the nearest `impl` block before its body.
    pub implementation: Option<usize>,
}

/// Facts that only `link_files` and the resolver use. They are not a part of
/// the symbol model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkFacts {
    /// The names of the scopes that contain the symbol. A qualifier in the
    /// name of a definition is a part of this path.
    pub container_path: NamePath,
    pub parameter_count: Option<usize>,
    /// The least and the most number of arguments. See `ParameterList::arity`.
    pub arity: Option<(usize, Option<usize>)>,
    pub parameter_types: Option<Vec<String>>,
    /// The position in `FileSymbols::symbols` of the nearest definition that
    /// contains the symbol.
    pub parent: Option<usize>,
    pub return_type: Option<String>,
    /// The names of the type parameters of a generic definition, in order.
    pub type_parameters: Vec<String>,
    /// For a member whose result type has a type parameter of the type that
    /// contains it: the names that stand at each type argument of that type.
    /// It is `["K", "T"]` for `fn get(&self) -> T` in `impl<K, T> Map<K, T>`.
    /// The list is empty when the type parameter is of the member itself.
    pub owner_parameters: Arc<[String]>,
    pub trait_implementation: bool,
    /// See `Draft::blanket_implementation`.
    pub blanket_implementation: bool,
    pub default_export: bool,
    pub function_value: bool,
    pub c_linkage: bool,
    pub specialization: bool,
    pub defined_type: bool,
    pub prepends: Vec<String>,
    pub bases: Vec<String>,
    /// See `Draft::supertype_arguments`.
    pub supertype_arguments: Vec<usize>,
    /// For each name in the `supertypes` of the symbol, the keys of the types
    /// that it can refer to. Supertypes with the same keys share one list.
    /// `resolve_references` gives the value. It is empty for Go and for Rust.
    pub supertype_keys: Vec<std::sync::Arc<[SharedStr]>>,
    pub named_by_binding: bool,
    /// A test runner calls the definition when the file of the definition is
    /// test code. See `test_code::MarkKind::EntryInTestCode`.
    pub test_entry_in_test_code: bool,
    pub condition: Option<Condition>,
    pub self_wrapper: Option<&'static str>,
    /// See `Draft::generated`.
    pub generated: Option<GeneratedFor>,
    /// See `Draft::alias_of`.
    pub alias_of: Option<AliasOf>,
    /// The names, different from its own, under which the module exports
    /// this top-level symbol, as `export { a as b }` gives `b` to `a`.
    pub export_aliases: Vec<String>,
    /// See `Draft::singleton`.
    pub singleton: bool,
    /// See `Draft::partial`.
    pub partial: bool,
    /// See `Draft::open_member`.
    pub open_member: bool,
}

/// Facts of a reference that only the resolver uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReferenceFacts {
    /// The start byte of the call expression. A local name whose first value
    /// starts at this byte has the result of the call.
    pub start_byte: usize,
    pub end_byte: usize,
    /// The position in `FileSymbols::symbols` of the enclosing definition.
    pub owner: Option<usize>,
    pub arguments: Vec<Argument>,
    /// The byte range of the receiver expression. When the receiver is a
    /// call, the call with this range gives the type of the receiver.
    pub receiver: Option<(usize, usize)>,
    /// The names of the receiver expression when it is one name or a chain
    /// of member accesses, as `c.parent` is.
    pub receiver_path: Option<ReceiverPath>,
    /// The type to which the receiver expression is converted, as `Type` in
    /// `(value as Type).run()`.
    pub receiver_type: Option<String>,
    /// The call is the tag of a JSX element. A component is a function or a class.
    pub component: bool,
    /// The qualifier of a Rust reference in an inline module, given from the
    /// file, when its text starts with `self` or `super`. For a PHP name with
    /// a leading `\` and no namespace, as `\PDO` is, the path is `\`.
    pub path: Option<String>,
    /// `?` follows the call, as Rust `call()?` has. `?.` is not this mark.
    pub tried: bool,
    /// The receiver is one element of the value that `receiver_path` names,
    /// as `c.items[i]` is.
    pub receiver_indexed: bool,
    /// `->` follows the receiver. In C and C++ this is a member of the
    /// object that a pointer names.
    pub arrow: bool,
    /// The call gives type arguments after its name, as `get<Item>()` does.
    pub typed: bool,
    /// A construction whose declared type is optional. The resolver gives it
    /// a candidate only when each type of the repository with the name is a class.
    pub nullable_target: bool,
    /// A function reference whose name is a variable. Only a function value
    /// that the variable holds is its candidate.
    pub variable: bool,
    /// A C++ name that starts at the global scope, as `::close` does.
    pub global: bool,
    /// What the call runs when its name is a Bash alias. The resolver
    /// resolves the name of the alias value in place of the name of the reference.
    pub alias: Option<crate::index::lang::bash::Alias>,
}

/// A name that a C++ declaration gives to a different definition: a type alias,
/// `using scope::name;`, `using namespace name;`, or `inline namespace name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedName {
    /// The name. It is `*` for a namespace whose names the scope has too.
    pub name: String,
    /// The names of the scopes that contain the declaration.
    pub container_path: NamePath,
    /// The path of the definition, without template arguments. It starts with
    /// `::` when it starts at the global scope. `None` when the syntax does
    /// not name one definition, as `typename T::type` does not.
    pub target: Option<String>,
    /// The byte where the declaration starts.
    pub start: usize,
    /// The end of the block, when the declaration is in a block of a function.
    pub block_end: Option<usize>,
}

/// The names of a receiver. The receivers of the calls of one chain share the
/// names of the longest one, because each of them is the start of the next one.
#[derive(Clone)]
pub struct ReceiverPath {
    names: Arc<[String]>,
    length: usize,
}

impl std::ops::Deref for ReceiverPath {
    type Target = [String];

    fn deref(&self) -> &[String] {
        &self.names[..self.length]
    }
}

impl From<Vec<String>> for ReceiverPath {
    fn from(names: Vec<String>) -> Self {
        Self {
            length: names.len(),
            names: names.into(),
        }
    }
}

impl PartialEq for ReceiverPath {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl Eq for ReceiverPath {}

impl std::fmt::Debug for ReceiverPath {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(formatter)
    }
}

/// The names of the value that an index expression reads: `c.items[i]`
/// gives `c`, `items`. `None` means that the text is a different expression.
fn indexed_path(text: &str) -> Option<Vec<String>> {
    name_path(&text[..index_start(text.as_bytes())?])
}

/// The byte in `text` of the `[` that opens the index at the end of `text`. `None` means
/// that `text` does not end with an index.
fn index_start(text: &[u8]) -> Option<usize> {
    let text = text[..trimmed_end(text, 0, text.len())].strip_suffix(b"]")?;
    let mut depth = 1usize;
    text.iter().enumerate().rev().find_map(|(position, byte)| {
        match byte {
            b']' => depth += 1,
            b'[' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(position)
    })
}

/// Makes a field that an assignment or a parameter in a method declares a
/// member of the nearest type. `false` means that no type contains the node.
pub fn field_of_type(draft: &mut Draft<'_>, context: &Context<'_, '_>) -> bool {
    let Some(owner) = context
        .scopes
        .iter()
        .rev()
        .find(|scope| scope.role == ScopeRole::Type)
    else {
        return false;
    };
    draft.kind = SymbolKind::Field;
    draft.container = Some(owner.name.clone());
    draft.container_path = owner.path.clone();
    true
}

/// The names of a chain of member accesses: `a.b.c` gives `a`, `b`, `c`.
/// `None` means that the text is a different expression.
pub fn name_path(text: &str) -> Option<Vec<String>> {
    let text = text.trim();
    // The check stops at the first character that no chain of names has, so that it does not
    // copy the text.
    let can_be_in_path =
        |character: char| character.is_alphanumeric() || "_$@.?->".contains(character);
    if !text.chars().all(can_be_in_path) {
        return None;
    }
    let text = text.replace("?.", ".").replace("->", ".");
    let is_name = |name: &str| {
        let mut characters = name.chars();
        characters
            .next()
            .is_some_and(|first| first.is_alphabetic() || "_$@".contains(first))
            && characters.all(|character| character.is_alphanumeric() || character == '_')
    };
    let names: Vec<&str> = text.split('.').collect();
    names
        .iter()
        .all(|name| is_name(name))
        .then(|| names.into_iter().map(str::to_string).collect())
}

/// The names of the receivers of one file. The receiver of each call of a long
/// chain is all of the chain before it, so a read of each receiver from its
/// start takes time that grows with the square of the length of the chain.
/// Here, one read gives the names of all the receivers with the same start.
struct ReceiverPaths<'source> {
    source: &'source [u8],
    /// For each start of a receiver, the end of the longest receiver.
    ends: HashMap<usize, usize>,
    read: HashMap<usize, NamesRead>,
}

/// The names that the text from one start of a receiver has, up to the first
/// character that does not continue a chain of names.
struct NamesRead {
    names: Arc<[String]>,
    /// The end of each name.
    ends: Vec<usize>,
}

impl NamesRead {
    /// The names of the bytes `start..end`, as `name_path` reads them.
    fn new(source: &[u8], start: usize, end: usize) -> Self {
        let mut names = Vec::new();
        let mut ends = Vec::new();
        let mut at = start;
        while let Some(space) = char_at(source, at, end).filter(|found| found.is_whitespace()) {
            at += space.len_utf8();
        }
        loop {
            let first = at;
            while let Some(character) = char_at(source, at, end).filter(|character| {
                if at == first {
                    character.is_alphabetic() || "_$@".contains(*character)
                } else {
                    character.is_alphanumeric() || *character == '_'
                }
            }) {
                at += character.len_utf8();
            }
            let Some(name) = std::str::from_utf8(&source[first..at])
                .ok()
                .filter(|name| !name.is_empty())
            else {
                break;
            };
            names.push(name.to_string());
            ends.push(at);
            let rest = &source[at..end];
            let Some(separator) = [".", "?.", "->"]
                .into_iter()
                .find(|separator| rest.starts_with(separator.as_bytes()))
            else {
                break;
            };
            at += separator.len();
        }
        Self {
            names: names.into(),
            ends,
        }
    }
}

/// The character at the byte `at`, if it is valid UTF-8 and ends at or before `end`.
fn char_at(source: &[u8], at: usize, end: usize) -> Option<char> {
    let first = *source.get(at).filter(|_| at < end)?;
    if first.is_ascii() {
        return Some(char::from(first));
    }
    let width = first.leading_ones() as usize;
    let bytes = source[at..end].get(..width)?;
    std::str::from_utf8(bytes).ok()?.chars().next()
}

/// The end of the bytes `start..end` without the white space at the end.
fn trimmed_end(source: &[u8], start: usize, end: usize) -> usize {
    let mut end = end;
    while end > start {
        // A continuation byte of UTF-8 is not the first byte of a character.
        let first = (start..end)
            .rev()
            .take(4)
            .find(|at| source[*at] & 0b1100_0000 != 0b1000_0000);
        match first {
            Some(at) if char_at(source, at, end).is_some_and(char::is_whitespace) => end = at,
            _ => break,
        }
    }
    end
}

impl<'source> ReceiverPaths<'source> {
    fn new(source: &'source [u8], receivers: impl Iterator<Item = (usize, usize)>) -> Self {
        let mut ends: HashMap<usize, usize> = HashMap::new();
        for (start, end) in receivers {
            let longest = ends.entry(start).or_insert(end);
            *longest = end.max(*longest);
        }
        Self {
            source,
            ends,
            read: HashMap::new(),
        }
    }

    /// The names of the bytes `start..end`, a receiver or the start of a
    /// receiver. `None` means that the text is a different expression.
    fn names(&mut self, start: usize, end: usize) -> Option<ReceiverPath> {
        let end = trimmed_end(self.source, start, end);
        let read = self.read.entry(start).or_insert_with(|| {
            let longest = self.ends.get(&start).copied().unwrap_or(end);
            NamesRead::new(self.source, start, longest)
        });
        let last = read.ends.binary_search(&end).ok()?;
        Some(ReceiverPath {
            names: Arc::clone(&read.names),
            length: last + 1,
        })
    }

    /// The names of a receiver, and if the receiver is one element of the
    /// value that the names give.
    fn path(&mut self, start: usize, end: usize) -> (Option<ReceiverPath>, bool) {
        if let Some(names) = self.names(start, end) {
            return (Some(names), false);
        }
        let indexed = index_start(&self.source[start..end])
            .map(|open| start + open)
            .filter(|open| std::str::from_utf8(&self.source[*open..end]).is_ok())
            .and_then(|open| self.names(start, open));
        let is_indexed = indexed.is_some();
        (indexed, is_indexed)
    }
}

/// The names of the value `value` when it is a chain of member accesses. A
/// value with a call, an operator, or an index gives `None`.
fn value_path(source: &[u8], value: std::ops::Range<usize>) -> Option<Vec<String>> {
    let text = source.get(value)?;
    // A long value stops at its first byte that no chain has.
    let in_chain =
        |byte: &u8| !byte.is_ascii() || byte.is_ascii_alphanumeric() || b"_$@.?->".contains(byte);
    if !text.iter().all(in_chain) {
        return None;
    }
    name_path(std::str::from_utf8(text).ok()?)
}

/// The number of named nodes in a list. A comment is not an item of the list.
pub fn item_count(list: Node<'_>) -> usize {
    let mut cursor = list.walk();
    list.named_children(&mut cursor)
        .filter(|item| !item.is_extra())
        .count()
}

/// The parameters of one list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParameterList {
    /// The declared types, without white space and without the `:` of a type
    /// annotation. A type of C and C++ has the pointer, reference, and array
    /// marks of its declarator. A parameter that takes the rest of the
    /// arguments has `...` after its type.
    pub types: Vec<String>,
    /// The least and the most number of arguments. The most is `None` when a
    /// parameter takes the rest of the arguments.
    pub arity: (usize, Option<usize>),
}

/// Reads a parameter list.
pub fn parameter_list(parameters: Node<'_>, source: &[u8]) -> ParameterList {
    let text_of = |node: Node<'_>| node.utf8_text(source).unwrap_or("");
    let mut types = Vec::new();
    let (mut minimum, mut rest) = (0, false);
    let mut cursor = parameters.walk();
    let mut more = cursor.goto_first_child();
    while more {
        let (node, field) = (cursor.node(), cursor.field_name());
        more = cursor.goto_next_sibling();
        // `...` of C has no name in the grammar of C++.
        let ellipsis = node.kind() == "..." || node.kind() == "variadic_parameter";
        // C# `params Type[] name` has its type and its name directly in the list.
        let inline = field == Some("type");
        if node.kind() == "..." {
            rest = true;
            continue;
        }
        if !node.is_named()
            || node.is_extra()
            || (field == Some("name") && !inline)
            || node.kind() == "attribute_list"
        {
            continue;
        }
        let marks = parameter_marks(node);
        let is_rest = ellipsis || inline || marks == Some(ParameterMark::Rest);
        rest |= is_rest;
        if !is_rest && marks.is_none() {
            minimum += 1;
        }
        let text = match node.kind() {
            _ if inline => text_of(node).to_string(),
            "spread_parameter" => {
                let mut cursor = node.walk();
                let declared = node
                    .named_children(&mut cursor)
                    .find(|child| !["modifiers", "variable_declarator"].contains(&child.kind()));
                declared.map_or("", text_of).to_string()
            }
            _ if node.child_by_field_name("declarator").is_some() => {
                let declarator = node.child_by_field_name("declarator");
                lang::c::DeclaredType::of(node, source).full(declarator, source)
            }
            _ => node
                .child_by_field_name("type")
                .map_or("", text_of)
                .to_string(),
        };
        // `const` before a pointer type keeps its space, so that it is not a
        // part of a name.
        let mut text: String = match text.strip_prefix("const ") {
            Some(rest) => format!("const {}", rest.split_whitespace().collect::<String>()),
            None => text.split_whitespace().collect(),
        };
        text = text.trim_start_matches(':').to_string();
        if is_rest && !text.ends_with("...") {
            text.push_str("...");
        }
        types.push(text);
    }
    if types == ["void"] {
        minimum = 0;
    }
    let maximum = if types == ["void"] { 0 } else { types.len() };
    ParameterList {
        types,
        arity: (minimum, (!rest).then_some(maximum)),
    }
}

/// What a parameter tells about the number of arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParameterMark {
    /// The parameter has a default value, or the call can leave it out.
    Optional,
    /// The parameter takes the rest of the arguments.
    Rest,
}

fn parameter_marks(parameter: Node<'_>) -> Option<ParameterMark> {
    let is_rest = |node: Node<'_>| node.kind() == "rest_pattern";
    match parameter.kind() {
        "spread_parameter"
        | "variadic_parameter"
        | "variadic_parameter_declaration"
        | "rest_pattern" => Some(ParameterMark::Rest),
        "optional_parameter" | "optional_parameter_declaration" | "assignment_pattern" => {
            Some(ParameterMark::Optional)
        }
        "required_parameter" => {
            let pattern = parameter.child_by_field_name("pattern");
            if pattern.is_some_and(is_rest) {
                return Some(ParameterMark::Rest);
            }
            parameter
                .child_by_field_name("value")
                .map(|_| ParameterMark::Optional)
        }
        // C# `Type name = value`.
        "parameter" => {
            let mut cursor = parameter.walk();
            let has_default = parameter
                .children(&mut cursor)
                .any(|child| ["=", "equals_value_clause"].contains(&child.kind()));
            has_default.then_some(ParameterMark::Optional)
        }
        _ => None,
    }
}

/// A local name and the definition that binds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub name: LocalName,
    /// The position in `FileSymbols::symbols` of the function that binds the name.
    pub owner: Option<usize>,
    /// The names of the first value when it is a chain of member accesses.
    pub value_path: Option<Vec<String>>,
    /// The bytes of the block that contains the declaration, when the name
    /// is visible in that block only.
    pub block: Option<std::ops::Range<usize>>,
    /// The first value is the object of the method in a wrapper, as Rust
    /// `Arc::new(self)` is. The text is the name of the wrapper type. It is
    /// empty for `self.clone()`.
    pub self_wrapper: Option<String>,
    /// Where the name gets the value. A language without `region_kinds` gives
    /// no region.
    pub binding: flow::Binding,
    /// The position in `FileSymbols::locals`. The positions of
    /// `FileSymbols::writes` continue after the last one.
    pub position: usize,
    /// The statement gives no value: the declaration has no value, or the
    /// value is the null value of the language.
    pub is_empty: bool,
}

/// One symbol and its link facts.
pub struct Linked<'a> {
    pub symbol: &'a mut Symbol,
    pub facts: &'a LinkFacts,
}

/// A definition or a function value that a returned value belongs to. The
/// walk reads its facts once, when it enters the node.
#[derive(Debug, Clone, Copy)]
pub struct ReturnOwner<'tree> {
    pub node: Node<'tree>,
    /// The owner is asynchronous, so that a returned value is not the result of the owner.
    pub is_asynchronous: bool,
    /// The node of the declared type of the result.
    pub return_type: Option<Node<'tree>>,
}

/// The facts of a node that a language computes once, by node ID and a number
/// that the language chooses. A language reads the cost of a node that has
/// many children once, and not for each child.
pub type Memo = RefCell<HashMap<(usize, u8), Rc<dyn Any>>>;

/// The nodes that a language reads once for a node and uses for many nodes, by node ID and a
/// number that the language chooses. `Memo` cannot keep nodes, because its values live as long
/// as the program.
pub type NodeMemo<'tree> = RefCell<HashMap<(usize, u8), Rc<[Node<'tree>]>>>;

pub struct Context<'a, 'tree> {
    /// The path of the file, as the keys have it.
    pub file: &'a str,
    pub source: &'a [u8],
    pub scopes: &'a [Scope<'tree>],
    /// The number of functions in `scopes`.
    pub function_scopes: usize,
    /// The ancestors of the node at which the walk is, the nearest last.
    pub ancestors: &'a [Node<'tree>],
    /// The nearest ancestor whose kind is one of `LanguageSpec::return_owner_kinds`.
    pub return_owner: Option<ReturnOwner<'tree>>,
    /// The members recorder of the file, which has the type parameters read so far.
    pub members: Option<&'a Recorder>,
    /// The ID of the node at which the walk is, and the parent of that node.
    pub current: Option<(usize, Option<Node<'tree>>)>,
    /// The facts that a language reads once for a node and uses for many nodes.
    pub memo: &'a Memo,
    pub node_memo: &'a NodeMemo<'tree>,
}

impl<'tree> Context<'_, 'tree> {
    /// The nodes that `read` gives for `key`. `read` runs one time for each key.
    pub fn memoized_nodes(
        &self,
        key: (usize, u8),
        read: impl FnOnce() -> Vec<Node<'tree>>,
    ) -> Rc<[Node<'tree>]> {
        if let Some(found) = self.node_memo.borrow().get(&key) {
            return Rc::clone(found);
        }
        let found: Rc<[Node<'tree>]> = read().into();
        self.node_memo.borrow_mut().insert(key, Rc::clone(&found));
        found
    }

    /// The names that `read` gives for `key`. `read` runs one time for each key.
    pub fn memoized_names(
        &self,
        key: (usize, u8),
        read: impl FnOnce() -> HashSet<String>,
    ) -> Rc<HashSet<String>> {
        let cached = self.memo.borrow().get(&key).cloned();
        if let Some(found) = cached.and_then(|found| found.downcast().ok()) {
            return found;
        }
        let found = Rc::new(read());
        self.memo.borrow_mut().insert(key, found.clone());
        found
    }

    /// The parent of `node`. The walk knows the parent of its current node
    /// and of each ancestor. For a different node, the tree searches from the
    /// root, which costs the depth of the node.
    pub fn parent(&self, node: Node<'tree>) -> Option<Node<'tree>> {
        if let Some((current, parent)) = self.current {
            if current == node.id() {
                return parent;
            }
        }
        match self.ancestor_position(node) {
            Some(0) => None,
            Some(position) => Some(self.ancestors[position - 1]),
            None => node.parent(),
        }
    }

    /// The position of `node` in `ancestors`. Each ancestor contains the next
    /// one, so the ancestors are in the order of their start, and then in the
    /// reverse order of their end. A binary search finds the ancestors with
    /// the range of the node. Only a few nodes can have the same range,
    /// because a grammar cannot nest nodes without text without limit.
    fn ancestor_position(&self, node: Node<'tree>) -> Option<usize> {
        let range = |ancestor: &Node<'_>| {
            (
                ancestor.start_byte(),
                std::cmp::Reverse(ancestor.end_byte()),
            )
        };
        let wanted = range(&node);
        let first = self
            .ancestors
            .partition_point(|ancestor| range(ancestor) < wanted);
        self.ancestors[first..]
            .iter()
            .take_while(|ancestor| range(ancestor) == wanted)
            .position(|ancestor| ancestor.id() == node.id())
            .map(|offset| first + offset)
    }

    pub fn text(&self, node: Node<'_>) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    /// Tells if the text of `node` is `text`, without a copy of the text of the node.
    pub fn text_is(&self, node: Node<'_>, text: &str) -> bool {
        self.source.get(node.byte_range()) == Some(text.as_bytes())
    }

    /// The nearest scope that is a type or a function.
    pub fn container(&self) -> Option<&Scope<'tree>> {
        self.scopes
            .iter()
            .rev()
            .find(|scope| scope.role != ScopeRole::Namespace)
    }

    /// The names of the scopes that contain the current node.
    pub fn path(&self) -> NamePath {
        self.scopes
            .last()
            .map(|scope| scope.path.clone())
            .unwrap_or_default()
    }

    /// Makes an import binding that has no target. `statement` gives the range.
    pub fn import(
        &self,
        statement: Node<'_>,
        module_path: impl Into<String>,
        kind: ImportKind,
        imported_name: Option<String>,
        local_name: Option<String>,
    ) -> ImportBinding {
        ImportBinding {
            file: self.file.to_string(),
            range: Span::of(&statement),
            module_path: module_path.into(),
            kind,
            imported_name,
            local_name,
            target_file: ImportTarget::Unresolved,
            target_symbol: None,
            type_only: false,
            names_module: false,
            block: None,
            owner: None,
        }
    }

    pub fn in_function(&self) -> bool {
        self.function_scopes > 0
    }
}

pub trait LanguageSpec: Sync {
    fn definitions(&self) -> Vec<DefinitionRule>;

    /// Each node kind that a hook method of this specification compares with.
    /// The grammar lint examines these kinds.
    fn hook_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }

    fn comment_kinds(&self) -> &'static [&'static str];

    /// Finds the name of a definition whose rule has [`NameRule::Hook`].
    /// If the result is `None`, the node is not a definition.
    fn name_node<'tree>(
        &self,
        _node: Node<'tree>,
        _context: &Context<'_, 'tree>,
    ) -> Option<Node<'tree>> {
        None
    }

    /// Each node kind for which the walk calls `generated_methods`.
    fn generated_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// The methods that a node defines without a body of its own, as Ruby
    /// `attr_accessor :name` defines `name` and `name=`. Each method has the
    /// node of its name and the name. Such a method contains no definition.
    fn generated_methods<'tree>(
        &self,
        _node: Node<'tree>,
        _context: &Context<'_, 'tree>,
    ) -> Vec<(Node<'tree>, String, GeneratedFor)> {
        Vec::new()
    }

    /// The method to which a node of `generated_kinds` gives a second name.
    fn alias_of<'tree>(
        &self,
        _node: Node<'tree>,
        _context: &Context<'_, 'tree>,
    ) -> Option<AliasOf> {
        None
    }

    /// Corrects the draft that the table gave. If the result is `false`, the
    /// node is not a definition.
    fn refine<'tree>(&self, _draft: &mut Draft<'tree>, _context: &Context<'_, 'tree>) -> bool {
        true
    }

    fn exported<'tree>(&self, draft: &Draft<'tree>, context: &Context<'_, 'tree>) -> Exported;

    /// Each node kind for which the walk calls `scope`.
    fn scope_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// Gives the scope that a node opens when the node is not a definition.
    fn scope<'tree>(
        &self,
        _node: Node<'tree>,
        _context: &Context<'_, 'tree>,
    ) -> Option<Scope<'tree>> {
        None
    }

    /// The type and the trait of a block that implements the trait for the
    /// type, for a node of `scope_kinds`.
    fn implementation(
        &self,
        _node: Node<'_>,
        _context: &Context<'_, '_>,
    ) -> Option<(String, String)> {
        None
    }

    /// Each node kind for which the walk calls `imports`.
    fn import_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// Each node kind that `imports` compares with. The grammar lint examines these kinds.
    fn import_hook_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// Adds the import bindings of one node to `out`.
    fn imports<'tree>(
        &self,
        _node: Node<'tree>,
        _context: &Context<'_, 'tree>,
        _out: &mut Vec<ImportBinding>,
    ) {
    }

    /// Each node kind for which the walk calls `module_name`.
    fn module_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// The names that stand at the type arguments of the type that contains
    /// the member, in order. A name that is not a type parameter is no problem.
    fn owner_parameters<'tree>(
        &self,
        _draft: &Draft<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Vec<String> {
        context
            .container()
            .and_then(|scope| type_parameter_list(scope.node))
            .map(|list| type_argument_names(list, context))
            .unwrap_or_default()
    }

    /// Tells if the namespace at `node` has no body and contains each type of
    /// the file, as C# `namespace Name;` does.
    fn is_file_namespace(&self, _node: Node<'_>) -> bool {
        false
    }

    /// The package or the namespace that a node declares for the file.
    fn module_name(&self, _node: Node<'_>, _context: &Context<'_, '_>) -> Option<String> {
        None
    }

    /// Completes the facts that the syntax of one file does not give.
    /// `symbols` has the symbols of each file of this language. The result
    /// must not depend on the order of `symbols`.
    fn link(&self, _symbols: &mut [Linked<'_>]) {}

    /// The table that tells how the language writes calls and local names.
    fn call_syntax(&self) -> CallSyntax {
        CallSyntax::default()
    }

    /// Each node kind for which the walk calls `call`.
    fn call_kinds(&self) -> Vec<&'static str> {
        self.call_syntax().call_kinds()
    }

    /// Each node kind for which the walk calls `scoped_names`.
    fn scoped_name_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// Adds the names that a node gives to a different definition.
    fn scoped_names(
        &self,
        _node: Node<'_>,
        _context: &Context<'_, '_>,
        _out: &mut Vec<ScopedName>,
    ) {
    }

    /// Each node kind for which the walk calls `converted_types`.
    fn conversion_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// The names of the types that a user-defined implicit conversion at a
    /// node gives or takes.
    fn converted_types(&self, _node: Node<'_>, _context: &Context<'_, '_>) -> Vec<String> {
        Vec::new()
    }

    /// Describes the call at a node. The default reads the table.
    fn call<'tree>(&self, node: Node<'tree>, context: &Context<'_, 'tree>) -> Option<Call<'tree>> {
        self.call_syntax().call(node, context)
    }

    /// The node kinds of a block that limits the local names that it
    /// declares. A language where a function limits its names gives none.
    fn block_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// The node kinds whose statements can run zero times, many times, or
    /// later, in a language where a function can bind a name many times and
    /// the declaration does not give the type.
    fn region_kinds(&self) -> flow::RegionKinds {
        flow::RegionKinds::default()
    }

    /// The bytes in which the parameters that the node at `node` binds are
    /// visible, when the node is a function value that opens no scope of its
    /// own. Without a range, a parameter is visible in the whole owner.
    fn parameter_block(
        &self,
        node: Node<'_>,
        ancestors: &[Node<'_>],
    ) -> Option<std::ops::Range<usize>> {
        let nearest = std::iter::once(node).chain(ancestors.iter().rev().take(2).copied());
        nearest
            .filter(|candidate| self.lambda_kinds().contains(&candidate.kind()))
            .map(|lambda| lambda.byte_range())
            .next()
    }

    /// The node kinds of the definitions and function values that a returned
    /// value belongs to. The walk keeps the nearest one for a construction
    /// whose type the return type gives.
    fn return_owner_kinds(&self) -> &'static [&'static str] {
        &[]
    }

    /// The facts of a return owner. The walk asks once for each owner.
    fn return_owner<'tree>(&self, owner: Node<'tree>, _source: &[u8]) -> ReturnOwner<'tree> {
        ReturnOwner {
            node: owner,
            is_asynchronous: false,
            return_type: None,
        }
    }

    /// The node kinds of the function values that have parameters of their own.
    fn lambda_kinds(&self) -> &'static [&'static str] {
        &[]
    }

    /// Tells if the names that the declaration at `node` binds end with the
    /// nearest block.
    fn is_block_local(&self, _parent: Option<Node<'_>>) -> bool {
        true
    }

    /// The names that the node exports under a different name, as the local
    /// name and the exported name. For example, `export { a as b }` gives `a` and `b`.
    fn export_aliases(&self, _node: Node<'_>, _context: &Context<'_, '_>) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Each node kind for which the walk calls `locals`.
    fn local_kinds(&self) -> Vec<&'static str> {
        self.call_syntax().local_kinds()
    }

    /// Adds the local names that a node binds. The default reads the table.
    fn locals(&self, node: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<LocalName>) {
        self.call_syntax().locals(node, context, out);
    }

    /// Each node kind that `call` or `locals` compares with, and that is not
    /// in the table. The grammar lint examines these kinds.
    fn call_hook_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// The table that tells where the language uses a function as a value.
    fn value_syntax(&self) -> ValueSyntax {
        ValueSyntax::default()
    }

    /// Each node kind for which the walk calls `function_values`.
    fn value_kinds(&self) -> Vec<&'static str> {
        self.value_syntax().position_kinds()
    }

    /// Adds each use of a name as a value at a node. The default reads the
    /// table. The resolver tells if the name is a function.
    fn function_values<'tree>(
        &self,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
        out: &mut Vec<ValueUse<'tree>>,
    ) {
        self.value_syntax()
            .values(&self.call_syntax(), node, context, out);
    }

    /// Each node kind that `function_values` compares with, and that is not
    /// in the table. The grammar lint examines these kinds.
    fn value_hook_kinds(&self) -> Vec<&'static str> {
        Vec::new()
    }
}

/// Gives the specification of a language.
pub fn language_spec(language: Language) -> &'static dyn LanguageSpec {
    match language {
        Language::Go => &lang::go::Go,
        Language::Rust => &lang::rust::Rust,
        Language::Python => &lang::python::Python,
        Language::JavaScript | Language::Jsx => &lang::ecma::JAVASCRIPT,
        Language::TypeScript | Language::Tsx => &lang::ecma::TYPESCRIPT,
        Language::Java => &lang::java::Java,
        Language::CSharp => &lang::csharp::CSharp,
        Language::C => &lang::c::C,
        Language::Cpp => &lang::cpp::Cpp,
        Language::Ruby => &lang::ruby::Ruby,
        Language::Php => &lang::php::Php,
        Language::Bash => &lang::bash::Bash,
    }
}

/// The first descendant of `node`, or `node` itself, that has one of the kinds.
pub fn find_descendant<'tree>(node: Node<'tree>, kinds: &[&str]) -> Option<Node<'tree>> {
    crate::parser::find_preorder(node, |node| kinds.contains(&node.kind()))
}

/// The nearest nodes below `node` that have one of the kinds. The search does
/// not go into a node that it collects.
pub fn collect_outermost<'tree>(node: Node<'tree>, kinds: &[&str], out: &mut Vec<Node<'tree>>) {
    crate::parser::walk_preorder(node, |descendant| {
        if descendant != node && kinds.contains(&descendant.kind()) {
            out.push(descendant);
            return Walk::SkipChildren;
        }
        Walk::Children
    });
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The text of the symbol range before the body. Without a body, the text is
/// the first line of the range.
fn signature(draft: &Draft<'_>, source: &[u8]) -> String {
    if let Some(signature) = &draft.signature {
        return collapse_whitespace(signature);
    }
    let start = draft.span.start_byte;
    let end = match draft.body {
        Some(body) if body.start_byte() > start => body.start_byte(),
        _ => draft.span.end_byte,
    };
    match draft.body {
        Some(_) => collapse_whitespace(&String::from_utf8_lossy(&source[start..end])),
        None => collapse_whitespace(&first_line(&source[start..end])),
    }
}

/// The list of the type parameters of a declaration.
pub(crate) fn type_parameter_list(declaration: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = declaration.walk();
    declaration
        .child_by_field_name("type_parameters")
        .or_else(|| {
            let mut children = declaration.children(&mut cursor);
            children.find(|child| child.kind() == "type_parameter_list")
        })
}

/// The names of a list of type parameters, or of a list of type arguments, in
/// order. A lifetime has no place in the list. An entry that is not one name
/// gives an empty name.
pub(crate) fn type_argument_names(list: Node<'_>, context: &Context<'_, '_>) -> Vec<String> {
    const NAMES: &[&str] = &["identifier", "type_identifier"];
    const WRAPPERS: &[&str] = &[
        "type_parameter",
        "type_parameter_declaration",
        "optional_type_parameter_declaration",
        "type_elem",
        "type_descriptor",
    ];
    let is_name = |node: &Node<'_>| NAMES.contains(&node.kind());
    let mut cursor = list.walk();
    let names = list
        .named_children(&mut cursor)
        .filter(|entry| !entry.is_extra())
        .filter(|entry| !["lifetime", "lifetime_parameter"].contains(&entry.kind()))
        .map(|entry| {
            let mut cursor = entry.walk();
            let name = Some(entry)
                .filter(is_name)
                .or_else(|| entry.child_by_field_name("name"))
                .or_else(|| match entry.kind() {
                    // A type argument of Go and C++ has a node around its type.
                    "type_elem" | "type_descriptor" if entry.named_child_count() > 1 => None,
                    kind if WRAPPERS.contains(&kind) => {
                        entry.named_children(&mut cursor).find(is_name)
                    }
                    _ => None,
                });
            name.filter(is_name)
                .map(|name| context.text(name))
                .unwrap_or_default()
        })
        .collect();
    names
}

/// The text before the first end of a line.
pub(crate) fn first_line(source: &[u8]) -> std::borrow::Cow<'_, str> {
    let end = source.iter().position(|byte| *byte == b'\n');
    String::from_utf8_lossy(&source[..end.unwrap_or(source.len())])
}

/// The comment before a node, and the row on which the code after it starts.
#[derive(Clone, Copy)]
struct CommentBefore<'tree> {
    comment: Node<'tree>,
    next_row: usize,
}

/// Tells if the comment before `parent` is also the comment before `node`: the
/// grammar puts an exported, a decorated, or a generic definition in a node of
/// its own, and the comment is before that node. A declaration can have a list
/// of definitions, thus only a definition on its first line has the comment.
/// The body of a Python or a Ruby definition starts with its first statement.
fn has_the_comment_of(parent: Node<'_>, node: Node<'_>, is_first: bool) -> bool {
    match parent.kind() {
        "export_statement"
        | "ambient_declaration"
        | "decorated_definition"
        | "template_declaration" => true,
        "type_declaration"
        | "type_definition"
        | "declaration"
        | "lexical_declaration"
        | "variable_declaration"
        | "variable_declarator" => node.start_position().row == parent.start_position().row,
        "block" | "body_statement" => is_first,
        _ => false,
    }
}

/// The comments that end on the line before the definition, with no line
/// between them. The attributes and the decorators of the definition are a part
/// of it.
fn doc(
    node: Node<'_>,
    comment_before: &HashMap<usize, CommentBefore<'_>>,
    source: &[u8],
) -> Option<String> {
    let mut lines = Vec::new();
    let mut previous = comment_before.get(&node.id());
    while let Some(CommentBefore { comment, next_row }) = previous {
        // The node of the `///` lines of C# contains the last line break, thus
        // it ends in column 0 of the line after the comment.
        let end = comment.end_position();
        let line_after = if end.column == 0 {
            end.row
        } else {
            end.row + 1
        };
        if line_after != *next_row {
            break;
        }
        let text = comment.utf8_text(source).unwrap_or("");
        lines.push(text.trim_end_matches(['\r', '\n']).to_string());
        previous = comment_before.get(&comment.id());
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    Some(lines.join("\n"))
}

/// A call with its byte range, its owner, its closure flag, and the byte
/// range of its receiver.
type RawCall<'tree> = (
    Call<'tree>,
    std::ops::Range<usize>,
    Option<usize>,
    bool,
    Option<(usize, usize)>,
    Option<String>,
);

/// What one declaration of a local name tells about the name.
#[derive(Clone, Copy)]
struct BoundName<'a> {
    /// The first byte of the value of the name. It is 0 for a name that has
    /// no value, as a parameter is.
    first_value: usize,
    /// The bytes of the block in which the name is visible. See `Local::block`.
    block: Option<&'a std::ops::Range<usize>>,
    /// The declaration has a type or a value.
    has_type_or_value: bool,
}

/// A range of bytes in `ValueSites::text`.
type TextRange = (u32, u32);

/// The expression before the name of a value.
#[derive(Debug, Clone, Copy)]
enum SiteReceiver {
    None,
    SelfValue,
    Super,
    Name(TextRange),
    Expression,
}

/// One use of a name as a value, before the resolution.
#[derive(Debug, Clone, Copy)]
struct ValueSite {
    name: TextRange,
    name_range: Span,
    start_byte: u32,
    end_byte: u32,
    /// The position in `FileSymbols::symbols` of the enclosing definition.
    owner: Option<u32>,
    receiver: SiteReceiver,
    qualifier: Option<TextRange>,
    /// See `ReferenceFacts::path`.
    path: Option<TextRange>,
    /// The byte range of the receiver expression in the source.
    receiver_range: Option<(u32, u32)>,
    /// The source text of the receiver expression.
    receiver_text: Option<TextRange>,
    arrow: bool,
    via_closure: bool,
    variable: bool,
    /// See `ReferenceFacts::global`.
    global: bool,
}

/// The uses of a name as a value in one file, before the resolution.
///
/// A repository has many uses, and the resolver keeps few of them. The uses
/// of a file are thus in two blocks of memory, one for the records and one
/// for the texts. A record of its own for each use, with a string for each
/// text, left the memory in small parts that the process did not use again.
#[derive(Debug, Clone, Default)]
pub struct ValueSites {
    text: String,
    sites: Vec<ValueSite>,
}

impl ValueSites {
    pub fn len(&self) -> usize {
        self.sites.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }

    fn add_text(&mut self, text: &str) -> TextRange {
        let start = self.text.len() as u32;
        self.text.push_str(text);
        (start, self.text.len() as u32)
    }

    fn text_of(&self, range: TextRange) -> &str {
        &self.text[range.0 as usize..range.1 as usize]
    }

    /// The path before the name of each use that has one, as `jobs` in `jobs::worker`.
    /// A path in an inline module of Rust is given from the file.
    pub fn qualifiers(&self) -> impl Iterator<Item = &str> {
        self.sites
            .iter()
            .filter_map(|site| site.path.or(site.qualifier))
            .map(|qualifier| self.text_of(qualifier))
    }

    /// The name of the use at `position`.
    pub fn name(&self, position: usize) -> &str {
        self.text_of(self.sites[position].name)
    }

    /// Tells if the use at `position` is one name, without a receiver and without a path.
    pub fn is_bare(&self, position: usize) -> bool {
        let site = &self.sites[position];
        matches!(site.receiver, SiteReceiver::None) && site.qualifier.is_none()
    }

    /// Keeps the uses for which `keep` is true. `keep` gets the position of the use.
    pub fn retain(&mut self, mut keep: impl FnMut(usize) -> bool) {
        let mut position = 0;
        self.sites.retain(|_| {
            position += 1;
            keep(position - 1)
        });
        self.sites.shrink_to_fit();
    }

    /// The reference and the resolver facts of the use at `position`. `file`
    /// is the path of the file, and `symbols` has the symbols of the file.
    pub fn reference(
        &self,
        position: usize,
        file: &SharedStr,
        symbols: &[Symbol],
    ) -> (Reference, ReferenceFacts) {
        let site = &self.sites[position];
        let receiver = match site.receiver {
            SiteReceiver::None => None,
            SiteReceiver::SelfValue => Some(Receiver::SelfValue),
            SiteReceiver::Super => Some(Receiver::Super),
            SiteReceiver::Name(name) => Some(Receiver::Name(self.text_of(name).to_string())),
            SiteReceiver::Expression => Some(Receiver::Expression),
        };
        let receiver_text = site.receiver_text.map(|text| self.text_of(text));
        let reference = Reference {
            file: file.clone(),
            name_range: site.name_range,
            name: self.text_of(site.name).to_string(),
            kind: ReferenceKind::FunctionReference,
            enclosing: site.owner.map(|owner| symbols[owner as usize].key.clone()),
            via_closure: site.via_closure,
            receiver,
            qualifier: site
                .qualifier
                .map(|qualifier| self.text_of(qualifier).to_string()),
            arity: NO_ARITY,
            resolution: Resolution {
                status: ResolutionStatus::Unresolved,
                basis: None,
                candidates: Vec::new(),
                superseded: Vec::new(),
            },
        };
        let facts = ReferenceFacts {
            start_byte: site.start_byte as usize,
            end_byte: site.end_byte as usize,
            owner: site.owner.map(|owner| owner as usize),
            arguments: Vec::new(),
            receiver: site
                .receiver_range
                .map(|(start, end)| (start as usize, end as usize)),
            receiver_path: receiver_text
                .and_then(|text| name_path(text).or_else(|| indexed_path(text)))
                .map(ReceiverPath::from),
            component: false,
            receiver_type: None,
            path: site.path.map(|path| self.text_of(path).to_string()),
            receiver_indexed: receiver_text.is_some_and(|text| indexed_path(text).is_some()),
            tried: false,
            arrow: site.arrow,
            typed: false,
            nullable_target: false,
            variable: site.variable,
            global: site.global,
            alias: None,
        };
        (reference, facts)
    }
}

/// A decorator of an `export` statement that declares a class.
struct Decorated {
    depth: usize,
    /// The node ID of the class.
    class: Option<usize>,
    /// The owner of the decorator itself, outside the class.
    owner: Option<usize>,
}

/// A run of decorators in the body of a class, and the lengths of the
/// collected facts when the run began.
struct PendingDecorators {
    /// The node ID of the body of the class.
    body: usize,
    body_depth: usize,
    /// The owner of the calls of the run before the walk enters the method.
    owner: Option<usize>,
    calls: usize,
    values: usize,
    locals: usize,
}

/// The null values of the languages with `region_kinds`.
const NULL_VALUES: [&[u8]; 6] = [b"None", b"nil", b"null", b"NULL", b"undefined", b"void 0"];

/// A local name, the node of its owner, its block, and its binding.
type RawLocal = (
    LocalName,
    Option<usize>,
    Option<std::ops::Range<usize>>,
    flow::Binding,
);

/// The variables around a PHP function value with a name that it can write.
struct Capture<'a> {
    names: Vec<&'a str>,
    /// The node of the definition around the function value.
    owner: Option<usize>,
    /// The region of the function value in that definition.
    region: usize,
}

struct Extractor<'a, 'tree> {
    spec: &'a dyn LanguageSpec,
    /// The facts of Python classes. `None` for a different language.
    python: Option<crate::index::lang::python_classes::Collector>,
    /// The comment before each node that follows a comment, by the id of the node.
    /// `Node::prev_sibling` searches from the root, so the walk records the sibling.
    comment_before: HashMap<usize, CommentBefore<'tree>>,
    rules: HashMap<&'static str, DefinitionRule>,
    file: &'a str,
    source: &'a [u8],
    scopes: Vec<Scope<'tree>>,
    /// The number of functions in `scopes`.
    function_scopes: usize,
    scope_depths: Vec<usize>,
    found: Vec<(Draft<'tree>, Exported)>,
    import_kinds: Vec<&'static str>,
    generated_kinds: Vec<&'static str>,
    module_kinds: Vec<&'static str>,
    imports: Vec<ImportBinding>,
    /// The node of the definition that contains each import.
    import_owners: Vec<Option<usize>>,
    /// The names of the file that a Python function writes, with the node of
    /// the function.
    global_names: HashSet<(Option<usize>, &'a str)>,
    /// The variables of `use (&$name)`, with the start of the function value.
    captured_names: HashSet<(usize, &'a str)>,
    /// The same variables of the function values that have a name, by the node.
    captures: HashMap<usize, Capture<'a>>,
    modules: Vec<String>,
    /// See `FileSymbols::file_namespace`.
    file_namespace: Option<String>,
    /// The node ID of the last type that gave `Draft::owner_parameters`, and the names.
    owner_parameters: RefCell<Option<(usize, Arc<[String]>)>>,
    /// For each scope, the node ID of the definition that opened it.
    scope_owners: Vec<Option<usize>>,
    /// The depths of the function values that have no name and contain the current node.
    closure_depths: Vec<usize>,
    /// The decorators of `export` statements that contain the current node.
    decorators: Vec<Decorated>,
    /// The runs of decorators in the body of a class whose method the walk
    /// has not entered.
    pending_decorators: Vec<PendingDecorators>,
    call_kinds: Vec<&'static str>,
    local_kinds: Vec<&'static str>,
    /// One entry for each kind ID that the walk found.
    facts_of_kinds: Vec<Option<KindFacts>>,
    /// The nodes that contain the current node, from the root.
    ancestors: Vec<Node<'tree>>,
    return_owner_kinds: &'static [&'static str],
    /// The ancestors that have a kind of `return_owner_kinds`, the nearest last.
    return_owners: Vec<ReturnOwner<'tree>>,
    return_type_field: &'static str,
    /// Each call with its start byte, its owner, and its closure flag.
    calls: Vec<RawCall<'tree>>,
    value_kinds: Vec<&'static str>,
    /// Each use of a name as a value, with its owner and its closure flag.
    values: Vec<(ValueUse<'tree>, Option<usize>, bool)>,
    locals: Vec<RawLocal>,
    region_kinds: flow::RegionKinds,
    /// See `FileSymbols::regions`.
    regions: Vec<Region>,
    /// See `FileSymbols::closures`.
    closures: Vec<std::ops::Range<usize>>,
    /// See `FileSymbols::loops`.
    loops: Vec<std::ops::Range<usize>>,
    /// The regions that contain the current node, the nearest last: the depth
    /// of the node, the region, and its position in `regions` when it binds a
    /// name. It is empty for a language without `region_kinds`.
    open_regions: Vec<(usize, Region, Option<usize>)>,
    /// The type and the trait of each implementation block, and the node ID of
    /// the definition that contains the block.
    implementations: Vec<(String, String, Option<usize>)>,
    block_kinds: Vec<&'static str>,
    /// The ancestors of a kind in `block_kinds`, the nearest last.
    blocks: Vec<Node<'tree>>,
    /// The local name and the exported name of each export of a name of this
    /// file under a different name.
    export_aliases: Vec<(String, String)>,
    scoped_name_kinds: Vec<&'static str>,
    /// See `FileSymbols::scoped_names`.
    scoped_names: Vec<ScopedName>,
    conversion_kinds: Vec<&'static str>,
    /// See `FileSymbols::converted_types`.
    converted_types: BTreeSet<String>,
    language: Language,
    members: Option<Recorder>,
    memo: Memo,
    node_memo: NodeMemo<'tree>,
    test_mark_kinds: &'static [&'static str],
    /// The ancestors that have a kind of `test_code::owner_kinds`, the nearest last.
    test_owners: Vec<test_code::Owner<'tree>>,
    test_callee_roots: test_code::CalleeRoots<'tree>,
    test_attribute_parents: test_code::AttributeParents,
    test_marks: Vec<TestMark>,
    in_test_file: bool,
}

/// What the walk does for the nodes of one kind.
#[derive(Clone, Copy)]
struct KindFacts {
    imports: bool,
    module: bool,
    call: bool,
    local: bool,
    value: bool,
    scope: bool,
    test_mark: bool,
    generated: bool,
    scoped_name: bool,
    conversion: bool,
    rule: Option<DefinitionRule>,
    region: Option<RegionKind>,
    /// The roles of the kind in the facts of the members, as `members::kind_bits` gives.
    member_bits: u8,
}

impl<'tree> Extractor<'_, 'tree> {
    /// The facts of the kind of `node`. The kind ID is the key, because the
    /// text of a kind needs a string comparison for each rule and each node.
    fn kind_facts(&mut self, node: Node<'tree>) -> KindFacts {
        let id = usize::from(node.kind_id());
        if self.facts_of_kinds.len() <= id {
            self.facts_of_kinds.resize(id + 1, None);
        }
        if let Some(facts) = self.facts_of_kinds[id] {
            return facts;
        }
        let kind = node.kind();
        let facts = KindFacts {
            imports: self.import_kinds.contains(&kind),
            module: self.module_kinds.contains(&kind),
            call: self.call_kinds.contains(&kind),
            local: self.local_kinds.contains(&kind),
            value: self.value_kinds.contains(&kind),
            scope: self.spec.scope_kinds().contains(&kind),
            test_mark: self.test_mark_kinds.contains(&kind),
            generated: self.generated_kinds.contains(&kind),
            scoped_name: self.scoped_name_kinds.contains(&kind),
            conversion: self.conversion_kinds.contains(&kind),
            rule: self.rules.get(kind).copied(),
            region: self.region_kinds.of(kind),
            member_bits: self.members.as_ref().map_or(0, |recorder| {
                members::kind_bits(self.language, &recorder.syntax, kind)
            }),
        };
        self.facts_of_kinds[id] = Some(facts);
        facts
    }

    /// The node ID of the nearest definition that contains the current node.
    fn owner(&self) -> Option<usize> {
        self.scope_owners.iter().rev().flatten().next().copied()
    }

    /// Gives the calls in a decorator the definition that it decorates as
    /// their caller, when the decorator is outside the node of that
    /// definition. TypeScript puts the decorator of
    /// `@Decorator() export class Name` in the `export` statement, and the
    /// decorator of a method in the body of the class before the method.
    ///
    /// The method is not known until the walk enters it. Thus the calls of
    /// a run of decorators in the body of a class first have the class as
    /// their caller, and the walk changes the caller when it enters the
    /// method that follows the run.
    fn track_decorators(&mut self, node: Node<'tree>, depth: usize) {
        let parent = self.ancestors.last().copied();
        let in_parent =
            |run: &PendingDecorators| parent.is_some_and(|parent| parent.id() == run.body);
        let consumes = !["decorator", "comment"].contains(&node.kind());
        if consumes && self.pending_decorators.last().is_some_and(in_parent) {
            let run = self.pending_decorators.pop().expect("a pending run");
            if node.kind() == "method_definition" {
                // A definition in a decorator argument stays the caller of
                // the calls in its body.
                let method = Some(node.id());
                for call in &mut self.calls[run.calls..] {
                    if call.2 == run.owner {
                        call.2 = method;
                    }
                }
                for value in &mut self.values[run.values..] {
                    if value.1 == run.owner {
                        value.1 = method;
                    }
                }
                for local in &mut self.locals[run.locals..] {
                    if local.1 == run.owner {
                        local.1 = method;
                    }
                }
            }
        }
        if node.kind() != "decorator" {
            return;
        }
        let Some(parent) = parent else {
            return;
        };
        match parent.kind() {
            "export_statement" => {
                let class = parent
                    .child_by_field_name("declaration")
                    .filter(|declaration| declaration.kind().ends_with("class_declaration"))
                    .map(|declaration| declaration.id());
                self.decorators.push(Decorated {
                    depth,
                    class,
                    owner: self.owner(),
                });
            }
            "class_body" if !self.pending_decorators.last().is_some_and(in_parent) => {
                self.pending_decorators.push(PendingDecorators {
                    body: parent.id(),
                    body_depth: depth - 1,
                    owner: self.owner(),
                    calls: self.calls.len(),
                    values: self.values.len(),
                    locals: self.locals.len(),
                });
            }
            _ => {}
        }
    }

    fn context(&self, node: Node<'tree>) -> Context<'_, 'tree> {
        Context {
            file: self.file,
            source: self.source,
            scopes: &self.scopes,
            function_scopes: self.function_scopes,
            ancestors: &self.ancestors,
            return_owner: self.return_owners.last().copied(),
            members: self.members.as_ref(),
            current: Some((node.id(), self.ancestors.last().copied())),
            memo: &self.memo,
            node_memo: &self.node_memo,
        }
    }

    /// The methods that `node` defines without a body. Each draft has `node`
    /// as its node, and the span of its name.
    fn generated_drafts(&self, node: Node<'tree>) -> Vec<(Draft<'tree>, Exported)> {
        let context = self.context(node);
        let in_type = context
            .container()
            .is_some_and(|scope| scope.role == ScopeRole::Type);
        if !in_type {
            return Vec::new();
        }
        self.spec
            .generated_methods(node, &context)
            .into_iter()
            .map(|(name_node, name, owner)| {
                let mut draft = self.new_draft(node, name_node, SymbolKind::Method, &context);
                draft.name = name;
                draft.span = Span::of(&name_node);
                draft.body = None;
                draft.parameter_count = None;
                draft.arity = None;
                draft.parameter_types = None;
                draft.return_type = None;
                draft.generated = Some(owner);
                draft.alias_of = self.spec.alias_of(node, &context);
                let exported = self.spec.exported(&draft, &context);
                (draft, exported)
            })
            .collect()
    }

    fn new_draft(
        &self,
        node: Node<'tree>,
        name_node: Node<'tree>,
        kind: SymbolKind,
        context: &Context<'_, 'tree>,
    ) -> Draft<'tree> {
        let list = node
            .child_by_field_name("parameters")
            .map(|parameters| parameter_list(parameters, self.source));
        Draft {
            node,
            name_node,
            name: context.text(name_node),
            kind,
            container: context.container().map(|scope| scope.name.clone()),
            container_path: context.path(),
            receiver_type: None,
            supertypes: Vec::new(),
            supertype_arguments: Vec::new(),
            span: Span::of(&node),
            body: node.child_by_field_name("body"),
            role: ScopeRole::Function,
            parameter_count: list.as_ref().map(|list| list.types.len()),
            arity: list.as_ref().map(|list| list.arity),
            parameter_types: list.map(|list| list.types),
            owner: self.owner(),
            return_type: (!self.return_type_field.is_empty())
                .then(|| node.child_by_field_name(self.return_type_field))
                .flatten()
                .map(|result| context.text(result)),
            type_parameters: Vec::new(),
            owner_parameters: Arc::default(),
            trait_implementation: false,
            blanket_implementation: false,
            default_export: false,
            function_value: false,
            c_linkage: false,
            specialization: false,
            defined_type: false,
            prepends: Vec::new(),
            bases: Vec::new(),
            named_by_binding: false,
            condition: None,
            self_wrapper: None,
            singleton: false,
            partial: false,
            open_member: false,
            generated: None,
            signature: None,
            alias_of: None,
        }
    }

    fn draft(&self, node: Node<'tree>, rule: &DefinitionRule) -> Option<(Draft<'tree>, Exported)> {
        let context = self.context(node);
        let name_node = match rule.name {
            NameRule::Field(field) => node.child_by_field_name(field),
            NameRule::Hook => self.spec.name_node(node, &context),
        }?;
        let container = context.container();
        let in_type = container.is_some_and(|scope| scope.role == ScopeRole::Type);
        let kind = if in_type {
            rule.kind_in_type
        } else {
            rule.kind
        };
        let mut draft = self.new_draft(node, name_node, kind, &context);
        draft.named_by_binding = rule.name == NameRule::Hook
            && rule.kind != SymbolKind::Field
            && (name_node.start_byte() < node.start_byte()
                || name_node.end_byte() > node.end_byte());
        if draft.kind == SymbolKind::Module {
            draft.role = ScopeRole::Module;
        } else if draft.kind.is_type() {
            draft.role = ScopeRole::Type;
        }
        if !self.spec.refine(&mut draft, &context) || draft.name.is_empty() {
            return None;
        }
        if self.members.is_some() && draft.kind.is_type() {
            draft.bases = members::bases(self.language, node, self.source);
        }
        // The declared type of a field is in the place of a result type.
        if draft.kind == SymbolKind::Field && draft.return_type.is_none() {
            draft.return_type = node
                .child_by_field_name("type")
                .map(|declared| context.text(declared));
        }
        draft.owner_parameters = self.owner_parameters(&draft, &context);
        let exported = self.spec.exported(&draft, &context);
        Some((draft, exported))
    }

    /// See `Draft::owner_parameters`.
    fn owner_parameters(
        &self,
        draft: &Draft<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Arc<[String]> {
        let (Some(members), Some(result)) = (&self.members, &draft.return_type) else {
            return Arc::default();
        };
        let words = || {
            result.split(|character: char| {
                !(character.is_alphanumeric() || character == '_' || character == '$')
            })
        };
        let end = draft.node.end_byte();
        let is_member = draft.container.is_some() && !draft.kind.is_type();
        if !is_member || !words().any(|word| members.is_type_parameter_in_scope(word, end)) {
            return Arc::default();
        }
        let own = type_parameter_list(draft.node)
            .map(|list| type_argument_names(list, context))
            .unwrap_or_default();
        if words().any(|word| own.iter().any(|name| name == word)) {
            return Arc::default();
        }
        // The members in the body of one type have one list.
        let body = context
            .container()
            .filter(|_| draft.receiver_type.is_none());
        let Some(body) = body.map(|scope| scope.node.id()) else {
            return self.spec.owner_parameters(draft, context).into();
        };
        let mut last = self.owner_parameters.borrow_mut();
        match &*last {
            Some((known, names)) if *known == body => names.clone(),
            _ => {
                let names: Arc<[String]> = self.spec.owner_parameters(draft, context).into();
                *last = Some((body, names.clone()));
                names
            }
        }
    }

    fn enter(&mut self, node: Node<'tree>, depth: usize) {
        // A keyword token can have the same kind string as a named node, for example `class`.
        if !node.is_named() {
            return;
        }
        if let Some(python) = &mut self.python {
            python.enter(node, depth, self.source);
        }
        self.track_decorators(node, depth);
        let KindFacts {
            imports,
            module,
            call,
            local,
            value,
            scope: opens_scope,
            test_mark,
            generated,
            scoped_name,
            conversion,
            rule,
            region,
            member_bits,
        } = self.kind_facts(node);
        if test_mark {
            test_code::marks(
                node,
                &MarkContext {
                    language: self.language,
                    source: self.source,
                    ancestors: &self.ancestors,
                    owners: &self.test_owners,
                    callee_roots: &self.test_callee_roots,
                    attribute_parents: &self.test_attribute_parents,
                    in_test_file: self.in_test_file,
                },
                &mut self.test_marks,
            );
        }
        if member_bits != 0 {
            if let Some(recorder) = self.members.as_mut() {
                recorder.visit(
                    node,
                    member_bits,
                    self.source,
                    &self.scopes,
                    &self.ancestors,
                );
            }
        }
        if imports || module {
            let context = Context {
                file: self.file,
                source: self.source,
                scopes: &self.scopes,
                function_scopes: self.function_scopes,
                ancestors: &self.ancestors,
                return_owner: self.return_owners.last().copied(),
                members: self.members.as_ref(),
                current: Some((node.id(), self.ancestors.last().copied())),
                memo: &self.memo,
                node_memo: &self.node_memo,
            };
            if imports {
                let before = self.imports.len();
                self.spec.imports(node, &context, &mut self.imports);
                let owner = self.owner();
                let block = self.import_block();
                for binding in &mut self.imports[before..] {
                    binding.block = block.clone();
                }
                if node.kind() == lang::python::GLOBAL_STATEMENT {
                    let mut cursor = node.walk();
                    let names = node.named_children(&mut cursor);
                    let text = |name: Node<'_>| self.source.get(name.byte_range());
                    let names = names.filter_map(|name| std::str::from_utf8(text(name)?).ok());
                    self.global_names.extend(names.map(|name| (owner, name)));
                }
                self.import_owners.resize(self.imports.len(), owner);
                self.export_aliases
                    .extend(self.spec.export_aliases(node, &context));
            }
            if module {
                let name = self.spec.module_name(node, &context);
                if self.spec.is_file_namespace(node) {
                    self.file_namespace.clone_from(&name);
                }
                self.modules.extend(name);
            }
        }
        if call || local || value {
            let context = Context {
                file: self.file,
                source: self.source,
                scopes: &self.scopes,
                function_scopes: self.function_scopes,
                ancestors: &self.ancestors,
                return_owner: self.return_owners.last().copied(),
                members: self.members.as_ref(),
                current: Some((node.id(), self.ancestors.last().copied())),
                memo: &self.memo,
                node_memo: &self.node_memo,
            };
            let owner = self.owner();
            // A definition in the decorator argument stays the owner.
            let owner = self
                .decorators
                .last()
                .filter(|decorated| decorated.owner == owner)
                .and_then(|decorated| decorated.class)
                .or(owner);
            if let Some(call) = call.then(|| self.spec.call(node, &context)).flatten() {
                let via_closure = !self.closure_depths.is_empty();
                let receiver = self.spec.call_syntax().receiver_range(node);
                let cast = self.spec.call_syntax().receiver_cast(node, &context);
                self.calls
                    .push((call, node.byte_range(), owner, via_closure, receiver, cast));
            }
            if value {
                let mut uses = Vec::new();
                self.spec.function_values(node, &context, &mut uses);
                let via_closure = !self.closure_depths.is_empty();
                self.values
                    .extend(uses.into_iter().map(|used| (used, owner, via_closure)));
            }
            if local {
                let mut names = Vec::new();
                self.spec.locals(node, &context, &mut names);
                let block = self.block_of();
                let parameter_block = self.spec.parameter_block(node, &self.ancestors);
                let binding = self.binding(node, region.filter(|_| !names.is_empty()));
                for name in names {
                    let block = if name.is_parameter {
                        parameter_block.clone()
                    } else {
                        name.visible.clone().or_else(|| block.clone())
                    };
                    let after =
                        (name.visible.as_ref())
                            .filter(|_| name.stays_bound)
                            .map(|visible| flow::Binding {
                                at: visible.end,
                                from: visible.end,
                                ..binding
                            });
                    let unknown = after.map(|after| {
                        let name = LocalName::untyped(name.name.clone());
                        (name, owner, None, after)
                    });
                    self.locals.push((name, owner, block, binding));
                    self.locals.extend(unknown);
                }
            }
        }
        if generated {
            let drafts = self.generated_drafts(node);
            self.found.extend(drafts);
        }
        if scoped_name {
            let mut names = Vec::new();
            self.spec
                .scoped_names(node, &self.context(node), &mut names);
            self.scoped_names.extend(names);
        }
        if conversion {
            let types = self.spec.converted_types(node, &self.context(node));
            self.converted_types.extend(types);
        }
        if opens_scope {
            let implementation = self.spec.implementation(node, &self.context(node));
            let owner = self.owner();
            self.implementations
                .extend(implementation.map(|(name, implemented)| (name, implemented, owner)));
        }
        let definition = rule.and_then(|rule| self.draft(node, &rule));
        let function_value =
            rule.is_some_and(|rule| rule.name == NameRule::Hook && rule.kind != SymbolKind::Field);
        if definition.is_none() && function_value {
            self.closure_depths.push(depth);
        }
        let owner = definition.as_ref().map(|_| node.id());
        let defines = definition.is_some();
        let scope = match definition {
            // A field opens no scope. A function value in the first value of
            // a field is in the scope of the type.
            Some((draft, exported)) if draft.kind == SymbolKind::Field => {
                self.found.push((draft, exported));
                None
            }
            Some((draft, exported)) => {
                let path = draft.container_path.child(&draft.name);
                let scope = Scope {
                    node,
                    name: draft.name.clone(),
                    role: draft.role,
                    kind: Some(draft.kind),
                    exported: exported.clone(),
                    path,
                };
                self.found.push((draft, exported));
                Some(scope)
            }
            None if !opens_scope => None,
            None => self.spec.scope(
                node,
                &Context {
                    file: self.file,
                    source: self.source,
                    scopes: &self.scopes,
                    function_scopes: self.function_scopes,
                    ancestors: &self.ancestors,
                    return_owner: self.return_owners.last().copied(),
                    members: self.members.as_ref(),
                    current: Some((node.id(), self.ancestors.last().copied())),
                    memo: &self.memo,
                    node_memo: &self.node_memo,
                },
            ),
        };
        if let Some(scope) = scope {
            if !defines && scope.role == ScopeRole::Type {
                if let Some(recorder) = self.members.as_mut() {
                    recorder.blocks.push(PendingBlock {
                        node: node.id(),
                        path: scope.path.clone(),
                        end_line: node.end_position().row as u32 + 1,
                    });
                }
            }
            self.function_scopes += usize::from(scope.role == ScopeRole::Function);
            self.scopes.push(scope);
            self.scope_depths.push(depth);
            self.scope_owners.push(owner);
        }
    }

    /// Where the names that the node binds get their values. The names of a
    /// statement with a body get them for the body, as a loop variable does.
    fn binding(&mut self, node: Node<'tree>, kind: Option<RegionKind>) -> flow::Binding {
        let at = node.start_byte();
        let Some((_, outer, position)) = self.open_regions.last_mut() else {
            return flow::Binding::default();
        };
        let body = node
            .child_by_field_name("body")
            .map(|body| body.byte_range());
        let from = body.as_ref().map_or(node.end_byte(), |body| body.start);
        let region = match kind {
            Some(kind) => {
                let mut own = outer.child(node, kind);
                own.within = body.unwrap_or(own.within);
                self.regions.push(own);
                self.regions.len() - 1
            }
            None => *position.get_or_insert_with(|| {
                self.regions.push(outer.clone());
                self.regions.len() - 1
            }),
        };
        flow::Binding { at, from, region }
    }

    /// Opens the region of the node at `depth`, after `enter`.
    fn open_region(&mut self, node: Node<'tree>, depth: usize) {
        let kind = self.kind_facts(node).region.filter(|_| node.is_named());
        let Some((_, outer, _)) = self.open_regions.last() else {
            return;
        };
        // The body of Python `with` always runs.
        let parent = self.ancestors.last().map(|parent| parent.kind());
        if node.kind() == "block" && parent == Some("with_statement") {
            return;
        }
        // A definition starts new names. A namespace has no owner.
        let defines = self.scope_depths.last() == Some(&depth)
            && self.scope_owners.last().is_some_and(Option::is_some);
        if self.language == Language::Php && kind == Some(RegionKind::Closure) {
            let names = lang::php::captured_references(node, self.source);
            if !defines {
                let start = node.start_byte();
                self.captured_names
                    .extend(names.into_iter().map(|name| (start, name)));
            } else if !names.is_empty() {
                let mut region = Region::definition(node.byte_range());
                region.closure = outer.closure.clone();
                self.regions.push(region);
                let capture = Capture {
                    names,
                    owner: self.scope_owners.iter().rev().flatten().nth(1).copied(),
                    region: self.regions.len() - 1,
                };
                self.captures.insert(node.id(), capture);
            }
        }
        let region = match kind {
            _ if defines => Region::definition(node.byte_range()),
            Some(kind) => outer.child(node, kind),
            None => return,
        };
        match kind {
            Some(RegionKind::Loop) => self.loops.push(node.byte_range()),
            Some(RegionKind::Closure) if !defines => self.closures.push(node.byte_range()),
            _ => {}
        }
        self.open_regions.push((depth, region, None));
    }

    /// The bytes of the nearest block that contains the declaration at
    /// `node`, in a language where a block limits its names.
    fn block_of(&self) -> Option<std::ops::Range<usize>> {
        if self.block_kinds.is_empty() || !self.spec.is_block_local(self.ancestors.last().copied())
        {
            return None;
        }
        self.blocks.last().map(|block| block.byte_range())
    }

    /// The bytes of the block that limits the name of an import at the walk.
    fn import_block(&self) -> Option<std::ops::Range<usize>> {
        let limits = match self.language {
            Language::Rust => true,
            Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx => {
                // `const a = await require("a")` has three nodes above the call.
                let mut above = self.ancestors.iter().rev().take(3);
                above.all(|ancestor| self.spec.is_block_local(Some(*ancestor)))
            }
            _ => false,
        };
        self.blocks
            .last()
            .filter(|_| limits)
            .map(|block| block.byte_range())
    }

    fn leave(&mut self, depth: usize) {
        if let Some(python) = &mut self.python {
            python.leave(depth);
        }
        if self.scope_depths.last() == Some(&depth) {
            self.scope_depths.pop();
            if let Some(scope) = self.scopes.pop() {
                self.function_scopes -= usize::from(scope.role == ScopeRole::Function);
            }
            self.scope_owners.pop();
        }
        if self.closure_depths.last() == Some(&depth) {
            self.closure_depths.pop();
        }
        if self
            .open_regions
            .last()
            .is_some_and(|(opened, _, _)| *opened == depth)
        {
            self.open_regions.pop();
        }
        if self
            .decorators
            .last()
            .is_some_and(|decorated| decorated.depth == depth)
        {
            self.decorators.pop();
        }
        if self
            .pending_decorators
            .last()
            .is_some_and(|run| run.body_depth == depth)
        {
            self.pending_decorators.pop();
        }
    }

    /// The walk does not use recursion, because generated source can have a very deep tree.
    fn walk(&mut self, root: Node<'tree>) {
        let mut cursor = root.walk();
        let mut depth = 0;
        let comment_kinds = self.spec.comment_kinds();
        let mut previous: Option<Node<'tree>> = None;
        loop {
            let node = cursor.node();
            let before = match previous {
                Some(sibling) if comment_kinds.contains(&sibling.kind()) => Some(CommentBefore {
                    comment: sibling,
                    next_row: node.start_position().row,
                }),
                // An attribute of Rust is a sibling of its item.
                Some(sibling) if sibling.kind() == "attribute_item" => {
                    self.comment_before.get(&sibling.id()).copied()
                }
                _ => self
                    .ancestors
                    .last()
                    .filter(|parent| has_the_comment_of(**parent, node, previous.is_none()))
                    .and_then(|parent| self.comment_before.get(&parent.id()).copied()),
            };
            if let Some(before) = before {
                self.comment_before.insert(node.id(), before);
            }
            self.enter(node, depth);
            previous = None;
            if cursor.goto_first_child() {
                self.open_region(node, depth);
                if self.return_owner_kinds.contains(&node.kind()) {
                    let owner = self.spec.return_owner(node, self.source);
                    self.return_owners.push(owner);
                }
                if self.block_kinds.contains(&node.kind()) {
                    self.blocks.push(node);
                }
                test_code::push_ancestor(
                    node,
                    self.language,
                    self.source,
                    &mut self.ancestors,
                    &mut self.test_owners,
                );
                depth += 1;
                continue;
            }
            loop {
                self.leave(depth);
                let left = cursor.node();
                if cursor.goto_next_sibling() {
                    previous = Some(left);
                    break;
                }
                if !cursor.goto_parent() {
                    return;
                }
                if let Some(left) = self.ancestors.last().copied() {
                    if self
                        .return_owners
                        .last()
                        .is_some_and(|owner| owner.node.id() == left.id())
                    {
                        self.return_owners.pop();
                    }
                    if self
                        .blocks
                        .last()
                        .is_some_and(|block| block.id() == left.id())
                    {
                        self.blocks.pop();
                    }
                }
                test_code::pop_ancestor(&mut self.ancestors, &mut self.test_owners);
                depth -= 1;
            }
        }
    }
}

/// The symbols of one file.
#[derive(Debug, Clone)]
pub struct FileSymbols {
    pub file: String,
    pub language: Language,
    pub symbols: Vec<Symbol>,
    /// One entry for each symbol, in the order of `symbols`.
    pub link_facts: Vec<LinkFacts>,
    /// The import bindings in source order. `resolve_imports` gives the targets.
    pub imports: Vec<ImportBinding>,
    /// The packages or the namespaces that the file declares.
    pub modules: Vec<String>,
    /// The call sites in source order. `resolve_references` gives the resolutions.
    pub references: Vec<Reference>,
    /// One entry for each reference, in the order of `references`.
    pub reference_facts: Vec<ReferenceFacts>,
    /// The uses of a function as a value, in source order. They are not
    /// calls, and they are not in `references`. `resolve_references` gives
    /// the list: a use is in it only when it has a candidate.
    pub function_references: Vec<Reference>,
    /// Each use of a name as a value that can name a function.
    /// `resolve_references` reads the uses and empties the list.
    pub value_sites: ValueSites,
    /// The parameters and the local variables of each function.
    pub locals: Vec<Local>,
    /// The statements that write a local variable that a different node
    /// declares.
    pub writes: Vec<Local>,
    /// The regions of `Local::binding`. It is empty for a language without
    /// `region_kinds`.
    pub regions: Vec<Region>,
    /// The bytes of each function value without a name that is a region.
    pub closures: Vec<std::ops::Range<usize>>,
    /// The bytes of each loop that is a region.
    pub loops: Vec<std::ops::Range<usize>>,
    /// The module file that each qualifier of a call names, by the text of
    /// the qualifier. `resolve_imports` gives the entries.
    pub path_targets: BTreeMap<String, String>,
    /// The names that the file binds again in a way that is not a symbol:
    /// a C macro, a Bash alias, a property of the global object of
    /// ECMAScript, and a Ruby singleton class of a constant.
    pub rebound: BTreeSet<String>,
    /// The Pinia stores at the top level of the file, sorted by name.
    pub stores: Vec<super::stores::Store>,
    /// Explicit exports that take precedence over wildcard store exports.
    pub store_blockers: Vec<String>,
    /// The facts that the class metrics use.
    pub members: MemberFacts,
    /// The body of each Python class, in the order of the symbols.
    pub python_classes: Vec<crate::index::lang::python_classes::ClassBody>,
    /// The attributes that a Python file writes on an object other than `self`.
    pub attribute_writes: BTreeSet<String>,
    /// The BLAKE3 hash of the bytes that gave these facts.
    pub content_hash: [u8; 32],
    /// The tree of the file has a syntax error.
    pub syntax_error: bool,
    /// The byte ranges that the syntax makes test code, in order. No range is
    /// in a different range. See `crate::index::test_code`.
    pub test_ranges: Vec<std::ops::Range<usize>>,
    /// The first line and the last line of each range of `test_ranges`.
    pub test_lines: Vec<(u32, u32)>,
    /// The whole file is test code: its path follows a test convention, or a
    /// `#[cfg(test)]` declaration of a different file names it.
    pub test_file: bool,
    /// The tests of the file, in source order. See `crate::index::test_cases`.
    pub test_cases: Vec<TestCase>,
    /// The export table of the file has only its own names and its named
    /// re-exports, because its wildcard re-exports need more work than the
    /// cap of `crate::index::export_tables` gives.
    pub barrel_not_resolved: bool,
    /// The facts of a Vue component, or `None` for a file of a language.
    pub component: Option<crate::parser::vue::Facts>,
    /// The directory of the nearest `.csproj` file above a C# file. `None` is the part of the
    /// repository that no project file covers.
    pub csharp_project: Option<String>,
    /// The namespace of a C# file that has `namespace Name;`. It contains
    /// each type of the file, and the container path of a type does not have it.
    pub file_namespace: Option<String>,
    /// The namespaces of the `global using` directives of a C# file. They
    /// apply to each file of the project.
    pub global_usings: Vec<String>,
    /// The C++ names that a declaration gives to a different definition, in
    /// source order.
    pub scoped_names: Vec<ScopedName>,
    /// The names of the C# types that a user-defined implicit conversion of
    /// the file gives or takes.
    pub converted_types: BTreeSet<String>,
    /// The Rust traits that a type implements: the type and the trait of each
    /// `impl Trait for Type`, with their paths given from the file.
    pub implementations: Vec<(String, String)>,
}

/// The namespace and the types that contain a C# definition, as one path.
/// `file_namespace` is `FileSymbols::file_namespace`, and `containers` is the
/// container path of the definition, which has only a namespace with a body.
pub fn csharp_scope(file_namespace: Option<&str>, containers: &NamePath) -> String {
    let containers = containers.join(".");
    match file_namespace {
        Some(namespace) if containers.is_empty() => namespace.to_string(),
        Some(namespace) => format!("{namespace}.{containers}"),
        None => containers,
    }
}

impl FileSymbols {
    /// The byte is in test code. This is the one answer for each consumer
    /// that has a position and no symbol, as a sink has.
    pub fn is_test_at(&self, byte: usize) -> bool {
        self.test_file || test_code::is_in_ranges(&self.test_ranges, byte)
    }

    /// The line is in test code. Lines start at 1.
    pub fn is_test_at_line(&self, line: u32) -> bool {
        self.test_file || test_code::is_in_lines(&self.test_lines, line)
    }

    /// Tells if the symbols at `positions` are the definitions of one Rust
    /// item under different `cfg` conditions.
    ///
    /// The definitions have one name, one kind, one container path, and one
    /// `impl` block text. Each definition has a `cfg` attribute, and no two
    /// have the same attributes. Rust does not permit two definitions of one
    /// name in one scope, thus each build has a maximum of one of them.
    pub fn are_condition_twins(&self, positions: &[usize]) -> bool {
        let [first, _, ..] = positions else {
            return false;
        };
        let (lead, lead_facts) = (&self.symbols[*first], &self.link_facts[*first]);
        let mut seen = BTreeSet::new();
        positions.iter().all(|position| {
            let (symbol, facts) = (&self.symbols[*position], &self.link_facts[*position]);
            let same_item = symbol.name == lead.name
                && symbol.kind == lead.kind
                && facts.container_path == lead_facts.container_path;
            match (&facts.condition, &lead_facts.condition) {
                (Some(condition), Some(lead_condition)) => {
                    same_item
                        && condition.implementation == lead_condition.implementation
                        && seen.insert(condition.attributes.as_slice())
                }
                _ => false,
            }
        })
    }

    /// The bytes are the bytes that gave these facts.
    pub fn is_content_of_facts(&self, content: &[u8]) -> bool {
        *blake3::hash(content).as_bytes() == self.content_hash
    }
}

/// Completes the facts that need the symbols of a different file.
///
/// Give all the files of the index in one call. For example, a C++ definition
/// `int Scope::name() {}` gets its kind and its visibility from the
/// declaration in a header. The result does not depend on the order of `files`.
///
/// This function is the only step of the symbol extraction that reads more
/// than one file. When the module map of the shared index exists (migration
/// step 4), the module map must own this step.
pub fn link_files(files: &mut [FileSymbols]) {
    let mut sorted: Vec<&mut FileSymbols> = files.iter_mut().collect();
    sorted.sort_by(|left, right| left.file.cmp(&right.file));
    let mut languages: Vec<Language> = Vec::new();
    for file in &sorted {
        if !languages.contains(&file.language) {
            languages.push(file.language);
        }
    }
    for language in languages {
        let mut symbols: Vec<Linked<'_>> = sorted
            .iter_mut()
            .filter(|file| file.language == language)
            .flat_map(|file| {
                let FileSymbols {
                    symbols,
                    link_facts,
                    ..
                } = &mut **file;
                symbols
                    .iter_mut()
                    .zip(link_facts.iter())
                    .map(|(symbol, facts)| Linked { symbol, facts })
            })
            .collect();
        language_spec(language).link(&mut symbols);
    }
}

/// The names that a file binds again with a macro, an alias, an assignment to
/// the global object, or a singleton class. These bindings are not symbols.
/// Tells if a pattern of a parameter or a declaration binds `name`.
fn pattern_binds(pattern: Node<'_>, name: &str, source: &[u8]) -> bool {
    // A stack in place of recursion, because a pattern can nest to any depth.
    let mut pending = vec![pattern];
    while let Some(pattern) = pending.pop() {
        match pattern.kind() {
            "identifier" | "shorthand_property_identifier_pattern"
                if source[pattern.byte_range()] == *name.as_bytes() =>
            {
                return true;
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                pending.extend(pattern.child_by_field_name("left"));
            }
            "pair_pattern" => pending.extend(pattern.child_by_field_name("value")),
            "required_parameter" | "optional_parameter" => {
                pending.extend(pattern.child_by_field_name("pattern"));
            }
            "object_pattern" | "array_pattern" | "rest_pattern" | "formal_parameters" => {
                let mut cursor = pattern.walk();
                let children: Vec<Node<'_>> = pattern.named_children(&mut cursor).collect();
                pending.extend(children.into_iter().rev());
            }
            _ => {}
        }
    }
    false
}

/// The names of the global objects of ECMAScript.
const GLOBAL_OBJECTS: [&str; 4] = ["globalThis", "window", "global", "self"];

/// The node kinds whose body is the scope of a `var`, besides the program.
/// The parameters of such a node are outside this scope.
const VARIABLE_SCOPES: [&str; 7] = [
    "function_declaration",
    "function_expression",
    "generator_function",
    "generator_function_declaration",
    "arrow_function",
    "method_definition",
    "class_static_block",
];

/// The bindings of each definition for the variables that a function value in it
/// writes through `use (&$name)`. Such a variable is one variable in both.
fn captured_locals(extractor: &Extractor<'_, '_>) -> Vec<RawLocal> {
    /// The most function values around one write that the search reads.
    const DEPTH: usize = 64;
    let mut found = Vec::new();
    if extractor.captures.is_empty() {
        return found;
    }
    for (name, owner, _, binding) in &extractor.locals {
        let text = name.name.as_str();
        // A function value without a name has its own variable, or it writes
        // the variable around it.
        let is_own = |region: usize| {
            let closure = &extractor.regions[region].closure;
            closure
                .as_ref()
                .is_some_and(|closure| !extractor.captured_names.contains(&(closure.start, text)))
        };
        let (mut owner, mut binding) = (*owner, *binding);
        for _ in 0..DEPTH {
            let capture = owner
                .filter(|_| !is_own(binding.region))
                .and_then(|owner| extractor.captures.get(&owner))
                .filter(|capture| capture.names.contains(&text));
            let Some(capture) = capture else {
                break;
            };
            (owner, binding.region) = (capture.owner, capture.region);
            found.push((name.clone(), owner, None, binding));
        }
    }
    found
}

/// The block in which a variable is visible. `None` is the full definition.
type VisibleBlock = Option<std::ops::Range<usize>>;

/// Gives a variable of Ruby or PHP that a function value without a name makes
/// the function value as its block. A Ruby block writes the variable around it
/// when an earlier statement made one. A PHP function writes the variable
/// around it when it has the variable in `captured`.
fn limit_to_closures(
    locals: &mut [Local],
    regions: &[flow::Region],
    captured: &HashSet<(usize, &str)>,
    language: Language,
) {
    if !matches!(language, Language::Ruby | Language::Php) {
        return;
    }
    let mut order: Vec<usize> = (0..locals.len()).collect();
    order.sort_by_key(|position| (locals[*position].binding.at, *position));
    // The scopes of the variables with one name in one definition that contain
    // the current statement, the nearest last.
    let mut open: HashMap<(Option<usize>, String), Vec<VisibleBlock>> = HashMap::new();
    for position in order {
        let local = &mut locals[position];
        // An instance variable, a global variable, and a Ruby constant are
        // visible outside the function value.
        let is_variable =
            |first: char| first.is_lowercase() || first == '_' || language == Language::Php;
        if !local.name.name.chars().next().is_some_and(is_variable) {
            continue;
        }
        let at = local.binding.at;
        let closure = regions
            .get(local.binding.region)
            .and_then(|region| region.closure.clone());
        if language == Language::Php {
            let name = local.name.name.as_str();
            let own = closure.filter(|closure| !captured.contains(&(closure.start, name)));
            local.block = local.block.take().or(own);
            continue;
        }
        let scopes = open
            .entry((local.owner, local.name.name.clone()))
            .or_default();
        let ends_before =
            |scope: &VisibleBlock| scope.as_ref().is_some_and(|scope| !scope.contains(&at));
        while scopes.last().is_some_and(ends_before) {
            scopes.pop();
        }
        match (&local.block, scopes.last()) {
            (None, Some(scope)) => local.block = scope.clone(),
            (None, None) => {
                local.block = closure;
                scopes.push(local.block.clone());
            }
            (Some(block), _) => scopes.push(Some(block.clone())),
        }
    }
}

/// The node kinds that the global object name check reads.
pub fn rebound_scope_kinds(language: Language) -> Vec<&'static str> {
    match language {
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx => {
            let mut kinds = VARIABLE_SCOPES.to_vec();
            kinds.extend([
                "program",
                "statement_block",
                "for_in_statement",
                "for_statement",
                "lexical_declaration",
                "variable_declaration",
                "import_statement",
                "import_clause",
                "namespace_import",
                "import_specifier",
                "export_statement",
                "assignment_expression",
                "member_expression",
            ]);
            if matches!(language, Language::TypeScript | Language::Tsx) {
                kinds.extend(["import_alias", "import_require_clause"]);
            }
            kinds
        }
        _ => Vec::new(),
    }
}

/// Gives each local name that an `import` statement binds: the default
/// import, the namespace, and each named import under its alias.
fn import_bindings(statement: Node<'_>, mark: &mut dyn FnMut(Node<'_>)) {
    let mut stack = vec![statement];
    while let Some(current) = stack.pop() {
        let mut cursor = current.walk();
        for child in current.named_children(&mut cursor) {
            match (current.kind(), child.kind()) {
                ("import_clause" | "namespace_import" | "import_require_clause", "identifier") => {
                    mark(child);
                }
                ("import_specifier", _) => {
                    let local = current
                        .child_by_field_name("alias")
                        .or_else(|| current.child_by_field_name("name"));
                    if let Some(local) = local {
                        mark(local);
                    }
                    break;
                }
                _ => stack.push(child),
            }
        }
    }
}

/// Gives the name that a TypeScript `import name = Entity;` binds.
fn import_alias_binding(alias: Node<'_>, mark: &mut dyn FnMut(Node<'_>)) {
    if let Some(name) = alias
        .named_child(0)
        .filter(|name| name.kind() == "identifier")
    {
        mark(name);
    }
}

/// The global object names that a scope node binds, one bit for each name of
/// `GLOBAL_OBJECTS`: its parameters, the `let` and `const` variables of its
/// block, the variable of a loop, the parameter of a `catch` clause, and, for
/// a function or the program, each `var` that its body declares. A nested
/// function has its own `var` names.
fn scope_bindings(scope: Node<'_>, parent: Option<Node<'_>>, source: &[u8]) -> u8 {
    let mut mask = 0u8;
    let mut mark = |pattern: Node<'_>| {
        for (bit, name) in GLOBAL_OBJECTS.iter().enumerate() {
            if pattern_binds(pattern, name, source) {
                mask |= 1 << bit;
            }
        }
    };
    let declarators = |declaration: Node<'_>, mark: &mut dyn FnMut(Node<'_>)| {
        let mut cursor = declaration.walk();
        for declarator in declaration.named_children(&mut cursor) {
            if let Some(binding) = declarator.child_by_field_name("name") {
                mark(binding);
            }
        }
    };
    let parameters = scope
        .child_by_field_name("parameters")
        .or_else(|| scope.child_by_field_name("parameter"));
    if let Some(parameters) = parameters {
        mark(parameters);
    }
    match scope.kind() {
        "statement_block" | "program" => {
            let mut cursor = scope.walk();
            for statement in scope.named_children(&mut cursor) {
                if statement.kind() == "lexical_declaration" {
                    declarators(statement, &mut mark);
                } else if statement.kind() == "import_statement" {
                    import_bindings(statement, &mut mark);
                } else if statement.kind() == "import_alias" {
                    import_alias_binding(statement, &mut mark);
                } else if statement.kind() == "export_statement" {
                    let mut inner = statement.walk();
                    for exported in statement.named_children(&mut inner) {
                        if exported.kind() == "import_alias" {
                            import_alias_binding(exported, &mut mark);
                        }
                    }
                }
            }
        }
        "for_in_statement" => {
            let declares_variable = scope
                .child_by_field_name("kind")
                .is_some_and(|kind| source[kind.byte_range()] != *b"var");
            if declares_variable {
                if let Some(left) = scope.child_by_field_name("left") {
                    mark(left);
                }
            }
        }
        "for_statement" => {
            let initializer = scope
                .child_by_field_name("initializer")
                .filter(|initializer| initializer.kind() == "lexical_declaration");
            if let Some(initializer) = initializer {
                declarators(initializer, &mut mark);
            }
        }
        _ => {}
    }
    let is_body = scope.kind() == "statement_block"
        && parent.is_some_and(|parent| VARIABLE_SCOPES.contains(&parent.kind()));
    if is_body || scope.kind() == "program" {
        let mut stack = vec![scope];
        while let Some(current) = stack.pop() {
            let mut cursor = current.walk();
            for child in current.named_children(&mut cursor) {
                if VARIABLE_SCOPES.contains(&child.kind()) {
                    continue;
                }
                match child.kind() {
                    "variable_declaration" => declarators(child, &mut mark),
                    "for_in_statement" => {
                        let is_var = child
                            .child_by_field_name("kind")
                            .is_some_and(|kind| source[kind.byte_range()] == *b"var");
                        if let (true, Some(left)) = (is_var, child.child_by_field_name("left")) {
                            mark(left);
                        }
                    }
                    _ => {}
                }
                stack.push(child);
            }
        }
    }
    mask
}

/// The name that stands in the rebound names for a Rust `macro_rules!` whose
/// body has a `use` or an `extern crate`. The macro can bind any crate name.
pub const RUST_MACRO_IMPORT: &str = "<macro import>";

/// Tells if the tokens of a macro, outside string and character literals,
/// have `use` or `extern crate`.
fn has_import_tokens(node: Node<'_>, source: &[u8]) -> bool {
    let mut tokens: Vec<(usize, &[u8])> = Vec::new();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if current.kind().contains("literal") || current.kind() == "string_content" {
            continue;
        }
        if current.child_count() == 0 {
            tokens.push((current.start_byte(), &source[current.byte_range()]));
            continue;
        }
        let mut cursor = current.walk();
        stack.extend(current.children(&mut cursor));
    }
    tokens.sort_unstable_by_key(|(start, _)| *start);
    tokens
        .windows(2)
        .any(|pair| pair[0].1 == b"use" || (pair[0].1 == b"extern" && pair[1].1 == b"crate"))
        || tokens.last().is_some_and(|last| last.1 == b"use")
}

fn rebound_names(parsed: &ParseResult) -> BTreeSet<String> {
    if parsed.language == Language::Python {
        return crate::index::lang::python_builtins::builtin_patches(parsed);
    }
    // The walk is in source order. `path` holds the ancestors of the node, and
    // `bound[level]` the global object names that `path[..=level]` bind. The
    // tree-sitter parent of a node costs the depth of the node.
    let mut path: Vec<Node<'_>> = Vec::new();
    let mut bound: Vec<u8> = Vec::new();
    let text =
        |node: Node<'_>| String::from_utf8_lossy(&parsed.source[node.byte_range()]).to_string();
    let mut names = BTreeSet::new();
    let mut stack = vec![(parsed.root_node(), 0usize)];
    while let Some((node, depth)) = stack.pop() {
        path.truncate(depth);
        bound.truncate(depth);
        let mut cursor = node.walk();
        stack.extend(
            node.named_children(&mut cursor)
                .map(|child| (child, depth + 1)),
        );
        match (parsed.language, node.kind()) {
            (Language::C | Language::Cpp, "preproc_def" | "preproc_function_def") => {
                names.extend(node.child_by_field_name("name").map(text));
            }
            (Language::Rust, "macro_definition" | "macro_invocation")
                if has_import_tokens(node, &parsed.source) =>
            {
                names.insert(RUST_MACRO_IMPORT.to_string());
            }
            (Language::Bash, "command") => {
                let command = &parsed.source[node.byte_range()];
                if let Some(rest) = command.strip_prefix(b"alias ") {
                    for word in String::from_utf8_lossy(rest).split_whitespace() {
                        if let Some((name, _)) = word.split_once('=') {
                            names.insert(name.trim_matches(['\'', '"']).to_string());
                        }
                    }
                }
            }
            (
                Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx,
                "assignment_expression",
            ) => {
                let target = node
                    .child_by_field_name("left")
                    .filter(|left| left.kind() == "member_expression");
                let object = target.and_then(|target| target.child_by_field_name("object"));
                let property = target.and_then(|target| target.child_by_field_name("property"));
                if let (Some(object), Some(property)) = (object, property) {
                    let object_name = text(object);
                    let global = GLOBAL_OBJECTS
                        .iter()
                        .position(|name| *name == object_name.as_str());
                    if let Some(bit) = global {
                        while bound.len() < path.len() {
                            let scope = path[bound.len()];
                            let inherited = bound.last().copied().unwrap_or(0);
                            let parent = bound.len().checked_sub(1).map(|index| path[index]);
                            bound.push(inherited | scope_bindings(scope, parent, &parsed.source));
                        }
                        let hidden = bound.last().is_some_and(|mask| mask & (1 << bit) != 0);
                        if !hidden {
                            names.insert(text(property));
                        }
                    }
                }
            }
            (Language::Ruby, "singleton_class") => {
                names.extend(
                    node.child_by_field_name("value")
                        .filter(|value| value.kind() == "constant")
                        .map(text),
                );
            }
            _ => {}
        }
        path.push(node);
    }
    names
}

/// The inline modules of a Rust file. The names of one module are read one
/// time, and not for each name in the module.
struct InlineModules<'a> {
    symbols: &'a [Symbol],
    /// For each definition, the position of the nearest module that contains
    /// it or that is the definition. It is empty in a different language.
    nearest: Vec<Option<usize>>,
    /// For each definition, the position of the definition that contains it.
    parents: Vec<Option<usize>>,
    names: RefCell<HashMap<usize, Rc<[&'a str]>>>,
}

impl<'a> InlineModules<'a> {
    fn new(symbols: &'a [Symbol], link_facts: &[LinkFacts], language: Language) -> Self {
        let mut modules = InlineModules {
            symbols,
            nearest: Vec::new(),
            parents: Vec::new(),
            names: RefCell::default(),
        };
        if language != Language::Rust {
            return modules;
        }
        modules.parents = link_facts.iter().map(|facts| facts.parent).collect();
        let mut known: Vec<Option<Option<usize>>> = vec![None; symbols.len()];
        for start in 0..symbols.len() {
            let mut path = Vec::new();
            let mut current = Some(start);
            let found = loop {
                match current {
                    None => break None,
                    Some(position) if known[position].is_some() => {
                        break known[position].flatten();
                    }
                    Some(position) => {
                        path.push(position);
                        if symbols[position].kind == SymbolKind::Module {
                            break Some(position);
                        }
                        current = modules.parents[position];
                    }
                }
            };
            for position in path {
                known[position] = Some(found);
            }
        }
        modules.nearest = known.into_iter().map(Option::flatten).collect();
        modules
    }

    /// The names of the modules that contain the definition `owner`, or that
    /// are the definition, from the outermost.
    fn of(&self, owner: Option<usize>) -> Rc<[&'a str]> {
        let nearest = |owner: Option<usize>| self.nearest.get(owner?).copied().flatten();
        let Some(module) = nearest(owner) else {
            return Rc::default();
        };
        if let Some(names) = self.names.borrow().get(&module) {
            return Rc::clone(names);
        }
        let above = std::iter::successors(Some(module), |module| nearest(self.parents[*module]));
        let mut names: Vec<&str> = above
            .map(|module| self.symbols[module].name.as_str())
            .collect();
        names.reverse();
        let names: Rc<[&str]> = names.into();
        self.names.borrow_mut().insert(module, Rc::clone(&names));
        names
    }
}

/// Gives the paths of the declared types in the inline modules of Rust from the file.
fn rust_types_from_file(
    inline_modules: &InlineModules<'_>,
    link_facts: &mut [LinkFacts],
    locals: &mut [Local],
) {
    let relative = |text: &str| text.contains("self::") || text.contains("super::");
    let from_file = |text: &mut String, modules: &[&str]| {
        if let Some(path) = lang::rust::type_from_file(text, modules) {
            *text = path;
        }
    };
    for local in locals {
        if let Some(text) = local.name.type_name.as_mut().filter(|text| relative(text)) {
            from_file(text, &inline_modules.of(local.owner));
        }
    }
    for facts in link_facts {
        let mut texts = facts
            .return_type
            .iter()
            .chain(facts.parameter_types.iter().flatten());
        if texts.any(|text| relative(text)) {
            let modules = inline_modules.of(facts.parent);
            let parameters = facts.parameter_types.iter_mut().flatten();
            for text in facts.return_type.iter_mut().chain(parameters) {
                from_file(text, &modules);
            }
        }
    }
}

/// Extracts the symbols of one file in source order.
///
/// `file` is the path that the keys use.
pub fn extract_symbols(parsed: &ParseResult, file: &str) -> Vec<Symbol> {
    extract_file(parsed, file).symbols
}

/// Extracts the symbols of one file in source order, with the facts that
/// `link_files` uses.
pub fn extract_file(parsed: &ParseResult, file: &str) -> FileSymbols {
    let spec = language_spec(parsed.language);
    let mut extractor = Extractor {
        spec,
        python: (parsed.language == Language::Python)
            .then(crate::index::lang::python_classes::Collector::default),
        comment_before: HashMap::new(),
        rules: spec
            .definitions()
            .into_iter()
            .map(|rule| (rule.node_kind, rule))
            .collect(),
        file,
        source: &parsed.source,
        scopes: Vec::new(),
        function_scopes: 0,
        scope_depths: Vec::new(),
        found: Vec::new(),
        import_kinds: spec.import_kinds(),
        generated_kinds: spec.generated_kinds(),
        module_kinds: spec.module_kinds(),
        imports: Vec::new(),
        import_owners: Vec::new(),
        global_names: HashSet::new(),
        captured_names: HashSet::new(),
        captures: HashMap::new(),
        modules: Vec::new(),
        file_namespace: None,
        owner_parameters: RefCell::default(),
        scope_owners: Vec::new(),
        closure_depths: Vec::new(),
        decorators: Vec::new(),
        pending_decorators: Vec::new(),
        call_kinds: spec.call_kinds(),
        local_kinds: spec.local_kinds(),
        facts_of_kinds: Vec::new(),
        ancestors: Vec::new(),
        return_owner_kinds: spec.return_owner_kinds(),
        return_owners: Vec::new(),
        return_type_field: spec.call_syntax().return_type_field,
        calls: Vec::new(),
        value_kinds: spec.value_kinds(),
        values: Vec::new(),
        locals: Vec::new(),
        implementations: Vec::new(),
        block_kinds: spec.block_kinds(),
        blocks: Vec::new(),
        region_kinds: spec.region_kinds(),
        regions: Vec::new(),
        closures: Vec::new(),
        loops: Vec::new(),
        open_regions: Vec::new(),
        export_aliases: Vec::new(),
        scoped_name_kinds: spec.scoped_name_kinds(),
        scoped_names: Vec::new(),
        conversion_kinds: spec.conversion_kinds(),
        converted_types: BTreeSet::new(),
        language: parsed.language,
        members: Recorder::new(parsed.language),
        memo: Memo::default(),
        node_memo: NodeMemo::default(),
        test_mark_kinds: test_code::mark_kinds(parsed.language),
        test_owners: Vec::new(),
        test_callee_roots: test_code::CalleeRoots::default(),
        test_attribute_parents: test_code::AttributeParents::default(),
        test_marks: Vec::new(),
        in_test_file: test_code::is_test_path(file, parsed.language),
    };
    if !extractor.region_kinds.kinds().is_empty() {
        // The file is a region above the root node, and it stays open.
        let file = Region::definition(0..usize::MAX);
        extractor.open_regions.push((usize::MAX, file, None));
    }
    extractor.walk(parsed.root_node());
    let test_file = extractor.in_test_file;
    let captured = captured_locals(&extractor);
    let mark_table = MarkTable::new(std::mem::take(&mut extractor.test_marks));

    let python = extractor.python.take();
    let mut imports = extractor.imports;
    let import_owners = extractor.import_owners;
    let modules = extractor.modules;
    let file_namespace = extractor.file_namespace;
    let implementations = extractor.implementations;
    let export_aliases = extractor.export_aliases;
    let mut found = extractor.found;
    let comment_before = extractor.comment_before;
    found.sort_by_key(|(draft, _)| (draft.span.start_byte, draft.span.end_byte));
    // A generated method owns nothing, and its node can name several methods.
    let positions: HashMap<usize, usize> = found
        .iter()
        .enumerate()
        .filter(|(_, (draft, _))| draft.generated.is_none())
        .map(|(position, (draft, _))| (draft.node.id(), position))
        .collect();
    let position_of = |owner: Option<usize>| owner.and_then(|id| positions.get(&id).copied());
    for (binding, owner) in imports.iter_mut().zip(import_owners) {
        let is_global = binding
            .local_name
            .as_deref()
            .is_some_and(|name| extractor.global_names.contains(&(owner, name)));
        binding.owner = position_of(owner.filter(|_| !is_global));
    }
    let mut store_blockers = Vec::new();
    let stores = if matches!(
        parsed.language,
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx
    ) {
        store_blockers = super::stores::explicit_exports(parsed, &imports);
        let symbols_by_name = || {
            found
                .iter()
                .enumerate()
                .map(|(position, (draft, _))| (draft.name_node.start_byte(), position))
                .collect()
        };
        super::stores::stores(parsed, &imports, &export_aliases, symbols_by_name)
    } else {
        Vec::new()
    };
    let (writes, declared): (Vec<RawLocal>, Vec<RawLocal>) = extractor
        .locals
        .into_iter()
        .chain(captured)
        .partition(|(name, _, _, _)| name.is_write);
    let mut position = 0;
    let mut local_of = |(name, owner, block, binding): RawLocal| {
        position += 1;
        let is_empty = name.is_empty
            || name.value.clone().is_some_and(|value| {
                let value = parsed.source.get(value).unwrap_or_default();
                NULL_VALUES.contains(&value)
            });
        Local {
            value_path: name
                .value
                .clone()
                .and_then(|value| value_path(&parsed.source, value)),
            self_wrapper: name
                .value_start()
                .filter(|_| parsed.language == Language::Rust)
                .and_then(|start| lang::rust::self_wrapper(&parsed.source, start)),
            name,
            owner: position_of(owner),
            block,
            binding,
            position: position - 1,
            is_empty,
        }
    };
    let mut locals: Vec<Local> = declared.into_iter().map(&mut local_of).collect();
    let mut writes: Vec<Local> = writes.into_iter().map(&mut local_of).collect();
    for names in [&mut locals, &mut writes] {
        let (regions, captured) = (&extractor.regions, &extractor.captured_names);
        limit_to_closures(names, regions, captured, parsed.language);
    }
    let member_facts = match extractor.members.take() {
        Some(recorder) => {
            let rows: Vec<SymbolRow<'_>> = found
                .iter()
                .map(|(draft, _)| SymbolRow {
                    node: draft.node.id(),
                    kind: draft.kind,
                    name: &draft.name,
                    container_path: &draft.container_path,
                    start_byte: draft.span.start_byte,
                    end_byte: draft.span.end_byte,
                    body: draft.body.map(|body| (body.start_byte(), body.end_byte())),
                    has_receiver: draft.receiver_type.is_some(),
                })
                .collect();
            recorder.finish(&parsed.source, &rows, &locals, &positions)
        }
        None => MemberFacts::default(),
    };
    let parents: Vec<Option<usize>> = found
        .iter()
        .map(|(draft, _)| position_of(draft.owner))
        .collect();
    // The generated methods and then the fields get their ordinals after the
    // other symbols. Thus they do not change the key of a method with the
    // same name that a definition with a body gives.
    // The count is for each rendered key. Two different paths can render one
    // key, for example a Bash function `a.b` and a function `b` in `a`.
    // A name that ends in `~2` can also render the key of a second definition.
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut used: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut ordinals = vec![0; found.len()];
    let pass =
        |draft: &Draft<'_>| match (draft.generated.is_some(), draft.kind == SymbolKind::Field) {
            (false, false) => 0,
            (true, _) => 1,
            (false, true) => 2,
        };
    for current in 0..3 {
        for (position, (draft, _)) in found.iter().enumerate() {
            if pass(draft) == current {
                let base = symbol_key(file, &draft.container_path, &draft.name, 1);
                let count = counts.entry(base).or_insert(0);
                *count += 1;
                while !used.insert(symbol_key(file, &draft.container_path, &draft.name, *count)) {
                    *count += 1;
                }
                ordinals[position] = *count;
            }
        }
    }
    let mut aliases_of: HashMap<String, Vec<String>> = HashMap::new();
    for (local, alias) in export_aliases {
        aliases_of.entry(local).or_default().push(alias);
    }
    let mut symbols = Vec::with_capacity(found.len());
    let mut link_facts = Vec::with_capacity(found.len());
    for (((draft, exported), parent), ordinal) in found.into_iter().zip(parents).zip(ordinals) {
        let export_aliases: Vec<String> = if parent.is_none() && draft.container_path.is_empty() {
            aliases_of.get(&draft.name).cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let (mut test_role, test_entry_in_test_code) =
            mark_table.role(draft.node.byte_range(), test_file);
        let is_callable = matches!(
            draft.kind,
            SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
        );
        if test_file
            && is_callable
            && test_role == TestRole::Support
            && test_code::is_test_by_name(parsed.language, &draft.name)
        {
            test_role = TestRole::Entry;
        }
        symbols.push(Symbol {
            key: symbol_key(file, &draft.container_path, &draft.name, ordinal).into(),
            signature: signature(&draft, &parsed.source),
            doc: doc(draft.node, &comment_before, &parsed.source),
            name: draft.name,
            kind: draft.kind,
            container: draft.container,
            receiver_type: draft.receiver_type,
            supertypes: draft.supertypes,
            range: draft.span,
            name_range: Span::of(&draft.name_node),
            body_range: draft.body.as_ref().map(Span::of),
            exported,
            scip_symbol: None,
            test_role,
        });
        link_facts.push(LinkFacts {
            supertype_arguments: draft.supertype_arguments,
            supertype_keys: Vec::new(),
            container_path: draft.container_path,
            parameter_count: draft.parameter_count,
            arity: draft.arity,
            parameter_types: draft.parameter_types,
            parent,
            return_type: draft.return_type,
            type_parameters: draft.type_parameters,
            owner_parameters: draft.owner_parameters,
            trait_implementation: draft.trait_implementation,
            blanket_implementation: draft.blanket_implementation,
            default_export: draft.default_export,
            function_value: draft.function_value,
            c_linkage: draft.c_linkage,
            specialization: draft.specialization,
            defined_type: draft.defined_type,
            prepends: draft.prepends,
            bases: draft.bases,
            named_by_binding: draft.named_by_binding,
            test_entry_in_test_code,
            condition: draft.condition,
            self_wrapper: draft.self_wrapper,
            generated: draft.generated,
            alias_of: draft.alias_of,
            export_aliases,
            singleton: draft.singleton,
            partial: draft.partial,
            open_member: draft.open_member,
        });
    }
    let inline_modules = InlineModules::new(&symbols, &link_facts, parsed.language);
    if parsed.language == Language::Rust {
        rust_types_from_file(&inline_modules, &mut link_facts, &mut locals);
    }
    let implementations = implementations
        .into_iter()
        .map(|(name, implemented, owner)| {
            let relative = [&name, &implemented]
                .iter()
                .any(|text| text.contains("self::") || text.contains("super::"));
            if !relative {
                return (name, implemented);
            }
            let modules = inline_modules.of(position_of(owner));
            let from_file =
                |text: String| lang::rust::type_from_file(&text, &modules).unwrap_or(text);
            (from_file(name), from_file(implemented))
        })
        .collect();
    let path_from_file = |path: &str, owner: Option<usize>| -> Option<String> {
        let relative = path.starts_with("self") || path.starts_with("super");
        (relative && parsed.language == Language::Rust)
            .then(|| {
                let modules = inline_modules.of(owner);
                lang::rust::path_from_file(path, &modules)
            })
            .flatten()
    };
    let mut calls = extractor.calls;
    let shared_file = SharedStr::from(file);
    calls.sort_by_key(|(_, range, _, _, _, _)| range.start);
    let mut references = Vec::with_capacity(calls.len());
    let mut reference_facts = Vec::with_capacity(calls.len());
    let aliases = (parsed.language == Language::Bash)
        .then(|| crate::index::lang::bash::Aliases::of(parsed.root_node(), &parsed.source));
    let mut receiver_paths = ReceiverPaths::new(
        &parsed.source,
        calls
            .iter()
            .filter_map(|(_, _, _, _, receiver, _)| *receiver)
            .chain(
                extractor
                    .values
                    .iter()
                    .filter_map(|(used, _, _)| used.receiver),
            ),
    );
    for (call, range, owner, via_closure, receiver, receiver_type) in calls {
        let (start_byte, end_byte) = (range.start, range.end);
        let owner = position_of(owner);
        let nullable_target = call
            .callee
            .target
            .as_ref()
            .is_some_and(|target| target.nullable);
        let text = String::from_utf8_lossy(&parsed.source[call.callee.name_node.byte_range()]);
        let name = match call.kind {
            ReferenceKind::Construct => call
                .callee
                .target
                .as_ref()
                .map_or_else(|| split_type(&text).1, |target| target.name.clone()),
            ReferenceKind::Call | ReferenceKind::FunctionReference => text.to_string(),
        };
        let alias = aliases
            .as_ref()
            .filter(|_| call.kind == ReferenceKind::Call)
            .and_then(|aliases| aliases.target(&name, start_byte));
        let path = call.callee.qualifier.as_deref();
        let path = path
            .and_then(|path| path_from_file(path, owner))
            .or_else(|| lang::php::global_namespace(&parsed.source, parsed.language, &call.callee));
        references.push(Reference {
            file: shared_file.clone(),
            name_range: Span::of(&call.callee.name_node),
            name,
            kind: call.kind,
            enclosing: owner.map(|owner: usize| symbols[owner].key.clone()),
            via_closure,
            receiver: call.callee.receiver,
            qualifier: call.callee.qualifier,
            arity: call.arguments.len(),
            resolution: Resolution {
                status: ResolutionStatus::Unresolved,
                basis: None,
                candidates: Vec::new(),
                superseded: Vec::new(),
            },
        });
        let (receiver_path, receiver_indexed) = receiver.map_or((None, false), |(start, end)| {
            receiver_paths.path(start, end)
        });
        reference_facts.push(ReferenceFacts {
            start_byte,
            end_byte,
            owner,
            arguments: call.arguments,
            receiver,
            receiver_path,
            receiver_type,
            // No call expression starts with this character.
            component: call.kind == ReferenceKind::Call
                && parsed.source.get(start_byte) == Some(&b'<')
                && matches!(
                    parsed.language,
                    Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx
                ),
            path,
            receiver_indexed,
            tried: parsed.source.get(end_byte) == Some(&b'?')
                && parsed.source.get(end_byte + 1) != Some(&b'.'),
            arrow: receiver.is_some_and(|(_, end)| {
                parsed
                    .source
                    .get(end..)
                    .is_some_and(|rest| rest.trim_ascii_start().starts_with(b"->"))
            }),
            typed: {
                let after = parsed.source.get(call.callee.name_node.end_byte()..);
                after.is_some_and(|rest| rest.trim_ascii_start().starts_with(b"<"))
            },
            nullable_target,
            variable: false,
            global: parsed.language == Language::Cpp
                && parsed
                    .source
                    .get(start_byte..)
                    .is_some_and(|text| text.starts_with(b"::")),
            alias,
        });
    }
    // Most values are local names and fields, and a repository has many of
    // them. A use that the facts of this file show to name no function gets
    // no record. The rules agree with the rules of the resolver, which gives
    // a function reference no candidate that has only the name as evidence.
    let mut bound: HashMap<(usize, &str), Vec<BoundName<'_>>> = HashMap::new();
    for local in &locals {
        if let Some(owner) = local.owner {
            let names = bound.entry((owner, local.name.name.as_str())).or_default();
            names.push(BoundName {
                first_value: local.name.scope_start().unwrap_or(0),
                block: local.block.as_ref(),
                has_type_or_value: local.name.type_name.is_some() || local.name.value.is_some(),
            });
        }
    }
    let defined: HashSet<&str> = symbols
        .iter()
        .filter(|symbol| matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method))
        .map(|symbol| symbol.name.as_str())
        .collect();
    let imported: HashSet<&str> = imports
        .iter()
        .filter_map(|binding| binding.local_name.as_deref())
        .collect();
    let sees_other_files = imports.iter().any(|binding| {
        matches!(
            binding.kind,
            ImportKind::Load | ImportKind::Wildcard | ImportKind::ReExportWildcard
        )
    });
    // In these languages a bare name is a definition of the file or an
    // import, unless the file loads a file or has a wildcard import.
    let names_are_in_file = !sees_other_files
        && matches!(
            parsed.language,
            Language::Python
                | Language::JavaScript
                | Language::Jsx
                | Language::TypeScript
                | Language::Tsx
                | Language::Rust
                | Language::Bash
        );
    // The owner and each definition that contains it, the nearest first.
    let chain_of = |owner: Option<usize>| {
        std::iter::successors(owner, |position| link_facts[*position].parent)
    };
    let mut values = extractor.values;
    values.sort_by_key(|(used, _, _)| used.node.start_byte());
    let mut value_sites = ValueSites::default();
    for (used, owner, via_closure) in values {
        let bare = used.callee.receiver.is_none() && used.callee.qualifier.is_none();
        let name = match &used.name {
            Some(name) => name.as_str(),
            None => std::str::from_utf8(&parsed.source[used.callee.name_node.byte_range()])
                .unwrap_or(""),
        };
        let start = used.node.start_byte();
        let owner_position = position_of(owner);
        // A PHP variable has `$` before the name of the function value that it holds.
        let is_defined = defined.contains(name.trim_start_matches('$'));
        let names_no_function = match &used.callee.receiver {
            // A local name hides a function of a different file. The name
            // is not in scope before its first value, and a name of a block
            // is not in scope after the block.
            None if bare && !is_defined => {
                let hidden = chain_of(owner_position)
                    .filter_map(|position| bound.get(&(position, name)))
                    .flatten()
                    .any(|local| {
                        (local.first_value < start || local.first_value == 0)
                            && local.block.is_none_or(|block| block.contains(&start))
                    });
                hidden || (names_are_in_file && !imported.contains(name))
            }
            // A parameter without a type gives no type to its member.
            Some(Receiver::Name(receiver)) if !is_defined => {
                let mut locals = chain_of(owner_position)
                    .filter_map(|position| bound.get(&(position, receiver.as_str())))
                    .flatten()
                    .peekable();
                locals.peek().is_some()
                    && locals.all(|local| !local.has_type_or_value)
                    && !defined.contains(receiver.as_str())
                    && !imported.contains(receiver.as_str())
            }
            _ => false,
        };
        if names_no_function || name.is_empty() {
            continue;
        }
        let name = value_sites.add_text(name);
        let receiver = match &used.callee.receiver {
            None => SiteReceiver::None,
            Some(Receiver::SelfValue) => SiteReceiver::SelfValue,
            Some(Receiver::Super) => SiteReceiver::Super,
            Some(Receiver::Name(text)) => SiteReceiver::Name(value_sites.add_text(text)),
            Some(Receiver::Expression) => SiteReceiver::Expression,
        };
        let qualifier = used.callee.qualifier.as_deref();
        let path = qualifier
            .and_then(|path| path_from_file(path, owner_position))
            .map(|path| value_sites.add_text(&path));
        let qualifier = qualifier.map(|text| value_sites.add_text(text));
        // Only the text of a chain of names or of an element gives a path.
        let receiver_text = used
            .receiver
            .filter(|(start, end)| receiver_paths.path(*start, *end).0.is_some())
            .and_then(|(start, end)| parsed.source.get(start..end))
            .and_then(|text| std::str::from_utf8(text).ok())
            .map(|text| value_sites.add_text(text));
        value_sites.sites.push(ValueSite {
            name,
            name_range: Span::of(&used.callee.name_node),
            start_byte: start as u32,
            end_byte: used.node.end_byte() as u32,
            owner: owner_position.map(|owner| owner as u32),
            receiver,
            qualifier,
            path,
            receiver_range: used.receiver.map(|(start, end)| (start as u32, end as u32)),
            receiver_text,
            arrow: used.receiver.is_some_and(|(_, end)| {
                let rest = parsed.source.get(end..);
                rest.is_some_and(|rest| rest.trim_ascii_start().starts_with(b"->"))
            }),
            via_closure,
            variable: used.variable,
            global: parsed.language == Language::Cpp
                && parsed.source.get(start..).is_some_and(|text| {
                    let name = text.strip_prefix(b"&").unwrap_or(text);
                    name.trim_ascii_start().starts_with(b"::")
                }),
        });
    }
    value_sites.sites.shrink_to_fit();
    value_sites.text.shrink_to_fit();
    let (python_classes, attribute_writes) = python
        .map(|python| python.finish(&symbols))
        .unwrap_or_default();
    let test_cases = test_cases(
        parsed.root_node(),
        &parsed.source,
        parsed.language,
        &symbols,
        &imports,
        &mark_table.ranges,
        test_file,
    );
    FileSymbols {
        file: file.to_string(),
        language: parsed.language,
        symbols,
        link_facts,
        imports,
        modules,
        references,
        reference_facts,
        function_references: Vec::new(),
        value_sites,
        locals,
        writes,
        regions: extractor.regions,
        closures: extractor.closures,
        loops: extractor.loops,
        path_targets: BTreeMap::new(),
        rebound: rebound_names(parsed),
        stores,
        store_blockers,
        python_classes,
        attribute_writes,
        members: member_facts,
        content_hash: parsed.component.as_ref().map_or_else(
            || *blake3::hash(&parsed.source).as_bytes(),
            |component| component.content_hash,
        ),
        syntax_error: parsed.root_node().has_error(),
        test_ranges: mark_table.ranges,
        test_lines: mark_table.lines,
        test_file,
        test_cases,
        barrel_not_resolved: false,
        component: parsed.component.clone(),
        csharp_project: None,
        file_namespace,
        global_usings: if parsed.language == Language::CSharp {
            crate::index::lang::csharp::global_usings(parsed.root_node(), &parsed.source)
        } else {
            Vec::new()
        },
        scoped_names: extractor.scoped_names,
        converted_types: extractor.converted_types,
        implementations,
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{rows, symbols};
    use crate::core::Language;

    /// A definition with a decorator, a modifier, or a node around it has the
    /// comment before it. `D` is the text of that comment.
    #[test]
    fn test_doc_of_a_definition_in_each_language() {
        use Language::*;
        let cases = [
            (Bash, "# D\nbox() {\n  :\n}\n"),
            (C, "// D\nstruct box { int a; };\n"),
            (C, "// D\ntypedef struct { int a; } box;\n"),
            (C, "// D\nstatic struct box { int a; } one;\n"),
            (Cpp, "// D\ntemplate <typename T>\nclass box {};\n"),
            (Cpp, "// D\ntemplate <typename T> void box() {}\n"),
            (CSharp, "/// D\n[A]\npublic class box {}\n"),
            (Go, "package a\n\n// D\nfunc box() {}\n"),
            (Go, "package a\n\n// D\ntype box struct {\n\tf int\n}\n"),
            (Go, "package a\n\ntype (\n\t// D\n\tbox struct{}\n)\n"),
            (Java, "// D\n@A\npublic class box {}\n"),
            (JavaScript, "// D\nexport default class box {}\n"),
            (JavaScript, "// D\nconst box = class {};\n"),
            (Jsx, "// D\nexport const box = () => <a/>;\n"),
            (Php, "<?php\n// D\n#[A]\nfinal class box {}\n"),
            (Python, "# D\n@a\n@b\nclass box:\n    pass\n"),
            (Python, "# D\n@a\ndef box():\n    pass\n"),
            (Ruby, "# D\ndef box\nend\n"),
            (
                Rust,
                "/// D\n#[derive(Debug)]\n#[repr(C)]\npub struct box;\n",
            ),
            (Rust, "/// D\npub fn box() {}\n"),
            (Tsx, "// D\nexport function box() { return <a/>; }\n"),
            (TypeScript, "// D\nexport interface box {}\n"),
            (TypeScript, "// D\nexport type box = number;\n"),
            (TypeScript, "// D\ndeclare class box {}\n"),
            (TypeScript, "// D\n@a\nexport class box {}\n"),
        ];
        for (language, source) in cases {
            let source = source.replace("box", "BoxName");
            let found = symbols(language, &source);
            let docs: Vec<Option<&str>> = found
                .iter()
                .filter(|symbol| symbol.name == "BoxName")
                .map(|symbol| symbol.doc.as_deref())
                .collect();
            let [Some(doc)] = docs[..] else {
                panic!("{language:?} {source:?}: {docs:?}");
            };
            let text = doc.trim_start_matches(['/', '#', ' ']);
            assert_eq!(text, "D", "{language:?} {source:?}");
        }

        let nested = [
            (Python, "class A:\n    # D\n    class B:\n        pass\n"),
            (Ruby, "module A\n  # D\n  class B\n  end\nend\n"),
        ];
        for (language, source) in nested {
            let found = symbols(language, source);
            assert_eq!(found[0].doc, None, "{language:?}");
            assert_eq!(found[1].doc.as_deref(), Some("# D"), "{language:?}");
        }
    }

    /// The comment before a group, before a blank line, or before an attribute
    /// with its own comment.
    #[test]
    fn test_doc_does_not_take_the_comment_of_another_definition() {
        let docs = |language, source: &str| -> Vec<Option<String>> {
            let found = symbols(language, source);
            found.into_iter().map(|symbol| symbol.doc).collect()
        };
        let group = "package a\n\n// group\ntype (\n\tA struct{}\n\tB struct{}\n)\n";
        assert_eq!(docs(Language::Go, group), [None, None]);
        let blank = "// D\n\nexport class A {}\n";
        assert_eq!(docs(Language::TypeScript, blank), [None]);
        let blank = "/// D\n\n#[derive(Debug)]\nstruct A;\nstruct B;\n";
        assert_eq!(docs(Language::Rust, blank), [None, None]);
        let two = "/// D\n#[derive(Debug)]\n// E\nstruct A;\nstruct B;\n";
        let expected = Some("/// D\n// E".to_string());
        assert_eq!(docs(Language::Rust, two), [expected, None]);
        let statements = "# D\nclass A:\n    class B:\n        pass\n";
        let expected = Some("# D".to_string());
        assert_eq!(docs(Language::Python, statements), [expected, None]);
    }

    #[test]
    fn test_name_path_reads_each_kind_of_member_access() {
        let path = |text: &str| super::name_path(text);
        let names = |names: &[&str]| Some(names.iter().map(|name| name.to_string()).collect());
        assert_eq!(path(" a.b.c "), names(&["a", "b", "c"]));
        assert_eq!(path("a?.b"), names(&["a", "b"]));
        assert_eq!(path("$this->db"), names(&["$this", "db"]));
        assert_eq!(path("@user.name"), names(&["@user", "name"]));
        assert_eq!(path("q.Path(\"/x\").Methods"), None);
        assert_eq!(path("a?->b"), None);
        assert_eq!(path("a.1b"), None);
        assert_eq!(path("a b"), None);
        assert_eq!(path(""), None);
    }

    /// The path is the full value, and a comment after it is not a part of it.
    #[test]
    fn test_value_path_is_the_full_value() {
        let path = |value: &str| {
            let source = format!("function run() {{\n  const x = {value}\n}}\n");
            let parsed = crate::parser::Parser::new()
                .parse(
                    source.as_bytes(),
                    Language::JavaScript,
                    std::path::Path::new("a.js"),
                )
                .unwrap();
            let file = super::extract_file(&parsed, "a.js");
            file.locals[0].value_path.clone()
        };
        let expected = Some(vec!["a".to_string(), "b".to_string()]);
        assert_eq!(path("a.b // note"), expected);
        assert_eq!(path("a.b /* note */"), expected);
        assert_eq!(path("(a.b)"), expected);
        assert_eq!(path("a.b"), expected);
        assert_eq!(path("a.b / 2"), None);
        assert_eq!(path("a().b"), None);
        assert_eq!(path("a.b[0]"), None);
        assert_eq!(path("a.b || c"), None);
    }

    fn rebound_in(source: &str) -> Vec<String> {
        let parsed = crate::parser::Parser::new()
            .parse(
                source.as_bytes(),
                Language::JavaScript,
                std::path::Path::new("a.js"),
            )
            .unwrap();
        super::rebound_names(&parsed).into_iter().collect()
    }

    fn rebound_in_typescript(source: &str) -> Vec<String> {
        let parsed = crate::parser::Parser::new()
            .parse(
                source.as_bytes(),
                Language::TypeScript,
                std::path::Path::new("a.ts"),
            )
            .unwrap();
        super::rebound_names(&parsed).into_iter().collect()
    }

    #[test]
    fn test_typescript_import_alias_is_a_local_binding_of_a_global_object_name() {
        for source in [
            "import window = Objects.window; window.fetch = r;",
            "import self = require('objects'); self.fetch = r;",
            "export import global = Objects.Inner.global; global.fetch = r;",
        ] {
            assert!(rebound_in_typescript(source).is_empty(), "{source}");
        }
        let unrelated = "import other = window.objects; window.fetch = r;";
        assert_eq!(rebound_in_typescript(unrelated), ["fetch"]);
    }

    fn global_assignments_in_a_large_block_are_linear_at(size: usize) -> std::time::Duration {
        let mut source = String::from("function install() {\n  const local = 1;\n");
        for line in 0..size {
            source.push_str(&format!("  window.x{line} = 1;\n"));
        }
        source.push_str("}\n");
        let started = std::time::Instant::now();
        let rebound = rebound_in(&source);
        assert_eq!(rebound.len(), size);
        let elapsed = started.elapsed();
        let shadowed = source.replace("const local = 1;", "const window = {};");
        assert!(rebound_in(&shadowed).is_empty());
        elapsed
    }

    #[test]
    fn test_global_assignments_in_a_large_block_are_linear() {
        global_assignments_in_a_large_block_are_linear_at(2_000);
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_global_assignments_in_a_large_block_are_linear() {
        let elapsed = global_assignments_in_a_large_block_are_linear_at(100_000);
        assert!(elapsed.as_secs() < 30, "{elapsed:?}");
    }

    fn global_assignments_in_deeply_nested_blocks_are_linear_at(
        size: usize,
    ) -> std::time::Duration {
        let depth = size;
        let mut source = String::from("function install() {\n");
        for level in 0..depth {
            source.push_str(&format!("{{ window.x{level} = 1;\n"));
        }
        source.push_str(&"}".repeat(depth));
        source.push_str("\n}\n");
        let started = std::time::Instant::now();
        let rebound = rebound_in(&source);
        assert_eq!(rebound.len(), depth);
        started.elapsed()
    }

    #[test]
    fn test_global_assignments_in_deeply_nested_blocks_are_linear() {
        global_assignments_in_deeply_nested_blocks_are_linear_at(2_000);
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_global_assignments_in_deeply_nested_blocks_are_linear() {
        let elapsed = global_assignments_in_deeply_nested_blocks_are_linear_at(50_000);
        assert!(elapsed.as_secs() < 30, "{elapsed:?}");
    }

    /// The time of `extract_file` on `size` nested blocks of a Java method, each with a local
    /// class after a comment, without the parse.
    fn deeply_nested_java_classes_at(size: usize) -> std::time::Duration {
        let source = format!(
            "class A {{\nvoid f() {{\n{}{}}}\n}}\n",
            (0..size)
                .map(|level| format!("{{\n// L{level}\nclass L{level} {{}}\n"))
                .collect::<String>(),
            "}\n".repeat(size)
        );
        let parsed = crate::parser::Parser::new()
            .parse(
                source.as_bytes(),
                Language::Java,
                std::path::Path::new("A.java"),
            )
            .unwrap();
        let started = crate::index::timing::Stopwatch::start();
        let symbols = super::extract_file(&parsed, "A.java");
        let elapsed = started.elapsed();
        let local = symbols
            .symbols
            .iter()
            .find(|symbol| symbol.name == "L1")
            .expect("L1");
        assert_eq!(local.doc.as_deref(), Some("// L1"));
        elapsed
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_deeply_nested_classes_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly(
            "local classes in nested blocks",
            5_000,
            deeply_nested_java_classes_at,
        );
    }

    /// The time of `extract_file` on `source`, without the parse.
    fn extract_time(language: Language, file: &'static str, source: String) -> std::time::Duration {
        extract_bytes_time(language, file, source.as_bytes())
    }

    fn extract_bytes_time(
        language: Language,
        file: &'static str,
        source: &[u8],
    ) -> std::time::Duration {
        let parsed = crate::parser::Parser::new()
            .parse(source, language, std::path::Path::new(file))
            .unwrap();
        let started = crate::index::timing::Stopwatch::start();
        super::extract_file(&parsed, file);
        started.elapsed()
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_nested_arrow_functions_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("arrow functions", 5_000, |size| {
            let source = format!("const f = {}1;\n", "() => ".repeat(size));
            extract_time(Language::TypeScript, "a.ts", source)
        });
    }

    /// A Go function that binds `size` names to function literals in one short
    /// declaration, and a `var` specification that does the same at the top level.
    fn go_function_literals_in_one_declaration(size: usize) -> String {
        let names = |prefix: &str| {
            (0..size)
                .map(|position| format!("{prefix}{position}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let literals = vec!["func() {}"; size].join(", ");
        format!(
            "package p\n\nvar {} = {literals}\n\nfunc F() {{\n\t{} := {literals}\n\t_, _ = a0, b0\n}}\n",
            names("b"),
            names("a")
        )
    }

    #[test]
    fn test_each_go_function_literal_of_a_declaration_has_the_name_at_its_position() {
        let source = go_function_literals_in_one_declaration(3)
            .replace("a1 :=", "_ :=")
            .replace(", a1,", ", _,");
        let parsed = crate::parser::Parser::new()
            .parse(
                source.as_bytes(),
                Language::Go,
                std::path::Path::new("p.go"),
            )
            .unwrap();
        let symbols = super::extract_file(&parsed, "p.go");
        let mut names: Vec<&str> = symbols
            .symbols
            .iter()
            .map(|symbol| symbol.name.as_str())
            .filter(|name| name.starts_with(['a', 'b']))
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["a0", "a2", "b0", "b1", "b2"]);
    }

    /// The span of a function literal that a declaration of one name binds starts at the name.
    /// When the declaration binds more names, the span is the literal alone: a span from the
    /// name would contain the other names and the other literals.
    #[test]
    fn test_the_span_of_a_go_function_literal_contains_no_other_name() {
        let source = "package p\n\nvar b0, b1, b2 = func() {}, func(x int) {}, func() {}\n\nvar c0, c1 = func() {},\n\tfunc(z int) {}\n\nfunc F() {\n\tf := func(y string) {}\n\ta0, a1 := func() {}, func(w int) {}\n\t_, _, _ = f, a0, a1\n}\n";
        let parsed = crate::parser::Parser::new()
            .parse(
                source.as_bytes(),
                Language::Go,
                std::path::Path::new("p.go"),
            )
            .unwrap();
        let symbols = super::extract_file(&parsed, "p.go");
        let found: Vec<(&str, &str, u32)> = symbols
            .symbols
            .iter()
            .filter(|symbol| symbol.name != "F")
            .map(|symbol| {
                (
                    symbol.name.as_str(),
                    symbol.signature.as_str(),
                    symbol.range.start_line,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("b0", "func()", 3),
                ("b1", "func(x int)", 3),
                ("b2", "func()", 3),
                ("c0", "func()", 5),
                ("c1", "func(z int)", 6),
                ("f", "f := func(y string)", 9),
                ("a0", "func()", 10),
                ("a1", "func(w int)", 10),
            ]
        );
    }

    /// The name of a function literal is the name at the position of the literal.
    /// The position must not come from a search of the values, and the name must
    /// not come from `Node::named_child`, which reads the children from the first.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_many_go_function_literals_in_one_declaration_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("go function literals", 2_000, |size| {
            extract_time(
                Language::Go,
                "p.go",
                go_function_literals_in_one_declaration(size),
            )
        });
    }

    /// A Ruby class whose `class << self` has `size` nested blocks, each with an
    /// `attr_reader`.
    fn ruby_accessors_in_nested_blocks(size: usize) -> String {
        format!(
            "class A\nclass << self\n{}{}end\nend\n",
            (0..size)
                .map(|level| format!("run do\nattr_reader :a{level}\n"))
                .collect::<String>(),
            "end\n".repeat(size)
        )
    }

    #[test]
    fn test_ruby_accessors_in_nested_blocks_are_methods_of_the_type() {
        let source = ruby_accessors_in_nested_blocks(3);
        let parsed = crate::parser::Parser::new()
            .parse(
                source.as_bytes(),
                Language::Ruby,
                std::path::Path::new("a.rb"),
            )
            .unwrap();
        let symbols = super::extract_file(&parsed, "a.rb");
        let accessors: Vec<(&str, Option<super::GeneratedFor>)> = symbols
            .symbols
            .iter()
            .zip(&symbols.link_facts)
            .filter(|(symbol, _)| symbol.name.starts_with('a'))
            .map(|(symbol, facts)| (symbol.name.as_str(), facts.generated))
            .collect();
        let owner = Some(super::GeneratedFor::Type);
        assert_eq!(accessors, [("a0", owner), ("a1", owner), ("a2", owner)]);
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_ruby_accessors_in_nested_blocks_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("ruby accessors", 5_000, |size| {
            extract_time(
                Language::Ruby,
                "a.rb",
                ruby_accessors_in_nested_blocks(size),
            )
        });
    }

    /// A Ruby class whose `class << self` has `size` nested blocks, each with a
    /// method.
    fn ruby_methods_in_nested_blocks(size: usize) -> String {
        format!(
            "class A\nclass << self\n{}{}end\nend\n",
            (0..size)
                .map(|level| format!("run do\ndef m{level}\nend\n"))
                .collect::<String>(),
            "end\n".repeat(size)
        )
    }

    #[test]
    fn test_ruby_methods_in_nested_blocks_of_the_singleton_class_are_singleton() {
        let source = ruby_methods_in_nested_blocks(3);
        let parsed = crate::parser::Parser::new()
            .parse(
                source.as_bytes(),
                Language::Ruby,
                std::path::Path::new("a.rb"),
            )
            .unwrap();
        let symbols = super::extract_file(&parsed, "a.rb");
        let methods: Vec<(&str, bool)> = symbols
            .symbols
            .iter()
            .zip(&symbols.link_facts)
            .filter(|(symbol, _)| symbol.name.starts_with('m'))
            .map(|(symbol, facts)| (symbol.name.as_str(), facts.singleton))
            .collect();
        assert_eq!(methods, [("m0", true), ("m1", true), ("m2", true)]);
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_ruby_methods_in_nested_blocks_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("ruby methods", 5_000, |size| {
            extract_time(Language::Ruby, "a.rb", ruby_methods_in_nested_blocks(size))
        });
    }

    /// Each name in the tokens of a macro that evaluates its arguments is a possible call.
    /// The check of the tokens next to each name must not read the tokens from the start.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_many_calls_in_the_tokens_of_one_rust_macro_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("macro tokens", 256_000, |size| {
            let calls: Vec<String> = (0..size).map(|position| format!("f({position})")).collect();
            let source = format!(
                "fn f(x: i32) -> i32 {{ x }}\n\npub fn t() {{\n    assert_eq!({}, 0);\n}}\n",
                calls.join(" + ")
            );
            extract_time(Language::Rust, "src/lib.rs", source)
        });
    }

    /// Each call of a chain has the chain before it as its receiver. The receiver text
    /// is not a chain of names, and that must be found without a read of all of the text.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_a_long_go_method_chain_is_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("go method chain", 40_000, |size| {
            let source = format!(
                "package main\n\nfunc more() {{\n\tq := mux.NewRouter()\n\tq.Path(\"/x\"){}\n}}\n",
                ".Methods(\"GET\")".repeat(size)
            );
            extract_time(Language::Go, "main.go", source)
        });
    }

    /// The receiver paths of the calls of `source`, each one time, in order.
    fn receiver_paths(
        language: Language,
        file: &'static str,
        source: &[u8],
    ) -> Vec<Option<String>> {
        let parsed = crate::parser::Parser::new()
            .parse(source, language, std::path::Path::new(file))
            .unwrap();
        super::extract_file(&parsed, file)
            .reference_facts
            .iter()
            .map(|facts| facts.receiver_path.as_ref().map(|path| path.join(".")))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// The calls of a chain share one list of names, so a chain of `n` calls keeps `n` names.
    #[test]
    fn test_the_receivers_of_a_chain_share_their_names() {
        let source = format!("q{}\n", ".a".repeat(50));
        let parsed = crate::parser::Parser::new()
            .parse(
                source.as_bytes(),
                Language::Ruby,
                std::path::Path::new("a.rb"),
            )
            .unwrap();
        let file = super::extract_file(&parsed, "a.rb");
        let mut paths: Vec<_> = file
            .reference_facts
            .iter()
            .filter_map(|facts| facts.receiver_path.as_ref())
            .collect();
        paths.sort_by_key(|path| path.len());
        let lengths: Vec<usize> = paths.iter().map(|path| path.len()).collect();
        assert_eq!(lengths, (1..=50).collect::<Vec<_>>());
        assert!(paths
            .iter()
            .all(|path| std::sync::Arc::ptr_eq(&path.names, &paths[0].names)));
    }

    /// A receiver of bytes that are not UTF-8 keeps no name and no position.
    #[test]
    fn test_invalid_bytes_in_a_receiver_take_no_memory() {
        let source = [b"q.a.".as_slice(), &[0xff; 1_000]].concat();
        let mut paths = super::ReceiverPaths::new(&source, [(0, source.len())].into_iter());
        assert_eq!(paths.names(0, source.len()), None);
        assert_eq!(paths.names(0, 3).unwrap().join("."), "q.a");
        assert_eq!(paths.read[&0].ends, [1, 3]);
        assert_eq!(paths.read[&0].names.len(), 2);
    }

    #[test]
    fn test_a_receiver_path_is_read_in_a_file_that_is_not_utf8() {
        let source = b"package main\n\n// \xff\nfunc more() {\n\tq.a.b.f()\n\tq.a.g().h()\n}\n";
        assert_eq!(
            receiver_paths(Language::Go, "main.go", source),
            [None, Some("q.a".to_string()), Some("q.a.b".to_string())]
        );
    }

    #[test]
    fn test_the_receivers_of_a_chain_after_fields_have_a_path_only_before_the_first_call() {
        let source = format!(
            "package main\n\nfunc more() {{\n\tq{}{}\n}}\n",
            ".a".repeat(3),
            ".f()".repeat(3)
        );
        assert_eq!(
            receiver_paths(Language::Go, "main.go", source.as_bytes()),
            [None, Some("q.a.a.a".to_string())]
        );
    }

    /// The receiver of each call is the receiver of the call before it and that call. Once
    /// one receiver is not a chain of names, no longer receiver can be one.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_a_go_method_chain_after_many_fields_is_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("go chain after fields", 10_000, |size| {
            let source = format!(
                "package main\n\nfunc more() {{\n\tq{}{}\n}}\n",
                ".a".repeat(size),
                ".f()".repeat(size)
            );
            extract_time(Language::Go, "main.go", source)
        });
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_a_php_method_chain_after_many_properties_is_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly(
            "php chain after properties",
            10_000,
            |size| {
                let source = format!("<?php\n$q{}{};\n", "->a".repeat(size), "->f()".repeat(size));
                extract_time(Language::Php, "a.php", source)
            },
        );
    }

    /// A file that is not valid UTF-8 must not make the check of each receiver read the
    /// receiver again.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_a_go_method_chain_in_a_file_that_is_not_utf8_is_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("go chain not utf8", 80_000, |size| {
            let mut source = b"package main\n\n// \xff\nfunc more() {\n\tq".to_vec();
            source.extend(".f()".repeat(size).bytes());
            source.extend(b"\n}\n");
            extract_bytes_time(Language::Go, "main.go", &source)
        });
    }

    /// The receiver path and the index mark of each call of `source`, each one time, in order.
    fn indexed_receivers(
        language: Language,
        file: &'static str,
        source: &str,
    ) -> Vec<(Option<String>, bool)> {
        let parsed = crate::parser::Parser::new()
            .parse(source.as_bytes(), language, std::path::Path::new(file))
            .unwrap();
        super::extract_file(&parsed, file)
            .reference_facts
            .iter()
            .map(|facts| {
                (
                    facts.receiver_path.as_ref().map(|path| path.join(".")),
                    facts.receiver_indexed,
                )
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    #[test]
    fn test_the_receivers_of_a_chain_of_indexed_calls_have_a_path_only_at_the_first_index() {
        assert_eq!(
            indexed_receivers(Language::JavaScript, "a.js", "q.a[0].f()[0].f()[0].f();\n"),
            [(None, false), (Some("q.a".to_string()), true)]
        );
        assert_eq!(
            indexed_receivers(
                Language::JavaScript,
                "a.js",
                "q.a [0].f();\nq.\n  a.g();\nq\n  .b\n  .h();\n"
            ),
            [(None, false), (Some("q.a".to_string()), true)]
        );
    }

    /// Each receiver ends with an index. The text before the last `[` of each receiver
    /// starts with the long name, and that must be found without a read of all of it.
    fn indexed_chain_time(
        language: Language,
        file: &'static str,
        size: usize,
    ) -> std::time::Duration {
        let chain = format!("q{}{}", "a".repeat(size), "[0].f()".repeat(size));
        let source = match language {
            Language::Go => format!("package main\n\nfunc more() {{\n\t{chain}\n}}\n"),
            Language::Python => format!("{chain}\n"),
            _ => format!("{chain};\n"),
        };
        extract_time(language, file, source)
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_a_javascript_chain_of_indexed_calls_is_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("javascript indexed chain", 10_000, |size| {
            indexed_chain_time(Language::JavaScript, "a.js", size)
        });
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_a_go_chain_of_indexed_calls_is_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("go indexed chain", 10_000, |size| {
            indexed_chain_time(Language::Go, "main.go", size)
        });
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_a_python_chain_of_indexed_calls_is_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("python indexed chain", 10_000, |size| {
            indexed_chain_time(Language::Python, "a.py", size)
        });
    }

    /// Each receiver has a line break after the long name. A receiver with a space in it is
    /// not a chain of names, and that must be found without a read of each receiver to the
    /// line break.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_a_ruby_chain_on_many_lines_is_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("ruby chain on lines", 20_000, |size| {
            let source = format!("q{}{}\n", "a".repeat(size), "\n  .b".repeat(size));
            extract_time(Language::Ruby, "a.rb", source)
        });
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_deeply_nested_go_closures_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("go closures", 40_000, |size| {
            let source = format!(
                "package p\nfunc f() {{\n{}{}\n}}\n",
                "func() {".repeat(size),
                "}()".repeat(size)
            );
            extract_time(Language::Go, "a.go", source)
        });
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_deeply_nested_python_lambdas_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("python lambdas", 160_000, |size| {
            let source = format!("def f():\n    return {}1\n", "lambda: ".repeat(size));
            (0..4)
                .map(|_| extract_time(Language::Python, "a.py", source.clone()))
                .sum()
        });
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_deeply_nested_php_arrow_functions_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("php arrow functions", 5_000, |size| {
            let source = format!("<?php\n$f = {}1;\n", "fn() => ".repeat(size));
            extract_time(Language::Php, "a.php", source)
        });
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_deep_c_pointer_declarators_are_extracted_in_linear_time() {
        crate::index::timing::assert_scales_linearly("c pointer declarators", 5_000, |size| {
            let source = format!(
                "int {}x;\nint {}f(void) {{ return 0; }}\n",
                "*".repeat(size),
                "*".repeat(size)
            );
            extract_time(Language::C, "a.c", source)
        });
    }

    #[test]
    fn test_var_loop_binding_belongs_to_the_function() {
        for source in [
            "function f(xs) { for (var window of xs) { } window.fetch = r; }",
            "function f(xs) { for (var window in xs) { } window.fetch = r; }",
            "function f() { for (var window = {}; ; ) { break; } window.fetch = r; }",
            "function f() { if (true) { var window = {}; } window.fetch = r; }",
        ] {
            assert!(rebound_in(source).is_empty(), "{source}");
        }
        let block = "function f(xs) { for (let window of xs) { } window.fetch = r; }";
        assert_eq!(rebound_in(block), ["fetch"]);
        let nested = "function f() { function g() { var window = {}; } window.fetch = r; }";
        assert_eq!(rebound_in(nested), ["fetch"]);
    }

    #[test]
    fn test_top_level_declarations_static_blocks_and_default_parameters() {
        for source in [
            "const window = {}; window.fetch = r;",
            "let self; self.fetch = r;",
            "function f() { var window; window.fetch = r; }",
            "function* f() { var window; window.fetch = r; }",
            "const f = () => { var window; window.fetch = r; };",
            "class C { m() { var window; window.fetch = r; } }",
            "class C { static { var window = {}; window.fetch = r; } }",
        ] {
            assert!(rebound_in(source).is_empty(), "{source}");
        }
        for source in [
            "class C { static { var window = {}; } } window.fetch = r;",
            "function f(x = (window.fetch = r)) { var window; }",
            "const f = (x = (window.fetch = r)) => { var window; };",
            "class C { m(x = (window.fetch = r)) { var window; } }",
        ] {
            assert_eq!(rebound_in(source), ["fetch"], "{source}");
        }
    }

    #[test]
    fn test_import_bindings_are_local_bindings_of_a_global_object_name() {
        for source in [
            "import window from './objects.js'; window.fetch = r;",
            "import { window } from './objects.js'; window.fetch = r;",
            "import { objects as window } from './objects.js'; window.fetch = r;",
            "import * as window from './objects.js'; window.fetch = r;",
            "import self, { other } from './objects.js'; self.fetch = r;",
            "import other, * as globalThis from './objects.js'; globalThis.fetch = r;",
        ] {
            assert!(rebound_in(source).is_empty(), "{source}");
        }
        let unrelated = "import { window as other } from './objects.js'; window.fetch = r;";
        assert_eq!(rebound_in(unrelated), ["fetch"]);
    }

    #[test]
    fn test_loop_and_catch_bindings_are_local_bindings_of_a_global_object_name() {
        for source in [
            "function f(objects) { for (const window of objects) { window.fetch = r; } }",
            "function f(objects) { for (let window in objects) { window.fetch = r; } }",
            "function f() { for (let window = {}; ; ) { window.fetch = r; } }",
            "function f() { try { g(); } catch (window) { window.fetch = r; } }",
        ] {
            assert!(rebound_in(source).is_empty(), "{source}");
        }
        let assigned = "function f(objects) { for (window of objects) { } window.fetch = r; }";
        assert_eq!(rebound_in(assigned), ["fetch"]);
    }

    /// The start line of a symbol is the line of its declaration. The lines
    /// of annotations, attributes, decorators, and comments before the
    /// declaration are not in the range.
    #[test]
    fn test_range_starts_at_the_declaration_in_each_language() {
        let cases: &[(Language, &str, &[&str])] = &[
            (
                Language::Python,
                "@cache\n@other(1)\ndef run():\n    pass\n\nclass Shop:\n    @staticmethod\n    def open():\n        pass\n",
                &[
                    "Function run - 3-4 exported",
                    "Class Shop - 6-9 exported",
                    "Method open Shop 8-9 exported",
                ],
            ),
            (
                Language::Rust,
                "/// Doc.\n#[test]\n#[ignore]\nfn run() {}\n\n#[derive(Debug)]\npub struct Shop;\n",
                &["Function run - 4-4 not_exported", "Struct Shop - 7-7 exported"],
            ),
            (
                Language::Java,
                "@Entity\npublic class Shop {\n    @Override\n    @Deprecated\n    public void run() {\n    }\n}\n",
                &["Class Shop - 2-7 exported", "Method run Shop 5-6 exported"],
            ),
            (
                Language::CSharp,
                "[Serializable]\npublic class Shop\n{\n    [Obsolete]\n    [Other(1)]\n    public void Run()\n    {\n    }\n}\n",
                &["Class Shop - 2-9 exported", "Method Run Shop 6-8 exported"],
            ),
            (
                Language::TypeScript,
                "@entity\n@other()\nexport class Shop {\n  @log\n  @bound\n  run(): void {}\n}\n",
                &["Class Shop - 3-7 exported", "Method run Shop 6-6 exported"],
            ),
            (
                Language::Php,
                "<?php\n#[Route('/a')]\nfunction run() {\n}\n\n#[Entity]\nclass Shop {\n    #[Get]\n    #[Other]\n    public function open() {\n    }\n}\n",
                &[
                    "Function run - 3-4 exported",
                    "Class Shop - 7-12 exported",
                    "Method open Shop 10-11 exported",
                ],
            ),
            (
                Language::Cpp,
                "[[nodiscard]]\nint run() {\n    return 1;\n}\n\ntemplate <typename T>\nT largest(T a, T b) {\n    return a;\n}\n",
                &["Function run - 2-4 exported", "Function largest - 7-9 exported"],
            ),
            (
                Language::Go,
                "package shop\n\n// Run runs.\n//go:noinline\nfunc Run() {\n}\n",
                &["Function Run - 5-6 exported"],
            ),
            (
                Language::Ruby,
                "# Runs.\nprivate def run\nend\n",
                &["Function run - 2-3 exported"],
            ),
        ];
        let wrong: Vec<String> = cases
            .iter()
            .map(|(language, source, expected)| (language, rows(*language, source), expected))
            .filter(|(_, found, expected)| found != *expected)
            .map(|(language, found, _)| format!("{language:?}: {found:?}"))
            .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::path::Path;

    use super::*;
    use crate::parser::Parser;

    pub(crate) fn symbols_in(language: Language, file: &str, source: &str) -> Vec<Symbol> {
        let parsed = Parser::new()
            .parse(source.as_bytes(), language, Path::new(file))
            .unwrap();
        let mut symbols = extract_symbols(&parsed, file);
        symbols.retain(|symbol| symbol.kind != SymbolKind::Field);
        symbols
    }

    /// The rows of the fields. The other helpers give the symbols that are not fields.
    pub(crate) fn fields(language: Language, source: &str) -> Vec<String> {
        let parsed = Parser::new()
            .parse(source.as_bytes(), language, Path::new("file"))
            .unwrap();
        let mut symbols = extract_symbols(&parsed, "file");
        symbols.retain(|symbol| symbol.kind == SymbolKind::Field);
        format_rows(&symbols)
    }

    pub(crate) fn symbols(language: Language, source: &str) -> Vec<Symbol> {
        symbols_in(language, "file", source)
    }

    pub(crate) fn rows_in(language: Language, file: &str, source: &str) -> Vec<String> {
        format_rows(&symbols_in(language, file, source))
    }

    pub(crate) fn rows(language: Language, source: &str) -> Vec<String> {
        rows_in(language, "file", source)
    }

    /// The rows of each file after `link_files`.
    pub(crate) fn linked_files(files: &[(Language, &str, &str)]) -> BTreeMap<String, Vec<String>> {
        let mut files: Vec<FileSymbols> = files
            .iter()
            .map(|(language, file, source)| {
                let parsed = Parser::new()
                    .parse(source.as_bytes(), *language, Path::new(file))
                    .unwrap();
                extract_file(&parsed, file)
            })
            .collect();
        link_files(&mut files);
        files
            .into_iter()
            .map(|mut file| {
                file.symbols
                    .retain(|symbol| symbol.kind != SymbolKind::Field);
                (file.file, format_rows(&file.symbols))
            })
            .collect()
    }

    /// One line for each symbol: `kind name container start-end exported`.
    pub(crate) fn format_rows(symbols: &[Symbol]) -> Vec<String> {
        symbols
            .iter()
            .map(|symbol| {
                let exported = match &symbol.exported {
                    Exported::Exported => "exported",
                    Exported::NotExported => "not_exported",
                    Exported::Unknown(_) => "unknown",
                };
                format!(
                    "{:?} {} {} {}-{} {exported}",
                    symbol.kind,
                    symbol.name,
                    symbol.container.as_deref().unwrap_or("-"),
                    symbol.range.start_line,
                    symbol.range.end_line,
                )
            })
            .collect()
    }

    pub(crate) fn keys(language: Language, source: &str) -> Vec<String> {
        symbols(language, source)
            .into_iter()
            .map(|symbol| symbol.key.to_string())
            .collect()
    }
}
