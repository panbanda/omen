//! PHP symbols.

use std::collections::HashSet;

use tree_sitter::Node;

use crate::core::Language;
use crate::index::extract::{
    field_of_type, AliasOf, Context, DefinitionRule, Draft, GeneratedFor, LanguageSpec, NameRule,
    Scope, ScopeRole,
};
use crate::index::flow::RegionKinds;
use crate::index::model::{Exported, Span, SymbolKind};

use crate::index::model::{ImportBinding, ImportKind, ImportTarget};

const USE_DECLARATION: &str = "use_declaration";
const USE_AS_CLAUSE: &str = "use_as_clause";
const CLASS_CONSTANT_ACCESS_EXPRESSION: &str = "class_constant_access_expression";
const NAMESPACE_USE_DECLARATION: &str = "namespace_use_declaration";
const NAMESPACE_USE_CLAUSE: &str = "namespace_use_clause";
const NAMESPACE_USE_GROUP: &str = "namespace_use_group";
const NAMESPACE_NAME: &str = "namespace_name";
const LOAD_EXPRESSIONS: &[&str] = &[
    "require_expression",
    "require_once_expression",
    "include_expression",
    "include_once_expression",
];
const BINARY_EXPRESSION: &str = "binary_expression";
const PARENTHESIZED_EXPRESSION: &str = "parenthesized_expression";
const STRING_LITERALS: &[&str] = &["string", "encapsed_string"];
const STRING_CONTENT: &str = "string_content";

use crate::index::calls::{value_range, Argument, Call, CallSyntax, Callee, LocalName};
use crate::index::model::{Receiver, ReferenceKind};

const FUNCTION_CALL_EXPRESSION: &str = "function_call_expression";
const OBJECT_CREATION_EXPRESSION: &str = "object_creation_expression";
const ARGUMENTS: &str = "arguments";

/// A method call and a static call have the object or the scope in the call
/// node. `self` and `static` are the class itself, and `parent` is its parent.
const CALL_SYNTAX: CallSyntax = CallSyntax {
    calls: &[
        (FUNCTION_CALL_EXPRESSION, "function", "arguments"),
        ("member_call_expression", "", "arguments"),
        ("nullsafe_member_call_expression", "", "arguments"),
        ("scoped_call_expression", "", "arguments"),
    ],
    constructions: &[],
    members: &[
        ("member_call_expression", "object", "name"),
        ("nullsafe_member_call_expression", "object", "name"),
    ],
    paths: &[("scoped_call_expression", "scope", "name")],
    names: &[NAME, VARIABLE_NAME],
    self_words: &["$this", "self", "static"],
    super_words: &["parent"],
    locals: &[(ASSIGNMENT_EXPRESSION, "left", "", "right")],
    parameters: &[
        ("simple_parameter", "name", "type"),
        ("property_promotion_parameter", "name", "type"),
        ("variadic_parameter", "name", "type"),
    ],
    return_type_field: "return_type",
    literals: &[],
};

pub struct Php;

const METHOD_DECLARATION: &str = "method_declaration";
const ATTRIBUTE_LIST: &str = "attribute_list";
const ANONYMOUS_FUNCTION: &str = "anonymous_function";
const ARROW_FUNCTION: &str = "arrow_function";
const ASSIGNMENT_EXPRESSION: &str = "assignment_expression";
const AUGMENTED_ASSIGNMENT_EXPRESSION: &str = "augmented_assignment_expression";
const REFERENCE_ASSIGNMENT_EXPRESSION: &str = "reference_assignment_expression";
const FOREACH_STATEMENT: &str = "foreach_statement";
const CATCH_CLAUSE: &str = "catch_clause";
const GLOBAL_DECLARATION: &str = "global_declaration";
const STATIC_VARIABLE_DECLARATION: &str = "static_variable_declaration";
const UNSET_STATEMENT: &str = "unset_statement";
const LIST_LITERAL: &str = "list_literal";
const BY_REF: &str = "by_ref";
const USE_CLAUSE: &str = "anonymous_function_use_clause";
const PAIR: &str = "pair";
/// The statements that write a variable, and that are not `$name = value`.
const WRITES: [&str; 7] = [
    AUGMENTED_ASSIGNMENT_EXPRESSION,
    REFERENCE_ASSIGNMENT_EXPRESSION,
    FOREACH_STATEMENT,
    CATCH_CLAUSE,
    GLOBAL_DECLARATION,
    STATIC_VARIABLE_DECLARATION,
    UNSET_STATEMENT,
];
const VARIABLE_NAME: &str = "variable_name";
const NAME: &str = "name";
const QUALIFIED_NAME: &str = "qualified_name";
const VISIBILITY_MODIFIER: &str = "visibility_modifier";
const NAMESPACE_DEFINITION: &str = "namespace_definition";
const BASE_CLAUSE: &str = "base_clause";
const CLASS_INTERFACE_CLAUSE: &str = "class_interface_clause";
const PROPERTY_DECLARATION: &str = "property_declaration";
const PROPERTY_ELEMENT: &str = "property_element";
const PROPERTY_PROMOTION_PARAMETER: &str = "property_promotion_parameter";
const MEMBER_ACCESS_EXPRESSION: &str = "member_access_expression";
const DECLARATION_LIST: &str = "declaration_list";

