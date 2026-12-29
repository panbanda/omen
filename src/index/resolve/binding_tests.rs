//! What a name binds at a call: an import, a local name, or a member.

use super::testing::rows;

/// The rows of `file` without the line and the key of the caller:
/// `callee status basis [candidate keys]`.
fn calls(files: &[(&str, &str)], file: &str) -> Vec<String> {
    rows(files, file)
        .into_iter()
        .map(|row| match row.split_once('>') {
            Some((_, call)) => call.to_string(),
            None => row,
        })
        .collect()
}

/// The certain edges of `file`: `callee -> key`, and `callee` alone for a call
/// without one certain callee.
fn edges(files: &[(&str, &str)], file: &str) -> Vec<String> {
    calls(files, file)
        .into_iter()
        .map(|row| {
            let mut parts = row.split_whitespace();
            let callee = parts.next().unwrap_or_default();
            match parts.next() {
                Some("UniqueCandidate") => {
                    let key = row.rsplit_once('[').map_or("", |(_, key)| key);
                    format!("{callee} -> {}", key.trim_end_matches(']'))
                }
                _ => callee.to_string(),
            }
        })
        .collect()
}

#[test]
fn test_python_import_of_a_submodule_binds_the_module() {
    let core = (
        "pkg/core.py",
        "def go():\n    pass\n\n\ndef core():\n    pass\n",
    );
    let app = "from pkg import core\nfrom pkg import core as c\n\n\ndef run():\n    core.go()\n    c.go()\n    core()\n";
    let files = [
        ("pkg/__init__.py", "from . import core\n"),
        core,
        ("app.py", app),
        (
            "pkg/other.py",
            "from . import core\nfrom . import core as c\n\n\ndef run():\n    core.go()\n    c.go()\n",
        ),
        ("again.py", "from app import core\n\n\ndef run():\n    core.go()\n    core()\n"),
    ];
    let module = |name: &str| format!("{name}.go UniqueCandidate ImportedModule [pkg/core.py#go]");
    assert_eq!(
        calls(&files, "app.py"),
        [
            module("core"),
            module("c"),
            "core Unresolved - []".to_string()
        ]
    );
    assert_eq!(calls(&files, "pkg/other.py"), [module("core"), module("c")]);
    assert_eq!(
        calls(&files, "again.py"),
        [module("core"), "core Unresolved - []".to_string()]
    );
}

#[test]
fn test_python_import_of_a_name_that_the_package_defines_is_not_the_submodule() {
    let core = (
        "pkg/core.py",
        "def go():\n    pass\n\n\ndef core():\n    pass\n",
    );
    let app = (
        "app.py",
        "from pkg import core\n\n\ndef run():\n    core.go()\n    core()\n",
    );
    for package in [
        "from .core import core\n",
        "from .core import *\n",
        "import other as core\n",
        "core = object()\n",
    ] {
        let files = [("pkg/__init__.py", package), core, app];
        assert_eq!(
            calls(&files, "app.py"),
            [
                "core.go Unresolved - []",
                "core UniqueCandidate ImportedName [pkg/core.py#core]",
            ],
            "{package}"
        );
    }
}

#[test]
fn test_python_import_of_a_variable_or_a_class_is_not_a_module() {
    let files = [
        ("pkg/__init__.py", ""),
        (
            "pkg/core.py",
            "class Job:\n    def go(self):\n        pass\n\n\njob = Job()\n\n\ndef go():\n    pass\n",
        ),
        (
            "app.py",
            "from pkg.core import Job, job\n\n\ndef run():\n    job.go()\n    Job.go(job)\n",
        ),
    ];
    assert_eq!(
        calls(&files, "app.py"),
        [
            "job.go UniqueCandidate ReceiverDeclaredType [pkg/core.py#Job.go]",
            "Job.go UniqueCandidate QualifiedPath [pkg/core.py#Job.go]",
        ]
    );
}

