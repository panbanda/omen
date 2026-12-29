//! Facts of the members of a class. The class metrics use them.
//!
//! The extraction records the decision points, the declared fields, the uses
//! of a field through the object itself, and the references to types. The
//! analyzer of the metrics reads these facts and parses no source.
//!
//! A language that has no class has [`ClassModel::NotApplicable`] and a reason.

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::extract::{Local, Scope, ScopeRole};
use super::model::{SharedStr, SymbolKind};
use super::name_path::NamePath;
use crate::core::Language;
use crate::parser::queries::{
    get_constant_node_types, get_decision_node_types, get_logical_expression_types,
    is_default_branch, is_guard_of_case, is_logical_operator,
};
use crate::parser::{get_function_node_types, is_function_node, Walk};

/// The syntax of the classes of one language.
#[derive(Debug, Clone, Copy)]
pub struct ClassSyntax {
    /// The kinds of the symbols that are classes for the metrics.
    pub classes: &'static [SymbolKind],
    /// The node kinds that can name a type.
    pub references: &'static [&'static str],
    /// The node kinds that declare a field.
    pub declarations: &'static [&'static str],
    /// The node kinds that read or write a field of the object itself.
    pub accesses: &'static [&'static str],
    /// The node kinds that can name a field of the object without `this`.
    pub implicit: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub enum ClassModel {
    /// The language has no class. The text is the reason.
    NotApplicable(&'static str),
    Classes(ClassSyntax),
}

/// The class model of a language.
pub fn class_model(language: Language) -> ClassModel {
    use SymbolKind::{Class, Enum, Interface, Module, Struct, Trait};
    match language {
        Language::Java => ClassModel::Classes(ClassSyntax {
            classes: &[Class, Interface, Enum],
            references: &["type_identifier"],
            declarations: &["field_declaration"],
            accesses: &["field_access"],
            implicit: &["identifier"],
        }),
        Language::CSharp => ClassModel::Classes(ClassSyntax {
            classes: &[Class, Interface, Struct],
            references: &["identifier"],
            declarations: &["field_declaration", "property_declaration", "parameter"],
            accesses: &["member_access_expression"],
            implicit: &["identifier"],
        }),
        Language::Cpp => ClassModel::Classes(ClassSyntax {
            classes: &[Class, Struct],
            references: &["type_identifier"],
            declarations: &["field_declaration"],
            accesses: &["field_expression"],
            implicit: &["identifier"],
        }),
        Language::TypeScript | Language::Tsx => ClassModel::Classes(ClassSyntax {
            classes: &[Class],
            references: &["type_identifier", "identifier"],
            declarations: &[
                "public_field_definition",
                "required_parameter",
                "optional_parameter",
            ],
            accesses: &["member_expression"],
            implicit: &[],
        }),
        Language::JavaScript | Language::Jsx => ClassModel::Classes(ClassSyntax {
            classes: &[Class],
            references: &["identifier"],
            declarations: &["field_definition"],
            accesses: &["member_expression"],
            implicit: &[],
        }),
        Language::Python => ClassModel::Classes(ClassSyntax {
            classes: &[Class],
            references: &["identifier"],
            declarations: &["assignment"],
            accesses: &["attribute"],
            implicit: &[],
        }),
        Language::Ruby => ClassModel::Classes(ClassSyntax {
            classes: &[Class, Module],
            references: &["constant", "scope_resolution"],
            declarations: &["instance_variable", "class_variable"],
            accesses: &["instance_variable", "class_variable"],
            implicit: &[],
        }),
        Language::Php => ClassModel::Classes(ClassSyntax {
            classes: &[Class, Interface, Trait, Enum],
            references: &["named_type"],
            declarations: &["property_declaration", "property_promotion_parameter"],
            accesses: &[
                "member_access_expression",
                "scoped_property_access_expression",
            ],
            implicit: &[],
        }),
        Language::Rust => ClassModel::Classes(ClassSyntax {
            classes: &[Struct, Enum, Trait],
            references: &["type_identifier", "scoped_identifier"],
            declarations: &["field_declaration"],
            accesses: &["field_expression"],
            implicit: &[],
        }),
        Language::Go => ClassModel::Classes(ClassSyntax {
            classes: &[Struct],
            references: &["type_identifier", "qualified_type"],
            declarations: &["field_declaration"],
            accesses: &["selector_expression"],
            implicit: &[],
        }),
        Language::C => ClassModel::NotApplicable("C has structs but no methods, so no class"),
        Language::Bash => ClassModel::NotApplicable("Bash has no type that has methods"),
    }
}

/// Every node kind that a class model names, for the grammar lint. The list
/// of decision kinds is one list for all languages, and a grammar does not
/// need to have each kind. Thus the lint does not examine it.
pub fn syntax_kinds(language: Language) -> Vec<(&'static str, Vec<&'static str>)> {
    match class_model(language) {
        ClassModel::NotApplicable(_) => Vec::new(),
        ClassModel::Classes(syntax) => vec![
            ("member_reference", syntax.references.to_vec()),
            ("member_declaration", syntax.declarations.to_vec()),
            ("member_access", syntax.accesses.to_vec()),
            ("member_implicit", syntax.implicit.to_vec()),
            (
                "member_type_parameter",
                type_parameter_kinds(language).to_vec(),
            ),
        ],
    }
}

pub const DECISION: u8 = 1;
pub const REFERENCE: u8 = 2;
pub const DECLARATION: u8 = 4;
pub const ACCESS: u8 = 8;
pub const IMPLICIT: u8 = 16;
pub const BOUNDARY: u8 = 32;
pub const TYPE_PARAMETER: u8 = 64;

/// The kinds of the nodes that declare a type parameter.
fn type_parameter_kinds(language: Language) -> &'static [&'static str] {
    match language {
        Language::Go => &["type_parameter_declaration", "method_declaration"],
        Language::Cpp => &[
            "type_parameter_declaration",
            "optional_type_parameter_declaration",
            "variadic_type_parameter_declaration",
        ],
        Language::Python => &["type_parameter"],
        Language::Java | Language::CSharp | Language::TypeScript | Language::Tsx => {
            &["type_parameter"]
        }
        Language::Rust => &["type_parameter"],
        _ => &[],
    }
}

