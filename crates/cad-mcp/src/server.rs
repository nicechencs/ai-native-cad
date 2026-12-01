//! JSON-RPC dispatch for MCP tools, resources, and prompts.
//!
//! This module owns the open document session and forwards every tool call.
//! It does not evaluate geometry or edit the graph itself.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use cad_runtime::{Actor, DocumentRuntime, DocumentSession, RuntimeMode};
use serde_json::{Value, json};

use crate::error::GatewayError;
use crate::http::HttpClient;
use crate::prompts::{get_prompt, list_prompts};
use crate::protocol::{self, RpcRequest, failure, parse_request, success};
use crate::resources::{list_resources, read_resource};
use crate::sanitize::sanitize_untrusted_label;
use crate::tools::{
    TOOL_NAMES, call_tool_with_context, named_branch_policy, preview_branch, tool_error_result,
    tools_list_result,
};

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

struct HttpSession {
    client: HttpClient,
    actor: Option<Actor>,
}

#[derive(Default)]
struct HttpSessions {
    sessions: HashMap<String, HttpSession>,
    // Index the branch slot to detect collisions after identifier sanitization.
    preview_owners: HashMap<String, (HttpClient, Actor)>,
}

impl HttpSessions {
    fn open(&mut self, mut client: HttpClient) -> String {
        let mut id = cad_observe::ids::new_trace_id();
        while self.sessions.contains_key(&id) {
            id = cad_observe::ids::new_trace_id();
        }
        client.session_id = Some(id.clone());
        self.sessions.insert(
            id.clone(),
            HttpSession {
                client,
                actor: None,
            },
        );
        id
    }

    fn claim(&mut self, client: &HttpClient, actor: Actor) -> Result<(), GatewayError> {
        let transport_session = client
            .session_id
            .as_ref()
            .and_then(|id| self.sessions.get_mut(id));
        if transport_session
            .as_ref()
            .and_then(|session| session.actor.as_ref())
            .is_some_and(|bound| *bound != actor)
        {
            return Err(GatewayError::unauthorized(
                "HTTP session is bound to a different actor",
            ));
        }
        let branch = preview_branch(&actor);
        if let Some((owner, principal)) = self.preview_owners.get(&branch) {
            if owner != client || *principal != actor {
                return Err(GatewayError::unauthorized(
                    "preview identity belongs to another HTTP session",
                ));
            }
        } else {
            self.preview_owners
                .insert(branch, (client.clone(), actor.clone()));
        }
        if let Some(session) = transport_session {
            session.actor = Some(actor);
        }
        Ok(())
    }

    fn authorize_tool(
        &mut self,
        client: &HttpClient,
        document: &DocumentSession,
        name: &str,
        args: &Value,
        header_approval_present: bool,
    ) -> Result<Option<Actor>, GatewayError> {
        let action = args["action"].as_str().unwrap_or_default();
        let mut actor = client
            .session_id
            .as_ref()
            .and_then(|id| self.sessions.get(id))
            .and_then(|session| session.actor.clone());
        let actor_call =
            name == "cad_apply_commands" || (name == "cad_sync_kcl_view" && action == "sync");
        if actor_call {
            // Invalid claims are rejected by the tool's existing actor validation.
            if let Ok(claim @ Actor::ExternalAgent { .. }) =
                serde_json::from_value::<Actor>(args["actor"].clone())
                && let Actor::ExternalAgent {
                    client: label,
                    session_id,
                } = &claim
                && !label.trim().is_empty()
                && !session_id.trim().is_empty()
            {
                self.claim(client, claim.clone())?;
                actor = Some(claim);
            }
        }
        let target = match name {
            "cad_apply_commands" => match args["branch_policy"].as_str().unwrap_or("preview") {
                "preview" => actor.as_ref().map(preview_branch),
                "active" if document.mode() == RuntimeMode::LiveAttached => {
                    actor.as_ref().map(preview_branch)
                }
                "active" => Some(document.active_branch().to_owned()),
                policy => named_branch_policy(policy).map(str::to_owned),
            },
            "cad_sync_kcl_view" if action == "sync" => Some(document.active_branch().to_owned()),
            "cad_branch_control"
                if matches!(
                    action,
                    "commit_preview" | "discard_preview" | "request_review"
                ) =>
            {
                Some(
                    args["branch"]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .unwrap_or(document.active_branch())
                        .to_owned(),
                )
            }
            "cad_branch_control" if matches!(action, "undo" | "redo") => {
                Some(document.active_branch().to_owned())
            }
            _ => None,
        };
        if let Some((owner, principal)) = target
            .as_ref()
            .and_then(|branch| self.preview_owners.get(branch))
        {
            let has_host_approval = document.mode() == RuntimeMode::LiveAttached
                && action != "request_review"
                && (header_approval_present || args["approval_token"].is_string());
            let owns_target = owner == client
                && (actor.as_ref() == Some(principal)
                    || (!actor_call && client.session_id.is_none()));
            if !has_host_approval && !owns_target {
                return Err(GatewayError::unauthorized(
                    "preview belongs to another HTTP principal",
                ));
            }
        }
        Ok(actor)
    }
}