const DEFINITIONS: &[DefinitionRule] = &[
    DefinitionRule::new(
        "function_definition",
        SymbolKind::Function,
        NameRule::Field("name"),
    ),
    DefinitionRule::new(
        METHOD_DECLARATION,
        SymbolKind::Method,
        NameRule::Field("name"),
    ),
    DefinitionRule::new(
        "class_declaration",
        SymbolKind::Class,
        NameRule::Field("name"),
    ),
    DefinitionRule::new(
        "interface_declaration",
        SymbolKind::Interface,
        NameRule::Field("name"),
    ),
    DefinitionRule::new(
        "trait_declaration",
        SymbolKind::Trait,
        NameRule::Field("name"),
    ),
    DefinitionRule::new(
        "enum_declaration",
        SymbolKind::Enum,
        NameRule::Field("name"),
    ),
    DefinitionRule::new(ANONYMOUS_FUNCTION, SymbolKind::Function, NameRule::Hook),
    DefinitionRule::new(ARROW_FUNCTION, SymbolKind::Function, NameRule::Hook),
    // A property with a declared type.
    DefinitionRule::new(PROPERTY_ELEMENT, SymbolKind::Field, NameRule::Hook),
    // `__construct(private Type $name)` declares a property of the class.
    DefinitionRule::new(
        PROPERTY_PROMOTION_PARAMETER,
        SymbolKind::Field,
        NameRule::Hook,
    ),
    // `$this->name = value` gives a type to a property that has no declared type.
    DefinitionRule::new(ASSIGNMENT_EXPRESSION, SymbolKind::Field, NameRule::Hook),
];

fn is_closure(node: Node<'_>) -> bool {
    [ANONYMOUS_FUNCTION, ARROW_FUNCTION].contains(&node.kind())
}

/// The variable to which an assignment binds a closure.
fn closure_variable<'tree>(
    closure: Node<'tree>,
    context: &Context<'_, 'tree>,
) -> Option<Node<'tree>> {
    let assignment = context
        .parent(closure)
        .filter(|parent| parent.kind() == ASSIGNMENT_EXPRESSION)?;
    if assignment.child_by_field_name("right") != Some(closure) {
        return None;
    }
    assignment
        .child_by_field_name("left")
        .filter(|left| left.kind() == VARIABLE_NAME)
}

/// The name of a variable without its `$`.
fn bare_name(variable: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = variable.walk();
    let name = variable
        .named_children(&mut cursor)
        .find(|child| child.kind() == NAME);
    name
}

/// The property name in `$this->name = value`.
fn assigned_property<'tree>(
    assignment: Node<'tree>,
    context: &Context<'_, 'tree>,
) -> Option<Node<'tree>> {
    let left = assignment
        .child_by_field_name("left")
        .filter(|left| left.kind() == MEMBER_ACCESS_EXPRESSION)?;
    let object = left.child_by_field_name("object")?;
    if context.text(object) != "$this" {
        return None;
    }
    left.child_by_field_name("name")
        .filter(|name| name.kind() == NAME)
}

/// The number of the names of the typed properties of a class in the memo of
/// the extract.
const TYPED_PROPERTIES_MEMO: u8 = 0;

/// Tells if the body of a class declares the property `name` with a type, as
/// a property declaration or as a promoted parameter of the constructor. One
/// read of the body gives the names for all the assignments in the class.
fn declares_typed_property(class: Node<'_>, name: &str, context: &Context<'_, '_>) -> bool {
    let key = (class.id(), TYPED_PROPERTIES_MEMO);
    context
        .memoized_names(key, || typed_properties(class, context))
        .contains(name)
}

/// The names of the properties that the body of a class declares with a type.
fn typed_properties(class: Node<'_>, context: &Context<'_, '_>) -> HashSet<String> {
    let mut names = HashSet::new();
    let Some(body) = class.child_by_field_name("body") else {
        return names;
    };
    let name_of = |holder: Node<'_>| {
        let name = holder.child_by_field_name("name").and_then(bare_name);
        name.map(|name| context.text(name))
    };
    let mut cursor = body.walk();
    for member in body.named_children(&mut cursor) {
        let typed = member.child_by_field_name("type").is_some();
        let mut cursor = member.walk();
        match member.kind() {
            PROPERTY_DECLARATION if typed => {
                names.extend(member.named_children(&mut cursor).filter_map(name_of));
            }
            METHOD_DECLARATION => {
                let Some(parameters) = member.child_by_field_name("parameters") else {
                    continue;
                };
                let mut cursor = parameters.walk();
                names.extend(
                    parameters
                        .named_children(&mut cursor)
                        .filter(|parameter| parameter.kind() == PROPERTY_PROMOTION_PARAMETER)
                        .filter_map(name_of),
                );
            }
            _ => {}
        }
    }
    names
}

/// The method of a trait and its second name in `use Logs { log as write; }`.
/// `log as protected` gives no second name.
fn aliased_method(clause: Node<'_>) -> Option<(Node<'_>, Node<'_>)> {
    let mut cursor = clause.walk();
    let parts: Vec<Node<'_>> = clause.named_children(&mut cursor).collect();
    let (first, alias) = (parts.first()?, parts[1..].last()?);
    let original = match first.kind() {
        CLASS_CONSTANT_ACCESS_EXPRESSION => {
            first.named_child(first.named_child_count().saturating_sub(1) as u32)?
        }
        _ => *first,
    };
    (alias.kind() == NAME && original.kind() == NAME).then_some((original, *alias))
}

/// The path `\` of a name that the source looks up in the global namespace, as
/// `\PDO` or `\strlen`.
pub fn global_namespace(source: &[u8], language: Language, callee: &Callee<'_>) -> Option<String> {
    if language != Language::Php || callee.qualifier.is_some() || callee.receiver.is_some() {
        return None;
    }
    let start = callee.name_node.start_byte();
    // The node of a function is its last name, and the node of a class is the path.
    let marks = [Some(start), start.checked_sub(1)];
    let is_absolute = |at: usize| source.get(at) == Some(&b'\\');
    marks
        .into_iter()
        .flatten()
        .any(is_absolute)
        .then(|| "\\".to_string())
}

/// The variables around a function value that it can write, as `$name` in
/// `function () use (&$name) {}`.
pub fn captured_references<'s>(function: Node<'_>, source: &'s [u8]) -> Vec<&'s str> {
    let mut cursor = function.walk();
    let clause = function
        .named_children(&mut cursor)
        .find(|child| child.kind() == USE_CLAUSE);
    let Some(clause) = clause else {
        return Vec::new();
    };
    let mut cursor = clause.walk();
    clause
        .named_children(&mut cursor)
        .filter(|child| child.kind() == BY_REF)
        .filter_map(|child| child.named_child(0)?.utf8_text(source).ok())
        .collect()
}

