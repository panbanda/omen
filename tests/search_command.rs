//! `search query` and the MCP tool `search` on real repositories: the index is
//! up to date, the two give one answer, and each row tells if it is test code.

#[path = "support/fixture.rs"]
mod fixture;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use fixture::{cli_json, mcp_responses, omen};
use omen::index::build::CodeIndex;
use serde_json::{json, Value};

fn truth_case(language: &str, case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/truth")
        .join(language)
        .join(case)
}

fn copy_directory(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_directory(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A copy of a truth case, because a search writes its index in the project.
fn copy_of(language: &str, case: &str) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    copy_directory(&truth_case(language, case), directory.path());
    directory
}

fn mcp_search(repository: &Path, arguments: &Value) -> Value {
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "search", "arguments": arguments}
    });
    let responses = mcp_responses(repository, &[request]);
    let text = responses[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{responses:?}"));
    serde_json::from_str(text).unwrap()
}

const LANGUAGES: &[(&str, &str)] = &[
    ("bash", "sh"),
    ("c", "c h"),
    ("cpp", "cpp hpp h"),
    ("csharp", "cs"),
    ("go", "go"),
    ("java", "java"),
    ("javascript", "js"),
    ("jsx", "jsx js"),
    ("php", "php"),
    ("python", "py pyi"),
    ("ruby", "rb"),
    ("rust", "rs"),
    ("tsx", "tsx ts"),
    ("typescript", "ts"),
];

/// Each row has the test role that the shared index gives, and the labels of
/// the truth fixture agree. `--exclude-tests` removes the test rows and counts
/// them, and the MCP tool gives the same result.
#[test]
fn each_row_tells_if_it_is_test_code_in_each_language() {
    for (language, extensions) in LANGUAGES {
        let directory = copy_of(language, "test_code");
        let root = directory.path();
        // The path of the file is a part of each document, thus this query
        // finds each function.
        let report = cli_json(root, &["search", "query", extensions, "--top", "0"]);
        let rows: BTreeMap<(String, u64, String), bool> = report["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    (
                        row["file"].as_str().unwrap().to_string(),
                        row["start_line"].as_u64().unwrap(),
                        row["symbol_name"].as_str().unwrap().to_string(),
                    ),
                    row["is_test"].as_bool().unwrap(),
                )
            })
            .collect();

        let files = omen::core::FileSet::from_path_default(root).unwrap();
        let root_path = root.canonicalize().unwrap();
        let paths: Vec<PathBuf> = files
            .files()
            .iter()
            .map(|file| root_path.join(file))
            .collect();
        let index = CodeIndex::from_files(&root_path, &paths);
        let mut compared = 0;
        for file in &index.files {
            for symbol in file.symbols.iter().filter(|symbol| symbol.is_callable()) {
                let key = (
                    file.file.clone(),
                    u64::from(symbol.range.start_line),
                    symbol.name.clone(),
                );
                if let Some(is_test) = rows.get(&key) {
                    assert_eq!(*is_test, symbol.is_test(), "{language}: {key:?}");
                    compared += 1;
                }
            }
        }
        assert_eq!(compared, rows.len(), "{language}: {rows:?}");

        let labels: Value = serde_json::from_str(
            &std::fs::read_to_string(truth_case(language, "test_code").join("labels.json"))
                .unwrap(),
        )
        .unwrap();
        let mut roles = BTreeSet::new();
        for label in labels["tests"].as_array().unwrap() {
            let Some(name) = label["name"].as_str() else {
                continue;
            };
            let key = (
                label["file"].as_str().unwrap().to_string(),
                label["line"].as_u64().unwrap(),
                name.to_string(),
            );
            if let Some(is_test) = rows.get(&key) {
                let role = label["role"].as_str().unwrap();
                assert_eq!(*is_test, role != "none", "{language}: {label}");
                roles.insert(role != "none");
            }
        }
        assert_eq!(roles.len(), 2, "{language}: the labels need the two roles");

        let excluded = cli_json(
            root,
            &[
                "search",
                "query",
                extensions,
                "--top",
                "0",
                "--exclude-tests",
            ],
        );
        let tests = rows.values().filter(|is_test| **is_test).count();
        assert_eq!(excluded["tests_excluded"], tests, "{language}");
        let left = excluded["results"].as_array().unwrap();
        assert_eq!(left.len(), rows.len() - tests, "{language}");
        assert!(left.iter().all(|row| row["is_test"] == false), "{language}");
        let mcp = mcp_search(
            root,
            &json!({"query": extensions, "exclude_tests": true, "top_k": 1000, "limit": 0}),
        );
        // The CLI puts diagnostics in the report. MCP puts the same block
        // in the envelope, alongside the result.
        let mut expected = excluded;
        let unread = expected.as_object_mut().unwrap().remove("not_analyzed");
        assert_eq!(mcp.get("not_analyzed"), unread.as_ref(), "{language}");
        assert_eq!(mcp["result"], expected, "{language}");
    }
}

