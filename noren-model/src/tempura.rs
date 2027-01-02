//! Tempura serving backend — the org's own inference engine consumed
//! through noren (S9 rung 1; roadmap G4's loop closure: dashi trains,
//! tempura serves, noren deploys agents over it).
//!
//! tempura serves the OpenAI-compatible API whose wire shapes the
//! org's shared `openai-wire` crate defines — tempura is that crate's
//! SEMANTIC AUTHORITY (org #4 rung A) — so unlike [`OpenAiBackend`]
//! (hand-built minimal bodies for ARBITRARY OpenAI-compatible
//! servers), this adapter speaks the STRICT typed wire end to end:
//! requests serialize through `openai_wire::ChatCompletionRequest`
//! and responses parse through `openai_wire::ChatCompletionResponse`,
//! failing closed on shape divergence. Divergence here is a seam bug
//! to fix on one side or the other — never a compatibility case to
//! paper over.
//!
//! Semantic notes (tempura is the authority):
//! - Unset `max_tokens`/`temperature` serialize tempura's own wire
//!   defaults (256 / 1.0) — byte-equal to what tempura's parser
//!   derives for an omitted field.
//! - `reasoning_content` (tempura's thinking-model field) maps to a
//!   Responses [`ReasoningItem`] so reasoning survives the seam.
//! - The response `id` is tempura's own — the serving layer's
//!   identity, not a client-side fabrication.
//! - Image inputs fail closed: tempura is text-only and the shared
//!   wire message carries no image parts.
//! - No retry: the endpoint is in-perimeter serving, and a
//!   connection failure is a wiring failure that must surface, not a
//!   transient remote-API hiccup to paper over (the contrast with
//!   [`OpenAiBackend`]'s `send_with_retry`, which exists for remote
//!   provider APIs).
//!
//! Rung-1 scope: `respond()` + `generate()`. Streaming
//! (`respond_stream`) and embeddings are the follow-up rungs; the
//! trait defaults fail closed (`NotLoaded`) until then.

