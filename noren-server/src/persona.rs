//! The persona seam — the owner's S2 ruling (2026-12-30), made
//! structural.
//!
//! The ruling, verbatim: "Personas are like agent definition in
//! OpenCode. Konro should always have it with no persona used by
//! default (vanilla model)."
//!
//! Two halves:
//! - **Substrate always present**: `konro-cognitive` (the
//!   persona/directive loader + prompt weaver) stays a required
//!   dependency of the gateway — personas are the agent-definition
//!   substrate, the OpenCode analogy the owner named. It is NOT
//!   feature-gated.
//! - **Vanilla default**: the DEFAULT configuration uses NO persona.
//!   With no persona configured, the gateway runs the vanilla model
//!   (auth + the default policy; no woven system prompt). A persona
//!   is opt-in — and an explicitly requested persona that cannot
//!   resolve FAILS CLOSED (a loud error), never a silent demotion
//!   back to vanilla. A request that names a persona is
//!   configuration intent; honoring it silently-less would be the
//!   b5da5f5c silent-demotion class.
//!
//! Every persona-bearing surface in the gateway routes through this
//! module so the policy is declared, tested, and enforced once.

/// The outcome of resolving a persona for a prompt-bearing request.
///
/// `Vanilla` and `Woven` proceed; `Unresolvable` fails the request
/// with its message.
#[derive(Debug)]
pub(crate) enum PersonaPrompt {
    /// No persona configured — the vanilla model: no woven system
    /// prompt; auth + default policy still apply.
    Vanilla,
    /// The persona's woven system prompt (opt-in honored).
    Woven(String),
    /// An explicitly requested persona that cannot resolve — the
    /// request fails closed with this message.
    Unresolvable(String),
}

/// Resolve a persona for a chat-shaped request.
///
/// `persona` is `None` (or empty) when no persona is configured —
/// the ruling's default. The forge may be empty (no cognitive core
/// configured): that is a valid vanilla deployment, but it makes
/// every NAMED persona unresolvable, which is exactly the
/// fail-closed case.
pub(crate) fn weave_persona_prompt(
    forge: &konro_cognitive::ForgeService,
    persona: Option<&str>,
    user_prompt: &str,
) -> PersonaPrompt {
    match persona.filter(|p| !p.is_empty()) {
        None => PersonaPrompt::Vanilla,
        Some(name) => match konro_cognitive::assemble(forge, name, user_prompt, None, None) {
            Ok(w) => PersonaPrompt::Woven(w.system_prompt()),
            Err(e) => PersonaPrompt::Unresolvable(format!("persona '{name}' unavailable: {e}")),
        },
    }
}

/// Validate an explicitly requested persona for the run/spawn paths
/// (where the prompt weaving happens downstream in konro-agent).
///
/// - `Ok(())` with `None` requested — the vanilla model; proceed.
/// - `Ok(())` with a resolvable persona — proceed; the caller weaves.
/// - `Err(message)` — the persona was explicitly requested but
///   cannot resolve; the caller must fail the run/spawn with this
///   message, never proceed vanilla.
pub(crate) fn validate_requested_persona(
    forge: Option<&konro_cognitive::ForgeService>,
    persona: Option<&str>,
) -> Result<(), String> {
    let Some(name) = persona.filter(|p| !p.is_empty()) else {
        return Ok(());
    };
    match forge {
        Some(f) if f.get_persona(name).is_some() => Ok(()),
        Some(_) => Err(format!("persona '{name}' not found in the cognitive core")),
        None => Err(format!(
            "persona '{name}' requested but no cognitive core found \
             (searched: cognitive_core/, ../cognitive_core, /etc/noren/cognitive_core)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal cognitive core with one persona, loaded unsigned
    /// (the checksums machinery is konro-cognitive's own tested
    /// surface; this fixture only needs the persona to RESOLVE).
    fn fixture_forge() -> konro_cognitive::ForgeService {
        let dir = tempfile::tempdir().expect("tempdir");
        let personas = dir.path().join("personas");
        std::fs::create_dir_all(&personas).expect("personas dir");
        std::fs::write(
            personas.join("vanilla_probe.yaml"),
            r#"persona_name: vanilla_probe
display_name: "Vanilla Probe"
core_mandate: >
  A fixture persona for the S2 seam tests.
"#,
        )
        .expect("persona yaml");
        konro_cognitive::ForgeService::load_allow_unsigned(dir.path()).expect("forge loads")
    }

    #[test]
    fn no_persona_is_vanilla() {
        // The ruling's default: no persona configured → the vanilla
        // model, never an error, never a woven prompt.
        for forge in [konro_cognitive::ForgeService::empty(), fixture_forge()] {
            match weave_persona_prompt(&forge, None, "hi") {
                PersonaPrompt::Vanilla => {}
                other => panic!("expected Vanilla, got {other:?}"),
            }
            assert!(validate_requested_persona(Some(&forge), None).is_ok());
            assert!(validate_requested_persona(None, None).is_ok());
        }
    }

    #[test]
    fn empty_persona_string_is_vanilla() {
        // The /api/chat request shape carries persona as "" when
        // absent — that is the vanilla case too.
        let forge = konro_cognitive::ForgeService::empty();
        match weave_persona_prompt(&forge, Some(""), "hi") {
            PersonaPrompt::Vanilla => {}
            other => panic!("expected Vanilla, got {other:?}"),
        }
    }

    #[test]
    fn resolvable_persona_weaves_unchanged() {
        // Persona-bearing resolution is UNCHANGED by the ruling: an
        // opted-in persona that resolves gets its woven prompt.
        let forge = fixture_forge();
        match weave_persona_prompt(&forge, Some("vanilla_probe"), "do the thing") {
            PersonaPrompt::Woven(prompt) => {
                assert!(!prompt.is_empty(), "woven prompt must be non-empty");
            }
            other => panic!("expected Woven, got {other:?}"),
        }
        assert!(validate_requested_persona(Some(&forge), Some("vanilla_probe")).is_ok());
    }

    #[test]
    fn unresolvable_persona_fails_closed() {
        // The silent-demption close: an explicitly requested persona
        // that cannot resolve is an ERROR, never a silent fall-back
        // to vanilla.
        let empty = konro_cognitive::ForgeService::empty();
        match weave_persona_prompt(&empty, Some("leader"), "hi") {
            PersonaPrompt::Unresolvable(msg) => {
                assert!(msg.contains("leader"), "message names the persona: {msg}");
            }
            other => panic!("expected Unresolvable, got {other:?}"),
        }
        // Known persona in the fixture, unknown name → still closed.
        let forge = fixture_forge();
        match weave_persona_prompt(&forge, Some("ghost"), "hi") {
            PersonaPrompt::Unresolvable(ref msg) => {
                assert!(msg.contains("ghost"), "message names the persona: {msg}");
            }
            other => panic!("expected Unresolvable, got {other:?}"),
        }
        // The run/spawn validation shape, both failure modes.
        assert!(validate_requested_persona(None, Some("leader")).is_err());
        assert!(validate_requested_persona(Some(&forge), Some("ghost")).is_err());
    }
}
