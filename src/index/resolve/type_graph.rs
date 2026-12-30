//! The search for a member of a type in the type and in its parent types.
//!
//! A search that goes from a type to its parent, and so on to the end, costs
//! the length of the chain for each reference. Here, the types with one parent
//! are a forest. For each name, a list has the types of the forest that have a
//! member with the name, thus a binary search finds the nearest one above a
//! type. Only a type with two or more parents needs a step of its own.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use super::{is_callable, split_type, Family, Id, Resolver};
use crate::index::model::SymbolKind;
use crate::index::name_path::NamePath;

/// The most results of steps that the search for methods keeps. More results
/// change the time of a search, but not its result.
const MAXIMUM_STEPS: usize = 1 << 20;

/// What a node of the graph stands for.
enum Types {
    One(Id),
    /// The types that one name of a parent type can name, as the class of a
    /// Ruby superclass that many files open.
    Many(Arc<Vec<Id>>),
}

struct Node {
    types: Types,
    /// The nodes of the parent types, each one time, in source order. For
    /// more than one type, the parents of the types without a prepended module.
    parents: Vec<usize>,
    /// The nodes of the Ruby modules that a type prepends. For more than one
    /// type, the types that prepend a module.
    prepends: Vec<usize>,
    /// The parents that are one type without a parent of its own, in the order
    /// of their numbers. Such a parent gives only its own members.
    leaves: Vec<usize>,
    /// The other parents, in source order.
    branches: Vec<usize>,
    /// For more than one type, the number of types that have each parent.
    counts: Vec<usize>,
    /// The search from the node can come to a type that prepends a module.
    /// The result then depends on the order of the search.
    reaches_prepends: bool,
    /// The nodes for more than one type that contain this type.
    lists: Vec<usize>,
    /// The types that have this node as a parent.
    children: Vec<usize>,
    /// The positions of the node and of the nodes below it in the forest.
    first: usize,
    end: usize,
    /// The node at the top of the tree of the node.
    root: usize,
}

impl Node {
    fn new(types: Types) -> Self {
        Self {
            types,
            parents: Vec::new(),
            prepends: Vec::new(),
            leaves: Vec::new(),
            branches: Vec::new(),
            counts: Vec::new(),
            reaches_prepends: false,
            lists: Vec::new(),
            children: Vec::new(),
            first: 0,
            end: 0,
            root: 0,
        }
    }
}

/// The types that have a parent type or a subtype, and the edges between them.
pub(super) struct TypeGraph<'a> {
    nodes: Vec<Node>,
    /// The node of each type. Two types of one file with one path and the same
    /// parents have the same members, and they have one node.
    of_type: HashMap<Id, usize>,
    /// The node of each list of types, by the address of the list. The node
    /// holds the list, thus no other list gets the address.
    of_list: HashMap<usize, usize>,
    /// The nodes of the types whose members have a place.
    at_place: HashMap<Place<'a>, Vec<usize>>,
    /// A Ruby type prepends a module of the repository.
    has_prepends: bool,
}

/// The place of the members of a type.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Place<'a> {
    /// The path of the type in a file.
    Path(usize, NamePath),
    /// The name of the type in a file, for a member without a path.
    Name(usize, &'a str),
    /// The one type that a different file gives for the name.
    Type(Id),
    /// The path of a Ruby type or of a C++ namespace in all files.
    AnyFilePath(NamePath),
    /// The name of a type in all files.
    AnyFile(&'a str),
}

/// The kind of the members that a search looks for.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum MemberKind {
    Callable,
    Field,
}

/// The members with one name, or the constructors.
pub(super) struct Holders<'a> {
    name: &'a str,
    members: HashMap<Place<'a>, Vec<Id>>,
    /// The nearest node at or above each node of the forest that has the
    /// member. An entry has the first position to which it applies, and the
    /// last entry at or before a position is the one for the position.
    nearest: Vec<(usize, Option<usize>)>,
    /// The nodes of the types that have the member, in the order of their numbers.
    types: Vec<usize>,
    /// The nodes of the types that have the member, for each list of types.
    in_lists: HashMap<usize, Vec<usize>>,
}

/// The text of the declared type of a field, and the file that has the text.
type FieldText<'a> = (&'a str, usize);

/// The key of the result of one step of the search for methods: the node, the
/// name, and the number of arguments.
pub(super) type StepKey<'a> = (usize, &'a str, usize);

impl<'a> TypeGraph<'a> {
    fn add_type(&mut self, id: Id) -> usize {
        if let Some(node) = self.of_type.get(&id) {
            return *node;
        }
        self.nodes.push(Node::new(Types::One(id)));
        self.of_type.insert(id, self.nodes.len() - 1);
        self.nodes.len() - 1
    }

