# noren — status

## 2027-01-02 (C1 — the seams round) — tempura is a noren ModelBackend; the provider proxy carries enmaas/glm-5.3 (noren #3)

**S9 rung 1 landed (branch `c1-tempura-backend`): the roadmap's "one
adapter away" seam is closed.**
`noren-model/src/tempura.rs` — `TempuraBackend` implements
`ModelBackend` over a live `tempura serve` instance through the
org's shared `openai-wire` types (tempura the semantic authority,
org #4 rung A). Unlike `OpenAiBackend` (hand-built minimal bodies
for ARBITRARY OpenAI-compatible servers), the adapter speaks the
STRICT typed wire both ways: requests serialize
`ChatCompletionRequest` (unset `max_tokens`/`temperature` serialize
tempura's own defaults 256/1.0 — the authority's semantics made
explicit), responses parse `ChatCompletionResponse` failing closed
on shape divergence; `reasoning_content` maps to a Responses
`ReasoningItem`; tempura's response `id` is preserved; image inputs
fail closed (text-only); no retry (in-perimeter serving — failures
surface). Registry wiring: `runtime = "tempura"` (+ `base_url`,
`context_size`, `api_key`, `locality`) selects the adapter. Docs:
the model-server guide's tempura section + entry fields.

**The Q4 provider measurement (measured, not paper): the proxy
CARRIES the org's model matrix.** 9/10 graded legs PASS against
enmaas/glm-5.3 (`https://api.enmaas.devshift.net/v1`, wire model
`rits/zai-org/glm-5-3`): the OpenAI ChatCompletion form round-trips
(content + usage + reasoning), tools + tool history round-trip
(finish_reason `tool_calls`, args parsed), the Responses dialect
stays intact for native agents. Two fixes landed out of it: (1) the
proxy's `/v1` is now DIALECT-SYMMETRIC — ChatCompletion-form
requests get the `chat.completion` shape back (it always returned
Responses-shaped bodies, unparsable for OpenAI-dialect clients);
(2) `reasoning_content` is preserved across the generic remote
backend (the loose parse dropped it — thinking models lost their
trace; GLM-5.3 IS one). THE ONE NAMED GAP: `stream: true` answers
with a single JSON, not SSE — streaming through the proxy (SSE +
`respond_stream` plumbing) is the queued follow-up rung, not
papered over.

**The S9 exit criterion, proven live (fishtank, all loopback):** an
agent chatted through tempura with audit-blackbox entries.
Topology: `tempura serve` (qwen2.5-0.5b-instruct IQ4_XS, CPU,
`:18080`) ← `TempuraBackend` ← `noren model serve` (`:9317`) ← the
agent's client-side OpenAiBackend (`OLLAMA_HOST` pointed at the
model server) — the full model stack in the loop; the agent's tools
through `noren serve` (gateway, MCP `:8400`, isolated XDG). The
exchange: `noren run -m tempura-chat` — 25 tools discovered, the
model called `sys_status` (no-arg), consumed the result, and
summarized it; `Iterations: 1, 7843 in + 87 out` tokens THROUGH
tempura. The blackbox: `seq=1 anonymous sys_status allowed`,
`seq=2 audit_query allowed`, **hash chain VERIFIED (2 entries)**
(recomputed sha256 preimage links in the captured evidence). A
front-door smoke (`chatcmpl-bdede20e`, `prompt_tokens: 35`) pins
the typed round-trip separately.

**tempura-side follow-up queued for the tempura holder (repo-tempura
is held; not edited):** the non-streaming ChatCompletionResponse
hardcodes `created: 0` (tempura `server/src/api.rs:789`/`979`) —
cosmetic, faithfully carried by the strict adapter.

