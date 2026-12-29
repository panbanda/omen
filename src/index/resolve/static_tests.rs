//! Calls in the languages with declared types: Go, Rust, Java, C, C++, and C#.

use super::testing::rows;
use crate::index::extract::extract_file;
use crate::index::timing::{assert_scales_linearly, on_one_thread, Stopwatch};
use crate::parser::Parser;

/// Each call of `file` in source order: `line callee -> key` for one certain
/// callee, and `line callee status` for a call without one.
fn edges(files: &[(&str, &str)], file: &str) -> Vec<String> {
    rows(files, file)
        .into_iter()
        .map(|row| {
            let (line, call) = row.split_once(' ').unwrap();
            let (_, call) = call.split_once('>').unwrap();
            let mut words = call.split(' ');
            let (callee, status) = (words.next().unwrap(), words.next().unwrap());
            let key = call.rsplit_once('[').unwrap().1.trim_end_matches(']');
            match status {
                "UniqueCandidate" => format!("{line} {callee} -> {key}"),
                _ => format!("{line} {callee} {status}"),
            }
        })
        .collect()
}

/// The time of the extraction of one file, without the time of the parser.
fn extract(file: &str, source: &str) -> std::time::Duration {
    let language = crate::core::Language::detect(std::path::Path::new(file)).unwrap();
    let parsed = Parser::new()
        .parse(source.as_bytes(), language, std::path::Path::new(file))
        .unwrap();
    let watch = Stopwatch::start();
    std::hint::black_box(extract_file(&parsed, file));
    watch.elapsed()
}

/// The names of the parameters of a callback are not a part of its type.
#[test]
fn test_cpp_names_in_a_callback_type_do_not_separate_a_declaration() {
    let files = [
        (
            "bus.hpp",
            r#"
#include <functional>
void listen(void (*done)(int code));
void plain(void (*)(int));
void other(void (*done)(int code, char *text));
void nested(int (*make)(void (*inner)(int first), int second));
void wrapped(const std::function<void(int code)> &done);
void words(char *[]);
void fixed(const char *const []);
void grid(int[][4]);
void function(int visit(int key));
void nothing(void (*done)(void));
struct Bus {
  void on(void (*cb)(int code));
};
"#,
        ),
        (
            "bus.cpp",
            r#"
#include "bus.hpp"
void listen(void (*)(int)) {}
void plain(void (*done)(int code)) {}
void other(void (*finished)(int, char *)) {}
void nested(int (*build)(void (*)(int), int)) {}
void wrapped(const std::function<void(int)> &finished) {}
void words(char *argv[]) {}
void fixed(const char *const argv[]) {}
void grid(int cells[][4]) {}
void function(int (*visit)(int)) {}
void nothing(void (*)()) {}
void Bus::on(void (*cb)(int)) {}
"#,
        ),
        (
            "main.cpp",
            r#"
#include "bus.hpp"
void run(Bus bus, char *argv[], const char *const names[], int cells[][4]) {
  listen(nullptr);
  plain(nullptr);
  other(nullptr);
  nested(nullptr);
  wrapped(nullptr);
  words(argv);
  fixed(names);
  grid(cells);
  function(nullptr);
  nothing(nullptr);
  bus.on(nullptr);
}
"#,
        ),
    ];
    assert_eq!(
        edges(&files, "main.cpp"),
        [
            "4 listen -> bus.cpp#listen",
            "5 plain -> bus.cpp#plain",
            "6 other -> bus.cpp#other",
            "7 nested -> bus.cpp#nested",
            "8 wrapped -> bus.cpp#wrapped",
            "9 words -> bus.cpp#words",
            "10 fixed -> bus.cpp#fixed",
            "11 grid -> bus.cpp#grid",
            "12 function -> bus.cpp#function",
            "13 nothing -> bus.cpp#nothing",
            "14 bus.on -> bus.cpp#Bus.on",
        ]
    );
}

/// A declaration before the definition in one file, and two overloads whose
/// callbacks have different types.
#[test]
fn test_cpp_callback_types_separate_two_overloads() {
    let source = r#"
void later(void (*done)(int code), int = 0);
void on(void (*done)(int code)) {}
void on(void (*done)(char *text)) {}
void run(void (*code)(int), void (*text)(char *line)) {
  later(code);
  on(code);
  on(text);
}
void later(void (*finished)(int), int) {}
"#;
    assert_eq!(
        edges(&[("a.cpp", source)], "a.cpp"),
        [
            "6 later -> a.cpp#later~2",
            "7 on -> a.cpp#on",
            "8 on -> a.cpp#on~2",
        ]
    );
}

/// A callback declares its parameters for itself. The name `code` in it does
/// not hide the function `code`.
#[test]
fn test_c_parameter_of_a_callback_is_not_a_name_of_the_function() {
    let source = r#"
static int code(int value) { return value; }
int listen(void (*done)(int code), int value) {
  return code(value);
}
int hidden(int (*code)(int value), int value) {
  return code(value);
}
"#;
    for file in ["a.c", "a.cpp"] {
        let expected = [format!("4 code -> {file}#code"), "7 code Unresolved".into()];
        assert_eq!(edges(&[(file, source)], file), expected);
    }
}

