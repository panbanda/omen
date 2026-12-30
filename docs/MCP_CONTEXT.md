# MCP context and identity contract

## Progressive discovery

1. Call `context` once for repository orientation. Cache only for the same repository revision.
2. Use `repomap` for ranked symbol/location discovery, or `impact` for candidate graph traversal.
3. Call `get_symbol` with `include_source: false` to inspect relationships and resolution evidence.
4. Get the source only for the selected definition. Send the `arguments` of one suggestion of an `ambiguous` error.

When a name agrees with more than one definition, `get_symbol`, `impact`, and
`task_context` give an error with the code `ambiguous`. They do not select a
definition, and `impact` does not merge the definitions. `error.suggestions`
holds one object for each choice, with these keys:

- `name`: the key of the definition. As a name, it selects only this definition.
- `kind`, `container`, `file`, `start_line`, and `signature`.
- `arguments`: the arguments that select this choice in the same tool. Send
  the same call again, and use these arguments in place of the arguments with
  the same names. Keep the other arguments, such as `path`.

A callable declaration without a body, such as a C prototype or a C++ member
declaration, and one definition with the same name and container are one
function. The tools select the definition. `get_symbol` and `impact` give the
declarations in `declarations`. `task_context` does not give them, but its
callers include the callers of each declaration. A declaration is a part of the
function also when the name has a file, a key, or a start line that excludes the
declaration. A `static` C or C++ function and a declaration in a different file
are different functions. Two definitions, or two declarations without a
definition, give the `ambiguous` error.

`start_line` is an integer from 1 to 4294967295. It must be
equal to the line on which the definition starts. When the name agrees with a
definition but no definition starts on that line, the tool gives an error with
the code `not_found` and the `param` `start_line`. Its suggestions are the
definitions of the name, and their `arguments` have the correct `start_line`.
When the name agrees with no definition and the call has a `start_line`, `next`
tells the client to also correct or remove `start_line`. When two
definitions start on that line, the tool gives the `ambiguous` error again. The
file and the line identify a definition in the current checkout, not after an
edit.

The CLI commands `symbol` and `impact` obey the same rules. They write the same
error object to stdout and exit with the status 1. Each choice has a `command`
in place of `arguments`. The `command` is the command line with the key in place
of the name, with shell quotes. It keeps the program path and the other
arguments. It does not keep the user information of a URL, such as a token in
`https://user:token@host/owner/repo`. A key that starts with `-` comes after
`--`. For a start line that no definition has, the `command` has no
`--start-line`. When an argument is not UTF-8, the choices have no `command`.
In Markdown, each command is in a code block. `--start-line` is the flag for
`start_line`.

## Arguments, errors, and the envelope

One `ToolSpec` in `src/mcp/tools/` is the source of each tool. The schema in
`tools/list`, the validation of arguments, and the list of tool names come from
these specifications.

### Arguments

The server validates the arguments of each call before it runs the tool. Each
input schema has `additionalProperties: false`. The server does not replace an
incorrect value with a default. One call reports all its problems.

The schema shows each bound that the validation applies. A number with a zero
fraction, such as `30.0`, is a valid integer. The schema shows a `default` only
when the value is the same for each server. When a default comes from the
configuration, the description of the parameter names the configuration key.

### The same answer as the CLI

A tool and its CLI command give the same data for the same repository and the
same options. An argument that is absent takes the value that the command
takes: the value in the configuration, or the built-in default.

| Tool | Parameter | Value when the argument is absent |
|---|---|---|
| `churn` | `since` | `churn.since` (built-in default `6m`) |
| `clones` | `min_tokens` | `duplicates.min_tokens` (50) |
| `clones` | `similarity` | `duplicates.min_similarity` (0.9) |
| `clones` | `include_tests` | `false`; `exclude_tests` then applies |
| `defect` | `since` | `defect.since` (30d) |
| `changes` | `since` | `changes.since` (30d). The value `all` is an `invalid_argument` error. |
| `hotspot` | `since` | `hotspot.since` (90d) |
| `temporal` | `since` | `30d` |
| `temporal` | `hidden_only` | `false` |
| `tdg` | `max_defects` | 10. The CLI has no limit. The value 0 removes the limit. |
| each tool with `exclude_tests` | `exclude_tests` | `false` |
| `flags` | `provider` | `feature_flags.providers` |
| `flags` | `stale_days` | `feature_flags.stale_days` (90) |

