//! The security block of a change set: the sinks, the entry points, and the paths that a
//! change adds or removes, and the changed symbols that are on a path.
//!
//! The block reports facts. It does not say that a change makes the code vulnerable.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::build::{renamed_key, renames_of};
use super::markdown::{cell, code, CommentSection};
use super::model::{ChangeSet, ChangeState};
use crate::config::Config;
use crate::core::{ContentSource, FileSet, Result, TreeSource};
use crate::git::Range;
use crate::index::build::CodeIndex;
use crate::index::security::analysis::{analyze_with_index, Analysis, Options};
use crate::index::security::entry::{EntryPoint, Route};
use crate::index::security::reach::SinkPath;
use crate::index::security::Sink;

/// The rows of a table that the comment lists. The counts in the summary are complete.
const LISTED_ROWS: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityChanges {
    /// The sinks that the head has more than the base.
    pub sinks_added: Vec<Sink>,
    /// The sinks that the base has more than the head.
    pub sinks_removed: Vec<Sink>,
    pub entry_points_added: Vec<EntryPoint>,
    pub entry_points_removed: Vec<EntryPoint>,
    /// The paths of the head that the base does not have, with the keys of the head.
    pub paths_added: Vec<SinkPath>,
    /// The paths of the base that the head does not have, with the keys of the base.
    pub paths_removed: Vec<SinkPath>,
    /// The changed or added symbols of the head that are on a path of the head.
    pub changed_on_path: Vec<String>,
    /// For each added path, the entry point and the sink, as the head has them.
    #[serde(default)]
    pub path_details: Vec<PathDetail>,
}

/// What the diagram of a path needs: the label of the entry point and of the sink.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathDetail {
    pub entry: String,
    pub sink: String,
    pub entry_label: String,
    pub sink_label: String,
}

impl SecurityChanges {
    pub fn is_empty(&self) -> bool {
        self.sinks_added.is_empty()
            && self.sinks_removed.is_empty()
            && self.entry_points_added.is_empty()
            && self.entry_points_removed.is_empty()
            && self.paths_added.is_empty()
            && self.paths_removed.is_empty()
            && self.changed_on_path.is_empty()
    }

    /// The added sinks without the sinks that moved with their function.
    /// `moved_from` gives the key at the base of a function that moved or that
    /// has a new name, by its key at the head.
    pub fn sinks_added_without_moves(&self, moved_from: &BTreeMap<&str, &str>) -> Vec<Sink> {
        let identify = |sink: &Sink| {
            let enclosing = sink.enclosing.as_deref();
            (
                enclosing
                    .map(|key| *moved_from.get(key).unwrap_or(&key))
                    .map(str::to_string),
                sink.category.name(),
                sink.target.clone(),
            )
        };
        let mut removed: BTreeMap<_, usize> = BTreeMap::new();
        for sink in &self.sinks_removed {
            *removed.entry(identify(sink)).or_default() += 1;
        }
        self.sinks_added
            .iter()
            .filter(|sink| {
                let moved = sink
                    .enclosing
                    .as_deref()
                    .is_some_and(|key| moved_from.contains_key(key));
                match removed.get_mut(&identify(sink)).filter(|_| moved) {
                    Some(count) if *count > 0 => {
                        *count -= 1;
                        false
                    }
                    _ => true,
                }
            })
            .cloned()
            .collect()
    }
}

/// The key or the file name with the path that the head has for the file.
fn renamed(name: &str, renames: &BTreeMap<String, String>) -> String {
    if name.contains('#') {
        renamed_key(name, renames)
    } else {
        renames
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string())
    }
}

fn sink_id(sink: &Sink, renames: &BTreeMap<String, String>) -> String {
    format!(
        "{}|{}|{}",
        sink.category.name(),
        renamed(sink.enclosing.as_deref().unwrap_or(&sink.file), renames),
        sink.target
    )
}

/// The method and the path of a route. A template that omen did not resolve can have the text of
/// a resolved path, so the identity tells the two apart.
fn route_id(route: &Route) -> String {
    match &route.path {
        Some(path) => format!("{} {path}", route.method),
        None => format!("{} template:{}", route.method, route.path_text()),
    }
}

