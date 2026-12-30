//! noren — secure MCP gateway daemon.
//!
//! CLI entry point, configuration loading, module wiring, systemd
//! integration, and system tray. Composes all noren-* crates into
//! a running gateway.

use anyhow::Context as _;

mod acp_agent;
mod agent_bundle;
mod agent_spawn;
mod agent_task_api;
mod build_tools;
mod cli;
mod cluster;
mod cmd_agent;
mod cmd_eval;
mod cmd_flow;
mod cmd_misc;
mod cmd_model;
mod cmd_persona;
mod cmd_pii;
mod cmd_run;
mod cmd_self_harness;
mod cmd_wrap;
mod config;
mod config_watcher;
mod demo;
mod direct_transport;
mod discover;
mod eval;
mod exec_tools;
mod flow_api;
mod flow_escalation;
mod flow_execution;
mod flow_tools;
mod grpc_manager;
mod init;
mod konro_tools;
mod mdns;
mod memory_tools;
mod model_selection;
mod network_discovery;
mod persona;
mod plan_execute;
mod policy_sync;
#[cfg(feature = "rag")]
mod rag_retriever;
mod registry_tools;
mod revocations;
#[cfg(feature = "memory")]
mod session_distillation;
pub(crate) mod setup;
mod team_tools;
mod tls;
mod tray;
mod triggers;
mod ui;
mod ui_agent;
mod ui_events;
pub(crate) mod util;
pub(crate) mod workspace;

use clap::Parser;
use noren_core::auth::TokenAuthenticator;
use noren_core::identity::{self, CapSigner, Ed25519Signer};
use noren_core::permissions::{PathAcl, PermissionEngine};
use std::sync::Arc;

use cli::{
    AgentAction, Cli, Commands, ConfigAction, FlowAction, McpAction, ModelAction, PersonaAction,
    PiiAction, TokenAction, TriggerAction,
};

