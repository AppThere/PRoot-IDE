# 0008. Android builds run in Termux or on a paired Core

Date: 2026-12-12 · Status: Accepted

## Context

Spec open question 5 asked whether Android runs real toolchains on the device, using a bundled userland, or always sends builds to a paired Core. The product owner answered: **both**. Local builds run on the device using [Termux](https://termux.dev), and builds can also go to a paired desktop Core.

Termux is a separate app with its own Linux user and private files under `/data/data/com.termux`. The IDE cannot exec Termux binaries directly or read Termux's home directory. Termux offers `RUN_COMMAND`, an intent that lets another app start a command inside Termux. To use it:

- the user grants the `com.termux.permission.RUN_COMMAND` permission;
- the user sets `allow-external-apps = true` in `~/.termux/termux.properties`.

This fork's PRoot userland (`app/`, `third_party/proot`) is the alternative that ADR 0001 kept around. It would make the APK much larger, and the user chose Termux instead.

## Decision

1. **Three places tools can run**, chosen per workspace and shown to the agent and in the status bar (`PLT-006`):
   - **Device**: the in-process Core (`ARC-003`) with the system shell. Always available, but there are no compilers.
   - **Termux**: an `appd` built for Android/bionic (`aarch64-linux-android`) runs inside Termux.
   - **Remote**: a paired desktop Core (`ARC-004`).
2. **A Core in Termux is just a paired Core on loopback.** The Android Shell talks to it exactly as it talks to a desktop Core: the Shell protocol over WebSocket with mutual TLS, after a one-time pairing. This means:
   - The Termux path and the desktop path are one code path, tested once.
   - Any app on the phone can connect to a loopback port, so the pairing and mTLS are required here too, not optional.
   - Workspaces for Termux builds live in Termux's home directory, and the Shell reads them through the protocol's `fs.*` calls. Shared storage is not used for workspaces: it is slow, and it cannot hold executable bits or symlinks.
3. **Setup.** The Shell detects Termux by package name, then walks the user through:
   - granting `RUN_COMMAND`;
   - setting `allow-external-apps`, which the user confirms or does themselves;
   - installing `appd` into Termux.

   After setup it starts `appd` with a one-shot `RUN_COMMAND` that carries a pairing code. Pairing then completes over loopback. Termux keeps `appd` alive with its own wake lock and notification.
4. **Switching.** A workspace can move between Termux and a remote Core without losing the session. The session is exported in Pi format and imported on the other Core, and the workspace is synced through git.
5. **No bundled userland.** When the Android Shell lands, the legacy PRoot code in `app/` is not carried into `shell-android`.

## Consequences

- There is a new Rust target to keep building: `aarch64-linux-android` for Termux, alongside the UniFFI library for the in-process Core.
- `ARC-004` (WebSocket and mTLS pairing) is now on the critical path for Android, which matches the roadmap ("Android arrives once the remote-Core path exists").
- Not verified here, and to be confirmed on a device before this ADR is relied on:
  - `RUN_COMMAND` behavior on Android 14 and 15 when the app is in the background;
  - whether the Play Store build of Termux, which is old, supports it at all;
  - whether F-Droid or GitHub builds of Termux are required.
- The spec was amended with this decision (`PLT-003` rewritten, `PLT-005` and `PLT-006` added, open question 5 closed).
