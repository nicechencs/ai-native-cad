import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useContext, useEffect, useId, useRef, useState } from "react";
import {
  loadWorkbenchUiPrefs,
  updateWorkbenchUiPrefs,
  type PersistedPdfFontMode,
} from "../../core/layout/workbenchPrefsStore.ts";
import { useModalFocusTrap } from "../../hooks/useModalFocusTrap.ts";
import { StudioExtendedExportContext } from "../../hooks/useWorkbenchDocument.ts";
import { countSceneFacesWithoutUnpack } from "../viewport/cms2ViewportAdapter.ts";
import type { DecodedCompactScene } from "../../sync/cms2Decoder.ts";
import {
  isStudioWebExportKind,
  STUDIO_WEB_EXPORTS,
  type ExportKind,
  type WorkbenchBackend,
} from "../../sync/workbenchBackend.ts";
import type { DiagnosticsReport, SceneMeshPayload } from "../../types/scene.ts";
import { CadIcon } from "../../ui/icons/CadIcons.tsx";

export interface ExportDeliverablesModalProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly onExport: (kind: ExportKind) => void;
  readonly onCancelExport: () => boolean;
  readonly backendKind: WorkbenchBackend["kind"];
  readonly canExport: boolean;
  readonly compilePending?: boolean;
  readonly showingLastAccepted?: boolean;
  readonly hostModel: boolean;
  readonly busyFormat?: ExportKind;
  readonly exportMessage?: string;
  readonly diagnosticsReport: DiagnosticsReport;
  readonly sceneMesh: SceneMeshPayload;
  readonly compactScene?: DecodedCompactScene | null;
  readonly pdfFontMode?: PersistedPdfFontMode;
  readonly onChangePdfFontMode?: (mode: PersistedPdfFontMode) => void;
}

const webExportKinds = Object.keys(STUDIO_WEB_EXPORTS).filter(isStudioWebExportKind);
const PDF_FONT_MODE_LABELS = {
  embed_subset: "drawing.export.pdfFontMode.embedSubset",
  reference_only: "drawing.export.pdfFontMode.referenceOnly",
  outline_paths: "drawing.export.pdfFontMode.outlinePaths",
} as const satisfies Record<PersistedPdfFontMode, string>;

