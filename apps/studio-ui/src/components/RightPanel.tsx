import { memo, useState } from "react";
import { loadWorkbenchUiPrefs, updateWorkbenchUiPrefs } from "../core/layout/workbenchPrefsStore.ts";
import { MATERIAL_PRESETS } from "../data/demoWorkbenchState.ts";
import type {
  DesignContract,
  DiagnosticsReport,
  MaterialPreset,
  SceneMeshPayload,
  SelectionTarget,
} from "../types/scene.ts";
import type { CanonicalGraph, GraphPatch, ParameterDef } from "../types/graphIr.ts";
import type { DecodedCompactScene } from "../sync/cms2Decoder.ts";
import { countSceneFacesWithoutUnpack } from "../features/viewport/cms2ViewportAdapter.ts";
import type { VerificationReport } from "../types/verification.ts";
import { massGramsFromVolume } from "../sync/materialAnnotation.ts";
import { computeEnvelopeStatus } from "../utils/metrics.ts";
import { FeaturePropertyInspector } from "../features/feature-tree/FeaturePropertyInspector.tsx";
import { ExplainModelPanel } from "../features/feature-tree/ExplainModelPanel.tsx";
import { ValidationPanel } from "../features/validation/ValidationPanel.tsx";
import type { ValidationJumpTarget } from "../features/validation/validationPanelModel.ts";
import { geometryAvailabilityBadge } from "../hooks/quickFeatureOutcome.ts";
import { CadIcon } from "../ui/icons/CadIcons.tsx";
import { WorkbenchTabPanel, WorkbenchTabs } from "./WorkbenchTabs.tsx";

const RIGHT_TABS = [
  { id: "properties", label: "属性检查" },
] as const;

const PROPERTY_SUB_TABS = [
  { id: "geometry", label: "选中与指标" },
  { id: "material", label: "材料与工艺" },
] as const;

type PropertySubTab = (typeof PROPERTY_SUB_TABS)[number]["id"];

export type RightWorkbenchTab = (typeof RIGHT_TABS)[number]["id"];

export interface RightPanelProps {
  readonly activeTab: RightWorkbenchTab | null;
  readonly onSelectTab: (tab: RightWorkbenchTab) => void;
  readonly embedded?: boolean;
  readonly compilePending?: boolean;
  readonly contract: DesignContract | null;
  readonly verificationReport: VerificationReport;
  readonly diagnosticsReport: DiagnosticsReport;
  readonly sceneMesh: SceneMeshPayload;
  readonly compactScene?: DecodedCompactScene | null;
  readonly selectedMaterial: MaterialPreset;
  readonly onSelectMaterial: (material: MaterialPreset) => void;
  readonly selectedTarget?: SelectionTarget;
  readonly selectedCount?: number;
  readonly graphIr?: CanonicalGraph | null;
  readonly selectedNodeId?: string | null;
  readonly onRenameNode?: (nodeId: string, name: string) => void;
  readonly onSetNodeSuppressed?: (nodeId: string, suppressed: boolean) => void;
  readonly onUpsertParameter?: (value: ParameterDef) => void;
  readonly onEmitGraphPatch?: (patch: GraphPatch) => void;
  readonly onFocusSource?: () => void;
  readonly onTagSelected?: () => void;
  readonly onJumpToViolation?: (target: ValidationJumpTarget) => void;
}

/**
 * Unified Context-Aware Right Inspector.
 * - Eliminates the duplicate right Assembly tab (moved into Left Assembly Navigator)
 * - Eliminates the redundant right Export tab (moved into ExportDeliverablesModal & File menu)
 * - Displays selected Feature Node parameters/lineage OR selected Face/Edge topology metadata
 */
