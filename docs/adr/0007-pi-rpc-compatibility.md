# 0007. Partial Pi RPC compatibility

Date: 2026-12-10 · Status: Accepted

## Context

`ARC-013` asks the Core to speak Pi's RPC mode on stdio, so editors and scripts that drive `pi --mode rpc` can drive this Core. Pi has no RPC command for tool approvals, which this Core needs in the `ask` mode.

## Decision

`appd --stdio` implements:

- **Commands:** `prompt`, `steer`, `follow_up`, `abort`, `get_state` and `new_session`. Each gets a `{"type": "response", "command", ...}` reply. Any other command gets an error response naming it.
- **Events:** `agent_start`, `message_start`, `message_update` (with `text_delta` and `thinking_delta`), `tool_execution_start`, `tool_execution_end`, `agent_end` and `agent_settled`.
- **Extension:** approvals and other structured questions go out as `{"type": "ui_request"}` events, and come back as a `ui_response` command carrying the A2UI action. A client that does not know these events never answers them, so in the `ask` mode a turn waits until it is aborted. A `--mode` flag for `--stdio` is still to be added.

These are not implemented:

- session listing, switching, forking and export over RPC;
- model and thinking-level changes;
- compaction triggers;
- bash passthrough.

## Consequences

- Basic driving works today.
- A conformance suite against upstream Pi's RPC documentation should list each missing command, and grow as they are added (spec 3.1).
