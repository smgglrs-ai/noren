# Testing

navra has 2,800+ tests across 25 crates: unit tests, integration
tests, and end-to-end tests that spawn a real server process.

## Prerequisites

### Required

- **Rust stable** (1.96+)

### Required for e2e tests

None. Every e2e test is network-free: the chat-completion proxy
test (`v1_chat_completions_returns_openai_format`) wires its own
in-process mock upstream (konro #1 Phase 2, S4 — it previously
fell into an undeclared default proxy to a live localhost:11434
model server, which made it pass only when one happened to be
running). All unit, integration, and e2e tests pass offline.

### Feature-gated surfaces (konro #1 Phase 2)

navra-server's cut-list integrations sit behind default-off
cargo features — `voice`, `vision`, `tui`, `memory`, `rag` — and
the benchmarks' memory/rag benches gate with `required-features`.
The default (lean) build compiles the gateway exactly as if the
gated crates were cut; each integration is one flag away
(`cargo test -p navra-server --features voice,vision,tui,memory,rag`).
Recorded deviations: navra-memory stays a required dependency
(its audit log and sqlite session backend are load-bearing
substrate for kept surfaces — flow audit, session persistence);
the cognitive gate is deferred pending the persona-substrate
design question (konro #1).

## Running tests

```bash
# Full workspace (recommended — uses just for proper serialization)
just test

# Workspace only (excludes navra-server)
just test-workspace

# navra-server only (serialized, one binary at a time)
just test-server

# Single crate
just test-crate navra-core

# Single test (non-server crates only)
cargo test -p navra-core test_name

# Benchmarks (Criterion, not counted in test totals)
cargo bench -p benchmarks
```

> **WARNING**: Never run raw `cargo test -p navra-server` — it spawns
> multiple server processes that OOM the machine. Always use
> `just test-server` instead. See `CLAUDE.md` for details.

## Test structure

| Layer | Location | What it tests |
|---|---|---|
| Unit | `#[cfg(test)] mod tests` in each `.rs` file | Individual functions, types, logic |
| Integration | `tests/` directory per crate | Cross-module interactions within a crate |
| E2e | `navra-server/tests/e2e.rs` | Full server process: auth, MCP protocol, tools, chat proxy |

### Test helpers

- `echo_tool_def()` and `test_ctx()` in `navra-core/src/server/tests.rs`
  provide a minimal `ToolDefinition` and `CallContext` for server tests.
  Other crates define their own local `test_ctx()`.
- All async tests use `#[tokio::test]`.

## Crate test counts

Run `cargo test --workspace --no-fail-fast` for exact numbers.

| Crate | Unit | Integration | E2e | Total |
|---|---|---|---|---|
| navra-auth | 405 | 3 | — | 408 |
| navra-core | 256 | 49 | — | 305 |
| navra-safety-hooks | 241 | 15 | — | 256 |
| navra-flow | 223 | 31 | — | 254 |
| navra-server | 219 | — | 12 | 231 |
| navra-safety | 195 | — | — | 195 |
| navra-protocol | 154 | — | — | 154 |
| navra-memory | 151 | — | — | 151 |
| navra-rag | 118 | 13 | — | 131 |
| navra-agent | 117 | 11 | — | 128 |
| navra-cognitive | 122 | 5 | — | 127 |
| navra-model | 74 | 27 | — | 101 |
| navra-model-runtime | 70 | — | — | 70 |

| navra-openapi | 43 | 6 | — | 49 |
| navra-modal-vision | 40 | — | — | 40 |
| navra-responses | 26 | — | — | 26 |
| navra-macros | — | 19 | — | 19 |
| navra-modal-voice | 9 | — | — | 9 |
| **Total** | **2573** | **218** | **12** | **2803** |

Totals exclude doc-tests (~15). Full `cargo test --workspace` runs 2800+.

Counts above are from initial porting. Run `just test-workspace` for
current numbers (2924 as of 2026-09-01). Crates added since this
table: navra-kv-cache (34 tests), navra-tui (46 tests). Crates
removed: navra-tools-file, navra-tools-git, navra-tools-exec,
navra-tools-gitlab (replaced by upstream MCP servers).

## Known caveats

- **Performance tests** (`navra-core/tests/bench_tokens.rs`) assert
  wall-clock thresholds (e.g. `< 10ms`). They can fail on loaded
  machines or in CI. These are informational benchmarks, not
  correctness tests.
- **OpenShell integration tests** (`navra-server/tests/openshell_integration.rs`)
  are `#[ignore]`d by default — they require a running OpenShell
  gRPC endpoint.
