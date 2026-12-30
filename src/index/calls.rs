//! Call sites and local bindings. A [`CallSyntax`] table tells the tree walk
//! how a language writes a call, a receiver, and a declaration of a local name.

use tree_sitter::Node;

use super::extract::Context;
use super::model::{Receiver, ReferenceKind};

/// The call syntax of a language. Each tuple names a node kind and its fields.
/// An empty field name means that the node has no such field.
#[derive(Debug, Clone, Copy, Default)]
pub struct CallSyntax {
    /// `(call kind, callee field, arguments field)`. With an empty callee
    /// field, the call node is also the callee expression.
    pub calls: &'static [(&'static str, &'static str, &'static str)],
    /// `(kind, type field, arguments field)` for `new Type(...)`.
    pub constructions: &'static [(&'static str, &'static str, &'static str)],
    /// `(kind, receiver field, name field)` for `receiver.name`.
    pub members: &'static [(&'static str, &'static str, &'static str)],
    /// `(kind, qualifier field, name field)` for `qualifier::name`.
    pub paths: &'static [(&'static str, &'static str, &'static str)],
    /// The node kinds that are one name.
    pub names: &'static [&'static str],
    /// The node kinds and the texts of the object itself, for example `this`.
    pub self_words: &'static [&'static str],
    /// The node kinds and the texts of the parent type, for example `super`.
    pub super_words: &'static [&'static str],
    /// `(kind, name field, type field, value field)` for a declaration of a local name.
    pub locals: &'static [(&'static str, &'static str, &'static str, &'static str)],
    /// `(kind, name field, type field)` for a parameter.
    pub parameters: &'static [(&'static str, &'static str, &'static str)],
    /// The field of a definition node that has the type of the result.
    pub return_type_field: &'static str,
    /// `(literal kind, type name)`. The type name is the name that a
    /// parameter of exactly that type has in the source. The names `int`,
    /// `double`, and `number` also read the suffix of the literal.
    pub literals: &'static [(&'static str, &'static str)],
}

