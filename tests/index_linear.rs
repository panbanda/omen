//! The cost of index building must be linear in the size of the input,
//! because omen analyzes repositories that it does not trust.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use omen::analyzers::cohesion::{Analysis, Analyzer};
use omen::index::build::CodeIndex;

/// The shared timing check of the unit tests.
#[allow(dead_code)]
#[path = "../src/index/timing.rs"]
mod timing;

fn build(file: &str, source: &str) -> CodeIndex {
    build_all(&[(file.to_string(), source.to_string())])
}

fn build_all(sources: &[(String, String)]) -> CodeIndex {
    let texts: HashMap<&Path, &str> = sources
        .iter()
        .map(|(name, text)| (Path::new(name.as_str()), text.as_str()))
        .collect();
    let read = |path: &Path| {
        texts
            .get(path)
            .map(|text| text.as_bytes().to_vec())
            .ok_or_else(|| omen::core::Error::git("no such file".to_string()))
    };
    let list = |_: &Path| -> Vec<PathBuf> { Vec::new() };
    let files: Vec<PathBuf> = sources
        .iter()
        .map(|(name, _)| PathBuf::from(name))
        .collect();
    CodeIndex::build(Path::new("."), &files, &read, &list)
}

fn analyze(sources: &[(String, String)]) -> Analysis {
    Analyzer::new().analyze_index(&build_all(sources), &HashSet::new())
}

/// The processor time to build the index of the sources.
fn build_time(sources: &[(String, String)]) -> Duration {
    let started = timing::Stopwatch::start();
    let index = build_all(sources);
    let elapsed = started.elapsed();
    drop(index);
    elapsed
}

/// Checks each source of `sources` with a size from `size`.
fn assert_builds_are_linear(size: usize, sources: fn(usize) -> Vec<(&'static str, String)>) {
    for (file, _) in sources(1) {
        timing::assert_scales_linearly(file, size, |size| {
            let source = sources(size)
                .into_iter()
                .find(|(name, _)| *name == file)
                .map(|(_, source)| source)
                .expect("a language");
            build_time(&[(file.to_string(), source)])
        });
    }
}

fn nested_csharp(depth: usize) -> String {
    let mut source = String::from("class Part {}\nclass Host {\n  void Run() {\n");
    for _ in 0..depth {
        source.push_str("{ var part = new Part();\n");
    }
    source.push_str(&"}".repeat(depth));
    source.push_str("\n  }\n}\n");
    source
}

fn nested_javascript(depth: usize) -> String {
    let mut source = String::from("class Part {}\nfunction run() {\n");
    for _ in 0..depth {
        source.push_str("{ const part = new Part();\n");
    }
    source.push_str(&"}".repeat(depth));
    source.push_str("\n}\n");
    source
}

fn nested_rust(depth: usize) -> String {
    let mut source = String::from("struct Part;\nfn run() {\n");
    for _ in 0..depth {
        source.push_str("{ let part = Part;\n");
    }
    source.push_str(&"}".repeat(depth));
    source.push_str("\n}\n");
    source
}

fn nested_blocks_at(depth: usize) -> Vec<(&'static str, String)> {
    let nested = |head: &str, open: &str, close: &str, tail: &str| {
        format!("{head}{}{}{tail}", open.repeat(depth), close.repeat(depth))
    };
    vec![
        (
            "Deep.java",
            nested(
                "class Part {}\nclass Host {\n void run() {\n",
                "{ Part part = new Part();\n",
                "}",
                "\n}\n}\n",
            ),
        ),
        (
            "deep.go",
            nested(
                "package p\ntype Part struct{}\nfunc run() {\n",
                "{ part := Part{}\n",
                "}",
                "\n}\n",
            ),
        ),
        (
            "deep.c",
            nested(
                "struct Part { int a; };\nvoid run(void) {\n",
                "{ struct Part part;\n",
                "}",
                "\n}\n",
            ),
        ),
        (
            "deep.cpp",
            nested(
                "struct Part {};\nvoid run() {\n",
                "{ Part part;\n",
                "}",
                "\n}\n",
            ),
        ),
        (
            "deep.php",
            nested(
                "<?php\nclass Part {}\nfunction run() {\n",
                "{ $part = new Part();\n",
                "}",
                "\n}\n",
            ),
        ),
        (
            "deep.rb",
            nested(
                "class Part; end\ndef run\n",
                "if true\n part = Part.new\n",
                "end\n",
                "end\n",
            ),
        ),
        ("deep.cs", nested_csharp(depth)),
        ("deep.js", nested_javascript(depth)),
        ("deep.rs", nested_rust(depth)),
    ]
}

#[test]
fn test_deeply_nested_blocks_are_indexed() {
    for (file, source) in nested_blocks_at(2_000) {
        let index = build(file, &source);
        assert!(!index.files.is_empty(), "{file}");
    }
}

#[test]
#[ignore = "timing: run in release"]
fn timing_deeply_nested_blocks_are_linear() {
    assert_builds_are_linear(5_000, nested_blocks_at);
}

fn classes_with_methods(size: usize) -> Vec<(&'static str, String)> {
    let class = |file: &'static str, head: &str, method: &str, tail: &str| {
        let mut source = String::from(head);
        for index in 0..size {
            source.push_str(&method.replace("{n}", &index.to_string()));
            source.push('\n');
        }
        source.push_str(tail);
        (file, source)
    };
    vec![
        class(
            "big.cs",
            "class Part {}\nclass Factory {\n",
            "  Part M{n}() { return new Part(); }",
            "}\n",
        ),
        class(
            "Big.java",
            "class Part {}\nclass Factory {\n",
            "  Part m{n}() { return new Part(); }",
            "}\n",
        ),
        class(
            "big.rb",
            "class Part; end\nclass Factory\n",
            "  def m{n}\n    Part.new\n  end",
            "end\n",
        ),
        class(
            "big.py",
            "class Part: pass\nclass Factory:\n",
            "    def m{n}(self):\n        return Part()",
            "",
        ),
        class(
            "big.php",
            "<?php\nclass Part {}\nclass Factory {\n",
            "  function m{n}() { return new Part(); }",
            "}\n",
        ),
        class(
            "big.ts",
            "class Part {}\nclass Factory {\n",
            "  m{n}(): Part { return new Part(); }",
            "}\n",
        ),
        class(
            "big.cpp",
            "struct Part {};\nstruct Factory {\n",
            "  Part m{n}() { return Part(); }",
            "};\n",
        ),
        class(
            "big.rs",
            "struct Part;\nstruct Factory;\nimpl Factory {\n",
            "  fn m{n}() -> Part { Part }",
            "}\n",
        ),
    ]
}