/// The path of `src/checks.rs` follows no test convention. Only the declaration
/// in `src/lib.rs` makes it test code, and a change of that file alone must
/// change the rows of the module file.
#[test]
fn a_rust_module_file_follows_its_declaration() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    std::fs::create_dir_all(root.join("src/checks")).unwrap();
    std::fs::write(
        root.join("src/checks.rs"),
        "mod deep;\nfn widget_one() {}\n",
    )
    .unwrap();
    std::fs::write(root.join("src/checks/deep.rs"), "fn widget_two() {}\n").unwrap();
    let rows = |declaration: &str| -> Vec<(String, bool)> {
        std::fs::write(
            root.join("src/lib.rs"),
            format!("{declaration}\npub fn widget_three() {{}}\n"),
        )
        .unwrap();
        let report = cli_json(
            root,
            &["search", "query", "widget_one widget_two widget_three"],
        );
        assert_eq!(
            mcp_search(
                root,
                &json!({"query": "widget_one widget_two widget_three"})
            )["result"],
            report
        );
        let mut rows: Vec<(String, bool)> = report["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["symbol_name"].as_str().unwrap().to_string(),
                    row["is_test"].as_bool().unwrap(),
                )
            })
            .collect();
        rows.sort();
        rows
    };
    let row = |name: &str, is_test: bool| (name.to_string(), is_test);
    let expected = |is_test| {
        [
            row("widget_one", is_test),
            row("widget_three", false),
            row("widget_two", is_test),
        ]
    };
    assert_eq!(rows("mod checks;"), expected(false));
    assert_eq!(rows("#[cfg(test)]\nmod checks;"), expected(true));
    assert_eq!(rows("mod checks;"), expected(false));
}

/// Runs the query and gives its report and its messages.
fn query_with_messages(root: &Path, query: &str) -> (Value, String) {
    let output = omen(root)
        .args(["search", "query", query])
        .output()
        .unwrap();
    let messages = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{messages}");
    (serde_json::from_slice(&output.stdout).unwrap(), messages)
}

#[test]
fn a_query_updates_the_index_and_says_so_only_when_it_has_work() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    std::fs::write(root.join("a.go"), "package a\n\nfunc FirstThing() {}\n").unwrap();
    let (report, messages) = query_with_messages(root, "FirstThing");
    assert_eq!(report["results"][0]["symbol_name"], "FirstThing");
    assert_eq!(messages.lines().count(), 1, "{messages}");
    assert!(messages.contains("Updating the search index"), "{messages}");

    let database = root.join(".omen/search.db");
    let before = std::fs::metadata(&database).unwrap().modified().unwrap();
    let (again, messages) = query_with_messages(root, "FirstThing");
    assert_eq!(again, report);
    assert_eq!(messages, "");
    let after = std::fs::metadata(&database).unwrap().modified().unwrap();
    assert_eq!(before, after, "an index that is up to date gets no write");

    std::fs::write(root.join("b.go"), "package a\n\nfunc BrandNewThing() {}\n").unwrap();
    let (report, messages) = query_with_messages(root, "BrandNewThing");
    assert_eq!(report["results"][0]["file"], "b.go");
    assert!(messages.contains("1 files to read"), "{messages}");
    let mcp = mcp_search(root, &json!({"query": "BrandNewThing"}));
    assert_eq!(mcp["result"], report);
}

