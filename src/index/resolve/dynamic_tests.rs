//! Names in Python, Ruby, PHP, and ECMAScript that a program binds again, and
//! names that the rules of these languages look up in a special way.

use super::binding_tests::{calls, edges};

/// The certain edges of the receiver calls in the one file `file`. The key of
/// a callee does not have the file.
fn receiver_edges(file: &str, source: &str) -> Vec<String> {
    let prefix = format!("{file}#");
    edges(&[(file, source)], file)
        .into_iter()
        .filter(|row| {
            row.split(' ')
                .next()
                .is_some_and(|callee| callee.contains('.'))
        })
        .map(|row| row.replace(&prefix, ""))
        .collect()
}

const PYTHON: &str = "class A:\n    def __enter__(self) -> 'A':\n        return self\n    def __exit__(self, *a):\n        pass\n    def run(self):\n        pass\nclass B:\n    def __enter__(self) -> 'B':\n        return self\n    def __exit__(self, *a):\n        pass\n    def run(self):\n        pass\nclass AError(Exception):\n    def run(self):\n        pass\nclass BError(Exception):\n    def run(self):\n        pass\n";

fn python(body: &str) -> Vec<String> {
    let body: String = body.lines().map(|line| format!("    {line}\n")).collect();
    receiver_edges(
        "app.py",
        &format!("{PYTHON}def use(c, items, work):\n{body}"),
    )
}

#[test]
fn test_python_use_has_the_type_of_the_last_binding_before_it() {
    let both = ["x.run -> A.run", "x.run -> B.run"];
    let bodies = [
        "x = A()\nx.run()\nx = B()\nx.run()\n",
        "with A() as x:\n    x.run()\nwith B() as x:\n    x.run()\n",
        "x, y = A(), 1\nx.run()\nx, y = B(), 2\nx.run()\n",
        "(x := A())\nx.run()\n(x := B())\nx.run()\n",
        "for i in items:\n    x = A()\n    x.run()\n    x = B()\n    x.run()\n",
        "x = A()\nwith work:\n    x.run()\n    x = B()\nx.run()\n",
        "x = None\nx = A()\nx.run()\nx = B()\nx.run()\n",
    ];
    for body in bodies {
        assert_eq!(python(body), both, "{body}");
    }
}

#[test]
fn test_python_handler_names_have_the_type_of_their_clause() {
    let body = "try:\n    work()\nexcept AError as e:\n    e.run()\nexcept BError as e:\n    e.run()\ntry:\n    work()\nexcept BError as e:\n    e.run()\n";
    let expected = [
        "e.run -> AError.run",
        "e.run -> BError.run",
        "e.run -> BError.run",
    ];
    assert_eq!(python(body), expected);
    // A new value in the clause replaces the exception, and after the clause
    // the name is not bound.
    let body =
        "e = A()\ntry:\n    work()\nexcept AError as e:\n    e = B()\n    e.run()\ne.run()\n";
    assert_eq!(python(body), ["e.run -> B.run", "e.run"]);
}

#[test]
fn test_python_swap_exchanges_the_types() {
    let body = "a = A()\nb = B()\na, b = b, a\na.run()\nb.run()\n";
    assert_eq!(python(body), ["a.run -> B.run", "b.run -> A.run"]);
}

#[test]
fn test_python_use_that_can_see_two_types_has_no_edge() {
    let bodies = [
        "x = A()\nif c:\n    x = B()\nx.run()\n",
        "if c:\n    x = A()\nelse:\n    x = B()\nx.run()\n",
        "x = A()\nfor i in items:\n    x.run()\n    x = B()\n",
        "x = A()\nwhile c:\n    x.run()\n    x = B()\n",
        "x = A()\nx = c\nx.run()\n",
        "x = A()\nf = lambda: x.run()\nx = B()\nf()\n",
        "x = A()\ntry:\n    x = B()\nexcept AError:\n    x.run()\n",
        "x = A()\nfor x in items:\n    pass\nx.run()\n",
        "x = A()\nx, y = work()\nx.run()\n",
    ];
    for body in bodies {
        assert_eq!(python(body), ["x.run"], "{body}");
    }
    // One type in all the bindings is certain.
    let one = "x = None\nif c:\n    x = A()\nelse:\n    x = A()\nx.run()\n";
    assert_eq!(python(one), ["x.run -> A.run"]);
}

#[test]
fn test_values_of_two_types_with_one_parent_method_have_an_edge() {
    let python_source = "class Base:\n    def run(self):\n        pass\nclass A(Base):\n    pass\nclass B(Base):\n    def own(self):\n        pass\ndef use(c):\n    if c:\n        x = A()\n    else:\n        x = B()\n    x.run()\n    x.own()\n";
    assert_eq!(
        receiver_edges("app.py", python_source),
        ["x.run -> Base.run", "x.own"]
    );
}

