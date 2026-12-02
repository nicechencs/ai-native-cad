import { memo, useEffect, useMemo, useRef, useState } from "react";
import type { ChangeEvent, ClipboardEvent } from "react";
import { SUPPORTED_LOCALES } from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { loadBundledCatalog } from "../../core/i18n/catalog.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { MATERIAL_PRESETS } from "../../data/demoWorkbenchState.ts";
import { DEFAULT_WORKBENCH_UI_PREFS, loadWorkbenchUiPrefs, updateWorkbenchUiPrefs } from "../../core/layout/workbenchPrefsStore.ts";
import type { NavigationPresetId } from "../../core/viewport/navigationPreset.ts";
import type {
  AiConfigStatus,
  AiGenerateMode,
  AiProfile,
  AiProfileDraftInput,
  AiProgressStep,
  AiReferenceImageAttachment,
  AiRequestOptions,
  AiRunFeedback,
  AiTestConnectionPayload,
  AiTestConnectionResult,
  MaterialPreset,
  SelectionTarget,
} from "../../types/scene.ts";
import { CadIcon } from "../../ui/icons/CadIcons.tsx";
import {
  buildLlmConfigFromProfile,
  loadAiConfig,
  resolveActiveAiStatus,
  saveAiConfig,
} from "./aiConfigStore.ts";
import {
  getAiQuickEditChips,
  getAiStarterPrompts,
  type AiThreadItem,
} from "./aiDiff.ts";
import { buildPointAndPromptPayload } from "./pointAndPrompt.ts";
import { AiPipelineCard } from "./AiPipelineCard.tsx";
import { AiSettingsModal } from "./AiSettingsModal.tsx";

const DEFAULT_PROMPT_KEY = "ai.ai.defaultPrompt";
const defaultPrompts = new Set([
  DEFAULT_WORKBENCH_UI_PREFS.aiPrompt,
  ...SUPPORTED_LOCALES.map((locale) => loadBundledCatalog()[locale]?.[DEFAULT_PROMPT_KEY]),
]);

export interface AiAssistantPanelProps {
  readonly mode: AiGenerateMode;
  readonly onSelectMode: (mode: AiGenerateMode) => void;
  readonly externalPrompt?: { readonly text: string; readonly seq: number } | null;
  readonly onGenerate: (
    prompt: string,
    material: string,
    manufacturingMethod: string,
    options?: AiRequestOptions,
    contextLabel?: string,
  ) => void | boolean | Promise<void | boolean>;
  readonly onCancel?: () => void;
  readonly onUndoLast?: () => void;
  readonly canUndo?: boolean;
  readonly currentRevision?: number;
  readonly configStatus?: AiConfigStatus | null;
  readonly profiles?: readonly AiProfile[];
  readonly activeProfileId?: string | null;
  readonly storageKind?: "server-file" | "browser-local";
  readonly onSaveProfiles?: (payload: {
    readonly activeProfileId: string | null;
    readonly profiles: readonly AiProfileDraftInput[];
  }) => Promise<boolean>;
  readonly onSelectProfile?: (profileId: string | null) => void | Promise<void>;
  readonly onResetProfiles?: () => Promise<void>;
  readonly onTestConnection?: (payload: AiTestConnectionPayload) => Promise<AiTestConnectionResult>;
  readonly generating?: boolean;
  readonly feedback?: AiRunFeedback | null;
  readonly progressSteps?: readonly AiProgressStep[];
  readonly thread?: readonly AiThreadItem[];
  readonly onClearThread?: () => void;
  readonly selectedTarget?: SelectionTarget;
  readonly selectedTopoRefs?: readonly string[];
  readonly selectedNodeIds?: readonly string[];
  readonly selectedMaterial?: MaterialPreset;
  readonly onSelectMaterial?: (material: MaterialPreset) => void;
  readonly onOpenQuickStart?: () => void;
  readonly onOpenMcpSetup?: () => void;
  readonly navigationPreset?: NavigationPresetId;
  readonly onChangeNavigationPreset?: (preset: NavigationPresetId) => void;
}

