//! The SandboxClaim backend: noren's Kubernetes warm-pool claim behind
//! the [`LeaseProvider`] trait.
//!
//! Mirrors `navra-server/src/agent_spawn.rs`: manifests applied via
//! `kubectl apply -f -` (stdin), deletion ignoring missing resources,
//! and the claim name as the resource name. The CRD
//! (`extensions.agents.x-k8s.io/v1beta1`, `kind: SandboxClaim`) carries
//! no expiry of its own — the TTL is provider-carried metadata in
//! `konro.smgglrs.ai/*` annotations, exactly as the issue's 24h TTL
//! belongs to the pool bootstrap token, not the claim.
//!
//! The claim name is derived from the resource (`konro-lease-<resource>`),
//! so claim/touch/release/get address one Kubernetes object per leased
//! pool. Lease metadata (holder, note, claimed-at, expires) round-trips
//! through annotations; `status.sandbox.name`, when present, surfaces as
//! [`LeaseRecord::acquired`] (the adopted Sandbox).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use super::{ClaimRequest, LeaseError, LeaseProvider, LeaseRecord, now_secs};
use crate::cli::CliRunner;

/// Annotation prefix carrying the lease metadata.
pub const ANNOTATION_PREFIX: &str = "konro.smgglrs.ai";

/// Configuration for the SandboxClaim backend.
#[derive(Debug, Clone)]
pub struct SandboxClaimConfig {
    /// Namespace holding the SandboxClaims (and their warm pools).
    pub namespace: String,
    /// Optional kubectl context.
    pub context: Option<String>,
    /// Optional explicit kubeconfig path.
    pub kubeconfig: Option<PathBuf>,
}

impl Default for SandboxClaimConfig {
    fn default() -> Self {
        Self {
            namespace: "konro".to_string(),
            context: None,
            kubeconfig: None,
        }
    }
}

/// The SandboxClaim lease provider: `kubectl` behind [`CliRunner`].
pub struct SandboxClaimProvider {
    config: SandboxClaimConfig,
    runner: Arc<dyn CliRunner>,
}

impl SandboxClaimProvider {
    /// Build the provider with an explicit runner (production:
    /// [`crate::TokioCliRunner`]; tests: a scripted fake).
    pub fn new(config: SandboxClaimConfig, runner: Arc<dyn CliRunner>) -> Self {
        Self { config, runner }
    }

    fn kubectl_args(&self, subcommand: &[&str]) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        if let Some(kc) = &self.config.kubeconfig {
            args.push("--kubeconfig".into());
            args.push(kc.display().to_string());
        }
        if let Some(ctx) = &self.config.context {
            args.push("--context".into());
            args.push(ctx.clone());
        }
        args.push("--namespace".into());
        args.push(self.config.namespace.clone());
        args.extend(subcommand.iter().map(|s| s.to_string()));
        args
    }

    fn claim_name(&self, resource: &str) -> String {
        claim_name_for(resource)
    }

    async fn run_kubectl(
        &self,
        subcommand: &[&str],
        stdin: Option<&str>,
    ) -> Result<crate::cli::ProcessOutput, LeaseError> {
        let args = self.kubectl_args(subcommand);
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        self.runner
            .run("kubectl", &argv, stdin)
            .await
            .map_err(|e| LeaseError::Backend(format!("kubectl spawn: {e}")))
    }

    /// Fetch one claim's JSON, or `None` when it does not exist.
    async fn get_json(&self, resource: &str) -> Result<Option<serde_json::Value>, LeaseError> {
        let name = self.claim_name(resource);
        let sub = ["get", "sandboxclaim", name.as_str(), "-o", "json"];
        let out = self.run_kubectl(&sub, None).await?;
        if out.success {
            return serde_json::from_str(&out.stdout)
                .map(Some)
                .map_err(|e| LeaseError::Backend(format!("parsing kubectl get output: {e}")));
        }
        if is_not_found(&out.stderr) {
            return Ok(None);
        }
        Err(LeaseError::Backend(format!(
            "kubectl get failed: {}",
            out.stderr.trim()
        )))
    }
}

/// Whether a kubectl stderr is a NotFound response.
fn is_not_found(stderr: &str) -> bool {
    stderr.contains("NotFound") || stderr.to_lowercase().contains("not found")
}

