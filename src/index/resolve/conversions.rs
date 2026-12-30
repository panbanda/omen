//! The Java and C# methods that can take the arguments of a call.
//!
//! The number of arguments selects a method of a type only when the method can
//! take the arguments. `Sub.log(Marker)` cannot take a `String`, thus
//! `log("text")` in `Sub` calls the inherited `Base.log(String)`.
//!
//! The rule removes a method only when the declared type of an argument and
//! the type of the parameter show that the language has no conversion.

use std::collections::HashSet;

use super::{
    is_name_character, split_type, value_type, Argument, Basis, Family, Id, Outcome, ReferenceKind,
    Resolver, Status, SymbolKind,
};

/// The most levels of parent types that the search for inherited overloads
/// reads. In a longer hierarchy the call stays without an edge.
const MAXIMUM_LEVELS: usize = 64;

/// The most supertypes that the test for a subtype reads.
const MAXIMUM_SUPERTYPES: usize = 1000;

const PRIMITIVES: &[&str] = &[
    "boolean", "byte", "char", "double", "float", "int", "long", "short",
];

/// The types that a Java `String` converts to, without `String`.
const STRING_SUPERTYPES: &[&str] = &[
    "CharSequence",
    "Comparable",
    "Constable",
    "ConstantDesc",
    "Object",
    "Serializable",
];

/// The types that a Java value of a primitive type converts to.
const BOXED_TYPES: &[&str] = &[
    "Boolean",
    "Byte",
    "Character",
    "Comparable",
    "Constable",
    "ConstantDesc",
    "Double",
    "Float",
    "Integer",
    "Long",
    "Number",
    "Object",
    "Serializable",
    "Short",
];

/// The type of a parameter for the argument at `at`, or `None` when the facts
/// do not give it.
fn parameter_at(parameters: &[String], at: usize) -> Option<&str> {
    let last = parameters.len().checked_sub(1)?;
    let text = parameters.get(at.min(last))?.trim();
    match text.strip_suffix("...") {
        Some(element) if at >= last => Some(element.trim()),
        _ if at > last => None,
        _ => Some(text),
    }
}

impl<'a> Resolver<'a> {
    /// Removes the candidates that cannot take the arguments of the call. When
    /// no method of the type can take them, the methods that the type inherits
    /// are the candidates.
    pub(super) fn keep_applicable(&self, file: usize, position: usize, outcome: &mut Outcome) {
        let by_type = !matches!(
            outcome.basis,
            None | Some(Basis::NameOnly | Basis::Implementation)
        );
        let reference = &self.files[file].references[position];
        if !by_type
            || outcome.candidates.is_empty()
            || reference.kind == ReferenceKind::FunctionReference
        {
            return;
        }
        let site = &self.files[file].reference_facts[position];
        let known: Vec<Option<String>> = site
            .arguments
            .iter()
            .map(|argument| match argument {
                Argument::Named => None,
                _ => self.known_type(file, site, argument),
            })
            .collect();
        let takes = |id: &Id| self.takes(file, position, *id, &known);
        let own = outcome.candidates.clone();
        let mut fit: Vec<Id> = own.iter().copied().filter(takes).collect();
        let is_constructor = |id: &Id| self.symbol(*id).kind != SymbolKind::Method;
        // C# selects a method of the type itself when one can take the
        // arguments. A Java overload that the type inherits is as near as its
        // own one, thus the types must agree exactly.
        let complete = !fit.is_empty()
            && known.iter().all(Option::is_some)
            && (self.family(file) == Family::CSharp
                || fit.iter().any(|id| self.is_same(*id, &known)));
        if complete && fit.len() == own.len() {
            return;
        }
        if !complete && !own.iter().any(is_constructor) {
            match self.inherited_overloads(&own, reference.arity, &takes) {
                Some(inherited) => fit.extend(inherited),
                None => {
                    fit.extend(own.iter().copied());
                    *outcome = Outcome::offered(outcome.basis.unwrap_or(Basis::NameOnly), fit);
                    return;
                }
            }
            fit.sort_unstable();
            fit.dedup();
        }
        if fit == own {
            return;
        }
        if fit.is_empty() {
            // The method is not in the repository, or the types of the
            // arguments are not the types that the source shows.
            outcome.status = Status::Ambiguous;
            return;
        }
        // A rule that offers a list without an edge has a different doubt.
        // An expanded Java varargs invocation needs overload ranking beyond
        // the declared parameter list. Filtering incompatible types alone
        // does not prove that an ambiguous call has an exact match.
        let expanded = self.family(file) == Family::Java
            && fit.iter().any(|id| {
                self.facts(*id)
                    .parameter_types
                    .as_ref()
                    .is_some_and(|parameters| {
                        known.len() > parameters.len()
                            && parameters.last().is_some_and(|last| last.ends_with("..."))
                    })
            });
        let certain = outcome.status == Status::UniqueCandidate || (own.len() > 1 && !expanded);
        outcome.status = match fit.len() {
            1 if certain => Status::UniqueCandidate,
            _ => Status::Ambiguous,
        };
        outcome.candidates = fit;
    }