/// The type of a call is the type of a variable only when the call is the full
/// value of the variable.
#[test]
fn test_a_part_of_a_value_does_not_give_the_type_of_the_variable() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "a.py",
            "class Foo:\n    def go(self):\n        pass\n\n\ndef run():\n    x = Foo().child\n    x.go()\n    y = Foo() or 1\n    y.go()\n    z = (Foo())\n    z.go()\n",
            &["Foo -> a.py#Foo", "x.go", "Foo -> a.py#Foo", "y.go", "Foo -> a.py#Foo", "z.go -> a.py#Foo.go"],
        ),
        (
            "a.js",
            "class Foo {\n  constructor() {}\n  go() {}\n}\nfunction run() {\n  const x = new Foo().child;\n  x.go();\n  const y = new Foo() || 1;\n  y.go();\n  const z = (new Foo());\n  z.go();\n}\n",
            &["Foo -> a.js#Foo.constructor", "x.go", "Foo -> a.js#Foo.constructor", "y.go", "Foo -> a.js#Foo.constructor", "z.go -> a.js#Foo.go"],
        ),
        (
            "a.ts",
            "class Foo {\n  child: any;\n  constructor() {}\n  go() {}\n}\nclass Bar {\n  go() {}\n}\nfunction run() {\n  const x = new Foo().child;\n  x.go();\n  const y = new Foo() as Bar;\n  y.go();\n  const z = new Foo()!;\n  z.go();\n}\n",
            &["Foo -> a.ts#Foo.constructor", "x.go", "Foo -> a.ts#Foo.constructor", "y.go -> a.ts#Bar.go", "Foo -> a.ts#Foo.constructor", "z.go -> a.ts#Foo.go"],
        ),
        (
            "a.tsx",
            "class Foo {\n  constructor() {}\n  go() {}\n}\nfunction run() {\n  const x = new Foo().child;\n  x.go();\n}\n",
            &["Foo -> a.tsx#Foo.constructor", "x.go"],
        ),
        (
            "a.jsx",
            "class Foo {\n  constructor() {}\n  go() {}\n}\nfunction run() {\n  const x = new Foo().child;\n  x.go();\n}\n",
            &["Foo -> a.jsx#Foo.constructor", "x.go"],
        ),
        (
            "a.rb",
            "class Foo\n  def initialize\n  end\n  def go\n  end\nend\nclass Bar\n  def initialize\n  end\n  def go\n  end\nend\ndef run\n  x = Foo.new || Bar.new\n  x.go\n  y = Foo.new\n  y.go\nend\n",
            &["Foo.new -> a.rb#Foo.initialize", "Bar.new -> a.rb#Bar.initialize", "x.go", "x", "Foo.new -> a.rb#Foo.initialize", "y.go -> a.rb#Foo.go", "y"],
        ),
        (
            "a.php",
            "<?php\nclass Foo {\n    public $child;\n    function __construct() {}\n    function go() {}\n}\nfunction run() {\n    $x = (new Foo())->child;\n    $x->go();\n    $y = new Foo();\n    $y->go();\n}\n",
            &["Foo -> a.php#Foo.__construct", "$x.go", "Foo -> a.php#Foo.__construct", "$y.go -> a.php#Foo.go"],
        ),
        (
            "a.go",
            "package a\n\ntype Bar struct{}\n\nfunc (b *Bar) Go() {}\n\ntype Foo struct{ Child *Bar }\n\nfunc (f *Foo) Go() {}\n\nfunc make_() *Foo { return nil }\n\nfunc run() {\n\tx := make_().Child\n\tx.Go()\n\ty := make_()\n\ty.Go()\n\tz, ok := any(y).(*Bar)\n\tz.Go()\n\t_ = ok\n}\n",
            &["make_ -> a.go#make_", "x.Go", "make_ -> a.go#make_", "y.Go -> a.go#Foo.Go", "any", "z.Go -> a.go#Bar.Go"],
        ),
        (
            "a.rs",
            "struct Bar;\nimpl Bar {\n    fn go(&self) {}\n}\nstruct Foo {\n    child: Bar,\n}\nimpl Foo {\n    fn go(&self) {}\n}\nfn make() -> Foo {\n    Foo { child: Bar }\n}\nfn run() {\n    let x = make().child;\n    x.go();\n    let y = make();\n    y.go();\n}\n",
            &["make -> a.rs#make", "x.go", "make -> a.rs#make", "y.go -> a.rs#Foo.go"],
        ),
        (
            "A.java",
            "class Bar {\n    void go() {}\n}\nclass Foo {\n    Bar child;\n    Foo() {}\n    void go() {}\n}\nclass A {\n    void run() {\n        var x = new Foo().child;\n        x.go();\n        var y = (Bar) other();\n        y.go();\n        var z = new Foo();\n        z.go();\n    }\n    static Foo other() { return null; }\n}\n",
            &["Foo -> A.java#Foo.Foo", "x.go", "other -> A.java#A.other", "y.go -> A.java#Bar.go", "Foo -> A.java#Foo.Foo", "z.go -> A.java#Foo.go"],
        ),
        (
            "a.cs",
            "class Bar {\n    public void Go() {}\n}\nclass Foo {\n    public Bar Child;\n    public Foo() {}\n    public void Go() {}\n}\nclass A {\n    void Run() {\n        var x = new Foo().Child;\n        x.Go();\n        var y = Other() as Bar;\n        y.Go();\n        var z = (Bar)Other();\n        z.Go();\n        var w = new Foo();\n        w.Go();\n    }\n    static Foo Other() { return null; }\n}\n",
            &["Foo -> a.cs#Foo.Foo", "x.Go", "Other -> a.cs#A.Other", "y.Go -> a.cs#Bar.Go", "Other -> a.cs#A.Other", "z.Go -> a.cs#Bar.Go", "Foo -> a.cs#Foo.Foo", "w.Go -> a.cs#Foo.Go"],
        ),
        (
            "a.cpp",
            "class Bar {\npublic:\n  void go() {}\n};\nclass Foo {\npublic:\n  Bar child;\n  void go() {}\n};\nFoo make() { return Foo(); }\nvoid run(void *p) {\n  auto x = make().child;\n  x.go();\n  auto y = (Bar *)p;\n  y->go();\n  auto z = make();\n  z.go();\n}\n",
            &["Foo -> a.cpp#Foo", "make -> a.cpp#make", "x.go", "y.go -> a.cpp#Bar.go", "make -> a.cpp#make", "z.go -> a.cpp#Foo.go"],
        ),
    ];
    for (file, source, expected) in cases {
        assert_eq!(edges(&[(*file, *source)], file), *expected, "{file}");
    }
}

