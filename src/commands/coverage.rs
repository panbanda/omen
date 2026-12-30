//! The coverage of the functions of a `complexity` report.

use std::path::Path;

use serde_json::{json, Value};

use crate::core::{ContentSource, Result};
use crate::test_coverage::{Coverage, FileLines, FileRow, ReportState};

/// Adds `executable_lines` and `covered_lines` to each function of a
/// `complexity` report, and the block `coverage`.
///
/// The lines of a function are the ones of its range, thus the lines of a
/// function in it count for the two functions. A function of a file that the
/// report does not measure has no number. `source` gives the content that the
/// analyzer read, and `on_disk` is the directory of the files when that content
/// is the one on disk.
pub fn measure_functions(
    report: &mut Value,
    coverage: &Coverage,
    source: &dyn ContentSource,
    on_disk: Option<&Path>,
) -> Result<ReportState> {
    let mut state = ReportState::default();
    let files = report.get_mut("files").and_then(Value::as_array_mut);
    for entry in files.into_iter().flatten() {
        let Some(file) = entry["file"].as_str().map(str::to_string) else {
            continue;
        };
        let row = FileRow {
            is_test: entry["is_test"].as_bool().unwrap_or(false),
            file: file.clone(),
        };
        let functions = entry.get_mut("functions").and_then(Value::as_array_mut);
        let Some(functions) = functions.filter(|functions| !functions.is_empty()) else {
            continue;
        };
        let content = source.read(Path::new(&file))?;
        let lines = match coverage.of_file(&file, &content) {
            FileLines::Known(lines) => lines,
            FileLines::NotInReport => {
                state.not_in_report.push(row);
                continue;
            }
            FileLines::OutOfDate => {
                state.out_of_date.push(row);
                continue;
            }
        };
        if on_disk.is_some_and(|directory| coverage.is_older_than(&directory.join(&file))) {
            state.newer_than_report.push(row);
        }
        for function in functions {
            let line = |key: &str| function[key].as_u64().unwrap_or(0) as u32;
            let (first, last) = (line("start_line"), line("end_line"));
            let own: Vec<bool> = lines
                .range(first..=last.max(first))
                .map(|(_, ran)| *ran)
                .collect();
            function["executable_lines"] = json!(own.len());
            function["covered_lines"] = json!(own.iter().filter(|ran| **ran).count());
        }
    }
    state.sort();
    report["coverage"] = json!(state);
    Ok(state)
}
