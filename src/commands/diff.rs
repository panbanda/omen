//! The `diff` command.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::gate::{gate_dispatch, resolve_gate_mode, warn_limits_without_gate};
use super::not_analyzed::nothing_measured;
use crate::analyzers::changes::DiffResult;
use crate::changeset::model::{
    ChangeSet, FileChange, FindingKind, NewFinding, Summary, SymbolChange, TestChange,
};
use crate::changeset::security::SecurityChanges;
use crate::cli::GateMode;
use crate::config::{Config, GateKind};
use crate::core::{Error, FileSet, NotAnalyzed, Result};
use crate::git::Range;
use crate::output::{format_with_limits, truncate_field, Format};
use crate::test_coverage::{Coverage, ReportState};

pub struct DiffRequest {
    pub target: Option<String>,
    /// The head is the working tree, with the files that git does not track.
    pub worktree: bool,
    /// The coverage report of a test run.
    pub coverage: Option<PathBuf>,
    pub top: Option<usize>,
    pub offset: Option<usize>,
    /// The byte budget of the Markdown comment. 0 removes the limit.
    pub max_bytes: usize,
    /// The node cap of the call graph in the Markdown comment.
    pub max_nodes: usize,
    /// The cap of the direct callers of each symbol in the JSON. 0 removes the cap.
    pub max_callers: usize,
    /// The `--gate` flag. Without it, `gate` in the table `[diff]` of the configuration.
    pub gate: Option<GateMode>,
    /// The kinds that the gate counts. Empty means the value of the configuration.
    pub gate_kinds: Vec<GateKind>,
}

/// The default cap of the direct callers of each symbol in the JSON.
pub const DEFAULT_MAX_CALLERS: usize = 20;

/// The name of the list that `--top` and `--offset` cut in the JSON.
pub const PAGED_LIST: &str = "symbols";

/// One changed symbol in the JSON. The counts are complete when the cap cuts
/// `direct_callers`.
#[derive(Debug, Clone, Serialize)]
pub struct SymbolEntry {
    #[serde(flatten)]
    pub change: SymbolChange,
    pub direct_caller_count: usize,
    /// The callers that are test code, with the tests that the source disables.
    pub test_caller_count: usize,
    /// The callers that are tests that the source disables without a condition.
    pub disabled_test_caller_count: usize,
    pub direct_callers_omitted: usize,
}

impl SymbolEntry {
    /// Keeps a maximum of `max_callers` direct callers. The callers that are
    /// not test code come first, thus the cap removes test callers first.
    fn new(mut change: SymbolChange, max_callers: usize) -> Self {
        let direct_caller_count = change.direct_callers.len();
        let test_caller_count = change.test_callers();
        let disabled_test_caller_count = change.disabled_test_callers();
        change
            .direct_callers
            .sort_by(|left, right| (left.is_test, &left.key).cmp(&(right.is_test, &right.key)));
        if max_callers > 0 {
            change.direct_callers.truncate(max_callers);
        }
        Self {
            direct_callers_omitted: direct_caller_count - change.direct_callers.len(),
            change,
            direct_caller_count,
            test_caller_count,
            disabled_test_caller_count,
        }
    }
}

/// The JSON of `omen diff` and the result of the MCP tool `diff`: the risk of
/// the changes and the change set. The call graph is not here, because its
/// size has no limit.
#[derive(Debug, Clone, Serialize)]
pub struct DiffReport {
    #[serde(flatten)]
    pub risk: DiffResult,
    /// The short hash of `HEAD`.
    pub head: String,
    pub summary: Summary,
    /// The changed symbols in the order of `SymbolChange::review_order`.
    pub symbols: Vec<SymbolEntry>,
    pub files: Vec<FileChange>,
    /// The tests that the branch removes or disables.
    pub test_changes: Vec<TestChange>,
    pub new_findings: Vec<NewFinding>,
    pub notes: Vec<String>,
    /// The changed files that omen did not read, or that have a syntax error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_analyzed: Option<crate::core::NotAnalyzed>,
    /// The changed files that the coverage report does not measure as they are
    /// now. Absent without a report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<ReportState>,
    pub security: SecurityChanges,
}

