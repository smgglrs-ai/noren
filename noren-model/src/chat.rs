//! Chat completion types with tool use support.
//!
//! Provides the types for multi-turn conversation with tool calling,
//! compatible with the OpenAI chat completions API. These types are
//! backend-agnostic — any OpenAI-compatible API (vLLM, ollama, etc.)
//! can be used.
//!
//! # org #4 rung C: what is shared and what is domain
//!
//! The tool serde shapes ([`ToolCall`], [`FunctionCall`]) and the SSE
//! chunk parsing are the org's shared wire layer and come from the
//! `openai-wire` crate (tempura is the semantic authority; this crate
//! adds no leniency of its own). What stays local is deliberately
//! DOMAIN, not wire:
//!
//! - [`ChatRole`] and [`ChatMessage`]: the message type carries
//!   `images: Vec<ImageInput>` (noren's multimodal extension, which the
//!   shared wire type has no field for) and a typed role enum, with
//!   helper constructors; wire serialization happens at the build site
//!   (`openai.rs::serialize_message`).
//! - [`ChatToolDefinition`] and [`ToolChoice`]: the tool-choice enum is
//!   type-safe here (three variants, not a stringly-typed wire mode);
//!   the wire shape is built at the request site.
//! - [`ChatChunk`]/[`ToolCallDelta`]/[`ChatUsage`]: the backend-agnostic
//!   stream view shared with the Anthropic adapter (which is not OpenAI
//!   wire at all).
//!
//! ## The strict-vs-tolerant decision point (org #4), resolved (a)
//!
//! `parse_stream_chunk` used to crawl `serde_json::Value` tolerantly —
//! any payload parsed, missing fields became empty. It now parses
//! STRICTLY through `openai_wire::parse_data_payload` (fail-closed on
//! anything that is neither a complete `chat.completion.chunk` nor an
//! OpenAI error object). This is option (a) of the recorded decision
//! point, evidenced for the two backends this module names: vLLM and
//! ollama both emit complete-shaped chunks — every stream response
//! carries `id`/`object`/`created`/`model`/`choices` unconditionally
//! (vLLM: `ChatCompletionStreamResponse` in
//! `vllm/entrypoints/openai/chat_completion/protocol.py`, pydantic
//! required fields; ollama: `ChatCompletionChunk` in
//! `openai/openai.go`, Go non-pointer fields with no `omitempty`) and
//! both always emit `"type":"function"` on tool calls (vLLM:
//! `Literal["function"]`; ollama: `ToToolCalls`). The per-backend
//! corpus tests below pin those shapes. Unknown extra fields (ollama's
//! `system_fingerprint`/`timings`, vLLM's `stop_reason`) are ignored by
//! serde, as before. A backend that omits a required field now fails
//! closed with a loud error instead of silently yielding an empty
//! chunk — a deliberate, recorded strictness increase.

use crate::{ImageInput, ModelError};
use serde::{Deserialize, Serialize};

// The tool serde shapes are the shared wire types (org #4 rung C):
// field-identical to the local definitions they replace. Recorded
// delta: the local `ToolCall.call_type` carried
// `#[serde(default = "default_function_type")]` (tolerating a missing
// "type"); the shared type is strict — both evidenced backends always
// emit the field, and no noren code path deserializes a ToolCall
// without one (the response parsers hardcode "function").
pub use openai_wire::{FunctionCall, ToolCall};

// --- Message types ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: Option<String>,
    pub images: Vec<ImageInput>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::System,
            content: Some(content.into()),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            content: Some(content.into()),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: Some(content.into()),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn assistant_tool_calls(tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: None,
            images: Vec::new(),
            tool_calls,
            tool_call_id: None,
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Tool,
            content: Some(content.into()),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

// --- Tool types ---
//
// `ToolCall` + `FunctionCall` are re-exported from `openai_wire` above
// (the shared tool serde shapes). Their constructors are unchanged:
// `ToolCall { id, call_type: "function".to_string(), function:
// FunctionCall { name, arguments } }`.

#[derive(Debug, Clone)]
pub struct ChatToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
}

// --- Request ---

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub messages: Vec<ChatMessage>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub tools: Vec<ChatToolDefinition>,
    pub tool_choice: Option<ToolChoice>,
    /// JSON schema for structured output (Ollama `format` field).
    pub response_format: Option<serde_json::Value>,
}

// --- Response (non-streaming) ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    Refusal,
}

