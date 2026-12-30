//! The tools that search the semantic index.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{
    Arguments, HandlerResult, Pagination, Param, ParamDefault, ToolData, ToolOutput, ToolSpec,
    EXCLUDE_TESTS, MAX_COUNT,
};
use crate::mcp::envelope::Truncation;
use crate::mcp::error::{ErrorCode, ToolError};
use crate::mcp::McpServer;
use crate::semantic::multi_repo::{file_in_project, file_label, Notice, Projects, UnknownLabel};
use crate::semantic::search::{find, SearchKind};
use crate::semantic::{SearchFilters, SearchOutput};

const TOP_K: Param = Param::integer(
    "top_k",
    1,
    MAX_COUNT,
    "The maximum number of results. It applies after the other filters.",
)
.with_default(ParamDefault::Integer(10));

const MIN_SCORE: Param = Param::number(
    "min_score",
    0.0,
    1.0,
    "The minimum similarity score of a result. A symbol that has no term of the query is never a result.",
)
.with_default(ParamDefault::Number(0.0));

const FILES: Param = Param::string_array(
    "files",
    "The files in which to search, as paths from the root of their project. \
     The default is all files. With `include_projects`, a path applies to each project, \
     and a path with a `[label] ` before it, as in the `file` of a result, applies to that project.",
);

const KIND: Param = Param::choice(
    "kind",
    &["function", "type"],
    "`function` searches in functions, methods, and constructors. `type` searches in classes, \
     structs, interfaces, traits, enums, type aliases, and Ruby modules. A search with \
     `function` gives the types that agree in `types`, but only when no function has a word \
     of the query.",
)
.with_default(ParamDefault::String("function"));

const MAX_COMPLEXITY: Param = Param::integer(
    "max_complexity",
    0,
    MAX_COUNT,
    "The maximum cyclomatic complexity of a result. The tool removes symbols above this value.",
);

const INCLUDE_PROJECTS: Param = Param::string_array(
    "include_projects",
    "The roots of more projects in which to search. \
     The tool updates the search index of each project in its `.omen` directory.",
);

pub(super) static SEARCH: ToolSpec = ToolSpec {
    name: "search",
    description: "Finds the symbols that agree best with a query. \
        The query can have the words of a description or a code snippet. \
        The tool compares full words. Only when no such symbol has a word of the query, \
        it compares the parts of the identifiers, and `match` is `identifier_parts`. \
        It does not use embeddings.",
    params: &[
        Param::string("query", "The words of a description, or a code snippet.").required(),
        TOP_K,
        MIN_SCORE,
        KIND,
        FILES,
        MAX_COMPLEXITY,
        EXCLUDE_TESTS,
        INCLUDE_PROJECTS,
    ],
    paginated: Pagination::Field("results"),
    handler: search,
};

