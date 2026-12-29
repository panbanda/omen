//! The `symbol` command.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::lookup::{selected_name, write_failure, CommandLine};
use super::scope::{inputs, Scope};
use crate::config::Config;
use crate::core::{NotAnalyzed, Result};
use crate::index::model::ResolutionBasis;
use crate::index::view::CallView;
use crate::output::{truncate_field, Format};
use crate::symbol::{report_with_reader, SymbolOptions};

pub struct SymbolRequest {
    pub name: String,
    pub include_source: bool,
    pub max_source_lines: usize,
    pub min_basis: ResolutionBasis,
    pub scope: Scope,
    /// Read the files at this commit and not in the working tree.
    pub git_ref: Option<String>,
    /// The line on which the definition starts. It selects one of two definitions with one name.
    pub start_line: Option<u32>,
    /// The command line that each choice repeats. `None` when the command
    /// line cannot be repeated as text.
    pub command_line: Option<CommandLine>,
}

pub fn run(
    path: &PathBuf,
    config: &Config,
    request: &SymbolRequest,
    format: Format,
    out: &mut dyn Write,
) -> Result<()> {
    let scope = request.scope.clone().with_ref(request.git_ref.as_deref());
    let inputs = inputs(path, config, &scope)?;
    let ctx = inputs.context(path, config);
    let view = CallView::from_index(&*ctx.code_index()?);

    let options = SymbolOptions {
        include_source: request.include_source,
        max_source_lines: request.max_source_lines,
        min_basis: request.min_basis,
    };
    let read = |file: &Path| ctx.read_file(file);
    let name = selected_name(&view, &request.name, request.start_line, &inputs);
    let selected =
        name.and_then(|name| report_with_reader(&view, &name, &options, request.start_line, &read));
    let mut report = match selected {
        Err(crate::core::Error::SymbolLookup(failure)) => {
            write_failure(&failure, "name", request.command_line.as_ref(), format, out)?;
            return Err(crate::core::Error::SymbolLookup(failure));
        }
        other => other?,
    };
    report.security = Some(crate::analyzers::security::symbol_security_of_context(
        &ctx,
        &view,
        &report.qualified_name,
    )?);
    let mut value = serde_json::to_value(&report)?;
    // The filters select the definition. Its callers come from all the files.
    let not_analyzed = NotAnalyzed::of_index(&inputs.files, &view.syntax_errors);
    super::not_analyzed::report(&not_analyzed, &mut value);
    // `--top` and `--offset` page only the callers, as the MCP tool does.
    let scope = &request.scope;
    if !matches!(format, Format::Sarif) && (scope.top.is_some() || scope.offset.is_some()) {
        truncate_field(
            &mut value,
            "callers",
            scope.top.unwrap_or(0),
            scope.offset.unwrap_or(0),
        );
    }
    let mut out = out;
    format.format_value(&value, &mut out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::testing::repository;

    fn request(name: &str) -> SymbolRequest {
        SymbolRequest {
            name: name.to_string(),
            include_source: true,
            max_source_lines: 200,
            min_basis: ResolutionBasis::SamePackage,
            scope: Scope::default(),
            git_ref: None,
            start_line: None,
            command_line: Some(CommandLine::plain("symbol", name)),
        }
    }

    fn report(request: &SymbolRequest) -> serde_json::Value {
        let (_directory, path) = repository();
        let mut out = Vec::new();
        run(&path, &Config::default(), request, Format::Json, &mut out).expect("symbol");
        serde_json::from_slice(&out).expect("json")
    }

    #[test]
    fn test_report_has_the_source_and_the_callers() {
        let value = report(&request("helper"));
        assert_eq!(value["qualified_name"], "shop.py#helper");
        assert!(value["source"]
            .as_str()
            .expect("source")
            .contains("return 1"));
        assert_eq!(value["callers"].as_array().expect("callers").len(), 1);
    }

    #[test]
    fn test_report_without_source() {
        let mut without = request("helper");
        without.include_source = false;
        assert!(report(&without)["source"].is_null());
    }

    #[test]
    fn test_top_pages_only_the_callers() {
        let mut paged = request("helper");
        paged.scope.top = Some(1);
        paged.scope.offset = Some(1);
        let value = report(&paged);
        assert_eq!(value["callers"], serde_json::json!([]));
        assert_eq!(value["qualified_name"], "shop.py#helper");
    }
    /// A repository with `helper` in `shop.py` and in `util.py`.
    fn two_helpers() -> (tempfile::TempDir, PathBuf) {
        let (directory, path) = repository();
        std::fs::write(path.join("util.py"), "def helper():\n    return 2\n").expect("write");
        (directory, path)
    }

    #[test]
    fn test_an_ambiguous_name_writes_the_choices_and_fails() {
        let (_directory, path) = two_helpers();
        let mut out = Vec::new();
        let error = run(
            &path,
            &Config::default(),
            &request("helper"),
            Format::Json,
            &mut out,
        )
        .expect_err("ambiguous");
        assert!(
            matches!(error, crate::core::Error::SymbolLookup(_)),
            "{error}"
        );
        assert_eq!(error.exit_status(), 1);
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(value["error"]["code"], "ambiguous");
        let commands: Vec<&str> = value["error"]["suggestions"]
            .as_array()
            .expect("suggestions")
            .iter()
            .map(|choice| choice["command"].as_str().expect("command"))
            .collect();
        assert_eq!(
            commands,
            [
                "omen symbol 'shop.py#helper'",
                "omen symbol 'util.py#helper'"
            ]
        );
    }

    #[test]
    fn test_a_start_line_selects_one_definition() {
        let (_directory, path) = two_helpers();
        let mut selected = request("helper");
        selected.start_line = Some(1);
        let mut out = Vec::new();
        assert!(run(&path, &Config::default(), &selected, Format::Json, &mut out).is_err());
        selected.name = "util.py:helper".to_string();
        let mut out = Vec::new();
        run(&path, &Config::default(), &selected, Format::Json, &mut out).expect("symbol");
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(value["qualified_name"], "util.py#helper");
    }

    #[test]
    fn test_an_unknown_name_writes_the_near_names_and_fails() {
        let (_directory, path) = repository();
        let mut out = Vec::new();
        let error = run(
            &path,
            &Config::default(),
            &request("helpr"),
            Format::Json,
            &mut out,
        )
        .expect_err("not found");
        assert!(
            matches!(error, crate::core::Error::SymbolLookup(_)),
            "{error}"
        );
        let value: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(value["error"]["code"], "not_found");
        assert_eq!(value["error"]["suggestions"], serde_json::json!(["helper"]));
    }
}
