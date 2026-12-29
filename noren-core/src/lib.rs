//! MCP server framework and module system for noren.
//!
//! This crate provides the `Module` trait, `McpServer` builder, session
//! management, transport layer, and re-exports from `noren-auth`,
//! `noren-safety`, `noren-protocol`, and `noren-model`. Downstream
//! module crates (tools-\*, rag, modal-\*, memory) depend only on
//! this crate.
pub use noren_auth::auth;
pub use noren_auth::credentials;
pub use noren_auth::identity;
pub use noren_auth::ifc;
pub use noren_auth::notify;
pub use noren_auth::permissions;
pub use noren_auth::process;
pub use noren_auth::quota;
pub use noren_safety_hooks::hooks;
pub use noren_safety_hooks::safety;

pub use noren_protocol as protocol;

pub use noren_model as models;

// Core modules (owned by this crate)
pub mod a2a;
pub mod acp;
pub mod blackbox;
pub mod metrics;
pub mod path_util;
pub mod transport;

pub mod grpc_module;
mod module;
mod server;
pub mod session;
mod upstream_module;

pub use grpc_module::GrpcModule;
pub use module::serve_module;
pub use noren_mcp::{Module, PromptHandler, ResourceHandler, ToolHandler, ToolOperation};
pub use noren_protocol::RetryConfig;
pub use server::{
    CedarActionVersion, McpServer, McpServerBuilder, NorenHandler, ToolFilter, ToolUsageTracker,
    UsagePruningFilter, flatten_tool_response,
};
pub use session::Session;
pub use upstream_module::{
    DEFAULT_UPSTREAM_REQUEST_TIMEOUT, DiscoveryBounds, DiscoveryOptions, ManifestCheck,
    UpstreamModule, UpstreamNotificationHandler, UpstreamWatcher,
};
