# Status

What exists today, by spec area. Run `scripts/req-coverage.sh` for the per-requirement test table (`STD-001`). At this commit, 74 of 169 requirement IDs have at least one test that names them, and 35 MUST requirements have none (listed at the end).

The first increment is the desktop path of spec section 15:
- a Core daemon with the agent loop, served over the Shell protocol;
- a terminal Shell;
- a Compose desktop Shell.

Android, LSP/DAP, the inference runtime and the extension runtime come next.

## Architecture (ARC)

| Area | State |
| --- | --- |
| Core as `appd`, Shell protocol on a Unix socket or named pipe, `hello` version gate (`ARC-001`, `ARC-002`, `ARC-012`) | **Done**; tested end to end from Rust and from the Kotlin desktop Shell |
| One schema, generated Rust and Kotlin types, golden files (`ARC-011`) | **Done**; `protocol-codegen --check` |
| Many sessions per Core; agents survive a Shell disconnect (`ARC-005`) | **Done** |
| Pi-compatible RPC on stdio (`ARC-013`) | **Partial**; see ADR 0007 |
| Remote Core over WebSocket and mutual TLS, pairing by 6-digit code or QR link (`ARC-004`, ADR 0009) | **Done** in the Core and the terminal Shell (`appd --listen`, `app pair`, `app --core`); tested over real TLS on loopback. Not yet in the Compose Shell; no mDNS discovery or QR rendering |
| Android Core through UniFFI in a foreground service (`ARC-003`) | Not started |

## Platforms (PLT)

| Area | State |
| --- | --- |
| Linux desktop | **Done** for everything above; macOS and Windows build paths exist (named pipe, packaging targets) but are untested |
| Android builds in Termux or on a paired Core (`PLT-003`, `PLT-005`, `PLT-006`) | Decided (ADR 0008). The paired-Core path it needs (`ARC-004`) is done, including a caller-chosen pairing code for starting a Core in Termux. Next: an `aarch64-linux-android` `appd` for Termux and the Android Shell |
| Windows shells (`PLT-004`), ROG Ally class devices (`PLT-002`) | Not started |

## Agent core (AGT)

| Area | State |
| --- | --- |
| Agent loop with read, write, edit and bash; prompt under 1,000 tokens; opt-in tools | **Done** (clean-room port, ADR 0002) |
| Pi JSONL tree sessions, fork and clone (`AGT-003`) | **Done** |
| Text tool-call parsing for models without native tools (`AGT-010`) | **Done** |
| Compaction, steering, follow-ups, abort | **Done** |
| Structured questions through A2UI (`ask.*`) | **Done** |
| Extensions in QuickJS (`AGT-008`), ACP | Not started |

## Editor and IDE services (EDT)

| Area | State |
| --- | --- |
| Agent edits act on live buffers, with rebase against user edits (`EDT-002`) | **Done** in the Core |
| Workspace-scoped file listing and reading for the Shell | **Done** |
| Workspace search (`EDT-031`), background jobs with logs | **Done** |
| Desktop editor: highlighting, virtualized view for read-only and very large files (`EDT-006`) | **Partial**. Editable files still use `BasicTextField`, which `EDT-005` rules out; a custom editable text component is needed. There is no save path from the Shell yet |
| Checkpoints and per-hunk review (`EDT-003`, `EDT-004`), tree-sitter (`EDT-010`), LSP (`EDT-011`..`EDT-014`), refactors (`EDT-020`), DAP (`EDT-030`), git (`EDT-032`), terminal (`EDT-033`) | Not started |

## User interface (UI)

| Area | State |
| --- | --- |
| Design tokens and one-way state flow (`UI-002`, `UI-003`); width classes and the pane layouts of section 5.2 (`UI-010`) | **Done**; the layout uses its own width classes rather than the Material 3 Adaptive library that `UI-001` names |
| Light, dark and high-contrast themes; 200% text without truncated actions (`UI-021`, `UI-022`) | **Done**; screenshot tests at every breakpoint (`UI-030`) |
| Agent pane, transcript, mode menu, sessions, inbox, status bar | **Done** |
| Compact diff review reflow (`UI-011`), foldables (`UI-012`), multi-window (`UI-013`), detachable panes (`UI-014`), screen-reader pass (`UI-020`) | Not started |

