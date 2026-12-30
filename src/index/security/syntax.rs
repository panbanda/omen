//! Syntax helpers for the argument predicates and the syntax sinks.

use tree_sitter::Node;

use super::spec::{LanguageSyntax, Predicate, TOKEN_FORMATS};
use crate::core::Language;

pub fn text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    std::str::from_utf8(&source[node.byte_range()]).unwrap_or("")
}

/// The named children of a node without the comments. The position of an item in a list is the
/// position that the language gives to it, whether comments are in the list or not.
pub fn items(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk())
        .filter(|child| !child.is_extra())
        .collect()
}

/// The first of the [`items`] of a node.
pub fn first_item(node: Node<'_>) -> Option<Node<'_>> {
    node.named_children(&mut node.walk())
        .find(|child| !child.is_extra())
}

pub fn unwrap_parentheses(node: Node<'_>) -> Node<'_> {
    let mut node = node;
    while node.kind() == "parenthesized_expression" {
        match items(node).as_slice() {
            [inner] => node = *inner,
            _ => break,
        }
    }
    node
}

/// The node is a lambda whose whole body is `true`, or a block whose only
/// statement is `return true;`.
pub fn is_constant_true_lambda(node: Node<'_>, source: &[u8]) -> bool {
    if !matches!(
        node.kind(),
        "lambda_expression" | "anonymous_method_expression"
    ) {
        return false;
    }
    let Some(body) = node.child_by_field_name("body") else {
        return false;
    };
    let is_true =
        |expression: Node<'_>| text(unwrap_parentheses(expression), source).trim() == "true";
    if body.kind() != "block" {
        return is_true(body);
    }
    let mut cursor = body.walk();
    let statements: Vec<Node<'_>> = body
        .named_children(&mut cursor)
        .filter(|statement| !statement.kind().contains("comment"))
        .collect();
    match statements.as_slice() {
        [statement] if statement.kind() == "return_statement" => {
            first_item(*statement).is_some_and(is_true)
        }
        _ => false,
    }
}

/// The innermost node with exactly the byte range of a call. The ranges of
/// wrapper nodes, such as a statement, can be the same.
pub fn call_node<'tree>(
    root: Node<'tree>,
    start: usize,
    end: usize,
    call_kinds: &[&str],
) -> Option<Node<'tree>> {
    let mut node = root.descendant_for_byte_range(start, end)?;
    let mut fallback = None;
    loop {
        if node.start_byte() != start || node.end_byte() != end {
            return fallback;
        }
        if call_kinds.contains(&node.kind()) {
            return Some(node);
        }
        fallback.get_or_insert(node);
        node = node.parent()?;
    }
}

/// The argument nodes of a call, without comments and without the wrapper of an argument.
pub fn arguments<'tree>(call: Node<'tree>, language: Language) -> Vec<Node<'tree>> {
    let mut nodes: Vec<Node<'tree>> = Vec::new();
    if language == Language::Bash {
        let mut cursor = call.walk();
        nodes.extend(call.children_by_field_name("argument", &mut cursor));
    } else if let Some(list) = call.child_by_field_name("arguments") {
        // The template of a tagged template is the one argument.
        if list.kind() == "template_string" {
            return vec![list];
        }
        let mut cursor = list.walk();
        nodes.extend(list.named_children(&mut cursor));
    }
    nodes
        .into_iter()
        .filter(|node| !node.kind().contains("comment"))
        .map(|node| {
            if node.kind() == "argument" {
                let count = node.named_child_count();
                node.named_child(count.saturating_sub(1) as u32)
                    .unwrap_or(node)
            } else {
                node
            }
        })
        .collect()
}

