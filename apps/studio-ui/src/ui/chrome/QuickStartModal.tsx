import { useRef } from "react";
import { createPortal } from "react-dom";
import { useStudioModalFocus } from "./StudioOverlays.tsx";
import {
  NAVIGATION_PRESETS,
  type NavigationPresetId,
} from "../../core/viewport/navigationPreset.ts";
import { AI_STARTER_PROMPTS } from "../../features/ai-assistant/aiDiff.ts";
import type { AiGenerateMode } from "../../types/scene.ts";
import { CadIcon } from "../icons/CadIcons.tsx";

export interface QuickStartModalProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly navigationPreset: NavigationPresetId;
  readonly onChangeNavigationPreset: (preset: NavigationPresetId) => void;
  readonly aiReady: boolean;
  readonly onOpenAiSettings: () => void;
  readonly onTryStarterPrompt: (prompt: string, mode: AiGenerateMode) => void;
  readonly onOpenMcpSetup: () => void;
  readonly liveAttached?: boolean;
  readonly pythonAvailable?: boolean;
}

const PRESET_QUICK_LABEL: Record<NavigationPresetId, string> = {
  "web-trackpad": "Web / 触控板（左键直接旋转，推荐新手）",
  "nx-creo": "NX / Creo（中键旋转）",
  solidworks: "SolidWorks（中键旋转）",
};

/**
 * Non-blocking 3-step beginner quick-start wizard.
 * Only opens when explicitly requested by the user (command palette, settings menu, or AI panel button).
 */
