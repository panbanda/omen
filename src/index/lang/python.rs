//! Python symbols.

use std::collections::HashSet;
use std::rc::Rc;

use tree_sitter::Node;

use crate::index::extract::{
    field_of_type, find_descendant, Context, DefinitionRule, Draft, LanguageSpec, NameRule,
    ScopeRole,
};
use crate::index::flow::RegionKinds;
use crate::index::model::{Exported, Span, SymbolKind};

use crate::index::model::{ImportBinding, ImportKind};

/// A name that this statement gives is a name of the file, also for an import.
pub const GLOBAL_STATEMENT: &str = "global_statement";
const IMPORT_STATEMENT: &str = "import_statement";
const IMPORT_FROM_STATEMENT: &str = "import_from_statement";
const ALIASED_IMPORT: &str = "aliased_import";
const WILDCARD_IMPORT: &str = "wildcard_import";

use crate::index::calls::{value_range, Call, CallSyntax, LocalName, ValueSyntax};

const PARAMETERS: &str = "parameters";
const LAMBDA_PARAMETERS: &str = "lambda_parameters";
const TYPED_PARAMETER: &str = "typed_parameter";
const FOR_IN_CLAUSE: &str = "for_in_clause";
const AS_PATTERN: &str = "as_pattern";
const CASE_PATTERN: &str = "case_pattern";
const KEYWORD_PATTERN: &str = "keyword_pattern";
const NAMED_EXPRESSION: &str = "named_expression";
const WITH_ITEM: &str = "with_item";
const EXCEPT_CLAUSE: &str = "except_clause";
const DOTTED_NAME: &str = "dotted_name";
const SPLAT_PATTERN: &str = "splat_pattern";
const LIST_SPLAT_PATTERN: &str = "list_splat_pattern";
const DICTIONARY_SPLAT_PATTERN: &str = "dictionary_splat_pattern";
const PATTERN_LIST: &str = "pattern_list";
const TUPLE_PATTERN: &str = "tuple_pattern";
const LIST_PATTERN: &str = "list_pattern";

/// A call of `super()` is the parent type. `cls` is the type in a class method.
const CALL_SYNTAX: CallSyntax = CallSyntax {
    calls: &[("call", "function", "arguments")],
    constructions: &[],
    members: &[("attribute", "object", "attribute")],
    paths: &[],
    names: &[IDENTIFIER],
    self_words: &["self", "cls"],
    super_words: &["super"],
    locals: &[(ASSIGNMENT, "left", "type", "right")],
    parameters: &[
        ("default_parameter", "name", ""),
        ("typed_default_parameter", "name", "type"),
    ],
    return_type_field: "return_type",
    literals: &[],
};

pub struct Python;

const FUNCTION_DEFINITION: &str = "function_definition";
const CLASS_DEFINITION: &str = "class_definition";
const LAMBDA: &str = "lambda";
const ASSIGNMENT: &str = "assignment";
const AUGMENTED_ASSIGNMENT: &str = "augmented_assignment";
const TYPE_ALIAS_STATEMENT: &str = "type_alias_statement";
const EXPRESSION_STATEMENT: &str = "expression_statement";
const IDENTIFIER: &str = "identifier";
const KEYWORD_ARGUMENT: &str = "keyword_argument";
const LIST: &str = "list";
const TUPLE: &str = "tuple";
const STRING: &str = "string";
const STRING_CONTENT: &str = "string_content";

const DEFINITIONS: &[DefinitionRule] = &[
    DefinitionRule::function(FUNCTION_DEFINITION, NameRule::Field("name")),
    DefinitionRule::new(CLASS_DEFINITION, SymbolKind::Class, NameRule::Field("name")),
    DefinitionRule::new(LAMBDA, SymbolKind::Function, NameRule::Hook),
    DefinitionRule::new(ASSIGNMENT, SymbolKind::TypeAlias, NameRule::Hook),
    DefinitionRule::new(TYPE_ALIAS_STATEMENT, SymbolKind::TypeAlias, NameRule::Hook),
];

/// The names that a literal `__all__` lists.
const ATTRIBUTE: &str = "attribute";
const CALL: &str = "call";
const FOR_STATEMENT: &str = "for_statement";

/// `Name: TypeAlias = ...` is the type alias syntax before Python 3.12.
fn is_type_alias(assignment: Node<'_>, context: &Context<'_, '_>) -> bool {
    assignment
        .child_by_field_name("type")
        .map(|annotation| context.text(annotation))
        .is_some_and(|annotation| annotation == "TypeAlias" || annotation.ends_with(".TypeAlias"))
}

/// Adds each name that a list of targets binds, as `a, (b, *c)` does. An
/// attribute and an item bind no name.
fn pattern_names(pattern: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<LocalName>) {
    let mut pending = vec![pattern];
    while let Some(node) = pending.pop() {
        match node.kind() {
            IDENTIFIER => out.push(LocalName::untyped(context.text(node))),
            PATTERN_LIST
            | TUPLE_PATTERN
            | LIST_PATTERN
            | LIST_SPLAT_PATTERN
            | TUPLE
            | LIST
            | "expression_list"
            | "parenthesized_expression"
            | "list_splat" => {
                let mut cursor = node.walk();
                let parts: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
                pending.extend(parts.into_iter().rev());
            }
            _ => {}
        }
    }
}