/// Adds a write with no known value for each variable of a target, as
/// `[$first, 'key' => $second]` has two.
fn target_writes(target: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<LocalName>) {
    // A stack in place of recursion, because a list can nest to any depth.
    let mut pending = vec![target];
    while let Some(node) = pending.pop() {
        if node.kind() == VARIABLE_NAME {
            out.push(LocalName::write(context.text(node), None));
        } else if [LIST_LITERAL, BY_REF, PAIR].contains(&node.kind()) {
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
            pending.extend(children.into_iter().rev());
        }
    }
}

impl LanguageSpec for Php {
    fn lambda_kinds(&self) -> &'static [&'static str] {
        &["anonymous_function", "arrow_function"]
    }

    fn region_kinds(&self) -> RegionKinds {
        RegionKinds {
            branches: &[
                "compound_statement",
                "if_statement",
                "else_clause",
                "else_if_clause",
                "colon_block",
                "case_statement",
                "default_statement",
                "match_conditional_expression",
                "match_default_expression",
                CATCH_CLAUSE,
                "finally_clause",
                "conditional_expression",
                BINARY_EXPRESSION,
                AUGMENTED_ASSIGNMENT_EXPRESSION,
            ],
            loops: &[
                FOREACH_STATEMENT,
                "for_statement",
                "while_statement",
                "do_statement",
            ],
            closures: &[ANONYMOUS_FUNCTION, ARROW_FUNCTION],
        }
    }

    fn local_kinds(&self) -> Vec<&'static str> {
        let mut kinds = self.call_syntax().local_kinds();
        kinds.extend(WRITES);
        kinds
    }

    /// An assignment binds a variable. The other statements only write it.
    fn locals(&self, node: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<LocalName>) {
        let field = |name| node.child_by_field_name(name);
        let variable = |name| field(name).filter(|name| name.kind() == VARIABLE_NAME);
        let mut cursor = node.walk();
        match node.kind() {
            AUGMENTED_ASSIGNMENT_EXPRESSION => {
                let is_default = field("operator").is_some_and(|operator| operator.kind() == "??=");
                if let Some(name) = variable("left").filter(|_| is_default) {
                    let value = field("right").map(value_range);
                    out.push(LocalName::write(context.text(name), value));
                }
            }
            CATCH_CLAUSE => {
                let types = field("type").filter(|types| types.named_child_count() == 1);
                if let Some(name) = variable("name") {
                    out.push(LocalName {
                        type_name: types.map(|types| context.text(types)),
                        ..LocalName::write(context.text(name), None)
                    });
                }
            }
            STATIC_VARIABLE_DECLARATION => {
                if let Some(name) = variable("name") {
                    out.push(LocalName::write(context.text(name), None));
                }
            }
            FOREACH_STATEMENT => {
                let body = field("body");
                // The first child is the collection.
                for target in node.named_children(&mut cursor).skip(1) {
                    if Some(target) != body {
                        target_writes(target, context, out);
                    }
                }
            }
            GLOBAL_DECLARATION | UNSET_STATEMENT => {
                for target in node.named_children(&mut cursor) {
                    target_writes(target, context, out);
                }
            }
            REFERENCE_ASSIGNMENT_EXPRESSION => {
                if let Some(target) = field("left") {
                    target_writes(target, context, out);
                }
            }
            _ => {
                self.call_syntax().locals(node, context, out);
                if let Some(list) = field("left").filter(|left| left.kind() == LIST_LITERAL) {
                    target_writes(list, context, out);
                }
            }
        }
    }

    fn call_syntax(&self) -> CallSyntax {
        CALL_SYNTAX
    }

    fn value_syntax(&self) -> crate::index::calls::ValueSyntax {
        super::values::PHP
    }

    fn value_kinds(&self) -> Vec<&'static str> {
        let mut kinds = self.value_syntax().position_kinds();
        kinds.push(super::values::ARRAY_CREATION_EXPRESSION);
        kinds
    }

    fn value_hook_kinds(&self) -> Vec<&'static str> {
        super::values::PHP_HOOK_KINDS.to_vec()
    }

    fn function_values<'tree>(
        &self,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
        out: &mut Vec<crate::index::calls::ValueUse<'tree>>,
    ) {
        super::values::php(&self.call_syntax(), node, context, out);
    }

    fn call_kinds(&self) -> Vec<&'static str> {
        let mut kinds = self.call_syntax().call_kinds();
        kinds.push(OBJECT_CREATION_EXPRESSION);
        kinds.push(USE_AS_CLAUSE);
        kinds
    }

    fn call_hook_kinds(&self) -> Vec<&'static str> {
        let mut kinds = vec![
            OBJECT_CREATION_EXPRESSION,
            ARGUMENTS,
            "anonymous_class",
            LIST_LITERAL,
            BY_REF,
            PAIR,
        ];
        kinds.extend(WRITES);
        kinds
    }

    /// `new Type(...)` has the type as a child without a field name. A call
    /// of a qualified name, as `A\b()`, has the namespace as its qualifier.
    fn call<'tree>(&self, node: Node<'tree>, context: &Context<'_, 'tree>) -> Option<Call<'tree>> {
        let count = |arguments: Option<Node<'_>>| {
            vec![Argument::Other; arguments.map_or(0, crate::index::extract::item_count)]
        };
        if node.kind() == OBJECT_CREATION_EXPRESSION {
            let mut cursor = node.walk();
            let children: Vec<Node<'tree>> = node.named_children(&mut cursor).collect();
            // `new class { ... }` has no name.
            let type_node = children
                .iter()
                .find(|child| child.kind() != ARGUMENTS)
                .filter(|child| child.kind() != "anonymous_class")?;
            let arguments = children.iter().find(|child| child.kind() == ARGUMENTS);
            let qualifier = (type_node.kind() == QUALIFIED_NAME)
                .then(|| context.text(*type_node))
                .and_then(|text| {
                    text.rsplit_once('\\')
                        .map(|(qualifier, _)| qualifier.to_string())
                })
                .filter(|qualifier| !qualifier.is_empty());
            return Some(Call {
                callee: Callee {
                    target: None,
                    name_node: *type_node,
                    receiver: None,
                    qualifier,
                },
                kind: ReferenceKind::Construct,
                arguments: count(arguments.copied()),
            });
        }
        if node.kind() == USE_AS_CLAUSE {
            return aliased_method(node).map(|(original, _)| Call {
                callee: Callee {
                    target: None,
                    name_node: original,
                    receiver: Some(Receiver::SelfValue),
                    qualifier: None,
                },
                kind: ReferenceKind::Call,
                arguments: Vec::new(),
            });
        }
        let function = node
            .child_by_field_name("function")
            .filter(|function| function.kind() == QUALIFIED_NAME);
        let (FUNCTION_CALL_EXPRESSION, Some(function)) = (node.kind(), function) else {
            return self.call_syntax().call(node, context);
        };
        let name = function.named_child(function.named_child_count().saturating_sub(1) as u32)?;
        let text = context.text(function);
        let qualifier = text
            .rsplit_once('\\')
            .map(|(qualifier, _)| qualifier.to_string());
        Some(Call {
            callee: Callee {
                target: None,
                name_node: name,
                receiver: None,
                qualifier: qualifier.filter(|qualifier| !qualifier.is_empty()),
            },
            kind: ReferenceKind::Call,
            arguments: count(node.child_by_field_name("arguments")),
        })
    }

    fn import_kinds(&self) -> Vec<&'static str> {
        [&[NAMESPACE_USE_DECLARATION][..], LOAD_EXPRESSIONS].concat()
    }

    fn import_hook_kinds(&self) -> Vec<&'static str> {
        let mut kinds = vec![
            NAMESPACE_USE_CLAUSE,
            NAMESPACE_USE_GROUP,
            NAMESPACE_NAME,
            BINARY_EXPRESSION,
            PARENTHESIZED_EXPRESSION,
            STRING_CONTENT,
        ];
        kinds.extend_from_slice(STRING_LITERALS);
        kinds
    }

    /// One binding for each clause of a `use` declaration. The path of a
    /// grouped clause is the prefix of the group. `require` and `include`
    /// give a binding only when the path ends with a string literal.
    fn imports(&self, node: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<ImportBinding>) {
        if node.kind() != NAMESPACE_USE_DECLARATION {
            out.extend(load_binding(node, context));
            return;
        }
        let mut cursor = node.walk();
        let prefix = node
            .children(&mut cursor)
            .find(|child| child.kind() == NAMESPACE_NAME)
            .map(|prefix| context.text(prefix));
        let clauses = node.child_by_field_name("body").unwrap_or(node);
        let mut cursor = clauses.walk();
        for clause in clauses.children(&mut cursor) {
            if clause.kind() != NAMESPACE_USE_CLAUSE {
                continue;
            }
            let alias = clause.child_by_field_name("alias");
            let mut cursor = clause.walk();
            let path = clause
                .named_children(&mut cursor)
                .find(|child| Some(*child) != alias);
            let Some(path) = path else {
                continue;
            };
            let path = context.text(path);
            let path = path.trim_start_matches('\\');
            let (qualifier, name) = match path.rsplit_once('\\') {
                Some((qualifier, name)) => (Some(qualifier), name),
                None => (None, path),
            };
            let module = match (&prefix, qualifier) {
                (Some(prefix), Some(qualifier)) => format!("{prefix}\\{qualifier}"),
                (Some(prefix), None) => prefix.clone(),
                (None, _) => path.to_string(),
            };
            let local = alias.map_or_else(|| name.to_string(), |alias| context.text(alias));
            out.push(context.import(
                node,
                module,
                ImportKind::Named,
                Some(name.to_string()),
                Some(local),
            ));
        }
    }

    fn module_kinds(&self) -> Vec<&'static str> {
        vec![NAMESPACE_DEFINITION]
    }

    fn module_name(&self, node: Node<'_>, context: &Context<'_, '_>) -> Option<String> {
        node.child_by_field_name("name")
            .map(|name| context.text(name))
    }

    fn definitions(&self) -> Vec<DefinitionRule> {
        DEFINITIONS.to_vec()
    }

    fn generated_kinds(&self) -> Vec<&'static str> {
        vec![USE_AS_CLAUSE]
    }

    fn alias_of<'tree>(&self, node: Node<'tree>, context: &Context<'_, 'tree>) -> Option<AliasOf> {
        let (original, _) = aliased_method(node)?;
        // `Logs::log as write` names the trait.
        let owner = node
            .named_child(0)
            .filter(|first| first.kind() == CLASS_CONSTANT_ACCESS_EXPRESSION)
            .and_then(|first| first.named_child(0));
        Some(AliasOf {
            name: context.text(original),
            owner: owner.map(|owner| context.text(owner)),
        })
    }

    /// `use Logs { log as write; }` defines the method `write` of the class.
    fn generated_methods<'tree>(
        &self,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Vec<(Node<'tree>, String, GeneratedFor)> {
        aliased_method(node)
            .map(|(_, alias)| (alias, context.text(alias), GeneratedFor::Instances))
            .into_iter()
            .collect()
    }

    fn hook_kinds(&self) -> Vec<&'static str> {
        vec![
            ASSIGNMENT_EXPRESSION,
            VARIABLE_NAME,
            NAME,
            QUALIFIED_NAME,
            VISIBILITY_MODIFIER,
            NAMESPACE_DEFINITION,
            BASE_CLAUSE,
            CLASS_INTERFACE_CLAUSE,
            PROPERTY_DECLARATION,
            MEMBER_ACCESS_EXPRESSION,
            DECLARATION_LIST,
            USE_DECLARATION,
            USE_AS_CLAUSE,
            CLASS_CONSTANT_ACCESS_EXPRESSION,
        ]
    }

    fn comment_kinds(&self) -> &'static [&'static str] {
        &["comment"]
    }

    /// A closure has a name only when an assignment binds it to one variable.
    /// The name does not include the `$` of the variable.
    fn name_node<'tree>(
        &self,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Option<Node<'tree>> {
        match node.kind() {
            PROPERTY_ELEMENT | PROPERTY_PROMOTION_PARAMETER => {
                return node.child_by_field_name("name").and_then(bare_name);
            }
            ASSIGNMENT_EXPRESSION => return assigned_property(node, context),
            _ => {}
        }
        let variable = closure_variable(node, context)?;
        bare_name(variable)
    }

    fn refine<'tree>(&self, draft: &mut Draft<'tree>, context: &Context<'_, 'tree>) -> bool {
        let node = draft.node;
        match node.kind() {
            PROPERTY_ELEMENT => {
                let declaration = context
                    .parent(node)
                    .filter(|parent| parent.kind() == PROPERTY_DECLARATION);
                let Some(declaration) = declaration else {
                    return false;
                };
                // A property without a declared type is not a field here. An
                // assignment to it can give the type.
                let Some(declared) = declaration.child_by_field_name("type") else {
                    return false;
                };
                draft.return_type = Some(context.text(declared));
                let mut cursor = declaration.walk();
                let start = declaration
                    .children(&mut cursor)
                    .find(|child| child.kind() != ATTRIBUTE_LIST)
                    .unwrap_or(declaration);
                draft.span = Span::between(&start, &declaration);
                return true;
            }
            PROPERTY_PROMOTION_PARAMETER => return field_of_type(draft, context),
            ASSIGNMENT_EXPRESSION => {
                let class = context
                    .scopes
                    .iter()
                    .rev()
                    .find(|scope| scope.role == ScopeRole::Type)
                    .map(|scope| scope.node);
                let declared =
                    class.is_some_and(|class| declares_typed_property(class, &draft.name, context));
                if declared || !field_of_type(draft, context) {
                    return false;
                }
                // Only a call of a constructor gives a type, as for a local
                // name. A different value gives a field without a type. Then
                // two assignments do not agree, and the property has no type.
                draft.return_type = node
                    .child_by_field_name("right")
                    .filter(|value| value.kind() == OBJECT_CREATION_EXPRESSION)
                    .and_then(|value| {
                        let mut cursor = value.walk();
                        let created = value
                            .named_children(&mut cursor)
                            .find(|child| [NAME, QUALIFIED_NAME].contains(&child.kind()));
                        created
                    })
                    .map(|created| context.text(created));
                return true;
            }
            _ => {}
        }
        if is_closure(node) {
            draft.function_value = true;
            if let Some(variable) = closure_variable(node, context) {
                draft.span = Span::between(&variable, &node);
            }
            return true;
        }
        if node.kind() == METHOD_DECLARATION && draft.name == "__construct" {
            draft.kind = SymbolKind::Constructor;
        }
        // The range of a declaration does not include its attributes.
        let mut cursor = node.walk();
        let start = node
            .children(&mut cursor)
            .find(|child| child.kind() != ATTRIBUTE_LIST);
        if let Some(start) = start {
            draft.span = Span::between(&start, &node);
        }
        if draft.kind.is_type() {
            // The methods of a trait come before the methods of the base class.
            if let Some(body) = node.child_by_field_name("body") {
                let mut cursor = body.walk();
                for used in body.named_children(&mut cursor) {
                    if used.kind() != USE_DECLARATION {
                        continue;
                    }
                    let mut cursor = used.walk();
                    let names = used
                        .named_children(&mut cursor)
                        .filter(|name| [NAME, QUALIFIED_NAME].contains(&name.kind()));
                    draft
                        .supertypes
                        .extend(names.map(|name| context.text(name)));
                }
            }
            let mut cursor = node.walk();
            for clause in node.children(&mut cursor) {
                if ![BASE_CLAUSE, CLASS_INTERFACE_CLAUSE].contains(&clause.kind()) {
                    continue;
                }
                let mut cursor = clause.walk();
                for base in clause.named_children(&mut cursor) {
                    if [NAME, QUALIFIED_NAME].contains(&base.kind()) {
                        draft.supertypes.push(context.text(base));
                    }
                }
            }
        }
        true
    }

    /// A method is public unless it is `private` or `protected`. PHP makes a
    /// function that a function defines a global function.
    fn exported<'tree>(&self, draft: &Draft<'tree>, context: &Context<'_, 'tree>) -> Exported {
        let node = draft.node;
        if is_closure(node) {
            return Exported::NotExported;
        }
        // The visibility of a property is on its declaration. A property that
        // only an assignment gives has no declaration.
        let node = match node.kind() {
            PROPERTY_ELEMENT => context.parent(node).unwrap_or(node),
            ASSIGNMENT_EXPRESSION => return Exported::NotExported,
            _ => node,
        };
        if ![
            METHOD_DECLARATION,
            PROPERTY_DECLARATION,
            PROPERTY_PROMOTION_PARAMETER,
        ]
        .contains(&node.kind())
        {
            return Exported::Exported;
        }
        let mut cursor = node.walk();
        let restricted = node
            .children(&mut cursor)
            .any(|child| child.kind() == VISIBILITY_MODIFIER && context.text(child) != "public");
        if restricted {
            return Exported::NotExported;
        }
        context
            .scopes
            .iter()
            .rev()
            .find(|scope| scope.role == ScopeRole::Type)
            .map_or(Exported::Exported, |scope| scope.exported.clone())
    }

    /// A namespace with a body is a part of the key. It is not a symbol.
    fn scope_kinds(&self) -> Vec<&'static str> {
        vec![NAMESPACE_DEFINITION]
    }

    fn scope<'tree>(
        &self,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Option<Scope<'tree>> {
        if node.kind() != NAMESPACE_DEFINITION {
            return None;
        }
        node.child_by_field_name("body")?;
        let name = context.text(node.child_by_field_name("name")?);
        let path = context.path().child(&name);
        Some(Scope {
            node,
            name,
            role: ScopeRole::Namespace,
            kind: None,
            exported: Exported::Exported,
            path,
        })
    }
}

