//! Tests of the history analyzers on a repository with a known history.

use std::path::Path;

use serde_json::Value;

use super::test_repo::{lines, TestRepo};
use crate::analyzers::{changes, churn, defect, hotspot, ownership, temporal};
use crate::config::Config;

/// Two files of `pkg` change together two times, and the other files change
/// in other commits.
fn monorepo() -> TestRepo {
    let repo = TestRepo::new();
    repo.write("pkg/a.py", &lines(30))
        .write("pkg/deep/b.py", &lines(20))
        .write("other/c.py", &lines(10))
        .write("root.py", &lines(10));
    repo.commit("feat: start");
    repo.author("Bob", "bob@example.com");
    for step in 0..2 {
        let more = format!("{}step = {step}\n", lines(30));
        repo.write("pkg/a.py", &more).write("pkg/deep/b.py", &more);
        repo.commit("fix: change the package");
    }
    repo.write("other/c.py", "x = 1\n");
    repo.commit("feat: change the other package");
    repo.write("root.py", "x = 1\n");
    repo.commit("feat: change the root");
    repo
}

/// The rows of a result whose path is below `pkg/`, without that prefix.
fn below_pkg(rows: &Value, path: impl Fn(&mut Value) -> &mut Value) -> Vec<Value> {
    rows.as_array()
        .expect("a list")
        .iter()
        .filter_map(|row| {
            let mut row = row.clone();
            let name = path(&mut row);
            *name = name.as_str()?.strip_prefix("pkg/")?.into();
            Some(row)
        })
        .collect()
}

fn sorted_by_file(mut rows: Vec<Value>, keys: &[&str]) -> Vec<Value> {
    rows.sort_by_key(|row| row["file"].to_string() + &row["path"].to_string());
    rows.iter()
        .map(|row| keys.iter().map(|key| row[*key].clone()).collect())
        .collect()
}

#[test]
fn churn_of_a_subdirectory_is_the_part_of_the_churn_of_the_root() {
    let repo = monorepo();
    let keys = [
        "file",
        "commits",
        "lines_added",
        "lines_deleted",
        "unique_authors",
    ];
    let root = below_pkg(&repo.churn("")["files"], |row| &mut row["file"]);
    let directory = repo.churn("pkg");
    let rows = directory["files"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 2);
    assert_eq!(sorted_by_file(rows, &keys), sorted_by_file(root, &keys));
}

#[test]
fn hotspots_and_defects_of_a_subdirectory_use_its_history() {
    let repo = monorepo();
    let hotspots = hotspot::Analyzer::new().with_days(u32::MAX);
    let root = below_pkg(&repo.analyze(&hotspots, "")["hotspots"], |row| {
        &mut row["file"]
    });
    let rows = repo.analyze(&hotspots, "pkg")["hotspots"].clone();
    let keys = ["file", "commits"];
    assert_eq!(
        sorted_by_file(rows.as_array().unwrap().clone(), &keys),
        sorted_by_file(root, &keys)
    );
    assert_eq!(rows.as_array().unwrap().len(), 2);

    let defects = defect::Analyzer::new().with_churn_days(u32::MAX);
    let result = repo.analyze(&defects, "pkg");
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    for file in files {
        let factors = &file["contributing_factors"];
        assert!(factors["churn"].as_f64().unwrap() > 0.0, "{file}");
        assert!(factors["ownership"].as_f64().unwrap() > 0.0, "{file}");
    }
}

#[test]
fn coupling_of_a_subdirectory_has_the_paths_below_it() {
    let repo = monorepo();
    let analyzer = temporal::Analyzer::new()
        .with_days(u32::MAX)
        .with_min_cochanges(2);
    let result = repo.analyze(&analyzer, "pkg");
    let couplings = result["couplings"].as_array().unwrap();
    assert_eq!(couplings.len(), 1, "{result}");
    assert_eq!(couplings[0]["file_a"], "a.py");
    assert_eq!(couplings[0]["file_b"], "deep/b.py");
}

