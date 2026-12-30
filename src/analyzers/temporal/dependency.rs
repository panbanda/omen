//! The dependency between the two files of a coupling.
//!
//! The shared index gives the facts: the resolved imports, the declarations
//! of modules, and the resolved calls. `None` thus means that omen resolves no
//! edge between the files. It does not prove that the files are independent: a
//! framework, a string, or a data format can connect them.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::core::Language;
use crate::index::build::CodeIndex;
use crate::index::extract::FileSymbols;
use crate::index::model::{
    ImportKind, ImportTarget, Reference, ResolutionBasis, ResolutionStatus, SharedStr,
};
use crate::index::view::DEFAULT_MIN_BASIS;

/// What omen knows about the dependency between two files, in one direction or
/// in the other one. The values are in the order of their evidence: when more
/// than one applies, the last one is the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dependency {
    /// omen read the two files and resolves no edge between them.
    None,
    /// omen cannot tell. The index does not have one of the files, or there is
    /// evidence of an edge that omen does not resolve.
    Unknown,
    /// One file declares the other one as its module, as Rust `mod name;` does.
    Module,
    /// One file calls a function of the other one, makes an object of its
    /// type, or uses its function as a value.
    Call,
    /// One file imports, includes, or loads the other one, or a Rust path
    /// names its module.
    Import,
}

/// The answer for one pair of files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairFacts {
    pub dependency: Dependency,
    /// One of the files is test code as a whole. See `crate::index::test_code`.
    pub has_test_file: bool,
}

/// The dependency of each pair of files, in the order of `pairs`.
///
/// The function reads the imports and the calls of each file of a pair one
/// time, thus its time grows with the size of these files and the number of
/// the pairs.
pub fn of_pairs(index: &CodeIndex, pairs: &[(&str, &str)]) -> Vec<PairFacts> {
    let position_of = |file: &str| {
        index
            .files
            .binary_search_by(|facts| facts.file.as_str().cmp(file))
            .ok()
    };
    let positions: Vec<Option<(usize, usize)>> = pairs
        .iter()
        .map(|(left, right)| Some(ordered(position_of(left)?, position_of(right)?)))
        .collect();
    let mut evidence = Evidence {
        pairs: positions
            .iter()
            .flatten()
            .map(|pair| (*pair, Dependency::None))
            .collect(),
    };
    let mut files: Vec<usize> = positions
        .iter()
        .flatten()
        .flat_map(|(left, right)| [*left, *right])
        .collect();
    files.sort_unstable();
    files.dedup();
    // A key of a symbol starts with the path of its file, and a path can
    // contain the separator. Thus a map gives the file, and not the text.
    let file_of_key: HashMap<&SharedStr, usize> = files
        .iter()
        .flat_map(|file| {
            index.files[*file]
                .symbols
                .iter()
                .map(|symbol| (&symbol.key, *file))
        })
        .collect();
    for &file in &files {
        let facts = &index.files[file];
        for (target, dependency) in imported_files(facts) {
            if let Some(target) = position_of(target) {
                evidence.add(file, target, dependency);
            }
        }
        for reference in facts.references.iter().chain(&facts.function_references) {
            let Some(dependency) = dependency_of(reference) else {
                continue;
            };
            for key in &reference.resolution.candidates {
                if let Some(target) = file_of_key.get(key) {
                    evidence.add(file, *target, dependency);
                }
            }
        }
    }
    let mut names = TypeNames::default();
    positions
        .into_iter()
        .map(|pair| {
            let Some((left, right)) = pair else {
                return PairFacts {
                    dependency: Dependency::Unknown,
                    has_test_file: false,
                };
            };
            let facts = (&index.files[left], &index.files[right]);
            let mut dependency = evidence.pairs[&(left, right)];
            if dependency == Dependency::None
                && (names.names_type_of(index, left, right)
                    || names.names_type_of(index, right, left))
            {
                dependency = Dependency::Unknown;
            }
            PairFacts {
                dependency,
                has_test_file: facts.0.test_file || facts.1.test_file,
            }
        })
        .collect()
}

fn ordered(left: usize, right: usize) -> (usize, usize) {
    (left.min(right), left.max(right))
}

/// The strongest evidence of each pair, by the positions of its files.
struct Evidence {
    pairs: HashMap<(usize, usize), Dependency>,
}

impl Evidence {
    /// Keeps the evidence when the two files are a pair.
    fn add(&mut self, from: usize, to: usize, dependency: Dependency) {
        if let Some(known) = self.pairs.get_mut(&ordered(from, to)) {
            *known = (*known).max(dependency);
        }
    }
}

