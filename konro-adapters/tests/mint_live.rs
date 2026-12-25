//! Live-path minting for the dogfood wave — `#[ignore]`-gated.
//!
//! Mints a real persona capability token from a real key file, the
//! way the wave's orchestrator identity is created: the key at
//! `KONRO_IDENTITY_KEY` (created if missing — the same
//! load-or-create semantics the server's `bootstrap_identity` uses),
//! the persona named by `KONRO_PERSONA`, subject `KONRO_SUBJECT`,
//! TTL `KONRO_TTL_SECS` (default: the persona's default). The token
//! is printed to stdout under `--nocapture` — the caller (the wave's
//! master session) hands it to the agent it dispatches.
//!
//! This is the offline mint path (`mint_persona_token` with
//! `root: None`): the signer IS the root, so the minted token
//! verifies against any server whose `[server.identity] key_path`
//! points at the same key. The gateway's own `konro_dispatch` tool is
//! the DELEGATED path (minted from a caller's token, attenuated);
//! the wave exercises both.
//!
//! Run manually on the build host:
//!
//! ```sh
//! KONRO_IDENTITY_KEY=/path/to/identity.key \
//! KONRO_PERSONA=orchestrator \
//! KONRO_SUBJECT=did:key:zWaveOrchestrator \
//! cargo test -p konro-adapters --test mint_live -- --ignored --nocapture
//! ```

use konro_adapters::personas::{mint_persona_token, persona};
use navra_auth::identity::load_or_create_file_identity;

use std::time::Duration;

#[test]
#[ignore = "live mint: writes a key file and prints a bearer token; run manually with --ignored"]
fn live_mint_persona_token() {
    let key_path = std::env::var("KONRO_IDENTITY_KEY").expect("KONRO_IDENTITY_KEY");
    let persona_name = std::env::var("KONRO_PERSONA").unwrap_or_else(|_| "orchestrator".into());
    let subject = std::env::var("KONRO_SUBJECT").expect("KONRO_SUBJECT");
    let ttl_secs: u64 = std::env::var("KONRO_TTL_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| {
            persona(&persona_name)
                .map(|p| p.default_ttl.as_secs())
                .unwrap_or(12 * 3600)
        });

    let spec = persona(&persona_name).expect("known persona");
    let signer = load_or_create_file_identity(std::path::Path::new(&key_path))
        .expect("identity key loads or is created");

    let payload = mint_persona_token(spec, &signer, &subject, Duration::from_secs(ttl_secs), None)
        .expect("mint succeeds");

    let token =
        navra_auth::auth::capability::encode_token(&payload, &signer).expect("token encodes");

    // Self-check: the minted token must decode+verify against the
    // same key the gateway will load — the roundtrip the server's
    // CapabilityAuthenticator performs.
    match navra_auth::auth::capability::decode_token(&token, &signer) {
        Ok(p) => println!("KONRO_SELF_CHECK=ok exp={} sub={}", p.exp, p.sub),
        Err(e) => println!("KONRO_SELF_CHECK=FAILED: {e}"),
    }

    println!("KONRO_TOKEN={token}");
    println!(
        "KONRO_META persona={} subject={} ring={} ttl_secs={} expires_at={}",
        spec.name, payload.sub, payload.ring, ttl_secs, payload.exp
    );
}

/// Decode + verify a token from `KONRO_VERIFY_TOKEN` against the key
/// at `KONRO_IDENTITY_KEY` — the wave's debugging seam for "why did
/// the gateway reject this token".
#[test]
#[ignore = "live verify: run manually with --ignored"]
fn live_verify_token() {
    let key_path = std::env::var("KONRO_IDENTITY_KEY").expect("KONRO_IDENTITY_KEY");
    let token = std::env::var("KONRO_VERIFY_TOKEN").expect("KONRO_VERIFY_TOKEN");
    let signer = load_or_create_file_identity(std::path::Path::new(&key_path))
        .expect("identity key loads or is created");
    match navra_auth::auth::capability::decode_token(&token, &signer) {
        Ok(p) => println!(
            "KONRO_VERIFY=ok sub={} ring={} exp={} iat={} ops={:?} tools={:?}",
            p.sub, p.ring, p.exp, p.iat, p.cap.operations, p.cap.tools
        ),
        Err(e) => println!("KONRO_VERIFY=FAILED: {e:?}"),
    }
}
