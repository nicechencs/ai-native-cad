import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useCallback, useEffect, useRef, useState } from "react";
import { useStudioModalFocus } from "../../ui/chrome/StudioOverlays.tsx";
import { TraceIdChip } from "../../components/TraceIdChip.tsx";
import { localStepAsset, rememberBrowserStepFile } from "../../preview/stepPreview.ts";
import {
  WorkbenchUnavailableError,
  type WorkbenchBackend,
  type WorkspaceAsset,
} from "../../sync/workbenchBackend.ts";
import type { AssetInspectionSummary } from "../../types/scene.ts";
import { CadIcon } from "../../ui/icons/CadIcons.tsx";
import { traceIdFrom } from "../../utils/trace.ts";

const MESH_ASSET_FORMATS = new Set(["stl", "3mf", "obj", "gltf"]);

function isMeshAssetFormat(format: string): boolean {
  return MESH_ASSET_FORMATS.has(format);
}

function buildOpenShellPreviewExpression(assetPath: string): string {
  return `import::mesh(path = "${assetPath}", allow_open_shell = true)`;
}

export function buildOpenShellPreviewSource(assetPath: string): string {
  return `part ImportedAsset() -> Solid {\n    return ${buildOpenShellPreviewExpression(assetPath)}\n}\n`;
}

export interface AssetImportModalProps {
  readonly open: boolean;
  readonly backend: WorkbenchBackend;
  readonly onClose: () => void;
  readonly onInsert: (asset: WorkspaceAsset, options?: { readonly previewOpenShell?: boolean }) => void;
  readonly onOpenCadpack?: (asset: WorkspaceAsset) => void;
  readonly onImportTelemetry?: (format: string, durationMs: number, cancelled: boolean) => void;
}

/**
 * Standalone modal for uploading external 3D models, registering large workspace
 * file handles, running geometry inspection, and inserting into the KCL workspace.
 */
