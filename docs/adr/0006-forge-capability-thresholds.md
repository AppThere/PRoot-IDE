# 0006. Forge capability thresholds come from documentation

Date: 2026-12-10 · Status: Accepted, to revisit

## Context

`core-forge` hides features a forge cannot support, rather than failing at use. The thresholds come from vendor documentation and changelogs:

- **Gitea Actions:** the run, job and log REST endpoints appear in Gitea 1.24. Older Gitea, and Forgejo versions whose Gitea compatibility is older, keep CI hidden.
- **Forgejo:** reports its own version (for example `11.0.1+gitea-1.22.0`). The Gitea compatibility suffix decides API features, and the Forgejo major version decides Forgejo-only ones.
- **GitLab:** every feature is assumed on the API v4 versions in support today.

The client tests run against recorded responses (wiremock), not live instances. This environment could not reach Codeberg, gitlab.com or a self-hosted Gitea.

## Decision

Ship the documented thresholds and keep them in one function, `core_forge::detect::capabilities`, so a correction is one change with one test.

## Consequences

- A forge may advertise an endpoint it does not serve, or the reverse. The UI then shows CI as unavailable, or a clear error, never a crash.
- Before 1.0, run the forge test suite against live Codeberg, gitlab.com and a self-hosted Gitea in nightly CI (spec 14.4), and update this ADR with what was measured.
