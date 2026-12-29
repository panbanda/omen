//! The types that the supertypes of a type can refer to.
//!
//! Java, C#, and PHP source gives the namespace of each type, and only some
//! namespaces are visible in a file. A type that is not visible is not the
//! supertype, also when it is the only type of the repository with the name.
//!
//! Many types can name one supertype, and many types can have that name, as
//! the modules of a minified bundle do. Two supertypes with the same answer
//! share one list, so that the size of the answers is linear.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use super::{family, is_container, split_type, Family, Id, Resolver};
use crate::core::Language;
use crate::index::extract::csharp_scope;
use crate::index::model::{ImportKind, SharedStr, SymbolKind};
use crate::index::name_path::NamePath;

/// The language family, the name, the full path without the name, and the
/// number of type parameters of a type. Only C# has more than one type with
/// one path, thus the number is 0 for the other languages.
type Place<'a> = (Family, &'a str, String, usize);

/// The namespace of a file that has more than one namespace without a body,
/// as PHP permits. The facts do not tell which one a definition is in.
const UNKNOWN: &str = "?";

/// The types of the languages with namespaces, by their place.
#[derive(Default)]
pub(super) struct PlacedTypes<'a> {
    types: HashMap<Place<'a>, Arc<Vec<Id>>>,
    /// For each file, the namespaces that it declares.
    modules: Vec<HashSet<&'a str>>,
    /// For each file, the namespace that applies to the whole file. It is
    /// empty for the global namespace.
    file_namespaces: Vec<&'a str>,
    /// The namespaces of the `global using` directives and of the `Using`
    /// items of each C# project.
    global_usings: HashMap<Option<&'a str>, Vec<&'a str>>,
}

/// A lookup of a name through the wildcard imports: the file and the
/// namespace that has the name, the qualifier, the name, and the number of
/// type arguments.
pub(super) type ImportedName = (usize, String, String, String, usize);

/// The lists of keys of `Resolver::supertypes`, by the address of the list of
/// types. The entry holds the list of types, thus no other list gets the address.
pub(super) type KeyLists = HashMap<usize, (Arc<Vec<Id>>, Arc<[SharedStr]>)>;

/// How the source names a supertype.
pub(super) struct Name<'n> {
    /// The qualifier of the name, or an empty text.
    pub path: &'n str,
    pub type_arguments: usize,
    /// The path starts at the global namespace.
    pub absolute: bool,
}

/// For each type, one list for each of its supertypes.
pub(super) type SupertypeLists = HashMap<Id, Arc<Vec<Arc<Vec<Id>>>>>;

/// The types that a name of a file gives outside the file, by the file and the name.
pub(super) type OutsideTypes = HashMap<(usize, String), Option<Arc<Vec<Id>>>>;

/// The types of each name in each scope of each file.
pub(super) type ScopedTypes<'a> = HashMap<(usize, NamePath, &'a str), Arc<Vec<Id>>>;

/// The type that a C++ name gives in a scope of a file. `None` when no type
/// is in scope.
pub(super) type CppTypes<'a> = HashMap<(usize, NamePath, &'a str), Option<Arc<Vec<Id>>>>;

fn has_namespaces(family: Family) -> bool {
    matches!(family, Family::Java | Family::CSharp | Family::Php)
}

/// `outer` and `inner` as one path.
fn joined(outer: &str, separator: &str, inner: &str) -> String {
    [outer, inner]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}

/// The end of the namespace in the path of the containers of a definition,
/// when the path starts with a namespace that has a body.
fn block_namespace(containers: &NamePath, modules: &HashSet<&str>) -> Option<usize> {
    let mut path = String::new();
    let mut found = None;
    for container in containers.names() {
        if !path.is_empty() {
            path.push('.');
        }
        path.push_str(container);
        if modules.contains(path.as_str()) {
            found = Some(path.len());
        }
    }
    found
}

