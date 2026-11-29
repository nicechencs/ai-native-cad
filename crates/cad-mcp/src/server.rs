//! JSON-RPC dispatch for MCP tools, resources, and prompts.
//!
//! This module owns the open document session and forwards every tool call.
//! It does not evaluate geometry or edit the graph itself.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use cad_runtime::{DocumentRuntime, DocumentSession};
use serde_json::{Value, json};

use crate::error::GatewayError;
use crate::prompts::{get_prompt, list_prompts};
use crate::protocol::{self, failure, parse_request, success};
use crate::resources::{list_resources, read_resource};
use crate::sanitize::sanitize_untrusted_label;
use crate::tools::{TOOL_NAMES, call_tool_with_context, tool_error_result, tools_list_result};

const KNOWN_PROTOCOL_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];

/// Invocation counts (`ok`, `err`) for a single known MCP tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInvocationCount {
    pub name: &'static str,
    pub ok: u64,
    pub err: u64,
}

/// Thread-safe snapshot of known MCP tool invocation counts and unknown tool errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolCountsSnapshot {
    pub tools: Vec<ToolInvocationCount>,
    pub unknown_errors: u64,
}

#[derive(Debug)]
struct ToolAtomicPair {
    name: &'static str,
    ok: AtomicU64,
    err: AtomicU64,
}

/// Lock-free atomic MCP tool counters safe to share across host threads via `Arc<McpToolMetrics>`.
#[derive(Debug)]
pub struct McpToolMetrics {
    tools: [ToolAtomicPair; 8],
    unknown_errors: AtomicU64,
}

impl Default for McpToolMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl McpToolMetrics {
    pub fn new() -> Self {
        Self {
            tools: TOOL_NAMES.map(|name| ToolAtomicPair {
                name,
                ok: AtomicU64::new(0),
                err: AtomicU64::new(0),
            }),
            unknown_errors: AtomicU64::new(0),
        }
    }

