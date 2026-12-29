//! The types of a local name that one function binds many times.
//!
//! In a language where a declaration does not give the type, each binding of a
//! name can give the name a value of a different type. A use of the name sees
//! the last binding that always runs before it, each later binding that can
//! run before it, and in a loop or in a function value also the bindings that
//! follow it in the text. A call of a member has an edge only when the values of
//! all these bindings give the same member.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use rayon::prelude::*;

use super::local_blocks::LocalBlocks;
use super::{is_callable, Basis, BindingTypes, Id, Outcome, Resolver};
use crate::core::Language;
use crate::index::extract::{FileSymbols, Local};
use crate::index::model::Reference;

/// The most bindings, and the most loops, that the search for the type of one
/// use reads. A use with more of them has no type.
const LIMIT: usize = 64;

/// The bytes of a whole file.
const FILE: Range<usize> = 0..usize::MAX;

/// The bindings of one variable, by the first byte with the value.
#[derive(Default)]
struct Variable {
    bindings: Vec<usize>,
    /// The writes in a definition in the scope of the variable. They can run
    /// at any time.
    elsewhere: Vec<usize>,
    /// The binding that gives the type of the variable. See `is_declaration`.
    declaration: Option<usize>,
}

/// The variables that `Resolver::local` gives as one local name.
struct Group {
    /// The function values that own the variables, in the order of `variables`.
    homes: Vec<Range<usize>>,
    by_home: Option<LocalBlocks>,
    variables: Vec<Variable>,
    /// The first two bindings with a value that is not null.
    values: Vec<usize>,
}

/// The local names of a file with two or more bindings.
#[derive(Default)]
pub(super) struct FileBindings {
    /// The key is the position of the local name that `Resolver::local` gives.
    groups: HashMap<usize, Group>,
    closures: Vec<Range<usize>>,
    nearest_closure: Option<LocalBlocks>,
    loops: Vec<Range<usize>>,
    nearest_loop: Option<LocalBlocks>,
    /// For each loop, the nearest loop that contains it.
    outer_loops: Vec<Option<usize>>,
}

/// Where a use of a local name is.
#[derive(Clone, Copy)]
pub(super) struct Use {
    /// The definition that contains the use.
    pub(super) owner: Option<usize>,
    /// The byte of the use, or `None` for a use at any time.
    pub(super) at: Option<usize>,
}

fn nested(ranges: &[Range<usize>]) -> Option<LocalBlocks> {
    let blocks: Vec<_> = ranges.iter().map(|range| (Some(range), None)).collect();
    LocalBlocks::new(&blocks)
}

/// The binding at a position of `FileSymbols::locals` or `FileSymbols::writes`.
fn binding_of(facts: &FileSymbols, position: usize) -> &Local {
    let locals = facts.locals.len();
    match position.checked_sub(locals) {
        None => &facts.locals[position],
        Some(write) => &facts.writes[write],
    }
}

/// Tells if a binding gives the type of the variable. In TypeScript this is
/// the first value or an annotation, and in Python an annotation.
fn is_declaration(binding: &Local, language: Language) -> bool {
    let name = &binding.name;
    match language {
        Language::TypeScript | Language::Tsx => {
            !name.is_write && (name.type_name.is_some() || !binding.is_empty)
        }
        // The type of `except Type as name` is not a declaration.
        Language::Python => name.type_name.is_some() && !name.stays_bound,
        _ => false,
    }
}

