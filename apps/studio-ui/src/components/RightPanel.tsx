import { memo, useState } from "react";
import { loadWorkbenchUiPrefs, updateWorkbenchUiPrefs } from "../core/layout/workbenchPrefsStore.ts";
import { useI18n } from "../core/i18n/i18nContext.tsx";
import { MATERIAL_PRESETS, resolveMaterialDisplayName } from "../data/demoWorkbenchState.ts";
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
import { CadIcon } from "../ui/icons/CadIcons.tsx";
import { WorkbenchTabPanel, WorkbenchTabs } from "./WorkbenchTabs.tsx";

const RIGHT_TABS = [
  { id: "properties", labelKey: "common.rightPanel.properties" },
] as const;

const PROPERTY_SUB_TABS = [
  { id: "geometry", labelKey: "common.rightPanel.geometry" },
  { id: "material", labelKey: "common.rightPanel.material" },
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
  const { t, resolvedLocale, formatNumber } = useI18n();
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
  const geometryBadgeKey = compilePending
    ? "common.rightPanel.compiling"
    : effectiveFaceCount <= 0
      ? "common.rightPanel.noModel"
      : diagnosticsReport.status === "error"
        ? "common.rightPanel.featureInactive"
        : metrics.kernel_authoritative === false
          ? metrics.watertight ? "common.rightPanel.closedPreview" : "common.rightPanel.openPreview"
          : metrics.watertight ? "common.rightPanel.watertight" : "common.rightPanel.notWatertight";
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
    <div className={embedded ? "panel-embedded" : "panel panel-right workbench-side"} aria-label={t("common.rightPanel.properties")}>
      {!embedded && (
        <WorkbenchTabs
          prefix="right"
          label={t("common.rightPanel.properties")}
          tabs={RIGHT_TABS.map(({ id, labelKey }) => ({ id, label: t(labelKey) }))}
          active={activeTab ?? "properties"}
          onSelect={onSelectTab}
          className="workbench-side-tabs"
        />
      )}

      <WorkbenchTabPanel prefix="right" id="properties" active={activeTab === "properties"} className="workbench-side-tabpanel">
        <WorkbenchTabs
          prefix="right-props-sub"
          label={t("common.rightPanel.subViews")}
          tabs={PROPERTY_SUB_TABS.map(({ id, labelKey }) => ({ id, label: t(labelKey) }))}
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
            <section className="inspector-section inspector-context-card" aria-label={t("common.rightPanel.selectedTopology")}>
              <div className="card-header">
                <span className="card-title">
                  {selectedTarget.kind === "face" ? t("common.rightPanel.selectedFace") : t("common.rightPanel.selectedEdge")}
                </span>
                <span className="mini-badge">
                  {selectedCount > 1 ? t("common.rightPanel.selectedCount", { count: selectedCount }) : t(selectedTarget.kind === "face" ? "common.rightPanel.faceKind" : "common.rightPanel.edgeKind")}
                </span>
              </div>
              <dl className="contract-grid compact">
                <div>
                  <dt>{t("common.rightPanel.entityId")}</dt>
                  <dd>
                    <code>{selectedTarget.kind === "face" ? selectedTarget.face.face_id : selectedTarget.edge.edge_id}</code>
                  </dd>
                </div>
                <div>
                  <dt>{t("common.rightPanel.shape")}</dt>
                  <dd>{selectedTarget.kind === "face" ? selectedTarget.face.surface_type : selectedTarget.edge.curve_type}</dd>
                </div>
                <div>
                  <dt>{t("common.rightPanel.tags")}</dt>
                  <dd>
                    {(selectedTarget.kind === "face"
                      ? selectedTarget.face.provenance_tags
                      : selectedTarget.edge.provenance_tags
                    ).join(", ") || t("modeling.field.absent")}
                  </dd>
                </div>
                <div>
                  <dt>{t("common.rightPanel.sourceLines")}</dt>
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
                    <span>{t("common.rightPanel.focusSource")}</span>
                  </button>
                )}
                {onTagSelected && (
                  <button type="button" className="pill-btn" onClick={onTagSelected}>
                    <CadIcon name="tag" size={12} />
                    <span>{t("common.rightPanel.tagSelection")}</span>
                  </button>
                )}
              </div>
            </section>
          )}

          {/* Part-level mass & verification metrics — kept above the fold */}
          <section className="inspector-section">
            <div className="card-header">
              <span className="card-title">{t("common.rightPanel.massAndVerification")}</span>
              <span
                className={`badge ${
                  compilePending || diagnosticsReport.status === "error" || !metrics.watertight
                    ? "badge-err"
                    : metrics.kernel_authoritative === false
                      ? "badge-warn"
                      : "badge-ok"
                }`}
              >
                {t(geometryBadgeKey)}
              </span>
            </div>

            <div className="kpi-grid inspector-kpi-grid">
              <div className="kpi-box">
                <span className="kpi-label">{t("common.rightPanel.netVolume")}</span>
                <strong className="kpi-value">
                  {formatNumber(volumeCm3, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}
                  <span className="kpi-unit"> cm³</span>
                </strong>
                <span className="kpi-sub tabular-nums">
                  {formatNumber(metrics.volume_mm3, { maximumFractionDigits: 0 })} mm³
                </span>
              </div>
              <div className="kpi-box">
                <span className="kpi-label">{t("common.rightPanel.estimatedMass")}</span>
                <strong className="kpi-value">
                  {formatNumber(massGrams, { minimumFractionDigits: 1, maximumFractionDigits: 1 })}
                  <span className="kpi-unit"> g</span>
                </strong>
                <span className="kpi-sub tabular-nums">
                  {formatNumber(massGrams / 1000, { minimumFractionDigits: 3, maximumFractionDigits: 3 })} kg
                </span>
              </div>
              <div className="kpi-box">
                <span className="kpi-label">{t("common.rightPanel.estimatedUnitCost")}</span>
                <strong className="kpi-value">
                  {hasValidGeometry
                    ? `$${formatNumber(estimatedUnitCostUsd, { minimumFractionDigits: 1, maximumFractionDigits: 1 })}`
                    : "—"}
                </strong>
                <span className="kpi-sub">
                  {hasValidGeometry
                    ? (contract?.manufacturing_method ??
                      (verificationReport.overall_status !== "UNKNOWN"
                        ? verificationReport.overall_status
                        : t("common.rightPanel.defaultEstimate")))
                    : t("common.rightPanel.awaitingSolid")}
                </span>
              </div>
              <div className="kpi-box">
                <span className="kpi-label">{t("common.rightPanel.surfacesAndEdges")}</span>
                <strong className="kpi-value">
                  {t("common.rightPanel.faceAndEdgeCounts", {
                    faces: formatNumber(metrics.face_count),
                    edges: formatNumber(metrics.edge_count),
                  })}
                </strong>
                <span className="kpi-sub tabular-nums">
                  {typeof metrics.open_edge_count === "number"
                    ? t("common.rightPanel.openEdges", { count: formatNumber(metrics.open_edge_count) })
                    : t("common.rightPanel.closedSurface")}
                </span>
              </div>
            </div>

            {envelope ? (
              <div className="envelope-meter">
                <div className="envelope-meter-header">
                  <span>{t(envelope.isExceeded ? "common.rightPanel.envelopeExceeded" : "common.rightPanel.envelopeUsage")}</span>
                  <span className="tabular-nums">
                    {formatNumber(envelope.bboxSizeX, { minimumFractionDigits: 1, maximumFractionDigits: 1 })} ×{" "}
                    {formatNumber(envelope.bboxSizeY, { minimumFractionDigits: 1, maximumFractionDigits: 1 })} ×{" "}
                    {formatNumber(envelope.bboxSizeZ, { minimumFractionDigits: 1, maximumFractionDigits: 1 })} mm (
                    {formatNumber(envelope.envelopeRatio, { maximumFractionDigits: 1 })}%)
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
                  <span>{t("common.rightPanel.envelopeBounds")}</span>
                  <span className="muted-text">{t("common.leftPanel.noContract")}</span>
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
                    {t("common.rightPanel.featureParameters", { name: selectedGraphNode.name || selectedGraphNode.id })}
                  </span>
                  <span className="mini-badge">
                    {t("common.rightPanel.parameterCount", { count: formatNumber(Object.keys(graphIr.parameters).length) })}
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
              <span className="card-title">{t("common.rightPanel.materialProperties")}</span>
              <span className="mini-badge">
                {t("common.rightPanel.interfaceCount", { count: formatNumber(contract?.interfaces.length ?? 0) })}
              </span>
            </div>
            <label className="field-label" htmlFor="material-select">
              {t("common.rightPanel.partMaterial")}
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
                  {mat.id} — {resolveMaterialDisplayName(mat, resolvedLocale)}
                </option>
              ))}
            </select>
            <dl className="contract-grid compact">
              <div>
                <dt>{t("modeling.material.density")}</dt>
                <dd>{formatNumber(selectedMaterial.density_g_cm3)} g/cm³</dd>
              </div>
              <div>
                <dt>{t("common.rightPanel.yieldStrength")}</dt>
                <dd>{formatNumber(selectedMaterial.yield_strength_mpa)} MPa</dd>
              </div>
              <div>
                <dt>{t("common.rightPanel.machinability")}</dt>
                <dd>{formatNumber(selectedMaterial.machinability_index)} / {formatNumber(100)}</dd>
              </div>
              <div>
                <dt>{t("common.rightPanel.axialLoad")}</dt>
                <dd>
                  {(() => {
                    const contractLoad = contract?.loads[0];
                    if (contractLoad) {
                      const magnitude = typeof contractLoad.magnitude === "number"
                        ? contractLoad.magnitude
                        : contractLoad.vector
                          ? Math.hypot(...contractLoad.vector)
                          : null;
                      if (magnitude !== null) {
                        return `${formatNumber(magnitude)} ${contractLoad.unit ?? "N"}`;
                      }
                    }
                    const paramLoad = graphIr?.parameters?.axial_load;
                    if (paramLoad?.value.type === "quantity") {
                      const unit = "unit" in paramLoad.value.value && paramLoad.value.value.unit
                        ? paramLoad.value.value.unit
                        : "N";
                      return `${formatNumber(paramLoad.value.value.value)} ${unit}`;
                    }
                    if (paramLoad && (paramLoad.value.type === "int" || paramLoad.value.type === "scalar")) {
                      return `${formatNumber(paramLoad.value.value)} N`;
                    }
                    return t("common.rightPanel.unset");
                  })()}
                </dd>
              </div>
              <div>
                <dt>{t("common.rightPanel.fitTolerance")}</dt>
                <dd>
                  {contract
                    ? contract.interfaces.map((item) => item.tolerance ?? item.interface_id).join(" · ") || t("modeling.field.absent")
                    : t("common.leftPanel.noContract")}
                </dd>
              </div>
            </dl>
          </section>
        </WorkbenchTabPanel>
      </WorkbenchTabPanel>
    </div>
  );
});
