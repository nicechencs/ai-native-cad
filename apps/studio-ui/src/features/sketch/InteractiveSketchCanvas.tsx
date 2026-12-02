import { useCallback, useEffect, useId, useMemo, useRef, useState, type CSSProperties, type PointerEvent } from "react";
import { EngineeringNumberInput } from "../../components/EngineeringNumberInput.tsx";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import type { SketchEntity2D, Vec2 } from "../../types/apiCommands.ts";
import {
  createSketchEntity,
  deleteSketchEntity,
  DEFAULT_SKETCH_GRID_MM,
  editSketchControl,
  estimateSketchDof,
  findSketchDimension,
  getSketchConstraintKinds,
  getSketchControls,
  hasSketchConstraint,
  hitTestSketchEntity,
  nextSketchEntityId,
  screenToSketch as centeredScreenToSketch,
  SKETCH_DRAW_POINT_COUNT,
  sketchPatternCopies,
  sketchShape,
  sketchToScreen as centeredSketchToScreen,
  snapSketchPoint,
  toggleSketchConstraint,
  updateSketchDimension,
  type SketchCanvasConstraint,
  type SketchCanvasData,
  type SketchCanvasView as CenteredSketchView,
  type SketchControl,
  type SketchPreviewParameters,
  type SketchShape,
  type SketchSnapOptions,
  type SketchSnapResult,
  type SketchTool,
} from "./sketchCanvasModel.ts";

export interface InteractiveSketchCanvasProps extends SketchCanvasData, Pick<SketchSnapOptions,
  "gridStepMm" | "snapToGrid" | "snapToEndpoints"> {
  readonly onChange: (data: SketchCanvasData) => void;
  readonly parameters?: SketchPreviewParameters;
  readonly onSelectionChange?: (entityId: string | null) => void;
  readonly tool?: SketchTool;
  readonly onToolChange?: (tool: SketchTool) => void;
  readonly theme?: "dark" | "light";
}

const TOOLS: Readonly<Record<SketchTool, string>> = {
  select: "modeling.sketch.select", point: "modeling.sketch.point", line: "modeling.sketch.line", rect: "modeling.sketch.rectangle", circle: "modeling.sketch.circle", arc: "modeling.sketch.arc",
};
const ENTITY_LABELS: Readonly<Record<SketchEntity2D["kind"], string>> = {
  line: "modeling.sketch.line", rectangle: "modeling.sketch.rectangle", circle: "modeling.sketch.circle", arc: "modeling.sketch.arc", point: "modeling.sketch.point", ellipse: "modeling.sketch.ellipse",
  parametric_curve: "modeling.field.parametricCurve", spline: "modeling.sketch.spline", spline_blob: "modeling.sketch.spline",
};
const CONSTRAINTS: Readonly<Record<SketchCanvasConstraint, string>> = {
  horizontal: "modeling.sketch.horizontal", vertical: "modeling.sketch.vertical", dimension: "modeling.sketch.dimension", coincident: "modeling.sketch.coincident",
};
const DRAW_PROMPTS = {
  point: ["modeling.sketch.prompt.point"],
  line: ["modeling.sketch.prompt.start", "modeling.sketch.prompt.end"],
  rect: ["modeling.sketch.prompt.corner", "modeling.sketch.prompt.opposite"],
  circle: ["modeling.sketch.prompt.center", "modeling.sketch.prompt.onCircle"],
  arc: ["modeling.sketch.prompt.start", "modeling.sketch.prompt.onArc", "modeling.sketch.prompt.end"],
} as const;
const PALETTES = {
  light: { background: "#e8eef5", grid: "#d0d9e4", axis: "#8394a9", entity: "#263b55", active: "#1459b7", endpoint: "#087e65" },
  dark: { background: "#151b23", grid: "#293442", axis: "#697e97", entity: "#c8d6e6", active: "#79b9ff", endpoint: "#53dfbc" },
};
const CONTROLS_STYLE: CSSProperties = {
  display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap",
};
const INPUT_STYLE: CSSProperties = {
  width: "7ch", background: "var(--bg-viewport)", color: "inherit",
  border: "1px solid var(--line-strong, #687b92)", borderRadius: 3, padding: "3px 4px", font: "inherit",
};