#[test]
fn test_rust_use_binds_its_name_in_its_block_only() {
    let source = r#"
mod near {
    pub fn helper() {}
    pub fn other() {}
}
mod unix;
mod unix_impl {
    pub fn run() {}
}
mod win;
mod win_impl {
    pub fn run() {}
}
fn helper() {}
pub fn block() {
    helper();
    {
        helper();
        use near::helper;
        helper();
        fn inner() {
            helper();
        }
        inner();
        {
            let helper = near::other;
            helper();
        }
    }
    helper();
}
pub fn siblings(unix: bool) {
    if unix {
        use unix_impl::run;
        run();
    } else {
        use win_impl::run;
        run();
    }
    match unix {
        true => {
            use unix::Start;
            Start::go();
        }
        false => {
            use win::Start;
            Start::go();
        }
    }
}
"#;
    let module = "pub struct Start;\nimpl Start {\n    pub fn go() {}\n}\n";
    let files = [
        ("src/lib.rs", source),
        ("src/unix.rs", module),
        ("src/win.rs", module),
    ];
    assert_eq!(
        edges(&files, "src/lib.rs"),
        [
            "16 helper -> src/lib.rs#helper",
            "18 helper -> src/lib.rs#near.helper",
            "20 helper -> src/lib.rs#near.helper",
            "22 helper -> src/lib.rs#near.helper",
            "24 inner -> src/lib.rs#block.inner",
            "27 helper Unresolved",
            "30 helper -> src/lib.rs#helper",
            "35 run -> src/lib.rs#unix_impl.run",
            "38 run -> src/lib.rs#win_impl.run",
            "43 Start::go -> src/unix.rs#Start.go",
            "47 Start::go -> src/win.rs#Start.go",
        ]
    );
}

/// `const` and `let` end with their block, and `var` does not.
#[test]
fn test_ecma_require_binds_its_name_in_its_block_only() {
    let source = r#"
function helper() {}
function block(first) {
  helper();
  if (first) {
    const { helper } = require("./near");
    helper();
    const other = require("./near");
    other.helper();
  } else {
    const other = require("./far");
    other.helper();
  }
  helper();
}
function hoisted(first) {
  if (first) {
    var { helper } = require("./near");
  }
  helper();
}
async function later(first) {
  if (first) {
    const { helper } = await import("./far");
    helper();
  }
  helper();
}
if (process.argv) {
  const { helper } = require("./near");
  helper();
}
helper();
"#;
    let module = "exports.helper = function helper() {};\n";
    for extension in ["js", "ts"] {
        let main = format!("main.{extension}");
        let files = [
            (main.as_str(), source),
            ("near.js", module),
            ("far.js", module),
        ];
        assert_eq!(
            edges(&files, &main)
                .into_iter()
                .filter(|edge| edge.contains("helper"))
                .collect::<Vec<_>>(),
            [
                format!("4 helper -> {main}#helper"),
                "7 helper -> near.js#helper".into(),
                "9 other.helper -> near.js#helper".into(),
                "12 other.helper -> far.js#helper".into(),
                format!("14 helper -> {main}#helper"),
                "20 helper -> near.js#helper".into(),
                "25 helper -> far.js#helper".into(),
                format!("27 helper -> {main}#helper"),
                "31 helper -> near.js#helper".into(),
                format!("33 helper -> {main}#helper"),
            ]
        );
    }
}

/// A Python function has no block, thus an import in it binds the full function.
/// The other function has no name `helper`.
#[test]
fn test_python_import_binds_its_name_in_the_function() {
    let main = r#"
def run(first):
    if first:
        from near import helper
    helper()


def other():
    helper()
"#;
    let files = [("main.py", main), ("near.py", "def helper():\n    pass\n")];
    assert_eq!(
        edges(&files, "main.py"),
        ["5 helper -> near.py#helper", "9 helper Ambiguous"]
    );
}

/// The two parts of a partial type are one type when one file has
/// `namespace Name;` and the other file has `namespace Name { }`, also when
/// the files have more than one partial type. The class has the name of the
/// namespace here, thus the names of the containers do not tell the form.
#[test]
fn test_csharp_partial_type_with_two_forms_of_the_namespace() {
    let code = r#"namespace Calc;
public partial class Calc : Form {
    void OnX() { Init(); }
    partial class Inner {
        void OnY() { Fill(); }
    }
}
public partial record Total {
    void OnZ() { Sum(); }
}
partial class Other {
    void OnW() { Hidden(); }
}
"#;
    let designer = r#"namespace Calc {
    partial class Calc {
        private void Init() {}
        partial class Inner {
            private void Fill() {}
        }
    }
    partial record Total {
        private void Sum() {}
    }
}
namespace Calc.View {
    partial class Other {
        private void Hidden() {}
    }
}
"#;
    let files = [("App.xaml.cs", code), ("App.Designer.cs", designer)];
    assert_eq!(
        edges(&files, "App.xaml.cs"),
        [
            "3 Init -> App.Designer.cs#Calc.Calc.Init",
            "5 Fill -> App.Designer.cs#Calc.Calc.Inner.Fill",
            "9 Sum -> App.Designer.cs#Calc.Total.Sum",
            "12 Hidden Unresolved",
        ]
    );
}

