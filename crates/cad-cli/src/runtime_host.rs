//! Open a headless `.aicad` session (or attach to a live desktop host) and call MCP tools.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use cad_mcp::McpServer;
use cad_runtime::{
    DocumentRuntime, DocumentSession, RuntimeDiscoveryInfo, read_runtime_discovery,
    resolve_in_workspace, sha256_hex,
};
use serde_json::{Value, json};

const LIVE_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const LIVE_MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

pub(crate) struct HostError {
    pub code: String,
    pub message: String,
}

impl HostError {
    pub(crate) fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub(crate) fn from_runtime(err: cad_runtime::RuntimeError) -> Self {
        Self {
            code: err.code().to_owned(),
            message: err.to_string(),
        }
    }
}

/// Authenticated single-request client for a live desktop loopback MCP host.
pub(crate) struct LiveClient {
    port: u16,
    path: String,
    token: String,
}

/// Probe the workspace for an active desktop Live-Attach host unless `headless` is set
/// or an explicit `--project` points to a different document than the active live host.
pub(crate) fn try_live_client(
    workspace: &Path,
    project: Option<&Path>,
    headless: bool,
) -> Option<LiveClient> {
    if headless {
        return None;
    }
    let _target = crate::live_proxy::try_attach(workspace, project)?;
    let info = read_runtime_discovery(workspace).ok()?;
    if !discovery_matches_explicit_project(workspace, project, &info) {
        return None;
    }
    let (port, path) = parse_loopback_endpoint(&info.ipc_endpoint)?;
    let token = resolve_bearer_token(&info)?;
    Some(LiveClient { port, path, token })
}

pub(crate) fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

pub(crate) fn discovery_matches_explicit_project(
    workspace: &Path,
    project: Option<&Path>,
    info: &RuntimeDiscoveryInfo,
) -> bool {
    let Some(explicit) = project else {
        return true;
    };
    let active = info.active_project.trim();
    if active.is_empty() {
        return false;
    }
    let Ok(explicit) = resolve_in_workspace(workspace, &strip_windows_verbatim(explicit)) else {
        return false;
    };
    let Ok(active) = resolve_in_workspace(workspace, &strip_windows_verbatim(Path::new(active)))
    else {
        return false;
    };
    explicit.is_file()
        && active.is_file()
        && cad_container::same_target_path(&explicit, &active).unwrap_or(false)
}

impl LiveClient {
    pub(crate) fn open_desktop_project(&self, project: &Path) -> Result<(), HostError> {
        let err = || {
            HostError::new(
                cad_observe::codes::R011_IPC_FAILED,
                "The Live-Attach desktop did not accept the open request",
            )
        };
        let path = project.to_str().ok_or_else(|| {
            HostError::new(
                "E400_INVALID_ARGUMENT",
                "Live-Attach requires a Unicode project path",
            )
        })?;
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "desktop/open_project", "params": { "path": path },
        });
        let raw = post_json_with_timeout(self, &request.to_string(), Some(LIVE_CONNECT_TIMEOUT))
            .map_err(|_| err())?;
        let reply: Value = serde_json::from_str(&raw).map_err(|_| err())?;
        if reply["result"]["accepted"] == true {
            Ok(())
        } else {
            Err(err())
        }
    }

    pub(crate) fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, HostError> {
        let span = tracing::info_span!(
            "live_mcp_tool",
            component = "cad-cli",
            operation = name
        );
        let _entered = span.enter();
        let started = std::time::Instant::now();
        let request = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments,
            }
        });
        let raw = post_json(self, &request.to_string()).map_err(|err| {
            let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
            tracing::error!(
                duration_ms,
                code = cad_observe::codes::R011_IPC_FAILED,
                error_type = "LiveAttachToolError",
                "live-attach MCP tool `{name}` failed: {}",
                cad_observe::sanitize_message(&err.to_string())
            );
            HostError::new("E_IO", format!("live-attach MCP tool `{name}` failed: {err}"))
        })?;
        let parsed = parse_mcp_tool_response(name, &raw);
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        match &parsed {
            Ok(_) => tracing::info!(duration_ms, "live-attach MCP tool ok"),
            Err(err) => tracing::error!(
                duration_ms,
                code = cad_observe::codes::R011_IPC_FAILED,
                error_type = %err.code,
                "{}",
                cad_observe::sanitize_message(&err.message)
            ),
        }
        parsed
    }
}

pub(crate) fn require_project(project: Option<&Path>) -> Result<&Path, HostError> {
    project.ok_or_else(|| {
        HostError::new(
            "E400_INVALID_ARGUMENT",
            "--project is required when no desktop host is active",
        )
    })
}