fn init_tracing() -> anyhow::Result<()> {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let env_filter =
        tracing_subscriber::EnvFilter::from_default_env().add_directive("noren=info".parse()?);
    let fmt_layer = tracing_subscriber::fmt::layer();

    let registry = tracing_subscriber::registry()
        .with(env_filter)
        .with(fmt_layer);

    #[cfg(feature = "otel")]
    {
        if std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").is_ok() {
            let exporter = opentelemetry_otlp::SpanExporter::builder()
                .with_tonic()
                .build()?;
            let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
                .with_batch_exporter(exporter)
                .with_resource(
                    opentelemetry_sdk::Resource::builder()
                        .with_service_name("noren")
                        .build(),
                )
                .build();
            use opentelemetry::trace::TracerProvider as _;
            let tracer = provider.tracer("noren");
            let otel_layer = tracing_opentelemetry::layer().with_tracer(tracer);
            registry.with(otel_layer).init();
            return Ok(());
        }
    }

    registry.init();
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    init_tracing()?;

    match cli.command {
        Commands::Mcp { action } => match action {
            McpAction::Serve {
                config: config_path,
                no_tray,
                dev_mode,
            } => {
                let cfg = config::Config::load(config_path.as_deref())?;
                if dev_mode {
                    tracing::warn!(
                        "--dev-mode enabled: anonymous access allowed without authentication"
                    );
                }
                serve(cfg, no_tray, dev_mode).await?;
            }
            McpAction::Stdio {
                config: config_path,
            } => {
                let cfg = config::Config::load(config_path.as_deref())?;
                stdio(cfg).await?;
            }
        },
        Commands::Init {
            quiet,
            agent_name,
            safety,
            project,
            model,
            model_url,
            api_key,
            allow,
            install_service,
            dry_run,
            output,
            profile,
        } => {
            init::run_init(
                quiet,
                agent_name,
                safety,
                project,
                model,
                model_url,
                api_key,
                allow,
                install_service,
                dry_run,
                output,
                profile,
            )
            .await?;
        }
        Commands::Serve {
            config: config_path,
            no_tray,
            dev_mode,
        } => {
            eprintln!("hint: `noren serve` is deprecated, use `noren mcp serve`");
            let cfg = config::Config::load(config_path.as_deref())?;
            if dev_mode {
                tracing::warn!(
                    "--dev-mode enabled: anonymous access allowed without authentication"
                );
            }
            serve(cfg, no_tray, dev_mode).await?;
        }
        Commands::Stdio {
            config: config_path,
        } => {
            eprintln!("hint: `noren stdio` is deprecated, use `noren mcp stdio`");
            let cfg = config::Config::load(config_path.as_deref())?;
            stdio(cfg).await?;
        }
        Commands::Token { action } => match action {
            TokenAction::Generate { name, permissions } => {
                let token = config::generate_token();
                let hash = TokenAuthenticator::hash_token(&token);
                println!("Agent: {name}");
                println!("Permissions: {permissions}");
                println!("Token: {token}");
                println!("Hash:  {hash}");
                println!("\nAdd to config.toml:");
                println!("[[agents]]");
                println!("name = \"{name}\"");
                println!("token_hash = \"{hash}\"");
                println!("permissions = \"{permissions}\"");
            }
            TokenAction::List => {
                let cfg = config::Config::load(None)?;
                if cfg.agents.is_empty() {
                    println!("No agents configured.");
                } else {
                    println!("{:<20} {:<20}", "NAME", "PERMISSIONS");
                    println!("{:<20} {:<20}", "----", "-----------");
                    for agent in &cfg.agents {
                        println!("{:<20} {:<20}", agent.name, agent.permissions);
                    }
                }
            }
        },
        Commands::Approve { id } => {
            let cfg = config::Config::load(None)?;
            let addr = cfg.server.listen_addr();
            cmd_misc::approve_or_deny(&addr, &id, true).await?;
        }
        Commands::Deny { id } => {
            let cfg = config::Config::load(None)?;
            let addr = cfg.server.listen_addr();
            cmd_misc::approve_or_deny(&addr, &id, false).await?;
        }
        Commands::Status => {
            let cfg = config::Config::load(None)?;
            let addr = cfg.server.listen_addr();
            cmd_misc::query_status(&addr).await?;
        }
        #[cfg(feature = "tui")]
        Commands::Tui { endpoint, token } => {
            let token = token.or_else(|| std::env::var("NOREN_TOKEN").ok());
            noren_tui::run(endpoint, token).await?;
        }
        Commands::Schema => {
            let schema = schemars::schema_for!(config::Config);
            println!(
                "{}",
                serde_json::to_string_pretty(&schema)
                    .context("failed to serialize config schema")?
            );
        }
        Commands::Install => {
            cmd_misc::install_systemd_units()?;
        }
        Commands::Uninstall => {
            cmd_misc::uninstall_systemd_units()?;
        }
        Commands::Agent { action } => match action {
            AgentAction::Install {
                oci_ref,
                allow_unsigned,
                max_permissions,
            } => {
                let cfg = config::Config::load(None)?;
                cmd_agent::agent_install(
                    &oci_ref,
                    allow_unsigned,
                    max_permissions.as_deref(),
                    &cfg,
                )
                .await?;
            }
            AgentAction::Inspect { oci_ref } => {
                cmd_agent::agent_inspect(&oci_ref).await?;
            }
            AgentAction::Init { bundle, name } => {
                cmd_agent::agent_init(&bundle, name.as_deref())?;
            }
            AgentAction::Upgrade {
                bundle,
                allow_unsigned: _,
            } => {
                cmd_agent::agent_upgrade(&bundle)?;
            }
            AgentAction::List => {
                cmd_agent::agent_list()?;
            }
            AgentAction::Remove { name } => {
                cmd_agent::agent_remove(&name)?;
            }
            AgentAction::Run {
                prompt,
                model,
                persona,
                endpoint,
                token,
                max_iterations,
                upstream_prompts,
                workflow,
                config: _run_config,
                embedded,
                dry_run,
            } => {
                let (prompt, _workflow_name) = if let Some(wf) = workflow {
                    (format!("Run workflow: {wf}"), Some(wf))
                } else if prompt.contains('/') && !prompt.contains(' ') {
                    let wf = prompt.clone();
                    (format!("Run workflow: {wf}"), Some(wf))
                } else {
                    (prompt, None)
                };
                if dry_run {
                    println!("--- Dry Run ---");
                    println!("Endpoint: {endpoint}");
                    println!("Model: {}", model.as_deref().unwrap_or("auto-detect"));
                    match persona.as_deref() {
                        Some(name) => println!("Persona: {name}"),
                        None => println!("Persona: (none — vanilla model)"),
                    }
                    println!("Max iterations: {max_iterations}");
                    if !upstream_prompts.is_empty() {
                        println!("Upstream prompts: {}", upstream_prompts.join(", "));
                    }
                    // Preview resolves the persona exactly as the real
                    // run would (default-path forge, fail-closed).
                    match persona.as_deref() {
                        None => {
                            println!("\n--- System Prompt ---");
                            println!("(none — the vanilla model)");
                            println!("\n--- User Prompt ---");
                            println!("{prompt}");
                        }
                        Some(name) => {
                            let forge = cmd_run::load_default_forge()
                                .unwrap_or_else(konro_cognitive::ForgeService::empty);
                            match konro_cognitive::assemble(&forge, name, &prompt, None, None) {
                                Ok(output) => {
                                    println!("\n--- System Prompt ---");
                                    println!("{}", output.system_prompt());
                                    println!("\n--- User Prompt ---");
                                    println!("{prompt}");
                                }
                                Err(e) => {
                                    println!("\nPersona '{name}' unavailable: {e}");
                                    println!("(the real run fails closed on this)");
                                    println!("\n--- User Prompt ---");
                                    println!("{prompt}");
                                }
                            }
                        }
                    }
                } else {
                    cmd_run::run_agent(cmd_run::RunAgentParams {
                        prompt: &prompt,
                        model_name: model.as_deref(),
                        persona_name: persona.as_deref(),
                        endpoint: &endpoint,
                        token: token.as_deref(),
                        max_iterations,
                        upstream_prompts: &upstream_prompts,
                        embedded,
                    })
                    .await?;
                }
            }
        },
        Commands::Persona { action } => match action {
            PersonaAction::New { name, output } => {
                cmd_persona::persona_new(&name, output.as_deref())?;
            }
            PersonaAction::List { cognitive_core } => {
                cmd_persona::persona_list(cognitive_core.as_deref())?;
            }
        },
        Commands::Flow { action } => match action {
            FlowAction::Run {
                file,
                prompt,
                endpoint,
                token,
                model,
            } => {
                cmd_flow::flow_run(
                    &file,
                    &prompt,
                    &endpoint,
                    token.as_deref(),
                    model.as_deref(),
                )
                .await?;
            }
            FlowAction::List {
                config: config_path,
            } => {
                let cfg = config::Config::load(config_path.as_deref())?;
                cmd_flow::flow_list(&cfg)?;
            }
            FlowAction::Trigger { action } => match action {
                TriggerAction::Start {
                    config: config_path,
                } => {
                    let cfg = config::Config::load(config_path.as_deref())?;
                    cmd_flow::trigger_start(cfg).await?;
                }
                TriggerAction::List {
                    config: config_path,
                } => {
                    let cfg = config::Config::load(config_path.as_deref())?;
                    cmd_flow::trigger_list(&cfg)?;
                }
            },
        },
        Commands::Model { action } => match action {
            ModelAction::Serve {
                config: config_path,
                bind,
                auto,
                budget,
            } => {
                model_serve(config_path, bind, auto, budget).await?;
            }
            ModelAction::Pull { name } => {
                cmd_model::model_pull(&name).await?;
            }
            ModelAction::List => {
                cmd_model::model_list()?;
            }
            ModelAction::Available => {
                cmd_model::model_available();
            }
        },
        Commands::Pii { action } => match action {
            PiiAction::Download { multilingual } => {
                cmd_pii::pii_download(multilingual).await?;
            }
            PiiAction::Status => {
                cmd_pii::pii_status();
            }
        },
        Commands::Eval { action } => {
            cmd_eval::run(action)?;
        }
        Commands::Config { action } => match action {
            ConfigAction::ImportMcp {
                path,
                discover,
                no_redact,
            } => {
                let redact = !no_redact;
                if discover || path.is_none() {
                    let files = if discover {
                        config::import::discover_config_files()
                    } else {
                        Vec::new()
                    };
                    if let Some(p) = &path {
                        cmd_misc::import_mcp_file(p, redact)?;
                    }
                    if files.is_empty() && path.is_none() {
                        eprintln!("Usage: noren config import-mcp <path>");
                        eprintln!("       noren config import-mcp --discover");
                        std::process::exit(1);
                    }
                    for file in &files {
                        cmd_misc::import_mcp_file(&file.to_string_lossy(), redact)?;
                    }
                } else if let Some(p) = &path {
                    cmd_misc::import_mcp_file(p, redact)?;
                }
            }
            ConfigAction::Export { input, output } => {
                let cfg = config::Config::load(input.as_deref())?;
                let out_path = match output {
                    Some(p) => std::path::PathBuf::from(p),
                    None => dirs::config_dir()
                        .unwrap_or_else(|| std::path::PathBuf::from("."))
                        .join("noren/config.json"),
                };
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                cfg.save(&out_path)?;
                println!("Config exported to {}", out_path.display());
            }
            ConfigAction::ListLibraries { config: cfg_path } => {
                let cfg = config::Config::load(cfg_path.as_deref())
                    .unwrap_or_else(|_| config::Config::default());
                let dirs = config::libraries::resolve_dirs(&cfg.libraries.library_dirs);
                let libs = config::libraries::scan_libraries(&dirs)?;
                if libs.is_empty() {
                    println!("No operator libraries found.");
                    println!("Library directories:");
                    for d in &dirs {
                        println!("  {}", d.display());
                    }
                } else {
                    let summaries = config::libraries::summarize_libraries(&libs);
                    for s in &summaries {
                        println!("{}:", s.path.display());
                        for key in &s.keys {
                            println!("  {key}");
                        }
                    }
                }
            }
        },
        Commands::Improve {
            target,
            cycles,
            branch,
            config: _,
        } => {
            println!("noren self-improvement: {} cycles on {}", cycles, target);
            println!("Branch: {branch}");

            let target_path = std::path::Path::new(&target)
                .canonicalize()
                .unwrap_or_else(|e| {
                    eprintln!("Cannot resolve target: {e}");
                    std::process::exit(1);
                });

            // Create git worktree
            let worktree_path = target_path.join(".noren-improve").join(&branch);
            let worktree_result = std::process::Command::new("git")
                .args([
                    "worktree",
                    "add",
                    worktree_path
                        .to_str()
                        .ok_or_else(|| anyhow::anyhow!("worktree path is not valid UTF-8"))?,
                    "-b",
                    &branch,
                ])
                .current_dir(&target_path)
                .output();

            match worktree_result {
                Ok(output) if output.status.success() => {
                    println!("Created worktree at {}", worktree_path.display());
                }
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    if stderr.contains("already exists") {
                        println!("Worktree already exists at {}", worktree_path.display());
                    } else {
                        eprintln!("Failed to create worktree: {}", stderr);
                        std::process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("git worktree failed: {e}");
                    std::process::exit(1);
                }
            }

            // Start the server, run cycles, then stop
            println!("Starting noren for self-improvement...");
            println!("Target: {}", worktree_path.display());
            println!("Cycles: {cycles}");
            println!();
            println!("Use 'noren mcp serve' in another terminal, then call:");
            println!("  flow_start(flow_name=\"self-improve\", prompt=\"Improve the project\",");
            println!(
                "    parameters={{\"target_dir\": \"{}\", \"cycle\": \"1\"}})",
                worktree_path.display()
            );
            println!();
            println!("After each cycle, review the worktree and merge if satisfied:");
            println!("  cd {} && git log --oneline", target_path.display());
            println!("  git merge {branch}");
            println!("  git worktree remove {}", worktree_path.display());
        }
        Commands::ValidateCognitive { cognitive_core } => {
            let path = std::path::Path::new(&cognitive_core);
            if !path.exists() {
                eprintln!("Cognitive core directory not found: {}", path.display());
                std::process::exit(1);
            }
            let forge = konro_cognitive::ForgeService::load(path)?;
            let findings = forge.validate();
            let mut has_errors = false;
            for finding in &findings {
                if finding.severity == konro_cognitive::Severity::Error {
                    has_errors = true;
                }
                println!("[{}] {}", finding.severity, finding.message);
            }
            if findings.is_empty() {
                println!("No issues found.");
            }
            if has_errors {
                std::process::exit(1);
            }
        }
        Commands::Run {
            prompt,
            model,
            persona,
            endpoint,
            token,
            max_iterations,
            upstream_prompts,
            workflow,
            flow,
            config: _run_config,
            embedded,
            dry_run,
        } => {
            eprintln!("hint: `noren run` is deprecated, use `noren agent run` or `noren flow run`");
            if let Some(ref flow_file) = flow {
                cmd_run::run_flow_file(
                    flow_file,
                    &prompt,
                    &endpoint,
                    token.as_deref(),
                    model.as_deref(),
                )
                .await?;
                return Ok(());
            }
            // If prompt looks like instance/workflow, treat as workflow run
            let (prompt, _workflow_name) = if let Some(wf) = workflow {
                (format!("Run workflow: {wf}"), Some(wf))
            } else if prompt.contains('/') && !prompt.contains(' ') {
                let wf = prompt.clone();
                (format!("Run workflow: {wf}"), Some(wf))
            } else {
                (prompt, None)
            };
            if dry_run {
                println!("--- Dry Run ---");
                println!("Endpoint: {endpoint}");
                println!("Model: {}", model.as_deref().unwrap_or("auto-detect"));
                match persona.as_deref() {
                    Some(name) => println!("Persona: {name}"),
                    None => println!("Persona: (none — vanilla model)"),
                }
                println!("Max iterations: {max_iterations}");
                if !upstream_prompts.is_empty() {
                    println!("Upstream prompts: {}", upstream_prompts.join(", "));
                }
                // Preview resolves the persona exactly as the real
                // run would (default-path forge, fail-closed).
                match persona.as_deref() {
                    None => {
                        println!("\n--- System Prompt ---");
                        println!("(none — the vanilla model)");
                        println!("\n--- User Prompt ---");
                        println!("{prompt}");
                    }
                    Some(name) => {
                        let forge = cmd_run::load_default_forge()
                            .unwrap_or_else(konro_cognitive::ForgeService::empty);
                        match konro_cognitive::assemble(&forge, name, &prompt, None, None) {
                            Ok(output) => {
                                println!("\n--- System Prompt ---");
                                println!("{}", output.system_prompt());
                                println!("\n--- User Prompt ---");
                                println!("{prompt}");
                            }
                            Err(e) => {
                                println!("\nPersona '{name}' unavailable: {e}");
                                println!("(the real run fails closed on this)");
                                println!("\n--- User Prompt ---");
                                println!("{prompt}");
                            }
                        }
                    }
                }
            } else {
                cmd_run::run_agent(cmd_run::RunAgentParams {
                    prompt: &prompt,
                    model_name: model.as_deref(),
                    persona_name: persona.as_deref(),
                    endpoint: &endpoint,
                    token: token.as_deref(),
                    max_iterations,
                    upstream_prompts: &upstream_prompts,
                    embedded,
                })
                .await?;
            }
        }
        Commands::Audit {
            limit,
            detail,
            agent,
            tool,
            verify,
        } => {
            cmd_misc::audit_command(limit, detail, agent, tool, verify)?;
        }
        Commands::SelfHarness {
            flow,
            json,
            retry_threshold,
            slow_tool_ms,
        } => {
            cmd_self_harness::self_harness_command(flow, json, retry_threshold, slow_tool_ms)?;
        }
        Commands::Policy { action } => match action {
            cli::PolicyAction::Suggest {
                hours,
                format,
                db,
                agent,
                min_count,
            } => {
                cmd_misc::policy_suggest(
                    hours,
                    &format,
                    db.as_deref(),
                    agent.as_deref(),
                    min_count,
                )?;
            }
        },
        Commands::Wrap {
            bind,
            safety,
            name,
            no_tray,
            discover,
            allow_all,
            sandbox,
            allow_domains,
            command,
        } => {
            cmd_wrap::wrap_command(
                command,
                bind,
                safety,
                name,
                no_tray,
                discover,
                allow_all,
                sandbox,
                allow_domains,
            )
            .await?;
        }
        Commands::Demo {
            project,
            live,
            model,
            max_rounds,
            files_per_round,
            min_delta,
            prompt,
            writable,
            allow_read,
            allow_write,
        } => {
            if live {
                demo::run_demo_live(
                    &project,
                    &model,
                    max_rounds,
                    files_per_round,
                    min_delta,
                    prompt.as_deref(),
                    writable,
                    &allow_read,
                    &allow_write,
                )
                .await?;
            } else {
                demo::run_demo(&project).await?;
            }
        }
    }

    Ok(())
}

