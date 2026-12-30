//! Rust symbols.

use tree_sitter::Node;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::index::extract::{
    find_descendant, type_argument_names, Condition, Context, DefinitionRule, Draft, LanguageSpec,
    NameRule, Scope, ScopeRole,
};
use crate::index::model::{Exported, Span, SymbolKind};

use crate::index::model::{ImportBinding, ImportKind};

const USE_DECLARATION: &str = "use_declaration";
const USE_AS_CLAUSE: &str = "use_as_clause";
const USE_WILDCARD: &str = "use_wildcard";
const SCOPED_USE_LIST: &str = "scoped_use_list";
const USE_LIST: &str = "use_list";
const SELF: &str = "self";

use crate::index::calls::CallSyntax;

/// `self` is the object and `Self` is its type. `super` is a module in a
/// path, not a parent type, thus the table has no parent words.
const CALL_SYNTAX: CallSyntax = CallSyntax {
    calls: &[("call_expression", "function", "arguments")],
    constructions: &[],
    members: &[("field_expression", "value", "field")],
    paths: &[("scoped_identifier", "path", "name")],
    names: &[IDENTIFIER],
    self_words: &["self", "Self"],
    super_words: &[],
    locals: &[(LET_DECLARATION, "pattern", "type", "value")],
    parameters: &[("parameter", "pattern", "type")],
    return_type_field: "return_type",
    literals: &[],
};

use crate::index::calls::{value_range, Call, Callee, LocalName};
use crate::index::model::{Receiver, ReferenceKind};

const TOKEN_TREE: &str = "token_tree";

pub struct Rust;

const BRACKETED_TYPE: &str = "bracketed_type";
const QUALIFIED_TYPE: &str = "qualified_type";
const IMPL_ITEM: &str = "impl_item";
const TRAIT_ITEM: &str = "trait_item";
const MOD_ITEM: &str = "mod_item";
const CLOSURE_EXPRESSION: &str = "closure_expression";
const LET_DECLARATION: &str = "let_declaration";
const FOR_EXPRESSION: &str = "for_expression";
const REFERENCE_EXPRESSION: &str = "reference_expression";
const TUPLE_PATTERN: &str = "tuple_pattern";
const TUPLE_STRUCT_PATTERN: &str = "tuple_struct_pattern";
const FIELD_PATTERN: &str = "field_pattern";
const SHORTHAND_FIELD_IDENTIFIER: &str = "shorthand_field_identifier";
const GENERIC_PATTERN: &str = "generic_pattern";
const LET_CONDITION: &str = "let_condition";
const MATCH_ARM: &str = "match_arm";
const CLOSURE_PARAMETERS: &str = "closure_parameters";
const TUPLE_EXPRESSION: &str = "tuple_expression";
const IDENTIFIER: &str = "identifier";
const TYPE_IDENTIFIER: &str = "type_identifier";
const GENERIC_TYPE: &str = "generic_type";
const SCOPED_TYPE_IDENTIFIER: &str = "scoped_type_identifier";
const REFERENCE_TYPE: &str = "reference_type";
const VISIBILITY_MODIFIER: &str = "visibility_modifier";
const ATTRIBUTE_ITEM: &str = "attribute_item";
const FUNCTION_ITEM: &str = "function_item";
const FUNCTION_SIGNATURE_ITEM: &str = "function_signature_item";

/// The number of the `cfg` attributes in the memo of the extraction.
const CONDITION_MEMO: u8 = 0;

/// The number of the table of text IDs in the memo of the extraction.
const TEXT_ID_MEMO: u8 = 1;

/// The number of the text ID of an `impl` block header in the memo of the
/// extraction.
const IMPLEMENTATION_MEMO: u8 = 2;

/// The number of the children of a token tree in the memo of the extraction.
const TOKENS_MEMO: u8 = 3;

/// The memo of the condition of each scope, by the ID of the node of the scope.
const SCOPE_CONDITION_MEMO: u8 = 4;

/// The types that hold the object of a method and give its methods.
const SELF_WRAPPERS: [&str; 2] = ["Arc", "Rc"];

/// The longest text of a first value that `self_wrapper` reads.
const SELF_WRAPPER_LIMIT: usize = 48;

const DEFINITIONS: &[DefinitionRule] = &[
    DefinitionRule::function(FUNCTION_ITEM, NameRule::Field("name")),
    DefinitionRule::function(FUNCTION_SIGNATURE_ITEM, NameRule::Field("name")),
    DefinitionRule::new("struct_item", SymbolKind::Struct, NameRule::Field("name")),
    DefinitionRule::new("union_item", SymbolKind::Struct, NameRule::Field("name")),
    DefinitionRule::new("enum_item", SymbolKind::Enum, NameRule::Field("name")),
    DefinitionRule::new(TRAIT_ITEM, SymbolKind::Trait, NameRule::Field("name")),
    DefinitionRule::new("type_item", SymbolKind::TypeAlias, NameRule::Field("name")),
    DefinitionRule::new(MOD_ITEM, SymbolKind::Module, NameRule::Field("name")),
    DefinitionRule::new(CLOSURE_EXPRESSION, SymbolKind::Function, NameRule::Hook),
    DefinitionRule::new(
        "field_declaration",
        SymbolKind::Field,
        NameRule::Field("name"),
    ),
];

/// The name of a type without its path, its generic arguments, and its reference.
fn type_name(mut node: Node<'_>, context: &Context<'_, '_>) -> Option<String> {
    loop {
        node = match node.kind() {
            TYPE_IDENTIFIER => return Some(context.text(node)),
            GENERIC_TYPE | REFERENCE_TYPE => node.child_by_field_name("type")?,
            SCOPED_TYPE_IDENTIFIER => node.child_by_field_name("name")?,
            _ => return find_descendant(node, &[TYPE_IDENTIFIER]).map(|name| context.text(name)),
        };
    }
}

/// The modules in the path of a type, as `a::b` in `a::b::Node`. The words
/// `crate`, `self`, and `super` are not names of modules.
fn type_modules(mut node: Node<'_>, context: &Context<'_, '_>) -> Vec<String> {
    loop {
        node = match node.kind() {
            GENERIC_TYPE | REFERENCE_TYPE => match node.child_by_field_name("type") {
                Some(inner) => inner,
                None => return Vec::new(),
            },
            SCOPED_TYPE_IDENTIFIER => {
                let Some(path) = node.child_by_field_name("path") else {
                    return Vec::new();
                };
                return context
                    .text(path)
                    .split("::")
                    .map(|segment| segment.trim().to_string())
                    .filter(|segment| !["crate", "self", "super", ""].contains(&segment.as_str()))
                    .collect();
            }
            _ => return Vec::new(),
        };
    }
}

/// The ID of `text` in the file. Two texts have one ID only when they are
/// equal. A definition keeps the ID and not the text, because many
/// definitions can have the text of one long attribute.
fn text_id(text: String, context: &Context<'_, '_>) -> usize {
    let key = (0, TEXT_ID_MEMO);
    let table = context.memo.borrow().get(&key).cloned();
    let table =
        match table.and_then(|found| found.downcast::<RefCell<HashMap<String, usize>>>().ok()) {
            Some(table) => table,
            None => {
                let table = Rc::new(RefCell::new(HashMap::new()));
                context.memo.borrow_mut().insert(key, table.clone());
                table
            }
        };
    let mut table = table.borrow_mut();
    let next = table.len();
    *table.entry(text).or_insert(next)
}

/// The text ID of the `cfg` attributes of each child of `parent` that has
/// one, by the ID of the child. The function reads the children of a parent
/// one time, because a search for the attributes before each child costs the
/// number of the children.
fn child_conditions(parent: Node<'_>, context: &Context<'_, '_>) -> Rc<HashMap<usize, usize>> {
    let key = (parent.id(), CONDITION_MEMO);
    if let Some(found) = context.memo.borrow().get(&key) {
        if let Ok(found) = Rc::clone(found).downcast::<HashMap<usize, usize>>() {
            return found;
        }
    }
    let mut found = HashMap::new();
    let mut pending = String::new();
    let mut cursor = parent.walk();
    for child in parent.children(&mut cursor) {
        let kind = child.kind();
        if kind == ATTRIBUTE_ITEM {
            let text: String = context.text(child).split_whitespace().collect();
            if text.starts_with("#[cfg(") {
                pending.push_str(&text);
            }
        } else if !kind.contains("comment") && !pending.is_empty() {
            found.insert(child.id(), text_id(std::mem::take(&mut pending), context));
        }
    }
    let found = Rc::new(found);
    context.memo.borrow_mut().insert(key, found.clone());
    found
}