#[test]
fn test_python_annotation_is_the_type_of_a_value_that_is_not_known() {
    let edge = "x.run -> A.run";
    assert_eq!(python("x: A\nx = c\nx.run()\n"), [edge]);
    assert_eq!(python("x: A = A()\nx = B()\nx.run()\n"), ["x.run -> B.run"]);
}

const RUBY: &str = "class A\n  def run; end\nend\nclass B\n  def run; end\nend\nclass AError < StandardError\n  def run; end\nend\nclass BError < StandardError\n  def run; end\nend\n";

fn ruby(body: &str) -> Vec<String> {
    let body: String = body.lines().map(|line| format!("  {line}\n")).collect();
    let source = format!("{RUBY}def use(c, items)\n{body}end\n");
    receiver_edges("app.rb", &source)
        .into_iter()
        .filter(|row| row.contains(".run"))
        .collect()
}

#[test]
fn test_ruby_use_has_the_type_of_the_last_binding_before_it() {
    let both = ["x.run -> A.run", "x.run -> B.run"];
    let bodies = [
        "x = A.new\nx.run\nx = B.new\nx.run\n",
        "x, y = A.new, 1\nx.run\nx, y = B.new, 2\nx.run\n",
        "items.each do |i|\n  x = A.new\n  x.run\nend\nitems.each do |i|\n  x = B.new\n  x.run\nend\n",
        "while c\n  x = A.new\n  x.run\n  x = B.new\n  x.run\nend\n",
        "x = A.new\nx.run\nx = B.new if c || true\nx = B.new\nx.run\n",
    ];
    for body in bodies {
        assert_eq!(ruby(body), both, "{body}");
    }
    let swap = "a = A.new\nb = B.new\na, b = b, a\na.run\nb.run\n";
    assert_eq!(ruby(swap), ["a.run -> B.run", "b.run -> A.run"]);
}

#[test]
fn test_ruby_rescue_names_have_the_type_of_their_clause() {
    let body = "begin\n  work\nrescue AError => e\n  e.run\nrescue BError => e\n  e.run\nend\nbegin\n  work\nrescue BError => e\n  e.run\nend\ne.run\n";
    let expected = [
        "e.run -> AError.run",
        "e.run -> BError.run",
        "e.run -> BError.run",
        "e.run",
    ];
    assert_eq!(ruby(body), expected);
}

#[test]
fn test_ruby_use_that_can_see_two_types_has_no_edge() {
    let bodies = [
        "x = A.new\nx = B.new if c\nx.run\n",
        "if c\n  x = A.new\nelse\n  x = B.new\nend\nx.run\n",
        "x = A.new\nitems.each do |i|\n  x = B.new\nend\nx.run\n",
        "x = A.new\nwhile c\n  x.run\n  x = B.new\nend\n",
        "x = A.new\nf = -> { x.run }\nx = B.new\nf.call\n",
        "x = A.new\nbegin\n  x = B.new\nrescue AError\n  x.run\nend\n",
        "x = A.new\nx = c\nx.run\n",
    ];
    for body in bodies {
        assert_eq!(ruby(body), ["x.run"], "{body}");
    }
    let one = "x = nil\nx ||= A.new\nx.run\n";
    assert_eq!(ruby(one), ["x.run -> A.run"]);
}

const PHP: &str = "<?php\nclass A {\n    function run() {}\n}\nclass B {\n    function run() {}\n}\nclass AError extends Exception {\n    function run() {}\n}\nclass BError extends Exception {\n    function run() {}\n}\n";

fn php(body: &str) -> Vec<String> {
    receiver_edges(
        "app.php",
        &format!("{PHP}function used($c, $items) {{\n{body}}}\n"),
    )
}

#[test]
fn test_php_use_has_the_type_of_the_last_binding_before_it() {
    let both = ["$x.run -> A.run", "$x.run -> B.run"];
    let bodies = [
        "$x = new A();\n$x->run();\n$x = new B();\n$x->run();\n",
        "foreach ($items as $i) {\n$x = new A();\n$x->run();\n$x = new B();\n$x->run();\n}\n",
        "$f = array_map(function ($i) {\n$x = new A();\n$x->run();\n}, $items);\n$x = new B();\n$x->run();\n",
    ];
    for body in bodies {
        assert_eq!(php(body), both, "{body}");
    }
}

