//! The lab file-lock backend: a native implementation of the
//! `lab` script's protocol, byte-compatible with its on-disk format.
//!
//! Locks live in `<state_dir>/<resource>.lock/` — a directory whose
//! atomic `mkdir` IS the claim — holding one file per field:
//! `holder`, `contact`, `note`, `claimed_at`, `expires` (unix seconds,
//! trailing newline, exactly as `echo` writes them). The bash script
//! (`lab/lab`, vendored as a pinned oracle at
//! `tests/fixtures/lab_script`) is the external ground truth; the
//! interop tests run the real script against this backend in both
//! directions.

use std::path::{Path, PathBuf};

use async_trait::async_trait;

use super::{ClaimRequest, LeaseError, LeaseProvider, LeaseRecord, now_secs};

/// The physical resources the lab knows (mirrors the script's
/// `RESOURCES`). Repo leases (`repo-<name>`) are valid by prefix.
pub const KNOWN_RESOURCES: &[&str] = &[
    "fishtank-gpu",
    "fishtank-cpu",
    "gb10-9b99",
    "gb10-a772",
    "gb10-d33b",
    "nas-config",
];

/// The script's `DEFAULT_TTL_HOURS` — what `lab touch` refreshes to.
pub const DEFAULT_REFRESH: std::time::Duration = std::time::Duration::from_secs(12 * 3600);

/// The file-lock lab backend.
#[derive(Debug, Clone)]
pub struct LabFileLock {
    state_dir: PathBuf,
}

/// Whether `resource` is claimable: a known physical resource or a
/// `repo-` lease (the script's `check_resource` case rule).
pub fn is_known_resource(resource: &str) -> bool {
    KNOWN_RESOURCES.contains(&resource) || resource.starts_with("repo-")
}

impl LabFileLock {
    /// A backend rooted at `state_dir` (the lock dirs live beside it as
    /// `<state_dir>/<resource>.lock`).
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.into(),
        }
    }

    /// The canonical lab state dir
    /// (`~/Code/github.com/smgglrs-ai/lab/state`).
    pub fn default_state_dir() -> PathBuf {
        home_dir().join("Code/github.com/smgglrs-ai/lab/state")
    }

    /// A backend on the canonical lab state dir.
    pub fn canonical() -> Self {
        Self::new(Self::default_state_dir())
    }

    fn lock_dir(&self, resource: &str) -> PathBuf {
        self.state_dir.join(format!("{resource}.lock"))
    }

    /// Read a lock dir into a record. Missing files read as empty (the
    /// script's `read_field`); a missing `expires` means
    /// expired/reclaimable. IO errors (other than missing) are
    /// corruption.
    fn read_record(&self, resource: &str) -> Result<Option<LeaseRecord>, LeaseError> {
        let lp = self.lock_dir(resource);
        if !lp.is_dir() {
            return Ok(None);
        }
        let field = |name: &str| -> Result<String, LeaseError> {
            match std::fs::read_to_string(lp.join(name)) {
                Ok(s) => Ok(s.trim().to_string()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
                Err(e) => Err(LeaseError::Corrupted {
                    resource: resource.to_string(),
                    detail: format!("{name}: {e}"),
                }),
            }
        };
        let int_field = |name: &str| -> Result<u64, LeaseError> {
            let raw = field(name)?;
            if raw.is_empty() {
                return Ok(0);
            }
            raw.parse::<u64>().map_err(|_| LeaseError::Corrupted {
                resource: resource.to_string(),
                detail: format!("{name}: not an integer: {raw:?}"),
            })
        };

        let expires_at = int_field("expires")?;
        let now = now_secs();
        Ok(Some(LeaseRecord {
            resource: resource.to_string(),
            holder: field("holder")?,
            contact: {
                let c = field("contact")?;
                (!c.is_empty()).then_some(c)
            },
            note: field("note")?,
            claimed_at: int_field("claimed_at")?,
            expires_at,
            expired: expires_at == 0 || now >= expires_at,
            acquired: None,
        }))
    }

    /// Write the lock fields. Each file carries a trailing newline,
    /// byte-identical to the script's `echo` writes.
    fn write_fields(&self, lp: &Path, req: &ClaimRequest) -> Result<LeaseRecord, LeaseError> {
        let now = now_secs();
        let expires = now + req.ttl.as_secs();
        let contact = req
            .contact
            .clone()
            .unwrap_or_else(|| format!("{} (konro-adapters)", default_contact_user_host()));
        let write = |name: &str, value: &str| -> Result<(), LeaseError> {
            std::fs::write(lp.join(name), format!("{value}\n"))
                .map_err(|e| LeaseError::Backend(format!("writing {name}: {e}")))
        };
        write("holder", &req.holder)?;
        write("contact", &contact)?;
        write("note", &req.note)?;
        write("claimed_at", &now.to_string())?;
        write("expires", &expires.to_string())?;

        Ok(LeaseRecord {
            resource: req.resource.clone(),
            holder: req.holder.clone(),
            contact: Some(contact),
            note: req.note.clone(),
            claimed_at: now,
            expires_at: expires,
            expired: false,
            acquired: None,
        })
    }
}

