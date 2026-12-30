//! Capability-token revocation: the server-side store (NAVRA-177,
//! noren #16 item 6).
//!
//! `TokenRevocationList` existed as a primitive but was never wired
//! into the server chain — `with_revocation_list` had no callers, so
//! revocation was a dead seam and a revoked-but-valid token kept
//! authenticating forever (bounded only by its TTL). This module is
//! the wiring's other half:
//!
//! - a shared list the capability authenticator consults on EVERY
//!   authentication (fail-closed in the resolution path — a revoked
//!   nonce fails decode before any capability is resolved), and
//! - persistence that keeps revoked nonces dead across restarts
//!   (one hex-encoded nonce per line under the canonical data dir,
//!   resolved per-file so legacy navra deployments and fresh noren
//!   ones each keep their own history), and
//! - the operator surface: `POST /api/tokens/revoke`
//!   (elevation-gated, see `ui.rs`).
//!
//! Revocation is capability-token-only by design: BLAKE3 config
//! agents are removed from the config, not revoked (their identity
//! is the config entry itself); capability tokens are the minted,
//! roaming credentials that need a runtime kill switch.

use noren_core::auth::capability::TokenRevocationList;
use noren_core::identity::CapSigner;
use std::path::PathBuf;
use std::sync::Arc;

/// The shared revocation list plus its persistence path.
pub(crate) struct RevocationStore {
    list: Arc<TokenRevocationList>,
    path: PathBuf,
}

impl RevocationStore {
    /// Load (or start) the store at the canonical data-file path
    /// (per-file resolution: standing navra deployments keep their
    /// revocation history, fresh ones start under noren).
    pub(crate) fn load() -> Self {
        Self::load_from(noren_auth::paths::resolve_data_file("revocations.txt"))
    }

    /// Load (or start) the store at an explicit path.
    ///
    /// Malformed lines warn and are skipped — a corrupt line must
    /// neither brick the gateway nor silently discard the valid
    /// revocations around it.
    pub(crate) fn load_from(path: PathBuf) -> Self {
        let list = Arc::new(TokenRevocationList::new());
        match std::fs::read_to_string(&path) {
            Ok(contents) => {
                let mut loaded = 0usize;
                for line in contents.lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    match decode_nonce_hex(line) {
                        Some(nonce) => {
                            list.revoke(nonce);
                            loaded += 1;
                        }
                        None => {
                            tracing::warn!(
                                path = %path.display(),
                                line = %line,
                                "Skipping malformed revocation entry"
                            );
                        }
                    }
                }
                if loaded > 0 {
                    tracing::info!(
                        path = %path.display(),
                        count = loaded,
                        "Revocation list loaded"
                    );
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Fresh deployment — nothing revoked yet.
            }
            Err(e) => {
                // Fail loud, not fatal: an unreadable revocation file
                // must not take the gateway down, but the operator
                // needs to know enforcement may be incomplete.
                tracing::error!(
                    path = %path.display(),
                    error = %e,
                    "Failed to read revocation file — starting with an empty list"
                );
            }
        }
        Self { list, path }
    }

    /// An in-memory store with no persistence (tests, tooling).
    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        Self {
            list: Arc::new(TokenRevocationList::new()),
            path: PathBuf::new(),
        }
    }

    /// The shared handle to wire into the capability authenticator.
    pub(crate) fn list(&self) -> Arc<TokenRevocationList> {
        Arc::clone(&self.list)
    }

    /// Revoke a token by its wire representation.
    ///
    /// Verifies the token's signature and expiry FIRST — only tokens
    /// this server would have accepted can enter the list (garbage
    /// and foreign-signed tokens are rejected with an error, never
    /// recorded) — then records the nonce in memory AND persists it
    /// so a restart does not resurrect the token.
    pub(crate) fn revoke(&self, token: &str, verifier: &dyn CapSigner) -> Result<[u8; 16], String> {
        // revoke_token enforces signature + expiry + format first —
        // only tokens this server would have accepted enter the
        // list — then records the nonce in memory and hands it back
        // for persistence. It deliberately does not consult the
        // revocation list itself: revoking an already-revoked token
        // is idempotent.
        let nonce = self
            .list
            .revoke_token(token, verifier)
            .map_err(|e| format!("token failed verification: {e}"))?;
        self.persist(&nonce)?;
        Ok(nonce)
    }

    /// Append one revoked nonce to the persistence file.
    fn persist(&self, nonce: &[u8; 16]) -> Result<(), String> {
        if self.path.as_os_str().is_empty() {
            // In-memory store: nothing to persist.
            return Ok(());
        }
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let line = format!("{}\n", encode_nonce_hex(nonce));
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()))
            .map_err(|e| format!("failed to persist revocation: {e}"))
    }
}

