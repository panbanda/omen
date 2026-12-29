//! The supertypes of a Java or a C# type whose name can come from an
//! inherited nested type.
//!
//! The body of a class can name the nested types that the class inherits, and
//! `Sub.Handler` can name `Base.Handler`. So the lookup of one supertype can
//! need the supertypes of a different type. The search keeps the open
//! lookups in a list in place of recursion, and it reads each lookup one time.
//! Invalid source can make a cycle. An open lookup then gives no type.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::supertypes::{Name, SupertypeLists};
use super::{is_container, Family, Id, Resolver};
use crate::index::model::SymbolKind;

/// The types of one name.
type Types = Arc<Vec<Id>>;

/// The words that end the modifiers of a type.
const TYPE_KEYWORDS: &[&str] = &["class", "delegate", "enum", "interface", "record", "struct"];

/// A name and the number of its type arguments. The number is 0 in Java.
type Segment<'a> = (&'a str, usize);

/// One lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Lookup<'a> {
    /// The supertypes of a type.
    Supertypes(Id),
    /// The nested types with the name that a type inherits.
    Inherited(Id, Segment<'a>),
    /// The nested types that the name gives in the body of a definition: a
    /// type of the definition, an inherited type, and then a type of the
    /// definition around it.
    InBody(Id, Segment<'a>),
}

/// The types that a definition of the repository contains, by the definition
/// and the name. A type of a namespace is not in the map.
type Nested<'a> = HashMap<(Id, &'a str), Vec<Id>>;

struct Search<'r, 'a> {
    resolver: &'r Resolver<'a>,
    nested: Nested<'a>,
    /// The names in `nested`.
    names: HashSet<&'a str>,
    /// The result of each lookup. Only `Supertypes` has one list for each
    /// supertype. The other lookups have one list.
    found: HashMap<Lookup<'a>, Arc<Vec<Types>>>,
    open: HashSet<Lookup<'a>>,
}

/// The names of a type path and the number of type arguments of each name.
fn path_of(text: &str) -> Vec<(String, usize)> {
    let mut path = vec![(String::new(), 0)];
    let mut depth = 0usize;
    for character in text.chars() {
        let Some((name, arguments)) = path.last_mut() else {
            break;
        };
        match character {
            '(' if depth == 0 => break,
            '<' | '(' | '[' => {
                *arguments += usize::from(depth == 0);
                depth += 1;
            }
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 1 => *arguments += 1,
            '.' | ':' if depth == 0 => path.push((String::new(), 0)),
            _ if depth == 0 && !character.is_whitespace() => name.push(character),
            _ => {}
        }
    }
    path.retain(|(name, _)| !name.is_empty());
    path
}

impl<'a> Resolver<'a> {
    /// The supertypes of each Java and C# type that has a supertype with the
    /// name of a nested type.
    pub(super) fn supertypes_by_nesting(&self) -> &SupertypeLists {
        self.supertypes_by_nesting.get_or_init(|| {
            let mut nested: Nested<'a> = HashMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                if !matches!(self.family(file), Family::Java | Family::CSharp) {
                    continue;
                }
                for (position, symbol) in facts.symbols.iter().enumerate() {
                    let parent = facts.link_facts[position].parent;
                    let Some(parent) = parent.filter(|_| self.is_type((file, position))) else {
                        continue;
                    };
                    if facts.symbols[parent].kind != SymbolKind::Module {
                        let types = nested.entry(((file, parent), symbol.name.as_str()));
                        types.or_default().push((file, position));
                    }
                }
            }
            let names = nested.keys().map(|(_, name)| *name).collect();
            let mut search = Search {
                resolver: self,
                nested,
                names,
                found: HashMap::new(),
                open: HashSet::new(),
            };
            let mut found = HashMap::new();
            for (file, facts) in self.files.iter().enumerate() {
                if !matches!(self.family(file), Family::Java | Family::CSharp) {
                    continue;
                }
                for position in 0..facts.symbols.len() {
                    let owner = (file, position);
                    if search.names_nested_type(owner) {
                        found.insert(owner, search.run(Lookup::Supertypes(owner)));
                    }
                }
            }
            found
        })
    }

    /// The package of a Java file.
    fn java_package(&self, file: usize) -> &'a str {
        self.files[file].modules.first().map_or("", String::as_str)
    }

    /// Tells if the type `heir` inherits the nested type `member` of its
    /// supertype `owner`.
    fn inherits_type(&self, heir: Id, owner: Id, member: Id) -> bool {
        let modifiers = |id: Id| {
            self.symbol(id)
                .signature
                .split(|character: char| !character.is_alphanumeric() && character != '_')
                .take_while(|word| !TYPE_KEYWORDS.contains(word))
        };
        let in_interface = self.symbol(owner).kind == SymbolKind::Interface;
        if self.family(member.0) == Family::Java {
            let mut open = in_interface;
            for word in modifiers(member) {
                match word {
                    "private" => return false,
                    "public" | "protected" => open = true,
                    _ => {}
                }
            }
            return open || self.java_package(owner.0) == self.java_package(heir.0);
        }
        // One part of a C# partial type has the modifiers. A nested type of a
        // class without them is private.
        let open = |word: &str| matches!(word, "public" | "protected" | "internal");
        let is_open = |part: Id| modifiers(part).any(open);
        in_interface || self.parts(member).into_iter().any(is_open)
    }
}