#[test]
fn test_php_use_that_can_see_two_types_has_no_edge() {
    let bodies = [
        "$x = new A();\nif ($c) {\n$x = new B();\n}\n$x->run();\n",
        "$x = new A();\nif ($c) $x = new B();\n$x->run();\n",
        "$x = new A();\nwhile ($c) {\n$x->run();\n$x = new B();\n}\n",
        "$x = new A();\nforeach ($items as $x) {\n$x->run();\n}\n",
        "$x = new A();\n[$x, $y] = $items;\n$x->run();\n",
        "$x = new A();\n$x = $c;\n$x->run();\n",
        "$x = new A();\n$x = &$c;\n$x->run();\n",
    ];
    for body in bodies {
        assert_eq!(php(body), ["$x.run"], "{body}");
    }
    let one = "$x = null;\n$x ??= new A();\n$x->run();\n";
    assert_eq!(php(one), ["$x.run -> A.run"]);
}

const ECMA: &str = "class A {\n  run() {}\n}\nclass B {\n  run() {}\n}\n";
const ECMA_FILES: [&str; 4] = ["app.js", "app.jsx", "app.ts", "app.tsx"];

fn ecma(file: &str, body: &str) -> Vec<String> {
    let body = format!("{ECMA}function use(c, items) {{\n{body}}}\n");
    receiver_edges(file, &body)
        .into_iter()
        .filter(|row| row.contains(".run"))
        .collect()
}

#[test]
fn test_ecma_use_has_the_type_of_the_last_value_before_it() {
    let both = ["x.run -> A.run", "x.run -> B.run"];
    let bodies = [
        "let x;\nx = new A();\nx.run();\nx = new B();\nx.run();\n",
        "var x = new A();\nx.run();\nvar x = new B();\nx.run();\n",
        "items.map(function () {\nvar x = new A();\nx.run();\n});\nitems.map(function () {\nvar x = new B();\nx.run();\n});\n",
        "for (const i of items) {\nlet x = new A();\nx.run();\nx = new B();\nx.run();\n}\n",
    ];
    for file in ECMA_FILES {
        for body in bodies {
            // An untyped declaration without a value takes each type.
            assert_eq!(ecma(file, body), both, "{file} {body}");
        }
    }
}

#[test]
fn test_ecma_use_that_can_see_two_types_has_no_edge() {
    let bodies = [
        "let x = new A();\nif (c) {\nx = new B();\n}\nx.run();\n",
        "let x = new A();\nif (c) x = new B();\nx.run();\n",
        "let x = new A();\nconst f = () => x.run();\nx = new B();\nf();\n",
        "let x = new A();\nconst f = () => {\nx = new B();\n};\nf();\nx.run();\n",
        "let x = new A();\nfunction f() {\nx = new B();\n}\nf();\nx.run();\n",
        "let x = new A();\nwhile (c) {\nx.run();\nx = new B();\n}\n",
        "let x = new A();\nswitch (c) {\ncase 1:\nx = new B();\n}\nx.run();\n",
    ];
    for file in ECMA_FILES {
        for body in bodies {
            assert_eq!(ecma(file, body), ["x.run"], "{file} {body}");
        }
    }
    let unknown = [
        "let x = new A();\nx = c;\nx.run();\n",
        "let x = new A();\n[x] = items;\nx.run();\n",
        "let x = new A();\nfor (x of items) {}\nx.run();\n",
    ];
    for body in unknown {
        for file in ["app.js", "app.jsx"] {
            assert_eq!(ecma(file, body), ["x.run"], "{file} {body}");
        }
        // The first value gives the type of a TypeScript name.
        for file in ["app.ts", "app.tsx"] {
            assert_eq!(ecma(file, body), ["x.run -> A.run"], "{file} {body}");
        }
    }
    let declared = "let x: A = c;\nx.run();\nx = items;\nx.run();\n";
    let run = "x.run -> A.run";
    assert_eq!(ecma("app.ts", declared), [run, run]);
}

#[test]
fn test_a_write_through_an_exported_variable_of_a_module_is_seen() {
    let store = |more: &str| format!("{ECMA}export let x = new A();\n{more}");
    let app = "import { x } from './store';\nfunction use() {\n  x.run();\n}\n";
    for (more, expected) in [
        ("", "x.run -> store.js#A.run"),
        ("export function reset() {\n  x = new B();\n}\n", "x.run"),
    ] {
        let source = store(more);
        let files = [("store.js", source.as_str()), ("app.js", app)];
        assert_eq!(edges(&files, "app.js"), [expected]);
    }
}

fn php_rows(files: &[(&str, &str)]) -> Vec<String> {
    edges(files, "src/app.php")
}