/// Hex-encode a nonce (16 bytes → 32 lowercase hex chars).
fn encode_nonce_hex(nonce: &[u8; 16]) -> String {
    nonce.iter().map(|b| format!("{b:02x}")).collect()
}

/// Decode a 32-char hex line into a nonce.
fn decode_nonce_hex(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut nonce = [0u8; 16];
    for (i, byte) in nonce.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(nonce)
}

#[cfg(test)]
mod tests {
    use super::*;
    use noren_core::identity::Ed25519Signer;

    fn store_in(dir: &std::path::Path) -> RevocationStore {
        // Point the store at a tempdir-backed file by constructing
        // directly (load() resolves the canonical XDG path, which the
        // integration rows isolate via the spawned server's env).
        RevocationStore {
            list: Arc::new(TokenRevocationList::new()),
            path: dir.join("revocations.txt"),
        }
    }

    fn mint(signer: &Ed25519Signer) -> String {
        let cap = noren_core::auth::capability::CapabilitySet {
            paths: vec!["**".to_string()],
            operations: vec!["read".to_string()],
            tools: vec![],
            credentials: vec![],
        };
        let payload = noren_core::auth::capability::build_payload(
            signer.did(),
            "agent:revoked",
            cap,
            2,
            3600,
        );
        noren_core::auth::capability::encode_token(&payload, signer).unwrap()
    }

    #[test]
    fn revoke_persists_and_reloads() {
        // The persistence roundtrip: a revoked nonce survives a
        // store reload (the restart-resurrection row).
        let dir = tempfile::tempdir().unwrap();
        let signer = Ed25519Signer::generate();
        let token = mint(&signer);

        let store = store_in(dir.path());
        let nonce = store.revoke(&token, &signer).expect("revoke succeeds");
        assert_eq!(store.list.len(), 1);
        assert!(store.list.is_revoked(&nonce));

        // A fresh store over the same file sees the revocation —
        // through the real load path.
        let reloaded = RevocationStore::load_from(dir.path().join("revocations.txt"));
        assert!(
            reloaded.list().is_revoked(&nonce),
            "the reloaded list must carry the persisted revocation"
        );
    }

    #[test]
    fn revoke_rejects_foreign_signed_token() {
        // Garbage never enters the list: a foreign-signed token is
        // an error and the list stays empty.
        let dir = tempfile::tempdir().unwrap();
        let minter = Ed25519Signer::generate();
        let verifier = Ed25519Signer::generate();
        let token = mint(&minter);

        let store = store_in(dir.path());
        let err = store
            .revoke(&token, &verifier)
            .expect_err("foreign token rejected");
        assert!(err.contains("verification"), "got: {err}");
        assert_eq!(store.list.len(), 0, "nothing recorded for a rejected token");
    }

    #[test]
    fn revoke_rejects_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let signer = Ed25519Signer::generate();
        let store = store_in(dir.path());
        assert!(store.revoke("not-a-token", &signer).is_err());
        assert!(store.revoke("", &signer).is_err());
        assert_eq!(store.list.len(), 0);
    }

    #[test]
    fn malformed_lines_skip_without_discarding_valid_ones() {
        // Load parses the file line by line: well-formed nonces load,
        // malformed lines warn + skip, valid entries around them
        // survive.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revocations.txt");
        std::fs::write(
            &path,
            "0123456789abcdef0123456789abcdef\nnot-hex!\n\nzz\nfedcba9876543210fedcba9876543210\n",
        )
        .unwrap();
        let store = RevocationStore::load_from(path);
        assert!(store.list.is_revoked(&[
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab,
            0xcd, 0xef
        ]));
        assert!(store.list.is_revoked(&[
            0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32, 0x10, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10
        ]));
        assert_eq!(store.list.len(), 2, "only the two well-formed nonces load");

        // Parser boundaries.
        assert!(decode_nonce_hex("0123456789abcdef0123456789abcdef").is_some());
        assert!(decode_nonce_hex("short").is_none());
        assert!(decode_nonce_hex("not-hex!").is_none());
        assert!(decode_nonce_hex("0123456789ABCDEF0123456789abcdef").is_some());
    }

    #[test]
    fn in_memory_store_skips_persistence() {
        let signer = Ed25519Signer::generate();
        let token = mint(&signer);
        let store = RevocationStore::in_memory();
        store
            .revoke(&token, &signer)
            .expect("in-memory revoke works");
        assert_eq!(store.list.len(), 1);
        // No file was written (path is empty).
        assert!(store.path.as_os_str().is_empty());
    }
}
