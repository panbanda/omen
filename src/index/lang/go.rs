//! Go symbols.

use std::collections::HashMap;
use std::rc::Rc;

use tree_sitter::Node;

use crate::index::extract::{
    find_descendant, first_line, type_argument_names, Context, DefinitionRule, Draft, LanguageSpec,
    NameRule,
};
use crate::index::model::{Exported, Span, SymbolKind};

use crate::index::model::{ImportBinding, ImportKind};
use crate::index::name_path::NamePath;

const IMPORT_SPEC: &str = "import_spec";
const PACKAGE_CLAUSE: &str = "package_clause";
const BLANK_IDENTIFIER: &str = "blank_identifier";
const DOT: &str = "dot";

use crate::index::calls::{value_range, CallSyntax, LocalName};

const RANGE_CLAUSE: &str = "range_clause";
const RECEIVE_STATEMENT: &str = "receive_statement";
const TYPE_SWITCH_STATEMENT: &str = "type_switch_statement";
const TYPE_CASE: &str = "type_case";
const COMPOSITE_LITERAL: &str = "composite_literal";
const UNARY_EXPRESSION: &str = "unary_expression";

/// The number of the position of each value of an expression list in the memo of the extract.
const POSITIONS_MEMO: u8 = 0;
/// The number of the names of a declaration in the node memo of the extract.
const NAMES_MEMO: u8 = 0;

/// The type of a field declaration. One declaration can have many names, and
/// the type comes after all of them.
const TYPE_MEMO: u8 = 1;

const CALL_SYNTAX: CallSyntax = CallSyntax {
    // `f[T](x)` with one argument has the syntax of a conversion to a
    // generic type. It has no argument list.
    calls: &[
        ("call_expression", "function", "arguments"),
        ("type_conversion_expression", "type", ""),
    ],
    constructions: &[],
    members: &[("selector_expression", "operand", "field")],
    paths: &[],
    names: &[IDENTIFIER],
    self_words: &[],
    super_words: &[],
    locals: &[(VAR_SPEC, "name", "type", "value")],
    parameters: &[
        ("parameter_declaration", "name", "type"),
        ("variadic_parameter_declaration", "name", "type"),
    ],
    return_type_field: "result",
    literals: &[],
};

pub struct Go;

const FUNCTION_LITERAL: &str = "func_literal";
const METHOD_DECLARATION: &str = "method_declaration";
const TYPE_SPEC: &str = "type_spec";
const STRUCT_TYPE: &str = "struct_type";
const INTERFACE_TYPE: &str = "interface_type";
const EXPRESSION_LIST: &str = "expression_list";
const SHORT_VAR_DECLARATION: &str = "short_var_declaration";
const VAR_SPEC: &str = "var_spec";
const IDENTIFIER: &str = "identifier";
const TYPE_IDENTIFIER: &str = "type_identifier";
const FIELD_IDENTIFIER: &str = "field_identifier";
const FIELD_DECLARATION: &str = "field_declaration";
const QUALIFIED_TYPE: &str = "qualified_type";
const GENERIC_TYPE: &str = "generic_type";
const TYPE_ELEMENT: &str = "type_elem";

const DEFINITIONS: &[DefinitionRule] = &[
    DefinitionRule::new(
        "function_declaration",
        SymbolKind::Function,
        NameRule::Field("name"),
    ),
    DefinitionRule::new(
        METHOD_DECLARATION,
        SymbolKind::Method,
        NameRule::Field("name"),
    ),
    DefinitionRule::new("method_elem", SymbolKind::Method, NameRule::Field("name")),
    DefinitionRule::new(TYPE_SPEC, SymbolKind::TypeAlias, NameRule::Field("name")),
    DefinitionRule::new("type_alias", SymbolKind::TypeAlias, NameRule::Field("name")),
    DefinitionRule::new(FUNCTION_LITERAL, SymbolKind::Function, NameRule::Hook),
    // A field declaration defines its first name. An embedded field has the
    // name of its type. Each other name of the declaration is a definition of
    // its own.
    DefinitionRule::new(FIELD_DECLARATION, SymbolKind::Field, NameRule::Hook),
    DefinitionRule::new(FIELD_IDENTIFIER, SymbolKind::Field, NameRule::Hook),
];

impl LanguageSpec for Go {
    fn value_syntax(&self) -> crate::index::calls::ValueSyntax {
        super::values::GO
    }

