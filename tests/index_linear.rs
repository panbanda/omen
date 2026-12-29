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
    let read = |path: &Path| {
        if path == Path::new(file) {
            Ok(source.as_bytes().to_vec())
        } else {
            Err(omen::core::Error::git("no such file".to_string()))
        }
    };
    let list = |_: &Path| -> Vec<PathBuf> { Vec::new() };
    CodeIndex::build(Path::new("."), &[PathBuf::from(file)], &read, &list)
}

fn analyze(sources: &[(String, String)]) -> Analysis {
    let texts: HashMap<&Path, &str> = sources
        .iter()
        .map(|(name, text)| (Path::new(name), text.as_str()))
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
    let index = CodeIndex::build(Path::new("."), &files, &read, &list);
    Analyzer::new().analyze_index(&index, &HashSet::new())
}

fn timed_build(file: &str, source: &str) -> Duration {
    let started = std::time::Instant::now();
    let index = build(file, source);
    let elapsed = started.elapsed();
    drop(index);
    elapsed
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
    for (file, source) in nested_blocks_at(20_000) {
        let elapsed = timed_build(file, &source);
        eprintln!("{file}: {elapsed:?}");
        assert!(elapsed.as_secs() < 30, "{file}: {elapsed:?}");
    }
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
    for (file, source) in classes_with_methods(50_000) {
        let elapsed = timed_build(file, &source);
        eprintln!("{file}: {elapsed:?}");
        assert!(elapsed.as_secs() < 30, "{file}: {elapsed:?}");
    }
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
    let sources = inheritance_chain(100_000);
    let started = std::time::Instant::now();
    let analysis = analyze(&sources);
    let elapsed = started.elapsed();
    eprintln!("{elapsed:?}");
    assert_eq!(analysis.classes.len(), 100_000);
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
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
    for (file, source) in constructor_call_classes(200_000) {
        let elapsed = timed_build(file, &source);
        eprintln!("{file}: {elapsed:?}");
        assert!(elapsed.as_secs() < 30, "{file}: {elapsed:?}");
    }
}

#[test]
fn test_csharp_nested_blocks_are_indexed() {
    let index = build("deep.cs", &nested_csharp(2_000));
    assert!(!index.files.is_empty());
}

#[test]
#[ignore = "timing: run in release"]
fn timing_csharp_nested_blocks_are_linear() {
    let elapsed = timed_build("deep.cs", &nested_csharp(200_000));
    eprintln!("deep.cs: {elapsed:?}");
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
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

/// The processor time to build the index of one file with `size` definitions
/// of one name.
fn same_name_build(file: &str, size: usize) -> Duration {
    let source = same_name_definitions(size)
        .into_iter()
        .find(|(name, _)| *name == file)
        .map(|(_, source)| source)
        .expect("a language");
    let started = timing::Stopwatch::start();
    let index = build(file, &source);
    let elapsed = started.elapsed();
    drop(index);
    elapsed
}

#[test]
#[ignore = "timing: run in release"]
fn timing_same_name_definitions_are_linear() {
    for (file, _) in same_name_definitions(0) {
        // The faster languages need more definitions to reach the floor of the check.
        let start = match file {
            "same.go" | "same.js" | "same.php" | "same.py" | "same.rs" | "same.ts" | "same.tsx" => {
                40_000
            }
            _ => 20_000,
        };
        timing::assert_scales_linearly(file, start, |size| same_name_build(file, size));
    }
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