/// The text of a Rust raw string `r#"..."#` or a C++ raw string `R"delimiter(...)delimiter"`.
fn raw_inner(text: &str) -> Option<&str> {
    let rust = text.strip_prefix('b').unwrap_or(text);
    if let Some(rest) = rust.strip_prefix('r') {
        let hashes = rest.chars().take_while(|c| *c == '#').count();
        let body = rest[hashes..].strip_prefix('"')?;
        let closing = format!("\"{}", "#".repeat(hashes));
        return body.strip_suffix(closing.as_str());
    }
    let cpp = ["u8", "u", "U", "L"]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(text);
    let rest = cpp.strip_prefix("R\"")?;
    let open = rest.find('(')?;
    let closing = format!("){}\"", &rest[..open]);
    rest[open + 1..].strip_suffix(closing.as_str())
}

/// The text of a string literal without its prefix and its quotation marks.
pub fn unquote(text: &str) -> &str {
    let text = text.trim();
    if let Some(inner) = raw_inner(text) {
        return inner;
    }
    let Some(quote) = text.find(['"', '\'', '`']) else {
        return text;
    };
    let prefix = &text[..quote];
    if quote > 2
        || !prefix
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == '$' || c == '@')
    {
        return text;
    }
    let body = &text[quote..];
    for mark in ["\"\"\"", "'''"] {
        if let Some(inner) = body.strip_prefix(mark).and_then(|r| r.strip_suffix(mark)) {
            return inner;
        }
    }
    let mut chars = body.chars();
    let first = chars.next();
    match (first, body.chars().last()) {
        (Some(open), Some(close)) if open == close && body.len() >= 2 => {
            &body[open.len_utf8()..body.len() - close.len_utf8()]
        }
        _ => text,
    }
}

/// The key and the value of a keyword argument or of a field in a literal, in lower case.
pub fn key_value(node: Node<'_>, source: &[u8]) -> Option<(String, String)> {
    let clean = |text: &str| {
        text.trim()
            .trim_matches(|c: char| c == ':' || c == '"' || c == '\'' || c == ' ')
            .to_lowercase()
    };
    let (key, value) = match node.kind() {
        "keyword_argument" => (
            node.child_by_field_name("name")?,
            node.child_by_field_name("value")?,
        ),
        "pair" => (
            node.child_by_field_name("key")?,
            node.child_by_field_name("value")?,
        ),
        "keyed_element" => {
            let count = node.named_child_count();
            if count < 2 {
                return None;
            }
            (node.named_child(0)?, node.named_child((count - 1) as u32)?)
        }
        _ => return None,
    };
    Some((clean(text(key, source)), clean(text(value, source))))
}

/// The expression of a Go `literal_element`, which wraps the key and the value of a field.
pub fn literal_value(node: Node<'_>) -> Node<'_> {
    if node.kind() != "literal_element" {
        return node;
    }
    first_item(node).unwrap_or(node)
}

fn has_descendant(node: Node<'_>, test: &dyn Fn(Node<'_>) -> bool) -> bool {
    crate::parser::find_preorder(node, |descendant| descendant != node && test(descendant))
        .is_some()
}

fn is_interpolation(kind: &str) -> bool {
    kind.contains("interpolation") || kind.contains("substitution")
}

fn has_interpolation(node: Node<'_>) -> bool {
    is_interpolation(node.kind())
        || has_descendant(node, &|child| is_interpolation(child.kind()))
        || (node.kind() == "encapsed_string"
            && has_descendant(node, &|child| child.kind() == "variable_name"))
}

const FORMAT_CALLEES: [&str; 5] = ["format", "Format", "Sprintf", "sprintf", "concat"];

/// The name of the callee of a call, without its receiver or its path.
fn callee_name<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    for field in ["function", "name", "method", "macro"] {
        if let Some(callee) = node.child_by_field_name(field) {
            let whole = text(callee, source);
            return whole
                .rsplit(['.', ':', '>'])
                .next()
                .unwrap_or(whole)
                .trim_end_matches('!');
        }
    }
    ""
}

const COMPOSABLES: [&str; 5] = ["SQL", "Identifier", "Literal", "Placeholder", "Composed"];