    fn call_hook_kinds(&self) -> Vec<&'static str> {
        vec![
            COMPOSITE_LITERAL,
            UNARY_EXPRESSION,
            RANGE_CLAUSE,
            RECEIVE_STATEMENT,
            TYPE_SWITCH_STATEMENT,
            TYPE_CASE,
        ]
    }

    fn lambda_kinds(&self) -> &'static [&'static str] {
        &[FUNCTION_LITERAL]
    }

    fn block_kinds(&self) -> Vec<&'static str> {
        vec!["block"]
    }

    fn call_syntax(&self) -> CallSyntax {
        CALL_SYNTAX
    }

    fn local_kinds(&self) -> Vec<&'static str> {
        let mut kinds = self.call_syntax().local_kinds();
        kinds.extend([
            SHORT_VAR_DECLARATION,
            RANGE_CLAUSE,
            RECEIVE_STATEMENT,
            TYPE_SWITCH_STATEMENT,
        ]);
        kinds
    }

    /// `a, b := x, y` binds each name on the left to the value at the same position.
    fn locals(&self, node: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<LocalName>) {
        let field = |name| node.child_by_field_name(name);
        match node.kind() {
            RANGE_CLAUSE => {
                // `for _, element := range values` binds the second name to an
                // element. A slice has no methods, thus the type of the values
                // without `[]` is the type of the element. The first name is a
                // key, and it has no value here.
                let names = field("left").map(list_items).unwrap_or_default();
                let visible = context
                    .ancestors
                    .last()
                    .and_then(|statement| statement.child_by_field_name("body"))
                    .map(|body| body.byte_range());
                for (position, name) in names.iter().enumerate() {
                    if name.kind() != IDENTIFIER {
                        continue;
                    }
                    let values = field("right").filter(|_| position == 1);
                    out.push(LocalName {
                        value: values.map(value_range),
                        element: true,
                        visible: visible.clone(),
                        ..LocalName::untyped(context.text(*name))
                    });
                }
                return;
            }
            RECEIVE_STATEMENT => {
                // `case value := <-channel:`
                let visible = context.ancestors.last().map(|case| case.byte_range());
                let names = field("left").map(list_items).unwrap_or_default();
                for name in names.iter().filter(|name| name.kind() == IDENTIFIER) {
                    out.push(LocalName {
                        visible: visible.clone(),
                        ..LocalName::untyped(context.text(*name))
                    });
                }
                return;
            }
            TYPE_SWITCH_STATEMENT => {
                // `switch name := value.(type)` gives the name the type of the
                // case. With more types, the name has the type of the value.
                let name = field("alias").map(list_items).unwrap_or_default();
                let [name] = name.as_slice() else {
                    return;
                };
                let mut cursor = node.walk();
                for case in node.named_children(&mut cursor) {
                    if ![TYPE_CASE, "default_case"].contains(&case.kind()) {
                        continue;
                    }
                    let mut cursor = case.walk();
                    let types: Vec<Node<'_>> = case
                        .children_by_field_name("type", &mut cursor)
                        .filter(|child| child.is_named())
                        .collect();
                    let own = match types.as_slice() {
                        [only] => Some(context.text(*only)).filter(|text| text != "nil"),
                        _ => None,
                    };
                    out.push(LocalName {
                        value: field("value").filter(|_| own.is_none()).map(value_range),
                        type_name: own,
                        visible: Some(case.byte_range()),
                        ..LocalName::untyped(context.text(*name))
                    });
                }
                return;
            }
            _ => {}
        }
        if node.kind() != SHORT_VAR_DECLARATION {
            let first = out.len();
            self.call_syntax().locals(node, context, out);
            // `name ...Type` is a slice of the type.
            if node.kind() == "variadic_parameter_declaration" {
                for local in &mut out[first..] {
                    local.type_name = local.type_name.take().map(|name| format!("...{name}"));
                }
            }
            if node.kind() == VAR_SPEC {
                if let Some(values) = node.child_by_field_name("value") {
                    var_values(node, values, context, &mut out[first..]);
                }
            }
            return;
        }
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        // A name of the first statement of `if`, `switch`, or `for` is visible
        // in that statement. The parent of the declaration in `for` is a clause.
        let mut around = context.ancestors.iter().rev();
        let statement = around.next().and_then(|parent| match parent.kind() {
            "if_statement" | "expression_switch_statement" | TYPE_SWITCH_STATEMENT => Some(parent),
            "for_clause" => around.next(),
            _ => None,
        });
        let visible = statement.map(|statement| node.end_byte()..statement.end_byte());
        let names = list_items(left);
        let values = list_items(right);
        let paired = names.len() == values.len();
        // `a, b := f()` gives each name one result of the call.
        let call = (!paired && values.len() == 1).then(|| values[0]);
        for (position, name) in names.into_iter().enumerate() {
            if name.kind() != IDENTIFIER {
                continue;
            }
            let value = paired.then(|| values[position]);
            // The second name of `a, ok := value.(Type)` is not of the type.
            let cast = value.or(call).filter(|_| position == 0 || paired);
            let local = LocalName {
                type_name: value.and_then(|value| literal_type(value, context)),
                value: value.or(call).map(value_range),
                result_index: call.map(|_| position),
                visible: visible.clone(),
                ..LocalName::untyped(context.text(name))
            };
            out.push(local.with_cast(cast, context));
        }
    }

    fn import_kinds(&self) -> Vec<&'static str> {
        vec![IMPORT_SPEC]
    }

    fn module_kinds(&self) -> Vec<&'static str> {
        vec![PACKAGE_CLAUSE]
    }

    /// The name in the package clause. A caller uses this name, which can be
    /// different from the last segment of the import path.
    fn module_name(&self, node: Node<'_>, context: &Context<'_, '_>) -> Option<String> {
        node.named_child(0).map(|name| context.text(name))
    }

    fn import_hook_kinds(&self) -> Vec<&'static str> {
        vec![BLANK_IDENTIFIER, DOT]
    }

    /// One binding for each import specification. The path has no quotation marks.
    fn imports(&self, node: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<ImportBinding>) {
        let Some(path) = node.child_by_field_name("path") else {
            return;
        };
        let path = context.text(path);
        let path = path.trim_matches(|quote| quote == '"' || quote == '`');
        let package = path.rsplit('/').next().unwrap_or(path).to_string();
        let name = node.child_by_field_name("name");
        let (kind, imported, local) = match name.map(|name| name.kind()) {
            Some(BLANK_IDENTIFIER) => (ImportKind::Load, None, None),
            Some(DOT) => (ImportKind::Wildcard, None, None),
            Some(_) => (
                ImportKind::Module,
                Some(package),
                name.map(|name| context.text(name)),
            ),
            None => (ImportKind::Module, Some(package.clone()), Some(package)),
        };
        out.push(context.import(node, path, kind, imported, local));
    }

    fn definitions(&self) -> Vec<DefinitionRule> {
        DEFINITIONS.to_vec()
    }

    fn hook_kinds(&self) -> Vec<&'static str> {
        vec![
            STRUCT_TYPE,
            INTERFACE_TYPE,
            EXPRESSION_LIST,
            SHORT_VAR_DECLARATION,
            VAR_SPEC,
            IDENTIFIER,
            TYPE_IDENTIFIER,
            FIELD_DECLARATION,
            QUALIFIED_TYPE,
            GENERIC_TYPE,
            TYPE_ELEMENT,
        ]
    }

    fn comment_kinds(&self) -> &'static [&'static str] {
        &["comment"]
    }

    /// A function literal has a name only when a declaration binds it to one variable.
    fn name_node<'tree>(
        &self,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Option<Node<'tree>> {
        if node.kind() == FIELD_DECLARATION {
            return node
                .child_by_field_name("name")
                .or_else(|| embedded_type_name(node));
        }
        if node.kind() == FIELD_IDENTIFIER {
            let declaration = context
                .parent(node)
                .filter(|parent| parent.kind() == FIELD_DECLARATION)?;
            let first = declaration.child_by_field_name("name");
            return (first != Some(node)).then_some(node);
        }
        let values = context
            .parent(node)
            .filter(|list| list.kind() == EXPRESSION_LIST)?;
        let position = *value_positions(values, context).get(&node.id())?;
        let name = *declared_names(values, context)?.get(position)?;
        (name.kind() == IDENTIFIER && context.text(name) != "_").then_some(name)
    }

    /// The names in the receiver `(m *Map[K, T])`.
    fn owner_parameters<'tree>(
        &self,
        draft: &Draft<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Vec<String> {
        draft
            .node
            .child_by_field_name("receiver")
            .and_then(|receiver| find_descendant(receiver, &["type_arguments"]))
            .map(|arguments| type_argument_names(arguments, context))
            .unwrap_or_default()
    }

    fn refine<'tree>(&self, draft: &mut Draft<'tree>, context: &Context<'_, 'tree>) -> bool {
        match draft.node.kind() {
            FIELD_IDENTIFIER => {
                let declaration = context.parent(draft.node);
                let Some(declaration) = declaration else {
                    return true;
                };
                draft.span = Span::between(&draft.node, &declaration);
                let types = context.memoized_nodes((declaration.id(), TYPE_MEMO), || {
                    let declared = declaration.child_by_field_name("type");
                    declared.into_iter().collect()
                });
                if let Some(declared) = types.first() {
                    draft.return_type = Some(context.text(*declared));
                    // The names between this name and the type are not a part of the field.
                    let end = declaration.end_byte();
                    let rest = first_line(&context.source[declared.start_byte()..end]);
                    draft.signature = Some(format!("{} {}", draft.name, rest.trim_end()));
                }
            }
            METHOD_DECLARATION => {
                let receiver = draft
                    .node
                    .child_by_field_name("receiver")
                    .and_then(|receiver| find_descendant(receiver, &[TYPE_IDENTIFIER]))
                    .map(|name| context.text(name));
                if let Some(receiver) = receiver {
                    draft.container = Some(receiver.clone());
                    draft.container_path = NamePath::default().child(&receiver);
                    draft.receiver_type = Some(receiver);
                }
            }
            TYPE_SPEC => {
                let definition = draft.node.child_by_field_name("type");
                match definition.map(|definition| definition.kind()) {
                    Some(STRUCT_TYPE) => {
                        draft.kind = SymbolKind::Struct;
                        // The methods of an embedded field are methods of the struct.
                        draft.supertypes = definition
                            .and_then(|structure| structure.named_child(0))
                            .map(|fields| embedded_types(fields, context))
                            .unwrap_or_default();
                    }
                    Some(INTERFACE_TYPE) => {
                        draft.kind = SymbolKind::Interface;
                        // The methods of an embedded interface are methods of the interface.
                        draft.supertypes = definition
                            .map(|interface| embedded_interfaces(interface, context))
                            .unwrap_or_default();
                    }
                    // The type that a name is based on, for example a slice. A
                    // defined type has its own methods.
                    _ => {
                        draft.return_type = definition.map(|aliased| context.text(aliased));
                        draft.defined_type = true;
                    }
                }
            }
            // A span from the name would contain the other names of the declaration, and the
            // literals before this one.
            FUNCTION_LITERAL => {
                let alone = context
                    .parent(draft.node)
                    .filter(|values| values.kind() == EXPRESSION_LIST)
                    .and_then(|values| declared_names(values, context))
                    .is_some_and(|names| names.len() > 1);
                if !alone {
                    draft.span = Span::between(&draft.name_node, &draft.node);
                }
            }
            _ => {}
        }
        true
    }

    /// Go exports a package-level name that starts with an upper-case letter.
    fn exported<'tree>(&self, draft: &Draft<'tree>, context: &Context<'_, 'tree>) -> Exported {
        let upper_case = draft.name.chars().next().is_some_and(char::is_uppercase);
        if upper_case && !context.in_function() {
            Exported::Exported
        } else {
            Exported::NotExported
        }
    }
}

