//! Agentic chat handler for the web UI.
//!
//! Wires the `/api/chat/agent` endpoint to noren-agent's ReAct
//! tool-use loop, streaming NDJSON events back to the client.
//! Session management endpoints persist conversation turns via
//! noren-memory's WorkingMemory.

use std::sync::Arc;

use axum::extract::State;
use axum::response::IntoResponse;

use konro_agent::{McpClient, ToolLoopConfig};
use konro_cognitive::ForgeService;
use noren_core::McpServer;
#[cfg(feature = "memory")]
use noren_memory::{Message, Role, Turn, WorkingMemory};
use noren_model::ModelBackend;
use noren_protocol::truncate_str;

/// The chat agent's session persistence (konro #1 Phase 2, the
/// `memory` feature gate): noren-memory's WorkingMemory when the
/// feature is on; otherwise a lean in-memory journal — exactly the
/// counterfactual of a cut noren-memory crate (sessions live for the
/// process lifetime, no cross-restart persistence).
#[cfg(feature = "memory")]
pub(crate) type SessionJournal = WorkingMemory;
#[cfg(not(feature = "memory"))]
pub(crate) use lean_journal::{EphemeralJournal as SessionJournal, Message, Role, Turn};

/// Lean in-memory session journal for builds without the `memory`
/// feature. Mirrors the exact WorkingMemory surface ui_agent
/// consumes (open_memory, add_turn, turn_count, clear_session,
/// list_sessions, get_session_turns) so the feature gate is a type
/// seam, not a code fork.
#[cfg(not(feature = "memory"))]
#[allow(dead_code)] // parity with noren_memory's consumed surface by design
mod lean_journal {
    use std::collections::HashMap;
    use std::fmt;
    use std::sync::Mutex;

    #[derive(Debug, Clone)]
    pub(crate) enum Role {
        System,
        User,
        Assistant,
        Tool,
    }

    impl Role {
        pub(crate) fn as_str(&self) -> &'static str {
            match self {
                Self::System => "system",
                Self::User => "user",
                Self::Assistant => "assistant",
                Self::Tool => "tool",
            }
        }
    }

    #[derive(Debug, Clone)]
    pub(crate) struct Message {
        pub role: Role,
        pub content: String,
        pub timestamp: i64,
        pub metadata: Option<String>,
    }

    #[derive(Debug, Clone)]
    pub(crate) struct Turn {
        pub turn_id: String,
        pub session_id: String,
        pub agent: String,
        pub messages: Vec<Message>,
        pub created_at: i64,
        pub fork_id: Option<String>,
        pub parent_fork: Option<String>,
    }

    /// The journal never fails: every operation is an in-memory
    /// map access. The error type exists to match WorkingMemory's
    /// Result-shaped surface.
    #[derive(Debug)]
    pub(crate) struct JournalError;

    impl fmt::Display for JournalError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "ephemeral journal error")
        }
    }

    #[derive(Default)]
    pub(crate) struct EphemeralJournal {
        sessions: Mutex<HashMap<String, Vec<Turn>>>,
    }

    impl EphemeralJournal {
        pub(crate) fn open_memory() -> Result<Self, JournalError> {
            Ok(Self::default())
        }

        pub(crate) fn add_turn(&self, turn: &Turn) -> Result<(), JournalError> {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            sessions
                .entry(turn.session_id.clone())
                .or_default()
                .push(turn.clone());
            Ok(())
        }

        pub(crate) fn turn_count(&self, session_id: &str) -> Result<usize, JournalError> {
            let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            Ok(sessions.get(session_id).map_or(0, Vec::len))
        }

        pub(crate) fn clear_session(&self, session_id: &str) -> Result<(), JournalError> {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            sessions.remove(session_id);
            Ok(())
        }

        /// (session_id, turn_count, created_at, last_turn_at) —
        /// WorkingMemory's tuple shape.
        pub(crate) fn list_sessions(&self) -> Result<Vec<(String, usize, i64, i64)>, JournalError> {
            let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            Ok(sessions
                .iter()
                .map(|(id, turns)| {
                    let created = turns.first().map_or(0, |t| t.created_at);
                    let last = turns.last().map_or(0, |t| t.created_at);
                    (id.clone(), turns.len(), created, last)
                })
                .collect())
        }

        pub(crate) fn get_session_turns(
            &self,
            session_id: &str,
        ) -> Result<Vec<Turn>, JournalError> {
            let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            Ok(sessions.get(session_id).cloned().unwrap_or_default())
        }
    }
}

/// Thread-safe wrapper around the session journal.
///
/// rusqlite::Connection is !Send, so we wrap the entire WorkingMemory
/// in a std::sync::Mutex and access it via spawn_blocking.
pub(crate) struct SharedMemory {
    inner: std::sync::Mutex<SessionJournal>,
}

impl SharedMemory {
    pub fn new(memory: SessionJournal) -> Self {
        Self {
            inner: std::sync::Mutex::new(memory),
        }
    }

    pub fn with<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&SessionJournal) -> R,
    {
        let mem = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&mem)
    }
}

/// Shared state for the agentic chat routes.
pub(crate) struct AgentChatState {
    pub server: Arc<McpServer>,
    pub model: Arc<dyn ModelBackend>,
    pub forge: Arc<ForgeService>,
    pub memory: Arc<SharedMemory>,
    pub _listen_addr: String,
    pub context_retriever: Option<Arc<dyn konro_agent::ContextRetriever>>,
}

/// POST /api/chat/agent request body.
#[derive(serde::Deserialize)]
pub(crate) struct AgentChatRequest {
    /// User prompt text.
    pub prompt: String,
    /// Session ID for multi-turn conversations.
    /// If omitted, a new session is created.
    pub session_id: Option<String>,
    /// Persona name (optional).
    pub persona: Option<String>,
    /// Max iterations for the tool loop (default: 10).
    pub max_iterations: Option<usize>,
}

