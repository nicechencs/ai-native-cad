//! External AI MCP setup inspection and non-destructive workspace config writer.
//!
//! Resolves bundled or workspace-local `cad-cli`, `docs/`, `skills/aicad-engineering/SKILL.md`,
//! and Python runtime status, generates client snippets for Claude Code, Cursor, and Codex,
//! and safely writes/merges `.mcp.json`, `.cursor/mcp.json`, or `.codex/config.toml`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tauri::State;

use crate::DesktopWorkspace;
use crate::ai_bridge::{
    self, PythonRuntimeStatus, bundled_resource_dir, detect_python_runtime_status, repo_root,
    resolve_cad_cli_bin,
};
use crate::live_attach::LiveAttachState;
use crate::private_fs::{reject_symlink_path, strip_verbatim_prefix};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSetupInfo {
    pub workspace_root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cad_cli_path: Option<String>,
    pub cad_cli_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_project_path: Option<String>,
    pub live_attach_running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docs_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_path: Option<String>,
    pub python_available: bool,
    pub python_bundled: bool,
    pub python_source: String,
    pub claude_code_mcp_json: String,
    pub cursor_mcp_json: String,
    pub codex_config_toml: String,
    pub quickstart_prompt: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteMcpConfigRequest {
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteMcpConfigResult {
    pub target: String,
    pub written_path: String,
    pub merged_existing: bool,
    pub message: String,
}

pub(crate) struct McpSetupPaths<'a> {
    pub workspace_root: &'a Path,
    pub exe_dir: Option<&'a Path>,
    pub resource_dir: Option<&'a Path>,
    pub repo_root: Option<&'a Path>,
    pub cad_cli_path: Option<PathBuf>,
    pub active_project_path: Option<String>,
    pub live_attach_running: bool,
    pub python_status: PythonRuntimeStatus,
}

pub(crate) fn build_mcp_setup_info(inputs: McpSetupPaths<'_>) -> McpSetupInfo {
    let clean_workspace = strip_verbatim_prefix(inputs.workspace_root);
    let workspace_root = clean_workspace.to_string_lossy().into_owned();
    let cad_cli_path = inputs
        .cad_cli_path
        .map(|path| strip_verbatim_prefix(&path).to_string_lossy().into_owned());
    let cad_cli_available = cad_cli_path.is_some();
    let cad_cli_cmd = cad_cli_path.as_deref().unwrap_or("cad-cli");

    let docs_dir = resolve_docs_dir(inputs.exe_dir, inputs.resource_dir, inputs.repo_root);
    let skill_path = resolve_skill_path(inputs.exe_dir, inputs.resource_dir, inputs.repo_root);

    let mcp_json = render_mcp_json(cad_cli_cmd, &workspace_root);
    let codex_config_toml = render_codex_aicad_section(cad_cli_cmd, &workspace_root);
    let quickstart_prompt = render_quickstart_prompt(inputs.active_project_path.as_deref());

    McpSetupInfo {
        workspace_root,
        cad_cli_path,
        cad_cli_available,
        active_project_path: inputs.active_project_path,
        live_attach_running: inputs.live_attach_running,
        docs_dir,
        skill_path,
        python_available: inputs.python_status.available,
        python_bundled: inputs.python_status.bundled,
        python_source: inputs.python_status.source.to_string(),
        claude_code_mcp_json: mcp_json.clone(),
        cursor_mcp_json: mcp_json,
        codex_config_toml,
        quickstart_prompt,
    }
}

pub(crate) fn write_workspace_mcp_config_in(
    workspace_root: &Path,
    target: &str,
    cad_cli_cmd: &str,
) -> Result<WriteMcpConfigResult, String> {
    let normalized_target = target.trim();
    let clean_workspace = strip_verbatim_prefix(workspace_root);
    let workspace_str = clean_workspace.to_string_lossy().into_owned();
    let clean_cli = strip_verbatim_prefix(Path::new(cad_cli_cmd))
        .to_string_lossy()
        .into_owned();

    let (relative_path, is_toml) = match normalized_target {
        "claude" => (Path::new(".mcp.json"), false),
        "cursor" => (Path::new(".cursor/mcp.json"), false),
        "codex" => (Path::new(".codex/config.toml"), true),
        other => {
            return Err(format!(
                "E400_INVALID_ARGUMENT: unsupported MCP target `{other}` (expected claude, cursor, or codex)"
            ));
        }
    };

    // Each write merges against the latest on-disk configuration.
    static CONFIG_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = CONFIG_WRITE_LOCK
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let dest_path = clean_workspace.join(relative_path);
    if let Some(parent) = dest_path.parent()
        && parent != clean_workspace
    {
        reject_symlink_path(parent, "MCP config directory")?;
        fs::create_dir_all(parent)
            .map_err(|err| format!("E_IO: failed to create MCP config directory: {err}"))?;
        reject_symlink_path(parent, "MCP config directory")?;
    }
    reject_symlink_path(&dest_path, "MCP config file")?;

    let existing_text = match fs::read_to_string(&dest_path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => {
            return Err(format!(
                "E_IO: failed to read existing MCP config `{}`: {err}",
                dest_path.display()
            ));
        }
    };
    let merged_existing = existing_text.is_some();

    let next_content = if is_toml {
        let section = render_codex_aicad_section(&clean_cli, &workspace_str);
        match existing_text {
            Some(existing) => merge_codex_toml(&existing, &section),
            None => section,
        }
    } else {
        let entry = aicad_mcp_server_entry(&clean_cli, &workspace_str);
        match existing_text {
            Some(existing) => merge_mcp_json(&existing, entry, &dest_path)?,
            None => render_mcp_json(&clean_cli, &workspace_str),
        }
    };

    fs::write(&dest_path, next_content.as_bytes()).map_err(|err| {
        format!(
            "E_IO: failed to write MCP config `{}`: {err}",
            dest_path.display()
        )
    })?;

    let written_path = strip_verbatim_prefix(&dest_path)
        .to_string_lossy()
        .into_owned();
    let message = if merged_existing {
        format!("已无损更新 MCP 配置：{written_path}")
    } else {
        format!("已生成工作区 MCP 配置：{written_path}")
    };

    Ok(WriteMcpConfigResult {
        target: normalized_target.to_string(),
        written_path,
        merged_existing,
        message,
    })
}

fn resolve_docs_dir(
    exe_dir: Option<&Path>,
    resource_dir: Option<&Path>,
    repo: Option<&Path>,
) -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(strip_verbatim_prefix(dir).join("docs"));
    }
    if let Some(dir) = resource_dir {
        candidates.push(strip_verbatim_prefix(dir).join("docs"));
    }
    if let Some(dir) = repo {
        let clean = strip_verbatim_prefix(dir);
        candidates.push(clean.join("docs").join("public"));
        candidates.push(clean.join("docs"));
    }
    candidates
        .into_iter()
        .find(|path| path.is_dir())
        .map(|path| strip_verbatim_prefix(&path).to_string_lossy().into_owned())
}

