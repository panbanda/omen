//! Router registrations of Go web frameworks.
//!
//! The walk models the registrations of a valid program. It does not model a
//! framework panic. A program that panics at start, as a chi `Use` after a route
//! does in some versions, is out of scope.
//!
//! The walk reads the body of each function one time, at its declaration. A route
//! call gives its entry at its own place, with the guards that the function knows.
//! A router is a value that a framework constructor makes, or a value that a group,
//! a sub-router, or a typed parameter gives. The walk keeps each router in a scope,
//! in source order. A prefix and a guard come from the router that the receiver of a
//! registration names, never from the name of a variable.
//!
//! A function that makes a router and returns it has a summary when it is pure. A pure
//! function writes no package-level variable, no parameter, and no router that it did
//! not make. The summary has the prefixes and the guards of the returned router. A call
//! of the function gives a new router with these prefixes and guards. The routes that
//! the function registers on its own routers give their entries in the function, with
//! the paths of the function. A call can attach the returned router to a parent, so the
//! paths of these routes can depend on the call. When one call mounts the result on a chi
//! router of the same file, these routes have the path of the mount. When a call anywhere in
//! the repository attaches the result in another way, or when the use of the result is not
//! known, their paths start with `<unresolved>`. A call that serves the result as the root
//! does not attach it. A function that no call in the repository uses keeps its routes. The
//! analysis reads the calls of the repository one time, with the references of the index, and
//! shares the result.
//!
//! When the syntax does not prove a fact, the walk gives no entry. These values have
//! no proof: the result of a function without a summary, a package-level router that a
//! function assigns, and a router that a function receives as a parameter. Thus the
//! routes on these values give no entry.
//!
//! The walk does not recognise these forms, so they give no entry. They are coverage gaps.
//! The first is a route that a caller registers on the result of a factory of another file.
//! The others are an echo group that `Host` makes, a gorilla/mux route that `NewRoute()`
//! builds, and the gin methods `Static`, `StaticFile`, `StaticFileFS`, and `StaticFS`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use tree_sitter::Node;

use super::go_wrappers::unresolved_path;
use super::{
    syntax, Context, Draft, EntryBasis, EntryKind, GuardsUnknownReason, Route, TreeRef, TreeSource,
};
use crate::core::Language;
use crate::index::extract::FileSymbols;
use crate::index::model::{
    ImportBinding, ImportKind, ImportTarget, Reference, Span, Symbol, SymbolKind,
};

/// The methods that `Any` registers. gin v1.11.0 `anyMethods`.
/// The guard text of a middleware argument that is not a name. An entry point with this guard
/// has a guard list that is not complete.
pub(super) const UNREAD_GUARD: &str = "<expression>";

/// The guard text of a middleware that is a function literal. It has no name, so the guard list
/// is not complete.
pub(super) const UNNAMED_FUNCTION_GUARD: &str = "<function literal>";

const GIN_ANY: [&str; 9] = [
    "GET", "POST", "PUT", "PATCH", "HEAD", "OPTIONS", "DELETE", "CONNECT", "TRACE",
];

/// The number of factories that the walk reads one inside the other. A longer chain of factories
/// starts again from its last function. See `Routes::read_callees`.
pub(super) const FACTORY_DEPTH_LIMIT: usize = 1000;

/// The interpreter of the routes is a walk with recursion: `closure` reads a nested function
/// literal, `walk_declared` reads a called factory, and `eval` reads the operand of a call,
/// and each of them calls the others. An explicit stack in place of this recursion changes the
/// order of the effects of the walk, such as the numbers of the routers and the order of the
/// records. Thus these functions keep their recursion, and `on_grown_stack` gives them a new
/// segment of stack on the heap when the stack of the thread is almost full. The interpreter
/// of router types in `go_wrappers` has the same recursion in its `eval`.
pub(super) fn on_grown_stack<T>(work: impl FnOnce() -> T) -> T {
    // The largest use of the stack between two calls of this function, in a debug build, is
    // less than the red zone.
    const RED_ZONE: usize = 64 * 1024;
    const SEGMENT: usize = 1024 * 1024;
    stacker::maybe_grow(RED_ZONE, SEGMENT, work)
}

/// The methods that `Any` registers. echo v4.13.4 `methods`.
pub(super) const ECHO_ANY: [&str; 11] = [
    "CONNECT", "DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PROPFIND", "PUT", "TRACE",
    "REPORT",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Framework {
    Chi,
    Echo,
    Mux,
    Gin,
}

impl Framework {
    pub(super) const ALL: [Self; 4] = [Self::Chi, Self::Echo, Self::Mux, Self::Gin];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Chi => "chi",
            Self::Echo => "echo",
            Self::Mux => "gorilla/mux",
            Self::Gin => "gin",
        }
    }

    /// The package name of the module, which an import without an alias binds.
    pub(super) fn package(self) -> &'static str {
        match self {
            Self::Chi => "chi",
            Self::Echo => "echo",
            Self::Mux => "mux",
            Self::Gin => "gin",
        }
    }

    pub(super) fn owns(self, module: &str) -> bool {
        let base = match self {
            Self::Chi => "github.com/go-chi/chi",
            Self::Echo => "github.com/labstack/echo",
            Self::Mux => "github.com/gorilla/mux",
            Self::Gin => "github.com/gin-gonic/gin",
        };
        module == base
            || module
                .strip_prefix(base)
                .and_then(|rest| rest.strip_prefix("/v"))
                .is_some_and(|digits| {
                    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
                })
    }

    pub(super) fn router_types(self) -> &'static [&'static str] {
        match self {
            Self::Chi => &["Router", "Mux"],
            Self::Echo => &["Echo", "Group"],
            Self::Mux => &["Router"],
            Self::Gin => &["Engine", "RouterGroup", "IRouter", "IRoutes"],
        }
    }

    /// The types that only a root router has. A value of another type can be a group,
    /// a sub-router, or a mounted router, which has a prefix that the type does not give.
    fn is_root_type(self, name: &str) -> bool {
        matches!(
            (self, name),
            (Self::Chi, "Mux") | (Self::Echo, "Echo") | (Self::Gin, "Engine")
        )
    }

    fn handler_kind(self) -> HandlerKind {
        match self {
            Self::Chi | Self::Mux => HandlerKind::Http,
            Self::Echo => HandlerKind::Echo,
            Self::Gin => HandlerKind::Gin,
        }
    }

    /// Adds one part to a joined path, with the rules of `compose`. A joined path is a
    /// persistent list, so a router shares the list of its parent and a route costs the
    /// length of its own part. None means that the library rejects the route.
    fn extend(self, state: &PrefixState, part: &str) -> Option<PrefixState> {
        if part.is_empty() && self != Self::Echo {
            return Some(state.clone());
        }
        let mut top = state.top.clone();
        let mut slash = state.slash;
        match self {
            Self::Chi | Self::Mux => {
                if !part.starts_with('/') {
                    return None;
                }
                while let Some(piece) = top.clone() {
                    let trimmed = piece.text.trim_end_matches('/');
                    if trimmed.len() == piece.text.len() {
                        break;
                    }
                    if trimmed.is_empty() {
                        top = piece.parent.clone();
                    } else {
                        top = Some(Rc::new(Piece {
                            text: trimmed.to_string(),
                            parent: piece.parent.clone(),
                        }));
                        break;
                    }
                }
                top = Some(Rc::new(Piece {
                    text: part.to_string(),
                    parent: top,
                }));
            }
            Self::Echo => {
                if !part.is_empty() {
                    top = Some(Rc::new(Piece {
                        text: part.to_string(),
                        parent: top,
                    }));
                }
            }
            Self::Gin => {
                for segment in part.split('/') {
                    match segment {
                        "" | "." => {}
                        ".." => top = top.and_then(|piece| piece.parent.clone()),
                        _ => {
                            top = Some(Rc::new(Piece {
                                text: segment.to_string(),
                                parent: top,
                            }));
                        }
                    }
                }
                slash = part.ends_with('/');
            }
        }
        Some(PrefixState { top, slash })
    }

    /// Tells if `materialize` gives a path, without the text of the path.
    fn accepts(self, state: &PrefixState) -> bool {
        match self {
            Self::Chi | Self::Mux => {
                let mut current = state.top.as_ref();
                while let Some(piece) = current {
                    if !piece.text.is_empty() {
                        return true;
                    }
                    current = piece.parent.as_ref();
                }
                false
            }
            Self::Echo | Self::Gin => true,
        }
    }

    /// The path that a joined list gives.
    fn materialize(self, state: &PrefixState) -> Option<String> {
        let mut pieces: Vec<&str> = Vec::new();
        let mut current = state.top.as_ref();
        while let Some(piece) = current {
            pieces.push(&piece.text);
            current = piece.parent.as_ref();
        }
        pieces.reverse();
        match self {
            Self::Chi | Self::Mux => {
                let joined = pieces.concat();
                (!joined.is_empty()).then_some(joined)
            }
            Self::Echo => {
                let joined = pieces.concat();
                Some(match joined.as_str() {
                    "" => "/".to_string(),
                    text if text.starts_with('/') => joined,
                    _ => format!("/{joined}"),
                })
            }
            Self::Gin => {
                let mut joined = format!("/{}", pieces.join("/"));
                if state.slash && !joined.ends_with('/') {
                    joined.push('/');
                }
                Some(joined)
            }
        }
    }

    /// The path of a route, from the prefixes of its routers and its own path. The rules
    /// are the rules of each library. None means that the library rejects the route.
    pub(super) fn compose(self, prefixes: &[String], path: &str) -> Option<String> {
        let parts = || prefixes.iter().map(String::as_str).chain([path]);
        match self {
            // chi and gorilla/mux need a leading slash. They trim the slashes at the
            // end of the prefix before they add the path of the sub-router.
            Self::Chi | Self::Mux => {
                let mut joined = String::new();
                for part in parts().filter(|part| !part.is_empty()) {
                    if !part.starts_with('/') {
                        return None;
                    }
                    joined.truncate(joined.trim_end_matches('/').len());
                    joined.push_str(part);
                }
                (!joined.is_empty()).then_some(joined)
            }
            // echo v4 joins with `+`, and its router adds a missing leading slash.
            Self::Echo => {
                let joined: String = parts().collect();
                Some(match joined.as_str() {
                    "" => "/".to_string(),
                    text if text.starts_with('/') => joined,
                    _ => format!("/{joined}"),
                })
            }
            // gin uses `path.Join`, which cleans the result.
            Self::Gin => {
                // `Clean` of a join of two paths is the `Clean` of the joined text. Thus the
                // result needs one pass over the parts. Only the last part that is not empty
                // decides the slash at the end.
                let mut stack: Vec<&str> = Vec::new();
                let mut last: Option<&str> = None;
                for part in parts().filter(|part| !part.is_empty()) {
                    last = Some(part);
                    for segment in part.split('/') {
                        match segment {
                            "" | "." => {}
                            ".." => {
                                stack.pop();
                            }
                            _ => stack.push(segment),
                        }
                    }
                }
                let mut joined = format!("/{}", stack.join("/"));
                if last.is_some_and(|part| part.ends_with('/')) && !joined.ends_with('/') {
                    joined.push('/');
                }
                Some(joined)
            }
        }
    }
}

/// `joinPaths` of gin.
fn gin_join(absolute: &str, relative: &str) -> String {
    if relative.is_empty() {
        return absolute.to_string();
    }
    let text = format!("{absolute}/{relative}");
    let mut parts: Vec<&str> = Vec::new();
    for part in text.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let mut joined = format!("/{}", parts.join("/"));
    if relative.ends_with('/') && !joined.ends_with('/') {
        joined.push('/');
    }
    joined
}

/// The signature that a handler function has, for each family of frameworks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HandlerKind {
    Http,
    Gin,
    Echo,
}

impl HandlerKind {
    const ALL: [Self; 3] = [Self::Http, Self::Gin, Self::Echo];
}

/// The names that the imports of a file give to the packages of the handler types.
struct HandlerNames {
    http: Vec<String>,
    gin: Vec<String>,
    echo: Vec<String>,
}

impl HandlerNames {
    fn new(file: &FileSymbols) -> Self {
        let own = |framework: Framework| {
            package_names(file, |module| framework.owns(module), framework.package())
        };
        Self {
            http: package_names(file, |module| module == "net/http", "http"),
            gin: own(Framework::Gin),
            echo: own(Framework::Echo),
        }
    }

    /// Tells if the parameter list is the parameter list of a handler of the framework:
    /// `(http.ResponseWriter, *http.Request)`, `(*gin.Context)`, or `(echo.Context) error`.
    fn is_handler(&self, signature: &Signature, kind: HandlerKind) -> bool {
        match (kind, signature.parameters.as_slice()) {
            (HandlerKind::Http, [writer, request]) => {
                signature.result.is_empty()
                    && is_qualified(writer, "ResponseWriter", &self.http, false)
                    && is_qualified(request, "Request", &self.http, true)
            }
            (HandlerKind::Gin, [context]) => {
                signature.result.is_empty() && is_qualified(context, "Context", &self.gin, true)
            }
            (HandlerKind::Echo, [context]) => {
                signature.result == "error" && is_qualified(context, "Context", &self.echo, false)
            }
            _ => false,
        }
    }
}

/// The parameter types and the result of a function, as the source writes them.
pub(super) struct Signature {
    pub(super) parameters: Vec<String>,
    pub(super) result: String,
}

/// Splits a text at the commas that are not inside a bracket.
fn split_top_level(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut depth = 0_i32;
    let mut start = 0;
    for (position, character) in text.char_indices() {
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                pieces.push(&text[start..position]);
                start = position + 1;
            }
            _ => {}
        }
    }
    pieces.push(&text[start..]);
    pieces
        .into_iter()
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .collect()
}

/// The position of the first white space that is not inside a bracket.
fn first_space(text: &str) -> Option<usize> {
    let mut depth = 0_i32;
    for (position, character) in text.char_indices() {
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            character if character.is_whitespace() && depth == 0 => return Some(position),
            _ => {}
        }
    }
    None
}