/// Bootstrap the root identity from config.
///
/// If `[server.identity]` specifies a `key_path`, loads or creates
/// a file-based identity. Otherwise, uses the OS keyring.
async fn bootstrap_identity(cfg: &config::Config) -> anyhow::Result<Ed25519Signer> {
    if let Some(ref identity_cfg) = cfg.server.identity
        && let Some(ref key_path) = identity_cfg.key_path
    {
        let path = std::path::Path::new(key_path);
        return Ok(identity::load_or_create_file_identity(path)?);
    }
    // keyring 4 uses zbus which calls block_on internally —
    // must run on a blocking thread to avoid runtime nesting
    match tokio::task::spawn_blocking(identity::load_or_create_keyring_identity)
        .await
        .map_err(|e| anyhow::anyhow!("keyring task panicked: {e}"))?
    {
        Ok(signer) => Ok(signer),
        Err(e) => {
            tracing::warn!(
                error = %e,
                "Keyring unavailable, falling back to file identity"
            );
            let default_path = dirs::config_dir()
                .ok_or_else(|| {
                    anyhow::anyhow!("Cannot determine config directory for identity key")
                })?
                .join("noren/identity.key");
            Ok(identity::load_or_create_file_identity(&default_path)?)
        }
    }
}

/// Build the Cedar policy engine from permission-set config.
///
/// Cedar policy files named by any permission set's `cedar_policies`
/// are combined into a single engine — the dispatch context carries
/// `permission_set`, so policies can branch per set. Fail closed: an
/// unreadable or unparsable policy file aborts startup rather than
/// running with a silently dropped gate.
#[cfg(feature = "cedar")]
fn load_cedar_engine(
    cfg: &config::Config,
) -> anyhow::Result<Option<noren_core::permissions::CedarEngine>> {
    let mut files = Vec::new();
    for (name, pset) in &cfg.permissions {
        for path in &pset.cedar_policies {
            let expanded = util::expand_tilde(path);
            let content = std::fs::read_to_string(&expanded).map_err(|e| {
                anyhow::anyhow!(
                    "permission set '{name}': failed to read Cedar policy file '{path}': {e}"
                )
            })?;
            files.push((name.clone(), path.clone(), content));
        }
    }
    if files.is_empty() {
        return Ok(None);
    }
    let combined = files
        .iter()
        .map(|(_, _, content)| content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let engine = noren_core::permissions::CedarEngine::from_policies(&combined).map_err(|e| {
        anyhow::anyhow!(
            "failed to parse Cedar policies ({}): {e}",
            files
                .iter()
                .map(|(name, path, _)| format!("{name}:{path}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    tracing::info!(
        files = files.len(),
        "Cedar policy engine enabled (second gate — can only further restrict)"
    );
    Ok(Some(engine))
}

/// Build the permission engine from config.
fn build_perm_engine(cfg: &config::Config) -> PermissionEngine {
    let mut engine = PermissionEngine::new();
    for (name, pset) in &cfg.permissions {
        let acl = PathAcl {
            ring: pset.ring,
            allow: pset.allow.clone(),
            deny: pset.deny.clone(),
            operations: pset.operations.iter().cloned().collect(),
            requires_approval: pset.approve.iter().cloned().collect(),
        };
        engine.add_permission_set(name.clone(), acl);

        if let Some(ring) = pset.ring {
            tracing::info!(
                permission_set = %name,
                ring = ring,
                "Permission ring"
            );
        }
    }

    // When no agents are configured, anonymous access uses the "readonly"
    // permission set. If it's missing, tools will fail with DeniedUnknown.
    // Warn loudly at startup so the operator knows why.
    if cfg.agents.is_empty() && !cfg.permissions.contains_key("readonly") {
        tracing::warn!(
            "No [permissions.readonly] in config. Anonymous agents use the \
             'readonly' permission set — without it, all path-based tools \
             (file_read, file_tree, etc.) will be denied. Add a \
             [permissions.readonly] section to grant access."
        );
    }

    engine.apply_ring_inheritance();
    warn_unresolvable_allow_roots(&engine);
    engine
}

/// Allow-glob roots that do not resolve in the gateway's own mount
/// namespace — the containerized-upstream shape (the S7 pentest's F3
/// finding, noren #13).
///
/// A path ACL whose allow root does not exist in the gateway's
/// namespace governs a tree the gateway cannot see: with a
/// containerized upstream (`-v ~/sandbox:/workspace`, the deployment
/// shape the modules' own startup hints recommend) the upstream's
/// paths never resolve here, so canonicalization fails and the ACL
/// evaluates the raw wire string — symlink targets are never
/// resolved, and a link inside the allowed tree can bypass deny
/// globs (live-proven in the S7 round; in the shared-namespace arm
/// the same attack is denied by canonicalization).
///
/// Returned as (permission set, allow glob, unresolved root).
fn unresolved_allow_roots(engine: &PermissionEngine) -> Vec<(String, String, std::path::PathBuf)> {
    engine
        .sets()
        .flat_map(|(name, acl)| {
            acl.allow.iter().filter_map(move |glob| {
                PermissionEngine::glob_root(glob)
                    .filter(|root| !root.exists())
                    .map(|root| (name.clone(), glob.clone(), root))
            })
        })
        .collect()
}

/// Warn loudly for every allow root that does not resolve in the
/// gateway's namespace: the deny-wins law's boundary made visible,
/// never silently narrowed (the noren #13 fix class — startup
/// warning + documentation; the mapping-based deny evaluation is a
/// recorded follow-up).
fn warn_unresolvable_allow_roots(engine: &PermissionEngine) {
    for (name, glob, root) in unresolved_allow_roots(engine) {
        tracing::warn!(
            permission_set = %name,
            allow_glob = %glob,
            unresolved_root = %root.display(),
            "Path ACL allow root does not resolve in the gateway's mount namespace \
             (containerized-upstream shape, noren #13). The gateway cannot canonicalize \
             tool arguments against this root: the path ACL degrades to raw-string \
             matching — symlinks are NOT resolved, so a link inside the allowed tree \
             can bypass deny globs (S7 pentest F3, live-proven), and allow/deny globs \
             must be written in the UPSTREAM's path terms. Restore canonicalization by \
             mounting the same path on both sides (e.g. -v /srv/data:/srv/data), mount \
             the volume read-only, or treat the upstream's own allowlist as the \
             enforcing boundary. See Security → Residual Risks in the docs."
        );
    }
}

/// Start a shared model server container for containerized agent execution.
///
/// Launches a llama-server container via Podman, mounts the first available
/// GGUF model, and polls `/health` until ready. Returns the endpoint URL
/// (rewritten for container access via `10.0.2.2`) and the container name.
async fn start_model_server_container(
    cfg: &config::Config,
) -> anyhow::Result<(String, u16, String)> {
    // Find the first chat/generate model with a resolved GGUF path
    let hub = model_hub::ModelHub::new().ok();
    let mut model_path: Option<std::path::PathBuf> = None;

    for model_cfg in cfg.models.values() {
        if !matches!(model_cfg.task.as_str(), "chat" | "generate") {
            continue;
        }
        if let Some(ref source) = model_cfg.source {
            if let Some(ref h) = hub
                && let Ok(uri) = model_hub::ModelUri::parse(source)
                && let Ok(p) = h.pull(&uri).await
            {
                model_path = Some(p);
                break;
            }
        } else if let Some(ref path_str) = model_cfg.model_path {
            let expanded = util::expand_tilde(path_str);
            let p = std::path::PathBuf::from(&expanded);
            if p.exists() {
                model_path = Some(p);
                break;
            }
        }
    }

    let gguf_path = model_path.ok_or_else(|| {
        anyhow::anyhow!("No chat/generate GGUF model found for model server container")
    })?;
    let gguf_str = gguf_path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Invalid model path"))?;

    // Pick a free port
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);

    let container_name = "noren-model-server".to_string();
    let image = &cfg.server.model_server_image;
    let parallel = cfg.budget.max_parallel.max(2);

    tracing::info!(
        image = %image,
        model = %gguf_str,
        port = port,
        "Starting shared model server container"
    );

    // Stop any leftover container with the same name
    let _ = tokio::process::Command::new("podman")
        .args(["rm", "-f", &container_name])
        .output()
        .await;

    let output = tokio::process::Command::new("podman")
        .arg("run")
        .arg("-d")
        .arg("--rm")
        .arg("--name")
        .arg(&container_name)
        .arg("--device")
        .arg("nvidia.com/gpu=all")
        .arg("-v")
        .arg(format!("{gguf_str}:/model/model.gguf:ro,Z"))
        .arg("-p")
        .arg(format!("127.0.0.1:{port}:8080"))
        .arg(image)
        .arg("-m")
        .arg("/model/model.gguf")
        .arg("-ngl")
        .arg("99")
        .arg("--parallel")
        .arg(parallel.to_string())
        .arg("--ctx-size")
        .arg("8192")
        .arg("--cont-batching")
        .output()
        .await
        .map_err(|e| anyhow::anyhow!("podman run failed: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(anyhow::anyhow!("Model server container failed: {stderr}"));
    }

    // Poll /health until ready (up to 120s)
    let client = reqwest::Client::new();
    let health_url = format!("http://127.0.0.1:{port}/health");
    for attempt in 0..240 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if let Ok(resp) = client.get(&health_url).send().await
            && resp.status().is_success()
        {
            tracing::info!(port = port, "Model server container is ready");
            let endpoint = format!("http://127.0.0.1:{port}/v1");
            return Ok((endpoint, port, container_name));
        }
        if attempt % 20 == 19 {
            tracing::info!(
                attempt = attempt + 1,
                "Still waiting for model server health..."
            );
        }
    }

    // Cleanup on timeout
    let _ = tokio::process::Command::new("podman")
        .args(["stop", &container_name])
        .output()
        .await;
    Err(anyhow::anyhow!(
        "Model server did not become healthy within 120s"
    ))
}

enum TransportMode {
    Http { no_tray: bool },
    Stdio,
}

async fn stdio(cfg: config::Config) -> anyhow::Result<()> {
    serve_inner(cfg, TransportMode::Stdio, false).await
}

async fn model_serve(
    config_path: Option<String>,
    bind: String,
    auto: bool,
    budget: Option<String>,
) -> anyhow::Result<()> {
    let cfg = config::Config::load(config_path.as_deref())?;

    if auto {
        let desktop_res = 2 * 1024 * 1024 * 1024; // 2 GB
        let summary = noren_model_server::hardware::detect(desktop_res);
        noren_model_server::hardware::print_summary(&summary);
        println!();
    }

    let vram_budget = budget
        .map(|b| util::parse_size_bytes(&b))
        .transpose()?
        .unwrap_or(0);

    let server_config = noren_model_server::ModelServerConfig {
        models: util::convert_model_configs(&cfg.models),
        bind: bind.clone(),
        vram_budget,
        desktop_reservation: 2 * 1024 * 1024 * 1024,
        routing: cfg.model_routing.clone().unwrap_or_default(),
    };

    let server = noren_model_server::ModelServer::new(server_config).await?;
    server.serve(&bind).await
}

pub(crate) async fn serve(
    cfg: config::Config,
    no_tray: bool,
    dev_mode: bool,
) -> anyhow::Result<()> {
    serve_inner(cfg, TransportMode::Http { no_tray }, dev_mode).await
}

async fn serve_inner(
    mut cfg: config::Config,
    mode: TransportMode,
    dev_mode: bool,
) -> anyhow::Result<()> {
    // Branded startup banner (before tracing, so it's always visible)
    {
        let version = env!("CARGO_PKG_VERSION");
        let profile = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        };
        eprintln!("noren v{version} ({profile})");
    }

    tracing::info!("Starting noren");

    // Bootstrap root identity (DID:key from Ed25519)
    let root_signer = Arc::new(bootstrap_identity(&cfg).await?);
    tracing::info!(
        root_did = %root_signer.did(),
        algorithm = %root_signer.algorithm(),
        "Root identity"
    );

    // Resolve the multi-replica cluster role (NAVRA-194). Workers
    // forward coordinator-owned state over HTTP; the coordinator
    // (and standalone gateways) keep everything local.
    let cluster_role = cluster::resolve_cluster_role(&cfg);
    tracing::info!(role = ?cluster_role, "Cluster role resolved");
    if let cluster::ClusterRole::Worker { coordinator_url } = &cluster_role {
        tracing::info!(
            coordinator = coordinator_url,
            "Worker replica: team/flow tools and the agent task API forward to the coordinator"
        );
    }

    // Build credential store from config mappings
    let credential_store = Arc::new(noren_core::credentials::MappedCredentialStore::new(
        cfg.credentials.clone(),
    ));
    if !cfg.credentials.is_empty() {
        tracing::info!(count = cfg.credentials.len(), "Credential mappings loaded");
    }

    let perm_engine = Arc::new(build_perm_engine(&cfg));

    // Build quota engine from rate limits in permission sets
    let mut quota_engine = noren_core::quota::QuotaEngine::new();
    for (name, pset) in &cfg.permissions {
        if let Some(ref rate_limit_str) = pset.rate_limit
            && let Some((max_str, window_str)) = rate_limit_str.split_once('/')
            && let (Ok(max_calls), Ok(window_secs)) =
                (max_str.parse::<u64>(), window_str.parse::<u64>())
        {
            quota_engine.add_limit(
                name.clone(),
                noren_core::quota::RateLimit {
                    max_calls,
                    window_secs,
                },
            );
            tracing::info!(
                permission_set = %name,
                max_calls = max_calls,
                window_secs = window_secs,
                "Rate limit"
            );
        }
    }

    // --- Build server builder with core infrastructure ---
    let process_table = noren_core::process::ProcessTable::new();
    let session_store: noren_core::session::SessionStore;

    if cfg.server.mcp_version == "2025-03-26" {
        tracing::warn!(
            "MCP version 2025-03-26 is deprecated — stateless dispatch (2026-07-28) is now the default. \
             Remove mcp_version from config.toml to use the new default."
        );
    }

    let metrics = std::sync::Arc::new(noren_core::metrics::Metrics::new());

    let mut builder = noren_core::McpServer::builder()
        .name("noren")
        .version(env!("CARGO_PKG_VERSION"))
        .mcp_version(&cfg.server.mcp_version)
        .hook_timeout(std::time::Duration::from_secs(cfg.server.hook_timeout_secs))
        .process_table(process_table.clone())
        .metrics(metrics.clone())
        .max_sessions(cfg.server.max_sessions)
        .session_ttl_secs(cfg.server.session_ttl_secs)
        // IFC declassification authority: the gateway's root signer.
        // Full-redaction recommendations from the safety pipeline are
        // routed through TaintTracker::declassify under this key,
        // producing signed witnesses.
        .declassification_authority(std::sync::Arc::new(
            noren_auth::ifc::DeclassificationAuthority::new(
                "noren-gateway",
                Box::new(std::sync::Arc::clone(&root_signer)),
            ),
        ));

    // Cedar action dispatch version (v2 namespaces upstream tool
    // calls under Action::"upstream_tool_call").
    #[cfg(feature = "cedar")]
    if cfg.server.cedar_action_version >= 2 {
        builder =
            builder.cedar_action_version(noren_core::CedarActionVersion::V2UpstreamNamespaced);
        tracing::info!(
            "Cedar action dispatch v2: upstream tool calls dispatch Action::\"upstream_tool_call\" with context.tool_name"
        );
    }

    // Cedar policy engine from [permissions.<set>] cedar_policies.
    // Fail closed: load errors abort startup before the server serves.
    #[cfg(feature = "cedar")]
    if let Some(engine) = load_cedar_engine(&cfg)? {
        builder = builder.cedar_engine(engine);
    }

    // Statically denied tools are hidden from tools/list by default
    // (deny-wins); operators can restore the historical listing.
    builder = builder.hide_denied_tools(cfg.server.hide_denied_tools.unwrap_or(true));
    if !cfg.server.hide_denied_tools.unwrap_or(true) {
        tracing::warn!(
            "hide_denied_tools = false — statically denied tools will be listed in tools/list \
             (their descriptions remain visible to agents; calls are still denied)"
        );
    }

    // Persistent session store (SQLite)
    {
        // navra→noren: resolved per-file (standing deployments keep
        // their session history; fresh ones start under noren).
        let session_db_path = noren_auth::paths::resolve_data_file("sessions.db");
        if let Some(parent) = session_db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match noren_memory::SqliteSessionBackend::open(&session_db_path) {
            Ok(backend) => {
                let existing = {
                    use noren_core::session::SessionBackend;
                    backend.count()
                };
                let store =
                    noren_core::session::SessionStore::with_backend(std::sync::Arc::new(backend));
                session_store = store.clone();
                builder = builder.session_store(store);
                tracing::info!(
                    path = %session_db_path.display(),
                    sessions = existing,
                    "Persistent session store enabled"
                );
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "Failed to open session DB, falling back to in-memory sessions"
                );
                session_store = noren_core::session::SessionStore::new();
                builder = builder.session_store(session_store.clone());
            }
        }
    }

    // Gateway blackbox — always on, append-only, hash-chained
    {
        // navra→noren: resolved per-file — a standing navra
        // blackbox keeps appending (history preserved); fresh
        // deployments start under noren.
        let bb_path = noren_auth::paths::resolve_data_file("blackbox.db");
        if let Some(parent) = bb_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match noren_core::blackbox::Blackbox::open(&bb_path) {
            Ok(bb) => {
                let bb = match memory_tools::build_pii_sanitizer(cfg.memory_pii_filter()) {
                    Some(filter) => {
                        tracing::info!("Blackbox PII filter enabled");
                        bb.with_pii_filter(filter)
                    }
                    None => bb,
                };
                if let Some(days) = cfg.memory_audit_retention_days() {
                    let deleted = bb.expire_older_than(days);
                    if deleted > 0 {
                        tracing::info!(deleted, days, "Retention: expired old blackbox entries");
                    }
                }
                let count = bb.count();
                builder = builder.blackbox(bb);
                tracing::info!(
                    path = %bb_path.display(),
                    entries = count,
                    "Blackbox enabled (append-only, hash-chained)"
                );
            }
            Err(e) => {
                tracing::error!(error = %e, "Failed to open blackbox — tool calls will NOT be recorded");
            }
        }
    }

    // Wire IFC policies and trusted paths from permission sets
    for (name, pset) in &cfg.permissions {
        let policy = noren_core::ifc::TaintedWritePolicy::from_str(&pset.tainted_write_policy)
            .unwrap_or_else(|e| {
                tracing::error!(permission_set = %name, error = %e, "Invalid IFC config, defaulting to Deny");
                noren_core::ifc::TaintedWritePolicy::Deny
            });
        builder = builder.ifc_policy(name.clone(), policy.clone());
        if policy != noren_core::ifc::TaintedWritePolicy::Allow {
            tracing::info!(
                permission_set = %name,
                policy = %pset.tainted_write_policy,
                "IFC tainted write policy"
            );
        }
        if !pset.trusted_paths.is_empty() {
            tracing::info!(
                permission_set = %name,
                count = pset.trusted_paths.len(),
                "IFC trusted paths configured"
            );
            builder = builder.trusted_paths(name.clone(), pset.trusted_paths.clone());
        }
    }

    // Wire path ACLs for gateway-level enforcement on upstream tools
    for (name, pset) in &cfg.permissions {
        let acl = PathAcl {
            ring: pset.ring,
            allow: pset.allow.clone(),
            deny: pset.deny.clone(),
            operations: pset.operations.iter().cloned().collect(),
            requires_approval: pset.approve.iter().cloned().collect(),
        };
        builder = builder.path_acl(name.clone(), acl);
    }

    // IFC + stateless mode warning
    if cfg.server.mcp_version != "2025-03-26" {
        let has_ifc_enforcement = cfg.permissions.values().any(|pset| {
            let p = noren_core::ifc::TaintedWritePolicy::from_str(&pset.tainted_write_policy)
                .unwrap_or(noren_core::ifc::TaintedWritePolicy::Deny);
            p != noren_core::ifc::TaintedWritePolicy::Allow
        });
        if has_ifc_enforcement {
            tracing::warn!(
                "IFC tainted_write_policy is active in stateless mode. \
                 Taint persists via server-side sessions keyed by agent name. \
                 All clients sharing the same identity share taint state — \
                 if one reads sensitive data, all are blocked from writing. \
                 This is safe (fail-closed) but may over-block in multi-client setups. \
                 Use session-based dispatch (mcp_version = \"2025-03-26\") or \
                 capability tokens for per-client taint isolation."
            );
        }
    }

    if quota_engine.has_limits() {
        builder = builder.quota_engine(quota_engine);
    }

    // --- Authentication ---
    // The revocation store loads BEFORE the authenticator chain is
    // wired: the shared list is both wired into the capability
    // authenticator (consulted on every authentication, fail-closed)
    // and handed to the /api operator surface (NAVRA-177, noren #16
    // item 6 — `with_revocation_list` had no callers before this).
    let revocations = Arc::new(crate::revocations::RevocationStore::load());
    builder = setup::auth::wire_auth(
        builder,
        &mut cfg,
        &root_signer,
        dev_mode,
        revocations.list(),
    )?;

    // --- Models and safety filters ---
    let mf = setup::models::load_models_and_filters(&cfg).await?;
    let models = mf.models;
    let safety_state = mf.safety_state;
    let mut running_endpoints = mf.running_endpoints;

    // --- Safety profiles ---
    builder = setup::safety::wire_safety_profiles(builder, &cfg, &safety_state);

    // --- Approval infrastructure ---
    let approvals = Arc::new(noren_core::permissions::ApprovalStore::with_grant_ttl(
        cfg.approval.timeout_secs,
        cfg.approval.grant_ttl_secs,
    ));
    let _notifier: Arc<dyn noren_core::notify::Notifier> = match cfg.approval.notify.as_str() {
        "dbus" => match noren_core::notify::DbusNotifier::new().await {
            Ok(n) => {
                tracing::info!("D-Bus notifier connected");
                Arc::new(n)
            }
            Err(e) => {
                tracing::warn!("D-Bus unavailable ({e}), falling back to CLI-only approvals");
                Arc::new(noren_core::notify::NoopNotifier)
            }
        },
        _ => Arc::new(noren_core::notify::NoopNotifier),
    };

    // --- Policy sync registry ---
    let endpoint_registry = std::sync::Arc::new(policy_sync::ToolEndpointRegistry::new());

    // --- Feature modules (exec, RAG, voice, vision, upstream, gRPC) ---
    let (mut builder, module_outputs) = setup::modules::wire_modules(
        builder,
        &cfg,
        &models,
        &perm_engine,
        &metrics,
        &credential_store,
        &endpoint_registry,
        &root_signer,
    )
    .await;
    let setup::modules::ModuleOutputs {
        exec_module,
        shared_chunk_store,
        rag_context_retriever,
        forge: _forge,
        embedding_model,
        _grpc_manager,
        _mdns_daemon,
    } = module_outputs;
    // Lean counterfactual: with the memory feature off, nothing consumes
    // the chunk-store handle (its only consumer is the memory tool wiring).
    #[cfg(not(feature = "memory"))]
    let _ = &shared_chunk_store;

    let mdns_enabled = cfg
        .server
        .discovery
        .as_ref()
        .map(|d| d.mdns)
        .unwrap_or(false);

    // --- Gateway tools ---
    builder = setup::tools::wire_cap_delegate(builder, &cfg, &root_signer);
    let mut builder = setup::tools::wire_sys_status(builder);

    // --- Audit log ---
    let audit_db_path = noren_auth::paths::resolve_data_file("audit.db");
    if let Some(parent) = audit_db_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let audit_sanitizer: Option<noren_memory::ContentSanitizer> = {
        let sanitizer_pipeline = memory_tools::build_pii_sanitizer(cfg.memory_pii_filter());
        sanitizer_pipeline.map(|pipeline| -> noren_memory::ContentSanitizer {
            Arc::new(move |content: &str| {
                memory_tools::sanitize_for_storage_sync(content, &Some(Arc::clone(&pipeline)))
            })
        })
    };
    let audit_log: Arc<noren_memory::AuditLog> =
        match noren_memory::audit::AuditLog::open(&audit_db_path) {
            Ok(log) => {
                let log = match audit_sanitizer {
                    Some(sanitizer) => log.with_sanitizer(sanitizer),
                    None => log,
                };
                tracing::info!(path = %audit_db_path.display(), "Audit log enabled");
                Arc::new(log)
            }
            Err(e) => {
                tracing::warn!(error = %e, "Failed to open audit DB, using in-memory");
                match noren_memory::audit::AuditLog::open_memory() {
                    Ok(log) => Arc::new(log),
                    Err(e2) => {
                        anyhow::bail!(
                            "Failed to open audit DB ({e}) and in-memory fallback ({e2})"
                        );
                    }
                }
            }
        };
    if let Some(days) = cfg.memory_audit_retention_days() {
        match audit_log.expire_older_than(days) {
            Ok(n) if n > 0 => {
                tracing::info!(deleted = n, days, "Retention: expired old audit entries")
            }
            _ => {}
        }
    }

    // --- Flow orchestration tools ---
    let flow_registry = Arc::new(flow_tools::FlowRegistry::new());
    let resolved_flow_dirs = setup::tools::resolve_flow_dirs(&cfg);
    // Per-agent flow ownership: which agent started/escalated/resumed
    // each flow. flow_status/flow_result deny cross-agent reads.
    let flow_owners: setup::tools::FlowOwnerLedger =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    builder =
        setup::tools::wire_flow_tools(builder, &cfg, &flow_registry, &audit_log, &flow_owners);

    // --- Team orchestration tools ---
    let reasoning_pii_filter = setup::models::build_reasoning_pii_filter(&cfg, &safety_state);
    let (
        mut builder,
        team_registry_ref,
        agent_task_api,
        _trigger_registry,
        mut trigger_webhook_router,
    ) = setup::tools::wire_team_tools(
        builder,
        &cfg,
        &root_signer,
        &models,
        &exec_module,
        &embedding_model,
        &flow_registry,
        &audit_log,
        &resolved_flow_dirs,
        &flow_owners,
        &reasoning_pii_filter,
        &mut running_endpoints,
        cluster_role.is_worker(),
    )
    .await;

    // Ensure the warm-pool bootstrap token Secret exists at startup,
    // so the pool's SandboxTemplate can start pods before the first
    // claim (claims re-apply it to keep it current). Failure is
    // non-fatal: cold-create still works. Workers skip it — the
    // coordinator owns spawning.
    if !cluster_role.is_worker()
        && let Some(ns) = cfg.server.kubernetes_namespace.as_ref()
        && let Some(pool) = cfg.server.kubernetes_warm_pool.clone()
    {
        let k8s = agent_spawn::KubernetesAgentConfig {
            namespace: ns.clone(),
            context: cfg.server.kubernetes_context.clone(),
            gateway_service: cfg.server.kubernetes_gateway_service.clone(),
            gateway_port: cfg.server.kubernetes_gateway_port,
            warm_pool: Some(pool.clone()),
        };
        let signer = Arc::clone(&root_signer);
        let root_payload = agent_task_api.root_payload.clone();
        tokio::spawn(async move {
            if let Err(e) =
                agent_spawn::ensure_pool_bootstrap_secret(&k8s, &pool, &signer, &root_payload).await
            {
                tracing::warn!(
                    pool = %pool,
                    error = %e,
                    "Warm-pool bootstrap secret ensure failed at startup"
                );
            }
        });
    }

    // --- Knowledge memory tools (konro #1 Phase 2: behind the
    // default-off `memory` feature; the knowledge store + memory_*
    // tools + pii_report are the memory-feature integration) ---
    // pii_metrics is core-typed and feeds the transport/UI layer
    // regardless of the memory gate.
    let pii_metrics: Option<Arc<noren_core::safety::PiiMetrics>> =
        Some(Arc::new(noren_core::safety::PiiMetrics::new()));
    #[cfg(feature = "memory")]
    let pii_sanitizer = memory_tools::build_pii_sanitizer(cfg.memory_pii_filter());
    #[cfg(feature = "memory")]
    if pii_sanitizer.is_some() {
        tracing::info!(
            profile = cfg.memory_pii_filter(),
            "PII filter enabled for memory ingestion and audit logs"
        );
    }

    #[cfg(feature = "memory")]
    let knowledge_store: Option<Arc<std::sync::Mutex<noren_memory::KnowledgeStore>>> = {
        let kb_path = noren_auth::paths::resolve_data_file("knowledge.db");
        if let Some(parent) = kb_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match noren_memory::KnowledgeStore::open(&kb_path) {
            Ok(store) => {
                tracing::info!(path = %kb_path.display(), "Knowledge store opened");
                Some(Arc::new(std::sync::Mutex::new(store)))
            }
            Err(e) => {
                tracing::warn!(error = %e, "Failed to open knowledge store, memory tools disabled");
                None
            }
        }
    };
    // The lean counterfactual: no knowledge store (the memory-feature
    // integration is one flag away); the extraction hook skips its
    // Some-branch exactly as it does on an open failure.
    #[cfg(not(feature = "memory"))]
    let knowledge_store: Option<Arc<std::sync::Mutex<noren_memory::KnowledgeStore>>> = None;

    #[cfg(feature = "memory")]
    {
        builder = setup::tools::wire_memory_tools(
            builder,
            &cfg,
            &knowledge_store,
            &shared_chunk_store,
            &pii_sanitizer,
            &pii_metrics,
        );
    }

    // --- Registry proxy tools ---
    builder = setup::tools::wire_registry_tools(builder, &cfg);

    // --- Audit query tool ---
    builder = setup::tools::wire_audit_query(builder, &audit_log);

    // --- plan_execute + build_test ---
    let server_cell: Arc<std::sync::OnceLock<Arc<noren_core::McpServer>>> =
        Arc::new(std::sync::OnceLock::new());
    builder = setup::tools::wire_late_tools(builder, &cfg, &perm_engine, &server_cell);

    // --- Resources (flow://, noren://) ---
    let boot_instant = std::time::Instant::now();
    builder = setup::resources::wire_flow_resources(builder, &audit_log);
    builder = setup::resources::wire_kernel_resources(
        builder,
        &process_table,
        &session_store,
        &server_cell,
        boot_instant,
    );

    // --- SSE broadcaster + hooks ---
    let broadcaster = noren_core::transport::SseBroadcaster::new();
    let mut builder = builder.broadcaster(broadcaster.clone());
    builder = setup::hooks::wire_hooks(builder, &cfg, &safety_state, &knowledge_store);

    // --- Policy sync filter ---
    let (policy_sync_filter, policy_sync_handle) = policy_sync::PolicySyncFilter::new();
    builder = builder.tool_filter(policy_sync_filter);

    // --- Build server ---
    let server = Arc::new(builder.build());
    let _ = server_cell.set(Arc::clone(&server));
    team_registry_ref.set_tool_operations(server.tool_operations());

    // --- Upstream list_changed refresh loops ---
    // Each watcher re-runs the full discovery pipeline (scanner,
    // manifest verification, bounds) when its upstream announces a
    // tool-list change, and atomically swaps the registry.
    for watcher in server.take_upstream_watchers() {
        let server = Arc::clone(&server);
        tokio::spawn(watcher.run(server));
    }

    // --- Config watcher for hot reload ---
    let _config_watcher = if cfg.server.config_watch {
        let config_path = config::Config::default_config_path();
        let (tx, mut rx) = tokio::sync::watch::channel(std::sync::Arc::new(cfg.clone()));
        match config_watcher::ConfigWatcher::new(
            config_path,
            cfg.server.config_watch_debounce_ms,
            tx,
        ) {
            Ok(w) => {
                let registry = Arc::clone(&endpoint_registry);
                tokio::spawn(async move {
                    while rx.changed().await.is_ok() {
                        let new_cfg = rx.borrow().clone();
                        let blocked = registry.evaluate_config(&new_cfg.upstream);
                        let changed = policy_sync_handle.update_blocked(blocked);
                        if changed > 0 {
                            tracing::info!(
                                changed,
                                "Policy sync: tool availability updated after config reload"
                            );
                        }
                    }
                });
                Some(w)
            }
            Err(e) => {
                tracing::warn!(error = %e, "Failed to start config watcher");
                None
            }
        }
    } else {
        None
    };

    tracing::info!(
        tools = server.tool_count(),
        prompts = server.prompt_count(),
        resources = server.resource_count(),
        "Server ready"
    );

    // --- Run transport ---
    match mode {
        TransportMode::Stdio => {
            noren_core::transport::run_stdio_server(server)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        }
        TransportMode::Http { no_tray } => {
            setup::transport::run_http_transport(
                setup::transport::TransportState {
                    server,
                    broadcaster,
                    cfg: cfg.clone(),
                    root_signer: Arc::clone(&root_signer),
                    revocations,
                    approvals,
                    flow_registry,
                    agent_task_api,
                    cluster_role,
                    resolved_flow_dirs,
                    models,
                    trigger_webhook_router: trigger_webhook_router.take(),
                    rag_context_retriever,
                    pii_metrics,
                    mdns_enabled,
                },
                no_tray,
            )
            .await?;
        }
    }

    // --- Stop runtime-served models ---
    for (runtime, endpoint) in &running_endpoints {
        tracing::info!(url = %endpoint.url, backend = ?endpoint.backend, "Stopping model runtime");
        if let Err(e) = runtime.stop(endpoint).await {
            tracing::error!(error = %e, "Failed to stop model runtime");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use noren_core::protocol::{ReadResourceResult, ResourceContent};
    use noren_protocol::compat::{CallToolResultExt, tool_input_schema};

    fn extract_resource_text(rc: &ResourceContent) -> String {
        match rc {
            ResourceContent::TextResourceContents { text, .. } => text.clone(),
            ResourceContent::BlobResourceContents { blob, .. } => blob.clone(),
            // ResourceContents is #[non_exhaustive] upstream.
            _ => String::new(),
        }
    }

    /// Helper: build a resource handler closure for noren://proc.
    fn proc_handler(pt: &noren_core::process::ProcessTable) -> noren_core::ResourceHandler {
        let pt = pt.clone();
        Arc::new(move |uri: String, _ctx| {
            let pt = pt.clone();
            Box::pin(async move {
                let agents = pt.snapshot();
                let json = serde_json::json!({ "agents": agents });
                ReadResourceResult::new(vec![ResourceContent::TextResourceContents {
                    uri,
                    mime_type: Some("application/json".to_string()),
                    text: serde_json::to_string_pretty(&json).unwrap_or_default(),
                    meta: None,
                }])
            })
        })
    }

    /// Helper: build a resource handler closure for noren://sessions.
    fn sessions_handler(ss: &noren_core::session::SessionStore) -> noren_core::ResourceHandler {
        let ss = ss.clone();
        Arc::new(move |uri: String, _ctx| {
            let ss = ss.clone();
            Box::pin(async move {
                let sessions = ss.list_all();
                let count = sessions.len();
                let session_list: Vec<serde_json::Value> = sessions
                    .iter()
                    .map(|s| {
                        serde_json::json!({
                            "id": s.id,
                            "agent": s.agent.name,
                            "created_at": s.created_at,
                        })
                    })
                    .collect();
                let json = serde_json::json!({
                    "count": count,
                    "sessions": session_list,
                });
                ReadResourceResult::new(vec![ResourceContent::TextResourceContents {
                    uri,
                    mime_type: Some("application/json".to_string()),
                    text: serde_json::to_string_pretty(&json).unwrap_or_default(),
                    meta: None,
                }])
            })
        })
    }

    /// Helper: build a resource handler closure for noren://version.
    fn version_handler() -> noren_core::ResourceHandler {
        let boot = std::time::Instant::now();
        Arc::new(move |uri: String, _ctx| {
            Box::pin(async move {
                let json = serde_json::json!({
                    "name": "noren",
                    "version": env!("CARGO_PKG_VERSION"),
                    "protocol_version": noren_core::protocol::PROTOCOL_VERSION,
                    "crates": 20,
                    "uptime_secs": boot.elapsed().as_secs(),
                });
                ReadResourceResult::new(vec![ResourceContent::TextResourceContents {
                    uri,
                    mime_type: Some("application/json".to_string()),
                    text: serde_json::to_string_pretty(&json).unwrap_or_default(),
                    meta: None,
                }])
            })
        })
    }

    #[tokio::test]
    async fn kernel_proc_returns_valid_json() {
        let pt = noren_core::process::ProcessTable::new();
        pt.record_call("claude", "dev", None, None, "file_read");
        pt.complete_call("claude", "file_read");
        pt.record_denied("claude", "dev", None, None);

        let handler = proc_handler(&pt);
        let ctx = noren_core::auth::CallContext::new(
            noren_core::auth::AgentIdentity::new("tester", "dev"),
            "test-session",
        );
        let result = handler("noren://proc".to_string(), ctx).await;

        assert_eq!(result.contents.len(), 1);
        let text = extract_resource_text(&result.contents[0]);
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let agents = parsed["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0]["name"], "claude");
        assert_eq!(agents[0]["call_count"], 1);
        assert_eq!(agents[0]["denied_count"], 1);
    }

    #[tokio::test]
    async fn kernel_sessions_returns_valid_json() {
        let ss = noren_core::session::SessionStore::new();
        ss.create(noren_core::session::Session {
            id: "abc-123".to_string(),
            agent: noren_core::auth::AgentIdentity::new("claude", "dev"),
            client_info: noren_core::protocol::ClientInfo::new("test", ""),
            initialized: true,
            context_label: noren_core::ifc::DataLabel::TRUSTED_PUBLIC,
            created_at: 1715000000,
            last_accessed: 1715000000,
        });

        let handler = sessions_handler(&ss);
        let ctx = noren_core::auth::CallContext::new(
            noren_core::auth::AgentIdentity::new("tester", "dev"),
            "test-session",
        );
        let result = handler("noren://sessions".to_string(), ctx).await;

        assert_eq!(result.contents.len(), 1);
        let text = extract_resource_text(&result.contents[0]);
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["count"], 1);
        let sessions = parsed["sessions"].as_array().unwrap();
        assert_eq!(sessions[0]["id"], "abc-123");
        assert_eq!(sessions[0]["agent"], "claude");
        assert_eq!(sessions[0]["created_at"], 1715000000);
    }

    #[tokio::test]
    async fn kernel_version_has_expected_fields() {
        let handler = version_handler();
        let ctx = noren_core::auth::CallContext::new(
            noren_core::auth::AgentIdentity::new("tester", "dev"),
            "test-session",
        );
        let result = handler("noren://version".to_string(), ctx).await;

        assert_eq!(result.contents.len(), 1);
        let text = extract_resource_text(&result.contents[0]);
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["name"], "noren");
        assert!(parsed["version"].is_string());
        assert_eq!(
            parsed["protocol_version"],
            noren_core::protocol::PROTOCOL_VERSION
        );
        assert!(parsed["crates"].is_number());
        assert!(parsed["uptime_secs"].is_number());
    }

    #[tokio::test]
    async fn kernel_tools_via_server() {
        // Build a minimal server with a couple of tools, then verify
        // the tool_names() method that noren://tools relies on.
        use noren_core::protocol::ToolDefinition;

        let server = noren_core::McpServer::builder()
            .name("test")
            .version("0.1.0")
            .allow_anonymous()
            .tool(
                ToolDefinition::new("file_read", "Read a file", tool_input_schema(None, None)),
                |_args, _ctx| Box::pin(async { noren_core::protocol::CallToolResult::text("ok") }),
            )
            .tool(
                ToolDefinition::new("git_status", "Git status", tool_input_schema(None, None)),
                |_args, _ctx| Box::pin(async { noren_core::protocol::CallToolResult::text("ok") }),
            )
            .build();

        let names = server.tool_names();
        assert!(names.contains(&"file_read".to_string()));
        assert!(names.contains(&"git_status".to_string()));
        // Also includes gateway IFC tools registered in build()
        assert!(names.contains(&"noren_var_list".to_string()));
    }

    // --- unresolved allow roots (noren #13: the startup
    // ACL-degradation warning) ---

    #[test]
    fn unresolved_allow_roots_reports_only_gateway_invisible_roots() {
        // The pentest's shape: one allow glob anchored at a root the
        // gateway cannot see (the containerized upstream's
        // namespace), one anchored at a real local tree, plus globs
        // with no namespace anchor at all. Only the invisible root
        // is reported.
        let dir = tempfile::tempdir().unwrap();
        let resolvable = dir.path().join("srv-data");
        std::fs::create_dir(&resolvable).unwrap();

        let mut cfg = config::Config::default();
        for (name, allow) in [
            (
                "agent",
                vec![
                    "/nonexistent-container-ns/**".to_string(),
                    format!("{}/**", resolvable.display()),
                ],
            ),
            ("relative", vec!["docs/**".to_string()]),
            ("bare", vec!["**".to_string()]),
        ] {
            cfg.permissions.insert(
                name.to_string(),
                config::PermissionSet {
                    allow,
                    ..Default::default()
                },
            );
        }

        let engine = build_perm_engine(&cfg);
        let findings = unresolved_allow_roots(&engine);
        assert_eq!(
            findings.len(),
            1,
            "only the invisible root, got: {findings:?}"
        );
        assert_eq!(findings[0].0, "agent");
        assert_eq!(findings[0].1, "/nonexistent-container-ns/**");
        assert_eq!(
            findings[0].2,
            std::path::PathBuf::from("/nonexistent-container-ns")
        );
    }

    #[test]
    fn unresolved_allow_roots_ring_clamped_glob_not_warned() {
        // A ring that broadens beyond its parent gets its allow glob
        // CLAMPED away at inheritance — the effective engine no
        // longer honors it, so it must not warn (the warning covers
        // the effective ACL state).
        let mut cfg = config::Config::default();
        cfg.permissions.insert(
            "parent".to_string(),
            config::PermissionSet {
                ring: Some(0),
                allow: vec!["/nonexistent-parent/**".to_string()],
                ..Default::default()
            },
        );
        cfg.permissions.insert(
            "child".to_string(),
            config::PermissionSet {
                ring: Some(1),
                // Broadens outside the parent's allow — clamped away.
                allow: vec!["/nonexistent-child/**".to_string()],
                ..Default::default()
            },
        );

        let engine = build_perm_engine(&cfg);
        let findings = unresolved_allow_roots(&engine);
        let names: Vec<&str> = findings.iter().map(|(n, _, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec!["parent"],
            "clamped glob must not warn, got: {findings:?}"
        );
    }
}

#[cfg(test)]
mod cedar_wiring_tests {
    use super::*;

    #[cfg(feature = "cedar")]
    fn cfg_with_cedar(files: &[String]) -> config::Config {
        let mut cfg = config::Config::default();
        cfg.permissions.insert(
            "dev".to_string(),
            config::PermissionSet {
                cedar_policies: files.to_vec(),
                ..Default::default()
            },
        );
        cfg
    }

    #[test]
    fn cedar_policies_config_parses_from_toml() {
        let toml_str = r#"
            [server]
            tcp = "127.0.0.1:9315"

            [permissions.dev]
            ring = 2
            cedar_policies = ["policies/owasp-asi-baseline.cedar", "local.cedar"]
        "#;
        let cfg: config::Config = toml::from_str(toml_str).unwrap();
        assert_eq!(
            cfg.permissions["dev"].cedar_policies,
            vec![
                "policies/owasp-asi-baseline.cedar".to_string(),
                "local.cedar".to_string()
            ]
        );
    }

    #[cfg(feature = "cedar")]
    #[test]
    fn load_cedar_engine_combines_files_and_enforces() {
        let dir = tempfile::tempdir().unwrap();
        let baseline = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("policies/owasp-asi-baseline.cedar");
        let local = dir.path().join("local.cedar");
        std::fs::write(
            &local,
            r#"forbid(principal, action == Action::"file_read", resource);"#,
        )
        .unwrap();

        let cfg = cfg_with_cedar(&[
            baseline.to_string_lossy().into_owned(),
            local.to_string_lossy().into_owned(),
        ]);
        let engine = load_cedar_engine(&cfg)
            .expect("loading should succeed")
            .expect("engine should be constructed");
        // Policy from the second file is enforced alongside the baseline.
        let mut ctx = std::collections::HashMap::new();
        ctx.insert("trust_state".to_string(), "normal".to_string());
        assert!(
            matches!(
                engine.is_authorized("agent", "file_read", "/tmp/x", &ctx),
                noren_core::permissions::CedarDecision::Deny(_)
            ),
            "local forbid must combine with the baseline"
        );
        // Baseline rules still present (git_status permitted for normal).
        assert!(matches!(
            engine.is_authorized("agent", "git_status", "/tmp/x", &ctx),
            noren_core::permissions::CedarDecision::Allow
        ));
    }

    #[cfg(feature = "cedar")]
    #[test]
    fn load_cedar_engine_no_files_is_none() {
        let cfg = cfg_with_cedar(&[]);
        assert!(load_cedar_engine(&cfg).unwrap().is_none());
    }

    #[cfg(feature = "cedar")]
    #[test]
    fn load_cedar_engine_missing_file_fails_closed() {
        let cfg = cfg_with_cedar(&["/nonexistent/policy.cedar".to_string()]);
        assert!(load_cedar_engine(&cfg).is_err());
    }

    #[cfg(feature = "cedar")]
    #[test]
    fn load_cedar_engine_bad_policy_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.cedar");
        std::fs::write(&bad, "this is not cedar").unwrap();
        let cfg = cfg_with_cedar(&[bad.to_string_lossy().into_owned()]);
        assert!(load_cedar_engine(&cfg).is_err());
    }
}
