import { useContext, useEffect, useRef, useState } from "react";
import { useModalFocusTrap } from "../../hooks/useModalFocusTrap.ts";
import { StudioExtendedExportContext } from "../../hooks/useWorkbenchDocument.ts";
import { countSceneFacesWithoutUnpack } from "../viewport/cms2ViewportAdapter.ts";
import { exportBlockedDetail } from "../../hooks/quickFeatureOutcome.ts";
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
}

const webExportKinds = Object.keys(STUDIO_WEB_EXPORTS).filter(isStudioWebExportKind);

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
}: ExportDeliverablesModalProps) {
  const exportWebModel = useContext(StudioExtendedExportContext) ?? onExport;
  const dialogRef = useRef<HTMLDivElement>(null);
  const [cancelling, setCancelling] = useState(false);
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
      const buttons = document.querySelectorAll<HTMLButtonElement>('header button, [role="banner"] button');
      for (const btn of buttons) {
        if (btn.textContent?.trim() === "文件" || btn.getAttribute("aria-label") === "文件") {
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
  const blockedDetail = exportBlockedDetail({
    pending: compilePending,
    faceCount: effectiveFaceCount,
    diagnosticsStatus: diagnosticsReport.status,
    showingLastAccepted,
  });
  const exportLog = busyFormat
    ? (cancelling ? "已请求取消，已写出的文件会保留。" : "正在导出模型…")
    : exportMessage ??
      (!canExport
        ? (blockedDetail ?? "当前源码没有可导出的网格。")
        : !hostModel
          ? "离线预览仅支持网格边线 DXF、预览工程图 SVG 和网格 JSON。"
          : "选择格式导出当前编译模型。");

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
        aria-label="导出交付件"
      >
        <div className="modal-header">
          <div className="modal-header-title">
            <CadIcon name="export" size={16} />
            <h2>导出交付件</h2>
          </div>
          <button
            type="button"
            className="icon-ghost-btn"
            aria-label="关闭导出交付件弹窗"
            onClick={onClose}
          >
            <CadIcon name="close" size={15} />
          </button>
        </div>

        <div className="export-modal-body">
          <div className="export-actions">
            <button
              type="button"
              className="btn-primary"
              disabled={!canExport || !hostModel || busyFormat !== undefined}
              onClick={() => onExport("step")}
            >
              {busyFormat === "step" ? "导出中..." : backendKind === "tauri" ? "导出 STEP AP242 (含 PMI)" : "下载 STEP AP242"}
            </button>
            <button
              type="button"
              className="btn-secondary"
              disabled={!canExport || busyFormat !== undefined}
              onClick={() => onExport("dxf")}
            >
              {busyFormat === "dxf" ? "导出中..." : nativeExport ? "导出 DXF" : backendKind === "http" && hostModel ? "下载 DXF" : "下载网格边线 DXF（仅预览）"}
            </button>
            <button
              type="button"
              className="btn-secondary"
              disabled={!canExport || busyFormat !== undefined}
              onClick={() => onExport("drawing")}
            >
              {busyFormat === "drawing" ? "导出中..." : nativeExport ? "导出 2D 工程图 SVG" : backendKind === "http" && hostModel ? "下载 2D 工程图 SVG" : "下载预览工程图 SVG"}
            </button>
            {backendKind === "tauri" ? (
              <button
                type="button"
                className="btn-secondary"
                disabled={!canExport || !nativeExport || busyFormat !== undefined}
                onClick={() => onExport("pdf")}
              >
                {busyFormat === "pdf" ? "导出中..." : "导出 2D 工程图 PDF"}
              </button>
            ) : null}
            <button
              type="button"
              className="btn-secondary"
              disabled={!canExport || !hostModel || busyFormat !== undefined}
              onClick={() => onExport("3mf")}
            >
              {busyFormat === "3mf" ? "导出中..." : backendKind === "tauri" ? "导出 3MF" : "下载 3MF"}
            </button>
            {backendKind === "http" && webExportKinds.map((kind) => {
              const label = kind === "urdf" ? "URDF（含 STL 网格，ZIP）" : STUDIO_WEB_EXPORTS[kind].label;
              const requiresExactKernel = kind === "iges" && diagnosticsReport.metrics.kernel_authoritative === false;
              return (
                <button
                  key={kind}
                  type="button"
                  className="btn-secondary"
                  disabled={!canExport || !hostModel || busyFormat !== undefined || requiresExactKernel}
                  title={requiresExactKernel ? "IGES 导出需要精确 OCCT 实体" : undefined}
                  onClick={() => exportWebModel(kind)}
                >
                  {busyFormat === kind ? "导出中..." : `下载 ${label}`}
                </button>
              );
            })}
            <button
              type="button"
              className="btn-secondary"
              disabled={!canExport || busyFormat !== undefined}
              onClick={() => onExport("mesh")}
            >
              {busyFormat === "mesh" ? "导出中..." : "下载 Scene-Mesh JSON"}
            </button>
          </div>
          <pre className="export-log" role="status">{exportLog}</pre>
        </div>

        <div className="confirm-actions">
          {busyFormat && hostModel && busyFormat !== "mesh" ? (
            <button type="button" className="pill-btn" disabled={cancelling} onClick={() => {
              if (onCancelExport()) setCancelling(true);
            }}>
              取消导出
            </button>
          ) : null}
          <button type="button" className="pill-btn" onClick={onClose}>
            关闭
          </button>
        </div>
      </div>
    </div>
  );
}