#[test]
fn owners_of_a_subdirectory_are_the_owners_in_the_root() {
    let repo = monorepo();
    let analyzer = ownership::Analyzer::new();
    let root = below_pkg(&repo.analyze(&analyzer, "")["files"], |row| {
        &mut row["file"]
    });
    let result = repo.analyze(&analyzer, "pkg");
    assert_eq!(result["files"].as_array().unwrap().len(), 2, "{result}");
    assert_eq!(
        sorted_by_file(
            result["files"].as_array().unwrap().clone(),
            &["file", "contributors"]
        ),
        sorted_by_file(root, &["file", "contributors"])
    );
}

#[test]
fn changes_of_a_subdirectory_are_the_commits_that_change_it() {
    let repo = monorepo();
    let result = repo.analyze(&changes::Analyzer::new().with_days(365), "pkg");
    let commits = result["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 3, "{result}");
    for commit in commits {
        assert_eq!(
            commit["files_modified"],
            serde_json::json!(["a.py", "deep/b.py"])
        );
        // Bob added one of the 31 lines, thus git found the blame of the file.
        let diffusion = commit["file_risk"]["ownership_diffusion"].as_f64().unwrap();
        assert!(diffusion > 0.0 && diffusion < 0.5, "{commit}");
    }
}

/// `commits_matched` has one meaning: the commits of the window that change
/// a file of the directory.
#[test]
fn each_analyzer_of_a_subdirectory_matches_the_same_commits() {
    let repo = monorepo();
    let results = [
        repo.churn("pkg"),
        repo.analyze(&hotspot::Analyzer::new().with_days(u32::MAX), "pkg"),
        repo.analyze(&defect::Analyzer::new().with_churn_days(u32::MAX), "pkg"),
        repo.analyze(&temporal::Analyzer::new().with_days(u32::MAX), "pkg"),
        repo.analyze(&changes::Analyzer::new().with_days(365), "pkg"),
    ];
    let head = repo.churn("")["churn_window"]["anchor_date"].clone();
    for result in results {
        let window = &result["churn_window"];
        assert_eq!(window["commits_matched"], 3, "{window}");
        assert_eq!(window["anchor_date"], head, "{window}");
    }
}

#[test]
fn a_diff_of_a_subdirectory_has_only_its_files() {
    let repo = monorepo();
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.write("pkg/a.py", "x = 1\n")
        .write("root.py", "y = 2\n");
    repo.commit("feat: change two directories");
    repo.write("other/c.py", "y = 2\n");
    repo.commit("feat: change the other package again");

    let diff = |path: &Path| {
        changes::Analyzer::new()
            .analyze_diff(path, Some("main"))
            .unwrap()
    };
    let root = diff(repo.path());
    assert_eq!((root.files_modified, root.commits), (3, 2));
    let directory = diff(&repo.path().join("pkg"));
    assert_eq!((directory.files_modified, directory.commits), (1, 1));
    assert_eq!(directory.lines_added, 1);
    assert_eq!(directory.lines_deleted, 31);
    // The blame and the churn of the file are found.
    assert!(directory.file_risk.max_churn > 0.0);
}

#[test]
fn a_change_set_of_a_subdirectory_reads_the_two_versions_of_its_files() {
    let repo = TestRepo::new();
    repo.write("pkg/a.py", "def one():\n    return 1\n")
        .write("root.py", "def other():\n    return 1\n");
    repo.commit("feat: start");
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.write("pkg/a.py", "def one():\n    return 2\n")
        .write("root.py", "def other():\n    return 2\n");
    repo.commit("feat: change");

    let changes = crate::changeset::build::compute(
        &repo.path().join("pkg"),
        Some("main"),
        &Config::default(),
    )
    .unwrap();
    let symbols: Vec<(&str, &str)> = changes
        .symbols
        .iter()
        .map(|symbol| (symbol.key.as_str(), symbol.state.name()))
        .collect();
    assert_eq!(symbols, [("a.py#one", "changed")]);
    let files: Vec<&str> = changes
        .files
        .iter()
        .map(|file| file.file.as_str())
        .collect();
    assert_eq!(files, ["a.py"]);
}

/// The change set, its security block, and the risk of a directory, against `main`.
fn diff_of(repo: &TestRepo, directory: &str) -> Value {
    let path = repo.path().join(directory);
    let range = crate::git::Range::new(&path, Some("main"), false).unwrap();
    let report = crate::commands::diff::analyze(&range, &Config::default(), None, 20).unwrap();
    serde_json::to_value(report).unwrap()
}

/// Each `file` of a list, in its order.
fn files_in(rows: &Value) -> Vec<&str> {
    rows.as_array()
        .expect("a list")
        .iter()
        .map(|row| row["file"].as_str().expect("a file"))
        .collect()
}

#[test]
fn each_part_of_a_diff_of_a_subdirectory_is_for_that_directory() {
    let repo = TestRepo::new();
    let source = |value: u32| format!("def run(x):\n    return {value}\n");
    let head = "import os\n\n\ndef run(x):\n    # TODO: check x\n    os.system(x)\n";
    for file in ["pkg/a.py", "other/o.py", "root.py"] {
        repo.write(file, &source(1));
    }
    repo.commit("feat: start");
    repo.git(&["checkout", "-q", "-b", "topic"]);
    for file in ["pkg/a.py", "other/o.py", "root.py"] {
        repo.write(file, head);
    }
    repo.commit("feat: change");

    let root = diff_of(&repo, "");
    assert_eq!(root["summary"]["files_changed"], 3);
    assert_eq!(files_in(&root["security"]["sinks_added"]).len(), 3);

    let report = diff_of(&repo, "pkg");
    assert_eq!(report["files_modified"], 1);
    assert_eq!(report["summary"]["files_changed"], 1);
    for list in [
        &report["symbols"],
        &report["files"],
        &report["new_findings"],
        &report["security"]["sinks_added"],
    ] {
        assert_eq!(files_in(list), ["a.py"], "{report}");
    }
    assert_eq!(report["symbols"][0]["key"], "a.py#run");
    assert_eq!(report["files"][0]["owners"], serde_json::json!(["Alice"]));
    // The churn, the complexity, and the hotspot of the file are found.
    assert!(report["file_risk"]["max_churn"].as_f64().unwrap() > 0.0);
    assert!(report["file_risk"]["max_complexity"].as_f64().unwrap() > 0.0);
    assert_ne!(report["files"][0]["hotspot"], Value::Null, "{report}");
}

/// The hotspots come from the working tree of the directory. A change at a
/// different place has no effect on them.
#[test]
fn a_dirty_file_out_of_the_directory_does_not_remove_its_hotspots() {
    let repo = TestRepo::new();
    repo.write("pkg/a.py", &lines(5))
        .write("root.py", "x = 1\n");
    repo.commit("feat: start");
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.write("pkg/a.py", "def run(x):\n    return x\n");
    repo.commit("feat: change");
    repo.write("root.py", "x = 2\n");
    assert_eq!(diff_of(&repo, "pkg")["notes"], serde_json::json!([]));
    assert_ne!(diff_of(&repo, "")["notes"], serde_json::json!([]));
    repo.write("pkg/a.py", "def run(x):\n    return 1\n");
    assert_ne!(diff_of(&repo, "pkg")["notes"], serde_json::json!([]));
}

#[test]
fn a_file_that_moves_into_or_out_of_a_directory_is_added_or_removed() {
    // The files have different lines, thus git finds only the true moves.
    let function = |name: &str| {
        let lines = lines(20).replace("value", name);
        format!("import os\n\n\ndef {name}(x):\n    os.system(x)\n{lines}")
    };
    let repo = TestRepo::new();
    repo.write("other/comes.py", &function("comes"))
        .write("pkg/goes.py", &function("goes"))
        .write("pkg/old.py", &function("stays"))
        .write("pkg/same.py", "x = 1\n");
    repo.commit("feat: start");
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.git(&["mv", "other/comes.py", "pkg/comes.py"]);
    repo.git(&["mv", "pkg/goes.py", "other/goes.py"]);
    repo.git(&["mv", "pkg/old.py", "pkg/new.py"]);
    repo.commit("refactor: move");

    let rows = |report: &Value, list: &str, keys: [&str; 2]| -> Vec<(String, String)> {
        let text = |row: &Value, key: &str| row[key].as_str().unwrap().to_string();
        let mut rows: Vec<_> = report[list]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (text(row, keys[0]), text(row, keys[1])))
            .collect();
        rows.sort();
        rows
    };
    let row = |left: &str, right: &str| (left.to_string(), right.to_string());

    let report = diff_of(&repo, "pkg");
    assert_eq!(
        rows(&report, "files", ["file", "state"]),
        [
            row("comes.py", "added"),
            row("goes.py", "removed"),
            row("new.py", "changed")
        ]
    );
    assert_eq!(
        rows(&report, "symbols", ["key", "state"]),
        [
            row("comes.py#comes", "added"),
            row("goes.py#goes", "removed")
        ]
    );
    let security = &report["security"];
    assert_eq!(files_in(&security["sinks_added"]), ["comes.py"]);
    assert_eq!(files_in(&security["sinks_removed"]), ["goes.py"]);

    // Each move stays in the repository.
    let root = diff_of(&repo, "");
    assert_eq!(root["symbols"], serde_json::json!([]));
    assert_eq!(root["security"]["sinks_added"], serde_json::json!([]));

    // The base does not have the directory `new`.
    repo.git(&["mv", "pkg", "new"]);
    repo.commit("refactor: move the directory");
    let report = diff_of(&repo, "new");
    let states = rows(&report, "files", ["file", "state"]);
    assert_eq!(states.len(), 3, "{states:?}");
    assert!(
        states.iter().all(|(_, state)| state == "added"),
        "{states:?}"
    );
}

