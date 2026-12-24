//! The gh-issues board backend: GitHub through the `gh` CLI.
//!
//! Same spawn discipline as [`crate::lease::SandboxClaimProvider`]:
//! the process sits behind the [`CliRunner`] seam, so unit tests replay
//! scripted outputs (including structure-preserving fixtures trimmed
//! from real `gh --json` payloads) and never touch the network.
//! Live-path tests are `#[ignore]`-gated in `tests/gh_live.rs`.

use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;

use super::{Board, BoardComment, BoardError, BoardIssue, IssueRef, IssueState, NewIssue};
use crate::cli::CliRunner;

/// Default issue-list limit: high enough for exhaustive enumeration
/// (the session-mining recipe: "no LIMIT-biased selection"). gh's own
/// default is 30 — far too small for a board read.
pub const DEFAULT_LIST_LIMIT: u32 = 1000;

/// The `gh issue --json` field list for a full read (with comments).
const VIEW_FIELDS: &str = "number,title,body,state,labels,url,comments";

/// The `gh issue --json` field list for a list read.
const LIST_FIELDS: &str = "number,title,body,state,labels,url";

/// gh's JSON issue shape (as emitted by `gh issue view/list --json`).
#[derive(Debug, Deserialize)]
struct GhIssueJson {
    number: u64,
    title: String,
    body: Option<String>,
    state: String,
    #[serde(default)]
    labels: Vec<GhLabel>,
    url: String,
    #[serde(default)]
    comments: Vec<GhComment>,
}

#[derive(Debug, Deserialize)]
struct GhLabel {
    name: String,
}

#[derive(Debug, Deserialize)]
struct GhComment {
    author: Option<GhAuthor>,
    body: Option<String>,
    #[serde(rename = "createdAt")]
    created_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GhAuthor {
    login: Option<String>,
}

impl From<GhIssueJson> for BoardIssue {
    fn from(issue: GhIssueJson) -> Self {
        BoardIssue {
            number: issue.number,
            title: issue.title,
            body: issue.body.unwrap_or_default(),
            state: IssueState::from_gh(&issue.state).unwrap_or(IssueState::Open),
            labels: issue.labels.into_iter().map(|l| l.name).collect(),
            url: issue.url,
            comments: issue
                .comments
                .into_iter()
                .map(|c| BoardComment {
                    author: c.author.and_then(|a| a.login),
                    body: c.body.unwrap_or_default(),
                    created_at: c.created_at,
                })
                .collect(),
        }
    }
}

/// The gh-issues board backend.
pub struct GhBoard {
    runner: Arc<dyn CliRunner>,
    list_limit: u32,
}

impl GhBoard {
    /// A board speaking to `gh` through `runner`.
    pub fn new(runner: Arc<dyn CliRunner>) -> Self {
        Self {
            runner,
            list_limit: DEFAULT_LIST_LIMIT,
        }
    }

    /// Override the list limit (default: [`DEFAULT_LIST_LIMIT`]).
    pub fn with_list_limit(mut self, limit: u32) -> Self {
        self.list_limit = limit;
        self
    }

    async fn run_gh(&self, argv: &[&str]) -> Result<crate::cli::ProcessOutput, BoardError> {
        self.runner
            .run("gh", argv, None)
            .await
            .map_err(|e| BoardError::Backend(format!("gh spawn: {e}")))
    }
}

/// Whether a gh stderr is a not-found response.
fn is_not_found(stderr: &str) -> bool {
    let lower = stderr.to_lowercase();
    lower.contains("not found")
        || lower.contains("could not find")
        || lower.contains("could not resolve to")
}

/// Parse the issue URL gh prints on create ("https://github.com/
/// owner/repo/issues/N") into a number.
fn number_from_issue_url(url: &str) -> Result<u64, BoardError> {
    url.trim()
        .rsplit('/')
        .next()
        .and_then(|last| last.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| BoardError::Parse(format!("no issue number in gh output: {url:?}")))
}

#[async_trait]
impl Board for GhBoard {
    async fn create_issue(&self, repo: &str, req: &NewIssue) -> Result<IssueRef, BoardError> {
        if repo.trim().is_empty() {
            return Err(BoardError::Invalid("repo is empty".into()));
        }
        if req.title.trim().is_empty() {
            return Err(BoardError::Invalid("title is empty".into()));
        }
        let mut argv: Vec<&str> = vec!["issue", "create", "--repo", repo, "--title", &req.title];
        for label in &req.labels {
            argv.push("--label");
            argv.push(label);
        }
        argv.push("--body");
        argv.push(&req.body);
        let out = self.run_gh(&argv).await?;
        if !out.success {
            return Err(BoardError::Backend(format!(
                "gh issue create failed: {}",
                out.stderr.trim()
            )));
        }
        let number = number_from_issue_url(&out.stdout)?;
        Ok(IssueRef::new(repo, number))
    }

