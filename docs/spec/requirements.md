# Agentic Coding Tool — Requirements, Specifications & Standards

Dec 9, 2026 · @Kevin Carlson

## 1. Overview

The app is a local-first, agent-first coding environment: one Rust agent core (a port of Pi) drives a Compose Multiplatform editor on Linux, Windows, macOS and Android, runs models on the user's own hardware through llama.cpp, pools VRAM across several of the user's devices, and integrates only with GitLab, Gitea and Forgejo.

This document uses RFC 2119 / RFC 8174 keywords: MUST, MUST NOT, SHOULD, SHOULD NOT, MAY. Requirements carry stable IDs in the form `AREA-NNN` (e.g. `INF-012`) so tests, issues and commits can reference them. "The app" is a placeholder until a product name is chosen.

### 1.1 Goals

1. **Agent-first.** The default interaction is delegating work to an agent; the editor exists to review, steer and finish that work by hand.
2. **Local-first.** Every core feature MUST work offline with on-device models. Cloud models are an option, never a requirement.
3. **Use the hardware you own.** Split one model across several heterogeneous machines on the LAN so a 6 GB laptop can run a model that needs 20 GB.
4. **Never idle.** While a build or test run blocks one task, the model works on another (TokenMaxxing).
5. **One codebase, four platforms.** A shared Rust core and a shared Compose UI, with responsive layouts from phone to ultrawide.
6. **A real IDE.** LSP-backed navigation, refactoring, diagnostics and debugging, not just a chat box beside a text area.
7. **Disciplined workflows.** Ship Matt Pocock's engineering skills (red/green TDD, grilling, retro and others) as first-class, user-editable skills.
8. **Structured questions.** The agent asks for input through A2UI surfaces (choices, forms, approvals), not free-text guessing.

### 1.2 Non-goals (v1)

- No GitHub API, GitHub OAuth, GitHub Actions or Copilot integration. Plain `git` over SSH/HTTPS still works against any remote the user configures.
- No iOS or web build in v1 (Compose Multiplatform keeps both possible later).
- No VS Code extension-host compatibility. Language support comes from LSP and DAP servers.
- No hosted backend operated by the project; all state lives on the user's devices or their own forge.

### 1.3 Personas

| Persona | Setup | Primary need |
| --- | --- | --- |
| Hardware-rich hobbyist | RTX 3050 6 GB laptop + GTX 1050 2 GB laptop + ROG Ally + M1 MacBook Air 8 GB | Run a larger local model than any one device fits |
| Mobile reviewer | Android phone or tablet, sometimes with a keyboard | Review agent diffs, answer agent questions, merge requests on the go |
| Self-hosting team | Forgejo or GitLab CE on-prem, Ollama server on the LAN | Keep code and prompts on infrastructure they control |

### 1.4 Glossary

| Term | Meaning |
| --- | --- |
| Core | The Rust process: agent loop, tools, sessions, providers, inference coordinator, LSP/DAP clients |
| Shell | The Compose Multiplatform UI that talks to the Core |
| Pi | Mario Zechner's minimal coding agent; the Core's agent loop is a Rust port of it |
| Node | A device contributing compute to a distributed model (runs llama.cpp `rpc-server`) |
| Lane | One concurrent agent task inside a TokenMaxxing session |
| Skill | A folder with `SKILL.md` and optional files that teaches the agent a workflow |
| Surface | An A2UI UI region the agent creates and updates |
| Forge | A Git hosting service: GitLab, Gitea or Forgejo |

## 2. Platforms and system architecture

The app is two programs joined by one protocol: a Rust **Core** that owns every side effect (files, processes, models, network) and a Kotlin **Shell** that renders state and sends intents. Keeping the boundary at a protocol, not a function call, lets an Android phone drive a Core running on a desktop as easily as one running on the phone itself.

&#91;embedded content: system architecture · 3 Shells, 1 Core, 4 external systems\]

Every Shell, whether on the same machine, inside the Android app or on a phone across the LAN, reaches the same Core services through one protocol.

### 2.1 Platform matrix

| Platform | Minimum OS | CPU | GPU backends for llama.cpp | Core runs as | Build/test execution |
| --- | --- | --- | --- | --- | --- |
| Linux | glibc 2.31+ (Ubuntu 20.04 class) | x86\_64, arm64 | CUDA, Vulkan, ROCm/HIP, CPU | Daemon process | Local |
| Windows | 10 22H2, 11 | x64, arm64 | CUDA, Vulkan, CPU | Daemon process | Local |
| macOS | 13 Ventura | arm64 (x86\_64 best-effort) | Metal, CPU | Daemon process | Local |
| Android | 10 (API 29) | arm64-v8a | Vulkan, OpenCL (Adreno), CPU | In-process via JNI inside a foreground service, or inside Termux | Local in Termux when installed (system shell otherwise), or routed to a paired remote Core |

