//! Interop tests: the Rust `LabFileLock` backend against the REAL lab
//! script, both directions.
//!
//! The script vendored at `tests/fixtures/lab_script` is a
//! byte-identical pinned copy of `~/Code/github.com/smgglrs-ai/lab/lab`
//! (verified at vendoring time, 2026-12-24). The script is the external
//! ground truth — the lock format is the contract, and no
//! self-written oracle would validate anything. If the lab script
//! changes, re-vendor deliberately (the pin is like CI's pinned model
//! revision).
//!
//! The script derives its state dir from its own location
//! (`STATE_DIR="$LAB_DIR/state"`), so each test copies it into a temp
//! dir: no test ever touches the canonical lab state.

use std::path::Path;
use std::process::Command;

use konro_adapters::lease::{ClaimRequest, LabFileLock, LeaseError, LeaseProvider};
use std::time::Duration;

const SCRIPT_SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/lab_script");

/// Install the vendored script in `dir/lab` and return its path.
fn install_script(dir: &Path) -> std::io::Result<std::path::PathBuf> {
    let dest = dir.join("lab");
    std::fs::copy(SCRIPT_SRC, &dest)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))?;
    Ok(dest)
}

/// Run the script and return (success, stdout+stderr).
/// Run the script and return its output. `USER` is set explicitly:
/// the script's `set -u` makes an unset `USER` fatal at its contact
/// line (line 113), and CI containers run without a login
/// environment. This is a property of the *harness environment*, not
/// of the script — the org's hosts always have it.
fn run_script(script: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(script);
    cmd.args(args);
    cmd.env("USER", whoami());
    cmd.env_remove("OPENCODE_SESSION_ID"); // exercise the script's :-unknown default
    let out = cmd.output().expect("bash script runs");
    eprintln!(
        "lab {} => exit={} stdout={:?} stderr={:?}",
        args.join(" "),
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    out
}

fn whoami() -> String {
    let out = Command::new("whoami").output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A `LabFileLock` rooted at the script's state dir (script lives at
/// `<tmp>/lab`, so state is `<tmp>/state`).
fn backend_at_script_root(script_root: &Path) -> LabFileLock {
    LabFileLock::new(script_root.join("state"))
}

#[tokio::test]
async fn script_claim_is_visible_to_rust() {
    let tmp = tempfile::tempdir().unwrap();
    let script = install_script(tmp.path()).unwrap();
    let out = run_script(
        &script,
        &[
            "claim",
            "repo-interop",
            "--ttl",
            "2h",
            "--note",
            "claimed by the script",
        ],
    );
    assert!(out.status.success());

    let lab = backend_at_script_root(tmp.path());
    let rec = lab.get("repo-interop").await.unwrap().expect("record");
    assert_eq!(rec.holder, whoami());
    assert_eq!(rec.note, "claimed by the script");
    assert!(!rec.expired);
    // TTL honored: ~2h from the CLAIM TIME (not from a second
    // wall-clock read — the script runs as a subprocess and the test
    // must not depend on its own duration).
    assert!(rec.expires_at > rec.claimed_at + 7100, "expiry ≈ claim+2h");
    assert!(rec.expires_at <= rec.claimed_at + 7300);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(rec.claimed_at + 60 > now, "claim is recent");

    // And the Rust backend sees the claim as Held for a second claimer.
    let mut req = ClaimRequest::new(
        "repo-interop",
        "someone-else",
        Duration::from_secs(3600),
        "x",
    );
    req.force = true;
    assert!(matches!(
        lab.claim(&req).await.unwrap_err(),
        LeaseError::Held { .. }
    ));
}

#[tokio::test]
async fn rust_claim_is_visible_to_script() {
    let tmp = tempfile::tempdir().unwrap();
    let script = install_script(tmp.path()).unwrap();
    let lab = backend_at_script_root(tmp.path());
    let rec = lab
        .claim(&ClaimRequest::new(
            "gb10-d33b",
            "interop-holder",
            Duration::from_secs(3600),
            "claimed by rust",
        ))
        .await
        .unwrap();
    assert!(rec.claimed_at > 0);

    let out = run_script(&script, &["status"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("gb10-d33b") && text.contains("HELD by interop-holder"),
        "script status reports the Rust claim:\n{text}"
    );
    assert!(text.contains("claimed by rust"));

    // The script refuses to stack on the Rust claim (coordination law).
    let out = run_script(&script, &["claim", "gb10-d33b", "--note", "competing"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("REFUSED"));

    // Rust release frees it; the script no longer lists the resource
    // (the script's status only shows existing lock dirs).
    lab.release("gb10-d33b", "interop-holder").await.unwrap();
    let out = run_script(&script, &["status"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        !text.contains("gb10-d33b"),
        "no lock dir remains after release:\n{text}"
    );
}

#[tokio::test]
async fn rust_and_script_agree_on_touch_and_expiry() {
    let tmp = tempfile::tempdir().unwrap();
    let script = install_script(tmp.path()).unwrap();

    // Script claims; Rust touches; the script's own status then reports
    // the refreshed (non-expired) window.
    let out = run_script(
        &script,
        &["claim", "fishtank-cpu", "--ttl", "1h", "--note", "n"],
    );
    assert!(out.status.success());
    let lab = backend_at_script_root(tmp.path());
    let rec = lab
        .touch("fishtank-cpu", Duration::from_secs(12 * 3600))
        .await
        .unwrap();
    // Refreshed relative to the claim's own clock, robust to test
    // duration: touch sets expires ≈ touch-time + 12h > claim + 11h.
    assert!(
        rec.expires_at > rec.claimed_at + 11 * 3600,
        "refreshed to ~12h: expires={} claimed={}",
        rec.expires_at,
        rec.claimed_at
    );

    // Expire it directly in the format both sides share; both must
    // treat it as reclaimable.
    std::fs::write(tmp.path().join("state/fishtank-cpu.lock/expires"), "1\n").unwrap();
    let rec = lab.get("fishtank-cpu").await.unwrap().unwrap();
    assert!(rec.expired);
    let out = run_script(&script, &["status"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("EXPIRED"),
        "script agrees it expired:\n{text}"
    );
}