/// The text of a string literal that has no interpolation.
fn literal(string: Node<'_>, context: &Context<'_, '_>) -> Option<String> {
    if !STRING_LITERALS.contains(&string.kind()) {
        return None;
    }
    match string.named_child_count() {
        0 => Some(String::new()),
        1 => string
            .named_child(0)
            .filter(|content| content.kind() == STRING_CONTENT)
            .map(|content| context.text(content)),
        _ => None,
    }
}

/// The binding of a `require` or an `include` expression.
///
/// A literal path and `__DIR__ . 'literal'` are relative to the file. With a
/// different prefix, the binding starts as external, and the module map then
/// looks only for a unique file that ends with the literal.
fn load_binding(node: Node<'_>, context: &Context<'_, '_>) -> Option<ImportBinding> {
    let mut argument = node.named_child(0)?;
    while argument.kind() == PARENTHESIZED_EXPRESSION {
        argument = argument.named_child(0)?;
    }
    let (path, relative_to_file) = if argument.kind() == BINARY_EXPRESSION {
        let left = context.text(argument.child_by_field_name("left")?);
        let left: String = left.split_whitespace().collect();
        let path = literal(argument.child_by_field_name("right")?, context)?;
        (
            path,
            ["__DIR__", "dirname(__FILE__)"].contains(&left.as_str()),
        )
    } else {
        (literal(argument, context)?, true)
    };
    let mut binding = context.import(node, path, ImportKind::Load, None, None);
    if !relative_to_file {
        binding.target_file = ImportTarget::External;
    }
    Some(binding)
}

