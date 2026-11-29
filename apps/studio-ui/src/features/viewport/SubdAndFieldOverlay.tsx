import { useState, type CSSProperties } from "react";
import { experimentalTracksEnabled } from "../../core/session/experimentalTracks.ts";
import {
  dragSubdVertexHandle,
  evaluateTpmsPreviewSample,
  setSubdEdgeSharpness,
  setSubdVertexCreaseWeight,
  updateTpmsFieldPreview,
  type SubdFieldViewportState,
} from "./subdFieldViewportModel.ts";

export interface SubdAndFieldOverlayProps {
  readonly state: SubdFieldViewportState;
  readonly onChangeState: (next: SubdFieldViewportState) => void;
  readonly onCommitSubdPatch?: (state: SubdFieldViewportState) => void;
}

const MODE_OPTIONS: readonly {
  readonly value: SubdFieldViewportState["mode"];
  readonly label: string;
}[] = [
  { value: "brep_only", label: "B-Rep" },
  { value: "subd_cage", label: "SubD Cage" },
  { value: "hybrid_field", label: "Hybrid SDF Field" },
];

const TPMS_VARIANTS: readonly {
  readonly value: SubdFieldViewportState["fieldPreview"]["variant"];
  readonly label: string;
}[] = [
  { value: "gyroid", label: "Gyroid" },
  { value: "schwarz_p", label: "Schwarz P" },
  { value: "diamond", label: "Diamond" },
  { value: "lidinoid", label: "Lidinoid" },
];

type CoordinateAxis = 0 | 1 | 2;
const COORDINATE_LABELS = ["X", "Y", "Z"] as const;
const NUDGE_STEP_MM = 0.5;

const OVERLAY_STYLES: Record<string, CSSProperties> = {
  container: {
    left: "12px",
    right: "auto",
    top: "56px",
    bottom: "auto",
    width: "min(390px, calc(100% - 24px))",
    maxHeight: "calc(100% - 70px)",
    overflowY: "auto",
  },
  section: {
    display: "flex",
    flexDirection: "column",
    alignItems: "stretch",
    gap: "6px",
    width: "100%",
    background: "var(--bg-hud)",
    border: "1px solid var(--border-default)",
    color: "var(--text-primary)",
  },
  modeGroup: {
    display: "flex",
    gap: "3px",
    padding: "3px",
    borderRadius: "var(--radius-sm)",
    background: "var(--bg-surface-2)",
    border: "1px solid var(--border-subtle)",
  },
  modeButton: {
    flex: 1,
    justifyContent: "center",
    paddingInline: "6px",
    fontSize: "11px",
  },
  control: {
    width: "100%",
    padding: "3px 6px",
    borderRadius: "var(--radius-xs)",
    border: "1px solid var(--border-default)",
    background: "var(--bg-input)",
    color: "var(--text-primary)",
    fontSize: "11.5px",
    boxSizing: "border-box",
  },
  fieldLabel: {
    gap: "2px",
    fontSize: "10.5px",
    color: "var(--text-secondary)",
  },
  rangeLabel: {
    gap: "3px",
    color: "var(--text-secondary)",
  },
  rowBetween: {
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: "8px",
  },
  mutedHint: {
    color: "var(--text-secondary)",
    fontSize: "11px",
  },
  coordGrid: {
    display: "grid",
    gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
    gap: "5px",
  },
  nudgeRow: {
    display: "flex",
    alignItems: "center",
    gap: "4px",
  },
  nudgeLabel: {
    fontSize: "10.5px",
    color: "var(--text-secondary)",
    marginRight: "2px",
  },
  nudgePair: {
    display: "inline-flex",
    gap: "2px",
  },
  creaseDivider: {
    display: "flex",
    flexDirection: "column",
    gap: "5px",
    borderTop: "1px solid var(--border-default)",
    paddingTop: "6px",
  },
  sharpnessRow: {
    display: "grid",
    gridTemplateColumns: "minmax(0, 1fr) 1.6fr 34px",
    gap: "6px",
    alignItems: "center",
    fontSize: "10.5px",
    color: "var(--text-secondary)",
  },
  fieldGrid: {
    display: "grid",
    gridTemplateColumns: "1.1fr 0.9fr",
    gap: "6px",
  },
  toggleHeading: {
    display: "inline-flex",
    alignItems: "center",
    gap: "6px",
    fontWeight: 600,
    fontSize: "12px",
    color: "var(--text-primary)",
  },
  checkboxLabel: {
    display: "inline-flex",
    alignItems: "center",
    gap: "6px",
    fontSize: "11px",
    color: "var(--text-secondary)",
  },
  accentInput: {
    accentColor: "var(--accent-primary)",
  },
};

