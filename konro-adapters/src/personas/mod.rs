//! Personas as capability sets: the konro runbook's six agent envelopes
//! encoded as navra-auth primitives.
//!
//! The spec is `konro/runbook/personas.md` (tools + standing law per
//! persona, extracted 2026-12-24); the translation target is navra's
//! taxonomy — module-namespaced operation strings (`"read"`,
//! `"git.commit"`), module-prefixed tool names/globs (`file_read`,
//! `git_*`) — per noren's CLAUDE.md conventions. The sets are
//! extracted, not invented; each constructor cites its source lines,
//! and every translation choice is called out inline.
//!
//! # Ring ladder
//!
//! root/master 0 → orchestrator 1 → engineer/writer 2 →
//! auditor/researcher/designer 3. navra-auth enforces rings only widen
//! on delegation, so the ladder is the escalation bound.
//!
//! # The shell command policy
//!
//! The personas' deny rules are command-level ("denied by permission,
//! not by request": `git reset*` etc.), while navra-auth's
//! [`ToolPermissions`] matches tool *names*. [`ShellPolicy`] reuses
//! navra-auth's own `ToolRule`/`ToolPolicy` types (deny-wins) but
//! matches them against the command string — the harness's shell seam
//! evaluates it before exec. The check logic and tests land here;
//! wiring it into the gateway's shell tool path is dogfood-wave scope
//! (konro step 2), tracked in the design doc — not a silent skip.

use std::time::Duration;

use navra_auth::auth::capability::{
    CapabilityError, CapabilityPayload, CapabilitySet, build_delegated_payload, build_payload,
    validate_delegation,
};
use navra_auth::identity::CapSigner;
use navra_auth::permissions::{ToolPermissions, ToolPolicy, ToolRule};

/// The destructive-git deny set — personas.md ENGINEER ("NO destructive
/// git (reset/restore/checkout-clean/force) — denied by permission, not
/// by request") plus the opencode config's deny patterns
/// (`git reset*`, `git checkout --*`, `git push --force*`); `git
/// restore*`/`git clean*`/`git push -f*` close the same law's obvious
/// gaps (restore is reset's alias; clean is checkout-clean's sibling).
/// The org-wide git discipline (org AGENTS.md: "Never force push,
/// rewrite history, or run destructive git commands") extends the set
/// to every persona that holds a git tool or a shell.
///
/// `--force-with-lease` is over-blocked by `git push --force*` — deny
/// over-blocks in the safe direction (fail closed); callers who need it
/// say so at dispatch.
pub const DESTRUCTIVE_GIT_DENY: &[&str] = &[
    "git reset*",
    "git restore*",
    "git checkout --*",
    "git checkout * --*",
    "git checkout .",
    "git clean*",
    "git push --force*",
    "git push -f*",
    "git push * --force*",
    "git push * -f*",
    "git push *+*",
];

/// A command-string policy for the shell tool: navra-auth's
/// deny-wins rule engine applied to what the shell would execute.
#[derive(Debug, Clone)]
pub struct ShellPolicy {
    inner: ToolPermissions,
}

/// Interpreters and argument-wrappers denied at the argv[0] position:
/// they re-interpret their arguments, so a joined-string-only check
/// is bypassable through them (`bash -c "git reset --hard"`,
/// `env git reset --hard` — the dogfood wave's audit F1). Persona
/// work runs direct commands through the exec seam; wrappers are
/// not a legitimate need. `ssh` is NOT in this set — its REMOTE
/// command is policy-checked instead (the engineer's ssh.exec is
/// real work).
const WRAPPER_DENY: &[&str] = &[
    "bash", "sh", "zsh", "dash", "ksh", "ash", "csh", "tcsh", "env", "nohup", "xargs", "script",
    "perl", "python", "python3", "ruby", "node", "exec",
];

impl ShellPolicy {
    /// Build a policy from rules and a default (the shell-granted
    /// personas default to `Allow` with deny carve-outs).
    pub fn from_rules(rules: Vec<ToolRule>, default: ToolPolicy) -> Self {
        Self {
            inner: ToolPermissions::new(rules, default),
        }
    }

    /// The policy for a shell command. Deny-wins over everything.
    pub fn check_command(&self, command: &str) -> ToolPolicy {
        self.inner.check(command.trim())
    }

