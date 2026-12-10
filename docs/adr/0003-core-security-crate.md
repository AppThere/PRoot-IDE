# 0003. A `core-security` crate

Date: 2026-12-10 · Status: Accepted

## Context

Spec section 2 lists the Core crates without a home for:

- secrets redaction (`SEC-021`);
- the host policy (`SEC-010`);
- tool permission classes.

All three are needed by `core-ai` (redacting provider errors), `core-agent` (tool approval), `core-a2ui` (`openUrl` checks) and `core-forge`. Putting them in any one of those crates would create dependency cycles or pull agent code into the forge client.

## Decision

Add `core-security`, a dependency-light crate with four modules:

- `redact`: secret patterns and redaction;
- `host`: the host policy, URL checks and the GitHub refusal;
- `command`: classifying shell commands (destructive, publishing, network);
- `permission`: permission classes and the allow/ask/deny decision from a session mode.

Every other Core crate may depend on it, and it depends on none of them.

## Consequences

- There is one place to audit for security policy, and it is tested on its own.
- The spec's crate list needs a one-line amendment (`STD-002`).
