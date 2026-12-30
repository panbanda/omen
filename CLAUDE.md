# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Build and Development Commands

```bash
# Setup git hooks (run once after clone)
lefthook install

# Format code
cargo fmt

# Run linter
cargo clippy --all-targets --all-features -- -D warnings

# Run all tests
cargo test

# Run tests with coverage
cargo llvm-cov --all-features --ignore-filename-regex 'main\.rs$'

# Build release binary
cargo build --release

# Run a single test
cargo test test_complexity_simple

# Run tests for a specific module
cargo test analyzers::complexity
```

## Architecture

Omen is a multi-language code analysis CLI built in Rust. It uses tree-sitter for parsing source code across 13 languages.

### Module Structure

```
src/
  cli/           - CLI entry point using clap
  config/        - Configuration loading and schema
  core/          - Core types and traits
  analyzers/     - Analysis implementations
    complexity.rs - Cyclomatic and cognitive complexity
    satd.rs       - Self-admitted technical debt
    deadcode.rs   - Unused code detection
    churn.rs      - Git history file churn
    duplicates.rs - Code clone detection (exact shingle Jaccard, prefix filter)
    defect.rs     - Defect probability (PMAT)
    changes.rs    - JIT commit-level risk
    tdg.rs        - Technical Debt Gradient
    graph.rs      - Dependency graph (nodes, edges, cycles, PageRank)
    hotspot.rs    - High churn + complexity
    temporal.rs   - Temporal coupling
    ownership.rs  - Code ownership and bus factor
    cohesion.rs   - CK metrics (WMC, CBO, RFC, LCOM4, DIT, NOC)
    repomap.rs    - PageRank-ranked symbols
    outline.rs    - File and symbol outlines
    impact.rs     - Symbol blast-radius analysis
    smells.rs     - Architectural smells (Tarjan SCC)
    security.rs   - Sinks, entry points, and paths (report, SARIF, Mermaid)
    flags.rs      - Feature flag detection
    weak_tests/   - Tests that cannot fail on a wrong result (index call graph, whitelists of syntax)
    mutation/    - Mutation testing (21 operators, parallel execution)
  benchmark/     - Paired quality benchmark comparing two omen binaries
  eval/          - Fail-closed scoring of paired coding-agent outcome records
  semantic/      - TF-IDF indexing, search, cache, and multi-repo support
  changeset/     - Changed symbols and calls between two commits or a commit and the working tree, pull-request comment
  test_coverage/ - Readers of coverage reports (LCOV, LLVM-cov, Istanbul, coverage.py, Go), without the mutation feature
  context.rs     - Agent-oriented repository context
  symbol.rs      - Symbol lookup and relationship reports
  git/           - Git operations (log, blame, diff)
  parser/        - Tree-sitter wrapper
  mcp/           - MCP server for LLM integration
  output/        - Output formatting (JSON/Markdown/text)
  report/        - minijinja report rendering and embedded HTML template
  score/         - Repository health scoring
```

### Key Patterns

**Analyzer pattern**: Each analyzer module follows the same structure:
1. Public `analyze()` function taking path and options
2. Returns a result struct with analysis data
3. Implements `Serialize` for JSON output
4. Uses rayon for parallel file processing

**Multi-language parsing**: `parser/mod.rs` contains `Language` enum and `Parser` struct. Add new language support by:
1. Adding variant to `Language` enum
2. Implementing tree-sitter grammar in `parser()`
3. Adding node types in extraction functions

**Concurrent file processing**: Uses rayon's parallel iterators:
```rust
files.par_iter()
    .filter_map(|path| analyze_file(path).ok())
    .collect()
```

**Configuration**: Automatic discovery loads TOML from `omen.toml` and `.omen/omen.toml`. An explicit `--config` path supports TOML only. Environment variables with the `OMEN_` prefix override file values. Config types use `#[serde(deny_unknown_fields)]`, so unknown keys are errors. See `omen.example.toml` for a representative configuration.