#[cfg(test)]
mod tests {
    use crate::core::Language;
    use crate::index::extract::testing::{keys, rows, symbols};

    #[test]
    fn test_functions_and_bound_closures() {
        let source = "<?php\nnamespace Shop;\n\nfunction outer(): int\n{\n    function inner(): int\n    {\n        return 5;\n    }\n    return inner();\n}\n\nfunction closure(): int\n{\n    $add = function (int $n): int {\n        return $n + 1;\n    };\n    $double = fn(int $n): int => $n * 2;\n    array_map(function (int $n): int { return $n; }, [1]);\n    return $add(2) + $double(2);\n}\n";
        assert_eq!(
            rows(Language::Php, source),
            [
                "Function outer - 4-11 exported",
                "Function inner outer 6-9 exported",
                "Function closure - 13-21 exported",
                "Function add closure 15-17 not_exported",
                "Function double closure 18-18 not_exported",
            ]
        );
    }

    #[test]
    fn test_types_and_members() {
        let source = "<?php\ninterface Shape\n{\n    public function area(): float;\n}\n\ntrait Describes\n{\n    public function describe(): string\n    {\n        return '';\n    }\n}\n\nenum Unit: string\n{\n    case Metre = 'm';\n\n    public function label(): string\n    {\n        return '';\n    }\n}\n\nabstract class Base extends \\Shop\\Root implements Shape, Other\n{\n    use Describes;\n\n    public function __construct(protected string $name)\n    {\n    }\n\n    private static function build(): self\n    {\n    }\n\n    protected function radius(): float\n    {\n    }\n\n    function plain()\n    {\n    }\n}\n";
        assert_eq!(
            rows(Language::Php, source),
            [
                "Interface Shape - 2-5 exported",
                "Method area Shape 4-4 exported",
                "Trait Describes - 7-13 exported",
                "Method describe Describes 9-12 exported",
                "Enum Unit - 15-23 exported",
                "Method label Unit 19-22 exported",
                "Class Base - 25-44 exported",
                "Constructor __construct Base 29-31 exported",
                "Method build Base 33-35 not_exported",
                "Method radius Base 37-39 not_exported",
                "Method plain Base 41-43 exported",
            ]
        );
        assert_eq!(
            symbols(Language::Php, source)[6].supertypes,
            ["Describes", "\\Shop\\Root", "Shape", "Other"]
        );
    }

