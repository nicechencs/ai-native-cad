import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useMemo, useRef, type PointerEvent as ReactPointerEvent } from "react";
import type { ProjectionMode, ViewPreset } from "../../core/viewport/displayState.ts";
import { CadIcon } from "../../ui/icons/CadIcons.tsx";
import { ORBIT_YAW_PER_PIXEL, TURN_LEFT_YAW, TURN_RIGHT_YAW } from "./viewOrientation.ts";

export interface ViewCubeProps {
  readonly yaw: number;
  readonly pitch: number;
  readonly projection: ProjectionMode;
  readonly onApplyPreset: (preset: ViewPreset) => void;
  readonly onFitView: () => void;
  readonly onToggleProjection: () => void;
  readonly onRotateStep?: (deltaYaw: number) => void;
  readonly onOrbitBy?: (deltaYaw: number, deltaPitch: number) => void;
}

interface CubeFaceDef {
  readonly preset: ViewPreset;
  readonly normal: readonly [number, number, number];
  readonly corners: readonly [
    readonly [number, number, number],
    readonly [number, number, number],
    readonly [number, number, number],
    readonly [number, number, number],
  ];
}

const CUBE_FACES: readonly CubeFaceDef[] = [
  {
    preset: "top",
    normal: [0, 0, 1],
    corners: [[-1, -1, 1], [1, -1, 1], [1, 1, 1], [-1, 1, 1]],
  },
  {
    preset: "bottom",
    normal: [0, 0, -1],
    corners: [[-1, 1, -1], [1, 1, -1], [1, -1, -1], [-1, -1, -1]],
  },
  {
    preset: "front",
    normal: [0, -1, 0],
    corners: [[-1, -1, -1], [1, -1, -1], [1, -1, 1], [-1, -1, 1]],
  },
  {
    preset: "back",
    normal: [0, 1, 0],
    corners: [[1, 1, -1], [-1, 1, -1], [-1, 1, 1], [1, 1, 1]],
  },
  {
    preset: "right",
    normal: [1, 0, 0],
    corners: [[1, -1, -1], [1, 1, -1], [1, 1, 1], [1, -1, 1]],
  },
  {
    preset: "left",
    normal: [-1, 0, 0],
    corners: [[-1, 1, -1], [-1, -1, -1], [-1, -1, 1], [-1, 1, 1]],
  },
];

function rotatePoint(
  x: number,
  y: number,
  z: number,
  yaw: number,
  pitch: number,
): readonly [number, number, number] {
  const cosY = Math.cos(yaw);
  const sinY = Math.sin(yaw);
  const cosP = Math.cos(pitch);
  const sinP = Math.sin(pitch);

  const x1 = x * cosY - y * sinY;
  const y1 = x * sinY + y * cosY;
  const depth = y1 * cosP - z * sinP;
  const z2 = y1 * sinP + z * cosP;
  return [x1, -z2, depth];
}