/// Derive the deterministic SandboxClaim name for a resource:
/// `konro-lease-<sanitized>`. Kubernetes names are lowercase
/// alphanumerics, '-', and '.'.
pub fn claim_name_for(resource: &str) -> String {
    let mut name = String::from("konro-lease-");
    let mut last_dash = true; // collapse runs, trim edges
    for ch in resource.chars() {
        let mapped = match ch {
            'a'..='z' | '0'..='9' => ch,
            'A'..='Z' => ch.to_ascii_lowercase(),
            _ => '-',
        };
        if mapped == '-' {
            if !last_dash {
                name.push('-');
                last_dash = true;
            }
        } else {
            name.push(mapped);
            last_dash = false;
        }
    }
    while name.ends_with('-') {
        name.pop();
    }
    if name.is_empty() {
        name.push_str("konro-lease");
    }
    name
}

/// Build the SandboxClaim manifest carrying the lease metadata.
///
/// Structure mirrors `agent_spawn.rs::build_sandbox_claim_manifest`
/// (apiVersion, kind, managed-by label, warmPoolRef) plus the
/// `konro.smgglrs.ai/*` annotations that make the claim a lease.
pub fn build_sandbox_claim_manifest(
    claim_name: &str,
    pool: &str,
    req: &ClaimRequest,
    claimed_at: u64,
    expires_at: u64,
) -> serde_json::Value {
    serde_json::json!({
        "apiVersion": "extensions.agents.x-k8s.io/v1beta1",
        "kind": "SandboxClaim",
        "metadata": {
            "name": claim_name,
            "labels": {
                "app.kubernetes.io/managed-by": "konro"
            },
            "annotations": {
                format!("{ANNOTATION_PREFIX}/resource"): req.resource,
                format!("{ANNOTATION_PREFIX}/holder"): req.holder,
                format!("{ANNOTATION_PREFIX}/note"): req.note,
                format!("{ANNOTATION_PREFIX}/claimed-at"): claimed_at.to_string(),
                format!("{ANNOTATION_PREFIX}/expires"): expires_at.to_string(),
            }
        },
        "spec": {
            "warmPoolRef": { "name": pool }
        }
    })
}

