use super::*;
use crate::cli::SearchSubcommand;
use crate::commands::testing::repository;

fn query(text: &str, top: Option<usize>) -> SearchSubcommand {
    use clap::Parser;
    let mut arguments = vec!["omen", "search", "query", text];
    let top_text;
    if let Some(top) = top {
        top_text = top.to_string();
        arguments.extend(["--top", &top_text]);
    }
    match crate::cli::Cli::parse_from(arguments).command {
        crate::cli::Command::Search(command) => command.subcommand,
        _ => unreachable!("the arguments name `search`"),
    }
}

/// A repository for which `search index` made the index ahead of the query.
fn indexed_repository() -> (tempfile::TempDir, PathBuf) {
    let (directory, path) = repository();
    index(&path);
    (directory, path)
}

fn index(path: &PathBuf) {
    use clap::Parser;
    let subcommand = match crate::cli::Cli::parse_from(["omen", "search", "index"]).command {
        crate::cli::Command::Search(command) => command.subcommand,
        _ => unreachable!("the arguments name `search`"),
    };
    run(
        path,
        &Config::default(),
        subcommand,
        Format::Json,
        &mut Vec::new(),
    )
    .expect("index");
}

/// Runs `search query` with the arguments and gives the report.
fn search(path: &PathBuf, arguments: &[&str]) -> Result<serde_json::Value> {
    use clap::Parser;
    let line = ["omen", "search", "query"].iter().chain(arguments);
    let subcommand = match crate::cli::Cli::parse_from(line).command {
        crate::cli::Command::Search(command) => command.subcommand,
        _ => unreachable!("the arguments name `search`"),
    };
    let mut out = Vec::new();
    run(path, &Config::default(), subcommand, Format::Json, &mut out)?;
    Ok(serde_json::from_slice(&out).expect("json"))
}

fn files(report: &serde_json::Value) -> Vec<&str> {
    let mut files: Vec<&str> = report["results"]
        .as_array()
        .expect("results")
        .iter()
        .map(|result| result["file"].as_str().expect("file"))
        .collect();
    files.sort_unstable();
    files.dedup();
    files
}

#[test]
fn test_files_applies_to_each_project_and_a_label_selects_one() {
    let (directory, _) = indexed_repository();
    let root = directory.path().join("root");
    let other = directory.path().join("other");
    for project in [&root, &other] {
        std::fs::create_dir(project).expect("create a project");
        for name in ["a.py", "b.py"] {
            std::fs::write(project.join(name), "def widget():\n    return 1\n").expect("write");
        }
        index(project);
    }
    let include = other.to_str().expect("UTF-8");
    let with = |extra: &[&str]| {
        let mut arguments = vec!["widget", "--include-project", include];
        arguments.extend(extra);
        search(&root, &arguments)
    };
    let all = ["[other] a.py", "[other] b.py", "[root] a.py", "[root] b.py"];
    assert_eq!(files(&with(&[]).expect("search")), all);
    assert_eq!(
        files(&with(&["--files", "a.py"]).expect("search")),
        ["[other] a.py", "[root] a.py"]
    );
    // The filter applies before the cut.
    let cut = with(&["--files", "[root] b.py", "--top", "1"]).expect("search");
    assert_eq!(files(&cut), ["[root] b.py"]);
    let error = with(&["--files", "[nope] a.py"]).unwrap_err().to_string();
    assert!(
        error.contains("[nope] a.py") && error.contains("root, other"),
        "{error}"
    );
}

#[test]
fn test_an_included_project_must_be_a_directory() {
    let (directory, path) = indexed_repository();
    let absent = directory.path().join("absent");
    let file = directory.path().join("plain.txt");
    std::fs::write(&file, "text\n").expect("write");
    for project in [&absent, &file] {
        let error = search(
            &path,
            &["x", "--include-project", project.to_str().expect("UTF-8")],
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("is not a directory"), "{error}");
        assert!(error.contains("--include-project"), "{error}");
        let error = search(project, &["x"]).unwrap_err().to_string();
        assert!(error.contains("is not a directory"), "{error}");
    }
}

/// The query makes the index of an included project, as the MCP tool does,
/// and it obeys the configuration of that project.
#[test]
fn test_an_included_project_gets_its_index_from_the_query() {
    let (directory, path) = indexed_repository();
    let other = directory.path().join("other");
    std::fs::create_dir_all(other.join("no")).expect("create");
    std::fs::write(other.join("omen.toml"), "exclude = [\"no/**\"]\n").expect("write");
    std::fs::write(other.join("a.py"), "def widget():\n    pass\n").expect("write");
    std::fs::write(other.join("no/b.py"), "def widget():\n    pass\n").expect("write");
    let root = directory.path().join("root");
    std::fs::create_dir(&root).expect("create");
    let query = || {
        let project = other.to_str().expect("UTF-8");
        search(&root, &["widget", "--include-project", project]).expect("search")
    };
    assert_eq!(files(&query()), ["[other] a.py"]);

    // An index that an older version of omen made is built again.
    rusqlite::Connection::open(index_path(&other))
        .expect("open")
        .execute_batch(
            "UPDATE meta SET value = '1' WHERE key = 'index_version'; DELETE FROM symbols",
        )
        .expect("set the version");
    assert_eq!(files(&query()), ["[other] a.py"]);

    // A project without source files gives no result and no error.
    let empty = directory.path().join("empty");
    std::fs::create_dir(&empty).expect("create");
    std::fs::write(empty.join("readme.txt"), "text\n").expect("write");
    let project = empty.to_str().expect("UTF-8");
    let report = search(&path, &["helper", "--include-project", project]).expect("search");
    assert_eq!(report["results"][0]["symbol_name"], "helper");
}