pub(crate) fn open_existing(
    workspace: &Path,
    project: &Path,
) -> Result<DocumentSession, HostError> {
    let runtime = DocumentRuntime::headless(workspace).map_err(HostError::from_runtime)?;
    let resolved =
        resolve_in_workspace(runtime.workspace_root(), project).map_err(HostError::from_runtime)?;
    if !resolved.is_file() {
        tracing::error!(
            component = "cad-cli",
            operation = "runtime_open_existing",
            code = cad_observe::codes::R016_IO_ERROR,
            error_type = "ProjectNotFound",
            path = %resolved.display(),
            "headless .aicad project does not exist"
        );
        return Err(HostError::new(
            "E_IO",
            format!("project `{}` does not exist", project.display()),
        ));
    }
    tracing::debug!(
        component = "cad-cli",
        operation = "runtime_open_existing",
        path = %resolved.display(),
        "opening existing headless .aicad session"
    );
    runtime.open_session(&resolved).map_err(|err| {
        let host_err = HostError::from_runtime(err);
        tracing::error!(
            component = "cad-cli",
            operation = "runtime_open_existing",
            code = cad_observe::codes::R016_IO_ERROR,
            error_type = %host_err.code,
            path = %resolved.display(),
            "{}",
            cad_observe::sanitize_message(&host_err.message)
        );
        host_err
    })
}

pub(crate) fn open_or_create(
    workspace: &Path,
    project: &Path,
) -> Result<DocumentSession, HostError> {
    let runtime = DocumentRuntime::headless(workspace).map_err(HostError::from_runtime)?;
    let resolved =
        resolve_in_workspace(runtime.workspace_root(), project).map_err(HostError::from_runtime)?;
    if resolved.is_file() {
        tracing::debug!(
            component = "cad-cli",
            operation = "runtime_open_or_create",
            path = %resolved.display(),
            "opening existing headless .aicad session"
        );
        return runtime.open_session(&resolved).map_err(|err| {
            let host_err = HostError::from_runtime(err);
            tracing::error!(
                component = "cad-cli",
                operation = "runtime_open_or_create",
                code = cad_observe::codes::R016_IO_ERROR,
                error_type = %host_err.code,
                path = %resolved.display(),
                "{}",
                cad_observe::sanitize_message(&host_err.message)
            );
            host_err
        });
    }
    if resolved.exists() {
        tracing::error!(
            component = "cad-cli",
            operation = "runtime_open_or_create",
            code = cad_observe::codes::R016_IO_ERROR,
            error_type = "InvalidProjectPath",
            path = %resolved.display(),
            "project path is not a file"
        );
        return Err(HostError::new(
            "E_IO",
            format!("project path `{}` is not a file", resolved.display()),
        ));
    }
    if let Some(parent) = resolved.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            tracing::error!(
                component = "cad-cli",
                operation = "runtime_open_or_create",
                code = cad_observe::codes::R016_IO_ERROR,
                error_type = "CreateParentDirError",
                path = %parent.display(),
                "{}",
                cad_observe::sanitize_message(&err.to_string())
            );
            HostError::new(
                "E_IO",
                format!("cannot create `{}`: {err}", parent.display()),
            )
        })?;
    }
    tracing::debug!(
        component = "cad-cli",
        operation = "runtime_open_or_create",
        path = %resolved.display(),
        "creating headless .aicad session"
    );
    runtime
        .create_session(&resolved, project_name(&resolved))
        .map_err(|err| {
            let host_err = HostError::from_runtime(err);
            tracing::error!(
                component = "cad-cli",
                operation = "runtime_open_or_create",
                code = cad_observe::codes::R016_IO_ERROR,
                error_type = %host_err.code,
                path = %resolved.display(),
                "{}",
                cad_observe::sanitize_message(&host_err.message)
            );
            host_err
        })
}

/// Run one MCP tool against `session` and return the tool JSON payload.
pub(crate) fn mcp_tool_call(
    session: DocumentSession,
    name: &str,
    arguments: Value,
) -> Result<Value, HostError> {
    let span = tracing::info_span!(
        "mcp_tool_call",
        component = "cad-cli",
        operation = name
    );
    let _entered = span.enter();
    let started = std::time::Instant::now();
    let mut server = McpServer::from_session(session);
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments,
        }
    });
    let raw = server
        .handle_message(&request.to_string())
        .ok_or_else(|| HostError::new("E_IO", format!("MCP tool `{name}` returned no response")))?;
    let parsed = parse_mcp_tool_response(name, &raw);
    let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    match &parsed {
        Ok(_) => tracing::info!(duration_ms, "headless MCP tool ok"),
        Err(err) => tracing::error!(
            duration_ms,
            code = cad_observe::codes::R011_IPC_FAILED,
            error_type = %err.code,
            "{}",
            cad_observe::sanitize_message(&err.message)
        ),
    }
    parsed
}