/// The ranges of the names that a type-parameter node declares.
fn type_parameter_names(language: Language, node: Node<'_>) -> Vec<(usize, usize)> {
    if node.kind() == "method_declaration" {
        return receiver_type_parameters(node);
    }
    const NAMES: &[&str] = &["identifier", "type_identifier"];
    if language == Language::Python {
        // The node is the bracketed list. Each name is the first identifier of one entry.
        let mut cursor = node.walk();
        return node
            .named_children(&mut cursor)
            .filter_map(|entry| first_identifier(entry))
            .map(range_of)
            .collect();
    }
    for field in ["name", "left"] {
        if let Some(name) = node.child_by_field_name(field) {
            return vec![range_of(name)];
        }
    }
    let mut cursor = node.walk();
    let mut names = node
        .named_children(&mut cursor)
        .filter(|child| NAMES.contains(&child.kind()))
        .map(range_of);
    if language == Language::Go {
        names.collect()
    } else {
        names.next().into_iter().collect()
    }
}

fn first_identifier(node: Node<'_>) -> Option<Node<'_>> {
    let mut found = None;
    crate::parser::walk_preorder(node, |descendant| {
        if descendant != node && !descendant.is_named() {
            Walk::SkipChildren
        } else if descendant.kind() == "identifier" {
            found = Some(descendant);
            Walk::Stop
        } else {
            Walk::Children
        }
    });
    found
}

/// The scopes of the type parameters of a file, by name. For the scopes of
/// one name, sorted by start, a scope contains a range when its start is not
/// after the range and its end is not before it. The largest end of the
/// scopes that start before a position tells that, in one binary search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeParameterScopes {
    by_name: HashMap<Box<[u8]>, Vec<ScopeEntry>>,
}

type ByteRange = (usize, usize);

#[derive(Debug, Clone, PartialEq, Eq)]
struct ScopeEntry {
    start: usize,
    /// The largest end of this scope and of the scopes before it.
    farthest_end: usize,
}

impl TypeParameterScopes {
    fn new(declared: &[(ByteRange, ByteRange)], source: &[u8]) -> Self {
        let mut ranges: HashMap<&[u8], Vec<ByteRange>> = HashMap::new();
        for ((from, to), scope) in declared {
            ranges.entry(&source[*from..*to]).or_default().push(*scope);
        }
        let by_name = ranges
            .into_iter()
            .map(|(name, mut scopes)| {
                scopes.sort_unstable();
                let mut farthest_end = 0;
                let entries = scopes
                    .into_iter()
                    .map(|(start, end)| {
                        farthest_end = farthest_end.max(end);
                        ScopeEntry {
                            start,
                            farthest_end,
                        }
                    })
                    .collect();
                (name.into(), entries)
            })
            .collect();
        Self { by_name }
    }

    /// Tells if a type parameter with the name is in scope over the bytes.
    pub fn hides(&self, name: &[u8], start: usize, end: usize) -> bool {
        let Some(entries) = self.by_name.get(name) else {
            return false;
        };
        let before = entries.partition_point(|entry| entry.start <= start);
        before > 0 && entries[before - 1].farthest_end >= end
    }
}

/// The nodes that hold type parameters and are not the declaration in which they are in scope.
const PARAMETER_LISTS: &[&str] = &[
    "template_parameter_list",
    "template_template_parameter_declaration",
    "type_parameter_list",
    "type_parameters",
];

/// The node in which a type parameter is in scope. The parameters of the
/// inner list of a template template parameter are in scope in that list
/// only, not in the name or the default argument of the parameter.
fn declaration_scope<'tree>(ancestors: &[Node<'tree>]) -> Option<Node<'tree>> {
    for (index, ancestor) in ancestors.iter().enumerate().rev() {
        let inner_template_list = ancestor.kind() == "template_parameter_list"
            && index > 0
            && ancestors[index - 1].kind() == "template_template_parameter_declaration";
        if inner_template_list || !PARAMETER_LISTS.contains(&ancestor.kind()) {
            return Some(*ancestor);
        }
    }
    None
}

/// The names that a Go receiver such as `(b *Box[T, U])` binds as type parameters.
fn receiver_type_parameters(method: Node<'_>) -> Vec<(usize, usize)> {
    let mut names = Vec::new();
    let Some(receiver) = method.child_by_field_name("receiver") else {
        return names;
    };
    let mut stack = vec![receiver];
    while let Some(node) = stack.pop() {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "type_arguments" {
                let mut inner = vec![child];
                while let Some(argument) = inner.pop() {
                    let mut walk = argument.walk();
                    for part in argument.named_children(&mut walk) {
                        if part.kind() == "type_identifier" {
                            names.push(range_of(part));
                        } else {
                            inner.push(part);
                        }
                    }
                }
            } else {
                stack.push(child);
            }
        }
    }
    names
}