impl CallSyntax {
    /// Each node kind for which the walk reads a call.
    pub fn call_kinds(&self) -> Vec<&'static str> {
        let calls = self.calls.iter().map(|rule| rule.0);
        calls
            .chain(self.constructions.iter().map(|rule| rule.0))
            .collect()
    }

    /// Each node kind for which the walk reads a local name.
    pub fn local_kinds(&self) -> Vec<&'static str> {
        let locals = self.locals.iter().map(|rule| rule.0);
        locals
            .chain(self.parameters.iter().map(|rule| rule.0))
            .collect()
    }

    /// Each node kind in the table. The grammar lint examines these kinds.
    pub fn kinds(&self) -> Vec<&'static str> {
        let mut kinds = self.call_kinds();
        kinds.extend(self.local_kinds());
        kinds.extend(self.members.iter().map(|rule| rule.0));
        kinds.extend(self.paths.iter().map(|rule| rule.0));
        kinds.extend(self.names);
        kinds.extend(self.literals.iter().map(|rule| rule.0));
        kinds
    }

    /// Each field name in the table, with the node kind that has the field.
    pub fn fields(&self) -> Vec<(&'static str, &'static str)> {
        let mut fields = Vec::new();
        let triples = [self.calls, self.constructions, self.members, self.paths];
        for (kind, first, second) in triples.into_iter().flatten().chain(self.parameters) {
            fields.push((*kind, *first));
            fields.push((*kind, *second));
        }
        for (kind, name, type_field, value) in self.locals {
            fields.extend([(*kind, *name), (*kind, *type_field), (*kind, *value)]);
        }
        fields.retain(|(_, field)| !field.is_empty());
        fields
    }

    fn is_word(words: &[&str], node: Node<'_>, context: &Context<'_, '_>) -> bool {
        words.contains(&node.kind()) || words.iter().any(|word| context.text_is(node, word))
    }

    /// The receiver or the qualifier that an expression before a name gives.
    pub fn before_name(
        &self,
        node: Node<'_>,
        context: &Context<'_, '_>,
    ) -> (Option<Receiver>, Option<String>) {
        if Self::is_word(self.self_words, node, context) {
            return (Some(Receiver::SelfValue), None);
        }
        if Self::is_word(self.super_words, node, context) {
            return (Some(Receiver::Super), None);
        }
        // `super().name()` in Python.
        let calls_super = self.calls.iter().any(|(kind, callee, _)| {
            node.kind() == *kind
                && node
                    .child_by_field_name(callee)
                    .is_some_and(|callee| Self::is_word(self.super_words, callee, context))
        });
        if calls_super {
            return (Some(Receiver::Super), None);
        }
        // C# `Box<int>.Make()` names the type `Box`.
        let named = match node.kind() {
            "generic_name" => without_type_arguments(node).unwrap_or(node),
            _ => node,
        };
        if self.names.contains(&named.kind()) {
            return (Some(Receiver::Name(context.text(named))), None);
        }
        if self.is_name_chain(node) {
            let text: String = context.text(node).split_whitespace().collect();
            let text = match text.contains('<') {
                true => without_type_argument_text(&text),
                false => text,
            };
            return (None, Some(text));
        }
        (Some(Receiver::Expression), None)
    }

    /// Tells if an expression is only names with `.` or `::` between them.
    fn is_name_chain(&self, node: Node<'_>) -> bool {
        // A search with a stack in place of recursion, because a chain can be
        // very long. Two rules can lead to one node, so the search reads each
        // node one time.
        let mut pending = vec![node];
        let mut seen = std::collections::HashSet::new();
        while let Some(node) = pending.pop() {
            if !seen.insert(node.id()) {
                continue;
            }
            if self.names.contains(&node.kind()) {
                return true;
            }
            // A call node can also be a member rule. A call is not a name.
            if self.calls.iter().any(|rule| rule.0 == node.kind()) {
                continue;
            }
            let rule = self.members.iter().chain(self.paths);
            for (_, before, name) in rule.filter(|(kind, _, _)| node.kind() == *kind) {
                let name = node.child_by_field_name(name);
                let is_name =
                    |name: Node<'_>| name.named_child_count() == 0 || name.kind() == "generic_name";
                if name.is_some_and(is_name) {
                    pending.extend(node.child_by_field_name(before));
                }
            }
        }
        false
    }

    /// Describes the callee expression of a call.
    pub fn callee<'tree>(
        &self,
        callee: Node<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Option<Callee<'tree>> {
        // Go `f[T](x)` and `pkg.F[T](x)` name the callee as a generic type.
        if callee.kind() == "generic_type" {
            let named = callee.child_by_field_name("type")?;
            return match named.kind() {
                "type_identifier" => Some(Callee {
                    target: None,
                    name_node: named,
                    receiver: None,
                    qualifier: None,
                }),
                "qualified_type" => Some(Callee {
                    target: None,
                    name_node: named.child_by_field_name("name")?,
                    receiver: Some(Receiver::Name(
                        context.text(named.child_by_field_name("package")?),
                    )),
                    qualifier: None,
                }),
                _ => None,
            };
        }
        // Go `f[T]()` has the syntax of an index. The operand of `values[i]()`
        // is a variable, thus the resolver finds no function for it. A method
        // has no type parameters, thus a name before `.` can only be a package.
        if callee.kind() == "index_expression" {
            let operand = callee.child_by_field_name("operand")?;
            let mut named = self
                .callee(operand, context)
                .filter(|_| ["identifier", "selector_expression"].contains(&operand.kind()))?;
            if let Some(Receiver::Name(package)) = &named.receiver {
                named.qualifier = Some(package.clone());
                named.receiver = None;
            }
            return Some(named);
        }
        let is_template = callee.kind() == "template_function";
        let callee = without_type_arguments(callee)?;
        if is_template && CPP_CASTS.contains(&context.text(callee).as_str()) {
            return None;
        }
        let kind = callee.kind();
        if let Some((_, receiver, name)) = self.members.iter().find(|rule| rule.0 == kind) {
            let name_node = without_type_arguments(callee.child_by_field_name(name)?)?;
            let (receiver, qualifier) = match callee.child_by_field_name(receiver) {
                Some(receiver) => self.before_name(receiver, context),
                None => (None, None),
            };
            return Some(Callee {
                target: None,
                name_node,
                receiver,
                qualifier,
            });
        }
        if let Some((_, qualifier, name)) = self.paths.iter().find(|rule| rule.0 == kind) {
            let mut name_node = without_type_arguments(callee.child_by_field_name(name)?)?;
            // A C++ path nests to the right: `a::b::c` is `a` and the path `b::c`.
            let mut inner = Vec::new();
            while name_node.kind() == kind {
                let scope = name_node.child_by_field_name(qualifier)?;
                inner.push(context.text(without_type_arguments(scope)?));
                name_node = without_type_arguments(name_node.child_by_field_name(name)?)?;
            }
            // Rust `Stack::<u8>::new` has the type arguments in the path.
            let scope = callee.child_by_field_name(qualifier).map(|scope| {
                (scope.kind() == "generic_type")
                    .then(|| scope.child_by_field_name("type"))
                    .flatten()
                    .unwrap_or(scope)
            });
            let (receiver, qualifier) = match scope {
                Some(qualifier) => match self.before_name(qualifier, context) {
                    (Some(Receiver::Name(name)), _) => (None, Some(name)),
                    // Rust `self::run()` names a function of the module.
                    (Some(Receiver::SelfValue), _)
                        if kind == "scoped_identifier" && context.text(qualifier) == "self" =>
                    {
                        (None, Some("self".to_string()))
                    }
                    (Some(Receiver::Expression), _) => {
                        let qualifier = without_type_arguments(qualifier)?;
                        let text: String = context.text(qualifier).split_whitespace().collect();
                        (None, Some(text))
                    }
                    other => other,
                },
                None => (None, None),
            };
            let qualifier = match qualifier {
                Some(first) if !inner.is_empty() => Some(format!("{first}::{}", inner.join("::"))),
                // C++ `::a::b` starts at the global scope.
                None if scope.is_none() && !inner.is_empty() => Some(inner.join("::")),
                other => other,
            };
            return Some(Callee {
                target: None,
                name_node,
                receiver,
                qualifier,
            });
        }
        if Self::is_word(self.super_words, callee, context) {
            return Some(Callee {
                target: None,
                name_node: callee,
                receiver: Some(Receiver::Super),
                qualifier: None,
            });
        }
        self.names.contains(&kind).then_some(Callee {
            target: None,
            name_node: callee,
            receiver: None,
            qualifier: None,
        })
    }

    /// The byte range of the receiver expression of a call node.
    pub fn receiver_range(&self, node: Node<'_>) -> Option<(usize, usize)> {
        let (_, callee, _) = self.calls.iter().find(|rule| rule.0 == node.kind())?;
        let callee = if callee.is_empty() {
            node
        } else {
            node.child_by_field_name(callee)?
        };
        self.member_receiver_range(callee)
    }

    /// The type to which the receiver expression of a call node is converted,
    /// as `Type` in `(value as Type).run()`.
    pub fn receiver_cast(&self, node: Node<'_>, context: &Context<'_, '_>) -> Option<String> {
        let (_, callee, _) = self.calls.iter().find(|rule| rule.0 == node.kind())?;
        let callee = if callee.is_empty() {
            node
        } else {
            node.child_by_field_name(callee)?
        };
        let member = without_type_arguments(callee)?;
        let (_, receiver, _) = self.members.iter().find(|rule| rule.0 == member.kind())?;
        cast_type_text(member.child_by_field_name(receiver)?, context)
    }

    /// The byte range of the receiver expression of a member expression.
    pub fn member_receiver_range(&self, member: Node<'_>) -> Option<(usize, usize)> {
        let member = without_type_arguments(member)?;
        let (_, receiver, _) = self.members.iter().find(|rule| rule.0 == member.kind())?;
        let receiver = member.child_by_field_name(receiver)?;
        Some((receiver.start_byte(), receiver.end_byte()))
    }

    /// Describes a call node or a construction node.
    pub fn call<'tree>(
        &self,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
    ) -> Option<Call<'tree>> {
        let kind = node.kind();
        let read_arguments = |field: &str| -> Vec<Argument> {
            let Some(arguments) = node.child_by_field_name(field) else {
                return Vec::new();
            };
            let mut cursor = arguments.walk();
            arguments
                .named_children(&mut cursor)
                .filter(|argument| !argument.is_extra())
                .map(|argument| self.argument(argument, context))
                .collect()
        };
        if let Some((_, callee, arguments)) = self.calls.iter().find(|rule| rule.0 == kind) {
            let callee = if callee.is_empty() {
                node
            } else {
                node.child_by_field_name(callee)?
            };
            return Some(Call {
                callee: self.callee(callee, context)?,
                kind: ReferenceKind::Call,
                arguments: read_arguments(arguments),
            });
        }
        let (_, type_field, arguments) = self.constructions.iter().find(|rule| rule.0 == kind)?;
        let type_node = node.child_by_field_name(type_field)?;
        let (qualifier, _) = split_type(&context.text(type_node));
        Some(Call {
            callee: Callee {
                target: None,
                name_node: type_node,
                receiver: None,
                qualifier,
            },
            kind: ReferenceKind::Construct,
            arguments: read_arguments(arguments),
        })
    }

    /// The fact that the syntax gives about the type of one argument.
    fn argument(&self, node: Node<'_>, context: &Context<'_, '_>) -> Argument {
        // Some grammars put each argument in a node of its own.
        let node = match node.kind() {
            // C# and PHP `name: value`. The name tells the parameter.
            "argument" if node.child_by_field_name("name").is_some() => return Argument::Named,
            "argument" => node.named_child(0).unwrap_or(node),
            _ => node,
        };
        if self.names.contains(&node.kind()) {
            return Argument::Name(context.text(node));
        }
        self.literals
            .iter()
            .find(|(kind, _)| node.kind() == *kind)
            .and_then(|(_, base)| literal_type(base, &context.text(node)))
            .map_or(Argument::Other, Argument::Literal)
    }

    /// Adds the local names that a declaration node or a parameter node binds.
    pub fn locals(&self, node: Node<'_>, context: &Context<'_, '_>, out: &mut Vec<LocalName>) {
        let kind = node.kind();
        let local = self.locals.iter().find(|rule| rule.0 == kind).copied();
        let parameter = self.parameters.iter().find(|rule| rule.0 == kind);
        let (name_field, type_field, value_field, is_parameter) = match (local, parameter) {
            (Some((_, name, type_field, value)), _) => (name, type_field, value, false),
            (None, Some((_, name, type_field))) => (*name, *type_field, "", true),
            (None, None) => return,
        };
        let field = |field: &str| {
            (!field.is_empty())
                .then(|| node.child_by_field_name(field))
                .flatten()
        };
        let type_name = field(type_field).map(|type_node| context.text(type_node));
        let value = field(value_field);
        let mut cursor = node.walk();
        for name in node.children_by_field_name(name_field, &mut cursor) {
            if self.names.contains(&name.kind()) {
                let local = LocalName {
                    type_name: type_name.clone(),
                    value: value.map(value_range),
                    is_parameter,
                    ..LocalName::untyped(context.text(name))
                };
                out.push(local.with_cast(value, context));
            }
        }
    }
}