    #[test]
    fn test_namespace_with_a_body_is_a_part_of_the_key() {
        let source = "<?php\nnamespace Shop\\Util {\n    function helper() {}\n    class Helpers {\n        public static function helper() {}\n    }\n}\n";
        assert_eq!(
            rows(Language::Php, source),
            [
                "Function helper - 3-3 exported",
                "Class Helpers - 4-6 exported",
                "Method helper Helpers 5-5 exported",
            ]
        );
        assert_eq!(
            keys(Language::Php, source),
            [
                "file#Shop\\Util.helper",
                "file#Shop\\Util.Helpers",
                "file#Shop\\Util.Helpers.helper"
            ]
        );
    }

    #[test]
    fn test_use_declarations() {
        use crate::index::imports::testing::rows;
        let files = [
            (
                "main.php",
                "<?php\nnamespace Shop;\n\nuse ArrayObject;\nuse Shop\\Other;\nuse Shop\\Shapes\\Circle;\nuse Shop\\Shapes\\{Shape, Square as Box, Sub\\Deep};\nuse Shop\\Util\\Helpers as Tools;\nuse function Shop\\Util\\helper;\nuse Shop\\Shapes\\Missing, \\Shop\\Util\\Helpers;\n",
            ),
            ("other.php", "<?php\nnamespace Shop\\Other;\n\nfunction only_here() {}\n"),
            (
                "shapes.php",
                "<?php\nnamespace Shop\\Shapes;\n\ninterface Shape {}\nclass Circle {}\nclass Square {}\n",
            ),
            ("deep.php", "<?php\nnamespace Shop\\Shapes\\Sub;\n\nclass Deep {}\n"),
            (
                "util.php",
                "<?php\nnamespace Shop\\Util;\n\nfunction helper() {}\nfinal class Helpers {}\n",
            ),
        ];
        assert_eq!(
            rows(&files, "main.php"),
            [
                "4 Named ArrayObject ArrayObject->ArrayObject external",
                "5 Named Shop\\Other Other->Other other.php",
                "6 Named Shop\\Shapes\\Circle Circle->Circle shapes.php [shapes.php#Circle]",
                "7 Named Shop\\Shapes Shape->Shape shapes.php [shapes.php#Shape]",
                "7 Named Shop\\Shapes Square->Box shapes.php [shapes.php#Square]",
                "7 Named Shop\\Shapes\\Sub Deep->Deep deep.php [deep.php#Deep]",
                "8 Named Shop\\Util\\Helpers Helpers->Tools util.php [util.php#Helpers]",
                "9 Named Shop\\Util\\helper helper->helper util.php [util.php#helper]",
                "10 Named Shop\\Shapes\\Missing Missing->Missing unresolved",
                "10 Named Shop\\Util\\Helpers Helpers->Helpers util.php [util.php#Helpers]",
            ]
        );
    }