**MCP server**: The `mcp/` module is a JSON-RPC server that gives each analyzer to an LLM as a tool. A tool name is the bare analyzer name, without a prefix. One `ToolSpec` in `src/mcp/tools/` describes each tool: its name, description, parameters, pagination target, and handler. The server makes the `tools/list` schema, the validation of arguments, and `McpServer::tool_names()` from these specifications. The manifest reads `tool_names()`. To add or change a tool or a parameter, change its `ToolSpec` only. The `stubs` and `diff` tools are read-only and do not have the `--gate` option of the CLI.

**`--since` flag**: `score trend --since` defaults to `"all"`; `report generate --since` defaults to `"1y"`. The value `"all"` is handled by `is_since_all()` in `src/git/log.rs`, which causes `parse_since_to_days()` to return `None` (no time limit). Duration values like `3m`, `6m`, and `1y` still work.

### CLI Commands

Top-level commands (flat structure):
- `complexity` - Cyclomatic and cognitive complexity (`--coverage FILE` adds `executable_lines` and `covered_lines`)
- `satd` - Self-admitted technical debt
- `stubs` - Incomplete/placeholder implementations (`--gate off|warn|error`, `--gate-severity low|medium|high`)
- `weak-tests` - Tests that cannot fail on a wrong result (`--gate off|warn|error`, `--gate-kind no_assertion|tautology|conditional_skip|disabled`)
- `deadcode` - Unused code detection
- `churn` - Git history file churn
- `clones` - Code clone detection
- `defect` - Defect probability prediction
- `changes` - Commit-level change risk (JIT)
- `diff` - Branch diff risk analysis. With `-f json` and in the MCP tool it adds the change set: `--top` and `--offset` page `symbols`, and `--max-callers` (default 20, 0 = no limit) limits the direct callers of each symbol. With `-f markdown` it writes the pull-request comment: it starts with `<!-- omen:diff -->`, and `--max-bytes` (default 60000, 0 = no limit) and `--max-nodes` (default 30) limit it. `--worktree` makes the working tree the head. `--gate off|warn|error` counts only the problems that the change adds, and `--gate-kind complexity|stubs|satd|security` selects the kinds. `--coverage FILE` gives the changed lines that no test ran. `report generate --ref REF` adds the "Changes since" view to the HTML report.
- `tdg` - Technical Debt Gradient. `critical_defects` lists the line, the kind, and the text of each defect, and `total_reason` says why a score is 0. The MCP parameter `max_defects` (default 10, 0 = no limit) limits the list of each file.
- `graph` - Dependency graph
- `hotspot` - High churn + complexity files
- `temporal` - Temporal coupling. Each pair has `dependency` (`import`, `call`, `module`, `none`, or `unknown`) from the shared index (`src/analyzers/temporal/dependency.rs`). `--hidden-only` lists only the pairs with `none` and without a test file.
- `ownership` - Code ownership and bus factor
- `cohesion` - CK object-oriented metrics
- `repomap` - PageRank-ranked symbol map
- `smells` - Architectural smell detection
- `flags` - Feature flag detection
- `mutation` - Mutation testing (21 operators across 5 languages)
- `score` - Repository health score
- `all` - Run all analyzers
- `context` - Deep context for LLMs
- `outline` - Token-cheap file map: imports, classes, top-level functions
- `impact` - Blast-radius analysis for a symbol (transitive callers/callees)
- `symbol` - One-call symbol report: source, location, callers/callees, complexity
- `security` - Sinks, entry points, and the paths between them (`sinks`, `surface`, `paths`; `--gate off|warn|error` on new sinks; `-f sarif`; `-f mermaid` for `paths`)
- `eval` - Score registered, paired coding-agent outcome records (exits 2 on a failed gate)
- `benchmark` - Paired quality benchmark over a fixed corpus; `--enforce` exits 2 on regression
- `report` - HTML health reports
- `search` - Semantic symbol search (`index` and `query`). `query` first updates the index in `.omen/search.db`, as the MCP tool does; when it cannot write the file, it makes the index in memory and writes a warning on stderr. `INDEX_VERSION` in `src/semantic/cache.rs` goes up when the tables or the documents change, and omen then builds the index again. `search index --force` replaces the rows in one transaction; do not delete the file, because a different process can have it open. `--kind function|type` (MCP: `kind`) selects the list, and `results` never mixes the two. Only when no function has a full word of the query, the search compares the parts of the identifiers (`match: identifier_parts`) and gives the types that agree in `types`. `search::find` has this rule for the CLI, MCP, and the retrieval gate.
- `mcp` - Start MCP server

