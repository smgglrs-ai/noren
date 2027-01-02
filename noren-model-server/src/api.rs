use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::registry::ModelRegistry;
use crate::router::SessionRouter;

#[derive(Clone)]
pub struct ServerState {
    pub registry: Arc<RwLock<ModelRegistry>>,
    /// Within-session cost router (see `crate::router`).
    pub router: Arc<SessionRouter>,
}

/// Routes that require a token when auth is enabled.
fn core_routes(state: ServerState) -> Router {
    Router::new()
        .route("/hardware", get(hardware))
        .route("/v1/models", get(list_models))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/embeddings", post(embeddings))
        .route("/v1/classify", post(classify))
        .with_state(state)
}

pub fn router(state: ServerState) -> Router {
    Router::new()
        // Unauthenticated health probe (container orchestrators).
        .route("/health", get(health))
        .merge(core_routes(state))
}

/// Router with bearer-token auth on all inference routes.
///
/// `/health` stays open for readiness/liveness probes; everything
/// else requires `Authorization: Bearer <token>`. The middleware is
/// the org's shared `openai-wire` bearer-auth layer (org issue #4):
/// tempura's wire semantics — `Bearer` or `x-api-key`, OpenAI-shaped
/// 401 body — with this server's constant-time comparison (now
/// carried by the crate). The 401 body changes shape from
/// `{"error": "unauthorized"}` to tempura's
/// `{"error": {"message", "type", "code"}}` — the consolidation
/// point; the auth tests assert status codes and keep passing.
pub fn router_with_auth(state: ServerState, token: &str) -> Router {
    Router::new()
        .route("/health", get(health))
        .merge(
            core_routes(state).route_layer(axum::middleware::from_fn_with_state(
                openai_wire::AuthConfig::new(token),
                // Qualified path: v0.1.0 root-re-exports AuthConfig but not the
                // middleware fn itself — the staged diff's root path assumed a
                // re-export the pinned tag lacks (recorded deviation).
                openai_wire::auth::auth_middleware,
            )),
        )
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({"status": "ok"}))
}

async fn hardware() -> impl IntoResponse {
    let summary = crate::hardware::detect(2 * 1024 * 1024 * 1024);
    Json(summary)
}

// --- /v1/models ---

#[derive(Serialize)]
struct ModelListResponse {
    object: &'static str,
    data: Vec<ModelInfo>,
}

#[derive(Serialize)]
struct ModelInfo {
    id: String,
    object: &'static str,
}

async fn list_models(State(state): State<ServerState>) -> impl IntoResponse {
    let registry = state.registry.read().await;
    let data = registry
        .list()
        .into_iter()
        .map(|id| ModelInfo {
            id,
            object: "model",
        })
        .collect();
    Json(ModelListResponse {
        object: "list",
        data,
    })
}

// --- /v1/chat/completions ---

/// `/v1/chat/completions` accepts two request forms:
///
/// - the **OpenAI ChatCompletion form** (`messages`), parsed
///   STRICTLY with the org's shared `openai-wire` types (tempura's
///   wire semantics, org issue #4) and converted to the registry's
///   Responses-shaped `CreateResponseRequest`;
/// - noren's native **Responses-style form** (`input`), passed
///   through unchanged.
#[derive(Deserialize)]
#[serde(untagged)]
enum ChatRequestBody {
    // Boxed: the strict ChatCompletion form dwarfs the Responses arm
    // (clippy::large_enum_variant); serde is unaffected.
    Chat(Box<openai_wire::ChatCompletionRequest>),
    Responses {
        model: String,
        #[serde(flatten)]
        rest: serde_json::Value,
    },
}

