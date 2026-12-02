import { Fragment, useCallback, useEffect, useId, useState } from "react";
import { getLocaleDecimalSeparator } from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { EngineeringNumberInput } from "../../components/EngineeringNumberInput.tsx";
import {
  createFeatureDashboardDraft,
  DEFAULT_PARAMETRIC_CURVE,
  engineeringFeatureTitles,
  engineeringNumberFields,
  estimateSketchDof,
  extrudeDepthLabels,
  featureDashboardMeta,
  isEngineeringFeatureKind,
  parametricCurveFields,
  featureDashboardTargetType,
  featureDashboardValidationError,
  ISO_METRIC_CLEARANCE_MM,
  ISO_METRIC_DESIGNATIONS,
  type FeatureDashboardDraft,
  type DashboardReferenceOption,
} from "../../core/modeling/featureDashboardModel.ts";
import type {
  BooleanOpKind,
  DatumPlane,
  FastenerClearance,
  FastenerHoleStandard,
  FeatureBodyOp,
  MateKindSpec,
  SheetMetalBendPosition,
  SheetMetalBendSide,
  SheetMetalReliefKind,
} from "../../types/apiCommands.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { CadIcon, type CadIconName } from "../../ui/icons/CadIcons.tsx";

export interface FeatureDashboardProps {
  readonly draft: FeatureDashboardDraft | null;
  readonly offlineStepPreview?: boolean;
  readonly onChange: (next: FeatureDashboardDraft) => void;
  readonly onApply: () => void;
  readonly onConfirm: () => void;
  readonly onCancel: () => void;
  readonly onRemoveReference: (refId: string) => void;
  readonly onClearReferences: () => void;
}

function dashboardIcon(kind: FeatureDashboardDraft["kind"] | NonNullable<FeatureDashboardDraft["engineeringKind"]>): CadIconName {
  switch (kind) {
    case "hole":
      return "throughHole";
    case "fillet":
      return "fillet";
    case "chamfer":
      return "chamfer";
    case "primitive_box":
      return "boxPrimitive";
    case "primitive_cylinder":
    case "primitive_sphere":
    case "primitive_torus":
      return "cylinderPrimitive";
    case "spur_gear":
    case "helical_gear":
      return "pattern";
    case "keyway_bore":
      return "throughHole";
    case "helical_spring":
      return "sweep";
    case "split_body":
      return "booleanOp";
    case "extrude":
      return "extrude";
    case "revolve":
      return "revolve";
    case "sweep":
      return "sweep";
    case "loft":
      return "loft";
    case "datum_point":
      return "datumPoint";
    case "datum_frame":
      return "datumFrame";
    case "datum_plane":
      return "datumPlane";
    case "curve_3d":
      return "sweep";
    case "transform_solid":
      return "transformSolid";
    case "shell":
      return "shell";
    case "draft":
      return "draft";
    case "pattern":
      return "pattern";
    case "mirror":
      return "mirror";
    case "boolean":
      return "booleanOp";
    case "direct_edit":
      return "directEdit";
    case "mate":
      return "mate";
    case "tag_topology":
      return "tag";
    case "design_assertion":
      return "assertGate";
    case "sketch":
      return "sketch";
    case "sheet_metal_base_flange":
      return "layers";
    case "sheet_metal_edge_flange":
      return "extrude";
    case "sheet_metal_curl":
      return "revolve";
  }
}

/**
 * Creo Dashboard + NX Dialog (Preview / Apply / OK) hybrid horizontal feature strip.
 * Anchored neatly inside the top of the 3D viewport without obstructing the central model.
 */
