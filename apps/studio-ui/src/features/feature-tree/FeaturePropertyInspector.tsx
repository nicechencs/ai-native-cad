/**
 * Property inspector for the selected feature.
 * Rename, suppress, and parameter edits are semantic commands. The graph patch is only a fallback.
 */
import { useState } from "react";
import type {
  Curve3DDef,
  DatumFrameDef,
  DatumPlaneDef,
  Point3Input,
  SketchEntity2D,
  SketchPattern2D,
  Vec3,
} from "../../types/apiCommands.ts";
import type { CanonicalGraph, GraphPatch, IrNode, IrValue, ParameterDef } from "../../types/graphIr.ts";
import {
  ENGINEERING_FEATURE_TITLES, engineeringNumberFields, EXTRUDE_DEPTH_LABELS, isEngineeringFeatureKind,
  PARAMETRIC_CURVE_FIELDS, parametricCurveValidationError,
} from "../../core/modeling/featureDashboardModel.ts";
import { buildUpdateParameterPatch } from "./graphPatchBuilder.ts";
import { formatIrValueText } from "./explainModel.ts";
import { SketchPatternPreview } from "../sketch/InteractiveSketchCanvas.tsx";

export interface FeaturePropertyInspectorProps {
  readonly graph: CanonicalGraph;
  readonly node: IrNode | null;
  readonly onRenameNode?: (nodeId: string, name: string) => void;
  readonly onSetNodeSuppressed?: (nodeId: string, suppressed: boolean) => void;
  readonly onUpsertParameter?: (value: ParameterDef) => void;
  readonly onEmitPatch: (patch: GraphPatch) => void;
}