interface SketchCamera {
  readonly zoom: number;
  readonly offset: Vec2;
}

interface SketchCanvasView extends CenteredSketchView {
  readonly offset: Vec2;
}

type CanvasSize = Pick<SketchCanvasView, "width" | "height">;

const DEFAULT_CAMERA: SketchCamera = { zoom: 1, offset: [0, 0] };

export function zoomSketchCamera(camera: SketchCamera, size: CanvasSize, [x, y]: Vec2, deltaPx: number): SketchCamera {
  const zoom = Math.max(0.2, Math.min(40, camera.zoom * Math.exp(-deltaPx * 0.002)));
  if (zoom === camera.zoom) return camera;
  const [offsetX, offsetY] = camera.offset;
  const scale = zoom / camera.zoom;
  const xFromCenter = x - size.width / 2;
  const yFromCenter = y - size.height / 2;
  // Correct for the scale change at the cursor using the clamped zoom.
  return {
    zoom,
    offset: [xFromCenter - (xFromCenter - offsetX) * scale, yFromCenter - (yFromCenter - offsetY) * scale],
  };
}

export function panSketchCamera(camera: SketchCamera, [dx, dy]: Vec2): SketchCamera {
  return { ...camera, offset: [camera.offset[0] + dx, camera.offset[1] + dy] };
}

export function sketchToScreen(point: Vec2, view: SketchCanvasView): Vec2 {
  const [x, y] = centeredSketchToScreen(point, view);
  return [x + view.offset[0], y + view.offset[1]];
}

export function screenToSketch([x, y]: Vec2, view: SketchCanvasView): Vec2 {
  return centeredScreenToSketch([x - view.offset[0], y - view.offset[1]], view);
}

function screenPolyline(points: readonly Vec2[], view: SketchCanvasView): string | undefined {
  const projected = points.map((point) => sketchToScreen(point, view));
  return projected.every((point) => point.every(Number.isFinite)) ? projected.map((point) => point.join(",")).join(" ") : undefined;
}

function SketchGrid({ view, stepMm, palette }: {
  readonly view: SketchCanvasView;
  readonly stepMm: number;
  readonly palette: typeof PALETTES.light;
}) {
  const patternId = useId();
  const [cx, cy] = sketchToScreen([0, 0], view);
  const step = stepMm * view.pixelsPerMm;
  return (
    <g fill="none" strokeWidth={1} pointerEvents="none">
      {Number.isFinite(step) && step >= 4 && <>
        <defs>
          <pattern id={patternId} x={cx % step} y={cy % step} width={step} height={step} patternUnits="userSpaceOnUse">
            <path d={`M ${step} 0 H 0 V ${step}`} stroke={palette.grid} />
          </pattern>
        </defs>
        <rect width={view.width} height={view.height} fill={`url(#${patternId})`} />
      </>}
      <path d={`M ${cx} 0 V ${view.height} M 0 ${cy} H ${view.width}`} stroke={palette.axis} />
    </g>
  );
}

function SketchMark({ shape, view }: { readonly shape: SketchShape | null; readonly view: SketchCanvasView }) {
  if (!shape) return null;
  if (shape.kind === "polyline") {
    const points = screenPolyline(shape.points, view);
    return points ? <polyline points={points} /> : null;
  }
  const radius = shape.kind === "point" ? 3 : shape.radius * view.pixelsPerMm;
  if (!Number.isFinite(radius) || radius <= 0) return null;
  if (shape.kind === "point" || !shape.endpoints) {
    const [cx, cy] = sketchToScreen(shape.kind === "point" ? shape.point : shape.center, view);
    return Number.isFinite(cx) && Number.isFinite(cy) ? <circle cx={cx} cy={cy} r={radius} /> : null;
  }
  const start = sketchToScreen(shape.endpoints[0], view);
  const end = sketchToScreen(shape.endpoints[1], view);
  if (!start.every(Number.isFinite) || !end.every(Number.isFinite)) return null;
  const large = Math.abs(shape.sweep) > Math.PI ? 1 : 0;
  const clockwise = shape.sweep < 0 ? 1 : 0;
  return <path d={`M ${start.join(" ")} A ${radius} ${radius} 0 ${large} ${clockwise} ${end.join(" ")}`} />;
}

