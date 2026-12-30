# Deprecations

The [migration guide](docs/MIGRATING-5.0.md) explains how to move from 4.x to 5.0.

Single source of truth for everything scheduled for removal. When cutting a
breaking (major) release, work this list top to bottom and remove each entry
plus its code.

Every deprecation in the codebase is tagged with a greppable marker so you can
find all sites for a given removal milestone:

```sh
rg "DEPRECATED(remove-in: 5.0)"
```

The marker format is `DEPRECATED(remove-in: <version>): <what to use instead>`,
placed in a doc comment or code comment at each site.

## Scheduled for removal

### Remove in 6.0

| Deprecated | Replacement |
|---|---|
| Rust API: the fields `num_hash_functions`, `num_bands`, and `rows_per_band` of `omen::analyzers::duplicates::Config` | None. The clone search is exact and ignores these fields. |
| Rust API: `omen::commands::analyzers::defect_analyzer(days)` | `defect_analyzer_with_config(config, days)`, which uses the `[duplicates]` table of the configuration. |

The configuration file never had the MinHash keys. Only code that uses the
`omen` library can set them.

## Changed after 5.1.0

These changes have no compatibility shim. Each row gives the old behaviour, the
new behaviour, and the necessary change in a client.

### A symbol name must select one definition

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| Ambiguous name in the `symbol` command | The command selected the first definition and listed the other keys in `candidates`. | The command writes an `ambiguous` error to stdout and exits with 1. Each choice has `name` (the key), `kind`, `container`, `file`, `start_line`, `signature`, and `command`. | Run the `command` of one choice, or send the key, or add `--start-line`. |
| Ambiguous name in the `impact` command and the MCP tool `impact` | The traversal started at each definition of the name. `security` had the facts of the first definition only. | The `ambiguous` error, as for `symbol`. Each MCP choice has `arguments`. `resolved` holds one key, and `security` has the facts of that definition. | Send the key of one choice. |
| Unknown name in the `impact` command | Empty result with `suggestions`, and the exit status 0. | A `not_found` error on stdout with near names in `error.suggestions`, and the exit status 1. | Read `error.code`. |
| Unknown name in the `symbol` command | A message on stderr only. | A `not_found` error on stdout, and the same message on stderr. The near names also come from the edit distance. | Read `error.code`. |
| `candidates` of `symbol` and `get_symbol` | The other definitions of an ambiguous name. Always empty in `get_symbol`. | Removed. | Read the choices of the `ambiguous` error. |
| `suggestions` of `impact` | The near names of an unknown name. | Removed. | Read `error.suggestions` of the `not_found` error. |
| C prototype or C++ member declaration and one definition of the same function | `symbol` selected the first. `impact` started at each. | The commands select the definition. `declarations` of `symbol`, `get_symbol`, and `impact` lists the declarations without a body. `impact` and `task_context` also start at each declaration. Two definitions, for example under `#ifdef`, are ambiguous. | Read `declarations`. |
| `--start-line` of `symbol` and `impact`, `start_line` of the MCP tool `impact` | Not available. | Selects the definition that starts on that line. | None. |
| Choices of the MCP `ambiguous` error | `name`, `start_line`, and, for `get_symbol`, `signature`. | Also `kind`, `container`, `file`, and `arguments`. `task_context` choices also have `signature`. | None, unless the client rejects unknown keys. |
| `message` of the `not_found` error for a symbol | No near names. | The near names after `Near names:`. | None. |
| A start line that no definition of the name has, in `symbol`, `impact`, `get_symbol`, `impact`, and `task_context` | The `not_found` error with `param` `name` and the near names. | The `not_found` error with `param` `start_line`. The suggestions are the definitions of the name: CLI choices have a `command` without `--start-line`, and MCP choices have `arguments` with the correct `start_line`. | Read `error.param`. |
| A `static` C or C++ function and a declaration in a different file | One function. | Different functions. A bare name that agrees with both is ambiguous. | Send the key of one choice. |

### The span of a Go function literal in a declaration of many names

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| A Go function literal that a declaration of more than one name binds, as in `f, g := func() {}, func(t *testing.T) {}` or `var f, g = ...` | The span started at the name. It contained the later names and the earlier literals, and the signature of `g` was `g := func() {}, func(t *testing.T)`. | The span is the literal alone. The signature of `g` is `func(t *testing.T)`, and `start_line` and the source are those of the literal. This changes `outline`, `symbol`, and each other output that gives the signature or the range of a symbol. A declaration of one name keeps the span from the name. The keys do not change. | Read the name from `name`, not from `signature`. |

### The gate, the working tree, and the coverage of `diff`

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| `new_findings` of `diff` | The kinds `stub` and `satd`. | Also the kind `complexity`: an added function above a limit of `[complexity]`, and a changed function above a limit whose value also grew. `summary.new_complexity` has the number. | Accept the kind `complexity`. |
| A stub or a debt comment in a function that moved or has a new name, and a debt comment that disappeared in one changed file and came in a different one | New in `new_findings`. | Not new. | None. |
| An added symbol that is a moved or renamed function | No relation with the removed symbol. | `moved_from` has the key of the removed symbol. | None, unless the client rejects unknown keys. |
| A changed file above the size limit of the complexity | `diff` did not name the file. | `not_analyzed.over_size_limit` has it. | None. |
| The pull-request comment | The section "New stubs and debt comments". | The section "New stubs, debt comments, and complex functions", and one more row in the summary table. | None, unless the client reads the title. |
| `gate` in the table `[diff]` of the configuration | An unknown key. | The gate of `omen diff`. With `error`, `omen diff` exits with the status 2 when the change adds a problem, also in the GitHub Action. | None. |

