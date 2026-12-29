//! The types that the supertypes of a type can refer to.
//!
//! Java, C#, and PHP source gives the namespace of each type, and only some
//! namespaces are visible in a file. A type that is not visible is not the
//! supertype, also when it is the only type of the repository with the name.
//!
//! Many types can name one supertype, and many types can have that name, as
//! the modules of a minified bundle do. Two supertypes with the same answer
//! share one list, so that the size of the answers is linear.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{family, is_container, split_type, Family, Id, Resolver};
use crate::core::Language;
use crate::index::extract::csharp_scope;
use crate::index::model::{ImportKind, SharedStr};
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
    /// The namespaces of the `global using` directives of each C# project.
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
struct Name<'n> {
    /// The qualifier of the name, or an empty text.
    path: &'n str,
    type_arguments: usize,
    /// The path starts at the global namespace.
    absolute: bool,
}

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
    fn visible_types(&self, owner: Id, name: &str, place: &Name<'_>) -> Arc<Vec<Id>> {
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
    /// and the `global using` directives of the C# project.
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
    fn interned(&self, types: Vec<Id>) -> Arc<Vec<Id>> {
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
                // `\Shop\Base` in PHP and `global::Shop.Base` in C# are full names.
                let (text, absolute) = match family {
                    Family::Php => (text.as_str(), text.starts_with('\\')),
                    Family::CSharp => text
                        .strip_prefix("global::")
                        .map_or((text.as_str(), false), |rest| (rest, true)),
                    _ => (text.as_str(), false),
                };
                let (qualifier, name) = split_type(text);
                let imported = match &qualifier {
                    None => self.imports_named(owner.0, &name).next().is_some(),
                    Some(path) => self.is_import_qualifier(path, owner.0),
                };
                if !has_namespaces(family) || (imported && !absolute) {
                    return self.types(&name, qualifier.as_deref(), owner.0);
                }
                let type_arguments = link.supertype_arguments.get(position).copied();
                let place = Name {
                    path: qualifier.as_deref().unwrap_or_default(),
                    type_arguments: type_arguments.unwrap_or_default(),
                    absolute,
                };
                self.visible_types(owner, &name, &place)
            })
            .collect()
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