/// Where a language uses a function as a value, without a call of it. An
/// argument, the right side of an assignment, a returned value, and an
/// element of a collection are such positions.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValueSyntax {
    /// `(kind, field)`. Each child in the field is a value. With an empty
    /// field name, each named child that has no field name is a value. Thus
    /// the name of a named argument and the name that a declaration binds
    /// are not values.
    pub positions: &'static [(&'static str, &'static str)],
    /// The node kinds of a list of values. When a list is at a position, each
    /// named child of the list is a value.
    pub lists: &'static [&'static str],
    /// The node kinds of a value that can name a function: a name, a member,
    /// or a path. The walk reads no other value.
    pub forms: &'static [&'static str],
    /// A name at a position is always a variable, as in a language where a
    /// variable and a method do not share names. Only a function value that
    /// the variable holds is then a function.
    pub variables: bool,
}

impl ValueSyntax {
    /// Each node kind for which the walk reads values.
    pub fn position_kinds(&self) -> Vec<&'static str> {
        self.positions.iter().map(|rule| rule.0).collect()
    }

    /// Each node kind in the table. The grammar lint examines these kinds.
    pub fn kinds(&self) -> Vec<&'static str> {
        let mut kinds = self.position_kinds();
        kinds.extend(self.lists);
        kinds.extend(self.forms);
        kinds
    }

    /// Adds each value at a position of `node` that has one of the forms.
    pub fn values<'tree>(
        &self,
        calls: &CallSyntax,
        node: Node<'tree>,
        context: &Context<'_, 'tree>,
        out: &mut Vec<ValueUse<'tree>>,
    ) {
        let mut add = |value: Node<'tree>| {
            if !self.forms.contains(&value.kind()) {
                return;
            }
            if let Some(callee) = calls.callee(value, context) {
                out.push(ValueUse {
                    receiver: calls.member_receiver_range(value),
                    callee,
                    node: value,
                    name: None,
                    variable: self.variables,
                });
            }
        };
        for (_, field) in self.positions.iter().filter(|rule| rule.0 == node.kind()) {
            let mut cursor = node.walk();
            let mut children: Vec<Node<'tree>> = Vec::new();
            if field.is_empty() {
                let mut more = cursor.goto_first_child();
                while more {
                    if cursor.node().is_named() && cursor.field_name().is_none() {
                        children.push(cursor.node());
                    }
                    more = cursor.goto_next_sibling();
                }
            } else {
                children.extend(node.children_by_field_name(field, &mut cursor));
            }
            for child in children {
                if self.lists.contains(&child.kind()) {
                    let mut cursor = child.walk();
                    child.named_children(&mut cursor).for_each(&mut add);
                } else {
                    add(child);
                }
            }
        }
    }
}

