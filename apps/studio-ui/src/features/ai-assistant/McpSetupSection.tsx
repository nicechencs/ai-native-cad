import { useCallback, useEffect, useState } from "react";
import type {
  McpConfigTarget,
  McpSetupInfo,
  WorkbenchBackend,
  WriteMcpConfigResult,
} from "../../sync/workbenchBackend.ts";
import type { LiveAttachControl } from "../../ui/chrome/SettingsModal.tsx";
import { CadIcon } from "../../ui/icons/CadIcons.tsx";

export interface McpSetupSectionProps {
  readonly backend?: WorkbenchBackend;
  readonly liveAttachControl?: LiveAttachControl;
  readonly onTelemetryEvent?: (toolToken: string) => void;
}

const FALLBACK_CLAUDE_MCP_JSON = `{
  "mcpServers": {
    "ai-native-cad": {
      "command": "cad-cli",
      "args": ["mcp-serve"]
    }
  }
}`;

const FALLBACK_CURSOR_MCP_JSON = `{
  "mcpServers": {
    "ai-native-cad": {
      "command": "cad-cli",
      "args": ["mcp-serve"]
    }
  }
}`;

const FALLBACK_CODEX_CONFIG_TOML = `[mcp_servers.ai-native-cad]
command = "cad-cli"
args = ["mcp-serve"]`;

const FALLBACK_QUICKSTART_PROMPT =
  "请使用 ai-native-cad MCP 工具查看当前已打开的 .aicad 工程，并在预览分支上进行参数化建模或修改，确保通过 L0-L4 验证后通知工作台实时预览。";

const CLIENT_TABS: readonly {
  readonly id: McpConfigTarget;
  readonly label: string;
  readonly fileLabel: string;
}[] = [
  { id: "claude", label: "Claude Code", fileLabel: ".mcp.json" },
  { id: "cursor", label: "Cursor", fileLabel: ".cursor/mcp.json" },
  { id: "codex", label: "Codex", fileLabel: ".codex/config.toml" },
] as const;

function pythonSourceLabel(info: McpSetupInfo): { readonly text: string; readonly ok: boolean } {
  switch (info.pythonSource) {
    case "bundled":
      return { text: "Python：独立内置", ok: true };
    case "env":
      return { text: "Python：环境变量", ok: true };
    case "system":
      return { text: "Python：系统 Python", ok: true };
    case "missing":
      return { text: "Python：待安装", ok: false };
  }
}

async function copyText(text: string): Promise<boolean> {
  if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
    return false;
  }
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/**
 * One-click External AI (MCP) Setup & Live-Attach control panel.
 * Embedded inside SettingsModal ("高级与连接") for Claude Code, Cursor, and Codex integration.
 */
