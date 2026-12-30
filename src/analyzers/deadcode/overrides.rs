//! The methods that a call can run through a subclass.
//!
//! A call of a method of a base type also runs the method of each subtype
//! that overrides it. The call site names only the base type, thus the index
//! gives only the method of the base type. This module gives the other
//! methods, and the methods that a type outside the repository can call.
//!
//! A supertype can be more than one type of the repository. Each of them
//! counts, because a method that can run is not dead.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use petgraph::graph::{DiGraph, NodeIndex};

use super::{has_word, language_group};
use crate::analyzers::cohesion::hierarchy_node;
use crate::core::Language;
use crate::index::calls::split_type;
use crate::index::extract::FileSymbols;
use crate::index::graph::strongly_connected_components;
use crate::index::model::{Exported, ImportTarget, ReferenceKind, SharedStr, Symbol, SymbolKind};
use crate::index::name_path::NamePath;
use crate::index::resolve::external::is_python_builtin_class;
use crate::parser;

/// The facts of the classes of one file that the index does not hold.
#[derive(Default)]
pub(super) struct ClassNotes {
    /// The start of the body of each class whose `extends` value is an
    /// expression, as `Mixin(Base)` is.
    computed_bases: HashSet<usize>,
    /// The classes without a name.
    anonymous: Vec<AnonymousClass>,
}

struct AnonymousClass {
    base: AnonymousBase,
    /// The start of the name of each member.
    members: Vec<usize>,
}

enum AnonymousBase {
    /// The byte range of the type in `new Type() { ... }` of Java.
    Created(usize, usize),
    /// The names of the supertypes of a class of the JavaScript family.
    /// `computed` is for an `extends` value that is not a name.
    Named { names: Vec<String>, computed: bool },
}

fn is_ecma(language: Language) -> bool {
    matches!(
        language,
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx
    )
}

/// Reads the classes that have no name and the classes with a computed base.
pub(super) fn class_notes(result: &parser::ParseResult, facts: &FileSymbols) -> ClassNotes {
    let mut notes = ClassNotes::default();
    let language = result.language;
    if language != Language::Java && !is_ecma(language) {
        return notes;
    }
    let bodies: HashSet<usize> = facts
        .symbols
        .iter()
        .filter(|symbol| symbol.kind == SymbolKind::Class)
        .filter_map(|symbol| symbol.body_range.map(|range| range.start_byte))
        .collect();
    parser::walk_preorder(result.root_node(), |node| {
        match node.kind() {
            "object_creation_expression" if language == Language::Java => {
                let mut cursor = node.walk();
                let body = node
                    .named_children(&mut cursor)
                    .find(|child| child.kind() == "class_body");
                if let (Some(body), Some(created)) = (body, node.child_by_field_name("type")) {
                    notes.anonymous.push(AnonymousClass {
                        base: AnonymousBase::Created(created.start_byte(), created.end_byte()),
                        members: member_names(body),
                    });
                }
            }
            "class_declaration" | "abstract_class_declaration" | "class"
                if is_ecma(language) && node.is_named() =>
            {
                if let Some(body) = node.child_by_field_name("body") {
                    let (names, computed) = named_supertypes(node, &result.source);
                    if bodies.contains(&body.start_byte()) {
                        if computed {
                            notes.computed_bases.insert(body.start_byte());
                        }
                    } else if computed || !names.is_empty() {
                        notes.anonymous.push(AnonymousClass {
                            base: AnonymousBase::Named { names, computed },
                            members: member_names(body),
                        });
                    }
                }
            }
            _ => {}
        }
        parser::Walk::Children
    });
    notes
}

/// The start of the name of each member in the body of a class.
fn member_names(body: tree_sitter::Node<'_>) -> Vec<usize> {
    let mut cursor = body.walk();
    let names = body
        .named_children(&mut cursor)
        .filter_map(|member| {
            member
                .child_by_field_name("name")
                .or_else(|| member.child_by_field_name("property"))
        })
        .map(|name| name.start_byte())
        .collect();
    names
}

/// The names of the supertypes of a class of the JavaScript family, and
/// whether an `extends` value is not a name.
fn named_supertypes(class: tree_sitter::Node<'_>, source: &[u8]) -> (Vec<String>, bool) {
    let mut names = Vec::new();
    let mut computed = false;
    let mut cursor = class.walk();
    let mut pending: Vec<tree_sitter::Node<'_>> = class
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "class_heritage")
        .collect();
    while let Some(node) = pending.pop() {
        match node.kind() {
            "class_heritage"
            | "extends_clause"
            | "implements_clause"
            | "generic_type"
            | "parenthesized_expression" => {
                let mut cursor = node.walk();
                pending.extend(node.named_children(&mut cursor));
            }
            "identifier" | "type_identifier" | "nested_type_identifier" | "member_expression" => {
                names.extend(node.utf8_text(source).map(str::to_string));
            }
            "type_arguments" | "comment" => {}
            _ => computed = true,
        }
    }
    (names, computed)
}

/// The languages in which a subclass can replace a method of its base.
fn has_overrides(language: Language) -> bool {
    is_ecma(language)
        || matches!(
            language,
            Language::Python
                | Language::Ruby
                | Language::Java
                | Language::CSharp
                | Language::Cpp
                | Language::Php
        )
}

/// The name under which a method overrides a method of a base type. `None`
/// means that the method does not take part in overriding.
fn member_name(
    symbol: &Symbol,
    singleton: bool,
    parameters: Option<usize>,
    language: Language,
) -> Option<String> {
    let name = symbol.name.as_str();
    let is_static = has_word(symbol, "static");
    let is_private = has_word(symbol, "private");
    let with_parameters = || match parameters {
        Some(count) => format!("{name}/{count}"),
        None => name.to_string(),
    };
    match language {
        // An overload has a different number of parameters.
        Language::Java | Language::CSharp => (!is_static && !is_private).then(with_parameters),
        // A private virtual function can be overridden.
        Language::Cpp => (!is_static).then(with_parameters),
        // Python adds the name of the class to `__name`.
        Language::Python => {
            (!name.starts_with("__") || name.ends_with("__")).then(|| name.to_string())
        }
        // `this.make()` in a static method runs the static method of the subclass.
        Language::Php => {
            let name = name.to_lowercase();
            (!is_private).then(|| {
                if is_static {
                    format!("static {name}")
                } else {
                    name
                }
            })
        }
        Language::Ruby => Some(if singleton {
            format!("static {name}")
        } else {
            name.to_string()
        }),
        _ => (!is_private && !name.starts_with('#')).then(|| {
            if is_static {
                format!("static {name}")
            } else {
                name.to_string()
            }
        }),
    }
}

/// Tells if the modifiers of a method permit that a type outside the
/// repository calls it. In Java and C#, such a method is `public` or
/// `protected`.
fn can_override_outside(symbol: &Symbol, language: Language) -> bool {
    let has = |word: &str| has_word(symbol, word);
    match language {
        Language::Java | Language::CSharp => (has("public") || has("protected")) && !has("static"),
        // Only the declaration has the keyword. See `read_virtual_functions`.
        Language::Cpp => false,
        Language::Python => !symbol.name.starts_with("__") || symbol.name.ends_with("__"),
        Language::Ruby => false,
        _ => !has("private") && !has("static") && !symbol.name.starts_with('#'),
    }
}

/// Tells if a supertype outside the repository can call the methods of its
/// subtypes. Each type has the members of `Object`, and they are not a
/// reason to keep a different method. The Python classes that have no method
/// to override by a plain name are not a reason too.
fn calls_its_subtypes(facts: &FileSymbols, text: &str) -> bool {
    let (qualifier, name) = split_type(text);
    if ["", "Object", "object"].contains(&name.as_str()) {
        return false;
    }
    if facts.language != Language::Python {
        return true;
    }
    let first = qualifier.as_deref().unwrap_or(&name);
    let imported = facts
        .imports
        .iter()
        .find(|binding| binding.local_name.as_deref() == Some(first));
    match imported {
        Some(binding) => {
            !["abc", "typing", "typing_extensions", "enum"].contains(&binding.module_path.as_str())
        }
        None => qualifier.is_some() || !is_python_builtin_class(&name),
    }
}

