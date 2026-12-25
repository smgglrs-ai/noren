//! Live-path tests for the gh board backend — `#[ignore]`-gated.
//!
//! These prove the argv/parse contract against the real `gh` binary
//! and the real board. They are READ-ONLY: `get_issue` and `list_open`
//! against `smgglrs-ai/konro`. No test ever writes to the org board —
//! the write paths are exercised against scripted fixtures, and the
//! first real writes are the dogfood wave itself (graduation step 2).
//!
//! Run manually (needs `gh` on PATH with a valid token):
//!
//! ```sh
//! cargo test -p konro-adapters --test gh_live -- --ignored
//! ```

use konro_adapters::TokioCliRunner;
use konro_adapters::board::{Board, BoardError, GhBoard, IssueRef, IssueState};

use std::sync::Arc;

#[tokio::test]
#[ignore = "live gh: requires network + token; run manually with --ignored"]
async fn live_get_issue_reads_the_board() {
    let board = GhBoard::new(Arc::new(TokioCliRunner));
    let issue = board
        .get_issue(&IssueRef::new("smgglrs-ai/konro", 1))
        .await
        .expect("konro #1 is readable");
    assert_eq!(issue.number, 1);
    assert_eq!(issue.state, IssueState::Open);
    assert!(issue.url.contains("konro/issues/1"));
    assert!(
        !issue.comments.is_empty(),
        "konro #1 carries the design-doc and milestone comments"
    );
}

#[tokio::test]
#[ignore = "live gh: requires network + token; run manually with --ignored"]
async fn live_list_open_enumerates_the_board() {
    let board = GhBoard::new(Arc::new(TokioCliRunner));
    let issues = board.list_open("smgglrs-ai/konro").await.unwrap();
    assert!(
        issues.iter().any(|i| i.number == 1),
        "konro #1 is open on the board"
    );
}

#[tokio::test]
#[ignore = "live gh: requires network + token; run manually with --ignored"]
async fn live_get_missing_issue_is_not_found() {
    let board = GhBoard::new(Arc::new(TokioCliRunner));
    let err = board
        .get_issue(&IssueRef::new("smgglrs-ai/konro", 999_999_999))
        .await
        .unwrap_err();
    assert!(matches!(err, BoardError::NotFound(_)));
}