/// The roles of a node kind, as a set of bits.
pub fn kind_bits(language: Language, syntax: &ClassSyntax, kind: &str) -> u8 {
    let mut bits = 0;
    if get_decision_node_types(language).contains(&kind)
        || get_logical_expression_types(language).contains(&kind)
    {
        bits |= DECISION;
    }
    if get_function_node_types(language).contains(&kind)
        || get_constant_node_types(language).contains(&kind)
    {
        bits |= BOUNDARY;
    }
    if syntax.references.contains(&kind) {
        bits |= REFERENCE;
    }
    if syntax.declarations.contains(&kind) {
        bits |= DECLARATION;
    }
    if syntax.accesses.contains(&kind) {
        bits |= ACCESS;
    }
    if syntax.implicit.contains(&kind) {
        bits |= IMPLICIT;
    }
    if type_parameter_kinds(language).contains(&kind) {
        bits |= TYPE_PARAMETER;
    }
    bits
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UseKind {
    Reference,
    Declaration,
    Access,
    Implicit,
}

/// A name in the source, before the finish step gives it to a symbol.
#[derive(Debug, Clone, Copy)]
struct RawUse {
    kind: UseKind,
    /// The node ID of the nearest scope that contains the name.
    scope: usize,
    start: usize,
    end: usize,
}

/// A name that a symbol uses or declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberUse {
    /// The position in `FileSymbols::symbols` of the nearest definition that
    /// contains the name. For the name in an `impl` block that is not in a
    /// method, the position is the position of the type.
    pub owner: u32,
    pub name: SharedStr,
}

/// A block that adds members to a type but does not define a symbol, as a Rust `impl` block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypeBlock {
    /// The position in `FileSymbols::symbols` of the type.
    pub class: u32,
    pub end_line: u32,
}

/// The facts of the members of the classes of one file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberFacts {
    /// For each symbol, the count of the decision points in its range. A file
    /// of a language that has no class has an empty list.
    pub decision_points: Vec<u32>,
    /// The functions of the types that are not symbols, in source order.
    pub accessors: Vec<Accessor>,
    /// The declared fields, in source order.
    pub declarations: Vec<MemberUse>,
    /// The fields that a definition reads or writes through the object itself.
    pub accesses: Vec<MemberUse>,
    /// The names of types, as the syntax shows them.
    pub references: Vec<MemberUse>,
    pub blocks: Vec<TypeBlock>,
    /// The type parameters of the file. Such a name is not a type of the repository.
    pub type_parameters: TypeParameterScopes,
}

/// A function of a type that the complexity analysis reports and that is not a
/// symbol: a C# accessor, expression body, operator, or conversion, or a PHP
/// property hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accessor {
    /// The position of the type, or of the property that contains the function.
    pub owner: u32,
    pub decision_points: u32,
}

/// The node kinds of the functions that `Accessor` has.
fn is_accessor(language: Language, kind: &str) -> bool {
    match language {
        Language::CSharp => matches!(
            kind,
            "accessor_declaration"
                | "property_declaration"
                | "indexer_declaration"
                | "operator_declaration"
                | "conversion_operator_declaration"
        ),
        Language::Php => kind == "property_hook",
        _ => false,
    }
}

/// A block of the file that adds members to a type. The finish step needs its path.
#[derive(Debug, Clone)]
pub struct PendingBlock {
    pub node: usize,
    pub path: NamePath,
    pub end_line: u32,
}

/// A function, or a constant part of a function.
struct Boundary {
    start: usize,
    end: usize,
    /// The nearest boundary around this one.
    parent: Option<usize>,
    /// The decision points that are in no nearer boundary.
    decisions: u32,
}

impl Boundary {
    fn contains(&self, (start, end): (usize, usize)) -> bool {
        self.start <= start && end <= self.end
    }
}

/// Records the nodes that give member facts while the extraction walks the tree.
pub struct Recorder {
    language: Language,
    pub syntax: ClassSyntax,
    /// The functions that the complexity analysis reports, and the constant
    /// parts of a function, in the order of the source.
    boundaries: Vec<Boundary>,
    /// The position in `boundaries` of the nearest one around the walk.
    boundary: Option<usize>,
    /// The position in `boundaries` of each accessor, and the node of the
    /// scope that contains it.
    accessors: Vec<(usize, usize)>,
    uses: Vec<RawUse>,
    /// The range of each type-parameter name, and the range of the
    /// declaration in which the parameter is in scope.
    type_parameters: Vec<(ByteRange, ByteRange)>,
    /// For the name of each type parameter read so far, the largest end of
    /// the declarations that have it. The walk is in source order, thus a
    /// declaration that ends after a node and was read before it contains it.
    declared_ends: HashMap<Vec<u8>, usize>,
    pub blocks: Vec<PendingBlock>,
}

fn text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    node.utf8_text(source).unwrap_or("")
}

fn range_of(node: Node<'_>) -> (usize, usize) {
    (node.start_byte(), node.end_byte())
}

impl Recorder {
    /// The number of decision points that the node adds: 1 for a node of a decision kind that
    /// is not the default case of a `switch`, and 1 for each logical operator of an expression.
    /// `omen complexity` has the same rules.
    fn decisions_of(&self, node: Node<'_>, source: &[u8], parent_kind: &str) -> u32 {
        let kind = node.kind();
        let mut count = 0;
        if get_logical_expression_types(self.language).contains(&kind) {
            let mut cursor = node.walk();
            count += node
                .children(&mut cursor)
                .filter(|child| !child.is_named() && is_logical_operator(child.kind()))
                .count() as u32;
        }
        if get_decision_node_types(self.language).contains(&kind)
            && !is_guard_of_case(kind, parent_kind)
            && !is_default_branch(&node, source, self.language)
        {
            count += 1;
        }
        count
    }

    pub fn new(language: Language) -> Option<Self> {
        match class_model(language) {
            ClassModel::NotApplicable(_) => None,
            ClassModel::Classes(syntax) => Some(Self {
                language,
                syntax,
                boundaries: Vec::new(),
                boundary: None,
                accessors: Vec::new(),
                uses: Vec::new(),
                type_parameters: Vec::new(),
                declared_ends: HashMap::new(),
                blocks: Vec::new(),
            }),
        }
    }

    /// Tells if a type parameter with the name was declared before the walk
    /// reached a node that ends at `end`, in a declaration that contains it.
    pub fn is_type_parameter_in_scope(&self, name: &str, end: usize) -> bool {
        self.declared_ends
            .get(name.as_bytes())
            .is_some_and(|farthest| *farthest >= end)
    }

