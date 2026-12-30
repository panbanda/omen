# Lists and history windows

This document gives the rules for each list that a command or a tool pages,
and for each analyzer that reads the git history.

## The order of a list

Each list that `--top`, `--offset`, `limit`, or `offset` cuts is in rank order.
The row with the most risk is first. Thus the first page has the rows that are
most important. A second key breaks each tie, so two runs give the same order.

| Command | List | Order |
|---|---|---|
| `changes` | `commits` | `risk_score`, highest first. Then the newest commit, then the hash. |
| `churn` | `files` | `churn_score`, highest first. Then the path. |
| `clones` | `clones` | `similarity`, highest first. Then the number of lines, then the place. |
| `cohesion` | `classes` | `lcom`, highest first. |
| `complexity` | the functions of `files` | Cyclomatic complexity, highest first. Then the cognitive complexity, the path, and the line. |
| `deadcode` | `items` | `confidence`, highest first. Then the file, the line, and the name. |
| `defect` | `files` | `probability`, highest first. Then the path. |
| `flags` | `flags` | The priority score, highest first. Then the stale flags, then the age. |
| `graph` | `nodes` | `pagerank`, highest first. Then the path. |
| `hotspot` | `hotspots` | `score`, highest first. Then the path. |
| `ownership` | `files` | `concentration`, highest first. Then the number of lines, then the path. |
| `repomap` | `symbols` | `pagerank`, highest first. Then the file and the position. |
| `satd` | `items` | Severity, from `critical` to `low`. Then the file and the line. |
| `search query` | `results`, `types` | `score`, highest first. Then the file, the line, and the name. `--offset` applies to `results`. |
| `smells` | `smells` | Severity, highest first. Then the type and the components. |
| `stubs` | `stubs` | Severity, from `high` to `low`. Then the file and the line. |
| `tdg` | `files` | `total`, lowest first: a low score is much debt. Then the path. |
| `temporal` | `couplings` | `coupling_strength`, highest first. Then the number of co-changes, then the paths. |
| `weak-tests` | `weak_tests` | `no_assertion` and `tautology`, then `conditional_skip`, then `disabled`. Then the file and the line. |

`security` gives its sinks in the order of the file and the position. A sink
has no severity.

### The functions of `complexity`

`complexity` groups its functions by file. A page applies to the functions of
all the files as one list in rank order. A file is in the result only when one
of its functions is on the page. The files are in the order of their first
function on the page. The values of a file, such as `avg_cyclomatic`, are for
the whole file.

### The omitted rows

A command states each cut that it makes:

- The CLI adds `<list>_omitted` for each list that `--top` or `--offset` cuts.
  `complexity` adds `functions_omitted` and `files_omitted`.
- `churn` and `hotspot` have a default `--top` of 20, and `search query` has
  10. The other commands give each row when `--top` is absent.
- An MCP tool gives `total_items`, `returned`, `has_more`, `next_offset`, and
  one `truncated` entry for each list that it cut. `limit` has the default 50.

## The filters of the files

`--changed-since REF`, `--glob PATTERN` (`-g`), and `--exclude PATTERN` (`-e`)
select files. A filter selects the rows of the report. It does not change the
values of a row: each row of a filtered report is in the full report, with the
same values.

- `--changed-since` selects the files that changed between `REF` and the
  working tree. A file that git does not track and does not ignore is one of
  these files. With `--ref`, the change ends at that commit, and the files that
  git does not track are not in it.
- `--glob` and `--exclude` compare the pattern with the path of the file and
  with its name.
- More than one filter selects the files that agree with all of them.

A command that reads each file alone reads only the selected files. A command
whose result for a file depends on other files reads all the files, and then
the filter selects the rows. Thus a function that only an unchanged file calls
is not dead code, and a new copy of an unchanged function is a clone.

| Command | Files that it reads | Rows that stay |
|---|---|---|
| `complexity`, `satd`, `stubs`, `ownership`, `outline`, `mutation` | The selected files | Each row |
| `deadcode`, `cohesion`, `repomap` | All files | The rows of the selected files |
| `churn`, `hotspot`, `defect`, `tdg` | All files | The rows of the selected files |
| `clones` | All files | A pair with one or two sides in a selected file. A group stays complete. |
| `temporal` | All files | A pair with one or two selected files |
| `graph` | All files | The selected nodes, the edges with a selected end, and the cycles with a selected member |
| `smells` | All files | A smell with a selected component |
| `flags` | All files | A flag with a reference in a selected file, with all its references |
| `security` | All files | The sinks and the entry points of the selected files, and each path that starts or ends at one |
| `changes` | All files | The commits that changed a selected file |
| `symbol`, `impact` | All files | The filters select the definition that a name can select. Its callers and callees come from all files. |
| `all`, `score` | As each analyzer | As each analyzer. The score is for the selected files. |