/// A `format` call of the SQL composition of a driver, such as `sql.SQL("{}").format(sql.Identifier(name))`.
/// The driver quotes each part. Thus the call does not build a string.
fn is_composed_format(node: Node<'_>, source: &[u8]) -> bool {
    if callee_name(node, source) != "format" {
        return false;
    }
    let named_composable = |call: Node<'_>| COMPOSABLES.contains(&callee_name(call, source));
    let receiver_composes = node
        .child_by_field_name("function")
        .and_then(|function| function.child_by_field_name("object"))
        .is_some_and(|receiver| receiver.kind() == "call" && named_composable(receiver));
    if receiver_composes {
        return true;
    }
    let Some(list) = node.child_by_field_name("arguments") else {
        return false;
    };
    let mut cursor = list.walk();
    let values: Vec<Node<'_>> = list
        .named_children(&mut cursor)
        .map(|argument| {
            if argument.kind() == "keyword_argument" {
                argument.child_by_field_name("value").unwrap_or(argument)
            } else {
                argument
            }
        })
        .collect();
    !values.is_empty()
        && values
            .iter()
            .all(|value| value.kind() == "call" && named_composable(*value))
}

/// A call that makes an object of the SQL composition of a driver. The driver
/// quotes the parts of such an object, also when `+` joins them.
fn is_composable(node: Node<'_>, source: &[u8]) -> bool {
    node.kind() == "call"
        && (COMPOSABLES.contains(&callee_name(node, source)) || is_composed_format(node, source))
}

/// A string that code builds from parts: a concatenation with a literal, an
/// interpolation, or a call of a formatting function.
pub fn is_built_string(node: Node<'_>, source: &[u8], syntax: &LanguageSyntax) -> bool {
    let mut node = node;
    while matches!(
        node.kind(),
        "parenthesized_expression"
            | "reference_expression"
            | "unary_expression"
            | "await_expression"
            | "argument"
    ) {
        let Some(inner) = first_item(node) else {
            return false;
        };
        node = inner;
    }
    match node.kind() {
        "binary_expression" | "binary_operator" | "binary" | "additive_expression" => {
            let mut cursor = node.walk();
            let joins = node
                .children(&mut cursor)
                .any(|child| !child.is_named() && matches!(text(child, source), "+" | "." | "%"));
            let mut operands = node.walk();
            let composes = node
                .named_children(&mut operands)
                .any(|operand| is_composable(operand, source));
            joins
                && !composes
                && has_descendant(node, &|child| syntax.string_kinds.contains(&child.kind()))
        }
        "call"
        | "call_expression"
        | "macro_invocation"
        | "method_invocation"
        | "invocation_expression"
        | "function_call_expression"
        | "member_call_expression" => {
            FORMAT_CALLEES.contains(&callee_name(node, source)) && !is_composed_format(node, source)
        }
        // A tag function gets the parts and the values of a template apart, as
        // `String.raw` and `sql` do. Thus a tagged template does not build a string.
        "template_string"
            if node.parent().is_some_and(|parent| {
                parent.kind() == "call_expression"
                    && parent.child_by_field_name("arguments") == Some(node)
            }) =>
        {
            false
        }
        // An array of strings is not one string, as `git.raw(["log", `${name}`])` shows.
        "array" | "list" | "tuple" | "array_expression" | "array_creation_expression" => false,
        _ => has_interpolation(node),
    }
}

/// The interpolations of a string that are not in another interpolation, in the order of the
/// source.
fn outer_interpolations<'tree>(node: Node<'tree>, found: &mut Vec<Node<'tree>>) {
    crate::parser::walk_preorder(node, |descendant| {
        if descendant == node {
            return crate::parser::Walk::Children;
        }
        if !descendant.is_named() {
            return crate::parser::Walk::SkipChildren;
        }
        if is_interpolation(descendant.kind()) {
            found.push(descendant);
            return crate::parser::Walk::SkipChildren;
        }
        crate::parser::Walk::Children
    });
}