#[test]
#[ignore = "timing: run in release"]
fn timing_one_declaration_with_many_names_is_linear() {
    let names = |size: usize| {
        let names: Vec<String> = (0..size).map(|n| format!("a{n}")).collect();
        names.join(", ")
    };
    assert_scales_linearly("C++ local names", 2_000, |size| {
        let source = format!("void run() {{\n  const int {};\n}}\n", names(size));
        extract("a.cpp", &source)
    });
    assert_scales_linearly("C local names", 2_000, |size| {
        let source = format!("void run() {{\n  const int {};\n}}\n", names(size));
        extract("a.c", &source)
    });
    assert_scales_linearly("Go fields", 2_000, |size| {
        let source = format!("package a\n\ntype S struct {{\n\t{} int\n}}\n", names(size));
        extract("a.go", &source)
    });
}

/// The path of each module has the names of all the modules around it, thus
/// the output has the square of the depth. The time must not have the cube.
#[test]
#[ignore = "timing: run in release"]
fn timing_paths_in_deep_rust_modules_do_not_search_each_module() {
    let source = |depth: usize| {
        let mut source = String::new();
        for level in 0..depth {
            source.push_str(&format!(
                "mod m{level} {{ pub struct S; pub fn f(a: super::S) {{ super::f(a); }}\n"
            ));
        }
        source + &"}".repeat(depth)
    };
    let time = |depth: usize| {
        let source = source(depth);
        on_one_thread(|| {
            let watch = Stopwatch::start();
            std::hint::black_box(rows(&[("src/lib.rs", &source)], "src/lib.rs"));
            watch.elapsed()
        })
    };
    let (small, large) = (time(400), time(1_600));
    assert!(
        large < small.max(std::time::Duration::from_millis(20)) * 32,
        "{small:?} at 400, {large:?} at 1600"
    );
}

#[test]
#[ignore = "timing: run in release"]
fn timing_calls_through_many_rust_traits_of_one_type_are_linear() {
    assert_scales_linearly("traits of one type", 500, |size| {
        let mut source = String::from("pub struct S;\n");
        let mut calls = String::new();
        for n in 0..size {
            source.push_str(&format!(
                "pub trait T{n} {{ fn m{n}(&self) {{}} }}\nimpl T{n} for S {{}}\n"
            ));
            calls.push_str(&format!("    s.m{n}();\n"));
        }
        source.push_str(&format!("pub fn run(s: S) {{\n{calls}}}\n"));
        let watch = Stopwatch::start();
        let rows = rows(&[("src/lib.rs", &source)], "src/lib.rs");
        let elapsed = watch.elapsed();
        assert!(rows.iter().all(|row| row.contains("UniqueCandidate")));
        elapsed
    });
}

/// A type with many parents finds the member of each of them, and of a type
/// above a parent.
#[test]
fn test_rust_type_with_many_traits_finds_the_member_of_each_trait() {
    let mut source = String::from("pub struct S;\n");
    let mut calls = String::new();
    let mut expected = Vec::new();
    for n in 0..20 {
        source.push_str(&format!(
            "pub trait T{n} {{ fn m{n}(&self) {{}} fn all(&self) {{}} }} impl T{n} for S {{}}\n"
        ));
        calls.push_str(&format!("s.m{n}();\n"));
        expected.push(format!("{} s.m{n} -> src/lib.rs#T{n}.m{n}", n + 23));
    }
    source.push_str(&format!("pub fn run(s: S) {{\n{calls}s.all();\n}}\n"));
    expected.push("43 s.all Ambiguous".to_string());
    assert_eq!(edges(&[("src/lib.rs", &source)], "src/lib.rs"), expected);

    // `Base` is above one of the ten interfaces.
    let interfaces: Vec<String> = (0..10).map(|n| format!("I{n}")).collect();
    let mut java = String::from("interface Base { default void base() {} }\n");
    for name in &interfaces {
        let above = if name == "I7" { " extends Base" } else { "" };
        java.push_str(&format!(
            "interface {name}{above} {{ default void run{name}() {{}} }}\n"
        ));
    }
    java.push_str(&format!(
        "class A implements {} {{\n    void run() {{\n        base();\n        runI3();\n    }}\n}}\n",
        interfaces.join(", ")
    ));
    assert_eq!(
        edges(&[("A.java", &java)], "A.java"),
        ["14 base -> A.java#Base.base", "15 runI3 -> A.java#I3.runI3"]
    );
}
