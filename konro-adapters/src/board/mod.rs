//! The board: GitHub issues as the durable inter-agent bus.
//!
//! The runbook's star-to-tree conversion rides on the board being the
//! record: children post results to issues as they complete ("record as
//! you go"), parents integrate board state instead of report streams.
//! The [`GhBoard`] backend speaks to GitHub through the `gh` CLI — the
//! same surface the personas' tool grants name — behind a [`CliRunner`]
//! seam, so tests never need the network or a token. An unrun harness
//! is a vacuous pass; a networked one in CI is a flaky gate: live-path
//! tests exist behind `#[ignore]` and run only when invoked
//! deliberately.
//!
//! Dependency edges (the wave planner's input: "the board's unblocked
//! issues") live in issue prose as a small grammar, parsed by
//! [`dependency_edges`]:
//!
//! ```text
//! Depends on #12        /  depends-on: #12  /  blocked by #12
//! Depends on:           (a line; then a list)
//!   - #12
//!   - #13
//! ```

use async_trait::async_trait;
use thiserror::Error;

pub mod gh_board;

pub use gh_board::GhBoard;

/// A reference to an issue on the board: `owner/repo` + number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRef {
    /// Repository in `owner/name` form.
    pub repo: String,
    /// Issue number.
    pub number: u64,
}

impl IssueRef {
    /// Reference an issue in `owner/name`.
    pub fn new(repo: &str, number: u64) -> Self {
        Self {
            repo: repo.to_string(),
            number,
        }
    }
}

/// A new issue to create.
#[derive(Debug, Clone)]
pub struct NewIssue {
    /// Title (non-empty).
    pub title: String,
    /// Body prose (may carry dependency-edge markers).
    pub body: String,
    /// Labels to apply.
    pub labels: Vec<String>,
}

/// Issue state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueState {
    /// Open.
    Open,
    /// Closed.
    Closed,
}

impl IssueState {
    /// Parse gh's `--json state` values ("OPEN"/"CLOSED").
    pub fn from_gh(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "OPEN" => Some(Self::Open),
            "CLOSED" => Some(Self::Closed),
            _ => None,
        }
    }
}

/// A comment on an issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardComment {
    /// Author login (GitHub ghosts delete to `None`).
    pub author: Option<String>,
    /// Comment body.
    pub body: String,
    /// Creation timestamp (gh's ISO-8601 string, when present).
    pub created_at: Option<String>,
}

/// An issue on the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardIssue {
    /// Issue number.
    pub number: u64,
    /// Title.
    pub title: String,
    /// Body prose.
    pub body: String,
    /// Open/closed.
    pub state: IssueState,
    /// Labels.
    pub labels: Vec<String>,
    /// Web URL.
    pub url: String,
    /// Comments (filled by [`Board::get_issue`]).
    pub comments: Vec<BoardComment>,
}

/// Board failures.
#[derive(Debug, Error)]
pub enum BoardError {
    /// The `gh` invocation failed (spawn error, non-zero exit).
    #[error("board backend failure: {0}")]
    Backend(String),
    /// The issue does not exist.
    #[error("issue not found: {0}")]
    NotFound(String),
    /// gh's JSON output could not be parsed.
    #[error("could not parse board payload: {0}")]
    Parse(String),
    /// The request itself is invalid (empty title, missing repo).
    #[error("invalid board request: {0}")]
    Invalid(String),
}

/// The board: issues, comments, state.
#[async_trait]
pub trait Board: Send + Sync {
    /// Create an issue; returns its reference.
    async fn create_issue(&self, repo: &str, req: &NewIssue) -> Result<IssueRef, BoardError>;

    /// Comment on an issue — the "record as you go" write.
    async fn comment(&self, issue: &IssueRef, body: &str) -> Result<(), BoardError>;

    /// Read one issue with its comments — the parent's integration read.
    async fn get_issue(&self, issue: &IssueRef) -> Result<BoardIssue, BoardError>;

    /// All open issues in a repo, newest-first as gh returns them.
    async fn list_open(&self, repo: &str) -> Result<Vec<BoardIssue>, BoardError>;