/// Convert the strict ChatCompletion form into the Responses-shaped
/// value the registry consumes. The mapping is a JSON transformation
/// mirroring `noren_responses`' serde shapes (verified against
/// `noren-responses/src/{request,item,tool}.rs`); fields
/// `CreateResponseRequest` does not model ride in its `extra`
/// (the `serde(flatten)` on that struct keeps them for backends
/// that read them), exactly as the old passthrough preserved them.
fn chat_form_to_responses_value(req: &openai_wire::ChatCompletionRequest) -> serde_json::Value {
    let mut input: Vec<serde_json::Value> = Vec::new();
    for msg in &req.messages {
        match msg.role.as_str() {
            "tool" => input.push(serde_json::json!({
                "type": "function_call_output",
                "call_id": msg.tool_call_id.clone().unwrap_or_default(),
                "output": msg.content_str(),
            })),
            "assistant" if msg.tool_calls.is_some() => {
                // function-call history first, then the assistant text
                // (mirrors noren-model's `responses_to_chat` reverse
                // mapping, where FunctionCall items become
                // assistant_tool_calls)
                for tc in msg.tool_calls.iter().flatten() {
                    input.push(serde_json::json!({
                        "type": "function_call",
                        "call_id": tc.id,
                        "name": tc.function.name,
                        "arguments": tc.function.arguments,
                    }));
                }
                if msg.content.is_some() {
                    input.push(serde_json::json!({
                        "type": "message",
                        "role": "assistant",
                        "content": msg.content_str(),
                    }));
                }
            }
            role => {
                let role = match role {
                    "system" => "system",
                    "developer" => "developer",
                    "assistant" => "assistant",
                    _ => "user",
                };
                input.push(serde_json::json!({
                    "type": "message",
                    "role": role,
                    "content": msg.content_str(),
                }));
            }
        }
    }

    let mut value = serde_json::json!({
        "input": input,
        "max_output_tokens": req.max_tokens,
        "temperature": req.temperature,
        "stream": req.stream,
    });
    if let Some(top_p) = req.top_p {
        value["top_p"] = serde_json::json!(top_p);
    }
    if let Some(p) = req.presence_penalty {
        value["presence_penalty"] = serde_json::json!(p);
    }
    if let Some(p) = req.frequency_penalty {
        value["frequency_penalty"] = serde_json::json!(p);
    }
    let tools: Vec<serde_json::Value> = req
        .tools
        .iter()
        .flatten()
        .map(|t| {
            serde_json::json!({
                "type": t.tool_type,
                "name": t.function.name,
                "description": t.function.description,
                "parameters": t.function.parameters,
            })
        })
        .collect();
    if !tools.is_empty() {
        value["tools"] = serde_json::json!(tools);
    }
    if let Some(tc) = &req.tool_choice {
        value["tool_choice"] = match tc {
            openai_wire::ToolChoice::Mode(m) => serde_json::json!(m),
            openai_wire::ToolChoice::Specific { function, .. } => {
                serde_json::json!({"type": "function", "name": function.name})
            }
        };
    }
    if let Some(rf) = &req.response_format {
        let format = match rf.format_type.as_str() {
            "json_object" => serde_json::json!({"type": "json_object"}),
            "json_schema" => {
                let name = rf
                    .json_schema
                    .as_ref()
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                let schema = rf
                    .json_schema
                    .as_ref()
                    .and_then(|s| s.schema.clone())
                    .unwrap_or_else(|| serde_json::json!({}));
                serde_json::json!({
                    "type": "json_schema",
                    "name": name,
                    "schema": schema,
                })
            }
            _ => serde_json::json!({"type": "text"}),
        };
        value["text"] = serde_json::json!({ "format": format });
    }
    // ChatCompletion-only fields ride in `extra` (CreateResponseRequest
    // keeps unknown fields via serde(flatten)); null-valued Options are
    // skipped so they never shadow a real value.
    let full = serde_json::to_value(req).unwrap_or_default();
    for key in [
        "stop",
        "seed",
        "n",
        "top_k",
        "min_p",
        "typical_p",
        "repeat_penalty",
        "penalty_last_n",
        "mirostat",
        "mirostat_tau",
        "mirostat_eta",
        "logit_bias",
        "dry_multiplier",
        "dry_base",
        "dry_allowed_length",
        "cache_salt",
        "logprobs",
        "top_logprobs",
        "enable_thinking",
        "reasoning_effort",
        "timeout_secs",
    ] {
        if let Some(v) = full.get(key).filter(|v| !v.is_null()) {
            value[key] = v.clone();
        }
    }
    value
}