/// The text ID of the header of an `impl` block, which is the text before its
/// body with one space between the words.
fn implementation_id(block: Node<'_>, context: &Context<'_, '_>) -> usize {
    let key = (block.id(), IMPLEMENTATION_MEMO);
    if let Some(found) = context.memo.borrow().get(&key) {
        if let Ok(found) = Rc::clone(found).downcast::<usize>() {
            return *found;
        }
    }
    let end = block
        .child_by_field_name("body")
        .map_or(block.end_byte(), |body| body.start_byte());
    let header = context.source.get(block.start_byte()..end);
    let header = String::from_utf8_lossy(header.unwrap_or_default());
    let id = text_id(
        header.split_whitespace().collect::<Vec<&str>>().join(" "),
        context,
    );
    context.memo.borrow_mut().insert(key, Rc::new(id));
    id
}

/// The `cfg` attributes of a function and of the items that contain it.
fn condition<'tree>(node: Node<'tree>, context: &Context<'_, 'tree>) -> Option<Condition> {
    let around = scope_condition(context);
    let own = own_condition(node, context);
    if around.attributes.is_empty() && own.is_none() {
        return None;
    }
    Some(Condition {
        attributes: around.attributes.iter().copied().chain(own).collect(),
        implementation: around
            .implementation
            .map(|position| implementation_id(context.scopes[position].node, context)),
    })
}

/// The text ID of the `cfg` attributes of an item itself.
fn own_condition<'tree>(item: Node<'tree>, context: &Context<'_, 'tree>) -> Option<usize> {
    let parent = context.parent(item)?;
    child_conditions(parent, context).get(&item.id()).copied()
}

/// The `cfg` attributes of the scopes around an item, and the position of the
/// nearest scope that is an `impl` block.
#[derive(Clone, Default)]
struct ScopeCondition {
    attributes: Rc<[usize]>,
    implementation: Option<usize>,
}

/// The condition of the innermost scope. Each scope adds its part to the
/// condition of the scope around it one time, because a read of all the
/// scopes for each item costs the depth of the item.
fn scope_condition(context: &Context<'_, '_>) -> ScopeCondition {
    let key = |position: usize| (context.scopes[position].node.id(), SCOPE_CONDITION_MEMO);
    let known = (0..context.scopes.len()).rev().find_map(|position| {
        let found = context.memo.borrow().get(&key(position)).cloned()?;
        let found = found.downcast::<ScopeCondition>().ok()?;
        Some((position + 1, ScopeCondition::clone(&found)))
    });
    let (first, mut condition) = known.unwrap_or_default();
    for position in first..context.scopes.len() {
        let scope = context.scopes[position].node;
        if let Some(own) = own_condition(scope, context) {
            condition.attributes = condition.attributes.iter().copied().chain([own]).collect();
        }
        if scope.kind() == IMPL_ITEM {
            condition.implementation = Some(position);
        }
        let mut memo = context.memo.borrow_mut();
        memo.insert(key(position), Rc::new(condition.clone()));
    }
    condition
}

/// The name of the wrapper type when the value that starts at the byte
/// `start` is the object of the method in a wrapper, and the value is the full
/// value of a `let` statement. The forms are `Arc::new(self)`,
/// `Arc::clone(self)`, `Arc::clone(&self)`, the same forms of `Rc`, and
/// `self.clone()`, which gives an empty name. A different text gives `None`.
pub fn self_wrapper(source: &[u8], start: usize) -> Option<String> {
    let rest = source.get(start..)?;
    let end = rest
        .iter()
        .take(SELF_WRAPPER_LIMIT)
        .position(|byte| *byte == b';')?;
    let text: String = std::str::from_utf8(&rest[..end])
        .ok()?
        .split_whitespace()
        .collect();
    if text == "self.clone()" {
        return Some(String::new());
    }
    SELF_WRAPPERS.into_iter().find_map(|wrapper| {
        let call = text.strip_prefix(wrapper)?.strip_prefix("::")?;
        ["new(self)", "clone(self)", "clone(&self)"]
            .contains(&call)
            .then(|| wrapper.to_string())
    })
}

/// The wrapper type of the `self` parameter of a method, as `Arc` for
/// `self: &'a mut Arc<Self>`. The type argument is `Self` or the name of the
/// type of the `impl` block.
fn self_parameter_wrapper(function: Node<'_>, context: &Context<'_, '_>) -> Option<&'static str> {
    let parameters = function.child_by_field_name("parameters")?;
    let mut cursor = parameters.walk();
    let first = parameters.named_children(&mut cursor).next()?;
    let pattern = first.child_by_field_name("pattern")?;
    if first.kind() != "parameter" || !context.text(pattern).ends_with("self") {
        return None;
    }
    let mut declared = first.child_by_field_name("type")?;
    if declared.kind() == REFERENCE_TYPE {
        declared = declared.child_by_field_name("type")?;
    }
    if declared.kind() != GENERIC_TYPE {
        return None;
    }
    let wrapper = declared.child_by_field_name("type")?;
    let wrapper = match wrapper.kind() {
        SCOPED_TYPE_IDENTIFIER => wrapper.child_by_field_name("name")?,
        _ => wrapper,
    };
    let wrapper = context.text(wrapper);
    let wrapper = SELF_WRAPPERS.into_iter().find(|known| *known == wrapper)?;
    let arguments = declared.child_by_field_name("type_arguments")?;
    let argument: String = context.text(arguments).split_whitespace().collect();
    let owner = context.scopes.last().map(|scope| scope.name.as_str());
    let content = argument.strip_prefix('<')?.strip_suffix('>')?;
    (content == "Self" || Some(content) == owner).then_some(wrapper)
}

/// `pub` exports an item. `pub(crate)` and the other restricted forms do not.
fn visibility(node: Node<'_>, context: &Context<'_, '_>) -> Exported {
    let mut cursor = node.walk();
    let public = node
        .children(&mut cursor)
        .any(|child| child.kind() == VISIBILITY_MODIFIER && context.text(child) == "pub");
    if public {
        Exported::Exported
    } else {
        Exported::NotExported
    }
}

/// A method of a trait implementation has the visibility of the trait. This
/// function finds the trait only when the trait is adjacent to the `impl` block.
fn trait_visibility(implementation: Node<'_>, context: &Context<'_, '_>) -> Exported {
    let Some(reference) = implementation.child_by_field_name("trait") else {
        return Exported::NotExported;
    };
    let name = match reference.kind() {
        TYPE_IDENTIFIER => Some(reference),
        GENERIC_TYPE => reference
            .child_by_field_name("type")
            .filter(|base| base.kind() == TYPE_IDENTIFIER),
        _ => None,
    }
    .map(|name| context.text(name));
    let definition = name.as_ref().and_then(|name| {
        let parent = implementation.parent()?;
        let mut cursor = parent.walk();
        let definition = parent.children(&mut cursor).find(|item| {
            item.kind() == TRAIT_ITEM
                && item
                    .child_by_field_name("name")
                    .is_some_and(|candidate| &context.text(candidate) == name)
        });
        definition
    });
    match definition {
        Some(definition) => visibility(definition, context),
        None => Exported::Unknown(format!(
            "the trait `{}` is not in this scope of the file",
            context.text(reference)
        )),
    }
}

/// The value of `&value`, or the value itself.
fn referenced(value: Node<'_>) -> Node<'_> {
    (value.kind() == REFERENCE_EXPRESSION)
        .then(|| value.child_by_field_name("value"))
        .flatten()
        .unwrap_or(value)
}

/// The names that a pattern binds. The grammar gives a constant and a unit
/// variant, as `None`, the form of a name. Rust code writes them with an
/// upper-case first letter, and a variable with a lower-case one.
fn pattern_names(pattern: Node<'_>, context: &Context<'_, '_>) -> Vec<String> {
    let mut names = Vec::new();
    // A stack in place of recursion, because a pattern can nest to any depth.
    let mut pending = vec![pattern];
    while let Some(node) = pending.pop() {
        let kind = node.kind();
        if [IDENTIFIER, SHORTHAND_FIELD_IDENTIFIER].contains(&kind) {
            let name = context.text(node);
            if !name.starts_with(char::is_uppercase) {
                names.push(name);
            }
            continue;
        }
        // The path of a variant, and the name of a field before its pattern,
        // are not patterns.
        let not_pattern = match kind {
            TUPLE_STRUCT_PATTERN => node.child_by_field_name("type"),
            FIELD_PATTERN if node.child_by_field_name("pattern").is_some() => {
                node.child_by_field_name("name")
            }
            GENERIC_PATTERN => continue,
            _ if kind == FIELD_PATTERN || kind.ends_with("_pattern") => None,
            _ => continue,
        };
        let mut cursor = node.walk();
        let parts: Vec<Node<'_>> = node
            .named_children(&mut cursor)
            .filter(|part| Some(*part) != not_pattern)
            .collect();
        pending.extend(parts.into_iter().rev());
    }
    names
}

/// The names of `let (a, b) = value`. A call gives each name one result, and
/// a tuple gives each name the value at its position.
fn tuple_names(
    pattern: Node<'_>,
    value: Option<Node<'_>>,
    context: &Context<'_, '_>,
    out: &mut Vec<LocalName>,
) {
    let mut cursor = pattern.walk();
    let parts: Vec<Node<'_>> = pattern
        .children(&mut cursor)
        .filter(|part| !part.is_extra() && !["(", ")", ","].contains(&part.kind()))
        .collect();
    let values: Option<Vec<Node<'_>>> =
        value
            .filter(|value| value.kind() == TUPLE_EXPRESSION)
            .map(|tuple| {
                let mut cursor = tuple.walk();
                tuple
                    .named_children(&mut cursor)
                    .filter(|item| !item.is_extra())
                    .collect()
            });
    for (index, part) in parts.iter().enumerate() {
        if part.kind() != IDENTIFIER {
            let names = pattern_names(*part, context);
            out.extend(names.into_iter().map(LocalName::untyped));
            continue;
        }
        let own = values
            .as_ref()
            .filter(|values| values.len() == parts.len())
            .map(|values| referenced(values[index]));
        let shared = value.filter(|_| values.is_none());
        out.push(LocalName {
            value: own.or(shared).map(value_range),
            result_index: shared.map(|_| index),
            ..LocalName::untyped(context.text(*part))
        });
    }
}

/// Tells if an item around the node has the type parameter `name`.
fn is_type_parameter(name: &str, context: &Context<'_, '_>) -> bool {
    context.ancestors.iter().any(|item| {
        let parameters = item.child_by_field_name("type_parameters");
        parameters.is_some_and(|parameters| {
            let mut cursor = parameters.walk();
            let found = parameters.named_children(&mut cursor).any(|parameter| {
                let declared = parameter.child_by_field_name("name").unwrap_or(parameter);
                context.text_is(declared, name)
            });
            found
        })
    })
}

/// Reads `<Type as Trait>::name()` as a call of `name` of the type, and
/// `<Type>::name()` in the same way. The trait has the method when the type
/// is a type parameter or is not a named type.
fn with_bracketed_type<'tree>(
    mut call: Call<'tree>,
    node: Node<'tree>,
    context: &Context<'_, 'tree>,
) -> Call<'tree> {
    let named = |node: Node<'_>| -> Option<String> {
        let named = match node.kind() {
            GENERIC_TYPE => node.child_by_field_name("type")?,
            _ => node,
        };
        [TYPE_IDENTIFIER, SCOPED_TYPE_IDENTIFIER]
            .contains(&named.kind())
            .then(|| context.text(named))
    };
    let bracketed = node
        .child_by_field_name("function")
        .and_then(|callee| match callee.kind() {
            "generic_function" => callee.child_by_field_name("function"),
            _ => Some(callee),
        })
        .and_then(|callee| callee.child_by_field_name("path"))
        .filter(|path| path.kind() == BRACKETED_TYPE)
        .and_then(|path| path.named_child(0));
    let Some(inner) = bracketed else {
        return call;
    };
    let field = |name| inner.child_by_field_name(name).and_then(named);
    let name = match inner.kind() {
        QUALIFIED_TYPE => field("type")
            .filter(|name| !is_type_parameter(name, context))
            .or_else(|| field("alias")),
        _ => named(inner),
    };
    if let Some(name) = name {
        let is_self = name == "Self";
        call.callee.receiver = is_self.then_some(Receiver::SelfValue);
        call.callee.qualifier = (!is_self).then_some(name);
    }
    call
}

