+++
title = "Architecture"
description = "Microkernel design, crate layering, and dependency boundaries."
weight = 40
template = "docs/section.html"

[extra]
toc = true
+++

## Design Principles

1. **Gateway, not framework** — Security is enforced at the infrastructure
   layer. Agents interact with resources exclusively through the kernel's
   mediation.

2. **Microkernel separation** — The kernel provides mechanism: identity,
   capability verification, resource mediation, IPC transport. Tool modules
   and orchestration logic are userland.

3. **Deny-wins** — In all permission checks, deny rules take absolute
   precedence over allow rules. No exception, no override.

4. **Agents are untrusted processes** — The gateway never trusts agent
   self-reports. Identity comes from cryptographic tokens, not system prompts.

## Microkernel Boundary

The boundary follows one rule: **if it requires trust, it's kernel;
if it requires intelligence, it's userland.**

| Concern | Layer | Crate | Why |
|---------|-------|-------|-----|
| Token verification | Kernel | noren-auth | Must not be bypassable |
| Tool permission check | Kernel | noren-auth | Agent cannot grant itself access |
| Credential injection | Kernel | noren-auth | Agent must never see raw secrets |
| Content safety filtering | Kernel | noren-safety | Mandatory access control |
| IFC taint tracking | Kernel | noren-safety | Bell-LaPadula enforcement |
| Rate limiting | Kernel | noren-core | Agent cannot increase its quota |
| Audit blackbox | Kernel | noren-core | Append-only, hash-chained |
| Persona selection | Userland | noren-cognitive | Policy, not mechanism |
| Task decomposition | Userland | noren-agent | Requires LLM reasoning |
| Flow orchestration | Userland | noren-flow | DAG execution, not security |

The crate dependency graph enforces this boundary at compile time.
Userland crates depend on `noren-core` (which re-exports the kernel's
public API) but cannot access kernel internals marked `pub(crate)`.

## Module System

All tool functionality is implemented behind the `Module` trait:

```rust
pub trait Module: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn tools(&self) -> Vec<(ToolDefinition, ToolHandler)>;
    fn prompts(&self) -> Vec<(PromptDefinition, PromptHandler)> { Vec::new() }
    fn resources(&self) -> Vec<(ResourceDefinition, ResourceHandler)> { Vec::new() }
}
```

There is no `call()` method — each tool is returned as a `(definition, handler)`
pair, and the server dispatches directly to the handler closure.

Modules can run:
- **In-process** — compiled into the noren binary, zero-overhead
- **Out-of-process** — standalone MCP servers connected via upstream config

The kernel enforces security identically in both modes.

## MCP Transport

noren uses the [rmcp SDK](https://github.com/modelcontextprotocol/rust-sdk)
for MCP protocol handling. The `NorenHandler` implements rmcp's
`ServerHandler` trait, wrapping the security pipeline around standard
MCP operations. Three transports are supported:

- **Streamable HTTP** — `POST /mcp` endpoint via `StreamableHttpService`
- **stdio** — for direct client integration (Claude Desktop, Cursor)
- **WebSocket** — for persistent connections with keepalive and
  idle timeout

Upstream MCP servers connect through rmcp's client transport,
with the gateway applying ACLs, IFC, and content filtering
transparently on proxied calls.

## Cognitive Layer

The ForgeService loads persona YAML using lazy metadata parsing —
specialization files are read on demand and cached after first
access, reducing startup time. The Weaver compiles personas into
structured prompts with model-family-aware compaction and
per-phase context budgets.

## Config Composition

Operators can drop TOML fragments into library directories
(`~/.config/noren/libraries/`) for config composition. Libraries
are deep-merged into the main config at startup, with the main
config winning on key conflicts. This enables sharing curated
security profiles across machines.

## Formal Verification

- **143 Kani proofs** — Property-level verification of capability
  attenuation, IFC lattice monotonicity, token roundtrip correctness
- **6 TLA+ specifications** — Protocol-level model checking
- **2,800+ tests** — Unit, integration, security evaluation
