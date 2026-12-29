//! Bridges between standalone `noren-safety` types and noren workspace types.

use noren_model::{ClassifyRequest, ModelBackend};
use std::sync::Arc;

/// Convert standalone `Confidentiality` to the noren-protocol version.
pub fn to_protocol_confidentiality(
    c: noren_safety::Confidentiality,
) -> noren_protocol::label::Confidentiality {
    match c {
        noren_safety::Confidentiality::Public => noren_protocol::label::Confidentiality::Public,
        noren_safety::Confidentiality::Sensitive => {
            noren_protocol::label::Confidentiality::Sensitive
        }
        noren_safety::Confidentiality::Pii => noren_protocol::label::Confidentiality::Pii,
        noren_safety::Confidentiality::Secret => noren_protocol::label::Confidentiality::Secret,
    }
}

/// Convert noren-protocol `Confidentiality` to the standalone version.
pub fn from_protocol_confidentiality(
    c: noren_protocol::label::Confidentiality,
) -> noren_safety::Confidentiality {
    match c {
        noren_protocol::label::Confidentiality::Public => noren_safety::Confidentiality::Public,
        noren_protocol::label::Confidentiality::Sensitive => {
            noren_safety::Confidentiality::Sensitive
        }
        noren_protocol::label::Confidentiality::Pii => noren_safety::Confidentiality::Pii,
        noren_protocol::label::Confidentiality::Secret => noren_safety::Confidentiality::Secret,
    }
}

/// Wraps a `noren_model::ModelBackend` as a `noren_safety::Classifier`.
pub struct ClassifierBridge {
    backend: Arc<dyn ModelBackend>,
}

impl ClassifierBridge {
    pub fn new(backend: Arc<dyn ModelBackend>) -> Self {
        Self { backend }
    }
}

impl noren_safety::Classifier for ClassifierBridge {
    fn classify<'a>(
        &'a self,
        text: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<noren_safety::ClassifyOutput, noren_safety::ClassifyError>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            let request = ClassifyRequest {
                text: text.to_string(),
            };
            match self.backend.classify(&request).await {
                Ok(response) => Ok(noren_safety::ClassifyOutput {
                    labels: response
                        .labels
                        .into_iter()
                        .map(|l| noren_safety::ClassifyLabel {
                            label: l.label,
                            score: l.score,
                        })
                        .collect(),
                }),
                Err(e) => Err(noren_safety::ClassifyError::Inference(e.to_string())),
            }
        })
    }

    /// Forward the backend's measured character budget so the ML
    /// filters size their sub-windows to what the tokenizer actually
    /// accepts (a 3-chars/token heuristic undercounts CJK-dense
    /// text). Falls back to the `Classifier` default heuristic when
    /// the backend does not report one.
    fn max_input_chars(&self) -> usize {
        self.backend
            .max_input_chars()
            .unwrap_or_else(|| self.max_input_tokens().saturating_mul(3))
    }
}