export function ViewCube({
  yaw,
  pitch,
  projection,
  onApplyPreset,
  onFitView,
  onToggleProjection,
  onRotateStep,
  onOrbitBy,
}: ViewCubeProps) {
  const { t } = useI18n();
  const projectionLabel = t(`drawing.viewport.projection.${projection}`);
  const dragRef = useRef<{
    active: boolean;
    moved: boolean;
    captured: boolean;
    startX: number;
    startY: number;
    x: number;
    y: number;
  }>({
    active: false,
    moved: false,
    captured: false,
    startX: 0,
    startY: 0,
    x: 0,
    y: 0,
  });

  // Delay setPointerCapture until drag exceeds deadzone so normal clicks reach face <g> elements.
  const handleSvgPointerDown = (event: ReactPointerEvent<SVGSVGElement>) => {
    if (!onOrbitBy || !event.isPrimary || event.button !== 0) return;
    dragRef.current = {
      active: true,
      moved: false,
      captured: false,
      startX: event.clientX,
      startY: event.clientY,
      x: event.clientX,
      y: event.clientY,
    };
  };

  const handleSvgPointerMove = (event: ReactPointerEvent<SVGSVGElement>) => {
    const drag = dragRef.current;
    if (!onOrbitBy || !drag.active) return;
    const dx = event.clientX - drag.x;
    const dy = event.clientY - drag.y;
    const totalDist = Math.hypot(event.clientX - drag.startX, event.clientY - drag.startY);
    const moved = drag.moved || totalDist > 3;
    let captured = drag.captured;
    if (moved && !captured) {
      try {
        event.currentTarget.setPointerCapture(event.pointerId);
        captured = true;
      } catch {
        // Ignore if pointer capture is unavailable in synthetic test events.
      }
    }
    dragRef.current = {
      ...drag,
      moved,
      captured,
      x: event.clientX,
      y: event.clientY,
    };
    if (moved) {
      onOrbitBy(dx * ORBIT_YAW_PER_PIXEL, dy * 0.015);
    }
  };

  const handleSvgPointerUp = (event: ReactPointerEvent<SVGSVGElement>) => {
    const wasMoved = dragRef.current.moved;
    if (dragRef.current.captured) {
      try {
        if (event.currentTarget.hasPointerCapture(event.pointerId)) {
          event.currentTarget.releasePointerCapture(event.pointerId);
        }
      } catch {
        // Ignore capture release errors.
      }
    }
    dragRef.current.active = false;
    dragRef.current.captured = false;
    if (wasMoved) {
      window.setTimeout(() => {
        dragRef.current.moved = false;
      }, 0);
    }
  };

  const { projectedFaces, axisTriad, isoCorner } = useMemo(() => {
    const scale = 18.5;
    const cx = 44;
    const cy = 44;
    const faces = CUBE_FACES.map((face) => {
      const [, , nz] = rotatePoint(face.normal[0], face.normal[1], face.normal[2], yaw, pitch);
      const pts = face.corners.map(([x, y, z]) => {
        const [px, py, d] = rotatePoint(x, y, z, yaw, pitch);
        return [cx + px * scale, cy + py * scale, d] as const;
      });
      const avgDepth = (pts[0][2] + pts[1][2] + pts[2][2] + pts[3][2]) / 4;
      const centerX = (pts[0][0] + pts[1][0] + pts[2][0] + pts[3][0]) / 4;
      const centerY = (pts[0][1] + pts[1][1] + pts[2][1] + pts[3][1]) / 4;
      const facing = -nz;
      const xs = pts.map(([x]) => x);
      const faceSpanX = Math.max(...xs) - Math.min(...xs);
      const maxTextWidth = Number(Math.max(18, Math.min(31, faceSpanX * 0.78)).toFixed(1));
      return {
        face,
        // Strictly front-facing faces only (nz < -0.04) prevent edge-on side overlap in orthographic views
        visible: nz < -0.04,
        showLabel: facing > 0.22,
        avgDepth,
        centerX,
        centerY,
        maxTextWidth,
        pointsAttr: pts.map(([x, y]) => `${x.toFixed(1)},${y.toFixed(1)}`).join(" "),
        shade: Math.max(0.18, Math.min(1, facing)),
      };
    })
      .filter((item) => item.visible)
      .sort((a, b) => b.avgDepth - a.avgDepth);

    const origin3: readonly [number, number, number] = [-1.14, -1.14, -1.14];
    const [ox, oy] = rotatePoint(origin3[0], origin3[1], origin3[2], yaw, pitch);
    const sx = cx + ox * scale;
    const sy = cy + oy * scale;
    const axisSpecs = [
      { label: "X", color: "#ef4444", vec: [0.95, 0, 0] as const },
      { label: "Y", color: "#22c55e", vec: [0, 0.95, 0] as const },
      { label: "Z", color: "#3b82f6", vec: [0, 0, 0.95] as const },
    ] as const;
    const triad = axisSpecs.map((ax) => {
      const [px, py, depth] = rotatePoint(
        origin3[0] + ax.vec[0],
        origin3[1] + ax.vec[1],
        origin3[2] + ax.vec[2],
        yaw,
        pitch,
      );
      return {
        label: ax.label,
        color: ax.color,
        x1: sx,
        y1: sy,
        x2: cx + px * scale,
        y2: cy + py * scale,
        tx: cx + px * (scale + 4.5),
        ty: cy + py * (scale + 4.5),
        depth,
      };
    }).sort((a, b) => b.depth - a.depth);

    const [ix, iy, id] = rotatePoint(1, -1, 1, yaw, pitch);
    return {
      projectedFaces: faces,
      axisTriad: triad,
      isoCorner: {
        x: cx + ix * scale,
        y: cy + iy * scale,
        visible: id < -0.15,
      },
    };
  }, [yaw, pitch]);

  return (
    <div className="viewport-viewcube" role="group" aria-label={t("drawing.viewport.cube.region")}>
      <div className="viewcube-stage">
        <button
          type="button"
          className="viewcube-home-btn"
          title={t("drawing.viewport.cube.isoReset")}
          aria-label={t("drawing.viewport.preset.iso.shortLabel")}
          onClick={() => onApplyPreset("iso")}
        >
          <CadIcon name="viewIso" size={12} />
        </button>
        <button
          type="button"
          className="viewcube-fit-btn"
          title={t("drawing.viewport.cube.fitTooltip")}
          aria-label={t("drawing.viewport.radial.fit")}
          onClick={onFitView}
        >
          <CadIcon name="fitView" size={12} />
        </button>
        {onRotateStep && (
          <>
            <button
              type="button"
              className="viewcube-rot-left-btn"
              title={t("drawing.viewport.cube.rotateLeft")}
              aria-label={t("drawing.viewport.cube.rotateLeftAria")}
              onClick={() => onRotateStep(TURN_LEFT_YAW)}
            >
              <CadIcon name="rotateLeft" size={11} />
            </button>
            <button
              type="button"
              className="viewcube-rot-right-btn"
              title={t("drawing.viewport.cube.rotateRight")}
              aria-label={t("drawing.viewport.cube.rotateRightAria")}
              onClick={() => onRotateStep(TURN_RIGHT_YAW)}
            >
              <CadIcon name="rotateRight" size={11} />
            </button>
          </>
        )}

        <svg
          className="viewcube-svg"
          width={88}
          height={88}
          viewBox="0 0 88 88"
          aria-label={t("drawing.viewport.cube.interactive")}
          onPointerDown={handleSvgPointerDown}
          onPointerMove={handleSvgPointerMove}
          onPointerUp={handleSvgPointerUp}
          onPointerCancel={handleSvgPointerUp}
        >
          <g className="viewcube-triad" aria-hidden="true">
            {axisTriad.map((ax) => (
              <g key={ax.label}>
                <line
                  x1={ax.x1}
                  y1={ax.y1}
                  x2={ax.x2}
                  y2={ax.y2}
                  stroke={ax.color}
                  strokeWidth={1.35}
                  strokeLinecap="round"
                />
                <text
                  x={ax.tx}
                  y={ax.ty}
                  fill={ax.color}
                  fontSize="8.5"
                  fontWeight="700"
                  textAnchor="middle"
                  dominantBaseline="central"
                >
                  {ax.label}
                </text>
              </g>
            ))}
          </g>

          {projectedFaces.map(({ face, pointsAttr, centerX, centerY, maxTextWidth, shade, showLabel }) => {
            const faceLabel = t(`drawing.viewport.cube.face.${face.preset}`);
            const estimatedTextWidth = faceLabel.length * 6.2;
            const fitToFace = estimatedTextWidth > maxTextWidth;
            return (
              <g
                key={face.preset}
                className={`viewcube-face is-${face.preset}`}
                role="button"
                tabIndex={0}
                aria-label={t("drawing.viewport.cube.faceAria", { view: t(`drawing.viewport.preset.${face.preset}.shortLabel`) })}
                onClick={() => {
                  if (dragRef.current.moved) {
                    dragRef.current.moved = false;
                    return;
                  }
                  onApplyPreset(face.preset);
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    onApplyPreset(face.preset);
                  }
                }}
              >
                <title>{t("drawing.viewport.cube.faceTooltip", { view: t(`drawing.viewport.preset.${face.preset}.shortLabel`) })}</title>
                <polygon
                  points={pointsAttr}
                  style={{
                    fillOpacity: Number((0.68 + shade * 0.28).toFixed(2)),
                  }}
                />
                {showLabel && (
                  <text
                    x={centerX}
                    y={centerY}
                    textAnchor="middle"
                    dominantBaseline="central"
                    fontSize={faceLabel.length >= 6 ? 8.2 : faceLabel.length >= 4 ? 9 : undefined}
                    textLength={fitToFace ? maxTextWidth : undefined}
                    lengthAdjust={fitToFace ? "spacingAndGlyphs" : undefined}
                  >
                    {faceLabel}
                  </text>
                )}
              </g>
            );
          })}

          {isoCorner.visible && (
            <circle
              className="viewcube-iso-corner"
              cx={isoCorner.x}
              cy={isoCorner.y}
              r={3.2}
              role="button"
              tabIndex={0}
              aria-label={t("drawing.viewport.cube.isoView")}
              onClick={(event) => {
                event.stopPropagation();
                if (dragRef.current.moved) {
                  dragRef.current.moved = false;
                  return;
                }
                onApplyPreset("iso");
              }}
              onKeyDown={(event) => {
                if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  onApplyPreset("iso");
                }
              }}
            >
              <title>{t("drawing.viewport.cube.isoTooltip")}</title>
            </circle>
          )}
        </svg>
      </div>

      <div className="viewcube-micro-bar">
        <button
          type="button"
          className="viewcube-chip-btn"
          title={t("drawing.viewport.cube.isoButtonTooltip")}
          onClick={() => onApplyPreset("iso")}
        >
          {t("drawing.viewport.cube.isoShort")}
        </button>
        <span className="viewcube-micro-sep" aria-hidden="true" />
        <button
          type="button"
          className="viewcube-chip-btn is-proj"
          title={t("drawing.viewport.cube.projectionTooltip", { projection: projectionLabel })}
          onClick={onToggleProjection}
        >
          {projectionLabel}
        </button>
      </div>
    </div>
  );
}