/// A use of a name as a value. The resolver tells if the name is a function.
#[derive(Debug, Clone)]
pub struct ValueUse<'tree> {
    pub callee: Callee<'tree>,
    /// The expression of the value.
    pub node: Node<'tree>,
    /// The byte range of the receiver expression of a member.
    pub receiver: Option<(usize, usize)>,
    /// The name, when it is not the text of the name node, as the name in
    /// the Ruby symbol `:name` is.
    pub name: Option<String>,
    /// The name is a variable. See `ValueSyntax::variables`.
    pub variable: bool,
}

/// The text of a chain of names without the type arguments of C#, as `a.Box` for
/// `a.Box<int>`.
fn without_type_argument_text(text: &str) -> String {
    let mut depth = 0usize;
    text.chars()
        .filter(|character| {
            match character {
                '<' => depth += 1,
                '>' => {
                    depth = depth.saturating_sub(1);
                    return false;
                }
                _ => {}
            }
            depth == 0
        })
        .collect()
}

/// The callee without the type arguments after it. Rust `helper::<u8>`, C# `Helper<int>`, and C++ `helper<int>`
/// have a node that contains the name and the type arguments.
fn without_type_arguments(callee: Node<'_>) -> Option<Node<'_>> {
    let mut callee = callee;
    loop {
        callee = match callee.kind() {
            "generic_function" => callee.child_by_field_name("function")?,
            "template_function" | "template_method" | "template_type" => {
                callee.child_by_field_name("name")?
            }
            "generic_name" | "dependent_name" => callee.named_child(0)?,
            _ => return Some(callee),
        };
    }
}

/// The C++ casts. The syntax of a cast is the syntax of a call of a template.
const CPP_CASTS: &[&str] = &[
    "static_cast",
    "dynamic_cast",
    "const_cast",
    "reinterpret_cast",
];

/// The callee expression of a call.
#[derive(Debug, Clone)]
pub struct Callee<'tree> {
    pub name_node: Node<'tree>,
    pub receiver: Option<Receiver>,
    pub qualifier: Option<String>,
    /// The type that a construction builds, when the node of the construction
    /// does not hold the name of the type, as a target-typed `new()` does.
    pub target: Option<ConstructionTarget>,
}

