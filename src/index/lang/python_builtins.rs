//! The Python builtins that a file binds again.

use std::collections::{BTreeSet, HashMap, HashSet};

use tree_sitter::Node;

use crate::parser::ParseResult;

/// The rebound name that stands for each Python builtin: a patch with a name
/// that is not a literal can bind each builtin again.
pub const ANY_BUILTIN: &str = "<any builtin>";

/// The start of a rebound name that only the module of the file has, as
/// `globals()['name'] = value` gives it.
pub const MODULE_GLOBAL: &str = "globals().";

/// The value is the builtins module, or the dictionary of its names.
const BUILTINS: u8 = 1;
/// The value is the dictionary of the names of the module of the file.
const GLOBALS: u8 = 2;

/// The value of an expression that can be the object of a patch.
#[derive(Clone)]
enum Value {
    Known(u8),
    Name(String),
}

/// What binds a name in a scope.
enum Binding {
    /// A value that the scope reads.
    Value(Value),
    /// The default value of a parameter, which the enclosing scope reads.
    Default(Value),
}

/// The name that a patch binds.
enum Patched {
    Literal(String),
    /// The source calculates the name.
    Any,
    /// A bytes literal is not a name.
    Nothing,
}

#[derive(Default)]
struct Scope {
    parent: usize,
    is_class: bool,
    /// A comprehension. An assignment expression in it binds in the scope around it.
    is_comprehension: bool,
    /// The names that `global` and `nonlocal` give to a scope around this one.
    global: HashSet<String>,
    nonlocal: HashSet<String>,
    bindings: Vec<(String, Binding)>,
    patches: Vec<(Value, Patched)>,
    children: Vec<usize>,
}

/// The text of a string literal: the prefix, the quotation marks, and the
/// escapes are not a part of it. Adjacent literals are one text. An
/// interpolation and `\N{name}` give `None`.
fn literal(node: Node<'_>, source: &[u8]) -> Option<Patched> {
    let mut parts = Vec::new();
    if node.kind() == "concatenated_string" {
        let mut cursor = node.walk();
        parts.extend(
            node.named_children(&mut cursor)
                .filter(|part| !part.is_extra()),
        );
    } else {
        parts.push(node);
    }
    let mut found = String::new();
    for part in parts {
        if part.kind() != "string" {
            return None;
        }
        let mut cursor = part.walk();
        let children: Vec<Node<'_>> = part.children(&mut cursor).collect();
        let (first, last) = (children.first()?, children.last()?);
        if first.kind() != "string_start"
            || last.kind() != "string_end"
            || children.iter().any(|child| child.kind() == "interpolation")
        {
            return None;
        }
        let prefix = String::from_utf8_lossy(&source[first.byte_range()]).to_ascii_lowercase();
        if prefix.contains('b') {
            return Some(Patched::Nothing);
        }
        let content = std::str::from_utf8(&source[first.end_byte()..last.start_byte()]).ok()?;
        let content = if prefix.contains('f') {
            content.replace("{{", "{").replace("}}", "}")
        } else {
            content.to_string()
        };
        if prefix.contains('r') {
            found.push_str(&content);
        } else {
            unescape(&content, &mut found)?;
        }
    }
    Some(Patched::Literal(found))
}

/// Adds the text of a string literal that is not raw.
fn unescape(content: &str, out: &mut String) -> Option<()> {
    let mut characters = content.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        let digits = match characters.next()? {
            '\n' => continue,
            '\r' => {
                characters.next_if_eq(&'\n');
                continue;
            }
            'a' => {
                out.push('\u{7}');
                continue;
            }
            'b' => {
                out.push('\u{8}');
                continue;
            }
            'f' => {
                out.push('\u{c}');
                continue;
            }
            'n' => {
                out.push('\n');
                continue;
            }
            'r' => {
                out.push('\r');
                continue;
            }
            't' => {
                out.push('\t');
                continue;
            }
            'v' => {
                out.push('\u{b}');
                continue;
            }
            'N' => return None,
            'x' => 2,
            'u' => 4,
            'U' => 8,
            octal @ '0'..='7' => {
                let mut code = octal.to_digit(8)?;
                for _ in 0..2 {
                    let Some(digit) = characters.peek().and_then(|next| next.to_digit(8)) else {
                        break;
                    };
                    code = code * 8 + digit;
                    characters.next();
                }
                out.push(char::from_u32(code)?);
                continue;
            }
            same @ ('\\' | '\'' | '"') => {
                out.push(same);
                continue;
            }
            other => {
                out.extend(['\\', other]);
                continue;
            }
        };
        let code: String = characters.by_ref().take(digits).collect();
        if code.len() != digits {
            return None;
        }
        out.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
    }
    Some(())
}