/// How a call of a method of one supertype can run the method that a
/// different supertype of the same type gives.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Siblings {
    /// C++ has no such call, and each Ruby method with the name is a
    /// candidate of a call.
    #[default]
    None,
    /// The method of an earlier supertype runs: the order of the bases of a
    /// Python class, and a class before an interface.
    Earlier,
    /// Each one can run: the method of a PHP trait comes before the method
    /// of the base class, but not when the method of the trait is abstract.
    Each,
}

/// A type of the hierarchy. The parts of one class are one type.
#[derive(Default)]
struct Type {
    /// The lists of the types that the supertypes can be.
    supertypes: Vec<usize>,
    /// A type outside the repository can call the methods of the type.
    outside: bool,
    is_interface: bool,
    siblings: Siblings,
    slots: Vec<usize>,
}

/// A method of a type. A C++ declaration and its definition are one method.
struct Slot {
    owner: usize,
    member: usize,
    language: Language,
    keys: Vec<SharedStr>,
}

/// The methods of one member that a call can run.
#[derive(Default)]
struct Hub {
    slots: Vec<usize>,
    hubs: Vec<usize>,
}

/// The types of the repository and the relations between their methods.
#[derive(Default)]
pub(super) struct Overrides {
    slots: Vec<Slot>,
    slot_of_key: HashMap<SharedStr, usize>,
    hubs: Vec<Hub>,
    /// For each method, the overrides that a call of the method can run.
    hubs_of_slot: Vec<Vec<usize>>,
    /// See `Overrides::of_outside_types`.
    outside: Vec<SharedStr>,
    /// See `Overrides::exported_declarations`.
    exported: Vec<SharedStr>,
}

struct Builder<'a> {
    files: &'a [FileSymbols],
    types: Vec<Type>,
    /// For each file, the type of each symbol.
    type_of_symbol: Vec<Vec<Option<usize>>>,
    type_of_key: HashMap<&'a str, usize>,
    /// The lists of types that a supertype can be.
    lists: Vec<Vec<usize>>,
    /// The list of each list of keys of the index, by its address.
    list_of_keys: HashMap<usize, usize>,
    /// The types by the group of languages and the name.
    by_name: HashMap<(u8, &'a str), Vec<usize>>,
    by_name_in_file: HashMap<(usize, &'a str), Vec<usize>>,
    /// The lists that an anonymous class uses, by the file and the name. The
    /// file is `None` for all the types with the name.
    named_lists: HashMap<(Option<usize>, u8, String), usize>,
    /// The type that contains a method, by the file and the start of the name.
    anonymous_owners: HashMap<(usize, usize), usize>,
    /// The C++ types by the file and the path.
    cpp_types: HashMap<(usize, String), usize>,
}

impl Overrides {
    /// Reads the hierarchy of the types. The size of the result, and the
    /// time, grow with the number of methods and of supertypes, and with the
    /// number of ancestors of the types that define a method name that a
    /// different type has too.
    pub(super) fn new(files: &[FileSymbols], notes: &HashMap<String, ClassNotes>) -> Self {
        let mut builder = Builder::read_types(files);
        builder.read_supertypes(notes);
        builder.read_anonymous(notes);
        builder.spread_outside();
        let mut found = Self::default();
        builder.read_methods(&mut found);
        builder.link(&mut found);
        found.read_virtual_functions(files, &builder.types);
        found
    }

    /// The keys of the methods that can override a member of a type outside
    /// the repository. That type, for example `Runnable`, `IDisposable`, or
    /// `HTMLElement`, can call the method, and omen cannot read it.
    pub(super) fn of_outside_types(&self) -> &[SharedStr] {
        &self.outside
    }

    /// The keys of the exported methods without a body. Code outside the
    /// repository can call them, as it can call an exported method with a body.
    pub(super) fn exported_declarations(&self) -> &[SharedStr] {
        &self.exported
    }

    fn new_hub(&mut self, hubs: Vec<usize>) -> usize {
        let slots = Vec::new();
        self.hubs.push(Hub { slots, hubs });
        self.hubs.len() - 1
    }

    /// Adds the methods that the call of the slot runs, one time each.
    fn follow(&self, slot: usize, seen_hubs: &mut [bool], mut found: impl FnMut(usize)) {
        let mut pending = self.hubs_of_slot[slot].clone();
        while let Some(hub) = pending.pop() {
            if std::mem::replace(&mut seen_hubs[hub], true) {
                continue;
            }
            self.hubs[hub].slots.iter().for_each(|slot| found(*slot));
            pending.extend(&self.hubs[hub].hubs);
        }
    }

    /// Removes the overrides of the C++ functions that are not virtual. A
    /// function that overrides a virtual function is virtual without a keyword.
    ///
    /// Only a virtual function can override a function of an outside type. The
    /// override needs no keyword, thus each `public` and `protected` function
    /// of a subtype of an outside type can be one. A function that hides a
    /// function of the repository that is not virtual is not one.
    fn read_virtual_functions(&mut self, files: &[FileSymbols], types: &[Type]) {
        let mut is_virtual = vec![false; self.slots.len()];
        let mut is_open = vec![false; self.slots.len()];
        let mut pending = Vec::new();
        for (symbol, link) in files
            .iter()
            .filter(|facts| facts.language == Language::Cpp)
            .flat_map(|facts| facts.symbols.iter().zip(&facts.link_facts))
        {
            let Some(slot) = self.slot_of_key.get(&symbol.key) else {
                continue;
            };
            is_open[*slot] |= link.open_member;
            let marked = ["virtual", "override", "final"]
                .iter()
                .any(|word| has_word(symbol, word));
            if marked && !std::mem::replace(&mut is_virtual[*slot], true) {
                pending.push(*slot);
            }
        }
        let mut seen_hubs = vec![false; self.hubs.len()];
        while let Some(slot) = pending.pop() {
            self.follow(slot, &mut seen_hubs, |other| {
                if !std::mem::replace(&mut is_virtual[other], true) {
                    pending.push(other);
                }
            });
        }
        let is_cpp = |slot: &Slot| slot.language == Language::Cpp;
        let mut has_base = vec![false; self.slots.len()];
        let mut seen_hubs = vec![false; self.hubs.len()];
        for slot in (0..self.slots.len()).filter(|slot| is_cpp(&self.slots[*slot])) {
            self.follow(slot, &mut seen_hubs, |other| has_base[other] = true);
        }
        let mut is_reached = is_virtual.clone();
        let mut pending: Vec<usize> = Vec::new();
        for (position, slot) in self.slots.iter().enumerate() {
            let is_first = is_open[position] && !has_base[position] && !is_virtual[position];
            if is_cpp(slot) && is_first && types[slot.owner].outside {
                is_reached[position] = true;
                pending.push(position);
            }
        }
        let mut seen_hubs = vec![false; self.hubs.len()];
        while let Some(slot) = pending.pop() {
            self.follow(slot, &mut seen_hubs, |other| {
                if !std::mem::replace(&mut is_reached[other], true) {
                    pending.push(other);
                }
            });
        }
        for (position, slot) in self.slots.iter().enumerate() {
            if !is_cpp(slot) {
                continue;
            }
            if !is_virtual[position] {
                self.hubs_of_slot[position].clear();
            }
            if is_reached[position] && types[slot.owner].outside {
                self.outside.extend(slot.keys.iter().cloned());
            }
        }
    }
}

/// The search for the overrides of the methods that a call reaches.
pub(super) struct Dispatch<'o> {
    overrides: &'o Overrides,
    seen_slots: Vec<bool>,
    seen_hubs: Vec<bool>,
}

impl<'o> Dispatch<'o> {
    pub(super) fn new(overrides: &'o Overrides) -> Self {
        Self {
            overrides,
            seen_slots: vec![false; overrides.slots.len()],
            seen_hubs: vec![false; overrides.hubs.len()],
        }
    }