/// The path `path` of an item in the inline modules `modules`, given from the
/// file. `super` is the module around the inline module, and only a `super`
/// above the first inline module leaves the file. Thus `super::run` in
/// `mod tests` is `self::run`. `None` when the path has no such word, or when
/// the item is in no inline module.
pub(crate) fn path_from_file(path: &str, modules: &[&str]) -> Option<String> {
    let mut rest: Vec<&str> = path.split("::").collect();
    if modules.is_empty() || !["self", "super"].contains(&rest[0]) {
        return None;
    }
    if rest[0] == "self" {
        rest.remove(0);
    }
    let supers = rest.iter().take_while(|word| **word == "super").count();
    if supers > modules.len() {
        return Some(rest[modules.len()..].join("::"));
    }
    let mut names = vec!["self"];
    names.extend(&modules[..modules.len() - supers]);
    names.extend(&rest[supers..]);
    Some(names.join("::"))
}

/// The type text `text` with each path given from the file. See `path_from_file`.
pub(crate) fn type_from_file(text: &str, modules: &[&str]) -> Option<String> {
    if modules.is_empty() || !(text.contains("super::") || text.contains("self::")) {
        return None;
    }
    let in_path =
        |character: char| character.is_alphanumeric() || character == '_' || character == ':';
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(in_path) {
        out.push_str(&rest[..start]);
        let end = rest[start..]
            .find(|character| !in_path(character))
            .map_or(rest.len(), |length| start + length);
        let word = &rest[start..end];
        match path_from_file(word, modules).filter(|_| word.contains("::")) {
            Some(path) => out.push_str(&path),
            None => out.push_str(word),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    Some(out)
}

impl LanguageSpec for Rust {
    fn value_syntax(&self) -> crate::index::calls::ValueSyntax {
        super::values::RUST
    }

    fn call_kinds(&self) -> Vec<&'static str> {
        let mut kinds = self.call_syntax().call_kinds();
        kinds.push(IDENTIFIER);
        kinds
    }

    fn call_hook_kinds(&self) -> Vec<&'static str> {
        vec![
            TOKEN_TREE,
            FOR_EXPRESSION,
            REFERENCE_EXPRESSION,
            TUPLE_PATTERN,
            TUPLE_EXPRESSION,
            LET_CONDITION,
            MATCH_ARM,
            CLOSURE_PARAMETERS,
            TUPLE_STRUCT_PATTERN,
            FIELD_PATTERN,
            SHORTHAND_FIELD_IDENTIFIER,
            GENERIC_PATTERN,
            BRACKETED_TYPE,
            QUALIFIED_TYPE,
        ]
    }

    fn local_kinds(&self) -> Vec<&'static str> {
        let mut kinds = self.call_syntax().local_kinds();
        kinds.extend([FOR_EXPRESSION, LET_CONDITION, MATCH_ARM, CLOSURE_PARAMETERS]);
        kinds
    }

    fn lambda_kinds(&self) -> &'static [&'static str] {
        &[CLOSURE_EXPRESSION]
    }

    /// `for name in values` binds an element of the values. `let (a, b) =
    /// call()` gives each name one result of the call. The value of `&value`
    /// is the value. A name of a different pattern has no known value.
    fn locals(&self, node: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<LocalName>) {
        let pattern = node.child_by_field_name("pattern");
        let in_range = |visible: std::ops::Range<usize>| {
            move |name: String| LocalName {
                visible: Some(visible.clone()),
                ..LocalName::untyped(name)
            }
        };
        match node.kind() {
            FOR_EXPRESSION => {
                let value = node.child_by_field_name("value").map(referenced);
                let body = node
                    .child_by_field_name("body")
                    .map(|body| body.byte_range());
                let Some(pattern) = pattern else {
                    return;
                };
                if pattern.kind() == IDENTIFIER {
                    out.push(LocalName {
                        value: value.map(value_range),
                        element: true,
                        visible: body,
                        ..LocalName::untyped(context.text(pattern))
                    });
                } else {
                    let names = pattern_names(pattern, context);
                    let body = body.unwrap_or(node.byte_range());
                    out.extend(names.into_iter().map(in_range(body)));
                }
            }
            MATCH_ARM => {
                let Some(pattern) = pattern.and_then(|pattern| pattern.named_child(0)) else {
                    return;
                };
                let names = pattern_names(pattern, context);
                out.extend(names.into_iter().map(in_range(node.byte_range())));
            }
            LET_CONDITION => {
                let Some(pattern) = pattern else {
                    return;
                };
                // The names are visible after the value: in the rest of the
                // condition and in the block that runs when the pattern matches.
                let end = context
                    .ancestors
                    .iter()
                    .rev()
                    .find_map(|ancestor| match ancestor.kind() {
                        "if_expression" => ancestor.child_by_field_name("consequence"),
                        "while_expression" => ancestor.child_by_field_name("body"),
                        MATCH_ARM => Some(*ancestor),
                        _ => None,
                    })
                    .map_or(node.end_byte(), |block| block.end_byte());
                let names = pattern_names(pattern, context);
                out.extend(names.into_iter().map(in_range(node.end_byte()..end)));
            }
            CLOSURE_PARAMETERS => {
                let mut cursor = node.walk();
                for parameter in node.named_children(&mut cursor) {
                    let names = pattern_names(parameter, context);
                    out.extend(names.into_iter().map(|name| LocalName {
                        is_parameter: true,
                        ..LocalName::untyped(name)
                    }));
                }
            }
            LET_DECLARATION => {
                let first = out.len();
                self.call_syntax().locals(node, context, out);
                let value = node.child_by_field_name("value").map(referenced);
                for local in &mut out[first..] {
                    local.value = value.map(value_range);
                }
                match pattern {
                    Some(pattern) if pattern.kind() == TUPLE_PATTERN => {
                        tuple_names(pattern, value, context, out);
                    }
                    Some(pattern) if pattern.kind() != IDENTIFIER => {
                        let names = pattern_names(pattern, context);
                        out.extend(names.into_iter().map(LocalName::untyped));
                    }
                    _ => {}
                }
                // A name is visible after its own declaration, thus the value
                // of `let (parse, rest) = parse(text)` calls the function.
                let end = context.ancestors.last().map(|block| block.end_byte());
                for local in &mut out[first..] {
                    local.visible = end.map(|end| node.end_byte()..end);
                }
            }
            _ => {
                self.call_syntax().locals(node, context, out);
                if let Some(pattern) = pattern.filter(|pattern| pattern.kind() != IDENTIFIER) {
                    let names = pattern_names(pattern, context);
                    out.extend(names.into_iter().map(|name| LocalName {
                        is_parameter: true,
                        ..LocalName::untyped(name)
                    }));
                }
            }
        }
    }

    /// The arguments of a macro are tokens, not expressions. In the tokens of
    /// a standard macro that evaluates its arguments, a name directly before
    /// `(` is a call of that name. The number of arguments is not known, and
    /// a path or a receiver before the name gives no call. A different macro
    /// can use its tokens as text, thus its tokens give no call.
    fn call<'tree>(&self, node: Node<'tree>, context: &Context<'_, 'tree>) -> Option<Call<'tree>> {
        if node.kind() != IDENTIFIER {
            let call = self.call_syntax().call(node, context)?;
            return Some(with_bracketed_type(call, node, context));
        }
        // The source text answers for most names without a search in the tree.
        let after = context.source.get(node.end_byte()..).unwrap_or_default();
        let next = after.iter().find(|byte| !byte.is_ascii_whitespace());
        if next != Some(&b'(') {
            return None;
        }
        let tree = context
            .parent(node)
            .filter(|parent| parent.kind() == TOKEN_TREE)?;
        if !EVALUATING_MACROS.contains(&enclosing_macro(node, context)?.as_str()) {
            return None;
        }
        let tokens = tokens_of(tree, context);
        let position = *tokens.positions.get(&node.id())?;
        let (is_tree, start, _) = *tokens.children.get(position + 1)?;
        let opens = context.source.get(start) == Some(&b'(');
        if !is_tree || !opens {
            return None;
        }
        let qualified = position
            .checked_sub(1)
            .and_then(|before| tokens.children.get(before))
            .and_then(|&(_, start, end)| context.source.get(start..end))
            .is_some_and(|before| [&b"."[..], b"::", b":"].contains(&before));
        (!qualified).then_some(Call {
            callee: Callee {
                target: None,
                name_node: node,
                receiver: None,
                qualifier: None,
            },
            kind: ReferenceKind::Call,
            arguments: Vec::new(),
        })
    }

    fn block_kinds(&self) -> Vec<&'static str> {
        vec!["block"]
    }

    fn call_syntax(&self) -> CallSyntax {
        CALL_SYNTAX
    }

    fn import_kinds(&self) -> Vec<&'static str> {
        vec![USE_DECLARATION, MOD_ITEM]
    }

    fn import_hook_kinds(&self) -> Vec<&'static str> {
        vec![USE_AS_CLAUSE, USE_WILDCARD, SCOPED_USE_LIST, USE_LIST, SELF]
    }

    /// One binding for each leaf of a `use` tree. The path of a binding is the
    /// full path of the leaf. `mod name;` gives a module declaration.
    fn imports(&self, node: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<ImportBinding>) {
        if node.kind() == MOD_ITEM {
            if let (None, Some(name)) = (
                node.child_by_field_name("body"),
                node.child_by_field_name("name"),
            ) {
                let name = context.text(name);
                out.push(context.import(
                    node,
                    name.clone(),
                    ImportKind::ModuleDeclaration,
                    None,
                    Some(name),
                ));
            }
            return;
        }
        let mut cursor = node.walk();
        let exported = node
            .children(&mut cursor)
            .any(|child| child.kind() == VISIBILITY_MODIFIER);
        let first = out.len();
        if let Some(argument) = node.child_by_field_name("argument") {
            use_tree(node, argument, "", exported, context, out);
        }
        // In a module in the file, `super` is a module of the same file.
        // Thus the path of such a `use` is given from the file: `self`, the
        // modules that remain after the `super` words, and the rest of the path.
        let modules: Vec<String> = context
            .scopes
            .iter()
            .filter(|scope| scope.kind == Some(SymbolKind::Module))
            .map(|scope| scope.name.clone())
            .collect();
        let depth = modules.len();
        for binding in &mut out[first..] {
            let mut path = binding.module_path.as_str();
            let mut removed = 0;
            while removed < depth {
                match path
                    .strip_prefix("super::")
                    .or_else(|| path.strip_prefix("super"))
                {
                    Some(rest) if rest.is_empty() || path.starts_with("super::") => path = rest,
                    _ => break,
                }
                removed += 1;
            }
            if removed > 0 {
                let remaining = modules[..depth - removed].join("::");
                binding.module_path = joined("self", &joined(&remaining, path));
            }
        }
    }

    fn definitions(&self) -> Vec<DefinitionRule> {
        DEFINITIONS.to_vec()
    }

    fn hook_kinds(&self) -> Vec<&'static str> {
        vec![
            IMPL_ITEM,
            ATTRIBUTE_ITEM,
            LET_DECLARATION,
            IDENTIFIER,
            TYPE_IDENTIFIER,
            GENERIC_TYPE,
            SCOPED_TYPE_IDENTIFIER,
            REFERENCE_TYPE,
            VISIBILITY_MODIFIER,
        ]
    }

    fn comment_kinds(&self) -> &'static [&'static str] {
        &["line_comment", "block_comment"]
    }

    /// A closure has a name only when a `let` declaration binds it to one variable.
    fn name_node<'tree>(
        &self,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Option<Node<'tree>> {
        let declaration = context
            .parent(node)
            .filter(|parent| parent.kind() == LET_DECLARATION)?;
        if declaration.child_by_field_name("value") != Some(node) {
            return None;
        }
        declaration
            .child_by_field_name("pattern")
            .filter(|pattern| pattern.kind() == IDENTIFIER)
    }

    fn refine<'tree>(&self, draft: &mut Draft<'tree>, context: &Context<'_, 'tree>) -> bool {
        match draft.node.kind() {
            // `mod name;` refers to a different file. It does not define a module here.
            MOD_ITEM => return draft.body.is_some(),
            CLOSURE_EXPRESSION => draft.span = Span::between(&draft.name_node, &draft.node),
            FUNCTION_ITEM | FUNCTION_SIGNATURE_ITEM => {
                draft.condition = condition(draft.node, context);
                draft.self_wrapper = self_parameter_wrapper(draft.node, context);
            }
            _ => {}
        }
        if let Some(scope) = context.scopes.last() {
            if scope.node.kind() == IMPL_ITEM {
                draft.receiver_type = Some(scope.name.clone());
                draft.trait_implementation = scope.node.child_by_field_name("trait").is_some();
                let end = draft.node.end_byte();
                draft.blanket_implementation = context
                    .members
                    .is_some_and(|members| members.is_type_parameter_in_scope(&scope.name, end))
                    && scope
                        .node
                        .child_by_field_name("type")
                        .is_some_and(|target| type_modules(target, context).is_empty());
            }
        }
        true
    }

    /// The names at the type arguments of the type of the `impl` block.
    fn owner_parameters<'tree>(
        &self,
        _draft: &Draft<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Vec<String> {
        context
            .container()
            .and_then(|scope| scope.node.child_by_field_name("type"))
            .filter(|target| target.kind() == GENERIC_TYPE)
            .and_then(|target| target.child_by_field_name("type_arguments"))
            .map(|arguments| type_argument_names(arguments, context))
            .unwrap_or_default()
    }

    fn exported<'tree>(&self, draft: &Draft<'tree>, context: &Context<'_, 'tree>) -> Exported {
        if context.in_function() {
            return Exported::NotExported;
        }
        match context.scopes.last() {
            Some(scope) if scope.node.kind() == TRAIT_ITEM => scope.exported.clone(),
            Some(scope)
                if scope.node.kind() == IMPL_ITEM
                    && scope.node.child_by_field_name("trait").is_some() =>
            {
                trait_visibility(scope.node, context)
            }
            _ => visibility(draft.node, context),
        }
    }

    fn scope_kinds(&self) -> Vec<&'static str> {
        vec![IMPL_ITEM]
    }

    /// `impl Trait for Type` gives the type the methods that the trait defines
    /// with a body. `impl<T> Trait for T` names no type.
    fn implementation(
        &self,
        node: Node<'_>,
        context: &Context<'_, '_>,
    ) -> Option<(String, String)> {
        let plain = |node: Node<'_>| -> Option<String> {
            let named = match node.kind() {
                GENERIC_TYPE => node.child_by_field_name("type")?,
                _ => node,
            };
            [TYPE_IDENTIFIER, SCOPED_TYPE_IDENTIFIER]
                .contains(&named.kind())
                .then(|| context.text(named))
        };
        let implemented = plain(node.child_by_field_name("trait")?)?;
        let name = plain(node.child_by_field_name("type")?)?;
        let parameters = node.child_by_field_name("type_parameters");
        let is_parameter = parameters.is_some_and(|parameters| {
            let mut cursor = parameters.walk();
            let found = parameters.named_children(&mut cursor).any(|parameter| {
                let declared = parameter.child_by_field_name("name").unwrap_or(parameter);
                context.text_is(declared, &name)
            });
            found
        });
        (!is_parameter).then_some((name, implemented))
    }

    fn scope<'tree>(
        &self,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Option<Scope<'tree>> {
        if node.kind() != IMPL_ITEM {
            return None;
        }
        let name = type_name(node.child_by_field_name("type")?, context)?;
        let mut path = context.path();
        path.extend(type_modules(node.child_by_field_name("type")?, context));
        path = path.child(&name);
        Some(Scope {
            node,
            name,
            role: ScopeRole::Type,
            kind: None,
            exported: Exported::Unknown("an `impl` block has no visibility".to_string()),
            path,
        })
    }
}