The numbers of the summary agree with the rows: `total_items`, `total_clones`,
the averages, and the counts of each kind are for the rows that stay. A number
of what the analyzer read is for all files: `total_definitions` and
`reachable_count` of `deadcode`, and `total_files_analyzed` of `temporal`.
A percentile or a rank of a row is also from all files.

Filters that select no source file give a note on stderr, because the empty
report then tells nothing about the code. A gate then passes. The gate of
`security` is different: it compares the branch with its base, and no filter
changes what it reads.

`exclude` and `include_generated` of the configuration are different: they tell
which files are a part of the program. No command reads an excluded file, and
a call from it does not make a function live. Use `--exclude` to hide the rows
of a file, and the configuration for a file that is not code of the project.

An MCP tool has no filter. Its `path` can be one file: the tool then obeys the
table, with that file as the selected file. See `docs/MCP_CONTEXT.md`.

## The files that omen does not analyze

A report without a finding can mean that the code is clean, or that omen did
not read it. `not_analyzed` tells the difference. It is in the summary of each
command that reads source files, or in the report when the report has no
summary, and in the envelope of each MCP tool. It is absent when there is
nothing to say.

```json
"not_analyzed": {
  "unsupported_languages": [{"language": "Kotlin", "files": 12}],
  "syntax_errors": {"total": 2, "files": ["src/a.py", "src/b.py"]},
  "over_size_limit": {"total": 1, "files": ["src/table.js"]}
}
```

| Key | Files |
|---|---|
| `unsupported_languages` | The files of a programming language that omen does not support, by language. The extension of the file gives the language. `F# or GLSL` is one name, because the two languages use one extension. Markup, style, query, and data files do not count. These build files also do not count: each name that ends with `.gradle.kts`, `Package.swift`, `Package@swift-VERSION.swift`, and `mix.exs`. `Vue` is here when the analyzer does not read components. |
| `syntax_errors` | The files that the grammar of omen cannot read in full. The analyzer read them and can miss code near the error. Only a command that parses the files has this key: `churn`, `temporal`, `ownership`, and `changes` do not. |
| `over_size_limit` | The files that are too large for the measure of the complexity. `complexity` also has them in `summary.skipped_files`. |

`files` has the first five names, and `total` has the number of all. The block
has the files that the filters select, and no file that the configuration
excludes. `symbol` and `impact` give the block of all files, because a caller
can be in each of them. `search` has the files of each project that it reads,
and `--files` selects them. Each section of `all` has the block of its command,
and the report has one block for all the sections. A command also writes one
line on stderr.

A gate that read no file does not say that the code is within the limits:

- When its scope has source code that omen cannot read, the gate says that it
  measured nothing. With `--gate error` it fails with the exit status 2.
- When its scope has no source code, such as a change of the documentation, the
  gate says so and passes.

The scope of the gate of `security` is the files that the branch changes. When
omen can read no file of the repository, the scope is all its files. `score`
has no report and no score without a file that omen can read. Without a gate it
then fails with the exit status 1. The gate of `mutation` does not apply when
the selected files have no mutant.

The scope of `diff --gate` is the changed files at the head. A change that only
removes files has no source code in its scope.

## The rows that are test code

Each row of a list of files or of symbols has `is_test`. `docs/TEST_CODE.md`
gives the rule. A row of a file uses the path of the file. A row with a line,
such as a function of `complexity` or an item of `satd`, uses the syntax too:
a function in a Rust `#[cfg(test)]` module has `is_test: true`. A row of two
files, as a coupling of `temporal` has, is test code when one of its files is.

`--exclude-tests` (CLI) and `exclude_tests` (MCP) remove the rows that are
test code. The report then has `tests_excluded`, the number of removed rows.
For `complexity`, the number is for the functions. The default keeps each row.

These commands and tools have the option: `churn`, `clones`, `cohesion`,
`complexity`, `deadcode`, `defect`, `graph`, `hotspot`, `ownership`, `repomap`,
`satd`, `search`, `security`, `smells`, `stubs`, `tdg`, and `temporal`. The
command `all` has it too. For `security`, the option removes the sinks and the entry points
in test code, and `tests_excluded` is the number of removed sinks. For
`search`, the option applies before the cut at `--top` or `top_k`, and the
number is for the rows that the other filters accept. A command
without a list of files, such as `changes`, gives an error for the flag.
Every row in `weak-tests` describes a test, so the flag removes every row.

The key `exclude_tests` of the configuration is a different control. It
removes the test files from the input of `clones` and `temporal`.

Two limits apply:

- The summary of a report does not change. It is for all the code that the
  analyzer read, and a percentile is a rank in all the files.
- An analyzer that does not read the shared index does not follow a Rust
  `#[cfg(test)] mod name;` declaration to the file of the module. Such a file
  has `is_test: true` only when its path follows a test convention.
  `deadcode`, `security`, `repomap`, `cohesion`, `smells`, `graph`, and
  `search` follow the declaration.

Omen does not read a vendored, minified, or generated file. The file set
ignores the directories `node_modules`, `vendor`, `target`, `dist`, `build`,
`coverage`, `.next`, `_next`, `.turbo`, and `.cache`, and a script with `.min`,
`.bundle`, or `.chunk` before its extension. `include_generated = true` in the
configuration keeps these files. Use `exclude` for a vendored file that has a
different name.

## History windows

A history analyzer reads the commits of one window. The window ends at the
date of the analyzed revision, not at the current time.

| Command | Default window | Configuration key | `--since all` |
|---|---|---|---|
| `churn` | `6m` (180 days) | `churn.since` | Valid |
| `hotspot` | `90d` | `hotspot.since` | Valid |
| `defect` | `30d` | `defect.since` | Valid |
| `temporal` | `30d` | none | Valid |
| `changes` | `30d` | `changes.since` | Not valid |
| `report generate` | `1y` | none | Valid |
| `score trend` | `all` | none | Valid |

Each command has `--since`, and each MCP tool has `since`. A duration is a
number with `d`, `w`, `m`, or `y`.

Start with the default window. If `commits_matched` is less than 20, run the
command again with a wider window. Use the value of `next_since` when the
report has it. A window with fewer than 20 commits gives weak percentiles, and
`changes` then uses fixed thresholds.

`report generate --since` sets the window of `churn`, `temporal`, and the
trend. The files `hotspot.json`, `defect.json`, and `changes.json` have the
window of the configuration key of the command. The HTML report gives the
window of its hotspots, its churn, and its temporal coupling. `all` uses the
default window of `churn` and `temporal`, and the configuration key of each
other command.

### A directory of a repository

`-p` can be a directory in a repository. The history is then the part of the
history of the repository that is in that directory: the commits that change a
file below it, and the changes of those files. Each path is relative to the
directory. The window ends at the date of the analyzed revision, as for the
root of the repository.

`diff` and `report generate --ref` have the same rule: the change set of a
directory has only its files. A file that moves into the directory is added,
and a file that moves out of it is removed.

### Commits without a date

Git accepts a commit time after the year 9999. The last date that omen can give
is one day before the end of that year. A commit with a later time counts in each
window by its time in seconds, but no report gives a date for it:

- `timestamp` of the commit in `changes` is absent. Of two commits with the
  same risk score, the one without a date is last.
- `first_commit` and `last_commit` of `churn` come from the commits of the file
  that have a date. They are `null` when none has a date.
- `score trend` has no point for the commit.
- `anchor_date` is `null` when the analyzed revision has no date.

### Renames

A rename does not divide the history of a file. A change before the rename
counts for the path that the file has at the analyzed revision. Git finds a
rename by the similarity of the content, thus a file that moves and changes
much in one commit is a new file. A commit on a branch that uses the old path
after the rename in a different branch keeps the old path.

### Authors

The names of the authors come from the `.mailmap` of the repository, as
`git shortlog` gives them.

### The window block

`churn`, `hotspot`, `defect`, `temporal`, and `changes` give the same block:

```json
"churn_window": {
  "days": 30,
  "anchor_date": "2024-01-22T12:00:00+00:00",
  "commits_matched": 4,
  "history_complete": true
}
```

| Key | Value |
|---|---|
| `days` | The width of the window. `null` is all the history. |
| `anchor_date` | The date of the analyzed revision. The window ends at this date. `null` if the revision has no date. |
| `commits_matched` | The number of commits in the window. |
| `history_complete` | `false` for a shallow clone. |
| `history_note` | Present only when `history_complete` is `false`. |
| `next_since` | Present only when the list is empty and a wider window exists. |

`period_days` of `churn` and `temporal` is `null` for all the history.

### An empty result

A window with few commits can give an empty list. An empty list then does not
tell that the repository has nothing to report. `next_since` is the next
window to try: `90d`, then `6m`, then `1y`, then `all`. `changes` does not
accept `all`, thus its last value is `1y`. An MCP tool also gives a hint: the
same call with `since` set to that value.

### Ownership

`ownership` and the ownership signal of `changes` and `diff` read the blame of
the commit `HEAD`. A change that is not in a commit has no owner and has no
effect. A file that `HEAD` does not have is not in `files`. A file for which
git gives an error is also not in `files`, and `summary.files_without_blame`
counts these files.