#[test]
fn test_a_query_reads_the_present_files() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().to_path_buf();
    let names = |query: &str| -> Vec<String> {
        search(&path, &[query]).expect("search")["results"]
            .as_array()
            .expect("results")
            .iter()
            .map(|result| result["symbol_name"].as_str().expect("name").to_string())
            .collect()
    };
    std::fs::write(path.join("a.py"), "def first_thing():\n    pass\n").expect("write");
    assert_eq!(names("first_thing"), ["first_thing"], "no index before");
    std::fs::write(path.join("a.py"), "def second_thing():\n    pass\n").expect("write");
    assert_eq!(names("second_thing"), ["second_thing"], "a changed file");
    assert_eq!(names("first_thing"), [""; 0], "a removed function");
    std::fs::write(path.join("b.py"), "def third_thing():\n    pass\n").expect("write");
    assert_eq!(names("third_thing"), ["third_thing"], "a new file");
    std::fs::remove_file(path.join("b.py")).expect("remove");
    assert_eq!(names("third_thing"), [""; 0], "a removed file");
}

#[test]
fn test_max_complexity_and_exclude_tests_apply_before_the_cut() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().to_path_buf();
    std::fs::write(
        path.join("lib.rs"),
        "pub fn branchy(widget: u32) -> u32 { if widget > 1 { widget } else { 0 } }\n\
         pub fn plain(widget: u32) -> u32 { let width = widget; let more = width; more }\n\
         #[cfg(test)]\nmod tests {\n    fn checks(widget: u32) { widget; }\n}\n",
    )
    .expect("write");
    let rows = |arguments: &[&str]| -> (Vec<(String, bool)>, serde_json::Value) {
        let report = search(&path, arguments).expect("search");
        let rows = report["results"].as_array().expect("results").iter();
        let rows = rows.map(|row| {
            (
                row["symbol_name"].as_str().expect("name").to_string(),
                row["is_test"].as_bool().expect("is_test"),
            )
        });
        (rows.collect(), report["tests_excluded"].clone())
    };
    let (mut all, excluded) = rows(&["widget"]);
    all.sort();
    let row = |name: &str, is_test| (name.to_string(), is_test);
    assert_eq!(
        all,
        [
            row("branchy", false),
            row("checks", true),
            row("plain", false)
        ]
    );
    assert_eq!(excluded, serde_json::Value::Null);

    let (found, excluded) = rows(&[
        "widget",
        "--exclude-tests",
        "--max-complexity",
        "1",
        "--top",
        "1",
    ]);
    assert_eq!(found, [row("plain", false)]);
    assert_eq!(excluded, 1);
}

#[test]
fn test_the_report_names_the_root() {
    let (directory, path) = indexed_repository();
    let report = search(&path, &["helper"]).expect("search");
    let root = directory.path().canonicalize().expect("root");
    assert_eq!(report["root"], serde_json::json!(root));
}

#[test]
fn test_query_writes_the_results_as_json() {
    let (_directory, path) = indexed_repository();
    let mut out = Vec::new();
    run(
        &path,
        &Config::default(),
        query("helper", None),
        Format::Json,
        &mut out,
    )
    .expect("search");
    let value: serde_json::Value = serde_json::from_slice(&out).expect("json");
    assert_eq!(value["query"], "helper");
    assert_eq!(value["results"][0]["symbol_name"], "helper");
}

#[test]
fn test_top_limits_the_results() {
    let (_directory, path) = indexed_repository();
    let mut out = Vec::new();
    run(
        &path,
        &Config::default(),
        query("return", Some(1)),
        Format::Json,
        &mut out,
    )
    .expect("search");
    let value: serde_json::Value = serde_json::from_slice(&out).expect("json");
    assert_eq!(value["results"].as_array().expect("results").len(), 1);
}

#[test]
fn test_markdown_writes_text() {
    let (_directory, path) = indexed_repository();
    let mut out = Vec::new();
    run(
        &path,
        &Config::default(),
        query("helper", None),
        Format::Markdown,
        &mut out,
    )
    .expect("search");
    let text = String::from_utf8(out).expect("utf-8");
    assert!(text.starts_with("Query: helper\n"), "{text}");
}
