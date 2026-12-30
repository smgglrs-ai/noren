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
//! - **A legacy FILE adoption migrates forward (noren #15)**: the
//!   S7 pentest proved the old resolution ADOPTED the legacy path
//!   permanently — a noren deployment with no noren-era file loaded
//!   state from the legacy navra directory and persisted back into
//!   it, leaving the legacy directory a live, trusted input path
//!   forever (a planted `navra/teams.json` became a fresh
//!   deployment's persistence path, live-proven). On adoption the
//!   legacy bytes are now COPIED to the noren path (atomically,
//!   SQLite `-wal`/`-shm` siblings included) and the NOREN path is
//!   returned — from the first resolution on, the deployment reads
//!   and writes noren only. The adoption warns loudly (provenance
//!   guidance); a failed copy falls back to the legacy resolution
//!   (continuity beats breakage) and the warn repeats every
//!   startup until the copy succeeds.
//! - **A legacy DIRECTORY adoption is grandfathered, loudly**: model
//!   trees and bundle trees stay adopted where they are (the rename
//!   round's deliberate big-tree continuity — new downloads and
//!   installs land under noren), but every adoption warns at
//!   startup so the standing dependency stays visible. Remove or
//!   lock legacy navra directories after verifying provenance.
//! - **Configured values always win.** These helpers resolve DEFAULTS
//!   only; a config that pins a path is grandfathered unchanged.

use std::path::{Path, PathBuf};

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
        return adopt_legacy(&noren, &legacy);
    }
    noren
}

/// The adopt-then-migrate step for a legacy navra path (noren #15).
///
/// The S7 pentest proved the old resolution adopted the legacy path
/// PERMANENTLY: a noren deployment with no noren-era file loaded
/// state from the legacy navra directory and persisted back into it
/// — the legacy directory stayed a live, trusted input path forever
/// (anything with write access to a standing legacy dir injects
/// state the gateway trusts at startup: teammate identities, sandbox
/// bindings, bundle trees). Files now migrate forward on adoption
/// (see [`migrate_file_forward`]); directories are grandfathered
/// with a loud warn (the rename round's deliberate big-tree
/// continuity), so a standing dependency is visible at every
/// startup instead of silent.
///
/// Operator follow-up either way: verify the adopted path's
/// provenance, then remove or lock the legacy navra directory.
fn adopt_legacy(noren: &Path, legacy: &Path) -> PathBuf {
    tracing::warn!(
        legacy_path = %legacy.display(),
        noren_path = %noren.display(),
        "ADOPTING LEGACY NAVRA PATH (noren #15): no noren file exists, so state is \
         read from the legacy navra directory. A standing legacy directory is a \
         TRUSTED INPUT PATH — anything planted there becomes gateway state (the S7 \
         pentest proved a planted teams.json became a fresh deployment's persistence \
         path). Verify this path's provenance, then remove or lock the legacy navra \
         directory."
    );
    if legacy.is_dir() {
        // Grandfathered big trees (models, bundles) stay adopted:
        // warn-only, every startup.
        return legacy.to_path_buf();
    }
    match migrate_file_forward(noren, legacy) {
        Ok(()) => {
            tracing::warn!(
                legacy_path = %legacy.display(),
                noren_path = %noren.display(),
                "Legacy file MIGRATED FORWARD (noren #15): copied to the noren path; \
                 this deployment now reads and writes the noren file only. The legacy \
                 file is left in place — remove or lock the legacy navra directory."
            );
            noren.to_path_buf()
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                legacy_path = %legacy.display(),
                "Legacy file copy-forward FAILED (noren #15) — keeping the legacy \
                 resolution so the deployment still runs; this warning repeats every \
                 startup until the copy succeeds."
            );
            legacy.to_path_buf()
        }
    }
}

/// Copy a legacy file to its noren path, atomically (unique temp
/// file + rename in the destination directory), including SQLite
/// WAL siblings (`-wal`, `-shm`) so an uncleanly-closed database
/// migrates without losing its write-ahead log.
fn migrate_file_forward(noren: &Path, legacy: &Path) -> std::io::Result<()> {
    let Some(parent) = noren.parent() else {
        return Err(std::io::Error::other("destination has no parent directory"));
    };
    std::fs::create_dir_all(parent)?;
    copy_atomic(legacy, noren)?;
    for suffix in ["-wal", "-shm"] {
        let src = std::path::PathBuf::from(format!("{}{suffix}", legacy.display()));
        let dst = std::path::PathBuf::from(format!("{}{suffix}", noren.display()));
        if src.exists() {
            copy_atomic(&src, &dst)?;
        }
    }
    Ok(())
}