/// The type that a target-typed construction builds.
#[derive(Debug, Clone)]
pub struct ConstructionTarget {
    pub name: String,
    /// The declared type is optional: the construction builds the type only
    /// when the type is a reference type.
    pub nullable: bool,
}

/// A call site before the walk gives it an enclosing definition.
#[derive(Debug, Clone)]
pub struct Call<'tree> {
    pub callee: Callee<'tree>,
    pub kind: ReferenceKind,
    pub arguments: Vec<Argument>,
}

/// What the syntax tells about the type of an argument of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Argument {
    /// A literal. The text is the name of its type.
    Literal(String),
    /// One name, for example a local variable.
    Name(String),
    /// An argument that names its parameter, as C# `force: true` does. Its
    /// position does not tell the parameter.
    Named,
    Other,
}

/// The type name of a number literal with its suffix, or of a different
/// literal. The result is `None` for a suffix that this function does not know.
fn literal_type(base: &str, text: &str) -> Option<String> {
    let hexadecimal = text.starts_with("0x") || text.starts_with("0X");
    if hexadecimal && ["int", "double", "number"].contains(&base) {
        // The digits include letters. Only the characters after the digits are a suffix.
        let suffix =
            text[2..].trim_start_matches(|digit: char| digit.is_ascii_hexdigit() || digit == '_');
        return match suffix.to_ascii_lowercase().as_str() {
            "" => Some("int".to_string()),
            "l" => Some("long".to_string()),
            _ => None,
        };
    }
    let base = match base {
        "number" if text.contains(['.', 'e', 'E']) => "double",
        "number" => "int",
        other => other,
    };
    let suffix: String = text
        .chars()
        .rev()
        .take_while(|character| character.is_ascii_alphabetic())
        .collect();
    let name = match (base, suffix.to_ascii_lowercase().as_str()) {
        ("int", "") => "int",
        ("int", "l") => "long",
        ("double", "" | "d") => "double",
        ("double", "f") => "float",
        ("double", "m") => "decimal",
        ("int" | "double", _) => return None,
        (other, _) => other,
    };
    Some(name.to_string())
}

