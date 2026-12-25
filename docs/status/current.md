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
gate); the ShellPolicy live proofs (engineer token: `git reset
--hard`/`git push --force` blocked by policy, `git status` passed the
gate to sandbox resolution); two AUDITOR agents recorded their
adversarial-audit reports on konro #1 via `issue_comment`.

**Wave-found fixes on the branch:** the pre-existing `cap_delegate`
act_chain/sandbox reset (depth limit + sandbox attenuation silently
reset per hop); the orchestrator envelope gap (ops union requirement
— dispatch failed closed for every persona except auditor);
`exec_run` joining the shell-holders' tool globs; pre-existing
`--tests`-pass clippy rot.

**Gates:** konro-adapters 71 unit + 3 interop; navra-server 533 bin
unit; openshell_integration 7; clippy `-D warnings` clean (both
crates, `--bins` and `--tests`), all on fishtank per AGENTS.md rule 0.

**Step-3 notes (recorded, not started):** the persona specs'
`file_tree`/`file_grep` names vs navra-agent's `file_search`/
`file_find` (align when the agent crate moves); the harness
friction log (gateway startup posture, layered-gate config
interactions, PII-filter output mangling) on konro #1.