/// The receiver `(value as Type)` has the type of the conversion.
#[test]
fn test_a_converted_receiver_has_the_type_of_the_conversion() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "a.ts",
            "class Foo {\n  go() {}\n}\nclass Bar {\n  go() {}\n}\nfunction run(x: Foo) {\n  (x as unknown as Bar).go();\n  (x as any).go();\n}\n",
            &["(..).go -> a.ts#Bar.go", "(..).go"],
        ),
        (
            "a.tsx",
            "class Foo {\n  go() {}\n}\nclass Bar {\n  go() {}\n}\nfunction run(x: Foo) {\n  (x as Bar).go();\n}\n",
            &["(..).go -> a.tsx#Bar.go"],
        ),
        (
            "a.cs",
            "class Foo {\n    public void Go() {}\n}\nclass Bar {\n    public void Go() {}\n}\nclass A {\n    void Run(object x) {\n        (x as Bar).Go();\n        ((Bar)x).Go();\n    }\n}\n",
            &["(..).Go -> a.cs#Bar.Go", "(..).Go -> a.cs#Bar.Go"],
        ),
        (
            "A.java",
            "class Foo {\n    void go() {}\n}\nclass Bar {\n    void go() {}\n}\nclass A {\n    void run(Object x) {\n        ((Bar) x).go();\n    }\n}\n",
            &["(..).go -> A.java#Bar.go"],
        ),
        (
            "a.go",
            "package a\n\ntype Foo struct{}\n\nfunc (f *Foo) Go() {}\n\ntype Bar struct{}\n\nfunc (b *Bar) Go() {}\n\nfunc run(x any) {\n\tx.(*Bar).Go()\n}\n",
            &["(..).Go -> a.go#Bar.Go"],
        ),
        (
            "a.cpp",
            "class Foo {\npublic:\n  void go() {}\n};\nclass Bar {\npublic:\n  void go() {}\n};\nvoid run(void *p) {\n  ((Bar *)p)->go();\n}\n",
            &["(..).go -> a.cpp#Bar.go"],
        ),
    ];
    for (file, source, expected) in cases {
        assert_eq!(edges(&[(*file, *source)], file), *expected, "{file}");
    }
}