impl Group {
    fn new(facts: &FileSymbols, mut positions: Vec<usize>, name: usize) -> Self {
        let local = |position: usize| binding_of(facts, position);
        let closure_of = |position: usize| {
            let region = local(position).binding.region;
            facts.regions[region].closure.clone().unwrap_or(FILE)
        };
        // `use (&$name)` in PHP writes the variable around the function value.
        let is_captured = |position: usize| {
            facts.language == Language::Php
                && local(position).block.is_none()
                && closure_of(position) != FILE
        };
        let owner = local(name).owner;
        // A name of ECMAScript has a declaration, which its function owns. A
        // variable of PHP belongs to the function that writes it. The first
        // binding of a name in Python or Ruby makes the variable, and the
        // function values in its scope write the same variable.
        let is_declared = !matches!(
            facts.language,
            Language::Php | Language::Python | Language::Ruby
        );
        let continues = matches!(facts.language, Language::Python | Language::Ruby);
        positions.sort_by_key(|position| (local(*position).binding.at, *position));
        let mut homes: Vec<Range<usize>> = Vec::new();
        let mut positions_of: HashMap<(usize, usize), usize> = HashMap::new();
        let mut current: Option<Range<usize>> = None;
        let mut home_of: Vec<Option<Range<usize>>> = Vec::new();
        for position in &positions {
            let binding = local(*position);
            let home = match &current {
                _ if binding.owner != owner || (is_declared && binding.name.is_write) => None,
                _ if is_captured(*position) => None,
                Some(home) if continues && home.contains(&binding.binding.at) => Some(home.clone()),
                _ => Some(closure_of(*position)),
            };
            if let Some(home) = &home {
                current = Some(home.clone());
                positions_of
                    .entry((home.start, home.end))
                    .or_insert_with(|| {
                        homes.push(home.clone());
                        homes.len() - 1
                    });
            }
            home_of.push(home);
        }
        let is_value = |position: &usize| !local(*position).is_empty;
        let values = positions.iter().copied().filter(is_value).take(2).collect();
        let by_home = nested(&homes);
        let mut variables: Vec<Variable> = homes.iter().map(|_| Variable::default()).collect();
        for (position, home) in positions.into_iter().zip(home_of) {
            let at = local(position).binding.at;
            let variable = match home {
                Some(home) => positions_of.get(&(home.start, home.end)).copied(),
                None => by_home.as_ref().and_then(|homes| homes.nearest(Some(at))),
            };
            let Some(variable) = variable else {
                continue;
            };
            if local(position).owner == owner {
                variables[variable].bindings.push(position);
            } else {
                variables[variable].elsewhere.push(position);
            }
        }
        for variable in &mut variables {
            variable
                .bindings
                .sort_by_key(|position| (local(*position).binding.from, *position));
            variable.declaration = variable
                .bindings
                .iter()
                .copied()
                .find(|position| is_declaration(local(*position), facts.language));
        }
        Group {
            homes,
            by_home,
            variables,
            values,
        }
    }
}

impl<'a> Resolver<'a> {
    fn bindings(&self, file: usize) -> &FileBindings {
        let bindings = self.bindings.get_or_init(|| {
            (0..self.files.len())
                .into_par_iter()
                .map(|file| self.bindings_of(file))
                .collect()
        });
        &bindings[file]
    }

    /// The position of the local name that a statement binds or writes.
    fn written_local(&self, file: usize, binding: &Local) -> Option<usize> {
        let name = binding.name.name.as_str();
        let at = Some(binding.binding.at);
        // A PHP function does not see the variables outside it.
        let sees_outer = binding.name.is_write && self.files[file].language != Language::Php;
        let chain = match sees_outer {
            true => self.chain(file, binding.owner),
            false => binding
                .owner
                .map(|owner| (file, owner))
                .into_iter()
                .collect(),
        };
        self.local(&chain, file, name, at)
            .filter(|local| sees_outer || local.owner == binding.owner)
            .map(|local| local.position)
    }

    fn bindings_of(&self, file: usize) -> FileBindings {
        let facts = &self.files[file];
        if facts.regions.is_empty() {
            return FileBindings::default();
        }
        let mut positions: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut owners: HashMap<(&str, Option<usize>), usize> = HashMap::new();
        for local in &facts.locals {
            *owners
                .entry((local.name.name.as_str(), local.owner))
                .or_default() += 1;
        }
        for binding in &facts.writes {
            if let Some(local) = self.written_local(file, binding) {
                positions.entry(local).or_default().push(binding.position);
            }
        }
        for binding in &facts.locals {
            let key = (binding.name.name.as_str(), binding.owner);
            let local = match owners[&key] {
                1 => Some(binding.position),
                _ => self.written_local(file, binding),
            };
            if let Some(local) = local {
                positions.entry(local).or_default().push(binding.position);
            }
        }
        let mut outer_loops = Vec::with_capacity(facts.loops.len());
        let mut open: Vec<usize> = Vec::new();
        for (position, range) in facts.loops.iter().enumerate() {
            while open
                .last()
                .is_some_and(|outer| facts.loops[*outer].end <= range.start)
            {
                open.pop();
            }
            outer_loops.push(open.last().copied());
            open.push(position);
        }
        FileBindings {
            groups: positions
                .into_iter()
                .filter(|(_, positions)| positions.len() > 1)
                .map(|(local, positions)| (local, Group::new(facts, positions, local)))
                .collect(),
            nearest_closure: nested(&facts.closures),
            closures: facts.closures.clone(),
            nearest_loop: nested(&facts.loops),
            loops: facts.loops.clone(),
            outer_loops,
        }
    }