/// The types of the parameter list that opens at `open`, and the text after its end.
fn parse_parameters(text: &str, open: usize) -> Option<(Vec<String>, &str)> {
    let mut depth = 0_i32;
    let mut close = None;
    for (offset, character) in text[open..].char_indices() {
        match character {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let pieces = split_top_level(&text[open + 1..close]);
    let split: Vec<(Option<&str>, &str)> = pieces
        .iter()
        .map(|piece| {
            if piece.starts_with("func(") || piece.starts_with("func ") {
                return (None, *piece);
            }
            match first_space(piece) {
                Some(space) => (Some(&piece[..space]), piece[space..].trim()),
                None => (None, *piece),
            }
        })
        .collect();
    let named = split.iter().any(|(name, _)| name.is_some());
    let mut types = Vec::new();
    let mut following: Option<&str> = None;
    for (name, kind) in split.iter().rev() {
        if name.is_some() {
            following = Some(kind);
            types.push(kind.to_string());
        } else if named {
            types.push(following.unwrap_or(kind).to_string());
        } else {
            types.push(kind.to_string());
        }
    }
    types.reverse();
    Some((types, text[close + 1..].trim().trim_end_matches('{').trim()))
}

/// The parameters and the result of the function that a symbol declares.
pub(super) fn parse_signature(signature: &str, name: &str) -> Option<Signature> {
    let open = signature.find(&format!("{name}("))? + name.len();
    let (parameters, result) = parse_parameters(signature, open)?;
    Some(Signature {
        parameters,
        result: result.to_string(),
    })
}

/// The parameters and the result of a function type, as `func(http.Handler) http.Handler`.
fn parse_function_type(text: &str) -> Option<Signature> {
    let text = text.trim();
    let rest = text.strip_prefix("func")?.trim_start();
    if !rest.starts_with('(') {
        return None;
    }
    let (parameters, result) = parse_parameters(text, text.len() - rest.len())?;
    Some(Signature {
        parameters,
        result: result.to_string(),
    })
}

/// Tells if the file imports the package of a framework. `Routes::new` reads a file only
/// then, so only such a file has factories.
fn imports_a_framework(file: &FileSymbols) -> bool {
    Framework::ALL.into_iter().any(|framework| {
        !package_names(file, |module| framework.owns(module), framework.package()).is_empty()
    })
}

/// The names that the imports of a file give to a package.
pub(super) fn package_names(
    file: &FileSymbols,
    owns: impl Fn(&str) -> bool,
    package: &str,
) -> Vec<String> {
    file.imports
        .iter()
        .filter(|binding| binding.kind == ImportKind::Module)
        .filter(|binding| owns(&binding.module_path))
        .filter_map(|binding| {
            let local = binding.local_name.as_deref()?;
            let default = binding.module_path.rsplit('/').next() == Some(local);
            Some(if default { package } else { local }.to_string())
        })
        .collect()
}

/// Tells if a type is `qualifier.member` with a qualifier of the list.
fn is_qualified(kind: &str, member: &str, qualifiers: &[String], pointer: bool) -> bool {
    let kind = match (kind.strip_prefix('*'), pointer) {
        (Some(rest), true) => rest,
        (None, false) => kind,
        _ => return false,
    };
    kind.split_once('.').is_some_and(|(qualifier, name)| {
        name == member && qualifiers.iter().any(|known| known == qualifier)
    })
}

/// The names that the walk binds, in nested scopes. Scope 0 is the scope of the package.
///
/// A search of each scope for a name costs the depth of the scopes, and nested closures make
/// that quadratic. Thus each name keeps its bindings, the innermost last.
#[derive(Default)]
struct Scopes {
    bindings: HashMap<String, Vec<(usize, Option<usize>)>>,
    /// The names that each open scope binds.
    names: Vec<Vec<String>>,
    /// The scopes from 1 up to this scope are of a caller and out of view, while the walk
    /// reads a declared function. A value of 1 hides nothing.
    hidden_end: usize,
    /// The previous values of `hidden_end`.
    hidden_ends: Vec<usize>,
}

impl Scopes {
    fn new() -> Self {
        Self {
            names: vec![Vec::new()],
            hidden_end: 1,
            ..Self::default()
        }
    }

    fn push(&mut self) {
        self.names.push(Vec::new());
    }

    fn pop(&mut self) {
        let Some(names) = self.names.pop() else {
            return;
        };
        for name in names {
            if let Some(bindings) = self.bindings.get_mut(&name) {
                bindings.pop();
                if bindings.is_empty() {
                    self.bindings.remove(&name);
                }
            }
        }
    }

    fn top(&self) -> usize {
        self.names.len() - 1
    }

    /// Puts the scopes of the caller out of view, and opens a scope above them.
    fn hide_callers(&mut self) {
        self.hidden_ends.push(self.hidden_end);
        self.hidden_end = self.names.len();
        self.push();
    }

    /// Closes the scopes above the scopes of the caller, and puts them back in view.
    fn show_callers(&mut self) {
        while self.names.len() > self.hidden_end {
            self.pop();
        }
        self.hidden_end = self.hidden_ends.pop().unwrap_or(1);
    }

    fn is_visible(&self, scope: usize) -> bool {
        scope == 0 || scope >= self.hidden_end
    }

    /// The innermost binding of the name in view, as the scope and the value. The hidden
    /// scopes are in one run of the bindings, between the binding of the package and the
    /// bindings of the scopes above them.
    fn find(&self, name: &str) -> Option<(usize, Option<usize>)> {
        let bindings = self.bindings.get(name)?;
        let last = *bindings.last()?;
        if self.is_visible(last.0) {
            return Some(last);
        }
        bindings.first().copied().filter(|first| first.0 == 0)
    }

    fn lookup(&self, name: &str) -> Option<Option<usize>> {
        self.find(name).map(|(_, value)| value)
    }

    /// The innermost scope in view that binds the name.
    fn scope_of(&self, name: &str) -> Option<usize> {
        self.find(name).map(|(scope, _)| scope)
    }

    fn insert(&mut self, scope: usize, name: &str, value: Option<usize>) {
        let top = self.top();
        let bindings = self.bindings.entry(name.to_string()).or_default();
        // The binding of the package is the first one, and a different binding in view is the
        // last one.
        let current = if scope == 0 {
            bindings.first_mut()
        } else {
            bindings.last_mut()
        };
        if let Some(binding) = current.filter(|binding| binding.0 == scope) {
            binding.1 = value;
            return;
        }
        // A new binding is in the innermost scope, or in the scope of the package when the name
        // has no other binding. Thus the bindings stay in the order of their scopes.
        debug_assert!(scope == top || bindings.is_empty());
        bindings.push((scope, value));
        self.names[scope].push(name.to_string());
    }
}

#[derive(Clone)]
struct Link {
    parent: usize,
    /// The guards of the parent when the link was made.
    parent_len: usize,
    prefix: String,
    /// The number of records when the link was made. A later route of the parent can replace
    /// the mount.
    at: usize,
    /// The innermost branch of the call that made the link.
    branch: BranchId,
    /// The body of the function or the method of the call that made the link.
    body: Option<BranchId>,
}

/// A step of the walk over the syntax tree.
enum Step<'t> {
    Read(Node<'t>),
    LeaveBlock,
    /// The start of a part of the code that can run or not run.
    EnterBranch((usize, usize)),
    LeaveBranch,
}

/// The prefix that a summary gives to a router. The factories of a chain share its list.
#[derive(Clone)]
struct Base {
    /// None means that the library rejects the prefix.
    state: Option<PrefixState>,
    /// A group or a sub-router gave a prefix.
    given: bool,
}

impl Default for Base {
    fn default() -> Self {
        Self {
            state: Some(PrefixState::default()),
            given: false,
        }
    }
}

impl Base {
    fn extend(&mut self, framework: Framework, part: &str) {
        self.state = self
            .state
            .as_ref()
            .and_then(|state| framework.extend(state, part));
        self.given |= !part.is_empty();
    }
}

#[derive(Clone)]
struct Router {
    framework: Framework,
    /// A group or a sub-router has one link. A mounted router has a link for each mount.
    links: Vec<Link>,
    guards: Vec<String>,
    /// The guards that run before the lookup of the route.
    pre: Vec<String>,
    /// A guard applies to a route that the router registers before the guard.
    retroactive: bool,
    /// The walk does not know the prefix of the router.
    partial: bool,
    /// A chi router that `With` or `Group` made. It shares the tree of its parent.
    inline: bool,
    mountable: bool,
    /// The function body that made the router. Zero is the package.
    owner: usize,
    /// A parameter gave the router. The function that changes it is not pure.
    external: bool,
    /// The prefix of the router in the function that made it, from a summary.
    base: Base,
    /// The router has routes, and omen does not know where the code places it. The entries of its
    /// routes, and of the routers below it, have a path that starts with `<unresolved>`.
    unplaced: bool,
    /// The innermost branch at the place that made the router.
    created_in: BranchId,
    /// The bodies of the functions of the calls that added middleware.
    guard_bodies: GuardBodies,
    /// The place of the middleware that does not run whenever the router exists.
    conditional_place: GuardBodies,
    /// The position of the first guard that a call in another branch added.
    conditional_from: usize,
    /// A call in another branch added a guard that runs before the lookup of the route.
    pre_conditional: bool,
}

#[derive(Clone)]
struct Record {
    router: usize,
    /// The route matches every path that starts with its path, as `PathPrefix` does.
    prefix: bool,
    /// The registration is one that omen cannot read. It can match any request.
    opaque: bool,
    /// The registration is real and has a path that omen reads, but omen omits its entry.
    omitted: bool,
    /// The record stands for a node that `Mount` of chi registers.
    mount: bool,
    /// A matcher that is not a path or a method, as `Headers` of gorilla/mux, can reject a request.
    has_matcher: bool,
    /// The number of guards that the router had at the time of the registration.
    limit: usize,
    range: Span,
    symbol: Option<String>,
    method: String,
    path: String,
    guards: Vec<String>,
    /// A call around the handler can add a guard that omen does not read.
    unread_wrapper: bool,
    /// The innermost branch of the registration.
    branch: BranchId,
    /// The body of the function or the method of the registration, or `None` at the level of the
    /// package.
    body: Option<BranchId>,
}

/// The router that a pure function returns.
#[derive(Clone)]
struct Summary {
    framework: Framework,
    base: Base,
    guards: Vec<String>,
    /// The router is a sub-router that chi gives to the caller without its parent.
    unplaced: bool,
    /// The function adds a guard in a branch that does not run whenever the router exists.
    conditional: bool,
}

struct Lineage {
    base: Base,
    guards: Vec<String>,
}

struct Frame {
    function: bool,
    /// The routers that a return statement can return. Each return statement counts.
    returned: Vec<usize>,
    /// The return statements, and the return statements that have a router.
    returns: usize,
    router_returns: usize,
    /// The names of the named results. A bare return gives their values.
    results: Vec<String>,
    /// A return statement gave a literal that holds the router, not the router.
    wrapped: bool,
    /// The type of the first literal that held a router in a return statement.
    wrapper_type: Option<String>,
    owner: usize,
    pure: bool,
    /// A guard of the function is in a branch that does not run whenever its router exists.
    conditional: bool,
    /// The routers that the function body made.
    created: Vec<usize>,
}

/// The first part of the evaluation of a call.
enum CallStep<'tree> {
    /// The call gives this router, or no router.
    Done(Option<usize>),
    /// The router of the call depends on the router of this operand.
    Operand(Node<'tree>),
}

#[derive(Default)]
pub(super) struct Handler {
    pub symbol: Option<String>,
    pub guards: Vec<String>,
    /// A call around the handler is not a conversion and not a middleware that omen reads. It can
    /// add a guard.
    pub unread_wrapper: bool,
    function_like: bool,
}

impl<'a> Context<'a> {
    /// The names that the imports of the file give to the package of the framework.
    fn go_package_names(&self, framework: Framework) -> Vec<String> {
        package_names(
            self.file,
            |module| framework.owns(module),
            framework.package(),
        )
    }

    /// The calls of the patterns with a final `{name...}` that have siblings at the same prefix
    /// for each number of remaining segments: `{$}` for none, `{name}` for one, and
    /// `{name}/{rest...}` for two or more. A sibling covers a pattern when it has the same method
    /// or no method, and when it runs whenever the pattern runs. The patterns of different
    /// functions do not cover each other, because a call of a function can be in a branch. Together the siblings take each
    /// request of the pattern, so the pattern gives no entry. Omen ignores the hosts here.
    pub(super) fn go_covered_patterns(&self) -> &HashSet<usize> {
        self.go_covered.get_or_init(|| {
            let mut tree = BranchTree::default();
            let mut patterns: Vec<(usize, String, String, BranchId)> = Vec::new();
            let mut pending = vec![(self.parsed.root_node(), ALWAYS_RUNS)];
            while let Some((node, branch)) = pending.pop() {
                let branch = if matches!(
                    node.kind(),
                    "expression_case"
                        | "default_case"
                        | "type_case"
                        | "communication_case"
                        | "func_literal"
                        | "function_declaration"
                        | "method_declaration"
                ) {
                    tree.child_of(branch, (node.start_byte(), node.end_byte()))
                } else {
                    branch
                };
                let constant = node
                    .child_by_field_name("condition")
                    .is_some_and(|condition| {
                        matches!(condition.kind(), "identifier" | "true" | "false")
                            && matches!(self.text(condition), "true" | "false")
                            && !self.is_go_shadowed(condition)
                    });
                let arms = match node.kind() {
                    "if_statement" if !constant => [
                        node.child_by_field_name("consequence"),
                        node.child_by_field_name("alternative"),
                    ],
                    "for_statement" => [node.child_by_field_name("body"), None],
                    _ => [None, None],
                };
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    let inner = if arms.contains(&Some(child)) {
                        tree.child_of(branch, (child.start_byte(), child.end_byte()))
                    } else {
                        branch
                    };
                    pending.push((child, inner));
                }
                if node.kind() != "call_expression" {
                    continue;
                }
                let Some(function) = node
                    .child_by_field_name("function")
                    .filter(|function| function.kind() == "selector_expression")
                else {
                    continue;
                };
                let (Some(field), Some(receiver)) = (
                    function.child_by_field_name("field"),
                    function.child_by_field_name("operand"),
                ) else {
                    continue;
                };
                if !matches!(self.text(field), "HandleFunc" | "Handle")
                    || !self.imports("net.http")
                    || !self.is_go_http_receiver(receiver)
                    || self.go_in_dead_branch(node)
                {
                    continue;
                }
                let Some(first) = Self::arguments_of(node).first().copied() else {
                    continue;
                };
                if let Some((method, path)) = self
                    .go_string(first)
                    .and_then(|pattern| servemux_pattern(&pattern))
                {
                    patterns.push((node.id(), method, path, branch));
                }
            }
            let order = tree.order();
            let is_single = |segment: &str| {
                segment.starts_with('{')
                    && segment.ends_with('}')
                    && !segment.ends_with("...}")
                    && segment != "{$}"
            };
            let is_multi = |segment: &str| segment.starts_with('{') && segment.ends_with("...}");
            type Siblings<'p> = HashMap<(&'p str, &'p str), Vec<BranchId>>;
            let (mut singles, mut deep, mut empty) =
                (Siblings::new(), Siblings::new(), Siblings::new());
            for (_, method, path, branch) in &patterns {
                let Some((head, tail)) = path.rsplit_once('/') else {
                    continue;
                };
                if tail == "{$}" {
                    empty
                        .entry((method.as_str(), head))
                        .or_default()
                        .push(*branch);
                } else if is_single(tail) {
                    singles
                        .entry((method.as_str(), head))
                        .or_default()
                        .push(*branch);
                } else if is_multi(tail) {
                    if let Some((prefix, middle)) = head.rsplit_once('/') {
                        if is_single(middle) {
                            deep.entry((method.as_str(), prefix))
                                .or_default()
                                .push(*branch);
                        }
                    }
                }
            }
            let cover = |siblings: Siblings<'_>| -> HashMap<(String, String), BranchCover> {
                siblings
                    .into_iter()
                    .map(|((method, prefix), branches)| {
                        (
                            (method.to_string(), prefix.to_string()),
                            order.cover(branches),
                        )
                    })
                    .collect()
            };
            let (singles, deep, empty) = (cover(singles), cover(deep), cover(empty));
            let has = |set: &HashMap<(String, String), BranchCover>,
                       method: &str,
                       prefix: &str,
                       branch: BranchId| {
                [method, "ANY"].iter().any(|name| {
                    set.get(&(name.to_string(), prefix.to_string()))
                        .is_some_and(|cover| cover.runs_whenever(&order, branch))
                })
            };
            patterns
                .iter()
                .filter(|(_, method, path, branch)| {
                    let Some((prefix, last)) = path.rsplit_once('/') else {
                        return false;
                    };
                    is_multi(last)
                        && has(&singles, method, prefix, *branch)
                        && has(&deep, method, prefix, *branch)
                        && has(&empty, method, prefix, *branch)
                })
                .map(|(id, ..)| *id)
                .collect()
        })
    }

    /// The nodes after which the rest of their statement list may not run. These are the
    /// nodes that hold one of these: `return`; `goto`; a labelled `break` or `continue`; a
    /// call of the builtin `panic`; a loop with no condition that no `break`, `return`, or
    /// `goto` leaves; an empty `select`; a `defer` that can recover; or a call of a function
    /// or a method of the file that can end without a return. Each `defer` can recover, but
    /// a `defer` of a function literal with no call of the builtin `recover`. An unlabelled
    /// `break` or `continue` counts only inside its loop, `switch`, or `select`. The code of a
    /// closure, of a `go` statement, and of a `defer` statement does not count otherwise. A
    /// method call counts when any method of the file with that name can end without a
    /// return.
    pub(super) fn go_exit_nodes(&self) -> &HashSet<usize> {
        &self.go_exits_of_file().nodes
    }

    /// Tells if a panic at the position can be recovered while the code around it goes on:
    /// the position is after a `defer` that can recover (see `go_exit_nodes`) in its function,
    /// or in a function or a method of the file that a call after such a `defer` reaches.
    pub(super) fn is_go_recovered(&self, position: usize) -> bool {
        let regions = &self.go_exits_of_file().recovered;
        let index = regions.partition_point(|(start, _)| *start <= position);
        index > 0 && regions[index - 1].1 > position
    }

    fn go_exits_of_file(&self) -> &GoExits {
        self.go_exits
            .get_or_init(|| self.find_go_exits(self.parsed.root_node()))
    }

    fn find_go_exits<'n>(&self, root: Node<'n>) -> GoExits {
        let declarations: Vec<Node<'n>> = named_nodes(root)
            .into_iter()
            .filter(|child| matches!(child.kind(), "function_declaration" | "method_declaration"))
            .collect();
        // The functions and the methods that can end without a return, by name. A call of
        // one of them makes its caller one of them.
        let key = |node: Node<'n>| -> Option<(bool, &'a str)> {
            let name = node.child_by_field_name("name")?;
            Some((node.kind() == "method_declaration", self.text(name)))
        };
        let mut callers: HashMap<(bool, &'a str), Vec<(bool, &'a str)>> = HashMap::new();
        let mut pending: Vec<(bool, &'a str)> = Vec::new();
        for declaration in &declarations {
            let Some(own) = key(*declaration) else {
                continue;
            };
            let mut flags = 0;
            self.exit_flags(*declaration, &|_| false, &mut |node, node_flags, inside| {
                if node == *declaration {
                    flags = node_flags;
                } else if !inside && node.kind() == "call_expression" {
                    if let Some(callee) = self.callee_key(node) {
                        callers.entry(callee).or_default().push(own);
                    }
                }
            });
            if flags & EXIT_ABORT != 0 {
                pending.push(own);
            }
        }
        let mut aborting: HashSet<(bool, &'a str)> = HashSet::new();
        while let Some(own) = pending.pop() {
            if aborting.insert(own) {
                pending.extend(callers.get(&own).into_iter().flatten().copied());
            }
        }
        let aborts = |call: Node<'n>| {
            self.callee_key(call)
                .is_some_and(|callee| aborting.contains(&callee))
        };
        let mut exits = HashSet::new();
        let mut defers = HashSet::new();
        self.exit_flags(root, &aborts, &mut |node, flags, _| {
            if flags & EXIT_LEAVES != 0 {
                exits.insert(node.id());
            }
            if node.kind() == "defer_statement" && flags & EXIT_LEAVE != 0 {
                defers.insert(node.id());
            }
        });
        let handlers = self.go_request_literals(root);
        let reach = self.go_references(root, &handlers);
        let reference = |node: Node<'n>| self.reference_key(node, &reach.names);
        let (mut recovered, seeds) = self.recovering_regions(root, &defers, &handlers, &reference);
        let mut reached: HashSet<RefKey<'a>> = HashSet::new();
        let mut visited = vec![false; reach.found.len()];
        let mut pending = seeds;
        while let Some(name) = pending.pop() {
            if !reached.insert(name) {
                continue;
            }
            for owner in reach.owners.get(&name).into_iter().flatten() {
                if !std::mem::replace(&mut visited[*owner], true) {
                    pending.extend(reach.found[*owner].iter().copied());
                }
            }
        }
        // Omen does not track values, so a call through a value can run each function of the
        // file.
        let spans = &reach.names.spans;
        if reached.contains(&REF_UNKNOWN) {
            recovered.extend(spans.values().flatten().copied());
        } else {
            for name in &reached {
                recovered.extend(spans.get(name).into_iter().flatten().copied());
            }
        }
        recovered.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(recovered.len());
        for (start, end) in recovered {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        GoExits {
            nodes: exits,
            recovered: merged,
        }
    }

    /// The function literals of the file that are handlers of a route or of a router, by node id.
    /// Such a literal runs when the server handles a request, and not while the code sets up
    /// the routes. The literal has the parameters of a handler, and it is an argument of a
    /// method of a router or of a conversion such as `http.HandlerFunc(literal)`. A conversion
    /// that the code calls at once is not one, and a literal of `Route` or `Group` of chi has
    /// other parameters, because the library calls it during the setup.
    fn go_request_literals(&self, root: Node<'_>) -> HashSet<usize> {
        let names = HandlerNames::new(self.file);
        let literals = |call: Node<'_>| -> Vec<usize> {
            Self::arguments_of(call)
                .into_iter()
                .map(syntax::unwrap_parentheses)
                .filter(|argument| argument.kind() == "func_literal")
                .filter(|literal| {
                    let end = literal
                        .child_by_field_name("body")
                        .map_or(literal.end_byte(), |body| body.start_byte());
                    let head = std::str::from_utf8(&self.source[literal.start_byte()..end]);
                    head.ok()
                        .and_then(parse_function_type)
                        .is_some_and(|signature| {
                            HandlerKind::ALL
                                .into_iter()
                                .any(|kind| names.is_handler(&signature, kind))
                        })
                })
                .map(|literal| literal.id())
                .collect()
        };
        fn function_of(call: Node<'_>) -> Option<Node<'_>> {
            Some(syntax::unwrap_parentheses(
                call.child_by_field_name("function")?,
            ))
        }
        let mut found = HashSet::new();
        let mut called = Vec::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            pending.extend(named_nodes(node));
            let Some(function) = (node.kind() == "call_expression")
                .then(|| function_of(node))
                .flatten()
            else {
                continue;
            };
            // `http.HandlerFunc(literal)(w, r)` and `http.HandlerFunc(literal).ServeHTTP(w, r)`.
            let operand = match function.kind() {
                "call_expression" => Some(function),
                "selector_expression" => function
                    .child_by_field_name("operand")
                    .map(syntax::unwrap_parentheses)
                    .filter(|operand| operand.kind() == "call_expression"),
                _ => None,
            };
            if let Some(operand) = operand {
                if function_of(operand).is_some_and(|inner| self.is_go_adapter(inner)) {
                    called.extend(literals(operand));
                }
            }
            let takes_a_handler = function
                .child_by_field_name("field")
                .map(|field| self.text(field))
                .is_some_and(|name| {
                    ROUTER_METHODS.contains(&name) || HANDLER_METHODS.contains(&name)
                });
            if takes_a_handler || self.is_go_adapter(function) {
                found.extend(literals(node));
            }
        }
        for literal in called {
            found.remove(&literal);
        }
        found
    }

    /// The code after each `defer` of `defers` up to the end of its function, and the names of
    /// the file that this code mentions (see `reference_key`). A function literal and a later
    /// `defer` there are in the region too: Go runs a later `defer` first, so the earlier
    /// `defer` can recover its panic. The code of a `go` statement is not, because it runs in
    /// another goroutine. The code of a literal of `handlers` (see `go_request_literals`) runs for
    /// a request, so the setup of the file does not reach the names that it mentions.
    fn recovering_regions<'n>(
        &self,
        root: Node<'n>,
        defers: &HashSet<usize>,
        handlers: &HashSet<usize>,
        reference: &dyn Fn(Node<'n>) -> Option<RefKey<'a>>,
    ) -> (Vec<(usize, usize)>, Vec<RefKey<'a>>) {
        enum Walk<'n> {
            Enter(Node<'n>),
            Leave(Node<'n>),
        }
        // For each function around the node: whether a recovering `defer` came before, the end
        // of the function, and whether it runs for a request.
        let mut frames: Vec<(bool, usize, bool)> = vec![(false, root.end_byte(), false)];
        let mut regions = Vec::new();
        let mut seeds = Vec::new();
        let mut stack = vec![Walk::Enter(root)];
        while let Some(step) = stack.pop() {
            match step {
                Walk::Enter(node) => {
                    let (recovering, for_request) = frames
                        .last()
                        .map_or((false, false), |frame| (frame.0, frame.2));
                    match node.kind() {
                        "function_declaration" | "method_declaration" | "go_statement" => {
                            frames.push((false, node.end_byte(), for_request));
                            stack.push(Walk::Leave(node));
                        }
                        "func_literal" if handlers.contains(&node.id()) => {
                            frames.push((false, node.end_byte(), true));
                            stack.push(Walk::Leave(node));
                        }
                        "func_literal" | "defer_statement" => {
                            frames.push((recovering, node.end_byte(), for_request));
                            stack.push(Walk::Leave(node));
                        }
                        _ if recovering && !for_request => seeds.extend(reference(node)),
                        _ => {}
                    }
                    let mut children = named_nodes(node);
                    children.reverse();
                    stack.extend(children.into_iter().map(Walk::Enter));
                }
                Walk::Leave(node) => {
                    frames.pop();
                    if defers.contains(&node.id()) {
                        if let Some(frame) = frames.last_mut().filter(|frame| !frame.0) {
                            frame.0 = true;
                            regions.push((node.end_byte(), frame.1));
                        }
                    }
                }
            }
        }
        (regions, seeds)
    }

    /// The functions, the methods, and the package variables of the file, by name, with the
    /// names of the file that the code of each mentions, and the place of each declaration. The
    /// code of a `go` statement and of a literal of `handlers` does not count. See
    /// `reference_key`.
    fn go_references<'n>(&self, root: Node<'n>, handlers: &HashSet<usize>) -> Reach<'a> {
        let mut spans: HashMap<RefKey<'a>, Vec<(usize, usize)>> = HashMap::new();
        let mut owners: HashMap<RefKey<'a>, Vec<usize>> = HashMap::new();
        let mut declarations: Vec<Node<'n>> = Vec::new();
        let mut fields = HashSet::new();
        let mut types = HashSet::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            match node.kind() {
                "type_spec" | "type_alias" => {
                    types.extend(node.child_by_field_name("name").map(|name| self.text(name)));
                }
                "field_declaration" => {
                    let mut cursor = node.walk();
                    let named: Vec<Node<'n>> =
                        node.children_by_field_name("name", &mut cursor).collect();
                    fields.extend(named.iter().map(|name| self.text(*name)));
                    // The name of an embedded field is the name of its type.
                    let mut parts: Vec<Node<'n>> = node
                        .child_by_field_name("type")
                        .into_iter()
                        .filter(|_| named.is_empty())
                        .collect();
                    while let Some(part) = parts.pop() {
                        if part.kind() == "type_identifier" {
                            fields.insert(self.text(part));
                            break;
                        }
                        parts.extend(named_nodes(part).into_iter().rev());
                    }
                }
                _ => {}
            }
            pending.extend(named_nodes(node));
        }
        let mut methods: HashMap<&'a str, HashSet<&'a str>> = HashMap::new();
        let mut receivers = Vec::new();
        for child in named_nodes(root) {
            if child.kind() == "method_declaration" {
                self.read_receiver(child, &mut methods, &mut receivers);
            }
            let own = match child.kind() {
                "function_declaration" => vec![(REF_FUNCTION, child)],
                "method_declaration" => vec![(REF_METHOD, child)],
                "var_declaration" => go_var_specs(child)
                    .into_iter()
                    .map(|spec| (REF_VARIABLE, spec))
                    .collect(),
                _ => continue,
            };
            for (kind, node) in own {
                let keys: Vec<RefKey<'a>> = if kind == REF_VARIABLE {
                    let mut cursor = node.walk();
                    node.children_by_field_name("name", &mut cursor)
                        .map(|name| (kind, self.text(name)))
                        .collect()
                } else {
                    node.child_by_field_name("name")
                        .map(|name| (kind, self.text(name)))
                        .into_iter()
                        .collect()
                };
                for key in &keys {
                    spans
                        .entry(*key)
                        .or_default()
                        .push((node.start_byte(), node.end_byte()));
                    owners.entry(*key).or_default().push(declarations.len());
                }
                declarations.push(node);
            }
        }
        let names = Names {
            spans,
            fields,
            types,
            methods,
            receivers,
        };
        let found = declarations
            .into_iter()
            .map(|declaration| {
                let mut found = Vec::new();
                let mut pending = vec![declaration];
                while let Some(current) = pending.pop() {
                    if current.kind() == "go_statement" || handlers.contains(&current.id()) {
                        continue;
                    }
                    found.extend(self.reference_key(current, &names));
                    pending.extend(named_nodes(current));
                }
                found
            })
            .collect();
        Reach {
            names,
            owners,
            found,
        }
    }

    /// Adds the name of `method` to the methods of its receiver type, and adds the receiver
    /// name to `receivers` when the body of the method does not bind that name again.
    fn read_receiver(
        &self,
        method: Node<'_>,
        methods: &mut HashMap<&'a str, HashSet<&'a str>>,
        receivers: &mut Vec<Receiver<'a>>,
    ) {
        let Some(parameter) = method.child_by_field_name("receiver").and_then(|list| {
            named_nodes(list)
                .into_iter()
                .find(|node| node.kind() == "parameter_declaration")
        }) else {
            return;
        };
        let mut parts: Vec<Node<'_>> = parameter.child_by_field_name("type").into_iter().collect();
        let mut owner = None;
        while let Some(part) = parts.pop() {
            if part.kind() == "type_identifier" {
                owner = Some(self.text(part));
                break;
            }
            parts.extend(named_nodes(part).into_iter().rev());
        }
        let (Some(owner), Some(name)) = (owner, method.child_by_field_name("name")) else {
            return;
        };
        methods.entry(owner).or_default().insert(self.text(name));
        let Some(receiver) = parameter
            .child_by_field_name("name")
            .map(|name| self.text(name))
        else {
            return;
        };
        let mut cursor = method.walk();
        let mut pending: Vec<Node<'_>> = method.child_by_field_name("body").into_iter().collect();
        while let Some(node) = pending.pop() {
            let binders: Vec<Node<'_>> = match node.kind() {
                "short_var_declaration" | "range_clause" => node
                    .child_by_field_name("left")
                    .map(named_nodes)
                    .unwrap_or_default(),
                // `case x = <-ch:` assigns a value of the type of `x` and declares no name.
                "receive_statement" if go_declares(node) => node
                    .child_by_field_name("left")
                    .map(named_nodes)
                    .unwrap_or_default(),
                "var_spec"
                | "const_spec"
                | "type_spec"
                | "type_alias"
                | "parameter_declaration"
                | "variadic_parameter_declaration" => {
                    node.children_by_field_name("name", &mut cursor).collect()
                }
                "type_switch_statement" => node
                    .child_by_field_name("alias")
                    .map(named_nodes)
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            if binders.iter().any(|binder| self.text(*binder) == receiver) {
                return;
            }
            pending.extend(named_nodes(node));
        }
        receivers.push(Receiver {
            start: method.start_byte(),
            end: method.end_byte(),
            name: receiver,
            owner,
        });
    }

    /// Whether `call` of the selector `callee` is a call `x.m()` in a method whose receiver is
    /// `x`, where the type of the receiver is a type of the file that declares the method `m`.
    fn is_receiver_call(&self, call: Node<'_>, callee: Node<'_>, names: &Names<'a>) -> bool {
        let (Some(operand), Some(field)) = (
            callee.child_by_field_name("operand"),
            callee.child_by_field_name("field"),
        ) else {
            return false;
        };
        let index = names
            .receivers
            .partition_point(|receiver| receiver.start <= call.start_byte());
        let Some(receiver) = index.checked_sub(1).map(|index| &names.receivers[index]) else {
            return false;
        };
        let method = self.text(field);
        operand.kind() == "identifier"
            && call.end_byte() <= receiver.end
            && self.text(operand) == receiver.name
            && names.types.contains(receiver.owner)
            && names
                .methods
                .get(receiver.owner)
                .is_some_and(|methods| methods.contains(method))
            && !names.fields.contains(method)
    }

    /// The function, the method, or the package variable of the file that a name mentions.
    /// A field name mentions each method of the file with that name, as `t.inner` does. A
    /// call gives `REF_UNKNOWN` unless its function is a function of the file by name, a
    /// method of the file on the receiver of the method around the call (see
    /// `is_receiver_call`), a builtin, a type (a conversion), or a function literal. Omen does
    /// not track values, and a library call such as `once.Do(f)` or `sort.Sort(v)` can call a
    /// value of the file back.
    fn reference_key<'n>(&self, node: Node<'n>, names: &Names<'a>) -> Option<RefKey<'a>> {
        // Only a name reads its text: the text of each level of a deep expression is as long as
        // the levels in it.
        let known = |key: &RefKey<'a>| names.spans.contains_key(key);
        match node.kind() {
            "identifier" if !self.is_go_local(node) => [REF_FUNCTION, REF_VARIABLE]
                .into_iter()
                .map(|kind| (kind, self.text(node)))
                .find(known),
            "field_identifier" => Some((REF_METHOD, self.text(node))).filter(known),
            "call_expression" => {
                let mut callee = node.child_by_field_name("function")?;
                while callee.kind() == "parenthesized_expression" {
                    match named_nodes(callee).as_slice() {
                        [inner] => callee = *inner,
                        _ => return Some(REF_UNKNOWN),
                    }
                }
                let unknown = match callee.kind() {
                    "identifier" => {
                        let name = self.text(callee);
                        self.is_go_local(callee)
                            || !(known(&(REF_FUNCTION, name))
                                || names.types.contains(name)
                                || crate::index::resolve::external::GO_BUILTINS.contains(&name))
                    }
                    "selector_expression" => !self.is_receiver_call(node, callee, names),
                    "func_literal" | "type_identifier" | "generic_type" | "qualified_type"
                    | "array_type" | "slice_type" | "map_type" | "pointer_type"
                    | "function_type" | "channel_type" | "interface_type" | "struct_type" => false,
                    _ => true,
                };
                unknown.then_some(REF_UNKNOWN)
            }
            _ => None,
        }
    }

    /// The function (false) or the method (true) that a call names, if the file declares it.
    fn callee_key<'n>(&self, call: Node<'n>) -> Option<(bool, &'a str)> {
        let callee = call.child_by_field_name("function")?;
        match callee.kind() {
            "identifier" if !self.is_go_local(callee) => Some((false, self.text(callee))),
            "selector_expression" => {
                let field = callee.child_by_field_name("field")?;
                Some((true, self.text(field)))
            }
            _ => None,
        }
    }

    /// Gives `each` the exit flags of each node of the tree, in post order, with whether the
    /// node is in a closure, a `go` statement, or a `defer` statement. A declaration gives
    /// its flags to `each` but not to the file. `aborts` tells if a call can end without a
    /// return. See `go_exit_nodes`.
    fn exit_flags<'n>(
        &self,
        top: Node<'n>,
        aborts: &dyn Fn(Node<'n>) -> bool,
        each: &mut dyn FnMut(Node<'n>, u8, bool),
    ) {
        enum Visit<'n> {
            Enter(Node<'n>, bool),
            Leave(Node<'n>, bool, usize),
        }
        let mut stack = vec![Visit::Enter(top, false)];
        let mut values: Vec<u8> = Vec::new();
        while let Some(visit) = stack.pop() {
            match visit {
                Visit::Enter(node, inside) => {
                    let children = named_nodes(node);
                    stack.push(Visit::Leave(node, inside, children.len()));
                    let inner = inside
                        || matches!(
                            node.kind(),
                            "func_literal" | "go_statement" | "defer_statement"
                        );
                    stack.extend(children.into_iter().map(|child| Visit::Enter(child, inner)));
                }
                Visit::Leave(node, inside, count) => {
                    let below = values
                        .drain(values.len() - count..)
                        .fold(0, |all, flags| all | flags);
                    let builtin = |name: &str| {
                        node.child_by_field_name("function").is_some_and(|callee| {
                            callee.kind() == "identifier"
                                && self.text(callee) == name
                                && !self.is_go_shadowed(callee)
                        })
                    };
                    let has_case = || {
                        named_nodes(node).iter().any(|child| {
                            matches!(child.kind(), "communication_case" | "default_case")
                        })
                    };
                    let flags = match node.kind() {
                        "return_statement" | "goto_statement" => below | EXIT_LEAVE,
                        "break_statement" | "continue_statement"
                            if syntax::first_item(node).is_some() =>
                        {
                            below | EXIT_LEAVE
                        }
                        "break_statement" => below | EXIT_BREAK,
                        "continue_statement" => below | EXIT_CONTINUE,
                        "call_expression" => {
                            let mut flags = below;
                            if builtin("panic") || aborts(node) {
                                flags |= EXIT_ABORT;
                            }
                            if builtin("recover") {
                                flags |= EXIT_RECOVER;
                            }
                            flags
                        }
                        "for_statement" => {
                            let endless = named_nodes(node).len() == 1
                                || syntax::first_item(node).is_some_and(|clause| {
                                    clause.kind() == "for_clause"
                                        && clause.child_by_field_name("condition").is_none()
                                });
                            let left = below & (EXIT_BREAK | EXIT_LEAVE) != 0;
                            let flags = below & !(EXIT_BREAK | EXIT_CONTINUE);
                            if endless && !left {
                                flags | EXIT_ABORT
                            } else {
                                flags
                            }
                        }
                        "expression_switch_statement" | "type_switch_statement" => {
                            below & !EXIT_BREAK
                        }
                        "select_statement" if !has_case() => below | EXIT_ABORT,
                        "select_statement" => below & !EXIT_BREAK,
                        // Only a function literal with no call of `recover` surely does not
                        // recover. A named function, a method, a variable, or a function of
                        // another package can.
                        "defer_statement" => {
                            let literal = syntax::first_item(node)
                                .and_then(|call| call.child_by_field_name("function"))
                                .is_some_and(|callee| callee.kind() == "func_literal");
                            // A `defer` in a deferred literal can recover too.
                            if literal && below & EXIT_RECOVER == 0 {
                                0
                            } else {
                                EXIT_LEAVE | EXIT_RECOVER
                            }
                        }
                        "func_literal" => below & EXIT_RECOVER,
                        "go_statement" => 0,
                        _ => below,
                    };
                    each(node, flags, inside);
                    let given = match node.kind() {
                        "function_declaration" | "method_declaration" => 0,
                        _ => flags,
                    };
                    values.push(given);
                }
            }
        }
    }

    /// Tells if the node is in a branch that never runs: the body of `if false`, the `else`
    /// branch of `if true`, or the body of `for false`.
    pub(super) fn go_in_dead_branch(&self, node: Node<'_>) -> bool {
        // One walk over the tree finds the branches that never run. A parent of a node costs
        // a walk down from the root, so the check does not climb to the parents.
        let (starts, ends) = self.go_dead.get_or_init(|| {
            let literal = |condition: Node<'_>| -> Option<bool> {
                if !matches!(condition.kind(), "identifier" | "true" | "false")
                    || self.is_go_shadowed(condition)
                {
                    return None;
                }
                match self.text(condition) {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => None,
                }
            };
            let mut ranges: Vec<(usize, usize)> = Vec::new();
            let mut pending = vec![self.parsed.root_node()];
            while let Some(current) = pending.pop() {
                let dead = match current.kind() {
                    "if_statement" => {
                        let value = current.child_by_field_name("condition").and_then(literal);
                        match value {
                            Some(true) => current.child_by_field_name("alternative"),
                            Some(false) => current.child_by_field_name("consequence"),
                            None => None,
                        }
                    }
                    "for_statement" => {
                        let never = syntax::first_item(current).and_then(literal) == Some(false);
                        current.child_by_field_name("body").filter(|_| never)
                    }
                    _ => None,
                };
                if let Some(dead) = dead {
                    ranges.push((dead.start_byte(), dead.end_byte()));
                }
                let mut cursor = current.walk();
                pending.extend(current.named_children(&mut cursor));
            }
            ranges.sort_unstable();
            let starts: Vec<usize> = ranges.iter().map(|(start, _)| *start).collect();
            let mut highest = 0;
            let ends: Vec<usize> = ranges
                .iter()
                .map(|(_, end)| {
                    highest = highest.max(*end);
                    highest
                })
                .collect();
            (starts, ends)
        });
        let before = starts.partition_point(|start| *start <= node.start_byte());
        before > 0 && ends[before - 1] >= node.end_byte()
    }

    /// Tells if a reference anywhere in the repository names the function.
    fn go_function_referenced(&self, key: &str) -> bool {
        self.all_parsed
            .shared()
            .go_packages
            .get_or_init(|| CallSites::build(self.all, self.all_parsed))
            .call_sites
            .is_referenced(key)
    }

    /// The use of the result of the function in the whole repository. The analysis computes the
    /// facts one time for all files.
    fn go_factory_use(&self, key: &str) -> FactoryUse {
        self.all_parsed
            .shared()
            .go_packages
            .get_or_init(|| CallSites::build(self.all, self.all_parsed))
            .call_sites
            .factory_use(key)
    }

    /// The name of a guard that a call or an identifier gives, as `auth` or `middleware.Auth`.
    fn go_guard_name(&self, node: Node<'_>) -> Option<String> {
        Self::go_callee(node).map(|callee| self.text(callee).to_string())
    }

    /// The function of the repository that a node names, and the file of the function.
    fn go_symbol(&self, node: Node<'_>) -> Option<(&Symbol, &FileSymbols)> {
        self.go_handler_target(node)
    }

    /// The innermost function of a call such as `auth(cfg)(next)`.
    fn go_callee(function: Node<'_>) -> Option<Node<'_>> {
        let mut function = function;
        loop {
            match function.kind() {
                "identifier" | "selector_expression" => return Some(function),
                "call_expression" => function = function.child_by_field_name("function")?,
                _ => return None,
            }
        }
    }

    /// Tells if the parameter list of the function is the parameter list of a handler of
    /// the framework: `(http.ResponseWriter, *http.Request)`, `(*gin.Context)`, or
    /// `(echo.Context) error`. The imports of the file of the function give the qualifiers.
    fn is_go_handler_function(
        &self,
        symbol: &Symbol,
        file: &FileSymbols,
        kind: HandlerKind,
    ) -> bool {
        let Some(signature) = parse_signature(&symbol.signature, &symbol.name) else {
            return false;
        };
        HandlerNames::new(file).is_handler(&signature, kind)
    }

    /// Tells if the function takes a handler and gives a handler, as a middleware does:
    /// `func(http.Handler) http.Handler`, or a function that returns such a function.
    fn is_go_middleware_function(
        &self,
        symbol: &Symbol,
        file: &FileSymbols,
        kind: HandlerKind,
    ) -> bool {
        let Some(signature) = parse_signature(&symbol.signature, &symbol.name) else {
            return false;
        };
        let HandlerNames { http, gin, echo } = HandlerNames::new(file);
        let is_handler_type = |text: &str| match kind {
            HandlerKind::Http => {
                is_qualified(text, "Handler", &http, false)
                    || is_qualified(text, "HandlerFunc", &http, false)
            }
            HandlerKind::Gin => is_qualified(text, "HandlerFunc", &gin, false),
            HandlerKind::Echo => {
                is_qualified(text, "HandlerFunc", &echo, false)
                    || is_qualified(text, "MiddlewareFunc", &echo, false)
            }
        };
        let mut inputs = signature.parameters;
        let mut output = signature.result;
        if let Some(inner) = parse_function_type(&output) {
            inputs.extend(inner.parameters);
            output = inner.result;
        }
        is_handler_type(output.trim()) && inputs.iter().any(|input| is_handler_type(input))
    }

    /// Tells if a wrapper call names a function of the repository with the shape of a middleware.
    fn is_go_middleware(&self, function: Node<'_>, kind: HandlerKind) -> bool {
        Self::go_callee(function)
            .and_then(|callee| self.go_symbol(callee))
            .is_some_and(|(symbol, file)| self.is_go_middleware_function(symbol, file, kind))
    }

    /// The function that a handler argument names, and each wrapper call around it. A
    /// function inside a wrapper is the handler only when a conversion proves it, as
    /// `http.HandlerFunc(show)` does, or when its parameter list is the parameter list of
    /// a handler. A wrapper with more than one such function gives no function. A wrapper
    /// is a guard only when the repository defines it with the shape of a middleware.
    pub(super) fn go_handler(&self, node: Node<'_>, kind: HandlerKind) -> Handler {
        self.go_handler_at(node, kind, true)
    }

    fn go_handler_at(&self, node: Node<'_>, kind: HandlerKind, direct: bool) -> Handler {
        // An explicit stack in place of recursion, because wrapper calls can
        // nest to any depth. `results` holds the handler of each argument
        // that the walk read and did not yet combine.
        enum Task<'tree> {
            Read(Node<'tree>, bool),
            /// The only argument of an adapter call is on top of `results`.
            Adapt,
            /// The handlers of the arguments of a wrapper call are on top of `results`.
            Combine(Node<'tree>, usize),
        }
        let mut tasks = vec![Task::Read(node, direct)];
        let mut results: Vec<Handler> = Vec::new();
        while let Some(task) = tasks.pop() {
            match task {
                Task::Read(node, direct) => match node.kind() {
                    "identifier" | "selector_expression" => {
                        let symbol = if direct {
                            self.handler_symbol(node)
                        } else {
                            self.go_symbol(node)
                                .filter(|(symbol, file)| {
                                    self.is_go_handler_function(symbol, file, kind)
                                })
                                .map(|(symbol, _)| symbol.key.to_string())
                        };
                        results.push(Handler {
                            function_like: symbol.is_some(),
                            symbol,
                            ..Handler::default()
                        });
                    }
                    "func_literal" => results.push(Handler {
                        function_like: direct,
                        ..Handler::default()
                    }),
                    "call_expression" => {
                        let Some(function) = node.child_by_field_name("function") else {
                            results.push(Handler::default());
                            continue;
                        };
                        let arguments = Self::arguments_of(node);
                        if self.is_go_adapter(function) {
                            match arguments.as_slice() {
                                [only] => {
                                    tasks.push(Task::Adapt);
                                    tasks.push(Task::Read(*only, true));
                                }
                                _ => results.push(Handler::default()),
                            }
                            continue;
                        }
                        tasks.push(Task::Combine(function, arguments.len()));
                        tasks.extend(
                            arguments
                                .into_iter()
                                .rev()
                                .map(|argument| Task::Read(argument, false)),
                        );
                    }
                    _ => results.push(Handler::default()),
                },
                Task::Adapt => {
                    if let Some(inner) = results.last_mut() {
                        inner.function_like = inner.symbol.is_some();
                    }
                }
                Task::Combine(function, count) => {
                    let middleware = self.is_go_middleware(function, kind);
                    let mut inner: Vec<Handler> = results
                        .split_off(results.len() - count)
                        .into_iter()
                        .filter(|handler| handler.function_like)
                        .collect();
                    if inner.is_empty() {
                        results.push(Handler {
                            unread_wrapper: !middleware,
                            ..Handler::default()
                        });
                        continue;
                    }
                    let nested_unread = inner.iter().any(|handler| handler.unread_wrapper);
                    let (symbol, nested) = match inner.pop() {
                        Some(only) if inner.is_empty() => (only.symbol, only.guards),
                        _ => (None, Vec::new()),
                    };
                    let mut guards = Vec::new();
                    if middleware {
                        guards.extend(self.go_guard_name(function));
                    }
                    guards.extend(nested);
                    results.push(Handler {
                        symbol,
                        guards,
                        unread_wrapper: !middleware || nested_unread,
                        function_like: true,
                    });
                }
            }
        }
        results.pop().unwrap_or_default()
    }

    /// A call that converts a function to a handler, as `http.HandlerFunc(show)`. It is not a guard.
    fn is_go_adapter(&self, function: Node<'_>) -> bool {
        if function.kind() != "selector_expression" {
            return false;
        }
        let (Some(operand), Some(field)) = (
            function.child_by_field_name("operand"),
            function.child_by_field_name("field"),
        ) else {
            return false;
        };
        if !matches!(
            self.text(field),
            "HandlerFunc" | "WrapF" | "WrapH" | "WrapHandler"
        ) || self.is_go_shadowed(operand)
        {
            return false;
        }
        let (operand, field) = (self.text(operand), self.text(field));
        let from_net_http = package_names(self.file, |module| module == "net/http", "http")
            .iter()
            .any(|name| name == operand);
        let from = |framework: Framework| {
            self.go_package_names(framework)
                .iter()
                .any(|name| name == operand)
        };
        (from_net_http && field == "HandlerFunc")
            || (from(Framework::Gin) && matches!(field, "WrapF" | "WrapH"))
            || (from(Framework::Echo) && field == "WrapHandler")
    }
}

/// The methods that chi v5.3.2 knows before a call of `RegisterMethod`.
const CHI_METHODS: [&str; 10] = [
    "CONNECT", "DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT", "QUERY", "TRACE",
];

/// The names of the parameters in the path of a route, by the syntax of the framework.
pub(super) fn path_parameters(framework: Framework, path: &str) -> Vec<String> {
    let bytes = path.as_bytes();
    let mut names = Vec::new();
    match framework {
        Framework::Chi | Framework::Mux => {
            let (mut depth, mut start) = (0_usize, 0_usize);
            for (index, byte) in bytes.iter().enumerate() {
                match byte {
                    b'{' => {
                        if depth == 0 {
                            start = index + 1;
                        }
                        depth += 1;
                    }
                    b'}' if depth > 0 => {
                        depth -= 1;
                        if depth == 0 {
                            let name = path[start..index].split(':').next().unwrap_or("");
                            names.push(name.to_string());
                        }
                    }
                    b'*' if depth == 0 && framework == Framework::Chi => {
                        names.push("*".to_string())
                    }
                    _ => {}
                }
            }
        }
        Framework::Echo | Framework::Gin => {
            let mut index = 0;
            while index < bytes.len() {
                let byte = bytes[index];
                let escaped = index > 0 && bytes[index - 1] == b'\\';
                if (byte == b':' && !escaped) || byte == b'*' {
                    let end = path[index + 1..]
                        .find('/')
                        .map_or(bytes.len(), |slash| index + 1 + slash);
                    let name = &path[index + 1..end];
                    if byte == b'*' && framework == Framework::Echo {
                        names.push("*".to_string());
                    } else if !name.is_empty() {
                        names.push(name.to_string());
                    }
                    index = end;
                } else {
                    index += 1;
                }
            }
        }
    }
    names
}

/// The method and the path of a `net/http` pattern, as the standard library of Go 1.24
/// reads it. A pattern that the library rejects or that never matches gives none.
pub(super) fn servemux_pattern(pattern: &str) -> Option<(String, String)> {
    let (method, rest) = match pattern.find([' ', '\t']) {
        Some(space) => (
            &pattern[..space],
            pattern[space + 1..].trim_start_matches([' ', '\t']),
        ),
        None => ("", pattern),
    };
    let token = |byte: u8| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
    if !method.is_empty() && !method.bytes().all(token) {
        return None;
    }
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    if host.contains('{') || path != gin_join("/", path) && path != "/" {
        return None;
    }
    let segments: Vec<&str> = path[1..].split('/').collect();
    let mut seen: HashSet<&str> = HashSet::new();
    for (position, segment) in segments.iter().enumerate() {
        let last = position + 1 == segments.len();
        if !segment.contains('{') {
            continue;
        }
        let inner = segment.strip_prefix('{')?.strip_suffix('}')?;
        if inner == "$" {
            if !last {
                return None;
            }
            continue;
        }
        let (name, multi) = match inner.strip_suffix("...") {
            Some(name) => (name, true),
            None => (inner, false),
        };
        let valid = name
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_alphanumeric() || c == '_');
        if (multi && !last) || !valid || !seen.insert(name) {
            return None;
        }
    }
    let method = if method.is_empty() { "ANY" } else { method };
    Some((method.to_string(), path.to_string()))
}

/// The names of the wildcards of a `net/http` path.
pub(super) fn servemux_parameters(path: &str) -> Vec<String> {
    path.split('/')
        .filter_map(|segment| segment.strip_prefix('{')?.strip_suffix('}'))
        .filter(|inner| *inner != "$")
        .map(|inner| inner.strip_suffix("...").unwrap_or(inner).to_string())
        .collect()
}

/// The names that the imports of a file give to `net/http`.
pub(super) fn net_http_names(file: &FileSymbols) -> Vec<String> {
    package_names(file, |module| module == "net/http", "http")
}

/// The type aliases of a file: the name, the name of the base type, and whether the base type
/// is not in the repository or cannot be read as a name.
fn collect_aliases(root: Node<'_>, source: &[u8]) -> Vec<(String, Option<(String, bool)>)> {
    let text = |node: Node<'_>| std::str::from_utf8(&source[node.byte_range()]).unwrap_or("");
    let mut found = Vec::new();
    let mut cursor = root.walk();
    for declaration in root
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "type_declaration")
    {
        let mut inner = declaration.walk();
        for spec in declaration.named_children(&mut inner) {
            let is_alias = spec.kind() == "type_alias" || {
                let mut children = spec.walk();
                let alias = spec
                    .children(&mut children)
                    .any(|child| child.kind() == "=");
                alias
            };
            let (Some(name), Some(target)) = (
                spec.child_by_field_name("name"),
                spec.child_by_field_name("type"),
            ) else {
                continue;
            };
            if !is_alias {
                found.push((text(name).to_string(), None));
                continue;
            }
            let target = text(target).trim_start_matches(['*', '&']);
            let base = target.split('[').next().unwrap_or(target);
            let readable =
                !base.is_empty() && base.chars().all(|c| c.is_alphanumeric() || c == '_');
            found.push((text(name).to_string(), Some((base.to_string(), !readable))));
        }
    }
    found
}