    /// The overloads that the types of `own` inherit and that take the
    /// arguments. In C# the nearest type with one ends the search. `None` when
    /// the hierarchy is too long.
    fn inherited_overloads(
        &self,
        own: &[Id],
        arity: usize,
        takes: &impl Fn(&Id) -> bool,
    ) -> Option<Vec<Id>> {
        let name = self.symbol(*own.first()?).name.as_str();
        let owner_of = |id: &Id| self.enclosing_type(&[*id]);
        let mut seen: HashSet<Id> = HashSet::new();
        let mut signatures: Vec<Id> = own.to_vec();
        let mut found: Vec<Id> = Vec::new();
        let mut level: Vec<Id> = own.iter().filter_map(owner_of).collect();
        for _ in 0..MAXIMUM_LEVELS {
            level.sort_unstable();
            level.dedup();
            level.retain(|owner| seen.insert(*owner));
            let parts = level.iter().flat_map(|owner| self.parts(*owner));
            let mut members: Vec<Id> = parts
                .flat_map(|owner| self.parents(owner))
                .collect::<HashSet<Id>>()
                .into_iter()
                .flat_map(|parent| self.members(parent, name, arity))
                .collect();
            members.sort_unstable();
            members.dedup();
            if members.is_empty() {
                return Some(found);
            }
            level = members.iter().filter_map(owner_of).collect();
            members.retain(|id| {
                !signatures
                    .iter()
                    .any(|other| self.can_override(*other, *id))
            });
            signatures.extend(&members);
            found.extend(members.into_iter().filter(takes));
            if self.family(own[0].0) == Family::CSharp && !found.is_empty() {
                return Some(found);
            }
        }
        None
    }

    /// Tells if `method` can override `inherited`: each parameter has the same
    /// type, or a type parameter gives the type of the inherited one.
    fn can_override(&self, method: Id, inherited: Id) -> bool {
        let types = |id: Id| self.facts(id).parameter_types.as_deref();
        let (Some(own), Some(other)) = (types(method), types(inherited)) else {
            return true;
        };
        let at = self.symbol(inherited).name_range.start_byte;
        method == inherited
            || own.len() == other.len()
                && own.iter().zip(other).all(|(own, other)| {
                    let mut words = other.split(|character: char| !is_name_character(character));
                    split_type(own).1 == split_type(other).1
                        || words.any(|word| self.is_type_parameter(inherited.0, word, at))
                })
    }

    /// Tells if each argument with a known type has exactly the type of its
    /// parameter.
    fn is_same(&self, id: Id, known: &[Option<String>]) -> bool {
        let Some(parameters) = self.facts(id).parameter_types.as_deref() else {
            return true;
        };
        known.iter().enumerate().all(|(at, known)| {
            let parameter = parameter_at(parameters, at);
            known.as_deref().is_none_or(|known| {
                parameter.is_none_or(|parameter| value_type(parameter) == known)
            })
        })
    }

    /// Tells if the method can take the arguments. `known` has the known type
    /// of each argument.
    fn takes(&self, file: usize, position: usize, id: Id, known: &[Option<String>]) -> bool {
        let Some(parameters) = self.facts(id).parameter_types.as_deref() else {
            return true;
        };
        // The first parameter of a C# extension method is the receiver.
        if self.symbol(id).signature.contains("(this ") {
            return true;
        }
        let start = self.files[file].reference_facts[position].start_byte;
        known.iter().enumerate().all(|(at, known)| {
            let parameter = parameter_at(parameters, at);
            known
                .as_deref()
                .zip(parameter)
                .is_none_or(|(known, parameter)| {
                    !self.cannot_convert((file, start), known, id, parameter)
                })
        })
    }