/// A literal without an interpolation, or an operation whose operands are all such literals,
/// as `"a " + "b"` is.
pub fn is_literal(node: Node<'_>) -> bool {
    // A stack in place of recursion, because operands and lists can nest to any depth. The
    // result is true only when each part is a literal, so the order of the parts has no effect.
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        match literal_parts(node) {
            Some(parts) => pending.extend(parts),
            None => return false,
        }
    }
    true
}

/// The parts of `node` that must each be a literal for `node` to be a literal, or `None` when
/// `node` is not a literal.
fn literal_parts(node: Node<'_>) -> Option<Vec<Node<'_>>> {
    let not_comment = |part: &Node<'_>| !part.kind().contains("comment");
    let kind = node.kind();
    if matches!(kind, "parenthesized_expression" | "argument") {
        return first_item(node).map(|inner| vec![inner]);
    }
    if matches!(
        kind,
        "binary_expression" | "binary_operator" | "binary" | "additive_expression"
    ) {
        let mut cursor = node.walk();
        let operands: Vec<Node<'_>> = node
            .named_children(&mut cursor)
            .filter(not_comment)
            .collect();
        return (!operands.is_empty()).then_some(operands);
    }
    // A list of literals, as `["ls", "-l"]` or Go `[]string{"ls"}`, is a constant.
    if kind == "composite_literal" {
        return node.child_by_field_name("body").map(|body| vec![body]);
    }
    if matches!(
        kind,
        "array"
            | "list"
            | "tuple"
            | "array_creation_expression"
            | "array_element_initializer"
            | "literal_value"
            | "literal_element"
            | "initializer_list"
            | "array_initializer"
    ) {
        let mut cursor = node.walk();
        return Some(
            node.named_children(&mut cursor)
                .filter(not_comment)
                .collect(),
        );
    }
    if kind.contains("string") || matches!(kind, "subshell" | "shell_command_expression") {
        if matches!(kind, "encapsed_string" | "shell_command_expression")
            && has_descendant(node, &|child| {
                matches!(child.kind(), "variable_name" | "dynamic_variable_name")
            })
        {
            return None;
        }
        // An interpolation of literals only, as `${"users"}`, gives a constant.
        let mut interpolations = Vec::new();
        outer_interpolations(node, &mut interpolations);
        let mut parts = Vec::new();
        for interpolation in interpolations {
            let mut cursor = interpolation.walk();
            let values: Vec<Node<'_>> = interpolation
                .named_children(&mut cursor)
                .filter(not_comment)
                .collect();
            if values.is_empty() {
                return None;
            }
            parts.extend(values);
        }
        return Some(parts);
    }
    [
        "integer", "float", "number", "true", "false", "null", "nil", "none", "char", "boolean",
        "decimal",
    ]
    .iter()
    .any(|word| kind.contains(word))
    .then(Vec::new)
}

/// The pairs of a call: each argument that is a pair, and each direct member of an object
/// literal that is an argument. A pair in a nested value, such as `env={"shell": True}`, does
/// not count.
fn pairs<'tree>(arguments: &[Node<'tree>]) -> Vec<Node<'tree>> {
    let mut found = Vec::new();
    for argument in arguments {
        if matches!(argument.kind(), "object" | "hash") {
            let mut cursor = argument.walk();
            found.extend(argument.named_children(&mut cursor));
        } else {
            found.push(*argument);
        }
    }
    found
}

/// The value node of the last pair with the key, in lower case.
fn keyword_value<'tree>(
    arguments: &[Node<'tree>],
    name: &str,
    source: &[u8],
) -> Option<Node<'tree>> {
    pairs(arguments).into_iter().rev().find_map(|pair| {
        let (key, _) = key_value(pair, source)?;
        if key != name {
            return None;
        }
        pair.child_by_field_name("value")
    })
}