#[test]
fn a_trend_of_a_subdirectory_is_the_score_of_that_directory() {
    let repo = TestRepo::new();
    repo.write("root.py", &lines(5));
    repo.commit("feat: start");
    let branches: String = (0..60)
        .map(|value| format!("    if x == {value}:\n        return {value}\n"))
        .collect();
    repo.write("bad.py", &format!("def bad(x):\n{branches}    return 0\n"));
    repo.commit("feat: a complex file");
    repo.write("pkg/a.py", "def good():\n    return 1\n");
    repo.commit("feat: a simple package");
    repo.write("pkg/a.py", "def good():\n    return 2\n");
    repo.commit("feat: change the package");

    let trend = crate::score::analyze_trend(
        &repo.path().join("pkg"),
        &Config::default(),
        "all",
        crate::cli::TrendPeriod::Daily,
        None,
    )
    .unwrap();
    // The directory exists in the last two commits only.
    assert_eq!(trend.points.len(), 2);
    for point in &trend.points {
        assert_eq!(point.components["complexity"], 99, "{point:?}");
    }
}

/// A pool with one thread runs the two analyses on the same thread. A handle
/// that stays on the thread would give the history of the first repository.
#[test]
fn a_second_repository_on_the_same_thread_has_its_own_history() {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let repository = |name: &str| {
        let repo = TestRepo::new();
        repo.author(name, "someone@example.com");
        repo.write("a.py", &lines(20));
        repo.commit("feat: start");
        repo
    };
    let first = repository("Alice");
    let second = repository("Grace");
    // Two people share the file of the second repository.
    second.author("Heidi", "heidi@example.com");
    second.write("a.py", &(lines(20) + &"# more\n".repeat(20)));
    second.commit("feat: more");

    let (owners, diffusion) = pool.install(|| {
        let owners = [&first, &second].map(|repo| {
            repo.analyze(&ownership::Analyzer::new(), "")["summary"]["top_contributors"][0]["name"]
                .clone()
        });
        let diffusion = [&first, &second].map(|repo| {
            repo.analyze(&changes::Analyzer::new(), "")["commits"][0]["file_risk"]
                ["ownership_diffusion"]
                .clone()
        });
        (owners, diffusion)
    });
    assert_eq!(owners, ["Alice", "Grace"]);
    assert_eq!(diffusion, [0.0, 0.5]);
}