/// The files that the import statements and the Rust paths of a file name.
fn imported_files(facts: &FileSymbols) -> Vec<(&str, Dependency)> {
    let mut files = Vec::new();
    for binding in &facts.imports {
        let dependency = if binding.kind == ImportKind::ModuleDeclaration {
            Dependency::Module
        } else {
            Dependency::Import
        };
        match &binding.target_file {
            ImportTarget::Resolved(file) => files.push((file.as_str(), dependency)),
            ImportTarget::Package(members) => {
                files.extend(members.iter().map(|file| (file.as_str(), dependency)));
            }
            ImportTarget::Ambiguous(candidates) => files.extend(
                candidates
                    .iter()
                    .map(|file| (file.as_str(), Dependency::Unknown)),
            ),
            ImportTarget::External | ImportTarget::Unresolved => {}
        }
    }
    // The index has an entry for each start of a path: `crate` and
    // `crate::shop` for `crate::shop::Cart`. Only the longest one is the module
    // that the path names.
    for (path, file) in &facts.path_targets {
        let longer = format!("{path}::");
        let continues = facts
            .path_targets
            .range(longer.clone()..)
            .next()
            .is_some_and(|(next, _)| next.starts_with(&longer));
        if !continues {
            files.push((file, Dependency::Import));
        }
    }
    files
}

/// The evidence that a call or a use of a function gives for its candidates.
fn dependency_of(reference: &Reference) -> Option<Dependency> {
    let resolution = &reference.resolution;
    let basis = resolution.basis?;
    match resolution.status {
        ResolutionStatus::Resolved | ResolutionStatus::UniqueCandidate => {
            (basis.rank() >= DEFAULT_MIN_BASIS.rank()).then_some(Dependency::Call)
        }
        // A rule found more than one possible callee. A candidate that has only
        // the name of the call is not evidence.
        ResolutionStatus::Ambiguous => {
            (basis != ResolutionBasis::NameOnly).then_some(Dependency::Unknown)
        }
        ResolutionStatus::Unresolved | ResolutionStatus::External => None,
    }
}

/// The languages in which a file can use a type of a different file without an
/// import: a type of the same package, an autoloaded type, or a Rust type with
/// its full path. The index resolves the calls through these types, but not a
/// type in a signature or in a field.
fn uses_types_without_an_import(language: Language) -> bool {
    matches!(
        language,
        Language::Go
            | Language::Java
            | Language::CSharp
            | Language::Php
            | Language::Ruby
            | Language::Rust
    )
}

/// The names of the types that each file defines and uses.
#[derive(Default)]
struct TypeNames<'a> {
    defined: HashMap<usize, HashSet<&'a str>>,
    used: HashMap<usize, HashSet<&'a str>>,
}

impl<'a> TypeNames<'a> {
    /// The file `user` uses the name of a type that `owner` defines, and no
    /// import and no definition of `user` gives the name.
    fn names_type_of(&mut self, index: &'a CodeIndex, user: usize, owner: usize) -> bool {
        let (user_facts, owner_facts) = (&index.files[user], &index.files[owner]);
        if user_facts.language != owner_facts.language
            || !uses_types_without_an_import(user_facts.language)
        {
            return false;
        }
        for (file, facts) in [(user, user_facts), (owner, owner_facts)] {
            self.defined
                .entry(file)
                .or_insert_with(|| defined_types(facts));
        }
        let defined = &self.defined[&user];
        let used = self
            .used
            .entry(user)
            .or_insert_with(|| used_types(user_facts, defined));
        !used.is_disjoint(&self.defined[&owner])
    }
}

fn defined_types(facts: &FileSymbols) -> HashSet<&str> {
    facts
        .symbols
        .iter()
        .filter(|symbol| symbol.kind.is_type())
        .map(|symbol| symbol.name.as_str())
        .collect()
}

/// The names of types that the file uses and that neither the file itself nor
/// one of its imports binds.
fn used_types<'a>(facts: &'a FileSymbols, defined: &HashSet<&str>) -> HashSet<&'a str> {
    let bound: HashSet<&str> = facts
        .imports
        .iter()
        .filter_map(|binding| binding.local_name.as_deref())
        .collect();
    facts
        .members
        .references
        .iter()
        .map(|reference| {
            // The last name of `Shop::Cart` and of `\Shop\Cart`.
            let name = reference.name.as_str();
            name.rsplit([':', '\\']).next().unwrap_or(name)
        })
        .filter(|name| !defined.contains(name) && !bound.contains(name))
        .collect()
}

#[cfg(test)]
#[path = "dependency_tests.rs"]
mod tests;
