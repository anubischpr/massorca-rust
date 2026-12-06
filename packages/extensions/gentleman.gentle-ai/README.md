# Gentle AI

Plain-vanilla Spec-Driven Development (SDD) and engineering mentor extension package for MassOrca, adapted from [Gentleman-Programming/gentle-ai](https://github.com/Gentleman-Programming/gentle-ai).

## Contributions

- **Instructions (`methodology`):** Core SDD/engineering mentor principles, verification discipline, and strict separation between conversational tone and technical artifacts.
- **Output Styles (`gentleman-teacher`, `neutral`):** Selectable response styles for workspace agent runs.
- **Skills (`sdd-workflow`, `judgment-day`):** Reusable workflow guides for Spec-Driven Development and dual adversarial code review.
- **Subagents (`sdd-explorer`, `sdd-verifier`, `sdd-reviewer`):** Focused role templates for exploration, spec verification, and code review.

## Settings

| Key | Type | Default | Purpose |
| --- | --- | --- | --- |
| `instructions_enabled` | `boolean` | `true` | Enable or disable contributed methodology instructions. |
| `output_styles_enabled` | `boolean` | `true` | Enable or disable contributed output styles. |
| `output_style` | `enum` | `"gentleman-teacher"` | Choose `gentleman-teacher`, `neutral`, or `none`. |
| `skills_enabled` | `boolean` | `true` | Enable or disable contributed workflow skills. |
| `subagents_enabled` | `boolean` | `true` | Enable or disable contributed subagent templates. |

See [UPSTREAM.md](UPSTREAM.md) for source pinning and license attribution.