    #[test]
    fn test_require_and_include() {
        use crate::index::imports::testing::rows;
        let files = [
            (
                "app/main.php",
                "<?php\nrequire_once __DIR__ . '/shapes.php';\ninclude 'util.php';\nrequire(\"lib/x.php\");\nrequire $base . '/lib/x.php';\ninclude_once $base . '/gone.php';\nrequire $name;\nrequire \"$dir/y.php\";\nrequire __DIR__ . '/missing.php';\n",
            ),
            ("app/shapes.php", "<?php\n"),
            ("app/util.php", "<?php\n"),
            ("app/lib/x.php", "<?php\n"),
        ];
        assert_eq!(
            rows(&files, "app/main.php"),
            [
                "2 Load /shapes.php -->- app/shapes.php",
                "3 Load util.php -->- app/util.php",
                "4 Load lib/x.php -->- app/lib/x.php",
                "5 Load /lib/x.php -->- app/lib/x.php",
                "6 Load /gone.php -->- external",
                "9 Load /missing.php -->- unresolved",
            ]
        );
    }

    #[test]
    fn test_class_in_two_files_is_ambiguous_and_namespace_is_a_package() {
        use crate::index::imports::testing::rows;
        let files = [
            (
                "main.php",
                "<?php\nuse Shop\\Shapes;\nuse Shop\\Shapes\\Circle;\nuse Shop\\Shapes\\Square;\n",
            ),
            (
                "a.php",
                "<?php\nnamespace Shop\\Shapes;\n\nclass Circle {}\nclass Square {}\n",
            ),
            (
                "b.php",
                "<?php\nnamespace Shop\\Shapes;\n\nclass Circle {}\n",
            ),
        ];
        assert_eq!(
            rows(&files, "main.php"),
            [
                "2 Named Shop\\Shapes Shapes->Shapes package(a.php,b.php)",
                "3 Named Shop\\Shapes\\Circle Circle->Circle ambiguous(a.php,b.php)",
                "4 Named Shop\\Shapes\\Square Square->Square a.php [a.php#Square]",
            ]
        );
    }

    const CALL_FILES: &[(&str, &str)] = &[
        (
            "main.php",
            "<?php\nnamespace Shop;\n\nuse Shop\\Other;\nuse Shop\\Shapes\\Circle;\nuse Shop\\Shapes\\Shape;\nuse Shop\\Util\\Helpers as Tools;\nuse function Shop\\Util\\helper;\n\nfunction local(): int\n{\n    return 4;\n}\n\nfunction run(): int\n{\n    function inner(): int\n    {\n        return 5;\n    }\n    $add = function (int $n): int {\n        return $n + local();\n    };\n    return local() + helper() + Other\\only_here() + \\Shop\\Other\\only_here() + inner() + $add(2) + add(2) + Tools::helper();\n}\n\nfunction measure(Circle $size, Shape $shape, $duck, callable $callback): float\n{\n    $circle = new Circle(1.0);\n    $stack = new \\SplStack();\n    $stack->push(1);\n    return $size->area() + $shape->area() + $duck->area() + $circle->area() + Circle::unit() + $callback() + strtoupper('a');\n}\n",
        ),
        ("other.php", "<?php\nnamespace Shop\\Other;\n\nfunction only_here(): int\n{\n    return 3;\n}\n\nfunction push(): void\n{\n}\n"),
        (
            "shapes.php",
            "<?php\nnamespace Shop\\Shapes;\n\nuse function Shop\\Util\\helper;\n\ninterface Shape\n{\n    public function area(): float;\n}\n\ntrait Describes\n{\n    public function describe(): string\n    {\n        return 'shape ' . $this->area();\n    }\n}\n\nabstract class Base implements Shape\n{\n    use Describes;\n\n    public function __construct(protected string $name)\n    {\n    }\n\n    public function label(): string\n    {\n        return $this->name;\n    }\n}\n\nclass Circle extends Base\n{\n    public function __construct(private float $radius)\n    {\n        parent::__construct('circle');\n    }\n\n    public static function unit(): self\n    {\n        return self::build(1.0) ?? static::build(2.0);\n    }\n\n    private static function build(float $radius): self\n    {\n        return new self($radius);\n    }\n\n    public function area(): float\n    {\n        return $this->scaled(3.14) + helper();\n    }\n\n    public function label(): string\n    {\n        return strtoupper(parent::label());\n    }\n\n    private function scaled(float $factor): float\n    {\n        return $factor;\n    }\n}\n",
        ),
        ("util.php", "<?php\nnamespace Shop\\Util;\n\nfunction helper(): int\n{\n    return 1;\n}\n\nfinal class Helpers\n{\n    public static function helper(): int\n    {\n        return 5;\n    }\n}\n"),
    ];

