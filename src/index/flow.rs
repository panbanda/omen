//! Where the statements that bind a name run.
//!
//! In a language where a function limits its names, one function can bind a
//! name many times. The regions tell which of these bindings a use of the name
//! can see. The walk records a region for each node whose statements can run
//! zero times or many times, and for each definition and function value, when
//! the region binds a name.

use std::ops::Range;

use tree_sitter::Node;

/// Why the statements in a node do not run exactly one time after the
/// statements before the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionKind {
    /// The statements can run or not, as the body of `if` does.
    Branch,
    /// The statements can run many times.
    Loop,
    /// The body of a function value without a name. It can run later.
    Closure,
}

/// The node kinds of the regions of a language.
#[derive(Debug, Clone, Copy, Default)]
pub struct RegionKinds {
    pub branches: &'static [&'static str],
    pub loops: &'static [&'static str],
    pub closures: &'static [&'static str],
}

impl RegionKinds {
    pub fn of(&self, kind: &str) -> Option<RegionKind> {
        [
            (self.branches, RegionKind::Branch),
            (self.loops, RegionKind::Loop),
            (self.closures, RegionKind::Closure),
        ]
        .into_iter()
        .find(|(kinds, _)| kinds.contains(&kind))
        .map(|(_, region)| region)
    }

    /// Each kind in the table. The grammar lint examines these kinds.
    pub fn kinds(&self) -> Vec<&'static str> {
        [self.branches, self.loops, self.closures].concat()
    }
}

/// The part of a file that the statements of one node are in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    /// A statement of the region runs before each later statement in these bytes.
    pub within: Range<usize>,
    /// The bytes of the nearest function value without a name, in the same
    /// definition, that contains the region.
    pub closure: Option<Range<usize>>,
}

impl Region {
    /// The region of a file or of a definition.
    pub fn definition(node: Range<usize>) -> Self {
        Region {
            within: node,
            closure: None,
        }
    }

    /// The region of a node of the kind `kind` in this region.
    pub fn child(&self, node: Node<'_>, kind: RegionKind) -> Self {
        let closure = match kind {
            RegionKind::Closure => Some(node.byte_range()),
            _ => self.closure.clone(),
        };
        Region {
            within: node.start_byte()..end_before_alternative(node),
            closure,
        }
    }
}

/// The end of the statements of a node before the part that runs in place of
/// them: the `else` of a statement without a block, or the `rescue`, `else`,
/// or `ensure` of a Ruby body.
fn end_before_alternative(node: Node<'_>) -> usize {
    let alternative = if ["begin", "body_statement"].contains(&node.kind()) {
        let mut cursor = node.walk();
        let handler = node
            .named_children(&mut cursor)
            .find(|child| ["rescue", "else", "ensure"].contains(&child.kind()));
        handler
    } else {
        node.child_by_field_name("alternative")
    };
    alternative.map_or(node.end_byte(), |alternative| alternative.start_byte())
}

/// Where a local name gets its value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Binding {
    /// A byte of the statement that binds the name.
    pub at: usize,
    /// The first byte at which the name has the value.
    pub from: usize,
    /// The position of the region in `FileSymbols::regions`.
    pub region: usize,
}