#[test]
fn test_php_import_selects_the_class_for_each_case_of_the_name() {
    let class = "<?php\nnamespace App\\Db;\nclass Url {\n    function build() {}\n    static function make() {}\n}\n";
    // PHP does not compare the case of a class name.
    let own = "<?php\nnamespace App;\nuse App\\Db\\URL;\nfunction f(URL $y) {\n    $u = new URL();\n    $u->build();\n    $y->build();\n    url::make();\n}\n";
    let key = |name: &str| format!("src/Url.php#App\\Db::Url.{name}");
    let files = [("src/Url.php", class), ("src/app.php", own)];
    let rows = php_rows(&files);
    let edge = |callee: &str, name: &str| {
        let row = rows.iter().find(|row| row.starts_with(callee));
        row.is_some_and(|row| row.contains("src/Url.php#") && row.ends_with(name))
    };
    assert!(edge("$u.build", "build"), "{rows:?} {}", key("build"));
    assert!(edge("$y.build", "build"), "{rows:?}");
    assert!(edge("url", "make"), "{rows:?}");
    // The import names a class of a package.
    let other = own.replace("App\\Db\\URL", "GuzzleHttp\\URL");
    let files = [("src/Url.php", class), ("src/app.php", other.as_str())];
    let rows = calls(&files, "src/app.php");
    assert!(
        !rows
            .iter()
            .any(|row| row.contains("src/Url.php") && row.contains("UniqueCandidate")),
        "{rows:?}"
    );
}

#[test]
fn test_php_name_starts_at_its_namespace() {
    for class in ["Pdo", "PDO"] {
        let own = format!(
            "<?php\nnamespace App\\Db;\nclass {class} {{\n    function __construct() {{}}\n    function query() {{}}\n}}\nfunction local() {{\n    $p = new PDO();\n    $p->query();\n}}\n"
        );
        let app = "<?php\nnamespace App;\nfunction f(\\PDO $q, Db\\PDO $r) {\n    $p = new \\PDO('x');\n    $p->query();\n    $q->query();\n    $r->query();\n    $n = new PDO();\n    $n->query();\n}\n";
        let files = [("src/Pdo.php", own.as_str()), ("src/app.php", app)];
        let edges_of = |file: &str| -> Vec<String> {
            edges(&files, file)
                .into_iter()
                .filter(|row| row.contains(" -> "))
                .map(|row| row.split(' ').next().unwrap_or_default().to_string())
                .collect()
        };
        assert_eq!(edges_of("src/app.php"), ["$r.query"], "{class}");
        assert_eq!(edges_of("src/Pdo.php"), ["PDO", "$p.query"], "{class}");
    }
}

#[test]
fn test_php_absolute_function_name_is_in_the_global_namespace() {
    let app = "<?php\nnamespace Safe;\nfunction json_encode($value) {\n    return \\json_encode($value);\n}\nfunction f() {\n    json_encode(1);\n    \\helper();\n    \\Safe\\f();\n    namespace\\f();\n}\n";
    let files = [
        ("src/app.php", app),
        ("src/helper.php", "<?php\nfunction helper() {}\n"),
    ];
    let rows = php_rows(&files);
    let targets: Vec<Option<&str>> = rows
        .iter()
        .map(|row| row.split_once('#').map(|(_, key)| key))
        .collect();
    assert_eq!(targets[0], None, "{rows:?}");
    assert!(
        targets[1..]
            .iter()
            .zip(["json_encode", "helper", "f", "f"])
            .all(|(target, name)| target.is_some_and(|target| target.ends_with(name))),
        "{rows:?}"
    );
}

#[test]
fn test_php_parent_class_is_the_class_with_the_full_name() {
    let own = "<?php\nnamespace App;\nclass Base {\n    function run() {}\n}\nclass Item extends \\Lib\\Base {\n    function go() {\n        $this->run();\n    }\n}\nclass Own extends \\App\\Base {\n    function go() {\n        $this->run();\n    }\n}\n";
    let rows = edges(&[("app.php", own)], "app.php");
    let certain = rows.iter().filter(|row| row.contains(" -> ")).count();
    assert_eq!((rows.len(), certain), (2, 1), "{rows:?}");
}

#[test]
fn test_php_anonymous_class_is_not_a_construct_of_its_method() {
    for (method, class) in [("Job", "Job"), ("job", "Job")] {
        for head in ["new class", "new class(1)", "new class(1) extends Base"] {
            let source = format!(
                "<?php\nclass Base {{\n}}\nclass {class} {{\n    function __construct() {{}}\n}}\nfunction f() {{\n    return {head} {{\n        function {method}() {{}}\n    }};\n}}\n"
            );
            assert_eq!(
                calls(&[("app.php", source.as_str())], "app.php"),
                Vec::<String>::new(),
                "{source}"
            );
        }
    }
}

