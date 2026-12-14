# Context

Domain vocabulary for PRoot IDE (`STD-003`). Use these words in code, tests, issues and ADRs, with these meanings.

## Processes

- **Core**: the Rust process that owns agents, sessions, files, inference and forges. It runs as **appd** on the desktop, or in-process inside the Android app (planned, `ARC-003`).
- **Shell**: any front end that renders what the Core sends: the Compose desktop and Android apps, and the terminal `app`. Shells hold no agent state; closing one never stops an agent (`ARC-002`).
- **Shell protocol**: JSON-RPC 2.0 over LF-delimited lines between a Shell and the Core. It is defined once in `protocol/shell-protocol.schema.json`, and both languages generate types from it (`ARC-011`). The first call is always `hello`, which gates on the major version.
- **Endpoint**: where appd listens. That is a per-user Unix socket (mode 0600 in a 0700 directory) or the named pipe `\\.\pipe\proot-ide-<user>`.
- **Tool location**: where a workspace's tools and builds run: **device** (the in-process Android Core with the system shell), **Termux** (an `appd` inside the Termux app, reached as a paired Core on loopback) or **remote** (a paired desktop Core). See ADR 0008.
- **Paired Core**: a Core the Shell reaches over WebSocket with mutual TLS after a one-time pairing (`ARC-004`). This covers both a remote Core and a Core in Termux. See ADR 0009.
- **Remote listener**: the Core's WebSocket endpoint for paired Shells, on when `appd` runs with `--listen HOST:PORT` (default port 7443).
- **Fingerprint**: the SHA-256 of a Core's or Shell's self-signed certificate. Peers recognise each other by it; no certificate authority is involved.
- **Pairing offer**: a one-time 6-digit **pairing code** the Core opens for one new device, valid for 5 minutes and 5 attempts. Its **pairing link** (`proot-ide://pair?...`, the QR payload) adds the Core's address and fingerprint.
- **Paired device**: a Shell the Core accepts, known by its fingerprint (`SEC-030`). Users list and revoke them; a revoke closes its connections at once.
- **Node Agent**: `appd --node` on another device that lends its GPU or CPU to distributed inference (planned, `INF-001`).

## Agents

- **Session**: one conversation with an agent in one workspace, saved in Pi's session format so Pi tools can read it (`AGT-003`).
- **Turn**: one user prompt and everything the agent does until it is idle again.
- **Mode**: what a session may do without asking: `read_only`, `ask`, `sandboxed_auto` or `unrestricted`.
- **Tool**: a capability the model can call. The core four are read, write, edit and bash; the others (search, jobs, questions) are opt-in.
- **Permission class**: how risky a tool call is (`destructive`, `publishes`, `network` and so on). With the session's mode, it decides **Allow**, **Ask** or **Deny**.
- **Untrusted in turn**: set once a turn has read content the user did not write, such as a web page or forge comment. It tightens what network tools may do for the rest of the turn.
- **Compaction**: summarizing old turns so a session fits the model's context.
- **Role**: why a model is called: `planner`, `coder`, `fast`, `fim` or `embed`. Each role maps to a model and a **fallback chain** of providers.
- **Local only**: a session flag that forbids every cloud provider, even as a fallback (`PRV-005`).

## IDE services

- **Workspace**: the directory a session works in. File access from the Shell outside it is refused with `DENIED`.
- **Live buffer**: the Core's copy of an open file. Edits from the agent and the user are rebased onto each other, never silently overwritten (`EDT-002`).
- **Job**: a long-running command (build, test, server) with its own log that outlives the turn that started it.
- **Lane**: a scheduler slot for inference. Interactive turns take priority over background lanes.

## Agent-generated UI

- **A2UI**: the [A2UI v1.0](https://a2ui.org/specification/v1.0-a2ui/) protocol, which agents use to describe UI the Shell renders natively.
- **Surface**: one A2UI UI instance, made by `createSurface`. Once answered it becomes read-only and is replayed with the session.
- **Catalog**: the components a surface may use. The Core and Shell support the A2UI basic catalog and the IDE catalog `app:ide-catalog/v1`, which adds components such as `CommandApproval`, `DiffHunk` and `FileRef`. Components from other catalogs are refused.
- **Inbox**: questions from background sessions, collected where the user can answer them later.
- **`ask.*` helpers**: tools such as `ask.choice` and `ask.form` that the Core compiles into valid A2UI, so models never write raw A2UI for common questions.

## Inference

- **Model profile**: what the planner knows about a model: its layers, experts, KV cache size per token and file size. It is read from GGUF metadata.
- **Plan**: where a model runs. The kinds are single GPU, partial offload, MoE expert offload to CPU, or distributed across nodes. A plan carries llama.cpp server arguments.
- **Reference cluster**: the device set from spec section 7 that the planner is tested against.

## Forges

- **Forge**: GitLab, Gitea or Forgejo, the hosts this IDE integrates with. No GitHub client ships (`FRG-011`).
- **Capabilities**: what a detected forge version supports, such as CI logs, draft reviews or approvals. Features a forge lacks are hidden, not broken.
- **Offline queue**: forge writes made without a network, replayed later with conflict detection.