export function FeatureDashboard({
  draft,
  offlineStepPreview = false,
  onChange,
  onApply,
  onConfirm,
  onCancel,
  onRemoveReference,
  onClearReferences,
}: FeatureDashboardProps) {
  const { t, resolvedLocale, decimalSeparator } = useI18n();
  const [invalidFields, setInvalidFields] = useState<ReadonlySet<string>>(() => new Set());
  useEffect(() => {
    setInvalidFields(new Set());
  }, [draft?.kind]);
  const handleNumberValidityChange = useCallback((fieldId: string, valid: boolean) => {
    setInvalidFields((prev) => {
      const has = prev.has(fieldId);
      if (valid && !has) return prev;
      if (!valid && has) return prev;
      const next = new Set(prev);
      if (valid) next.delete(fieldId);
      else next.add(fieldId);
      return next;
    });
  }, []);
  if (!draft) return null;

  const meta = featureDashboardMeta(draft, resolvedLocale);
  const engineeringKind = draft.engineeringKind;
  const depthLabels = extrudeDepthLabels(resolvedLocale);
  const curveFields = parametricCurveFields(resolvedLocale);
  const validationError = featureDashboardValidationError(draft, undefined, resolvedLocale);
  const expectedSeparator = decimalSeparator === "locale" && getLocaleDecimalSeparator(resolvedLocale) === "," ? "," : ".";
  const effectiveValidationError = validationError
    ?? (invalidFields.size > 0 ? t("common.numberInput.invalidFormat", { separator: expectedSeparator }) : null);
  const targetType = featureDashboardTargetType(draft);
  const patch = (partial: Partial<FeatureDashboardDraft>) => onChange({ ...draft, ...partial });
  const sketchDof = draft.kind === "sketch"
    ? estimateSketchDof(draft.sketchEntities, draft.sketchConstraints, resolvedLocale)
    : null;

  const numInput = (label: string, value: number, unit: string, onSet: (value: number) => void,
    options?: DashboardNumberOptions) => (
    <DashboardNumberField
      label={label}
      value={value}
      unit={unit}
      onSet={onSet}
      options={options}
      onValidityChange={handleNumberValidityChange}
    />
  );

  const nodeSelect = (
    label: string,
    type: DashboardReferenceOption["type"],
    value: string,
    onSelect: (id: string) => void,
    placeholder = t("modeling.field.select"),
    exclude: readonly string[] = [],
    testId?: string,
  ) => (
    <label className="fd-field">
      <span className="fd-field-label">{label}</span>
      <select className="fd-select" data-testid={testId} value={value} onChange={(event) => onSelect(event.target.value)}>
        <option value="">{placeholder}</option>
        {draft.graphReferences.filter((ref) => ref.type === type && !exclude.includes(ref.id)).map((ref) => (
          <option key={ref.id} value={ref.id}>{ref.name} ({ref.id})</option>
        ))}
      </select>
    </label>
  );

  const vectorInputs = (
    label: string,
    field:
      | "positionMm"
      | "rotationDeg"
      | "holeOriginMm"
      | "holeAxis"
      | "bendLineStartMm"
      | "bendLineEndMm"
      | "sheetNormal"
      | "outwardDirection"
      | "datumFrameUpHint"
      | "curveStartTangent"
      | "curveEndTangent"
      | "curveHelixOriginMm",
    unit: string,
  ) =>
    (["X", "Y", "Z"] as const).map((axis, index) => (
      <Fragment key={`${field}-${axis}`}>
        {numInput(t("modeling.field.axisLabel", { label, axis }), draft[field][index]!, unit, (value) => {
          const vector: [number, number, number] = [...draft[field]];
          vector[index] = value;
          patch({ [field]: vector });
        }, { width: 52, allowEmpty: true, step: 0.1 })}
      </Fragment>
    ));

  const bendSideField = () => (
    <label className="fd-field">
      <span className="fd-field-label">{t("modeling.field.bendSide")}</span>
      <select
        className="fd-select"
        value={draft.bendSide}
        onChange={(event) => patch({ bendSide: event.target.value as SheetMetalBendSide })}
      >
        <option value="up">{t("modeling.field.bendUp")}</option>
        <option value="down">{t("modeling.field.bendDown")}</option>
      </select>
    </label>
  );

  const bendPositionField = () => (
    <label className="fd-field">
      <span className="fd-field-label">{t("modeling.field.bendPosition")}</span>
      <select
        className="fd-select"
        value={draft.bendPosition}
        onChange={(event) => patch({ bendPosition: event.target.value as SheetMetalBendPosition })}
      >
        <option value="bend_outside">{t("modeling.field.bendOutside")}</option>
        <option value="material_inside">{t("modeling.field.materialInside")}</option>
        <option value="material_outside">{t("modeling.field.materialOutside")}</option>
      </select>
    </label>
  );

  const reliefKindField = () => (
    <label className="fd-field">
      <span className="fd-field-label">{t("modeling.field.relief")}</span>
      <select
        className="fd-select"
        value={draft.reliefKind}
        onChange={(event) => patch({ reliefKind: event.target.value as SheetMetalReliefKind })}
      >
        <option value="none">{t("modeling.field.noRelief")}</option>
        <option value="rectangular">{t("modeling.field.rectangularRelief")}</option>
        <option value="obround">{t("modeling.field.obroundRelief")}</option>
      </select>
    </label>
  );

  const kFactorField = () =>
    numInput(t("modeling.field.kFactor"), draft.kFactor, "", (v) => patch({ kFactor: Math.min(0.99, Math.max(0.01, v)) }), {
      min: 0.01,
      max: 0.99,
      step: 0.02,
      width: 52,
    });

  const planeSourceFields = (label: string) => (
    <>
      <label className="fd-field">
        <span className="fd-field-label">{t("modeling.field.sourceOf", { label })}</span>
        <select
          className="fd-select"
          value={draft.planeSourceMode}
          onChange={(event) => patch({ planeSourceMode: event.target.value as FeatureDashboardDraft["planeSourceMode"] })}
        >
          <option value="datum">{t("modeling.field.defaultDatumPlane")}</option>
          <option value="frame_ref">{t("modeling.field.referenceFrame")}</option>
          <option value="plane_ref">{t("modeling.feature.referencePlane")}</option>
        </select>
      </label>
      {draft.planeSourceMode === "datum" && (
        <label className="fd-field">
          <span className="fd-field-label">{label}</span>
          <select
            className="fd-select"
            value={draft.datumPlane}
            onChange={(event) => patch({ datumPlane: event.target.value as DatumPlane })}
          >
            <option value="xy">{t("modeling.reference.axisPlane", { plane: "XY" })}</option>
            <option value="xz">{t("modeling.reference.axisPlane", { plane: "XZ" })}</option>
            <option value="yz">{t("modeling.reference.axisPlane", { plane: "YZ" })}</option>
          </select>
        </label>
      )}
      {draft.planeSourceMode === "frame_ref" &&
        nodeSelect(t("modeling.field.frame"), "frame", draft.planeSourceFrameId, (id) => patch({ planeSourceFrameId: id }))}
      {draft.planeSourceMode === "plane_ref" &&
        nodeSelect(t("modeling.field.referencePlane"), "plane", draft.planeSourcePlaneId, (id) => patch({ planeSourcePlaneId: id }))}
      {numInput(t("modeling.field.offset"), draft.planeOffsetMm, "mm", (v) => patch({ planeOffsetMm: v }), { step: 0.5, width: 56 })}
    </>
  );

  return (
    <section
      className={`feature-dashboard${draft.kind === "sketch" ? " is-sketch" : ""}`}
      role="region"
      aria-label={t("modeling.dashboard.region", { title: meta.title })}
    >
      <div className="fd-main-row">
        <div className="fd-identity">
          <span className="fd-icon-badge">
            <CadIcon name={dashboardIcon(engineeringKind ?? draft.kind)} size={15} />
          </span>
          <input
            type="text"
            className="fd-name-input"
            aria-label={t("modeling.dashboard.featureName")}
            value={draft.featureName}
            onChange={(event) => patch({ featureName: event.target.value })}
          />
        </div>

        {/* Creo-style Reference Collector (yellow/amber active highlight when awaiting pick) */}
        {meta.collectorTarget !== "none" && (
          <div
            className={`fd-collector${draft.references.length === 0 ? " is-collecting" : " is-filled"}`}
            title={t("modeling.dashboard.collectHint", { label: meta.collectorLabel })}
          >
            <span className="fd-collector-label">{meta.collectorLabel}</span>
            {draft.references.length === 0 ? (
              <span className="fd-collector-placeholder">{t("modeling.dashboard.pickViewport")}</span>
            ) : (
              <div className="fd-collector-chips">
                {draft.references.slice(0, 3).map((refId) => (
                  <span key={refId} className="fd-ref-chip">
                    <span>{refId}</span>
                    <button
                      type="button"
                      aria-label={t("modeling.dashboard.removeReference", { id: refId })}
                      onClick={() => onRemoveReference(refId)}
                    >
                      ×
                    </button>
                  </span>
                ))}
                {draft.references.length > 3 && (
                  <span className="mini-badge">+{draft.references.length - 3}</span>
                )}
                <button
                  type="button"
                  className="fd-ref-clear"
                  title={t("modeling.dashboard.clearCollector")}
                  onClick={onClearReferences}
                >
                  {t("modeling.action.clear")}
                </button>
              </div>
            )}
          </div>
        )}

        {/* Primary contextual parameters */}
        <div className="fd-params-strip">
          {targetType && nodeSelect(targetType === "sheet_metal" ? t("modeling.field.sheetMetalBody") : t("modeling.dashboard.collect.targetBody"), targetType,
            draft.targetSolidNodeId, (id) => patch({ targetSolidNodeId: id, ...(draft.booleanToolNodeId === id ? { booleanToolNodeId: "" } : {}) }))}
          {(draft.kind === "extrude" || draft.kind === "revolve" || draft.kind === "sheet_metal_base_flange") &&
            nodeSelect(t("modeling.field.sectionSketch"), "sketch", draft.sketchNodeId, (id) => patch({ sketchNodeId: id }))}
          {draft.kind === "boolean" && nodeSelect(t("modeling.field.toolBody"), "solid", draft.booleanToolNodeId,
            (id) => patch({ booleanToolNodeId: id }), t("modeling.field.select"), [draft.targetSolidNodeId])}
          {draft.kind === "mate" && <>
            {nodeSelect(t("modeling.field.firstPart"), "component", draft.mateLeftNodeId,
              (id) => patch({ mateLeftNodeId: id }), t("modeling.field.select"), [draft.mateRightNodeId])}
            {nodeSelect(t("modeling.field.secondPart"), "component", draft.mateRightNodeId,
              (id) => patch({ mateRightNodeId: id }), t("modeling.field.select"), [draft.mateLeftNodeId])}
          </>}
          {draft.kind === "hole" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.holeType")}</span>
                <select
                  className="fd-select"
                  value={draft.holeMode}
                  onChange={(event) => patch({ holeMode: event.target.value as FeatureDashboardDraft["holeMode"] })}
                >
                  <option value="simple">{t("modeling.field.simpleThroughHole")}</option>
                  <option value="counterbore">{t("modeling.featureName.counterbore")}</option>
                  <option value="countersink">{t("modeling.field.countersink")}</option>
                  <option value="standard">{t("modeling.featureName.isoHole")}</option>
                </select>
              </label>

              {draft.holeMode === "standard" ? (
                <>
                  <label className="fd-field">
                    <span className="fd-field-label">{t("modeling.field.specification")}</span>
                    <select
                      className="fd-select"
                      value={draft.holeDesignation}
                      onChange={(event) => {
                        const des = event.target.value;
                        const spec = ISO_METRIC_CLEARANCE_MM[des];
                        patch({
                          holeDesignation: des,
                          ...(spec
                            ? {
                                diameterMm: spec.through,
                                cboreDiameterMm: spec.cbore,
                                cboreDepthMm: spec.cboreDepth,
                              }
                            : {}),
                        });
                      }}
                    >
                      {ISO_METRIC_DESIGNATIONS.map((m) => (
                        <option key={m} value={m}>{m}</option>
                      ))}
                    </select>
                  </label>
                  <label className="fd-field">
                    <span className="fd-field-label">{t("modeling.field.standard")}</span>
                    <select
                      className="fd-select"
                      value={draft.holeStandard}
                      onChange={(event) => patch({ holeStandard: event.target.value as FastenerHoleStandard })}
                    >
                      <option value="iso4762_counterbore">{t("modeling.field.iso4762")}</option>
                      <option value="iso10642_countersink">{t("modeling.field.iso10642")}</option>
                      <option value="metric_clearance">{t("modeling.field.metricClearanceHole")}</option>
                      <option value="metric_tap_drill">{t("modeling.field.tapDrill")}</option>
                    </select>
                  </label>
                </>
              ) : (
                numInput(t("modeling.field.diameterSymbol"), draft.diameterMm, "mm", (v) => patch({ diameterMm: Math.max(0.5, v) }), { min: 0.5 })
              )}

              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.depth")}</span>
                <select
                  className="fd-select"
                  value={draft.holeDepthKind}
                  onChange={(event) => patch({ holeDepthKind: event.target.value as "through_all" | "blind" })}
                >
                  <option value="through_all">{t("modeling.field.through")}</option>
                  <option value="blind">{t("modeling.field.blindHole")}</option>
                </select>
              </label>
              {draft.holeDepthKind === "blind" &&
                numInput(t("modeling.field.depthShort"), draft.depthMm, "mm", (v) => patch({ depthMm: Math.max(0.5, v) }), { min: 0.5 })}
            </>
          )}

          {draft.kind === "fillet" && (
            <>
              {numInput(t("modeling.field.radiusSymbol"), draft.radiusMm, "mm", (v) => patch({ radiusMm: Math.max(0.2, v) }), { min: 0.2 })}
              <label className="fd-check-inline">
                <input type="checkbox" checked={draft.filletEndRadiusMm !== undefined}
                  onChange={(event) => patch({ filletEndRadiusMm: event.target.checked ? draft.radiusMm : undefined })} />
                <span>{t("modeling.field.variableRadius")}</span>
              </label>
              {draft.filletEndRadiusMm !== undefined && numInput(t("modeling.field.endRadius"), draft.filletEndRadiusMm, "mm",
                (v) => patch({ filletEndRadiusMm: v }), { min: 0.01, step: 0.1 })}
            </>
          )}

          {draft.kind === "chamfer" && (
            <>
              {numInput(t("modeling.field.distanceC"), draft.chamferDistanceMm, "mm", (v) => patch({ chamferDistanceMm: Math.max(0.2, v) }), { min: 0.2 })}
              {!draft.chamferSymmetric &&
                numInput(t("modeling.field.distanceC2"), draft.chamferDistance2Mm, "mm", (v) => patch({ chamferDistance2Mm: Math.max(0.2, v) }), { min: 0.2 })}
            </>
          )}

          {(draft.kind === "primitive_box" || draft.kind === "primitive_cylinder") && (
            <label className="fd-field">
              <span className="fd-field-label">{t("modeling.field.featureType")}</span>
              <select className="fd-select" value={engineeringKind ?? draft.kind} onChange={(event) => {
                const kind = event.target.value;
                if (kind !== "primitive_box" && kind !== "primitive_cylinder" && !isEngineeringFeatureKind(kind)) return;
                onChange({ ...createFeatureDashboardDraft(kind), graphAvailable: draft.graphAvailable,
                  graphReferences: draft.graphReferences, targetSolidNodeId: draft.targetSolidNodeId });
              }}>
                <option value="primitive_box">{t("modeling.feature.box")}</option><option value="primitive_cylinder">{t("modeling.feature.cylinder")}</option>
                {Object.entries(engineeringFeatureTitles(resolvedLocale)).map(([kind, title]) => <option key={kind} value={kind}>{title}</option>)}
              </select>
            </label>
          )}
          {engineeringKind && <>
            {engineeringNumberFields(engineeringKind, resolvedLocale).map(([field, [label, unit, fallback]]) => {
              if (field.startsWith("custom_") && !draft.engineeringCustomKeyway) return null;
              return <Fragment key={field}>{numInput(label, draft.engineeringValues?.[field] ?? fallback, unit,
                (value) => patch({ engineeringValues: { ...draft.engineeringValues, [field]: value } }),
                { step: field === "teeth" ? 1 : 0.1 })}</Fragment>;
            })}
            {engineeringKind !== "split_body" && vectorInputs(t("modeling.field.origin"), "positionMm", "mm")}
            {(engineeringKind === "spur_gear" || engineeringKind === "helical_gear") && <label className="fd-check-inline">
              <input type="checkbox" checked={Boolean(draft.engineeringKeyway)}
                onChange={(event) => patch({ engineeringKeyway: event.target.checked })} />{t("modeling.field.shaftKeyway")}
            </label>}
            {engineeringKind === "keyway_bore" && <>
              <label className="fd-check-inline"><input type="checkbox" checked={Boolean(draft.engineeringCustomKeyway)}
                onChange={(event) => patch({ engineeringCustomKeyway: event.target.checked })} /> {t("modeling.field.customKeyway")}</label>
              <label className="fd-field"><span className="fd-field-label">{t("modeling.field.holeDepthMode")}</span>
                <select className="fd-select" value={draft.holeDepthKind} onChange={(event) => patch({ holeDepthKind: event.target.value === "blind" ? "blind" : "through_all" })}>
                  <option value="through_all">{t("modeling.feature.throughHole")}</option><option value="blind">{t("modeling.field.blindHole")}</option>
                </select>
              </label>
              {draft.holeDepthKind === "blind" && numInput(t("modeling.field.holeDepth"), draft.depthMm, "mm", (v) => patch({ depthMm: v }), { min: 0.01 })}
            </>}
            {engineeringKind === "helical_spring" && <>
              <label className="fd-field"><span className="fd-field-label">{t("modeling.field.springEndStyle")}</span>
                <select className="fd-select" value={draft.springEndStyle ?? "closed_ground"}
                  onChange={(event) => patch({ springEndStyle: event.target.value as FeatureDashboardDraft["springEndStyle"] })}>
                  <option value="open">{t("modeling.field.coilOpen")}</option><option value="closed">{t("modeling.field.coilClosed")}</option><option value="closed_ground">{t("modeling.field.coilGround")}</option>
                </select>
              </label>
              <label className="fd-check-inline"><input type="checkbox" checked={Boolean(draft.springLeftHanded)}
                onChange={(event) => patch({ springLeftHanded: event.target.checked })} /> {t("modeling.field.handedLeft")}</label>
            </>}
            {engineeringKind === "split_body" && <>
              <label className="fd-field"><span className="fd-field-label">{t("modeling.field.splitTool")}</span>
                <select className="fd-select" value={draft.splitToolMode ?? "plane"}
                  onChange={(event) => patch({ splitToolMode: event.target.value === "solid" ? "solid" : "plane" })}>
                  <option value="plane">{t("modeling.field.plane")}</option><option value="solid">{t("modeling.field.body")}</option>
                </select>
              </label>
              {draft.splitToolMode === "solid"
                ? nodeSelect(t("modeling.field.toolBody"), "solid", draft.booleanToolNodeId, (id) => patch({ booleanToolNodeId: id }), t("modeling.field.select"), [draft.targetSolidNodeId])
                : <>
                  <label className="fd-field"><span className="fd-field-label">{t("modeling.field.splitPlane")}</span>
                    <select className="fd-select" value={draft.datumPlane} onChange={(event) => patch({ datumPlane: event.target.value as DatumPlane })}>
                      <option value="xy">XY</option><option value="xz">XZ</option><option value="yz">YZ</option>
                    </select>
                  </label>
                  {numInput(t("modeling.field.planeOffset"), draft.planeOffsetMm, "mm", (v) => patch({ planeOffsetMm: v }))}
                </>}
              <label className="fd-check-inline"><input type="checkbox" checked={draft.splitKeepPositive ?? true}
                onChange={(event) => patch({ splitKeepPositive: event.target.checked })} /> {draft.splitToolMode === "solid" ? t("modeling.field.keepInside") : t("modeling.field.keepPositive")}</label>
            </>}
          </>}

          {draft.kind === "primitive_box" && !engineeringKind && (
            <>
              {numInput(t("modeling.field.lengthX"), draft.widthMm, "mm", (v) => patch({ widthMm: Math.max(1, v) }), { min: 1 })}
              {numInput(t("modeling.field.widthY"), draft.lengthMm, "mm", (v) => patch({ lengthMm: Math.max(1, v) }), { min: 1 })}
              {numInput(t("modeling.field.heightZ"), draft.heightMm, "mm", (v) => patch({ heightMm: Math.max(1, v) }), { min: 1 })}
            </>
          )}

          {draft.kind === "primitive_cylinder" && (
            <>
              {numInput(t("modeling.field.diameter"), draft.diameterMm, "mm", (v) => patch({ diameterMm: Math.max(1, v) }), { min: 1 })}
              {numInput(t("modeling.field.height"), draft.heightMm, "mm", (v) => patch({ heightMm: Math.max(1, v) }), { min: 1 })}
            </>
          )}

          {draft.kind === "extrude" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.depthMode")}</span>
                <select className="fd-select" value={draft.extrudeDepthMode ?? "blind"}
                  onChange={(event) => patch({ extrudeDepthMode: event.target.value as keyof typeof depthLabels })}>
                  {Object.entries(depthLabels).map(([mode, label]) => <option key={mode} value={mode}>{label}</option>)}
                </select>
              </label>
              {(draft.extrudeDepthMode ?? "blind") === "blind" &&
                numInput(t("modeling.field.extrudeDistance"), draft.heightMm, "mm", (v) => patch({ heightMm: Math.max(0.5, v) }), { min: 0.5 })}
              {draft.extrudeDepthMode === "up_to_face" && <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.endFaceRef")}</span>
                <input className="fd-select" value={draft.extrudeEndFace ?? ""}
                  onChange={(event) => patch({ extrudeEndFace: event.target.value })} />
              </label>}
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.boolean")}</span>
                <select
                  className="fd-select"
                  value={draft.bodyOp}
                  onChange={(event) => patch({ bodyOp: event.target.value as FeatureBodyOp })}
                >
                  <option value="join">{t("modeling.field.union")}</option>
                  <option value="cut">{t("modeling.field.cut")}</option>
                  <option value="new_body">{t("modeling.field.newBody")}</option>
                  <option value="intersect">{t("modeling.field.intersect")}</option>
                </select>
              </label>
              {(draft.extrudeDepthMode ?? "blind") === "blind" && <label className="fd-check-inline">
                <input type="checkbox" checked={draft.symmetric}
                  onChange={(event) => patch({ symmetric: event.target.checked })} />
                <span>{t("modeling.field.symmetric")}</span>
              </label>}
            </>
          )}

          {draft.kind === "revolve" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.revolveAxis")}</span>
                <select className="fd-select" value={draft.revolveAxis}
                  onChange={(event) => patch({ revolveAxis: event.target.value as FeatureDashboardDraft["revolveAxis"] })}>
                  <option value="x">X</option>
                  <option value="y">Y</option>
                  <option value="z">Z</option>
                </select>
              </label>
              {nodeSelect(
                t("modeling.field.axisFrame"),
                "frame",
                draft.revolveAxisFrameId,
                (id) => patch({ revolveAxisFrameId: id }),
                t("modeling.field.globalFrameOrNone"),
                [],
                "fd-revolve-axis-frame",
              )}
              {nodeSelect(
                t("modeling.field.axisThroughPoint"),
                "point3",
                draft.revolveAxisPointId,
                (id) => patch({ revolveAxisPointId: id }),
                t("modeling.field.globalFrameOrNone"),
                [],
                "fd-revolve-axis-point",
              )}
              {numInput(t("modeling.field.rotationAngle"), draft.angleDeg, "°", (v) => patch({ angleDeg: Math.max(1, Math.min(360, v)) }), { min: 1, max: 360, step: 15 })}
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.boolean")}</span>
                <select
                  className="fd-select"
                  value={draft.bodyOp}
                  onChange={(event) => patch({ bodyOp: event.target.value as FeatureBodyOp })}
                >
                  <option value="join">{t("modeling.field.union")}</option>
                  <option value="cut">{t("modeling.field.cut")}</option>
                  <option value="new_body">{t("modeling.field.newBody")}</option>
                </select>
              </label>
            </>
          )}

          {draft.kind === "sweep" && (
            <>
              {nodeSelect(t("modeling.field.sectionSketch"), "sketch", draft.sweepProfileId, (id) => patch({
                sweepProfileId: id,
                sweepPathSketchId: id === draft.sweepPathSketchId ? "" : draft.sweepPathSketchId,
              }))}
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.pathSource")}</span>
                <select
                  className="fd-select"
                  value={draft.sweepPathMode}
                  onChange={(event) => patch({ sweepPathMode: event.target.value as FeatureDashboardDraft["sweepPathMode"] })}
                >
                  <option value="sketch">{t("modeling.sketch.title")}</option>
                  <option value="polyline">{t("modeling.field.polylineCoordinates")}</option>
                  <option value="curve_3d">{t("modeling.feature.curve3d")}</option>
                </select>
              </label>
              {draft.sweepPathMode === "sketch" ? (
                nodeSelect(t("modeling.field.pathSketch"), "sketch", draft.sweepPathSketchId,
                  (id) => patch({ sweepPathSketchId: id }), t("modeling.field.select"), [draft.sweepProfileId])
              ) : draft.sweepPathMode === "curve_3d" ? (
                nodeSelect(t("modeling.feature.curve3d"), "curve_3d", draft.sweepPathCurveId,
                  (id) => patch({ sweepPathCurveId: id }))
              ) : (
                <label className="fd-field">
                  <span className="fd-field-label">{t("modeling.field.pathPoints")}</span>
                  <input className="fd-text-input" type="text" placeholder="0,0,0; 0,0,20"
                    value={draft.sweepPathText} onChange={(event) => patch({ sweepPathText: event.target.value })} />
                </label>
              )}
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  checked={draft.sweepKeepNormal}
                  onChange={(event) => patch({ sweepKeepNormal: event.target.checked })}
                />
                <span>{t("modeling.field.keepNormal")}</span>
              </label>
              {numInput(t("modeling.field.twistAngle"), draft.sweepTwistDeg, "°", (v) => patch({ sweepTwistDeg: v }), {
                step: 15,
                width: 56,
                allowEmpty: true,
                testId: "fd-sweep-twist",
              })}
              {numInput(t("modeling.field.endScale"), draft.sweepEndScale, "", (v) => patch({ sweepEndScale: v }), {
                min: 0.01,
                step: 0.1,
                width: 56,
                allowEmpty: true,
                testId: "fd-sweep-end-scale",
              })}
            </>
          )}

          {draft.kind === "loft" && (
            <>
              {draft.loftSectionIds.map((id, index) => (
                <span className="fd-ref-chip" key={id}>
                  {index + 1}. {draft.graphReferences.find((ref) => ref.id === id)?.name ?? id}
                  <button type="button" aria-label={t("modeling.dashboard.removeSection", { index: index + 1 })}
                    onClick={() => patch({ loftSectionIds: draft.loftSectionIds.filter((section) => section !== id) })}>
                    <CadIcon name="close" size={11} />
                  </button>
                </span>
              ))}
              {nodeSelect(t("modeling.dashboard.addSection", { index: draft.loftSectionIds.length + 1 }), "sketch", "", (id) => {
                if (id) patch({ loftSectionIds: [...draft.loftSectionIds, id] });
              }, t("modeling.field.chooseSketch"), [...draft.loftSectionIds, ...draft.loftGuideIds])}
              {draft.loftGuideIds.map((id, index) => (
                <span className="fd-ref-chip" key={`guide-${id}`} data-testid={`fd-loft-guide-chip-${index}`}>
                  {t("modeling.field.guide")} {index + 1}. {draft.graphReferences.find((ref) => ref.id === id)?.name ?? id}
                  <button type="button" aria-label={t("modeling.dashboard.removeGuide", { index: index + 1 })}
                    onClick={() => patch({ loftGuideIds: draft.loftGuideIds.filter((guide) => guide !== id) })}>
                    <CadIcon name="close" size={11} />
                  </button>
                </span>
              ))}
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.dashboard.addGuide")}</span>
                <select
                  className="fd-select"
                  data-testid="fd-loft-guide-select"
                  value=""
                  onChange={(event) => {
                    const id = event.target.value;
                    if (id) patch({ loftGuideIds: [...draft.loftGuideIds, id] });
                  }}
                >
                  <option value="">{t("modeling.field.chooseGuide")}</option>
                  {draft.graphReferences
                    .filter((ref) =>
                      (ref.type === "curve_3d" || ref.type === "sketch")
                      && !draft.loftSectionIds.includes(ref.id)
                      && !draft.loftGuideIds.includes(ref.id))
                    .map((ref) => (
                      <option key={ref.id} value={ref.id}>
                        {ref.name} ({ref.id}) [{ref.type === "curve_3d" ? t("modeling.feature.compactCurve3d") : t("modeling.sketch.title")}]
                      </option>
                    ))}
                </select>
              </label>
            </>
          )}

          {draft.kind === "datum_point" && (
            <>
              {nodeSelect(t("modeling.field.parentFrame"), "frame", draft.parentFrameId, (id) => patch({ parentFrameId: id }), t("modeling.field.globalFrame"))}
              {vectorInputs(t("modeling.field.coordinates"), "positionMm", "mm")}
            </>
          )}

          {draft.kind === "datum_frame" && (
            <>
              {nodeSelect(t("modeling.field.parentFrame"), "frame", draft.parentFrameId, (id) => patch({ parentFrameId: id }), t("modeling.field.globalFrame"))}
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.frameDefinition")}</span>
                <select
                  className="fd-select"
                  value={draft.datumFrameMode}
                  onChange={(event) => patch({ datumFrameMode: event.target.value as FeatureDashboardDraft["datumFrameMode"] })}
                >
                  <option value="pose">{t("modeling.field.framePose")}</option>
                  <option value="three_point_refs">{t("modeling.field.frameThreePoints")}</option>
                  <option value="on_curve">{t("modeling.field.curveFrame")}</option>
                </select>
              </label>
              {draft.datumFrameMode === "pose" && (
                <>
                  {vectorInputs(t("modeling.field.origin"), "positionMm", "mm")}
                  {vectorInputs(t("modeling.feature.rotation"), "rotationDeg", "°")}
                </>
              )}
              {draft.datumFrameMode === "three_point_refs" && (
                ([t("modeling.field.originP1"), t("modeling.field.xPointP2"), t("modeling.field.xyPointP3")] as const).map((label, idx) => (
                  <Fragment key={label}>
                    {nodeSelect(
                      label,
                      "point3",
                      draft.datumFramePointIds[idx]!,
                      (id) => {
                        const next: [string, string, string] = [...draft.datumFramePointIds];
                        next[idx] = id;
                        patch({ datumFramePointIds: next });
                      },
                      t("modeling.field.chooseDatumPoint"),
                      draft.datumFramePointIds.filter((_, i) => i !== idx && Boolean(draft.datumFramePointIds[i])),
                    )}
                  </Fragment>
                ))
              )}
              {draft.datumFrameMode === "on_curve" && (
                <>
                  {nodeSelect(t("modeling.feature.curve3d"), "curve_3d", draft.datumFrameCurveId,
                    (id) => patch({ datumFrameCurveId: id }))}
                  {numInput(t("modeling.field.curveParameter"), draft.datumFrameCurveParam, "",
                    (v) => patch({ datumFrameCurveParam: Math.min(1, Math.max(0, v)) }), { min: 0, max: 1, step: 0.05, width: 56 })}
                  <label className="fd-check-inline">
                    <input
                      type="checkbox"
                      checked={draft.datumFrameUpHintEnabled}
                      onChange={(event) => patch({ datumFrameUpHintEnabled: event.target.checked })}
                    />
                    <span>{t("modeling.field.upReference")}</span>
                  </label>
                  {draft.datumFrameUpHintEnabled && vectorInputs(t("modeling.field.upVector"), "datumFrameUpHint", "")}
                </>
              )}
            </>
          )}

          {draft.kind === "datum_plane" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.frameDefinition")}</span>
                <select
                  className="fd-select"
                  value={draft.datumPlaneMode}
                  onChange={(event) => patch({ datumPlaneMode: event.target.value as FeatureDashboardDraft["datumPlaneMode"] })}
                >
                  <option value="from_frame">{t("modeling.field.coordinatePlane")}</option>
                  <option value="offset_datum">{t("modeling.field.datumOffset")}</option>
                  <option value="through_three_points">{t("modeling.field.threePointPlane")}</option>
                  <option value="normal_to_curve">{t("modeling.field.curveNormalPlane")}</option>
                </select>
              </label>
              {(draft.datumPlaneMode === "from_frame" || draft.datumPlaneMode === "offset_datum") && (
                <>
                  {draft.datumPlaneMode === "from_frame" &&
                    nodeSelect(t("modeling.field.referenceFrame"), "frame", draft.datumPlaneSourceFrameId,
                      (id) => patch({ datumPlaneSourceFrameId: id }))}
                  <label className="fd-field">
                    <span className="fd-field-label">{t("modeling.field.primaryPlane")}</span>
                    <select
                      className="fd-select"
                      value={draft.datumPlaneAxis}
                      onChange={(event) => patch({ datumPlaneAxis: event.target.value as DatumPlane })}
                    >
                      <option value="xy">XY</option>
                      <option value="xz">XZ</option>
                      <option value="yz">YZ</option>
                    </select>
                  </label>
                  {numInput(t("modeling.field.normalOffset"), draft.datumPlaneOffsetMm, "mm",
                    (v) => patch({ datumPlaneOffsetMm: v }), { step: 0.5, width: 56 })}
                </>
              )}
              {draft.datumPlaneMode === "through_three_points" && (
                ([t("modeling.field.originP1"), t("modeling.field.xPointP2"), t("modeling.field.planePointP3")] as const).map((label, idx) => (
                  <Fragment key={label}>
                    {nodeSelect(
                      label,
                      "point3",
                      draft.datumPlanePointIds[idx]!,
                      (id) => {
                        const next: [string, string, string] = [...draft.datumPlanePointIds];
                        next[idx] = id;
                        patch({ datumPlanePointIds: next });
                      },
                      t("modeling.field.chooseDatumPoint"),
                      draft.datumPlanePointIds.filter((_, i) => i !== idx && Boolean(draft.datumPlanePointIds[i])),
                    )}
                  </Fragment>
                ))
              )}
              {draft.datumPlaneMode === "normal_to_curve" && (
                <>
                  {nodeSelect(t("modeling.feature.curve3d"), "curve_3d", draft.datumPlaneCurveId,
                    (id) => patch({ datumPlaneCurveId: id }))}
                  {numInput(t("modeling.field.curveParameter"), draft.datumPlaneCurveParam, "",
                    (v) => patch({ datumPlaneCurveParam: Math.min(1, Math.max(0, v)) }), { min: 0, max: 1, step: 0.05, width: 56 })}
                </>
              )}
            </>
          )}

          {draft.kind === "curve_3d" && (
            <>
              {nodeSelect(t("modeling.field.parentFrame"), "frame", draft.parentFrameId, (id) => patch({ parentFrameId: id }), t("modeling.field.globalFrame"))}
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.curveType")}</span>
                <select
                  className="fd-select"
                  value={draft.curveKind}
                  onChange={(event) => patch({ curveKind: event.target.value as FeatureDashboardDraft["curveKind"] })}
                >
                  <option value="spline_interpolate">{t("modeling.field.spline")}</option>
                  <option value="polyline">{t("modeling.field.spatialPolyline")}</option>
                  <option value="helix">{t("modeling.field.helix")}</option>
                  <option value="parametric">{t("modeling.field.parametricCurve")}</option>
                </select>
              </label>
              {draft.curveKind === "parametric" ? <>
                {(Object.keys(curveFields) as (keyof typeof curveFields)[]).map((field) => (
                  <label className="fd-field" key={field}><span className="fd-field-label">{curveFields[field]}</span>
                    <input className="fd-select" value={(draft.parametricCurve ?? DEFAULT_PARAMETRIC_CURVE)[field] ?? "t"}
                      onChange={(event) => patch({ parametricCurve: { ...(draft.parametricCurve ?? DEFAULT_PARAMETRIC_CURVE), [field]: event.target.value } })} />
                  </label>
                ))}
                <label className="fd-check-inline"><input type="checkbox" checked={Boolean(draft.parametricCurve?.closed)}
                  onChange={(event) => patch({ parametricCurve: { ...(draft.parametricCurve ?? DEFAULT_PARAMETRIC_CURVE), closed: event.target.checked } })} /> {t("modeling.field.closedCurve")}</label>
              </> : draft.curveKind === "helix" ? (
                <>
                  {numInput(t("modeling.field.radiusSymbol"), draft.curveHelixRadiusMm, "mm",
                    (v) => patch({ curveHelixRadiusMm: Math.max(0.1, v) }), { min: 0.1, step: 0.5, width: 56 })}
                  {numInput(t("modeling.field.pitchSymbol"), draft.curveHelixPitchMm, "mm",
                    (v) => patch({ curveHelixPitchMm: Math.max(0.1, v) }), { min: 0.1, step: 0.5, width: 56 })}
                  {numInput(t("modeling.field.turns"), draft.curveHelixTurns, t("modeling.field.turnUnit"),
                    (v) => patch({ curveHelixTurns: Math.max(0.1, v) }), { min: 0.1, step: 0.5, width: 52 })}
                  {vectorInputs(t("modeling.field.origin"), "curveHelixOriginMm", "mm")}
                  <label className="fd-check-inline">
                    <input
                      type="checkbox"
                      checked={draft.curveHelixLeftHanded}
                      onChange={(event) => patch({ curveHelixLeftHanded: event.target.checked })}
                    />
                    <span>{t("modeling.field.handedLeft")}</span>
                  </label>
                </>
              ) : (
                <>
                  {draft.curvePointIds.map((id, index) => (
                    <span className="fd-ref-chip" key={`${id}-${index}`}>
                      {index + 1}. {draft.graphReferences.find((ref) => ref.id === id)?.name ?? id}
                      <button
                        type="button"
                        aria-label={t("modeling.dashboard.removeControlPoint", { index: index + 1 })}
                        onClick={() => patch({ curvePointIds: draft.curvePointIds.filter((_, i) => i !== index) })}
                      >
                        <CadIcon name="close" size={11} />
                      </button>
                    </span>
                  ))}
                  {nodeSelect(t("modeling.dashboard.addControlPoint", { index: draft.curvePointIds.length + 1 }), "point3", "", (id) => {
                    if (id) patch({ curvePointIds: [...draft.curvePointIds, id] });
                  }, t("modeling.field.chooseDatumPoint"))}
                  <label className="fd-check-inline">
                    <input
                      type="checkbox"
                      checked={draft.curveClosed}
                      onChange={(event) => patch({ curveClosed: event.target.checked })}
                    />
                    <span>{t("modeling.field.closedCurve")}</span>
                  </label>
                  {draft.curveKind === "spline_interpolate" && (
                    <>
                      <label className="fd-check-inline">
                        <input
                          type="checkbox"
                          checked={draft.curveStartTangentEnabled}
                          onChange={(event) => patch({ curveStartTangentEnabled: event.target.checked })}
                        />
                        <span>{t("modeling.field.startTangent")}</span>
                      </label>
                      {draft.curveStartTangentEnabled && vectorInputs(t("modeling.field.startTangential"), "curveStartTangent", "")}
                      <label className="fd-check-inline">
                        <input
                          type="checkbox"
                          checked={draft.curveEndTangentEnabled}
                          onChange={(event) => patch({ curveEndTangentEnabled: event.target.checked })}
                        />
                        <span>{t("modeling.field.endTangent")}</span>
                      </label>
                      {draft.curveEndTangentEnabled && vectorInputs(t("modeling.field.endTangential"), "curveEndTangent", "")}
                    </>
                  )}
                </>
              )}
            </>
          )}

          {draft.kind === "transform_solid" && (
            <>
              {nodeSelect(t("modeling.dashboard.collect.targetBody"), "solid", draft.transformSolidId, (id) => patch({ transformSolidId: id }))}
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.transformMode")}</span>
                <select className="fd-select" value={draft.transformMode}
                  onChange={(event) => patch({ transformMode: event.target.value === "frame_to_frame" ? "frame_to_frame" : "translate_rotate" })}>
                  <option value="translate_rotate">{t("modeling.field.translateRotate")}</option>
                  <option value="frame_to_frame">{t("modeling.field.alignFrames")}</option>
                </select>
              </label>
              {draft.transformMode === "frame_to_frame" ? (
                <>
                  {nodeSelect(t("modeling.field.sourceFrame"), "frame", draft.transformFromFrameId, (id) => patch({
                    transformFromFrameId: id,
                    transformToFrameId: id === draft.transformToFrameId ? "" : draft.transformToFrameId,
                  }), t("modeling.field.globalFrame"))}
                  {nodeSelect(t("modeling.field.targetFrame"), "frame", draft.transformToFrameId,
                    (id) => patch({ transformToFrameId: id }), t("modeling.field.select"), [draft.transformFromFrameId])}
                </>
              ) : (
                <>
                  {vectorInputs(t("modeling.field.translate"), "positionMm", "mm")}
                  {vectorInputs(t("modeling.feature.rotation"), "rotationDeg", "°")}
                </>
              )}
              <label className="fd-field fd-check">
                <input type="checkbox" checked={draft.transformCopy}
                  onChange={(event) => patch({ transformCopy: event.target.checked })} />
                <span>{t("modeling.field.keepAndJoin")}</span>
              </label>
            </>
          )}

          {draft.kind === "shell" && (
            <>
              {numInput(t("modeling.feature.wallThickness"), draft.thicknessMm, "mm", (v) => patch({ thicknessMm: Math.max(0.4, v) }), { min: 0.4 })}
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  checked={draft.inward}
                  onChange={(event) => patch({ inward: event.target.checked })}
                />
                <span>{t("modeling.field.shellInward")}</span>
              </label>
            </>
          )}

          {draft.kind === "draft" && (
            <>
              {numInput(t("modeling.field.draftAngle"), draft.angleDeg, "°", (v) => patch({ angleDeg: Math.max(0.1, Math.min(45, v)) }), { min: 0.1, max: 45, step: 0.5 })}
              {planeSourceFields(t("modeling.field.neutralPlane"))}
            </>
          )}

          {draft.kind === "pattern" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.mode")}</span>
                <select
                  className="fd-select"
                  value={draft.patternType}
                  onChange={(event) => patch({ patternType: event.target.value as "linear" | "polar" })}
                >
                  <option value="polar">{t("modeling.field.circularPattern")}</option>
                  <option value="linear">{t("modeling.field.linearPattern")}</option>
                </select>
              </label>
              {numInput(t("modeling.field.count"), draft.patternCount, t("modeling.field.countUnit"), (v) => patch({ patternCount: Math.max(2, Math.round(v)) }), { min: 2, step: 1, width: 48 })}
              {draft.patternType === "polar"
                ? numInput(t("modeling.field.totalAngle"), draft.angleDeg, "°", (v) => patch({ angleDeg: Math.max(10, Math.min(360, v)) }), { min: 10, max: 360, step: 15 })
                : numInput(t("modeling.field.spacing"), draft.patternSpacingMm, "mm", (v) => patch({ patternSpacingMm: Math.max(1, v) }), { min: 1 })}
              {nodeSelect(
                t("modeling.field.referenceFrame"),
                "frame",
                draft.patternFrameId,
                (id) => patch({ patternFrameId: id }),
                t("modeling.field.globalFrameOrNone"),
                [],
                "fd-pattern-frame",
              )}
              {draft.patternType === "polar" && nodeSelect(
                t("modeling.field.axisPoint"),
                "point3",
                draft.patternAxisPointId,
                (id) => patch({ patternAxisPointId: id }),
                t("modeling.field.globalFrameOrNone"),
                [],
                "fd-pattern-axis-point",
              )}
            </>
          )}

          {draft.kind === "mirror" && (
            <>
              {planeSourceFields(t("modeling.field.mirrorPlane"))}
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  checked={draft.keepOriginal}
                  onChange={(event) => patch({ keepOriginal: event.target.checked })}
                />
                <span>{t("modeling.field.keepOriginal")}</span>
              </label>
            </>
          )}

          {draft.kind === "boolean" && (
            <label className="fd-field">
              <span className="fd-field-label">{t("modeling.field.booleanType")}</span>
              <select
                className="fd-select"
                value={draft.booleanOp}
                onChange={(event) => patch({ booleanOp: event.target.value as BooleanOpKind })}
              >
                <option value="union">{t("modeling.field.booleanUnion")}</option>
                <option value="subtract">{t("modeling.field.booleanSubtract")}</option>
                <option value="intersect">{t("modeling.field.booleanIntersect")}</option>
              </select>
            </label>
          )}

          {draft.kind === "direct_edit" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.operation")}</span>
                <select
                  className="fd-select"
                  value={draft.directEditOp}
                  onChange={(event) => patch({ directEditOp: event.target.value as FeatureDashboardDraft["directEditOp"] })}
                >
                  <option value="offset">{t("modeling.field.offsetFace")}</option>
                  <option value="move">{t("modeling.field.moveFace")}</option>
                  <option value="delete_and_heal">{t("modeling.field.deleteAndHeal")}</option>
                </select>
              </label>
              {draft.directEditOp !== "delete_and_heal" &&
                numInput(t("modeling.field.offsetAmount"), draft.offsetMm, "mm", (v) => patch({ offsetMm: v }), { step: 0.5 })}
            </>
          )}

          {draft.kind === "mate" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.mateType")}</span>
                <select
                  className="fd-select"
                  value={draft.mateKind}
                  onChange={(event) => patch({ mateKind: event.target.value as MateKindSpec["kind"] })}
                >
                  <option value="coincident">{t("modeling.field.mateCoincident")}</option>
                  <option value="concentric">{t("modeling.field.mateConcentric")}</option>
                  <option value="distance">{t("modeling.field.mateDistance")}</option>
                  <option value="angle">{t("modeling.field.mateAngle")}</option>
                  <option value="parallel">{t("modeling.field.mateParallel")}</option>
                  <option value="perpendicular">{t("modeling.field.matePerpendicular")}</option>
                  <option value="gear">{t("modeling.field.mateGear")}</option>
                </select>
              </label>
              {(draft.mateKind === "distance" || draft.mateKind === "angle" || draft.mateKind === "gear") &&
                numInput(
                  draft.mateKind === "distance" ? t("modeling.field.distance") : draft.mateKind === "angle" ? t("modeling.field.angle") : t("modeling.field.gearRatio"),
                  draft.mateValue,
                  draft.mateKind === "distance" ? "mm" : draft.mateKind === "angle" ? "°" : ":1",
                  (v) => patch({ mateValue: v }),
                )}
            </>
          )}

          {draft.kind === "tag_topology" && (
            <label className="fd-field">
              <span className="fd-field-label">{t("modeling.field.semanticTag")}</span>
              <input
                type="text"
                className="fd-text-input"
                placeholder={t("modeling.field.tagExample")}
                value={draft.semanticTag}
                onChange={(event) => patch({ semanticTag: event.target.value })}
              />
            </label>
          )}

          {draft.kind === "design_assertion" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.assertionRule")}</span>
                <select
                  className="fd-select"
                  value={draft.assertionRule}
                  onChange={(event) => patch({ assertionRule: event.target.value as FeatureDashboardDraft["assertionRule"] })}
                >
                  <option value="min_wall_thickness">{t("modeling.field.walledMinimum")}</option>
                  <option value="volume_bounds">{t("modeling.field.volumeRange")}</option>
                  <option value="boolean_condition">{t("modeling.field.expressionCondition")}</option>
                </select>
              </label>
              {draft.assertionRule === "min_wall_thickness" &&
                numInput(t("modeling.field.walledMinimum"), draft.assertionMin, "mm", (v) => patch({ assertionMin: Math.max(0.2, v) }), { min: 0.2 })}
              {draft.assertionRule === "volume_bounds" && <>
                {numInput(t("modeling.field.minimumVolume"), draft.minVolumeMm3, "mm³", (v) => patch({ minVolumeMm3: v }), { min: 0, step: 1, allowEmpty: true })}
                {numInput(t("modeling.field.maximumVolume"), draft.maxVolumeMm3, "mm³", (v) => patch({ maxVolumeMm3: v }), { min: 0, step: 1, allowEmpty: true })}
              </>}
              {draft.assertionRule === "boolean_condition" && (
                <input
                  type="text"
                  className="fd-text-input"
                  value={draft.assertionExpr}
                  onChange={(event) => patch({ assertionExpr: event.target.value })}
                />
              )}
            </>
          )}

          {draft.kind === "sketch" && sketchDof && (
            <>
              {draft.references.length === 0 && planeSourceFields(t("modeling.field.datumPlane"))}
              <span className={`status-pill${sketchDof.status === "fully" ? " is-ok" : sketchDof.status === "over" ? " is-error" : " is-warn"}`}>
                {sketchDof.label}
              </span>
              <span className="mini-badge">
                {t("modeling.dashboard.sketchCounts", { entities: draft.sketchEntities.length, constraints: draft.sketchConstraints.length })}
              </span>
            </>
          )}

          {draft.kind === "sheet_metal_base_flange" && (
            <>
              {numInput(t("modeling.field.sheetThickness"), draft.thicknessMm, "mm", (v) => patch({ thicknessMm: Math.max(0.1, v) }), { min: 0.1, step: 0.1 })}
              {numInput(t("modeling.field.bendRadius"), draft.bendRadiusMm, "mm", (v) => patch({ bendRadiusMm: Math.max(0.1, v) }), { min: 0.1, step: 0.1 })}
              {kFactorField()}
              {reliefKindField()}
            </>
          )}

          {draft.kind === "sheet_metal_edge_flange" && (
            <>
              {numInput(t("modeling.field.bendAngle"), draft.bendAngleDeg, "°", (v) => patch({ bendAngleDeg: Math.max(1, Math.min(179, v)) }), { min: 1, max: 179, step: 5 })}
              {numInput(t("modeling.field.flangeLength"), draft.flangeLengthMm, "mm", (v) => patch({ flangeLengthMm: Math.max(0.5, v) }), { min: 0.5 })}
              {numInput(t("modeling.field.innerRadius"), draft.bendRadiusMm, "mm", (v) => patch({ bendRadiusMm: Math.max(0.1, v) }), { min: 0.1, step: 0.1 })}
              {bendSideField()}
              {bendPositionField()}
              {kFactorField()}
              {reliefKindField()}
            </>
          )}

          {draft.kind === "sheet_metal_curl" && (
            <>
              {numInput(t("modeling.field.innerRadius"), draft.bendRadiusMm, "mm", (v) => patch({ bendRadiusMm: Math.max(0.1, v) }), { min: 0.1, step: 0.1 })}
              {numInput(t("modeling.field.curlAngle"), draft.curlSweepAngleDeg, "°", (v) => patch({ curlSweepAngleDeg: Math.max(15, Math.min(330, v)) }), { min: 15, max: 330, step: 15 })}
              {bendSideField()}
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  checked={draft.symmetricUCrimp}
                  onChange={(event) => patch({ symmetricUCrimp: event.target.checked })}
                />
                <span>{t("modeling.field.symmetricCrimp")}</span>
              </label>
              {kFactorField()}
              {reliefKindField()}
            </>
          )}
        </div>

        {/* Right Controls: Slide-up Advanced + Apply + Confirm + Cancel */}
        <div className="fd-actions">
          {(draft.kind === "sheet_metal_edge_flange" || draft.kind === "sheet_metal_curl" || draft.kind === "hole" || draft.kind === "chamfer" || draft.kind === "sketch") && (
            <button
              type="button"
              className={`fd-btn${draft.advancedOpen ? " is-active" : ""}`}
              onClick={() => patch({ advancedOpen: !draft.advancedOpen })}
              title={t("modeling.dashboard.toggleOptions")}
            >
              <span>{t("modeling.dashboard.moreOptions")}</span>
              <CadIcon name="chevronDown" size={11} />
            </button>
          )}

          {meta.supportsApplyContinuous && (
            <button
              type="button"
              className="fd-btn"
              title={effectiveValidationError ?? t("modeling.dashboard.applyAndContinue")}
              disabled={Boolean(effectiveValidationError)}
              onClick={onApply}
            >
              {t("modeling.action.apply")}
            </button>
          )}

          <button
            type="button"
            className="fd-btn is-confirm"
            title={offlineStepPreview
              ? t("modeling.dashboard.offlineStep")
              : (effectiveValidationError ?? t("modeling.dashboard.confirmHint"))}
            disabled={Boolean(effectiveValidationError) && !offlineStepPreview}
            onClick={onConfirm}
          >
            <CadIcon name="check" size={13} />
            <span>{draft.kind === "sketch" ? t("modeling.dashboard.finishSketch") : t("modeling.action.confirm")}</span>
          </button>

          <button
            type="button"
            className="fd-btn is-cancel"
            title={t("modeling.dashboard.cancelHint")}
            onClick={onCancel}
          >
            <CadIcon name="close" size={13} />
          </button>
        </div>
      </div>

      {/* Creo Slide-up / Slide-down Advanced Options Panel */}
      {draft.advancedOpen && (
        <div className="fd-advanced-drawer">
          {(draft.kind === "sheet_metal_edge_flange" || draft.kind === "sheet_metal_curl") && <>
            <div className="fd-advanced-row">
              {vectorInputs(t("modeling.field.edgeStart"), "bendLineStartMm", "mm")}
              {vectorInputs(t("modeling.field.edgeEnd"), "bendLineEndMm", "mm")}
            </div>
            <div className="fd-advanced-row">
              {vectorInputs(t("modeling.field.sheetNormal"), "sheetNormal", "")}
              {vectorInputs(t("modeling.field.outwardDirection"), "outwardDirection", "")}
            </div>
          </>}
          {draft.kind === "hole" && <>
            <div className="fd-advanced-row">{vectorInputs(t("modeling.field.holeCenter"), "holeOriginMm", "mm")}</div>
            <div className="fd-advanced-row">{vectorInputs(t("modeling.field.drillDirection"), "holeAxis", "")}</div>
          </>}
          {draft.kind === "hole" && (
            <div className="fd-advanced-row">
              {numInput(t("modeling.field.counterboreDiameter"), draft.cboreDiameterMm, "mm", (v) => patch({ cboreDiameterMm: Math.max(1, v) }), { min: 1 })}
              {numInput(t("modeling.field.counterboreDepth"), draft.cboreDepthMm, "mm", (v) => patch({ cboreDepthMm: Math.max(0.5, v) }), { min: 0.5 })}
              <label className="fd-field">
                <span className="fd-field-label">{t("modeling.field.clearanceFit")}</span>
                <select
                  className="fd-select"
                  value={draft.holeClearance}
                  onChange={(event) => patch({ holeClearance: event.target.value as FastenerClearance })}
                >
                  <option value="close">{t("modeling.field.fitClose")}</option>
                  <option value="normal">{t("modeling.field.fitNormal")}</option>
                  <option value="loose">{t("modeling.field.fitLoose")}</option>
                </select>
              </label>
            </div>
          )}

          {draft.kind === "chamfer" && (
            <div className="fd-advanced-row">
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  checked={draft.chamferSymmetric}
                  onChange={(event) => patch({ chamferSymmetric: event.target.checked })}
                />
                <span>{t("modeling.field.symmetricChamfer")}</span>
              </label>
            </div>
          )}

          {draft.kind === "sketch" && (
            <div className="fd-advanced-row">
              <span className="fd-field-label">{t("modeling.dashboard.currentSketchEntities")}</span>
              <div className="fd-collector-chips">
                {draft.sketchEntities.map((ent) => (
                  <span key={ent.id} className="fd-ref-chip">
                    <span>{ent.kind}:{ent.id}</span>
                  </span>
                ))}
                {draft.sketchEntities.length === 0 && <span className="muted-text">{t("modeling.dashboard.addSketchGeometry")}</span>}
              </div>
            </div>
          )}
        </div>
      )}
    </section>
  );
}


interface DashboardNumberOptions {
  readonly min?: number;
  readonly max?: number;
  readonly step?: number;
  readonly width?: number;
  readonly allowEmpty?: boolean;
  readonly testId?: string;
}

function DashboardNumberField({ label, value, unit, onSet, options, onValidityChange }: {
  readonly label: string;
  readonly value: number;
  readonly unit: string;
  readonly onSet: (value: number) => void;
  readonly options?: DashboardNumberOptions;
  readonly onValidityChange?: (fieldId: string, valid: boolean) => void;
}) {
  const fieldId = useId();
  return (
    <label className="fd-field">
      <span className="fd-field-label">{label}</span>
      <EngineeringNumberInput
        value={value}
        commitOnChange
        onValidityChange={onValidityChange ? (valid) => onValidityChange(fieldId, valid) : undefined}
        onCommit={onSet}
        min={options?.min}
        max={options?.max}
        step={options?.step ?? 0.5}
        allowEmpty={options?.allowEmpty}
        className="fd-num-input"
        inputWrapClassName="fd-num-wrap"
        testId={options?.testId}
        style={options?.width ? { width: options.width } : undefined}
        suffix={unit ? <span className="fd-unit">{unit}</span> : undefined}
      />
    </label>
  );
}
