//! The file filters of a command: `--changed-since`, `--glob`, `--exclude`,
//! and the `path` of an MCP tool that is a file.
//!
//! The rule: a filter selects rows. A row of a filtered report is a row of the
//! full report, with the same values. An analyzer that reads each file alone
//! can read only the selected files, and the result is the same.

#[path = "support/fixture.rs"]
mod fixture;

use std::path::Path;
use std::process::Output;

use fixture::{cli_json, commit, git, mcp_responses, omen};
use serde_json::{json, Value};
use tempfile::TempDir;

/// Two files of one language. The first file changes. The second file does
/// not change: it calls `helper` of the first file, it has a copy of `pick`,
/// and in a language with classes it has the base class.
struct Program {
    language: &'static str,
    changed: (&'static str, &'static str),
    other: (&'static str, &'static str),
    /// The changed file has a class with a base class in the other file.
    inherits: bool,
}

/// The body of `pick` in a language with the syntax of C. A copy of it is
/// longer than the smallest clone.
macro_rules! c_body {
    () => {
        "int total = 0; int count = 0; int i;
  for (i = 0; i < n; i++) {
    if (i > 10) { total += i * 2; count += 1; }
    else if (i > 5) { total += i + 3; count += 2; }
    else { total += 1; }
  }
  if (count > 4) { return total / count; }
  return total;
"
    };
}

macro_rules! js_body {
    () => {
        "let total = 0; let count = 0;
  for (let i = 0; i < n; i++) {
    if (i > 10) { total += i * 2; count += 1; }
    else if (i > 5) { total += i + 3; count += 2; }
    else { total += 1; }
  }
  if (count > 4) { return total / count; }
  return total;
"
    };
}

macro_rules! js_changed {
    () => {
        concat!(
            "import { Base } from './app';\n// TODO: later\nexport function helper() { return 1; }\n",
            "export class Child extends Base { run() { return this.size; } }\n",
            "export function pick(n) {\n  ",
            js_body!(),
            "}\n"
        )
    };
}

macro_rules! js_other {
    () => {
        concat!(
            "import { helper } from './lib';\n// TODO: soon\nexport class Base { stop() { return helper(); } }\n",
            "export function choose(n) {\n  ",
            js_body!(),
            "}\n"
        )
    };
}