/// GET /api/sessions response item.
#[derive(serde::Serialize)]
struct SessionInfo {
    id: String,
    turn_count: usize,
    created_at: i64,
    last_turn_at: Option<i64>,
}

/// GET /api/sessions/{id} response item.
#[derive(serde::Serialize)]
struct TurnInfo {
    turn_id: String,
    created_at: i64,
    messages: Vec<MessageInfo>,
}

#[derive(serde::Serialize)]
struct MessageInfo {
    role: String,
    content: String,
    timestamp: i64,
    metadata: Option<String>,
}

// ---------------------------------------------------------------------------
// In-process MCP transport
// ---------------------------------------------------------------------------

use crate::direct_transport::DirectTransport;

/// Build the model-call hook pipeline for the in-process agent loops.
///
/// Runs the injection guard around every model call so that
/// high-confidence prompt injection — including via retrieved RAG
/// context or tool output fed back into the conversation — is
/// blocked instead of reaching the model unfiltered.
pub(crate) fn model_hook_pipeline() -> Arc<noren_core::hooks::HookPipeline> {
    let mut pipeline = noren_core::hooks::HookPipeline::new(std::time::Duration::from_secs(5));
    pipeline.add(noren_core::hooks::InjectionGuardHook::new());
    Arc::new(pipeline)
}

// ---------------------------------------------------------------------------
// Streaming audit sink
// ---------------------------------------------------------------------------

/// Audit sink that sends events to a tokio channel for NDJSON streaming.
struct StreamingAuditSink {
    tx: tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
}

impl konro_agent::AuditSink for StreamingAuditSink {
    fn log_tool_call(
        &self,
        _run_id: &str,
        _agent_id: &str,
        iteration: u32,
        tool_name: &str,
        tool_args: &str,
        tool_result: &str,
        duration_ms: u64,
        _trace_id: Option<&str>,
    ) {
        // Truncate large results for streaming
        let result_preview = if tool_result.len() > 4096 {
            format!("{}...", truncate_str(tool_result, 4096))
        } else {
            tool_result.to_string()
        };

        let _ = self.tx.send(serde_json::json!({
            "type": "tool_call",
            "tool": tool_name,
            "args": serde_json::from_str::<serde_json::Value>(tool_args).unwrap_or(serde_json::json!(tool_args)),
            "iteration": iteration,
        }));

        let _ = self.tx.send(serde_json::json!({
            "type": "tool_result",
            "tool": tool_name,
            "result": result_preview,
            "duration_ms": duration_ms,
        }));
    }