export function QuickStartModal({
  open,
  onClose,
  navigationPreset,
  onChangeNavigationPreset,
  aiReady,
  onOpenAiSettings,
  onTryStarterPrompt,
  onOpenMcpSetup,
  liveAttached = false,
  pythonAvailable,
}: QuickStartModalProps) {
  const dialogRef = useRef<HTMLDivElement>(null);
  useStudioModalFocus({ open, dialogRef, onEscape: onClose });

  if (!open || typeof document === "undefined") return null;

  const orderedPresets = [
    ...NAVIGATION_PRESETS.filter((p) => p.id === "web-trackpad"),
    ...NAVIGATION_PRESETS.filter((p) => p.id !== "web-trackpad"),
  ];

  return createPortal(
    <div
      className="modal-backdrop"
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        tabIndex={-1}
        className="quickstart-modal"
        role="dialog"
        aria-modal="true"
        aria-label="新手快速上手向导"
      >
        <div className="modal-header">
          <div className="modal-header-title">
            <CadIcon name="sparkles" size={16} />
            <h2>3 步快速上手 AI-Native CAD</h2>
          </div>
          <button
            type="button"
            className="icon-ghost-btn"
            aria-label="关闭快速上手向导"
            onClick={onClose}
          >
            <CadIcon name="close" size={15} />
          </button>
        </div>

        <div className="quickstart-body">
          {/* Step 1: Mouse navigation */}
          <section className="quickstart-step">
            <div className="quickstart-step-head">
              <span className="quickstart-step-num">1</span>
              <div>
                <h3>选择顺手鼠标方案</h3>
                <p>随时可在底部状态栏或「设置中心」切换</p>
              </div>
            </div>
            <div className="quickstart-nav-grid" role="group" aria-label="选择鼠标方案">
              {orderedPresets.map((preset) => {
                const active = navigationPreset === preset.id;
                return (
                  <button
                    key={preset.id}
                    type="button"
                    className={`quickstart-nav-card${active ? " is-active" : ""}`}
                    aria-pressed={active}
                    onClick={() => onChangeNavigationPreset(preset.id)}
                  >
                    <div className="quickstart-nav-head">
                      <strong>{PRESET_QUICK_LABEL[preset.id]}</strong>
                      {active && <span className="mini-badge is-ok">当前使用</span>}
                    </div>
                    <span>{preset.orbitHint} · {preset.panHint}</span>
                  </button>
                );
              })}
            </div>
          </section>

          {/* Step 2: AI modeling */}
          <section className="quickstart-step">
            <div className="quickstart-step-head">
              <span className="quickstart-step-num">2</span>
              <div>
                <h3>选择 AI 建模方式</h3>
                <p>支持内置 AI 副驾直接生成，也支持接入 Claude Code / Cursor / Codex 实时协同</p>
              </div>
            </div>

            <div className="quickstart-ai-grid">
              <div className="quickstart-ai-card">
                <div className="quickstart-ai-card-head">
                  <strong>方式 A：内置 AI 副驾</strong>
                  <div className="quickstart-badges">
                    <span className={`mini-badge${aiReady ? " is-ok" : ""}`}>
                      {aiReady ? "API Key 已就绪" : "待配置 API Key"}
                    </span>
                    {pythonAvailable !== undefined && (
                      <span className={`mini-badge${pythonAvailable ? " is-ok" : ""}`}>
                        {pythonAvailable ? "Python 就绪" : "Python 待安装"}
                      </span>
                    )}
                  </div>
                </div>
                <p>在右侧 AI 面板用中文描述零件需求，或点选面/边后增量修改。</p>

                <div className="quickstart-starter-list">
                  <span className="quickstart-sub-label">一键试跑示例（点击自动填入并打开 AI 面板）：</span>
                  <div className="quickstart-starter-btns">
                    {AI_STARTER_PROMPTS.slice(0, 3).map((starter) => (
                      <button
                        key={starter.id}
                        type="button"
                        className="btn-secondary quickstart-starter-btn"
                        onClick={() => {
                          onClose();
                          onTryStarterPrompt(starter.prompt, "generate");
                        }}
                      >
                        <CadIcon name="sparkles" size={12} />
                        <span>{starter.title}</span>
                      </button>
                    ))}
                  </div>
                </div>

                <div className="quickstart-card-actions">
                  <button
                    type="button"
                    className={aiReady ? "btn-secondary" : "btn-primary"}
                    onClick={() => {
                      onClose();
                      onOpenAiSettings();
                    }}
                  >
                    <CadIcon name="settings" size={13} />
                    <span>{aiReady ? "管理模型与 API Key" : "配置 API Key"}</span>
                  </button>
                </div>
              </div>

              <div className="quickstart-ai-card">
                <div className="quickstart-ai-card-head">
                  <strong>方式 B：外部 AI 实时协同 (MCP)</strong>
                  <span className={`mini-badge${liveAttached ? " is-ok" : ""}`}>
                    {liveAttached ? "Live-Attach 已连接" : "可选配置"}
                  </span>
                </div>
                <p>
                  保存 <code>.aicad</code> 工程并写入工作区 MCP 配置后，你在 Claude Code / Cursor / Codex 中的每次改动都会在 3D 视口即时刷新预览。
                </p>
                <div className="quickstart-card-actions">
                  <button
                    type="button"
                    className="btn-primary"
                    onClick={() => {
                      onClose();
                      onOpenMcpSetup();
                    }}
                  >
                    <CadIcon name="code" size={13} />
                    <span>打开外部 AI 一键配置</span>
                  </button>
                </div>
              </div>
            </div>
          </section>

          {/* Step 3: 3 essential tips */}
          <section className="quickstart-step">
            <div className="quickstart-step-head">
              <span className="quickstart-step-num">3</span>
              <div>
                <h3>3 个最常用技巧</h3>
              </div>
            </div>
            <ul className="quickstart-tips-list">
              <li>
                <kbd>Alt + A</kbd>
                <span>在 3D 模型上点选任意面或边后按下，即可弹出快捷 AI 局部修改框</span>
              </li>
              <li>
                <kbd>Ctrl + Shift + A</kbd>
                <span>随时展开或收起右侧 AI 建模副驾面板</span>
              </li>
              <li>
                <kbd>文件 → 导出文件</kbd>
                <span>支持导出 3MF（3D 打印）与 STEP AP242（CNC/工程交付）</span>
              </li>
            </ul>
          </section>
        </div>

        <div className="quickstart-footer">
          <button type="button" className="btn-primary" onClick={onClose}>
            开始建模
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
