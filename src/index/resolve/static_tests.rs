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

/// The Java compiler tries a method with a rest parameter last.
#[test]
fn test_java_selects_the_exact_overload_before_a_rest_parameter() {
    let source = r#"
class Log {
    Log() {}
    Log(String... names) {}
    static String fmt() { return ""; }
    static String[] all() { return null; }
    static void info(String text) {}
    static void info(String text, Object... values) {}
    static int max(int a, int b) { return a; }
    static int max(int a, int b, int... rest) { return a; }
    static void one(String text) {}
    static void one(String... texts) {}
    static void size(long size) {}
    static void size(int size, int... rest) {}
    static void check(Object value) {}
    static void check(Object value, Object message) {}
    static void check(Object value, String message, Object... values) {}
    static void put(int size) {}
    static void put(String text, int... sizes) {}
    static void see(CharSequence text) {}
    static void see(String text, int... sizes) {}
    static void all(Object value) {}
    static void all(Object... values) {}
    static void next(int count, char... values) {}
    static void next(int count, int start, int end) {}
    static void next(int count, int start, int end, char... values) {}
    void run(String s, String[] list, int q) {
        info(fmt());
        info("a" + s);
        info(s);
        info(s, q);
        max(1, 2);
        max(q + 1, q);
        max(1, 2, 3);
        new Log();
        one(s);
        one("a");
        one(all());
        one(list);
        size(q + 1);
        check(s, "text");
        check(s, "text" + q);
        check(s, s, q);
        put("text");
        see("text");
        all(1);
        all(list);
        next(q + 1, 32, 127);
    }
}
"#;
    let edges = edges(&[("Log.java", source)], "Log.java");
    let called: Vec<&str> = edges
        .iter()
        .filter(|edge| !edge.contains(" fmt ") && !edge.starts_with("38 all "))
        .map(String::as_str)
        .collect();
    assert_eq!(
        called,
        [
            "28 info -> Log.java#Log.info",
            "29 info -> Log.java#Log.info",
            "30 info -> Log.java#Log.info",
            "31 info -> Log.java#Log.info~2",
            "32 max -> Log.java#Log.max",
            "33 max -> Log.java#Log.max",
            "34 max -> Log.java#Log.max~2",
            "35 Log -> Log.java#Log.Log",
            "36 one -> Log.java#Log.one",
            "37 one -> Log.java#Log.one",
            // The argument can be an array, which the rest parameter takes.
            "38 one Ambiguous",
            "39 one Ambiguous",
            // The types at the position are different.
            "40 size Ambiguous",
            // `Object` takes each value, and the rest parameter comes last.
            "41 check -> Log.java#Log.check~2",
            "42 check -> Log.java#Log.check~2",
            "43 check -> Log.java#Log.check~3",
            // An `int` cannot take the text.
            "44 put -> Log.java#Log.put~2",
            // The types do not tell that a `CharSequence` takes the text.
            "45 see Ambiguous",
            "46 all -> Log.java#Log.all~2",
            "47 all Ambiguous",
            // The literals leave two overloads, with and without the rest.
            "48 next -> Log.java#Log.next~2",
        ]
    );
}

/// C# selects the method without a default value and the normal form of a
/// `params` method first.
#[test]
fn test_csharp_selects_the_exact_overload() {
    let source = r#"
class Log {
    Log() {}
    Log(int size = 0) {}
    static string Fmt() { return ""; }
    static void Warn(string text) {}
    static void Warn(string text, bool force = false) {}
    static void Info(string text) {}
    static void Info(string text, params object[] values) {}
    static void One(object value) {}
    static void One(params object[] values) {}
    static object Get(string key) { return key; }
    static T Get<T>(string key, T other = default) { return other; }
    static T Make<T>(string key) { return default; }
    static object Make(string key, bool force = false) { return key; }
    void Run(string s) {
        Warn(s);
        Warn(Fmt());
        Warn(s, true);
        Warn(force: true, text: s);
        Warn(text: s);
        Info("a");
        Info(Fmt());
        new Log();
        One(Fmt());
        Get("a");
        Get<int>("a");
        Make<int>("a");
        Make("a");
    }
}
"#;
    let edges = edges(&[("Log.cs", source)], "Log.cs");
    let called: Vec<&str> = edges
        .iter()
        .filter(|edge| !edge.contains(" Fmt "))
        .map(String::as_str)
        .collect();
    assert_eq!(
        called,
        [
            "17 Warn -> Log.cs#Log.Warn",
            "18 Warn -> Log.cs#Log.Warn",
            "19 Warn -> Log.cs#Log.Warn~2",
            "20 Warn -> Log.cs#Log.Warn~2",
            // The names of the parameters are not known.
            "21 Warn Ambiguous",
            "22 Info -> Log.cs#Log.Info",
            "23 Info -> Log.cs#Log.Info",
            "24 Log -> Log.cs#Log.Log",
            // The argument can be an array.
            "25 One Ambiguous",
            "26 Get -> Log.cs#Log.Get",
            // The type arguments select the generic method.
            "27 Get Ambiguous",
            "28 Make -> Log.cs#Log.Make",
            "29 Make Ambiguous",
        ]
    );
}