/// The value is a literal that counts as true. A number has a truth value in Python only: the
/// option `shell` of Node takes a boolean or a string.
fn is_true_literal(value: Node<'_>, source: &[u8]) -> bool {
    let value = unwrap_parentheses(value);
    let written = text(value, source);
    match value.kind() {
        "true" => true,
        "integer" => {
            // The prefix of a base, such as `0b`, has a letter that is a digit of base 16.
            let base = written
                .get(..2)
                .filter(|start| matches!(*start, "0x" | "0X" | "0o" | "0O" | "0b" | "0B"));
            written[base.map_or(0, str::len)..]
                .chars()
                .any(|digit| digit.is_ascii_hexdigit() && digit != '0')
        }
        "string" | "template_string" => is_literal(value) && !unquote(written).is_empty(),
        _ => false,
    }
}

/// Tells if the arguments have a command option. See [`Predicate::CommandOption`].
fn has_command_option(
    arguments: &[Node<'_>],
    long: &str,
    short: char,
    with_value: &str,
    source: &[u8],
) -> bool {
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        let written = unquote(text(*argument, source));
        if written == long {
            return true;
        }
        if written == "--" {
            return false;
        }
        let Some(group) = written
            .strip_prefix('-')
            .filter(|rest| !rest.starts_with('-'))
        else {
            continue;
        };
        for (at, option) in group.char_indices() {
            if option == short {
                return true;
            }
            if with_value.contains(option) {
                if at + option.len_utf8() == group.len() {
                    arguments.next();
                }
                break;
            }
            // The rest of the word is not known before the script runs, as in `-s${flags}`.
            if !option.is_ascii_alphanumeric() && !matches!(option, '#' | ':') {
                break;
            }
        }
    }
    false
}

/// The value turns the check off: it is one of the values, or it is not a literal.
fn is_disabled_setting(value: Node<'_>, disabled: &[&str], source: &[u8]) -> bool {
    let value = unwrap_parentheses(value);
    let found = unquote(text(value, source)).to_lowercase();
    disabled.contains(&found.as_str()) || !is_literal(value)
}

/// An argument that gives options and not a part of a command: an object, a hash, a
/// dictionary, or a keyword argument.
fn is_option(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "object" | "hash" | "dictionary" | "keyword_argument" | "pair"
    )
}

/// The shells that read a command from the argument after `-c`.
const SHELLS: [&str; 5] = ["sh", "bash", "zsh", "dash", "ksh"];

/// The node after `-c` in a call that runs a shell, or the array when nothing follows `-c`.
/// `None` means that the call does not run a shell with `-c`.
fn shell_command<'tree>(
    arguments: &[Node<'tree>],
    program: usize,
    list: usize,
    source: &[u8],
) -> Option<Node<'tree>> {
    let array = arguments
        .get(list)
        .filter(|node| matches!(node.kind(), "array" | "list"))?;
    let mut cursor = array.walk();
    let elements: Vec<Node<'tree>> = array
        .named_children(&mut cursor)
        .filter(|node| !node.kind().contains("comment"))
        .collect();
    let (shell, rest) = if program == list {
        let (shell, rest) = elements.split_first()?;
        (*shell, rest)
    } else {
        (*arguments.get(program)?, elements.as_slice())
    };
    let is_text = |node: Node<'_>, wanted: &dyn Fn(&str) -> bool| {
        node.kind().contains("string") && is_literal(node) && wanted(unquote(text(node, source)))
    };
    let is_shell = |name: &str| SHELLS.contains(&name.rsplit('/').next().unwrap_or(name));
    let (flag, after) = rest.split_first()?;
    (is_text(shell, &is_shell) && is_text(*flag, &|name| name == "-c"))
        .then(|| after.first().copied().unwrap_or(*array))
}