**Global options**: `-p/--path`, `-f/--format`, `-c/--config`, `-v/--verbose`, `-j/--jobs`, `--compact`, `--ref`, and `--shallow` are clap global flags. Put them before or after the subcommand. `-p` is always the repository path. The `complexity`, `score`, `stubs`, `weak-tests`, `mutation`, `security`, and `diff` commands take `--gate off|warn|error`; if the flag is absent, the `gate` key in the table of the command gives the mode. A gated command writes its report to stdout first and the gate result to stderr. A gate that read no file although its scope has source code that omen cannot read fails. The filters do not change the gate of `security`, which compares the branch with its base. `--output` is the file that receives the report on `report render`, `eval`, and `mutation`. With `--compact`, with `-f json` it emits minified single-line JSON and is ignored for other formats.

**Pagination flags** (most analyzers): `--top N` (limit to N results), `--offset N` (skip first N results). Combine for pagination. Each list that these flags cut is in rank order, with the row of the most risk first. `complexity --top N` gives the N most complex functions and only their files. See `docs/LISTS_AND_WINDOWS.md`.

**File filters**: `--changed-since`, `--glob`, and `--exclude` make a `Selection`. `AnalysisContext::run` applies it. An analyzer that reads each file alone gets only the selected files. An analyzer whose result for a file depends on other files implements `Analyzer::row_filter`: it reads all files, and the filter then selects its rows and computes its summary again. An analyzer that uses the result of a different one calls `analyze`, thus it has all rows. An MCP `path` that is a file is a `Selection` also. See `docs/LISTS_AND_WINDOWS.md`.

**Files that omen does not analyze**: `FileSet` keeps the files of the languages in the table `UNSUPPORTED` (`src/core/language.rs`). An analyzer that parses a file calls `AnalysisContext::note_tree`, and the index records its own trees. `AnalysisContext::not_analyzed` gives the block `not_analyzed`, which is absent when it is empty. Do not parse a file again for it.

**Test code**: `src/index/test_code.rs` has the one rule that tells if a definition is test code. It uses the syntax and the path of the file. Each consumer reads `Symbol::test_role` or `FileSymbols::is_test_at`. Do not add a second rule to an analyzer. Each row of a list of files or of symbols has `is_test`, and `--exclude-tests` (MCP: `exclude_tests`) removes the test rows and adds `tests_excluded`. See `docs/TEST_CODE.md`.

**Test cases**: `src/index/test_cases.rs` gives the tests of a file (`FileSymbols::test_cases`): the name or the titles, the range, the body, and the form that disables the test. `diff` counts the disabled test callers apart and lists the tests that a branch removes or disables. `weak-tests` has three answers: the test can fail, the test checks nothing, and not known. Only the second is a finding. Its tables in `src/analyzers/weak_tests/syntax.rs` list what omen knows; a construct that is not in a table is "not known". See `docs/WEAK_TESTS.md`.

**History windows**: `churn`, `hotspot`, `defect`, `temporal`, and `changes` take `--since`. Each gives the same `churn_window` block: `days`, `anchor_date`, `commits_matched`, `history_complete`, `history_note` for a shallow clone, and `next_since` for an empty result. `changes` does not accept `--since all`. When `-p` is a directory of a repository, each history analyzer reads the commits that change that directory, with paths relative to it. `diff` in each format, its change set and security block, the MCP tool `diff`, and `report generate --ref` are also for that directory only: no code reads the root of the repository in its place, and a file that moves into or out of the directory is added or removed. A commit time that is out of the range of `jiff` has no date (`git::commit_date`): the date is absent, and it is never the time of the run. The history of a file includes its history before a rename, and the author names come from the `.mailmap`.