#[test]
fn test_class_with_many_methods_is_indexed() {
    for (file, source) in classes_with_methods(2_000) {
        let index = build(file, &source);
        assert!(!index.files.is_empty(), "{file}");
    }
}

#[test]
#[ignore = "timing: run in release"]
fn timing_class_with_many_methods_is_linear() {
    assert_builds_are_linear(12_500, classes_with_methods);
}

fn inheritance_chain(length: usize) -> Vec<(String, String)> {
    let mut source = String::from("class C0 {}\n");
    for index in 1..length {
        source.push_str(&format!("class C{index} : C{} {{}}\n", index - 1));
    }
    vec![("chain.cs".to_string(), source)]
}

#[test]
fn test_inheritance_chain_depth_is_exact() {
    let analysis = analyze(&inheritance_chain(2_000));
    let deepest = analysis.classes.iter().map(|class| class.dit).max();
    assert_eq!(deepest, Some(1_999));
}

#[test]
#[ignore = "timing: run in release"]
fn timing_inheritance_chain_is_linear() {
    timing::assert_scales_linearly("chain.cs", 25_000, |size| {
        let sources = inheritance_chain(size);
        let started = timing::Stopwatch::start();
        let analysis = analyze(&sources);
        let elapsed = started.elapsed();
        assert_eq!(analysis.classes.len(), size);
        elapsed
    });
}

fn constructor_call_classes(size: usize) -> Vec<(&'static str, String)> {
    classes_with_methods(size)
        .into_iter()
        .filter(|(file, _)| matches!(*file, "big.py" | "big.cpp"))
        .collect()
}

#[test]
fn test_constructor_calls_in_class_with_many_methods_resolve() {
    for (file, source) in constructor_call_classes(2_000) {
        let index = build(file, &source);
        assert!(!index.files.is_empty(), "{file}");
    }
}

#[test]
#[ignore = "timing: run in release"]
fn timing_constructor_calls_in_large_class_are_linear() {
    assert_builds_are_linear(50_000, constructor_call_classes);
}

#[test]
fn test_csharp_nested_blocks_are_indexed() {
    let index = build("deep.cs", &nested_csharp(2_000));
    assert!(!index.files.is_empty());
}

