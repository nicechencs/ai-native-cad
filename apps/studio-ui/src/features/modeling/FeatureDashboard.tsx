import { Fragment } from "react";
import {
  createFeatureDashboardDraft,
  DEFAULT_PARAMETRIC_CURVE,
  ENGINEERING_FEATURE_TITLES,
  engineeringNumberFields,
  estimateSketchDof,
  EXTRUDE_DEPTH_LABELS,
  featureDashboardMeta,
  isEngineeringFeatureKind,
  PARAMETRIC_CURVE_FIELDS,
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
import { BROWSER_STEP_MODELING_BLOCKED_MESSAGE } from "../../preview/stepPreview.ts";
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
  if (!draft) return null;

  const meta = featureDashboardMeta(draft);
  const engineeringKind = draft.engineeringKind;
  const validationError = featureDashboardValidationError(draft);
  const targetType = featureDashboardTargetType(draft);
  const patch = (partial: Partial<FeatureDashboardDraft>) => onChange({ ...draft, ...partial });
  const sketchDof = draft.kind === "sketch"
    ? estimateSketchDof(draft.sketchEntities, draft.sketchConstraints)
    : null;

  const numInput = (
    label: string,
    value: number,
    unit: string,
    onSet: (n: number) => void,
    options?: {
      readonly min?: number;
      readonly max?: number;
      readonly step?: number;
      readonly width?: number;
      readonly allowEmpty?: boolean;
      readonly testId?: string;
    },
  ) => (
    <label className="fd-field">
      <span className="fd-field-label">{label}</span>
      <span className="fd-num-wrap">
        <input
          type="number"
          className="fd-num-input"
          data-testid={options?.testId}
          style={options?.width ? { width: options.width } : undefined}
          min={options?.min}
          max={options?.max}
          step={options?.step ?? 0.5}
          value={options?.allowEmpty && !Number.isFinite(value) ? "" : value}
          onChange={(event) => {
            const parsed = event.target.valueAsNumber;
            if (Number.isFinite(parsed) || options?.allowEmpty) onSet(parsed);
          }}
        />
        {unit && <span className="fd-unit">{unit}</span>}
      </span>
    </label>
  );

  const nodeSelect = (
    label: string,
    type: DashboardReferenceOption["type"],
    value: string,
    onSelect: (id: string) => void,
    placeholder = "请选择",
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
        {numInput(`${label} ${axis}`, draft[field][index]!, unit, (value) => {
          const vector: [number, number, number] = [...draft[field]];
          vector[index] = value;
          patch({ [field]: vector });
        }, { width: 52, allowEmpty: true, step: 0.1 })}
      </Fragment>
    ));

  const bendSideField = () => (
    <label className="fd-field">
      <span className="fd-field-label">折弯方向</span>
      <select
        className="fd-select"
        value={draft.bendSide}
        onChange={(event) => patch({ bendSide: event.target.value as SheetMetalBendSide })}
      >
        <option value="up">向上 (Up)</option>
        <option value="down">向下 (Down)</option>
      </select>
    </label>
  );

  const bendPositionField = () => (
    <label className="fd-field">
      <span className="fd-field-label">折弯位置</span>
      <select
        className="fd-select"
        value={draft.bendPosition}
        onChange={(event) => patch({ bendPosition: event.target.value as SheetMetalBendPosition })}
      >
        <option value="bend_outside">折弯在外 (Bend Outside)</option>
        <option value="material_inside">料内 (Material Inside)</option>
        <option value="material_outside">料外 (Material Outside)</option>
      </select>
    </label>
  );

  const reliefKindField = () => (
    <label className="fd-field">
      <span className="fd-field-label">止裂槽</span>
      <select
        className="fd-select"
        value={draft.reliefKind}
        onChange={(event) => patch({ reliefKind: event.target.value as SheetMetalReliefKind })}
      >
        <option value="none">无 (None)</option>
        <option value="rectangular">矩形 (Rectangular)</option>
        <option value="obround">腰形 (Obround)</option>
      </select>
    </label>
  );

  const kFactorField = () =>
    numInput("K 因子", draft.kFactor, "", (v) => patch({ kFactor: Math.min(0.99, Math.max(0.01, v)) }), {
      min: 0.01,
      max: 0.99,
      step: 0.02,
      width: 52,
    });

  const planeSourceFields = (label: string) => (
    <>
      <label className="fd-field">
        <span className="fd-field-label">{label}来源</span>
        <select
          className="fd-select"
          value={draft.planeSourceMode}
          onChange={(event) => patch({ planeSourceMode: event.target.value as FeatureDashboardDraft["planeSourceMode"] })}
        >
          <option value="datum">基础基准面</option>
          <option value="frame_ref">参考坐标系</option>
          <option value="plane_ref">基准参考面</option>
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
            <option value="xy">XY 平面</option>
            <option value="xz">XZ 平面</option>
            <option value="yz">YZ 平面</option>
          </select>
        </label>
      )}
      {draft.planeSourceMode === "frame_ref" &&
        nodeSelect("坐标系", "frame", draft.planeSourceFrameId, (id) => patch({ planeSourceFrameId: id }))}
      {draft.planeSourceMode === "plane_ref" &&
        nodeSelect("参考面", "plane", draft.planeSourcePlaneId, (id) => patch({ planeSourcePlaneId: id }))}
      {numInput("偏移", draft.planeOffsetMm, "mm", (v) => patch({ planeOffsetMm: v }), { step: 0.5, width: 56 })}
    </>
  );

  return (
    <section
      className={`feature-dashboard${draft.kind === "sketch" ? " is-sketch" : ""}`}
      role="region"
      aria-label={`${meta.title} 特征仪表板`}
    >
      <div className="fd-main-row">
        <div className="fd-identity">
          <span className="fd-icon-badge">
            <CadIcon name={dashboardIcon(engineeringKind ?? draft.kind)} size={15} />
          </span>
          <input
            type="text"
            className="fd-name-input"
            aria-label="特征名称"
            value={draft.featureName}
            onChange={(event) => patch({ featureName: event.target.value })}
          />
        </div>

        {/* Creo-style Reference Collector (yellow/amber active highlight when awaiting pick) */}
        {meta.collectorTarget !== "none" && (
          <div
            className={`fd-collector${draft.references.length === 0 ? " is-collecting" : " is-filled"}`}
            title={`${meta.collectorLabel}：在 3D 视口点击几何体即可收集`}
          >
            <span className="fd-collector-label">{meta.collectorLabel}</span>
            {draft.references.length === 0 ? (
              <span className="fd-collector-placeholder">点击视口拾取…</span>
            ) : (
              <div className="fd-collector-chips">
                {draft.references.slice(0, 3).map((refId) => (
                  <span key={refId} className="fd-ref-chip">
                    <span>{refId}</span>
                    <button
                      type="button"
                      aria-label={`移除参考 ${refId}`}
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
                  title="清空收集器"
                  onClick={onClearReferences}
                >
                  清空
                </button>
              </div>
            )}
          </div>
        )}

        {/* Primary contextual parameters */}
        <div className="fd-params-strip">
          {targetType && nodeSelect(targetType === "sheet_metal" ? "钣金实体" : "目标实体", targetType,
            draft.targetSolidNodeId, (id) => patch({ targetSolidNodeId: id, ...(draft.booleanToolNodeId === id ? { booleanToolNodeId: "" } : {}) }))}
          {(draft.kind === "extrude" || draft.kind === "revolve" || draft.kind === "sheet_metal_base_flange") &&
            nodeSelect("截面草图", "sketch", draft.sketchNodeId, (id) => patch({ sketchNodeId: id }))}
          {draft.kind === "boolean" && nodeSelect("工具实体", "solid", draft.booleanToolNodeId,
            (id) => patch({ booleanToolNodeId: id }), "请选择", [draft.targetSolidNodeId])}
          {draft.kind === "mate" && <>
            {nodeSelect("第一个零件", "component", draft.mateLeftNodeId,
              (id) => patch({ mateLeftNodeId: id }), "请选择", [draft.mateRightNodeId])}
            {nodeSelect("第二个零件", "component", draft.mateRightNodeId,
              (id) => patch({ mateRightNodeId: id }), "请选择", [draft.mateLeftNodeId])}
          </>}
          {draft.kind === "hole" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">孔型</span>
                <select
                  className="fd-select"
                  value={draft.holeMode}
                  onChange={(event) => patch({ holeMode: event.target.value as FeatureDashboardDraft["holeMode"] })}
                >
                  <option value="simple">通孔 / 简单孔</option>
                  <option value="counterbore">沉头孔</option>
                  <option value="countersink">沉锥孔</option>
                  <option value="standard">ISO 标准孔</option>
                </select>
              </label>

              {draft.holeMode === "standard" ? (
                <>
                  <label className="fd-field">
                    <span className="fd-field-label">规格</span>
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
                    <span className="fd-field-label">标准</span>
                    <select
                      className="fd-select"
                      value={draft.holeStandard}
                      onChange={(event) => patch({ holeStandard: event.target.value as FastenerHoleStandard })}
                    >
                      <option value="iso4762_counterbore">ISO 4762 沉头</option>
                      <option value="iso10642_countersink">ISO 10642 沉锥</option>
                      <option value="metric_clearance">公制通孔</option>
                      <option value="metric_tap_drill">螺纹底孔</option>
                    </select>
                  </label>
                </>
              ) : (
                numInput("孔径 Ø", draft.diameterMm, "mm", (v) => patch({ diameterMm: Math.max(0.5, v) }), { min: 0.5 })
              )}

              <label className="fd-field">
                <span className="fd-field-label">深度</span>
                <select
                  className="fd-select"
                  value={draft.holeDepthKind}
                  onChange={(event) => patch({ holeDepthKind: event.target.value as "through_all" | "blind" })}
                >
                  <option value="through_all">贯穿</option>
                  <option value="blind">盲孔</option>
                </select>
              </label>
              {draft.holeDepthKind === "blind" &&
                numInput("深", draft.depthMm, "mm", (v) => patch({ depthMm: Math.max(0.5, v) }), { min: 0.5 })}
            </>
          )}

          {draft.kind === "fillet" && (
            <>
              {numInput("半径 R", draft.radiusMm, "mm", (v) => patch({ radiusMm: Math.max(0.2, v) }), { min: 0.2 })}
              <label className="fd-check-inline">
                <input type="checkbox" checked={draft.filletEndRadiusMm !== undefined}
                  onChange={(event) => patch({ filletEndRadiusMm: event.target.checked ? draft.radiusMm : undefined })} />
                <span>可变半径</span>
              </label>
              {draft.filletEndRadiusMm !== undefined && numInput("末端半径", draft.filletEndRadiusMm, "mm",
                (v) => patch({ filletEndRadiusMm: v }), { min: 0.01, step: 0.1 })}
            </>
          )}

          {draft.kind === "chamfer" && (
            <>
              {numInput("距离 C", draft.chamferDistanceMm, "mm", (v) => patch({ chamferDistanceMm: Math.max(0.2, v) }), { min: 0.2 })}
              {!draft.chamferSymmetric &&
                numInput("距离 C2", draft.chamferDistance2Mm, "mm", (v) => patch({ chamferDistance2Mm: Math.max(0.2, v) }), { min: 0.2 })}
            </>
          )}

          {(draft.kind === "primitive_box" || draft.kind === "primitive_cylinder") && (
            <label className="fd-field">
              <span className="fd-field-label">特征类型</span>
              <select className="fd-select" value={engineeringKind ?? draft.kind} onChange={(event) => {
                const kind = event.target.value;
                if (kind !== "primitive_box" && kind !== "primitive_cylinder" && !isEngineeringFeatureKind(kind)) return;
                onChange({ ...createFeatureDashboardDraft(kind), graphAvailable: draft.graphAvailable,
                  graphReferences: draft.graphReferences, targetSolidNodeId: draft.targetSolidNodeId });
              }}>
                <option value="primitive_box">长方体</option><option value="primitive_cylinder">圆柱体</option>
                {Object.entries(ENGINEERING_FEATURE_TITLES).map(([kind, title]) => <option key={kind} value={kind}>{title}</option>)}
              </select>
            </label>
          )}
          {engineeringKind && <>
            {engineeringNumberFields(engineeringKind).map(([field, [label, unit, fallback]]) => {
              if (field.startsWith("custom_") && !draft.engineeringCustomKeyway) return null;
              return <Fragment key={field}>{numInput(label, draft.engineeringValues?.[field] ?? fallback, unit,
                (value) => patch({ engineeringValues: { ...draft.engineeringValues, [field]: value } }),
                { step: field === "teeth" ? 1 : 0.1 })}</Fragment>;
            })}
            {engineeringKind !== "split_body" && vectorInputs("原点", "positionMm", "mm")}
            {(engineeringKind === "spur_gear" || engineeringKind === "helical_gear") && <label className="fd-check-inline">
              <input type="checkbox" checked={Boolean(draft.engineeringKeyway)}
                onChange={(event) => patch({ engineeringKeyway: event.target.checked })} />轴孔键槽
            </label>}
            {engineeringKind === "keyway_bore" && <>
              <label className="fd-check-inline"><input type="checkbox" checked={Boolean(draft.engineeringCustomKeyway)}
                onChange={(event) => patch({ engineeringCustomKeyway: event.target.checked })} /> 自定义键槽（不用 DIN 6885）</label>
              <label className="fd-field"><span className="fd-field-label">孔深方式</span>
                <select className="fd-select" value={draft.holeDepthKind} onChange={(event) => patch({ holeDepthKind: event.target.value === "blind" ? "blind" : "through_all" })}>
                  <option value="through_all">通孔</option><option value="blind">盲孔</option>
                </select>
              </label>
              {draft.holeDepthKind === "blind" && numInput("孔深", draft.depthMm, "mm", (v) => patch({ depthMm: v }), { min: 0.01 })}
            </>}
            {engineeringKind === "helical_spring" && <>
              <label className="fd-field"><span className="fd-field-label">端部形式</span>
                <select className="fd-select" value={draft.springEndStyle ?? "closed_ground"}
                  onChange={(event) => patch({ springEndStyle: event.target.value as FeatureDashboardDraft["springEndStyle"] })}>
                  <option value="open">开放</option><option value="closed">并紧</option><option value="closed_ground">并紧磨平</option>
                </select>
              </label>
              <label className="fd-check-inline"><input type="checkbox" checked={Boolean(draft.springLeftHanded)}
                onChange={(event) => patch({ springLeftHanded: event.target.checked })} /> 左旋</label>
            </>}
            {engineeringKind === "split_body" && <>
              <label className="fd-field"><span className="fd-field-label">分割工具</span>
                <select className="fd-select" value={draft.splitToolMode ?? "plane"}
                  onChange={(event) => patch({ splitToolMode: event.target.value === "solid" ? "solid" : "plane" })}>
                  <option value="plane">平面</option><option value="solid">实体</option>
                </select>
              </label>
              {draft.splitToolMode === "solid"
                ? nodeSelect("工具实体", "solid", draft.booleanToolNodeId, (id) => patch({ booleanToolNodeId: id }), "请选择", [draft.targetSolidNodeId])
                : <>
                  <label className="fd-field"><span className="fd-field-label">分割平面</span>
                    <select className="fd-select" value={draft.datumPlane} onChange={(event) => patch({ datumPlane: event.target.value as DatumPlane })}>
                      <option value="xy">XY</option><option value="xz">XZ</option><option value="yz">YZ</option>
                    </select>
                  </label>
                  {numInput("平面偏移", draft.planeOffsetMm, "mm", (v) => patch({ planeOffsetMm: v }))}
                </>}
              <label className="fd-check-inline"><input type="checkbox" checked={draft.splitKeepPositive ?? true}
                onChange={(event) => patch({ splitKeepPositive: event.target.checked })} /> {draft.splitToolMode === "solid" ? "保留内部" : "保留正侧"}</label>
            </>}
          </>}

          {draft.kind === "primitive_box" && !engineeringKind && (
            <>
              {numInput("长 X", draft.widthMm, "mm", (v) => patch({ widthMm: Math.max(1, v) }), { min: 1 })}
              {numInput("宽 Y", draft.lengthMm, "mm", (v) => patch({ lengthMm: Math.max(1, v) }), { min: 1 })}
              {numInput("高 Z", draft.heightMm, "mm", (v) => patch({ heightMm: Math.max(1, v) }), { min: 1 })}
            </>
          )}

          {draft.kind === "primitive_cylinder" && (
            <>
              {numInput("直径 Ø", draft.diameterMm, "mm", (v) => patch({ diameterMm: Math.max(1, v) }), { min: 1 })}
              {numInput("高度 H", draft.heightMm, "mm", (v) => patch({ heightMm: Math.max(1, v) }), { min: 1 })}
            </>
          )}

          {draft.kind === "extrude" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">终止方式</span>
                <select className="fd-select" value={draft.extrudeDepthMode ?? "blind"}
                  onChange={(event) => patch({ extrudeDepthMode: event.target.value as keyof typeof EXTRUDE_DEPTH_LABELS })}>
                  {Object.entries(EXTRUDE_DEPTH_LABELS).map(([mode, label]) => <option key={mode} value={mode}>{label}</option>)}
                </select>
              </label>
              {(draft.extrudeDepthMode ?? "blind") === "blind" &&
                numInput("拉伸距离", draft.heightMm, "mm", (v) => patch({ heightMm: Math.max(0.5, v) }), { min: 0.5 })}
              {draft.extrudeDepthMode === "up_to_face" && <label className="fd-field">
                <span className="fd-field-label">终止面引用</span>
                <input className="fd-select" value={draft.extrudeEndFace ?? ""}
                  onChange={(event) => patch({ extrudeEndFace: event.target.value })} />
              </label>}
              <label className="fd-field">
                <span className="fd-field-label">布尔</span>
                <select
                  className="fd-select"
                  value={draft.bodyOp}
                  onChange={(event) => patch({ bodyOp: event.target.value as FeatureBodyOp })}
                >
                  <option value="join">合并</option>
                  <option value="cut">切除</option>
                  <option value="new_body">新建实体</option>
                  <option value="intersect">求交</option>
                </select>
              </label>
              {(draft.extrudeDepthMode ?? "blind") === "blind" && <label className="fd-check-inline">
                <input type="checkbox" checked={draft.symmetric}
                  onChange={(event) => patch({ symmetric: event.target.checked })} />
                <span>对称</span>
              </label>}
            </>
          )}

          {draft.kind === "revolve" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">旋转轴</span>
                <select className="fd-select" value={draft.revolveAxis}
                  onChange={(event) => patch({ revolveAxis: event.target.value as FeatureDashboardDraft["revolveAxis"] })}>
                  <option value="x">X</option>
                  <option value="y">Y</option>
                  <option value="z">Z</option>
                </select>
              </label>
              {nodeSelect(
                "轴参考坐标系",
                "frame",
                draft.revolveAxisFrameId,
                (id) => patch({ revolveAxisFrameId: id }),
                "全局坐标系 / 无",
                [],
                "fd-revolve-axis-frame",
              )}
              {nodeSelect(
                "轴经过基准点",
                "point3",
                draft.revolveAxisPointId,
                (id) => patch({ revolveAxisPointId: id }),
                "全局坐标系 / 无",
                [],
                "fd-revolve-axis-point",
              )}
              {numInput("旋转角", draft.angleDeg, "°", (v) => patch({ angleDeg: Math.max(1, Math.min(360, v)) }), { min: 1, max: 360, step: 15 })}
              <label className="fd-field">
                <span className="fd-field-label">布尔</span>
                <select
                  className="fd-select"
                  value={draft.bodyOp}
                  onChange={(event) => patch({ bodyOp: event.target.value as FeatureBodyOp })}
                >
                  <option value="join">合并</option>
                  <option value="cut">切除</option>
                  <option value="new_body">新建实体</option>
                </select>
              </label>
            </>
          )}

          {draft.kind === "sweep" && (
            <>
              {nodeSelect("截面草图", "sketch", draft.sweepProfileId, (id) => patch({
                sweepProfileId: id,
                sweepPathSketchId: id === draft.sweepPathSketchId ? "" : draft.sweepPathSketchId,
              }))}
              <label className="fd-field">
                <span className="fd-field-label">路径来源</span>
                <select
                  className="fd-select"
                  value={draft.sweepPathMode}
                  onChange={(event) => patch({ sweepPathMode: event.target.value as FeatureDashboardDraft["sweepPathMode"] })}
                >
                  <option value="sketch">草图</option>
                  <option value="polyline">坐标折线</option>
                  <option value="curve_3d">3D 曲线</option>
                </select>
              </label>
              {draft.sweepPathMode === "sketch" ? (
                nodeSelect("路径草图", "sketch", draft.sweepPathSketchId,
                  (id) => patch({ sweepPathSketchId: id }), "请选择", [draft.sweepProfileId])
              ) : draft.sweepPathMode === "curve_3d" ? (
                nodeSelect("3D 曲线", "curve_3d", draft.sweepPathCurveId,
                  (id) => patch({ sweepPathCurveId: id }))
              ) : (
                <label className="fd-field">
                  <span className="fd-field-label">路径点（mm，用分号分隔）</span>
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
                <span>保持法向</span>
              </label>
              {numInput("扭转角", draft.sweepTwistDeg, "°", (v) => patch({ sweepTwistDeg: v }), {
                step: 15,
                width: 56,
                allowEmpty: true,
                testId: "fd-sweep-twist",
              })}
              {numInput("末端缩放", draft.sweepEndScale, "", (v) => patch({ sweepEndScale: v }), {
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
                  <button type="button" aria-label={`移除截面 ${index + 1}`}
                    onClick={() => patch({ loftSectionIds: draft.loftSectionIds.filter((section) => section !== id) })}>
                    <CadIcon name="close" size={11} />
                  </button>
                </span>
              ))}
              {nodeSelect(`添加截面 ${draft.loftSectionIds.length + 1}`, "sketch", "", (id) => {
                if (id) patch({ loftSectionIds: [...draft.loftSectionIds, id] });
              }, "选择草图", [...draft.loftSectionIds, ...draft.loftGuideIds])}
              {draft.loftGuideIds.map((id, index) => (
                <span className="fd-ref-chip" key={`guide-${id}`} data-testid={`fd-loft-guide-chip-${index}`}>
                  引导 {index + 1}. {draft.graphReferences.find((ref) => ref.id === id)?.name ?? id}
                  <button type="button" aria-label={`移除引导线 ${index + 1}`}
                    onClick={() => patch({ loftGuideIds: draft.loftGuideIds.filter((guide) => guide !== id) })}>
                    <CadIcon name="close" size={11} />
                  </button>
                </span>
              ))}
              <label className="fd-field">
                <span className="fd-field-label">添加引导线 (可选)</span>
                <select
                  className="fd-select"
                  data-testid="fd-loft-guide-select"
                  value=""
                  onChange={(event) => {
                    const id = event.target.value;
                    if (id) patch({ loftGuideIds: [...draft.loftGuideIds, id] });
                  }}
                >
                  <option value="">选择曲线或草图</option>
                  {draft.graphReferences
                    .filter((ref) =>
                      (ref.type === "curve_3d" || ref.type === "sketch")
                      && !draft.loftSectionIds.includes(ref.id)
                      && !draft.loftGuideIds.includes(ref.id))
                    .map((ref) => (
                      <option key={ref.id} value={ref.id}>
                        {ref.name} ({ref.id}) [{ref.type === "curve_3d" ? "3D曲线" : "草图"}]
                      </option>
                    ))}
                </select>
              </label>
            </>
          )}

          {draft.kind === "datum_point" && (
            <>
              {nodeSelect("父坐标系", "frame", draft.parentFrameId, (id) => patch({ parentFrameId: id }), "全局坐标系")}
              {vectorInputs("坐标", "positionMm", "mm")}
            </>
          )}

          {draft.kind === "datum_frame" && (
            <>
              {nodeSelect("父坐标系", "frame", draft.parentFrameId, (id) => patch({ parentFrameId: id }), "全局坐标系")}
              <label className="fd-field">
                <span className="fd-field-label">构建方式</span>
                <select
                  className="fd-select"
                  value={draft.datumFrameMode}
                  onChange={(event) => patch({ datumFrameMode: event.target.value as FeatureDashboardDraft["datumFrameMode"] })}
                >
                  <option value="pose">位姿平移/旋转</option>
                  <option value="three_point_refs">三点定系</option>
                  <option value="on_curve">曲线标架</option>
                </select>
              </label>
              {draft.datumFrameMode === "pose" && (
                <>
                  {vectorInputs("原点", "positionMm", "mm")}
                  {vectorInputs("旋转", "rotationDeg", "°")}
                </>
              )}
              {draft.datumFrameMode === "three_point_refs" && (
                (["原点 P1", "X 向点 P2", "XY 面点 P3"] as const).map((label, idx) => (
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
                      "选择基准点",
                      draft.datumFramePointIds.filter((_, i) => i !== idx && Boolean(draft.datumFramePointIds[i])),
                    )}
                  </Fragment>
                ))
              )}
              {draft.datumFrameMode === "on_curve" && (
                <>
                  {nodeSelect("3D 曲线", "curve_3d", draft.datumFrameCurveId,
                    (id) => patch({ datumFrameCurveId: id }))}
                  {numInput("曲线参数 t", draft.datumFrameCurveParam, "",
                    (v) => patch({ datumFrameCurveParam: Math.min(1, Math.max(0, v)) }), { min: 0, max: 1, step: 0.05, width: 56 })}
                  <label className="fd-check-inline">
                    <input
                      type="checkbox"
                      checked={draft.datumFrameUpHintEnabled}
                      onChange={(event) => patch({ datumFrameUpHintEnabled: event.target.checked })}
                    />
                    <span>向上参考</span>
                  </label>
                  {draft.datumFrameUpHintEnabled && vectorInputs("向上", "datumFrameUpHint", "")}
                </>
              )}
            </>
          )}

          {draft.kind === "datum_plane" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">构建方式</span>
                <select
                  className="fd-select"
                  value={draft.datumPlaneMode}
                  onChange={(event) => patch({ datumPlaneMode: event.target.value as FeatureDashboardDraft["datumPlaneMode"] })}
                >
                  <option value="from_frame">坐标系平面</option>
                  <option value="offset_datum">全局基准面偏移</option>
                  <option value="through_three_points">三点定面</option>
                  <option value="normal_to_curve">曲线法向面</option>
                </select>
              </label>
              {(draft.datumPlaneMode === "from_frame" || draft.datumPlaneMode === "offset_datum") && (
                <>
                  {draft.datumPlaneMode === "from_frame" &&
                    nodeSelect("参考坐标系", "frame", draft.datumPlaneSourceFrameId,
                      (id) => patch({ datumPlaneSourceFrameId: id }))}
                  <label className="fd-field">
                    <span className="fd-field-label">主平面</span>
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
                  {numInput("法向偏移", draft.datumPlaneOffsetMm, "mm",
                    (v) => patch({ datumPlaneOffsetMm: v }), { step: 0.5, width: 56 })}
                </>
              )}
              {draft.datumPlaneMode === "through_three_points" && (
                (["原点 P1", "X 向点 P2", "平面点 P3"] as const).map((label, idx) => (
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
                      "选择基准点",
                      draft.datumPlanePointIds.filter((_, i) => i !== idx && Boolean(draft.datumPlanePointIds[i])),
                    )}
                  </Fragment>
                ))
              )}
              {draft.datumPlaneMode === "normal_to_curve" && (
                <>
                  {nodeSelect("3D 曲线", "curve_3d", draft.datumPlaneCurveId,
                    (id) => patch({ datumPlaneCurveId: id }))}
                  {numInput("曲线参数 t", draft.datumPlaneCurveParam, "",
                    (v) => patch({ datumPlaneCurveParam: Math.min(1, Math.max(0, v)) }), { min: 0, max: 1, step: 0.05, width: 56 })}
                </>
              )}
            </>
          )}

          {draft.kind === "curve_3d" && (
            <>
              {nodeSelect("父坐标系", "frame", draft.parentFrameId, (id) => patch({ parentFrameId: id }), "全局坐标系")}
              <label className="fd-field">
                <span className="fd-field-label">曲线类型</span>
                <select
                  className="fd-select"
                  value={draft.curveKind}
                  onChange={(event) => patch({ curveKind: event.target.value as FeatureDashboardDraft["curveKind"] })}
                >
                  <option value="spline_interpolate">插值样条</option>
                  <option value="polyline">空间折线</option>
                  <option value="helix">螺旋线</option>
                  <option value="parametric">参数曲线</option>
                </select>
              </label>
              {draft.curveKind === "parametric" ? <>
                {(Object.keys(PARAMETRIC_CURVE_FIELDS) as (keyof typeof PARAMETRIC_CURVE_FIELDS)[]).map((field) => (
                  <label className="fd-field" key={field}><span className="fd-field-label">{PARAMETRIC_CURVE_FIELDS[field]}</span>
                    <input className="fd-select" value={(draft.parametricCurve ?? DEFAULT_PARAMETRIC_CURVE)[field] ?? "t"}
                      onChange={(event) => patch({ parametricCurve: { ...(draft.parametricCurve ?? DEFAULT_PARAMETRIC_CURVE), [field]: event.target.value } })} />
                  </label>
                ))}
                <label className="fd-check-inline"><input type="checkbox" checked={Boolean(draft.parametricCurve?.closed)}
                  onChange={(event) => patch({ parametricCurve: { ...(draft.parametricCurve ?? DEFAULT_PARAMETRIC_CURVE), closed: event.target.checked } })} /> 闭合曲线</label>
              </> : draft.curveKind === "helix" ? (
                <>
                  {numInput("半径 R", draft.curveHelixRadiusMm, "mm",
                    (v) => patch({ curveHelixRadiusMm: Math.max(0.1, v) }), { min: 0.1, step: 0.5, width: 56 })}
                  {numInput("螺距 P", draft.curveHelixPitchMm, "mm",
                    (v) => patch({ curveHelixPitchMm: Math.max(0.1, v) }), { min: 0.1, step: 0.5, width: 56 })}
                  {numInput("圈数", draft.curveHelixTurns, "圈",
                    (v) => patch({ curveHelixTurns: Math.max(0.1, v) }), { min: 0.1, step: 0.5, width: 52 })}
                  {vectorInputs("原点", "curveHelixOriginMm", "mm")}
                  <label className="fd-check-inline">
                    <input
                      type="checkbox"
                      checked={draft.curveHelixLeftHanded}
                      onChange={(event) => patch({ curveHelixLeftHanded: event.target.checked })}
                    />
                    <span>左旋</span>
                  </label>
                </>
              ) : (
                <>
                  {draft.curvePointIds.map((id, index) => (
                    <span className="fd-ref-chip" key={`${id}-${index}`}>
                      {index + 1}. {draft.graphReferences.find((ref) => ref.id === id)?.name ?? id}
                      <button
                        type="button"
                        aria-label={`移除控制点 ${index + 1}`}
                        onClick={() => patch({ curvePointIds: draft.curvePointIds.filter((_, i) => i !== index) })}
                      >
                        <CadIcon name="close" size={11} />
                      </button>
                    </span>
                  ))}
                  {nodeSelect(`添加控制点 ${draft.curvePointIds.length + 1}`, "point3", "", (id) => {
                    if (id) patch({ curvePointIds: [...draft.curvePointIds, id] });
                  }, "选择基准点")}
                  <label className="fd-check-inline">
                    <input
                      type="checkbox"
                      checked={draft.curveClosed}
                      onChange={(event) => patch({ curveClosed: event.target.checked })}
                    />
                    <span>闭合曲线</span>
                  </label>
                  {draft.curveKind === "spline_interpolate" && (
                    <>
                      <label className="fd-check-inline">
                        <input
                          type="checkbox"
                          checked={draft.curveStartTangentEnabled}
                          onChange={(event) => patch({ curveStartTangentEnabled: event.target.checked })}
                        />
                        <span>起点切向</span>
                      </label>
                      {draft.curveStartTangentEnabled && vectorInputs("起点切", "curveStartTangent", "")}
                      <label className="fd-check-inline">
                        <input
                          type="checkbox"
                          checked={draft.curveEndTangentEnabled}
                          onChange={(event) => patch({ curveEndTangentEnabled: event.target.checked })}
                        />
                        <span>终点切向</span>
                      </label>
                      {draft.curveEndTangentEnabled && vectorInputs("终点切", "curveEndTangent", "")}
                    </>
                  )}
                </>
              )}
            </>
          )}

          {draft.kind === "transform_solid" && (
            <>
              {nodeSelect("目标实体", "solid", draft.transformSolidId, (id) => patch({ transformSolidId: id }))}
              <label className="fd-field">
                <span className="fd-field-label">变换方式</span>
                <select className="fd-select" value={draft.transformMode}
                  onChange={(event) => patch({ transformMode: event.target.value === "frame_to_frame" ? "frame_to_frame" : "translate_rotate" })}>
                  <option value="translate_rotate">平移与旋转</option>
                  <option value="frame_to_frame">坐标系对齐</option>
                </select>
              </label>
              {draft.transformMode === "frame_to_frame" ? (
                <>
                  {nodeSelect("源坐标系", "frame", draft.transformFromFrameId, (id) => patch({
                    transformFromFrameId: id,
                    transformToFrameId: id === draft.transformToFrameId ? "" : draft.transformToFrameId,
                  }), "全局坐标系")}
                  {nodeSelect("目标坐标系", "frame", draft.transformToFrameId,
                    (id) => patch({ transformToFrameId: id }), "请选择", [draft.transformFromFrameId])}
                </>
              ) : (
                <>
                  {vectorInputs("平移", "positionMm", "mm")}
                  {vectorInputs("旋转", "rotationDeg", "°")}
                </>
              )}
              <label className="fd-field fd-check">
                <input type="checkbox" checked={draft.transformCopy}
                  onChange={(event) => patch({ transformCopy: event.target.checked })} />
                <span>保留并合并原实体</span>
              </label>
            </>
          )}

          {draft.kind === "shell" && (
            <>
              {numInput("壁厚", draft.thicknessMm, "mm", (v) => patch({ thicknessMm: Math.max(0.4, v) }), { min: 0.4 })}
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  checked={draft.inward}
                  onChange={(event) => patch({ inward: event.target.checked })}
                />
                <span>向内抽壳</span>
              </label>
            </>
          )}

          {draft.kind === "draft" && (
            <>
              {numInput("拔模角", draft.angleDeg, "°", (v) => patch({ angleDeg: Math.max(0.1, Math.min(45, v)) }), { min: 0.1, max: 45, step: 0.5 })}
              {planeSourceFields("中性面")}
            </>
          )}

          {draft.kind === "pattern" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">模式</span>
                <select
                  className="fd-select"
                  value={draft.patternType}
                  onChange={(event) => patch({ patternType: event.target.value as "linear" | "polar" })}
                >
                  <option value="polar">环形阵列</option>
                  <option value="linear">线性阵列</option>
                </select>
              </label>
              {numInput("数量", draft.patternCount, "个", (v) => patch({ patternCount: Math.max(2, Math.round(v)) }), { min: 2, step: 1, width: 48 })}
              {draft.patternType === "polar"
                ? numInput("总角度", draft.angleDeg, "°", (v) => patch({ angleDeg: Math.max(10, Math.min(360, v)) }), { min: 10, max: 360, step: 15 })
                : numInput("间距", draft.patternSpacingMm, "mm", (v) => patch({ patternSpacingMm: Math.max(1, v) }), { min: 1 })}
              {nodeSelect(
                "参考坐标系",
                "frame",
                draft.patternFrameId,
                (id) => patch({ patternFrameId: id }),
                "全局坐标系 / 无",
                [],
                "fd-pattern-frame",
              )}
              {draft.patternType === "polar" && nodeSelect(
                "轴基准点",
                "point3",
                draft.patternAxisPointId,
                (id) => patch({ patternAxisPointId: id }),
                "全局坐标系 / 无",
                [],
                "fd-pattern-axis-point",
              )}
            </>
          )}

          {draft.kind === "mirror" && (
            <>
              {planeSourceFields("对称平面")}
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  checked={draft.keepOriginal}
                  onChange={(event) => patch({ keepOriginal: event.target.checked })}
                />
                <span>保留原体</span>
              </label>
            </>
          )}

          {draft.kind === "boolean" && (
            <label className="fd-field">
              <span className="fd-field-label">运算类型</span>
              <select
                className="fd-select"
                value={draft.booleanOp}
                onChange={(event) => patch({ booleanOp: event.target.value as BooleanOpKind })}
              >
                <option value="union">布尔合并 (Union)</option>
                <option value="subtract">布尔切除 (Subtract)</option>
                <option value="intersect">布尔求交 (Intersect)</option>
              </select>
            </label>
          )}

          {draft.kind === "direct_edit" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">操作</span>
                <select
                  className="fd-select"
                  value={draft.directEditOp}
                  onChange={(event) => patch({ directEditOp: event.target.value as FeatureDashboardDraft["directEditOp"] })}
                >
                  <option value="offset">偏移面 (Offset)</option>
                  <option value="move">移动面 (Move)</option>
                  <option value="delete_and_heal">删面修补</option>
                </select>
              </label>
              {draft.directEditOp !== "delete_and_heal" &&
                numInput("偏移量", draft.offsetMm, "mm", (v) => patch({ offsetMm: v }), { step: 0.5 })}
            </>
          )}

          {draft.kind === "mate" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">配合类型</span>
                <select
                  className="fd-select"
                  value={draft.mateKind}
                  onChange={(event) => patch({ mateKind: event.target.value as MateKindSpec["kind"] })}
                >
                  <option value="coincident">重合 (Coincident)</option>
                  <option value="concentric">同心 (Concentric)</option>
                  <option value="distance">距离 (Distance)</option>
                  <option value="angle">角度 (Angle)</option>
                  <option value="parallel">平行 (Parallel)</option>
                  <option value="perpendicular">垂直 (Perpendicular)</option>
                  <option value="gear">齿轮比 (Gear)</option>
                </select>
              </label>
              {(draft.mateKind === "distance" || draft.mateKind === "angle" || draft.mateKind === "gear") &&
                numInput(
                  draft.mateKind === "distance" ? "距离" : draft.mateKind === "angle" ? "角度" : "传动比",
                  draft.mateValue,
                  draft.mateKind === "distance" ? "mm" : draft.mateKind === "angle" ? "°" : ":1",
                  (v) => patch({ mateValue: v }),
                )}
            </>
          )}

          {draft.kind === "tag_topology" && (
            <label className="fd-field">
              <span className="fd-field-label">语义标签</span>
              <input
                type="text"
                className="fd-text-input"
                placeholder="如 bearing_seat_wall"
                value={draft.semanticTag}
                onChange={(event) => patch({ semanticTag: event.target.value })}
              />
            </label>
          )}

          {draft.kind === "design_assertion" && (
            <>
              <label className="fd-field">
                <span className="fd-field-label">断言规则</span>
                <select
                  className="fd-select"
                  value={draft.assertionRule}
                  onChange={(event) => patch({ assertionRule: event.target.value as FeatureDashboardDraft["assertionRule"] })}
                >
                  <option value="min_wall_thickness">最小壁厚</option>
                  <option value="volume_bounds">体积上下限</option>
                  <option value="boolean_condition">表达式条件</option>
                </select>
              </label>
              {draft.assertionRule === "min_wall_thickness" &&
                numInput("最小壁厚", draft.assertionMin, "mm", (v) => patch({ assertionMin: Math.max(0.2, v) }), { min: 0.2 })}
              {draft.assertionRule === "volume_bounds" && <>
                {numInput("最小体积", draft.minVolumeMm3, "mm³", (v) => patch({ minVolumeMm3: v }), { min: 0, step: 1, allowEmpty: true })}
                {numInput("最大体积", draft.maxVolumeMm3, "mm³", (v) => patch({ maxVolumeMm3: v }), { min: 0, step: 1, allowEmpty: true })}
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
              {draft.references.length === 0 && planeSourceFields("基准面")}
              <span className={`status-pill${sketchDof.status === "fully" ? " is-ok" : sketchDof.status === "over" ? " is-error" : " is-warn"}`}>
                {sketchDof.label}
              </span>
              <span className="mini-badge">
                {draft.sketchEntities.length} 图元 · {draft.sketchConstraints.length} 约束
              </span>
            </>
          )}

          {draft.kind === "sheet_metal_base_flange" && (
            <>
              {numInput("板厚 T", draft.thicknessMm, "mm", (v) => patch({ thicknessMm: Math.max(0.1, v) }), { min: 0.1, step: 0.1 })}
              {numInput("折弯半径 R", draft.bendRadiusMm, "mm", (v) => patch({ bendRadiusMm: Math.max(0.1, v) }), { min: 0.1, step: 0.1 })}
              {kFactorField()}
              {reliefKindField()}
            </>
          )}

          {draft.kind === "sheet_metal_edge_flange" && (
            <>
              {numInput("折弯角", draft.bendAngleDeg, "°", (v) => patch({ bendAngleDeg: Math.max(1, Math.min(179, v)) }), { min: 1, max: 179, step: 5 })}
              {numInput("法兰长 L", draft.flangeLengthMm, "mm", (v) => patch({ flangeLengthMm: Math.max(0.5, v) }), { min: 0.5 })}
              {numInput("内半径 R", draft.bendRadiusMm, "mm", (v) => patch({ bendRadiusMm: Math.max(0.1, v) }), { min: 0.1, step: 0.1 })}
              {bendSideField()}
              {bendPositionField()}
              {kFactorField()}
              {reliefKindField()}
            </>
          )}

          {draft.kind === "sheet_metal_curl" && (
            <>
              {numInput("内半径 R", draft.bendRadiusMm, "mm", (v) => patch({ bendRadiusMm: Math.max(0.1, v) }), { min: 0.1, step: 0.1 })}
              {numInput("卷边包角", draft.curlSweepAngleDeg, "°", (v) => patch({ curlSweepAngleDeg: Math.max(15, Math.min(330, v)) }), { min: 15, max: 330, step: 15 })}
              {bendSideField()}
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  checked={draft.symmetricUCrimp}
                  onChange={(event) => patch({ symmetricUCrimp: event.target.checked })}
                />
                <span>对称 U 形压边</span>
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
              title="展开或收起更多设置"
            >
              <span>更多选项</span>
              <CadIcon name="chevronDown" size={11} />
            </button>
          )}

          {meta.supportsApplyContinuous && (
            <button
              type="button"
              className="fd-btn"
              title={validationError ?? "应用本次操作并继续添加下一个"}
              disabled={Boolean(validationError)}
              onClick={onApply}
            >
              应用
            </button>
          )}

          <button
            type="button"
            className="fd-btn is-confirm"
            title={offlineStepPreview
              ? BROWSER_STEP_MODELING_BLOCKED_MESSAGE
              : (validationError ?? "确认并生成该特征（或单击鼠标中键）")}
            disabled={Boolean(validationError) && !offlineStepPreview}
            onClick={onConfirm}
          >
            <CadIcon name="check" size={13} />
            <span>{draft.kind === "sketch" ? "完成草图" : "确定"}</span>
          </button>

          <button
            type="button"
            className="fd-btn is-cancel"
            title="取消特征创建 (Esc)"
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
              {vectorInputs("边线起点", "bendLineStartMm", "mm")}
              {vectorInputs("边线终点", "bendLineEndMm", "mm")}
            </div>
            <div className="fd-advanced-row">
              {vectorInputs("板面法向", "sheetNormal", "")}
              {vectorInputs("朝外方向", "outwardDirection", "")}
            </div>
          </>}
          {draft.kind === "hole" && <>
            <div className="fd-advanced-row">{vectorInputs("孔中心", "holeOriginMm", "mm")}</div>
            <div className="fd-advanced-row">{vectorInputs("钻孔方向", "holeAxis", "")}</div>
          </>}
          {draft.kind === "hole" && (
            <div className="fd-advanced-row">
              {numInput("沉头孔径", draft.cboreDiameterMm, "mm", (v) => patch({ cboreDiameterMm: Math.max(1, v) }), { min: 1 })}
              {numInput("沉头深度", draft.cboreDepthMm, "mm", (v) => patch({ cboreDepthMm: Math.max(0.5, v) }), { min: 0.5 })}
              <label className="fd-field">
                <span className="fd-field-label">配合等级</span>
                <select
                  className="fd-select"
                  value={draft.holeClearance}
                  onChange={(event) => patch({ holeClearance: event.target.value as FastenerClearance })}
                >
                  <option value="close">精密 (Close)</option>
                  <option value="normal">中等 (Normal)</option>
                  <option value="loose">宽松 (Loose)</option>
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
                <span>等距对称倒角 (45°)</span>
              </label>
            </div>
          )}

          {draft.kind === "sketch" && (
            <div className="fd-advanced-row">
              <span className="fd-field-label">当前草图图元：</span>
              <div className="fd-collector-chips">
                {draft.sketchEntities.map((ent) => (
                  <span key={ent.id} className="fd-ref-chip">
                    <span>{ent.kind}:{ent.id}</span>
                  </span>
                ))}
                {draft.sketchEntities.length === 0 && <span className="muted-text">使用上方「草图」功能区添加矩形/圆/直线</span>}
              </div>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