export function McpSetupSection({ backend, liveAttachControl, onTelemetryEvent }: McpSetupSectionProps) {
  const [setupInfo, setSetupInfo] = useState<McpSetupInfo | null>(null);
  const [loadingInfo, setLoadingInfo] = useState(false);
  const [infoError, setInfoError] = useState<string | null>(null);
  const [selectedClient, setSelectedClient] = useState<McpConfigTarget>("claude");
  const [writing, setWriting] = useState(false);
  const [writeResult, setWriteResult] = useState<WriteMcpConfigResult | null>(null);
  const [writeError, setWriteError] = useState<string | null>(null);
  const [copiedKind, setCopiedKind] = useState<"config" | "prompt" | null>(null);

  const loadSetupInfo = useCallback(async () => {
    if (!backend?.getMcpSetupInfo) {
      setSetupInfo(null);
      setInfoError(null);
      return;
    }
    setLoadingInfo(true);
    setInfoError(null);
    try {
      const info = await backend.getMcpSetupInfo();
      setSetupInfo(info);
    } catch (error) {
      setInfoError(error instanceof Error ? error.message : String(error));
    } finally {
      setLoadingInfo(false);
    }
  }, [backend]);

  useEffect(() => {
    void loadSetupInfo();
  }, [loadSetupInfo, liveAttachControl?.attached, liveAttachControl?.projectPath]);

  const activeSnippet =
    selectedClient === "claude"
      ? (setupInfo?.claudeCodeMcpJson ?? FALLBACK_CLAUDE_MCP_JSON)
      : selectedClient === "cursor"
        ? (setupInfo?.cursorMcpJson ?? FALLBACK_CURSOR_MCP_JSON)
        : (setupInfo?.codexConfigToml ?? FALLBACK_CODEX_CONFIG_TOML);

  const quickstartPrompt = setupInfo?.quickstartPrompt?.trim() || FALLBACK_QUICKSTART_PROMPT;

  const handleCopy = async (kind: "config" | "prompt", text: string) => {
    const ok = await copyText(text);
    if (ok) {
      onTelemetryEvent?.(kind === "config" ? "mcp_copy_config" : "mcp_copy_prompt");
      setCopiedKind(kind);
      window.setTimeout(() => {
        setCopiedKind((cur) => (cur === kind ? null : cur));
      }, 2000);
    }
  };

  const handleWriteConfig = async () => {
    if (!backend?.writeWorkspaceMcpConfig || writing) return;
    setWriting(true);
    setWriteError(null);
    setWriteResult(null);
    try {
      const result = await backend.writeWorkspaceMcpConfig(selectedClient);
      setWriteResult(result);
      onTelemetryEvent?.(`mcp_write_${selectedClient}`);
    } catch (error) {
      setWriteError(error instanceof Error ? error.message : String(error));
    } finally {
      setWriting(false);
    }
  };

  const pythonStatus = setupInfo ? pythonSourceLabel(setupInfo) : null;
  const canWriteWorkspaceConfig = Boolean(backend?.writeWorkspaceMcpConfig);

  return (
    <div className="backstage-font-card mcp-setup-card">
      <div className="backstage-preset-head">
        <strong>外部 AI 实时协同与 MCP 一键配置</strong>
        <div className="mcp-status-pills">
          {setupInfo ? (
            <>
              <span className={`mini-badge${setupInfo.cadCliAvailable ? " is-ok" : " badge-err"}`}>
                {setupInfo.cadCliAvailable ? "cad-cli 已就绪" : "cad-cli 未检测到"}
              </span>
              {pythonStatus && (
                <span className={`mini-badge${pythonStatus.ok ? " is-ok" : ""}`}>
                  {pythonStatus.text}
                </span>
              )}
            </>
          ) : (
            <span className="mini-badge">
              {loadingInfo ? "检测环境中…" : "Web 模板模式"}
            </span>
          )}
          {liveAttachControl?.supported && (
            <span className={`mini-badge${liveAttachControl.attached ? " is-ok" : ""}`}>
              {liveAttachControl.attached ? "Live-Attach 已连接" : "Live-Attach 未连接"}
            </span>
          )}
        </div>
      </div>

      <p className="backstage-desc" style={{ marginBottom: 0 }}>
        连接 Claude Code、Cursor 或 Codex 等外部 AI 客户端后，AI 可直接读写当前 <code>.aicad</code> 工程并将候选分支实时同步到 3D 视口预览。
      </p>

      {infoError && (
        <p className="file-menu-error" role="alert">
          读取本地 MCP 环境信息失败：{infoError}
        </p>
      )}

      {setupInfo && (
        <dl className="contract-grid compact mcp-paths-grid">
          <div>
            <dt>工作区目录</dt>
            <dd title={setupInfo.workspaceRoot}><code>{setupInfo.workspaceRoot}</code></dd>
          </div>
          {setupInfo.cadCliPath && (
            <div>
              <dt>cad-cli 路径</dt>
              <dd title={setupInfo.cadCliPath}><code>{setupInfo.cadCliPath}</code></dd>
            </div>
          )}
          {setupInfo.docsDir && (
            <div>
              <dt>参考文档</dt>
              <dd title={setupInfo.docsDir}><code>{setupInfo.docsDir}</code></dd>
            </div>
          )}
          {setupInfo.skillPath && (
            <div>
              <dt>Skill 规范</dt>
              <dd title={setupInfo.skillPath}><code>{setupInfo.skillPath}</code></dd>
            </div>
          )}
        </dl>
      )}

      {liveAttachControl?.supported && (
        <div className="mcp-live-attach-box">
          <div className="mcp-live-attach-text">
            <strong>本机工具实时连接 (Live Attach)</strong>
            <span>
              {liveAttachControl.projectPath
                ? `当前项目：${liveAttachControl.projectPath}`
                : "当前尚未保存为 .aicad 项目，点击下方按钮可自动保存并立即开启实时连接。"}
            </span>
          </div>
          {liveAttachControl.error && (
            <p className="file-menu-error" role="alert">
              实时连接失败：{liveAttachControl.error}
            </p>
          )}
          <div className="settings-inline-actions">
            {!liveAttachControl.projectPath && liveAttachControl.saveAndStart ? (
              <button
                type="button"
                className="btn-primary"
                disabled={liveAttachControl.busy}
                onClick={() => void liveAttachControl.saveAndStart?.()}
              >
                <CadIcon name="save" size={14} />
                <span>{liveAttachControl.busy ? "正在保存并连接…" : "一键保存并启动 Live-Attach"}</span>
              </button>
            ) : (
              <button
                type="button"
                className="btn-secondary"
                disabled={!liveAttachControl.projectPath || liveAttachControl.busy}
                onClick={() => void liveAttachControl.toggle()}
              >
                <CadIcon name="code" size={14} />
                <span>
                  {liveAttachControl.busy
                    ? "处理中…"
                    : liveAttachControl.attached
                      ? "断开本机工具连接"
                      : "允许本机工具实时连接"}
                </span>
              </button>
            )}
          </div>
        </div>
      )}

      <div className="mcp-client-tabs" role="tablist" aria-label="选择外部 AI 客户端">
        {CLIENT_TABS.map((tab) => {
          const active = selectedClient === tab.id;
          return (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={active}
              className={`mcp-client-tab${active ? " is-active" : ""}`}
              onClick={() => {
                setSelectedClient(tab.id);
                setWriteResult(null);
                setWriteError(null);
                onTelemetryEvent?.(`mcp_tab_${tab.id}`);
              }}
            >
              <strong>{tab.label}</strong>
              <span>{tab.fileLabel}</span>
            </button>
          );
        })}
      </div>

      <pre className="mcp-config-code" aria-label="MCP 客户端配置片段">
        <code>{activeSnippet}</code>
      </pre>

      {writeResult && (
        <div className="mcp-feedback-banner is-ok" role="status">
          <CadIcon name="check" size={14} />
          <div>
            <strong>{writeResult.message}</strong>
            <span>
              已写入 <code>{writeResult.writtenPath}</code>
              {writeResult.mergedExisting ? "（已保留原有配置项）" : ""}
            </span>
          </div>
        </div>
      )}

      {writeError && (
        <p className="file-menu-error" role="alert">
          写入工作区配置失败：{writeError}
        </p>
      )}

      <div className="mcp-actions-row">
        <button
          type="button"
          className="btn-primary"
          disabled={!canWriteWorkspaceConfig || writing}
          title={canWriteWorkspaceConfig ? "将当前客户端配置写入工作区文件" : "仅桌面端支持一键写入工作区配置文件"}
          onClick={() => void handleWriteConfig()}
        >
          <CadIcon name="save" size={14} />
          <span>{writing ? "写入中…" : "一键写入工作区配置"}</span>
        </button>

        <button
          type="button"
          className="btn-secondary"
          onClick={() => void handleCopy("config", activeSnippet)}
        >
          <CadIcon name="copy" size={14} />
          <span>{copiedKind === "config" ? "已复制配置" : "复制配置"}</span>
        </button>

        <button
          type="button"
          className="btn-secondary"
          onClick={() => void handleCopy("prompt", quickstartPrompt)}
        >
          <CadIcon name="sparkles" size={14} />
          <span>{copiedKind === "prompt" ? "已复制指令" : "复制给 AI 的开场指令"}</span>
        </button>
      </div>
    </div>
  );
}