const LIB: (&str, &str) = ("lib.py", "def helper():\n    pass\n");

fn helper_rows(body: &str) -> Vec<String> {
    calls(&[LIB, ("app.py", body)], "app.py")
        .into_iter()
        .filter(|row| row.starts_with("helper"))
        .map(|row| row.replace("LexicalScope ", ""))
        .collect()
}

#[test]
fn test_python_import_and_definition_in_one_function() {
    let fallback = |module: &str| {
        format!("def f():\n    try:\n        from {module} import helper\n    except ImportError:\n        def helper():\n            pass\n    helper()\n")
    };
    assert_eq!(
        helper_rows(&fallback("outside")),
        ["helper UniqueCandidate [app.py#f.helper]"]
    );
    assert_eq!(
        helper_rows(&fallback("lib")),
        ["helper Ambiguous [app.py#f.helper, lib.py#helper]"]
    );
    let values = [
        "def f(x):\n    try:\n        from lib import helper\n    except ImportError:\n        helper = x\n    helper()\n",
        "def f(helper):\n    if helper is None:\n        from lib import helper\n    helper()\n",
    ];
    for body in values {
        assert_eq!(helper_rows(body), ["helper Unresolved - []"], "{body}");
    }
    let alone = [
        "def f():\n    from lib import helper\n    helper()\n",
        "def f():\n    try:\n        from lib import helper\n    except ImportError:\n        helper = None\n    helper()\n",
    ];
    for body in alone {
        let rows = helper_rows(body);
        assert_eq!(
            rows,
            ["helper UniqueCandidate ImportedName [lib.py#helper]"]
        );
    }
}

#[test]
fn test_ruby_and_ecma_definition_with_a_function_import() {
    // ECMAScript has the same scope rule for `require` in a function.
    let lib = ("lib.js", "exports.helper = function helper() {};\n");
    let alone = "function f() {\n  const { helper } = require('./lib');\n  helper();\n}\n";
    let rows = edges(&[lib, ("app.js", alone)], "app.js");
    assert!(
        rows.iter().any(|row| row.starts_with("helper -> lib.js#")),
        "{rows:?}"
    );
}

#[test]
fn test_python_class_body_names_are_not_in_scope_in_methods() {
    let bindings = [
        "from outside import helper",
        "helper, other = make(), 1",
        "helper = make()",
    ];
    for binding in bindings {
        let app = format!(
            "def helper():\n    pass\n\n\ndef make():\n    pass\n\n\nclass Box:\n    {binding}\n    value = helper()\n\n    def run(self):\n        helper()\n        return lambda: helper()\n"
        );
        let rows = edges(&[("app.py", app.as_str())], "app.py");
        let rows: Vec<&String> = rows
            .iter()
            .filter(|row| row.starts_with("helper"))
            .collect();
        let edge = "helper -> app.py#helper";
        assert_eq!(rows, ["helper", edge, edge], "{binding}");
    }
}

#[test]
fn test_python_method_reads_the_type_of_a_module_name() {
    let app = "class A:\n    def run(self):\n        pass\nclass B:\n    def run(self):\n        pass\nx = A()\nclass Box:\n    x = B()\n    x.run()\n    def go(self):\n        x.run()\n";
    assert_eq!(
        receiver_edges("app.py", app),
        ["x.run -> B.run", "x.run -> A.run"]
    );
}

fn aliases(files: &[(&str, &str)]) -> Vec<String> {
    let last = files[files.len() - 1].0;
    edges(files, last)
        .into_iter()
        .filter(|row| row.contains("plain"))
        .collect()
}

