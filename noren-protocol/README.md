# noren-protocol

Wire types for MCP, A2A, and JSON-RPC protocols.

## Overview

This crate provides serializable request/response types for all
protocols that the noren gateway speaks. It has no noren
dependencies and sits at the bottom of the dependency graph.

## Key types

- **MCP** -- `ToolDefinition`, `CallToolParams`, `CallToolResult`,
  `PromptDefinition`, `ResourceDefinition`, capability negotiation
- **JSON-RPC 2.0** -- `JsonRpcRequest`, `JsonRpcResponse`,
  `JsonRpcError`, `BatchRequest`, standard error codes
- **A2A** -- `AgentCard`, `Task`, `Message`, agent-to-agent protocol
- **IFC labels** -- `DataLabel` with `Integrity` and `Confidentiality`
  levels (in the `label` module)
- **Upstream** -- `Upstream` config for proxied MCP servers,
  `RetryConfig` for backoff

## Dependency layer

```
noren-protocol  (no noren deps -- leaf crate)
```

All other noren crates depend on this crate either directly or
through `noren-core` re-exports.

## Usage

```rust
use noren_protocol::{ToolDefinition, CallToolResult, JsonRpcRequest};
use noren_protocol::label::DataLabel;
use noren_protocol::a2a::AgentCard;
```

## Reference

See [DESIGN.md](../DESIGN.md) for the full architecture and protocol
specification.