`satd` reads `satd.markers`. It has no parameter for this value.

`docs/LISTS_AND_WINDOWS.md` gives the default window of each history tool,
the `churn_window` block that each of them gives, and the order of each list.

`tests/parity.rs` compares each tool with its command on a fixture repository,
with and without a configuration file. Its tables list each permitted
difference, each parameter with its flag, and each parameter or flag that only
one side has. These differences are permitted:

- `generated_at`, because the two sides run at different times.
- `repository_root` of `churn`: the server makes the path canonical.
- The default page: `limit` has the default 50, and most commands have no
  default for `--top`.

| Code | Cause |
|---|---|
| `missing_argument` | A required argument is absent. |
| `invalid_argument` | A value has the wrong type, is out of its bounds, or is not in its enum. A `null` value is also invalid. |
| `unknown_argument` | The tool has no argument with that name. `suggestions` holds the nearest valid names. |

### Errors

A JSON-RPC error object is only for a protocol fault:

- A request that is not valid JSON (`-32700`).
- An unknown method (`-32601`).
- An unknown tool, or a `tools/call` request without a tool name (`-32602`).

Each other failure is a tool result with `isError: true`. The text of the
result and its `structuredContent` hold the same JSON:

```json
{
  "error": {
    "code": "invalid_argument",
    "message": "The value of `direction` is not correct.",
    "param": "direction",
    "expected": "one of: callers, callees, both",
    "received": "caller",
    "suggestions": ["callers", "callees"],
    "next": "Send the call again with a correct value for `direction`."
  }
}
```

Each key of `error` is always present. A key without a value is `null`, and
`suggestions` without a value is an empty array. When one call has more than
one problem, `errors` holds all of them and `error` is the first.

The other codes are:

| Code | Cause |
|---|---|
| `not_found` | A path does not exist, or no definition agrees with a symbol name. For a symbol, `suggestions` holds near names. |
| `ambiguous` | A symbol name agrees with more than one definition. `suggestions` holds the choices. |
| `path_outside_root` | A path is not in the MCP root. Start the server with `--allow-external-paths` to permit such a path. |
| `git_unavailable` | The tool needs git data that git cannot give. |
| `internal` | All other failures of the server or of an analyzer. |

### Envelope

Each tool gives its result in the same envelope:

| Key | Value |
|---|---|
| `tool` | The tool name. |
| `total_items` | The size of the primary list before `limit` and `offset`, and after the cuts of the tool. `null` when the result has no list. |
| `returned` | The number of items in the primary list of this result. |
| `offset` | The offset that the call gave. |
| `has_more` | `true` when a next page exists. |
| `next_offset` | The `offset` of the next page, or `null` when `has_more` is `false`. |
| `truncated` | One `{path, total, returned}` object for each list in `result` that does not hold all its items. |
| `hints` | A list of `{tool, arguments, reason}` objects. Each one is a call that the data of this result suggests. The list is empty when no hint applies. |
| `index` | `{fingerprint, sources}` for a tool that reads the shared index, and `null` for the other tools. |
| `result` | The data of the tool. |
| `git_skipped_reason` | Present only when an analyzer ran without git data. |
| `not_analyzed` | Present only when the scope has source files that the tool did not read, or that have a syntax error. See `docs/LISTS_AND_WINDOWS.md`. |

`path` in `truncated` is a JSON pointer from `result`. The segment `*` means
each element of an array, such as `/files/*/functions`.

A hint comes only from the data of the result. When `has_more` is `true`, the
first kind of hint repeats the call with `offset` set to `next_offset`. The
tools `get_symbol` and `impact` give a hint for `impact` and `get_symbol`
when the result has symbols to follow. The hint keeps the `path` and the
`min_basis` of the call. A history tool gives a hint when its
list is empty and a wider window exists: the same call with `since` set to
`churn_window.next_since`. `reason` states the fact that causes
the hint. A hint is not an instruction, and an agent can ignore it.

`fingerprint` is a blake3 hash of the relative names and the contents of the
source files and the manifest files that the index read. It does not depend on
the modification time. The server keeps the last index in memory and reuses it
while the fingerprint is the same. `sources` is the number of source files.

