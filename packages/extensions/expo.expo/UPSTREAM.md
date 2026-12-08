# Upstream Attribution

- **Source:** https://github.com/expo/expo
- **Pinned commit:** `8fd6cc86c0890b29127cac3d547745ada6a3fb1b`
- **Checked:** `2026-12-06`

## Plain-vanilla package notes

- This package is a plain-vanilla declarative MassOrca extension (`expo.expo`) with zero `hook-runner` (`agentHooks`) entries and no bundled binaries.
- Workflow instructions and the `expo-dev` skill follow standard Expo CLI (`npx expo ...`), React Native, Expo Router, and EAS CLI conventions from the pinned upstream repository.
- The optional `expo-mcp` server is invoked on demand via the host's `npx` binary (`["npx", "-y", "expo-mcp"]`) under a scoped `process` permission (`programs: ["npx"]`).
