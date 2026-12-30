use super::*;

fn index_of(sources: &[(&str, &str)]) -> CodeIndex {
    let directory = tempfile::tempdir().unwrap();
    let mut files = Vec::new();
    for (name, text) in sources {
        let path = directory.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        files.push(path);
    }
    CodeIndex::from_files(directory.path(), &files)
}

/// The dependency between two files of the sources. The order of the two files
/// does not change the answer.
fn dependency(sources: &[(&str, &str)], left: &str, right: &str) -> Dependency {
    let index = index_of(sources);
    let facts = of_pairs(&index, &[(left, right), (right, left)]);
    assert_eq!(facts[0], facts[1], "{left} {right}");
    facts[0].dependency
}

/// The sources of one language: `user` depends on `owner`, and `other` has no
/// relation to them.
struct Case {
    sources: &'static [(&'static str, &'static str)],
    user: &'static str,
    owner: &'static str,
    other: &'static str,
    expected: Dependency,
}

const CASES: &[Case] = &[
    Case {
        sources: &[
            ("go.mod", "module example.com/shop\n"),
            (
                "main.go",
                "package main\n\nimport \"example.com/shop/util\"\n\nfunc main() { util.A() }\n",
            ),
            ("util/a.go", "package util\n\nfunc A() {}\n"),
            ("other/o.go", "package other\n\nfunc O() {}\n"),
        ],
        user: "main.go",
        owner: "util/a.go",
        other: "other/o.go",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            ("p/a.go", "package p\n\nfunc A() { b() }\n"),
            ("p/b.go", "package p\n\nfunc b() {}\n"),
            ("p/c.go", "package p\n\nfunc c() {}\n"),
        ],
        user: "p/a.go",
        owner: "p/b.go",
        other: "p/c.go",
        expected: Dependency::Call,
    },
    Case {
        sources: &[
            ("Cargo.toml", "[package]\nname = \"shop\"\n"),
            ("src/lib.rs", "pub mod a;\npub mod b;\npub mod c;\n"),
            (
                "src/a.rs",
                "use crate::b::Cart;\n\npub fn run(cart: Cart) {}\n",
            ),
            ("src/b.rs", "pub struct Cart;\n"),
            ("src/c.rs", "pub fn c() {}\n"),
        ],
        user: "src/a.rs",
        owner: "src/b.rs",
        other: "src/c.rs",
        expected: Dependency::Import,
    },
    // A path without a `use` statement names the module too.
    Case {
        sources: &[
            ("Cargo.toml", "[package]\nname = \"shop\"\n"),
            ("src/lib.rs", "pub mod a;\npub mod b;\npub mod c;\n"),
            ("src/a.rs", "pub fn run() { crate::b::help(); }\n"),
            ("src/b.rs", "pub fn help() {}\n"),
            ("src/c.rs", "pub fn c() {}\n"),
        ],
        user: "src/a.rs",
        owner: "src/b.rs",
        other: "src/c.rs",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            ("a.py", "from b import help_it\n\nhelp_it()\n"),
            ("b.py", "def help_it():\n    pass\n"),
            ("c.py", "def c():\n    pass\n"),
        ],
        user: "a.py",
        owner: "b.py",
        other: "c.py",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            (
                "a.ts",
                "import type { B } from './b';\nexport type A = B;\n",
            ),
            ("b.ts", "export interface B { n: number }\n"),
            ("c.ts", "export const c = 1;\n"),
        ],
        user: "a.ts",
        owner: "b.ts",
        other: "c.ts",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            (
                "a.tsx",
                "import { B } from './b';\nexport const A = () => <B />;\n",
            ),
            ("b.tsx", "export const B = () => <p />;\n"),
            ("c.tsx", "export const C = () => <p />;\n"),
        ],
        user: "a.tsx",
        owner: "b.tsx",
        other: "c.tsx",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            ("a.js", "const b = require('./b');\nb.help();\n"),
            ("b.js", "exports.help = function () {};\n"),
            ("c.js", "exports.c = 1;\n"),
        ],
        user: "a.js",
        owner: "b.js",
        other: "c.js",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            (
                "a.jsx",
                "import { B } from './b';\nexport const A = () => <B />;\n",
            ),
            ("b.jsx", "export const B = () => <p />;\n"),
            ("c.jsx", "export const C = () => <p />;\n"),
        ],
        user: "a.jsx",
        owner: "b.jsx",
        other: "c.jsx",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            (
                "src/shop/A.java",
                "package shop;\n\nimport util.B;\n\nclass A {\n    void f() { B.help(); }\n}\n",
            ),
            (
                "src/util/B.java",
                "package util;\n\npublic class B {\n    public static void help() {}\n}\n",
            ),
            ("src/util/C.java", "package util;\n\npublic class C {}\n"),
        ],
        user: "src/shop/A.java",
        owner: "src/util/B.java",
        other: "src/util/C.java",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            (
                "shop/A.java",
                "package shop;\n\nclass A {\n    void f() { B.help(); }\n}\n",
            ),
            (
                "shop/B.java",
                "package shop;\n\nclass B {\n    static void help() {}\n}\n",
            ),
            ("shop/C.java", "package shop;\n\nclass C {}\n"),
        ],
        user: "shop/A.java",
        owner: "shop/B.java",
        other: "shop/C.java",
        expected: Dependency::Call,
    },
    Case {
        sources: &[
            ("a.c", "#include \"b.h\"\n\nvoid a(void) { help(); }\n"),
            ("b.h", "void help(void);\n"),
            ("c.h", "void c(void);\n"),
        ],
        user: "a.c",
        owner: "b.h",
        other: "c.h",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            ("a.cpp", "#include \"b.hpp\"\n\nvoid a() { help(); }\n"),
            ("b.hpp", "void help();\n"),
            ("c.hpp", "void c();\n"),
        ],
        user: "a.cpp",
        owner: "b.hpp",
        other: "c.hpp",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            (
                "A.cs",
                "namespace Shop;\n\nclass A {\n    void F() { B.Help(); }\n}\n",
            ),
            (
                "B.cs",
                "namespace Shop;\n\nclass B {\n    public static void Help() {}\n}\n",
            ),
            ("C.cs", "namespace Shop;\n\nclass C {}\n"),
        ],
        user: "A.cs",
        owner: "B.cs",
        other: "C.cs",
        expected: Dependency::Call,
    },
    Case {
        sources: &[
            ("a.rb", "require_relative 'b'\n\nhelp_it\n"),
            ("b.rb", "def help_it\nend\n"),
            ("c.rb", "def c\nend\n"),
        ],
        user: "a.rb",
        owner: "b.rb",
        other: "c.rb",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            ("a.php", "<?php\nrequire_once 'b.php';\n\nhelp_it();\n"),
            ("b.php", "<?php\nfunction help_it() {}\n"),
            ("c.php", "<?php\nfunction c() {}\n"),
        ],
        user: "a.php",
        owner: "b.php",
        other: "c.php",
        expected: Dependency::Import,
    },
    Case {
        sources: &[
            ("a.sh", "#!/bin/bash\nsource ./b.sh\n\nhelp_it\n"),
            ("b.sh", "help_it() {\n  echo b\n}\n"),
            ("c.sh", "c() {\n  echo c\n}\n"),
        ],
        user: "a.sh",
        owner: "b.sh",
        other: "c.sh",
        expected: Dependency::Import,
    },
];