#[test]
fn owners_come_from_the_commit_and_not_from_the_working_tree() {
    let repo = TestRepo::new();
    repo.write("a.py", &lines(20)).write("b.py", &lines(20));
    repo.commit("feat: start");
    let clean = repo.analyze(&ownership::Analyzer::new(), "");
    assert_eq!(clean["files"].as_array().unwrap().len(), 2, "{clean}");
    repo.write("a.py", &(lines(20) + &"# not committed\n".repeat(30)))
        .write("new.py", &lines(20));
    let dirty = repo.analyze(&ownership::Analyzer::new(), "");
    assert_eq!(dirty["files"], clean["files"]);
    assert_eq!(dirty["summary"], clean["summary"]);
}

#[test]
fn a_file_that_git_cannot_blame_is_counted() {
    let repo = TestRepo::new();
    repo.write("a.py", &lines(20)).write("b.py", &lines(21));
    repo.commit("feat: start");
    // The object of one file is damaged.
    let object = repo.git(&["rev-parse", "HEAD:a.py"]);
    let path = repo
        .path()
        .join(".git/objects")
        .join(&object[..2])
        .join(&object[2..]);
    std::fs::remove_file(path).unwrap();

    let result = repo.analyze(&ownership::Analyzer::new(), "");
    assert_eq!(result["files"].as_array().unwrap().len(), 1, "{result}");
    assert_eq!(result["summary"]["files_without_blame"], 1, "{result}");
}

