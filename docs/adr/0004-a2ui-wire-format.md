# 0004. A2UI v1.0 wire format

Date: 2026-12-10 · Status: Accepted

## Context

Spec section 11 adopts [A2UI v1.0](https://a2ui.org/specification/v1.0-a2ui/). The first implementation was written before the published specification could be fetched, and it followed the v0.9 shape: `"version": "v1.0"`, `{"path": ..}` bindings, `{"call": ..}` functions and `checks`. Reading the published v1.0 specification showed these differences:

- `version` is the constant `"1.0"`.
- Bindings and functions are prefixed: `{"@path": "/x"}` and `{"@call": "required", "args": {..}}`.
- Component envelope keys are prefixed: `@checks` (a list of `{condition, message}`), `@catalogId`, `@accessibility` and `@metadata`.
- Button actions are `{"event": {"name", "context"}}` or `{"functionCall": {..}}`.
- The basic catalog ID is `https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json`.
- v1.0 adds function RPC messages (`callRendererFunction`, `agentFunctionResponse` and others) and per-component catalog mixing.

## Decision

- The Core emits the v1.0 shape. Only `core-a2ui` knows the wire format; `app` and `shell-a2ui` only read bindings.
- The Core validator and both renderers also accept v0.9 input (`"path"`, `"call"`, versions `0.9`/`v0.9`), because models trained on v0.9 examples still produce it.
- Not implemented yet: the function RPC messages, `@catalogId` mixing, `@accessibility` and `@metadata`.
  - A function RPC message is rejected with a validation error the agent can read (`A2U-002`).
  - The `@`-prefixed component keys are currently ignored. Every component is still checked against its surface's catalog, so a per-component `@catalogId` cannot bring in components from an unadvertised catalog (`A2U-012`).
- The IDE catalog keeps the ID `app:ide-catalog/v1` until the product has a name and a URL to publish it under.

## Consequences

- Validation against the published JSON schemas is the next step: vendor them under `protocol/a2ui/` and run every helper's output through them in tests.
- When v0.9 input is no longer seen in practice, a later ADR can drop it.