### A shallow clone

A shallow clone has only a part of the history. `history_complete` is then
`false`, and `history_note` tells that each count is a lower limit. Run
`git fetch --unshallow` to get the full history.

`ownership` reads `git blame`. In a shallow clone, git gives each line that is
older than the boundary commit to that commit. The author of that commit is
not the author of those lines. Thus `ownership` does not give those lines to a
contributor:

- The shares of a file use only the lines that changed after the boundary.
- `unattributed_lines` of a file is the number of the other lines.
- A file in which each line is older than the boundary is not in `files`.
  `summary.files_without_history` counts these files.
- `history_complete` is `false`, and `history_note` gives the cause.

The bus factor of a shallow clone uses only the lines with a known author. Do
not use it as the bus factor of the repository.

## The risk level of `changes`

`changes` gives each commit a `risk_score` from 0 to 1 and a `risk_level`.

- A window with 20 or more commits has percentile thresholds: `high` is the
  95th percentile of the scores of the window, and `medium` is the 80th.
  `risk_thresholds.basis` is then `percentile`.
- An automated commit, such as a merge or a version bump, always has the level
  `low`. It is not one of the 20 commits, and its score has no part in the
  percentiles.
- A window with fewer commits has the fixed thresholds 0.6 and 0.3, and
  `risk_thresholds.basis` is `absolute`. A percentile of a few scores is one of
  those scores: with one commit, each threshold is the score of that commit,
  and the commit would be a high risk whatever its score is.
- A window in which the 80th percentile is the lowest score also has the fixed
  thresholds, because each commit would then be at the threshold.

## The values of a hotspot row

The score of a hotspot is `churn_percentile / 100 * complexity_percentile /
100`. A row gives the two values that the percentiles rank:

| Key | Value |
|---|---|
| `churn_score` | One for each commit of the window, and one more for each 100 lines that the commit adds or removes. `churn_percentile` is its rank in the files that changed. |
| `total_complexity` | The sum of the cyclomatic complexity of the functions of the file. `complexity_percentile` is its rank in the files of the repository. |
| `avg_complexity` | The mean cyclomatic complexity of a function. The score does not use it. |

A large file with many small functions has a high `total_complexity` and a
low `avg_complexity`.

## Numbers

A weight or a score that the code holds as a 32-bit float is in the JSON as
its shortest decimal: `0.3`, not `0.30000001192092896`. The `confidence` of
`deadcode` has two decimal places. The `churn_score` of a hotspot is the exact
decimal of its commits and lines: `220.57`, not `220.56999999999996`.

## The dependency of a coupling

Each row of `temporal` has `dependency`. The value comes from the shared index
of the source files, in one direction or in the other one. When more than one
value applies, the first one of this table is the answer:

| Value | Evidence |
|---|---|
| `import` | An import, an include, or a load statement of one file names the other file, also for a type only. An import of a Go package names each file of the package. A Rust path such as `crate::shop::run()` names the module `crate::shop`. |
| `call` | omen resolves a call, or a function that is a value, from one file to the other one, and there is no import. |
| `module` | Only a Rust `mod name;` connects the files. |
| `unknown` | omen cannot tell. See the list below. |
| `none` | omen read the two files and resolves no edge between them. |

`none` means "no edge that omen resolves". It does not prove that the files are
independent: a framework, a string, or a data format can connect them. A call
that agrees with a definition only by its name is not evidence.

`unknown` has these causes:

- The index does not have one of the files. The file is deleted, the
  configuration excludes it, or omen does not read its language. A lock file, a
  JSON file, and a generated file that omen does not read are in this group.
- An import or a call has more than one possible file, and the other file is one
  of them.
- In Go, Java, C#, PHP, Ruby, and Rust, a file uses the name of a type that the
  other file defines, and no import gives the name. omen does not resolve such a
  use in a signature or in a field.
- One of the files is a Go file with the standard header
  `// Code generated ... DO NOT EDIT.`. Its generator can have an input that omen
  does not know. No other language has a standard header, thus omen does not
  guess: a generated file of a different language that the index has is a source
  file. Use the key `exclude` to remove such files.

A coupling is hidden when its value is `none` and none of its files is a test
file, by the rule of `docs/TEST_CODE.md`. A test file changes with the code that
it tests, which is not a hidden dependency. omen does not guess which file a
test file tests: such a row keeps its value `none`, but it is not hidden. With
the default `exclude_tests = true`, `temporal` has no test files.

`--hidden-only` (MCP: `hidden_only`) lists only the hidden couplings. The summary
is for all the couplings: `hidden_couplings` counts the hidden ones, and
`unknown_dependencies` counts the rows with the value `unknown`. omen makes the
index only when there is a coupling.
