//! The `complexity` command.

use std::io::Write;
use std::path::PathBuf;

use serde_json::{json, Value};

use super::analyzers::analyze;
use super::coverage::measure_functions;
use super::gate::{gate_dispatch, resolve_gate_mode, warn_limits_without_gate};
use super::not_analyzed::nothing_measured;
use super::scope::{inputs, Scope};
use crate::analyzers::complexity::Analyzer;
use crate::cli::GateMode;
use crate::config::Config;
use crate::core::{FilesystemSource, Result};
use crate::output::{format_with_limits, Format};
use crate::test_coverage::Coverage;

pub struct ComplexityRequest {
    pub scope: Scope,
    pub gate: Option<GateMode>,
    /// The coverage report of a test run.
    pub coverage: Option<PathBuf>,
    pub max_cyclomatic: Option<u32>,
    pub max_cognitive: Option<u32>,
}

/// Write the report, then apply the gate. The verdict goes to stderr, so
/// stdout stays one document in each format.
pub fn run(
    path: &PathBuf,
    config: &Config,
    request: &ComplexityRequest,
    format: Format,
    out: &mut dyn Write,
) -> Result<()> {
    // An incorrect coverage report is an error before the analysis.
    let measure = match &request.coverage {
        Some(report) => {
            let inputs = inputs(path, config, &request.scope)?;
            let coverage = Coverage::read(report, path, inputs.files.files())?;
            Some((coverage, inputs.source))
        }
        None => None,
    };
    let (result, mut report, not_analyzed) =
        analyze(path, config, Some(&request.scope), Analyzer::default())?;
    if let Some((coverage, source)) = &measure {
        let state = match source {
            Some(commit) => measure_functions(&mut report, coverage, commit.as_ref(), None)?,
            None => {
                let disk = FilesystemSource::new(path);
                measure_functions(&mut report, coverage, &disk, Some(path))?
            }
        };
        for sentence in state.sentences() {
            eprintln!("Note: {sentence}");
        }
    }
    let mut out = out;
    if matches!(format, Format::Sarif) {
        if measure.is_some() {
            eprintln!("Note: the SARIF format does not have the coverage.");
        }
        let (max_cyclomatic, max_cognitive) = limits(config, request);
        format.format_value(&findings(&report, max_cyclomatic, max_cognitive), &mut out)?;
    } else {
        let (top, offset) = (request.scope.top, request.scope.offset);
        format_with_limits(report, format, top, offset, &mut out)?;
    }
    let gate = resolve_gate_mode(request.gate, config.complexity.gate);
    // The SARIF report uses the limits also without a gate.
    if !matches!(format, Format::Sarif) {
        warn_limits_without_gate(
            request.gate,
            config.complexity.gate,
            &[
                ("--max-cyclomatic", request.max_cyclomatic.is_some()),
                ("--max-cognitive", request.max_cognitive.is_some()),
            ],
        );
    }
    let files_read = result.summary.total_files;
    if let Some(verdict) = nothing_measured(gate, files_read, &not_analyzed) {
        return verdict;
    }
    apply_gate(&result, config, request, gate)
}

/// The maximum cyclomatic complexity and the maximum cognitive complexity.
fn limits(config: &Config, request: &ComplexityRequest) -> (u32, u32) {
    (
        request
            .max_cyclomatic
            .unwrap_or(config.complexity.cyclomatic_max),
        request
            .max_cognitive
            .unwrap_or(config.complexity.cognitive_max),
    )
}

/// The functions of a report that are above a limit, for the SARIF format.
pub(super) fn findings(report: &Value, max_cyclomatic: u32, max_cognitive: u32) -> Value {
    let mut violations = Vec::new();
    for file in report["files"].as_array().into_iter().flatten() {
        for function in file["functions"].as_array().into_iter().flatten() {
            let parts: Vec<String> = [("cyclomatic", max_cyclomatic), ("cognitive", max_cognitive)]
                .into_iter()
                .filter_map(|(name, limit)| {
                    let value = function["metrics"][name].as_u64()?;
                    (value > u64::from(limit))
                        .then(|| format!("{name} complexity {value} is above the limit {limit}"))
                })
                .collect();
            if !parts.is_empty() {
                violations.push(json!({
                    "file": file["file"],
                    "line": function["start_line"],
                    "message": format!(
                        "{}: {}",
                        function["name"].as_str().unwrap_or_default(),
                        parts.join(", ")
                    ),
                }));
            }
        }
    }
    json!({ "violations": violations })
}