    pub fn record(&self, tool_name: &str, ok: bool) {
        if let Some(entry) = self.tools.iter().find(|entry| entry.name == tool_name) {
            if ok {
                entry.ok.fetch_add(1, Ordering::Relaxed);
            } else {
                entry.err.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            self.unknown_errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Non-destructive snapshot of cumulative tool invocation counts.
    pub fn snapshot(&self) -> McpToolCountsSnapshot {
        McpToolCountsSnapshot {
            tools: self
                .tools
                .iter()
                .map(|entry| ToolInvocationCount {
                    name: entry.name,
                    ok: entry.ok.load(Ordering::Relaxed),
                    err: entry.err.load(Ordering::Relaxed),
                })
                .collect(),
            unknown_errors: self.unknown_errors.load(Ordering::Relaxed),
        }
    }

    /// Atomically swap all counters to zero and return the delta snapshot.
    pub fn take_snapshot(&self) -> McpToolCountsSnapshot {
        McpToolCountsSnapshot {
            tools: self
                .tools
                .iter()
                .map(|entry| ToolInvocationCount {
                    name: entry.name,
                    ok: entry.ok.swap(0, Ordering::Relaxed),
                    err: entry.err.swap(0, Ordering::Relaxed),
                })
                .collect(),
            unknown_errors: self.unknown_errors.swap(0, Ordering::Relaxed),
        }
    }
}

/// One MCP session bound to one `.aicad` document.
pub struct McpServer {
    session: DocumentSession,
    metrics: Arc<McpToolMetrics>,
    in_http_request: bool,
    http_approval_token: Option<String>,
}

impl McpServer {
    /// Open a headless document. `document` must stay inside `workspace`.
    pub fn open_headless(
        workspace: impl AsRef<Path>,
        document: impl AsRef<Path>,
        project_name: impl Into<String>,
    ) -> Result<Self, GatewayError> {
        let runtime = DocumentRuntime::headless(workspace)?;
        let session = runtime.create_session(document, project_name)?;
        Ok(Self {
            session,
            metrics: Arc::new(McpToolMetrics::new()),
            in_http_request: false,
            http_approval_token: None,
        })
    }

    pub fn from_session(session: DocumentSession) -> Self {
        Self {
            session,
            metrics: Arc::new(McpToolMetrics::new()),
            in_http_request: false,
            http_approval_token: None,
        }
    }

    pub fn tool_metrics(&self) -> Arc<McpToolMetrics> {
        Arc::clone(&self.metrics)
    }

    pub fn tool_counts_snapshot(&self) -> McpToolCountsSnapshot {
        self.metrics.snapshot()
    }

    pub fn session(&self) -> &DocumentSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut DocumentSession {
        &mut self.session
    }

    pub fn into_session(self) -> DocumentSession {
        self.session
    }

    /// Handle one JSON-RPC message over an untrusted HTTP transport with an optional
    /// `X-Aicad-Approval-Token` header fallback.
    pub(crate) fn handle_http_message(
        &mut self,
        line: &str,
        approval_token: Option<&str>,
    ) -> Option<String> {
        self.in_http_request = true;
        self.http_approval_token = approval_token.map(str::to_owned);
        let result = self.handle_message(line);
        self.in_http_request = false;
        self.http_approval_token = None;
        result
    }

    /// Handle one JSON-RPC message. Notifications return `None`.
    pub fn handle_message(&mut self, line: &str) -> Option<String> {
        let request = match parse_request(line) {
            Ok(request) => request,
            Err(err) => {
                let code = if err.code == "E_JSONRPC_PARSE" {
                    -32700
                } else {
                    -32600
                };
                cad_observe::tracing::warn!(
                    component = "cad-mcp",
                    operation = "parse_request",
                    diagnostic_code = err.code,
                    error_type = "JsonRpcError",
                    native_status = code,
                    "{}",
                    cad_observe::sanitize_message(&err.message)
                );
                return Some(failure(None, code, err.message).to_string());
            }
        };
        let Some(id) = request.id else {
            return None;
        };
        Some(self.dispatch(&id, &request.method, &request.params).to_string())
    }

    fn dispatch(&mut self, id: &Value, method: &str, params: &Value) -> Value {
        match method {
            "initialize" => success(id, initialize_result(params)),
            "ping" => success(id, json!({})),
            "tools/list" => success(id, tools_list_result()),
            "tools/call" => self.tools_call(id, params),
            "resources/list" => success(id, list_resources()),
            "resources/read" => self.resources_read(id, params),
            "prompts/list" => success(id, list_prompts()),
            "prompts/get" => match get_prompt(params) {
                Ok(prompt) => success(id, prompt),
                Err(err) => {
                    cad_observe::tracing::warn!(
                        component = "cad-mcp",
                        operation = "prompts/get",
                        diagnostic_code = err.code,
                        error_type = "PromptError",
                        native_status = -32602i32,
                        "{}",
                        cad_observe::sanitize_message(&err.message)
                    );
                    failure(Some(id), -32602, err.to_string())
                }
            },
            _ => {
                let safe_method = cad_observe::sanitize_message(&sanitize_untrusted_label(method));
                cad_observe::tracing::warn!(
                    component = "cad-mcp",
                    operation = "dispatch",
                    error_type = "MethodNotFound",
                    native_status = -32601i32,
                    "method not found: {safe_method}"
                );
                failure(Some(id), -32601, format!("method not found: {method}"))
            }
        }
    }

    fn tools_call(&mut self, id: &Value, params: &Value) -> Value {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            cad_observe::tracing::warn!(
                component = "cad-mcp",
                operation = "tools/call",
                error_type = "InvalidParams",
                native_status = -32602i32,
                "tools/call requires name"
            );
            return failure(Some(id), -32602, "tools/call requires name");
        };
        let safe_name = match TOOL_NAMES.iter().copied().find(|&known| known == name) {
            Some(known) => Cow::Borrowed(known),
            None => Cow::Owned(cad_observe::sanitize_message(&sanitize_untrusted_label(
                name,
            ))),
        };
        let started = Instant::now();
        let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        match call_tool_with_context(
            &mut self.session,
            name,
            &arguments,
            self.in_http_request,
            self.http_approval_token.as_deref(),
        ) {
            Ok(result) => {
                self.metrics.record(name, true);
                cad_observe::tracing::info!(
                    component = "cad-mcp",
                    operation = %safe_name,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "mcp tool call ok"
                );
                success(id, result)
            }
            Err(err) => {
                self.metrics.record(name, false);
                cad_observe::tracing::warn!(
                    component = "cad-mcp",
                    operation = %safe_name,
                    duration_ms = started.elapsed().as_millis() as u64,
                    diagnostic_code = err.code,
                    error_type = "ToolError",
                    "{}",
                    cad_observe::sanitize_message(&err.message)
                );
                success(id, tool_error_result(&err))
            }
        }
    }

    fn resources_read(&mut self, id: &Value, params: &Value) -> Value {
        let Some(uri) = params.get("uri").and_then(Value::as_str) else {
            cad_observe::tracing::warn!(
                component = "cad-mcp",
                operation = "resources/read",
                error_type = "InvalidParams",
                native_status = -32602i32,
                "resources/read requires uri"
            );
            return failure(Some(id), -32602, "resources/read requires uri");
        };
        match read_resource(uri) {
            Ok(body) => success(id, body),
            Err(err) => {
                cad_observe::tracing::warn!(
                    component = "cad-mcp",
                    operation = "resources/read",
                    diagnostic_code = err.code,
                    error_type = "ResourceError",
                    native_status = -32602i32,
                    "{}",
                    cad_observe::sanitize_message(&err.message)
                );
                failure(Some(id), -32602, err.to_string())
            }
        }
    }
}

fn initialize_result(params: &Value) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or("");
    let protocol_version = if KNOWN_PROTOCOL_VERSIONS.contains(&requested) {
        requested
    } else {
        protocol::PROTOCOL_VERSION
    };
    json!({
        "protocolVersion": protocol_version,
        "capabilities": {
            "tools": { "listChanged": false },
            "resources": { "listChanged": false },
            "prompts": { "listChanged": false }
        },
        "serverInfo": {
            "name": protocol::SERVER_NAME,
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}
