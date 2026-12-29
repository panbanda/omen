//! The `search` command.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::cli::{SearchQueryArgs, SearchSubcommand};
use crate::config::Config;
use crate::core::{Error, Result};
use crate::output::Format;
use crate::semantic::multi_repo::Projects;
use crate::semantic::search::ranked_definitions;
use crate::semantic::{SearchConfig, SearchOutput, SemanticSearch};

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
            if args.force {
                // Remove existing cache
                let cache_path = index_path(path);
                if cache_path.exists() {
                    std::fs::remove_file(&cache_path)?;
                    eprintln!("Removed existing index: {}", cache_path.display());
                }
            }
            let search = SemanticSearch::new(&SearchConfig::default(), path)?;
            let stats = search.index(config)?;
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
            let mut output = query(path, &args, limit.saturating_add(offset))?;
            output.results.drain(..offset.min(output.results.len()));

            match format {
                Format::Json | Format::JsonCompact | Format::Mermaid => {
                    format.format(&output, &mut out)?
                }
                Format::Markdown | Format::Text => {
                    say!(out, "Query: {}", output.query);
                    say!(out, "Total symbols indexed: {}", output.total_symbols);
                    say!(out, "Results: {}\n", output.results.len());

                    for (i, result) in output.results.iter().enumerate() {
                        say!(
                            out,
                            "{}. {} ({}) - score: {:.3}",
                            i + 1,
                            result.symbol_name,
                            result.symbol_type,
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
                }
                Format::Sarif => format.format(&output, &mut out)?,
            }
        }
    }

    Ok(())
}

fn index_path(project: &Path) -> PathBuf {
    project.join(".omen").join("search.db")
}

/// The first `count` results of a query in the root and in the projects of
/// `--include-project`.
fn query(root: &Path, args: &SearchQueryArgs, count: usize) -> Result<SearchOutput> {
    let more: Vec<PathBuf> = comma_separated(args.include_project.as_deref())
        .into_iter()
        .map(PathBuf::from)
        .collect();
    for project in &more {
        if !project.is_dir() {
            return Err(Error::InvalidArgument(format!(
                "--include-project: `{}` is not a directory.",
                project.display()
            )));
        }
        // To open an index makes its file, thus look for the file first.
        if !index_path(project).is_file() {
            return Err(no_index(project));
        }
    }

    let projects = Projects::open(root, &more)?;
    for (position, search) in projects.iter().enumerate() {
        if search.has_index()? {
            continue;
        }
        let problem = no_index(search.root_path());
        if position > 0 {
            return Err(problem);
        }
        eprintln!("Warning: {problem}");
    }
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
    let engine = projects.fit()?;
    let results = ranked_definitions(&engine, &args.query, count, |meta, score| {
        score >= args.min_score && filter.accepts(&meta.file_path)
    });
    Ok(SearchOutput::new(
        args.query.clone(),
        root,
        engine.len(),
        results,
    ))
}

fn no_index(project: &Path) -> Error {
    Error::InvalidArgument(format!(
        "`{0}` has no search index of this version of omen, so the search finds nothing in it. \
         Run `omen -p {0} search index` first.",
        project.display()
    ))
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