#[test]
fn test_ruby_alias_names_the_method_at_the_alias() {
    let caller = "class Use\n  def go\n    s = Sub.new\n    s.plain\n  end\nend\n";
    let parent = "class Store\n  def fetch; end\nend\n";
    // The class defines the method of its parent again after the alias.
    let sub = "class Sub < Store\n  alias_method :plain, :fetch\n  def fetch; end\nend\n";
    let files = [("a.rb", parent), ("b.rb", sub), ("c.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> a.rb#Store.fetch"]);
    // One class body defines the method two times.
    let twice = "class Sub\n  def fetch; end\n  alias plain fetch\n  def fetch; end\nend\n";
    let files = [("b.rb", twice), ("c.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.fetch"]);
    let before = "class Sub\n  def fetch; end\n  def fetch; end\n  alias plain fetch\nend\n";
    let files = [("b.rb", before), ("c.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.fetch~2"]);
    // A different file opens the class again.
    let own = "class Sub\n  def fetch; end\n  alias plain fetch\nend\n";
    let again = "class Sub\n  def fetch; end\nend\n";
    let files = [("b.rb", own), ("d.rb", again), ("z.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.fetch"]);
    let only = "class Sub\n  alias plain fetch\nend\n";
    let files = [("b.rb", only), ("d.rb", again), ("z.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> d.rb#Sub.fetch"]);
    // Two files give the method. The edge stays on the alias.
    let files = [
        ("b.rb", only),
        ("d.rb", again),
        ("e.rb", again),
        ("z.rb", caller),
    ];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.plain"]);
    // The class of a different file has only the later definition of this file.
    let later = "class Sub\n  alias plain fetch\n  def fetch; end\nend\n";
    let other = "class Sub\n  def other; end\nend\n";
    let files = [("b.rb", later), ("d.rb", other), ("z.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.plain"]);
}

/// `Kernel` has the methods of Ruby, thus a definition in a different file is
/// not the only method that the alias can name.
#[test]
fn test_ruby_alias_in_a_core_module_names_no_method_of_a_different_file() {
    let one = "module Kernel\n  alias_method :first_load, :load\n  def load(file)\n    first_load(file)\n  end\nend\n";
    let two = "module Kernel\n  def load(file)\n  end\nend\n";
    let rows = edges(&[("a.rb", one), ("b.rb", two)], "a.rb");
    assert!(
        rows.contains(&"first_load -> a.rb#Kernel.first_load".to_string()),
        "{rows:?}"
    );
}

/// `class << self` in a core class has the definition before the alias.
#[test]
fn test_ruby_alias_in_a_singleton_class_names_a_method_of_the_class() {
    let time = "class Time\n  class << self\n    def plain_with(value)\n    end\n    alias_method :plain_without, :plain\n    alias_method :plain, :plain_with\n  end\nend\n";
    let caller = "class Use\n  def go\n    Time.plain(1)\n    Time.plain_without(1)\n  end\nend\n";
    let files = [("a.rb", time), ("z.rb", caller)];
    let expected = [
        "Time.plain -> a.rb#Time.plain_with",
        "Time.plain_without -> a.rb#Time.plain_without",
    ];
    assert_eq!(aliases(&files), expected);
    // An alias for the instances does not name a method of the class.
    let sub = "class Sub\n  def self.fetch\n  end\n  alias plain fetch\nend\n";
    let caller = "class Use\n  def go\n    s = Sub.new\n    s.plain\n  end\nend\n";
    let files = [("b.rb", sub), ("z.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.plain"]);
}

#[test]
fn test_ruby_alias_cycle_gives_the_first_name() {
    let source = "class Sub\n  alias b a\n  alias a b\n  alias c none\n  def go\n    a\n    b\n    c\n  end\nend\n";
    let rows = edges(&[("a.rb", source)], "a.rb");
    for row in rows.iter().filter(|row| row.contains(" -> ")) {
        let (callee, key) = row.split_once(" -> ").unwrap_or_default();
        assert_eq!(key, format!("a.rb#Sub.{callee}"), "{rows:?}");
    }
}

/// The source of a class with a chain of `count` aliases and a call of each.
fn alias_chain(count: usize) -> String {
    let mut source = String::from("class Sub\n  def a0; end\n");
    for index in 1..=count {
        source.push_str(&format!("  alias a{index} a{}\n", index - 1));
    }
    source.push_str("  def go\n");
    for index in 1..=count {
        source.push_str(&format!("    a{index}()\n"));
    }
    source.push_str("  end\nend\n");
    source
}

#[test]
fn test_a_chain_of_ruby_aliases_has_one_target() {
    let source = alias_chain(200);
    let rows = edges(&[("a.rb", source.as_str())], "a.rb");
    let targets: Vec<&str> = rows
        .iter()
        .filter_map(|row| row.split_once(" -> "))
        .map(|(_, target)| target)
        .collect();
    assert!(targets.len() >= 200, "{rows:?}");
    assert!(
        targets.iter().all(|target| *target == "a.rb#Sub.a0"),
        "{rows:?}"
    );
}

/// `count` statements that bind one name, each with a use after it.
fn rebound(count: usize, open: &str, bind: &str, close: &str) -> String {
    let mut source = String::from(open);
    for _ in 0..count {
        source.push_str(bind);
    }
    source.push_str(close);
    source
}