/// The standard macros that evaluate each expression in their arguments.
const EVALUATING_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "matches",
    "panic",
    "print",
    "println",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// The name of the macro that has the tokens that contain `node`.
fn enclosing_macro<'tree>(node: Node<'tree>, context: &Context<'_, 'tree>) -> Option<String> {
    let mut current = context.parent(node)?;
    while current.kind() == TOKEN_TREE {
        current = context.parent(current)?;
    }
    if current.kind() != "macro_invocation" {
        return None;
    }
    let name = context.text(current.child_by_field_name("macro")?);
    Some(last_segment(&name))
}

/// For each child of a token tree: whether it is a token tree, and its byte range. The position
/// of each child is by the ID of the child.
struct Tokens {
    positions: HashMap<usize, usize>,
    children: Vec<(bool, usize, usize)>,
}

/// The children of the token tree `tree`, read one time. `Node::next_sibling` and
/// `Node::prev_sibling` read the children of the parent from the first child, so a step from
/// each name of a long token tree to its siblings takes time that grows with the square of the
/// number of tokens.
fn tokens_of(tree: Node<'_>, context: &Context<'_, '_>) -> Rc<Tokens> {
    let key = (tree.id(), TOKENS_MEMO);
    if let Some(found) = context.memo.borrow().get(&key) {
        if let Ok(found) = Rc::clone(found).downcast::<Tokens>() {
            return found;
        }
    }
    let mut tokens = Tokens {
        positions: HashMap::new(),
        children: Vec::new(),
    };
    let mut cursor = tree.walk();
    for child in tree.children(&mut cursor) {
        tokens.positions.insert(child.id(), tokens.children.len());
        tokens.children.push((
            child.kind() == TOKEN_TREE,
            child.start_byte(),
            child.end_byte(),
        ));
    }
    let tokens = Rc::new(tokens);
    context.memo.borrow_mut().insert(key, tokens.clone());
    tokens
}

