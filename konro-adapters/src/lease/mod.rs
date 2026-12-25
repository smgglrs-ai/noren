//! The lease-provider trait: claim before compute, refresh by touch,
//! release when the purpose is served.
//!
//! One interface over two backends (the org's resource protocol,
//! mechanized):
//!
//! - [`LabFileLock`] — the file-lock lab protocol
//!   (`~/Code/github.com/smgglrs-ai/lab/lab`): locks as directories under
//!   a shared `state/` dir, atomic `mkdir` as the claim, TTL fields as
//!   files. Byte-compatible with the bash script — the script is the
//!   oracle, not a reimplementation of ours.
//! - [`SandboxClaimProvider`] — noren's Kubernetes warm-pool claim
//!   (`extensions.agents.x-k8s.io/v1beta1`, `kind: SandboxClaim`),
//!   mirroring `navra-server/src/agent_spawn.rs`. TTL is
//!   provider-carried metadata (annotations), because the CRD itself has
//!   no expiry — the 24h TTL in the issue belongs to the pool bootstrap
//!   token, not the claim.
//!
//! # Semantics (from the lab script, the ground truth)
//!
//! - `claim` refuses when a live claim exists (`Held`), carrying the
//!   holder's note and expiry so the caller can coordinate — never
//!   stack. `force` reclaims when the existing claim is expired OR held
//!   by the same holder.
//! - `touch` refreshes the TTL. The script hardcodes a 12h refresh; the
//!   trait takes the refresh duration so callers can hold the runbook's
//!   ≤12h invariant themselves.
//! - `release` is idempotent: releasing a free resource is `Ok(())` (the
//!   script also exits 0 on "no claim").
//! - A lock with no `expires` field is expired/reclaimable.
//! - The lab protocol is cooperative on a shared filesystem: single-org,
//!   single-writer-per-resource. The force path has the same
//!   remove-then-create window the script has.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use thiserror::Error;

pub mod lab_file_lock;
pub mod sandbox_claim;

pub use lab_file_lock::{KNOWN_RESOURCES, LabFileLock};
pub use sandbox_claim::{SandboxClaimConfig, SandboxClaimProvider};

/// A claim request: the resource, the TTL ceiling, the note naming the
/// work, and the holder identity.
#[derive(Debug, Clone)]
pub struct ClaimRequest {
    /// Resource name: a physical host (`fishtank-gpu`, `gb10-a772`, ...)
    /// or a repo lease (`repo-<name>`) for the lab backend; a warm-pool
    /// name for the SandboxClaim backend.
    pub resource: String,
    /// How long the claim lives. The ≤12h ceiling is the runbook's law
    /// for compute leases — enforced by the caller (the script accepts
    /// 24h repo leases too; the backend does not second-guess).
    pub ttl: Duration,
    /// What's running — the coordination signal.
    pub note: String,
    /// Identity claiming the resource (the script uses `whoami`).
    pub holder: String,
    /// Reclaim semantics: expired or same-holder only, like `--force`.
    pub force: bool,
    /// Optional contact line (`user@host (session ...)`). Written to the
    /// `contact` field; the script derives its own shape.
    pub contact: Option<String>,
}

impl ClaimRequest {
    /// A non-forced claim of `resource` by `holder` for `ttl` with
    /// `note`.
    pub fn new(resource: &str, holder: &str, ttl: Duration, note: &str) -> Self {
        Self {
            resource: resource.to_string(),
            ttl,
            note: note.to_string(),
            holder: holder.to_string(),
            force: false,
            contact: None,
        }
    }
}

/// A lease as the provider sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRecord {
    /// The resource claimed.
    pub resource: String,
    /// Who holds it.
    pub holder: String,
    /// Contact line, when recorded.
    pub contact: Option<String>,
    /// The coordination note.
    pub note: String,
    /// Claim time (unix seconds).
    pub claimed_at: u64,
    /// Expiry (unix seconds). `0` = no expiry recorded, which the
    /// protocol treats as expired/reclaimable.
    pub expires_at: u64,
    /// Whether the claim is expired as of the read.
    pub expired: bool,
    /// Provider-specific acquired-resource identifier: the adopted
    /// Sandbox name for [`SandboxClaimProvider`]; `None` for lab locks
    /// (the lock dir is the claim).
    pub acquired: Option<String>,
}

/// Lease failures. `Held` is first-class: the protocol's answer to a
/// held resource is "coordinate with the holder", so the error carries
/// the holder's note and expiry.
#[derive(Debug, Error)]
pub enum LeaseError {
    /// The resource is held by a live claim.
    #[error(
        "resource {resource} is HELD by {holder} until {expires_at} (note: {note}); coordinate with the holder, never stack"
    )]
    Held {
        /// The resource.
        resource: String,
        /// The current holder.
        holder: String,
        /// The holder's note.
        note: String,
        /// When the holder's claim expires (unix seconds).
        expires_at: u64,
    },
    /// The resource name is not valid for this provider.
    #[error("unknown resource {0}")]
    UnknownResource(String),
    /// No claim exists where one was required (touch on a free
    /// resource).
    #[error("no claim on {0}")]
    NoClaim(String),
    /// Backend invocation failed (io, non-zero exit, unparseable
    /// output).
    #[error("lease backend failure: {0}")]
    Backend(String),
    /// The lock exists but its fields cannot be read (io error or a
    /// non-integer timestamp). Missing fields are NOT corruption — they
    /// read as empty/expired, like the script's `read_field`.
    #[error("lock for {resource} is corrupted: {detail}")]
    Corrupted {
        /// The resource.
        resource: String,
        /// What failed.
        detail: String,
    },
}

/// The lease provider: claim, touch, release, read.
///
/// Async because the Kubernetes backend shells out to `kubectl`
/// (tokio, per the `agent_spawn.rs` idiom); the file-lock backend is
/// plain filesystem underneath.
#[async_trait]
pub trait LeaseProvider: Send + Sync {
    /// Claim `req.resource`. Refuses with [`LeaseError::Held`] when a
    /// live claim exists unless `force` and the existing claim is
    /// expired or held by the same holder.
    async fn claim(&self, req: &ClaimRequest) -> Result<LeaseRecord, LeaseError>;

    /// Refresh a claim's TTL to `now + refresh`. Errors with
    /// [`LeaseError::NoClaim`] when the resource is free.
    async fn touch(&self, resource: &str, refresh: Duration) -> Result<LeaseRecord, LeaseError>;

    /// Release a claim. Idempotent: releasing a free resource is
    /// `Ok(())`. `holder` is carried for providers that attribute
    /// releases (the lab script does not check it; the SandboxClaim
    /// backend deletes by name).
    async fn release(&self, resource: &str, holder: &str) -> Result<(), LeaseError>;

    /// Read one claim, if any (expired claims are returned with
    /// `expired: true` — expiry is the caller's judgment).
    async fn get(&self, resource: &str) -> Result<Option<LeaseRecord>, LeaseError>;

    /// All claims this provider can see, including expired ones.
    async fn status(&self) -> Result<Vec<LeaseRecord>, LeaseError>;
}

/// Current unix time in seconds.
pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
