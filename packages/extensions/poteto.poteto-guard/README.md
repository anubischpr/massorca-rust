# Poteto Guard

Engineering rigor guardrails for MassOrca agent workspaces.

## Contributions

- **Instructions (`instructions/engineering-rigor.md`):** Enforces the verification trust pyramid, reproduce-first debugging, and zero bare linter suppressions.
- **Skill (`skills/encode-lesson/SKILL.md`):** Guides agents through capturing resolved root causes as durable regression tests, checks, or documentation updates.
- **Subagent (`subagents/structural-auditor.md`):** Reviews diffs and modules for structural drift, duplicated logic, and unverified assumptions.
- **Agent Hook (`hooks/guard.sh`):** Optional `pre_tool_use` script gated by `hooks_enabled` and configured by `strict_guardrails` and `guard_mode`.

## Settings

- `instructions_enabled` (`boolean`, default `true`)
- `skills_enabled` (`boolean`, default `true`)
- `subagents_enabled` (`boolean`, default `true`)
- `hooks_enabled` (`boolean`, default `false`)
- `strict_guardrails` (`boolean`, default `false`)
- `guard_mode` (`enum`: `"advisory"` | `"strict"`, default `"advisory"`)