async fn chat_completions(
    State(state): State<ServerState>,
    Json(body): Json<ChatRequestBody>,
) -> Result<axum::response::Response, (StatusCode, Json<ApiError>)> {
    let registry = state.registry.read().await;

    // Normalize both forms: the requested model name, the message
    // array the cost router inspects, whether tools are present, the
    // Responses-shaped value the backends consume, and the response
    // DIALECT the client asked in (the proxy is dialect-symmetric:
    // a ChatCompletion-form request gets a ChatCompletion-form
    // response, a Responses-form request the Responses form).
    let (requested_model, messages, tools_present, mut request_value, chat_dialect) = match body {
        ChatRequestBody::Chat(req) => {
            let messages: Vec<serde_json::Value> = serde_json::to_value(&req)
                .ok()
                .and_then(|v| v.get("messages").cloned())
                .and_then(|m| m.as_array().cloned())
                .unwrap_or_default();
            let tools_present = req.tools.as_ref().is_some_and(|t| !t.is_empty());
            let value = chat_form_to_responses_value(&req);
            (req.model, messages, tools_present, value, true)
        }
        ChatRequestBody::Responses { model, rest } => {
            let messages: Vec<serde_json::Value> = rest
                .get("input")
                .or_else(|| rest.get("messages"))
                .and_then(|m| m.as_array())
                .cloned()
                .unwrap_or_default();
            let tools_present = rest
                .get("tools")
                .and_then(|t| t.as_array())
                .is_some_and(|a| !a.is_empty());
            (model, messages, tools_present, rest, false)
        }
    };

    // Within-session cost routing: decide which model actually serves
    // this request. The client keeps requesting the frontier name; the
    // response `model` field is rewritten back so the client context
    // stays consistent, and the actual backend is exposed via the
    // `x-noren-routed-model` header for auditability.
    let available = registry.list();
    let decision = state
        .router
        .decide(&requested_model, &messages, tools_present, &available);

    if decision.routed {
        tracing::info!(
            from = %requested_model,
            to = %decision.model,
            reason = decision.reason,
            "Within-session model routing"
        );
    }

    let backend = registry
        .get(&decision.model)
        .ok_or_else(|| model_not_found(&requested_model))?;

    // Re-inject the routed model name before deserializing.
    request_value["model"] = serde_json::json!(decision.model);
    let request: noren_model::CreateResponseRequest = serde_json::from_value(request_value)
        .map_err(|e| bad_request(&format!("invalid request: {e}")))?;

    let mut response = backend
        .respond(&request)
        .await
        .map_err(|e| internal_inference("chat completion", &e))?;

    // Transparency: the client sees the model it requested; the
    // header carries what actually served the request.
    response.model = Some(requested_model.clone());
    let headers = [(
        axum::http::HeaderName::from_static("x-noren-routed-model"),
        decision.model,
    )];

    // Dialect symmetry: ChatCompletion-form requests get the
    // ChatCompletion response shape (what OpenAI-dialect clients —
    // OpenCode's provider abstraction, konro's OpenAiBackend, any
    // chat-completions client — parse); Responses-form requests keep
    // the Responses shape (noren-native agents).
    if chat_dialect {
        let chat = responses_to_chat_completion(&response);
        return Ok((headers, Json(chat)).into_response());
    }
    Ok((headers, Json(response)).into_response())
}