/// Java and C# do not select an overload that the place of the call cannot use.
#[test]
fn test_an_exact_overload_that_the_call_cannot_use_is_not_selected() {
    let java = "package shop;\n\npublic class Log {\n    private Log() {}\n    public Log(String... names) {}\n    static void info(String text) {}\n    public static void info(String text, Object... values) {}\n    static class Inner {\n        Log make() { return new Log(); }\n    }\n}\n";
    let main = "import shop.Log;\n\nclass Main {\n    void run(String s) {\n        new Log();\n        Log.info(s);\n    }\n}\n";
    let near = "package shop;\n\nclass Near {\n    void run(String s) {\n        new Log();\n        Log.info(s);\n    }\n}\n";
    let files = [
        ("shop/Log.java", java),
        ("Main.java", main),
        ("shop/Near.java", near),
    ];
    let log = "shop/Log.java#Log";
    assert_eq!(
        edges(&files, "shop/Log.java"),
        [format!("9 Log -> {log}.Log")]
    );
    assert_eq!(
        edges(&files, "Main.java"),
        ["5 Log Ambiguous", "6 Log.info Ambiguous"]
    );
    let info = format!("6 Log.info -> {log}.info");
    assert_eq!(
        edges(&files, "shop/Near.java"),
        ["5 Log Ambiguous".to_string(), info]
    );

    let source = "public class Log {\n    Log() {}\n    public Log(params string[] names) {}\n    internal static void Info(string text) {}\n    public static void Info(string text, params object[] values) {}\n    static Log Make() { return new Log(); }\n}\nclass Main {\n    void Run(string s) {\n        new Log();\n        Log.Info(s);\n    }\n}\n";
    assert_eq!(
        edges(&[("Log.cs", source)], "Log.cs"),
        [
            "6 Log -> Log.cs#Log.Log",
            "10 Log Ambiguous",
            "11 Log.Info -> Log.cs#Log.Info",
        ]
    );
}

/// C++ prefers a function without a parameter pack. It has no such rule for a
/// default value and for a C ellipsis: such a call does not compile.
#[test]
fn test_cpp_selects_the_overload_without_a_parameter_pack() {
    let source = r#"
int size();
template <class T> void show(T first) {}
template <class T, class... Rest> void show(T first, Rest... rest) {}
void text(const char *line) {}
template <class... Rest> void text(const char *line, Rest &&...rest) {}
void none() {}
template <class... Rest> void none(Rest... rest) {}
void old(int a) {}
void old(int a, ...) {}
void run() {
  show(size());
  show(1, 2);
  text(__FILE__);
  text("a", size());
  none();
  none(1);
  text<>("a");
}
"#;
    let edges = edges(&[("a.cpp", source)], "a.cpp");
    let called: Vec<&str> = edges
        .iter()
        .filter(|edge| !edge.contains(" size "))
        .map(String::as_str)
        .collect();
    assert_eq!(
        called,
        [
            "12 show -> a.cpp#show",
            "13 show -> a.cpp#show~2",
            "14 text -> a.cpp#text",
            "15 text -> a.cpp#text~2",
            "16 none -> a.cpp#none",
            "17 none -> a.cpp#none~2",
            // The call names the template.
            "18 text Ambiguous",
        ]
    );
}

