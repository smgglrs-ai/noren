//! konro org-operations tools for the noren gateway.
//!
//! The konro-adapters traits (LeaseProvider, Board, personas) wired
//! as MCP tools behind the `Module` trait — konro #1 graduation step
//! 2, the dogfood-wave wiring. The adapters are the mechanisms; these
//! tools are the gateway seam the runbook's wave loop calls:
//!
//! - `lease_claim` / `lease_touch` / `lease_release` /
//!   `lease_status` — the lab lease protocol (`lab`-script-compatible
//!   file locks by default), so gateway claims are the same claims
//!   `lab status` reports.
//! - `gh_api_read` / `issue_comment` — the gh board bus: children
//!   record results directly to issues; parents integrate board
//!   state. These two names are the AUDITOR persona's granted tools
//!   (konro-adapters `personas::auditor_spec`); the shell-less
//!   personas' only write path is `issue_comment`.
//! - `konro_dispatch` — persona-gated dispatch: mint one of the six
//!   runbook personas' capability tokens, attenuated from the
//!   caller's, fail-closed on every axis (unknown persona, non-DID
//!   subject, missing `agent.spawn` op, insufficient parent, TTL over
//!   the persona default, depth past the runbook's limit 3).
//!
//! Gating: the standard capability-token pipeline gates these tools
//! by the caller's tool globs (`handle_call_tool`'s name check) — an
//! auditor token (`file_read`, `gh_api_read`, `issue_comment`, ...)
//! cannot call `lease_claim`; an engineer token cannot call
//! `konro_dispatch`. The dispatch tool adds the persona layer on top:
//! the minted token IS one of the six envelopes, never a free-form
//! grant.

use konro_adapters::board::{Board, BoardError, IssueRef, IssueState};
use konro_adapters::lease::{ClaimRequest, LeaseError, LeaseProvider, LeaseRecord};
use konro_adapters::personas;
use noren_core::auth::CallContext;
use noren_core::identity::Ed25519Signer;
use noren_core::protocol::{CallToolResult, ToolDefinition};
use noren_core::{Module, ToolHandler};
use noren_macros::tool;
use noren_protocol::compat::CallToolResultExt;
use std::sync::Arc;
use std::time::Duration;

/// The lab script's default TTL (12h) — the claim default and the
/// touch refresh, byte-compatible with the script's
/// `DEFAULT_TTL_HOURS`.
pub const DEFAULT_LEASE_TTL_SECS: u64 = 12 * 3600;

/// The hard ceiling the tool enforces. The runbook's compute-lease
/// law is ≤12h (refreshed by touch); repo leases may run to the org
/// practice's 24h overnight bound. Above this the tool refuses — the
/// caller re-claims or learns the law.
pub const LEASE_TTL_CEILING_SECS: u64 = 24 * 3600;

/// The runbook's delegation depth limit (master → orchestrator →
/// task agent), enforced at the dispatch seam.
pub const DISPATCH_MAX_DEPTH: u8 = 3;

/// Shared state for the konro tools.
pub struct KonroState {
    lease: Arc<dyn LeaseProvider>,
    board: Arc<dyn Board>,
    signer: Arc<Ed25519Signer>,
    max_depth: u8,
}

impl KonroState {
    /// Build state over the given lease provider, board, and root
    /// signer (the mint authority for persona dispatch).
    pub fn new(
        lease: Arc<dyn LeaseProvider>,
        board: Arc<dyn Board>,
        signer: Arc<Ed25519Signer>,
    ) -> Self {
        Self {
            lease,
            board,
            signer,
            max_depth: DISPATCH_MAX_DEPTH,
        }
    }
}

/// The konro module: org operations as gateway tools.
pub struct KonroModule {
    state: Arc<KonroState>,
}

impl KonroModule {
    /// Wrap konro state as a module.
    pub fn new(state: Arc<KonroState>) -> Self {
        Self { state }
    }
}

impl Module for KonroModule {
    fn name(&self) -> &str {
        "konro"
    }

    fn tools(&self) -> Vec<(ToolDefinition, ToolHandler)> {
        let s = Arc::clone(&self.state);
        vec![
            handle_lease_claim_handler(s.clone()),
            handle_lease_touch_handler(s.clone()),
            handle_lease_release_handler(s.clone()),
            handle_lease_status_handler(s.clone()),
            handle_gh_api_read_handler(s.clone()),
            handle_issue_comment_handler(s.clone()),
            handle_konro_dispatch_handler(s),
        ]
    }
}

/// The caller's holder identity for lease claims: the DID when the
/// session holds a capability token, the agent name otherwise.
fn holder_identity(ctx: &CallContext) -> String {
    ctx.agent
        .did
        .clone()
        .unwrap_or_else(|| format!("agent:{}", ctx.agent.name))
}

/// Render a lease record the way `lab status` would.
fn render_record(r: &LeaseRecord) -> String {
    let state = if r.expired {
        "EXPIRED (reclaimable)"
    } else {
        "HELD"
    };
    format!(
        "{}: {} — holder {} (note: {}) claimed {} expires {}{}",
        r.resource,
        state,
        r.holder,
        r.note,
        r.claimed_at,
        r.expires_at,
        r.acquired
            .as_ref()
            .map(|a| format!(", acquired {a}"))
            .unwrap_or_default()
    )
}