### The history, the score, and the report

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| `-p` with a directory of a repository | `hotspot`, `defect`, `temporal`, `ownership`, `changes`, and `score trend` gave empty or incorrect results. | The history of that directory, with paths relative to it. | None. |
| A renamed file in `churn`, `hotspot`, `defect`, `temporal`, `changes`, and `diff` | The history started at the rename. | The history includes the changes before the rename. | None. |
| A commit with a time at the end of the year 9999 or later | `changes`, `churn`, and `score trend` gave that date. | `timestamp` of the commit in `changes` is absent. `first_commit` and `last_commit` of `churn`, and the points of `score trend`, use the commits that have a date. `anchor_date` is `null` when `HEAD` has no date. | Accept an absent `timestamp`. |
| The author names of the history | The names of the commits. | The names of the `.mailmap`. | None. |
| `ownership` with changes that are not in a commit | The author `Not Committed Yet` had those lines. | The lines of `HEAD`. `summary.files_without_blame` counts the files for which git gives an error. | None. |
| An automated commit in `changes` | It could have a high risk, and it moved the percentiles. | It always has a low risk. | None. |
| `factors` of `diff` | No part for the experience and the number of developers. | `experience` and `num_developers` are present, and the sum of the factors is the score. | None. |
| `score` of code without data for a component, such as code without classes | The component had the score 100. | `skipped_components` has the component and the reason. | Read `skipped_components`. |
| `score` of a directory without data for each component | The score 100 and the grade A. | An error. | Give a directory with source files. |
| `report validate --schema` | The command ignored the option. | An error. The command compares the files with the data that the report reads. | Remove the option. |
| `report render --insights` | The command ignored the option. | The directory of the insight files. | None. |
| A data file or an insight file with an incorrect form in `report validate` and `report render` | The report had no section for the file, and no command gave a message. | An error that names the file. | Correct the file. |
| `report serve` | It gave the file `report.html` of an earlier `report render`. | It renders the data directory for each request. | None. |

### The filters of the files

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| `--changed-since` and a file that git does not track | The file was not a part of the change, thus a gate passed. | The file is a part of the change when git does not ignore it. | None. |
| `--changed-since`, `--glob`, and `--exclude` of `deadcode`, `clones`, `graph`, `smells`, `repomap`, `cohesion`, `security`, `flags`, `temporal`, `hotspot`, `defect`, `tdg`, `churn`, and `changes` | The command read only the selected files. A function that an unchanged file calls was dead, a copy of an unchanged function was not a clone, and a rank was for the selected files. | The command reads all files, and the filter selects the rows. Each row has the values of the full report. The summary is for the rows. A pair of `clones` or `temporal` stays when one side is selected. | None. |
| `symbol` and `impact` with a filter | The callers came from the selected files. | The filter selects the definition. The callers come from all files. | None. |
| Filters that select no source file | An empty report without a message. | An empty report, and a note on stderr. | None. |
| `path` of an MCP tool that is a file, for a tool in the second row, `get_symbol`, `impact`, and `task_context` | The tool read only that file. The paths were from its directory. | The tool reads the program and gives the rows of the file. The paths are from the MCP root. | Read `file` as a path from the MCP root. |

### The files that omen does not analyze

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| Source files of a language that omen does not support, and files with a syntax error | No message. | `not_analyzed` in the summary of the report and in the envelope of an MCP tool, and a line on stderr. It is absent when there is nothing to say. | None, unless the client rejects unknown keys. |
| A gate whose scope has source code that omen cannot read, and no file that it can read | It passed, or `score` gave an error with the exit status 1. | It says that it measured nothing. `--gate error` fails with the exit status 2. | Exclude the files, or remove the gate. |
| A gate whose scope has no source file | `All 0 functions within thresholds`. `mutation` failed with the score 0.0%, and `score` gave an error. | `The gate measured nothing: no source file is in its scope.` It passes. | None. |
| `mutation --gate` with files that have no mutant | It failed with the score 0.0%. | The gate does not apply, and a line on stderr says so. | None. |
| `security --gate` on a branch that changes only source files that omen cannot read | It passed. | It says that it measured nothing. `--gate error` fails with the exit status 2. | Exclude the files in the configuration. |

### Values that omen did not obey

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| A pattern of `--glob`, `--exclude`, or the `exclude` key that is not a glob | The pattern had no effect. | An error that names the flag or the key and the pattern, and the exit status 1. | Correct the pattern. |
| `duplicates.min_similarity` out of 0.0 to 1.0, and `score.min` out of 0 to 100 | Each value was accepted. | A configuration error. | Correct the value. |
| `feature_flags.providers` with a name that is not a provider, such as `generic` | The provider found nothing, and no command gave a message. The example configuration of 5.1.0 named `generic`, which never found a flag. | A configuration error in each command that reads the configuration, also in `mcp`. | Remove the name `generic`. |
| `feature_flags.custom_providers` with a language that does not exist, a query without `@key` or `@flag_key`, or a query that compiles for none of its languages | The provider found nothing, and no command gave a message. | A configuration error. | Correct the provider. |
| `feature_flags.custom_providers` with a query that compiles only for some of its languages, such as `(constant)` with `languages = ["ruby", "python"]` | The provider ignored the other languages. | The same result, and a warning on stderr for each language that the provider ignores. | Remove these languages from the list. |
| `score --fail-under`, `complexity --max-cyclomatic`, and `complexity --max-cognitive` without a gate | No effect and no message. | No effect, and a warning on stderr. | Add `--gate warn` or `--gate error`. |
| `--changed-since` with `-p` on a directory of a repository, or with a file name that is not ASCII | The changed files were not found, thus the report was empty and its gate passed. | The command analyzes the changed files. | None. |
| `--ref`, `diff`, and the gate of `security` with `-p` on a directory of a repository | A git error. | Each of them reads that directory only, with paths relative to it. | None. |

