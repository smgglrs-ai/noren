//! Resource registration for `flow://` and `noren://` URIs.
//!
//! Registers flow task result resources (backed by audit.db) and
//! kernel introspection resources (proc, sessions, metrics, tools, version).

use std::sync::Arc;

/// Register the `flow://` resource (flow task results from audit.db).
pub(crate) fn wire_flow_resources(
    builder: noren_core::McpServerBuilder,
    audit_log: &Arc<noren_memory::AuditLog>,
) -> noren_core::McpServerBuilder {
    let flow_audit = Arc::clone(audit_log);
    let builder = builder.resource(
        noren_protocol::RawResource::new("flow://", "Flow task results")
                .with_description(
                    "Read flow task outputs. Use flow://list for all flows, \
                     flow://<flow_id>/tasks for task list, \
                     flow://<flow_id>/task/<task_id> for a specific output.",
                )
                .with_mime_type("text/plain"),
        Arc::new(move |uri: String, _ctx| {
            let audit = Arc::clone(&flow_audit);
            Box::pin(async move {
                let text = if uri == "flow://" || uri == "flow://list" {
                    match audit.list_flows() {
                        Ok(flows) if !flows.is_empty() => flows
                            .iter()
                            .map(|f| {
                                format!("{}: {} tasks, {}", f.flow_id, f.task_count, f.status)
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                        _ => "No flows found.".to_string(),
                    }
                } else if let Some(rest) = uri.strip_prefix("flow://") {
                    let parts: Vec<&str> = rest.splitn(3, '/').collect();
                    match parts.as_slice() {
                        [flow_id, "tasks"] | [flow_id] => {
                            match audit.get_flow_results(flow_id) {
                                Ok(results) if !results.is_empty() => results
                                    .iter()
                                    .map(|r| {
                                        format!(
                                            "{} ({}): {} [{} chars]",
                                            r.task_id,
                                            r.specialist.as_deref().unwrap_or("?"),
                                            r.status,
                                            r.output.as_deref().map(|o| o.len()).unwrap_or(0)
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                                _ => format!("No results for flow {flow_id}"),
                            }
                        }
                        [flow_id, "task", task_id] => match audit.get_flow_results(flow_id) {
                            Ok(results) => {
                                match results.iter().find(|r| r.task_id == *task_id) {
                                    Some(r) => r
                                        .output
                                        .clone()
                                        .unwrap_or_else(|| "(no output)".to_string()),
                                    None => {
                                        format!("Task {task_id} not found in flow {flow_id}")
                                    }
                                }
                            }
                            Err(e) => format!("Error reading flow {flow_id}: {e}"),
                        },
                        _ => format!(
                            "Invalid flow URI: {uri}. Use flow://list, flow://<id>/tasks, or flow://<id>/task/<task_id>"
                        ),
                    }
                } else {
                    format!("Invalid URI: {uri}")
                };
                noren_core::protocol::ReadResourceResult::new(vec![
                    noren_core::protocol::ResourceContent::TextResourceContents {
                        uri,
                        mime_type: Some("text/plain".to_string()),
                        text,
                        meta: None,
                    },
                ])
            })
        }),
    );
    tracing::info!("Registered flow:// resources (backed by audit.db)");
    builder
}

/// Register all `noren://` kernel introspection resources.
pub(crate) fn wire_kernel_resources(
    mut builder: noren_core::McpServerBuilder,
    process_table: &noren_core::process::ProcessTable,
    session_store: &noren_core::session::SessionStore,
    server_cell: &Arc<std::sync::OnceLock<Arc<noren_core::McpServer>>>,
    boot_instant: std::time::Instant,
) -> noren_core::McpServerBuilder {
    // noren://proc
    {
        let pt = process_table.clone();
        builder = builder.resource(
            noren_protocol::RawResource::new("noren://proc", "Process Table")
                .with_description("Active agent sessions and call counts")
                .with_mime_type("application/json"),
            Arc::new(move |uri: String, _ctx| {
                let pt = pt.clone();
                Box::pin(async move {
                    let agents = pt.snapshot();
                    let json = serde_json::json!({ "agents": agents });
                    noren_core::protocol::ReadResourceResult::new(vec![
                        noren_core::protocol::ResourceContent::TextResourceContents {
                            uri,
                            mime_type: Some("application/json".to_string()),
                            text: serde_json::to_string_pretty(&json).unwrap_or_default(),
                            meta: None,
                        },
                    ])
                })
            }),
        );
    }

    // noren://sessions
    {
        let ss = session_store.clone();
        builder = builder.resource(
            noren_protocol::RawResource::new("noren://sessions", "Active Sessions")
                .with_description("List of active MCP sessions")
                .with_mime_type("application/json"),
            Arc::new(move |uri: String, _ctx| {
                let ss = ss.clone();
                Box::pin(async move {
                    let sessions = ss.list_all();
                    let count = sessions.len();
                    let session_list: Vec<serde_json::Value> = sessions
                        .iter()
                        .map(|s| {
                            serde_json::json!({
                                "id": s.id,
                                "agent": s.agent.name,
                                "created_at": s.created_at,
                            })
                        })
                        .collect();
                    let json = serde_json::json!({
                        "count": count,
                        "sessions": session_list,
                    });
                    noren_core::protocol::ReadResourceResult::new(vec![
                        noren_core::protocol::ResourceContent::TextResourceContents {
                            uri,
                            mime_type: Some("application/json".to_string()),
                            text: serde_json::to_string_pretty(&json).unwrap_or_default(),
                            meta: None,
                        },
                    ])
                })
            }),
        );
    }

    // noren://metrics
    {
        let pt = process_table.clone();
        let ss = session_store.clone();
        let boot = boot_instant;
        builder = builder.resource(
            noren_protocol::RawResource::new("noren://metrics", "Gateway Metrics")
                .with_description("Gateway metrics: call counts, sessions, uptime")
                .with_mime_type("text/plain"),
            Arc::new(move |uri: String, _ctx| {
                let pt = pt.clone();
                let ss = ss.clone();
                Box::pin(async move {
                    let snapshot = pt.snapshot();
                    let total_calls: u64 = snapshot.iter().map(|a| a.call_count).sum();
                    let total_denied: u64 = snapshot.iter().map(|a| a.denied_count).sum();
                    let session_count = ss.count();
                    let uptime = boot.elapsed().as_secs();
                    let text = format!(
                        "# noren gateway metrics\n\
                         noren_uptime_seconds {uptime}\n\
                         noren_sessions_active {session_count}\n\
                         konro_agents_active {}\n\
                         noren_tool_calls_total {total_calls}\n\
                         noren_tool_calls_denied_total {total_denied}\n",
                        snapshot.len(),
                    );
                    noren_core::protocol::ReadResourceResult::new(vec![
                        noren_core::protocol::ResourceContent::TextResourceContents {
                            uri,
                            mime_type: Some("text/plain".to_string()),
                            text,
                            meta: None,
                        },
                    ])
                })
            }),
        );
    }

    // noren://tools
    {
        let cell = Arc::clone(server_cell);
        builder = builder.resource(
            noren_protocol::RawResource::new("noren://tools", "Registered Tools")
                .with_description("List of all registered MCP tools")
                .with_mime_type("application/json"),
            Arc::new(move |uri: String, _ctx| {
                let cell = Arc::clone(&cell);
                Box::pin(async move {
                    let (count, tools) = match cell.get() {
                        Some(server) => {
                            let names = server.tool_names();
                            (names.len(), names)
                        }
                        None => (0, vec!["(server not yet initialized)".to_string()]),
                    };
                    let json = serde_json::json!({
                        "count": count,
                        "tools": tools,
                    });
                    noren_core::protocol::ReadResourceResult::new(vec![
                        noren_core::protocol::ResourceContent::TextResourceContents {
                            uri,
                            mime_type: Some("application/json".to_string()),
                            text: serde_json::to_string_pretty(&json).unwrap_or_default(),
                            meta: None,
                        },
                    ])
                })
            }),
        );
    }

    // noren://version
    {
        let boot = boot_instant;
        builder = builder.resource(
            noren_protocol::RawResource::new("noren://version", "Server Version")
                .with_description("Server name, version, protocol version, uptime")
                .with_mime_type("application/json"),
            Arc::new(move |uri: String, _ctx| {
                Box::pin(async move {
                    let json = serde_json::json!({
                        "name": "navra",
                        "version": env!("CARGO_PKG_VERSION"),
                        "protocol_version": noren_core::protocol::PROTOCOL_VERSION,
                        "crates": 20,
                        "uptime_secs": boot.elapsed().as_secs(),
                    });
                    noren_core::protocol::ReadResourceResult::new(vec![
                        noren_core::protocol::ResourceContent::TextResourceContents {
                            uri,
                            mime_type: Some("application/json".to_string()),
                            text: serde_json::to_string_pretty(&json).unwrap_or_default(),
                            meta: None,
                        },
                    ])
                })
            }),
        );
    }
    tracing::info!("Registered noren:// kernel introspection resources");

    builder
}