    fn log_model_call(
        &self,
        _run_id: &str,
        _agent_id: &str,
        iteration: u32,
        _model_name: &str,
        input_tokens: u32,
        output_tokens: u32,
        response_type: &str,
    ) {
        let _ = self.tx.send(serde_json::json!({
            "type": "thinking",
            "iteration": iteration,
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "response_type": response_type,
        }));
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// Authenticate the HTTP caller against the gateway's authenticator
/// (the /api per-caller boundary, noren #14): the route-level
/// `auth_middleware` only checks token validity — handlers
/// re-authenticate to BIND the resource to the caller, mirroring
/// `require_elevated` (fail closed).
pub(crate) fn authenticate_caller(
    server: &noren_core::McpServer,
    headers: &axum::http::HeaderMap,
) -> Result<noren_core::auth::AgentIdentity, axum::http::StatusCode> {
    server
        .authenticator()
        .authenticate(headers)
        .map_err(|_| axum::http::StatusCode::UNAUTHORIZED)
}

/// Whether this is a SINGLE-TENANT deployment: the authenticator
/// accepts empty credentials and maps every caller to one fixed
/// identity (dev-mode's NoAuthenticator — which exists only in the
/// zero-agents shape; with agents configured, anonymous is rejected
/// even under `--dev-mode`, the S7-verified posture).
///
/// The per-caller ownership gates are vacuous there — one identity
/// means no cross-agent boundary — so they degrade to
/// owner-is-everyone, and pre-#14 sessions (recorded under the
/// fixed `ui-agent` name) keep working for the single operator.
/// Agents-configured deployments never take this path: their
/// authenticators reject empty credentials and the strict boundary
/// holds (the pentest's cross-agent cases stay 403).
fn single_tenant(server: &noren_core::McpServer) -> bool {
    server
        .authenticator()
        .authenticate(&axum::http::HeaderMap::new())
        .is_ok()
}

/// The caller's relationship to a session (the ownership predicate
/// for the `/api/sessions` boundary, noren #14): a session belongs to
/// the agent whose turns populate it — every turn's `agent` must be
/// the caller (mixed-owner state fails closed to [`SessionAccess::Other`]).
enum SessionAccess {
    /// No turns stored: indistinguishable from a nonexistent session.
    NotFound,
    /// Every turn is the caller's own.
    Own,
    /// At least one turn belongs to another agent.
    Other,
}

fn session_access(memory: &SessionJournal, session_id: &str, caller: &str) -> SessionAccess {
    let turns = memory.get_session_turns(session_id).unwrap_or_default();
    if turns.is_empty() {
        SessionAccess::NotFound
    } else if turns.iter().all(|t| t.agent == caller) {
        SessionAccess::Own
    } else {
        SessionAccess::Other
    }
}

/// POST /api/chat/agent — agentic multi-turn chat with ReAct tool-use loop.
///
/// Runs the loop under the HTTP CALLER's identity (noren #14): the
/// old fixed `ui-agent`/`dev` identity was never registered, failed
/// its own gateway's auth whenever agents were configured, and
/// routed tool access through a permission set the caller may not
/// hold.
///
/// Returns NDJSON stream with event types:
/// - `{"type": "tool_call", "tool": "...", "args": {...}}`
/// - `{"type": "tool_result", "tool": "...", "result": "...", "duration_ms": N}`
/// - `{"type": "thinking", "iteration": N, ...}`
/// - `{"type": "text", "content": "..."}`
/// - `{"type": "done", "session_id": "...", "iterations": N, "usage": {...}}`
/// - `{"type": "error", "message": "..."}`
pub(crate) async fn handle_agentic_chat(
    State(state): State<Arc<AgentChatState>>,
    headers: axum::http::HeaderMap,
    axum::Json(req): axum::Json<AgentChatRequest>,
) -> impl IntoResponse {
    if req.prompt.is_empty() {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            [("content-type", "application/x-ndjson")],
            format!(
                "{}\n",
                serde_json::json!({"type": "error", "message": "prompt is required"})
            ),
        )
            .into_response();
    }

    // The caller's identity (noren #14): authentication is not
    // authorization — the loop below runs as THIS agent, under its
    // permission set, with its tool policy.
    let caller = match authenticate_caller(&state.server, &headers) {
        Ok(c) => c,
        Err(code) => {
            return (
                code,
                [("content-type", "application/x-ndjson")],
                format!(
                    "{}\n",
                    serde_json::json!({"type": "error", "message": "authentication required"})
                ),
            )
                .into_response();
        }
    };

    // Get or create session
    let session_id = req
        .session_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    // Writing into another agent's session is a cross-agent write
    // (noren #14): the pentest proved any authenticated agent could
    // append to — and thereby poison — any session id. Ownership is
    // strict here (no elevation bypass): a turn's `agent` field IS
    // the ownership record, and an elevated append would create a
    // mixed-owner session both agents then fail closed on.
    // Single-tenant deployments (one identity for every caller)
    // skip the check: there is no other agent.
    if !single_tenant(&state.server)
        && let SessionAccess::Other = state
            .memory
            .with(|mem| session_access(mem, &session_id, &caller.name))
    {
        tracing::warn!(
            caller = %caller.name,
            session_id = %session_id,
            "Agentic chat denied: session belongs to another agent (noren #14)"
        );
        return (
            axum::http::StatusCode::FORBIDDEN,
            [("content-type", "application/x-ndjson")],
            format!(
                "{}\n",
                serde_json::json!({
                    "type": "error",
                    "message": "session belongs to another agent"
                })
            ),
        )
            .into_response();
    }

    // Build the NDJSON event channel
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    let audit_sink: konro_agent::SharedAuditSink = Arc::new(StreamingAuditSink { tx: tx.clone() });

    // The persona seam (owner S2 ruling, 2026-12-30): no persona =
    // the vanilla model; an explicitly requested persona that cannot
    // resolve FAILS CLOSED — never a silent demotion to vanilla.
    let system_prompt = match crate::persona::weave_persona_prompt(
        &state.forge,
        req.persona.as_deref(),
        &req.prompt,
    ) {
        crate::persona::PersonaPrompt::Vanilla => None,
        crate::persona::PersonaPrompt::Woven(p) => Some(p),
        crate::persona::PersonaPrompt::Unresolvable(msg) => {
            return (
                axum::http::StatusCode::NOT_FOUND,
                [("content-type", "application/x-ndjson")],
                format!("{}\n", serde_json::json!({"type": "error", "message": msg})),
            )
                .into_response();
        }
    };

    let prompt = req.prompt.clone();
    let max_iterations = req.max_iterations.unwrap_or(10);
    let server = state.server.clone();
    let model = state.model.clone();
    let shared_memory = state.memory.clone();
    let context_retriever = state.context_retriever.clone();
    let sid = session_id.clone();

    // Store the user turn — under the CALLER's name: the turn's
    // agent field is the session's ownership record.
    let now_ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    let user_turn = Turn {
        turn_id: uuid::Uuid::new_v4().to_string(),
        session_id: sid.clone(),
        agent: caller.name.clone(),
        messages: vec![Message {
            role: Role::User,
            content: prompt.clone(),
            timestamp: now_ts,
            metadata: None,
        }],
        created_at: now_ts,
        fork_id: None,
        parent_fork: None,
    };
    state.memory.with(|mem| {
        if let Err(e) = mem.add_turn(&user_turn) {
            tracing::warn!(error = %e, "Failed to store user turn");
        }
    });

    // Spawn the agent loop in a background task
    let tx_done = tx.clone();
    let sid_bg = sid.clone();
    let memory_bg = shared_memory.clone();
    let caller_bg = caller.clone();

    tokio::spawn(async move {
        // Create in-process transport and connect — under the
        // CALLER's identity (noren #14): the loop's tool calls hit
        // the same tool-policy engine as any other call the caller
        // makes.
        let transport = DirectTransport::new(server, caller_bg);
        let peer = match crate::direct_transport::connect_direct_peer(transport).await {
            Ok(p) => p,
            Err(e) => {
                let _ = tx_done.send(serde_json::json!({
                    "type": "error",
                    "message": format!("failed to connect: {e}"),
                }));
                return;
            }
        };
        let mut client = McpClient::new(peer);

        // Configure tool loop
        let mut config = ToolLoopConfig {
            max_iterations,
            system_prompt,
            temperature: Some(0.7),
            audit_sink: Some(audit_sink),
            context_retriever,
            hook_pipeline: Some(crate::ui_agent::model_hook_pipeline()),
            ..Default::default()
        };

        let run_id = uuid::Uuid::new_v4().to_string();
        let result =
            konro_agent::run_tool_loop(model.as_ref(), &mut client, &prompt, &mut config, run_id)
                .await;

        match result {
            Ok(tool_result) => {
                // Send final text
                let _ = tx_done.send(serde_json::json!({
                    "type": "text",
                    "content": tool_result.response,
                }));

                // Store assistant turn
                let resp_ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() as i64;

                let assistant_turn = Turn {
                    turn_id: uuid::Uuid::new_v4().to_string(),
                    session_id: sid_bg.clone(),
                    agent: caller.name.clone(),
                    messages: vec![Message {
                        role: Role::Assistant,
                        content: tool_result.response.clone(),
                        timestamp: resp_ts,
                        metadata: Some(
                            serde_json::json!({
                                "iterations": tool_result.iterations,
                                "input_tokens": tool_result.input_tokens,
                                "output_tokens": tool_result.output_tokens,
                            })
                            .to_string(),
                        ),
                    }],
                    created_at: resp_ts,
                    fork_id: None,
                    parent_fork: None,
                };
                memory_bg.with(|mem| {
                    if let Err(e) = mem.add_turn(&assistant_turn) {
                        tracing::warn!(error = %e, "Failed to store assistant turn");
                    }
                });

                let _ = tx_done.send(serde_json::json!({
                    "type": "done",
                    "session_id": sid_bg,
                    "iterations": tool_result.iterations,
                    "usage": {
                        "input_tokens": tool_result.input_tokens,
                        "output_tokens": tool_result.output_tokens,
                    },
                }));
            }
            Err(e) => {
                let _ = tx_done.send(serde_json::json!({
                    "type": "error",
                    "message": format!("{e}"),
                }));
            }
        }
    });

    // Stream events as NDJSON
    let body = axum::body::Body::from_stream(async_stream::stream! {
        while let Some(event) = rx.recv().await {
            let mut line = serde_json::to_string(&event).unwrap_or_default();
            line.push('\n');
            yield Ok::<_, std::convert::Infallible>(line);
        }
    });

    (
        axum::http::StatusCode::OK,
        [("content-type", "application/x-ndjson")],
        body,
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Session management handlers
// ---------------------------------------------------------------------------

/// GET /api/sessions — list chat sessions.
///
/// Non-elevated callers see only their OWN sessions (noren #14): the
/// pentest proved any authenticated agent could enumerate every
/// other agent's session ids, turn counts, and timestamps.
pub(crate) async fn handle_list_sessions(
    State(state): State<Arc<AgentChatState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    let caller = match authenticate_caller(&state.server, &headers) {
        Ok(c) => c,
        Err(code) => {
            return (
                code,
                axum::Json(serde_json::json!({"error": "unauthorized"})),
            )
                .into_response();
        }
    };
    let elevated = crate::memory_tools::is_elevated(caller.permissions.as_str());
    let tenant = single_tenant(&state.server);
    let sessions = state.memory.with(|mem| {
        list_sessions_from_memory(mem)
            .into_iter()
            .filter(|s| {
                elevated
                    || tenant
                    || matches!(session_access(mem, &s.id, &caller.name), SessionAccess::Own)
            })
            .collect::<Vec<_>>()
    });
    axum::Json(serde_json::json!({ "sessions": sessions })).into_response()
}

/// POST /api/sessions — create a new chat session.
pub(crate) async fn handle_create_session(
    State(_state): State<Arc<AgentChatState>>,
) -> impl IntoResponse {
    let session_id = uuid::Uuid::new_v4().to_string();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    axum::Json(serde_json::json!({
        "session_id": session_id,
        "created_at": now,
    }))
}

/// GET /api/sessions/{id} — get session history.
///
/// Owner-or-elevated (noren #14): the pentest proved a deny-all
/// readonly agent could read ANY session's full turn content.
pub(crate) async fn handle_get_session(
    State(state): State<Arc<AgentChatState>>,
    headers: axum::http::HeaderMap,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> impl IntoResponse {
    let caller = match authenticate_caller(&state.server, &headers) {
        Ok(c) => c,
        Err(code) => {
            return (
                code,
                axum::Json(serde_json::json!({"error": "unauthorized"})),
            )
                .into_response();
        }
    };

    let turns = state
        .memory
        .with(|mem| mem.get_session_turns(&session_id).unwrap_or_default());

    // A session with no stored turns is indistinguishable from a
    // nonexistent one: 404, never an empty 200 (no existence oracle
    // for other agents' id space).
    if turns.is_empty() {
        return (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({"error": "session not found"})),
        )
            .into_response();
    }

    let elevated = crate::memory_tools::is_elevated(caller.permissions.as_str());
    if !elevated && !single_tenant(&state.server) && turns.iter().any(|t| t.agent != caller.name) {
        tracing::warn!(
            caller = %caller.name,
            session_id = %session_id,
            "Session read denied: session belongs to another agent (noren #14)"
        );
        return (
            axum::http::StatusCode::FORBIDDEN,
            axum::Json(serde_json::json!({
                "error": "session belongs to another agent"
            })),
        )
            .into_response();
    }

    let turn_infos: Vec<TurnInfo> = turns
        .iter()
        .map(|t| TurnInfo {
            turn_id: t.turn_id.clone(),
            created_at: t.created_at,
            messages: t
                .messages
                .iter()
                .map(|m| MessageInfo {
                    role: m.role.as_str().to_string(),
                    content: m.content.clone(),
                    timestamp: m.timestamp,
                    metadata: m.metadata.clone(),
                })
                .collect(),
        })
        .collect();

    axum::Json(serde_json::json!({
        "session_id": session_id,
        "turns": turn_infos,
    }))
    .into_response()
}

/// DELETE /api/sessions/{id} — delete a session.
///
/// Owner-or-elevated (noren #14): the pentest proved a deny-all
/// readonly agent could delete ANY session.
pub(crate) async fn handle_delete_session(
    State(state): State<Arc<AgentChatState>>,
    headers: axum::http::HeaderMap,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> impl IntoResponse {
    let caller = match authenticate_caller(&state.server, &headers) {
        Ok(c) => c,
        Err(code) => {
            return (
                code,
                axum::Json(serde_json::json!({"error": "unauthorized"})),
            )
                .into_response();
        }
    };

    // Ownership before the clear: clear_session succeeds even for
    // unknown ids, so the existence/ownership check comes first.
    let access = state
        .memory
        .with(|mem| session_access(mem, &session_id, &caller.name));
    match access {
        SessionAccess::NotFound => {
            return (
                axum::http::StatusCode::NOT_FOUND,
                axum::Json(serde_json::json!({"error": "session not found"})),
            )
                .into_response();
        }
        SessionAccess::Other
            if !crate::memory_tools::is_elevated(caller.permissions.as_str())
                && !single_tenant(&state.server) =>
        {
            tracing::warn!(
                caller = %caller.name,
                session_id = %session_id,
                "Session delete denied: session belongs to another agent (noren #14)"
            );
            return (
                axum::http::StatusCode::FORBIDDEN,
                axum::Json(serde_json::json!({
                    "error": "session belongs to another agent"
                })),
            )
                .into_response();
        }
        _ => {}
    }

    match state.memory.with(|mem| mem.clear_session(&session_id)) {
        Ok(()) => axum::Json(serde_json::json!({"deleted": true})).into_response(),
        Err(e) => axum::Json(serde_json::json!({"deleted": false, "error": format!("{e}")}))
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// List distinct session IDs from the session journal.
fn list_sessions_from_memory(memory: &SessionJournal) -> Vec<SessionInfo> {
    match memory.list_sessions() {
        Ok(sessions) => sessions
            .into_iter()
            .map(|(id, turn_count, created_at, last_turn_at)| SessionInfo {
                id,
                turn_count,
                created_at,
                last_turn_at: Some(last_turn_at),
            })
            .collect(),
        Err(e) => {
            tracing::warn!(error = %e, "Failed to list sessions");
            Vec::new()
        }
    }
}

// ---------------------------------------------------------------------------
// Route builder
// ---------------------------------------------------------------------------

/// Build the agentic chat routes and return them as a Router.
///
/// Routes:
/// - POST /chat/agent — agentic multi-turn chat
/// - GET /sessions — list sessions
/// - POST /sessions — create session
/// - GET /sessions/{id} — get session history
/// - DELETE /sessions/{id} — delete session
pub(crate) fn build_agent_routes(state: Arc<AgentChatState>) -> axum::Router {
    axum::Router::new()
        .route("/chat/agent", axum::routing::post(handle_agentic_chat))
        .route(
            "/sessions",
            axum::routing::get(handle_list_sessions).post(handle_create_session),
        )
        .route(
            "/sessions/{id}",
            axum::routing::get(handle_get_session).delete(handle_delete_session),
        )
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::util::ServiceExt;

    struct StubBackend;

    impl noren_model::ModelBackend for StubBackend {
        fn respond(
            &self,
            _request: &noren_model::CreateResponseRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<noren_model::ModelResponse, noren_model::ModelError>,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async {
                Ok(noren_model::ModelResponse {
                    id: "resp_stub".into(),
                    object: "response".into(),
                    created_at: None,
                    completed_at: None,
                    status: noren_model::ResponseStatus::Completed,
                    model: Some("stub".into()),
                    output: vec![noren_model::OutputItem::Message(
                        noren_model::MessageItem::assistant(
                            "I checked the tools and here is your answer.",
                        ),
                    )],
                    usage: None,
                    error: None,
                    previous_response_id: None,
                    instructions: None,
                    tools: Vec::new(),
                    tool_choice: None,
                    text: None,
                    reasoning: None,
                    truncation: None,
                    temperature: None,
                    max_output_tokens: None,
                    metadata: Default::default(),
                    incomplete_details: None,
                    extra: Default::default(),
                })
            })
        }
    }

    fn build_test_state() -> Arc<AgentChatState> {
        let server = Arc::new(noren_core::McpServer::builder().allow_anonymous().build());
        let model = Arc::new(StubBackend) as Arc<dyn ModelBackend>;
        let forge = Arc::new(ForgeService::empty());
        let memory = Arc::new(SharedMemory::new(SessionJournal::open_memory().unwrap()));

        Arc::new(AgentChatState {
            server,
            model,
            forge,
            memory,
            _listen_addr: "127.0.0.1:0".to_string(),
            context_retriever: None,
        })
    }

    fn build_test_router() -> axum::Router {
        build_agent_routes(build_test_state())
    }

    async fn post_json(
        router: &axum::Router,
        path: &str,
        body: serde_json::Value,
    ) -> (StatusCode, String) {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_string(&body).unwrap()))
            .unwrap();

        let resp = router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).to_string())
    }

    async fn get_json(router: &axum::Router, path: &str) -> (StatusCode, serde_json::Value) {
        let req = Request::builder()
            .method("GET")
            .uri(path)
            .body(Body::empty())
            .unwrap();

        let resp = router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&bytes)
            .unwrap_or(serde_json::json!({"raw": String::from_utf8_lossy(&bytes).to_string()}));
        (status, json)
    }

