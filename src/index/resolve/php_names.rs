//! The full names of PHP types.
//!
//! PHP source gives the full name of each type: a `use` line binds the first
//! name of a path, a leading `\` starts at the global namespace, and each
//! other path starts at the namespace of the file. PHP does not compare the
//! case of these names.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use super::{is_container, Id, Resolver};
use crate::core::Language;
use crate::index::model::ImportKind;

/// The PHP types, by their full name in lower case.
pub(super) type PhpTypes = HashMap<String, Vec<Id>>;

/// `outer` and `inner` as one path.
fn joined(outer: &str, inner: &str) -> String {
    match outer.is_empty() || inner.is_empty() {
        true => format!("{outer}{inner}"),
        false => format!("{outer}\\{inner}"),
    }
}

/// The path starts at the global namespace.
pub(super) fn is_absolute(path: &str) -> bool {
    path.starts_with('\\')
}

impl<'a> Resolver<'a> {
    /// The full names, without the first `\`, that the path `text` can have
    /// in `file`. A file with two or more namespaces gives one name for each,
    /// because the caller does not know in which one the path is.
    pub(super) fn php_paths(&self, file: usize, text: &str) -> BTreeSet<String> {
        if is_absolute(text) {
            return BTreeSet::from([text.trim_start_matches('\\').to_string()]);
        }
        let facts = &self.files[file];
        let (first, rest) = text.split_once('\\').unwrap_or((text, ""));
        let is_relative = first.eq_ignore_ascii_case("namespace") && !rest.is_empty();
        let named: Vec<(&str, String)> = facts
            .imports
            .iter()
            .filter(|binding| binding.kind == ImportKind::Named && !is_relative)
            .filter_map(|binding| {
                let local = binding.local_name.as_deref()?;
                let name = binding.imported_name.as_deref().unwrap_or(local);
                // The path of a clause in a group is the path of the group.
                let last = binding.module_path.rsplit('\\').next();
                let full = match last == Some(name) {
                    true => binding.module_path.clone(),
                    false => joined(&binding.module_path, name),
                };
                (local.eq_ignore_ascii_case(first)).then_some((local, full))
            })
            .collect();
        let exact = named.iter().find(|(local, _)| *local == first);
        if let Some((_, path)) = exact.or(named.first()) {
            return BTreeSet::from([joined(path, rest)]);
        }
        let path = if is_relative { rest } else { text };
        if facts.modules.is_empty() {
            return BTreeSet::from([path.to_string()]);
        }
        facts
            .modules
            .iter()
            .map(|namespace| joined(namespace, path))
            .collect()
    }

    fn php_types(&self) -> &PhpTypes {
        self.php_types.get_or_init(|| {
            let mut types = PhpTypes::new();
            for (file, facts) in self.files.iter().enumerate() {
                if facts.language != Language::Php {
                    continue;
                }
                for (position, symbol) in facts.symbols.iter().enumerate() {
                    if !is_container(symbol) {
                        continue;
                    }
                    let id = (file, position);
                    let path = joined(&self.containers(id).join("\\"), &symbol.name);
                    // The path of a definition has the namespace only when
                    // the namespace has a body.
                    let in_body = facts.modules.iter().any(|namespace| {
                        path.strip_prefix(namespace.as_str())
                            .is_some_and(is_absolute)
                    });
                    let namespaces: BTreeSet<&str> = match in_body {
                        true => BTreeSet::new(),
                        false => facts.modules.iter().map(String::as_str).collect(),
                    };
                    let mut paths: BTreeSet<String> = namespaces
                        .into_iter()
                        .map(|namespace| joined(namespace, &path))
                        .collect();
                    if paths.is_empty() {
                        paths.insert(path);
                    }
                    for path in paths {
                        types.entry(path.to_ascii_lowercase()).or_default().push(id);
                    }
                }
            }
            types
        })
    }

    /// The PHP types that the path `text` names in `file`. A type with the
    /// same case comes before a type with a different case, and a file near
    /// `file` comes before the others.
    pub(super) fn php_types_named(&self, text: &str, file: usize) -> Arc<Vec<Id>> {
        let mut found: Vec<Id> = Vec::new();
        for path in self.php_paths(file, text) {
            let types = self.php_types().get(&path.to_ascii_lowercase());
            let types = types.map_or(&[][..], Vec::as_slice);
            let name = path.rsplit('\\').next().unwrap_or(&path);
            let same_case = |id: &&Id| self.symbol(**id).name == name;
            let any = types.iter().any(|id| same_case(&id));
            found.extend(types.iter().filter(|id| !any || same_case(id)));
        }
        found.sort_unstable();
        found.dedup();
        if found.len() > 1 {
            let name = text.rsplit('\\').next().unwrap_or(text);
            let near = self.types_near(name, None, file).unwrap_or_default();
            if found.iter().any(|id| near.contains(id)) {
                found.retain(|id| near.contains(id));
            }
        }
        Arc::new(found)
    }

    /// The files that declare a PHP namespace which the path `text` names, in
    /// ascending order. The path `\` is the global namespace.
    pub(super) fn php_namespace_files(&self, text: &str, file: usize) -> Vec<usize> {
        let namespaces = self.php_namespaces.get_or_init(|| {
            let mut namespaces: HashMap<String, Vec<usize>> = HashMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                if facts.language != Language::Php {
                    continue;
                }
                let modules = facts.modules.iter().map(|name| name.to_ascii_lowercase());
                let mut modules: BTreeSet<String> = modules.collect();
                if modules.is_empty() {
                    modules.insert(String::new());
                }
                for module in modules {
                    namespaces.entry(module).or_default().push(file);
                }
            }
            namespaces
        });
        let paths = self.php_paths(file, text);
        let files: BTreeSet<usize> = paths
            .iter()
            .filter_map(|path| namespaces.get(&path.to_ascii_lowercase()))
            .flatten()
            .copied()
            .collect();
        files.into_iter().collect()
    }
}
