# 0001. Build the IDE inside the Mobile Harness fork

Date: 2026-12-10 · Status: Accepted; the userland plan is superseded by ADR 0008

## Context

This repository is a fork of Mobile Harness, an Android-only Kotlin app. It runs coding agents such as Claude Code inside a PRoot Linux userland. The spec asks for a Rust Core and a Compose Multiplatform Shell on four platforms (`ARC-001`). Mobile Harness has none of that structure, but it already solves something the Android port will need: a working userland, PRoot and talloc builds, and packaging for F-Droid and Play.

## Decision

- The new IDE lives beside the legacy app, not on top of it:
  - `core/` is a Rust workspace with the crates from spec section 2, plus `core-security` (ADR 0003), `protocol-codegen` and the terminal Shell `app`.
  - `shell/` is a separate Kotlin Multiplatform build (ADR 0005).
  - `protocol/` holds the Shell protocol schema and the golden files both sides test against.
- The legacy `app/` module and the root Gradle build stay as they are until the Android Shell replaces them. Then the userland code moves into `shell-android`, and `app/` is deleted.
- The legacy README and store docs move to `docs/legacy/`.

## Consequences

- Two Gradle builds exist for a while. CI builds only the new one.
- Nothing in `core/` or `shell/` depends on `app/`, so the legacy code can be removed in one change.
- Product name and license (spec open question 7) are not decided. The working name is "PRoot IDE", and the license stays MIT, which is compatible with Pi and llama.cpp (`STD-032`).
