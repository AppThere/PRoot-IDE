# Architecture decision records

One file per decision (`STD-003`). An ADR is never edited after it is accepted. A later ADR supersedes it and says so.

| ADR | Decision | Status |
| --- | --- | --- |
| [0001](0001-fork-and-architecture.md) | Build the IDE inside the Mobile Harness fork, Core in `core/`, Shell in `shell/` | Accepted; userland plan superseded by 0008 |
| [0002](0002-clean-room-pi-port.md) | Clean-room Rust port of Pi on tokio | Accepted |
| [0003](0003-core-security-crate.md) | A `core-security` crate the spec does not list | Accepted |
| [0004](0004-a2ui-wire-format.md) | A2UI v1.0 wire format and v0.9 input compatibility | Accepted |
| [0005](0005-separate-shell-build-desktop-first.md) | Separate Gradle build for the Shell; desktop first | Accepted |
| [0006](0006-forge-capability-thresholds.md) | Forge capability thresholds are from docs, not live instances | Accepted, to revisit |
| [0007](0007-pi-rpc-compatibility.md) | Partial Pi RPC compatibility plus `ui_request` | Accepted |
| [0008](0008-android-builds-termux-and-remote-core.md) | Android builds run in Termux or on a paired Core | Accepted |
| [0009](0009-paired-core-transport.md) | Paired-Core connection: WebSocket, mutual TLS with pinned certificates, SPAKE2 pairing codes | Accepted |
