# Engram (`gentleman.engram`)

Persistent cross-session memory for MassOrca agent sessions, adapted from [Gentleman-Programming/engram](https://github.com/Gentleman-Programming/engram).

## What This Package Contributes

- **Instructions (`memory-protocol`)**: Guides agents on recovering context at session start, saving high-signal discoveries with structured `What / Why / Where / Learned` observations, and writing a `mem_session_summary` before closing.
- **Skill (`memory-hygiene`)**: Teaches agents how to choose stable `topic_key` namespaces, update evolving topics instead of creating duplicates, and keep secrets out of memory.
- **MCP Server (`engram-mcp`)**: Registers the `engram mcp` stdio server when `engram` is installed on the host `PATH`.

## Permissions

- `process` (`programs: ["engram"]`): Allows MassOrca to launch `engram mcp` for agent sessions when `mcp_enabled` is `true`.
- `secrets` (`names: ["ENGRAM_AUTH_TOKEN"]`): Allows passing a Vault-backed `secret_ref` (`auth_token_ref`) to sessions with secret access when connecting to a remote Engram server.

## Settings

| Key | Type | Default | Description |
|---|---|---|---|
| `server_url` | `string` | `""` | Optional remote Engram server URL; leave empty for local mode. |
| `auth_token_ref` | `secret_ref` | `""` | Vault secret name (e.g. `ENGRAM_AUTH_TOKEN`) holding an optional auth token. Never store raw tokens here. |
| `instructions_enabled` | `boolean` | `true` | Inject the persistent memory protocol into agent runs. |
| `skills_enabled` | `boolean` | `true` | Expose the `memory-hygiene` skill. |
| `mcp_enabled` | `boolean` | `true` | Enable the `engram-mcp` server contribution. |
| `auto_capture_enabled` | `boolean` | `true` | Encourage proactive observation capture on architectural decisions and bugfixes. |

## CLI Quick Start

```sh
massorca extension install dir:packages/extensions/gentleman.engram --yes
massorca extension points
massorca extension settings get gentleman.engram
massorca extension settings set gentleman.engram auth_token_ref ENGRAM_AUTH_TOKEN
```