fn entry_id(entry: &EntryPoint, renames: &BTreeMap<String, String>) -> String {
    let route = entry.route.as_ref().map(route_id).unwrap_or_default();
    // The key of an inline handler has its line and column, which change when lines move. The
    // symbol around the handler identifies it instead.
    let handler = match &entry.inline_handler {
        Some(inline) => format!(
            "{}.<inline>",
            renamed(inline.enclosing.as_deref().unwrap_or(&entry.file), renames)
        ),
        None => renamed(entry.symbol.as_deref().unwrap_or(&entry.file), renames),
    };
    format!(
        "{}|{}|{}|{}",
        entry.kind.name(),
        entry.framework,
        route,
        handler
    )
}

/// The items of `head` that `base` does not have. An item that occurs more often in the head
/// than in the base is added for each extra occurrence.
fn surplus<'a, T>(
    base: &'a [T],
    head: &'a [T],
    identify: impl Fn(&T) -> String,
) -> (Vec<&'a T>, Vec<&'a T>) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for item in base {
        *counts.entry(identify(item)).or_insert(0) += 1;
    }
    let mut added = Vec::new();
    for item in head {
        match counts.get_mut(&identify(item)) {
            Some(count) if *count > 0 => *count -= 1,
            _ => added.push(item),
        }
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for item in head {
        *counts.entry(identify(item)).or_insert(0) += 1;
    }
    let mut removed = Vec::new();
    for item in base {
        match counts.get_mut(&identify(item)) {
            Some(count) if *count > 0 => *count -= 1,
            _ => removed.push(item),
        }
    }
    (added, removed)
}

fn path_identity(
    analysis: &Analysis,
    path: &SinkPath,
    renames: &BTreeMap<String, String>,
) -> Option<String> {
    let entry = analysis
        .entry_points
        .iter()
        .find(|entry| entry.key == path.entry)?;
    let sink = analysis.sinks.iter().find(|sink| sink.key == path.sink)?;
    Some(format!(
        "{}=>{}",
        entry_id(entry, renames),
        sink_id(sink, renames)
    ))
}

fn entry_label(entry: &EntryPoint) -> String {
    match &entry.route {
        Some(route) => format!("{} {}", route.method, route.path_text()),
        None => format!("{} {}", entry.framework, entry.kind.name()),
    }
}

/// Compares the analysis of the base with the analysis of the head.
///
/// `changed` has the keys of the symbols that the change added or changed.
pub fn diff(base: &Analysis, head: &Analysis, changed: &BTreeSet<String>) -> SecurityChanges {
    diff_with_renames(base, head, changed, &BTreeMap::new())
}

/// The same as `diff`. A file that git renamed, from the old path to the new path in
/// `renames`, keeps its sinks and entry points: they are not added and not removed.
pub fn diff_with_renames(
    base: &Analysis,
    head: &Analysis,
    changed: &BTreeSet<String>,
    renames: &BTreeMap<String, String>,
) -> SecurityChanges {
    let (sinks_added, sinks_removed) =
        surplus(&base.sinks, &head.sinks, |sink| sink_id(sink, renames));
    let (entries_added, entries_removed) =
        surplus(&base.entry_points, &head.entry_points, |entry| {
            entry_id(entry, renames)
        });
    let base_paths: BTreeSet<String> = base
        .reachability
        .paths
        .iter()
        .filter_map(|path| path_identity(base, path, renames))
        .collect();
    let head_paths: BTreeSet<String> = head
        .reachability
        .paths
        .iter()
        .filter_map(|path| path_identity(head, path, renames))
        .collect();
    let paths_added: Vec<SinkPath> = head
        .reachability
        .paths
        .iter()
        .filter(|path| {
            path_identity(head, path, renames).is_some_and(|id| !base_paths.contains(&id))
        })
        .cloned()
        .collect();
    let paths_removed: Vec<SinkPath> = base
        .reachability
        .paths
        .iter()
        .filter(|path| {
            path_identity(base, path, renames).is_some_and(|id| !head_paths.contains(&id))
        })
        .cloned()
        .collect();
    let on_path: BTreeSet<&str> = head
        .reachability
        .paths
        .iter()
        .flat_map(|path| path.members.iter().map(String::as_str))
        .collect();
    let changed_on_path = changed
        .iter()
        .filter(|key| on_path.contains(key.as_str()))
        .cloned()
        .collect();
    let path_details = paths_added
        .iter()
        .filter_map(|path| {
            let entry = head
                .entry_points
                .iter()
                .find(|entry| entry.key == path.entry)?;
            let sink = head.sinks.iter().find(|sink| sink.key == path.sink)?;
            Some(PathDetail {
                entry: path.entry.clone(),
                sink: path.sink.clone(),
                entry_label: entry_label(entry),
                sink_label: format!("{} (CWE-{})", sink.category.name(), sink.cwe),
            })
        })
        .collect();
    SecurityChanges {
        sinks_added: sinks_added.into_iter().cloned().collect(),
        sinks_removed: sinks_removed.into_iter().cloned().collect(),
        entry_points_added: entries_added.into_iter().cloned().collect(),
        entry_points_removed: entries_removed.into_iter().cloned().collect(),
        paths_added,
        paths_removed,
        changed_on_path,
        path_details,
    }
}

