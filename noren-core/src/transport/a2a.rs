//! A2A HTTP transport handler.
//!
//! Handles `POST /a2a` for A2A JSON-RPC requests. Dispatches to
//! `message/send`, `message/stream`, `tasks/get`, `tasks/cancel`.

use crate::a2a::TaskStore;
use crate::protocol::a2a::{MessageSendParams, TaskIdParams, TaskQueryParams};
use crate::protocol::{JsonRpcError, JsonRpcRequest, JsonRpcResponse};
use crate::server::McpServer;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use std::convert::Infallible;
use std::sync::Arc;

/// Shared state for A2A endpoints.
#[derive(Clone)]
pub(crate) struct A2aState {
    pub server: Arc<McpServer>,
    pub task_store: TaskStore,
}

/// Handle `POST /a2a` — A2A JSON-RPC endpoint.
pub(crate) async fn handle_a2a_post(
    State(state): State<A2aState>,
    headers: HeaderMap,
    Json(request): Json<JsonRpcRequest>,
) -> impl IntoResponse {
    let server = &state.server;

    // Authenticate
    let agent = match server.authenticator().authenticate(&headers) {
        Ok(agent) => agent,
        Err(_) => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(JsonRpcResponse::error(
                    request.id,
                    JsonRpcError::new(
                        crate::protocol::ErrorCode::Custom(-32000),
                        "Authentication failed",
                    ),
                )),
            )
                .into_response();
        }
    };

    // noren #16 item 7 (the S7 pentest): the peer-asserted
    // X-Noren-DataLabel is OBSERVED here — log-only, never
    // enforced. A peer can claim any label, so the receiving server
    // derives labels from its own safety pipeline, never from peer
    // claims; the assertion lands in the audit log so label-claiming
    // is at least visible.
    if let Some(label) = headers
        .get(noren_protocol::a2a_client::DATA_LABEL_HEADER)
        .and_then(|v| v.to_str().ok())
    {
        tracing::info!(
            agent = %agent.name,
            peer_label = %label,
            "A2A peer data-label assertion (untrusted metadata, not enforced)"
        );
    }

    // Validate jsonrpc version
    if request.jsonrpc != "2.0" {
        return (
            StatusCode::BAD_REQUEST,
            Json(JsonRpcResponse::error(
                request.id,
                JsonRpcError::invalid_request("Expected jsonrpc: \"2.0\""),
            )),
        )
            .into_response();
    }

    let id = request.id.clone();

    match request.method.as_str() {
        "message/send" => {
            let params: MessageSendParams =
                match request.params.and_then(|p| serde_json::from_value(p).ok()) {
                    Some(p) => p,
                    None => {
                        return Json(JsonRpcResponse::error(
                            id,
                            JsonRpcError::invalid_params("Invalid message/send params"),
                        ))
                        .into_response();
                    }
                };

            match crate::a2a::handle_message_send(server, &state.task_store, params, agent).await {
                Ok(task) => Json(JsonRpcResponse::success(
                    id,
                    serde_json::to_value(task).unwrap_or_else(|e| {
                        tracing::error!(error = %e, "A2A serialization failed");
                        serde_json::json!({"error": "serialization failed"})
                    }),
                ))
                .into_response(),
                Err(err) => Json(JsonRpcResponse::error(id, err)).into_response(),
            }
        }

        "message/stream" => {
            let params: MessageSendParams =
                match request.params.and_then(|p| serde_json::from_value(p).ok()) {
                    Some(p) => p,
                    None => {
                        return Json(JsonRpcResponse::error(
                            id,
                            JsonRpcError::invalid_params("Invalid message/stream params"),
                        ))
                        .into_response();
                    }
                };

            let events =
                crate::a2a::handle_message_stream(server, &state.task_store, params, agent, id)
                    .await;

            let stream = futures_util::stream::iter(events.into_iter().map(|resp| {
                let data = serde_json::to_string(&resp).unwrap_or_default();
                Ok::<_, Infallible>(Event::default().data(data))
            }));

            Sse::new(stream)
                .keep_alive(KeepAlive::default())
                .into_response()
        }

        "tasks/get" => {
            let params: TaskQueryParams =
                match request.params.and_then(|p| serde_json::from_value(p).ok()) {
                    Some(p) => p,
                    None => {
                        return Json(JsonRpcResponse::error(
                            id,
                            JsonRpcError::invalid_params("Invalid tasks/get params"),
                        ))
                        .into_response();
                    }
                };

            match crate::a2a::handle_tasks_get(&state.task_store, params, &agent) {
                Ok(task) => Json(JsonRpcResponse::success(
                    id,
                    serde_json::to_value(task).unwrap_or_else(|e| {
                        tracing::error!(error = %e, "A2A serialization failed");
                        serde_json::json!({"error": "serialization failed"})
                    }),
                ))
                .into_response(),
                Err(err) => Json(JsonRpcResponse::error(id, err)).into_response(),
            }
        }

        "tasks/cancel" => {
            let params: TaskIdParams =
                match request.params.and_then(|p| serde_json::from_value(p).ok()) {
                    Some(p) => p,
                    None => {
                        return Json(JsonRpcResponse::error(
                            id,
                            JsonRpcError::invalid_params("Invalid tasks/cancel params"),
                        ))
                        .into_response();
                    }
                };

            match crate::a2a::handle_tasks_cancel(&state.task_store, params, &agent) {
                Ok(task) => Json(JsonRpcResponse::success(
                    id,
                    serde_json::to_value(task).unwrap_or_else(|e| {
                        tracing::error!(error = %e, "A2A serialization failed");
                        serde_json::json!({"error": "serialization failed"})
                    }),
                ))
                .into_response(),
                Err(err) => Json(JsonRpcResponse::error(id, err)).into_response(),
            }
        }

        _ => Json(JsonRpcResponse::error(
            id,
            JsonRpcError::method_not_found(&request.method),
        ))
        .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AgentIdentity, NoAuthenticator};
    use crate::protocol::RequestId;
    use crate::protocol::a2a::{Message, MessageKind, MessageRole, MessageSendParams, Part};
    use crate::protocol::{CallToolResult, ToolDefinition};
    use http_body_util::BodyExt;
    use noren_protocol::compat::{CallToolResultExt, empty_input_schema};
    use std::collections::HashMap;

    fn a2a_test_server() -> Arc<McpServer> {
        Arc::new(
            McpServer::builder()
                .name("a2a-test")
                .version("0.1.0")
                .authenticator(NoAuthenticator {
                    default_identity: AgentIdentity::new("peer", "dev"),
                })
                .tool(
                    ToolDefinition::new("ping", "Returns pong", empty_input_schema()),
                    |_args, _ctx| Box::pin(async { CallToolResult::text("pong") }),
                )
                .build(),
        )
    }

    fn send_request_with_label(label: Option<&str>) -> (axum::http::StatusCode, serde_json::Value) {
        let server = a2a_test_server();
        let state = A2aState {
            server,
            task_store: TaskStore::new(),
        };
        let params = MessageSendParams {
            message: Message {
                role: MessageRole::User,
                parts: vec![Part::text("test")],
                message_id: "m-1".to_string(),
                task_id: None,
                context_id: None,
                metadata: Some(HashMap::from([(
                    "skill".to_string(),
                    serde_json::json!("ping"),
                )])),
                extensions: vec![],
                reference_task_ids: vec![],
                kind: MessageKind::Message,
            },
            configuration: None,
            metadata: None,
        };
        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "message/send".to_string(),
            params: Some(serde_json::to_value(&params).unwrap()),
            id: RequestId::Number(1),
        };
        let mut headers = HeaderMap::new();
        if let Some(label) = label {
            headers.insert(
                noren_protocol::a2a_client::DATA_LABEL_HEADER,
                label.parse().unwrap(),
            );
        }
        // The handler is dispatch-only (no I/O beyond the in-process
        // tool call) — drive it on a lightweight blocking runtime.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let resp: axum::response::Response =
                handle_a2a_post(axum::extract::State(state), headers, Json(request))
                    .await
                    .into_response();
            let status = resp.status();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            (status, json)
        })
    }

    #[test]
    fn peer_asserted_data_label_is_log_only_never_enforced() {
        // noren #16 item 7 (the S7 pentest): the A2A client asserts
        // X-Noren-DataLabel; a peer can claim ANY label. The header is
        // OBSERVED (log-only) — "sensitive" must NOT block the request
        // and "public" must NOT downgrade anything: labels that gate
        // behavior are derived by the receiving side's own pipeline,
        // never trusted from the wire. This row pins NOT-ENFORCED at
        // the transport seam: wiring enforcement on peer claims must
        // confront it.
        let (status_labeled, json_labeled) = send_request_with_label(Some("sensitive"));
        assert_eq!(status_labeled, StatusCode::OK, "{json_labeled}");
        let state = json_labeled["result"]["status"]["state"]
            .as_str()
            .unwrap_or_default();
        assert_eq!(
            state, "completed",
            "a 'sensitive' label claim must not block the tool call: {json_labeled}"
        );

        // The control: an unlabeled request is the same outcome — the
        // label changes nothing.
        let (status_plain, json_plain) = send_request_with_label(None);
        assert_eq!(status_plain, StatusCode::OK);
        assert_eq!(
            json_plain["result"]["status"]["state"], json_labeled["result"]["status"]["state"],
            "labeled and unlabeled requests must behave identically"
        );
    }
}