fn joined(prefix: &str, path: &str) -> String {
    let path: String = path.split_whitespace().collect();
    match (prefix.is_empty(), path.is_empty()) {
        (true, _) => path,
        (false, true) => prefix.to_string(),
        (false, false) => format!("{prefix}::{path}"),
    }
}

/// Adds `path` to `prefix` as `joined` does, without a copy of `prefix`.
fn push_joined(prefix: &mut String, path: &str) {
    let path: String = path.split_whitespace().collect();
    if !prefix.is_empty() && !path.is_empty() {
        prefix.push_str("::");
    }
    prefix.push_str(&path);
}

fn last_segment(path: &str) -> String {
    path.rsplit("::").next().unwrap_or(path).to_string()
}

/// Adds the bindings of one node of a `use` tree. `prefix` is the path of the lists that contain it.
///
/// The walk keeps its own stack, because a `use` tree can nest to any depth.
/// It adds the path of each list to one prefix and removes the path again
/// after the list, so a deep tree does not copy each prefix.
fn use_tree(
    statement: Node<'_>,
    node: Node<'_>,
    prefix: &str,
    exported: bool,
    context: &Context<'_, '_>,
    out: &mut Vec<ImportBinding>,
) {
    enum Step<'tree> {
        Read(Node<'tree>),
        /// Remove the path of a list from the prefix: keep this many bytes.
        Leave(usize),
    }
    let named = if exported {
        ImportKind::ReExportNamed
    } else {
        ImportKind::Named
    };
    let mut prefix = prefix.to_string();
    let mut pending = vec![Step::Read(node)];
    while let Some(step) = pending.pop() {
        let node = match step {
            Step::Read(node) => node,
            Step::Leave(length) => {
                prefix.truncate(length);
                continue;
            }
        };
        match node.kind() {
            USE_LIST => {
                let mut cursor = node.walk();
                let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
                pending.extend(children.into_iter().rev().map(Step::Read));
            }
            SCOPED_USE_LIST => {
                let path = node
                    .child_by_field_name("path")
                    .map(|path| context.text(path))
                    .unwrap_or_default();
                if let Some(list) = node.child_by_field_name("list") {
                    pending.push(Step::Leave(prefix.len()));
                    push_joined(&mut prefix, &path);
                    pending.push(Step::Read(list));
                }
            }
            USE_WILDCARD => {
                let path = node
                    .named_child(0)
                    .map(|path| context.text(path))
                    .unwrap_or_default();
                let kind = if exported {
                    ImportKind::ReExportWildcard
                } else {
                    ImportKind::Wildcard
                };
                out.push(context.import(statement, joined(&prefix, &path), kind, None, None));
            }
            USE_AS_CLAUSE => {
                let (Some(path), Some(alias)) = (
                    node.child_by_field_name("path"),
                    node.child_by_field_name("alias"),
                ) else {
                    continue;
                };
                let path = joined(&prefix, &context.text(path));
                let name = last_segment(&path);
                out.push(context.import(
                    statement,
                    path,
                    named,
                    Some(name),
                    Some(context.text(alias)),
                ));
            }
            // `use a::{self}` binds the module `a`.
            SELF if !prefix.is_empty() => {
                let name = last_segment(&prefix);
                out.push(context.import(
                    statement,
                    prefix.clone(),
                    named,
                    Some(name.clone()),
                    Some(name),
                ));
            }
            _ => {
                let path = joined(&prefix, &context.text(node));
                let name = last_segment(&path);
                out.push(context.import(statement, path, named, Some(name.clone()), Some(name)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::core::Language;
    use crate::index::extract::testing::{keys, rows, symbols};
    use crate::index::model::Exported;

    #[test]
    fn test_functions_and_visibility() {
        let source = "pub fn open() {}\nfn closed() {}\npub(crate) fn inside() {}\npub(super) fn above() {}\n";
        assert_eq!(
            rows(Language::Rust, source),
            [
                "Function open - 1-1 exported",
                "Function closed - 2-2 not_exported",
                "Function inside - 3-3 not_exported",
                "Function above - 4-4 not_exported",
            ]
        );
    }

    #[test]
    fn test_types() {
        let source = "pub struct Circle {\n    r: f64,\n}\nenum Unit {\n    Metre,\n}\npub type Scale = f64;\npub union Bits {\n    a: u8,\n}\npub trait Shape {\n    fn area(&self) -> f64;\n    fn name(&self) -> String {\n        String::new()\n    }\n}\n";
        assert_eq!(
            rows(Language::Rust, source),
            [
                "Struct Circle - 1-3 exported",
                "Enum Unit - 4-6 not_exported",
                "TypeAlias Scale - 7-7 exported",
                "Struct Bits - 8-10 exported",
                "Trait Shape - 11-16 exported",
                "Method area Shape 12-12 exported",
                "Method name Shape 13-15 exported",
            ]
        );
    }

    #[test]
    fn test_methods_of_a_private_trait_are_not_exported() {
        let source = "trait Hidden {\n    fn area(&self) -> f64;\n}\n";
        assert_eq!(
            rows(Language::Rust, source),
            [
                "Trait Hidden - 1-3 not_exported",
                "Method area Hidden 2-2 not_exported",
            ]
        );
    }

    #[test]
    fn test_inherent_impl_methods() {
        let source = "impl Circle {\n    pub fn new() -> Self {\n        Circle\n    }\n    fn scaled(&self) {}\n}\nimpl<T> List<T> {\n    pub fn push(&mut self) {}\n}\nimpl shapes::Square {\n    pub fn side(&self) {}\n}\n";
        assert_eq!(
            rows(Language::Rust, source),
            [
                "Method new Circle 2-4 exported",
                "Method scaled Circle 5-5 not_exported",
                "Method push List 8-8 exported",
                "Method side Square 11-11 exported",
            ]
        );
        assert_eq!(
            symbols(Language::Rust, source)[0].receiver_type.as_deref(),
            Some("Circle")
        );
        assert_eq!(
            keys(Language::Rust, source),
            [
                "file#Circle.new",
                "file#Circle.scaled",
                "file#List.push",
                "file#shapes.Square.side"
            ]
        );
    }

    #[test]
    fn test_trait_impl_method_has_the_visibility_of_a_trait_in_the_same_scope() {
        let source = "pub trait Shape {\n    fn area(&self);\n}\ntrait Hidden {\n    fn peek(&self);\n}\nimpl Shape for Circle {\n    fn area(&self) {}\n}\nimpl Hidden for Circle {\n    fn peek(&self) {}\n}\n";
        assert_eq!(
            rows(Language::Rust, source),
            [
                "Trait Shape - 1-3 exported",
                "Method area Shape 2-2 exported",
                "Trait Hidden - 4-6 not_exported",
                "Method peek Hidden 5-5 not_exported",
                "Method area Circle 8-8 exported",
                "Method peek Circle 11-11 not_exported",
            ]
        );
    }

    #[test]
    fn test_trait_impl_method_of_a_trait_from_a_different_file_has_unknown_visibility() {
        let source =
            "impl std::fmt::Display for Circle {\n    fn fmt(&self) {}\n}\nimpl Shape for Circle {\n    fn area(&self) {}\n}\n";
        assert_eq!(
            rows(Language::Rust, source),
            [
                "Method fmt Circle 2-2 unknown",
                "Method area Circle 5-5 unknown",
            ]
        );
        assert!(matches!(
            symbols(Language::Rust, source)[0].exported,
            Exported::Unknown(_)
        ));
    }

    #[test]
    fn test_same_name_in_two_impl_blocks_gets_an_ordinal() {
        let source = "pub trait Shape {\n    fn area(&self);\n}\nimpl Circle {\n    pub fn area(&self) {}\n}\nimpl Shape for Circle {\n    fn area(&self) {}\n}\n";
        assert_eq!(
            keys(Language::Rust, source),
            [
                "file#Shape",
                "file#Shape.area",
                "file#Circle.area",
                "file#Circle.area~2"
            ]
        );
    }

    #[test]
    fn test_nested_functions_and_bound_closures() {
        let source = "fn run() {\n    fn inner() {}\n    let add = |n: u32| n + 1;\n    let typed: fn() = || {};\n    let (a, b) = (|| 1, || 2);\n    call(|| 3);\n}\nimpl Circle {\n    pub fn area(&self) {\n        let half = || 1;\n        fn helper() {}\n    }\n}\n";
        assert_eq!(
            rows(Language::Rust, source),
            [
                "Function run - 1-7 not_exported",
                "Function inner run 2-2 not_exported",
                "Function add run 3-3 not_exported",
                "Function typed run 4-4 not_exported",
                "Method area Circle 9-12 exported",
                "Function half area 10-10 not_exported",
                "Function helper area 11-11 not_exported",
            ]
        );
    }

    #[test]
    fn test_modules() {
        let source =
            "mod outside;\npub mod shapes {\n    pub fn area() {}\n    fn hidden() {}\n}\n";
        assert_eq!(
            rows(Language::Rust, source),
            [
                "Module shapes - 2-5 exported",
                "Function area shapes 3-3 exported",
                "Function hidden shapes 4-4 not_exported",
            ]
        );
        assert_eq!(
            keys(Language::Rust, source),
            ["file#shapes", "file#shapes.area", "file#shapes.hidden"]
        );
    }

    #[test]
    fn test_foreign_function_declarations() {
        let source = "extern \"C\" {\n    pub fn abs(value: i32) -> i32;\n}\n";
        assert_eq!(
            rows(Language::Rust, source),
            ["Function abs - 2-2 exported"]
        );
    }

    const IMPORT_FILES: &[(&str, &str)] = &[
        (
            "src/main.rs",
            "mod other;\nmod shapes;\nmod util;\nmod missing;\nmod inline {}\n\nuse std::collections::HashMap;\nuse shapes::{Circle, Shape as Form, round::*, self};\nuse util::twice as double;\nuse other::*;\npub(crate) use shapes::describe;\npub use util::*;\nuse crate::shapes::round::Ring;\nuse self::util::helper;\nuse serde;\n",
        ),
        ("src/other.rs", "pub fn only_here() {}\n"),
        (
            "src/shapes/mod.rs",
            "pub mod round;\nuse super::util::twice;\nuse super::super::x;\npub struct Circle;\npub fn describe() {}\n",
        ),
        (
            "src/shapes/round.rs",
            "use super::Circle;\nuse crate::util::helper;\npub struct Ring;\n",
        ),
        ("src/util.rs", "pub fn twice() {}\npub fn helper() {}\n"),
    ];

    #[test]
    fn test_imports_of_the_crate_root() {
        use crate::index::imports::testing::rows;
        assert_eq!(
            rows(IMPORT_FILES, "src/main.rs"),
            [
                "1 ModuleDeclaration other -->other src/other.rs",
                "2 ModuleDeclaration shapes -->shapes src/shapes/mod.rs",
                "3 ModuleDeclaration util -->util src/util.rs",
                "4 ModuleDeclaration missing -->missing unresolved",
                "7 Named std::collections::HashMap HashMap->HashMap external",
                "8 Named shapes::Circle Circle->Circle src/shapes/mod.rs [src/shapes/mod.rs#Circle]",
                "8 Named shapes::Shape Shape->Form src/shapes/mod.rs",
                "8 Wildcard shapes::round -->- src/shapes/round.rs",
                "8 Named shapes shapes->shapes src/shapes/mod.rs",
                "9 Named util::twice twice->double src/util.rs [src/util.rs#twice]",
                "10 Wildcard other -->- src/other.rs",
                "11 ReExportNamed shapes::describe describe->describe src/shapes/mod.rs [src/shapes/mod.rs#describe]",
                "12 ReExportWildcard util -->- src/util.rs",
                "13 Named crate::shapes::round::Ring Ring->Ring src/shapes/round.rs [src/shapes/round.rs#Ring]",
                "14 Named self::util::helper helper->helper src/util.rs [src/util.rs#helper]",
                "15 Named serde serde->serde external",
            ]
        );
    }

    #[test]
    fn test_imports_of_nested_modules() {
        use crate::index::imports::testing::rows;
        assert_eq!(
            rows(IMPORT_FILES, "src/shapes/mod.rs"),
            [
                "1 ModuleDeclaration round -->round src/shapes/round.rs",
                "2 Named super::util::twice twice->twice src/util.rs [src/util.rs#twice]",
                "3 Named super::super::x x->x unresolved",
            ]
        );
        assert_eq!(
            rows(IMPORT_FILES, "src/shapes/round.rs"),
            [
                "1 Named super::Circle Circle->Circle src/shapes/mod.rs [src/shapes/mod.rs#Circle]",
                "2 Named crate::util::helper helper->helper src/util.rs [src/util.rs#helper]",
            ]
        );
    }

    #[test]
    fn test_module_declaration_with_the_name_of_a_crate_of_the_repository_is_a_child_module() {
        use crate::index::imports::testing::rows;
        let files = [
            ("app/Cargo.toml", "[package]\nname = \"app\"\n"),
            ("app/src/lib.rs", "mod metrics;\nmod routes;\n"),
            ("app/src/metrics.rs", "pub fn collect() {}\n"),
            ("app/src/routes/mod.rs", "mod metrics;\n"),
            ("app/src/routes/metrics.rs", "pub fn get_metrics() {}\n"),
            ("metrics/Cargo.toml", "[package]\nname = \"metrics\"\n"),
            ("metrics/src/lib.rs", "pub fn counter() {}\n"),
        ];
        assert_eq!(
            rows(&files, "app/src/lib.rs"),
            [
                "1 ModuleDeclaration metrics -->metrics app/src/metrics.rs",
                "2 ModuleDeclaration routes -->routes app/src/routes/mod.rs",
            ]
        );
        assert_eq!(
            rows(&files, "app/src/routes/mod.rs"),
            ["1 ModuleDeclaration metrics -->metrics app/src/routes/metrics.rs"]
        );
    }

    #[test]
    fn test_renamed_import_in_a_function_body_binds_the_name_in_that_function_only() {
        let files = [
            (
                "main.rs",
                "mod a;\nfn other() {\n    use crate::a::helper as renamed;\n    renamed();\n}\nfn plain() {\n    use crate::a::helper;\n    renamed();\n}\nfn last() {\n    shown();\n    helper();\n}\nuse crate::a::helper as shown;\n",
            ),
            ("a.rs", "pub fn helper() {}\n"),
        ];
        assert_eq!(
            crate::index::resolve::testing::rows(&files, "main.rs"),
            [
                "4 other>renamed UniqueCandidate ImportedAlias [a.rs#helper]",
                "8 plain>renamed Unresolved - []",
                "11 last>shown UniqueCandidate ImportedAlias [a.rs#helper]",
                "12 last>helper Ambiguous NameOnly [a.rs#helper]",
            ]
        );
    }

    #[test]
    fn test_named_import_follows_a_re_export() {
        use crate::index::imports::testing::rows;
        let files = [
            ("main.rs", "mod a;\nmod b;\nuse a::deep;\n"),
            ("a.rs", "pub use crate::b::deep;\npub use crate::b::*;\n"),
            ("b.rs", "pub use crate::a::*;\npub fn deep() {}\n"),
        ];
        assert_eq!(
            rows(&files, "main.rs")[2],
            "3 Named a::deep deep->deep a.rs [b.rs#deep]"
        );
    }

    const CALL_FILES: &[(&str, &str)] = &[
        (
            "main.rs",
            "mod other;\nmod shapes;\nmod util;\n\nuse std::collections::HashMap;\nuse shapes::{Circle, Shape, Square};\nuse util::helper;\nuse util::twice as double;\nuse other::*;\npub(crate) use shapes::describe;\n\nfn local() -> u32 {\n    4\n}\n\nfn run() -> u32 {\n    fn inner() -> u32 {\n        5\n    }\n    let total = local() + helper() + double(2) + inner() + only_here();\n    let circle = Circle::new(1.0);\n    let _ = circle.area();\n    let numbers: Vec<u32> = vec![1].into_iter().map(|n| local()).collect();\n    let add = |n: u32| n + 1;\n    total + add(1)\n}\n\nfn measure(size: Square, shape: &dyn Shape) -> f64 {\n    size.area() + shape.area()\n}\n\nfn shadow(callback: fn() -> u32) -> u32 {\n    let helper = || 9;\n    helper() + callback()\n}\n\nfn external() -> usize {\n    let mut seen = HashMap::new();\n    seen.insert(1, 2);\n    describe();\n    util::helper() + crate::util::helper() as usize\n}\n",
        ),
        ("other.rs", "pub fn only_here() -> u32 {\n    3\n}\n\npub fn insert() {}\n"),
        (
            "shapes.rs",
            "use super::util::twice;\n\npub struct Circle;\npub struct Square;\n\npub trait Shape {\n    fn area(&self) -> f64;\n}\n\nimpl Circle {\n    pub fn new(radius: f64) -> Self {\n        Circle\n    }\n\n    pub fn area(&self) -> f64 {\n        self.scaled() + Self::unit()\n    }\n\n    fn scaled(&self) -> f64 {\n        twice(1) as f64\n    }\n\n    fn unit() -> f64 {\n        1.0\n    }\n}\n\nimpl Square {\n    pub fn area(&self) -> f64 {\n        1.0\n    }\n}\n\nimpl Shape for Circle {\n    fn area(&self) -> f64 {\n        Circle::area(self)\n    }\n}\n\npub fn describe() {}\n",
        ),
        ("util.rs", "pub fn helper() -> u32 {\n    1\n}\n\npub fn twice(value: u32) -> u32 {\n    value\n}\n"),
    ];

    #[test]
    fn test_calls_with_names_and_imports() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "main.rs")[..11],
            [
                "20 run>local UniqueCandidate SameFile [main.rs#local]",
                "20 run>helper UniqueCandidate ImportedName [util.rs#helper]",
                "20 run>double UniqueCandidate ImportedAlias [util.rs#twice]",
                "20 run>inner UniqueCandidate LexicalScope [main.rs#run.inner]",
                "20 run>only_here UniqueCandidate ImportedModule [other.rs#only_here]",
                "21 run>Circle::new UniqueCandidate QualifiedPath [shapes.rs#Circle.new]",
                "22 run>circle.area UniqueCandidate ReceiverDeclaredType [shapes.rs#Circle.area]",
                "23 run>(..).collect Unresolved - []",
                "23 run>(..).map Unresolved - []",
                "23 run>(..).into_iter Unresolved - []",
                "23 run>local UniqueCandidate SameFile [main.rs#local]",
            ]
        );
    }

    #[test]
    fn test_receivers_and_values() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "main.rs")[11..],
            [
                "25 run>add UniqueCandidate LexicalScope [main.rs#run.add]",
                "29 measure>size.area UniqueCandidate ReceiverDeclaredType [shapes.rs#Square.area]",
                "29 measure>shape.area Ambiguous NameOnly [shapes.rs#Circle.area, shapes.rs#Circle.area~2, shapes.rs#Shape.area, shapes.rs#Square.area]",
                "34 shadow>helper UniqueCandidate LexicalScope [main.rs#shadow.helper]",
                "34 shadow>callback Unresolved - []",
                "38 external>HashMap::new External - []",
                "39 external>seen.insert Unresolved - []",
                "40 external>describe UniqueCandidate ImportedName [shapes.rs#describe]",
                "41 external>util::helper UniqueCandidate QualifiedPath [util.rs#helper]",
                "41 external>crate::util::helper UniqueCandidate QualifiedPath [util.rs#helper]",
            ]
        );
    }

    #[test]
    fn test_calls_in_impl_blocks() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "shapes.rs"),
            [
                "16 Circle.area>self.scaled UniqueCandidate EnclosingType [shapes.rs#Circle.scaled]",
                "16 Circle.area>self.unit UniqueCandidate EnclosingType [shapes.rs#Circle.unit]",
                "20 Circle.scaled>twice UniqueCandidate ImportedName [util.rs#twice]",
                "36 Circle.area~2>Circle::area UniqueCandidate QualifiedPath [shapes.rs#Circle.area]",
            ]
        );
    }

    #[test]
    fn test_calls_in_macro_arguments() {
        use crate::index::resolve::testing::rows;
        let files = [(
            "main.rs",
            "fn local() -> u32 {\n    4\n}\n\nfn main() {\n    println!(\"{} {}\", local(), other.local(), a::local(), local);\n    assert!(local() > 0);\n}\n",
        )];
        assert_eq!(
            rows(&files, "main.rs"),
            [
                "6 main>local UniqueCandidate SameFile [main.rs#local]",
                "7 main>local UniqueCandidate SameFile [main.rs#local]",
            ]
        );
    }

    #[test]
    fn test_call_of_a_function_in_the_enclosing_module() {
        use crate::index::resolve::testing::rows;
        let files = [
            (
                "a.rs",
                "pub fn build() {}\n\nmod tests {\n    fn build() {}\n\n    fn helper() {}\n\n    fn check() {\n        build();\n        helper();\n    }\n}\n",
            ),
            ("b.rs", "pub fn helper() {}\n"),
        ];
        assert_eq!(
            rows(&files, "a.rs"),
            [
                "9 tests.check>build UniqueCandidate LexicalScope [a.rs#tests.build]",
                "10 tests.check>helper UniqueCandidate LexicalScope [a.rs#tests.helper]",
            ]
        );
    }

    #[test]
    fn test_two_types_with_one_name_keep_their_own_methods() {
        use crate::index::resolve::testing::rows;
        let files = [
            (
                "graph.rs",
                "pub struct Analyzer;\n\nimpl Analyzer {\n    fn analyze_files(&self, context: u32) {}\n}\n",
            ),
            (
                "repomap.rs",
                "pub struct Analyzer;\n\nimpl Analyzer {\n    pub fn analyze_repo(&self) {\n        self.analyze_files(1, 2);\n        self.only_in_graph();\n    }\n\n    fn analyze_files(&self, root: u32, files: u32) {}\n}\n",
            ),
            (
                "other.rs",
                "use crate::graph::Analyzer;\n\nimpl Analyzer {\n    fn only_in_graph(&self) {}\n}\n\nfn run(analyzer: Analyzer) {\n    analyzer.analyze_files(1);\n}\n",
            ),
            ("main.rs", "mod graph;\nmod other;\nmod repomap;\n"),
        ];
        assert_eq!(
            rows(&files, "repomap.rs"),
            [
                "5 Analyzer.analyze_repo>self.analyze_files UniqueCandidate EnclosingType [repomap.rs#Analyzer.analyze_files]",
                "6 Analyzer.analyze_repo>self.only_in_graph Ambiguous NameOnly [other.rs#Analyzer.only_in_graph]",
            ]
        );
        assert_eq!(
            rows(&files, "other.rs"),
            ["8 run>analyzer.analyze_files UniqueCandidate ReceiverDeclaredType [graph.rs#Analyzer.analyze_files]"]
        );
    }

    const CRATE_FILES: &[(&str, &str)] = &[
        ("Cargo.toml", "[package]\nname = \"shop-cli\"\n\n[lib]\nname = \"shop\"\n"),
        ("src/lib.rs", "pub mod other;\npub mod util;\n"),
        ("src/main.rs", "mod cli;\n\nuse shop::util::helper;\n\nfn main() {\n    helper();\n}\n"),
        ("src/cli.rs", "use crate::missing::thing;\n"),
        ("src/other.rs", "pub fn thing() {}\n"),
        (
            "src/util.rs",
            "use crate::other::thing;\n\npub fn helper() {\n    thing();\n}\n\npub mod testing {\n    pub fn keys() {}\n}\n",
        ),
        (
            "tests/it.rs",
            "use shop::util::helper;\nuse shop::util::testing::keys;\nuse serde::Serialize;\n\nfn check() {\n    helper();\n    keys();\n    shop::other::thing();\n}\n",
        ),
    ];

    #[test]
    fn test_library_name_of_the_package_is_the_crate_root() {
        use crate::index::imports::testing::rows;
        assert_eq!(
            rows(CRATE_FILES, "tests/it.rs"),
            [
                "1 Named shop::util::helper helper->helper src/util.rs [src/util.rs#helper]",
                "2 Named shop::util::testing::keys keys->keys src/util.rs [src/util.rs#testing.keys]",
                "3 Named serde::Serialize Serialize->Serialize external",
            ]
        );
    }

    #[test]
    fn test_root_that_declares_the_module_is_the_crate_root() {
        use crate::index::imports::testing::rows;
        assert_eq!(
            rows(CRATE_FILES, "src/util.rs"),
            ["1 Named crate::other::thing thing->thing src/other.rs [src/other.rs#thing]"]
        );
        assert_eq!(
            rows(CRATE_FILES, "src/cli.rs"),
            ["1 Named crate::missing::thing thing->thing src/main.rs"]
        );
    }

    #[test]
    fn test_calls_through_the_library_name() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CRATE_FILES, "tests/it.rs"),
            [
                "6 check>helper UniqueCandidate ImportedName [src/util.rs#helper]",
                "7 check>keys UniqueCandidate ImportedName [src/util.rs#testing.keys]",
                "8 check>shop::other::thing UniqueCandidate QualifiedPath [src/other.rs#thing]",
            ]
        );
    }

    #[test]
    fn test_local_name_is_not_in_scope_in_its_own_first_value() {
        use crate::index::resolve::testing::rows;
        let files = [(
            "a.rs",
            "fn helper() -> u32 {\n    1\n}\n\nfn run() -> u32 {\n    let before = helper();\n    let helper = helper();\n    let call = |x: u32| x;\n    let first = call(1);\n    let call = |x: u32| x + 1;\n    before + helper + first + call(2)\n}\n",
        )];
        assert_eq!(
            rows(&files, "a.rs"),
            [
                "6 run>helper UniqueCandidate SameFile [a.rs#helper]",
                "7 run>helper UniqueCandidate SameFile [a.rs#helper]",
                "9 run>call UniqueCandidate LexicalScope [a.rs#run.call]",
                "11 run>call UniqueCandidate LexicalScope [a.rs#run.call~2]",
            ]
        );
    }

    #[test]
    fn test_use_in_an_inline_module_is_relative_to_that_module() {
        let files = [
            ("main.rs", "mod a;\n"),
            ("a/mod.rs", "pub mod schema;\n\npub fn find() {}\n"),
            (
                "a/schema.rs",
                "pub fn local() {}\n\nmod tests {\n    use super::super::find;\n    use super::*;\n\n    fn check() {\n        find();\n        local();\n    }\n}\n",
            ),
        ];
        assert_eq!(
            crate::index::imports::testing::rows(&files, "a/schema.rs"),
            [
                "4 Named self::super::find find->find a/mod.rs [a/mod.rs#find]",
                "5 Wildcard self -->- a/schema.rs",
            ]
        );
        assert_eq!(
            crate::index::resolve::testing::rows(&files, "a/schema.rs"),
            [
                "8 tests.check>find UniqueCandidate ImportedName [a/mod.rs#find]",
                "9 tests.check>local UniqueCandidate SameFile [a/schema.rs#local]",
            ]
        );
    }

    /// `depth` nested inline modules with one item at each level: a function, or a unit struct
    /// with a name of the same length. The search for the `cfg` attributes of a function reads
    /// each module around it.
    fn deep_modules_at(depth: usize, functions: bool) -> std::time::Duration {
        let mut source = String::new();
        for level in 0..depth {
            let item = if functions {
                format!("fn f{level}() {{}}")
            } else {
                format!("struct S{level};")
            };
            source.push_str(&format!("mod m{level} {{\n{item}\n"));
        }
        source.push_str(&"}\n".repeat(depth));
        let parsed = crate::parser::Parser::new()
            .parse(
                source.as_bytes(),
                Language::Rust,
                std::path::Path::new("lib.rs"),
            )
            .unwrap();
        let started = crate::index::timing::Stopwatch::start();
        let file = crate::index::extract::extract_file(&parsed, "lib.rs");
        let elapsed = started.elapsed();
        assert_eq!(file.symbols.len(), depth * 2);
        elapsed
    }

    #[test]
    fn a_cfg_attribute_far_above_a_function_is_a_part_of_its_condition() {
        let mut source = String::from("#[cfg(unix)]\nmod top {\n");
        for level in 0..20 {
            source.push_str(&format!("mod m{level} {{\n"));
        }
        source.push_str("#[cfg(test)]\nfn inner() {}\n");
        source.push_str(&"}\n".repeat(21));
        let parsed = crate::parser::Parser::new()
            .parse(
                source.as_bytes(),
                Language::Rust,
                std::path::Path::new("lib.rs"),
            )
            .unwrap();
        let file = crate::index::extract::extract_file(&parsed, "lib.rs");
        let position = file
            .symbols
            .iter()
            .position(|symbol| symbol.name == "inner")
            .unwrap();
        let condition = file.link_facts[position].condition.as_ref().unwrap();
        assert_eq!(condition.attributes.len(), 2);
    }

    #[test]
    fn deep_modules_give_each_item() {
        deep_modules_at(40, true);
        deep_modules_at(40, false);
    }

    /// The search for the `cfg` attributes of a function must not read each module around it.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_items_in_deep_modules_are_extracted_in_linear_time() {
        use crate::index::timing::assert_scales_linearly;
        assert_scales_linearly("structs", 2_000, |depth| deep_modules_at(depth, false));
        assert_scales_linearly("functions", 2_000, |depth| deep_modules_at(depth, true));
    }
}