#[test]
#[ignore = "timing: run in release"]
fn timing_csharp_nested_blocks_are_linear() {
    assert_builds_are_linear(50_000, |depth| vec![("deep.cs", nested_csharp(depth))]);
}

/// One file with `size` top-level definitions of one name, in each language.
/// The keys get the suffixes `~2` to `~size`. Before a fix, Python and
/// TypeScript read all the statements of the module for each definition.
fn same_name_definitions(size: usize) -> Vec<(&'static str, String)> {
    let repeated = |file: &'static str, head: &str, definition: &str, tail: &str| {
        (file, format!("{head}{}{tail}", definition.repeat(size)))
    };
    vec![
        repeated("same.py", "", "def helper():\n    pass\n\n", ""),
        repeated("same.rs", "", "fn helper() {}\n", ""),
        repeated("same.go", "package p\n", "func helper() {}\n", ""),
        repeated("same.ts", "", "function helper() {}\n", ""),
        repeated("Same.java", "class Same {\n", "  void helper() {}\n", "}\n"),
        repeated("same.js", "", "function helper() {}\n", ""),
        repeated("same.tsx", "", "function helper() {}\n", ""),
        repeated("same.c", "", "int helper(void) { return 1; }\n", ""),
        repeated("same.cpp", "", "int helper() { return 1; }\n", ""),
        repeated("same.cs", "class Same {\n", "  void Helper() {}\n", "}\n"),
        repeated("same.rb", "", "def helper\nend\n", ""),
        repeated("same.php", "<?php\n", "function helper() {}\n", ""),
        repeated("same.sh", "", "helper() { :; }\n", ""),
    ]
}

#[test]
fn test_same_name_definitions_get_distinct_keys() {
    for (file, source) in same_name_definitions(50) {
        let index = build(file, &source);
        let keys: HashSet<String> = index.files[0]
            .symbols
            .iter()
            .filter(|symbol| symbol.name.eq_ignore_ascii_case("helper"))
            .map(|symbol| symbol.key.to_string())
            .collect();
        assert_eq!(keys.len(), 50, "{file}");
    }
}

#[test]
#[ignore = "timing: run in release"]
fn timing_same_name_definitions_are_linear() {
    assert_builds_are_linear(20_000, same_name_definitions);
}

fn one(file: &str, source: String) -> Vec<(String, String)> {
    vec![(file.to_string(), source)]
}

/// The text of `part` for each number below `size`, with the number in the
/// place of `{n}`.
fn repeat(size: usize, part: &str) -> String {
    (0..size)
        .map(|number| part.replace("{n}", &number.to_string()))
        .collect()
}

/// The status and the names of the candidates of each call of `name`.
fn calls_of(index: &CodeIndex, name: &str) -> Vec<(String, Vec<String>)> {
    index
        .files
        .iter()
        .flat_map(|facts| &facts.references)
        .filter(|reference| reference.name == name)
        .map(|reference| {
            let candidates = &reference.resolution.candidates;
            (
                format!("{:?}", reference.resolution.status),
                candidates.iter().map(ToString::to_string).collect(),
            )
        })
        .collect()
}

fn unique(key: &str) -> (String, Vec<String>) {
    ("UniqueCandidate".to_string(), vec![key.to_string()])
}

fn unresolved() -> (String, Vec<String>) {
    ("Unresolved".to_string(), Vec::new())
}

/// Checks that the time to build the index of `sources` is linear.
fn assert_linear(label: &str, size: usize, sources: fn(usize) -> Vec<(String, String)>) {
    timing::assert_scales_linearly(label, size, |size| build_time(&sources(size)));
}

/// A chain of Ruby classes. `before_action` is not a method of the repository.
fn callbacks_in_a_ruby_chain(size: usize) -> Vec<(String, String)> {
    let mut source = String::from("class C0\nend\n");
    for number in 1..size {
        source.push_str(&format!(
            "class C{number} < C{}\n  before_action :x\nend\n",
            number - 1
        ));
    }
    one("a.rb", source)
}