/// Read a [`LeaseRecord`] off a SandboxClaim JSON object. Returns
/// `None` for claims without konro lease annotations (navra-server's
/// own pool infra is not an org lease).
fn record_from_manifest(manifest: &serde_json::Value) -> Option<LeaseRecord> {
    let annotations = manifest.get("metadata")?.get("annotations")?.as_object()?;
    let ann = |suffix: &str| -> String {
        let key = format!("{ANNOTATION_PREFIX}/{suffix}");
        annotations
            .get(&key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    // Only konro-managed claims are leases (navra-server's own claims
    // are pool infra, not org leases).
    let resource_key = format!("{ANNOTATION_PREFIX}/resource");
    if !annotations.contains_key(&resource_key) {
        return None;
    }
    let claimed_at = ann("claimed-at").parse::<u64>().unwrap_or(0);
    let expires_at = ann("expires").parse::<u64>().unwrap_or(0);
    let now = now_secs();
    Some(LeaseRecord {
        // The annotation is authoritative: `resource` may be a name the
        // caller derived differently (e.g. status() over many claims).
        resource: ann("resource"),
        holder: ann("holder"),
        contact: None,
        note: ann("note"),
        claimed_at,
        expires_at,
        expired: expires_at == 0 || now >= expires_at,
        acquired: manifest
            .get("status")
            .and_then(|s| s.get("sandbox"))
            .and_then(|s| s.get("name"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
    })
}

#[async_trait]
impl LeaseProvider for SandboxClaimProvider {
    async fn claim(&self, req: &ClaimRequest) -> Result<LeaseRecord, LeaseError> {
        if req.resource.is_empty() {
            return Err(LeaseError::UnknownResource(req.resource.clone()));
        }
        // Pre-check like the script's claim: a live foreign claim is
        // Held; force reclaims expired or same-holder claims only.
        if let Some(existing) = self.get_json(&req.resource).await? {
            let record = record_from_manifest(&existing).ok_or_else(|| {
                LeaseError::Backend("claim exists without konro annotations".into())
            })?;
            if !req.force || !(record.expired || record.holder == req.holder) {
                return Err(LeaseError::Held {
                    resource: record.resource,
                    holder: record.holder,
                    note: record.note,
                    expires_at: record.expires_at,
                });
            }
        }

        let now = now_secs();
        let expires = now + req.ttl.as_secs();
        let claim_name = self.claim_name(&req.resource);
        let manifest = build_sandbox_claim_manifest(&claim_name, &req.resource, req, now, expires);
        let manifest_json =
            serde_json::to_string(&manifest).map_err(|e| LeaseError::Backend(e.to_string()))?;
        let sub = ["apply", "-f", "-"];
        let out = self.run_kubectl(&sub, Some(&manifest_json)).await?;
        if !out.success {
            return Err(LeaseError::Backend(format!(
                "kubectl apply failed: {}",
                out.stderr.trim()
            )));
        }

        // Read back: surface the adopted Sandbox when already assigned.
        // A read failure here does not undo the claim — the lease IS
        // applied; report what we know.
        let acquired = match self.get_json(&req.resource).await {
            Ok(Some(existing)) => record_from_manifest(&existing).and_then(|r| r.acquired),
            _ => None,
        };
        Ok(LeaseRecord {
            resource: req.resource.clone(),
            holder: req.holder.clone(),
            contact: None,
            note: req.note.clone(),
            claimed_at: now,
            expires_at: expires,
            expired: false,
            acquired,
        })
    }

    async fn touch(&self, resource: &str, refresh: Duration) -> Result<LeaseRecord, LeaseError> {
        let existing = self
            .get_json(resource)
            .await?
            .and_then(|m| record_from_manifest(&m))
            .ok_or_else(|| LeaseError::NoClaim(resource.to_string()))?;

        let now = now_secs();
        let expires = now + refresh.as_secs();
        // Re-apply with refreshed expiry, preserving holder/note (the
        // roll-forward agent_spawn performs on the bootstrap secret).
        let mut req = ClaimRequest::new(resource, &existing.holder, refresh, &existing.note);
        req.force = true;
        let manifest =
            build_sandbox_claim_manifest(&self.claim_name(resource), resource, &req, now, expires);
        let manifest_json =
            serde_json::to_string(&manifest).map_err(|e| LeaseError::Backend(e.to_string()))?;
        let sub = ["apply", "-f", "-"];
        let out = self.run_kubectl(&sub, Some(&manifest_json)).await?;
        if !out.success {
            return Err(LeaseError::Backend(format!(
                "kubectl apply failed: {}",
                out.stderr.trim()
            )));
        }
        Ok(LeaseRecord {
            resource: resource.to_string(),
            holder: existing.holder,
            contact: None,
            note: existing.note,
            claimed_at: existing.claimed_at,
            expires_at: expires,
            expired: false,
            acquired: existing.acquired,
        })
    }

    async fn release(&self, resource: &str, _holder: &str) -> Result<(), LeaseError> {
        let name = self.claim_name(resource);
        let sub = [
            "delete",
            "sandboxclaim",
            name.as_str(),
            "--ignore-not-found=true",
        ];
        let out = self.run_kubectl(&sub, None).await?;
        // --ignore-not-found makes a missing claim exit 0; other
        // failures are backend errors.
        if !out.success {
            return Err(LeaseError::Backend(format!(
                "kubectl delete failed: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    async fn get(&self, resource: &str) -> Result<Option<LeaseRecord>, LeaseError> {
        self.get_json(resource)
            .await?
            .map(|m| {
                record_from_manifest(&m).ok_or_else(|| {
                    LeaseError::Backend("claim exists without konro annotations".into())
                })
            })
            .transpose()
    }

    async fn status(&self) -> Result<Vec<LeaseRecord>, LeaseError> {
        let sub = ["get", "sandboxclaims", "-o", "json"];
        let out = self.run_kubectl(&sub, None).await?;
        if !out.success {
            return Err(LeaseError::Backend(format!(
                "kubectl get failed: {}",
                out.stderr.trim()
            )));
        }
        let list: serde_json::Value = serde_json::from_str(&out.stdout)
            .map_err(|e| LeaseError::Backend(format!("parsing kubectl list output: {e}")))?;
        let Some(items) = list.get("items").and_then(serde_json::Value::as_array) else {
            return Ok(Vec::new());
        };
        Ok(items
            .iter()
            .filter_map(|item| record_from_manifest(item))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::ProcessOutput;
    use crate::test_support::ScriptedRunner;
    use std::io;

    fn provider(runner: ScriptedRunner) -> SandboxClaimProvider {
        SandboxClaimProvider::new(
            SandboxClaimConfig {
                namespace: "konro-test".into(),
                context: Some("ctx-a".into()),
                kubeconfig: None,
            },
            Arc::new(runner),
        )
    }

    fn req(resource: &str, holder: &str) -> ClaimRequest {
        ClaimRequest::new(resource, holder, Duration::from_secs(3600), "test note")
    }

    fn manifest_json(name: &str, resource: &str, holder: &str, expires: u64) -> String {
        serde_json::json!({
            "apiVersion": "extensions.agents.x-k8s.io/v1beta1",
            "kind": "SandboxClaim",
            "metadata": {
                "name": name,
                "annotations": {
                    "konro.smgglrs.ai/resource": resource,
                    "konro.smgglrs.ai/holder": holder,
                    "konro.smgglrs.ai/note": "test note",
                    "konro.smgglrs.ai/claimed-at": "1000",
                    "konro.smgglrs.ai/expires": expires.to_string(),
                }
            },
            "status": { "sandbox": { "name": format!("{name}-sandbox") } }
        })
        .to_string()
    }

    #[test]
    fn claim_name_sanitizes() {
        assert_eq!(claim_name_for("navra-agents"), "konro-lease-navra-agents");
        assert_eq!(
            claim_name_for("GB10_Pool/9b99"),
            "konro-lease-gb10-pool-9b99"
        );
        assert_eq!(claim_name_for("--"), "konro-lease");
        assert_eq!(claim_name_for("A B"), "konro-lease-a-b");
    }

    #[test]
    fn manifest_structure() {
        let req = req("navra-agents", "alice");
        let m = build_sandbox_claim_manifest(
            "konro-lease-navra-agents",
            "navra-agents",
            &req,
            1000,
            4600,
        );
        assert_eq!(m["apiVersion"], "extensions.agents.x-k8s.io/v1beta1");
        assert_eq!(m["kind"], "SandboxClaim");
        assert_eq!(m["metadata"]["name"], "konro-lease-navra-agents");
        assert_eq!(
            m["metadata"]["labels"]["app.kubernetes.io/managed-by"],
            "konro"
        );
        assert_eq!(m["spec"]["warmPoolRef"]["name"], "navra-agents");
        assert_eq!(
            m["metadata"]["annotations"]["konro.smgglrs.ai/holder"],
            "alice"
        );
        assert_eq!(
            m["metadata"]["annotations"]["konro.smgglrs.ai/expires"],
            "4600"
        );
    }

    #[tokio::test]
    async fn claim_applies_and_reads_back_adoption() {
        let runner = ScriptedRunner::new(vec![
            // pre-check get: not found
            Ok(ProcessOutput::fail(
                "Error from server (NotFound): not found",
            )),
            // apply
            Ok(ProcessOutput::ok(
                "sandboxclaim.apps/konro-lease-navra-agents created",
            )),
            // read-back get: adopted
            Ok(ProcessOutput::ok(manifest_json(
                "konro-lease-navra-agents",
                "navra-agents",
                "alice",
                now_secs() + 3600,
            ))),
        ]);
        let p = provider(runner);
        let rec = p.claim(&req("navra-agents", "alice")).await.unwrap();
        assert_eq!(rec.resource, "navra-agents");
        assert_eq!(
            rec.acquired.as_deref(),
            Some("konro-lease-navra-agents-sandbox")
        );
    }

    #[tokio::test]
    async fn claim_records_calls_with_context_and_namespace() {
        let runner = ScriptedRunner::new(vec![
            Ok(ProcessOutput::fail("Error from server (NotFound)")),
            Ok(ProcessOutput::ok("created")),
            // read-back get fails benignly: claim still returned
            Ok(ProcessOutput::fail("Error from server (NotFound)")),
        ]);
        let scripted = Arc::new(runner);
        let p = SandboxClaimProvider::new(
            SandboxClaimConfig {
                namespace: "konro-test".into(),
                context: Some("ctx-a".into()),
                kubeconfig: None,
            },
            scripted.clone(),
        );
        let rec = p.claim(&req("navra-agents", "alice")).await.unwrap();
        assert_eq!(rec.acquired, None);

        let calls = scripted.calls();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].0, "kubectl");
        assert!(calls[0].1.contains(&"--context".to_string()));
        assert!(calls[0].1.contains(&"ctx-a".to_string()));
        assert!(calls[0].1.contains(&"--namespace".to_string()));
        assert!(calls[0].1.contains(&"konro-test".to_string()));
        // apply call pipes the manifest on stdin
        assert!(
            calls[1]
                .2
                .as_deref()
                .unwrap()
                .contains("\"kind\":\"SandboxClaim\"")
        );
    }

    #[tokio::test]
    async fn claim_held_by_other() {
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::ok(manifest_json(
            "konro-lease-navra-agents",
            "navra-agents",
            "bob",
            now_secs() + 3600,
        )))]);
        let p = provider(runner);
        let err = p.claim(&req("navra-agents", "alice")).await.unwrap_err();
        match err {
            LeaseError::Held { holder, .. } => assert_eq!(holder, "bob"),
            other => panic!("expected Held, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn claim_force_reclaims_expired() {
        let runner = ScriptedRunner::new(vec![
            Ok(ProcessOutput::ok(manifest_json(
                "konro-lease-navra-agents",
                "navra-agents",
                "bob",
                1000, // long expired
            ))),
            Ok(ProcessOutput::ok("created")),
            Ok(ProcessOutput::fail("Error from server (NotFound)")),
        ]);
        let p = provider(runner);
        let mut r = req("navra-agents", "alice");
        r.force = true;
        let rec = p.claim(&r).await.unwrap();
        assert_eq!(rec.holder, "alice");
    }

    #[tokio::test]
    async fn claim_apply_failure_is_backend_error() {
        let runner = ScriptedRunner::new(vec![
            Ok(ProcessOutput::fail("Error from server (NotFound)")),
            Ok(ProcessOutput::fail("connection refused")),
        ]);
        let p = provider(runner);
        assert!(matches!(
            p.claim(&req("navra-agents", "alice")).await.unwrap_err(),
            LeaseError::Backend(_)
        ));
    }

    #[tokio::test]
    async fn touch_requires_existing_claim() {
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::fail("(NotFound)"))]);
        let p = provider(runner);
        assert!(matches!(
            p.touch("navra-agents", Duration::from_secs(60))
                .await
                .unwrap_err(),
            LeaseError::NoClaim(_)
        ));
    }

    #[tokio::test]
    async fn touch_reapplies_with_refreshed_expiry() {
        let runner = ScriptedRunner::new(vec![
            Ok(ProcessOutput::ok(manifest_json(
                "konro-lease-navra-agents",
                "navra-agents",
                "alice",
                now_secs() + 60,
            ))),
            Ok(ProcessOutput::ok("configured")),
        ]);
        let scripted = Arc::new(runner);
        let p = SandboxClaimProvider::new(SandboxClaimConfig::default(), scripted.clone());
        let rec = p
            .touch("navra-agents", Duration::from_secs(7200))
            .await
            .unwrap();
        assert!(rec.expires_at >= now_secs() + 7198);
        assert_eq!(rec.holder, "alice");
        // The re-applied manifest preserved the holder annotation.
        let calls = scripted.calls();
        let applied = calls[1].2.as_deref().unwrap();
        assert!(applied.contains("konro.smgglrs.ai/holder"));
        assert!(applied.contains("alice"));
    }

    #[tokio::test]
    async fn release_uses_ignore_not_found() {
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::ok("deleted"))]);
        let scripted = Arc::new(runner);
        let p = SandboxClaimProvider::new(SandboxClaimConfig::default(), scripted.clone());
        p.release("navra-agents", "alice").await.unwrap();
        let calls = scripted.calls();
        assert!(calls[0].1.contains(&"delete".to_string()));
        assert!(calls[0].1.contains(&"--ignore-not-found=true".to_string()));
        // Idempotent on the wire: the flag makes a missing claim exit 0.
    }

    #[tokio::test]
    async fn release_failure_is_backend_error() {
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::fail("connection refused"))]);
        let p = provider(runner);
        assert!(matches!(
            p.release("navra-agents", "alice").await.unwrap_err(),
            LeaseError::Backend(_)
        ));
    }

    #[tokio::test]
    async fn get_missing_returns_none() {
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::fail(
            "Error from server (NotFound): sandboxclaims.extensions.agents.x-k8s.io \"x\" not found",
        ))]);
        let p = provider(runner);
        assert_eq!(p.get("navra-agents").await.unwrap(), None);
    }

    #[tokio::test]
    async fn get_kubectl_spawn_failure_is_backend_error() {
        let runner = ScriptedRunner::new(vec![Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no kubectl",
        ))]);
        let p = provider(runner);
        assert!(matches!(
            p.get("navra-agents").await.unwrap_err(),
            LeaseError::Backend(_)
        ));
    }

    #[tokio::test]
    async fn status_lists_only_konro_annotated_claims() {
        let list = serde_json::json!({
            "apiVersion": "v1",
            "kind": "List",
            "items": [
                serde_json::from_str::<serde_json::Value>(&manifest_json(
                    "konro-lease-a", "pool-a", "alice", now_secs() + 100,
                )).unwrap(),
                {
                    "apiVersion": "extensions.agents.x-k8s.io/v1beta1",
                    "kind": "SandboxClaim",
                    "metadata": { "name": "navra-own-claim" },
                    "spec": { "warmPoolRef": { "name": "navra-agents" } }
                }
            ]
        });
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::ok(list.to_string()))]);
        let p = provider(runner);
        let status = p.status().await.unwrap();
        assert_eq!(status.len(), 1);
        assert_eq!(status[0].resource, "pool-a");
        assert_eq!(status[0].holder, "alice");
    }
}