/// The names of `a, b = c, d`. Each name has the value at its position. With
/// a different number of values, or with `*name`, no name has a known value.
fn assigned_names(
    left: Node<'_>,
    right: Option<Node<'_>>,
    context: &Context<'_, '_>,
    out: &mut Vec<LocalName>,
) {
    let items = |list: Node<'_>| -> Vec<std::ops::Range<usize>> {
        let mut cursor = list.walk();
        list.named_children(&mut cursor)
            .filter(|item| !item.is_extra())
            .map(value_range)
            .collect()
    };
    let list = right.filter(|right| ["expression_list", TUPLE, LIST].contains(&right.kind()));
    let mut cursor = left.walk();
    let names: Vec<Node<'_>> = left
        .named_children(&mut cursor)
        .filter(|name| !name.is_extra())
        .collect();
    let is_list = [PATTERN_LIST, TUPLE_PATTERN, LIST_PATTERN].contains(&left.kind());
    let values = list.map(items).filter(|values| {
        is_list
            && values.len() == names.len()
            && !names.iter().any(|name| name.kind() == LIST_SPLAT_PATTERN)
    });
    let Some(values) = values else {
        pattern_names(left, context, out);
        return;
    };
    for (name, value) in names.into_iter().zip(values) {
        if name.kind() == IDENTIFIER {
            out.push(LocalName {
                value: Some(value),
                ..LocalName::untyped(context.text(name))
            });
        } else {
            pattern_names(name, context, out);
        }
    }
}

/// The parameters of a list. A parameter without a default value is a name, a
/// typed name, `*name`, or `**name` directly in the list. It has no node with
/// a `name` field.
fn parameter_names(list: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<LocalName>) {
    let mut cursor = list.walk();
    for parameter in list.named_children(&mut cursor) {
        let splat = [LIST_SPLAT_PATTERN, DICTIONARY_SPLAT_PATTERN];
        let inner = match parameter.kind() {
            TYPED_PARAMETER => parameter.named_child(0),
            _ => Some(parameter),
        };
        let name = inner.and_then(|inner| match inner.kind() {
            IDENTIFIER => Some(inner),
            kind if splat.contains(&kind) => inner.named_child(0),
            _ => None,
        });
        // The type of `*name: Type` is the type of one argument.
        let type_name = inner
            .filter(|inner| inner.kind() == IDENTIFIER)
            .and_then(|_| parameter.child_by_field_name("type"));
        if let Some(name) = name.filter(|name| name.kind() == IDENTIFIER) {
            out.push(LocalName {
                type_name: type_name.map(|type_name| context.text(type_name)),
                is_parameter: true,
                ..LocalName::untyped(context.text(name))
            });
        }
    }
}

/// Tells if each `return` of a function is `return self`, and the function
/// has one or more of them. A function in the function has its own returns.
fn returns_self(function: Node<'_>, context: &Context<'_, '_>) -> bool {
    let Some(body) = function.child_by_field_name("body") else {
        return false;
    };
    let (mut returns, mut others) = (0usize, 0usize);
    crate::parser::walk_preorder(body, |node| {
        match node.kind() {
            FUNCTION_DEFINITION | LAMBDA | CLASS_DEFINITION => {
                return crate::parser::Walk::SkipChildren
            }
            "return_statement" => {
                let own = node.named_child(0).is_some_and(|value| {
                    value.kind() == IDENTIFIER && context.text(value) == "self"
                });
                if own {
                    returns += 1;
                } else {
                    others += 1;
                }
            }
            "yield" => others += 1,
            _ => {}
        }
        crate::parser::Walk::Children
    });
    returns > 0 && others == 0
}

/// The text of the type that the value of `self.name = Type(...)` has.
fn constructed_type(assignment: Node<'_>, context: &Context<'_, '_>) -> Option<String> {
    let function = assignment
        .child_by_field_name("right")
        .filter(|value| value.kind() == CALL)?
        .child_by_field_name("function")?;
    [IDENTIFIER, ATTRIBUTE]
        .contains(&function.kind())
        .then(|| context.text(function))
}

/// The name of the field that `self.name` names, when the assignment gives
/// the field a type.
fn typed_self_field(assignment: Node<'_>, context: &Context<'_, '_>) -> Option<String> {
    let left = assignment.child_by_field_name("left")?;
    let object = left.child_by_field_name("object")?;
    if left.kind() != ATTRIBUTE || object.kind() != IDENTIFIER || context.text(object) != "self" {
        return None;
    }
    let annotated = assignment.child_by_field_name("type").is_some();
    (annotated || constructed_type(assignment, context).is_some())
        .then(|| {
            left.child_by_field_name("attribute")
                .map(|name| context.text(name))
        })
        .flatten()
}

/// The number of the names of the typed fields of a class in the memo of the extract.
const TYPED_FIELDS_MEMO: u8 = 0;

