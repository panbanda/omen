//! The files that a command did not analyze: the block in the report, the
//! line on stderr, and the gate that measured nothing.

use serde_json::Value;

use super::gate::gate_dispatch;
use crate::cli::GateMode;
use crate::core::{Error, NotAnalyzed, Result};

/// Writes one line on stderr. Nothing to say gives no line.
pub fn tell(block: &NotAnalyzed) {
    if let Some(sentence) = block.sentence() {
        eprintln!("{sentence}");
    }
}

/// Writes the line and adds the block to the report.
pub fn report(block: &NotAnalyzed, report: &mut Value) {
    tell(block);
    block.add_to(report);
}

/// The verdict of a gate that read no file. `None` when it read a file.
///
/// Source code that the gate cannot read is in the scope: the gate did not
/// measure it, and with the mode `error` it fails. A scope without source code,
/// such as a change of the documentation, passes.
pub fn nothing_measured(
    gate: GateMode,
    files_read: usize,
    block: &NotAnalyzed,
) -> Option<Result<()>> {
    if gate == GateMode::Off || files_read > 0 {
        return None;
    }
    if !block.has_unread_files() {
        eprintln!("The gate measured nothing: no source file is in its scope.");
        return Some(Ok(()));
    }
    let message = "The gate measured nothing: omen did not read the source files in its scope";
    eprintln!("{message}.");
    Some(gate_dispatch(
        gate,
        Error::threshold_violation(message, 0.0),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::FileSet;
    use std::path::PathBuf;

    #[test]
    fn a_gate_fails_only_when_it_read_nothing_of_the_code_in_its_scope() {
        let block = |file: &str| {
            let files = FileSet::from_files(PathBuf::from("."), vec![PathBuf::from(file)]);
            NotAnalyzed::of_index(&files, [])
        };
        let verdict = |gate, read, file| nothing_measured(gate, read, &block(file));
        assert!(matches!(
            verdict(GateMode::Error, 0, "a.kt"),
            Some(Err(Error::ThresholdViolation { .. }))
        ));
        assert!(matches!(verdict(GateMode::Warn, 0, "a.kt"), Some(Ok(()))));
        assert!(matches!(verdict(GateMode::Error, 0, "a.md"), Some(Ok(()))));
        assert!(verdict(GateMode::Error, 1, "a.kt").is_none());
        assert!(verdict(GateMode::Off, 0, "a.kt").is_none());
    }
}
