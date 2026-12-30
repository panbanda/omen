//! The `weak-tests` command.

use std::io::Write;
use std::path::PathBuf;

use super::gate::{gate_dispatch, resolve_gate_mode};
use super::scope::{inputs, Scope};
use crate::analyzers::weak_tests::{Analyzer, Kind, WeakTest};
use crate::cli::GateMode;
use crate::config::Config;
use crate::core::{Analyzer as _, Result};
use crate::output::{format_with_limits, Format};

pub struct WeakTestsRequest {
    pub scope: Scope,
    pub gate: Option<GateMode>,
    /// The kinds that the gate counts. An empty list means the list of the configuration.
    pub gate_kinds: Vec<Kind>,
}

/// Run the `weak-tests` analyzer, then apply the gate.
///
/// The filters of the scope select the tests of the report. The index has
/// each file of the repository, because a test can call a helper in a file
/// that did not change.
pub fn run(
    path: &PathBuf,
    config: &Config,
    request: &WeakTestsRequest,
    format: Format,
    out: &mut dyn Write,
) -> Result<()> {
    let scope = &request.scope;
    let inputs = inputs(path, config, scope)?;
    let selected = inputs.selected();
    let mut analyzer = Analyzer::from_config(config);
    if inputs.selection.is_some() {
        analyzer = analyzer.with_files(selected.index_files().iter().map(|file| {
            let file = file.strip_prefix(path).unwrap_or(file);
            file.to_string_lossy().replace('\\', "/")
        }));
    }
    let ctx = inputs.context(path, config);
    let result = analyzer.analyze(&ctx)?;

    let mut value = serde_json::to_value(&result)?;
    let not_analyzed = ctx.not_analyzed();
    super::not_analyzed::report(&not_analyzed, &mut value);
    super::test_rows::mark(&mut value, "weak-tests", &ctx, scope.exclude_tests);
    let mut out = out;
    format_with_limits(value, format, scope.top, scope.offset, &mut out)?;

    let gate = resolve_gate_mode(request.gate, config.weak_tests.gate);
    if gate == GateMode::Off {
        return Ok(());
    }
    if let Some(verdict) =
        super::not_analyzed::nothing_measured(gate, selected.index_files().len(), &not_analyzed)
    {
        return verdict;
    }
    let kinds = if request.gate_kinds.is_empty() {
        &config.weak_tests.gate_kinds
    } else {
        &request.gate_kinds
    };
    let violations: Vec<&WeakTest> = result
        .weak_tests
        .iter()
        .filter(|test| kinds.is_empty() || kinds.contains(&test.kind))
        .collect();
    if violations.is_empty() {
        eprintln!(
            "No weak tests found that the gate counts ({} finding(s) in {} tests)",
            result.summary.findings, result.summary.total_tests
        );
        return Ok(());
    }
    eprintln!("Found {} weak test(s):\n", violations.len());
    for test in &violations {
        eprintln!(
            "  {}:{} [{}] {}: {}",
            test.file,
            test.line,
            test.kind.as_str(),
            test.name,
            test.reason
        );
    }
    gate_dispatch(
        gate,
        crate::core::Error::threshold_violation(
            format!("{} weak test(s)", violations.len()),
            violations.len() as f64,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().expect("directory");
        for (file, source) in [
            (
                "test_a.py",
                "from helpers import check_it, touch\n\ndef test_nothing():\n    touch()\n\ndef test_helper():\n    check_it(1)\n",
            ),
            ("test_b.py", "import pytest\n\n@pytest.mark.skip\ndef test_off():\n    assert run()\n"),
            (
                "helpers.py",
                "def touch():\n    pass\n\ndef check_it(value):\n    assert value == 1\n",
            ),
        ] {
            std::fs::write(directory.path().join(file), source).expect("write");
        }
        let path = directory.path().to_path_buf();
        (directory, path)
    }

    fn report(path: &PathBuf, request: &WeakTestsRequest) -> (serde_json::Value, Result<()>) {
        let mut out = Vec::new();
        let result = run(path, &Config::default(), request, Format::Json, &mut out);
        (serde_json::from_slice(&out).expect("json"), result)
    }

    fn request(gate: GateMode, gate_kinds: &[Kind]) -> WeakTestsRequest {
        WeakTestsRequest {
            scope: Scope::default(),
            gate: Some(gate),
            gate_kinds: gate_kinds.to_vec(),
        }
    }

    #[test]
    fn test_report_lists_the_weak_tests() {
        let (_directory, path) = repository();
        let (value, result) = report(&path, &request(GateMode::Off, &[]));
        result.expect("report");
        let names: Vec<&str> = value["weak_tests"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| row["name"].as_str().expect("name"))
            .collect();
        assert_eq!(names, ["test_nothing", "test_off"]);
        assert_eq!(value["weak_tests"][0]["is_test"], true);
        assert_eq!(value["summary"]["total_tests"], 3);
        assert_eq!(value["summary"]["can_fail"], 1);
    }

    #[test]
    fn test_scope_selects_the_tests_and_keeps_the_helpers_of_other_files() {
        let (_directory, path) = repository();
        let mut request = request(GateMode::Off, &[]);
        request.scope.glob = Some("test_a.py".to_string());
        let (value, result) = report(&path, &request);
        result.expect("report");
        assert_eq!(value["weak_tests"].as_array().expect("rows").len(), 1);
        assert_eq!(value["summary"]["total_tests"], 2);
        assert_eq!(value["summary"]["can_fail"], 1);
        assert_eq!(value["summary"]["not_known"], 0);
    }

    #[test]
    fn test_gate_counts_the_selected_kinds() {
        let (_directory, path) = repository();
        let is_violation = |result: Result<()>| {
            matches!(result, Err(crate::core::Error::ThresholdViolation { .. }))
        };
        assert!(is_violation(
            report(&path, &request(GateMode::Error, &[])).1
        ));
        assert!(is_violation(
            report(&path, &request(GateMode::Error, &[Kind::Disabled])).1
        ));
        report(&path, &request(GateMode::Error, &[Kind::Tautology]))
            .1
            .expect("no tautology");
        report(&path, &request(GateMode::Warn, &[]))
            .1
            .expect("a warning");
    }
}