    /// The methods that a call of the method `key` can run in a subtype. The
    /// result does not have the methods of an earlier result.
    pub(super) fn of(&mut self, key: &SharedStr) -> Vec<SharedStr> {
        let Some(slot) = self.overrides.slot_of_key.get(key).copied() else {
            return Vec::new();
        };
        if std::mem::replace(&mut self.seen_slots[slot], true) {
            return Vec::new();
        }
        let mut found = Vec::new();
        let slots = &self.overrides.slots;
        self.overrides.follow(slot, &mut self.seen_hubs, |other| {
            found.extend(slots[other].keys.iter().cloned());
        });
        found
    }
}

impl<'a> Builder<'a> {
    fn read_types(files: &'a [FileSymbols]) -> Self {
        let mut builder = Self {
            files,
            types: Vec::new(),
            type_of_symbol: Vec::with_capacity(files.len()),
            type_of_key: HashMap::new(),
            lists: Vec::new(),
            list_of_keys: HashMap::new(),
            by_name: HashMap::new(),
            by_name_in_file: HashMap::new(),
            named_lists: HashMap::new(),
            anonymous_owners: HashMap::new(),
            cpp_types: HashMap::new(),
        };
        let mut by_node: HashMap<String, usize> = HashMap::new();
        for (file, facts) in files.iter().enumerate() {
            let mut of_symbol = vec![None; facts.symbols.len()];
            let group = language_group(facts.language);
            for (position, symbol) in facts.symbols.iter().enumerate() {
                let is_type = symbol.kind.is_type() && symbol.kind != SymbolKind::TypeAlias;
                if !is_type || !has_overrides(facts.language) {
                    continue;
                }
                let next = builder.types.len();
                let node = hierarchy_node(facts, position);
                let found = *by_node.entry(node).or_insert(next);
                if found == next {
                    builder.types.push(Type::default());
                }
                builder.types[found].is_interface |= symbol.kind == SymbolKind::Interface;
                builder.types[found].siblings = match facts.language {
                    Language::Php => Siblings::Each,
                    Language::Cpp | Language::Ruby => Siblings::None,
                    _ => Siblings::Earlier,
                };
                of_symbol[position] = Some(found);
                if facts.language == Language::Cpp {
                    let path = facts.link_facts[position]
                        .container_path
                        .child(&symbol.name);
                    builder.cpp_types.insert((file, cpp_path(&path)), found);
                }
                builder.type_of_key.insert(symbol.key.as_str(), found);
                let name = symbol.name.as_str();
                builder
                    .by_name
                    .entry((group, name))
                    .or_default()
                    .push(found);
                builder
                    .by_name_in_file
                    .entry((file, name))
                    .or_default()
                    .push(found);
            }
            builder.type_of_symbol.push(of_symbol);
        }
        builder
    }

    fn new_list(&mut self, mut types: Vec<usize>) -> usize {
        types.sort_unstable();
        types.dedup();
        self.lists.push(types);
        self.lists.len() - 1
    }

    fn read_supertypes(&mut self, notes: &HashMap<String, ClassNotes>) {
        for (file, facts) in self.files.iter().enumerate() {
            let computed = notes.get(&facts.file).map(|n| &n.computed_bases);
            for (position, symbol) in facts.symbols.iter().enumerate() {
                let Some(owner) = self.type_of_symbol[file][position] else {
                    continue;
                };
                let link = &facts.link_facts[position];
                for (index, (text, keys)) in symbol
                    .supertypes
                    .iter()
                    .zip(&link.supertype_keys)
                    .enumerate()
                {
                    let address = keys.as_ptr() as usize;
                    let list = match self.list_of_keys.get(&address) {
                        Some(list) => *list,
                        None => {
                            let types = keys
                                .iter()
                                .filter_map(|key| self.type_of_key.get(key.as_str()).copied())
                                .collect();
                            let list = self.new_list(types);
                            self.list_of_keys.insert(address, list);
                            list
                        }
                    };
                    // A class that names itself extends a class with the same
                    // name outside the repository.
                    let types = &self.lists[list];
                    let not_found = types.is_empty() || *types == [owner];
                    // The methods of a PHP interface are public, and a public
                    // method is exported. Only a class calls a protected method.
                    let is_class = facts.language != Language::Php || index < link.bases.len();
                    if not_found && is_class && calls_its_subtypes(facts, text) {
                        self.types[owner].outside = true;
                    }
                    self.types[owner].supertypes.push(list);
                }
                let body = symbol.body_range.map(|range| range.start_byte);
                if computed.is_some_and(|bodies| body.is_some_and(|body| bodies.contains(&body))) {
                    self.types[owner].outside = true;
                }
            }
        }
    }

    /// Adds a type for each class without a name.
    fn read_anonymous(&mut self, notes: &HashMap<String, ClassNotes>) {
        for (file, facts) in self.files.iter().enumerate() {
            let classes = match notes.get(&facts.file) {
                Some(notes) if !notes.anonymous.is_empty() => &notes.anonymous,
                _ => continue,
            };
            // The types that `new Type()` can name, by the start of the name.
            let mut created: Vec<(usize, &[SharedStr])> = facts
                .references
                .iter()
                .filter(|reference| reference.kind == ReferenceKind::Construct)
                .map(|reference| {
                    let candidates = reference.resolution.candidates.as_slice();
                    (reference.name_range.start_byte, candidates)
                })
                .collect();
            created.sort_unstable_by_key(|(start, _)| *start);
            let imported: HashSet<&str> = facts
                .imports
                .iter()
                .flat_map(|binding| match &binding.target_file {
                    ImportTarget::Resolved(file) => std::slice::from_ref(file),
                    ImportTarget::Package(files) => files.as_slice(),
                    _ => &[],
                })
                .map(String::as_str)
                .collect();
            for class in classes {
                let mut found = Type::default();
                match &class.base {
                    AnonymousBase::Created(start, end) => {
                        let at = created.partition_point(|(name, _)| name < start);
                        let keys = created
                            .get(at)
                            .filter(|(name, _)| name < end)
                            .map_or(&[][..], |(_, keys)| *keys);
                        let types: Vec<usize> = keys
                            .iter()
                            .filter_map(|key| self.type_created(key))
                            .collect();
                        // A type of a package that the file does not name is
                        // not the type.
                        let is_visible = |key: &SharedStr| {
                            let other = key.split('#').next().unwrap_or_default();
                            let modules = self
                                .files
                                .binary_search_by(|facts| facts.file.as_str().cmp(other))
                                .map(|position| &self.files[position].modules);
                            imported.contains(other) || modules == Ok(&facts.modules)
                        };
                        found.outside = types.is_empty() || !keys.iter().any(is_visible);
                        found.supertypes.push(self.new_list(types));
                    }
                    AnonymousBase::Named { names, computed } => {
                        found.outside = *computed;
                        for text in names {
                            let (list, is_outside) = self.list_named(file, text);
                            found.outside |= is_outside && calls_its_subtypes(facts, text);
                            found.supertypes.push(list);
                        }
                    }
                }
                let owner = self.types.len();
                self.types.push(found);
                for member in &class.members {
                    self.anonymous_owners.insert((file, *member), owner);
                }
            }
        }
    }

    /// The type that the key of a type or of a constructor gives.
    fn type_created(&self, key: &str) -> Option<usize> {
        if let Some(found) = self.type_of_key.get(key) {
            return Some(*found);
        }
        // The path of a constructor is the path of its type and its name.
        let (path, _) = key.rsplit_once('.')?;
        self.type_of_key.get(path).copied()
    }