/// The arguments that make the call a sink, when the predicate names them: the SQL text, or
/// the value of a setting. `None` means that the predicate names no argument, and then each
/// argument counts.
pub fn subject<'tree>(
    predicate: &Predicate,
    arguments: &[Node<'tree>],
    source: &[u8],
    syntax: &LanguageSyntax,
) -> Option<Vec<Node<'tree>>> {
    match predicate {
        Predicate::BuiltString { index }
        | Predicate::ArgNotLiteral { index }
        | Predicate::HasArgument { index }
        | Predicate::ArgSetting { index, .. } => {
            Some(arguments.get(*index).copied().into_iter().collect())
        }
        Predicate::KeywordSetting { name, .. } => {
            Some(keyword_value(arguments, name, source).into_iter().collect())
        }
        // The matcher gives the receiver as the only argument.
        Predicate::Receiver => Some(arguments.to_vec()),
        Predicate::Command { from, to } => Some(
            arguments
                .iter()
                .enumerate()
                .filter(|(position, node)| (*from..*to).contains(position) && !is_option(**node))
                .map(|(_, node)| *node)
                .collect(),
        ),
        Predicate::ShellArgv { program, list } => {
            shell_command(arguments, *program, *list, source).map(|command| vec![command])
        }
        Predicate::All(all) => {
            let named: Vec<Node<'tree>> = all
                .iter()
                .filter_map(|inner| subject(inner, arguments, source, syntax))
                .flatten()
                .collect();
            (!named.is_empty()).then_some(named)
        }
        Predicate::AnyOf(any) => any
            .iter()
            .find(|inner| holds(inner, arguments, source, syntax))
            .and_then(|inner| subject(inner, arguments, source, syntax)),
        _ => None,
    }
}

