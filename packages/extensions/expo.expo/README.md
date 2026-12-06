# expo.expo

Plain-vanilla Expo, React Native, and EAS workflow extension for MassOrca workspaces.

## Contributions

- **Instruction (`expo-workflow`)**: Core conventions for Expo SDK projects, Expo Router, Continuous Native Generation (CNG / `npx expo prebuild`), `npx expo install`, and EAS workflows.
- **Skill (`expo-dev`)**: Step-by-step guidance for running Metro dev servers, validating native dependencies with `expo-doctor`, and executing EAS Build/Update/Submit when enabled.
- **MCP server (`expo-mcp`)**: Launches `npx -y expo-mcp` under scoped `process` permission (`programs: ["npx"]`).

## Settings (`basic`)

- `mcp_enabled` (`boolean`, default `true`)
- `instructions_enabled` (`boolean`, default `true`)
- `skills_enabled` (`boolean`, default `true`)
- `eas_enabled` (`boolean`, default `false`)
- `default_platform` (`enum`: `all | ios | android | web`, default `all`)