/// Tells if a write in the class gives the field `name` a type. Then an
/// untyped write must stay as a field fact, because the writes can disagree.
/// A class with a parent class can have the type from the parent class. One
/// walk gives the typed fields of a class for all its untyped writes.
fn has_typed_write(name: &str, context: &Context<'_, '_>) -> bool {
    let Some(class) = context
        .scopes
        .iter()
        .rev()
        .find(|scope| scope.role == ScopeRole::Type)
    else {
        return false;
    };
    if class.node.child_by_field_name("superclasses").is_some() {
        return true;
    }
    let typed = context.memoized_names((class.node.id(), TYPED_FIELDS_MEMO), || {
        let mut names = HashSet::new();
        crate::parser::walk_preorder(class.node, |node| {
            if node.kind() == ASSIGNMENT {
                names.extend(typed_self_field(node, context));
            }
            crate::parser::Walk::Children
        });
        names
    });
    typed.contains(name)
}

/// The name of the field that an assignment declares, and the text of its
/// type: `name: Type` in the body of a class, `self.name: Type = value`, and
/// `self.name = Type(...)`. A different value gives no type, and thus no
/// field, unless another write gives the field a type. Then the text is empty.
fn declared_field<'tree>(
    assignment: Node<'tree>,
    context: &Context<'_, 'tree>,
) -> Option<(Node<'tree>, String)> {
    let left = assignment.child_by_field_name("left")?;
    let annotation = assignment
        .child_by_field_name("type")
        .map(|annotation| context.text(annotation));
    let in_class_body = context
        .scopes
        .last()
        .is_some_and(|scope| scope.role == ScopeRole::Type);
    match left.kind() {
        IDENTIFIER if in_class_body => Some((left, annotation?)),
        ATTRIBUTE => {
            let object = left.child_by_field_name("object")?;
            if object.kind() != IDENTIFIER || context.text(object) != "self" {
                return None;
            }
            let name = left.child_by_field_name("attribute")?;
            let declared = match annotation.or_else(|| constructed_type(assignment, context)) {
                Some(declared) => declared,
                None if has_typed_write(&context.text(name), context) => String::new(),
                None => return None,
            };
            Some((name, declared))
        }
        _ => None,
    }
}

enum PublicNames {
    /// The module does not assign `__all__`.
    NotDeclared,
    Listed(Vec<String>),
    /// The module calculates `__all__`.
    NotLiteral,
}

/// The public names of a module. The walk asks for each definition at the top
/// level, and the function reads the statements of the module only one time.
fn public_names_of_module(module: Node<'_>, context: &Context<'_, '_>) -> Rc<PublicNames> {
    let key = (module.id(), 0);
    if let Some(found) = context.memo.borrow().get(&key) {
        if let Ok(found) = Rc::clone(found).downcast::<PublicNames>() {
            return found;
        }
    }
    let names = Rc::new(public_names(module, context));
    context.memo.borrow_mut().insert(key, names.clone());
    names
}

fn public_names(module: Node<'_>, context: &Context<'_, '_>) -> PublicNames {
    let mut result = PublicNames::NotDeclared;
    let mut cursor = module.walk();
    for statement in module.children(&mut cursor) {
        if statement.kind() != EXPRESSION_STATEMENT {
            continue;
        }
        let Some(assignment) = statement.named_child(0) else {
            continue;
        };
        let targets_all = assignment
            .child_by_field_name("left")
            .is_some_and(|left| left.kind() == IDENTIFIER && context.text(left) == "__all__");
        if !targets_all {
            continue;
        }
        let value = assignment
            .child_by_field_name("right")
            .filter(|value| [LIST, TUPLE].contains(&value.kind()));
        let (ASSIGNMENT, PublicNames::NotDeclared, Some(value)) =
            (assignment.kind(), &result, value)
        else {
            return PublicNames::NotLiteral;
        };
        let mut names = Vec::new();
        let mut cursor = value.walk();
        for item in value.named_children(&mut cursor) {
            let content = (item.kind() == STRING)
                .then(|| find_descendant(item, &[STRING_CONTENT]))
                .flatten();
            match content {
                Some(content) => names.push(context.text(content)),
                None => return PublicNames::NotLiteral,
            }
        }
        result = PublicNames::Listed(names);
    }
    result
}

impl LanguageSpec for Python {
    fn call_syntax(&self) -> CallSyntax {
        CALL_SYNTAX
    }

    fn value_syntax(&self) -> ValueSyntax {
        super::values::PYTHON
    }