    async fn comment(&self, issue: &IssueRef, body: &str) -> Result<(), BoardError> {
        if body.trim().is_empty() {
            return Err(BoardError::Invalid("comment body is empty".into()));
        }
        let number = issue.number.to_string();
        let argv = [
            "issue",
            "comment",
            number.as_str(),
            "--repo",
            issue.repo.as_str(),
            "--body",
            body,
        ];
        let out = self.run_gh(&argv).await?;
        if !out.success {
            return Err(BoardError::Backend(format!(
                "gh issue comment failed: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    async fn get_issue(&self, issue: &IssueRef) -> Result<BoardIssue, BoardError> {
        let number = issue.number.to_string();
        let argv = [
            "issue",
            "view",
            number.as_str(),
            "--repo",
            issue.repo.as_str(),
            "--json",
            VIEW_FIELDS,
        ];
        let out = self.run_gh(&argv).await?;
        if !out.success {
            if is_not_found(&out.stderr) {
                return Err(BoardError::NotFound(format!(
                    "{}/issues/{}",
                    issue.repo, issue.number
                )));
            }
            return Err(BoardError::Backend(format!(
                "gh issue view failed: {}",
                out.stderr.trim()
            )));
        }
        let parsed: GhIssueJson =
            serde_json::from_str(&out.stdout).map_err(|e| BoardError::Parse(e.to_string()))?;
        Ok(parsed.into())
    }

    async fn list_open(&self, repo: &str) -> Result<Vec<BoardIssue>, BoardError> {
        if repo.trim().is_empty() {
            return Err(BoardError::Invalid("repo is empty".into()));
        }
        let limit = self.list_limit.to_string();
        let argv = [
            "issue",
            "list",
            "--repo",
            repo,
            "--state",
            "open",
            "--json",
            LIST_FIELDS,
            "--limit",
            limit.as_str(),
        ];
        let out = self.run_gh(&argv).await?;
        if !out.success {
            return Err(BoardError::Backend(format!(
                "gh issue list failed: {}",
                out.stderr.trim()
            )));
        }
        let parsed: Vec<GhIssueJson> =
            serde_json::from_str(&out.stdout).map_err(|e| BoardError::Parse(e.to_string()))?;
        Ok(parsed.into_iter().map(BoardIssue::from).collect())
    }

    async fn close(&self, issue: &IssueRef) -> Result<(), BoardError> {
        let number = issue.number.to_string();
        let argv = [
            "issue",
            "close",
            number.as_str(),
            "--repo",
            issue.repo.as_str(),
        ];
        let out = self.run_gh(&argv).await?;
        if !out.success {
            if is_not_found(&out.stderr) {
                return Err(BoardError::NotFound(format!(
                    "{}/issues/{}",
                    issue.repo, issue.number
                )));
            }
            return Err(BoardError::Backend(format!(
                "gh issue close failed: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::ProcessOutput;
    use crate::test_support::ScriptedRunner;

    fn board(runner: ScriptedRunner) -> GhBoard {
        GhBoard::new(Arc::new(runner))
    }

    fn new_issue() -> NewIssue {
        NewIssue {
            title: "The task".into(),
            body: "The body. Depends on #7.".into(),
            labels: vec!["epic".into(), "wave-2".into()],
        }
    }

    #[test]
    fn parses_issue_number_from_create_url() {
        assert_eq!(
            number_from_issue_url("https://github.com/smgglrs-ai/konro/issues/12\n").unwrap(),
            12
        );
        assert!(number_from_issue_url("https://github.com/x/y/issues/").is_err());
        assert!(number_from_issue_url("not a url").is_err());
    }

    #[tokio::test]
    async fn create_issue_passes_title_body_labels() {
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::ok(
            "https://github.com/smgglrs-ai/konro/issues/5\n",
        ))]);
        let scripted = Arc::new(runner);
        let b = GhBoard::new(scripted.clone());
        let r = b
            .create_issue("smgglrs-ai/konro", &new_issue())
            .await
            .unwrap();
        assert_eq!(r, IssueRef::new("smgglrs-ai/konro", 5));
        let calls = scripted.calls();
        let argv = &calls[0].1;
        assert_eq!(argv[0], "issue");
        assert_eq!(argv[1], "create");
        assert!(argv.contains(&"--label".to_string()));
        // each label passed once
        assert_eq!(
            argv.iter()
                .filter(|a| *a == "epic" || *a == "wave-2")
                .count(),
            2
        );
        assert!(argv.contains(&"The task".to_string()));
        assert!(argv.contains(&"The body. Depends on #7.".to_string()));
    }

    #[tokio::test]
    async fn create_issue_rejects_empty_title() {
        let runner = ScriptedRunner::new(vec![]);
        let b = board(runner);
        let mut req = new_issue();
        req.title = "  ".into();
        assert!(matches!(
            b.create_issue("smgglrs-ai/konro", &req).await.unwrap_err(),
            BoardError::Invalid(_)
        ));
    }

    #[tokio::test]
    async fn create_issue_failure_is_backend_error() {
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::fail(
            "gh: Could not resolve to a Repository",
        ))]);
        let b = board(runner);
        assert!(matches!(
            b.create_issue("smgglrs-ai/nonexistent", &new_issue())
                .await
                .unwrap_err(),
            BoardError::Backend(_)
        ));
    }

    #[tokio::test]
    async fn comment_posts_body() {
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::ok(
            "https://github.com/smgglrs-ai/konro/issues/1#issuecomment-1",
        ))]);
        let scripted = Arc::new(runner);
        let b = GhBoard::new(scripted.clone());
        b.comment(&IssueRef::new("smgglrs-ai/konro", 1), "MILESTONE: landed")
            .await
            .unwrap();
        let argv = &scripted.calls()[0].1;
        assert!(argv.contains(&"comment".to_string()));
        assert!(argv.contains(&"1".to_string()));
        assert!(argv.contains(&"MILESTONE: landed".to_string()));
    }