/// A name that a function binds: a parameter or a local variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalName {
    pub name: String,
    /// The declared type, as the source has it.
    pub type_name: Option<String>,
    /// The declared type of C and C++ with the pointer, reference, and array
    /// marks of the declarator, which `type_name` does not have.
    pub full_type: Option<String>,
    /// The bytes of the expression that gives the first value. See `value_range`.
    pub value: Option<std::ops::Range<usize>>,
    pub is_parameter: bool,
    /// The name is one element of the value, as a loop variable is.
    pub element: bool,
    /// The name is the result of `__enter__` of the value, as `name` in
    /// Python `with value as name` is.
    pub entered: bool,
    /// The position of the name in a list of names that take the results of
    /// one call, as `a, b := f()` has.
    pub result_index: Option<usize>,
    /// The bytes where the name is visible, when this is not the block that
    /// contains the declaration.
    pub visible: Option<std::ops::Range<usize>>,
    /// The scope that a C++ `using scope::name;` in a function names. It is
    /// empty for `using ::name;`. The name is not a variable.
    pub using_scope: Option<String>,
    /// The name stays bound after `visible`, but its value is not known there.
    pub stays_bound: bool,
    /// The node writes a name that a different node declares, as `name = value`
    /// in ECMAScript does. It does not bind a name itself.
    pub is_write: bool,
    /// The declaration has no value, as `let name;` in ECMAScript has.
    pub is_empty: bool,
    /// A constant binding in ECMAScript.
    pub constant: bool,
}

impl LocalName {
    /// A name of which the syntax gives no type and no value.
    pub fn untyped(name: String) -> Self {
        LocalName {
            name,
            type_name: None,
            full_type: None,
            value: None,
            is_parameter: false,
            element: false,
            entered: false,
            result_index: None,
            visible: None,
            using_scope: None,
            stays_bound: false,
            is_write: false,
            is_empty: false,
            constant: false,
        }
    }

    /// A write of a name that a different node declares.
    pub fn write(name: String, value: Option<std::ops::Range<usize>>) -> Self {
        LocalName {
            value,
            is_write: true,
            ..LocalName::untyped(name)
        }
    }

    /// The name with the type to which its value is converted, when the
    /// declaration gives no type.
    pub fn with_cast(mut self, value: Option<Node<'_>>, context: &Context<'_, '_>) -> Self {
        let inferred = |name: &String| ["var", "auto"].contains(&name.trim());
        if self.type_name.as_ref().is_none_or(inferred) {
            if let Some(cast) = value.and_then(|value| cast_type_text(value, context)) {
                self.type_name = Some(cast);
            }
        }
        self
    }

    /// The byte after which the name is in scope in its block: the start of
    /// the first value. The range of `visible` is already the exact scope.
    pub fn scope_start(&self) -> Option<usize> {
        self.value_start().filter(|_| self.visible.is_none())
    }

    /// The start byte of the expression that gives the first value.
    pub fn value_start(&self) -> Option<usize> {
        self.value.as_ref().map(|value| value.start)
    }
}

/// The type to which a value is converted: `Type` in `(Type) value`,
/// `value as Type`, Go `value.(Type)`, and C++ `static_cast<Type>(value)`.
/// TypeScript `as const` names no type.
fn cast_type<'tree>(value: Node<'tree>, context: &Context<'_, '_>) -> Option<Node<'tree>> {
    let mut value = value;
    while value.kind() == "parenthesized_expression" {
        value = value.named_child(0)?;
    }
    match value.kind() {
        "cast_expression" | "type_assertion_expression" => value.child_by_field_name("type"),
        // The grammar of C# gives the type a field, and TypeScript does not.
        "as_expression" => value
            .child_by_field_name("right")
            .or_else(|| value.named_child(1)),
        "type_assertion" => value.named_child(0)?.named_child(0),
        "call_expression" => {
            let callee = value.child_by_field_name("function")?;
            let name = callee.child_by_field_name("name")?;
            let is_cast = callee.kind() == "template_function"
                && CPP_CASTS.contains(&context.text(name).as_str());
            callee
                .child_by_field_name("arguments")
                .filter(|_| is_cast)?
                .named_child(0)
        }
        _ => None,
    }
}

/// The text of the type to which a value is converted. TypeScript `any` and
/// `unknown` tell nothing about the value.
pub fn cast_type_text(value: Node<'_>, context: &Context<'_, '_>) -> Option<String> {
    cast_type(value, context)
        .map(|cast| context.text(cast))
        .filter(|text| !["any", "unknown"].contains(&text.as_str()))
}