/// The declarations of the types by package directory and name. Each value has the number
/// of declarations, and for an alias the base name and a flag for a base that is not a name.
type TypeTable = HashMap<(String, String), (usize, Option<(String, bool)>)>;

/// The base type of a type name after the aliases, or none for a cycle or for an alias to a
/// type that is not read as a name. The walk keeps the result of each name.
fn resolve_alias(
    types: &TypeTable,
    memo: &mut HashMap<(String, String), Option<String>>,
    package: &str,
    name: &str,
) -> Option<String> {
    let start = (package.to_string(), name.to_string());
    if let Some(known) = memo.get(&start) {
        return known.clone();
    }
    let mut path: Vec<(String, String)> = Vec::new();
    let mut in_path: HashSet<(String, String)> = HashSet::new();
    let mut current = start.clone();
    let result = loop {
        if let Some(known) = memo.get(&current) {
            break known.clone();
        }
        match types.get(&current) {
            None => break Some(current.1.clone()),
            Some((count, _)) if *count > 1 => break None,
            Some((_, None)) => break Some(current.1.clone()),
            Some((_, Some((_, true)))) => break None,
            Some((_, Some((target, false)))) => {
                if !in_path.insert(current.clone()) {
                    break None;
                }
                let next = (current.0.clone(), target.clone());
                path.push(current);
                current = next;
            }
        }
    };
    memo.insert(start, result.clone());
    for node in path {
        memo.insert(node, result.clone());
    }
    result
}

/// The name of a type without its pointer, its package, and its type arguments.
fn type_name(text: &str) -> &str {
    let text = text.trim_start_matches(['*', '&']);
    let text = text.split('[').next().unwrap_or(text);
    text.rsplit('.').next().unwrap_or(text)
}

/// Tells if a regular expression is in the grammar that Go and Rust read in the same way:
/// ASCII letters and digits, a backslash and an ASCII punctuation character, a dot, a class of
/// letters, digits, and ranges, the repetitions `*`, `+`, `?`, `{m}`, `{m,}`, and `{m,n}` with
/// numbers up to 1000 and an optional `?`, and `|`. A group, a flag, an anchor, a shorthand
/// class, and a Unicode class are not in the grammar.
fn common_regex(pattern: &str) -> bool {
    if !pattern.is_ascii() {
        return false;
    }
    let bytes = pattern.as_bytes();
    let mut index = 0;
    let mut quantifiable = false;
    let lazy = |index: &mut usize| {
        if bytes.get(*index) == Some(&b'?') {
            *index += 1;
        }
    };
    while index < bytes.len() {
        match bytes[index] {
            b'|' => {
                quantifiable = false;
                index += 1;
            }
            b'*' | b'+' | b'?' => {
                if !quantifiable {
                    return false;
                }
                index += 1;
                lazy(&mut index);
                quantifiable = false;
            }
            b'{' => {
                let Some(close) = pattern[index..].find('}') else {
                    return false;
                };
                if !quantifiable {
                    return false;
                }
                let inner = &pattern[index + 1..index + close];
                let number = |text: &str| {
                    (!text.is_empty()
                        && text.len() <= 4
                        && text.bytes().all(|byte| byte.is_ascii_digit()))
                    .then(|| text.parse::<u32>().ok())
                    .flatten()
                    .filter(|value| *value <= 1000)
                };
                let valid = match inner.split_once(',') {
                    None => number(inner).is_some(),
                    Some((low, "")) => number(low).is_some(),
                    Some((low, high)) => match (number(low), number(high)) {
                        (Some(low), Some(high)) => low <= high,
                        _ => false,
                    },
                };
                if !valid {
                    return false;
                }
                index += close + 1;
                lazy(&mut index);
                quantifiable = false;
            }
            b'\\' => {
                if !bytes.get(index + 1).is_some_and(u8::is_ascii_punctuation) {
                    return false;
                }
                index += 2;
                quantifiable = true;
            }
            b'[' => {
                let Some(end) = common_class(&bytes[index..]) else {
                    return false;
                };
                index += end;
                quantifiable = true;
            }
            b'(' | b')' | b']' | b'}' | b'^' | b'$' => return false,
            byte if byte.is_ascii_graphic() || byte == b' ' => {
                index += 1;
                quantifiable = true;
            }
            _ => return false,
        }
    }
    true
}

/// The length of a class `[...]` at the start of the bytes, when it has only letters, digits,
/// underscores, ranges, and escaped punctuation.
fn common_class(bytes: &[u8]) -> Option<usize> {
    let mut index = 1;
    if bytes.get(index) == Some(&b'^') {
        index += 1;
    }
    let mut items = 0;
    loop {
        let byte = *bytes.get(index)?;
        match byte {
            b']' if items > 0 => return Some(index + 1),
            b'\\' => {
                if !bytes.get(index + 1)?.is_ascii_punctuation() {
                    return None;
                }
                index += 2;
            }
            byte if byte.is_ascii_alphanumeric() || byte == b'_' => {
                let high = bytes.get(index + 2).copied();
                if bytes.get(index + 1) == Some(&b'-')
                    && high.is_some_and(|h| h.is_ascii_alphanumeric())
                {
                    if high? < byte {
                        return None;
                    }
                    index += 3;
                } else {
                    index += 1;
                }
            }
            _ => return None,
        }
        items += 1;
    }
}

/// Tells if a gorilla/mux template for a path has balanced braces, and each variable has a
/// name and a pattern that is a regular expression without a capture group. The library
/// rejects the other templates, and the route then never matches.
fn mux_template_valid(template: &str) -> bool {
    let mut depth = 0_usize;
    let mut start = 0;
    for (index, byte) in template.bytes().enumerate() {
        match byte {
            b'{' => {
                if depth == 0 {
                    start = index + 1;
                }
                depth += 1;
            }
            b'}' => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
                if depth == 0 {
                    let inner = &template[start..index];
                    let valid = match inner.split_once(':') {
                        Some((name, pattern)) => {
                            !name.is_empty() && !pattern.is_empty() && common_regex(pattern)
                        }
                        None => !inner.is_empty(),
                    };
                    if !valid {
                        return false;
                    }
                }
            }
            _ => {}
        }
    }
    depth == 0
}

/// The value of a Go string literal. An interpreted literal has escapes, and a raw literal has
/// none. A bad escape, or a value that is not UTF-8, gives none.
fn decode_go_string(literal: &str) -> Option<String> {
    if let Some(raw) = literal.strip_prefix('`') {
        return Some(raw.strip_suffix('`')?.replace('\r', ""));
    }
    let inner = literal.strip_prefix('"')?.strip_suffix('"')?;
    let bytes = inner.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut index = 0;
    let digits = |from: usize, count: usize, radix: u32| -> Option<u32> {
        let text = inner.get(from..from + count)?;
        if text.len() != count || !text.chars().all(|c| c.is_digit(radix)) {
            return None;
        }
        u32::from_str_radix(text, radix).ok()
    };
    while index < bytes.len() {
        let byte = bytes[index];
        index += 1;
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let escape = *bytes.get(index)?;
        index += 1;
        match escape {
            b'a' => out.push(7),
            b'b' => out.push(8),
            b'f' => out.push(12),
            b'n' => out.push(10),
            b'r' => out.push(13),
            b't' => out.push(9),
            b'v' => out.push(11),
            b'\\' => out.push(b'\\'),
            b'"' => out.push(b'"'),
            b'0'..=b'7' => {
                let value = digits(index - 1, 3, 8)?;
                index += 2;
                out.push(u8::try_from(value).ok()?);
            }
            b'x' => {
                out.push(u8::try_from(digits(index, 2, 16)?).ok()?);
                index += 2;
            }
            b'u' | b'U' => {
                let count = if escape == b'u' { 4 } else { 8 };
                let character = char::from_u32(digits(index, count, 16)?)?;
                index += count;
                let mut buffer = [0_u8; 4];
                out.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            }
            _ => return None,
        }
    }
    String::from_utf8(out).ok()
}

/// The directory of a file. The files of one directory are the files of one Go package.
pub(super) fn directory_of(file: &str) -> &str {
    file.rsplit_once('/').map_or("", |(directory, _)| directory)
}

/// The package name of a Go file, from its package clause.
fn package_name(root: Node<'_>, source: &[u8]) -> String {
    let mut cursor = root.walk();
    let name = root
        .named_children(&mut cursor)
        .find(|node| node.kind() == "package_clause")
        .and_then(|clause| syntax::first_item(clause))
        .map(|name| syntax::text(name, source).to_string());
    name.unwrap_or_default()
}

/// The top-level names of a Go file.
fn declared_names(root: Node<'_>, source: &[u8], names: &mut HashSet<String>) {
    let mut cursor = root.walk();
    for declaration in root.named_children(&mut cursor) {
        if declaration.kind() == "function_declaration" {
            if let Some(name) = declaration.child_by_field_name("name") {
                names.insert(syntax::text(name, source).to_string());
            }
            continue;
        }
        let mut pending = vec![declaration];
        while let Some(current) = pending.pop() {
            if matches!(
                current.kind(),
                "type_spec" | "type_alias" | "const_spec" | "var_spec"
            ) {
                let mut inner = current.walk();
                for name in current.children_by_field_name("name", &mut inner) {
                    names.insert(syntax::text(name, source).to_string());
                }
            }
            let mut inner = current.walk();
            pending.extend(current.named_children(&mut inner));
        }
    }
}

/// The top-level names of each Go package. A package is the files of one directory that
/// have the same package clause.
#[derive(Default)]
pub(super) struct PackageNames {
    by_package: HashMap<(String, String), Arc<HashSet<String>>>,
}

/// The facts of all Go files that the route rules share: the names of each package, the call
/// sites of the factories, and the routes on the router types of the repository. One walk of
/// the files of each directory, and one second walk of the files that need the results of the
/// first, give all three.
#[derive(Default)]
pub(super) struct GoPackages {
    pub(super) names: PackageNames,
    pub(super) call_sites: CallSites,
    pub(super) wrappers: super::go_wrappers::WrapperRoutes,
}

impl PackageNames {
    fn names(&self, key: &(String, String)) -> Arc<HashSet<String>> {
        self.by_package.get(key).cloned().unwrap_or_default()
    }
}

/// The functions and the methods of the Go files, by package directory and name. The
/// value has the position of the file and the position of the symbol.
#[derive(Default)]
pub(super) struct PackageCallables {
    by_name: HashMap<(String, String), Vec<(usize, usize)>>,
}

impl PackageCallables {
    pub(super) fn build(files: &[FileSymbols]) -> Self {
        let mut by_name: HashMap<(String, String), Vec<(usize, usize)>> = HashMap::new();
        for (file, symbols) in files.iter().enumerate() {
            if symbols.language != Language::Go {
                continue;
            }
            let directory = directory_of(&symbols.file);
            for (position, symbol) in symbols.symbols.iter().enumerate() {
                if symbol.kind == SymbolKind::Function {
                    by_name
                        .entry((directory.to_string(), symbol.name.clone()))
                        .or_default()
                        .push((file, position));
                }
            }
        }
        Self { by_name }
    }

    fn find(&self, directory: &str, name: &str) -> &[(usize, usize)] {
        self.by_name
            .get(&(directory.to_string(), name.to_string()))
            .map_or(&[], Vec::as_slice)
    }
}

impl<'a> Context<'a> {
    /// The function that a handler of a Go file names. A name with a qualifier names a
    /// function of the package of the import. A name without a qualifier names a function
    /// of the package of the file. A definition in the file wins. A package that the index
    /// does not resolve gives no function.
    pub(super) fn go_handler_symbol(&self, node: Node<'_>) -> Option<String> {
        self.go_handler_target(node)
            .map(|(symbol, _)| symbol.key.to_string())
    }

    /// The function and its file, as `go_handler_symbol` finds them. A name that a local
    /// binding gives, as a parameter or `Show := real`, has no function.
    pub(super) fn go_handler_target(
        &self,
        node: Node<'_>,
    ) -> Option<(&'a Symbol, &'a FileSymbols)> {
        let own = directory_of(&self.file.file);
        let (directory, name) = match node.kind() {
            "identifier" => {
                if self.is_go_local(node) {
                    return None;
                }
                (own, self.text(node))
            }
            "selector_expression" => {
                let operand = node.child_by_field_name("operand")?;
                let name = self.text(node.child_by_field_name("field")?);
                if operand.kind() == "identifier" && self.is_go_local(operand) {
                    return None;
                }
                let import = (operand.kind() == "identifier")
                    .then(|| self.go_module_import(self.text(operand)))
                    .flatten();
                // Another qualifier is a variable or a field. The index has no symbol for it.
                let binding = import?;
                let file = match &binding.target_file {
                    ImportTarget::Resolved(file) => file.as_str(),
                    ImportTarget::Package(files) => files.first()?.as_str(),
                    _ => return None,
                };
                (directory_of(file), name)
            }
            _ => return None,
        };
        if directory == own {
            // A name without a qualifier, and `package.Name`, never name a method.
            let functions: Vec<usize> = self
                .callables_here()
                .get(name)
                .into_iter()
                .flatten()
                .copied()
                .filter(|position| self.file.symbols[*position].kind == SymbolKind::Function)
                .collect();
            if let [position] = functions.as_slice() {
                return Some((&self.file.symbols[*position], self.file));
            }
        }
        self.package_lookup(
            self.all_parsed
                .shared()
                .go_callables
                .get_or_init(|| PackageCallables::build(self.all)),
            directory,
            name,
        )
    }

    /// The first import of a module that binds the local name. A file can have many imports,
    /// and a file with a handler of each package looks up each of them.
    fn go_module_import(&self, local_name: &str) -> Option<&'a ImportBinding> {
        self.go_module_imports
            .get_or_init(|| {
                let mut by_name = HashMap::new();
                for binding in &self.file.imports {
                    if binding.kind != ImportKind::Module {
                        continue;
                    }
                    if let Some(name) = binding.local_name.as_deref() {
                        by_name.entry(name).or_insert(binding);
                    }
                }
                by_name
            })
            .get(local_name)
            .copied()
    }

    fn package_lookup(
        &self,
        callables: &PackageCallables,
        directory: &str,
        name: &str,
    ) -> Option<(&'a Symbol, &'a FileSymbols)> {
        match callables.find(directory, name) {
            [(file, position)] => {
                let file = &self.all[*file];
                Some((&file.symbols[*position], file))
            }
            _ => None,
        }
    }

    /// The value of a Go string literal, as the language reads it. An escape that the
    /// language does not allow, or a value that is not UTF-8, gives none.
    pub(super) fn go_string(&self, node: Node<'_>) -> Option<String> {
        if !self.is_string(node) {
            return None;
        }
        decode_go_string(self.text(node))
    }

    /// The names of the variables that hold a `net/http` multiplexer. A name is in the set
    /// when the file has one binding of the name, and the binding is a call of
    /// `http.NewServeMux()`. The walk builds the set one time for the file.
    pub(super) fn is_go_servemux(&self, name: &str) -> bool {
        self.go_servemuxes
            .get_or_init(|| {
                let http = net_http_names(self.file);
                let is_call = |value: Node<'_>| {
                    value.kind() == "call_expression"
                        && Self::arguments_of(value).is_empty()
                        && value
                            .child_by_field_name("function")
                            .filter(|function| function.kind() == "selector_expression")
                            .is_some_and(|function| {
                                let operand = function.child_by_field_name("operand");
                                let field = function.child_by_field_name("field");
                                operand.is_some_and(|operand| {
                                    http.iter().any(|name| name == self.text(operand))
                                        && !self.is_go_shadowed(operand)
                                }) && field.is_some_and(|field| self.text(field) == "NewServeMux")
                            })
                };
                let mut counts: HashMap<String, (usize, bool)> = HashMap::new();
                let mut note = |binder: Node<'_>, makes_one: bool| {
                    if binder.kind() == "identifier" {
                        let entry = counts.entry(self.text(binder).to_string()).or_default();
                        entry.0 += 1;
                        entry.1 |= makes_one;
                    }
                };
                let mut pending = vec![self.parsed.root_node()];
                while let Some(node) = pending.pop() {
                    let mut cursor = node.walk();
                    match node.kind() {
                        "short_var_declaration" | "assignment_statement" => {
                            let left = node.child_by_field_name("left");
                            let right = node.child_by_field_name("right");
                            let names: Vec<Node<'_>> = left.map(syntax::items).unwrap_or_default();
                            let values: Vec<Node<'_>> =
                                right.map(syntax::items).unwrap_or_default();
                            let define = node.kind() == "short_var_declaration";
                            for (position, binder) in names.iter().enumerate() {
                                let makes_one = define
                                    && names.len() == values.len()
                                    && is_call(values[position]);
                                note(*binder, makes_one);
                            }
                        }
                        "var_spec" => {
                            let names: Vec<Node<'_>> =
                                node.children_by_field_name("name", &mut cursor).collect();
                            let values: Vec<Node<'_>> = node
                                .child_by_field_name("value")
                                .map(syntax::items)
                                .unwrap_or_default();
                            for (position, binder) in names.iter().enumerate() {
                                let makes_one =
                                    names.len() == values.len() && is_call(values[position]);
                                note(*binder, makes_one);
                            }
                        }
                        "parameter_declaration" | "variadic_parameter_declaration" => {
                            for binder in node.children_by_field_name("name", &mut cursor) {
                                note(binder, false);
                            }
                        }
                        "range_clause" => {
                            if let Some(left) = node.child_by_field_name("left") {
                                for binder in left.named_children(&mut cursor) {
                                    note(binder, false);
                                }
                            }
                        }
                        "type_switch_statement" => {
                            if let Some(alias) = node.child_by_field_name("alias") {
                                for binder in alias.named_children(&mut cursor) {
                                    note(binder, false);
                                }
                            }
                        }
                        _ => {}
                    }
                    let mut cursor = node.walk();
                    pending.extend(node.named_children(&mut cursor));
                }
                counts
                    .into_iter()
                    .filter(|(_, (count, makes_one))| *count == 1 && *makes_one)
                    .map(|(name, _)| name)
                    .collect()
            })
            .contains(name)
    }

    /// Tells if a name at this node has a binding that is in scope at the node. A binding is
    /// a parameter, a short variable declaration, a variable, a range variable, or a type
    /// switch variable. The scope of a parameter is the function. The scope of another
    /// binding starts after its declaration, and ends with its block, its statement, or its
    /// case clause.
    /// The number of uses of the key in the Go files of the repository: the calls in
    /// `references` and the function values in `function_references`. A use with more than one
    /// candidate makes the key ambiguous, and then the count is not a proof.
    pub(super) fn go_use_count(&self, key: &str) -> Option<usize> {
        let counts = self.all_parsed.shared().go_use_counts.get_or_init(|| {
            let mut counts: HashMap<String, (usize, bool)> = HashMap::new();
            for file in self.all.iter().filter(|file| file.language == Language::Go) {
                for reference in file.references.iter().chain(&file.function_references) {
                    let candidates = &reference.resolution.candidates;
                    for candidate in candidates.iter() {
                        let count = counts.entry(candidate.to_string()).or_default();
                        count.0 += 1;
                        count.1 |= candidates.len() > 1;
                    }
                }
            }
            counts
        });
        match counts.get(key) {
            None => Some(0),
            Some((_, true)) => None,
            Some((count, false)) => Some(*count),
        }
    }

    pub(super) fn is_go_local(&self, node: Node<'_>) -> bool {
        let locals = self.go_locals.get_or_init(|| {
            let mut sites: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
            // A parent of a node costs a walk down from the root, so the walk carries the end of
            // the innermost scope.
            let mut pending = vec![(self.parsed.root_node(), None::<usize>, None::<usize>)];
            while let Some((node, function_end, scope_end)) = pending.pop() {
                let function_end = match node.kind() {
                    "function_declaration" | "method_declaration" | "func_literal" => {
                        Some(node.end_byte())
                    }
                    _ => function_end,
                };
                // (binder, first byte of the scope, end of the scope)
                let mut binders: Vec<(Node<'_>, usize, usize)> = Vec::new();
                let mut cursor = node.walk();
                if let Some(end) = function_end {
                    match node.kind() {
                        "short_var_declaration" => {
                            if let Some(left) = node.child_by_field_name("left") {
                                let scope = scope_end.unwrap_or(end);
                                binders.extend(
                                    left.named_children(&mut cursor)
                                        .map(|binder| (binder, node.end_byte(), scope)),
                                );
                            }
                        }
                        "range_clause" => {
                            if let Some(left) = node.child_by_field_name("left") {
                                let scope = scope_end.unwrap_or(end);
                                binders.extend(
                                    left.named_children(&mut cursor)
                                        .map(|binder| (binder, node.end_byte(), scope)),
                                );
                            }
                        }
                        "parameter_declaration" | "variadic_parameter_declaration" => {
                            binders.extend(
                                node.children_by_field_name("name", &mut cursor)
                                    .map(|binder| (binder, binder.start_byte(), end)),
                            );
                        }
                        "var_spec" => {
                            let scope = scope_end.unwrap_or(end);
                            binders.extend(
                                node.children_by_field_name("name", &mut cursor)
                                    .map(|binder| (binder, node.end_byte(), scope)),
                            );
                        }
                        "type_switch_statement" => {
                            if let Some(alias) = node.child_by_field_name("alias") {
                                binders.extend(
                                    alias
                                        .named_children(&mut cursor)
                                        .map(|binder| (binder, alias.end_byte(), node.end_byte())),
                                );
                            }
                        }
                        _ => {}
                    }
                }
                for (binder, from, to) in binders {
                    if binder.kind() == "identifier" {
                        sites
                            .entry(self.text(binder).to_string())
                            .or_default()
                            .push((from, to));
                    }
                }
                let inner_scope = matches!(
                    node.kind(),
                    "block"
                        | "if_statement"
                        | "for_statement"
                        | "expression_switch_statement"
                        | "type_switch_statement"
                        | "select_statement"
                        | "expression_case"
                        | "default_case"
                        | "type_case"
                        | "communication_case"
                )
                .then(|| node.end_byte())
                .or(scope_end);
                let mut cursor = node.walk();
                pending.extend(
                    node.named_children(&mut cursor)
                        .map(|child| (child, function_end, inner_scope)),
                );
            }
            sites
                .into_iter()
                .map(|(name, mut list)| {
                    list.sort_unstable();
                    let starts = list.iter().map(|(start, _)| *start).collect();
                    let mut highest = 0;
                    let ends = list
                        .iter()
                        .map(|(_, end)| {
                            highest = highest.max(*end);
                            highest
                        })
                        .collect();
                    (name, (starts, ends))
                })
                .collect()
        });
        let Some((starts, ends)) = locals.get(self.text(node)) else {
            return false;
        };
        let before = starts.partition_point(|start| *start <= node.start_byte());
        before > 0 && ends[before - 1] > node.start_byte()
    }

    /// Tells if a local binding or a declaration of the package has the name of this node. The
    /// package name of an import is then not the name of the package at the node.
    pub(super) fn is_go_shadowed(&self, node: Node<'_>) -> bool {
        if self.is_go_local(node) {
            return true;
        }
        self.go_declared
            .get_or_init(|| {
                let key = (
                    directory_of(&self.file.file).to_string(),
                    package_name(self.parsed.root_node(), self.source),
                );
                self.all_parsed
                    .shared()
                    .go_packages
                    .get_or_init(|| CallSites::build(self.all, self.all_parsed))
                    .names
                    .names(&key)
            })
            .contains(self.text(node))
    }
}

/// The methods of a router that register a route, make a group, or serve. A method that adds
/// middleware, as `Use` and `Pre`, is not in the list.
const ROUTER_METHODS: [&str; 52] = [
    "Get",
    "Post",
    "Put",
    "Patch",
    "Delete",
    "Head",
    "Options",
    "Connect",
    "Trace",
    "Query",
    "Method",
    "MethodFunc",
    "Handle",
    "HandleFunc",
    "Route",
    "Group",
    "Mount",
    "With",
    "GET",
    "POST",
    "PUT",
    "DELETE",
    "PATCH",
    "HEAD",
    "OPTIONS",
    "CONNECT",
    "TRACE",
    "Any",
    "Match",
    "Add",
    "PathPrefix",
    "Path",
    "Methods",
    "Name",
    "Subrouter",
    "NewRoute",
    "Handler",
    "HandlerFunc",
    "Run",
    "RunTLS",
    "Start",
    "StartTLS",
    "ServeHTTP",
    "Routes",
    "Walk",
    "Static",
    "StaticFile",
    "StaticFS",
    "StaticFileFS",
    "Host",
    "Headers",
    "Queries",
];

/// The methods of a router that take a handler and are not in `ROUTER_METHODS`.
const HANDLER_METHODS: [&str; 7] = [
    "NotFound",
    "MethodNotAllowed",
    "NoRoute",
    "NoMethod",
    "RouteNotFound",
    "Use",
    "Pre",
];

/// The use of the result of a factory, from the weakest to the strongest.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum FactoryUse {
    /// Each call serves the result as the root, or only registers on it.
    Served,
    /// A call gives the result to `Mount`, and no call is `Attached`.
    Mounted,
    /// A call attaches the result in another way, or the walk cannot classify the call.
    Attached,
}

impl FactoryUse {
    fn from_attached(attached: bool) -> Self {
        if attached {
            Self::Attached
        } else {
            Self::Served
        }
    }
}

/// The mounted handler of a call `router.Mount(pattern, handler)`.
fn mount_argument<'t, 's>(call: Node<'t>, text: &dyn Fn(Node<'t>) -> &'s str) -> Option<Node<'t>> {
    let function = call
        .child_by_field_name("function")
        .filter(|function| function.kind() == "selector_expression")?;
    if text(function.child_by_field_name("field")?) != "Mount" {
        return None;
    }
    match syntax::items(call.child_by_field_name("arguments")?).as_slice() {
        [_, mounted] => Some(*mounted),
        _ => None,
    }
}

/// The factories of the repository with a call that attaches the result, or that the
/// walk cannot classify. A factory is a function or a method that returns a router. A call
/// serves the result as the root, or it attaches it to a parent. One pass over the files
/// that call a factory gives the facts for the whole analysis.
#[derive(Default)]
pub(super) struct CallSites {
    /// The use of each factory that a call attaches, by the key of its symbol.
    uses: HashMap<String, FactoryUse>,
    /// The keys of the functions that a reference names anywhere in the repository.
    referenced: HashSet<String>,
}

impl CallSites {
    fn factory_use(&self, key: &str) -> FactoryUse {
        self.uses.get(key).copied().unwrap_or(FactoryUse::Served)
    }

    pub(super) fn is_referenced(&self, key: &str) -> bool {
        self.referenced.contains(key)
    }