#[test]
fn a_project_that_omen_cannot_write_gives_the_same_results_with_a_message() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    std::fs::write(root.join("a.go"), "package a\n\nfunc FirstThing() {}\n").unwrap();
    let (written, _) = query_with_messages(root, "FirstThing");
    std::fs::remove_dir_all(root.join(".omen")).unwrap();
    // Root ignores the permissions of a directory, thus the test uses a file.
    std::fs::write(root.join(".omen"), "not a directory").unwrap();
    let (in_memory, messages) = query_with_messages(root, "FirstThing");
    assert_eq!(in_memory, written);
    assert!(messages.contains(".omen/search.db"), "{messages}");
    assert!(messages.contains("in memory"), "{messages}");
    let mcp = mcp_search(root, &json!({"query": "FirstThing"}));
    assert_eq!(mcp["result"], written);
}

/// One function for each language, with a name that has more than one part.
/// `middle` and `part` are not full words of the file.
const NAMES_WITH_PARTS: &[(&str, &str)] = &[
    ("a.sh", "first_middle_part() {\n  echo one\n}\n"),
    ("a.c", "int first_middle_part(void) { return 1; }\n"),
    ("a.cpp", "int firstMiddlePart() { return 1; }\n"),
    ("a.cs", "class A { int FirstMiddlePart() { return 1; } }\n"),
    (
        "a.go",
        "package a\n\nfunc FirstMiddlePart() int { return 1 }\n",
    ),
    (
        "a.java",
        "class A { int firstMiddlePart() { return 1; } }\n",
    ),
    ("a.js", "function firstMiddlePart() { return 1; }\n"),
    ("a.jsx", "function FirstMiddlePart() { return <b />; }\n"),
    ("a.php", "<?php\nfunction firstMiddlePart() { return 1; }\n"),
    ("a.py", "def first_middle_part():\n    return 1\n"),
    ("a.rb", "def first_middle_part\n  1\nend\n"),
    ("a.rs", "fn first_middle_part() -> u32 { 1 }\n"),
    ("a.ts", "function firstMiddlePart(): number { return 1; }\n"),
    ("a.tsx", "function FirstMiddlePart() { return <b />; }\n"),
];

#[test]
fn a_part_of_a_name_finds_the_symbol_in_each_language_and_in_several_projects() {
    for (file, source) in NAMES_WITH_PARTS {
        let directory = tempfile::tempdir().unwrap();
        let (root, other) = (
            directory.path().join("root"),
            directory.path().join("root/other"),
        );
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(root.join("plain.py"), "def unrelated():\n    pass\n").unwrap();
        std::fs::write(other.join(file), source).unwrap();

        let report = cli_json(&root, &["search", "query", "middle"]);
        assert_eq!(report["match"], "identifier_parts", "{file}: {report}");
        assert_eq!(report["results"].as_array().unwrap().len(), 1, "{file}");
        let mcp = mcp_search(&root, &json!({"query": "middle"}));
        assert_eq!(mcp["result"], report, "{file}");

        let full = report["results"][0]["symbol_name"].as_str().unwrap();
        let report = cli_json(&root, &["search", "query", full]);
        assert_eq!(report["match"], "words", "{file}");
        let absent = cli_json(&root, &["search", "query", "zebra"]);
        assert_eq!(absent["match"], Value::Null, "{file}");
        assert_eq!(absent["results"], json!([]), "{file}");

        // The second project has the only symbol with the part.
        let first = directory.path().join("first");
        std::fs::create_dir(&first).unwrap();
        std::fs::write(first.join("plain.py"), "def unrelated():\n    pass\n").unwrap();
        let project = other.to_str().unwrap();
        let report = cli_json(
            &first,
            &["search", "query", "middle", "--include-project", project],
        );
        assert_eq!(report["match"], "identifier_parts", "{file}");
        assert_eq!(report["results"][0]["file"], format!("[other] {file}"));
    }
}

/// The kinds of the labels that `--kind type` gives. A module is a type only in
/// Ruby.
fn is_type_label(language: &str, kind: &str) -> bool {
    match kind {
        "class" | "struct" | "interface" | "trait" | "enum" | "type_alias" => true,
        "module" => language == "ruby",
        _ => false,
    }
}