    #[tokio::test]
    async fn get_issue_parses_real_shaped_fixture() {
        // Fixture trimmed from a real `gh issue view --json` payload
        // (structure preserved, bodies shortened).
        let fixture = include_str!("../../tests/fixtures/gh_issue_view_fixture.json");
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::ok(fixture))]);
        let b = board(runner);
        let issue = b
            .get_issue(&IssueRef::new("smgglrs-ai/konro", 1))
            .await
            .unwrap();
        assert_eq!(issue.number, 1);
        assert_eq!(issue.state, IssueState::Open);
        assert!(issue.title.starts_with("The agent-runtime adapters"));
        // The real payload has no labels — kept faithful. Label parsing
        // is covered by the synthetic-payload test below.
        assert!(issue.labels.is_empty());
        assert_eq!(issue.comments.len(), 2);
        assert_eq!(issue.comments[0].author.as_deref(), Some("fabiendupont"));
        assert_eq!(issue.comments[1].author, None);
    }

    #[tokio::test]
    async fn get_issue_parses_labels_from_synthetic_payload() {
        // The org board barely uses labels, so the real-shape fixtures
        // carry none; this synthetic payload covers the label path.
        let payload = serde_json::json!({
            "number": 7,
            "title": "Labeled",
            "body": "",
            "state": "CLOSED",
            "labels": [
                {"name": "epic", "id": 1, "description": null},
                {"name": "wave-2", "id": 2, "description": null}
            ],
            "url": "https://github.com/smgglrs-ai/konro/issues/7",
            "comments": []
        })
        .to_string();
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::ok(payload))]);
        let b = board(runner);
        let issue = b
            .get_issue(&IssueRef::new("smgglrs-ai/konro", 7))
            .await
            .unwrap();
        assert_eq!(issue.labels, vec!["epic", "wave-2"]);
        assert_eq!(issue.state, IssueState::Closed);
    }

    #[tokio::test]
    async fn get_issue_missing_is_not_found() {
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::fail(
            "GraphQL: Could not resolve to an issue.",
        ))]);
        let b = board(runner);
        assert!(matches!(
            b.get_issue(&IssueRef::new("smgglrs-ai/konro", 999))
                .await
                .unwrap_err(),
            BoardError::NotFound(_)
        ));
    }

    #[tokio::test]
    async fn list_open_parses_fixture_and_sets_limit() {
        let fixture = include_str!("../../tests/fixtures/gh_issue_list_fixture.json");
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::ok(fixture))]);
        let scripted = Arc::new(runner);
        let b = GhBoard::new(scripted.clone());
        let issues = b.list_open("smgglrs-ai/konro").await.unwrap();
        assert!(!issues.is_empty());
        assert!(issues.iter().all(|i| i.state == IssueState::Open));
        let argv = &scripted.calls()[0].1;
        assert!(argv.contains(&"--state".to_string()));
        assert!(argv.contains(&"open".to_string()));
        assert!(argv.contains(&"--limit".to_string()));
        assert!(argv.contains(&"1000".to_string()));
    }

    #[tokio::test]
    async fn close_calls_gh() {
        let runner = ScriptedRunner::new(vec![Ok(ProcessOutput::ok(
            "https://github.com/smgglrs-ai/konro/issues/3",
        ))]);
        let scripted = Arc::new(runner);
        let b = GhBoard::new(scripted.clone());
        b.close(&IssueRef::new("smgglrs-ai/konro", 3))
            .await
            .unwrap();
        let argv = &scripted.calls()[0].1;
        assert_eq!(argv[0], "issue");
        assert_eq!(argv[1], "close");
        assert!(argv.contains(&"3".to_string()));
    }

    #[tokio::test]
    async fn gh_spawn_failure_is_backend_error() {
        let runner = ScriptedRunner::new(vec![Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no gh",
        ))]);
        let b = board(runner);
        assert!(matches!(
            b.list_open("smgglrs-ai/konro").await.unwrap_err(),
            BoardError::Backend(_)
        ));
    }
}