    /// `super()` gives the parent object. It does not call a definition.
    fn call<'tree>(&self, node: Node<'tree>, context: &Context<'_, 'tree>) -> Option<Call<'tree>> {
        let call = self.call_syntax().call(node, context)?;
        (context.text(call.callee.name_node) != "super").then_some(call)
    }

    fn region_kinds(&self) -> RegionKinds {
        RegionKinds {
            branches: &[
                "block",
                "elif_clause",
                "else_clause",
                EXCEPT_CLAUSE,
                "finally_clause",
                "case_clause",
                "boolean_operator",
                "conditional_expression",
            ],
            loops: &[
                FOR_STATEMENT,
                "while_statement",
                "list_comprehension",
                "set_comprehension",
                "dictionary_comprehension",
                "generator_expression",
            ],
            closures: &[LAMBDA],
        }
    }

    fn local_kinds(&self) -> Vec<&'static str> {
        let mut kinds = self.call_syntax().local_kinds();
        kinds.extend([
            PARAMETERS,
            LAMBDA_PARAMETERS,
            FOR_STATEMENT,
            FOR_IN_CLAUSE,
            AS_PATTERN,
            CASE_PATTERN,
            KEYWORD_PATTERN,
            NAMED_EXPRESSION,
        ]);
        kinds
    }

    fn lambda_kinds(&self) -> &'static [&'static str] {
        &[LAMBDA]
    }

    fn call_hook_kinds(&self) -> Vec<&'static str> {
        vec![
            PARAMETERS,
            LAMBDA_PARAMETERS,
            TYPED_PARAMETER,
            FOR_STATEMENT,
            FOR_IN_CLAUSE,
            AS_PATTERN,
            CASE_PATTERN,
            KEYWORD_PATTERN,
            NAMED_EXPRESSION,
            WITH_ITEM,
            EXCEPT_CLAUSE,
            DOTTED_NAME,
            SPLAT_PATTERN,
            LIST_SPLAT_PATTERN,
            DICTIONARY_SPLAT_PATTERN,
            PATTERN_LIST,
            TUPLE_PATTERN,
            LIST_PATTERN,
        ]
    }

    fn locals(&self, node: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<LocalName>) {
        let field = |name| node.child_by_field_name(name);
        match node.kind() {
            // `for name in values` binds an element of the values. A variable
            // of a comprehension is visible in the comprehension only.
            FOR_STATEMENT | FOR_IN_CLAUSE => {
                let visible = (node.kind() == FOR_IN_CLAUSE)
                    .then(|| context.ancestors.last())
                    .flatten()
                    .map(|comprehension| comprehension.byte_range());
                let Some(left) = field("left") else {
                    return;
                };
                let first = out.len();
                if left.kind() == IDENTIFIER {
                    out.push(LocalName {
                        value: field("right").map(value_range),
                        element: true,
                        ..LocalName::untyped(context.text(left))
                    });
                } else {
                    pattern_names(left, context, out);
                }
                for local in &mut out[first..] {
                    local.visible = visible.clone();
                }
            }
            PARAMETERS | LAMBDA_PARAMETERS => parameter_names(node, context, out),
            ASSIGNMENT => {
                let left = field("left").filter(|left| left.kind() != IDENTIFIER);
                let Some(left) = left else {
                    self.call_syntax().locals(node, context, out);
                    return;
                };
                assigned_names(left, field("right"), context, out);
            }
            NAMED_EXPRESSION => {
                if let Some(name) = field("name") {
                    out.push(LocalName {
                        value: field("value").map(value_range),
                        ..LocalName::untyped(context.text(name))
                    });
                }
            }
            AS_PATTERN => {
                let Some(target) = field("alias") else {
                    return;
                };
                let mut target = target;
                while let ("as_pattern_target", Some(inner)) =
                    (target.kind(), target.named_child(0))
                {
                    target = inner;
                }
                if target.kind() != IDENTIFIER {
                    pattern_names(target, context, out);
                    return;
                }
                let value = node.named_child(0);
                let mut local = LocalName::untyped(context.text(target));
                match context.ancestors.last().map(|parent| parent.kind()) {
                    // `with value as name` binds the result of `__enter__`.
                    Some(WITH_ITEM) => {
                        local.value = value.map(value_range);
                        local.entered = true;
                    }
                    // `except Type as name` binds an object of the type, and
                    // removes the name at the end of the clause.
                    Some(EXCEPT_CLAUSE) => {
                        local.visible = context.ancestors.last().map(|clause| clause.byte_range());
                        local.stays_bound = true;
                        local.type_name = value
                            .filter(|value| [IDENTIFIER, ATTRIBUTE].contains(&value.kind()))
                            .map(|value| context.text(value));
                    }
                    _ => {}
                }
                out.push(local);
            }
            CASE_PATTERN | KEYWORD_PATTERN => {
                // A name without a dot binds the value. `_` binds nothing. The
                // first name of `key=name` is the key.
                let position = u32::from(node.kind() == KEYWORD_PATTERN);
                let name = node
                    .named_child(position)
                    .and_then(|name| match name.kind() {
                        DOTTED_NAME if name.named_child_count() == 1 => name.named_child(0),
                        SPLAT_PATTERN => name.named_child(0),
                        _ => None,
                    })
                    .map(|name| context.text(name))
                    .filter(|name| name != "_");
                out.extend(name.map(LocalName::untyped));
            }
            _ => self.call_syntax().locals(node, context, out),
        }
    }

    fn import_kinds(&self) -> Vec<&'static str> {
        vec![IMPORT_STATEMENT, IMPORT_FROM_STATEMENT, GLOBAL_STATEMENT]
    }

    fn import_hook_kinds(&self) -> Vec<&'static str> {
        vec![ALIASED_IMPORT, WILDCARD_IMPORT]
    }

    /// `import a.b` binds the name `a`. `import a.b as c` binds `c` to the
    /// module `a.b`. `from a import b` binds one name of the module `a`.
    fn imports(&self, node: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<ImportBinding>) {
        // The name in the module, and the alias if the import has one.
        let parts = |name: Node<'_>| -> (String, Option<String>) {
            if name.kind() != ALIASED_IMPORT {
                return (context.text(name), None);
            }
            (
                name.child_by_field_name("name")
                    .map(|name| context.text(name))
                    .unwrap_or_default(),
                name.child_by_field_name("alias")
                    .map(|alias| context.text(alias)),
            )
        };
        let mut cursor = node.walk();
        let names: Vec<Node<'_>> = node.children_by_field_name("name", &mut cursor).collect();
        if node.kind() == IMPORT_STATEMENT {
            for name in names {
                let (module, alias) = parts(name);
                let (imported, local) = match alias {
                    Some(alias) => (module.clone(), alias),
                    None => {
                        let top = module.split('.').next().unwrap_or("").to_string();
                        (top.clone(), top)
                    }
                };
                out.push(context.import(
                    node,
                    module,
                    ImportKind::Module,
                    Some(imported),
                    Some(local),
                ));
            }
            return;
        }
        let Some(module) = node.child_by_field_name("module_name") else {
            return;
        };
        let module: String = context.text(module).split_whitespace().collect();
        let mut cursor = node.walk();
        if node
            .children(&mut cursor)
            .any(|child| child.kind() == WILDCARD_IMPORT)
        {
            out.push(context.import(node, module.clone(), ImportKind::Wildcard, None, None));
        }
        for name in names {
            let (imported, alias) = parts(name);
            let local = alias.unwrap_or_else(|| imported.clone());
            out.push(context.import(
                node,
                module.clone(),
                ImportKind::Named,
                Some(imported),
                Some(local),
            ));
        }
    }

    fn definitions(&self) -> Vec<DefinitionRule> {
        DEFINITIONS.to_vec()
    }

    fn hook_kinds(&self) -> Vec<&'static str> {
        vec![
            ATTRIBUTE,
            CALL,
            AUGMENTED_ASSIGNMENT,
            EXPRESSION_STATEMENT,
            IDENTIFIER,
            KEYWORD_ARGUMENT,
            LIST,
            TUPLE,
            STRING,
            STRING_CONTENT,
        ]
    }

    fn comment_kinds(&self) -> &'static [&'static str] {
        &["comment"]
    }

    fn name_node<'tree>(
        &self,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Option<Node<'tree>> {
        match node.kind() {
            // A lambda has a name only when an assignment binds it to one variable.
            LAMBDA => {
                let assignment = context
                    .parent(node)
                    .filter(|parent| parent.kind() == ASSIGNMENT)?;
                if assignment.child_by_field_name("right") != Some(node) {
                    return None;
                }
                assignment
                    .child_by_field_name("left")
                    .filter(|left| left.kind() == IDENTIFIER)
            }
            // `Name: TypeAlias = ...` is the type alias syntax before Python 3.12.
            ASSIGNMENT => {
                if !is_type_alias(node, context) {
                    return declared_field(node, context).map(|(name, _)| name);
                }
                node.child_by_field_name("left")
                    .filter(|left| left.kind() == IDENTIFIER)
            }
            TYPE_ALIAS_STATEMENT => {
                find_descendant(node.child_by_field_name("left")?, &[IDENTIFIER])
            }
            _ => None,
        }
    }

    fn refine<'tree>(&self, draft: &mut Draft<'tree>, context: &Context<'_, 'tree>) -> bool {
        match draft.node.kind() {
            FUNCTION_DEFINITION if draft.kind == SymbolKind::Method && draft.name == "__init__" => {
                draft.kind = SymbolKind::Constructor;
            }
            // `with value as name` gives the result of `__enter__` to the name.
            FUNCTION_DEFINITION
                if ["__enter__", "__aenter__"].contains(&draft.name.as_str())
                    && draft.return_type.is_none()
                    && returns_self(draft.node, context) =>
            {
                draft.return_type = Some("Self".to_string());
            }
            CLASS_DEFINITION => {
                if let Some(bases) = draft.node.child_by_field_name("superclasses") {
                    let mut cursor = bases.walk();
                    draft.supertypes = bases
                        .named_children(&mut cursor)
                        .filter(|base| ![KEYWORD_ARGUMENT, "comment"].contains(&base.kind()))
                        .map(|base| context.text(base))
                        .collect();
                }
            }
            LAMBDA => draft.span = Span::between(&draft.name_node, &draft.node),
            ASSIGNMENT if !is_type_alias(draft.node, context) => {
                let Some((_, declared)) = declared_field(draft.node, context) else {
                    return false;
                };
                draft.return_type = Some(declared);
                return field_of_type(draft, context);
            }
            _ => {}
        }
        true
    }

    /// Python has no visibility syntax. A name that starts with `_` is private
    /// by convention, and a literal `__all__` lists the public names of a module.
    fn exported<'tree>(&self, draft: &Draft<'tree>, context: &Context<'_, 'tree>) -> Exported {
        let dunder = draft.name.starts_with("__") && draft.name.ends_with("__");
        let private = draft.name.starts_with('_') && !dunder;
        if context.in_function() {
            return Exported::NotExported;
        }
        if let Some(scope) = context
            .scopes
            .iter()
            .rev()
            .find(|scope| scope.role == ScopeRole::Type)
        {
            return if private {
                Exported::NotExported
            } else {
                scope.exported.clone()
            };
        }
        // The first ancestor of the walk is the module. `Node::parent` searches
        // the children of the module, which is slow for a large module.
        let module = context.ancestors.first().copied().unwrap_or(draft.node);
        // A name in a literal `__all__` is public, also when it starts with `_`.
        match &*public_names_of_module(module, context) {
            PublicNames::Listed(names) => {
                if names.contains(&draft.name) {
                    Exported::Exported
                } else {
                    Exported::NotExported
                }
            }
            _ if private => Exported::NotExported,
            PublicNames::NotDeclared => Exported::Exported,
            PublicNames::NotLiteral => {
                Exported::Unknown("the module calculates `__all__`".to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::core::Language;
    use crate::index::extract::testing::{keys, rows, symbols};

    #[test]
    fn test_functions_and_visibility() {
        let source = "def run():\n    def inner():\n        return 5\n    add = lambda n: n + 1\n    list(map(lambda n: n, []))\n    return inner() + add(1)\n\ndef _hidden():\n    return 7\n\nhandler = lambda: 1\n";
        assert_eq!(
            rows(Language::Python, source),
            [
                "Function run - 1-6 exported",
                "Function inner run 2-3 not_exported",
                "Function add run 4-4 not_exported",
                "Function _hidden - 8-9 not_exported",
                "Function handler - 11-11 exported",
            ]
        );
    }

    #[test]
    fn test_classes_and_methods() {
        let source = "class Circle(Shape, metaclass=Meta):\n    def __init__(self):\n        self.r = 1\n\n    def area(self):\n        def helper():\n            return 1\n        return helper()\n\n    def _scaled(self):\n        return 2\n\n    @staticmethod\n    def unit():\n        return Circle()\n\n    class Inner:\n        def go(self):\n            pass\n\nclass _Hidden:\n    def visible(self):\n        pass\n";
        assert_eq!(
            rows(Language::Python, source),
            [
                "Class Circle - 1-19 exported",
                "Constructor __init__ Circle 2-3 exported",
                "Method area Circle 5-8 exported",
                "Function helper area 6-7 not_exported",
                "Method _scaled Circle 10-11 not_exported",
                "Method unit Circle 14-15 exported",
                "Class Inner Circle 17-19 exported",
                "Method go Inner 18-19 exported",
                "Class _Hidden - 21-23 not_exported",
                "Method visible _Hidden 22-23 not_exported",
            ]
        );
        assert_eq!(symbols(Language::Python, source)[0].supertypes, ["Shape"]);
        assert_eq!(keys(Language::Python, source)[7], "file#Circle.Inner.go");
    }

    #[test]
    fn test_type_aliases() {
        let source = "from typing import TypeAlias\nimport typing\n\nScale: TypeAlias = float\nRatio: typing.TypeAlias = float\ntype Pair = tuple[int, int]\ncount: int = 3\nname = 'x'\n";
        assert_eq!(
            rows(Language::Python, source),
            [
                "TypeAlias Scale - 4-4 exported",
                "TypeAlias Ratio - 5-5 exported",
                "TypeAlias Pair - 6-6 exported",
            ]
        );
    }

    #[test]
    fn test_literal_all_lists_the_public_names() {
        let source = "__all__ = ['area', \"Circle\"]\n\ndef area():\n    pass\n\ndef other():\n    pass\n\nclass Circle:\n    def go(self):\n        pass\n";
        assert_eq!(
            rows(Language::Python, source),
            [
                "Function area - 3-4 exported",
                "Function other - 6-7 not_exported",
                "Class Circle - 9-11 exported",
                "Method go Circle 10-11 exported",
            ]
        );
    }

    #[test]
    fn test_literal_all_makes_an_underscore_name_public() {
        let source = "__all__ = ['_helper', 'area']\n\ndef _helper():\n    pass\n\ndef _hidden():\n    pass\n\ndef area():\n    pass\n\nclass Circle:\n    def _inner(self):\n        pass\n";
        assert_eq!(
            rows(Language::Python, source),
            [
                "Function _helper - 3-4 exported",
                "Function _hidden - 6-7 not_exported",
                "Function area - 9-10 exported",
                "Class Circle - 12-14 not_exported",
                "Method _inner Circle 13-14 not_exported",
            ]
        );
    }

    #[test]
    fn test_calculated_all_gives_unknown_visibility() {
        let source = "__all__ = ['area']\n__all__ += extra()\n\ndef area():\n    pass\n\ndef _private():\n    pass\n";
        assert_eq!(
            rows(Language::Python, source),
            [
                "Function area - 4-5 unknown",
                "Function _private - 7-8 not_exported",
            ]
        );
    }

    const IMPORT_FILES: &[(&str, &str)] = &[
        ("app/__init__.py", "from .shapes import describe\nfrom . import util\n"),
        (
            "app/main.py",
            "import math\nimport app.other as alt\nimport app.util, os\nfrom app import describe\nfrom app.other import *\nfrom app.shapes import (Circle, describe as tell)\nfrom app import util\nfrom app.missing import gone\nfrom ..outside import far\n",
        ),
        ("app/other.py", "def only_here():\n    pass\n"),
        (
            "app/shapes.py",
            "from .util import twice\nfrom . import other\nfrom .. import top\n\nclass Circle:\n    pass\n\ndef describe():\n    pass\n",
        ),
        ("app/util.py", "def twice():\n    pass\n"),
        ("top.py", "x = 1\n"),
    ];

    #[test]
    fn test_absolute_imports() {
        use crate::index::imports::testing::rows;
        assert_eq!(
            rows(IMPORT_FILES, "app/main.py"),
            [
                "1 Module math math->math external",
                "2 Module app.other app.other->alt app/other.py",
                "3 Module app.util app->app app/util.py",
                "3 Module os os->os external",
                "4 Named app describe->describe app/__init__.py [app/shapes.py#describe]",
                "5 Wildcard app.other -->- app/other.py",
                "6 Named app.shapes Circle->Circle app/shapes.py [app/shapes.py#Circle]",
                "6 Named app.shapes describe->tell app/shapes.py [app/shapes.py#describe]",
                "7 Named app util->util app/util.py",
                "8 Named app.missing gone->gone external",
                "9 Named ..outside far->far unresolved",
            ]
        );
    }

    #[test]
    fn test_relative_imports() {
        use crate::index::imports::testing::rows;
        assert_eq!(
            rows(IMPORT_FILES, "app/shapes.py"),
            [
                "1 Named .util twice->twice app/util.py [app/util.py#twice]",
                "2 Named . other->other app/other.py",
                "3 Named .. top->top top.py",
            ]
        );
    }

    #[test]
    fn test_two_modules_with_the_same_dotted_name_are_ambiguous() {
        use crate::index::imports::testing::rows;
        let files = [
            ("one/pkg/mod.py", ""),
            ("two/pkg/mod.py", ""),
            ("main.py", "import pkg.mod\n"),
        ];
        assert_eq!(
            rows(&files, "main.py"),
            ["1 Module pkg.mod pkg->pkg ambiguous(one/pkg/mod.py,two/pkg/mod.py)"]
        );
    }

    #[test]
    fn test_an_absolute_import_of_a_namespace_package_is_ambiguous() {
        use crate::index::imports::testing::rows;
        let files = [
            ("ns/a.py", ""),
            ("ns/b.py", ""),
            (
                "main.py",
                "import ns\nimport twice\nfrom . import ns as local\n",
            ),
            ("one/twice/a.py", ""),
            ("two/twice/b.py", ""),
        ];
        assert_eq!(
            rows(&files, "main.py"),
            [
                "1 Module ns ns->ns ambiguous(ns/a.py,ns/b.py)",
                "2 Module twice twice->twice ambiguous(one/twice/a.py,two/twice/b.py)",
                "3 Named . ns->local unresolved",
            ]
        );
    }

    #[test]
    fn test_a_namespace_package_does_not_hide_a_standard_library_module() {
        use crate::index::imports::testing::rows;
        let files = [
            (".semgrep/rules/logging/rule.py", ""),
            (".semgrep/rules/requests/rule.py", ""),
            ("tools/tkinter/rule.py", ""),
            (
                "main.py",
                "import logging\nimport logging.handlers\nimport requests\nimport tkinter\n",
            ),
        ];
        assert_eq!(
            rows(&files, "main.py"),
            [
                "1 Module logging logging->logging external",
                "2 Module logging.handlers logging->logging external",
                "3 Module requests requests->requests ambiguous(.semgrep/rules/requests/rule.py)",
                "4 Module tkinter tkinter->tkinter ambiguous(tools/tkinter/rule.py)",
            ]
        );
    }

    #[test]
    fn test_a_repository_package_with_the_name_of_a_standard_module_is_a_candidate() {
        use crate::index::imports::testing::rows;
        let files = [
            ("logging/__init__.py", ""),
            ("logging/plugins/plugin.py", ""),
            ("main.py", "import logging.plugins\nimport json.plugins\n"),
            ("json/plugins/plugin.py", ""),
        ];
        assert_eq!(
            rows(&files, "main.py"),
            [
                "1 Module logging.plugins logging->logging ambiguous(logging/plugins/plugin.py)",
                "2 Module json.plugins json->json external",
            ]
        );
    }

    #[test]
    fn test_a_module_in_a_package_is_not_a_top_level_module() {
        use crate::index::imports::testing::rows;
        let files = [
            ("app/__init__.py", ""),
            ("app/collections.py", "def defaultdict():\n    pass\n"),
            ("app/logging/__init__.py", ""),
            ("app/types/__init__.py", ""),
            ("src/project/__init__.py", ""),
            ("src/project/util.py", ""),
            ("scripts/helpers.py", ""),
            (
                "main.py",
                "from collections import defaultdict\nimport logging\nimport app.collections\nimport project.util\nimport helpers\nfrom types import SimpleNamespace\n",
            ),
        ];
        assert_eq!(
            rows(&files, "main.py"),
            [
                "1 Named collections defaultdict->defaultdict external",
                "2 Module logging logging->logging external",
                "3 Module app.collections app->app app/collections.py",
                "4 Module project.util project->project src/project/util.py",
                "5 Module helpers helpers->helpers scripts/helpers.py",
                "6 Named types SimpleNamespace->SimpleNamespace external",
            ]
        );
    }

    #[test]
    fn test_a_namespace_directory_does_not_hide_a_module_outside_the_repository() {
        use crate::index::imports::testing::rows;
        let files = [
            (".semgrep/rules/logging/rule.py", "import logging\n"),
            (".semgrep/rules/requests/rule.py", ""),
            ("main.py", "import logging\nfrom requests import get\n"),
        ];
        assert_eq!(
            rows(&files, "main.py"),
            [
                "1 Module logging logging->logging external",
                "2 Named requests get->get ambiguous(.semgrep/rules/requests/rule.py)",
            ]
        );
    }

    const CALL_FILES: &[(&str, &str)] = &[
        ("app/__init__.py", "from .shapes import describe\n"),
        (
            "app/main.py",
            "import math\n\nimport app.other as alt\nimport app.util\nfrom app import describe\nfrom app.other import *\nfrom app.shapes import Circle, Square\nfrom app.util import twice as double\n\n\ndef local():\n    return 4\n\n\ndef run():\n    def inner():\n        return 5\n\n    total = local() + double(2) + inner() + only_here()\n    circle = Circle(1.0)\n    circle.area()\n    add = lambda n: n + 1\n    return total + add(len([]))\n\n\ndef measure(size: Square, shape, count=1):\n    return size.area() + size.label() + shape.area() + count()\n\n\ndef external():\n    seen = []\n    seen.insert(0, math.floor(2.5))\n    return app.util.twice(2) + alt.helper() + describe()\n\n\ndef main():\n    return Square.from_side(2.0) + Circle.missing() + gone()\n",
        ),
        ("app/other.py", "def helper():\n    return 2\n\n\ndef only_here():\n    return 3\n\n\ndef insert():\n    pass\n"),
        (
            "app/shapes.py",
            "from .util import twice\n\n\nclass Shape:\n    def __init__(self, name):\n        self.name = name\n\n    def area(self):\n        raise NotImplementedError\n\n    def label(self):\n        return self.name\n\n\nclass Circle(Shape):\n    def __init__(self, radius):\n        super().__init__(\"circle\")\n\n    def area(self):\n        return self._scaled() + twice(1)\n\n    def _scaled(self):\n        return Circle(1.0)\n\n\nclass Square(Shape):\n    def area(self):\n        return 1\n\n    @classmethod\n    def from_side(cls, side):\n        return cls(side)\n\n\ndef describe():\n    return Square()\n",
        ),
        ("app/util.py", "def twice(value):\n    return value * 2\n"),
    ];

    #[test]
    fn test_calls_with_names_and_imports() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "app/main.py"),
            [
                "19 run>local UniqueCandidate SameFile [app/main.py#local]",
                "19 run>double UniqueCandidate ImportedAlias [app/util.py#twice]",
                "19 run>inner UniqueCandidate LexicalScope [app/main.py#run.inner]",
                "19 run>only_here UniqueCandidate ImportedModule [app/other.py#only_here]",
                "20 run>Circle UniqueCandidate ImportedName [app/shapes.py#Circle.__init__]",
                "21 run>circle.area UniqueCandidate ReceiverDeclaredType [app/shapes.py#Circle.area]",
                "23 run>add UniqueCandidate LexicalScope [app/main.py#run.add]",
                "23 run>len Unresolved - []",
                "27 measure>size.area UniqueCandidate ReceiverDeclaredType [app/shapes.py#Square.area]",
                "27 measure>size.label UniqueCandidate ReceiverDeclaredType [app/shapes.py#Shape.label]",
                "27 measure>shape.area Ambiguous NameOnly [app/shapes.py#Circle.area, app/shapes.py#Shape.area, app/shapes.py#Square.area]",
                "27 measure>count Unresolved - []",
                "32 external>seen.insert Unresolved - []",
                "32 external>math.floor External - []",
                "33 external>app.util::twice UniqueCandidate QualifiedPath [app/util.py#twice]",
                "33 external>alt.helper UniqueCandidate ImportedModule [app/other.py#helper]",
                "33 external>describe UniqueCandidate ImportedName [app/shapes.py#describe]",
                "37 main>Square.from_side UniqueCandidate QualifiedPath [app/shapes.py#Square.from_side]",
                "37 main>Circle.missing Unresolved - []",
                "37 main>gone Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_calls_in_classes() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "app/shapes.py"),
            [
                "17 Circle.__init__>super.__init__ UniqueCandidate EnclosingType [app/shapes.py#Shape.__init__]",
                "20 Circle.area>self._scaled UniqueCandidate EnclosingType [app/shapes.py#Circle._scaled]",
                "20 Circle.area>twice UniqueCandidate ImportedName [app/util.py#twice]",
                "23 Circle._scaled>Circle UniqueCandidate SameFile [app/shapes.py#Circle.__init__]",
                "32 Square.from_side>cls Unresolved - []",
                "36 describe>Square UniqueCandidate SameFile [app/shapes.py#Shape.__init__]",
            ]
        );
    }
}
