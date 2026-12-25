# EPIC K — konro #1: the agent-runtime adapters — DESIGN

Owner-sanctioned per the graduation sequence (konro README, step 1). Written
AFTER reading the code; every interface below is grounded in a file. Posted
before implementation, per the mandate.

## 0. Reading verification — where the code confirms and corrects the issue

The issue says "navra has the MECHANISMS, the org has the SPEC." Reading the
178k LOC confirms the mechanisms, with three corrections the design absorbs:

1. **SandboxClaim lives in `navra-server/src/agent_spawn.rs`, not navra-agent.**
   It is a k8s warm-pool adoption primitive (`extensions.agents.x-k8s.io/v1beta1`,
   `kind: SandboxClaim`, `spec.warmPoolRef`) applied via `kubectl apply -f -`
   (`agent_spawn.rs:1088-1102`), with release = `kubectl delete` ignoring
   missing resources. It has **no TTL of its own** — the 24h TTL in the issue
   belongs to the pool *bootstrap token* (an Ed25519 capability token with no
   operations/tools, re-applied per claim so it rolls forward). So the unified
   lease interface must treat TTL as **provider-carried metadata**: explicit
   `expires` fields in the file-lock backend; annotation-carried lease
   metadata in the SandboxClaim backend.
2. **The "SQLite bus" is `navra-memory`'s `AuditLog` — which is on the CUT
   list** (noren #3 manifest: cut ~34k incl. memory, rag, cognitive,
   model-runtime…). The board-as-bus therefore must NOT be layered on
   AuditLog. The gh-issues backend is self-contained; navra's internal
   audit sink stays what it is. The adapters depend only on the keep list.
3. **navra-agent already has persona machinery** (`resolve.rs`) — but it
   resolves MCP prompts via `navra-cognitive` (also CUT list). The
   personas-as-capability-sets adapter encodes `runbook/personas.md`
   directly against `navra-auth`'s `CapabilitySet` and does not touch
   navra-agent's persona path.

Confirmed as the issue describes: navra-auth capability tokens
(`navra-auth/src/auth/capability.rs` — `CapabilitySet { paths, operations,
tools, credentials }`, ring levels, TTL, delegation attenuation,
deny-wins `ToolPermissions` in `permissions/tool_rules.rs`), the tool loop as
the seam (`navra-agent/src/tool_loop/mod.rs::run_tool_loop`), hibernation
(`navra-agent/src/hibernate.rs`), and the operation/tool naming conventions
(module-namespaced operation strings like `"read"`, `"git.commit"`;
module-prefixed tool names like `file_read`, `team_bb_publish` — CLAUDE.md
"Conventions").

## 1. Where the code lands and what it is

**One new leaf crate: `konro-adapters`, a workspace member of noren.**

- **Why inside noren**: the README's step 1 — "Built inside noren's workspace
  where the 178k LOC of context lives."
- **Why the `konro-` prefix in a `navra-*` workspace**: step 3 moves "agent +
  flow + adapters" to the konro repo. A konro-prefixed crate moves unchanged
  (no rename churn); the name is the graduation boundary, made explicit.
- **Dependency posture (the FREEZE/CUT robustness argument, see §6)**:
  `navra-auth` (keep list, and the permanent security core konro will depend
  on after graduation), `navra-protocol` (keep list), and external crates
  already in the workspace (`serde`, `serde_json`, `thiserror`, `tokio`,
  `async-trait`, `glob`; dev: `tempfile`). **No dependency on navra-flow,
  navra-agent, navra-memory, navra-cognitive, or navra-server.** navra-auth
  is consumed with `default-features = false` (the desktop keyring/zbus
  features are irrelevant to the adapters; drop them unless the build says
  otherwise).
- Branch: `konro-adapters` in the noren repo. Design doc committed as
  `konro-adapters/DESIGN.md` so it graduates with the code; this issue
  comment links the commit.

## 2. Adapter A — the lease provider

### The interface

