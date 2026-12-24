//! The CLI executor seam.
//!
//! Both process-spawning backends ([`crate::lease::SandboxClaimProvider`]
//! for `kubectl`, [`crate::board::GhBoard`]] for `gh`) externalize their
//! process spawn behind [`CliRunner`], following the seam
//! `navra-server/src/agent_spawn.rs` uses for kubectl. Production code
//! uses [`TokioCliRunner`]; tests use a scripted fake so no test needs a
//! cluster, a token, or the network (an unrun harness is a vacuous pass).

use async_trait::async_trait;

/// The result of an external CLI invocation: exit status + captured
/// output. `success` mirrors `std::process::ExitStatus::success()`.
#[derive(Debug, Clone)]
pub struct ProcessOutput {
    /// Whether the command exited zero.
    pub success: bool,
    /// Captured stdout (lossy UTF-8).
    pub stdout: String,
    /// Captured stderr (lossy UTF-8).
    pub stderr: String,
}

impl ProcessOutput {
    /// A successful run returning `stdout`.
    pub fn ok(stdout: impl Into<String>) -> Self {
        Self {
            success: true,
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }

    /// A failed run returning `stderr`.
    pub fn fail(stderr: impl Into<String>) -> Self {
        Self {
            success: false,
            stdout: String::new(),
            stderr: stderr.into(),
        }
    }
}

/// Executor seam for external CLI transports (`kubectl`, `gh`).
///
/// One seam serves both backends: the command surface differs but the
/// spawn/capture discipline is identical. `stdin` is piped when present
/// (manifest apply), otherwise closed.
#[async_trait]
pub trait CliRunner: Send + Sync {
    /// Run `program` with `argv`, optionally writing `stdin` to it.
    ///
    /// `Err` covers spawn failures (binary missing, permission denied);
    /// a completed run with a non-zero exit is `Ok` with
    /// `ProcessOutput::success == false` — the caller decides what a
    /// non-zero exit means (some are `NotFound`, most are backend
    /// errors).
    async fn run(
        &self,
        program: &str,
        argv: &[&str],
        stdin: Option<&str>,
    ) -> std::io::Result<ProcessOutput>;
}

/// Production [`CliRunner`]: `tokio::process::Command` with piped
/// stdio, no shell, no PATH games.
pub struct TokioCliRunner;

#[async_trait]
impl CliRunner for TokioCliRunner {
    async fn run(
        &self,
        program: &str,
        argv: &[&str],
        stdin: Option<&str>,
    ) -> std::io::Result<ProcessOutput> {
        use tokio::io::AsyncWriteExt;

        let mut cmd = tokio::process::Command::new(program);
        cmd.args(argv);
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        cmd.stdin(std::process::Stdio::piped());
        let mut child = cmd.spawn()?;

        if let Some(input) = stdin
            && let Some(mut child_stdin) = child.stdin.take()
        {
            child_stdin.write_all(input.as_bytes()).await?;
            // Dropping the handle closes the pipe, signaling EOF.
        }

        let output = child.wait_with_output().await?;
        Ok(ProcessOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runner_captures_success() {
        let out = TokioCliRunner
            .run("sh", &["-c", "echo hello; echo err >&2"], None)
            .await
            .unwrap();
        assert!(out.success);
        assert_eq!(out.stdout.trim(), "hello");
        assert_eq!(out.stderr.trim(), "err");
    }

    #[tokio::test]
    async fn runner_captures_failure() {
        let out = TokioCliRunner
            .run("sh", &["-c", "exit 3"], None)
            .await
            .unwrap();
        assert!(!out.success);
    }

    #[tokio::test]
    async fn runner_pipes_stdin() {
        let out = TokioCliRunner
            .run("sh", &["-c", "cat"], Some("piped-bytes"))
            .await
            .unwrap();
        assert!(out.success);
        assert_eq!(out.stdout, "piped-bytes");
    }

    #[tokio::test]
    async fn runner_reports_spawn_failure() {
        let err = TokioCliRunner
            .run("definitely-not-a-binary-xyz", &[], None)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }
}
