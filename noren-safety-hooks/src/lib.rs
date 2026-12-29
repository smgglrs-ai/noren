//! noren-safety-hooks: Content hooks and integrity monitoring for the noren gateway.
//!
//! - **safety** — Re-exported from the standalone `noren-safety` crate
//! - **hooks** — Pre/post tool-call pipeline (`HookPipeline`)
//! - **integrity_monitor** — Cognitive file integrity monitoring
//! - **bridge** — Bridges between `noren-safety` types and noren workspace types

pub use noren_safety as safety;
pub mod bridge;
pub mod hooks;
pub mod integrity_monitor;
#[cfg(test)]
mod test_support;