/// A name that a pattern, a loop, or a handler binds hides a function with the
/// name where the pattern is visible, and not outside it.
#[test]
fn test_a_name_of_a_pattern_hides_a_function() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "a.js",
            "function helper() {}\nfunction one({ helper }) { helper(); }\nfunction two(o) { const { helper } = o; helper(); }\nfunction three(o) { const [helper] = o; helper(); }\nfunction four(o) { for (const { helper } of o) { helper(); } helper(); }\nfunction five() { try { } catch (helper) { helper(); } helper(); }\nfunction six(o) { for (const helper in o) { helper(); } helper(); }\nfunction seven(o) { const { helper: other, ...rest } = o; helper(); rest(); }\n",
            &["helper", "helper", "helper", "helper", "helper -> a.js#helper", "helper", "helper -> a.js#helper", "helper", "helper -> a.js#helper", "helper -> a.js#helper", "rest"],
        ),
        (
            "a.ts",
            "function helper() {}\nfunction one({ helper }: any) { helper(); }\nfunction two(o: any) { const { a: { helper = 1 } } = o; helper(); }\nfunction three() { try { } catch (helper) { helper(); } helper(); }\n",
            &["helper", "helper", "helper", "helper -> a.ts#helper"],
        ),
        (
            "a.jsx",
            "function helper() {}\nfunction two(o) { const { helper } = o; helper(); }\n",
            &["helper"],
        ),
        (
            "a.tsx",
            "function helper() {}\nfunction two(o: any) { const { helper } = o; helper(); }\n",
            &["helper"],
        ),
        (
            "a.py",
            "def helper():\n    pass\ndef one(o):\n    helper, b = o\n    helper()\ndef two(o):\n    for a, helper in o:\n        helper()\ndef three(o):\n    with o as helper:\n        helper()\ndef four(o):\n    try:\n        pass\n    except E as helper:\n        helper()\ndef five(o):\n    [helper() for helper in o]\n    helper()\ndef six(*helper):\n    helper()\ndef seven(o):\n    if (helper := o):\n        helper()\ndef eight(o):\n    match o:\n        case [helper]:\n            helper()\ndef nine(o):\n    f = lambda helper: helper()\n    helper()\n",
            &["helper", "helper", "helper", "helper", "helper", "helper -> a.py#helper", "helper", "helper", "helper", "helper", "helper -> a.py#helper"],
        ),
        (
            "a.rs",
            "fn helper() {}\nfn one(o: Option<fn()>) {\n    if let Some(helper) = o {\n        helper();\n    } else {\n        helper();\n    }\n    helper();\n}\nfn two(o: Option<fn()>) {\n    match o {\n        Some(helper) => helper(),\n        None => helper(),\n    }\n}\nfn three(o: Vec<fn()>) {\n    o.iter().for_each(|helper| helper());\n    helper();\n}\nfn four(o: (fn(), u8)) {\n    let (helper, b) = o;\n    helper();\n}\nfn five(o: Vec<(fn(), u8)>) {\n    for (helper, b) in o {\n        helper();\n    }\n    helper();\n}\nfn six(o: Op) {\n    let Op { helper, .. } = o;\n    helper();\n}\nfn seven(o: Option<fn()>) {\n    while let Some(helper) = o {\n        helper();\n    }\n    helper();\n}\n",
            &["helper", "helper -> a.rs#helper", "helper -> a.rs#helper", "helper", "helper -> a.rs#helper", "(..).for_each", "o.iter", "helper", "helper -> a.rs#helper", "helper", "helper", "helper -> a.rs#helper", "helper", "helper", "helper -> a.rs#helper"],
        ),
        (
            "a.go",
            "package a\n\nfunc helper() {}\n\nfunc one(o []func()) {\n\tfor _, helper := range o {\n\t\thelper()\n\t}\n\thelper()\n}\n\nfunc two(o map[func()]int) {\n\tfor helper := range o {\n\t\thelper()\n\t}\n}\n\nfunc three(o any) {\n\tswitch helper := o.(type) {\n\tcase func():\n\t\thelper()\n\t}\n\thelper()\n}\n\nfunc four(c chan func()) {\n\tselect {\n\tcase helper := <-c:\n\t\thelper()\n\t}\n\thelper()\n}\n\nfunc five() {\n\tf := func(helper func()) { helper() }\n\tf(helper)\n\thelper()\n}\n",
            &["helper", "helper -> a.go#helper", "helper", "helper", "helper -> a.go#helper", "helper", "helper -> a.go#helper", "helper", "f -> a.go#five.f", "helper -> a.go#helper"],
        ),
        (
            "a.rb",
            "def helper\nend\ndef one(o)\n  helper, b = o\n  helper\n  helper()\nend\ndef two(o)\n  o.each { |(helper, b)| helper }\n  helper()\nend\ndef three\nrescue E => helper\n  helper\nend\ndef four(o)\n  for helper in o\n    helper\n  end\nend\ndef five(o)\n  a, *helper = o\n  helper\nend\n",
            &[
                "helper", "b", "o", "helper", "helper -> a.rb#helper", "o.each", "o", "helper", "b", "helper",
                "helper -> a.rb#helper", "helper", "helper", "helper", "o", "helper", "a", "helper", "o", "helper",
            ],
        ),
        (
            "a.cpp",
            "void helper() {}\nvoid one(P o) {\n  auto [helper, b] = o;\n  helper();\n}\nvoid two(P o) {\n  for (auto &[helper, b] : o) {\n    helper();\n  }\n  helper();\n}\nvoid three() {\n  auto f = [](F helper) { helper(); };\n  helper();\n}\nvoid four() {\n  try {\n  } catch (E &helper) {\n    helper();\n  }\n  helper();\n}\n",
            &["helper", "helper", "helper -> a.cpp#helper", "helper", "helper -> a.cpp#helper", "helper", "helper -> a.cpp#helper"],
        ),
    ];
    for (file, source, expected) in cases {
        let found: Vec<String> = edges(&[(*file, *source)], file);
        assert_eq!(found, *expected, "{file}");
    }
}