#[test]
fn test_an_edge_and_no_edge_in_each_language() {
    let mut languages = HashSet::new();
    for case in CASES {
        languages.extend(Language::detect(std::path::Path::new(case.owner)));
        assert_eq!(
            dependency(case.sources, case.user, case.owner),
            case.expected,
            "{} -> {}",
            case.user,
            case.owner
        );
        assert_eq!(
            dependency(case.sources, case.user, case.other),
            Dependency::None,
            "{} -> {}",
            case.user,
            case.other
        );
    }
    // `b.h` is a header of C or C++.
    assert!(languages.len() >= 12, "{languages:?}");
}

#[test]
fn test_a_rust_module_declaration_is_containment() {
    let sources = [
        ("Cargo.toml", "[package]\nname = \"shop\"\n"),
        (
            "src/lib.rs",
            "mod a;\nmod b;\n\npub fn run() { a::help(); }\n",
        ),
        ("src/a.rs", "pub fn help() {}\n"),
        ("src/b.rs", "pub fn other() {}\n"),
    ];
    assert_eq!(
        dependency(&sources, "src/lib.rs", "src/b.rs"),
        Dependency::Module
    );
    // The stronger evidence is the answer: the path `a::help` names the module.
    assert_eq!(
        dependency(&sources, "src/lib.rs", "src/a.rs"),
        Dependency::Import
    );
    assert_eq!(
        dependency(&sources, "src/a.rs", "src/b.rs"),
        Dependency::None
    );
}