/// Analyzes the files of a directory at one side.
fn analyze_side(source: &TreeSource, config: &Config, options: &Options) -> Result<Analysis> {
    let file_set = FileSet::from_tree_source(source, config)?;
    let files: Vec<PathBuf> = file_set.index_files();
    let read = |path: &Path| source.read(path);
    let index = CodeIndex::build(Path::new(""), &files, &read, &|directory| {
        source.list_directory(directory).unwrap_or_default()
    });
    analyze_with_index(&index, Path::new(""), &files, &read, options)
}

/// The files that `compute_with` compares: the files that `HEAD` adds or
/// changes against the merge base with `target`. When omen can read no file of
/// `HEAD`, these are all its files, because no change can then be measured.
pub fn compared_files(directory: &Path, target: Option<&str>, config: &Config) -> Result<FileSet> {
    let range = Range::new(directory, target, false)?;
    let source = range.head_source()?;
    let files = FileSet::from_tree_source(&source, config)?;
    if files.index_files().is_empty() {
        return Ok(files);
    }
    let changed: Vec<_> = range
        .file_changes()?
        .into_iter()
        .map(|change| change.path)
        .collect();
    Ok(files.filter_by_paths(&changed))
}

/// Computes the security block of `HEAD` against the merge base with `target`,
/// for the files in `directory`, with paths relative to it.
/// `changed` has the keys of the symbols that the change added or changed.
pub fn compute_with(
    directory: &Path,
    target: Option<&str>,
    config: &Config,
    changed: &BTreeSet<String>,
) -> Result<SecurityChanges> {
    compute_changed(&Range::new(directory, target, false)?, config, changed)
}

fn compute_changed(
    range: &Range,
    config: &Config,
    changed: &BTreeSet<String>,
) -> Result<SecurityChanges> {
    let options = crate::analyzers::security::options_of(&config.security)?;
    let base = analyze_side(&range.base_source()?, config, &options)?;
    let head = analyze_side(&range.head_source()?, config, &options)?;
    let renames = renames_of(range)?;
    Ok(diff_with_renames(&base, &head, changed, &renames))
}

/// Computes the security block for the change set of `HEAD` against `target`, for
/// the files in `directory`. It is the directory that gave `changes`.
pub fn compute(
    directory: &Path,
    target: Option<&str>,
    config: &Config,
    changes: &ChangeSet,
) -> Result<SecurityChanges> {
    compute_range(&Range::new(directory, target, false)?, config, changes)
}

/// Computes the security block for the change set of a range.
pub fn compute_range(
    range: &Range,
    config: &Config,
    changes: &ChangeSet,
) -> Result<SecurityChanges> {
    let changed: BTreeSet<String> = changes
        .symbols
        .iter()
        .filter(|symbol| matches!(symbol.state, ChangeState::Added | ChangeState::Changed))
        .map(|symbol| symbol.key.clone())
        .collect();
    compute_changed(range, config, &changed)
}

/// The section "Security" of the pull-request comment.
pub struct SecuritySection<'a> {
    pub changes: &'a SecurityChanges,
    /// The node cap for all diagrams together.
    pub max_nodes: usize,
}

fn name_of(key: &str) -> &str {
    key.rsplit_once('#').map_or(key, |(_, name)| name)
}

fn location(file: &str, line: u32) -> String {
    code(&format!("{file}:{line}"))
}