/// `--kind type` gives each type of the labels with its kind, and no other row.
/// The default gives no type in `results`. The MCP tool agrees.
#[test]
fn the_kind_type_gives_the_types_of_each_language() {
    for (language, extensions) in LANGUAGES {
        let directory = copy_of(language, "basics");
        let root = directory.path();
        let labels: Value = serde_json::from_str(
            &std::fs::read_to_string(truth_case(language, "basics").join("labels.json")).unwrap(),
        )
        .unwrap();
        let expected: BTreeSet<(String, u64, String, String)> = labels["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|label| is_type_label(language, label["kind"].as_str().unwrap()))
            .map(|label| {
                (
                    label["file"].as_str().unwrap().to_string(),
                    label["start_line"].as_u64().unwrap(),
                    label["name"].as_str().unwrap().to_string(),
                    label["kind"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        let report = cli_json(
            root,
            &[
                "search", "query", extensions, "--top", "0", "--kind", "type",
            ],
        );
        let rows: BTreeSet<(String, u64, String, String)> = report["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["file"].as_str().unwrap().to_string(),
                    row["start_line"].as_u64().unwrap(),
                    row["symbol_name"].as_str().unwrap().to_string(),
                    row["symbol_type"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(rows, expected, "{language}");
        assert_eq!(expected.is_empty(), *language == "bash");
        assert_eq!(report["kind"], "type");
        assert_eq!(report["total_symbols"], expected.len(), "{language}");
        let mcp = mcp_search(
            root,
            &json!({"query": extensions, "kind": "type", "top_k": 1000, "limit": 0}),
        );
        assert_eq!(mcp["result"], report, "{language}");

        let functions = cli_json(root, &["search", "query", extensions, "--top", "0"]);
        assert_eq!(functions["kind"], "function");
        let mut rows = functions["results"].as_array().unwrap().iter();
        assert!(
            rows.all(|row| row["symbol_type"] == "function"),
            "{language}"
        );
        assert_eq!(functions.get("types"), None, "{language}");
    }
}

/// No function has the word, thus the types come in a list of their own, with
/// the fields that each other row has.
#[test]
fn a_search_for_functions_gives_the_types_when_no_function_agrees() {
    let directory = tempfile::tempdir().unwrap();
    let (root, other) = (
        directory.path().join("root"),
        directory.path().join("root/other"),
    );
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(root.join("plain.py"), "def unrelated():\n    pass\n").unwrap();
    std::fs::write(
        other.join("a.rs"),
        "pub struct Ledger { pub total: u32 }\n\
         #[cfg(test)]\nmod tests {\n    struct Ledger { fake: u32 }\n}\n",
    )
    .unwrap();
    let report = cli_json(&root, &["search", "query", "ledger", "--top", "1"]);
    assert_eq!(report["results"], json!([]));
    assert_eq!(report["match"], Value::Null);
    assert_eq!(report["types_match"], "words");
    assert_eq!(report["types"].as_array().unwrap().len(), 1);
    let mcp = mcp_search(&root, &json!({"query": "ledger", "top_k": 1}));
    assert_eq!(mcp["result"], report);
    assert_eq!(
        mcp["truncated"],
        json!([{"path": "/types", "total": 2, "returned": 1}])
    );

    let report = cli_json(&root, &["search", "query", "ledger", "--exclude-tests"]);
    assert_eq!(report["types"].as_array().unwrap().len(), 1);
    assert_eq!(report["types"][0]["is_test"], false);
    assert_eq!(report["tests_excluded"], 1);

    let mcp = mcp_search(
        &root,
        &json!({"query": "ledger", "include_projects": ["other"], "files": ["[other] a.rs"]}),
    );
    let row = &mcp["result"]["types"][0];
    assert_eq!(row["project"], "other", "{mcp}");
    assert_eq!(row["project_file"], "a.rs", "{mcp}");

    let text = std::process::Command::new(env!("CARGO_BIN_EXE_omen"))
        .arg("-p")
        .arg(&root)
        .args(["-f", "text", "search", "query", "ledger"])
        .output()
        .unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("Types: 2"), "{text}");
    assert!(text.contains("(struct, test)"), "{text}");
    let sarif = std::process::Command::new(env!("CARGO_BIN_EXE_omen"))
        .arg("-p")
        .arg(&root)
        .args(["-f", "sarif", "search", "query", "ledger"])
        .output()
        .unwrap();
    let sarif: Value = serde_json::from_slice(&sarif.stdout).unwrap();
    assert_eq!(sarif["runs"][0]["results"].as_array().unwrap().len(), 2);
}

fn force_index(root: &Path) -> (bool, String) {
    let output = omen(root)
        .args(["search", "index", "--force"])
        .output()
        .unwrap();
    let messages = String::from_utf8(output.stderr).unwrap();
    (output.status.success(), messages)
}

/// Each query sees the old index or the new index, and never an empty one.
#[test]
fn a_forced_index_and_a_query_at_the_same_time_are_correct() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    for number in 0..5 {
        let source = format!("def copied_{number}():\n    return copied\n");
        std::fs::write(root.join(format!("f{number}.py")), source).unwrap();
    }
    query_with_messages(root, "copied");
    for round in 0..8 {
        std::thread::scope(|scope| {
            let queries = [(); 2].map(|()| scope.spawn(|| query_with_messages(root, "copied")));
            let (success, messages) = force_index(root);
            assert!(success, "round {round}: {messages}");
            assert!(messages.contains("Indexed 5 files"), "{round}: {messages}");
            for query in queries {
                let (report, messages) = query.join().unwrap();
                assert_eq!(report["total_symbols"], 5, "round {round}: {messages}");
                assert_eq!(report["results"].as_array().unwrap().len(), 5);
            }
        });
    }
}

/// A connection that is open during `--force` reads the rows of the new index.
/// The file stays, thus the connection does not read a deleted database.
#[test]
fn a_forced_index_replaces_the_rows_and_not_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    std::fs::write(root.join("a.py"), "def one():\n    pass\n").unwrap();
    query_with_messages(root, "one");
    let connection = rusqlite::Connection::open(root.join(".omen/search.db")).unwrap();
    let names = || -> Vec<String> {
        let mut statement = connection
            .prepare("SELECT symbol_name FROM symbols ORDER BY symbol_name")
            .unwrap();
        let rows = statement.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    };
    // The hash of the file does not show that its rows are gone.
    connection.execute_batch("DELETE FROM symbols").unwrap();
    assert_eq!(names(), [""; 0]);
    let (success, messages) = force_index(root);
    assert!(success, "{messages}");
    assert_eq!(names(), ["one"]);
}

/// `--force` repairs an index that SQLite cannot read, and an index with the
/// tables of a different program.
#[test]
fn a_forced_index_repairs_a_damaged_file() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let mut source = String::new();
    for number in 0..200 {
        source.push_str(&format!("def one_{number}():\n    return {number}\n\n"));
    }
    std::fs::write(root.join("a.py"), source).unwrap();
    let (expected, _) = query_with_messages(root, "return");
    let file = root.join(".omen/search.db");
    let healthy = std::fs::read(&file).unwrap();
    let mut damaged = healthy.clone();
    // The first page has the header and the names of the tables.
    damaged[4096..].fill(0xa5);
    let other = root.join("other.db");
    rusqlite::Connection::open(&other)
        .unwrap()
        .execute_batch("CREATE TABLE meta (name TEXT); CREATE TABLE symbols (id INTEGER);")
        .unwrap();
    let foreign = std::fs::read(&other).unwrap();
    for (name, content, is_deleted) in [
        ("not a database", b"text ".repeat(500), true),
        ("damaged pages", damaged, true),
        ("other tables", foreign, false),
    ] {
        std::fs::write(&file, content).unwrap();
        let (success, messages) = force_index(root);
        assert!(success, "{name}: {messages}");
        assert!(messages.contains("Indexed 1 files"), "{name}: {messages}");
        assert_eq!(
            messages.contains("damaged"),
            is_deleted,
            "{name}: {messages}"
        );
        let (report, messages) = query_with_messages(root, "return");
        assert_eq!(report, expected, "{name}");
        assert_eq!(messages, "", "{name}");
    }
}