- `PLT-001` Every feature MUST ship on all four platforms unless this document marks it platform-limited.
- `PLT-002` The ROG Ally class of device (Windows or Linux on AMD APUs) MUST be supported through the Vulkan backend; ROCm is optional.
- `PLT-003` On Android, builds MUST be able to run both on the device and on a paired remote Core, chosen per workspace and switchable without losing the session. Without Termux the shell tool uses the system shell (`/system/bin/sh` and toybox); toolchains that cannot run there (JDK builds, large C++ builds) MUST be offloadable to a paired remote Core, with the edit loop staying local.
- `PLT-005` When [Termux](https://termux.dev) is installed, the app MUST offer to run the Core inside Termux so the shell tool, jobs and terminal use Termux's packages (compilers, JDK, git, Python). The Android Shell reaches that Core through the same paired-Core path as a remote one (`ARC-004`), over loopback. Setup asks for Termux's `RUN_COMMAND` permission and never changes Termux settings without the user's confirmation.
- `PLT-006` The agent's system prompt MUST name where its tools run (system shell, Termux or a remote Core and its OS), and the status bar MUST show it.
- `PLT-004` On Windows the shell tool MUST support PowerShell 7 and Git Bash; the agent MUST be told which shell it is using in its system prompt.

### 2.2 Process model

- `ARC-001` The Core is a Rust workspace producing (a) a library crate, (b) a daemon binary `appd`, and (c) a CLI `app` that is a thin Shell-protocol client for terminal users.
- `ARC-002` On desktop the Shell MUST start or attach to `appd` over a Unix domain socket (Linux, macOS) or named pipe (Windows). A crashed Shell MUST NOT stop running agents.
- `ARC-003` On Android the Core MUST be loaded through UniFFI-generated Kotlin bindings and run inside a foreground service so long agent runs survive the app being backgrounded.
- `ARC-004` A Shell MUST be able to connect to a remote Core over WebSocket with mutual TLS after a one-time pairing (QR code or 6-digit code). This is how a phone reviews and steers work running on a workstation.
- `ARC-005` The Core MUST host many concurrent agent sessions in one process; each session is an isolated task with its own cancellation scope.

### 2.3 Shell protocol

- `ARC-010` Core and Shell talk JSON-RPC 2.0. Requests flow Shell to Core (`session.prompt`, `session.steer`, `file.open`, `lsp.definition` and so on); a notification stream flows Core to Shell (agent events, diagnostics, job output, A2UI messages).
- `ARC-011` The protocol MUST be defined once in JSON Schema in the repository, and Rust (serde) and Kotlin (kotlinx.serialization) types MUST be generated from it in CI. Hand-written duplicates are a build failure.
- `ARC-012` The protocol carries a semantic version. A Shell MUST refuse a Core with a different major version and MUST tolerate unknown fields and notification types from a newer minor version.
- `ARC-013` The Core MUST also expose Pi-compatible RPC (LF-delimited JSONL on stdio) and the Agent Client Protocol (ACP) so other editors can drive it.

### 2.4 Crate and module layout

| Rust crate | Responsibility |
| --- | --- |
| `core-protocol` | Generated Shell-protocol types |
| `core-ai` | Provider abstraction: Ollama, OpenAI-compatible, llama.cpp |
| `core-agent` | Pi-derived agent loop, tools, sessions, compaction |
| `core-skills` | Skill discovery, loading, packaging |
| `core-ide` | Workspace model, rope buffers, tree-sitter, LSP and DAP clients |
| `core-infer` | Local inference: llama.cpp bindings, model store, distributed RPC coordinator |
| `core-sched` | TokenMaxxing scheduler and job runner |
| `core-forge` | GitLab, Gitea and Forgejo clients |
| `core-a2ui` | A2UI message validation and surface state |
| `appd`, `app` | Daemon and CLI binaries |

| Kotlin module | Responsibility |
| --- | --- |
| `shell-protocol` | Generated types and the transport client |
| `shell-ui` | Compose screens, design system, adaptive layouts |
| `shell-editor` | The editor composable and its input handling |
| `shell-a2ui` | A2UI renderer mapping the catalog to Compose |
| `shell-android`, `shell-desktop` | Platform entry points, services, packaging |

## 3. Agent core (Rust port of Pi)

The agent loop keeps Pi's thesis: four core tools (`read`, `write`, `edit`, `bash`), a system prompt under 1,000 tokens, and everything else as opt-in capability. The app adds what an IDE needs (background jobs, LSP tools, structured questions) as capabilities that are off the model's schema until a profile or skill turns them on, so small local models are not flooded with tool definitions.

### 3.1 Choosing the base

Several Rust ports of Pi already exist. Milestone 0 MUST pick one to fork or depend on, or justify a clean-room port, after a one-week spike scored on license, runtime fit (tokio vs. custom), embeddability, Android build, and session-format compatibility.

| Candidate | Notable traits | Watch out for |
| --- | --- | --- |
| [Dicklesworthstone/pi\_agent\_rust](https://github.com/Dicklesworthstone/pi_agent_rust) | Most complete: 36 tools, QuickJS extension runtime with capability-gated connectors, JSONL tree sessions, RPC and ACP modes, Rust SDK | Custom `asupersync` runtime rather than tokio; "MIT + Rider" license needs legal review |
| [nktkt/pi](https://docs.rs/crate/pi-coding-agent/1.0.0/source/README.md) (`pi-ai`, `pi-agent`, `pi-coding-agent` crates) | Clean library split on tokio, MIT, per-tool permissions | Smaller feature set |
| [qhkm/pi-rs](https://github.com/qhkm/pi-rs) | `pi-agent-core` / `pi-coding-agent` layering, SKILL.md support | Maturity unknown |
| [xmonader/pirs](https://github.com/xmonader/pirs) | RPC/ACP modes, multi-instance orchestrator | Scripting via rhai, not Pi's TS extensions |

Upstream Pi now lives at [earendil-works/pi](https://agentic-ai.readthedocs.io/en/latest/AgentHarness/pi-dev/) (MIT). The app SHOULD track upstream behavior with a conformance suite rather than track any one port's code.

### 3.2 Requirements

- `AGT-001` The default tool schema MUST contain only `read`, `write`, `edit`, `bash`. Further tools (`grep`, `find`, `ls`, `jobs`, `lsp`, `ask`, `todo`, `forge`) are registered capabilities enabled per profile or skill.
- `AGT-002` The default system prompt MUST stay under 1,000 tokens (measured with the active model's tokenizer). CI MUST fail when it grows past the limit.
- `AGT-003` Sessions MUST be stored as JSONL trees compatible with upstream Pi's format, so a session can be opened by `pi`. Fork (new session from a past user message), clone (copy a branch) and tree navigation MUST be supported.
- `AGT-004` Context compaction MUST run automatically at a configurable fill level (default 80% of the model's context window) and on demand. Compaction MUST be replaceable by an extension.
- `AGT-005` The Core MUST load `AGENTS.md` and `CLAUDE.md` from the global config directory and from the project root at session start, and list which files were loaded in the session header.
- `AGT-006` Users MUST be able to steer a running agent (inject a message that is read at the next turn) and queue follow-ups without aborting it.
- `AGT-007` The `jobs` capability MUST start, poll, stream and kill long-running processes with bounded output buffers. TokenMaxxing (section 8) depends on it.
- `AGT-008` Extensions MUST run sandboxed with capability-gated host access (tool, exec, http, session, ui, events) and an audit log. Pi's TypeScript extensions SHOULD run unmodified in an embedded JS runtime (QuickJS).
- `AGT-009` Every session MUST carry a token and cost budget; exceeding it pauses the agent and raises an A2UI approval surface.
- `AGT-010` Each model profile MUST declare its tool-calling style (native JSON tools, or a prompt-based fallback grammar for local models without tool support), and the Core MUST enforce the grammar with llama.cpp GBNF / JSON-schema constrained decoding when running locally.

### 3.3 Permission policy

Upstream Pi leaves permissions to containers. The app needs a built-in policy because it runs on personal machines and phones.

| Mode | File writes | Shell commands | Network |
| --- | --- | --- | --- |
| Read-only | Denied | Allow-listed read-only commands | Denied |
| Ask (default) | Inside workspace: allowed; outside: ask | Ask, with "always allow this command" | Ask |
| Sandboxed auto | Allowed inside sandbox | Allowed inside sandbox | Per-profile allow list |
| Unrestricted | Allowed | Allowed | Allowed |

- `AGT-020` Approval prompts MUST be A2UI surfaces (section 11) so they look the same on every platform and can be answered from a paired phone.
- `AGT-021` Shell commands MUST be classified before spawning (read-only, mutating, destructive, network) and destructive commands (`rm -rf`, `git push --force`, `git reset --hard` and similar) MUST always ask outside Unrestricted mode.

## 4. Code editor and IDE services

The editor is a full LSP/DAP client whose language intelligence is shared by the human and the agent: the same `definition`, `references`, `rename` and diagnostics that power Ctrl+Click also power the agent's `lsp` tools, which are more accurate and cheaper in tokens than grepping.

### 4.1 Buffers and editing

- `EDT-001` The Core owns buffers as ropes with a version number. The Shell applies keystrokes optimistically and sends versioned edit ranges; the Core rebases and acknowledges. Typing latency MUST NOT depend on a network round-trip to a remote Core.
- `EDT-002` When a file is open, the agent's `edit` and `write` tools MUST act on the live buffer, not the file on disk. An agent edit that overlaps a range the user changed since the agent read it MUST fail with a tool error describing the conflict, so the agent re-reads.
- `EDT-003` Every agent turn that changes files MUST create a checkpoint (a shadow commit under `refs/app/checkpoints/<session>/<turn>`), so any turn can be reverted without touching the user's branch history.
- `EDT-004` Agent changes MUST be reviewable per hunk (accept, reject, edit) in a diff view before they are committed.
- `EDT-005` The editor MUST render with a custom virtualized text component (not `BasicTextField`), lay out only visible lines, and handle IME composition (Android soft keyboards, CJK), bidirectional text, and optional ligatures.
- `EDT-006` Files above 20 MB open in a degraded mode: no tree-sitter, no LSP sync, read-only by default.
- `EDT-007` Multi-cursor, column selection, code folding, bracket matching, minimap (desktop only), and split editors MUST be supported.

### 4.2 Language intelligence

- `EDT-010` Syntax highlighting, folding and structural selection come from tree-sitter in the Core; LSP semantic tokens are layered on top when available.
- `EDT-011` The LSP client MUST support: go to definition, declaration, type definition and implementation; find references; hover; signature help; completion with snippets and resolve; push and pull diagnostics; code actions and quick fixes; rename with preview; formatting (document, range, on type); document and workspace symbols; call and type hierarchy; inlay hints; code lens; folding and selection ranges; document links.
- `EDT-012` Navigation gestures: Ctrl+Click (Cmd+Click on macOS) goes to definition; Ctrl+Alt+Click goes to implementation; on touch, long-press opens a peek panel with Definition, References and Hover actions. All gestures MUST also be keyboard commands.
- `EDT-013` Language servers are discovered from a registry keyed by language. Acquisition MUST prefer toolchain installers (rustup components, npm, pip, go install) and system packages; downloading binaries from release pages is a fallback that obeys the host policy in section 12.
- `EDT-014` After each agent edit batch the Core SHOULD collect the new LSP diagnostics for touched files and return the delta to the agent in the tool result (configurable per profile, since it costs tokens).

### 4.3 Refactoring

| Kind | Source | Example |
| --- | --- | --- |
| Server refactors | LSP code actions and rename | Rename symbol, extract function, inline variable, organize imports |
| Structural search and replace | ast-grep patterns in the Core | Replace every `unwrap()` on a `Result` with `?` in a module |
| Agent refactors | A skill run against a selection or symbol | "Split this class", run under `tdd` so tests stay green |

- `EDT-020` Every refactor, whatever its source, MUST produce a multi-file workspace edit shown as a preview diff before it is applied.

### 4.4 Debugging, search, Git and terminal

- `EDT-030` A Debug Adapter Protocol client MUST support breakpoints (conditional, logpoints), step controls, call stack, variables, watches and a debug console. Launch configurations live in `.app/launch.json`; `.vscode/launch.json` SHOULD be read for compatibility.
- `EDT-031` Workspace search uses the ripgrep libraries in the Core; the fuzzy file finder MUST return results in under 50 ms for 100,000 files on desktop.
- `EDT-032` Git integration covers status gutters, hunk staging, commit, branch, stash, blame, log, and a three-way merge editor. Git sits behind a `GitBackend` trait: the git CLI on desktop, libgit2 on Android and as a fallback.
- `EDT-033` An integrated PTY terminal is required on desktop; on Android it attaches to the system shell or to a paired remote Core.
- `EDT-034` Keybindings are remappable and stored as data; Vim emulation MAY ship as an extension.

## 5. UI: Compose Multiplatform and responsive design

The Shell is one Compose Multiplatform codebase targeting Android and the JVM desktop, laid out by window size class rather than by device type, so the same build serves a phone, a foldable, a ROG Ally, a tablet with a keyboard and a 49-inch ultrawide.

### 5.1 Stack

- `UI-001` Compose Multiplatform with Material 3 and the multiplatform Material 3 Adaptive library (`org.jetbrains.compose.material3.adaptive`) for window size classes and pane scaffolds. As of Compose Multiplatform 1.10, adaptive is at 1.3.0-alpha and multiplatform Navigation 3 is alpha ([release notes](https://kotlinlang.org/docs/multiplatform/whats-new-compose-110.html)), so both MUST be wrapped behind app-owned interfaces and pinned in a version catalog.
- `UI-002` A design-token layer (color, type, spacing, shape, motion) sits above Material 3 so the IDE look is not tied to Material defaults.
- `UI-003` State flows one way: Core notifications → immutable UI state (`StateFlow`) → composables → intents → Core requests. Composables MUST NOT call the transport directly.

### 5.2 Breakpoints and pane layout

Width classes follow the Material 3 window size classes. Height class only decides whether bottom panels can dock.

| Width class | Width (dp) | Typical device | Panes shown at once | Navigation |
| --- | --- | --- | --- | --- |
| Compact | under 600 | Phone portrait | 1 (stack: Agent ↔ Editor ↔ Files) | Bottom bar |
| Medium | 600–839 | Foldable open, small tablet, ROG Ally docked at 100% scale | 2 (Editor + Agent, or Files + Editor) | Navigation rail |
| Expanded | 840–1199 | Tablet landscape, laptop window | 2 + collapsible third | Rail |
| Large | 1200–1599 | Laptop full screen | 3 (Files, Editor, Agent) + bottom panel | Rail + tool windows |
| Extra-large | 1600 and up | Desktop, ultrawide | 4 (adds Lanes / Inference / Forge side pane) | Rail + tool windows |

- `UI-010` Top-level layout decisions use window size classes; component-level decisions use the space the component actually receives (`BoxWithConstraints`), never the device model.
- `UI-011` Layouts MUST reflow, not just scale: on Compact, the agent's diff review becomes a vertical hunk list with swipe-to-accept; on Large, a side-by-side diff.
- `UI-012` Foldables: the hinge MUST never split a text line; on table-top posture the editor goes on top and the agent or keyboard accessory bar on the bottom.
- `UI-013` Android multi-window, desktop windowing and Chromebook resizing MUST work without restarting the activity or losing editor state.
- `UI-014` Desktop supports detaching any pane into its own window.

### 5.3 Input

| Input | Requirements |
| --- | --- |
| Keyboard and mouse | Full command palette, every action bindable, hover tooltips for LSP info |
| Touch | 48 dp minimum targets, long-press for context actions, an accessory bar for symbols and arrow keys above the soft keyboard |
| Stylus | Palm rejection; handwriting into text fields where the OS offers it |
| Gamepad / handheld controls (ROG Ally) | D-pad focus traversal and A/B for approve/reject on review and A2UI surfaces; text entry falls back to the OS keyboard |

### 5.4 Accessibility and theming

- `UI-020` All interactive elements carry semantics for TalkBack (Android) and the desktop accessibility bridge; screen-reader support on desktop MUST be verified on Windows (NVDA), macOS (VoiceOver) and Linux (Orca) before 1.0.
- `UI-021` Text scales to 200% without truncating actions; contrast meets WCAG 2.2 AA; motion respects reduced-motion settings.
- `UI-022` Light, dark and high-contrast themes ship by default; editor color themes import from TextMate/VS Code theme JSON.

### 5.5 Verification

- `UI-030` Screenshot tests MUST cover every screen at each width class boundary (599/600, 839/840, 1199/1200, 1599/1600 dp) in light and dark themes and at 200% font scale.

## 6. Model providers

Three provider families cover every requirement: embedded llama.cpp (on-device and distributed), Ollama on the LAN or localhost, and Ollama's cloud API. A router picks a model per role, and a per-project "local only" switch can forbid the cloud entirely.

### 6.1 Provider types

| Provider | Endpoint | Auth | Notes |
| --- | --- | --- | --- |
| llama.cpp, managed | `llama-server` child process on desktop; in-process library on Android | None (loopback only) | Required for distributed inference (section 7), grammar-constrained tool calls, KV slot save/restore |
| Ollama, local or LAN | `http://<host>:11434/api` | None by default | LAN instances need `OLLAMA_HOST` bound beyond loopback; the app SHOULD recommend a TLS reverse proxy with a token |
| Ollama cloud, direct | `https://ollama.com/api` | `Authorization: Bearer` with an API key from ollama.com | No local install needed |
| Ollama cloud, via a signed-in local server | Local `:11434` | Handled by the local Ollama sign-in | Cloud models appear in the local model list |
| OpenAI-compatible (optional) | Any `/v1` server (LM Studio, vLLM) | Optional key | Same code path as Pi's `models.json` custom providers |

Per [Ollama's docs](https://docs.ollama.com/api/authentication), the local API needs no auth, while direct calls to ollama.com need an API key. [Cloud models](https://docs.ollama.com/cloud.md) do not support structured outputs, and Ollama states prompts and responses are not used for training.

### 6.2 Requirements

- `PRV-001` LAN Ollama instances can be added by URL, by QR pairing from a Node Agent running beside them, or by an opt-in subnet scan of port 11434. Discovered hosts are never used until the user confirms them.
- `PRV-002` For each model the Core MUST record capabilities (context length, native tool calling, vision, thinking, FIM), read from `/api/show` or GGUF metadata, and expose them to the router and to `AGT-010`.
- `PRV-003` Because Ollama cloud lacks structured outputs, JSON that must match a schema (A2UI messages, tool arguments on prompt-based tool models) MUST be produced through native tool calls or validated and retried, never assumed valid.
- `PRV-004` Model roles: `planner`, `coder`, `fast` (compaction, summaries, commit messages, lane triage), `fim` (inline completion), `embed` (code search). Each role has an ordered fallback chain, for example `coder`: distributed local → LAN Ollama → Ollama cloud.
- `PRV-005` A project marked **local only** MUST refuse every cloud provider, including as a fallback, and show that state in the status bar.
- `PRV-006` Streaming, cancellation, retry with exponential backoff and jitter, and rate-limit handling (HTTP 429 with `Retry-After`) MUST be uniform across providers.
- `PRV-007` Ollama cloud usage MUST be tracked per session against the budget in `AGT-009`. Cloud model retirements MUST surface as a warning on the affected profile.
- `PRV-008` Inline ghost-text completion SHOULD use a small local FIM model on the `fim` role, debounced at 150 ms, and cancelled on the next keystroke.
- `PRV-009` API keys MUST be stored in the OS keychain (Keychain, Windows Credential Manager, Secret Service, Android Keystore), never in config files.

## 7. Distributed on-device inference

The app pools VRAM across the user's devices with llama.cpp's RPC backend: one device runs `llama-server` as coordinator, every other device runs `rpc-server`, and layers are split across them in proportion to free memory (pipeline parallelism). Because RPC hides the GPU backend behind a network protocol, a CUDA laptop, a Vulkan handheld and a Metal Mac can share one model; mixed Metal and CUDA clusters are already [demonstrated](https://github.com/kjaiswal/llama-cpp-distributed-benchmarks).

### 7.1 The reference cluster

The four devices in the brief pool roughly 14–16 GB. The usable figures below are planning assumptions; the Node Agent measures the real values at runtime.

| Device | Accelerator | Backend | Role | Assumed usable memory |
| --- | --- | --- | --- | --- |
| Gaming laptop | RTX 3050 Laptop, 6 GB | CUDA | Coordinator + layers | about 5 GB |
| ROG Ally | Radeon 780M iGPU, shared LPDDR5 | Vulkan | Worker | about 4–6 GB, set by the UMA frame-buffer setting |
| MacBook Air M1 | 8 GB unified memory | Metal | Worker | about 4 GB |
| Older laptop | GTX 1050, 2 GB (Pascal) | Vulkan, or CUDA built with the 12.x toolkit | Worker | about 1.5 GB |

That pool fits roughly a 20–24B dense model at 3.5–4 bits per weight with a modest context (24 billion × 4 bits ÷ 8 = 12 GB of weights, plus KV cache and compute buffers). CUDA 13 removed offline compilation and library support for Pascal, so the GTX 1050 needs a CUDA 12.x build or the Vulkan backend.

### 7.2 What the planner must weigh

- **Every token crosses every node.** In pipeline mode each generated token passes through all nodes in order, so each extra hop adds network latency to every token. The slowest node and the slowest link set the pace.
- **Fewer nodes is often faster.** For mixture-of-experts models, a single machine keeping expert weights in system RAM (`--cpu-moe`, `--n-cpu-moe N`, and the newer `--moe-cache-mib` GPU expert cache) can beat a four-node cluster. The planner MUST compare both.
- **RPC is not secure.** The llama.cpp README calls the RPC server a fragile, insecure proof of concept and says never to run it on an open network ([README](https://raw.githubusercontent.com/ggml-org/llama.cpp/HEAD/tools/rpc/README.md)).
- **Tensor parallelism is out of scope.** llama.cpp's `tensor` split mode is experimental and only expected to perform on multiple NVIDIA GPUs under CUDA ([multi-GPU docs](https://raw.githubusercontent.com/ggml-org/llama.cpp/HEAD/docs/multi-gpu.md)), so the app uses `layer` mode.

### 7.3 Node Agent

- `INF-001` Each participating device runs the Node Agent (`appd --node`), which advertises itself on the LAN over mDNS (`_app-node._tcp`) and pairs with a coordinator once via a 6-digit code or QR code.
- `INF-002` The Node Agent reports, every 5 s: devices (from `--list-devices`), free memory per device, backend, llama.cpp build hash, battery and AC state, thermal state, and measured link latency and throughput to the coordinator.
- `INF-003` The Node Agent MUST start `rpc-server` bound to 127.0.0.1 only and carry its traffic over a mutually authenticated TLS tunnel between paired devices. The raw RPC port MUST never be reachable from the LAN.
- `INF-004` All nodes MUST run the same llama.cpp build. The coordinator MUST refuse a node whose build hash differs and offer to update it, since the Node Agent ships the matched `rpc-server` binary.
- `INF-005` The Node Agent MUST enable `rpc-server`'s local tensor cache and SHOULD pre-seed it, so reloading a model does not resend weights over the network.
- `INF-006` Devices on battery MUST NOT join a cluster unless the user allows it per device; a node whose thermal state turns critical MUST be drained.
- `INF-007` Android devices MAY join as Vulkan workers; this is off by default.

### 7.4 Planner and coordinator

- `INF-010` Inputs: GGUF metadata (layer count, per-layer bytes, KV bytes per token), requested context length, node budgets, and measured per-node throughput and link latency (from a 10-second micro-benchmark run at pairing and after driver changes).
- `INF-011` Output: node order, `--tensor-split` proportions, context size, KV cache type, batch sizes and predicted prompt-processing and generation tokens per second. The objective is the highest predicted generation speed that fits; ties go to fewer nodes.
- `INF-012` The planner MUST also score single-node plans (full GPU, partial offload, MoE expert offload) and choose distribution only when it wins or is the only plan that fits.
- `INF-013` The UI shows the plan before loading: per-node memory bars, layers assigned, predicted speed. Users can pin or exclude nodes and re-plan.
- `INF-014` If a node drops mid-generation, the coordinator MUST fail the request within 10 s, re-plan without that node, reload, and let the agent retry the turn. The UI MUST say which node dropped.
- `INF-015` Plans and measured speeds are stored per model and cluster so the next load starts from the last good plan.
- `INF-016` Wired Ethernet is recommended. Wi-Fi is supported; the planner MUST warn when measured link latency would cut predicted generation speed by more than 30%.

## 8. TokenMaxxing

TokenMaxxing keeps the model busy while a task waits on something that is not the model. When a lane blocks on a compile, a test run, a CI pipeline or a human answer, the scheduler hands the inference slot to another lane, and gives it back at the next turn boundary once the wait ends.

### 8.1 Detecting a wait

| Signal | Example | Confidence |
| --- | --- | --- |
| Agent calls `jobs.wait` or `jobs.start` with a long-running command | `cargo test --workspace` | Certain |
| A `bash` call passes the wait threshold (default 3 s) | `./gradlew assembleDebug` still running | High |
| Command matches the long-running catalog | `make`, `cargo build`, `gradle`, `npm run build`, `docker build`, `pytest`, `tsc -b` | High; moved to `jobs` automatically |
| Lane waits on an A2UI answer from the user | Approval or a grilling question | Certain |
| Lane waits on forge CI | GitLab pipeline or Forgejo Actions run still pending | Certain |

- `TOK-001` When any signal fires, the scheduler marks the lane `Waiting(reason, job_id)` and releases its inference slot. A `bash` call that crosses the threshold MUST be converted transparently into a background job whose output the lane receives when it resumes.
- `TOK-002` The long-running catalog is data, user-editable, and learns from history: a command that ran longer than the threshold three times is added for that project.

### 8.2 What runs in the meantime

The scheduler picks the next work in this order:

1. **Look-ahead for the waiting lane**, read-only, in a side context: read files the next step will need, draft the fix for the likeliest failure. Results are offered to the lane as a note when it resumes, never injected into its history.
2. **User backlog**: tasks the user queued for this project.
3. **Forge issues** labeled for agents (default label `agent-ok`) in the linked project.
4. **Chores**: missing tests for recently changed code, docs for new public APIs, lint and type-error fixes, `code-review` on the user's own uncommitted diff.

- `TOK-010` Each lane works in its own `git worktree` on its own branch so lanes never edit the same files. Lanes MUST share build caches where the toolchain allows (`sccache`, Gradle build cache) to keep worktrees cheap.
- `TOK-011` Background lanes MUST NOT push, merge, publish or delete branches. Their output is a branch plus a summary in the Inbox for the user to review.
- `TOK-012` Background lanes run in Sandboxed auto mode at most. Approval requests they raise are queued in the Inbox instead of interrupting the user.

### 8.3 Sharing the model

- `TOK-020` Preemption happens only at turn boundaries; a running generation is never cut off to switch lanes.
- `TOK-021` With managed llama.cpp, the scheduler MUST save a lane's KV state to disk when it loses the slot and restore it when it resumes, using llama-server's slot save/restore API (`--slot-save-path`), so switching does not re-process the whole prompt.
- `TOK-022` When the model has spare parallel slots (`--parallel N`) lanes run concurrently; on a distributed cluster the default is one slot and lanes time-share.
- `TOK-023` The scheduler MUST account for local CPU contention: if a build runs on a node that also serves inference, it SHOULD lower the build's priority (`nice`, Windows priority class) rather than slow generation.

### 8.4 Limits and visibility

- `TOK-030` TokenMaxxing is on by default for local models and off by default for paid cloud providers. Settings: maximum lanes (default 3), token budget per hour, allowed work sources.
- `TOK-031` A Lanes panel shows each lane's state (Running, Waiting on job, Waiting on you, Queued, Done) with the job's live output. The Inbox collects finished lane results for review.
- `TOK-032` The status bar shows model utilization: the share of wall-clock time the inference slot spent generating in the last hour, and tokens produced while another lane was waiting.

## 9. Forge integrations: GitLab, Gitea, Forgejo

The app integrates with exactly three forges and ships no GitHub API client. Gitea and Forgejo share one implementation because Forgejo keeps Gitea's `/api/v1` REST API; capability flags from a version probe cover where they differ. GitLab gets its own implementation over REST v4.

### 9.1 Concept mapping

| Concept | GitLab | Gitea | Forgejo |
| --- | --- | --- | --- |
| API base | `/api/v4` (REST), `/api/graphql` | `/api/v1` | `/api/v1` plus Forgejo-specific endpoints |
| Review unit | Merge request | Pull request | Pull request |
| CI | GitLab CI pipelines and jobs | Gitea Actions runs and jobs | Forgejo Actions runs and jobs |
| User auth | OAuth2 with PKCE; personal, project or group access tokens | OAuth2 authorization code with PKCE for public clients; scoped access tokens | Same as Gitea, plus tokens limited to specific repositories |
| Public instances | gitlab.com | gitea.com | Codeberg |

### 9.2 Requirements

- `FRG-001` A `Forge` trait in `core-forge` covers repositories, branches, merge/pull requests (create, list, diff, comment, inline review, approve, merge), issues (list, create, comment, label, milestone), CI (list runs, status, job logs, retry, manual dispatch), releases and notifications.
- `FRG-002` Instance type and version MUST be detected on add (version endpoints, plus a Forgejo-specific probe to tell Forgejo from Gitea) and stored as capability flags; features the server lacks are hidden, not broken.
- `FRG-003` Sign-in uses OAuth2 authorization code with PKCE as a public client, redirecting to a loopback IP (`http://127.0.0.1:<port>`) on desktop and an app link on Android. Scoped personal access tokens are the fallback and the recommendation where the forge's OAuth2 tokens are broader than needed; [Forgejo's token scopes](https://forgejo.org/docs/latest/user/authentication/token-scope/) let a token be limited to specific repositories.
- `FRG-004` Multiple instances and multiple accounts per instance MUST be supported, including self-hosted instances with private CAs (custom CA bundle per instance).
- `FRG-005` Starting work from an issue creates a branch, a worktree and a lane linked to the issue. Opening a merge/pull request from the agent creates it as a draft, with a description following the `pr` skill. Pushing always requires an approval surface.
- `FRG-006` Review comments on an open merge/pull request appear inline in the editor. "Address review" gives the agent the unresolved threads; its fixes land as new commits, and each thread gets a reply citing the commit.
- `FRG-007` When CI fails, the job log of the failing step is fetched, trimmed to the error region, and handed to the agent with the `diagnosing-bugs` skill. A pending pipeline is a TokenMaxxing wait signal (`TOK-001`).
- `FRG-008` Write actions taken offline (comments, review replies, issue edits) queue locally and replay when the instance is reachable, with conflict detection on edited items.
- `FRG-009` Pagination (GitLab keyset, Gitea/Forgejo page/limit) and rate limits MUST be handled in the client, never exposed to the agent.
- `FRG-010` The agent reaches forges only through a `forge` capability with typed operations; it MUST NOT receive tokens or call forge APIs through `bash`.
- `FRG-011` No GitHub-specific code ships: no GitHub API client, OAuth app or Actions integration. Plain `git` remotes on any host still work if the user configures them, and the host policy (`SEC-010`) governs everything else.

## 10. Skills, including Matt Pocock's set

Skills follow the Agent Skills standard that Pi already uses (a folder with `SKILL.md` and optional files, loaded on demand). The app bundles a pinned snapshot of [Matt Pocock's skills](https://raw.githubusercontent.com/mattpocock/skills/main/README.md) and wires the ones that need UI into native features: grilling questions become A2UI choice cards, `tdd` gets an enforced red/green state machine, and the issue-tracker skills talk to the linked forge.

### 10.1 Skill system requirements

- `SKL-001` Discovery order: project (`.agents/skills/`, `.pi/skills/`, `.claude/skills/`), then user global, then bundled. A project skill with the same name overrides a bundled one.
- `SKL-002` Only each skill's `name` and `description` enter the context until the skill is loaded (progressive disclosure). The total description budget per session MUST be capped (default 1,500 tokens) so small local models keep their context.
- `SKL-003` Invocation: `/name` slash command, Pi's `/skill:name` alias, or model-invoked by description. Each skill can be set to user-invoked only.
- `SKL-004` Skills MAY declare required capabilities in an app-specific frontmatter field (`requires: [forge, jobs, ask]`); loading the skill enables them for that session.
- `SKL-005` Bundled skills are read-only. "Customize" copies a skill into the project as files the user owns, matching skills.sh's copy-to-own model. Updates to bundled skills show a diff and never overwrite customized copies.
- `SKL-006` Skills install from any git URL or archive. The bundled set is pulled from a project-hosted mirror on a non-GitHub forge; redistribution requires confirming the upstream license first (the README does not state one).
- `SKL-007` Every bundled skill has scenario evals run nightly against the reference local model and one Ollama cloud model; a regression blocks the skill update.

### 10.2 Bundled skills and their app integration

| Skill | Kind | App integration |
| --- | --- | --- |
| `grill-me`, `grilling`, `grill-with-docs` | User / model | Each question is an A2UI card: choices, a recommended answer, free text. Resolved decisions are written to `CONTEXT.md` and ADRs as a reviewable diff |
| `tdd` | Model | Red/green state machine (10.3) with a cycle indicator in the status bar |
| `implement` | User | Drives `tdd` at agreed seams, then `code-review`; progress shown as a ticket checklist |
| `implement-spec` | User | Its parallel subagents become TokenMaxxing lanes, one worktree each |
| `code-review` | Model | Findings land as inline review comments in the diff view; parallel reviewers run as lanes |
| `retro` | User | Suggested environment fixes shown most severe first; each accepted item becomes a reviewable edit to `AGENTS.md`, skills or settings |
| `to-spec`, `to-tickets`, `triage`, `wayfinder` | User | Issue tracker = the linked forge via the `forge` capability; tickets keep their blocking links |
| `diagnosing-bugs` | Model | Gets CI failure logs (`FRG-007`) and can drive the debugger |
| `handoff` | User | Output can be sent to another lane or device to continue the work |
| `to-questionnaire` | User | Questionnaire rendered as an A2UI form, shareable to a paired device |
| `setup-matt-pocock-skills` | User | Adds Gitea and Forgejo as tracker choices beside GitLab and local files |
| `research`, `prototype`, `domain-modeling`, `codebase-design`, `improve-codebase-architecture`, `pr`, `wizard`, `teach`, `wait-what`, `writing-for-agents`, `ask-matt` | Mixed | Bundled as-is; `research` obeys the host policy |

### 10.3 Red/green TDD enforcement

- `SKL-020` In a `tdd` cycle the Core tracks state: **Red** is reached only when a test run is observed in which the new or changed test fails for the expected reason; **Green** only when that test passes and no previously passing test fails.
- `SKL-021` The agent cannot report a slice complete without a recorded Red run followed by a Green run; the transcript shows both runs as evidence.
- `SKL-022` Matt's `tdd` keeps refactoring out of the red/green loop and assigns it to review; the app follows that and runs refactors after Green under `code-review`.
- `SKL-023` Test runs are `jobs`, so every Red and Green run is a TokenMaxxing wait point.

## 11. A2UI: agent-generated UI

The agent asks questions, requests approvals and collects structured input through A2UI surfaces rendered natively in Compose. The app implements [A2UI v1.0](https://a2ui.org/specification/v1.0-a2ui/) (agent-to-renderer messages `createSurface`, `updateComponents`, `updateDataModel`, `deleteSurface`) and accepts v0.9.x messages; v0.8 is not supported.

### 11.1 Two ways for the agent to ask

- `A2U-001` **Helper tools** (`ask.choice`, `ask.confirm`, `ask.form`, `ask.approve`) take small typed arguments, and the Core compiles them into valid A2UI. This is the default because small local models rarely emit long, valid A2UI JSON.
- `A2U-002` **Raw A2UI** (`ask.surface`) lets capable models send A2UI messages directly. The Core validates every message against the JSON schemas and returns validation errors to the agent as tool errors.

### 11.2 Catalogs

- `A2U-010` The Compose renderer MUST implement the full A2UI Basic Catalog (Text, Image, Icon, Video, AudioPlayer, Row, Column, List, Card, Tabs, Divider, Modal, Button, CheckBox, TextField, DateTimeInput, ChoicePicker, Slider) and its functions (validation, formatting, `openUrl`, logic).
- `A2U-011` An app catalog adds IDE components: `CodeSnippet` (highlighted, read-only), `DiffHunk` (accept/reject), `FileRef` (opens the file at a line), `SymbolPicker` and `FilePicker` (workspace-aware choosers), `CommandApproval` (command, working directory, risk class from `AGT-021`) and `TestResult`.
- `A2U-012` The renderer advertises its supported catalog IDs; components from an unadvertised catalog are rejected, never guessed.

### 11.3 Behavior

- `A2U-020` Surfaces render inline in the transcript. Surfaces from background lanes go to the Inbox, and simple ones (confirm, single choice) also appear as actionable notifications on paired Android devices.
- `A2U-021` Input values stay in the local data model and reach the agent only when an action fires, as the spec requires. Answered surfaces become read-only and are stored in the session JSONL so replays show them.
- `A2U-022` A question MAY carry a default answer and a deadline. With no deadline, the lane waits, and waiting on a human is a TokenMaxxing signal.
- `A2U-023` No executable code crosses the protocol. `openUrl` requires a user gesture and passes the host policy check (`SEC-010`).
- `A2U-024` Surfaces carry the same accessibility semantics as native screens and support gamepad focus traversal.
- `A2U-025` A2UI rides on the Shell protocol's ordered notification stream, so it works the same in-process, over a local socket and to a remote Shell. The Core MAY also expose A2UI over MCP or A2A for third-party agents.

## 12. Security, privacy and sandboxing

The main threats are prompt injection steering tools, secrets leaking to cloud models, exposed inference ports, and untrusted skills or extensions. Every control below assumes the model can be talked into anything by text it reads.

### 12.1 Sandboxing

| Platform | Mechanism for Sandboxed auto mode |
| --- | --- |
| Linux | bubblewrap namespaces + Landlock + seccomp |
| macOS | Seatbelt profile via `sandbox-exec` |
| Windows | AppContainer or restricted token inside a Job Object |
| Android | The app sandbox; commands run as the app user |
| Any | Optional Podman/Docker container per lane |

- `SEC-001` Sandboxed commands get write access only to the lane's worktree and temp directory, and no network except a per-profile allow list (package registries by default).

### 12.2 Host policy

- `SEC-010` A single host policy governs agent web fetches, `openUrl`, skill and extension installs, and language-server downloads. It ships with a **No GitHub** preset that blocks `github.com`, `api.github.com`, `raw.githubusercontent.com`, `objects.githubusercontent.com`, `codeload.github.com` and `ghcr.io`. The list is user-editable.
- `SEC-011` A broader **No Microsoft services** preset MAY be offered (adds the npm registry, NuGet and the VS Code Marketplace). It breaks npm-distributed language servers and `npx`-based installers, so the app MUST show what will stop working before enabling it.

### 12.3 Prompt injection and secrets

- `SEC-020` Content from outside the user's own messages (web pages, issue and review comments, CI logs, dependency sources) is marked untrusted in the context. While untrusted content is in the current turn, destructive commands, pushes and network egress require approval even in Sandboxed auto mode.
- `SEC-021` Before any request to a cloud provider, the Core MUST redact detected secrets (API keys, tokens, private keys, `.env` values) from prompts and tool output, and log what it redacted.
- `SEC-022` Reading `.env`, key files or credential stores requires approval whenever a cloud provider is active.

### 12.4 Devices, extensions and supply chain

- `SEC-030` Paired devices (remote Shells and Node Agents) authenticate with per-device certificates. Users can list and revoke them; revocation takes effect within 5 s.
- `SEC-031` Project-local extensions and skill scripts require a one-time workspace trust prompt, and are pinned by content hash; a changed hash asks again.
- `SEC-032` No telemetry by default. Crash reports are opt-in and go to a configurable, self-hostable endpoint.
- `SEC-033` Releases are reproducible where the toolchain allows, signed, and ship a CycloneDX SBOM. CI runs `cargo-deny`, `cargo-audit` and Gradle dependency verification.

## 13. Non-functional requirements

The targets below are release gates for 1.0, measured on reference hardware: the RTX 3050 laptop for desktop and a mid-range 2023 Android phone with 8 GB RAM for mobile.

### 13.1 Performance

| ID | Metric | Desktop target | Android target |
| --- | --- | --- | --- |
| `NFR-001` | Cold start to editable file | under 1.5 s | under 2.5 s |
| `NFR-002` | Keystroke to pixels, p99 | under 16 ms | under 33 ms |
| `NFR-003` | Scrolling a 10,000-line file | 60 fps sustained | 60 fps sustained |
| `NFR-004` | Go to definition with a warm language server, p95 | under 300 ms | under 500 ms (remote Core) |
| `NFR-005` | Agent event to screen | under 50 ms local | under 250 ms over LAN |
| `NFR-006` | Core resident memory, idle, models excluded | under 150 MB | under 120 MB |
| `NFR-007` | Shell resident memory, one project open | under 400 MB | under 250 MB |
| `NFR-008` | Open a session with 10,000 entries | under 1 s | under 2 s |
| `NFR-009` | Distributed plan computed (4 nodes) | under 2 s | n/a |

### 13.2 Reliability and data safety

- `NFR-020` Session files are append-only and flushed at every turn boundary; a crash loses at most the turn in progress.
- `NFR-021` Unsaved buffers are written to swap files every 2 s and offered for recovery after a crash.
- `NFR-022` Restarting `appd` restores every lane to its last state; running jobs are reported as interrupted with their captured output.
- `NFR-023` Every feature except cloud models and forge calls MUST work with no network connection.

### 13.3 Device care

- `NFR-030` On Android, local inference and background lanes run only while charging unless the user opts in per session.
- `NFR-031` Laptops on battery default to one lane and the `fast` model for background work.

### 13.4 Portability, localization, observability

- `NFR-040` Binaries target x86-64-v2 and ARMv8.0; faster code paths are selected at runtime, never required.
- `NFR-041` All UI strings are externalized; layouts MUST work in right-to-left locales. English ships first.
- `NFR-042` The Core logs with structured tracing spans; a local trace viewer shows per-turn timing, tokens, tool calls and model/node used, with nothing sent off-device.

## 14. Engineering standards

The project builds itself the way it asks users to build: requirement IDs trace to tests, changes go through red/green TDD with evidence in the merge request, and everything is hosted on non-GitHub infrastructure.

### 14.1 Traceability and process

- `STD-001` Every test names the requirement IDs it covers; CI publishes a coverage report per requirement and fails a release with any MUST requirement untested.
- `STD-002` This document is the source of truth. Changing a requirement means a merge request to the spec, reviewed like code.
- `STD-003` Decisions are recorded as ADRs in `docs/adr/`; domain vocabulary lives in `CONTEXT.md` (the layout Matt Pocock's skills expect).
- `STD-004` Commits follow Conventional Commits. Each merge request links requirement IDs, includes red and green test evidence for behavior changes, and needs one human approval.
- `STD-005` Source hosting and CI run on Forgejo (Codeberg or self-hosted) or GitLab, with self-hosted runners for macOS, Windows, Android devices and GPUs.

### 14.2 Rust

- `STD-010` Edition 2024 with a pinned MSRV; `rustfmt` and `clippy -D warnings` in CI.
- `STD-011` `unsafe` is forbidden (`#![forbid(unsafe_code)]`) in every crate except the FFI layers of `core-infer` and the UniFFI bindings, where each block carries a `SAFETY:` comment.
- `STD-012` Library crates use `thiserror`; binaries use `anyhow`. Panics MUST NOT cross FFI boundaries.
- `STD-013` Async runtime is tokio unless the Pi-port decision (section 3.1) requires otherwise; logging uses `tracing`.

### 14.3 Kotlin and Compose

- `STD-020` Kotlin 2.x with explicit API mode in library modules; ktlint and detekt in CI.
- `STD-021` Coroutines follow structured concurrency; no `GlobalScope`. Serialization uses kotlinx.serialization with generated types only (`ARC-011`).
- `STD-022` Module boundaries are enforced in Gradle: UI modules cannot depend on transport implementations, and `commonMain` cannot reference platform APIs.
- `STD-023` Composables are stateless where possible, take UI state and lambdas, and have previews at Compact and Expanded widths.

### 14.4 Testing

| Layer | Tooling | Runs |
| --- | --- | --- |
| Unit and property | `cargo test`, `proptest` (buffer rebase, planner), Kotlin test | Every push |
| Protocol golden files | Generated-type round trips, Rust ↔ Kotlin | Every push |
| Agent loop | Recorded model responses replayed deterministically | Every push |
| Fuzzing | `cargo-fuzz` on protocol, A2UI validator, session parser | Nightly |
| UI screenshots | Compose screenshot tests at each breakpoint (`UI-030`) | Every push |
| Skill and agent evals | Real local reference model plus one Ollama cloud model | Nightly |
| Distributed inference rig | CUDA + Vulkan + Metal nodes over Ethernet and Wi-Fi | Nightly |
| End-to-end | Self-hosted Android device lab and desktop VMs | Before each release |

### 14.5 Releases and packaging

- `STD-030` App and Shell protocol use SemVer; channels are nightly, beta and stable.
- `STD-031` Packages: AppImage, Flatpak, `.deb` and `.rpm` on Linux; MSIX on Windows; a notarized `.dmg` on macOS; APK via direct download and F-Droid on Android.
- `STD-032` The app's own license MUST be compatible with Pi (MIT) and llama.cpp (MIT); MIT or Apache-2.0 is the default proposal.

### 14.6 Definition of done

1. Requirement IDs linked, tests written first and passing.
2. Works on all four platforms, or the platform limit is written into this spec.
3. Screenshot tests updated at every breakpoint touched.
4. Accessibility checked with a screen reader on at least one platform.
5. User-facing docs updated; ADR added for any new decision.

## 15. Roadmap and open questions

Delivery runs in six phases, desktop first, because the agent loop, editor and inference stack are easiest to prove where builds run locally; Android arrives once the remote-Core path exists. Dates are not set yet; each phase ends at a gate with a pass/fail criterion.

&#91;embedded content: roadmap · 6 phases, 6 gates\]

Read top to bottom: no phase starts until the gate above it passes, and only the 1.0 gate ships to users.

### 15.1 Open questions

| # | Question | Why it matters | Blocks |
| --- | --- | --- | --- |
| 1 | Which Rust Pi port do we build on, and is pi\_agent\_rust's "MIT + Rider" license acceptable? | Decides runtime (tokio or not) and how much is built from scratch | M0 |
| 2 | Does Matt Pocock's skills repo carry a license that allows bundling and redistribution? | The README fetched does not state one | M3 |
| 3 | Should the host policy stop at GitHub, or cover all Microsoft-owned services (npm registry, NuGet, VS Code Marketplace)? | The npm registry is the main source for several language servers and for `npx skills` | M1 |
| 4 | Are GitHub-hosted repositories allowed as plain git remotes, or blocked outright? | Affects cloning dependencies and the default host policy | M1 |
| 5 | ~~Should Android run real toolchains on-device (a bundled userland), or always offload builds to a paired Core?~~ **Resolved:** both. On-device builds use Termux; builds can also go to a paired desktop Core (`PLT-003`, `PLT-005`, ADR 0008). | Large effect on APK size and Android scope | M4 |
| 6 | Is iOS a post-1.0 target? | Compose Multiplatform keeps it possible; the Core would need an in-process mode like Android's | After 1.0 |
| 7 | Product name and the app's own license | Needed for packaging, F-Droid and docs | M5 |

## Sources

- [Pi (pi.dev) overview](https://agentic-ai.readthedocs.io/en/latest/AgentHarness/pi-dev/)
- [pi\_agent\_rust](https://github.com/Dicklesworthstone/pi_agent_rust) · [pi-coding-agent (nktkt/pi)](https://docs.rs/crate/pi-coding-agent/1.0.0/source/README.md) · [pi-rs](https://github.com/qhkm/pi-rs) · [pirs](https://github.com/xmonader/pirs)
- [llama.cpp RPC README](https://raw.githubusercontent.com/ggml-org/llama.cpp/HEAD/tools/rpc/README.md) · [llama.cpp multi-GPU guide](https://raw.githubusercontent.com/ggml-org/llama.cpp/HEAD/docs/multi-gpu.md) · [Metal + CUDA RPC benchmarks](https://github.com/kjaiswal/llama-cpp-distributed-benchmarks)
- [llama-server slot save/restore tutorial](https://github.com/ggml-org/llama.cpp/discussions/13606) · [MoE CPU offload guide](https://huggingface.co/blog/Doctor-Shotgun/llamacpp-moe-offload-guide)
- [CUDA 13 architecture support changes](https://lzwjava.github.io/cuda13-key-updates-changes-en)
- [Ollama authentication](https://docs.ollama.com/api/authentication) · [Ollama cloud](https://docs.ollama.com/cloud.md)
- [Compose Multiplatform 1.10 release notes](https://kotlinlang.org/docs/multiplatform/whats-new-compose-110.html) · [Compose adaptive layouts](https://kotlinlang.org/docs/multiplatform/compose-adaptive-layouts.html)
- [A2UI v1.0 specification](https://a2ui.org/specification/v1.0-a2ui/)
- [Matt Pocock's skills README](https://raw.githubusercontent.com/mattpocock/skills/main/README.md)
- [Forgejo OAuth2 provider](https://forgejo.org/docs/latest/user/authentication/oauth2-provider/) · [Forgejo access token scopes](https://forgejo.org/docs/latest/user/authentication/token-scope/)