#[test]
fn a_file_without_an_owner_has_no_diffuse_ownership() {
    let repo = TestRepo::new();
    repo.write("a.py", &lines(20));
    repo.commit("feat: start");
    std::fs::remove_file(repo.path().join("a.py")).unwrap();
    repo.write("b.py", &lines(3));
    repo.commit("feat: replace the file");

    let result = repo.analyze(&changes::Analyzer::new(), "");
    for commit in result["commits"].as_array().unwrap() {
        assert_eq!(commit["file_risk"]["ownership_diffusion"], 0.0, "{commit}");
        assert_eq!(
            commit["contributing_factors"]["ownership_diffusion"], 0.0,
            "{commit}"
        );
        assert!(
            !commit["recommendations"].to_string().contains("diffuse"),
            "{commit}"
        );
    }
}

#[test]
fn the_factors_of_a_diff_give_its_score() {
    let repo = TestRepo::new();
    repo.write("a.py", &lines(40));
    repo.commit("feat: start");
    repo.author("Bob", "bob@example.com");
    repo.write("a.py", &lines(45));
    repo.commit("feat: more");
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.write("a.py", &lines(50));
    repo.commit("feat: change");

    let diff = |repo: &TestRepo| {
        changes::Analyzer::new()
            .analyze_diff(repo.path(), Some("main"))
            .unwrap()
    };
    let result = diff(&repo);
    // Alice and Bob changed the file before the branch.
    let weights = changes::Weights::default();
    let near = |left: f64, right: f64| (left - right).abs() < 1e-9;
    assert!(
        near(result.factors["num_developers"], weights.ndev * 2.0 / 3.0),
        "{:?}",
        result.factors
    );
    // Bob has one commit before the branch.
    assert!(
        near(result.factors["experience"], weights.exp * 0.99),
        "{:?}",
        result.factors
    );
    let sum: f64 = result.factors.values().sum();
    assert!(near(sum, result.score), "{sum} {}", result.score);
}

#[test]
fn the_commit_count_of_a_branch_is_the_count_of_git() {
    let repo = TestRepo::new();
    repo.write("a.py", "a = 1\n");
    let start = repo.commit("feat: start");
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.write("b.py", "b = 1\n");
    repo.commit("feat: topic");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("a.py", "a = 2\n");
    repo.commit("feat: main one");
    repo.write("a.py", "a = 3\n");
    let main = repo.commit("feat: main two");
    repo.git(&["checkout", "-q", "topic"]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "merge main", "main"]);
    repo.write("b.py", "b = 2\n");
    repo.commit("feat: topic two");

    let git = super::GitRepo::open(repo.path()).unwrap();
    // The topic commit is older than the head of main.
    assert_eq!(git.commit_count(&main, "HEAD").unwrap(), 3);
    assert_eq!(git.commit_count(&start, "HEAD").unwrap(), 5);
    assert_eq!(git.commit_count("HEAD", "HEAD").unwrap(), 0);
}

#[test]
fn a_rename_keeps_the_history_in_each_analyzer() {
    let repo = TestRepo::new();
    repo.write("old/a.py", &lines(30));
    repo.commit("feat: start");
    repo.write("old/a.py", &lines(35));
    repo.commit("fix: more");
    repo.git(&["mv", "old", "new"]);
    repo.commit("refactor: move");

    let churn = repo.analyze(&churn::Analyzer::new().with_days(u32::MAX), "new");
    assert_eq!(churn["files"][0]["file"], "a.py");
    assert_eq!(churn["files"][0]["commits"], 3);
    let hotspots = repo.analyze(&hotspot::Analyzer::new().with_days(u32::MAX), "new");
    assert_eq!(hotspots["hotspots"][0]["commits"], 3, "{hotspots}");
}

