//! The names that the scopes of C++ give.
//!
//! C++ looks for a name without a qualifier in the innermost scope first, and
//! the first scope that has the name ends the search. Two scopes with the same
//! last name, as `x::detail` and `y::detail`, are different scopes. Thus each
//! lookup compares the full path of a scope.
//!
//! A type alias, `using scope::name;`, and `using namespace name;` give a
//! scope more names. When the repository does not show what such a name is, the
//! search does not continue to an outer scope with the same name.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use super::{
    is_callable, is_container, Basis, Family, Id, ImportTarget, Outcome, Reference, ReferenceFacts,
    Resolver, SymbolKind,
};
use crate::index::extract::ScopedName;
use crate::index::model::Exported;
use crate::index::name_path::NamePath;

/// The most aliases that one lookup follows. A longer chain, or a cycle, gives
/// no type.
const MAXIMUM_ALIASES: usize = 32;

/// The most classes in which one lookup searches an inherited nested type. In
/// a larger hierarchy the lookup gives no answer.
const MAXIMUM_BASES: usize = 1000;

/// The scopes of all the C++ files, by their full path.
pub(super) struct CppScopes<'a> {
    namespaces: HashSet<NamePath>,
    /// The types by the path of their scope and their name.
    types: HashMap<(NamePath, &'a str), Vec<Id>>,
    /// The entries of `FileSymbols::scoped_names` that are not a namespace, by
    /// their scope and their name: the file and the position in the file.
    names: HashMap<(NamePath, &'a str), Vec<(usize, usize)>>,
}

/// A namespace whose names a different scope has too.
#[derive(Clone)]
struct Directive {
    target: NamePath,
    /// The nearest scope that contains the directive and the namespace. The
    /// names of the namespace are visible as if this scope had them.
    level: NamePath,
    /// The bytes of the calls that see the names.
    start: usize,
    end: usize,
}

/// The namespaces that the directives of a file and of its headers name.
#[derive(Default)]
pub(super) struct Directives {
    /// The directives in namespaces and at the top of a file.
    by_scope: HashMap<NamePath, Vec<Directive>>,
    /// The directives in the blocks of functions, in source order, with the
    /// largest end of a block up to each of them.
    in_blocks: Vec<(Directive, usize)>,
}

/// The types that a lookup gives, by the file, the scope, and the name.
pub(super) type TypesInSight<'a> = HashMap<(usize, NamePath, &'a str), Arc<Vec<Id>>>;

/// The nested types that a class inherits, by the file of the lookup, the path
/// of the class, and the name.
pub(super) type InheritedTypes<'a> = HashMap<(usize, NamePath, &'a str), Found>;

/// The result of the lookup of a type.
#[derive(Clone)]
pub(super) enum Found {
    Types(Arc<Vec<Id>>),
    /// No scope has the name.
    Missing,
    /// A class around the name has a base class that is not known. That base
    /// class can have the name.
    Uncertain,
    /// The nearest scope has the name, and the repository does not show the
    /// type. The text is the path of the type in the declaration.
    Hidden(Option<String>),
}

/// What one scope gives for the name of a type.
enum Here {
    Types(Arc<Vec<Id>>),
    /// The name is a different name for the type with this path.
    Alias(String),
    Hidden,
    Nothing,
}

/// A place in a file from which a name is looked up.
#[derive(Clone, Copy)]
struct Place {
    file: usize,
    /// A declaration in the same file must come before this byte.
    start: usize,
    /// The type whose base class the name is. A type is not its own base, and
    /// a type that the file defines later is not in scope.
    owner: Option<Id>,
}

/// The functions that one scope gives for the name of a call.
#[derive(Default)]
struct Level {
    /// The functions that a declaration before the call gives.
    near: Vec<Id>,
    /// The functions that the file declares only after the call.
    later: Vec<Id>,
    /// The functions of files that the file of the call does not include.
    far: Vec<Id>,
    /// `using scope::name;` names a function that is not in the repository.
    unknown: bool,
}

/// The names of a C++ path, and a flag that tells if it starts with `::`.
fn path_names(path: &str) -> (bool, Vec<&str>) {
    let names = path.split("::").map(str::trim);
    (
        path.starts_with("::"),
        names.filter(|name| !name.is_empty()).collect(),
    )
}