const PROGRAMS: &[Program] = &[
    Program {
        language: "go",
        changed: (
            "lib.go",
            concat!(
                "package shop\n\n// TODO: later\nfunc helper() int { return 1 }\n\nfunc pick(n int) int {\n",
                "\ttotal := 0\n\tcount := 0\n\tfor i := 0; i < n; i++ {\n\t\tif i > 10 {\n\t\t\ttotal += i * 2\n\t\t\tcount += 1\n",
                "\t\t} else if i > 5 {\n\t\t\ttotal += i + 3\n\t\t\tcount += 2\n\t\t} else {\n\t\t\ttotal += 1\n\t\t}\n\t}\n",
                "\tif count > 4 {\n\t\treturn total / count\n\t}\n\treturn total\n}\n"
            ),
        ),
        other: (
            "app.go",
            concat!(
                "package shop\n\n// TODO: soon\nfunc Run() int { return helper() + pick(3) }\n\nfunc Choose(n int) int {\n",
                "\ttotal := 0\n\tcount := 0\n\tfor i := 0; i < n; i++ {\n\t\tif i > 10 {\n\t\t\ttotal += i * 2\n\t\t\tcount += 1\n",
                "\t\t} else if i > 5 {\n\t\t\ttotal += i + 3\n\t\t\tcount += 2\n\t\t} else {\n\t\t\ttotal += 1\n\t\t}\n\t}\n",
                "\tif count > 4 {\n\t\treturn total / count\n\t}\n\treturn total\n}\n"
            ),
        ),
        inherits: false,
    },
    Program {
        language: "rust",
        changed: (
            "lib.rs",
            concat!(
                "mod app;\n\n// TODO: later\npub(crate) fn helper() -> u32 {\n    1\n}\n\npub fn pick(n: u32) -> u32 {\n",
                "    let mut total = 0;\n    let mut count = 0;\n    for i in 0..n {\n        if i > 10 {\n            total += i * 2;\n            count += 1;\n",
                "        } else if i > 5 {\n            total += i + 3;\n            count += 2;\n        } else {\n            total += 1;\n        }\n    }\n",
                "    if count > 4 {\n        total / count\n    } else {\n        total\n    }\n}\n"
            ),
        ),
        other: (
            "app.rs",
            concat!(
                "use crate::helper;\n\n// TODO: soon\npub fn run() -> u32 {\n    helper()\n}\n\npub fn choose(n: u32) -> u32 {\n",
                "    let mut total = 0;\n    let mut count = 0;\n    for i in 0..n {\n        if i > 10 {\n            total += i * 2;\n            count += 1;\n",
                "        } else if i > 5 {\n            total += i + 3;\n            count += 2;\n        } else {\n            total += 1;\n        }\n    }\n",
                "    if count > 4 {\n        total / count\n    } else {\n        total\n    }\n}\n"
            ),
        ),
        inherits: false,
    },
    Program {
        language: "python",
        changed: (
            "lib.py",
            concat!(
                "from app import Base\n\n\n# TODO: later\ndef helper():\n    return 1\n\n\nclass Child(Base):\n    def run(self):\n        return self.size\n\n\ndef pick(n):\n",
                "    total = 0\n    count = 0\n    for i in range(n):\n        if i > 10:\n            total += i * 2\n            count += 1\n",
                "        elif i > 5:\n            total += i + 3\n            count += 2\n        else:\n            total += 1\n",
                "    if count > 4:\n        return total / count\n    return total\n"
            ),
        ),
        other: (
            "app.py",
            concat!(
                "from lib import helper\n\n\n# TODO: soon\nclass Base:\n    def stop(self):\n        return helper()\n\n\ndef choose(n):\n",
                "    total = 0\n    count = 0\n    for i in range(n):\n        if i > 10:\n            total += i * 2\n            count += 1\n",
                "        elif i > 5:\n            total += i + 3\n            count += 2\n        else:\n            total += 1\n",
                "    if count > 4:\n        return total / count\n    return total\n\n\nif __name__ == \"__main__\":\n    Base().stop()\n"
            ),
        ),
        inherits: true,
    },
    Program {
        language: "typescript",
        changed: ("lib.ts", js_changed!()),
        other: ("app.ts", js_other!()),
        inherits: true,
    },
    Program {
        language: "javascript",
        changed: ("lib.js", js_changed!()),
        other: ("app.js", js_other!()),
        inherits: true,
    },
    Program {
        language: "tsx",
        changed: ("lib.tsx", js_changed!()),
        other: ("app.tsx", js_other!()),
        inherits: true,
    },
    Program {
        language: "jsx",
        changed: ("lib.jsx", js_changed!()),
        other: ("app.jsx", js_other!()),
        inherits: true,
    },
    Program {
        language: "java",
        changed: (
            "Lib.java",
            concat!(
                "package shop;\n\n// TODO: later\npublic class Lib extends Base {\n  static int helper() { return 1; }\n  int pick(int n) {\n  ",
                c_body!(),
                "  }\n}\n"
            ),
        ),
        other: (
            "Base.java",
            concat!(
                "package shop;\n\n// TODO: soon\npublic class Base {\n  public static void main(String[] args) { Lib.helper(); }\n  int choose(int n) {\n  ",
                c_body!(),
                "  }\n}\n"
            ),
        ),
        inherits: true,
    },
    Program {
        language: "c",
        changed: (
            "lib.c",
            concat!(
                "#include \"app.h\"\n// TODO: later\nint helper(void) { return 1; }\nint pick(int n) {\n  ",
                c_body!(),
                "}\n"
            ),
        ),
        other: (
            "app.c",
            concat!(
                "// TODO: soon\nint helper(void);\nint choose(int n) {\n  ",
                c_body!(),
                "}\nint main(void) { return helper() + choose(2); }\n"
            ),
        ),
        inherits: false,
    },
    Program {
        language: "cpp",
        changed: (
            "lib.cpp",
            concat!(
                "#include \"app.hpp\"\n// TODO: later\nint helper() { return 1; }\nclass Child : public Base { public: int run() { return size; } };\nint pick(int n) {\n  ",
                c_body!(),
                "}\n"
            ),
        ),
        other: (
            "app.cpp",
            concat!(
                "// TODO: soon\nint helper();\nclass Base { public: int size; int stop() { return helper(); } };\nint choose(int n) {\n  ",
                c_body!(),
                "}\nint main() { Base b; return b.stop() + choose(2); }\n"
            ),
        ),
        inherits: true,
    },
    Program {
        language: "csharp",
        changed: (
            "Lib.cs",
            concat!(
                "namespace Shop;\n\n// TODO: later\npublic class Lib : Base {\n  internal static int Helper() { return 1; }\n  int Pick(int n) {\n  ",
                c_body!(),
                "  }\n}\n"
            ),
        ),
        other: (
            "Base.cs",
            concat!(
                "namespace Shop;\n\n// TODO: soon\npublic class Base {\n  public static void Main() { Lib.Helper(); }\n  int Choose(int n) {\n  ",
                c_body!(),
                "  }\n}\n"
            ),
        ),
        inherits: true,
    },
    Program {
        language: "ruby",
        changed: (
            "lib.rb",
            concat!(
                "require_relative 'app'\n\n# TODO: later\ndef helper\n  1\nend\n\nclass Child < Base\n  def run\n    @size\n  end\nend\n\ndef pick(n)\n",
                "  total = 0\n  count = 0\n  n.times do |i|\n    if i > 10\n      total += i * 2\n      count += 1\n    elsif i > 5\n      total += i + 3\n      count += 2\n",
                "    else\n      total += 1\n    end\n  end\n  if count > 4\n    return total / count\n  end\n  total\nend\n"
            ),
        ),
        other: (
            "app.rb",
            concat!(
                "require_relative 'lib'\n\n# TODO: soon\nclass Base\n  def stop\n    helper()\n  end\nend\n\ndef choose(n)\n",
                "  total = 0\n  count = 0\n  n.times do |i|\n    if i > 10\n      total += i * 2\n      count += 1\n    elsif i > 5\n      total += i + 3\n      count += 2\n",
                "    else\n      total += 1\n    end\n  end\n  if count > 4\n    return total / count\n  end\n  total\nend\n\nBase.new.stop\n"
            ),
        ),
        inherits: true,
    },
    Program {
        language: "php",
        changed: (
            "lib.php",
            concat!(
                "<?php\nrequire_once 'app.php';\n// TODO: later\nfunction helper() { return 1; }\nclass Child extends Base { public function run() { return $this->size; } }\nfunction pick($n) {\n",
                "  $total = 0; $count = 0;\n  for ($i = 0; $i < $n; $i++) {\n    if ($i > 10) { $total += $i * 2; $count += 1; }\n    elseif ($i > 5) { $total += $i + 3; $count += 2; }\n",
                "    else { $total += 1; }\n  }\n  if ($count > 4) { return $total / $count; }\n  return $total;\n}\n"
            ),
        ),
        other: (
            "app.php",
            concat!(
                "<?php\nrequire_once 'lib.php';\n// TODO: soon\nclass Base { public function stop() { return helper(); } }\nfunction choose($n) {\n",
                "  $total = 0; $count = 0;\n  for ($i = 0; $i < $n; $i++) {\n    if ($i > 10) { $total += $i * 2; $count += 1; }\n    elseif ($i > 5) { $total += $i + 3; $count += 2; }\n",
                "    else { $total += 1; }\n  }\n  if ($count > 4) { return $total / $count; }\n  return $total;\n}\n(new Base())->stop();\n"
            ),
        ),
        inherits: true,
    },
    Program {
        language: "bash",
        changed: (
            "lib.sh",
            concat!(
                "#!/bin/bash\n# TODO: later\nhelper() {\n  if [ -n \"$1\" ]; then\n    echo 2\n  fi\n  echo 1\n}\n\npick() {\n",
                "  local total=0\n  local count=0\n  for i in $(seq 1 \"$1\"); do\n    if [ \"$i\" -gt 10 ]; then\n      total=$((total + i * 2))\n      count=$((count + 1))\n",
                "    elif [ \"$i\" -gt 5 ]; then\n      total=$((total + i + 3))\n      count=$((count + 2))\n    else\n      total=$((total + 1))\n    fi\n  done\n  echo \"$total $count\"\n}\n"
            ),
        ),
        other: (
            "app.sh",
            concat!(
                "#!/bin/bash\nsource ./lib.sh\n# TODO: soon\nchoose() {\n",
                "  local total=0\n  local count=0\n  for i in $(seq 1 \"$1\"); do\n    if [ \"$i\" -gt 10 ]; then\n      total=$((total + i * 2))\n      count=$((count + 1))\n",
                "    elif [ \"$i\" -gt 5 ]; then\n      total=$((total + i + 3))\n      count=$((count + 2))\n    else\n      total=$((total + 1))\n    fi\n  done\n  echo \"$total $count\"\n}\nrun() {\n  helper\n}\nrun\nchoose 3\n"
            ),
        ),
        inherits: false,
    },
];