/// Convert the registry's Responses-shaped output to the OpenAI
/// ChatCompletion response shape (the shared wire types; tempura is
/// the semantic authority, org #4). The inverse of the request-side
/// `chat_form_to_responses_value` — reasoning items survive as
/// `reasoning_content`, function calls as `tool_calls`.
fn responses_to_chat_completion(
    resp: &noren_model::ModelResponse,
) -> openai_wire::ChatCompletionResponse {
    let mut content: Option<String> = None;
    let mut reasoning_content: Option<String> = None;
    let mut tool_calls: Vec<openai_wire::ToolCall> = Vec::new();

    for item in &resp.output {
        match item {
            noren_model::OutputItem::Message(m) => content = Some(m.text()),
            noren_model::OutputItem::Reasoning(r) => {
                reasoning_content = Some(
                    r.summary
                        .iter()
                        .filter_map(|p| match p {
                            noren_model::InputContent::Text(t) => Some(t.text.clone()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(""),
                );
            }
            noren_model::OutputItem::FunctionCall(fc) => {
                tool_calls.push(openai_wire::ToolCall {
                    id: fc.call_id.clone(),
                    call_type: "function".to_string(),
                    function: openai_wire::FunctionCall {
                        name: fc.name.clone(),
                        arguments: fc.arguments.clone(),
                    },
                });
            }
        }
    }

    let finish_reason = if !tool_calls.is_empty() {
        "tool_calls"
    } else if resp.status == noren_model::ResponseStatus::Incomplete {
        "length"
    } else {
        "stop"
    };

    let usage = resp
        .usage
        .as_ref()
        .map(|u| openai_wire::Usage {
            prompt_tokens: u.input_tokens,
            completion_tokens: u.output_tokens,
            total_tokens: u.total_tokens,
        })
        .unwrap_or(openai_wire::Usage {
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
        });

    let created = resp.created_at.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    });

    openai_wire::ChatCompletionResponse {
        id: resp.id.clone(),
        object: "chat.completion".to_string(),
        created,
        model: resp.model.clone().unwrap_or_default(),
        system_fingerprint: "noren-model-server".to_string(),
        choices: vec![openai_wire::ChatChoice {
            index: 0,
            message: openai_wire::ChatMessage {
                role: "assistant".to_string(),
                content,
                reasoning_content,
                tool_calls: if tool_calls.is_empty() {
                    None
                } else {
                    Some(tool_calls)
                },
                tool_call_id: None,
            },
            finish_reason: finish_reason.to_string(),
            logprobs: None,
        }],
        usage,
    }
}

// --- /v1/embeddings ---

#[derive(Deserialize)]
struct EmbedApiRequest {
    model: String,
    input: String,
}

#[derive(Serialize)]
struct EmbedApiResponse {
    object: &'static str,
    data: Vec<EmbedApiData>,
}

#[derive(Serialize)]
struct EmbedApiData {
    object: &'static str,
    embedding: Vec<f32>,
    index: usize,
}

async fn embeddings(
    State(state): State<ServerState>,
    Json(req): Json<EmbedApiRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ApiError>)> {
    let registry = state.registry.read().await;
    let backend = registry
        .get(&req.model)
        .ok_or_else(|| model_not_found(&req.model))?;

    let embed_req = noren_model::EmbedRequest { text: req.input };
    let response = backend
        .embed(&embed_req)
        .await
        .map_err(|e| internal_inference("embedding", &e))?;

    Ok(Json(EmbedApiResponse {
        object: "list",
        data: vec![EmbedApiData {
            object: "embedding",
            embedding: response.embedding,
            index: 0,
        }],
    }))
}

// --- /v1/classify ---

#[derive(Deserialize)]
struct ClassifyApiRequest {
    model: String,
    text: String,
}

#[derive(Serialize)]
struct ClassifyApiResponse {
    labels: Vec<ClassifyApiLabel>,
}

#[derive(Serialize)]
struct ClassifyApiLabel {
    label: String,
    score: f32,
}

async fn classify(
    State(state): State<ServerState>,
    Json(req): Json<ClassifyApiRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ApiError>)> {
    let registry = state.registry.read().await;
    let backend = registry
        .get(&req.model)
        .ok_or_else(|| model_not_found(&req.model))?;

    let classify_req = noren_model::ClassifyRequest { text: req.text };
    let response = backend
        .classify(&classify_req)
        .await
        .map_err(|e| internal_inference("classification", &e))?;

    Ok(Json(ClassifyApiResponse {
        labels: response
            .labels
            .into_iter()
            .map(|l| ClassifyApiLabel {
                label: l.label,
                score: l.score,
            })
            .collect(),
    }))
}

// --- Error helpers ---

#[derive(Serialize)]
pub struct ApiError {
    error: String,
}

fn model_not_found(model: &str) -> (StatusCode, Json<ApiError>) {
    (
        StatusCode::NOT_FOUND,
        Json(ApiError {
            error: format!("model '{model}' not loaded"),
        }),
    )
}

fn bad_request(msg: &str) -> (StatusCode, Json<ApiError>) {
    (
        StatusCode::BAD_REQUEST,
        Json(ApiError {
            error: msg.to_string(),
        }),
    )
}

fn internal(msg: &str) -> (StatusCode, Json<ApiError>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ApiError {
            error: msg.to_string(),
        }),
    )
}