/// The items of a list of targets or values. `None` for a different node.
fn list_items(list: Node<'_>) -> Option<Vec<Node<'_>>> {
    let lists = [
        "pattern_list",
        "tuple_pattern",
        "list_pattern",
        "expression_list",
        "tuple",
        "list",
    ];
    let mut cursor = list.walk();
    lists.contains(&list.kind()).then(|| {
        list.named_children(&mut cursor)
            .filter(|item| !item.is_extra())
            .collect()
    })
}

struct Collector<'a> {
    source: &'a [u8],
    scopes: Vec<Scope>,
}

impl Collector<'_> {
    fn text(&self, node: Node<'_>) -> String {
        String::from_utf8_lossy(&self.source[node.byte_range()]).to_string()
    }

    fn is(&self, node: Node<'_>, texts: &[&str]) -> bool {
        texts
            .iter()
            .any(|text| self.source[node.byte_range()] == *text.as_bytes())
    }

    fn is_builtins_literal(&self, node: Option<Node<'_>>) -> bool {
        node.and_then(|node| literal(node, self.source))
            .is_some_and(|name| matches!(name, Patched::Literal(name) if name == "builtins"))
    }

    /// The value of an expression in the scope `scope`. `None` is a value
    /// that is not the builtins module and not a dictionary of names.
    fn value(&self, node: Node<'_>, scope: usize) -> Option<Value> {
        let mut node = node;
        loop {
            let field = |name| node.child_by_field_name(name);
            match node.kind() {
                "parenthesized_expression" => node = node.named_child(0)?,
                "named_expression" => node = field("value")?,
                "identifier" => return Some(Value::Name(self.text(node))),
                // `builtins.__dict__` has the names of the module.
                "attribute" if self.is(field("attribute")?, &["__dict__"]) => {
                    node = field("object")?;
                }
                "subscript" => {
                    let modules = self.is(field("value")?, &["sys.modules", "modules"]);
                    return (modules && self.is_builtins_literal(field("subscript")))
                        .then_some(Value::Known(BUILTINS));
                }
                "call" => {
                    let function = field("function")?;
                    let arguments = field("arguments")?;
                    let mut cursor = arguments.walk();
                    let first = arguments
                        .named_children(&mut cursor)
                        .find(|argument| !argument.is_extra());
                    let imports = [
                        "__import__",
                        "importlib.import_module",
                        "import_module",
                        "importlib.__import__",
                    ];
                    if self.is(function, &imports) {
                        return self
                            .is_builtins_literal(first)
                            .then_some(Value::Known(BUILTINS));
                    }
                    if self.is(function, &["globals"]) {
                        return Some(Value::Known(GLOBALS));
                    }
                    if !self.is(function, &["vars", "locals"]) {
                        return None;
                    }
                    let Some(first) = first else {
                        return (scope == 0).then_some(Value::Known(GLOBALS));
                    };
                    node = first;
                }
                _ => return None,
            }
        }
    }

    fn name_of(&self, node: Option<Node<'_>>) -> Patched {
        node.and_then(|node| literal(node, self.source))
            .unwrap_or(Patched::Any)
    }

    /// Adds the names and the patches of the targets of a statement. `value`
    /// is the value of a target that is not in a list.
    fn targets(&mut self, target: Node<'_>, value: Option<Value>, scope: usize) {
        let mut pending = vec![(target, value)];
        while let Some((target, value)) = pending.pop() {
            match target.kind() {
                "identifier" => {
                    let value = value.unwrap_or(Value::Known(0));
                    let name = self.text(target);
                    self.scopes[scope]
                        .bindings
                        .push((name, Binding::Value(value)));
                }
                "attribute" => {
                    let object = target.child_by_field_name("object");
                    let object = object.and_then(|object| self.value(object, scope));
                    if let (Some(object), Some(name)) =
                        (object, target.child_by_field_name("attribute"))
                    {
                        let name = Patched::Literal(self.text(name));
                        self.scopes[scope].patches.push((object, name));
                    }
                }
                "subscript" => {
                    let object = target.child_by_field_name("value");
                    if let Some(object) = object.and_then(|object| self.value(object, scope)) {
                        let name = self.name_of(target.child_by_field_name("subscript"));
                        self.scopes[scope].patches.push((object, name));
                    }
                }
                _ => {
                    let mut cursor = target.walk();
                    let parts: Vec<Node<'_>> = target.named_children(&mut cursor).collect();
                    pending.extend(parts.into_iter().map(|part| (part, None)));
                }
            }
        }
    }

    /// `a, b = c, d` gives each target its own value.
    fn assignment(&mut self, node: Node<'_>, scope: usize) {
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        // The value of `a = b = value` is the last value.
        let mut right = node.child_by_field_name("right");
        while let Some(inner) = right.filter(|right| right.kind() == "assignment") {
            right = inner.child_by_field_name("right");
        }
        let lists = list_items(left).zip(right.and_then(list_items));
        if let Some((names, values)) = lists {
            let starred = names
                .iter()
                .chain(&values)
                .any(|item| ["list_splat_pattern", "list_splat"].contains(&item.kind()));
            if names.len() == values.len() && !starred {
                for (name, value) in names.into_iter().zip(values) {
                    let value = self.value(value, scope);
                    self.targets(name, value, scope);
                }
                return;
            }
        }
        let value = right.and_then(|right| self.value(right, scope));
        self.targets(left, value, scope);
    }

    fn parameter(&mut self, parameter: Node<'_>, scope: usize) {
        let default = parameter
            .child_by_field_name("value")
            .and_then(|value| self.value(value, scope));
        let mut name = parameter.child_by_field_name("name").unwrap_or(parameter);
        while name.kind() != "identifier" {
            let Some(inner) = name.named_child(0) else {
                return;
            };
            name = inner;
        }
        let name = self.text(name);
        let value = default.unwrap_or(Value::Known(0));
        self.scopes[scope]
            .bindings
            .push((name, Binding::Default(value)));
    }

    fn visit(&mut self, node: Node<'_>, scope: usize) {
        let field = |name| node.child_by_field_name(name);
        match node.kind() {
            "import_statement" | "import_from_statement" => {
                let from = field("module_name").is_some();
                let mut cursor = node.walk();
                for name in node.children_by_field_name("name", &mut cursor) {
                    let module = name.child_by_field_name("name").unwrap_or(name);
                    let local = match name.child_by_field_name("alias") {
                        Some(alias) => self.text(alias),
                        None => {
                            let text = self.text(module);
                            text.split('.').next().unwrap_or("").to_string()
                        }
                    };
                    let builtins = !from && self.is(module, &["builtins"]);
                    let value = Value::Known(if builtins { BUILTINS } else { 0 });
                    self.scopes[scope]
                        .bindings
                        .push((local, Binding::Value(value)));
                }
            }
            "assignment" => self.assignment(node, scope),
            "named_expression" => {
                let mut around = scope;
                while self.scopes[around].is_comprehension {
                    around = self.scopes[around].parent;
                }
                let value = field("value").and_then(|value| self.value(value, scope));
                if let Some(name) = field("name") {
                    self.targets(name, value, around);
                }
            }
            "augmented_assignment" | "for_statement" | "for_in_clause" => {
                if let Some(left) = field("left") {
                    self.targets(left, None, scope);
                }
            }
            "as_pattern_target" => self.targets(node, None, scope),
            "global_statement" | "nonlocal_statement" => {
                let mut cursor = node.walk();
                let names: Vec<String> = node
                    .named_children(&mut cursor)
                    .map(|name| self.text(name))
                    .collect();
                let scope = &mut self.scopes[scope];
                if node.kind() == "global_statement" {
                    scope.global.extend(names);
                } else {
                    scope.nonlocal.extend(names);
                }
            }
            "parameters" | "lambda_parameters" => {
                let mut cursor = node.walk();
                let parameters: Vec<Node<'_>> = node
                    .named_children(&mut cursor)
                    .filter(|parameter| !parameter.is_extra())
                    .collect();
                for parameter in parameters {
                    self.parameter(parameter, scope);
                }
            }
            "call" => {
                // The text of the function of a long chain of calls has all of
                // the chain before the call.
                if !field("function").is_some_and(|function| self.is(function, &["setattr"])) {
                    return;
                }
                let Some(arguments) = field("arguments") else {
                    return;
                };
                let mut cursor = arguments.walk();
                let mut values = arguments
                    .named_children(&mut cursor)
                    .filter(|argument| !argument.is_extra());
                let object = values.next().and_then(|object| self.value(object, scope));
                if let Some(object) = object {
                    let name = self.name_of(values.next());
                    self.scopes[scope].patches.push((object, name));
                }
            }
            _ => {}
        }
    }

    /// Reads the tree, with one scope for each function, class, and comprehension.
    fn collect(&mut self, root: Node<'_>) {
        let mut stack = vec![(root, 0usize)];
        while let Some((node, around)) = stack.pop() {
            let comprehension = [
                "list_comprehension",
                "set_comprehension",
                "dictionary_comprehension",
                "generator_expression",
            ]
            .contains(&node.kind());
            let is_class = node.kind() == "class_definition";
            let mut scope = around;
            if ["function_definition", "lambda"].contains(&node.kind()) || is_class || comprehension
            {
                if !comprehension {
                    if let Some(name) = node.child_by_field_name("name") {
                        self.targets(name, None, around);
                    }
                }
                scope = self.scopes.len();
                self.scopes.push(Scope {
                    parent: around,
                    is_class,
                    is_comprehension: comprehension,
                    ..Scope::default()
                });
                self.scopes[around].children.push(scope);
            }
            self.visit(node, scope);
            let mut cursor = node.walk();
            stack.extend(node.named_children(&mut cursor).map(|child| (child, scope)));
        }
    }

    /// Moves the bindings of a `global` name to the module, and those of a
    /// `nonlocal` name to the scope around the function. A scope comes after
    /// the scope around it, thus the order from the last scope moves a name
    /// through each level.
    fn move_declared_names(&mut self) {
        for position in (1..self.scopes.len()).rev() {
            let scope = &mut self.scopes[position];
            if scope.global.is_empty() && scope.nonlocal.is_empty() {
                continue;
            }
            let (global, nonlocal) = (
                std::mem::take(&mut scope.global),
                std::mem::take(&mut scope.nonlocal),
            );
            let parent = scope.parent;
            let (mut to_module, mut to_parent, mut own) = (Vec::new(), Vec::new(), Vec::new());
            for binding in std::mem::take(&mut scope.bindings) {
                if global.contains(&binding.0) {
                    to_module.push(binding);
                } else if nonlocal.contains(&binding.0) {
                    to_parent.push(binding);
                } else {
                    own.push(binding);
                }
            }
            scope.bindings = own;
            self.scopes[0].bindings.extend(to_module);
            self.scopes[parent].bindings.extend(to_parent);
        }
    }
}