/// A repository with three commits. `lib` differs from `HEAD` in the working
/// tree, and `extra.py` in a second directory changed with it.
fn repository(program: &Program) -> TempDir {
    let directory = TempDir::new().expect("temporary directory");
    let root = directory.path();
    let write = |file: &str, text: &str| std::fs::write(root.join(file), text).expect("write");
    let first = "2024-01-01T12:00:00Z";
    git(root, "ada", first, &["init", "--initial-branch", "main"]);
    write(program.changed.0, program.changed.1);
    write(program.other.0, program.other.1);
    write("notes.md", "one\n");
    commit(root, "ada", first, "feat: start");
    for (author, day, text) in [("bob", "08", "two\n"), ("ada", "15", "three\n")] {
        let date = format!("2024-01-{day}T12:00:00Z");
        for file in [program.changed.0, program.other.0, "notes.md"] {
            let text = if file == "notes.md" { text } else { "\n" };
            fixture::append(root, file, text);
        }
        commit(root, author, &date, "fix: correct the total");
    }
    fixture::append(root, program.changed.0, "\n");
    directory
}

/// The lists of a report that a filter selects, with the keys of the files of
/// a row. A row stays when one of its files is selected.
const ROWS: &[(&str, &str, &[&str])] = &[
    ("complexity", "files", &["file"]),
    ("satd", "items", &["file"]),
    ("stubs", "stubs", &["file"]),
    ("ownership", "files", &["file"]),
    ("deadcode", "items", &["file"]),
    ("churn", "files", &["file"]),
    ("defect", "files", &["file"]),
    ("tdg", "files", &["file"]),
    ("hotspot", "hotspots", &["file"]),
    ("temporal", "couplings", &["file_a", "file_b"]),
    ("graph", "nodes", &["file"]),
    ("graph", "edges", &["from", "to"]),
    ("clones", "clones", &["file_a", "file_b"]),
    ("repomap", "symbols", &["file"]),
    ("smells", "components", &["id"]),
    ("cohesion", "classes", &["file"]),
    ("security", "entry_points", &["file"]),
    ("security", "sinks", &["file"]),
];

