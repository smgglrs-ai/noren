+++
title = "Integrations"
description = "Connect popular AI agents and clients to noren."
weight = 10
sort_by = "weight"
template = "docs/section.html"

[extra]
toc = true
+++

noren speaks standard MCP over Streamable HTTP and exposes an
OpenAI-compatible chat endpoint. Any MCP or OpenAI client connects
directly -- no plugins, adapters, or vendor lock-in.

Pick your client:

| Client | Transport | Guide |
|--------|-----------|-------|
| Claude Code | MCP Streamable HTTP | [noren + Claude Code](claude-code/) |
| Goose | MCP SSE | [noren + Goose](goose/) |
| OpenAI Python/Node | OpenAI Chat API | [noren + OpenAI clients](openai-clients/) |
| LangGraph | OpenAI Chat API | [noren + LangGraph](langgraph/) |
| Custom MCP client | MCP Streamable HTTP | [noren + custom client](custom-mcp/) |

All guides assume noren is installed and `noren init` has been run.
See [Getting Started](@/docs/getting-started/_index.md) if you have not set up
noren yet.