### The results of the analyzers

Most of these analyzers now read the syntax tree in place of the lines of the
file, so their counts change, and the health score changes with them.

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| `satd` | A marker counted in a line that started with a comment delimiter, also when the line was in a string. | A marker counts in each comment: after code, in the body of a block comment, and in a docstring. The text of a string and a macro definition do not count. `text` is the comment without the code before it. The directive `:nodoc:` of RDoc is not a marker. | None. |
| `clones` | The lines of the file gave the functions, and some forms and file extensions had none. | The syntax tree gives the functions of each language, also in the braces of a Rust macro call. | None. |
| `stubs` | Only the usual forms of a function. | Also arrow functions, function expressions, closures, constructors, generators, and class methods. An empty TypeScript function that returns `Promise<void>` is not a stub. | None. |
| `deadcode` | A name such as `once` was an event handler in each language. An override, a destructor, and a method that only the runtime calls could be dead. | Overrides and the methods that the runtime calls are alive. A handler name is alive only where a framework calls it. | None. |
| The rows of `complexity` | One row for each named function. C# property accessors, operators, and destructors, Java compact constructors, and PHP property hooks had no row. | Each of them has a row, for example `Size.get`, `operator +`, and `~Shop`. A C# local function also has its own row. A closure without a function around it has the row `<anonymous>:<line>`. See [Complexity](docs/COMPLEXITY.md). | Accept the new names. |
| The cyclomatic complexity | The code of a closure was in no row for Rust, Go, Java, C#, C++, PHP, and Python. These constructs added nothing: the C++ range `for`, the Ruby modifiers, the Bash `for ((...))`, the `&&` and `\|\|` between two Bash commands, the `for` and `if` of a Python comprehension, the `and` and `or` of Python and of C# patterns, and the `&&`, `\|\|`, `and`, and `or` of Ruby. | The code of a closure counts in the function that contains it. Each of these constructs adds 1. A Java `case null, default` is the default case and adds nothing. | Examine the limits again: `complexity --gate error` can fail for a source that did not change. |
| The cognitive complexity | A function in a function started at the nesting level 0, and a recursion added nothing. | A nested function starts one level deeper than its place, a function that calls itself adds 1, and the constructs of the row above count here also. A Bash `&&` or `\|\|` between two commands adds 0. | The same. |
| `hotspot`, `defect`, `score`, `symbol`, `context`, and the `wmc` of `cohesion` | They read the complexity. | They read the new complexity, so their values and the gate of `score` can change. | Examine the limits again. |
| `tdg`: the components | A search of the text gave the structural complexity, the nesting, the imports, and the comments. | The structural complexity is the largest cyclomatic complexity of a function. The nesting, the number of different imported modules, and the lines with a comment come from the syntax tree. | Examine each limit on a `tdg` score. |
| `tdg`: critical defects | A file of tests could have critical defects, which give the score 0. | Test code has no critical defects. The path of the file or its syntax makes it test code. | None. |
| `tdg`: `language` | `unknown` for a Bash file and for extensions such as `.mts`, `.cts`, `.pyi`, and `.rake`. These files had no critical defects. | `bash`, `typescript`, `python`, and `ruby`. These files can have critical defects. The values `swift` and `kotlin` of the library are not available. | Accept `bash`. |
| A file with the extension `.h` | C. A C++ header had incorrect functions and classes. | The content gives the language. A file that is not correct C and that has a construct of C++ is C++. This changes the rows of each analyzer. | To set the language, use `h = "c"` or `h = "cpp"` in the `[languages]` table. |
| `cohesion` | Classes with the same name were one class in `dit` and `noc`. | The definition identifies a class, and `dit` and `noc` follow the resolved base types. A static field connects the methods that read it, which changes `lcom`. `wmc` includes C# accessors, operators, and conversions, and PHP property hooks. | None. |
| `flags`: `first_seen`, `last_seen`, `stale` | The dates of the text of the key, in any file. | The dates of the commits of `HEAD` that added or removed a reference. | None. |
| `complexity` with a file of more than 1 MB | The file was absent, without a message. | `summary.files_over_size_limit` has the number of these files, and `summary.skipped_files` has their names. Each command that uses the complexity writes a warning on stderr. | None, unless the client rejects unknown keys. |

### Mutation testing

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| The place of a mutant | In the checkout. | In a copy of the checkout in the temporary directory, one copy for each worker. The run does not write to the checkout. The first build in a copy is a full build. | Use a test command that reads the code relative to its working directory. |
| Python tests that import the checkout, for example through an editable installation | They read the mutants. | Omen puts the directories of the copy first in `PYTHONPATH`. If the tests still import a file with a mutant from the checkout, the run stops with an error and gives no score. | Set the import path in the test command, for example `PYTHONPATH=src pytest`. |
| The number of workers | The number of CPUs. The workers shared the checkout. | 1. | Use `--jobs N`. |
| Tests that fail without a mutant | Each mutant counted as killed. | The run stops with an error. | Correct the tests or the test command. |
| A mutant that does not compile | Killed. | A build error, which has no effect on the score, when there is a build command. Omen finds the build command of Cargo, Go, Maven, Gradle, and .NET if you give no `--test-command`. | With `--test-command`, also give `--build-command`. |
| `--mode` and `--operators` | They could select only `CRR`, `ROR`, and `AOR`. An unknown name gave a run without mutants. | They select from all operators. An unknown name is an error. | Correct the name. |
| `--coverage`, `--incremental`, and `--skip-equivalent` | No effect. | They remove mutants, and `summary` has the counts `uncovered`, `unchanged`, and `equivalent`. `--incremental` compares with the merge base of `HEAD` and the default branch or `--base-ref`. An unusable coverage file is an error. | None. |
| Test code | It got mutants. | It gets none. | None. |
| Python tests that need less than one second | A test could read the bytecode of a different mutant, thus the score was incorrect and changed between runs. | Each mutant and each restored file has a modification time in a different second. | Run the tests again if you compare with an old score. |
| The gate of a run in which no mutant ran | The score 0.0 failed the gate. | The gate does not apply to `--dry-run`, to a change without mutants, or when `--skip-predicted` and `--skip-equivalent` removed each mutant. It fails when each mutant is a build error or a timeout, or has no coverage. | None. |

