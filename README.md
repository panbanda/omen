<div align="center">

# Omen

Call-graph reports expose `call_resolutions` (symbol) and input-wide
`resolution_summary` (impact). These distinguish unique name candidates from
ambiguous and unresolved calls. Unique candidates are not compiler-proven
bindings; excluded edges do not establish that an edit is safe. See the
[improvement standard](docs/IMPROVEMENT_STANDARD.md) and
[measured results](docs/benchmarks/README.md) for limits and regression gates.

<img src="assets/omen-logo.jpg" alt="Omen - Code Analysis CLI" width="100%">

[![Rust Version](https://img.shields.io/badge/rust-1.95%2B-orange)](https://www.rust-lang.org/)
[![License](https://img.shields.io/github/license/panbanda/omen)](https://github.com/panbanda/omen/blob/main/LICENSE)
[![CI](https://github.com/panbanda/omen/actions/workflows/ci.yml/badge.svg)](https://github.com/panbanda/omen/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/panbanda/omen)](https://github.com/panbanda/omen/releases)
[![Crates.io](https://img.shields.io/crates/v/omen-cli)](https://crates.io/crates/omen-cli)

**Your AI writes code without knowing where the landmines are.**

Omen gives AI assistants the context they need: complexity hotspots, hidden dependencies, defect-prone files, and self-admitted debt. One command surfaces what's invisible.

**Why "Omen"?** An omen is a sign of things to come - good or bad. Your codebase is full of omens: low complexity and clean architecture signal smooth sailing ahead, while high churn, technical debt, and code clones warn of trouble brewing. Omen surfaces these signals so you can act before that "temporary fix" celebrates its third anniversary in production.

</div>

---

## Features

<details>
<summary><strong>Complexity Analysis</strong> - How hard your code is to understand and test</summary>

There are two types of complexity:

- **Cyclomatic Complexity** counts the number of different paths through your code. Every `if`, `for`, `while`, or `switch` creates a new path. A function with cyclomatic complexity of 10 means there are 10 different ways to run through it. The higher the number, the more test cases you need to cover all scenarios.

- **Cognitive Complexity** measures how hard code is for a human to read. It penalizes deeply nested code (like an `if` inside a `for` inside another `if`) more than flat code. Two functions can have the same cyclomatic complexity, but the one with deeper nesting will have higher cognitive complexity because it's harder to keep track of.

**Why it matters:** Research shows that complex code has more bugs and takes longer to fix. [McCabe's original 1976 paper](https://ieeexplore.ieee.org/document/1702388) found that functions with complexity over 10 are significantly harder to maintain. [SonarSource's cognitive complexity](https://www.sonarsource.com/docs/CognitiveComplexity.pdf) builds on this by measuring what actually confuses developers.

> [!TIP]
> Keep cyclomatic complexity under 10 and cognitive complexity under 15 per function.

Omen does not measure a file of more than 1 MB, because it is usually generated. `summary.files_over_size_limit` gives the number of these files, and `summary.skipped_files` gives their names.

[docs/COMPLEXITY.md](docs/COMPLEXITY.md) gives the rules for each construct, for a function in a function, and for a closure.

</details>

<details>
<summary><strong>Self-Admitted Technical Debt (SATD)</strong> - Comments where developers admit they took shortcuts</summary>

When developers write `TODO: fix this later` or `HACK: this is terrible but works`, they're creating technical debt and admitting it. Omen finds these comments and groups them by type:

| Category    | Markers                 | What it means                                  |
| ----------- | ----------------------- | ---------------------------------------------- |
| Design      | HACK, KLUDGE, SMELL     | Architecture shortcuts that need rethinking    |
| Defect      | BUG, FIXME, BROKEN      | Known bugs that haven't been fixed             |
| Requirement | TODO, FEAT              | Missing features or incomplete implementations |
| Test        | FAILING, SKIP, DISABLED | Tests that are broken or turned off            |
| Performance | SLOW, OPTIMIZE, PERF    | Code that works but needs to be faster         |
| Security    | `XXX:`, `VULN:`, `UNSAFE:` | Known security issues. Only a tag at the start of a comment counts |

**Why it matters:** [Potdar and Shihab's 2014 study](https://ieeexplore.ieee.org/document/6976075) found that SATD comments often stay in codebases for years. The longer they stay, the harder they are to fix because people forget the context. [Maldonado and Shihab (2015)](https://ieeexplore.ieee.org/document/7332619) showed that design debt is the most common and most dangerous type.

> [!TIP]
> Review SATD weekly. If a TODO is older than 6 months, either fix it or delete it.

</details>

<details>
<summary><strong>Stubs Detection</strong> - Incomplete or placeholder implementations left unfinished</summary>

SATD is debt a developer chose to keep; a stub is work that was never finished - the kind of thing an agent or human leaves behind mid-task. Omen finds stubs via tree-sitter AST analysis (never plain string matching, so string literals containing trigger words are never false positives) and groups them by pattern type:

| Category         | Severity | What it means                                                                        |
| ----------------- | -------- | ------------------------------------------------------------------------------------- |
| `not_implemented` | High     | Explicit not-implemented idioms: `todo!()`, `raise NotImplementedError`, `throw new Error('not implemented')` |
| `elision`          | Medium   | Comments admitting skipped work: `// ... rest of the implementation`, `// placeholder`, `// your code here` |
| `empty_body`       | Medium   | A function/method with an empty body that can't legitimately be empty (non-void return type, or an elision comment inside) |

```bash
omen stubs

# Fail CI if any stub is found
omen stubs --gate error

# Only fail on high-severity stubs (todo!()-style idioms), warn on the rest
omen stubs --gate error --gate-severity high
omen stubs --gate warn
```

**Why it matters:** Unfinished work that looks complete (it compiles, it's committed) is more dangerous than code that's obviously missing - nothing signals it needs attention until it's called in production. Stubs feed into the composite health score's debt component alongside SATD, so unresolved stubs lower your repo's score just like unresolved TODOs do.

> [!TIP]
> Add `omen stubs --gate error` to CI to block merges that leave `todo!()` or `NotImplementedError` behind.

</details>

<details>
<summary><strong>Weak Tests</strong> - Tests that cannot fail on a wrong result</summary>

A green test run says little when the tests check nothing. Omen reads each test and the functions that it calls, in each of the 13 languages, and finds four kinds of weak tests:

| Kind | Example |
| ---- | ------- |
| `no_assertion` | A test with an empty body, or a test that only calls code that cannot fail |
| `tautology` | `assert!(true)`, `assertEquals(1, 1)`, `expect(true).toBe(true)` |
| `conditional_skip` | `if !path.exists() { return; }` before the assertions |
| `disabled` | `#[ignore]`, `@Disabled`, `it.skip`, `@pytest.mark.skip`, `t.Skip()` as the first statement |

```bash
omen weak-tests
omen weak-tests --changed-since main --gate error --gate-kind no_assertion --gate-kind tautology
```

Omen reports `no_assertion` and `tautology` only when it can evaluate each part of the test. A call that leaves the repository, or a construct that omen does not evaluate, gives the answer "not known". `summary.not_known` counts these tests, and they are not findings. `docs/WEAK_TESTS.md` gives the rules, the configuration, and the limits.

</details>

<details>
<summary><strong>Dead Code Detection</strong> - Code that exists but never runs</summary>

Omen finds the functions and the methods that no entry point reaches. It does not examine variables, classes, or the statements in a function.

**Why it matters:** Dead code isn't just clutter. It confuses new developers who think it must be important. It increases build times and binary sizes. Worst of all, it can hide bugs - if someone "fixes" dead code thinking it runs, they've wasted time. [Romano et al. (2020)](https://ieeexplore.ieee.org/document/8370748) found that dead code is a strong predictor of other code quality problems.

Omen does not report a test, or a function that only the runtime calls, as dead code. `docs/TEST_CODE.md` gives the rule for a test in each language and the list of these functions. Each item has `is_test`, and the items are in the order of `confidence`.

> [!TIP]
> Delete dead code. Version control means you can always get it back if needed.

</details>

<details>
<summary><strong>Git Churn Analysis</strong> - How often files change over time</summary>

Churn looks at your git history and counts:

- How many times each file was modified
- How many lines were added and deleted
- Which files change together

Files with high churn are "hotspots" - they're constantly being touched, which could mean they're:

- Central to the system (everyone needs to modify them)
- Poorly designed (constant bug fixes)
- Missing good abstractions (features keep getting bolted on)

**Why it matters:** [Nagappan and Ball's 2005 research at Microsoft](https://www.microsoft.com/en-us/research/publication/use-of-relative-code-churn-measures-to-predict-system-defect-density/) found that code churn is one of the best predictors of bugs. Files that change a lot tend to have more defects. Combined with complexity data, churn helps you find the files that are both complicated AND frequently modified - your highest-risk code.

> [!TIP]
> If a file has high churn AND high complexity, prioritize refactoring it.

</details>

<details>
<summary><strong>Code Clone Detection</strong> - Duplicated code that appears in multiple places</summary>

There are three types of clones:

| Type   | Description                                        | Example                                 |
| ------ | -------------------------------------------------- | --------------------------------------- |
| Type-1 | Exact copies (maybe different whitespace/comments) | Copy-pasted code                        |
| Type-2 | Same structure, different names                    | Same function with renamed variables    |
| Type-3 | Similar code with some modifications               | Functions that do almost the same thing |

Omen compares functions, also those in the braces of a Rust macro call such as `cfg_net! { ... }`. A file without a large function is compared as a whole.

**Why it matters:** When you fix a bug in one copy, you have to remember to fix all the other copies too. [Juergens et al. (2009)](https://ieeexplore.ieee.org/document/5070547) found that cloned code has significantly more bugs because fixes don't get applied consistently. The more clones you have, the more likely you'll miss one during updates.

> [!TIP]
> Anything copied more than twice should probably be a shared function. Aim for duplication ratio under 5%.

</details>

<details>
<summary><strong>Defect Prediction</strong> - The likelihood that a file contains bugs</summary>

Omen combines multiple signals to predict defect probability using PMAT-weighted metrics:

- **Process** metrics (churn frequency, ownership diffusion)
- **Metrics** (cyclomatic/cognitive complexity)
- **Age** (code age and stability)
- **Total** size (lines of code)

Each file gets a risk score from 0% to 100%. The complexity factor uses the largest cyclomatic complexity of a function in the file, on a percentile scale for one function. The duplication factor is the part of the lines of the file that are in a clone pair of `omen clones`, with the same configuration.

**Why it matters:** You can't review everything equally. [Menzies et al. (2007)](https://ieeexplore.ieee.org/document/4027145) showed that defect prediction helps teams focus testing and code review on the files most likely to have problems. [Rahman et al. (2014)](https://dl.acm.org/doi/10.1145/2568225.2568269) found that even simple models outperform random file selection for finding bugs.

> [!TIP]
> Prioritize code review for files with >70% defect probability.

</details>

<details>
<summary><strong>Change Risk Analysis (JIT)</strong> - Predict which commits are likely to introduce bugs</summary>

Just-in-Time (JIT) defect prediction analyzes recent commits to identify risky changes before they cause problems. Unlike file-level prediction, JIT operates at the commit level using change-scope factors from [Kamei et al. (2013)](https://ieeexplore.ieee.org/document/6341763), augmented with file-level risk signals from the software engineering research literature.

**Change-scope factors (75% of score):**

Weighted using Kamei's median logistic regression coefficients (relative ordering across projects):

| Factor  | Name                   | Weight | What it measures                           |
| ------- | ---------------------- | ------ | ------------------------------------------ |
| LA      | Lines Added            | 0.16   | More additions = more risk (strongest predictor) |
| ENTROPY | Change Entropy         | 0.14   | Scattered changes = harder to review       |
| FIX     | Bug Fix                | 0.12   | Bug fix commits indicate problematic areas |
| LD      | Lines Deleted          | 0.08   | Deletions are generally safer              |
| NF      | Number of Files        | 0.08   | More files = more coordination risk        |
| NUC     | Unique Changes         | 0.07   | More unique prior commits on files         |
| NDEV    | Number of Developers   | 0.05   | More developers on files = more risk       |
| EXP     | Developer Experience   | 0.05   | Less experience = more risk                |

**File-level risk signals (25% of score):**

| Signal              | Weight | Source                                             |
| ------------------- | ------ | -------------------------------------------------- |
| File Churn          | 0.10   | [Nagappan & Ball (2005)](https://dl.acm.org/doi/10.1145/1062455.1062514) - historical change frequency predicts defects |
| File Complexity     | 0.08   | [Zimmermann & Nagappan (2008)](https://dl.acm.org/doi/10.1145/1368088.1368161) - cyclomatic complexity is predictive but weaker than change metrics |
| Ownership Diffusion | 0.07   | [Bird et al. (2011)](https://dl.acm.org/doi/10.1145/2025113.2025119) - files with many minor contributors (no clear owner) have more defects |

Ownership diffusion is `1 - max_author_percentage`: files where no single author dominates score higher risk. This follows Bird et al.'s finding that concentrated ownership (a clear primary author) correlates with *fewer* defects, while diffuse ownership correlates with more.

**Percentile-based risk classification:**

Risk levels use percentile-based thresholds following JIT defect prediction best practices. Rather than fixed thresholds, commits are ranked relative to the repository's own distribution:

| Level  | Percentile | Meaning                                    |
| ------ | ---------- | ------------------------------------------ |
| High   | Top 5%     | P95+ - Deserve extra scrutiny              |
| Medium | Top 20%    | P80-P95 - Worth additional attention       |
| Low    | Bottom 80% | Below P80 - Standard review process        |

This approach aligns with the 80/20 rule from defect prediction research: ~20% of code changes contain ~80% of defects. It ensures actionable results regardless of repository characteristics - well-disciplined repos will have lower thresholds, while high-churn repos will have higher ones.

A window with fewer than 20 commits has the fixed thresholds 0.6 and 0.3, because a percentile of a few scores is one of those scores. A window in which most commits have the same lowest score has them too. An automated commit always has a low risk and has no part in the percentiles. `risk_thresholds.basis` is `percentile` or `absolute`. Use `omen changes --since 3m` for a wider window. See [docs/LISTS_AND_WINDOWS.md](docs/LISTS_AND_WINDOWS.md).

**Why it matters:** [Kamei et al. (2013)](https://ieeexplore.ieee.org/document/6341763) demonstrated that JIT prediction catches risky changes at commit time, before bugs propagate. Their effort-aware approach uses ranking rather than fixed thresholds, focusing limited review resources on the riskiest ~20% of commits. [Zeng et al. (2021)](https://ieeexplore.ieee.org/document/9463091) showed that simple JIT models match deep learning accuracy (~65%) with better interpretability.

> [!TIP]
> Run `omen changes` before merging PRs to identify commits needing extra review.

</details>

<details>
<summary><strong>PR/Branch Diff Risk Analysis</strong> - Assess overall risk of a branch before merging</summary>

While JIT analysis examines individual commits, diff analysis evaluates an entire branch's cumulative changes against a target branch. This gives reviewers a quick risk assessment before diving into code review.

**Usage:**

```bash
# Compare current branch against main
omen diff --target main

# Compare against a specific commit
omen diff --target abc123

# Output as markdown for PR comments
omen -f markdown diff --target main

# Check an edit before the commit
omen diff --target main --worktree

# Fail when the branch adds a problem
omen diff --target main --gate error

# Find the changed lines that no test ran
omen -f json diff --target main --coverage lcov.info
```

**The working tree:**

Without a flag, `omen diff` compares the merge base with `HEAD`. With `--worktree`, it compares the merge base with the files on disk: the staged changes, the other changes, and the files that git does not track. A file that git ignores is not in the result. The result is the one that the command gives after a commit of these files, and `worktree` is `true` in the JSON. Omen does not change the index of git or the repository.

**The gate:**

`--gate off|warn|error` counts the problems that the change adds. A problem that the base has is not one of them. The kinds are:

| Kind | What the gate counts |
| ---- | -------------------- |
| `complexity` | An added function above `cyclomatic_max` or `cognitive_max` of `[complexity]`, and a changed function above a limit when the same value also grew. |
| `stubs` | A new stub. |
| `satd` | A new debt comment. |
| `security` | A new sink, with the rule of `omen security --gate`. |

- `--gate-kind KIND` counts only that kind. Use the flag again for a second kind. `gate_kinds` in the `[diff]` table does the same.
- A function or a file that moved or has a new name is not new. Omen pairs a removed function with an added one when their text is the same, or when more than half of the lines are the same. `moved_from` of the added symbol gives the old key. A function that moved and has fewer lines in common is a new function.
- The report goes to stdout first, and the result of the gate goes to stderr. `error` exits with the status 2. When omen can read none of the changed source files, the gate says that it measured nothing, and `error` fails.

**The coverage of the changed lines:**

`--coverage FILE` reads the report of a test run. Omen does not run the tests. The formats are LCOV, LLVM-cov JSON, Istanbul JSON, coverage.py JSON, and a Go cover profile.

- Each entry of `symbols` has `executable_changed_lines`, the number of the added or changed lines that the report has as executable, and `uncovered_lines`, the lines of them that no test ran. `summary` has `executable_changed_lines` and `uncovered_changed_lines` for the lines of all the changed files. They are absent when no changed line is executable. The Markdown comment has one more column.
- `coverage.not_in_report` has the changed source files that the report does not have. Their symbols have no number: omen does not give 0% or 100%. A file that the configuration excludes, and a file without an added or changed line, are not in a list.
- `coverage.out_of_date` has the files for which the report has an executable line that is not in the file. The report is for a different content, thus the symbols have no number.
- `coverage.newer_than_report` has the files that changed after the report. Their numbers can be wrong. The time of a file on disk gives this answer, thus a checkout after the test run can also give it.
- Omen cannot find each old report. Write the report from the content that you compare: for an edit without a commit, add `--worktree`.
- The coverage is not a part of the gate.

**Change set as JSON:**

With `-f json`, `omen diff` gives the risk and the change set. The change set has `summary`, `symbols`, `files`, `new_findings`, `notes`, and `security`. The MCP tool `diff` gives the same data. Each entry of `symbols` has the state of the symbol, its signature and its complexity before and after, its direct callers, and its number of transitive callers. `test_caller_count` counts the callers that are test code, and `disabled_test_caller_count` is the number of these callers that the source disables.

`test_changes` has each test that the branch removes, and each test that the branch disables with a form such as `#[ignore]` or `it.skip`. `summary` has `tests_added`, `tests_removed`, and `tests_disabled`. A test that has a new name or a new file, but the same body, is not removed.

The order of `symbols` is the same in the JSON and in the comment:

1. A symbol that is not test code comes before a symbol that is test code.
2. A changed or removed symbol comes before an added symbol.
3. A symbol with more transitive callers comes first.
4. The key decides between two symbols that are equal in the other rules.

| Flag | Default | Meaning |
| ---- | ------- | ------- |
| `--top`, `--offset` | none | Page `symbols`. `symbols_omitted` gives the number of symbols after the page. The counts in `summary` are always complete. |
| `--max-callers` | 20 | Maximum number of `direct_callers` of one symbol. `direct_caller_count` is always complete. The value 0 removes the limit. |

```bash
omen -f json diff --target main --top 20
```

The text format gives the risk only.

**A directory of a repository:**

When `-p` is a directory of a repository, `omen diff` is for that directory only, in each format. The risk, the change set, the comment, and the "Changes since" view of `omen report generate --ref` have only the files of the directory, with paths relative to it. A file that moves into the directory is added, and a file that moves out of it is removed. A caller in a different directory is not in the result. Run the command in the root of the repository for the full branch.

**Pull-request comment:**

With `-f markdown`, `omen diff` writes a comment for a pull request. The first line is `<!-- omen:diff -->`, so a CI step can find and replace its own comment. A CI step can pipe the text into `gh pr comment --body-file -`. Omen does not call a forge API.

The comment has a summary table, a table of the changed symbols, a Mermaid call graph, and `<details>` blocks for long lists. Omen builds the index at the merge base and at `HEAD`, and compares the two by symbol key.

| Flag | Default | Meaning |
| ---- | ------- | ------- |
| `--max-bytes` | 60000 | Byte budget of the comment. The value 0 removes the limit. A value below the size of the title and the summary is an error. |
| `--max-nodes` | 30 | Maximum number of nodes in the call graph, with the "+N more" nodes. |

Limits of the comment:

- A symbol that moved to another file, or that has a new name, shows as one removal and one addition. `moved_from` in the JSON gives the old key. A file that git renamed keeps its symbols.
- The hotspot data comes from the working tree. When a tracked file has uncommitted changes, or an untracked file is not ignored, omen skips the hotspots and the comment says so. With `--worktree`, the hotspots are always present.

`omen report generate --ref REF` adds a "Changes since" view to the HTML report.

**Risk Factors:**

The diff analyzer uses the same research-backed weight model as `omen changes` (see above), combining change-scope factors with file-level signals:

| Factor | What it measures | Category |
| ------ | ---------------- | -------- |
| Lines Added | Total new code introduced | Change-scope |
| Lines Deleted | Code removed | Change-scope |
| Files Modified | Spread of changes | Change-scope |
| Commits | Number of commits in branch | Change-scope |
| Entropy | How scattered changes are | Change-scope |
| File Churn | Historical change frequency of touched files | File-level |
| File Complexity | Max cyclomatic complexity of touched files | File-level |
| Ownership Diffusion | How diffusely owned the touched files are | File-level |

**Risk Score Interpretation:**

| Score | Level | Recommended Action |
| ----- | ----- | ------------------ |
| < 0.2 | LOW | Standard review process |
| 0.2 - 0.5 | MEDIUM | Careful review, consider extra testing |
| > 0.5 | HIGH | Thorough review, ensure comprehensive test coverage |

**Example Output:**

```
Branch Diff Risk Analysis
==========================

Source:   feature/new-api
Target:   main
Base:     abc123def

Risk Score: 0.31 (MEDIUM)

Changes:
  Lines Added:    530
  Lines Deleted:  39
  Files Modified: 3
  Commits:        1

Risk Factors:
  entropy:              0.023
  lines_added:          0.140
  lines_deleted:        0.008
  num_files:            0.014
  commits:              0.007
  file_churn:           0.080
  file_complexity:      0.045
  ownership_diffusion:  0.000

File Risk:
  max_complexity:       6.78
  max_churn:            1.00
  ownership_diffusion:  0.00
```

**What to Look For:**

- **High lines added, low deleted** - New feature, needs thorough review
- **Balanced add/delete** - Refactoring, verify behavior unchanged
- **Net code reduction** - Cleanup/simplification, generally positive
- **High entropy** - Scattered changes, check for unrelated modifications
- **Many files** - Wide impact, ensure integration testing
- **High file_churn** - Touching historically volatile files that change often
- **High ownership_diffusion** - No clear owner for the touched files; ensure someone takes responsibility for review

**CI/CD Integration:**

```yaml
# Add to GitHub Actions workflow
- name: PR Risk Assessment
  run: |
    omen -f markdown diff --target ${{ github.base_ref }} >> $GITHUB_STEP_SUMMARY
```

**Why it matters:** Code review time is limited. Diff analysis helps reviewers prioritize their attention - a LOW risk PR with 10 lines changed needs less scrutiny than a MEDIUM risk PR touching 17 files. The entropy metric is particularly useful for catching PRs that bundle unrelated changes, which are harder to review and more likely to introduce bugs.

> [!TIP]
> Run `omen diff` before creating a PR to understand how reviewers will perceive your changes. Consider splitting HIGH risk PRs into smaller, focused changes.

</details>

<details>
<summary><strong>Technical Debt Gradient (TDG)</strong> - A composite "health score" for each file</summary>

TDG combines multiple metrics into a single score (0-100 scale, higher is better):

| Component             | Max Points | What it measures                        |
| --------------------- | ---------- | --------------------------------------- |
| Structural Complexity | 20         | Largest cyclomatic value of a function  |
| Semantic Complexity   | 15         | Largest nesting depth of a function     |
| Duplication           | 15         | Amount of cloned code                   |
| Coupling              | 15         | Number of different imported modules    |
| Hotspot               | 10         | Churn x complexity interaction          |
| Temporal Coupling     | 10         | Co-change patterns with other files     |
| Consistency           | 10         | Code style and pattern adherence        |
| Documentation         | 5          | Part of the lines that have a comment   |

The structural complexity loses points above a cyclomatic complexity of 30, the semantic complexity above a nesting depth of 4, and the coupling above 20 modules. The code outside the functions counts as one function. A Python docstring is a comment, and a shebang line is not. A file with a critical defect, such as `eval` of a variable or `.unwrap()` in Rust, has the score 0. Test code has no critical defect.

`critical_defects` gives the line, the kind, and the source line of each critical defect, and `critical_defects_count` gives their number. The kind is `unwrap` or `panic` (Rust), `panic` (Go), `system_exit` (Java), or the category that `omen security` gives the sink, for example `code_evaluation`. `total_reason` says that the score is 0 because of these defects, and not because of the components:

```
Total: 0
Total Reason: The score is 0 because the file has 3 critical defects (1 panic, 2 unwrap), not because of its components.
```

**Why it matters:** Technical debt is like financial debt - a little is fine, too much kills you. [Cunningham coined the term in 1992](http://c2.com/doc/oopsla92.html), and [Kruchten et al. (2012)](https://ieeexplore.ieee.org/document/6336722) formalized how to measure and manage it. TDG gives you a single number to track over time and compare across files.

> [!TIP]
> Fix files with scores below 70 before adding new features. Track average TDG over time - it should go up, not down.

</details>

<details>
<summary><strong>Dependency Graph</strong> - How your modules connect to each other</summary>

Omen builds a graph showing which files import which other files, then calculates:

- **PageRank**: Which files are most "central" (many things depend on them)
- **Betweenness**: Which files are "bridges" between different parts of the codebase
- **Coupling**: How interconnected modules are

**Why it matters:** Highly coupled code is fragile - changing one file breaks many others. [Parnas's 1972 paper on modularity](https://dl.acm.org/doi/10.1145/361598.361623) established that good software design minimizes dependencies between modules. The dependency graph shows you where your architecture is clean and where it's tangled.

> [!TIP]
> Files with high PageRank should be especially stable and well-tested. Consider breaking up files that appear as "bridges" everywhere.

</details>

<details>
<summary><strong>Hotspot Analysis</strong> - High-risk files where complexity meets frequent changes</summary>

Hotspots are files that are both complex AND frequently modified. A simple file that changes often is probably fine - it's easy to work with. A complex file that rarely changes is also manageable - you can leave it alone. But a complex file that changes constantly? That's where bugs breed.

Omen calculates the hotspot score as the product of two percentile ranks:

```
hotspot = (churn_percentile / 100) * (complexity_percentile / 100)
```

Each percentile is a rank in a different set of files:

- **Churn percentile** - The rank of the churn score of the file among the files that changed in the window. The churn score is 1 for each commit, and 1 more for each 100 changed lines. If one of ten files changed, its churn percentile is 50, not 95.
- **Complexity percentile** - The rank of the sum of the cyclomatic complexity of the functions of the file, among the files that have a complexity result. As in Tornhill, this measure grows with the size of the file.

Each row has the two values that its percentiles rank: `churn_score` and `total_complexity`, the sum of the cyclomatic complexity of the functions of the file. `avg_complexity` is the mean for one function, and the score does not use it. See [docs/LISTS_AND_WINDOWS.md](docs/LISTS_AND_WINDOWS.md).

| Hotspot Score | Severity | Action                 |
| ------------- | -------- | ---------------------- |
| >= 0.81       | Critical | Prioritize immediately |
| >= 0.64       | High     | Schedule for review    |
| >= 0.36       | Moderate | Monitor                |
| < 0.36        | Low      | Healthy                |

**Why it matters:** [Adam Tornhill's "Your Code as a Crime Scene"](https://pragprog.com/titles/atcrime/your-code-as-a-crime-scene/) introduced hotspot analysis as a way to find the most impactful refactoring targets. His research shows that a small percentage of files (typically 4-8%) contain most of the bugs. [Graves et al. (2000)](https://ieeexplore.ieee.org/document/859533) and [Nagappan et al. (2005)](https://www.microsoft.com/en-us/research/publication/use-of-relative-code-churn-measures-to-predict-system-defect-density/) demonstrated that relative code churn is a strong defect predictor.

> [!TIP]
> Start refactoring with your top 3 hotspots. Reducing complexity in high-churn files has the highest ROI.

</details>

<details>
<summary><strong>Temporal Coupling</strong> - Files that change together reveal hidden dependencies</summary>

When two files consistently change in the same commits, they're temporally coupled. This often reveals:

- **Hidden dependencies** not visible in import statements
- **Logical coupling** where a change in one file requires a change in another
- **Accidental coupling** from copy-paste or inconsistent abstractions

Omen analyzes your git history to find file pairs that change together:

| Coupling Strength | Meaning                                                 |
| ----------------- | ------------------------------------------------------- |
| > 80%             | Almost always change together - likely tight dependency |
| 50-80%            | Frequently coupled - investigate the relationship       |
| 20-50%            | Moderately coupled - may be coincidental                |
| < 20%             | Weakly coupled - probably independent                   |

Each pair has a `dependency`, which tells what omen knows about an edge between the two files:

| `dependency` | Meaning                                                                                          |
| ------------ | ------------------------------------------------------------------------------------------------ |
| `import`     | One file imports, includes, or loads the other one, or a Rust path names its module              |
| `call`       | One file calls the other one without an import, for example in a Go package                      |
| `module`     | One file only declares the other one as its module, as Rust `mod name;` does                     |
| `none`       | omen read the two files and resolves no edge between them                                        |
| `unknown`    | omen cannot tell, for example for a deleted file, a lock file, or an import with two candidates |

A pair with `none` and without a test file is a hidden coupling. `hidden_couplings` in the summary gives their number, and `omen temporal --hidden-only` lists only these pairs. `none` means "no edge that omen resolves". It does not prove that the files are independent. See [docs/LISTS_AND_WINDOWS.md](docs/LISTS_AND_WINDOWS.md#the-dependency-of-a-coupling).

**Why it matters:** [Ball et al. (1997)](https://www.researchgate.net/publication/2791666_If_Your_Version_Control_System_Could_Talk) first studied co-change patterns at AT&T and found they reveal architectural violations invisible to static analysis. [Beyer and Noack (2005)](https://www.semanticscholar.org/paper/Clustering-software-artifacts-based-on-frequent-Beyer-Noack/1afc4eeb182d92631c3ce400e6999eebbca71c12) showed that temporal coupling predicts future changes - if files changed together before, they'll likely change together again.

> [!TIP]
> Run `omen temporal --hidden-only`. If two of these files have >50% temporal coupling, consider extracting a shared module or merging them.

</details>

<details>
<summary><strong>Code Ownership/Bus Factor</strong> - Knowledge concentration and team risk</summary>

Bus factor asks: "How many people would need to be hit by a bus before this code becomes unmaintainable?" Low bus factor means knowledge is concentrated in too few people.

Omen uses git blame to calculate:

- **Primary owner** - Who wrote most of the code
- **Ownership ratio** - What percentage one person owns
- **Contributor count** - How many people have touched the file
- **Bus factor** - The smallest number of contributors that together own 50% of the lines

| Ownership of the file                                             | Risk Level | What it means             |
| ----------------------------------------------------------------- | ---------- | ------------------------- |
| One contributor, or one contributor owns 80% or more              | High       | Single point of failure   |
| Two contributors, or one contributor owns 60% or more             | Medium     | Limited knowledge sharing |
| Three or more contributors, and each contributor owns less than 60% | Low        | Healthy distribution      |

**Why it matters:** [Bird et al. (2011)](https://ieeexplore.ieee.org/document/6032488) found that code with many minor contributors has more bugs than code with clear ownership, but code owned by a single person creates organizational risk. The sweet spot is 2-4 significant contributors per module. [Nagappan et al. (2008)](https://www.microsoft.com/en-us/research/publication/the-influence-of-organizational-structure-on-software-quality/) showed that organizational metrics (like ownership) predict defects better than code metrics alone.

> [!TIP]
> Files with >80% single ownership should have documented knowledge transfer. Critical files should have at least 2 people who understand them.

</details>

<details>
<summary><strong>CK Metrics</strong> - Object-oriented design quality measurements</summary>

The Chidamber-Kemerer (CK) metrics suite measures object-oriented design quality:

| Metric | Name                        | What it measures             | Threshold |
| ------ | --------------------------- | ---------------------------- | --------- |
| WMC    | Weighted Methods per Class  | Sum of method complexities, with C# accessors and operators and PHP property hooks | < 20      |
| CBO    | Coupling Between Objects    | Number of other classes used | < 10      |
| RFC    | Response for Class          | Methods that can be invoked  | < 50      |
| LCOM   | Lack of Cohesion in Methods | Methods not sharing fields   | < 3       |
| DIT    | Depth of Inheritance Tree   | Inheritance chain length     | < 5       |
| NOC    | Number of Children          | Direct subclasses            | < 6       |

**LCOM (Lack of Cohesion)** is particularly important. Low LCOM means methods in a class use similar instance variables - the class is focused. High LCOM means the class is doing unrelated things and should probably be split.

Two methods share a field also when they read it through the class: `cls.n` in Python, `self::$n` in PHP, or `Name.n` in Java, C#, JavaScript, and TypeScript. A parameter of a C# primary constructor and an assignment in the body of a Python class are fields. A Rust path such as `Kind::Empty` couples a class to `Kind`, and a class does not couple to itself.

DIT and NOC follow each base type to its definition, with the imports of the file. Two classes with the same name are two classes, but a Ruby class that a file opens again and the parts of a C# partial class are one class. `Result` and `Result<T>` are two classes in C#. In C#, Java, and PHP, a type of a namespace or a package that the file does not use is not a base type. A nested type is a base type only where its name is in scope, and the body of a Java or C# class has the nested types that the class inherits. The global usings of a C# project come from its `global using` directives and from the `Using` items of its project files. See [Scoped resolution](docs/SCOPED_RESOLUTION.md#base-types) for the limits. A base type that omen cannot find, or that can be more than one class, is a root of the inheritance tree.

**Why it matters:** [Chidamber and Kemerer's 1994 paper](https://ieeexplore.ieee.org/document/295895) established these metrics as the foundation of OO quality measurement. [Basili et al. (1996)](https://ieeexplore.ieee.org/document/544352) validated them empirically, finding that WMC and CBO strongly correlate with fault-proneness. These metrics have been cited thousands of times and remain the standard for OO design analysis.

> [!TIP]
> Classes violating multiple CK thresholds are candidates for refactoring. High WMC + high LCOM often indicates a "god class" that should be split.

</details>

<details>
<summary><strong>Repository Map</strong> - PageRank-ranked symbol index for LLM context</summary>

Repository maps provide a compact summary of your codebase's important symbols, ranked by structural importance using PageRank. This is designed for LLM context windows - you get the most important functions and types first.

For each symbol, the map includes:

- **Name and kind** (function, class, method, interface)
- **File location** and line number
- **Signature** for quick understanding
- **PageRank score** based on how many other symbols depend on it
- **In/out degree** showing dependency connections

**Why it matters:** LLMs have limited context windows. Stuffing them with entire files wastes tokens on less important code. PageRank, [developed by Brin and Page (1998)](https://snap.stanford.edu/class/cs224w-readings/Brin98Anatomy.pdf), identifies structurally important nodes in a graph. Applied to code, it surfaces the symbols that are most central to understanding the codebase.

**Scalability:** Omen uses a sparse power iteration algorithm for PageRank computation, scaling linearly with the number of edges O(E) rather than quadratically with nodes O(V^2). This enables fast analysis of large monorepos with 25,000+ symbols in under 30 seconds.

**Example output:**

```
# Repository Map (Top 20 symbols by PageRank)

## parser.ParseFile (function) - pkg/parser/parser.go:45
  PageRank: 0.0823 | In: 12 | Out: 5
  func ParseFile(path string) (*Result, error)

## models.TdgScore (struct) - pkg/models/tdg.go:28
  PageRank: 0.0651 | In: 8 | Out: 3
  type TdgScore struct
```

> [!TIP]
> Use `omen repomap --top 50` for the 50 highest-ranked symbols, or `omen context --max-tokens 8000` for broader agent context.

</details>

<details>
<summary><strong>Feature Flag Detection</strong> - Find and track feature flags across your codebase</summary>

Feature flags are powerful but dangerous. They let you ship code without enabling it, run A/B tests, and roll out features gradually. But they accumulate. That "temporary" flag from 2019 is still in production. The flag you added for a one-week experiment is now load-bearing infrastructure.

Omen detects feature flag usage across popular providers:

| Provider     | Languages                | What it finds                                  |
| ------------ | ------------------------ | ---------------------------------------------- |
| LaunchDarkly | JS/TS                    | `variation()`, `boolVariation()` calls         |
| Split        | JS/TS                    | `getTreatment()` calls                         |
| Unleash      | JS/TS, Python            | `isEnabled()`, `is_enabled()` calls            |
| Flipper      | Ruby                     | `Flipper[:flag]`, `enabled?()` calls           |
| ENV-based    | Ruby, JS/TS, Python      | `ENV["FEATURE_*"]`, `process.env.FEATURE_*`    |

Additional providers can be added via custom tree-sitter queries in your `omen.toml` configuration.

For each flag, Omen reports:

- **Flag key** - The identifier used in code
- **Provider** - Which SDK is being used
- **References** - All locations where the flag is checked
- **Staleness** - When a commit of `HEAD` first added a reference to the flag, and when a commit last added or removed one. The text of the key in a different place, such as a README file, does not count.

**Custom providers:** For in-house feature flag systems, define custom tree-sitter queries in your `omen.toml`:

```toml
[[feature_flags.custom_providers]]
name = "feature"
languages = ["ruby"]
query = '''
(call
  receiver: (constant) @receiver
  (#eq? @receiver "Feature")
  method: (identifier) @method
  (#match? @method "^(enabled\\?|get_feature_flag)$")
  arguments: (argument_list
    .
    (simple_symbol) @flag_key))
'''
```

The capture `@flag_key` (or `@key`) is the key of the flag. A provider or a language that does not exist, a query that compiles for none of its languages, and a query without that capture are errors. If the query compiles only for some of the languages in the list, Omen writes a warning for each of the other languages and finds no flags in them.

**Why it matters:** [Meinicke et al. (2020)](https://dl.acm.org/doi/10.1145/3379597.3387463) studied feature flags across open-source projects and found that flag ownership (the developer who introduces a flag also removes it) correlates with shorter flag lifespans, helping keep technical debt in check. [Rahman et al. (2018)](https://link.springer.com/article/10.1007/s10664-018-9639-0) studied Google Chrome's 12,000+ feature toggles and found that while they enable rapid releases and flexible deployment, they also introduce technical debt and additional maintenance burden. Regular flag audits prevent your codebase from becoming a maze of unused toggles.

> [!TIP]
> Audit feature flags monthly. Remove flags older than 90 days for experiments, 14 days for release flags. Track flag staleness in your CI pipeline.

</details>

<details>
<summary><strong>Repository Score</strong> - Composite health score (0-100)</summary>

Omen computes a composite repository health score (0-100) that combines multiple analysis dimensions. This provides a quick overview of codebase quality and enables quality gates in CI/CD.

**Score Components:**

| Component       | Weight | What it measures                                   |
| --------------- | ------ | -------------------------------------------------- |
| Complexity      | 25%    | % of functions exceeding complexity thresholds     |
| Duplication     | 20%    | Code clone ratio with non-linear penalty curve     |
| SATD            | 10%    | Severity-weighted TODO/FIXME density, plus unresolved stubs (`todo!()`, `NotImplementedError`, etc.) |
| TDG             | 15%    | Technical Debt Gradient composite score            |
| Coupling        | 10%    | Cyclic deps, SDP violations, and instability       |
| Smells          | 5%     | Architectural smells relative to codebase size     |
| Cohesion        | 15%    | Class cohesion (LCOM) for OO codebases             |

A component without data has no part in the score. For example, code without classes has no cohesion. `skipped_components` names each such component with the reason, and the other weights keep their ratio. When no component has data, the command gives an error and no score.

**Normalization Philosophy:**

Each component metric is normalized to a 0-100 scale where higher is always better. The normalization functions are designed to be:

1. **Fair** - Different metrics with similar severity produce similar scores
2. **Calibrated** - Based on industry benchmarks from SonarQube, CodeClimate, and CISQ
3. **Non-linear** - Gentle penalties for minor issues, steep for severe ones
4. **Severity-aware** - Weight items by impact, not just count

For example, SATD (Self-Admitted Technical Debt) uses severity-weighted scoring:
- Critical (a tag such as `XXX:` or `VULN:` at the start of a comment): 4x weight
- High (FIXME, BUG): 2x weight
- Medium (HACK, REFACTOR): 1x weight
- Low (TODO, NOTE): 0.25x weight

This prevents low-severity items (like documentation TODOs) from unfairly dragging down scores.

TDG (Technical Debt Gradient) provides a complementary view by analyzing structural complexity, semantic complexity, duplication patterns, and coupling within each file.

**Usage:**

```bash
# Compute repository score
omen score

# JSON output for CI integration
omen -f json score
```

**Adjusting thresholds:**

Achieving a score of 100 is nearly impossible for real-world codebases. Set realistic thresholds in `omen.toml` based on your codebase:

```toml
[score]
min = 70.0

# Gate mode: "off", "warn", or "error". The `--gate` flag overrides the value.
gate = "error"
```

A gated command writes its normal report to stdout in each gate mode. The gate writes the violations to stderr. `warn` exits with status 0, and `error` exits with status 2. A gate that can read none of the source files in its scope fails: it measured nothing.

Run `omen score` to see your current scores, then set thresholds slightly below those values. Gradually increase them over time.

**Enforcing on commit with [Lefthook](https://github.com/evilmartians/lefthook):**

Add to `lefthook.yml`:

```yaml
pre-push:
  commands:
    omen-score:
      run: omen score --gate error
```

This prevents pushing code that fails your quality thresholds.

**Why it matters:** A single health score enables quality gates, tracks trends over time, and provides quick codebase assessment. The weighted composite ensures that critical issues (defects, complexity) have more impact than cosmetic ones.

> [!TIP]
> Start with achievable thresholds and increase them as you improve your codebase. Duplication is often the hardest metric to improve in legacy code.

</details>

### Semantic Search

Natural language code discovery

Search your codebase by meaning, not just keywords. Omen uses a TF-IDF engine with sublinear TF, smooth IDF, and bigram tokenization to find semantically similar code from natural language queries. No external models, no API keys, no GPU required.

```bash
# Search for code. The command makes the index, or updates it, before the search
omen search query "database connection pooling"
omen search query "error handling middleware" --top 20
omen search query "error handling middleware" --top 20 --offset 20
omen search query "validation" --min-score 0.1
omen search query "authentication" --files src/auth/session.rs,src/middleware/auth.rs

# Cross-repo search. The command also updates the index of the other project
omen search query "retry logic" --include-project /path/to/other-repo

# Search in the types: classes, structs, interfaces, traits, enums, and aliases
omen search query "retry policy" --kind type

# Remove complex functions and test code
omen search query "parse config" --max-complexity 10 --exclude-tests

# Update the index without a search, or build all of it again
omen search index
omen search index --force
```

**How it works:**

1. **Symbol extraction** - Extracts functions and types from your codebase using tree-sitter. A type has one document with its documentation, its declaration, and the names of its members, without the bodies of its methods
2. **AST-aware chunking** - Splits long functions at statement boundaries so each chunk is focused and self-contained. Parent type context (class, struct, impl) is preserved.
3. **TF-IDF indexing** - Builds a sparse vector index with L2-normalized cosine similarity.
4. **Incremental updates** - Each query first compares the hash of each file with the index and reads only the files that changed. Thus the results always agree with the present files.
5. **Deduplication** - Each symbol appears once in results (best-scoring chunk wins)
6. **Two lists** - `results` has functions, or types with `--kind type`. The two are never in one list, thus a type does not change the rank of a function
7. **Fallback** - The search compares full words. Only when no function has a word of the query, it compares the parts of the identifiers, so `real` finds `doubledReal`, and it gives the types that agree in `types`. `match` and `types_match` give the terms that it compared: `words` or `identifier_parts`

Queries return at most 10 results by default and discard each symbol that has no term of the query. Use `--min-score` to set a higher limit. The index is stored in `.omen/search.db`. `search index --force` replaces the full index in one step, thus a query at the same time is correct. A query writes a line on stderr only when it has files to update. When omen cannot write the file, as in a read-only directory, it makes the index of that search in memory, gives the same results, and writes a warning on stderr. Each result has `is_test`, and `--exclude-tests` removes test code and adds `tests_excluded`.

**Features:**

- **Snippet queries** - Use a code snippet as the query. The search compares its words and its pairs of adjacent words.
- **Complexity filtering** - Exclude high-complexity functions from results (`--max-complexity`, `max_complexity` in MCP)
- **Multi-repo search** - Query across multiple project indexes with unified IDF scoring (`--include-project`)
- **Per-function metrics** - Results include cyclomatic and cognitive complexity when available

**Measuring search performance**

The first query builds any missing index. Later CLI queries still check file hashes
and rank the indexed symbols. Time a full rebuild separately from a query on an
unchanged checkout. Use the same release binary and repository for both.

```bash
time omen search index --force
time omen search query "validate user input"
```

| Metric | Value |
|---|---|
| Storage | SQLite in `.omen/search.db` |
| Dependencies | Zero external (pure Rust TF-IDF) |

**Why it matters:** Traditional grep/ripgrep finds exact matches. This search ranks each function by the words of its name, its path, and its body. Ask for "validate user input" and find the functions that have these words, the best first. It does not know synonyms: a function that has no word of the query is not a result.

> [!TIP]
> The first query in a large codebase builds the full index. Run `omen search index` ahead of time, for example in CI, to make that query fast.

<details>
<summary><strong>Mutation Testing</strong> - Test suite effectiveness through code mutation</summary>

Mutation testing measures how well your test suite catches bugs by introducing small changes (mutations) to your code and checking if tests fail. A "killed" mutant means tests caught the bug; a "surviving" mutant means a bug could slip through.

**21 Mutation Operators:**

| Category | Operators | What they mutate |
|----------|-----------|------------------|
| Core | CRR, ROR, AOR, COR, UOR | Literals, relational ops, arithmetic, conditionals, unary |
| Advanced | SDL, RVR, BVO, BOR, ASR | Statement deletion, return values, boundaries, bitwise, assignment |
| Rust | RustOption, RustResult, RustBorrow | Option and Result handling, borrow semantics |
| Go | GER, GNR | Error handling, nil checks |
| TypeScript, JavaScript | TER, TOR | `===`/`==`, optional chaining |
| Python | PIR, PCR | `is`/`==`, comprehensions |
| Ruby | RNR, RSM | nil handling, symbol/string conversion |

`--mode` selects the operators: `all` (the default) has CRR, ROR, and AOR, `fast` has ROR and AOR, and `thorough` has each operator. `--operators` gives the names and replaces the mode. An unknown name is an error.

**How a run works:**

1. Omen copies the checkout into the temporary directory, one copy for each worker. It does not write to your checkout. The copy has the files that git ignores, for example `node_modules`, but not the cache directories with a `CACHEDIR.TAG` file, for example `target`. Thus the first build in each copy is a full build.
2. Omen runs the build command and the test command in each copy, without a mutant. If one fails, the run stops with an error.
3. Each worker puts one mutant at a time in its copy, runs the two commands, and restores the file. Each content of the file has a modification time in a different second, thus a cache or a build tool that compares times and sizes sees each change. When the tests are fast, this time can be in the future.

A mutant is `killed` if the test command fails and `survived` if it passes. A mutant that the build command does not accept is a build error (`error`). Code in tests, for example a `#[cfg(test)]` module, does not get mutants.

- **Build command** - If you give no `--test-command`, omen detects the test command, and also the build command for Cargo, Go, Maven, Gradle, and .NET. If you give `--test-command`, also give `--build-command` for a compiled language. Without it, a mutant that does not compile counts as killed.
- **Parallel execution** - `--jobs N` starts N workers. The default is 1.
- **Coverage** - `--coverage FILE` keeps only the mutants on lines that ran. The formats are LCOV, LLVM-cov JSON, Istanbul JSON, coverage.py JSON, and a Go cover profile. The report has the number of the other mutants in `uncovered`.
- **Incremental mode** - `--incremental` keeps only the mutants in files that changed since the merge base of `HEAD` and the default branch. `--base-ref REF` replaces the default branch. The report has the number of the other mutants in `unchanged`. If git finds no merge base, for example in a shallow clone, the run stops with an error.
- **Equivalent mutants** - `--skip-equivalent` does not test the mutants in log calls, in print calls, and in code that does not run. This is an estimate: a test can kill such a mutant. Thus the option is off by default. The report has the number in `equivalent`.

The tests must read the code relative to their working directory. If they read it from an absolute path, they do not see the mutants, and omen gives a warning when no mutant is killed. For example, a configured CMake build directory has absolute paths.

For Python, omen records which files the tests import in the run without a mutant. If they import a file with a mutant from your checkout, for example through an editable installation (`pip install -e`, `uv sync`), omen puts the directories of the copy first in `PYTHONPATH` and runs the tests again. If they still import the file from your checkout, the run stops with an error and gives no score. If omen does not see an import of a file and no mutant in the file is killed, it gives a warning that names the file: the file has no test, or the tests read an installed package, or they run Python with `-I` or `-E`.

**Usage:**

```bash
# Generate mutants (dry run) with default operators (CRR, ROR, AOR)
omen mutation --dry-run

# Run mutation testing with all operators
omen mutation --mode thorough

# Fast mode (excludes operators that produce more equivalent mutants)
omen mutation --mode fast

# Use only the named operators
omen mutation --operators COR,SDL

# Give the test command and the build command
omen mutation --test-command "cargo test --lib" --build-command "cargo test --lib --no-run"

# Run with coverage data to skip untested code
omen mutation --coverage coverage.json

# Incremental mode for CI - only test changed files
omen mutation --incremental --base-ref origin/main

# Test 8 mutants in parallel, each in its own copy of the checkout
omen mutation --jobs 8

# Write the full JSON report to a file
omen mutation --output mutation.json

# Filter to specific files
omen mutation --glob "src/analyzers/*.rs"

# Analyze a dirty working tree (review the changes first)
omen mutation --allow-dirty
```

By default mutation testing refuses to run with uncommitted changes, because the results are then not for a commit. Use `--allow-dirty` to test the files as they are.

**ML-Based Prediction:**

Omen includes an ML model that learns from your mutation testing history to predict which mutants will survive. This enables two optimizations:

1. **Skip obvious kills** - Don't waste time testing mutants the model is confident will be caught
2. **Better equivalent detection** - Learn which patterns in your codebase produce equivalent mutants

```bash
# Record results to history file for later training
omen mutation --record

# Train the model from accumulated history
omen mutation train

# Use trained model to skip high-confidence kills (saves time)
omen mutation --skip-predicted 0.95

# Use a custom model path
omen mutation --model path/to/model.json
```

**Training Workflow:**

1. **Collect data**: Run `omen mutation --record` on your codebase. Each mutant's outcome (killed/survived) is appended to `.omen/mutation-history.jsonl`, also when the gate fails, along with:
   - Mutant details (operator, location, original/mutated code)
   - Source context (5 lines before/after the mutation)
   - Execution time

2. **Train model**: Run `omen mutation train` to train the predictor. The model learns:
   - Operator-specific kill rates for your codebase
   - Feature weights correlating code patterns with survival

3. **Use predictions**: Future runs automatically load `.omen/mutation-model.json`. Use `--skip-predicted 0.9` to skip mutants with >90% predicted kill probability.

**Example CI workflow:**
```bash
# Weekly: full run with recording
omen mutation --record --mode thorough

# After accumulating history: train model
omen mutation train

# Daily CI: fast run using predictions
omen mutation --incremental --skip-predicted 0.95
```

> [!NOTE]
> The `.omen/` directory is gitignored by default. If you want to share the trained model across your team, remove `.omen/mutation-model.json` from your `.gitignore`.

**Gate:**

`--gate error` fails when the mutation score is below `--min-score`. The gate does not apply when the options or the scope left no mutant to run: a `--dry-run`, an `--incremental` run without mutants, a run in which `--skip-predicted` and `--skip-equivalent` removed each mutant, or a scope whose files have no mutant. Omen writes the reason to stderr. The gate fails when each mutant is a build error or a timeout, or has no coverage.

**Mutation Score:**

The mutation score measures test suite effectiveness. A timeout, a build error, and a mutant that did not run have no effect on it:

```
mutation_score = killed_mutants / (killed_mutants + survived_mutants)
```

| Score | Quality | Meaning |
|-------|---------|---------|
| > 80% | Excellent | Strong test suite that catches most bugs |
| 60-80% | Good | Reasonable coverage, some gaps to address |
| 40-60% | Moderate | Significant testing gaps |
| < 40% | Poor | Tests miss many potential bugs |

**Why it matters:** Code coverage tells you what code runs during tests, but not whether tests actually verify behavior. A function can have 100% coverage yet 0% mutation score if assertions are missing. [Jia and Harman (2011)](https://ieeexplore.ieee.org/document/5487526) showed that mutation testing correlates strongly with fault detection. [Papadakis et al. (2019)](https://ieeexplore.ieee.org/document/8532419) demonstrated it outperforms other test adequacy criteria.

> [!TIP]
> Start with `--mode fast` on CI for quick feedback, and run `--mode thorough` periodically for comprehensive analysis. Use `--coverage` to avoid wasting time on untested code.

</details>

<details>
<summary><strong>MCP Server</strong> - LLM tool integration via Model Context Protocol</summary>

Omen includes a Model Context Protocol (MCP) server that exposes all analyzers as tools for LLMs like Claude. This enables AI assistants to analyze codebases directly through standardized tool calls.

**Available tools:**

- `context` - Agent-oriented repository overview and navigation hints
- `outline` - Token-cheap imports, classes, and function outline
- `complexity` - Cyclomatic and cognitive complexity
- `satd` - Self-admitted technical debt detection
- `stubs` - Incomplete/placeholder implementation detection (read-only; does not gate)
- `weak_tests` - Tests that cannot fail on a wrong result (read-only; does not gate)
- `deadcode` - Unused functions and methods
- `churn` - Git file change frequency
- `clones` - Code clones detection
- `defect` - File-level defect probability (PMAT)
- `changes` - Commit-level change risk (JIT)
- `diff` - Branch diff risk analysis
- `tdg` - Technical Debt Gradient scores
- `graph` - Dependency graph generation
- `hotspot` - High churn + complexity files
- `temporal` - Files that change together
- `ownership` - Code ownership and bus factor
- `cohesion` - CK OO metrics
- `repomap` - PageRank-ranked symbol map
- `smells` - Architectural smell detection
- `flags` - Feature flag detection and staleness
- `score` - Composite health score (0-100)
- `search` - Find symbols by a description or a code snippet
- `get_symbol` - Source, signature, location, relationships, and complexity for one symbol
- `task_context` - Bounded context for one definition, with a byte budget
- `impact` - Transitive caller/callee blast-radius analysis
- `security` - Sinks, entry points, and the paths between them

The server validates the arguments of each call against the input schema of the tool. An unknown argument, a value of the wrong type, a value out of its bounds, and a value that is not in its enum are errors. The server does not replace an incorrect value with a default.

Each tool gives compact JSON in the same envelope: `tool`, `total_items`, `returned`, `offset`, `has_more`, `next_offset`, `truncated`, `hints`, `index`, and `result`. `git_skipped_reason` is present when an analyzer ran without git data. Each tool accepts `limit` (default 50) and `offset` (default 0), but not `task_context`, which has a byte budget. When `has_more` is `true`, send the same call with `offset` set to `next_offset`. `context` with `format: "markdown"` gives text without an envelope.

A failure of a tool is a result with `isError: true` and a structured `error` object with a `code`, such as `invalid_argument`, `not_found`, or `ambiguous`. See [docs/MCP_CONTEXT.md](docs/MCP_CONTEXT.md) for the full contract.

**Why it matters:** LLMs work best when they have access to structured tools rather than parsing unstructured output. MCP provides a standard interface for Claude Desktop and other compatible assistants, while pagination keeps large results within context budgets.

> [!TIP]
> Configure omen as an MCP server in your AI assistant to enable natural language queries like "find the most complex functions" or "show me technical debt hotspots."

</details>

<div align="center">
<img src="assets/omen-context.jpg" alt="Code Only vs Omen Context" width="100%">
</div>

## Supported Languages

Go, Rust, Python, TypeScript, JavaScript, TSX/JSX, Java, C, C++, C#, Ruby, PHP, Bash (and other languages supported by tree-sitter)

## Installation

### Homebrew (macOS/Linux)

```bash
brew install panbanda/brews/omen
```

### Cargo Install

```bash
cargo install omen-cli
```

### Docker

```bash
# Pull the latest image
docker pull ghcr.io/panbanda/omen:latest

# Run analysis on current directory
docker run --rm -v "$(pwd):/repo" ghcr.io/panbanda/omen:latest -p /repo all

# Run specific analyzer
docker run --rm -v "$(pwd):/repo" ghcr.io/panbanda/omen:latest -p /repo complexity

# Get repository score
docker run --rm -v "$(pwd):/repo" ghcr.io/panbanda/omen:latest -p /repo score
```

Multi-arch images are available for `linux/amd64` and `linux/arm64`. The image contains `git`, which the history analyzers need.

### Download Binary

Download pre-built binaries from the [releases page](https://github.com/panbanda/omen/releases). The Linux binaries need glibc 2.28 or later, for example Debian 10, Ubuntu 20.04, or RHEL 8.

### Build from Source

```bash
git clone https://github.com/panbanda/omen.git
cd omen
cargo build --release
# Binary at target/release/omen
```

## Quick Start

```bash
# Run all analyzers (Markdown by default; use -f json for JSON)
omen all
omen -f json all

# Check out the analyzers
omen --help

# Minify JSON onto one line
omen -f json score --compact

# Each list is in rank order: --top gives the rows with the most risk.
omen defect --top 10
omen complexity --top 20

# Do not list the rows that are test code
omen defect --top 10 --exclude-tests

# Only the rows of the changed files, with new files that git does not track
omen deadcode --changed-since main
omen clones --glob 'src/api/**'

# The flags -p, -f, -c, -v, -j, and --compact are global.
# Put them before or after the subcommand.
omen score -p ./service -f json

# Include rustc dead-code diagnostics; cargo check executes build scripts,
# so use this only on trusted repositories
omen deadcode --cargo-check

# SARIF 2.1.0 for a code scanning service
omen -f sarif complexity --max-cyclomatic 15
```

`--changed-since`, `--glob`, and `--exclude` select the rows of the report. An analyzer whose result depends on other files still reads all files: a function that only an unchanged file calls is not dead, and a new copy of an unchanged function is a clone. See [the filters of the files](docs/LISTS_AND_WINDOWS.md#the-filters-of-the-files).

When a repository has source files that omen does not support, or files with a syntax error, each report names them in `not_analyzed`, and a line on stderr says so. An empty report is thus not a clean report by mistake.

`-p` can be a directory of a repository. The analysis then reads only that directory, and its paths are from that directory. This is also true for `omen diff` and for `omen report generate --ref`: they have only the changes in that directory. The configuration is that of the directory, and omen does not read the `omen.toml` of the repository root.

`-f sarif` gives one result for each finding: a debt comment, a stub, an unused definition, a clone, a smell, a flag, a class with a violation, a mutant that survived, a weak test, a search result, a sink, or a critical defect of `tdg`. `omen -f sarif diff` gives the new stubs, debt comments, and sinks of the branch. For `complexity`, a finding is a function above `--max-cyclomatic`, `--max-cognitive`, or the limits of the configuration. A command without findings, such as `outline` or `symbol`, gives a report without results and a note on stderr.

Each kind of finding has its own rule id, thus a code scanning service can filter one kind or change its severity. The report has only the rules that occur:

| Command | Rule id |
| ------- | ------- |
| `complexity` | `omen.complexity` |
| `satd` | `omen.satd.<category>`, for example `omen.satd.design` |
| `stubs` | `omen.stub.not_implemented`, `omen.stub.elision`, `omen.stub.empty_body` |
| `deadcode` | `omen.deadcode.<kind>`, for example `omen.deadcode.function` |
| `clones` | `omen.clone` |
| `cohesion` | `omen.cohesion` |
| `smells` | `omen.smell.<type>`, for example `omen.smell.cyclic_dependency` |
| `flags` | `omen.flag` |
| `mutation` | `omen.mutant` |
| `security` | `omen.security.<category>`, for example `omen.security.code_evaluation` |
| `tdg` | `omen.tdg.unwrap`, `omen.tdg.panic`, `omen.tdg.system_exit`, or the rule of `security` for a sink |
| `weak-tests` | `omen.weak_tests.<kind>` |
| `search query` | `omen.search` |
| `diff` | The rules of `stubs`, `satd`, and `security` |

`all` uses the same ids. When `security` and `tdg` find the same sink, `all` gives one result.

The top-level commands are `complexity`, `satd`, `stubs`, `weak-tests`, `deadcode`, `churn`, `clones`, `defect`, `changes`, `diff`, `tdg`, `graph`, `hotspot`, `temporal`, `ownership`, `cohesion`, `repomap`, `smells`, `flags`, `score`, `mcp`, `all`, `context`, `report`, `search`, `mutation`, `outline`, `impact`, `symbol`, `security`, `eval`, and `benchmark`. Run `omen <command> --help` for that command's current options.

## Remote Repository Scanning

Analyze any public GitHub repository without cloning it manually:

```bash
# GitHub shorthand
omen -p facebook/react complexity
omen -p kubernetes/kubernetes satd

# With specific ref (branch, tag, or commit SHA)
omen -p agentgateway/agentgateway --ref v0.1.0 all
omen -p owner/repo --ref feature-branch all

# Full URLs
omen -p github.com/golang/go all
omen -p https://github.com/vercel/next.js all

# Shallow clone for faster analysis (static analyzers only)
omen -p facebook/react --shallow all
```

Omen clones to a temp directory, runs analysis, and cleans up automatically. The `--shallow` flag uses `git clone --depth 1` for faster clones but disables git-history-based analyzers (churn, ownership, hotspot, temporal coupling, changes).

## Configuration

Automatic configuration discovery loads TOML from `omen.toml` and then `.omen/omen.toml` under the directory that `-p` gives. An explicit `--config <PATH>` accepts TOML only. A path that ends in `.yaml`, `.yml`, or `.json` is an error. `OMEN_` environment variables override file values; use a double underscore for nested keys, such as `OMEN_COMPLEXITY__CYCLOMATIC_MAX=25`.

The accepted top-level keys are `exclude`, `include_generated`, `exclude_tests`, `languages`, `complexity`, `score`, `stubs`, `mutation`, `churn`, `hotspot`, `defect`, `changes`, `diff`, `satd`, `duplicates`, `feature_flags`, `security`, and `weak_tests`. Each gated command has a table with a `gate` key. The value is `off`, `warn`, or `error`, and the `--gate` flag overrides it. Each history window is a `since` duration, such as `90d`, `6m`, or `1y`, in the table of the command. Copy [`omen.example.toml`](omen.example.toml) to `omen.toml` or `.omen/omen.toml` and customize it. The file shows each key with its default value. Configuration structs reject unknown keys, including unknown nested keys, so misspellings produce an error instead of being silently ignored. A key that 5.0 removed gives an error that names the new key.

C and C++ share the extension `.h`. A `.h` file that is correct C is C. Each other `.h` file is C++ when it has a construct that C does not have, such as a class, a namespace, a template, a reference, a lambda, a range `for`, or a `static_cast`, outside `#ifdef __cplusplus`. Code in `#ifdef __cplusplus` counts only when the file has no other code. If the file has no such construct, it is C. A file whose only constructs of C++ are `noexcept`, a trailing return type, or a structured binding also stays C. To set the language for each `.h` file, use `h = "c"` or `h = "cpp"` in the `[languages]` table. The default is `h = "auto"`.

See the [migration guide](docs/MIGRATING-5.0.md) for the changes from 4.x to 5.0.

By default, omen skips built and minified output. It skips a JS or TS file when the name ends in `.min`, `.bundle`, `.chunk`, `-min`, `-bundle`, `_min`, or `_bundle` before the extension. It also skips each file below a directory named `node_modules`, `target`, `dist`, `build`, `coverage`, `vendor`, `.next`, `_next`, `.turbo`, or `.cache`. Set `include_generated = true` to analyze these files.

> [!TIP]
> Using Claude Code? Run the `setup-config` skill to analyze your repository and generate an `omen.toml` with intelligent defaults for your tech stack, including detected feature flag providers and language-specific exclude patterns.

## GitHub Action

Omen provides a GitHub Action for automated PR analysis. It runs diff risk analysis and health scoring on every pull request.

### Complete workflow

```yaml
name: Omen Analysis

on:
  pull_request:

permissions:
  contents: read
  pull-requests: write
  issues: write

jobs:
  omen:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0

      - uses: panbanda/omen@omen-v5.1.0 # x-release-please-version
        id: omen
        with:
          version: latest
          path: .
          comment: true
          label: true
          label-template: 'risk: {{level}}'
          label-color-low: '0e8a16'
          label-color-medium: 'fbca04'
          label-color-high: 'd93f0b'
          check: true
          check-threshold: high
          summary: true
          github-token: ${{ secrets.GITHUB_TOKEN }}

      - name: Print results
        run: |
          echo "Risk: ${{ steps.omen.outputs.risk-level }} (${{ steps.omen.outputs.risk-score }})"
          echo "Health: ${{ steps.omen.outputs.health-grade }} (${{ steps.omen.outputs.health-score }})"
```

> [!IMPORTANT]
> `fetch-depth: 0` is required because history-based analysis needs complete git history. `pull-requests: write` is required when `comment` is enabled, and `issues: write` is required when `label` is enabled. Workflows that disable those features can omit the corresponding write permissions.

> [!NOTE]
> Pin the action to a release tag (the latest is [`omen-v5.1.0`](https://github.com/panbanda/omen/releases/latest)) and bump it as new releases ship. The `version: latest` input above controls which omen **binary** the action downloads and is independent of the action tag. <!-- x-release-please-version -->

### Inputs

| Input | Default | Description |
|-------|---------|-------------|
| `version` | `latest` | Omen version to install |
| `binary` | (none) | Path of an omen binary to use instead of a release. If set, `version` is ignored |
| `path` | `.` | Repository path to analyze |
| `comment` | `false` | Post/update a sticky PR comment |
| `label` | `false` | Add a risk-level label |
| `label-template` | `risk: {{level}}` | Label name template (`{{level}}` is replaced with `low`, `medium`, or `high`) |
| `label-color-low` | `0e8a16` | Hex color (without `#`) for the low-risk label |
| `label-color-medium` | `fbca04` | Hex color (without `#`) for the medium-risk label |
| `label-color-high` | `d93f0b` | Hex color (without `#`) for the high-risk label |
| `check` | `false` | Fail if risk meets threshold |
| `check-threshold` | `high` | Risk level to fail on (`low`, `medium`, `high`) |
| `summary` | `true` | Write risk, change-size, health, and component results to the job summary |
| `github-token` | `${{ github.token }}` | Token used to resolve releases and manage enabled PR comments/labels |

### Outputs

All outputs are available for chaining into downstream steps:

| Output | Example | Description |
|--------|---------|-------------|
| `risk-score` | `0.42` | Diff risk score (0.0 - 1.0); empty outside pull requests |
| `risk-level` | `medium` | Risk level (`low`, `medium`, `high`); empty outside pull requests |
| `health-score` | `76.9` | Health score (0 - 100) |
| `health-grade` | `C` | Health grade (A - F) |
| `diff-json` | `{...}` | Full `omen diff` JSON; empty outside pull requests |
| `score-json` | `{...}` | Full `omen score` JSON |

If a JSON output exceeds the GitHub Actions output-size guard, the action returns a temporary file path instead of inline JSON. Consumers should accept either form.

## MCP Server

Omen includes a Model Context Protocol (MCP) server that exposes all analyzers as tools for LLMs like Claude. This enables AI assistants to analyze codebases directly.

The server uses stdio transport only: `omen mcp` and `omen mcp --transport stdio` are equivalent. Tool paths are confined to the configured root by default; `omen mcp --allow-external-paths` opts out of that boundary for clients that intentionally need broader filesystem access. When the root is a directory of a repository, `diff` gives only the changes in that directory. There are no host or port options for the MCP server.

### Claude Desktop

Add to your Claude Desktop config (`~/Library/Application Support/Claude/claude_desktop_config.json` on macOS):

```json
{
  "mcpServers": {
    "omen": {
      "command": "omen",
      "args": ["mcp"]
    }
  }
}
```

### Claude Code

```bash
claude mcp add omen -- omen mcp
```

### Example Usage

Once configured, you can ask Claude:

- "Analyze the complexity of this codebase"
- "Find technical debt in the src directory"
- "What are the hotspot files that need refactoring?"
- "Show me the bus factor risk for this project"
- "Find stale feature flags that should be removed"

## Claude Code Plugin

Omen is available as a Claude Code plugin, providing analysis-driven skills that guide Claude through code analysis workflows.

### Installation

```bash
/plugin install panbanda/omen
```

Verify installation with `/skills` to see available Omen skills.

### Prerequisites

Skills invoke the `omen` CLI directly, so they require the `omen` binary on your `PATH` (see Installation). Installing the plugin also registers the Omen MCP server automatically (`command: omen`, `args: ["mcp"]`) via each plugin's `mcpServers` declaration, so no manual command entry is needed; you can still configure it by hand (see the MCP Server section above) if you prefer.

## Real-World Repository Analysis Examples

The [`examples/repos/`](examples/repos/) directory contains comprehensive health reports for popular open-source projects, demonstrating Omen's capabilities across different languages and project types.

### Analyzed Repositories

| Repository | Language | Health Score | Key Insights |
|------------|----------|--------------|--------------|
| [tiangolo/fastapi](examples/repos/tiangolo-fastapi.md) | Python | 91/100 (A) | Top scorer: perfect cohesion, complexity, and coupling; duplication comes from versioned docs examples |
| [gin-gonic/gin](examples/repos/gin-gonic-gin.md) | Go | 87/100 (B) | Clean, mature web framework; perfect coupling and smells, with cohesion the main headroom |
| [discourse/discourse](examples/repos/discourse-discourse.md) | Ruby | 84/100 (B) | Largest codebase (14K+ files) yet strong debt, complexity, and defect management; coupling is the drag |
| [excalidraw/excalidraw](examples/repos/excalidraw-excalidraw.md) | TypeScript | 77/100 (C) | Healthy complexity and low duplication; coupling and architectural smells pull the score down |
| [BurntSushi/ripgrep](examples/repos/burntSushi-ripgrep.md) | Rust | 74/100 (C) | Excellent architecture and complexity; lower duplication/SATD scores reflect a mature, long-lived codebase |

### What the Reports Demonstrate

**1. Health Score Breakdown**
Each report shows how the composite score is calculated from individual components (complexity, duplication, SATD, coupling, etc.) and explains why certain scores are what they are.

**2. Hotspot Analysis**
Reports identify files with high churn AND high complexity - the most impactful refactoring targets. For example, gin's `tree.go` has a hotspot score of 0.54 due to its radix tree routing complexity.

**3. Technical Debt Gradient (TDG)**
Files are graded A-F based on accumulated technical debt. The reports explain what drives low grades and prioritize cleanup efforts.

**4. PR Risk Analysis**
Each report includes a real PR analysis demonstrating `omen diff`:

```bash
omen -f markdown diff --target main
```

Example from gin-gonic/gin (#4420 - add escaped path option):
```
Risk Score: 0.31 (MEDIUM)
Lines Added:    63
Lines Deleted:  2
Files Modified: 2

Risk Factors:
  entropy:        0.084
  lines_added:    0.118
  num_files:      0.050
```

**Understanding Risk Factors:**
- **Risk Score** - LOW (< 0.2), MEDIUM (0.2-0.5), HIGH (> 0.5)
- **Entropy** - How scattered changes are (0 = concentrated, 1 = everywhere)
- **Lines Added/Deleted Ratio** - Net code reduction is often a good sign
- **Files Modified** - More files = more potential for cascading issues

**5. CI/CD Integration**
Reports include GitHub Actions workflow examples for quality gates and PR risk assessment.

### Generating Your Own Reports

Run a comprehensive analysis on any repository:

```bash
# Local repository
omen score
omen hotspot
omen tdg

# Remote repository
omen -p facebook/react score
omen -p kubernetes/kubernetes hotspot

# PR risk before merging
omen diff --target main

# Track score trends over time
omen score trend --period monthly --since 6m
```

## Contributing

1. Fork the repository
2. Create your feature branch (`git checkout -b feature/amazing-feature`)
3. Commit your changes (`git commit -am 'Add amazing feature'`)
4. Push to the branch (`git push origin feature/amazing-feature`)
5. Create a Pull Request

## Acknowledgments

Omen draws heavy inspiration from [paiml-mcp-agent-toolkit](https://github.com/paiml/paiml-mcp-agent-toolkit/) - a fantastic CLI and comprehensive suite of code analysis tools for LLM workflows. If you're doing serious AI-assisted development, it's worth checking out. Omen exists as a streamlined alternative for teams who want a focused subset of analyzers without the additional dependencies. If you're looking for a Rust-focused MCP/agent generator as an alternative to Python, it's definitely worth checking out.

## License

Apache License 2.0 - see [LICENSE](LICENSE) for details.