/// The risk of the changes and the change set, with its security block.
struct Measured {
    risk: Option<DiffResult>,
    changes: ChangeSet,
    security: SecurityChanges,
}

impl Measured {
    fn of(
        range: &Range,
        config: &Config,
        coverage: Option<&Coverage>,
        with_risk: bool,
    ) -> Result<Self> {
        let (risk, changes) = rayon::join(
            || with_risk.then(|| risk_of(range)).transpose(),
            || -> Result<(ChangeSet, SecurityChanges)> {
                let changes = crate::changeset::build::compute_range(range, config, coverage)?;
                let security = crate::changeset::security::compute_range(range, config, &changes)?;
                Ok((changes, security))
            },
        );
        let (changes, security) = changes?;
        Ok(Self {
            risk: risk?,
            changes,
            security,
        })
    }

    fn report(self, risk: DiffResult, max_callers: usize) -> DiffReport {
        let Self {
            changes, security, ..
        } = self;
        DiffReport {
            risk,
            head: changes.head,
            summary: changes.summary,
            symbols: changes
                .symbols
                .into_iter()
                .map(|change| SymbolEntry::new(change, max_callers))
                .collect(),
            files: changes.files,
            new_findings: changes.new_findings,
            test_changes: changes.test_changes,
            notes: changes.notes,
            not_analyzed: changes.not_analyzed,
            coverage: changes.coverage,
            security,
        }
    }
}

/// Write the risk of the changes. With the JSON format, add the change set.
/// With SARIF, write the findings that the change adds.
/// With the Markdown format, write the pull-request comment. Then apply the
/// gate to the problems that the change adds.
///
/// `path` is a repository or a directory in one. Each part of the result is
/// for the files of that directory, with paths relative to it.
pub fn run(
    path: &Path,
    config: &Config,
    request: &DiffRequest,
    format: Format,
    out: &mut dyn Write,
) -> Result<()> {
    let range = Range::new(path, request.target.as_deref(), request.worktree)?;
    let coverage = match &request.coverage {
        Some(report) => {
            let files = FileSet::from_path(range.directory(), config)?;
            Some(Coverage::read(report, range.directory(), files.files())?)
        }
        None => None,
    };
    let coverage = coverage.as_ref();
    let has_change_set = matches!(
        format,
        Format::Markdown | Format::Json | Format::JsonCompact
    );
    if coverage.is_some() && !has_change_set {
        eprintln!("Note: only the JSON and the Markdown format have the coverage.");
    }
    let gate = resolve_gate_mode(request.gate, config.diff.gate);
    let measured = match format {
        Format::Markdown => Some(Measured::of(&range, config, coverage, false)?),
        Format::Sarif | Format::Json | Format::JsonCompact => {
            Some(Measured::of(&range, config, coverage, true)?)
        }
        // The text has only the risk, thus only the gate needs the change set.
        _ if gate != GateMode::Off => Some(Measured::of(&range, config, coverage, true)?),
        _ => None,
    };
    warn_limits_without_gate(
        request.gate,
        config.diff.gate,
        &[("--gate-kind", !request.gate_kinds.is_empty())],
    );
    let verdict = measured
        .as_ref()
        .filter(|_| gate != GateMode::Off)
        .map(|measured| Verdict::of(measured, config, &request.gate_kinds))
        .transpose()?;

    let mut out = out;
    match (format, measured) {
        (Format::Markdown, Some(measured)) => write_comment(&measured, request, out)?,
        (Format::Sarif | Format::Json | Format::JsonCompact, Some(mut measured)) => {
            let risk = measured.risk.take().expect("the JSON has the risk");
            let report = measured.report(risk, request.max_callers);
            if let Some(not_analyzed) = &report.not_analyzed {
                super::not_analyzed::tell(not_analyzed);
            }
            let mut value = serde_json::to_value(&report)?;
            // `--top` and `--offset` page only the symbols, as the MCP tool does.
            if request.top.is_some() || request.offset.is_some() {
                truncate_field(
                    &mut value,
                    PAGED_LIST,
                    request.top.unwrap_or(0),
                    request.offset.unwrap_or(0),
                );
            }
            format.format_value(&value, &mut out)?;
        }
        (_, measured) => {
            let risk = match measured.and_then(|measured| measured.risk) {
                Some(risk) => risk,
                None => risk_of(&range)?,
            };
            format_with_limits(
                serde_json::to_value(risk)?,
                format,
                request.top,
                request.offset,
                &mut out,
            )?;
        }
    }
    match verdict {
        Some(verdict) => verdict.apply(gate),
        None => Ok(()),
    }
}