    /// The facts for all Go files. One walk of the files of each directory finds the names
    /// of each package, the factories, the names that each file mentions, and the facts of
    /// the router types. The search for the factories of a file reads the names of its
    /// package, so the trees of one directory are in use together, and only those. The
    /// factories and the router types are known only after the first walk of all files, so
    /// one second walk reads each file that calls a factory or needs a router type, in order.
    pub(super) fn build(files: &[FileSymbols], trees: &dyn TreeSource) -> GoPackages {
        // A factory is a symbol of a Go file that imports a framework, so the names of the
        // symbols of these files contain the names of the factories. The first walk keeps
        // the mentions of these names before it knows the factories.
        let symbol_names: HashSet<&str> = files
            .iter()
            .filter(|file| file.language == Language::Go && imports_a_framework(file))
            .flat_map(|file| &file.symbols)
            .map(|symbol| symbol.name.as_str())
            .collect();
        // For each Go file with a tree, the symbol names that it mentions without a call.
        let mut mentioned: Vec<Option<HashSet<&str>>> = vec![None; files.len()];
        let referenced: HashSet<String> = files
            .iter()
            .filter(|file| file.language == Language::Go)
            .flat_map(|file| &file.references)
            .flat_map(|reference| reference.resolution.candidates.iter())
            .map(|key| key.to_string())
            .collect();
        let mut factories: HashSet<String> = HashSet::new();
        let mut wrappers: HashSet<String> = HashSet::new();
        let mut raw_wrapper_types: Vec<(String, String)> = Vec::new();
        // Each type has its package, the directory, and its name. The count is the number of
        // declarations of the key. The alias has the name of its base type, and tells if
        // the base type cannot be read as a name of the same package.
        let mut types: TypeTable = HashMap::new();
        // The Go files of each directory, in the order of their positions. The order of the
        // directories does not change a result: each table that the walk fills has the
        // directory in its key, or is a set.
        let mut wrapper_facts = super::go_wrappers::WrapperFacts::new(files);
        let mut by_directory: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (position, file) in files.iter().enumerate() {
            if file.language == Language::Go {
                by_directory
                    .entry(directory_of(&file.file))
                    .or_default()
                    .push(position);
            }
        }
        let mut package_names: HashMap<(String, String), Arc<HashSet<String>>> = HashMap::new();
        for (directory, positions) in &by_directory {
            let parsed: Vec<(usize, TreeRef<'_>, String)> = positions
                .iter()
                .filter_map(|position| {
                    let tree = trees.transient_tree(*position)?;
                    let package = package_name(tree.root_node(), &tree.source);
                    Some((*position, tree, package))
                })
                .collect();
            let mut sets: HashMap<&str, HashSet<String>> = HashMap::new();
            for (_, tree, package) in &parsed {
                declared_names(
                    tree.root_node(),
                    &tree.source,
                    sets.entry(package).or_default(),
                );
            }
            let sets: HashMap<&str, Arc<HashSet<String>>> = sets
                .into_iter()
                .map(|(package, names)| (package, Arc::new(names)))
                .collect();
            for (position, tree, package) in &parsed {
                let (position, file) = (*position, &files[*position]);
                mentioned[position] = Some(Self::mentions(
                    tree.root_node(),
                    &tree.source,
                    &symbol_names,
                ));
                let context = Context::new(position, tree, file, files, trees, &[]);
                let _ = context.go_declared.set(Arc::clone(&sets[package.as_str()]));
                for (name, alias) in collect_aliases(tree.root_node(), &tree.source) {
                    let entry = types
                        .entry((directory.to_string(), name))
                        .or_insert((0, None));
                    entry.0 += 1;
                    entry.1 = alias;
                }
                for (key, wrapper) in factory_keys(&context, tree.root_node()) {
                    if let Some(kind) = wrapper {
                        wrappers.insert(key.clone());
                        raw_wrapper_types.push((key.clone(), kind));
                    }
                    factories.insert(key);
                }
                wrapper_facts.read(position, &context, tree.root_node());
            }
            for (package, names) in sets {
                package_names.insert((directory.to_string(), package.to_string()), names);
            }
        }
        let names = PackageNames {
            by_package: package_names,
        };
        let mut blocked = HashSet::new();
        let mut memo: HashMap<(String, String), Option<String>> = HashMap::new();
        let mut wrapper_types: Vec<(String, String, String)> = Vec::new();
        for (key, kind) in raw_wrapper_types {
            let directory = directory_of(key.split('#').next().unwrap_or("")).to_string();
            let bare = kind.trim_start_matches(['*', '&']);
            let bare = bare.split('[').next().unwrap_or(bare);
            // A type of another package is not read, so the use of its values is not known.
            let resolved = if bare.contains('.') {
                None
            } else {
                resolve_alias(&types, &mut memo, &directory, bare)
            };
            match resolved {
                Some(base) => wrapper_types.push((key, directory, base)),
                None => {
                    blocked.insert(key);
                }
            }
        }
        let mut wrapper_walk = wrapper_facts.into_walk();
        // The calls of the factories in each file that the first walk read, by position.
        let mut sites_by_file: BTreeMap<usize, Vec<(&Reference, Vec<&str>)>> = BTreeMap::new();
        let mut by_name: HashMap<&str, Vec<&str>> = HashMap::new();
        if !factories.is_empty() {
            // A wrapper type can define a method that hides a method of the router, or that
            // serves the requests in another way. Then its values are not routers.
            let mut hiding: HashSet<(String, String)> = HashSet::new();
            for file in files.iter().filter(|file| file.language == Language::Go) {
                let directory = directory_of(&file.file);
                for symbol in file.symbols.iter().filter(|symbol| {
                    symbol.is_callable()
                        && (ROUTER_METHODS.contains(&symbol.name.as_str())
                            || matches!(symbol.name.as_str(), "Use" | "Pre" | "ServeHTTP"))
                }) {
                    let Some(kind) = symbol
                        .receiver_type
                        .as_deref()
                        .or(symbol.container.as_deref())
                    else {
                        continue;
                    };
                    if let Some(base) = resolve_alias(&types, &mut memo, directory, type_name(kind))
                    {
                        hiding.insert((directory.to_string(), base));
                    }
                }
            }
            for (key, directory, name) in &wrapper_types {
                if hiding.contains(&(directory.clone(), name.clone())) {
                    blocked.insert(key.clone());
                }
            }
            for symbol in files
                .iter()
                .filter(|file| file.language == Language::Go)
                .flat_map(|file| &file.symbols)
                .filter(|symbol| factories.contains(&*symbol.key))
            {
                by_name.entry(&symbol.name).or_default().push(&symbol.key);
            }
        }
        let mut mounted: HashSet<String> = HashSet::new();
        let mut blocked_names: HashSet<&str> = HashSet::new();
        for (position, file) in files.iter().enumerate() {
            if factories.is_empty() || file.language != Language::Go {
                continue;
            }
            let sites: Vec<(&Reference, Vec<&str>)> = file
                .references
                .iter()
                .filter_map(|reference| {
                    let keys: Vec<&str> = reference
                        .resolution
                        .candidates
                        .iter()
                        .map(|key| &**key)
                        .filter(|key| factories.contains(*key))
                        .collect();
                    (!keys.is_empty()).then_some((reference, keys))
                })
                .collect();
            let Some(mentions) = &mentioned[position] else {
                blocked.extend(
                    sites
                        .iter()
                        .flat_map(|(_, keys)| keys)
                        .map(|key| key.to_string()),
                );
                continue;
            };
            blocked_names.extend(mentions.iter().filter(|name| by_name.contains_key(*name)));
            if !sites.is_empty() {
                sites_by_file.insert(position, sites);
            }
        }
        let mut second: Vec<usize> = sites_by_file
            .keys()
            .copied()
            .chain(wrapper_walk.relevant().iter().copied())
            .collect();
        second.sort_unstable();
        second.dedup();
        for position in second {
            let file = &files[position];
            let sites = sites_by_file.remove(&position);
            let Some(tree) = trees.transient_tree(position) else {
                blocked.extend(
                    sites
                        .iter()
                        .flatten()
                        .flat_map(|(_, keys)| keys)
                        .map(|key| key.to_string()),
                );
                continue;
            };
            let context = Context::new(position, &tree, file, files, trees, &[]);
            let package = (
                directory_of(&file.file).to_string(),
                package_name(tree.root_node(), &tree.source),
            );
            let _ = context.go_declared.set(names.names(&package));
            if let Some(sites) = sites {
                let ends: HashSet<usize> = sites
                    .iter()
                    .map(|(reference, _)| reference.name_range.end_byte)
                    .collect();
                let root = tree.root_node();
                let own_index = FileUses::new(root, &tree.source, file, &context, false, &ends);
                let mut other_index: Option<FileUses<'_, '_>> = None;
                for (reference, keys) in sites {
                    let strict = keys.iter().any(|key| wrappers.contains(*key));
                    // A registration in the file of the factory has an order that the walk
                    // reads.
                    let same_file = keys
                        .iter()
                        .all(|key| key.split('#').next() == Some(file.file.as_str()));
                    let index = if same_file {
                        &own_index
                    } else {
                        &*other_index.get_or_insert_with(|| {
                            FileUses::new(root, &tree.source, file, &context, true, &ends)
                        })
                    };
                    let found = index.use_of(reference.name_range.end_byte, strict);
                    if found == FactoryUse::Mounted {
                        mounted.extend(keys.into_iter().map(str::to_string));
                    } else if found == FactoryUse::Attached {
                        blocked.extend(keys.into_iter().map(str::to_string));
                    }
                }
            }
            if wrapper_walk.relevant().binary_search(&position).is_ok() {
                wrapper_walk.walk(position, &context, tree.root_node());
            }
        }
        for name in blocked_names {
            if let Some(keys) = by_name.get(name) {
                blocked.extend(keys.iter().map(|key| key.to_string()));
            }
        }
        let uses = mounted
            .into_iter()
            .map(|key| (key, FactoryUse::Mounted))
            .chain(blocked.into_iter().map(|key| (key, FactoryUse::Attached)))
            .collect();
        GoPackages {
            names,
            call_sites: Self { uses, referenced },
            wrappers: wrapper_walk.finish(),
        }
    }

    /// The names of `known` that the file mentions without a call. A function value, a
    /// method value, and an argument that is a function are such mentions. A mention can
    /// name another function of the same name, and the result stays safe.
    fn mentions<'m>(root: Node<'_>, source: &[u8], known: &HashSet<&'m str>) -> HashSet<&'m str> {
        let mut found = HashSet::new();
        // Each node with its parent and the parent of its parent. `Node::parent` searches
        // down from the root, so in a deep tree a call for each name costs quadratic time.
        let mut pending = vec![(root, None, None)];
        while let Some((node, parent, grandparent)) = pending.pop() {
            if matches!(node.kind(), "identifier" | "field_identifier") {
                let name = std::str::from_utf8(&source[node.byte_range()]).unwrap_or("");
                if let Some(known) = known.get(name) {
                    if !Self::is_declaration_or_callee(node, parent, grandparent) {
                        found.insert(*known);
                    }
                }
            }
            let mut cursor = node.walk();
            pending.extend(
                node.named_children(&mut cursor)
                    .map(|child| (child, Some(node), parent)),
            );
        }
        found
    }

    fn is_declaration_or_callee(
        node: Node<'_>,
        parent: Option<Node<'_>>,
        grandparent: Option<Node<'_>>,
    ) -> bool {
        let Some(parent) = parent else {
            return false;
        };
        match parent.kind() {
            "function_declaration" | "method_declaration" => {
                parent.child_by_field_name("name") == Some(node)
            }
            "call_expression" => parent.child_by_field_name("function") == Some(node),
            "selector_expression" => {
                parent.child_by_field_name("field") == Some(node)
                    && grandparent.is_some_and(|call| {
                        call.kind() == "call_expression"
                            && call.child_by_field_name("function") == Some(parent)
                    })
            }
            _ => false,
        }
    }
}

/// The use of the result of a call.
#[derive(Clone, Copy)]
enum ResultUse<'t> {
    /// The use when a call of a method of the router is a use as a router, and the use when it is
    /// not. See `FileUses::bad_strict`.
    Known {
        loose: FactoryUse,
        strict: FactoryUse,
    },
    /// The call gives the value of a new local variable. The uses of the name between the two
    /// bytes decide.
    Local {
        name: &'t str,
        from: usize,
        to: usize,
    },
}

/// The innermost nodes around a node of the walk.
#[derive(Clone, Copy, Default)]
struct Enclosing<'t> {
    literal: Option<Node<'t>>,
    block: Option<Node<'t>>,
}

/// The uses of the variables and of the results of calls of one file that the classification of
/// a call site needs.
struct FileUses<'t, 'c> {
    source: &'t [u8],
    /// The context of the file. It tells if a local name hides a package name.
    context: &'c Context<'t>,
    http: Vec<String>,
    /// The start of each use of a name that is not a use as a router, by name, in order.
    bad: HashMap<String, Vec<usize>>,
    /// The same, when any method of the router counts as a bad use. A wrapper type can
    /// shadow a method of the router.
    bad_strict: HashMap<String, Vec<usize>>,
    /// The start of each use of a name as the mounted handler of `Mount`, by name, in order.
    mounts: HashMap<String, Vec<usize>>,
    /// A call that registers a route on the result is a use that the walk cannot order. A
    /// file that does not declare the factory uses this mode.
    registrations_block: bool,
    /// The use of the result of each call site, by the end of the name of the callee.
    results: HashMap<usize, ResultUse<'t>>,
    /// The mounted handler of each `Mount` call that the walk read, by node id.
    mounted: HashSet<usize>,
    /// The declaration and the name that receive a value, by the node id of the value. A
    /// declaration with another number of names than of values is not here.
    targets: HashMap<usize, (Node<'t>, Node<'t>)>,
}

impl<'t, 'c> FileUses<'t, 'c> {
    fn new(
        root: Node<'t>,
        source: &'t [u8],
        file: &FileSymbols,
        context: &'c Context<'t>,
        registrations_block: bool,
        sites: &HashSet<usize>,
    ) -> Self {
        let mut uses = Self {
            registrations_block,
            source,
            context,
            http: package_names(file, |module| module == "net/http", "http"),
            bad: HashMap::new(),
            bad_strict: HashMap::new(),
            mounts: HashMap::new(),
            results: HashMap::new(),
            mounted: HashSet::new(),
            targets: HashMap::new(),
        };
        // The walk keeps the ancestors of each node. `Node::parent` searches down from the root,
        // so a call for each name costs time in proportion to the depth.
        let mut ancestors: Vec<Node<'t>> = Vec::new();
        let mut pending = vec![(root, 0, Enclosing::default())];
        while let Some((node, depth, around)) = pending.pop() {
            ancestors.truncate(depth);
            let mut inside = around;
            match node.kind() {
                "composite_literal" => inside.literal = Some(node),
                "block" => inside.block = Some(node),
                "short_var_declaration" | "var_spec" | "assignment_statement" => {
                    uses.note_targets(node);
                }
                "call_expression" => {
                    let mounted = mount_argument(node, &|name| uses.text(name));
                    uses.mounted.extend(mounted.map(|mounted| mounted.id()));
                    let site = node
                        .child_by_field_name("function")
                        .map(|function| function.end_byte())
                        .filter(|end| sites.contains(end));
                    if let Some(end) = site {
                        let found = uses.result_use(node, &ancestors, around);
                        uses.results.insert(end, found);
                    }
                }
                _ => {}
            }
            let found = if node.kind() == "identifier" {
                uses.variable_use(node, &ancestors, around.literal, true)
            } else {
                FactoryUse::Served
            };
            if found == FactoryUse::Mounted {
                uses.mounts
                    .entry(uses.text(node).to_string())
                    .or_default()
                    .push(node.start_byte());
            } else if found == FactoryUse::Attached {
                let name = uses.text(node).to_string();
                if uses.variable_use(node, &ancestors, around.literal, false)
                    == FactoryUse::Attached
                {
                    uses.bad
                        .entry(name.clone())
                        .or_default()
                        .push(node.start_byte());
                }
                uses.bad_strict
                    .entry(name)
                    .or_default()
                    .push(node.start_byte());
            }
            let mut cursor = node.walk();
            let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();
            pending.extend(
                children
                    .into_iter()
                    .rev()
                    .map(|child| (child, depth + 1, inside)),
            );
            ancestors.push(node);
        }
        uses
    }

    /// Notes the name that receives each value of a declaration or an assignment.
    fn note_targets(&mut self, declaration: Node<'t>) {
        let is_spec = declaration.kind() == "var_spec";
        let values = declaration.child_by_field_name(if is_spec { "value" } else { "right" });
        let Some(values) = values.map(syntax::items) else {
            return;
        };
        let names: Vec<Node<'t>> = if is_spec {
            let mut cursor = declaration.walk();
            declaration
                .children_by_field_name("name", &mut cursor)
                .collect()
        } else {
            declaration
                .child_by_field_name("left")
                .map(syntax::items)
                .unwrap_or_default()
        };
        if names.len() == values.len() {
            let targets = values.iter().zip(names);
            self.targets
                .extend(targets.map(|(value, name)| (value.id(), (declaration, name))));
        }
    }

    /// A value, or the outer of the parentheses around it, and its parent. `up` gives the
    /// ancestors of the value, from the innermost.
    fn unwrapped_parent(
        value: Node<'t>,
        up: &mut impl Iterator<Item = Node<'t>>,
    ) -> (Node<'t>, Option<Node<'t>>) {
        let mut child = value;
        loop {
            match up.next() {
                Some(found) if found.kind() == "parenthesized_expression" => child = found,
                parent => return (child, parent),
            }
        }
    }

    fn text(&self, node: Node<'t>) -> &'t str {
        std::str::from_utf8(&self.source[node.byte_range()]).unwrap_or("")
    }

    /// Tells if a call serves its argument as the root handler of a server.
    fn is_sink(&self, call: Option<Node<'t>>) -> bool {
        let Some(function) = call
            .filter(|call| call.kind() == "call_expression")
            .and_then(|call| call.child_by_field_name("function"))
            .filter(|function| function.kind() == "selector_expression")
        else {
            return false;
        };
        let (Some(operand), Some(field)) = (
            function.child_by_field_name("operand"),
            function.child_by_field_name("field"),
        ) else {
            return false;
        };
        matches!(
            self.text(field),
            "ListenAndServe" | "ListenAndServeTLS" | "Serve" | "ServeTLS"
        ) && self.http.iter().any(|name| name == self.text(operand))
            && !self.context.is_go_shadowed(operand)
    }

    /// Tells if a selector is a call of a method that registers a route, or that serves the
    /// router, on the node. A call that adds middleware changes the guards of the routes.
    fn is_router_call(
        &self,
        selector: Node<'t>,
        operand: Node<'t>,
        call: Option<Node<'t>>,
    ) -> bool {
        const SERVING: [&str; 7] = [
            "Run",
            "RunTLS",
            "Start",
            "StartTLS",
            "ServeHTTP",
            "Routes",
            "Walk",
        ];
        selector.child_by_field_name("operand") == Some(operand)
            && call.is_some_and(|call| {
                call.kind() == "call_expression"
                    && call.child_by_field_name("function") == Some(selector)
            })
            && selector.child_by_field_name("field").is_some_and(|field| {
                let name = self.text(field);
                SERVING.contains(&name)
                    || (!self.registrations_block && ROUTER_METHODS.contains(&name))
            })
    }

    /// Tells if a literal is an `http.Server`, which serves its handler as the root.
    fn is_server_literal(&self, literal: Node<'t>) -> bool {
        let Some(kind) = literal
            .child_by_field_name("type")
            .filter(|kind| kind.kind() == "qualified_type")
        else {
            return false;
        };
        let (Some(package), Some(name)) = (
            kind.child_by_field_name("package"),
            kind.child_by_field_name("name"),
        ) else {
            return false;
        };
        self.text(name) == "Server"
            && self.http.iter().any(|known| known == self.text(package))
            && !self.context.is_go_shadowed(package)
    }

    /// The use of an argument of a call: the root handler of a server, the handler of a mount,
    /// or a use that the walk does not follow.
    fn argument_use(&self, argument: Node<'t>, call: Option<Node<'t>>) -> FactoryUse {
        if self.is_sink(call) {
            FactoryUse::Served
        } else if self.mounted.contains(&argument.id()) {
            FactoryUse::Mounted
        } else {
            FactoryUse::Attached
        }
    }

    /// The use of a name, if the name holds a router. A use that the walk understands is a
    /// receiver of a call, the root handler of a server, or the handler of a mount.
    /// `ancestors` holds the ancestors of the node, with its parent last, and `literal` is the
    /// innermost composite literal around the node.
    fn variable_use(
        &self,
        node: Node<'t>,
        ancestors: &[Node<'t>],
        literal: Option<Node<'t>>,
        strict: bool,
    ) -> FactoryUse {
        let mut up = ancestors.iter().rev().copied();
        let (child, parent) = Self::unwrapped_parent(node, &mut up);
        let Some(parent) = parent else {
            return FactoryUse::Served;
        };
        let grand = up.next();
        let attached = match parent.kind() {
            "selector_expression" => strict || !self.is_router_call(parent, child, grand),
            "argument_list" => return self.argument_use(child, grand),
            "var_spec" => parent.child_by_field_name("value") == Some(child),
            "expression_list" => {
                let Some(grand) = grand else {
                    return FactoryUse::Served;
                };
                match grand.kind() {
                    "short_var_declaration" | "assignment_statement" => {
                        grand.child_by_field_name("left") != Some(parent)
                    }
                    "var_spec" => grand.child_by_field_name("value") == Some(parent),
                    _ => true,
                }
            }
            "literal_element" | "keyed_element" | "literal_value" => {
                !literal.is_some_and(|literal| self.is_server_literal(literal))
            }
            "block" | "statement_list" | "expression_statement" | "source_file" => false,
            _ => true,
        };
        FactoryUse::from_attached(attached)
    }

    /// The use of the result of a call. `ancestors` holds the ancestors of the call, with its
    /// parent last, and `around` the innermost nodes around the call.
    fn result_use(
        &self,
        call: Node<'t>,
        ancestors: &[Node<'t>],
        around: Enclosing<'t>,
    ) -> ResultUse<'t> {
        let one = |found| ResultUse::Known {
            loose: found,
            strict: found,
        };
        let mut up = ancestors.iter().rev().copied();
        let (value, parent) = Self::unwrapped_parent(call, &mut up);
        let Some(parent) = parent else {
            return one(FactoryUse::Attached);
        };
        match parent.kind() {
            "expression_statement" => one(FactoryUse::Served),
            "selector_expression" => {
                let is_router = self.is_router_call(parent, value, up.next());
                ResultUse::Known {
                    loose: FactoryUse::from_attached(!is_router),
                    strict: FactoryUse::Attached,
                }
            }
            "argument_list" => one(self.argument_use(value, up.next())),
            "literal_element" | "keyed_element" => {
                let serves = around
                    .literal
                    .is_some_and(|literal| self.is_server_literal(literal));
                one(FactoryUse::from_attached(!serves))
            }
            "expression_list" => self.assignment_use(value, around.block),
            _ => one(FactoryUse::Attached),
        }
    }

    /// The use of a call in a list of values. A local variable that only receives calls, or the
    /// blank name, does not attach the result.
    fn assignment_use(&self, value: Node<'t>, block: Option<Node<'t>>) -> ResultUse<'t> {
        let one = |found| ResultUse::Known {
            loose: found,
            strict: found,
        };
        let Some((declaration, target)) = self.targets.get(&value.id()).copied() else {
            return one(FactoryUse::Attached);
        };
        let name = self.text(target);
        if name == "_" {
            return one(FactoryUse::Served);
        }
        match block.filter(|_| declaration.kind() != "assignment_statement") {
            Some(block) => ResultUse::Local {
                name,
                from: declaration.end_byte(),
                to: block.end_byte(),
            },
            None => one(FactoryUse::Attached),
        }
    }

    /// The use of the result of the call site whose callee has a name that ends at this byte.
    fn use_of(&self, end: usize, strict: bool) -> FactoryUse {
        let (name, from, to) = match self.results.get(&end) {
            None => return FactoryUse::Attached,
            Some(ResultUse::Known { strict: found, .. }) if strict => return *found,
            Some(ResultUse::Known { loose, .. }) => return *loose,
            Some(ResultUse::Local { name, from, to }) => (*name, *from, *to),
        };
        let is_used = |uses: &HashMap<String, Vec<usize>>| {
            uses.get(name).is_some_and(|starts| {
                let first = starts.partition_point(|start| *start <= from);
                starts.get(first).is_some_and(|start| *start < to)
            })
        };
        if is_used(if strict { &self.bad_strict } else { &self.bad }) {
            FactoryUse::Attached
        } else if is_used(&self.mounts) {
            FactoryUse::Mounted
        } else {
            FactoryUse::Served
        }
    }
}

/// The keys of the functions and the methods of a file that return a router that they made.
/// The walk does not read the calls of the repository for this result.
pub(super) fn factory_keys(context: &Context<'_>, root: Node<'_>) -> Vec<(String, Option<String>)> {
    match Routes::new(context, true) {
        Some(mut routes) => {
            routes.run(root);
            routes.factory_keys
        }
        None => Vec::new(),
    }
}

pub(super) fn collect(context: &Context<'_>, root: Node<'_>, out: &mut Vec<Draft>) {
    if let Some(mut routes) = Routes::new(context, false) {
        routes.run(root);
        routes.finish(out);
    }
}

impl<'c, 'a, 't> Routes<'c, 'a, 't> {
    fn new(context: &'c Context<'a>, dry: bool) -> Option<Self> {
        let packages: Vec<(String, Framework)> = Framework::ALL
            .into_iter()
            .flat_map(|framework| {
                context
                    .go_package_names(framework)
                    .into_iter()
                    .map(move |name| (name, framework))
            })
            .collect();
        if packages.is_empty() {
            return None;
        }
        Some(Self {
            context,
            packages,
            routers: Vec::new(),
            records: Vec::new(),
            scopes: Scopes::new(),
            consumed: HashSet::new(),
            branches: Vec::new(),
            branch_tree: BranchTree::default(),
            helper_branches: HashMap::new(),
            helper_bodies: HashSet::new(),
            method_bodies: HashMap::new(),
            body_keys: HashMap::new(),
            anchors: Vec::new(),
            guard_sites: Vec::new(),
            route_calls: HashMap::new(),
            functions: HashMap::new(),
            walked: HashSet::new(),
            in_progress: HashSet::new(),
            cyclic: HashSet::new(),
            summaries: HashMap::new(),
            fresh_of: HashMap::new(),
            routed_owners: HashSet::new(),
            routed_factories: HashSet::new(),
            fresh_calls: HashMap::new(),
            registered_fresh: HashSet::new(),
            returned_of: HashMap::new(),
            components: HashMap::new(),
            attached: HashSet::new(),
            mounted_factories: BTreeSet::new(),
            returned_handlers: Vec::new(),
            linked: HashSet::new(),
            owners: 0,
            frames: Vec::new(),
            mounts: HashSet::new(),
            mounted: HashSet::new(),
            tree: Vec::new(),
            made_cache: HashMap::new(),
            prefix_next: false,
            omit_next: false,
            mount_next: false,
            matcher_next: false,
            factory_depth: 0,
            reading_callees: false,
            eval_memo: HashMap::new(),
            scanned: HashSet::new(),
            dry,
            function_key: None,
            factory_keys: Vec::new(),
            subrouter_operands: HashSet::new(),
        })
    }
}

struct Routes<'c, 'a, 't> {
    context: &'c Context<'a>,
    /// The ids of the calls that `is_subrouter_operand` accepts.
    subrouter_operands: HashSet<usize>,
    packages: Vec<(String, Framework)>,
    routers: Vec<Router>,
    records: Vec<Record>,
    scopes: Scopes,
    consumed: HashSet<usize>,
    /// The branches around the current node, from outer to inner.
    branches: Vec<BranchId>,
    branch_tree: BranchTree,
    /// The branch of the body of each named function of the file.
    helper_branches: HashMap<String, BranchId>,
    helper_bodies: HashSet<BranchId>,
    /// The bodies of the methods of the file, by the name of the method.
    method_bodies: HashMap<String, Vec<BranchId>>,
    /// The key of the symbol of each body.
    body_keys: HashMap<BranchId, Option<String>>,
    /// The place at which the code of each branch surely runs. See `helper_anchors`.
    anchors: Vec<BranchId>,
    /// Each call that added middleware. `settle_branches` decides if it is conditional, because
    /// the calls of a helper are known only after the walk.
    guard_sites: Vec<GuardSite>,
    /// The router that a call of `Route` made, by the node of the call.
    route_calls: HashMap<usize, usize>,
    functions: HashMap<String, Node<'t>>,
    /// The functions that the walk read. A call can read a function before its declaration.
    walked: HashSet<String>,
    /// The functions that the walk reads at this time. A recursive call has no summary.
    in_progress: HashSet<String>,
    /// The functions that a call of themselves reaches. They have no summary.
    cyclic: HashSet<String>,
    /// The summary of each function that the walk read, or none.
    summaries: HashMap<String, Option<Summary>>,
    /// The factory that made a router for a call, by router.
    fresh_of: HashMap<usize, String>,
    /// The owners of the routers that have a record.
    routed_owners: HashSet<usize>,
    /// The factories that register a route on a router that they make.
    routed_factories: HashSet<String>,
    /// The number of calls of each factory that the walk read, and the factories that got a
    /// registration on the result of a call.
    fresh_calls: HashMap<String, usize>,
    registered_fresh: HashSet<String>,
    /// The router that a factory with a summary returns.
    returned_of: HashMap<String, usize>,
    /// The routers of the returned router of each factory, and the routers that join to it.
    components: HashMap<String, Vec<usize>>,
    /// The factories whose result a call can attach to a parent. Their own routes have
    /// paths that depend on the call. See `place_factories`.
    attached: HashSet<String>,
    /// The factories whose result a `Mount` of chi attaches, and that no other use attaches.
    mounted_factories: BTreeSet<String>,
    /// The chi sub-routers that a function returns without their parent.
    returned_handlers: Vec<usize>,
    /// The arguments of the calls of `Mount` that joined a router to its parent, by node id.
    linked: HashSet<usize>,
    owners: usize,
    frames: Vec<Frame>,
    /// The mounts that the walk made: the child, the parent, and the prefix.
    mounts: HashSet<(usize, usize, String)>,
    /// The routers that a mount attached. Each router is in a tree of the forest.
    mounted: HashSet<usize>,
    tree: Vec<usize>,
    /// Whether the router and each router above it came from the function that made it.
    made_cache: HashMap<usize, bool>,
    prefix_next: bool,
    omit_next: bool,
    mount_next: bool,
    matcher_next: bool,
    /// The number of factories around the current node that a call reads.
    factory_depth: usize,
    /// The walk is in `read_callees`.
    reading_callees: bool,
    /// The router that each call gave, by the id of the node.
    eval_memo: HashMap<usize, Option<usize>>,
    /// The calls of the chains that the walk read from their last call.
    scanned: HashSet<usize>,
    /// The walk only finds the factories. It does not read the calls of the repository.
    dry: bool,
    /// The key of the function that the walk reads.
    function_key: Option<String>,
    factory_keys: Vec<(String, Option<String>)>,
}

