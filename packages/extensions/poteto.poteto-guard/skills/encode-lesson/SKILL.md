---
name: encode-lesson
description: Captures a resolved bug or engineering gotcha into a durable regression test, check, or project rule so the same failure cannot recur silently.
---

# Encode Lesson

Use this skill after diagnosing and fixing a non-obvious bug, invariant violation, or workflow failure.

## Procedure

1. **State the root cause in one sentence.** Distinguish the trigger from the underlying missing invariant.
2. **Choose the strongest durable guardrail:**
   - **Regression test** (preferred): assert the exact observable behavior through the public API.
   - **Static or schema check**: enforce the invariant at compile or validation time when possible.
   - **Targeted documentation**: document non-obvious contracts only where future maintainers read that boundary.
3. **Verify the guardrail catches the failure mode.** Confirm the test or check would fail if the bug were reintroduced.
4. **Keep the lesson concise and local.** Avoid duplicate checks or broad prose that obscures the contract.