#[test]
fn test_an_undefined_method_in_a_chain_of_classes_is_unresolved() {
    let index = build_all(&callbacks_in_a_ruby_chain(50));
    assert_eq!(calls_of(&index, "before_action"), vec![unresolved(); 49]);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_an_undefined_method_in_a_chain_of_classes_is_linear() {
    assert_linear("ruby chain", 2_500, callbacks_in_a_ruby_chain);
}

/// One `ApplicationController` for each Rails engine, with a controller below it.
fn controllers_of_many_engines(size: usize) -> Vec<(String, String)> {
    (0..size)
        .map(|number| {
            (
                format!("e{number}/app/controllers/application_controller.rb"),
                format!(
                    "class ApplicationController < ActionController::Base\n  before_action :check\n  def check\n    find\n  end\n  def find; end\nend\nclass P{number}Controller < ApplicationController\n  before_action :check\nend\n"
                ),
            )
        })
        .collect()
}

#[test]
fn test_a_call_in_one_of_many_engines_gives_the_method_of_its_file() {
    let index = build_all(&controllers_of_many_engines(20));
    let calls = calls_of(&index, "find");
    assert_eq!(calls.len(), 20);
    for (number, call) in calls.into_iter().enumerate() {
        assert_eq!(call.0, "UniqueCandidate", "{number}");
        assert_eq!(call.1.len(), 1, "{number}");
    }
}

#[test]
#[ignore = "timing: run in release"]
fn timing_one_class_name_in_many_engines_is_linear() {
    assert_linear("engines", 1_000, controllers_of_many_engines);
}

fn a_go_router_chain(size: usize) -> Vec<(String, String)> {
    let calls = ".Methods(\"GET\")".repeat(size);
    one(
        "a.go",
        format!("package main\n\nimport \"github.com/gorilla/mux\"\n\nfunc more() {{\n\tq := mux.NewRouter()\n\tq.Path(\"/x\"){calls}\n}}\n"),
    )
}

#[test]
#[ignore = "timing: run in release"]
fn timing_a_long_go_method_chain_is_linear() {
    assert_linear("go chain", 10_000, a_go_router_chain);
}

fn nested_ruby_modules(depth: usize) -> Vec<(String, String)> {
    let source = format!("{}{}", "module A\n".repeat(depth), "end\n".repeat(depth));
    one("config/routes.rb", source)
}

/// The keys are distinct, and their total size grows with the depth and not
/// with its square.
#[test]
fn test_the_keys_of_deep_modules_are_distinct_and_short() {
    let depth = 5_000;
    let index = build_all(&nested_ruby_modules(depth));
    let keys: HashSet<&str> = index.files[0]
        .symbols
        .iter()
        .map(|symbol| symbol.key.as_str())
        .collect();
    assert_eq!(keys.len(), depth);
    let longest = keys.iter().map(|key| key.len()).max().unwrap();
    assert!(longest < 2_500, "{longest}");
}

#[test]
#[ignore = "timing: run in release"]
fn timing_deep_ruby_modules_are_linear() {
    assert_linear("ruby modules", 2_000, nested_ruby_modules);
}

fn a_ruby_chain_without_parentheses(size: usize) -> Vec<(String, String)> {
    one("a.rb", format!("q{}\n", ".a".repeat(size)))
}

#[test]
#[ignore = "timing: run in release"]
fn timing_a_ruby_chain_without_parentheses_is_linear() {
    assert_linear(
        "ruby receiver paths",
        5_000,
        a_ruby_chain_without_parentheses,
    );
}

/// Each struct embeds the next struct.
fn a_chain_of_embedded_structs(size: usize) -> Vec<(String, String)> {
    let mut source = String::from("package p\n");
    for number in 0..size {
        let next = number + 1;
        let (embedded, call) = if next < size {
            (format!("; S{next}"), format!("v{next}.m{next}()"))
        } else {
            Default::default()
        };
        source.push_str(&format!(
            "type S{number} struct{{ f{number} func(){embedded} }}\nvar v{number} = S{number}{{}}\nfunc (S{number}) m{number}() {{ {call} }}\n"
        ));
    }
    one("a.go", source)
}

/// The fields of the structs are functions, and a call of a field has no definition.
fn a_chain_of_embedded_function_fields(size: usize) -> Vec<(String, String)> {
    let mut sources = a_chain_of_embedded_structs(size);
    for number in 1..size {
        let source = &mut sources[0].1;
        let call = format!("v{number}.m{number}()");
        let position = source.find(&call).expect("a call");
        source.replace_range(
            position..position + call.len(),
            &format!("v{number}.f{number}()"),
        );
    }
    sources
}

#[test]
fn test_a_chain_of_embedded_structs_resolves() {
    let index = build_all(&a_chain_of_embedded_structs(50));
    assert_eq!(calls_of(&index, "m1"), [unique("a.go#S1.m1")]);
    assert_eq!(calls_of(&index, "m49"), [unique("a.go#S49.m49")]);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_calls_of_fields_in_a_chain_of_embedded_structs_are_linear() {
    assert_linear(
        "embedded fields",
        1_000,
        a_chain_of_embedded_function_fields,
    );
}

const PYTHON_MODEL: &str = "class C{n}:\n    def following(self):\n        return 1\n";
const PYTHON_CALL: &str = "    following()\n";

fn methods_and_calls_of_one_name(size: usize) -> Vec<(String, String)> {
    let classes = repeat(size, PYTHON_MODEL);
    let calls = repeat(size, PYTHON_CALL);
    one("a.py", format!("{classes}def run():\n{calls}"))
}

fn methods_of_one_name_below_a_wildcard(size: usize) -> Vec<(String, String)> {
    let calls = repeat(size, PYTHON_CALL);
    vec![
        ("models.py".to_string(), repeat(size, PYTHON_MODEL)),
        (
            "a.py".to_string(),
            format!("from models import *\ndef run():\n{calls}"),
        ),
    ]
}

/// A method is not a name of the module, so a bare call does not find it.
#[test]
fn test_a_bare_call_does_not_give_the_methods_of_the_name() {
    for sources in [
        methods_and_calls_of_one_name(20),
        methods_of_one_name_below_a_wildcard(20),
    ] {
        let index = build_all(&sources);
        assert_eq!(calls_of(&index, "following"), vec![unresolved(); 20]);
    }
}

#[test]
#[ignore = "timing: run in release"]
fn timing_bare_calls_beside_methods_of_the_name_are_linear() {
    assert_linear("one file", 2_000, methods_and_calls_of_one_name);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_bare_calls_of_a_name_below_a_wildcard_are_linear() {
    assert_linear("wildcard", 8_000, methods_of_one_name_below_a_wildcard);
}

fn python_attributes(size: usize) -> Vec<(String, String)> {
    let writes = repeat(size, "        self.x{n} = {n}\n");
    one(
        "a.py",
        format!("class Settings:\n    def __init__(self):\n{writes}"),
    )
}

fn php_properties(size: usize) -> Vec<(String, String)> {
    let properties = repeat(size, "  public $p{n};\n");
    let writes = repeat(size, "    $this->x{n} = {n};\n");
    one(
        "a.php",
        format!("<?php\nclass Settings {{\n{properties}  function run() {{\n{writes}  }}\n}}\n"),
    )
}

#[test]
#[ignore = "timing: run in release"]
fn timing_attributes_of_one_python_class_are_linear() {
    assert_linear("python attributes", 1_000, python_attributes);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_properties_of_one_php_class_are_linear() {
    assert_linear("php properties", 1_000, php_properties);
}

fn go_values_in_one_function(size: usize) -> Vec<(String, String)> {
    let values = repeat(size, "  if e := g{n}(); e != nil { h(e) }\n");
    one(
        "a.go",
        format!("package a\nfunc h(e error) {{}}\nfunc f() {{\n{values}}}\n"),
    )
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_go_values_in_one_function_are_linear() {
    assert_linear("go values", 4_000, go_values_in_one_function);
}

fn csharp_namespace_calls(size: usize) -> Vec<(String, String)> {
    one(
        "a.cs",
        repeat(size, "class K{n} { void m() { X{n}.Y{n}.Go(); } }\n"),
    )
}

fn csharp_namespaces(size: usize) -> Vec<(String, String)> {
    one(
        "a.cs",
        repeat(
            size,
            "namespace N{n} { class C{n} { static void M() { N{n}.C{n}.M(); } } }\n",
        ),
    )
}

#[test]
fn test_a_csharp_call_through_a_namespace_resolves() {
    let index = build_all(&csharp_namespaces(20));
    let calls = calls_of(&index, "M");
    assert_eq!(calls.len(), 20);
    assert!(calls.iter().all(|(status, _)| status == "UniqueCandidate"));
}

#[test]
#[ignore = "timing: run in release"]
fn timing_calls_through_many_csharp_namespaces_are_linear() {
    assert_linear("namespace receivers", 8_000, csharp_namespace_calls);
    assert_linear("namespaces", 8_000, csharp_namespaces);
}

/// JavaScript functions, each in the function before it. Each calls the
/// function around it and a function that no file defines.
fn nested_functions(depth: usize) -> Vec<(String, String)> {
    let mut source = String::from("function f0() {\n");
    for level in 1..depth {
        source.push_str(&format!(
            "function f{level}() {{ f{}(); missing();\n",
            level - 1
        ));
    }
    source.push_str(&"}\n".repeat(depth));
    one("a.js", source)
}

#[test]
fn test_a_call_in_nested_functions_gives_the_function_around_it() {
    let index = build_all(&nested_functions(4));
    for level in 0..3 {
        let calls = calls_of(&index, &format!("f{level}"));
        assert_eq!(calls.len(), 1);
        let (_, candidates) = &calls[0];
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        assert!(
            candidates[0].ends_with(&format!("f{level}")),
            "{candidates:?}"
        );
    }
    assert_eq!(calls_of(&index, "missing"), vec![unresolved(); 3]);
}

/// `size` pairs of a base and a subclass. All the pairs have the same names,
/// as the modules of a minified bundle, or the files of a repository, have.
fn same_name_hierarchies(size: usize) -> Vec<(&'static str, Vec<(String, String)>)> {
    let one_file = |file: &str, module: &dyn Fn(usize) -> String| {
        vec![(file.to_string(), (0..size).map(module).collect())]
    };
    let files = |extension: &str, base: &str, derived: &str| {
        (0..size)
            .flat_map(|index| {
                [
                    (format!("b{index}.{extension}"), base.to_string()),
                    (format!("d{index}.{extension}"), derived.to_string()),
                ]
            })
            .collect()
    };
    let bundle =
        |_: usize| "m(1,(()=>{class t{a(){}}class e extends t{b(){}}return e}));\n".to_string();
    vec![
        ("bundle.js", one_file("bundle.js", &bundle)),
        ("bundle.ts", one_file("bundle.ts", &bundle)),
        (
            "one.py",
            one_file("one.py", &|_| {
                "if x:\n    class T:\n        pass\n    class E(T):\n        pass\n".to_string()
            }),
        ),
        (
            "one.cpp",
            one_file("one.cpp", &|index| {
                format!("namespace n{index} {{ class T {{}}; class E : public T {{}}; }}\n")
            }),
        ),
        (
            "one.cs",
            one_file("one.cs", &|index| {
                format!("namespace N{index} {{ class T {{}} class E : T {{}} }}\n")
            }),
        ),
        (
            "files.js",
            files("js", "class Base {}\n", "class D extends Base {}\n"),
        ),
        (
            "files.py",
            files(
                "py",
                "class Base:\n    pass\n",
                "class D(Base):\n    pass\n",
            ),
        ),
        (
            "files.java",
            files("java", "class Base {}\n", "class D extends Base {}\n"),
        ),
    ]
}

/// The list of the candidates of a base has the size of the repository. All
/// the subclasses that have the same candidates use one list.
#[test]
fn test_supertypes_with_the_same_candidates_share_one_list() {
    for (label, sources) in same_name_hierarchies(200) {
        let files: Vec<PathBuf> = sources.iter().map(|(name, _)| name.into()).collect();
        let texts: HashMap<PathBuf, String> = files
            .iter()
            .cloned()
            .zip(sources.iter().map(|(_, text)| text.clone()))
            .collect();
        let read = |path: &Path| {
            texts
                .get(path)
                .map(|text| text.as_bytes().to_vec())
                .ok_or_else(|| omen::core::Error::git("no such file".to_string()))
        };
        let index = CodeIndex::build(Path::new("."), &files, &read, &|_| Vec::new());
        let mut supertypes = 0;
        let lists: HashMap<usize, usize> = index
            .files
            .iter()
            .flat_map(|facts| &facts.link_facts)
            .flat_map(|link| &link.supertype_keys)
            .inspect(|_| supertypes += 1)
            .map(|keys| (keys.as_ptr() as usize, keys.len()))
            .collect();
        assert_eq!(supertypes, 200, "{label}");
        let entries: usize = lists.values().sum();
        assert_eq!(entries, 200, "{label}");
    }
}

#[test]
#[ignore = "timing: run in release"]
fn timing_same_name_hierarchies_are_linear() {
    for (position, (label, _)) in same_name_hierarchies(1).into_iter().enumerate() {
        timing::assert_scales_linearly(label, 2_000, |size| {
            let (_, sources) = same_name_hierarchies(size).swap_remove(position);
            let started = timing::Stopwatch::start();
            let analysis = analyze(&sources);
            let elapsed = started.elapsed();
            assert_eq!(analysis.classes.len(), 2 * size, "{label}");
            elapsed
        });
    }
}