/// The key of the summary that counts a list.
const COUNTS: &[(&str, &str, &str)] = &[
    ("satd", "items", "/summary/total_items"),
    ("deadcode", "items", "/summary/total_items"),
    ("stubs", "stubs", "/summary/total_stubs"),
    ("churn", "files", "/summary/total_files_changed"),
    ("defect", "files", "/summary/total_files"),
    ("tdg", "files", "/total_files"),
    ("hotspot", "hotspots", "/summary/total_hotspots"),
    ("temporal", "couplings", "/summary/total_couplings"),
    ("graph", "nodes", "/summary/total_nodes"),
    ("graph", "edges", "/summary/total_edges"),
    ("clones", "clones", "/summary/total_clones"),
    ("repomap", "symbols", "/summary/total_symbols"),
    ("smells", "components", "/summary/total_components"),
    ("cohesion", "classes", "/summary/total_classes"),
    ("security", "entry_points", "/summary/entry_points"),
    ("security", "sinks", "/summary/sinks"),
];

/// The rows of `list` in `full` that have a file for which `selected` is true.
fn selected_rows(full: &Value, list: &str, keys: &[&str], selected: &str) -> Vec<Value> {
    full[list]
        .as_array()
        .unwrap_or_else(|| panic!("no list {list}: {full}"))
        .iter()
        .filter(|row| keys.iter().any(|key| row[*key] == selected))
        .cloned()
        .collect()
}

