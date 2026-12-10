# 0002. Clean-room Rust port of Pi on tokio

Date: 2026-12-10 · Status: Accepted

## Context

Spec section 3.1 asks milestone 0 to fork an existing Rust port of Pi or to justify a clean-room port (open question 1). The candidates:

- **pi_agent_rust** is the most complete. It uses a custom `asupersync` runtime rather than tokio, and its "MIT + Rider" license needs legal review.
- **nktkt/pi** is MIT and on tokio, but its feature set is smaller.
- **pi-rs** and **pirs** are of unknown maturity, or script with rhai instead of Pi's extensions.

This build environment could not fetch any of them to run the one-week spike.

## Decision

Port Pi's behavior clean-room, in `core-agent` and `core-ai`, on tokio (`STD-013`):

- the four core tools;
- a system prompt under 1,000 tokens;
- opt-in capabilities;
- JSONL tree sessions in Pi's format (`AGT-003`);
- Pi RPC mode (ADR 0007).

Compatibility is held by tests against Pi's documented formats, not by tracking any port's code, as section 3.1 recommends.

## Consequences

- There are no license questions for the agent core, and it fits tokio, UniFFI and the rest of the workspace.
- More is built from scratch:
  - extensions (`AGT-008`, QuickJS) are not started;
  - ACP mode is not started;
  - the tool set covers only what the IDE needs today.
- The spike should still run once a networked machine is available. If pi_agent_rust's license clears and its runtime can sit on tokio, this ADR is revisited before milestone 1.
