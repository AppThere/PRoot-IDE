# PRoot IDE

A local-first, agent-first IDE for Android, Windows, macOS and Linux.

- The **Core** is written in Rust. It is a port of the [Pi](https://agentic-ai.readthedocs.io/en/latest/AgentHarness/pi-dev/) agent loop with IDE services, local inference planning, forge integration and agent-generated UI (A2UI).
- The **Shell** is built with Compose Multiplatform. It renders whatever the Core sends.

The full requirements live in [docs/spec/requirements.md](docs/spec/requirements.md); that document is the source of truth (`STD-002`). [docs/STATUS.md](docs/STATUS.md) shows which parts exist today.

> This repository began as a fork of *Mobile Harness*, an Android client for Claude Code and other coding agents. Its original README is kept at [docs/legacy/README.md](docs/legacy/README.md). The legacy Android app under `app/` still builds from the root Gradle project until the Android Shell replaces it. On Android, builds will run in Termux or on a paired desktop Core ([ADR 0008](docs/adr/0008-android-builds-termux-and-remote-core.md)).

## Layout

| Path | What it is |
| --- | --- |
| `core/` | Rust workspace: the Core (`appd`), the terminal Shell (`app`) and the libraries behind them |
| `shell/` | Kotlin Multiplatform build: protocol client, A2UI renderer, editor, adaptive UI, desktop app |
| `protocol/` | Shell protocol JSON Schema and golden files shared by Rust and Kotlin tests |
| `docs/` | Spec, ADRs, status and the legacy docs |
| `app/`, `third_party/` | The legacy Mobile Harness Android app and its PRoot, talloc and shmem sources (to be removed) |

### Core crates

| Crate | Role |
| --- | --- |
| `core-protocol` | Shell protocol types, generated from `protocol/shell-protocol.schema.json` |
| `protocol-codegen` | Generates the Rust and Kotlin protocol types; `--check` fails if they are stale |
| `core-ai` | Providers (Ollama local and cloud, OpenAI-compatible), roles, fallback chains, text tool-call parsing |
| `core-agent` | Agent loop, Pi session format, tools, compaction, structured questions |
| `core-ide` | Workspace files, live buffers with rebase, search, background jobs |
| `core-skills` | Agent Skills loading and the bundled-skill index |
| `core-a2ui` | A2UI v1.0 validation, catalogs, surfaces and `ask.*` helpers |
| `core-sched` | Inference slots and background lanes |
| `core-infer` | GGUF reader, model profiles and the distributed placement planner |
| `core-forge` | GitLab, Gitea and Forgejo clients, detection, OAuth PKCE and an offline queue |
| `core-security` | Secrets redaction, host policy and permission classes |
| `core-pair` | Paired-Core connection: certificates, pairing codes (SPAKE2), paired devices, WebSocket over mutual TLS |
| `appd` | The Core daemon: Shell protocol over a Unix socket or named pipe, over WebSocket and mutual TLS for paired Shells (`--listen`), plus Pi-compatible RPC on stdio |
| `app` | Terminal Shell: chat, sessions, status, plan, forge, pairing and devices |

## Build and run

You need Rust 1.85 or later. The Kotlin Shell also needs JDK 21.

```sh
# Core
cd core
cargo build -p appd -p app
cargo run -p app -- status            # starts an in-process Core if appd is not running
cargo run -p appd                     # serve the Shell protocol on the per-user socket
cargo run -p app -- chat --cwd ..     # chat in a workspace (needs Ollama, or a provider in config)
cargo run -p appd -- --print-paths    # where config, sessions and the socket live

# Paired Core (ADR 0009): on the workstation
cargo run -p appd -- --listen 0.0.0.0:7443 --pair   # prints a code and a proot-ide://pair link
cargo run -p app -- pair-code                       # or open a new code later
cargo run -p app -- devices [--revoke DEVICE_ID]    # paired devices
# on the other machine
cargo run -p app -- pair 'proot-ide://pair?...' --as desk   # or: pair HOST:7443 --code 123456
cargo run -p app -- --core desk status

# Desktop Shell (attaches to appd, or starts it)
cd ../shell
./gradlew :shell-desktop:run
```

Models come from Ollama by default (`OLLAMA_HOST`, `PROOT_IDE_MODEL`). Other providers and the per-role models (`planner`, `coder`, `fast`, `fim`, `embed`) are configured in `config.toml`; `--print-paths` shows where that file lives. `PROOT_IDE_HOME` moves all state into one directory, which is useful for tests.

## Tests

```sh
cd core
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test -p core-agent                      # run crates one at a time on small machines
cargo run -p protocol-codegen -- --check      # generated protocol types are current

cd ../shell
./gradlew desktopTest :shell-desktop:test     # unit, golden, screenshot and end-to-end tests

scripts/req-coverage.sh                       # which requirement IDs have tests (STD-001)
```

Screenshot tests write PNGs to `shell/shell-ui/build/screenshots`. They cover every width breakpoint in the light and dark themes at 200% font scale, plus the high-contrast theme. The desktop end-to-end test starts the real `appd` binary (build it first with `cargo build -p appd`).

## Contributing

- Commits follow Conventional Commits.
- Tests name the requirement IDs they cover.
- Decisions go in [docs/adr](docs/adr), and the domain vocabulary is in [CONTEXT.md](CONTEXT.md) (`STD-003`, `STD-004`).
- CI runs on Forgejo Actions ([.forgejo/workflows/ci.yml](.forgejo/workflows/ci.yml)).

## License

MIT; see [LICENSE](LICENSE). The bundled PRoot, talloc and shmem sources keep their own licenses under `third_party/`. Matt Pocock's skills are **not** bundled yet: their repository does not state a license (spec open question 2), so no snapshot ships. `core-skills` loads skills from the project (`.agents/skills`, `.pi/skills`, `.claude/skills`) and from the user's skills folder.
