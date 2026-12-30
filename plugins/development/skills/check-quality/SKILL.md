---
name: check-quality
description: Assess overall code quality
usage: /check-quality [path]
arguments:
  - name: paths
    description: Paths to analyze
    required: false
    default: "."
---

# Check Quality Skill

Assess the quality of: `{{.paths}}`

## Quick Start

```bash
# Get health score (0-100)
omen -f json score

# Check complexity violations
omen -f json complexity | jq '.files[].functions[] | select(.metrics.cyclomatic > 15)'

# Find architectural smells
omen -f json smells

# Check that an edit adds no problem. The status 2 means that it adds one
omen diff --target main --worktree --gate error
```

## Score Interpretation

| Score | Status | Action |
|-------|--------|--------|
| 90-100 | Excellent | Maintain |
| 80-89 | Good | Minor fixes |
| 70-79 | Fair | Address issues |
| 50-69 | Poor | Prioritize fixes |
| <50 | Critical | Immediate action |

## Key Metrics

- **Complexity**: Functions with a cyclomatic complexity above 15.
- **Duplication**: A clone ratio above 5%.
- **Debt**: The SATD density.
- **Coupling**: Circular dependencies.