/// In Java and C#, a pattern gives a variable its type where it is visible.
#[test]
fn test_a_pattern_with_a_type_gives_the_type_of_the_receiver() {
    let java = "class Foo {\n    void go() {}\n}\nclass Bar {\n    void go() {}\n}\nclass A {\n    Foo x;\n    void one(Object o) {\n        if (o instanceof Foo x) {\n            x.go();\n        } else if (o instanceof Bar x) {\n            x.go();\n        }\n    }\n    void two(Object o) {\n        if (!(o instanceof Bar x)) {\n            return;\n        }\n        x.go();\n    }\n    void three(Object o) {\n        try {\n        } catch (Bar x) {\n            x.go();\n        }\n        x.go();\n    }\n    void four(Object o) {\n        switch (o) {\n            case Bar x -> x.go();\n            default -> x.go();\n        }\n    }\n    void five() {\n        try (Bar x = null) {\n            x.go();\n        }\n        x.go();\n    }\n}\n";
    let foo = "x.go -> A.java#Foo.go";
    let bar = "x.go -> A.java#Bar.go";
    assert_eq!(
        edges(&[("A.java", java)], "A.java"),
        [foo, bar, bar, bar, foo, bar, foo, bar, foo]
    );
    let csharp = "class Foo {\n    public void Go() {}\n}\nclass Bar {\n    public void Go() {}\n}\nclass A {\n    Foo x;\n    void One(object o) {\n        if (o is Bar x) {\n            x.Go();\n        }\n    }\n    void Two(object o) {\n        if (!(o is Bar x)) return;\n        x.Go();\n    }\n    void Three(object o) {\n        try {\n        } catch (Bar x) {\n            x.Go();\n        }\n        x.Go();\n    }\n    void Four(object o) {\n        switch (o) {\n            case Bar x:\n                x.Go();\n                break;\n            default:\n                this.x.Go();\n                break;\n        }\n    }\n    void Five(D d) {\n        d.Get(out Bar x);\n        x.Go();\n    }\n    void Six(object o) {\n        if (o is Bar { } x) x.Go();\n    }\n    void Seven(object o) {\n        var (x, y) = o;\n        x.Go();\n    }\n}\n";
    let foo = "x.Go -> a.cs#Foo.Go";
    let bar = "x.Go -> a.cs#Bar.Go";
    assert_eq!(
        edges(&[("a.cs", csharp)], "a.cs"),
        [
            bar,
            bar,
            bar,
            foo,
            bar,
            "(..).Go -> a.cs#Foo.Go",
            "d.Get",
            bar,
            bar,
            "x.Go"
        ]
    );
}

/// The name in Python `with value as name` is the result of `__enter__`.
#[test]
fn test_python_with_binds_the_result_of_enter() {
    let source = "class Conn:\n    def go(self):\n        pass\n\n\nclass Pool:\n    def __enter__(self) -> Conn:\n        return Conn()\n\n    def go(self):\n        pass\n\n\nclass Own:\n    def __enter__(self):\n        def inner():\n            return 1\n        return self\n\n    def go(self):\n        pass\n\n\nclass Child(Own):\n    pass\n\n\nclass Unknown:\n    def __enter__(self):\n        return self.value\n\n    def go(self):\n        pass\n\n\ndef run():\n    with Pool() as a:\n        a.go()\n    with Own() as b, Child() as c:\n        b.go()\n        c.go()\n    with Unknown() as d:\n        d.go()\n\n\nasync def later(e: Pool, f: Own):\n    with e as g, f as h:\n        g.go()\n        h.go()\n";
    let found: Vec<String> = edges(&[("a.py", source)], "a.py")
        .into_iter()
        .filter(|row| row.contains(".go"))
        .collect();
    assert_eq!(
        found,
        [
            "a.go -> a.py#Conn.go",
            "b.go -> a.py#Own.go",
            "c.go -> a.py#Own.go",
            "d.go",
            "g.go -> a.py#Conn.go",
            "h.go -> a.py#Own.go",
        ]
    );
}