    /// Records the node. `bits` are the roles of the kind of the node.
    pub fn visit(
        &mut self,
        node: Node<'_>,
        bits: u8,
        source: &[u8],
        scopes: &[Scope<'_>],
        ancestors: &[Node<'_>],
    ) {
        if bits & (DECISION | BOUNDARY) != 0 {
            // The walk is in pre-order, thus a boundary that does not contain
            // this node has ended.
            while let Some(current) = self.boundary {
                if self.boundaries[current].contains(range_of(node)) {
                    break;
                }
                self.boundary = self.boundaries[current].parent;
            }
        }
        if bits & DECISION != 0 {
            if let Some(current) = self.boundary {
                let parent_kind = ancestors.last().map_or("", |parent| parent.kind());
                self.boundaries[current].decisions += self.decisions_of(node, source, parent_kind);
            }
        }
        if bits & BOUNDARY != 0
            && (is_function_node(&node, source, self.language)
                || get_constant_node_types(self.language).contains(&node.kind()))
        {
            let (start, end) = range_of(node);
            self.boundaries.push(Boundary {
                start,
                end,
                parent: self.boundary,
                decisions: 0,
            });
            let boundary = self.boundaries.len() - 1;
            self.boundary = Some(boundary);
            if is_accessor(self.language, node.kind()) {
                let scope = scopes
                    .iter()
                    .rev()
                    .find(|scope| scope.role != ScopeRole::Namespace);
                self.accessors
                    .extend(scope.map(|scope| (boundary, scope.node.id())));
            }
        }
        if bits & TYPE_PARAMETER != 0 {
            let declaration = match node.kind() {
                "method_declaration" => Some(node),
                _ => declaration_scope(ancestors),
            };
            if let Some(declaration) = declaration {
                for name in type_parameter_names(self.language, node) {
                    let (_, end) = range_of(declaration);
                    let farthest = self
                        .declared_ends
                        .entry(source[name.0..name.1].to_vec())
                        .or_insert(0);
                    *farthest = (*farthest).max(end);
                    self.type_parameters.push((name, range_of(declaration)));
                }
            }
        }
        let Some(scope) = scopes
            .iter()
            .rev()
            .find(|scope| scope.role != ScopeRole::Namespace)
        else {
            return;
        };
        let scope_id = scope.node.id();
        let mut push = |kind: UseKind, (start, end): (usize, usize)| {
            self.uses.push(RawUse {
                kind,
                scope: scope_id,
                start,
                end,
            });
        };
        if bits & REFERENCE != 0 && is_reference(self.language, node, ancestors) {
            let name = match self.language {
                Language::Rust => rust_type_name(node, source, ancestors.last().copied()),
                _ => Some(node),
            };
            if let Some(name) = name {
                push(UseKind::Reference, range_of(name));
            }
        }
        if bits & DECLARATION != 0 {
            for range in declared_names(self.language, node, source, ancestors) {
                push(UseKind::Declaration, range);
            }
        }
        if bits & ACCESS != 0 {
            if let Some(range) = self_access(self.language, node, source, scopes) {
                push(UseKind::Access, range);
            }
        }
        if bits & IMPLICIT != 0
            && scope.role == ScopeRole::Function
            && is_implicit_candidate(self.language, node, ancestors.last().copied())
        {
            push(UseKind::Implicit, range_of(node));
        }
    }
}

/// The symbols of a file, as the finish step needs them.
pub struct SymbolRow<'a> {
    pub node: usize,
    pub kind: SymbolKind,
    pub name: &'a str,
    pub container_path: &'a NamePath,
    pub start_byte: usize,
    pub end_byte: usize,
    /// The bytes of the body, when the definition has a body field.
    pub body: Option<(usize, usize)>,
    pub has_receiver: bool,
}

fn interned<'a>(pool: &mut HashMap<&'a str, SharedStr>, name: &'a str) -> SharedStr {
    pool.entry(name)
        .or_insert_with(|| SharedStr::from(name))
        .clone()
}