/// Internal error from a model backend: log the full error
/// server-side, return only a generic message to the client.
///
/// Backend errors can embed upstream URLs, API keys in malformed
/// request errors, or local file paths — none of which belong in a
/// client-visible response body.
fn internal_inference(stage: &str, e: &noren_model::ModelError) -> (StatusCode, Json<ApiError>) {
    tracing::error!(stage, error = %e, "Model backend inference failure");
    internal("internal model error")
}

#[cfg(test)]
mod tests {
    use super::*;
    use noren_model::{CreateResponseRequest, ModelBackend, ModelError, ModelResponse};
    use std::future::Future;
    use std::pin::Pin;

    async fn test_state() -> ServerState {
        ServerState {
            registry: Arc::new(RwLock::new(
                ModelRegistry::from_config(&std::collections::HashMap::new())
                    .await
                    .unwrap(),
            )),
            router: Arc::new(SessionRouter::new(crate::router::RoutingConfig::default())),
        }
    }

    /// A backend that reports the model name it was registered under.
    struct EchoBackend(String);

    impl ModelBackend for EchoBackend {
        fn respond(
            &self,
            _request: &CreateResponseRequest,
        ) -> Pin<Box<dyn Future<Output = Result<ModelResponse, ModelError>> + Send + '_>> {
            Box::pin(async {
                Ok(ModelResponse {
                    id: "resp_test".into(),
                    object: "response".into(),
                    created_at: None,
                    completed_at: None,
                    status: noren_model::ResponseStatus::Completed,
                    model: Some(self.0.clone()),
                    output: vec![],
                    usage: None,
                    error: None,
                    previous_response_id: None,
                    instructions: None,
                    tools: vec![],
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
            })
        }
    }

    async fn routed_state(config: crate::router::RoutingConfig) -> ServerState {
        let mut registry = ModelRegistry::from_config(&std::collections::HashMap::new())
            .await
            .unwrap();
        registry.insert("frontier", Arc::new(EchoBackend("frontier".into())));
        registry.insert("cheap", Arc::new(EchoBackend("cheap".into())));
        ServerState {
            registry: Arc::new(RwLock::new(registry)),
            router: Arc::new(SessionRouter::new(config)),
        }
    }

    fn routing_config() -> crate::router::RoutingConfig {
        crate::router::RoutingConfig {
            enabled: true,
            rules: vec![crate::router::RoutingRule {
                from: "frontier".to_string(),
                to: "cheap".to_string(),
                switch_only_at_compaction: false,
            }],
            min_messages: 2,
        }
    }

    async fn post_chat(app: axum::Router, body: serde_json::Value) -> axum::response::Response {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        tower::ServiceExt::oneshot(app, req).await.unwrap()
    }

