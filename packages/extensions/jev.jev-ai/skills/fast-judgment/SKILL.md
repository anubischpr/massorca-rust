---
name: fast-judgment
description: Evaluate claim confidence against a configurable threshold, route between fast and strict verification depth, and gate completion on concrete evidence.
---

# Fast-Judgment Verification

Use this workflow when deciding whether a change or diagnosis is ready to accept or requires deeper verification.

## Steps

1. **Identify the claim and blast radius**
   - State what changed or what behavior is being claimed.
   - Classify risk: localized edit vs. shared interface, persistence, security, or concurrency change.

2. **Score confidence from direct evidence**
   - Base confidence strictly on files read and commands executed in the current session.
   - Compare against the configured `confidence_threshold` (default `0.75`).

3. **Apply the active `routing_strategy`**
   - `fast`: Proceed after targeted unit/integration checks pass and confidence meets or exceeds `confidence_threshold`.
   - `balanced`: Require targeted checks plus seam/contract verification whenever callers or shared state are affected.
   - `strict`: Always require full test/lint checks and independent review via `judgment-verifier`.

4. **Report verdict**
   - Return `PASS` only with observed command results and file references.
   - Return `ESCALATE` with the exact missing checks or unverified assumptions when confidence is below threshold.
