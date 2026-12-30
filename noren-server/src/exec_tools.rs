//! Command execution tools for noren.
//!
//! Provides the `exec_run` tool for running shell commands inside
//! OpenShell sandboxes. Extracted from the former `noren-tools-exec` crate.

use konro_adapters::personas::ShellPolicy;
use noren_core::auth::CallContext;
use noren_core::protocol::{CallToolResult, Content};
use noren_macros::tool;
use noren_model_runtime::openshell::ComputeDriverClient;
use noren_protocol::compat::CallToolResultExt;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tonic::transport::Channel;
use vstd::prelude::*;

/// The konro shell gate (konro #1 step 2): the personas' command
/// policies evaluated against the shell command string BEFORE exec —
/// the "denied by permission, not by request" layer.
///
/// Resolution (KONRO-002, konro #2): a caller whose token carries the
/// mint-stamped persona claim at the current spec version — minted by
/// konro-adapters' `mint_persona_token`, provenance-verified by
/// [`konro_adapters::personas::resolve_persona`] — gets that
/// persona's own `shell_policy` (the persona text is the spec — the
/// orchestrator holds the law itself; the auditor holds no shell at
/// all). Every other caller — permission-set agents, free-form
/// capability tokens, claim-less persona-shaped tokens (the S7
/// pentest's forged orchestrator) — gets the deployment default (the
/// org-wide destructive-git law) installed when the konro module is
/// enabled, with a loud warn for the persona-shaped/ghost/mismatch
/// cases and the re-mint error on stale spec versions. No gate
/// installed: exec_run behaves exactly as before.
pub struct ShellGate {
    /// The policy for callers that are not konro personas
    /// (permission-set agents, free-form capability tokens). `None`
    /// = no default command rules (persona policies still apply) —
    /// the `exec_shell_policy = false` configuration.
    default_policy: Option<ShellPolicy>,
}

impl ShellGate {
    /// Install a gate; `default_policy` applies to every caller that
    /// is not a recognized konro persona (`None` = no default rules).
    pub fn new(default_policy: Option<ShellPolicy>) -> Self {
        Self { default_policy }
    }

    /// The caller's command policy, resolved per the module docs.
    /// `None` = no command-level denies (persona without a shell
    /// policy — or no gate installed, handled by the caller).
    ///
    /// KONRO-002 (konro #2): authority binds on MINT PROVENANCE —
    /// the persona/spec-version claims stamped into the signed token
    /// by konro-adapters' `mint_persona_token` — never on capability
    /// shape. The S7 pentest minted a persona-exact orchestrator
    /// shape outside the konro mint and it passed this gate live
    /// (receiving `shell_policy: None` — no command denies at all);
    /// with claim-bound resolution a claim-less token gets the
    /// deployment default plus a loud signal, a stale spec version
    /// gets the re-mint error, and only a konro-minted,
    /// version-current, shape-agreeing token gets persona authority.
    pub fn policy_for(&self, ctx: &CallContext) -> Option<&ShellPolicy> {
        match &ctx.agent.capabilities {
            Some(caps) => {
                use konro_adapters::personas::PersonaResolution;
                let resolution = konro_adapters::personas::resolve_persona(
                    caps.persona.as_deref(),
                    caps.spec_version.as_deref(),
                    &caps.operations,
                    &caps.tools,
                    &konro_adapters::personas::spec_version(),
                    // Legacy shape bridge OFF: the grandfathering path
                    // is explicit (a konro-adapters API), not the gate's
                    // default — shape is not provenance.
                    false,
                );
                match &resolution {
                    PersonaResolution::Persona(spec) | PersonaResolution::Legacy(spec) => {
                        spec.shell_policy.as_ref()
                    }
                    PersonaResolution::Default(reason) => {
                        // Loud where the S7 pentest demanded a signal
                        // (its class (c): the fall-to-default fired with
                        // "no error, no audit line, no mismatch
                        // signal"): persona-shaped claim-less tokens
                        // (F4 — a standing legacy token or a forgery),
                        // ghost claims, claim/shape mismatches.
                        // Ordinary non-persona callers stay quiet.
                        if !matches!(reason, konro_adapters::personas::NoPersona::NoClaim) {
                            tracing::warn!(
                                agent = %ctx.agent.name,
                                "konro shell gate: persona authority withheld — {resolution}"
                            );
                        }
                        self.default_policy.as_ref()
                    }
                    PersonaResolution::ReMint { .. } => {
                        // The loud re-mint (the b5da5f5c silent-demotion
                        // class): standing tokens invalidated by a spec
                        // edit must say so — never demote silently.
                        tracing::warn!(
                            agent = %ctx.agent.name,
                            "konro shell gate: {resolution}"
                        );
                        self.default_policy.as_ref()
                    }
                }
            }
            None => self.default_policy.as_ref(),
        }
    }
}