impl Recorder {
    /// Gives each recorded name to a symbol.
    pub fn finish(
        self,
        source: &[u8],
        symbols: &[SymbolRow<'_>],
        locals: &[Local],
        positions: &HashMap<usize, usize>,
    ) -> MemberFacts {
        let language = self.language;
        let boundaries = self.boundaries;
        let decision_points: Vec<u32> = symbols
            .iter()
            .map(|symbol| {
                let callable = matches!(
                    symbol.kind,
                    SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
                );
                if !callable {
                    return 0;
                }
                let Some(body) = symbol.body else {
                    // Without a body field, the function is the first one in
                    // the range of the definition.
                    let first =
                        boundaries.partition_point(|boundary| boundary.start < symbol.start_byte);
                    return boundaries
                        .get(first)
                        .filter(|boundary| boundary.end <= symbol.end_byte)
                        .map_or(0, |boundary| boundary.decisions);
                };
                // The nearest function around the body. A body that is itself
                // a function is a function value with its own decision points.
                let after = boundaries.partition_point(|boundary| boundary.start <= body.0);
                let mut current = after.checked_sub(1);
                while let Some(position) = current {
                    let boundary = &boundaries[position];
                    if boundary.contains(body) && (boundary.start, boundary.end) != body {
                        return boundary.decisions;
                    }
                    current = boundary.parent;
                }
                0
            })
            .collect();

        let mut block_owner: HashMap<usize, u32> = HashMap::new();
        let mut blocks = Vec::new();
        // The first class with each path.
        let mut classes: HashMap<NamePath, usize> = HashMap::new();
        if !self.blocks.is_empty() {
            for (position, symbol) in symbols.iter().enumerate() {
                if self.syntax.classes.contains(&symbol.kind) {
                    let path = symbol.container_path.child(symbol.name);
                    classes.entry(path).or_insert(position);
                }
            }
        }
        for block in &self.blocks {
            if let Some(class) = classes.get(&block.path).copied() {
                block_owner.insert(block.node, class as u32);
                blocks.push(TypeBlock {
                    class: class as u32,
                    end_line: block.end_line,
                });
            }
        }
        let owner_of = |scope: usize| -> Option<u32> {
            positions
                .get(&scope)
                .map(|position| *position as u32)
                .or_else(|| block_owner.get(&scope).copied())
        };

        let declared_in_file: HashSet<&str> = self
            .uses
            .iter()
            .filter(|raw| raw.kind == UseKind::Declaration)
            .filter_map(|raw| std::str::from_utf8(&source[raw.start..raw.end]).ok())
            .map(|name| strip_sigil(language, name))
            .collect();

        let local_names: HashSet<(usize, &str)> = locals
            .iter()
            .filter_map(|local| Some((local.owner?, local.name.name.as_str())))
            .collect();
        let type_parameters = TypeParameterScopes::new(&self.type_parameters, source);
        let mut pool: HashMap<&str, SharedStr> = HashMap::new();
        let mut seen: HashSet<(u8, u32, &str)> = HashSet::new();
        // The members of an anonymous class have the function around the class
        // as their scope. They are not members of the type of that function.
        let is_callable = |owner: u32| {
            matches!(
                symbols[owner as usize].kind,
                SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
            )
        };
        let accessors = self
            .accessors
            .iter()
            .filter_map(|(boundary, scope)| {
                let owner = owner_of(*scope).filter(|owner| !is_callable(*owner))?;
                Some(Accessor {
                    owner,
                    decision_points: boundaries[*boundary].decisions,
                })
            })
            .collect();
        let mut facts = MemberFacts {
            decision_points,
            accessors,
            blocks,
            ..MemberFacts::default()
        };
        for raw in &self.uses {
            let Some(owner) = owner_of(raw.scope) else {
                continue;
            };
            let Ok(name) = std::str::from_utf8(&source[raw.start..raw.end]) else {
                continue;
            };
            let name = strip_sigil(language, name);
            let (slot, kind) = match raw.kind {
                UseKind::Reference => {
                    let type_parameter = type_parameters.hides(name.as_bytes(), raw.start, raw.end);
                    if type_parameter || !is_valid_class_reference(name, language) {
                        continue;
                    }
                    (0u8, UseKind::Reference)
                }
                UseKind::Declaration => (1, UseKind::Declaration),
                UseKind::Access => (2, UseKind::Access),
                UseKind::Implicit => {
                    let symbol = &symbols[owner as usize];
                    let out_of_line = symbol.has_receiver;
                    let local = local_names.contains(&(owner as usize, name));
                    if local || !(out_of_line || declared_in_file.contains(name)) {
                        continue;
                    }
                    (2, UseKind::Access)
                }
            };
            if !seen.insert((slot, owner, name)) {
                continue;
            }
            let member = MemberUse {
                owner,
                name: interned(&mut pool, name),
            };
            match kind {
                UseKind::Reference => facts.references.push(member),
                UseKind::Declaration => facts.declarations.push(member),
                UseKind::Access | UseKind::Implicit => facts.accesses.push(member),
            }
        }
        facts.type_parameters = type_parameters;
        facts
    }
}

fn strip_sigil(language: Language, name: &str) -> &str {
    if language == Language::Php {
        name.trim_start_matches('$')
    } else {
        name
    }
}

/// Tells if a TypeScript parameter is a parameter property: a parameter of
/// a constructor with an accessibility modifier, `readonly`, or `override`.
/// The class then has a field with the name of the parameter.
fn is_parameter_property(node: Node<'_>, source: &[u8], ancestors: &[Node<'_>]) -> bool {
    let mut cursor = node.walk();
    let modified = node.children(&mut cursor).any(|child| {
        ["accessibility_modifier", "override_modifier", "readonly"].contains(&child.kind())
    });
    let constructor = ancestors.iter().rev().nth(1).is_some_and(|method| {
        method.kind() == "method_definition"
            && method
                .child_by_field_name("name")
                .is_some_and(|name| text(name, source) == "constructor")
    });
    modified && constructor
}