/// A type `T` of the repository, in a file that the other files can see.
const RUST_T: (&str, &str) = (
    "src/other.rs",
    "pub struct T;\nimpl T {\n    pub fn id(&self) {}\n    pub fn make() {}\n}\n",
);

#[test]
fn test_rust_type_parameter_is_not_a_type_of_the_repository() {
    let source = r#"
mod other;
trait Wait {
    fn id(&self) {}
    fn twice(&self) {
        self.id();
    }
}
trait Make {
    fn make();
}
struct Handle;
impl Wait for Handle {
    fn id(&self) {}
}
impl Wait for u8 {}
struct Entry<'a, K, T> {
    key: &'a K,
    value: T,
}
impl<'a, K, T> Entry<'a, K, T> {
    fn remove(self) -> T {
        self.value
    }
    fn key(&self) -> &K {
        self.key
    }
    fn cast<U: Default>(&self) -> U {
        U::default()
    }
}
impl<T: Wait> Wait for &mut T {
    fn id(&self) {
        self.again();
    }
}
trait Again {
    fn again(&self) {}
}
impl<T> Again for T {}
fn shadowed(entry: Entry<'_, Handle, Handle>) {
    let entry = entry.remove();
    entry.id();
}
fn plain(entry: &mut Entry<'_, u8, Handle>, last: Entry<'_, u8, Handle>) {
    let handle = last.remove();
    handle.id();
    let key = entry.key();
    key.id();
}
fn generic<T: Wait + Make>(entry: Entry<'_, u8, T>, value: T) {
    value.id();
    T::make();
    let inner = entry.remove();
    inner.id();
    let cast: T = inner;
    cast.id();
}
fn real(value: other::T) {
    value.id();
    other::T::make();
}
"#;
    let files = [("src/lib.rs", source), RUST_T];
    let edges = edges(&files, "src/lib.rs");
    let called: Vec<&str> = edges
        .iter()
        .filter(|edge| edge.contains("id ") || edge.contains("make "))
        .map(String::as_str)
        .collect();
    assert_eq!(
        called,
        [
            "6 self.id -> src/lib.rs#Wait.id",
            "43 entry.id -> src/lib.rs#Handle.id",
            "47 handle.id -> src/lib.rs#Handle.id",
            "49 key.id Unresolved",
            "52 value.id Unresolved",
            "53 T::make Unresolved",
            "55 inner.id Unresolved",
            "57 cast.id Unresolved",
            "60 value.id -> src/other.rs#T.id",
            "61 other::T::make -> src/other.rs#T.make",
        ]
    );
}

/// A method of `impl<T> Trait for T` is not a method of the type `T` of the
/// file, and the block has no type for `self`.
#[test]
fn test_rust_blanket_implementation_gives_no_method_to_a_type() {
    let source = r#"
#[derive(Clone)]
pub struct T;
pub trait Wait {
    fn id(&self);
    fn go(&self);
}
impl T {
    pub fn own(&self) {}
}
impl<T: Clone> Wait for &mut T {
    fn id(&self) {}
    fn go(&self) {
        self.id();
    }
}
pub fn run(mut value: T) {
    value.own();
    let reference = &mut value;
    reference.id();
}
"#;
    assert_eq!(
        edges(&[("src/lib.rs", source)], "src/lib.rs"),
        [
            "14 self.id Unresolved",
            "18 value.own -> src/lib.rs#T.own",
            "20 reference.id Unresolved",
        ]
    );
}