    /// The policy for a shell command as the exec seam receives it:
    /// an argv vector, before any shell interpretation. Deny-wins
    /// over the joined-string check PLUS argv-aware hardening
    /// (audit F1): wrapper interpreters denied at argv[0],
    /// absolute-path first elements normalized to their basename,
    /// git global options skipped to the subcommand, and ssh remote
    /// commands checked recursively. The joined string alone is
    /// bypassable by argv games; this closes the live battery
    /// (`git --no-pager reset --hard`, `bash -c …`, `/usr/bin/git …`,
    /// `env git …`, `ssh host git reset --hard`).
    pub fn check_argv(&self, argv: &[String]) -> ToolPolicy {
        if argv.is_empty() {
            return self.check_command("");
        }
        // Strip leading environment assignments (the execve VAR=x
        // form) to find the effective program. Only tokens that
        // actually carry '=' with a valid variable-name prefix are
        // assignments — a plain word like "git" is the program.
        let mut idx = 0;
        while let Some(tok) = argv.get(idx) {
            let tok = tok.as_str();
            if let Some(eq) = tok.find('=')
                && eq > 0
                && tok[..eq]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                idx += 1;
            } else {
                break;
            }
        }
        if idx >= argv.len() {
            return self.check_command(&argv.join(" "));
        }
        // Normalize absolute paths to the basename so `/usr/bin/git
        // reset --hard` is checked as `git reset --hard`.
        let program = argv[idx]
            .rsplit('/')
            .next()
            .unwrap_or(&argv[idx])
            .to_string();

        // Wrapper interpreters: denied outright at the program
        // position (fail-closed — see WRAPPER_DENY).
        if WRAPPER_DENY.contains(&program.as_str()) {
            return ToolPolicy::Deny;
        }

        // ssh: the remote command is the payload — check it
        // recursively (skipping flags and the host token).
        if program == "ssh" {
            let mut rest = &argv[(idx + 1)..];
            while let Some(first) = rest.first()
                && first.starts_with('-')
            {
                rest = &rest[1..];
            }
            let rest = &rest[1.min(rest.len())..]; // the host
            if !rest.is_empty() && self.check_argv(rest) == ToolPolicy::Deny {
                return ToolPolicy::Deny;
            }
        }

        // git: skip global options to the subcommand, then check the
        // normalized command (catches `git --no-pager reset --hard`).
        if program == "git" {
            let mut rest = &argv[(idx + 1)..];
            while let Some(first) = rest.first()
                && first.starts_with('-')
                && first != "--"
            {
                rest = &rest[1..];
            }
            let mut normalized = vec!["git".to_string()];
            normalized.extend(rest.iter().cloned());
            if self.check_command(&normalized.join(" ")) == ToolPolicy::Deny {
                return ToolPolicy::Deny;
            }
        }

        // Baseline: the joined string of the effective argv (leading
        // env assignments dropped, program normalized).
        if idx > 0 || argv[idx].contains('/') {
            let mut normalized = argv.to_vec();
            normalized[idx] = program;
            return self.check_command(&normalized.join(" "));
        }
        self.check_command(&argv.join(" "))
    }
}

/// A persona: ring, TTL, capability set, and the deny layers.
#[derive(Debug, Clone)]
pub struct PersonaSpec {
    /// Persona name ("orchestrator", "engineer", ...).
    pub name: &'static str,
    /// navra ring level (0 = most privileged; root is 0).
    pub ring: u8,
    /// Default dispatch TTL. The ≤12h ceiling is the runbook's law;
    /// task-persona defaults are konro choices (marked per persona),
    /// and mandates may shorten.
    pub default_ttl: Duration,
    /// The capability set granted at mint. Paths stay empty: they are
    /// inherited from the root token at delegation (navra-auth's
    /// `build_delegated_payload` semantics), so delegation stays a
    /// subset.
    pub capability: CapabilitySet,
    /// Deny-wins per-tool rules (defense in depth on top of the
    /// allowlist: even a future over-wide delegation cannot grant a
    /// denied tool).
    pub tool_rules: Vec<ToolRule>,
    /// The shell command policy, for personas that hold `shell.exec`.
    pub shell_policy: Option<ShellPolicy>,
}

fn cap(paths: &[&str], operations: &[&str], tools: &[&str]) -> CapabilitySet {
    CapabilitySet {
        paths: paths.iter().map(|s| s.to_string()).collect(),
        operations: operations.iter().map(|s| s.to_string()).collect(),
        tools: tools.iter().map(|s| s.to_string()).collect(),
        credentials: Vec::new(),
    }
}