impl FinishReason {
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        match s {
            "stop" => Self::Stop,
            "length" => Self::Length,
            "tool_calls" => Self::ToolCalls,
            "refusal" => Self::Refusal,
            _ => Self::Stop,
        }
    }

    pub fn is_refusal(&self) -> bool {
        matches!(self, Self::Refusal)
    }
}

#[derive(Debug, Clone)]
pub struct ChatResponse {
    pub message: ChatMessage,
    pub finish_reason: FinishReason,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
    /// Reasoning trace from thinking models (GLM/Qwen/deepseek-style
    /// `reasoning_content`). Parsed by the OpenAI-compat backend and
    /// mapped to a Responses `ReasoningItem` so the trace survives
    /// the seam instead of being silently dropped.
    pub reasoning_content: Option<String>,
}

// --- Streaming ---

#[derive(Debug, Clone)]
pub struct ChatChunk {
    pub delta_content: Option<String>,
    pub delta_tool_calls: Vec<ToolCallDelta>,
    pub finish_reason: Option<FinishReason>,
    pub usage: Option<ChatUsage>,
}

#[derive(Debug, Clone)]
pub struct ToolCallDelta {
    pub index: usize,
    pub id: Option<String>,
    pub function_name: Option<String>,
    pub arguments_delta: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChatUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
}

/// Parse a single SSE data chunk from a streaming chat completion response.
///
/// Strict and fail-closed (org #4 rung C, option (a)): the payload must
/// be a complete `chat.completion.chunk` or an OpenAI-style error object;
/// anything else is an error, never a silently-empty chunk. See the
/// module docs for the per-backend evidence and the corpus tests.
pub fn parse_stream_chunk(json_str: &str) -> Result<ChatChunk, ModelError> {
    match openai_wire::parse_data_payload(json_str) {
        Ok(openai_wire::SseItem::Chunk(chunk)) => Ok(chat_chunk_from_wire(chunk)),
        Ok(openai_wire::SseItem::Error(e)) => Err(ModelError::Api(format!(
            "stream error ({}): {}",
            e.error.error_type, e.error.message
        ))),
        // parse_data_payload never yields SseItem::Done (that is the SSE
        // line layer's marker); anything left is malformed data.
        Ok(openai_wire::SseItem::Done) => Err(ModelError::Api(
            "unexpected [DONE] marker in chunk payload".into(),
        )),
        Err(e) => Err(ModelError::Api(format!("invalid stream chunk: {e}"))),
    }
}