/// The ranges of the names that a node declares as fields.
fn declared_names(
    language: Language,
    node: Node<'_>,
    source: &[u8],
    ancestors: &[Node<'_>],
) -> Vec<(usize, usize)> {
    let mut names = Vec::new();
    match language {
        Language::Java => {
            let mut cursor = node.walk();
            for declarator in node.children_by_field_name("declarator", &mut cursor) {
                if let Some(name) = declarator.child_by_field_name("name") {
                    names.push(range_of(name));
                }
            }
        }
        Language::CSharp => {
            if node.kind() == "parameter" {
                // A positional parameter of a record is a property of the
                // record. The members of a class or a struct use a parameter
                // of the primary constructor as a field.
                let in_primary_constructor = ancestors.iter().rev().nth(1).is_some_and(|owner| {
                    [
                        "record_declaration",
                        "class_declaration",
                        "struct_declaration",
                    ]
                    .contains(&owner.kind())
                });
                if in_primary_constructor {
                    names.extend(node.child_by_field_name("name").map(range_of));
                }
            } else if node.kind() == "property_declaration" {
                names.extend(node.child_by_field_name("name").map(range_of));
            } else {
                let mut cursor = node.walk();
                for declaration in node
                    .named_children(&mut cursor)
                    .filter(|child| child.kind() == "variable_declaration")
                {
                    let mut inner = declaration.walk();
                    for declarator in declaration
                        .named_children(&mut inner)
                        .filter(|child| child.kind() == "variable_declarator")
                    {
                        let name = declarator
                            .child_by_field_name("name")
                            .or_else(|| declarator.named_child(0));
                        names.extend(name.map(range_of));
                    }
                }
            }
        }
        Language::Cpp => {
            let mut cursor = node.walk();
            for declarator in node.children_by_field_name("declarator", &mut cursor) {
                let mut current = declarator;
                loop {
                    match current.kind() {
                        "field_identifier" => {
                            names.push(range_of(current));
                            break;
                        }
                        "pointer_declarator"
                        | "reference_declarator"
                        | "array_declarator"
                        | "parenthesized_declarator"
                        | "init_declarator" => {
                            let inner = current
                                .child_by_field_name("declarator")
                                .or_else(|| current.named_child(0));
                            match inner {
                                Some(inner) => current = inner,
                                None => break,
                            }
                        }
                        _ => break,
                    }
                }
            }
        }
        Language::TypeScript | Language::Tsx => {
            if node.kind() == "public_field_definition" {
                names.extend(node.child_by_field_name("name").map(range_of));
            } else if is_parameter_property(node, source, ancestors) {
                names.extend(
                    node.child_by_field_name("pattern")
                        .filter(|pattern| pattern.kind() == "identifier")
                        .map(range_of),
                );
            }
        }
        Language::JavaScript | Language::Jsx => {
            names.extend(node.child_by_field_name("property").map(range_of));
        }
        Language::Python => {
            if let Some(left) = node.child_by_field_name("left") {
                if left.kind() == "attribute" {
                    let object = left.child_by_field_name("object");
                    if object.is_some_and(|object| text(object, source) == "self") {
                        names.extend(left.child_by_field_name("attribute").map(range_of));
                    }
                } else if is_in_class_body(ancestors) {
                    let mut stack = vec![left];
                    while let Some(target) = stack.pop() {
                        match target.kind() {
                            "identifier" => names.push(range_of(target)),
                            "pattern_list" | "tuple_pattern" | "list_pattern"
                            | "list_splat_pattern" => {
                                let mut cursor = target.walk();
                                stack.extend(target.named_children(&mut cursor));
                            }
                            _ => {}
                        }
                    }
                    names.sort_unstable();
                }
            }
        }
        Language::Ruby => names.push(range_of(node)),
        Language::Php => {
            if node.kind() == "property_promotion_parameter" {
                names.extend(
                    node.child_by_field_name("name")
                        .or_else(|| first_child_of_kind(node, "variable_name"))
                        .map(range_of),
                );
            } else {
                let mut cursor = node.walk();
                for element in node
                    .named_children(&mut cursor)
                    .filter(|child| child.kind() == "property_element")
                {
                    names.extend(
                        element
                            .child_by_field_name("name")
                            .or_else(|| first_child_of_kind(element, "variable_name"))
                            .map(range_of),
                    );
                }
            }
        }
        Language::Rust => names.extend(node.child_by_field_name("name").map(range_of)),
        Language::Go => {
            let mut cursor = node.walk();
            for name in node.children_by_field_name("name", &mut cursor) {
                names.push(range_of(name));
            }
        }
        Language::C | Language::Bash => {}
    }
    names
}

/// Tells if a Python assignment is a statement of the body of a class. In
/// `a = b = 0`, the second assignment is the value of the first assignment.
fn is_in_class_body(ancestors: &[Node<'_>]) -> bool {
    let mut outer = ancestors
        .iter()
        .rev()
        .map(|ancestor| ancestor.kind())
        .skip_while(|kind| *kind == "assignment");
    outer.next() == Some("expression_statement")
        && outer.next() == Some("block")
        && outer.next() == Some("class_definition")
}

/// The name of the type that a Rust reference names. A path names its last
/// type: `Kind::V0`, `kinds::Kind::V0`, and `Kind::new` name `Kind`. The type
/// itself, `Self`, is not a reference, and a path of modules names no type.
fn rust_type_name<'tree>(
    node: Node<'tree>,
    source: &[u8],
    parent: Option<Node<'tree>>,
) -> Option<Node<'tree>> {
    let type_of_path = |path: Node<'tree>| -> Option<Node<'tree>> {
        let last = match path.kind() {
            "scoped_identifier" | "scoped_type_identifier" => path.child_by_field_name("name")?,
            _ => path,
        };
        let name = ["identifier", "type_identifier"].contains(&last.kind());
        (name && text(last, source).starts_with(char::is_uppercase)).then_some(last)
    };
    let name = if node.kind() == "scoped_identifier" {
        type_of_path(node.child_by_field_name("path")?)?
    } else {
        // `Kind::V0 { x }` names the type `Kind`, and `kinds::Kind` names `Kind`.
        parent
            .filter(|parent| parent.kind() == "scoped_type_identifier")
            .filter(|parent| parent.child_by_field_name("name") == Some(node))
            .and_then(|parent| parent.child_by_field_name("path"))
            .and_then(type_of_path)
            .unwrap_or(node)
    };
    (text(name, source) != "Self").then_some(name)
}

fn first_child_of_kind<'tree>(node: Node<'tree>, kind: &str) -> Option<Node<'tree>> {
    let mut cursor = node.walk();
    let found = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == kind);
    found
}