/// `crate::b::help` starts with `crate`, which is the crate root. The path
/// does not name the root.
#[test]
fn test_the_start_of_a_rust_path_is_not_a_dependency() {
    let sources = [
        ("Cargo.toml", "[package]\nname = \"shop\"\n"),
        ("src/lib.rs", "pub fn root() {}\n"),
        ("src/a.rs", "pub fn run() { crate::b::help(); }\n"),
        ("src/b.rs", "pub fn help() {}\n"),
    ];
    assert_eq!(
        dependency(&sources, "src/a.rs", "src/lib.rs"),
        Dependency::None
    );
}

#[test]
fn test_a_file_that_the_index_does_not_have_is_unknown() {
    let sources = [("a.rs", "pub fn a() {}\n"), ("Cargo.lock", "version = 3\n")];
    assert_eq!(dependency(&sources, "a.rs", "gone.rs"), Dependency::Unknown);
    assert_eq!(
        dependency(&sources, "a.rs", "Cargo.lock"),
        Dependency::Unknown
    );
}

#[test]
fn test_an_ambiguous_import_is_unknown() {
    let sources = [
        (
            "packages/utils/package.json",
            "{\"name\": \"@acme/utils\", \"exports\": {\"./*\": {\"types\": \"./src/*.ts\", \"default\": \"./src/*.tsx\"}}}",
        ),
        ("packages/utils/src/pair.ts", "export const pair = 1;\n"),
        ("packages/utils/src/pair.tsx", "export const pair = 2;\n"),
        (
            "packages/app/main.ts",
            "import { pair } from '@acme/utils/pair';\nexport const a = pair;\n",
        ),
    ];
    let index = index_of(&sources);
    let main = index
        .files
        .iter()
        .find(|facts| facts.file == "packages/app/main.ts")
        .unwrap();
    assert!(
        matches!(main.imports[0].target_file, ImportTarget::Ambiguous(_)),
        "{:?}",
        main.imports[0].target_file
    );
    assert_eq!(
        dependency(
            &sources,
            "packages/app/main.ts",
            "packages/utils/src/pair.ts"
        ),
        Dependency::Unknown
    );
}

/// A call that agrees with a definition only by its name is not evidence.
#[test]
fn test_a_call_with_only_the_same_name_is_not_an_edge() {
    let sources = [
        ("a.py", "def a(x):\n    x.persist_all()\n"),
        (
            "b.py",
            "class B:\n    def persist_all(self):\n        pass\n",
        ),
    ];
    assert_eq!(dependency(&sources, "a.py", "b.py"), Dependency::None);
}

/// The index resolves no edge for a type in a signature, in the languages that
/// need no import for it. `None` would be a false statement.
#[test]
fn test_a_type_that_the_other_file_defines_is_unknown_without_an_import() {
    let cases: [&[(&str, &str)]; 6] = [
        &[
            ("p/a.go", "package p\n\ntype A struct{ cart Cart }\n"),
            ("p/b.go", "package p\n\ntype Cart struct{}\n"),
        ],
        &[
            (
                "p/A.java",
                "package p;\n\nclass A {\n    private Cart cart;\n}\n",
            ),
            ("p/Cart.java", "package p;\n\nclass Cart {}\n"),
        ],
        &[
            (
                "A.cs",
                "namespace P;\n\nclass A {\n    private Cart cart;\n}\n",
            ),
            ("Cart.cs", "namespace P;\n\nclass Cart {}\n"),
        ],
        &[
            (
                "A.php",
                "<?php\nnamespace P;\n\nclass A {\n    private Cart $cart;\n}\n",
            ),
            ("Cart.php", "<?php\nnamespace P;\n\nclass Cart {}\n"),
        ],
        &[
            ("a.rb", "class A\n  KIND = Shop::Cart\nend\n"),
            ("cart.rb", "module Shop\n  class Cart\n  end\nend\n"),
        ],
        &[
            (
                "src/a.rs",
                "pub struct A {\n    cart: crate::cart::Cart,\n}\n",
            ),
            ("src/cart.rs", "pub struct Cart;\n"),
        ],
    ];
    for sources in cases {
        assert_eq!(
            dependency(sources, sources[0].0, sources[1].0),
            Dependency::Unknown,
            "{}",
            sources[0].0
        );
    }
}

#[test]
fn test_a_pair_with_a_test_file_says_so() {
    let index = index_of(&[
        ("a.py", "def a():\n    pass\n"),
        ("test_a.py", "def test_a():\n    pass\n"),
        ("b.py", "def b():\n    pass\n"),
    ]);
    let facts = of_pairs(&index, &[("a.py", "test_a.py"), ("a.py", "b.py")]);
    let tests: Vec<bool> = facts.iter().map(|facts| facts.has_test_file).collect();
    assert_eq!(tests, [true, false]);
}