## Providers, inference and scheduling (PRV, INF, TOK)

| Area | State |
| --- | --- |
| Ollama (local and cloud), OpenAI-compatible providers; capabilities (`PRV-002`); roles and fallback chains (`PRV-004`); local only (`PRV-005`); retries and rate limits (`PRV-006`) | **Done** |
| Schema repair for providers without structured outputs (`PRV-003`), cloud budgets (`PRV-007`), OS keychain (`PRV-009`) | Not started |
| GGUF reader, model profiles, placement planner scoring single-node and distributed plans for the reference cluster (`INF-010`..`INF-012`), plan store (`INF-015`) | **Done**; `app plan` |
| Inference slots, lane states and turn-boundary preemption (`TOK-001`, `TOK-020`) | **Done** in `core-sched` |
| Worktree per lane, lane limits, CPU contention (`TOK-010`, `TOK-011`, `TOK-023`), Lanes panel (`TOK-031`) | Not started |
| Node Agent, pairing, `rpc-server` management (`INF-001`..`INF-006`), node-loss recovery (`INF-014`) | Not started; `appd --node` exits with a message |

## Forges (FRG)

| Area | State |
| --- | --- |
| `Forge` trait with GitLab, Gitea and Forgejo clients (`FRG-001`); detection and capability gating (`FRG-002`); pagination and rate limits (`FRG-009`); no GitHub (`FRG-011`) | **Done** against recorded responses (ADR 0006) |
| OAuth PKCE (`FRG-003`), CI log trimming (`FRG-007`), offline queue with conflict detection (`FRG-008`) | **Done** |
| Multiple accounts (`FRG-004`), issue-to-lane (`FRG-005`), inline review comments (`FRG-006`), the agent's `forge` capability (`FRG-010`) | Not started |

## Skills and A2UI (SKL, A2U)

| Area | State |
| --- | --- |
| Agent Skills discovery and precedence (`SKL-001`) | **Done** |
| Bundled Matt Pocock skills | Blocked on their license (spec open question 2) |
| A2UI v1.0 validation, IDE catalog, surfaces and replay, native renderer | **Done** (ADR 0004) |
| A2UI function RPC messages | Not started |

## Security (SEC)

| Area | State |
| --- | --- |
| Host policy, redaction, permission classes, command classification | **Done** (`core-security`, ADR 0003) |
| Socket permissions, workspace scoping of Shell file access | **Done** |
| Per-device certificates for paired Shells; list and revoke, revoke closes connections at once (`SEC-030`) | **Done** for Shells; Node Agents are not built yet |
| Sandboxed execution for `sandboxed_auto` | Not started; that mode currently asks |

## Engineering standards (STD)

| Area | State |
| --- | --- |
| Edition 2024, `unsafe` forbidden, rustfmt, clippy `-D warnings` | **Done** |
| Kotlin explicit API mode, structured concurrency | **Done** |
| ADRs, CONTEXT.md, Conventional Commits | **Done** |
| Forgejo CI (`.forgejo/workflows/ci.yml`) | **Done**; needs a runner to register |
| ktlint and detekt, release packaging (`STD-031`) | Not started |

## Untested MUST requirements

These 35 MUST requirements have no test that names them:

- AGT-008
- ARC-003
- EDT-004, EDT-005, EDT-007, EDT-011, EDT-012, EDT-013, EDT-020, EDT-030
- FRG-004, FRG-010
- INF-005, INF-006, INF-014
- NFR-023, NFR-041
- PLT-001, PLT-002, PLT-003, PLT-006
- PRV-003, PRV-007, PRV-009
- STD-001, STD-012, STD-032
- TOK-011, TOK-021, TOK-023
- UI-001, UI-011, UI-012, UI-013, UI-020

Most belong to features that are not started. `STD-001` itself becomes testable once CI publishes the coverage report and fails releases on it.