/// An import in a function binds its name in that function only.
#[test]
fn test_an_import_in_a_function_is_local_to_the_function() {
    let python = [
        ("b.py", "def helper():\n    pass\n"),
        ("c.py", "def helper():\n    pass\n"),
        (
            "a.py",
            "def helper():\n    pass\n\n\ndef one():\n    from b import helper\n    helper()\n\n\ndef two():\n    helper()\n\n\ndef three():\n    import b as m\n    m.helper()\n\n\ndef four():\n    import c as m\n\n    def inner():\n        m.helper()\n\n\ndef five():\n    m.helper()\n",
        ),
    ];
    assert_eq!(
        edges(&python, "a.py"),
        [
            "helper -> b.py#helper",
            "helper -> a.py#helper",
            "m.helper -> b.py#helper",
            "m.helper -> c.py#helper",
            "m.helper",
        ]
    );
    let node = [
        ("b.js", "function helper() {}\nmodule.exports = { helper };\n"),
        (
            "a.js",
            "function helper() {}\nfunction one() {\n  const { helper } = require('./b');\n  helper();\n}\nfunction two() {\n  helper();\n}\nfunction three() {\n  const m = require('./b');\n  m.helper();\n}\n",
        ),
    ];
    let found: Vec<String> = edges(&node, "a.js")
        .into_iter()
        .filter(|row| row.contains("helper"))
        .collect();
    assert_eq!(
        found,
        [
            "helper -> b.js#helper",
            "helper -> a.js#helper",
            "m.helper -> b.js#helper"
        ]
    );
    let rust = [
        ("src/lib.rs", "mod a;\nmod b;\n"),
        ("src/b.rs", "pub fn helper() {}\npub fn other() {}\n"),
        (
            "src/a.rs",
            "fn helper() {}\nfn one() {\n    use crate::b::helper;\n    helper();\n}\nfn two() {\n    helper();\n}\nfn three() {\n    use crate::b::other as helper;\n    helper();\n}\n",
        ),
    ];
    assert_eq!(
        edges(&rust, "src/a.rs"),
        [
            "helper -> src/b.rs#helper",
            "helper -> src/a.rs#helper",
            "helper -> src/b.rs#other",
        ]
    );
}
/// `super` in an inline module of Rust is the module around it, and only a
/// `super` above the first inline module is the parent file.
#[test]
fn test_rust_super_in_an_inline_module_is_the_module_around_it() {
    let files = [
        ("src/lib.rs", "mod util;\nmod b;\nfn helper() {}\npub struct Kind;\nimpl Kind {\n    pub fn go(&self) {}\n}\n"),
        ("src/b.rs", "pub fn z() {}\n"),
        (
            "src/util.rs",
            "fn helper() {}\nfn only() {}\npub struct Kind;\nimpl Kind {\n    fn new() -> Kind { Kind }\n    fn go(&self) {}\n}\nfn top(kind: super::Kind) {\n    super::helper();\n    self::helper();\n    kind.go();\n}\nmod tests {\n    fn helper() {}\n    fn t(kind: &super::Kind, other: super::super::Kind) {\n        super::helper();\n        super::only();\n        self::helper();\n        super::super::helper();\n        super::super::b::z();\n        super::Kind::new();\n        kind.go();\n        other.go();\n        spawn(super::helper);\n    }\n    mod inner {\n        fn u() {\n            super::helper();\n            super::super::helper();\n            super::t();\n        }\n    }\n}\n",
        ),
    ];
    assert_eq!(
        edges(&files, "src/util.rs"),
        [
            "super::helper -> src/lib.rs#helper",
            "self::helper -> src/util.rs#helper",
            "kind.go -> src/lib.rs#Kind.go",
            "super::helper -> src/util.rs#helper",
            "super::only -> src/util.rs#only",
            "self::helper -> src/util.rs#tests.helper",
            "super::super::helper -> src/lib.rs#helper",
            "super::super::b::z -> src/b.rs#z",
            "super::Kind::new -> src/util.rs#Kind.new",
            "kind.go -> src/util.rs#Kind.go",
            "other.go -> src/lib.rs#Kind.go",
            "spawn",
            "super::helper -> src/util.rs#tests.helper",
            "super::super::helper -> src/util.rs#helper",
            "super::t -> src/util.rs#tests.t",
        ]
    );
    assert_eq!(
        super::testing::function_reference_rows(&files, "src/util.rs"),
        ["24 tests.t>super::helper UniqueCandidate QualifiedPath [src/util.rs#helper]"]
    );
}

/// An import of `super` in an inline module, and a name that the module has
/// from an import.
#[test]
fn test_rust_imports_through_super_in_an_inline_module() {
    let files = [
        ("src/lib.rs", "mod util;\nmod b;\nfn helper() {}\n"),
        ("src/b.rs", "pub fn z() {}\n"),
        (
            "src/util.rs",
            "use crate::b::z;\nfn helper() {}\nmod tests {\n    use super::helper;\n    fn t() {\n        helper();\n        super::z();\n    }\n}\nmod more {\n    use super::super::helper as above;\n    fn u() {\n        above();\n    }\n}\n",
        ),
    ];
    assert_eq!(
        edges(&files, "src/util.rs"),
        [
            "helper -> src/util.rs#helper",
            "super::z -> src/b.rs#z",
            "above -> src/lib.rs#helper",
        ]
    );
}