    /// A statement other than the declaration gives the local name a value.
    pub(super) fn is_bound_again(&self, file: usize, local: &Local) -> bool {
        let group = self.bindings(file).groups.get(&local.position);
        let mut values = group.into_iter().flat_map(|group| &group.values);
        values.any(|position| *position != local.position)
    }

    /// The function that a local name of a function value without a name holds
    /// at the byte `start`, when the statement that binds the name is also the
    /// definition of the function.
    pub(super) fn held_function(
        &self,
        chain: &[Id],
        file: usize,
        name: &str,
        start: usize,
    ) -> Option<Id> {
        let local = self.local(chain, file, name, Some(start))?;
        let (block, value) = (local.block.as_ref()?, local.name.value.as_ref()?);
        if local.owner.is_some() || self.is_bound_again(file, local) {
            return None;
        }
        let symbols = &self.files[file].symbols;
        let next = symbols.partition_point(|symbol| symbol.range.start_byte <= value.start);
        let position = next.checked_sub(1)?;
        let symbol = &symbols[position];
        let range = &symbol.range;
        // The block of a name in the body of the function does not contain
        // the function.
        let is_held = symbol.name == name
            && is_callable(symbol)
            && value.end <= range.end_byte
            && block.start <= range.start_byte
            && range.end_byte <= block.end;
        is_held.then_some((file, position))
    }

    /// The types of the value of a local name at a use of the name. `None`
    /// means that the syntax does not give one type.
    pub(super) fn types_at(
        &self,
        local: &Local,
        file: usize,
        place: Use,
        depth: usize,
    ) -> Option<Vec<Id>> {
        match self.values_at(local, file, place, depth)?.as_slice() {
            [only] => Some(only.to_vec()),
            _ => None,
        }
    }

    /// The outcome of a call of the member `name` of a local name. Two values
    /// with different types can have one member, which their parent type gives.
    pub(super) fn on_local(
        &self,
        local: &Local,
        reference: &Reference,
        file: usize,
        place: Use,
        depth: usize,
    ) -> Option<Outcome> {
        let basis = Basis::ReceiverDeclaredType;
        let values = self.values_at(local, file, place, depth)?;
        let mut outcomes = values
            .iter()
            .map(|types| self.on_types(types, &reference.name, reference.arity, basis, file));
        let first = outcomes.next()?;
        let mut candidates = first.candidates.clone();
        let mut is_one = true;
        for outcome in outcomes {
            is_one &= outcome.status == first.status && outcome.candidates == first.candidates;
            candidates.extend(outcome.candidates);
        }
        Some(match is_one {
            true => first,
            false => Outcome::offered(basis, candidates),
        })
    }