/// One MCP session bound to one `.aicad` document.
pub struct McpServer {
    session: DocumentSession,
    metrics: Arc<McpToolMetrics>,
    http_sessions: HttpSessions,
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
        Ok(Self::from_session(session))
    }

    pub fn from_session(session: DocumentSession) -> Self {
        Self {
            session,
            metrics: Arc::new(McpToolMetrics::new()),
            http_sessions: HttpSessions::default(),
        }
    }

    pub fn tool_metrics(&self) -> Arc<McpToolMetrics> {
        Arc::clone(&self.metrics)
    }

    pub fn tool_counts_snapshot(&self) -> McpToolCountsSnapshot {
        self.metrics.snapshot()
    }

    /// Reload the same document while retaining authenticated HTTP sessions and their actor bindings.
    pub fn replace_document_session(
        &mut self,
        mut session: DocumentSession,
    ) -> Result<(), GatewayError> {
        if session.path() != self.session.path()
            || session.workspace_root() != self.session.workspace_root()
            || session.mode() != self.session.mode()
        {
            return Err(GatewayError::invalid(
                "MCP reload requires the same document and runtime mode",
            ));
        }
        session.clear_live_attach_approvals();
        self.session = session;
        Ok(())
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

    /// Handle one message after HTTP bearer and origin validation.
    pub(crate) fn handle_http_message(
        &mut self,
        line: &str,
        client: &HttpClient,
        approval_token: Option<&str>,
    ) -> Result<(Option<String>, Option<String>), ()> {
        if let Some(id) = &client.session_id
            && !self
                .http_sessions
                .sessions
                .get(id)
                .is_some_and(|session| session.client == *client)
        {
            return Err(());
        }
        let request = match Self::parse_message(line) {
            Ok(request) => request,
            Err(response) => return Ok((Some(response), None)),
        };
        let Some(id) = request.id else {
            return Ok((None, None));
        };
        let session_id = if request.method == "initialize" && client.session_id.is_none() {
            Some(self.http_sessions.open(client.clone()))
        } else {
            None
        };
        let response = self.dispatch(
            &id,
            &request.method,
            &request.params,
            Some((client, approval_token)),
        );
        Ok((Some(response.to_string()), session_id))
    }

    /// Handle one JSON-RPC message. Notifications return `None`.
    pub fn handle_message(&mut self, line: &str) -> Option<String> {
        let request = match Self::parse_message(line) {
            Ok(request) => request,
            Err(response) => return Some(response),
        };
        let id = request.id?;
        Some(
            self.dispatch(&id, &request.method, &request.params, None)
                .to_string(),
        )
    }

    fn parse_message(line: &str) -> Result<RpcRequest, String> {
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
                return Err(failure(None, code, err.message).to_string());
            }
        };
        Ok(request)
    }

    fn dispatch(
        &mut self,
        id: &Value,
        method: &str,
        params: &Value,
        http: Option<(&HttpClient, Option<&str>)>,
    ) -> Value {
        match method {
            "initialize" => success(id, initialize_result(params)),
            "ping" => success(id, json!({})),
            "tools/list" => success(id, tools_list_result()),
            "tools/call" => self.tools_call(id, params, http),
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

    fn tools_call(
        &mut self,
        id: &Value,
        params: &Value,
        http: Option<(&HttpClient, Option<&str>)>,
    ) -> Value {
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
        let result = (|| {
            let http_actor = match http {
                Some((client, token)) => self.http_sessions.authorize_tool(
                    client,
                    &self.session,
                    name,
                    &arguments,
                    token.is_some(),
                )?,
                None => None,
            };
            call_tool_with_context(
                &mut self.session,
                name,
                &arguments,
                http.is_some(),
                http.and_then(|(_, token)| token),
                http_actor.as_ref(),
            )
        })();
        match result {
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