    /// The node of the types that one name gives.
    fn add_list(&mut self, types: &Arc<Vec<Id>>, first_twin: &HashMap<Id, Id>) -> Option<usize> {
        let twin = |id: &Id| first_twin.get(id).copied().unwrap_or(*id);
        match types.as_slice() {
            [] => return None,
            [only] => return Some(self.add_type(twin(only))),
            _ => {}
        }
        let address = Arc::as_ptr(types) as usize;
        if let Some(node) = self.of_list.get(&address) {
            return Some(*node);
        }
        self.nodes.push(Node::new(Types::Many(Arc::clone(types))));
        let list = self.nodes.len() - 1;
        self.of_list.insert(address, list);
        let mut seen = HashSet::new();
        for id in types.iter() {
            let node = self.add_type(twin(id));
            if seen.insert(node) {
                self.nodes[node].lists.push(list);
            }
        }
        Some(list)
    }

    /// The nodes of the lists, each one time.
    fn add_lists(&mut self, lists: &[Arc<Vec<Id>>], first_twin: &HashMap<Id, Id>) -> Vec<usize> {
        let mut seen = HashSet::new();
        lists
            .iter()
            .filter_map(|types| self.add_list(types, first_twin))
            .filter(|node| seen.insert(*node))
            .collect()
    }

    /// Gives each node for more than one type the parents of its types.
    fn join_lists(&mut self) {
        let mut joined: HashMap<usize, HashMap<usize, usize>> = HashMap::new();
        for node in 0..self.nodes.len() {
            for list in self.nodes[node].lists.clone() {
                if !self.nodes[node].prepends.is_empty() {
                    self.nodes[list].prepends.push(node);
                    continue;
                }
                for parent in self.nodes[node].parents.clone() {
                    let position = *joined
                        .entry(list)
                        .or_default()
                        .entry(parent)
                        .or_insert_with(|| {
                            self.nodes[list].parents.push(parent);
                            self.nodes[list].counts.push(0);
                            self.nodes[list].parents.len() - 1
                        });
                    self.nodes[list].counts[position] += 1;
                }
            }
        }
    }

    /// Marks each node from which the search can come to a prepended module.
    fn mark_prepends(&mut self) {
        let mut before: Vec<Vec<usize>> = vec![Vec::new(); self.nodes.len()];
        for (node, of) in self.nodes.iter().enumerate() {
            for next in of.parents.iter().chain(&of.prepends) {
                before[*next].push(node);
            }
            before[node].extend(&of.lists);
        }
        let mut pending: Vec<usize> = (0..self.nodes.len())
            .filter(|node| !self.nodes[*node].prepends.is_empty())
            .collect();
        while let Some(node) = pending.pop() {
            if !std::mem::replace(&mut self.nodes[node].reaches_prepends, true) {
                pending.extend(&before[node]);
            }
        }
    }

    /// Splits the parents of each node into the leaves and the other ones.
    fn split_parents(&mut self) {
        let is_leaf: Vec<bool> = self
            .nodes
            .iter()
            .map(|node| {
                let is_type = matches!(node.types, Types::One(_));
                is_type && node.parents.is_empty() && node.prepends.is_empty()
            })
            .collect();
        for node in &mut self.nodes {
            let parents = node.parents.iter().copied();
            (node.leaves, node.branches) = parents.partition(|parent| is_leaf[*parent]);
            node.leaves.sort_unstable();
        }
    }

    /// The parents of a type to which the search for a member goes, the last
    /// one first. A leaf that does not have the member gives no result. Thus a
    /// type with many parents does not cost all of them for each name.
    fn next_parents(&self, node: usize, holders: &Holders<'_>) -> Vec<usize> {
        let of = &self.nodes[node];
        if self.has_prepends || holders.types.len() >= of.leaves.len() {
            return of.parents.iter().rev().copied().collect();
        }
        let has_member = |node: &&usize| of.leaves.binary_search(node).is_ok();
        let leaves = holders.types.iter().filter(has_member);
        leaves.chain(&of.branches).rev().copied().collect()
    }

    /// Puts the nodes with exactly one parent below that parent, and gives
    /// each node its position in the walk of the forest.
    fn number(&mut self) {
        let mut above: Vec<Option<usize>> = self
            .nodes
            .iter()
            .map(|node| match node.parents.as_slice() {
                [only] if node.prepends.is_empty() => Some(*only),
                _ => None,
            })
            .collect();
        // One type of each cycle of parents has no place below its parent.
        let mut walk = vec![usize::MAX; above.len()];
        for start in 0..above.len() {
            let mut current = start;
            while walk[current] == usize::MAX {
                walk[current] = start;
                match above[current] {
                    Some(next) if walk[next] == start => above[current] = None,
                    Some(next) => current = next,
                    None => break,
                }
            }
        }
        let mut below: Vec<Vec<usize>> = vec![Vec::new(); above.len()];
        for (node, parent) in above.iter().enumerate() {
            if let Some(parent) = parent {
                below[*parent].push(node);
            }
        }
        let mut position = 0;
        for (root, _) in above
            .iter()
            .enumerate()
            .filter(|(_, above)| above.is_none())
        {
            let mut pending = vec![(root, false)];
            while let Some((node, done)) = pending.pop() {
                if done {
                    self.nodes[node].end = position;
                    continue;
                }
                self.nodes[node].first = position;
                self.nodes[node].root = root;
                position += 1;
                pending.push((node, true));
                pending.extend(below[node].iter().map(|child| (*child, false)));
            }
        }
    }