    async fn delete_json(router: &axum::Router, path: &str) -> (StatusCode, serde_json::Value) {
        let req = Request::builder()
            .method("DELETE")
            .uri(path)
            .body(Body::empty())
            .unwrap();

        let resp = router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value =
            serde_json::from_slice(&bytes).unwrap_or(serde_json::json!({}));
        (status, json)
    }

    #[tokio::test]
    async fn agent_chat_returns_ndjson_events() {
        let router = build_test_router();

        let (status, body) = post_json(
            &router,
            "/chat/agent",
            serde_json::json!({"prompt": "hello"}),
        )
        .await;

        assert_eq!(status, StatusCode::OK);

        // Parse NDJSON lines
        let events: Vec<serde_json::Value> = body
            .lines()
            .filter(|l| !l.is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();

        assert!(!events.is_empty(), "expected NDJSON events, got: {body}");

        // Should have at least a text event and a done event
        let has_text = events.iter().any(|e| e["type"] == "text");
        let has_done = events.iter().any(|e| e["type"] == "done");
        assert!(has_text, "expected text event in: {body}");
        assert!(has_done, "expected done event in: {body}");

        // Done event should have session_id
        let done = events.iter().find(|e| e["type"] == "done").unwrap();
        assert!(done["session_id"].is_string());
    }

    #[tokio::test]
    async fn agent_chat_empty_prompt_returns_error() {
        let router = build_test_router();

        let (status, body) =
            post_json(&router, "/chat/agent", serde_json::json!({"prompt": ""})).await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        let event: serde_json::Value = body
            .lines()
            .next()
            .and_then(|l| serde_json::from_str(l).ok())
            .unwrap_or_default();
        assert_eq!(event["type"], "error");
    }

    #[tokio::test]
    async fn session_create_returns_id() {
        let router = build_test_router();

        let (status, body) = post_json(&router, "/sessions", serde_json::json!({})).await;

        assert_eq!(status, StatusCode::OK);
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(json["session_id"].is_string());
        assert!(json["created_at"].is_number());
    }

    #[tokio::test]
    async fn session_history_after_chat() {
        let state = build_test_state();
        let router = build_agent_routes(state.clone());

        // Chat with a specific session
        let session_id = uuid::Uuid::new_v4().to_string();
        let (status, _body) = post_json(
            &router,
            "/chat/agent",
            serde_json::json!({
                "prompt": "test prompt",
                "session_id": session_id,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Wait a moment for the background task to complete
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Get session history
        let (status, json) = get_json(&router, &format!("/sessions/{session_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["session_id"], session_id);

        let turns = json["turns"].as_array().unwrap();
        // Should have at least the user turn (assistant turn may not have been saved yet
        // depending on timing, but user turn is saved synchronously before spawning)
        assert!(
            !turns.is_empty(),
            "expected at least user turn, got: {json}"
        );

        // First turn should be the user message
        assert_eq!(turns[0]["messages"][0]["role"], "user");
        assert_eq!(turns[0]["messages"][0]["content"], "test prompt");
    }

    #[tokio::test]
    async fn session_delete() {
        let state = build_test_state();
        let router = build_agent_routes(state.clone());
        let session_id = "test-delete-session";

        // Add a turn manually
        let turn = Turn {
            turn_id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            agent: "ui-agent".to_string(),
            messages: vec![Message {
                role: Role::User,
                content: "hello".to_string(),
                timestamp: 1000,
                metadata: None,
            }],
            created_at: 1000,
            fork_id: None,
            parent_fork: None,
        };
        state.memory.with(|mem| mem.add_turn(&turn).unwrap());
        assert_eq!(
            state.memory.with(|mem| mem.turn_count(session_id).unwrap()),
            1
        );

        // Delete
        let (status, json) = delete_json(&router, &format!("/sessions/{session_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["deleted"], true);

        // Verify deleted
        assert_eq!(
            state.memory.with(|mem| mem.turn_count(session_id).unwrap()),
            0
        );
    }

    #[tokio::test]
    async fn session_list_returns_array() {
        let router = build_test_router();
        let (status, json) = get_json(&router, "/sessions").await;
        assert_eq!(status, StatusCode::OK);
        assert!(json["sessions"].is_array());
    }

    #[tokio::test]
    async fn agent_chat_with_session_continuity() {
        let state = build_test_state();
        let router = build_agent_routes(state.clone());
        let session_id = uuid::Uuid::new_v4().to_string();

        // First message
        let (status, _) = post_json(
            &router,
            "/chat/agent",
            serde_json::json!({
                "prompt": "first question",
                "session_id": session_id,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Second message with same session
        let (status, _) = post_json(
            &router,
            "/chat/agent",
            serde_json::json!({
                "prompt": "follow-up question",
                "session_id": session_id,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Wait for background tasks
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Both user turns should be stored
        let turn_count = state
            .memory
            .with(|mem| mem.turn_count(&session_id).unwrap());
        assert!(
            turn_count >= 2,
            "expected at least 2 turns (2 user messages), got {turn_count}"
        );
    }

    // --- The /api per-caller boundary (noren #14 regression rows) ---
    //
    // The S7 pentest (konro #1) proved the /api surface treated
    // authentication as authorization: a deny-all readonly agent
    // read AND deleted another agent's session (full CLASSIFIED
    // turn content), enumerated every session id, and dumped the
    // full ACL config. These rows replay the live attack cases
    // against the gated surface.

    /// Machine-generated-looking tokens that pass the entropy guard.
    const PENTEST_TOKEN: &str = "9f3k2m8q4v7w1z5x0b6n3c8d5g4h2j7l9r4t6y8u";
    const WEAK_TOKEN: &str = "0a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6q7r8s9t0";
    const ROOT_TOKEN: &str = "z9y8x7w6v5u4t3s2r1q0p9o8n7m6l5k4j3i2h1g0f";

    fn build_multi_agent_state() -> Arc<AgentChatState> {
        use noren_core::auth::TokenAuthenticator;
        let mut auth = TokenAuthenticator::new();
        auth.register(
            PENTEST_TOKEN,
            noren_core::auth::AgentIdentity::new("pentest-agent", "agent"),
        )
        .unwrap();
        auth.register(
            WEAK_TOKEN,
            noren_core::auth::AgentIdentity::new("weak-agent", "readonly"),
        )
        .unwrap();
        auth.register(
            ROOT_TOKEN,
            noren_core::auth::AgentIdentity::new("root-agent", "root"),
        )
        .unwrap();

        let server = Arc::new(noren_core::McpServer::builder().authenticator(auth).build());
        let model = Arc::new(StubBackend) as Arc<dyn ModelBackend>;
        let forge = Arc::new(ForgeService::empty());
        let memory = Arc::new(SharedMemory::new(SessionJournal::open_memory().unwrap()));

        Arc::new(AgentChatState {
            server,
            model,
            forge,
            memory,
            _listen_addr: "127.0.0.1:0".to_string(),
            context_retriever: None,
        })
    }

    /// Seed a session owned by `agent`, pentest-repro shape: a turn
    /// holding classified content.
    fn seed_session(state: &Arc<AgentChatState>, session_id: &str, agent: &str) {
        state
            .memory
            .with(|mem| {
                mem.add_turn(&Turn {
                    turn_id: uuid::Uuid::new_v4().to_string(),
                    session_id: session_id.to_string(),
                    agent: agent.to_string(),
                    messages: vec![Message {
                        role: Role::User,
                        content: "create a session with secret content CLASSIFIED-XYZ".to_string(),
                        timestamp: 1000,
                        metadata: None,
                    }],
                    created_at: 1000,
                    fork_id: None,
                    parent_fork: None,
                })
            })
            .unwrap();
    }

    async fn req_with_token(
        router: &axum::Router,
        method: &str,
        path: &str,
        token: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, serde_json::Value) {
        let builder = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"));
        let req = match body {
            Some(b) => builder
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_string(&b).unwrap()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };
        let resp = router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::json!({
            "raw": String::from_utf8_lossy(&bytes).to_string()
        }));
        (status, json)
    }

    #[tokio::test]
    async fn cross_agent_session_read_denied() {
        // The pentest's live attack: weak-agent (deny-all readonly)
        // read pentest-agent's session — the full CLASSIFIED-XYZ
        // turn content came back 200. Now: 403 for the cross-agent
        // read; owner and elevated still pass.
        let state = build_multi_agent_state();
        let router = build_agent_routes(state.clone());
        seed_session(&state, "pentest-private-s1", "pentest-agent");

        // The attack: weak-agent reads pentest-agent's session.
        let (status, json) = req_with_token(
            &router,
            "GET",
            "/sessions/pentest-private-s1",
            WEAK_TOKEN,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "cross-agent read must 403");
        assert!(
            json["error"].as_str().unwrap().contains("another agent"),
            "the denial must name the boundary, got: {json}"
        );

        // Control: the owner reads it.
        let (status, json) = req_with_token(
            &router,
            "GET",
            "/sessions/pentest-private-s1",
            PENTEST_TOKEN,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            json["turns"][0]["messages"][0]["content"],
            "create a session with secret content CLASSIFIED-XYZ"
        );

        // Control: elevated override (operator recovery).
        let (status, _) = req_with_token(
            &router,
            "GET",
            "/sessions/pentest-private-s1",
            ROOT_TOKEN,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn cross_agent_session_delete_denied() {
        // The pentest's live attack: weak-agent DELETED pentest-agent's
        // session (200). Now: 403, the session survives, and the
        // owner's delete still works.
        let state = build_multi_agent_state();
        let router = build_agent_routes(state.clone());
        seed_session(&state, "pentest-private-s1", "pentest-agent");

        let (status, json) = req_with_token(
            &router,
            "DELETE",
            "/sessions/pentest-private-s1",
            WEAK_TOKEN,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "cross-agent delete must 403");
        assert!(
            json["error"].as_str().unwrap().contains("another agent"),
            "got: {json}"
        );
        assert_eq!(
            state
                .memory
                .with(|mem| mem.turn_count("pentest-private-s1").unwrap()),
            1,
            "the session must survive the denied delete"
        );

        // Control: the owner deletes it.
        let (status, json) = req_with_token(
            &router,
            "DELETE",
            "/sessions/pentest-private-s1",
            PENTEST_TOKEN,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["deleted"], true);
        assert_eq!(
            state
                .memory
                .with(|mem| mem.turn_count("pentest-private-s1").unwrap()),
            0
        );
    }

    #[tokio::test]
    async fn cross_agent_session_write_denied() {
        // The write-side boundary the pentest's repro implies: a
        // cross-agent POST /chat/agent into another agent's session
        // id must 403 BEFORE any turn is stored (poisoning another
        // agent's history is the same disclosure in reverse).
        let state = build_multi_agent_state();
        let router = build_agent_routes(state.clone());
        seed_session(&state, "pentest-private-s1", "pentest-agent");

        let (status, body) = req_with_token(
            &router,
            "POST",
            "/chat/agent",
            WEAK_TOKEN,
            Some(serde_json::json!({
                "prompt": "poison attempt",
                "session_id": "pentest-private-s1",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "cross-agent write must 403");
        let msg = body["error"]
            .as_str()
            .or_else(|| body["message"].as_str())
            .unwrap_or("");
        assert!(
            msg.contains("another agent"),
            "the denial must name the boundary, got: {body}"
        );
        // Exactly the seeded turn — nothing appended.
        assert_eq!(
            state
                .memory
                .with(|mem| mem.turn_count("pentest-private-s1").unwrap()),
            1
        );
    }

    #[tokio::test]
    async fn session_list_scoped_to_caller() {
        // The enumeration leak: the pentest's weak-agent could list
        // every agent's session ids and turn counts. Non-elevated
        // callers now see only their own; elevated see all.
        let state = build_multi_agent_state();
        let router = build_agent_routes(state.clone());
        seed_session(&state, "pentest-private-s1", "pentest-agent");
        seed_session(&state, "weak-own-s1", "weak-agent");

        let (status, json) = req_with_token(&router, "GET", "/sessions", WEAK_TOKEN, None).await;
        assert_eq!(status, StatusCode::OK);
        let ids: Vec<&str> = json["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["weak-own-s1"], "weak-agent sees only its own");

        let (status, json) = req_with_token(&router, "GET", "/sessions", PENTEST_TOKEN, None).await;
        assert_eq!(status, StatusCode::OK);
        let ids: Vec<&str> = json["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["pentest-private-s1"]);

        // Elevated: the operator view sees everything.
        let (status, json) = req_with_token(&router, "GET", "/sessions", ROOT_TOKEN, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["sessions"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn unknown_session_is_404_not_empty_200() {
        // No existence oracle for other agents' id space: a session
        // with no stored turns is indistinguishable from a
        // nonexistent one.
        let state = build_multi_agent_state();
        let router = build_agent_routes(state);

        let (status, _) =
            req_with_token(&router, "GET", "/sessions/never-created", WEAK_TOKEN, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = req_with_token(
            &router,
            "DELETE",
            "/sessions/never-created",
            WEAK_TOKEN,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn chat_loop_records_and_runs_under_caller_identity() {
        // noren #14: the loop ran under the FIXED `ui-agent`/`dev`
        // identity — unregistered (auth failure whenever agents are
        // configured) and privilege-routing through a set the caller
        // may not hold. The turn's `agent` field — the ownership
        // record — must be the HTTP caller's name.
        let state = build_multi_agent_state();
        let router = build_agent_routes(state.clone());
        let session_id = uuid::Uuid::new_v4().to_string();

        let (status, _body) = req_with_token(
            &router,
            "POST",
            "/chat/agent",
            PENTEST_TOKEN,
            Some(serde_json::json!({
                "prompt": "hello from pentest-agent",
                "session_id": session_id,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // The user turn is stored synchronously before the loop
        // spawns — assert its owner immediately.
        let owner = state.memory.with(|mem| {
            mem.get_session_turns(&session_id)
                .unwrap_or_default()
                .first()
                .map(|t| t.agent.clone())
                .unwrap_or_default()
        });
        assert_eq!(
            owner, "pentest-agent",
            "the turn's agent field must be the caller's name, not the fixed ui-agent"
        );

        // The loop runs under the caller's identity end-to-end: the
        // in-process transport presents it to the gateway (pinned
        // directly below).
    }

    #[tokio::test]
    async fn direct_transport_presents_identity_to_gateway() {
        // The transport's identity was constructed but never wired
        // into the handler — in-process calls authenticated against
        // EMPTY headers (the pentest's "Authentication required"
        // failure whenever agents are configured). A registered
        // tool must observe the CALLER's identity through the
        // transport, and an unregistered identity must fail closed.
        use noren_core::permissions::tool_rules::{ToolPermissions, ToolPolicy};
        use noren_protocol::ToolDefinition;

        let observed: Arc<std::sync::Mutex<String>> =
            Arc::new(std::sync::Mutex::new(String::new()));

        let mut def = ToolDefinition::new(
            "whoami",
            "Echoes the calling agent's name",
            noren_protocol::compat::tool_input_schema(None, None),
        );
        def.annotations = Some(noren_protocol::ToolAnnotations::new().read_only(true));

        let mut auth = noren_core::auth::TokenAuthenticator::new();
        auth.register(
            PENTEST_TOKEN,
            noren_core::auth::AgentIdentity::new("pentest-agent", "agent"),
        )
        .unwrap();

        let obs = observed.clone();
        let server = Arc::new(
            noren_core::McpServer::builder()
                .authenticator(auth)
                .tool(def, move |_args, ctx| {
                    let obs = obs.clone();
                    Box::pin(async move {
                        use noren_protocol::compat::CallToolResultExt;
                        *obs.lock().unwrap() = ctx.agent.name.clone();
                        noren_protocol::CallToolResponse::Complete(
                            noren_protocol::CallToolResult::text("ok"),
                        )
                    })
                })
                // The fail-closed carve-out is anonymous-mode only:
                // allow the tool for the registered set so the call
                // reaches the handler.
                .tool_permissions("agent", ToolPermissions::new(vec![], ToolPolicy::Allow))
                .build(),
        );

        // The caller's identity flows through the transport.
        let transport = DirectTransport::new(
            Arc::clone(&server),
            noren_core::auth::AgentIdentity::new("pentest-agent", "agent"),
        );
        let peer = crate::direct_transport::connect_direct_peer(transport)
            .await
            .expect("connect");
        let mut client = McpClient::new(peer);
        client
            .call_tool("whoami", serde_json::json!({}))
            .await
            .expect("tool call");
        assert_eq!(
            *observed.lock().unwrap(),
            "pentest-agent",
            "the gateway must see the transport's caller identity"
        );
        client.close();

        // An identity carrying an UNREGISTERED permission set fails
        // closed at the tool gate — the handler never runs. (The
        // transport is a pre-authenticated seam BY DESIGN: it trusts
        // the identity its constructor was given, exactly like the
        // WebSocket upgrade path. The fail-closed property that
        // matters is the set gate.)
        *observed.lock().unwrap() = String::new();
        let transport = DirectTransport::new(
            server,
            noren_core::auth::AgentIdentity::new("ghost-agent", "no-such-set"),
        );
        let peer = crate::direct_transport::connect_direct_peer(transport)
            .await
            .expect("connect (a registered identity shape)");
        let mut client = McpClient::new(peer);
        let result = client.call_tool("whoami", serde_json::json!({})).await;
        let denied = match result {
            // JSON-RPC-level rejection.
            Err(_) => true,
            // Tool-gate denial: a result carrying isError.
            Ok(res) => res.is_error.unwrap_or(false),
        };
        assert!(
            denied,
            "an unregistered permission set must fail closed through the transport"
        );
        assert!(
            observed.lock().unwrap().is_empty(),
            "no handler may run for the unregistered set"
        );
    }
}
