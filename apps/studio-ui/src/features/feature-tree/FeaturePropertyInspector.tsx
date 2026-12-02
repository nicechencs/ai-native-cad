/**
 * Property inspector for the selected feature.
 * Rename, suppress, and parameter edits are semantic commands. The graph patch is only a fallback.
 */
import { useState } from "react";
import type { SupportedLocale } from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { EngineeringNumberInput } from "../../components/EngineeringNumberInput.tsx";
import { translateStudio } from "../../core/i18n/catalog.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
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
  engineeringFeatureTitles, engineeringNumberFields, extrudeDepthLabels, isEngineeringFeatureKind,
  parametricCurveFields, parametricCurveValidationError,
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
  const { t, resolvedLocale } = useI18n();
  if (!node) return null;
  const suppressed = node.state.status === "suppressed";
  const parameters = Object.values(graph.parameters).sort((left, right) => compareText(left.name, right.name));
  return (
    <section className="panel-card inspector-section feature-property-inspector" aria-label={t("modeling.inspector.featureProperties")}>
      <header className="panel-card-header">
        <h3 className="panel-card-title">{t("modeling.inspector.properties")}</h3>
        <span className="mini-badge">{node.id}</span>
      </header>
      <label className="ai-config-field">
        <span>{t("modeling.field.name")}</span>
        <NameField
          key={`${node.id}:${node.name}`}
          nodeId={node.id}
          name={node.name || node.id}
          onRename={(name) => renameNode(node.id, name, onRenameNode, onEmitPatch, resolvedLocale)}
        />
      </label>
      <button
        type="button"
        className="tool-btn is-compact"
        aria-pressed={suppressed}
        onClick={() => toggleSuppressed(node, suppressed, onSetNodeSuppressed, onEmitPatch, resolvedLocale)}
      >
        {suppressed ? t("modeling.action.unsuppress") : t("modeling.action.suppress")}
      </button>
      <DatumCurveSpecSection node={node} onEmitPatch={onEmitPatch} />
      <FeatureSummarySection graph={graph} node={node} />
      {node.kind.kind === "sketch_2d" && <SketchPatternSpecSection node={node} parameters={graph.parameters} />}
      <h4 className="explain-heading">{t("modeling.field.parameter")}</h4>
      {parameters.length === 0 ? (
        <p className="workbench-panel-empty">{t("modeling.inspector.noParameters")}</p>
      ) : (
        <ul className="explain-list" aria-label={t("modeling.inspector.editParameters")}>
          {parameters.map((parameter) => (
            <li key={parameter.name}>
              <ParameterField
                parameter={parameter}
                onCommit={(next) => upsertParameter(next, onUpsertParameter, onEmitPatch, resolvedLocale)}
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
  const { t } = useI18n();
  const [draft, setDraft] = useState(name);
  return (
    <input
      className="text-input"
      aria-label={t("modeling.action.renameNamed", { name: nodeId })}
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
  const { t } = useI18n();
  const numeric = parameterNumber(parameter);
  const [draft, setDraft] = useState<string | null>(null);
  const unit = parameterUnit(parameter);
  return (
    <label className="ai-config-field">
      <span>
        {parameter.name}
        {parameter.formula ? <code> {parameter.formula}</code> : null}
      </span>
      {numeric !== null ? (
        <EngineeringNumberInput
          value={numeric}
          className="text-input"
          ariaLabel={t("modeling.field.parameterNamed", { name: parameter.name })}
          onCommit={(nextNumeric) => {
            try {
              const next = parameterFromPatch(parameter, nextNumeric);
              if (next) onCommit(next);
            } catch {
              // The patch builder rejects values that do not fit the parameter type.
            }
          }}
          suffix={unit ? <span className="mini-badge">{unit}</span> : undefined}
        />
      ) : (
        <input
          className="text-input"
          aria-label={t("modeling.field.parameterNamed", { name: parameter.name })}
          value={draft ?? formatIrValueText(parameter.value)}
          onChange={(event) => setDraft(event.currentTarget.value)}
          onBlur={() => {
            setDraft(null);
            if (draft === null || draft === formatIrValueText(parameter.value)) return;
            try {
              const next = nextTextParameter(parameter, draft);
              if (next) onCommit(next);
            } catch {
              // The patch builder rejects values that do not fit the parameter type.
            }
          }}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              event.currentTarget.blur();
            }
          }}
        />
      )}
    </label>
  );
}

function renameNode(
  nodeId: string,
  name: string,
  onRenameNode: FeaturePropertyInspectorProps["onRenameNode"],
  onEmitPatch: (patch: GraphPatch) => void,
  locale?: SupportedLocale,
): void {
  if (onRenameNode) {
    onRenameNode(nodeId, name);
    return;
  }
  onEmitPatch({
    patch_id: `rename-node:${nodeId}`,
    description: translateStudio("modeling.inspector.renamePatch", { name: nodeId }, locale),
    ops: [{ op: "update_node", value: { id: nodeId, name, inputs: null, kind: null } }],
  });
}

function toggleSuppressed(
  node: IrNode,
  suppressed: boolean,
  onSetNodeSuppressed: FeaturePropertyInspectorProps["onSetNodeSuppressed"],
  onEmitPatch: (patch: GraphPatch) => void,
  locale?: SupportedLocale,
): void {
  if (onSetNodeSuppressed) {
    onSetNodeSuppressed(node.id, !suppressed);
    return;
  }
  onEmitPatch({
    patch_id: `toggle-suppress:${node.id}`,
    description: translateStudio(suppressed ? "modeling.inspector.unsuppressPatch" : "modeling.inspector.suppressPatch", { name: node.id }, locale),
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
  locale?: SupportedLocale,
): void {
  if (onUpsertParameter) {
    onUpsertParameter(parameter);
    return;
  }
  onEmitPatch({
    patch_id: `update-parameter:${parameter.name}`,
    description: translateStudio("modeling.inspector.parameterPatch", { name: parameter.name }, locale),
    ops: [{ op: "upsert_parameter", value: parameter }],
  });
}

function nextTextParameter(parameter: ParameterDef, draft: string): ParameterDef | null {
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
  return null;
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

function formatDetail(labelKey: string, value: string | number, locale?: SupportedLocale): string {
  return translateStudio("modeling.inspector.detail", { label: translateStudio(labelKey, undefined, locale), value }, locale);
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
  locale?: SupportedLocale,
): GraphPatch {
  return {
    patch_id: `update-node:${node.id}`,
    description: translateStudio("modeling.inspector.specPatch", { id: node.id }, locale),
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
  const { t } = useI18n();
  const spec = parseRawFeatureSpec(node);
  if (!Array.isArray(spec?.entities) || !Array.isArray(spec.patterns) || !spec.patterns.length) return null;
  return <section className="datum-spec-inspector" aria-label={t("modeling.inspector.sketchPattern")}>
    <h4 className="explain-heading">{t("modeling.inspector.sketchPattern")}</h4>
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

function formatSpecDim(raw: unknown, fallbackInput: IrValue | undefined, locale?: SupportedLocale): string | null {
  if (raw && typeof raw === "object" && "source" in raw) {
    const dim = raw as { source?: string; value?: number; unit?: string; param_id?: string; node_id?: string };
    if (dim.source === "literal" && typeof dim.value === "number") {
      return `${dim.value}${dim.unit ?? ""}`;
    }
    if (dim.source === "param" && dim.param_id) return translateStudio("modeling.field.parameterNamed", { name: dim.param_id }, locale);
    if (dim.source === "node_output" && dim.node_id) return dim.node_id;
  }
  return fallbackInput ? formatIrValueText(fallbackInput) : null;
}

function formatSpecInt(raw: unknown, fallbackInput: IrValue | undefined, locale?: SupportedLocale): string | null {
  if (raw && typeof raw === "object" && "source" in raw) {
    const item = raw as { source?: string; value?: number; param_id?: string; node_id?: string };
    if (item.source === "literal" && typeof item.value === "number") return String(item.value);
    if (item.source === "param" && item.param_id) return translateStudio("modeling.field.parameterNamed", { name: item.param_id }, locale);
    if (item.source === "node_output" && item.node_id) return item.node_id;
  }
  return fallbackInput ? formatIrValueText(fallbackInput) : null;
}

function stringList(raw: unknown): string[] {
  return Array.isArray(raw) ? raw.filter((item): item is string => typeof item === "string" && item.length > 0) : [];
}

export function buildAdr21InspectorSummary(
  graph: CanonicalGraph,
  node: IrNode,
  locale?: SupportedLocale,
): { title: string; details: readonly string[] } | null {
  const kind = node.kind.kind;
  const spec = parseRawFeatureSpec(node);
  const details: string[] = [];
  if (kind === "extrude") {
    const depth = spec?.depth_spec as { mode?: unknown; distance?: unknown; face?: unknown } | undefined;
    const mode = depth?.mode;
    const depthLabels = extrudeDepthLabels(locale);
    const label = typeof mode === "string" && Object.hasOwn(depthLabels, mode)
      ? depthLabels[mode as keyof typeof depthLabels] : depthLabels.blind;
    details.push(formatDetail("modeling.field.depthMode", label, locale));
    const distance = formatSpecDim(depth?.distance ?? spec?.distance, node.inputs.distance, locale);
    if (mode !== "through_all" && mode !== "up_to_next" && mode !== "up_to_face" && distance) details.push(formatDetail("modeling.field.distance", distance, locale));
    if (mode === "up_to_face" && typeof depth?.face === "string") details.push(formatDetail("modeling.field.endFace", depth.face, locale));
    return { title: translateStudio("modeling.inspector.extrudeSpec", undefined, locale), details };
  }
  if (kind === "fillet") {
    const start = formatSpecDim(spec?.radius, node.inputs.radius, locale);
    const end = formatSpecDim(spec?.end_radius, node.inputs.end_radius, locale);
    details.push(formatDetail("modeling.field.radiusMode", end ? translateStudio("modeling.field.variableRadius", undefined, locale) : translateStudio("modeling.field.fixedRadius", undefined, locale), locale));
    if (start) details.push(formatDetail("modeling.field.startRadius", start, locale));
    if (end) details.push(formatDetail("modeling.field.endRadius", end, locale));
    return { title: translateStudio("modeling.inspector.filletSpec", undefined, locale), details };
  }
  const feature = spec?.feature;
  if (kind !== "std_lib_call" || !spec || !isEngineeringFeatureKind(feature)) return null;
  for (const [field, [label]] of engineeringNumberFields(feature, locale)) {
    const raw = spec[field];
    const value = typeof raw === "number" ? String(raw) : formatSpecDim(raw, node.inputs[field], locale);
    if (value) details.push(translateStudio("modeling.inspector.detail", { label: field === "bore_diameter" ? translateStudio("modeling.field.boreDiameter", undefined, locale) : label, value }, locale));
  }
  const solid = typeof spec.solid === "string" ? spec.solid : extractNodeRefId(node.inputs.solid);
  if (solid) details.push(formatDetail("modeling.field.target", nodeDisplayLabel(graph, solid), locale));
  if (feature === "split_body") {
    const plane = spec.plane as { kind?: unknown; plane?: unknown; frame?: unknown; face?: unknown; offset?: unknown } | undefined;
    if (typeof spec.tool_solid === "string") details.push(formatDetail("modeling.field.toolBody", nodeDisplayLabel(graph, spec.tool_solid), locale));
    else if (plane && typeof plane.kind === "string") {
      const source = plane.kind === "datum" && typeof plane.plane === "string" ? plane.plane.toUpperCase()
        : typeof plane.plane === "string" ? nodeDisplayLabel(graph, plane.plane)
        : typeof plane.frame === "string" ? nodeDisplayLabel(graph, plane.frame)
        : typeof plane.face === "string" ? plane.face : translateStudio("modeling.field.custom", undefined, locale);
      details.push(formatDetail("modeling.field.splitPlane", source, locale));
    }
    details.push(typeof spec.tool_solid === "string"
      ? formatDetail("modeling.field.keep", spec.keep_positive === false ? translateStudio("modeling.field.outside", undefined, locale) : translateStudio("modeling.field.inside", undefined, locale), locale)
      : formatDetail("modeling.field.keep", spec.keep_positive === false ? translateStudio("modeling.field.negativeSide", undefined, locale) : translateStudio("modeling.field.positiveSide", undefined, locale), locale));
  }
  if (feature === "keyway_bore") {
    const depth = spec.depth as { kind?: unknown; depth?: unknown } | undefined;
    details.push(formatDetail("modeling.field.keyway", spec.standard_din6885 === false ? translateStudio("modeling.field.custom", undefined, locale) : "DIN 6885", locale));
    if (depth?.kind === "through_all") details.push(formatDetail("modeling.field.holeDepth", translateStudio("modeling.field.through", undefined, locale), locale));
    else if (depth?.kind === "blind") details.push(formatDetail("modeling.field.blindHoleDepth", formatSpecDim(depth.depth, undefined, locale) ?? translateStudio("modeling.field.unspecified", undefined, locale), locale));
  }
  if (feature === "spur_gear" || feature === "helical_gear") {
    details.push(formatDetail("modeling.field.shaftKeyway", spec.keyway === true ? translateStudio("modeling.field.present", undefined, locale) : translateStudio("modeling.field.absent", undefined, locale), locale));
  }
  if (feature === "helical_spring") {
    details.push(formatDetail("modeling.field.handedness", spec.left_handed === true ? translateStudio("modeling.field.handedLeft", undefined, locale) : translateStudio("modeling.field.handedRight", undefined, locale), locale));
    details.push(formatDetail("modeling.field.springEnd", spec.end_style === "open" ? translateStudio("modeling.field.coilOpen", undefined, locale) : spec.end_style === "closed" ? translateStudio("modeling.field.coilClosed", undefined, locale) : translateStudio("modeling.field.coilGround", undefined, locale), locale));
  }
  return { title: engineeringFeatureTitles(locale)[feature], details };
}

function FeatureSummarySection({
  graph,
  node,
}: {
  readonly graph: CanonicalGraph;
  readonly node: IrNode;
}) {
  const { t, resolvedLocale } = useI18n();
  const kind = node.kind.kind;
  const adr21 = buildAdr21InspectorSummary(graph, node, resolvedLocale);
  if (adr21) return <FeatureSummary title={adr21.title} details={adr21.details} />;
  if (!DETAIL_FEATURE_KINDS.has(kind)) return null;
  const spec = parseRawFeatureSpec(node);
  const details: string[] = [];
  let title = t("modeling.inspector.featureSpec");

  if (kind === "sweep") {
    title = t("modeling.inspector.sweepSpec");
    if (typeof spec?.keep_normal === "boolean") {
      details.push(formatDetail("modeling.field.keepNormal", spec.keep_normal ? t("modeling.field.yes") : t("modeling.field.no"), resolvedLocale));
    }
    const twistText = formatSpecDim(spec?.twist_angle, node.inputs.twist_angle, resolvedLocale);
    if (twistText) details.push(formatDetail("modeling.field.twistAngle", twistText, resolvedLocale));
    if (typeof spec?.end_scale === "number") {
      details.push(formatDetail("modeling.field.endScale", spec.end_scale, resolvedLocale));
    }
  } else if (kind === "loft_guided") {
    title = t("modeling.inspector.loftSpec");
    const sections = stringList(spec?.sections);
    const sectionIds = sections.length > 0 ? sections : extractNodeRefList(node.inputs.sections);
    if (sectionIds.length > 0) details.push(formatDetail("modeling.field.sectionCount", sectionIds.length, resolvedLocale));
    const specGuides = stringList(spec?.guides);
    const guideIds = specGuides.length > 0 ? specGuides : extractNodeRefList(node.inputs.guides);
    if (guideIds.length > 0) {
      details.push(formatDetail("modeling.field.guideList", guideIds.map((id) => nodeDisplayLabel(graph, id)).join(t("modeling.inspector.guideSeparator")), resolvedLocale));
    }
  } else if (kind === "revolve") {
    title = t("modeling.inspector.revolveSpec");
    const angleText = formatSpecDim(spec?.angle, node.inputs.angle, resolvedLocale);
    if (angleText) details.push(formatDetail("modeling.field.rotationAngle", angleText, resolvedLocale));
    const axisFrame = typeof spec?.axis_frame === "string" ? spec.axis_frame : extractNodeRefId(node.inputs.axis_frame);
    if (axisFrame) details.push(formatDetail("modeling.field.axisFrame", nodeDisplayLabel(graph, axisFrame), resolvedLocale));
    const axisPoint = typeof spec?.axis_point === "string" ? spec.axis_point : extractNodeRefId(node.inputs.axis_point);
    if (axisPoint) details.push(formatDetail("modeling.field.axisThroughPoint", nodeDisplayLabel(graph, axisPoint), resolvedLocale));
  } else if (kind === "pattern_linear") {
    title = t("modeling.inspector.linearPatternSpec");
    const countText = formatSpecInt(spec?.count, node.inputs.count, resolvedLocale);
    if (countText) details.push(formatDetail("modeling.field.count", countText, resolvedLocale));
    const spacingText = formatSpecDim(spec?.spacing, node.inputs.spacing, resolvedLocale);
    if (spacingText) details.push(formatDetail("modeling.field.spacing", spacingText, resolvedLocale));
    const frameId = typeof spec?.frame === "string" ? spec.frame : extractNodeRefId(node.inputs.frame);
    if (frameId) details.push(formatDetail("modeling.field.referenceFrame", nodeDisplayLabel(graph, frameId), resolvedLocale));
  } else if (kind === "pattern_polar") {
    title = t("modeling.inspector.circularPatternSpec");
    const countText = formatSpecInt(spec?.count, node.inputs.count, resolvedLocale);
    if (countText) details.push(formatDetail("modeling.field.count", countText, resolvedLocale));
    const angleText = formatSpecDim(spec?.total_angle, node.inputs.angle, resolvedLocale);
    if (angleText) details.push(formatDetail("modeling.field.totalAngle", angleText, resolvedLocale));
    const frameId = typeof spec?.frame === "string" ? spec.frame : extractNodeRefId(node.inputs.frame);
    if (frameId) details.push(formatDetail("modeling.field.referenceFrame", nodeDisplayLabel(graph, frameId), resolvedLocale));
    const axisPoint = typeof spec?.axis_point === "string" ? spec.axis_point : extractNodeRefId(node.inputs.axis_point);
    if (axisPoint) details.push(formatDetail("modeling.field.axisPoint", nodeDisplayLabel(graph, axisPoint), resolvedLocale));
  }

  return <FeatureSummary title={title} details={details} />;
}

function FeatureSummary({ title, details }: { readonly title: string; readonly details: readonly string[] }) {
  const { t } = useI18n();
  return (
    <section className="datum-spec-inspector" aria-label={t("modeling.inspector.specSummary")}>
      <h4 className="explain-heading">{title}</h4>
      {details.length === 0 ? (
        <p className="workbench-panel-empty">{t("modeling.inspector.noOptionalParameters")}</p>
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
  const { t, resolvedLocale } = useI18n();
  if (!DATUM_CURVE_NODE_KINDS.has(node.kind.kind)) return null;
  const spec = parseDatumFeatureSpec(node);
  const emitSpec = (nextSpec: DatumCurveFeatureSpec) =>
    onEmitPatch(buildUpdateFeatureSpecPatch(node, nextSpec, resolvedLocale));

  const kindLabel =
    node.kind.kind === "datum_point"
      ? t("modeling.feature.datumPoint")
      : node.kind.kind === "datum_frame"
        ? t("modeling.feature.datumFrame")
        : node.kind.kind === "datum_plane"
          ? t("modeling.feature.referencePlane")
          : t("modeling.feature.curve3d");

  if (!spec) {
    return (
      <section className="datum-spec-inspector" aria-label={t("modeling.inspector.datumCurveSpec")}>
        <h4 className="explain-heading">{kindLabel}</h4>
        <p className="workbench-panel-empty">{t("modeling.inspector.noFeatureSpec")}</p>
      </section>
    );
  }

  return (
    <section className="datum-spec-inspector" aria-label={t("modeling.inspector.datumCurveSpec")}>
      <h4 className="explain-heading">{t("modeling.inspector.namedSpec", { name: kindLabel })}</h4>
      {spec.feature === "datum_point" && (
        <div className="explain-list">
          {spec.parent_frame ? <div className="muted-text">{formatDetail("modeling.field.parentFrame", spec.parent_frame)}</div> : null}
          <Vec3SpecFields
            key={`${node.id}:pt:${spec.position_mm.join(",")}`}
            labelPrefix={t("modeling.field.coordinates")}
            unit="mm"
            value={spec.position_mm}
            onCommit={(nextVec) => emitSpec({ ...spec, position_mm: nextVec })}
          />
        </div>
      )}

      {spec.feature === "datum_frame" && (
        <div className="explain-list">
          <div className="muted-text">
            {formatDetail("modeling.field.method", spec.definition.mode)}
            {spec.parent_frame ? t("modeling.inspector.detailSuffix", { label: t("modeling.field.parentFrame"), value: spec.parent_frame }) : ""}
          </div>
          {spec.definition.mode === "pose" && (
            <>
              <Vec3SpecFields
                key={`${node.id}:tr:${(spec.definition.translation_mm ?? [0, 0, 0]).join(",")}`}
                labelPrefix={t("modeling.field.origin")}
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
                labelPrefix={t("modeling.feature.rotation")}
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
              <div className="muted-text">{formatDetail("modeling.field.curve", spec.definition.curve)}</div>
              <ScalarSpecField
                key={`${node.id}:frame-t:${spec.definition.parameter ?? 0.5}`}
                label={t("modeling.field.parameterT")}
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
              {formatDetail("modeling.field.threePoints", [spec.definition.origin, spec.definition.x_point, spec.definition.xy_point]
                .map(formatPoint3Summary).join(" / "))}
            </div>
          )}
          {(spec.definition.mode === "origin_normal_x" || spec.definition.mode === "origin_xy") && (
            <Vec3SpecFields
              key={`${node.id}:orig:${spec.definition.origin_mm.join(",")}`}
              labelPrefix={t("modeling.field.origin")}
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
          <div className="muted-text">{formatDetail("modeling.field.method", spec.definition.mode)}</div>
          {spec.definition.mode === "from_frame" && (
            <>
              <div className="muted-text">
                {formatDetail("modeling.field.frame", spec.definition.frame)}
                {t("modeling.inspector.detailSuffix", { label: t("modeling.field.plane"), value: (spec.definition.plane ?? "xy").toUpperCase() })}
              </div>
              {(!spec.definition.offset || spec.definition.offset.binding === "literal") && (
                <ScalarSpecField
                  key={`${node.id}:plane-off:${spec.definition.offset?.binding === "literal" ? spec.definition.offset.value : 0}`}
                  label={t("modeling.field.offset")}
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
              <div className="muted-text">{formatDetail("modeling.field.plane", spec.definition.plane.toUpperCase())}</div>
              {spec.definition.offset.binding === "literal" && (
                <ScalarSpecField
                  key={`${node.id}:datum-off:${spec.definition.offset.value}`}
                  label={t("modeling.field.offset")}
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
              <div className="muted-text">{formatDetail("modeling.field.curve", spec.definition.curve)}</div>
              <ScalarSpecField
                key={`${node.id}:plane-t:${spec.definition.parameter ?? 0.5}`}
                label={t("modeling.field.parameterT")}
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
              {formatDetail("modeling.field.threePoints", [spec.definition.origin, spec.definition.x_point, spec.definition.xy_point]
                .map(formatPoint3Summary).join(" / "))}
            </div>
          )}
        </div>
      )}

      {spec.feature === "curve_3d" && (
        <div className="explain-list">
          <div className="muted-text">
            {formatDetail("modeling.field.type", spec.definition.kind)}
            {spec.parent_frame ? t("modeling.inspector.detailSuffix", { label: t("modeling.field.parentFrame"), value: spec.parent_frame }) : ""}
          </div>
          {(spec.definition.kind === "spline_interpolate" || spec.definition.kind === "polyline") && (
            <>
              <div className="muted-text">{formatDetail("modeling.field.controlPointCount", spec.definition.points.length)}</div>
              <label className="fd-check-inline">
                <input
                  type="checkbox"
                  aria-label={t("modeling.field.closedCurve")}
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
                <span>{t("modeling.field.closedCurve")}</span>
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
                  label={t("modeling.field.radius")}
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
                  label={t("modeling.field.pitch")}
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
                label={t("modeling.field.turns")}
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
                  aria-label={t("modeling.field.handedLeft")}
                  checked={Boolean(spec.definition.left_handed)}
                  onChange={(event) => {
                    const def = spec.definition as Extract<Curve3DDef, { kind: "helix" }>;
                    emitSpec({
                      ...spec,
                      definition: { ...def, left_handed: event.target.checked },
                    });
                  }}
                />
                <span>{t("modeling.field.handedLeft")}</span>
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
  const { t, resolvedLocale } = useI18n();
  const fields = parametricCurveFields(resolvedLocale);
  const error = parametricCurveValidationError(draft, resolvedLocale);
  return <>
    {(Object.keys(fields) as (keyof typeof fields)[]).map((field) => (
      <label className="ai-config-field" key={field}>
        <span>{fields[field]}</span>
        <input value={draft[field] ?? "t"} onChange={(event) => setDraft({ ...draft, [field]: event.target.value })} />
      </label>
    ))}
    <label className="fd-check-inline">
      <input type="checkbox" checked={Boolean(draft.closed)} onChange={(event) => setDraft({ ...draft, closed: event.target.checked })} /> {t("modeling.field.closedCurve")}
    </label>
    {error && <p role="status">{error}</p>}
    <button type="button" className="tool-btn is-compact" disabled={Boolean(error) || draft === definition}
      onClick={() => onCommit(draft)}>{t("modeling.inspector.applyCurveSpec")}</button>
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
  const { t } = useI18n();
  return (
    <>
      {(["X", "Y", "Z"] as const).map((axis, idx) => (
        <ScalarSpecField
          key={axis}
          label={t("modeling.field.axisLabel", { label: labelPrefix, axis })}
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
  return (
    <label className="ai-config-field">
      <span>{label}</span>
      <EngineeringNumberInput
        value={value}
        min={min}
        max={max}
        className="text-input"
        ariaLabel={label}
        onCommit={onCommit}
        suffix={unit ? <span className="mini-badge">{unit}</span> : undefined}
      />
    </label>
  );
}