#[tool(
    name = "lease_claim",
    description = "Claim a lab resource lease (the `lab claim` protocol): physical hosts (fishtank-gpu, gb10-*) or repo-* leases. Refuses with the holder's note and expiry when the resource is HELD — coordinate with the holder, never stack. The runbook's compute-lease law (TTL <=12h refreshed by touch) is the CALLER's to honor; the tool enforces a hard ceiling of 24h (1..=86400s, default 43200 = 12h)."
)]
async fn handle_lease_claim(
    #[arg(description = "Resource to claim, e.g. 'fishtank-gpu' or 'repo-noren'")] resource: String,
    #[arg(description = "What's running — the coordination note (names the work and a contact)")]
    note: String,
    #[arg(
        description = "Claim TTL in seconds (default 43200 = 12h; compute leases <=12h per the runbook; hard ceiling 86400 = 24h)"
    )]
    ttl_secs: Option<u64>,
    #[arg(description = "Reclaim an expired claim (or your own) like `lab claim --force`")]
    force: Option<bool>,
    ctx: CallContext,
    #[state] state: Arc<KonroState>,
) -> CallToolResult {
    if resource.trim().is_empty() {
        return CallToolResult::error_msg("lease_claim requires a non-empty 'resource'");
    }
    let ttl_secs = ttl_secs.unwrap_or(DEFAULT_LEASE_TTL_SECS);
    if ttl_secs == 0 || ttl_secs > LEASE_TTL_CEILING_SECS {
        return CallToolResult::error_msg(format!(
            "lease_claim ttl_secs {ttl_secs} out of bounds: 1..={LEASE_TTL_CEILING_SECS} \
             (default {DEFAULT_LEASE_TTL_SECS}; compute leases <= 12h per the runbook)"
        ));
    }
    let mut req = ClaimRequest::new(
        &resource,
        &holder_identity(&ctx),
        Duration::from_secs(ttl_secs),
        &note,
    );
    req.force = force.unwrap_or(false);
    req.contact = Some(format!(
        "gateway session {} ({})",
        ctx.session_id, ctx.agent.name
    ));
    tracing::info!(resource = %req.resource, holder = %req.holder, ttl = ttl_secs, "lease_claim");
    match state.lease.claim(&req).await {
        Ok(record) => CallToolResult::text(render_record(&record)),
        Err(LeaseError::Held {
            resource,
            holder,
            note,
            expires_at,
        }) => CallToolResult::error_msg(format!(
            "LEASE REFUSED — {resource} is HELD by {holder} until {expires_at} (note: {note}); \
             coordinate with the holder, never stack"
        )),
        Err(e) => CallToolResult::error_msg(format!("lease_claim failed: {e}")),
    }
}

#[tool(
    name = "lease_touch",
    description = "Refresh your claim's TTL (the `lab touch` protocol — the refresh IS the liveness proof). Default refresh 12h, the script's own default."
)]
async fn handle_lease_touch(
    #[arg(description = "Resource whose claim to refresh")] resource: String,
    #[arg(description = "Refresh TTL in seconds (default 43200 = 12h, ceiling 86400)")]
    refresh_secs: Option<u64>,
    ctx: CallContext,
    #[state] state: Arc<KonroState>,
) -> CallToolResult {
    let refresh_secs = refresh_secs.unwrap_or(DEFAULT_LEASE_TTL_SECS);
    if refresh_secs == 0 || refresh_secs > LEASE_TTL_CEILING_SECS {
        return CallToolResult::error_msg(format!(
            "lease_touch refresh_secs {refresh_secs} out of bounds: 1..={LEASE_TTL_CEILING_SECS}"
        ));
    }
    tracing::info!(resource = %resource, refresh = refresh_secs, agent = %ctx.agent.name, "lease_touch");
    match state
        .lease
        .touch(&resource, Duration::from_secs(refresh_secs))
        .await
    {
        Ok(record) => CallToolResult::text(render_record(&record)),
        Err(e) => CallToolResult::error_msg(format!("lease_touch failed: {e}")),
    }
}

#[tool(
    name = "lease_release",
    description = "Release a lease when its purpose is served (the `lab release` protocol — holding an unneeded lease violates the protocol as much as stacking). Idempotent: releasing a free resource succeeds."
)]
async fn handle_lease_release(
    #[arg(description = "Resource to release")] resource: String,
    ctx: CallContext,
    #[state] state: Arc<KonroState>,
) -> CallToolResult {
    let holder = holder_identity(&ctx);
    tracing::info!(resource = %resource, holder = %holder, "lease_release");
    match state.lease.release(&resource, &holder).await {
        Ok(()) => CallToolResult::text(format!("released {resource}")),
        Err(e) => CallToolResult::error_msg(format!("lease_release failed: {e}")),
    }
}

