/// Shared test helpers for noren-safety-hooks.
use noren_auth::auth::CallContext;

/// Build a `CallContext` with full struct-literal fields for hook tests
/// that need the "full" permission level and explicit field values.
///
/// Hooks that only need a minimal context use `CallContext::new` directly
/// (e.g. routing.rs, memory_extraction.rs) — leave those alone.
pub(crate) fn test_ctx() -> CallContext {
    CallContext {
        agent: noren_auth::auth::AgentIdentity {
            name: "test".to_string(),
            permissions: "full".to_string(),
            signing_key: None,
            did: None,
            capabilities: None,
            model: None,
            allowed_upstreams: Vec::new(),
            max_concurrent: None,
            max_context: None,
            wimse: None,
        },
        session_id: "sess-1".to_string(),
        taint: noren_auth::ifc::TaintTracker::new(),
        mrtr_input_responses: None,
        mrtr_request_state: None,
        remaining_tokens: None,
        sandbox: None,
    }
}