impl SecuritySection<'_> {
    fn summary(&self) -> String {
        let changes = self.changes;
        let rows = [
            ("Sinks added", changes.sinks_added.len()),
            ("Sinks removed", changes.sinks_removed.len()),
            ("Entry points added", changes.entry_points_added.len()),
            ("Entry points removed", changes.entry_points_removed.len()),
            ("Paths added", changes.paths_added.len()),
            ("Paths removed", changes.paths_removed.len()),
            ("Changed symbols on a path", changes.changed_on_path.len()),
        ];
        let mut text = String::from(
            "### Security\n\nOmen reports sinks and paths as facts. It does not say that the code has a vulnerability.\n\n| Measure | Value |\n| --- | --- |\n",
        );
        for (name, count) in rows {
            text.push_str(&format!("| {name} | {count} |\n"));
        }
        text
    }

    fn sink_rows(&self) -> String {
        let mut text = String::new();
        let sinks = &self.changes.sinks_added;
        if sinks.is_empty() {
            return text;
        }
        text.push_str(
            "\n<details><summary>New sinks</summary>\n\n| Category | CWE | Location | Basis | Callee |\n| --- | --- | --- | --- | --- |\n",
        );
        for sink in sinks.iter().take(LISTED_ROWS) {
            text.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                sink.category.name(),
                sink.cwe,
                location(&sink.file, sink.range.start_line),
                sink.basis.name(),
                code(&sink.callee_text)
            ));
        }
        if sinks.len() > LISTED_ROWS {
            text.push_str(&format!(
                "\n{} more sinks are not listed.\n",
                sinks.len() - LISTED_ROWS
            ));
        }
        text.push_str("\n</details>\n");
        text
    }

    fn entry_rows(&self) -> String {
        let entries = &self.changes.entry_points_added;
        if entries.is_empty() {
            return String::new();
        }
        let mut text = String::from(
            "\n<details><summary>New entry points</summary>\n\n| Kind | Framework | Route | Guards | Location |\n| --- | --- | --- | --- | --- |\n",
        );
        for entry in entries.iter().take(LISTED_ROWS) {
            let route = entry
                .route
                .as_ref()
                .map(|route| code(&format!("{} {}", route.method, route.path_text())))
                .unwrap_or_default();
            text.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                entry.kind.name(),
                cell(&entry.framework),
                route,
                cell(&entry.guards_text()),
                location(&entry.file, entry.range.start_line)
            ));
        }
        text.push_str("\n</details>\n");
        text
    }

    fn changed_rows(&self) -> String {
        let keys = &self.changes.changed_on_path;
        if keys.is_empty() {
            return String::new();
        }
        let mut text = String::from(
            "\n<details><summary>Changed symbols on an entry-to-sink path</summary>\n\n",
        );
        for key in keys.iter().take(LISTED_ROWS) {
            text.push_str(&format!("- {}\n", code(key)));
        }
        text.push_str("\n</details>\n");
        text
    }

    /// One diagram for one added path: entry point, hops, sink. A changed hop has the
    /// style `changed`. The diagram has at most `max_nodes` nodes.
    fn diagram(&self, path: &SinkPath, max_nodes: usize) -> Option<(String, usize)> {
        let detail = self
            .changes
            .path_details
            .iter()
            .find(|detail| detail.entry == path.entry && detail.sink == path.sink)?;
        let changed: BTreeSet<&str> = self
            .changes
            .changed_on_path
            .iter()
            .map(String::as_str)
            .collect();
        // The first node is the entry point, then the hops, and the last node is the sink.
        let mut labels: Vec<(String, bool)> = vec![(detail.entry_label.clone(), false)];
        for step in &path.steps {
            labels.push((
                name_of(&step.symbol).to_string(),
                changed.contains(step.symbol.as_str()),
            ));
        }
        labels.push((detail.sink_label.clone(), false));
        if max_nodes < 3 {
            return None;
        }
        if labels.len() > max_nodes {
            let omitted = labels.len() - max_nodes + 1;
            let keep_tail = (max_nodes - 1) / 2;
            let keep_head = max_nodes - 1 - keep_tail;
            let tail: Vec<(String, bool)> = labels[labels.len() - keep_tail..].to_vec();
            labels.truncate(keep_head);
            labels.push((format!("+{omitted} more"), false));
            labels.extend(tail);
        }
        let mut text = String::from("flowchart LR\n");
        for (position, (label, _)) in labels.iter().enumerate() {
            text.push_str(&format!(
                "  p{position}[\"{}\"]\n",
                super::mermaid::escape(label)
            ));
        }
        for position in 1..labels.len() {
            text.push_str(&format!("  p{} --> p{position}\n", position - 1));
        }
        text.push_str("  classDef changed fill:#fff8c5,stroke:#9a6700,color:#1f2328\n");
        let marked: Vec<String> = labels
            .iter()
            .enumerate()
            .filter(|(_, (_, is_changed))| *is_changed)
            .map(|(position, _)| format!("p{position}"))
            .collect();
        if !marked.is_empty() {
            text.push_str(&format!("  class {} changed\n", marked.join(",")));
        }
        let used = labels.len();
        Some((text, used))
    }
}

