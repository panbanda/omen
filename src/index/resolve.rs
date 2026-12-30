//! Call resolution. The rules run in a fixed order, and the first rule that
//! applies gives the basis. A rule that needs a guess gives no edge.
//!
//! The order is: a lexical name, a member of the object itself or of its
//! parent type, a qualifier, a receiver with a known type, and then a bare
//! name. A qualifier or a receiver that fails does not continue to the rules
//! for a bare name.

mod bindings;
mod condensed;
mod conversions;
mod cpp_scopes;
mod exports;
pub mod external;
#[cfg(test)]
mod function_references;
#[cfg(test)]
mod go_calls;
mod inherited_types;
mod local_blocks;
mod php_names;
mod python_bases;
mod stores;
mod supertypes;
mod type_graph;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use parking_lot::{Mutex, RwLock};
use rayon::prelude::*;

use super::calls::{
    element_type, one_result, required_type, split_list, split_type, Argument, LocalName,
};
use super::extract::{
    name_path, FileSymbols, GeneratedFor, LinkFacts, Local, ReferenceFacts, ValueSites,
};
use super::imports::Manifests;
use super::model::{
    ImportBinding, ImportKind, ImportTarget, Receiver, Reference, ReferenceKind, Resolution,
    ResolutionBasis as Basis, ResolutionStatus as Status, SharedStr, Symbol, SymbolKind,
};
use super::name_path::NamePath;
use crate::core::Language;
use crate::index::lang::bash::Alias;

/// Languages that can call the definitions of each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Family {
    Go,
    Rust,
    Python,
    Ecma,
    Java,
    CSharp,
    C,
    Ruby,
    Php,
    Bash,
}

fn family(language: Language) -> Family {
    match language {
        Language::Go => Family::Go,
        Language::Rust => Family::Rust,
        Language::Python => Family::Python,
        Language::JavaScript | Language::Jsx | Language::TypeScript | Language::Tsx => Family::Ecma,
        Language::Java => Family::Java,
        Language::CSharp => Family::CSharp,
        Language::C | Language::Cpp => Family::C,
        Language::Ruby => Family::Ruby,
        Language::Php => Family::Php,
        Language::Bash => Family::Bash,
    }
}

/// A symbol: the position of its file and its position in that file.
type Id = (usize, usize);

#[derive(Debug, Clone)]
struct Outcome {
    status: Status,
    basis: Option<Basis>,
    candidates: Vec<Id>,
    /// The definitions that a later definition with the same name replaces.
    superseded: Vec<Id>,
    /// An explicit store key can differ from the declared function name.
    store_member: bool,
}

impl Outcome {
    fn none(status: Status) -> Self {
        Self {
            status,
            basis: None,
            candidates: Vec::new(),
            superseded: Vec::new(),
            store_member: false,
        }
    }

    /// One candidate gives an edge. More than one candidate is ambiguous.
    fn of(basis: Basis, mut candidates: Vec<Id>) -> Option<Self> {
        candidates.sort();
        candidates.dedup();
        let status = match candidates.len() {
            0 => return None,
            1 => Status::UniqueCandidate,
            _ => Status::Ambiguous,
        };
        Some(Self {
            status,
            basis: Some(basis),
            candidates,
            superseded: Vec::new(),
            store_member: false,
        })
    }

    /// The candidates without an edge, because the rule cannot select one.
    fn offered(basis: Basis, mut candidates: Vec<Id>) -> Self {
        candidates.sort();
        candidates.dedup();
        if candidates.is_empty() {
            return Self::none(Status::Unresolved);
        }
        Self {
            status: Status::Ambiguous,
            basis: Some(basis),
            candidates,
            superseded: Vec::new(),
            store_member: false,
        }
    }
}

/// The result of the lookup of a C++ namespace alias.
enum AliasLookup<'a> {
    /// No visible alias has the name.
    None,
    /// The namespace that the alias names.
    Namespace(&'a str),
    /// More than one alias, or an alias and a different binding, have the
    /// name at the call.
    Uncertain,
}

/// The words that name the object of a method.
const SELF_WORDS: &[&str] = &["self", "this", "$this", "cls"];

/// The members that an object that is a function value has, and that do not
/// run the function. The name of the one method of a functional interface,
/// as Java `applyAsInt`, is not in this list: it runs the function.
const NON_INVOCATION_MEMBERS: &[&str] = &[
    "toString",
    "equals",
    "hashCode",
    "getClass",
    "clone",
    "finalize",
    "wait",
    "notify",
    "notifyAll",
    "bind",
    "valueOf",
    "toLocaleString",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "constructor",
    "length",
    "name",
    "andThen",
    "compose",
    "negate",
    "and",
    "or",
    "reversed",
    "thenComparing",
    "__str__",
    "__repr__",
    "__eq__",
    "__hash__",
    "to_s",
    "inspect",
    "class",
];

/// Tells if the text of a type has `|` that is not in brackets.
fn is_union(text: &str) -> bool {
    let mut depth = 0usize;
    text.chars().any(|character| {
        match character {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth = depth.saturating_sub(1),
            _ => {}
        }
        character == '|' && depth == 0
    })
}

/// The result type of a constructor type without spaces, from the text
/// after `new`: `T` for `(make:()=>T)=>T`. The arrow of the result follows
/// the parameter list, thus an arrow in a parameter or in the result does
/// not count.
fn constructor_result(text: &str) -> Option<&str> {
    let mut depth = 0usize;
    for (position, character) in text.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return text[position + 1..].strip_prefix("=>");
                }
            }
            _ if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// The parts of the text of a type at each `|` that is not in brackets. The
/// `>` of an arrow `=>` does not close a bracket.
fn top_level_union(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start, mut previous) = (0usize, 0usize, ' ');
    for (position, character) in text.char_indices() {
        match character {
            '(' | '[' | '{' | '<' => depth += 1,
            '>' if previous == '=' => {}
            ')' | ']' | '}' | '>' => depth = depth.saturating_sub(1),
            '|' if depth == 0 => {
                parts.push(text[start..position].trim());
                start = position + 1;
            }
            _ => {}
        }
        previous = character;
    }
    parts.push(text[start..].trim());
    parts.retain(|part| !part.is_empty());
    parts
}

fn is_callable(symbol: &Symbol) -> bool {
    matches!(
        symbol.kind,
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
    )
}

/// The object that a Ruby instance variable belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum RubyObject {
    /// An object of the class: the object of an instance method.
    Instance,
    /// The class object: the object of `def self.name`, of a method in
    /// `class << self`, and of the class body.
    Class,
}

/// The names of the scopes of a type and the name of the type.
type TypePath = NamePath;

/// A Ruby instance variable: the path of its type, its name, and its object.
type InstanceVariable = (TypePath, String, RubyObject);

/// A search for the types of the Ruby instance variables of one name and one
/// object, at one depth, in each type.
type VariableSearch = (String, RubyObject, usize);

/// The type of the values that the writes of a Ruby instance variable give.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WrittenType {
    /// No write.
    Nothing,
    /// Each write gives a value of the type at this path.
    One(TypePath),
    /// A write gives a value without a known type, or two writes give
    /// values of two types.
    Any,
}

impl WrittenType {
    fn join(self, other: &WrittenType) -> WrittenType {
        match (self, other) {
            (WrittenType::Nothing, other) => other.clone(),
            (value, WrittenType::Nothing) => value,
            (WrittenType::One(left), WrittenType::One(right)) if left == *right => {
                WrittenType::One(left)
            }
            _ => WrittenType::Any,
        }
    }
}

/// The Ruby types by path, with the edges to the paths of the parent types
/// and to the paths of the types that have a type as a direct parent.
struct RubyHierarchy {
    nodes: HashMap<TypePath, usize>,
    paths: Vec<TypePath>,
    ancestors: condensed::Condensed,
    descendants: condensed::Condensed,
}

/// The name and the object of a Ruby instance variable, without its type.
type VariableName = (String, RubyObject);

/// The work of the regions of all the Ruby instance variables is at most this
/// factor, times the size of the hierarchy, times the logarithm of that size.
const RUBY_VARIABLE_BUDGET_FACTOR: usize = 4;

/// The components of `RubyHierarchy` that can see a write of one Ruby
/// instance variable: in `ancestors`, each component with a write in its
/// ancestors; in `descendants`, each component with such a component in its
/// descendants.
struct VariableRegion {
    ancestors: HashSet<usize>,
    descendants: HashSet<usize>,
}

/// For one `VariableSearch`, the join of the written types over the
/// ancestors of each component of `RubyHierarchy::ancestors`, and over the
/// descendants of each component of `RubyHierarchy::descendants`.
#[derive(Default)]
struct WrittenJoins {
    ancestors: HashMap<usize, WrittenType>,
    descendants: HashMap<usize, WrittenType>,
}

/// The types of a value. `None` when the syntax gives no type.
type Types = Option<Vec<Id>>;

fn is_container(symbol: &Symbol) -> bool {
    symbol.kind.is_type() && symbol.kind != SymbolKind::TypeAlias
}

fn directory(file: &str) -> &str {
    file.rsplit_once('/').map_or("", |(directory, _)| directory)
}

fn segments(path: &str) -> Vec<&str> {
    path.split(|character| ".:\\".contains(character))
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// The place of a definition in its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    /// No container and no parent definition.
    TopLevel,
    /// A container that is not a definition of the file.
    Outside,
    /// The definition that contains it, by its position.
    In(usize),
}

/// The parts of the C# partial types.
#[derive(Default)]
struct Partials {
    /// The first part of the type of each part.
    first: HashMap<Id, Id>,
    /// All the parts, by the first part.
    parts: HashMap<Id, Vec<Id>>,
}

/// The name, the container path, and the parameter types of a C++ function.
type ParameterKey<'a> = (&'a str, &'a NamePath, &'a [String]);

/// The same imported name can occur in many functions or nested blocks.
/// Positions stay in source order, which breaks ties between equal scopes.
struct ScopedImports {
    positions: Vec<usize>,
    blocks: Option<local_blocks::LocalBlocks>,
}

type ImportScopes<'a> = HashMap<(&'a str, Option<usize>), ScopedImports>;

struct Resolver<'a> {
    files: &'a [FileSymbols],
    manifests: &'a Manifests,
    /// The names that a file of the family binds again: a macro, an alias, and so on.
    rebound: std::collections::HashSet<(Family, &'a str)>,
    /// The lower case names of the PHP symbols. PHP names of functions and classes ignore case.
    php_names: std::collections::HashSet<String>,
    /// The names of the modules of each family.
    module_names: HashSet<(Family, &'a str)>,
    /// Ruby callables that can participate in a bare lexical lookup.
    ruby_lexical: HashSet<(usize, &'a str)>,
    /// The full path of each type.
    type_paths: HashMap<Id, TypePath>,
    by_name: HashMap<&'a str, Vec<Id>>,
    /// The symbols of `by_name` that are at the top level of their file: no
    /// container and no parent definition.
    top_level_by_name: HashMap<&'a str, Vec<Id>>,
    /// For each file, the positions of the symbols by name and place, in
    /// source order.
    by_place: Vec<SortedPositions<(&'a str, Place)>>,
    /// For each file, the positions of the members of the object literals, by
    /// the name of the variable that holds the object and by their own name.
    literal_members: Vec<HashMap<(&'a str, &'a str), Vec<usize>>>,
    /// The definitions with a body that their file exports, by name.
    exported_bodies: HashMap<&'a str, Vec<Id>>,
    by_file: HashMap<&'a str, usize>,
    /// For each file, the positions of the local names by name, in source order.
    locals_by_name: Vec<SortedPositions<&'a str>>,
    /// For each file, the positions of the local names by owner and name, in
    /// source order. Many functions of a file can bind one name, and a lookup
    /// reads only the names of one function.
    locals_by_owner: Vec<SortedPositions<(&'a str, Option<usize>)>>,
    /// For each file, the index of the blocks of the local names of one owner and one name,
    /// when the owner binds the name many times.
    local_blocks: Vec<HashMap<(&'a str, Option<usize>), local_blocks::LocalBlocks>>,
    /// For each file, the positions of the references by start byte and end
    /// byte, in source order. A chain of calls has many calls with one start.
    references_by_span: Vec<SortedPositions<(usize, usize)>>,
    /// The Ruby types and constants by their full path, in the order of the
    /// files and the positions.
    ruby_constants: OnceLock<HashMap<TypePath, Arc<Vec<Id>>>>,
    /// The parent types of each C# partial type, by its first part.
    partial_parents: RwLock<HashMap<Id, Vec<Arc<Vec<Id>>>>>,
    /// The results of `has_external_base`.
    external_bases: RwLock<HashMap<Id, bool>>,
    /// For each file, the local names with two or more bindings.
    bindings: Vec<OnceLock<bindings::FileBindings>>,
    /// The results of `types_of_binding`.
    binding_types: RwLock<HashMap<BindingQuery, BindingTypes>>,
    /// The PHP types by their full name in lower case.
    php_types: OnceLock<php_names::PhpTypes>,
    /// The PHP files of each namespace, by its name in lower case.
    php_namespaces: OnceLock<HashMap<String, Vec<usize>>>,
    /// The results of `alias_target` for the definitions that are an alias.
    alias_targets: RwLock<HashMap<Id, Option<Id>>>,
    /// The result of `php_spellings`.
    php_spellings: OnceLock<HashMap<String, BTreeSet<&'a str>>>,
    /// The traits of each Rust type. See `rust_traits`.
    rust_traits: OnceLock<HashMap<Id, Vec<Id>>>,
    /// The result of `partials`.
    partials: OnceLock<Partials>,
    /// The results of `default_arities`.
    default_arities: OnceLock<HashMap<ParameterKey<'a>, usize>>,
    /// The results of `ruby_core_members`.
    ruby_core_members: OnceLock<HashMap<(&'a str, &'a str), Vec<Id>>>,
    /// The results of `types_in`, by the name and the path of the qualifier.
    types_in_cache: RwLock<HashMap<QualifiedType, Arc<Vec<Id>>>>,
    /// The types and their parent types.
    type_graph: OnceLock<type_graph::TypeGraph<'a>>,
    /// The results of `holders`.
    holders_cache: RwLock<HashMap<HoldersKey<'a>, Option<Arc<type_graph::Holders<'a>>>>>,
    /// The results of the steps of the search for methods in parent types.
    steps_cache: RwLock<HashMap<type_graph::StepKey<'a>, Arc<[Id]>>>,
    constructors: OnceLock<HashMap<Family, type_graph::Holders<'a>>>,
    /// The writes of each Ruby instance variable, as `(file, local)`
    /// positions, by the path of the type, the name, and the object.
    ruby_instance_variables: OnceLock<HashMap<InstanceVariable, Vec<(usize, usize)>>>,
    /// The results of `ruby_instance_variable_types`, by the variable and
    /// the depth. The depth is in the key because a deeper search stops
    /// sooner, and thus the order of the searches does not change a result.
    ruby_instance_variable_cache: RwLock<HashMap<(InstanceVariable, usize), Types>>,
    ruby_hierarchy: OnceLock<RubyHierarchy>,
    /// The region of each Ruby instance variable with a write. `None` when
    /// the regions of the variables before it, in the order of their first
    /// writes, used the budget: the variable then has no type.
    ruby_variable_regions: OnceLock<HashMap<VariableName, Option<VariableRegion>>>,
    /// The joins of each search for the types of Ruby instance variables.
    /// A search of one key holds its lock while it reads the writes, and a
    /// write searches only at a greater depth, thus two searches never wait
    /// for each other.
    ruby_written_joins: RwLock<HashMap<VariableSearch, Arc<Mutex<WrittenJoins>>>>,
    /// For each Go type, the Go structs that embed it.
    go_embedders: OnceLock<BTreeMap<Id, Vec<Id>>>,
    /// For each Go type, the methods that it has itself.
    go_methods: OnceLock<BTreeMap<Id, Vec<Id>>>,
    /// For each file, the test runners of its packages.
    test_runners: OnceLock<Vec<crate::index::imports::TestRunners>>,
    /// The results of `implementations`, by the interface.
    implementations_cache: RwLock<HashMap<Id, Arc<ImplementationsByName>>>,
    /// The results of `types`, `package_files`, and `visible_files`. The
    /// resolution of one call asks for the same facts many times.
    /// See `supertypes`.
    placed_types: OnceLock<supertypes::PlacedTypes<'a>>,
    supertypes_by_nesting: OnceLock<supertypes::SupertypeLists>,
    scoped_types: OnceLock<supertypes::ScopedTypes<'a>>,
    /// For two Java or C# types, the result of `is_not_subtype`.
    not_subtypes: RwLock<HashMap<(Id, Id), bool>>,
    /// The names of the C# types with a user-defined implicit conversion.
    converted_types: OnceLock<HashSet<&'a str>>,
    cpp_scopes: OnceLock<cpp_scopes::CppScopes<'a>>,
    cpp_types: RwLock<cpp_scopes::TypesInSight<'a>>,
    cpp_inherited_types: RwLock<cpp_scopes::InheritedTypes<'a>>,
    /// For each C++ file, the results of `cpp_directives`.
    cpp_directives: RwLock<HashMap<usize, Arc<cpp_scopes::Directives>>>,
    /// For each C++ file, the results of `has_unknown_include`.
    cpp_unknown_includes: RwLock<HashMap<usize, bool>>,
    /// The results of `types_outside_shared`, by the file and the name.
    outside_types: RwLock<supertypes::OutsideTypes>,
    imported_types: RwLock<HashMap<supertypes::ImportedName, Arc<Vec<Id>>>>,
    interned_types: RwLock<HashSet<Arc<Vec<Id>>>>,
    key_lists: RwLock<supertypes::KeyLists>,
    /// The results of `ruby_superclass`.
    ruby_superclasses: RwLock<HashMap<Id, Arc<Vec<Id>>>>,
    types_cache: RwLock<HashMap<TypeQuery, Arc<Vec<Id>>>>,
    /// The type around each definition that `enclosing_type` read.
    enclosing_types: RwLock<HashMap<Id, Option<Id>>>,
    /// The types of each name and family, for a name that no rule with better
    /// evidence gives. All files share the list.
    types_anywhere: RwLock<TypesOfNames<'a>>,
    /// The files that declare each module, by the segments of its name.
    files_by_module: OnceLock<FilesOfModules<'a>>,
    /// The results of `can_extend_external_type`, by the name, and if the call
    /// is in C#.
    extends_external_cache: RwLock<HashMap<(&'a str, bool), bool>>,
    /// For each file, the results of `wildcard_types`.
    wildcard_types_cache: RwLock<HashMap<usize, Arc<Vec<Id>>>>,
    /// The export table of each file that a query asked for.
    export_tables: std::sync::OnceLock<crate::index::export_tables::Tables<'a, Id>>,
    /// For each file, the files of its package. Files of one package share
    /// one list.
    packages: OnceLock<Packages<'a>>,
    visible_cache: RwLock<HashMap<usize, Arc<Vec<usize>>>>,
    /// The `cfg` twins that `twin_members` found, or an empty list when the
    /// members are not twins.
    twin_members_cache: RwLock<HashMap<TwinQuery, Arc<Vec<Id>>>>,
    /// The results of `module_scopes`, by the file.
    module_scopes_cache: RwLock<HashMap<usize, Arc<ModuleScopes>>>,
    /// For each file, the positions of its imports by their local name, in
    /// source order.
    imports_by_local: Vec<HashMap<&'a str, Vec<usize>>>,
    import_scopes: Vec<ImportScopes<'a>>,
    /// For each file, the positions of its imports by the segments of their
    /// module path, in source order.
    imports_by_path: Vec<HashMap<Vec<&'a str>, Vec<usize>>>,
    /// For each file, if a wildcard import names a module of the repository.
    repository_wildcards: OnceLock<Vec<bool>>,
    /// For each file, the names that its imports from outside the repository
    /// provide by the rules of its language.
    provided_names: OnceLock<Vec<HashSet<&'static str>>>,
    /// The names of the top-level definitions of each Python file.
    python_top_level: OnceLock<HashSet<(usize, &'a str)>>,
    /// The Python classes that a class of the repository can follow in a
    /// method resolution order. See `python_bases`.
    python_followed: OnceLock<HashSet<Id>>,
    /// The attributes that a Python file of the repository writes on an
    /// object other than `self`.
    python_writes: OnceLock<HashSet<&'a str>>,
    /// The ancestry of each Python class that a rule of `python_bases` read.
    python_ancestries: RwLock<HashMap<Id, Option<Arc<python_bases::Ancestry>>>>,
    /// The results of `constructor_position`, by the function and the type
    /// parameter.
    constructor_position_cache: RwLock<HashMap<(Id, String), Option<usize>>>,
    /// The results of `alias_constructs`, by the alias, the position of the
    /// type parameter, and the depth.
    alias_constructs_cache: RwLock<HashMap<(Id, usize, usize), bool>>,
    /// For each file, its stores by the names under which it exports them.
    store_names: OnceLock<stores::StoreNames<'a>>,
}

/// The traits whose methods `Arc` and `Rc` have only when the trait is in
/// scope: the name of the method, the name of the trait, and the modules
/// that export the trait.
const SCOPED_WRAPPER_TRAITS: [(&str, &str, &[&str]); 3] = [
    (
        "borrow",
        "Borrow",
        &["std::borrow", "core::borrow", "alloc::borrow"],
    ),
    ("deref", "Deref", &["std::ops", "core::ops"]),
    ("type_id", "Any", &["std::any", "core::any"]),
];

/// The imports of each module scope of a Rust file, by the position of the
/// inline module, or `None` for the file. A scope has the traits of
/// `SCOPED_WRAPPER_TRAITS` that it imports, and the paths of the modules of
/// the file that it imports with a wildcard, as `self::a` for `use super::*`
/// in the module `a::b`.
type ModuleScopes = HashMap<Option<usize>, ([bool; 3], Vec<String>)>;

/// The types, the name, and the number of arguments of one lookup of the
/// members of `cfg` twin types.
type TwinQuery = (Vec<Id>, String, usize);

/// A type and the name of one of its methods.
/// For each method name of an interface, the methods that implement it.
type ImplementationsByName = HashMap<String, Arc<Vec<Id>>>;

/// The file, the binding, and the depth of a search for the types of a value.
/// The depth is in the key because a deeper search stops sooner.
type BindingQuery = (usize, usize, usize);

/// The types of the value that one binding gives, or `None` when they are not
/// known.
type BindingTypes = Option<Arc<Vec<Id>>>;

/// The file, the name, and the qualifier of one type lookup.
type TypeQuery = (usize, String, Option<String>);

/// The family, the qualifier, and the name of a type.
type QualifiedType = (Family, Vec<String>, String);

/// The family, the kind, and the name of the members of a search.
type HoldersKey<'a> = (Family, type_graph::MemberKind, &'a str);

/// The types of each name in each family.
type TypesOfNames<'a> = HashMap<(Family, &'a str), Arc<Vec<Id>>>;

/// The files of each module, by the family and the segments of the name.
type FilesOfModules<'a> = HashMap<(Family, Vec<&'a str>), Vec<usize>>;

/// Positions by a key, as the positions of the references of one file by start byte. The
/// two lists are in the order of the key and then of the position, so the positions of one
/// key are one slice in source order. A map from each key to a list costs several times as
/// much memory for each position.
struct SortedPositions<K> {
    keys: Vec<K>,
    positions: Vec<usize>,
}

impl<K: Ord> SortedPositions<K> {
    /// `keys` gives the key of each position, in the order of the positions.
    fn new(keys: impl Iterator<Item = K>) -> Self {
        let mut pairs: Vec<(K, usize)> = keys
            .enumerate()
            .map(|(position, key)| (key, position))
            .collect();
        pairs.sort_unstable();
        let (keys, positions) = pairs.into_iter().unzip();
        Self { keys, positions }
    }

    /// The positions, in source order, of the keys for which `compare` gives `Equal`.
    /// `compare` orders a key against the wanted key.
    fn matching(&self, compare: impl Fn(&K) -> std::cmp::Ordering) -> &[usize] {
        self.range(compare).1
    }

    /// The keys for which `compare` gives `Equal`, and their positions.
    fn range(&self, compare: impl Fn(&K) -> std::cmp::Ordering) -> (&[K], &[usize]) {
        let first = self.keys.partition_point(|key| compare(key).is_lt());
        let end = self.keys.partition_point(|key| compare(key).is_le());
        (&self.keys[first..end], &self.positions[first..end])
    }

    /// The positions of the keys from `low` to `high`, both included, in the
    /// order of the key and then in source order.
    fn between(&self, low: &K, high: &K) -> &[usize] {
        let first = self.keys.partition_point(|key| key < low);
        let end = self.keys.partition_point(|key| key <= high);
        &self.positions[first..end.max(first)]
    }

    /// Each key once, in key order, with its positions in source order.
    fn groups(&self) -> impl Iterator<Item = (&K, &[usize])> {
        let mut first = 0;
        std::iter::from_fn(move || {
            let key = self.keys.get(first)?;
            let length = self.keys[first..].partition_point(|other| other == key);
            let group = (key, &self.positions[first..first + length]);
            first += length;
            Some(group)
        })
    }
}

/// The number of bindings of one name by one owner from which the resolver builds an index of
/// their blocks. A look at fewer bindings costs less than the index.
const LOCAL_BLOCKS_MINIMUM: usize = 16;

/// The packages of the files: the files of the package of each file, and
/// the symbols of each group of files by name.
struct Packages<'a> {
    /// For each file, the files of its package.
    files: Vec<Arc<Vec<usize>>>,
    /// For each file, the groups whose files are its package.
    groups: Vec<Vec<usize>>,
    /// The types and the top-level symbols of the files of each group, by the
    /// group and the name.
    named: HashMap<(usize, &'a str), Vec<Id>>,
    /// The types and the top-level symbols of the files that are in more than one group of
    /// namespaces, by the name. These symbols are not in `named` for those
    /// groups: one entry for each namespace would make the index grow with
    /// the product of the namespaces and the symbols of a file.
    spread: HashMap<&'a str, Vec<Id>>,
}

#[cfg(test)]
impl Packages<'_> {
    fn entries(&self) -> usize {
        self.named
            .values()
            .chain(self.spread.values())
            .map(Vec::len)
            .sum()
    }
}

/// Keeps `found` in `cache` and gives the value that the cache has. When two
/// threads find the same value, each one gets the value of the first thread,
/// so that all users share one list.
fn kept<K: Eq + std::hash::Hash, V: Clone>(cache: &RwLock<HashMap<K, V>>, key: K, found: V) -> V {
    cache.write().entry(key).or_insert(found).clone()
}

impl<'a> Resolver<'a> {
    fn new(files: &'a [FileSymbols], manifests: &'a Manifests) -> Self {
        let mut by_name: HashMap<&str, Vec<Id>> = HashMap::new();
        let mut top_level_by_name: HashMap<&str, Vec<Id>> = HashMap::new();
        let mut by_file = HashMap::new();
        let mut module_names = HashSet::new();
        let mut ruby_lexical = HashSet::new();
        let mut exported_bodies: HashMap<&str, Vec<Id>> = HashMap::new();
        for (file, facts) in files.iter().enumerate() {
            by_file.insert(facts.file.as_str(), file);
            for (position, symbol) in facts.symbols.iter().enumerate() {
                by_name
                    .entry(symbol.name.as_str())
                    .or_default()
                    .push((file, position));
                if symbol.container.is_none() && facts.link_facts[position].parent.is_none() {
                    top_level_by_name
                        .entry(symbol.name.as_str())
                        .or_default()
                        .push((file, position));
                }
                if facts.language == Language::Ruby && is_callable(symbol) {
                    if let Some(parent) = facts.link_facts[position].parent {
                        let scope = &facts.symbols[parent];
                        if !is_container(scope) || scope.kind == SymbolKind::Module {
                            ruby_lexical.insert((file, symbol.name.as_str()));
                        }
                    }
                }
                if symbol.kind == SymbolKind::Module {
                    module_names.insert((family(facts.language), symbol.name.as_str()));
                }
                if symbol.body_range.is_some()
                    && symbol.exported != super::model::Exported::NotExported
                {
                    exported_bodies
                        .entry(symbol.name.as_str())
                        .or_default()
                        .push((file, position));
                }
            }
        }
        let type_paths = files
            .iter()
            .enumerate()
            .flat_map(|(file, facts)| {
                let symbols = facts.symbols.iter().zip(&facts.link_facts).enumerate();
                symbols
                    .filter(|(_, (symbol, link))| is_container(symbol) || link.defined_type)
                    .map(move |(position, (symbol, link))| {
                        ((file, position), link.container_path.child(&symbol.name))
                    })
            })
            .collect();
        let by_place = files
            .iter()
            .map(|facts| {
                SortedPositions::new(facts.symbols.iter().zip(&facts.link_facts).map(
                    |(symbol, link)| {
                        let place = match (link.parent, &symbol.container) {
                            (Some(parent), _) => Place::In(parent),
                            (None, None) => Place::TopLevel,
                            (None, Some(_)) => Place::Outside,
                        };
                        (symbol.name.as_str(), place)
                    },
                ))
            })
            .collect();
        let literal_members = files
            .iter()
            .map(|facts| {
                let mut members: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
                for (position, symbol) in facts.symbols.iter().enumerate() {
                    let variable = facts.link_facts[position].container_path.last();
                    if let (None, Some(variable)) = (&symbol.container, variable) {
                        members
                            .entry((variable, symbol.name.as_str()))
                            .or_default()
                            .push(position);
                    }
                }
                members
            })
            .collect();
        let locals_by_owner = files
            .iter()
            .map(|facts| {
                SortedPositions::new(
                    facts
                        .locals
                        .iter()
                        .map(|local| (local.name.name.as_str(), local.owner)),
                )
            })
            .collect();
        let local_blocks = files
            .iter()
            .zip(&locals_by_owner)
            .map(
                |(facts, by_owner): (&FileSymbols, &SortedPositions<(&str, Option<usize>)>)| {
                    let mut index = HashMap::new();
                    for (key, positions) in by_owner.groups() {
                        if positions.len() < LOCAL_BLOCKS_MINIMUM {
                            continue;
                        }
                        let bindings: Vec<local_blocks::Binding<'_>> = positions
                            .iter()
                            .map(|position| {
                                let local = &facts.locals[*position];
                                (local.block.as_ref(), local.name.scope_start())
                            })
                            .collect();
                        if let Some(blocks) = local_blocks::LocalBlocks::new(&bindings) {
                            index.insert(*key, blocks);
                        }
                    }
                    index
                },
            )
            .collect();
        let locals_by_name = files
            .iter()
            .map(|facts| {
                SortedPositions::new(facts.locals.iter().map(|local| local.name.name.as_str()))
            })
            .collect();
        let references_by_span = files
            .iter()
            .map(|facts| {
                SortedPositions::new(
                    facts
                        .reference_facts
                        .iter()
                        .map(|reference| (reference.start_byte, reference.end_byte)),
                )
            })
            .collect();
        let rebound = files
            .iter()
            .flat_map(|facts| {
                let family = family(facts.language);
                facts
                    .rebound
                    .iter()
                    .map(move |name| (family, name.as_str()))
            })
            .collect();
        let php_names = files
            .iter()
            .filter(|facts| facts.language == Language::Php)
            .flat_map(|facts| facts.symbols.iter())
            .filter(|symbol| {
                !matches!(
                    symbol.kind,
                    SymbolKind::Field | SymbolKind::Constant | SymbolKind::Variable
                )
            })
            .map(|symbol| symbol.name.to_ascii_lowercase())
            .collect();
        let mut import_scopes = Vec::with_capacity(files.len());
        let mut imports_by_local = Vec::with_capacity(files.len());
        let mut imports_by_path = Vec::with_capacity(files.len());
        for facts in files {
            let mut by_local: HashMap<&str, Vec<usize>> = HashMap::new();
            let mut by_path: HashMap<Vec<&str>, Vec<usize>> = HashMap::new();
            for (position, binding) in facts.imports.iter().enumerate() {
                if let Some(local) = binding.local_name.as_deref() {
                    by_local.entry(local).or_default().push(position);
                }
                by_path
                    .entry(segments(&binding.module_path))
                    .or_default()
                    .push(position);
            }
            let mut scopes = ImportScopes::new();
            for (&name, positions) in &by_local {
                if positions.len() < LOCAL_BLOCKS_MINIMUM {
                    continue;
                }
                for &position in positions {
                    let owner = facts.imports[position].owner;
                    let scope = scopes
                        .entry((name, owner))
                        .or_insert_with(|| ScopedImports {
                            positions: Vec::new(),
                            blocks: None,
                        });
                    scope.positions.push(position);
                }
            }
            for scope in scopes.values_mut() {
                if scope.positions.len() >= LOCAL_BLOCKS_MINIMUM {
                    let bindings: Vec<_> = scope
                        .positions
                        .iter()
                        .map(|&position| (facts.imports[position].block.as_ref(), None))
                        .collect();
                    scope.blocks = local_blocks::LocalBlocks::new(&bindings);
                }
            }
            import_scopes.push(scopes);
            imports_by_local.push(by_local);
            imports_by_path.push(by_path);
        }
        Self {
            files,
            manifests,
            rebound,
            imports_by_local,
            import_scopes,
            imports_by_path,
            repository_wildcards: OnceLock::new(),
            provided_names: OnceLock::new(),
            python_top_level: OnceLock::new(),
            python_followed: OnceLock::new(),
            python_writes: OnceLock::new(),
            python_ancestries: RwLock::new(HashMap::new()),
            php_names,
            module_names,
            ruby_lexical,
            type_paths,
            by_name,
            top_level_by_name,
            by_place,
            literal_members,
            exported_bodies,
            by_file,
            locals_by_name,
            locals_by_owner,
            local_blocks,
            references_by_span,
            ruby_constants: OnceLock::new(),
            ruby_core_members: OnceLock::new(),
            types_in_cache: RwLock::new(HashMap::new()),
            type_graph: OnceLock::new(),
            holders_cache: RwLock::new(HashMap::new()),
            steps_cache: RwLock::new(HashMap::new()),
            constructors: OnceLock::new(),
            ruby_instance_variables: OnceLock::new(),
            ruby_instance_variable_cache: RwLock::new(HashMap::new()),
            ruby_hierarchy: OnceLock::new(),
            ruby_variable_regions: OnceLock::new(),
            ruby_written_joins: RwLock::new(HashMap::new()),
            go_embedders: OnceLock::new(),
            go_methods: OnceLock::new(),
            test_runners: OnceLock::new(),
            implementations_cache: RwLock::new(HashMap::new()),
            types_cache: RwLock::new(HashMap::new()),
            placed_types: OnceLock::new(),
            supertypes_by_nesting: OnceLock::new(),
            scoped_types: OnceLock::new(),
            not_subtypes: RwLock::default(),
            converted_types: OnceLock::new(),
            cpp_scopes: OnceLock::new(),
            cpp_types: RwLock::default(),
            cpp_inherited_types: RwLock::default(),
            cpp_directives: RwLock::default(),
            cpp_unknown_includes: RwLock::default(),
            outside_types: RwLock::default(),
            imported_types: RwLock::new(HashMap::new()),
            interned_types: RwLock::new(HashSet::new()),
            key_lists: RwLock::new(HashMap::new()),
            ruby_superclasses: RwLock::new(HashMap::new()),
            enclosing_types: RwLock::new(HashMap::new()),
            types_anywhere: RwLock::new(HashMap::new()),
            files_by_module: OnceLock::new(),
            extends_external_cache: RwLock::new(HashMap::new()),
            wildcard_types_cache: RwLock::new(HashMap::new()),
            twin_members_cache: RwLock::new(HashMap::new()),
            module_scopes_cache: RwLock::new(HashMap::new()),
            constructor_position_cache: RwLock::new(HashMap::new()),
            alias_constructs_cache: RwLock::new(HashMap::new()),
            store_names: OnceLock::new(),
            export_tables: std::sync::OnceLock::new(),
            packages: OnceLock::new(),
            partial_parents: RwLock::default(),
            external_bases: RwLock::default(),
            php_types: OnceLock::new(),
            php_namespaces: OnceLock::new(),
            alias_targets: RwLock::new(HashMap::new()),
            php_spellings: OnceLock::new(),
            bindings: files.iter().map(|_| OnceLock::new()).collect(),
            binding_types: RwLock::new(HashMap::new()),
            rust_traits: OnceLock::new(),
            partials: OnceLock::new(),
            default_arities: OnceLock::new(),
            visible_cache: RwLock::new(HashMap::new()),
        }
    }

    /// The imports of `file` whose local name is `name`, in source order.
    fn imports_named(
        &self,
        file: usize,
        name: &str,
    ) -> impl Iterator<Item = &'a ImportBinding> + '_ {
        let imports = &self.files[file].imports;
        self.imports_by_local[file]
            .get(name)
            .into_iter()
            .flatten()
            .map(move |position| &imports[*position])
    }

    /// The position in `chain` of the definition that contains the import, or
    /// the length of the chain for an import at the top level of the file.
    /// `None` when the import is in a definition that is not in the chain:
    /// its name is not visible there.
    fn import_depth(&self, binding: &ImportBinding, chain: &[Id]) -> Option<usize> {
        match binding.owner {
            None => Some(chain.len()),
            Some(owner) => chain
                .iter()
                .position(|id| id.1 == owner)
                .filter(|depth| self.is_visible_scope(chain, *depth)),
        }
    }

    /// Tells if a bare name in `chain` can be a name of the scope at `depth`.
    /// Only the body of a Python class sees the names that the body binds,
    /// not the functions in the class.
    fn is_visible_scope(&self, chain: &[Id], depth: usize) -> bool {
        let id = chain[depth];
        depth == 0 || self.family(id.0) != Family::Python || !is_container(self.symbol(id))
    }

    /// The definitions whose local names a bare name in `chain` sees, from
    /// the nearest one. `None` is the file.
    fn visible_owners<'c>(
        &'c self,
        chain: &'c [Id],
    ) -> impl Iterator<Item = Option<usize>> + use<'c, 'a> {
        let depths = (0..chain.len()).filter(|depth| self.is_visible_scope(chain, *depth));
        depths.map(|depth| Some(chain[depth].1)).chain([None])
    }

    /// The place of an import for a reference at the byte `at` in `chain`: the
    /// depth of `import_depth` and the size of the block that contains the
    /// import. The nearest import has the smallest place. `None` when the
    /// name of the import is not visible at the byte, as after its block.
    fn import_place(
        &self,
        binding: &ImportBinding,
        chain: &[Id],
        at: usize,
    ) -> Option<(usize, usize)> {
        let size = match &binding.block {
            Some(block) => block.contains(&at).then(|| block.len())?,
            None => usize::MAX,
        };
        Some((self.import_depth(binding, chain)?, size))
    }

    /// The import of `name` that a reference at the byte `at` in `chain` sees:
    /// the one in the nearest definition and block, and the first one there.
    fn import_in_scope(
        &self,
        file: usize,
        name: &str,
        chain: &[Id],
        at: usize,
    ) -> Option<&'a ImportBinding> {
        let positions = self.imports_by_local[file].get(name)?;
        if positions.len() >= LOCAL_BLOCKS_MINIMUM {
            let imports = &self.files[file].imports;
            return self.visible_owners(chain).find_map(|owner| {
                let scope = self.import_scopes[file].get(&(name, owner))?;
                if let Some(blocks) = &scope.blocks {
                    let rank = blocks.nearest(Some(at))?;
                    return Some(&imports[scope.positions[rank]]);
                }
                scope
                    .positions
                    .iter()
                    .map(|&position| &imports[position])
                    .filter(|binding| {
                        binding
                            .block
                            .as_ref()
                            .is_none_or(|block| block.contains(&at))
                    })
                    .min_by_key(|binding| binding.block.as_ref().map_or(usize::MAX, |b| b.len()))
            });
        }
        self.imports_named(file, name)
            .filter_map(|binding| Some((self.import_place(binding, chain, at)?, binding)))
            .min_by_key(|(place, _)| *place)
            .map(|(_, binding)| binding)
    }

    fn symbol(&self, id: Id) -> &'a Symbol {
        &self.files[id.0].symbols[id.1]
    }

    fn facts(&self, id: Id) -> &'a LinkFacts {
        &self.files[id.0].link_facts[id.1]
    }

    fn family(&self, file: usize) -> Family {
        family(self.files[file].language)
    }

    /// The symbols with this name in one file. The symbols of a name are in
    /// the order of the files, thus a binary search finds the file.
    fn named_in(&self, name: &str, file: usize) -> impl Iterator<Item = Id> + use<'_, 'a> {
        let all = self.by_name.get(name).map_or(&[][..], Vec::as_slice);
        let start = all.partition_point(|id| id.0 < file);
        let end = all.partition_point(|id| id.0 <= file);
        all[start..end].iter().copied()
    }

    /// The symbols with this name in the language family of `file`.
    fn named(&self, name: &str, file: usize) -> impl Iterator<Item = Id> + use<'_, 'a> {
        let family = self.family(file);
        self.by_name
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(move |id| self.family(id.0) == family)
    }

    fn is_type(&self, id: Id) -> bool {
        is_container(self.symbol(id)) || self.facts(id).defined_type
    }

    /// The rule that `packages_of_files` applies to each pair of files.
    #[cfg(test)]
    fn same_package(&self, left: usize, right: usize) -> bool {
        let (left_file, right_file) = (&self.files[left], &self.files[right]);
        match self.family(left) {
            // Only a test file sees the test files of its package, and an
            // external test package `name_test` is a different package.
            Family::Go => {
                let is_test = |path: &str| path.ends_with("_test.go");
                directory(&left_file.file) == directory(&right_file.file)
                    && (is_test(&left_file.file) || !is_test(&right_file.file))
                    && left_file.modules.first() == right_file.modules.first()
            }
            Family::Java | Family::CSharp | Family::Php => left_file
                .modules
                .iter()
                .any(|module| right_file.modules.contains(module)),
            _ => false,
        }
    }

    /// The files of a certain import target.
    fn target_files(&self, binding: &ImportBinding) -> Vec<usize> {
        let paths: &[String] = match &binding.target_file {
            ImportTarget::Resolved(path) => std::slice::from_ref(path),
            ImportTarget::Package(paths) => paths,
            _ => &[],
        };
        paths
            .iter()
            .filter_map(|path| self.by_file.get(path.as_str()).copied())
            .collect()
    }

    /// The files of the value that the local name of the import holds. Python
    /// `import a.b` binds the name `a`, and `a` is the package.
    fn named_files(&self, binding: &ImportBinding) -> Vec<usize> {
        let targets = self.target_files(binding);
        let Some((package, rest)) = binding.module_path.split_once('.') else {
            return targets;
        };
        if self
            .by_file
            .get(binding.file.as_str())
            .map(|file| self.family(*file))
            != Some(Family::Python)
            || binding.kind != ImportKind::Module
            || binding.imported_name.as_deref() != Some(package)
        {
            return targets;
        }
        let module = format!("/{}", rest.replace('.', "/"));
        targets
            .into_iter()
            .filter_map(|target| {
                let path = self.files[target].file.as_str();
                let path = path.strip_suffix(".pyi").or(path.strip_suffix(".py"))?;
                let path = path.strip_suffix("/__init__").unwrap_or(path);
                let package = path.strip_suffix(module.as_str())?;
                ["py", "pyi"].iter().find_map(|extension| {
                    let init = format!("{package}/__init__.{extension}");
                    self.by_file.get(init.as_str()).copied()
                })
            })
            .collect()
    }

    /// The files that `file` loads or imports with a wildcard, and the files
    /// that those files load.
    fn visible_files(&self, file: usize) -> Arc<Vec<usize>> {
        if let Some(found) = self.visible_cache.read().get(&file) {
            return Arc::clone(found);
        }
        let found = Arc::new(self.files_through_loads(file));
        kept(&self.visible_cache, file, found)
    }

    /// The files of the same package as `file`, with `file`.
    #[cfg(test)]
    fn package_files(&self, file: usize) -> Arc<Vec<usize>> {
        Arc::clone(&self.packages().files[file])
    }

    /// Whether `other` is a file of the package of `file`.
    fn in_package(&self, file: usize, other: usize) -> bool {
        self.packages().files[file].binary_search(&other).is_ok()
    }

    /// The types and the top-level symbols `name` of the files of the package
    /// of `file`, in the order of the files and of the symbols, without a look
    /// at each file.
    fn package_named(&self, file: usize, name: &str) -> Vec<Id> {
        let packages = self.packages();
        let in_package = |id: &&Id| self.in_package(file, id.0);
        let group = match packages.groups[file].as_slice() {
            [] => return Vec::new(),
            [group] => *group,
            // A file with many namespaces does not read each of its groups:
            // the cost is the number of definitions of the name.
            _ => {
                let all = self.by_name.get(name).into_iter().flatten();
                let listed = |id: &&Id| self.is_top_level(**id) || self.is_type(**id);
                return all.filter(in_package).filter(listed).copied().collect();
            }
        };
        let mut found: Vec<Id> = packages
            .named
            .get(&(group, name))
            .into_iter()
            .flatten()
            .copied()
            .collect();
        let length = found.len();
        found.extend(
            packages
                .spread
                .get(name)
                .into_iter()
                .flatten()
                .filter(in_package),
        );
        if found.len() > length {
            found.sort_unstable();
        }
        found
    }

    fn packages(&self) -> &Packages<'a> {
        self.packages.get_or_init(|| self.packages_of_files())
    }

    /// For each file, the files `other` for which `same_package(file, other)`
    /// is true, in the order of the files. The files of one directory (Go) or
    /// of one package name (Java, C#, PHP) are a group, and the files of one
    /// group share one list. Thus the cost is linear in the number of files.
    fn packages_of_files(&self) -> Packages<'a> {
        // A Go package is a directory and a package clause. The files that
        // are not tests are one group, and the package of a test file is a
        // second group with the test files too.
        type GoKey<'k> = (&'k str, Option<&'k str>, bool);
        let mut by_go_key: HashMap<GoKey<'a>, usize> = HashMap::new();
        let mut by_module: HashMap<&str, usize> = HashMap::new();
        let mut members: Vec<Vec<usize>> = Vec::new();
        let new_group = |members: &mut Vec<Vec<usize>>| {
            members.push(Vec::new());
            members.len() - 1
        };
        let is_test = |path: &str| path.ends_with("_test.go");
        let mut go_groups = Vec::with_capacity(self.files.len());
        let mut module_groups: Vec<Vec<usize>> = Vec::with_capacity(self.files.len());
        for (file, facts) in self.files.iter().enumerate() {
            let key = |with_tests: bool| -> GoKey<'a> {
                (
                    directory(&facts.file),
                    facts.modules.first().map(String::as_str),
                    with_tests,
                )
            };
            let without_tests = *by_go_key
                .entry(key(false))
                .or_insert_with(|| new_group(&mut members));
            let with_tests = *by_go_key
                .entry(key(true))
                .or_insert_with(|| new_group(&mut members));
            members[with_tests].push(file);
            if !is_test(&facts.file) {
                members[without_tests].push(file);
            }
            go_groups.push(if is_test(&facts.file) {
                with_tests
            } else {
                without_tests
            });
            let mut groups: Vec<usize> = facts
                .modules
                .iter()
                .map(|module| {
                    *by_module
                        .entry(module.as_str())
                        .or_insert_with(|| new_group(&mut members))
                })
                .collect();
            groups.sort_unstable();
            groups.dedup();
            for group in &groups {
                members[*group].push(file);
            }
            module_groups.push(groups);
        }
        let mut named: HashMap<(usize, &'a str), Vec<Id>> = HashMap::new();
        for (group, files) in members.iter().enumerate() {
            for file in files {
                if module_groups[*file].len() > 1 && module_groups[*file].contains(&group) {
                    continue;
                }
                for (position, symbol) in self.package_symbols(*file) {
                    named
                        .entry((group, symbol.name.as_str()))
                        .or_default()
                        .push((*file, position));
                }
            }
        }
        let mut spread: HashMap<&'a str, Vec<Id>> = HashMap::new();
        for (file, groups) in module_groups.iter().enumerate() {
            if groups.len() > 1 {
                for (position, symbol) in self.package_symbols(file) {
                    spread
                        .entry(symbol.name.as_str())
                        .or_default()
                        .push((file, position));
                }
            }
        }
        let shared: Vec<Arc<Vec<usize>>> = members.into_iter().map(Arc::new).collect();
        let empty = Arc::new(Vec::new());
        let (files, groups) = (0..self.files.len())
            .map(|file| match self.family(file) {
                Family::Go => {
                    let group = go_groups[file];
                    (Arc::clone(&shared[group]), vec![group])
                }
                Family::Java | Family::CSharp | Family::Php => match module_groups[file].as_slice()
                {
                    [] => (Arc::clone(&empty), Vec::new()),
                    [group] => (Arc::clone(&shared[*group]), vec![*group]),
                    groups => {
                        let mut files: Vec<usize> = groups
                            .iter()
                            .flat_map(|group| shared[*group].iter().copied())
                            .collect();
                        files.sort_unstable();
                        files.dedup();
                        (Arc::new(files), groups.to_vec())
                    }
                },
                _ => (Arc::clone(&empty), Vec::new()),
            })
            .unzip();
        Packages {
            files,
            groups,
            named,
            spread,
        }
    }

    /// The types and the top-level symbols of a file, with their positions.
    fn package_symbols(&self, file: usize) -> impl Iterator<Item = (usize, &'a Symbol)> + '_ {
        let symbols = self.files[file].symbols.iter().enumerate();
        symbols.filter(move |(position, _)| {
            self.is_top_level((file, *position)) || self.is_type((file, *position))
        })
    }

    fn files_through_loads(&self, file: usize) -> Vec<usize> {
        let mut seen = BTreeSet::from([file]);
        let mut queue = vec![file];
        let mut first = true;
        while let Some(current) = queue.pop() {
            for binding in &self.files[current].imports {
                let follows = match binding.kind {
                    ImportKind::Load => true,
                    ImportKind::Wildcard | ImportKind::ReExportWildcard => first,
                    _ => false,
                };
                if !follows {
                    continue;
                }
                for target in self.target_files(binding) {
                    if seen.insert(target) && binding.kind == ImportKind::Load {
                        queue.push(target);
                    }
                }
            }
            first = false;
        }
        seen.remove(&file);
        seen.into_iter().collect()
    }

    /// Whether a file of the package of `file` defines `name` at the top
    /// level. The search reads the definitions of the name, not the files of
    /// the package.
    fn has_package_top_level(&self, name: &str, file: usize) -> bool {
        self.package_named(file, name)
            .into_iter()
            .any(|id| self.is_top_level(id))
    }

    /// The definitions `name` of `files` that are not in a type or a function.
    /// `files` is in ascending order. The search reads the shorter list, the
    /// files or the definitions with the name.
    fn top_level(&self, name: &str, files: &[usize]) -> Vec<Id> {
        let all = self
            .top_level_by_name
            .get(name)
            .map_or(&[][..], Vec::as_slice);
        if all.len() < files.len() {
            let in_files = |id: &&Id| files.binary_search(&id.0).is_ok();
            return all.iter().filter(in_files).copied().collect();
        }
        files
            .iter()
            .flat_map(|file| {
                let positions = self.at_place(*file, name, Place::TopLevel);
                positions.iter().map(|position| (*file, *position))
            })
            .collect()
    }

    /// The positions of the symbols `name` of `file` that have the place, in
    /// source order.
    fn at_place(&self, file: usize, name: &str, place: Place) -> &[usize] {
        self.by_place[file].matching(|key| (key.0, key.1).cmp(&(name, place)))
    }

    /// The symbols `name` of `file` that a definition of `chain` for which
    /// `scope` is true contains, in source order.
    fn named_in_scopes(
        &self,
        file: usize,
        name: &str,
        chain: &[Id],
        scope: impl Fn(&Symbol) -> bool,
    ) -> Vec<Id> {
        let (keys, positions) = self.by_place[file].range(|key| match key.1 {
            Place::In(_) => key.0.cmp(name),
            _ => key.0.cmp(name).then(std::cmp::Ordering::Less),
        });
        let mut found: Vec<Id> = Vec::new();
        // A definition is after the definition that contains it, thus the
        // search for each scope starts where the search before it ended.
        let (mut end, mut before) = (keys.len(), usize::MAX);
        for id in chain.iter().take_while(|_| !keys.is_empty()) {
            if id.1 > before {
                end = keys.len();
            }
            before = id.1;
            let place = Place::In(id.1);
            let mut step = 1;
            while step < end && keys[end - step].1 > place {
                step *= 2;
            }
            let low = end.saturating_sub(step);
            end = low + keys[low..end].partition_point(|key| key.1 <= place);
            let first = keys[..end]
                .iter()
                .rposition(|key| key.1 != place)
                .map_or(0, |last| last + 1);
            if first < end && scope(self.symbol(*id)) {
                found.extend(
                    positions[first..end]
                        .iter()
                        .map(|position| (file, *position)),
                );
            }
        }
        found.sort_unstable();
        found
    }

    fn is_top_level(&self, id: Id) -> bool {
        self.symbol(id).container.is_none() && self.facts(id).parent.is_none()
    }

    /// The definitions that the name `name` of a file gives: its own
    /// definition, or the definitions that its re-exports give.
    fn exported(&self, file: usize, name: &str) -> Arc<Vec<Id>> {
        Arc::new(
            self.export_entry(file, name)
                .map(|found| found.to_vec())
                .unwrap_or_default(),
        )
    }

    /// The types that a name can refer to in `file`. The first rule that
    /// finds a type gives the result.
    fn types(&self, name: &str, qualifier: Option<&str>, file: usize) -> Arc<Vec<Id>> {
        let query = (file, name.to_string(), qualifier.map(str::to_string));
        if let Some(found) = self.types_cache.read().get(&query) {
            return Arc::clone(found);
        }
        let found = match (self.family(file), qualifier) {
            (Family::Php, None) => self.php_types_named(name, file),
            (Family::Php, Some(qualifier)) => {
                let path = format!("{}\\{name}", qualifier.trim_end_matches('\\'));
                self.php_types_named(&path, file)
            }
            _ => self.types_of_query(name, qualifier, file),
        };
        kept(&self.types_cache, query, found)
    }

    fn types_of_query(&self, name: &str, qualifier: Option<&str>, file: usize) -> Arc<Vec<Id>> {
        // Two imports of one file can give one type. It is one type.
        let shared = |mut found: Vec<Id>| {
            found.sort_unstable();
            found.dedup();
            Arc::new(found)
        };
        // Each part of a C# partial type stands for the full type.
        let partial = self.family(file) == Family::CSharp && !self.partials().first.is_empty();
        let shared = |mut found: Vec<Id>| {
            if partial && found.len() > 1 {
                let first = |id: &Id| self.partials().first.get(id).copied();
                found = found.iter().map(|id| first(id).unwrap_or(*id)).collect();
            }
            shared(found)
        };
        let near = self.types_near(name, qualifier, file);
        let Some(path) = qualifier.map(segments).filter(|path| !path.is_empty()) else {
            return match near {
                Some(near) => shared(near),
                None if partial => shared(self.types_named(name, file).to_vec()),
                None => self.types_named(name, file),
            };
        };
        // In these languages a qualifier that is not an import and that no
        // type of the repository has names a type outside the repository,
        // also when a type of the repository has the name.
        let strict = matches!(
            self.family(file),
            Family::Ruby | Family::Python | Family::Ecma
        ) && !self.is_import_qualifier(qualifier.unwrap_or_default(), file);
        if strict {
            // The search by name prefers the types of this file, of its
            // package, and of the files that it imports. When none of these
            // has the qualifier, the qualifier selects from all the types
            // with the name.
            let mut found = near.unwrap_or_default();
            found.retain(|id| self.is_within(*id, &path));
            return match found.is_empty() {
                true => self.types_in(name, &path, file),
                false => shared(found),
            };
        }
        let found = near.unwrap_or_else(|| self.types_named(name, file).to_vec());
        shared(self.types_with_qualifier(found, name, qualifier.unwrap_or_default(), &path, file))
    }

    /// The names of the scopes of a definition. A scope can have a name with
    /// more than one segment.
    fn containers(&self, id: Id) -> Vec<&'a str> {
        let path = self.facts(id).container_path.names();
        path.into_iter().flat_map(segments).collect()
    }

    /// The scopes of a type end with the names of `path`, or its file declares
    /// the package `path`.
    fn is_within(&self, id: Id, path: &[&str]) -> bool {
        let modules = &self.files[id.0].modules;
        let declared = modules.iter().any(|module| segments(module) == path);
        declared || self.containers(id).ends_with(path)
    }

    /// All the types `name` for which `is_within` is true. All files share the
    /// list.
    fn types_in(&self, name: &str, path: &[&str], file: usize) -> Arc<Vec<Id>> {
        let key = (
            self.family(file),
            path.iter().map(|segment| segment.to_string()).collect(),
            name.to_string(),
        );
        if let Some(found) = self.types_in_cache.read().get(&key) {
            return Arc::clone(found);
        }
        let types = self.types_named(name, file);
        let within = types.iter().filter(|id| self.is_within(**id, path));
        let found = Arc::new(within.copied().collect());
        kept(&self.types_in_cache, key, found)
    }

    /// All the types `name` of the language family of `file`. All files share
    /// the list.
    fn types_named(&self, name: &str, file: usize) -> Arc<Vec<Id>> {
        let Some((name, _)) = self.by_name.get_key_value(name) else {
            return Arc::default();
        };
        let key = (self.family(file), *name);
        if let Some(found) = self.types_anywhere.read().get(&key) {
            return Arc::clone(found);
        }
        let types = self.named(name, file).filter(|id| self.is_type(*id));
        let found = Arc::new(types.collect());
        kept(&self.types_anywhere, key, found)
    }

    /// The types of `found` that the qualifier selects.
    fn types_with_qualifier(
        &self,
        mut found: Vec<Id>,
        name: &str,
        qualifier: &str,
        path: &[&str],
        file: usize,
    ) -> Vec<Id> {
        let containers = |id: &Id| self.containers(*id);
        // In these languages the syntax gives the complete namespace of a
        // type. A qualifier that is not an import and that does not end the
        // namespace of a type names a different type, also when the
        // repository has only one type with the name.
        let complete_namespaces =
            matches!(self.family(file), Family::Java | Family::CSharp | Family::C);
        if complete_namespaces && !self.is_import_qualifier(qualifier, file) {
            found.retain(|id| {
                let declared = self.files[id.0].modules.iter().any(|module| {
                    let mut namespace = segments(module);
                    namespace.extend(containers(id));
                    namespace.ends_with(path)
                });
                declared || containers(id).ends_with(path)
            });
            return found;
        }
        // A Rust qualifier names a module. Evidence in the repository must
        // show that the module has the type, also when only one type has the name.
        if self.family(file) == Family::Rust && !self.is_import_qualifier(qualifier, file) {
            if let Some(modules) = self.rust_inline_path(file, path) {
                let mut own = self.rust_inline_items(file, modules, name);
                own.retain(|id| self.is_type(*id));
                if !own.is_empty() {
                    return own;
                }
            }
            let relative: Vec<&str> = path
                .iter()
                .copied()
                .skip_while(|segment| ["crate", "self", "super"].contains(segment))
                .collect();
            // The module file defines the type, or it exports the type again.
            let exported: Vec<Id> = self.files[file]
                .path_targets
                .get(&path.join("::"))
                .and_then(|module| self.by_file.get(module.as_str()))
                .map(|module| self.exported(*module, name).to_vec())
                .unwrap_or_default();
            // `pub use inner::Original as Public` exports a type whose name
            // is not the name of the path.
            found.extend(exported.iter().copied().filter(|id| self.is_type(*id)));
            found.retain(|id| {
                (!relative.is_empty() && containers(id).ends_with(&relative))
                    || exported.contains(id)
            });
            return found;
        }
        // The qualifier selects the types whose containers have the names
        // of the qualifier, or whose file declares the package that the
        // qualifier names.
        let within = |id: &Id| self.is_within(*id, path);
        if found.len() > 1 && found.iter().any(within) {
            found.retain(within);
        }
        found
    }

    /// Tells if the last name of `qualifier` is the local name of an import
    /// of `file`. Then the import selects the files of the type.
    fn is_import_qualifier(&self, qualifier: &str, file: usize) -> bool {
        let last = segments(qualifier).last().copied().unwrap_or(qualifier);
        self.imports_named(file, last).next().is_some()
            || self.python_module_import(qualifier, file).is_some()
    }

    /// The Python imports `import a.b` that give the module of the qualifier
    /// `a.b`. The import binds only the first name, `a`.
    fn python_module_import(&self, qualifier: &str, file: usize) -> Option<Vec<&'a ImportBinding>> {
        if self.family(file) != Family::Python {
            return None;
        }
        let first = segments(qualifier).first().copied()?;
        let bindings: Vec<&ImportBinding> = self
            .imports_named(file, first)
            .filter(|binding| binding.module_path == qualifier)
            .collect();
        (!bindings.is_empty()).then_some(bindings)
    }

    /// The types that a rule with better evidence than the name gives, as the
    /// types of the file. `None` when no rule applies, thus only the name is
    /// known.
    fn types_near(&self, name: &str, qualifier: Option<&str>, file: usize) -> Option<Vec<Id>> {
        let is_type = |id: &Id| self.is_type(*id);
        let in_files = |files: &[usize]| self.types_in_files(name, file, files);
        if let Some(qualifier) = qualifier {
            let last = segments(qualifier).last().copied().unwrap_or(qualifier);
            let mut bindings = self.imports_named(file, last).peekable();
            // A qualifier that is an import selects only the files of that
            // import. A file can export a type with a different name, as
            // `pub use inner::Original as Public`.
            if bindings.peek().is_some() {
                let imported: Vec<usize> = bindings
                    .flat_map(|binding| self.named_files(binding))
                    .collect();
                let mut found = in_files(&imported);
                for target in &imported {
                    found.extend(self.exported(*target, name).iter().copied().filter(is_type));
                }
                return Some(found);
            }
            if let Some(bindings) = self.python_module_import(qualifier, file) {
                let imported: Vec<usize> = bindings
                    .into_iter()
                    .flat_map(|binding| self.target_files(binding))
                    .collect();
                return Some(in_files(&imported));
            }
            // A Go qualifier of a type is always the name of an imported
            // package. The import of a package of the repository has the
            // name of its package clause, thus no import here names a
            // package of the repository.
            if self.family(file) == Family::Go {
                return Some(Vec::new());
            }
        }
        let found = in_files(&[file]);
        if !found.is_empty() {
            return Some(found);
        }
        self.types_outside(name, qualifier, file)
    }

    /// The types `name` of the language family of `file` that the files
    /// `files` define, in the order of the files.
    fn types_in_files(&self, name: &str, file: usize, files: &[usize]) -> Vec<Id> {
        // The search reads the shorter list, the files or the types.
        let all = self.by_name.get(name).map_or(0, Vec::len);
        if all < files.len() {
            let files: HashSet<usize> = files.iter().copied().collect();
            let types = self.types_named(name, file);
            return types
                .iter()
                .filter(|id| files.contains(&id.0))
                .copied()
                .collect();
        }
        let files: BTreeSet<usize> = files.iter().copied().collect();
        files
            .into_iter()
            .filter(|other| self.family(*other) == self.family(file))
            .flat_map(|other| self.named_in(name, other))
            .filter(|id| self.is_type(*id))
            .collect()
    }

    /// The types that `types_near` gives when it does not look at the types
    /// of the file.
    fn types_outside(&self, name: &str, qualifier: Option<&str>, file: usize) -> Option<Vec<Id>> {
        let is_type = |id: &Id| self.is_type(*id);
        let in_files = |files: &[usize]| self.types_in_files(name, file, files);
        let mut found = Vec::new();
        let mut outside = false;
        // An import of a name does not apply to a name with a qualifier.
        for binding in self
            .imports_named(file, name)
            .filter(|_| qualifier.is_none())
        {
            let imported = binding.imported_name.as_deref().unwrap_or(name);
            let targets = self.target_files(binding);
            outside |= targets.is_empty();
            for target in targets {
                found.extend(
                    self.exported(target, imported)
                        .to_vec()
                        .into_iter()
                        .filter(is_type),
                );
            }
        }
        // An import of this name from a file outside the repository owns the
        // name. A type of the repository with the same name is a different type.
        if !found.is_empty() || outside {
            return Some(found);
        }
        // An ECMAScript global is the global, unless the file imports or
        // declares the name. A module of the repository with a class `Set`
        // does not change the global `Set`.
        if self.family(file) == Family::Ecma && external::is_ecma_global(name) {
            return Some(Vec::new());
        }
        let found: Vec<Id> = self
            .package_named(file, name)
            .into_iter()
            .filter(|id| self.family(id.0) == self.family(file) && is_type(id))
            .collect();
        if !found.is_empty() {
            return Some(found);
        }
        let visible = self.visible_files(file);
        let found = in_files(&visible);
        if !found.is_empty() {
            return Some(found);
        }
        // A Rust module that a wildcard import names can export the type
        // again from a different module, as a prelude does.
        if self.family(file) == Family::Rust {
            let found: Vec<Id> = visible
                .iter()
                .flat_map(|module| self.exported(*module, name).to_vec())
                .filter(is_type)
                .collect();
            if !found.is_empty() {
                return Some(found);
            }
        }
        None
    }

    /// The container path that a member of the type `owner` has.
    fn member_path(&self, owner: Id) -> TypePath {
        self.type_paths.get(&owner).cloned().unwrap_or_else(|| {
            let container = &self.facts(owner).container_path;
            container.child(&self.symbol(owner).name)
        })
    }

    /// The Ruby modules that a type prepends, as a list for each name.
    fn prepended_types(&self, owner: Id) -> Vec<Arc<Vec<Id>>> {
        self.facts(owner)
            .prepends
            .iter()
            .map(|module| self.ruby_constant(owner, module, false))
            .collect()
    }

    /// Removes the candidates that a more specific candidate replaces:
    /// a trait implementation when the type has its own member, a declaration
    /// when a definition exists, and a different number of parameters.
    fn preferred(&self, mut found: Vec<Id>, arity: usize) -> Vec<Id> {
        let keep = |found: &mut Vec<Id>, test: &dyn Fn(&Id) -> bool| {
            if found.len() > 1 && found.iter().any(test) {
                found.retain(test);
            }
        };
        keep(&mut found, &|id| !self.facts(*id).trait_implementation);
        // A TypeScript overload signature has no body. The implementation with
        // the same name in the same container runs for each signature.
        let implemented: HashSet<_> = found
            .iter()
            .filter(|id| self.symbol(**id).body_range.is_some())
            .map(|id| {
                let facts = self.facts(*id);
                (id.0, self.symbol(*id).name.as_str(), &facts.container_path)
            })
            .collect();
        found.retain(|id| {
            let symbol = self.symbol(*id);
            symbol.body_range.is_some()
                || self.family(id.0) != Family::Ecma
                || !implemented.contains(&(
                    id.0,
                    symbol.name.as_str(),
                    &self.facts(*id).container_path,
                ))
        });
        // A definition replaces the declaration that it defines. A
        // declaration of a different overload stays.
        let defined = found.clone();
        found.retain(|id| {
            self.symbol(*id).body_range.is_some()
                || !defined.iter().any(|other| {
                    self.symbol(*other).body_range.is_some() && self.same_parameters(*id, *other)
                })
        });
        // Only a language with overloads selects by the number of arguments.
        let overloads = found.first().is_some_and(|id| {
            matches!(
                self.family(id.0),
                Family::Java | Family::CSharp | Family::C | Family::Ecma
            )
        });
        if overloads {
            keep(&mut found, &|id| self.accepts(*id, arity));
        }
        found
    }

    /// Tells if a call with `arity` arguments can call the function.
    fn accepts(&self, id: Id, arity: usize) -> bool {
        let Some((mut minimum, maximum)) = self.facts(id).arity else {
            return false;
        };
        if maximum.is_some_and(|maximum| arity > maximum) {
            return false;
        }
        // A C++ definition has no default values. Its declaration has them.
        if arity < minimum && self.family(id.0) == Family::C {
            let declared = self.default_arities().get(&self.parameter_key(id));
            minimum = declared.map_or(minimum, |declared| minimum.min(*declared));
        }
        arity >= minimum
    }

    /// The name, the container, and the parameters of a C++ function.
    fn parameter_key(&self, id: Id) -> ParameterKey<'a> {
        let facts = &self.files[id.0].link_facts[id.1];
        let types = facts.parameter_types.as_deref().unwrap_or_default();
        (&self.symbol(id).name, &facts.container_path, types)
    }

    /// The least number of arguments of each C++ function that a declaration
    /// with a default value declares.
    fn default_arities(&self) -> &HashMap<ParameterKey<'a>, usize> {
        self.default_arities.get_or_init(|| {
            let mut found = HashMap::new();
            for file in 0..self.files.len() {
                if self.files[file].language != Language::Cpp {
                    continue;
                }
                for position in 0..self.files[file].symbols.len() {
                    let id = (file, position);
                    let Some((minimum, maximum)) = self.facts(id).arity else {
                        continue;
                    };
                    if maximum != Some(minimum) {
                        let entry = found.entry(self.parameter_key(id)).or_insert(minimum);
                        *entry = minimum.min(*entry);
                    }
                }
            }
            found
        })
    }

    /// Tells if two definitions can have the same parameters. The types
    /// decide when both definitions have them. Otherwise the number of
    /// parameters decides. A definition with no known parameters can match.
    fn same_parameters(&self, left: Id, right: Id) -> bool {
        let (left, right) = (self.facts(left), self.facts(right));
        // `(void)` and `()` both declare no parameter.
        let parameters = |types: &Vec<String>| -> Vec<String> {
            match types.as_slice() {
                [only] if only == "void" => Vec::new(),
                _ => types.clone(),
            }
        };
        match (
            (&left.parameter_types, &right.parameter_types),
            (left.parameter_count, right.parameter_count),
        ) {
            ((Some(left), Some(right)), _) => parameters(left) == parameters(right),
            (_, (Some(left), Some(right))) => left == right,
            _ => true,
        }
    }

    fn parents(&self, owner: Id) -> Vec<Id> {
        let lists = self.parent_types(owner);
        lists
            .iter()
            .flat_map(|types| types.iter().copied())
            .collect()
    }

    /// The parent types, as a list for each name of a parent type.
    fn parent_types(&self, owner: Id) -> Vec<Arc<Vec<Id>>> {
        let supertypes = &self.symbol(owner).supertypes;
        if self.family(owner.0) == Family::Ruby {
            // `bases` has the superclass only when the class has one.
            let has_superclass = !self.facts(owner).bases.is_empty();
            return supertypes
                .iter()
                .enumerate()
                .map(|(index, parent)| {
                    if has_superclass && index == 0 {
                        self.ruby_superclass(owner)
                    } else {
                        self.ruby_constant(owner, parent, false)
                    }
                })
                .collect();
        }
        if self.family(owner.0) == Family::Rust {
            let traits = self.rust_traits().get(&owner).into_iter().flatten();
            return traits.map(|id| Arc::new(vec![*id])).collect();
        }
        if self.family(owner.0) == Family::Go {
            let named = |parent: &String| {
                let (qualifier, name) = split_type(parent);
                self.types(&name, qualifier.as_deref(), owner.0)
            };
            return supertypes.iter().map(named).collect();
        }
        let Some(first) = self.partials().first.get(&owner) else {
            return self.supertypes(owner);
        };
        if let Some(found) = self.partial_parents.read().get(first) {
            return found.clone();
        }
        // Each part can name the same parent type.
        let mut seen = HashSet::new();
        let found: Vec<Arc<Vec<Id>>> = self.partials().parts[first]
            .iter()
            .flat_map(|part| self.supertypes(*part))
            .filter(|types| seen.insert(Arc::clone(types)))
            .collect();
        kept(&self.partial_parents, *first, found)
    }

    /// The parts of a C# partial type, or the type itself.
    fn parts(&self, owner: Id) -> Vec<Id> {
        let partials = self.partials();
        let first = partials.first.get(&owner);
        first.map_or_else(|| vec![owner], |first| partials.parts[first].clone())
    }

    /// The types that the superclass of a Ruby class can be. The extractor
    /// puts the superclass first in the supertypes.
    fn ruby_superclass(&self, owner: Id) -> Arc<Vec<Id>> {
        if let Some(found) = self.ruby_superclasses.read().get(&owner) {
            return found.clone();
        }
        let found = self
            .symbol(owner)
            .supertypes
            .first()
            .map(|text| self.ruby_constant(owner, text, true))
            .unwrap_or_default();
        kept(&self.ruby_superclasses, owner, found)
    }

    /// The traits of the repository that each Rust type implements. The type
    /// has the methods that these traits define with a body.
    fn rust_traits(&self) -> &HashMap<Id, Vec<Id>> {
        self.rust_traits.get_or_init(|| {
            let mut found: HashMap<Id, Vec<Id>> = HashMap::new();
            let mut seen: HashSet<(Id, Id)> = HashSet::new();
            for (file, facts) in self.files.iter().enumerate() {
                for (name, implemented) in &facts.implementations {
                    let one = |text: &str| {
                        let (qualifier, name) = split_type(text);
                        match self.types(&name, qualifier.as_deref(), file).as_slice() {
                            [only] => Some(*only),
                            _ => None,
                        }
                    };
                    let implemented =
                        one(implemented).filter(|id| self.symbol(*id).kind == SymbolKind::Trait);
                    if let (Some(implemented), Some(owner)) = (implemented, one(name)) {
                        if seen.insert((owner, implemented)) {
                            found.entry(owner).or_default().push(implemented);
                        }
                    }
                }
            }
            found
        })
    }

    /// The C# partial types with two or more parts. The parts of one type are
    /// in one project, and they have the same namespace, containing types,
    /// name, and number of type parameters.
    fn partials(&self) -> &Partials {
        self.partials.get_or_init(|| {
            let mut groups: BTreeMap<_, Vec<Id>> = BTreeMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                if !facts.link_facts.iter().any(|link| link.partial) {
                    continue;
                }
                for (position, link) in facts.link_facts.iter().enumerate() {
                    if link.partial {
                        let namespace = facts.file_namespace.as_deref();
                        let scope = super::extract::csharp_scope(namespace, &link.container_path);
                        let name = facts.symbols[position].name.as_str();
                        let count = link.type_parameters.len();
                        let key = (&facts.csharp_project, scope, name, count);
                        groups.entry(key).or_default().push((file, position));
                    }
                }
            }
            let mut found = Partials::default();
            for parts in groups.into_values().filter(|parts| parts.len() > 1) {
                found
                    .first
                    .extend(parts.iter().map(|part| (*part, parts[0])));
                found.parts.insert(parts[0], parts);
            }
            found
        })
    }

    /// The types that the Ruby constant `text` names in the body of the type
    /// `owner`, or just before the body when `outside` is true, as Ruby reads
    /// a superclass. Ruby searches the modules that enclose the code, the
    /// innermost first, and then the top level. A constant `A::B` that no
    /// type of the repository has as its path names a type outside the
    /// repository, also when a type of the repository has the name `B`.
    fn ruby_constant(&self, owner: Id, text: &str, outside: bool) -> Arc<Vec<Id>> {
        let path = segments(text);
        let Some((name, qualifier)) = path.split_last() else {
            return Arc::default();
        };
        let by_path = self.ruby_constants();
        let at = |scope: TypePath| {
            let mut full = scope;
            full.extend(&path);
            by_path.get(&full).cloned()
        };
        // Without a type of the name, no scope has the constant.
        let is_known = !self.types_named(name, owner.0).is_empty();
        if is_known && !text.starts_with("::") {
            let mut current = if outside {
                self.facts(owner).parent.map(|position| (owner.0, position))
            } else {
                Some(owner)
            };
            while let Some(id) = current {
                if is_container(self.symbol(id)) {
                    if let Some(found) = at(self.member_path(id)) {
                        return found;
                    }
                }
                current = self.facts(id).parent.map(|position| (id.0, position));
            }
        }
        if let Some(found) = at(TypePath::default()) {
            return found;
        }
        // A constant of a parent type, or a module that the repository
        // opens only in a form this search does not see.
        if qualifier.is_empty() {
            // A core class that no enclosing module has is the core class.
            if external::is_ruby_core_class(name) {
                return Arc::default();
            }
            return self.types(name, None, owner.0);
        }
        self.types_below(name, qualifier, owner.0)
    }

    /// All the Ruby types `name` whose scopes end with the names of `path`.
    fn types_below(&self, name: &str, path: &[&str], file: usize) -> Arc<Vec<Id>> {
        let types = self.types_named(name, file);
        let below = |id: &&Id| self.facts(**id).container_path.ends_with(path);
        if types.iter().all(|id| below(&id)) {
            return types;
        }
        Arc::new(types.iter().filter(below).copied().collect())
    }

    fn ruby_constants(&self) -> &HashMap<TypePath, Arc<Vec<Id>>> {
        self.ruby_constants.get_or_init(|| {
            let mut by_path: HashMap<TypePath, Vec<Id>> = HashMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                if self.family(file) != Family::Ruby {
                    continue;
                }
                for position in 0..facts.symbols.len() {
                    let id = (file, position);
                    if self.is_type(id) {
                        by_path.entry(self.member_path(id)).or_default().push(id);
                    }
                }
            }
            by_path
                .into_iter()
                .map(|(path, types)| (path, Arc::new(types)))
                .collect()
        })
    }

    /// The types that a Ruby constant names at a call in `chain`, as
    /// `ruby_constant` finds them from the innermost type or module that
    /// encloses the call. `None` when the code is not Ruby or no type or
    /// module encloses the call.
    fn ruby_constant_at(&self, file: usize, chain: &[Id], text: &str) -> Option<Arc<Vec<Id>>> {
        if self.family(file) != Family::Ruby {
            return None;
        }
        let scope = chain
            .iter()
            .copied()
            .find(|id| is_container(self.symbol(*id)))?;
        Some(self.ruby_constant(scope, text, false))
    }

    /// The repository types that open the Ruby core class that the constant
    /// `text` names at a call in `chain` again, as a script opens `Thread`
    /// to add a method. Empty when no file opens the class again. `None`
    /// when the code is not Ruby, `text` is not a core class, a singleton
    /// class rebinds it, or a type of the repository with the name hides the
    /// core class at the call.
    fn ruby_core_types(&self, file: usize, chain: &[Id], text: &str) -> Option<Arc<Vec<Id>>> {
        let class = text.strip_prefix("::").unwrap_or(text);
        // `class << File` can give the core class a method that is not a
        // symbol of `File`, and the old search reads that.
        if self.family(file) != Family::Ruby
            || !external::is_ruby_core_class(class)
            || class.contains("::")
            || self.is_rebound(file, class)
        {
            return None;
        }
        let top_level = |id: &Id| self.member_path(*id).is(&[class]);
        let types = match self.ruby_constant_at(file, chain, text) {
            Some(types) => types,
            None => Arc::new(
                self.named(class, file)
                    .filter(|id| is_container(self.symbol(*id)) && top_level(id))
                    .collect(),
            ),
        };
        types.iter().all(top_level).then_some(types)
    }

    /// The members that the repository adds to the Ruby core classes, by the
    /// name of the class and their own name.
    fn ruby_core_members(&self) -> &HashMap<(&'a str, &'a str), Vec<Id>> {
        self.ruby_core_members.get_or_init(|| {
            let mut members: HashMap<(&str, &str), Vec<Id>> = HashMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                if self.family(file) != Family::Ruby {
                    continue;
                }
                for (position, symbol) in facts.symbols.iter().enumerate() {
                    let path = &facts.link_facts[position].container_path;
                    let class = symbol
                        .container
                        .as_deref()
                        .filter(|class| external::is_ruby_core_class(class) && path.is(&[*class]));
                    if let Some(class) = class {
                        members
                            .entry((class, symbol.name.as_str()))
                            .or_default()
                            .push((file, position));
                    }
                }
            }
            members
        })
    }

    /// A call of a method of a Ruby core class. `new` calls the `initialize`
    /// that the repository defines for the class, else the core one. Another
    /// method is a method that the repository adds to the class, as a file
    /// that opens the class or its singleton class again adds it, else a
    /// core method. `None` when `ruby_core_types` gives none.
    fn ruby_core_call(
        &self,
        file: usize,
        chain: &[Id],
        text: &str,
        name: &str,
        arity: usize,
    ) -> Option<Outcome> {
        self.ruby_core_types(file, chain, text)?;
        let class = text.strip_prefix("::").unwrap_or(text);
        let method = if name == "new" { "initialize" } else { name };
        let found: Vec<Id> = self
            .ruby_core_members()
            .get(&(class, method))
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| name != "new" || self.symbol(*id).kind == SymbolKind::Constructor)
            .collect();
        Some(
            Outcome::of(Basis::QualifiedPath, self.preferred(found, arity))
                .unwrap_or_else(|| Outcome::none(Status::External)),
        )
    }

    /// The definitions that contain a definition, from the nearest one.
    fn chain(&self, file: usize, owner: Option<usize>) -> Vec<Id> {
        let mut chain = Vec::new();
        let mut current = owner;
        while let Some(position) = current {
            chain.push((file, position));
            current = self.files[file].link_facts[position].parent;
        }
        chain
    }

    /// The type whose member contains the reference.
    fn enclosing_type(&self, chain: &[Id]) -> Option<Id> {
        let first = chain.first()?;
        if is_container(self.symbol(*first)) {
            return Some(*first);
        }
        // The type of a definition that gives no type itself is the type of
        // its parent, thus each definition is read one time.
        // Stop at the first answer, cached or direct. Searching the whole
        // chain for a cached ancestor first is quadratic in nested modules.
        let mut found = None;
        let mut passed = chain;
        for (index, id) in chain.iter().enumerate() {
            if let Some(known) = self.enclosing_types.read().get(id).copied() {
                if index == 0 {
                    return known;
                }
                found = known;
                passed = &chain[..index];
                break;
            }
            if let Some(owner) = self.own_enclosing_type(*id) {
                found = Some(owner);
                passed = &chain[..=index];
                break;
            }
        }
        let mut types = self.enclosing_types.write();
        types.extend(passed.iter().map(|id| (*id, found)));
        found
    }

    /// Tells if a method exists when the body of its class runs the reference
    /// at the byte `start`. Ruby runs the body from the start, thus a name in
    /// `alias` is not a method that a later `def` gives.
    fn is_defined(&self, method: Id, file: usize, reference: &Reference, start: usize) -> bool {
        self.family(file) != Family::Ruby
            || reference.via_closure
            || method.0 != file
            || self.symbol(method).range.start_byte < start
    }

    /// The type around a nested type, or around the function that contains a
    /// local type.
    fn outer_type(&self, owner: Id) -> Option<Id> {
        let mut parent = self.facts(owner).parent;
        while let Some(position) = parent {
            let id = (owner.0, position);
            if let Some(found) = self.enclosing_type(&[id]) {
                return Some(found);
            }
            parent = self.facts(id).parent;
        }
        None
    }

    /// Tells if a parent class of the type, or of one of its parent classes,
    /// is not in the repository.
    fn has_external_base(&self, owner: Id) -> bool {
        let partials = self.partials();
        let first = |id: Id| partials.first.get(&id).copied().unwrap_or(id);
        // The type from which the search came to each type.
        let mut from: HashMap<Id, Option<Id>> = HashMap::from([(first(owner), None)]);
        let mut pending = vec![first(owner)];
        while let Some(id) = pending.pop() {
            let known = self.external_bases.read().get(&id).copied();
            let mut external = known == Some(true);
            let own = [id];
            let parts = match (known, partials.parts.get(&id)) {
                (Some(_), _) => &[],
                (None, Some(parts)) => parts.as_slice(),
                (None, None) => &own,
            };
            for part in parts {
                let texts = &self.symbol(*part).supertypes;
                let lists = self.supertypes(*part);
                for base in &self.facts(*part).bases {
                    let named = texts.iter().position(|text| split_type(text).1 == *base);
                    let found = named
                        .and_then(|position| lists.get(position).cloned())
                        .unwrap_or_else(|| self.types(base, None, part.0));
                    external |= found.is_empty();
                    for parent in found.iter().map(|parent| first(*parent)) {
                        from.entry(parent).or_insert_with(|| {
                            pending.push(parent);
                            Some(id)
                        });
                    }
                }
            }
            if external {
                let mut bases = self.external_bases.write();
                let mut current = Some(id);
                while let Some(id) = current {
                    bases.insert(id, true);
                    current = from[&id];
                }
                return true;
            }
        }
        let mut bases = self.external_bases.write();
        bases.extend(from.into_keys().map(|id| (id, false)));
        false
    }

    /// The type that `enclosing_type` gives for the definition without its parents.
    fn own_enclosing_type(&self, id: Id) -> Option<Id> {
        let symbol = self.symbol(id);
        if is_container(symbol) {
            return Some(id);
        }
        let container = symbol.container.as_ref()?;
        if self.facts(id).blanket_implementation {
            return None;
        }
        let parent = self.facts(id).parent.map(|position| (id.0, position));
        if let Some(parent) = parent.filter(|parent| is_container(self.symbol(*parent))) {
            if self.symbol(parent).name == *container {
                return Some(parent);
            }
            // A Rust `impl` block is not a symbol. The parent of its method is
            // the module that has the `impl` block, and the type is in that
            // module.
            if self.symbol(parent).kind != SymbolKind::Module {
                return Some(parent);
            }
            let owned: Vec<Id> = self
                .at_place(id.0, container, Place::In(parent.1))
                .iter()
                .map(|position| (id.0, *position))
                .filter(|owner| is_container(self.symbol(*owner)))
                .collect();
            if let [only] = owned.as_slice() {
                return Some(*only);
            }
        }
        match self.types(container, None, id.0).as_slice() {
            [only] => Some(*only),
            _ => None,
        }
    }

    /// The local names `name` of `file`, in source order.
    fn locals_named(&self, file: usize, name: &str) -> impl Iterator<Item = &'a Local> + '_ {
        let locals = &self.files[file].locals;
        self.locals_by_name[file]
            .matching(|key| (*key).cmp(name))
            .iter()
            .map(move |position| &locals[*position])
    }

    /// The references of `file` that start at `start` and end at or before
    /// `end`, in the order of the end byte and then in source order.
    fn references_within(&self, file: usize, start: usize, end: usize) -> &[usize] {
        self.references_by_span[file].between(&(start, 0), &(start, end))
    }

    /// The first reference in source order that has exactly the bytes
    /// `start` to `end`.
    fn reference_spanning(&self, file: usize, start: usize, end: usize) -> Option<usize> {
        self.references_by_span[file]
            .matching(|key| key.cmp(&(start, end)))
            .first()
            .copied()
    }

    /// The local name `name` that a reference at the byte `at` sees. When two
    /// names of one owner have the name, the one in the nearest block that
    /// contains `at` hides the others.
    fn local(&self, chain: &[Id], file: usize, name: &str, at: Option<usize>) -> Option<&'a Local> {
        self.locals_named(file, name).next()?;
        for owner in self.visible_owners(chain) {
            if let Some(blocks) = self.local_blocks[file].get(&(name, owner)) {
                match blocks.nearest(at) {
                    Some(rank) => {
                        let position = self.local_positions(file, owner, name)[rank];
                        return Some(&self.files[file].locals[position]);
                    }
                    None => continue,
                }
            }
            let found = self
                .locals_of(file, owner, name)
                .filter(|local| {
                    at.is_none_or(|at| local.block.as_ref().is_none_or(|block| block.contains(&at)))
                })
                .min_by_key(|local| local.block.as_ref().map_or(usize::MAX, |block| block.len()));
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// The local names `name` that the definition `owner` of `file` binds, in source order.
    fn locals_of(
        &self,
        file: usize,
        owner: Option<usize>,
        name: &str,
    ) -> impl Iterator<Item = &'a Local> + '_ {
        let locals = &self.files[file].locals;
        self.local_positions(file, owner, name)
            .iter()
            .map(move |position| &locals[*position])
    }

    /// The positions of the local names `name` that the definition `owner` of `file` binds,
    /// in source order.
    fn local_positions(&self, file: usize, owner: Option<usize>, name: &str) -> &[usize] {
        self.locals_by_owner[file].matching(|key| (key.0, key.1).cmp(&(name, owner)))
    }

    /// Tells if a definition of `chain` binds the local name `name` so that a
    /// bare name at the byte `start` is that local name. The name is not in
    /// scope in its own first value or before it, and a name of a block is
    /// not in scope after the block.
    fn is_local_value(&self, chain: &[Id], file: usize, name: &str, start: usize) -> bool {
        self.binds_value(self.visible_owners(chain), file, name, start)
    }

    /// The rule of `is_local_value` for the definitions `owners`.
    fn binds_value(
        &self,
        mut owners: impl Iterator<Item = Option<usize>>,
        file: usize,
        name: &str,
        start: usize,
    ) -> bool {
        self.locals_named(file, name).next().is_some()
            && owners.any(|owner| {
                if let Some(blocks) = self.local_blocks[file].get(&(name, owner)) {
                    return match owner {
                        Some(_) => blocks.has_binding_in_scope(start),
                        None => blocks.has_block_in_scope(start),
                    };
                }
                self.locals_of(file, owner, name).any(|local| {
                    // A name of the file itself is a local value only in its
                    // block, as the parameter of a function value is.
                    local.name.scope_start().is_none_or(|value| value < start)
                        && match &local.block {
                            Some(block) => block.contains(&start),
                            None => owner.is_some(),
                        }
                })
            })
    }

    /// The methods with this name in the language family. The rules offer
    /// them when the type of a receiver is not known.
    fn methods_by_name(&self, name: &str, file: usize) -> Vec<Id> {
        self.named(name, file)
            .filter(|id| is_callable(self.symbol(*id)) && self.symbol(*id).container.is_some())
            .collect()
    }

    fn has_method(&self, name: &str, file: usize) -> bool {
        self.named(name, file)
            .any(|id| is_callable(self.symbol(id)) && self.symbol(id).container.is_some())
    }

    /// The types of the value of a local name. `None` means that the syntax
    /// does not give a type.
    fn local_types(&self, local: &Local, file: usize, depth: usize) -> Option<Vec<Id>> {
        let element = local.name.element;
        if let Some(type_name) = &local.name.type_name {
            let (_, name) = split_type(type_name);
            // The declared type of a loop variable is the type of the element.
            if !name.is_empty() && !["var", "auto", "let", "_"].contains(&name.as_str()) {
                let at = self.byte_of(local, file);
                return Some(self.declared_types(type_name, file, at, false));
            }
        }
        if depth > 4 {
            return None;
        }
        if local.name.entered {
            return self.entered_types(local, file, depth);
        }
        // Only a call that is the full value gives the type of the value. In
        // `Type().field`, the call of `Type` is a part of the value.
        let value = local.name.value.as_ref()?;
        // A Ruby name without arguments is a call or a local name.
        let is_name = |name: &str| {
            self.family(file) == Family::Ruby
                && local
                    .value_path
                    .as_ref()
                    .is_some_and(|path| path.len() == 1)
                && self.is_local_value(&self.chain(file, local.owner), file, name, value.start)
        };
        let position = self
            .reference_spanning(file, value.start, value.end)
            .filter(|position| !is_name(&self.files[file].references[*position].name));
        if let Some(position) = position {
            let index = local.name.result_index;
            return self.result_types_of(file, position, depth, element, index);
        }
        let path = local.value_path.as_ref()?;
        let chain = self.chain(file, local.owner);
        self.path_types(
            file,
            &chain,
            path,
            element,
            local.name.value_start(),
            depth + 1,
        )
    }

    /// The types of `name` in Python `with value as name`: the declared result
    /// of `__enter__` of the value, or of `__aenter__` in `async with`.
    fn entered_types(&self, local: &Local, file: usize, depth: usize) -> Option<Vec<Id>> {
        let value = Local {
            name: LocalName {
                entered: false,
                ..local.name.clone()
            },
            ..local.clone()
        };
        let types = self.local_types(&value, file, depth)?;
        let [owner] = types.as_slice() else {
            return None;
        };
        let mut methods = self.members(*owner, "__enter__", 0);
        methods.extend(self.members(*owner, "__aenter__", 0));
        let [method] = methods.as_slice() else {
            return None;
        };
        let declared = self.facts(*method).return_type.as_deref()?;
        match split_type(required_type(declared)).1.as_str() {
            "Self" => Some(types),
            _ => Some(self.types_of_text(declared, method.0, false)),
        }
    }

    /// The types that the text of a declared type names in `file`. A slice,
    /// an array, or a list gives the type of its elements when `element` is
    /// set, and no type when it is not set.
    fn types_of_text(&self, text: &str, file: usize, element: bool) -> Vec<Id> {
        let text = required_type(text);
        let text = match (element_type(text), element) {
            (Some(inner), true) if element_type(inner).is_none() => required_type(inner),
            (None, false) => text,
            // A name can be an alias of a collection type, as Go
            // `type byName []*Item` is.
            (None, true) => {
                let (_, name) = split_type(text);
                let aliases: Vec<Id> = self
                    .named(&name, file)
                    .filter(|id| {
                        self.symbol(*id).kind == SymbolKind::TypeAlias
                            && (id.0 == file || self.in_package(file, id.0))
                    })
                    .collect();
                let [alias] = aliases.as_slice() else {
                    return Vec::new();
                };
                return match self.facts(*alias).return_type.as_deref() {
                    Some(aliased) if element_type(aliased).is_some() => {
                        self.types_of_text(aliased, alias.0, true)
                    }
                    _ => Vec::new(),
                };
            }
            _ => return Vec::new(),
        };
        // A union of two or more types does not tell which type the value has.
        if is_union(text) {
            return Vec::new();
        }
        let (qualifier, name) = split_type(text);
        if name.is_empty() {
            return Vec::new();
        }
        if self.family(file) == Family::Php {
            return self.types(text.trim(), None, file).to_vec();
        }
        self.types(&name, qualifier.as_deref(), file).to_vec()
    }

    /// The declared type of the field `name` of the object, in a language
    /// where a method names a field of its object without `this`.
    fn own_field(&self, file: usize, chain: &[Id], name: &str) -> Option<(&'a str, usize)> {
        if !matches!(self.family(file), Family::Java | Family::CSharp | Family::C) {
            return None;
        }
        let owner = self.enclosing_type(chain)?;
        self.field_text(owner, name)
    }

    /// The types of a chain of member accesses: a local name or the object
    /// of the method, and then one field for each next name. `None` means
    /// that one name of the chain has no declared type.
    fn path_types(
        &self,
        file: usize,
        chain: &[Id],
        path: &[String],
        element: bool,
        at: Option<usize>,
        depth: usize,
    ) -> Option<Vec<Id>> {
        if depth > 4 {
            return None;
        }
        let (root, fields) = path.split_first()?;
        let mut owners: Vec<Id> = if SELF_WORDS.contains(&root.as_str()) {
            self.enclosing_type(chain).into_iter().collect()
        } else if self.is_ruby_instance_variable(file, root) {
            if element && fields.is_empty() {
                return None;
            }
            self.ruby_instance_variable_types(chain, root, depth)?
        } else if let Some(local) = self.local(chain, file, root, at) {
            if fields.is_empty() && element {
                let declared = local.name.type_name.as_deref()?;
                let at = self.byte_of(local, file);
                return Some(self.declared_types(declared, file, at, true));
            }
            let place = bindings::Use {
                owner: chain.first().map(|id| id.1),
                at,
            };
            self.types_at(local, file, place, depth + 1)?
        } else {
            let (text, text_file) = self.own_field(file, chain, root)?;
            self.types_of_text(text, text_file, element && fields.is_empty())
        };
        for (position, field) in fields.iter().enumerate() {
            let [owner] = owners.as_slice() else {
                return None;
            };
            let (text, text_file) = self.field_text(*owner, field)?;
            let last = position + 1 == fields.len();
            owners = self.types_of_text(text, text_file, element && last);
        }
        Some(owners)
    }

    /// Tells if the last name of a chain of member accesses is a field with a
    /// pointer type.
    fn ends_in_pointer(
        &self,
        file: usize,
        chain: &[Id],
        path: &[String],
        at: Option<usize>,
        depth: usize,
    ) -> bool {
        let Some((last, before)) = path.split_last().filter(|(_, before)| !before.is_empty())
        else {
            return false;
        };
        let owners = self.path_types(file, chain, before, false, at, depth + 1);
        let Some([owner]) = owners.as_deref() else {
            return false;
        };
        self.field_text(*owner, last)
            .is_some_and(|(declared, _)| declared.contains('*'))
    }

    /// The types of the value that a call gives. `None` means that the syntax
    /// does not give a type: the call has no one callee, or the callee has no
    /// declared result type.
    fn result_types(&self, file: usize, position: usize, depth: usize) -> Option<Vec<Id>> {
        self.result_types_of(file, position, depth, false, None)
    }

    /// The types that the receiver of a Ruby `Type.new` call names.
    fn ruby_new_receiver_types(
        &self,
        file: usize,
        reference: &Reference,
        owner: Option<usize>,
    ) -> Option<Vec<Id>> {
        if self.family(file) != Family::Ruby || reference.name != "new" {
            return None;
        }
        let text = match (&reference.qualifier, &reference.receiver) {
            (Some(qualifier), _) => qualifier.as_str(),
            (None, Some(Receiver::Name(name))) => name.as_str(),
            _ => return None,
        };
        let chain = self.chain(file, owner);
        let types = self
            .ruby_core_types(file, &chain, text)
            .or_else(|| self.ruby_constant_at(file, &chain, text));
        if let Some(types) = types {
            return (!types.is_empty()).then(|| types.to_vec());
        }
        let path = segments(text);
        let (last, before) = path.split_last()?;
        let before = (!before.is_empty()).then(|| before.join("."));
        let types = self.types(last, before.as_deref(), file);
        (!types.is_empty()).then(|| types.to_vec())
    }

    /// The types of one result of a call, or of the elements of that result.
    /// `index` selects one result of a call that gives two or more results.
    fn result_types_of(
        &self,
        file: usize,
        position: usize,
        depth: usize,
        element: bool,
        index: Option<usize>,
    ) -> Option<Vec<Id>> {
        let facts = &self.files[file];
        let reference = &facts.references[position];
        let whole = !element && index.is_none();
        if reference.kind == ReferenceKind::Construct {
            if !whole {
                return None;
            }
            let path = facts.reference_facts[position].path.as_ref();
            let path = path
                .filter(|_| self.family(file) == Family::Php)
                .or(reference.qualifier.as_ref());
            let types = self.types(&reference.name, path.map(String::as_str), file);
            return Some(types.to_vec());
        }
        if depth > 4 {
            return None;
        }
        // Ruby `self.class` gives the class of the object.
        if whole
            && self.family(file) == Family::Ruby
            && reference.name == "class"
            && reference.receiver == Some(Receiver::SelfValue)
        {
            let chain = self.chain(file, facts.reference_facts[position].owner);
            return Some(self.enclosing_type(&chain).into_iter().collect());
        }
        let outcome = self.resolve(file, position, depth + 1);
        // `Thread.new` calls the core `initialize`, and the object has the
        // methods that the repository adds to `Thread`.
        if whole && outcome.status == Status::External {
            let owner = facts.reference_facts[position].owner;
            return self.ruby_new_receiver_types(file, reference, owner);
        }
        let [callee] = outcome.candidates.as_slice() else {
            return None;
        };
        if outcome.status != Status::UniqueCandidate {
            return None;
        }
        let symbol = self.symbol(*callee);
        let own_type = || {
            let container = symbol.container.as_deref()?;
            if self.facts(*callee).blanket_implementation {
                return Some(Vec::new());
            }
            Some(self.types(container, None, callee.0).to_vec())
        };
        if symbol.kind == SymbolKind::Constructor || is_container(symbol) {
            if !whole {
                return None;
            }
            // Ruby `Type.new` gives an object of `Type`, also when
            // `initialize` comes from a parent type or from a module.
            let owner = facts.reference_facts[position].owner;
            if let Some(types) = self.ruby_new_receiver_types(file, reference, owner) {
                return Some(types);
            }
            return if is_container(symbol) {
                Some(vec![*callee])
            } else {
                own_type()
            };
        }
        let declared = self.facts(*callee).return_type.as_deref()?;
        // A type parameter of a TypeScript function is not a type of the
        // repository. Only an argument that is a class gives its value.
        let result_name = required_type(declared);
        if self.family(callee.0) == Family::Ecma
            && self
                .facts(*callee)
                .type_parameters
                .iter()
                .any(|parameter| parameter == result_name)
        {
            if !whole {
                return None;
            }
            let site = &facts.reference_facts[position];
            return self.class_of_constructor_argument(file, site, *callee, result_name);
        }
        let mut declared = one_result(declared, index)?;
        // Rust `call()?` gives the value of a `Result` or of an `Option`.
        // The other ways to get the value give no type.
        if self.family(file) == Family::Rust {
            let wrapper = declared
                .strip_prefix("Result<")
                .or_else(|| declared.strip_prefix("Option<"))
                .and_then(|rest| rest.strip_suffix('>'));
            match (wrapper, facts.reference_facts[position].tried) {
                (Some(inside), true) => declared = split_list(inside).first().copied()?,
                (Some(_), false) => return None,
                (None, _) => {}
            }
        }
        let (_, name) = split_type(declared);
        if ["Self", "self", "static"].contains(&name.as_str()) {
            return if element { None } else { own_type() };
        }
        let at = symbol.name_range.start_byte;
        if let Some(parameter) = self.type_parameter(declared, callee.0, at, element) {
            let argument = self.receiver_type_argument(file, position, *callee, &parameter);
            return Some(argument.unwrap_or_default());
        }
        Some(self.types_of_text(declared, callee.0, element))
    }

    /// Tells if `name` is a type parameter at the byte `at` of the file. It
    /// then names no type of the repository.
    fn is_type_parameter(&self, file: usize, name: &str, at: usize) -> bool {
        let parameters = &self.files[file].members.type_parameters;
        parameters.hides(name.as_bytes(), at, at)
    }

    /// The type parameter that the text of a declared type names at the byte
    /// `at`. With `element`, the text gives a list, and the result is the type
    /// parameter that its elements have.
    fn type_parameter(&self, text: &str, file: usize, at: usize, element: bool) -> Option<String> {
        let text = required_type(text);
        let text = match element_type(text) {
            Some(inner) if element => required_type(inner),
            _ => text,
        };
        let (qualifier, name) = split_type(text);
        (qualifier.is_none() && self.is_type_parameter(file, &name, at)).then_some(name)
    }

    /// The result of `types_of_text` for a text at the byte `at`. A type
    /// parameter gives no type.
    fn declared_types(&self, text: &str, file: usize, at: usize, element: bool) -> Vec<Id> {
        match self.type_parameter(text, file, at, element) {
            Some(_) => Vec::new(),
            None => self.types_of_text(text, file, element),
        }
    }

    /// A byte of the definition that binds a local name. The type parameters
    /// of the definition are in scope there.
    fn byte_of(&self, local: &Local, file: usize) -> usize {
        match local.owner {
            Some(owner) => self.files[file].symbols[owner].name_range.start_byte,
            None => local.name.value_start().unwrap_or_default(),
        }
    }

    /// The type that replaces the type parameter `parameter` in the result of
    /// `callee`: the type argument at its place in the declared type of the
    /// receiver, as `Handle` in `Entry<Handle>`. `None` when the receiver is
    /// not a name with a declared type, or when that type is not the type that
    /// has the callee.
    fn receiver_type_argument(
        &self,
        file: usize,
        position: usize,
        callee: Id,
        parameter: &str,
    ) -> Option<Vec<Id>> {
        let place = self
            .facts(callee)
            .owner_parameters
            .iter()
            .position(|name| name == parameter)?;
        let site = &self.files[file].reference_facts[position];
        let Some(Receiver::Name(receiver)) = &self.files[file].references[position].receiver else {
            return None;
        };
        let chain = self.chain(file, site.owner);
        let local = self.local(&chain, file, receiver, Some(site.start_byte))?;
        let (owner, arguments) = type_arguments(local.name.type_name.as_deref()?)?;
        if Some(&owner) != self.symbol(callee).container.as_ref() {
            return None;
        }
        let at = self.byte_of(local, file);
        Some(self.declared_types(arguments.get(place)?, file, at, false))
    }

    /// The class that a call of a generic function gives, when the result
    /// type is the type parameter `parameter` and one parameter of the
    /// function is a constructor of `parameter`. The argument at that
    /// position must be the name of a class, as `Container.get(Service)` has.
    fn class_of_constructor_argument(
        &self,
        file: usize,
        site: &ReferenceFacts,
        callee: Id,
        parameter: &str,
    ) -> Option<Vec<Id>> {
        let position = self.constructor_position(callee, parameter)?;
        let Some(Argument::Name(argument)) = site.arguments.get(position) else {
            return None;
        };
        // A local value can hold a different class.
        let chain = self.chain(file, site.owner);
        if self
            .local(&chain, file, argument, Some(site.start_byte))
            .is_some()
        {
            return None;
        }
        let classes: Vec<Id> = self
            .types(argument, None, file)
            .iter()
            .copied()
            .filter(|id| self.symbol(*id).kind == SymbolKind::Class)
            .collect();
        (!classes.is_empty()).then_some(classes)
    }

    /// The type aliases that `name` names in `file`: a type alias of the file,
    /// else the type alias that an import of the name gives.
    fn type_aliases(&self, name: &str, file: usize) -> Vec<Id> {
        let is_alias = |id: &Id| self.symbol(*id).kind == SymbolKind::TypeAlias;
        let own: Vec<Id> = self
            .top_level(name, &[file])
            .into_iter()
            .filter(is_alias)
            .collect();
        if !own.is_empty() {
            return own;
        }
        self.imports_named(file, name)
            .flat_map(|binding| {
                let imported = binding.imported_name.as_deref().unwrap_or(name);
                self.target_files(binding)
                    .into_iter()
                    .flat_map(move |target| self.exported(target, imported).to_vec())
            })
            .filter(is_alias)
            .collect()
    }

    /// The one position of a parameter of `callee` whose type constructs the
    /// type parameter `parameter`. Each call of one function asks for the
    /// same position, thus the cache keeps it.
    fn constructor_position(&self, callee: Id, parameter: &str) -> Option<usize> {
        let key = (callee, parameter.to_string());
        if let Some(found) = self.constructor_position_cache.read().get(&key) {
            return *found;
        }
        let positions: Vec<usize> = self
            .facts(callee)
            .parameter_types
            .iter()
            .flatten()
            .enumerate()
            .filter(|(_, text)| self.constructs(text, parameter, callee.0, 0))
            .map(|(position, _)| position)
            .collect();
        let found = match positions.as_slice() {
            [position] => Some(*position),
            _ => None,
        };
        self.constructor_position_cache.write().insert(key, found);
        found
    }

    /// Tells if the type alias `alias` constructs its type parameter at the
    /// position `at`. A union can name one alias many times, and aliases can
    /// form layers, thus the cache keeps each result. The depth is part of
    /// the key, because the limit of the depth changes the result.
    fn alias_constructs(&self, alias: Id, at: usize, depth: usize) -> bool {
        let key = (alias, at, depth);
        if let Some(found) = self.alias_constructs_cache.read().get(&key) {
            return *found;
        }
        let facts = self.facts(alias);
        let found = match (facts.return_type.as_deref(), facts.type_parameters.get(at)) {
            (Some(aliased), Some(inner)) => self.constructs(aliased, inner, alias.0, depth),
            _ => false,
        };
        self.alias_constructs_cache.write().insert(key, found);
        found
    }

    /// Tells if the declared type `text` in `file` is a constructor of the
    /// type parameter `parameter`: `new (...) => T`, `abstract new (...) => T`,
    /// a type alias of a constructor, or a union of these.
    fn constructs(&self, text: &str, parameter: &str, file: usize, depth: usize) -> bool {
        if depth > 4 {
            return false;
        }
        let text: String = required_type(text).split_whitespace().collect();
        let parts = top_level_union(&text);
        !parts.is_empty()
            && parts.iter().all(|part| {
                let part = part.strip_prefix("abstract").unwrap_or(part);
                if let Some(rest) = part.strip_prefix("new") {
                    return constructor_result(rest) == Some(parameter);
                }
                // An alias with type arguments, as `ServiceIdentifier<T>`.
                let Some((alias, arguments)) =
                    part.strip_suffix('>').and_then(|part| part.split_once('<'))
                else {
                    return false;
                };
                let arguments = split_list(arguments);
                let at: Vec<usize> = arguments
                    .iter()
                    .enumerate()
                    .filter(|(_, argument)| **argument == parameter)
                    .map(|(position, _)| position)
                    .collect();
                let [at] = at.as_slice() else {
                    return false;
                };
                let aliases = self.type_aliases(alias, file);
                let [alias] = aliases.as_slice() else {
                    return false;
                };
                self.alias_constructs(*alias, *at, depth + 1)
            })
    }

    /// The members with the name `name` of the types, when they are `cfg`
    /// twins, or an empty list. Two Rust items of one name under different
    /// `cfg` attributes, as `#[cfg(unix)] mod a` and `#[cfg(windows)] mod a`,
    /// are one item.
    ///
    /// The members of one type include the members of each type of the file
    /// with its kind, name, and path. Thus a search for each type costs the
    /// square of the number of the types. `members` reads only the kind, the
    /// name, the path, the parent types, and the prepended modules of a type,
    /// and a search in a different file finds types with one name and one
    /// path together. Thus the function searches once for each group of types
    /// with the same values, and each later call of one path reads the result.
    fn twin_members(&self, types: &[Id], name: &str, arity: usize) -> Arc<Vec<Id>> {
        let query = (types.to_vec(), name.to_string(), arity);
        if let Some(found) = self.twin_members_cache.read().get(&query) {
            return found.clone();
        }
        let mut groups = HashSet::new();
        let mut owners = Vec::new();
        for owner in types {
            let symbol = self.symbol(*owner);
            let facts = self.facts(*owner);
            let key = (
                symbol.kind,
                self.member_path(*owner),
                &symbol.supertypes,
                &facts.prepends,
            );
            if groups.insert(key) {
                owners.push(*owner);
            }
        }
        let mut members: Vec<Id> = owners
            .iter()
            .flat_map(|owner| self.members(*owner, name, arity))
            .collect();
        members.sort();
        members.dedup();
        if !self.are_condition_twins(&members) {
            members.clear();
        }
        let found = Arc::new(members);
        kept(&self.twin_members_cache, query, found)
    }

    fn on_types(
        &self,
        types: &[Id],
        name: &str,
        arity: usize,
        basis: Basis,
        file: usize,
    ) -> Outcome {
        // Ruby `Type.new` makes an object. It runs `initialize`.
        if let ([only], Family::Ruby, "new") = (types, self.family(file), name) {
            return Outcome::of(basis, self.constructors(*only, arity))
                .unwrap_or_else(|| Outcome::none(Status::Unresolved));
        }
        if types.is_empty() {
            return Outcome::none(Status::Unresolved);
        }
        // A Ruby core class that files of the repository open again has the
        // methods of the core and the methods that these files add.
        let core = |id: &Id| {
            let path = self.member_path(*id);
            path.len() == 1 && path.last().is_some_and(external::is_ruby_core_class)
        };
        if self.family(file) == Family::Ruby && name != "new" && types.iter().all(core) {
            let found: Vec<Id> = types
                .iter()
                .flat_map(|owner| self.members(*owner, name, arity))
                .collect();
            return Outcome::of(basis, found).unwrap_or_else(|| Outcome::none(Status::External));
        }
        // Each file that opens a Ruby class or module gives a symbol, and
        // all these symbols are one type.
        let path = self.member_path(types[0]);
        if self.family(file) == Family::Ruby
            && types.len() > 1
            && types.iter().all(|id| self.member_path(*id) == path)
        {
            let found: Vec<Id> = types
                .iter()
                .flat_map(|owner| match name {
                    "new" => self.constructors(*owner, arity),
                    _ => self.members(*owner, name, arity),
                })
                .collect();
            // `constructors` gives the type itself when the type has no
            // `initialize`. One symbol then stands for the type.
            let found = if name == "new" {
                let constructors: Vec<Id> =
                    found.into_iter().filter(|id| !types.contains(id)).collect();
                if constructors.is_empty() {
                    vec![types[0]]
                } else {
                    constructors
                }
            } else {
                found
            };
            return Outcome::of(basis, found).unwrap_or_else(|| Outcome::none(Status::Unresolved));
        }
        let dynamic = types.iter().any(|id| {
            matches!(
                self.symbol(*id).kind,
                SymbolKind::Interface | SymbolKind::Trait
            )
        });
        let one_rust_file =
            self.family(file) == Family::Rust && types.iter().all(|owner| owner.0 == types[0].0);
        if !dynamic && types.len() > 1 && one_rust_file {
            let twins = self.twin_members(types, name, arity);
            if !twins.is_empty() {
                return Outcome::offered(basis, twins.to_vec());
            }
        }
        if let ([interface], Family::Go) = (types, self.family(file)) {
            if self.symbol(*interface).kind == SymbolKind::Interface {
                let mut found = self.members(*interface, name, arity);
                if !found.is_empty() {
                    found.extend(self.implementations(*interface, name).iter().copied());
                    return Outcome::offered(Basis::Implementation, found);
                }
            }
        }
        if dynamic || types.len() > 1 {
            return Outcome::offered(Basis::NameOnly, self.methods_by_name(name, file));
        }
        let members = self.defined_members(types[0], name, arity, file);
        // A member without a body in each candidate is abstract. A subtype
        // gives the definition, and the syntax does not tell which subtype.
        // Ruby, Python, and Bash have no declaration without a definition: a
        // method with an empty body, as `def name; end`, is a definition.
        let declares = !matches!(
            self.family(types[0].0),
            Family::Ruby | Family::Python | Family::Bash
        );
        let is_abstract = |id: &Id| self.symbol(*id).body_range.is_none();
        if declares && !members.is_empty() && members.iter().all(is_abstract) {
            return Outcome::offered(Basis::NameOnly, self.methods_by_name(name, file));
        }
        Outcome::of(basis, members).unwrap_or_else(|| Outcome::none(Status::Unresolved))
    }

    /// The namespace that the C++ alias `alias` names at the call that starts
    /// at the byte `start`, in the enclosing definitions `chain`.
    ///
    /// The resolver does not model the C++ name lookup. An alias gives its
    /// namespace only when it is the only alias declaration with the name
    /// that is visible at the call, and no local name, parameter, or symbol
    /// with the name can be visible at the call. An alias that is declared
    /// after the call, or in a block that does not contain the call, is not
    /// visible.
    fn namespace_alias(
        &self,
        file: usize,
        chain: &[Id],
        alias: &str,
        start: usize,
    ) -> AliasLookup<'a> {
        // A variable with a range has a value or no type, or is a parameter.
        let is_alias = |local: &Local| {
            let name = &local.name;
            name.visible.is_some()
                && name.type_name.is_some()
                && name.value.is_none()
                && !name.is_parameter
        };
        let visible: Vec<&'a Local> = self
            .locals_named(file, alias)
            .filter(|local| is_alias(local))
            .filter(|local| {
                local
                    .name
                    .visible
                    .as_ref()
                    .is_some_and(|range| range.start < start && start < range.end)
            })
            .collect();
        let [declaration] = visible[..] else {
            return match visible.is_empty() {
                true => AliasLookup::None,
                false => AliasLookup::Uncertain,
            };
        };
        let owners: Vec<Option<usize>> = chain.iter().map(|id| Some(id.1)).chain([None]).collect();
        let other_local = self
            .locals_named(file, alias)
            .any(|local| !is_alias(local) && owners.contains(&local.owner));
        let files = self.visible_files(file);
        let other_symbol = self
            .named(alias, file)
            .any(|id| id.0 == file || files.contains(&id.0));
        match declaration.name.type_name.as_deref() {
            Some(namespace) if !other_local && !other_symbol => AliasLookup::Namespace(namespace),
            _ => AliasLookup::Uncertain,
        }
    }

    /// The names after `self` in the Rust path `path`, when each one is an
    /// inline module of the file. The path is given from the file.
    fn rust_inline_path<'p>(&self, file: usize, path: &'p [&'p str]) -> Option<&'p [&'p str]> {
        let (first, modules) = path.split_first()?;
        if *first != "self" || self.family(file) != Family::Rust {
            return None;
        }
        self.is_inline_module(file, modules).then_some(modules)
    }

    /// Tells if `path` names an inline module of the Rust file, or the file
    /// itself. The modules that contain the last module are the other names.
    fn is_inline_module(&self, file: usize, path: &[&str]) -> bool {
        let is_module = |id: Id| self.symbol(id).kind == SymbolKind::Module;
        let Some((last, above)) = path.split_last() else {
            return true;
        };
        self.named_in(last, file).any(|id| {
            let parent = |position: &usize| self.files[file].link_facts[*position].parent;
            is_module(id)
                && self.facts(id).container_path.is(above)
                && std::iter::successors(parent(&id.1), parent)
                    .all(|position| is_module((file, position)))
        })
    }

    /// The definitions `name` directly in the inline modules `modules` of the file.
    fn rust_inline_items(&self, file: usize, modules: &[&str], name: &str) -> Vec<Id> {
        self.named_in(name, file)
            .filter(|id| {
                let parent = self.facts(*id).parent;
                let in_module = parent
                    .is_none_or(|parent| self.symbol((file, parent)).kind == SymbolKind::Module);
                in_module && self.facts(*id).container_path.is(modules)
            })
            .collect()
    }

    /// The definitions `name` in the modules that a Rust path names inside
    /// the file of the binding, as `self::outer::name` and `outer::name` do.
    /// The path has no module of the file when the result is `None`.
    fn inline_module_items(&self, binding: &ImportBinding, name: &str) -> Option<Vec<Id>> {
        let file = *self.by_file.get(binding.file.as_str())?;
        if self.family(file) != Family::Rust {
            return None;
        }
        let mut path: Vec<&str> = binding.module_path.split("::").collect();
        if path.first() == Some(&"self") {
            path.remove(0);
        }
        if path.last() == Some(&name) {
            path.pop();
        }
        if path.is_empty() || !self.is_inline_module(file, &path) {
            return None;
        }
        Some(
            self.named_in(name, file)
                .filter(|id| {
                    id.0 == file
                        && self.facts(*id).container_path.is(&path)
                        && self.facts(*id).parent.is_some_and(|parent| {
                            self.symbol((file, parent)).kind == SymbolKind::Module
                        })
                })
                .collect(),
        )
    }

    fn imported(&self, file: usize, binding: &ImportBinding, name: &str, arity: usize) -> Outcome {
        self.imported_from(file, binding, &self.named_files(binding), name, arity)
    }

    /// The callee `name` of the files `targets` that the import gives.
    fn imported_from(
        &self,
        file: usize,
        binding: &ImportBinding,
        targets: &[usize],
        name: &str,
        arity: usize,
    ) -> Outcome {
        if targets.is_empty() {
            return Outcome::none(match binding.target_file {
                _ if self.is_patched_builtin(file, binding, name) => Status::Unresolved,
                ImportTarget::External => Status::External,
                ImportTarget::Ambiguous(_) => Status::Ambiguous,
                _ => Status::Unresolved,
            });
        }
        let aliased = binding.local_name != binding.imported_name;
        let basis = match binding.kind {
            ImportKind::Module => Basis::ImportedModule,
            _ if binding.names_module => Basis::ImportedModule,
            _ if aliased => Basis::ImportedAlias,
            _ => Basis::ImportedName,
        };
        let mut found: Vec<Id> = match self.inline_module_items(binding, name) {
            Some(inside) => inside,
            None => targets
                .iter()
                .flat_map(|target| self.exported(*target, name).to_vec())
                .collect(),
        };
        found.retain(|id| is_callable(self.symbol(*id)) || is_container(self.symbol(*id)));
        if found.is_empty() {
            // A static member, as Java `import static a.Type.member` gives.
            let path = segments(&binding.module_path);
            if let [.., owner, _] = path.as_slice() {
                found = targets
                    .iter()
                    .flat_map(|target| self.types(owner, None, *target).to_vec())
                    .flat_map(|owner| self.members(owner, name, arity))
                    .collect();
            }
        }
        Outcome::of(basis, self.preferred(found, arity))
            .unwrap_or_else(|| Outcome::none(Status::Unresolved))
    }

    /// Tells if `name` is a method of the standard `Arc` or `Rc` that a call
    /// on the wrapper finds before the methods of its content. Rust searches
    /// the methods of the wrapper first: its inherent methods, then the
    /// methods of the traits in scope. These methods do not call the method
    /// of the content with the same name.
    fn is_wrapper_method(&self, file: usize, chain: &[Id], name: &str) -> bool {
        // The traits of the Rust 2021 prelude: `AsRef`, `Clone`, `Into`,
        // `ToOwned`, and `TryInto`.
        const PRELUDE: [&str; 6] = [
            "as_ref",
            "clone",
            "clone_from",
            "into",
            "to_owned",
            "try_into",
        ];
        if PRELUDE.contains(&name) {
            return true;
        }
        let Some(index) = SCOPED_WRAPPER_TRAITS
            .iter()
            .position(|(method, ..)| *method == name)
        else {
            return false;
        };
        // A module does not get the imports of its parent, but `use super::*`
        // gives them.
        let scopes = self.module_scopes(file);
        let mut module = chain
            .iter()
            .find(|id| self.symbol(**id).kind == SymbolKind::Module)
            .map(|id| id.1);
        while let Some(position) = module {
            let Some((traits, wildcards)) = scopes.get(&module) else {
                return false;
            };
            if traits[index] {
                return true;
            }
            let parent = self.enclosing_module((file, position));
            let parent_path = match parent {
                Some(parent) => format!("self::{}", self.member_path((file, parent)).join("::")),
                None => "self".to_string(),
            };
            if !wildcards.contains(&parent_path) {
                return false;
            }
            module = parent;
        }
        scopes.get(&None).is_some_and(|(traits, _)| traits[index])
    }

    /// The nearest inline module that contains the symbol `id`, or `None`
    /// for the file.
    fn enclosing_module(&self, id: Id) -> Option<usize> {
        let mut current = self.facts(id).parent;
        while let Some(position) = current {
            if self.symbol((id.0, position)).kind == SymbolKind::Module {
                return Some(position);
            }
            current = self.files[id.0].link_facts[position].parent;
        }
        None
    }

    /// The imports of each module scope of `file`. The search goes through
    /// the imports and the modules in the order of their start, thus it costs
    /// the number of the imports and modules, and not their product.
    fn module_scopes(&self, file: usize) -> Arc<ModuleScopes> {
        if let Some(found) = self.module_scopes_cache.read().get(&file) {
            return Arc::clone(found);
        }
        let facts = &self.files[file];
        let mut modules: Vec<(usize, std::cmp::Reverse<usize>, usize)> = facts
            .symbols
            .iter()
            .enumerate()
            .filter(|(_, symbol)| symbol.kind == SymbolKind::Module)
            .map(|(position, symbol)| {
                (
                    symbol.range.start_byte,
                    std::cmp::Reverse(symbol.range.end_byte),
                    position,
                )
            })
            .collect();
        modules.sort();
        let mut imports: Vec<&ImportBinding> = facts.imports.iter().collect();
        imports.sort_by_key(|binding| binding.range.start_byte);
        let mut scopes = ModuleScopes::new();
        let mut open: Vec<(usize, usize)> = Vec::new();
        let mut next = 0;
        for binding in imports {
            let start = binding.range.start_byte;
            while let Some((module_start, std::cmp::Reverse(end), position)) = modules.get(next) {
                if *module_start > start {
                    break;
                }
                while open
                    .last()
                    .is_some_and(|(open_end, _)| open_end <= module_start)
                {
                    open.pop();
                }
                open.push((*end, *position));
                next += 1;
            }
            while open.last().is_some_and(|(open_end, _)| *open_end <= start) {
                open.pop();
            }
            let module = open.last().map(|(_, position)| *position);
            let scope = scopes.entry(module).or_default();
            let wildcard = matches!(
                binding.kind,
                ImportKind::Wildcard | ImportKind::ReExportWildcard
            );
            if wildcard
                && (binding.module_path == "self" || binding.module_path.starts_with("self::"))
            {
                scope.1.push(binding.module_path.clone());
            }
            for (index, (_, trait_name, paths)) in SCOPED_WRAPPER_TRAITS.iter().enumerate() {
                scope.0[index] |= paths.iter().any(|path| {
                    if wildcard {
                        binding.module_path == *path
                    } else {
                        binding.module_path == format!("{path}::{trait_name}")
                    }
                });
            }
        }
        let scopes = Arc::new(scopes);
        self.module_scopes_cache
            .write()
            .insert(file, Arc::clone(&scopes));
        scopes
    }

    /// The wrapper type of the `self` parameter of the nearest method in
    /// `chain`, as `Arc` for `self: &Arc<Self>`. A type of the repository
    /// with the name of the wrapper is a different type, thus it gives `None`.
    fn self_parameter_wrapper(&self, file: usize, chain: &[Id]) -> Option<&'static str> {
        let method = chain
            .iter()
            .take_while(|id| !is_container(self.symbol(**id)))
            .find(|id| self.symbol(**id).kind == SymbolKind::Method)?;
        let wrapper = self.facts(*method).self_wrapper?;
        self.types(wrapper, None, file)
            .is_empty()
            .then_some(wrapper)
    }

    /// The member of the enclosing type that a call on a local name gets
    /// when the first value of the name is the object in a wrapper, as Rust
    /// `let this = Arc::new(self);` gives. `Arc` and `Rc` give the methods of
    /// their content, but not the methods that they define themselves. A type
    /// of the repository with the name of the wrapper is a different type,
    /// thus it gives `None`. `self.clone()` gives the wrapper when the `self`
    /// parameter is in a wrapper, and else the object only when the `clone`
    /// of the type returns `Self`.
    fn on_wrapped_self(
        &self,
        local: &Local,
        file: usize,
        chain: &[Id],
        name: &str,
        arity: usize,
    ) -> Option<Outcome> {
        let wrapper = local.self_wrapper.as_deref()?;
        let owner = self.enclosing_type(chain)?;
        let wrapper = match wrapper {
            "" => self.self_parameter_wrapper(file, chain).unwrap_or_default(),
            _ if !self.types(wrapper, None, file).is_empty() => return None,
            _ => wrapper,
        };
        if !wrapper.is_empty() && self.is_wrapper_method(file, chain, name) {
            return Some(Outcome::none(Status::External));
        }
        if wrapper.is_empty() {
            let owner_name = self.symbol(owner).name.as_str();
            let clones = self.members(owner, "clone", 0);
            let other_type = clones.iter().any(|clone| {
                let returned = self
                    .facts(*clone)
                    .return_type
                    .as_deref()
                    .unwrap_or_default();
                let returned = returned.split('<').next().unwrap_or_default().trim();
                returned != "Self" && returned != owner_name
            });
            if other_type {
                return None;
            }
        }
        let members = self.members(owner, name, arity);
        Outcome::of(Basis::EnclosingType, members)
    }

    /// Tells if the candidates are the definitions of one item under
    /// different `cfg` conditions. A build has one of them, thus a call of
    /// the item is a call of each of them.
    fn are_condition_twins(&self, candidates: &[Id]) -> bool {
        let Some((file, _)) = candidates.first() else {
            return false;
        };
        let positions: Vec<usize> = candidates
            .iter()
            .filter(|id| id.0 == *file)
            .map(|id| id.1)
            .collect();
        positions.len() == candidates.len() && self.files[*file].are_condition_twins(&positions)
    }

    fn with_receiver(
        &self,
        file: usize,
        reference: &Reference,
        chain: &[Id],
        x: &str,
        at: usize,
        depth: usize,
    ) -> Outcome {
        let name = reference.name.as_str();
        let arity = reference.arity;
        // A function value that a local name holds. Only a member that runs
        // the function is a call of it.
        // A member of a type with the name is not the value of a local name.
        let closure = (!NON_INVOCATION_MEMBERS.contains(&name))
            .then(|| self.named_in_scopes(file, x, chain, |scope| !is_container(scope)))
            .into_iter()
            .flatten()
            .find(|id| is_callable(self.symbol(*id)) && self.symbol(*id).container.is_some());
        if let Some(closure) = closure {
            return Outcome::of(Basis::LexicalScope, vec![closure])
                .unwrap_or_else(|| Outcome::none(Status::Unresolved));
        }
        let binding = self.import_in_scope(file, x, chain, at);
        // `const a = require('b')` is an import and a local name of the same
        // scope. The import gives the files. A local name of a definition in
        // that scope hides the import.
        let local = self.local(chain, file, x, Some(at)).filter(|local| {
            let depth = binding.and_then(|binding| self.import_depth(binding, chain));
            let own = local
                .owner
                .and_then(|owner| chain.iter().position(|id| id.1 == owner));
            let own = own.unwrap_or(chain.len());
            let of_import = binding.is_some_and(|binding| {
                let range = &binding.range;
                let value = local.name.value_start();
                value.is_some_and(|at| (range.start_byte..range.end_byte).contains(&at))
            });
            depth.is_none_or(|depth| {
                own < depth || (own == depth && local.block.is_some() && !of_import)
            })
        });
        if let Some(local) = local {
            if let Some(outcome) = self.on_wrapped_self(local, file, chain, name, arity) {
                return outcome;
            }
            // The members of an object literal have the name of the variable in their key.
            let literal: Vec<Id> = self.literal_members[file]
                .get(&(x, name))
                .into_iter()
                .flatten()
                .map(|position| (file, *position))
                .collect();
            let is_literal = !self.is_bound_again(file, local);
            if let Some(outcome) = Outcome::of(Basis::LexicalScope, literal).filter(|_| is_literal)
            {
                return outcome;
            }
            if let Some(store) = self.store_of_local(local, file) {
                return self.store_member(store, name);
            }
            let place = bindings::Use {
                owner: chain.first().map(|id| id.1),
                at: Some(at),
            };
            return match self.on_local(local, reference, file, place, depth) {
                Some(outcome) => outcome,
                // The key of a loop over a slice or a map. Most keys have a
                // basic type, thus the name of the method is no evidence.
                None if local.name.element && local.name.value.is_none() => {
                    Outcome::none(Status::Unresolved)
                }
                None => Outcome::offered(Basis::NameOnly, self.methods_by_name(name, file)),
            };
        }
        if let Some(binding) = binding {
            // A default import of a module without a default export is the
            // object of the module, as a CommonJS module gives it.
            let object = binding.imported_name.as_deref() == Some("default")
                && !self.target_files(binding).iter().any(|target| {
                    self.files[*target]
                        .link_facts
                        .iter()
                        .any(|facts| facts.default_export)
                });
            let module = object
                || binding.kind == ImportKind::Module
                || binding.names_module
                || binding.imported_name.as_deref() == Some("*");
            if module || self.target_files(binding).is_empty() {
                return self.imported(file, binding, name, arity);
            }
            // The imported name can be a namespace that the module exports
            // again, as `export * as name from "./file"` gives.
            let imported = binding.imported_name.as_deref();
            let spaces: Vec<usize> = self
                .target_files(binding)
                .into_iter()
                .flat_map(|target| &self.files[target].imports)
                .filter(|inner| {
                    inner.local_name.as_deref() == imported
                        && (inner.names_module || inner.imported_name.as_deref() == Some("*"))
                })
                .flat_map(|inner| self.target_files(inner))
                .collect();
            if !spaces.is_empty() {
                let found: Vec<Id> = spaces
                    .iter()
                    .flat_map(|space| self.exported(*space, name).to_vec())
                    .collect();
                return Outcome::of(Basis::ImportedModule, self.preferred(found, arity))
                    .unwrap_or_else(|| Outcome::none(Status::Unresolved));
            }
            // The import can name a variable at the top level of the module, as
            // `export const container = new Container()` is. The declared type
            // or the first value of the variable gives its type.
            let imported = imported.unwrap_or(x);
            let variables: Vec<(usize, &Local)> = self
                .target_files(binding)
                .into_iter()
                .flat_map(|target| {
                    self.locals_of(target, None, imported)
                        .filter(|local| local.block.is_none())
                        .map(move |local| (target, local))
                })
                .collect();
            if let [(target, variable)] = variables.as_slice() {
                let place = bindings::Use {
                    owner: None,
                    at: None,
                };
                let types = self
                    .types_at(variable, *target, place, depth)
                    .filter(|types| !types.is_empty());
                if let Some(types) = types {
                    return self.on_types(&types, name, arity, Basis::ReceiverDeclaredType, file);
                }
            }
        }
        if let Some(outcome) = self.ruby_core_call(file, chain, x, name, arity) {
            return outcome;
        }
        let types = self
            .ruby_constant_at(file, chain, x)
            .unwrap_or_else(|| self.types(x, None, file));
        if types.is_empty() {
            return match self.own_field(file, chain, x) {
                Some((text, text_file)) => {
                    let types = self.types_of_text(text, text_file, false);
                    self.on_types(&types, name, arity, Basis::ReceiverDeclaredType, file)
                }
                None => Outcome::none(Status::Unresolved),
            };
        }
        self.on_types(&types, name, arity, Basis::QualifiedPath, file)
    }

    /// The callee of `Item::name()` when the Rust import names an item that is
    /// not a module and that the index does not have, as a type that a macro
    /// makes. The result is `None` for a module. A function of the module file
    /// is not a function of the item.
    fn unknown_rust_item(
        &self,
        file: usize,
        binding: &ImportBinding,
        name: &str,
        arity: usize,
    ) -> Option<Outcome> {
        let is_module = || {
            self.files[file]
                .path_targets
                .contains_key(&binding.module_path)
                || self.inline_module_items(binding, name).is_some()
        };
        if self.family(file) != Family::Rust || is_module() {
            return None;
        }
        // An `impl` block of the module file names the type.
        let item = binding.imported_name.as_deref()?;
        let of_item = |id: &Id| {
            let symbol = self.symbol(*id);
            is_callable(symbol)
                && symbol.container.as_deref() == Some(item)
                && self.at_place(id.0, name, Place::Outside).contains(&id.1)
        };
        let found: Vec<Id> = self
            .target_files(binding)
            .into_iter()
            .flat_map(|target| self.named_in(name, target))
            .filter(of_item)
            .collect();
        let found = self.preferred(found, arity);
        Some(
            Outcome::of(Basis::QualifiedPath, found)
                .unwrap_or_else(|| Outcome::none(Status::Unresolved)),
        )
    }

    fn with_qualifier(
        &self,
        file: usize,
        reference: &Reference,
        qualifier: &str,
        chain: &[Id],
        site: &ReferenceFacts,
    ) -> Outcome {
        let start = site.start_byte;
        let name = reference.name.as_str();
        // A C++ namespace alias can be the qualifier, or its first name.
        let mut expanded = None;
        if self.family(file) == Family::C {
            let (first, rest) = match qualifier.split_once("::") {
                Some((first, rest)) => (first, Some(rest)),
                None => (qualifier, None),
            };
            match self.namespace_alias(file, chain, first, start) {
                AliasLookup::None => {}
                AliasLookup::Namespace(namespace) => {
                    expanded = Some(match rest {
                        Some(rest) => format!("{namespace}::{rest}"),
                        None => namespace.to_string(),
                    });
                }
                AliasLookup::Uncertain => return Outcome::none(Status::Unresolved),
            }
        }
        let qualifier = expanded.as_deref().unwrap_or(qualifier);
        let path = segments(qualifier);
        // The path of `::a::b` is complete.
        if let (true, Some((last, before))) = (site.global, path.split_last()) {
            let names = path.iter();
            let full = names.fold(NamePath::default(), |full, name| full.child(name));
            let found = self.functions_of_namespace(&full, name);
            let found = self.definitions(found, file, reference.arity);
            if let Some(outcome) = Outcome::of(Basis::QualifiedPath, found) {
                return outcome;
            }
            let before = before.join(".");
            let before = (!before.is_empty()).then_some(before.as_str());
            let complete = |id: &Id| self.member_path(*id).is(&path);
            let near = self.types(last, before, file);
            let mut types: Vec<Id> = near.iter().copied().filter(complete).collect();
            if types.is_empty() {
                let all = self.types_named(last, file);
                types.extend(all.iter().copied().filter(complete));
            }
            return self.on_types(&types, name, reference.arity, Basis::QualifiedPath, file);
        }
        if self.family(file) == Family::C {
            let found = self.cpp_namespace_call(file, reference, chain, &path, start);
            if let Some(outcome) = found {
                return outcome;
            }
        }
        let facts = &self.files[file];
        // The nearest and then the first import whose local name is the
        // qualifier, or whose module path is the path, or whose local name is
        // the one name of the path.
        let named = |name: &str| self.imports_by_local[file].get(name);
        let binding = [
            named(qualifier),
            self.imports_by_path[file].get(&path),
            (path.len() == 1 && !php_names::is_absolute(qualifier))
                .then(|| named(path[0]))
                .flatten(),
        ]
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|position| {
            let place = self.import_place(&facts.imports[*position], chain, start)?;
            Some((place, *position))
        })
        .min()
        .map(|(_, position)| &facts.imports[position]);
        if let Some(binding) = binding {
            // The import can name a type, for example with an alias. Then
            // the call is a call of a member of that type.
            let imported = binding.imported_name.as_deref().unwrap_or(qualifier);
            let aliased: Vec<Id> = self
                .target_files(binding)
                .into_iter()
                .flat_map(|target| self.exported(target, imported).to_vec())
                .filter(|id| is_container(self.symbol(*id)))
                .collect();
            if !aliased.is_empty() {
                return self.on_types(&aliased, name, reference.arity, Basis::QualifiedPath, file);
            }
            if let Some(outcome) = self.unknown_rust_item(file, binding, name, reference.arity) {
                return outcome;
            }
            // The qualifier `a.b` is the module that `import a.b` loads.
            let targets = if binding.module_path == qualifier {
                self.target_files(binding)
            } else {
                self.named_files(binding)
            };
            let mut outcome = self.imported_from(file, binding, &targets, name, reference.arity);
            if outcome.status != Status::Unresolved || self.target_files(binding).is_empty() {
                outcome.basis = outcome.basis.map(|_| Basis::QualifiedPath);
                return outcome;
            }
        }
        if let Some(modules) = self.rust_inline_path(file, &path) {
            let found = self.rust_inline_items(file, modules, name);
            let callable =
                |id: &Id| is_callable(self.symbol(*id)) || is_container(self.symbol(*id));
            let found: Vec<Id> = found.into_iter().filter(callable).collect();
            let found = self.preferred(found, reference.arity);
            if let Some(outcome) = Outcome::of(Basis::QualifiedPath, found) {
                return outcome;
            }
            // The module can also have the name from an import.
            let import = self.imports_named(file, name).find(|binding| {
                let owner = binding.owner.map(|owner| self.member_path((file, owner)));
                match owner {
                    // The import of a block is not an item of the module.
                    _ if binding.block.is_some() => false,
                    None => modules.is_empty(),
                    Some(owner) => owner.is(modules),
                }
            });
            if let Some(binding) = import {
                let imported = binding.imported_name.as_deref().unwrap_or(name);
                return self.imported(file, binding, imported, reference.arity);
            }
        }
        // A Rust path that names a module file or a crate comes before a type
        // with the last name of the path. A module in a file of a different
        // crate can have the name of a crate, and it is not the target.
        if let Some(target) = facts.path_targets.get(qualifier) {
            let found: Vec<Id> = self
                .by_file
                .get(target.as_str())
                .into_iter()
                .flat_map(|target| self.exported(*target, name).to_vec())
                .filter(|id| is_callable(self.symbol(*id)) || is_container(self.symbol(*id)))
                .collect();
            return Outcome::of(Basis::QualifiedPath, self.preferred(found, reference.arity))
                .unwrap_or_else(|| Outcome::none(Status::Unresolved));
        }
        if let Some(last) = path.last() {
            let before = (path.len() > 1).then(|| path[..path.len() - 1].join("."));
            if let Some(outcome) =
                self.ruby_core_call(file, chain, qualifier, name, reference.arity)
            {
                return outcome;
            }
            let types = match self.ruby_constant_at(file, chain, qualifier) {
                Some(types) => types,
                None if self.family(file) == Family::Php => self.types(qualifier, None, file),
                None => self.types(last, before.as_deref(), file),
            };
            if !types.is_empty() {
                return self.on_types(&types, name, reference.arity, Basis::QualifiedPath, file);
            }
        }
        // A Rust file declares no package, thus no file can match the path.
        if self.family(file) == Family::Rust {
            return Outcome::none(Status::Unresolved);
        }
        let modules = match self.family(file) {
            Family::Php => self.php_namespace_files(qualifier, file),
            family => self
                .files_by_module()
                .get(&(family, path))
                .cloned()
                .unwrap_or_default(),
        };
        let found = self.preferred(self.top_level(name, &modules), reference.arity);
        Outcome::of(Basis::QualifiedPath, found)
            .unwrap_or_else(|| Outcome::none(Status::Unresolved))
    }

    /// The files that declare each module, in ascending order.
    fn files_by_module(&self) -> &FilesOfModules<'a> {
        self.files_by_module.get_or_init(|| {
            let mut declared: HashMap<(Family, Vec<&str>), Vec<usize>> = HashMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                for module in &facts.modules {
                    let files = declared
                        .entry((self.family(file), segments(module)))
                        .or_default();
                    if files.last() != Some(&file) {
                        files.push(file);
                    }
                }
            }
            declared
        })
    }

    /// The types whose members a file can name without a qualifier, each one
    /// time and in the order of the source.
    fn wildcard_types(&self, file: usize) -> Arc<Vec<Id>> {
        if let Some(found) = self.wildcard_types_cache.read().get(&file) {
            return Arc::clone(found);
        }
        let mut seen = HashSet::new();
        let mut types = Vec::new();
        // `using static Type` and `import static Type.*` give the members of a type.
        for binding in &self.files[file].imports {
            if binding.kind != ImportKind::Wildcard {
                continue;
            }
            let Some(owner) = segments(&binding.module_path).last().copied() else {
                continue;
            };
            for target in self.target_files(binding) {
                let owners = self.types(owner, None, target);
                types.extend(
                    owners
                        .iter()
                        .filter(|owner| owner.0 == target && seen.insert(**owner)),
                );
            }
        }
        let found = Arc::new(types);
        let mut cache = self.wildcard_types_cache.write();
        cache.insert(file, Arc::clone(&found));
        found
    }

    /// The callee of a call of the bare name `name` that the import binds.
    fn bare_import(
        &self,
        file: usize,
        binding: &ImportBinding,
        name: &str,
        arity: usize,
    ) -> Outcome {
        // Python cannot call a module.
        let is_module = binding.kind == ImportKind::Module && self.family(file) == Family::Python;
        if binding.names_module || is_module {
            return Outcome::none(Status::Unresolved);
        }
        let imported = binding.imported_name.as_deref().unwrap_or(name);
        self.imported(file, binding, imported, arity)
    }

    /// The callee of a call of the bare name `name` for which a C++
    /// `using scope::name;` in a block around the call is in scope. `None`
    /// when no such declaration is in scope.
    ///
    /// The declaration hides the name in the scopes around the block. The
    /// syntax does not give the functions that the types of the arguments
    /// add. When the declared function is not in the repository, the free
    /// functions with the name are candidates without an edge.
    fn block_using(
        &self,
        file: usize,
        reference: &Reference,
        chain: &[Id],
        site: &ReferenceFacts,
    ) -> Option<Outcome> {
        let name = reference.name.as_str();
        let start = site.start_byte;
        let declared = self
            .locals_named(file, name)
            .filter(|local| local.name.using_scope.is_some())
            .filter(|local| {
                let visible = local.name.visible.as_ref();
                visible.is_some_and(|visible| visible.contains(&start))
            })
            .max_by_key(|local| local.name.visible.as_ref().map(|visible| visible.start))?;
        let scope = declared.name.using_scope.as_deref()?;
        if scope.is_empty() {
            let site = ReferenceFacts {
                global: true,
                ..site.clone()
            };
            return Some(self.bare(file, reference, chain, &site));
        }
        let types = self.types(name, Some(scope), file);
        if let Some(outcome) = Outcome::of(Basis::QualifiedPath, types.to_vec()) {
            return Some(outcome);
        }
        let outcome = self.with_qualifier(file, reference, scope, chain, site);
        if !outcome.candidates.is_empty() {
            return Some(outcome);
        }
        let free = self.free_functions(name, file);
        Some(Outcome::offered(Basis::NameOnly, free))
    }

    /// The callee of a call of a bare name that an import in a function binds.
    /// The function can bind the name also with a definition or with a value,
    /// as the two branches of `try` and `except ImportError` do.
    fn with_import(
        &self,
        file: usize,
        binding: &ImportBinding,
        reference: &Reference,
        lexical: &[Id],
        start: usize,
    ) -> Outcome {
        let name = reference.name.as_str();
        let range = binding.range.start_byte..binding.range.end_byte;
        let has_value = self.locals_of(file, binding.owner, name).any(|local| {
            let value = local.name.scope_start();
            // `const { name } = require('path')` is the import itself. A null
            // value in place of the import is not a function.
            !local.is_empty
                && value.is_none_or(|value| value < start && !range.contains(&value))
                && local
                    .block
                    .as_ref()
                    .is_none_or(|block| block.contains(&start))
        });
        if has_value {
            return Outcome::none(Status::Unresolved);
        }
        let imported = self.bare_import(file, binding, name, reference.arity);
        let defined = lexical.iter().copied();
        let mut defined: Vec<Id> = defined
            .filter(|id| self.facts(*id).parent == binding.owner)
            .collect();
        if defined.is_empty() {
            return imported;
        }
        if imported.candidates.is_empty() {
            return Outcome::of(Basis::LexicalScope, defined).unwrap_or(imported);
        }
        defined.extend(imported.candidates);
        Outcome::offered(Basis::LexicalScope, defined)
    }

    /// Resolves a call of a bare name.
    fn bare(
        &self,
        file: usize,
        reference: &Reference,
        chain: &[Id],
        site: &ReferenceFacts,
    ) -> Outcome {
        let start = site.start_byte;
        // The name has an argument list or an argument.
        let applied = site.end_byte != reference.name_range.end_byte;
        let name = reference.name.as_str();
        let arity = reference.arity;
        let family = self.family(file);
        let callable = |id: &Id| {
            let symbol = self.symbol(*id);
            is_callable(symbol)
                || (matches!(family, Family::Python | Family::C) && is_container(symbol))
        };
        // A PHP variable and a PHP function do not share names. `$name()`
        // calls the function value that the local name holds.
        let php_value = |id: &Id| self.facts(*id).function_value;
        if let (Family::Php, Some(variable)) = (family, name.strip_prefix('$')) {
            let held: Vec<Id> = self
                .named_in_scopes(file, variable, chain, |_| true)
                .into_iter()
                .filter(php_value)
                .collect();
            return Outcome::of(Basis::LexicalScope, held)
                .unwrap_or_else(|| Outcome::none(Status::Unresolved));
        }
        if family == Family::Ruby {
            // A Ruby name without parentheses and arguments is a value when the
            // method binds the name. A function value needs `.call`.
            let bound = !applied && self.is_local_value(chain, file, name, start);
            // The name in `method(:name)` is not a variable, and a variable
            // can hold a function value. The lexical rule tells them apart.
            if bound && reference.kind != ReferenceKind::FunctionReference {
                return Outcome::none(Status::Unresolved);
            }
            // `new` in a class method makes an object of the class.
            if let Some(owner) = self.enclosing_type(chain).filter(|_| name == "new") {
                return Outcome::of(Basis::EnclosingType, self.constructors(owner, arity))
                    .unwrap_or_else(|| Outcome::none(Status::Unresolved));
            }
        }
        if family == Family::C && !site.global {
            if let Some(outcome) = self.block_using(file, reference, chain, site) {
                return outcome;
            }
        }
        // Java cannot call a local variable with the syntax of a function
        // call. A local variable as a value can hold a lambda. C++ `::name`
        // starts at the global scope.
        if !site.global
            && (family != Family::Java || reference.kind == ReferenceKind::FunctionReference)
        {
            // A function of an enclosing function or module is in scope. A
            // method of an enclosing type is not. A member of a C++ type and
            // a local name hide the functions of the namespaces around them,
            // which `cpp_scope_call` reads.
            let in_scope = |scope: &Symbol| {
                let is_module = scope.kind == SymbolKind::Module && family != Family::C;
                !is_container(scope) || is_module
            };
            let lexical: Vec<Id> = self
                .named_in_scopes(file, name, chain, in_scope)
                .into_iter()
                .filter(|id| callable(id) && !(family == Family::Php && php_value(id)))
                .collect();
            // A later definition of a name in one function hides an earlier
            // one. The call binds to the last definition before the call.
            let mut lexical = self.preferred(lexical, arity);
            let last_before = lexical
                .iter()
                .filter(|id| self.symbol(**id).range.start_byte <= start)
                .max_by_key(|id| self.symbol(**id).range.start_byte)
                .copied();
            if let (true, Some(last)) = (lexical.len() > 1, last_before) {
                lexical = vec![last];
            }
            // An import in a function hides a definition and a local name of
            // the scopes around that function, and of the file.
            let import = self
                .import_in_scope(file, name, chain, start)
                .filter(|binding| binding.owner.is_some() || binding.block.is_some());
            if let Some(binding) = import {
                let depth = self.import_depth(binding, chain).unwrap_or(chain.len());
                let nearer = &chain[..depth];
                let owners = self.visible_owners(nearer).take_while(Option::is_some);
                let hidden = lexical
                    .first()
                    .and_then(|id| self.facts(*id).parent)
                    .is_some_and(|parent| nearer.iter().any(|id| id.1 == parent));
                // So does a local name in the block of the import.
                let in_block = binding.block.as_ref().is_some_and(|block| {
                    let local = self.local(&chain[depth..], file, name, Some(start));
                    local.is_some_and(|local| {
                        let inner = local.block.as_ref();
                        let inner = inner.is_some_and(|inner| {
                            block.start <= inner.start && inner.end <= block.end
                        });
                        let value = local.name.value_start();
                        let import = binding.range.start_byte..binding.range.end_byte;
                        inner && value.is_none_or(|at| at < start && !import.contains(&at))
                    })
                });
                if !hidden && !in_block && !self.binds_value(owners, file, name, start) {
                    return self.with_import(file, binding, reference, &lexical, start);
                }
            }
            if let Some(outcome) = Outcome::of(Basis::LexicalScope, lexical) {
                return outcome;
            }
            let is_value = family != Family::Ruby || !applied;
            if is_value && self.is_local_value(chain, file, name, start) {
                let held = self.held_function(chain, file, name, start);
                return Outcome::of(Basis::LexicalScope, held.into_iter().collect())
                    .unwrap_or_else(|| Outcome::none(Status::Unresolved));
            }
        }
        if !site.global
            && matches!(
                family,
                Family::Java | Family::CSharp | Family::C | Family::Ruby
            )
        {
            // A parent class outside the repository can have a member with
            // the name, and that member hides the member of an outer type.
            let mut hidden = false;
            let mut seen = HashSet::new();
            // `cpp_scope_call` reads the functions of a C++ namespace.
            let is_owner =
                |owner: &Id| family != Family::C || self.symbol(*owner).kind != SymbolKind::Module;
            let mut next = self.enclosing_type(chain).filter(is_owner);
            while let Some(owner) = next.filter(|owner| seen.insert(*owner)) {
                let mut members = self.defined_members(owner, name, arity, file);
                // In a class body `self` is the class, not an object of it.
                if chain.first() == Some(&owner) {
                    members.retain(|member| {
                        self.facts(*member).generated != Some(GeneratedFor::Instances)
                            && self.is_defined(*member, file, reference, start)
                    });
                }
                if hidden && !members.is_empty() {
                    return Outcome::offered(Basis::EnclosingType, members);
                }
                if let Some(outcome) = Outcome::of(Basis::EnclosingType, members) {
                    return outcome;
                }
                // A nested class of Ruby does not have the methods of the
                // class around it.
                if family == Family::Ruby {
                    break;
                }
                next = self.outer_type(owner).filter(is_owner);
                hidden |= next.is_some() && self.has_external_base(owner);
            }
        }
        if family == Family::C {
            if let Some(outcome) = self.cpp_scope_call(file, reference, chain, site) {
                return outcome;
            }
        }
        let mut same_file = self.preferred(
            self.top_level(name, &[file])
                .into_iter()
                .filter(callable)
                .collect(),
            arity,
        );
        // A later definition of a Bash function replaces an earlier one.
        if family == Family::Bash && same_file.len() > 1 {
            let last = same_file.iter().max().copied();
            let mut outcome = Outcome::offered(Basis::SameFile, same_file.clone());
            outcome.status = Status::UniqueCandidate;
            outcome.candidates = last.into_iter().collect();
            outcome.superseded = same_file
                .into_iter()
                .filter(|id| Some(*id) != last)
                .collect();
            return outcome;
        }
        let declared: Vec<Id> = same_file
            .iter()
            .copied()
            .filter(|id| family == Family::C && self.symbol(*id).body_range.is_none())
            .collect();
        same_file.retain(|id| self.symbol(*id).body_range.is_some() || family != Family::C);
        // A declaration that has no definition in the file declares a
        // different overload. Its definition, or the declaration, is a candidate.
        if !same_file.is_empty() && !declared.is_empty() {
            same_file.extend(self.definitions(declared.clone(), file, arity));
            same_file.sort();
            same_file.dedup();
        }
        if let Some(outcome) = Outcome::of(Basis::SameFile, same_file) {
            return outcome;
        }
        // A C file can declare a function of a different file itself, without
        // a header. The declaration in the file is the evidence, and the one
        // definition with a body is the callee.
        let linked: Vec<Id> = self
            .definitions(declared, file, arity)
            .into_iter()
            .filter(|id| self.symbol(*id).body_range.is_some())
            .collect();
        if let Some(outcome) = Outcome::of(Basis::SameFile, linked) {
            return outcome;
        }
        let binding = self
            .imports_named(file, name)
            .filter(|binding| self.import_place(binding, chain, start).is_some())
            .find(|binding| matches!(binding.kind, ImportKind::Named | ImportKind::ReExportNamed));
        if let Some(binding) = binding {
            return self.bare_import(file, binding, name, arity);
        }
        let found: Vec<Id> = self
            .package_named(file, name)
            .into_iter()
            .filter(|id| id.0 != file && self.is_top_level(*id))
            .filter(callable)
            .collect();
        if let Some(outcome) = Outcome::of(Basis::SamePackage, self.preferred(found, arity)) {
            return outcome;
        }
        let visible = self.visible_files(file);
        let mut found: Vec<Id> = self
            .top_level(name, &visible)
            .into_iter()
            .filter(callable)
            .collect();
        let types = self.wildcard_types(file);
        let types = types.iter();
        found.extend(types.flat_map(|owner| self.members(*owner, name, arity)));
        if !found.is_empty() {
            return Outcome::of(Basis::ImportedModule, self.definitions(found, file, arity))
                .unwrap_or_else(|| Outcome::none(Status::Unresolved));
        }
        let anywhere: Vec<Id> = self
            .top_level_by_name
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| {
                // A definition that its file does not export is not a
                // candidate for a call from a different file.
                let visible = id.0 == file
                    || self.symbol(*id).exported != super::model::Exported::NotExported;
                self.family(id.0) == family && callable(id) && visible
            })
            .collect();
        let anywhere = self.definitions(anywhere, file, arity);
        // No rule with better evidence gave a definition. The definitions
        // with the name stay visible as candidates. A name is not sufficient
        // for an edge, also when only one definition has it: on real
        // repositories most edges of this kind were wrong.
        if !anywhere.is_empty() {
            return Outcome::offered(Basis::NameOnly, anywhere);
        }
        // A Ruby method calls a method of its object without `self`. A
        // module that other types include does not tell which type.
        let owner = self
            .enclosing_type(chain)
            .filter(|_| family == Family::Ruby);
        let Some(owner) = owner else {
            return Outcome::none(Status::Unresolved);
        };
        // The object is an object of a type that includes the module, or of
        // a subtype of such a type. One method for all these types is the
        // callee.
        if !self.has_method(name, file) {
            return Outcome::none(Status::Unresolved);
        }
        let found: BTreeSet<Id> = self
            .including_types(owner)
            .into_iter()
            .flat_map(|includer| self.members(includer, name, arity))
            .collect();
        match found.into_iter().collect::<Vec<Id>>().as_slice() {
            [only] => Outcome::of(Basis::EnclosingType, vec![*only])
                .unwrap_or_else(|| Outcome::none(Status::Unresolved)),
            _ => Outcome::offered(Basis::NameOnly, self.methods_by_name(name, file)),
        }
    }

    /// The methods `name` of the Go types of the repository that implement
    /// the interface `interface`. A type implements the interface when it has
    /// a method, its own or one that an embedded field promotes, for each
    /// method name of the interface. The rule does not compare the
    /// signatures, and an embedded interface outside the repository adds no
    /// name. Thus the result can have more types than the compiler accepts.
    fn implementations(&self, interface: Id, name: &str) -> Arc<Vec<Id>> {
        let cached = self.implementations_cache.read().get(&interface).cloned();
        let by_name = cached.unwrap_or_else(|| {
            let found = Arc::new(self.implementations_by_name(interface));
            self.implementations_cache
                .write()
                .insert(interface, Arc::clone(&found));
            found
        });
        by_name.get(name).cloned().unwrap_or_default()
    }

    /// The result of `implementations` for each method name of the interface.
    /// A type that implements the interface has a method of each name, thus
    /// the search starts at the types with a method of the least common name.
    fn implementations_by_name(&self, interface: Id) -> ImplementationsByName {
        let required = self.interface_method_names(interface);
        let Some(rarest) = required
            .iter()
            .min_by_key(|name| (self.named(name, interface.0).count(), **name))
        else {
            return HashMap::new();
        };
        let embedders = self
            .go_embedders
            .get_or_init(|| self.embedders_of_go_types());
        // The types that own a method of the rarest name, and the structs that embed them.
        let mut pending: Vec<Id> = self
            .named(rarest, interface.0)
            .filter(|id| is_callable(self.symbol(*id)))
            .filter_map(|id| {
                match self
                    .types(self.symbol(id).container.as_deref()?, None, id.0)
                    .as_slice()
                {
                    [owner] => Some(*owner),
                    _ => None,
                }
            })
            .collect();
        let mut owners = BTreeSet::new();
        while let Some(owner) = pending.pop() {
            if owners.insert(owner) {
                pending.extend(embedders.get(&owner).into_iter().flatten().copied());
            }
        }
        let promoted = self.promoted_go_methods(&owners, &required);
        let mut found: HashMap<String, Vec<Id>> = HashMap::new();
        for methods in owners
            .iter()
            .filter(|owner| self.symbol(**owner).kind != SymbolKind::Interface)
            .filter_map(|owner| promoted.get(owner))
            .filter(|methods| required.iter().all(|method| methods.contains_key(*method)))
        {
            for (method_name, list) in methods {
                // A method that an embedded interface declares is not an
                // implementation.
                found.entry(method_name.clone()).or_default().extend(
                    list.iter()
                        .copied()
                        .filter(|id| self.symbol(*id).receiver_type.is_some()),
                );
            }
        }
        found
            .into_iter()
            .map(|(method_name, mut list)| {
                list.sort();
                list.dedup();
                (method_name, Arc::new(list))
            })
            .collect()
    }

    /// The method names of a Go interface, with the names of the interfaces
    /// of the repository that it embeds.
    fn interface_method_names(&self, interface: Id) -> BTreeSet<&'a str> {
        let methods = self.go_methods.get_or_init(|| self.methods_of_go_types());
        let mut names = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut pending = vec![interface];
        while let Some(current) = pending.pop() {
            if !seen.insert(current) {
                continue;
            }
            names.extend(
                methods
                    .get(&current)
                    .into_iter()
                    .flatten()
                    .filter(|id| self.files[id.0].symbols[id.1].receiver_type.is_none())
                    .map(|id| self.files[id.0].symbols[id.1].name.as_str()),
            );
            pending.extend(self.parents(current));
        }
        names
    }

    /// For each type of `owners`, the methods with a name of `names` that the
    /// type has: its own method of the name, or else the methods of the name
    /// that its embedded types have. This is the result of `members`, but
    /// each type is visited one time, thus a long chain of embedded types
    /// costs linear time.
    fn promoted_go_methods(
        &self,
        owners: &BTreeSet<Id>,
        names: &BTreeSet<&str>,
    ) -> HashMap<Id, BTreeMap<String, Vec<Id>>> {
        let methods = self.go_methods.get_or_init(|| self.methods_of_go_types());
        let mut promoted: HashMap<Id, BTreeMap<String, Vec<Id>>> = HashMap::new();
        let mut active = BTreeSet::new();
        for start in owners {
            let mut stack = vec![(*start, false)];
            while let Some((current, expanded)) = stack.pop() {
                if promoted.contains_key(&current) {
                    continue;
                }
                let parents = self.parents(current);
                if !expanded {
                    // A type that is active is on the current path, as in a
                    // cycle of embedded pointers. It adds no method.
                    if active.insert(current) {
                        stack.push((current, true));
                        stack.extend(parents.into_iter().map(|parent| (parent, false)));
                    }
                    continue;
                }
                let mut own: BTreeMap<String, Vec<Id>> = BTreeMap::new();
                for method in methods.get(&current).into_iter().flatten() {
                    let method_name = self.symbol(*method).name.as_str();
                    if names.contains(method_name) {
                        own.entry(method_name.to_string())
                            .or_default()
                            .push(*method);
                    }
                }
                let mut found: BTreeMap<String, Vec<Id>> = own
                    .into_iter()
                    .map(|(method_name, list)| (method_name, self.preferred(list, 0)))
                    .collect();
                let mut inherited: BTreeMap<String, Vec<Id>> = BTreeMap::new();
                for parent in &parents {
                    for (method_name, list) in promoted.get(parent).into_iter().flatten() {
                        if !found.contains_key(method_name) {
                            inherited
                                .entry(method_name.clone())
                                .or_default()
                                .extend(list.iter().copied());
                        }
                    }
                }
                for (method_name, mut list) in inherited {
                    list.sort();
                    list.dedup();
                    found.insert(method_name, list);
                }
                active.remove(&current);
                promoted.insert(current, found);
            }
        }
        promoted
    }

    /// For each Go type, the methods that it has itself. The methods of an
    /// interface are the methods that it declares, thus a struct that embeds
    /// the interface has them.
    fn methods_of_go_types(&self) -> BTreeMap<Id, Vec<Id>> {
        let mut methods: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
        for (file, facts) in self.files.iter().enumerate() {
            if self.family(file) != Family::Go {
                continue;
            }
            let mut declared: HashMap<&NamePath, Vec<usize>> = HashMap::new();
            for (position, (symbol, link)) in
                facts.symbols.iter().zip(&facts.link_facts).enumerate()
            {
                if symbol.kind == SymbolKind::Method && symbol.receiver_type.is_none() {
                    declared
                        .entry(&link.container_path)
                        .or_default()
                        .push(position);
                }
            }
            for (position, symbol) in facts.symbols.iter().enumerate() {
                if symbol.kind != SymbolKind::Interface {
                    continue;
                }
                let path = self.member_path((file, position));
                for method in declared.get(&path).into_iter().flatten() {
                    methods
                        .entry((file, position))
                        .or_default()
                        .push((file, *method));
                }
            }
            for (position, symbol) in facts.symbols.iter().enumerate() {
                if !is_callable(symbol) || symbol.receiver_type.is_none() {
                    continue;
                }
                let Some(container) = symbol.container.as_deref() else {
                    continue;
                };
                if let [owner] = self.types(container, None, file).as_slice() {
                    methods.entry(*owner).or_default().push((file, position));
                }
            }
        }
        methods
    }

    /// For each Go type, the Go structs that embed it.
    fn embedders_of_go_types(&self) -> BTreeMap<Id, Vec<Id>> {
        let mut embedders: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
        for (file, facts) in self.files.iter().enumerate() {
            if self.family(file) != Family::Go {
                continue;
            }
            for (position, symbol) in facts.symbols.iter().enumerate() {
                if symbol.kind != SymbolKind::Struct || symbol.supertypes.is_empty() {
                    continue;
                }
                for embedded in self.parents((file, position)) {
                    embedders
                        .entry(embedded)
                        .or_default()
                        .push((file, position));
                }
            }
        }
        embedders
    }

    /// The types that include the Ruby module `module`, and their subtypes.
    fn including_types(&self, module: Id) -> BTreeSet<Id> {
        if self.symbol(module).kind != SymbolKind::Module {
            return BTreeSet::new();
        }
        self.subtypes(module)
    }

    fn is_ruby_instance_variable(&self, file: usize, name: &str) -> bool {
        self.family(file) == Family::Ruby && name.starts_with('@') && !name.starts_with("@@")
    }

    /// The Ruby type around a definition of `chain`, and the method of the
    /// type that contains the definition. No method means the class body.
    fn ruby_self(&self, chain: &[Id]) -> Option<(Id, Option<Id>)> {
        let index = chain.iter().position(|id| is_container(self.symbol(*id)))?;
        let method = index.checked_sub(1).map(|inner| chain[inner]);
        Some((chain[index], method))
    }

    /// The object of the instance variables in the method `method`, or in
    /// the class body without a method.
    fn ruby_object(&self, method: Option<Id>) -> RubyObject {
        match method {
            Some(method) if !self.facts(method).singleton => RubyObject::Instance,
            _ => RubyObject::Class,
        }
    }

    /// The types of the Ruby instance variable `name` at a call in `chain`.
    /// The variable has a type when each write of it, in each method that
    /// can run on the object, gives a value of one type. The methods are
    /// those of the type, of its subtypes, and of the parent types of these.
    /// `None` when a write gives a value without a known type, as a
    /// parameter, or a value of a second type.
    fn ruby_instance_variable_types(
        &self,
        chain: &[Id],
        name: &str,
        depth: usize,
    ) -> Option<Vec<Id>> {
        if depth > 4 {
            return None;
        }
        let (owner, method) = self.ruby_self(chain)?;
        let key = (
            (
                self.member_path(owner),
                name.to_string(),
                self.ruby_object(method),
            ),
            depth,
        );
        if let Some(found) = self.ruby_instance_variable_cache.read().get(&key) {
            return found.clone();
        }
        let found = self.ruby_variable_writes_types(&key.0, depth);
        self.ruby_instance_variable_cache
            .write()
            .insert(key, found.clone());
        found
    }

    /// The one type of the values that the writes of `variable` give, in the
    /// methods that can run on its object: those of the type, of its
    /// subtypes, and of the parent types of these.
    fn ruby_variable_writes_types(
        &self,
        variable: &InstanceVariable,
        depth: usize,
    ) -> Option<Vec<Id>> {
        let (owner_path, name, object) = variable;
        let hierarchy = self.ruby_hierarchy();
        let node = *hierarchy.nodes.get(owner_path)?;
        let region = self
            .ruby_variable_regions()
            .get(&(name.clone(), *object))?
            .as_ref()?;
        let start = hierarchy.descendants.component(node);
        if !region.descendants.contains(&start) {
            return None;
        }
        let joins = Arc::clone(
            self.ruby_written_joins
                .write()
                .entry((name.clone(), *object, depth))
                .or_default(),
        );
        let mut joins = joins.lock();
        let WrittenJoins {
            ancestors,
            descendants,
        } = &mut *joins;
        let written = hierarchy.descendants.join(
            start,
            &region.descendants,
            descendants,
            |component| {
                hierarchy.descendants.members(component).iter().fold(
                    WrittenType::Nothing,
                    |value, node| {
                        let above = hierarchy.ancestors.component(*node);
                        if !region.ancestors.contains(&above) {
                            return value;
                        }
                        let above = hierarchy.ancestors.join(
                            above,
                            &region.ancestors,
                            ancestors,
                            |component| {
                                self.ruby_component_writes(
                                    hierarchy, component, name, *object, depth,
                                )
                            },
                            WrittenType::join,
                        );
                        value.join(&above)
                    },
                )
            },
            WrittenType::join,
        );
        let WrittenType::One(path) = written else {
            return None;
        };
        // A file that opens the class again gives the class more methods.
        let mut types = self.ruby_constants().get(&path)?.to_vec();
        types.retain(|id| is_container(self.symbol(*id)));
        (!types.is_empty()).then_some(types)
    }

    /// The written type of the writes of the variable `name` of `object` in
    /// the types of one component of `RubyHierarchy::ancestors`.
    fn ruby_component_writes(
        &self,
        hierarchy: &RubyHierarchy,
        component: usize,
        name: &str,
        object: RubyObject,
        depth: usize,
    ) -> WrittenType {
        let variables = self.ruby_instance_variables();
        let mut written = WrittenType::Nothing;
        for node in hierarchy.ancestors.members(component) {
            let key = (hierarchy.paths[*node].clone(), name.to_string(), object);
            for (file, position) in variables.get(&key).into_iter().flatten() {
                let local = &self.files[*file].locals[*position];
                let Some(types) = self.local_types(local, *file, depth + 1) else {
                    return WrittenType::Any;
                };
                for id in types {
                    written = written.join(&WrittenType::One(self.member_path(id)));
                }
            }
        }
        written
    }

    fn ruby_instance_variables(&self) -> &HashMap<InstanceVariable, Vec<(usize, usize)>> {
        self.ruby_instance_variables.get_or_init(|| {
            let mut variables: HashMap<InstanceVariable, Vec<(usize, usize)>> = HashMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                if self.family(file) != Family::Ruby {
                    continue;
                }
                for (position, local) in facts.locals.iter().enumerate() {
                    if !self.is_ruby_instance_variable(file, &local.name.name) {
                        continue;
                    }
                    let chain = self.chain(file, local.owner);
                    let Some((owner, method)) = self.ruby_self(&chain) else {
                        continue;
                    };
                    // A name without a value in the class body is a writer
                    // that `attr_writer` defines, or one of a list of
                    // targets. The method that writes it can be an instance
                    // method.
                    let object = if method.is_none() && local.name.value.is_none() {
                        RubyObject::Instance
                    } else {
                        self.ruby_object(method)
                    };
                    let key = (self.member_path(owner), local.name.name.clone(), object);
                    variables.entry(key).or_default().push((file, position));
                }
            }
            variables
        })
    }

    fn ruby_variable_regions(&self) -> &HashMap<VariableName, Option<VariableRegion>> {
        self.ruby_variable_regions.get_or_init(|| {
            let hierarchy = self.ruby_hierarchy();
            // The first write and the nodes of the writes of each variable.
            let mut writes: HashMap<VariableName, ((usize, usize), Vec<usize>)> = HashMap::new();
            for ((path, name, object), positions) in self.ruby_instance_variables() {
                let (Some(node), Some(first)) = (hierarchy.nodes.get(path), positions.iter().min())
                else {
                    continue;
                };
                let entry = writes
                    .entry((name.clone(), *object))
                    .or_insert((*first, Vec::new()));
                entry.0 = entry.0.min(*first);
                entry.1.push(*node);
            }
            let mut order: Vec<_> = writes.into_iter().collect();
            order.sort_by(|(left, (left_first, _)), (right, (right_first, _))| {
                (left_first, left).cmp(&(right_first, right))
            });
            let size = hierarchy.ancestors.size() + hierarchy.descendants.size();
            let logarithm = (usize::BITS - size.leading_zeros()) as usize;
            let mut budget = RUBY_VARIABLE_BUDGET_FACTOR * size * logarithm.max(1);
            let mut used = false;
            let mut regions = HashMap::new();
            for (variable, (_, nodes)) in order {
                let region = if used {
                    None
                } else {
                    self.ruby_variable_region(hierarchy, &nodes, &mut budget)
                };
                used = region.is_none();
                regions.insert(variable, region);
            }
            regions
        })
    }

    /// The region of a variable with writes in the types of `nodes`. `None`
    /// when the walks need more than `budget`.
    fn ruby_variable_region(
        &self,
        hierarchy: &RubyHierarchy,
        nodes: &[usize],
        budget: &mut usize,
    ) -> Option<VariableRegion> {
        let starts = nodes
            .iter()
            .map(|node| hierarchy.ancestors.component(*node));
        let ancestors = hierarchy.ancestors.reaching(starts, budget)?;
        let mut starts = Vec::new();
        for component in &ancestors {
            let members = hierarchy.ancestors.members(*component);
            *budget = budget.checked_sub(members.len())?;
            starts.extend(
                members
                    .iter()
                    .map(|node| hierarchy.descendants.component(*node)),
            );
        }
        let descendants = hierarchy.descendants.reaching(starts, budget)?;
        Some(VariableRegion {
            ancestors,
            descendants,
        })
    }

    fn ruby_hierarchy(&self) -> &RubyHierarchy {
        self.ruby_hierarchy.get_or_init(|| {
            let by_path = self.ruby_constants();
            let mut paths: Vec<TypePath> = Vec::new();
            let mut nodes: HashMap<TypePath, usize> = HashMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                if self.family(file) != Family::Ruby {
                    continue;
                }
                for (position, symbol) in facts.symbols.iter().enumerate() {
                    if is_container(symbol) {
                        let path = self.member_path((file, position));
                        nodes.entry(path).or_insert_with_key(|path| {
                            paths.push(path.clone());
                            paths.len() - 1
                        });
                    }
                }
            }
            let mut ancestors: Vec<Vec<usize>> = Vec::new();
            let mut descendants: Vec<Vec<usize>> = Vec::new();
            // A parent that is not a class or a module is a path without
            // types. The loop adds it, and it has no edges.
            let mut node = 0;
            while node < paths.len() {
                let types: Vec<Id> = by_path
                    .get(&paths[node])
                    .into_iter()
                    .flat_map(|types| types.iter().copied())
                    .filter(|id| is_container(self.symbol(*id)))
                    .collect();
                let (parents, subtypes) = self.adjacent_paths(&types);
                let mut index = |path: TypePath| {
                    *nodes.entry(path).or_insert_with_key(|path| {
                        paths.push(path.clone());
                        paths.len() - 1
                    })
                };
                ancestors.push(parents.into_iter().map(&mut index).collect());
                descendants.push(subtypes.into_iter().map(&mut index).collect());
                node += 1;
            }
            RubyHierarchy {
                nodes,
                paths,
                ancestors: condensed::Condensed::new(&ancestors),
                descendants: condensed::Condensed::new(&descendants),
            }
        })
    }

    /// Replaces declarations by the definitions that they declare. A call
    /// binds to the definition, not to the declaration.
    fn definitions(&self, found: Vec<Id>, file: usize, arity: usize) -> Vec<Id> {
        let mut result = Vec::new();
        for id in found {
            let symbol = self.symbol(id);
            if symbol.body_range.is_some() {
                result.push(id);
                continue;
            }
            let path = &self.facts(id).container_path;
            // The language of the caller gives the linkage of the call. A
            // header that a C++ file includes is C++ in the index, also when
            // a C file includes it too.
            let c_call = self.files[file].language == Language::C;
            // A definition that its file does not export is a definition only
            // for the calls of that file.
            let exported = self.exported_bodies.get(symbol.name.as_str());
            let bodies: Vec<Id> =
                self.named_in(&symbol.name, file)
                    .chain(exported.into_iter().flatten().copied().filter(|other| {
                        other.0 != file && self.family(other.0) == self.family(file)
                    }))
                    .filter(|other| {
                        let definition = self.symbol(*other);
                        definition.body_range.is_some()
                            && is_callable(definition)
                            && self.facts(*other).container_path == *path
                            && self.same_parameters(id, *other)
                            && (!c_call || self.has_c_linkage(*other))
                    })
                    .collect();
            if bodies.is_empty() {
                result.push(id);
            } else {
                result.extend(bodies);
            }
        }
        result.sort();
        result.dedup();
        self.preferred(result, arity)
    }

    /// The members `name` of a type for a call in `file`. The header of a C++
    /// class has only the declaration of a member, and the call runs the
    /// definition in a different file.
    fn defined_members(&self, owner: Id, name: &str, arity: usize, file: usize) -> Vec<Id> {
        let members = self.members(owner, name, arity);
        match self.family(owner.0) {
            Family::C => self.definitions(members, file, arity),
            _ => members,
        }
    }

    /// Tells if a function has C linkage: it is C, it is in `extern "C"`, or
    /// an `extern "C"` declaration declares it. That declaration must be in
    /// the file of the definition or in a file that this file includes. A
    /// declaration in a different translation unit declares a different
    /// function.
    fn has_c_linkage(&self, id: Id) -> bool {
        if self.files[id.0].language == Language::C || self.facts(id).c_linkage {
            return true;
        }
        let included = self.visible_files(id.0);
        let name = &self.symbol(id).name;
        self.named(name, id.0).any(|other| {
            (other.0 == id.0 || included.contains(&other.0))
                && self.symbol(other).body_range.is_none()
                && self.facts(other).c_linkage
                && self.facts(other).container_path.is_empty()
        })
    }

    /// Selects one overload by the types of the arguments.
    ///
    /// The candidates must be overloads: they have one name, and each one
    /// accepts the number of the arguments. An argument has a
    /// known type only when it is a literal or a local name with a declared
    /// type. The rule binds only when each argument at a position where the
    /// overloads differ has a known type, and exactly one overload has
    /// exactly those types there. The rule does not use a wider type, a boxed
    /// type, or a conversion. In each other case the call stays ambiguous.
    fn overload(&self, file: usize, position: usize, candidates: &[Id]) -> Option<Id> {
        // One candidate is no overload. A different fact makes it uncertain.
        if candidates.len() < 2 {
            return None;
        }
        let facts = &self.files[file].reference_facts[position];
        let arguments = &facts.arguments;
        let chain = self.chain(file, facts.owner);
        let mut overloads: Vec<(Id, Vec<Option<String>>)> = Vec::new();
        for id in candidates {
            let types = self.facts(*id).parameter_types.as_ref()?;
            if !self.accepts(*id, arguments.len())
                || self.symbol(*id).name != self.symbol(candidates[0]).name
            {
                return None;
            }
            // An argument after the last parameter has no parameter of its own.
            let types = (0..arguments.len())
                .map(|at| types.get(at).map(|text| value_type(text)))
                .collect();
            overloads.push((*id, types));
        }
        let mut matching: Vec<Id> = candidates.to_vec();
        for (at, argument) in arguments.iter().enumerate() {
            let differs = overloads
                .iter()
                .any(|(_, types)| types[at] != overloads[0].1[at]);
            if !differs {
                continue;
            }
            let known = match argument {
                Argument::Literal(name) => name.clone(),
                Argument::Name(name) => {
                    let at = Some(facts.start_byte);
                    let local = &self.local(&chain, file, name, at)?.name;
                    let declared = local.full_type.as_ref().or(local.type_name.as_ref())?;
                    let declared: String = match declared.strip_prefix("const ") {
                        Some(rest) => format!("const {}", rest.replace(' ', "")),
                        None => declared.split_whitespace().collect(),
                    };
                    let declared = value_type(declared.trim_start_matches(':'));
                    let word = declared.trim_start_matches("const ").trim_end_matches('*');
                    if ["var", "auto", "let"].contains(&word) {
                        return None;
                    }
                    declared
                }
                Argument::Named | Argument::Other => return None,
            };
            matching.retain(|id| {
                overloads
                    .iter()
                    .any(|(overload, types)| overload == id && types[at].as_ref() == Some(&known))
            });
        }
        let only = match matching.as_slice() {
            [only] => only,
            others => return self.exact_overload(file, position, others),
        };
        // Java tries a method with a rest parameter last. A type that agrees
        // with it does not select it when a method without one can take the
        // call. `keep_applicable` removed each method that cannot take it.
        let is_fixed = |id: &Id| self.is_exact(*id, arguments.len());
        if self.family(file) == Family::Java && !is_fixed(only) && candidates.iter().any(is_fixed) {
            return None;
        }
        Some(*only)
    }

    /// Tells if the definition takes exactly `count` arguments, without a
    /// default value and without a parameter for the rest.
    fn is_exact(&self, id: Id, count: usize) -> bool {
        self.facts(id).arity == Some((count, Some(count)))
    }

    /// Selects the one overload with exactly as many parameters as the call has
    /// arguments, when each other overload takes the call only with a default
    /// value or with a parameter for the rest of the arguments. The other
    /// overloads must have the same types at the positions of the arguments,
    /// so that the types cannot select one of them. Java, C#, and C++ then
    /// select the exact overload. In Java a parameter of the type `Object`
    /// takes each argument, and the method without a rest parameter comes
    /// first, thus the types of the other overloads have no effect there.
    fn exact_overload(&self, file: usize, position: usize, candidates: &[Id]) -> Option<Id> {
        let family = self.family(file);
        if candidates.len() < 2 || !matches!(family, Family::Java | Family::CSharp | Family::C) {
            return None;
        }
        let site = &self.files[file].reference_facts[position];
        let count = site.arguments.len();
        if site.arguments.contains(&Argument::Named) {
            return None;
        }
        // The call names the type arguments, or it cannot infer them. C++ has
        // the type parameters of a function template in a different node.
        if site.typed && family == Family::C {
            return None;
        }
        let is_exact = |id: &Id| self.is_exact(*id, count);
        let mut exact = candidates.iter().copied().filter(is_exact);
        let (exact, None) = (exact.next()?, exact.next()) else {
            return None;
        };
        if family == Family::CSharp && !self.can_infer(exact, site.typed) {
            return None;
        }
        if !self.can_reach(file, position, exact) {
            return None;
        }
        let types = self.facts(exact).parameter_types.as_ref()?;
        let takes_all = |at: usize| family == Family::Java && types[at] == "Object";
        let agrees = |other: &Id| {
            let facts = self.facts(*other);
            let Some((parameters, (_, maximum))) = facts.parameter_types.as_ref().zip(facts.arity)
            else {
                return false;
            };
            if self.symbol(*other).name != self.symbol(exact).name || !self.accepts(*other, count) {
                return false;
            }
            let rest = parameters.last().and_then(|last| last.strip_suffix("..."));
            match (family, maximum, rest) {
                // C++ has no rule that prefers a function without a default
                // value or without a C ellipsis. Only a parameter pack is last.
                (Family::C, Some(_), _) | (_, None, None) => return false,
                _ => {}
            }
            let fixed = parameters.len() - usize::from(rest.is_some());
            // C# declares the array: `params int[] rest`.
            let element = rest.and_then(|rest| match family {
                Family::CSharp => rest.strip_suffix("[]"),
                _ => Some(rest),
            });
            // One argument at the place of the rest can be the array itself.
            if rest.is_some() && count == fixed + 1 && family != Family::C {
                let known = self.known_type(file, site, &site.arguments[fixed]);
                let is_element = known.is_some_and(|known| match takes_all(fixed) {
                    true => !known.ends_with(']'),
                    false => Some(known.as_str()) == element,
                });
                if !is_element {
                    return false;
                }
            }
            (0..count).all(|at| {
                let other = match at < fixed {
                    true => Some(parameters[at].as_str()),
                    false => element,
                };
                let agrees = |other: &str| value_type(other) == value_type(&types[at]);
                takes_all(at) || other.is_some_and(agrees)
            })
        };
        let mut others = candidates.iter().filter(|id| **id != exact);
        others.all(agrees).then_some(exact)
    }

    /// Tells if the place of a reference can use the method `id`. Java and C#
    /// do not select a method that the place cannot use. In C++ the access
    /// has no effect on the selection. The answer is `false` when the modifiers
    /// of a `protected` or an `internal` method do not give it.
    fn can_reach(&self, file: usize, position: usize, id: Id) -> bool {
        let family = self.family(file);
        let symbol = self.symbol(id);
        if family == Family::C || symbol.exported == super::model::Exported::Exported {
            return true;
        }
        let container = self.containers(id);
        let owner = self.files[file].reference_facts[position].owner;
        let around = owner.map(|owner| {
            let owner = (file, owner);
            let mut path = self.containers(owner);
            if is_container(self.symbol(owner)) {
                path.push(self.symbol(owner).name.as_str());
            }
            path
        });
        // A private member of Java belongs to the full type at the top of the
        // file, and a private member of C# belongs to its type.
        let shared = match family {
            Family::Java if file != id.0 => 0,
            Family::Java => 1,
            _ => container.len(),
        };
        let is_inside = |path: Vec<&str>| {
            shared > 0 && path.len() >= shared && path[..shared] == container[..shared]
        };
        if around.is_some_and(is_inside) {
            return true;
        }
        let modifiers: Vec<&str> = symbol
            .signature
            .split(|character: char| !is_name_character(character))
            .take_while(|word| *word != symbol.name)
            .collect();
        let has = |word: &str| modifiers.contains(&word);
        let files = [file, id.0].map(|file| &self.files[file]);
        let one_package = match family {
            Family::Java => directory(&files[0].file) == directory(&files[1].file),
            _ => files[0].csharp_project == files[1].csharp_project,
        };
        let parent = self.facts(id).parent.map(|parent| (id.0, parent));
        let in_interface =
            parent.is_some_and(|parent| self.symbol(parent).kind == SymbolKind::Interface);
        if has("public") || (in_interface && !has("private")) {
            return true;
        }
        let is_private = has("private") || (family == Family::CSharp && !has("internal"));
        one_package && !is_private
    }

    /// Tells if C# can call the method with or without type arguments. A call
    /// without them must find each type parameter in the types of the parameters.
    fn can_infer(&self, id: Id, typed: bool) -> bool {
        let facts = self.facts(id);
        if typed || facts.type_parameters.is_empty() {
            return typed != facts.type_parameters.is_empty();
        }
        let types = facts.parameter_types.as_deref().unwrap_or_default();
        facts.type_parameters.iter().all(|parameter| {
            types.iter().any(|text| {
                let mut words = text.split(|character: char| !is_name_character(character));
                words.any(|word| word == parameter)
            })
        })
    }

    /// The type of an argument that is a literal or a local name with a
    /// declared type, without white space.
    fn known_type(
        &self,
        file: usize,
        site: &ReferenceFacts,
        argument: &Argument,
    ) -> Option<String> {
        let known = match argument {
            Argument::Literal(name) => name.clone(),
            Argument::Name(name) => {
                let chain = self.chain(file, site.owner);
                let local = self.local(&chain, file, name, Some(site.start_byte))?;
                local.name.type_name.clone()?
            }
            Argument::Named | Argument::Other => return None,
        };
        let known: String = known.split_whitespace().collect();
        (known != "var").then_some(known)
    }

    fn resolve(&self, file: usize, position: usize, depth: usize) -> Outcome {
        let facts = &self.files[file];
        let site = &facts.reference_facts[position];
        let aliased;
        let reference = match &site.alias {
            Some(Alias::Unknown) => return Outcome::none(Status::Unresolved),
            Some(Alias::Name(name)) => {
                aliased = Reference {
                    name: name.clone(),
                    ..facts.references[position].clone()
                };
                &aliased
            }
            None => &facts.references[position],
        };
        if site.alias.is_none() && self.store_call(file, position).is_some() {
            return Outcome::none(Status::External);
        }
        let mut outcome = self.resolve_site(file, reference, site, depth);
        if self.family(file) == Family::Php
            && outcome.status == Status::Unresolved
            && outcome.candidates.is_empty()
        {
            let found = self.with_php_spellings(file, reference, site, depth);
            outcome = found.unwrap_or(outcome);
        }
        if outcome.status != Status::UniqueCandidate
            && self.is_call_into_external_base(file, position)
        {
            return Outcome::none(Status::External);
        }
        // The other rules found no candidate. The source can still show a
        // definition outside the repository.
        if outcome.status == Status::Unresolved && outcome.candidates.is_empty() {
            if let Some(external) = self.external(file, position, reference, depth) {
                return external;
            }
        }
        // A call through a second name runs the method with the first name.
        if matches!(self.family(file), Family::Ruby | Family::Php) {
            for candidate in &mut outcome.candidates {
                *candidate = self.alias_target(*candidate);
            }
            outcome.candidates.sort_unstable();
            outcome.candidates.dedup();
        }
        // By the LEGB rule, a bare Python name that its module does not bind
        // is a builtin. A definition of the same name in a different module
        // is not a candidate, unless an import binds it, which `external`
        // checks.
        if self.family(file) == Family::Python
            && outcome.basis == Some(Basis::NameOnly)
            && reference.kind == ReferenceKind::Call
            && reference.receiver.is_none()
            && reference.qualifier.is_none()
        {
            if let Some(external) = self.external(file, position, reference, depth) {
                return external;
            }
        }
        // A Python or C++ call of a class makes an object. It runs the constructor.
        if matches!(self.family(file), Family::Python | Family::C) {
            let arity = self.files[file].references[position].arity;
            outcome.candidates = outcome
                .candidates
                .iter()
                .flat_map(|id| {
                    if is_container(self.symbol(*id)) {
                        self.constructors(*id, arity)
                    } else {
                        vec![*id]
                    }
                })
                .collect();
            outcome.candidates.sort();
            outcome.candidates.dedup();
            if outcome.status == Status::UniqueCandidate && outcome.candidates.len() > 1 {
                outcome.status = Status::Ambiguous;
            }
        }
        if matches!(self.family(file), Family::Java | Family::CSharp) {
            self.keep_applicable(file, position, &mut outcome);
        }
        // The argument types select one of the overloads that the rule found.
        // The basis stays the basis of that rule. The candidates of a name or
        // of an interface are not overloads.
        let selects = outcome.status == Status::Ambiguous
            && !matches!(outcome.basis, Some(Basis::NameOnly | Basis::Implementation));
        if selects {
            let only = self
                .exact_overload(file, position, &outcome.candidates)
                .or_else(|| self.overload(file, position, &outcome.candidates));
            if let Some(only) = only {
                outcome.status = Status::UniqueCandidate;
                outcome.candidates = vec![only];
            }
        }
        // A call names the primary template. When the argument types do not
        // select an explicit specialization, the specializations are not candidates.
        if selects && outcome.status == Status::Ambiguous {
            let primary: Vec<Id> = outcome
                .candidates
                .iter()
                .copied()
                .filter(|id| !self.facts(*id).specialization)
                .collect();
            if !primary.is_empty() && primary.len() < outcome.candidates.len() {
                if primary.len() == 1 {
                    outcome.status = Status::UniqueCandidate;
                }
                outcome.candidates = primary;
            }
        }
        if selects
            && outcome.status == Status::Ambiguous
            && self.are_condition_twins(&outcome.candidates)
        {
            outcome.status = Status::UniqueCandidate;
        }
        outcome
    }

    /// Resolves one use of a name as a value in `file`. The rules are the
    /// rules of a call. The result has a candidate only when each candidate
    /// is a function or a method: a type, a constructor, and a local value
    /// give no candidate.
    fn resolve_function_reference(
        &self,
        file: usize,
        reference: &Reference,
        site: &ReferenceFacts,
    ) -> Outcome {
        let outcome = self.resolve_site(file, reference, site, 0);
        let is_function = |id: &Id| {
            let symbol = self.symbol(*id);
            matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method)
                // A member of a function value, as `handler.name` is, is not the function.
                && (reference.receiver.is_none()
                    || outcome.store_member
                    || symbol.name == reference.name)
        };
        if outcome.candidates.is_empty() || !outcome.candidates.iter().all(is_function) {
            return Outcome::none(Status::Unresolved);
        }
        // A name at a value position is a variable or a field much more
        // frequently than it is a function. The name alone is thus no
        // evidence, also when only one function has it.
        if outcome.basis == Some(Basis::NameOnly) {
            return Outcome::none(Status::Unresolved);
        }
        // A variable is a function only when it holds a function value.
        let held = outcome.basis == Some(Basis::LexicalScope)
            && outcome.candidates.iter().all(|id| {
                let facts = self.facts(*id);
                facts.named_by_binding || facts.function_value
            });
        if site.variable && !held {
            return Outcome::none(Status::Unresolved);
        }
        outcome
    }

    /// The method to which the definition gives a second name, or the
    /// definition itself when exactly one such method is not known.
    fn alias_target(&self, id: Id) -> Id {
        // The aliases of a chain have one target, thus each one is read one time.
        let mut chain: Vec<Id> = Vec::new();
        let mut seen = HashSet::new();
        let mut current = id;
        let target = loop {
            if self.facts(current).alias_of.is_none() {
                break Some(current);
            }
            if let Some(known) = self.alias_targets.read().get(&current) {
                break *known;
            }
            if !seen.insert(current) {
                break None;
            }
            chain.push(current);
            match self.aliased_method(current) {
                Some(next) => current = next,
                None => break None,
            }
        };
        let mut targets = self.alias_targets.write();
        targets.extend(chain.into_iter().map(|alias| (alias, target)));
        target.unwrap_or(id)
    }

    /// The one method that the alias `id` names. It can be an alias too.
    fn aliased_method(&self, id: Id) -> Option<Id> {
        let alias = self.facts(id).alias_of.as_ref()?;
        let owner = self.enclosing_type(&self.chain(id.0, Some(id.1)))?;
        let mut found: Vec<Id> = if self.family(id.0) == Family::Php {
            let is_named = |used: &Id| {
                let named = alias.owner.as_deref().map(|named| split_type(named).1);
                named.is_none_or(|named| self.symbol(*used).name.eq_ignore_ascii_case(&named))
            };
            self.parents(owner)
                .into_iter()
                .filter(|used| self.symbol(*used).kind == SymbolKind::Trait)
                .filter(is_named)
                .flat_map(|used| self.members(used, &alias.name, 0))
                .collect()
        } else {
            self.ruby_aliased_methods(id, owner, &alias.name)
        };
        found.sort_unstable();
        found.dedup();
        match found[..] {
            [only] => Some(only),
            _ => None,
        }
    }

    /// The methods `name` that a Ruby alias can name. `alias` takes the method
    /// that the class has at that statement. A later definition is a
    /// different method, which replaces the first one.
    fn ruby_aliased_methods(&self, id: Id, owner: Id, name: &str) -> Vec<Id> {
        let start = self.symbol(id).range.start_byte;
        let is_before =
            |method: &Id| method.0 != id.0 || self.symbol(*method).range.start_byte < start;
        let is_own = |method: &Id| {
            self.symbol(*method).container == self.symbol(id).container
                && self.facts(*method).container_path == self.facts(id).container_path
        };
        // An alias in `class << self` is a generated method of the type.
        let is_singleton = |method: Id| {
            let facts = self.facts(method);
            facts.singleton || facts.generated == Some(GeneratedFor::Type)
        };
        let singleton = is_singleton(id);
        let mut found = self.members(owner, name, 0);
        found.retain(|method| is_before(method) && (singleton || !is_singleton(*method)));
        // The class body runs from the start, thus the last definition before
        // the alias is the method.
        let last = found
            .iter()
            .filter(|method| method.0 == id.0 && is_own(method))
            .filter(|method| is_singleton(**method) == singleton)
            .max_by_key(|method| self.symbol(**method).range.start_byte);
        if let Some(last) = last {
            return vec![*last];
        }
        // The alias in a core class or module, as in `Kernel`, can name the
        // method of the core.
        let path = self.member_path(owner);
        if path.len() == 1 && path.last().is_some_and(external::is_ruby_core_class) {
            return Vec::new();
        }
        // Then each file that opens the class again, and then the parents.
        let openers = self.ruby_constants().get(&path);
        let openers = openers.map_or(&[][..], |ids| ids.as_slice());
        let own: Vec<Id> = openers
            .iter()
            .filter(|opener| opener.0 != id.0)
            .flat_map(|opener| self.members(*opener, name, 0))
            .filter(|method| method.0 != id.0 && is_own(method))
            .filter(|method| is_singleton(*method) == singleton)
            .collect();
        if !own.is_empty() {
            return own;
        }
        if found.is_empty() {
            for opener in openers {
                for parent in self.parents(*opener) {
                    found.extend(self.members(parent, name, 0));
                }
            }
            found.retain(|method| singleton || !is_singleton(*method));
        }
        found
    }

    /// Resolves a PHP name that no definition has with the same case. PHP does
    /// not compare the case of the names of functions, methods, and classes.
    fn with_php_spellings(
        &self,
        file: usize,
        reference: &Reference,
        site: &ReferenceFacts,
        depth: usize,
    ) -> Option<Outcome> {
        let spellings = self
            .php_spellings()
            .get(&reference.name.to_ascii_lowercase())?;
        let mut found: Vec<Outcome> = spellings
            .iter()
            .filter(|name| **name != reference.name)
            .map(|name| {
                let other = Reference {
                    name: name.to_string(),
                    ..reference.clone()
                };
                self.resolve_site(file, &other, site, depth)
            })
            .filter(|outcome| !outcome.candidates.is_empty())
            .collect();
        if found.len() > 1 {
            let candidates = found.iter().flat_map(|outcome| outcome.candidates.clone());
            let mut candidates: Vec<Id> = candidates.collect();
            candidates.sort_unstable();
            candidates.dedup();
            return Some(Outcome::offered(Basis::NameOnly, candidates));
        }
        found.pop()
    }

    /// The names of the PHP functions, methods, and types, by the name in
    /// lower case.
    fn php_spellings(&self) -> &HashMap<String, BTreeSet<&'a str>> {
        self.php_spellings.get_or_init(|| {
            let mut found: HashMap<String, BTreeSet<&'a str>> = HashMap::new();
            for facts in self
                .files
                .iter()
                .filter(|facts| facts.language == Language::Php)
            {
                for symbol in &facts.symbols {
                    if is_callable(symbol) || is_container(symbol) {
                        let names = found.entry(symbol.name.to_ascii_lowercase()).or_default();
                        names.insert(&symbol.name);
                    }
                }
            }
            found
        })
    }

    /// The component that a JSX element renders: a function, or a class that
    /// the file defines or imports.
    fn component(
        &self,
        file: usize,
        reference: &Reference,
        site: &ReferenceFacts,
        depth: usize,
    ) -> Outcome {
        let call = ReferenceFacts {
            component: false,
            ..site.clone()
        };
        let called = self.resolve_site(file, reference, &call, depth);
        if !called.candidates.is_empty() || called.status == Status::External {
            return called;
        }
        let qualifier = match (&reference.receiver, &reference.qualifier) {
            (None, None) => None,
            (Some(Receiver::Name(name)), None) => Some(name.as_str()),
            _ => return called,
        };
        let chain = self.chain(file, site.owner);
        let first = qualifier.unwrap_or(&reference.name);
        let is_import = |name: &str| self.is_import_qualifier(name, file);
        if self.is_local_value(&chain, file, first, site.start_byte)
            || qualifier.is_some_and(|name| !is_import(name))
        {
            return called;
        }
        let classes = self.types_near(&reference.name, qualifier, file);
        let found: Vec<Id> = classes
            .into_iter()
            .flatten()
            .filter(|id| self.symbol(*id).kind == SymbolKind::Class)
            .flat_map(|class| self.constructors(class, reference.arity))
            .collect();
        Outcome::of(Basis::QualifiedPath, found).unwrap_or(called)
    }

    /// A member of the enclosing type with the name `outer`.
    fn on_outer_object(&self, chain: &[Id], outer: &str, name: &str, arity: usize) -> Outcome {
        let outer = segments(outer).last().copied().unwrap_or(outer);
        let mut seen = HashSet::new();
        let mut next = self.enclosing_type(chain);
        while let Some(owner) = next.filter(|owner| seen.insert(*owner)) {
            if self.symbol(owner).name == outer {
                let members = self.members(owner, name, arity);
                return Outcome::of(Basis::EnclosingType, members)
                    .unwrap_or_else(|| Outcome::none(Status::Unresolved));
            }
            next = self.outer_type(owner);
        }
        Outcome::none(Status::Unresolved)
    }

    /// Tells if a call names a type parameter where a type stands, as `T` in
    /// `T::make()` and in C# `new T()`. In TypeScript and Python, a value with
    /// the name is not the type parameter.
    fn names_type_parameter(&self, file: usize, reference: &Reference, at: usize) -> bool {
        let typed = matches!(
            self.family(file),
            Family::Java | Family::CSharp | Family::C | Family::Go | Family::Rust
        );
        let name = match (&reference.receiver, &reference.qualifier) {
            (None, Some(qualifier)) => qualifier.split("::").next().unwrap_or_default(),
            (None, None) if reference.kind == ReferenceKind::Construct => &reference.name,
            _ => return false,
        };
        typed && self.is_type_parameter(file, name, at)
    }

    /// Resolves one reference by the rules. `site` has the facts of the reference.
    fn resolve_site(
        &self,
        file: usize,
        reference: &Reference,
        site: &ReferenceFacts,
        depth: usize,
    ) -> Outcome {
        if site.component {
            return self.component(file, reference, site, depth);
        }
        let name = reference.name.as_str();
        let arity = reference.arity;
        if self.names_type_parameter(file, reference, site.start_byte) {
            return Outcome::none(Status::Unresolved);
        }
        // A Ruby method does not inherit methods from enclosing modules.
        // Only lexical definitions, locals or imports of this name can
        // require a longer chain for a bare call in a class.
        if self.family(file) == Family::Ruby
            && reference.kind == ReferenceKind::Call
            && reference.receiver.is_none()
            && reference.qualifier.is_none()
            && site.path.is_none()
            && !self.ruby_lexical.contains(&(file, name))
            && self.locals_named(file, name).next().is_none()
            && self.imports_named(file, name).next().is_none()
        {
            if let Some(method) = site.owner {
                let id = (file, method);
                if let Some(parent) = self.facts(id).parent {
                    let class = (file, parent);
                    if self.symbol(class).kind == SymbolKind::Class {
                        return self.bare(file, reference, &[id, class], site);
                    }
                }
            }
        }
        let chain = self.chain(file, site.owner);
        if reference.kind == ReferenceKind::Construct {
            // PHP `new self` and `new static` make an object of the enclosing class.
            let types = if ["self", "static"].contains(&name) {
                Arc::new(self.enclosing_type(&chain).into_iter().collect())
            } else {
                let path = site.path.as_ref().or(reference.qualifier.as_ref());
                self.types(name, path.map(String::as_str), file)
            };
            let nullable = site.nullable_target;
            let only_classes = !types.is_empty()
                && types
                    .iter()
                    .all(|owner| self.symbol(*owner).kind == SymbolKind::Class);
            if nullable && !only_classes {
                return Outcome::none(Status::Unresolved);
            }
            let found: Vec<Id> = types
                .iter()
                .flat_map(|owner| self.constructors(*owner, arity))
                .collect();
            return Outcome::of(Basis::QualifiedPath, found)
                .unwrap_or_else(|| Outcome::none(Status::Unresolved));
        }
        match &reference.receiver {
            Some(Receiver::SelfValue) => {
                let Some(owner) = self.enclosing_type(&chain) else {
                    return Outcome::none(Status::Unresolved);
                };
                // C# `: this(...)` calls a different constructor of the class.
                if self.family(file) == Family::CSharp && name == "this" {
                    let found: Vec<Id> = self
                        .own_constructors(owner, arity)
                        .into_iter()
                        .filter(|id| Some(id) != chain.first())
                        .collect();
                    return Outcome::of(Basis::EnclosingType, found)
                        .unwrap_or_else(|| Outcome::none(Status::Unresolved));
                }
                // Ruby `self.new` in a class method makes an object of the class.
                if self.family(file) == Family::Ruby && name == "new" {
                    return Outcome::of(Basis::EnclosingType, self.constructors(owner, arity))
                        .unwrap_or_else(|| Outcome::none(Status::Unresolved));
                }
                // `self.clone()` with `self: &Arc<Self>` calls `Arc::clone`.
                if self.family(file) == Family::Rust
                    && self.self_parameter_wrapper(file, &chain).is_some()
                    && self.is_wrapper_method(file, &chain, name)
                {
                    return Outcome::none(Status::External);
                }
                let mut members = self.defined_members(owner, name, arity, file);
                if chain.first() == Some(&owner) {
                    members.retain(|id| self.is_defined(*id, file, reference, site.start_byte));
                }
                Outcome::of(Basis::EnclosingType, members).unwrap_or_else(|| {
                    Outcome::offered(Basis::NameOnly, self.methods_by_name(name, file))
                })
            }
            Some(Receiver::Super) => {
                let Some(owner) = self.enclosing_type(&chain) else {
                    return Outcome::none(Status::Unresolved);
                };
                let mut parents = self.parents(owner);
                // PHP `parent::name()` names a method of the parent class.
                if self.family(file) == Family::Php {
                    parents.retain(|parent| self.symbol(*parent).kind != SymbolKind::Trait);
                }
                let method = chain.first().map(|id| self.symbol(*id));
                let found: Vec<Id> = if ["super", "base"].contains(&name) {
                    match method {
                        Some(method) if method.kind == SymbolKind::Constructor => parents
                            .iter()
                            .filter(|parent| {
                                !matches!(
                                    self.symbol(**parent).kind,
                                    SymbolKind::Interface | SymbolKind::Trait
                                )
                            })
                            .flat_map(|parent| self.constructors(*parent, arity))
                            .collect(),
                        Some(method) => parents
                            .iter()
                            .flat_map(|parent| self.members(*parent, &method.name, arity))
                            .collect(),
                        None => Vec::new(),
                    }
                } else {
                    parents
                        .iter()
                        .flat_map(|parent| self.members(*parent, name, arity))
                        .collect()
                };
                Outcome::of(Basis::EnclosingType, found)
                    .unwrap_or_else(|| Outcome::none(Status::Unresolved))
            }
            Some(Receiver::Name(receiver)) => {
                self.with_receiver(file, reference, &chain, receiver, site.start_byte, depth)
            }
            Some(Receiver::Expression) => {
                // A receiver that is a call has the type of the result of that call.
                let receiver = site.receiver;
                let call =
                    receiver.and_then(|(start, end)| self.reference_spanning(file, start, end));
                if let Some(store) = call.and_then(|call| self.store_call(file, call)) {
                    return self.store_member(store, name);
                }
                // A receiver that is a chain of names has the declared type
                // of its last field.
                let types = match call {
                    _ if site.receiver_type.is_some() => site
                        .receiver_type
                        .as_deref()
                        .map(|text| self.declared_types(text, file, site.start_byte, false)),
                    Some(call) => self.result_types(file, call, depth + 1),
                    // `values[i]` is one element of a declared slice, array,
                    // or list. A map gives no type.
                    None if site.receiver_indexed => site.receiver_path.as_ref().and_then(|path| {
                        let at = Some(site.start_byte);
                        self.path_types(file, &chain, path, true, at, depth + 1)
                    }),
                    None => match site.receiver_path.as_deref() {
                        // C++ `name.reset()` can call a smart pointer, and the
                        // extraction gives no name for the receiver. A member
                        // with a declared type that is not a pointer is an
                        // object, thus the call is a call of that type.
                        Some([name]) if !self.is_ruby_instance_variable(file, name) => self
                            .own_field(file, &chain, name)
                            .filter(|(declared, _)| !declared.contains('*'))
                            .map(|(declared, text_file)| {
                                self.types_of_text(declared, text_file, false)
                            }),
                        Some(path) => {
                            let at = Some(site.start_byte);
                            // In C and C++ the member after `.` of a field that
                            // has a pointer type belongs to the pointer, which
                            // can be a smart pointer. It is not a member of the pointee.
                            let pointer = self.family(file) == Family::C
                                && !site.arrow
                                && self.ends_in_pointer(file, &chain, path, at, depth);
                            if pointer {
                                None
                            } else {
                                self.path_types(file, &chain, path, false, at, depth + 1)
                            }
                        }
                        None => None,
                    },
                };
                match types {
                    Some(types) => {
                        self.on_types(&types, name, arity, Basis::ReceiverDeclaredType, file)
                    }
                    None => Outcome::offered(Basis::NameOnly, self.methods_by_name(name, file)),
                }
            }
            None => match site.path.as_ref().or(reference.qualifier.as_ref()) {
                Some(qualifier) => {
                    // Java `Type.this` is the object of the type `Type` that
                    // contains the call.
                    let outer = qualifier
                        .strip_suffix(".this")
                        .filter(|_| self.family(file) == Family::Java);
                    if let Some(outer) = outer {
                        return self.on_outer_object(&chain, outer, name, arity);
                    }
                    // A chain of names that starts at a local name or at the
                    // object is a value, not a path of a module.
                    let at = Some(site.start_byte);
                    let path = name_path(qualifier).filter(|path| {
                        path.len() > 1
                            && (SELF_WORDS.contains(&path[0].as_str())
                                || self.local(&chain, file, &path[0], at).is_some()
                                || self.own_field(file, &chain, &path[0]).is_some())
                    });
                    match path {
                        Some(path) => {
                            match self.path_types(file, &chain, &path, false, at, depth + 1) {
                                Some(types) => self.on_types(
                                    &types,
                                    name,
                                    arity,
                                    Basis::ReceiverDeclaredType,
                                    file,
                                ),
                                None => Outcome::offered(
                                    Basis::NameOnly,
                                    self.methods_by_name(name, file),
                                ),
                            }
                        }
                        None => self.with_qualifier(file, reference, qualifier, &chain, site),
                    }
                }
                None => self.bare(file, reference, &chain, site),
            },
        }
    }
}

/// A character that can be in a name.
fn is_name_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// The name and the type arguments of a generic type, as `Entry` and `Handle`
/// of `&mut Entry<'a, Handle>` and of Go `*Entry[Handle]`. A lifetime is not a
/// type argument.
fn type_arguments(text: &str) -> Option<(String, Vec<&str>)> {
    let text = text.trim_end_matches(|character: char| {
        character.is_whitespace() || ['*', '&', '?'].contains(&character)
    });
    let text = text.trim_start_matches(['*', '&']);
    let (open, close) = match text.ends_with(']') {
        true => ('[', ']'),
        false => ('<', '>'),
    };
    let (generic, arguments) = text.split_once(open)?;
    let arguments = arguments.strip_suffix(close)?;
    // The mark of a function type is not the end of a list.
    if generic.trim().is_empty() || arguments.contains("->") || arguments.contains("=>") {
        return None;
    }
    let arguments = split_list(arguments)
        .into_iter()
        .filter(|argument| !argument.starts_with('\''))
        .collect();
    Some((split_type(generic).1, arguments))
}

/// The type of an argument that a parameter of the type `text` takes. A C++
/// parameter `const T&` and a parameter `T` take a value of the type `T`.
fn value_type(text: &str) -> String {
    let value = text.trim_end_matches('&');
    match value.strip_prefix("const ") {
        Some(plain) if !value.contains('*') => plain.to_string(),
        _ => value.to_string(),
    }
}

/// Gives each reference its resolution. Call `link_files` and
/// `resolve_imports` first. The function puts `files` in path order, thus the
/// result does not depend on the order of the input.
pub fn resolve_references(files: &mut [FileSymbols]) {
    resolve_references_with(files, &Manifests::default());
}

/// Removes each use of a name as a value that cannot name a function, before
/// the resolution. A candidate of a use is a function or a method. It has the
/// name of the use, or an export or an import gives it a different name.
/// Most uses name a field or a variable, and their facts use much memory.
fn drop_values_that_name_no_function(files: &mut [FileSymbols]) {
    let kept: Vec<Option<Vec<bool>>> = {
        // The names that a function or a method can have in some file: its
        // own name, a name that its module exports it under, and the local
        // name of an import of such a name.
        let mut functions: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for facts in files.iter() {
            for store in &facts.stores {
                functions.extend(store.members.keys().map(String::as_str));
            }
            for (symbol, link) in facts.symbols.iter().zip(&facts.link_facts) {
                if matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method) {
                    functions.insert(symbol.name.as_str());
                    functions.extend(link.export_aliases.iter().map(String::as_str));
                }
            }
        }
        // An import can give a new name to a name that a different import
        // gave. The search goes from each name to the local names that the
        // imports give it, and it reads each name one time, thus a long chain
        // of such imports costs linear time. The default export of a module
        // has no name of its own, thus an import or an export that gives it a
        // name starts a chain.
        let mut renames: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut pending: Vec<&str> = functions.iter().copied().collect();
        for binding in files.iter().flat_map(|facts| &facts.imports) {
            let names = (
                binding.imported_name.as_deref(),
                binding.local_name.as_deref(),
            );
            let (Some(source), Some(local)) = names else {
                continue;
            };
            if source == "default" {
                if functions.insert(local) {
                    pending.push(local);
                }
            } else if source != local {
                renames.entry(source).or_default().push(local);
            }
        }
        while let Some(name) = pending.pop() {
            for local in renames.get(name).into_iter().flatten() {
                if functions.insert(local) {
                    pending.push(local);
                }
            }
        }
        files
            .par_iter()
            .map(|facts| {
                if facts.value_sites.is_empty() {
                    return None;
                }
                // The local names of the imports that bind a module of the
                // repository or its default export. The value of such a name
                // can be a function, and its name is not known here.
                let imported: std::collections::HashSet<&str> = facts
                    .imports
                    .iter()
                    .filter(|binding| {
                        let in_repository = !matches!(
                            binding.target_file,
                            ImportTarget::External | ImportTarget::Unresolved
                        );
                        let source = binding.imported_name.as_deref();
                        in_repository
                            && source.is_none_or(|source| ["default", "*"].contains(&source))
                    })
                    .filter_map(|binding| binding.local_name.as_deref())
                    .collect();
                let sites = &facts.value_sites;
                let can_name_a_function = |position: usize| {
                    // A PHP variable has `$` before the name of the function value that it holds.
                    let name = sites.name(position).trim_start_matches('$');
                    functions.contains(name) || (sites.is_bare(position) && imported.contains(name))
                };
                Some((0..sites.len()).map(can_name_a_function).collect())
            })
            .collect()
    };
    for (file, kept) in files.iter_mut().zip(kept) {
        if let Some(kept) = kept {
            file.value_sites.retain(|position| kept[position]);
        }
    }
}

/// Like `resolve_references`. The manifests give the dependencies that Rust
/// source can name without an import.
pub fn resolve_references_with(files: &mut [FileSymbols], manifests: &Manifests) {
    files.sort_by(|left, right| left.file.cmp(&right.file));
    drop_values_that_name_no_function(files);
    // The function references of a file. `None` means that this is a second
    // resolution: the uses are not there, and the list of the file stays.
    struct Resolutions {
        calls: Vec<Resolution>,
        values: Option<Vec<Reference>>,
        /// The `supertype_keys` of each type that has a supertype.
        supertypes: Vec<(usize, Vec<Arc<[SharedStr]>>)>,
    }
    let (resolutions, not_resolved): (Vec<Resolutions>, Vec<usize>) = {
        let resolver = Resolver::new(files, manifests);
        let keys = |ids: &[Id]| {
            let mut keys: Vec<SharedStr> = ids
                .iter()
                .map(|id| resolver.symbol(*id).key.clone())
                .collect();
            keys.sort();
            keys
        };
        let resolution = |outcome: Outcome| Resolution {
            superseded: keys(&outcome.superseded),
            status: outcome.status,
            basis: outcome.basis,
            candidates: keys(&outcome.candidates),
        };
        let resolutions = (0..files.len())
            .into_par_iter()
            .map(|file| {
                let calls = (0..files[file].references.len())
                    .map(|position| resolution(resolver.resolve(file, position, 0)))
                    .collect();
                let facts = &files[file];
                let sites = &facts.value_sites;
                let has_sites = !sites.is_empty() || facts.function_references.is_empty();
                let values = has_sites.then(|| {
                    let path = SharedStr::from(facts.file.as_str());
                    (0..sites.len())
                        .filter_map(|position| {
                            let (mut reference, site) =
                                sites.reference(position, &path, &facts.symbols);
                            let outcome =
                                resolver.resolve_function_reference(file, &reference, &site);
                            // A use of a name that is not a function has no
                            // candidate. The index does not keep it.
                            if outcome.candidates.is_empty() {
                                return None;
                            }
                            reference.resolution = resolution(outcome);
                            Some(reference)
                        })
                        .collect()
                });
                let supertypes = (0..facts.symbols.len())
                    .filter(|position| !facts.symbols[*position].supertypes.is_empty())
                    .map(|position| {
                        let types = resolver.supertypes((file, position));
                        let keys = types.iter().map(|ids| resolver.shared_keys(ids));
                        (position, keys.collect())
                    })
                    .collect();
                Resolutions {
                    calls,
                    values,
                    supertypes,
                }
            })
            .collect();
        (
            resolutions,
            resolver.export_tables().not_resolved().to_vec(),
        )
    };
    for position in not_resolved {
        files[position].barrel_not_resolved = true;
    }
    for (file, resolved) in files.iter_mut().zip(resolutions) {
        for (reference, resolution) in file.references.iter_mut().zip(resolved.calls) {
            reference.resolution = resolution;
        }
        if let Some(values) = resolved.values {
            file.function_references = values;
        }
        for (position, keys) in resolved.supertypes {
            file.link_facts[position].supertype_keys = keys;
        }
        file.value_sites = ValueSites::default();
    }
}

#[cfg(test)]
mod tests {
    use super::testing::rows;

    #[test]
    fn sorted_positions_between_two_keys_are_in_key_order_then_source_order() {
        // The spans of a chain of calls: each call starts at byte 0.
        let spans = [(0, 9), (0, 4), (5, 9), (0, 4), (0, 12)];
        let table = super::SortedPositions::new(spans.iter().copied());
        assert_eq!(table.between(&(0, 0), &(0, 9)), [1, 3, 0]);
        assert_eq!(table.between(&(0, 0), &(0, 12)), [1, 3, 0, 4]);
        assert_eq!(table.between(&(0, 5), &(0, 8)), [] as [usize; 0]);
        assert_eq!(table.between(&(5, 0), &(5, 9)), [2]);
        assert_eq!(table.between(&(0, 9), &(0, 4)), [] as [usize; 0]);
    }

    #[test]
    fn sorted_positions_give_each_key_once_with_its_positions_in_source_order() {
        let starts = [40, 10, 40, 25, 10, 40];
        let table = super::SortedPositions::new(starts.iter().copied());
        let groups: Vec<(usize, Vec<usize>)> = table
            .groups()
            .map(|(key, positions)| (*key, positions.to_vec()))
            .collect();
        assert_eq!(
            groups,
            [(10, vec![1, 4]), (25, vec![3]), (40, vec![0, 2, 5])]
        );
        let empty = super::SortedPositions::<usize>::new(std::iter::empty());
        assert_eq!(empty.groups().count(), 0);
    }

    #[test]
    fn sorted_positions_give_the_positions_of_a_key_in_source_order() {
        use std::cmp::Ordering;
        let starts = [40, 10, 40, 25, 10, 40];
        let table = super::SortedPositions::new(starts.iter().copied());
        let at = |start: usize| table.matching(|key| key.cmp(&start)).to_vec();
        assert_eq!(at(10), [1, 4]);
        assert_eq!(at(25), [3]);
        assert_eq!(at(40), [0, 2, 5]);
        assert!(at(0).is_empty());
        assert!(at(30).is_empty());
        assert!(at(99).is_empty());
        let empty = super::SortedPositions::<usize>::new(std::iter::empty());
        assert!(empty.matching(|_| Ordering::Equal).is_empty());
        let owned = [
            ("b", Some(1)),
            ("a", None),
            ("b", Some(1)),
            ("b", None),
            ("a", None),
        ];
        let table = super::SortedPositions::new(owned.iter().copied());
        let named = |name: &str, owner: Option<usize>| {
            table.matching(|key| key.cmp(&(name, owner))).to_vec()
        };
        assert_eq!(named("a", None), [1, 4]);
        assert_eq!(named("b", Some(1)), [0, 2]);
        assert_eq!(named("b", None), [3]);
        assert!(named("b", Some(2)).is_empty());
        assert!(named("c", None).is_empty());
    }

    /// The rows of the calls of `name`.
    fn rows_of(files: &[(&str, &str)], file: &str, name: &str) -> Vec<String> {
        rows(files, file)
            .into_iter()
            .filter(|row| {
                let callee = row.split(' ').nth(1).unwrap_or_default();
                callee.ends_with(&format!(".{name}")) || callee.ends_with(&format!(":{name}"))
            })
            .map(|row| {
                let mut parts = row.splitn(3, ' ');
                let line = parts.next().unwrap_or_default();
                let outcome = parts.nth(1).unwrap_or_default();
                format!("{line} {outcome}")
            })
            .collect()
    }

    #[test]
    fn test_names_from_a_tuple_of_values_are_not_results_rust() {
        let source = "pub enum Query {\n    Nothing,\n}\n\nimpl Query {\n    fn or(left: u32) -> u32 {\n        left\n    }\n\n    fn union(&self) -> u32 {\n        use self::Query::*;\n        let (or, other) = (Query::or, 1);\n        or(other)\n    }\n}\n";
        assert_eq!(
            rows(&[("a.rs", source)], "a.rs"),
            // `or` is the local variable, not the function of the wildcard.
            ["13 Query.union>or Unresolved - []"]
        );
    }

    #[test]
    fn test_field_receiver_typescript() {
        let source = "class Item {\n  name(): string {\n    return \"\";\n  }\n}\n\ninterface Holder {\n  item: Item;\n}\n\nclass Cart {\n  private lead: Item;\n  private items: Item[];\n  private more: Array<Item>;\n  private maybe?: Item;\n  private opt: Item | undefined;\n  handler = (): number => 1;\n\n  constructor(private holder: Holder, plain: Holder) {}\n\n  run(h: Holder): void {\n    this.lead.name();\n    for (const item of this.items) {\n      item.name();\n    }\n    for (const other of this.more) {\n      other.name();\n    }\n    this.maybe.name();\n    this.opt.name();\n    h.item.name();\n    this.holder.item.name();\n    this.items.name();\n    this.plain.name();\n  }\n}\n";
        let found = "UniqueCandidate ReceiverDeclaredType [a.ts#Item.name]";
        assert_eq!(
            rows_of(&[("a.ts", source)], "a.ts", "name"),
            [
                format!("22 {found}"),
                format!("24 {found}"),
                format!("27 {found}"),
                format!("29 {found}"),
                format!("30 {found}"),
                format!("31 {found}"),
                format!("32 {found}"),
                "33 Unresolved - []".to_string(),
                "34 Ambiguous NameOnly [a.ts#Item.name]".to_string(),
            ]
        );
        // A field does not change the key of a function with the same name.
        let keys = crate::index::extract::testing::keys(crate::core::Language::TypeScript, source);
        assert!(keys.contains(&"file#Cart.handler".to_string()), "{keys:?}");
        assert!(!keys.iter().any(|key| key.contains('~')), "{keys:?}");
    }

    #[test]
    fn test_python_stub_is_the_module_when_no_source_file_exists() {
        let files = [
            ("pkg/__init__.py", ""),
            ("pkg/_native.pyi", "def fast() -> int: ...\n"),
            ("pkg/both.py", "def slow():\n    return 1\n"),
            ("pkg/both.pyi", "def slow() -> int: ...\n"),
            (
                "main.py",
                "from pkg._native import fast\nfrom pkg.both import slow\n\ndef run():\n    return fast() + slow()\n",
            ),
        ];
        assert_eq!(
            rows(&files, "main.py"),
            [
                "5 run>fast UniqueCandidate ImportedName [pkg/_native.pyi#fast]",
                "5 run>slow UniqueCandidate ImportedName [pkg/both.py#slow]",
            ]
        );
    }

    #[test]
    fn test_field_receiver_python() {
        let source = "class Item:\n    def name(self):\n        return \"\"\n\n\nclass Cart:\n    lead: Item\n    items: list[Item]\n    maybe: Optional[Item]\n    quoted: \"Item\"\n\n    def __init__(self):\n        self.made = Item()\n        self.typed: Item = build()\n        self.other = build()\n        self.count = 0\n\n    def run(self):\n        self.lead.name()\n        self.made.name()\n        self.typed.name()\n        self.other.name()\n        self.maybe.name()\n        self.quoted.name()\n        for item in self.items:\n            item.name()\n        self.items.name()\n        self.count.name()\n";
        let found = "UniqueCandidate ReceiverDeclaredType [a.py#Item.name]";
        assert_eq!(
            rows_of(&[("a.py", source)], "a.py", "name"),
            [
                format!("19 {found}"),
                format!("20 {found}"),
                format!("21 {found}"),
                "22 Unresolved - []".to_string(),
                format!("23 {found}"),
                format!("24 {found}"),
                format!("26 {found}"),
                "27 Unresolved - []".to_string(),
                "28 Ambiguous NameOnly [a.py#Item.name]".to_string(),
            ]
        );
    }

    #[test]
    fn test_index_of_a_declared_collection_gives_the_element() {
        let go = "package shop\n\ntype Item struct{}\n\nfunc (i *Item) Name() string { return \"\" }\n\ntype byName []*Item\n\nfunc (c byName) Less(i, j int) bool { return c[i].Name() < c[j].Name() }\n\ntype Cart struct {\n\titems []*Item\n\tnamed map[string]*Item\n}\n\nfunc (c *Cart) Run(list []*Item) {\n\tlist[0].Name()\n\tc.items[1].Name()\n\tc.named[\"a\"].Name()\n}\n";
        let found = "UniqueCandidate ReceiverDeclaredType [a.go#Item.Name]";
        assert_eq!(
            rows_of(&[("a.go", go)], "a.go", "Name"),
            [
                format!("9 {found}"),
                format!("9 {found}"),
                format!("17 {found}"),
                format!("18 {found}"),
                "19 Unresolved - []".to_string(),
            ]
        );
        let typescript = "class Item {\n  name(): string {\n    return \"\";\n  }\n}\n\nfunction run(xs: Item[], m: Map<string, Item>): void {\n  xs[0].name();\n  m[\"a\"].name();\n}\n";
        assert_eq!(
            rows_of(&[("a.ts", typescript)], "a.ts", "name"),
            [
                "8 UniqueCandidate ReceiverDeclaredType [a.ts#Item.name]",
                "9 Unresolved - []",
            ]
        );
        let python = "class Item:\n    def name(self):\n        return \"\"\n\n\ndef run(xs: list[Item], d: dict[str, Item]):\n    xs[0].name()\n    d[\"a\"].name()\n";
        assert_eq!(
            rows_of(&[("a.py", python)], "a.py", "name"),
            [
                "7 UniqueCandidate ReceiverDeclaredType [a.py#Item.name]",
                "8 Unresolved - []",
            ]
        );
        let rust = "pub struct Item;\n\nimpl Item {\n    pub fn name(&self) -> u32 {\n        1\n    }\n}\n\nfn run(v: Vec<Item>, s: &[Item]) -> u32 {\n    v[0].name() + s[1].name()\n}\n";
        let found = "UniqueCandidate ReceiverDeclaredType [a.rs#Item.name]";
        assert_eq!(
            rows_of(&[("a.rs", rust)], "a.rs", "name"),
            [format!("10 {found}"), format!("10 {found}")]
        );
    }

    #[test]
    fn test_union_of_two_types_gives_no_edge() {
        let python = "class Item:\n    def name(self):\n        return \"\"\n\n\nclass Other:\n    pass\n\n\ndef run(\n    one: Item | Other,\n    many: list[\n        Other\n        | Item\n    ],\n    maybe: Item | None,\n):\n    one.name()\n    many[0].name()\n    maybe.name()\n";
        assert_eq!(
            rows_of(&[("a.py", python)], "a.py", "name"),
            [
                "18 Unresolved - []",
                "19 Unresolved - []",
                "20 UniqueCandidate ReceiverDeclaredType [a.py#Item.name]",
            ]
        );
        let typescript = "class Item {\n  name(): string {\n    return \"\";\n  }\n}\n\nclass Other {}\n\nfunction run(one: Item | Other, many: Array<Item | Other>): void {\n  one.name();\n  many[0].name();\n}\n";
        assert_eq!(
            rows_of(&[("a.ts", typescript)], "a.ts", "name"),
            ["10 Unresolved - []", "11 Unresolved - []"]
        );
    }

    #[test]
    fn test_field_receiver_rust() {
        let source = "pub struct Item;\n\nimpl Item {\n    pub fn name(&self) -> u32 {\n        1\n    }\n}\n\npub struct Cart {\n    lead: Item,\n    items: Vec<Item>,\n    boxed: Option<Item>,\n}\n\nimpl Cart {\n    fn find(&self) -> (Item, u32) {\n        (Item, 1)\n    }\n\n    fn load(&self) -> Result<Item, String> {\n        Ok(Item)\n    }\n\n    fn run(&self) -> Result<u32, String> {\n        self.lead.name();\n        for item in &self.items {\n            item.name();\n        }\n        let (found, _) = self.find();\n        found.name();\n        let loaded = self.load()?;\n        loaded.name();\n        let kept = self.load();\n        kept.name();\n        self.boxed.name();\n        self.items.name();\n        Ok(1)\n    }\n}\n";
        assert_eq!(
            rows_of(&[("a.rs", source)], "a.rs", "name"),
            [
                "25 UniqueCandidate ReceiverDeclaredType [a.rs#Item.name]",
                "27 UniqueCandidate ReceiverDeclaredType [a.rs#Item.name]",
                "30 UniqueCandidate ReceiverDeclaredType [a.rs#Item.name]",
                "32 UniqueCandidate ReceiverDeclaredType [a.rs#Item.name]",
                "34 Ambiguous NameOnly [a.rs#Item.name]",
                "35 Unresolved - []",
                "36 Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_qualified_path_rust() {
        let files = [
            ("Cargo.toml", "[package]\nname = \"shop\"\n"),
            ("src/lib.rs", "pub mod other;\npub mod deep;\npub mod caller;\n"),
            ("src/other.rs", "pub fn thing() {}\n\npub struct Cart;\n\nimpl Cart {\n    pub fn open() {}\n}\n"),
            ("src/deep/mod.rs", "pub mod inner;\n\npub fn thing() {}\n"),
            ("src/deep/inner.rs", "pub fn leaf() {\n    super::thing();\n    super::super::other::thing();\n}\n\npub mod nested {\n    pub fn twig() {}\n}\n"),
            (
                "src/caller.rs",
                "fn run() {\n    crate::other::thing();\n    crate::deep::inner::leaf();\n    crate::deep::inner::nested::twig();\n    crate::other::Cart::open();\n    crate::other::missing();\n    crate::other::Gone::open();\n    serde::other::thing();\n}\n",
            ),
            ("tests/it.rs", "fn check() {\n    shop::other::thing();\n    shop::deep::inner::leaf();\n}\n"),
        ];
        assert_eq!(
            rows(&files, "src/caller.rs"),
            [
                "2 run>crate::other::thing UniqueCandidate QualifiedPath [src/other.rs#thing]",
                "3 run>crate::deep::inner::leaf UniqueCandidate QualifiedPath [src/deep/inner.rs#leaf]",
                "4 run>crate::deep::inner::nested::twig UniqueCandidate QualifiedPath [src/deep/inner.rs#nested.twig]",
                "5 run>crate::other::Cart::open UniqueCandidate QualifiedPath [src/other.rs#Cart.open]",
                "6 run>crate::other::missing Unresolved - []",
                "7 run>crate::other::Gone::open Unresolved - []",
                "8 run>serde::other::thing Unresolved - []",
            ]
        );
        assert_eq!(
            rows(&files, "tests/it.rs"),
            [
                "2 check>shop::other::thing UniqueCandidate QualifiedPath [src/other.rs#thing]",
                "3 check>shop::deep::inner::leaf UniqueCandidate QualifiedPath [src/deep/inner.rs#leaf]",
            ]
        );
        assert_eq!(
            rows(&files, "src/deep/inner.rs"),
            [
                "2 leaf>super::thing UniqueCandidate QualifiedPath [src/deep/mod.rs#thing]",
                "3 leaf>super::super::other::thing UniqueCandidate QualifiedPath [src/other.rs#thing]",
            ]
        );
    }

    #[test]
    fn test_qualified_path_java() {
        let files = [
            ("a/Tool.java", "package shop.a;\n\npublic class Tool {\n    public static int run() {\n        return 1;\n    }\n}\n"),
            ("b/Tool.java", "package shop.b;\n\npublic class Tool {\n    public static int run() {\n        return 2;\n    }\n}\n"),
            ("c/Main.java", "package shop.c;\n\npublic class Main {\n    int go() {\n        return shop.b.Tool.run() + shop.gone.Tool.run();\n    }\n}\n"),
        ];
        assert_eq!(
            rows(&files, "c/Main.java"),
            [
                "5 Main.go>shop.b.Tool::run UniqueCandidate QualifiedPath [b/Tool.java#Tool.run]",
                "5 Main.go>shop.gone.Tool::run Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_qualified_path_csharp() {
        let files = [
            ("a/Tool.cs", "namespace Shop.A\n{\n    public static class Tool\n    {\n        public static int Run() { return 1; }\n    }\n}\n"),
            ("b/Tool.cs", "namespace Shop.B\n{\n    public static class Tool\n    {\n        public static int Run() { return 2; }\n    }\n}\n"),
            ("c/Main.cs", "namespace Shop.C\n{\n    public class Main\n    {\n        int Go() { return Shop.B.Tool.Run() + Shop.Gone.Tool.Run(); }\n    }\n}\n"),
        ];
        assert_eq!(
            rows(&files, "c/Main.cs"),
            [
                "5 Shop.C.Main.Go>Shop.B.Tool::Run UniqueCandidate QualifiedPath [b/Tool.cs#Shop.B.Tool.Run]",
                "5 Shop.C.Main.Go>Shop.Gone.Tool::Run Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_qualified_path_php() {
        let files = [
            ("a/tool.php", "<?php\nnamespace Shop\\A;\n\nfunction run() { return 1; }\n"),
            ("b/tool.php", "<?php\nnamespace Shop\\B;\n\nfunction run() { return 2; }\n"),
            ("c/main.php", "<?php\nnamespace Shop\\C;\n\nfunction go() {\n    return \\Shop\\B\\run() + \\Shop\\Gone\\run();\n}\n"),
        ];
        assert_eq!(
            rows(&files, "c/main.php"),
            [
                "5 go>\\Shop\\B::run UniqueCandidate QualifiedPath [b/tool.php#run]",
                "5 go>\\Shop\\Gone::run Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_qualified_path_cpp() {
        let files = [
            ("a.cpp", "namespace shop {\nnamespace a {\nint run() { return 1; }\n}\n}\n"),
            ("a.hpp", "namespace shop {\nnamespace a {\nint run();\n}\n}\n"),
            ("b.cpp", "namespace shop {\nnamespace b {\nint run() { return 2; }\n}\n}\n"),
            ("b.hpp", "namespace shop {\nnamespace b {\nint run();\n}\n}\n"),
            (
                "main.cpp",
                "#include \"a.hpp\"\n#include \"b.hpp\"\n\nint go() {\n    return shop::b::run() + shop::gone::run();\n}\n",
            ),
        ];
        assert_eq!(
            rows(&files, "main.cpp"),
            [
                "5 go>shop::b::run UniqueCandidate QualifiedPath [b.cpp#shop.b.run]",
                "5 go>shop::gone::run Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_qualified_path_python() {
        let files = [
            ("pkg/__init__.py", ""),
            ("pkg/a.py", "def run():\n    return 1\n"),
            ("pkg/b.py", "def run():\n    return 2\n"),
            (
                "main.py",
                "import pkg.b\n\ndef go():\n    return pkg.b.run() + pkg.gone.run()\n",
            ),
        ];
        assert_eq!(
            rows(&files, "main.py"),
            [
                "4 go>pkg.b::run UniqueCandidate QualifiedPath [pkg/b.py#run]",
                "4 go>pkg.gone::run Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_qualified_path_go() {
        let files = [
            ("go.mod", "module example.com/shop\n"),
            ("a/tool.go", "package tool\n\nfunc Run() int { return 1 }\n"),
            ("b/tool.go", "package tool\n\nfunc Run() int { return 2 }\n"),
            ("main.go", "package main\n\nimport \"example.com/shop/b\"\n\nfunc run() int {\n\treturn tool.Run() + gone.Run()\n}\n"),
        ];
        assert_eq!(
            rows(&files, "main.go"),
            [
                "6 run>tool.Run UniqueCandidate ImportedModule [b/tool.go#Run]",
                "6 run>gone.Run Unresolved - []",
            ]
        );
    }

    /// The constructor call `Widget(1)` first finds the class. The overloads
    /// of the constructor then select one, or the call is ambiguous.
    #[test]
    fn test_constructor_overloads_select_one_or_are_ambiguous_cpp() {
        let source = "struct Widget {\n    Widget(int value) {}\n    Widget(long value) {}\n};\n\nvoid run(auto unknown) {\n    auto first = Widget(1);\n    auto second = Widget(unknown);\n}\n";
        assert_eq!(
            rows(&[("a.cpp", source)], "a.cpp"),
            [
                "7 run>Widget UniqueCandidate SameFile [a.cpp#Widget.Widget]",
                "8 run>Widget Ambiguous SameFile [a.cpp#Widget.Widget, a.cpp#Widget.Widget~2]",
            ]
        );
    }

    /// The selection of an overload by the argument types keeps the basis of
    /// the rule that found the overloads.
    #[test]
    fn test_overload_selection_keeps_the_basis_java() {
        let source = "class Util {\n    static int parse(int value) { return value; }\n    static int parse(double value) { return 0; }\n\n    static int run() {\n        return parse(1);\n    }\n}\n";
        assert_eq!(
            rows(&[("Util.java", source)], "Util.java"),
            ["6 Util.run>parse UniqueCandidate EnclosingType [Util.java#Util.parse]"]
        );
    }

    /// A call names the primary template. The argument types can select an explicit
    /// specialization. When they do not, the primary template is the candidate.
    #[test]
    fn test_a_call_of_a_function_template_with_a_specialization_cpp() {
        let source = "template <typename T> T largest(T a, T b) { return a; }\ntemplate <> int largest<int>(int a, int b) { return b; }\ntemplate <> const char* largest<const char*>(const char* a, const char* b) { return b; }\n\nint run(double x) {\n    return largest(1, 2) + largest(x, x);\n}\n";
        assert_eq!(
            rows(&[("a.cpp", source)], "a.cpp"),
            [
                "6 run>largest UniqueCandidate SameFile [a.cpp#largest~2]",
                "6 run>largest UniqueCandidate SameFile [a.cpp#largest]",
            ]
        );
    }

    #[test]
    fn test_overload_selection_keeps_the_basis_cpp() {
        let source = "int parse(int value) { return value; }\nint parse(double value) { return 0; }\n\nint run() {\n    return parse(1);\n}\n";
        assert_eq!(
            rows(&[("a.cpp", source)], "a.cpp"),
            ["5 run>parse UniqueCandidate SameFile [a.cpp#parse]"]
        );
    }

    /// A qualifier that names a different namespace is not the only type with
    /// the name. The type of the repository is not the callee.
    #[test]
    fn test_qualifier_of_a_different_namespace_gives_no_edge_cpp() {
        let source = "namespace local {\nstruct Widget {\n    static int run() { return 1; }\n};\n}\n\nint go() {\n    return vendor::Widget::run() + local::Widget::run();\n}\n";
        assert_eq!(
            rows(&[("a.cpp", source)], "a.cpp"),
            [
                "8 go>vendor::Widget::run Unresolved - []",
                "8 go>local::Widget::run UniqueCandidate QualifiedPath [a.cpp#local.Widget.run]",
            ]
        );
    }

    #[test]
    fn test_qualifier_of_a_different_package_gives_no_edge_java() {
        let widget = "package local;\n\npublic class Widget {\n    public static int run() { return 1; }\n}\n";
        let main = "package app;\n\nclass Main {\n    int go() {\n        return vendor.Widget.run() + local.Widget.run();\n    }\n}\n";
        assert_eq!(
            rows(&[("local/Widget.java", widget), ("app/Main.java", main)], "app/Main.java"),
            [
                "5 Main.go>vendor.Widget::run Unresolved - []",
                "5 Main.go>local.Widget::run UniqueCandidate QualifiedPath [local/Widget.java#Widget.run]",
            ]
        );
    }

    /// A C declaration has C linkage. A C++ definition without `extern "C"`
    /// is a different function, also with the same name.
    #[test]
    fn test_c_declaration_does_not_link_to_a_cpp_definition() {
        let header =
            "void shared(void);\nvoid exported(void);\nvoid blocked(void);\nvoid declared(void);\n";
        let caller = "#include \"api.h\"\n\nint main(void) {\n    shared();\n    exported();\n    blocked();\n    declared();\n    return 0;\n}\n";
        let cpp = "void shared() {}\n\nextern \"C\" void exported() {}\n\nextern \"C\" {\nvoid blocked() {}\n}\n\nextern \"C\" void declared();\n\nvoid declared() {}\n";
        let files = [("api.h", header), ("main.c", caller), ("impl.cpp", cpp)];
        assert_eq!(
            rows(&files, "main.c"),
            [
                "4 main>shared UniqueCandidate ImportedModule [api.h#shared]",
                "5 main>exported UniqueCandidate ImportedModule [impl.cpp#exported]",
                "6 main>blocked UniqueCandidate ImportedModule [impl.cpp#blocked]",
                "7 main>declared UniqueCandidate ImportedModule [impl.cpp#declared~2]",
            ]
        );
    }

    /// A namespace alias at the start of a qualifier names its namespace.
    #[test]
    fn test_namespace_alias_before_a_nested_type_cpp() {
        let source = "namespace vendor {\nstruct Widget {\n    static int run() { return 1; }\n};\n}\n\nnamespace v = vendor;\n\nint go() {\n    return v::Widget::run();\n}\n";
        assert_eq!(
            rows(&[("a.cpp", source)], "a.cpp"),
            ["10 go>v::Widget::run UniqueCandidate QualifiedPath [a.cpp#vendor.Widget.run]"]
        );
    }

    /// The two namespaces of the alias tests, and the file alias `v` of `one`.
    const ALIAS_TYPES: &str = "namespace one {\nstruct Widget {\n    static int run() { return 1; }\n};\n}\n\nnamespace two {\nstruct Widget {\n    static int run() { return 2; }\n};\n}\n\nnamespace v = one;\n";

    /// The resolver does not model the C++ name lookup fully. When more
    /// than one alias with the name is visible at the call, the call has no
    /// edge. An alias in a scope that does not contain the call is not visible.
    #[test]
    fn test_namespace_alias_of_the_nearest_scope_cpp() {
        let source = format!("{ALIAS_TYPES}\nnamespace scope {{\nnamespace v = two;\n\nint go() {{\n    return v::Widget::run();\n}}\n}}\n\nint outer() {{\n    return v::Widget::run();\n}}\n\nint local() {{\n    namespace v = two;\n    return v::Widget::run();\n}}\n");
        assert_eq!(
            rows(&[("a.cpp", &source)], "a.cpp"),
            [
                "19 scope.go>v::Widget::run Unresolved - []",
                "24 outer>v::Widget::run UniqueCandidate QualifiedPath [a.cpp#one.Widget.run]",
                "29 local>v::Widget::run Unresolved - []",
            ]
        );
    }

    /// An alias in one block of a namespace is visible only in that block.
    /// The file alias is then the only visible alias.
    #[test]
    fn test_namespace_alias_in_a_second_block_of_the_namespace_cpp() {
        let reopened = format!("{ALIAS_TYPES}\nnamespace scope {{\nnamespace v = two;\n}}\n\nnamespace scope {{\nint go() {{\n    return v::Widget::run();\n}}\n}}\n");
        assert_eq!(
            rows(&[("a.cpp", &reopened)], "a.cpp"),
            ["21 scope.go>v::Widget::run UniqueCandidate QualifiedPath [a.cpp#one.Widget.run]"]
        );
    }

    /// A parameter is not a namespace alias. A parameter with the name of a
    /// visible alias makes the alias uncertain.
    #[test]
    fn test_parameter_is_not_a_namespace_alias_cpp() {
        let source = "namespace two {\nint run() { return 2; }\n}\n\nint go(two A) {\n    return A::run();\n}\n";
        assert_eq!(
            rows(&[("a.cpp", source)], "a.cpp"),
            ["6 go>A::run Unresolved - []"]
        );
        let shadowed =
            format!("{ALIAS_TYPES}\nint go(two v) {{\n    return v::Widget::run();\n}}\n");
        assert_eq!(
            rows(&[("a.cpp", &shadowed)], "a.cpp"),
            ["16 go>v::Widget::run Unresolved - []"]
        );
    }

    /// An alias is not visible before its declaration.
    #[test]
    fn test_namespace_alias_after_the_call_cpp() {
        let source = format!("{ALIAS_TYPES}\nnamespace scope {{\nint go() {{\n    return v::Widget::run();\n}}\n\nnamespace v = two;\n}}\n");
        assert_eq!(
            rows(&[("a.cpp", &source)], "a.cpp"),
            ["17 scope.go>v::Widget::run UniqueCandidate QualifiedPath [a.cpp#one.Widget.run]"]
        );
    }

    /// An alias in a block of a function is visible only in that block.
    #[test]
    fn test_namespace_alias_in_a_block_cpp() {
        let source = format!("{ALIAS_TYPES}\nint go() {{\n    {{\n        namespace v = two;\n        v::Widget::run();\n    }}\n    return v::Widget::run();\n}}\n");
        assert_eq!(
            rows(&[("a.cpp", &source)], "a.cpp"),
            [
                "18 go>v::Widget::run Unresolved - []",
                "20 go>v::Widget::run UniqueCandidate QualifiedPath [a.cpp#one.Widget.run]",
            ]
        );
    }

    /// An `extern "C"` declaration gives C linkage only to the definition
    /// that it declares: a definition in its file, or in a file that
    /// includes it. A C++ definition in a different translation unit keeps
    /// C++ linkage.
    #[test]
    fn test_extern_c_declaration_marks_only_its_own_definition() {
        let header = "void shared(void);\nvoid linked(void);\n";
        let caller = "#include \"api.h\"\n\nint main(void) {\n    shared();\n    linked();\n    return 0;\n}\n";
        let user = "extern \"C\" void shared();\n\nvoid use() {\n    shared();\n}\n";
        let unrelated = "void shared() {}\n";
        let library_header = "extern \"C\" void linked();\n";
        let library = "#include \"lib.hpp\"\n\nvoid linked() {}\n";
        let files = [
            ("api.h", header),
            ("main.c", caller),
            ("user.cpp", user),
            ("unrelated.cpp", unrelated),
            ("lib.hpp", library_header),
            ("lib.cpp", library),
        ];
        assert_eq!(
            rows(&files, "main.c"),
            [
                "4 main>shared UniqueCandidate ImportedModule [api.h#shared]",
                "5 main>linked UniqueCandidate ImportedModule [lib.cpp#linked]",
            ]
        );
    }

    /// Two local classes with one name in one file are different classes.
    /// The constructor of one is not the constructor of the other.
    #[test]
    fn test_constructors_of_same_named_local_classes_python() {
        let source = "def first():\n    class Mock:\n        def __init__(self):\n            pass\n\n    return Mock()\n\n\ndef second():\n    class Mock:\n        def __init__(self):\n            pass\n\n    return Mock()\n";
        assert_eq!(
            rows(&[("a.py", source)], "a.py"),
            [
                "6 first>Mock UniqueCandidate LexicalScope [a.py#first.Mock.__init__]",
                "14 second>Mock UniqueCandidate LexicalScope [a.py#second.Mock.__init__]",
            ]
        );
    }

    /// Two types with one name in one file are different types. A member of
    /// one is not a member of the other.
    #[test]
    fn test_members_of_same_named_types_in_one_file_cpp() {
        let source = "#include <base>\n\nnamespace a {\nstruct X {\n    void ping() {}\n};\n}\n\nnamespace b {\nstruct X : Base {\n    void run() {\n        this->ping();\n    }\n};\n}\n";
        assert_eq!(
            rows(&[("a.cpp", source)], "a.cpp"),
            ["12 b.X.run>self.ping Ambiguous NameOnly [a.cpp#a.X.ping]"]
        );
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// One line for each call in `file`:
    /// `line caller>callee status basis [candidate keys]`.
    pub(crate) fn rows(files: &[(&str, &str)], file: &str) -> Vec<String> {
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(files);
        resolve_references_with(&mut facts, &manifests);
        let facts = facts.iter().find(|facts| facts.file == file).unwrap();
        rows_of_references(&facts.references)
    }

    /// One line for each use of a function as a value in `file`, in the
    /// format of `rows`.
    pub(crate) fn function_reference_rows(files: &[(&str, &str)], file: &str) -> Vec<String> {
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(files);
        resolve_references_with(&mut facts, &manifests);
        let facts = facts.iter().find(|facts| facts.file == file).unwrap();
        rows_of_references(&facts.function_references)
    }

    fn rows_of_references(references: &[Reference]) -> Vec<String> {
        references
            .iter()
            .map(|reference| {
                let caller = reference
                    .enclosing
                    .as_deref()
                    .and_then(|key| key.split_once('#'))
                    .map_or("-", |(_, name)| name);
                let callee = match (&reference.receiver, &reference.qualifier) {
                    (Some(Receiver::SelfValue), _) => format!("self.{}", reference.name),
                    (Some(Receiver::Super), _) => format!("super.{}", reference.name),
                    (Some(Receiver::Name(name)), _) => format!("{name}.{}", reference.name),
                    (Some(Receiver::Expression), _) => format!("(..).{}", reference.name),
                    (None, Some(qualifier)) => format!("{qualifier}::{}", reference.name),
                    (None, None) => reference.name.clone(),
                };
                let basis = reference
                    .resolution
                    .basis
                    .map_or("-".to_string(), |basis| format!("{basis:?}"));
                format!(
                    "{} {caller}>{callee} {:?} {basis} [{}]",
                    reference.name_range.start_line,
                    reference.resolution.status,
                    reference.resolution.candidates.join(", ")
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod binding_tests;
#[cfg(test)]
mod dynamic_tests;
#[cfg(test)]
mod static_tests;

#[cfg(test)]
mod false_edge_tests {
    use super::testing::rows;
    use crate::index::timing::assert_scales_linearly;

    /// The rows of the calls of `name`.
    fn rows_of(files: &[(&str, &str)], file: &str, name: &str) -> Vec<String> {
        rows(files, file)
            .into_iter()
            .filter(|row| {
                let callee = row.split(' ').nth(1).unwrap_or_default();
                callee.ends_with(&format!(".{name}"))
                    || callee.ends_with(&format!(":{name}"))
                    || callee.ends_with(&format!(">{name}"))
            })
            .collect()
    }

    #[test]
    fn test_var_names_pair_with_their_values_go() {
        let source = "package a\n\ntype First struct{}\n\nfunc (f First) run() {}\n\ntype Second struct{}\n\nfunc (s Second) run() {}\n\nfunc makeFirst() First { return First{} }\n\nfunc makeSecond() Second { return Second{} }\n\nfunc main() {\n\tvar first, second = makeFirst(), makeSecond()\n\tfirst.run()\n\tsecond.run()\n}\n";
        assert_eq!(
            rows_of(&[("a.go", source)], "a.go", "run"),
            [
                "17 main>first.run UniqueCandidate ReceiverDeclaredType [a.go#First.run]",
                "18 main>second.run UniqueCandidate ReceiverDeclaredType [a.go#Second.run]",
            ]
        );
    }

    #[test]
    fn test_export_alias_of_the_same_file_resolves_the_public_name() {
        for (language, library, user) in [
            ("ts", "function original(): void {}\n\nexport { original as publicName };\n", "import { publicName } from './lib';\n\nfunction run(): void {\n  publicName();\n}\n"),
            ("js", "function original() {}\n\nexport { original as publicName };\n", "import { publicName } from './lib';\n\nfunction run() {\n  publicName();\n}\n"),
        ] {
            let lib = format!("lib.{language}");
            let main = format!("main.{language}");
            let rows = rows(&[(lib.as_str(), library), (main.as_str(), user)], &main);
            assert_eq!(
                rows,
                [format!(
                    "4 run>publicName UniqueCandidate ImportedName [{lib}#original]"
                )]
            );
        }
    }

    #[test]
    fn test_grouped_go_result_names_share_the_type() {
        let source = "package a\n\ntype Item struct{}\n\nfunc (i *Item) Name() {}\n\nfunc pair() (first, second *Item) { return nil, nil }\n\nfunc run() {\n\ta, b := pair()\n\ta.Name()\n\tb.Name()\n}\n";
        let found = "UniqueCandidate ReceiverDeclaredType [a.go#Item.Name]";
        assert_eq!(
            rows_of(&[("a.go", source)], "a.go", "Name"),
            [
                format!("11 run>a.Name {found}"),
                format!("12 run>b.Name {found}")
            ]
        );
    }

    #[test]
    fn test_defined_go_type_owns_methods() {
        let source = "package a\n\ntype Count int\n\nfunc (c Count) Inc() {}\n\nfunc run() {\n\tvar c Count\n\tc.Inc()\n}\n";
        assert_eq!(
            rows_of(&[("a.go", source)], "a.go", "Inc"),
            ["9 run>c.Inc UniqueCandidate ReceiverDeclaredType [a.go#Count.Inc]"]
        );
    }

    #[test]
    fn test_a_local_in_an_inner_block_hides_the_outer_local_go() {
        let source = "package a\n\ntype A struct{}\n\nfunc (a A) Method() {}\n\ntype B struct{}\n\nfunc (b B) Method() {}\n\nfunc run() {\n\tx := A{}\n\t{\n\t\tx := B{}\n\t\tx.Method()\n\t}\n\tx.Method()\n}\n";
        assert_eq!(
            rows_of(&[("a.go", source)], "a.go", "Method"),
            [
                "15 run>x.Method UniqueCandidate ReceiverDeclaredType [a.go#B.Method]",
                "17 run>x.Method UniqueCandidate ReceiverDeclaredType [a.go#A.Method]",
            ]
        );
    }

    #[test]
    fn test_a_local_in_an_inner_block_hides_the_outer_local_rust() {
        let source = "struct A;\nimpl A {\n    fn method(&self) {}\n}\nstruct B;\nimpl B {\n    fn method(&self) {}\n}\n\nfn run() {\n    let x: A = A;\n    {\n        let x: B = B;\n        x.method();\n    }\n    x.method();\n}\n";
        assert_eq!(
            rows_of(&[("a.rs", source)], "a.rs", "method"),
            [
                "14 run>x.method UniqueCandidate ReceiverDeclaredType [a.rs#B.method]",
                "16 run>x.method UniqueCandidate ReceiverDeclaredType [a.rs#A.method]",
            ]
        );
    }

    #[test]
    fn test_a_local_in_an_inner_block_hides_the_outer_local_java() {
        let source = "class A {\n    void method() {}\n}\n\nclass B {\n    void method() {}\n}\n\nclass Main {\n    void run() {\n        A x = new A();\n        {\n            B x = new B();\n            x.method();\n        }\n        x.method();\n    }\n}\n";
        assert_eq!(
            rows_of(&[("Main.java", source)], "Main.java", "method"),
            [
                "14 Main.run>x.method UniqueCandidate ReceiverDeclaredType [Main.java#B.method]",
                "16 Main.run>x.method UniqueCandidate ReceiverDeclaredType [Main.java#A.method]",
            ]
        );
    }

    #[test]
    fn test_a_local_in_an_inner_block_hides_the_outer_local_csharp() {
        let source = "class A {\n    public void Method() {}\n}\n\nclass B {\n    public void Method() {}\n}\n\nclass Main {\n    void Run() {\n        A x = new A();\n        {\n            B x = new B();\n            x.Method();\n        }\n        x.Method();\n    }\n}\n";
        assert_eq!(
            rows_of(&[("Main.cs", source)], "Main.cs", "Method"),
            [
                "14 Main.Run>x.Method UniqueCandidate ReceiverDeclaredType [Main.cs#B.Method]",
                "16 Main.Run>x.Method UniqueCandidate ReceiverDeclaredType [Main.cs#A.Method]",
            ]
        );
    }

    #[test]
    fn test_a_local_in_an_inner_block_hides_the_outer_local_cpp() {
        let source = "struct A {\n    void method() {}\n};\n\nstruct B {\n    void method() {}\n};\n\nvoid run() {\n    A x;\n    {\n        B x;\n        x.method();\n    }\n    x.method();\n}\n";
        assert_eq!(
            rows_of(&[("a.cpp", source)], "a.cpp", "method"),
            [
                "13 run>x.method UniqueCandidate ReceiverDeclaredType [a.cpp#B.method]",
                "15 run>x.method UniqueCandidate ReceiverDeclaredType [a.cpp#A.method]",
            ]
        );
    }

    #[test]
    fn test_a_local_in_an_inner_block_hides_the_outer_local_typescript() {
        let source = "class A {\n  method(): void {}\n}\n\nclass B {\n  method(): void {}\n}\n\nfunction run(): void {\n  const x: A = new A();\n  {\n    const x: B = new B();\n    x.method();\n  }\n  x.method();\n}\n";
        assert_eq!(
            rows_of(&[("a.ts", source)], "a.ts", "method"),
            [
                "13 run>x.method UniqueCandidate ReceiverDeclaredType [a.ts#B.method]",
                "15 run>x.method UniqueCandidate ReceiverDeclaredType [a.ts#A.method]",
            ]
        );
    }

    #[test]
    fn test_python_write_of_an_unknown_value_removes_the_field_type() {
        let source = "class Item:\n    def name(self):\n        return \"\"\n\n\nclass Holder:\n    def __init__(self, replacement):\n        self.value = Item()\n        self.value = replacement\n\n    def run(self):\n        self.value.name()\n";
        let rows = rows_of(&[("a.py", source)], "a.py", "name");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(!rows[0].contains("UniqueCandidate"), "{rows:?}");
    }

    #[test]
    fn test_php_qualified_new_does_not_use_an_unrelated_import() {
        let files = [
            ("a.php", "<?php\nnamespace A;\n\nclass Item {}\n"),
            ("b.php", "<?php\nnamespace B;\n\nclass Item {}\n"),
            (
                "c.php",
                "<?php\nnamespace App;\n\nuse B\\Item;\n\nfunction run() {\n    return new \\A\\Item();\n}\n",
            ),
        ];
        let rows = rows(&files, "c.php");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].contains("[a.php#Item]"), "{rows:?}");
    }

    #[test]
    fn test_qualified_new_does_not_use_an_unrelated_import_java() {
        let files = [
            ("a/Item.java", "package a;\n\npublic class Item {}\n"),
            ("b/Item.java", "package b;\n\npublic class Item {}\n"),
            (
                "c/Main.java",
                "package c;\n\nimport b.Item;\n\nclass Main {\n    void run() {\n        new a.Item();\n    }\n}\n",
            ),
        ];
        let rows = rows(&files, "c/Main.java");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].ends_with("[a/Item.java#Item]"), "{rows:?}");
    }

    #[test]
    fn test_ruby_prepended_module_comes_before_the_class() {
        let source = "module Loud\n  def name\n    \"loud\"\n  end\nend\n\nclass Base\n  prepend Loud\n\n  def name\n    \"base\"\n  end\n\n  def run\n    self.name\n  end\nend\n";
        let rows = rows_of(&[("a.rb", source)], "a.rb", "name");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].ends_with("[a.rb#Loud.name]"), "{rows:?}");
    }

    #[test]
    fn test_ruby_included_module_comes_after_the_class() {
        let source = "module Quiet\n  def name\n    \"quiet\"\n  end\nend\n\nclass Base\n  include Quiet\n\n  def name\n    \"base\"\n  end\n\n  def run\n    self.name\n  end\nend\n";
        let rows = rows_of(&[("a.rb", source)], "a.rb", "name");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].ends_with("[a.rb#Base.name]"), "{rows:?}");
    }

    #[test]
    fn test_ruby_instance_variable_has_the_type_of_its_assignments() {
        let store = "class Store\n  def add(item)\n    item\n  end\nend\n\nclass Cache\n  def add(item)\n    item\n  end\nend\n";
        // `@store` has one type in each method that can run on the object:
        // `Report`, its parent, and its subclass assign only `Store`.
        let report = "class Base\n  def setup\n    @store ||= Store.new\n  end\nend\n\nclass Report < Base\n  def initialize\n    @store = Store.new\n    @store.add(0)\n  end\n\n  def fill\n    @store.add(1)\n  end\nend\n\nclass Daily < Report\n  def reset\n    @store = Store.new\n  end\nend\n";
        let files = [("store.rb", store), ("report.rb", report)];
        assert_eq!(
            rows(&files, "report.rb"),
            [
                "3 Base.setup>Store.new UniqueCandidate QualifiedPath [store.rb#Store]",
                "9 Report.initialize>Store.new UniqueCandidate QualifiedPath [store.rb#Store]",
                "10 Report.initialize>(..).add UniqueCandidate ReceiverDeclaredType [store.rb#Store.add]",
                "14 Report.fill>(..).add UniqueCandidate ReceiverDeclaredType [store.rb#Store.add]",
                "20 Daily.reset>Store.new UniqueCandidate QualifiedPath [store.rb#Store]",
            ]
        );
    }

    #[test]
    fn test_ruby_instance_variable_without_one_type_gives_no_edge() {
        let store = "class Store\n  def add(item)\n    item\n  end\nend\n\nclass Cache\n  def add(item)\n    item\n  end\nend\n";
        // A subclass assigns a second type, and an assignment of a value
        // without a known type can give any type.
        let report = "class Report\n  def initialize\n    @store = Store.new\n    @log = build\n    @log = Store.new\n  end\n\n  def fill\n    @store.add(1)\n    @log.add(2)\n  end\nend\n\nclass Other < Report\n  def reset\n    @store = Cache.new\n  end\nend\n";
        let files = [("store.rb", store), ("report.rb", report)];
        let rows = rows(&files, "report.rb");
        assert!(rows.contains(&"9 Report.fill>(..).add Ambiguous NameOnly [store.rb#Cache.add, store.rb#Store.add]".to_string()), "{rows:?}");
        assert!(rows.contains(&"10 Report.fill>(..).add Ambiguous NameOnly [store.rb#Cache.add, store.rb#Store.add]".to_string()), "{rows:?}");
    }

    #[test]
    fn test_ruby_instance_variable_that_a_writer_sets_has_no_type() {
        let store = "class Store\n  def add(item)\n    item\n  end\nend\n\nclass Cache\n  def add(item)\n    item\n  end\nend\n";
        let report = "class Report\n  attr_writer :store\n  attr_accessor :log\n\n  def initialize\n    @store = Store.new\n    @log = Store.new\n    @first, @second = Store.new, Cache.new\n    @first = Store.new\n    @cache = Store.new\n  end\n\n  def cache=(value)\n    @cache = value\n  end\n\n  def fill\n    @store.add(1)\n    @log.add(2)\n    @first.add(3)\n    @cache.add(4)\n  end\nend\n";
        let files = [("store.rb", store), ("report.rb", report)];
        let rows: Vec<String> = rows(&files, "report.rb")
            .into_iter()
            .filter(|row| row.contains("(..).add"))
            .collect();
        let ambiguous = "Ambiguous NameOnly [store.rb#Cache.add, store.rb#Store.add]";
        assert_eq!(
            rows,
            [18, 19, 20, 21].map(|line| format!("{line} Report.fill>(..).add {ambiguous}"))
        );
    }

    #[test]
    fn test_ruby_instance_variable_that_a_writer_named_by_a_string_sets_has_no_type() {
        let store = "class Store\n  def add(item)\n    item\n  end\nend\n\nclass Cache\n  def add(item)\n    item\n  end\nend\n";
        let report = "class Report\n  attr_writer 'store'\n\n  def initialize\n    @store = Store.new\n  end\n\n  def fill\n    @store.add(1)\n  end\nend\n";
        let files = [("store.rb", store), ("report.rb", report)];
        assert!(rows(&files, "report.rb").contains(
            &"9 Report.fill>(..).add Ambiguous NameOnly [store.rb#Cache.add, store.rb#Store.add]"
                .to_string()
        ));
    }

    #[test]
    fn test_ruby_instance_variable_type_is_each_file_that_opens_the_class() {
        let wizard = "class Wizard\n  def append_step\n  end\nend\n";
        // In `Wizard::Builder`, `Wizard` is the class that `wizard.rb` opens
        // too, and the method is in that file.
        let builder = "class Wizard\n  class Builder\n    def initialize\n      @wizard = Wizard.new\n    end\n\n    def build\n      @wizard.append_step\n    end\n  end\nend\n";
        let files = [("wizard.rb", wizard), ("builder.rb", builder)];
        let rows = rows(&files, "builder.rb");
        assert!(
            rows.contains(&"8 Wizard.Builder.build>(..).append_step UniqueCandidate ReceiverDeclaredType [wizard.rb#Wizard.append_step]".to_string()),
            "{rows:?}"
        );
    }

    #[test]
    fn test_ruby_instance_variable_of_the_class_object_is_a_different_variable() {
        let store = "class Store\n  def add(item)\n    item\n  end\nend\n\nclass Cache\n  def add(item)\n    item\n  end\nend\n";
        // In `def self.x` and in `class << self`, `@store` is a variable of
        // the class object, not of an object of the class.
        let report = "class Report\n  def self.cache\n    @store = Cache.new\n  end\n\n  class << self\n    def read\n      @store.add(0)\n    end\n  end\n\n  def initialize\n    @store = Store.new\n  end\n\n  def fill\n    @store.add(1)\n  end\nend\n";
        let files = [("store.rb", store), ("report.rb", report)];
        let rows = rows(&files, "report.rb");
        assert!(
            rows.contains(
                &"8 Report.read>(..).add UniqueCandidate ReceiverDeclaredType [store.rb#Cache.add]"
                    .to_string()
            ),
            "{rows:?}"
        );
        assert!(rows.contains(&"17 Report.fill>(..).add UniqueCandidate ReceiverDeclaredType [store.rb#Store.add]".to_string()), "{rows:?}");
    }

    #[test]
    fn test_python_qualified_base_outside_the_repository_is_not_a_repository_type() {
        let tools = "class Base:\n    def current_user(self):\n        return 1\n";
        let row = |admin: &str| rows(&[("tools.py", tools), ("admin.py", admin)], "admin.py");
        let external = "import vendor.auth\n\n\nclass Admin(vendor.auth.Base):\n    def show(self):\n        return self.current_user()\n";
        assert_eq!(
            row(external),
            ["6 Admin.show>self.current_user Ambiguous NameOnly [tools.py#Base.current_user]"]
        );
        let unbound =
            "class Admin(vendor.Base):\n    def show(self):\n        return self.current_user()\n";
        assert_eq!(
            row(unbound),
            ["3 Admin.show>self.current_user Ambiguous NameOnly [tools.py#Base.current_user]"]
        );
    }

    #[test]
    fn test_python_qualified_base_of_a_repository_module_is_the_type() {
        let tools = "class Base:\n    def current_user(self):\n        return 1\n";
        let other = "class Base:\n    def current_user(self):\n        return 2\n";
        let row = |admin: &str| {
            rows(
                &[
                    ("pkg/tools.py", tools),
                    ("pkg/other.py", other),
                    ("pkg/__init__.py", ""),
                    ("admin.py", admin),
                ],
                "admin.py",
            )
        };
        let dotted = "import pkg.tools\n\n\nclass Admin(pkg.tools.Base):\n    def show(self):\n        return self.current_user()\n";
        assert_eq!(row(dotted), ["6 Admin.show>self.current_user UniqueCandidate EnclosingType [pkg/tools.py#Base.current_user]"]);
        let from = "from pkg import tools\n\n\nclass Admin(tools.Base):\n    def show(self):\n        return self.current_user()\n";
        assert_eq!(row(from), ["6 Admin.show>self.current_user UniqueCandidate EnclosingType [pkg/tools.py#Base.current_user]"]);
    }

    #[test]
    fn test_typescript_qualified_base_that_is_not_an_import_is_not_a_repository_type() {
        let tools = "export class Base {\n  currentUser() { return 1; }\n}\n";
        let row = |admin: &str| rows(&[("tools.ts", tools), ("admin.ts", admin)], "admin.ts");
        let declared = "declare const vendor: any;\n\nexport class Admin extends vendor.Base {\n  show() { return this.currentUser(); }\n}\n";
        assert_eq!(
            row(declared),
            ["4 Admin.show>self.currentUser Ambiguous NameOnly [tools.ts#Base.currentUser]"]
        );
        let imported = "import * as tools from './tools';\n\nexport class Admin extends tools.Base {\n  show() { return this.currentUser(); }\n}\n";
        assert_eq!(row(imported), ["4 Admin.show>self.currentUser UniqueCandidate EnclosingType [tools.ts#Base.currentUser]"]);
    }

    #[test]
    fn test_ruby_qualified_parent_that_matches_no_container_is_not_a_repository_type() {
        let tools =
            "module Tools\n  class Base\n    def current_user\n      nil\n    end\n  end\nend\n";
        let session = "module Session\n  def current_user\n    1\n  end\nend\n";
        let admin = "class Admin < Vendor::Base\n  include Session\n\n  def show\n    current_user\n  end\nend\n";
        let files = [
            ("tools.rb", tools),
            ("session.rb", session),
            ("admin.rb", admin),
        ];
        assert_eq!(
            rows_of(&files, "admin.rb", "current_user"),
            ["5 Admin.show>current_user UniqueCandidate EnclosingType [session.rb#Session.current_user]"]
        );
        // A qualified mixin follows the same rule.
        let admin = "class Admin\n  include Vendor::Base\n  include Session\n\n  def show\n    current_user\n  end\nend\n";
        let files = [
            ("tools.rb", tools),
            ("session.rb", session),
            ("admin.rb", admin),
        ];
        assert_eq!(
            rows_of(&files, "admin.rb", "current_user"),
            ["6 Admin.show>current_user UniqueCandidate EnclosingType [session.rb#Session.current_user]"]
        );
    }

    #[test]
    fn test_ruby_qualified_call_selects_from_all_the_types_with_the_name() {
        // `runner.rb` has its own `Llm`, which the qualifier does not name.
        let llm = "module DiscourseAi\n  module Completions\n    class Llm\n      def self.text_from_response(response)\n        response\n      end\n    end\n  end\nend\n";
        let runner = "module DiscourseAi\n  module Agents\n    class ToolRunner\n      module Llm\n        def self.run(response)\n          DiscourseAi::Completions::Llm.text_from_response(response)\n        end\n      end\n    end\n  end\nend\n";
        assert_eq!(
            rows(&[("llm.rb", llm), ("runner.rb", runner)], "runner.rb")[0],
            "6 DiscourseAi.Agents.ToolRunner.Llm.run>DiscourseAi::Completions::Llm::text_from_response UniqueCandidate QualifiedPath [llm.rb#DiscourseAi.Completions.Llm.text_from_response]"
        );
    }

    #[test]
    fn test_ruby_qualified_call_prefers_the_module_that_its_file_opens() {
        // Three files open `Migrations::Database`. The file of the call opens
        // it, thus that module, with the members of all its files, is the type.
        let database = "module Migrations\n  module Database\n    def self.format_boolean(value)\n      value\n    end\n  end\nend\n";
        let upload = "module Migrations::Database\n  module FilesDB\n    def self.insert(value)\n      Migrations::Database.format_boolean(value)\n    end\n  end\nend\n";
        let other = "module Migrations\n  module Database\n    VERSION = 1\n  end\nend\n";
        assert_eq!(
            rows(&[("database.rb", database), ("upload.rb", upload), ("other.rb", other)], "upload.rb")[0],
            "4 Migrations.Database.FilesDB.insert>Migrations::Database::format_boolean UniqueCandidate QualifiedPath [database.rb#Migrations.Database.format_boolean]"
        );
    }

    #[test]
    fn test_ruby_core_class_reopened_by_the_repository() {
        // `class Thread` in a script opens the core class again to add
        // `origin`. `Thread.new` calls the core `initialize`, and a call of
        // a method that the repository adds binds to that method.
        let patch = "class Thread\n  attr_accessor :origin\n\n  def describe\n    origin\n  end\nend\n\nclass Array\n  def initialize(size)\n    super(size)\n  end\nend\n";
        let chat = "module Chat\n  class Thread\n    def title\n      1\n    end\n  end\nend\n";
        let caller = "class Job\n  def run\n    worker = Thread.new { 1 }\n    worker.describe\n    worker.join\n    Thread.current\n    Array.new(3)\n    Hash.new\n  end\nend\n\nmodule Chat\n  class Poster\n    def post\n      Thread.new\n    end\n  end\nend\n\nThread.new { 2 }\n";
        let files = [
            ("script/patch.rb", patch),
            ("chat.rb", chat),
            ("job.rb", caller),
        ];
        assert_eq!(
            rows(&files, "job.rb"),
            [
                "3 Job.run>Thread.new External - []",
                "4 Job.run>worker.describe UniqueCandidate ReceiverDeclaredType [script/patch.rb#Thread.describe]",
                "4 Job.run>worker Unresolved - []",
                "5 Job.run>worker.join External - []",
                "5 Job.run>worker Unresolved - []",
                "6 Job.run>Thread.current External - []",
                "7 Job.run>Array.new UniqueCandidate QualifiedPath [script/patch.rb#Array.initialize]",
                "8 Job.run>Hash.new External - []",
                "15 Chat.Poster.post>Thread.new UniqueCandidate QualifiedPath [chat.rb#Chat.Thread]",
                "20 ->Thread.new External - []",
            ]
        );
    }

    #[test]
    fn test_ruby_constant_receiver_resolves_in_the_enclosing_modules_first() {
        // Ruby finds `Problem` in `Check` before the top level, thus
        // `Blog::Problem` is not a candidate.
        let check = "class Check\n  class Problem\n    def initialize(text)\n      @text = text\n    end\n\n    def text\n      @text\n    end\n  end\nend\n";
        let blog = "module Blog\n  class Problem\n    def initialize(text)\n      @text = text\n    end\n\n    def text\n      @text\n    end\n  end\nend\n";
        let caller = "class Check\n  def problem\n    found = Problem.new('a')\n    found.text\n  end\nend\n";
        let files = [
            ("check/problem.rb", check),
            ("blog/problem.rb", blog),
            ("check.rb", caller),
        ];
        assert_eq!(
            rows(&files, "check.rb"),
            [
                "3 Check.problem>Problem.new UniqueCandidate QualifiedPath [check/problem.rb#Check.Problem.initialize]",
                "4 Check.problem>found.text UniqueCandidate ReceiverDeclaredType [check/problem.rb#Check.Problem.text]",
                "4 Check.problem>found Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_ruby_qualified_constant_receiver_resolves_in_the_enclosing_modules_first() {
        let api = "module Api\n  module Body\n    class Location\n      def self.for(name)\n        name\n      end\n    end\n  end\nend\n";
        let other = "module Other\n  module Body\n    class Location\n      def self.for(name)\n        name\n      end\n    end\n  end\nend\n";
        let caller = "module Api\n  class Contract\n    def build\n      Body::Location.for('a')\n    end\n  end\nend\n";
        let files = [
            ("api.rb", api),
            ("other.rb", other),
            ("contract.rb", caller),
        ];
        assert_eq!(
            rows(&files, "contract.rb"),
            ["4 Api.Contract.build>Body::Location::for UniqueCandidate QualifiedPath [api.rb#Api.Body.Location.for]"]
        );
    }

    #[test]
    fn test_ruby_class_that_files_open_again_is_one_class() {
        // `requested.rb` defines `initialize`. `after.rb` opens the class
        // again to add `After`, whose `super` calls that `initialize`.
        let requested = "module Page\n  class Requested\n    def initialize(size)\n      @size = size\n    end\n\n    def size\n      @size\n    end\n  end\nend\n";
        let after = "module Page\n  class Requested\n    class After < Requested\n      def initialize(cursor)\n        super(1)\n        @cursor = cursor\n      end\n\n      def total\n        size\n      end\n    end\n  end\nend\n";
        let files = [("requested.rb", requested), ("after.rb", after)];
        assert_eq!(
            rows(&files, "after.rb"),
            [
                "5 Page.Requested.After.initialize>super.super UniqueCandidate EnclosingType [requested.rb#Page.Requested.initialize]",
                "6 Page.Requested.After.initialize>cursor Unresolved - []",
                "10 Page.Requested.After.total>size UniqueCandidate EnclosingType [requested.rb#Page.Requested.size]",
            ]
        );
    }

    #[test]
    fn test_ruby_new_gives_the_receiver_type_when_initialize_comes_from_a_module() {
        let source = "module Engine\n  def initialize(url)\n    @url = url\n  end\nend\n\nclass Onebox\n  include Engine\n\n  def data\n    @url\n  end\nend\n\ndef run\n  box = Onebox.new(1)\n  box.data\nend\n";
        assert_eq!(
            rows_of(&[("a.rb", source)], "a.rb", "data"),
            ["17 run>box.data UniqueCandidate ReceiverDeclaredType [a.rb#Onebox.data]"]
        );
    }

    #[test]
    fn test_ruby_qualified_call_of_a_type_that_files_open_again() {
        let schema = "module Flows\n  module Schema\n    class << self\n      def merge(left)\n        left\n      end\n    end\n  end\nend\n";
        let more = "module Flows\n  module Schema\n    DRAFT = 1\n  end\nend\n";
        let job = "module Kit\n  class Job\n    def initialize(size)\n      @size = size\n    end\n  end\nend\n";
        let job_run = "module Kit\n  class Job\n    def run\n      @size\n    end\n  end\nend\n";
        let caller = "module Assign\n  module Schema\n    def self.build\n      Flows::Schema.merge(1)\n      Kit::Job.new(2).run\n    end\n  end\nend\n";
        let files = [
            ("schema.rb", schema),
            ("more.rb", more),
            ("job.rb", job),
            ("job_run.rb", job_run),
            ("caller.rb", caller),
        ];
        assert_eq!(
            rows(&files, "caller.rb"),
            [
                "4 Assign.Schema.build>Flows::Schema::merge UniqueCandidate QualifiedPath [schema.rb#Flows.Schema.merge]",
                "5 Assign.Schema.build>(..).run UniqueCandidate ReceiverDeclaredType [job_run.rb#Kit.Job.run]",
                "5 Assign.Schema.build>Kit::Job::new UniqueCandidate QualifiedPath [job.rb#Kit.Job.initialize]",
            ]
        );
    }

    #[test]
    fn test_ruby_initialize_of_the_file_of_the_class_comes_first() {
        // Two import scripts each define `Scripts::Drupal`.
        let drupal = "module Scripts\n  class Drupal\n    def initialize\n      @a = 1\n    end\n\n    def perform\n      @a\n    end\n  end\nend\n\nScripts::Drupal.new.perform\n";
        let drupal_six = "module Scripts\n  class Drupal\n    def initialize\n      @b = 1\n    end\n  end\nend\n";
        let files = [("drupal.rb", drupal), ("drupal_six.rb", drupal_six)];
        assert_eq!(
            rows(&files, "drupal.rb"),
            [
                "13 ->(..).perform UniqueCandidate ReceiverDeclaredType [drupal.rb#Scripts.Drupal.perform]",
                "13 ->Scripts::Drupal::new UniqueCandidate QualifiedPath [drupal.rb#Scripts.Drupal.initialize]",
            ]
        );
    }

    #[test]
    fn test_ruby_qualified_parent_selects_the_type_of_its_qualifier() {
        let kit = "module Kit\n  class Widget\n    def draw\n      1\n    end\n  end\nend\n";
        let panel = "class Panel < Kit::Widget\n  def show\n    draw\n  end\nend\n";
        let files = [("kit.rb", kit), ("panel.rb", panel)];
        assert_eq!(
            rows_of(&files, "panel.rb", "draw"),
            ["3 Panel.show>draw UniqueCandidate EnclosingType [kit.rb#Kit.Widget.draw]"]
        );
    }

    #[test]
    fn test_ruby_mixin_name_resolves_in_the_enclosing_modules_first() {
        // `include Fields` in `Kit::Resource` names `Kit::Fields`, not `Other::Fields`.
        let source = "module Other\n  class Fields\n    def kind\n      1\n    end\n  end\nend\n\nmodule Kit\n  module Fields\n    def kind\n      2\n    end\n  end\n\n  class Resource\n    include Fields\n\n    def show\n      kind\n    end\n  end\nend\n";
        assert_eq!(
            rows_of(&[("a.rb", source)], "a.rb", "kind"),
            ["20 Kit.Resource.show>kind UniqueCandidate EnclosingType [a.rb#Kit.Fields.kind]"]
        );
        // The innermost module that has the name wins.
        let source = "module Kit\n  module Helpers\n    def tag\n      1\n    end\n  end\n\n  class Panel\n    module Helpers\n      def tag\n        2\n      end\n    end\n\n    include Helpers\n\n    def render\n      tag\n    end\n  end\nend\n";
        assert_eq!(
            rows_of(&[("a.rb", source)], "a.rb", "tag"),
            ["18 Kit.Panel.render>tag UniqueCandidate EnclosingType [a.rb#Kit.Panel.Helpers.tag]"]
        );
        // With no enclosing module that has the name, the top level has it.
        let source = "module Audit\n  def audit\n    1\n  end\nend\n\nmodule Deep\n  module Audit\n    def audit\n      2\n    end\n  end\nend\n\nmodule Kit\n  class Job\n    include Audit\n\n    def run\n      audit\n    end\n  end\nend\n";
        assert_eq!(
            rows_of(&[("a.rb", source)], "a.rb", "audit"),
            ["20 Kit.Job.run>audit UniqueCandidate EnclosingType [a.rb#Audit.audit]"]
        );
    }

    #[test]
    fn test_ruby_compact_class_does_not_open_the_modules_of_its_qualifier() {
        // `class Kit::Job` has only `Kit::Job` in its nesting, thus `Audit`
        // is the top-level module, not `Kit::Audit`.
        let source = "module Audit\n  def audit\n    1\n  end\nend\n\nmodule Kit\n  module Audit\n    def audit\n      2\n    end\n  end\nend\n\nclass Kit::Job\n  include Audit\n\n  def run\n    audit\n  end\nend\n";
        assert_eq!(
            rows_of(&[("a.rb", source)], "a.rb", "audit"),
            ["19 Kit.Job.run>audit UniqueCandidate EnclosingType [a.rb#Audit.audit]"]
        );
    }

    #[test]
    fn test_ruby_superclass_resolves_outside_the_class_that_it_opens() {
        // Ruby reads `Base` in `class Form < Base` before the body opens, thus
        // `Form::Base` is not the parent.
        let source = "module Kit\n  class Base\n    def setup\n      1\n    end\n  end\n\n  class Form < Base\n    class Base\n      def setup\n        2\n      end\n    end\n\n    def build\n      setup\n    end\n  end\nend\n";
        assert_eq!(
            rows_of(&[("a.rb", source)], "a.rb", "setup"),
            ["16 Kit.Form.build>setup UniqueCandidate EnclosingType [a.rb#Kit.Base.setup]"]
        );
    }

    #[test]
    fn test_ruby_operator_assignment_binds_a_local() {
        let source = "def helper\n  1\nend\n\ndef run\n  helper ||= 0\n  helper\nend\n\ndef count\n  total = 1\n  total += 1\n  total\nend\n\ndef total\n  2\nend\n\ndef bump\n  total += 1\n  total\nend\n";
        assert_eq!(
            rows(&[("a.rb", source)], "a.rb"),
            [
                "7 run>helper Unresolved - []",
                "13 count>total Unresolved - []",
                "22 bump>total Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_rust_macro_that_gives_text_does_not_call() {
        let source = "fn helper() -> u32 {\n    1\n}\n\nfn main() {\n    let text = stringify!(helper());\n    println!(\"{}\", helper());\n}\n";
        assert_eq!(
            rows(&[("a.rs", source)], "a.rs"),
            ["7 main>helper UniqueCandidate SameFile [a.rs#helper]"]
        );
    }

    #[test]
    fn test_rust_super_in_an_inline_module_keeps_the_module() {
        let source = "fn target() {}\n\nmod outer {\n    pub fn target() {}\n\n    mod inner {\n        use super::target as chosen;\n\n        pub fn run() {\n            chosen();\n        }\n    }\n}\n";
        let rows = rows(&[("a.rs", source)], "a.rs");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].ends_with("[a.rs#outer.target]"), "{rows:?}");
    }

    #[test]
    fn test_rust_cfg_twins_are_one_callee() {
        let source = "#[cfg(unix)]\nfn open() {}\n\n#[cfg(not(unix))]\nfn open() {}\n\nfn run() {\n    open();\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    fn check() {\n        open();\n    }\n}\n";
        assert_eq!(
            rows_of(&[("a.rs", source)], "a.rs", "open"),
            [
                "8 run>open UniqueCandidate SameFile [a.rs#open, a.rs#open~2]",
                "16 tests.check>open UniqueCandidate SameFile [a.rs#open, a.rs#open~2]",
            ]
        );
    }

    #[test]
    fn test_rust_cfg_twins_in_impl_blocks() {
        let source = "struct Disk;\n\nimpl Disk {\n    #[cfg(unix)]\n    fn sync(&self) {}\n\n    #[cfg(windows)]\n    fn sync(&self) {}\n\n    fn flush(&self) {\n        self.sync();\n    }\n}\n\n#[cfg(unix)]\nimpl Disk {\n    fn wake(&self) {}\n}\n\n#[cfg(windows)]\nimpl Disk {\n    fn wake(&self) {}\n}\n\nimpl Disk {\n    fn run(&self) {\n        self.wake();\n    }\n}\n";
        assert_eq!(
            rows_of(&[("a.rs", source)], "a.rs", "sync"),
            ["11 Disk.flush>self.sync UniqueCandidate EnclosingType [a.rs#Disk.sync, a.rs#Disk.sync~2]"]
        );
        assert_eq!(
            rows_of(&[("a.rs", source)], "a.rs", "wake"),
            ["27 Disk.run>self.wake UniqueCandidate EnclosingType [a.rs#Disk.wake, a.rs#Disk.wake~2]"]
        );
    }

    /// Two definitions are one item only when each has a `cfg` attribute, the
    /// attributes are different, and the `impl` blocks have one text.
    #[test]
    fn test_rust_definitions_that_are_not_cfg_twins_stay_ambiguous() {
        let one_condition = "#[cfg(unix)]\nfn open() {}\n\n#[cfg(unix)]\nfn open() {}\n\nfn run() {\n    open();\n}\n";
        let no_condition =
            "fn open() {}\n\n#[cfg(unix)]\nfn open() {}\n\nfn run() {\n    open();\n}\n";
        for source in [one_condition, no_condition] {
            let rows = rows_of(&[("a.rs", source)], "a.rs", "open");
            assert_eq!(rows.len(), 1, "{source}");
            assert!(rows[0].contains(" Ambiguous SameFile "), "{rows:?}");
        }
        let traits = "struct Disk;\n\n#[cfg(unix)]\nimpl Read for Disk {\n    fn poll(&self) {}\n}\n\n#[cfg(feature = \"write\")]\nimpl Write for Disk {\n    fn poll(&self) {}\n}\n\nimpl Disk {\n    fn run(&self) {\n        self.poll();\n    }\n}\n";
        let rows = rows_of(&[("a.rs", traits)], "a.rs", "poll");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains(" Ambiguous "), "{rows:?}");
    }

    /// The functions of two modules with one name under different `cfg`
    /// attributes are twins, also when the functions have no attribute.
    #[test]
    fn test_rust_functions_of_cfg_twin_modules_are_twins() {
        let source = "#[cfg(unix)]\nmod a {\n    pub fn f() {}\n}\n\n#[cfg(windows)]\nmod a {\n    pub fn f() {}\n}\n\nfn run() {\n    a::f();\n}\n";
        assert_eq!(
            rows_of(&[("a.rs", source)], "a.rs", "f"),
            ["12 run>a::f UniqueCandidate QualifiedPath [a.rs#a.f, a.rs#a.f~2]"]
        );
        let one_condition = source.replace("windows", "unix");
        let rows = rows_of(&[("a.rs", one_condition.as_str())], "a.rs", "f");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains(" Ambiguous NameOnly "), "{rows:?}");
    }

    /// The condition of each item level has its own ID. Thus `#[cfg(a)]` on a
    /// module and `#[cfg(b)]` on its function is a different condition from
    /// `#[cfg(a)] #[cfg(b)]` on one module, although Rust gives them one
    /// condition. The two definitions are then twins. Two definitions with one
    /// condition are in one build, and `rustc` rejects that code, thus the
    /// extra edge occurs only in code that does not compile.
    #[test]
    fn test_rust_one_condition_split_over_two_levels_is_twins_only_in_code_that_does_not_compile() {
        let source = "#[cfg(a)]\nmod m {\n    #[cfg(b)]\n    pub fn f() {}\n}\n\n#[cfg(a)]\n#[cfg(b)]\nmod m {\n    pub fn f() {}\n}\n\nfn run() {\n    m::f();\n}\n";
        assert_eq!(
            rows_of(&[("a.rs", source)], "a.rs", "f"),
            ["14 run>m::f UniqueCandidate QualifiedPath [a.rs#m.f, a.rs#m.f~2]"]
        );
    }

    /// `modules` modules `a` under different `cfg` attributes, each with
    /// `f` and `members` other functions, and `calls` calls of `a::f`.
    fn calls_into_twin_modules_resolve_at(
        modules: usize,
        members: usize,
        calls: usize,
    ) -> std::time::Duration {
        let mut source = String::new();
        for module in 0..modules {
            source.push_str(&format!(
                "#[cfg(feature = \"f{module}\")]\nmod a {{\n    pub fn f() {{}}\n"
            ));
            for member in 0..members {
                source.push_str(&format!("    pub fn g{member}() {{}}\n"));
            }
            source.push_str("}\n");
        }
        source.push_str("fn run() {\n");
        source.push_str(&"    a::f();\n".repeat(calls));
        source.push_str("}\n");
        let files = [("a.rs", source.as_str())];
        let started = crate::index::timing::Stopwatch::start();
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let twins = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| {
                reference.resolution.status == super::Status::UniqueCandidate
                    && reference.resolution.candidates.len() == modules
            })
            .count();
        assert_eq!(twins, calls);
        elapsed
    }

    /// `depth` nested modules. Each has a class `Base` and a class `Item <
    /// Base` whose method calls the method `foo` of its `Base`: the search of
    /// the parent sees each class with the name `Base`.
    fn ruby_constants_in_deep_modules_resolve_at(depth: usize) -> std::time::Duration {
        let mut source = String::new();
        for level in 0..depth {
            source.push_str(&format!(
                "module M{level}\nclass Base\ndef foo\nend\nend\nclass Item < Base\ndef go\nfoo\nend\nend\n"
            ));
        }
        source.push_str(&"end\n".repeat(depth));
        let files = [("a.rb", source.as_str())];
        let started = crate::index::timing::Stopwatch::start();
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let bound = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| reference.resolution.status == super::Status::UniqueCandidate)
            .count();
        assert_eq!(bound, depth);
        elapsed
    }

    #[test]
    fn ruby_nested_methods_use_their_own_base_and_preserve_local_shadowing() {
        let source = "module Outer\nmodule Inner\nclass Base\ndef work\nend\nend\nclass Item < Base\ndef run\nwork\nend\ndef local(work)\nwork\nend\nend\nend\nend\n";
        let calls = rows_of(&[("a.rb", source)], "a.rb", "work");
        let resolved = calls
            .iter()
            .filter(|row| row.contains("UniqueCandidate"))
            .collect::<Vec<_>>();
        assert_eq!(resolved.len(), 1, "{calls:?}");
        assert!(resolved[0].ends_with("[a.rb#Outer.Inner.Base.work]"));
    }

    #[test]
    fn test_ruby_constants_in_deep_modules_resolve_to_the_nearest_type() {
        ruby_constants_in_deep_modules_resolve_at(20);
    }

    /// The search of a constant must not read the path of each type with the
    /// name again in each enclosing module.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_ruby_constants_in_deep_modules_resolve_in_linear_time() {
        assert_scales_linearly("modules", 400, ruby_constants_in_deep_modules_resolve_at);
    }

    #[test]
    fn test_calls_into_many_twin_modules_resolve_to_each_twin() {
        calls_into_twin_modules_resolve_at(20, 20, 20);
    }

    /// Each call has an edge to each module, thus the edges are
    /// `calls * modules`. The time must grow with the edges, also when the
    /// modules have many members.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_calls_into_twin_modules_resolve_in_linear_time() {
        assert_scales_linearly("modules", 800, |size| {
            calls_into_twin_modules_resolve_at(size, 10, 800)
        });
        assert_scales_linearly("members", 10_000, |size| {
            calls_into_twin_modules_resolve_at(20, size, 2_000)
        });
    }

    /// `modules` modules `a` under different `cfg` attributes, each with the
    /// functions `f0` to `f{names - 1}`, and one call of `a::fN` for each name.
    fn calls_of_many_names_into_twin_modules_resolve_at(
        modules: usize,
        names: usize,
    ) -> std::time::Duration {
        let functions: String = (0..names)
            .map(|name| format!("    pub fn f{name}() {{}}\n"))
            .collect();
        let mut source = String::new();
        for module in 0..modules {
            source.push_str(&format!(
                "#[cfg(feature = \"f{module}\")]\nmod a {{\n{functions}}}\n"
            ));
        }
        source.push_str("fn run() {\n");
        for name in 0..names {
            source.push_str(&format!("    a::f{name}();\n"));
        }
        source.push_str("}\n");
        let files = [("a.rs", source.as_str())];
        let started = crate::index::timing::Stopwatch::start();
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let twins = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| {
                reference.resolution.status == super::Status::UniqueCandidate
                    && reference.resolution.candidates.len() == modules
            })
            .count();
        assert_eq!(twins, names);
        elapsed
    }

    #[test]
    fn test_calls_of_many_names_into_twin_modules_resolve_to_each_twin() {
        calls_of_many_names_into_twin_modules_resolve_at(20, 20);
    }

    /// The input has `modules * names` functions, and the edges are
    /// `modules * names`. The first search for each name must not cost the
    /// square of the number of the modules.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_calls_of_many_names_into_twin_modules_resolve_in_linear_time() {
        assert_scales_linearly("modules", 400, |size| {
            calls_of_many_names_into_twin_modules_resolve_at(size, 400)
        });
    }

    /// An `impl` block under one `cfg` attribute of `64 * size` bytes has
    /// `size` methods, and each method calls a function with a twin.
    fn methods_under_a_long_condition_resolve_at(size: usize) -> std::time::Duration {
        let features: Vec<String> = (0..size)
            .map(|number| format!("feature = \"feature_with_a_long_name_{number:020}\""))
            .collect();
        let features = features.join(", ");
        let mut source = format!("struct Engine;\n\n#[cfg(any({features}))]\nimpl Engine {{\n");
        source.push_str("    fn step(&self) {}\n");
        for number in 0..size {
            source.push_str(&format!(
                "    fn run{number}(&self) {{\n        self.step();\n    }}\n"
            ));
        }
        source.push_str(&format!(
            "}}\n\n#[cfg(not(any({features})))]\nimpl Engine {{\n    fn step(&self) {{}}\n}}\n"
        ));
        let files = [("a.rs", source.as_str())];
        let started = crate::index::timing::Stopwatch::start();
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let twins = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| {
                reference.resolution.status == super::Status::UniqueCandidate
                    && reference.resolution.candidates.len() == 2
            })
            .count();
        assert_eq!(twins, size);
        elapsed
    }

    /// `size` subclasses write `@store` of a base class, and `size` methods of
    /// the base class read it.
    fn instance_variable_reads_resolve_at(size: usize) -> std::time::Duration {
        let mut source = String::from("class Store\n  def add\n  end\nend\n\nclass Base\n");
        for index in 0..size {
            source.push_str(&format!("  def read{index}\n    @store.add\n  end\n"));
        }
        source.push_str("end\n");
        for index in 0..size {
            source.push_str(&format!(
                "class Child{index} < Base\n  def initialize\n    @store = Store.new\n  end\nend\n"
            ));
        }
        let files = [("a.rb", source.as_str())];
        let started = crate::index::timing::Stopwatch::start();
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let bound = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| {
                reference.name == "add"
                    && reference.resolution.status == super::Status::UniqueCandidate
            })
            .count();
        assert_eq!(bound, size);
        elapsed
    }

    #[test]
    fn test_instance_variable_reads_resolve_to_the_type_of_the_writes() {
        instance_variable_reads_resolve_at(20);
    }

    /// A read must not examine each write of the variable again.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_instance_variable_reads_resolve_in_linear_time() {
        assert_scales_linearly("reads", 2_000, instance_variable_reads_resolve_at);
    }

    /// A chain of `size` classes, each a subclass of the one before it. Each
    /// class writes and reads `@store`, or its own variable when `distinct`.
    fn instance_variables_in_a_chain_resolve_at(
        size: usize,
        distinct: bool,
    ) -> std::time::Duration {
        let (elapsed, typed) = instance_variables_in_a_chain_typed_at(size, distinct);
        assert_eq!(typed, (1..=size).collect::<Vec<_>>());
        elapsed
    }

    /// The time of the resolution of a chain, and the classes whose read
    /// gets the type of the writes, in ascending order.
    fn instance_variables_in_a_chain_typed_at(
        size: usize,
        distinct: bool,
    ) -> (std::time::Duration, Vec<usize>) {
        let mut source = String::from("class Store\n  def add\n  end\nend\n\nclass Link0\nend\n");
        for index in 1..=size {
            let variable = if distinct {
                format!("@store{index}")
            } else {
                "@store".to_string()
            };
            source.push_str(&format!(
                "class Link{index} < Link{}\n  def fill\n    {variable} = Store.new\n  end\n\n  def read\n    {variable}.add\n  end\nend\n",
                index - 1
            ));
        }
        let files = [("a.rb", source.as_str())];
        let started = crate::index::timing::Stopwatch::start();
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let mut typed: Vec<usize> = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| {
                reference.name == "add"
                    && reference.resolution.status == super::Status::UniqueCandidate
            })
            .filter_map(|reference| {
                let enclosing = reference.enclosing.as_deref()?;
                enclosing
                    .strip_prefix("a.rb#Link")?
                    .strip_suffix(".read")?
                    .parse()
                    .ok()
            })
            .collect();
        typed.sort_unstable();
        (elapsed, typed)
    }

    /// Each variable of a chain has the region of the whole chain. The
    /// budget gives a type to the variables of the first classes, in source
    /// order, and no type to the others.
    #[test]
    fn test_distinct_instance_variables_in_a_long_chain_stop_at_the_budget() {
        let size = 2_000;
        let (_, typed) = instance_variables_in_a_chain_typed_at(size, true);
        assert!(!typed.is_empty() && typed.len() < size, "{}", typed.len());
        assert_eq!(typed, (1..=typed.len()).collect::<Vec<_>>());
    }

    #[test]
    fn test_instance_variables_in_a_chain_resolve_to_the_type_of_the_writes() {
        instance_variables_in_a_chain_resolve_at(20, false);
        instance_variables_in_a_chain_resolve_at(20, true);
    }

    /// A read in each class of a chain must not examine the whole chain again.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_instance_variables_in_a_chain_resolve_in_linear_time() {
        assert_scales_linearly("chain", 2_000, |size| {
            instance_variables_in_a_chain_resolve_at(size, false)
        });
    }

    /// The budget bounds the work of a variable of each class of a chain.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_distinct_instance_variables_in_a_chain_resolve_in_linear_time() {
        assert_scales_linearly("distinct chain", 2_000, |size| {
            instance_variables_in_a_chain_typed_at(size, true).0
        });
    }

    #[test]
    fn test_methods_under_a_long_condition_resolve_to_the_twins() {
        methods_under_a_long_condition_resolve_at(50);
    }

    /// Each method must not copy or compare the text of the `cfg` attribute of
    /// its `impl` block.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_methods_under_a_long_condition_resolve_in_linear_time() {
        assert_scales_linearly("methods", 8_000, methods_under_a_long_condition_resolve_at);
    }

    #[test]
    fn test_rust_local_that_wraps_self_calls_the_enclosing_type() {
        let source = "use std::sync::Arc;\n\nstruct Node;\n\nstruct Other;\n\nimpl Other {\n    fn start(&self) {}\n}\n\nimpl Node {\n    fn start(&self) {}\n\n    fn run(self, text: String) {\n        let this = Arc::new(self);\n        this.start();\n    }\n\n    fn share(self: &Arc<Self>) {\n        let again = Arc::clone(&self);\n        again.start();\n        let copy = self.clone();\n        copy.start();\n    }\n\n    fn chain(self, other: Other) {\n        let that = Arc::new(other);\n        that.start();\n        let late = Arc::new(self).start();\n        late.start();\n    }\n}\n";
        let rows = rows_of(&[("a.rs", source)], "a.rs", "start");
        assert_eq!(
            rows,
            [
                "16 Node.run>this.start UniqueCandidate EnclosingType [a.rs#Node.start]",
                "21 Node.share>again.start UniqueCandidate EnclosingType [a.rs#Node.start]",
                "23 Node.share>copy.start UniqueCandidate EnclosingType [a.rs#Node.start]",
                "28 Node.chain>that.start Ambiguous NameOnly [a.rs#Node.start, a.rs#Other.start]",
                "29 Node.chain>(..).start Ambiguous NameOnly [a.rs#Node.start, a.rs#Other.start]",
                "30 Node.chain>late.start Ambiguous NameOnly [a.rs#Node.start, a.rs#Other.start]",
            ]
        );
    }

    /// `self.clone()` gives `Self` only when the `clone` of the type returns
    /// `Self`. An inherent `clone` can return a different type.
    #[test]
    fn test_rust_clone_of_self_has_the_return_type_of_the_clone_of_the_type() {
        let other = "struct Node;\n\nstruct Other;\n\nimpl Other {\n    fn start(&self) {}\n}\n\nimpl Node {\n    fn start(&self) {}\n\n    fn clone(&self) -> Other {\n        Other\n    }\n\n    fn share(&self) {\n        let copy = self.clone();\n        copy.start();\n    }\n}\n";
        let rows = rows_of(&[("a.rs", other)], "a.rs", "start");
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].contains("[a.rs#Node.start]"), "{rows:?}");
        for clone in [
            "impl Clone for Node {\n    fn clone(&self) -> Self {\n        Node\n    }\n}\n",
            "impl Clone for Node {\n    fn clone(&self) -> Node {\n        Node\n    }\n}\n",
            "",
        ] {
            let source = format!("struct Node;\n\nimpl Node {{\n    fn start(&self) {{}}\n\n    fn share(&self) {{\n        let copy = self.clone();\n        copy.start();\n    }}\n}}\n\n{clone}");
            assert_eq!(
                rows_of(&[("a.rs", source.as_str())], "a.rs", "start"),
                ["8 Node.share>copy.start UniqueCandidate EnclosingType [a.rs#Node.start]"],
                "{clone}"
            );
        }
    }

    /// `Arc` and `Rc` have their own `clone`, `as_ref`, and other methods. A
    /// call of one of them on the wrapper is not a call of the method of the
    /// content.
    #[test]
    fn test_rust_method_of_the_wrapper_is_not_a_method_of_self() {
        let source = "use std::sync::Arc;\n\nstruct Node;\n\nimpl Clone for Node {\n    fn clone(&self) -> Self {\n        Node\n    }\n}\n\nimpl AsRef<Node> for Node {\n    fn as_ref(&self) -> &Node {\n        self\n    }\n}\n\nimpl Node {\n    fn start(&self) {}\n\n    fn run(self) {\n        let this = Arc::new(self);\n        this.clone();\n        this.as_ref();\n        this.start();\n    }\n}\n";
        assert_eq!(
            rows(&[("a.rs", source)], "a.rs"),
            [
                "21 Node.run>Arc::new External - []",
                "22 Node.run>this.clone External - []",
                "23 Node.run>this.as_ref External - []",
                "24 Node.run>this.start UniqueCandidate EnclosingType [a.rs#Node.start]",
            ]
        );
    }

    /// A method of a trait of `Arc` is the method of the wrapper only when the
    /// trait is in scope. `Borrow`, `Deref`, and `Any` are not in the prelude,
    /// thus without an import the call reaches the content.
    #[test]
    fn test_rust_trait_method_of_the_wrapper_needs_the_trait_in_scope() {
        let body = "struct Node;\n\nimpl Node {\n    fn borrow(&self) {}\n\n    fn deref(&self) {}\n\n    fn type_id(&self) {}\n\n    fn run(self) {\n        let this = Arc::new(self);\n        this.borrow();\n        this.deref();\n        this.type_id();\n    }\n}\n";
        let without = format!("use std::sync::Arc;\n\n{body}");
        assert_eq!(
            rows_of(&[("a.rs", without.as_str())], "a.rs", "borrow"),
            ["14 Node.run>this.borrow UniqueCandidate EnclosingType [a.rs#Node.borrow]"]
        );
        assert_eq!(
            rows_of(&[("a.rs", without.as_str())], "a.rs", "deref"),
            ["15 Node.run>this.deref UniqueCandidate EnclosingType [a.rs#Node.deref]"]
        );
        assert_eq!(
            rows_of(&[("a.rs", without.as_str())], "a.rs", "type_id"),
            ["16 Node.run>this.type_id UniqueCandidate EnclosingType [a.rs#Node.type_id]"]
        );
        let imported = format!(
            "use std::any::Any;\nuse std::borrow::Borrow;\nuse std::sync::Arc;\nuse core::ops::*;\n\n{body}"
        );
        for name in ["borrow", "deref", "type_id"] {
            let rows = rows_of(&[("a.rs", imported.as_str())], "a.rs", name);
            assert_eq!(rows.len(), 1, "{name}");
            assert!(rows[0].ends_with(" External - []"), "{rows:?}");
        }
    }

    /// With `self: &Arc<Self>` or `self: Rc<Self>`, `self.clone()` is the
    /// `clone` of the wrapper, also when the type has an inherent `clone`.
    /// A lifetime and `mut` in the reference do not change this.
    #[test]
    fn test_rust_clone_of_a_wrapped_self_parameter_is_the_wrapper() {
        for receiver in [
            "self: &Arc<Self>",
            "self: Arc<Self>",
            "mut self: Arc<Self>",
            "self: &std::rc::Rc<Self>",
            "self: &'a Arc<Self>",
            "self: &'a mut Rc<Node>",
            "self: &mut Arc<Self>",
        ] {
            let source = format!("use std::sync::Arc;\n\nstruct Node;\n\nstruct Other;\n\nimpl Other {{\n    fn start(&self) {{}}\n}}\n\nimpl Node {{\n    fn start(&self) {{}}\n\n    fn clone(&self) -> Other {{\n        Other\n    }}\n\n    fn share<'a>({receiver}) {{\n        let copy = self.clone();\n        copy.start();\n        copy.clone();\n    }}\n}}\n");
            assert_eq!(
                rows_of(&[("a.rs", source.as_str())], "a.rs", "start"),
                ["20 Node.share>copy.start UniqueCandidate EnclosingType [a.rs#Node.start]"],
                "{receiver}"
            );
            assert_eq!(
                rows_of(&[("a.rs", source.as_str())], "a.rs", "clone"),
                [
                    "19 Node.share>self.clone External - []",
                    "21 Node.share>copy.clone External - []",
                ],
                "{receiver}"
            );
        }
    }

    /// The `impl` block of a type in an inline module is not a symbol, thus
    /// the parent of its method is the module. The type of the method is the
    /// type of the `impl` block, not the module.
    #[test]
    fn test_rust_self_call_in_an_impl_block_of_an_inline_module() {
        let source = "mod shapes {\n    pub struct Circle;\n\n    impl Circle {\n        fn area(&self) {}\n\n        fn run(&self) {\n            self.area();\n        }\n    }\n}\n\nstruct Square;\n\nimpl Square {\n    fn area(&self) {}\n}\n";
        assert_eq!(
            rows_of(&[("a.rs", source)], "a.rs", "area"),
            ["8 shapes.Circle.run>self.area UniqueCandidate EnclosingType [a.rs#shapes.Circle.area]"]
        );
    }

    /// A `use` of a parent module is not in scope in an inline child module,
    /// but `use super::*` brings it into scope.
    #[test]
    fn test_rust_trait_of_the_wrapper_in_scope_of_the_module_of_the_call() {
        let item = |name: &str| {
            format!("    struct {name};\n\n    impl {name} {{\n        fn borrow(&self) {{}}\n\n        fn run(self) {{\n            let this = Arc::new(self);\n            this.borrow();\n        }}\n    }}\n")
        };
        let source = format!(
            "use std::borrow::Borrow;\nuse std::sync::Arc;\n\nmod plain {{\n    use std::sync::Arc;\n\n{}}}\n\nmod glob {{\n    use super::*;\n\n{}}}\n\nmod own {{\n    use std::sync::Arc;\n\n    mod deeper {{\n        use std::borrow::Borrow;\n    }}\n\n{}}}\n\nmod outer {{\n    use super::*;\n\n    mod inner {{\n        use super::*;\n\n{}    }}\n}}\n",
            item("Plain"),
            item("Glob"),
            item("Own"),
            item("Deep")
        );
        assert_eq!(
            rows_of(&[("a.rs", source.as_str())], "a.rs", "borrow"),
            [
                "14 plain.Plain.run>this.borrow UniqueCandidate EnclosingType [a.rs#plain.Plain.borrow]",
                "29 glob.Glob.run>this.borrow External - []",
                "48 own.Own.run>this.borrow UniqueCandidate EnclosingType [a.rs#own.Own.borrow]",
                "66 outer.inner.Deep.run>this.borrow External - []",
            ]
        );
    }

    /// A type of the repository with the name `Arc` is not the standard type.
    #[test]
    fn test_rust_repository_type_named_arc_is_not_a_wrapper_of_self() {
        let source = "struct Arc;\n\nimpl Arc {\n    fn new(node: Node) -> Arc {\n        Arc\n    }\n\n    fn start(&self) {}\n}\n\nstruct Node;\n\nimpl Node {\n    fn start(&self) {}\n\n    fn run(self) {\n        let this = Arc::new(self);\n        this.start();\n    }\n}\n";
        let rows = rows_of(&[("a.rs", source)], "a.rs", "start");
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].contains("EnclosingType"), "{rows:?}");
    }

    #[test]
    fn test_rust_workspace_crates_resolve_through_their_manifests() {
        let files = [
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.dependencies]\nutil = { path = \"crates/util\" }\nlog = \"0.4\"\n"),
            ("crates/util/Cargo.toml", "[package]\nname = \"util\"\n\n[lib]\npath = \"src/util.rs\"\n"),
            ("crates/util/src/util.rs", "pub mod command;\nmod cache;\nmod store;\n\npub use cache::*;\npub use store::Store;\n\npub fn init() {\n    command::new_command();\n}\n"),
            ("crates/util/src/store.rs", "pub struct Store;\n\nimpl Store {\n    pub fn global() {}\n}\n\npub struct Hidden;\n\nimpl Hidden {\n    pub fn global() {}\n}\n"),
            ("crates/util/src/cache.rs", "pub struct Cache;\n\nimpl Cache {\n    pub fn global() {}\n}\n"),
            ("crates/util/src/command.rs", "pub fn new_command() {\n    crate::init();\n    super::init();\n}\n"),
            ("crates/gadget-kit/Cargo.toml", "[package]\nname = \"gadget-kit\"\n"),
            ("crates/gadget-kit/src/lib.rs", "pub fn init() {}\n"),
            ("crates/log/Cargo.toml", "[package]\nname = \"log\"\n"),
            // A module in a file of a different crate has the name of the crate `util`.
            ("crates/log/src/lib.rs", "pub fn init() {}\n\npub mod util {\n    pub fn other() {}\n}\n"),
            ("crates/shapes/Cargo.toml", "[package]\nname = \"shapes-pkg\"\n\n[lib]\nname = \"shapes\"\n"),
            ("crates/shapes/src/lib.rs", "pub fn init() {}\n"),
            ("crates/app/Cargo.toml", "[package]\nname = \"app\"\n\n[dependencies]\nutil.workspace = true\nlog.workspace = true\nkit = { package = \"gadget-kit\", path = \"../gadget-kit\" }\nshapes-pkg = { path = \"../shapes\" }\n"),
            ("crates/app/src/main.rs", "use util::command::new_command;\n\nfn main() {\n    new_command();\n    util::command::new_command();\n    util::init();\n    kit::init();\n    log::init();\n    gadget_kit::init();\n    shapes::init();\n    util::Store::global();\n    util::Cache::global();\n    util::Hidden::global();\n}\n"),
        ];
        assert_eq!(
            rows(&files, "crates/app/src/main.rs"),
            [
                "4 main>new_command UniqueCandidate ImportedName [crates/util/src/command.rs#new_command]",
                "5 main>util::command::new_command UniqueCandidate QualifiedPath [crates/util/src/command.rs#new_command]",
                "6 main>util::init UniqueCandidate QualifiedPath [crates/util/src/util.rs#init]",
                "7 main>kit::init UniqueCandidate QualifiedPath [crates/gadget-kit/src/lib.rs#init]",
                "8 main>log::init External - []",
                "9 main>gadget_kit::init Unresolved - []",
                "10 main>shapes::init UniqueCandidate QualifiedPath [crates/shapes/src/lib.rs#init]",
                "11 main>util::Store::global UniqueCandidate QualifiedPath [crates/util/src/store.rs#Store.global]",
                "12 main>util::Cache::global UniqueCandidate QualifiedPath [crates/util/src/cache.rs#Cache.global]",
                "13 main>util::Hidden::global Unresolved - []",
            ]
        );
        assert_eq!(
            rows(&files, "crates/util/src/command.rs"),
            [
                "2 new_command>crate::init UniqueCandidate QualifiedPath [crates/util/src/util.rs#init]",
                "3 new_command>super::init UniqueCandidate QualifiedPath [crates/util/src/util.rs#init]",
            ]
        );
        assert_eq!(
            rows(&files, "crates/util/src/util.rs"),
            ["9 init>command::new_command UniqueCandidate QualifiedPath [crates/util/src/command.rs#new_command]"]
        );
    }

    /// The time to index a workspace of `crates` crates. Each crate has a
    /// library with a named root file, two modules, and a binary in the same
    /// directory. It calls four other crates by a path and by an import. It
    /// gets one type from the prelude of a crate with a wildcard import.
    fn workspace_crates_resolve_at(crates: usize) -> std::time::Duration {
        const NEIGHBORS: usize = 4;
        let mut files: Vec<(String, String)> = Vec::new();
        let mut shared =
            String::from("[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.dependencies]\n");
        for number in 0..crates {
            let name = format!("unit{number}");
            shared.push_str(&format!("{name} = {{ path = \"crates/{name}\" }}\n"));
            let mut manifest = format!(
                "[package]\nname = \"{name}\"\n\n[lib]\npath = \"src/{name}.rs\"\n\n[dependencies]\n"
            );
            // The type and its method have a different name in each crate.
            // A method name that each crate has costs the number of the
            // crates for each call, and that cost is not the cost of the paths.
            let next = (number + 1) % crates;
            let mut root = format!(
                "pub mod part;\npub mod prelude;\n\nuse unit{next}::prelude::*;\n\npub fn start() {{}}\n\npub fn typed(thing: &Thing{next}) {{\n    thing.go{next}();\n}}\n\npub fn run() {{\n"
            );
            let mut imports = String::new();
            let mut part = format!(
                "pub struct Thing{number};\n\nimpl Thing{number} {{\n    pub fn go{number}(&self) {{}}\n}}\n\npub fn work() {{\n"
            );
            for step in 1..=NEIGHBORS {
                let other = format!("unit{}", (number + step) % crates);
                manifest.push_str(&format!("{other}.workspace = true\n"));
                root.push_str(&format!(
                    "    {other}::start();\n    {other}::part::work();\n"
                ));
                imports.push_str(&format!("use {other}::start as start{step};\n"));
                part.push_str(&format!("    start{step}();\n"));
            }
            root.push_str("}\n");
            part.push_str("}\n");
            let directory = format!("crates/{name}");
            files.push((format!("{directory}/Cargo.toml"), manifest));
            files.push((format!("{directory}/src/{name}.rs"), root));
            files.push((
                format!("{directory}/src/part.rs"),
                format!("{imports}\n{part}"),
            ));
            files.push((
                format!("{directory}/src/prelude.rs"),
                format!("pub use crate::part::Thing{number};\n"),
            ));
            files.push((
                format!("{directory}/src/main.rs"),
                format!("fn main() {{\n    {name}::run();\n}}\n"),
            ));
        }
        files.push(("Cargo.toml".to_string(), shared));
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let started = crate::index::timing::Stopwatch::start();
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let edges = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| reference.resolution.status == super::Status::UniqueCandidate)
            .count();
        assert_eq!(edges, crates * (3 * NEIGHBORS + 2));
        elapsed
    }

    #[test]
    fn test_each_call_between_the_crates_of_a_workspace_resolves() {
        workspace_crates_resolve_at(12);
    }

    /// The cost for each crate must not grow with the number of the crates.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_calls_between_the_crates_of_a_workspace_resolve_in_linear_time() {
        assert_scales_linearly("crates", 1_500, workspace_crates_resolve_at);
    }

    /// Two modules of one file can import one type. The type is one type.
    #[test]
    fn test_rust_type_that_two_modules_of_a_file_import_is_one_type() {
        let files = [
            ("src/lib.rs", "pub mod shapes;\npub mod user;\n"),
            ("src/shapes.rs", "pub struct Circle;\n\nimpl Circle {\n    pub fn area(&self) {}\n}\n"),
            ("src/user.rs", "mod first {\n    use crate::shapes::Circle;\n\n    fn run(circle: &Circle) {\n        circle.area();\n    }\n}\n\nmod second {\n    use crate::shapes::Circle;\n\n    fn run(circle: &Circle) {\n        circle.area();\n    }\n}\n"),
        ];
        assert_eq!(
            rows_of(&files, "src/user.rs", "area"),
            [
                "5 first.run>circle.area UniqueCandidate ReceiverDeclaredType [src/shapes.rs#Circle.area]",
                "13 second.run>circle.area UniqueCandidate ReceiverDeclaredType [src/shapes.rs#Circle.area]",
            ]
        );
    }

    /// `use kit::prelude::*` gives each name that the prelude exports, also a
    /// name that the prelude exports again from a different module.
    #[test]
    fn test_rust_type_from_a_wildcard_import_of_a_module_that_exports_it_again() {
        let files = [
            ("Cargo.toml", "[package]\nname = \"kit\"\n\n[lib]\npath = \"src/kit.rs\"\n"),
            ("src/kit.rs", "mod app;\npub mod prelude;\npub mod user;\n\npub use app::*;\n"),
            ("src/app.rs", "pub struct App;\n\nimpl App {\n    pub fn quit(&self) {}\n}\n"),
            ("src/prelude.rs", "pub use crate::App;\n"),
            ("src/user.rs", "use crate::prelude::*;\n\nfn run(cx: &App) {\n    cx.quit();\n    cx.theme();\n}\n\npub trait Themed {\n    fn theme(&self);\n}\n\nimpl Themed for App {\n    fn theme(&self) {}\n}\n"),
            ("other/src/lib.rs", "pub struct App;\n\nimpl App {\n    pub fn quit(&self) {}\n}\n"),
        ];
        assert_eq!(
            rows(&files, "src/user.rs"),
            [
                "4 run>cx.quit UniqueCandidate ReceiverDeclaredType [src/app.rs#App.quit]",
                "5 run>cx.theme UniqueCandidate ReceiverDeclaredType [src/user.rs#App.theme]",
            ]
        );
    }

    /// `pub use inner::Original as Public` gives the type `Original` to the
    /// path `dep::Public`, which has no type with the name `Public`.
    #[test]
    fn test_rust_path_to_a_type_that_a_module_exports_with_a_different_name() {
        let files = [
            ("Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("src/lib.rs", "pub mod dep;\nmod user;\n\nfn run() {\n    dep::Public::make();\n}\n\nfn typed(value: dep::Public) {\n    value.size();\n}\n"),
            ("src/user.rs", "fn run() {\n    crate::dep::Public::make();\n}\n"),
            ("src/dep.rs", "mod inner;\n\npub use inner::Original as Public;\n"),
            ("src/dep/inner.rs", "pub struct Original;\n\nimpl Original {\n    pub fn make() {}\n\n    pub fn size(&self) {}\n}\n"),
        ];
        assert_eq!(
            rows(&files, "src/lib.rs"),
            [
                "5 run>dep::Public::make UniqueCandidate QualifiedPath [src/dep/inner.rs#Original.make]",
                "9 typed>value.size UniqueCandidate ReceiverDeclaredType [src/dep/inner.rs#Original.size]",
            ]
        );
        assert_eq!(
            rows(&files, "src/user.rs"),
            ["2 run>crate::dep::Public::make UniqueCandidate QualifiedPath [src/dep/inner.rs#Original.make]"]
        );
    }

    /// The first name of a path can be a module in the file. A crate or a
    /// function of the file with a name of the path is not the target.
    #[test]
    fn test_rust_path_that_starts_at_a_module_in_the_file() {
        let source = "use perf as backend;\nuse perf::reset;\n\npub fn run() {\n    backend::open();\n    reset();\n}\n\nfn events() {}\n\npub mod perf {\n    use super::*;\n\n    pub fn open() {\n        perf::events();\n    }\n\n    pub fn reset() {}\n\n    pub fn events() {}\n}\n";
        let files = [
            ("Cargo.toml", "[workspace]\nmembers = [\"app\", \"perf\"]\n"),
            (
                "app/Cargo.toml",
                "[package]\nname = \"app\"\n\n[lib]\npath = \"src/app.rs\"\n",
            ),
            ("app/src/app.rs", source),
            ("perf/Cargo.toml", "[package]\nname = \"perf\"\n"),
            (
                "perf/src/lib.rs",
                "pub fn open() {}\n\npub fn events() {}\n",
            ),
        ];
        assert_eq!(
            rows(&files, "app/src/app.rs"),
            [
                "5 run>backend::open UniqueCandidate QualifiedPath [app/src/app.rs#perf.open]",
                "6 run>reset UniqueCandidate ImportedName [app/src/app.rs#perf.reset]",
                "15 perf.open>perf::events UniqueCandidate QualifiedPath [app/src/app.rs#perf.events]",
            ]
        );
    }

    #[test]
    fn test_rust_turbofish_call_is_a_call() {
        let source = "fn helper<T>() {}\n\nstruct Item;\n\nimpl Item {\n    fn run<T>(&self) {}\n\n    fn make<T>() {}\n}\n\nfn main(item: Item) {\n    helper::<u8>();\n    item.run::<u8>();\n    Item::make::<u8>();\n}\n";
        assert_eq!(
            rows(&[("a.rs", source)], "a.rs"),
            [
                "12 main>helper UniqueCandidate SameFile [a.rs#helper]",
                "13 main>item.run UniqueCandidate ReceiverDeclaredType [a.rs#Item.run]",
                "14 main>Item::make UniqueCandidate QualifiedPath [a.rs#Item.make]",
            ]
        );
    }

    #[test]
    fn test_rust_impl_of_a_qualified_type_keeps_the_path() {
        let source = "mod a {\n    pub struct Node;\n}\n\nmod b {\n    pub struct Node;\n}\n\nimpl a::Node {\n    fn run(&self) {}\n}\n\nimpl b::Node {\n    fn run(&self) {}\n}\n\nfn go(node: b::Node) {\n    node.run();\n}\n";
        let keys = crate::index::extract::testing::keys(crate::core::Language::Rust, source);
        assert!(keys.contains(&"file#a.Node.run".to_string()), "{keys:?}");
        assert!(keys.contains(&"file#b.Node.run".to_string()), "{keys:?}");
        let rows = rows(&[("a.rs", source)], "a.rs");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].ends_with("[a.rs#b.Node.run]"), "{rows:?}");
    }

    #[test]
    fn test_rust_declared_type_with_a_module_path_resolves() {
        let files = [
            ("Cargo.toml", "[package]\nname = \"shop\"\n"),
            ("src/lib.rs", "pub mod shapes;\npub mod other;\n"),
            (
                "src/shapes.rs",
                "pub struct Circle;\n\nimpl Circle {\n    pub fn area(&self) {}\n}\n",
            ),
            (
                "src/other.rs",
                "pub struct Pair {\n    lead: crate::shapes::Circle,\n    list: Vec<shapes::Circle>,\n}\n\nimpl Pair {\n    fn run(&self, given: crate::shapes::Circle) {\n        self.lead.area();\n        given.area();\n    }\n}\n",
            ),
        ];
        let found = "UniqueCandidate ReceiverDeclaredType [src/shapes.rs#Circle.area]";
        assert_eq!(
            rows_of(&files, "src/other.rs", "area"),
            [
                format!("8 Pair.run>(..).area {found}"),
                format!("9 Pair.run>given.area {found}")
            ]
        );
    }

    #[test]
    fn test_rust_qualifier_of_a_missing_module_gives_no_edge() {
        let source = "struct Widget;\n\nimpl Widget {\n    fn run() {}\n}\n\nfn main() {\n    vendor::Widget::run();\n}\n";
        let rows = rows(&[("a.rs", source)], "a.rs");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(!rows[0].contains("UniqueCandidate"), "{rows:?}");
    }

    #[test]
    fn test_explicit_import_of_an_outside_type_does_not_use_a_local_type_java() {
        let files = [
            (
                "Main.java",
                "package app;\n\nimport vendor.Widget;\n\nclass Main {\n    void run() {\n        new Widget();\n    }\n}\n",
            ),
            ("Widget.java", "package local;\n\npublic class Widget {}\n"),
        ];
        let rows = rows(&files, "Main.java");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(!rows[0].contains("UniqueCandidate"), "{rows:?}");
    }

    #[test]
    fn test_a_declaration_of_another_overload_stays_cpp() {
        let source = "int parse(int);\n\nint parse(double value) {\n    return 1;\n}\n\nint run() {\n    return parse(1);\n}\n";
        let rows = rows(&[("a.cpp", source)], "a.cpp");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(!rows[0].contains("parse~2"), "{rows:?}");
    }

    #[test]
    fn test_static_import_selects_an_overload_by_arity_java() {
        let files = [
            (
                "Util.java",
                "package u;\n\npublic class Util {\n    public static void parse(int a) {}\n\n    public static void parse(int a, int b) {}\n}\n",
            ),
            (
                "Main.java",
                "package m;\n\nimport static u.Util.parse;\n\nclass Main {\n    void run() {\n        parse(1);\n    }\n}\n",
            ),
        ];
        let rows = rows(&files, "Main.java");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].contains("UniqueCandidate"), "{rows:?}");
        assert!(rows[0].ends_with("[Util.java#Util.parse]"), "{rows:?}");
    }

    #[test]
    fn test_member_of_a_function_value_is_not_an_invocation() {
        let source = "function run() {\n  const handler = () => 1;\n  handler.call(null);\n  handler.toString();\n}\n";
        let rows = rows(&[("a.js", source)], "a.js");
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[0].ends_with("[a.js#run.handler]"), "{rows:?}");
        assert!(!rows[1].contains("run.handler"), "{rows:?}");
    }

    #[test]
    fn test_java_array_dimensions_after_the_name_select_the_overload() {
        let source = "class Item {}\n\nclass Main {\n    void choose(Item a) {}\n\n    void choose(Item[] a) {}\n\n    void run() {\n        Item values[] = {};\n        choose(values);\n    }\n}\n";
        let rows = rows(&[("Main.java", source)], "Main.java");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].ends_with("[Main.java#Main.choose~2]"), "{rows:?}");
    }

    #[test]
    fn test_java_varargs_parameter_has_an_array_type() {
        let source = "class Item {\n    void name() {}\n}\n\nclass Main {\n    void run(Item... items) {\n        for (var item : items) {\n            item.name();\n        }\n    }\n}\n";
        assert_eq!(
            rows_of(&[("Main.java", source)], "Main.java", "name"),
            ["8 Main.run>item.name UniqueCandidate ReceiverDeclaredType [Main.java#Item.name]"]
        );
    }

    #[test]
    fn test_cpp_call_on_a_value_member_chain_is_kept() {
        let source = "struct Item {\n    void reset() {}\n};\n\nstruct Holder {\n    Item plain_;\n    std::unique_ptr<Item> smart_;\n\n    void run() {\n        this->plain_.reset();\n        this->smart_.reset();\n    }\n};\n";
        let rows = rows(&[("a.cpp", source)], "a.cpp");
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[0].contains("UniqueCandidate"), "{rows:?}");
        assert!(rows[0].ends_with("[a.cpp#Item.reset]"), "{rows:?}");
        assert!(!rows[1].contains("UniqueCandidate"), "{rows:?}");
    }

    #[test]
    fn test_csharp_this_initializer_calls_the_other_constructor() {
        let source =
            "class Item {\n    public Item(int a) {}\n\n    public Item() : this(1) {}\n}\n";
        let rows = rows(&[("Item.cs", source)], "Item.cs");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].ends_with("[Item.cs#Item.Item]"), "{rows:?}");
    }

    /// `packages` packages of two files, in which one file calls a function
    /// of the other file. The shape gives Go packages (a directory each) or
    /// Java packages (a package clause each, all in one directory).
    fn calls_between_the_files_of_packages_resolve_at(
        packages: usize,
        java: bool,
    ) -> std::time::Duration {
        let mut sources: Vec<(String, String)> = vec![(
            "go.mod".to_string(),
            "module example.com/shop\n".to_string(),
        )];
        for package in 0..packages {
            if java {
                sources.push((
                    format!("src/A{package}.java"),
                    format!("package p{package};\n\nclass A{package} {{\n    void run() {{ B{package}.help{package}(); }}\n}}\n"),
                ));
                sources.push((
                    format!("src/B{package}.java"),
                    format!("package p{package};\n\nclass B{package} {{\n    static void help{package}() {{}}\n}}\n"),
                ));
            } else {
                sources.push((
                    format!("p{package}/a.go"),
                    format!("package p{package}\n\nfunc run() {{\n\thelp()\n}}\n"),
                ));
                sources.push((
                    format!("p{package}/b.go"),
                    format!("package p{package}\n\nfunc help() {{}}\n"),
                ));
            }
        }
        let files: Vec<(&str, &str)> = sources
            .iter()
            .map(|(path, source)| (path.as_str(), source.as_str()))
            .collect();
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        let started = crate::index::timing::Stopwatch::start();
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let unique = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| reference.resolution.status == super::Status::UniqueCandidate)
            .count();
        assert_eq!(unique, packages);
        elapsed
    }

    /// The shared lists of `package_files` give the files that a comparison
    /// of each pair of files gives.
    #[test]
    fn test_package_files_match_the_comparison_of_each_pair() {
        let files = [
            ("go.mod", "module example.com/shop\n"),
            ("shop/a.go", "package shop\n\nfunc A() {}\n"),
            ("shop/b.go", "package shop\n\nfunc B() {}\n"),
            ("shop/c_test.go", "package shop_test\n\nfunc C() {}\n"),
            ("shop/e_test.go", "package shop\n\nfunc E() {}\n"),
            ("shop/f_test.go", "package shop_test\n\nfunc F() {}\n"),
            ("shop/g.go", "package other\n\nfunc G() {}\n"),
            ("shop/d.js", "function d() {}\n"),
            ("main.go", "package main\n\nfunc main() {}\n"),
            ("src/A.java", "package p;\n\nclass A {}\n"),
            ("src/B.java", "package p;\n\nclass B {}\n"),
            ("other/C.java", "package q;\n\nclass C {}\n"),
            (
                "src/D.cs",
                "namespace P { class D {} }\nnamespace Q { class E {} }\n",
            ),
            ("src/F.cs", "namespace Q { class F {} }\n"),
            ("src/G.cs", "namespace P { class G {} }\n"),
            ("src/H.php", "<?php\nnamespace P;\nclass H {}\n"),
            ("src/J.cs", "namespace P { class D {} }\n"),
            ("src/i.py", "def i():\n    pass\n"),
            ("src/k.rb", "def k; end\n"),
        ];
        let (facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        let resolver = super::Resolver::new(&facts, &manifests);
        for file in 0..facts.len() {
            let has_packages = matches!(
                resolver.family(file),
                super::Family::Go
                    | super::Family::Java
                    | super::Family::CSharp
                    | super::Family::Php
            );
            let expected: Vec<usize> = (0..facts.len())
                .filter(|other| has_packages && resolver.same_package(file, *other))
                .collect();
            assert_eq!(
                *resolver.package_files(file),
                expected,
                "{}",
                facts[file].file
            );
            for other in &facts {
                for symbol in &other.symbols {
                    let name = symbol.name.as_str();
                    let expected: Vec<super::Id> = expected
                        .iter()
                        .flat_map(|package_file| resolver.named_in(name, *package_file))
                        .collect();
                    assert_eq!(resolver.package_named(file, name), expected, "{name}");
                }
            }
            for other in 0..facts.len() {
                assert_eq!(resolver.in_package(file, other), expected.contains(&other));
            }
        }
        assert!(facts.iter().any(|file| file.modules.len() > 1));
    }

    /// A file with many namespaces is in many groups. The index of the names
    /// of the packages has a constant number of entries for each symbol, not
    /// one entry for each namespace of the file.
    #[test]
    fn test_package_name_index_is_linear_in_the_symbols_of_a_file_with_many_namespaces() {
        let namespaces = 200;
        let mut source = String::new();
        for namespace in 0..namespaces {
            source.push_str(&format!(
                "namespace N{namespace} {{ class C{namespace} {{}} }}\n"
            ));
        }
        let files = [("src/Many.cs", source.as_str())];
        let (facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        let resolver = super::Resolver::new(&facts, &manifests);
        let symbols: usize = facts.iter().map(|file| file.symbols.len()).sum();
        assert_eq!(facts[0].modules.len(), namespaces);
        assert!(
            resolver.packages().entries() <= 3 * symbols,
            "{} entries for {symbols} symbols",
            resolver.packages().entries()
        );
    }

    /// One Go function with `depth` nested closures. Each closure has a parameter `r`, and
    /// calls its method after the closure inside it, so that the nearest block of each use is far from
    /// the last block that starts before it. Each `r` is a local name of the function.
    /// The time of `rounds` resolutions, each on a new copy of the facts.
    fn nested_closures_resolve_at(depth: usize, rounds: usize) -> std::time::Duration {
        let mut source = String::from(
            "package p\n\ntype T struct{}\n\nfunc (T) Run() {}\n\nfunc Run() {\n\t_ = ",
        );
        source.push_str(&"func(r T) {\n\t_ = ".repeat(depth));
        source.push_str("0\n");
        source.push_str(&"\tr.Run()\n}\n".repeat(depth));
        source.push_str("}\n");
        let files = [("p/run.go", source.as_str())];
        let (facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        let locals = facts[0]
            .locals
            .iter()
            .filter(|local| local.name.name == "r")
            .count();
        assert_eq!(locals, depth);
        let mut elapsed = std::time::Duration::ZERO;
        for _ in 0..rounds {
            let mut copy = facts.clone();
            let started = crate::index::timing::Stopwatch::start();
            super::resolve_references_with(&mut copy, &manifests);
            elapsed += started.elapsed();
        }
        elapsed
    }

    /// The nearest local name of many names of one function is found without a look at each
    /// of them.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_the_locals_of_nested_closures_resolve_in_linear_time() {
        crate::index::timing::assert_scales_linearly("nested closures", 4_000, |depth| {
            nested_closures_resolve_at(depth, 4)
        });
    }

    /// The files of a package are found without a comparison of each file of
    /// the repository with each other file.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_calls_between_the_files_of_many_packages_resolve_in_linear_time() {
        crate::index::timing::assert_scales_linearly("go", 64_000, |size| {
            calls_between_the_files_of_packages_resolve_at(size, false)
        });
        crate::index::timing::assert_scales_linearly("java", 16_000, |size| {
            calls_between_the_files_of_packages_resolve_at(size, true)
        });
    }

    /// `classes` Java classes in one file, each with a method `help`, and a
    /// call of the method of each class.
    fn calls_of_one_method_name_in_many_classes_resolve_at(classes: usize) -> std::time::Duration {
        let mut source = String::from("package p;\n\n");
        for class in 0..classes {
            source.push_str(&format!(
                "class B{class} {{\n    static void help() {{}}\n}}\n\nclass A{class} {{\n    void run() {{ B{class}.help(); }}\n}}\n\n"
            ));
        }
        let files = [("src/P.java", source.as_str())];
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&files);
        let started = crate::index::timing::Stopwatch::start();
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let unique = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| reference.resolution.status == super::Status::UniqueCandidate)
            .count();
        assert_eq!(unique, classes);
        elapsed
    }

    /// The members of a type are found without a look at each member of
    /// the repository with the same name.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_one_method_name_in_many_classes_resolves_in_linear_time() {
        crate::index::timing::assert_scales_linearly(
            "classes",
            64_000,
            calls_of_one_method_name_in_many_classes_resolve_at,
        );
    }

    /// One C# partial class in `parts` files. Each part calls a method of the
    /// next part, a method of the parent class that each part names, and, from
    /// a nested class, a static method of a different part.
    fn calls_between_the_parts_of_a_type_resolve_at(parts: usize) -> std::time::Duration {
        let mut sources = vec![(
            "Base.cs".to_string(),
            "namespace N;\nclass Base {\n    protected void Top() {}\n}\npartial class A {\n    static void Shared() {}\n}\n"
                .to_string(),
        )];
        for part in 0..parts {
            sources.push((
                format!("A{part}.cs"),
                format!(
                    "namespace N;\npartial class A : Base {{\n    void M{part}() {{ M{}(); Top(); base.Top(); }}\n    class C{part} {{\n        void Run() {{ Shared(); }}\n    }}\n}}\n",
                    (part + 1) % parts
                ),
            ));
        }
        let inputs: Vec<(&str, &str)> = sources
            .iter()
            .map(|(path, source)| (path.as_str(), source.as_str()))
            .collect();
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&inputs);
        let started = crate::index::timing::Stopwatch::start();
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let unique = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| reference.resolution.status == super::Status::UniqueCandidate)
            .count();
        assert_eq!(unique, parts * 4);
        elapsed
    }

    /// A call in one part of a type does not read each other part.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_calls_between_the_parts_of_a_type_resolve_in_linear_time() {
        crate::index::timing::assert_scales_linearly(
            "parts",
            8_000,
            calls_between_the_parts_of_a_type_resolve_at,
        );
    }

    /// One Go package of `files` files, in which each file calls a function
    /// of the next file and a function `New` that each package of a
    /// different directory also has.
    fn calls_in_one_large_package_resolve_at(files: usize) -> std::time::Duration {
        let mut sources: Vec<(String, String)> = vec![(
            "go.mod".to_string(),
            "module example.com/shop\n".to_string(),
        )];
        for position in 0..files {
            sources.push((
                format!("shop/f{position}.go"),
                format!(
                    "package shop\n\nfunc f{position}() {{\n\tf{}()\n\tNew()\n}}\n",
                    (position + 1) % files
                ),
            ));
            sources.push((
                format!("other{position}/new.go"),
                format!("package other{position}\n\nfunc New() {{}}\n"),
            ));
        }
        sources.push((
            "shop/new.go".to_string(),
            "package shop\n\nfunc New() {}\n".to_string(),
        ));
        let inputs: Vec<(&str, &str)> = sources
            .iter()
            .map(|(path, source)| (path.as_str(), source.as_str()))
            .collect();
        let (mut facts, manifests) = crate::index::imports::testing::index_with_manifests(&inputs);
        let started = crate::index::timing::Stopwatch::start();
        super::resolve_references_with(&mut facts, &manifests);
        let elapsed = started.elapsed();
        let unique = facts
            .iter()
            .flat_map(|file| &file.references)
            .filter(|reference| reference.resolution.status == super::Status::UniqueCandidate)
            .count();
        assert_eq!(unique, files * 2);
        elapsed
    }

    /// A lookup of a name in a package does not read each file of the
    /// package, nor each definition of the name in the repository.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_calls_in_one_large_package_resolve_in_linear_time() {
        crate::index::timing::assert_scales_linearly(
            "files",
            32_000,
            calls_in_one_large_package_resolve_at,
        );
    }
}

#[cfg(test)]
mod ecma_tests {
    use super::testing::rows;

    /// The rows of `file` whose callee is `callee`.
    fn rows_for(files: &[(&str, &str)], file: &str, callee: &str) -> Vec<String> {
        rows(files, file)
            .into_iter()
            .filter(|row| {
                row.split(' ')
                    .nth(1)
                    .is_some_and(|call| call.ends_with(&format!(">{callee}")))
            })
            .collect()
    }

    #[test]
    fn test_global_builtin_does_not_bind_to_a_repository_type() {
        let node = "export class Set {\n  constructor() {}\n  static of(): Set {\n    return new Set();\n  }\n}\nexport class Date {\n  constructor() {}\n}\n";
        for extension in ["ts", "js", "tsx", "jsx"] {
            let app = "export function run() {\n  const seen = new Set();\n  Set.of();\n  return new Date();\n}\n";
            let imports = "import { Set } from './nodes/Set.node';\nexport function run() {\n  return new Set();\n}\n";
            let declares = "class Date {\n  constructor() {}\n}\nexport function run() {\n  return new Date();\n}\n";
            let node_file = format!("nodes/Set.node.{extension}");
            let app_file = format!("app.{extension}");
            let imports_file = format!("imports.{extension}");
            let declares_file = format!("declares.{extension}");
            let files = [
                (node_file.as_str(), node),
                (app_file.as_str(), app),
                (imports_file.as_str(), imports),
                (declares_file.as_str(), declares),
            ];
            for callee in ["Set", "Date"] {
                let found = rows_for(&files, &app_file, callee);
                assert!(
                    !found.is_empty() && found.iter().all(|row| row.contains(" External - []")),
                    "{extension} {callee}: {found:?}"
                );
            }
            // A repository method `of` can be a static member that the source adds to `Set`.
            let found = rows_for(&files, &app_file, "Set.of");
            assert_eq!(found, ["3 run>Set.of Unresolved - []"], "{extension}");
            let found = rows_for(&files, &imports_file, "Set");
            assert_eq!(
                found,
                [format!(
                    "3 run>Set UniqueCandidate QualifiedPath [{node_file}#Set.constructor]"
                )],
                "{extension}"
            );
            let found = rows_for(&files, &declares_file, "Date");
            assert_eq!(
                found,
                [format!(
                    "5 run>Date UniqueCandidate QualifiedPath [{declares_file}#Date.constructor]"
                )],
                "{extension}"
            );
        }
    }
}

#[cfg(test)]
mod ecma_overload_tests {
    use super::testing::rows;

    #[test]
    fn test_overload_signatures_merge_with_the_implementation_typescript() {
        let repo = "export class Repo {\n  find(id: string): string;\n  find(id: number, all: boolean): string;\n  find(id: unknown, all?: boolean): string {\n    return String(id);\n  }\n  run(): string {\n    return this.find('a');\n  }\n}\n";
        let util = "export function format(value: number): string;\nexport function format(value: string): string;\nexport function format(value: unknown): string {\n  return String(value);\n}\n";
        let main = "import { Repo } from './repo';\nimport { format } from './util';\n\nexport function run(repo: Repo): string {\n  return repo.find(1, true) + format(2) + new Repo().find('b');\n}\n";
        for extension in ["ts", "tsx"] {
            let repo_file = format!("repo.{extension}");
            let util_file = format!("util.{extension}");
            let main_file = format!("main.{extension}");
            let files = [
                (repo_file.as_str(), repo),
                (util_file.as_str(), util),
                (main_file.as_str(), main),
            ];
            let implementation = format!("[repo.{extension}#Repo.find~3]");
            let found = rows(&files, &main_file);
            assert!(
                found.contains(&format!(
                    "5 run>repo.find UniqueCandidate ReceiverDeclaredType {implementation}"
                )),
                "{found:?}"
            );
            assert!(
                found.contains(&format!(
                    "5 run>format UniqueCandidate ImportedName [util.{extension}#format~3]"
                )),
                "{found:?}"
            );
            let found = rows(&files, &repo_file);
            assert!(
                found.contains(&format!(
                    "8 Repo.run>self.find UniqueCandidate EnclosingType {implementation}"
                )),
                "{found:?}"
            );
        }
    }
}

#[cfg(test)]
mod ecma_generic_tests {
    use super::testing::rows;

    const DI: &str = "export type Constructable<T = unknown> = new (...args: any[]) => T;\nexport type AbstractConstructable<T = unknown> = abstract new (...args: any[]) => T;\nexport type ServiceIdentifier<T = unknown> = Constructable<T> | AbstractConstructable<T>;\n\nclass ContainerClass {\n  get<T>(type: ServiceIdentifier<T>): T {\n    return undefined as T;\n  }\n\n  make<T>(factory: () => T): T {\n    return factory();\n  }\n\n  first<T>(items: T[]): T {\n    return items[0];\n  }\n\n  build<T>(type: new () => T): T {\n    return new type();\n  }\n}\n\nexport const Container = new ContainerClass();\n";
    const SERVICES: &str = "export class Repo {\n  plain(): number {\n    return 1;\n  }\n}\n\nexport class T {\n  plain(): number {\n    return 2;\n  }\n}\n";
    const MAIN: &str = "import { Container } from './di';\nimport { Repo } from './services';\n\nexport function run(): number {\n  const a = Container.get(Repo).plain();\n  const b = Container.make(() => new Repo()).plain();\n  const c = Container.first([new Repo()]).plain();\n  const d = Container.build(Repo).plain();\n  return a + b + c + d;\n}\n";

    /// `new () => () => T` makes a function, not a `T`, thus the argument
    /// does not give the type of the result.
    #[test]
    fn test_constructor_of_a_function_does_not_give_the_result_typescript() {
        let di = "export type Factory<T> = new () => () => T;\nexport type Direct<T> = new (make: () => T) => T;\n\nclass ContainerClass {\n  wrapped<T>(type: Factory<T>): T {\n    return undefined as T;\n  }\n\n  direct<T>(type: Direct<T>): T {\n    return undefined as T;\n  }\n}\n\nexport const Container = new ContainerClass();\n";
        let main = "import { Container } from './di';\nimport { Repo } from './services';\n\nexport function run(): number {\n  return Container.wrapped(Repo).plain() + Container.direct(Repo).plain();\n}\n";
        for extension in ["ts", "tsx"] {
            let di_file = format!("di.{extension}");
            let services = format!("services.{extension}");
            let main_file = format!("main.{extension}");
            let files = [
                (di_file.as_str(), di),
                (services.as_str(), SERVICES),
                (main_file.as_str(), main),
            ];
            let found: Vec<String> = rows(&files, &main_file)
                .into_iter()
                .filter(|row| row.contains(">(..).plain "))
                .collect();
            let repo = format!("[services.{extension}#Repo.plain]");
            assert_eq!(found.len(), 2, "{found:?}");
            assert!(!found[0].ends_with(&repo), "{found:?}");
            assert!(found[1].ends_with(&repo), "{found:?}");
        }
    }

    #[test]
    fn test_generic_result_of_a_constructor_argument_typescript() {
        for extension in ["ts", "tsx"] {
            let di = format!("di.{extension}");
            let services = format!("services.{extension}");
            let main = format!("main.{extension}");
            let files = [
                (di.as_str(), DI),
                (services.as_str(), SERVICES),
                (main.as_str(), MAIN),
            ];
            let found: Vec<String> = rows(&files, &main)
                .into_iter()
                .filter(|row| row.contains(">(..).plain ") || row.contains(">Container."))
                .collect();
            let repo = format!("[services.{extension}#Repo.plain]");
            let get = format!("[di.{extension}#ContainerClass.get]");
            let build = format!("[di.{extension}#ContainerClass.build]");
            assert!(
                found.contains(&format!(
                    "5 run>Container.get UniqueCandidate ReceiverDeclaredType {get}"
                )),
                "{found:?}"
            );
            assert!(
                found.contains(&format!(
                    "5 run>(..).plain UniqueCandidate ReceiverDeclaredType {repo}"
                )),
                "{found:?}"
            );
            assert!(
                found.contains(&format!(
                    "8 run>Container.build UniqueCandidate ReceiverDeclaredType {build}"
                )),
                "{found:?}"
            );
            assert!(
                found.contains(&format!(
                    "8 run>(..).plain UniqueCandidate ReceiverDeclaredType {repo}"
                )),
                "{found:?}"
            );
            // The type parameter `T` is not the class `T`, and a value argument gives no type.
            for line in ["6", "7"] {
                assert!(
                    found
                        .iter()
                        .any(|row| row.starts_with(&format!("{line} run>(..).plain "))
                            && !row.contains("UniqueCandidate")),
                    "{line}: {found:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod ecma_decorator_tests {
    use super::testing::rows;

    #[test]
    fn test_decorator_call_has_the_decorated_definition_as_its_caller_typescript() {
        let decorators = "export function RestController(path: string) {\n  return (target: unknown) => target;\n}\n\nexport function Get(path: string) {\n  return (target: unknown, key: string) => key;\n}\n";
        let typed = "import { RestController, Get } from './decorators';\n\n@RestController('/x')\nexport class Controller {\n  @Get('/list')\n  list(): number {\n    return 1;\n  }\n}\n\n@RestController('/y')\nclass Other {}\n";
        let plain = typed.replace("(): number", "()");
        let untyped_decorators = decorators.replace(": string", "").replace(": unknown", "");
        for extension in ["ts", "tsx", "js", "jsx"] {
            let typescript = extension.starts_with('t');
            let controller = if typescript { typed } else { plain.as_str() };
            let decorators = if typescript {
                decorators
            } else {
                untyped_decorators.as_str()
            };
            let decorators_file = format!("decorators.{extension}");
            let controller_file = format!("controller.{extension}");
            let files = [
                (decorators_file.as_str(), decorators),
                (controller_file.as_str(), controller),
            ];
            let found = rows(&files, &controller_file);
            let rest = format!("[decorators.{extension}#RestController]");
            let get = format!("[decorators.{extension}#Get]");
            assert_eq!(
                found,
                [
                    format!("3 Controller>RestController UniqueCandidate ImportedName {rest}"),
                    format!("5 Controller.list>Get UniqueCandidate ImportedName {get}"),
                    format!("11 Other>RestController UniqueCandidate ImportedName {rest}"),
                ],
                "{extension}"
            );
        }
    }
}

#[cfg(test)]
mod ecma_decorator_owner_tests {
    use super::testing::rows;

    /// A comment between a decorator and its method, and a function that a
    /// decorator argument defines, do not change the caller of a call.
    #[test]
    fn test_decorator_caller_keeps_comments_and_nested_functions_typescript() {
        let source = "function helper(): number {\n  return 1;\n}\n\nfunction Wrap(value: unknown) {\n  return (target: unknown) => target;\n}\n\n@Wrap(() => { function inner() { helper(); } })\nexport class Service {\n  @Wrap(1) /* note */\n  list(): void {}\n\n  @Wrap(() => { function deep() { helper(); } })\n  show(): void {}\n}\n";
        for extension in ["ts", "tsx"] {
            let file = format!("service.{extension}");
            let found = rows(&[(file.as_str(), source)], &file);
            let wrap = format!("[service.{extension}#Wrap]");
            let helper = format!("[service.{extension}#helper]");
            assert_eq!(
                found,
                [
                    format!("9 Service>Wrap UniqueCandidate SameFile {wrap}"),
                    format!("9 inner>helper UniqueCandidate SameFile {helper}"),
                    format!("11 Service.list>Wrap UniqueCandidate SameFile {wrap}"),
                    format!("14 Service.show>Wrap UniqueCandidate SameFile {wrap}"),
                    format!("14 Service.deep>helper UniqueCandidate SameFile {helper}"),
                ],
                "{extension}"
            );
        }
    }
}

#[cfg(test)]
mod ecma_timing_tests {
    use super::testing::rows;
    use crate::index::timing::assert_scales_linearly;

    const DI: &str = "export type Constructable<T = unknown> = new (...args: any[]) => T;\nexport type ServiceIdentifier<T = unknown> = Constructable<T>;\n\nclass ContainerClass {\n  get<T>(type: ServiceIdentifier<T>): T {\n    return undefined as T;\n  }\n}\n\nexport const Container = new ContainerClass();\n";

    /// A file with the class `S{position}`, which has `plain`, and a call of
    /// `plain` on the result of `Container.get(S{position})`.
    fn container_file(position: usize) -> String {
        format!("import {{ Container }} from './di';\n\nexport class S{position} {{\n  plain(): void {{}}\n}}\nexport function run(): void {{\n  Container.get(S{position}).plain();\n}}\n")
    }

    /// One class with `size` overload signatures of `find`, and ten calls of
    /// `find`. Each call has each signature as a candidate.
    fn overloads_at(size: usize) -> std::time::Duration {
        let mut source = String::from("export class Repo {\n");
        for position in 0..size {
            source.push_str(&format!(
                "  find(id: number, n{position}: string): string;\n"
            ));
        }
        source.push_str("  find(id: unknown, ...rest: unknown[]): string {\n    return '';\n  }\n\n  run(): void {\n");
        for _ in 0..10 {
            source.push_str("    this.find(1, 'a');\n");
        }
        source.push_str("  }\n}\n");
        let started = crate::index::timing::Stopwatch::start();
        let found = rows(&[("repo.ts", &source)], "repo.ts");
        let elapsed = started.elapsed();
        assert_eq!(found.len(), 10);
        assert!(
            found[9].ends_with(&format!(
                " UniqueCandidate EnclosingType [repo.ts#Repo.find~{}]",
                size + 1
            )),
            "{}",
            found[9]
        );
        elapsed
    }

    /// `size` methods, each with a decorator, and one method with `size`
    /// decorators.
    fn decorators_at(size: usize) -> std::time::Duration {
        let mut source = String::from("function mark(name: string) {\n  return (target: unknown) => target;\n}\n\nexport class Service {\n");
        for position in 0..size {
            source.push_str(&format!("  @mark('a')\n  method{position}(): void {{}}\n"));
        }
        for _ in 0..size {
            source.push_str("  @mark('b')\n");
        }
        source.push_str("  last(): void {}\n}\n");
        let started = crate::index::timing::Stopwatch::start();
        let found = rows(&[("service.ts", &source)], "service.ts");
        let elapsed = started.elapsed();
        assert_eq!(found.len(), 2 * size);
        assert!(found[0].contains(" Service.method0>mark "), "{}", found[0]);
        assert!(
            found[2 * size - 1].contains(" Service.last>mark "),
            "{}",
            found[2 * size - 1]
        );
        elapsed
    }

    /// `size` classes, and one `Container.get` call of each class.
    fn container_calls_at(size: usize) -> std::time::Duration {
        let mut owned = vec![("di.ts".to_string(), DI.to_string())];
        // Each file has one import, thus the cost of a call does not depend
        // on the number of imports of its file.
        for position in 0..size {
            owned.push((format!("s{position}.ts"), container_file(position)));
        }
        let files: Vec<(&str, &str)> = owned
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let last = format!("s{}.ts", size - 1);
        let started = crate::index::timing::Stopwatch::start();
        let found = rows(&files, &last);
        let elapsed = started.elapsed();
        // Each class has `plain`, thus only the class argument gives the edge.
        let edge = format!(
            "7 run>(..).plain UniqueCandidate ReceiverDeclaredType [{last}#S{}.plain]",
            size - 1
        );
        assert!(found.contains(&edge), "{found:?}");
        elapsed
    }

    /// Three layers of type aliases, each a union of `size` copies of the
    /// alias of the next layer, over a constructor type, and `size` calls of
    /// a generic `get` whose parameter has the first alias.
    fn branching_aliases_at(size: usize) -> std::time::Duration {
        let union = |next: &str| vec![format!("{next}<T>"); size].join(" | ");
        let di = format!(
            "export type E<T> = new () => T;\nexport type C<T> = {};\nexport type B<T> = {};\nexport type A<T> = {};\n\nclass ContainerClass {{\n  get<T>(type: A<T>): T {{\n    return undefined as T;\n  }}\n}}\n\nexport const Container = new ContainerClass();\n",
            union("E"),
            union("C"),
            union("B")
        );
        let mut owned = vec![("di.ts".to_string(), di)];
        for position in 0..size {
            owned.push((format!("s{position}.ts"), container_file(position)));
        }
        let files: Vec<(&str, &str)> = owned
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let last = format!("s{}.ts", size - 1);
        let started = crate::index::timing::Stopwatch::start();
        let found = rows(&files, &last);
        let elapsed = started.elapsed();
        // Each class has `plain`, thus only the class argument gives the edge.
        let edge = format!(
            "7 run>(..).plain UniqueCandidate ReceiverDeclaredType [{last}#S{}.plain]",
            size - 1
        );
        assert!(found.contains(&edge), "{found:?}");
        elapsed
    }

    /// One file with `2 * size` imports, `size` classes and `size`
    /// functions, and a call of each function and of a method of each class.
    fn imports_in_one_file_at(size: usize) -> std::time::Duration {
        let mut owned = vec![("di.ts".to_string(), DI.to_string())];
        let mut main = String::from("import { Container } from './di';\n");
        let mut body = String::from("\nexport function run(): void {\n");
        for position in 0..size {
            owned.push((
                format!("s{position}.ts"),
                format!("export class S{position} {{\n  plain(): void {{}}\n}}\nexport function f{position}(): void {{}}\n"),
            ));
            main.push_str(&format!(
                "import {{ S{position} }} from './s{position}';\nimport {{ f{position} }} from './s{position}';\n"
            ));
            body.push_str(&format!(
                "  Container.get(S{position}).plain();\n  f{position}();\n"
            ));
        }
        main.push_str(&body);
        main.push_str("}\n");
        owned.push(("main.ts".to_string(), main));
        let files: Vec<(&str, &str)> = owned
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let started = crate::index::timing::Stopwatch::start();
        let found = rows(&files, "main.ts");
        let elapsed = started.elapsed();
        let last = size - 1;
        let line = 2 * size + 4 + 2 * last;
        for edge in [
            format!("{line} run>(..).plain UniqueCandidate ReceiverDeclaredType [s{last}.ts#S{last}.plain]"),
            format!("{} run>f{last} UniqueCandidate ImportedName [s{last}.ts#f{last}]", line + 1),
        ] {
            assert!(found.contains(&edge), "{edge} {:?}", &found[found.len() - 3..]);
        }
        elapsed
    }

    #[test]
    fn test_ecma_timing_cases_resolve() {
        overloads_at(50);
        decorators_at(50);
        container_calls_at(50);
        branching_aliases_at(20);
        imports_in_one_file_at(20);
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_typescript_overloads_resolve_in_linear_time() {
        assert_scales_linearly("overloads", 8_000, overloads_at);
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_typescript_decorators_resolve_in_linear_time() {
        assert_scales_linearly("decorators", 10_000, decorators_at);
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_typescript_container_calls_resolve_in_linear_time() {
        assert_scales_linearly("container calls", 5_000, container_calls_at);
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_typescript_imports_in_one_file_resolve_in_linear_time() {
        assert_scales_linearly("imports in one file", 5_000, imports_in_one_file_at);
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_typescript_branching_aliases_resolve_in_linear_time() {
        assert_scales_linearly("branching aliases", 4_000, branching_aliases_at);
    }
}

#[cfg(test)]
mod ecma_interface_tests {
    use super::testing::rows;

    #[test]
    fn test_member_of_a_parent_class_implements_the_member_of_an_interface_typescript() {
        let types = "export interface Hooks {\n  read(name: string): string;\n}\n\nexport abstract class Base {\n  read(name: string): string {\n    return name;\n  }\n}\n\nexport class Hook extends Base implements Hooks {}\n";
        let main = "import { Hook } from './types';\n\nexport function run(hook: Hook): string {\n  return hook.read('a');\n}\n";
        for extension in ["ts", "tsx"] {
            let types_file = format!("types.{extension}");
            let main_file = format!("main.{extension}");
            let files = [(types_file.as_str(), types), (main_file.as_str(), main)];
            let found = rows(&files, &main_file);
            assert_eq!(
                found,
                [
                    format!("4 run>hook.read UniqueCandidate ReceiverDeclaredType [types.{extension}#Base.read]"),
                ],
                "{extension}"
            );
        }
    }
}

/// The type of a field that a class inherits.
#[cfg(test)]
mod inherited_field_tests {
    use super::testing::rows;

    #[test]
    fn a_field_at_the_top_of_a_long_chain_of_classes_has_its_type() {
        let found = crate::parser::deep::on_small_stack(|| {
            let mut source = String::from("class Go { void go() {} }\nclass C0 { Go dep; }\n");
            for number in 1..20_000 {
                source.push_str(&format!("class C{number} extends C{} {{}}\n", number - 1));
            }
            source.push_str("class Last extends C19999 { void run() { this.dep.go(); } }\n");
            rows(&[("A.java", &source)], "A.java")
        });
        assert_eq!(
            found,
            ["20002 Last.run>(..).go UniqueCandidate ReceiverDeclaredType [A.java#Go.go]"]
        );
    }

    /// The candidates of `this->dep.go()` in the last struct of `types`.
    fn target(types: &str) -> String {
        let source = format!(
            "struct X {{ void go() {{}} }};\nstruct Y {{ void go() {{}} }};\n{types}struct Last : Low {{ void run() {{ this->dep.go(); }} }};\n"
        );
        let found = rows(&[("a.cpp", &source)], "a.cpp");
        found[0].split_once(" [").unwrap().1.to_string()
    }

    /// The two paths of a diamond come to one field.
    #[test]
    fn a_field_at_the_top_of_a_diamond_has_its_type() {
        let diamond = "struct Top { X dep; };\nstruct A : Top {};\nstruct B : Top {};\nstruct Low : A, B {};\n";
        assert_eq!(target(diamond), "a.cpp#X.go]");
    }

    /// Two parents that give different types give no type.
    #[test]
    fn a_field_with_two_inherited_types_has_no_type() {
        let two = "struct A { X dep; };\nstruct B { Y dep; };\nstruct Low : A, B {};\n";
        assert_eq!(target(two), "a.cpp#X.go, a.cpp#Y.go]");
    }

    /// The rule of one inherited type applies to each class: `Two` gives no type, and
    /// `Low` still has the type from its other parent.
    #[test]
    fn a_parent_without_one_type_does_not_hide_the_type_of_another_parent() {
        let types = "struct A { X dep; };\nstruct B { X dep; };\nstruct C { Y dep; };\nstruct Two : A, C {};\nstruct Low : Two, B {};\n";
        assert_eq!(target(types), "a.cpp#X.go]");
    }

    /// Two definitions of one name are two parents, also when they have the
    /// same fields. The syntax does not tell which one the program uses.
    #[test]
    fn a_field_of_two_equal_parents_of_one_name_has_no_type() {
        let types = "struct A { X dep; };\nstruct A { X dep; };\nstruct Low : A {};\n";
        assert_eq!(target(types), "a.cpp#X.go, a.cpp#Y.go]");
    }
}