fn parse_mcp_tool_response(name: &str, raw: &str) -> Result<Value, HostError> {
    let envelope: Value = serde_json::from_str(raw.trim())
        .map_err(|err| HostError::new("E_IO", format!("MCP response is not JSON: {err}")))?;
    if let Some(error) = envelope.get("error") {
        return Err(HostError::new(
            "E_IO",
            format!("MCP tool `{name}` failed: {error}"),
        ));
    }
    let result = &envelope["result"];
    let text = result["content"]
        .get(0)
        .and_then(|item| item.get("text"))
        .and_then(Value::as_str)
        .ok_or_else(|| HostError::new("E_IO", format!("MCP tool `{name}` returned no text")))?;
    let payload: Value = serde_json::from_str(text).map_err(|err| {
        HostError::new(
            "E_IO",
            format!("MCP tool `{name}` payload is not JSON: {err}"),
        )
    })?;
    if result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let code = payload
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("E_RUNTIME");
        let message = payload
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("MCP tool failed");
        return Err(HostError::new(code, message));
    }
    Ok(payload)
}

fn parse_loopback_endpoint(endpoint: &str) -> Option<(u16, String)> {
    let rest = endpoint.strip_prefix("http://127.0.0.1:")?;
    let (port_text, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if port_text.is_empty() || !port_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let port = port_text.parse::<u16>().ok()?;
    if port == 0 || !path.starts_with('/') || !path.bytes().all(|b| matches!(b, b'!'..=b'~')) {
        return None;
    }
    Some((port, path.to_owned()))
}

fn resolve_bearer_token(info: &RuntimeDiscoveryInfo) -> Option<String> {
    if let Some(token) = nonempty_env("AICAD_LIVE_ATTACH_TOKEN") {
        return verified_token(&token, &info.auth_token_sha256);
    }
    let path = token_file_path(&info.auth_token_sha256)?;
    let text = std::fs::read_to_string(path).ok()?;
    let token = text.trim();
    if token.is_empty() {
        None
    } else {
        verified_token(token, &info.auth_token_sha256)
    }
}

fn verified_token(token: &str, expected_sha256: &str) -> Option<String> {
    if token.len() != 64 || !token.is_ascii() {
        return None;
    }
    let bytes = token.as_bytes();
    let mut decoded = Vec::with_capacity(32);
    let mut index = 0;
    while index < bytes.len() {
        let hi = from_hex(bytes[index])?;
        let lo = from_hex(bytes[index + 1])?;
        decoded.push((hi << 4) | lo);
        index += 2;
    }
    if sha256_hex(&decoded).eq_ignore_ascii_case(expected_sha256) {
        Some(token.to_owned())
    } else {
        None
    }
}

fn from_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn token_file_path(auth_token_sha256: &str) -> Option<PathBuf> {
    if auth_token_sha256.len() != 64
        || !auth_token_sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let prefix = &auth_token_sha256[..16];
    Some(token_dir()?.join(format!("{prefix}.token")))
}

fn token_dir() -> Option<PathBuf> {
    if let Some(dir) = nonempty_env("AICAD_TOKEN_DIR") {
        return Some(PathBuf::from(dir));
    }
    #[cfg(windows)]
    {
        if let Some(local) = nonempty_env("LOCALAPPDATA") {
            return Some(PathBuf::from(local).join("aicad").join("tokens"));
        }
        nonempty_env("USERPROFILE")
            .map(|profile| PathBuf::from(profile).join(".aicad").join("tokens"))
    }
    #[cfg(not(windows))]
    {
        if let Some(runtime) = nonempty_env("XDG_RUNTIME_DIR") {
            return Some(PathBuf::from(runtime).join("aicad").join("tokens"));
        }
        nonempty_env("HOME").map(|home| {
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("aicad")
                .join("tokens")
        })
    }
}

fn nonempty_env(name: &str) -> Option<String> {
    let value = std::env::var(name).ok()?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn post_json(client: &LiveClient, body: &str) -> std::io::Result<String> {
    post_json_with_timeout(client, body, None)
}

fn post_json_with_timeout(
    client: &LiveClient,
    body: &str,
    timeout: Option<Duration>,
) -> std::io::Result<String> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, client.port));
    let mut stream = TcpStream::connect_timeout(&addr, LIVE_CONNECT_TIMEOUT)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    let header = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Connection: close\r\n\
         Content-Type: application/json\r\n\
         Authorization: Bearer {token}\r\n\
         Origin: http://127.0.0.1:{port}\r\n\
         Content-Length: {length}\r\n\
         \r\n",
        path = client.path,
        port = client.port,
        token = client.token,
        length = body.len(),
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()?;

    let mut buf = Vec::new();
    let mut tmp = [0_u8; 4096];
    let header_end = loop {
        if buf.len() > 64 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "live-attach HTTP headers too large",
            ));
        }
        let read = read_some(&mut stream, &mut tmp)?;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "live-attach closed before HTTP headers",
            ));
        }
        buf.extend_from_slice(&tmp[..read]);
        if let Some(end) = find_header_end(&buf) {
            break end;
        }
    };
    let head = std::str::from_utf8(&buf[..header_end]).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid HTTP header UTF-8")
    })?;
    let status = parse_status(head)?;
    let body_bytes = if let Some(length) = content_length(head) {
        if length > LIVE_MAX_BODY_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "live-attach response too large",
            ));
        }
        while buf.len().saturating_sub(header_end) < length {
            let read = read_some(&mut stream, &mut tmp)?;
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "truncated live-attach response",
                ));
            }
            buf.extend_from_slice(&tmp[..read]);
        }
        &buf[header_end..header_end + length]
    } else {
        loop {
            if buf.len().saturating_sub(header_end) > LIVE_MAX_BODY_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "live-attach response too large",
                ));
            }
            let read = read_some(&mut stream, &mut tmp)?;
            if read == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..read]);
        }
        &buf[header_end..]
    };
    let text = std::str::from_utf8(body_bytes)
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid HTTP body UTF-8")
        })?
        .to_owned();
    if status != 200 {
        return Err(std::io::Error::other(format!(
            "live-attach returned HTTP {status}: {}",
            text.trim()
        )));
    }
    Ok(text)
}

