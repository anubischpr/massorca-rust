---
name: expo-dev
description: Plain-vanilla Expo CLI, React Native, Expo Router, and EAS workflow guidance for starting dev servers, installing SDK-compatible packages, running expo-doctor, and preparing builds.
---

# expo-dev

Use this skill for Expo and React Native workspace tasks.

## Daily development

- **Start Metro**: `npx expo start` (respecting the configured `default_platform` such as `--ios`, `--android`, or `--web` when a single platform is targeted).
- **Install compatible packages**: `npx expo install <package>` ensures native modules match the installed Expo SDK.
- **Health checks**: Run `npx expo-doctor` to detect mismatched SDK packages, config plugin issues, or Metro configuration problems.
- **Native project generation**: Use `npx expo prebuild --clean` only when native directories are managed by CNG and a clean regeneration is required.

## EAS workflows (when `eas_enabled` is true or explicitly requested)

- Inspect `eas.json` profiles (`development`, `preview`, `production`) before invoking `eas build --platform <ios|android|all> --profile <profile>`.
- Use `eas update` for over-the-air JS/asset updates and `eas submit` only when publishing binaries is explicitly requested.