export const RightPanel = memo(function RightPanel({
  activeTab,
  onSelectTab,
  embedded = false,
  compilePending = false,
  contract,
  verificationReport,
  diagnosticsReport,
  sceneMesh,
  compactScene = null,
  selectedMaterial,
  onSelectMaterial,
  selectedTarget = null,
  selectedCount = 0,
  graphIr = null,
  selectedNodeId = null,
  onRenameNode,
  onSetNodeSuppressed,
  onUpsertParameter,
  onEmitGraphPatch,
  onFocusSource,
  onTagSelected,
  onJumpToViolation,
}: RightPanelProps) {
  const [propertySubTab, setPropertySubTab] = useState<PropertySubTab>(() => loadWorkbenchUiPrefs().propertySubTab);
  const selectPropertySubTab = (tab: PropertySubTab) => {
    setPropertySubTab(tab);
    updateWorkbenchUiPrefs({ propertySubTab: tab });
  };

  const effectiveFaceCount = countSceneFacesWithoutUnpack(
    sceneMesh,
    compactScene,
    diagnosticsReport.metrics.face_count,
  );
  const metrics = diagnosticsReport.metrics;
  const hasValidGeometry = effectiveFaceCount > 0 && metrics.volume_mm3 > 0;
  const volumeCm3 = metrics.volume_mm3 / 1000;
  const massGrams = massGramsFromVolume(metrics.volume_mm3, selectedMaterial.density_g_cm3);
  const envelope = contract
    ? computeEnvelopeStatus(metrics.bbox_mm, contract.keep_in_bbox_mm)
    : null;
  const estimatedUnitCostUsd =
    14.5 + volumeCm3 * 0.12 * (100 / selectedMaterial.machinability_index);

  const selectedGraphNode = graphIr && selectedNodeId ? graphIr.nodes[selectedNodeId] ?? null : null;

  return (
    <div className={embedded ? "panel-embedded" : "panel panel-right workbench-side"} aria-label="属性检查">
      {!embedded && (
        <WorkbenchTabs
          prefix="right"
          label="属性检查"
          tabs={RIGHT_TABS}
          active={activeTab ?? "properties"}
          onSelect={onSelectTab}
          className="workbench-side-tabs"
        />
      )}

      <WorkbenchTabPanel prefix="right" id="properties" active={activeTab === "properties"} className="workbench-side-tabpanel">
        <WorkbenchTabs
          prefix="right-props-sub"
          label="属性子视图"
          tabs={PROPERTY_SUB_TABS}
          active={propertySubTab}
          onSelect={selectPropertySubTab}
          className="panel-subtabs"
          tabClassName={(_tab, active) => `panel-subtab${active ? " is-active" : ""}`}
        />

        <WorkbenchTabPanel
          prefix="right-props-sub"
          id="geometry"
          active={propertySubTab === "geometry"}
          className="panel-subtabpanel"
        >
          {/* Context card 1: Selected 3D Topology Entity */}
          {selectedTarget && (
            <section className="inspector-section inspector-context-card" aria-label="选中几何拓扑属性">
              <div className="card-header">
                <span className="card-title">
                  {selectedTarget.kind === "face" ? "选中实体面" : "选中拓扑边"}
                </span>
                <span className="mini-badge">
                  {selectedCount > 1 ? `共选中 ${selectedCount} 项` : selectedTarget.kind.toUpperCase()}
                </span>
              </div>
              <dl className="contract-grid compact">
                <div>
                  <dt>部位编号</dt>
                  <dd>
                    <code>{selectedTarget.kind === "face" ? selectedTarget.face.face_id : selectedTarget.edge.edge_id}</code>
                  </dd>
                </div>
                <div>
                  <dt>几何形状</dt>
                  <dd>{selectedTarget.kind === "face" ? selectedTarget.face.surface_type : selectedTarget.edge.curve_type}</dd>
                </div>
                <div>
                  <dt>功能标记</dt>
                  <dd>
                    {(selectedTarget.kind === "face"
                      ? selectedTarget.face.provenance_tags
                      : selectedTarget.edge.provenance_tags
                    ).join(", ") || "无"}
                  </dd>
                </div>
                <div>
                  <dt>代码行号</dt>
                  <dd>
                    L{selectedTarget.kind === "face"
                      ? `${selectedTarget.face.ast_span.start_line}..${selectedTarget.face.ast_span.end_line}`
                      : `${selectedTarget.edge.ast_span.start_line}..${selectedTarget.edge.ast_span.end_line}`}
                  </dd>
                </div>
              </dl>
              <div className="pill-group inspector-inline-actions">
                {onFocusSource && (
                  <button type="button" className="pill-btn" onClick={onFocusSource}>
                    <CadIcon name="code" size={12} />
                    <span>查看对应代码 (F12)</span>
                  </button>
                )}
                {onTagSelected && (
                  <button type="button" className="pill-btn" onClick={onTagSelected}>
                    <CadIcon name="tag" size={12} />
                    <span>标记名称</span>
                  </button>
                )}
              </div>
            </section>
          )}

          {/* Part-level mass & verification metrics — kept above the fold */}
          <section className="inspector-section">
            <div className="card-header">
              <span className="card-title">零件质量与验证</span>
              <span
                className={`badge ${
                  compilePending || diagnosticsReport.status === "error" || !metrics.watertight
                    ? "badge-err"
                    : metrics.kernel_authoritative === false
                      ? "badge-warn"
                      : "badge-ok"
                }`}
              >
                {geometryAvailabilityBadge({
                  pending: compilePending,
                  faceCount: effectiveFaceCount,
                  diagnosticsStatus: diagnosticsReport.status,
                  watertight: metrics.watertight,
                  kernelAuthoritative: metrics.kernel_authoritative,
                })}
              </span>
            </div>

            <div className="kpi-grid inspector-kpi-grid">
              <div className="kpi-box">
                <span className="kpi-label">净体积</span>
                <strong className="kpi-value">
                  {volumeCm3.toFixed(2)}
                  <span className="kpi-unit"> cm³</span>
                </strong>
                <span className="kpi-sub tabular-nums">{metrics.volume_mm3.toFixed(0)} mm³</span>
              </div>
              <div className="kpi-box">
                <span className="kpi-label">估算质量</span>
                <strong className="kpi-value">
                  {massGrams.toFixed(1)}
                  <span className="kpi-unit"> g</span>
                </strong>
                <span className="kpi-sub tabular-nums">{(massGrams / 1000).toFixed(3)} kg</span>
              </div>
              <div className="kpi-box">
                <span className="kpi-label">预估单件加工</span>
                <strong className="kpi-value">
                  {hasValidGeometry ? `$${estimatedUnitCostUsd.toFixed(1)}` : "—"}
                </strong>
                <span className="kpi-sub">
                  {hasValidGeometry
                    ? (contract?.manufacturing_method ??
                      (verificationReport.overall_status !== "UNKNOWN"
                        ? verificationReport.overall_status
                        : "默认工艺估算"))
                    : "待生成有效实体"}
                </span>
              </div>
              <div className="kpi-box">
                <span className="kpi-label">表面与边线</span>
                <strong className="kpi-value">
                  {metrics.face_count}
                  <span className="kpi-unit"> 面</span> / {metrics.edge_count}
                  <span className="kpi-unit"> 边</span>
                </strong>
                <span className="kpi-sub tabular-nums">
                  {typeof metrics.open_edge_count === "number"
                    ? `未闭合边: ${metrics.open_edge_count}`
                    : "表面结构正常"}
                </span>
              </div>
            </div>

            {envelope ? (
              <div className="envelope-meter">
                <div className="envelope-meter-header">
                  <span>
                    允许空间占用率
                    {envelope.isExceeded ? "（已超出范围）" : ""}
                  </span>
                  <span className="tabular-nums">
                    {envelope.bboxSizeX.toFixed(1)} × {envelope.bboxSizeY.toFixed(1)} ×{" "}
                    {envelope.bboxSizeZ.toFixed(1)} mm ({envelope.envelopeRatio}%)
                  </span>
                </div>
                <div className="progress-track">
                  <div
                    className={`progress-fill ${envelope.isExceeded ? "over" : "normal"}`}
                    style={{ width: `${envelope.barWidthPercent}%` }}
                  />
                </div>
              </div>
            ) : (
              <div className="envelope-meter is-empty">
                <div className="envelope-meter-header">
                  <span>允许空间范围</span>
                  <span className="muted-text">暂未设置设计要求</span>
                </div>
              </div>
            )}
            <ValidationPanel report={verificationReport} graph={graphIr} onJump={onJumpToViolation} />
          </section>

          {/* Context card 2: Selected Parametric Feature Lineage & Collapsible Parameter Editor */}
          {graphIr && selectedGraphNode && onEmitGraphPatch && (
            <>
              <ExplainModelPanel
                graph={graphIr}
                nodeId={selectedNodeId}
                contract={contract}
              />
              <details className="inspector-params-details">
                <summary className="inspector-params-summary">
                  <span style={{ flex: 1, minWidth: 0 }}>
                    特征属性与参数 · {selectedGraphNode.name || selectedGraphNode.id}
                  </span>
                  <span className="mini-badge">
                    {Object.keys(graphIr.parameters).length} 参数
                  </span>
                </summary>
                <FeaturePropertyInspector
                  graph={graphIr}
                  node={selectedGraphNode}
                  onRenameNode={onRenameNode}
                  onSetNodeSuppressed={onSetNodeSuppressed}
                  onUpsertParameter={onUpsertParameter}
                  onEmitPatch={onEmitGraphPatch}
                />
              </details>
            </>
          )}
        </WorkbenchTabPanel>

        <WorkbenchTabPanel
          prefix="right-props-sub"
          id="material"
          active={propertySubTab === "material"}
          className="panel-subtabpanel"
        >
          <section className="inspector-section">
            <div className="card-header">
              <span className="card-title">材料与工艺属性</span>
              <span className="mini-badge">{contract?.interfaces.length ?? 0} 接口</span>
            </div>
            <label className="field-label" htmlFor="material-select">
              零件材料
            </label>
            <select
              id="material-select"
              className="select-input"
              value={selectedMaterial.id}
              onChange={(e) => {
                const next = MATERIAL_PRESETS.find((m) => m.id === e.target.value);
                if (next) {
                  onSelectMaterial(next);
                }
              }}
            >
              {MATERIAL_PRESETS.map((mat) => (
                <option key={mat.id} value={mat.id}>
                  {mat.id} — {mat.name}
                </option>
              ))}
            </select>
            <dl className="contract-grid compact">
              <div>
                <dt>密度</dt>
                <dd>{selectedMaterial.density_g_cm3} g/cm³</dd>
              </div>
              <div>
                <dt>屈服强度</dt>
                <dd>{selectedMaterial.yield_strength_mpa} MPa</dd>
              </div>
              <div>
                <dt>可加工性指数</dt>
                <dd>{selectedMaterial.machinability_index} / 100</dd>
              </div>
              <div>
                <dt>轴向设计载荷</dt>
                <dd>
                  {(() => {
                    const contractLoad = contract?.loads[0];
                    if (contractLoad) {
                      return `${contractLoad.magnitude} ${contractLoad.unit}`;
                    }
                    const paramLoad = graphIr?.parameters?.axial_load;
                    if (paramLoad?.value.type === "quantity") {
                      const unit = "unit" in paramLoad.value.value && paramLoad.value.value.unit
                        ? paramLoad.value.value.unit
                        : "N";
                      return `${paramLoad.value.value.value} ${unit}`;
                    }
                    if (paramLoad && (paramLoad.value.type === "int" || paramLoad.value.type === "scalar")) {
                      return `${paramLoad.value.value} N`;
                    }
                    return "暂未设置";
                  })()}
                </dd>
              </div>
              <div>
                <dt>配合公差</dt>
                <dd>
                  {contract
                    ? contract.interfaces.map((item) => item.tolerance ?? item.interface_id).join(" · ") || "无"
                    : "暂未设置设计要求"}
                </dd>
              </div>
            </dl>
          </section>
        </WorkbenchTabPanel>
      </WorkbenchTabPanel>
    </div>
  );
});