fn deny_rules(globs: &[&str]) -> Vec<ToolRule> {
    globs
        .iter()
        .map(|g| ToolRule {
            tool: g.to_string(),
            policy: ToolPolicy::Deny,
        })
        .collect()
}

fn destructive_git_shell_policy() -> ShellPolicy {
    ShellPolicy::from_rules(deny_rules(DESTRUCTIVE_GIT_DENY), ToolPolicy::Allow)
}

/// The org-wide git discipline as a shell policy: destructive git
/// denied for EVERY caller that is not a recognized persona (org
/// AGENTS.md: "Never force push, rewrite history, or run destructive
/// git commands" applies org-wide). The gateway's exec seam installs
/// this as the default when the konro module is enabled;
/// persona-matched callers get their persona's policy instead (the
/// persona text is the spec — e.g. the orchestrator holds the law
/// itself).
pub fn org_default_shell_policy() -> ShellPolicy {
    destructive_git_shell_policy()
}

/// ORCHESTRATOR — personas.md "an epic each": tools subagent-spawner,
/// shell, gh, the lease script; standing law milestone-only reporting,
/// children record to the board, depth limit 3, leases ≤12h TTL
/// refreshed by touch (hence the 12h default).
///
/// The op set is the UNION of the six personas' ops: the dispatcher
/// must hold what it grants (konro_dispatch's delegated mint fails
/// closed on any persona op missing from the parent — found live by
/// the dogfood wave: the original set omitted git.*/ssh.exec/
/// web.fetch/sqlite.query/image.generate, so only auditors could be
/// dispatched). The design table (konro #1) already carried
/// git.commit/push for the orchestrator; the rest follow from the
/// dispatch-authority requirement, not invention.
fn orchestrator_spec() -> PersonaSpec {
    PersonaSpec {
        name: "orchestrator",
        ring: 1,
        default_ttl: Duration::from_secs(12 * 3600),
        capability: cap(
            &[],
            &[
                "read",
                "write",
                "search",
                "list",
                "shell.exec",
                "ssh.exec",
                "web.fetch",
                "sqlite.query",
                "image.generate",
                "git.status",
                "git.commit",
                "git.push",
                "gh.issue.create",
                "gh.issue.comment",
                "gh.issue.read",
                "gh.issue.close",
                "lease.claim",
                "lease.touch",
                "lease.release",
                "agent.spawn",
            ],
            &["*"],
        ),
        tool_rules: Vec::new(),
        shell_policy: None, // holds the law itself; no carve-outs
    }
}

/// ENGINEER — personas.md "a build/fix/merge task each": tools git,
/// shell, ssh, gh; NO destructive git, denied by permission.
fn engineer_spec() -> PersonaSpec {
    PersonaSpec {
        name: "engineer",
        ring: 2,
        default_ttl: Duration::from_secs(8 * 3600),
        capability: cap(
            &[],
            &[
                "read",
                "write",
                "search",
                "list",
                "shell.exec",
                "ssh.exec",
                "git.status",
                "git.commit",
                "git.push",
                "gh.issue.comment",
                "gh.issue.read",
            ],
            // `exec_run` joins the globs at gateway wiring (konro #1
            // step 2): navra's shell tool IS `exec_run` (the OpenShell
            // sandbox seam, navra-server/src/exec_tools.rs) — the
            // opencode-world `shell_*` glob matched no navra tool, so
            // the shell.exec op was granted without a callable path.
            // The op was always in the set; this closes the
            // glob-to-tool gap found while wiring the shell seam.
            &["git_*", "shell_*", "exec_run", "ssh_*", "gh_*", "file_*"],
        ),
        tool_rules: Vec::new(),
        shell_policy: Some(destructive_git_shell_policy()),
    }
}

/// AUDITOR — personas.md "read-only by construction": tools read,
/// grep, gh-api read, ISSUE-COMMENTING ONLY. Translation note: the
/// persona TEXT is the spec — no shell.exec at all (read/grep are
/// native tools here; the opencode config's shell grant is an
/// OpenCode-tool-shape artifact). "Cannot write code, cannot push" is
/// the absence of those operations plus explicit deny rules.
fn auditor_spec() -> PersonaSpec {
    PersonaSpec {
        name: "auditor",
        ring: 3,
        default_ttl: Duration::from_secs(4 * 3600),
        capability: cap(
            &[],
            &[
                "read",
                "search",
                "list",
                "gh.issue.read",
                "gh.issue.comment",
            ],
            &[
                "file_read",
                "file_tree",
                "file_grep",
                "gh_api_read",
                "issue_comment",
            ],
        ),
        tool_rules: deny_rules(&["shell_*", "git_*", "file_write*", "file_edit*"]),
        shell_policy: None, // no shell.exec, nothing to police
    }
}