    /// The types of each value that a use of a local name can see, each list
    /// one time. `None` means that the types of one value are not known.
    fn values_at(
        &self,
        local: &Local,
        file: usize,
        place: Use,
        depth: usize,
    ) -> Option<Vec<Arc<Vec<Id>>>> {
        let bindings = self.bindings(file);
        let Some(group) = bindings.groups.get(&local.position) else {
            let types = self.local_types(local, file, depth)?;
            return Some(vec![Arc::new(types)]);
        };
        let at = place.at.unwrap_or(local.binding.at);
        let home = group.by_home.as_ref()?.nearest(Some(at))?;
        let variable = &group.variables[home];
        let facts = &self.files[file];
        let types = |position: usize| self.types_of_binding(file, position, depth);
        let is_typescript = matches!(facts.language, Language::TypeScript | Language::Tsx);
        let is_python = facts.language == Language::Python;
        let declaration = variable
            .declaration
            .map(|position| binding_of(facts, position));
        if let Some(declared) = declaration.filter(|_| is_typescript) {
            if declared.name.type_name.is_some() {
                return Some(vec![types(declared.position)?]);
            }
        }
        // A TypeScript name keeps the type of its first value, and an
        // annotation in Python is for all the values of the name.
        let declared = declaration.and_then(|declaration| types(declaration.position));
        let reaching = match place.at {
            Some(at) => {
                let home = &group.homes[home];
                self.reaching(file, bindings, variable, home, local.owner, place.owner, at)?
            }
            None if variable.bindings.len() > LIMIT => return None,
            None => variable.bindings.clone(),
        };
        if variable.elsewhere.len() > LIMIT {
            return None;
        }
        let mut result: Vec<Arc<Vec<Id>>> = Vec::new();
        for position in reaching.iter().chain(&variable.elsewhere) {
            let binding = binding_of(facts, *position);
            if binding.is_empty {
                continue;
            }
            let found = match (types(*position), &declared) {
                (Some(found), _) => found,
                (None, Some(declared)) if is_python || binding.name.is_write => {
                    Arc::clone(declared)
                }
                (None, _) => return None,
            };
            if !result.contains(&found) {
                result.push(found);
            }
        }
        (!result.is_empty()).then_some(result)
    }

    /// The types of the value that one binding gives, in key order.
    fn types_of_binding(&self, file: usize, position: usize, depth: usize) -> BindingTypes {
        let key = (file, position, depth);
        if let Some(found) = self.binding_types.read().get(&key) {
            return found.clone();
        }
        let binding = binding_of(&self.files[file], position);
        let types = self.local_types(binding, file, depth).map(|mut types| {
            types.sort_unstable();
            types.dedup();
            Arc::new(types)
        });
        self.binding_types
            .write()
            .entry(key)
            .or_insert(types)
            .clone()
    }

    /// The bindings of a variable whose value a use at the byte `at` can see.
    #[allow(clippy::too_many_arguments)]
    fn reaching(
        &self,
        file: usize,
        bindings: &FileBindings,
        variable: &Variable,
        home: &Range<usize>,
        owner: Option<usize>,
        use_owner: Option<usize>,
        at: usize,
    ) -> Option<Vec<usize>> {
        let facts = &self.files[file];
        let region = |position: usize| &facts.regions[binding_of(facts, position).binding.region];
        let all = &variable.bindings;
        let next = all.partition_point(|position| binding_of(facts, *position).binding.from <= at);
        let mut found = Vec::new();
        let mut last = None;
        for position in all[..next].iter().rev() {
            if found.len() == LIMIT {
                return None;
            }
            found.push(*position);
            if region(*position).within.contains(&at) {
                last = Some(*position);
                break;
            }
        }
        // The function value that contains the use, when it can run after a
        // later statement of the scope of the variable.
        let closure = bindings
            .nearest_closure
            .as_ref()
            .and_then(|closures| closures.nearest(Some(at)))
            .map(|closure| &bindings.closures[closure])
            .filter(|closure| home.start <= closure.start && *closure != home)
            .filter(|closure| {
                use_owner.is_none_or(|owner| facts.symbols[owner].range.start_byte <= closure.start)
            });
        let runs_later = (use_owner != owner || closure.is_some())
            && last.is_none_or(|last| {
                binding_of(facts, last).owner != use_owner
                    || region(last).closure.as_ref() != closure
            });
        // In a loop, a later statement runs before the use when the last
        // binding does not run again between them.
        let start = last.map_or(home.start, |last| binding_of(facts, last).binding.at);
        let mut around = None;
        let mut inner = bindings
            .nearest_loop
            .as_ref()
            .and_then(|loops| loops.nearest(Some(at)));
        for step in 0.. {
            let Some(position) = inner.filter(|inner| bindings.loops[*inner].start >= start) else {
                break;
            };
            if step == LIMIT {
                return None;
            }
            around = Some(&bindings.loops[position]);
            inner = bindings.outer_loops[position];
        }
        for position in &all[next..] {
            let is_repeated = around
                .is_some_and(|around| around.contains(&binding_of(facts, *position).binding.at));
            if !runs_later && !is_repeated {
                break;
            }
            if found.len() == LIMIT {
                return None;
            }
            found.push(*position);
        }
        Some(found)
    }
}
