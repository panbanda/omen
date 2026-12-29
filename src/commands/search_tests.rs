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

/// `search query` reads the index that `search index` wrote.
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
fn test_an_included_project_must_be_a_directory_with_an_index() {
    let (directory, path) = indexed_repository();
    let absent = directory.path().join("absent");
    let message = |project: &Path| {
        search(
            &path,
            &["x", "--include-project", project.to_str().expect("UTF-8")],
        )
        .unwrap_err()
        .to_string()
    };
    assert!(message(&absent).contains("is not a directory"));
    std::fs::create_dir(&absent).expect("create");
    let error = message(&absent);
    assert!(error.contains("has no search index"), "{error}");
    assert!(error.contains("search index` first"), "{error}");
    assert!(!absent.join(".omen").exists(), "a query makes no index");
}

/// The index of a project without source files is empty, and it is an index.
#[test]
fn test_an_included_project_without_source_files_is_searched_after_an_index_run() {
    let (directory, path) = indexed_repository();
    let empty = directory.path().join("empty");
    std::fs::create_dir(&empty).expect("create");
    std::fs::write(empty.join("readme.txt"), "text\n").expect("write");
    let query = || {
        let project = empty.to_str().expect("UTF-8");
        search(&path, &["helper", "--include-project", project])
    };
    index(&empty);
    let report = query().expect("the empty project has an index");
    assert_eq!(report["results"][0]["symbol_name"], "helper");

    // An index that an older version of omen made is not an index.
    rusqlite::Connection::open(index_path(&empty))
        .expect("open")
        .execute_batch("UPDATE meta SET value = '1' WHERE key = 'index_version'")
        .expect("set the version");
    let error = query().unwrap_err().to_string();
    assert!(error.contains("has no search index"), "{error}");
    index(&empty);
    assert!(query().is_ok());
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