impl<'c, 'a, 't> Routes<'c, 'a, 't> {
    fn text(&self, node: Node<'t>) -> &'a str {
        self.context.text(node)
    }

    fn named_children(node: Node<'t>) -> Vec<Node<'t>> {
        syntax::items(node)
    }

    fn run(&mut self, root: Node<'t>) {
        self.subrouter_operands = self.find_subrouter_operands(root);
        let children = Self::named_children(root);
        for child in &children {
            if child.kind() == "function_declaration" {
                if let Some(name) = child.child_by_field_name("name") {
                    self.functions.insert(self.text(name).to_string(), *child);
                }
            }
        }
        for child in children
            .iter()
            .filter(|child| child.kind() == "var_declaration")
        {
            self.visit(*child);
        }
        for name in self.assigned_globals(root) {
            if self.scopes.scope_of(&name) == Some(0) {
                self.scopes.insert(0, &name, None);
            }
        }
        for child in children
            .iter()
            .filter(|child| child.kind() != "var_declaration")
        {
            self.visit(*child);
        }
        self.settle_branches(root);
    }

    /// Gives each record and link the body of its function, and marks the middleware that does
    /// not run whenever its router exists.
    fn settle_branches(&mut self, root: Node<'t>) {
        let bodies = self.branch_tree.bodies(&self.helper_bodies);
        let anchors = self.helper_anchors(root);
        for record in &mut self.records {
            record.body = bodies[record.branch];
        }
        for router in &mut self.routers {
            for link in &mut router.links {
                link.body = bodies[link.branch];
            }
        }
        for site in std::mem::take(&mut self.guard_sites) {
            let router = &mut self.routers[site.router];
            router.guard_bodies.add(bodies[site.branch]);
            let place = anchors[site.branch];
            if site.recovered {
                // No route sees the guard surely, so no place gives relief.
                router.conditional_place = GuardBodies::Several;
            } else if place == anchors[router.created_in] {
                continue;
            } else {
                router.conditional_place.add(Some(place));
            }
            if site.before_routing {
                router.pre_conditional = true;
            } else {
                router.conditional_from = router.conditional_from.min(site.added_at);
            }
        }
        self.anchors = anchors;
    }

    /// The place at which the code of each branch surely runs. The top of the body of a function
    /// or a method runs whenever the top of the body of its caller runs only when all of these
    /// are true: the function has one use in the repository, that use is a direct call in this
    /// file, the call is at the top of the body of the caller (in no branch, loop, closure,
    /// `defer`, `go`, right operand of `&&` or `||`, update of a `for` clause, or statement
    /// after one that can leave its list), and the same holds for the caller. A method call names a method of the
    /// file only when the file has one method of that name. Each other branch is its own place.
    fn helper_anchors(&self, root: Node<'t>) -> Vec<BranchId> {
        #[derive(Clone, Copy, PartialEq)]
        enum Role {
            Callee,
            Declaration,
            Other,
        }
        // For each name: the number of mentions, and the start of the last one if it is a
        // direct call outside a closure, `defer`, and `go`.
        let mut functions: HashMap<&str, (usize, Option<usize>)> = HashMap::new();
        let mut methods: HashMap<&str, (usize, Option<usize>)> = HashMap::new();
        let mut pending = vec![(root, Role::Other, false)];
        while let Some((node, role, inside)) = pending.pop() {
            let callee = match node.kind() {
                "call_expression" => node.child_by_field_name("function"),
                "selector_expression" if role == Role::Callee => node.child_by_field_name("field"),
                _ => None,
            };
            let declared = match node.kind() {
                "function_declaration" | "method_declaration" => node.child_by_field_name("name"),
                _ => None,
            };
            let inner = inside
                || matches!(
                    node.kind(),
                    "func_literal" | "defer_statement" | "go_statement"
                );
            let mut cursor = node.walk();
            pending.extend(node.named_children(&mut cursor).map(|child| {
                let role = if Some(child) == callee {
                    Role::Callee
                } else if Some(child) == declared {
                    Role::Declaration
                } else {
                    Role::Other
                };
                (child, role, inner)
            }));
            let table = match node.kind() {
                "identifier"
                    if self.helper_branches.contains_key(self.text(node))
                        && !self.context.is_go_local(node) =>
                {
                    &mut functions
                }
                "field_identifier" if self.method_bodies.contains_key(self.text(node)) => {
                    &mut methods
                }
                _ => continue,
            };
            if role == Role::Declaration || self.context.go_in_dead_branch(node) {
                continue;
            }
            let mention = table.entry(self.text(node)).or_default();
            mention.0 += 1;
            mention.1 = (role == Role::Callee && !inside).then_some(node.start_byte());
        }
        let only_call = |mention: Option<&(usize, Option<usize>)>| match mention {
            Some((1, Some(start))) => Some(*start),
            _ => None,
        };
        let mut calls: Vec<(usize, BranchId)> = Vec::new();
        for (name, body) in &self.helper_branches {
            if let Some(start) = only_call(functions.get(name.as_str())) {
                calls.push((start, *body));
            }
        }
        for (name, bodies) in &self.method_bodies {
            if let ([body], Some(start)) =
                (bodies.as_slice(), only_call(methods.get(name.as_str())))
            {
                calls.push((start, *body));
            }
        }
        // The one use in the file must be the one use in the repository.
        calls.retain(|(_, body)| {
            self.body_keys
                .get(body)
                .and_then(Option::as_ref)
                .is_some_and(|key| self.context.go_use_count(key) == Some(1))
        });
        calls.sort_unstable();
        // The branch of each call.
        let mut caller: HashMap<BranchId, BranchId> = HashMap::new();
        let spans = self.branch_tree.by_start();
        let mut next = 0;
        let mut open: Vec<(usize, BranchId)> = Vec::new();
        for (start, body) in calls {
            while let Some(&(from, end, branch)) = spans.get(next) {
                if from > start {
                    break;
                }
                next += 1;
                while open.last().is_some_and(|(top_end, _)| *top_end <= from) {
                    open.pop();
                }
                open.push((end, branch));
            }
            while open.last().is_some_and(|(top_end, _)| *top_end <= start) {
                open.pop();
            }
            let branch = open.last().map_or(ALWAYS_RUNS, |(_, branch)| *branch);
            if branch == ALWAYS_RUNS || self.helper_bodies.contains(&branch) {
                caller.insert(body, branch);
            }
        }
        // Each body follows its callers to the first body that has no proved caller. A cycle
        // of calls proves nothing, so each body on it stays its own place.
        let count = self.branch_tree.parents.len();
        let mut anchors: Vec<BranchId> = (0..count).collect();
        let mut done = vec![false; count];
        for start in 0..count {
            if done[start] {
                continue;
            }
            let mut path = vec![start];
            let mut on_path: HashSet<BranchId> = HashSet::from([start]);
            let mut current = start;
            let end = loop {
                match caller.get(&current) {
                    Some(&above) if done[above] => break anchors[above],
                    Some(&above) if on_path.contains(&above) => {
                        for branch in &path {
                            anchors[*branch] = *branch;
                            done[*branch] = true;
                        }
                        path.clear();
                        break current;
                    }
                    Some(&above) => {
                        path.push(above);
                        on_path.insert(above);
                        current = above;
                    }
                    None => break current,
                }
            };
            for branch in path {
                anchors[branch] = end;
                done[branch] = true;
            }
        }
        anchors
    }

    /// The package-level variables that an assignment inside a function writes. The walk
    /// does not know when the function runs, so it does not trust their value.
    fn assigned_globals(&self, root: Node<'t>) -> HashSet<String> {
        let mut globals = HashSet::new();
        for declaration in Self::named_children(root)
            .into_iter()
            .filter(|child| child.kind() == "var_declaration")
        {
            for spec in go_var_specs(declaration) {
                let mut cursor = spec.walk();
                for name in spec.children_by_field_name("name", &mut cursor) {
                    globals.insert(self.text(name).to_string());
                }
            }
        }
        let mut written = HashSet::new();
        let mut pending: Vec<Node<'t>> = Self::named_children(root)
            .into_iter()
            .filter(|child| child.kind() != "var_declaration")
            .collect();
        while let Some(node) = pending.pop() {
            if node.kind() == "assignment_statement" {
                if let Some(left) = node.child_by_field_name("left") {
                    for target in Self::named_children(left) {
                        let name = self.text(target);
                        if target.kind() == "identifier" && globals.contains(name) {
                            written.insert(name.to_string());
                        }
                    }
                }
            }
            pending.extend(Self::named_children(node));
        }
        written
    }

    /// Reads a node and its descendants in source order. The walk keeps its own stack, so a
    /// deep expression or a long chain does not overflow the stack of the thread.
    fn visit(&mut self, root: Node<'t>) {
        let mut stack = vec![Step::Read(root)];
        while let Some(step) = stack.pop() {
            match step {
                Step::Read(node) => self.visit_one(node, &mut stack),
                Step::LeaveBlock => {
                    self.scopes.pop();
                }
                Step::EnterBranch(span) => self.enter_branch(span),
                Step::LeaveBranch => {
                    self.branches.pop();
                }
            }
        }
    }

    fn push_children(node: Node<'t>, skipped: Option<Node<'t>>, stack: &mut Vec<Step<'t>>) {
        let mut cursor = node.walk();
        let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();
        for child in children.into_iter().rev() {
            if Some(child) != skipped {
                stack.push(Step::Read(child));
            }
        }
    }

    fn push_branch(node: Node<'t>, stack: &mut Vec<Step<'t>>) {
        stack.push(Step::LeaveBranch);
        stack.push(Step::Read(node));
        stack.push(Step::EnterBranch((node.start_byte(), node.end_byte())));
    }

    /// Pushes the children of a node, with `branched` in a branch of its own.
    fn push_with_branch(node: Node<'t>, branched: Option<Node<'t>>, stack: &mut Vec<Step<'t>>) {
        for child in Self::named_children(node).into_iter().rev() {
            if Some(child) == branched {
                Self::push_branch(child, stack);
            } else {
                stack.push(Step::Read(child));
            }
        }
    }

    /// Pushes the statements of a list. The statements after a statement that can leave the
    /// list (see `Context::go_exit_nodes`) are in a branch that ends at the end of the list.
    fn push_statements(&self, node: Node<'t>, stack: &mut Vec<Step<'t>>) {
        let children = Self::named_children(node);
        let mut steps = Vec::with_capacity(children.len());
        let mut opened = 0;
        for (index, child) in children.iter().enumerate() {
            steps.push(Step::Read(*child));
            if let Some(next) = children
                .get(index + 1)
                .filter(|_| self.context.go_exit_nodes().contains(&child.id()))
            {
                steps.push(Step::EnterBranch((next.start_byte(), node.end_byte())));
                opened += 1;
            }
        }
        steps.extend((0..opened).map(|_| Step::LeaveBranch));
        stack.extend(steps.into_iter().rev());
    }

    fn current_branch(&self) -> BranchId {
        self.branches.last().copied().unwrap_or(ALWAYS_RUNS)
    }

    fn enter_branch(&mut self, span: (usize, usize)) {
        let branch = self.branch_tree.child_of(self.current_branch(), span);
        self.branches.push(branch);
    }

    fn visit_one(&mut self, node: Node<'t>, stack: &mut Vec<Step<'t>>) {
        match node.kind() {
            "function_declaration" | "method_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .filter(|_| node.kind() == "function_declaration")
                    .map(|name| self.text(name));
                self.walk_declared(node, name);
                return;
            }
            // A branch with a condition that is the word `false`, or the other branch of the
            // word `true`, never runs.
            "if_statement" => {
                let value = node
                    .child_by_field_name("condition")
                    .and_then(|condition| self.constant_condition(condition));
                let dead = match value {
                    Some(true) => node.child_by_field_name("alternative"),
                    Some(false) => node.child_by_field_name("consequence"),
                    None => None,
                };
                let arms = [
                    node.child_by_field_name("consequence"),
                    node.child_by_field_name("alternative"),
                ];
                let mut cursor = node.walk();
                let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();
                for child in children.into_iter().rev() {
                    if Some(child) == dead {
                        continue;
                    }
                    if value.is_none() && arms.contains(&Some(child)) {
                        Self::push_branch(child, stack);
                    } else {
                        stack.push(Step::Read(child));
                    }
                }
                return;
            }
            "expression_case" | "default_case" | "type_case" | "communication_case" => {
                stack.push(Step::LeaveBranch);
                Self::push_children(node, None, stack);
                stack.push(Step::EnterBranch((node.start_byte(), node.end_byte())));
                return;
            }
            "for_statement" => {
                let body = node.child_by_field_name("body");
                let dead = syntax::first_item(node)
                    .is_some_and(|first| self.constant_condition(first) == Some(false));
                let mut cursor = node.walk();
                let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();
                for child in children.into_iter().rev() {
                    if Some(child) != body {
                        stack.push(Step::Read(child));
                    } else if !dead {
                        Self::push_branch(child, stack);
                    }
                }
                return;
            }
            // The right side of `&&` and `||` and the update of a loop may not run.
            "binary_expression"
                if node
                    .child_by_field_name("operator")
                    .is_some_and(|operator| matches!(self.text(operator), "&&" | "||")) =>
            {
                Self::push_with_branch(node, node.child_by_field_name("right"), stack);
                return;
            }
            "statement_list" => {
                self.push_statements(node, stack);
                return;
            }
            "for_clause" => {
                Self::push_with_branch(node, node.child_by_field_name("update"), stack);
                return;
            }
            "func_literal" => {
                if !self.consumed.contains(&node.id()) {
                    self.enter_branch((node.start_byte(), node.end_byte()));
                    self.closure(node, None);
                    self.branches.pop();
                }
                return;
            }
            "block" => {
                self.scopes.push();
                stack.push(Step::LeaveBlock);
                Self::push_children(node, None, stack);
                return;
            }
            "short_var_declaration" | "assignment_statement" => self.assignment(node),
            "var_spec" => self.var_spec(node),
            "return_statement" => self.return_statement(node),
            "composite_literal" => self.literal_escapes(node),
            "call_expression" if !self.consumed.contains(&node.id()) => self.call(node),
            _ => {}
        }
        Self::push_children(node, None, stack);
    }

    /// The value of a condition that is the word `true` or the word `false`.
    fn constant_condition(&self, node: Node<'t>) -> Option<bool> {
        if !matches!(node.kind(), "identifier" | "true" | "false")
            || self.context.is_go_shadowed(node)
        {
            return None;
        }
        match self.text(node) {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    /// Reads the body of a function in a scope of its own, one time. `declared` is the name
    /// of the function. A pure function that returns a router it made gets a summary.
    fn walk_declared(&mut self, node: Node<'t>, declared: Option<&str>) {
        let mut branches = std::mem::take(&mut self.branches);
        if declared.is_none_or(|name| !self.walked.contains(name)) {
            let span = (node.start_byte(), node.end_byte());
            let body = self.branch_tree.child_of(ALWAYS_RUNS, span);
            self.helper_bodies.insert(body);
            let name = node.child_by_field_name("name");
            match declared {
                Some(declared) => {
                    self.helper_branches.insert(declared.to_string(), body);
                }
                None => {
                    if let Some(name) = name.filter(|_| node.kind() == "method_declaration") {
                        self.method_bodies
                            .entry(self.text(name).to_string())
                            .or_default()
                            .push(body);
                    }
                }
            }
            let key = name.and_then(|name| self.context.symbol_at(name));
            self.body_keys.insert(body, key);
            self.branches.push(body);
        }
        on_grown_stack(|| self.read_declared(node, declared));
        std::mem::swap(&mut self.branches, &mut branches);
    }

    fn read_declared(&mut self, node: Node<'t>, declared: Option<&str>) {
        if let Some(name) = declared {
            if !self.walked.insert(name.to_string()) {
                return;
            }
            self.in_progress.insert(name.to_string());
        }
        let saved_key = std::mem::replace(
            &mut self.function_key,
            node.child_by_field_name("name")
                .and_then(|name| self.context.symbol_at(name)),
        );
        // The scope of the package stays in place, and the scopes of the caller wait aside.
        self.scopes.hide_callers();
        self.owners += 1;
        let owner = self.owners;
        self.frames.push(Frame {
            function: true,
            returned: Vec::new(),
            returns: 0,
            router_returns: 0,
            results: Vec::new(),
            wrapped: false,
            wrapper_type: None,
            owner,
            pure: true,
            conditional: false,
            created: Vec::new(),
        });
        self.bind_parameters(node.child_by_field_name("parameters"), None);
        self.bind_results(node.child_by_field_name("result"));
        if let Some(body) = node.child_by_field_name("body") {
            self.visit(body);
        }
        self.function_key = saved_key;
        let frame = self.frames.pop();
        if let Some(name) = declared {
            self.in_progress.remove(name);
        }
        self.scopes.show_callers();
        let Some(frame) = frame else {
            return;
        };
        let key = node
            .child_by_field_name("name")
            .and_then(|name| self.context.symbol_at(name));
        let mut returned = frame.returned.clone();
        returned.sort_unstable();
        returned.dedup();
        let only_router = match returned.as_slice() {
            [router] if frame.returns == frame.router_returns => Some(*router),
            _ => None,
        };
        let summary = only_router
            .filter(|_| {
                frame.pure
                    && !frame.wrapped
                    && declared.is_some_and(|name| !self.cyclic.contains(name))
            })
            .and_then(|router| self.summarize(router, owner, frame.conditional));
        if let (Some(name), Some(router), true) = (declared, only_router, summary.is_some()) {
            self.returned_of.insert(name.to_string(), router);
        }
        let mut made: Vec<usize> = Vec::new();
        for router in returned {
            if self.made_by(router, owner) {
                made.push(router);
                // chi gives a sub-router to the caller without its parent, so the path of its
                // routes depends on the caller, and not on the pattern of `Route`.
                self.returned_handlers.extend(
                    self.chi_handler(router)
                        .filter(|handler| !self.routers[*handler].links.is_empty()),
                );
            }
        }
        let comp = (!made.is_empty()).then(|| {
            let mut all = self.component(&made, &frame.created);
            all.sort_unstable();
            all
        });
        let id = declared.map(str::to_string).or_else(|| key.clone());
        if let (Some(id), Some(comp)) = (id, comp) {
            let needs_a_summary = declared.is_some()
                && !frame.wrapped
                && summary
                    .as_ref()
                    .is_none_or(|summary| summary.base.given || summary.unplaced);
            if let Some(key) = &key {
                self.factory_keys
                    .push((key.clone(), frame.wrapper_type.clone()));
            }
            let uses = key
                .as_deref()
                .filter(|_| !self.dry)
                .map_or(FactoryUse::Served, |key| self.context.go_factory_use(key));
            if needs_a_summary || uses == FactoryUse::Attached {
                self.attached.insert(id.clone());
            }
            if uses == FactoryUse::Mounted {
                self.mounted_factories.insert(id.clone());
            }
            if self.routed_owners.contains(&owner) {
                self.routed_factories.insert(id.clone());
            }
            self.components.insert(id, comp);
        }
        if let Some(name) = declared {
            self.summaries.insert(name.to_string(), summary);
        }
    }

    /// The owner of the function body that the walk reads at this time.
    fn current_owner(&self) -> usize {
        self.frames.last().map_or(0, |frame| frame.owner)
    }

    /// The function that the walk reads at this time changes a value that it did not make.
    fn mark_impure(&mut self) {
        if let Some(frame) = self.frames.iter_mut().rev().find(|frame| frame.function) {
            frame.pure = false;
        }
    }

    /// Notes that the walk changes a router. A function that changes a router that it did
    /// not make has no summary.
    fn touch(&mut self, router: usize) {
        self.note_registration(router);
        let router = &self.routers[router];
        if router.external || router.owner != self.current_owner() {
            self.mark_impure();
        }
    }

    /// A registration on the router that a call of a factory gave, or on a group of it, can
    /// replace a route of the factory or be replaced by it. See `place_factories`.
    fn note_registration(&mut self, router: usize) {
        let root = self.find(router);
        let fresh = [root, router].into_iter().find(|id| {
            self.fresh_of
                .get(id)
                .is_some_and(|name| self.routed_factories.contains(name))
        });
        if let Some(fresh) = fresh {
            self.registered_fresh.insert(self.fresh_of[&fresh].clone());
        }
    }

    /// Notes that a router that a factory made leaves the proof of the walk. A call can
    /// then attach it to a parent, so the paths of the routes of the factory depend on the call.
    fn escape_router(&mut self, router: usize) {
        if let Some(name) = self.fresh_of.get(&router) {
            self.attached.insert(name.clone());
        }
    }

    /// Notes the use of an expression as a value, as an argument, a returned value, or a
    /// stored value. A router that a factory gives and a call of a factory escape here.
    fn escape(&mut self, expression: Node<'t>) {
        match expression.kind() {
            "identifier" => {
                if let Some(Some(router)) = self.lookup(self.text(expression)) {
                    self.escape_router(router);
                }
            }
            "call_expression" => {
                let name = expression
                    .child_by_field_name("function")
                    .filter(|function| function.kind() == "identifier")
                    .map(|function| self.text(function));
                if let Some(name) = name.filter(|name| self.functions.contains_key(*name)) {
                    self.attached.insert(name.to_string());
                }
            }
            "parenthesized_expression" | "unary_expression" => {
                let mut inner = syntax::first_item(expression);
                while let Some(node) = inner.filter(|node| {
                    matches!(node.kind(), "parenthesized_expression" | "unary_expression")
                }) {
                    inner = syntax::first_item(node);
                }
                if let Some(inner) = inner {
                    self.escape(inner);
                }
            }
            _ => {}
        }
    }

    /// Tells if a call serves its argument as the root handler of a server, as
    /// `http.ListenAndServe(":80", router)` does.
    fn is_root_sink(&self, call: Node<'t>) -> bool {
        let Some(function) = call
            .child_by_field_name("function")
            .filter(|function| function.kind() == "selector_expression")
        else {
            return false;
        };
        let (Some(operand), Some(field)) = (
            function.child_by_field_name("operand"),
            function.child_by_field_name("field"),
        ) else {
            return false;
        };
        matches!(
            self.text(field),
            "ListenAndServe" | "ListenAndServeTLS" | "Serve" | "ServeTLS"
        ) && self.is_net_http(operand)
    }

    /// Tells if the node names the package `net/http`, and no local name hides it.
    fn is_net_http(&self, package: Node<'t>) -> bool {
        package_names(self.context.file, |module| module == "net/http", "http")
            .iter()
            .any(|name| name == self.text(package))
            && !self.context.is_go_shadowed(package)
    }

    /// The values of a literal escape, unless the literal is an `http.Server`. A server
    /// serves its handler as the root.
    fn literal_escapes(&mut self, literal: Node<'t>) {
        let is_server = literal
            .child_by_field_name("type")
            .filter(|kind| kind.kind() == "qualified_type")
            .and_then(|kind| {
                Some((
                    kind.child_by_field_name("package")?,
                    kind.child_by_field_name("name")?,
                ))
            })
            .is_some_and(|(package, name)| {
                self.text(name) == "Server" && self.is_net_http(package)
            });
        if is_server {
            return;
        }
        let Some(body) = literal.child_by_field_name("body") else {
            return;
        };
        let mut values = Vec::new();
        Self::literal_values(body, &mut values);
        for value in values {
            self.escape(value);
        }
    }

    fn literal_values(node: Node<'t>, out: &mut Vec<Node<'t>>) {
        // A stack in place of recursion, in the order of a recursive walk.
        let mut pending = vec![node];
        while let Some(node) = pending.pop() {
            match node.kind() {
                "identifier" | "call_expression" => out.push(node),
                "literal_value"
                | "literal_element"
                | "parenthesized_expression"
                | "unary_expression" => {
                    pending.extend(Self::named_children(node).into_iter().rev());
                }
                "keyed_element" => pending.extend(Self::named_children(node).pop()),
                _ => {}
            }
        }
    }

    /// The routers that a function body made, and that join to the returned router.
    fn component(&self, returned: &[usize], created: &[usize]) -> Vec<usize> {
        let mut neighbors: HashMap<usize, Vec<usize>> = HashMap::new();
        let made: HashSet<usize> = created.iter().copied().collect();
        for router in created {
            for link in &self.routers[*router].links {
                if made.contains(&link.parent) {
                    neighbors.entry(*router).or_default().push(link.parent);
                    neighbors.entry(link.parent).or_default().push(*router);
                }
            }
        }
        let mut seen: HashSet<usize> = returned.iter().copied().collect();
        let mut pending: Vec<usize> = returned.to_vec();
        while let Some(router) = pending.pop() {
            for next in neighbors.get(&router).into_iter().flatten() {
                if seen.insert(*next) {
                    pending.push(*next);
                }
            }
        }
        seen.into_iter().collect()
    }

    /// Tells if a function body made the router, and each router that it joins to.
    fn made_by(&mut self, router: usize, owner: usize) -> bool {
        self.routers[router].owner == owner && self.self_made(router)
    }

    /// Tells if the router is not from a parameter, and each router above it has the owner of
    /// the router. The walk goes up one time for each router, and keeps the result.
    fn self_made(&mut self, router: usize) -> bool {
        let mut path = Vec::new();
        let mut current = router;
        let result = loop {
            if let Some(known) = self.made_cache.get(&current) {
                break *known;
            }
            let node = &self.routers[current];
            if node.external {
                break false;
            }
            match node.links.as_slice() {
                [] => break true,
                [link] if self.routers[link.parent].owner == node.owner => {
                    path.push(current);
                    current = link.parent;
                }
                _ => break false,
            }
        };
        self.made_cache.insert(current, result);
        for node in path {
            self.made_cache.insert(node, result);
        }
        result
    }

    fn summarize(&mut self, router: usize, owner: usize, conditional: bool) -> Option<Summary> {
        if !self.made_by(router, owner) {
            return None;
        }
        let place = self.place_now(router, None)?;
        // A router from the summary of another factory keeps the conditional guards of it.
        let mut inherited = false;
        let mut current = router;
        loop {
            let above = &self.routers[current];
            inherited |= above.pre_conditional || above.conditional_from != usize::MAX;
            match above.links.as_slice() {
                [link] => current = link.parent,
                _ => break,
            }
        }
        let unplaced = self
            .chi_handler(router)
            .is_some_and(|handler| !self.routers[handler].links.is_empty());
        Some(Summary {
            framework: self.routers[router].framework,
            base: place.base,
            guards: place.guards,
            unplaced,
            conditional: conditional || inherited,
        })
    }

    /// The router that a call of a function of the file gives. A function with a summary
    /// gives a new router. Another function gives no router, because the walk has no proof.
    fn call_function(&mut self, name: &str) -> Option<usize> {
        let node = *self.functions.get(name)?;
        node.child_by_field_name("result")?;
        if self.in_progress.contains(name) {
            self.cyclic.insert(name.to_string());
            return None;
        }
        if self.factory_depth >= FACTORY_DEPTH_LIMIT && !self.walked.contains(name) {
            // `read_callees` reads each function before its callers, so only a cycle of functions
            // comes here again. A cycle has no summary.
            if self.reading_callees {
                return None;
            }
            self.read_callees(name);
        }
        self.factory_depth += 1;
        self.walk_declared(node, Some(name));
        self.factory_depth -= 1;
        let summary = self.summaries.get(name)?.clone()?;
        let id = self.make_root(summary.framework);
        let router = &mut self.routers[id];
        router.guards = summary.guards;
        if summary.conditional {
            router.pre_conditional = true;
            router.conditional_from = 0;
        }
        router.mountable = !summary.base.given;
        router.base = summary.base;
        router.unplaced = summary.unplaced;
        self.fresh_of.insert(id, name.to_string());
        *self.fresh_calls.entry(name.to_string()).or_default() += 1;
        Some(id)
    }

    /// Reads the functions that `name` calls, and the functions that those call, each before
    /// its callers. The search has a stack of its own, so a chain of factories of any length
    /// needs no recursion. Then the walk of each function finds its callees in place.
    fn read_callees(&mut self, name: &str) {
        enum Visit<'f> {
            Enter(&'f str),
            Leave(&'f str),
        }
        let depth = std::mem::take(&mut self.factory_depth);
        self.reading_callees = true;
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack: Vec<Visit<'_>> = vec![Visit::Enter(name)];
        while let Some(visit) = stack.pop() {
            let (Visit::Enter(name) | Visit::Leave(name)) = visit;
            let Some(node) = self.functions.get(name).copied() else {
                continue;
            };
            if matches!(visit, Visit::Leave(_)) {
                if !self.in_progress.contains(name) {
                    self.walk_declared(node, Some(name));
                }
                continue;
            }
            if node.child_by_field_name("result").is_none()
                || self.walked.contains(name)
                || !seen.insert(name)
            {
                continue;
            }
            stack.push(Visit::Leave(name));
            let mut pending = vec![node];
            while let Some(current) = pending.pop() {
                let callee = (current.kind() == "call_expression")
                    .then(|| current.child_by_field_name("function"))
                    .flatten()
                    .filter(|function| function.kind() == "identifier");
                stack.extend(callee.map(|callee| Visit::Enter(self.text(callee))));
                pending.extend(Self::named_children(current));
            }
        }
        self.reading_callees = false;
        self.factory_depth = depth;
    }

    fn closure(&mut self, literal: Node<'t>, bound: Option<usize>) {
        on_grown_stack(|| self.read_closure(literal, bound))
    }

    fn read_closure(&mut self, literal: Node<'t>, bound: Option<usize>) {
        self.scopes.push();
        let owner = self.current_owner();
        self.frames.push(Frame {
            function: false,
            returned: Vec::new(),
            returns: 0,
            router_returns: 0,
            results: Vec::new(),
            wrapped: false,
            wrapper_type: None,
            owner,
            pure: true,
            conditional: false,
            created: Vec::new(),
        });
        let before = self.routers.len();
        self.bind_parameters(literal.child_by_field_name("parameters"), bound);
        if bound.is_none() {
            for router in before..self.routers.len() {
                self.routers[router].partial = true;
            }
        }
        if let Some(body) = literal.child_by_field_name("body") {
            self.visit(body);
        }
        self.frames.pop();
        self.scopes.pop();
    }

    /// The function that a framework calls with a new router. Only a literal gives routes.
    /// A function that a name gives has an unknown prefix, because the walk reads each
    /// function one time.
    fn callback(&mut self, function: Node<'t>, router: usize) {
        if function.kind() == "func_literal" {
            self.consumed.insert(function.id());
            self.closure(function, Some(router));
        }
    }

    /// Binds each parameter name. `bound` is the router of the first parameter.
    fn bind_parameters(&mut self, parameters: Option<Node<'t>>, mut bound: Option<usize>) {
        let Some(parameters) = parameters else {
            return;
        };
        for declaration in Self::named_children(parameters) {
            let mut cursor = declaration.walk();
            let names: Vec<Node<'t>> = declaration
                .children_by_field_name("name", &mut cursor)
                .collect();
            let typed = declaration
                .child_by_field_name("type")
                .and_then(|kind| self.router_of_type(kind));
            for name in names {
                let router = bound.take().or(typed);
                self.bind(self.text(name), router, true);
            }
        }
    }

    fn router_of_type(&mut self, kind: Node<'t>) -> Option<usize> {
        let kind = if kind.kind() == "pointer_type" {
            syntax::first_item(kind)?
        } else {
            kind
        };
        if kind.kind() != "qualified_type" {
            return None;
        }
        let package = kind.child_by_field_name("package")?;
        let name = self.text(kind.child_by_field_name("name")?);
        let framework = self.framework_of(package)?;
        if !framework.router_types().contains(&name) {
            return None;
        }
        let router = self.make_root(framework);
        self.routers[router].external = true;
        // A caller can pass its router, and then the function registers on it.
        let called = !self.dry
            && self
                .function_key
                .as_deref()
                .is_some_and(|key| self.context.go_function_referenced(key));
        if !framework.is_root_type(name) || called {
            self.routers[router].partial = true;
            self.routers[router].mountable = false;
        }
        Some(router)
    }

    /// The framework that the node names as a package, when no local name hides it.
    fn framework_of(&self, package: Node<'t>) -> Option<Framework> {
        let package_text = self.text(package);
        if self.lookup(package_text).is_some() || self.context.is_go_shadowed(package) {
            return None;
        }
        self.packages
            .iter()
            .find(|(name, _)| name == package_text)
            .map(|(_, framework)| *framework)
    }

    fn lookup(&self, name: &str) -> Option<Option<usize>> {
        self.scopes.lookup(name)
    }

    fn bind(&mut self, name: &str, router: Option<usize>, define: bool) {
        if name == "_" {
            return;
        }
        let index = if define {
            self.scopes.top()
        } else {
            self.scopes
                .scope_of(name)
                .unwrap_or_else(|| self.scopes.top())
        };
        if index == 0 && !self.frames.is_empty() {
            self.mark_impure();
            if let Some(router) = router {
                self.escape_router(router);
            }
            return;
        }
        self.scopes.insert(index, name, router);
    }

    fn make_root(&mut self, framework: Framework) -> usize {
        self.routers.push(Router {
            framework,
            links: Vec::new(),
            guards: Vec::new(),
            pre: Vec::new(),
            retroactive: matches!(framework, Framework::Chi | Framework::Mux | Framework::Echo),
            partial: false,
            mountable: true,
            inline: false,
            owner: self.current_owner(),
            external: false,
            base: Base::default(),
            unplaced: false,
            created_in: self.current_branch(),
            guard_bodies: GuardBodies::None,
            conditional_place: GuardBodies::None,
            conditional_from: usize::MAX,
            pre_conditional: false,
        });
        let id = self.routers.len() - 1;
        self.tree.push(id);
        if let Some(frame) = self.frames.iter_mut().rev().find(|frame| frame.function) {
            frame.created.push(id);
        }
        id
    }

    fn make_child(&mut self, parent: usize, prefix: String, guards: Vec<String>) -> usize {
        self.note_registration(parent);
        let framework = self.routers[parent].framework;
        let link = Link {
            parent,
            parent_len: self.routers[parent].guards.len(),
            prefix,
            at: self.records.len(),
            branch: self.current_branch(),
            body: None,
        };
        self.routers.push(Router {
            framework,
            links: vec![link],
            guards,
            pre: Vec::new(),
            retroactive: matches!(framework, Framework::Chi | Framework::Mux),
            partial: self.routers[parent].partial,
            mountable: false,
            inline: false,
            owner: self.current_owner(),
            external: false,
            base: Base::default(),
            unplaced: false,
            created_in: self.current_branch(),
            guard_bodies: GuardBodies::None,
            conditional_place: GuardBodies::None,
            conditional_from: usize::MAX,
            pre_conditional: false,
        });
        let id = self.routers.len() - 1;
        self.tree.push(id);
        self.join(parent, id);
        if let Some(frame) = self.frames.iter_mut().rev().find(|frame| frame.function) {
            frame.created.push(id);
        }
        id
    }

    /// A sub-router of gorilla/mux with a `NotFoundHandler` or a `MethodNotAllowedHandler` takes
    /// each request that reaches it. Then it is an unread registration of the router.
    fn note_handler_assignment(&mut self, left: Node<'t>) {
        for target in Self::named_children(left) {
            if target.kind() != "selector_expression" {
                continue;
            }
            let (Some(field), Some(operand)) = (
                target.child_by_field_name("field"),
                target.child_by_field_name("operand"),
            ) else {
                continue;
            };
            if !matches!(
                self.text(field),
                "NotFoundHandler" | "MethodNotAllowedHandler"
            ) {
                continue;
            }
            if let Some(router) = self.eval(operand) {
                if self.routers[router].framework == Framework::Mux {
                    self.push_opaque(router, Span::of(&target));
                }
            }
        }
    }

    fn assignment(&mut self, node: Node<'t>) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        let define = node.kind() == "short_var_declaration";
        self.note_handler_assignment(left);
        self.bind_all(
            &Self::named_children(left),
            &Self::named_children(right),
            define,
        );
    }

    fn var_spec(&mut self, node: Node<'t>) {
        let mut cursor = node.walk();
        let names: Vec<Node<'t>> = node.children_by_field_name("name", &mut cursor).collect();
        match node.child_by_field_name("value") {
            Some(value) => self.bind_all(&names, &Self::named_children(value), true),
            None => {
                let typed = node
                    .child_by_field_name("type")
                    .and_then(|kind| self.router_of_type(kind));
                if let [name] = names.as_slice() {
                    self.bind(self.text(*name), typed, true);
                }
            }
        }
    }

    fn bind_all(&mut self, names: &[Node<'t>], values: &[Node<'t>], define: bool) {
        let routers: Vec<Option<usize>> = if names.len() == values.len() {
            values.iter().map(|value| self.eval(*value)).collect()
        } else {
            vec![None; names.len()]
        };
        for (name, router) in names.iter().zip(routers) {
            if name.kind() == "identifier" {
                self.bind(self.text(*name), router, define);
            } else if let Some(router) = router {
                self.escape_router(router);
            }
        }
    }

    fn return_statement(&mut self, node: Node<'t>) {
        let values = syntax::first_item(node)
            .map(Self::named_children)
            .unwrap_or_default();
        let mut routers = Vec::new();
        if values.is_empty() {
            let results = self
                .frames
                .last()
                .map(|frame| frame.results.clone())
                .unwrap_or_default();
            for name in results {
                if let Some(Some(router)) = self.lookup(&name) {
                    routers.push(router);
                }
            }
        }
        let mut wrapper_type: Option<String> = None;
        for value in values {
            self.escape(value);
            match self.eval(value) {
                Some(router) => routers.push(router),
                None => {
                    if let Some((router, kind)) = self.wrapped_router(value) {
                        routers.push(router);
                        wrapper_type.get_or_insert(kind);
                    }
                }
            }
        }
        if let Some(frame) = self.frames.last_mut().filter(|frame| frame.function) {
            frame.wrapped |= wrapper_type.is_some();
            if frame.wrapper_type.is_none() {
                frame.wrapper_type = wrapper_type;
            }
            frame.returns += 1;
            frame.router_returns += usize::from(!routers.is_empty());
            frame.returned.extend(routers);
        }
    }

    /// Binds the names of the named results of a function. A bare return gives their values.
    fn bind_results(&mut self, result: Option<Node<'t>>) {
        let Some(result) = result.filter(|result| result.kind() == "parameter_list") else {
            return;
        };
        let mut names = Vec::new();
        for declaration in Self::named_children(result) {
            let mut cursor = declaration.walk();
            for name in declaration.children_by_field_name("name", &mut cursor) {
                names.push(self.text(name).to_string());
            }
        }
        for name in &names {
            self.bind(name, None, true);
        }
        if let Some(frame) = self.frames.last_mut() {
            frame.results = names;
        }
    }

    /// The router inside a literal that a function returns, as `&Server{Mux: router}` has.
    fn wrapped_router(&mut self, value: Node<'t>) -> Option<(usize, String)> {
        let literal = if value.kind() == "unary_expression" {
            syntax::first_item(value)?
        } else {
            value
        };
        if literal.kind() != "composite_literal" {
            return None;
        }
        let kind = self.text(literal.child_by_field_name("type")?).to_string();
        let mut values = Vec::new();
        Self::literal_values(literal.child_by_field_name("body")?, &mut values);
        values
            .into_iter()
            .find_map(|inner| self.eval(inner))
            .map(|router| (router, kind))
    }

    /// The router that an expression gives, when the syntax proves it.
    ///
    /// The parentheses and the calls of a chain such as `r.Group("/a").Group("/b")` wait on a
    /// stack and not in recursion, so a long chain does not overflow the stack of the thread.
    fn eval(&mut self, expression: Node<'t>) -> Option<usize> {
        on_grown_stack(|| self.eval_levels(expression))
    }

    fn eval_levels(&mut self, expression: Node<'t>) -> Option<usize> {
        // A call has one result, and each call of a chain is read one time.
        let mut calls: Vec<Node<'t>> = Vec::new();
        let mut expression = expression;
        let mut router = loop {
            match expression.kind() {
                "parenthesized_expression" => match syntax::first_item(expression) {
                    Some(inner) => expression = inner,
                    None => break None,
                },
                "identifier" => break self.lookup(self.text(expression)).flatten(),
                "call_expression" => {
                    if let Some(known) = self.eval_memo.get(&expression.id()) {
                        break *known;
                    }
                    match self.eval_call(expression) {
                        CallStep::Done(found) => {
                            self.eval_memo.insert(expression.id(), found);
                            break found;
                        }
                        CallStep::Operand(operand) => {
                            calls.push(expression);
                            expression = operand;
                        }
                    }
                }
                _ => break None,
            }
        };
        while let Some(call) = calls.pop() {
            router = match self.subrouter_operand(call) {
                Some(operand) => {
                    let child = router.and_then(|parent| self.subrouter(parent, operand));
                    if child.is_none() {
                        self.push_unread_subrouter(operand, Span::of(&call));
                    }
                    child
                }
                None => router.and_then(|parent| self.eval_method(call, parent)),
            };
            self.eval_memo.insert(call.id(), router);
        }
        router
    }

    /// The operand of a call of `Subrouter`, as `router.PathPrefix("/api")` is in
    /// `router.PathPrefix("/api").Subrouter()`.
    fn subrouter_operand(&self, call: Node<'t>) -> Option<Node<'t>> {
        let function = call
            .child_by_field_name("function")
            .filter(|function| function.kind() == "selector_expression")?;
        (self.text(function.child_by_field_name("field")?) == "Subrouter")
            .then(|| function.child_by_field_name("operand"))
            .flatten()
    }

    /// The first part of the evaluation of a call: the result, or the operand that the
    /// evaluation reads before `eval_method` applies the method of the call.
    fn eval_call(&mut self, call: Node<'t>) -> CallStep<'t> {
        let Some(function) = call.child_by_field_name("function") else {
            return CallStep::Done(None);
        };
        if function.kind() == "identifier" {
            let name = self.text(function);
            return CallStep::Done(match self.lookup(name) {
                Some(_) => None,
                None => self.call_function(name),
            });
        }
        if function.kind() != "selector_expression" {
            return CallStep::Done(None);
        }
        let (Some(field), Some(operand)) = (
            function.child_by_field_name("field"),
            function.child_by_field_name("operand"),
        ) else {
            return CallStep::Done(None);
        };
        let name = self.text(field);
        if operand.kind() == "identifier" {
            if let Some(framework) = self.framework_of(operand) {
                return CallStep::Done(self.construct(framework, name));
            }
        }
        if name == "Subrouter" {
            let parent = self.path_prefix_router(operand);
            if parent.is_none() {
                self.push_unread_subrouter(operand, Span::of(&call));
            }
            return parent.map_or(CallStep::Done(None), CallStep::Operand);
        }
        CallStep::Operand(operand)
    }

    /// The second part of the evaluation of a call: the method of the call applied to the
    /// router `parent` that its operand gives.
    fn eval_method(&mut self, call: Node<'t>, parent: usize) -> Option<usize> {
        let function = call.child_by_field_name("function")?;
        let name = self.text(function.child_by_field_name("field")?);
        let arguments = Context::arguments_of(call);
        match (self.routers[parent].framework, name) {
            (Framework::Chi, "With") => {
                let guards = self.guard_names(&arguments);
                let child = self.make_child(parent, String::new(), guards);
                self.routers[child].inline = true;
                self.routers[child].retroactive = false;
                self.routers[child].partial |= self.has_spread(&arguments);
                Some(child)
            }
            (Framework::Chi, "Route") => self.chi_route(parent, call, &arguments),
            (Framework::Chi, "Group") => self.chi_group(parent, call, &arguments),
            (Framework::Echo | Framework::Gin, "Group") => {
                let prefix = arguments
                    .first()
                    .and_then(|prefix| self.string_argument(*prefix));
                let Some(prefix) = prefix else {
                    // The routes of the group can have any path, so they replace routes.
                    self.push_opaque(parent, Span::of(&call));
                    return None;
                };
                let guards = self.guard_names(&arguments[1..]);
                let child = self.make_child(parent, prefix, guards);
                self.routers[child].partial |= self.has_spread(&arguments[1..]);
                Some(child)
            }
            // The methods of gin that add a route or a guard return the router, as the
            // interface `IRoutes` says.
            (
                Framework::Gin,
                "Use" | "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS" | "Any"
                | "Handle" | "Match",
            ) => {
                if self.consumed.insert(call.id()) {
                    self.gin_call(parent, call, name, &arguments);
                }
                Some(parent)
            }
            _ => None,
        }
    }

    fn construct(&mut self, framework: Framework, name: &str) -> Option<usize> {
        let makes = match framework {
            Framework::Chi => matches!(name, "NewRouter" | "NewMux"),
            Framework::Echo => name == "New",
            Framework::Mux => name == "NewRouter",
            Framework::Gin => matches!(name, "Default" | "New"),
        };
        makes.then(|| self.make_root(framework))
    }

    /// The names of the middleware in a list of arguments. A function literal or another
    /// expression has a label, so the list does not lose a middleware.
    fn guard_names(&self, arguments: &[Node<'t>]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| {
                self.context.go_guard_name(*argument).unwrap_or_else(|| {
                    match argument.kind() {
                        "func_literal" => UNNAMED_FUNCTION_GUARD,
                        _ => UNREAD_GUARD,
                    }
                    .to_string()
                })
            })
            .collect()
    }

    /// Adds the middleware of a call of `Use` or `Pre`. A list with `...` is not known, so
    /// the routes of the router give no entry.
    fn add_guards(&mut self, router: usize, arguments: &[Node<'t>], before_routing: bool) {
        if self.has_spread(arguments) {
            self.touch(router);
            self.routers[router].partial = true;
            return;
        }
        let guards = self.guard_names(arguments);
        self.touch(router);
        if !guards.is_empty() {
            let branch = self.current_branch();
            let added_at = self.routers[router].guards.len();
            let recovered = arguments
                .first()
                .is_some_and(|argument| self.context.is_go_recovered(argument.start_byte()));
            self.guard_sites.push(GuardSite {
                router,
                added_at,
                before_routing,
                branch,
                recovered,
            });
            // The body of a helper counts as the code that always runs here: a summary is for
            // one call of the function.
            let in_body = |candidate: BranchId| {
                if self.helper_bodies.contains(&candidate) {
                    ALWAYS_RUNS
                } else {
                    candidate
                }
            };
            let differs = in_body(branch) != in_body(self.routers[router].created_in);
            // The summary of the function tells each caller that the guard is conditional.
            if differs || recovered {
                if let Some(frame) = self.frames.iter_mut().rev().find(|frame| frame.function) {
                    frame.conditional = true;
                }
            }
        }
        if before_routing {
            self.routers[router].pre.extend(guards);
        } else {
            self.routers[router].guards.extend(guards);
        }
    }

    /// Tells if an argument is a list with `...`. The walk cannot read its middleware.
    fn has_spread(&self, arguments: &[Node<'t>]) -> bool {
        arguments.iter().any(|argument| {
            argument.kind().contains("variadic")
                || (!self.context.is_string(*argument) && self.text(*argument).ends_with("..."))
        })
    }

    fn string_argument(&self, node: Node<'t>) -> Option<String> {
        self.context.go_string(node)
    }

    /// The strings of `[]string{"GET", "POST"}`. Another expression gives none, because
    /// only a literal list of strings proves the values.
    fn string_list(&self, node: Node<'t>) -> Option<Vec<String>> {
        if node.kind() != "composite_literal"
            || self.text(node.child_by_field_name("type")?) != "[]string"
        {
            return None;
        }
        Self::named_children(node.child_by_field_name("body")?)
            .into_iter()
            .map(|element| {
                let element = if element.kind() == "literal_element" {
                    syntax::first_item(element)?
                } else {
                    element
                };
                self.string_argument(element)
            })
            .collect()
    }

    /// Tells if the call is `Router().Add` of an echo value. It registers a route that omen
    /// cannot read, and the call is then an unread registration of the echo router.
    fn is_router_add(&mut self, function: Node<'t>) -> bool {
        let (Some(field), Some(operand)) = (
            function.child_by_field_name("field"),
            function.child_by_field_name("operand"),
        ) else {
            return false;
        };
        if self.text(field) != "Add" || operand.kind() != "call_expression" {
            return false;
        }
        let Some(inner) = operand
            .child_by_field_name("function")
            .filter(|inner| inner.kind() == "selector_expression")
        else {
            return false;
        };
        let (Some(name), Some(base)) = (
            inner.child_by_field_name("field"),
            inner.child_by_field_name("operand"),
        ) else {
            return false;
        };
        if !matches!(self.text(name), "Router" | "Routers") {
            return false;
        }
        match self.eval(base) {
            Some(router) if self.routers[router].framework == Framework::Echo => {
                self.push_opaque(router, Span::of(&operand));
                true
            }
            _ => false,
        }
    }

    /// A router that a call that is not a framework call or a server gets can get routes
    /// that omen does not read. Such a call is a registration that omen cannot read, at
    /// this place.
    fn escape_to_call(&mut self, node: Node<'t>, function: Node<'t>) {
        if self.is_root_sink(node) {
            return;
        }
        if self.is_router_add(function) {
            return;
        }
        if function.kind() == "selector_expression" {
            let Some(field) = function.child_by_field_name("field") else {
                return;
            };
            if matches!(self.text(field), "Handle" | "HandleFunc") {
                return;
            }
        }
        for argument in Context::arguments_of(node) {
            if !matches!(
                argument.kind(),
                "identifier" | "call_expression" | "parenthesized_expression"
            ) {
                continue;
            }
            if let Some(router) = self.eval(argument) {
                self.push_opaque(router, Span::of(&node));
            }
        }
    }

    fn call(&mut self, node: Node<'t>) {
        let mounted = mount_argument(node, &|name| self.text(name));
        if !self.is_root_sink(node) {
            for argument in Context::arguments_of(node) {
                if Some(argument) != mounted {
                    self.escape(argument);
                }
            }
        }
        self.router_call(node);
        // A `Mount` that omen reads gives a place to the router. Another call is a use that
        // omen does not follow.
        if let Some(mounted) = mounted.filter(|mounted| !self.linked.contains(&mounted.id())) {
            self.escape(mounted);
        }
    }

    /// Reads a call of a method of a router.
    fn router_call(&mut self, node: Node<'t>) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        if function.kind() != "selector_expression" {
            self.escape_to_call(node, function);
            return;
        }
        let (Some(field), Some(operand)) = (
            function.child_by_field_name("field"),
            function.child_by_field_name("operand"),
        ) else {
            return;
        };
        let name = self.text(field);
        if self.mux_registration(node) {
            return;
        }
        let Some(router) = self.eval(operand) else {
            self.escape_to_call(node, function);
            return;
        };
        let arguments = Context::arguments_of(node);
        let framework = self.routers[router].framework;
        match (framework, name) {
            (Framework::Gin, _) => self.gin_call(router, node, name, &arguments),
            (_, "Use") => self.add_guards(router, &arguments, false),
            (Framework::Echo, "Pre") => self.add_guards(router, &arguments, true),
            (Framework::Chi, _) => self.chi_call(router, node, name, &arguments),
            (Framework::Echo, _) => self.echo_call(router, node, name, &arguments),
            // With strict slash, a template matches the path with and without a final slash.
            (Framework::Mux, "StrictSlash") => {
                if arguments
                    .first()
                    .is_none_or(|value| self.text(*value) != "false")
                {
                    self.routers[router].partial = true;
                }
            }
            (Framework::Mux, _) => {}
        }
    }

    /// `Route` calls the function with a new router and gives that router. The function
    /// runs before chi mounts the router.
    fn chi_route(
        &mut self,
        router: usize,
        call: Node<'t>,
        arguments: &[Node<'t>],
    ) -> Option<usize> {
        if let Some(child) = self.route_calls.get(&call.id()) {
            return Some(*child);
        }
        let [prefix, callback] = arguments else {
            return None;
        };
        let prefix = self.string_argument(*prefix)?;
        self.chi_mount_records(router, &prefix, Span::of(&call));
        let child = self.make_child(router, prefix, Vec::new());
        self.route_calls.insert(call.id(), child);
        self.callback(*callback, child);
        Some(child)
    }

    /// `Mount` of chi v5.3.2 registers its handler for all methods on the pattern, on the
    /// pattern and a slash, and on the pattern and `/*`. Each registration replaces a route
    /// of the same key, whether or not omen reads the mounted handler.
    fn chi_mount_records(&mut self, router: usize, prefix: &str, range: Span) {
        let keys = if prefix.ends_with('/') {
            vec![format!("{prefix}*")]
        } else {
            vec![
                prefix.to_string(),
                format!("{prefix}/"),
                format!("{prefix}/*"),
            ]
        };
        for key in keys {
            self.omit_next = true;
            self.mount_next = true;
            self.register(router, &["ANY"], &key, None, &[], range);
        }
    }

    fn chi_group(
        &mut self,
        router: usize,
        call: Node<'t>,
        arguments: &[Node<'t>],
    ) -> Option<usize> {
        if let Some(child) = self.route_calls.get(&call.id()) {
            return Some(*child);
        }
        let [callback] = arguments else {
            return None;
        };
        let child = self.make_child(router, String::new(), Vec::new());
        self.routers[child].inline = true;
        self.routers[child].retroactive = false;
        self.route_calls.insert(call.id(), child);
        self.callback(*callback, child);
        // A function that a name gives can register routes that omen does not read.
        if callback.kind() != "func_literal" {
            self.push_opaque(router, Span::of(&call));
        }
        Some(child)
    }

    fn chi_call(&mut self, router: usize, node: Node<'t>, name: &str, arguments: &[Node<'t>]) {
        let range = Span::of(&node);
        let strings: Vec<Option<String>> = arguments
            .iter()
            .map(|argument| self.string_argument(*argument))
            .collect();
        match (name, arguments, strings.as_slice()) {
            (
                "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options" | "Connect"
                | "Trace" | "Query",
                [_, handler],
                [Some(path), _],
            ) => {
                let method = name.to_uppercase();
                self.register(router, &[method.as_str()], path, Some(*handler), &[], range)
            }
            // chi v5.3.2 `Handle` reads a method before a space or a tab in the pattern.
            ("HandleFunc" | "Handle", [_, handler], [Some(path), _]) => {
                match path.find([' ', '\t']) {
                    Some(space) => {
                        let method = path[..space].to_uppercase();
                        let rest = path[space + 1..].trim_start_matches([' ', '\t']);
                        if CHI_METHODS.contains(&method.as_str()) {
                            self.register(
                                router,
                                &[method.as_str()],
                                rest,
                                Some(*handler),
                                &[],
                                range,
                            );
                        }
                    }
                    None => self.register(router, &["ANY"], path, Some(*handler), &[], range),
                }
            }
            ("Method" | "MethodFunc", [_, _, handler], [Some(method), Some(path), _]) => {
                let method = method.to_uppercase();
                if CHI_METHODS.contains(&method.as_str()) {
                    self.register(router, &[method.as_str()], path, Some(*handler), &[], range);
                }
            }
            ("Route", _, _) => {
                let route = self.chi_route(router, node, arguments);
                if route.is_none() {
                    self.push_opaque(router, range);
                }
            }
            ("Group", _, _) => {
                self.chi_group(router, node, arguments);
            }
            ("Mount", [_, mounted], [Some(prefix), _]) => {
                self.chi_mount_records(router, prefix, range);
                self.mount(router, prefix, *mounted)
            }
            (
                "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options" | "Connect"
                | "Trace" | "Query" | "HandleFunc" | "Handle" | "Method" | "MethodFunc" | "Mount",
                _,
                _,
            ) => self.push_opaque(router, range),
            _ => {}
        }
    }

    /// A sub-router that omen cannot read can have routes that match first, so it is an unread
    /// registration of the router that the chain starts from.
    fn push_unread_subrouter(&mut self, operand: Node<'t>, range: Span) {
        let mut current = operand;
        loop {
            if let Some(router) = self.eval(current) {
                self.push_opaque(router, range);
                return;
            }
            // The evaluation of an inner call of `Subrouter` read the rest of the chain.
            if self.subrouter_operand(current).is_some() {
                return;
            }
            let Some(next) = current
                .child_by_field_name("function")
                .filter(|function| function.kind() == "selector_expression")
                .and_then(|function| function.child_by_field_name("operand"))
            else {
                return;
            };
            current = next;
        }
    }

    /// The router expression of `router.PathPrefix("/api")`.
    fn path_prefix_router(&self, call: Node<'t>) -> Option<Node<'t>> {
        let function = call.child_by_field_name("function")?;
        (call.kind() == "call_expression"
            && function.kind() == "selector_expression"
            && self.text(function.child_by_field_name("field")?) == "PathPrefix")
            .then(|| function.child_by_field_name("operand"))
            .flatten()
    }

    /// `parent.PathPrefix("/api").Subrouter()`: `operand` is the call of `PathPrefix`.
    fn subrouter(&mut self, parent: usize, operand: Node<'t>) -> Option<usize> {
        if self.routers[parent].framework != Framework::Mux {
            return None;
        }
        let prefix = self.string_argument(*Context::arguments_of(operand).first()?)?;
        let valid = mux_template_valid(&prefix);
        let child = self.make_child(parent, prefix, Vec::new());
        self.routers[child].partial |= !valid;
        Some(child)
    }

    /// Tells if a call is a part of a chain that ends in `Subrouter`.
    fn is_subrouter_operand(&self, call: Node<'t>) -> bool {
        self.subrouter_operands.contains(&call.id())
    }

    /// The calls that are the operand of a `Subrouter` selector, directly or through a chain of
    /// matcher calls, as in `router.PathPrefix("/a").Subrouter()`. The search goes down from each
    /// `Subrouter` call, because `Node::parent` searches down from the root for each call.
    fn find_subrouter_operands(&self, root: Node<'t>) -> HashSet<usize> {
        let mut operands = HashSet::new();
        let mut cursor = root.walk();
        loop {
            let node = cursor.node();
            let selector = (node.kind() == "call_expression")
                .then(|| node.child_by_field_name("function"))
                .flatten()
                .filter(|function| {
                    function.kind() == "selector_expression"
                        && function
                            .child_by_field_name("field")
                            .is_some_and(|field| self.text(field) == "Subrouter")
                });
            let mut operand = selector.and_then(|selector| selector.child_by_field_name("operand"));
            while let Some(call) = operand.filter(|call| call.kind() == "call_expression") {
                // The calls below a call in the set are in the set already.
                if !operands.insert(call.id()) || !self.is_mux_matcher_call(call) {
                    break;
                }
                operand = call
                    .child_by_field_name("function")
                    .and_then(|function| function.child_by_field_name("operand"));
            }
            if cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return operands;
                }
            }
        }
    }

    fn is_mux_matcher_call(&self, call: Node<'t>) -> bool {
        call.child_by_field_name("function")
            .filter(|function| function.kind() == "selector_expression")
            .and_then(|function| function.child_by_field_name("field"))
            .is_some_and(|field| {
                matches!(
                    self.text(field),
                    "Methods"
                        | "Path"
                        | "PathPrefix"
                        | "Name"
                        | "BuildVarsFunc"
                        | "Queries"
                        | "Headers"
                        | "Schemes"
                        | "Host"
                        | "MatcherFunc"
                        | "HandlerFunc"
                        | "HandleFunc"
                        | "Handler"
                        | "Handle"
                )
            })
    }

    /// A route of a gorilla router: `router.HandleFunc("/path", handler)`, or a chain of
    /// matchers that ends in `HandlerFunc` or `Handler`. The library applies each matcher.
    /// Thus the path matchers join in the order of the calls, and a request must match each
    /// `Methods` list. Without `Methods`, the route has each method. A chain with no path,
    /// a path that is not a literal, or a `Methods` argument that is not a literal gives no
    /// entry. Returns true when the call is a registration of a gorilla router. The call
    /// consumes its chain.
    fn mux_registration(&mut self, outer: Node<'t>) -> bool {
        if self.scanned.contains(&outer.id()) {
            return false;
        }
        if self.is_subrouter_operand(outer) {
            return false;
        }
        let outer_name = outer
            .child_by_field_name("function")
            .and_then(|function| function.child_by_field_name("field"));
        let mut chain = Vec::new();
        let mut method_lists: Vec<Option<Vec<String>>> = Vec::new();
        let mut paths: Vec<Option<String>> = Vec::new();
        let mut handler: Option<Node<'t>> = None;
        let mut current = outer;
        let mut unreadable = false;
        let mut broken = false;
        let mut name_calls: Vec<Option<String>> = Vec::new();
        let mut terminal_prefix: Option<bool> = None;
        let mut has_matcher = false;
        let base = loop {
            let Some(function) = current
                .child_by_field_name("function")
                .filter(|function| function.kind() == "selector_expression")
            else {
                return false;
            };
            let (Some(field), Some(operand)) = (
                function.child_by_field_name("field"),
                function.child_by_field_name("operand"),
            ) else {
                return false;
            };
            let arguments = Context::arguments_of(current);
            chain.push(current.id());
            has_matcher |= matches!(self.text(field), "Headers" | "Schemes" | "MatcherFunc");
            match self.text(field) {
                "HandleFunc" | "Handle" if handler.is_none() => {
                    terminal_prefix.get_or_insert(false);
                    let template = arguments
                        .first()
                        .and_then(|path| self.string_argument(*path));
                    broken |= template
                        .as_deref()
                        .is_some_and(|text| !mux_template_valid(text));
                    paths.push(template);
                    handler = arguments.get(1).copied();
                    break operand;
                }
                "HandlerFunc" | "Handler" if handler.is_none() => {
                    handler = arguments.first().copied();
                }
                "Methods" => {
                    // gorilla/mux gives an empty list of methods that no request matches.
                    broken |= arguments.is_empty();
                    let names: Vec<String> = arguments
                        .iter()
                        .filter_map(|argument| self.string_argument(*argument))
                        .collect();
                    unreadable |= names.iter().any(|name| !is_http_token(name));
                    method_lists.push(
                        (names.len() == arguments.len())
                            .then(|| names.iter().map(|name| name.to_uppercase()).collect()),
                    );
                }
                "Path" | "PathPrefix" => {
                    terminal_prefix.get_or_insert(self.text(field) == "PathPrefix");
                    let template = arguments
                        .first()
                        .and_then(|path| self.string_argument(*path));
                    broken |= template
                        .as_deref()
                        .is_some_and(|text| !mux_template_valid(text));
                    paths.push(template);
                }
                // gorilla/mux v1.8.1 sets `Route.err` when the pairs are not even, and the
                // route never matches.
                "Headers" => {
                    if arguments
                        .iter()
                        .any(|argument| self.string_argument(*argument).is_none())
                    {
                        unreadable = true;
                    } else {
                        broken |= !arguments.len().is_multiple_of(2);
                    }
                }
                "Name" => name_calls.push(
                    arguments
                        .first()
                        .and_then(|name| self.string_argument(*name)),
                ),
                // A matcher of schemes or methods that has no value rejects each request.
                // A handler that runs before the router can set `URL.Scheme`, so omen accepts only
                // `http` and `https`.
                "Schemes" => {
                    unreadable |= arguments.is_empty()
                        || arguments.iter().any(|argument| {
                            self.string_argument(*argument).is_none_or(|scheme| {
                                !matches!(scheme.to_lowercase().as_str(), "http" | "https")
                            })
                        });
                }
                "MatcherFunc" => {}
                "BuildVarsFunc" => {}
                // `BuildOnly` makes a route that never matches.
                "BuildOnly" => broken = true,
                // A matcher with a template or a regular expression can set an error that
                // omen does not check, and another call is not known.
                _ => unreadable = true,
            }
            if operand.kind() == "call_expression"
                && (unreadable || broken || self.is_mux_matcher_call(operand))
            {
                current = operand;
            } else {
                break operand;
            }
        };
        self.scanned.extend(chain.iter().copied());
        let Some(router) = self.eval(base) else {
            return false;
        };
        if self.routers[router].framework != Framework::Mux {
            return false;
        }
        let Some(handler) = handler else {
            if matches!(
                outer_name.map(|name| self.text(name)).unwrap_or(""),
                "Path"
                    | "PathPrefix"
                    | "Methods"
                    | "Host"
                    | "Headers"
                    | "Queries"
                    | "Schemes"
                    | "MatcherFunc"
                    | "NewRoute"
                    | "Name"
                    | "BuildVarsFunc"
            ) {
                self.push_opaque(router, Span::of(&outer));
            }
            return false;
        };
        self.consumed.extend(chain);
        // gorilla/mux v1.8.1 sets an error when a route has a name and gets another name.
        // The error is set only when the current name is not empty.
        name_calls.reverse();
        let mut current_name = String::new();
        for call in name_calls {
            match call {
                Some(name) if current_name.is_empty() => current_name = name,
                Some(_) => broken = true,
                None => unreadable = true,
            }
        }
        if unreadable {
            return self.opaque_registration(router, outer);
        }
        if broken {
            return true;
        }
        paths.reverse();
        let Some(paths) = paths.into_iter().collect::<Option<Vec<String>>>() else {
            return self.opaque_registration(router, outer);
        };
        // Each matcher of a route must match, so a second path matcher is not read.
        let [last] = paths.as_slice() else {
            return self.opaque_registration(router, outer);
        };
        // The router cleans the path of a request, so a template that is not clean never matches
        // unless the router skips the cleaning.
        if !mux_template_is_clean(last) {
            return self.opaque_registration(router, outer);
        }
        let path = if last.is_empty() {
            // The empty prefix matches each path.
            if terminal_prefix != Some(true) {
                return self.opaque_registration(router, outer);
            }
            String::new()
        } else {
            let Some(path) = Framework::Mux.compose(&[], last) else {
                return true;
            };
            path
        };
        let mut methods: Option<Vec<String>> = None;
        for list in method_lists {
            let Some(list) = list else {
                return self.opaque_registration(router, outer);
            };
            methods = Some(match methods {
                None => list,
                Some(known) => {
                    let allowed: HashSet<&String> = list.iter().collect();
                    known
                        .into_iter()
                        .filter(|method| allowed.contains(method))
                        .collect()
                }
            });
        }
        let methods = methods.unwrap_or_else(|| vec!["ANY".to_string()]);
        let methods: Vec<&str> = methods.iter().map(String::as_str).collect();
        self.prefix_next = terminal_prefix.unwrap_or(false);
        self.matcher_next = has_matcher;
        self.register(
            router,
            &methods,
            &path,
            Some(handler),
            &[],
            Span::of(&outer),
        );
        true
    }

    /// `router.GET("/path", guard, handler)`. The last argument is the handler, and the
    /// arguments before it are guards. `Use` adds guards for the routes that follow.
    fn gin_call(&mut self, router: usize, node: Node<'t>, name: &str, arguments: &[Node<'t>]) {
        let (methods, rest): (Vec<String>, &[Node<'t>]) = match (name, arguments) {
            ("Use", _) => {
                self.add_guards(router, arguments, false);
                return;
            }
            ("GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS", _) => {
                (vec![name.to_string()], arguments)
            }
            ("Any", _) => (GIN_ANY.map(String::from).to_vec(), arguments),
            ("Handle", [method, rest @ ..]) => match self.string_argument(*method) {
                Some(method) => (vec![method], rest),
                None => return,
            },
            ("Match", [methods, rest @ ..]) => match self.string_list(*methods) {
                Some(methods) => (methods, rest),
                None => return,
            },
            _ => return,
        };
        let [path, guards @ .., handler] = rest else {
            return;
        };
        let Some(path) = self.string_argument(*path) else {
            return;
        };
        let methods: Vec<&str> = methods.iter().map(String::as_str).collect();
        let range = Span::of(&node);
        self.register(router, &methods, &path, Some(*handler), guards, range);
    }

    fn echo_call(&mut self, router: usize, node: Node<'t>, name: &str, arguments: &[Node<'t>]) {
        let range = Span::of(&node);
        let verb = matches!(
            name,
            "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS" | "CONNECT" | "TRACE"
        );
        // These calls register a GET route for a file, or for the files below a prefix. Omen
        // does not read their handler, but they replace a route of the same path.
        if matches!(name, "File" | "FileFS" | "Static" | "StaticFS") {
            let suffix = if name.starts_with("Static") { "*" } else { "" };
            let Some(path) = arguments
                .first()
                .and_then(|path| self.string_argument(*path))
            else {
                return self.push_opaque(router, range);
            };
            self.omit_next = true;
            self.register(
                router,
                &["GET"],
                &format!("{path}{suffix}"),
                None,
                &[],
                range,
            );
            return;
        }
        // A method that omen cannot read can be any method, a custom method too, so the route
        // replaces the routes of its path for each method. Omen omits its entry.
        let (methods, rest, unread): (Vec<String>, &[Node<'t>], bool) = match (name, arguments) {
            (_, [_, ..]) if verb => (vec![name.to_string()], arguments, false),
            ("Any", [_, ..]) => (ECHO_ANY.map(String::from).to_vec(), arguments, false),
            ("Match", [methods, rest @ ..]) => match self.string_list(*methods) {
                Some(methods) => (methods, rest, false),
                None => (vec![UNREAD_METHOD.to_string()], rest, true),
            },
            ("Add", [method, rest @ ..]) => match self.string_argument(*method) {
                // echo keeps this method as the handler for a path that has no route.
                Some(method) if method == "echo_route_not_found" => return,
                Some(method) => (vec![method], rest, false),
                None => (vec![UNREAD_METHOD.to_string()], rest, true),
            },
            _ => return,
        };
        let (Some(path), Some(handler)) = (rest.first(), rest.get(1)) else {
            return self.push_opaque(router, range);
        };
        let Some(path) = self.string_argument(*path) else {
            return self.push_opaque(router, range);
        };
        // echo stores a route that has `*` in the middle of its path on the node of the `*`.
        let (path, cut) = echo_cut_at_star(&path);
        let methods: Vec<&str> = methods.iter().map(String::as_str).collect();
        self.omit_next = unread || cut;
        self.register(router, &methods, path, Some(*handler), &rest[2..], range);
    }

    /// Joins a router that the file makes to the router that mounts it. A router can have
    /// more than one mount. The walk does not follow a router of another file.
    fn mount(&mut self, parent: usize, prefix: &str, mounted: Node<'t>) {
        let Some(child) = self.eval(mounted) else {
            return;
        };
        if !self.routers[child].mountable
            || self.mounts.contains(&(child, parent, prefix.to_string()))
        {
            return;
        }
        // A router that two mounts attach has more than one place. The walk keeps the
        // mounts as a forest, so the router and its routes give no entry.
        if !self.mounted.insert(child) {
            self.routers[child].partial = true;
            return;
        }
        if self.find(parent) == self.find(child) {
            return;
        }
        self.mounts.insert((child, parent, prefix.to_string()));
        self.linked.insert(mounted.id());
        let link = Link {
            parent,
            parent_len: self.routers[parent].guards.len(),
            prefix: prefix.to_string(),
            at: self.records.len(),
            branch: self.current_branch(),
            body: None,
        };
        self.touch(parent);
        self.touch(child);
        self.routers[child].links.push(link);
        self.join(parent, child);
    }

    /// The root of the tree of routers that holds this router.
    fn find(&mut self, mut router: usize) -> usize {
        while self.tree[router] != router {
            self.tree[router] = self.tree[self.tree[router]];
            router = self.tree[router];
        }
        router
    }

    fn join(&mut self, parent: usize, child: usize) {
        let (parent, child) = (self.find(parent), self.find(child));
        self.tree[child] = parent;
    }

    fn register(
        &mut self,
        router: usize,
        methods: &[&str],
        path: &str,
        handler: Option<Node<'t>>,
        guard_arguments: &[Node<'t>],
        range: Span,
    ) {
        let prefix = std::mem::take(&mut self.prefix_next);
        let mount = std::mem::take(&mut self.mount_next);
        let has_matcher = std::mem::take(&mut self.matcher_next);
        let omitted = std::mem::take(&mut self.omit_next)
            || self.has_spread(guard_arguments)
            || handler.is_some_and(|node| self.has_spread(&[node]));
        if omitted && self.routers[router].framework == Framework::Mux {
            self.push_opaque(router, range);
            return;
        }
        self.touch(router);
        let kind = self.routers[router].framework.handler_kind();
        let handler = handler
            .filter(|_| !omitted)
            .map(|node| self.context.go_handler(node, kind));
        let mut guards = self.guard_names(guard_arguments);
        let unread_wrapper = handler
            .as_ref()
            .is_some_and(|handler| handler.unread_wrapper);
        let symbol = handler.map(|handler| {
            guards.extend(handler.guards);
            handler.symbol
        });
        let owner = self.routers[router].owner;
        self.routed_owners.insert(owner);
        let limit = self.routers[router].guards.len();
        for method in methods {
            self.records.push(Record {
                router,
                prefix,
                opaque: false,
                omitted,
                mount,
                has_matcher,
                limit,
                range,
                symbol: symbol.clone().flatten(),
                method: method.to_string(),
                path: path.to_string(),
                guards: guards.clone(),
                unread_wrapper,
                branch: self.current_branch(),
                body: None,
            });
        }
    }

    /// Keeps the place of a registration that omen cannot read. A gorilla/mux route that it
    /// can match is not known, so the routes after it give no entry.
    fn push_opaque(&mut self, router: usize, range: Span) {
        if self.routers[router].framework == Framework::Gin {
            return;
        }
        self.records.push(Record {
            router,
            prefix: true,
            opaque: true,
            omitted: false,
            mount: false,
            has_matcher: false,
            limit: 0,
            range,
            symbol: None,
            method: "ANY".to_string(),
            path: String::new(),
            guards: Vec::new(),
            unread_wrapper: false,
            branch: self.current_branch(),
            body: None,
        });
    }

    fn opaque_registration(&mut self, router: usize, outer: Node<'t>) -> bool {
        self.push_opaque(router, Span::of(&outer));
        true
    }

    /// The number of guards of a router that a route can have. `limit` is the number of
    /// guards that the router had at the time of the route. A router with retroactive
    /// guards has all of them.
    fn visible_guards(router: &Router, limit: Option<usize>) -> usize {
        match limit {
            Some(count) if !router.retroactive => count.min(router.guards.len()),
            _ => router.guards.len(),
        }
    }

    /// The prefix and the guards of a router at this time. The walk goes up from the router
    /// one time. A router that has no place that the file proves gives none. A chi router that
    /// `With` or `Group` did not make is a handler of its own: its parent sends requests to it,
    /// and it does not know the prefix or the middleware of its parent. The walk ends there.
    fn place_now(&self, id: usize, limit: Option<usize>) -> Option<Lineage> {
        let mut chain = vec![id];
        let mut current = id;
        loop {
            let router = &self.routers[current];
            if router.partial {
                return None;
            }
            match router.links.as_slice() {
                [] => break,
                _ if router.framework == Framework::Chi && !router.inline => break,
                [link] => {
                    current = link.parent;
                    chain.push(current);
                }
                _ => return None,
            }
        }
        let root = *chain.last()?;
        let mut base = self.routers[root].base.clone();
        let mut guards: Vec<String> = Vec::new();
        for pair in chain.windows(2).rev() {
            let (child, parent) = (pair[0], pair[1]);
            let link = &self.routers[child].links[0];
            let above = &self.routers[parent];
            let above_limit = (!above.retroactive).then_some(link.parent_len);
            extend_capped(&mut guards, above.pre.iter());
            let count = Self::visible_guards(above, above_limit);
            extend_capped(&mut guards, above.guards[..count].iter());
            base.extend(above.framework, &link.prefix);
        }
        let router = &self.routers[id];
        extend_capped(&mut guards, router.pre.iter());
        let count = Self::visible_guards(router, limit);
        extend_capped(&mut guards, router.guards[..count].iter());
        Some(Lineage { base, guards })
    }

    /// The chi router that serves the requests of a router: the router itself, or the router
    /// that `With` or `Group` made it from.
    fn chi_handler(&self, router: usize) -> Option<usize> {
        let mut current = router;
        loop {
            let found = &self.routers[current];
            match found.links.as_slice() {
                _ if found.framework != Framework::Chi => return None,
                [link] if found.inline => current = link.parent,
                _ => return Some(current),
            }
        }
    }

    /// Tells if the branch is the top of a function body or the level of the package: no
    /// condition, loop, closure, or earlier statement that can leave the body is around it.
    fn at_top(&self, branch: BranchId) -> bool {
        branch == ALWAYS_RUNS || self.helper_bodies.contains(&branch)
    }

    /// Tells if a registration in a branch that is not the place of the middleware still sees
    /// it: all the middleware that does not run with the router runs at one place, the
    /// registration runs only when that place runs, and the order is known or does not matter.
    fn runs_after_guards(&self, router: &Router, record: &Record, order: &BranchOrder) -> bool {
        let GuardBodies::One(Some(place)) = router.conditional_place else {
            return false;
        };
        let ordered = router.retroactive || router.guard_bodies == GuardBodies::One(record.body);
        let at = self
            .anchors
            .get(record.branch)
            .copied()
            .unwrap_or(record.branch);
        ordered && order.runs_whenever(place, at)
    }

    /// Tells if middleware of a router that adds middleware only for later routes comes from
    /// another body than the registration. The order of two bodies is not known.
    fn unordered(router: &Router, body: Option<BranchId>) -> bool {
        !router.retroactive
            && !matches!(router.guard_bodies, GuardBodies::None)
            && router.guard_bodies != GuardBodies::One(body)
    }

    /// The prefixes and the guards that the routers above a router give. Each router has
    /// one result, which shares its list with the result of its parent.
    fn up_of(&self, id: usize, memo: &mut [Option<Up>]) {
        let mut path = Vec::new();
        let mut current = id;
        while memo[current].is_none() {
            path.push(current);
            match self.routers[current].links.as_slice() {
                [link] => current = link.parent,
                _ => break,
            }
        }
        for node in path.into_iter().rev() {
            let up = self.compute_up(node, memo);
            memo[node] = Some(up);
        }
    }

    fn compute_up(&self, node: usize, memo: &[Option<Up>]) -> Up {
        let router = &self.routers[node];
        match router.links.as_slice() {
            [] => Up {
                state: router.base.state.clone(),
                guards: Rc::default(),
                conditional: false,
                unplaced: router.unplaced,
                dead: false,
            },
            [link] => {
                let above = &self.routers[link.parent];
                let Some(parent) = memo[link.parent].as_ref() else {
                    return Up::dead();
                };
                let above_limit = (!above.retroactive).then_some(link.parent_len);
                let count = Self::visible_guards(above, above_limit);
                let guards = if parent.guards.len() >= GUARD_CAPACITY
                    || (above.pre.is_empty() && count == 0)
                {
                    Rc::clone(&parent.guards)
                } else {
                    let mut guards = parent.guards.to_vec();
                    extend_capped(&mut guards, above.pre.iter());
                    extend_capped(&mut guards, above.guards[..count].iter());
                    Rc::new(guards)
                };
                Up {
                    state: parent
                        .state
                        .as_ref()
                        .and_then(|state| router.framework.extend(state, &link.prefix)),
                    guards,
                    conditional: parent.conditional
                        || above.pre_conditional
                        || count > above.conditional_from
                        || Self::unordered(above, link.body),
                    unplaced: router.unplaced || parent.unplaced,
                    dead: parent.dead || above.partial,
                }
            }
            _ => Up::dead(),
        }
    }

    /// Tells for each router if `own` holds for it or for a router above it. The mounts form a
    /// forest, so each router has one walk up to a router that is known.
    fn inherited(&self, own: impl Fn(usize) -> bool) -> Vec<bool> {
        let mut known: Vec<Option<bool>> = vec![None; self.routers.len()];
        for start in 0..self.routers.len() {
            let mut path = Vec::new();
            let mut current = start;
            let result = loop {
                if let Some(known) = known[current] {
                    break known;
                }
                path.push(current);
                if own(current) {
                    break true;
                }
                match self.routers[current].links.as_slice() {
                    [link] => current = link.parent,
                    _ => break false,
                }
            };
            for node in path {
                known[node] = Some(result);
            }
        }
        known.into_iter().map(|known| known == Some(true)).collect()
    }

    /// The tree of each router. The tree of a chi router is the tree of the router that `With` or
    /// `Group` came from. A parent has a lower number than its child.
    fn trees(&self) -> Vec<usize> {
        let mut trees: Vec<usize> = Vec::with_capacity(self.routers.len());
        for (id, router) in self.routers.iter().enumerate() {
            trees.push(match router.links.as_slice() {
                [link] if router.inline && link.parent < id => trees[link.parent],
                _ => id,
            });
        }
        trees
    }

    /// Places the routers of the factories, and gives the router of each factory that stands for
    /// the router of its one call.
    ///
    /// A call of a factory gives a new router, and the routes of the factory are on the router
    /// that the factory returns. The two are one router when the factory has one call. Then the
    /// routes of both are in one order, the order of the registrations, and the rules of the
    /// framework apply to them. When that call mounts the router, and the repository has no
    /// other use of the factory, the router has the place of the mount. Otherwise the place of
    /// the routes, or their order, depends on the calls, so omen marks the routers.
    fn place_factories(&mut self) -> HashMap<usize, Joined> {
        let mut fresh: Vec<(usize, String)> =
            std::mem::take(&mut self.fresh_of).into_iter().collect();
        fresh.sort_unstable();
        let in_repository = std::mem::take(&mut self.mounted_factories);
        let mut names = in_repository.clone();
        names.extend(self.registered_fresh.iter().cloned());
        let mut call_of: HashMap<&str, usize> = HashMap::new();
        for (router, name) in &fresh {
            if !self.routers[*router].links.is_empty() {
                names.insert(name.clone());
            }
            call_of.insert(name, *router);
        }
        // A registration that omen cannot read can replace a mount on the same tree that runs only
        // when the registration runs.
        let order = self.branch_tree.order();
        let trees = self.trees();
        let mut unread: HashMap<usize, Vec<BranchId>> = HashMap::new();
        for record in self.records.iter().filter(|record| record.opaque) {
            let branches = unread.entry(trees[record.router]).or_default();
            branches.push(record.branch);
        }
        let unread: HashMap<usize, BranchCover> = unread
            .into_iter()
            .map(|(tree, branches)| (tree, order.cover(branches)))
            .collect();
        let closed = self.inherited(|id| {
            let router = &self.routers[id];
            router.partial
                || match router.links.as_slice() {
                    [] => false,
                    [link] => unread
                        .get(&trees[link.parent])
                        .is_some_and(|cover| cover.runs_whenever(&order, link.branch)),
                    _ => true,
                }
        });
        let mut joined: HashMap<usize, Joined> = HashMap::new();
        for name in &names {
            let one = call_of
                .get(name.as_str())
                .copied()
                .filter(|_| self.fresh_calls.get(name) == Some(&1) && !self.attached.contains(name))
                .zip(self.returned_of.get(name).copied())
                .filter(|(call, _)| {
                    let call = &self.routers[*call];
                    !call.base.given && !call.partial
                });
            let place = one.map_or(&[][..], |(call, _)| self.routers[call].links.as_slice());
            let is_mounted = in_repository.contains(name) || !place.is_empty();
            let only_use = self
                .functions
                .get(name)
                .and_then(|function| function.child_by_field_name("name"))
                .and_then(|name| self.context.symbol_at(name))
                .is_some_and(|key| self.context.go_use_count(&key) == Some(1));
            match (one, place) {
                (Some((call, returned)), _) if !is_mounted => {
                    joined.insert(call, Joined { returned, only_use });
                }
                (Some((call, returned)), [link]) => {
                    let link = link.clone();
                    let root = &self.routers[returned];
                    let is_root = root.links.is_empty() && !root.base.given && !root.partial;
                    if is_root
                        && only_use
                        && !closed[call]
                        && self.find(link.parent) != self.find(returned)
                    {
                        self.join(link.parent, returned);
                        self.routers[returned].links.push(link);
                        joined.insert(call, Joined { returned, only_use });
                    } else {
                        self.attached.insert(name.clone());
                    }
                }
                _ => {
                    self.attached.insert(name.clone());
                }
            }
        }
        for name in &self.attached {
            for router in self.components.get(name).into_iter().flatten() {
                self.routers[*router].unplaced = true;
            }
        }
        // A mount gives a place to the router of its call, also when the routes of the factory
        // have none.
        for (router, name) in &fresh {
            if self.attached.contains(name)
                && self.registered_fresh.contains(name)
                && self.routers[*router].links.is_empty()
            {
                self.routers[*router].unplaced = true;
            }
        }
        for router in std::mem::take(&mut self.returned_handlers) {
            self.routers[router].links.clear();
        }
        joined
    }

    fn finish(mut self, out: &mut Vec<Draft>) {
        let joined = self.place_factories();
        let mut memo: Vec<Option<Up>> = (0..self.routers.len()).map(|_| None).collect();
        let own_tree = self.trees();
        // A parent has a lower number than its child.
        let mut own_root: Vec<usize> = Vec::with_capacity(self.routers.len());
        for (id, router) in self.routers.iter().enumerate() {
            let parent = match router.links.as_slice() {
                [link] if link.parent < id => Some(link.parent),
                _ => None,
            };
            own_root.push(parent.map_or(id, |parent| own_root[parent]));
        }
        // The router of the one call of a factory is the router that the factory returns.
        let mapping: Vec<usize> = (0..self.routers.len())
            .map(|id| joined.get(&id).map_or(id, |pair| pair.returned))
            .collect();
        let root_of: Vec<usize> = own_root
            .iter()
            .map(|root| {
                joined
                    .get(root)
                    .map_or(*root, |pair| own_root[pair.returned])
            })
            .collect();
        let tree_of: Vec<usize> = own_tree
            .iter()
            .map(|tree| {
                joined
                    .get(tree)
                    .map_or(*tree, |pair| own_tree[pair.returned])
            })
            .collect();
        // chi's `Mount` registers the pattern, the pattern and a slash, and the pattern and `/*`
        // for all methods. A route that has one of these keys on the same tree replaces the
        // mount, or the mount panics. Then the routers below the mount give no entry.
        // A route or an opaque record replaces a mount only when it runs whenever the mount runs.
        let order = self.branch_tree.order();
        let mut chi_keys_at: HashMap<BranchId, Vec<(usize, String, usize)>> = HashMap::new();
        let mut by_body: BTreeMap<(usize, String, Option<BranchId>), BTreeSet<usize>> =
            BTreeMap::new();
        let mut chi_opaque_at: HashMap<BranchId, Vec<usize>> = HashMap::new();
        let mut chi_opaque: HashSet<usize> = HashSet::new();
        let mut echo_opaque: HashSet<usize> = HashSet::new();
        for (index, record) in self.records.iter().enumerate() {
            let framework = self.routers[record.router].framework;
            if record.opaque {
                match framework {
                    Framework::Chi => {
                        if self.at_top(record.branch) {
                            chi_opaque.insert(tree_of[record.router]);
                        }
                        chi_opaque_at
                            .entry(record.branch)
                            .or_default()
                            .push(tree_of[record.router]);
                    }
                    Framework::Echo if self.at_top(record.branch) => {
                        echo_opaque.insert(root_of[record.router]);
                    }
                    _ => {}
                }
            } else if framework == Framework::Chi && !record.mount {
                chi_keys_at.entry(record.branch).or_default().push((
                    tree_of[record.router],
                    chi_tree_key(&record.path),
                    index,
                ));
            }
        }
        let mut mounts_at: HashMap<BranchId, Vec<usize>> = HashMap::new();
        for (id, router) in self.routers.iter().enumerate() {
            if let ([link], Framework::Chi, false) =
                (router.links.as_slice(), router.framework, router.inline)
            {
                mounts_at.entry(link.branch).or_default().push(id);
            }
        }
        let mut own_replaced = vec![false; self.routers.len()];
        let mut keys: BTreeMap<(usize, String), BTreeSet<usize>> = BTreeMap::new();
        let mut opaque: HashMap<usize, usize> = HashMap::new();
        order.walk(|branch, entering| {
            if !entering {
                for (tree, key, index) in chi_keys_at.get(&branch).into_iter().flatten() {
                    let slot = (*tree, key.clone());
                    if let Some(indexes) = keys.get_mut(&slot) {
                        indexes.remove(index);
                        if indexes.is_empty() {
                            keys.remove(&slot);
                        }
                    }
                    let slot = (*tree, key.clone(), self.records[*index].body);
                    if let Some(indexes) = by_body.get_mut(&slot) {
                        indexes.remove(index);
                        if indexes.is_empty() {
                            by_body.remove(&slot);
                        }
                    }
                }
                for tree in chi_opaque_at.get(&branch).into_iter().flatten() {
                    if let Some(count) = opaque.get_mut(tree) {
                        *count -= 1;
                    }
                }
                return;
            }
            for (tree, key, index) in chi_keys_at.get(&branch).into_iter().flatten() {
                keys.entry((*tree, key.clone())).or_default().insert(*index);
                by_body
                    .entry((*tree, key.clone(), self.records[*index].body))
                    .or_default()
                    .insert(*index);
            }
            for tree in chi_opaque_at.get(&branch).into_iter().flatten() {
                *opaque.entry(*tree).or_default() += 1;
            }
            for id in mounts_at.get(&branch).into_iter().flatten() {
                let [link] = self.routers[*id].links.as_slice() else {
                    continue;
                };
                let Some(tree) = tree_of.get(link.parent).copied() else {
                    continue;
                };
                own_replaced[*id] = opaque.get(&tree).is_some_and(|count| *count > 0)
                    || has_key_under(&keys, tree, &link.prefix)
                    || chi_mount_keys(&link.prefix).iter().any(|key| {
                        // A later route replaces the mount, and the order is known only in one
                        // body.
                        let indexes = by_body.get(&(tree, key.clone(), link.body));
                        indexes
                            .and_then(|indexes| indexes.last())
                            .is_some_and(|at| *at >= link.at)
                    });
            }
        });
        let mount_replaced = self.inherited(|id| own_replaced[id]);
        // The draft of each record, and the key that decides which records replace each other.
        let mut drafts: Vec<Option<(Draft, Duplicate)>> = Vec::new();
        // The records of a router that omen marks partial still replace routes, and omen omits
        // their entries.
        let mut forced: HashSet<usize> = HashSet::new();
        for record in &self.records {
            drafts.push(None);
            if record.opaque || mount_replaced[record.router] {
                continue;
            }
            let router = &self.routers[record.router];
            self.up_of(record.router, &mut memo);
            let Some(up) = memo[record.router].as_ref() else {
                continue;
            };
            let unreadable = router.partial || up.dead;
            let framework = router.framework;
            if unreadable && framework == Framework::Mux {
                continue;
            }
            // A hidden record of chi or gin only replaces other records, by its own pattern. It
            // needs to know only that the library accepts the path. The text of the path is as
            // long as the chain of mounts above the record, so a chain of mounts would take
            // quadratic time in all.
            let text_unused =
                record.omitted && matches!(framework, Framework::Chi | Framework::Gin);
            let composed = up
                .state
                .as_ref()
                .filter(|_| !up.dead)
                .and_then(|state| framework.extend(state, &record.path))
                .and_then(|state| {
                    if text_unused {
                        framework.accepts(&state).then(String::new)
                    } else {
                        framework.materialize(&state)
                    }
                });
            let path = match composed {
                Some(path) => path,
                None if unreadable => {
                    if framework == Framework::Echo {
                        echo_opaque.insert(root_of[record.router]);
                    }
                    record.path.clone()
                }
                None => continue,
            };
            if unreadable {
                forced.insert(drafts.len() - 1);
            }
            let mut guards = up.guards.to_vec();
            extend_capped(&mut guards, router.pre.iter());
            let count = Self::visible_guards(router, Some(record.limit));
            extend_capped(&mut guards, router.guards[..count].iter());
            extend_capped(&mut guards, record.guards.iter());
            let conditional = up.conditional
                || (router.pre_conditional || count > router.conditional_from)
                    && !self.runs_after_guards(router, record, &order)
                || Self::unordered(router, record.body);
            let duplicate = match framework {
                Framework::Chi => {
                    Duplicate::Chi(tree_of[record.router], chi_tree_key(&record.path))
                }
                Framework::Echo => Duplicate::Echo(root_of[record.router], echo_shape(&path)),
                Framework::Mux | Framework::Gin => Duplicate::None,
            };
            let draft = Draft {
                range: record.range,
                kind: EntryKind::HttpHandler,
                symbol: record.symbol.clone(),
                framework: framework.name(),
                route: Some(Route {
                    method: record.method.clone(),
                    parameters: path_parameters(framework, &path),
                    path: Some(path),
                    path_template: None,
                }),
                guards,
                basis: EntryBasis::Registered,
                variant: None,
                inline_handler: None,
                unknown: if up.unplaced {
                    Some(GuardsUnknownReason::UnresolvedRouter)
                } else if conditional {
                    Some(GuardsUnknownReason::ConditionalMiddleware)
                } else {
                    record
                        .unread_wrapper
                        .then_some(GuardsUnknownReason::UnreadMiddleware)
                },
            };
            let last = drafts.len() - 1;
            drafts[last] = Some((draft, duplicate));
        }
        let mut kept = Self::survivors(&self.records, &drafts, &order);
        let mux_roots: Vec<Option<usize>> = self
            .records
            .iter()
            .map(|record| {
                (self.routers[record.router].framework == Framework::Mux)
                    .then_some(root_of[record.router])
            })
            .collect();
        mux_order(
            &self.records,
            &drafts,
            &mux_roots,
            &mapping,
            &order,
            &mut kept,
        );
        let sides = self.sides(&joined, &own_tree, &own_root, &order);
        settle_factories(&self.records, &drafts, &sides, &mut kept);
        let chi_trees: Vec<Option<usize>> = self
            .records
            .iter()
            .map(|record| {
                (self.routers[record.router].framework == Framework::Chi)
                    .then_some(tree_of[record.router])
            })
            .collect();
        chi_precedence(&self.records, &chi_trees, &mut kept);
        let echo_roots: Vec<Option<usize>> = self
            .records
            .iter()
            .map(|record| {
                (self.routers[record.router].framework == Framework::Echo)
                    .then_some(root_of[record.router])
            })
            .collect();
        echo_precedence(&self.records, &drafts, &echo_roots, &mut kept);
        for (index, record) in self.records.iter().enumerate() {
            let router = record.router;
            let hidden = match self.routers[router].framework {
                Framework::Chi => chi_opaque.contains(&tree_of[router]),
                Framework::Echo => echo_opaque.contains(&root_of[router]),
                _ => false,
            };
            if hidden || record.omitted || forced.contains(&index) {
                kept[index] = false;
            }
        }
        for (index, draft) in drafts.into_iter().enumerate() {
            if let (Some((mut draft, _)), true) = (draft, kept[index]) {
                if draft.unknown == Some(GuardsUnknownReason::UnresolvedRouter) {
                    if let Some(path) = draft.route.as_mut().and_then(|route| route.path.as_mut()) {
                        *path = unresolved_path(path);
                    }
                }
                out.push(draft);
            }
        }
    }

    /// The side of each record on the router that a factory and its one call share. A factory
    /// with another use in the repository gives no side: the other use has the routes of the
    /// factory without the routes of the caller.
    fn sides(
        &self,
        joined: &HashMap<usize, Joined>,
        own_tree: &[usize],
        own_root: &[usize],
        order: &BranchOrder,
    ) -> Vec<Option<Side>> {
        let bodies = self.branch_tree.bodies(&self.helper_bodies);
        // chi keeps the routes of a mounted router in a tree of its own.
        let own = |router: usize| match self.routers[router].framework {
            Framework::Chi => own_tree[router],
            _ => own_root[router],
        };
        // The router of a call, with the router and the branch of the call. The router of a
        // factory, with the branch of its body.
        let mut callers: HashMap<usize, (usize, BranchId)> = HashMap::new();
        let mut factories: HashMap<usize, BranchId> = HashMap::new();
        for (call, pair) in joined.iter().filter(|(_, pair)| pair.only_use) {
            let shared = own(pair.returned);
            if let Some(body) = bodies[self.routers[pair.returned].created_in] {
                callers.insert(*call, (shared, self.routers[*call].created_in));
                factories.insert(shared, body);
            }
        }
        self.records
            .iter()
            .map(|record| {
                let router = own(record.router);
                if let Some((router, call)) = callers.get(&router) {
                    return Some(Side {
                        router: *router,
                        is_caller: true,
                        always: order.runs_whenever(record.branch, *call),
                    });
                }
                factories.get(&router).map(|body| Side {
                    router,
                    is_caller: false,
                    always: record.branch == *body,
                })
            })
            .collect()
    }

    /// Tells for each record if a later registration replaces it. chi and echo keep the last
    /// registration of a method and a path. A registration in a branch replaces only the
    /// registrations in that branch, because the code before it or in another branch can be the
    /// code that ran. gin and `net/http` panic on a second registration, so the walk does not
    /// read such a program. `mux_order` handles gorilla/mux.
    fn survivors(
        records: &[Record],
        drafts: &[Option<(Draft, Duplicate)>],
        order: &BranchOrder,
    ) -> Vec<bool> {
        let mut kept = vec![true; drafts.len()];
        let mut owners: HashMap<(usize, String), HashMap<String, BodyRecords>> = HashMap::new();
        let mut last_echo: HashMap<(usize, String, String), BodyRecords> = HashMap::new();
        let mut echo_seen: HashMap<(usize, String), BodyRecords> = HashMap::new();
        for (index, draft) in drafts.iter().enumerate() {
            let Some((_, duplicate)) = draft else {
                continue;
            };
            let method = records[index].method.clone();
            let place = (records[index].branch, records[index].body);
            match duplicate {
                Duplicate::None => {}
                Duplicate::Chi(tree, pattern) => {
                    let owned = owners.entry((*tree, pattern.clone())).or_default();
                    if method == "ANY" {
                        for known in CHI_METHODS {
                            let live = owned.entry(known.to_string()).or_default();
                            live.replace(order, place, index, |_| {});
                        }
                    } else {
                        let live = owned.entry(method).or_default();
                        live.replace(order, place, index, |_| {});
                    }
                }
                Duplicate::Echo(root, shape) => {
                    let seen = echo_seen.entry((*root, shape.clone())).or_default();
                    if method == UNREAD_METHOD {
                        seen.replace(order, place, index, |earlier| kept[earlier] = false);
                    } else {
                        seen.add(order, place, index);
                    }
                    let live = last_echo.entry((*root, method, shape.clone())).or_default();
                    live.replace(order, place, index, |earlier| kept[earlier] = false);
                }
            }
        }
        for (index, draft) in drafts.iter().enumerate() {
            if let Some((_, Duplicate::Chi(tree, pattern))) = draft {
                let Some(owned) = owners.get(&(*tree, pattern.clone())) else {
                    continue;
                };
                let place = (records[index].branch, records[index].body);
                let owns = |method: &str| {
                    owned
                        .get(method)
                        .is_some_and(|live| live.contains(order, place, index))
                };
                let method = &records[index].method;
                kept[index] = if method == "ANY" {
                    CHI_METHODS.iter().all(|known| owns(known))
                } else {
                    owns(method)
                };
            }
        }
        kept
    }
}

/// The router that the one call of a factory in its file gives, and the router that the factory
/// returns, are one router.
#[derive(Clone, Copy)]
struct Joined {
    returned: usize,
    /// The repository has no other use of the factory.
    only_use: bool,
}

/// The side of a registration on the router that a factory and its one call share. The factory
/// returns before its caller has the router, so each registration of the factory comes before
/// each registration of the caller.
#[derive(Clone, Copy)]
struct Side {
    /// The router that the factory returns, or the router above it.
    router: usize,
    is_caller: bool,
    /// The registration of a caller runs whenever the call runs. The registration of a factory
    /// runs whenever the factory runs.
    always: bool,
}

/// Clears `kept` for a route of a factory that its caller replaces, and for a route of the caller
/// that a route of the factory hides. chi and echo keep the last registration of a method and a
/// key. gorilla/mux gives a request to the first route that matches. The two routes have the
/// same key, and the method of the route that stays covers the method of the other. gin panics on
/// a second registration, so its records have no key and the two routes stay.
fn settle_factories(
    records: &[Record],
    drafts: &[Option<(Draft, Duplicate)>],
    sides: &[Option<Side>],
    kept: &mut [bool],
) {
    // The key of each record with a side: the router, the pattern, and the method that covers
    // each other method.
    let keys: Vec<Option<(Side, String, &str)>> = drafts
        .iter()
        .zip(sides)
        .map(|(draft, side)| {
            let (draft, duplicate) = draft.as_ref()?;
            let side = (*side)?;
            match duplicate {
                Duplicate::Chi(_, pattern) => Some((side, pattern.clone(), "ANY")),
                Duplicate::Echo(_, shape) => Some((side, shape.clone(), UNREAD_METHOD)),
                Duplicate::None if draft.framework == Framework::Mux.name() => {
                    let path = draft.route.as_ref()?.path.as_deref()?;
                    Some((side, mux_shape(path), "ANY"))
                }
                Duplicate::None => None,
            }
        })
        .collect();
    let is_mux = |index: usize| matches!(drafts[index], Some((_, Duplicate::None)));
    // The records that decide, each with the note that it matches each path below its own.
    let mut deciding: HashMap<(usize, &str, &str), bool> = HashMap::new();
    for (index, key) in keys.iter().enumerate() {
        let Some((side, pattern, _)) = key else {
            continue;
        };
        let record = &records[index];
        // A request that a matcher rejects goes to the next route.
        if side.always && side.is_caller != is_mux(index) && !record.has_matcher {
            let slot = (side.router, pattern.as_str(), record.method.as_str());
            *deciding.entry(slot).or_default() |= record.prefix;
        }
    }
    for (index, key) in keys.iter().enumerate() {
        let Some((side, pattern, every)) = key else {
            continue;
        };
        if side.is_caller != is_mux(index) {
            continue;
        }
        let record = &records[index];
        let decided = [record.method.as_str(), *every].iter().any(|method| {
            deciding
                .get(&(side.router, pattern.as_str(), *method))
                .is_some_and(|below| *below || !record.prefix)
        });
        if decided {
            kept[index] = false;
        }
    }
}

/// A branch of the code: the body of a condition, a loop, a case, or a function literal.
type BranchId = usize;

/// The code that always runs. It is the root of each `BranchTree`.
const ALWAYS_RUNS: BranchId = 0;

/// One value, or a note that there are several.
#[derive(Clone, Copy, PartialEq)]
enum GuardBodies {
    None,
    One(Option<BranchId>),
    Several,
}

impl GuardBodies {
    fn add(&mut self, value: Option<BranchId>) {
        *self = match *self {
            Self::None => Self::One(value),
            Self::One(known) if known == value => Self::One(known),
            _ => Self::Several,
        };
    }
}

/// A call that added middleware to a router.
struct GuardSite {
    router: usize,
    added_at: usize,
    before_routing: bool,
    branch: BranchId,
    /// A recovered panic can skip the call after a route ran. See `Context::is_go_recovered`.
    recovered: bool,
}

/// The branches of a file, each with a link to the branch around it.
struct BranchTree {
    parents: Vec<BranchId>,
    spans: Vec<(usize, usize)>,
}

impl Default for BranchTree {
    fn default() -> Self {
        Self {
            parents: vec![ALWAYS_RUNS],
            spans: vec![(0, usize::MAX)],
        }
    }
}

impl BranchTree {
    fn child_of(&mut self, parent: BranchId, span: (usize, usize)) -> BranchId {
        self.parents.push(parent);
        self.spans.push(span);
        self.parents.len() - 1
    }

    /// The start, the end, and the id of each branch. An outer branch is before the branches in
    /// it.
    fn by_start(&self) -> Vec<(usize, usize, BranchId)> {
        let mut spans: Vec<(usize, usize, BranchId)> = self
            .spans
            .iter()
            .enumerate()
            .map(|(branch, (start, end))| (*start, *end, branch))
            .collect();
        spans.sort_unstable_by_key(|(start, end, branch)| {
            (*start, std::cmp::Reverse(*end), *branch)
        });
        spans
    }

    /// The body of the function or the method around each branch. Call before `settle`.
    fn bodies(&self, helpers: &HashSet<BranchId>) -> Vec<Option<BranchId>> {
        let mut bodies: Vec<Option<BranchId>> = vec![None; self.parents.len()];
        for branch in 1..self.parents.len() {
            bodies[branch] = if helpers.contains(&branch) {
                Some(branch)
            } else {
                bodies[self.parents[branch]]
            };
        }
        bodies
    }

    /// The places of the branches in one walk of the tree.
    fn order(&self) -> BranchOrder {
        let count = self.parents.len();
        let mut children: Vec<Vec<BranchId>> = vec![Vec::new(); count];
        for branch in 1..count {
            children[self.parents[branch]].push(branch);
        }
        let mut starts = vec![0_usize; count];
        let mut sizes = vec![1_usize; count];
        let mut place = 0;
        let mut stack = vec![(ALWAYS_RUNS, false)];
        while let Some((branch, leaving)) = stack.pop() {
            if leaving {
                if branch != ALWAYS_RUNS {
                    sizes[self.parents[branch]] += sizes[branch];
                }
                continue;
            }
            starts[branch] = place;
            place += 1;
            stack.push((branch, true));
            stack.extend(children[branch].iter().rev().map(|child| (*child, false)));
        }
        BranchOrder { starts, sizes }
    }
}

/// The place of each branch in a walk of the tree. The branches inside a branch have the places
/// that follow it, so one comparison tells if a branch is around another.
struct BranchOrder {
    starts: Vec<usize>,
    sizes: Vec<usize>,
}

impl BranchOrder {
    /// Tells if code in `outer` runs whenever code in `inner` runs: `outer` is `inner` or a branch
    /// around it.
    fn runs_whenever(&self, outer: BranchId, inner: BranchId) -> bool {
        let start = self.starts[outer];
        (start..start + self.sizes[outer]).contains(&self.starts[inner])
    }

    /// Calls `visit` with `true` when the walk enters a branch and with `false` when it leaves.
    fn walk(&self, mut visit: impl FnMut(BranchId, bool)) {
        let mut by_place = vec![ALWAYS_RUNS; self.starts.len()];
        for (branch, start) in self.starts.iter().enumerate() {
            by_place[*start] = branch;
        }
        let mut open: Vec<BranchId> = Vec::new();
        for branch in by_place {
            while open
                .last()
                .is_some_and(|top| !self.runs_whenever(*top, branch))
            {
                if let Some(top) = open.pop() {
                    visit(top, false);
                }
            }
            visit(branch, true);
            open.push(branch);
        }
        while let Some(top) = open.pop() {
            visit(top, false);
        }
    }

    /// The set of the places that the branches cover, as sorted ranges with no overlap.
    fn cover(&self, branches: Vec<BranchId>) -> BranchCover {
        let mut ranges: Vec<(usize, usize)> = branches
            .into_iter()
            .map(|branch| {
                (
                    self.starts[branch],
                    self.starts[branch] + self.sizes[branch],
                )
            })
            .collect();
        ranges.sort_unstable();
        let mut outer: Vec<(usize, usize)> = Vec::new();
        for range in ranges {
            if outer.last().is_none_or(|last| range.0 >= last.1) {
                outer.push(range);
            }
        }
        BranchCover(outer)
    }
}

/// The branches around which a set of registrations runs.
struct BranchCover(Vec<(usize, usize)>);

impl BranchCover {
    /// Tells if a registration of the set runs whenever code in `branch` runs.
    fn runs_whenever(&self, order: &BranchOrder, branch: BranchId) -> bool {
        let place = order.starts[branch];
        let after = self.0.partition_point(|(start, _)| *start <= place);
        after > 0 && place < self.0[after - 1].1
    }
}

/// The records that can be the last registration of one key, by the body of their function. The
/// walk reads a function where the file declares it, not where a call runs it, so the order of
/// the records is the order of the registrations only in one body, or in the code at the level
/// of the package. This is the one rule of order for chi, echo, and gorilla/mux.
#[derive(Default)]
struct BodyRecords(HashMap<Option<BranchId>, LiveRecords>);

impl BodyRecords {
    fn add(&mut self, order: &BranchOrder, place: (BranchId, Option<BranchId>), index: usize) {
        self.0
            .entry(place.1)
            .or_default()
            .add(order, place.0, index);
    }

    /// Removes the records of the same body that the registration replaces, and adds it.
    fn replace(
        &mut self,
        order: &BranchOrder,
        place: (BranchId, Option<BranchId>),
        index: usize,
        mut dropped: impl FnMut(usize),
    ) {
        if let Some(live) = self.0.get_mut(&place.1) {
            live.replace_under(order, place.0, &mut dropped);
        }
        self.add(order, place, index);
    }

    fn contains(
        &self,
        order: &BranchOrder,
        place: (BranchId, Option<BranchId>),
        index: usize,
    ) -> bool {
        self.0
            .get(&place.1)
            .is_some_and(|live| live.contains(order, place.0, index))
    }
}

/// The records that can be the last registration of one key, by the place of their branch.
#[derive(Default)]
struct LiveRecords(BTreeSet<(usize, usize)>);

impl LiveRecords {
    fn add(&mut self, order: &BranchOrder, branch: BranchId, index: usize) {
        self.0.insert((order.starts[branch], index));
    }

    fn contains(&self, order: &BranchOrder, branch: BranchId, index: usize) -> bool {
        self.0.contains(&(order.starts[branch], index))
    }

    /// Removes each record in `branch` or in a branch inside it. A later registration in `branch`
    /// runs whenever such a record runs. Each record leaves one time.
    fn replace_under(
        &mut self,
        order: &BranchOrder,
        branch: BranchId,
        mut dropped: impl FnMut(usize),
    ) {
        let start = order.starts[branch];
        let end = start + order.sizes[branch];
        let replaced: Vec<(usize, usize)> = self.0.range((start, 0)..(end, 0)).copied().collect();
        for item in replaced {
            self.0.remove(&item);
            dropped(item.1);
        }
    }
}

/// The number of guards that a list keeps: the limit, and one more that shows that the list is
/// longer than the limit.
const GUARD_CAPACITY: usize = super::MAX_GUARDS + 1;

fn extend_capped<'g>(list: &mut Vec<String>, items: impl Iterator<Item = &'g String>) {
    let room = GUARD_CAPACITY.saturating_sub(list.len());
    list.extend(items.take(room).cloned());
}

/// The method of a registration whose method omen cannot read. It stands for each method.
const UNREAD_METHOD: &str = "*";

/// How a record can replace or hide another record.
enum Duplicate {
    None,
    /// The tree of the chi router, and the pattern.
    Chi(usize, String),
    /// The router of echo, and the path with the names of the parameters removed.
    Echo(usize, String),
}

/// Tells if a route of the tree has a key below a mount prefix. chi tries the static route
/// or the parameter route before the catch-all of the mount.
fn has_key_under(
    keys: &BTreeMap<(usize, String), BTreeSet<usize>>,
    tree: usize,
    prefix: &str,
) -> bool {
    let start = if prefix.ends_with('/') {
        chi_tree_key(prefix)
    } else {
        chi_tree_key(&format!("{prefix}/"))
    };
    keys.range((tree, start.clone())..)
        .next()
        .is_some_and(|((found, key), _)| *found == tree && key.starts_with(&start))
}

/// The keys of the nodes that `Mount` of chi v5.3.2 registers for a pattern.
fn chi_mount_keys(pattern: &str) -> Vec<String> {
    if pattern.ends_with('/') {
        return vec![chi_tree_key(&format!("{pattern}*"))];
    }
    vec![
        chi_tree_key(pattern),
        chi_tree_key(&format!("{pattern}/")),
        chi_tree_key(&format!("{pattern}/*")),
    ]
}

/// The key that the tree of chi gives to a pattern. Two patterns that differ only by the names
/// of their parameters have one node. This follows `patNextSegment` of chi v5.3.2. A pattern
/// that chi does not accept keeps its text.
fn chi_tree_key(pattern: &str) -> String {
    let mut key = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some(start) = rest.find('{') {
        if rest[..start].contains('*') {
            return pattern.to_string();
        }
        key.push_str(&rest[..start]);
        let mut depth = 0_usize;
        let mut end = None;
        for (offset, character) in rest[start..].char_indices() {
            match character {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(start + offset);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else {
            return pattern.to_string();
        };
        match rest[start + 1..end].split_once(':') {
            None => key.push_str("{}"),
            Some((_, expression)) => {
                key.push_str("{:");
                if !expression.is_empty() {
                    if !expression.starts_with('^') {
                        key.push('^');
                    }
                    key.push_str(expression);
                    if !expression.ends_with('$') {
                        key.push('$');
                    }
                }
                key.push('}');
            }
        }
        rest = &rest[end + 1..];
    }
    key.push_str(rest);
    key
}

/// The path of an echo route with the names of the parameters removed. echo uses one node
/// for two paths that differ only by these names.
fn echo_shape(path: &str) -> String {
    let mut shape = String::with_capacity(path.len());
    let mut skipping = false;
    let mut previous = ' ';
    for character in path.chars() {
        if skipping {
            if character == '/' {
                skipping = false;
                shape.push(character);
            }
        } else if character == ':' && previous != '\\' {
            skipping = true;
            shape.push(':');
        } else {
            shape.push(character);
        }
        previous = character;
    }
    shape
}

/// The template of a gorilla/mux route without the names of its variables. The library matches a
/// variable by its pattern only.
fn mux_shape(template: &str) -> String {
    let mut shape = String::with_capacity(template.len());
    let mut depth = 0_usize;
    let mut in_name = false;
    for character in template.chars() {
        match character {
            '{' => {
                depth += 1;
                in_name |= depth == 1;
                shape.push(character);
                continue;
            }
            '}' => {
                depth = depth.saturating_sub(1);
                in_name &= depth > 0;
            }
            ':' if depth == 1 => in_name = false,
            _ => {}
        }
        if !in_name {
            shape.push(character);
        }
    }
    shape
}

/// A part of a joined path, with the part before it.
struct Piece {
    text: String,
    parent: Option<Rc<Piece>>,
}

/// A joined path of the routers above a router. `slash` tells if the last part that is
/// not empty ends in a slash, which gin keeps.
#[derive(Clone, Default)]
struct PrefixState {
    top: Option<Rc<Piece>>,
    slash: bool,
}

impl Drop for Piece {
    fn drop(&mut self) {
        let mut next = self.parent.take();
        while let Some(node) = next {
            match Rc::try_unwrap(node) {
                Ok(mut inner) => next = inner.parent.take(),
                Err(_) => break,
            }
        }
    }
}

/// The prefixes and the guards that the routers above a router give.
struct Up {
    state: Option<PrefixState>,
    /// The first guards, at most `GUARD_CAPACITY`. A router with no guards of its own shares the
    /// list of the router above.
    guards: Rc<Vec<String>>,
    /// A guard of a router above can run or not run.
    conditional: bool,
    /// The place of the router or of a router above it is not known. See `Router::unplaced`.
    unplaced: bool,
    /// A router above is not known, or a router has more than one place.
    dead: bool,
}

impl Up {
    fn dead() -> Self {
        Self {
            state: None,
            guards: Rc::default(),
            conditional: false,
            unplaced: false,
            dead: true,
        }
    }
}

/// Tells if a text is an HTTP token, as a method name must be.
pub(super) fn is_http_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

/// Tells if a template has no empty segment, no `.` and no `..` segment. The router redirects a
/// request path that is not clean.
fn mux_template_is_clean(template: &str) -> bool {
    let mut segments = template.split('/').skip(1).peekable();
    while let Some(segment) = segments.next() {
        let last = segments.peek().is_none();
        if segment == "." || segment == ".." || (segment.is_empty() && !last) {
            return false;
        }
    }
    true
}

/// What a route path can match. A variable that has no constraint matches one segment, so a
/// finite set of paths cannot cover it. A constraint can limit a variable to a few values.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PathKind {
    Exact,
    Prefix,
    Variable,
    Constrained,
}

/// A trie of the literal start of path templates. A template is open when it matches more
/// than one path: it has a variable, or it is a prefix. Otherwise it matches one path. An edge
/// holds a run of bytes, so the trie has at most two nodes for each template, whatever the
/// length of the templates is.
#[derive(Default)]
struct PathTrie<'p> {
    /// The edge that leaves a node with a byte.
    edges: HashMap<(usize, u8), TrieEdge<'p>>,
    nodes: Vec<TrieNode>,
}

struct TrieEdge<'p> {
    /// The bytes of the edge, with the byte of the key first.
    label: &'p [u8],
    to: usize,
}

/// The indexes of the records at one node of the trie.
#[derive(Default)]
struct TrieNode {
    open: BTreeSet<usize>,
    exact: BTreeSet<usize>,
    below: BTreeSet<usize>,
}

/// The number of bytes that the two texts have in common at their start.
fn common_start(left: &[u8], right: &[u8]) -> usize {
    left.iter()
        .zip(right)
        .take_while(|(left, right)| left == right)
        .count()
}

impl<'p> PathTrie<'p> {
    fn add_node(&mut self, node: TrieNode) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    fn insert(&mut self, literal: &'p str, kind: PathKind, index: usize) {
        if self.nodes.is_empty() {
            self.add_node(TrieNode::default());
        }
        let mut node = 0;
        let mut rest = literal.as_bytes();
        while let Some(first) = rest.first() {
            let key = (node, *first);
            let next = match self.edges.get(&key) {
                None => {
                    let to = self.add_node(TrieNode::default());
                    self.edges.insert(key, TrieEdge { label: rest, to });
                    self.nodes[node].below.insert(index);
                    node = to;
                    break;
                }
                Some(edge) => {
                    let (label, to) = (edge.label, edge.to);
                    let shared = common_start(label, rest);
                    rest = &rest[shared..];
                    if shared == label.len() {
                        to
                    } else {
                        let (head, tail) = label.split_at(shared);
                        let under = &self.nodes[to];
                        let below = [&under.open, &under.exact, &under.below];
                        let below = below.into_iter().flatten().copied().collect();
                        let middle = self.add_node(TrieNode {
                            below,
                            ..TrieNode::default()
                        });
                        self.edges.insert(
                            key,
                            TrieEdge {
                                label: head,
                                to: middle,
                            },
                        );
                        self.edges
                            .insert((middle, tail[0]), TrieEdge { label: tail, to });
                        middle
                    }
                }
            };
            self.nodes[node].below.insert(index);
            node = next;
        }
        if kind == PathKind::Exact {
            self.nodes[node].exact.insert(index);
        } else {
            self.nodes[node].open.insert(index);
        }
    }

    /// Removes a template that `insert` added.
    fn remove(&mut self, literal: &str, kind: PathKind, index: usize) {
        let mut node = 0;
        let mut rest = literal.as_bytes();
        while let Some(first) = rest.first() {
            self.nodes[node].below.remove(&index);
            let edge = &self.edges[&(node, *first)];
            rest = &rest[edge.label.len()..];
            node = edge.to;
        }
        if kind == PathKind::Exact {
            self.nodes[node].exact.remove(&index);
        } else {
            self.nodes[node].open.remove(&index);
        }
    }

    /// Calls `visit` with each set of inserted templates that can match a path that the
    /// template can match. The sets can have more templates than the true number.
    fn visit_overlaps(
        &self,
        literal: &str,
        kind: PathKind,
        mut visit: impl FnMut(&BTreeSet<usize>),
    ) {
        if self.nodes.is_empty() {
            return;
        }
        let mut node = 0;
        let mut rest = literal.as_bytes();
        while let Some(first) = rest.first() {
            visit(&self.nodes[node].open);
            let Some(edge) = self.edges.get(&(node, *first)) else {
                return;
            };
            let shared = common_start(edge.label, rest);
            rest = &rest[shared..];
            if shared < edge.label.len() {
                // The template ends in the edge, or another path starts there.
                if rest.is_empty() && kind == PathKind::Constrained {
                    let under = &self.nodes[edge.to];
                    visit(&under.open);
                    visit(&under.exact);
                    visit(&under.below);
                }
                return;
            }
            node = edge.to;
        }
        visit(&self.nodes[node].open);
        if matches!(kind, PathKind::Exact | PathKind::Constrained) {
            visit(&self.nodes[node].exact);
        }
        if kind == PathKind::Constrained {
            visit(&self.nodes[node].below);
        }
    }

    fn overlaps(&self, literal: &str, kind: PathKind) -> usize {
        let mut count = 0;
        self.visit_overlaps(literal, kind, |set| count += set.len());
        count
    }

    /// The lowest index of a template that can match a path that the template can match.
    fn earliest(&self, literal: &str, kind: PathKind) -> Option<usize> {
        let mut lowest: Option<usize> = None;
        self.visit_overlaps(literal, kind, |set| {
            if let Some(first) = set.first() {
                lowest = Some(lowest.map_or(*first, |known| known.min(*first)));
            }
        });
        lowest
    }
}

/// The tries of one set of records, one for all methods and one for each method.
#[derive(Default)]
struct MethodTries<'p> {
    all: PathTrie<'p>,
    by_method: HashMap<String, PathTrie<'p>>,
}

impl<'p> MethodTries<'p> {
    fn insert(&mut self, method: &str, literal: &'p str, kind: PathKind, index: usize) {
        self.all.insert(literal, kind, index);
        self.by_method
            .entry(method.to_string())
            .or_default()
            .insert(literal, kind, index);
    }

    fn remove(&mut self, method: &str, literal: &str, kind: PathKind, index: usize) {
        self.all.remove(literal, kind, index);
        if let Some(trie) = self.by_method.get_mut(method) {
            trie.remove(literal, kind, index);
        }
    }

    /// Counts the templates that have a method in common with `method`.
    fn overlaps(&self, method: &str, literal: &str, kind: PathKind) -> usize {
        if method == "ANY" {
            return self.all.overlaps(literal, kind);
        }
        [method, "ANY"]
            .iter()
            .filter_map(|name| self.by_method.get(*name))
            .map(|trie| trie.overlaps(literal, kind))
            .sum()
    }

    /// The lowest index of a template that has a method in common with `method`.
    fn earliest(&self, method: &str, literal: &str, kind: PathKind) -> Option<usize> {
        if method == "ANY" {
            return self.all.earliest(literal, kind);
        }
        [method, "ANY"]
            .iter()
            .filter_map(|name| self.by_method.get(*name))
            .filter_map(|trie| trie.earliest(literal, kind))
            .min()
    }
}

/// The literal start of a route path, and if the path matches more than one value.
fn mux_literal(path: &str, prefix: bool) -> (&str, PathKind) {
    match path.find('{') {
        Some(start) if path[start..].contains(':') => (&path[..start], PathKind::Constrained),
        Some(start) => (&path[..start], PathKind::Variable),
        None if prefix => (path, PathKind::Prefix),
        None => (path, PathKind::Exact),
    }
}

/// gorilla/mux gives a request to the first route that matches. This clears `kept` for a
/// route that an earlier route can hide. A route is kept only when no earlier route of its
/// router, and no route of another router of the same tree, can match a path that it
/// matches. A registration that omen cannot read can match any path. The order of the
/// routers of one tree is not known, so a route of another router counts as earlier. The
/// check does not compare a variable or a matcher, so it can drop a route that is reachable.
fn mux_order(
    records: &[Record],
    drafts: &[Option<(Draft, Duplicate)>],
    roots: &[Option<usize>],
    mapping: &[usize],
    order: &BranchOrder,
    kept: &mut [bool],
) {
    let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
    for (index, root) in roots.iter().enumerate() {
        if let Some(root) = root {
            members.entry(*root).or_default().push(index);
        }
    }
    let readable = |index: usize| -> Option<(&str, PathKind, &str)> {
        let record = &records[index];
        let (draft, _) = drafts[index].as_ref()?;
        if record.opaque {
            return None;
        }
        let path = draft.route.as_ref()?.path.as_deref()?;
        let (literal, kind) = mux_literal(path, record.prefix);
        Some((literal, kind, record.method.as_str()))
    };
    // The routes of another router count as earlier. One walk of the branches holds the routes
    // that run whenever the code of the current branch runs.
    let mut at_branch: HashMap<BranchId, Vec<(usize, usize)>> = HashMap::new();
    for (root, indexes) in &members {
        for &index in indexes {
            at_branch
                .entry(records[index].branch)
                .or_default()
                .push((*root, index));
        }
    }
    let mut everything: HashMap<usize, MethodTries> = HashMap::new();
    let mut by_router: HashMap<(usize, usize), MethodTries> = HashMap::new();
    // The order of two routes is known only in one body. See `BodyRecords`.
    let mut by_body: HashMap<(usize, usize, Option<BranchId>), MethodTries> = HashMap::new();
    let mut unreadable_by_body: HashMap<(usize, usize, Option<BranchId>), BTreeSet<usize>> =
        HashMap::new();
    let mut unreadable: HashMap<usize, HashMap<usize, BTreeSet<usize>>> = HashMap::new();
    order.walk(|branch, entering| {
        let here = at_branch.get(&branch).map_or(&[][..], Vec::as_slice);
        if !entering {
            for &(root, index) in here {
                let router = mapping[records[index].router];
                match readable(index) {
                    Some((literal, kind, method)) => {
                        if let Some(tries) = everything.get_mut(&root) {
                            tries.remove(method, literal, kind, index);
                        }
                        if let Some(tries) = by_router.get_mut(&(root, router)) {
                            tries.remove(method, literal, kind, index);
                        }
                        let body = records[index].body;
                        if let Some(tries) = by_body.get_mut(&(root, router, body)) {
                            tries.remove(method, literal, kind, index);
                        }
                    }
                    None => {
                        if let Some(indexes) =
                            unreadable_by_body.get_mut(&(root, router, records[index].body))
                        {
                            indexes.remove(&index);
                        }
                        if let Some(routers) = unreadable.get_mut(&root) {
                            if let Some(indexes) = routers.get_mut(&router) {
                                indexes.remove(&index);
                                if indexes.is_empty() {
                                    routers.remove(&router);
                                }
                            }
                        }
                    }
                }
            }
            return;
        }
        for &(root, index) in here {
            let router = mapping[records[index].router];
            match readable(index) {
                Some((literal, kind, method)) => {
                    everything
                        .entry(root)
                        .or_default()
                        .insert(method, literal, kind, index);
                    by_router
                        .entry((root, router))
                        .or_default()
                        .insert(method, literal, kind, index);
                    by_body
                        .entry((root, router, records[index].body))
                        .or_default()
                        .insert(method, literal, kind, index);
                }
                None => {
                    unreadable_by_body
                        .entry((root, router, records[index].body))
                        .or_default()
                        .insert(index);
                    unreadable
                        .entry(root)
                        .or_default()
                        .entry(router)
                        .or_default()
                        .insert(index);
                }
            }
        }
        for &(root, index) in here {
            let router = mapping[records[index].router];
            let Some((literal, kind, method)) = readable(index) else {
                kept[index] = false;
                continue;
            };
            let routers = unreadable.get(&root);
            let others_unreadable = routers
                .is_some_and(|routers| routers.len() > usize::from(routers.contains_key(&router)));
            let body = records[index].body;
            let own_unreadable = unreadable_by_body
                .get(&(root, router, body))
                .and_then(BTreeSet::first)
                .is_some_and(|first| *first < index);
            let all = everything
                .get(&root)
                .map_or(0, |tries| tries.overlaps(method, literal, kind));
            let own_tries = by_router.get(&(root, router));
            let own = own_tries.map_or(0, |tries| tries.overlaps(method, literal, kind));
            let before = by_body
                .get(&(root, router, body))
                .and_then(|tries| tries.earliest(method, literal, kind))
                .is_some_and(|first| first < index);
            if others_unreadable || own_unreadable || all > own || before {
                kept[index] = false;
            }
        }
    });
}

/// The elements of a chi pattern, as the tree reads them: the static text, a parameter, a
/// regular expression, and a catch-all. A pattern that chi does not accept gives none.
fn chi_tokens(pattern: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut rest = pattern;
    loop {
        let parameter = rest.find('{');
        let wildcard = rest.find('*');
        match (parameter, wildcard) {
            (None, None) => {
                if !rest.is_empty() {
                    tokens.push(format!("s{rest}"));
                }
                return Some(tokens);
            }
            (Some(start), other) if other.is_none_or(|wild| start < wild) => {
                if start > 0 {
                    tokens.push(format!("s{}", &rest[..start]));
                }
                let mut depth = 0_usize;
                let mut end = None;
                for (offset, character) in rest[start..].char_indices() {
                    match character {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                end = Some(start + offset);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let end = end?;
                match rest[start + 1..end].split_once(':') {
                    None => tokens.push("p".to_string()),
                    Some((_, expression)) => {
                        let mut token = String::from("r");
                        if !expression.is_empty() && !expression.starts_with('^') {
                            token.push('^');
                        }
                        token.push_str(expression);
                        if !expression.is_empty() && !expression.ends_with('$') {
                            token.push('$');
                        }
                        tokens.push(token);
                    }
                }
                rest = &rest[end + 1..];
            }
            (Some(_), _) => return None,
            (None, Some(wild)) => {
                if wild + 1 != rest.len() {
                    return None;
                }
                if wild > 0 {
                    tokens.push(format!("s{}", &rest[..wild]));
                }
                tokens.push("c".to_string());
                return Some(tokens);
            }
        }
    }
}

/// chi tries the children of a node in the order static, regular expression, parameter,
/// and catch-all, and goes back when a child fails. A parameter or a catch-all can have
/// a sibling of higher order that takes the request, so its routes give no entry. Two
/// different regular expressions have an order that omen does not read. Each tree has one
/// walk over the elements of its patterns.
fn chi_precedence(records: &[Record], trees: &[Option<usize>], kept: &mut [bool]) {
    let entries: Vec<Option<(usize, Vec<String>)>> = records
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let tree = trees[index]?;
            if record.opaque || record.mount {
                return None;
            }
            Some((tree, chi_tokens(&record.path)?))
        })
        .collect();
    precedence(&entries, false, kept);
}

/// The path of an echo route up to its first wildcard, and if text follows the wildcard. The
/// router stores such a route on the node of the wildcard. A colon after a backslash is text.
fn echo_cut_at_star(path: &str) -> (&str, bool) {
    let mut previous = ' ';
    let mut in_parameter = false;
    for (index, character) in path.char_indices() {
        if in_parameter {
            in_parameter = character != '/';
        } else if character == ':' && previous != '\\' {
            in_parameter = true;
        } else if character == '*' {
            return (&path[..=index], index + 1 != path.len());
        }
        previous = character;
    }
    (path, false)
}

/// The elements of an echo path: the static text, a parameter, and a wildcard. echo reads
/// a colon after a backslash as text.
fn echo_tokens(path: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut text = String::new();
    let mut previous = ' ';
    let mut characters = path.chars().peekable();
    while let Some(character) = characters.next() {
        if character == ':' && previous != '\\' {
            if !text.is_empty() {
                tokens.push(format!("s{}", std::mem::take(&mut text)));
            }
            tokens.push("p".to_string());
            while characters.next_if(|next| *next != '/').is_some() {}
            previous = ' ';
        } else if character == '*' {
            if !text.is_empty() {
                tokens.push(format!("s{}", std::mem::take(&mut text)));
            }
            tokens.push("c".to_string());
            return tokens;
        } else {
            text.push(character);
            previous = character;
        }
    }
    if !text.is_empty() {
        tokens.push(format!("s{text}"));
    }
    tokens
}

/// echo tries the children of a node in the order static, parameter, and wildcard, and
/// goes back when a child fails. A parameter at the end of a path takes the rest of the
/// path. So a wildcard that has a parameter sibling gives no entry.
fn echo_precedence(
    records: &[Record],
    drafts: &[Option<(Draft, Duplicate)>],
    roots: &[Option<usize>],
    kept: &mut [bool],
) {
    let entries: Vec<Option<(usize, Vec<String>)>> = records
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let root = roots[index]?;
            if record.opaque {
                return None;
            }
            let (draft, _) = drafts[index].as_ref()?;
            let path = draft.route.as_ref()?.path.as_deref()?;
            Some((root, echo_tokens(path)))
        })
        .collect();
    precedence(&entries, true, kept);
}

/// One walk over the elements of the patterns of each tree. A pattern is a list of
/// elements. Each element of kind 0, 1, or 2 is a regular expression, a parameter, or a
/// catch-all.
fn precedence(entries: &[Option<(usize, Vec<String>)>], echo: bool, kept: &mut [bool]) {
    let mut edges: HashMap<(usize, String), usize> = HashMap::new();
    let mut counts: Vec<[usize; 3]> = Vec::new();
    let mut roots: HashMap<usize, usize> = HashMap::new();
    let mut walks: Vec<Vec<(usize, Option<usize>)>> = vec![Vec::new(); entries.len()];
    for (index, entry) in entries.iter().enumerate() {
        let Some((tree, tokens)) = entry else {
            continue;
        };
        let tree = *tree;
        let tokens = tokens.clone();
        let root = *roots.entry(tree).or_insert_with(|| {
            counts.push([0; 3]);
            counts.len() - 1
        });
        let mut node = root;
        for token in tokens {
            let kind = match token.as_bytes()[0] {
                b'r' => Some(0),
                b'p' => Some(1),
                b'c' => Some(2),
                _ => None,
            };
            let next = match edges.get(&(node, token.clone())) {
                Some(next) => *next,
                None => {
                    counts.push([0; 3]);
                    let next = counts.len() - 1;
                    edges.insert((node, token), next);
                    if let Some(kind) = kind {
                        counts[node][kind] += 1;
                    }
                    next
                }
            };
            walks[index].push((node, kind));
            node = next;
        }
    }
    for (index, walk) in walks.iter().enumerate() {
        for (node, kind) in walk {
            let siblings = counts[*node];
            let hidden = match kind {
                Some(2) if echo => siblings[1] > 0,
                _ if echo => false,
                Some(0) => siblings[0] > 1,
                Some(1) => siblings[0] > 0,
                Some(2) => siblings[0] > 0 || siblings[1] > 0,
                _ => false,
            };
            if hidden {
                kept[index] = false;
            }
        }
    }
}

/// A call that can end without a return: a panic, or a loop with no end.
const EXIT_ABORT: u8 = 1;
/// A `return`, a `goto`, a labelled `break` or `continue`, or a `defer` that can recover.
const EXIT_LEAVE: u8 = 2;
const EXIT_BREAK: u8 = 4;
const EXIT_CONTINUE: u8 = 8;
const EXIT_RECOVER: u8 = 16;
/// The flags after which the rest of a statement list may not run.
const EXIT_LEAVES: u8 = EXIT_ABORT | EXIT_LEAVE | EXIT_BREAK | EXIT_CONTINUE;

fn named_nodes(node: Node<'_>) -> Vec<Node<'_>> {
    syntax::items(node)
}

/// The specs of a `var` declaration. A group `var ( ... )` puts its specs in a
/// `var_spec_list`.
fn go_var_specs(declaration: Node<'_>) -> Vec<Node<'_>> {
    named_nodes(declaration)
        .into_iter()
        .flat_map(|child| match child.kind() {
            "var_spec_list" => named_nodes(child),
            _ => vec![child],
        })
        .filter(|spec| spec.kind() == "var_spec")
        .collect()
}

/// Whether a `receive_statement` declares its left side with `:=`.
fn go_declares(receive: Node<'_>) -> bool {
    let mut cursor = receive.walk();
    let declares = receive
        .children(&mut cursor)
        .any(|child| child.kind() == ":=");
    declares
}

/// A function, a method, or a package variable of a Go file, by kind and name.
type RefKey<'a> = (u8, &'a str);
const REF_FUNCTION: u8 = 0;
const REF_METHOD: u8 = 1;
const REF_VARIABLE: u8 = 2;
/// A call through a value: a call whose function omen does not know. See
/// `Context::reference_key`.
const REF_UNKNOWN: RefKey<'static> = (3, "");

/// The names of a Go file that a reach after a recovering `defer` reads.
struct Names<'a> {
    /// For each function, method, and package variable, the places of its declarations.
    spans: HashMap<RefKey<'a>, Vec<(usize, usize)>>,
    /// The field names of each struct type of the file.
    fields: HashSet<&'a str>,
    /// The type names of the file. A call of a type is a conversion.
    types: HashSet<&'a str>,
    /// For each receiver type of the file, the names of its methods.
    methods: HashMap<&'a str, HashSet<&'a str>>,
    /// The receivers of the methods of the file, in the order of the source.
    receivers: Vec<Receiver<'a>>,
}

/// The named receiver of a method, when the body of the method does not bind the name again.
struct Receiver<'a> {
    start: usize,
    end: usize,
    name: &'a str,
    /// The name of the type of the receiver, without `*` and type arguments.
    owner: &'a str,
}

/// The declarations of a Go file and the names that the code of each mentions. One spec can
/// declare many names, so each name gives the index of its declarations in `found`.
struct Reach<'a> {
    names: Names<'a>,
    owners: HashMap<RefKey<'a>, Vec<usize>>,
    found: Vec<Vec<RefKey<'a>>>,
}