    /// The types that a name can be for an anonymous class, and whether the
    /// name can be a type outside the repository.
    fn list_named(&mut self, file: usize, text: &str) -> (usize, bool) {
        let facts = &self.files[file];
        let group = language_group(facts.language);
        let (qualifier, name) = split_type(text);
        let first = match &qualifier {
            Some(path) => path.split('.').next().unwrap_or(path),
            None => name.as_str(),
        };
        let is_imported_from_outside = facts.imports.iter().any(|binding| {
            binding.local_name.as_deref() == Some(first)
                && matches!(
                    binding.target_file,
                    ImportTarget::External | ImportTarget::Unresolved
                )
        });
        // A type of the file with the name of an import is in a namespace or
        // in a function, thus the name can be the import.
        let is_imported = facts
            .imports
            .iter()
            .any(|binding| binding.local_name.as_deref() == Some(first));
        let in_file = qualifier.is_none()
            && !is_imported
            && self.by_name_in_file.contains_key(&(file, name.as_str()));
        let query = (in_file.then_some(file), group, name);
        let list = match self.named_lists.get(&query) {
            Some(list) => *list,
            None => {
                let name = query.2.as_str();
                let types = if in_file {
                    self.by_name_in_file.get(&(file, name))
                } else {
                    self.by_name.get(&(group, name))
                };
                let types = types.cloned().unwrap_or_default();
                let list = self.new_list(types);
                self.named_lists.insert(query, list);
                list
            }
        };
        let is_outside = self.lists[list].is_empty() || is_imported_from_outside;
        (list, is_outside)
    }

    /// Marks each type that has an outside type above it.
    fn spread_outside(&mut self) {
        let mut subtypes: Vec<Vec<usize>> = vec![Vec::new(); self.lists.len()];
        for (position, found) in self.types.iter().enumerate() {
            for list in &found.supertypes {
                subtypes[*list].push(position);
            }
        }
        let mut lists_with: Vec<Vec<usize>> = vec![Vec::new(); self.types.len()];
        for (list, types) in self.lists.iter().enumerate() {
            for found in types {
                lists_with[*found].push(list);
            }
        }
        let mut seen = vec![false; self.lists.len()];
        let mut pending: Vec<usize> = (0..self.types.len())
            .filter(|position| self.types[*position].outside)
            .collect();
        while let Some(found) = pending.pop() {
            for list in &lists_with[found] {
                if std::mem::replace(&mut seen[*list], true) {
                    continue;
                }
                for subtype in &subtypes[*list] {
                    if !std::mem::replace(&mut self.types[*subtype].outside, true) {
                        pending.push(*subtype);
                    }
                }
            }
        }
    }

    /// The type that has the symbol as a method. A C++ definition outside
    /// the body of its class has only the path of the class. When the class is
    /// in a header, the declaration in the class has the overrides, because
    /// code outside the repository can call it.
    fn owner(&self, file: usize, position: usize) -> Option<usize> {
        let facts = &self.files[file];
        let start = facts.symbols[position].name_range.start_byte;
        if let Some(found) = self.anonymous_owners.get(&(file, start)) {
            return Some(*found);
        }
        let link = &facts.link_facts[position];
        let parent = link.parent;
        if let Some(found) = parent.and_then(|parent| self.type_of_symbol[file][parent]) {
            return Some(found);
        }
        if facts.language != Language::Cpp || link.container_path.is_empty() {
            return None;
        }
        let path = cpp_path(&link.container_path);
        self.cpp_types.get(&(file, path)).copied()
    }

    fn read_methods(&mut self, overrides: &mut Overrides) {
        let mut members: HashMap<String, usize> = HashMap::new();
        let mut slot_of_member: HashMap<(usize, usize), usize> = HashMap::new();
        for (file, facts) in self.files.iter().enumerate() {
            if !has_overrides(facts.language) {
                continue;
            }
            for (position, symbol) in facts.symbols.iter().enumerate() {
                if !symbol.is_callable() || symbol.kind == SymbolKind::Constructor {
                    continue;
                }
                let Some(owner) = self.owner(file, position) else {
                    continue;
                };
                if symbol.body_range.is_none() && symbol.exported == Exported::Exported {
                    overrides.exported.push(symbol.key.clone());
                }
                if self.types[owner].outside && can_override_outside(symbol, facts.language) {
                    overrides.outside.push(symbol.key.clone());
                }
                let link = &facts.link_facts[position];
                let Some(name) =
                    member_name(symbol, link.singleton, link.parameter_count, facts.language)
                else {
                    continue;
                };
                let next = members.len();
                let member = *members.entry(name).or_insert(next);
                let next = overrides.slots.len();
                let slot = *slot_of_member.entry((owner, member)).or_insert(next);
                if slot == next {
                    self.types[owner].slots.push(slot);
                    overrides.slots.push(Slot {
                        owner,
                        member,
                        language: facts.language,
                        keys: Vec::new(),
                    });
                }
                overrides.slots[slot].keys.push(symbol.key.clone());
                overrides.slot_of_key.insert(symbol.key.clone(), slot);
            }
        }
    }

    /// Links each method to the overrides that a call of it can run.
    ///
    /// The lists of supertypes are the nodes of a graph, and the edges go to
    /// the lists of the types above them. A cycle, as the short names of a
    /// minified bundle give, is one group. The search goes up from each
    /// method and visits a group one time for each method name.
    fn link(&self, overrides: &mut Overrides) {
        let mut graph: DiGraph<(), ()> = DiGraph::with_capacity(self.lists.len(), 0);
        for _ in &self.lists {
            graph.add_node(());
        }
        let above = |list: usize| -> Vec<usize> {
            let mut above: Vec<usize> = self.lists[list]
                .iter()
                .flat_map(|found| self.types[*found].supertypes.iter().copied())
                .collect();
            above.sort_unstable();
            above.dedup();
            above
        };
        for list in 0..self.lists.len() {
            for other in above(list) {
                graph.add_edge(NodeIndex::new(list), NodeIndex::new(other), ());
            }
        }
        let groups = strongly_connected_components(&graph);
        let mut group_of_list = vec![0; self.lists.len()];
        for (group, lists) in groups.iter().enumerate() {
            for list in lists {
                group_of_list[list.index()] = group;
            }
        }
        // A name that only one type defines has no override.
        let mut uses: HashMap<usize, usize> = HashMap::new();
        for slot in &overrides.slots {
            *uses.entry(slot.member).or_default() += 1;
        }
        let mut types_of_group: Vec<Vec<usize>> = Vec::with_capacity(groups.len());
        let mut groups_above: Vec<Vec<usize>> = Vec::with_capacity(groups.len());
        let mut definers: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for (group, lists) in groups.iter().enumerate() {
            let mut types: Vec<usize> = lists
                .iter()
                .flat_map(|list| self.lists[list.index()].iter().copied())
                .collect();
            types.sort_unstable();
            types.dedup();
            let mut next: Vec<usize> = lists
                .iter()
                .flat_map(|list| graph.neighbors(*list))
                .map(|list| group_of_list[list.index()])
                .filter(|other| *other != group)
                .collect();
            next.sort_unstable();
            next.dedup();
            for slot in types.iter().flat_map(|found| &self.types[*found].slots) {
                let member = overrides.slots[*slot].member;
                if uses[&member] > 1 {
                    definers.entry((group, member)).or_default().push(*slot);
                }
            }
            types_of_group.push(types);
            groups_above.push(next);
        }
        overrides.hubs_of_slot = vec![Vec::new(); overrides.slots.len()];
        let mut links = Links {
            types: &self.types,
            types_of_group,
            groups_above,
            definers,
            hub_of: HashMap::new(),
            given_by: HashMap::new(),
        };
        for slot in 0..overrides.slots.len() {
            let member = overrides.slots[slot].member;
            if uses[&member] < 2 {
                continue;
            }
            let mut starts: Vec<usize> = self.types[overrides.slots[slot].owner]
                .supertypes
                .iter()
                .map(|list| group_of_list[*list])
                .collect();
            starts.sort_unstable();
            starts.dedup();
            links.climb(overrides, &starts, member, Below::Slot(slot));
        }
        self.link_siblings(overrides, &mut links, &group_of_list);
    }