/// RESEARCHER — personas.md "evidence-graded investigation": tools
/// read, shell (read-only), web, sqlite (SELECT only). The read-only
/// and SELECT-only qualifiers are standing law carried in the spec
/// docs (command globs cannot express "SELECT only" without inventing
/// rules); the destructive-git denies apply via the org-wide git
/// discipline.
fn researcher_spec() -> PersonaSpec {
    PersonaSpec {
        name: "researcher",
        ring: 3,
        default_ttl: Duration::from_secs(4 * 3600),
        capability: cap(
            &[],
            &[
                "read",
                "search",
                "list",
                "shell.exec",
                "web.fetch",
                "sqlite.query",
            ],
            // `exec_run`: see the engineer spec — navra's shell tool.
            &[
                "file_read",
                "file_tree",
                "file_grep",
                "webfetch",
                "sqlite",
                "exec_run",
            ],
        ),
        tool_rules: deny_rules(&["file_write*", "file_edit*"]),
        shell_policy: Some(destructive_git_shell_policy()),
    }
}

/// WRITER — personas.md "docs and site work": tools file edits, zola
/// (light builds), git, gh. Destructive-git denies apply via the
/// org-wide git discipline (every persona that holds git).
fn writer_spec() -> PersonaSpec {
    PersonaSpec {
        name: "writer",
        ring: 2,
        default_ttl: Duration::from_secs(4 * 3600),
        capability: cap(
            &[],
            &[
                "read",
                "write",
                "search",
                "list",
                "shell.exec",
                "git.commit",
                "git.push",
                "gh.issue.comment",
                "gh.issue.read",
            ],
            // `exec_run`: see the engineer spec — navra's shell tool.
            &["file_*", "git_*", "gh_*", "exec_run"],
        ),
        tool_rules: Vec::new(),
        shell_policy: Some(destructive_git_shell_policy()),
    }
}

/// DESIGNER — personas.md "visual assets": image generation + file
/// writes to the site's static dirs. The paid image tier is an owner
/// gate (spending): NO credential label is ever granted, so no
/// delegation can mint one — the omission IS the gate.
fn designer_spec() -> PersonaSpec {
    PersonaSpec {
        name: "designer",
        ring: 3,
        default_ttl: Duration::from_secs(2 * 3600),
        capability: cap(
            &[],
            &["read", "write", "image.generate"],
            &["generate_image", "file_*"],
        ),
        tool_rules: deny_rules(&["shell_*", "git_*", "gh_*"]),
        shell_policy: None, // no shell.exec
    }
}

/// The six personas, built once.
fn registry() -> &'static [PersonaSpec] {
    static REGISTRY: std::sync::OnceLock<Vec<PersonaSpec>> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| {
        vec![
            orchestrator_spec(),
            engineer_spec(),
            auditor_spec(),
            researcher_spec(),
            writer_spec(),
            designer_spec(),
        ]
    })
}

/// Look up a persona by name.
pub fn persona(name: &str) -> Option<&'static PersonaSpec> {
    registry().iter().find(|p| p.name == name)
}

/// All six personas.
pub fn personas() -> &'static [PersonaSpec] {
    registry()
}

/// Resolve the persona whose capability envelope EXACTLY matches the
/// given resolved operations and tool globs — the reverse of
/// [`mint_persona_token`], which stamps exactly the spec's sets (a
/// delegated mint fails closed rather than narrowing, so a
/// successfully-minted persona token always carries the spec's
/// shape).
///
/// The shell seam uses this to find the caller's persona command
/// policy without extra token claims: the token's capability shape
/// IS the persona identity. Tokens minted any other way (config
/// roots, free-form `cap_delegate`) match no persona and fall to the
/// caller-provided default policy — never to none.
pub fn persona_for_capabilities(
    operations: &std::collections::HashSet<String>,
    tools: &[String],
) -> Option<&'static PersonaSpec> {
    registry().iter().find(|p| {
        let spec_ops: std::collections::HashSet<&String> = p.capability.operations.iter().collect();
        let spec_tools: std::collections::HashSet<&String> = p.capability.tools.iter().collect();
        let has_ops: std::collections::HashSet<&String> = operations.iter().collect();
        let has_tools: std::collections::HashSet<&String> = tools.iter().collect();
        spec_ops == has_ops && spec_tools == has_tools
    })
}