/// The bytes of the expression that gives a value. Parentheses, `await`, a
/// non-null mark, and Rust `?` do not change the type that the resolver
/// reads, thus the range is the range of the expression in them.
pub fn value_range(value: Node<'_>) -> std::ops::Range<usize> {
    const WRAPPERS: &[&str] = &[
        "parenthesized_expression",
        "parenthesized_statements",
        "await",
        "await_expression",
        "co_await_expression",
        "try_expression",
        "non_null_expression",
        "satisfies_expression",
    ];
    let mut value = value;
    while WRAPPERS.contains(&value.kind()) {
        let mut cursor = value.walk();
        let mut inner = value
            .named_children(&mut cursor)
            .filter(|child| !child.is_extra());
        let first = inner.next();
        // Parentheses with two or more expressions give the last value.
        // `satisfies` has its type after the expression.
        let more = value.kind() != "satisfies_expression" && inner.next().is_some();
        match first.filter(|_| !more) {
            Some(first) => value = first,
            None => break,
        }
    }
    value.byte_range()
}

/// The type without the marks that make a value optional: a `:` before a
/// type annotation, PHP `?T`, C# `T?`, and a union with `null`, `undefined`,
/// or `None`.
pub fn required_type(text: &str) -> &str {
    let text = text.trim().trim_start_matches(':').trim();
    // A Python type can be in a string, and `Optional[T]` is `T` or `None`.
    let text = text.trim_matches(|quote| quote == '"' || quote == '\'');
    let text = ["Optional[", "typing.Optional["]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix)?.strip_suffix(']'))
        .unwrap_or(text);
    let text = text.strip_prefix('?').unwrap_or(text);
    let text = text.strip_suffix('?').unwrap_or(text);
    let mut parts = text
        .split('|')
        .map(str::trim)
        .filter(|part| !["null", "undefined", "None"].contains(part));
    match (parts.next(), parts.next()) {
        (Some(only), None) => only,
        _ => text,
    }
}

/// Splits a list at each comma that is not in brackets.
pub fn split_list(list: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    for (position, character) in list.char_indices() {
        match character {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(list[start..position].trim());
                start = position + 1;
            }
            _ => {}
        }
    }
    parts.push(list[start..].trim());
    parts
}