fn chat_chunk_from_wire(chunk: openai_wire::ChatCompletionChunk) -> ChatChunk {
    let choice = chunk.choices.first();
    ChatChunk {
        delta_content: choice.and_then(|c| c.delta.content.clone()),
        delta_tool_calls: choice
            .map(|c| {
                c.delta
                    .tool_calls
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|tc| ToolCallDelta {
                        index: tc.index as usize,
                        id: tc.id,
                        function_name: tc.function.name,
                        arguments_delta: tc.function.arguments,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        finish_reason: choice
            .and_then(|c| c.finish_reason.clone())
            .map(|fr| FinishReason::from_str(&fr)),
        usage: chunk.usage.map(|u| ChatUsage {
            prompt_tokens: u.prompt_tokens,
            completion_tokens: u.completion_tokens,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- org #4 rung C: the per-backend stream corpus -------------------
    //
    // Every fixture below is backend-shaped, derived from the emitting
    // code (cited per fixture), pinning option (a) of the strict-vs-
    // tolerant decision point: both evidenced backends emit complete
    // chunks (id/object/created/model/choices always present; tool
    // calls always carry "type":"function"; usage complete when sent).
    // The old synthetic minimal fixtures ("choices" alone) are gone —
    // those shapes are not emitted by vLLM or ollama and now fail
    // closed by design (see parse_chunk_missing_required_fields).

    /// ollama first/middle chunk: `toChunk` in `openai/openai.go` —
    /// non-pointer fields (id/object/created/model) carry no omitempty
    /// so they always serialize; `system_fingerprint` is stamped
    /// "fp_ollama"; the `reasoning` delta field (ollama's name for
    /// reasoning text, not OpenAI's `reasoning_content`) is an unknown
    /// field to the shared parser and is ignored, exactly as the
    /// tolerant parser ignored it.
    #[test]
    fn parse_chunk_ollama_content() {
        let json = r#"{"id":"chatcmpl-357","object":"chat.completion.chunk","created":1766600000,"model":"qwen3:8b","system_fingerprint":"fp_ollama","choices":[{"index":0,"delta":{"role":"assistant","content":"Hello","reasoning":"thinking..."},"finish_reason":null}]}"#;
        let chunk = parse_stream_chunk(json).unwrap();
        assert_eq!(chunk.delta_content, Some("Hello".to_string()));
        assert!(chunk.delta_tool_calls.is_empty());
        assert!(chunk.finish_reason.is_none());
        assert!(chunk.usage.is_none());
    }

    /// ollama finish chunk: `FinishChunk` in `openai/openai.go` — a
    /// dedicated finish chunk with a truly empty delta `{}` (their
    /// Delta fields are all omitempty) and the remapped done reason.
    #[test]
    fn parse_chunk_ollama_finish() {
        let json = r#"{"id":"chatcmpl-357","object":"chat.completion.chunk","created":1766600000,"model":"qwen3:8b","system_fingerprint":"fp_ollama","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#;
        let chunk = parse_stream_chunk(json).unwrap();
        assert!(chunk.delta_content.is_none());
        assert_eq!(chunk.finish_reason, Some(FinishReason::Stop));
    }

    /// ollama tool-call start: `ToToolCalls` in `openai/openai.go` —
    /// ID/Index/Type/Function all serialize; Type is always "function".
    #[test]
    fn parse_chunk_ollama_tool_call_start() {
        let json = r#"{"id":"chatcmpl-357","object":"chat.completion.chunk","created":1766600000,"model":"qwen3:8b","system_fingerprint":"fp_ollama","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"id":"call_abc","index":0,"type":"function","function":{"name":"get_weather","arguments":"{\"city\":\"Paris\"}"}}]},"finish_reason":null}]}"#;
        let chunk = parse_stream_chunk(json).unwrap();
        assert!(chunk.delta_content.is_none());
        assert_eq!(chunk.delta_tool_calls.len(), 1);
        assert_eq!(chunk.delta_tool_calls[0].index, 0);
        assert_eq!(chunk.delta_tool_calls[0].id, Some("call_abc".to_string()));
        assert_eq!(
            chunk.delta_tool_calls[0].function_name,
            Some("get_weather".to_string())
        );
        assert_eq!(
            chunk.delta_tool_calls[0].arguments_delta,
            Some("{\"city\":\"Paris\"}".to_string())
        );
    }

    /// vLLM arguments-delta continuation chunk: the streaming tool-call
    /// arg deltas carry only index+function.arguments (id/type appear on
    /// the opening chunk; the shared ChunkToolCall has both optional).
    /// Shape per vLLM's DeltaMessage tool_calls emission
    /// (`vllm/entrypoints/openai/chat_completion/serving.py` argument
    /// streaming), the same shape the openai-wire golden corpus pins
    /// from tempura.
    #[test]
    fn parse_chunk_vllm_tool_call_arguments() {
        let json = r#"{"id":"chatcmpl-vllm-1","object":"chat.completion.chunk","created":1766600000,"model":"meta-llama/Llama-3.1-8B-Instruct","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"loc"}}]},"finish_reason":null}]}"#;
        let chunk = parse_stream_chunk(json).unwrap();
        assert_eq!(chunk.delta_tool_calls.len(), 1);
        assert_eq!(
            chunk.delta_tool_calls[0].arguments_delta,
            Some("{\"loc".to_string())
        );
        assert!(chunk.delta_tool_calls[0].id.is_none());
    }

    /// vLLM usage-tail chunk: with stream_options.include_usage the
    /// final chunk carries `"choices":[]` (present but EMPTY — the
    /// strict parser requires the field, the empty vec is valid) plus
    /// the complete usage object (UsageInfo: prompt/completion/total
    /// all required pydantic fields). ollama's Usage is the same
    /// complete triple (Go non-pointer fields).
    #[test]
    fn parse_chunk_vllm_usage_tail() {
        let json = r#"{"id":"chatcmpl-vllm-1","object":"chat.completion.chunk","created":1766600000,"model":"meta-llama/Llama-3.1-8B-Instruct","choices":[],"usage":{"prompt_tokens":10,"completion_tokens":8,"total_tokens":18}}"#;
        let chunk = parse_stream_chunk(json).unwrap();
        assert!(chunk.delta_content.is_none());
        assert!(chunk.delta_tool_calls.is_empty());
        assert!(chunk.finish_reason.is_none());
        let usage = chunk.usage.unwrap();
        assert_eq!(usage.prompt_tokens, 10);
        assert_eq!(usage.completion_tokens, 8);
    }

    #[test]
    fn parse_chunk_finish_reason_tool_calls() {
        let json = r#"{"id":"chatcmpl-357","object":"chat.completion.chunk","created":1766600000,"model":"qwen3:8b","system_fingerprint":"fp_ollama","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#;
        let chunk = parse_stream_chunk(json).unwrap();
        assert_eq!(chunk.finish_reason, Some(FinishReason::ToolCalls));
    }

    #[test]
    fn parse_chunk_empty_delta() {
        let json = r#"{"id":"chatcmpl-vllm-1","object":"chat.completion.chunk","created":1766600000,"model":"m","choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}"#;
        let chunk = parse_stream_chunk(json).unwrap();
        assert!(chunk.delta_content.is_none());
        assert!(chunk.delta_tool_calls.is_empty());
        assert!(chunk.finish_reason.is_none());
    }

    /// Mid-stream engine failures emit an OpenAI-style error object
    /// instead of a chunk (both backends). The tolerant parser silently
    /// swallowed these as empty chunks; the strict parse surfaces them
    /// as ModelError — fail-closed.
    #[test]
    fn parse_chunk_error_object_fails_closed() {
        let json = r#"{"error":{"message":"model overloaded","type":"server_error","code":"model_overloaded"}}"#;
        let err = parse_stream_chunk(json).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("model overloaded"), "got: {msg}");
    }

    #[test]
    fn parse_chunk_malformed_rejected_fail_closed() {
        assert!(parse_stream_chunk("not json at all").is_err());
        // a JSON object that is neither a chunk nor an error object
        assert!(parse_stream_chunk(r#"{"foo": 1}"#).is_err());
    }

    /// THE strictness pin: the old tolerant parser accepted chunks that
    /// omit id/object/created/model (its own tests used such fixtures —
    /// no real backend emits them). The strict parse rejects them.
    #[test]
    fn parse_chunk_missing_required_fields_rejected() {
        // The pre-port fixture shape: {"choices":[{"delta":{"content":"Hello"},"index":0}]}
        assert!(
            parse_stream_chunk(r#"{"choices":[{"delta":{"content":"Hello"},"index":0}]}"#).is_err()
        );
        // usage missing total_tokens (the pre-port fixture shape) is
        // not emitted by either backend — rejected.
        assert!(parse_stream_chunk(
            r#"{"id":"a","object":"chat.completion.chunk","created":0,"model":"m","choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#
        )
        .is_err());
    }

    #[test]
    fn parse_chunk_finish_reason_stop() {
        // ollama FinishChunk shape (see parse_chunk_ollama_finish).
        let json = r#"{"id":"chatcmpl-357","object":"chat.completion.chunk","created":1766600000,"model":"qwen3:8b","system_fingerprint":"fp_ollama","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#;
        let chunk = parse_stream_chunk(json).unwrap();
        assert_eq!(chunk.finish_reason, Some(FinishReason::Stop));
    }

    #[test]
    fn parse_chunk_with_usage() {
        // Complete usage triple (both backends always emit all three
        // fields; see parse_chunk_vllm_usage_tail).
        let json = r#"{"id":"chatcmpl-357","object":"chat.completion.chunk","created":1766600000,"model":"qwen3:8b","system_fingerprint":"fp_ollama","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#;
        let chunk = parse_stream_chunk(json).unwrap();
        let usage = chunk.usage.unwrap();
        assert_eq!(usage.prompt_tokens, 10);
        assert_eq!(usage.completion_tokens, 5);
    }

    // --- ChatMessage constructors ---

    #[test]
    fn message_constructors() {
        let sys = ChatMessage::system("You are helpful");
        assert_eq!(sys.role, ChatRole::System);
        assert_eq!(sys.content, Some("You are helpful".to_string()));

        let user = ChatMessage::user("Hello");
        assert_eq!(user.role, ChatRole::User);

        let asst = ChatMessage::assistant("Hi there");
        assert_eq!(asst.role, ChatRole::Assistant);
        assert!(asst.tool_calls.is_empty());

        let tc = ChatMessage::assistant_tool_calls(vec![ToolCall {
            id: "call_1".to_string(),
            call_type: "function".to_string(),
            function: FunctionCall {
                name: "get_weather".to_string(),
                arguments: "{}".to_string(),
            },
        }]);
        assert!(tc.content.is_none());
        assert_eq!(tc.tool_calls.len(), 1);

        let result = ChatMessage::tool_result("call_1", "sunny");
        assert_eq!(result.role, ChatRole::Tool);
        assert_eq!(result.tool_call_id, Some("call_1".to_string()));
    }
}
