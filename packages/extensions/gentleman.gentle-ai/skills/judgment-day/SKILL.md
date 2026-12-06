---
name: judgment-day
description: Dual independent adversarial code review workflow with bounded fix and re-judgment rounds before finalizing high-risk changes.
---

# Judgment Day Dual Review

Run an independent dual review when a change touches high-risk boundaries, shared contracts, security invariants, or complex state transitions.

## Process

1. **Collect Evidence**: Gather the diff, changed file paths, and specification requirements without pre-biasing reviewers with implementation excuses.
2. **Dual Independent Review**: Have two independent reviewers inspect correctness, edge cases, architecture boundaries, and test coverage from the diff and specs.
3. **Consolidate Findings**: Deduplicate confirmed issues by severity (`critical`, `warning`, `suggestion`) with exact `path:line` references.
4. **Bounded Fix Loop**: Address confirmed `critical` and `warning` defects in at most two scoped fix and re-judgment rounds, re-running checks after each fix.
5. **Escalate Residual Risk**: If any blocker remains after two rounds, stop and report the open blockers for an explicit user decision.