/// The element type of a slice, an array, or a list: Go `[]T` and `[4]T`,
/// Rust `[T]` and `Vec<T>`, `T[]`, and the list types of the standard
/// libraries. `None` for a different type.
pub fn element_type(text: &str) -> Option<&str> {
    const LISTS: &[&str] = &[
        "Array",
        "ReadonlyArray",
        "List",
        "ArrayList",
        "LinkedList",
        "IList",
        "IReadOnlyList",
        "IEnumerable",
        "Iterable",
        "Collection",
        "Set",
        "Vec",
        "VecDeque",
        "vector",
        "std::vector",
        "list",
        "Sequence",
    ];
    let text = text.trim();
    if let Some(variadic) = text.strip_prefix("...") {
        return Some(variadic.trim());
    }
    // A Rust reference can have a lifetime and `mut` before the slice.
    let mut bare = text.trim_start_matches('&').trim_start();
    if bare.starts_with('\'') {
        bare = bare
            .split_once(' ')
            .map_or(bare, |(_, rest)| rest.trim_start());
    }
    let bare = bare.strip_prefix("mut ").map_or(bare, str::trim_start);
    if let Some(inside) = bare.strip_prefix('[') {
        let mut depth = 1usize;
        let close = inside.char_indices().find_map(|(position, character)| {
            match character {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(position)
        })?;
        let after = inside[close + 1..].trim();
        return if after.is_empty() {
            inside[..close].split(';').next().map(str::trim)
        } else {
            Some(after)
        };
    }
    if let Some(items) = text.strip_suffix("[]") {
        return Some(items.trim());
    }
    for (open, close) in [('<', '>'), ('[', ']')] {
        let Some((name, arguments)) = text.split_once(open) else {
            continue;
        };
        if !LISTS.contains(&name.trim()) {
            continue;
        }
        let arguments = arguments.trim().strip_suffix(close)?;
        return match split_list(arguments).as_slice() {
            [only] => Some(*only),
            _ => None,
        };
    }
    None
}

/// One result of a declared result. A list in parentheses has two or more
/// results, and `index` selects one of them. Without an index, such a list
/// gives `None`. A Go result can have a name before its type.
pub fn one_result(text: &str, index: Option<usize>) -> Option<&str> {
    let text = text.trim();
    let list = text
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'));
    let Some(list) = list else {
        return index.is_none().then_some(text);
    };
    let parts = split_list(list);
    let position = match (index, parts.as_slice()) {
        (Some(index), parts) if index < parts.len() => index,
        (Some(_), _) => return None,
        (None, [_]) => 0,
        (None, _) => return None,
    };
    let part = parts[position];
    if let Some(declared) = named_type(part) {
        return Some(declared);
    }
    // In `(first, second *Item)` a name shares the type of the next name that has one.
    let grouped = parts.iter().any(|other| named_type(other).is_some());
    if grouped && is_name(part) {
        return parts[position + 1..]
            .iter()
            .find_map(|other| named_type(other));
    }
    Some(part)
}

fn is_name(name: &str) -> bool {
    name.chars()
        .all(|character| character.is_alphanumeric() || character == '_')
}

/// The type in `name Type`. A text without a name before the type gives `None`.
fn named_type(part: &str) -> Option<&str> {
    match part.split_once(' ') {
        Some((name, declared)) if is_name(name) && !declared.trim().is_empty() => {
            Some(declared.trim())
        }
        _ => None,
    }
}

/// Splits the text of a type into its qualifier and its name. The function
/// removes pointer marks, reference marks, keywords, and generic arguments.
/// `*shapes.Circle` gives `shapes` and `Circle`.
pub fn split_type(text: &str) -> (Option<String>, String) {
    const KEYWORDS: &[&str] = &[
        "const", "mut", "dyn", "struct", "class", "enum", "final", "impl",
    ];
    // A Go slice or array type `[]T` has the element type `T` after the brackets.
    let text = text.trim_start();
    let text = match text.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map_or(text, |(_, element)| element),
        None => text,
    };
    let text = text.split(['<', '[', '(']).next().unwrap_or(text);
    let words: Vec<&str> = text
        .split(|character: char| character.is_whitespace() || "*&?!".contains(character))
        .filter(|word| !word.is_empty() && !KEYWORDS.contains(word))
        .collect();
    let Some(path) = words.last() else {
        return (None, String::new());
    };
    let path = path.trim_start_matches(['\\', ':', '.', '$']);
    let separator = ["::", "\\", "."]
        .into_iter()
        .filter_map(|separator| path.rfind(separator).map(|at| (at, separator.len())))
        .max();
    match separator {
        Some((at, length)) => (
            Some(path[..at].to_string()),
            path[at + length..].to_string(),
        ),
        None => (None, path.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_type() {
        let split = |text| {
            let (qualifier, name) = split_type(text);
            format!("{}|{name}", qualifier.unwrap_or_default())
        };
        assert_eq!(split("Circle"), "|Circle");
        assert_eq!(split("*shapes.Circle"), "shapes|Circle");
        assert_eq!(split("&mut Vec<u32>"), "|Vec");
        assert_eq!(split("&dyn Shape"), "|Shape");
        assert_eq!(split("const Circle&"), "|Circle");
        assert_eq!(split("std::vector<int>"), "std|vector");
        assert_eq!(split("\\Shop\\Shapes\\Circle"), "Shop\\Shapes|Circle");
        assert_eq!(split("?Circle"), "|Circle");
        assert_eq!(split("[]int"), "|int");
        assert_eq!(split("[]*Command"), "|Command");
    }

    #[test]
    fn test_one_result_expands_grouped_names() {
        assert_eq!(one_result("(first, second *Item)", Some(0)), Some("*Item"));
        assert_eq!(one_result("(first, second *Item)", Some(1)), Some("*Item"));
        assert_eq!(one_result("(a, b int, c error)", Some(0)), Some("int"),);
        assert_eq!(one_result("(a, b int, c error)", Some(2)), Some("error"));
        assert_eq!(one_result("(Item, error)", Some(0)), Some("Item"));
        assert_eq!(one_result("(n int, err error)", Some(1)), Some("error"));
        assert_eq!(one_result("(first, second *Item)", None), None);
    }

    #[test]
    fn test_literal_type_reads_the_suffix() {
        let name = |base, text| literal_type(base, text).unwrap_or_else(|| "-".to_string());
        assert_eq!(name("int", "2"), "int");
        assert_eq!(name("int", "2L"), "long");
        assert_eq!(name("int", "2u"), "-");
        assert_eq!(name("int", "0xFF"), "int");
        assert_eq!(name("int", "0xFFL"), "long");
        assert_eq!(name("int", "0xffl"), "long");
        assert_eq!(name("int", "0XDEADBEEFL"), "long");
        assert_eq!(name("int", "0xFFu"), "-");
        assert_eq!(name("number", "0xFFL"), "long");
        assert_eq!(name("double", "2.0"), "double");
        assert_eq!(name("double", "2.0f"), "float");
        assert_eq!(name("double", "2.0m"), "decimal");
        assert_eq!(name("number", "2"), "int");
        assert_eq!(name("number", "2.5"), "double");
        assert_eq!(name("number", "1e3"), "double");
        assert_eq!(name("number", "2.5f"), "float");
        assert_eq!(name("String", "\"a\""), "String");
    }
}