/// Makes the text of a file with a number of statements.
type Source = fn(usize) -> String;

#[test]
#[ignore = "timing: run in release"]
fn timing_names_with_many_bindings_and_alias_chains_are_linear() {
    let sources: [(&str, &str, Source); 8] = [
        ("aliases", "a.rb", alias_chain),
        ("python statements", "a.py", |count| {
            rebound(
                count,
                &format!("{PYTHON}def use(c):\n"),
                "    x = A()\n    x.run()\n",
                "",
            )
        }),
        ("python null values", "a.py", |count| {
            rebound(
                count,
                &format!("{PYTHON}def use(c):\n"),
                "    x = None\n    x.run()\n",
                "",
            )
        }),
        ("python branches", "a.py", |count| {
            rebound(
                count,
                &format!("{PYTHON}def use(c):\n"),
                "    if c:\n        x = A()\n    x.run()\n",
                "",
            )
        }),
        ("python loop", "a.py", |count| {
            rebound(
                count,
                &format!("{PYTHON}def use(c):\n  while c:\n"),
                "    x = x.run()\n",
                "",
            )
        }),
        ("ruby blocks", "a.rb", |count| {
            rebound(
                count,
                &format!("{RUBY}def use(items)\n"),
                "  items.each do |i|\n    x = A.new\n    x.run\n  end\n",
                "end\n",
            )
        }),
        ("javascript writes", "a.js", |count| {
            rebound(
                count,
                &format!("{ECMA}let x = new A();\n"),
                "items.map(function () {\n  x = new B();\n  x.run();\n});\n",
                "",
            )
        }),
        ("php writes", "a.php", |count| {
            rebound(
                count,
                &format!("{PHP}function used($c) {{\n"),
                "if ($c) { $x = new A(); }\n$x->run();\n",
                "}\n",
            )
        }),
    ];
    for (name, file, source) in sources {
        crate::index::timing::assert_scales_linearly(name, 1_000, |count| {
            let text = source(count);
            let files = [(file, text.as_str())];
            let started = crate::index::timing::Stopwatch::start();
            let (mut facts, manifests) =
                crate::index::imports::testing::index_with_manifests(&files);
            super::resolve_references_with(&mut facts, &manifests);
            started.elapsed()
        });
    }
}

/// A function value without a name has no symbol. A function in it has the
/// file as its container, and the block tells where its name is visible.
#[test]
fn test_function_in_a_function_value_without_a_name_is_the_callee() {
    let source = "suite('x', () => {\n  const pause = (n) => n;\n  class Client {\n    init() { pause(1); }\n  }\n  function near() { pause(2); }\n  pause(3);\n});\n";
    for file in ["a.js", "a.jsx", "a.ts", "a.tsx"] {
        let rows = edges(&[(file, source)], file);
        let found = rows.iter().filter(|row| row.starts_with("pause -> "));
        assert_eq!(found.count(), 3, "{file}: {rows:?}");
    }
    // The nearest block selects one of two functions with the name.
    let two = "suite(() => {\n  const f = () => 1;\n  f();\n});\nsuite(() => {\n  const f = () => 2;\n  f();\n});\n";
    let mut rows = edges(&[("a.js", two)], "a.js");
    rows.retain(|row| row != "suite");
    assert_eq!(rows, ["f -> a.js#f", "f -> a.js#f~2"]);
    // A different value, a parameter, and a name in the function itself.
    for source in [
        "suite((g) => {\n  let f = () => 1;\n  f = g;\n  f();\n});\n",
        "suite(() => {\n  const f = () => 1;\n  each((f) => { f(); });\n});\n",
        "suite(() => {\n  const f = () => { each((g) => { const f = g; f(); }); };\n});\n",
    ] {
        let rows = edges(&[("a.js", source)], "a.js");
        assert!(!rows.iter().any(|row| row.starts_with("f -> ")), "{rows:?}");
    }
}

#[test]
fn test_typescript_name_with_a_null_value_keeps_its_declared_type() {
    let source = "class A { run() {} }\nexport let x: A | null = null;\nset(v => { x = v; });\nexport const use = () => { x && x.run(); };\n";
    let rows = edges(&[("a.ts", source)], "a.ts");
    assert!(
        rows.contains(&"x.run -> a.ts#A.run".to_string()),
        "{rows:?}"
    );
}