**Symbol lookup**: `symbol` and `impact`, and the MCP tools `get_symbol`, `impact`, and `task_context`, select one definition. The name is a bare name, `file:name`, or a symbol key. `--start-line` (MCP `start_line`) selects the definition that starts on that line. A name that agrees with more than one definition gives the `ambiguous` error with each choice. The commands do not select the first choice, and `impact` does not merge the definitions. A C prototype or a C++ member declaration without a body is not a second definition: the commands select the one definition and list the declarations in `declarations`. A declaration is a part of the function also when a file, a key, or a start line selects the definition; a `static` function and a declaration in a different file are different functions. An unknown name gives `not_found` with near names. A start line that no definition of the name has gives `not_found` with `param` `start_line`. The CLI writes the error object to stdout and exits with 1. Each CLI choice has a `command`, and each MCP choice has `arguments`, that select only that definition. The `command` keeps the program path and the other arguments, removes the user information of a URL, and is absent when an argument is not UTF-8. An MCP client sends the same call again with the `arguments` of the choice in place of the arguments with the same names.

**Special safety flags**: `deadcode --cargo-check` executes `cargo check`, including build scripts, and is for trusted repositories only. Mutation testing refuses dirty working trees unless `mutation --allow-dirty` is supplied. It does not write to the checkout: each worker of `--jobs` (default 1) has a copy in the temporary directory, and the build command and the test command must pass there before the first mutant. MCP transport is stdio-only; `mcp --allow-external-paths` permits tool paths outside the configured repository root.

**MCP tool list**: `context`, `outline`, `complexity`, `satd`, `deadcode`, `stubs`, `weak_tests`, `churn`, `clones`, `defect`, `changes`, `diff`, `tdg`, `graph`, `hotspot`, `temporal`, `ownership`, `cohesion`, `repomap`, `smells`, `flags`, `score`, `search`, `get_symbol`, `task_context`, `impact`, `security`. A test compares this line with `McpServer::tool_names()`.

**MCP contract** (see `docs/MCP_CONTEXT.md`):

- Validation: the server validates each call against the tool specification. Each input schema has `additionalProperties: false`. A missing, invalid, or unknown argument is an error (`missing_argument`, `invalid_argument`, `unknown_argument`). The server does not replace an incorrect value with a default. One call reports all its problems.
- Errors: a JSON-RPC error object is only for a protocol fault (parse error, unknown method, unknown tool). Each other failure is a tool result with `isError: true` and `{"error": {"code", "message", "param", "expected", "received", "suggestions", "next"}}`. The other codes are `not_found`, `ambiguous`, `path_outside_root`, `git_unavailable`, and `internal`.
- Envelope: each tool gives `tool`, `total_items`, `returned`, `offset`, `has_more`, `next_offset`, `truncated`, and `result`. Each tool has `limit` (default 50) and `offset`, but not `task_context`, which has a byte budget. The JSON is compact.
- Transport: `src/mcp/stdio.rs` reads stdin on one thread and runs one tool call at a time on a different thread. Thus `ping` gets its answer during a call, `notifications/cancelled` stops the wait for a call, and the server exits during a call when the client goes away. Stdout holds only JSON-RPC messages; logs go to stderr.

**SARIF** (`src/output/sarif.rs`): a result is a finding, not each row with a file. `FINDING_LISTS` has the lists that hold findings, each with its rule id, for example `omen.satd` with the key `category` for `omen.satd.<category>`. To give the findings of a new analyzer, add one entry there and one case to the test `each_kind_of_finding_has_its_rule`. The report has only the rules that occur. `rule()` makes the rule object, and `omen security` uses it too.

### Report System

`omen report generate` runs the report analyzers and writes JSON data. The reporting plugin can then invoke analyst agents for narratives before `omen report render` renders the HTML with minijinja.