fn search(server: &McpServer, arguments: &Arguments<'_>) -> HandlerResult {
    let text = arguments.string("query").unwrap_or_default();
    let top_k = arguments.count("top_k").unwrap_or(10);
    let kind = match arguments.string("kind") {
        Some("type") => SearchKind::Type,
        _ => SearchKind::Function,
    };
    let filters = SearchFilters {
        kind,
        min_score: arguments.number("min_score").unwrap_or(0.0) as f32,
        max_complexity: arguments.count_u32("max_complexity"),
        exclude_tests: arguments.excludes_tests(),
    };
    let include_projects: Vec<PathBuf> = arguments
        .strings("include_projects")
        .unwrap_or_default()
        .into_iter()
        .map(|project| {
            server.resolve_confined_path(
                "include_projects",
                Path::new(project),
                Some(&server.root_path),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;

    // One search at a time updates an index.
    let mut engines = server.search_engines.lock();
    crate::mcp::stdio::progress("Checking search indexes");
    let mut projects = Projects::open(&server.root_path, &include_projects)?;
    let files = projects
        .file_filter(arguments.strings("files").as_deref())
        .map_err(|unknown| unknown_project_label(&unknown, projects.labels()))?;
    projects.update(&server.config, &mut |notice| {
        if let Notice::Update { work, .. } = &notice {
            crate::mcp::stdio::progress(&format!(
                "Updating search index ({} files to read, {} to remove)",
                work.changed, work.removed
            ));
        }
        if matches!(notice, Notice::InMemory { .. }) {
            eprintln!("{notice}");
        }
    })?;
    crate::mcp::stdio::progress("Ranking search results");
    let found = find(
        text,
        &filters,
        |file| files.accepts(file),
        |kind| engines.corpus(&projects, kind),
    )?;
    let not_analyzed = projects.not_analyzed(&files)?;
    drop(engines);

    let accepted = [
        found.results.len(),
        found.types.as_ref().map_or(0, |types| types.results.len()),
    ];
    let output = SearchOutput::new(text, &server.root_path, kind, found, top_k);
    let truncated = [("/results", &output.results), ("/types", &output.types)]
        .into_iter()
        .zip(accepted)
        .filter(|((_, rows), total)| rows.len() < *total)
        .map(|((path, rows), total)| Truncation {
            path: path.to_string(),
            total,
            returned: rows.len(),
        })
        .collect();
    let mut result = serde_json::to_value(&output)?;
    if !include_projects.is_empty() {
        add_project_fields(
            &mut result,
            &server.root_path,
            &include_projects,
            projects.labels(),
        );
    }
    Ok(ToolOutput::Data(ToolData {
        truncated,
        not_analyzed: Box::new(not_analyzed),
        ..ToolData::new(result)
    }))
}

/// Adds `project` and `project_file` to each result of a search in more than
/// one project.
///
/// A label is the name of a directory, with a number when two projects have
/// one name. Only the `include_projects` of the same call can change a label
/// back into a path. Thus the other tools cannot read the labelled `file`.
/// They can read these two fields: `project` is a valid `path`, and
/// `project_file` is a valid `file` in that `path`.
fn add_project_fields(
    result: &mut Value,
    root: &Path,
    include_projects: &[PathBuf],
    labels: &[String],
) {
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let paths: Vec<String> = std::iter::once(canonical_root.as_path())
        .chain(include_projects.iter().map(PathBuf::as_path))
        .map(|project| match project.strip_prefix(&canonical_root) {
            Ok(relative) if relative.as_os_str().is_empty() => ".".to_string(),
            Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
            Err(_) => project.to_string_lossy().into_owned(),
        })
        .collect();
    let mut lists = result.as_object_mut();
    for list in ["results", "types"] {
        let rows = lists
            .as_mut()
            .and_then(|lists| lists.get_mut(list)?.as_array_mut());
        for entry in rows.into_iter().flatten() {
            add_project(entry, &paths, labels);
        }
    }
}

fn add_project(entry: &mut Value, paths: &[String], labels: &[String]) {
    let Some(file) = entry["file"].as_str() else {
        return;
    };
    let project = file_label(file)
        .and_then(|label| labels.iter().position(|known| known == label))
        .map(|index| paths[index].clone());
    if let Some(project) = project {
        let project_file = file_in_project(file).to_string();
        entry["project"] = Value::String(project);
        entry["project_file"] = Value::String(project_file);
    }
}

fn unknown_project_label(unknown: &UnknownLabel, labels: &[String]) -> ToolError {
    let UnknownLabel { file, label } = unknown;
    ToolError::new(
        ErrorCode::InvalidArgument,
        format!("The label `{label}` in `files` is not the label of a project of this search."),
    )
    .with_param("files")
    .with_expected("a path, or a path with the `[label] ` of a project of this search")
    .with_received(&serde_json::json!(file))
    .with_suggestions(labels.iter().map(String::as_str))
    .with_next("Use a label from `suggestions`, or remove the label to search in each project.")
}
