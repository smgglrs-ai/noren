# noren status

## 2026-12-25 — konro #1 step 2: the dogfood wave (wiring + wave)

Branch `konro-step2-wiring`, PR #7. The konro-adapters (step 1, main @
79f8e044) wired as gateway tools; ONE REAL ORG WAVE run through the
harness as the proof. Full record: konro #1 (milestone 8075292005 +
the wave roll-up comment); friction log with dispositions lives there
too.

**Wired:** the `konro` module behind navra's `Module` trait
(`lease_claim/lease_touch/lease_release/lease_status`,
`gh_api_read`/`issue_comment`, `konro_dispatch` — persona-gated
dispatch, six fail-closed axes); `ShellPolicy` in the `exec_run` seam
(`ShellGate`: persona-by-capability-shape, org-wide default for
foreign shapes); `[modules.konro]` config + docs.

**Wave (the proof), all live through the gateway:** persona tokens
minted via `konro_dispatch` (auditors) and the offline mint
(orchestrator/engineer); the lease byte-compat proof (gateway
`lease_claim` on the real lab state dir, read back identically by the
`lab` script); the negative gates (an auditor token denied
`exec_run`/`lease_claim`/`konro_dispatch` at the capability glob
gate); the ShellPolicy live proofs (engineer token: the destructive
battery blocked by policy — including the audit-found argv bypasses,
closed with `check_argv` and re-proven live — `git status`/`ssh
uptime` passed the gate to sandbox resolution); two AUDITOR agents
recorded their adversarial-audit reports on konro #1 via
`issue_comment` (byte-clean, verified).

**Wave-audit fixes on the branch:** the argv bypass battery closed
(ShellPolicy::check_argv); the injection filter's unanchored AIM
pattern word-bounded (it corrupted every "claim/claimed" in tool
results — konro #1 audit F3); exec_shell_policy made default-only as
its docs promised; the lease TTL description made honest; the
pre-existing `cap_delegate` act_chain/sandbox reset; the orchestrator
envelope gap (ops union requirement); `exec_run` joining the
shell-holders' tool globs; pre-existing `--tests`-pass clippy rot.

**Gates (fishtank, AGENTS.md rule 0):** konro-adapters 72 unit + 3
interop; navra-server 534 bin unit; navra-safety 326;
openshell_integration 7; clippy `-D warnings` clean on
konro-adapters, navra-safety, and navra-server (both `--bins` and
`--tests` passes).

**Tracked debt from the audits (konro #1 roll-up has the full
dispositions):** capability-token paths/operations axes unenforced at
the tool seam (A1-F1 — the tool globs are the whole call-time
surface); persona registry unversioned (A1-F2); aud/obo dropped at
reconstruction hops (A1-F3/F4); parent-link nonce fabricated, chains
unverifiable end-to-end (A1-F5); PersonaSpec.tool_rules never
enforced (A1-F6); shape-forgery at the shell seam (A1-F10/A2-F2);
lease release without holder check on the real state dir (A2-F5,
byte-compat contract); org-law deny gaps (A2-F7 — personas.md
revision).

**Step-3 notes (recorded, not started):** the persona specs'
`file_tree`/`file_grep` names vs navra-agent's `file_search`/
`file_find` (align when the agent crate moves); the harness
friction log (gateway startup posture, layered-gate config
interactions, token file-transport discipline) on konro #1.
