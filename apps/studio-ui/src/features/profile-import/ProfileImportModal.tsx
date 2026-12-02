import { EngineeringNumberInput } from "../../components/EngineeringNumberInput.tsx";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useEffect, useMemo, useRef, useState } from "react";
import { useStudioModalFocus } from "../../ui/chrome/StudioOverlays.tsx";
import { CadIcon } from "../../ui/icons/CadIcons.tsx";
import {
  vectorizeRasterProfile,
  type CropBoxNormalized,
  type RasterImageInput,
  type RasterProfileImportResult,
} from "./rasterProfileImporter.ts";

export interface ProfileImportModalProps {
  readonly open: boolean;
  readonly theme?: "light" | "dark";
  readonly defaultMaterial: string;
  readonly onClose: () => void;
  readonly onGenerate: (kcl: string, result: RasterProfileImportResult) => void;
  readonly onImportTelemetry?: (format: string, durationMs: number, cancelled: boolean) => void;
}

interface LoadedRaster {
  readonly fileName: string;
  readonly image: RasterImageInput;
  readonly sourceCanvas: HTMLCanvasElement;
}

async function decodeImageFileToRaster(file: File, t: ReturnType<typeof useI18n>["t"]): Promise<LoadedRaster> {
  const url = URL.createObjectURL(file);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image();
      el.onload = () => resolve(el);
      el.onerror = () => reject(new Error(t("drawing.profileImport.decode")));
      el.src = url;
    });
    const rawW = img.naturalWidth || img.width || 512;
    const rawH = img.naturalHeight || img.height || 512;
    const maxDim = 960;
    const scale = Math.min(1, maxDim / Math.max(rawW, rawH));
    const width = Math.max(16, Math.round(rawW * scale));
    const height = Math.max(16, Math.round(rawH * scale));

    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error(t("drawing.profileImport.canvasUnavailable"));
    ctx.clearRect(0, 0, width, height);
    ctx.drawImage(img, 0, 0, width, height);
    const imageData = ctx.getImageData(0, 0, width, height);
    return {
      fileName: file.name,
      image: { width, height, data: imageData.data },
      sourceCanvas: canvas,
    };
  } finally {
    URL.revokeObjectURL(url);
  }
}

function defaultPartNameFromFile(fileName: string): string {
  const base = fileName.replace(/\.[^.]+$/, "").trim();
  const sanitized = base.replace(/[^A-Za-z0-9_]+/g, "_").replace(/^_+|_+$/g, "");
  if (!sanitized) return "ImportedProfile";
  return /^[A-Za-z]/.test(sanitized) ? sanitized : `Profile_${sanitized}`;
}