fn analyzers() -> Vec<&'static str> {
    let mut names: Vec<&str> = ROWS.iter().map(|(name, ..)| *name).collect();
    names.dedup();
    names
}

/// The arguments that give each row, and all the history.
fn all_rows(analyzer: &str) -> Vec<&str> {
    match analyzer {
        "churn" | "hotspot" => vec![analyzer, "--since", "all", "--top", "0"],
        "defect" | "temporal" => vec![analyzer, "--since", "all"],
        _ => vec![analyzer],
    }
}

/// Compares the rows of a filtered report with those rows of the full report.
fn compare(name: &str, analyzer: &str, full: &Value, filtered: &Value, file: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (_, list, keys) in ROWS.iter().filter(|(owner, ..)| *owner == analyzer) {
        let expected = selected_rows(full, list, keys, file);
        let found = filtered[*list].as_array().cloned().unwrap_or_default();
        if found != expected {
            problems.push(format!(
                "{name}: `{list}` has\n  {found:?}\nin place of\n  {expected:?}"
            ));
        }
        for (_, _, pointer) in COUNTS
            .iter()
            .filter(|(owner, counted, _)| *owner == analyzer && counted == list)
        {
            if filtered.pointer(pointer) != Some(&json!(found.len())) {
                problems.push(format!(
                    "{name}: `{pointer}` is {:?} for {} rows",
                    filtered.pointer(pointer),
                    found.len()
                ));
            }
        }
    }
    problems
}