impl<'a> Search<'_, 'a> {
    /// The name as the map of the names has it, or `None` when no symbol of
    /// the repository has the name.
    fn segment(&self, name: &str, arguments: usize) -> Option<Segment<'a>> {
        let (name, _) = self.resolver.by_name.get_key_value(name)?;
        Some((*name, arguments))
    }

    fn names_nested_type(&self, owner: Id) -> bool {
        let symbol = self.resolver.symbol(owner);
        is_container(symbol)
            && symbol.supertypes.iter().any(|text| {
                let path = path_of(text);
                path.last()
                    .is_some_and(|(name, _)| self.names.contains(name.as_str()))
            })
    }

    fn run(&mut self, lookup: Lookup<'a>) -> Arc<Vec<Types>> {
        let mut pending = vec![lookup];
        while let Some(next) = pending.last().copied() {
            if self.found.contains_key(&next) {
                pending.pop();
                self.open.remove(&next);
                continue;
            }
            self.open.insert(next);
            let mut missing = Vec::new();
            let lists = match next {
                Lookup::Supertypes(owner) => self.supertypes(owner, &mut missing),
                Lookup::Inherited(heir, name) => {
                    vec![self.inherited(heir, name, &mut missing)]
                }
                Lookup::InBody(owner, name) => vec![self.in_body(owner, name, &mut missing)],
            };
            if missing.is_empty() {
                self.found.insert(next, Arc::new(lists));
            } else {
                pending.extend(missing);
            }
        }
        self.found.get(&lookup).cloned().unwrap_or_default()
    }

    /// The result of a lookup. A lookup without a result goes to `missing`.
    fn read(&self, lookup: Lookup<'a>, missing: &mut Vec<Lookup<'a>>) -> Arc<Vec<Types>> {
        if let Some(found) = self.found.get(&lookup) {
            return Arc::clone(found);
        }
        if !self.open.contains(&lookup) {
            missing.push(lookup);
        }
        Arc::default()
    }

    fn read_one(&self, lookup: Lookup<'a>, missing: &mut Vec<Lookup<'a>>) -> Types {
        let found = self.read(lookup, missing);
        found.first().cloned().unwrap_or_default()
    }

    /// One shared list with the types of all the lists.
    fn joined(&self, mut lists: Vec<Types>) -> Types {
        lists.retain(|list| !list.is_empty());
        if let [only] = lists.as_slice() {
            return Arc::clone(only);
        }
        let mut all: Vec<Id> = lists.iter().flat_map(|list| list.iter().copied()).collect();
        all.sort_unstable();
        all.dedup();
        self.resolver.interned(all)
    }

    /// The types with the name that the definition `owner` contains.
    fn own(&self, owner: Id, (name, arguments): Segment<'a>) -> Vec<Id> {
        let resolver = self.resolver;
        let is_csharp = resolver.family(owner.0) == Family::CSharp;
        let mut found: Vec<Id> = resolver
            .parts(owner)
            .into_iter()
            .filter_map(|part| self.nested.get(&(part, name)))
            .flatten()
            .copied()
            .filter(|id| !is_csharp || resolver.facts(*id).type_parameters.len() == arguments)
            .collect();
        found.sort_unstable();
        found
    }

    fn inherited(&self, heir: Id, name: Segment<'a>, missing: &mut Vec<Lookup<'a>>) -> Types {
        if !self.names.contains(name.0) {
            return Arc::default();
        }
        let resolver = self.resolver;
        let is_java = resolver.family(heir.0) == Family::Java;
        let mut lists = Vec::new();
        let mut seen = HashSet::from([heir]);
        for part in resolver.parts(heir) {
            for supertypes in self.read(Lookup::Supertypes(part), missing).iter() {
                for owner in supertypes.iter().filter(|owner| seen.insert(**owner)) {
                    let own = self.own(*owner, name);
                    let hides = is_java && !own.is_empty();
                    let mut open = own;
                    open.retain(|member| resolver.inherits_type(heir, *owner, *member));
                    if !open.is_empty() {
                        lists.push(resolver.interned(open));
                    } else if !hides {
                        lists.push(self.read_one(Lookup::Inherited(*owner, name), missing));
                    }
                }
            }
        }
        self.joined(lists)
    }

    fn in_body(&self, owner: Id, name: Segment<'a>, missing: &mut Vec<Lookup<'a>>) -> Types {
        let resolver = self.resolver;
        let own = self.own(owner, name);
        if !own.is_empty() {
            return resolver.interned(own);
        }
        if resolver.is_type(owner) {
            let before = missing.len();
            let inherited = self.read_one(Lookup::Inherited(owner, name), missing);
            if !inherited.is_empty() || missing.len() > before {
                return inherited;
            }
        }
        self.around(owner, name, missing)
    }

    /// The nested types that the name gives at the declaration of `owner`.
    fn around(&self, owner: Id, name: Segment<'a>, missing: &mut Vec<Lookup<'a>>) -> Types {
        let outer = self.resolver.facts(owner).parent;
        let outer = outer.map(|position| (owner.0, position));
        match outer.filter(|_| self.names.contains(name.0)) {
            Some(outer) => self.read_one(Lookup::InBody(outer, name), missing),
            None => Arc::default(),
        }
    }

    fn supertypes(&self, owner: Id, missing: &mut Vec<Lookup<'a>>) -> Vec<Types> {
        let resolver = self.resolver;
        let symbol = resolver.symbol(owner);
        let arguments = &resolver.facts(owner).supertype_arguments;
        symbol
            .supertypes
            .iter()
            .enumerate()
            .map(|(position, text)| {
                let as_named = || resolver.supertype_at(owner, position, text);
                let full = text.strip_prefix("global::");
                let mut path = Vec::new();
                for (name, count) in path_of(full.unwrap_or(text)) {
                    let count = match resolver.family(owner.0) {
                        Family::CSharp => count,
                        _ => 0,
                    };
                    match self.segment(&name, count) {
                        Some(segment) => path.push(Ok(segment)),
                        None => path.push(Err(name)),
                    }
                }
                let Some(Ok(last)) = path.last_mut() else {
                    return as_named();
                };
                last.1 = arguments.get(position).copied().unwrap_or_default();
                if !self.names.contains(last.0) {
                    return as_named();
                }
                let before = missing.len();
                let found = self.at_path(owner, &path, full.is_some(), missing);
                if found.is_empty() && missing.len() == before {
                    return as_named();
                }
                found
            })
            .collect()
    }

    /// The types of a path in the declaration of `owner`, when a name of the
    /// path before the last one is a type, or when the path has one name.
    fn at_path(
        &self,
        owner: Id,
        path: &[Result<Segment<'a>, String>],
        absolute: bool,
        missing: &mut Vec<Lookup<'a>>,
    ) -> Types {
        let resolver = self.resolver;
        if let ([Ok(name)], false) = (path, absolute) {
            return self.around(owner, *name, missing);
        }
        let mut namespace = String::new();
        for (position, head) in path[..path.len() - 1].iter().enumerate() {
            let name = match head {
                Ok((name, _)) => *name,
                Err(name) => name.as_str(),
            };
            if let Ok(head) = head {
                let first = position == 0 && !absolute;
                let mut types = match first {
                    true => self.around(owner, *head, missing),
                    false => Arc::default(),
                };
                if types.is_empty() {
                    let imported = first.then(|| resolver.types_of_import(head.0, owner.0));
                    types = imported.flatten().unwrap_or_else(|| {
                        let place = Name {
                            path: &namespace,
                            type_arguments: head.1,
                            absolute,
                        };
                        resolver.visible_types(owner, head.0, &place)
                    });
                }
                for name in &path[position + 1..] {
                    types = match name {
                        Ok(name) => self.members(&types, *name, missing),
                        Err(_) => Arc::default(),
                    };
                }
                if !types.is_empty() {
                    return types;
                }
            }
            if !namespace.is_empty() {
                namespace.push('.');
            }
            namespace.push_str(name);
        }
        Arc::default()
    }

    /// The nested types with the name that the types have or inherit.
    fn members(&self, owners: &Types, name: Segment<'a>, missing: &mut Vec<Lookup<'a>>) -> Types {
        let lists = owners.iter().map(|owner| {
            let own = self.own(*owner, name);
            match own.is_empty() {
                true => self.read_one(Lookup::Inherited(*owner, name), missing),
                false => self.resolver.interned(own),
            }
        });
        let lists = lists.collect();
        self.joined(lists)
    }
}

#[cfg(test)]
mod tests {
    use super::path_of;

    #[test]
    fn test_the_names_and_the_type_arguments_of_a_path() {
        let path = |text: &str| {
            let names = path_of(text).into_iter();
            let names = names.map(|(name, count)| format!("{name}/{count}"));
            names.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(path("Handler"), "Handler/0");
        assert_eq!(path("p.Base . Handler"), "p/0 Base/0 Handler/0");
        assert_eq!(path("Base<int, List<A.B>>.Hand"), "Base/2 Hand/0");
        assert_eq!(path("Base<(int, int)>.Hand<A>"), "Base/1 Hand/1");
        assert_eq!(path("Alias::Base(1, a.b)"), "Alias/0 Base/0");
        assert_eq!(path(""), "");
    }
}