impl CommentSection for SecuritySection<'_> {
    fn render(&self, budget: usize) -> String {
        if self.changes.is_empty() {
            return String::new();
        }
        let mut text = self.summary();
        for part in [self.sink_rows(), self.entry_rows(), self.changed_rows()] {
            if text.len() + part.len() <= budget {
                text.push_str(&part);
            }
        }
        let mut nodes_left = self.max_nodes;
        let mut omitted = 0usize;
        for path in &self.changes.paths_added {
            let block = self.diagram(path, nodes_left).map(|(diagram, used)| {
                (
                    format!(
                        "\n<details><summary>New path to {}</summary>\n\n```mermaid\n{diagram}```\n\n</details>\n",
                        cell(&path.sink)
                    ),
                    used,
                )
            });
            match block {
                Some((block, used)) if text.len() + block.len() <= budget => {
                    text.push_str(&block);
                    nodes_left -= used.min(nodes_left);
                }
                _ => omitted += 1,
            }
        }
        if omitted > 0 {
            let note = format!("\n{omitted} new paths are not drawn, because of the node cap or the byte budget.\n");
            if text.len() + note.len() <= budget {
                text.push_str(&note);
            }
        }
        if text.len() > budget {
            // The summary alone does not fit. The comment drops an empty section.
            let summary = self.summary();
            return if summary.len() <= budget {
                summary
            } else {
                String::new()
            };
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::security::analysis::analyze_sources;
    use crate::index::view::DEFAULT_MIN_BASIS;

    const BASE: &str = "import os\nfrom flask import Flask\n\napp = Flask(__name__)\n\n@app.get(\"/a\")\ndef entry():\n    return helper()\n\ndef helper():\n    return 1\n";
    const HEAD: &str = "import os\nfrom flask import Flask\n\napp = Flask(__name__)\n\n@app.get(\"/a\")\ndef entry():\n    return helper()\n\n@app.post(\"/b\")\ndef extra(command):\n    return helper()\n\ndef helper():\n    os.system(\"x\" + os.environ[\"A\"])\n";

    fn changes() -> SecurityChanges {
        let base = analyze_sources(&[("app.py", BASE)], DEFAULT_MIN_BASIS);
        let head = analyze_sources(&[("app.py", HEAD)], DEFAULT_MIN_BASIS);
        let changed: BTreeSet<String> = ["app.py#helper".to_string(), "app.py#extra".to_string()]
            .into_iter()
            .collect();
        diff(&base, &head, &changed)
    }

    #[test]
    fn a_new_sink_a_new_entry_point_and_new_paths_are_found() {
        let found = changes();
        assert_eq!(found.sinks_added.len(), 1);
        assert_eq!(found.sinks_added[0].category.name(), "command_execution");
        assert!(found.sinks_removed.is_empty());
        assert_eq!(found.entry_points_added.len(), 1);
        assert_eq!(
            found.entry_points_added[0]
                .route
                .as_ref()
                .unwrap()
                .path_text(),
            "/b"
        );
        assert_eq!(
            found.paths_added.len(),
            2,
            "both entry points reach the sink"
        );
        assert!(found.paths_removed.is_empty());
        assert_eq!(found.changed_on_path, ["app.py#extra", "app.py#helper"]);
    }

    #[test]
    fn a_file_name_with_backticks_stays_inside_its_code_span() {
        let mut found = changes();
        found.sinks_added[0].file = "bad` [review](https://attacker.invalid) `x.py".to_string();
        let section = SecuritySection {
            changes: &found,
            max_nodes: 40,
        };
        let text = section.render(usize::MAX);
        assert!(
            text.contains("``bad` [review](https://attacker.invalid) `x.py:"),
            "{text}"
        );
        assert!(!text.contains("| `bad` ["), "{text}");
    }

    #[test]
    fn a_removed_sink_is_found_when_the_sides_swap() {
        let base = analyze_sources(&[("app.py", HEAD)], DEFAULT_MIN_BASIS);
        let head = analyze_sources(&[("app.py", BASE)], DEFAULT_MIN_BASIS);
        let found = diff(&base, &head, &BTreeSet::new());
        assert_eq!(found.sinks_removed.len(), 1);
        assert_eq!(found.paths_removed.len(), 2);
        assert_eq!(found.entry_points_removed.len(), 1);
        assert!(found.sinks_added.is_empty());
    }

    #[test]
    fn an_inline_handler_that_moves_is_not_added_or_removed() {
        let route = "app.post('/run', (req, res) => { exec(req.body.c); });\n";
        let source = |blank_lines: usize| {
            format!(
                "const express = require('express');\nconst {{ exec }} = require('child_process');\nconst app = express();\n{}{route}",
                "\n".repeat(blank_lines)
            )
        };
        let base = analyze_sources(&[("server.js", &source(0))], DEFAULT_MIN_BASIS);
        let head = analyze_sources(&[("server.js", &source(3))], DEFAULT_MIN_BASIS);
        assert_eq!(head.reachability.paths.len(), 1);
        let found = diff(&base, &head, &BTreeSet::new());
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_resolved_path_and_a_template_with_the_same_text_are_two_entries() {
        let source = |path: &str| {
            format!(
                "const express = require('express');\nconst {{ exec }} = require('child_process');\nconst app = express();\nlet id = process.env.ID;\napp.post({path}, (req, res) => {{ exec(req.body.c); }});\n"
            )
        };
        let base = analyze_sources(&[("server.js", &source("'/${id}'"))], DEFAULT_MIN_BASIS);
        let head = analyze_sources(&[("server.js", &source("`/${id}`"))], DEFAULT_MIN_BASIS);
        assert_eq!(
            base.entry_points[0].route.as_ref().unwrap().path_text(),
            "/${id}"
        );
        assert_eq!(
            head.entry_points[0].route.as_ref().unwrap().path_text(),
            "/${id}"
        );
        let found = diff(&base, &head, &BTreeSet::new());
        assert_eq!(found.entry_points_added.len(), 1, "{found:?}");
        assert_eq!(found.entry_points_removed.len(), 1, "{found:?}");
        assert_eq!(found.paths_added.len(), 1, "{found:?}");
    }

    #[test]
    fn a_renamed_file_does_not_add_or_remove_a_sink() {
        let base = analyze_sources(&[("old.py", HEAD)], DEFAULT_MIN_BASIS);
        let head = analyze_sources(&[("new.py", HEAD)], DEFAULT_MIN_BASIS);
        let unpaired = diff(&base, &head, &BTreeSet::new());
        assert_eq!(unpaired.sinks_added.len(), 1, "without the rename");
        let renames: BTreeMap<String, String> =
            [("old.py".to_string(), "new.py".to_string())].into();
        let paired = diff_with_renames(&base, &head, &BTreeSet::new(), &renames);
        assert!(paired.is_empty(), "{paired:?}");
    }

    #[test]
    fn a_changed_branch_of_a_diamond_is_on_a_path() {
        let source = "import os\nfrom flask import Flask\n\napp = Flask(__name__)\n\n@app.get(\"/a\")\ndef entry():\n    left()\n    right()\n\ndef left():\n    leaf()\n\ndef right():\n    leaf()\n\ndef leaf():\n    os.system(\"x\" + os.environ[\"A\"])\n";
        let analysis = analyze_sources(&[("app.py", source)], DEFAULT_MIN_BASIS);
        let changed: BTreeSet<String> =
            ["app.py#left".to_string(), "app.py#right".to_string()].into();
        let found = diff(&analysis, &analysis, &changed);
        assert_eq!(found.changed_on_path, ["app.py#left", "app.py#right"]);
    }

    #[test]
    fn an_alias_of_the_module_does_not_add_a_sink() {
        let base = "import os\n\n\ndef run(command):\n    os.system(command)\n";
        let head = "import os as operating_system\n\n\ndef run(command):\n    operating_system.system(command)\n";
        let base = analyze_sources(&[("app.py", base)], DEFAULT_MIN_BASIS);
        let head = analyze_sources(&[("app.py", head)], DEFAULT_MIN_BASIS);
        assert_eq!(base.sinks.len(), 1);
        assert_eq!(head.sinks.len(), 1);
        let found = diff(&base, &head, &BTreeSet::new());
        assert!(found.is_empty(), "{found:?}");
        let other = "import os\n\n\ndef run(command):\n    os.popen(command)\n";
        let other = analyze_sources(&[("app.py", other)], DEFAULT_MIN_BASIS);
        let changed = diff(&base, &other, &BTreeSet::new());
        assert_eq!(
            changed.sinks_added.len(),
            1,
            "another function is a new sink"
        );
    }

    #[test]
    fn an_alias_of_a_builtin_keeps_the_identity_of_the_sink() {
        let base = "def run(expression):\n    eval(expression)\n";
        let head = "from builtins import eval as evaluate\n\n\ndef run(expression):\n    evaluate(expression)\n";
        let base = analyze_sources(&[("app.py", base)], DEFAULT_MIN_BASIS);
        let head = analyze_sources(&[("app.py", head)], DEFAULT_MIN_BASIS);
        assert_eq!(base.sinks.len(), 1);
        assert_eq!(head.sinks.len(), 1);
        let found = diff(&base, &head, &BTreeSet::new());
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_moved_line_is_not_a_new_sink() {
        let moved = format!("\n\n{HEAD}");
        let base = analyze_sources(&[("app.py", HEAD)], DEFAULT_MIN_BASIS);
        let head = analyze_sources(&[("app.py", moved.as_str())], DEFAULT_MIN_BASIS);
        assert!(diff(&base, &head, &BTreeSet::new()).is_empty());
    }

    #[test]
    fn the_section_has_the_counts_the_tables_and_one_diagram_for_each_new_path() {
        let found = changes();
        let section = SecuritySection {
            changes: &found,
            max_nodes: 40,
        };
        let text = section.render(usize::MAX);
        assert!(text.contains("| Sinks added | 1 |"), "{text}");
        assert!(text.contains("<summary>New sinks</summary>"));
        assert!(text.contains("<summary>New entry points</summary>"));
        assert!(text.contains("unknown (layer"), "{text}");
        assert_eq!(text.matches("```mermaid").count(), 2);
        assert!(text.contains("flowchart LR"));
        assert!(text.contains("classDef changed"));
        assert!(text.contains("command_execution (CWE-78)"));
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn the_node_cap_limits_the_diagrams_and_the_section_says_so() {
        let found = changes();
        let section = SecuritySection {
            changes: &found,
            max_nodes: 4,
        };
        let text = section.render(usize::MAX);
        assert_eq!(text.matches("```mermaid").count(), 1);
        assert!(text.contains("1 new paths are not drawn"), "{text}");
    }

    #[test]
    fn the_byte_budget_is_hard() {
        let found = changes();
        let section = SecuritySection {
            changes: &found,
            max_nodes: 40,
        };
        for budget in [0usize, 100, 400, 800, 1500, 3000] {
            let text = section.render(budget);
            assert!(text.len() <= budget, "{budget}: {}", text.len());
        }
    }

    #[test]
    fn a_sink_key_in_a_diagram_summary_stays_text() {
        let file = "[link](https://example.com)`*_|<b>.py";
        let base = analyze_sources(&[(file, BASE)], DEFAULT_MIN_BASIS);
        let head = analyze_sources(&[(file, HEAD)], DEFAULT_MIN_BASIS);
        let changed: BTreeSet<String> = [format!("{file}#helper"), format!("{file}#extra")]
            .into_iter()
            .collect();
        let found = diff(&base, &head, &changed);
        let section = SecuritySection {
            changes: &found,
            max_nodes: 40,
        };
        let text = section.render(usize::MAX);
        let summaries: Vec<&str> = text
            .lines()
            .filter(|line| line.contains("New path to"))
            .collect();
        assert!(!summaries.is_empty(), "{text}");
        for summary in summaries {
            assert!(summary.contains(r"\[link\]"), "{summary}");
            assert!(summary.contains(r"\`\*\_\|&lt;b&gt;"), "{summary}");
        }
    }

    #[test]
    fn a_change_without_a_security_difference_gives_an_empty_section() {
        let section = SecuritySection {
            changes: &SecurityChanges::default(),
            max_nodes: 40,
        };
        assert_eq!(section.render(usize::MAX), "");
    }
}