/// The named children of a list of names or values. A comment in the list is not an item:
/// tree-sitter gives it as an extra named child, which would move each later position.
fn list_items(list: Node<'_>) -> Vec<Node<'_>> {
    list.named_children(&mut list.walk())
        .filter(|item| !item.is_extra())
        .collect()
}

/// The names of the declaration whose values are the expression list `values`, in order.
fn declared_names<'tree>(
    values: Node<'tree>,
    context: &Context<'_, 'tree>,
) -> Option<Rc<[Node<'tree>]>> {
    let declaration = context.parent(values)?;
    match declaration.kind() {
        SHORT_VAR_DECLARATION => {
            let left = declaration.child_by_field_name("left")?;
            Some(context.memoized_nodes((left.id(), NAMES_MEMO), || list_items(left)))
        }
        VAR_SPEC => Some(context.memoized_nodes((declaration.id(), NAMES_MEMO), || {
            declaration
                .children_by_field_name("name", &mut declaration.walk())
                .collect()
        })),
        _ => None,
    }
}

/// The position of each value of the expression list `values`, by the ID of the value. A
/// search of the values for each value would take time that grows with the square of the
/// number of values.
fn value_positions(values: Node<'_>, context: &Context<'_, '_>) -> Rc<HashMap<usize, usize>> {
    let key = (values.id(), POSITIONS_MEMO);
    if let Some(found) = context.memo.borrow().get(&key) {
        if let Ok(found) = Rc::clone(found).downcast::<HashMap<usize, usize>>() {
            return found;
        }
    }
    let positions: Rc<HashMap<usize, usize>> = Rc::new(
        list_items(values)
            .into_iter()
            .enumerate()
            .map(|(position, value)| (value.id(), position))
            .collect(),
    );
    context.memo.borrow_mut().insert(key, positions.clone());
    positions
}