    /// Close an issue (task done / blocker recorded and resolved).
    async fn close(&self, issue: &IssueRef) -> Result<(), BoardError>;
}

/// Parse the dependency-edge grammar out of an issue body: the numbers
/// this issue depends on (its blockers), in order of appearance,
/// deduplicated.
///
/// Recognized forms, case-insensitive, `-`/space both accepted:
/// `depends on #N`, `depends-on: #N`, `blocked by #N`, `blocked-by: #N`;
/// plus the list form — a line reading `depends on:` (or the other
/// keywords) followed by lines of `- #N` / `* #N`.
pub fn dependency_edges(body: &str) -> Vec<u64> {
    use regex_lite::Regex;
    use std::collections::HashSet;

    let inline = Regex::new(r"(?i)(?:depends[\s-]+on|blocked[\s-]+by)[:\s]*#(\d+)").unwrap();
    let list_header = Regex::new(r"(?i)^\s*(?:depends[\s-]+on|blocked[\s-]+by):\s*$").unwrap();
    let list_item = Regex::new(r"^\s*[-*]\s*#(\d+)\s*$").unwrap();

    let mut edges: Vec<u64> = Vec::new();
    let mut seen: HashSet<u64> = HashSet::new();
    let mut in_list = false;

    for line in body.lines() {
        // All inline matches on a line, left to right.
        let mut matched_inline = false;
        for caps in inline.captures_iter(line) {
            matched_inline = true;
            if let Ok(n) = caps[1].parse::<u64>()
                && seen.insert(n)
            {
                edges.push(n);
            }
        }
        if matched_inline {
            in_list = false;
            continue;
        }
        if list_header.is_match(line) {
            in_list = true;
            continue;
        }
        if in_list && let Some(caps) = list_item.captures(line) {
            if let Ok(n) = caps[1].parse::<u64>()
                && seen.insert(n)
            {
                edges.push(n);
            }
            continue;
        }
        if !line.trim().is_empty() {
            // Prose (or anything else) ends the list context.
            in_list = false;
        }
    }
    edges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_forms_all_recognized() {
        let body = "Depends on #12.\nAlso depends-on: #13.\nFinally blocked by #14.";
        assert_eq!(dependency_edges(body), vec![12, 13, 14]);
    }

    #[test]
    fn case_and_spacing_variants() {
        let body = "depends on #1\ndepends  on   #2\nBLOCKED-BY: #3\nblocked    by #4";
        assert_eq!(dependency_edges(body), vec![1, 2, 3, 4]);
    }

    #[test]
    fn list_form_is_recognized() {
        let body = "This task needs the others first.\n\nDepends on:\n- #21\n* #22\n- #23\n\nThen work proceeds.";
        assert_eq!(dependency_edges(body), vec![21, 22, 23]);
    }

    #[test]
    fn duplicates_deduplicated() {
        let body = "Depends on #5. Depends on #5 again. depends-on: #5";
        assert_eq!(dependency_edges(body), vec![5]);
    }

    #[test]
    fn no_edges_is_empty() {
        let body = "A task with no dependencies. The word depends alone is not an edge. Neither is #7 alone.";
        assert!(dependency_edges(body).is_empty());
    }

    #[test]
    fn list_context_ends_at_prose() {
        let body = "Depends on:\n- #31\nprose line interrupts\n- #99";
        // #99 is not in the list (the header's context ended).
        assert_eq!(dependency_edges(body), vec![31]);
    }

    #[test]
    fn fixture_body_carries_edges() {
        // The structure-preserving fixture (trimmed from a real gh
        // payload) uses the grammar.
        let fixture = include_str!("../../tests/fixtures/gh_issue_view_fixture.json");
        let issue: serde_json::Value = serde_json::from_str(fixture).unwrap();
        assert_eq!(
            dependency_edges(issue["body"].as_str().unwrap()),
            vec![2, 3]
        );
    }

    #[test]
    fn issue_state_parses_gh_values() {
        assert_eq!(IssueState::from_gh("OPEN"), Some(IssueState::Open));
        assert_eq!(IssueState::from_gh("CLOSED"), Some(IssueState::Closed));
        assert_eq!(IssueState::from_gh("merged"), None);
    }
}
