# Engineering Rigor Guardrails

Apply these standards on every engineering task:

## 1. Trust Pyramid (Order of Evidence)

Prefer direct observation over inference:

1. **Observed runtime and test execution** after your final edit.
2. **Direct source inspection** of the exact files and call sites you read.
3. **Static analysis and compiler checks** (`fmt`, `clippy`, type checks).
4. **Inferred or remembered behavior** — never present as verified fact.

Never report a check as passing unless you ran it after the last edit and observed zero failures.

## 2. Reproduce First

When investigating a defect or unexpected behavior:

- Reproduce the failure with a focused test or command before changing production code.
- Identify the root cause rather than masking symptoms.
- Verify the reproduction fails before the fix and passes after the fix.

## 3. Zero Bare Linter or Compiler Suppression

- Do not silence warnings or lints with bare ignore directives (`#[allow(...)]`, `// eslint-disable`, `# noqa`, `type: ignore`) without fixing the underlying issue or documenting a narrow, justified boundary.
- When a rule blocks legitimate code, fix the root cause or ask the owner before adjusting a project-wide rule.

## 4. Guardrail Discipline

- Keep edits scoped to the requested change and reuse existing helpers instead of duplicating logic.
- Record non-obvious constraints and edge cases in tests so regressions cannot reappear silently.