**Gates (fishtank, rule 0):** noren-model 131 + noren-model-server
61 unit tests green (the adapter's 14, the registry's 2, the
dialect's 3 among them); clippy `-D warnings` clean on the three
touched crates; the `noren` binary built at the tip; the blackbox
e2e re-pointed at a real tool (`fac01f4d` — `file_tree` does not
exist in the current tree; the old assert passed vacuously on the
unknown-tool isError body) and green serialized. Evidence captured
under `/tmp/opencode/c1/evidence/` (agent run, blackbox rows, smoke
JSON, tool list, logs).

**Landed on origin main (`1b08cab6..fac01f4d`, branch
`c1-tempura-backend` merged `65d7b29f`):** the pre-push gate
claimed fishtank-cpu itself (the holder's lease had lapsed) and ran
workspace clippy at the exact pushed sha — completion-verified,
green. CI at the tip: Check / Build(release) / Kani-drift / Deploy
Docs GREEN; cargo-deny red on the standing zbus advisory
(RUSTSEC-2026-0752, noren #9's scope — the pre-round tip
`1b08cab6` carried the same red; this round's diff touches no
manifest); Container/Trivy red as on the 2026-12-31 tips
(pre-existing).

**Next rungs (noren #3's C1 thread):** proxy streaming (SSE +
`respond_stream` end-to-end — the enmaas gap and the
OpenCode-compat bar for full provider replacement); `embed()` over
tempura's `/v1/embeddings`; the usage-details enrichment
(reasoning_tokens/cached_tokens ride the wire but not yet the
Responses accounting); rung 2 = the IFC-gated trace access
(tempura's `/tempura/v1/traces` surfaced as a gateway tool).

## 2027-01-01 (wave-in) — the push landed; the gate's first live clippy run was a VACUOUS green, caught and closed (org #10 tool-gating round)

**The wave-in ran** (fishtank-cpu freed ~14:03 CET): gate checkout
provisioned at `~/gate-checkouts/noren` (clone of the bare repo,
pre-warmed `cargo fetch --locked`, resources verified: 116G
available, load ~3, no stray noren processes), provisioning claim
released before the push so the script's own claim + EXIT trap owned
the run — exactly one live claim, released on completion. The origin
push of `e373cc5d` + `f5f2dc11` landed (`61b603bd..f5f2dc11`). CI at
the tip: Check/Build/Kani-drift green; cargo-deny red on advisories
only — exactly `RUSTSEC-2026-0752` on zbus 5.19.2 via noren-auth →
keyring → secret-service. That red is advisory-DB drift, not a round
regression (`61b603bd..f5f2dc11` never touches `Cargo.lock`; the last
green deny run was `53048916852` on 2026-12-31) — routed to the arc
owner's dep round, not bumped here.

**But the gate's "green" that admitted the push was VACUOUS — caught
by forensics after the fact.** The remote clippy ran only ~30 seconds
(14:05:54 → 14:06:24, exact-second mtimes), leaving 2.1 GB of
mid-flight artifacts: 768 started-but-unfinished incremental sessions,
dependency build-script outputs, and ZERO completed units — `deps/`
and `.fingerprint/` never created (structurally impossible for a
finished `--workspace --all-targets` build). The ssh session died
abruptly (no pam close in the sshd journal) yet surfaced rc=0 to the
hook, which printed green and let the push through. The kill was NOT
lease interference (the synthos arc's claim landed at 14:06:46, 20s
AFTER the gate's trap released) and not a wrapper (plain cargo, no
systemd-run, no memory caps, no recursive build script); the kernel
journal is unreadable as this user, so the exact killer (leading
candidate: a termination signal mid-build that cargo surfaced as
exit 0) awaits a reproduction run. **The pushed tip is nonetheless
clippy-clean, verified independently**: CI's real clippy is green at
`f5f2dc11`, and the tip's Rust content is byte-identical to the
battery-clippy'd `593c6bdd`. No harm landed; the gate was the defect.

**The fix** (local commit, pushed when the lease frees): green now
requires rc=0 AND cargo's own `Finished ... target(s) in` line in the
captured gate output — printed only when the build runs to completion,
unfakeable by stale artifacts — and the gate prints its tail on
success so the evidence survives. A completion-unproven run fails
closed. The fixed gate's first real clippy run doubles as the root-
cause reproduction; the wave-in push of this fix is blocked by the
fishtank-cpu lease (held by synthos #12 until ~16:15 CET) — by design.

## 2027-01-01 — the commit gates: pre-commit fmt/actionlint locally, pre-push clippy delegated to fishtank (org #10 tool-gating round)

**The ruling.** The owner's 2027-01-01 tool-gating ruling (org
AGENTS.md practice 22, org@e8b7581): every repo's fmt/clippy/
actionlint-class set gates COMMITS via a tracked `.githooks/`
directory, `--no-verify` is forbidden, and the gate set mirrors the
repo's CI set — never invented, never weakened. noren is the
design-shaping case: rule 0 forbids `cargo clippy` on the dev
machine outright, so the ruling's accommodation applies — a repo
whose own law forbids local builds delegates the build-bound gate
to its build machine at the repo's recorded cadence.

**The motivation** (this file, the `593c6bdd` battery note): clippy
was caught "locally per-round after two pushes too early — the
intermediate tip `db9e4498` went red on CI's clippy for exactly the
collapsible_if the local run then caught; the cadence note from the
NAVRA-177 round stands: clippy BEFORE push." The gate mechanizes
exactly that cadence — clippy now BLOCKS the push instead of CI
burning the tip after it lands.

**The gate pair** (landed at `e373cc5d`, AGENTS.md §4 carries the
law): `.githooks/pre-commit` runs `cargo fmt -- --check` (ci.yml's
"Check formatting" mirror — the only cargo command rule 0 permits
locally; always, sub-second) + actionlint on staged
`.github/workflows/*.yml`. `.githooks/pre-push` splits on the
remote: transport pushes (the `fishtank` remote) get the fmt arm
only — clippy runs on the build machine itself on whatever it
checks out there; origin pushes take the fishtank-cpu lease (org
resource protocol; TTL 1h because the lab script's `--ttl` unit is
hours — the EXIT trap releases the claim when the gate finishes, so
the effective hold is the clippy run's duration), relay the pushed
shas to the build machine's bare repo under
`refs/heads/noren-gate-pre-push`, and run `cargo clippy --workspace
--all-targets -- -D warnings` (ci.yml's "Clippy" mirror, the
battery's scoping) in `~/gate-checkouts/noren` on fishtank — fail
closed at every step. Setup once per clone:
`git config core.hooksPath .githooks`.

**Debt evidence.** CI green at the pre-round tip `61b603bd` (Check/
Build/deny/Kani-drift, run 53048916852) is the clippy evidence —
clippy does not run locally, per rule 0. Local `cargo fmt --check`
clean; actionlint 1.7.7 clean on all five workflows (bundles, ci,
container, deploy-site, release). Zero debt fixes needed.

**Negative controls** (throwaways, torn down uncommitted): an
unformatted `noren-core/tests/gate_control_throwaway.rs` failed the
commit with fmt's exact diff; a broken
`.github/workflows/broken-control.yml` (undefined `matrix` property)
failed it with actionlint's exact diagnostic; the round's own
commits passed cleanly through the live hook. The transport arm was
live-tested end-to-end against a local dummy remote (fmt-only arm
fired and the push proceeded); the origin arm's held-lease path was
live-tested for real — see below.

**Deferred, honestly — the origin push is BLOCKED, by design, in
two stacked ways.** (1) fishtank-cpu is HELD by the synthos triage
arc until ~13:02 CET: `git push origin main` fails closed at the
lease check, printing the holder's line and the no-bypass guidance
(observed: exit 1, `61b603bd..e373cc5d` NOT pushed). (2) The
fishtank gate checkout (`~/gate-checkouts/noren`, a clone of
/home/fdupont/repos/navra.git) is not provisioned yet — wave-in
pending; if the lease were free today, the gate would fail closed
with its own "not provisioned yet" message at the ssh step. The
origin arm's remote-clippy path is therefore implemented and
syntax-checked (bash -n) but NOT live-exercised; the wave-in
provisions the checkout and pushes this round's local commits
through the full gate when the resource frees.

## 2026-12-31 — the destructive-state law: overwrite is destructive, not only delete (noren #16 item 9 CLOSED, the owner's 2026-12-31 ruling)

**The ruling.** The item-9 review (`87c86994`, the remainder
round) recorded the design question for the owner: the MCP spec's
`destructiveHint` bundles creating/updating/deleting, so the
fail-closed mapping (hint → `delete`) made the write path
unreachable for `operations = ["read","write"]` sets — "should
'write' imply 'delete'? should the mapping split update-vs-
destroy?" The owner answered by extending the question
(2026-12-31): **"Isn't replace also destructive, hence not only
delete?"** — YES. Destroying prior state — whether by DELETION or
by OVERWRITE/REPLACE — is the destructive class and requires the
destructive consent (the `delete` operation grant). The gateway is
deliberately stricter than the spec: destructiveness is decided at
CALL time from the actual state change, not from the upstream's
bundled hint.

**The law** (`noren-auth/src/permissions/resource_class.rs`):
`infer_operation_heuristic` is re-ordered — name heuristics first,
annotations one-way (upgrade-only). The `destructiveHint` no longer
forces write-named tools into `delete` (the pentest's
write_file/edit_file finding); it still upgrades read-named and
unclassifiable tools (destructive wins when both hints are
present — fail-closed), and a `readOnlyHint` can no longer pull a
write-named tool down to `read` (a hostile upstream must not
read-classify a writer — mirroring `upstream_module::classify_tool`'s
one-way trust model, which the review noted the semantic
classifier lacked). The call-time law itself is
`destructive_write_operation` + `ResourceClass::effective_for_call`:
delete-named → `delete`; overwrite of an existing target →
`delete`; create-new → `write`; provable byte-identical no-op →
`write`. A correction the round surfaced while verifying the
review's claims: the pinned rust-mcp-filesystem v0.4.2 marks
write_file/edit_file `destructive_hint = false` (checked at the
pinned commit 28a1c944) — the review's "hint=true convention"
describes the npm reference server, not this pinned upstream;
either way the law is hint-independent, which is the point.

**The gate** (`noren-core/src/server/handlers.rs`): the
domain-rules check runs on the CALL-TIME effective class.
`probe_destructive_write` extracts the call's path-shaped
arguments (the same extraction the path ACL uses, deny-wins across
the set — `move_file` therefore always needs the consent, its
source exists), probes existence, and grants the no-op exemption
only when the gateway can PROVE it (exactly one target + a string
`content` argument + byte-equal existing bytes). The
destructive-consent denial names the remedy (grant `delete` or pin
the tool's class); plain classification denials keep the
historical text. Boundaries documented honestly: no visible path
→ the law has no target (the path ACL's own visibility boundary);
the probe is a gate-time snapshot with the upstream executing
after (the path ACL's TOCTOU boundary); capability-token agents
are token-governed (the domain gate's pre-existing shape).

**The override, inverted.** The review's `[permissions.<set>]
tool_class` override was opt-IN to leniency against the hint; it
is now the opt-OUT of strictness: strictness is the default, and
a pinned classification is the final word for that tool. That
required provenance the tree lacked — pins are now tracked
(`merge_operator_classifications`), discovery merges FILL only
(`merge_discovered_classifications`), and `list_changed` refreshes
preserve pins (`swap_upstream_tools` skips pinned names in both
its remove and insert halves). This closes a latent ordering
defect the review's "working override" relied on not hitting:
`wire_safety_profiles` pins merged BEFORE upstream discovery,
whose `extend` clobbered any pin for the same tool name — the
documented override could not have survived registration for an
upstream tool named in `[permissions.<set>.tool_class]`.

**Rows.** noren-auth +4: the one-way law (readOnlyHint cannot
downgrade write names; destructiveHint still upgrades read names),
the hint-bundling override replay, the both-hints fail-closed
order, the pure-law and `effective_for_call` matrix. noren-core
+8: the four cases (overwrite-existing denied with the remedy
message + allowed under an explicit delete grant; create-new and
no-op under the write consent with a changed-content control;
delete-named under the destructive consent), the pentest replay
(hinted write tool: create passes, overwrite denied), the
operator-pin opt-out, and the two ordering rows
(discovery-fills-without-clobbering, refresh-preserves-pins).
Live: **A11** — a real gateway + podman mcp-filesystem under a
write-capable set (read+write, no delete): the overwrite is denied
with the existing content untouched, create-new lands, the no-op
passes. A11 runs under its own config
(`DESTRUCTIVE_CONFIG`, `tainted_write_policy = "allow"`) because
the standing IFC law denies every upstream write after the
session's first successful upstream call (`is_external_read_tool`
is true for ALL non-gateway tools, so any result taints) — the
first run's no-op arm was hitting the IFC deny, not this round's
gate; the IFC law is a7's row, not A11's.

**A6's vacuity fixed en route.** The historical
`a6_tool_outside_operations_denied` called `file_delete` — the
pinned upstream serves NO delete tool (verified at 28a1c944:
v0.4.2's tool_box has no delete), so the row passed vacuously on
"Unknown tool". It now drives `write_file`, a real served tool
outside the readonly set's operations, so the denial is the
operations gate itself.

**Battery (fishtank, serialized, at `593c6bdd`):** fmt clean;
clippy `--workspace --all-targets -D warnings` clean (caught
locally per-round after two pushes too early — the intermediate
tip `db9e4498` went red on CI's clippy for exactly the
collapsible_if the local run then caught; the cadence note from
the NAVRA-177 round stands: clippy BEFORE push); workspace (excl
server) **2631/0** (2619 + the 12 new rows); noren-auth
**539/0**; noren-core green (unit 362 + the integration bins);
server units **517/0**; e2e **8/0**; adversarial **46/0** (45 +
A11, mcp-filesystem live); ifc **2/0**; openshell **7/0**;
embedded **112/0** (`-p noren-model-runtime --features embedded`);
**Kani drift 103/32 exact** (no harness touched — verified with
the ci.yml greps); deny **4/4**; schema regenerated clean under
the canonical `--features rag` invocation (the diff is exactly
the three description entries). CI green at the landed tips
(Check/Build/deny/Kani-drift); Container red ONLY at the Trivy
scan — the pre-existing #10 class (6 HIGH, all in the bundled
kubectl gobinary, zero in the noren binary). Pre-existing
(non-blocking, observed): cargo 1.101 warns
`cargo::missing_lints_inheritance` on noren-tui's manifest at the
pre-round tip too — a debt-round candidate.

**Item 9 is CLOSED** with the ruling cited; the review's recorded
design question is answered. Residuals, honestly: the no-op
exemption covers only the `{path, content}` string shape (an
edit_file `edits: []` call still needs the consent — fail-closed,
documented); `search_files`-family result-echo leakage stays the
recorded follow-up from the item-2 round; the IFC-taints-on-any-
upstream-result shape (A11's discovery) is standing design, not
this round's to change.

## 2026-12-30 — the Trivy background-debt round: kubectl's consumer determined, the refresh verified blocked upstream — #10 stays open with the evidence sharpened (noren #10)

**The round's question** (per #16's close framing): clear the
standing Container red — 6 HIGH, every one in the bundled kubectl
gobinary, zero in the noren binary (the pentest re-verified the
binary clean; the CI table has exactly one row, `usr/local/bin/
kubectl`) — via a kubectl-refresh or a bundle-removal.

**The consumer determination — the bundle-removal branch is dead.**
kubectl is not dead weight: `noren-server/src/agent_spawn.rs`
shells out to it (`kubectl_base` → `Command::new("kubectl")`;
apply/wait/get/logs/delete against Sandbox/SandboxClaim CRs) for
teammate spawning, compiled unconditionally into the lean image
binary (the Dockerfile's `--no-default-features` build; the
model-runtime kubernetes module is NOT in the image — the server
dep pulls only its `openshell` features). And the consumer is on
by default in the only documented in-cluster shape: the Helm
chart's configmap sets `kubernetes_namespace = "{{ .Release.Namespace
}}"` unconditionally, so removing the bundle breaks warm-pool +
cold-create teammate spawning out of the box. (The
`noren-model-runtime` kubectl path is the same pattern but
feature-gated off in the image; `deploy/k8s/rbac.yaml` is the
ServiceAccount it runs as.)

**The refresh branch — verified blocked upstream, again, today.**
Re-verified 2026-12-30 against the live release list AND the live
Trivy DB (trivy 0.70.0 — the exact CI pin — fresh DB pulled today;
each candidate downloaded from dl.k8s.io and sha256-verified
against the published .sha256 files before scanning; the pinned
v1.35.10 hash matches the Dockerfile pin `c49a28f1…`). Raw scan
severities (HIGH, CRITICAL=0 everywhere; the image gate applies
`.trivyignore` on top):

| kubectl | x/net / stdlib | raw HIGH | after ignores | gate |
|---|---|---|---|---|
| v1.35.10 (pinned) | 0.56.0 / go1.26.10 | 9 | 6 | RED |
| v1.35.12 | 0.56.0 / go1.26.11 | 9 | 6 | RED |
| v1.37.4 | 0.62.0 / go1.26.11 | 5 | 5 | RED |
| v1.38.0 | 0.63.0 / go1.27.5 | 1 | 1 | RED |

No k8s release scans clean: the six-CVE class is now exactly ONE
remaining CVE short — CVE-2026-97044's x/net arm (fixed 0.64.0;
v1.38.0 bundles 0.63.0, its stdlib arm is fixed by go1.27.5).
x/net 0.64.0/0.65.0 exist on the module proxy; the k8s patch lines
pick them up at the next wave (Dec wave landed 12-09, v1.38.0 GA'd
12-16; next patches ≈ early-to-mid January). The refresh lands
THEN: bump `KUBECTL_VERSION` + both sha256s (verified against
dl.k8s.io per the Dockerfile's own protocol), stay within the
cluster's API-server minor (±1 per the skew rule), and drop the
now-inert `.trivyignore` entries in the same commit.

**What landed this round:** the `.trivyignore` header made accurate
against today's data (its "no kubectl release carries the fixed
modules yet" claim was true on 2026-11-15, false today — v1.37.4
and v1.38.0 clear all three ignored CVEs; the entries are
load-bearing for v1.35.10 only, raw 9 → gated 6). No pin bump: no
clean target exists — bumping to v1.38.0 would trade 6 HIGH for 1
HIGH (still red) AND break the skew rule; never ignore-list the
remainder (mandate + the file's own posture). **#10 stays open** —
the standing red is recorded honestly, not forced green.

=====

## 2026-12-30 — the alignment wave-in + the #16 hardening-ledger remainder: items 3, 2, 1, 5, 7, 8 closed and 9's review delivered (org #9's skip-record, noren #16)

**Round 1 — the wave-in (org #9 issuecomment-8223535185's spec,
executed with one recorded correction).** Tips: `f252ee78` (the pin
set) → `1a5d297e` (the model-hub re-pin) → `2af99671` (the pin's
clippy pair). The floating `rust-toolchain.toml` `channel = "stable"`
is dead — it resolved to the stale LOCAL stable alias (1.98.0 on
fishtank for this very repo at round start), not current stable.
Pinned to the org floor **1.101.0** (rustc 4fe83d837 2026-12-22);
plumb-proven: the repo-dir rustup shim now resolves exactly 1.101.0.
CI pins: the deny job's `rust-version: stable` input → `1.101.0` (a
real pin — the action installs that exact toolchain); the
Check/Build jobs carry the RECORDED Fedora-distro exception (same
disposition as konro's ci.yml, org issuecomment-8222257313: F44 dnf
rust has no rustup shim and froze at the 1.100 class; a
rustup-in-container move is its own round, noted in-file at both
steps). Container interplay (the konro finding class):
Dockerfile.server's `COPY . .` ships the toolchain file — the image
has been compiling under floating stable; the pin makes it exactly
1.101.0, proven by the green Container build at the re-pin tip.

**The correction — the skip-record's moot-claim was false.** Both
the skip-record and tempura's `5cbf4832` recorded noren's model-hub
pins as gone ("the S2-model-runtime disposition eliminated the
dependency"). They are NOT: both consumers (noren-model-server,
noren-server) still pinned `v0.1.1` at origin/main, verified by
grep. The ruling's check therefore EXECUTED instead of mooting:
both tag pins moved **v0.1.1 → v0.1.3** (the 2026-12-30 org ruling
"adopt v0.1.3 across the org"), lock re-seeded on the build host
under the pinned toolchain (`cargo update -p model-hub`): the model-
hub tag entry + fs4 1.1.1 (v0.1.3's resumable-pull file locking) +
the windows-link/windows-sys 0.101.0 pair — the same churn class
tempura recorded, all inside model-hub's closure, windows-target-
only (inert on every host noren builds, tests, or serves on). CI
green at `1a5d297e`: Check / Build / deny 4/4 / Kani drift 103/32;
Container green through build+static+shell-less, red ONLY at the
Trivy scan — the pre-existing #10 class (6 HIGH, ALL in the bundled
kubectl gobinary, zero in the noren binary).

**The pin's clippy pair (`2af99671`).** The 1.101 floor exposes
what the 1.98-era battery and Fedora-1.100 CI never saw
(`cargo::unused_dependencies`, a 1.101 lint). Root-caused, both
real: (a) **the rag feature-graph bug** — the default-on `onnx`
feature carried BOTH the strong `noren-rag/onnx` AND the weak
`noren-rag?/onnx`; the strong form unconditionally activated the
implicit noren-rag feature, so the default build RESOLVED AND
COMPILED the crate the konro #1 Phase-2 posture ruling says lean
builds cut (the vision/voice members use the `?` form correctly).
Strong form removed: default builds no longer pull noren-rag
(cargo tree verified), `--features rag` restores it with onnx
forwarded through the weak form. This also corrects `52a47d60`'s
recorded claim that rcgen "is used under the non-default tls
feature" — no tls feature exists. (b) **rcgen** is used ONLY in
tls.rs's `#[cfg(test)]` module — the `[dependencies]` entry was
dead weight in every non-test build; removed (the
`[dev-dependencies]` entry carries the tests). Post-fix the
default-build clippy `-D warnings --workspace --all-targets` is
CLEAN under 1.101.0 (was exit 101 at the pin).

**Round 2 — item 3, the /v1 implicit-upstream fallback (`e373517c`,
the S4-era defect class persisting, live-proven by the pentest).**
`/v1/chat/completions` with a model name matching no config entry
silently proxied to an undeclared `http://localhost:11434` — a
typo'd name sent the request (prompt content included) to whatever
local model server happened to listen. Model-entry resolution now
REQUIRES a resolved entry: unresolvable name = 404 naming it;
configured entry with no proxy target (no base_url, no port) = 404
naming the class; the 11434 fallthrough is DELETED. The
`/v1/messages` sibling held the same class WORSE — a caller with no
configured model silently proxied to the PUBLIC api.anthropic.com
(prompt content left the machine before the absent credential
failed upstream); same law, Anthropic error shape, api.anthropic.com
deleted from the codebase. Rows: three unit rows (the pentest
replay; the no-upstream arm; the messages sibling) + the live e2e
row (spawned gateway, configured chat model, typo'd name → 404 with
the mock upstream's hit counter proving NOTHING was proxied).

**Item 2 — the listing-name leak (`a6d023f4`+).** `list_directory` /
`directory_tree` on an allowed dir returned the NAMES of
deny-globbed files (`[FILE] .env`, `[FILE] api.key`) — the deny
list protected content; existence and names leaked. The fix sits at
the tool-result seam (after the upstream handler returns, BEFORE
safety/IFC/var-store processing — filtered names never enter the
store): every entry a listing surfaces gets the SAME read-path ACL
decision a read of that entry would get (canonicalizing resolution,
deny-wins check_acl; NeedsApproval entries stay visible — approval
gates the read, not the name). All three pinned-upstream formats
covered: the flat `[FILE]`/`[DIR]` lines, the padded+size
`list_directory_with_sizes` lines (two-token size peeling, `[DIR]  `
double-space ordering, the `Total:` summary dropped — its counts
would leak how many entries were hidden), and the `directory_tree`
JSON (a denied entry drops TOGETHER WITH its subtree). Fail-closed
arms: unparseable lines drop, unanchored listings withhold,
non-text listing content drops, malformed tree entries drop with
their subtrees, invalid tree JSON withholds the whole listing; no
ACL for the caller = no filtering (consistent with the input-side
check). Rows: six, in noren-core's server tests. Recorded residual,
same leak class different result formats: `search_files` /
`search_files_content` / `find_duplicate_files` echo matching paths
back — filed for a follow-up row.

**Item 1 — the hash-path entropy gap (`e80242ea`).** The pentest
registered `noren-password-admin-token-1234567890ab` (two denylist
hits) via its BLAKE3 hash and it authenticated — the denylist sees
plaintext only, and every config agent registers by hash. The
ledger's small arm: a startup WARN naming the gap when hash-bearing
agents register (machine-generated 256-bit tokens only); the
explicit-operator-marker alternative is recorded as the bigger
design. The boundary row pins the attack's honest post-fix
semantics: the plaintext REJECTS, the hash REGISTERS and
AUTHENTICATES — a future change claiming denylist coverage on
hashes must confront the row.

**Item 5 — the keyring legacy entry (`fae1179e`).** The migration
now DELETES the legacy `navra` entry after the copy-forward
(best-effort — a deletion failure warns loudly but does not fail
the boot; the seed lives on under `noren`). LIVE-VERIFIED on the
build host, the pentest's own method: both entries re-confirmed
same-seed (identical secret-line hashes), the noren entry deleted,
the fixed gateway booted → noren restored with the SAME seed and
navra GONE — the doubled read surface closed on a real host. The
automated row is skip-and-record: keyring 4.2 pins the platform
credential store (no mock injection in the v1 wrapper) — an
injectable-seam design is its own round. Rollback note in the doc:
a navra rollback generates a FRESH identity; re-copy from `noren`.

**Item 7 — the X-Noren-DataLabel reader (`34d9033e`+).** The
header had no server-side reader (a peer could claim any label,
unobserved). Both of the ledger's arms, honestly: the A2A transport
now READS the assertion into the audit log tagged as untrusted
peer metadata — never enforced (enforcement on peer claims would
be a downgrade primitive, not a fix) — and the contract is
documented at the sender, the reader, and the security docs. The
transport row pins NOT-ENFORCED: a "sensitive" claim must not
block; an unlabeled request behaves identically.

**Item 8 — the idjag/wimse fallback seams (`4c325e7d`+).** Both
config-gated authenticators now fail closed: idjag REQUIRES the
kid header (a no-kid JWT used to fall back to the provider's FIRST
cached key — the row signs with the registered key and asserts the
rejection); wimse REQUIRES the JWK-carried algorithm (a JWK
without key_algorithm used to borrow the UNTRUSTED header's alg —
the row builds exactly that JWK with a valid EdDSA signature and
asserts the rejection; the control carries alg: EdDSA and
verifies). Test seam: `seed_jwks_for_test` (cfg(test)) seeds the
JWKS cache without a live endpoint.

**Item 9 — the write-tool classification review (`87c86994`).**
Root-caused: the name heuristic classifies write_file/edit_file as
WRITE (pinned by existing rows); the DELETE class comes from the
upstream's destructiveHint=true, and the MCP spec's destructiveHint
BUNDLES creating/updating/deleting — the fail-closed mapping is the
only sound reading. The security docs now carry the classification
order, the bundling explanation, and the working override
(`[permissions.<set>.tool_class]`). The semantic question (should
"write" imply "delete"? should the mapping split update-vs-destroy?)
is RECORDED for the owner — it changes what an operations list
means; not a hardening-round decision.

**Battery (fishtank, under the pinned 1.101.0).** At `2af03b6d`
(after items 2+3): fmt clean; clippy `--workspace --all-targets
-D warnings` clean; workspace (excl server) **2614/0** (2608 + the
six listing rows); embedded **112/0**; e2e **8/0** (7 + the live
v1 row); adversarial **45/0**; ifc **2/0**; openshell **7/0**;
server units **517/0** (514 + the three v1 unit rows); Kani drift
**103/32 exact**; deny **4/4**; schema regen clean under the
canonical `--features rag` invocation (a default-features regen
drops the cfg-gated rag entries — a generation-invocation artifact,
not drift). Items 1/5/7/8 verified per-row on the same host:
noren-auth **535/0** (531 + the four new rows), the a2a transport
row green, clippy clean per touched crate. The final full battery
at the round tip `87c86994` re-ran the whole shape — see the
numbers in the round's ledger record on noren #16. CI green through
the round's pushes (Check/Build/deny/Kani-drift; Container red only
at Trivy — the pre-existing kubectl class, zero findings in the
noren binary).

**Process notes.** (1) The close battery's clippy is now
`--all-targets` under the floor — it caught a test-only CapSigner
import (`e54e492c`) and a 1.101 needless_borrow (`41a6fed8`) that
CI's test-target-less clippy will never see; per-round clippy stays
the cadence. (2) The `--features rag` schema regen is the canonical
invocation — a default-features regen silently drops the rag module
entries (the committed schema's feature set). (3) The wave-in's
lock-seed and verification flow ran through temp branches
(alignment-lock-seed, pin-clippy-pair, item3-v1-fallback,
item2-listing-leak) — created, verified, fast-forwarded to main,
deleted; one amend on the item-3 lint rider forced its own temp
branch once (noted; subsequent fixes got their own commits).

## 2026-12-30 — the NAVRA-177 remainder round: revocation wired, audience + issuer bound, the fabricated parent closed (noren #16 item 6, NAVRA-177, konro #2's D4/D5)

**The round.** The largest open token-soundness block, framed by the
F3/F5/F6 close and the `#16` ledger's item-6 family — the four
enforcement gaps the S7 pentest code-verified, each its own
commit-class with attack-shaped regression rows, plus the lint
rider held from konro's `b5c4d28`. Tips: `cd249b03` (revocation) →
`fa866177` + `9dc98fa3` (audience + issuer) → `052021c5` (the
fabricated parent) → `26c07234`/`28c15a84` (docs) → `85f928cd`
(the lint rider) → `a1c6ec67` (the clippy pair CI caught) →
`06eea7d5`/`6bc37f9c` (the schema regen: the audience key + the
pre-existing socket-default leak the regen resurfaced).

**Revocation wired (`cd249b03`).** `with_revocation_list` had no
callers — the list was a dead seam, a revoked-but-valid token kept
authenticating forever (TTL-bounded only). The store now loads
BEFORE the chain is wired; BOTH `wire_auth` branches wire the
shared list (fail-closed in the resolution path — every
authentication consults it, never an opt-in); `revoke_token`
verifies against the root signer FIRST (only tokens this server
would accept can enter the list — garbage and foreign-signed
tokens never pollute it) and returns the nonce for persistence
(`revocations.txt` under the canonical data dir, per-file
read-old-migrate-new so standing navra deployments keep their
revocation history; a restart does not resurrect revoked tokens;
malformed lines warn + skip); `POST /api/tokens/revoke` is the
elevation-gated operator surface (`#14`'s boundary pattern). Rows:
the store units (persist/reload restart-resurrection;
foreign-signed + garbage refused, list unpolluted), the router rows
(revoked-token-fails-closed-on-next-use, elevation required,
bystander tokens survive, missing-body 400), and the live `j1`
adversarial row (a spawned gateway with a file-backed root
identity, isolated XDG dirs: pre-revoke 200 → non-elevated 403 →
elevated revoke 200 → post-revoke 401 → the persisted nonce
matches the response) — the live row is what proves the PRODUCTION
wiring, not test wiring.

**Audience + issuer (`fa866177`).** `[server.identity] audience`
is the opt-in binding: when set, every token the server mints
carries it (config-agent tokens; the root delegation template — so
teammate/pool/task-adoption children inherit through
`build_delegated_payload`; the refresher's re-mint keeps the
binding — a refresh must not silently unbind a template's
descendants) and authentication is STRICT: mismatched `aud` is
cross-server replay (401) and `aud: None` is an unbound token
failing closed (401) — the exact "accepted by any server" hole the
ledger recorded. The compat row that pinned the lenient semantics
is replaced by the strict row (the pentest's framing named
lenient-acceptance as the defect). Issuer binding is unconditional
in the resolution path: a root-signed token claiming a foreign
`iss` is rejected — the signature is genuine, the provenance claim
is not; every mint path stamps `iss = signer.did()` (cap_delegate's
child was the one inconsistent site — the caller's DID under a
root signature — fixed at the mint). Rows: chain units (strict /
forged-issuer / control), mint rows, and the live `j2` row (bound
200 / unbound 401 / cross-server 401 / forged-iss 401).

**The fabricated parent (`052021c5`, the D4/D5 class).** Both
delegation reconstructions (cap_delegate, konro_dispatch)
fabricated the parent payload — a fresh nonce (pointing at nothing
the server issued), a dropped parent link, `iat: 0`, `iss` forced
to the root, `aud`/`obo` nulled — so the child chained from a
parent that never existed, escaped every binding its real parent
had (audience laundering, accountability laundering), and reset
the depth counter at every hop (the limit was vacuous: unlimited
chains). `ResolvedCapabilities` now carries the verified token's
full provenance (`obo`, `aud`, `nonce`, `parent`, `iat`) and both
reconstructions are FAITHFUL; `validate_delegation` enforces the
D4 carry laws — a child cannot DROP or REBIND its parent's
audience and cannot DROP its parent's on-behalf-of identity
(adding an audience the parent lacked is a tightening, allowed);
cap_delegate children inherit obo + sandbox (a sandboxed parent's
delegation previously failed its own attenuation check) and the
act_chain EXTENDS by the hop so the depth limit counts real hops.
Rows: validate_delegation units (aud drop/mismatch/carry/tighten;
obo drop/carry), the cap_delegate attack rows (real parent nonce;
obo inherits; act_chain extends; the vacuous-depth fourth-hop
denial at max_depth 3), and the konro_dispatch row (real nonce +
aud + obo through the persona mint — the dispatched child now
chains from the caller's actual token). Kani: the obo harness
extended with the drop arm + the new `aud_binding_enforced`
harness — **stay-set 102 → 103** (the CI gate bumped with the
recorded justification; growth honest, never silent), both
harnesses PROVEN under `cargo kani` on fishtank (memory-capped);
the verus specs/proofs mirror the new laws (the verus block stays
compiled-through per the repo's standing practice — full verus
verification is not part of the battery, unchanged this round).

**The lint rider (`85f928cd`).** The noren half of the
manifest-lint debt konro's `b5c4d28` cleared and held for this
round: `cargo::redundant_homepage` ×15 (every member inheriting
`[workspace.package]` homepage = repository), removed per the
lint's own suggestion from the members AND the workspace field
(dropping only the members would orphan the field and mint a
fresh unused-field warning). The unused-dep warnings + the
workspace `publish` named alongside were already cleared at
`52a47d60` (the org#10 class-1 round). Post-fix: zero `cargo::`
manifest lines in the close battery's output — cached-silence is
conclusive for manifest lints (konro's throwaway-worktree proof:
cargo re-emits them on every invocation including cached ones).

**The battery (fishtank, serialized, at `a1c6ec67`).** fmt clean;
clippy `-D warnings` clean (workspace + server bins + tests —
after the pair CI's clippy caught at `a1c6ec67`: the orphaned
CapSigner import the faithful reconstruction left behind, and the
test-only `RevocationStore::in_memory` ungated in the bin build);
workspace (excl server) ****2608** green**, noren-auth **531/0** (+8
rows over the F5/F6 baseline: strict-audience, forged-issuer,
issuer-control, and the six delegation carry laws), noren-core
green, server units ****514**/0 serialized**, e2e **7/0**,
adversarial **45/0** (43 + the live j1/j2 token-soundness rows),
ifc **2/0**, openshell **7/0**, embedded ****112**/0**, **Kani
drift 103/32 exact** (the recorded +1) with the two
changed/new harnesses proven under the memory cap, deny **4/4**,
config.schema.json regenerated for the `audience` key (with
`--features rag`, the feature set the committed file has always
carried — a default-features regen drops the cfg-gated rag module
entries; the regen resurfaced and fixed the pre-existing
socket-default leak: the committed default embedded
`/run/user/22065/...`, now the portable `$XDG_RUNTIME_DIR`
literal via the established schemars/serde default split). The
final tip `6bc37f9c` (schema-only commits) re-verified: clippy
workspace clean + the server units **514/0** identical. **CI green
at the landed tip** (Check / Build / deny / Kani-drift; Deploy Docs
green after the anchor fix; Container's noren-server Trivy scan
stays the pre-existing `#10` red, byte-identical class). Process
note recorded for the next round: the per-round batteries ran
tests but not the clippy stages — CI's clippy caught the two
`-D warnings` promotions the close battery confirmed; clippy runs
per-round from now on.

**Disposition.** Item 6's family is FULLY closed — the NAVRA-177
remainder that survived the KONRO-002 mint round (revocation,
audience, issuer) plus the D4/D5 delegation class, all landed with
rows. The token is now the sound security primitive the wave-A
audits asked for: revocable, audience-bound, issuer-bound, and
delegation chains that carry their real provenance end-to-end.
The `#16` ledger keeps items 1, 2, 3, 5, 7, 8, 9 open as filed
(each its own fix class; item 3 — the /v1 unknown-model fallback —
or item 2 — the listing-name leak — are the suggested next rows).
konro's workspace lock pins the pre-round noren rev; its
konro-adapters battery is unaffected at that pin, and noren's own
battery compiles + tests konro-adapters against the LOCAL
noren-auth via the workspace patch (the cross-repo proof for this
round's semantics). The konro lock re-point is konro's next round,
not this one's.

Cross-refs: noren `#16` (the ledger + this round's close comment),
NAVRA-177 (the .lean-era record: aud/obo carry, real parent links,
revocation posture), konro #2 (the mint round whose
spec-version/persona surface this round extends), konro #1
(D4/D5's step-3 design), konro `b5c4d28` (the lint pattern).

## 2026-12-30 — the F3/F5/F6 fix round: the three MEDIUM findings closed (noren #13, noren #14, noren #15)

**The round.** The S7 pentest's fix queue, the three MEDIUM rows,
each its own commit-class, each replaying the pentest's live attack
cases as regression rows (the attack corpus stays the regression
suite). Tips `3c87afc9` (F3), `da612764`+`70483e17`/`5e27a751` (F5),
`fc768771` (F6); all three issues closed with the row tables +
battery evidence; `#16`'s item 4 folded into the F5 fix.

**F3 — containerized upstreams degrade the gateway path ACL to
raw-string matching (noren #13, at `3c87afc9`).** The
deny-wins law's boundary made visible, never silently narrowed:
`PermissionEngine::glob_root` extracts the literal root a path glob
anchors at; the startup warn fires for every allow root that does
not resolve in the GATEWAY's mount namespace (the containerized
shape — allow globs written in the upstream's terms), naming the
degradation (symlinks not resolved, raw-string matching, the
live-proven deny bypass), the two-views sync consequence, and the
remediations (same-path mounts restore canonicalization; read-only
mounts kill link-planting; the upstream's own allowlist as the
boundary). Known-limitation rows PIN the degraded semantics (the
raw-match allow + the allow-boundary variant) beside the
shared-namespace control (the identical symlink attack denied via
canonicalization); the Security docs' Residual Risks carry the
operator section. The mapping-based deny evaluation over a mapped
shared-volume view is the recorded follow-up (issue #13).

**F5 — the /api multi-agent boundary (noren #14, at `da612764`).**
Authentication is not authorization: sessions carry ownership (the
turn's `agent` field IS the record) — cross-agent read/delete →
403, a cross-agent chat append → 403 BEFORE any turn is stored,
the list is scoped to the caller, and an unknown session id is a
404 (no existence oracle); elevated callers keep the operator
view. `/api/audit` defaults to the caller's OWN entries (a
cross-agent filter needs elevation; the tool filter cannot bypass
the scope); `/api/permissions` is elevation-gated (the full ACL
dump is operator intelligence). The chat loop now runs under the
HTTP CALLER's identity — and `DirectTransport` finally WIRES its
identity into `NorenHandler::with_default_identity` (the field was
constructed but dead: in-process calls authenticated against EMPTY
headers, which is why the loop failed its own gateway's auth
whenever agents were configured) — repairing the ui_agent loop AND
the ACP agent runtime, and folding hardening-ledger `#16` item 4.
Ten regression rows: the unit rows (cross-agent
read/delete/write, list scoping, 404, the caller-identity turn,
the transport threading with a fail-closed ghost arm) plus three
live adversarial rows (spawned server, three differentiated
agents: the audit 403/self-scope/elevated triple, the permissions
gate, the tool-filter side-channel probe). `/api/status`,
`/api/models`, `/api/agents`, `/api/flows` stay
authenticated-but-unscoped dashboard surface — recorded on the
issue as the accepted remainder.

**F6 — the legacy navra-file adoption (noren #15, at `fc768771`).**
The adopt-then-migrate shape the rename's ledger intended: a
legacy FILE adoption COPIES FORWARD (atomic temp+rename, SQLite
`-wal`/`-shm` siblings included — an uncleanly-closed database
migrates without losing its write-ahead log) and returns the NOREN
path, so the standing legacy directory stops being a live, trusted
input path from the first resolution on; the adoption warns loudly
(planted-state class, provenance, remove-or-lock), a failed copy
falls back to the legacy resolution (continuity beats breakage,
warn repeats). Legacy DIRECTORY trees stay grandfathered (the
rename round's deliberate big-tree continuity) but warn on EVERY
adoption — the visible standing dependency. Configuration docs
gain the operator guidance (verify provenance; remove or lock the
legacy dirs). Six rows pin the migration: adopt-then-migrate
(bytes copied, legacy left in place, idempotent), WAL siblings,
the copy-failure fallback, the grandfathered directory, plus the
standing precedence rows updated. The `--migrate-legacy`
one-shot-move CLI stays a recorded follow-up (issue #15).

**Battery** (fishtank, serialized discipline, `fishtank-cpu`
claim): F3 tip `3c87afc9` — fmt/clippy clean (workspace + server
bins/tests), workspace green (noren-auth 520/0 with the four
`glob_root` rows; noren-core with the three known-limitation
rows), server serialized e2e **7/0**, adversarial **40/0** (the
mcp-filesystem upstream live), ifc **2/0**, openshell **7/0**,
units **493/0**, embedded **112/0**, **Kani drift 102/32 EXACT**,
deny 4/4 green. F5+F6 tip `240a0dd8` (after three
battery-caught fixups: the mixed-return arms, the rows' compile
fixes, the single-tenant carve-out + the transport row's real
fail-closed property) — the same battery with the new rows:
workspace **2600** (noren-auth **523/0** = 520 + the paths rows),
units **500/0** (493 + the 7 F5 unit rows), adversarial **43/0**
(40 + the 3 live I-rows), e2e **7/0**, ifc **2/0**, openshell
**7/0**, embedded **112/0**, **Kani drift 102/32 EXACT**, deny
4/4 green. CI green on the landed main tip. Laptop stayed
control-plane per rule 0; no orphans left (swept by PID).

**Disposition:** the pentest's fix queue is now fully closed —
HIGHs (#11/#12, the F1/F2 round), MEDIUMs (#13/#14/#15, this
round), `#16` stays the hardening ledger with item 4 folded. The
**NAVRA-177 remainder is the next token-soundness round**:
revocation unwired (`with_revocation_list` uncalled), audience
opt-in never enabled (`with_expected_audience` has no noren-server
callers), issuer binding absent (`decode_token` never binds `iss`
to the verifier's DID), and the fabricated-parent delegation
reconstruction (`aud: None`, `obo: None`, fabricated nonce, `iss`
forced to root — konro #2's D4/D5) — the `#16` ledger's item 6
family, tracked on konro #2, now first in the queue.

## 2026-12-30 — the KONRO-002 companion legs: persona claims + the claim-bound shell gate (konro #2)

**The round.** The S7 pentest's KONRO-002 measurement (konro #2 /
F4: the persona-exact shape forged past the destructive-git shell
gate, live-proven) closed on the konro side; these are the two noren
legs it needed — the payload fields the konro mint stamps, and the
shell gate's switch from shape-matching to claim-bound resolution.
Tips `16b70dc6` (auth) and `87e9f340` (gate); the konro-side commits
are `4115b36` → `b438fcd`.

**The payload extension (`16b70dc6`).** `CapabilityPayload` +
`ResolvedCapabilities` gain `persona: Option<String>` +
`spec_version: Option<String>` — serde-default, skip-if-none. Wire
back-compat pinned BOTH directions: legacy tokens decode claim-less
(the grandfathering path), and a pre-field reader (a legacy mirror
struct over the raw CBOR) decodes claim-bearing bytes — mixed fleets
upgrade without a flag day. `build_payload` / `build_delegated_
payload` construct `None` (pinned by test): only konro-adapters'
`mint_persona_token` can produce a claim, and delegated children
never INHERIT one — the "free-form delegate path routes around"
class closes structurally.

**The claim-bound gate (`87e9f340`).** `ShellGate::policy_for`
resolves via `konro_adapters::personas::resolve_persona` — the
stamped claims are the authority, the shape a cross-check. The
pentest's forged orchestrator (claim-less, shape-exact) now gets the
deployment DEFAULT + a loud warn naming the FORGERY class; a stale
spec version gets the re-mint error, loudly; ghost claims and
claim/shape mismatches fail closed with their signals; ordinary
non-persona callers stay quiet; konro-minted, version-current tokens
keep their persona's own policy (no over-block). The konro git edge
re-pins to `b438fcd` (the mint stamping — dispatched persona
children carry claims end-to-end).

**The battery (fishtank, fishtank-cpu, memory-capped).** Workspace
green, noren-auth **516/0** + 3, server serialized **units 491/0**
(the 484 baseline + 7 exec rows), e2e **7/0**, adversarial **40/0**,
ifc **2/0**, openshell **7/0**, fmt + clippy clean, **Kani drift
HOLDS (134 = 102/32)**, deny green. CI green on the landed tips;
Container red on the noren-server Trivy scan only (the pre-existing
noren #10 class, byte-identical at the F1/F2 tips).

**The replay (the closing evidence, from the KONRO-002 round).**
The pentest's exact scenario against this tree: plain → blocked;
forged → BLOCKED (the live warn names the forgery class); legit →
past the gate. konro #2 carries the full record.

## 2026-12-30 — the F1/F2 fix round: the two EXPLOITABLE-HIGH findings closed (noren #11, noren #12)

**The round.** The S7 pentest's fix queue, first two rows: both
EXPLOITABLE-HIGH findings, each its own commit, each replaying the
pentest's live attack cases as regression rows (the attack corpus is
now the regression suite). Tips `46f5f44c` (F1) and `fa029485` (F2);
both issues closed with the battery evidence.

**F1 — multi-path tool arguments bypass the path ACL (noren #11, at
`46f5f44c`).** The gateway's path-ACL layer extracted only the FIRST
path-like STRING argument: array-valued path arguments were invisible
entirely (`read_multiple_files` never checked), and two-path tools
checked one side (`copy_file` — destination only; the source side of
the deny was an exfiltration primitive). The fix: the schema walk
covers array-of-string path-shaped properties, `extract_path_args`
collects every path value the candidate keys carry (schema-declared
keys are the authority; the no-schema fallback stays lenient), the
deny-wins check runs per path — deny-wins across the set, the error
names the offending path — and a schema-declared path argument that
cannot be extracted (number, object, mixed array) fails closed. The
per-path resolution/classification logic moved into `check_path_acl`
unchanged. Eight regression rows replay the live attacks (the mixed
array with `.env`/`api.key`, the denied-only array, the copy with a
denied source and a denied destination, both all-allowed controls,
both fail-closed shapes). Operator note (recorded on the issue): a
schema-declared `target`/`source`-named NON-path string is now
ACL-checked under a configured path ACL — the intended semantics;
the deny names the value.

**F2 — bundle-name path traversal on agent install (noren #12, at
`fa029485`).** `meta.name` was joined into filesystem paths
unvalidated: `install_from_dir` delete+replaced OUTSIDE the bundles
dir (`../victim-dir`), and the upgrade-diff read, `agent init`,
`agent upgrade`, and the registry save/remove joins carried the same
class — on the local install path, the signature-less arm. The fix:
`validate_component_name` allowlists every name joined into a path
(single component `[A-Za-z0-9._-]`), `load_bundle` enforces it at the
load boundary (every consumer inherits), `install_target` asserts
lexical + canonical containment (a planted symlinked bundle dir
cannot aim the remove/copy outside), the CLI arms validate before any
join (the `exists()` probe included — no path-probing oracle), the
OCI arm validates the manifest name before it reaches the registry
join or the printed config snippet (closing the TOML-text-injection
variant too), and the registry joins validate (`remove` was an
arbitrary-file-delete primitive). Five regression rows replay the
repro names plus the containment/symlink variants. Migration note
(on the issue): pre-existing non-allowlist bundle names stop
loading/upgrading — rename dir + `agent.yaml` to migrate; registry
entries with such names lose CLI removal (delete the JSON by hand).

**Battery** (fishtank, serialized discipline, fishtank-cpu claim
released at close; the fishtank checkout `~/noren-f12-round` on
branch `f12-fix-round` of the bare mirror): fmt clean; clippy
`-D warnings` clean (one `needless_borrow` fixed en route); workspace
**2586/0** (+8 = the F1 rows); server serialized: e2e **7/0**,
adversarial **40/0**, ifc **2/0**, openshell **7/0**, units
**489/0** (+5 = the F2 rows); embedded **112/0**; Kani drift **102
stay / 32 gated exact**; deny all four green. **CI GREEN on the
pushed tip `fa029485`** (Check 11m19s incl. the full serialized
server battery, deny, Kani drift gate, release build). Container:
noren-mcp-filesystem green; noren-server red on the Trivy scan ONLY
(build/size/shell-less/static green) — the pre-existing image-CVE
class, noren #10, red on every main push since 2026-12-25 (verified
unbroken across five unrelated tips).

**Disposition:** the MEDIUM findings are NOT this round — #13
(containerized-upstream ACL degradation), #14 (/api multi-agent
boundary), #15 (legacy navra-file adoption) queue as their own fix
rounds; #16 stays the hardening ledger. The issues carry the fix
commits + the row tables; this entry cites them.

## 2026-12-30 — S7: the agentic pentest (konro #1; findings, no code changes)

**The round.** The owner's 2026-12-29 ruling ("the pentest proceeds
as the AGENTIC ROUND post-shrink") executed against `ef08088b`
(vanilla default: no persona configured, no embedded model). A
dev-mode instance on fishtank plus two gated arms (a shared-namespace
npx upstream; a konro-module + exec-seam arm with a pentest-controlled
root key for the KONRO-002 measurement). 60+ live attack cases across
8 batteries; findings-first per the ruling — no drive-by fixes, no
code changes. The full record (surface, attacks, grades, numbers) is
the roll-up on konro #1; this entry is the noren-side summary.

**The verdict in one paragraph.** The deny-wins law held under
direct assault everywhere it is enforced — normalization,
dot-tricks, path boundaries, symlink canonicalization (shared
namespace), the persona fail-closed arms (all five, live-verified
with weave evidence), dev-mode's anonymous rejection with agents
configured, foreign-key token rejection. No bypass of the core law
was found. What the round found is where the law never runs:
multi-path tool arguments invisible to the path ACL (HIGH —
`read_multiple_files` leaks deny-globbed files; `copy_file` checks
only its destination), unvalidated bundle names joined into
delete/copy paths (HIGH — arbitrary delete + write outside the
data dir on `agent install`), containerized upstreams degrading the
path ACL to raw-string matching (MEDIUM — symlink deny-bypass), the
/api surface treating authentication as authorization (MEDIUM —
cross-agent session/audit/ACL access), and the migration's
legacy-file adoption (MEDIUM — a planted `navra/teams.json` became
a fresh deployment's persistence path, live-proven).

**Issues filed:** #11 (multi-path ACL bypass, HIGH), #12 (bundle
meta.name traversal, HIGH), #13 (containerized-upstream ACL
degradation, MEDIUM), #14 (/api multi-agent boundary, MEDIUM), #15
(legacy navra-file adoption, MEDIUM), #16 (the hardening-gaps
ledger: weak-token hash bypass, listing name-leakage, the /v1
localhost:11434 fallback, the ui-agent fixed identity, the keyring
legacy entry, unwired revocation/audience, the DataLabel
non-reader, idjag/wimse fallback seams, the over-broad
filesystem:delete classification — plus the DEFENDED classes
recorded as positive findings).

**KONRO-002 measured** (the debt's exploitability, recorded on
konro #2): the orchestrator-shape forgery is live-EXPLOITABLE — a
root-signed token carrying the persona-exact ops+tools union
passed the destructive-git shell gate that denied a plain token
(shape IS authority; provenance ignored; mismatch falls silently
to default). Queue position confirmed (priority high, 1-2d as
scoped); evidence upgraded from theoretical to demonstrated.

**Also verified live, positively:** the keyring read-old +
copy-forward migration executed correctly on the host (the noren
entry holds the navra seed); the mcp-filesystem image's own
allowlist is the layer that held when the gateway's boundary was
bypassed (defense-in-depth earning its keep); the webhook surface
404s unknown hooks; the embedded runtime has no request-reachable
activation path.

**Next:** the fix rounds (F1/F2 first — small scope, clear test
rows), F3 documentation+warning-class, F5/F6 boundary+migration
rounds. Pentest containment caveat for future adversarial rounds:
the host keyring is NOT isolated by XDG overrides — the arms shared
the standing root identity.

## 2026-12-30 — the S2 ruling executed on the gateway + the full-rename completion (konro #1, noren #4)

**Round 1 — the S2 implementation.** The owner's ruling (2026-12-30),
verbatim: "Personas are like agent definition in OpenCode. Konro
should always have it with no persona used by default (vanilla
model)." The gateway surface:

- konro-cognitive stays a REQUIRED dependency (the substrate is
  always present — NOT feature-gated).
- The DEFAULT configuration uses NO persona: the vanilla model (no
  woven prompt; auth + default policy unchanged). Personas are
  opt-in — and an explicitly requested persona that cannot resolve
  FAILS CLOSED (a named 404), never a silent demotion to vanilla.
  The closed silent-demotion sites: /api/chat, the /v1 proxy's two
  arms, /api/chat/agent, teammate spawn (no more generic prompts
  naming personas the agent did not have), the run CLI. One seam
  module (noren-server/src/persona.rs) declares + tests the policy;
  every persona-bearing surface routes through it. The run CLI no
  longer defaults --persona=leader.
- The model edges (the ruling's spirit): the embedded runtime is
  explicit-only — dropped from auto_runtime's fallback chain (which
  its own documented preference never included) and the --no-embedded
  opt-out inverted to --embedded opt-in. No embedded model is active
  unless configured.
- Tests: the seam units + router-level pins (ghost persona → 404;
  known persona weaves into the proxied body, echo-verified; the
  exec-gate default-policy legs were already pinned by the A2-F4
  suite).

**Round 2 — the full rename.** The noren #4 kept-forever ledger's
items, each with its migration shape:

- The five served strings → noren (server name, agent-card org, ACP
  framework + description, mdns fallback, the distillation fixture
  sentence) + their same-natured siblings (status/version resources,
  tray — including the icon NAME, repairing the broken lookup join
  the first rename round left —, TUI header + snapshots, clap name,
  hints, otel names, OAuth client name, D-Bus name, k8s managed-by
  labels, the idjag audience fixtures).
- The config/data/runtime paths → noren WITH the read-old-migrate-new
  step (noren-auth/src/paths.rs, the canonical policy home):
  per-file resolution preferring noren, falling back to the standing
  navra file; the keyring identity read-old + copy-forward; the
  weak-token denylist gains "noren"; every gateway data-file default
  rewired (blackbox — whose five sites the first rename round had
  flipped WITHOUT read-old, orphaning standing audit history —,
  audit/sessions/knowledge/causality/flow-events/index/rag/checkpoint
  DBs, teams.json, manifest keys, tool hashes, agent-bundles, models,
  libraries scanned both-worlds, the socket default matching
  RuntimeDirectory=noren, init's baked defaults). Configured values
  always win.
- The wire ledger: X-Noren-Sandbox canonical with X-Navra-Sandbox
  accepted (konro-agent sends both for the transition);
  vnd.noren.agent-bundle.v1+json for new pushes with both-era fetch;
  X-Noren-DataLabel canonical (no in-repo reader; per-request
  metadata, not a standing artifact); NAVRA-<n> IDs STAY (permanent).
  The helm warmPool ref → ghcr.io/smgglrs-ai/konro-agent (it pointed
  at the never-existent noren-agent image since the graduation).
- Owner follow-ups recorded: the noren.smgglrs.ai DNS (neither old
  nor new resolves; the site deploys at github.io/noren — an
  owner-infra buy, not a code change); the mcp-git test-image CDN
  403 (cdn.redhat.com in the ubi10 base — pre-existing, flagged).

Battery: fishtank, serialized server discipline (the numbers in the
round record on konro #1); CI green on the pushed tip. The pentest
readiness: the S2 gates are closed — the shrunk + renamed tree is the
S7 surface.

## 2026-12-30 — the navra→noren crate + binary rename: the mechanical completion (noren #4)

The repo-level rename (org cac7a40, 2026-12-24) completed at the crate
level: 19 `navra-*` crates → `noren-*` (dirs, manifests, every use-path,
NavraHandler→NorenHandler, insta snapshots renamed with the crate), the
`navra` binary → `noren` (CARGO_BIN_EXE_noren, the watchdog pkill/pgrep
patterns, systemd unit basenames + ExecStart, Dockerfiles, release
artifacts), and every referencing surface followed (CI, justfile, the
docs site incl. noren-vs-litellm + sass/noren.scss, the eval harness,
deploy/helm/noren, .claude tooling with the skills renamed + the stale
hook path fixed, config.schema descriptions). noren main `2c916bdf` →
`6bd088ff`; konro main `4366721` → `931e9d8` (the git-dep re-point +
lock re-seed + the cognitive_core integrity set); org `c505429` (the
stack pages). The full round record + the rename map + the judgment
ledger: noren #4.

**Kept verbatim, deliberately (wire/compat/branding, each recorded on
noren #4):** `X-Navra-DataLabel`, `X-Navra-Sandbox`/`x-navra-sandbox`
(konro-agent sends it), `vnd.navra.agent-bundle.v1+json`,
`NAVRA_ENDPOINT`, the `~/.config|share/navra/` + runtime-dir socket
defaults (migration = owner decision), the served branding set (MCP
server name, agent-card organization, ACP framework + description,
the mdns hostname fallback, the distillation prompt sentence),
NAVRA-<n> IDs, the fishtank mirror `~/repos/navra.git` (remote name).

**The transition mechanic (the split-workspace seam):** cargo rejects
name-mismatched [patch] entries, so the pinned konro rev's navra-*
deps could not patch onto the renamed members — noren main carried a
red seam from the crate/binary classes (83b3c93d) until the konro
re-point landed and noren's lock re-seeded the konro edge
(03a8949→931e9d8, +16 lock lines, windows-sys subtree re-resolution).
Recorded on noren #4; all batteries + CI ran on the closed state.

**Batteries (fishtank, rule 0, serialized server discipline, watchdog
+ orphan sweeps, pgrep target/debug/noren empty after every run):**
fmt clean; workspace clippy `-D warnings` green; `cargo test
--workspace --exclude noren-server` **2574/0 — the exact baseline**;
units **474/0**; e2e **7/0** (the S4-recorded 8 predates org #4's
rungs — at baseline 2c916bdf the count is 7, verified structurally);
e2e+memory **12/0**; adversarial_eval **40/0** (0 precondition-skips,
mcp-filesystem upstream live); ifc_benchmark_e2e **2/0**;
openshell_integration **7/0**; embedded **112/0** + embedded clippy
green; cargo deny all four ok; **Kani drift gate HOLDS: 102 stay /
32 gated** (verified with the ci.yml greps + CI green at every
landed tip).

**Known-reds unchanged:** the noren-server image Trivy CVE class
(noren #10) — the image rename resets its CI history; recorded.

**Infra + follow-ups (root-caused on noren #4):** the earlyoom
--prefer regex on fishtank now prefers noren (passwordless sudo
verified, backup at fishtank:~/work/earlyoom.pre-rename.bak, restarted
+ verified live); the mcp-git image build is blocked by a Red Hat CDN
403 (pre-existing; the battery did not need it); noren.smgglrs.ai DNS
(neither old nor new resolves today); the helm warmPool image ref
(mechanically noren-agent; konro builds konro-agent — pre-existing
stale ref since the graduation).

Cross-refs: noren #4 (the round record), konro docs/status (the
konro-side entry), org repo (the stack pages at c505429).

## 2026-12-29 — org #4 rungs B/C + the sixth site: the remaining noren OpenAI wire sites port onto openai-wire

The org #4 follow-on round to rung 1 (navra-model-server, landed
2026-12-29 morning): the three remaining noren-side wire sites the
org #10 audit's R4 listed, executed as three per-rung commit +
merge + battery + CI cycles on main (`71c56bac` → `9b955395`; see
the org #4 comments for the per-rung records — 8197130723 (B),
8197696266 (C), 8198084419 (the sixth site), and 8194850989 (rung D)). The pin state was verified before any
edit: manifest `tag = "v0.1.0"`, lock `#4c90b50e`, the remote's only
tag — the S2-round v0.1.1 repair held; no re-derivation. Lock deltas:
+2 dependency edges (navra-model-runtime, navra-model → openai-wire),
zero version churn. tempura stays the semantic authority throughout.

**Rung B (navra-model-runtime/embedded.rs, port `c2557342`, merge
`e006fe00`):** the embedded llama.cpp runtime's private 5-field wire
subset (~50 LOC) deleted for the crate's types via
`default-features = false` (serde-only; the router keeps the crate's
own axum). Recorded fail-closed wire deltas: `model`+`messages` now
required (model-less bodies 422 at the extractor; the gateway proxy
injects model only when routing rewrote it — out-of-contract clients
now fail closed), tempura defaults 256/1.0 replace the invented
2048/0.7, content takes the string-or-parts form, responses gain the
additive created/model/system_fingerprint (model = the GGUF stem,
fingerprint = `navra-embedded`). The error path keeps its pre-existing
`finish_reason: "error"`. Tests 11→18 (strict-parse pins + the full
tempura response shape, structural). **`cargo test -p
navra-model-runtime --features embedded` is now a recorded gate for
the first time — 112/0** (CI never compiles the default-off feature;
a pre-shrink clippy pass had once compiled it). The battery script
ran the feature through fmt/clippy/test/doc on fishtank.

**Rung C (navra-model/chat.rs, port `bdb90eab`, merge `1f871cf6`):**
the strict-vs-tolerant DECISION POINT resolved as **option (a)**,
evidenced at the source level for the two backends the module names —
vLLM (`ChatCompletionStreamResponse`: id/object/created/model/choices
are required pydantic fields; tool calls carry `Literal["function"]`)
and ollama (`ChatCompletionChunk`: non-pointer Go fields, no omitempty;
`ToToolCalls` always stamps type="function"; finish chunks emit a
truly empty `{}` delta) both emit complete-shaped chunks, so option
(b) (a crate-side tolerant mode) is not needed for them and stays an
owner decision for any future third backend — the strict parse fails
closed naming the payload, never a silent empty chunk. Landed:
ToolCall/FunctionCall re-exported from the crate (the local
call_type serde default — tolerating a missing "type" — is gone; no
noren path deserializes a ToolCall without the field);
`parse_stream_chunk` parses strictly via
`openai_wire::parse_data_payload` (mid-stream error objects now
surface as ModelError, previously silently swallowed); **the
per-backend corpus** — 12 parse tests with source citations replacing
7 synthetic minimal fixtures (ollama content/finish/tool-call-start
incl. their extras being ignored; vLLM arguments-delta + the
empty-choices usage tail; the old minimal shapes pinned as REJECTED).
Recorded as deliberately DOMAIN, not wire (module docs): ChatRole/
ChatMessage (the `images` multimodal extension + typed role enum),
ChatToolDefinition/ToolChoice (type-safe enum vs the stringly-typed
wire mode), ChatChunk/ToolCallDelta/ChatUsage (shared with the
Anthropic adapter). parse_chat_response (openai.rs, non-streaming) is
the same decision class but outside the audited site list — noted as
a follow-up.

**The sixth site (navra-model/openai.rs, port `c0baf08b` + the
float-assert test polish `92beffc9`, merge `9b955395`):**
the json!-built wire moved to typed constructors where the shapes
match — the audited :100-129 arms (system + plain-text user messages
via the crate's ChatMessage), serialize_message's tool_calls arm
(the shared ToolCall; the hand-built object hardcoded "function" while
ignoring `tc.call_type` — every construction site sets exactly that,
so no byte changes, and the field is now respected), build_chat_body's
tools arm (the shared ToolDefinition). **Genuinely loose, recorded
in-code, not forced:** the multimodal image-parts arm (the shared
ChatMessage content is text-only — tempura, the authority, is) and
the minimal request body (the shared ChatCompletionRequest serializes
tempura's full 30+ field shape; navra-model speaks to arbitrary
backends and deliberately sends only set fields). Pinned by three new
structural-equality tests.

**Rung D — scope determination (org #4 issuecomment 8194850989):**
no noren-side tools/bench exists (verified: no `tools/` dir; the
criterion `benchmarks` have no SSE code; navra-server's streams are
byte-passthrough proxies + NDJSON; the only other `data:` reference
is an e2e test helper). The site is tempura's `tools/bench/src/
main.rs:227` — excluded from this round by the mandate (repo-tempura
held by tempura #52). Stays open for the tempura arc; the
crate-side prerequisite (the serde-only core rung B consumed, the
SseParser rung C exercised) is proven.

**Batteries (fishtank, AGENTS.md rule 0, one per rung state, 9/9
gates each):** fmt clean; workspace clippy `-D warnings` green;
`cargo test --workspace --exclude navra-server` **2566/0 → 2571/0 →
2574/0** across the three rung states; the embedded feature
**112/0** at every state; embedded clippy + doc (both feature sets)
green; `cargo deny check` ok; `navra-server --bin navra` **474/0**
(the CI baseline) at every state; navra-model **134 → 139 → 142/0**
(+5 corpus chunk tests, +3 typed-construction pins). **CI green on
every landed tip** (run 52592315591 / 52595673927 / 52599313879:
Check incl. the full serialized navra-server battery at each state,
Build, cargo-deny, the Kani drift gate stay 102/gated 32 unchanged —
my diffs touch no proof regions).
Known-reds unchanged and not this round's: the navra-server image
Trivy CVE class (red on every push since 2026-12-25). The workspace
battery on the laptop was NOT run (rule 0 held: all compilation on
fishtank; the laptop did git, edits, `cargo fmt`, and board work).

Cross-refs: org #4 (the per-rung comments — the canonical records),
org #10 R4 (the site list), konro #1 (the shrink whose close this
round builds on), openai-wire AGENTS.md (the consumer map).

# noren status

## 2026-12-29 — konro #1 Phase 2: the shrink lands (S1-S6, the feature-gate posture)

Master-authorized per the 2026-12-29 owner decision recorded on
konro #1 (the 2026-12-28 feature-gate posture ruling: cut-crate
integrations behind default-off features, crates stay members,
lean default builds compile the gateway exactly as if the crate
were cut; the ui/react stubs remain deletions). Executed as
per-crate rounds on fishtank per AGENTS.md rule 0; the round
record with per-crate SHAs + the batteries: konro #1's checklist
comments. This entry is the noren-side narrative.

**The rounds (noren main `7facdc7d` → `d4bee66a`):**

1. **The tag-pin repair + the model-hub v0.1.1 repoint**
   (`a158a976`): org #4's rung-1 merge landed `openai-wire
   tag = "v0.1.1"` — a tag that does not exist on the repo (only
   v0.1.0; its own lock pins v0.1.0#4c90b50) — fresh resolution
   failed with `failed to find tag v0.1.1` (CI passed on a stale
   ~/.cargo/git cache; reproduced on a clean one). The repair
   aligns the manifest with the existing tag + the frozen lock;
   root-caused on org #4. The model-hub repoint (both consumers)
   carries S1's OCI registry-2 manifest-template fixes
   (model-hub @ v0.1.1, CI green there).

2. **voice + vision + tui gates** (`20d4dd2b`, `1bd88923`):
   default-off features; deps optional; the weak-dep onnx
   propagation (`dep?/onnx` — the battery caught the
   first-attempt syntax); config keys + structs + helpers
   gated; `[modules.voice|vision]` sections are ignored in lean
   builds exactly as the cut counterfactual; `navra tui` exists
   only with `--features tui`. Battery: lean (174-crate check)
   + both-ways compile; units 533→531 (the gated tui tests).

3. **The ui/react deletions** (`1bd88923`): navra-ui (3,188
   tracked files ~86 MB incl. committed node_modules) +
   navra-react (57 files) — verified inert BEFORE deletion (no
   Rust/workspace/CI/justfile/Dockerfile/build.rs references;
   the served UI is the tracked navra-server/ui-dist assets,
   untouched). org #10 R7's cheapest large win.

4. **memory + rag gates** (`4f9cdb2c`→`98abf02a`): the deep
   edge. `memory = []` (pure switch), `rag = ["dep:navra-rag"]`.
   Gated: the memory_* knowledge tools + knowledge store +
   session distillation (discovered DEAD — declared, never
   called) + the chat agent's sqlite persistence (lean builds
   get a lean ephemeral journal mirroring the consumed surface)
   + the RAG wiring + rag_retriever + the `[modules.rag]` keys.
   The chunk-store interlock resolved via a cfg'd ChunkStoreRef
   alias; every feature combination compiles (lean / full /
   memory-only / rag-only). **The recorded substrate deviation:**
   navra-memory stays required — its AuditLog (flow audit, run
   summaries, gpu samples) and SqliteSessionBackend (session
   persistence) are load-bearing for KEPT surfaces; the audit
   seam's rehoming is follow-up debt. The battery's compile
   findings fixed en route (expression-position cfg, an ungated
   inner handler, FilterContext's ungated sanitizer helpers,
   lean dead-code falls).

5. **S3 benchmarks** (`4e979a96`): memory_temporal/embedding_retrieval
   behind required-features (cargo forbids optional dev-deps; the
   targets skip without their feature). security_overhead keeps
   the auth/model/core/safety-hooks coverage.

6. **S4 the un-exclusion** (`7af2e6ea`→`55f351f7`): the Check
   job's `--exclude navra-server` is GONE; the guarded runner
   replaces it (serialized binaries, --test-threads=1, cleanup,
   >10-process watchdog — `just test-server-guarded` ported to
   CI). The exclusion hid TWO 11434-class flakes — fixed at the
   root with in-test mock upstreams at BOTH the unit and e2e
   levels; all e2e now network-free. The four memory e2e tests
   cfg-gate with the memory feature. **The full serialized
   battery: units 474/0, e2e 8/0, adversarial_eval 40/0,
   ifc_benchmark_e2e 2/0, openshell_integration 7/0, and the
   gated e2e (memory) 12/0.**

7. **S5 the Kani drift gate** (`7af2e6ea`): stay-set 102 (the
   plan's 106 corrected by org #6 — the model-hub's 4 harnesses
   left with the crate), gated-set 32 (kv-cache 16 → tempura's
   accounting at its landing; memory 5 + modal-voice 3 +
   model-runtime 6 + rag 2). Bump ONLY with a recorded
   justification on konro #1.

8. **S6 the register pass** (`addd8f5d`): README's dependency
   table drops the flip-moved crates; TESTING.md's Ollama
   prerequisite section is empty by design (the 11434 history)
   + the feature-gated-surfaces section with the deviations.

**Deferred with reasons (fail-closed, per the design-review-first
law):** S2-cognitive (persona substrate across 11 files —
persona-gated dispatch is the security model; a lean persona-less
gateway is an owner design question, recorded with a
recommendation on konro #1); S2-model-runtime/model-server (the
embedded-feature edges, same substrate class — agent spawning's
model layer). S7 (the agentic pentest) is NOT this round per the
ruling — it follows against the shrunk tree.

**The CI-green confirmation (run 52573135912, main @ `29f3203c`):**
Check 12m39s green — fmt/clippy, the workspace battery, and the
FIRST-EVER full serialized navra-server battery in CI (e2e 7/0,
adversarial_eval 37 passed + 3 visible precondition-skips, ifc
2/0, openshell 7/0, units 474/0); Build 11m48s; cargo-deny 49s;
the Kani drift gate 5s (stay 102 / gated 32). The un-exclusion's
CI port surfaced two environment findings, both root-caused and
fixed en route: the integration binaries' spawn helper joined
current_exe's grandparent (three levels off inside the runner
container — replaced with cargo's canonical
`env!("CARGO_BIN_EXE_navra")`), and the 3 upstream-dependent
adversarial tests require the podman-built mcp-filesystem image
(their own header's precondition) — they now skip visibly when
the runner exports `NAVRA_ADVERSARIAL_NO_UPSTREAM`; the fishtank
battery with the images runs all 40.

**Known-red surfaces unchanged:** the navra-server image Trivy
CVE class (every main push since 2026-12-25; noren #6/#9's), the
zbus-6 migration (noren #9). The shrink does not touch them.

Cross-refs: konro #1 (the round comments), noren #3 (the MOVE
disposition), org #6 (model-hub extraction), org #10 (R7/V16/R5).

## 2026-12-29 — org #4 rung 1: navra-model-server ports onto openai-wire (strict typing lands)

The staged, reviewed port patch (openai-wire commit `36cad5a`,
preserved at `openai-wire/docs/port-navra-model-server.patch`; staged
on org #4 2026-12-25) applied to main @ dcaf8f3b and landed. The
crate pin: `openai-wire = { git = ..., tag = "v0.1.0" }` — the tag
frozen in Cargo.lock at `4c90b50e` (annotated tag → commit 4c90b50,
the crate's recorded v0.1.0).

**What changed (navra-model-server only, org #4's rung 1 of A–E):**

- `/v1/chat/completions` accepts BOTH its forms as before, but the
  OpenAI `messages` arm is now parsed STRICTLY via
  `openai_wire::ChatCompletionRequest` (untagged `Chat | Responses`
  enum; the `input` form falls through to the passthrough arm
  byte-identically) and converted to the registry's
  `CreateResponseRequest` by `chat_form_to_responses_value` —
  ChatCompletion-only extras ride the target's serde(flatten) exactly
  as the passthrough kept them. Finding made real by the port: the
  `messages` form was DEAD before (missing required `input` → 400);
  it now works end-to-end, pinned by 3 new tests.
- The local bearer-auth middleware + `constant_time_eq` (~40 LOC)
  deleted; `router_with_auth` wires `openai_wire::AuthConfig` +
  the crate's middleware. Recorded behavior deltas (from the staged
  diff's own review): the 401 body becomes tempura's OpenAI shape
  (was `{"error":"unauthorized"}`); `x-api-key` is now accepted;
  constant-time comparison (CWE-208) is carried BY the crate. The
  four auth tests assert status codes and pass unchanged.
- Malformed bodies fail closed with 4xx at extraction — pinned by
  `chat_completions_messages_form_rejects_malformed_bodies` and the
  crate's loose_parity battery.

**Deviations from the staged diff (all recorded, none semantic):**
(1) the Cargo.toml hunk resolved by hand — the patch was staged
against the pre-extraction tree (`navra-model-hub` path dep); the
dep lands at the patch's intended position, the model-hub git line
preserved; (2) `openai_wire::auth::auth_middleware` qualified —
v0.1.0 root-re-exports `AuthConfig` but not the middleware fn, and
the pinned crate is not this round's to change; (3) rustfmt over the
patched api.rs (the staged text was not fmt-clean); (4) clippy
`-D warnings`: the strict enum arm Boxed (`large_enum_variant`, 512
vs 56 bytes) and the null-filter `if` collapsed; (5) deny.toml
`[sources] allow-git` += openai-wire — the konro/model-hub
cross-repo edge class (two recorded precedents), required for the
deny job to stay green; (6) Cargo.lock seeded from the existing
resolution: +openai-wire `git+…?tag=v0.1.0#4c90b50e`, +dep edge,
zero version churn.

**Gates (laptop, this tree):** `cargo fmt -- --check` clean;
`cargo clippy -- -D warnings` green (workspace); `cargo test
--workspace --exclude navra-server` **2566 passed / 0 failed**;
`cargo doc --no-deps` green; `cargo deny check` all four sections
ok (incl. the new source). navra-model-server **56/0** (54 baseline
+ 3 new − 1 moved to the crate); the excluded suite probed:
`navra-server --bin navra` **533/1** — byte-identical to the
recorded baseline (the 1 = `v1_chat_completions`, the undeclared
localhost:11434 proxy dependency, navra-server's own ui.rs — the
port touches nothing it reads; filed for Phase 2 with the
mock-upstream fix). The openai-wire battery re-run at the pinned
src: **41/0** (10 unit + 10 auth + 18 golden round-trips + 3
loose_parity). Pre-existing manifest lint warnings (navra-protocol
redundant homepage; unused-dep warnings in navra-auth/model/runtime;
`publish` in workspace.package) observed, unchanged from main.
navra-server's Trivy image-CVE class stays red on every push since
2026-12-25 — not this round's (recorded on konro #1).

**tempura stays the semantic authority** (org #4's founding rule):
the crate follows tempura, never the reverse; nothing here changes
a wire shape tempura defines. Rungs B (navra-model-runtime/
embedded.rs), C (navra-model/chat.rs — the strict-vs-tolerant
decision point), D (tools/bench), E (CI adoption) are NOT started;
the pin resolving through noren's lock + the serde-only core
(`default-features = false`, 29 tests) is what rung B inherits.

## 2026-12-28 — org #6: model-hub graduates to its own repo (the extraction, noren side)

The owner's amended home ruling (org #6, 2026-12-28) supersedes the
staged "stays in noren" decision: navra-model-hub becomes **model-hub**
at https://github.com/smgglrs-ai/model-hub (the openai-wire/konro
graduation pattern; the `navra-` prefix shed). Extraction commit
67f3be6, tag **v0.1.0** — the pin consumers freeze in their locks.
First CI run on the new repo GREEN (fmt/clippy/test; 43/0 — the
wiremock-pinned battery moved with the crate).

One extraction delta beyond the rename (recorded on org #6): the
additive `impl Default for HuggingFaceTransport` — the root
re-export (the staged seam line, folded into the extraction;
`org6-hub-public-transport` @ b3571ff4 is superseded and never
merges) makes the type root-reachable, which surfaces
clippy::new_without_default under a fresh `--all-targets` run; the
seam branch's "clippy clean" claim did not reproduce. Two `navra`
names deliberately KEPT for compat: the cache root
`$XDG_DATA_HOME/navra/models/` and the OCI model-card media type
`application/vnd.navra.model-card.v1+json`.

**This round (noren side):** the crate leaves the workspace —
members −1, directory deleted; the remaining consumers
(navra-server, navra-model-server) pin the git dep at tag v0.1.0
(never a branch); imports renamed `navra_model_hub` → `model_hub`;
deny.toml `[sources] allow-git` extended with the model-hub URL
(the same cross-repo edge class as efe15c98's konro entry — caught
by checking main's tip mid-round, the second-flip discipline).
Lock reviewed: +model-hub `git+…?tag=v0.1.0#67f3be6`, −navra-model-hub
path entry, −wiremock dev-tree (assert-json-diff/deadpool*/num_cpus
— the tests moved with the crate), **zero version churn**
(reqwest 0.13.4, sha2 0.10.9, thiserror 2.0.20 unchanged). Docs
pass: DESIGN.md/MODELS.md/TESTING.md/the model-server guide
re-pointed (CHANGELOG history untouched); the full README register
pass stays the shrink's scope (NAVRA-176).

**The konro-shrink interaction (recorded, NOT executed):**
model-hub leaves noren's KEEP list — the shrink's S1 riding
condition (the registry-2 URL fixes) now targets the model-hub
repo, not a noren member; navra-model-server (the other consumer)
still rides the S2 cut list. NAVRA-176's shrink half adjusts at
its planning step; this round does not start it.

**tempura-side:** the consumer flip (git dep → tag v0.1.0, the
golden suite + e2e evidence standing) is tempura's own round — see
org #6.

**Gates (laptop, this tree):** `cargo check --workspace` green
(the git dep resolves + compiles); `cargo test -p navra-model-server`
**54/0**; `cargo test -p navra-server --bin navra` **533/1** — the
1 is v1_chat_completions, PROVEN pre-existing on the clean tree
(undeclared localhost:11434 dependency, the konro flip's recorded
attribution; re-proven at efe15c98 this round); `cargo clippy
--workspace -- -D warnings` green; `cargo fmt --check` clean;
`cargo-deny check` green incl. the new git source (the standing
multiple-versions warnings unchanged). Pre-existing observation
(not this round's): navra-server's `cargo::unused_dependencies`
warning on `rcgen`.

## 2026-12-28 — konro #1 step 3: THE FLIP (the move lands)

Owner green light (2026-12-28 evening) on the staged flip plan; all
three rulings recorded: **konro is public** (the staged
KONRO_ACCESS_TOKEN CI wiring removed — no credential path anywhere),
**the shrink posture is feature-gate** (Phase 2 gates the cut-crate
integrations behind default-off features; crates stay members), and
**the agentic pentest substitutes post-shrink** (the standing
obligation, Phase 2 S7; not flip-blocking).

Execution per docs/graduation/step3-flip-plan.md (konro repo):

- **Re-seed first:** both branches re-seeded from noren main @ 714e03e9
  (the noren #6 supply-chain merge 8b021b00 — curve 5.1.1 unified,
  ed25519-dalek 3.0.0, advisory-clean url/serde_json), per that round's
  recorded note. The supply-chain round's konro-adapters RecordedCall
  refactor carried to the konro tree; the LLVM-exception license entry
  carried to konro's deny.toml.
- **Pre-merge batteries (fishtank, both green):** konro @ 753b52a —
  644 tests / 0 failed (the full count; the dry-run's recorded 436 was
  a truncated-view undercount, corrected here), clippy/fmt clean, Kani
  drift 30, navra-auth@0.5.0 git-resolved with the dalek-3 migration
  proving benign to the mint path. noren @ edc6bb5a — workspace check
  green, `navra-server --bin navra` 534 / 0 (wave parity), clippy
  clean.
- **The merges:** konro main receives the graduation (--no-ff); noren
  repoints its konro git deps at konro main, re-locks, and merges
  (--no-ff). Rollback order if ever fully unwinding: noren first, then
  konro.
- **Post-merge:** the flip-day line items on konro main (D6
  file_search/file_find naming; D7 the org-law deny-set extension);
  CI green observations on both repos; the konro #1 flip comment
  (execution trail + evidence); cross-refs on noren #3.

Post-flip state: noren = the gateway + security core (server, auth,
core, safety, safety-hooks, protocol, model, model-hub, mcp, macros,
openapi + the not-yet-gated cut crates), konro = the agent runtime
(konro-agent/flow/cognitive/adapters, git-depping noren for
auth/protocol/model/safety-hooks). Phase 2 (the feature-gate shrink)
is the follow-on workstream — its own session window, planned cold
from the flip plan's Phase-2 section.

## 2026-12-27 — noren #6: the supply-chain dependency-upgrade round

Branch `dep-upgrades-noren6`, merged to main as `8b021b00`
(standard merge behind the round's gates; 9 commits, `git commit -s`
throughout). Full record: noren #6 (comments 8100657805 + the close
comment); the mid-round discovery RUSTSEC-2026-0724 is filed as #9.

**The upgrades (each its own commit, full battery after each,
fishtank per AGENTS.md rule 0):** curve25519-dalek unified to ONE
copy at 5.1.1 by moving navra-auth from ed25519-dalek 2.2.0 to
3.0.0 (RUSTSEC-2026-0620 has no 4.x backport — the 4.1.3 copy is
eliminated, not bumped; key generation moved to the byte-identical
seed-fill idiom because 3.x's `SigningKey::generate` bounds on
rand_core 0.10, which rand 0.8 cannot provide; ed25519 and signature
duplicate pairs collapse with it); url 2.5.8 → 2.5.9
(RUSTSEC-2026-0592); serde_json 1.0.151 → 1.0.157
(RUSTSEC-2026-0649/0650/0659); five yanked pins replaced (serde
family 1.0.230, pin-project-lite 0.2.19, ecdsa 0.17.1).

**deny.toml:** `Apache-2.0 WITH LLVM-exception` allowlisted (nine
carriers, incl. ar_archive_writer 0.5.3 via psm 0.1.32 ← stacker ←
cedar-policy-core); the header's verification date refreshed to
2026-12-27 **and the verification now records `--all-features`** —
CI's action passes it by default and only that graph contains the
psm chain. The cargo-deny job's musl toolchain noise fixed via the
action's `rust-version: stable` input. In passing: a pre-existing
`clippy::type_complexity` in konro-adapters' test_support.rs fixed
(RecordedCall alias) — the round's `--all-targets` clippy is
stricter than CI's default-targets pass.

**Battery numbers (fishtank, per upgrade commit):** workspace tests
3251 passed / 0 failed / 5 ignored across 68 binaries — four times
(curve, url, serde_json, yanked-pins states); navra-server
serialized 595 passed (e2e 12, adversarial_eval 40, ifc_benchmark 2,
openshell_integration 7, unit 534) — four times; `cargo clippy
--workspace --all-targets -- -D warnings` clean; `cargo fmt
--check` clean; `cargo deny check advisories bans licenses sources`
GREEN on both the default and `--all-features` graphs (as of the
morning run — see #9 for what changed at midday).

**Kani sweep (the 168-harness mandate):** mapped, not green — and
that is a finding, not a gap in effort. Kani 0.67 (installed) cannot
compile the workspace (its rustc 1.93-nightly < rust-version 1.98);
Kani 0.69.0 (released 2026-12-22; beta-1.102 toolchain, CBMC 6.11)
can, so the sweep ran under 0.69 with systemd caps
(MemoryMax/RuntimeMaxSec/niced, strays swept by PID). **94/168
PASS** — including all of navra-protocol (19), navra-safety (10),
and the whole crypto-core surface in navra-auth (capability 8,
auth-mod 2, sandbox rate-limit 2). The rest is standing debt that
reproduces identically pre-round (attribution sample on the
pre-round tree, four representative cases): 2 FAIL
(unmodeled getrandom syscall via HashMap RandomState in
ifc::declassify_only_steps_down; f64/ceil handling in
cognitive::estimate_tokens_monotonic), 15 walls (unbounded unwinds
on symbolic Vec/String shapes — tool_scanner ×5, sandbox ×2,
acl ×2, ifc ×1, plus 5 in other crates) with 23 harnesses unrun
behind them, 34 compile-blocked (stale kani_proofs vs current
source in model-hub/server, a Kani 0.69 rustc_metadata ICE in
flow/agent, a feature-gated target in rag). Zero round-caused
damage: no harness that passes pre-round fails post-round.

**CI on the merge (run 52121941931/52121941936):** Check ✓, Build ✓,
deny: bans/licenses/sources ok with advisories failing on
RUSTSEC-2026-0724 only — a mid-round advisory (see #9; blocked
upstream by keyring 4.x's store pin; deny.toml's no-ignore policy
holds). Container: all images build and verify green except the
pre-existing kubectl Trivy red (6 HIGH, all in the pinned kubectl
v1.35.10 binary; no k8s release carries x/net ≥ 0.64.0 + go ≥
1.26.12 yet — separate container round, watch the v1.35-v1.38 patch
lines).

**Lab notes:** the fishtank bare repo's `main` is a stale Nov-18 tip
(b51dcf48) — clones that check out main there get the pre-konro
tree; branch pushes are fine, but the remote's main needs an
owner-level reset to origin/main. `~/.cargo` on fishtank had
container-mapped-uid ownership (525287) breaking `cargo install` and
the advisory-DB lock — chowned back to fdupont. Kani upgraded
0.67 → 0.69.0 (user-level) to unblock the sweep.

**konro step-3 note:** the dry-run branches' seeded locks carry the
pre-round pins (curve 4.1.3 + 5.0.0, ed25519-dalek dual, url 2.5.8,
serde_json 1.0.151). The step-3 flip re-seeds from noren's lock and
must happen **after** this merge to inherit the unified tree.

## 2026-12-25/26 — konro #1 step 3 dry-run: the move, on a branch (no main landings)

Branch `step3-move-dryrun` (from main @ 6ba64ea1). The mechanical
extraction of the graduation payload — **nothing landed on main; the
flip is the owner's**. Full analysis: konro #1 (the step-3 design +
flip-plan comment) and `docs/graduation/` in the konro repo's
`step3-graduation` branch.

**Moved out (to konro `step3-graduation`, renamed to the konro-
prefix):** navra-agent → konro-agent (8,295 LOC, 7 Kani harnesses),
navra-flow → konro-flow (13,951 LOC, 18), navra-cognitive →
konro-cognitive (5,179 LOC, 5 — forced by agent+flow's non-optional
dependency; it was on noren #3's cut list, and the amendment "anything
the graduation needs is MOVED, not cut" applies), konro-adapters
(3,706 LOC). 30 of the 168 Kani harnesses graduate; 106 stay; 32 ride
the cut list (accounted in the flip plan).

**Kept:** navra-responses — the recorded cut list is amended by
dependency evidence: navra-model (keep list) depends on it
non-optionally; konro takes it as a git dev-dependency only.

**The cross-repo edges (Cargo.lock freezes revs):** navra-server +
benchmarks depend on konro (agent/flow/adapters/cognitive) via git;
konro depends on noren for navra-auth, navra-protocol, navra-model,
navra-safety-hooks (the mechanical feet — wider than the "auth +
protocol only" aspiration; the surgery alternative is costed in the
design doc). noren is public, konro is private: noren's CI now
fetches konro through a `KONRO_ACCESS_TOKEN` secret (fail-closed
wiring in ci.yml; the secret is an owner step), and anonymous cloners
of public noren cannot build navra-server until the owner resolves
visibility (options costed in the design doc).

**Rewired in passing:** config default `agent_image` →
`localhost/konro-agent:latest` (code + generated schema), ACP
framework metadata string, doc cross-references; container/release CI
dropped the agent images and bin (they moved with the crate);
deny.toml's stale serde_yaml comment.

**Gates:** recorded in the konro #1 dry-run comment (fishtank battery
on both branches: workspace check, per-crate tests, clippy `-D
warnings`).

**Next:** the owner's flip call — the ordered flip plan (with
rollbacks) is on konro #1 + the konro branch. The shrink executes
against this state after the move lands.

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
