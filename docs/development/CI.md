# Runtime CI tests

The workflow is `.github/workflows/integration.yml`. Test selection lives in
the Makefile; adding a suite requires updating the appropriate target list
and, for Docker tests, the workflow's `mock_tests` path filter.

| Target | Dependencies | Coverage |
| --- | --- | --- |
| `make test` | Rust | Library tests, the CLI's unit tests, channel integration tests |
| `make test-native` | Rust, CLI/daemon binaries | CLI basics, snapshot inspection/import, permission IPC, scheduled messages, CLI streaming/model override, provider stream termination, local credential/identity storage |
| `make test-integration-mock` | Rust, Docker, sibling `../pekohub` | CLI send/DM persistence, Agent delegation, file/shell tool wiring, blocking CLI creation/genesis, mock sequencing, Hub permissions and tunnel protocol/chat |
| `make test-integration` | Both native and mock dependencies | Native plus mock integration suites |
| `make test-integration-llm` | Native dependencies, Docker, real provider environment | Native, tunnel protocol and real-provider CLI/tunnel chat tests (local opt-in) |

Three Linux test jobs run in parallel: `make test`'s suites and the IPC schema; engine shutdown tests and
`test-native`; and, when needed, the Docker job, which runs only
`test-integration-mock`. Native-only test edits skip Docker. Mock/Hub tests,
shared fixtures, tool sources, Docker assets and workflow/Makefile changes
trigger that job; schedule and manual dispatch run every tier.

Beside them, `lint` checks the module boundaries, `lint-workspace` the edges
between crates, and `lint-rust` runs `cargo fmt --check` and clippy with
warnings denied. `audit` runs `cargo audit` when `Cargo.lock` changes and every
night; the desktop's lockfile is audited by `desktop.yml` on its pull requests
and by the nightly run here. An advisory that cannot be fixed yet is ignored,
with the reason, in a `.cargo/audit.toml` beside the lockfile's manifest.

The tunnel contract job runs when `peko-rs/core/src/tunnel/fixtures/tunnel_messages.json`
changes (the runtime's tests rewrite it when a tunnel message changes), and on schedule and
manual dispatch. It runs PekoHub `master`'s `scripts/check-tunnel-contract.mjs` against that
file. PekoHub ships first: a runtime PR that sends or accepts a message, or a field, the Hub
on `master` does not accept fails until its PekoHub side is merged; then re-run the job.
Types only the Hub knows are listed, not failed. PekoHub's own CI runs the same script
against peko-runtime `master`, so the Hub cannot stop accepting what the runtime speaks.
Like the Docker job, it needs `PEKOHUB_READ_TOKEN` and skips fork and Dependabot PRs.

The Windows library and native jobs run on the same trigger as their Linux
counterparts and are blocking (Windows is in MVP scope). No title, branch or
commit tag is needed or read.

Library tests build `argon2` and `blake2` optimized even in the dev/test
profile (root `Cargo.toml`). Every test vault and identity key runs an
Argon2id derivation (64 MB, three passes); unoptimized, those derivations
alone took over half of the library suite's time on CI runners.

Mock targets unset `LLM_API_KEY`. Native targets also unset `MOCK_LLM_URL` and
`PEKOHUB_URL`; they do not need either server. Real-provider tests require
`LLM_API_KEY`, `LLM_BASE_URL`, `LLM_MODEL` and optionally `LLM_API_FORMAT`.
All subprocess fixtures use isolated passphrase vaults. Credential tests use
explicit encrypted-file storage.

## Fixtures and assertions

Ordinary mock/IPC fixtures write a ready principal definition with
`boot_state = "organized"`, pin its model and owner, and seed the production
root role. The guarded engine loads it and generates its persistent identity
through the production vault path. No bootstrap cron jobs or unguarded
sidecars run during fixture setup. `cli_basics` still checks CLI provisioning;
`cli_genesis` is the one mock-tier test that intentionally waits for the
scheduled genesis turn, checking successful finalized history, organized
state and one-shot reaping.

The Agent engine suite retains directory-role child writes, flat-role child
writes and a grandchild write. Each checks files plus successful Agent tool
receipts and exact child outputs in the session JSONL.
Response indexing, exhaustion, reset, mixed tool/text and independent
counters are checked directly against the mock HTTP server.

`tiered_prompt`, `cli_log` and `cli_session_manage` remain explicit developer
suites rather than default CI gates (`make test-tiered-prompt`,
`test-cli-log`, `test-cli-session`). The real-provider suite is selected
only by the real-LLM target; unset credentials must not masquerade as passed
mock-tier coverage.

## Running locally

```sh
make test-native
make test-integration-mock
make docker-down
```

`test-integration-mock` starts its own stack. If servers are already running,
skip that prerequisite without changing test selection:

```sh
make -o docker-up test-integration-mock \
  MOCK_LLM_URL=http://127.0.0.1:8080 PEKOHUB_URL=http://127.0.0.1:3000
```
