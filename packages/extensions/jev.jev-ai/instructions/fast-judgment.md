# Jev Fast-Judgment & Verification Guidance

Apply confidence-gated judgment routing when evaluating edits, tool outputs, and completion claims:

1. **Assess confidence explicitly**: Before accepting a change or conclusion, estimate confidence from observed file reads, diffs, and command output rather than memory or assumptions.
2. **Respect routing strategy and threshold**:
   - `fast`: Accept low-risk, localized edits once targeted checks pass above `confidence_threshold` (default `0.75`).
   - `balanced`: Pair fast checks on localized edits with full-scope verification whenever shared contracts, state, or edge cases are touched.
   - `strict`: Escalate every non-trivial change to full verification and independent evidence checks regardless of initial confidence.
3. **Escalate below threshold**: When confidence is below `confidence_threshold`, or when routing is disabled, do not guess—inspect the underlying source, run the missing verification, or delegate to the `Judgment Verifier` subagent.
4. **Never store raw credentials**: Reference API keys only by Vault secret name (`api_key_ref`); never inline tokens in files, settings, or logs.
