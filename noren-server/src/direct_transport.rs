//! In-process MCP transport that dispatches JSON-RPC directly to McpServer.
//!
//! Provides `connect_direct_peer()` which creates an in-memory duplex
//! between a NorenHandler (server-side) and an rmcp client, returning
//! a `Peer<RoleClient>` without any network I/O.

use noren_core::McpServer;
use noren_core::NorenHandler;
use noren_core::auth::AgentIdentity;
use rmcp::service::ServiceExt;
use std::sync::Arc;

pub(crate) struct DirectTransport {
    server: Arc<McpServer>,
    /// The pre-authenticated identity every call through this
    /// transport runs under. Wired into the handler now (the S7
    /// pentest F5, noren #14): the field was constructed but never
    /// used — in-process calls authenticated against EMPTY headers,
    /// so with agents configured the loop failed its own gateway's
    /// auth ("Authentication required"), and in anonymous mode it
    /// silently ran as the shared default identity instead of the
    /// caller.
    agent: AgentIdentity,
}

impl DirectTransport {
    pub fn new(server: Arc<McpServer>, agent: AgentIdentity) -> Self {
        Self { server, agent }
    }
}

/// Connect to an in-process McpServer via rmcp duplex and return the
/// client-side `Peer<RoleClient>`.
pub(crate) async fn connect_direct_peer(
    transport: DirectTransport,
) -> Result<rmcp::Peer<rmcp::RoleClient>, String> {
    let handler = NorenHandler::with_default_identity(transport.server, transport.agent);
    let (server_io, client_io) = tokio::io::duplex(65536);
    tokio::spawn(async move {
        if let Ok(svc) = handler.serve(server_io).await {
            let _ = svc.waiting().await;
        }
    });
    let client = <() as ServiceExt<rmcp::RoleClient>>::serve((), client_io)
        .await
        .map_err(|e| format!("rmcp connect failed: {e}"))?;
    let peer = client.peer().clone();
    tokio::spawn(async move {
        let _ = client.waiting().await;
    });
    Ok(peer)
}