#[test]
fn test_python_import_of_a_global_name_is_an_import_of_the_file() {
    let files = [
        ("codec.py", "def dumps(x):\n    pass\n"),
        (
            "app.py",
            "def load():\n    global codec\n    import codec\n\ndef use():\n    codec.dumps(1)\n",
        ),
        (
            "own.py",
            "def load():\n    import codec\n\ndef use():\n    codec.dumps(1)\n",
        ),
    ];
    assert_eq!(edges(&files, "app.py"), ["codec.dumps -> codec.py#dumps"]);
    let own = edges(&files, "own.py");
    assert!(!own.iter().any(|row| row.contains("codec.py")), "{own:?}");
}

#[test]
fn test_ruby_variable_of_a_block_is_not_visible_in_a_different_block() {
    let source = "class Item\n  def size\n  end\nend\nclass Other\n  def size\n  end\nend\nclass Suite\n  def found\n    Item.new\n  end\n  test 'a' do\n    found = Other.new\n    each { found.size }\n  end\n  test 'b' do\n    found.size\n  end\nend\n";
    let rows = receiver_edges("a.rb", source);
    let sizes: Vec<&String> = rows
        .iter()
        .filter(|row| row.starts_with("found.size"))
        .collect();
    // The second receiver is a call of the method, whose result has no type here.
    assert_eq!(
        sizes,
        ["found.size -> Other.size", "found.size"],
        "{rows:?}"
    );
    // A block writes the variable around it.
    let outer = "class A\n  def run\n  end\nend\nclass B\n  def run\n  end\nend\ndef use(items)\n  x = nil\n  items.each { x = A.new }\n  x.run\n  items.each { y = B.new }\n  y.run\nend\n";
    let rows = receiver_edges("a.rb", outer);
    assert!(rows.contains(&"x.run -> A.run".to_string()), "{rows:?}");
    assert!(
        !rows.iter().any(|row| row.starts_with("y.run ->")),
        "{rows:?}"
    );
}

#[test]
fn test_php_variable_of_a_function_value_is_not_visible_outside_it() {
    let rows = php("$f = function () {\n$x = new A();\n$x->run();\n};\n$x->run();\n");
    assert_eq!(rows, ["$x.run -> A.run", "$x.run"]);
}

#[test]
fn test_php_function_value_writes_a_variable_that_it_captures_by_reference() {
    // `$f = function` has a symbol, and an argument has none.
    for (open, close) in [("$f = ", ";"), ("array_map(", ", $items);")] {
        let write = format!("{open}function ($a) use (&$x) {{\n$x = new A();\n}}{close}\n");
        let one = format!("{write}$x->run();\n");
        assert_eq!(php(&one), ["$x.run -> A.run"], "{one}");
        let two = format!("$x = new B();\n{one}");
        assert_eq!(php(&two), ["$x.run"], "{two}");
        let last = format!("{write}$x = new B();\n$x->run();\n");
        assert_eq!(php(&last), ["$x.run -> B.run"], "{last}");
        let nested =
            format!("$x = new B();\n$g = function () use (&$x) {{\n{write}}};\n$x->run();\n");
        assert_eq!(php(&nested), ["$x.run"], "{nested}");
        let inner =
            format!("array_map(function () {{\n$x = new B();\n{write}$x->run();\n}}, $items);\n");
        assert_eq!(php(&inner), ["$x.run"], "{inner}");
    }
    let own = "$x = new B();\n$f = function () use (&$x) {\narray_map(function () {\n$x = new A();\n}, $items);\n};\n$x->run();\n";
    assert_eq!(php(own), ["$x.run -> B.run"]);
    let copy =
        "$x = new B();\n$f = function ($a) use ($x) {\n$x = new A();\n$x->run();\n};\n$x->run();\n";
    assert_eq!(php(copy), ["$x.run -> A.run", "$x.run -> B.run"]);
}

/// The first use of a name in each file fills a cache. A thread that fills a
/// cache must not start a different resolution, which can wait for the cache.
#[test]
fn test_threads_that_resolve_many_files_do_not_wait_for_each_other() {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let body = "def use(c):\n    x = A()\n    x.run()\n    x = B()\n    x.run()\n";
        let source = format!("{PYTHON}{body}");
        let names: Vec<String> = (0..64).map(|file| format!("m{file}.py")).collect();
        let files: Vec<(&str, &str)> = names
            .iter()
            .map(|name| (name.as_str(), source.as_str()))
            .collect();
        for _ in 0..300 {
            let _ = sender.send(edges(&files, "m0.py").len());
        }
    });
    let limit = std::time::Duration::from_secs(120);
    let mut counts = Vec::new();
    while counts.len() < 300 {
        let count = receiver.recv_timeout(limit);
        counts.push(count.expect("the resolution ends"));
    }
    assert!(counts.iter().all(|count| *count == counts[0]), "{counts:?}");
}