/// Tells if the predicate holds for the arguments of a call.
pub fn holds(
    predicate: &Predicate,
    arguments: &[Node<'_>],
    source: &[u8],
    syntax: &LanguageSyntax,
) -> bool {
    let argument_text = |node: &Node<'_>| unquote(text(*node, source)).to_lowercase();
    match predicate {
        Predicate::Always => true,
        Predicate::Keyword { name, value } => pairs(arguments).into_iter().any(|pair| {
            key_value(pair, source).is_some_and(|(key, found)| key == *name && found == *value)
        }),
        Predicate::ArgSetting { index, disabled } => arguments
            .get(*index)
            .is_some_and(|node| is_disabled_setting(*node, disabled, source)),
        Predicate::KeywordSetting { name, disabled } => keyword_value(arguments, name, source)
            .is_some_and(|value| is_disabled_setting(value, disabled, source)),
        Predicate::ArgIn { index, values } => arguments
            .get(*index)
            .is_some_and(|node| values.contains(&argument_text(node).as_str())),
        Predicate::ArgStartsWith { index, prefixes } => arguments.get(*index).is_some_and(|node| {
            let found = argument_text(node);
            prefixes.iter().any(|prefix| found.starts_with(prefix))
        }),
        Predicate::ArgContains { index, needles } => arguments.get(*index).is_some_and(|node| {
            let found = argument_text(node);
            needles.iter().any(|needle| found.contains(needle))
        }),
        Predicate::ArgIsTrueLambda { index } => arguments
            .get(*index)
            .is_some_and(|node| is_constant_true_lambda(unwrap_parentheses(*node), source)),
        Predicate::AnyArgIn(values) => arguments
            .iter()
            .any(|node| values.contains(&argument_text(node).as_str())),
        Predicate::CommandOption {
            long,
            short,
            with_value,
        } => has_command_option(arguments, long, *short, with_value, source),
        Predicate::KeywordTrue { name } => keyword_value(arguments, name, source)
            .is_some_and(|value| is_true_literal(value, source)),
        Predicate::Without(inner) => !holds(inner, arguments, source, syntax),
        Predicate::HasArgument { index } => arguments.get(*index).is_some(),
        Predicate::BlockPass => arguments.iter().any(|node| node.kind() == "block_argument"),
        Predicate::Receiver | Predicate::Command { .. } => true,
        Predicate::ShellArgv { program, list } => {
            shell_command(arguments, *program, *list, source).is_some()
        }
        Predicate::AnyArgStartsWith(prefixes) => arguments.iter().any(|node| {
            let found = argument_text(node);
            prefixes.iter().any(|prefix| found.starts_with(prefix))
        }),
        // The matcher resolves the loader through the imports.
        Predicate::NotSafeLoader => true,
        Predicate::ArgNotLiteral { index } => {
            arguments.get(*index).is_some_and(|node| !is_literal(*node))
        }
        Predicate::BuiltString { index } => arguments
            .get(*index)
            .is_some_and(|node| is_built_string(*node, source, syntax)),
        Predicate::AnyOf(any) => any
            .iter()
            .any(|inner| holds(inner, arguments, source, syntax)),
        Predicate::All(all) => all
            .iter()
            .all(|inner| holds(inner, arguments, source, syntax)),
    }
}

/// The Go file has the standard header of generated code: a line that matches
/// `^// Code generated .* DO NOT EDIT\.$` before the first text that is not a comment.
pub fn has_generated_header(root: Node<'_>, source: &[u8]) -> bool {
    let mut cursor = root.walk();
    let children: Vec<Node<'_>> = root.children(&mut cursor).collect();
    children
        .into_iter()
        .take_while(|child| child.kind() == "comment")
        .flat_map(|comment| text(comment, source).lines())
        .any(|line| {
            line.trim_end_matches('\r')
                .strip_prefix("// Code generated ")
                .is_some_and(|rest| rest.ends_with(" DO NOT EDIT."))
        })
}

/// The prefix of the token format that the string literal has, if it has one.
pub fn token_prefix(literal: &str) -> Option<&'static str> {
    let content = unquote(literal);
    if content.to_lowercase().contains("example") {
        return None;
    }
    TOKEN_FORMATS.iter().find_map(|format| {
        let tail = content.strip_prefix(format.prefix)?;
        let length = tail.chars().count();
        (length >= format.min_tail && length <= format.max_tail && tail.chars().all(format.tail))
            .then_some(format.prefix)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unquote_removes_prefixes_and_quotation_marks() {
        assert_eq!(unquote("\"md5\""), "md5");
        assert_eq!(unquote("'md5'"), "md5");
        assert_eq!(unquote("f\"a{b}\""), "a{b}");
        assert_eq!(unquote("b'x'"), "x");
        assert_eq!(unquote("\"\"\"long\"\"\""), "long");
        assert_eq!(unquote("`tpl`"), "tpl");
        assert_eq!(unquote("r#\"a\"b\"#"), "a\"b");
        assert_eq!(unquote("r\"x\""), "x");
        assert_eq!(unquote("R\"(x)\""), "x");
        assert_eq!(unquote("R\"tag(a)b)tag\""), "a)b");
        assert_eq!(unquote("return"), "return");
        assert_eq!(unquote("0L"), "0L");
        assert_eq!(unquote("value"), "value");
        assert_eq!(unquote("call(\"x\")"), "call(\"x\")");
    }

    #[test]
    fn a_token_needs_its_prefix_and_its_length() {
        assert_eq!(token_prefix("\"AKIAJ3KD92LQ7MZP5XWB\""), Some("AKIA"));
        assert_eq!(token_prefix("\"AKIAIOSFODNN7EXAMPLE\""), None);
        assert_eq!(token_prefix("\"AKIAEXAMPLE\""), None);
        assert_eq!(token_prefix("\"AKIAJ3KD92LQ7MZP5XWB!\""), None);
        assert_eq!(
            token_prefix("'ghp_0123456789abcdefghijklmnopqrstuvwxyz'"),
            Some("ghp_")
        );
        assert_eq!(token_prefix("\"xoxb-123\""), None);
        assert_eq!(token_prefix("\"plain text\""), None);
    }
}