fn apply_gate(
    result: &crate::analyzers::complexity::Analysis,
    config: &Config,
    request: &ComplexityRequest,
    gate: GateMode,
) -> Result<()> {
    if gate == GateMode::Off {
        return Ok(());
    }

    let (max_cyclomatic, max_cognitive) = limits(config, request);

    match result.check_thresholds(max_cyclomatic, max_cognitive) {
        Ok(()) => {
            eprintln!(
                "All {} functions within thresholds (cyclomatic <= {}, cognitive <= {})",
                result.summary.total_functions, max_cyclomatic, max_cognitive
            );
            Ok(())
        }
        Err(violations) => {
            eprintln!(
                "Complexity threshold exceeded in {} function(s):\n",
                violations.len()
            );
            for v in &violations {
                eprintln!(
                    "  {}:{} - {}: cyclomatic={}, cognitive={}",
                    v.file, v.line, v.name, v.cyclomatic, v.cognitive
                );
            }
            eprintln!(
                "\nThresholds: cyclomatic <= {}, cognitive <= {}",
                max_cyclomatic, max_cognitive
            );
            gate_dispatch(
                gate,
                crate::core::Error::threshold_violation(
                    format!(
                        "{} function(s) exceed complexity thresholds",
                        violations.len()
                    ),
                    violations.len() as f64,
                ),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::testing::repository;

    fn request(gate: Option<GateMode>, max_cyclomatic: Option<u32>) -> ComplexityRequest {
        ComplexityRequest {
            scope: Scope::default(),
            gate,
            coverage: None,
            max_cyclomatic,
            max_cognitive: None,
        }
    }

    #[test]
    fn test_report_goes_to_the_writer() {
        let (_directory, path) = repository();
        let mut out = Vec::new();
        run(
            &path,
            &Config::default(),
            &request(None, None),
            Format::Json,
            &mut out,
        )
        .expect("complexity");
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(value["summary"]["total_functions"], 3);
    }

    #[test]
    fn test_sarif_has_only_the_functions_above_a_limit() {
        let (_directory, path) = repository();
        let results = |config: &Config, request: &ComplexityRequest| {
            let mut out = Vec::new();
            run(&path, config, request, Format::Sarif, &mut out).expect("complexity");
            let value: Value = serde_json::from_slice(&out).expect("json");
            value["runs"][0]["results"]
                .as_array()
                .expect("results")
                .clone()
        };
        let config = Config::default();
        assert_eq!(results(&config, &request(None, None)), Vec::<Value>::new());
        let all = results(&config, &request(None, Some(0)));
        assert_eq!(all.len(), 3);
        for result in &all {
            let message = result["message"]["text"].as_str().expect("message");
            assert!(message.contains("is above the limit 0"), "{message}");
            assert!(result["locations"][0]["physicalLocation"]["region"]["startLine"].is_number());
        }
        let mut strict = Config::default();
        strict.complexity.cyclomatic_max = 0;
        assert_eq!(results(&strict, &request(None, None)), all);
    }

    #[test]
    fn test_gate_error_fails_after_the_report_when_a_function_is_above_the_threshold() {
        let (_directory, path) = repository();
        let mut out = Vec::new();
        let result = run(
            &path,
            &Config::default(),
            &request(Some(GateMode::Error), Some(0)),
            Format::Json,
            &mut out,
        );
        assert!(matches!(
            result,
            Err(crate::core::Error::ThresholdViolation { .. })
        ));
        assert!(!out.is_empty());
    }

    #[test]
    fn test_gate_warn_does_not_fail() {
        let (_directory, path) = repository();
        let mut out = Vec::new();
        run(
            &path,
            &Config::default(),
            &request(Some(GateMode::Warn), Some(0)),
            Format::Json,
            &mut out,
        )
        .expect("warn gate does not fail");
    }
}