    #[tokio::test]
    async fn health_endpoint() {
        let app = router(test_state().await);
        let req = axum::http::Request::builder()
            .uri("/health")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn list_models_empty() {
        let app = router(test_state().await);
        let req = axum::http::Request::builder()
            .uri("/v1/models")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn chat_completions_model_not_found() {
        let app = router(test_state().await);
        let body = serde_json::json!({
            "model": "nonexistent",
            "messages": [{"type": "message", "role": "user", "content": "hello"}]
        });
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn chat_completions_routes_simple_session_to_cheap_model() {
        let app = router(routed_state(routing_config()).await);
        let resp = post_chat(
            app,
            serde_json::json!({
                "model": "frontier",
                "input": [
                    {"type": "message", "role": "user", "content": "hello"},
                    {"type": "message", "role": "user", "content": "thanks"}
                ]
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("x-noren-routed-model")
                .and_then(|v| v.to_str().ok()),
            Some("cheap")
        );
        let bytes = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap()
            .to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        // Transparency: the client sees the model it requested.
        assert_eq!(body["model"], "frontier");
    }

    #[tokio::test]
    async fn chat_completions_keeps_frontier_for_complex_turns() {
        let app = router(routed_state(routing_config()).await);
        let resp = post_chat(
            app,
            serde_json::json!({
                "model": "frontier",
                "input": [
                    {"type": "message", "role": "user", "content": "hello"},
                    {"type": "message", "role": "user", "content": "review this architecture"}
                ]
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("x-noren-routed-model")
                .and_then(|v| v.to_str().ok()),
            Some("frontier")
        );
    }

    #[tokio::test]
    async fn chat_completions_passthrough_without_rules() {
        let app = router(routed_state(crate::router::RoutingConfig::default()).await);
        let resp = post_chat(
            app,
            serde_json::json!({
                "model": "frontier",
                "input": [
                    {"type": "message", "role": "user", "content": "hello"},
                    {"type": "message", "role": "user", "content": "thanks"}
                ]
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("x-noren-routed-model")
                .and_then(|v| v.to_str().ok()),
            Some("frontier")
        );
    }

    #[tokio::test]
    async fn chat_completions_accepts_openai_messages_form() {
        // The OpenAI ChatCompletion form, strictly typed via
        // openai-wire (org #4): plain string content, sampling
        // params, an assistant tool-call history, and a tool result.
        let app = router(routed_state(routing_config()).await);
        let resp = post_chat(
            app,
            serde_json::json!({
                "model": "frontier",
                "messages": [
                    {"role": "user", "content": "hello"},
                    {"role": "user", "content": "thanks"}
                ],
                "max_tokens": 64,
                "temperature": 0.2
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("x-noren-routed-model")
                .and_then(|v| v.to_str().ok()),
            Some("cheap")
        );
    }

    #[tokio::test]
    async fn chat_completions_messages_form_with_tool_history() {
        let app = router(routed_state(crate::router::RoutingConfig::default()).await);
        let resp = post_chat(
            app,
            serde_json::json!({
                "model": "frontier",
                "messages": [
                    {"role": "user", "content": "weather?"},
                    {"role": "assistant", "content": null, "tool_calls": [
                        {"id": "call_1", "type": "function",
                         "function": {"name": "get_weather", "arguments": "{}"}}
                    ]},
                    {"role": "tool", "tool_call_id": "call_1", "content": "sunny"}
                ],
                "tools": [{"type": "function", "function": {
                    "name": "get_weather", "parameters": {"type": "object"}}}]
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn chat_completions_messages_form_rejects_malformed_bodies() {
        // Strict typing: payloads the old Value passthrough swallowed
        // now fail closed with a 4xx at extraction (pinned in
        // openai-wire's loose_parity battery at the type level).
        let app = router(test_state().await);
        for body in [
            serde_json::json!({"model": "frontier", "messages": "hello"}),
            serde_json::json!({"model": "frontier", "messages": [{"role": 42, "content": "x"}]}),
            serde_json::json!({"model": "frontier", "messages": [], "max_tokens": "8"}),
        ] {
            let resp = post_chat(app.clone(), body).await;
            assert!(
                resp.status().is_client_error(),
                "malformed body must be rejected, got {}",
                resp.status()
            );
        }
    }

    // --- Dialect symmetry (S9 rung 1 / Q4 provider seam, noren #3) ---

    /// A backend returning a fixed Responses-shaped output — the
    /// dialect-symmetry tests need real output items, not the echo.
    struct FixedBackend(noren_model::ModelResponse);

    impl ModelBackend for FixedBackend {
        fn respond(
            &self,
            _request: &CreateResponseRequest,
        ) -> Pin<Box<dyn Future<Output = Result<ModelResponse, ModelError>> + Send + '_>> {
            Box::pin(async { Ok(self.0.clone()) })
        }
    }

    fn fixed_response(output: Vec<noren_model::OutputItem>) -> noren_model::ModelResponse {
        noren_model::ModelResponse {
            id: "resp_fixed".into(),
            object: "response".into(),
            created_at: Some(1735843200),
            completed_at: None,
            status: noren_model::ResponseStatus::Completed,
            model: Some("fixed".into()),
            output,
            usage: Some(noren_model::responses::Usage {
                input_tokens: 11,
                output_tokens: 7,
                total_tokens: 18,
                input_tokens_details: None,
                output_tokens_details: None,
            }),
            error: None,
            previous_response_id: None,
            instructions: None,
            tools: vec![],
            tool_choice: None,
            text: None,
            reasoning: None,
            truncation: None,
            temperature: None,
            max_output_tokens: None,
            metadata: std::collections::HashMap::new(),
            incomplete_details: None,
            extra: std::collections::HashMap::new(),
        }
    }

    async fn fixed_state(response: noren_model::ModelResponse) -> ServerState {
        let mut registry = ModelRegistry::from_config(&std::collections::HashMap::new())
            .await
            .unwrap();
        registry.insert("fixed", Arc::new(FixedBackend(response)));
        ServerState {
            registry: Arc::new(RwLock::new(registry)),
            router: Arc::new(SessionRouter::new(crate::router::RoutingConfig::default())),
        }
    }

    async fn body_of(resp: axum::response::Response) -> serde_json::Value {
        let bytes = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap()
            .to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn chat_form_gets_chat_completion_shape_back() {
        // The proxy is dialect-symmetric: an OpenAI ChatCompletion
        // request gets the chat.completion response shape OpenAI
        // clients parse (Q4's provider seam — OpenCode's provider
        // abstraction, konro's OpenAiBackend).
        let output = vec![
            noren_model::OutputItem::Reasoning(noren_model::ReasoningItem {
                id: None,
                summary: vec![noren_model::InputContent::text("thinking...")],
                content: None,
                encrypted_content: None,
                status: Some(noren_model::ItemStatus::Completed),
            }),
            noren_model::OutputItem::Message(noren_model::MessageItem::assistant(
                "served by noren",
            )),
        ];
        let app = router(fixed_state(fixed_response(output)).await);
        let resp = post_chat(
            app,
            serde_json::json!({
                "model": "fixed",
                "messages": [{"role": "user", "content": "hello"}]
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_of(resp).await;
        assert_eq!(body["object"], "chat.completion");
        assert_eq!(body["id"], "resp_fixed");
        assert_eq!(body["system_fingerprint"], "noren-model-server");
        assert_eq!(body["choices"][0]["message"]["role"], "assistant");
        assert_eq!(body["choices"][0]["message"]["content"], "served by noren");
        // Reasoning survives as reasoning_content (thinking models).
        assert_eq!(
            body["choices"][0]["message"]["reasoning_content"],
            "thinking..."
        );
        assert_eq!(body["choices"][0]["finish_reason"], "stop");
        assert_eq!(body["usage"]["prompt_tokens"], 11);
        assert_eq!(body["usage"]["completion_tokens"], 7);
        assert_eq!(body["usage"]["total_tokens"], 18);
    }

    #[tokio::test]
    async fn chat_form_function_calls_map_to_tool_calls() {
        let output = vec![noren_model::OutputItem::FunctionCall(
            noren_model::FunctionCallItem {
                id: None,
                call_id: "call_1".into(),
                name: "get_weather".into(),
                arguments: r#"{"city":"Paris"}"#.into(),
                status: Some(noren_model::ItemStatus::Completed),
            },
        )];
        let app = router(fixed_state(fixed_response(output)).await);
        let resp = post_chat(
            app,
            serde_json::json!({
                "model": "fixed",
                "messages": [{"role": "user", "content": "weather?"}]
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_of(resp).await;
        let tc = &body["choices"][0]["message"]["tool_calls"][0];
        assert_eq!(tc["id"], "call_1");
        assert_eq!(tc["type"], "function");
        assert_eq!(tc["function"]["name"], "get_weather");
        assert_eq!(tc["function"]["arguments"], r#"{"city":"Paris"}"#);
        assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
        assert!(body["choices"][0]["message"]["content"].is_null());
    }

    #[tokio::test]
    async fn responses_form_keeps_responses_shape() {
        // The noren-native dialect is unchanged: agents posting the
        // Responses form still get the Responses shape back.
        let output = vec![noren_model::OutputItem::Message(
            noren_model::MessageItem::assistant("served by noren"),
        )];
        let app = router(fixed_state(fixed_response(output)).await);
        let resp = post_chat(
            app,
            serde_json::json!({
                "model": "fixed",
                "input": [{"type": "message", "role": "user", "content": "hello"}]
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_of(resp).await;
        assert_eq!(body["object"], "response");
        assert_eq!(body["id"], "resp_fixed");
        assert!(body["output"].is_array());
        assert!(body.get("choices").is_none());
    }

    #[tokio::test]
    async fn chat_completions_tools_keep_frontier_model() {
        let app = router(routed_state(routing_config()).await);
        let resp = post_chat(
            app,
            serde_json::json!({
                "model": "frontier",
                "tools": [{"type": "function", "name": "f", "parameters": {"type": "object"}}],
                "input": [
                    {"type": "message", "role": "user", "content": "hello"},
                    {"type": "message", "role": "user", "content": "run the tool"}
                ]
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("x-noren-routed-model")
                .and_then(|v| v.to_str().ok()),
            Some("frontier")
        );
    }

    #[tokio::test]
    async fn embeddings_model_not_found() {
        let app = router(test_state().await);
        let body = serde_json::json!({"model": "nonexistent", "input": "test"});
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/embeddings")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn classify_model_not_found() {
        let app = router(test_state().await);
        let body = serde_json::json!({"model": "nonexistent", "text": "test"});
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/classify")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    /// A backend that always fails with a detail-rich error, to
    /// verify the client only sees a generic message.
    struct FailingBackend;

    impl ModelBackend for FailingBackend {
        fn respond(
            &self,
            _request: &CreateResponseRequest,
        ) -> Pin<Box<dyn Future<Output = Result<ModelResponse, ModelError>> + Send + '_>> {
            Box::pin(async {
                Err(ModelError::Inference(
                    "upstream http://10.0.0.5:8080/v1 with key sk-super-secret failed".into(),
                ))
            })
        }
    }

    async fn failing_state() -> ServerState {
        let mut registry = ModelRegistry::from_config(&std::collections::HashMap::new())
            .await
            .unwrap();
        registry.insert("broken", Arc::new(FailingBackend));
        ServerState {
            registry: Arc::new(RwLock::new(registry)),
            router: Arc::new(SessionRouter::new(crate::router::RoutingConfig::default())),
        }
    }

    #[tokio::test]
    async fn inference_error_response_is_generic() {
        let app = router(failing_state().await);
        let resp = post_chat(
            app,
            serde_json::json!({
                "model": "broken",
                "input": [{"type": "message", "role": "user", "content": "hello"}]
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bytes = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap()
            .to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let msg = body["error"].as_str().unwrap();
        assert_eq!(msg, "internal model error");
        assert!(
            !msg.contains("sk-super-secret") && !msg.contains("10.0.0.5"),
            "internal details must not leak: {msg}"
        );
    }

    // --- Token auth ---

    async fn get_status(app: axum::Router, uri: &str, token: Option<&str>) -> StatusCode {
        let mut builder = axum::http::Request::builder().uri(uri);
        if let Some(t) = token {
            builder = builder.header("authorization", format!("Bearer {t}"));
        }
        let resp =
            tower::ServiceExt::oneshot(app, builder.body(axum::body::Body::empty()).unwrap())
                .await
                .unwrap();
        resp.status()
    }

    #[tokio::test]
    async fn auth_rejects_missing_token() {
        let app = router_with_auth(test_state().await, "sekrit");
        assert_eq!(
            get_status(app, "/v1/models", None).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn auth_rejects_wrong_token() {
        let app = router_with_auth(test_state().await, "sekrit");
        assert_eq!(
            get_status(app, "/v1/models", Some("wrong")).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn auth_accepts_valid_token() {
        let app = router_with_auth(test_state().await, "sekrit");
        assert_eq!(
            get_status(app, "/v1/models", Some("sekrit")).await,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn auth_keeps_health_open() {
        let app = router_with_auth(test_state().await, "sekrit");
        assert_eq!(get_status(app, "/health", None).await, StatusCode::OK);
    }
}