fn read_some(stream: &mut TcpStream, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match stream.read(buf) {
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
        .or_else(|| {
            buf.windows(2)
                .position(|window| window == b"\n\n")
                .map(|index| index + 2)
        })
}

fn parse_status(head: &str) -> std::io::Result<u16> {
    let line = head.lines().next().unwrap_or("").trim_end_matches('\r');
    let mut parts = line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "live-attach response is not HTTP",
        ));
    }
    parts
        .next()
        .unwrap_or("")
        .parse::<u16>()
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "live-attach HTTP status is invalid",
            )
        })
}

fn content_length(head: &str) -> Option<usize> {
    for line in head.lines() {
        let Some((key, value)) = line.trim_end_matches('\r').split_once(':') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("content-length") {
            return value.trim().parse().ok();
        }
    }
    None
}

fn project_name(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::trim)
        .filter(|stem| !stem.is_empty())
        .unwrap_or("project")
        .to_owned()
}

pub(crate) fn display_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) struct DaemonSessionError {
    pub(crate) invalid_params: bool,
    pub(crate) message: String,
}

impl DaemonSessionError {
    fn from_runtime(err: cad_runtime::RuntimeError) -> Self {
        match err {
            cad_runtime::RuntimeError::Invalid(message) => Self {
                invalid_params: true,
                message,
            },
            cad_runtime::RuntimeError::PathEscape { .. } => Self {
                invalid_params: true,
                message: err.to_string(),
            },
            other => Self {
                invalid_params: false,
                message: format!("{}: {other}", other.code()),
            },
        }
    }

    fn from_host(err: HostError) -> Self {
        let invalid_params = matches!(
            err.code.as_str(),
            "E400_INVALID_ARGUMENT" | "E400_INVALID_COMMAND"
        );
        Self {
            invalid_params,
            message: format!("{}: {}", err.code, err.message),
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self {
            invalid_params: true,
            message: message.into(),
        }
    }

    fn internal(message: impl std::fmt::Display) -> Self {
        Self {
            invalid_params: false,
            message: format!("{message:#}"),
        }
    }
}

fn parse_daemon_verify_profile(
    raw: Option<&str>,
) -> Result<cad_runtime::VerificationProfile, DaemonSessionError> {
    match raw.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(cad_runtime::VerificationProfile::Release),
        Some(value) if value.eq_ignore_ascii_case("release") => {
            Ok(cad_runtime::VerificationProfile::Release)
        }
        Some(value) if value.eq_ignore_ascii_case("fast") => {
            Ok(cad_runtime::VerificationProfile::Fast)
        }
        Some(other) => Err(DaemonSessionError::invalid(format!(
            "unsupported verification profile `{other}`; expected fast or release"
        ))),
    }
}