`truncated` also shows the data that a tool cut before the pagination:

- `task_context`: each list that `max_bytes` cut, and `/syntax_facts` with the
  total 1 when the budget removed that object.
- `get_symbol`: `/source`, in lines, when `max_source_lines` cut the source.
- `context`: each list that `max_tokens` cut.
- `search`: `/results` and `/types` when `top_k` cut the rows that the filters
  accepted.
- `diff`: `/symbols/*/direct_callers` when `max_callers` cut the callers of a
  symbol on this page.

One rule applies to each tool. `total_items` is the size of the primary list
before `limit` and `offset`, and after the cuts of the tool. Each cut of a tool
has an entry in `truncated` with the total before the cut.

These limits do not appear in `truncated`, because the server does not know
the total without them: `max_symbols` and `max_risks` of `context`,
`max_symbols` of `repomap`, and `depth` of `impact` and `task_context`.

### The change set of `diff`

`diff` is for the directory of `path`, or for the root of the server without
`path`. When that directory is a part of a repository, the result has only the
commits, the files, the symbols, the callers, and the sinks in the directory.
The paths and the keys are relative to it, thus the other tools accept them
with the same `path`. A file that moves into the directory is `added`, and a
file that moves out of it is `removed`. The command `omen diff -p <directory>`
has the same scope.

The tool `diff` and the command `omen diff -f json` give the risk of the branch
and its change set. The risk keys, such as `score`, `level`, and `factors`, are
the keys that the tool gave before. The change set adds these keys:

| Key | Value |
|---|---|
| `head` | The short hash of `HEAD`. `merge_base` is the base. |
| `worktree` | `true` when the call has `worktree: true`. Absent in each other call. |
| `summary` | The counts of the full change set: the files, the lines, the added, removed, and changed symbols, the callers affected, the cyclomatic complexity before and after, the new stubs, the new debt comments, the new or grown functions above a complexity limit (`new_complexity`), and the hotspots touched. With `coverage`, also `executable_changed_lines` and `uncovered_changed_lines`. |
| `symbols` | The primary list. Each entry is one symbol that the branch added, removed, or changed. |
| `files` | Each changed file with its lines, its changed symbols, its maximum cyclomatic complexity, its hotspot severity, and its owners. |
| `new_findings` | Each stub and each debt comment that the head has and the base does not have, and each function that is new above a limit of `[complexity]` or that is above a limit and grew. `kind` is `stub`, `satd`, or `complexity`. A problem of a function or a file that only moved is not new. |
| `coverage` | The changed files that the coverage report does not measure as they are now. Absent without the parameter `coverage`. |
| `test_changes` | Each test that the branch removes or disables, with `name`, `file`, `line`, `change` (`removed` or `disabled`), and `form`, the part of the source that disables the test. A test without a symbol has its titles as its name. |
| `notes` | The limits of this change set that the reader must know. |
| `security` | The sinks, the entry points, and the paths that the branch adds or removes, and the changed symbols on a path. |

One entry of `symbols` has `key`, `name`, `kind`, `file`, `line`, `state`,
`is_test`, `signature_before`, `signature_after`, `complexity_before`,
`complexity_after`, `direct_callers`, `direct_caller_count`,
`test_caller_count`, `disabled_test_caller_count`, `direct_callers_omitted`,
`transitive_callers`, and `weakest_basis`. `state` is `added`, `removed`, or
`changed`. Each caller has `key`, `file`, `line`, and `is_test`. A caller that
is a test that the source disables has `test_disabled: true`:
`test_caller_count` counts it, and `disabled_test_caller_count` gives the
number of these callers. Give a `key` to `get_symbol` or `impact`. A test of
JavaScript, TypeScript, or RSpec is a callback without a symbol. Its key is
the file, `#`, and its titles, and `get_symbol` does not accept it.
An added function that moved has `moved_from`, the key of the removed one.

The order of `symbols` puts the entries with the most effect first:

1. A symbol that is not test code comes before a symbol that is test code.
2. A changed or removed symbol comes before an added symbol.
3. A symbol with more transitive callers comes first.
4. The key decides between two symbols that are equal in the other rules.

The Markdown comment of `omen diff -f markdown` uses the same order. A symbol
is test code by the rule of `docs/TEST_CODE.md`. The same rule gives `is_test`
of a caller.