/// The type parameter of the containing type gives the type argument of the
/// receiver in each language, also when the repository has a type `T`.
#[test]
fn test_a_result_with_a_type_parameter_has_the_type_argument_of_the_receiver() {
    let java = r#"
class T {
    void id() {}
}
interface Named { void id(); }
class Handle implements Named {
    public void id() {}
}
class Box<K, T extends Named> {
    T value;
    T get() { return value; }
    <U> U cast() { return null; }
    <T extends Named> T own() { return null; }
    void inside() {
        value.id();
    }
}
class Main {
    void run(Box<String, Handle> box, Box raw) {
        Handle first = box.get();
        var second = box.get();
        second.id();
        box.get().id();
        raw.get().id();
        box.own().id();
    }
    <T extends Named> void generic(Box<String, T> box, T value) {
        box.get().id();
        value.id();
    }
}
"#;
    let csharp = r#"
class T {
    public void Id() {}
}
class Handle {
    public void Id() {}
}
class Box<K, T> where T : new() {
    T value;
    public T Get() { return value; }
    public T Own<T>() { return default; }
    void Inside() {
        value.Id();
        new T();
    }
}
class Main {
    void Run(Box<string, Handle> box) {
        var second = box.Get();
        second.Id();
        box.Get().Id();
        box.Own<Handle>().Id();
    }
    void Generic<T>(Box<string, T> box, T value) {
        box.Get().Id();
        value.Id();
    }
}
"#;
    let cpp = r#"
struct T {
  void id() {}
  static void make() {}
};
struct Handle {
  void id() {}
};
namespace lib {
template <int N, class T> struct Box {
  T value;
  T get() { return value; }
  T *out();
  void inside() {
    value.id();
    T::make();
  }
};
template <int N, class T> T *Box<N, T>::out() { return &value; }
}
void run(lib::Box<1, Handle> box) {
  auto second = box.get();
  second.id();
  box.get().id();
  auto third = box.out();
  third->id();
}
template <class T> void generic(lib::Box<1, T> box, T value) {
  box.get().id();
  value.id();
}
"#;
    let go = r#"package a

type T struct{}

func (t T) Id() {}

type Handle struct{}

func (h Handle) Id() {}

type Box[K any, V any] struct {
	value V
}

func (b *Box[K, T]) Get() T { return b.value }

func run(box *Box[string, Handle]) {
	second := box.Get()
	second.Id()
	box.Get().Id()
}

type ider interface{ Id() }

func generic[T ider](box *Box[string, T], value T) {
	box.Get().Id()
	value.Id()
}
"#;
    let cases: [(&str, &str, &str, &[&str]); 4] = [
        (
            "Main.java",
            java,
            ".id ",
            &[
                "15 value.id Unresolved",
                "22 second.id -> Main.java#Handle.id",
                "23 (..).id -> Main.java#Handle.id",
                "24 (..).id Unresolved",
                "25 (..).id Unresolved",
                "28 (..).id Unresolved",
                "29 value.id Unresolved",
            ],
        ),
        (
            "Main.cs",
            csharp,
            ".Id ",
            &[
                "13 value.Id Unresolved",
                "20 second.Id -> Main.cs#Handle.Id",
                "21 (..).Id -> Main.cs#Handle.Id",
                "22 (..).Id Unresolved",
                "25 (..).Id Unresolved",
                "26 value.Id Unresolved",
            ],
        ),
        (
            "main.cpp",
            cpp,
            ".id ",
            &[
                "15 value.id Unresolved",
                "23 second.id -> main.cpp#Handle.id",
                "24 (..).id -> main.cpp#Handle.id",
                "26 third.id -> main.cpp#Handle.id",
                "29 (..).id Unresolved",
                "30 value.id Unresolved",
            ],
        ),
        (
            "a.go",
            go,
            ".Id ",
            &[
                "19 second.Id -> a.go#Handle.Id",
                "20 (..).Id -> a.go#Handle.Id",
                "26 (..).Id Unresolved",
                "27 value.Id Unresolved",
            ],
        ),
    ];
    for (file, source, call, expected) in cases {
        let edges = edges(&[(file, source)], file);
        let called: Vec<&String> = edges.iter().filter(|edge| edge.contains(call)).collect();
        assert_eq!(called, expected, "{file}");
        // `new T()` and `T::make()` name the type parameter.
        let others = [" T ", " T::make "];
        for edge in edges
            .iter()
            .filter(|edge| others.iter().any(|name| edge.contains(name)))
        {
            assert!(edge.ends_with(" Unresolved"), "{file}: {edge}");
        }
    }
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

#[test]
fn regression_cpp_nested_namespaces() {
    let files = [
        ("a.cpp", "namespace x { static int f(int v){return v;} namespace detail { namespace { int k(int v){return v;} } int g(int v){ return f(v)+k(v); } } }"),
        ("b.cpp", "namespace y { namespace detail { int f(int v){return v+1;} int k(int v){return v+1;} } }"),
    ];
    assert_eq!(
        edges(&files, "a.cpp"),
        ["1 f -> a.cpp#x.f", "1 k -> a.cpp#x.detail.k"]
    );
}

#[test]
fn regression_cpp_base_scope() {
    for (prefix, base, target) in [
        ("namespace o { struct Base {int bm();};", "::Base", "Base"),
        ("namespace o { using Base = q::Base;", "Base", "q.Base"),
        ("namespace o { using q::Base;", "Base", "q.Base"),
        (
            "struct Outer { struct Base {int bm();}; }; struct Child : Outer {",
            "Base",
            "Outer.Base",
        ),
    ] {
        let source = format!("struct Base{{int bm();}}; namespace q{{struct Base{{int bm();}};}} {prefix} struct D : {base} {{ int a(){{return bm();}} }}; }};");
        assert_eq!(
            edges(&[("a.cpp", &source)], "a.cpp"),
            [format!("1 bm -> a.cpp#{target}.bm")],
            "{source}"
        );
    }
}

#[test]
fn regression_incompatible_overloads() {
    for (file,source) in [
        ("A.java", "class Marker {} class Base { void log(String s){} } class Sub extends Base { void log(Marker m){} void log(Marker m, Object... rest){} void run(String s){ log(s); log(\"x\"); } }"),
        ("A.cs", "interface Marker {} class Base { public void log(string s){} } class Sub : Base { void log(Marker m){} void log(Marker m, params object[] rest){} void run(string s){ log(s); log(\"x\"); } }")
    ] {
        assert_eq!(edges(&[(file,source)],file), vec![format!("1 log -> {file}#Base.log");2]);
    }
}

#[test]
fn regression_cpp_inherited_definition() {
    let files = [
        ("a.hpp", "namespace a { struct Base{int v();}; struct S:Base{int g();}; } namespace b { struct Base{int v();}; struct D:Base{int go();}; }"),
        ("a.cpp", "#include \"a.hpp\"\nnamespace a { int Base::v(){return 1;} int S::g(){return v();} } namespace b { int Base::v(){return 2;} int D::go(){return v();} }"),
    ];
    assert_eq!(
        edges(&files, "a.cpp"),
        ["2 v -> a.cpp#a.Base.v", "2 v -> a.cpp#b.Base.v"]
    );
}

#[test]
fn regression_partial_base_fields() {
    let source = "namespace R; public partial class Form { protected Bor bor = new Bor(); } public partial class Form { public void Show(){} } public class Bor { public int Get() => 1; } public class Main : Form { void Click(){ bor.Get(); } }";
    let calls = edges(&[("A.cs", source)], "A.cs");
    assert!(
        calls.iter().any(|s| s.ends_with(" -> A.cs#Bor.Get")),
        "{calls:?}"
    );
}

#[test]
fn regression_cpp_dependent_base() {
    let source = "struct Base{int bm(){return 1;}}; struct Real{int bm(){return 2;}}; template<class Base> struct Mix : Base { int a(){ return this->bm(); } };";
    let calls = edges(&[("a.cpp", source)], "a.cpp");
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].contains(" -> "), "{calls:?}");
}

#[test]
fn regression_java_empty_varargs() {
    let source = "class A { void f(String s, Annotation... a){} void f(String s, Serializable x, Annotation... a){} void f(Class<?> c){} void run(String s){f(s);} }";
    assert_eq!(
        edges(&[("A.java", source)], "A.java"),
        ["1 f -> A.java#A.f"]
    );
}

#[test]
fn regression_rust_unknown_associated_function() {
    let files = [
        (
            "lib.rs",
            "use security_framework::policy::SecPolicy; fn run(){ SecPolicy::create_ssl(); }",
        ),
        ("tests/helpers.rs", "fn create_ssl() {}"),
    ];
    let calls = edges(&files, "lib.rs");
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].contains(" -> "), "{calls:?}");
}

#[test]
fn regression_rust_unknown_item_is_not_its_module() {
    let files = [
        (
            "src/lib.rs",
            "mod policy; use crate::policy::SecPolicy; pub fn run() {SecPolicy::create_ssl();}",
        ),
        (
            "src/policy.rs",
            "make_type!(SecPolicy); #[test] fn create_ssl() {}",
        ),
    ];
    let calls = edges(&files, "src/lib.rs");
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].contains(" -> "), "{calls:?}");
}
