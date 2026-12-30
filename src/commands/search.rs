//! The `search` command.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::not_analyzed::tell;
use crate::cli::{SearchQueryArgs, SearchSubcommand};
use crate::config::Config;
use crate::core::{Error, FileSet, Result};
use crate::output::Format;
use crate::semantic::multi_repo::Projects;
use crate::semantic::search::{find, SearchKind, SearchResult};
use crate::semantic::tfidf::MatchBasis;
use crate::semantic::{SearchConfig, SearchFilters, SearchOutput, SemanticSearch};

/// The number of results that `search query` gives if `--top` is absent.
const DEFAULT_SEARCH_RESULTS: usize = 10;

pub fn run(
    path: &PathBuf,
    config: &Config,
    subcommand: SearchSubcommand,
    format: Format,
    out: &mut dyn Write,
) -> Result<()> {
    let mut out = out;

    match subcommand {
        SearchSubcommand::Index(args) => {
            let files = FileSet::from_path(path, config)?;
            let (search, stats) = if args.force {
                SemanticSearch::rebuild(&SearchConfig::default(), path, &files)?
            } else {
                let search = SemanticSearch::new(&SearchConfig::default(), path)?;
                let stats = search.index_files(&files, &mut |_| {})?;
                (search, stats)
            };
            tell(&search.not_analyzed(&files, str::to_string, |_| true)?);
            if args.force {
                eprintln!(
                    "Indexed {} files ({} symbols), {} errors",
                    stats.indexed, stats.symbols, stats.errors
                );
            } else {
                eprintln!(
                    "Indexed {} files ({} symbols), {} removed, {} errors",
                    stats.indexed, stats.symbols, stats.removed, stats.errors
                );
            }
        }
        SearchSubcommand::Query(args) => {
            // SARIF keeps each finding, so `--top` and `--offset` do not apply to it.
            let (offset, limit) = if matches!(format, Format::Sarif) {
                (0, usize::MAX)
            } else {
                let limit = match args.pagination.top {
                    Some(0) => usize::MAX,
                    Some(top) => top,
                    None => DEFAULT_SEARCH_RESULTS,
                };
                (args.pagination.offset.unwrap_or(0), limit)
            };
            let mut output = query(path, config, &args, limit.saturating_add(offset))?;
            output.results.drain(..offset.min(output.results.len()));
            // `--offset` pages `results`. `--kind type` pages the types.
            output.types.truncate(limit);
            tell(&output.not_analyzed);

            match format {
                Format::Json | Format::JsonCompact | Format::Mermaid => {
                    format.format(&output, &mut out)?
                }
                Format::Markdown | Format::Text => {
                    say!(out, "Query: {}", output.query);
                    say!(out, "Total symbols indexed: {}", output.total_symbols);
                    if output.matched == Some(MatchBasis::IdentifierParts) {
                        say!(
                            out,
                            "Match: parts of identifiers, because no {} has a word of the query",
                            if args.kind == SearchKind::Type {
                                "type"
                            } else {
                                "function"
                            }
                        );
                    }
                    if let Some(excluded) = output.tests_excluded {
                        say!(out, "Test definitions excluded: {excluded}");
                    }
                    say!(out, "Results: {}\n", output.results.len());

                    say_results(out, &output.results)?;
                    if !output.types.is_empty() {
                        say!(out, "Types: {}\n", output.types.len());
                        say_results(out, &output.types)?;
                    }
                }
                Format::Sarif => format.format(&output, &mut out)?,
            }
        }
    }

    Ok(())
}

fn say_results(out: &mut dyn Write, results: &[SearchResult]) -> Result<()> {
    for (i, result) in results.iter().enumerate() {
        say!(
            out,
            "{}. {} ({}{}) - score: {:.3}",
            i + 1,
            result.symbol_name,
            result.symbol_type,
            if result.is_test { ", test" } else { "" },
            result.score
        );
        say!(
            out,
            "   {}:{}-{}",
            result.file,
            result.start_line,
            result.end_line
        );
        say!(out, "   {}", result.signature);
        say!(out);
    }
    Ok(())
}

/// The first `count` results of a query in the root and in the projects of
/// `--include-project`. Each index is up to date before the search, as in the
/// MCP tool.
fn query(
    root: &Path,
    config: &Config,
    args: &SearchQueryArgs,
    count: usize,
) -> Result<SearchOutput> {
    let more: Vec<PathBuf> = comma_separated(args.include_project.as_deref())
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let not_a_directory = |argument: &str, path: &Path| {
        Error::InvalidArgument(format!(
            "{argument}: `{}` is not a directory. A search reads the directory of a project.",
            path.display()
        ))
    };
    if !root.is_dir() {
        return Err(not_a_directory("--path", root));
    }
    if let Some(project) = more.iter().find(|project| !project.is_dir()) {
        return Err(not_a_directory("--include-project", project));
    }

    let mut projects = Projects::open(root, &more)?;
    let files = args
        .files
        .as_deref()
        .map(|files| comma_separated(Some(files)));
    let filter = projects.file_filter(files.as_deref()).map_err(|unknown| {
        Error::InvalidArgument(format!(
            "--files: `{}` has the label `{}`, and no project of this search has it. The labels are: {}.",
            unknown.file,
            unknown.label,
            projects.labels().join(", ")
        ))
    })?;
    projects.update(config, &mut |notice| eprintln!("{notice}"))?;
    let filters = SearchFilters {
        min_score: args.min_score,
        max_complexity: args.max_complexity,
        exclude_tests: args.exclude_tests,
        kind: args.kind,
    };
    let found = find(
        &args.query,
        &filters,
        |file| filter.accepts(file),
        |kind| projects.corpus(kind).map(Arc::new),
    )?;
    Ok(SearchOutput {
        not_analyzed: projects.not_analyzed(&filter)?,
        ..SearchOutput::new(&args.query, root, args.kind, found, count)
    })
}

/// The values of a flag that takes a list with commas.
fn comma_separated(text: Option<&str>) -> Vec<&str> {
    text.unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect()
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