function SketchPatternMarks({ copies, view, color }: {
  readonly copies: ReturnType<typeof sketchPatternCopies>;
  readonly view: SketchCanvasView;
  readonly color: string;
}) {
  if (!copies.length) return null;
  return <g aria-hidden="true" pointerEvents="none" stroke={color} strokeWidth={1.5} strokeDasharray="5 4" opacity={0.6}>
    {copies.map(({ patternId, sourceEntityId, placementIndex, shape }) => (
      <g key={JSON.stringify([patternId, sourceEntityId, placementIndex])} data-sketch-pattern-copy={patternId}>
        <SketchMark shape={shape} view={view} />
      </g>
    ))}
  </g>;
}

/** Inspect a stored sketch without adding an edit path to generated geometry. */
export function SketchPatternPreview({ entities, patterns, parameters }: Pick<SketchCanvasData, "entities" | "patterns"> & {
  readonly parameters?: SketchPreviewParameters;
}) {
  const { t } = useI18n();
  const shapes = entities.map((entity) => sketchShape(entity, parameters));
  const copies = sketchPatternCopies(entities, patterns, parameters);
  if (!copies.length) return <p className="muted-text">{t("modeling.sketch.patternUnavailable")}</p>;
  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
  const extend = ([x, y]: Vec2) => {
    if (!Number.isFinite(x) || !Number.isFinite(y)) return;
    minX = Math.min(minX, x); minY = Math.min(minY, y);
    maxX = Math.max(maxX, x); maxY = Math.max(maxY, y);
  };
  for (const shape of [...shapes, ...copies.map((copy) => copy.shape)]) {
    if (shape?.kind === "point") extend(shape.point);
    else if (shape?.kind === "polyline") shape.points.forEach(extend);
    else if (shape?.kind === "curve") {
      const [x, y] = shape.center;
      extend([x - shape.radius, y - shape.radius]);
      extend([x + shape.radius, y + shape.radius]);
    }
  }
  const width = 260, height = 140;
  const pixelsPerMm = Math.min((width - 20) / Math.max(1, maxX - minX), (height - 20) / Math.max(1, maxY - minY));
  const view: SketchCanvasView = { width, height, pixelsPerMm,
    offset: [-(minX / 2 + maxX / 2) * pixelsPerMm, (minY / 2 + maxY / 2) * pixelsPerMm] };
  return <svg role="img" aria-label={t("modeling.sketch.patternPreview")} viewBox={`0 0 ${width} ${height}`} width="100%">
    <g stroke="currentColor" fill="none" pointerEvents="none">
      <SketchPatternMarks copies={copies} view={view} color="currentColor" />
      {shapes.map((shape, i) => <SketchMark key={entities[i].id} shape={shape} view={view} />)}
    </g>
  </svg>;
}

function NumberField({ label, value, onCommit }: {
  readonly label: string;
  readonly value: number;
  readonly onCommit: (value: number) => void;
}) {
  return (
    <label style={{ display: "inline-flex", alignItems: "center", gap: 3 }}>
      {label}
      <EngineeringNumberInput
        value={value}
        style={INPUT_STYLE}
        ariaLabel={label}
        onCommit={onCommit}
      />
    </label>
  );
}

interface SketchDrag {
  readonly pointerId: number;
  readonly entity: SketchEntity2D;
  readonly control: SketchControl;
  readonly start: Vec2;
}