### SARIF has only findings

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| `-f sarif` | One result for each JSON object with a file, also for a metric or a symbol, with the line 1 when it had none. | One result for each finding. A command without findings gives no results and a note on stderr. | None. |
| `-f sarif complexity` | One result for each function. | One result for each function above a limit. The message gives the value and the limit. | Set the limits with `--max-cyclomatic` and `--max-cognitive`. |
| `-f sarif clones`, `smells`, and `flags` | Results without a correct place. | The first place of a clone, with the second place in `relatedLocations`. Each component of a smell. Each reference to a flag. | None. |
| `ruleId` and `rules` | The id `omen.finding` for each result. For `omen -f sarif security`, the category, for example `command_execution`, and a rule for each category. | One rule for each kind of finding, for example `omen.satd.design`, `omen.deadcode.function`, or `omen.security.command_execution`. The report has only the rules that occur. See the table in `README.md`. | A code scanning service closes each alert with an old id and opens it again with the new id, one time. Dismiss an alert again if you dismissed it before. Change each filter that uses an old id. |
| `-f sarif tdg` | No results. | One result for each critical defect. | None. |
| `-f sarif diff` | No results. | One result for each new stub, debt comment, and sink. | None. |
| `artifactLocation.uri` | The path of the file. | A URI reference: a space is `%20`. | Decode the URI. |

### Search

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| `search query` | It read the index that the last `search index` made. A new or changed file was not in the results, and a project without an index gave a warning and no result. | It first updates the index, as the MCP tool does, and reads only the files that changed. With files to read or to remove, it writes one line on stderr. | None. `search index` is not necessary before a query. |
| `search query` in a directory that omen cannot write | An error, or no result. | Omen makes the index in memory, gives the same results, and writes a warning on stderr. | None. |
| `search query --include-project` with a path that is not a directory | The search ignored the project, or made an empty index in it. | An error that names the path. | Correct the path. |
| `search query --include-project` with a project without an index | The search ignored the project. | The query makes the index of the project, with the configuration of that project. | None. |
| An index that 5.1.0 made | Omen used it again. | The complexity and the symbols of an unchanged file are different now, so the next query or `search index` builds the full index again. | None. |
| Rows of `search` | No `is_test`. | Each row has `is_test`. `--exclude-tests` and `exclude_tests` remove the test rows and add `tests_excluded`. `--max-complexity` is the CLI form of `max_complexity`. | None. |
| Scores of `search` in a project with more than 10,000 different terms | The search kept only the 10,000 most frequent terms, so a rare name gave no result. | The search keeps each term. A rare name gives a result, the scores are lower, and some ranks change. | Use `--min-score 0`, which is the default, or select a new limit. The same applies to `min_score` of the MCP tool. |
| `search query --files` with `--include-project` | No effect. | The filter applies to each project. A `[label] ` before the path selects one project. | None. |
| `search index --force` | It deleted `.omen/search.db`. A query at the same time could give no result. | It replaces the index in one transaction. It deletes the file only when SQLite cannot read it. | None. |
| MCP `search` with `include_projects` | A project without an index gave no results. | The tool updates the index of each project before the search. | None. |
| Result of `search` | `query`, `total_symbols`, and `results`. | Also `root`, the absolute path of the project, `kind`, and `match`. | None, unless the client rejects unknown keys. |
| A query that has no full word of a function | No result. | The search compares the parts of the identifiers, and `match` is `identifier_parts`. The types that agree are in `types`, with `types_match`. `match` is `null` when no function agrees. | Read `match` to know how strong a result is. |
| Types in `search` | Not in the index. | `--kind type` and `kind` search in the types. The default is `function`, and `results` then has only functions, as before. | None. |

### The reasons of `tdg` and `temporal`

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| Rows of `tdg` | `critical_defects_count` only. | Also `critical_defects`, with `line`, `kind`, and `text`, and `total_reason`, the text that tells why the score is 0. A file without a defect does not have the two keys. | None, unless the client rejects unknown keys. |
| MCP `tdg` | No list. | The parameter `max_defects` (default 10) limits the list of each file. `critical_defects_omitted` gives the rest. | Send `"max_defects": 0` for the full list. |
| Rows and `summary` of `temporal` | The two files and their commits. | Also `dependency` in each row, and `hidden_couplings` and `unknown_dependencies` in `summary`. | None, unless the client rejects unknown keys. |
| `new_findings` of `diff` | `kind`, `file`, `line`, and `detail`. | Also `category` and `severity`. | None, unless the client rejects unknown keys. |

### The MCP connection

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| `ping` | An unknown method. | An empty result, also during a call. | None. |
| `protocolVersion` of `initialize` | Always `2025-11-25`. | The version that the client requests, when the server obeys it. | None. |
| `notifications/cancelled` | No effect. | The server gives no answer for the request and starts the next one. | Do not wait for an answer after a cancellation. |

### Library