    /// Links the methods with one name that different supertypes of one type
    /// give, as a Python mixin and a base class do. No supertype is above the
    /// other one, thus `link` does not find these methods.
    fn link_siblings(
        &self,
        overrides: &mut Overrides,
        links: &mut Links<'_>,
        group_of_list: &[usize],
    ) {
        // The types by the groups of their supertypes. Two types with the same
        // supertypes have the same links.
        let mut families: BTreeMap<(Siblings, Vec<usize>), Vec<usize>> = BTreeMap::new();
        for (position, found) in self.types.iter().enumerate() {
            if found.siblings == Siblings::None || found.supertypes.len() < 2 {
                continue;
            }
            // A class comes before an interface. The sort keeps the order of
            // the source.
            let mut lists: Vec<&usize> = found
                .supertypes
                .iter()
                .filter(|list| !self.lists[**list].is_empty())
                .collect();
            lists.sort_by_key(|list| {
                let mut types = self.lists[**list].iter();
                types.all(|found| self.types[*found].is_interface)
            });
            let mut seen = HashSet::new();
            let mut groups: Vec<usize> = lists.iter().map(|list| group_of_list[**list]).collect();
            groups.retain(|group| seen.insert(*group));
            if groups.len() > 1 {
                let family = families.entry((found.siblings, groups)).or_default();
                family.push(position);
            }
        }
        for ((siblings, groups), types) in families {
            // A method that the type itself defines runs in place of the
            // methods of its supertypes.
            let mut own: HashMap<usize, usize> = HashMap::new();
            for slot in types.iter().flat_map(|found| &self.types[*found].slots) {
                *own.entry(overrides.slots[*slot].member).or_default() += 1;
            }
            for member in links.shared_members(overrides, &groups) {
                if own.get(&member) == Some(&types.len()) {
                    continue;
                }
                match siblings {
                    Siblings::None => {}
                    Siblings::Each => {
                        let hubs = groups
                            .iter()
                            .map(|group| links.methods_of(overrides, *group, member))
                            .collect();
                        let joined = overrides.new_hub(hubs);
                        links.climb(overrides, &groups, member, Below::Hub(joined));
                    }
                    Siblings::Earlier => {
                        let mut earlier = links.methods_of(overrides, groups[0], member);
                        for group in &groups[1..] {
                            let start = std::slice::from_ref(group);
                            links.climb(overrides, start, member, Below::Hub(earlier));
                            let own = links.methods_of(overrides, *group, member);
                            earlier = overrides.new_hub(vec![earlier, own]);
                        }
                    }
                }
            }
        }
    }
}

/// What a search up the hierarchy adds to the hubs that it visits.
#[derive(Clone, Copy)]
enum Below {
    Slot(usize),
    Hub(usize),
}

/// The groups of the lists of supertypes, and the hubs that the links use.
struct Links<'t> {
    types: &'t [Type],
    types_of_group: Vec<Vec<usize>>,
    groups_above: Vec<Vec<usize>>,
    /// The methods of a member name that the types of a group define, when a
    /// different type has the name too.
    definers: HashMap<(usize, usize), Vec<usize>>,
    /// The hub with the overrides below each group, by the member.
    hub_of: HashMap<(usize, usize), usize>,
    /// The hub with the methods that each group gives, by the member.
    given_by: HashMap<(usize, usize), usize>,
}

impl Links<'_> {
    fn definers(&self, group: usize, member: usize) -> &[usize] {
        let found = self.definers.get(&(group, member));
        found.map_or(&[][..], Vec::as_slice)
    }

    /// The one type of the group defines the member, thus the methods above
    /// it are the bases of that method only.
    fn is_complete(&self, group: usize, member: usize) -> bool {
        self.types_of_group[group].len() == 1 && !self.definers(group, member).is_empty()
    }

    /// Adds `below` to the overrides of the member in the groups `starts` and
    /// above them.
    fn climb(&mut self, overrides: &mut Overrides, starts: &[usize], member: usize, below: Below) {
        let mut pending: Vec<(usize, Below)> = starts.iter().map(|group| (*group, below)).collect();
        while let Some((group, below)) = pending.pop() {
            let next = overrides.hubs.len();
            let hub = *self.hub_of.entry((group, member)).or_insert(next);
            if hub == next {
                overrides.new_hub(Vec::new());
                for definer in self.definers(group, member) {
                    // A C# method of a class needs the keyword `override`,
                    // and a method with it is an entry point.
                    let owner = &self.types[overrides.slots[*definer].owner];
                    let is_csharp = overrides.slots[*definer].language == Language::CSharp;
                    if !is_csharp || owner.is_interface {
                        overrides.hubs_of_slot[*definer].push(hub);
                    }
                }
                if !self.is_complete(group, member) {
                    let above = self.groups_above[group].iter();
                    pending.extend(above.map(|other| (*other, Below::Hub(hub))));
                }
            }
            match below {
                Below::Slot(slot) => overrides.hubs[hub].slots.push(slot),
                Below::Hub(below) => overrides.hubs[hub].hubs.push(below),
            }
        }
    }

    /// The hub with the methods of the member that the types of the group
    /// define or inherit.
    fn methods_of(&mut self, overrides: &mut Overrides, group: usize, member: usize) -> usize {
        let mut pending = Vec::new();
        let mut hub_for = |group: usize, overrides: &mut Overrides, pending: &mut Vec<_>| {
            *self.given_by.entry((group, member)).or_insert_with(|| {
                let hub = overrides.new_hub(Vec::new());
                pending.push((group, hub));
                hub
            })
        };
        let found = hub_for(group, overrides, &mut pending);
        let mut visited = Vec::new();
        while let Some((group, hub)) = pending.pop() {
            visited.push((group, hub));
            let complete = self.types_of_group[group].len() == 1
                && self.definers.contains_key(&(group, member));
            if complete {
                continue;
            }
            for above in &self.groups_above[group] {
                let above = hub_for(*above, overrides, &mut pending);
                overrides.hubs[hub].hubs.push(above);
            }
        }
        for (group, hub) in visited {
            let methods = self.definers(group, member);
            overrides.hubs[hub].slots.extend_from_slice(methods);
        }
        found
    }

    /// The members that the types of two or more of the groups can define or
    /// inherit. The result can have a member of only one group.
    ///
    /// The search reads the groups above each start in turn. It stops when
    /// one start is left, because each shared member is then in the result.
    /// Thus a large hierarchy with a small mixin has the cost of the mixin.
    fn shared_members(&self, overrides: &Overrides, starts: &[usize]) -> Vec<usize> {
        let mut searches: Vec<(Vec<usize>, HashSet<usize>)> = starts
            .iter()
            .map(|group| (vec![*group], HashSet::from([*group])))
            .collect();
        let mut members = BTreeSet::new();
        while searches.len() > 1 {
            for (pending, seen) in &mut searches {
                let Some(group) = pending.pop() else {
                    continue;
                };
                for slot in self.types_of_group[group]
                    .iter()
                    .flat_map(|found| &self.types[*found].slots)
                {
                    let member = overrides.slots[*slot].member;
                    if self.definers.contains_key(&(group, member)) {
                        members.insert(member);
                    }
                }
                let above = self.groups_above[group].iter().copied();
                pending.extend(above.filter(|other| seen.insert(*other)));
            }
            searches.retain(|(pending, _)| !pending.is_empty());
        }
        members.into_iter().collect()
    }
}

/// The path of a C++ class, without template arguments.
fn cpp_path(containers: &NamePath) -> String {
    containers
        .names()
        .into_iter()
        .flat_map(|container| container.split("::"))
        .map(|name| name.split('<').next().unwrap_or(name).trim())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join("::")
}

#[cfg(test)]
mod tests {
    use crate::analyzers::deadcode::index_tests::dead_names;

    type Files<'a> = &'a [(&'a str, &'a str)];