/// The exit facts of a Go file. See `Context::go_exit_nodes` and `Context::is_go_recovered`.
pub(super) struct GoExits {
    nodes: HashSet<usize>,
    /// Sorted ranges of bytes that do not overlap.
    recovered: Vec<(usize, usize)>,
}

#[cfg(test)]
mod drop_tests {
    use super::*;
    use crate::parser::deep::{on_small_stack, DEPTH};

    #[test]
    fn a_deep_chain_of_path_parts_drops_on_a_small_stack() {
        on_small_stack(|| {
            let mut top: Option<Rc<Piece>> = None;
            for _ in 0..DEPTH {
                top = Some(Rc::new(Piece {
                    text: "a".to_string(),
                    parent: top,
                }));
            }
            drop(top);
        });
    }
}

#[cfg(test)]
mod trie_tests {
    use super::*;

    /// The rules of the trie without a trie: each template against each other template.
    #[derive(Default)]
    struct Plain(Vec<(String, PathKind, usize)>);

    impl Plain {
        fn matches(&self, literal: &str, kind: PathKind) -> Vec<usize> {
            let one_or_some = matches!(kind, PathKind::Exact | PathKind::Constrained);
            self.0
                .iter()
                .filter(|(known, known_kind, _)| {
                    let above = *known_kind != PathKind::Exact && literal.starts_with(known);
                    let same = *known_kind == PathKind::Exact && literal == known;
                    let below = known.len() > literal.len() && known.starts_with(literal);
                    above || (same && one_or_some) || (below && kind == PathKind::Constrained)
                })
                .map(|(_, _, index)| *index)
                .collect()
        }
    }