pub(crate) fn daemon_compile_cms2(
    source: &str,
    graph: Option<&cad_ir::CanonicalGraph>,
    preview_only: bool,
    cms2_version: Option<u32>,
    workspace_root: &Path,
    resolver: &cad_evaluator::FsAssetResolver,
    kernel: &dyn cad_kernel_occt::GeometryKernel,
    cache: &mut cad_evaluator::MerkleEvalCache,
) -> Result<Value, HostError> {
    use cad_evaluator::{GraphEvaluator, graph_report_to_evaluation_output};
    use cad_kcl_bridge::{KclSourceFlavor, bridge_error_diagnostic, diagnostic_error};
    use cad_render::{CompactScene, encode_cms2_envelope};

    let span = tracing::info_span!(
        "daemon_compile_cms2",
        component = "cad-cli.daemon",
        operation = "compile_cms2"
    );
    let _entered = span.enter();
    let started = std::time::Instant::now();
    let from_graph = graph.is_some();
    let readiness = graph
        .is_none()
        .then(|| cad_kcl_bridge::inspect_graph_eval_readiness(source));
    let graph = graph.or_else(|| {
        let readiness = readiness.as_ref()?;
        readiness
            .graph
            .as_ref()
            .filter(|_| readiness.is_graph_ready())
    });
    let mut cache_stats = json!({"hits": 0, "misses": 0});
    let eval = if let Some(graph) = graph {
        // File contents can change independently of downstream Merkle keys.
        let cacheable = graph.external_refs.is_empty()
            && graph
                .nodes
                .values()
                .all(|node| node.kind != cad_ir::NodeKind::ImportAsset);
        let mut evaluator = GraphEvaluator::with_merkle_cache(
            kernel,
            if cacheable {
                std::mem::take(cache)
            } else {
                cad_evaluator::MerkleEvalCache::with_capacity(0)
            },
        );
        evaluator.set_resolver(resolver);
        evaluator.set_external_ref_roots(None, Some(workspace_root.to_path_buf()));
        evaluator.set_kernel_fingerprint(cad_container::KernelFingerprint::new(
            kernel.backend_name(),
            kernel.kernel_metadata().version,
        ));
        let report = evaluator.evaluate(graph);
        if cacheable {
            *cache = std::mem::take(evaluator.merkle_cache_mut());
        }
        match report {
            Ok(report) => {
                cache_stats = json!({"hits": report.cache_hits, "misses": report.cache_misses});
                let mut output = graph_report_to_evaluation_output(
                    graph,
                    report,
                    kernel,
                    started.elapsed().as_secs_f64() * 1000.0,
                );
                if readiness
                    .as_ref()
                    .is_some_and(|report| report.flavor == KclSourceFlavor::DslV02)
                {
                    // Preserve native direct-edit metadata from the one-shot compiler.
                    if output.status_ok
                        && output.check_report.watertight
                        && !output.is_assembly
                        && matches!(
                            output.solid.payload,
                            cad_kernel_occt::KernelPayload::Occt(_)
                        )
                        && output
                            .solid
                            .faces
                            .iter()
                            .any(|face| face.surface_type == cad_kernel_occt::SurfaceType::Cylinder)
                    {
                        let enriched = cad_evaluator::evaluate_graph_source_output(
                            source,
                            KclSourceFlavor::DslV02,
                            graph,
                            resolver,
                            Some(workspace_root),
                            kernel,
                            started,
                        );
                        output.scene_mesh.edit_handles = enriched.scene_mesh.edit_handles;
                        output.scene_mesh.hole_offsets = enriched.scene_mesh.hole_offsets;
                    } else {
                        let mut resolved = graph.clone();
                        let _ = resolved.evaluate_formulas();
                        output.scene_mesh.edit_handles = cad_evaluator::extract_source_edit_handles(
                            source.trim_start_matches('\u{feff}'),
                            &resolved,
                        );
                    }
                }
                output
            }
            Err(err) => crate::empty_error_output(
                graph.graph_id.clone(),
                vec![diagnostic_error("E002_SYNTAX_ERROR", err.to_string())],
                kernel,
                started,
            ),
        }
    } else {
        let readiness = readiness.expect("source compilation has a readiness report");
        let diagnostic = readiness.bridge_error.as_ref().map_or_else(
            || {
                diagnostic_error(
                    "E402_GRAPH_EVAL_UNSUPPORTED",
                    format!(
                        "GraphEvaluator cannot evaluate unsupported constructs: {}",
                        readiness.fallback_reasons.join("; "),
                    ),
                )
            },
            bridge_error_diagnostic,
        );
        crate::empty_error_output("unknown", vec![diagnostic], kernel, started)
    };
    if let Some(diagnostic) = eval
        .diagnostics
        .iter()
        .find(|d| d.code == "E502_UNSAFE_ASSET_PATH")
    {
        tracing::error!(
            duration_ms = started.elapsed().as_secs_f64() * 1000.0,
            diagnostic_code = %diagnostic.code,
            error_type = "UnsafeAssetPath",
            "{}",
            cad_observe::sanitize_message(&diagnostic.message)
        );
        return Err(HostError::new(
            diagnostic.code.clone(),
            diagnostic.message.clone(),
        ));
    }
    let mut diagnostics = crate::build_cli_json("inline.kcl", &eval, None);
    diagnostics
        .pmi_records
        .extend(crate::bound_parameter_pmi(source, &eval.solid));
    let diagnostics_value = serde_json::to_value(&diagnostics)
        .map_err(|err| HostError::new("E_IO", err.to_string()))?;
    let mut cm2e_bytes = Value::Null;
    if eval.status_ok || (preview_only && !eval.scene_mesh.faces.is_empty()) {
        let scene = &eval.scene_mesh;
        let metadata = crate::Cms2CliMetadata {
            diagnostics,
            elapsed_ms: eval.compile_time_ms,
            trace_id: cad_observe::current_trace_id().map(str::to_owned),
            format_version: "0.1",
            edit_handles: &scene.edit_handles,
            hole_offsets: &scene.hole_offsets,
            components: &scene.components,
            topo_node_ids: &scene.topo_node_ids,
            pmi_annotations: &scene.pmi_annotations,
            datum_overlay: scene.datum_overlay.as_ref(),
        };
        let metadata =
            serde_json::to_vec(&metadata).map_err(|err| HostError::new("E_IO", err.to_string()))?;
        let compact = CompactScene::from_solid_shape(&eval.solid);
        let cms2 = if cms2_version == Some(2) {
            compact.to_cms2_v2()
        } else {
            compact.encode_cms2()
        };
        let envelope =
            encode_cms2_envelope(&metadata, &cms2).map_err(|err| HostError::new("E_IO", err))?;
        cm2e_bytes = Value::String(encode_base64(&envelope));
    }
    let mut result = json!({
        "cm2e_bytes": cm2e_bytes,
        "diagnostics": diagnostics_value,
        "cache_stats": cache_stats,
    });
    if from_graph {
        result["kcl_source"] = json!(source);
    }
    tracing::info!(
        duration_ms = started.elapsed().as_secs_f64() * 1000.0,
        "daemon compile cms2 completed (kernel={}, status_ok={}, cache_hits={}, cache_misses={})",
        eval.kernel_backend,
        eval.status_ok,
        cache_stats["hits"],
        cache_stats["misses"]
    );
    Ok(result)
}

fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        encoded.push(ALPHABET[(first >> 2) as usize] as char);
        encoded.push(ALPHABET[((first & 3) << 4 | second >> 4) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            ALPHABET[((second & 15) << 2 | third >> 6) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            ALPHABET[(third & 63) as usize] as char
        } else {
            '='
        });
    }
    encoded
}

fn open_daemon_session(
    ws_root: &Path,
    abs_path: &Path,
    create_if_missing: bool,
    kernel: std::sync::Arc<dyn cad_kernel_occt::GeometryKernel + Send + Sync>,
    merkle_cache: &cad_evaluator::MerkleEvalCache,
) -> Result<DocumentSession, DaemonSessionError> {
    if !create_if_missing && !abs_path.is_file() {
        tracing::error!(
            component = "cad-cli.daemon",
            operation = "open_daemon_session",
            code = cad_observe::codes::R016_IO_ERROR,
            error_type = "ProjectNotFound",
            path = %abs_path.display(),
            "daemon project does not exist"
        );
        return Err(DaemonSessionError::internal(format!(
            "E_IO: project `{}` does not exist",
            abs_path.display()
        )));
    }
    if create_if_missing && !abs_path.exists() {
        let parent = crate::file_parent(abs_path);
        std::fs::create_dir_all(parent).map_err(|err| {
            tracing::error!(
                component = "cad-cli.daemon",
                operation = "open_daemon_session",
                code = cad_observe::codes::R016_IO_ERROR,
                error_type = "CreateParentDirError",
                path = %parent.display(),
                "{}",
                cad_observe::sanitize_message(&err.to_string())
            );
            DaemonSessionError::internal(err)
        })?;
    }
    let runtime = DocumentRuntime::headless(ws_root)
        .map_err(DaemonSessionError::from_runtime)?
        .with_kernel(kernel);
    // Keep the daemon's warm cache if opening or creating this session fails.
    let cache = merkle_cache.clone();
    let session_res = if abs_path.is_file() {
        runtime.open_session_with_cache(abs_path, cache)
    } else if abs_path.exists() {
        return Err(DaemonSessionError::invalid(format!(
            "project path `{}` is not a file",
            abs_path.display()
        )));
    } else {
        runtime.create_session_with_cache(abs_path, project_name(abs_path), cache)
    };
    session_res.map_err(DaemonSessionError::from_runtime)
}