fn resolve_skill_path(
    exe_dir: Option<&Path>,
    resource_dir: Option<&Path>,
    repo: Option<&Path>,
) -> Option<String> {
    let mut candidates = Vec::new();
    for dir in [exe_dir, resource_dir, repo].into_iter().flatten() {
        candidates.push(
            strip_verbatim_prefix(dir)
                .join("skills")
                .join("aicad-engineering")
                .join("SKILL.md"),
        );
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .map(|path| strip_verbatim_prefix(&path).to_string_lossy().into_owned())
}

fn aicad_mcp_server_entry(cad_cli_cmd: &str, workspace_root: &str) -> Value {
    json!({
        "type": "stdio",
        "command": cad_cli_cmd,
        "args": ["mcp", "--workspace", workspace_root]
    })
}

fn render_mcp_json(cad_cli_cmd: &str, workspace_root: &str) -> String {
    let doc = json!({
        "mcpServers": {
            "aicad": aicad_mcp_server_entry(cad_cli_cmd, workspace_root)
        }
    });
    let mut text = serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    text
}

fn merge_mcp_json(existing: &str, entry: Value, dest_path: &Path) -> Result<String, String> {
    let mut root: Value = serde_json::from_str(existing).map_err(|err| {
        format!(
            "E400_INVALID_CONFIG: existing `{}` is not valid JSON ({err}); refusing to overwrite",
            dest_path.display()
        )
    })?;
    let Some(root_obj) = root.as_object_mut() else {
        return Err(format!(
            "E400_INVALID_CONFIG: existing `{}` must be a JSON object; refusing to overwrite",
            dest_path.display()
        ));
    };
    let servers_value = root_obj
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers_obj) = servers_value.as_object_mut() else {
        return Err(format!(
            "E400_INVALID_CONFIG: `mcpServers` in `{}` is not a JSON object; refusing to overwrite",
            dest_path.display()
        ));
    };
    servers_obj.insert("aicad".to_string(), entry);
    let mut out = serde_json::to_string_pretty(&root)
        .map_err(|err| format!("E_SERIALIZE: failed to format MCP JSON: {err}"))?;
    out.push('\n');
    Ok(out)
}