function finiteNumber(value: string): number | null {
  if (value.trim() === "") return null;
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : null;
}

export function SubdAndFieldOverlay({
  state,
  onChangeState,
  onCommitSubdPatch,
}: SubdAndFieldOverlayProps) {
  const selectedVertex = state.vertices.find((vertex) => vertex.vertexIndex === state.selectedVertexIndex) ?? null;
  const selectedVertexIndex = selectedVertex?.vertexIndex ?? null;
  const [periodDraft, setPeriodDraft] = useState<string | null>(null);
  const [activeEdgeId, setActiveEdgeId] = useState(() => state.creases[0]?.edgeId ?? "");

  const incidentCreases =
    selectedVertexIndex === null
      ? []
      : state.creases.filter((edge) => edge.v0 === selectedVertexIndex || edge.v1 === selectedVertexIndex);
  const selectedEdgeOptions = incidentCreases.length > 0 ? incidentCreases : state.creases;
  const activeEdge = selectedEdgeOptions.find((edge) => edge.edgeId === activeEdgeId) ?? selectedEdgeOptions[0] ?? null;

  const publishSubdState = (next: SubdFieldViewportState) => {
    if (next === state) return;
    onChangeState(next);
    onCommitSubdPatch?.(next);
  };

  const selectMode = (mode: SubdFieldViewportState["mode"]) => {
    onChangeState({ ...state, mode });
  };

  const selectVertex = (vertexIndex: number) => {
    onChangeState({
      ...state,
      selectedVertexIndex: vertexIndex,
      vertices: state.vertices.map((vertex) => {
        const selected = vertex.vertexIndex === vertexIndex;
        return vertex.selected === selected ? vertex : { ...vertex, selected };
      }),
    });
  };

  const nudgeVertex = (axis: CoordinateAxis, amountMm: number) => {
    if (selectedVertexIndex === null) return;
    const delta: [number, number, number] = [0, 0, 0];
    delta[axis] = amountMm;
    publishSubdState(dragSubdVertexHandle(state, selectedVertexIndex, delta));
  };

  const setCreaseWeight = (weight: number) => {
    if (selectedVertexIndex === null) return;
    publishSubdState(setSubdVertexCreaseWeight(state, selectedVertexIndex, weight));
  };

  const updateField = (patch: Partial<SubdFieldViewportState["fieldPreview"]>) => {
    onChangeState(updateTpmsFieldPreview(state, patch));
  };

  const commitPeriod = () => {
    if (periodDraft === null) return;
    const periodMm = finiteNumber(periodDraft);
    if (periodMm === null) {
      setPeriodDraft(null);
      return;
    }
    updateField({ periodMm: Math.max(0.5, periodMm) });
    setPeriodDraft(null);
  };

  const samplePoint = selectedVertex?.positionMm ?? ([0, 0, 0] as const);
  const fieldSample = evaluateTpmsPreviewSample(
    state.fieldPreview.variant,
    samplePoint,
    state.fieldPreview.periodMm,
  );

  if (!experimentalTracksEnabled()) return null;

  return (
    <div className="viewport-hud-sliders" style={OVERLAY_STYLES.container}>
      <section className="hud-slider-card" style={OVERLAY_STYLES.section} aria-label="SubD 与场预览控制">
        <div role="group" aria-label="视口显示模式" style={OVERLAY_STYLES.modeGroup}>
          {MODE_OPTIONS.map((option) => (
            <button
              key={option.value}
              type="button"
              aria-pressed={state.mode === option.value}
              className={`hud-seg-btn${state.mode === option.value ? " is-active" : ""}`}
              style={OVERLAY_STYLES.modeButton}
              onClick={() => selectMode(option.value)}
            >
              {option.label}
            </button>
          ))}
        </div>
      </section>

      <section className="hud-slider-card" style={OVERLAY_STYLES.section} aria-label="SubD 控制笼手柄">
        <span className="hud-slider-title">SubD Control Cage</span>

        {state.vertices.length > 0 ? (
          <label className="field-label" style={OVERLAY_STYLES.fieldLabel}>
            Control vertex
            <select
              value={selectedVertexIndex === null ? "" : String(selectedVertexIndex)}
              style={OVERLAY_STYLES.control}
              aria-label="选择 SubD 控制顶点"
              onChange={(event) => {
                const vertexIndex = Number(event.target.value);
                if (Number.isFinite(vertexIndex)) selectVertex(vertexIndex);
              }}
            >
              <option value="" disabled>
                Select a handle
              </option>
              {state.vertices.map((vertex) => (
                <option key={vertex.vertexIndex} value={vertex.vertexIndex}>
                  V{vertex.vertexIndex} · {vertex.positionMm.map((value) => value.toFixed(2)).join(", ")} mm
                </option>
              ))}
            </select>
          </label>
        ) : (
          <span style={OVERLAY_STYLES.mutedHint}>No control vertices in this object</span>
        )}

        {selectedVertex ? (
          <>
            <div style={OVERLAY_STYLES.coordGrid}>
              {COORDINATE_LABELS.map((label, axis) => (
                <label key={label} className="field-label" style={OVERLAY_STYLES.fieldLabel}>
                  {label}
                  <input
                    type="text"
                    value={selectedVertex.positionMm[axis].toFixed(2)}
                    aria-label={`顶点 V${selectedVertex.vertexIndex} ${label} 坐标（毫米）`}
                    style={OVERLAY_STYLES.control}
                    readOnly
                  />
                </label>
              ))}
            </div>

            <div style={OVERLAY_STYLES.nudgeRow} aria-label="顶点坐标微调">
              <span style={OVERLAY_STYLES.nudgeLabel}>Nudge</span>
              {COORDINATE_LABELS.map((label, axis) => (
                <span key={label} style={OVERLAY_STYLES.nudgePair}>
                  <button
                    type="button"
                    className="icon-ghost-btn"
                    onClick={() => nudgeVertex(axis as CoordinateAxis, -NUDGE_STEP_MM)}
                    aria-label={`沿 ${label} 轴减少 ${NUDGE_STEP_MM} 毫米`}
                  >
                    −{label}
                  </button>
                  <button
                    type="button"
                    className="icon-ghost-btn"
                    onClick={() => nudgeVertex(axis as CoordinateAxis, NUDGE_STEP_MM)}
                    aria-label={`沿 ${label} 轴增加 ${NUDGE_STEP_MM} 毫米`}
                  >
                    +{label}
                  </button>
                </span>
              ))}
            </div>

            <label className="field-label" style={OVERLAY_STYLES.rangeLabel}>
              <span style={OVERLAY_STYLES.rowBetween}>
                <span>Crease weight</span>
                <span className="hud-slider-val">{selectedVertex.creaseWeight.toFixed(1)}</span>
              </span>
              <input
                type="range"
                min={0}
                max={10}
                step={0.1}
                value={selectedVertex.creaseWeight}
                style={OVERLAY_STYLES.accentInput}
                aria-label={`顶点 V${selectedVertex.vertexIndex} crease weight`}
                onChange={(event) => setCreaseWeight(Number(event.target.value))}
              />
            </label>
          </>
        ) : (
          <span style={OVERLAY_STYLES.mutedHint}>Select a handle to inspect coordinates</span>
        )}

        {state.creases.length > 0 && (
          <div style={OVERLAY_STYLES.creaseDivider}>
            <label className="field-label" style={OVERLAY_STYLES.fieldLabel}>
              {incidentCreases.length > 0 ? "Incident crease edges" : "Crease edge"}
              <select
                value={activeEdge?.edgeId ?? ""}
                style={OVERLAY_STYLES.control}
                aria-label="选择 crease edge"
                onChange={(event) => setActiveEdgeId(event.target.value)}
              >
                {selectedEdgeOptions.map((edge) => (
                  <option key={edge.edgeId} value={edge.edgeId}>
                    E {edge.edgeId} · V{edge.v0}–V{edge.v1}
                  </option>
                ))}
              </select>
            </label>
            {activeEdge && (
              <label key={activeEdge.edgeId} style={OVERLAY_STYLES.sharpnessRow}>
                <span title={activeEdge.edgeId}>Sharpness</span>
                <input
                  type="range"
                  min={0}
                  max={10}
                  step={0.1}
                  value={activeEdge.sharpness}
                  style={OVERLAY_STYLES.accentInput}
                  aria-label={`边 ${activeEdge.edgeId} sharpness`}
                  onChange={(event) => publishSubdState(setSubdEdgeSharpness(state, activeEdge.edgeId, Number(event.target.value)))}
                />
                <span className="hud-slider-val">{activeEdge.sharpness.toFixed(1)}</span>
              </label>
            )}
          </div>
        )}
      </section>

      <section className="hud-slider-card" style={OVERLAY_STYLES.section} aria-label="TPMS 场预览">
        <div style={OVERLAY_STYLES.rowBetween}>
          <label style={OVERLAY_STYLES.toggleHeading}>
            <input
              type="checkbox"
              checked={state.fieldPreview.enabled}
              style={OVERLAY_STYLES.accentInput}
              onChange={(event) => updateField({ enabled: event.target.checked })}
            />
            TPMS field preview
          </label>
          <span className="hud-slider-val" title="Sample at selected handle or origin">
            f(p) {fieldSample.toFixed(3)}
          </span>
        </div>

        <div style={OVERLAY_STYLES.fieldGrid}>
          <label className="field-label" style={OVERLAY_STYLES.fieldLabel}>
            Variant
            <select
              value={state.fieldPreview.variant}
              style={OVERLAY_STYLES.control}
              aria-label="TPMS variant"
              onChange={(event) => {
                const variant = TPMS_VARIANTS.some((option) => option.value === event.target.value)
                  ? (event.target.value as SubdFieldViewportState["fieldPreview"]["variant"])
                  : "gyroid";
                updateField({ variant });
              }}
            >
              {TPMS_VARIANTS.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </label>
          <label className="field-label" style={OVERLAY_STYLES.fieldLabel}>
            Period (mm)
            <input
              type="number"
              min={0.5}
              step={0.5}
              value={periodDraft ?? String(state.fieldPreview.periodMm)}
              style={OVERLAY_STYLES.control}
              aria-label="TPMS period in millimeters"
              onChange={(event) => setPeriodDraft(event.target.value)}
              onBlur={commitPeriod}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  commitPeriod();
                }
              }}
            />
          </label>
        </div>

        <label className="field-label" style={OVERLAY_STYLES.rangeLabel}>
          <span style={OVERLAY_STYLES.rowBetween}>
            <span>Iso level</span>
            <span className="hud-slider-val">{state.fieldPreview.isoLevel.toFixed(2)}</span>
          </span>
          <input
            type="range"
            min={-1}
            max={1}
            step={0.01}
            value={state.fieldPreview.isoLevel}
            style={OVERLAY_STYLES.accentInput}
            aria-label="TPMS iso level"
            onChange={(event) => updateField({ isoLevel: Number(event.target.value) })}
          />
        </label>

        <label style={OVERLAY_STYLES.checkboxLabel}>
          <input
            type="checkbox"
            checked={state.fieldPreview.blendBrepDepth}
            style={OVERLAY_STYLES.accentInput}
            onChange={(event) => updateField({ blendBrepDepth: event.target.checked })}
          />
          Blend B-Rep depth
        </label>
      </section>
    </div>
  );
}