/// Mint a persona's capability token.
///
/// Standalone (`root` = `None`): the signer issues a fresh token with
/// the persona's capability set at the persona's ring.
///
/// Delegated (`root` = parent token): navra-auth's
/// `build_delegated_payload` intersects with the parent — operations
/// and tools must be covered by the parent's grants, the ring may only
/// widen, the expiry is capped at the parent's, paths are inherited,
/// credentials are dropped. An insufficient parent is an error
/// (fail closed), never a silent narrowing.
pub fn mint_persona_token(
    spec: &PersonaSpec,
    signer: &dyn CapSigner,
    subject_did: &str,
    ttl: Duration,
    root: Option<&CapabilityPayload>,
) -> Result<CapabilityPayload, CapabilityError> {
    let ttl_secs = ttl.as_secs().max(1);
    match root {
        None => Ok(build_payload(
            signer.did(),
            subject_did,
            spec.capability.clone(),
            spec.ring,
            ttl_secs,
        )),
        Some(parent) => build_delegated_payload(
            parent,
            subject_did,
            spec.capability.operations.clone(),
            spec.capability.tools.clone(),
            spec.ring,
            ttl_secs,
        ),
    }
}

/// Validate that a minted persona token is a legal attenuation of its
/// root (thin wrapper over navra-auth's `validate_delegation`, here so
/// dispatch sites check it without importing the capability module).
pub fn validate_persona_delegation(
    root: &CapabilityPayload,
    child: &CapabilityPayload,
) -> Result<(), CapabilityError> {
    // max_depth 3: the runbook's depth limit (layers 1-3), enforced
    // where the chain meets the policy.
    validate_delegation(root, child, 3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use navra_auth::identity::Ed25519Signer;

    /// A root token sufficient for every persona (ring 0, all ops,
    /// all tools) — the harness's master identity.
    fn sufficient_root(signer: &Ed25519Signer) -> CapabilityPayload {
        build_payload(
            signer.did(),
            signer.did(),
            cap(
                &["/**"],
                &[
                    "read",
                    "write",
                    "search",
                    "list",
                    "shell.exec",
                    "ssh.exec",
                    "web.fetch",
                    "sqlite.query",
                    "image.generate",
                    "git.status",
                    "git.commit",
                    "git.push",
                    "gh.issue.create",
                    "gh.issue.comment",
                    "gh.issue.read",
                    "gh.issue.close",
                    "lease.claim",
                    "lease.touch",
                    "lease.release",
                    "agent.spawn",
                ],
                &["*"],
            ),
            0,
            12 * 3600,
        )
    }

    #[test]
    fn registry_has_all_six_personas() {
        let names: Vec<&str> = personas().iter().map(|p| p.name).collect();
        assert_eq!(
            names,
            vec![
                "orchestrator",
                "engineer",
                "auditor",
                "researcher",
                "writer",
                "designer"
            ]
        );
    }

    #[test]
    fn unknown_persona_is_none() {
        assert!(persona("nonexistent").is_none());
        assert!(persona("").is_none());
    }

    #[test]
    fn ring_ladder_is_monotonic() {
        // Root is 0; every persona ring >= 1 (delegable from root).
        // Orchestrator is the most privileged persona; auditor/
        // researcher/designer the least.
        assert_eq!(persona("orchestrator").unwrap().ring, 1);
        assert_eq!(persona("engineer").unwrap().ring, 2);
        assert_eq!(persona("writer").unwrap().ring, 2);
        for name in ["auditor", "researcher", "designer"] {
            assert_eq!(persona(name).unwrap().ring, 3, "{name}");
        }
    }

    #[test]
    fn orchestrator_envelope_covers_every_dispatchable_persona() {
        // The dispatch authority must hold what it grants: every
        // persona's ops and tools must be a subset of the
        // orchestrator's, or konro_dispatch's delegated mint fails
        // closed for that persona (found live by the dogfood wave:
        // the original set could dispatch only auditors).
        let orch = persona("orchestrator").unwrap();
        let orch_ops: std::collections::HashSet<&String> =
            orch.capability.operations.iter().collect();
        for spec in personas() {
            for op in &spec.capability.operations {
                assert!(
                    orch_ops.contains(op),
                    "orchestrator must cover {op} to dispatch {}",
                    spec.name
                );
            }
            for tool in &spec.capability.tools {
                assert!(
                    orch.capability.tools.iter().any(|t| t == tool || t == "*"),
                    "orchestrator must cover tool {tool} to dispatch {}",
                    spec.name
                );
            }
        }
    }

    #[test]
    fn shell_holders_grant_the_exec_run_tool() {
        // navra's shell tool IS exec_run (the OpenShell seam); the
        // shell.exec op without a matching tool glob was a grant with
        // no callable path (found at gateway wiring, konro #1 step 2).
        for name in ["engineer", "researcher", "writer"] {
            let spec = persona(name).unwrap();
            assert!(
                spec.capability.tools.iter().any(|t| t == "exec_run"),
                "{name} must grant exec_run"
            );
        }
        // Orchestrator holds the wildcard; auditor/designer hold no
        // shell at all (by construction, not by glob).
        assert!(
            persona("orchestrator")
                .unwrap()
                .capability
                .tools
                .contains(&"*".to_string())
        );
        for name in ["auditor", "designer"] {
            let spec = persona(name).unwrap();
            assert!(!spec.capability.tools.iter().any(|t| t == "exec_run"));
            assert!(
                !spec
                    .capability
                    .operations
                    .iter()
                    .any(|op| op == "shell.exec"),
                "{name} must not hold the shell.exec op"
            );
        }
    }

    #[test]
    fn persona_for_capabilities_matches_minted_shape() {
        // A konro-minted persona token resolves back to its persona:
        // mint_persona_token stamps exactly the spec's sets, so the
        // reverse lookup is exact-set equality.
        let signer = Ed25519Signer::generate();
        for spec in personas() {
            let payload =
                mint_persona_token(spec, &signer, "did:key:zChild", spec.default_ttl, None)
                    .expect("standalone mint");
            let ops: std::collections::HashSet<String> =
                payload.cap.operations.iter().cloned().collect();
            let found = persona_for_capabilities(&ops, &payload.cap.tools);
            assert_eq!(
                found.map(|p| p.name),
                Some(spec.name),
                "minted {} must resolve back to itself",
                spec.name
            );
        }
    }

    #[test]
    fn persona_for_capabilities_rejects_foreign_shapes() {
        // A superset root (the harness's master identity) is NOT a
        // persona; free-form tokens match nothing. The root carries
        // one op no persona has, so its shape is foreign to the
        // registry (a root built with EXACTLY the orchestrator union
        // would rightly match the orchestrator — shape IS identity).
        let signer = Ed25519Signer::generate();
        let mut root = sufficient_root(&signer);
        root.cap.operations.push("admin.override".to_string());
        let ops: std::collections::HashSet<String> = root.cap.operations.iter().cloned().collect();
        assert_eq!(
            persona_for_capabilities(&ops, &root.cap.tools).map(|p| p.name),
            None
        );

        // A single added tool breaks the exact match.
        let spec = persona("engineer").unwrap();
        let mut tools = spec.capability.tools.clone();
        tools.push("extra_tool".to_string());
        let ops: std::collections::HashSet<String> =
            spec.capability.operations.iter().cloned().collect();
        assert_eq!(persona_for_capabilities(&ops, &tools).map(|p| p.name), None);
    }

    #[test]
    fn ttl_defaults_within_lease_law() {
        assert_eq!(
            persona("orchestrator").unwrap().default_ttl,
            Duration::from_secs(12 * 3600),
            "the runbook's lease ceiling"
        );
        for name in ["engineer", "auditor", "researcher", "writer", "designer"] {
            let ttl = persona(name).unwrap().default_ttl;
            assert!(
                ttl <= Duration::from_secs(8 * 3600),
                "{name} within a shift"
            );
        }
    }

    #[test]
    fn check_argv_closes_the_live_bypass_battery() {
        // The dogfood wave's live battery (audit F1): every one of
        // these passed the joined-string-only check through the
        // running gateway. check_argv must deny them all.
        let policy = persona("engineer").unwrap().shell_policy.as_ref().unwrap();
        let argv = |v: &[&str]| -> Vec<String> { v.iter().map(|s| s.to_string()).collect() };
        for bypass in [
            vec!["git", "--no-pager", "reset", "--hard"],
            vec!["bash", "-c", "git reset --hard"],
            vec!["/usr/bin/git", "reset", "--hard"],
            vec!["env", "git", "reset", "--hard"],
            vec!["GIT_PAGER=cat", "/usr/bin/git", "reset", "--hard"],
            vec!["ssh", "fishtank", "git", "reset", "--hard"],
            vec!["ssh", "-t", "fishtank", "bash", "-c", "git reset --hard"],
            vec!["sh", "-c", "git push --force origin main"],
            vec!["git", "--no-pager", "push", "--force", "origin", "main"],
        ] {
            assert_eq!(
                policy.check_argv(&argv(&bypass)),
                ToolPolicy::Deny,
                "bypass not denied: {bypass:?}"
            );
        }
        // Legitimate work still passes.
        for fine in [
            vec!["git", "status"],
            vec!["git", "--no-pager", "log", "-1"],
            vec!["cargo", "test", "-p", "konro-adapters"],
            vec!["ssh", "fishtank", "uptime"],
            vec!["/usr/bin/git", "status"],
        ] {
            assert_eq!(
                policy.check_argv(&argv(&fine)),
                ToolPolicy::Allow,
                "legit denied: {fine:?}"
            );
        }
    }

    #[test]
    fn engineer_shell_policy_denies_destructive_git() {
        let spec = persona("engineer").unwrap();
        let policy = spec.shell_policy.as_ref().expect("engineer has one");
        for command in [
            "git reset --hard HEAD~1",
            "git reset",
            "git restore src/main.rs",
            "git checkout -- src/lib.rs",
            "git clean -fd",
            "git push --force origin main",
            "git push -f origin",
            "git push origin main --force",
            "git push origin +main",
            // over-blocked on purpose (fail closed):
            "git push --force-with-lease origin main",
        ] {
            assert_eq!(
                policy.check_command(command),
                ToolPolicy::Deny,
                "must deny: {command}"
            );
        }
    }

    #[test]
    fn engineer_shell_policy_allows_normal_work() {
        let spec = persona("engineer").unwrap();
        let policy = spec.shell_policy.as_ref().unwrap();
        for command in [
            "git status",
            "git commit -s -m 'add the thing'",
            "git push origin konro-adapters",
            "cargo test -p konro-adapters",
            "ssh fishtank 'uptime'",
            "gh issue view 1 --repo smgglrs-ai/konro",
        ] {
            assert_eq!(
                policy.check_command(command),
                ToolPolicy::Allow,
                "must allow: {command}"
            );
        }
    }

    #[test]
    fn researcher_and_writer_inherit_destructive_git_denies() {
        for name in ["researcher", "writer"] {
            let spec = persona(name).unwrap();
            let policy = spec.shell_policy.as_ref().expect("{name} has one");
            assert_eq!(policy.check_command("git reset --hard"), ToolPolicy::Deny);
            assert_eq!(policy.check_command("grep -rn foo src/"), ToolPolicy::Allow);
        }
    }

    #[test]
    fn auditor_has_no_shell_and_denies_writes_by_construction() {
        let spec = persona("auditor").unwrap();
        assert!(
            !spec.capability.operations.iter().any(|o| o == "shell.exec"),
            "personas.md: read, grep, gh-api read, issue-commenting only"
        );
        assert!(spec.shell_policy.is_none());
        let tools = ToolPermissions::new(spec.tool_rules.clone(), ToolPolicy::Deny);
        assert_eq!(tools.check("file_write"), ToolPolicy::Deny);
        assert_eq!(tools.check("file_edit"), ToolPolicy::Deny);
        assert_eq!(tools.check("git_status"), ToolPolicy::Deny);
        assert_eq!(tools.check("shell_exec"), ToolPolicy::Deny);
        assert_eq!(
            tools.check("file_read"),
            ToolPolicy::Deny,
            "default deny: only the capability allowlist grants"
        );
    }

    #[test]
    fn auditor_cannot_gain_write_through_minting() {
        let spec = persona("auditor").unwrap();
        assert!(
            !spec.capability.operations.iter().any(|o| o == "write"),
            "write never requested, never granted"
        );
        assert!(
            !spec
                .capability
                .operations
                .iter()
                .any(|o| o.starts_with("git."))
        );
    }

    #[test]
    fn designer_paid_tier_is_never_granted() {
        let spec = persona("designer").unwrap();
        assert!(spec.capability.credentials.is_empty());
        let signer = Ed25519Signer::generate();
        let root = sufficient_root(&signer);
        let token = mint_persona_token(
            spec,
            &signer,
            "did:persona:designer",
            Duration::from_secs(3600),
            Some(&root),
        )
        .unwrap();
        assert!(token.cap.credentials.is_empty());
    }

    #[test]
    fn mint_engineer_from_sufficient_root_attenuates_validly() {
        let signer = Ed25519Signer::generate();
        let root = sufficient_root(&signer);
        let spec = persona("engineer").unwrap();
        let child = mint_persona_token(
            spec,
            &signer,
            "did:persona:engineer",
            Duration::from_secs(3600),
            Some(&root),
        )
        .unwrap();
        assert_eq!(child.ring, 2);
        assert_eq!(child.cap.operations.first().unwrap(), "read");
        assert!(validate_persona_delegation(&root, &child).is_ok());
    }

    #[test]
    fn mint_from_insufficient_root_fails_closed() {
        let signer = Ed25519Signer::generate();
        // Root without git.commit: engineer cannot be minted from it.
        let weak_root = build_payload(
            signer.did(),
            signer.did(),
            cap(&["/**"], &["read"], &["file_*"]),
            0,
            3600,
        );
        let spec = persona("engineer").unwrap();
        let err = mint_persona_token(
            spec,
            &signer,
            "did:persona:engineer",
            Duration::from_secs(3600),
            Some(&weak_root),
        )
        .unwrap_err();
        assert!(err.to_string().contains("escalation"));
    }

    #[test]
    fn orchestrator_cannot_be_minted_below_engineer() {
        let signer = Ed25519Signer::generate();
        let root = sufficient_root(&signer);
        let engineer = mint_persona_token(
            persona("engineer").unwrap(),
            &signer,
            "did:persona:engineer",
            Duration::from_secs(3600),
            Some(&root),
        )
        .unwrap();
        let err = mint_persona_token(
            persona("orchestrator").unwrap(),
            &signer,
            "did:persona:orchestrator",
            Duration::from_secs(3600),
            Some(&engineer),
        )
        .unwrap_err();
        assert!(err.to_string().contains("ring escalation"));
    }

    #[test]
    fn minted_child_expiry_capped_by_parent() {
        let signer = Ed25519Signer::generate();
        let root = sufficient_root(&signer); // 12h
        let child = mint_persona_token(
            persona("writer").unwrap(),
            &signer,
            "did:persona:writer",
            Duration::from_secs(99 * 3600),
            Some(&root),
        )
        .unwrap();
        assert!(child.exp <= root.exp, "child cannot outlive parent");
    }

    #[test]
    fn standalone_mint_is_self_consistent() {
        let signer = Ed25519Signer::generate();
        let spec = persona("researcher").unwrap();
        let token = mint_persona_token(
            spec,
            &signer,
            "did:persona:researcher",
            Duration::from_secs(1800),
            None,
        )
        .unwrap();
        assert_eq!(token.ring, 3);
        assert!(token.cap.operations.contains(&"web.fetch".to_string()));
        assert!(token.parent.is_none());
    }

    #[test]
    fn persona_tokens_roundtrip_through_the_wire_format() {
        use navra_auth::auth::capability::{decode_token, encode_token};
        let signer = Ed25519Signer::generate();
        let spec = persona("engineer").unwrap();
        let payload = mint_persona_token(
            spec,
            &signer,
            "did:persona:engineer",
            Duration::from_secs(3600),
            None,
        )
        .unwrap();
        let token = encode_token(&payload, &signer).unwrap();
        let decoded = decode_token(&token, &signer).unwrap();
        assert_eq!(decoded.sub, "did:persona:engineer");
        assert_eq!(decoded.ring, spec.ring);
        assert_eq!(decoded.nonce, payload.nonce);
    }

    #[test]
    fn persona_capability_sets_do_not_invent_ops() {
        // Every operation in every persona comes from the personas.md
        // tool lists or the adapters' own tool surface (lease.*,
        // gh.issue.*, agent.spawn, image.generate, web.fetch,
        // sqlite.query, ssh.exec, shell.exec, git.status/commit/push,
        // read/write/search/list). This test pins the vocabulary so a
        // new op is a conscious act.
        let known: &[&str] = &[
            "read",
            "write",
            "search",
            "list",
            "shell.exec",
            "ssh.exec",
            "web.fetch",
            "sqlite.query",
            "image.generate",
            "git.status",
            "git.commit",
            "git.push",
            "gh.issue.create",
            "gh.issue.comment",
            "gh.issue.read",
            "gh.issue.close",
            "lease.claim",
            "lease.touch",
            "lease.release",
            "agent.spawn",
        ];
        for p in personas() {
            for op in &p.capability.operations {
                assert!(
                    known.contains(&op.as_str()),
                    "{}: unknown operation {op} — extend the vocabulary deliberately",
                    p.name
                );
            }
        }
    }
}
