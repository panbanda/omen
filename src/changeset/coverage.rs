//! The coverage of the changed lines, from the report of a test run.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use super::build::Side;
use super::model::{ChangeState, SymbolChange, SymbolCoverage};
use crate::core::{is_test_file, FileSet};
use crate::git::Range;
use crate::test_coverage::{Coverage, FileLines, FileRow, ReportState};

/// What the report says about the lines that a change added or changed.
pub(super) struct ChangedCoverage {
    pub state: ReportState,
    /// The executable changed lines, and the ones that did not run. `None` when
    /// no changed line is executable.
    pub totals: Option<(usize, usize)>,
    /// The files whose content on disk is not the content of `HEAD`.
    pub edited: Vec<String>,
}

enum Measured {
    /// The executable changed lines, and whether each line ran.
    Known(BTreeMap<u32, bool>),
    NotInReport,
    OutOfDate,
}

/// The lines of `head` that `base` does not have, as `git diff` gives them.
/// The first line is 1.
fn changed_lines(base: &[u8], head: &[u8]) -> BTreeSet<u32> {
    use gix::diff::blob::{Algorithm, Diff, InternedInput};
    let input = InternedInput::new(base, head);
    let mut diff = Diff::compute(Algorithm::Myers, &input);
    diff.postprocess_lines(&input);
    diff.hunks()
        .flat_map(|hunk| hunk.after)
        .map(|line| line + 1)
        .collect()
}

/// Writes the coverage of the changed lines to each symbol of the head.
///
/// `files` has the changed source files of the head. A file without an added
/// or a changed line has nothing to measure, thus it is in no list. A symbol of
/// a file without a number has no number.
pub(super) fn measure(
    range: &Range,
    (base, head): (&Side, &Side),
    files: &FileSet,
    renames: &BTreeMap<String, String>,
    coverage: &Coverage,
    symbols: &mut [SymbolChange],
) -> ChangedCoverage {
    let old_paths: BTreeMap<&str, &str> = renames
        .iter()
        .map(|(old, new)| (new.as_str(), old.as_str()))
        .collect();
    let paths: Vec<&PathBuf> = files.files().iter().collect();
    let measured: Vec<(String, Measured, bool, bool)> = paths
        .into_par_iter()
        .filter_map(|path| {
            let file = path.to_string_lossy().replace('\\', "/");
            let content = head.content(&file)?;
            let old = old_paths.get(file.as_str()).copied().unwrap_or(&file);
            let changed = changed_lines(&base.content(old).unwrap_or_default(), &content);
            if changed.is_empty() {
                return None;
            }
            let lines = match coverage.of_file(&file, &content) {
                FileLines::Known(lines) => Measured::Known(
                    lines
                        .iter()
                        .filter(|(line, _)| changed.contains(line))
                        .map(|(line, ran)| (*line, *ran))
                        .collect(),
                ),
                FileLines::NotInReport => Measured::NotInReport,
                FileLines::OutOfDate => Measured::OutOfDate,
            };
            let on_disk = range.directory().join(path);
            let edited = !range.is_worktree() && !same_text(&on_disk, &content);
            Some((file, lines, coverage.is_older_than(&on_disk), edited))
        })
        .collect();

    let is_test: BTreeMap<&str, bool> = head
        .index
        .files
        .iter()
        .map(|file| (file.file.as_str(), file.test_file))
        .collect();
    let row = |file: &str| FileRow {
        file: file.to_string(),
        is_test: is_test
            .get(file)
            .copied()
            .unwrap_or_else(|| is_test_file(Path::new(file))),
    };
    let mut result = ChangedCoverage {
        state: ReportState::default(),
        totals: None,
        edited: Vec::new(),
    };
    let mut known: BTreeMap<&str, &BTreeMap<u32, bool>> = BTreeMap::new();
    let (mut executable, mut uncovered) = (0, 0);
    for (file, lines, is_newer, is_edited) in &measured {
        match lines {
            Measured::NotInReport => {
                result.state.not_in_report.push(row(file));
                continue;
            }
            Measured::OutOfDate => result.state.out_of_date.push(row(file)),
            Measured::Known(lines) => {
                executable += lines.len();
                uncovered += lines.values().filter(|ran| !**ran).count();
                known.insert(file, lines);
                if *is_newer {
                    result.state.newer_than_report.push(row(file));
                }
            }
        }
        if *is_edited {
            result.edited.push(file.clone());
        }
    }
    result.totals = (executable > 0).then_some((executable, uncovered));
    result.state.sort();

    let definitions = head.symbols();
    for symbol in symbols {
        if symbol.state == ChangeState::Removed {
            continue;
        }
        let (Some(lines), Some((_, definition))) = (
            known.get(symbol.file.as_str()),
            definitions.get(symbol.key.as_str()),
        ) else {
            continue;
        };
        let range = definition.range.start_line..=definition.range.end_line;
        let own: Vec<(u32, bool)> = lines.range(range).map(|(l, ran)| (*l, *ran)).collect();
        symbol.coverage = Some(SymbolCoverage {
            executable_changed_lines: own.len(),
            uncovered_lines: own
                .iter()
                .filter(|(_, ran)| !ran)
                .map(|(line, _)| *line)
                .collect(),
        });
    }
    result
}

/// The file on disk has the content, apart from the ends of the lines.
fn same_text(file: &Path, content: &[u8]) -> bool {
    let without_returns = |bytes: &[u8]| -> Vec<u8> {
        bytes
            .iter()
            .copied()
            .filter(|byte| *byte != b'\r')
            .collect()
    };
    std::fs::read(file)
        .is_ok_and(|disk| disk == content || without_returns(&disk) == without_returns(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_changed_lines_are_the_added_and_the_edited_lines_of_the_head() {
        let lines = |base: &str, head: &str| -> Vec<u32> {
            changed_lines(base.as_bytes(), head.as_bytes())
                .into_iter()
                .collect()
        };
        assert_eq!(lines("a\nb\nc\n", "a\nx\nc\nd\n"), [2, 4]);
        assert_eq!(lines("a\nb\nc\n", "a\nc\n"), Vec::<u32>::new());
        assert_eq!(lines("", "a\nb"), [1, 2]);
        assert_eq!(lines("a\nb\n", "a\nb\n"), Vec::<u32>::new());
    }
}