/// The names that the open scopes bind, with what each can hold. The last
/// entry of a name is the entry of the innermost scope.
#[derive(Default)]
struct Names(HashMap<String, Vec<u8>>);

impl Names {
    /// The builtins module needs no import as `__builtins__`. A name
    /// `builtins` that the file does not bind comes from a wildcard import.
    fn holds(&self, value: &Value) -> u8 {
        match value {
            Value::Known(holds) => *holds,
            Value::Name(name) => match self.0.get(name).and_then(|entries| entries.last()) {
                Some(holds) => *holds,
                None if ["builtins", "__builtins__"].contains(&name.as_str()) => BUILTINS,
                None => 0,
            },
        }
    }

    /// Adds the names of one scope. A name can hold each value that a
    /// statement of the scope gives it, also through a different name of the scope.
    fn open(&mut self, bindings: &[(String, Binding)]) -> Vec<String> {
        let mut held: HashMap<&str, u8> = HashMap::new();
        for (name, _) in bindings {
            held.insert(name, 0);
        }
        // The names that get the value of each name of the scope.
        let mut readers: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut pending: Vec<(&str, u8)> = Vec::new();
        for (name, binding) in bindings {
            match binding {
                Binding::Value(Value::Name(read)) if held.contains_key(read.as_str()) => {
                    readers.entry(read).or_default().push(name);
                }
                Binding::Value(value) | Binding::Default(value) => {
                    pending.push((name, self.holds(value)));
                }
            }
        }
        while let Some((name, holds)) = pending.pop() {
            let known = held.entry(name).or_default();
            if *known | holds == *known {
                continue;
            }
            *known |= holds;
            let holds = *known;
            pending.extend(
                readers
                    .get(name)
                    .into_iter()
                    .flatten()
                    .map(|reader| (*reader, holds)),
            );
        }
        let mut opened: Vec<String> = Vec::with_capacity(held.len());
        for (name, holds) in held {
            self.0.entry(name.to_string()).or_default().push(holds);
            opened.push(name.to_string());
        }
        opened
    }