fn format_toml_basic_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn render_codex_aicad_section(cad_cli_cmd: &str, workspace_root: &str) -> String {
    format!(
        "[mcp_servers.aicad]\ncommand = {}\nargs = [\"mcp\", \"--workspace\", {}]\n",
        format_toml_basic_string(cad_cli_cmd),
        format_toml_basic_string(workspace_root),
    )
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_quotes {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if ch == '#' && !in_quotes {
            return line[..idx].trim();
        }
    }
    line.trim()
}

fn parse_toml_header(line: &str) -> Option<&str> {
    let code = strip_toml_comment(line);
    if code.starts_with("[[") && code.ends_with("]]") && code.len() >= 4 {
        Some(code[2..code.len() - 2].trim())
    } else if code.starts_with('[') && code.ends_with(']') && code.len() >= 2 {
        Some(code[1..code.len() - 1].trim())
    } else {
        None
    }
}

fn merge_codex_toml(existing: &str, new_section: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut in_aicad_section = false;
    let mut replaced = false;

    for raw_line in existing.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some(header) = parse_toml_header(line) {
            if header == "mcp_servers.aicad" {
                if !replaced {
                    if out_lines.last().is_some_and(|prev| !prev.is_empty()) {
                        out_lines.push(String::new());
                    }
                    for section_line in new_section.trim_end_matches('\n').lines() {
                        out_lines.push(section_line.to_string());
                    }
                    replaced = true;
                }
                in_aicad_section = true;
                continue;
            }
            if in_aicad_section {
                in_aicad_section = false;
                if out_lines.last().is_some_and(|prev| !prev.is_empty()) {
                    out_lines.push(String::new());
                }
            }
        }
        if !in_aicad_section {
            out_lines.push(line.to_string());
        }
    }

    if !replaced {
        while out_lines.last().is_some_and(|prev| prev.is_empty()) {
            out_lines.pop();
        }
        if !out_lines.is_empty() {
            out_lines.push(String::new());
        }
        for section_line in new_section.trim_end_matches('\n').lines() {
            out_lines.push(section_line.to_string());
        }
    }

    let mut result = out_lines.join("\n");
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result
}

fn render_quickstart_prompt(active_project_path: Option<&str>) -> String {
    let project_hint = active_project_path
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| format!("（当前工程：{path}）"))
        .unwrap_or_default();
    format!(
        "请通过已连接的 `aicad` MCP 服务协同建模{project_hint}：\n\
        1. 先调用 `cad_session_context` 获取当前实时会话状态、分支与视口选中信息；\n\
        2. 构造或修改特征前，先读取资源 `aicad://schema/semantic-commands` 确认指令与参数结构；\n\
        3. 在实时会话的预览分支上执行建模或编辑操作，并可调用 `cad_verify_and_render` 验证几何有效性；\n\
        4. 完成后调用 `cad_branch_control`（`action: \"request_review\"`）提交审阅预览，等待桌面端确认合并。"
    )
}

#[tauri::command]
pub async fn get_mcp_setup_info(
    workspace: State<'_, DesktopWorkspace>,
    host: State<'_, LiveAttachState>,
) -> Result<McpSetupInfo, String> {
    let workspace = workspace.inner().clone();
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let root = workspace.authorized_root(None)?;
        let exe = std::env::current_exe().ok();
        let exe_dir = exe.as_deref().and_then(Path::parent);
        let resource_dir = bundled_resource_dir();
        let repo = repo_root();
        let cad_cli_path = resolve_cad_cli_bin().ok();
        let python_status = detect_python_runtime_status();

        Ok(build_mcp_setup_info(McpSetupPaths {
            workspace_root: root,
            exe_dir,
            resource_dir: resource_dir.as_deref(),
            repo_root: Some(repo.as_path()),
            cad_cli_path,
            active_project_path: host.selected_document_path(),
            live_attach_running: host.is_running(),
            python_status,
        }))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn write_workspace_mcp_config(
    request: WriteMcpConfigRequest,
    workspace: State<'_, DesktopWorkspace>,
) -> Result<WriteMcpConfigResult, String> {
    let workspace = workspace.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let root = workspace.authorized_root(None)?;
        let cad_cli_cmd = ai_bridge::resolve_cad_cli_bin()
            .map(|path| strip_verbatim_prefix(&path).to_string_lossy().into_owned())
            .unwrap_or_else(|_| "cad-cli".to_string());
        write_workspace_mcp_config_in(root, &request.target, &cad_cli_cmd)
    })
    .await
    .map_err(|err| err.to_string())?
}