    /// Tells if the language cannot convert a value of the type `known` at a
    /// place to the parameter type `parameter` of the method `callee`. The
    /// answer is `false` when the names do not tell it.
    fn cannot_convert(
        &self,
        place: (usize, usize),
        known: &str,
        callee: Id,
        parameter: &str,
    ) -> bool {
        let (file, start) = place;
        let is_plain = |text: &str| !text.contains(['[', '(', '*', '&', '?', '|', ' ']);
        let known_plain = known.split('<').next().unwrap_or(known);
        let parameter_plain = parameter.split('<').next().unwrap_or(parameter);
        let at = self.symbol(callee).range.start_byte;
        let known_name = split_type(known).1;
        let name = split_type(parameter).1;
        if name.is_empty()
            || known_name.is_empty()
            || self.is_type_parameter(callee.0, &name, at)
            || self.is_type_parameter(callee.0, &name, self.symbol(callee).name_range.start_byte)
            || self.is_type_parameter(file, &known_name, start)
        {
            return false;
        }
        if self.family(file) == Family::Java {
            let is_primitive = |name: &str| PRIMITIVES.contains(&name);
            if known_name == "String" && is_plain(known) {
                let takes = name == "String" || STRING_SUPERTYPES.contains(&name.as_str());
                return !takes || !is_plain(parameter_plain);
            }
            if name == "String" && is_plain(parameter) {
                return true;
            }
            if is_primitive(known) {
                return match is_primitive(parameter) {
                    // Java converts a number to a wider number only. The size
                    // of a literal is not known here.
                    true => (known == "boolean") != (parameter == "boolean"),
                    false => !is_plain(parameter_plain) || !BOXED_TYPES.contains(&name.as_str()),
                };
            }
        } else {
            let converts = |name: &str| {
                let converted = self.converted_types.get_or_init(|| {
                    let names = self.files.iter().flat_map(|facts| &facts.converted_types);
                    names.map(String::as_str).collect()
                });
                converted.contains(name)
            };
            if converts(&name) || converts(&known_name) {
                return false;
            }
            const KEYWORDS: &[&str] = &[
                "bool", "byte", "char", "decimal", "double", "float", "int", "long", "sbyte",
                "short", "string", "uint", "ulong", "ushort",
            ];
            let is_keyword = |name: &str| KEYWORDS.contains(&name);
            let is_text = |name: &str| ["string", "bool"].contains(&name);
            if is_keyword(known) {
                return match is_keyword(parameter) {
                    // C# converts between numbers, not to or from these types.
                    true => known != parameter && (is_text(known) || is_text(parameter)),
                    false => is_plain(parameter_plain) && self.is_own_type(parameter, callee.0),
                };
            }
            if is_keyword(parameter) {
                return is_plain(known_plain) && self.is_own_type(known, file);
            }
        }
        if !is_plain(known_plain) || !is_plain(parameter_plain) {
            return false;
        }
        let types = |text: &str, file: usize| {
            let (qualifier, name) = split_type(text);
            self.types(&name, qualifier.as_deref(), file)
        };
        match (
            types(known, file).as_slice(),
            types(parameter, callee.0).as_slice(),
        ) {
            ([known], [parameter]) => self.is_not_subtype(*known, *parameter),
            _ => false,
        }
    }

    /// Tells if the name gives exactly one type, and that type is in the
    /// repository.
    fn is_own_type(&self, text: &str, file: usize) -> bool {
        let (qualifier, name) = split_type(text);
        self.types(&name, qualifier.as_deref(), file).len() == 1
    }

    /// Tells if a value of the type `known` is never a value of `target`
    /// without a cast. The answer is `false` when a supertype is not known.
    fn is_not_subtype(&self, known: Id, target: Id) -> bool {
        let first = |id: Id| self.partials().first.get(&id).copied().unwrap_or(id);
        let (known, target) = (first(known), first(target));
        if known == target {
            return false;
        }
        if let Some(found) = self.not_subtypes.read().get(&(known, target)) {
            return *found;
        }
        let mut pending = vec![known];
        let mut seen = HashSet::from([known]);
        let mut result = true;
        'search: while let Some(id) = pending.pop() {
            for part in self.parts(id) {
                for types in self.supertypes(part) {
                    let [only] = types.as_slice() else {
                        result = false;
                        break 'search;
                    };
                    let parent = first(*only);
                    if parent == target || seen.len() >= MAXIMUM_SUPERTYPES {
                        result = false;
                        break 'search;
                    }
                    if seen.insert(parent) {
                        pending.push(parent);
                    }
                }
            }
        }
        super::kept(&self.not_subtypes, (known, target), result)
    }
}