fn extended(path: &NamePath, names: &[&str]) -> NamePath {
    names
        .iter()
        .fold(path.clone(), |path, name| path.child(name))
}

/// The scope and each scope around it, the innermost one first. The last one
/// is the global scope.
fn outward(scope: &NamePath) -> impl Iterator<Item = &NamePath> {
    std::iter::successors(Some(scope), |path| path.parent())
}

fn common_scope(left: &NamePath, right: &NamePath) -> NamePath {
    let (left, right) = (left.names(), right.names());
    let shared = left
        .iter()
        .zip(&right)
        .take_while(|(left, right)| left == right);
    shared.fold(NamePath::default(), |path, (name, _)| path.child(name))
}

impl<'a> Resolver<'a> {
    fn cpp_scopes(&self) -> &CppScopes<'a> {
        self.cpp_scopes.get_or_init(|| {
            let mut scopes = CppScopes {
                namespaces: HashSet::new(),
                types: HashMap::new(),
                names: HashMap::new(),
            };
            for (file, facts) in self.files.iter().enumerate() {
                if self.family(file) != Family::C {
                    continue;
                }
                for (position, symbol) in facts.symbols.iter().enumerate() {
                    let id = (file, position);
                    let around = &facts.link_facts[position].container_path;
                    if symbol.kind == SymbolKind::Module {
                        // `namespace a::b` opens two namespaces.
                        let path = around.child(&symbol.name);
                        for path in outward(&path) {
                            if path.is_empty() || !scopes.namespaces.insert(path.clone()) {
                                break;
                            }
                        }
                    } else if self.is_type(id) {
                        let key = (around.clone(), symbol.name.as_str());
                        scopes.types.entry(key).or_default().push(id);
                    }
                }
                for (position, entry) in facts.scoped_names.iter().enumerate() {
                    if entry.name != "*" {
                        let key = (entry.container_path.clone(), entry.name.as_str());
                        let entries = scopes.names.entry(key).or_default();
                        entries.push((file, position));
                    }
                }
            }
            scopes
        })
    }

    /// Tells if a C++ type of the repository has the full path.
    pub(super) fn is_cpp_type(&self, path: &NamePath) -> bool {
        let scopes = self.cpp_scopes();
        path.parent()
            .zip(path.last())
            .is_some_and(|(scope, name)| scopes.types.contains_key(&(scope.clone(), name)))
    }

    /// The items of the file and of the files that it includes. `all` is in
    /// the order of the files, which are the first part of each item. The
    /// search reads the shorter list, the files or the items.
    fn in_sight(&self, file: usize, all: &[(usize, usize)]) -> Vec<(usize, usize)> {
        let visible = self.visible_files(file);
        if all.len() <= visible.len() {
            let sees = |other: usize| other == file || visible.binary_search(&other).is_ok();
            return all.iter().copied().filter(|item| sees(item.0)).collect();
        }
        let mut files = visible.to_vec();
        files.push(file);
        files.sort_unstable();
        let of_file = |file: usize| {
            let start = all.partition_point(|item| item.0 < file);
            let end = all.partition_point(|item| item.0 <= file);
            all[start..end].iter().copied()
        };
        files.into_iter().flat_map(of_file).collect()
    }

    /// The types with this path that the file and its headers define.
    fn cpp_types_at(&self, file: usize, scope: &NamePath, name: &str) -> Arc<Vec<Id>> {
        let Some((name, _)) = self.by_name.get_key_value(name) else {
            return Arc::default();
        };
        let Some(all) = self.cpp_scopes().types.get(&(scope.clone(), *name)) else {
            return Arc::default();
        };
        let key = (file, scope.clone(), *name);
        if let Some(found) = self.cpp_types.read().get(&key) {
            return Arc::clone(found);
        }
        let found = self.interned(self.in_sight(file, all));
        super::kept(&self.cpp_types, key, found)
    }

    /// The scope in which the first name of a path is a namespace or a type,
    /// with all the names of the path.
    fn cpp_scope(&self, around: &NamePath, names: &[&str]) -> Option<NamePath> {
        let first = names.first()?;
        let scopes = self.cpp_scopes();
        outward(around)
            .find(|scope| {
                scopes.namespaces.contains(&scope.child(first))
                    || scopes.types.contains_key(&((*scope).clone(), *first))
            })
            .map(|scope| extended(scope, names))
    }

    /// The declarations that give the name `name` to a different definition in
    /// `scope`, for a lookup at `place`.
    fn cpp_entries(&self, place: Place, scope: &NamePath, name: &str) -> Vec<&'a ScopedName> {
        let Some(all) = self.cpp_scopes().names.get(&(scope.clone(), name)) else {
            return Vec::new();
        };
        self.in_sight(place.file, all)
            .into_iter()
            .map(|(file, position)| (file, &self.files[file].scoped_names[position]))
            .filter(|(file, entry)| match *file == place.file {
                true => {
                    entry.start < place.start && entry.block_end.is_none_or(|end| place.start < end)
                }
                false => entry.block_end.is_none(),
            })
            .map(|(_, entry)| entry)
            .collect()
    }

    /// What `scope` itself gives for the name of a type.
    fn cpp_type_here(&self, place: Place, scope: &NamePath, name: &str) -> Here {
        let mut types = self.cpp_types_at(place.file, scope, name);
        if let Some(owner) = place.owner {
            let is_before = |id: &Id| id.0 != owner.0 || id.1 < owner.1;
            if !types.iter().all(is_before) {
                types = self.interned(types.iter().copied().filter(is_before).collect());
            }
        }
        if !types.is_empty() {
            return Here::Types(types);
        }
        let entries = self.cpp_entries(place, scope, name);
        let targets: BTreeSet<Option<&str>> = entries
            .iter()
            .map(|entry| entry.target.as_deref())
            .collect();
        match targets.into_iter().collect::<Vec<_>>().as_slice() {
            [] => Here::Nothing,
            [Some(target)] => Here::Alias(target.to_string()),
            _ => Here::Hidden,
        }
    }

    /// The type that the path `text` names in the scope `around`. With
    /// `inherited`, the search reads the nested types that the classes around
    /// the name inherit. Without it, such a class gives no answer.
    fn cpp_type(&self, place: Place, around: &NamePath, text: &str, inherited: bool) -> Found {
        let mut place = place;
        let mut around = Cow::Borrowed(around);
        let mut text = Cow::Borrowed(text);
        for hop in 0..MAXIMUM_ALIASES {
            let nothing = |text: &str| match hop {
                0 => Found::Missing,
                _ => Found::Hidden(Some(text.to_string())),
            };
            let (global, mut names) = path_names(&text);
            let Some(name) = names.pop() else {
                return nothing(&text);
            };
            let exact = match (global, names.is_empty()) {
                (true, _) => Some(extended(&NamePath::default(), &names)),
                (false, true) => None,
                (false, false) => match self.cpp_scope(&around, &names) {
                    Some(scope) => Some(scope),
                    None => return nothing(&text),
                },
            };
            let start = exact.as_ref().unwrap_or(&around);
            let count = exact.as_ref().map_or(usize::MAX, |_| 1);
            let mut alias = None;
            for scope in outward(start).take(count) {
                match self.cpp_type_here(place, scope, name) {
                    Here::Types(types) => return Found::Types(types),
                    Here::Alias(target) => {
                        alias = Some((target, scope.clone()));
                        break;
                    }
                    Here::Hidden => return Found::Hidden(None),
                    Here::Nothing => {}
                }
                match self.cpp_inherited_type(place.file, scope, name, inherited) {
                    Found::Missing => {}
                    found => return found,
                }
            }
            let Some((target, scope)) = alias else {
                return nothing(&text);
            };
            (text, around) = (Cow::Owned(target), Cow::Owned(scope));
            place.owner = None;
        }
        Found::Hidden(None)
    }

    /// The nested types `name` that the class with the path `class` inherits.
    /// The result is `Missing` also when the path is not the path of a class.
    fn cpp_inherited_type(
        &self,
        file: usize,
        class: &NamePath,
        name: &str,
        inherited: bool,
    ) -> Found {
        let Some((scope, last)) = class.parent().zip(class.last()) else {
            return Found::Missing;
        };
        let classes = self.cpp_types_at(file, scope, last);
        let has_base = |id: &Id| !self.symbol(*id).supertypes.is_empty();
        if !classes.iter().any(has_base) {
            return Found::Missing;
        }
        if !inherited {
            return Found::Uncertain;
        }
        let Some((name, _)) = self.by_name.get_key_value(name) else {
            return self.cpp_type_of_bases(&classes, name);
        };
        let key = (file, class.clone(), *name);
        if let Some(found) = self.cpp_inherited_types.read().get(&key) {
            return found.clone();
        }
        let found = self.cpp_type_of_bases(&classes, name);
        super::kept(&self.cpp_inherited_types, key, found)
    }

    /// The nearest nested types `name` in the base classes of `classes`.
    fn cpp_type_of_bases(&self, classes: &[Id], name: &str) -> Found {
        let mut pending = classes.to_vec();
        let mut seen: HashSet<Id> = pending.iter().copied().collect();
        let mut found: BTreeSet<Id> = BTreeSet::new();
        while let Some(class) = pending.pop() {
            for text in &self.symbol(class).supertypes {
                // C++ does not look for a name in a base class that a
                // template parameter gives.
                if self.is_dependent(class, text) {
                    continue;
                }
                let bases = self.cpp_supertype(class, text, false);
                let [base] = bases.as_slice() else {
                    return Found::Uncertain;
                };
                if !seen.insert(*base) {
                    continue;
                }
                if seen.len() > MAXIMUM_BASES {
                    return Found::Uncertain;
                }
                let place = Place {
                    file: base.0,
                    start: usize::MAX,
                    owner: None,
                };
                let path = self.member_path(*base);
                match self.cpp_type_here(place, &path, name) {
                    Here::Types(types) => found.extend(types.iter().copied()),
                    Here::Alias(target) => match self.cpp_type(place, &path, &target, false) {
                        Found::Types(types) => found.extend(types.iter().copied()),
                        _ => return Found::Uncertain,
                    },
                    Here::Hidden => return Found::Uncertain,
                    Here::Nothing => pending.push(*base),
                }
            }
        }
        if found.is_empty() {
            return Found::Missing;
        }
        Found::Types(self.interned(found.into_iter().collect()))
    }

    /// Tells if the first name of the path is a type parameter of the type, as
    /// `Base` in `template<class Base> struct Mix : Base` is.
    fn is_dependent(&self, owner: Id, text: &str) -> bool {
        let (global, names) = path_names(text);
        let at = self.symbol(owner).name_range.start_byte;
        !global
            && names
                .first()
                .is_some_and(|first| self.is_type_parameter(owner.0, first, at))
    }

    /// The types that the C++ supertype `text` of `owner` can refer to. The
    /// list is empty when the base class is not a type of the repository, or
    /// when the instance of a template selects it.
    pub(super) fn cpp_supertype(&self, owner: Id, text: &str, inherited: bool) -> Arc<Vec<Id>> {
        if self.is_dependent(owner, text) {
            return self.interned(Vec::new());
        }
        let file = owner.0;
        let place = Place {
            file,
            start: self.symbol(owner).range.start_byte,
            owner: Some(owner),
        };
        let around = &self.facts(owner).container_path;
        let by_name = |path: &str| {
            let (_, mut names) = path_names(path);
            let name = names.pop().unwrap_or_default();
            let qualifier = (!names.is_empty()).then(|| names.join("::"));
            self.types(name, qualifier.as_deref(), file)
        };
        let (global, names) = path_names(text);
        match self.cpp_type(place, around, text, inherited) {
            Found::Types(types) => types,
            Found::Missing if global => {
                let named = self.types_named(names.last().copied().unwrap_or_default(), file);
                let complete = |id: &Id| *id != owner && self.member_path(*id).is(&names);
                self.interned(named.iter().copied().filter(complete).collect())
            }
            Found::Missing | Found::Uncertain => by_name(text),
            Found::Hidden(target) => {
                // The path can name a type of a header that the include
                // directives do not show.
                let target = target.filter(|target| path_names(target).1.len() > 1);
                let found = target.map(|target| by_name(&target)).unwrap_or_default();
                if !found.is_empty() {
                    return found;
                }
                // One type with the name is no evidence: the declaration
                // gives the name to a different type.
                let named = by_name(text);
                match named.len() {
                    0 | 1 => self.interned(Vec::new()),
                    _ => named,
                }
            }
        }
    }

    /// Tells if an include directive of the file, or of a file that it
    /// includes, names a file that the index did not find. The declarations
    /// that the file sees are then not all known.
    fn has_unknown_include(&self, file: usize) -> bool {
        if let Some(found) = self.cpp_unknown_includes.read().get(&file) {
            return *found;
        }
        let visible = self.visible_files(file);
        let found = visible.iter().chain([&file]).any(|other| {
            let mut imports = self.files[*other].imports.iter();
            imports.any(|binding| {
                let target = &binding.target_file;
                matches!(
                    target,
                    ImportTarget::Unresolved | ImportTarget::Ambiguous(_)
                )
            })
        });
        super::kept(&self.cpp_unknown_includes, file, found)
    }

    fn cpp_directives(&self, file: usize) -> Arc<Directives> {
        if let Some(found) = self.cpp_directives.read().get(&file) {
            return Arc::clone(found);
        }
        let namespaces = &self.cpp_scopes().namespaces;
        let mut found = Directives::default();
        let mut seen: HashSet<(NamePath, NamePath)> = HashSet::new();
        let visible = self.visible_files(file);
        // The headers come first, thus their directives apply to the full file.
        for other in visible.iter().copied().chain([file]) {
            for entry in &self.files[other].scoped_names {
                if entry.name != "*" || (other != file && entry.block_end.is_some()) {
                    continue;
                }
                let around = &entry.container_path;
                let (global, names) = path_names(entry.target.as_deref().unwrap_or_default());
                let target = outward(around)
                    .filter(|scope| !global || scope.is_empty())
                    .map(|scope| extended(scope, &names))
                    .find(|path| !names.is_empty() && namespaces.contains(path));
                let Some(target) = target else {
                    continue;
                };
                let directive = Directive {
                    level: common_scope(around, &target),
                    target,
                    start: if other == file { entry.start } else { 0 },
                    end: entry.block_end.unwrap_or(usize::MAX),
                };
                if entry.block_end.is_some() {
                    let before = found.in_blocks.last().map_or(0, |(_, end)| *end);
                    let largest = before.max(directive.end);
                    found.in_blocks.push((directive, largest));
                } else if seen.insert((around.clone(), directive.target.clone())) {
                    let in_scope = found.by_scope.entry(around.clone()).or_default();
                    in_scope.push(directive);
                }
            }
        }
        super::kept(&self.cpp_directives, file, Arc::new(found))
    }

    /// The scope in which the definition that contains a call looks for a
    /// name: the class of a member function, or the scope of the definition.
    fn cpp_scope_of(&self, chain: &[Id]) -> NamePath {
        let is_type = |owner: &Id| self.symbol(*owner).kind != SymbolKind::Module;
        if let Some(owner) = self.enclosing_type(chain).filter(is_type) {
            return self.member_path(owner);
        }
        match chain.first() {
            Some(first) if is_container(self.symbol(*first)) => self.member_path(*first),
            Some(first) => self.facts(*first).container_path.clone(),
            None => NamePath::default(),
        }
    }

    /// Divides functions by the declarations that the place shows.
    fn cpp_level(&self, place: Place, found: impl IntoIterator<Item = Id>) -> Level {
        let visible = self.visible_files(place.file);
        let mut level = Level::default();
        for id in found {
            let symbol = self.symbol(id);
            if id.0 == place.file {
                match symbol.range.start_byte <= place.start {
                    true => level.near.push(id),
                    false => level.later.push(id),
                }
            } else if visible.binary_search(&id.0).is_ok() {
                level.near.push(id);
            } else if symbol.exported != Exported::NotExported {
                level.far.push(id);
            }
        }
        level
    }

    /// The functions, or else the types, that `scope` gives for the name of a
    /// call. `used` has the namespaces whose names the scope has too.
    fn cpp_callees<'n>(
        &self,
        place: Place,
        scope: &NamePath,
        name: &str,
        used: impl Iterator<Item = &'n NamePath>,
    ) -> Level {
        let mut found = self.functions_of_namespace(scope, name).to_vec();
        for namespace in used {
            found.extend(self.functions_of_namespace(namespace, name));
        }
        let mut level = self.cpp_level(place, found);
        for entry in self.cpp_entries(place, scope, name) {
            // `block_using` reads the declarations in blocks.
            if entry.block_end.is_some() {
                continue;
            }
            let declared = entry.target.as_deref();
            let declared = declared.map(|target| self.cpp_declared(place, scope, target));
            match declared.filter(|declared| !declared.is_empty()) {
                Some(declared) => level.near.extend(declared),
                None => level.unknown = true,
            }
        }
        if level.near.is_empty() && level.later.is_empty() && level.far.is_empty() {
            let types = self.cpp_types_at(place.file, scope, name);
            let types = types.iter().copied();
            level
                .near
                .extend(types.filter(|id| is_container(self.symbol(*id))));
        }
        level
    }

    /// The functions, or else the types, that the path of a `using`
    /// declaration or of a type alias in `scope` names.
    fn cpp_declared(&self, place: Place, scope: &NamePath, target: &str) -> Vec<Id> {
        let mut around = scope.clone();
        let mut target = target.to_string();
        for _ in 0..MAXIMUM_ALIASES {
            let (global, mut names) = path_names(&target);
            let Some(name) = names.pop() else {
                break;
            };
            let exact = match (global, names.is_empty()) {
                (true, _) => Some(extended(&NamePath::default(), &names)),
                (false, true) => None,
                (false, false) => self.cpp_scope(&around, &names),
            };
            let Some(exact) = exact else {
                break;
            };
            let functions = match exact.is_empty() {
                true => {
                    let all = self.top_level_by_name.get(name).into_iter().flatten();
                    let of_family = |id: &Id| self.family(id.0) == Family::C;
                    let callable = |id: &Id| is_callable(self.symbol(*id));
                    all.copied().filter(of_family).filter(callable).collect()
                }
                false => self.functions_of_namespace(&exact, name).to_vec(),
            };
            let level = self.cpp_level(place, functions);
            for functions in [level.near, level.far, level.later] {
                if !functions.is_empty() {
                    return functions;
                }
            }
            // The declaration can name a declaration of a different scope.
            let entries = self.cpp_entries(place, &exact, name);
            let targets: BTreeSet<Option<&str>> = entries
                .iter()
                .map(|entry| entry.target.as_deref())
                .collect();
            let [Some(next)] = targets.into_iter().collect::<Vec<_>>()[..] else {
                break;
            };
            (around, target) = (exact, next.to_string());
        }
        match self.cpp_type(place, &around, &target, false) {
            Found::Types(types) => {
                let types = types.iter().copied();
                types.filter(|id| is_container(self.symbol(*id))).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The callee of a call of a bare name in the scopes around the call. The
    /// result is `None` when no scope but the global one has the name.
    pub(super) fn cpp_scope_call(
        &self,
        file: usize,
        reference: &Reference,
        chain: &[Id],
        site: &ReferenceFacts,
    ) -> Option<Outcome> {
        let name = reference.name.as_str();
        let arity = reference.arity;
        let place = Place {
            file,
            start: site.start_byte,
            owner: None,
        };
        let around = match site.global {
            true => NamePath::default(),
            false => self.cpp_scope_of(chain),
        };
        let directives = self.cpp_directives(file);
        let mut used: Vec<&Directive> = outward(&around)
            .filter_map(|scope| directives.by_scope.get(scope))
            .flatten()
            .filter(|directive| directive.start < place.start)
            .collect();
        let before = directives
            .in_blocks
            .partition_point(|(directive, _)| directive.start < place.start);
        let in_blocks = directives.in_blocks[..before].iter().rev();
        used.extend(
            in_blocks
                .take_while(|(_, largest)| place.start < *largest)
                .map(|(directive, _)| directive)
                .filter(|directive| place.start < directive.end),
        );
        let used_at = |scope: &NamePath| {
            let of_scope = |directive: &&&Directive| directive.level == *scope;
            let targets = used.iter().filter(of_scope).map(|used| &used.target);
            targets.collect::<HashSet<_>>().into_iter()
        };
        let mut far: Vec<Id> = Vec::new();
        let mut later: Vec<Id> = Vec::new();
        for scope in outward(&around).filter(|scope| !scope.is_empty()) {
            let level = self.cpp_callees(place, scope, name, used_at(scope));
            if level.unknown {
                let mut found = level.near;
                found.extend(self.free_functions(name, file));
                return Some(Outcome::offered(Basis::NameOnly, found));
            }
            if !level.near.is_empty() {
                let found = self.definitions(level.near, file, arity);
                return self.cpp_outcome(file, Basis::LexicalScope, found, far);
            }
            for (kept, found) in [(&mut far, level.far), (&mut later, level.later)] {
                if kept.is_empty() {
                    *kept = found;
                }
            }
        }
        let root = NamePath::default();
        let global = self.cpp_callees(place, &root, name, used_at(&root));
        if later.is_empty() {
            later = global.later;
        }
        let mut found = match global.near.is_empty() {
            true => global.far,
            false => global.near,
        };
        found.retain(|id| !self.is_top_level(*id));
        if found.is_empty() && far.is_empty() && later.is_empty() && !global.unknown {
            return None;
        }
        let callable = |id: &Id| is_callable(self.symbol(*id)) || is_container(self.symbol(*id));
        let mut in_global = self.top_level(name, &[file]);
        in_global.extend(self.top_level(name, &self.visible_files(file)));
        in_global.retain(callable);
        if global.unknown {
            let found = self.definitions(in_global, file, arity);
            return (!found.is_empty()).then(|| Outcome::offered(Basis::SameFile, found));
        }
        if !found.is_empty() {
            found.extend(in_global);
            let found = self.definitions(found, file, arity);
            return self.cpp_outcome(file, Basis::ImportedModule, found, far);
        }
        if !in_global.is_empty() {
            let certain = far.is_empty() || !self.has_unknown_include(file);
            let found = self.definitions(in_global, file, arity);
            return (!certain)
                .then(|| Outcome::offered(Basis::LexicalScope, [found, far].concat()));
        }
        let found = if far.is_empty() { later } else { far };
        Outcome::of(Basis::LexicalScope, self.definitions(found, file, arity))
    }

    /// The outcome of a scope that gives `found`, when a nearer scope has the
    /// functions `far` in files that the file of the call does not include.
    fn cpp_outcome(
        &self,
        file: usize,
        basis: Basis,
        found: Vec<Id>,
        far: Vec<Id>,
    ) -> Option<Outcome> {
        if far.is_empty() || !self.has_unknown_include(file) {
            return Outcome::of(basis, found);
        }
        Some(Outcome::offered(basis, [found, far].concat()))
    }

    /// The callee of `scope::name()`, when `path` names a namespace.
    pub(super) fn cpp_namespace_call(
        &self,
        file: usize,
        reference: &Reference,
        chain: &[Id],
        path: &[&str],
        start: usize,
    ) -> Option<Outcome> {
        let first = path.first()?;
        let name = reference.name.as_str();
        let arity = reference.arity;
        let place = Place {
            file,
            start,
            owner: None,
        };
        let scopes = self.cpp_scopes();
        let directives = self.cpp_directives(file);
        let mut far: Vec<Id> = Vec::new();
        let mut later: Vec<Id> = Vec::new();
        for scope in outward(&self.cpp_scope_of(chain)) {
            if scopes.types.contains_key(&(scope.clone(), *first)) {
                break;
            }
            let namespace = extended(scope, path);
            if !scopes.namespaces.contains(&namespace) {
                continue;
            }
            let used = directives.by_scope.get(&namespace).into_iter().flatten();
            let level = self.cpp_callees(place, &namespace, name, used.map(|used| &used.target));
            if level.unknown {
                return None;
            }
            if !level.near.is_empty() {
                let found = self.definitions(level.near, file, arity);
                return self.cpp_outcome(file, Basis::QualifiedPath, found, far);
            }
            for (kept, found) in [(&mut far, level.far), (&mut later, level.later)] {
                if kept.is_empty() {
                    *kept = found;
                }
            }
        }
        let found = if far.is_empty() { later } else { far };
        Outcome::of(Basis::QualifiedPath, self.definitions(found, file, arity))
    }

    /// The functions `name` of C++ namespaces and of the global scope.
    pub(super) fn free_functions(&self, name: &str, file: usize) -> Vec<Id> {
        // A function of a namespace has the namespace as its parent.
        let is_free = |id: &Id| {
            let symbol = self.symbol(*id);
            let in_namespace = |container: &str| {
                let parent = self.facts(*id).parent;
                let parent = parent.map(|parent| self.symbol((id.0, parent)));
                parent.is_some_and(|parent| {
                    parent.kind == SymbolKind::Module && parent.name == container
                })
            };
            is_callable(symbol) && symbol.container.as_deref().is_none_or(in_namespace)
        };
        self.named(name, file).filter(is_free).collect()
    }
}