export const AiAssistantPanel = memo(function AiAssistantPanel({
  mode,
  onSelectMode,
  externalPrompt,
  onGenerate,
  onCancel,
  onUndoLast,
  canUndo,
  currentRevision,
  configStatus,
  profiles = [],
  activeProfileId = null,
  storageKind = "browser-local",
  onSaveProfiles,
  onSelectProfile,
  onResetProfiles,
  onTestConnection,
  generating = false,
  thread = [],
  onClearThread,
  selectedTarget = null,
  selectedTopoRefs = [],
  selectedNodeIds = [],
  selectedMaterial,
  onSelectMaterial,
  onOpenQuickStart,
  onOpenMcpSetup,
  navigationPreset,
  onChangeNavigationPreset,
}: AiAssistantPanelProps) {
  const { t, resolvedLocale } = useI18n();
  const [initialUiPrefs] = useState(loadWorkbenchUiPrefs);
  const [quickStartBannerDismissed, setQuickStartBannerDismissed] = useState(
    Boolean(initialUiPrefs.quickStartBannerDismissed),
  );
  const [customPrompt, setPromptState] = useState<string | null>(() =>
    defaultPrompts.has(initialUiPrefs.aiPrompt) ? null : initialUiPrefs.aiPrompt,
  );
  const prompt = customPrompt ?? t(DEFAULT_PROMPT_KEY);
  const [method, setMethodState] = useState(() => loadAiConfig().method);
  const [localMaterialId, setLocalMaterialId] = useState(() => loadAiConfig().material);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [attachSelection, setAttachSelection] = useState(true);
  const [attachments, setAttachments] = useState<AiReferenceImageAttachment[]>([]);
  const [attachmentError, setAttachmentError] = useState<string | null>(null);

  const threadEndRef = useRef<HTMLDivElement>(null);
  const imageInputRef = useRef<HTMLInputElement>(null);

  const materialId = selectedMaterial?.id ?? localMaterialId;

  const MAX_ATTACHMENTS = 4;
  const MAX_ATTACHMENT_BYTES = 10 * 1024 * 1024;
  const ALLOWED_MIMES = new Set<AiReferenceImageAttachment["mimeType"]>([
    "image/png",
    "image/jpeg",
    "image/webp",
    "application/pdf",
  ]);
  const MANUFACTURING_METHOD_OPTIONS = [
    { value: "CNC_3AXIS_MILLING", label: t("ai.manufacturing.cnc3") },
    { value: "CNC_5AXIS_MILLING", label: t("ai.manufacturing.cnc5") },
    { value: "ADDITIVE_SLM", label: t("ai.manufacturing.slm") },
    { value: "SHEET_METAL_BENDING", label: t("ai.manufacturing.bending") },
    { value: "INJECTION_MOLDING", label: t("ai.manufacturing.injection") },
  ] as const;
  const formatManufacturingMethod = (value: string) =>
    MANUFACTURING_METHOD_OPTIONS.find((opt) => opt.value === value)?.label ?? value;

  const readImageFile = async (file: File): Promise<AiReferenceImageAttachment> => {
    const rawMime = file.type.toLowerCase();
    const isPdfExt = file.name.toLowerCase().endsWith(".pdf");
    const mimeType = (
      rawMime === "image/jpg"
        ? "image/jpeg"
        : rawMime === "application/x-pdf" || (isPdfExt && (!rawMime || rawMime === "application/octet-stream"))
          ? "application/pdf"
          : rawMime
    ) as AiReferenceImageAttachment["mimeType"];
    if (!ALLOWED_MIMES.has(mimeType)) {
      throw new Error(t("ai.attachment.formatUnsupported", { file: file.name || rawMime }));
    }
    if (file.size <= 0 || file.size > MAX_ATTACHMENT_BYTES) {
      throw new Error(t("ai.attachment.sizeInvalid", { file: file.name }));
    }
    const dataUrl = await new Promise<string>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => {
        if (typeof reader.result === "string") {
          resolve(reader.result);
        } else {
          reject(new Error(t("ai.attachment.readFailed")));
        }
      };
      reader.onerror = () => reject(reader.error ?? new Error(t("ai.attachment.readFailed")));
      reader.readAsDataURL(file);
    });
    const commaIdx = dataUrl.indexOf(",");
    const dataBase64 = commaIdx >= 0 ? dataUrl.slice(commaIdx + 1) : dataUrl;
    const defaultExt =
      mimeType === "image/jpeg" ? "jpg" : mimeType === "application/pdf" ? "pdf" : mimeType.split("/")[1];
    return {
      id: `img_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 7)}`,
      name: file.name || `reference.${defaultExt}`,
      mimeType,
      dataBase64,
      previewUrl: dataUrl,
      sizeBytes: file.size,
    };
  };

  const appendImageFiles = async (files: File[]) => {
    if (files.length === 0) return;
    setAttachmentError(null);
    const remaining = MAX_ATTACHMENTS - attachments.length;
    if (remaining <= 0) {
      setAttachmentError(t("ai.attachment.limit", { count: MAX_ATTACHMENTS }));
      return;
    }
    const batch = files.slice(0, remaining);
    const loaded: AiReferenceImageAttachment[] = [];
    for (const file of batch) {
      try {
        loaded.push(await readImageFile(file));
      } catch (err) {
        setAttachmentError(err instanceof Error ? err.message : String(err));
        return;
      }
    }
    if (files.length > remaining) {
      setAttachmentError(t("ai.attachment.limitExceeded", { count: MAX_ATTACHMENTS }));
    }
    setAttachments((prev) => [...prev, ...loaded]);
  };

  const handleFileInputChange = (event: ChangeEvent<HTMLInputElement>) => {
    const files = event.target.files ? Array.from(event.target.files) : [];
    event.target.value = "";
    void appendImageFiles(files);
  };

  const handleTextareaPaste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    const items = event.clipboardData?.items;
    if (!items) return;
    const imageFiles: File[] = [];
    for (let i = 0; i < items.length; i += 1) {
      const item = items[i];
      if (item.kind === "file" && item.type.startsWith("image/")) {
        const file = item.getAsFile();
        if (file) imageFiles.push(file);
      }
    }
    if (imageFiles.length > 0) {
      event.preventDefault();
      void appendImageFiles(imageFiles);
    }
  };

  const setPrompt = (next: string) => {
    setPromptState(next);
    updateWorkbenchUiPrefs({ aiPrompt: next });
  };

  const handleMaterialChange = (nextId: string) => {
    setLocalMaterialId(nextId);
    const prev = loadAiConfig();
    saveAiConfig({ ...prev, material: nextId });
    const preset = MATERIAL_PRESETS.find((item) => item.id === nextId);
    if (preset && onSelectMaterial) {
      onSelectMaterial(preset);
    }
  };

  const handleMethodChange = (nextMethod: string) => {
    setMethodState(nextMethod);
    const prev = loadAiConfig();
    saveAiConfig({ ...prev, method: nextMethod });
  };

  useEffect(() => {
    if (externalPrompt?.text) {
      setPrompt(externalPrompt.text);
    }
  }, [externalPrompt]);

  useEffect(() => {
    if (selectedTarget) {
      setAttachSelection(true);
    }
  }, [selectedTarget]);

  useEffect(() => {
    threadEndRef.current?.scrollIntoView({ behavior: "smooth", block: "end" });
  }, [thread.length, generating]);

  const activeProfile = useMemo(
    () => profiles.find((item) => item.id === activeProfileId) ?? null,
    [profiles, activeProfileId],
  );

  const aiStatus = useMemo(
    () => resolveActiveAiStatus(activeProfile, configStatus, storageKind, resolvedLocale),
    [activeProfile, configStatus, storageKind, resolvedLocale],
  );

  const pointAndPrompt = useMemo(
    () => buildPointAndPromptPayload({
      prompt,
      attachSelection,
      selectedTarget,
      selectedTopoRefs,
      selectedNodeIds,
    }),
    [attachSelection, prompt, selectedNodeIds, selectedTarget, selectedTopoRefs],
  );

  const selectionContextLabel = useMemo(() => {
    if (!attachSelection) return undefined;
    const parts: string[] = [];
    if (pointAndPrompt.selectedTopoRefs.length > 0) parts.push(`TopoRef ${pointAndPrompt.selectedTopoRefs.join(", ")}`);
    if (pointAndPrompt.selectedNodeIds.length > 0) parts.push(t("ai.panel.nodeSelection", { ids: pointAndPrompt.selectedNodeIds.join(", ") }));
    return parts.length > 0 ? parts.join(" · ") : undefined;
  }, [attachSelection, pointAndPrompt.selectedNodeIds, pointAndPrompt.selectedTopoRefs, t]);

  const handleSubmit = (overridePrompt?: string, overrideMode?: AiGenerateMode) => {
    const rawPrompt = (overridePrompt ?? prompt).trim();
    const hasImages = !overridePrompt && attachments.length > 0;
    if (generating || (!rawPrompt && !hasImages)) return;
    if (!aiStatus.ready) {
      setSettingsOpen(true);
      return;
    }
    const effectiveMode = overrideMode ?? mode;
    const payload = buildPointAndPromptPayload({
      prompt: rawPrompt,
      attachSelection,
      selectedTarget,
      selectedTopoRefs,
      selectedNodeIds,
    });
    const llm = buildLlmConfigFromProfile(activeProfile, storageKind);
    const refPayloads = hasImages
      ? attachments.map(({ name, mimeType, dataBase64 }) => ({ name, mimeType, dataBase64 }))
      : undefined;
    const fullContextLabel = [
      selectionContextLabel,
      hasImages ? t("ai.attachment.count", { count: attachments.length }) : undefined,
    ]
      .filter(Boolean)
      .join(" · ") || undefined;
    void Promise.resolve(
      onGenerate(
        payload.prompt,
        materialId,
        method,
        {
          mode: effectiveMode,
          llm,
          selectedTopoRefs: payload.selectedTopoRefs,
          selectedNodeIds: payload.selectedNodeIds,
          ...(refPayloads ? { referenceImages: refPayloads } : {}),
        },
        fullContextLabel,
      ),
    ).then((ok) => {
      if (ok && !overridePrompt) {
        setPrompt("");
        setAttachments([]);
        setAttachmentError(null);
      }
    });
  };

  useEffect(() => {
    const openSettings = () => setSettingsOpen(true);
    const retryLast = () => {
      const lastError = [...thread].reverse().find((item) => item.status === "error" && item.prompt.trim());
      if (lastError) handleSubmit(lastError.prompt, lastError.mode);
    };
    window.addEventListener("aicad:open-ai-settings", openSettings);
    window.addEventListener("aicad:retry-last-ai", retryLast);
    return () => {
      window.removeEventListener("aicad:open-ai-settings", openSettings);
      window.removeEventListener("aicad:retry-last-ai", retryLast);
    };
  }, [thread, generating, materialId, method, mode, attachSelection, selectedTarget, selectedTopoRefs, selectedNodeIds, activeProfile, storageKind, t]);

  return (
    <section className="ai-copilot-shell" aria-label={t("ai.panel.assistantTitle")}>
      {/* Top compact header bar */}
      <header className="ai-copilot-header">
        <div className="ai-model-switcher">
          <span
            className={`ai-status-dot is-${aiStatus.tone}`}
            title={`${aiStatus.label} (${aiStatus.sourceLabel})`}
          />
          <select
            className="ai-model-select"
            value={activeProfile?.id ?? "__env__"}
            onChange={(e) => {
              const val = e.target.value;
              if (val === "__open_settings__") {
                setSettingsOpen(true);
                return;
              }
              void onSelectProfile?.(val === "__env__" ? null : val);
            }}
            aria-label={t("ai.panel.modelSwitcher")}
          >
            {profiles.length > 0 ? (
              profiles.map((prof) => (
                <option key={prof.id} value={prof.id}>
                  {prof.name}
                  {prof.model ? ` · ${prof.model}` : ""}
                </option>
              ))
            ) : (
              <option value="__env__">{aiStatus.label}</option>
            )}
            <option value="__env__">{t("ai.panel.envDefault")}</option>
            <option value="__open_settings__">{t("ai.panel.manageModels")}</option>
          </select>
        </div>

        <div className="ai-header-actions">
          {onOpenQuickStart && (
            <button
              type="button"
              className="studio-btn studio-btn-sm ai-quickstart-header-btn"
              onClick={onOpenQuickStart}
              title={t("ai.panel.openQuickStart")}
            >
              <CadIcon name="sparkles" size={12} />
              <span>{t("ai.panel.quickStart")}</span>
            </button>
          )}
          {thread.length > 0 && onClearThread && (
            <button
              type="button"
              className="icon-ghost-btn"
              onClick={onClearThread}
              title={t("ai.panel.clearThread")}
              aria-label={t("ai.panel.clearThread")}
            >
              <CadIcon name="trash" size={14} />
            </button>
          )}
          <button
            type="button"
            className="icon-ghost-btn ai-settings-trigger"
            onClick={() => setSettingsOpen(true)}
            title={t("ai.panel.modelSettings")}
            aria-label={t("ai.panel.modelSettings")}
          >
            <CadIcon name="settings" size={15} />
          </button>
        </div>
      </header>

      {/* Lightweight config nudge when API key is not ready */}
      {!aiStatus.ready && (
        <div className="ai-config-nudge">
          <span className="ai-config-nudge-text">
            {activeProfile && activeProfile.provider !== "template"
              ? t("ai.panel.profileNeedsKey", { name: activeProfile.name })
              : t("ai.panel.missingModel")}
          </span>
          <button
            type="button"
            className="studio-btn studio-btn-sm ai-banner-action-btn"
            onClick={() => setSettingsOpen(true)}
          >
            {t("ai.action.configureKey")}
          </button>
        </div>
      )}

      {/* Main conversation & pipeline stream */}
      <div className="ai-thread-scroll" role="log" aria-live="polite" aria-label={t("ai.panel.conversation")}>
        {!quickStartBannerDismissed && thread.length === 0 && (
          <div className="ai-quickstart-banner" role="region" aria-label={t("ai.panel.quickStartRegion")}>
            <div className="ai-quickstart-banner-head">
              <strong>{t("ai.panel.quickSetup")}</strong>
              <button
                type="button"
                className="icon-ghost-btn ai-quickstart-dismiss"
                aria-label={t("ai.panel.dismissQuickStart")}
                title={t("ai.panel.hideTip")}
                onClick={() => {
                  setQuickStartBannerDismissed(true);
                  updateWorkbenchUiPrefs({ quickStartBannerDismissed: true });
                }}
              >
                ×
              </button>
            </div>
            <div className="ai-quickstart-pills">
              {navigationPreset === "nx-creo" && onChangeNavigationPreset && (
                <button
                  type="button"
                  className="ai-quick-chip"
                  onClick={() => onChangeNavigationPreset("web-trackpad")}
                >
                  {t("ai.panel.leftDragRotation")}
                </button>
              )}
              {!aiStatus.ready && (
                <button
                  type="button"
                  className="ai-quick-chip"
                  onClick={() => setSettingsOpen(true)}
                >
                  {t("ai.panel.configureApiKey")}
                </button>
              )}
              {onOpenMcpSetup && (
                <button
                  type="button"
                  className="ai-quick-chip"
                  onClick={onOpenMcpSetup}
                >
                  {t("ai.panel.connectMcp")}
                </button>
              )}
              {onOpenQuickStart && (
                <button
                  type="button"
                  className="ai-quick-chip is-primary"
                  onClick={onOpenQuickStart}
                >
                  {t("ai.panel.fullGuide")}
                </button>
              )}
            </div>
          </div>
        )}
        {thread.length === 0 ? (
          <div className="ai-empty-state">
            <div className="ai-empty-hero">
              <div className="ai-empty-icon">
                <CadIcon name="sparkles" size={18} />
              </div>
              <div>
                <h3 className="ai-empty-title">{t("ai.panel.assistantTitle")}</h3>
                <p className="ai-empty-desc">
                  {t("ai.panel.emptyDescription")}
                </p>
              </div>
            </div>

            <div className="ai-starter-list">
              <span className="ai-starter-heading">{t("ai.panel.examples")}</span>
              {getAiStarterPrompts(resolvedLocale).map((starter) => (
                <button
                  key={starter.id}
                  type="button"
                  className="ai-starter-card"
                  onClick={() => {
                    onSelectMode(starter.mode);
                    setPrompt(starter.prompt);
                  }}
                >
                  <div className="ai-starter-card-head">
                    <strong>{starter.title}</strong>
                    <span className="mini-badge">{starter.tag}</span>
                  </div>
                  <p>{starter.prompt}</p>
                </button>
              ))}
            </div>
          </div>
        ) : (
          <div className="ai-thread-list">
            {thread.map((item) => {
              const canUndoThis =
                Boolean(canUndo) &&
                item.undoRevision !== undefined &&
                currentRevision !== undefined &&
                item.undoRevision === currentRevision;
              return (
                <article key={item.id} className="ai-turn">
                  <div className="ai-user-bubble">
                    <div className="ai-user-bubble-meta">
                      <span className="ai-mode-pill">
                        {item.mode === "edit" ? t("ai.panel.editMode") : t("ai.panel.generateMode")}
                      </span>
                      {item.contextLabel && (
                        <span className="ai-context-badge">{item.contextLabel}</span>
                      )}
                      <span className="ai-turn-material">
                        {item.material} · {formatManufacturingMethod(item.method)}
                      </span>
                    </div>
                    <p className="ai-user-bubble-text">{item.prompt}</p>
                  </div>

                  <AiPipelineCard
                    item={item}
                    canUndo={canUndoThis}
                    onUndo={onUndoLast}
                    onRetry={() => handleSubmit(item.prompt, item.mode)}
                    onConfigure={() => setSettingsOpen(true)}
                  />
                </article>
              );
            })}
            <div ref={threadEndRef} />
          </div>
        )}
      </div>

      {/* Bottom floating composer dock */}
      <div className="ai-composer-dock">
        {/* Context chips & quick edit suggestions */}
        {(selectedTarget || selectedNodeIds.length > 0 || mode === "edit") && (
          <div className="ai-composer-chips">
            {selectedNodeIds.length > 0 && !selectedTarget ? (
              <span className="ai-context-chip is-active">{t("ai.panel.nodeSelection", { ids: selectedNodeIds.join(", ") })}</span>
            ) : null}
            {selectedTarget && (
              <button
                type="button"
                className={`ai-context-chip${attachSelection ? " is-active" : ""}`}
                onClick={() => setAttachSelection((v) => !v)}
                title={attachSelection ? t("ai.panel.detachSelection") : t("ai.panel.attachSelection")}
              >
                <CadIcon name={selectedTarget.kind === "face" ? "filterFace" : "filterEdge"} size={12} />
                <span>
                  {selectedTarget.kind === "face"
                    ? t("ai.panel.face", { id: selectedTarget.face.face_id })
                    : t("ai.panel.edge", { id: selectedTarget.edge.edge_id })}
                </span>
                <span className="ai-chip-toggle">{attachSelection ? "×" : "+"}</span>
              </button>
            )}
            {mode === "edit" &&
              getAiQuickEditChips(resolvedLocale).map((chip) => (
                <button
                  key={chip.id}
                  type="button"
                  className="ai-quick-chip"
                  disabled={generating}
                  onClick={() => setPrompt(prompt.trim() ? t("ai.panel.joinPrompts", { prompt: prompt.trim(), edit: chip.text }) : chip.text)}
                >
                  {chip.label}
                </button>
              ))}
          </div>
        )}

        <div className="ai-composer-box">
          {(attachments.length > 0 || attachmentError) && (
            <div className="ai-composer-attachments ai-attachment-bar">
              {attachments.map((att) => (
                <div key={att.id} className="ai-attachment-chip">
                  {att.mimeType === "application/pdf" ? (
                    <span className="ai-attachment-pdf-badge">PDF</span>
                  ) : (
                    <img
                      src={att.previewUrl}
                      alt={att.name || t("ai.attachment.image")}
                      className="ai-attachment-thumb"
                    />
                  )}
                  <span className="ai-attachment-name">
                    {att.name || t("ai.attachment.image")}
                  </span>
                  <button
                    type="button"
                    className="ai-attachment-remove"
                    aria-label={t("ai.attachment.remove", { name: att.name })}
                    onClick={() => setAttachments((prev) => prev.filter((item) => item.id !== att.id))}
                  >
                    ×
                  </button>
                </div>
              ))}
              {attachmentError && (
                <span className="ai-attachment-error">{attachmentError}</span>
              )}
            </div>
          )}
          <input
            ref={imageInputRef}
            type="file"
            accept="image/png,image/jpeg,image/webp,application/pdf,.pdf"
            multiple
            hidden
            onChange={handleFileInputChange}
            aria-label={t("ai.attachment.select")}
          />
          <textarea
            className="ai-composer-textarea"
            rows={2}
            value={prompt}
            onChange={(event) => setPrompt(event.target.value)}
            onPaste={handleTextareaPaste}
            onKeyDown={(event) => {
              if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
                event.preventDefault();
                handleSubmit();
              }
            }}
            placeholder={
              mode === "edit"
                ? t("ai.panel.editPlaceholder")
                : t("ai.panel.generatePlaceholder")
            }
            aria-label={t("ai.panel.promptLabel")}
          />

          <div className="ai-composer-toolbar ai-composer-meta-row">
            <div className="ai-composer-controls">
              <div className="ai-mode-switch" role="group" aria-label={t("ai.panel.modeLabel")}>
                <button
                  type="button"
                  className={`ai-mode-btn${mode === "generate" ? " is-active" : ""}`}
                  onClick={() => onSelectMode("generate")}
                >
                  {t("ai.panel.generateShort")}
                </button>
                <button
                  type="button"
                  className={`ai-mode-btn${mode === "edit" ? " is-active" : ""}`}
                  onClick={() => onSelectMode("edit")}
                >
                  {t("ai.panel.editShort")}
                </button>
              </div>

              <select
                className="ai-compact-select"
                value={materialId}
                onChange={(e) => handleMaterialChange(e.target.value)}
                aria-label={t("ai.panel.materialLabel")}
                title={t("ai.panel.material")}
              >
                {MATERIAL_PRESETS.map((mat) => (
                  <option key={mat.id} value={mat.id}>
                    {mat.id}
                  </option>
                ))}
              </select>

              <select
                className="ai-compact-select"
                value={method}
                onChange={(e) => handleMethodChange(e.target.value)}
                aria-label={t("ai.panel.methodLabel")}
                title={t("ai.panel.method")}
              >
                {MANUFACTURING_METHOD_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
              </select>
            </div>
          </div>

          <div className="ai-composer-toolbar ai-composer-action-row">
            <button
              type="button"
              className="studio-btn studio-btn-sm ai-attach-btn"
              disabled={generating || attachments.length >= MAX_ATTACHMENTS}
              onClick={() => imageInputRef.current?.click()}
              title={t("ai.attachment.upload")}
            >
              <span>{t("ai.attachment.toolbar", { count: attachments.length > 0 ? `${attachments.length}/${MAX_ATTACHMENTS}` : "+" })}</span>
            </button>

            <div className="ai-composer-submit">
              {generating && onCancel ? (
                <button
                  type="button"
                  className="studio-btn studio-btn-sm ai-stop-btn"
                  onClick={onCancel}
                >
                  <CadIcon name="close" size={13} />
                  <span>{t("ai.ai.panel.stop")}</span>
                </button>
              ) : (
                <button
                  type="button"
                  className="studio-btn studio-btn-sm studio-btn-ai ai-send-btn"
                  disabled={generating || (!prompt.trim() && attachments.length === 0)}
                  onClick={() => handleSubmit()}
                  title={t("ai.panel.sendShortcut")}
                >
                  <CadIcon name="sparkles" size={13} />
                  <span>{mode === "edit" ? t("ai.ai.panel.applyChanges") : t("ai.panel.generate")}</span>
                </button>
              )}
            </div>
          </div>
        </div>
      </div>

      {/* Standalone dual-pane AI Settings Modal */}
      <AiSettingsModal
        open={settingsOpen}
        profiles={profiles}
        activeProfileId={activeProfileId}
        storageKind={storageKind}
        envStatus={configStatus}
        onClose={() => setSettingsOpen(false)}
        onSave={async (payload) => {
          if (onSaveProfiles) {
            return onSaveProfiles(payload);
          }
          return false;
        }}
        onResetAll={async () => {
          if (onResetProfiles) {
            await onResetProfiles();
          }
        }}
        onTestConnection={onTestConnection}
      />
    </section>
  );
});