/// `user@host` for the default contact line, without new dependencies.
fn default_contact_user_host() -> String {
    let user = std::env::var("USER").unwrap_or_else(|_| "unknown-user".to_string());
    let host = std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown-host".to_string());
    format!("{user}@{host}")
}

fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/"))
}

#[async_trait]
impl LeaseProvider for LabFileLock {
    async fn claim(&self, req: &ClaimRequest) -> Result<LeaseRecord, LeaseError> {
        if !is_known_resource(&req.resource) {
            return Err(LeaseError::UnknownResource(req.resource.clone()));
        }
        std::fs::create_dir_all(&self.state_dir)
            .map_err(|e| LeaseError::Backend(format!("creating state dir: {e}")))?;
        let lp = self.lock_dir(&req.resource);

        match std::fs::create_dir(&lp) {
            Ok(()) => self.write_fields(&lp, req),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let existing = self
                    .read_record(&req.resource)?
                    .expect("lock dir exists but read returned None");
                if req.force && (existing.expired || existing.holder == req.holder) {
                    // Same remove-then-create window the script has:
                    // cooperative single-org protocol, never stacked.
                    std::fs::remove_dir_all(&lp)
                        .map_err(|e| LeaseError::Backend(format!("force reclaim: {e}")))?;
                    std::fs::create_dir(&lp)
                        .map_err(|e| LeaseError::Backend(format!("force reclaim: {e}")))?;
                    self.write_fields(&lp, req)
                } else {
                    Err(LeaseError::Held {
                        resource: req.resource.clone(),
                        holder: existing.holder,
                        note: existing.note,
                        expires_at: existing.expires_at,
                    })
                }
            }
            Err(e) => Err(LeaseError::Backend(format!("claim: {e}"))),
        }
    }

    async fn touch(
        &self,
        resource: &str,
        refresh: std::time::Duration,
    ) -> Result<LeaseRecord, LeaseError> {
        if !is_known_resource(resource) {
            return Err(LeaseError::UnknownResource(resource.to_string()));
        }
        let lp = self.lock_dir(resource);
        if !lp.is_dir() {
            return Err(LeaseError::NoClaim(resource.to_string()));
        }
        let expires = now_secs() + refresh.as_secs();
        std::fs::write(lp.join("expires"), format!("{expires}\n"))
            .map_err(|e| LeaseError::Backend(format!("touch: {e}")))?;
        self.read_record(resource)
            .map(|r| r.expect("lock dir exists but read returned None"))
    }

    async fn release(&self, resource: &str, _holder: &str) -> Result<(), LeaseError> {
        if !is_known_resource(resource) {
            return Err(LeaseError::UnknownResource(resource.to_string()));
        }
        let lp = self.lock_dir(resource);
        if lp.is_dir() {
            std::fs::remove_dir_all(&lp)
                .map_err(|e| LeaseError::Backend(format!("release: {e}")))?;
        }
        // Free already: idempotent, like the script's exit-0 "no claim".
        Ok(())
    }

    async fn get(&self, resource: &str) -> Result<Option<LeaseRecord>, LeaseError> {
        if !is_known_resource(resource) {
            return Err(LeaseError::UnknownResource(resource.to_string()));
        }
        self.read_record(resource)
    }

    async fn status(&self) -> Result<Vec<LeaseRecord>, LeaseError> {
        let mut records = Vec::new();
        let entries = match std::fs::read_dir(&self.state_dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(records),
            Err(e) => return Err(LeaseError::Backend(format!("status: {e}"))),
        };
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter_map(|name| name.strip_suffix(".lock").map(str::to_string))
            .collect();
        names.sort();
        for name in names {
            if let Some(record) = self.read_record(&name)? {
                records.push(record);
            }
        }
        Ok(records)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend(dir: &std::path::Path) -> LabFileLock {
        LabFileLock::new(dir.join("state"))
    }

    fn req(resource: &str, holder: &str, note: &str) -> ClaimRequest {
        ClaimRequest::new(resource, holder, std::time::Duration::from_secs(3600), note)
    }

    #[tokio::test]
    async fn claim_creates_lock_with_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        let rec = lab
            .claim(&req("fishtank-gpu", "alice", "ppl gate 32-chunk"))
            .await
            .unwrap();
        assert_eq!(rec.resource, "fishtank-gpu");
        assert_eq!(rec.holder, "alice");
        assert_eq!(rec.note, "ppl gate 32-chunk");
        assert!(!rec.expired);
        assert!(rec.expires_at > rec.claimed_at);

        let lock = tmp.path().join("state/fishtank-gpu.lock");
        assert!(lock.is_dir());
        // Byte-compat: every field file exists, with the script's
        // trailing newline.
        for f in ["holder", "contact", "note", "claimed_at", "expires"] {
            let raw = std::fs::read_to_string(lock.join(f)).unwrap();
            assert!(raw.ends_with('\n'), "{f} must end with a newline");
        }
        assert_eq!(
            std::fs::read_to_string(lock.join("holder")).unwrap(),
            "alice\n"
        );
    }

    #[tokio::test]
    async fn second_claim_refused_with_holder_info() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        lab.claim(&req("fishtank-gpu", "alice", "bench"))
            .await
            .unwrap();
        let err = lab
            .claim(&req("fishtank-gpu", "bob", "competing bench"))
            .await
            .unwrap_err();
        match err {
            LeaseError::Held {
                resource,
                holder,
                note,
                ..
            } => {
                assert_eq!(resource, "fishtank-gpu");
                assert_eq!(holder, "alice");
                assert_eq!(note, "bench");
            }
            other => panic!("expected Held, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn force_reclaims_same_holder() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        lab.claim(&req("repo-noren", "alice", "first"))
            .await
            .unwrap();
        let mut force_req = req("repo-noren", "alice", "second");
        force_req.force = true;
        let rec = lab.claim(&force_req).await.unwrap();
        assert_eq!(rec.note, "second");
    }

    #[tokio::test]
    async fn force_refuses_live_claim_of_other_holder() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        lab.claim(&req("gb10-9b99", "alice", "tp round"))
            .await
            .unwrap();
        let mut force_req = req("gb10-9b99", "bob", "want it");
        force_req.force = true;
        assert!(matches!(
            lab.claim(&force_req).await.unwrap_err(),
            LeaseError::Held { .. }
        ));
    }

    #[tokio::test]
    async fn force_reclaims_expired_claim_of_other_holder() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        lab.claim(&req("gb10-a772", "alice", "stale"))
            .await
            .unwrap();
        // Expire it the way time would: write a past expiry.
        std::fs::write(tmp.path().join("state/gb10-a772.lock/expires"), "1000\n").unwrap();
        let mut force_req = req("gb10-a772", "bob", "reclaim");
        force_req.force = true;
        let rec = lab.claim(&force_req).await.unwrap();
        assert_eq!(rec.holder, "bob");
    }

    #[tokio::test]
    async fn missing_expires_field_means_expired() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        lab.claim(&req("fishtank-cpu", "alice", "x")).await.unwrap();
        std::fs::remove_file(tmp.path().join("state/fishtank-cpu.lock/expires")).unwrap();
        let rec = lab.get("fishtank-cpu").await.unwrap().unwrap();
        assert!(rec.expired);
        assert_eq!(rec.expires_at, 0);
        // And reclaimable without force by the same holder, with force
        // by another (the script's is_expired rule).
        let mut force_req = req("fishtank-cpu", "bob", "reclaim");
        force_req.force = true;
        assert!(lab.claim(&force_req).await.is_ok());
    }

    #[tokio::test]
    async fn touch_refreshes_expiry() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        lab.claim(&req("repo-tempura", "alice", "overnight"))
            .await
            .unwrap();
        let rec = lab
            .touch("repo-tempura", std::time::Duration::from_secs(7200))
            .await
            .unwrap();
        let expected = now_secs() + 7200;
        assert!(rec.expires_at.abs_diff(expected) <= 2, "expiry refreshed");
        assert!(!rec.expired);
    }

    #[tokio::test]
    async fn touch_missing_claim_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        assert!(matches!(
            lab.touch("fishtank-gpu", DEFAULT_REFRESH)
                .await
                .unwrap_err(),
            LeaseError::NoClaim(_)
        ));
    }

    #[tokio::test]
    async fn release_removes_lock_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        lab.claim(&req("repo-zeolite", "alice", "lfm"))
            .await
            .unwrap();
        lab.release("repo-zeolite", "alice").await.unwrap();
        assert_eq!(lab.get("repo-zeolite").await.unwrap(), None);
        // Idempotent: the script exits 0 on "no claim".
        lab.release("repo-zeolite", "alice").await.unwrap();
    }

    #[tokio::test]
    async fn unknown_resource_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        assert!(matches!(
            lab.claim(&req("fishtank-tpu", "alice", "x"))
                .await
                .unwrap_err(),
            LeaseError::UnknownResource(_)
        ));
        // repo-* is valid by prefix.
        assert!(lab.claim(&req("repo-anything", "alice", "x")).await.is_ok());
    }

    #[tokio::test]
    async fn status_lists_all_locks_sorted() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        lab.claim(&req("fishtank-gpu", "alice", "a")).await.unwrap();
        lab.claim(&req("fishtank-cpu", "bob", "b")).await.unwrap();
        let status = lab.status().await.unwrap();
        let resources: Vec<&str> = status.iter().map(|r| r.resource.as_str()).collect();
        assert_eq!(resources, ["fishtank-cpu", "fishtank-gpu"]);
    }

    #[tokio::test]
    async fn non_integer_timestamp_is_corrupted() {
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        lab.claim(&req("fishtank-gpu", "alice", "x")).await.unwrap();
        std::fs::write(tmp.path().join("state/fishtank-gpu.lock/expires"), "soon\n").unwrap();
        assert!(matches!(
            lab.get("fishtank-gpu").await.unwrap_err(),
            LeaseError::Corrupted { .. }
        ));
    }

    #[tokio::test]
    async fn release_does_not_check_holder() {
        // Script fidelity: `lab release` removes regardless of caller.
        let tmp = tempfile::tempdir().unwrap();
        let lab = backend(tmp.path());
        lab.claim(&req("fishtank-gpu", "alice", "x")).await.unwrap();
        lab.release("fishtank-gpu", "bob").await.unwrap();
        assert_eq!(lab.get("fishtank-gpu").await.unwrap(), None);
    }
}