    /// The nearest node at or above `node` in the forest that has the member,
    /// or the top of the tree.
    fn stop(&self, node: usize, holders: &Holders<'_>) -> usize {
        let first = self.nodes[node].first;
        let after = holders.nearest.partition_point(|(from, _)| *from <= first);
        after
            .checked_sub(1)
            .and_then(|entry| holders.nearest[entry].1)
            .unwrap_or(self.nodes[node].root)
    }

    /// Whether a search that goes from `from` up to `node` did not do this
    /// before. When the search goes to each type of a list in order, it can
    /// come to the list again from one of its types, and it then reads the
    /// types that follow. Such a list is in `seen` only after its end.
    fn enter(&self, from: usize, node: usize, in_order: bool, seen: &mut HashSet<usize>) -> bool {
        if from != node && !self.is_list(from) && !seen.insert(from) {
            return false;
        }
        match in_order {
            true => !seen.contains(&node),
            false => seen.insert(node),
        }
    }

    /// The search for methods goes to each type of the list in order.
    fn is_expanded(&self, node: usize) -> bool {
        self.nodes[node].reaches_prepends && self.is_list(node)
    }

    fn is_list(&self, node: usize) -> bool {
        matches!(self.nodes[node].types, Types::Many(_))
    }

    fn id(&self, node: usize) -> Option<Id> {
        match &self.nodes[node].types {
            Types::One(id) => Some(*id),
            Types::Many(_) => None,
        }
    }
}

