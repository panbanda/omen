---
name: focus-review
description: Focus code review on high-risk changes
usage: /focus-review <changed-files>
arguments:
  - name: changed_files
    description: Files to review
    required: true
---

# Focus Review Skill

Focus the review on: `{{.changed_files}}`

## Quick Start

```bash
# Get the change set of the branch: the changed symbols with the most effect first
omen -f json diff --target main --top 20

# Include the edits that have no commit
omen -f json diff --target main --top 20 --worktree

# If a coverage report of the tests is present, get the changed lines that no test ran
omen -f json diff --target main --top 20 --coverage lcov.info

# Get structural outline of changed files
omen -f json outline --compact --top 30

# Check blast radius of one changed symbol. Use a `key` from `symbols` of the change set.
omen -f json impact <symbol-key> --depth 2

# Check risk of changed files
omen -f json defect --glob "{{.changed_files}}"

# Check for dead code and copies in the change. The callers and the originals can be in unchanged files.
omen -f json deadcode --changed-since main
omen -f json clones --changed-since main

# Check complexity
omen -f json complexity --glob "{{.changed_files}}"

# Check for new debt
omen -f json satd --glob "{{.changed_files}}"
```

## Read the Change Set

The `diff` command gives these keys for a review:

- `summary`: the counts of the full change set. `--top` does not change them.
- `symbols`: the changed symbols. Symbols that are not test code come first, then changed and removed symbols, then the symbols with more transitive callers.
- `symbols[].signature_before` and `symbols[].signature_after`: a difference is an interface change. Examine each entry of `direct_callers`.
- `symbols[].complexity_before` and `symbols[].complexity_after`: an increase shows where the logic grew.
- `symbols[].test_caller_count`: the value 0 on a changed symbol means that no test calls the symbol directly.
- `symbols[].disabled_test_caller_count`: the test callers that the source disables. `test_caller_count` counts them too. When the two values are equal, no active test calls the symbol.
- `test_changes`: the tests that the branch removes or disables. Read this list first.
- `symbols[].moved_from`: the function only moved or has a new name. Compare it with the old key.
- `new_findings`: the new stubs, the new debt comments, and the functions that are new or grown above a complexity limit.
- With `--coverage`: `symbols[].uncovered_lines` are the changed lines that no test ran. The files in `coverage.not_in_report` and `coverage.out_of_date` have no number: do not report them as covered or as not covered. The numbers of the files in `coverage.newer_than_report` can be wrong: run the tests again.
- `security`: the sinks, the entry points, and the paths that the branch adds or removes.

If a report has `not_analyzed`, tell the reviewer: omen did not read these files, or not all of their code.

If `symbols_omitted` is present, use `--offset` to get the next page.

## Review Checklist

- [ ] Removed or disabled tests in `test_changes`: Ask for the reason.
- [ ] New tests that check nothing: Run `omen -f json weak-tests --changed-since main`.
- [ ] Changed or removed symbols with a signature change: Examine each direct caller.
- [ ] Changed symbols with `test_caller_count` 0 and many transitive callers: Ask for a test.
- [ ] Entries in `uncovered_lines`: Ask for a test that runs these lines.
- [ ] New sinks or new paths in `security`: Examine the input that reaches them.
- [ ] Files with a defect probability above 0.7: Give extra scrutiny.
- [ ] Functions with a cyclomatic complexity above 15: Simplify them.
- [ ] New HACK or FIXME markers: Require a justification.
- [ ] Orphaned code: Remove it.

## Comment Format

```
**[PRIORITY]**: file:line
What: Description
Why: Impact
Fix: Suggestion
```
