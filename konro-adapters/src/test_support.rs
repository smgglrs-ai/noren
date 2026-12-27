//! Test-only helpers shared across the adapters' unit tests.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;

use crate::cli::{CliRunner, ProcessOutput};

/// One recorded [`CliRunner`] call: `(program, argv, stdin)`.
pub type RecordedCall = (String, Vec<String>, Option<String>);

/// A [`CliRunner`] that records calls and replays scripted responses.
///
/// Responses are popped in call order. Each call is recorded as
/// `(program, argv, stdin)` for assertion.
pub struct ScriptedRunner {
    responses: Mutex<VecDeque<std::io::Result<ProcessOutput>>>,
    calls: Mutex<Vec<RecordedCall>>,
}

impl ScriptedRunner {
    /// Build a runner that will replay `responses` in order.
    pub fn new(responses: Vec<std::io::Result<ProcessOutput>>) -> Self {
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// The recorded calls so far, in order.
    pub fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl CliRunner for ScriptedRunner {
    async fn run(
        &self,
        program: &str,
        argv: &[&str],
        stdin: Option<&str>,
    ) -> std::io::Result<ProcessOutput> {
        self.calls.lock().unwrap().push((
            program.to_string(),
            argv.iter().map(|s| s.to_string()).collect(),
            stdin.map(|s| s.to_string()),
        ));
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("ScriptedRunner: no scripted response left"))
    }
}
