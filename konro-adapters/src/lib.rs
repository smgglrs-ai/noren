#![warn(missing_docs)]
//! konro-adapters: the agent-runtime adapters between noren's mechanisms
//! and the org's operating spec (konro runbook).
//!
//! Three adapters, per [konro #1] and the graduation sequence (konro
//! README, step 1):
//!
//! - [`lease`] — the [`LeaseProvider`](lease::LeaseProvider) trait with two
//!   backends behind one interface: the lab file-lock protocol
//!   ([`lease::LabFileLock`], byte-compatible with the `lab` script) and
//!   noren's Kubernetes SandboxClaim
//!   ([`lease::SandboxClaimProvider`], mirroring
//!   `navra-server/src/agent_spawn.rs`).
//! - [`board`] — the [`Board`](board::Board) trait with the gh-issues
//!   backend ([`board::GhBoard`]): GitHub issues as the durable
//!   inter-agent bus, plus dependency-edge parsing for wave planning.
//! - [`personas`] — the konro runbook personas encoded as navra-auth
//!   capability sets ([`personas::persona`],
//!   [`personas::mint_persona_token`]): tools, operations, ring levels,
//!   TTLs, deny-wins tool rules, and shell command policy.
//!
//! # What is mechanized, what stays judgment
//!
//! Layers 1-3 of the runbook (master, orchestrators, personas) are
//! JUDGMENT sessions — model sessions calling these adapters as tools.
//! navra-flow's deterministic DAG engine is NOT the orchestrator; it is a
//! layer-4 scripting engine. The tool loop (`navra-agent`'s
//! `run_tool_loop`) is the seam: these adapters are the tools, capability
//! tokens are the gate. Gateway-side tool wiring is dogfood-wave scope
//! (konro graduation step 2).
//!
//! # Dependency posture (FREEZE/CUT robustness)
//!
//! Depends only on navra-auth and navra-protocol (the noren #3 keep
//! list) plus external crates already in the workspace. No dependency on
//! navra-flow, navra-agent, navra-memory, navra-cognitive, or
//! navra-server — the crate is unaffected by the pending FREEZE-vs-CUT
//! decision and graduates to the konro repo unchanged.
//!
//! [konro #1]: https://github.com/smgglrs-ai/konro/issues/1

pub mod board;
pub mod lease;
pub mod personas;

mod cli;

pub use cli::{CliRunner, ProcessOutput, TokioCliRunner};

#[cfg(test)]
pub(crate) mod test_support;
