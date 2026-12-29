//! Calls in the languages with declared types: Go, Rust, Java, C, C++, and C#.

use super::testing::rows;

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