Key files:
- `src/report/render.rs` -- loads JSON data files + optional insight JSON files, renders HTML
- `src/report/types.rs` -- all Rust types for report data and insights (must match agent output schemas)
- `src/report/template.html` -- minijinja (Jinja2 syntax) HTML template
- `assets/report/input.css` -- Tailwind v4 + shadcn design-token source for the report stylesheet
- `src/report/report.css` -- stylesheet compiled from `assets/report/input.css`, embedded into the template as `ReportCss`
- `plugins/reporting/commands/generate-report.md` -- orchestration command (runs analyzers, spawns agents)
- `plugins/reporting/agents/` -- the analyst agents, one for each section, that produce `{section_insight: string}` JSON

`report validate` and `report render` give an error for a data file or an insight file that the report cannot read. A file with `{"error": ...}` is not an error: the report has no section for it. `report render --insights DIR` reads the insight files from a different directory. `report serve` renders the data directory for each request.

When adding a new report section: add the insight type to `types.rs`, add a field to `RenderData`, add loading logic in `render.rs`, add the template section in `template.html`, and create an analyst agent.

The report stylesheet is compiled offline from `assets/report/input.css` to `src/report/report.css` (see `assets/report/README.md`; run `bun run build` after editing `input.css`), and both `report.css` and `template.html` are embedded with `include_str!`. The report is a single self-contained HTML file, and ordinary `cargo build` and `cargo install` do not require a JavaScript toolchain.

### Plugin Structure

```
plugins/
  development/
    skills/       - Claude Code skills (workflows using CLI commands)
  reporting/
    agents/       - LLM analyst agents for report insights
    commands/     - Orchestration commands (e.g., generate-report)
```

Skills use CLI commands (`omen -f json <analyzer>`) not MCP tools. Each skill has a `SKILL.md` with a YAML frontmatter block (`name`, `description`) and a workflow section.

## Development Workflow

**Always use Test-Driven Development (TDD):**

1. RED: Write a failing test first
2. Verify the test fails for the expected reason
3. GREEN: Write minimal code to pass the test
4. Verify all tests pass
5. REFACTOR: Clean up while keeping tests green

No production code without a failing test first.

### Test Organization

Tests are co-located with source files using `#[cfg(test)]` modules:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_feature() {
        // ...
    }
}
```

Integration tests live in `tests/` directory.

### Coverage Requirements

- Minimum 80% line coverage enforced by CI
- Run `cargo llvm-cov` to check coverage locally
- Coverage report excludes `main.rs`

### Pull Request Requirements

**Performance PRs**: When submitting a PR that claims performance improvements, include before/after benchmarks in the PR description. Run the old version and new version on a representative dataset and document the timing difference.

## Accuracy Requirements

Omen is a code analysis tool where accuracy is paramount. When making changes:

- **No sampling or approximation**: Analyze all requested data points. Do not skip, sample, or approximate to improve performance.
- **No guessing**: Use actual data from git history and file analysis. Do not estimate or infer values.
- **Deterministic results**: The same input must always produce the same output.
- **Performance through parallelization**: Improve speed by doing work in parallel, not by doing less work.

## Supported Languages

Go, Rust, Python, TypeScript, JavaScript, TSX/JSX, Java, C, C++, C#, Ruby, PHP, Bash

The path does not give the language of a `.h` file. `src/parser/header.rs` selects C or C++ from the content, and the key `h` of the `[languages]` table replaces the rule. After a parse, read `ParseResult::language` and not `Language::detect`.

### Multi-language requirements

Any analyzer feature that operates on source code must be implemented and tested for all supported languages where the feature applies. This includes:

- **TDG critical defect detection**: Each language defines its own dangerous patterns detected via tree-sitter AST (not string matching). Tests must cover both detection of real calls and rejection of false positives in string literals/comments.
- **Complexity analysis**: Decision-point node types must be defined per language in `parser/queries.rs`. `docs/COMPLEXITY.md` gives the rules.
- **Dead code detection**: Language-specific entry points, visibility rules, and export conventions must be handled.
- **Cohesion (CK metrics)**: Class-equivalent constructs must be defined per language (e.g. Rust struct+impl, Go struct+methods).

When adding a new language feature, write tests for every supported language before implementing.