/// Gives each name of a `var` specification the value at its position, as a
/// short declaration does. `var a, b = f()` gives each name one result of the
/// call. `locals` has the names that are identifiers, in the order of the source.
fn var_values(
    specification: Node<'_>,
    values: Node<'_>,
    context: &Context<'_, '_>,
    locals: &mut [LocalName],
) {
    let mut cursor = specification.walk();
    let names: Vec<Node<'_>> = specification
        .children_by_field_name("name", &mut cursor)
        .collect();
    let values = list_items(values);
    let paired = names.len() == values.len();
    // `var a, b = f()` gives each name one result of the call.
    let call = (!paired && values.len() == 1).then(|| values[0]);
    let positions = names
        .iter()
        .enumerate()
        .filter(|(_, name)| name.kind() == IDENTIFIER)
        .map(|(position, _)| position);
    for (local, position) in locals.iter_mut().zip(positions) {
        let value = paired.then(|| values[position]);
        local.value = value.or(call).map(value_range);
        local.result_index = call.map(|_| position);
        // `var name = Type{...}` has the type of the literal.
        if let Some(literal) = value.and_then(|value| literal_type(value, context)) {
            local.type_name.get_or_insert(literal);
        }
    }
}

/// The type name of an embedded field, as `Base` in `*web.Base` and in
/// `Base[T]`. A field with a name gives `None`.
fn embedded_type_name(field: Node<'_>) -> Option<Node<'_>> {
    if field.child_by_field_name("name").is_some() {
        return None;
    }
    let mut declared = field.child_by_field_name("type")?;
    if declared.kind() == GENERIC_TYPE {
        declared = declared.child_by_field_name("type")?;
    }
    match declared.kind() {
        TYPE_IDENTIFIER => Some(declared),
        QUALIFIED_TYPE => declared.child_by_field_name("name"),
        _ => None,
    }
}

/// The types of the embedded fields of a field list, as the source has them
/// without `*`.
fn embedded_types(fields: Node<'_>, context: &Context<'_, '_>) -> Vec<String> {
    let mut cursor = fields.walk();
    let found: Vec<String> = fields
        .named_children(&mut cursor)
        .filter(|field| field.kind() == FIELD_DECLARATION)
        .filter(|field| embedded_type_name(*field).is_some())
        .filter_map(|field| field.child_by_field_name("type"))
        .map(|declared| context.text(declared))
        .collect();
    found
}

/// The interfaces that an interface embeds, as `io.Reader` in
/// `interface { io.Reader; Close() error }`. A union or an approximation of
/// types, as `~int | string`, is a constraint and not an interface.
fn embedded_interfaces(interface: Node<'_>, context: &Context<'_, '_>) -> Vec<String> {
    let mut cursor = interface.walk();
    let found: Vec<String> = interface
        .named_children(&mut cursor)
        .filter(|element| element.kind() == TYPE_ELEMENT && element.named_child_count() == 1)
        .filter_map(|element| element.named_child(0))
        .filter(|embedded| {
            [TYPE_IDENTIFIER, QUALIFIED_TYPE, GENERIC_TYPE].contains(&embedded.kind())
        })
        .map(|embedded| context.text(embedded))
        .collect();
    found
}

/// The type that a composite literal names: `Type{...}` or `&Type{...}`.
fn literal_type(value: Node<'_>, context: &Context<'_, '_>) -> Option<String> {
    let literal = match value.kind() {
        UNARY_EXPRESSION => value.child_by_field_name("operand")?,
        _ => value,
    };
    (literal.kind() == COMPOSITE_LITERAL)
        .then(|| literal.child_by_field_name("type"))
        .flatten()
        .map(|type_name| context.text(type_name))
}

#[cfg(test)]
mod tests {
    use crate::core::Language;
    use crate::index::extract::testing::{keys, rows, symbols};

    #[test]
    fn test_functions_and_visibility() {
        let source = "package a\n\nfunc Public() {}\n\nfunc private() int {\n\treturn 1\n}\n";
        assert_eq!(
            rows(Language::Go, source),
            [
                "Function Public - 3-3 exported",
                "Function private - 5-7 not_exported",
            ]
        );
    }

    #[test]
    fn test_types() {
        let source = "package a\n\ntype Shape interface {\n\tArea() float64\n\tname() string\n}\n\ntype Circle struct {\n\tRadius float64\n}\n\ntype Scale = float64\n\ntype celsius float64\n\ntype (\n\tA struct{}\n\tb interface{}\n)\n";
        assert_eq!(
            rows(Language::Go, source),
            [
                "Interface Shape - 3-6 exported",
                "Method Area Shape 4-4 exported",
                "Method name Shape 5-5 not_exported",
                "Struct Circle - 8-10 exported",
                "TypeAlias Scale - 12-12 exported",
                "TypeAlias celsius - 14-14 not_exported",
                "Struct A - 17-17 exported",
                "Interface b - 18-18 not_exported",
            ]
        );
    }

    #[test]
    fn test_receiver_methods() {
        let source = "package a\n\nfunc (c *Circle) Area() float64 {\n\treturn 1\n}\n\nfunc (s Square) side() float64 { return 1 }\n\nfunc (l *List[T]) Push(v T) {}\n";
        assert_eq!(
            rows(Language::Go, source),
            [
                "Method Area Circle 3-5 exported",
                "Method side Square 7-7 not_exported",
                "Method Push List 9-9 exported",
            ]
        );
        let receivers: Vec<Option<String>> = symbols(Language::Go, source)
            .into_iter()
            .map(|symbol| symbol.receiver_type)
            .collect();
        assert_eq!(
            receivers,
            [
                Some("Circle".to_string()),
                Some("Square".to_string()),
                Some("List".to_string())
            ]
        );
        assert_eq!(
            keys(Language::Go, source),
            ["file#Circle.Area", "file#Square.side", "file#List.Push"]
        );
    }

    #[test]
    fn test_bound_function_literals() {
        let source = "package a\n\nfunc run() {\n\tadd := func(n int) int { return n + 1 }\n\tvar sub = func(n int) int {\n\t\treturn n - 1\n\t}\n\tuse(func() {})\n\tOne, two := func() {}, func() {}\n}\n\nvar Handler = func() {}\n";
        assert_eq!(
            rows(Language::Go, source),
            [
                "Function run - 3-10 not_exported",
                "Function add run 4-4 not_exported",
                "Function sub run 5-7 not_exported",
                "Function One run 9-9 not_exported",
                "Function two run 9-9 not_exported",
                "Function Handler - 12-12 exported",
            ]
        );
    }

    /// The names and signatures of the function literals of `source`.
    fn literal_names(source: &str) -> Vec<(String, String)> {
        symbols(Language::Go, source)
            .into_iter()
            .filter(|symbol| symbol.name != "run")
            .map(|symbol| (symbol.name, symbol.signature))
            .collect()
    }

    /// A comment in a list is not a value: tree-sitter gives it as an extra child.
    #[test]
    fn test_comment_in_the_values_does_not_move_a_literal_to_a_different_name() {
        let pairs = |source| -> Vec<(String, String)> { literal_names(source) };
        let expected = [
            ("f".to_string(), "func()".to_string()),
            ("g".to_string(), "func(x int)".to_string()),
        ];
        assert_eq!(
            pairs(
                "package a\n\nfunc run() {\n\tf, g, h := func() {}, /* c */ func(x int) {}, 0\n}\n"
            ),
            expected
        );
        assert_eq!(
            pairs("package a\n\nfunc run() {\n\tvar f, g, h = func() {}, /* c */ func(x int) {}, 0\n}\n"),
            expected
        );
    }

    #[test]
    fn test_comment_in_the_names_does_not_move_a_literal_to_a_different_name() {
        assert_eq!(
            literal_names(
                "package a\n\nfunc run() {\n\tf, /* c */ g := func() {}, func(x int) {}\n}\n"
            ),
            [
                ("f".to_string(), "func()".to_string()),
                ("g".to_string(), "func(x int)".to_string()),
            ]
        );
    }

    /// Each local of the declaration has the type of the literal at its position.
    #[test]
    fn test_comment_in_a_declaration_does_not_move_the_value_of_a_local() {
        use crate::index::resolve::testing::rows;
        let declarations = [
            "first, second := Item{}, /* c */ Cart{}",
            "first, /* c */ second := Item{}, Cart{}",
            "var first, second = Item{}, /* c */ Cart{}",
        ];
        for declaration in declarations {
            let source = format!(
                "package shop\n\ntype Item struct{{}}\n\nfunc (i Item) Name() {{}}\n\ntype Cart struct{{}}\n\nfunc (c Cart) Root() {{}}\n\nfunc run() {{\n\t{declaration}\n\tfirst.Name()\n\tsecond.Root()\n}}\n"
            );
            assert_eq!(
                rows(&[("a.go", source.as_str())], "a.go"),
                [
                    "13 run>first.Name UniqueCandidate ReceiverDeclaredType [a.go#Item.Name]",
                    "14 run>second.Root UniqueCandidate ReceiverDeclaredType [a.go#Cart.Root]",
                ],
                "{declaration}"
            );
        }
    }

    #[test]
    fn test_comment_in_a_range_clause_does_not_move_the_element() {
        use crate::index::resolve::testing::rows;
        let source = "package shop\n\ntype Item struct{}\n\nfunc (i *Item) Name() {}\n\nfunc run(items []*Item) {\n\tfor _, /* c */ item := range items {\n\t\titem.Name()\n\t}\n}\n";
        assert_eq!(
            rows(&[("a.go", source)], "a.go"),
            ["9 run>item.Name UniqueCandidate ReceiverDeclaredType [a.go#Item.Name]"]
        );
    }

    #[test]
    fn test_function_literal_in_method_has_method_as_container() {
        let source =
            "package a\n\nfunc (c *Circle) Area() {\n\thelper := func() {}\n\thelper()\n}\n";
        assert_eq!(
            rows(Language::Go, source),
            [
                "Method Area Circle 3-6 exported",
                "Function helper Area 4-4 not_exported",
            ]
        );
        assert_eq!(
            keys(Language::Go, source),
            ["file#Circle.Area", "file#Circle.Area.helper"]
        );
    }

    #[test]
    fn test_duplicate_descriptors_get_an_ordinal() {
        let source = "package a\n\nfunc init() {}\n\nfunc init() {}\n";
        assert_eq!(keys(Language::Go, source), ["file#init", "file#init~2"]);
    }

    #[test]
    fn test_signature_and_doc() {
        let source = "package a\n\n// Area gives the area.\n// It is exact.\nfunc Area(r float64) float64 {\n\treturn r\n}\n";
        let symbols = symbols(Language::Go, source);
        assert_eq!(symbols[0].signature, "func Area(r float64) float64");
        assert_eq!(
            symbols[0].doc.as_deref(),
            Some("// Area gives the area.\n// It is exact.")
        );
        assert_eq!(symbols[0].name_range.start_column, 5);
        assert!(symbols[0].body_range.is_some());
        assert_eq!(symbols[0].scip_symbol, None);
    }

    #[test]
    fn test_imports() {
        use crate::index::imports::testing::rows;
        let files = [
            ("go.mod", "module example.com/shop\n\ngo 1.21\n"),
            (
                "main.go",
                "package main\n\nimport \"math\"\n\nimport (\n\t_ \"embed\"\n\t. \"example.com/shop/other\"\n\t\"example.com/shop/shapes\"\n\ttools \"example.com/shop/util\"\n\t\"example.com/shop/missing\"\n\t\"example.com/shop\"\n)\n",
            ),
            ("other/other.go", "package other\n"),
            ("shapes/shapes.go", "package shapes\n"),
            ("shapes/more.go", "package shapes\n"),
            ("util/util.go", "package util\n"),
            ("util/deep/deep.go", "package deep\n"),
        ];
        assert_eq!(
            rows(&files, "main.go"),
            [
                "3 Module math math->math external",
                "6 Load embed -->- external",
                "7 Wildcard example.com/shop/other -->- other/other.go",
                "8 Module example.com/shop/shapes shapes->shapes package(shapes/more.go,shapes/shapes.go)",
                "9 Module example.com/shop/util util->tools util/util.go",
                "10 Module example.com/shop/missing missing->missing unresolved",
                "11 Module example.com/shop shop->shop main.go",
            ]
        );
    }

    /// A `_test.go` file is not a part of the package that an import gives.
    /// Only the external tests of the same directory see the test files of the
    /// package, as `export_test.go`.
    #[test]
    fn test_import_does_not_give_the_test_files_of_the_package() {
        use crate::index::imports::testing::rows;
        let files = [
            ("go.mod", "module example.com/shop\n"),
            ("a/a.go", "package a\n"),
            (
                "a/a_test.go",
                "package a\n\nimport \"example.com/shop/b\"\n",
            ),
            ("a/export_test.go", "package a\n"),
            (
                "a/external_test.go",
                "package a_test\n\nimport \"example.com/shop/a\"\n",
            ),
            ("a/other_test.go", "package a_test\n"),
            ("b/b.go", "package b\n\nimport \"example.com/shop/a\"\n"),
            (
                "b/b_test.go",
                "package b\n\nimport \"example.com/shop/a\"\n",
            ),
        ];
        assert_eq!(
            rows(&files, "b/b.go"),
            ["3 Module example.com/shop/a a->a a/a.go"]
        );
        assert_eq!(
            rows(&files, "b/b_test.go"),
            ["3 Module example.com/shop/a a->a a/a.go"]
        );
        assert_eq!(
            rows(&files, "a/external_test.go"),
            ["3 Module example.com/shop/a a->a package(a/a.go,a/a_test.go,a/export_test.go)"]
        );
    }

    #[test]
    fn test_import_without_a_go_mod_file_is_unresolved() {
        use crate::index::imports::testing::rows;
        let files = [("main.go", "package main\n\nimport \"a/b\"\n")];
        assert_eq!(rows(&files, "main.go"), ["3 Module a/b b->b unresolved"]);
    }

    #[test]
    fn test_two_modules_with_one_module_path_are_ambiguous() {
        use crate::index::imports::testing::rows;
        let files = [
            ("app/go.mod", "module example.com/app\n"),
            (
                "app/main.go",
                "package main\n\nimport (\n\t\"example.com/lib/pkg\"\n\t\"example.com/solo/x\"\n\t\"example.com/app/inner\"\n)\n",
            ),
            ("app/inner/a.go", "package inner\n"),
            ("app/inner/b.go", "package inner\n"),
            ("one/go.mod", "module example.com/lib\n"),
            ("one/pkg/a.go", "package pkg\n"),
            ("two/go.mod", "module example.com/lib\n"),
            ("two/pkg/b.go", "package pkg\n"),
            ("third/go.mod", "module example.com/solo\n"),
            ("third/x/x.go", "package x\n"),
        ];
        assert_eq!(
            rows(&files, "app/main.go"),
            [
                "4 Module example.com/lib/pkg pkg->pkg ambiguous(one/pkg/a.go,two/pkg/b.go)",
                "5 Module example.com/solo/x x->x third/x/x.go",
                "6 Module example.com/app/inner inner->inner package(app/inner/a.go,app/inner/b.go)",
            ]
        );
    }

    const CALL_FILES: &[(&str, &str)] = &[
        ("go.mod", "module example.com/shop\n"),
        (
            "main.go",
            "package main\n\nimport (\n\t\"strings\"\n\n\t. \"example.com/shop/other\"\n\t\"example.com/shop/shapes\"\n\ttools \"example.com/shop/util\"\n)\n\nfunc local() int { return 4 }\n\nfunc run() int {\n\ttotal := local() + tools.Helper() + OnlyHere()\n\tcircle := shapes.NewCircle(1)\n\t_ = circle.Area()\n\tnumbers := apply(func(n int) int { return local() })\n\tadd := func(n int) int { return n + 1 }\n\treturn total + add(len(numbers))\n}\n\nfunc apply(f func(int) int) int {\n\treturn f(1)\n}\n\nfunc measure(size shapes.Square, shape shapes.Shape) float64 {\n\treturn size.Area() + shape.Area()\n}\n\nfunc shadow() int {\n\tHelper := func() int { return 9 }\n\treturn Helper()\n}\n\nfunc external(unknown Thing) string {\n\tvar b strings.Builder\n\tb.WriteString(\"x\")\n\tunknown.Area()\n\treturn strings.ToUpper(b.String()) + tools.Missing()\n}\n",
        ),
        (
            "other/other.go",
            "package other\n\nfunc Helper() int { return 2 }\n\nfunc OnlyHere() int { return 3 }\n\nfunc WriteString() {}\n",
        ),
        (
            "shapes/shapes.go",
            "package shapes\n\ntype Shape interface {\n\tArea() float64\n}\n\ntype Circle struct{}\n\ntype Square struct{}\n\nfunc NewCircle(radius float64) *Circle {\n\treturn &Circle{}\n}\n\nfunc (c *Circle) Area() float64 {\n\treturn c.scaled(1) + hidden()\n}\n\nfunc (c *Circle) scaled(factor float64) float64 {\n\treturn factor\n}\n\nfunc (s Square) Area() float64 {\n\treturn 1\n}\n",
        ),
        ("shapes/more.go", "package shapes\n\nfunc hidden() float64 { return 7 }\n"),
        ("util/util.go", "package util\n\nfunc Helper() int { return 1 }\n"),
        ("tools.py", "def local():\n    pass\n"),
    ];

    #[test]
    fn test_calls_with_names_and_imports() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "main.go")[..9],
            [
                "14 run>local UniqueCandidate SameFile [main.go#local]",
                "14 run>tools.Helper UniqueCandidate ImportedModule [util/util.go#Helper]",
                "14 run>OnlyHere UniqueCandidate ImportedModule [other/other.go#OnlyHere]",
                "15 run>shapes.NewCircle UniqueCandidate ImportedModule [shapes/shapes.go#NewCircle]",
                "16 run>circle.Area UniqueCandidate ReceiverDeclaredType [shapes/shapes.go#Circle.Area]",
                "17 run>apply UniqueCandidate SameFile [main.go#apply]",
                "17 run>local UniqueCandidate SameFile [main.go#local]",
                "19 run>add UniqueCandidate LexicalScope [main.go#run.add]",
                "19 run>len External - []",
            ]
        );
    }

    #[test]
    fn test_calls_that_do_not_give_an_edge() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "main.go")[9..],
            [
                "23 apply>f Unresolved - []",
                "27 measure>size.Area UniqueCandidate ReceiverDeclaredType [shapes/shapes.go#Square.Area]",
                "27 measure>shape.Area Ambiguous Implementation [shapes/shapes.go#Circle.Area, shapes/shapes.go#Shape.Area, shapes/shapes.go#Square.Area]",
                "32 shadow>Helper UniqueCandidate LexicalScope [main.go#shadow.Helper]",
                "37 external>b.WriteString External - []",
                "38 external>unknown.Area Unresolved - []",
                "39 external>strings.ToUpper External - []",
                "39 external>b.String External - []",
                "39 external>tools.Missing Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_calls_in_methods() {
        use crate::index::resolve::testing::rows;
        assert_eq!(
            rows(CALL_FILES, "shapes/shapes.go"),
            [
                "16 Circle.Area>c.scaled UniqueCandidate ReceiverDeclaredType [shapes/shapes.go#Circle.scaled]",
                "16 Circle.Area>hidden UniqueCandidate SamePackage [shapes/more.go#hidden]",
            ]
        );
    }

    #[test]
    fn test_call_in_a_function_literal_without_a_name_is_via_closure() {
        use crate::index::imports::testing::index;
        let files = [(
            "main.go",
            "package main\n\nfunc local() int { return 4 }\n\nfunc run() int {\n\tdirect := local()\n\tapply(func() int { return local() })\n\tnamed := func() int { return local() }\n\treturn direct + named()\n}\n",
        )];
        let facts = index(&files);
        let flags: Vec<(u32, &str, Option<&str>, bool)> = facts[0]
            .references
            .iter()
            .map(|reference| {
                (
                    reference.name_range.start_line,
                    reference.name.as_str(),
                    reference.enclosing.as_deref(),
                    reference.via_closure,
                )
            })
            .collect();
        assert_eq!(
            flags,
            [
                (6, "local", Some("main.go#run"), false),
                (7, "apply", Some("main.go#run"), false),
                (7, "local", Some("main.go#run"), true),
                (8, "local", Some("main.go#run.named"), false),
                (9, "named", Some("main.go#run"), false),
            ]
        );
    }

    #[test]
    fn test_receiver_types_from_composite_literals_and_call_results() {
        use crate::index::resolve::testing::rows;
        let files = [(
            "main.go",
            "package main\n\ntype FlagSet struct{}\n\nfunc (f *FlagSet) Lookup(name string) int { return 1 }\n\ntype Command struct{}\n\nfunc (c *Command) AddCommand(child *Command) {}\n\nfunc (c *Command) Flags() *FlagSet { return &FlagSet{} }\n\nfunc (c *Command) Root() *Command { return c }\n\nfunc run(unknown Other) {\n\troot := &Command{}\n\tchild := Command{}\n\troot.AddCommand(&child)\n\tchild.Flags().Lookup(\"x\")\n\troot.Root().Root().Flags()\n\tunknown.Make().Flags()\n}\n",
        )];
        assert_eq!(
            rows(&files, "main.go"),
            [
                "18 run>root.AddCommand UniqueCandidate ReceiverDeclaredType [main.go#Command.AddCommand]",
                "19 run>(..).Lookup UniqueCandidate ReceiverDeclaredType [main.go#FlagSet.Lookup]",
                "19 run>child.Flags UniqueCandidate ReceiverDeclaredType [main.go#Command.Flags]",
                "20 run>(..).Flags UniqueCandidate ReceiverDeclaredType [main.go#Command.Flags]",
                "20 run>(..).Root UniqueCandidate ReceiverDeclaredType [main.go#Command.Root]",
                "20 run>root.Root UniqueCandidate ReceiverDeclaredType [main.go#Command.Root]",
                "21 run>(..).Flags Ambiguous NameOnly [main.go#Command.Flags]",
                "21 run>unknown.Make Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_receiver_types_from_a_range_and_a_package_variable() {
        use crate::index::resolve::testing::rows;
        let files = [(
            "main.go",
            "package main\n\ntype Command struct{}\n\nfunc (c *Command) Name() string { return \"\" }\n\nfunc (c *Command) Commands() []*Command { return nil }\n\nvar rootCmd = &Command{}\n\nfunc run(list []*Command) {\n\tfor _, child := range rootCmd.Commands() {\n\t\tchild.Name()\n\t}\n\tfor index := range rootCmd.Commands() {\n\t\tindex.Name()\n\t}\n\tfor _, given := range list {\n\t\tgiven.Name()\n\t}\n}\n",
        )];
        assert_eq!(
            rows(&files, "main.go"),
            [
                "12 run>rootCmd.Commands UniqueCandidate ReceiverDeclaredType [main.go#Command.Commands]",
                "13 run>child.Name UniqueCandidate ReceiverDeclaredType [main.go#Command.Name]",
                "15 run>rootCmd.Commands UniqueCandidate ReceiverDeclaredType [main.go#Command.Commands]",
                "16 run>index.Name Unresolved - []",
                "19 run>given.Name UniqueCandidate ReceiverDeclaredType [main.go#Command.Name]",
            ]
        );
    }

    #[test]
    fn test_variadic_parameter_is_a_slice() {
        use crate::index::resolve::testing::rows;
        let source = "package shop\n\ntype Item struct{}\n\nfunc (i *Item) Name() string {\n\treturn \"\"\n}\n\nfunc add(items ...*Item) {\n\tfor _, item := range items {\n\t\titem.Name()\n\t}\n\titems.Name()\n}\n";
        assert_eq!(
            rows(&[("a.go", source)], "a.go"),
            [
                "11 add>item.Name UniqueCandidate ReceiverDeclaredType [a.go#Item.Name]",
                "13 add>items.Name Unresolved - []",
            ]
        );
    }

    #[test]
    fn test_fields_and_results_give_the_type_of_a_receiver() {
        use crate::index::resolve::testing::rows;
        let source = "package shop\n\ntype Item struct {\n\tname string\n}\n\nfunc (i *Item) Name() string {\n\treturn i.name\n}\n\ntype Cart struct {\n\tparent *Cart\n\tfirst  Item\n\titems  []*Item\n\tcount  int\n}\n\nfunc (c *Cart) Root() *Cart {\n\treturn c\n}\n\nfunc (c *Cart) Find(name string) (*Item, []string, error) {\n\treturn nil, nil, nil\n}\n\nfunc (c *Cart) Run() {\n\tc.parent.Root()\n\tc.parent.parent.Root()\n\tc.first.Name()\n\tfor _, item := range c.items {\n\t\titem.Name()\n\t}\n\tfound, _, err := c.Find(\"a\")\n\tfound.Name()\n\terr.Error()\n\tc.items.Name()\n\tc.count.Name()\n\tc.missing.Name()\n\tlocal := c.parent\n\tlocal.Root()\n}\n";
        let files = [("a.go", source)];
        assert_eq!(
            rows(&files, "a.go"),
            [
                "27 Cart.Run>c.parent::Root UniqueCandidate ReceiverDeclaredType [a.go#Cart.Root]",
                "28 Cart.Run>c.parent.parent::Root UniqueCandidate ReceiverDeclaredType [a.go#Cart.Root]",
                "29 Cart.Run>c.first::Name UniqueCandidate ReceiverDeclaredType [a.go#Item.Name]",
                "31 Cart.Run>item.Name UniqueCandidate ReceiverDeclaredType [a.go#Item.Name]",
                "33 Cart.Run>c.Find UniqueCandidate ReceiverDeclaredType [a.go#Cart.Find]",
                "34 Cart.Run>found.Name UniqueCandidate ReceiverDeclaredType [a.go#Item.Name]",
                "35 Cart.Run>err.Error External - []",
                "36 Cart.Run>c.items::Name Unresolved - []",
                "37 Cart.Run>c.count::Name Unresolved - []",
                "38 Cart.Run>c.missing::Name Ambiguous NameOnly [a.go#Item.Name]",
                "40 Cart.Run>local.Root UniqueCandidate ReceiverDeclaredType [a.go#Cart.Root]",
            ]
        );
        let fields: Vec<String> = crate::index::extract::testing::fields(Language::Go, source)
            .into_iter()
            .filter(|row| row.starts_with("Field"))
            .collect();
        assert_eq!(
            fields,
            [
                "Field name Item 4-4 not_exported",
                "Field parent Cart 12-12 not_exported",
                "Field first Cart 13-13 not_exported",
                "Field items Cart 14-14 not_exported",
                "Field count Cart 15-15 not_exported",
            ]
        );
    }
}