export function ProfileImportModal({
  open,
  theme = "light",
  defaultMaterial,
  onClose,
  onGenerate,
  onImportTelemetry,
}: ProfileImportModalProps) {
  const { t } = useI18n();
  const fileInputRef = useRef<HTMLInputElement>(null);
  const previewCanvasRef = useRef<HTMLCanvasElement>(null);

  const [loaded, setLoaded] = useState<LoadedRaster | null>(null);
  const [decodeError, setDecodeError] = useState<string | null>(null);
  const [cropLeftPct, setCropLeftPct] = useState(0);
  const [cropTopPct, setCropTopPct] = useState(0);
  const [cropRightPct, setCropRightPct] = useState(100);
  const [cropBottomPct, setCropBottomPct] = useState(100);
  const [widthMm, setWidthMm] = useState(80);
  const [heightMm, setHeightMm] = useState(40);
  const [extrudeMm, setExtrudeMm] = useState(20);
  const [partName, setPartName] = useState("ImportedProfile");

  const dialogRef = useRef<HTMLDivElement>(null);
  useStudioModalFocus({ open, dialogRef, onEscape: onClose });

  const cropBox: CropBoxNormalized = useMemo(() => {
    const x0 = Math.max(0, Math.min(99, cropLeftPct)) / 100;
    const y0 = Math.max(0, Math.min(99, cropTopPct)) / 100;
    const x1 = Math.max(x0 * 100 + 1, Math.min(100, cropRightPct)) / 100;
    const y1 = Math.max(y0 * 100 + 1, Math.min(100, cropBottomPct)) / 100;
    return [x0, y0, x1, y1];
  }, [cropBottomPct, cropLeftPct, cropRightPct, cropTopPct]);

  const vectorization = useMemo<{
    readonly result: RasterProfileImportResult | null;
    readonly error: string | null;
  }>(() => {
    if (!loaded) return { result: null, error: null };
    try {
      const result = vectorizeRasterProfile(loaded.image, {
        cropBox,
        widthMm,
        heightMm,
        extrudeMm,
        partName,
        material: defaultMaterial,
      });
      return { result, error: null };
    } catch (error) {
      return {
        result: null,
        error: error instanceof Error ? error.message : String(error),
      };
    }
  }, [cropBox, defaultMaterial, extrudeMm, heightMm, loaded, partName, widthMm]);

  useEffect(() => {
    if (!open) return;
    const canvas = previewCanvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const cw = canvas.width;
    const ch = canvas.height;
    const isLight = theme !== "dark";
    ctx.clearRect(0, 0, cw, ch);
    ctx.fillStyle = isLight ? "#f1f5f9" : "#0f172a";
    ctx.fillRect(0, 0, cw, ch);

    // Draw subtle CAD grid
    ctx.strokeStyle = isLight ? "rgba(100, 116, 139, 0.16)" : "rgba(148, 163, 184, 0.14)";
    ctx.lineWidth = 1;
    for (let x = 24; x < cw; x += 24) {
      ctx.beginPath();
      ctx.moveTo(x, 0);
      ctx.lineTo(x, ch);
      ctx.stroke();
    }
    for (let y = 24; y < ch; y += 24) {
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(cw, y);
      ctx.stroke();
    }

    if (!loaded) {
      ctx.fillStyle = isLight ? "#64748b" : "#94a3b8";
      ctx.font = "13px system-ui, sans-serif";
      ctx.textAlign = "center";
      ctx.fillText(t("drawing.profileImport.previewHint"), cw / 2, ch / 2);
      return;
    }

    const result = vectorization.result;
    const pad = 26;
    const drawW = cw - pad * 2;
    const drawH = ch - pad * 2;

    if (!result) {
      const crop = {
        x: Math.floor(cropBox[0] * loaded.image.width),
        y: Math.floor(cropBox[1] * loaded.image.height),
        w: Math.max(1, Math.ceil((cropBox[2] - cropBox[0]) * loaded.image.width)),
        h: Math.max(1, Math.ceil((cropBox[3] - cropBox[1]) * loaded.image.height)),
      };
      const scale = Math.min(drawW / crop.w, drawH / crop.h);
      const rw = crop.w * scale;
      const rh = crop.h * scale;
      ctx.globalAlpha = 0.7;
      ctx.drawImage(
        loaded.sourceCanvas,
        crop.x,
        crop.y,
        crop.w,
        crop.h,
        (cw - rw) / 2,
        (ch - rh) / 2,
        rw,
        rh,
      );
      ctx.globalAlpha = 1;
      return;
    }

    const scale = Math.min(drawW / Math.max(1e-3, result.widthMm), drawH / Math.max(1e-3, result.heightMm));
    const toPx = (xMm: number, yMm: number): readonly [number, number] => [
      cw / 2 + xMm * scale,
      ch / 2 - yMm * scale,
    ];

    // Faint cropped raster reference behind vectorized loops
    const boxW = result.widthMm * scale;
    const boxH = result.heightMm * scale;
    ctx.save();
    ctx.globalAlpha = 0.24;
    ctx.drawImage(
      loaded.sourceCanvas,
      result.cropRectPx.x,
      result.cropRectPx.y,
      result.cropRectPx.width,
      result.cropRectPx.height,
      cw / 2 - boxW / 2,
      ch / 2 - boxH / 2,
      boxW,
      boxH,
    );
    ctx.restore();

    // Draw outer contour loops
    for (const outer of result.outerLoops) {
      if (outer.pointsMm.length < 3) continue;
      ctx.beginPath();
      outer.pointsMm.forEach(([x, y], idx) => {
        const [px, py] = toPx(x, y);
        if (idx === 0) ctx.moveTo(px, py);
        else ctx.lineTo(px, py);
      });
      ctx.closePath();
      ctx.fillStyle = isLight ? "rgba(2, 132, 199, 0.14)" : "rgba(56, 189, 248, 0.16)";
      ctx.fill();
      ctx.strokeStyle = isLight ? "#0284c7" : "#38bdf8";
      ctx.lineWidth = 2;
      ctx.stroke();

      ctx.fillStyle = isLight ? "#0369a1" : "#bae6fd";
      for (const [x, y] of outer.pointsMm) {
        const [px, py] = toPx(x, y);
        ctx.fillRect(px - 2, py - 2, 4, 4);
      }
    }

    // Draw non-circular polygon holes
    for (const hole of result.polygonHoles) {
      if (hole.pointsMm.length < 3) continue;
      ctx.beginPath();
      hole.pointsMm.forEach(([x, y], idx) => {
        const [px, py] = toPx(x, y);
        if (idx === 0) ctx.moveTo(px, py);
        else ctx.lineTo(px, py);
      });
      ctx.closePath();
      ctx.fillStyle = isLight ? "rgba(241, 245, 249, 0.88)" : "rgba(15, 23, 42, 0.72)";
      ctx.fill();
      ctx.strokeStyle = isLight ? "#d97706" : "#fbbf24";
      ctx.lineWidth = 1.8;
      ctx.stroke();
    }

    // Draw algebraically fitted circular holes with center crosshairs
    for (const hole of result.circleHoles) {
      const [cx, cy] = toPx(hole.centerMm[0], hole.centerMm[1]);
      const rPx = hole.radiusMm * scale;
      ctx.beginPath();
      ctx.arc(cx, cy, rPx, 0, Math.PI * 2);
      ctx.fillStyle = isLight ? "rgba(241, 245, 249, 0.9)" : "rgba(15, 23, 42, 0.78)";
      ctx.fill();
      ctx.strokeStyle = isLight ? "#059669" : "#34d399";
      ctx.lineWidth = 2;
      ctx.stroke();

      ctx.strokeStyle = isLight ? "rgba(5, 150, 105, 0.75)" : "rgba(52, 211, 153, 0.75)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(cx - 5, cy);
      ctx.lineTo(cx + 5, cy);
      ctx.moveTo(cx, cy - 5);
      ctx.lineTo(cx, cy + 5);
      ctx.stroke();
    }
  }, [cropBox, loaded, open, t, theme, vectorization.result]);

  if (!open) return null;

  const handleFileChange = async (file: File | undefined) => {
    if (!file) return;
    setDecodeError(null);
    try {
      const decoded = await decodeImageFileToRaster(file, t);
      setLoaded(decoded);
      setPartName(defaultPartNameFromFile(file.name));
    } catch (error) {
      setLoaded(null);
      setDecodeError(error instanceof Error ? error.message : String(error));
    }
  };

  const result = vectorization.result;
  const activeError = decodeError ?? vectorization.error;
  const vertexCount = result
    ? result.outerLoops.reduce((sum, l) => sum + l.pointsMm.length, 0) +
      result.polygonHoles.reduce((sum, l) => sum + l.pointsMm.length, 0)
    : 0;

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
        className="profile-import-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="profile-import-modal-title"
      >
        <div className="modal-header">
          <div className="modal-header-title">
            <CadIcon name="sketch" size={16} />
            <h2 id="profile-import-modal-title">{t("drawing.profileImport.title")}</h2>
          </div>
          <button
            type="button"
            className="icon-ghost-btn"
            aria-label={t("drawing.profileImport.closeAria")}
            onClick={onClose}
          >
            <CadIcon name="close" size={15} />
          </button>
        </div>

        <div className="profile-import-body">
          <div className="profile-import-controls">
            <div className="profile-import-file-row">
              <input
                ref={fileInputRef}
                type="file"
                accept=".png,.jpg,.jpeg,.svg,image/png,image/jpeg,image/webp,image/svg+xml"
                hidden
                onChange={(event) => {
                  const file = event.currentTarget.files?.[0];
                  event.currentTarget.value = "";
                  void handleFileChange(file);
                }}
              />
              <button
                type="button"
                className="pill-btn"
                onClick={() => fileInputRef.current?.click()}
              >
                <CadIcon name="assetImport" size={14} />
                <span>{t("drawing.profileImport.chooseImage")}</span>
              </button>
              <span className="profile-import-filename">
                {loaded
                  ? `${loaded.fileName} (${loaded.image.width}×${loaded.image.height} px)`
                  : t("drawing.profileImport.noFile")}
              </span>
            </div>

            <fieldset className="profile-import-fieldset">
              <legend>{t("drawing.profileImport.crop")}</legend>
              <div className="profile-import-grid-4">
                <label className="profile-import-field">
                  <span>{t("drawing.profileImport.left")}</span>
                  <EngineeringNumberInput
                    min={0}
                    max={98}
                    step={1}
                    value={cropLeftPct}
                    onCommit={setCropLeftPct}
                  />
                </label>
                <label className="profile-import-field">
                  <span>{t("drawing.profileImport.top")}</span>
                  <EngineeringNumberInput
                    min={0}
                    max={98}
                    step={1}
                    value={cropTopPct}
                    onCommit={setCropTopPct}
                  />
                </label>
                <label className="profile-import-field">
                  <span>{t("drawing.profileImport.right")}</span>
                  <EngineeringNumberInput
                    min={2}
                    max={100}
                    step={1}
                    value={cropRightPct}
                    onCommit={setCropRightPct}
                  />
                </label>
                <label className="profile-import-field">
                  <span>{t("drawing.profileImport.bottom")}</span>
                  <EngineeringNumberInput
                    min={2}
                    max={100}
                    step={1}
                    value={cropBottomPct}
                    onCommit={setCropBottomPct}
                  />
                </label>
              </div>
            </fieldset>

            <fieldset className="profile-import-fieldset">
              <legend>{t("drawing.profileImport.dimensions")}</legend>
              <div className="profile-import-grid-2">
                <label className="profile-import-field">
                  <span>{t("drawing.profileImport.width")}</span>
                  <EngineeringNumberInput
                    min={1}
                    step={1}
                    value={widthMm}
                    onCommit={setWidthMm}
                  />
                </label>
                <label className="profile-import-field">
                  <span>{t("drawing.profileImport.height")}</span>
                  <EngineeringNumberInput
                    min={1}
                    step={1}
                    value={heightMm}
                    onCommit={setHeightMm}
                  />
                </label>
                <label className="profile-import-field">
                  <span>{t("drawing.profileImport.extrude")}</span>
                  <EngineeringNumberInput
                    min={0.5}
                    step={1}
                    value={extrudeMm}
                    onCommit={setExtrudeMm}
                  />
                </label>
                <label className="profile-import-field">
                  <span>{t("drawing.drawing.titleBlock.partName")}</span>
                  <input
                    type="text"
                    value={partName}
                    onChange={(e) => setPartName(e.currentTarget.value)}
                  />
                </label>
              </div>
            </fieldset>

            {activeError && (
              <div className="profile-import-error" role="alert">
                {activeError}
              </div>
            )}
          </div>

          <div className="profile-import-preview">
            <canvas
              ref={previewCanvasRef}
              width={400}
              height={300}
              className="profile-import-canvas"
              aria-label={t("drawing.profileImport.preview")}
            />
            <div className="profile-import-summary">
              {result ? (
                <>
                  <span>{t("drawing.profileImport.outer", { count: result.outerLoops.length })}</span>
                  <span>{t("drawing.profileImport.circles", { count: result.circleHoles.length })}</span>
                  <span>{t("drawing.profileImport.polygons", { count: result.polygonHoles.length })}</span>
                  <span>{t("drawing.profileImport.vertices", { count: vertexCount })}</span>
                </>
              ) : (
                <span>{t("drawing.profileImport.waiting")}</span>
              )}
            </div>
          </div>
        </div>

        <div className="confirm-actions">
          <button type="button" className="pill-btn" onClick={onClose}>
            {t("drawing.profileImport.cancel")}
          </button>
          <button
            type="button"
            className="pill-btn primary"
            disabled={!result}
            onClick={() => {
              if (result) {
                const dot = loaded?.fileName.lastIndexOf(".") ?? -1;
                const ext = dot > 0 && loaded ? loaded.fileName.slice(dot + 1).toLowerCase() : "raster";
                onImportTelemetry?.(ext, 0, false);
                onGenerate(result.kcl, result);
              }
            }}
          >
            {t("drawing.profileImport.generate")}
          </button>
        </div>
      </div>
    </div>
  );
}