use crate::chat::{ChatMessage, ChatRequest, ChatRole, ToolChoice};
use crate::{
    CreateResponseRequest, FunctionCallItem, GenerateRequest, GenerateResponse, InputContent,
    ItemStatus, Locality, MessageItem, ModelBackend, ModelError, ModelResponse, OutputItem,
    ReasoningItem, ResponseStatus,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

// `Usage` rides the responses module (not the crate-root re-export
// list); one qualified import keeps it consistent with lib.rs's own
// `chat_to_responses`.
use crate::responses::Usage;

/// Backend over a live `tempura serve` instance's HTTP API.
///
/// `base_url` is the serve root including the version prefix (e.g.
/// `http://fishtank.home.local:8080/v1`) — the same convention
/// [`OpenAiBackend`] uses, so config entries differ only in
/// `runtime = "tempura"`.
pub struct TempuraBackend {
    client: reqwest::Client,
    base_url: String,
    model: String,
    api_key: Option<String>,
    locality: Locality,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    context_window: Option<u32>,
}

impl TempuraBackend {
    /// Create a backend over a tempura serve instance.
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
        locality: Locality,
    ) -> Self {
        Self {
            client: crate::openai::tls_aware_client(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            api_key,
            locality,
            cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            context_window: None,
        }
    }

    /// Set the context window size from model card metadata.
    pub fn with_context_window(mut self, tokens: u32) -> Self {
        self.context_window = Some(tokens);
        self
    }

    /// Returns the locality of this backend.
    pub fn locality(&self) -> &Locality {
        &self.locality
    }

    fn auth_header(&self) -> Option<(&str, String)> {
        self.api_key
            .as_ref()
            .map(|key| ("Authorization", format!("Bearer {key}")))
    }

    /// Translate noren's internal chat request to the strict typed
    /// wire request. Message ordering, tool history, and tool_choice
    /// modes come from `chat` (the well-tested `responses_to_chat`
    /// translation); the typed response_format maps from the
    /// Responses request's own `text.format` (the internal
    /// ChatRequest's Value convention is a loose-path artifact).
    fn to_wire_request(
        req: &CreateResponseRequest,
        chat: &ChatRequest,
        model: &str,
    ) -> Result<openai_wire::ChatCompletionRequest, ModelError> {
        let mut messages = Vec::with_capacity(chat.messages.len());
        for msg in &chat.messages {
            messages.push(to_wire_message(msg)?);
        }

        let tools = if chat.tools.is_empty() {
            None
        } else {
            Some(
                chat.tools
                    .iter()
                    .map(|t| openai_wire::ToolDefinition {
                        tool_type: "function".to_string(),
                        function: openai_wire::FunctionDefinition {
                            name: t.name.clone(),
                            description: Some(t.description.clone()),
                            parameters: Some(t.parameters.clone()),
                        },
                    })
                    .collect::<Vec<_>>(),
            )
        };

        let tool_choice = chat.tool_choice.as_ref().map(|tc| match tc {
            ToolChoice::Auto => openai_wire::ToolChoice::Mode("auto".to_string()),
            ToolChoice::None => openai_wire::ToolChoice::Mode("none".to_string()),
            ToolChoice::Required => openai_wire::ToolChoice::Mode("required".to_string()),
        });

        let response_format =
            req.text
                .as_ref()
                .and_then(|t| t.format.as_ref())
                .and_then(|f| match f {
                    noren_responses::ResponseFormat::Text => None,
                    noren_responses::ResponseFormat::JsonObject => {
                        Some(openai_wire::ResponseFormat {
                            format_type: "json_object".to_string(),
                            json_schema: None,
                        })
                    }
                    noren_responses::ResponseFormat::JsonSchema { name, schema, .. } => {
                        Some(openai_wire::ResponseFormat {
                            format_type: "json_schema".to_string(),
                            json_schema: Some(openai_wire::JsonSchemaSpec {
                                name: name.clone(),
                                schema: Some(schema.clone()),
                            }),
                        })
                    }
                });

        Ok(openai_wire::ChatCompletionRequest {
            model: model.to_string(),
            messages,
            // Unset limits serialize tempura's own wire defaults —
            // the authority's semantics, made explicit on the wire.
            max_tokens: chat
                .max_tokens
                .unwrap_or_else(openai_wire::types::default_max_tokens),
            temperature: chat
                .temperature
                .unwrap_or_else(openai_wire::types::default_temperature),
            top_p: None,
            stream: false,
            presence_penalty: None,
            frequency_penalty: None,
            logprobs: None,
            top_logprobs: None,
            stop: None,
            n: openai_wire::types::default_n(),
            response_format,
            timeout_secs: None,
            tools,
            tool_choice,
            stream_options: None,
            seed: None,
            cache_salt: None,
            top_k: None,
            min_p: None,
            typical_p: None,
            repeat_penalty: None,
            penalty_last_n: None,
            mirostat: None,
            mirostat_tau: None,
            mirostat_eta: None,
            logit_bias: None,
            dry_multiplier: None,
            dry_base: None,
            dry_allowed_length: None,
            enable_thinking: None,
            reasoning_effort: None,
        })
    }

    /// Convert the strict wire response to noren's Responses format.
    ///
    /// Mirrors `chat_to_responses`' status mapping; adds the mappings
    /// tempura's wire makes possible: `reasoning_content` →
    /// [`ReasoningItem`], and the serving layer's own response id.
    fn wire_to_responses(
        wire: &openai_wire::ChatCompletionResponse,
    ) -> Result<ModelResponse, ModelError> {
        let choice = wire
            .choices
            .first()
            .ok_or_else(|| ModelError::Api("tempura response carried no choices".to_string()))?;

        let mut output: Vec<OutputItem> = Vec::new();

        if let Some(reasoning) = choice.message.reasoning_content.as_ref() {
            output.push(OutputItem::Reasoning(ReasoningItem {
                id: None,
                summary: vec![InputContent::text(reasoning.clone())],
                content: None,
                encrypted_content: None,
                status: Some(ItemStatus::Completed),
            }));
        }

        for tc in choice.message.tool_calls.iter().flatten() {
            output.push(OutputItem::FunctionCall(FunctionCallItem {
                id: Some(tc.id.clone()),
                call_id: tc.id.clone(),
                name: tc.function.name.clone(),
                arguments: tc.function.arguments.clone(),
                status: Some(ItemStatus::Completed),
            }));
        }

        if let Some(text) = choice.message.content.as_ref() {
            if !text.is_empty() || output.is_empty() {
                output.push(OutputItem::Message(MessageItem::assistant(text.clone())));
            }
        }

        let status = match choice.finish_reason.as_str() {
            "length" => ResponseStatus::Incomplete,
            _ => ResponseStatus::Completed,
        };

        Ok(ModelResponse {
            id: wire.id.clone(),
            object: "response".to_string(),
            created_at: Some(wire.created),
            completed_at: Some(wire.created),
            status,
            model: Some(wire.model.clone()),
            output,
            usage: Some(Usage {
                input_tokens: wire.usage.prompt_tokens,
                output_tokens: wire.usage.completion_tokens,
                total_tokens: wire.usage.total_tokens,
                input_tokens_details: None,
                output_tokens_details: None,
            }),
            error: None,
            previous_response_id: None,
            instructions: None,
            tools: Vec::new(),
            tool_choice: None,
            text: None,
            reasoning: None,
            truncation: None,
            temperature: None,
            max_output_tokens: None,
            metadata: std::collections::HashMap::new(),
            incomplete_details: None,
            extra: std::collections::HashMap::new(),
        })
    }
}

/// Map one internal chat message to the strict wire message.
fn to_wire_message(msg: &ChatMessage) -> Result<openai_wire::ChatMessage, ModelError> {
    let plain = |role: &str, content: Option<&str>| openai_wire::ChatMessage {
        role: role.to_string(),
        content: content.map(String::from),
        reasoning_content: None,
        tool_calls: None,
        tool_call_id: None,
    };

    Ok(match msg.role {
        ChatRole::System => plain("system", msg.content.as_deref()),
        ChatRole::User if !msg.images.is_empty() => {
            return Err(ModelError::InvalidInput(
                "tempura is text-only: image content cannot cross this backend".to_string(),
            ));
        }
        ChatRole::User => plain("user", msg.content.as_deref()),
        ChatRole::Assistant if msg.tool_calls.is_empty() => {
            plain("assistant", msg.content.as_deref())
        }
        ChatRole::Assistant => openai_wire::ChatMessage {
            role: "assistant".to_string(),
            content: msg.content.clone(),
            reasoning_content: None,
            tool_calls: Some(
                msg.tool_calls
                    .iter()
                    .map(|tc| openai_wire::ToolCall {
                        id: tc.id.clone(),
                        call_type: tc.call_type.clone(),
                        function: openai_wire::FunctionCall {
                            name: tc.function.name.clone(),
                            arguments: tc.function.arguments.clone(),
                        },
                    })
                    .collect(),
            ),
            tool_call_id: None,
        },
        ChatRole::Tool => openai_wire::ChatMessage {
            role: "tool".to_string(),
            content: Some(msg.content.clone().unwrap_or_default()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: Some(msg.tool_call_id.clone().unwrap_or_default()),
        },
    })
}

impl ModelBackend for TempuraBackend {
    fn respond(
        &self,
        request: &CreateResponseRequest,
    ) -> Pin<Box<dyn Future<Output = Result<ModelResponse, ModelError>> + Send + '_>> {
        let chat_req = crate::responses_to_chat(request);
        let wire_req = match Self::to_wire_request(request, &chat_req, &self.model) {
            Ok(w) => w,
            Err(e) => return Box::pin(async move { Err(e) }),
        };
        let url = format!("{}/chat/completions", self.base_url);

        let mut req = self.client.post(&url).json(&wire_req);
        if let Some((header, value)) = self.auth_header() {
            req = req.header(header, value);
        }

        Box::pin(async move {
            let resp = req
                .send()
                .await
                .map_err(|e| ModelError::Api(format!("request failed: {e}")))?;

            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(ModelError::Api(format!("HTTP {status}: {text}")));
            }

            let wire: openai_wire::ChatCompletionResponse = resp.json().await.map_err(|e| {
                ModelError::Api(format!("response diverged from tempura's wire shape: {e}"))
            })?;

            Self::wire_to_responses(&wire)
        })
    }

    fn generate(
        &self,
        request: &GenerateRequest,
    ) -> Pin<Box<dyn Future<Output = Result<GenerateResponse, ModelError>> + Send + '_>> {
        if !request.images.is_empty() {
            return Box::pin(async move {
                Err(ModelError::InvalidInput(
                    "tempura is text-only: image content cannot cross this backend".to_string(),
                ))
            });
        }

        let mut messages = Vec::with_capacity(2);
        if let Some(ref system) = request.system {
            messages.push(openai_wire::ChatMessage {
                role: "system".to_string(),
                content: Some(system.clone()),
                reasoning_content: None,
                tool_calls: None,
                tool_call_id: None,
            });
        }
        messages.push(openai_wire::ChatMessage {
            role: "user".to_string(),
            content: Some(request.prompt.clone()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
        });

        let wire_req = openai_wire::ChatCompletionRequest {
            model: self.model.clone(),
            messages,
            max_tokens: request
                .max_tokens
                .unwrap_or_else(openai_wire::types::default_max_tokens),
            temperature: request
                .temperature
                .unwrap_or_else(openai_wire::types::default_temperature),
            top_p: None,
            stream: false,
            presence_penalty: None,
            frequency_penalty: None,
            logprobs: None,
            top_logprobs: None,
            stop: None,
            n: openai_wire::types::default_n(),
            response_format: None,
            timeout_secs: None,
            tools: None,
            tool_choice: None,
            stream_options: None,
            seed: None,
            cache_salt: None,
            top_k: None,
            min_p: None,
            typical_p: None,
            repeat_penalty: None,
            penalty_last_n: None,
            mirostat: None,
            mirostat_tau: None,
            mirostat_eta: None,
            logit_bias: None,
            dry_multiplier: None,
            dry_base: None,
            dry_allowed_length: None,
            enable_thinking: None,
            reasoning_effort: None,
        };

        let url = format!("{}/chat/completions", self.base_url);
        let mut req = self.client.post(&url).json(&wire_req);
        if let Some((header, value)) = self.auth_header() {
            req = req.header(header, value);
        }

        Box::pin(async move {
            let resp = req
                .send()
                .await
                .map_err(|e| ModelError::Api(format!("request failed: {e}")))?;

            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(ModelError::Api(format!("HTTP {status}: {text}")));
            }

            let wire: openai_wire::ChatCompletionResponse = resp.json().await.map_err(|e| {
                ModelError::Api(format!("response diverged from tempura's wire shape: {e}"))
            })?;

            let choice = wire.choices.first().ok_or_else(|| {
                ModelError::Api("tempura response carried no choices".to_string())
            })?;

            Ok(GenerateResponse {
                text: choice.message.content.clone().unwrap_or_default(),
                prompt_tokens: Some(wire.usage.prompt_tokens),
                completion_tokens: Some(wire.usage.completion_tokens),
            })
        })
    }

    fn cancel(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Box::pin(async {})
    }

    fn context_window(&self) -> Option<u32> {
        self.context_window
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatMessage as InternalChatMessage;
    use crate::{
        CreateResponseRequest, FunctionCallItem, FunctionCallOutputContent, FunctionCallOutputItem,
        InputItem, MessageRole, ResponseTool,
    };
    use noren_responses::request::{ResponseFormat, TextConfig};

    fn wire_request(req: &CreateResponseRequest) -> openai_wire::ChatCompletionRequest {
        let chat = crate::responses_to_chat(req);
        TempuraBackend::to_wire_request(req, &chat, "test-model").unwrap()
    }

    fn wire_response(json: serde_json::Value) -> openai_wire::ChatCompletionResponse {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn to_wire_defaults_are_tempuras_own() {
        // Unset limits serialize the authority's wire defaults —
        // byte-equal to what tempura's parser derives for omitted
        // fields (256 / 1.0).
        let req = CreateResponseRequest::new("m".to_string(), vec![InputItem::user("hi")]);
        let wire = wire_request(&req);
        assert_eq!(wire.max_tokens, 256);
        assert_eq!(wire.temperature, 1.0);
        assert!(!wire.stream);
        assert_eq!(wire.n, 1);
        assert!(wire.tools.is_none());
        assert!(wire.response_format.is_none());
    }

    #[test]
    fn to_wire_passes_explicit_sampling_limits() {
        let mut req = CreateResponseRequest::new("m".to_string(), vec![InputItem::user("hi")]);
        req.max_output_tokens = Some(1024);
        req.temperature = Some(0.2);
        let wire = wire_request(&req);
        assert_eq!(wire.max_tokens, 1024);
        assert_eq!(wire.temperature, 0.2);
    }

    #[test]
    fn to_wire_message_roles_and_content() {
        let req = CreateResponseRequest::new(
            "m".to_string(),
            vec![
                InputItem::system("sys"),
                InputItem::user("hello"),
                InputItem::Message(crate::MessageItem::assistant("hi back")),
            ],
        );
        let wire = wire_request(&req);
        assert_eq!(wire.messages.len(), 3);
        assert_eq!(wire.messages[0].role, "system");
        assert_eq!(wire.messages[0].content.as_deref(), Some("sys"));
        assert_eq!(wire.messages[1].role, "user");
        assert_eq!(wire.messages[1].content.as_deref(), Some("hello"));
        assert_eq!(wire.messages[2].role, "assistant");
        assert_eq!(wire.messages[2].content.as_deref(), Some("hi back"));
        assert!(wire.messages[0].tool_calls.is_none());
        assert!(wire.messages[0].tool_call_id.is_none());
    }

    #[test]
    fn to_wire_tool_history_roundtrips() {
        let req = CreateResponseRequest::new(
            "m".to_string(),
            vec![
                InputItem::FunctionCall(FunctionCallItem {
                    id: None,
                    call_id: "call_1".into(),
                    name: "get_weather".into(),
                    arguments: r#"{"city":"Paris"}"#.into(),
                    status: Some(ItemStatus::Completed),
                }),
                InputItem::FunctionCallOutput(FunctionCallOutputItem {
                    id: None,
                    call_id: "call_1".into(),
                    output: FunctionCallOutputContent::Text("sunny".into()),
                    status: Some(ItemStatus::Completed),
                }),
            ],
        );
        let wire = wire_request(&req);
        assert_eq!(wire.messages.len(), 2);

        let assistant = &wire.messages[0];
        assert_eq!(assistant.role, "assistant");
        let calls = assistant.tool_calls.as_ref().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].call_type, "function");
        assert_eq!(calls[0].function.name, "get_weather");
        assert_eq!(calls[0].function.arguments, r#"{"city":"Paris"}"#);

        let tool = &wire.messages[1];
        assert_eq!(tool.role, "tool");
        assert_eq!(tool.tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(tool.content.as_deref(), Some("sunny"));
    }

    #[test]
    fn to_wire_tools_and_choice() {
        let mut req = CreateResponseRequest::new("m".to_string(), vec![InputItem::user("hi")]);
        req.tools = vec![
            ResponseTool::new("search", "Search")
                .with_parameters(serde_json::json!({"type": "object"})),
        ];
        req.tool_choice = Some(noren_responses::ToolChoice::auto());
        let wire = wire_request(&req);
        let tools = wire.tools.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].tool_type, "function");
        assert_eq!(tools[0].function.name, "search");
        assert_eq!(tools[0].function.description.as_deref(), Some("Search"));
        assert_eq!(
            tools[0].function.parameters,
            Some(serde_json::json!({"type": "object"}))
        );
        assert_eq!(
            wire.tool_choice,
            Some(openai_wire::ToolChoice::Mode("auto".into()))
        );
    }

    #[test]
    fn to_wire_response_format_mapping() {
        // JsonObject -> the wire's json_object
        let mut req = CreateResponseRequest::new("m".to_string(), vec![InputItem::user("hi")]);
        req.text = Some(TextConfig {
            format: Some(ResponseFormat::JsonObject),
            verbosity: None,
        });
        let wire = wire_request(&req);
        assert_eq!(
            wire.response_format,
            Some(openai_wire::ResponseFormat {
                format_type: "json_object".into(),
                json_schema: None,
            })
        );

        // JsonSchema -> the wire's json_schema with the spec
        req.text = Some(TextConfig {
            format: Some(ResponseFormat::JsonSchema {
                name: "out".into(),
                description: None,
                schema: serde_json::json!({"type": "object"}),
                strict: None,
            }),
            verbosity: None,
        });
        let wire = wire_request(&req);
        assert_eq!(
            wire.response_format,
            Some(openai_wire::ResponseFormat {
                format_type: "json_schema".into(),
                json_schema: Some(openai_wire::JsonSchemaSpec {
                    name: "out".into(),
                    schema: Some(serde_json::json!({"type": "object"})),
                }),
            })
        );

        // Text -> unset (free-form is the wire's null state)
        req.text = Some(TextConfig {
            format: Some(ResponseFormat::Text),
            verbosity: None,
        });
        let wire = wire_request(&req);
        assert!(wire.response_format.is_none());
    }

    #[test]
    fn to_wire_rejects_images_fail_closed() {
        // tempura is text-only: image content must fail closed at the
        // translation boundary, not be silently dropped.
        let internal = InternalChatMessage {
            role: crate::chat::ChatRole::User,
            content: Some("look".into()),
            images: vec![crate::ImageInput {
                data: "base64".into(),
                mime_type: "image/png".into(),
            }],
            tool_calls: Vec::new(),
            tool_call_id: None,
        };
        let err = to_wire_message(&internal).unwrap_err();
        assert!(matches!(err, ModelError::InvalidInput(_)));
        assert!(err.to_string().contains("text-only"));
    }

    #[test]
    fn wire_to_responses_text_content() {
        let wire = wire_response(serde_json::json!({
            "id": "chatcmpl-abc",
            "object": "chat.completion",
            "created": 1735843200u64,
            "model": "qwen3-0.6b",
            "system_fingerprint": "tempura",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "Hello!"},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7}
        }));
        let resp = TempuraBackend::wire_to_responses(&wire).unwrap();
        assert_eq!(resp.id, "chatcmpl-abc");
        assert_eq!(resp.created_at, Some(1735843200));
        assert_eq!(resp.status, ResponseStatus::Completed);
        assert_eq!(resp.model.as_deref(), Some("qwen3-0.6b"));
        assert_eq!(resp.output.len(), 1);
        match &resp.output[0] {
            OutputItem::Message(m) => {
                assert_eq!(m.role, MessageRole::Assistant);
                assert_eq!(m.text(), "Hello!");
            }
            other => panic!("expected Message, got {other:?}"),
        }
        let usage = resp.usage.unwrap();
        assert_eq!(usage.input_tokens, 5);
        assert_eq!(usage.output_tokens, 2);
        assert_eq!(usage.total_tokens, 7);
    }

    #[test]
    fn wire_to_responses_preserves_reasoning() {
        // tempura's thinking-model field maps to a ReasoningItem so
        // reasoning survives the seam.
        let wire = wire_response(serde_json::json!({
            "id": "chatcmpl-think",
            "object": "chat.completion",
            "created": 1735843201u64,
            "model": "qwen4-35b",
            "system_fingerprint": "tempura",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "The answer is 4.",
                    "reasoning_content": "Two plus two..."
                },
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 8, "completion_tokens": 12, "total_tokens": 20}
        }));
        let resp = TempuraBackend::wire_to_responses(&wire).unwrap();
        assert_eq!(resp.output.len(), 2);
        match &resp.output[0] {
            OutputItem::Reasoning(r) => {
                assert_eq!(r.summary.len(), 1);
                match &r.summary[0] {
                    InputContent::Text(t) => assert_eq!(t.text, "Two plus two..."),
                    other => panic!("expected text summary, got {other:?}"),
                }
            }
            other => panic!("expected Reasoning, got {other:?}"),
        }
        match &resp.output[1] {
            OutputItem::Message(m) => assert_eq!(m.text(), "The answer is 4."),
            other => panic!("expected Message, got {other:?}"),
        }
    }

    #[test]
    fn wire_to_responses_tool_calls() {
        let wire = wire_response(serde_json::json!({
            "id": "chatcmpl-tools",
            "object": "chat.completion",
            "created": 1735843202u64,
            "model": "qwen3-0.6b",
            "system_fingerprint": "tempura",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_9",
                        "type": "function",
                        "function": {"name": "file_read", "arguments": "{\"path\":\"/tmp\"}"}
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 10, "completion_tokens": 6, "total_tokens": 16}
        }));
        let resp = TempuraBackend::wire_to_responses(&wire).unwrap();
        assert_eq!(resp.status, ResponseStatus::Completed);
        assert_eq!(resp.output.len(), 1);
        match &resp.output[0] {
            OutputItem::FunctionCall(fc) => {
                assert_eq!(fc.call_id, "call_9");
                assert_eq!(fc.name, "file_read");
                assert_eq!(fc.arguments, "{\"path\":\"/tmp\"}");
                assert_eq!(fc.status, Some(ItemStatus::Completed));
            }
            other => panic!("expected FunctionCall, got {other:?}"),
        }
    }

    #[test]
    fn wire_to_responses_length_is_incomplete() {
        let wire = wire_response(serde_json::json!({
            "id": "chatcmpl-len",
            "object": "chat.completion",
            "created": 1735843203u64,
            "model": "m",
            "system_fingerprint": "tempura",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "truncat"},
                "finish_reason": "length"
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        }));
        let resp = TempuraBackend::wire_to_responses(&wire).unwrap();
        assert_eq!(resp.status, ResponseStatus::Incomplete);
    }

    #[test]
    fn wire_to_responses_no_choices_fails_closed() {
        let wire = wire_response(serde_json::json!({
            "id": "chatcmpl-empty",
            "object": "chat.completion",
            "created": 1735843204u64,
            "model": "m",
            "system_fingerprint": "tempura",
            "choices": [],
            "usage": {"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0}
        }));
        let err = TempuraBackend::wire_to_responses(&wire).unwrap_err();
        assert!(matches!(err, ModelError::Api(_)));
        assert!(err.to_string().contains("no choices"));
    }

    #[test]
    fn strict_parse_rejects_shape_divergence() {
        // A response missing tempura's required fields (system_fingerprint,
        // created) must fail closed, not silently default.
        let bad = serde_json::json!({
            "id": "x",
            "object": "chat.completion",
            "model": "m",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "hi"},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        });
        assert!(serde_json::from_value::<openai_wire::ChatCompletionResponse>(bad).is_err());
    }

    #[test]
    fn to_wire_request_serializes_tempuras_full_shape() {
        // The typed request serializes the authority's full shape —
        // every default explicit. Pinned so a crate change that
        // alters the wire bytes is visible here.
        let req = CreateResponseRequest::new("m".to_string(), vec![InputItem::user("hi")]);
        let wire = wire_request(&req);
        let json = serde_json::to_value(&wire).unwrap();
        assert_eq!(json["model"], "test-model");
        assert_eq!(json["max_tokens"], 256);
        assert_eq!(json["temperature"], 1.0);
        assert_eq!(json["stream"], false);
        assert_eq!(json["n"], 1);
        assert_eq!(json["messages"][0]["role"], "user");
        assert_eq!(json["messages"][0]["content"], "hi");
    }

    #[test]
    fn context_window_roundtrip() {
        let backend = TempuraBackend::new("http://localhost:8080/v1", "m", None, Locality::Local)
            .with_context_window(4096);
        assert_eq!(backend.context_window(), Some(4096));
        assert_eq!(*backend.locality(), Locality::Local);
    }
}