/// The range of the field that a node reads or writes through the object itself.
fn self_access(
    language: Language,
    node: Node<'_>,
    source: &[u8],
    scopes: &[Scope<'_>],
) -> Option<(usize, usize)> {
    // The name of the class gives its static fields.
    let class = || {
        scopes
            .iter()
            .rev()
            .find(|scope| scope.role == ScopeRole::Type)
            .map(|scope| scope.name.as_str())
    };
    let through = |object: &str, name: &str, own: &dyn Fn(&str) -> bool| {
        let object = node.child_by_field_name(object)?;
        if !own(text(object, source)) {
            return None;
        }
        node.child_by_field_name(name).map(range_of)
    };
    match language {
        Language::Python => through("object", "attribute", &|object| {
            object == "self"
                || object == "cls" && is_in_class_method(scopes, source)
                || class() == Some(object)
        }),
        Language::Ruby => Some(range_of(node)),
        Language::Java => through("object", "field", &|object| {
            object == "this" || class() == Some(object)
        }),
        Language::CSharp => through("expression", "name", &|object| {
            object == "this" || class() == Some(object)
        }),
        Language::Cpp => through("argument", "field", &|object| object == "this"),
        Language::TypeScript | Language::Tsx | Language::JavaScript | Language::Jsx => {
            through("object", "property", &|object| {
                object == "this" || class() == Some(object)
            })
        }
        Language::Php if node.kind() == "scoped_property_access_expression" => {
            through("scope", "name", &|scope| {
                // The keywords and the class names of PHP have no case.
                let is = |name: &str| scope.eq_ignore_ascii_case(name);
                is("self") || is("static") || class().is_some_and(is)
            })
        }
        Language::Php => through("object", "name", &|object| object == "$this"),
        Language::Rust => through("value", "field", &|object| object == "self"),
        Language::Go => {
            let operand = node.child_by_field_name("operand")?;
            if operand.kind() != "identifier" {
                return None;
            }
            let receiver = go_receiver_name(scopes, source)?;
            if text(operand, source) != receiver {
                return None;
            }
            node.child_by_field_name("field").map(range_of)
        }
        Language::C | Language::Bash => None,
    }
}

/// Tells if the nearest Python method has `cls` as its first parameter.
fn is_in_class_method(scopes: &[Scope<'_>], source: &[u8]) -> bool {
    scopes
        .iter()
        .rposition(|scope| scope.role == ScopeRole::Type)
        .and_then(|class| scopes.get(class + 1))
        .and_then(|method| method.node.child_by_field_name("parameters"))
        .and_then(|parameters| parameters.named_child(0))
        .is_some_and(|first| text(first, source) == "cls")
}

/// The name of the receiver of the nearest Go method that contains the node.
fn go_receiver_name<'a>(scopes: &[Scope<'_>], source: &'a [u8]) -> Option<&'a str> {
    let method = scopes
        .iter()
        .rev()
        .find(|scope| scope.node.kind() == "method_declaration")?;
    let receiver = method.node.child_by_field_name("receiver")?;
    let parameter = first_child_of_kind(receiver, "parameter_declaration")?;
    let name = parameter.child_by_field_name("name")?;
    let name = text(name, source);
    (!name.is_empty()).then_some(name)
}

/// The node can name a field of the object without `this`. The finish step
/// keeps the name only when a class declares a field with that name.
fn is_implicit_candidate(language: Language, node: Node<'_>, parent: Option<Node<'_>>) -> bool {
    let Some(parent) = parent else {
        return true;
    };
    let is_field_of = |name: &str| parent.child_by_field_name(name) == Some(node);
    match language {
        Language::Java => {
            !(parent.kind() == "method_invocation" && is_field_of("name")
                || parent.kind() == "field_access" && is_field_of("field"))
        }
        Language::CSharp => {
            !(parent.kind() == "member_access_expression" && is_field_of("name")
                || parent.kind() == "invocation_expression" && is_field_of("function"))
        }
        Language::Cpp => !(parent.kind() == "call_expression" && is_field_of("function")),
        _ => false,
    }
}

/// The node names a type, as the syntax of the language shows it.
fn is_reference(language: Language, node: Node<'_>, ancestors: &[Node<'_>]) -> bool {
    let parent = ancestors.last().copied();
    match language {
        Language::Python => {
            let Some(parent) = parent else {
                return false;
            };
            ancestors
                .iter()
                .rev()
                .take(6)
                .any(|ancestor| ancestor.kind() == "type")
                || parent.kind() == "argument_list"
                    && ancestors.len() >= 2
                    && ancestors[ancestors.len() - 2].kind() == "class_definition"
        }
        Language::CSharp => {
            let Some(parent) = parent else {
                return false;
            };
            let is_field_of = |name: &str| parent.child_by_field_name(name) == Some(node);
            matches!(
                parent.kind(),
                "base_list"
                    | "type_argument_list"
                    | "array_type"
                    | "nullable_type"
                    | "pointer_type"
            ) || is_field_of("type")
                || is_field_of("returns")
        }
        Language::TypeScript | Language::Tsx | Language::JavaScript | Language::Jsx => {
            if node.kind() == "type_identifier" {
                return true;
            }
            let Some(parent) = parent else {
                return false;
            };
            matches!(parent.kind(), "class_heritage" | "extends_clause")
                || parent.kind() == "new_expression"
                    && parent.child_by_field_name("constructor") == Some(node)
        }
        _ => true,
    }
}

/// The simple name of a base type expression. A generic argument list and a
/// qualifier are not a part of the name: `pkg.Base`, `Base<T>`, `Base[int]`,
/// `ns::Base`, and `\ns\Base` give `Base`.
fn simple_type_name(expression: &str) -> String {
    let head = expression
        .split(['<', '[', '('])
        .next()
        .unwrap_or(expression)
        .trim();
    head.rsplit(['.', ':', '\\'])
        .find(|segment| !segment.is_empty())
        .unwrap_or(head)
        .trim()
        .to_string()
}