/// What the gate counts. It has only the problems that the change adds.
struct Verdict {
    /// One line for each problem.
    problems: Vec<String>,
    files_read: usize,
    not_analyzed: NotAnalyzed,
    notes: Vec<String>,
}

impl Verdict {
    fn of(measured: &Measured, config: &Config, kinds: &[GateKind]) -> Result<Self> {
        let kinds = if kinds.is_empty() {
            &config.diff.gate_kinds
        } else {
            kinds
        };
        let counts = |kind: GateKind| kinds.is_empty() || kinds.contains(&kind);
        let changes = &measured.changes;
        let mut problems: Vec<String> = changes
            .new_findings
            .iter()
            .filter_map(|finding| {
                let (kind, name) = match finding.kind {
                    FindingKind::Complexity => (GateKind::Complexity, "complexity"),
                    FindingKind::Stub => (GateKind::Stubs, "stub"),
                    FindingKind::Satd => (GateKind::Satd, "debt comment"),
                };
                counts(kind).then(|| {
                    format!(
                        "{}:{} [{name}] {}",
                        finding.file, finding.line, finding.detail
                    )
                })
            })
            .collect();
        if counts(GateKind::Security) {
            let moved_from = changes
                .symbols
                .iter()
                .filter_map(|symbol| Some((symbol.key.as_str(), symbol.moved_from.as_deref()?)))
                .collect();
            let sinks = measured.security.sinks_added_without_moves(&moved_from);
            problems.extend(
                super::security::counted(&sinks, &config.security)?
                    .into_iter()
                    .map(super::security::describe),
            );
        }
        Ok(Self {
            problems,
            files_read: changes.files_read,
            not_analyzed: changes.not_analyzed.clone().unwrap_or_default(),
            notes: changes.notes.clone(),
        })
    }

    /// Writes the verdict to stderr.
    fn apply(&self, gate: GateMode) -> Result<()> {
        if let Some(verdict) = nothing_measured(gate, self.files_read, &self.not_analyzed) {
            return verdict;
        }
        for note in &self.notes {
            eprintln!("Note: {note}");
        }
        if self.problems.is_empty() {
            eprintln!("The change adds no problem that the gate counts.");
            return Ok(());
        }
        let count = self.problems.len();
        eprintln!("The change adds {count} problem(s) that the gate counts:\n");
        for problem in &self.problems {
            eprintln!("  {problem}");
        }
        gate_dispatch(
            gate,
            Error::threshold_violation(format!("{count} new problem(s)"), count as f64),
        )
    }
}

fn risk_of(range: &Range) -> Result<DiffResult> {
    crate::analyzers::changes::Analyzer::default().analyze_range(range)
}