```rust
pub struct ClaimRequest {
    pub resource: String,      // "fishtank-gpu" | "repo-noren" | "<pool-name>"
    pub ttl: Duration,         // ceiling 12h per the runbook
    pub note: String,          // what's running; carries contact info
    pub holder: String,        // identity doing the claiming
    pub force: bool,           // reclaim: expired OR same holder
}

pub struct LeaseRecord {
    pub resource: String,
    pub holder: String,
    pub contact: Option<String>,
    pub note: String,
    pub claimed_at: u64,       // unix secs
    pub expires_at: u64,       // unix secs; 0 = no expiry recorded
}

#[async_trait::async_trait]
pub trait LeaseProvider: Send + Sync {
    async fn claim(&self, req: &ClaimRequest) -> Result<LeaseRecord, LeaseError>;
    async fn touch(&self, resource: &str, refresh: Duration) -> Result<LeaseRecord, LeaseError>;
    async fn release(&self, resource: &str, holder: &str) -> Result<(), LeaseError>;
    async fn get(&self, resource: &str) -> Result<Option<LeaseRecord>, LeaseError>;
    async fn status(&self) -> Result<Vec<LeaseRecord>, LeaseError>;
}
```

Release is **idempotent** (releasing a free resource is `Ok(())`) — the lab
script's `release` also exits 0 on "no claim". An unheld resource is the
goal state of release; erroring on it would make cleanup loops fragile.

### Error taxonomy (fail-closed, coordination-carried)

```rust
pub enum LeaseError {
    /// Live claim held by someone else; carries the holder info so the
    /// caller can coordinate (the protocol: never stack, coordinate).
    Held { resource, holder, note, expires_at },
    UnknownResource(String),           // not in the provider's resource set
    NoClaim(String),                   // touch on a free resource
    NotHolder { resource, holder },    // touch/release someone else's live claim
    Backend(String),                   // command/exec/parse failure
    Corrupted { resource, detail },    // lock dir missing required fields
}
```

`Held` is a first-class variant, not a string error: the runbook's rule is
"coordinate with the holder", so the error carries the holder's note and
expiry — a caller can surface exactly what `lab status` would.

### Backend 1: `LabFileLock` — the file-lock lab backend

A **native Rust implementation of the lab protocol, byte-compatible with
`lab/lab`** (the bash script is the external ground truth; the state format
is the contract):

- Locks are directories `state/<resource>.lock/` created atomically
  (`std::fs::create_dir` — fails if exists, exactly like the script's
  `mkdir "$lp"`).
- Fields, one file each: `holder`, `contact`, `note`, `claimed_at`,
  `expires` (unix secs). Missing `expires` = expired/reclaimable.
- `--force` semantics exactly: reclaim iff expired OR same holder; otherwise
  `Held`.
- `touch` resets `expires = now + refresh` (the script hardcodes 12h; the
  trait takes `refresh` so konro can enforce ≤12h itself).
- Resource validation: the five physical resources + any `repo-*` (same
  case-based validation as `check_resource`).
- Interop tests run **the real script** (copied into a temp dir — the script
  derives its state dir from its own location) and verify the Rust backend
  reads its claims, and vice versa. Both directions; no self-written oracle.

Default state dir: `~/Code/github.com/smgglrs-ai/lab/state` (constructor
takes any path; tests use temp dirs).

### Backend 2: `SandboxClaim` — the k8s backend

Mirrors `agent_spawn.rs`'s idiom (kubectl via `tokio::process::Command`,
manifest builders as pure functions):

- `claim` = `kubectl apply` a `SandboxClaim` manifest whose `metadata`
  carries the lease as annotations (`konro.smgglrs.ai/holder`, `/note`,
  `/claimed-at`, `/expires` — TTL is provider-carried, per §0.1), then read
  back `.status.sandbox.name` briefly (adoption), mirroring
  `claim_warm_sandbox`'s apply→wait→report shape.
- `release` = `kubectl delete sandboxclaim <name>` with
  `--ignore-not-found=true` (idempotent, like `delete_sandbox_claim`).
- `touch` = re-apply with refreshed annotations (the roll-forward the
  bootstrap-token re-apply performs in agent_spawn).
- `status` = `kubectl get sandboxclaims -o json`, parsed into `LeaseRecord`s
  from annotations.
- The process spawn sits behind a `Kubectl` trait (one async `run(argv,
  stdin) -> {status, stdout, stderr}`); the production impl shells out; tests
  use a scripted fake. Manifest builders are pure and tested directly
  (`sandbox_claim_manifest_structure` is the existing idiom in
  `agent_spawn.rs:2726`).

### Relation to delegated Ed25519 TTL tokens