#[test]
fn an_automated_commit_has_a_low_risk_in_each_window() {
    let repo = TestRepo::new();
    for step in 0..24 {
        repo.write("lock.py", &format!("version = {step}\n"));
        repo.commit("chore(deps): bump the parser");
    }
    let summary = |repo: &TestRepo| repo.analyze(&changes::Analyzer::new().with_days(365), "");
    let result = summary(&repo);
    assert_eq!(
        result["summary"]["high_risk_count"], 0,
        "{}",
        result["summary"]
    );
    assert_eq!(result["summary"]["medium_risk_count"], 0);
    assert_eq!(result["risk_thresholds"]["basis"], "absolute");

    // Two commits of a person are too few for a percentile.
    for step in 0..2 {
        repo.write("a.py", &lines(5 + step));
        repo.commit("feat: change");
    }
    let result = summary(&repo);
    assert_eq!(result["risk_thresholds"]["basis"], "absolute");
    for commit in result["commits"].as_array().unwrap() {
        if commit["message"].as_str().unwrap().starts_with("chore") {
            assert_eq!(commit["risk_level"], "low", "{commit}");
        }
    }
}

/// The second after which `jiff` has no date, and a date that git accepts.
const DATES_THAT_ARE_TOO_LARGE: [i64; 2] = [253_402_300_799, 300_000_000_000];

#[test]
fn a_commit_with_a_date_that_is_too_large_has_no_date() {
    let repo = TestRepo::new();
    let day = 1_704_067_200;
    repo.write("a.py", &lines(10));
    repo.commit_at("feat: start", 1000, day);
    for (step, author) in DATES_THAT_ARE_TOO_LARGE.into_iter().enumerate() {
        repo.write("a.py", &lines(11 + step));
        repo.commit_at("feat: far", author, day + step as i64);
    }

    let analyze = || repo.analyze(&changes::Analyzer::new().with_days(365), "");
    let result = analyze();
    let commits = result["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 3);
    for commit in commits {
        if commit["message"] == "feat: start" {
            assert_eq!(commit["timestamp"], "1970-01-01T00:16:40Z");
        } else {
            assert!(commit.get("timestamp").is_none(), "{commit}");
        }
    }
    assert_eq!(analyze()["commits"], result["commits"]);
    // The analysis of the JSON reads its own output.
    let parsed: changes::Analysis = serde_json::from_value(result.clone()).unwrap();
    assert_eq!(parsed.commits.len(), 3);

    // Such a commit counts, but the dates of the file come from the others.
    let file = &repo.churn("")["files"][0];
    assert_eq!(file["commits"], 3);
    assert_eq!(file["first_commit"], "1970-01-01T00:16:40Z");
    assert_eq!(file["last_commit"], "1970-01-01T00:16:40Z");
    assert_eq!(file["days_active"], 1);
}

#[test]
fn a_trend_has_the_commits_that_have_a_date() {
    let repo = TestRepo::new();
    let day = 86_400;
    let start = 1_704_067_200;
    for step in 0..3 {
        let source = format!("def run():\n    return {step}\n");
        repo.write("a.py", &source);
        repo.commit_at("feat: change", start, start + step * day);
    }
    repo.write("a.py", "def run():\n    return 9\n");
    repo.commit_at("feat: far", start, DATES_THAT_ARE_TOO_LARGE[1]);

    let trend = crate::score::analyze_trend(
        repo.path(),
        &Config::default(),
        "all",
        crate::cli::TrendPeriod::Daily,
        None,
    )
    .unwrap();
    let dates: Vec<&str> = trend
        .points
        .iter()
        .map(|point| point.date.as_str())
        .collect();
    assert_eq!(dates, ["2024-01-01", "2024-01-02", "2024-01-03"]);
    let window = repo.churn("")["churn_window"].clone();
    assert_eq!(window["anchor_date"], Value::Null);
    assert_eq!(window["commits_matched"], 4);
}