    #[test]
    fn test_function_calls() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "main.php")[..9],
            [
                "22 run.add>local UniqueCandidate SameFile [main.php#local]",
                "24 run>local UniqueCandidate SameFile [main.php#local]",
                "24 run>helper UniqueCandidate ImportedName [util.php#helper]",
                "24 run>Other::only_here UniqueCandidate QualifiedPath [other.php#only_here]",
                "24 run>\\Shop\\Other::only_here UniqueCandidate QualifiedPath [other.php#only_here]",
                "24 run>inner UniqueCandidate LexicalScope [main.php#run.inner]",
                "24 run>$add UniqueCandidate LexicalScope [main.php#run.add]",
                "24 run>add Unresolved - []",
                "24 run>Tools::helper UniqueCandidate QualifiedPath [util.php#Helpers.helper]",
            ]
        );
    }

    #[test]
    fn test_calls_with_receivers() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "main.php")[9..],
            [
                "29 measure>Circle UniqueCandidate QualifiedPath [shapes.php#Circle.__construct]",
                "30 measure>SplStack External - []",
                "31 measure>$stack.push Unresolved - []",
                "32 measure>$size.area UniqueCandidate ReceiverDeclaredType [shapes.php#Circle.area]",
                "32 measure>$shape.area Ambiguous NameOnly [shapes.php#Circle.area, shapes.php#Shape.area]",
                "32 measure>$duck.area Ambiguous NameOnly [shapes.php#Circle.area, shapes.php#Shape.area]",
                "32 measure>$circle.area UniqueCandidate ReceiverDeclaredType [shapes.php#Circle.area]",
                "32 measure>Circle::unit UniqueCandidate QualifiedPath [shapes.php#Circle.unit]",
                "32 measure>$callback Unresolved - []",
                "32 measure>strtoupper External - []",
            ]
        );
    }

    #[test]
    fn test_calls_in_classes() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "shapes.php"),
            [
                "15 Describes.describe>self.area Ambiguous NameOnly [shapes.php#Circle.area, shapes.php#Shape.area]",
                "37 Circle.__construct>super.__construct UniqueCandidate EnclosingType [shapes.php#Base.__construct]",
                "42 Circle.unit>self.build UniqueCandidate EnclosingType [shapes.php#Circle.build]",
                "42 Circle.unit>self.build UniqueCandidate EnclosingType [shapes.php#Circle.build]",
                "47 Circle.build>self UniqueCandidate QualifiedPath [shapes.php#Circle.__construct]",
                "52 Circle.area>self.scaled UniqueCandidate EnclosingType [shapes.php#Circle.scaled]",
                "52 Circle.area>helper UniqueCandidate ImportedName [util.php#helper]",
                "57 Circle.label>strtoupper External - []",
                "57 Circle.label>super.label UniqueCandidate EnclosingType [shapes.php#Base.label]",
            ]
        );
    }
    const FIELD_SOURCE: &str = r#"<?php

class Item
{
    public function name(): string { return ''; }
    public function getOut(): Item { return $this; }
}

class Node
{
    private Node $parent;
    public ?Item $item = null, $spare = null;
    private array $items = [];
    private $loose;
    private $made;
    private $mixed;

    public function __construct(private Item $lead, Item $plain, protected readonly ?Node $next = null)
    {
        $this->made = new Item();
        $this->mixed = new Item();
        $this->loose = $plain;
    }

    public function reset(): void
    {
        $this->mixed = new Node($this->lead, $this->lead);
    }

    public function run(Node $other): string
    {
        $this->parent->item->name();
        $this->spare->getOut()->name();
        $this->lead->name();
        $this->next->lead->name();
        $other->parent->item->name();
        $this->made->name();
        foreach ($this->items as $each) { $each->name(); }
        $this->items->name();
        $this->loose->name();
        $this->mixed->name();
        $this->missing->name();
        $this->plain->name();
        return '';
    }
}
"#;

    #[test]
    fn test_typed_properties_and_promoted_parameters_are_fields() {
        use crate::index::extract::testing::fields;
        assert_eq!(
            fields(Language::Php, FIELD_SOURCE),
            [
                "Field parent Node 11-11 not_exported",
                "Field item Node 12-12 exported",
                "Field spare Node 12-12 exported",
                "Field items Node 13-13 not_exported",
                "Field lead Node 18-18 not_exported",
                "Field next Node 18-18 not_exported",
                // A property without a declared type gets a field from each
                // assignment to it.
                "Field made Node 20-20 not_exported",
                "Field mixed Node 21-21 not_exported",
                "Field loose Node 22-22 not_exported",
                "Field mixed Node 27-27 not_exported",
            ]
        );
        // A field does not change the key of a method.
        let keys = keys(Language::Php, FIELD_SOURCE);
        assert!(!keys.iter().any(|key| key.contains('~')), "{keys:?}");
    }

    #[test]
    fn test_field_chains_give_the_receiver_type() {
        use crate::index::resolve::testing::rows;
        let found: Vec<String> = rows(&[("node.php", FIELD_SOURCE)], "node.php")
            .into_iter()
            .filter(|row| row.contains("name ") || row.contains(".getOut "))
            .map(|row| row.replace("Node.run>", ""))
            .collect();
        let name = "UniqueCandidate ReceiverDeclaredType [node.php#Item.name]";
        let no_type = "Ambiguous NameOnly [node.php#Item.name]";
        assert_eq!(
            found,
            [
                format!("32 (..).name {name}"),
                format!("33 (..).name {name}"),
                "33 (..).getOut UniqueCandidate ReceiverDeclaredType [node.php#Item.getOut]"
                    .to_string(),
                format!("34 (..).name {name}"),
                format!("35 (..).name {name}"),
                format!("36 (..).name {name}"),
                // The one assignment to `made` is a call of a constructor.
                format!("37 (..).name {name}"),
                // PHP has no declared type for the elements of an array. Thus
                // a loop variable has no type.
                "38 $each.name Unresolved - []".to_string(),
                "39 (..).name Unresolved - []".to_string(),
                // The value of `loose` is not a call of a constructor.
                format!("40 (..).name {no_type}"),
                // Two assignments give `mixed` two different types.
                format!("41 (..).name {no_type}"),
                format!("42 (..).name {no_type}"),
                // A parameter without a visibility keyword is not a property.
                format!("43 (..).name {no_type}"),
            ]
        );
    }
}