    fn check(cases: &[(Files<'_>, &[&str])]) {
        for (files, expected) in cases {
            assert_eq!(dead_names(files), *expected, "{}", files[0].1);
        }
    }

    /// The base calls `step`, and only the subclass at the second level has
    /// the method `deep` that its `step` calls. `idle` is a method that no
    /// call names, thus the methods that override it are dead too.
    #[test]
    fn test_a_method_that_overrides_a_called_method_is_alive_in_each_language() {
        check(&[
            (
                &[(
                    "a.py",
                    "class _T:\n    def run(self):\n        self._step()\n    def _step(self):\n        raise NotImplementedError\n    def _idle(self):\n        pass\nclass _X(_T):\n    pass\nclass _Y(_X):\n    def _step(self):\n        self._deep()\n    def _deep(self):\n        pass\n    def _idle(self):\n        pass\n    def __step(self):\n        pass\n_Y().run()\n",
                )],
                &["__step", "_idle", "_idle"],
            ),
            (
                &[(
                    "a.js",
                    "class T { run() { this.step(); } step() {} idle() {} }\nclass X extends T {}\nclass Y extends X { step() { this.deep(); } deep() {} idle() {} static step() {} #step() {} }\nnew Y().run();\n",
                )],
                &["#step", "idle", "idle", "step"],
            ),
            (
                &[(
                    "a.ts",
                    "abstract class T { run() { this.step(); } protected abstract step(): void; idle() {} }\nclass X extends T {}\nclass Y extends X { protected step() { this.deep(); } deep() {} idle() {} }\nnew Y().run();\n",
                )],
                &["idle", "idle"],
            ),
            (
                &[(
                    "A.java",
                    "class T { void run() { step(); } void step() {} void idle() {} }\nclass X extends T {}\nclass Y extends X { void step() { deep(); } void deep() {} void idle() {} void step(int a) {} }\nclass M { public static void main(String[] a) { new Y().run(); } }\n",
                )],
                &["idle", "idle", "step"],
            ),
            (
                &[(
                    "a.php",
                    "<?php\nabstract class T { public function run() { $this->step(); } abstract protected function step(); protected function idle() {} }\nclass X extends T {}\nclass Y extends X { protected function Step() { $this->deep(); } private function deep() {} protected function idle() {} }\n(new Y())->run();\n",
                )],
                &["idle", "idle"],
            ),
            (
                &[(
                    "a.cpp",
                    "class T { public: void run() { step(); } virtual void step() {} virtual void idle() {} };\nclass X : public T {};\nclass Y : public X { public: void step() { deep(); } void deep() {} void idle() {} };\nint main() { Y y; y.run(); }\n",
                )],
                &["idle", "idle"],
            ),
            (
                &[(
                    "a.rb",
                    "class T\n  def run\n    step\n  end\n\n  private\n\n  def step; end\n  def idle; end\nend\nclass Y < T\n  private\n\n  def step\n    deep\n  end\n  def deep; end\n  def idle; end\nend\nY.new.run\n",
                )],
                &["idle", "idle"],
            ),
            (
                &[(
                    "A.cs",
                    "interface IShape { void Step(); }\nabstract class Half : IShape { internal abstract void Hop(); void Go() {} public void Step() { Hop(); } }\nclass Full : Half { internal override void Hop() { Deep(); } void Deep() {} void Idle() {} }\nclass M { static void Main() { IShape s = new Full(); s.Step(); } }\n",
                )],
                &["Go", "Idle"],
            ),
        ]);
    }

    #[test]
    fn test_a_call_through_a_variable_of_the_base_type_runs_the_override() {
        check(&[
            (
                &[(
                    "A.java",
                    "abstract class T { abstract void step(); void idle() {} }\nclass X extends T { void step() { deep(); } void deep() {} void idle() {} }\nclass M { public static void main(String[] a) { T t = new X(); t.step(); } }\n",
                )],
                &["idle", "idle"],
            ),
            (
                &[(
                    "a.ts",
                    "class T { step() {} idle() {} }\nclass X extends T { step() { this.deep(); } deep() {} idle() {} }\nconst t: T = new X();\nt.step();\n",
                )],
                &["idle", "idle"],
            ),
            (
                &[(
                    "a.py",
                    "class _T:\n    def _step(self): pass\n    def _idle(self): pass\nclass _X(_T):\n    def _step(self): self._deep()\n    def _deep(self): pass\n    def _idle(self): pass\ndef go(t: _T):\n    t._step()\ngo(_X())\n",
                )],
                &["_idle", "_idle"],
            ),
            // The function `hid` is not virtual, thus the call runs the base.
            (
                &[(
                    "a.cpp",
                    "struct B { virtual int area() { return 0; } int hid() { return 0; } };\nstruct Sq : B { int area() { return deep(); } int hid() { return 1; } int deep() { return 1; } };\nint use(B& b) { return b.area() + b.hid(); }\nint main() { Sq s; return use(s); }\n",
                )],
                &["hid"],
            ),
        ]);
    }

    /// The definitions of the base are not in its body, and only the
    /// declarations have the keyword `virtual`.
    #[test]
    fn test_a_cpp_override_of_a_method_outside_its_class_is_alive() {
        let base = "class B { public: void run(); virtual void step(); void hid(); };\n";
        let methods = "void B::run() { step(); hid(); }\nvoid B::step() {}\nvoid B::hid() {}\n";
        let derived = "class S : public B { public: void step() { deep(); } void deep() {} void hid() {} };\nint main() { S s; s.run(); }\n";
        let source = format!("#include \"b.hpp\"\n{methods}");
        let main = format!("#include \"b.hpp\"\n{derived}");
        check(&[(
            &[("b.hpp", base), ("b.cpp", &source), ("m.cpp", &main)],
            &["hid"],
        )]);
    }

    /// `super.step()` runs the method of the base and not an override.
    #[test]
    fn test_a_call_of_the_base_method_itself_does_not_run_an_override() {
        check(&[
            (
                &[(
                    "a.js",
                    "class T { step() {} }\nclass X extends T { go() { super.step(); } }\nclass Y extends T { step() {} }\nnew X().go();\nnew Y();\n",
                )],
                &["step"],
            ),
        ]);
    }

    /// The class with the repository name is not the library class.
    #[test]
    fn test_a_repository_type_with_the_name_of_an_outside_type_is_not_the_base() {
        let component = "import React, { Component } from 'react';\n";
        let page = format!("{component}class Page extends Component {{ componentDidMount() {{ this.load(); }} load() {{}} render() {{}} #no() {{}} }}\nregister(Page);\n");
        let controller = "using System.Web.Mvc;\nnamespace App.Web { class HomeController : Controller { public void Index() { Load(); } void Load() {} void Idle() {} } }\n";
        check(&[
            (
                &[(
                    "a.jsx",
                    "class Component extends React.Component { componentDidMount() { this.load(); } load() {} render() {} #no() {} }\nregister(Component);\n",
                )],
                &["#no"],
            ),
            (
                &[
                    ("a.jsx", page.as_str()),
                    ("b.jsx", "export class Component {}\n"),
                ],
                &["#no"],
            ),
            (
                &[
                    (
                        "app/W.java",
                        "package app;\nimport android.os.Handler;\nclass W extends Handler { public void handleMessage(int m) { read(); } void read() {} void idle() {} }\n",
                    ),
                    ("ui/Handler.java", "package ui;\nclass Handler {}\n"),
                ],
                &["idle"],
            ),
            (
                &[(
                    "Thread.java",
                    "package app;\nclass Thread extends java.lang.Thread { public void run() {} void idle() {} }\n",
                )],
                &["idle"],
            ),
            (
                &[
                    ("Home.cs", controller),
                    ("Tests.cs", "namespace App.Tests { class Controller {} }\n"),
                ],
                &["Idle"],
            ),
            // The namespace that contains the class has the type.
            (
                &[
                    ("Home.cs", controller),
                    ("App.cs", "namespace App { class Controller {} }\n"),
                ],
                &["Idle", "Index", "Load"],
            ),
        ]);
    }

    /// A type with an outside base does not keep the methods of a different
    /// type with the same name.
    #[test]
    fn test_a_type_with_the_name_of_a_subtype_of_an_outside_type_keeps_nothing() {
        check(&[
            (
                &[
                    ("a.js", "class Foo extends Base { a() {} }\nnew Foo();\n"),
                    ("b.js", "class Foo { b() {} }\nnew Foo();\n"),
                ],
                &["b"],
            ),
            (
                &[
                    (
                        "a/Foo.java",
                        "package a;\nclass Foo extends Base { public void one() {} }\n",
                    ),
                    ("b/Foo.java", "package b;\nclass Foo { public void two() {} }\n"),
                ],
                &["two"],
            ),
            (
                &[
                    (
                        "a.cs",
                        "namespace A { class Foo : Base { public void One() {} } }\n",
                    ),
                    (
                        "b.cs",
                        "namespace B { class Foo { public void Two() {} } class Sub : Foo { public void Three() {} } }\n",
                    ),
                ],
                &["Three", "Two"],
            ),
            (
                &[
                    ("a.py", "from lib import Base\nclass Foo(Base):\n    def _a(self): pass\n"),
                    ("b.py", "class Foo:\n    def _b(self): pass\n"),
                ],
                &["_b"],
            ),
        ]);
    }

    #[test]
    fn test_a_php_method_that_overrides_an_outside_method_is_alive() {
        check(&[
            (
                &[
                    (
                        "src/ImportCommand.php",
                        "<?php\nnamespace App;\nuse Symfony\\Component\\Console\\Command\\Command;\nclass ImportCommand extends Command {\n  protected function configure(): void { $this->opts(); }\n  private function opts() {}\n  private function idle() {}\n}\n",
                    ),
                    ("src/Command.php", "<?php\nnamespace App\\Shop;\nclass Command {}\n"),
                ],
                &["idle"],
            ),
            (
                &[(
                    "a.php",
                    "<?php\nclass T {}\nclass X extends T implements \\Countable {\n  #[\\Override] protected function one() {}\n  #[Override]\n  protected function two() {}\n  #[Other] protected function idle() {}\n}\nclass L extends Listener { protected function onFoo() {} private function onBar() {} }\n",
                )],
                &["idle", "onBar"],
            ),
        ]);
    }

    /// A Python class with only `ABC` or a builtin class as its base has no
    /// outside code that calls a method with a plain name.
    #[test]
    fn test_a_python_method_that_overrides_an_outside_method_is_alive() {
        check(&[
            (
                &[(
                    "a.py",
                    "from langchain.tools import BaseTool\nclass X(BaseTool):\n    def _run(self): self._do()\n    def _do(self): pass\n    def __hidden(self): pass\n",
                )],
                &["__hidden"],
            ),
            (
                &[(
                    "a.py",
                    "import abc\nfrom typing import Generic\nclass X(abc.ABC):\n    def _one(self): pass\nclass Y(Generic[T]):\n    def _two(self): pass\nclass Z(dict):\n    def _three(self): pass\nclass W(threading.Thread):\n    def _four(self): pass\n",
                )],
                &["_one", "_three", "_two"],
            ),
        ]);
    }

    #[test]
    fn test_a_java_class_without_a_name_overrides_the_methods_of_its_type() {
        check(&[
            (
                &[(
                    "M.java",
                    "class M {\n  public static void main(String[] a) {\n    new Thread() { public void run() { work(); } private void idle() {} void step() {} }.start();\n  }\n  static void work() {}\n}\n",
                )],
                &["idle", "step"],
            ),
            // The created type is a class of the repository: only a called
            // method keeps its override.
            (
                &[(
                    "M.java",
                    "class M {\n  public static void main(String[] a) {\n    T t = new T() { public void step() { work(); } public void rest() {} };\n    t.go();\n  }\n  static void work() {}\n}\nclass T { void go() { step(); } public void step() {} public void rest() {} }\n",
                )],
                &["rest", "rest"],
            ),
            // The class `Thread` of a different package is not visible.
            (
                &[
                    (
                        "app/M.java",
                        "package app;\nclass M {\n  public static void main(String[] a) {\n    new Thread() { public void run() {} private void idle() {} }.start();\n  }\n}\n",
                    ),
                    ("other/Thread.java", "package other;\nclass Thread {}\n"),
                ],
                &["idle"],
            ),
        ]);
    }

    #[test]
    fn test_a_class_with_a_computed_base_or_without_a_name_has_its_methods_alive() {
        let mixin = "class Card extends Mixin(LitElement) { render() { return draw(); } #idle() {} }\nfunction draw() {}\ncustomElements.define('x-card', Card);\n";
        let typed = "class Card extends Mixin(LitElement) { render() { return draw(); } private idle() {} }\nfunction draw() {}\ncustomElements.define('x-card', Card);\n";
        let anonymous = "customElements.define('x-card', class extends HTMLElement { render() { return draw(); } #idle() {} });\nfunction draw() {}\n";
        let own = "class T { go() { this.step(); } step() {} rest() {} }\nconst make = () => class extends T { step() { draw(); } rest() {} };\nfunction draw() {}\nnew (make())().go();\n";
        check(&[
            (&[("a.js", mixin)], &["#idle"]),
            (&[("a.jsx", mixin)], &["#idle"]),
            (&[("a.ts", typed)], &["idle"]),
            (&[("a.tsx", typed)], &["idle"]),
            (&[("a.js", anonymous)], &["#idle"]),
            (&[("a.ts", anonymous)], &["#idle"]),
            (&[("a.js", own)], &["rest", "rest"]),
            // A class without a base stays as it is.
            (&[("a.js", "use(class { idle() {} });\n")], &["idle"]),
        ]);
    }

    /// The body of a class can name a nested type that the class inherits.
    #[test]
    fn test_a_method_of_a_subtype_of_an_inherited_nested_type_is_alive() {
        check(&[
            (
                &[(
                    "A.java",
                    "class Base { static class Handler { void hook() {} void idle() {} } static void drive(Handler h) { h.hook(); } }\nclass Sub extends Base {\n  static class Mine extends Handler { void hook() {} void idle() {} }\n  static class Qual extends Base.Handler { void hook() {} }\n  public static void main(String[] a) { drive(new Mine()); drive(new Qual()); }\n}\n",
                )],
                &["idle", "idle"],
            ),
            (
                &[(
                    "a.cs",
                    "class Base { public interface Handler { void Hook(); } public static void Drive(Handler h) { h.Hook(); } }\nclass Sub : Base {\n  class Mine : Handler { void Hook() {} void Idle() {} }\n  static void Main(string[] a) { Drive(new Mine()); }\n}\n",
                )],
                &["Idle"],
            ),
        ]);
    }

    /// The nested type with the name of the base is not in scope at the base
    /// clause, and the import is.
    #[test]
    fn test_a_nested_type_that_is_not_in_scope_is_not_the_base() {
        check(&[
            (
                &[
                    (
                        "a.py",
                        "from base import Config\nclass App(Config):\n    def _read(self): return _parse()\ndef _parse(): return 1\nclass Model:\n    class Config:\n        pass\nApp().load()\n",
                    ),
                    (
                        "base.py",
                        "class Config:\n    def load(self): return self._read()\n    def _read(self): return 0\n    def _idle(self): return 0\n",
                    ),
                ],
                &["_idle"],
            ),
            (
                &[
                    (
                        "x/Builder.java",
                        "package x;\npublic class Builder { public void go() { build(); } protected void build() {} void idle() {} }\n",
                    ),
                    (
                        "y/K.java",
                        "package y;\nimport x.Builder;\nclass K extends Builder { protected void build() { hid(); } private void hid() {} public static void main(String[] a) { new K().go(); } }\nclass Other { static class Builder {} }\n",
                    ),
                ],
                &["idle"],
            ),
            (
                &[
                    (
                        "a.ts",
                        "import { Base } from './b';\nclass K extends Base { protected step() { hid(); } }\nfunction hid() {}\nnamespace N { class Base {} }\nnew K().run();\n",
                    ),
                    (
                        "b.ts",
                        "export class Base { run() { this.step(); } protected step() {} private idle() {} }\n",
                    ),
                ],
                &["idle"],
            ),
        ]);
    }

    /// Two supertypes of one type have no relation. The method of one of them
    /// runs for a call of the method of the other one.
    #[test]
    fn test_a_mixin_or_a_trait_gives_the_method_of_a_base() {
        let python = |bases: &str| {
            format!("class Base:\n    def _step(self): raise NotImplementedError\n    def run(self): self._step()\n    def _idle(self): pass\nclass Low(Base):\n    pass\nclass Root:\n    def _step(self): return self._deep()\n    def _deep(self): pass\n    def _idle(self): pass\nclass Mixin(Root):\n    pass\nclass C({bases}):\n    pass\nC().run()\n")
        };
        let mixin_first = python("Mixin, Low");
        let base_first = python("Low, Mixin");
        check(&[
            (&[("a.py", &mixin_first)], &["_idle", "_idle"]),
            // The method of the base comes first, thus the mixin has no use.
            (
                &[("a.py", &base_first)],
                &["_deep", "_idle", "_idle", "_step"],
            ),
            // The class has its own method.
            (
                &[(
                    "a.py",
                    "class Base:\n    def _step(self): pass\n    def run(self): self._step()\nclass Mixin:\n    def _step(self): pass\nclass C(Mixin, Base):\n    def _step(self): pass\nC().run()\n",
                )],
                &["_step"],
            ),
            // No type has both supertypes.
            (
                &[(
                    "a.py",
                    "class Base:\n    def _step(self): pass\n    def run(self): self._step()\nclass Mixin:\n    def _step(self): pass\nclass C(Base): pass\nclass D(Mixin): pass\nC().run()\nD()\n",
                )],
                &["_step"],
            ),
            (
                &[(
                    "a.php",
                    "<?php\nabstract class Base { public function run() { return $this->step(); } abstract protected function step(); protected function idle() {} }\ntrait Steps { protected function step() { return $this->deep(); } private function deep() {} protected function idle() {} }\nclass A extends Base { use Steps; }\n(new A())->run();\n",
                )],
                &["idle", "idle"],
            ),
            // The trait has the call, and the base class has the method.
            (
                &[(
                    "a.php",
                    "<?php\ntrait Runs { public function run() { return $this->step(); } abstract protected function step(); }\nclass Base { protected function step() {} protected function idle() {} }\nclass A extends Base { use Runs; }\n(new A())->run();\n",
                )],
                &["idle"],
            ),
            // The method of a base class implements the method of an interface.
            (
                &[(
                    "A.java",
                    "interface Step { void step(); }\nclass Base { public void step() { deep(); } void deep() {} public void idle() {} }\nclass C extends Base implements Step {}\nclass M { public static void main(String[] a) { Step s = new C(); s.step(); } }\n",
                )],
                &["idle"],
            ),
            (
                &[(
                    "a.ts",
                    "interface Step { step(): void }\nclass Base { step() { this.deep(); } deep() {} idle() {} }\nclass C extends Base implements Step {}\nconst s: Step = new C();\ns.step();\n",
                )],
                &["idle"],
            ),
            (
                &[(
                    "A.cs",
                    "interface IStep { void Step(); }\nclass Base { public void Step() { Deep(); } void Deep() {} void Idle() {} }\nclass C : Base, IStep {}\nclass M { static void Main() { IStep s = new C(); s.Step(); } }\n",
                )],
                &["Idle"],
            ),
            (
                &[(
                    "a.rb",
                    "module Steps\n  private\n\n  def step\n    deep\n  end\n  def deep; end\nend\nclass Base\n  def run\n    step\n  end\n\n  private\n\n  def step; end\nend\nclass A < Base\n  prepend Steps\nend\nA.new.run\n",
                )],
                &[],
            ),
        ]);
    }

    /// The override of a virtual function needs no keyword, and the outside
    /// base can have a virtual function with each name.
    #[test]
    fn test_a_cpp_function_without_a_keyword_can_override_an_outside_function() {
        check(&[
            (
                &[(
                    "w.cpp",
                    "#include <QWidget>\nclass W : public QWidget {\n  void hid() {}\npublic:\n  W() {}\n  static void make() {}\nprotected:\n  void paintEvent(int *e) { draw(); }\n  void sizeEvent(int e);\nprivate:\n  void draw() {}\n  void rest() {}\n};\nvoid W::sizeEvent(int e) {}\nint main() { W w; }\n",
                )],
                &["hid", "make", "rest"],
            ),
            // The function of the repository is not virtual, thus the function
            // of the subclass is a different function.
            (
                &[(
                    "w.cpp",
                    "struct Own { int area() { return 1; } };\nstruct W : Own, QWidget { int area() { return 2; } int size() { return 3; } };\nint main() { W w; Own o; return o.area(); }\n",
                )],
                &["area"],
            ),
            // A class without an outside base.
            (
                &[(
                    "w.cpp",
                    "class Own {};\nclass W : public Own { public: void paintEvent(int *e) {} };\nint main() { W w; }\n",
                )],
                &["paintEvent"],
            ),
        ]);
    }

    /// The short names of a bundle make a cycle: each `t` can be the base of
    /// each `e`, and each `e` can be the base of each `t`.
    #[test]
    fn test_a_cycle_of_types_ends() {
        check(&[(
            &[(
                "a.js",
                "m(() => { class t { a() { this.b(); } b() {} } class e extends t { b() {} c() {} } new e().a(); });\nm(() => { class e { c() {} } class t extends e { b() {} } });\n",
            )],
            &["c", "c"],
        )]);
    }

    /// Each class of a bundle has the same short names, and each `e` can
    /// override the method of each `t`.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_same_name_hierarchies_are_linear() {
        let module = "m(1,(()=>{class t{a(){}b(){}}class e extends t{b(){}c(){}}return e}));\n";
        let chain = |size: usize| -> String {
            let next = |at: usize| format!("class C{} extends C{at} {{ b() {{}} }}\n", at + 1);
            let types: String = (0..size).map(next).collect();
            format!("class C0 {{ a() {{ this.b(); }} b() {{}} }}\n{types}new C{size}().a();\n")
        };
        let bundle = |size: usize| module.repeat(size);
        // Each class of the chain has the same small interface.
        let siblings = |size: usize| -> String {
            let next = |at: usize| format!("class C{} extends C{at} implements I {{}}\n", at + 1);
            let types: String = (0..size).map(next).collect();
            format!("interface I {{ a(): void; b(): void }}\nclass C0 {{ a() {{}} b() {{}} }}\n{types}new C{size}().a();\n")
        };
        // Each scope has its own base with the same name.
        let scopes = |size: usize| -> String {
            let next = |at: usize| {
                format!(
                    "namespace n{at} {{ class t {{ void a() {{}} }}; class e : public t {{}}; }}\n"
                )
            };
            (0..size).map(next).collect()
        };
        // Each class of the chain inherits the nested type of the class before it.
        let nested = |size: usize| -> String {
            let next = |at: usize| {
                format!("class C{} extends C{at} {{ static class H{} extends H{at} {{ void a() {{}} }} static class L{at} extends Low {{}} }}\n", at + 1, at + 1)
            };
            let types: String = (0..size).map(next).collect();
            format!(
                "class C0 {{ static class Low {{}} static class H0 {{ void a() {{}} }} }}\n{types}"
            )
        };
        type Source<'a> = &'a (dyn Fn(usize) -> String + Sync);
        let cases: [(&str, &str, Source<'_>); 5] = [
            ("bundle", "a.js", &bundle),
            ("chain", "a.js", &chain),
            ("siblings", "a.ts", &siblings),
            ("scopes", "a.cpp", &scopes),
            ("nested", "A.java", &nested),
        ];
        for (label, file, source) in cases {
            crate::index::timing::assert_scales_linearly(label, 1_000, |size| {
                let text = source(size);
                let started = crate::index::timing::Stopwatch::start();
                dead_names(&[(file, &text)]);
                started.elapsed()
            });
        }
    }
}