The issue's lease protocol = claim + token. This adapter mechanizes the
**claim**; the **token** is navra-auth's delegated capability token (Adapter
C mints them per persona). The composition is the dogfood pattern from
`agent_spawn`: a claim grants the resource; the token bounds what the
claimant may do; both carry TTLs and both roll forward on refresh.

## 3. Adapter B — the gh-issues board backend

The board (GitHub issues on `smgglrs-ai/*`, org project 2) as the
inter-agent bus. The `gh` CLI is the transport (the same surface the
personas' tool grants name).

```rust
pub struct IssueRef { pub repo: String, pub number: u64 }
pub struct BoardIssue {
    pub number: u64, pub title: String, pub body: String,
    pub state: IssueState, pub labels: Vec<String>, pub url: String,
    pub comments: Vec<BoardComment>,   // filled on get_issue
}

#[async_trait::async_trait]
pub trait Board: Send + Sync {
    async fn create_issue(&self, repo: &str, req: &NewIssue) -> Result<IssueRef, BoardError>;
    async fn comment(&self, issue: &IssueRef, body: &str) -> Result<(), BoardError>;
    async fn get_issue(&self, issue: &IssueRef) -> Result<BoardIssue, BoardError>;
    async fn list_open(&self, repo: &str) -> Result<Vec<BoardIssue>, BoardError>;
    async fn close(&self, issue: &IssueRef) -> Result<(), BoardError>;
}
```

Plus one pure function the wave planner needs — dependency edges without a
new source of truth:

```rust
/// Parse `Depends on #N` / `depends-on: #N` markers from an issue body.
pub fn dependency_edges(body: &str) -> Vec<u64>;
```

Edges live in issue prose (how the org board already works — e.g. noren
plan items' `depends_on`), not in a side table; the parser is tested against
the real issue texts (konro #1, noren #3 bodies as fixtures).

`GhBoard` implements `Board` by shelling out to `gh` with `--json` output:
`gh issue create/view/list/close`, `gh issue comment`. Spawn sits behind a
`Gh` trait (async `run(argv) -> {status, stdout, stderr}`) — the same
executor-seam pattern as `Kubectl`. **Tests never touch live GitHub**: the
fake returns recorded `gh --json` fixtures; parsing is tested against
captured real payloads. Live-path tests exist but are `#[ignore]`-gated
(manual `cargo test -- --ignored` with a token) — a live call in the default
battery would make CI depend on network + credentials (vacuous-pass risk in
reverse: an unrun gate).

Relation to navra's existing buses: `agent_task_api` (task delivery),
flow `Blackboard` (IFC-labeled KV), `AuditLog` (SQLite) remain navra's
internal machinery. The gh board is the *durable, cross-session* bus —
issues with numbers, the record children write to directly. A bridge (board
comment → AuditLog sink) is step-2 dogfood scope, not this adapter.

## 4. Adapter C — personas as capability sets

`runbook/personas.md` is the spec; each persona becomes a `PersonaSpec`
that produces navra-auth primitives. **The sets are extracted from
personas.md (tool lists + standing law), translated into navra's operation/
tool taxonomy (CLAUDE.md conventions). No invented grants.**

```rust
pub struct PersonaSpec {
    pub name: &'static str,             // "engineer", ...
    pub ring: u8,                       // navra ring ladder (see table)
    pub default_ttl: Duration,
    pub capability: navra_auth::auth::capability::CapabilitySet,
    pub tool_rules: Vec<navra_auth::permissions::ToolRule>,  // deny-wins
    pub shell_rules: Vec<navra_auth::permissions::ToolRule>, // command-string policy
}

pub fn persona(name: &str) -> Option<PersonaSpec>;
pub fn mint_persona_token(spec: &PersonaSpec, signer: &dyn CapSigner,
                          subject_did: &str, ttl: Duration) -> Result<CapabilityPayload, CapabilityError>;
```

`shell_rules` is the one new policy shape: `ToolRule`s (navra-auth's own
type — `ToolPolicy::Allow/Deny/Approve`, deny-wins) matched against the
**shell command string** rather than the tool name. The personas' deny rules
("denied by permission, not by request") are command-level —
`git reset*` etc. — and navra-auth's `ToolPermissions` only matches tool
names, so the harness's shell seam evaluates `shell_rules` before exec.
The check logic lives here and is tested now; wiring it into the gateway's
shell tool path is step-2 scope (recorded, not silently skipped).

### The mapping table (source: personas.md, lines cited in code comments)

| Persona | Ring | Ops | Tools | Shell denies |
|---|---|---|---|---|
| ORCHESTRATOR | 1 | read, write, search, list, shell.exec, git.commit, git.push, gh.issue.create/comment/read/close, lease.claim/touch/release, agent.spawn | `*` | — (holds the law itself) |
| ENGINEER | 2 | read, write, search, list, shell.exec, ssh.exec, git.status/commit/push, gh.issue.comment/read | `git_*`, `shell_*`, `ssh_*`, `gh_*`, `file_*` | `git reset*`, `git restore*`, `git checkout --*`, `git clean*`, `git push --force*`, `git push -f*`, `git push * --force*` |
| AUDITOR | 3 | read, search, list, gh.issue.read, gh.issue.comment | `file_read`, `file_tree`, `file_grep`, `gh_api_read`, `issue_comment` | n/a — **no shell.exec at all** (read/grep are native tools) |
| RESEARCHER | 3 | read, search, list, shell.exec, web.fetch, sqlite.query | `file_*`, `webfetch`, `sqlite` | destructive-git denies (org AGENTS.md §4 applies org-wide) |
| WRITER | 2 | read, write, search, list, shell.exec, git.commit, git.push, gh.issue.comment/read | `file_*`, `git_*`, `gh_*` | destructive-git denies (org AGENTS.md §4 applies org-wide) |
| DESIGNER | 3 | read, write, image.generate | `generate_image`, `file_*` | n/a |

Notes on the translations (each also a code comment):
- **AUDITOR gets no `shell.exec`**: personas.md says "read, grep, gh-api
  read, ISSUE-COMMENTING ONLY". The opencode-config shell grant is an
  OpenCode-tool-shape artifact (read/grep ARE shell tools there); navra has
  native `file_grep`/`file_tree`, so the stricter text wins. "Cannot write
  code, cannot push — safety by permissions" = the capability set simply
  lacks write/git ops, and default tool policy is Deny for anything not
  listed.
- **ENGINEER's destructive-git denies** come verbatim from personas.md
  ("NO destructive git (reset/restore/checkout-clean/force) — denied by
  permission") + the opencode config's deny patterns
  (`git reset*`, `git checkout --*`, `git push --force*`); `git restore*`,
  `git clean*`, `git push -f*` are the same law closing the obvious gaps
  (restore is reset's alias; clean is checkout-clean's sibling).
- **RESEARCHER/WRITER inherit the destructive-git denies** from the org-wide
  git discipline (org AGENTS.md "Never force push, rewrite history, or run
  destructive git commands"), not from their persona text — marked as such.
- **RESEARCHER's "shell (read-only)" and "sqlite (SELECT only)"** are
  standing law (model-discipline + audit), not command-glob-enforceable
  without inventing rules — the spec carries them as documentation on the
  spec, and step-2 dogfood can tighten them with tool-side policy.
- **DESIGNER's paid tier is an owner gate** (spending): no credential label
  for the paid image tier appears in any persona's `credentials` — the
  label simply is never granted, so delegation can't mint it.
- **Ring ladder**: root/master = 0; orchestrator 1 (dispatch authority);
  engineer/writer 2 (mutation); auditor/researcher/designer 3 (bounded
  read/analysis). Rings only widen on delegation (navra-auth enforces this).
- **TTL defaults**: orchestrator 12h (the runbook's lease ceiling); task
  personas 4h (a dispatch default, NOT from personas.md — marked as a
  konro choice; mandates may shorten).
- **Paths**: persona specs leave `paths` empty; `mint_persona_token`
  inherits the root token's paths at mint time (exactly
  `build_delegated_payload`'s inheritance), so delegation stays a subset.

Enforcement tests (all offline): persona registry completeness; engineer
token validates as attenuation of a sufficient root; auditor token with a
requested `write` fails mint; auditor spec carries no shell.exec;
`shell_rules` deny `git reset --hard` / `git push --force origin main` and
allow `git status` / `git commit -s -m x`; deny-wins precedence; designer
credentials empty; ring ladder monotonicity.

## 5. The flow caution — what is mechanized, what stays judgment

The issue's caution, made concrete:

- **Mechanized (these adapters)**: lease claim/touch/release before and
  during dispatch; board writes as results land; persona tokens minted at
  dispatch, enforced at the tool seam; the mandate envelope as data. All of
  it is *callable from* a judgment session.
- **Stays judgment (layers 1–3)**: the model sessions themselves — wave
  planning, integration, verdicts. **navra-flow's DAG executor is NOT the
  orchestrator.** It remains what it is: a deterministic engine for layer-4
  scripting. The runbook's wave loop is driven by a session calling `Board`
  + `LeaseProvider` + persona mint; forcing it into flow's DAG would make
  judgment steps into graph nodes — the exact mistake the caution names.
- **The seam is the tool loop** (`run_tool_loop`): the adapters are tools
  the loop can call (`lease.claim`, `board.comment`, …) gated by the
  capability token the session holds. Gateway-side tool wiring is step-2
  dogfood; the traits here are shaped so that wiring is thin.

## 6. FREEZE/CUT robustness (noren #3)

The pending owner decision — FREEZE navra-flow (recommended) vs CUT
flow+agent — does not touch this design:

- **Dependencies**: konro-adapters depends on neither flow nor agent nor
  any cut-list crate. Under FREEZE the adapters sit beside a frozen flow;
  under CUT they are unaffected. The crate compiles to the same bytes
  either way (no cfg on those crates at all).
- **Graduation (step 3) regardless**: "agent + flow + adapters graduate
  here." Under FREEZE, flow graduates too (frozen-but-kept, used for
  layer-4 deterministic scripts inside konro). Under CUT, the adapters
  graduate alone and konro's layer-4 needs are met by plain scripts (what
  the runbook already prescribes — "deterministic, resumable, cheap").
  Either way konro then depends on noren for exactly one thing: navra-auth
  (the security core noren keeps). The git-dependency direction is the
  intended end-state, not a compromise.
- **The board stays GitHub issues** in both worlds — deliberately not the
  SQLite bus, so the bus survives the cut that removes its current home.

## 7. Test plan and battery

Per adapter, all offline (no network, no cluster, no live GitHub):

- **Lease / LabFileLock**: temp-dir unit tests for claim/refuse/force/
  touch/release/expiry/no-field-means-expired; **interop with the real
  script** both directions (script claims → Rust reads; Rust claims →
  script `status` reports). The script is the oracle; no self-written
  reference.
- **Lease / SandboxClaim**: pure manifest-builder tests (the
  `sandbox_claim_manifest_structure` idiom); fake-`Kubectl` scripted runs
  for claim→adopt→release→idempotent-delete; annotation round-trip;
  error taxonomy on kubectl failure.
- **Board**: fake-`Gh` fixtures for all five ops; `gh --json` parsing
  against captured real payloads; `dependency_edges` against real issue
  bodies; `#[ignore]`-gated live smoke.
- **Personas**: the enforcement suite in §4.
- **Battery**: `cargo test -p konro-adapters` and
  `cargo clippy -p konro-adapters -- -D warnings` on the designated build
  machine (fishtank, per noren AGENTS.md §0 — no heavy builds on the
  laptop). No existing crate is modified, so no existing test can regress;
  the workspace membership is additive. DESIGN.md + crate docs land with
  the code (CLAUDE.md: docs in the same commit; crate table updated).
  Kani/Verus: untouched — these are Tier-2 wiring/plumbing adapters per
  the org's risk tiering; if the owner wants proofs on the lease protocol
  later, the pure core (attenuation, expiry, glob coverage) is already
  separated for it.

## 8. Landing sequence

1. This doc lands as a konro #1 comment + `konro-adapters/DESIGN.md`.
2. Lease adapter (trait + lab backend + interop tests) — commit, push,
   milestone comment.
3. SandboxClaim backend (manifests + fake-kubectl tests) — same.
4. Board backend + fixtures — same.
5. Personas + enforcement tests — same.
6. Final battery on fishtank, roll-up comment here, leases released.

## 9. Refinements after posting (implementation deltas, recorded)

The doc above is the posted version (konro #1 comment 8036983806).
Implementation refined these points after closer reading — each is a
fidelity improvement, not a scope change:

- **No `NotHolder` lease error variant.** The lab script's `touch` and
  `release` are unguarded (no holder check — release removes regardless
  of caller); no backend in this crate can emit `NotHolder`. The trait's
  `release` still carries `holder` for providers that attribute
  releases. The lab backend matches the script exactly
  (`release_does_not_check_holder` test).
- **`LeaseRecord` gained `expired: bool`** (computed at read, mirroring
  the script's status EXPIRED marking — expiry stays the caller's
  judgment) **and `acquired: Option<String>`** (the adopted Sandbox
  name for the SandboxClaim backend; `None` for lab locks).
- **SandboxClaim `claim` does one read-back, not a polling loop.** The
  lease IS the applied claim; adoption is k8s-async and surfaces in
  `acquired` when already assigned. `agent_spawn`'s wait-loop exists
  because IT needs the sandbox immediately; a lease does not.
- **`Board::list_open` sends `--limit 1000`** (gh's own default is 30 —
  far under the exhaustive-enumeration rule).
- **The dependency-edge grammar is declared here** (inline + list
  forms) as the board's edge convention, tested as such.
- **The lab script is vendored as a pinned oracle**
  (`tests/fixtures/lab_script`, byte-identical copy verified at
  vendoring time, 2026-12-24). CI has no access to
  `~/Code/github.com/smgglrs-ai/lab/lab`, so the oracle is pinned, like
  CI's pinned model revision; interop tests run the vendored script
  itself. Re-vendor deliberately when the lab script changes.
- **navra-auth is consumed with `default-features = false`** (as
  navra-agent does): the desktop keyring/zbus features are irrelevant
  to the adapters.
- **Live board tests are read-only** (`tests/gh_live.rs`, `#[ignore]`
  gated). No test ever writes to the org board; the first real writes
  are the dogfood wave itself.
- **Persona shell policy**: navra-auth's `ToolPermissions` matches any
  string with deny-wins semantics, so `ShellPolicy` reuses
  `ToolRule`/`ToolPolicy` unchanged, matched against the command
  string. `git push --force-with-lease` is over-blocked (fail-closed
  direction, documented).
- **`ShellPolicy::check_argv`** (wave A, audit F1): the exec seam
  passes an argv vector, and a joined-string-only check is
  bypassable by argv games — the dogfood wave's live battery
  (`git --no-pager reset --hard`, `bash -c …`, `/usr/bin/git …`,
  `env git …`, `ssh host git reset --hard`) all passed the
  joined-string gate. check_argv hardens it: wrapper interpreters
  (bash/sh/env/…) denied at the program position, absolute paths
  normalized to their basename, git global options skipped to the
  subcommand, ssh remote commands checked recursively, leading
  `VAR=x` assignments stripped. The org-law deny set itself remains
  personas.md-owned: `git update-ref`, detached `git checkout`,
  `reflog expire` are NOT denied (spec gap, recorded for the
  runbook).
- **The orchestrator envelope is the union of the six personas'
  grants** (wave A, found live): the dispatcher must hold what it
  grants — the original 13-op set failed closed on every persona but
  auditor at `konro_dispatch`'s delegated mint. git.commit/push were
  already in the design table; ssh.exec/web.fetch/sqlite.query/
  image.generate follow from the dispatch-authority requirement.
  Invariant test: every persona's ops/tools ⊆ the orchestrator's.
- **`exec_run` joins the shell-holders' tool globs** (gateway wiring,
  konro #1 step 2, 2026-12-25): navra's shell tool IS `exec_run` — the
  OpenShell sandbox seam in `navra-server/src/exec_tools.rs`. The
  opencode-world `shell_*` glob matched no navra tool, so the
  `shell.exec` op was granted without a callable path. Engineer,
  researcher, and writer (the shell.exec holders with tool lists) now
  grant `exec_run` alongside their globs; the op set is unchanged.
- **`persona_for_capabilities`** (added at gateway wiring): exact-set
  reverse lookup from a resolved capability shape to its persona —
  mint stamps exactly the spec's sets, so shape IS identity. The shell
  seam uses it to pick the caller's persona command policy; foreign
  shapes (config roots, free-form `cap_delegate` tokens) match nothing
  and fall to the deployment's default policy. **Known limit (audit
  A1-F10/A2-F2):** the shape is wearable — a free-form
  `cap_delegate` child minted with exactly a persona's ops+tools
  resolves as that persona (an orchestrator-shaped forgery gets no
  command gate). Binding resolution to mint provenance needs an
  `aud`/chain surface in `ResolvedCapabilities` — tracked debt for
  step 3, not silently accepted.