fn with_daemon_session<T>(
    ws_root: &Path,
    abs_path: &Path,
    create_if_missing: bool,
    kernel: std::sync::Arc<dyn cad_kernel_occt::GeometryKernel + Send + Sync>,
    merkle_cache: &mut cad_evaluator::MerkleEvalCache,
    f: impl FnOnce(&mut DocumentSession) -> Result<T, DaemonSessionError>,
) -> Result<T, DaemonSessionError> {
    let mut session =
        open_daemon_session(ws_root, abs_path, create_if_missing, kernel, merkle_cache)?;
    let res = f(&mut session);
    *merkle_cache = session.into_merkle_cache();
    res
}

pub(crate) fn daemon_call_mcp_tool(
    ws_root: &Path,
    abs_path: &Path,
    kernel: std::sync::Arc<dyn cad_kernel_occt::GeometryKernel + Send + Sync>,
    merkle_cache: &mut cad_evaluator::MerkleEvalCache,
    name: &str,
    arguments: Value,
) -> Result<Value, DaemonSessionError> {
    let session = open_daemon_session(ws_root, abs_path, false, kernel, merkle_cache)?;
    let mut server = McpServer::from_session(session);
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments,
        }
    });
    let raw = server.handle_message(&request.to_string());
    *merkle_cache = server.into_session().into_merkle_cache();
    let raw = raw.ok_or_else(|| {
        DaemonSessionError::internal(format!("MCP tool `{name}` returned no response"))
    })?;
    parse_mcp_tool_response(name, &raw).map_err(DaemonSessionError::from_host)
}

pub(crate) fn daemon_api_apply(
    ws_root: &Path,
    abs_path: &Path,
    kernel: std::sync::Arc<dyn cad_kernel_occt::GeometryKernel + Send + Sync>,
    merkle_cache: &mut cad_evaluator::MerkleEvalCache,
    commands: Value,
    expected_revision: Option<u64>,
    branch: Option<&str>,
    actor: Option<Value>,
) -> Result<Value, DaemonSessionError> {
    let commands =
        crate::api_cmd::parse_commands_value(commands).map_err(DaemonSessionError::from_host)?;
    let actor: Option<cad_runtime::Actor> = match actor {
        Some(value) => Some(
            serde_json::from_value(value)
                .map_err(|err| DaemonSessionError::invalid(err.to_string()))?,
        ),
        None => None,
    };
    with_daemon_session(ws_root, abs_path, true, kernel, merkle_cache, |session| {
        let outcome =
            crate::api_cmd::apply_batch(session, commands, expected_revision, branch, actor)
                .map_err(DaemonSessionError::from_runtime)?;
        serde_json::to_value(outcome).map_err(DaemonSessionError::internal)
    })
}

pub(crate) fn daemon_query_summary(
    ws_root: &Path,
    abs_path: &Path,
    kernel: std::sync::Arc<dyn cad_kernel_occt::GeometryKernel + Send + Sync>,
    merkle_cache: &mut cad_evaluator::MerkleEvalCache,
) -> Result<Value, DaemonSessionError> {
    with_daemon_session(ws_root, abs_path, false, kernel, merkle_cache, |session| {
        Ok(crate::agent_cmd::query_summary_payload(session))
    })
}

pub(crate) fn daemon_query_explain(
    ws_root: &Path,
    abs_path: &Path,
    kernel: std::sync::Arc<dyn cad_kernel_occt::GeometryKernel + Send + Sync>,
    merkle_cache: &mut cad_evaluator::MerkleEvalCache,
    target: &str,
) -> Result<Value, DaemonSessionError> {
    with_daemon_session(ws_root, abs_path, false, kernel, merkle_cache, |session| {
        crate::agent_cmd::explain(session, target).map_err(DaemonSessionError::from_host)
    })
}