`limit` and `offset` page `symbols`. `summary` is always the count of the full
change set. `max_callers` (default 20) is the maximum number of
`direct_callers` of one symbol. The callers that are not test code come first.
`direct_caller_count`, `test_caller_count`, and `disabled_test_caller_count`
are always complete, and
`direct_callers_omitted` is the number of callers that the cap removed. The
value 0 removes the cap. The lists `files`, `new_findings`, and the lists in
`security` have no cap.

With `worktree: true`, the head is the files on disk: the staged changes, the
other changes, and the files that git does not track and does not ignore. Use it
to check an edit before the commit. The tool does not have the gate of the
command: `new_findings` and `security.sinks_added` have what the gate counts.

`coverage` is the path of the report of a test run: LCOV, LLVM-cov JSON,
Istanbul JSON, coverage.py JSON, or a Go cover profile. The path is relative to
the root of the server. The tool does not run the tests. Each symbol then has
`executable_changed_lines` and `uncovered_lines`. A symbol of a file in
`coverage.not_in_report` or in `coverage.out_of_date` does not have them, because
the report does not measure the file. A file in `coverage.newer_than_report`
changed after the report, thus its numbers can be wrong. A file that is not a
coverage report of the repository gives the error `invalid_argument`.
`complexity` has the same parameter, and each function then has
`executable_lines` and `covered_lines`. See `docs/COMPLEXITY.md`.

The result does not have the call graph of the Markdown comment. Call `impact`
with a key for the callers of one symbol. When the branch has no changes,
`symbols` and `files` are empty and the counts are 0.

Before this change, `limit` and `offset` of `diff` applied to
`recommendations`, and `total_items` was the number of recommendations.
`recommendations` now always has all its items.

The search tools apply `min_score`, `files`, `max_complexity`, and
`exclude_tests` first, and then `top_k`. `tests_excluded` is the number of test
definitions that `exclude_tests` removed and that the other filters accept.
Each search first updates the index in `.omen/search.db`, so that it agrees
with the present files. When the server cannot write that file, it makes the
index in memory for each search and writes a warning on stderr. An empty `include_projects` is the same as no `include_projects`.
If the client supplies `_meta.progressToken` on a search call, the server sends
`notifications/progress` when it checks the indexes, starts a project update,
and begins ranking results. The first search builds any missing index.


`kind` selects the list. `function`, the default, searches in functions,
methods, and constructors. `type` searches in classes, structs, interfaces,
traits, enums, type aliases, and Ruby modules. A type of Go or Rust has the
names of the methods in its own file, not of those in a different file.

The search compares full words. Only when no definition of the `kind` has a
word of the query, it compares the parts of the identifiers: `real` then finds
`doubledReal`. `match` gives the terms that it compared: `words`,
`identifier_parts`, or `null` when nothing agrees. The filters do not start
this fallback. In that case, a search for functions also gives the types that
agree, in `types`, with their own `types_match`. `results` never mixes the two.
`limit` and `offset` page `results`. Use `kind: "type"` to page the types.

With `include_projects`, the `file` of each result has a `[label] ` before the
path. The index of each included project obeys the configuration of that
project. Thus a project does not need
an index before the first search. `root` in `result` is the absolute path of
the MCP root, thus an empty result shows where the tool searched.
`files` then accepts two forms. A path applies to each project. A path
with a `[label] ` before it, as a result gives it, applies to that project
only. A label that is not the label of a project of the search is an
`invalid_argument` error, with the valid labels in `suggestions`.

### Identifiers go from one tool to a different tool

A tool accepts each identifier and each path that a different tool gives:

- A `qualified_name` is a valid `name` of `get_symbol` and `task_context`, and
  a valid `symbol` of `impact`. `get_symbol` and `impact` give the key of the
  symbol, `file#Container.name`. The other tools give `file:name`. Each of
  these tools accepts the two forms. Do not parse the identifier.
- A `file` without a `[label] ` is a valid `file` of `outline`, a valid `path`
  of each tool, and the file part of a `file:name`.
- The `file` of a search result is a valid entry of `files`, with or without a
  `[label] `.

Each path is from the `path` argument, which has the MCP root as its default.
`outline` gives paths in this form also.

When `path` is a file, the result is for that file:

- `outline`, `complexity`, `satd`, `stubs`, `ownership`, and `context` read only
  that file. The paths are from its directory.
- Each other tool needs the other files to give a correct result, such as the
  callers of a function. It reads all files of the MCP root and gives the rows
  of the file. The paths are from the MCP root. For a file out of the root,
  they are from the root of its repository, or from its directory.

A directory in `path` is the full program: a call from a file out of the
directory is not in the result.

A `file` with a `[label] ` is valid only in `files` of a search with the same
`include_projects`. A label is the name of a project directory, with a number
when two projects have one name. Thus only that search call can change the
label back into a path, and the other tools do not accept it. Each result with
a label has two more fields for the other tools:

| Field | Value | Use |
|---|---|---|
| `project` | The path of the project. It is `.` for the MCP root, a path from the MCP root for a project in it, and an absolute path for a project out of it. | The `path` argument. |
| `project_file` | The `file` without the `[label] `. | The `file` of `outline`, or the file part of a `file:name`, with `project` as `path`. |

For example, the result `{"file": "[sub] simple.rs", "project": "sub",
"project_file": "simple.rs"}` goes to `outline` as `{"path": "sub", "file":
"simple.rs"}`. The path confinement of the server applies to `project` as to
each other path.

`limit` has the default 50, and the value 0 removes the limit. When `has_more`
is `true`, send the same call with `offset` set to `next_offset`. The pages
together hold each item one time.

Each list that a tool pages is in rank order: the row with the most risk is
first. `docs/LISTS_AND_WINDOWS.md` gives the order of each list. `limit` of
`complexity` applies to the functions of all the files as one list, with the
highest cyclomatic complexity first. A file without a function on the page is
not in the result, and `truncated` has an entry for `/files`.

Each row of a list of files or of symbols has `is_test`. With `exclude_tests`,
a tool removes the rows that are test code before the pagination, and
`result.tests_excluded` gives their number. `total_items` is then the number
of the other rows.

The primary list of `score` is the `components` object. `limit` and `offset`
apply to its entries in the sequence of their keys. `skipped_components` and
the overall score are complete on each page.

`context` with `format: "markdown"` gives text without an envelope. `limit` and
`offset` then apply to the symbols in the text.

`task_context` has no `limit` and no `offset`, because `max_bytes` controls its
size. Its `total_items` and `returned` are the number of symbols in the result,
after the byte budget. Its `has_more` is always `false`. `truncated` shows the
lists that the byte budget cut, with the totals before the cut.

`initialize` gives an `instructions` string that tells an agent which tool to
call first, and how to use the pagination and the errors.

## The connection

The server reads JSON-RPC messages from stdin, one on each line, and writes its
answers to stdout. The logs of `--verbose` go to stderr.

`initialize` gives the protocol version that the client requests when it is
`2024-11-05`, `2025-06-18`, or `2025-11-25`. For each other version, it gives
`2025-11-25`. The server does not accept JSON-RPC batches, thus it does not
offer `2025-03-26`.

The server runs one tool call at a time, in the order of the requests. It
reads stdin during a call:

- `ping` gets its empty result immediately.
- `notifications/cancelled` with the `requestId` of the call that runs stops
  the wait for that call. The server gives no answer for it and starts the next
  request. A cancelled request that did not start does not run. An analyzer ends
  at its next read of a file. The other tools can use the processor until their
  work ends.
- At the end of stdin, the server answers the requests that it read before and
  then exits. When the client also closed its end of stdout, the server exits
  immediately, also during a call. It cannot see a closed stdout on Windows,
  where it completes the call first.

The server keeps the fitted model of `search` in memory for the last two
sets of projects. It fits the model again when the index of a project changes.

## Lossless compact tables

`context`, `repomap`, `impact`, and `get_symbol` advertise `compact: true`.
The default JSON representation remains unchanged. Context's direct markdown
format bypasses this JSON encoding.

When profitable, the response envelope adds `encoding: "omen.tables.v1"` and
`table_paths`. Each path is a JSON Pointer **relative to `result`**, pointing to
an object with `columns` and `rows`. Zip each row with the columns to reconstruct
the original array of records. Only the listed paths are tables; do not infer
tables from ordinary source text or arbitrary `columns`/`rows` objects.