/// Each filter gives the rows of the full report in each language, for the
/// commands and for the tools.
#[test]
fn a_filter_gives_the_rows_of_the_full_report_in_each_language() {
    let mut problems = Vec::new();
    for program in PROGRAMS {
        let directory = repository(program);
        let root = directory.path();
        let file = program.changed.0;
        let filters: [&[&str]; 3] = [
            &["--changed-since", "HEAD"],
            &["--glob", file],
            &["--exclude", program.other.0, "--exclude", "*.md"],
        ];
        let mut full_reports = Vec::new();
        for analyzer in analyzers() {
            let arguments = all_rows(analyzer);
            let full = cli_json(root, &arguments);
            for filter in filters {
                let filtered = cli_json(root, &[&arguments[..], filter].concat());
                let name = format!("{} {analyzer} {filter:?}", program.language);
                problems.extend(compare(&name, analyzer, &full, &filtered, file));
            }
            full_reports.push((analyzer, full));
        }

        let requests: Vec<Value> = full_reports
            .iter()
            .enumerate()
            .map(|(id, (analyzer, _))| {
                let mut arguments = json!({"path": file, "limit": 0});
                if ["churn", "hotspot", "defect", "temporal"].contains(analyzer) {
                    arguments["since"] = json!("all");
                }
                json!({
                    "jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": {"name": analyzer, "arguments": arguments}
                })
            })
            .collect();
        for ((analyzer, full), response) in full_reports.iter().zip(mcp_responses(root, &requests))
        {
            let text = response["result"]["content"][0]["text"]
                .as_str()
                .expect("text");
            let envelope: Value = serde_json::from_str(text).expect("JSON");
            let name = format!("{} MCP {analyzer}", program.language);
            // The command gives the functions of a file in the order of their
            // lines, and the tool gives them in the order of their rank.
            let in_line_order = |report: &Value| {
                let mut report = report.clone();
                if *analyzer == "complexity" {
                    for row in report["files"].as_array_mut().expect("files") {
                        let functions = row["functions"].as_array_mut().expect("functions");
                        functions.sort_by_key(|function| function["start_line"].as_u64());
                    }
                }
                report
            };
            let filtered = in_line_order(&envelope["result"]);
            problems.extend(compare(
                &name,
                analyzer,
                &in_line_order(full),
                &filtered,
                file,
            ));
        }

        // The rows depend on the file that is not selected.
        let full = |wanted: &str| {
            let found = full_reports.iter().find(|(name, _)| *name == wanted);
            &found.expect("a report").1
        };
        let mut need = |condition: bool, text: &str| {
            if !condition {
                problems.push(format!("{}: the program has no {text}", program.language));
            }
        };
        let rows = |analyzer: &str, list: &str, keys: &[&str]| {
            selected_rows(full(analyzer), list, keys, file)
        };
        need(
            !rows("clones", "clones", &["file_a", "file_b"]).is_empty(),
            "clone in the two files",
        );
        need(
            rows("repomap", "symbols", &["file"])
                .iter()
                .any(|row| row["in_degree"].as_u64() > Some(0)),
            "symbol with a caller",
        );
        need(
            !rows("deadcode", "items", &["file"])
                .iter()
                .any(|row| row["name"].as_str().map(str::to_lowercase) == Some("helper".into())),
            "live `helper`",
        );
        need(
            !program.inherits
                || rows("cohesion", "classes", &["file"])
                    .iter()
                    .any(|row| row["dit"].as_u64() > Some(0)),
            "class with a base class in the other file",
        );
        need(!rows("satd", "items", &["file"]).is_empty(), "comment");
        need(
            !rows("hotspot", "hotspots", &["file"]).is_empty(),
            "hotspot",
        );
        need(
            !rows("temporal", "couplings", &["file_a", "file_b"]).is_empty(),
            "coupling",
        );
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// A filter that selects each file gives the full report, with its summary.
#[test]
fn a_filter_that_selects_each_file_gives_the_full_report() {
    fn without_time(report: &mut Value) {
        let fields = report.as_object_mut().expect("a report");
        fields.retain(|key, _| !key.ends_with("_at"));
    }
    for program in PROGRAMS {
        let directory = repository(program);
        let root = directory.path();
        for analyzer in analyzers().into_iter().chain(["changes", "flags"]) {
            let mut arguments = all_rows(analyzer);
            if analyzer == "changes" {
                arguments.extend(["--since", "1y"]);
            }
            let mut full = cli_json(root, &arguments);
            arguments.extend(["--glob", "*"]);
            let mut filtered = cli_json(root, &arguments);
            without_time(&mut full);
            without_time(&mut filtered);
            assert_eq!(filtered, full, "{} {analyzer}", program.language);
        }
    }
}

fn python() -> &'static Program {
    PROGRAMS
        .iter()
        .find(|program| program.language == "python")
        .expect("python")
}

/// `all` gives the sections that the single commands give.
#[test]
fn all_with_a_filter_has_the_sections_of_the_single_commands() {
    let directory = repository(python());
    let root = directory.path();
    let filter = ["--glob", "lib.py"];
    let all = cli_json(root, &[&["all"][..], &filter].concat());
    for analyzer in analyzers() {
        let section = all["analyzers"]
            .as_array()
            .expect("analyzers")
            .iter()
            .find(|entry| entry["analyzer"] == analyzer)
            .expect("a section");
        let single = cli_json(root, &[&[analyzer][..], &filter].concat());
        for (_, list, _) in ROWS.iter().filter(|(owner, ..)| *owner == analyzer) {
            assert_eq!(section["result"][*list], single[*list], "{analyzer} {list}");
        }
        if let Some(summary) = single.get("summary") {
            assert_eq!(&section["result"]["summary"], summary, "{analyzer}");
        }
    }
    let score = all["analyzers"]
        .as_array()
        .expect("analyzers")
        .iter()
        .find(|entry| entry["analyzer"] == "score")
        .expect("a score");
    assert_eq!(score["result"]["summary"]["files_analyzed"], 1);
}

/// A commit is a row of `changes` when it changed a selected file, and a flag
/// is a row of `flags` when a selected file has a reference to it.
#[test]
fn a_commit_and_a_flag_stay_when_a_selected_file_has_a_part_of_them() {
    let directory = TempDir::new().expect("temporary directory");
    let root = directory.path();
    let write = |file: &str, text: &str| std::fs::write(root.join(file), text).expect("write");
    let date = "2024-01-01T12:00:00Z";
    git(root, "ada", date, &["init", "--initial-branch", "main"]);
    let flag = "export const on = (client) => client.isEnabled(\"new-shape\");\n";
    write("a.js", flag);
    write("b.js", flag);
    commit(root, "ada", date, "feat: start");
    write("c.js", "export const off = 1;\n");
    commit(
        root,
        "ada",
        "2024-01-02T12:00:00Z",
        "fix: add the other file",
    );

    let provider = ["flags", "--provider", "unleash", "--glob"];
    let full = cli_json(root, &provider[..3]);
    let one = cli_json(root, &[&provider[..], &["a.js"]].concat());
    assert_eq!(one["flags"], full["flags"]);
    assert_eq!(one["flags"][0]["file_spread"], 2);
    let none = cli_json(root, &[&provider[..], &["c.js"]].concat());
    assert_eq!(none["summary"]["total_flags"], 0);

    let full = cli_json(root, &["changes"]);
    let one = cli_json(root, &["changes", "--glob", "c.js"]);
    assert_eq!(one["commits"].as_array().expect("commits").len(), 1);
    assert!(full["commits"]
        .as_array()
        .expect("commits")
        .contains(&one["commits"][0]));
    assert_eq!(one["summary"]["total_commits"], 1);
    assert_eq!(one["summary"]["bug_fix_count"], 1);
    assert_eq!(full["summary"]["bug_fix_count"], 1);
}

/// A filter of `symbol` and `impact` selects the definition, not its callers.
#[test]
fn a_filter_of_a_symbol_command_selects_the_definition_and_keeps_its_callers() {
    let directory = repository(python());
    let root = directory.path();
    std::fs::write(root.join("util.py"), "def helper():\n    return 2\n").expect("write");
    let callers = |report: &Value| report["callers"].as_array().expect("callers").len();
    for filter in [["--glob", "lib.py"], ["--exclude", "util.py"]] {
        let symbol = cli_json(root, &[&["symbol", "helper"][..], &filter].concat());
        assert_eq!(symbol["qualified_name"], "lib.py#helper");
        assert_eq!(callers(&symbol), 1);
        let impact = cli_json(root, &[&["impact", "helper"][..], &filter].concat());
        assert_eq!(impact["symbol"], "helper");
        assert_eq!(impact["total_callers"], 1);
    }
    let output = omen(root)
        .args(["symbol", "helper", "--glob", "app.py"])
        .output()
        .expect("omen starts");
    assert_eq!(output.status.code(), Some(1));

    let call = |id: usize, tool: &str, arguments: Value| {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": tool, "arguments": arguments}})
    };
    let requests = [
        call(0, "get_symbol", json!({"path": "lib.py", "name": "helper"})),
        call(
            1,
            "get_symbol",
            json!({"path": "lib.py", "name": "lib.py:helper"}),
        ),
        call(2, "impact", json!({"path": "lib.py", "symbol": "helper"})),
        call(
            3,
            "task_context",
            json!({"path": "lib.py", "name": "helper"}),
        ),
    ];
    let envelopes: Vec<Value> = mcp_responses(root, &requests)
        .iter()
        .map(|response| {
            let text = response["result"]["content"][0]["text"]
                .as_str()
                .expect("text");
            serde_json::from_str(text).expect("JSON")
        })
        .collect();
    for envelope in &envelopes[..2] {
        assert_eq!(envelope["result"]["qualified_name"], "lib.py#helper");
        assert_eq!(callers(&envelope["result"]), 1);
    }
    assert_eq!(envelopes[2]["result"]["total_callers"], 1);
    assert!(
        envelopes[3]["result"]["symbols"]
            .as_array()
            .expect("symbols")
            .iter()
            .any(|symbol| symbol["location"]["file"] == "app.py"),
        "{}",
        envelopes[3]
    );
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The stub of each language in a file that git does not track.
#[test]
fn a_new_file_is_a_part_of_the_change_before_git_add_and_the_gate_fails() {
    const STUBS: &[(&str, &str)] = &[
        (
            "a.go",
            "package a\n\nfunc F() { panic(\"not implemented\") }\n",
        ),
        ("a.rs", "pub fn f() {\n    todo!()\n}\n"),
        ("a.py", "def f():\n    raise NotImplementedError\n"),
        (
            "a.ts",
            "export function f() { throw new Error(\"not implemented\"); }\n",
        ),
        (
            "a.js",
            "export function f() { throw new Error(\"not implemented\"); }\n",
        ),
        (
            "a.tsx",
            "export function f() { throw new Error(\"not implemented\"); }\n",
        ),
        (
            "a.jsx",
            "export function f() { throw new Error(\"not implemented\"); }\n",
        ),
        (
            "A.java",
            "class A { void f() { throw new UnsupportedOperationException(\"not implemented\"); } }\n",
        ),
        ("a.c", "// TODO: implement\nint f(void) {}\n"),
        (
            "a.cpp",
            "void f() {\n  // placeholder\n}\n",
        ),
        (
            "A.cs",
            "class A { void F() { throw new System.NotImplementedException(); } }\n",
        ),
        ("a.rb", "def f\n  raise NotImplementedError\nend\n"),
        (
            "a.php",
            "<?php\nfunction f() { throw new Exception(\"not implemented\"); }\n",
        ),
        ("a.sh", "f() {\n  # TODO: implement\n  :\n}\n"),
    ];
    for (file, source) in STUBS {
        let directory = TempDir::new().expect("temporary directory");
        let root = directory.path();
        let date = "2024-01-01T12:00:00Z";
        std::fs::write(root.join("notes.md"), "one\n").expect("write");
        std::fs::write(root.join(".gitignore"), "ignored.*\n").expect("write");
        git(root, "ada", date, &["init", "--initial-branch", "main"]);
        commit(root, "ada", date, "feat: start");
        std::fs::write(root.join(file), source).expect("write");
        let arguments = [
            "stubs",
            "--changed-since",
            "HEAD",
            "--gate",
            "error",
            "--gate-severity",
            "low",
        ];
        let run = || omen(root).args(arguments).output().expect("omen starts");
        let before = run();
        assert_eq!(before.status.code(), Some(2), "{file}: {}", stderr(&before));
        git(root, "ada", date, &["add", "."]);
        let after = run();
        assert_eq!(after.status.code(), Some(2), "{file}");
        assert_eq!(before.stdout, after.stdout, "{file}");
    }
}

/// A filter that selects no file says so, because the empty report then tells
/// nothing about the code. A gate on a change without source code passes.
#[test]
fn a_filter_that_selects_no_file_gives_a_note() {
    let directory = repository(python());
    let root = directory.path();
    git(root, "ada", "2024-01-16T12:00:00Z", &["checkout", "."]);
    for command in ["complexity", "deadcode", "churn", "all"] {
        let output = omen(root)
            .args([command, "--changed-since", "HEAD"])
            .output()
            .expect("omen starts");
        assert!(output.status.success(), "{command}");
        assert!(
            stderr(&output).contains("Note: no source file agrees with `--changed-since HEAD`."),
            "{command}: {}",
            stderr(&output)
        );
        let output = omen(root).arg(command).output().expect("omen starts");
        assert!(!stderr(&output).contains("Note:"), "{command}");
    }
    for gated in ["complexity", "stubs"] {
        let output = omen(root)
            .args([gated, "--changed-since", "HEAD", "--gate", "error"])
            .output()
            .expect("omen starts");
        assert_eq!(output.status.code(), Some(0), "{gated}");
    }
}

/// `exclude` of the configuration is not a filter of the rows. It tells which
/// files are not a part of the program, thus no analyzer reads them.
#[test]
fn a_file_that_the_configuration_excludes_is_not_a_part_of_the_program() {
    let directory = repository(python());
    let root: &Path = directory.path();
    std::fs::write(root.join("omen.toml"), "exclude = [\"app.py\"]\n").expect("write");
    let names = |report: &Value| -> Vec<String> {
        report["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|row| row["name"].as_str().expect("a name").to_string())
            .collect()
    };
    let deadcode = cli_json(root, &["deadcode"]);
    assert_eq!(cli_json(root, &["graph"])["summary"]["total_nodes"], 1);
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "deadcode", "arguments": {}}
    });
    let response = &mcp_responses(root, &[request])[0];
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    let envelope: Value = serde_json::from_str(text).expect("JSON");
    assert_eq!(names(&envelope["result"]), names(&deadcode));
}