#[tool(
    name = "lease_status",
    description = "Read lease state (the `lab status` protocol): one resource with 'resource', or all claims without it. Preflight before any compute."
)]
async fn handle_lease_status(
    #[arg(description = "Resource to read; omit for all claims")] resource: Option<String>,
    #[state] state: Arc<KonroState>,
) -> CallToolResult {
    match resource {
        Some(r) => match state.lease.get(&r).await {
            Ok(Some(record)) => CallToolResult::text(render_record(&record)),
            Ok(None) => CallToolResult::text(format!("{r}: free (no claim)")),
            Err(e) => CallToolResult::error_msg(format!("lease_status failed: {e}")),
        },
        None => match state.lease.status().await {
            Ok(records) if records.is_empty() => CallToolResult::text("no claims held"),
            Ok(records) => CallToolResult::text(
                records
                    .iter()
                    .map(render_record)
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            Err(e) => CallToolResult::error_msg(format!("lease_status failed: {e}")),
        },
    }
}

#[tool(
    name = "gh_api_read",
    description = "Read the org board (GitHub issues via gh): one issue with its comments when 'issue' is given, or the repo's open issues otherwise. The AUDITOR persona's read path; parents integrate board state from here."
)]
async fn handle_gh_api_read(
    #[arg(description = "Repository in owner/name form, e.g. 'smgglrs-ai/konro'")] repo: String,
    #[arg(description = "Issue number; omit to list the repo's open issues")] issue: Option<u64>,
    #[state] state: Arc<KonroState>,
) -> CallToolResult {
    if repo.trim().is_empty() || !repo.contains('/') {
        return CallToolResult::error_msg("gh_api_read requires 'repo' in owner/name form");
    }
    let read = match issue {
        Some(number) => {
            let issue_ref = IssueRef::new(&repo, number);
            state.board.get_issue(&issue_ref).await.map(|b| {
                let mut out = format!(
                    "#{} [{}] {}\n{}\n",
                    b.number,
                    match b.state {
                        IssueState::Open => "OPEN",
                        IssueState::Closed => "CLOSED",
                    },
                    b.title,
                    b.body
                );
                out.push_str(&format!("{} comments\n", b.comments.len()));
                for c in &b.comments {
                    out.push_str(&format!(
                        "--- {} ({}) ---\n{}\n",
                        c.author.as_deref().unwrap_or("(deleted)"),
                        c.created_at.as_deref().unwrap_or("?"),
                        c.body
                    ));
                }
                out.push_str(&b.url);
                out
            })
        }
        None => state.board.list_open(&repo).await.map(|issues| {
            if issues.is_empty() {
                format!("no open issues in {repo}")
            } else {
                issues
                    .iter()
                    .map(|b| {
                        let st = match b.state {
                            IssueState::Open => "OPEN",
                            IssueState::Closed => "CLOSED",
                        };
                        format!("#{} [{}] {}", b.number, st, b.title)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }),
    };
    match read {
        Ok(text) => CallToolResult::text(text),
        Err(BoardError::NotFound(what)) => {
            CallToolResult::error_msg(format!("gh_api_read: not found: {what}"))
        }
        Err(e) => CallToolResult::error_msg(format!("gh_api_read failed: {e}")),
    }
}

#[tool(
    name = "issue_comment",
    description = "Comment on a board issue — the 'record as you go' write. Children record results DIRECTLY to the board as they complete, never batched to the end. This is the AUDITOR persona's only write path."
)]
async fn handle_issue_comment(
    #[arg(description = "Repository in owner/name form, e.g. 'smgglrs-ai/konro'")] repo: String,
    #[arg(description = "Issue number to comment on")] issue: u64,
    #[arg(description = "The comment body (markdown) — the durable record")] body: String,
    ctx: CallContext,
    #[state] state: Arc<KonroState>,
) -> CallToolResult {
    if repo.trim().is_empty() || !repo.contains('/') {
        return CallToolResult::error_msg("issue_comment requires 'repo' in owner/name form");
    }
    if body.trim().is_empty() {
        return CallToolResult::error_msg("issue_comment requires a non-empty 'body'");
    }
    let issue_ref = IssueRef::new(&repo, issue);
    let who = holder_identity(&ctx);
    tracing::info!(repo = %repo, issue = issue, agent = %who, "issue_comment");
    match state.board.comment(&issue_ref, &body).await {
        Ok(()) => CallToolResult::text(format!("commented on {repo}#{issue}")),
        Err(e) => CallToolResult::error_msg(format!("issue_comment failed: {e}")),
    }
}

#[tool(
    name = "konro_dispatch",
    description = "Persona-gated dispatch: mint one of the six runbook personas' capability tokens (orchestrator/engineer/auditor/researcher/writer/designer), attenuated from yours. The minted envelope is fixed by the persona registry — no free-form grants. Fails closed on: unknown persona, non-DID subject, missing 'agent.spawn' operation, parent insufficient for the persona, TTL over the persona default, depth past the runbook limit 3."
)]
async fn handle_konro_dispatch(
    #[arg(
        description = "Persona to mint: orchestrator | engineer | auditor | researcher | writer | designer"
    )]
    persona: String,
    #[arg(
        description = "DID of the child agent receiving the token (e.g. 'did:key:...', 'agent:...')"
    )]
    subject_did: String,
    #[arg(description = "Token TTL in seconds (default and ceiling: the persona's default)")]
    ttl_secs: Option<u64>,
    ctx: CallContext,
    #[state] state: Arc<KonroState>,
) -> CallToolResult {
    use noren_core::auth::capability::{CapabilityPayload, CapabilitySet};
    use noren_core::identity::CapSigner;

    // Gate 1: capability-token session only — delegation is a token
    // operation; permission-set agents have nothing to attenuate from.
    let parent_caps = match &ctx.agent.capabilities {
        Some(caps) => caps,
        None => {
            return CallToolResult::error_msg(
                "konro_dispatch requires a capability-token session (delegation \
                 attenuates a parent token; a permission-set agent has none)",
            );
        }
    };

    // Gate 2: the dispatch operation itself — personas.md grants
    // agent.spawn to ORCHESTRATOR only; free-form tokens that carry
    // it are deliberately granted.
    if !parent_caps.operations.contains("agent.spawn") {
        return CallToolResult::error_msg(
            "Permission denied: konro_dispatch requires the 'agent.spawn' operation \
             (the orchestrator's dispatch grant; see runbook/personas.md)",
        );
    }

    // Gate 3: the persona envelope — one of the six, never invented.
    let Some(spec) = personas::persona(&persona) else {
        let known: Vec<&str> = personas::personas().iter().map(|p| p.name).collect();
        return CallToolResult::error_msg(format!(
            "konro_dispatch: unknown persona '{persona}' (known: {known:?})"
        ));
    };

    // Gate 4: DID-shaped subject (the C-2 identity-forge rule: a
    // plain name would authenticate as a config agent it is not).
    if !noren_core::auth::is_did_shaped(&subject_did) {
        return CallToolResult::error_msg(
            "konro_dispatch: subject_did must be DID-shaped \
             (e.g. 'did:key:...', 'agent:...') — plain names cannot be delegated to",
        );
    }

    // Gate 5: TTL — mandates may shorten the persona default, never
    // extend it (build_delegated_payload additionally caps at the
    // parent's expiry).
    let ttl_secs = ttl_secs.unwrap_or(spec.default_ttl.as_secs());
    if ttl_secs == 0 || ttl_secs > spec.default_ttl.as_secs() {
        return CallToolResult::error_msg(format!(
            "konro_dispatch: ttl_secs {ttl_secs} out of bounds: 1..={} \
             (the {} persona's default TTL; mandates may shorten)",
            spec.default_ttl.as_secs(),
            spec.name
        ));
    }

    // Reconstruct the parent payload from the resolved capabilities
    // (the handle_cap_delegate precedent): the resolved shape IS the
    // parent's grant for attenuation purposes. NAVRA-177 / D5 (the
    // fabricated-parent close): every provenance-bearing field comes
    // from the REAL verified token carried through resolution (iss,
    // iat, nonce, parent link, obo, aud) — the reconstruction is
    // faithful, so the dispatched child's parent claim names a nonce
    // the server actually issued. Before this, the reconstruction
    // fabricated the nonce, dropped the parent link, zeroed iat,
    // forced iss to the root, and nulled aud/obo — the D4/D5 class
    // from konro #2's step-3 design.
    let issuer_did = holder_identity(&ctx);
    let parent_payload = CapabilityPayload {
        v: 1,
        iss: parent_caps.issuer_did.clone(),
        sub: issuer_did.clone(),
        cap: CapabilitySet {
            paths: parent_caps.paths.clone(),
            operations: parent_caps.operations.iter().cloned().collect(),
            tools: parent_caps.tools.clone(),
            credentials: parent_caps.credentials.clone(),
        },
        ring: parent_caps.ring,
        iat: parent_caps.iat,
        exp: parent_caps.expires_at,
        nonce: parent_caps.nonce,
        parent: parent_caps.parent,
        obo: parent_caps.obo.clone(),
        sandbox: parent_caps.sandbox.clone(),
        aud: parent_caps.aud.clone(),
        act_chain: parent_caps.act_chain.clone(),
        // KONRO-002: this is a delegation-VALIDATION reconstruction of
        // the parent, not the parent token itself — the claims do not
        // participate in validate_delegation, and the child's claims
        // are stamped by mint_persona_token below.
        persona: None,
        spec_version: None,
    };

    // Gate 6: the mint itself — konro-adapters' fail-closed delegated
    // mint (subset, ring-widening, expiry cap), then the depth check
    // at the runbook's limit.
    let ttl = Duration::from_secs(ttl_secs);
    let child = match personas::mint_persona_token(
        spec,
        state.signer.as_ref(),
        &subject_did,
        ttl,
        Some(&parent_payload),
    ) {
        Ok(child) => child,
        Err(e) => {
            return CallToolResult::error_msg(format!(
                "konro_dispatch: mint denied for persona '{}': {e} \
                 (the parent token must cover the persona's envelope — \
                 narrowing is an error, never a silent subset)",
                spec.name
            ));
        }
    };
    if let Err(e) = personas::validate_persona_delegation(&parent_payload, &child) {
        return CallToolResult::error_msg(format!(
            "konro_dispatch: delegation invalid at depth {}: {e}",
            state.max_depth
        ));
    }

    let token = match noren_core::auth::capability::encode_token(&child, state.signer.as_ref()) {
        Ok(t) => t,
        Err(e) => {
            return CallToolResult::error_msg(format!("konro_dispatch: sign failed: {e}"));
        }
    };
    // Self-verification: the minted token must verify against the
    // server's own root signer before it leaves the gateway.
    if let Err(e) = noren_core::auth::capability::decode_token(&token, state.signer.as_ref()) {
        return CallToolResult::error_msg(format!(
            "konro_dispatch: minted token failed self-verification: {e}"
        ));
    }

    tracing::info!(
        persona = %spec.name,
        subject = %subject_did,
        ring = child.ring,
        ttl_secs = ttl_secs,
        "konro_dispatch: persona token minted"
    );
    CallToolResult::text(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use konro_adapters::board::{BoardComment, BoardIssue, IssueState, NewIssue};
    use noren_core::auth::AgentIdentity;
    use noren_core::auth::capability::ResolvedCapabilities;
    use noren_protocol::compat::CallToolResponseExt;
    use std::collections::HashSet;

    // --- local fakes (the konro-adapters test_support fakes are
    // pub(crate) there; each crate defines its own, per TESTING.md) ---

    #[derive(Default)]
    struct FakeLease {
        claims: std::sync::Mutex<Vec<LeaseRecord>>,
    }

    impl FakeLease {
        fn holding(resource: &str, holder: &str) -> Self {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            Self {
                claims: std::sync::Mutex::new(vec![LeaseRecord {
                    resource: resource.to_string(),
                    holder: holder.to_string(),
                    contact: None,
                    note: "someone else's work".to_string(),
                    claimed_at: now - 60,
                    expires_at: now + 3600,
                    expired: false,
                    acquired: None,
                }]),
            }
        }
    }

    #[async_trait::async_trait]
    impl LeaseProvider for FakeLease {
        async fn claim(&self, req: &ClaimRequest) -> Result<LeaseRecord, LeaseError> {
            let mut claims = self.claims.lock().unwrap();
            if let Some(existing) = claims.iter().find(|c| c.resource == req.resource) {
                let reclaimable = existing.expired
                    || existing.holder == req.holder
                    || (req.force && existing.expired);
                if !reclaimable {
                    return Err(LeaseError::Held {
                        resource: existing.resource.clone(),
                        holder: existing.holder.clone(),
                        note: existing.note.clone(),
                        expires_at: existing.expires_at,
                    });
                }
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let record = LeaseRecord {
                resource: req.resource.clone(),
                holder: req.holder.clone(),
                contact: req.contact.clone(),
                note: req.note.clone(),
                claimed_at: now,
                expires_at: now + req.ttl.as_secs(),
                expired: false,
                acquired: None,
            };
            claims.retain(|c| c.resource != req.resource);
            claims.push(record.clone());
            Ok(record)
        }

        async fn touch(
            &self,
            resource: &str,
            refresh: Duration,
        ) -> Result<LeaseRecord, LeaseError> {
            let mut claims = self.claims.lock().unwrap();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let record = claims
                .iter_mut()
                .find(|c| c.resource == resource)
                .ok_or_else(|| LeaseError::NoClaim(resource.to_string()))?;
            record.expires_at = now + refresh.as_secs();
            Ok(record.clone())
        }

        async fn release(&self, resource: &str, _holder: &str) -> Result<(), LeaseError> {
            let mut claims = self.claims.lock().unwrap();
            claims.retain(|c| c.resource != resource);
            Ok(())
        }

        async fn get(&self, resource: &str) -> Result<Option<LeaseRecord>, LeaseError> {
            Ok(self
                .claims
                .lock()
                .unwrap()
                .iter()
                .find(|c| c.resource == resource)
                .cloned())
        }

        async fn status(&self) -> Result<Vec<LeaseRecord>, LeaseError> {
            Ok(self.claims.lock().unwrap().clone())
        }
    }

    #[derive(Default)]
    struct FakeBoard {
        comments: std::sync::Mutex<Vec<(String, u64, String)>>,
        payloads: std::sync::Mutex<std::collections::HashMap<u64, BoardIssue>>,
    }

    impl FakeBoard {
        fn with_issue(number: u64, title: &str) -> Self {
            let mut payloads = std::collections::HashMap::new();
            payloads.insert(
                number,
                BoardIssue {
                    number,
                    title: title.to_string(),
                    body: "the issue body".to_string(),
                    state: IssueState::Open,
                    labels: Vec::new(),
                    url: format!("https://github.com/example/issue/{number}"),
                    comments: vec![BoardComment {
                        author: Some("prior-agent".to_string()),
                        created_at: Some("2026-12-25T00:00:00Z".to_string()),
                        body: "a prior comment".to_string(),
                    }],
                },
            );
            Self {
                comments: std::sync::Mutex::new(Vec::new()),
                payloads: std::sync::Mutex::new(payloads),
            }
        }
    }

    #[async_trait::async_trait]
    impl Board for FakeBoard {
        async fn create_issue(&self, repo: &str, req: &NewIssue) -> Result<IssueRef, BoardError> {
            let _ = (repo, req);
            Err(BoardError::Backend("create not wired in tests".into()))
        }

        async fn comment(&self, issue: &IssueRef, body: &str) -> Result<(), BoardError> {
            self.comments.lock().unwrap().push((
                issue.repo.clone(),
                issue.number,
                body.to_string(),
            ));
            Ok(())
        }

        async fn get_issue(&self, issue: &IssueRef) -> Result<BoardIssue, BoardError> {
            self.payloads
                .lock()
                .unwrap()
                .get(&issue.number)
                .cloned()
                .ok_or_else(|| BoardError::NotFound(format!("{}/{}", issue.repo, issue.number)))
        }

        async fn list_open(&self, repo: &str) -> Result<Vec<BoardIssue>, BoardError> {
            let all: Vec<BoardIssue> = self.payloads.lock().unwrap().values().cloned().collect();
            let _ = repo;
            Ok(all)
        }

        async fn close(&self, issue: &IssueRef) -> Result<(), BoardError> {
            let _ = issue;
            Err(BoardError::Backend("close not wired in tests".into()))
        }
    }

    fn test_state() -> Arc<KonroState> {
        Arc::new(KonroState::new(
            Arc::new(FakeLease::default()),
            Arc::new(FakeBoard::with_issue(1, "EPIC K")),
            Arc::new(Ed25519Signer::generate()),
        ))
    }

    /// A CallContext carrying an orchestrator-shaped capability token
    /// (the spec's exact ops/tools — konro_dispatch's caller).
    fn orchestrator_ctx(session: &str) -> CallContext {
        let spec = personas::persona("orchestrator").unwrap();
        let mut identity = base_identity();
        identity.did = Some("did:key:zOrchestrator".to_string());
        identity.capabilities = Some(ResolvedCapabilities {
            issuer_did: "did:key:zRoot".to_string(),
            subject_did: "did:key:zOrchestrator".to_string(),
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
            persona: None,
            spec_version: None,
        });
        CallContext::new(identity, session)
    }

    /// An engineer-shaped context (has shell.exec but NOT agent.spawn).
    fn engineer_ctx(session: &str) -> CallContext {
        let spec = personas::persona("engineer").unwrap();
        let mut identity = base_identity();
        identity.did = Some("did:key:zEngineer".to_string());
        identity.capabilities = Some(ResolvedCapabilities {
            issuer_did: "did:key:zRoot".to_string(),
            subject_did: "did:key:zEngineer".to_string(),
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
            persona: None,
            spec_version: None,
        });
        CallContext::new(identity, session)
    }

    fn base_identity() -> AgentIdentity {
        AgentIdentity {
            name: "test-agent".to_string(),
            permissions: "restricted".to_string(),
            signing_key: None,
            did: None,
            capabilities: None,
            model: None,
            allowed_upstreams: Vec::new(),
            max_concurrent: None,
            max_context: None,
            wimse: None,
        }
    }

    fn plain_ctx() -> CallContext {
        CallContext::new(base_identity(), "test-session")
    }

    async fn call(
        handler: &(ToolDefinition, ToolHandler),
        args: serde_json::Value,
        ctx: CallContext,
    ) -> noren_core::protocol::CallToolResponse {
        let h = handler.1.clone();
        h(args, ctx).await
    }

    async fn result_text(
        handler: &(ToolDefinition, ToolHandler),
        args: serde_json::Value,
        ctx: CallContext,
    ) -> String {
        let r = call(handler, args, ctx).await.expect_complete();
        r.content[0].as_text().expect("text content").text.clone()
    }

    #[tokio::test]
    async fn lease_claim_roundtrip() {
        let state = test_state();
        let module = KonroModule::new(Arc::clone(&state));
        let tools = module.tools();
        let claim = tools.iter().find(|(d, _)| d.name == "lease_claim").unwrap();

        let text = result_text(
            claim,
            serde_json::json!({"resource": "repo-test", "note": "the dogfood wave", "ttl_secs": 3600}),
            plain_ctx(),
        )
        .await;
        assert!(text.contains("repo-test"), "{text}");
        assert!(text.contains("HELD"), "{text}");
        assert!(text.contains("the dogfood wave"), "{text}");

        // The status tool reads it back.
        let status = tools
            .iter()
            .find(|(d, _)| d.name == "lease_status")
            .unwrap();
        let text = result_text(status, serde_json::json!({}), plain_ctx()).await;
        assert!(text.contains("repo-test"), "{text}");

        // Release is idempotent and reads free afterwards.
        let release = tools
            .iter()
            .find(|(d, _)| d.name == "lease_release")
            .unwrap();
        result_text(
            release,
            serde_json::json!({"resource": "repo-test"}),
            plain_ctx(),
        )
        .await;
        let text = result_text(
            status,
            serde_json::json!({"resource": "repo-test"}),
            plain_ctx(),
        )
        .await;
        assert!(text.contains("free"), "{text}");
    }

    #[tokio::test]
    async fn lease_claim_refused_when_held_by_another() {
        let state = Arc::new(KonroState::new(
            Arc::new(FakeLease::holding("fishtank-gpu", "someone-else")),
            Arc::new(FakeBoard::default()),
            Arc::new(Ed25519Signer::generate()),
        ));
        let module = KonroModule::new(Arc::clone(&state));
        let tools = module.tools();
        let claim = tools.iter().find(|(d, _)| d.name == "lease_claim").unwrap();

        let r = call(
            claim,
            serde_json::json!({"resource": "fishtank-gpu", "note": "my work"}),
            plain_ctx(),
        )
        .await
        .expect_complete();
        assert!(r.is_err());
        let text = r.content[0].as_text().unwrap().text.clone();
        assert!(text.contains("REFUSED"), "{text}");
        assert!(text.contains("someone-else"), "{text}");
        assert!(text.contains("never stack"), "{text}");
    }

    #[tokio::test]
    async fn lease_claim_ttl_bounds() {
        let state = test_state();
        let module = KonroModule::new(Arc::clone(&state));
        let tools = module.tools();
        let claim = tools.iter().find(|(d, _)| d.name == "lease_claim").unwrap();

        let r = call(
            claim,
            serde_json::json!({"resource": "repo-test", "note": "x", "ttl_secs": 24 * 3600 + 1}),
            plain_ctx(),
        )
        .await
        .expect_complete();
        assert!(r.is_err());
        let text = r.content[0].as_text().unwrap().text.clone();
        assert!(text.contains("out of bounds"), "{text}");
    }

    #[tokio::test]
    async fn lease_touch_refreshes() {
        let state = test_state();
        let module = KonroModule::new(Arc::clone(&state));
        let tools = module.tools();
        let claim = tools.iter().find(|(d, _)| d.name == "lease_claim").unwrap();
        let touch = tools.iter().find(|(d, _)| d.name == "lease_touch").unwrap();

        result_text(
            claim,
            serde_json::json!({"resource": "repo-test", "note": "n"}),
            plain_ctx(),
        )
        .await;
        let text = result_text(
            touch,
            serde_json::json!({"resource": "repo-test", "refresh_secs": 600}),
            plain_ctx(),
        )
        .await;
        assert!(text.contains("repo-test"), "{text}");
    }

    #[tokio::test]
    async fn gh_api_read_gets_issue_and_lists() {
        let state = test_state();
        let module = KonroModule::new(Arc::clone(&state));
        let tools = module.tools();
        let read = tools.iter().find(|(d, _)| d.name == "gh_api_read").unwrap();

        let text = result_text(
            read,
            serde_json::json!({"repo": "smgglrs-ai/konro", "issue": 1}),
            plain_ctx(),
        )
        .await;
        assert!(text.contains("EPIC K"), "{text}");
        assert!(text.contains("a prior comment"), "{text}");

        let text = result_text(
            read,
            serde_json::json!({"repo": "smgglrs-ai/konro"}),
            plain_ctx(),
        )
        .await;
        assert!(text.contains("EPIC K"), "{text}");

        // Repo must be owner/name.
        let r = call(read, serde_json::json!({"repo": "not-a-repo"}), plain_ctx())
            .await
            .expect_complete();
        assert!(r.is_err());
    }

    #[tokio::test]
    async fn issue_comment_records() {
        let state = test_state();
        let module = KonroModule::new(Arc::clone(&state));
        let tools = module.tools();
        let comment = tools
            .iter()
            .find(|(d, _)| d.name == "issue_comment")
            .unwrap();

        let text = result_text(
            comment,
            serde_json::json!({"repo": "smgglrs-ai/konro", "issue": 1, "body": "MILESTONE: wiring test"}),
            plain_ctx(),
        )
        .await;
        assert!(text.contains("commented"), "{text}");

        // Empty body is refused.
        let r = call(
            comment,
            serde_json::json!({"repo": "smgglrs-ai/konro", "issue": 1, "body": "  "}),
            plain_ctx(),
        )
        .await
        .expect_complete();
        assert!(r.is_err());
    }

    #[tokio::test]
    async fn konro_dispatch_mints_auditor_from_orchestrator() {
        let state = test_state();
        let module = KonroModule::new(Arc::clone(&state));
        let tools = module.tools();
        let dispatch = tools
            .iter()
            .find(|(d, _)| d.name == "konro_dispatch")
            .unwrap();

        let token = result_text(
            dispatch,
            serde_json::json!({"persona": "auditor", "subject_did": "did:key:zAuditor1", "ttl_secs": 600}),
            orchestrator_ctx("wave-1"),
        )
        .await;

        // The minted token verifies against the state's signer and
        // resolves to the auditor envelope.
        let payload = noren_core::auth::capability::decode_token(&token, state.signer.as_ref())
            .expect("minted token verifies");
        assert_eq!(payload.sub, "did:key:zAuditor1");
        assert_eq!(payload.ring, 3);
        assert!(!payload.cap.operations.iter().any(|op| op == "shell.exec"));
        assert!(payload.cap.tools.iter().any(|t| t == "issue_comment"));
        assert!(payload.exp <= payload.iat + 600 + 1, "ttl honored");
    }

    #[tokio::test]
    async fn konro_dispatch_fails_closed_on_all_axes() {
        let state = test_state();
        let module = KonroModule::new(Arc::clone(&state));
        let tools = module.tools();
        let dispatch = tools
            .iter()
            .find(|(d, _)| d.name == "konro_dispatch")
            .unwrap();

        // Unknown persona.
        let r = call(
            dispatch,
            serde_json::json!({"persona": "root", "subject_did": "did:key:zX"}),
            orchestrator_ctx("wave-1"),
        )
        .await
        .expect_complete();
        assert!(r.is_err());

        // Non-DID subject.
        let r = call(
            dispatch,
            serde_json::json!({"persona": "auditor", "subject_did": "ops-admin"}),
            orchestrator_ctx("wave-1"),
        )
        .await
        .expect_complete();
        assert!(r.is_err());

        // Missing agent.spawn (engineer cannot dispatch).
        let r = call(
            dispatch,
            serde_json::json!({"persona": "auditor", "subject_did": "did:key:zX"}),
            engineer_ctx("wave-1"),
        )
        .await
        .expect_complete();
        assert!(r.is_err());
        let text = r.content[0].as_text().unwrap().text.clone();
        assert!(text.contains("agent.spawn"), "{text}");

        // No capability token at all.
        let r = call(
            dispatch,
            serde_json::json!({"persona": "auditor", "subject_did": "did:key:zX"}),
            plain_ctx(),
        )
        .await
        .expect_complete();
        assert!(r.is_err());

        // TTL over the persona default.
        let r = call(
            dispatch,
            serde_json::json!({"persona": "auditor", "subject_did": "did:key:zX", "ttl_secs": 5 * 3600}),
            orchestrator_ctx("wave-1"),
        )
        .await
        .expect_complete();
        assert!(r.is_err());
        let text = r.content[0].as_text().unwrap().text.clone();
        assert!(text.contains("shorten"), "{text}");

        // Ring escalation: orchestrator (ring 1) cannot mint a
        // persona at a NARROWER ring — engineer is ring 2, fine;
        // minting an orchestrator from an engineer fails on
        // agent.spawn above already, so exercise the mint's own
        // subset check with a persona the parent cannot cover:
        // engineer → orchestrator is blocked by agent.spawn; the
        // subset axis is covered by konro-adapters' own tests.
    }

    #[tokio::test]
    async fn konro_dispatch_default_ttl_is_persona_default() {
        let state = test_state();
        let module = KonroModule::new(Arc::clone(&state));
        let tools = module.tools();
        let dispatch = tools
            .iter()
            .find(|(d, _)| d.name == "konro_dispatch")
            .unwrap();

        let token = result_text(
            dispatch,
            serde_json::json!({"persona": "auditor", "subject_did": "did:key:zAuditor2"}),
            orchestrator_ctx("wave-1"),
        )
        .await;
        let payload = noren_core::auth::capability::decode_token(&token, state.signer.as_ref())
            .expect("verifies");
        let spec = personas::persona("auditor").unwrap();
        assert!(payload.exp <= payload.iat + spec.default_ttl.as_secs() + 1);
    }

    #[tokio::test]
    async fn konro_dispatch_enforces_depth_through_carried_chain() {
        // The parent's act_chain carries into the mint: the depth
        // limit counts carried hops (chain_depth = parent act_chain +
        // this hop). A three-hop caller cannot mint at the runbook's
        // default limit 3 (4 > 3).
        let state = test_state();
        let module = KonroModule::new(Arc::clone(&state));
        let dispatch = module
            .tools()
            .into_iter()
            .find(|(d, _)| d.name == "konro_dispatch")
            .unwrap();

        let mut ctx = orchestrator_ctx("deep-session");
        let caps = ctx.agent.capabilities.as_mut().unwrap();
        for i in 0..3 {
            caps.act_chain
                .push(noren_core::auth::capability::ActorChainEntry {
                    sub: format!("did:key:zHop{i}"),
                    agent_id: format!("hop-{i}"),
                    iat: 0,
                    permissions: "delegated".to_string(),
                });
        }

        let r = call(
            &dispatch,
            serde_json::json!({"persona": "auditor", "subject_did": "did:key:zDeep"}),
            ctx,
        )
        .await
        .expect_complete();
        assert!(r.is_err());
        let text = r.content[0].as_text().unwrap().text.clone();
        assert!(text.contains("depth"), "{text}");
    }

    #[tokio::test]
    async fn konro_dispatch_reconstructs_the_real_parent() {
        // NAVRA-177 / D5 (the fabricated-parent close, konro #2's
        // D4/D5 class): the parent reconstruction carries the REAL
        // verified token's provenance — the dispatched child's
        // parent claim names the caller's ACTUAL nonce (was: a
        // fabricated nonce pointing at nothing the server issued),
        // and the aud/obo bindings INHERIT (was: laundered to None
        // at the hop — the child escaped its parent's server scope
        // and audit identity).
        let state = test_state();
        let module = KonroModule::new(Arc::clone(&state));
        let dispatch = module
            .tools()
            .into_iter()
            .find(|(d, _)| d.name == "konro_dispatch")
            .unwrap();

        let real_nonce: [u8; 16] = [
            0xAA, 0xBB, 0xCC, 0xDD, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0x00,
            0xEF, 0x01,
        ];
        let real_parent_nonce: [u8; 16] = [
            0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xA0, 0xB0, 0xC0, 0xD0, 0xE0,
            0xF0, 0x0F,
        ];
        let mut ctx = orchestrator_ctx("provenance-session");
        {
            let caps = ctx.agent.capabilities.as_mut().unwrap();
            caps.nonce = real_nonce;
            caps.parent = Some(real_parent_nonce);
            caps.iat = 1_700_000_000;
            caps.aud = Some("https://noren-test.example.com".to_string());
            caps.obo = Some(noren_core::auth::capability::OboIdentity {
                sub: "alice@example.com".to_string(),
                iss: "https://idp.example.com".to_string(),
                auth_time: None,
            });
        }

        let token = result_text(
            &dispatch,
            serde_json::json!({"persona": "auditor", "subject_did": "did:key:zAuditorP"}),
            ctx,
        )
        .await;
        let child = noren_core::auth::capability::decode_token(&token, state.signer.as_ref())
            .expect("the dispatched child verifies");

        // D5: the child's parent link names the REAL parent nonce.
        assert_eq!(
            child.parent,
            Some(real_nonce),
            "the child must chain from the caller's actual token, not a fabricated parent"
        );
        // D4: the audience binding and the obo identity inherit.
        assert_eq!(
            child.aud.as_deref(),
            Some("https://noren-test.example.com"),
            "the dispatched child must inherit the parent's audience binding"
        );
        assert_eq!(
            child.obo.as_ref().map(|o| o.sub.as_str()),
            Some("alice@example.com"),
            "the dispatched child must inherit the parent's on-behalf-of identity"
        );
    }

    #[tokio::test]
    async fn module_registers_all_seven_tools() {
        let module = KonroModule::new(test_state());
        assert_eq!(module.name(), "konro");
        let names: Vec<String> = module
            .tools()
            .iter()
            .map(|(d, _)| d.name.to_string())
            .collect();
        for expected in [
            "lease_claim",
            "lease_touch",
            "lease_release",
            "lease_status",
            "gh_api_read",
            "issue_comment",
            "konro_dispatch",
        ] {
            assert!(names.contains(&expected.to_string()), "missing {expected}");
        }
    }
}