export function AssetImportModal({
  open,
  backend,
  onClose,
  onInsert,
  onOpenCadpack,
  onImportTelemetry,
}: AssetImportModalProps) {
  const { t } = useI18n();
  const openShellHint = t("drawing.assetImport.openShellHint");
  const [hostAssets, setHostAssets] = useState<readonly WorkspaceAsset[]>([]);
  const [localAssets, setLocalAssets] = useState<readonly WorkspaceAsset[]>([]);
  const assets = [
    ...hostAssets,
    ...localAssets.filter((asset) => !hostAssets.some((host) => host.path === asset.path)),
  ];
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [noticeTraceId, setNoticeTraceId] = useState<string | undefined>();
  const [handlePathInput, setHandlePathInput] = useState("");
  const [inspection, setInspection] = useState<{
    readonly path: string;
    readonly result: AssetInspectionSummary;
  } | null>(null);

  const backendRef = useRef(backend);
  backendRef.current = backend;

  const run = useCallback(async (action: () => Promise<void>) => {
    setBusy(true);
    setNotice("");
    setNoticeTraceId(undefined);
    try {
      await action();
    } catch (err) {
      setNoticeTraceId(traceIdFrom(err));
      setNotice(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }, []);

  const refresh = useCallback(async () => {
    setHostAssets(await backendRef.current.listAssets());
  }, []);

  useEffect(() => {
    if (!open) return;
    void run(refresh);
  }, [open, refresh, run]);

  const dialogRef = useRef<HTMLDivElement>(null);
  useStudioModalFocus({ open, dialogRef, onEscape: onClose });

  if (!open) return null;

  const registerHandle = async () => {
    if (!backend.registerAssetHandle) {
      throw new Error(t("drawing.assetImport.noHandles"));
    }
    const rel = handlePathInput.trim();
    if (!rel) {
      throw new Error(t("drawing.assetImport.relativePathRequired"));
    }
    const startedAt = Date.now();
    const registered = await backend.registerAssetHandle(rel);
    onImportTelemetry?.(registered.format || "asset", Date.now() - startedAt, false);
    setHostAssets((current) => [...current.filter((item) => item.path !== registered.path), registered]);
    setHandlePathInput("");
    const size = (registered.sizeBytes / (1024 * 1024)).toFixed(1);
    setNotice(
      registered.format === "cadpack"
        ? t("drawing.assetImport.cadpackAttached", { size, hash: registered.sha256?.slice(0, 12) ?? t("drawing.assetImport.verified") })
        : t("drawing.assetImport.fileAttached", { path: registered.path, size }),
    );
  };

  const upload = async (file: File) => {
    if (!file.size || file.size > 32 * 1024 * 1024) {
      throw new Error(t("drawing.assetImport.fileSize"));
    }
    const dot = file.name.lastIndexOf(".");
    const stem = dot > 0 ? file.name.slice(0, dot) : "";
    const ext = dot > 0 ? file.name.slice(dot + 1).toLowerCase() : "";
    const validExt = /^(?:step|stp|brep|iges|igs|stl|3mf|obj|gltf|glb)$/.test(ext);
    const firstSeg = stem.split(".")[0]?.trimEnd() ?? "";
    const reservedWin = /^(?:con|prn|aux|nul|conin\$|conout\$|com[1-9¹²³]|lpt[1-9¹²³])$/i.test(firstSeg);
    const badChars = /^[\s.]|[\s.]$/.test(stem) || stem.includes("..") || /[<>:"/\\|?*\x00-\x1f\x7f]/.test(stem);
    if (!validExt || !stem || stem.length > 128 || reservedWin || badChars) {
      throw new Error(t("drawing.assetImport.fileName"));
    }
    const startedAt = Date.now();
    const bytes = await file.arrayBuffer();
    const stepFile = /\.(?:step|stp)$/i.test(file.name);
    let uploaded: WorkspaceAsset;
    try {
      uploaded = await backend.uploadAsset(file.name, bytes);
    } catch (err) {
      if (backend.kind !== "http" || !stepFile || !(err instanceof WorkbenchUnavailableError)) throw err;
      rememberBrowserStepFile(file.name, bytes);
      const asset = localStepAsset(file.name, bytes.byteLength);
      setLocalAssets((current) => [...current.filter((item) => item.path !== asset.path), asset]);
      setNotice(t("drawing.assetImport.offlineStep"));
      onImportTelemetry?.(ext, Date.now() - startedAt, false);
      return;
    }
    if (backend.kind === "http" && stepFile) rememberBrowserStepFile(file.name, bytes);
    setHostAssets((current) => [...current.filter((item) => item.path !== uploaded.path), uploaded]);
    setNotice(t("drawing.assetImport.uploaded"));
    onImportTelemetry?.(ext, Date.now() - startedAt, false);
  };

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
        className="asset-import-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="asset-import-modal-title"
      >
        <div className="modal-header">
          <div className="modal-header-title">
            <CadIcon name="assetImport" size={16} />
            <h2 id="asset-import-modal-title">{t("drawing.assetImport.title")}</h2>
          </div>
          <button
            type="button"
            className="icon-ghost-btn"
            aria-label={t("drawing.assetImport.closeAria")}
            onClick={onClose}
          >
            <CadIcon name="close" size={15} />
          </button>
        </div>

        <div className="asset-import-body">
          <p className="asset-import-desc">
            {t("drawing.assetImport.instructions")}
          </p>

          <div className="asset-import-upload-row">
            <input
              type="file"
              aria-label={t("drawing.assetImport.upload")}
              accept=".step,.stp,.brep,.iges,.igs,.stl,.3mf,.obj,.gltf,.glb"
              disabled={busy}
              onChange={(event) => {
                const file = event.currentTarget.files?.[0];
                event.currentTarget.value = "";
                if (file) void run(() => upload(file));
              }}
            />
            <button
              type="button"
              className="pill-btn"
              disabled={busy}
              onClick={() => void run(refresh)}
            >
              {t("drawing.assetImport.refresh")}
            </button>
          </div>

          {backend.registerAssetHandle && (
            <div className="asset-import-handle-row">
              <input
                type="text"
                className="text-input"
                aria-label={t("drawing.assetImport.path")}
                placeholder="assets/large_assembly.step"
                value={handlePathInput}
                disabled={busy}
                onChange={(event) => setHandlePathInput(event.target.value)}
              />
              <button
                type="button"
                className="pill-btn"
                disabled={busy || !handlePathInput.trim()}
                onClick={() => void run(registerHandle)}
              >
                {t("drawing.assetImport.attach")}
              </button>
            </div>
          )}

          {notice && (
            <p role="status" className="asset-import-notice">
              {notice}
            </p>
          )}
          {noticeTraceId && <TraceIdChip traceId={noticeTraceId} />}

          {assets.length === 0 ? (
            <p className="muted-text">{t("drawing.assetImport.empty")}</p>
          ) : (
            <ul className="model-items asset-import-list">
              {assets.map((asset) => {
                const inspectedThis = inspection?.path === asset.path ? inspection.result : null;
                const isNonWatertightMesh = isMeshAssetFormat(asset.format) && inspectedThis?.watertight === false;
                const isCadpackHandle = asset.format === "cadpack";
                const previewExpression = asset.previewExpression
                  ?? (isMeshAssetFormat(asset.format) ? buildOpenShellPreviewExpression(asset.path) : undefined);
                return (
                  <li key={asset.path} className="asset-import-item">
                    <div className="asset-import-item-meta">
                      <strong>{asset.name}</strong>
                      <code>{asset.expression || asset.path}</code>
                      {asset.sha256 && <small>SHA-256: {asset.sha256.slice(0, 16)}…</small>}
                    </div>
                    {isNonWatertightMesh && (
                      <div className="asset-import-open-shell">
                        <p role="note">{openShellHint}</p>
                        {previewExpression && (
                          <div>
                            <small>{t("drawing.assetImport.reference")}</small>
                            <code>{previewExpression}</code>
                          </div>
                        )}
                      </div>
                    )}
                    <div className="asset-import-item-actions">
                      <button
                        type="button"
                        className="pill-btn"
                        disabled={busy}
                        onClick={() => void run(async () => {
                          setInspection(null);
                          const result = (await backend.inspectAsset(asset)) as AssetInspectionSummary;
                          setInspection({ path: asset.path, result });
                          if (isMeshAssetFormat(asset.format) && result?.watertight === false) {
                            setNotice(`${asset.name} · ${openShellHint}`);
                          } else {
                            setNotice(t("drawing.assetImport.inspectionNotice", { name: asset.name }));
                          }
                        })}
                      >
                        {t("drawing.assetImport.inspect")}
                      </button>
                      {isCadpackHandle && onOpenCadpack && (
                        <button
                          type="button"
                          className="pill-btn"
                          disabled={busy}
                          onClick={() => onOpenCadpack(asset)}
                        >
                          {t("drawing.assetImport.openAssembly")}
                        </button>
                      )}
                      {!isCadpackHandle && (
                        <button
                          type="button"
                          className="pill-btn"
                          disabled={busy || !asset.source}
                          onClick={() => onInsert(asset)}
                        >
                          {isNonWatertightMesh ? t("drawing.assetImport.insertSolid") : t("drawing.assetImport.insert")}
                        </button>
                      )}
                      {isNonWatertightMesh && (
                        <button
                          type="button"
                          className="pill-btn"
                          disabled={busy}
                          onClick={() => onInsert(asset, { previewOpenShell: true })}
                        >
                          {t("drawing.assetImport.previewMesh")}
                        </button>
                      )}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}

          {inspection != null && (
            <details open className="asset-import-inspection">
              <summary>{t("drawing.assetImport.inspectionDetails")}</summary>
              <pre>{JSON.stringify(inspection.result, null, 2)}</pre>
            </details>
          )}
        </div>

        <div className="confirm-actions">
          <button type="button" className="pill-btn" onClick={onClose}>
            {t("drawing.export.close")}
          </button>
        </div>
      </div>
    </div>
  );
}