| Area | 5.1.0 | Now | Change in a client |
|---|---|---|---|
| `FileSet::filter_by_glob` and `FileSet::exclude_by_glob` | They gave a `FileSet`. | They give a `Result<FileSet>`. | Handle the error. |
| `semantic::multi_repo::multi_repo_search`, `semantic::search::deduplicate_chunks` | Public functions. | Removed. | Use `multi_repo::Projects` and `search::find`. |
| `McpServer::run_stdio` | It borrowed the server. | It takes the server. | None. |
| `SearchOutput::new` | `query`, `total_symbols`, and `results`. | The query, the root of the project, the kind, the value of `search::find`, and the number of rows. | Call `search::find`. |
| `git::FileChurnEntry` | The fields `commit_count` and `authors`. | The field `commits`, and the methods `commit_count()` and `authors()`. | Call the methods. |
| The date fields: `generated_at` in `report::types`, `changes`, and `churn`, `timestamp` of `changes`, and `first_commit` and `last_commit` of `churn` | `chrono::DateTime<Utc>`. | `jiff::Timestamp`. The JSON has the same format. | Use the crate `jiff`. |
| `analyzers::flags::check_providers` | Not available. | It gives a `Result` with the warnings for the custom providers. | None. |
| `complexity::Analyzer` with a file over the size limit | `Error::Parse`. | `Error::FileTooLarge`. | Read the new variant. |

## Removed in 5.0

Omen 5.0 removed each item in this section. There is no alias and no shim.
Use the replacement.

### CLI flags

| Removed | Replacement |
|---|---|
| `--check` (`complexity`, `score`, `mutation`) | `--gate error` |
| `--top-k` / `-k` (`search query`) | `--top` / `-n` |
| `--output` (`report generate`) | `--data` / `-d` |
| `--output-survivors` (`mutation`) | `--output` / `-o`, which writes the full JSON report |
| `--jobs` of `mutation` | the global `--jobs` / `-j` |
| `--path` / `-p` of `mutation train` | the global `--path` / `-p` |
| `-p` as the short form of `--period` (`score trend`) | `--period` |
| `-p` as the short form of `--port` (`report serve`) | `--port` |
| `--days N` (`churn`, `hotspot`, `defect`, `report generate`) | `--since Nd` |
| MCP argument `days` (`churn`, `defect`, `hotspot`, `temporal`) | `since`, for example `"30d"` |

The flags `-p`, `-f`, `-c`, `-v`, and `-j` are global. On each command, `-p` is
the repository path. `stubs --gate` has no default value in the CLI. If the
flag is absent, the `gate` key in the table of the command gives the mode.

If the `-p` value is not a directory, each command that reads the repository
stops with an error before the analysis. `mcp manifest`, `eval`, `benchmark`,
`report validate`, and `report render` do not read the repository. Thus `score trend -p monthly` and `report serve -p 3000` fail, and
the message names `--period` or `--port`.

The gate of `score` applies only to the bare `score` command. `score trend` has
no gate, and it refuses the `--gate` flag.

The SARIF format keeps each finding. The `--top` and `--offset` flags do not
apply to it, also on `search query`.

On `outline`, `--top` and `--offset` page the `files` list in each format. On
`symbol`, the two flags page only the `callers` list, as `limit` and `offset`
of the MCP tool `get_symbol` do. `callees` and `call_resolutions` stay
complete. Before 5.0, the two flags cut each list.

### `--top` on `graph`

On `graph`, `--top` and `--offset` page the `nodes` list in each format. An
edge stays only if its two nodes stay. `nodes_omitted` and `edges_omitted` give
the counts. Before 5.0, the two flags cut the members of each cycle, and they
did nothing if the graph had no cycle.

### Output of a gated command

`complexity`, `score`, `stubs`, and `mutation` write the normal report to stdout
for each gate mode. The gate writes the violations to stderr. `warn` exits with
status 0, and `error` exits with status 2. Before 5.0, a gate on `complexity`
or `score` replaced the report: stdout had a `violations` JSON document, or
nothing for the other formats. Read the violations from stderr, or calculate
them from the report.

### Output of `all`

`all` obeys `-f`. Before 5.0, it wrote JSON for each format, also for the
default format. The default format is Markdown, so `omen all` now writes
Markdown. Use `omen -f json all` to get JSON.

`--top` and `--offset` apply to each analyzer section of `all`. Before 5.0, the
two flags cut the list of analyzers.

### Path options of `mutation`

A relative path that you give on the command line is relative to the working
directory. This applies to `--model`, `--history`, and `--output`. A default
path is relative to the repository at `-p`. The defaults are
`.omen/mutation-model.json` and `.omen/mutation-history.jsonl`.

### Output keys

| Removed | Replacement |
|---|---|
| `all`: analyzer name `duplicates` | `clones` |
| `complexity`: `files[].path` | `files[].file` |
| `churn`: `files[].path` and `files[].relative_path` | `files[].file` |
| `cohesion`: `classes[].path` | `classes[].file` |
| `ownership`: `files[].path` | `files[].file` |
| `graph`: `nodes[].path` | `nodes[].file` |
| `defect`: `files[].file_path` | `files[].file` |
| `tdg`: `files[].file_path` | `files[].file` |
| `search query`: `results[].file_path` | `results[].file` |
| `mutation`: `files[].path` | `files[].file` |
| `score trend`: `component_trends.<name>.Slope` | `component_trends.<name>.slope` |
| `score trend`: `component_trends.<name>.Correlation` | `component_trends.<name>.correlation` |

The `file` value of `churn` is relative to the repository root and has no `./`
prefix. The `hotspot_files` and `stable_files` lists of the `churn` summary
use the same form. The MCP tools give the same keys as the commands.

### Report artifacts

| Removed | Replacement |
|---|---|
| `duplicates.json` (`report generate`) | `clones.json` |
| `hotspots.json` (`report generate`) | `hotspot.json` |
| `--skip duplicates` (`report generate`) | `--skip clones` |
| `--skip hotspots` (`report generate`) | `--skip hotspot` |
### Configuration keys