pub(crate) fn daemon_verify_project(
    ws_root: &Path,
    abs_path: &Path,
    kernel: std::sync::Arc<dyn cad_kernel_occt::GeometryKernel + Send + Sync>,
    merkle_cache: &mut cad_evaluator::MerkleEvalCache,
    profile: Option<&str>,
    branch: Option<&str>,
) -> Result<Value, DaemonSessionError> {
    let profile = parse_daemon_verify_profile(profile)?;
    if let Some(branch) = branch.map(str::trim).filter(|name| !name.is_empty()) {
        return with_daemon_session(ws_root, abs_path, false, kernel, merkle_cache, |session| {
            let (report, solids) = session
                .verify_branch_with_solids(branch, profile)
                .map_err(DaemonSessionError::from_runtime)?;
            Ok(json!({
                "profile": profile.as_str(),
                "branch": branch,
                "report": report,
                "solids": solids,
                "render": {
                    "requested": false,
                    "status": "UNKNOWN",
                    "views": [],
                    "images": [],
                },
            }))
        });
    }
    daemon_call_mcp_tool(
        ws_root,
        abs_path,
        kernel,
        merkle_cache,
        "cad_verify_and_render",
        json!({ "profile": profile.as_str() }),
    )
}

pub(crate) fn daemon_batch_verify_branches(
    ws_root: &Path,
    abs_path: &Path,
    kernel: std::sync::Arc<dyn cad_kernel_occt::GeometryKernel + Send + Sync>,
    merkle_cache: &mut cad_evaluator::MerkleEvalCache,
    branches: &[String],
    profile: Option<&str>,
) -> Result<Value, DaemonSessionError> {
    let profile = parse_daemon_verify_profile(profile)?;
    if branches.is_empty() {
        return Err(DaemonSessionError::invalid("branches must not be empty"));
    }
    let outcomes = with_daemon_session(ws_root, abs_path, false, kernel, merkle_cache, |session| {
        session
            .verify_branches_concurrent(branches, profile)
            .map_err(DaemonSessionError::from_runtime)
    })?;
    let gpu_backend = cad_gpu_compute::GpuComputeBackend::shared_auto().backend_name();
    if gpu_backend == "wgpu" {
        tracing::info!(
            component = "cad-cli.daemon",
            operation = "batch_verify_branches",
            "batch verify completed (gpu_backend={}, branches={})",
            gpu_backend,
            branches.len()
        );
    } else {
        tracing::warn!(
            component = "cad-cli.daemon",
            operation = "batch_verify_branches",
            code = cad_observe::codes::R010_GPU_FALLBACK,
            "batch verify using CPU fallback (gpu_backend={}, branches={})",
            gpu_backend,
            branches.len()
        );
    }
    let results: Vec<Value> = outcomes
        .into_iter()
        .map(|item| {
            let overall = item.report.overall_status;
            json!({
                "branch": item.branch,
                "profile": profile.as_str(),
                "overall_status": overall,
                "passed": overall == cad_ir::TriVerdict::Pass,
                "report": item.report,
                "solids": item.solids,
            })
        })
        .collect();
    Ok(json!({
        "profile": profile.as_str(),
        "gpu_backend": gpu_backend,
        "results": results,
    }))
}

pub(crate) fn daemon_branch_session_op(
    ws_root: &Path,
    abs_path: &Path,
    kernel: std::sync::Arc<dyn cad_kernel_occt::GeometryKernel + Send + Sync>,
    merkle_cache: &mut cad_evaluator::MerkleEvalCache,
    action: &str,
    branch_name: &str,
) -> Result<Value, DaemonSessionError> {
    with_daemon_session(ws_root, abs_path, false, kernel, merkle_cache, |session| {
        match action {
            "diff" => {
                let diff = session
                    .diff_branch(branch_name)
                    .map_err(DaemonSessionError::from_runtime)?;
                Ok(json!({ "status": "ok", "action": "diff", "diff": diff }))
            }
            "commit_preview" => {
                let outcome = session
                    .commit_preview(branch_name)
                    .map_err(DaemonSessionError::from_runtime)?;
                Ok(json!({
                    "status": "ok",
                    "action": "commit_preview",
                    "revision": outcome.revision,
                    "branch": outcome.branch,
                    "summary": outcome.summary,
                    "solids": outcome.solids,
                }))
            }
            "discard_preview" => {
                session
                    .discard_preview(branch_name)
                    .map_err(DaemonSessionError::from_runtime)?;
                Ok(json!({
                    "status": "ok",
                    "action": "discard_preview",
                    "branch": branch_name,
                    "revision": session.revision(),
                }))
            }
            other => Err(DaemonSessionError::invalid(format!(
                "unsupported session branch action `{other}`"
            ))),
        }
    })
}