/** On-demand geometry, drawing, and simulation exports with a shared status log. */
export function ExportDeliverablesModal({
  open,
  onClose,
  onExport,
  onCancelExport,
  backendKind,
  canExport,
  compilePending = false,
  showingLastAccepted = false,
  hostModel,
  busyFormat,
  exportMessage,
  diagnosticsReport,
  sceneMesh,
  compactScene = null,
  pdfFontMode,
  onChangePdfFontMode,
}: ExportDeliverablesModalProps) {
  const { t } = useI18n();
  const exportWebModel = useContext(StudioExtendedExportContext) ?? onExport;
  const dialogRef = useRef<HTMLDivElement>(null);
  const pdfFontModeHintId = useId();
  const [storedPdfFontMode, setStoredPdfFontMode] = useState(() => loadWorkbenchUiPrefs().pdfFontMode);
  const activePdfFontMode = pdfFontMode ?? storedPdfFontMode;
  const [cancelling, setCancelling] = useState(false);
  useEffect(() => {
    if (open && pdfFontMode === undefined) setStoredPdfFontMode(loadWorkbenchUiPrefs().pdfFontMode);
  }, [open, pdfFontMode]);
  useEffect(() => {
    if (!busyFormat) setCancelling(false);
  }, [busyFormat]);

  useModalFocusTrap({
    open,
    dialogRef,
    resolveFallbackFocus: () => {
      if (typeof document === "undefined") return null;
      const fileBtn = document.querySelector<HTMLButtonElement>("button.ribbon-file-btn");
      if (fileBtn) return fileBtn;
      const fileLabel = t("workbench.ribbon.file");
      const buttons = document.querySelectorAll<HTMLButtonElement>('header button, [role="banner"] button');
      for (const btn of buttons) {
        if (btn.textContent?.trim() === fileLabel || btn.getAttribute("aria-label") === fileLabel) {
          return btn;
        }
      }
      return null;
    },
  });

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, { capture: true });
    return () => window.removeEventListener("keydown", onKeyDown, { capture: true });
  }, [open, onClose]);

  if (!open) return null;

  const effectiveFaceCount = countSceneFacesWithoutUnpack(
    sceneMesh,
    compactScene,
    diagnosticsReport.metrics.face_count,
  );
  const blockedMessage = compilePending
    ? "drawing.export.compiling"
    : diagnosticsReport.status === "error" && showingLastAccepted && effectiveFaceCount > 0
      ? "drawing.export.lastAccepted"
      : effectiveFaceCount > 0 && diagnosticsReport.status === "error"
        ? "drawing.export.featureFailed"
        : "drawing.export.noMesh";
  const exportLog = busyFormat
    ? (cancelling ? t("drawing.export.cancelling") : t("drawing.export.exporting"))
    : exportMessage ??
      (!canExport
        ? t(blockedMessage)
        : !hostModel
          ? t("drawing.export.offline")
          : t("drawing.export.choose"));

  const nativeExport = backendKind === "tauri" && hostModel;

  return (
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
        className="export-modal"
        role="dialog"
        aria-modal="true"
        aria-label={t("drawing.export.title")}
      >
        <div className="modal-header">
          <div className="modal-header-title">
            <CadIcon name="export" size={16} />
            <h2>{t("drawing.export.title")}</h2>
          </div>
          <button
            type="button"
            className="icon-ghost-btn"
            aria-label={t("drawing.export.closeAria")}
            onClick={onClose}
          >
            <CadIcon name="close" size={15} />
          </button>
        </div>

        <div className="export-modal-body">
          {nativeExport ? (
            <div className="backstage-font-section">
              <label className="backstage-font-section">
                <span className="backstage-font-label">{t("drawing.export.pdfFontModeLabel")}</span>
                <select
                  className="select-input"
                  value={activePdfFontMode}
                  disabled={!canExport || busyFormat !== undefined}
                  aria-describedby={pdfFontModeHintId}
                  onChange={(event) => {
                    const mode = event.currentTarget.value as PersistedPdfFontMode;
                    if (onChangePdfFontMode) onChangePdfFontMode(mode);
                    else updateWorkbenchUiPrefs({ pdfFontMode: mode });
                    setStoredPdfFontMode(mode);
                  }}
                >
                  {Object.entries(PDF_FONT_MODE_LABELS).map(([mode, key]) => (
                    <option key={mode} value={mode}>{t(key)}</option>
                  ))}
                </select>
              </label>
              <div id={pdfFontModeHintId} className="backstage-desc">
                {t(`${PDF_FONT_MODE_LABELS[activePdfFontMode]}Hint`)}
              </div>
            </div>
          ) : null}
          <div className="export-actions">
            <button
              type="button"
              className="btn-primary"
              disabled={!canExport || !hostModel || busyFormat !== undefined}
              onClick={() => onExport("step")}
            >
              {busyFormat === "step" ? t("drawing.export.busy") : backendKind === "tauri" ? t("drawing.export.step") : t("drawing.export.stepDownload")}
            </button>
            <button
              type="button"
              className="btn-secondary"
              disabled={!canExport || busyFormat !== undefined}
              onClick={() => onExport("dxf")}
            >
              {busyFormat === "dxf" ? t("drawing.export.busy") : nativeExport ? t("drawing.panel.exportDxf") : backendKind === "http" && hostModel ? t("drawing.export.dxfDownload") : t("drawing.export.dxfPreview")}
            </button>
            <button
              type="button"
              className="btn-secondary"
              disabled={!canExport || busyFormat !== undefined}
              onClick={() => onExport("drawing")}
            >
              {busyFormat === "drawing" ? t("drawing.export.busy") : nativeExport ? t("drawing.export.svg") : backendKind === "http" && hostModel ? t("drawing.export.svgDownload") : t("drawing.export.svgPreview")}
            </button>
            {backendKind === "tauri" ? (
              <button
                type="button"
                className="btn-secondary"
                disabled={!canExport || !nativeExport || busyFormat !== undefined}
                onClick={() => onExport("pdf")}
              >
                {busyFormat === "pdf" ? t("drawing.export.busy") : t("drawing.export.pdf")}
              </button>
            ) : null}
            <button
              type="button"
              className="btn-secondary"
              disabled={!canExport || !hostModel || busyFormat !== undefined}
              onClick={() => onExport("3mf")}
            >
              {busyFormat === "3mf" ? t("drawing.export.busy") : backendKind === "tauri" ? t("drawing.export.threeMf") : t("drawing.export.threeMfDownload")}
            </button>
            {backendKind === "http" && webExportKinds.map((kind) => {
              const label = kind === "urdf" ? t("drawing.export.urdfLabel") : STUDIO_WEB_EXPORTS[kind].label;
              const requiresExactKernel = kind === "iges" && diagnosticsReport.metrics.kernel_authoritative === false;
              return (
                <button
                  key={kind}
                  type="button"
                  className="btn-secondary"
                  disabled={!canExport || !hostModel || busyFormat !== undefined || requiresExactKernel}
                  title={requiresExactKernel ? t("drawing.export.igesHint") : undefined}
                  onClick={() => exportWebModel(kind)}
                >
                  {busyFormat === kind ? t("drawing.export.busy") : t("drawing.export.download", { label })}
                </button>
              );
            })}
            <button
              type="button"
              className="btn-secondary"
              disabled={!canExport || busyFormat !== undefined}
              onClick={() => onExport("mesh")}
            >
              {busyFormat === "mesh" ? t("drawing.export.busy") : t("drawing.export.mesh")}
            </button>
          </div>
          <pre className="export-log" role="status">{exportLog}</pre>
        </div>

        <div className="confirm-actions">
          {busyFormat && hostModel && busyFormat !== "mesh" ? (
            <button type="button" className="pill-btn" disabled={cancelling} onClick={() => {
              if (onCancelExport()) setCancelling(true);
            }}>
              {t("drawing.export.cancel")}
            </button>
          ) : null}
          <button type="button" className="pill-btn" onClick={onClose}>
            {t("drawing.export.close")}
          </button>
        </div>
      </div>
    </div>
  );
}