Omen 5.0 removed or renamed the keys in this table. There is no alias. A
configuration file or an `OMEN_` variable that sets an old key gives an error
that names the new key. For example: `gate.complexity was removed in 5.0; use
complexity.gate`.

| Removed | Replacement |
|---|---|
| `[gate]` table | The `gate` key in the table of each command |
| `gate.complexity` | `complexity.gate` |
| `gate.score` | `score.gate` |
| `gate.stubs` | `stubs.gate` |
| `gate.mutation` | `mutation.gate` |
| `complexity.cyclomatic_error` | `complexity.cyclomatic_max` |
| `complexity.cognitive_error` | `complexity.cognitive_max` |
| `score.fail_under` | `score.min`. The default is 80. |
| `satd.custom_markers` | `satd.markers` |
| `exclude_built_assets` | `include_generated`. The meaning is the opposite. The default `false` gives the old behavior. |
| `duplicates.exclude_tests` | `exclude_tests` at the top level |
| `[temporal]` table, `temporal.exclude_tests` | `exclude_tests` at the top level |
| `hotspot.days` | `hotspot.since`, for example `"90d"` |
| `defect.churn_days` | `defect.since`, for example `"30d"` |
| `changes.days` | `changes.since`, for example `"30d"` |
| `churn.top`, `hotspot.top` | The `--top` flag. The default is 20 rows, as a constant in the command. |

Other changes of the configuration:

- `--config` accepts TOML only. A path that ends in `.yaml`, `.yml`, or `.json`
  is an error.
- A window is a `since` duration, such as `30d`, `6m`, or `1y`, with the
  syntax of the `--since` flag. The value `all` is valid for `churn`,
  `hotspot`, and `defect`. It is not valid for `changes`. A window of 0 is an
  error.
- `exclude_tests` now applies to `temporal` through the same key as `clones`.
- `score.min` has the explicit default 80. The `--fail-under` flag overrides
  it.

## Changed in 5.0

These changes have no compatibility shim. Each row gives the old behaviour, the
new behaviour, and the necessary change in a client.

### Symbol identifiers of `symbol` and `impact`

The commands `symbol`, `impact`, `repomap`, `context`, `graph`, and `smells`, and
the MCP tools that give the same results, read the shared index.

| Area | Before 5.0 | From 5.0 | Change in a client |
|---|---|---|---|
| `qualified_name` in the output | `file:name`. Two definitions with one name in one file had the same identifier. | The key of the symbol: `file#Container.name`, with `~2` for a second definition of the name in one container. | Do not parse the identifier. Give it back as it is. The four tools accept the two forms as input, and the other tools accept the new form. |
| `start_line` | The first line of the node, which could be an annotation. | The line of the declaration, after annotations, attributes, and decorators. | Use `start_line` with the name to select a definition. |
| `call_resolutions` of `symbol` and `get_symbol` | One entry for each called name. `basis` was always a string. | One entry for each call site, with its `line`. `basis` is `null` when no rule applied. `status` can be `external`. | Read `line`. Accept `null` for `basis`. |
| `resolution_summary` of `impact` | `unique_candidate`, `ambiguous`, `unresolved`. | Also `external`. The counts include each call site of the input files, also a call that is not in a definition. | None, unless the client rejects unknown keys. |
| A call for which only the name gives a definition | An edge to the one definition with that name in the repository. | No edge. The call has the status `ambiguous` and the basis `name_only`, and it lists each definition with the name that the caller can see. | Read `candidates` of `call_resolutions`. Use `--min-basis name_only`, or the MCP parameter `min_basis`, to get an edge for a call with one such candidate. |
| `--min-basis` of `symbol` and `impact`, `min_basis` of `get_symbol` and `impact` | Not available. | The weakest basis of a call that gives a caller or a callee. The default is `same_package`, which excludes `name_only`. | None. |
| `--ref` with `symbol` and `impact` on a local repository | The commands read the files on the disk. | The commands read the files of that commit. | None. |
| `--ref` with a command that cannot read a commit, on a local repository | The commands read the working tree and did not tell the user. | The commands `churn`, `hotspot`, `defect`, `temporal`, `ownership`, `changes`, `diff`, `tdg`, `score`, `all`, `search`, `mutation`, and `mcp` give an error. The commands that read source (`complexity`, `satd`, `stubs`, `deadcode`, `clones`, `graph`, `cohesion`, `repomap`, `smells`, `flags`, `context`, `outline`, `symbol`, `impact`) read the files of the commit. | Remove `--ref`, or check out the commit. |
| `truncated` of the MCP tools `context` and `repomap` | Only the cut of the token budget. | Also the cut of `max_symbols` and `max_risks`, with the total before the cut. | Read `truncated`. |
| `truncated` of the MCP tool `impact` | Always empty. | `/callers/*/symbols` and `/callees/*/symbols` have the number of definitions without the `depth` limit and the number in the result. | Read `truncated` to know that `depth` cut the result. |
| A key of the shared index as the `name` of `task_context` | Not applicable. The tool did not accept the key. | The tool selects the definition by the file and by the last name of the key. It does not use the container or the `~N` suffix. A file with two definitions of that name gives the `ambiguous` error. | Send the `start_line` of one choice with the `name`. |

### Commands that read the shared index

The commands `repomap`, `context`, `graph`, and `smells`, and the MCP tool
`task_context`, now read the shared index. The old call resolver and the old
import resolver do not exist.