/// The risk and the change set of a range, with the coverage of the changed
/// lines when the call has a coverage report. The MCP tool `diff` calls this
/// function.
pub fn analyze(
    range: &Range,
    config: &Config,
    coverage: Option<&Coverage>,
    max_callers: usize,
) -> Result<DiffReport> {
    let mut measured = Measured::of(range, config, coverage, true)?;
    let risk = measured.risk.take().expect("the call asks for the risk");
    Ok(measured.report(risk, max_callers))
}

/// Writes the pull-request comment. `--top` and `--offset` do not apply: the
/// byte budget cuts the sections.
fn write_comment(measured: &Measured, request: &DiffRequest, out: &mut dyn Write) -> Result<()> {
    let options = crate::changeset::markdown::CommentOptions {
        max_bytes: request.max_bytes,
        max_nodes: request.max_nodes,
    };
    let section = crate::changeset::security::SecuritySection {
        changes: &measured.security,
        max_nodes: request.max_nodes,
    };
    let text = crate::changeset::markdown::render(&measured.changes, &options, &[&section])?;
    out.write_all(text.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changeset::model::{CallerRef, ChangeState};
    use crate::index::model::SymbolKind;

    fn change(callers: &[(&str, bool)]) -> SymbolChange {
        SymbolChange {
            key: "a.rs#run".to_string(),
            name: "run".to_string(),
            kind: SymbolKind::Function,
            file: "a.rs".to_string(),
            line: 1,
            state: ChangeState::Changed,
            signature_before: None,
            signature_after: None,
            complexity_before: None,
            complexity_after: None,
            direct_callers: callers
                .iter()
                .map(|(key, is_test)| CallerRef {
                    key: key.to_string(),
                    file: "a.rs".to_string(),
                    line: 2,
                    is_test: *is_test,
                    test_disabled: key.starts_with("disabled"),
                })
                .collect(),
            transitive_callers: callers.len(),
            weakest_basis: None,
            is_test: false,
            moved_from: None,
            coverage: None,
        }
    }

    fn caller_keys(entry: &SymbolEntry) -> Vec<&str> {
        entry
            .change
            .direct_callers
            .iter()
            .map(|caller| caller.key.as_str())
            .collect()
    }

    const CALLERS: [(&str, bool); 3] = [("a_test", true), ("b", false), ("c", false)];

    #[test]
    fn test_cap_removes_test_callers_first_and_keeps_the_counts() {
        let entry = SymbolEntry::new(change(&CALLERS), 2);
        assert_eq!(caller_keys(&entry), ["b", "c"]);
        assert_eq!(entry.direct_caller_count, 3);
        assert_eq!(entry.test_caller_count, 1);
        assert_eq!(entry.direct_callers_omitted, 1);
    }

    #[test]
    fn test_disabled_test_callers_have_their_own_count() {
        let callers = [("a_test", true), ("b", false), ("disabled_test", true)];
        let entry = SymbolEntry::new(change(&callers), 1);
        assert_eq!(entry.test_caller_count, 2);
        assert_eq!(entry.disabled_test_caller_count, 1);
        let value = serde_json::to_value(&entry).unwrap();
        assert_eq!(value["disabled_test_caller_count"], 1);
    }

    #[test]
    fn test_cap_of_zero_keeps_each_caller() {
        let entry = SymbolEntry::new(change(&CALLERS), 0);
        assert_eq!(caller_keys(&entry), ["b", "c", "a_test"]);
        assert_eq!(entry.direct_callers_omitted, 0);
    }

    #[test]
    fn test_entry_has_the_keys_of_the_change_and_the_counts() {
        let value = serde_json::to_value(SymbolEntry::new(change(&CALLERS), 1)).unwrap();
        assert_eq!(value["key"], "a.rs#run");
        assert_eq!(value["state"], "changed");
        assert_eq!(value["is_test"], false);
        assert_eq!(value["direct_caller_count"], 3);
        assert_eq!(value["direct_callers_omitted"], 2);
        assert!(value.get("change").is_none());
    }
}
