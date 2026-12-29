//! Each `omen` command in the GitHub Action, in the README, and in the plugins
//! must agree with the command-line definition. The lists of the README must
//! agree with the commands and with the MCP tools.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use clap::{CommandFactory, Parser};
use omen::cli::Cli;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The words of the first command of a shell line. The operators `|`, `>`,
/// `&&`, and `\` end the command.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for character in line.chars() {
        match (quote, character) {
            (Some(open), _) if character == open => quote = None,
            (Some(_), _) => word.push(character),
            (None, '"' | '\'') => quote = Some(character),
            (None, '|' | '>' | '&' | '\\') => break,
            (None, ' ') => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            (None, _) => word.push(character),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// The error of the command line, or `None` when the command line is correct.
fn usage_error(line: &str) -> Option<String> {
    use clap::error::ErrorKind;
    let error = Cli::try_parse_from(words(line)).err()?;
    let is_information = matches!(
        error.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
    );
    (!is_information).then(|| format!("`{line}`: {error}"))
}

/// The `omen` command lines in the code blocks of a Markdown text. A line with
/// a placeholder is not a command line.
fn commands_of_code_blocks(text: &str) -> Vec<String> {
    const IMAGE: &str = "ghcr.io/panbanda/omen:latest -p";
    let mut in_block = false;
    let mut commands = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with("```") {
            in_block = !in_block;
            continue;
        }
        let has_placeholder = ["<", "{{", "${"].iter().any(|text| line.contains(text));
        if !in_block || has_placeholder {
            continue;
        }
        if line.starts_with("omen ") {
            commands.push(line.to_string());
        } else if let Some((_, arguments)) = line.split_once(IMAGE) {
            commands.push(format!("omen -p{arguments}"));
        }
    }
    commands
}

fn markdown_files(directory: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            markdown_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "md") {
            files.push(path);
        }
    }
}

#[test]
fn the_words_of_a_command_stop_at_a_shell_operator() {
    assert_eq!(
        words("omen search query \"a > b\" --top 2 | jq '.x'"),
        ["omen", "search", "query", "a > b", "--top", "2"]
    );
    assert!(usage_error("omen complexity --sort cyclomatic").is_some());
    assert!(usage_error("omen complexity --help").is_none());
}

#[test]
fn each_command_that_the_action_recommends_is_correct() {
    let text = read(&root().join("action.yml"));
    let commands: Vec<&str> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("command: '"))
        .filter_map(|line| line.strip_suffix("',"))
        .flat_map(|line| line.split(" && "))
        .collect();
    assert!(commands.len() >= 7, "{commands:?}");

    let errors: Vec<String> = commands
        .iter()
        .filter_map(|line| usage_error(line))
        .collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn each_command_in_the_readme_and_the_plugins_is_correct() {
    let mut files = vec![root().join("README.md")];
    markdown_files(&root().join("plugins"), &mut files);
    files.sort();

    let mut count = 0;
    let mut errors = Vec::new();
    for file in &files {
        for command in commands_of_code_blocks(&read(file)) {
            count += 1;
            errors
                .extend(usage_error(&command).map(|error| format!("{}: {error}", file.display())));
        }
    }

    assert!(count >= 80, "only {count} commands");
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

/// The names between backticks in a text.
fn names(text: &str) -> BTreeSet<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect()
}

#[test]
fn the_command_list_of_the_readme_has_each_command() {
    let readme = read(&root().join("README.md"));
    let line = readme
        .lines()
        .find_map(|line| line.strip_prefix("The top-level commands are "))
        .expect("the line `The top-level commands are` in README.md");
    let (list, _) = line.split_once(". Run ").expect("the end of the list");

    let expected: BTreeSet<String> = Cli::command()
        .get_subcommands()
        .filter(|command| !command.is_hide_set())
        .map(|command| command.get_name().to_string())
        .collect();
    assert_eq!(names(list), expected);
}

#[test]
fn the_tool_list_of_the_readme_has_each_mcp_tool() {
    let readme = read(&root().join("README.md"));
    let (_, list) = readme
        .split_once("**Available tools:**")
        .expect("the line `**Available tools:**` in README.md");
    let documented: BTreeSet<String> = list
        .lines()
        .skip_while(|line| line.is_empty())
        .take_while(|line| line.starts_with("- `"))
        .flat_map(|line| names(line).into_iter().take(1))
        .collect();

    let expected: BTreeSet<String> = omen::mcp::McpServer::tool_names()
        .iter()
        .map(|name| name.to_string())
        .collect();
    assert_eq!(documented, expected);
}

/// The release job changes the line of the action version only when the line
/// has the annotation or is in an annotated block.
#[test]
fn the_action_version_of_the_readme_is_the_version_of_the_release() {
    let version = env!("CARGO_PKG_VERSION");
    let readme = read(&root().join("README.md"));

    let mut in_block = false;
    let mut count = 0;
    for line in readme.lines() {
        in_block |= line.contains("x-release-please-start-version");
        if line.contains("omen-v") {
            count += 1;
            assert!(line.contains(&format!("omen-v{version}")), "{line}");
            assert!(
                in_block || line.contains("x-release-please-version"),
                "{line}"
            );
        }
        in_block &= !line.contains("x-release-please-end");
    }
    assert_eq!(count, 2);

    let config: serde_json::Value =
        serde_json::from_str(&read(&root().join("release-please-config.json"))).unwrap();
    assert_eq!(
        config["packages"]["."]["extra-files"][0],
        serde_json::json!({"type": "generic", "path": "README.md"})
    );
}

#[test]
fn the_homebrew_formula_has_the_license_of_the_package() {
    let workflow = read(&root().join(".github/workflows/release.yml"));
    let expected = format!("license \"{}\"", env!("CARGO_PKG_LICENSE"));
    assert!(workflow.contains(&expected), "{expected}");
}