export function InteractiveSketchCanvas({
  entities, constraints, profiles, patterns, parameters, onChange, onSelectionChange, tool: controlledTool, onToolChange,
  gridStepMm = DEFAULT_SKETCH_GRID_MM, snapToGrid = true, snapToEndpoints = true, theme = "light",
}: InteractiveSketchCanvasProps) {
  const { t, resolvedLocale } = useI18n();
  const svgRef = useRef<SVGSVGElement | null>(null);
  const promptId = useId();
  const [internalTool, setInternalTool] = useState<SketchTool>("select");
  const tool = controlledTool ?? internalTool;
  const [size, setSize] = useState({ width: 1, height: 1 });
  const [camera, setCamera] = useState(DEFAULT_CAMERA);
  const [spaceHeld, setSpaceHeld] = useState(false);
  const [isPanning, setIsPanning] = useState(false);
  const panRef = useRef<{ pointerId: number; client: Vec2 } | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [points, setPoints] = useState<readonly Vec2[]>([]);
  const [hover, setHover] = useState<SketchSnapResult | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);
  const dragRef = useRef<SketchDrag | null>(null);
  const [dragPreview, setDragPreview] = useState<SketchEntity2D | null>(null);
  const basePixelsPerMm = Math.max(1, Math.min(5, Math.min(size.width, size.height) / 100));
  const view: SketchCanvasView = { ...size, pixelsPerMm: basePixelsPerMm * camera.zoom, offset: camera.offset };
  const data = { entities, constraints, ...(profiles && { profiles }), ...(patterns && { patterns }) };
  const displayedEntities = useMemo(() => dragPreview
    ? entities.map((entity) => entity.id === dragPreview.id ? dragPreview : entity) : entities, [entities, dragPreview]);
  const shapes = useMemo(() => displayedEntities.map((entity) => sketchShape(entity, parameters)), [displayedEntities, parameters]);
  const copies = useMemo(() => sketchPatternCopies(displayedEntities, patterns, parameters), [displayedEntities, patterns, parameters]);
  const hasUnavailableCurve = entities.some((entity, index) => entity.kind === "parametric_curve" && !shapes[index]);
  const selected = entities.find((entity) => entity.id === selectedId);
  const dof = estimateSketchDof(entities, constraints, resolvedLocale);
  const palette = PALETTES[theme];

  useEffect(() => {
    const svg = svgRef.current;
    if (!svg) return;
    const resize = () => {
      const { width, height } = svg.getBoundingClientRect();
      if (width > 0 && height > 0) setSize((current) =>
        current.width === width && current.height === height ? current : { width, height });
    };
    const handleWheel = (event: WheelEvent) => {
      event.preventDefault();
      if (dragRef.current || panRef.current || !Number.isFinite(event.deltaY) || event.deltaY === 0) return;
      const rect = svg.getBoundingClientRect();
      const cursor: Vec2 = [event.clientX - rect.left, event.clientY - rect.top];
      const deltaPx = event.deltaY * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? rect.height : 1);
      setCamera((current) => zoomSketchCamera(current, rect, cursor, deltaPx));
    };
    svg.addEventListener("wheel", handleWheel, { passive: false });
    resize();
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(resize);
    observer?.observe(svg);
    return () => {
      observer?.disconnect();
      svg.removeEventListener("wheel", handleWheel);
    };
  }, []);

  const clearInteraction = useCallback(() => {
    setPoints([]);
    setHover(null);
    setFeedback(null);
    setDragPreview(null);
    const drag = dragRef.current;
    dragRef.current = null;
    if (drag && svgRef.current?.hasPointerCapture?.(drag.pointerId)) {
      svgRef.current.releasePointerCapture(drag.pointerId);
    }
  }, []);

  useEffect(() => clearInteraction(), [tool, clearInteraction]);

  useEffect(() => {
    if (selectedId !== null && !selected) {
      setSelectedId(null);
      onSelectionChange?.(null);
    }
  }, [selectedId, selected, onSelectionChange]);

  function changeTool(next: SketchTool) {
    if (next === tool) return;
    if (controlledTool === undefined) setInternalTool(next);
    onToolChange?.(next);
  }

  function selectEntity(id: string | null) {
    if (id === selectedId) return;
    setSelectedId(id);
    onSelectionChange?.(id);
  }

  function deleteSelected() {
    if (!selected) return;
    clearInteraction();
    selectEntity(null);
    onChange(deleteSketchEntity(data, selected.id));
  }

  function sketchPoint(event: PointerEvent<SVGSVGElement>): Vec2 {
    const rect = event.currentTarget.getBoundingClientRect();
    return screenToSketch([event.clientX - rect.left, event.clientY - rect.top], {
      ...view, width: rect.width, height: rect.height,
    });
  }

  function snapPoint(point: Vec2, excludeEntityId?: string) {
    return snapSketchPoint(point, entities, {
      gridStepMm, snapToGrid, snapToEndpoints, endpointToleranceMm: 9 / view.pixelsPerMm, excludeEntityId,
    });
  }

  function commitEntity(previous: SketchEntity2D, updated: SketchEntity2D) {
    if (updated === previous) return;
    onChange({ ...data, entities: entities.map((entity) => entity === previous ? updated : entity) });
  }

  function handlePointerDown(event: PointerEvent<SVGSVGElement>) {
    if (event.isPrimary === false || panRef.current || dragRef.current) return;
    const panning = event.button === 1 || event.button === 2 || (event.button === 0 && spaceHeld);
    if (!panning && event.button !== 0) return;
    event.currentTarget.focus({ preventScroll: true });
    if (panning) {
      event.preventDefault();
      panRef.current = { pointerId: event.pointerId, client: [event.clientX, event.clientY] };
      event.currentTarget.setPointerCapture?.(event.pointerId);
      setIsPanning(true);
      setHover(null);
      return;
    }
    setFeedback(null);
    const point = sketchPoint(event);
    if (tool === "select") {
      const control = selected && getSketchControls(selected).find((candidate) =>
        Math.hypot(candidate.point[0] - point[0], candidate.point[1] - point[1]) <= 7 / view.pixelsPerMm);
      if (selected && control) {
        dragRef.current = { pointerId: event.pointerId, entity: selected, control, start: point };
        event.currentTarget.setPointerCapture?.(event.pointerId);
      } else {
        selectEntity(hitTestSketchEntity(point, entities, 7 / view.pixelsPerMm, parameters)?.id ?? null);
      }
      return;
    }
    const snap = snapPoint(point);
    setHover(snap);
    if (points.some(([x, y]) => x === snap.point[0] && y === snap.point[1])) {
      setFeedback("modeling.sketch.feedback.distinctPoints");
      return;
    }
    const nextPoints = [...points, snap.point];
    if (nextPoints.length < SKETCH_DRAW_POINT_COUNT[tool]) {
      setPoints(nextPoints);
      return;
    }
    const entity = createSketchEntity(tool, nextSketchEntityId(tool, entities), nextPoints);
    if (!entity) {
      setFeedback("modeling.sketch.feedback.invalidGeometry");
      return;
    }
    onChange({ ...data, entities: [...entities, entity] });
    selectEntity(entity.id);
    setPoints([]);
  }

  function dragPoint(point: Vec2, drag: SketchDrag) {
    // Preserve the grab offset when dragging from near the visible handle.
    return snapPoint([
      drag.control.point[0] + point[0] - drag.start[0],
      drag.control.point[1] + point[1] - drag.start[1],
    ], drag.entity.id);
  }

  function handlePointerMove(event: PointerEvent<SVGSVGElement>) {
    const pan = panRef.current;
    if (pan) {
      if (pan.pointerId === event.pointerId) {
        const dx = event.clientX - pan.client[0];
        const dy = event.clientY - pan.client[1];
        pan.client = [event.clientX, event.clientY];
        if (dx !== 0 || dy !== 0) setCamera((current) => panSketchCamera(current, [dx, dy]));
      }
      return;
    }
    const drag = dragRef.current;
    if (drag?.pointerId === event.pointerId && entities.includes(drag.entity)) {
      const snap = dragPoint(sketchPoint(event), drag);
      setHover(snap);
      setDragPreview(editSketchControl(drag.entity, drag.control.id, snap.point, constraints));
    } else if (tool !== "select" && event.isPrimary !== false) {
      setHover(snapPoint(sketchPoint(event)));
    }
  }

  function finishPointer(event: PointerEvent<SVGSVGElement>) {
    if (panRef.current?.pointerId === event.pointerId) {
      panRef.current = null;
      setIsPanning(false);
      return;
    }
    const drag = dragRef.current;
    if (drag?.pointerId !== event.pointerId) return;
    dragRef.current = null;
    setDragPreview(null);
    setHover(null);
    if (event.type !== "pointerup" || !entities.includes(drag.entity)) return;
    const point = sketchPoint(event);
    if (Math.hypot(point[0] - drag.start[0], point[1] - drag.start[1]) * view.pixelsPerMm < 2) return;
    commitEntity(drag.entity, editSketchControl(drag.entity, drag.control.id, dragPoint(point, drag).point, constraints));
  }

  const dimension = selected ? findSketchDimension(selected, constraints) : undefined;
  const dimensionLabel = dimension?.kind === "diameter" ? t("modeling.sketch.diameterMm") : dimension?.kind === "radius" ? t("modeling.sketch.radiusMm") : t("modeling.sketch.lengthMm");
  const preview = tool !== "select" && hover ? createSketchEntity(tool, "preview", [...points, hover.point]) : null;
  const snapMarker = hover && (tool !== "select" || dragPreview) && hover.kind !== "none" ? sketchToScreen(hover.point, view) : null;
  const selectedControls = selected && tool === "select" ? getSketchControls(dragPreview ?? selected, resolvedLocale) : [];
  return (
    <section aria-label={t("modeling.sketch.editor")}
      style={{ position: "absolute", inset: 0, zIndex: 2, display: "flex", flexDirection: "column", background: palette.background }}>
      <div style={{ position: "relative", flex: "1 1 0", minHeight: 0 }}>
        <svg
          ref={svgRef}
          aria-label={t("modeling.sketch.canvas")}
          aria-describedby={promptId}
          tabIndex={0}
          viewBox={`0 0 ${view.width} ${view.height}`}
          preserveAspectRatio="none"
          style={{ display: "block", width: "100%", height: "100%", touchAction: "none",
            cursor: isPanning ? "grabbing" : spaceHeld ? "grab" : tool === "select" ? "default" : "crosshair" }}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={finishPointer}
          onPointerCancel={finishPointer}
          onLostPointerCapture={finishPointer}
          onPointerLeave={() => { if (!dragRef.current) setHover(null); }}
          onContextMenu={(event) => event.preventDefault()}
          onBlur={() => setSpaceHeld(false)}
          onKeyUp={(event) => {
            if (event.key === " ") setSpaceHeld(false);
          }}
          onKeyDown={(event) => {
            if (event.key === " " && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
              event.preventDefault();
              event.stopPropagation();
              setSpaceHeld(true);
              return;
            }
            if (event.key === "Delete" && tool === "select" && selected) {
              event.preventDefault();
              event.stopPropagation();
              deleteSelected();
              return;
            }
            if (event.key !== "Escape" || (points.length === 0 && !dragRef.current && tool === "select")) return;
            event.preventDefault();
            event.stopPropagation();
            if (points.length === 0 && !dragRef.current) changeTool("select");
            else clearInteraction();
          }}
        >
          <rect width={view.width} height={view.height} fill="transparent" />
          <SketchGrid view={view} stepMm={gridStepMm} palette={palette} />
          <g fill="none" strokeLinecap="round" strokeLinejoin="round" pointerEvents="none">
            <SketchPatternMarks copies={copies} view={view} color={palette.entity} />
            {entities.map((entity, index) => (
              <g key={entity.id} stroke={entity === selected ? palette.active : palette.entity}
                strokeWidth={entity === selected ? 2.5 : 1.7} strokeDasharray={entity.construction ? "5 4" : undefined}>
                <SketchMark shape={shapes[index]} view={view} />
              </g>
            ))}
            <g stroke={palette.active} strokeWidth={1.5}>
              {preview ? (
                <g strokeDasharray="5 4"><SketchMark shape={sketchShape(preview)} view={view} /></g>
              ) : points.length > 0 ? (
                <polyline strokeDasharray="5 4" points={screenPolyline(hover ? [...points, hover.point] : points, view)} />
              ) : null}
              {points.map((point, index) => {
                const [cx, cy] = sketchToScreen(point, view);
                return <circle key={index} cx={cx} cy={cy} r={3} />;
              })}
              {selectedControls.map(({ id, point }) => {
                const [x, y] = sketchToScreen(point, view);
                return <rect key={id} x={x - 3} y={y - 3} width={6} height={6} fill={palette.background} />;
              })}
              {snapMarker && <rect x={snapMarker[0] - 5} y={snapMarker[1] - 5} width={10} height={10}
                stroke={hover?.kind === "endpoint" ? palette.endpoint : palette.active} />}
            </g>
          </g>
        </svg>
      </div>
      <div style={{ display: "grid", gap: 6, padding: "6px 8px", maxHeight: "45%", overflow: "auto",
        background: "var(--bg-hud)", color: "var(--text-primary, CanvasText)", fontSize: 12 }}>
        <div style={CONTROLS_STYLE}>
          <div role="group" aria-label={t("modeling.sketch.tools")} style={CONTROLS_STYLE}>
            {(Object.entries(TOOLS) as [SketchTool, string][]).map(([id, label]) => (
              <button key={id} type="button" className={`pill-btn${tool === id ? " active" : ""}`}
                aria-pressed={tool === id} onClick={() => changeTool(id)}>{t(label)}</button>
            ))}
          </div>
          <button type="button" className="pill-btn" onClick={() => {
            setCamera(DEFAULT_CAMERA);
            setHover(null);
          }}>{t("modeling.sketch.resetView")}</button>
          <output aria-label={t("modeling.sketch.dof.label")} data-dof={dof.degreesOfFreedom} data-status={dof.status}>
            {dof.label}
          </output>
          <span id={promptId} role="status">
            {feedback ? t(feedback) : t(tool === "select" ? "modeling.sketch.editControls" : DRAW_PROMPTS[tool][points.length])}
          </span>
          {hasUnavailableCurve && <span>{t("modeling.sketch.unavailableCurves")}</span>}
        </div>
        {tool === "select" && selected && (
          <div key={selected.id} aria-label={t("modeling.sketch.selectedProperties")} role="group" style={CONTROLS_STYLE}>
            <strong>{t(ENTITY_LABELS[selected.kind])} · {selected.id}</strong>
            <button type="button" className="pill-btn" onClick={deleteSelected}>{t("modeling.sketch.deleteEntity")}</button>
            {getSketchControls(selected, resolvedLocale).map((control) => {
              if (control.id === "radius" && selected.kind === "circle") {
                return dimension ? null : <NumberField key={control.id} label={t("modeling.sketch.radiusMm")} value={selected.radius_mm}
                  onCommit={(radius) => {
                    if (radius > 0) commitEntity(selected, editSketchControl(selected, control.id,
                      [selected.center_mm[0] + radius, selected.center_mm[1]], constraints));
                  }} />;
              }
              return ([0, 1] as const).map((axis) => (
                <NumberField key={`${control.id}:${axis}`} label={t("modeling.sketch.axisMm", { label: control.label, axis: axis === 0 ? "X" : "Y" })}
                  value={control.point[axis]} onCommit={(value) => {
                    const point: Vec2 = axis === 0 ? [value, control.point[1]] : [control.point[0], value];
                    commitEntity(selected, editSketchControl(selected, control.id, point, constraints));
                  }} />
              ));
            })}
            {getSketchConstraintKinds(selected).map((kind) => {
              const active = hasSketchConstraint(selected, constraints, kind);
              return (
                <button key={kind} type="button" className={`pill-btn${active ? " active" : ""}`}
                  aria-pressed={active}
                  title={kind === "coincident" ? t("modeling.sketch.coincidentHint") : undefined}
                  onClick={() => {
                    const next = toggleSketchConstraint(data, selected.id, kind);
                    if (next === data) {
                      setFeedback(kind === "coincident" ? "modeling.sketch.feedback.noEndpoints" : "modeling.sketch.feedback.failedConstraint");
                    } else {
                      setFeedback(null);
                      onChange(next);
                    }
                  }}>{t(CONSTRAINTS[kind])}</button>
              );
            })}
            {dimension?.value.binding === "literal" && dimension.value.dimension === "length" && dimension.value.unit === "mm" && (
              <NumberField label={dimensionLabel} value={dimension.value.value}
                onCommit={(value) => {
                  const next = updateSketchDimension(data, selected.id, value);
                  if (next !== data) onChange(next);
                }} />
            )}
          </div>
        )}
      </div>
    </section>
  );
}