    fn close(&mut self, opened: Vec<String>) {
        for name in opened {
            if let Some(entries) = self.0.get_mut(&name) {
                entries.pop();
                if entries.is_empty() {
                    self.0.remove(&name);
                }
            }
        }
    }
}

/// The builtins that a Python file binds again. The object of a patch is the
/// builtins module or the dictionary of its names: through an import, an
/// alias, `__import__('builtins')`, `sys.modules['builtins']`, `vars(module)`,
/// or `module.__dict__`. The patch is an assignment to an attribute or an
/// item, or a call of `setattr`. A local name or a parameter hides an alias of
/// the module. An assignment to an item of `globals()` gives the name of the
/// file only, with [`MODULE_GLOBAL`] before it.
pub fn builtin_patches(parsed: &ParseResult) -> BTreeSet<String> {
    enum Step {
        Open(usize),
        Close(Vec<String>),
    }
    let mut collector = Collector {
        source: &parsed.source,
        scopes: vec![Scope::default()],
    };
    collector.collect(parsed.root_node());
    collector.move_declared_names();
    let mut found = BTreeSet::new();
    let mut names = Names::default();
    let mut steps = vec![Step::Open(0)];
    while let Some(step) = steps.pop() {
        let position = match step {
            Step::Open(position) => position,
            Step::Close(opened) => {
                names.close(opened);
                continue;
            }
        };
        let scope = &collector.scopes[position];
        let opened = names.open(&scope.bindings);
        for (object, name) in &scope.patches {
            let holds = names.holds(object);
            let name = match name {
                Patched::Literal(name) => name.as_str(),
                Patched::Any => ANY_BUILTIN,
                Patched::Nothing => continue,
            };
            if holds & BUILTINS != 0 {
                found.insert(name.to_string());
            }
            if holds & GLOBALS != 0 {
                found.insert(format!("{MODULE_GLOBAL}{name}"));
            }
        }
        // A function in a class does not see the names of the class.
        if scope.is_class {
            names.close(opened);
        } else {
            steps.push(Step::Close(opened));
        }
        steps.extend(scope.children.iter().map(|child| Step::Open(*child)));
    }
    found
}