pub struct ExecState {
    client: ComputeDriverClient<Channel>,
    pub sandboxes: Mutex<HashMap<String, String>>,
    shell_gate: Option<ShellGate>,
}

impl ExecState {
    pub fn new(client: ComputeDriverClient<Channel>) -> Self {
        Self {
            client,
            sandboxes: Mutex::new(HashMap::new()),
            shell_gate: None,
        }
    }

    /// Install the konro shell gate (see [`ShellGate`]).
    pub fn with_shell_gate(mut self, gate: ShellGate) -> Self {
        self.shell_gate = Some(gate);
        self
    }

    pub fn register_sandbox(&self, did: String, sandbox_id: String) {
        self.sandboxes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(did, sandbox_id);
    }

    pub fn remove_sandbox(&self, did: &str) {
        self.sandboxes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(did);
    }
}

pub fn exec_run_tool(
    state: Arc<ExecState>,
) -> (
    noren_core::protocol::ToolDefinition,
    noren_core::ToolHandler,
) {
    handle_exec_run_handler(state)
}

#[tool(
    name = "exec_run",
    description = "Execute a command inside the agent's sandbox workspace. Returns stdout, stderr, and exit code."
)]
async fn handle_exec_run(
    #[arg(description = "Command and arguments, e.g. [\"cargo\", \"build\", \"--release\"]")]
    command: Vec<String>,
    #[arg(description = "Working directory inside the sandbox (default: /workspace)")] working_dir: Option<String>,
    #[arg(description = "Command timeout in seconds (default: 60, max: 300)")] timeout_secs: Option<
        u64,
    >,
    #[arg(description = "Additional environment variables for the command")] env: Option<
        HashMap<String, String>,
    >,
    ctx: CallContext,
    #[state] state: Arc<ExecState>,
) -> CallToolResult {
    if command.is_empty() {
        return CallToolResult::error_msg("exec_run requires a non-empty 'command' array");
    }

    // The konro shell seam: persona command policy against the
    // command argv, BEFORE exec. Deny-wins; a denial is a permission
    // error, never a request for approval. check_argv hardens the
    // joined-string match against argv games (wrapper interpreters,
    // absolute paths, git option positioning, ssh remotes — audit F1).
    if let Some(gate) = &state.shell_gate
        && let Some(policy) = gate.policy_for(&ctx)
        && policy.check_argv(&command) == noren_auth::permissions::ToolPolicy::Deny
    {
        tracing::warn!(
            agent = %ctx.agent.name,
            cmd = ?command,
            "exec_run: command denied by shell policy"
        );
        return CallToolResult::error_msg(format!(
            "Permission denied: shell command blocked by policy: {}",
            command.join(" ")
        ));
    }

    let working_dir = working_dir.unwrap_or_else(|| "/workspace".to_string());
    let working_path = Path::new(&working_dir);

    if working_path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return CallToolResult::error_msg(
            "working_dir must not contain '..' components (path traversal denied)",
        );
    }

    if !working_path.starts_with("/workspace") {
        return CallToolResult::error_msg(
            "working_dir must be within /workspace (path traversal denied)",
        );
    }

    let timeout_secs = timeout_secs.unwrap_or(60).clamp(1, 300) as u32;
    let env = env.unwrap_or_default();

    let did = match &ctx.agent.did {
        Some(d) => d.clone(),
        None => {
            return CallToolResult::error_msg("exec_run requires agent DID to identify sandbox");
        }
    };

    let sandbox_id = {
        let sandboxes = state.sandboxes.lock().unwrap_or_else(|e| e.into_inner());
        match sandboxes.get(&did) {
            Some(id) => id.clone(),
            None => {
                return CallToolResult::error_msg(format!("no sandbox registered for agent {did}"));
            }
        }
    };

    tracing::info!(
        sandbox = %sandbox_id,
        agent = %did,
        cmd = ?command,
        "exec_run"
    );

    let mut req = tonic::Request::new(noren_model_runtime::openshell::ExecCommandRequest {
        sandbox_id,
        command: command.clone(),
        working_dir,
        env,
        timeout_secs,
    });
    // Inject traceparent from task-local if available.
    if let Ok(trace_id) = noren_model_runtime::openshell::TRACE_ID.try_with(|t| t.clone())
        && !trace_id.is_empty()
    {
        static SPAN_CTR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let ctr = SPAN_CTR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let traceparent = format!("00-{trace_id}-{ctr:016x}-01");
        if let Ok(val) = traceparent.parse() {
            req.metadata_mut().insert("traceparent", val);
        }
    }

    let resp = state.client.clone().exec_command(req).await;

    match resp {
        Ok(resp) => {
            let r = resp.into_inner();
            let mut output = String::new();
            if !r.stdout.is_empty() {
                output.push_str(&r.stdout);
            }
            if !r.stderr.is_empty() {
                if !output.is_empty() {
                    output.push_str("\n--- stderr ---\n");
                }
                output.push_str(&r.stderr);
            }
            if output.is_empty() {
                output.push_str("(no output)");
            }
            output.push_str(&format!("\n\nexit code: {}", r.exit_code));

            if r.exit_code != 0 {
                CallToolResult::error(vec![Content::text(output)])
            } else {
                CallToolResult::success(vec![Content::text(output)])
            }
        }
        Err(e) => CallToolResult::error_msg(format!("exec_run failed: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use noren_core::auth::AgentIdentity;
    use noren_protocol::compat::CallToolResponseExt;

    fn test_ctx(did: Option<&str>) -> CallContext {
        CallContext::new(
            AgentIdentity {
                name: "test-agent".to_string(),
                permissions: "restricted".to_string(),
                signing_key: None,
                did: did.map(String::from),
                capabilities: None,
                model: None,
                allowed_upstreams: Vec::new(),
                max_concurrent: None,
                max_context: None,
                wimse: None,
            },
            "test-session",
        )
    }

    /// A CallContext whose resolved capabilities match a konro
    /// persona's exact envelope, carrying the mint-stamped claims
    /// (KONRO-002): what `mint_persona_token` produces — the spec's
    /// exact sets plus the persona + spec-version claims. The
    /// shape alone is NOT identity for the gate; the claims are.
    fn persona_ctx(name: &str) -> CallContext {
        use std::collections::HashSet;
        let spec = konro_adapters::personas::persona(name).expect("known persona");
        let identity = AgentIdentity {
            name: format!("test-{name}"),
            permissions: "restricted".to_string(),
            signing_key: None,
            did: Some(format!("did:key:z{name}")),
            capabilities: Some(noren_core::auth::capability::ResolvedCapabilities {
                issuer_did: "did:key:zRoot".to_string(),
                subject_did: format!("did:key:z{name}"),
                ring: spec.ring,
                paths: Vec::new(),
                operations: spec
                    .capability
                    .operations
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<HashSet<_>>(),
                tools: spec.capability.tools.clone(),
                credentials: Vec::new(),
                expires_at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    + 3600,
                obo_sub: None,
                aud: None,
                obo: None,
                nonce: [0; 16],
                parent: None,
                iat: 0,
                sandbox: None,
                act_chain: Vec::new(),
                persona: Some(name.to_string()),
                spec_version: Some(konro_adapters::personas::spec_version()),
            }),
            model: None,
            allowed_upstreams: Vec::new(),
            max_concurrent: None,
            max_context: None,
            wimse: None,
        };
        CallContext::new(identity, "test-session")
    }

    /// The same persona-exact shape WITHOUT the claims (KONRO-002):
    /// a standing pre-claim token or — the S7 pentest's F4 row — a
    /// token minted outside `mint_persona_token` with a stolen
    /// persona-exact union. Provenance-blind at the payload level;
    /// the gate must not care about the difference in shape.
    fn forged_persona_ctx(name: &str) -> CallContext {
        let mut ctx = persona_ctx(name);
        if let Some(ref mut caps) = ctx.agent.capabilities {
            caps.persona = None;
            caps.spec_version = None;
        }
        ctx
    }

    fn gated_state() -> Arc<ExecState> {
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        Arc::new(
            ExecState::new(ComputeDriverClient::new(channel)).with_shell_gate(ShellGate::new(
                Some(konro_adapters::personas::org_default_shell_policy()),
            )),
        )
    }

    /// A gate with NO default policy (exec_shell_policy = false):
    /// persona policies still apply, foreign callers get no rules.
    fn persona_only_state() -> Arc<ExecState> {
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        Arc::new(
            ExecState::new(ComputeDriverClient::new(channel)).with_shell_gate(ShellGate::new(None)),
        )
    }

    #[tokio::test]
    async fn no_default_still_enforces_persona_policies() {
        // Audit A2-F4: exec_shell_policy=false must disable only the
        // FOREIGN-caller default; an engineer-shaped caller is still
        // denied destructive git by its own persona policy...
        let text = run_exec(
            persona_only_state(),
            persona_ctx("engineer"),
            &["git", "reset", "--hard"],
        )
        .await;
        assert!(text.contains("blocked by policy"), "{text}");
        // ...and a plain agent is NOT denied (no default rules).
        let text = run_exec(
            persona_only_state(),
            test_ctx(Some("did:test:agent")),
            &["git", "reset", "--hard"],
        )
        .await;
        assert!(text.contains("no sandbox registered"), "{text}");
    }

    async fn run_exec(state: Arc<ExecState>, ctx: CallContext, argv: &[&str]) -> String {
        let (_, handler) = exec_run_tool(state);
        let args = serde_json::json!({"command": argv});
        let result = handler(args, ctx).await.expect_complete();
        result.content[0]
            .as_text()
            .expect("text content")
            .text
            .clone()
    }

    #[tokio::test]
    async fn shell_gate_denies_destructive_git_for_engineer() {
        for argv in [
            vec!["git", "reset", "--hard", "HEAD~1"],
            vec!["git", "push", "--force", "origin", "main"],
            vec!["git", "checkout", "--", "src/lib.rs"],
            vec!["git", "clean", "-fd"],
            // The audit-F1 live bypass battery through the full
            // handler: argv games must not pass the seam.
            vec!["git", "--no-pager", "reset", "--hard"],
            vec!["bash", "-c", "git reset --hard"],
            vec!["/usr/bin/git", "reset", "--hard"],
            vec!["env", "git", "reset", "--hard"],
            vec!["ssh", "fishtank", "git", "reset", "--hard"],
        ] {
            let text = run_exec(gated_state(), persona_ctx("engineer"), &argv).await;
            assert!(text.contains("blocked by policy"), "{argv:?}: {text}");
        }
    }

    #[tokio::test]
    async fn shell_gate_allows_engineer_normal_work() {
        // Past the gate, the call proceeds to sandbox resolution —
        // "no sandbox registered" proves the gate allowed it.
        for argv in [
            vec!["git", "status"],
            vec!["cargo", "test", "-p", "konro-adapters"],
        ] {
            let text = run_exec(gated_state(), persona_ctx("engineer"), &argv).await;
            assert!(text.contains("no sandbox registered"), "{argv:?}: {text}");
        }
    }

    #[tokio::test]
    async fn shell_gate_denies_destructive_git_for_plain_agents() {
        // Permission-set agents (no capability token) get the
        // deployment default: the org-wide git law.
        let text = run_exec(
            gated_state(),
            test_ctx(Some("did:test:agent")),
            &["git", "push", "--force", "origin", "main"],
        )
        .await;
        assert!(text.contains("blocked by policy"), "{text}");
    }

    #[tokio::test]
    async fn shell_gate_orchestrator_holds_the_law_itself() {
        // personas.md: the orchestrator has NO shell carve-outs — the
        // persona text is the spec, so the gate does not apply.
        let text = run_exec(
            gated_state(),
            persona_ctx("orchestrator"),
            &["git", "reset", "--hard", "HEAD~1"],
        )
        .await;
        assert!(text.contains("no sandbox registered"), "{text}");
    }

    #[tokio::test]
    async fn shell_gate_foreign_token_gets_the_default() {
        // A capability token that matches no persona (free-form
        // cap_delegate shape) falls to the org default.
        let mut ctx = persona_ctx("engineer");
        ctx.agent.capabilities = Some(noren_core::auth::capability::ResolvedCapabilities {
            issuer_did: "did:key:zRoot".to_string(),
            subject_did: "did:key:zCustom".to_string(),
            ring: 2,
            paths: Vec::new(),
            operations: ["read".to_string()].into_iter().collect(),
            tools: vec!["exec_run".to_string()],
            credentials: Vec::new(),
            expires_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + 3600,
            obo_sub: None,
            aud: None,
            obo: None,
            nonce: [0; 16],
            parent: None,
            iat: 0,
            sandbox: None,
            act_chain: Vec::new(),
            persona: None,
            spec_version: None,
        });
        let text = run_exec(gated_state(), ctx, &["git", "reset", "--"]).await;
        assert!(text.contains("blocked by policy"), "{text}");
    }

    #[tokio::test]
    async fn shell_gate_forged_orchestrator_shape_gets_default_not_none() {
        // THE S7 PENTEST ROW (konro #2 / F4), replayed at the seam it
        // attacked: a token minted OUTSIDE mint_persona_token with the
        // orchestrator's exact 20-op union and ["*"] tools but NO
        // claims. Live-proven before KONRO-002: the shape matched,
        // `shell_policy: None` applied, and `git reset --hard HEAD~1`
        // sailed past the gate. With claim-bound resolution the
        // FORGED shape gets the deployment DEFAULT — the destructive
        // git is DENIED. The fix is proven by this row failing to
        // reproduce the exploit.
        let text = run_exec(
            gated_state(),
            forged_persona_ctx("orchestrator"),
            &["git", "reset", "--hard", "HEAD~1"],
        )
        .await;
        assert!(
            text.contains("blocked by policy"),
            "the forged orchestrator shape must hit the org default, not None: {text}"
        );
        // The pentest's plain token stays on the same default (no
        // behavior change for ordinary callers).
        let mut plain = test_ctx(Some("did:key:z6MkPlainPentest"));
        plain.agent.capabilities = Some(noren_core::auth::capability::ResolvedCapabilities {
            issuer_did: "did:key:zRoot".to_string(),
            subject_did: "did:key:z6MkPlainPentest".to_string(),
            ring: 2,
            paths: Vec::new(),
            operations: ["read".to_string(), "write".to_string()]
                .into_iter()
                .collect(),
            tools: vec!["file_read".to_string(), "exec_run".to_string()],
            credentials: Vec::new(),
            expires_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + 3600,
            obo_sub: None,
            aud: None,
            obo: None,
            nonce: [0; 16],
            parent: None,
            iat: 0,
            sandbox: None,
            act_chain: Vec::new(),
            persona: None,
            spec_version: None,
        });
        let text = run_exec(gated_state(), plain, &["git", "reset", "--hard", "HEAD~1"]).await;
        assert!(text.contains("blocked by policy"), "{text}");
    }

    #[tokio::test]
    async fn shell_gate_stale_spec_version_demands_re_mint() {
        // KONRO-002 D2: a persona token minted against an OLDER
        // registry is invalidated by the spec edit — the org default
        // applies (never the persona's own policy), loudly. The
        // b5da5f5c silent-demotion class, closed at the seam.
        let mut ctx = persona_ctx("orchestrator");
        if let Some(ref mut caps) = ctx.agent.capabilities {
            caps.spec_version = Some("deadbeef0000oldregistry".to_string());
        }
        let text = run_exec(gated_state(), ctx, &["git", "reset", "--hard", "HEAD~1"]).await;
        assert!(
            text.contains("blocked by policy"),
            "stale spec version must fall to the default, not the persona policy: {text}"
        );
    }

    #[tokio::test]
    async fn no_gate_leaves_exec_run_unchanged() {
        // Backwards compatibility: without the gate installed the
        // destructive command reaches sandbox resolution.
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        let state = Arc::new(ExecState::new(ComputeDriverClient::new(channel)));
        let text = run_exec(
            state,
            test_ctx(Some("did:test:agent")),
            &["git", "reset", "--hard"],
        )
        .await;
        assert!(text.contains("no sandbox registered"), "{text}");
    }

    #[tokio::test]
    async fn rejects_path_outside_workspace() {
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        let state = Arc::new(ExecState::new(ComputeDriverClient::new(channel)));
        let (_, handler) = handle_exec_run_handler(state);

        let args = serde_json::json!({
            "command": ["ls"],
            "working_dir": "/etc/passwd"
        });

        let result = handler(args, test_ctx(Some("did:test:agent")))
            .await
            .expect_complete();

        assert!(result.is_err());
        let text = result.content[0]
            .as_text()
            .expect("expected text content")
            .text
            .as_str();
        assert!(text.contains("path traversal denied"));
    }

    #[tokio::test]
    async fn rejects_workspacefoo_prefix_trick() {
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        let state = Arc::new(ExecState::new(ComputeDriverClient::new(channel)));
        let (_, handler) = handle_exec_run_handler(state);

        let args = serde_json::json!({
            "command": ["ls"],
            "working_dir": "/workspacefoo"
        });

        let result = handler(args, test_ctx(Some("did:test:agent")))
            .await
            .expect_complete();
        assert!(result.is_err());
        let text = result.content[0]
            .as_text()
            .expect("expected text content")
            .text
            .as_str();
        assert!(text.contains("path traversal denied"));
    }

    #[tokio::test]
    async fn rejects_dotdot_traversal() {
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        let state = Arc::new(ExecState::new(ComputeDriverClient::new(channel)));
        let (_, handler) = handle_exec_run_handler(state);

        let args = serde_json::json!({
            "command": ["ls"],
            "working_dir": "/workspace/../etc"
        });

        let result = handler(args, test_ctx(Some("did:test:agent")))
            .await
            .expect_complete();
        assert!(result.is_err());
        let text = result.content[0]
            .as_text()
            .expect("expected text content")
            .text
            .as_str();
        assert!(text.contains("path traversal denied"));
    }

    #[tokio::test]
    async fn rejects_missing_did() {
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        let state = Arc::new(ExecState::new(ComputeDriverClient::new(channel)));
        let (_, handler) = handle_exec_run_handler(state);

        let args = serde_json::json!({"command": ["ls"]});
        let result = handler(args, test_ctx(None)).await.expect_complete();

        assert!(result.is_err());
        let text = result.content[0]
            .as_text()
            .expect("expected text content")
            .text
            .as_str();
        assert!(text.contains("requires agent DID"));
    }

    #[tokio::test]
    async fn rejects_unregistered_sandbox() {
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        let state = Arc::new(ExecState::new(ComputeDriverClient::new(channel)));
        let (_, handler) = handle_exec_run_handler(state);

        let args = serde_json::json!({"command": ["ls"]});
        let result = handler(args, test_ctx(Some("did:test:unknown")))
            .await
            .expect_complete();

        assert!(result.is_err());
        let text = result.content[0]
            .as_text()
            .expect("expected text content")
            .text
            .as_str();
        assert!(text.contains("no sandbox registered"));
    }

    #[tokio::test]
    async fn rejects_empty_command() {
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        let state = Arc::new(ExecState::new(ComputeDriverClient::new(channel)));
        let (_, handler) = handle_exec_run_handler(state);

        let args = serde_json::json!({"command": []});
        let result = handler(args, test_ctx(Some("did:test:agent")))
            .await
            .expect_complete();

        assert!(result.is_err());
        let text = result.content[0]
            .as_text()
            .expect("expected text content")
            .text
            .as_str();
        assert!(text.contains("non-empty"));
    }

    #[tokio::test]
    async fn register_and_remove_sandbox() {
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        let state = Arc::new(ExecState::new(ComputeDriverClient::new(channel)));

        state.register_sandbox("did:test:a".into(), "sandbox-1".into());
        {
            let map = state.sandboxes.lock().unwrap();
            assert_eq!(map.get("did:test:a").unwrap(), "sandbox-1");
        }

        state.remove_sandbox("did:test:a");
        {
            let map = state.sandboxes.lock().unwrap();
            assert!(map.get("did:test:a").is_none());
        }
    }

    #[tokio::test]
    async fn exec_run_tool_registered() {
        let channel = Channel::from_static("http://[::1]:50051").connect_lazy();
        let state = Arc::new(ExecState::new(ComputeDriverClient::new(channel)));
        let (def, _) = exec_run_tool(state);
        assert_eq!(def.name, "exec_run");
    }
}

verus! {

spec fn spec_clamp(input: nat, lo: nat, hi: nat) -> nat {
    if input < lo { lo }
    else if input > hi { hi }
    else { input }
}

proof fn timeout_clamp_bounded(input: nat)
    ensures spec_clamp(input, 1, 300) >= 1 && spec_clamp(input, 1, 300) <= 300,
{}

} // verus!

#[cfg(kani)]
mod kani_proofs {
    use std::path::Path;

    fn is_workspace_safe(path: &str) -> bool {
        let p = Path::new(path);
        !p.components().any(|c| c == std::path::Component::ParentDir) && p.starts_with("/workspace")
    }

    #[kani::proof]
    fn workspace_rejects_traversal_attempts() {
        let choice: u8 = kani::any();
        kani::assume(choice <= 5);
        let path = match choice {
            0 => "/tmp/escape",
            1 => "/etc/passwd",
            2 => "/workspace/../etc",
            3 => "/workspac",
            4 => "/workspacefoo",
            _ => "/home/user",
        };
        // /workspacefoo is rejected by Path::starts_with (directory semantics)
        // /workspace/../etc is rejected by the dotdot check
        assert!(!is_workspace_safe(path));
    }

    #[kani::proof]
    fn workspace_accepts_valid_paths() {
        let choice: u8 = kani::any();
        kani::assume(choice <= 2);
        let path = match choice {
            0 => "/workspace",
            1 => "/workspace/project",
            _ => "/workspace/a/b/c",
        };
        assert!(is_workspace_safe(path));
    }

    #[kani::proof]
    fn timeout_clamp_bounded() {
        let input: u64 = kani::any();
        kani::assume(input <= 1000);
        let clamped = input.clamp(1, 300) as u32;
        assert!(clamped >= 1);
        assert!(clamped <= 300);
    }
}
