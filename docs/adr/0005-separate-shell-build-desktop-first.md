# 0005. Separate Gradle build for the Shell; desktop first

Date: 2026-12-10 · Status: Accepted

## Context

The legacy app's root build pins AGP 8.13 and its own Kotlin version. Compose Multiplatform 1.13 needs Kotlin 2.5 and newer androidx artifacts. Spec section 15 delivers desktop first, because the agent loop and editor are easiest to prove where builds run locally.

## Decision

- `shell/` is its own Gradle build, with its own settings, plugin versions and wrapper:
  - Kotlin 2.5;
  - Compose Multiplatform 1.13;
  - JDK 21 toolchain;
  - explicit API mode in library modules (`STD-020`).
- Modules:
  - `shell-protocol`: generated types, a JSON-RPC client and transports.
  - `shell-a2ui`: the native A2UI renderer.
  - `shell-editor`: highlighting, plus a virtualized view for large files.
  - `shell-ui`: tokens, themes, adaptive layout, a pure reducer and the store.
  - `shell-desktop`: attaches to or starts `appd`.
- `shell-android` comes next and loads the Core through UniFFI (`ARC-003`). Until then, Android stays on the legacy app.
- UI modules depend on `shell-protocol`'s `CoreClient` and `LineTransport` interface, never on a transport implementation (`STD-022`).
- Transports live in `desktopMain`.

## Consequences

- Screenshot tests run on the desktop JVM at every breakpoint (`UI-030`), with no emulator.
- Android-specific behavior is untested until `shell-android` exists:
  - foreground service;
  - charging policy (`NFR-030`);
  - SAF file access.
