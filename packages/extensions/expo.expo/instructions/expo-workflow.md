# Expo & React Native Workflow

Use these plain-vanilla conventions when working in an Expo or React Native repository:

1. **Inspect configuration first**: Check `package.json`, `app.json` or `app.config.ts`/`app.config.js`, `tsconfig.json`, and `eas.json` (if present) before changing dependencies or native configuration.
2. **SDK-aligned dependencies**: Prefer `npx expo install <pkg>` over raw `npm install` or `yarn add` so package versions match the project's Expo SDK.
3. **Continuous Native Generation (CNG)**: When `ios/` or `android/` are generated artifacts, modify `app.json` / `app.config.*` and config plugins rather than hand-editing generated native files, then regenerate with `npx expo prebuild` when needed.
4. **Diagnostics & Typechecking**: Run `npx expo-doctor`, project typechecking (`npx tsc --noEmit`), and test suites before declaring work complete.
5. **EAS workflows**: Only run remote EAS commands (`eas build`, `eas update`, `eas submit`) when explicitly requested or when `eas_enabled` is turned on.