    const KINDS: [PathKind; 4] = [
        PathKind::Exact,
        PathKind::Prefix,
        PathKind::Variable,
        PathKind::Constrained,
    ];

    #[test]
    fn the_path_trie_gives_the_result_of_a_comparison_of_each_pair() {
        // A fixed sequence, so each run has the same paths.
        let mut state = 7u64;
        let mut next = |limit: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 33) % limit
        };
        for _ in 0..60 {
            let paths: Vec<(String, PathKind)> = (0..40)
                .map(|_| {
                    let length = next(9);
                    let path = (0..length)
                        .map(|_| if next(2) == 0 { 'a' } else { 'b' })
                        .collect();
                    (path, KINDS[next(4) as usize])
                })
                .collect();
            let mut trie = PathTrie::default();
            let mut plain = Plain::default();
            for (index, (path, kind)) in paths.iter().enumerate() {
                trie.insert(path, *kind, index);
                plain.0.push((path.clone(), *kind, index));
                if index % 3 == 2 {
                    let removed = next(plain.0.len() as u64) as usize;
                    let (path, kind, index) = plain.0.remove(removed);
                    trie.remove(&paths[index].0, kind, index);
                    assert_eq!(path, paths[index].0);
                }
                for (path, _) in &paths {
                    for kind in KINDS {
                        let expected = plain.matches(path, kind);
                        assert_eq!(trie.overlaps(path, kind), expected.len(), "{path}");
                        assert_eq!(
                            trie.earliest(path, kind),
                            expected.into_iter().min(),
                            "{path}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_nodes_of_the_path_trie_grow_with_the_routes_and_not_with_the_length_of_the_paths() {
        let literals: Vec<String> = (0..50)
            .map(|route| format!("/{}{route}/{}", "p".repeat(2_000), "s".repeat(2_000)))
            .collect();
        let mut trie = PathTrie::default();
        for (index, literal) in literals.iter().enumerate() {
            trie.insert(literal, PathKind::Exact, index);
        }
        assert!(
            trie.nodes.len() <= 2 * literals.len() + 1,
            "{} nodes",
            trie.nodes.len()
        );
        let held: usize = trie.nodes.iter().map(|node| node.below.len()).sum();
        assert!(held <= literals.len() * 4, "{held} indexes");
        for (index, literal) in literals.iter().enumerate() {
            assert_eq!(trie.earliest(literal, PathKind::Exact), Some(index));
        }
    }
}