Only homogeneous flat records are packed. Field names are transmitted once;
values, nulls, booleans, signatures, source locations, scores, call resolution
status, and candidate evidence are retained. Heterogeneous records and nested
relationships retain their existing structure. JSON Pointer escaping applies.
Pagination is applied **before** encoding and its metadata is unchanged.
Compaction does not recover information omitted by pagination or context budgets.

Encoding falls back to ordinary JSON unless the **complete envelope**, including
encoding metadata, saves at least 128 UTF-8 bytes. This headroom rejects marginal
byte savings that can increase tokens. This runtime check is not a promise
of fewer tokens for every tokenizer or response. Exact token counts are evaluated
separately by the benchmark. Small responses may remain unchanged.

## Security facts in tool results

The tool `security` gives each entry point with `guards`, `guards_complete`, and
`guards_unknown_reason`. The tools `get_symbol` and `impact` give the same three fields in
`security.entry_point`, when the symbol is the handler of an entry point. If `guards_complete`
is `false`, code that omen did not read can add a guard or remove one. Then an empty `guards`
list does not tell that the entry point has no guard. The summary of `security` has
`entry_points_with_incomplete_guards` and `incomplete_guards_by_reason`. See "Guards that omen
did not read" in `docs/SECURITY.md` for each reason.

## What is guaranteed

The lossless encoding is guaranteed in this repository, not by a benchmark.
`src/mcp/compact.rs` ships `encode` and its inverse `decode`, and its tests
assert `decode(encode(x)) == x` over escaped JSON Pointer keys, every scalar type
including nulls, and a root-level table. A declared table path that is missing,
or a row whose arity disagrees with its columns, is rejected rather than silently
reshaped. `decode` is public as `omen::mcp::decode`, so a client reconstructs
records with the same code these tests cover.

The token measurements below are a historical record, not a reproducible result.
They came from a Python harness that was removed along with the rest of the
repository's Python tooling, together with the raw reports it wrote. It ran
against baseline commit `aa8aafecc45d1a579238a10bafca9301957980ed`, counted
tokens with `tiktoken==0.14.0`, and sent real MCP stdio requests over 16
repository/tool combinations in alternating order. Nothing in the repository
reproduces those numbers today.

These were development checks, not held-out coding-agent task results. Token
counts do not prove better model comprehension. No claim is made about model
task success, latency, peak memory, compiler-level binding, or complete graph
recall. Existing call-edge accuracy gates must also pass before adoption.

## Measured development results (2026-09-14)

Baseline: merged PR #506 (`aa8aafe`). The baseline binary SHA-256 matched the
candidate recorded by that PR's synthetic benchmark. The three raw reports that
held the binary hashes, pinned revisions, observations and per-case gates were
removed along with the Python tooling that produced them, so the figures below
cannot be re-derived from this repository.

| Check | Full / before | Compact / after |
| --- | ---: | ---: |
| Response tokens, cl100k_base | 42,941 | 32,543 (-24.2%) |
| Response tokens, o200k_base | 43,152 | 32,985 (-23.6%) |
| UTF-8 response bytes | 152,312 | 107,358 (-29.5%) |
| Exact duplicate-definition retrieval | 4/8 | 8/8 |
| Explicit ambiguity without false attribution | Not enforced | 4/4 |

All 16 real-repository/tool cases are token-non-regressing on both tokenizers;
all 48 pairs reconstruct identical code facts. Graph traversal cases with small
outputs remain unchanged. This proves graph-data retention, not improved graph
recall. The added tool schema costs 207/212 tokens respectively. Charging that
increase once still leaves savings of 10,191/9,955 tokens over these 16 responses.

The first candidate **failed** the predeclared per-case token gate: Cobra's
`get_symbol` saved 16 bytes but added 3/7 tokens. The implementation was revised
to require 128 bytes of envelope savings; the unchanged zero-token-regression
gate then passed. These repositories are consequently development data, not a
held-out validation set.

The existing synthetic call-edge gate and all six source-reviewed real-repository
relationship checks remain non-regressing against PR #506. `cargo test
--all-targets` passed 2,283 tests (five ignored), including benchmark smoke runs;
the Python benchmark/scorer suites passed 11 tests. Default JSON compatibility is
preserved except for intentionally explicit ambiguous MCP lookups. Clients that
assumed every found name has a source report must handle the new choices response.