| Area | Before 5.0 | From 5.0 | Change in a client |
|---|---|---|---|
| `qualified_name` of `repomap`, `context`, and `task_context` | `file:name`. | The key of the symbol: `file#Container.name`. | Give the identifier back as it is. |
| `kind` of `repomap` symbols | `Function` for each symbol. | `Method` for a method. | Accept `Method`. |
| `repomap` and `context` edges | A call whose only evidence was the name gave an edge to the one definition with that name. | No edge. The ranking uses the calls that have the basis `same_package` or a stronger basis. | None. Expect lower `in_degree` and `out_degree` for calls without an import. |
| `--ref` with `repomap`, `context`, `graph`, and `smells` | `repomap` and `context` read the files on the disk. | The commands read the files of that commit. | None. |
| Test files in `repomap` | The index did not hold them, thus a call from a test file did not exist. | The index holds them, but the map ignores the symbols and the calls of test files unless `skip_test_files` is false. A call that has a test file as the only other definition with a name can now resolve. | None. |
| Edges of `graph` and `smells` | The old import resolver matched the import path to a file by the stem of the path. | The module map of the shared index resolves the import. An import that more than one file can satisfy gives no edge. A Go import of a package gives an edge to each file of the package. | Expect a different edge count. Both commands still give the same edges and the same cycles. |
| `call_evidence` of `task_context` | `basis` was always a string. | `basis` can be `null`, and each entry has the `line` of the call. | Read `line`. Accept `null` for `basis`. |

### `outline` and `search` read the shared index

The command `outline`, the MCP tool `outline`, and the chunks of `search index`
now come from the definitions of the shared index.

| Area | Before 5.0 | From 5.0 | Change in a client |
|---|---|---|---|
| `classes` of `outline` | Classes and structs. Rust and Go listed only structs. | Also interfaces, traits, and enums. A Ruby module is a class. | Accept more entries. |
| `imports` of `outline` | The parser gave the paths. C# `using` was not an import. | The shared index gives each path one time, in source order. C# `using` is an import. | None. |
| Methods of a type in `outline` and in `search` | The parser found them in the body of the type, and in the Rust `impl` blocks. | The index also finds Go receiver methods, and C++ methods that a class declares and that a different file defines. | None. |
| A method of a type that another file declares, in `outline` | A C++ method such as `Shape::draw`, a Go receiver method, or a Rust `impl` method was a top-level function. | The method is in the `methods` of a `classes` entry that has the name of the receiver type. The entry has no fields, is not exported, and its lines are the lines of the methods. | Do not treat each `classes` entry as a declaration of the type. |
| `parent_name` of a search result | Rust `impl` blocks and class bodies. Go methods had no parent. | The receiver type of a Go method is the parent. | None. |
| `signature` of a search result | The first line of the declaration, with the opening brace when the line had one. | The declaration without the opening brace. | None. |
| Declarations without a body in `search` | Not indexed. | Not indexed. | None. |
| `search index` cache | The cache holds chunks that the parser made. | The cache stores an index version. A cache that an older version made is cleared, and `search index` builds all the chunks again. | None. |

### `deadcode` reads the shared index

`deadcode` takes the definitions and the call edges from the shared index.
The syntax tree gives only the attributes, the decorators, the visibility
modifiers, and the use of a function as a value.

| Area | Before 5.0 | From 5.0 | Change in a client |
|---|---|---|---|
| Definitions | One definition for each name in each file. Two methods with one name in two types were one definition. | One definition for each symbol of the index. `total_definitions` is higher when a file has two such methods. | None. |
| Declaration without a body | A trait method or a prototype was a definition. | It is not a definition. | None. |
| Calls that give an edge | Only the node kinds `call_expression`, `function_call`, and `call`. | Each call that the index finds, in all languages. | Expect fewer dead items in Java, C#, PHP, Bash, and for Rust method calls. |
| Function used as a value | An identifier that was an argument of a call gave an edge. | Each identifier that is not the target of a call gives an edge from its function, as `Spec { handler: used }` does. | Expect fewer dead items. |
| Call that the index cannot resolve | The name of the callee gave an edge to each definition with that name. | The name gives an edge only to a definition in the same group of languages that the call can see: an exported definition, a definition in the file of the call, or a Go definition. A call with a receiver does not name a free function in Go, Rust, Java, C#, C, C++, or PHP. An ambiguous call gives an edge to each candidate that obeys the same rules. | Expect more dead items. |
| Call in a callback outside of a named function | No edge. | The callee is reachable, as a call at module scope is. | Expect fewer dead items. |
| Reason `No references found in codebase` | The name was not an identifier anywhere. | No reference lists the definition as a candidate, no unresolved call has its name, and the name is not an identifier anywhere. | None. |
| Exported definition | The parser treated each Python, Ruby, PHP, C, C++, and Bash definition as exported. | The index decides. A Python name with a leading underscore, and a C or C++ `static` function, are not exported. | Expect more dead items in those languages. |
| `file` and `line` | `line` was the first line of the node. | `line` is the line of the declaration, after annotations and decorators. | None. |

### Cohesion for TSX and JSX

`cohesion` now measures the classes of `.tsx` and `.jsx` files. Before 5.0, it
skipped them.

### MCP server

`docs/MCP_CONTEXT.md` has the full contract for arguments, errors, and the
envelope.