/// Copy `src` to `dst` via a unique temp file + rename, so a
/// concurrent resolver never observes a half-written destination.
fn copy_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    let tmp = std::path::PathBuf::from(format!(
        "{}.migrate-{}.tmp",
        dst.display(),
        std::process::id()
    ));
    std::fs::copy(src, &tmp)?;
    std::fs::rename(&tmp, dst)?;
    Ok(())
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
    fn legacy_file_adoption_migrates_forward() {
        // The noren #15 fix class: a legacy file is adopted AND
        // MIGRATED — the resolution returns the NOREN path with the
        // legacy bytes copied forward, so the deployment stops
        // reading and writing the legacy directory. The legacy file
        // itself is left in place (non-destructive).
        let name = format!("s7-f6-probe-{}.json", std::process::id());
        let (noren, legacy) = (data_dir(), legacy_data_dir());
        std::fs::create_dir_all(&legacy).expect("legacy dir");
        std::fs::write(legacy.join(&name), br#"{"adopted":true}"#).expect("probe file");

        let resolved = resolve_data_file(&name);

        // The resolution now points at the NOREN path…
        assert!(
            resolved.starts_with(&noren),
            "adopt-then-migrate must return the noren path, got: {resolved:?}"
        );
        // …the content migrated…
        assert_eq!(
            std::fs::read(&resolved).unwrap(),
            br#"{"adopted":true}"#,
            "the legacy bytes must be copied forward"
        );
        // …and the legacy file survives (nothing is deleted).
        assert!(
            legacy.join(&name).exists(),
            "the legacy file is left in place"
        );

        // Idempotent: the next resolution finds the noren file and
        // short-circuits (no re-adoption, no warn).
        let again = resolve_data_file(&name);
        assert_eq!(again, resolved);

        std::fs::remove_file(noren.join(&name)).expect("cleanup noren");
        std::fs::remove_file(legacy.join(&name)).expect("cleanup legacy");
    }

    #[test]
    fn legacy_sqlite_siblings_migrate_with_the_db() {
        // SQLite WAL hygiene: an uncleanly-closed legacy database
        // carries its recent transactions in the `-wal` file — the
        // migration must copy it (and `-shm`) alongside the db.
        let name = format!("s7-f6-probe-{}.db", std::process::id());
        let (noren, legacy) = (data_dir(), legacy_data_dir());
        std::fs::create_dir_all(&legacy).expect("legacy dir");
        std::fs::write(legacy.join(&name), b"db-bytes").expect("db file");
        std::fs::write(
            std::path::PathBuf::from(format!("{}-wal", legacy.join(&name).display())),
            b"wal-bytes",
        )
        .expect("wal file");

        let resolved = resolve_data_file(&name);
        assert!(
            resolved.starts_with(&noren),
            "migrated forward: {resolved:?}"
        );
        assert_eq!(std::fs::read(&resolved).unwrap(), b"db-bytes");
        let wal = std::path::PathBuf::from(format!("{}-wal", resolved.display()));
        assert_eq!(
            std::fs::read(&wal).unwrap(),
            b"wal-bytes",
            "the WAL migrated too"
        );

        std::fs::remove_file(&resolved).expect("cleanup db");
        std::fs::remove_file(&wal).expect("cleanup wal");
        std::fs::remove_file(legacy.join(&name)).expect("cleanup legacy db");
        std::fs::remove_file(std::path::PathBuf::from(format!(
            "{}-wal",
            legacy.join(&name).display()
        )))
        .expect("cleanup legacy wal");
    }

    #[test]
    fn legacy_adoption_copy_failure_keeps_legacy_resolution() {
        // Continuity beats breakage: when the copy-forward fails
        // (here: the noren parent path is occupied by a regular
        // file, so the directory cannot be created), the legacy
        // resolution survives and the warn repeats every startup.
        let parent_name = format!("s7-f6-blocked-{}", std::process::id());
        let rel = format!("{parent_name}/probe.json");
        let (noren, legacy) = (data_dir(), legacy_data_dir());
        std::fs::create_dir_all(legacy.join(&parent_name)).expect("legacy probe dir");
        std::fs::write(legacy.join(&rel), b"{}").expect("probe file");
        // Block the noren parent: a regular FILE where the directory
        // would go.
        std::fs::create_dir_all(&noren).expect("noren dir");
        let blocker = noren.join(&parent_name);
        std::fs::write(&blocker, b"not a directory").expect("blocker");

        let resolved = resolve_data_file(&rel);
        assert!(
            resolved.starts_with(&legacy),
            "copy failure must fall back to the legacy resolution, got: {resolved:?}"
        );

        std::fs::remove_file(&blocker).expect("cleanup blocker");
        std::fs::remove_dir_all(legacy.join(&parent_name)).expect("cleanup legacy probe dir");
    }

    #[test]
    fn legacy_directory_adoption_is_grandfathered_with_warn() {
        // Directory trees (models, bundles) stay adopted where they
        // are — the rename round's deliberate big-tree continuity —
        // with the adoption visible at every startup (the warn arm
        // of the noren #15 fix class). The resolved path stays the
        // LEGACY one; nothing is copied.
        let name = format!("s7-f6-dir-{}", std::process::id());
        let (noren, legacy) = (data_dir(), legacy_data_dir());
        std::fs::create_dir_all(legacy.join(&name)).expect("legacy dir");
        std::fs::write(legacy.join(&name).join("inner.txt"), b"tree").expect("inner");

        let resolved = resolve_data_file(&name);
        assert!(
            resolved.starts_with(&legacy),
            "directory adoption is grandfathered (legacy path kept), got: {resolved:?}"
        );
        assert!(
            !noren.join(&name).exists(),
            "directory adoption must not copy the tree"
        );

        std::fs::remove_dir_all(legacy.join(&name)).expect("cleanup legacy dir");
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