/// The names of the base types of a type definition, in source order. The
/// first name is the parent class that the output shows. DIT and NOC use all
/// the names.
pub fn bases(language: Language, node: Node<'_>, source: &[u8]) -> Vec<String> {
    let names_of = |parent: Node<'_>, kinds: &[&str]| -> Vec<String> {
        let mut cursor = parent.walk();
        let names = parent
            .named_children(&mut cursor)
            .filter(|child| kinds.contains(&child.kind()))
            .map(|child| simple_type_name(text(child, source)))
            .filter(|name| !name.is_empty())
            .collect();
        names
    };
    match language {
        Language::Java => {
            const TYPES: &[&str] = &["type_identifier", "generic_type", "scoped_type_identifier"];
            if let Some(clause) = node.child_by_field_name("superclass") {
                return names_of(clause, TYPES);
            }
            let Some(clause) = first_child_of_kind(node, "extends_interfaces") else {
                return Vec::new();
            };
            match first_child_of_kind(clause, "type_list") {
                Some(list) => names_of(list, TYPES),
                None => names_of(clause, TYPES),
            }
        }
        Language::TypeScript | Language::Tsx | Language::JavaScript | Language::Jsx => {
            let Some(heritage) = first_child_of_kind(node, "class_heritage") else {
                return Vec::new();
            };
            let clause = first_child_of_kind(heritage, "extends_clause").unwrap_or(heritage);
            names_of(
                clause,
                &[
                    "identifier",
                    "type_identifier",
                    "member_expression",
                    "nested_type_identifier",
                    "generic_type",
                ],
            )
            .into_iter()
            .take(1)
            .collect()
        }
        Language::Python => match node.child_by_field_name("superclasses") {
            Some(bases) => names_of(bases, &["identifier", "attribute", "subscript"]),
            None => Vec::new(),
        },
        Language::CSharp => {
            let Some(bases) = first_child_of_kind(node, "base_list") else {
                return Vec::new();
            };
            let mut cursor = bases.walk();
            let names = bases
                .named_children(&mut cursor)
                .filter(|base| !["argument_list", "comment"].contains(&base.kind()))
                .map(|base| simple_type_name(text(base, source)))
                .filter(|name| !name.is_empty())
                .collect();
            names
        }
        Language::Cpp => match first_child_of_kind(node, "base_class_clause") {
            Some(clause) => names_of(
                clause,
                &["type_identifier", "qualified_identifier", "template_type"],
            ),
            None => Vec::new(),
        },
        Language::Ruby => node
            .child_by_field_name("superclass")
            .and_then(|superclass| superclass.named_child(0))
            .filter(|name| ["constant", "scope_resolution"].contains(&name.kind()))
            .map(|name| vec![simple_type_name(text(name, source))])
            .unwrap_or_default(),
        Language::Php => match first_child_of_kind(node, "base_clause") {
            Some(base) => names_of(base, &["name", "qualified_name"]),
            None => Vec::new(),
        },
        Language::Rust | Language::Go | Language::C | Language::Bash => Vec::new(),
    }
}

/// A name that a type can have in the metrics of coupling.
pub fn is_valid_class_reference(name: &str, language: Language) -> bool {
    if is_primitive_type(name) || (name.len() <= 1 && language != Language::Go) {
        return false;
    }
    match language {
        Language::Ruby => {
            let first = name.chars().next().unwrap_or('a');
            first.is_ascii_uppercase()
                && !matches!(
                    name,
                    "TRUE"
                        | "FALSE"
                        | "STDIN"
                        | "STDOUT"
                        | "STDERR"
                        | "ENV"
                        | "ARGV"
                        | "DATA"
                        | "RUBY_VERSION"
                        | "RUBY_PLATFORM"
                )
                && !name.chars().all(|c| c.is_ascii_uppercase() || c == '_')
        }
        Language::Rust => name.chars().next().is_some_and(|c| c.is_ascii_uppercase()),
        // A Go type of the package can have a lower-case name. These names are predeclared types.
        Language::Go => !matches!(
            name,
            "error" | "rune" | "uintptr" | "complex64" | "complex128" | "comparable"
        ),
        _ => true,
    }
}

fn is_primitive_type(name: &str) -> bool {
    matches!(
        name,
        "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "float"
            | "float32"
            | "float64"
            | "double"
            | "bool"
            | "boolean"
            | "Boolean"
            | "string"
            | "String"
            | "str"
            | "void"
            | "None"
            | "null"
            | "nil"
            | "byte"
            | "char"
            | "short"
            | "long"
            | "any"
            | "object"
            | "Object"
            | "number"
            | "Number"
            | "true"
            | "false"
            | "self"
            | "this"
            | "super"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_first_identifier_below_deep_nesting() {
        use crate::parser::deep;
        let found = deep::on_small_stack(|| {
            let source = format!("{}\n", deep::nest("(", "x", ")"));
            let parsed = crate::parser::Parser::new()
                .parse(
                    source.as_bytes(),
                    crate::core::Language::Python,
                    std::path::Path::new("a.py"),
                )
                .unwrap();
            first_identifier(parsed.root_node()).map(|node| parsed.node_text(&node).to_string())
        });
        assert_eq!(found.as_deref(), Some("x"));
    }

    fn nested_scopes_of_one_name_are_looked_up_in_logarithmic_time_at(
        size: usize,
    ) -> std::time::Duration {
        let depth = size;
        let source = b"T";
        let declared: Vec<(ByteRange, ByteRange)> = (0..depth)
            .map(|level| ((0, 1), (level, 2 * depth - level)))
            .collect();
        let scopes = TypeParameterScopes::new(&declared, source);
        let started = std::time::Instant::now();
        for level in 0..depth - 1 {
            let position = 2 * depth - level - 1;
            assert!(scopes.hides(b"T", position, position + 1) || level == 0);
        }
        assert!(!scopes.hides(b"T", 2 * depth + 5, 2 * depth + 6));
        started.elapsed()
    }

    #[test]
    fn test_nested_scopes_of_one_name_are_looked_up_in_logarithmic_time() {
        nested_scopes_of_one_name_are_looked_up_in_logarithmic_time_at(2_000);
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_nested_scopes_of_one_name_are_looked_up_in_logarithmic_time() {
        let elapsed = nested_scopes_of_one_name_are_looked_up_in_logarithmic_time_at(400_000);
        assert!(elapsed.as_secs() < 30, "{elapsed:?}");
    }
}