/// The type arguments of a call are not a part of its name.
#[test]
fn test_a_call_with_type_arguments_names_the_generic_function() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "a.cs",
            "namespace N {\nclass Box<T> {\n    public static void Make() {}\n    public void Get<U>(int a) {}\n    public void Get<U>() {}\n}\nclass U {\n    void Gen<T>() {}\n    void Run(Box<int> b) {\n        Gen<int>();\n        this.Gen<int>();\n        b.Get<string>();\n        b.Get<string>(1);\n        Box<int>.Make();\n        N.Box<int>.Make();\n        b?.Get<string>();\n    }\n}\n}\n",
            &[
                "Gen -> a.cs#N.U.Gen",
                "self.Gen -> a.cs#N.U.Gen",
                "b.Get -> a.cs#N.Box.Get~2",
                "b.Get -> a.cs#N.Box.Get",
                "Box.Make -> a.cs#N.Box.Make",
                "N.Box::Make -> a.cs#N.Box.Make",
                "b.Get -> a.cs#N.Box.Get~2",
            ],
        ),
        (
            "a.cpp",
            "template <class T> T gen(int a) { return T(); }\nnamespace ns {\ntemplate <class T> T other() { return T(); }\n}\ntemplate <class T> class Stack {\npublic:\n  static int mk() { return 1; }\n  template <class U> U as() { return U(); }\n};\nvoid run(Stack<int> &v, void *p) {\n  gen<int>(1);\n  ns::other<int>();\n  v.as<int>();\n  Stack<int>::mk();\n  static_cast<int *>(p);\n}\n",
            &[
                "T",
                "T",
                "U",
                "gen -> a.cpp#gen",
                "ns::other -> a.cpp#ns.other",
                "v.as -> a.cpp#Stack.as",
                "Stack::mk -> a.cpp#Stack.mk",
            ],
        ),
        (
            "a.rs",
            "struct Stack<T>(T);\nimpl<T> Stack<T> {\n    fn mk() {}\n}\nfn make<T>() {}\nfn run() {\n    make::<u8>();\n    Stack::<u8>::mk();\n}\n",
            &["make -> a.rs#make", "Stack::mk -> a.rs#Stack.mk"],
        ),
        (
            "a.ts",
            "class Box<T> {\n  static make<U>() {}\n  get<U>() {}\n}\nfunction gen<T>() {}\nfunction run(b: Box<number>) {\n  gen<number>();\n  b.get<string>();\n  Box.make<string>();\n}\n",
            &["gen -> a.ts#gen", "b.get -> a.ts#Box.get", "Box.make -> a.ts#Box.make"],
        ),
        (
            "A.java",
            "class A {\n    static <T> void gen() {}\n    void run() {\n        A.<String>gen();\n        this.<String>gen();\n    }\n}\n",
            &["A.gen -> A.java#A.gen", "self.gen -> A.java#A.gen"],
        ),
        (
            "a.go",
            "package a\n\nfunc gen[T any]() {}\n\nfunc run(values []func()) {\n\tgen[int]()\n\tvalues[gen]()\n}\n",
            &["gen -> a.go#gen", "values"],
        ),
    ];
    for (file, source, expected) in cases {
        assert_eq!(edges(&[(*file, *source)], file), *expected, "{file}");
    }
}

/// A comment is not an argument and not a parameter.
#[test]
fn test_a_comment_does_not_change_the_number_of_arguments() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "A.java",
            "class A {\n    int add(int a) { return a; }\n    int add(int a, int b /* second */, int c) { return a; }\n    int add(int a, int b) { return a; }\n    void run(int x) {\n        add(x /* one */);\n        add(x, // one\n            x);\n    }\n}\n",
            &["add -> A.java#A.add", "add -> A.java#A.add~3"],
        ),
        (
            "a.cs",
            "class A {\n    A(int a) {}\n    A(int a, int b) {}\n    int Add(int a) { return a; }\n    int Add(int a, /* second */ int b) { return a; }\n    void Run(int x) {\n        Add(x /* one */);\n        A a = new(x /* one */);\n    }\n}\n",
            &["Add -> a.cs#A.Add", "A -> a.cs#A.A"],
        ),
        (
            "a.cpp",
            "struct A {\n  A(int a) {}\n  A(int a, int b) {}\n};\nint add(int a) { return a; }\nint add(int a, /* second */ int b) { return a; }\nvoid run(int x) {\n  add(x /* one */);\n  A a(x + 1 /* one */);\n}\n",
            &["add -> a.cpp#add", "A -> a.cpp#A.A"],
        ),
        (
            "a.php",
            "<?php\nfunction add($a) {}\nfunction run() {\n    add(1 /* one */);\n}\n",
            &["add -> a.php#add"],
        ),
    ];
    for (file, source, expected) in cases {
        assert_eq!(edges(&[(*file, *source)], file), *expected, "{file}");
    }
}