export function FeaturePropertyInspector({
  graph,
  node,
  onRenameNode,
  onSetNodeSuppressed,
  onUpsertParameter,
  onEmitPatch,
}: FeaturePropertyInspectorProps) {
  if (!node) return null;
  const suppressed = node.state.status === "suppressed";
  const parameters = Object.values(graph.parameters).sort((left, right) => compareText(left.name, right.name));
  return (
    <section className="panel-card inspector-section feature-property-inspector" aria-label="特征属性">
      <header className="panel-card-header">
        <h3 className="panel-card-title">属性</h3>
        <span className="mini-badge">{node.id}</span>
      </header>
      <label className="ai-config-field">
        <span>名称</span>
        <NameField
          key={`${node.id}:${node.name}`}
          nodeId={node.id}
          name={node.name || node.id}
          onRename={(name) => renameNode(node.id, name, onRenameNode, onEmitPatch)}
        />
      </label>
      <button
        type="button"
        className="tool-btn is-compact"
        aria-pressed={suppressed}
        onClick={() => toggleSuppressed(node, suppressed, onSetNodeSuppressed, onEmitPatch)}
      >
        {suppressed ? "取消抑制" : "抑制"}
      </button>
      <DatumCurveSpecSection node={node} onEmitPatch={onEmitPatch} />
      <FeatureSummarySection graph={graph} node={node} />
      {node.kind.kind === "sketch_2d" && <SketchPatternSpecSection node={node} parameters={graph.parameters} />}
      <h4 className="explain-heading">参数</h4>
      {parameters.length === 0 ? (
        <p className="workbench-panel-empty">当前特征图没有参数。</p>
      ) : (
        <ul className="explain-list" aria-label="参数编辑">
          {parameters.map((parameter) => (
            <li key={parameter.name}>
              <ParameterField
                parameter={parameter}
                onCommit={(next) => upsertParameter(next, onUpsertParameter, onEmitPatch)}
              />
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function NameField({
  nodeId,
  name,
  onRename,
}: {
  readonly nodeId: string;
  readonly name: string;
  readonly onRename: (name: string) => void;
}) {
  const [draft, setDraft] = useState(name);
  return (
    <input
      className="text-input"
      aria-label={`重命名 ${nodeId}`}
      value={draft}
      onFocus={() => setDraft(name)}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={() => {
        const next = draft.trim();
        if (next && next !== name) onRename(next);
        else setDraft(name);
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          event.preventDefault();
          event.currentTarget.blur();
        }
      }}
    />
  );
}

function ParameterField({
  parameter,
  onCommit,
}: {
  readonly parameter: ParameterDef;
  readonly onCommit: (parameter: ParameterDef) => void;
}) {
  const numeric = parameterNumber(parameter);
  const [draft, setDraft] = useState(numeric === null ? formatIrValueText(parameter.value) : String(numeric));
  const unit = parameterUnit(parameter);
  return (
    <label className="ai-config-field">
      <span>
        {parameter.name}
        {parameter.formula ? <code> {parameter.formula}</code> : null}
      </span>
      <input
        className="text-input"
        aria-label={`参数 ${parameter.name}`}
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={() => {
          try {
            const next = nextParameter(parameter, draft);
            if (next) onCommit(next);
          } catch {
            const current = parameterNumber(parameter);
            setDraft(current === null ? formatIrValueText(parameter.value) : String(current));
          }
        }}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            event.currentTarget.blur();
          }
        }}
      />
      {unit ? <span className="mini-badge">{unit}</span> : null}
    </label>
  );
}

function renameNode(
  nodeId: string,
  name: string,
  onRenameNode: FeaturePropertyInspectorProps["onRenameNode"],
  onEmitPatch: (patch: GraphPatch) => void,
): void {
  if (onRenameNode) {
    onRenameNode(nodeId, name);
    return;
  }
  onEmitPatch({
    patch_id: `rename-node:${nodeId}`,
    description: `Rename ${nodeId}`,
    ops: [{ op: "update_node", value: { id: nodeId, name, inputs: null, kind: null } }],
  });
}

function toggleSuppressed(
  node: IrNode,
  suppressed: boolean,
  onSetNodeSuppressed: FeaturePropertyInspectorProps["onSetNodeSuppressed"],
  onEmitPatch: (patch: GraphPatch) => void,
): void {
  if (onSetNodeSuppressed) {
    onSetNodeSuppressed(node.id, !suppressed);
    return;
  }
  onEmitPatch({
    patch_id: `toggle-suppress:${node.id}`,
    description: `${suppressed ? "Unsuppress" : "Suppress"} ${node.id}`,
    ops: [{
      op: "set_node_state",
      value: { id: node.id, state: suppressed ? { status: "stale" } : { status: "suppressed" } },
    }],
  });
}

function upsertParameter(
  parameter: ParameterDef,
  onUpsertParameter: FeaturePropertyInspectorProps["onUpsertParameter"],
  onEmitPatch: (patch: GraphPatch) => void,
): void {
  if (onUpsertParameter) {
    onUpsertParameter(parameter);
    return;
  }
  onEmitPatch({
    patch_id: `update-parameter:${parameter.name}`,
    description: `Update parameter ${parameter.name}`,
    ops: [{ op: "upsert_parameter", value: parameter }],
  });
}

function nextParameter(parameter: ParameterDef, draft: string): ParameterDef | null {
  if (parameter.value.type === "bool") {
    const normalized = draft.trim().toLowerCase();
    const value = normalized === "true" || normalized === "1";
    if (normalized !== "true" && normalized !== "false" && normalized !== "1" && normalized !== "0") return null;
    if (parameter.value.value === value) return null;
    return parameterFromPatch(parameter, value);
  }
  if (parameter.value.type === "string") {
    if (draft === parameter.value.value) return null;
    return parameterFromPatch(parameter, draft);
  }
  const numeric = Number(draft);
  if (!Number.isFinite(numeric)) return null;
  const current = parameterNumber(parameter);
  if (current === numeric) return null;
  return parameterFromPatch(parameter, numeric);
}

function parameterFromPatch(parameter: ParameterDef, value: unknown): ParameterDef | null {
  const patch = buildUpdateParameterPatch(parameter, value, `inspector:${parameter.name}`);
  const op = patch.ops[0];
  return op?.op === "upsert_parameter" ? op.value : null;
}

function parameterNumber(parameter: ParameterDef): number | null {
  const value = parameter.value;
  if (value.type === "quantity") return value.value.value;
  if (value.type === "scalar" || value.type === "int") return value.value;
  return null;
}

function parameterUnit(parameter: ParameterDef): string {
  const value = parameter.value;
  if (value.type === "quantity" && "unit" in value.value) return value.value.unit;
  return "";
}

function compareText(left: string, right: string): number {
  if (left < right) return -1;
  if (left > right) return 1;
  return 0;
}

export type DatumCurveFeatureSpec =
  | {
      readonly feature: "datum_point";
      readonly position_mm: Vec3;
      readonly parent_frame?: string | null;
    }
  | {
      readonly feature: "datum_frame";
      readonly definition: DatumFrameDef;
      readonly parent_frame?: string | null;
    }
  | {
      readonly feature: "datum_plane";
      readonly definition: DatumPlaneDef;
    }
  | {
      readonly feature: "curve_3d";
      readonly definition: Curve3DDef;
      readonly parent_frame?: string | null;
    };

const DATUM_CURVE_NODE_KINDS = new Set([
  "datum_point",
  "datum_frame",
  "datum_plane",
  "curve_3d",
]);

export function parseDatumFeatureSpec(node: IrNode): DatumCurveFeatureSpec | null {
  if (!DATUM_CURVE_NODE_KINDS.has(node.kind.kind)) return null;
  const raw = node.inputs.feature_spec;
  if (!raw || raw.type !== "string") return null;
  try {
    const parsed = JSON.parse(raw.value) as Record<string, unknown> | null;
    if (!parsed || typeof parsed !== "object") return null;
    if (
      parsed.feature === "datum_point" ||
      parsed.feature === "datum_frame" ||
      parsed.feature === "datum_plane" ||
      parsed.feature === "curve_3d"
    ) {
      return parsed as unknown as DatumCurveFeatureSpec;
    }
  } catch {
    return null;
  }
  return null;
}

export function buildUpdateFeatureSpecPatch(
  node: IrNode,
  nextSpec: DatumCurveFeatureSpec,
): GraphPatch {
  return {
    patch_id: `update-node:${node.id}`,
    description: `Update ${node.id} feature_spec`,
    ops: [
      {
        op: "update_node",
        value: {
          id: node.id,
          name: null,
          inputs: {
            ...node.inputs,
            feature_spec: { type: "string", value: JSON.stringify(nextSpec) },
          },
          kind: null,
        },
      },
    ],
  };
}

function formatPoint3Summary(pt: Point3Input): string {
  return pt.source === "datum_point"
    ? pt.node_id
    : `[${pt.position_mm.join(", ")}]`;
}

const DETAIL_FEATURE_KINDS = new Set([
  "sweep",
  "loft_guided",
  "revolve",
  "pattern_linear",
  "pattern_polar",
]);

function parseRawFeatureSpec(node: IrNode): Record<string, unknown> | null {
  const raw = node.inputs.feature_spec;
  if (!raw || raw.type !== "string") return null;
  try {
    const parsed = JSON.parse(raw.value) as unknown;
    return parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

function SketchPatternSpecSection({ node, parameters }: { readonly node: IrNode; readonly parameters: CanonicalGraph["parameters"] }) {
  const spec = parseRawFeatureSpec(node);
  if (!Array.isArray(spec?.entities) || !Array.isArray(spec.patterns) || !spec.patterns.length) return null;
  return <section className="datum-spec-inspector" aria-label="草图阵列">
    <h4 className="explain-heading">草图阵列</h4>
    <SketchPatternPreview entities={spec.entities as SketchEntity2D[]} patterns={spec.patterns as SketchPattern2D[]} parameters={parameters} />
  </section>;
}

function nodeDisplayLabel(graph: CanonicalGraph, id: string): string {
  const target = graph.nodes[id];
  return target && target.name && target.name !== id ? `${target.name} (${id})` : id;
}

function extractNodeRefId(value: IrValue | undefined): string | null {
  return value?.type === "node_ref" ? value.value.node_id : null;
}

function extractNodeRefList(value: IrValue | undefined): string[] {
  if (value?.type !== "list") return [];
  return value.value.flatMap((item) => (item.type === "node_ref" ? [item.value.node_id] : []));
}

function formatSpecDim(raw: unknown, fallbackInput: IrValue | undefined): string | null {
  if (raw && typeof raw === "object" && "source" in raw) {
    const dim = raw as { source?: string; value?: number; unit?: string; param_id?: string; node_id?: string };
    if (dim.source === "literal" && typeof dim.value === "number") {
      return `${dim.value}${dim.unit ?? ""}`;
    }
    if (dim.source === "param" && dim.param_id) return `参数 ${dim.param_id}`;
    if (dim.source === "node_output" && dim.node_id) return dim.node_id;
  }
  return fallbackInput ? formatIrValueText(fallbackInput) : null;
}

function formatSpecInt(raw: unknown, fallbackInput: IrValue | undefined): string | null {
  if (raw && typeof raw === "object" && "source" in raw) {
    const item = raw as { source?: string; value?: number; param_id?: string; node_id?: string };
    if (item.source === "literal" && typeof item.value === "number") return String(item.value);
    if (item.source === "param" && item.param_id) return `参数 ${item.param_id}`;
    if (item.source === "node_output" && item.node_id) return item.node_id;
  }
  return fallbackInput ? formatIrValueText(fallbackInput) : null;
}

function stringList(raw: unknown): string[] {
  return Array.isArray(raw) ? raw.filter((item): item is string => typeof item === "string" && item.length > 0) : [];
}

export function buildAdr21InspectorSummary(graph: CanonicalGraph, node: IrNode): { title: string; details: readonly string[] } | null {
  const kind = node.kind.kind;
  const spec = parseRawFeatureSpec(node);
  const details: string[] = [];
  if (kind === "extrude") {
    const depth = spec?.depth_spec as { mode?: unknown; distance?: unknown; face?: unknown } | undefined;
    const mode = depth?.mode;
    const label = typeof mode === "string" && Object.hasOwn(EXTRUDE_DEPTH_LABELS, mode)
      ? EXTRUDE_DEPTH_LABELS[mode as keyof typeof EXTRUDE_DEPTH_LABELS] : EXTRUDE_DEPTH_LABELS.blind;
    details.push(`终止方式: ${label}`);
    const distance = formatSpecDim(depth?.distance ?? spec?.distance, node.inputs.distance);
    if (label === EXTRUDE_DEPTH_LABELS.blind && distance) details.push(`距离: ${distance}`);
    if (mode === "up_to_face" && typeof depth?.face === "string") details.push(`终止面: ${depth.face}`);
    return { title: "拉伸规格", details };
  }
  if (kind === "fillet") {
    const start = formatSpecDim(spec?.radius, node.inputs.radius);
    const end = formatSpecDim(spec?.end_radius, node.inputs.end_radius);
    details.push(`半径方式: ${end ? "可变半径" : "固定半径"}`);
    if (start) details.push(`起始半径: ${start}`);
    if (end) details.push(`末端半径: ${end}`);
    return { title: "圆角规格", details };
  }
  const feature = spec?.feature;
  if (kind !== "std_lib_call" || !spec || !isEngineeringFeatureKind(feature)) return null;
  for (const [field, [label]] of engineeringNumberFields(feature)) {
    const raw = spec[field];
    const value = typeof raw === "number" ? String(raw) : formatSpecDim(raw, node.inputs[field]);
    if (value) details.push(`${label.replace("（0 为无）", "")}: ${value}`);
  }
  const solid = typeof spec.solid === "string" ? spec.solid : extractNodeRefId(node.inputs.solid);
  if (solid) details.push(`目标: ${nodeDisplayLabel(graph, solid)}`);
  if (feature === "split_body") {
    const plane = spec.plane as { kind?: unknown; plane?: unknown; frame?: unknown; face?: unknown; offset?: unknown } | undefined;
    if (typeof spec.tool_solid === "string") details.push(`工具实体: ${nodeDisplayLabel(graph, spec.tool_solid)}`);
    else if (plane && typeof plane.kind === "string") {
      const source = plane.kind === "datum" && typeof plane.plane === "string" ? plane.plane.toUpperCase()
        : typeof plane.plane === "string" ? nodeDisplayLabel(graph, plane.plane)
        : typeof plane.frame === "string" ? nodeDisplayLabel(graph, plane.frame)
        : typeof plane.face === "string" ? plane.face : "自定义";
      details.push(`分割平面: ${source}`);
    }
    details.push(typeof spec.tool_solid === "string"
      ? `保留: ${spec.keep_positive === false ? "外部" : "内部"}`
      : `保留: ${spec.keep_positive === false ? "负侧" : "正侧"}`);
  }
  if (feature === "keyway_bore") {
    const depth = spec.depth as { kind?: unknown; depth?: unknown } | undefined;
    details.push(`键槽: ${spec.standard_din6885 === false ? "自定义" : "DIN 6885"}`);
    if (depth?.kind === "through_all") details.push("孔深: 贯穿");
    else if (depth?.kind === "blind") details.push(`盲孔深度: ${formatSpecDim(depth.depth, undefined) ?? "未指定"}`);
  }
  if (feature === "spur_gear" || feature === "helical_gear") {
    details.push(`轴孔键槽: ${spec.keyway === true ? "有" : "无"}`);
  }
  if (feature === "helical_spring") {
    details.push(`旋向: ${spec.left_handed === true ? "左旋" : "右旋"}`);
    details.push(`端部: ${spec.end_style === "open" ? "开放" : spec.end_style === "closed" ? "并紧" : "并紧磨平"}`);
  }
  return { title: ENGINEERING_FEATURE_TITLES[feature], details };
}

function FeatureSummarySection({
  graph,
  node,
}: {
  readonly graph: CanonicalGraph;
  readonly node: IrNode;
}) {
  const kind = node.kind.kind;
  const adr21 = buildAdr21InspectorSummary(graph, node);
  if (adr21) return <FeatureSummary title={adr21.title} details={adr21.details} />;
  if (!DETAIL_FEATURE_KINDS.has(kind)) return null;
  const spec = parseRawFeatureSpec(node);
  const details: string[] = [];
  let title = "特征规格";

  if (kind === "sweep") {
    title = "扫掠规格";
    if (typeof spec?.keep_normal === "boolean") {
      details.push(`保持法向: ${spec.keep_normal ? "是" : "否"}`);
    }
    const twistText = formatSpecDim(spec?.twist_angle, node.inputs.twist_angle);
    if (twistText) details.push(`扭转角: ${twistText}`);
    if (typeof spec?.end_scale === "number") {
      details.push(`末端缩放: ${spec.end_scale}`);
    }
  } else if (kind === "loft_guided") {
    title = "放样规格";
    const sections = stringList(spec?.sections);
    const sectionIds = sections.length > 0 ? sections : extractNodeRefList(node.inputs.sections);
    if (sectionIds.length > 0) details.push(`截面数: ${sectionIds.length}`);
    const specGuides = stringList(spec?.guides);
    const guideIds = specGuides.length > 0 ? specGuides : extractNodeRefList(node.inputs.guides);
    if (guideIds.length > 0) {
      details.push(`引导线: ${guideIds.map((id) => nodeDisplayLabel(graph, id)).join("、")}`);
    }
  } else if (kind === "revolve") {
    title = "旋转规格";
    const angleText = formatSpecDim(spec?.angle, node.inputs.angle);
    if (angleText) details.push(`旋转角: ${angleText}`);
    const axisFrame = typeof spec?.axis_frame === "string" ? spec.axis_frame : extractNodeRefId(node.inputs.axis_frame);
    if (axisFrame) details.push(`轴参考坐标系: ${nodeDisplayLabel(graph, axisFrame)}`);
    const axisPoint = typeof spec?.axis_point === "string" ? spec.axis_point : extractNodeRefId(node.inputs.axis_point);
    if (axisPoint) details.push(`轴经过基准点: ${nodeDisplayLabel(graph, axisPoint)}`);
  } else if (kind === "pattern_linear") {
    title = "线性阵列规格";
    const countText = formatSpecInt(spec?.count, node.inputs.count);
    if (countText) details.push(`数量: ${countText}`);
    const spacingText = formatSpecDim(spec?.spacing, node.inputs.spacing);
    if (spacingText) details.push(`间距: ${spacingText}`);
    const frameId = typeof spec?.frame === "string" ? spec.frame : extractNodeRefId(node.inputs.frame);
    if (frameId) details.push(`参考坐标系: ${nodeDisplayLabel(graph, frameId)}`);
  } else if (kind === "pattern_polar") {
    title = "环形阵列规格";
    const countText = formatSpecInt(spec?.count, node.inputs.count);
    if (countText) details.push(`数量: ${countText}`);
    const angleText = formatSpecDim(spec?.total_angle, node.inputs.angle);
    if (angleText) details.push(`总角度: ${angleText}`);
    const frameId = typeof spec?.frame === "string" ? spec.frame : extractNodeRefId(node.inputs.frame);
    if (frameId) details.push(`参考坐标系: ${nodeDisplayLabel(graph, frameId)}`);
    const axisPoint = typeof spec?.axis_point === "string" ? spec.axis_point : extractNodeRefId(node.inputs.axis_point);
    if (axisPoint) details.push(`轴基准点: ${nodeDisplayLabel(graph, axisPoint)}`);
  }

  return <FeatureSummary title={title} details={details} />;
}

function FeatureSummary({ title, details }: { readonly title: string; readonly details: readonly string[] }) {
  return (
    <section className="datum-spec-inspector" aria-label="特征规格摘要">
      <h4 className="explain-heading">{title}</h4>
      {details.length === 0 ? (
        <p className="workbench-panel-empty">未附带可选扩展参数。</p>
      ) : (
        <div className="explain-list">
          {details.map((line) => (
            <div key={line} className="muted-text">{line}</div>
          ))}
        </div>
      )}
    </section>
  );
}

function DatumCurveSpecSection({
  node,
  onEmitPatch,
}: {
  readonly node: IrNode;
  readonly onEmitPatch: (patch: GraphPatch) => void;
}) {
  if (!DATUM_CURVE_NODE_KINDS.has(node.kind.kind)) return null;
  const spec = parseDatumFeatureSpec(node);
  const emitSpec = (nextSpec: DatumCurveFeatureSpec) =>
    onEmitPatch(buildUpdateFeatureSpecPatch(node, nextSpec));

  const kindLabel =
    node.kind.kind === "datum_point"
      ? "基准点"
      : node.kind.kind === "datum_frame"
        ? "基准坐标系"
        : node.kind.kind === "datum_plane"
          ? "基准参考面"
          : "3D 曲线";

  if (!spec) {
    return (
      <section className="datum-spec-inspector" aria-label="基准与曲线规格">
        <h4 className="explain-heading">{kindLabel}</h4>
        <p className="workbench-panel-empty">未附带 feature_spec 定义。</p>
      </section>
    );
  }

  return (
    <section className="datum-spec-inspector" aria-label="基准与曲线规格">
      <h4 className="explain-heading">{kindLabel}规格</h4>
      {spec.feature === "datum_point" && (
        <div className="explain-list">
          {spec.parent_frame ? <div className="muted-text">父坐标系: {spec.parent_frame}</div> : null}
          <Vec3SpecFields
            key={`${node.id}:pt:${spec.position_mm.join(",")}`}
            labelPrefix="坐标"
            unit="mm"
            value={spec.position_mm}
            onCommit={(nextVec) => emitSpec({ ...spec, position_mm: nextVec })}
          />
        </div>
      )}

      {spec.feature === "datum_frame" && (
        <div className="explain-list">
          <div className="muted-text">
            方式: {spec.definition.mode}
            {spec.parent_frame ? ` · 父坐标系: ${spec.parent_frame}` : ""}
          </div>
          {spec.definition.mode === "pose" && (
            <>
              <Vec3SpecFields
                key={`${node.id}:tr:${(spec.definition.translation_mm ?? [0, 0, 0]).join(",")}`}
                labelPrefix="原点"
                unit="mm"
                value={spec.definition.translation_mm ?? [0, 0, 0]}
                onCommit={(nextVec) =>
                  emitSpec({
                    ...spec,
                    definition: { ...spec.definition, mode: "pose", translation_mm: nextVec },
                  })
                }
              />
              <Vec3SpecFields
                key={`${node.id}:rot:${(spec.definition.rotation_deg ?? [0, 0, 0]).join(",")}`}
                labelPrefix="旋转"
                unit="°"
                value={spec.definition.rotation_deg ?? [0, 0, 0]}
                onCommit={(nextVec) =>
                  emitSpec({
                    ...spec,
                    definition: { ...spec.definition, mode: "pose", rotation_deg: nextVec },
                  })
                }
              />
            </>
          )}
          {spec.definition.mode === "on_curve" && (
            <>
              <div className="muted-text">曲线: {spec.definition.curve}</div>
              <ScalarSpecField
                key={`${node.id}:frame-t:${spec.definition.parameter ?? 0.5}`}
                label="参数 t"
                value={spec.definition.parameter ?? 0.5}
                min={0}
                max={1}
                onCommit={(nextVal) =>
                  emitSpec({
                    ...spec,
                    definition: {
                      ...spec.definition,
                      mode: "on_curve",
                      curve: (spec.definition as Extract<DatumFrameDef, { mode: "on_curve" }>).curve,
                      parameter: nextVal,
                    },
                  })
                }
              />
            </>
          )}
          {spec.definition.mode === "three_point_refs" && (
            <div className="muted-text">
              三点: {formatPoint3Summary(spec.definition.origin)} / {formatPoint3Summary(spec.definition.x_point)} / {formatPoint3Summary(spec.definition.xy_point)}
            </div>
          )}
          {(spec.definition.mode === "origin_normal_x" || spec.definition.mode === "origin_xy") && (
            <Vec3SpecFields
              key={`${node.id}:orig:${spec.definition.origin_mm.join(",")}`}
              labelPrefix="原点"
              unit="mm"
              value={spec.definition.origin_mm}
              onCommit={(nextVec) => {
                if (spec.definition.mode === "origin_normal_x") {
                  emitSpec({ ...spec, definition: { ...spec.definition, origin_mm: nextVec } });
                } else if (spec.definition.mode === "origin_xy") {
                  emitSpec({ ...spec, definition: { ...spec.definition, origin_mm: nextVec } });
                }
              }}
            />
          )}
        </div>
      )}

      {spec.feature === "datum_plane" && (
        <div className="explain-list">
          <div className="muted-text">方式: {spec.definition.mode}</div>
          {spec.definition.mode === "from_frame" && (
            <>
              <div className="muted-text">
                坐标系: {spec.definition.frame} · 平面: {(spec.definition.plane ?? "xy").toUpperCase()}
              </div>
              {(!spec.definition.offset || spec.definition.offset.binding === "literal") && (
                <ScalarSpecField
                  key={`${node.id}:plane-off:${spec.definition.offset?.binding === "literal" ? spec.definition.offset.value : 0}`}
                  label="偏移"
                  unit="mm"
                  value={spec.definition.offset?.binding === "literal" ? spec.definition.offset.value : 0}
                  onCommit={(nextVal) =>
                    emitSpec({
                      ...spec,
                      definition: {
                        ...(spec.definition as Extract<DatumPlaneDef, { mode: "from_frame" }>),
                        offset: { binding: "literal", dimension: "length", value: nextVal, unit: "mm" },
                      },
                    })
                  }
                />
              )}
            </>
          )}
          {spec.definition.mode === "offset_datum" && (
            <>
              <div className="muted-text">平面: {spec.definition.plane.toUpperCase()}</div>
              {spec.definition.offset.binding === "literal" && (
                <ScalarSpecField
                  key={`${node.id}:datum-off:${spec.definition.offset.value}`}
                  label="偏移"
                  unit="mm"
                  value={spec.definition.offset.value}
                  onCommit={(nextVal) =>
                    emitSpec({
                      ...spec,
                      definition: {
                        ...(spec.definition as Extract<DatumPlaneDef, { mode: "offset_datum" }>),
                        offset: { binding: "literal", dimension: "length", value: nextVal, unit: "mm" },
                      },
                    })
                  }
                />
              )}
            </>
          )}
          {spec.definition.mode === "normal_to_curve" && (
            <>
              <div className="muted-text">曲线: {spec.definition.curve}</div>
              <ScalarSpecField
                key={`${node.id}:plane-t:${spec.definition.parameter ?? 0.5}`}
                label="参数 t"
                value={spec.definition.parameter ?? 0.5}
                min={0}
                max={1}
                onCommit={(nextVal) =>
                  emitSpec({
                    ...spec,
                    definition: {
                      ...(spec.definition as Extract<DatumPlaneDef, { mode: "normal_to_curve" }>),
                      parameter: nextVal,
                    },
                  })
                }
              />
            </>
          )}
          {spec.definition.mode === "through_three_points" && (
            <div className="muted-text">
              三点: {formatPoint3Summary(spec.definition.origin)} / {formatPoint3Summary(spec.definition.x_point)} / {formatPoint3Summary(spec.definition.xy_point)}
            </div>
          )}
        </div>
      )}

      {spec.feature === "curve_3d" && (
        <div className="explain-list">
          <div className="muted-text">
            类型: {spec.definition.kind}
            {spec.parent_frame ? ` · 父坐标系: ${spec.parent_frame}` : ""}
          </div>
          {(spec.definition.kind === "spline_interpolate" || spec.definition.kind === "polyline") && (
            <>
              <div className="muted-text">控制点数: {spec.definition.points.length}</div>
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  aria-label="闭合曲线"
                  checked={Boolean(spec.definition.closed)}
                  onChange={(event) => {
                    if (spec.definition.kind === "spline_interpolate" || spec.definition.kind === "polyline") {
                      emitSpec({
                        ...spec,
                        definition: { ...spec.definition, closed: event.target.checked },
                      });
                    }
                  }}
                />
                <span>闭合曲线</span>
              </label>
            </>
          )}
          {spec.definition.kind === "parametric" && (
            <ParametricInspectorFields key={`${node.id}:${JSON.stringify(spec.definition)}`} definition={spec.definition}
              onCommit={(definition) => emitSpec({ ...spec, definition })} />
          )}
          {spec.definition.kind === "helix" && (
            <>
              {spec.definition.radius.source === "literal" && (
                <ScalarSpecField
                  key={`${node.id}:helix-r:${spec.definition.radius.value}`}
                  label="半径"
                  unit={"unit" in spec.definition.radius ? spec.definition.radius.unit : "mm"}
                  value={spec.definition.radius.value}
                  min={0.01}
                  onCommit={(nextVal) => {
                    const def = spec.definition as Extract<Curve3DDef, { kind: "helix" }>;
                    emitSpec({
                      ...spec,
                      definition: {
                        ...def,
                        radius: { source: "literal", dimension: "length", value: nextVal, unit: "mm" },
                      },
                    });
                  }}
                />
              )}
              {spec.definition.pitch.source === "literal" && (
                <ScalarSpecField
                  key={`${node.id}:helix-p:${spec.definition.pitch.value}`}
                  label="螺距"
                  unit={"unit" in spec.definition.pitch ? spec.definition.pitch.unit : "mm"}
                  value={spec.definition.pitch.value}
                  min={0.01}
                  onCommit={(nextVal) => {
                    const def = spec.definition as Extract<Curve3DDef, { kind: "helix" }>;
                    emitSpec({
                      ...spec,
                      definition: {
                        ...def,
                        pitch: { source: "literal", dimension: "length", value: nextVal, unit: "mm" },
                      },
                    });
                  }}
                />
              )}
              <ScalarSpecField
                key={`${node.id}:helix-turns:${spec.definition.turns}`}
                label="圈数"
                value={spec.definition.turns}
                min={0.01}
                onCommit={(nextVal) => {
                  const def = spec.definition as Extract<Curve3DDef, { kind: "helix" }>;
                  emitSpec({ ...spec, definition: { ...def, turns: nextVal } });
                }}
              />
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  aria-label="左旋"
                  checked={Boolean(spec.definition.left_handed)}
                  onChange={(event) => {
                    const def = spec.definition as Extract<Curve3DDef, { kind: "helix" }>;
                    emitSpec({
                      ...spec,
                      definition: { ...def, left_handed: event.target.checked },
                    });
                  }}
                />
                <span>左旋</span>
              </label>
            </>
          )}
        </div>
      )}
    </section>
  );
}

function ParametricInspectorFields({ definition, onCommit }: {
  readonly definition: Extract<Curve3DDef, { kind: "parametric" }>;
  readonly onCommit: (definition: Extract<Curve3DDef, { kind: "parametric" }>) => void;
}) {
  const [draft, setDraft] = useState(definition);
  const error = parametricCurveValidationError(draft);
  return <>
    {(Object.keys(PARAMETRIC_CURVE_FIELDS) as (keyof typeof PARAMETRIC_CURVE_FIELDS)[]).map((field) => (
      <label className="ai-config-field" key={field}>
        <span>{PARAMETRIC_CURVE_FIELDS[field]}</span>
        <input value={draft[field] ?? "t"} onChange={(event) => setDraft({ ...draft, [field]: event.target.value })} />
      </label>
    ))}
    <label className="fd-check-inline">
      <input type="checkbox" checked={Boolean(draft.closed)} onChange={(event) => setDraft({ ...draft, closed: event.target.checked })} /> 闭合曲线
    </label>
    {error && <p role="status">{error}</p>}
    <button type="button" className="tool-btn is-compact" disabled={Boolean(error) || draft === definition}
      onClick={() => onCommit(draft)}>应用曲线规格</button>
  </>;
}

function Vec3SpecFields({
  labelPrefix,
  unit,
  value,
  onCommit,
}: {
  readonly labelPrefix: string;
  readonly unit: string;
  readonly value: Vec3;
  readonly onCommit: (next: Vec3) => void;
}) {
  return (
    <>
      {(["X", "Y", "Z"] as const).map((axis, idx) => (
        <ScalarSpecField
          key={axis}
          label={`${labelPrefix} ${axis}`}
          unit={unit}
          value={value[idx] ?? 0}
          onCommit={(nextScalar) => {
            const next: [number, number, number] = [value[0], value[1], value[2]];
            next[idx] = nextScalar;
            onCommit(next);
          }}
        />
      ))}
    </>
  );
}

function ScalarSpecField({
  label,
  unit,
  value,
  min,
  max,
  onCommit,
}: {
  readonly label: string;
  readonly unit?: string;
  readonly value: number;
  readonly min?: number;
  readonly max?: number;
  readonly onCommit: (next: number) => void;
}) {
  const [draft, setDraft] = useState(String(value));
  return (
    <label className="ai-config-field">
      <span>{label}</span>
      <input
        className="text-input"
        aria-label={label}
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={() => {
          const parsed = Number(draft);
          if (
            !Number.isFinite(parsed) ||
            (min !== undefined && parsed < min) ||
            (max !== undefined && parsed > max)
          ) {
            setDraft(String(value));
            return;
          }
          if (parsed !== value) onCommit(parsed);
        }}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            event.currentTarget.blur();
          }
        }}
      />
      {unit ? <span className="mini-badge">{unit}</span> : null}
    </label>
  );
}