| Area | Before 5.0 | From 5.0 | Change in a client |
|---|---|---|---|
| Unknown argument | The server ignored the argument. | The call gives an `unknown_argument` error. | Send only the arguments in the input schema of the tool. |
| Value of the wrong type, or `null` | The server used the default. | The call gives an `invalid_argument` error. | Send each value with the type in the input schema. Do not send `null`. |
| Value that is not in its enum (`direction` of `impact`, `format` of `context`) | The server used the default. | The call gives an `invalid_argument` error. | Send one of the enum values. |
| Value out of its bounds | The server used the value, or the default. | The call gives an `invalid_argument` error. | Obey the `minimum` and `maximum` in the input schema. An integer cannot be larger than 4294967295. |
| Missing required argument | JSON-RPC error `-32602`. | Tool result with `isError: true` and the code `missing_argument`. | Read `error.code` of the tool result. |
| Text of a tool error | One sentence. | JSON with an `error` object. `structuredContent` holds the same JSON. | Parse the JSON, and read `error.code`. |
| Ambiguous name in `get_symbol` and `task_context` | Success result with `ambiguous: true` and `choices`. | `ambiguous` error with the choices in `error.suggestions`. | Send the call again with the `name` and the `start_line` of one suggestion. |
| Unknown name in `get_symbol` and `task_context` | Success result with `found: false`. | `not_found` error with near names in `error.suggestions`. | Read `error.code`, not `result.found`. |
| Unknown symbol in `impact` | Empty success result with `suggestions`. | `not_found` error with the names in `error.suggestions`. | Read `error.code`. |
| `files` and `include_projects` of `search` | One string with commas. | An array of strings. | Send `["a.rs", "b.rs"]`, not `"a.rs,b.rs"`. |
| Envelope of `task_context` | Only `tool` and `result`. | The same envelope as each other tool. | None, unless the client rejects unknown keys. |
| Envelope of each tool | `tool`, `total_items`, `returned`, `offset`, `result`. | Also `has_more`, `next_offset`, `truncated`, `hints`, and `index`. | None, unless the client rejects unknown keys. |
| Tool `semantic_search` | The tool searched with TF-IDF. | The tool has the name `search`. It matches terms and does not use embeddings. | Call `search` with the same arguments. |
| Tool `semantic_search_hyde` | The tool searched with a code snippet in `hypothetical_document`. | The tool does not exist. A call gives a JSON-RPC error `-32602`. | Call `search` with the code snippet as `query`. |

These bounds are new:

- `stale_days` of `flags`: 1 to 36500.
- `min_tokens` of `clones`, `top_k` of the search tools, and `max_tokens` of
  `context`: 1 or more.
- `similarity` of `clones` and `min_score` of the search tools: 0 to 1.

#### Defaults that are now the same as the CLI

A tool argument that is absent takes the value that the related CLI command
takes: the value in the configuration, or the built-in default. Before, some
tools used a fixed value and did not read the configuration.

| Tool | Setting | Before 5.0 | From 5.0 | Change in a client |
|---|---|---|---|---|
| `churn` | `days` | 30 | `churn.since` of the configuration. The built-in default is `6m`, which is 180 days. The argument `days` is removed. | Send `since: "30d"` to keep the old window. |
| `clones` | `similarity` | 0.7 | `duplicates.min_similarity` of the configuration. The built-in default is 0.9. | Send `similarity: 0.7` to keep the old threshold. |
| `clones` | `min_tokens` | 50 | `duplicates.min_tokens` of the configuration. The built-in default is 50. | None, unless the configuration sets the value. |
| `clones` | Test code | Not read. | `exclude_tests` of the configuration applies. The new `include_tests` argument reads test code. | None, unless the configuration sets `exclude_tests = false`. |
| `changes` | Days of history | 30 | `changes.since` of the configuration. The built-in default is 30. | None, unless the configuration sets the value. |
| `satd` | Custom markers | Not read. | `satd.markers` of the configuration applies. | None, unless the configuration sets markers. |

### Default of `flags --stale-days`

`--stale-days` had the built-in default 90. That default had priority over
`[feature_flags] stale_days`, thus the configured value had no effect unless
the command got `--stale-days 0`.

| | Before 5.0 | From 5.0 |
|---|---|---|
| `flags` without `--stale-days` | 90 days. The configuration had no effect. | `[feature_flags] stale_days`. The default is 90 days. |
| `flags --stale-days 0` | The configured value, or 14 days. | An error. The value 0 is not valid. |
| `stale_days = 0` in the configuration | 14 days. | The value 0 is not valid, and the age is never 14 days. |

The value of `stale_days` in the configuration is 90 if the file does not set
it. Before 5.0, an absent value was 0, and the analyzer then used 14 days. The
MCP tool `flags` has the same rule as the flag.

No other flag has a built-in default that hides a configuration key.

### Stable order and paths in the output

These changes apply to the CLI and to the MCP server.

| Output | Before 5.0 | From 5.0 |
|---|---|---|
| `items` of `deadcode` | The sequence was different in each run. | Sorted by file, line, and name. |
| `unique_authors` of `churn` | The sequence was different in each run. | Sorted by name. |
| `coupled_classes` of `cohesion` | The sequence was different in each run. | Sorted by name. |
| `groups` and `clones` of `clones`, and each `group_id` | The sequence and the identifiers were different in each run. | The sequence of the first fragment of each group. |
| `entropy` of `changes` | The last digit was different in some runs. | The same in each run. |
| `file` of `outline --file` | An absolute path. | The path from the repository root, as without `--file`. Omen makes the two paths canonical before it compares them. A file out of the repository has its canonical absolute path. |
| `search query --min-score` below 0.3 | No effect, because 0.3 always applied. | The value applies. |
| Default of `--min-score` and of `min_score` in the search tools | 0.3. A correct result with a lower score was lost, and the score changed when other code was added. | 0. Omen never gives a symbol that has no term of the query. |

### A time window that is not valid

`churn --since`, `report generate --since`, and `[churn] since` read text that
is not a time window, such as `nonsense`, as all the history. Such text is now
an error that names the flag or the key and the value. A valid window is a
duration such as `30d`, `3m`, or `1y`, or the word `all`. The configuration
check applies when omen loads the configuration, thus each command and the MCP
server reject a configuration with an incorrect `churn.since`.
