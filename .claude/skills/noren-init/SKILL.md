---
name: noren-init
description: Set up noren for a new user — detect environment, generate config, create tokens, install service
---

Set up noren for a new user using the built-in `noren init` command.

## Usage

Run `/noren-init` when a user wants to start using noren as their
MCP gateway.

## Primary: `noren init`

If noren is installed and in PATH:

```bash
# Interactive setup (recommended for first-time users)
noren init

# Non-interactive with explicit options
noren init --quiet --agent-name claude-code --project dev --safety standard

# Preview config without writing
noren init --quiet --dry-run --project dev
```

## Fallback: build from source

If noren is not in PATH, build and run from the repo:

```bash
cargo run -- init
```

## CLI Options

| Flag | Description | Default |
|------|-------------|---------|
| `--quiet` | Skip interactive prompts | false |
| `--agent-name NAME` | Agent name | auto-detect |
| `--safety LEVEL` | standard, strict, minimal | standard |
| `--project TYPE` | dev, data, ops, custom | dev |
| `--model BACKEND` | ollama, mistral, anthropic, openai-compat, none | none |
| `--model-url URL` | Base URL for openai-compat | - |
| `--api-key KEY` | API key for model backend | - |
| `--allow DIRS` | Comma-separated directory globs | ~/Code/** |
| `--install-service` | Install systemd user service | false |
| `--dry-run` | Print config to stdout | false |
| `-o, --output PATH` | Config output path | ~/.config/noren/config.toml |

## What it does

1. Detects the agent runtime (Claude Code, Goose, or custom)
2. Selects project type to determine which MCP servers to enable
3. Configures model backend (local Ollama or cloud API)
4. Sets safety level (maps to noren safety profiles)
5. Configures allowed/denied directory patterns
6. Generates a BLAKE3-hashed agent token
7. Writes config.toml (backs up any existing config)
8. Optionally installs systemd user service
9. Prints connection instructions for the detected agent

## Notes

- The token is displayed once and cannot be recovered
- Existing config is backed up to `config.toml.bak.<timestamp>`
- Safety levels map: standard -> standard, strict -> guardian, minimal -> secrets-only
- For `dev` projects, both built-in file/git modules and upstream MCP servers are enabled
