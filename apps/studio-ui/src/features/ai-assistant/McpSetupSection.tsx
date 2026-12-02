import { useCallback, useEffect, useState } from "react";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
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

const CLIENT_TABS: readonly {
  readonly id: McpConfigTarget;
  readonly label: string;
  readonly fileLabel: string;
}[] = [
  { id: "claude", label: "Claude Code", fileLabel: ".mcp.json" },
  { id: "cursor", label: "Cursor", fileLabel: ".cursor/mcp.json" },
  { id: "codex", label: "Codex", fileLabel: ".codex/config.toml" },
] as const;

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
  const { t } = useI18n();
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

  const quickstartPrompt = setupInfo?.quickstartPrompt?.trim() || t("ai.mcp.quickStartPrompt");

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

  const canWriteWorkspaceConfig = Boolean(backend?.writeWorkspaceMcpConfig);

  return (
    <div className="backstage-font-card mcp-setup-card">
      <div className="backstage-preset-head">
        <strong>{t("ai.mcp.title")}</strong>
        <div className="mcp-status-pills">
          {setupInfo ? (
            <>
              <span className={`mini-badge${setupInfo.cadCliAvailable ? " is-ok" : " badge-err"}`}>
                {setupInfo.cadCliAvailable ? t("ai.mcp.cliReady") : t("ai.mcp.cliMissing")}
              </span>
              <span className={`mini-badge${setupInfo.pythonSource === "missing" ? "" : " is-ok"}`}>
                {t(`ai.mcp.python.${setupInfo.pythonSource}`)}
              </span>
            </>
          ) : (
            <span className="mini-badge">
              {loadingInfo ? t("ai.mcp.detecting") : t("ai.mcp.webMode")}
            </span>
          )}
          {liveAttachControl?.supported && (
            <span className={`mini-badge${liveAttachControl.attached ? " is-ok" : ""}`}>
              {liveAttachControl.attached ? t("ai.mcp.connected") : t("ai.mcp.disconnected")}
            </span>
          )}
        </div>
      </div>

      <p className="backstage-desc" style={{ marginBottom: 0 }}>
        {t("ai.mcp.description")}
      </p>

      {infoError && (
        <p className="file-menu-error" role="alert">
          {t("ai.mcp.environmentFailed", { reason: infoError })}
        </p>
      )}

      {setupInfo && (
        <dl className="contract-grid compact mcp-paths-grid">
          <div>
            <dt>{t("ai.mcp.workspace")}</dt>
            <dd title={setupInfo.workspaceRoot}><code>{setupInfo.workspaceRoot}</code></dd>
          </div>
          {setupInfo.cadCliPath && (
            <div>
              <dt>{t("ai.mcp.cliPath")}</dt>
              <dd title={setupInfo.cadCliPath}><code>{setupInfo.cadCliPath}</code></dd>
            </div>
          )}
          {setupInfo.docsDir && (
            <div>
              <dt>{t("ai.mcp.referenceDocs")}</dt>
              <dd title={setupInfo.docsDir}><code>{setupInfo.docsDir}</code></dd>
            </div>
          )}
          {setupInfo.skillPath && (
            <div>
              <dt>{t("ai.mcp.skillSpec")}</dt>
              <dd title={setupInfo.skillPath}><code>{setupInfo.skillPath}</code></dd>
            </div>
          )}
        </dl>
      )}

      {liveAttachControl?.supported && (
        <div className="mcp-live-attach-box">
          <div className="mcp-live-attach-text">
            <strong>{t("ai.mcp.liveAttach")}</strong>
            <span>
              {liveAttachControl.projectPath
                ? t("ai.mcp.project", { path: liveAttachControl.projectPath })
                : t("ai.mcp.unsavedProject")}
            </span>
          </div>
          {liveAttachControl.error && (
            <p className="file-menu-error" role="alert">
              {t("ai.mcp.connectionFailed", { reason: liveAttachControl.error })}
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
                <span>{liveAttachControl.busy ? t("ai.mcp.savingAndConnecting") : t("ai.mcp.saveAndConnect")}</span>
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
                    ? t("ai.action.working")
                    : liveAttachControl.attached
                      ? t("ai.mcp.disconnect")
                      : t("ai.mcp.connect")}
                </span>
              </button>
            )}
          </div>
        </div>
      )}

      <div className="mcp-client-tabs" role="tablist" aria-label={t("ai.mcp.chooseClient")}>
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

      <pre className="mcp-config-code" aria-label={t("ai.mcp.configSnippet")}>
        <code>{activeSnippet}</code>
      </pre>

      {writeResult && (
        <div className="mcp-feedback-banner is-ok" role="status">
          <CadIcon name="check" size={14} />
          <div>
            <strong>{writeResult.message}</strong>
            <span>
              {t("ai.mcp.writtenPath", { path: writeResult.writtenPath })}
              {writeResult.mergedExisting ? t("ai.mcp.configMerged") : ""}
            </span>
          </div>
        </div>
      )}

      {writeError && (
        <p className="file-menu-error" role="alert">
          {t("ai.mcp.writeFailed", { reason: writeError })}
        </p>
      )}

      <div className="mcp-actions-row">
        <button
          type="button"
          className="btn-primary"
          disabled={!canWriteWorkspaceConfig || writing}
          title={canWriteWorkspaceConfig ? t("ai.mcp.writeHint") : t("ai.mcp.desktopOnly")}
          onClick={() => void handleWriteConfig()}
        >
          <CadIcon name="save" size={14} />
          <span>{writing ? t("ai.mcp.writing") : t("ai.mcp.writeConfig")}</span>
        </button>

        <button
          type="button"
          className="btn-secondary"
          onClick={() => void handleCopy("config", activeSnippet)}
        >
          <CadIcon name="copy" size={14} />
          <span>{copiedKind === "config" ? t("ai.mcp.configCopied") : t("ai.mcp.copyConfig")}</span>
        </button>

        <button
          type="button"
          className="btn-secondary"
          onClick={() => void handleCopy("prompt", quickstartPrompt)}
        >
          <CadIcon name="sparkles" size={14} />
          <span>{copiedKind === "prompt" ? t("ai.mcp.promptCopied") : t("ai.mcp.copyPrompt")}</span>
        </button>
      </div>
    </div>
  );
}