impl<'a> PlacedTypes<'a> {
    /// The namespace and the full path of the containers of a definition.
    fn scope(&self, file: usize, language: Language, containers: &NamePath) -> (String, String) {
        let namespace = self.file_namespaces[file];
        if language == Language::CSharp && !namespace.is_empty() {
            let path = csharp_scope(Some(namespace), containers);
            return (namespace.to_string(), path);
        }
        let path = containers.join(".");
        if language != Language::Java {
            if let Some(end) = block_namespace(containers, &self.modules[file]) {
                return (path[..end].to_string(), path);
            }
        }
        (namespace.to_string(), joined(namespace, ".", &path))
    }
}

impl<'a> Resolver<'a> {
    fn placed_types(&self) -> &PlacedTypes<'a> {
        self.placed_types.get_or_init(|| {
            let mut placed = PlacedTypes::default();
            let mut types: HashMap<Place<'a>, Vec<Id>> = HashMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                let family = family(facts.language);
                placed.modules.push(HashSet::new());
                placed.file_namespaces.push("");
                if !has_namespaces(family) {
                    continue;
                }
                placed.modules[file] = facts.modules.iter().map(String::as_str).collect();
                let modules = &placed.modules[file];
                let mut with_body: HashSet<&str> = HashSet::new();
                if family != Family::Java {
                    for link in &facts.link_facts {
                        let path = link.container_path.join(".");
                        let end = block_namespace(&link.container_path, modules);
                        if let Some(module) = end.and_then(|end| modules.get(&path[..end])) {
                            with_body.insert(module);
                        }
                    }
                }
                let mut of_file = facts
                    .modules
                    .iter()
                    .map(String::as_str)
                    .filter(|module| !with_body.contains(module));
                placed.file_namespaces[file] = match (of_file.next(), of_file.next()) {
                    (None, _) => "",
                    (Some(only), None) => only,
                    (Some(_), Some(_)) => UNKNOWN,
                };
                if family == Family::CSharp {
                    placed.file_namespaces[file] =
                        facts.file_namespace.as_deref().unwrap_or_default();
                }
                if !facts.global_usings.is_empty() {
                    placed
                        .global_usings
                        .entry(facts.csharp_project.as_deref())
                        .or_default()
                        .extend(facts.global_usings.iter().map(String::as_str));
                }
                for (position, symbol) in facts.symbols.iter().enumerate() {
                    if !is_container(symbol) {
                        continue;
                    }
                    let link = &facts.link_facts[position];
                    let (_, path) = placed.scope(file, facts.language, &link.container_path);
                    let parameters = type_parameter_count(facts.language, &link.type_parameters);
                    types
                        .entry((family, symbol.name.as_str(), path, parameters))
                        .or_default()
                        .push((file, position));
                }
            }
            let projects: BTreeSet<&'a str> = self
                .files
                .iter()
                .filter_map(|facts| facts.csharp_project.as_deref())
                .collect();
            for project in projects {
                let usings = self.manifests.csharp_usings.of_project(project);
                if !usings.is_empty() {
                    let all = placed.global_usings.entry(Some(project)).or_default();
                    all.extend(usings);
                }
            }
            placed.types = types
                .into_iter()
                .map(|(place, ids)| (place, Arc::new(ids)))
                .collect();
            placed
        })
    }

    fn placed_at(
        &self,
        owner: Id,
        name: &str,
        place: &Name<'_>,
        scope: &str,
    ) -> Option<Arc<Vec<Id>>> {
        let family = self.family(owner.0);
        let separator = if family == Family::Php { "\\" } else { "." };
        // The map has keys that live as long as the files. The name of a
        // type in it is thus the text of its first symbol.
        let (name, _) = self.by_name.get_key_value(name)?;
        self.placed_types()
            .types
            .get(&(
                family,
                name,
                joined(scope, separator, place.path),
                place.type_arguments,
            ))
            .cloned()
    }

    /// The types that a name gives in a language with namespaces, in the
    /// declaration of the type `owner`.
    pub(super) fn visible_types(&self, owner: Id, name: &str, place: &Name<'_>) -> Arc<Vec<Id>> {
        let family = self.family(owner.0);
        let language = self.files[owner.0].language;
        let placed = self.placed_types();
        if place.absolute {
            return self
                .placed_at(owner, name, place, "")
                .unwrap_or_else(|| self.interned(Vec::new()));
        }
        if placed.file_namespaces[owner.0] == UNKNOWN {
            let qualifier = (!place.path.is_empty()).then_some(place.path);
            return self.types(name, qualifier, owner.0);
        }
        let (namespace, full) = placed.scope(owner.0, language, &self.facts(owner).container_path);
        // The search goes from the innermost container to the namespace.
        // Only C# continues to the namespaces that contain it.
        let mut scope = if family == Family::Php {
            namespace.as_str()
        } else {
            full.as_str()
        };
        loop {
            if let Some(found) = self.placed_at(owner, name, place, scope) {
                return found;
            }
            if scope.is_empty() || (family != Family::CSharp && scope == namespace) {
                break;
            }
            scope = scope.rfind('.').map_or("", |end| &scope[..end]);
        }
        // A Java qualifier can be the full name of a package.
        if !place.path.is_empty() && family == Family::Java {
            if let Some(found) = self.placed_at(owner, name, place, "") {
                return found;
            }
        }
        let query: ImportedName = (
            owner.0,
            namespace,
            place.path.to_string(),
            name.to_string(),
            place.type_arguments,
        );
        if let Some(found) = self.imported_types.read().get(&query) {
            return Arc::clone(found);
        }
        let found = self.types_of_wildcards(owner, name, place, &query.1);
        let mut cache = self.imported_types.write();
        Arc::clone(cache.entry(query).or_insert(found))
    }

    /// The types that a name gives through the wildcard imports of the file
    /// and the global usings of the C# project.
    fn types_of_wildcards(
        &self,
        owner: Id,
        name: &str,
        place: &Name<'_>,
        namespace: &str,
    ) -> Arc<Vec<Id>> {
        let facts = &self.files[owner.0];
        let is_csharp = facts.language == Language::CSharp;
        let mut wildcards: Vec<&str> = facts
            .imports
            .iter()
            .filter(|binding| binding.kind == ImportKind::Wildcard)
            .map(|binding| binding.module_path.trim_end_matches(".*"))
            .collect();
        if is_csharp {
            let globals = &self.placed_types().global_usings;
            let project = facts.csharp_project.as_deref();
            wildcards.extend(globals.get(&project).into_iter().flatten());
        }
        let mut lists: Vec<Arc<Vec<Id>>> = Vec::new();
        for wildcard in wildcards {
            lists.extend(self.placed_at(owner, name, place, wildcard));
            // `using Util;` in the namespace `Shop` can name `Shop.Util`.
            let mut scope = if is_csharp { namespace } else { "" };
            while !scope.is_empty() {
                lists.extend(self.placed_at(owner, name, place, &joined(scope, ".", wildcard)));
                scope = scope.rfind('.').map_or("", |end| &scope[..end]);
            }
        }
        // A file whose namespace the facts do not give can have the type.
        if facts.language == Language::Php {
            lists.extend(self.placed_at(owner, name, place, UNKNOWN));
        }
        if let [only] = lists.as_slice() {
            return Arc::clone(only);
        }
        let mut all: Vec<Id> = lists.iter().flat_map(|list| list.iter().copied()).collect();
        all.sort_unstable();
        all.dedup();
        self.interned(all)
    }

    /// The one shared list with these types.
    pub(super) fn interned(&self, types: Vec<Id>) -> Arc<Vec<Id>> {
        if let Some(found) = self.interned_types.read().get(&types) {
            return Arc::clone(found);
        }
        let shared = Arc::new(types);
        let mut interned = self.interned_types.write();
        if let Some(found) = interned.get(&shared) {
            return Arc::clone(found);
        }
        interned.insert(Arc::clone(&shared));
        shared
    }

    /// For each supertype of a type that is a class or an interface in its
    /// language, the types that the supertype can refer to.
    pub(super) fn supertypes(&self, owner: Id) -> Vec<Arc<Vec<Id>>> {
        let symbol = self.symbol(owner);
        let link = self.facts(owner);
        let family = self.family(owner.0);
        if matches!(family, Family::Go | Family::Rust | Family::Bash) {
            return Vec::new();
        }
        if matches!(family, Family::Java | Family::CSharp) {
            if let Some(found) = self.supertypes_by_nesting().get(&owner) {
                return found.to_vec();
            }
        }
        symbol
            .supertypes
            .iter()
            .enumerate()
            .map(|(position, text)| {
                if family == Family::Ruby {
                    // `bases` has the superclass only when the class has one.
                    let is_superclass = position == 0 && !link.bases.is_empty();
                    return if is_superclass {
                        self.ruby_superclass(owner)
                    } else {
                        self.ruby_constant(owner, text, false)
                    };
                }
                self.supertype_at(owner, position, text)
            })
            .collect()
    }

    /// The types that `text`, the supertype of `owner` at `position`, can
    /// refer to, without the nested types that a Java or a C# type inherits.
    pub(super) fn supertype_at(&self, owner: Id, position: usize, text: &str) -> Arc<Vec<Id>> {
        let family = self.family(owner.0);
        // `\Shop\Base` in PHP and `global::Shop.Base` in C# are full names.
        let (text, absolute) = match family {
            Family::Php => (text, text.starts_with('\\')),
            Family::CSharp => text
                .strip_prefix("global::")
                .map_or((text, false), |rest| (rest, true)),
            _ => (text, false),
        };
        let (qualifier, name) = split_type(text);
        if !has_namespaces(family) {
            let in_scope = match &qualifier {
                None => self.type_in_scope(owner, &name),
                Some(_) => None,
            };
            return in_scope.unwrap_or_else(|| self.types(&name, qualifier.as_deref(), owner.0));
        }
        if !absolute {
            let imported = match &qualifier {
                None => self.types_of_import(&name, owner.0),
                Some(path) => self
                    .is_import_qualifier(path, owner.0)
                    .then(|| self.types(&name, Some(path), owner.0)),
            };
            if let Some(found) = imported {
                // PHP compares the names of types without case.
                return match found.is_empty() && family == Family::Php {
                    true => self.types(&name, qualifier.as_deref(), owner.0),
                    false => found,
                };
            }
        }
        let link = self.facts(owner);
        let type_arguments = link.supertype_arguments.get(position).copied();
        let place = Name {
            path: qualifier.as_deref().unwrap_or_default(),
            type_arguments: type_arguments.unwrap_or_default(),
            absolute,
        };
        self.visible_types(owner, &name, &place)
    }

    /// The types that the imports of `name` in `file` give, or `None` when no
    /// import binds the name.
    pub(super) fn types_of_import(&self, name: &str, file: usize) -> Option<Arc<Vec<Id>>> {
        self.imports_named(file, name).next()?;
        let found = self.types_outside_shared(name, file);
        Some(found.unwrap_or_else(|| self.types(name, None, file)))
    }

    /// The result of `types_outside`, in one shared list for each name of a file.
    fn types_outside_shared(&self, name: &str, file: usize) -> Option<Arc<Vec<Id>>> {
        let query = (file, name.to_string());
        if let Some(found) = self.outside_types.read().get(&query) {
            return found.clone();
        }
        let found = self.types_outside(name, None, file).map(|mut found| {
            found.sort_unstable();
            found.dedup();
            self.interned(found)
        });
        let mut cache = self.outside_types.write();
        cache.insert(query, found.clone());
        found
    }

    /// The types of the languages without namespaces, by their file, the
    /// path of their containers, and their name.
    fn scoped_types(&self) -> &ScopedTypes<'a> {
        self.scoped_types.get_or_init(|| {
            let mut types: HashMap<(usize, NamePath, &'a str), Vec<Id>> = HashMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                if !matches!(self.family(file), Family::Python | Family::Ecma | Family::C) {
                    continue;
                }
                for (position, symbol) in facts.symbols.iter().enumerate() {
                    if self.can_be_supertype((file, position)) {
                        let path = facts.link_facts[position].container_path.clone();
                        let key = (file, path, symbol.name.as_str());
                        types.entry(key).or_default().push((file, position));
                    }
                }
            }
            types
                .into_iter()
                .map(|(key, ids)| (key, Arc::new(ids)))
                .collect()
        })
    }

    /// The types that the name of a supertype gives in the scopes around the
    /// type `owner`, the innermost scope first, and then through the imports.
    /// `None` when no rule applies. A nested type of a different scope of the
    /// file is not in scope.
    fn type_in_scope(&self, owner: Id, name: &str) -> Option<Arc<Vec<Id>>> {
        let (name, _) = self.by_name.get_key_value(name)?;
        let name: &'a str = name;
        let file = owner.0;
        let family = self.family(file);
        let around = &self.facts(owner).container_path;
        // A type does not extend itself. `class Config(Config)` extends the
        // `Config` before it, or the class that the import binds.
        let others = |found: &Arc<Vec<Id>>| -> Option<Arc<Vec<Id>>> {
            if !found.contains(&owner) {
                return Some(Arc::clone(found));
            }
            let mut others = found.to_vec();
            if family == Family::C {
                others.retain(|id| *id != owner);
            } else {
                let before = others.iter().copied().filter(|id| *id < owner).max();
                others = before.into_iter().collect();
            }
            (!others.is_empty()).then(|| self.interned(others))
        };
        if family == Family::C {
            return self
                .cpp_type_in_scope(file, around, name)
                .and_then(|found| others(&found));
        }
        let in_file = self.named_in(name, file).next().is_some();
        let mut scope = Some(around).filter(|_| in_file);
        while let Some(path) = scope {
            // Python code in a class does not see the names of the classes
            // around that class.
            let hidden = family == Family::Python
                && path != around
                && path.last().is_some_and(|last| {
                    path.parent().is_some_and(|outer| {
                        let key = (file, outer.clone(), last);
                        self.scoped_types().contains_key(&key)
                    })
                });
            if !hidden {
                let key = (file, path.clone(), name);
                let found = self.scoped_types().get(&key).and_then(others);
                if found.is_some() {
                    return found;
                }
            }
            scope = path.parent();
        }
        self.types_outside_shared(name, file)
    }

    /// A namespace can have the name of a type. It is not a supertype.
    fn can_be_supertype(&self, id: Id) -> bool {
        self.is_type(id) && self.symbol(id).kind != SymbolKind::Module
    }

    /// The types of the file and of the files that it includes that the name
    /// gives in the C++ scope `around`, the innermost scope first.
    fn cpp_type_in_scope(
        &self,
        file: usize,
        around: &NamePath,
        name: &'a str,
    ) -> Option<Arc<Vec<Id>>> {
        let key = (file, around.clone(), name);
        if let Some(found) = self.cpp_types.read().get(&key) {
            return found.clone();
        }
        let mut files = self.visible_files(file).to_vec();
        files.push(file);
        files.retain(|other| self.named_in(name, *other).next().is_some());
        files.sort_unstable();
        files.dedup();
        let mut found = None;
        let mut scope = Some(around).filter(|_| !files.is_empty());
        while let Some(path) = scope {
            let nearest: Vec<Id> = files
                .iter()
                .filter_map(|other| self.scoped_types().get(&(*other, path.clone(), name)))
                .flat_map(|types| types.iter().copied())
                .collect();
            if !nearest.is_empty() {
                found = Some(self.interned(nearest));
                break;
            }
            scope = path.parent();
        }
        self.cpp_types.write().insert(key, found.clone());
        found
    }

    /// The keys of `types` in key order, in one shared list for each list of types.
    pub(super) fn shared_keys(&self, types: &Arc<Vec<Id>>) -> Arc<[SharedStr]> {
        let address = Arc::as_ptr(types) as usize;
        if let Some((_, keys)) = self.key_lists.read().get(&address) {
            return Arc::clone(keys);
        }
        let mut keys: Vec<SharedStr> = types
            .iter()
            .map(|id| self.symbol(*id).key.clone())
            .collect();
        keys.sort();
        let mut lists = self.key_lists.write();
        let (_, keys) = lists
            .entry(address)
            .or_insert_with(|| (Arc::clone(types), keys.into()));
        Arc::clone(keys)
    }
}

/// The number of type parameters that selects a type. A C# name gives a
/// different type for each number.
fn type_parameter_count(language: Language, parameters: &[String]) -> usize {
    if language == Language::CSharp {
        parameters.len()
    } else {
        0
    }
}
