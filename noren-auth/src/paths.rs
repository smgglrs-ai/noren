//! The navra→noren deployment-path migration.
//!
//! The owner's continue-full-rename directive (2026-12-30): the
//! config/data/runtime defaults move from `navra` to `noren`, WITH a
//! read-old-migrate-new compatibility step — existing deployments
//! must not lose config. This module is that step. It lives in
//! noren-auth because that is the lowest crate shared by every
//! consumer of the deployment's files (the noren-server gateway and
//! noren-auth's own identity/manifest/tool-hash stores).
//!
//! # The rule, per file class
//!
//! - **Reads resolve old-and-new, per file**: the noren path if that
//!   file exists, else the legacy navra path if it exists, else the
//!   noren path (fresh deployments). Per-FILE, not per-directory —
//!   an upgraded deployment legitimately has both directories live
//!   at once (write-only files create the noren dir while standing
//!   state still sits in navra), and a per-directory rule would hide
//!   the standing state.
//! - **Read-modify-write state files** (teams.json, manifest keys,
//!   tool hashes, models.toml) read via the same resolution and
//!   write to the NOREN path — one write cycle migrates standing
//!   state forward. The legacy file is never deleted.
//! - **Append/read-write files** (audit logs, session DBs) resolve
//!   once and keep the resolved path: a live legacy deployment keeps
//!   appending where it always did; a fresh one starts in noren.
//! - **Configured values always win.** These helpers resolve DEFAULTS
//!   only; a config that pins a path is grandfathered unchanged.

use std::path::PathBuf;

/// The noren config directory (`~/.config/noren`) — the write target.
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("noren")
}

/// The legacy navra config directory — the read-old source.
pub fn legacy_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("navra")
}

/// The noren data directory (`~/.local/share/noren`) — the write target.
pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("noren")
}

/// The legacy navra data directory — the read-old source.
pub fn legacy_data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("navra")
}

fn resolve_in(new_base: PathBuf, legacy_base: PathBuf, rel: &str) -> PathBuf {
    let noren = new_base.join(rel);
    if noren.exists() {
        return noren;
    }
    let legacy = legacy_base.join(rel);
    if legacy.exists() {
        return legacy;
    }
    noren
}

/// Resolve a config file by name (e.g. `config.toml`): the noren
/// file if present, else the legacy navra file, else the noren path.
pub fn resolve_config_file(file_name: &str) -> PathBuf {
    resolve_in(config_dir(), legacy_config_dir(), file_name)
}

/// Resolve a data path (e.g. `models.toml`, `teams.json`): the noren
/// path if present, else the legacy navra path, else the noren path.
pub fn resolve_data_file(rel: &str) -> PathBuf {
    resolve_in(data_dir(), legacy_data_dir(), rel)
}

/// The migrate-forward write target: always under the noren data
/// directory. Callers reading first should read via
/// [`resolve_data_file`] and write here — the write cycle carries
/// standing state forward.
pub fn data_write_path(rel: &str) -> PathBuf {
    data_dir().join(rel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_deployment_defaults_to_noren() {
        // Neither file exists → the noren path (fresh default).
        let p = resolve_config_file("no-such-file-test.toml");
        assert!(p.ends_with("noren/no-such-file-test.toml"), "{p:?}");
        let p = resolve_data_file("no-such-dir-test/teams.json");
        assert!(p.ends_with("noren/no-such-dir-test/teams.json"), "{p:?}");
    }

    #[test]
    fn legacy_file_is_read_when_noren_absent() {
        // The read-old leg: a file that exists ONLY under navra
        // resolves to the navra path (existing deployments keep
        // working; nothing is lost).
        let name = format!("s2-migration-probe-{}.json", std::process::id());
        let legacy = legacy_data_dir();
        std::fs::create_dir_all(&legacy).expect("legacy dir");
        std::fs::write(legacy.join(&name), b"{}").expect("probe file");
        let resolved = resolve_data_file(&name);
        assert!(resolved.ends_with(&name), "{resolved:?}");
        assert!(resolved.starts_with(&legacy), "read-old: {resolved:?}");
        std::fs::remove_file(legacy.join(&name)).expect("cleanup");
    }

    #[test]
    fn noren_file_wins_when_both_exist() {
        // Per-FILE precedence: noren wins when the file exists in
        // both worlds (the migrate-forward copy is authoritative).
        let name = format!("s2-migration-probe2-{}.json", std::process::id());
        let (noren, legacy) = (data_dir(), legacy_data_dir());
        std::fs::create_dir_all(&noren).expect("noren dir");
        std::fs::create_dir_all(&legacy).expect("legacy dir");
        std::fs::write(noren.join(&name), b"new").expect("noren probe");
        std::fs::write(legacy.join(&name), b"old").expect("legacy probe");
        let resolved = resolve_data_file(&name);
        assert!(resolved.starts_with(&noren), "noren wins: {resolved:?}");
        std::fs::remove_file(noren.join(&name)).expect("cleanup");
        std::fs::remove_file(legacy.join(&name)).expect("cleanup");
    }

    #[test]
    fn write_path_is_always_noren() {
        let p = data_write_path("teams.json");
        assert!(p.starts_with(data_dir()), "{p:?}");
        assert!(p.ends_with("teams.json"), "{p:?}");
    }
}