impl<'a> Resolver<'a> {
    pub(super) fn type_graph(&self) -> &TypeGraph<'a> {
        self.type_graph.get_or_init(|| self.build_type_graph())
    }

    fn build_type_graph(&self) -> TypeGraph<'a> {
        let mut graph = TypeGraph {
            nodes: Vec::new(),
            of_type: HashMap::new(),
            of_list: HashMap::new(),
            at_place: HashMap::new(),
            has_prepends: false,
        };
        let first_twin = self.first_twins();
        for (file, facts) in self.files.iter().enumerate() {
            for (position, symbol) in facts.symbols.iter().enumerate() {
                let id = (file, position);
                if first_twin.contains_key(&id) {
                    continue;
                }
                let prepends = self.prepended_types(id);
                // A different part of a C# partial type can name the parents.
                let has_parents = !symbol.supertypes.is_empty()
                    || self.partials().parts.contains_key(&id)
                    || self.rust_traits().contains_key(&id);
                if !has_parents && prepends.is_empty() {
                    continue;
                }
                let parents = graph.add_lists(&self.parent_types(id), &first_twin);
                let prepends = graph.add_lists(&prepends, &first_twin);
                if parents.is_empty() && prepends.is_empty() {
                    continue;
                }
                let node = graph.add_type(id);
                for parent in &parents {
                    graph.nodes[*parent].children.push(node);
                }
                graph.has_prepends |= !prepends.is_empty();
                graph.nodes[node].parents = parents;
                graph.nodes[node].prepends = prepends;
            }
        }
        for (twin, first) in &first_twin {
            if let Some(node) = graph.of_type.get(first).copied() {
                graph.of_type.insert(*twin, node);
            }
        }
        graph.join_lists();
        graph.split_parents();
        if graph.has_prepends {
            graph.mark_prepends();
        }
        graph.number();
        for node in 0..graph.nodes.len() {
            let Some(id) = graph.id(node) else {
                continue;
            };
            for place in self.member_places(id) {
                graph.at_place.entry(place).or_default().push(node);
            }
        }
        graph
    }

    /// The types that are not the first one of their file with the same path,
    /// kind of type, and parent types, and that first type. These types have
    /// the same members. A type that prepends a module is always its own.
    fn first_twins(&self) -> HashMap<Id, Id> {
        let partials = self.partials();
        // The parts of a C# partial type have the same members.
        let mut first_twin: HashMap<Id, Id> = partials
            .first
            .iter()
            .filter(|(part, first)| part != first)
            .map(|(part, first)| (*part, *first))
            .collect();
        for (file, facts) in self.files.iter().enumerate() {
            let mut first = HashMap::new();
            for (position, symbol) in facts.symbols.iter().enumerate() {
                let link = &facts.link_facts[position];
                let id = (file, position);
                if !self.is_type(id)
                    || !link.prepends.is_empty()
                    || partials.first.contains_key(&id)
                {
                    continue;
                }
                let key = (
                    self.member_path((file, position)),
                    symbol.kind == SymbolKind::Module,
                    &symbol.supertypes,
                    link.bases.is_empty(),
                );
                let first = *first.entry(key).or_insert(position);
                if first != position {
                    first_twin.insert((file, position), (file, first));
                }
            }
        }
        first_twin
    }

    /// The places that the members of a type have. A Ruby module and a C++
    /// namespace have the members of each file that opens them, and a module of
    /// a different language has the members of each module with its name.
    fn member_places(&self, owner: Id) -> Vec<Place<'a>> {
        let name = self.symbol(owner).name.as_str();
        let ruby = self.family(owner.0) == Family::Ruby;
        let module = self.symbol(owner).kind == SymbolKind::Module;
        let path = self.member_path(owner);
        if module && self.family(owner.0) == Family::C {
            return vec![Place::AnyFilePath(path)];
        }
        if module && !ruby {
            return vec![Place::AnyFile(name)];
        }
        let mut places = vec![
            Place::Path(owner.0, path.clone()),
            Place::Name(owner.0, name),
            Place::Type(owner),
        ];
        if module {
            places.push(Place::AnyFilePath(path));
        }
        // The members of the other parts of a C# partial type.
        places.extend(self.partials().first.get(&owner).copied().map(Place::Type));
        places
    }

    /// The first part of the C# partial type that contains a member.
    fn partial_owner(&self, member: Id) -> Option<Id> {
        let owner = (member.0, self.facts(member).parent?);
        self.partials().first.get(&owner).copied()
    }

    /// The members `name` of the types of `family`. `None` when no type has one.
    pub(super) fn holders(
        &self,
        family: Family,
        kind: MemberKind,
        name: &str,
    ) -> Option<Arc<Holders<'a>>> {
        let name = *self.by_name.get_key_value(name)?.0;
        let key = (family, kind, name);
        if let Some(found) = self.holders_cache.read().get(&key) {
            return found.clone();
        }
        let members = self.members_by_place(family, kind, name);
        let found = (!members.is_empty()).then(|| {
            let graph = self.type_graph();
            let stops = members
                .keys()
                .filter_map(|place| graph.at_place.get(place))
                .flatten()
                .copied()
                .collect();
            Arc::new(self.holders_of(name, members, stops))
        });
        super::kept(&self.holders_cache, key, found)
    }

    /// The members `name` by the places of the types that have them. Two types
    /// can have one name. A member in the same file belongs to a type when its
    /// path is the path of the type. A member in a different file belongs to a
    /// type only when that file gives this type for the name.
    fn members_by_place(
        &self,
        family: Family,
        kind: MemberKind,
        name: &'a str,
    ) -> HashMap<Place<'a>, Vec<Id>> {
        let mut members: HashMap<Place<'a>, Vec<Id>> = HashMap::new();
        for id in self.by_name[name].iter().copied() {
            let symbol = self.symbol(id);
            let of_kind = match kind {
                MemberKind::Callable => is_callable(symbol),
                MemberKind::Field => symbol.kind == SymbolKind::Field,
            };
            let Some(container) = symbol.container.as_deref().filter(|_| of_kind) else {
                continue;
            };
            // `T` of `impl<T> Trait for T` is not the type `T`.
            if self.family(id.0) != family || self.facts(id).blanket_implementation {
                continue;
            }
            let mut add = |place: Place<'a>| members.entry(place).or_default().push(id);
            let path = &self.facts(id).container_path;
            if path.last() == Some(container) {
                add(Place::Path(id.0, path.clone()));
                let by_path = matches!(family, Family::Ruby | Family::C);
                if by_path && kind == MemberKind::Callable {
                    add(Place::AnyFilePath(path.clone()));
                }
            }
            if let Some(owner) = self.partial_owner(id) {
                add(Place::Type(owner));
            }
            if kind == MemberKind::Callable {
                if path.is_empty() {
                    add(Place::Name(id.0, container));
                }
                let by_name = !matches!(family, Family::Ruby | Family::C);
                if by_name && self.module_names.contains(&(family, container)) {
                    add(Place::AnyFile(container));
                }
            }
            let types = self.types(container, None, id.0);
            // Two C++ namespaces can have a type with one name. The path of
            // the member tells which type has the member.
            let mut owners = types.iter().copied().filter(|owner| {
                family != Family::C || !self.is_cpp_type(path) || self.member_path(*owner) == *path
            });
            if let (Some(owner), None) = (owners.next(), owners.next()) {
                if owner.0 != id.0 {
                    add(Place::Type(owner));
                }
            }
        }
        members
    }

    /// Finds the nearest type with a member for each part of the forest.
    /// `stops` has the nodes of the types with a member.
    fn holders_of(
        &self,
        name: &'a str,
        members: HashMap<Place<'a>, Vec<Id>>,
        mut stops: Vec<usize>,
    ) -> Holders<'a> {
        let graph = self.type_graph();
        stops.sort_unstable();
        stops.dedup();
        let types = stops.clone();
        let mut in_lists: HashMap<usize, Vec<usize>> = HashMap::new();
        for node in &stops {
            for list in &graph.nodes[*node].lists {
                in_lists.entry(*list).or_default().push(*node);
            }
        }
        stops.extend(in_lists.keys());
        stops.sort_unstable_by_key(|node| graph.nodes[*node].first);
        let mut nearest: Vec<(usize, Option<usize>)> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        let close = |open: &mut Vec<usize>, nearest: &mut Vec<_>, before: usize| {
            while let Some(node) = open.last().copied() {
                let end = graph.nodes[node].end;
                if end > before {
                    break;
                }
                open.pop();
                nearest.push((end, open.last().copied()));
            }
        };
        for node in stops {
            let first = graph.nodes[node].first;
            close(&mut open, &mut nearest, first);
            nearest.push((first, Some(node)));
            open.push(node);
        }
        close(&mut open, &mut nearest, usize::MAX);
        Holders {
            name,
            members,
            nearest,
            types,
            in_lists,
        }
    }

    /// The members that a type has itself, in the order of the files.
    fn own(&self, holders: &Holders<'a>, owner: Id) -> Vec<Id> {
        let mut found: Vec<Id> = self
            .member_places(owner)
            .iter()
            .filter_map(|place| holders.members.get(place))
            .flatten()
            .copied()
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// The callable members `name` of a type. The search goes to the parent
    /// types when the type has no such member. A Ruby `prepend` puts a module
    /// before the class in the search. The search keeps its own stack, so a
    /// chain of parent types does not overflow the stack of the thread.
    pub(super) fn members(&self, owner: Id, name: &str, arity: usize) -> Vec<Id> {
        let family = self.family(owner.0);
        let Some(holders) = self.holders(family, MemberKind::Callable, name) else {
            return Vec::new();
        };
        let graph = self.type_graph();
        let start = graph.of_type.get(&owner).copied();
        let prepends = start.is_some_and(|start| !graph.nodes[start].prepends.is_empty());
        let own = self.preferred(self.own(&holders, owner), arity);
        let start = match start {
            Some(start) if own.is_empty() || prepends => start,
            _ => return own,
        };
        let mut found = self.inherited_members(&holders, start, arity);
        found.sort_unstable();
        found.dedup();
        // A TypeScript method of a parent class implements the method of an
        // interface that the class names. The method of the interface has no
        // body.
        let has_body = |id: &Id| self.symbol(*id).body_range.is_some();
        if family == Family::Ecma && found.iter().any(has_body) {
            found.retain(has_body);
        }
        found
    }

    /// The functions `name` of the C++ namespace with the full path `path`, in
    /// each file.
    pub(super) fn functions_of_namespace(&self, path: &NamePath, name: &str) -> Vec<Id> {
        let holders = self.holders(Family::C, MemberKind::Callable, name);
        let place = Place::AnyFilePath(path.clone());
        holders
            .and_then(|holders| holders.members.get(&place).cloned())
            .unwrap_or_default()
    }

    /// The search of `members` from the node `start`.
    fn inherited_members(&self, holders: &Holders<'a>, start: usize, arity: usize) -> Vec<Id> {
        struct Step {
            node: usize,
            /// The nodes that the search enters next, the last one first.
            next: Vec<usize>,
            found: Vec<Id>,
            in_prepends: bool,
        }
        let graph = self.type_graph();
        let is_php = graph.id(start).map(|id| self.family(id.0)) == Some(Family::Php);
        // The place of a prepended module in the search depends on the types
        // that the search saw before it. Without one, the result of a step
        // depends only on its node, and a later search reads it.
        let mut keeps = !graph.has_prepends;
        let mut seen: HashSet<usize> = HashSet::new();
        let mut steps: Vec<Step> = Vec::new();
        let mut entering = Some(start);
        let mut returned: Vec<Id> = Vec::new();
        loop {
            if let Some(from) = entering.take() {
                let node = graph.stop(from, holders);
                let in_order = graph.is_expanded(node);
                let key = (node, holders.name, arity);
                let kept = match keeps {
                    true => self.steps_cache.read().get(&key).cloned(),
                    false => None,
                };
                if let Some(kept) = kept {
                    returned.extend(kept.iter());
                } else if graph.has_prepends && !graph.enter(from, node, in_order, &mut seen) {
                    // The search entered the type before.
                } else if !graph.is_list(node) && !graph.nodes[node].prepends.is_empty() {
                    steps.push(Step {
                        node,
                        next: graph.nodes[node].prepends.iter().rev().copied().collect(),
                        found: Vec::new(),
                        in_prepends: true,
                    });
                } else {
                    let (found, next) = self.step(holders, arity, node, &mut seen);
                    if next.is_empty() {
                        returned.extend(found);
                    } else if graph.has_prepends || seen.insert(node) {
                        steps.push(Step {
                            node,
                            next,
                            found,
                            in_prepends: false,
                        });
                    } else {
                        // The node is on the current path of the search, as in
                        // a cycle, or the store of the results is full.
                        keeps = false;
                    }
                }
            }
            let Some(step) = steps.last_mut() else {
                return returned;
            };
            step.found.append(&mut returned);
            if is_php && !step.found.is_empty() {
                self.keep_traits(&mut step.next, step.node);
            }
            if let Some(next) = step.next.pop() {
                entering = Some(next);
                continue;
            }
            if step.in_prepends && step.found.is_empty() {
                step.in_prepends = false;
                (step.found, step.next) = self.step(holders, arity, step.node, &mut seen);
                continue;
            }
            returned = std::mem::take(&mut step.found);
            let node = step.node;
            steps.pop();
            if graph.is_list(node) {
                seen.insert(node);
            }
            if keeps {
                returned.sort_unstable();
                returned.dedup();
                let mut kept = self.steps_cache.write();
                if kept.len() < MAXIMUM_STEPS {
                    let key = (node, holders.name, arity);
                    kept.insert(key, Arc::from(returned.as_slice()));
                }
            }
        }
    }

    /// Removes the other parent types of a PHP type from `next` when the
    /// traits of the type have the method. A method of a trait hides the
    /// method of the base class.
    fn keep_traits(&self, next: &mut Vec<usize>, node: usize) {
        let graph = self.type_graph();
        let is_trait = |node: &usize| {
            let of_type = |id: &Id| self.symbol(*id).kind == SymbolKind::Trait;
            match &graph.nodes[*node].types {
                Types::One(id) => of_type(id),
                Types::Many(types) => types.iter().all(of_type),
            }
        };
        let parents = &graph.nodes[node].parents;
        let others = parents.iter().filter(|parent| !is_trait(parent)).count();
        if others < parents.len() && next.len() >= others {
            next.retain(is_trait);
        }
    }

    /// The members that the types of a node have themselves, and the nodes
    /// where the search continues, the last one first.
    fn step(
        &self,
        holders: &Holders<'a>,
        arity: usize,
        node: usize,
        seen: &mut HashSet<usize>,
    ) -> (Vec<Id>, Vec<usize>) {
        let graph = self.type_graph();
        let of = &graph.nodes[node];
        if let Some(id) = graph.id(node) {
            let own = self.preferred(self.own(holders, id), arity);
            let next = match own.is_empty() {
                // The search in PHP counts the parents that it did not read.
                true if self.family(id.0) == Family::Php => {
                    of.parents.iter().rev().copied().collect()
                }
                true => graph.next_parents(node, holders),
                false => Vec::new(),
            };
            return (own, next);
        }
        if let (Types::Many(types), true) = (&of.types, graph.is_expanded(node)) {
            let nodes = types.iter().filter_map(|id| graph.of_type.get(id).copied());
            return (Vec::new(), nodes.rev().collect());
        }
        // The search does not go to the parent types of a type that has the
        // member. The other types can have the same parent.
        let mut found = Vec::new();
        let mut stopped: HashMap<usize, usize> = HashMap::new();
        for holder in holders.in_lists.get(&node).into_iter().flatten() {
            for parent in &graph.nodes[*holder].parents {
                *stopped.entry(*parent).or_default() += 1;
            }
            if let Some(id) = graph.id(*holder) {
                if !graph.has_prepends || seen.insert(*holder) {
                    found.extend(self.preferred(self.own(holders, id), arity));
                }
            }
        }
        let parents = of.parents.iter().zip(&of.counts);
        let next = parents
            .rev()
            .filter(|(parent, count)| stopped.get(parent) != Some(*count))
            .map(|(parent, _)| *parent)
            .collect();
        (found, next)
    }

    /// The text of the declared type of the field `name` of a type, and the
    /// file that has the text. The search goes to the parent types when the
    /// type has no such field, and exactly one parent type must give a text.
    pub(super) fn field_text(&self, owner: Id, name: &str) -> Option<FieldText<'a>> {
        struct Step<'a> {
            /// The step gives each text that it finds: it is a list, and the
            /// search came from the type that names it. In each other step, a
            /// type must find exactly one text.
            gives_each: bool,
            node: usize,
            /// The nodes that the search enters next, the last one first. For
            /// a type of a list, the type itself, which can be a twin.
            next: Vec<(usize, Option<Id>)>,
            found: Vec<FieldText<'a>>,
        }
        let holders = self.holders(self.family(owner.0), MemberKind::Field, name)?;
        let graph = self.type_graph();
        let Some(start) = graph.of_type.get(&owner).copied() else {
            return self.own_field_text(&holders, owner)?;
        };
        let mut seen: HashSet<usize> = HashSet::new();
        // Each type that declares the field gives its text one time. Two types
        // with the same fields give two texts.
        let mut declared: HashSet<Id> = HashSet::new();
        let mut steps: Vec<Step<'a>> = Vec::new();
        let mut entering = Some((start, Some(owner)));
        let mut returned: Vec<FieldText<'a>> = Vec::new();
        loop {
            if let Some((from, id)) = entering.take() {
                let node = graph.stop(from, &holders);
                let own = graph.id(node).and_then(|first| {
                    let own = self.own_field_text(&holders, first)?;
                    Some((id.filter(|_| node == from).unwrap_or(first), own))
                });
                if let Some((id, own)) = own {
                    // The parts of a C# partial type are one type.
                    let type_of = self.partials().first.get(&id).copied().unwrap_or(id);
                    returned.extend(own.filter(|_| declared.insert(type_of)));
                } else if graph.enter(from, node, graph.is_list(node), &mut seen) {
                    let next = match &graph.nodes[node].types {
                        Types::One(_) => {
                            let parents = graph.next_parents(node, &holders).into_iter();
                            parents.map(|parent| (parent, None)).collect()
                        }
                        Types::Many(types) => types
                            .iter()
                            .rev()
                            .filter_map(|id| Some((*graph.of_type.get(id)?, Some(*id))))
                            .collect(),
                    };
                    steps.push(Step {
                        // Between two different nodes of the forest, the
                        // search goes through a type.
                        gives_each: graph.is_list(node) && node == from,
                        node,
                        next,
                        found: Vec::new(),
                    });
                }
            }
            let Some(step) = steps.last_mut() else {
                return returned.pop();
            };
            step.found.append(&mut returned);
            if let Some(next) = step.next.pop() {
                entering = Some(next);
                continue;
            }
            if let Some(step) = steps.pop() {
                seen.insert(step.node);
                if step.gives_each || step.found.len() == 1 {
                    returned = step.found;
                }
            }
        }
    }

    /// The text of the type of a field that the type itself declares. Two or
    /// more assignments can give one field. They must agree on the type. The
    /// outer `None` means that the type does not declare the field.
    fn own_field_text(&self, holders: &Holders<'a>, owner: Id) -> Option<Option<FieldText<'a>>> {
        let declared: BTreeSet<FieldText<'a>> = self
            .own(holders, owner)
            .into_iter()
            .map(|id| (self.field_type(id).unwrap_or(""), id.0))
            .collect();
        let (first, last) = (declared.first()?, declared.last()?);
        let agree = first.0 == last.0 && !first.0.is_empty();
        Some(agree.then_some(*first))
    }

    /// The text of the declared type of a field. A type parameter that has the
    /// name of a type of the repository gives a text without a name. So does a
    /// list of such values, when the list itself is not a type of the repository.
    fn field_type(&self, field: Id) -> Option<&'a str> {
        let declared = self.facts(field).return_type.as_deref()?;
        let at = self.symbol(field).range.start_byte;
        let is_type = |name: String| !self.types_named(&name, field.0).is_empty();
        let hides = |element| {
            let parameter = self.type_parameter(declared, field.0, at, element);
            parameter.is_some_and(is_type)
        };
        let hidden = hides(false) || (hides(true) && !is_type(split_type(declared).1));
        Some(if hidden { "?" } else { declared })
    }

    /// The constructors of each family.
    fn constructor_holders(&self, family: Family) -> Option<&Holders<'a>> {
        self.constructors
            .get_or_init(|| self.constructors_of_families())
            .get(&family)
    }

    /// A Ruby class that many files open is one class, thus it has the
    /// constructors of each file. In the other languages, a constructor in a
    /// different file names its type, as the C++ `Shape::Shape` does.
    fn constructors_of_families(&self) -> HashMap<Family, Holders<'a>> {
        let mut members: HashMap<Family, HashMap<Place<'a>, Vec<Id>>> = HashMap::new();
        for (file, facts) in self.files.iter().enumerate() {
            let family = self.family(file);
            for (position, symbol) in facts.symbols.iter().enumerate() {
                let (SymbolKind::Constructor, Some(container)) =
                    (symbol.kind, symbol.container.as_deref())
                else {
                    continue;
                };
                let members = members.entry(family).or_default();
                let mut add = |place| members.entry(place).or_default().push((file, position));
                let path = &facts.link_facts[position].container_path;
                let has_path = path.last() == Some(container);
                if family == Family::Ruby {
                    if has_path && symbol.name == "initialize" {
                        add(Place::AnyFilePath(path.clone()));
                    }
                    continue;
                }
                if has_path {
                    add(Place::Path(file, path.clone()));
                } else if path.is_empty() {
                    add(Place::Name(file, container));
                }
                if let Some(owner) = self.partial_owner((file, position)) {
                    add(Place::Type(owner));
                }
                if symbol.receiver_type.is_some() && symbol.name == container {
                    add(Place::AnyFile(container));
                }
            }
        }
        let graph = self.type_graph();
        members
            .into_iter()
            .map(|(family, members)| {
                let has_constructor = |id: Id| {
                    self.family(id.0) == family && !self.constructors_at(&members, id).is_empty()
                };
                let stops = (0..graph.nodes.len())
                    .filter(|node| graph.id(*node).is_some_and(has_constructor))
                    .collect();
                (family, self.holders_of("", members, stops))
            })
            .collect()
    }

    /// The constructors of a type in a table of places.
    fn constructors_at(&self, members: &HashMap<Place<'a>, Vec<Id>>, owner: Id) -> Vec<Id> {
        let name = self.symbol(owner).name.as_str();
        let at = |place: Place<'a>| members.get(&place).into_iter().flatten().copied();
        let path = self.member_path(owner);
        if self.family(owner.0) == Family::Ruby {
            let mut found: Vec<Id> = at(Place::AnyFilePath(path)).collect();
            // Two programs of a repository can define one class each with the
            // same name, thus the `initialize` of the file of the class comes
            // first.
            if found.iter().any(|id| id.0 == owner.0) {
                found.retain(|id| id.0 == owner.0);
            }
            return found;
        }
        if let Some(first) = self.partials().first.get(&owner) {
            return at(Place::Type(*first)).collect();
        }
        // Two C++ namespaces can have a type with one name.
        let of_type = |id: &Id| {
            let container = &self.facts(*id).container_path;
            self.family(owner.0) != Family::C || *container == path || !self.is_cpp_type(container)
        };
        let outside = at(Place::AnyFile(name)).filter(|id| id.0 != owner.0);
        at(Place::Path(owner.0, path.clone()))
            .chain(at(Place::Name(owner.0, name)))
            .chain(outside.filter(of_type))
            .collect()
    }

    /// The constructors that a type has itself.
    pub(super) fn own_constructors(&self, owner: Id, arity: usize) -> Vec<Id> {
        let found = self
            .constructor_holders(self.family(owner.0))
            .map(|holders| self.constructors_at(&holders.members, owner));
        self.preferred(found.unwrap_or_default(), arity)
    }

    /// The constructors of a type or of its nearest parent type that has one.
    /// A type without a constructor is its own constructor.
    pub(super) fn constructors(&self, owner: Id, arity: usize) -> Vec<Id> {
        let own = self.own_constructors(owner, arity);
        if !own.is_empty() {
            return own;
        }
        let graph = self.type_graph();
        let holders = self.constructor_holders(self.family(owner.0));
        let start = graph.of_type.get(&owner).copied();
        let (Some(holders), Some(start)) = (holders, start) else {
            return vec![owner];
        };
        let mut seen: HashSet<usize> = HashSet::new();
        let mut level = vec![start];
        while !level.is_empty() {
            if let [only] = level.as_mut_slice() {
                *only = graph.stop(*only, holders);
            }
            let found: Vec<Id> = level
                .iter()
                .flat_map(|node| match graph.is_list(*node) {
                    true => holders.in_lists.get(node).map_or(&[][..], Vec::as_slice),
                    false => std::slice::from_ref(node),
                })
                .filter_map(|node| graph.id(*node))
                .flat_map(|owner| self.own_constructors(owner, arity))
                .collect();
            if !found.is_empty() {
                return found;
            }
            // A type of a list that prepends a module has parents of its own.
            let types = |node: usize| {
                let of_list = graph.is_list(node).then(|| &graph.nodes[node].prepends);
                std::iter::once(node).chain(of_list.into_iter().flatten().copied())
            };
            level = level
                .iter()
                .flat_map(|node| types(*node))
                .flat_map(|node| graph.nodes[node].parents.iter().copied())
                .filter(|parent| seen.insert(*parent))
                .collect();
        }
        vec![owner]
    }

    /// The types that have the type `start` as a parent, and their subtypes.
    pub(super) fn subtypes(&self, start: Id) -> BTreeSet<Id> {
        let graph = self.type_graph();
        let mut found = BTreeSet::new();
        let mut seen: HashSet<usize> = HashSet::new();
        let mut pending: Vec<usize> = graph.of_type.get(&start).copied().into_iter().collect();
        while let Some(node) = pending.pop() {
            let lists = graph.nodes[node].lists.iter().copied();
            for parent in std::iter::once(node).chain(lists) {
                if graph.is_list(parent) && !seen.insert(parent) {
                    continue;
                }
                for child in &graph.nodes[parent].children {
                    if graph.id(*child).is_some_and(|child| found.insert(child)) {
                        pending.push(*child);
                    }
                }
            }
        }
        found
    }

    /// The paths of the parent types and of the direct subtypes of `types`,
    /// each path one time.
    pub(super) fn adjacent_paths(&self, types: &[Id]) -> (Vec<NamePath>, Vec<NamePath>) {
        let graph = self.type_graph();
        let mut nodes = HashSet::new();
        let nodes: Vec<usize> = types
            .iter()
            .filter_map(|id| graph.of_type.get(id).copied())
            .filter(|node| nodes.insert(*node))
            .collect();
        let paths = |nodes: Vec<usize>| -> Vec<NamePath> {
            let (mut seen, mut listed) = (HashSet::new(), HashSet::new());
            nodes
                .into_iter()
                .filter(|node| seen.insert(*node))
                .flat_map(|node| match &graph.nodes[node].types {
                    Types::One(id) => std::slice::from_ref(id),
                    Types::Many(types) => types.as_slice(),
                })
                .map(|id| self.member_path(*id))
                .filter(|path| listed.insert(path.clone()))
                .collect()
        };
        let parents = nodes.iter().flat_map(|node| &graph.nodes[*node].parents);
        let parents = paths(parents.copied().collect());
        let mut as_parent = HashSet::new();
        let children = nodes
            .iter()
            .flat_map(|node| std::iter::once(node).chain(&graph.nodes[*node].lists))
            .filter(|node| as_parent.insert(**node))
            .flat_map(|node| graph.nodes[*node].children.iter().copied())
            .collect();
        (parents, paths(children))
    }
}
