# Jev AI (`jev.jev-ai`)

Plain-vanilla fast-judgment routing and verification guidance for MassOrca agent sessions.

## Contributions

- **Instructions (`fast-judgment`)**: Confidence-based judgment routing (`balanced`, `fast`, `strict`) and evidence-gated verification rules.
- **Skills (`fast-judgment`)**: Structured workflow for scoring claim confidence, deciding whether fast verification suffices, and escalating uncertain changes.
- **Subagents (`judgment-verifier`)**: Dedicated verification subagent for checking confidence thresholds and observed test/build evidence.

## Settings

| Key | Type | Default | Description |
|---|---|---|---|
| `routing_enabled` | `boolean` | `true` | Enable confidence-based judgment routing. |
| `confidence_threshold` | `number` | `0.75` | Minimum confidence score (0.0 to 1.0) required before fast judgment passes. |
| `routing_strategy` | `enum` | `"balanced"` | Routing strategy (`balanced`, `fast`, or `strict`). |
| `instructions_enabled` | `boolean` | `true` | Toggle injected fast-judgment instructions. |
| `skills_enabled` | `boolean` | `true` | Toggle contributed skills. |
| `subagents_enabled` | `boolean` | `true` | Toggle the `Judgment Verifier` subagent. |
| `api_key_ref` | `secret_ref` | `""` | Vault secret name holding the Jev judgment API key (never paste a raw token). |