/// A parameter with a default value and a parameter for the rest of the
/// arguments accept a range of arguments. Two overloads that accept the call
/// give no edge, unless the types of the arguments select one of them.
#[test]
fn test_an_overload_with_a_default_or_a_rest_parameter_stays_a_candidate() {
    let cases: &[(&[(&str, &str)], &str, &[&str])] = &[
        (
            &[("a.cs", "class A {\n    void Log(string s) {}\n    void Log(int a, bool b = false) {}\n    void Log(int a, bool b, int c) {}\n    void All(int a, params int[] rest) {}\n    void All(string s) {}\n    void Run(int x) {\n        Log(x + 1);\n        Log(x);\n        Log(x + 1, true);\n        All(1, 2, 3);\n        All(x + 1);\n    }\n}\n")],
            "a.cs",
            &["Log", "Log -> a.cs#A.Log~2", "Log -> a.cs#A.Log~2", "All -> a.cs#A.All", "All"],
        ),
        (
            &[("a.cpp", "void send(const char *s) {}\nvoid send(int a, bool b = false) {}\nvoid all(int a, ...) {}\nvoid all(int a) {}\nvoid run(int x, const char *s, char *t, int *p) {\n  send(x + 1);\n  send(x);\n  send(s);\n  all(1, 2, 3);\n  all(x + 1);\n}\n")],
            "a.cpp",
            &["send", "send -> a.cpp#send~2", "send -> a.cpp#send", "all -> a.cpp#all", "all"],
        ),
        (
            &[
                ("a.hpp", "void send(int a, bool b = false);\nvoid send(const char *s);\nclass K {\npublic:\n  void go(int a, int b = 1);\n  void go(const char *s);\n};\n"),
                ("a.cc", "#include \"a.hpp\"\nvoid send(int a, bool b) {}\nvoid send(const char *s) {}\nvoid K::go(int a, int b) {}\nvoid K::go(const char *s) {}\n"),
                ("b.cc", "#include \"a.hpp\"\nvoid run(int x, K k) {\n  send(x + 1);\n  send(x);\n  k.go(x + 1);\n  k.go(x);\n}\n"),
            ],
            "b.cc",
            &["send", "send -> a.cc#send", "k.go", "k.go -> a.cc#K.go"],
        ),
        (
            &[("A.java", "class A {\n    void add(int a) {}\n    void add(int... rest) {}\n    void add(String s, int... rest) {}\n    void run(int x) {\n        add(x);\n        add(x + 1);\n        add(1, 2, 3);\n    }\n}\n")],
            "A.java",
            &["add -> A.java#A.add", "add", "add"],
        ),
        (
            &[("a.ts", "function log(a: number, b?: string, ...rest: number[]): void {}\nfunction run() {\n  log(1);\n  log(1, 'a', 2, 3);\n}\n")],
            "a.ts",
            &["log -> a.ts#log", "log -> a.ts#log"],
        ),
    ];
    for (files, file, expected) in cases {
        assert_eq!(edges(files, file), *expected, "{file}");
    }
}

/// The type of a C++ parameter has the marks of its declarator, thus a
/// specialization for a pointer is not the one for the value.
#[test]
fn test_cpp_marks_of_a_declarator_select_the_specialization() {
    let source = "template <class T> void pick(T a) {}\ntemplate <> void pick<int>(int a) {}\ntemplate <> void pick<int *>(int *a) {}\ntemplate <> void pick<const char *>(const char *a) {}\nvoid run(int x, int *p, int a[3], const char *s, char *t, int &r) {\n  pick(x);\n  pick(p);\n  pick(a);\n  pick(s);\n  pick(t);\n  pick(r);\n}\n";
    assert_eq!(
        edges(&[("a.cpp", source)], "a.cpp"),
        [
            "pick -> a.cpp#pick~2",
            "pick -> a.cpp#pick~3",
            "pick -> a.cpp#pick~3",
            "pick -> a.cpp#pick~4",
            "pick -> a.cpp#pick",
            "pick -> a.cpp#pick~2",
        ]
    );
    // A declaration belongs to the definition with the same marks.
    let files = [
        ("a.hpp", "void f(int a[]);\nvoid f(int &a);\nvoid g(const int a);\nvoid h(const char *);\n"),
        ("a.cc", "#include \"a.hpp\"\nvoid f(int *a) {}\nvoid f(int &a) {}\nvoid g(int a) {}\nvoid h(const char *s) {}\n"),
        ("b.cc", "#include \"a.hpp\"\nvoid run(int x, int *p) {\n  f(p);\n  f(x);\n  g(x);\n  h(\"a\");\n}\n"),
    ];
    assert_eq!(
        edges(&files, "b.cc"),
        ["f -> a.cc#f", "f -> a.cc#f~2", "g -> a.cc#g", "h -> a.cc#h"]
    );
}

/// The operand of an index can be a package function with type arguments, or a
/// list of functions.
#[test]
fn test_go_type_arguments_after_a_package_function() {
    let files = [
        ("go.mod", "module example.com/m\n"),
        ("util/util.go", "package util\n\nfunc Gen[T any]() {}\n"),
        ("a.go", "package a\n\nimport \"example.com/m/util\"\n\ntype S struct {\n\titems []func()\n}\n\nfunc items() {}\n\nfunc run(s S) {\n\tutil.Gen[int]()\n\ts.items[0]()\n}\n"),
    ];
    assert_eq!(
        edges(&files, "a.go"),
        ["util::Gen -> util/util.go#Gen", "s::items"]
    );
}
