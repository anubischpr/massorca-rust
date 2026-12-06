---
name: sdd-workflow
description: Spec-Driven Development workflow for planning, specifying, designing, implementing, and verifying non-trivial software changes in reviewable slices.
---

# SDD Workflow

Use Spec-Driven Development when a task has multiple interacting requirements, architectural tradeoffs, or needs durable verification across steps.

## Phases

1. **Explore**: Map affected files, existing helpers, invariants, and test harnesses before proposing edits.
2. **Propose**: State the problem, scoped intent, non-goals, and risks clearly.
3. **Specify**: Write numbered, testable requirements (`S1`, `S2`, ...) with exact observable behavior and edge cases.
4. **Design**: Choose the simplest architecture that reuses repository helpers and respects crate/module boundaries.
5. **Tasks**: Break work into small, reviewable slices where each slice includes its tests and docs.
6. **Apply**: Implement slice by slice, verifying test-first where applicable.
7. **Verify**: Check every requirement against real command output, test counts, and edge cases before closing.
