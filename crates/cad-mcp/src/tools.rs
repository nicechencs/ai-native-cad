//! Eight orthogonal MCP tools. Schemas stay small and point at `aicad://`.

use std::path::Path;

use cad_api::{
    CanonicalGraph, ContextSliceRequest, ExplainTarget, InspectSummaryOptions, NodeId,
    NodeRecoveryHint, inspect_document_summary_paged, read_design_contract, slice_document_context,
};
use cad_decompiler::{
    AlignmentMode, AttributedAdjacencyGraph, DefaultFeatureRecognizer, FeatureRecognizer,
    RecognitionOptions, SolidComparisonOptions, SolidDescriptor, compare_solids,
};
use cad_runtime::{
    Actor, BranchTarget, CoordFrame3D, DocumentSession, ParetoBranchInput, RuntimeError,
    RuntimeMode, VerificationProfile, query_clear_mounting_regions, query_mating_interfaces,
    rank_pareto_branches, render_availability_diagnostic,
};
use cad_topo::{
    CandidateEntity, EvolutionRecord, GeometricFingerprint, MatchTolerances, MeasurementKind,
    MeasurementOptions, TopoEntityId, TopoError, TopoRef, TopoSnapshot, TopologyQueryFilter,
    build_ambiguous_topo_hints, measure_geometry_refs, query_topology,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::GatewayError;
use crate::protocol::{ReviewRevisions, estimate_tokens, tool_result, tool_result_with_images};
use crate::sanitize::sanitize_untrusted_label;
use crate::verify::parse_profile;

pub use crate::protocol::estimate_tokens as estimate_token_budget;

pub const TOOL_NAMES: [&str; 8] = [
    "cad_session_context",
    "cad_inspect_and_slice",
    "cad_query_geometry",
    "cad_apply_commands",
    "cad_sync_kcl_view",
    "cad_verify_and_render",
    "cad_branch_control",
    "cad_export_artifacts",
];

pub fn tool_definitions() -> Value {
    json!([
        tool(
            "cad_session_context",
            "Read mode, project path, revision, branch, viewport selection, camera, and design contract.",
            object(json!({}), &[]),
        ),
        tool(
            "cad_inspect_and_slice",
            "Read a paged summary, focus slice, or spatial ROI. Schemas: aicad://schema/semantic-commands.",
            object(
                json!({
                    "granularity": {"type": "string", "enum": ["summary", "slice", "roi"]},
                    "focus_nodes": {"type": "array", "items": {"type": "string"}},
                    "focus_topo_refs": {"type": "array", "items": {"type": "string"}},
                    "upstream_depth": {"type": "integer"},
                    "downstream_depth": {"type": "integer"},
                    "offset": {"type": "integer", "minimum": 0, "default": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 256, "default": 64},
                    "include_merkle": {"type": "boolean", "default": false},
                    "include_execution_order": {"type": "boolean", "default": false},
                    "roi": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "cadpack_path": {"type": "string"},
                            "min_mm": {"type": "array", "items": {"type": "number"}},
                            "max_mm": {"type": "array", "items": {"type": "number"}}
                        },
                        "required": ["min_mm", "max_mm"]
                    }
                }),
                &[]
            ),
        ),
        tool(
            "cad_query_geometry",
            "Query topology, measurements, datums, features, similarity, mounting, or mating interfaces.",
            object(
                json!({
                    "query": {"type": "string", "enum": ["topology", "measure", "explain", "datum", "mounting_regions", "mating_interfaces", "features", "similarity"]},
                    "node_id": {"type": "string"},
                    "compare_branch": {"type": "string"},
                    "node_a": {"type": "string"},
                    "node_b": {"type": "string"},
                    "align": {"type": "string", "enum": ["in_place", "rigid", "scale"], "default": "rigid"},
                    "normal": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "default": [0, 0, 1]},
                    "min_wall_mm": {"type": "number", "minimum": 0, "default": 1},
                    "hole_diameter_mm": {"type": "number", "minimum": 0, "default": 3},
                    "limit": {"type": "integer", "minimum": 0, "maximum": 128, "default": 16},
                    "from_frame": {"type": "string", "description": "datum source frame node ID; default world."},
                    "to_frame": {"type": "string", "description": "datum destination frame node ID; default world."},
                    "point_mm": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": "datum point in from_frame coordinates, converted to to_frame."},
                    "curve_id": {"type": "string", "description": "Optional Curve3D node ID to sample at parameter."},
                    "parameter": {"type": "number", "description": "Curve parameter in [0, 1]; default 0."},
                    "filter": {"type": "object", "description": "Topology filter. Optional fields include entity_kind, surface_class, creator_node_id, normal_target, normal_angle_tol_deg, and limit."},
                    "snapshot": {"type": "array", "items": {"type": "object"}, "description": "Defaults to the live topology snapshot."},
                    "left": {"type": "object", "description": "For distance kinds: {\"Lineage\": topo_ref} or {\"Query\": {\"entity_kind\":\"Face\",\"filters\":[{\"Surface\":\"Plane\"}],\"tie_breakers\":[],\"require_unique\":true}}. Use single-key filter objects."},
                    "right": {"type": "object", "description": "Required for distance kinds, same shape as left."},
                    "kind": {"type": "string", "enum": ["volume", "bounding_box", "CentroidDistance", "ParallelPlaneDistance", "Coaxiality", "AngleDeg"], "description": "volume and bounding_box read the finished solid without left/right."},
                    "tolerances": {"type": "object"},
                    "options": {"type": "object"},
                    "target": {"type": "object", "description": "explain only. {\"target\":\"node\",\"node_id\":\"plate\"} or {\"target\":\"parameter\",\"name\":\"width\"}."}
                }),
                &["query"]
            ),
        ),
        tool(
            "cad_apply_commands",
            "Atomic Vec<SemanticCommand>. Read aicad://schema/semantic-commands first. To change a literal width, depth, height, radius, distance, diameter, or origin on an existing box, cylinder, extrude, or hole, use set_feature_input; do not delete and recreate the node. If that input is bound to a parameter, use upsert_parameter instead. Returns ChangeSummary and revision.",
            object(json!({
                "expected_revision": {"type": "integer"},
                "actor": {
                    "type": "object",
                    "description": "Caller identity. kind=agent is invalid. External agents must send {\"kind\":\"external_agent\",\"client\":\"<client>\",\"session_id\":\"<id>\"} (e.g. client=\"claude-code\", session_id=\"s1\"). Do not send human_ui unless this call comes from the CAD UI.",
                    "properties": {
                        "kind": {"type": "string", "enum": ["human_ui", "builtin_agent", "external_agent", "python_sdk", "kcl_view"]},
                        "client": {"type": "string", "description": "Required when kind is external_agent."},
                        "session_id": {"type": "string", "description": "Required when kind is external_agent. Any stable non-empty caller-chosen string id (e.g. \"s1\") used to name the preview branch."}
                    },
                    "required": ["kind"]
                },
                "branch_policy": {"type": "string", "description": "preview (default), active, main, commit_if_pass, or named:<branch>"},
                "approval_token": {"type": "string"},
                "commands": {"type": "array", "items": {"type": "object"}, "description": "See aicad://schema/feature/<kind>. set_feature_input args are {node_id, input, length_mm?} or {node_id, input, vector_mm?}."}
            }), &["expected_revision", "actor", "commands"]),
        ),
        tool(
            "cad_sync_kcl_view",
            "Emit the .kcl view, or sync edited .kcl with expected_revision.",
            object(json!({
                "action": {"type": "string", "enum": ["emit", "sync"]},
                "expected_revision": {"type": "integer"},
                "actor": {"type": "object"},
                "kcl": {"type": "string"},
                "approval_token": {"type": "string"}
            }), &["action"]),
        ),
        tool(
            "cad_verify_and_render",
            "L0-L4 tri-state report. profile is fast or release. Verify branches concurrently and optionally rank Pareto fronts. Render pixels stay UNKNOWN.",
            object(
                json!({
                    "profile": {"type": "string", "enum": ["fast", "release"]},
                    "render": {"type": "boolean"},
                    "views": {"type": "array", "items": {"type": "string", "enum": ["iso", "front", "top", "right"]}},
                    "branches": {"type": "array", "items": {"type": "string"}},
                    "pareto": {"type": "boolean"}
                }),
                &[]
            ),
        ),
        tool(
            "cad_branch_control",
            "List, diff, request_review (returns branch and main revisions), commit_preview, discard_preview, undo, or redo.",
            object(
                json!({
                    "action": {"type": "string"},
                    "branch": {"type": "string"},
                    "expected_revision": {"type": "integer", "description": "Candidate revision for a review transition, or active revision for undo/redo."},
                    "expected_branch_revision": {"type": "integer", "description": "Reviewed branch_revision."},
                    "expected_main_revision": {"type": "integer", "description": "Reviewed main_revision."},
                    "approval_token": {"type": "string"}
                }),
                &["action"]
            ),
        ),
        tool(
            "cad_export_artifacts",
            "Export STEP AP242, IGES (native OCCT), 3MF, DXF, SVG, URDF with STL meshes, USDA, or a GB/T drawing (gbt_svg/gbt_dxf/gbt_pdf/gbt_drawing_json) inside the workspace. part_label selects the finished solid; node_id selects that exact node.",
            object(json!({
                "format": {"type": "string"},
                "path": {"type": "string"},
                "part_label": {"type": "string", "description": "User-facing part name. Resolves to the finished solid. Case-insensitive."},
                "node_id": {"type": "string", "description": "Explicit node id. Exports that node even when consumed."},
                "drawing_options": {"type": "object", "description": "For gbt_* drawing formats. See aicad://schema/drawing-auto-dim."}
            }), &["format", "path"]),
        )
    ])
}

pub fn export_openai_tool_schemas() -> Value {
    let Value::Array(tools) = tool_definitions() else {
        return json!([]);
    };
    Value::Array(
        tools
            .into_iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.get("name").cloned().unwrap_or(Value::Null),
                        "description": tool.get("description").cloned().unwrap_or(Value::Null),
                        "parameters": tool.get("inputSchema").cloned().unwrap_or(json!({})),
                    }
                })
            })
            .collect(),
    )
}

pub fn tools_list_result() -> Value {
    json!({ "tools": tool_definitions() })
}

pub fn token_budget_of_tools_list() -> usize {
    let raw = serde_json::to_string(&tools_list_result()).unwrap_or_default();
    estimate_tokens(&raw)
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionContextArgs {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectRoiArgs {
    cadpack_path: Option<String>,
    min_mm: [f64; 3],
    max_mm: [f64; 3],
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectAndSliceArgs {
    #[serde(default)]
    granularity: Option<String>,
    #[serde(default)]
    focus_nodes: Option<Vec<String>>,
    #[serde(default)]
    focus_topo_refs: Option<Vec<String>>,
    #[serde(default)]
    upstream_depth: Option<usize>,
    #[serde(default)]
    downstream_depth: Option<usize>,
    offset: Option<usize>,
    limit: Option<usize>,
    include_merkle: Option<bool>,
    include_execution_order: Option<bool>,
    #[serde(default)]
    roi: Option<InspectRoiArgs>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryGeometryArgs {
    query: String,
    #[serde(default)]
    filter: Option<TopologyQueryFilter>,
    #[serde(default)]
    snapshot: Option<Vec<WireCandidate>>,
    #[serde(default)]
    left: Option<Value>,
    #[serde(default)]
    right: Option<Value>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    tolerances: Option<MatchTolerances>,
    #[serde(default)]
    options: Option<MeasurementOptions>,
    #[serde(default)]
    target: Option<ExplainTarget>,
    #[serde(default)]
    from_frame: Option<String>,
    #[serde(default)]
    to_frame: Option<String>,
    #[serde(default)]
    point_mm: Option<[f64; 3]>,
    #[serde(default)]
    curve_id: Option<String>,
    #[serde(default)]
    parameter: Option<f64>,
    normal: Option<[f64; 3]>,
    min_wall_mm: Option<f64>,
    hole_diameter_mm: Option<f64>,
    limit: Option<usize>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    compare_branch: Option<String>,
    #[serde(default)]
    node_a: Option<String>,
    #[serde(default)]
    node_b: Option<String>,
    #[serde(default)]
    align: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyCommandsArgs {
    expected_revision: u64,
    actor: Value,
    #[serde(default)]
    branch_policy: Option<String>,
    commands: Value,
    #[serde(default)]
    approval_token: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SyncKclViewArgs {
    action: String,
    #[serde(default)]
    expected_revision: Option<u64>,
    #[serde(default)]
    actor: Option<Actor>,
    #[serde(default)]
    kcl: Option<String>,
    #[serde(default)]
    approval_token: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyAndRenderArgs {
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    render: Option<bool>,
    #[serde(default)]
    views: Option<Vec<String>>,
    #[serde(default)]
    branches: Option<Vec<String>>,
    #[serde(default)]
    pareto: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BranchControlArgs {
    action: String,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    expected_revision: Option<u64>,
    #[serde(default)]
    expected_branch_revision: Option<u64>,
    #[serde(default)]
    expected_main_revision: Option<u64>,
    #[serde(default)]
    approval_token: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportArtifactsArgs {
    format: String,
    path: String,
    #[serde(default)]
    part_label: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    drawing_options: Option<cad_runtime::SessionDrawingExportOptions>,
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: &Value) -> Result<T, GatewayError> {
    serde_json::from_value(args.clone()).map_err(|err| GatewayError::invalid(err.to_string()))
}

fn attach_recovery_hints(body: &mut Value, hints: &[NodeRecoveryHint]) {
    if !hints.is_empty() {
        body["recovery_hints"] = json!(hints);
    }
}

struct TransportContext<'a> {
    is_http: bool,
    approval_token: Option<&'a str>,
    actor: Option<&'a Actor>,
}

pub(crate) fn call_tool_with_context(
    session: &mut DocumentSession,
    name: &str,
    arguments: &Value,
    is_http: bool,
    http_approval_token: Option<&str>,
    http_actor: Option<&Actor>,
) -> Result<Value, GatewayError> {
    if !TOOL_NAMES.contains(&name) {
        return Err(GatewayError::invalid(format!("unknown tool `{name}`")));
    }
    let ctx = TransportContext {
        is_http,
        approval_token: http_approval_token,
        actor: http_actor,
    };
    let payload = match name {
        "cad_session_context" => session_context(session, arguments, ctx)?,
        "cad_inspect_and_slice" => inspect(session, arguments)?,
        "cad_query_geometry" => query(session, arguments)?,
        "cad_apply_commands" => apply(session, arguments, ctx)?,
        "cad_sync_kcl_view" => sync_kcl(session, arguments, ctx)?,
        "cad_verify_and_render" => return verify(session, arguments),
        "cad_branch_control" => branch(session, arguments, ctx)?,
        "cad_export_artifacts" => export(session, arguments)?,
        _ => return Err(GatewayError::invalid(format!("unknown tool `{name}`"))),
    };
    Ok(tool_result(payload, false))
}

pub fn tool_error_result(err: &GatewayError) -> Value {
    tool_result(err.to_payload(), true)
}

fn display_clean_path(path: &Path) -> String {
    let raw = path.display().to_string();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_owned()
    } else {
        raw
    }
}

fn session_context(
    session: &DocumentSession,
    args: &Value,
    ctx: TransportContext<'_>,
) -> Result<Value, GatewayError> {
    let _parsed: SessionContextArgs = parse_args(args)?;
    let context = session.context();
    let actor = if ctx.is_http { ctx.actor } else { Some(&context.actor) };
    Ok(json!({
        "mode": context.mode,
        "project_path": display_clean_path(session.path()),
        "project_name": context.project_name,
        "revision": context.revision,
        "active_branch": context.active_branch,
        "actor": actor,
        "viewport": context.viewport,
        "design_contract": read_design_contract(session.graph()),
    }))
}

fn inspect(session: &DocumentSession, args: &Value) -> Result<Value, GatewayError> {
    let parsed: InspectAndSliceArgs = parse_args(args)?;
    let granularity = parsed
        .granularity
        .as_deref()
        .unwrap_or(if parsed.roi.is_some() {
            "roi"
        } else {
            "summary"
        });
    if !matches!(granularity, "summary" | "slice" | "roi") {
        return Err(GatewayError::invalid(
            "granularity must be summary, slice, or roi",
        ));
    }
    let roi_digest = parsed
        .roi
        .map(|roi| match roi.cadpack_path {
            Some(path) => {
                session.inspect_cadpack_roi_digest(Path::new(&path), roi.min_mm, roi.max_mm)
            }
            None => session.inspect_live_roi_digest(roi.min_mm, roi.max_mm),
        })
        .transpose()?;
    if granularity == "roi" {
        let Some(digest) = roi_digest else {
            return Err(GatewayError::invalid("granularity roi requires roi"));
        };
        return Ok(json!({
            "granularity": "roi",
            "roi_digest": digest,
            "untrusted_asset_labels": untrusted_labels(session.graph(), 0, usize::MAX),
        }));
    }
    if granularity == "summary" {
        let limit = parsed
            .limit
            .unwrap_or(InspectSummaryOptions::default().limit);
        if !(1..=256).contains(&limit) {
            return Err(GatewayError::invalid("limit must be between 1 and 256"));
        }
        let options = InspectSummaryOptions {
            offset: parsed.offset.unwrap_or(0),
            limit,
            include_merkle: parsed.include_merkle.unwrap_or(false),
            include_execution_order: parsed.include_execution_order.unwrap_or(false),
        };
        let summary = inspect_document_summary_paged(session.graph(), &options);
        let mut body = json!({
            "granularity": "summary",
            "total_nodes": summary.total_nodes,
            "truncated": summary.truncated,
            "next_offset": summary.next_offset,
            "summary": summary,
            "verification_overview": session.verify(VerificationProfile::Fast).layers,
            "untrusted_asset_labels": untrusted_labels(session.graph(), options.offset, options.limit),
        });
        if let Some(digest) = roi_digest {
            body["roi_digest"] = json!(digest);
        }
        return Ok(body);
    }
    let mut focus = parsed.focus_nodes.unwrap_or_default();
    for topo_ref in parsed.focus_topo_refs.unwrap_or_default() {
        if let Some(node) = topo_ref.split("::").next() {
            if !node.is_empty() && !node.contains(':') {
                focus.push(node.to_owned());
            }
        }
    }
    if focus.is_empty() {
        return Err(GatewayError::invalid(
            "slice requires focus_nodes or a creator id in focus_topo_refs",
        ));
    }
    let request = ContextSliceRequest {
        focus_nodes: focus.into_iter().map(NodeId::from).collect(),
        upstream_depth: parsed.upstream_depth.unwrap_or(1),
        downstream_depth: parsed.downstream_depth.unwrap_or(1),
        ensure_valid_closure: true,
    };
    let sliced = slice_document_context(session.graph(), &request)?;
    let sliced_summary =
        inspect_document_summary_paged(&sliced.graph, &InspectSummaryOptions::default());
    let (projection, projection_status) = match session.emit_kcl_for_graph(&sliced.graph) {
        Ok(kcl) => (Some(kcl), "OK"),
        Err(_) => (None, "UNKNOWN"),
    };
    let mut body = json!({
        "granularity": "slice",
        "kept_nodes": sliced.kept_nodes,
        "kept_parameters": sliced.kept_parameters,
        "graph": sliced.graph,
        "summary": sliced_summary,
        "kcl_projection": projection,
        "kcl_projection_status": projection_status,
        "untrusted_asset_labels": untrusted_labels(session.graph(), 0, usize::MAX),
    });
    if let Some(digest) = roi_digest {
        body["roi_digest"] = json!(digest);
    }
    Ok(body)
}

fn query(session: &mut DocumentSession, args: &Value) -> Result<Value, GatewayError> {
    let parsed: QueryGeometryArgs = parse_args(args)?;
    match parsed.query.as_str() {
        "explain" => {
            let target = parsed
                .target
                .ok_or_else(|| GatewayError::invalid("explain requires target"))?;
            let explained = cad_api::explain_entity(session.graph(), &target)?;
            Ok(json!({ "query": "explain", "explanation": explained }))
        }
        "topology" => {
            let snapshot = snapshot_from(session, parsed.snapshot);
            let filter = parsed.filter.unwrap_or_default();
            match query_topology(&snapshot, &filter) {
                Ok(result) => Ok(json!({ "query": "topology", "result": result })),
                Err(err) => Err(topo_failure(err, &snapshot)),
            }
        }
        "measure" => {
            if let Some(summary) = finished_solid_measure(session, parsed.kind.as_deref()) {
                return summary;
            }
            let snapshot = snapshot_from(session, parsed.snapshot);
            let left: TopoRef = parsed
                .left
                .ok_or_else(|| GatewayError::invalid("left is required"))
                .and_then(|value| {
                    serde_json::from_value(value).map_err(|err| GatewayError::invalid(err.to_string()))
                })
                .map_err(|err| {
                    GatewayError::invalid(format!(
                        "{}. Distance measures require left and right. Use kind volume or bounding_box when you do not have topology refs.",
                        err.message
                    ))
                })?;
            let right: TopoRef = parsed
                .right
                .ok_or_else(|| GatewayError::invalid("right is required"))
                .and_then(|value| {
                    serde_json::from_value(value).map_err(|err| GatewayError::invalid(err.to_string()))
                })?;
            let kind: MeasurementKind = match parsed.kind.as_deref() {
                None => MeasurementKind::CentroidDistance,
                Some(name) => parse_distance_kind(name)?,
            };
            let tolerances = parsed.tolerances.unwrap_or_default();
            let options = parsed.options.unwrap_or_default();
            match measure_geometry_refs(&snapshot, &left, &right, kind, &tolerances, &options) {
                Ok(result) => Ok(json!({ "query": "measure", "result": result })),
                Err(err) => Err(measure_failure(err, &snapshot)),
            }
        }
        "datum" => query_datum(session, parsed),
        "mounting_regions" => query_mounting_regions(session, parsed),
        "mating_interfaces" => {
            let result: Vec<_> = session.terminal_solids().into_iter().map(|(node_id, solid)| {
                json!({ "node_id": node_id, "interfaces": query_mating_interfaces(solid) })
            }).collect();
            Ok(json!({ "query": "mating_interfaces", "result": result }))
        }
        "features" => query_features(session, parsed),
        "similarity" => query_similarity(session, parsed),
        _ => Err(GatewayError::invalid(
            "query must be topology, measure, explain, datum, mounting_regions, mating_interfaces, features, or similarity",
        )),
    }
}

fn query_features(session: &DocumentSession, args: QueryGeometryArgs) -> Result<Value, GatewayError> {
    let solids: Vec<(NodeId, _)> = if let Some(node_id) = args.node_id {
        let id = NodeId::from(node_id.as_str());
        let solid = session
            .output_solid(&id)
            .ok_or_else(|| GatewayError::invalid(format!("unknown solid node `{node_id}`")))?;
        vec![(id, solid)]
    } else {
        session
            .terminal_solids()
            .into_iter()
            .map(|(id, solid)| (id.clone(), solid))
            .collect()
    };
    let result: Vec<Value> = solids
        .into_iter()
        .map(|(node_id, solid)| {
            let aag = AttributedAdjacencyGraph::from_solid(solid);
            let recognition =
                DefaultFeatureRecognizer.recognize(&aag, &RecognitionOptions::default());
            let descriptor = SolidDescriptor::from_solid_with_aag(solid, &aag, &recognition);
            json!({
                "node_id": node_id,
                "part_name": solid.part_name,
                "total_face_count": aag.faces.len(),
                "recognized_face_count": recognition.explained_face_ids.len(),
                "unrecognized_face_count": recognition.unrecognized_face_ids.len(),
                "features": recognition.features(),
                "dressup_hints": recognition.dressup_hints,
                "descriptor": descriptor,
            })
        })
        .collect();
    Ok(json!({ "query": "features", "result": result }))
}

fn query_similarity(
    session: &mut DocumentSession,
    args: QueryGeometryArgs,
) -> Result<Value, GatewayError> {
    let (alignment, scale_invariant) = match args.align.as_deref() {
        None | Some("rigid") => (AlignmentMode::AutoRigid, false),
        Some("in_place") => (AlignmentMode::InPlace, false),
        Some("scale") => (AlignmentMode::AutoSimilarity, true),
        Some(other) => {
            return Err(GatewayError::invalid(format!(
                "align must be in_place, rigid, or scale (got `{other}`)"
            )));
        }
    };

    let ((cand_label, cand_solid), (ref_label, ref_solid)) =
        if let Some(branch) = args.compare_branch.as_deref() {
            let cand = match args.node_a.as_deref() {
                Some(id) => session
                    .output_solid(&NodeId::from(id))
                    .map(|s| (id.to_owned(), s.clone()))
                    .ok_or_else(|| GatewayError::invalid(format!("unknown node_a `{id}`")))?,
                None => session
                    .terminal_solids()
                    .into_iter()
                    .next()
                    .map(|(id, s)| (id.to_string(), s.clone()))
                    .ok_or_else(|| GatewayError::invalid("active branch has no terminal solid"))?,
            };
            let branch_solids = session.evaluate_branch_terminal_solids(branch)?;
            let ref_entry = match args.node_b.as_deref() {
                Some(id) => branch_solids
                    .into_iter()
                    .find(|(nid, _)| nid.0 == id)
                    .map(|(nid, s)| (format!("{branch}:{}", nid.0), s))
                    .ok_or_else(|| {
                        GatewayError::invalid(format!("unknown node_b `{id}` on branch `{branch}`"))
                    })?,
                None => branch_solids
                    .into_iter()
                    .next()
                    .map(|(nid, s)| (format!("{branch}:{}", nid.0), s))
                    .ok_or_else(|| {
                        GatewayError::invalid(format!("branch `{branch}` has no terminal solid"))
                    })?,
            };
            (cand, ref_entry)
        } else if let (Some(a), Some(b)) = (args.node_a.as_deref(), args.node_b.as_deref()) {
            let cand = session
                .output_solid(&NodeId::from(a))
                .map(|s| (a.to_owned(), s.clone()))
                .ok_or_else(|| GatewayError::invalid(format!("unknown node_a `{a}`")))?;
            let ref_s = session
                .output_solid(&NodeId::from(b))
                .map(|s| (b.to_owned(), s.clone()))
                .ok_or_else(|| GatewayError::invalid(format!("unknown node_b `{b}`")))?;
            (cand, ref_s)
        } else {
            return Err(GatewayError::invalid(
                "similarity query requires `compare_branch` or both `node_a` and `node_b`",
            ));
        };

    let report = compare_solids(
        &cand_solid,
        &ref_solid,
        None,
        &SolidComparisonOptions {
            alignment,
            scale_invariant,
            include_sample_cloud: false,
            use_gpu: false,
            ..Default::default()
        },
    );
    Ok(json!({
        "query": "similarity",
        "candidate": cand_label,
        "reference": ref_label,
        "report": report,
    }))
}

fn query_mounting_regions(
    session: &DocumentSession,
    args: QueryGeometryArgs,
) -> Result<Value, GatewayError> {
    let normal = args.normal.unwrap_or([0.0, 0.0, 1.0]);
    let min_wall_mm = args.min_wall_mm.unwrap_or(1.0);
    let hole_diameter_mm = args.hole_diameter_mm.unwrap_or(3.0);
    let limit = args.limit.unwrap_or(16);
    if normal == [0.0; 3] || normal.iter().any(|v| !v.is_finite()) {
        return Err(GatewayError::invalid(
            "normal must be a finite nonzero vector",
        ));
    }
    if min_wall_mm < 0.0
        || hole_diameter_mm < 0.0
        || !(min_wall_mm + hole_diameter_mm * 0.5).is_finite()
    {
        return Err(GatewayError::invalid(
            "min_wall_mm and hole_diameter_mm must be finite nonnegative lengths",
        ));
    }
    if limit > 128 {
        return Err(GatewayError::invalid("limit must be at most 128"));
    }
    let mut regions = Vec::new();
    for (node_id, solid) in session.terminal_solids() {
        regions.extend(
            query_clear_mounting_regions(solid, normal, min_wall_mm, hole_diameter_mm, limit)
                .into_iter()
                .map(|region| (node_id, region)),
        );
    }
    regions.sort_by(|(a_node, a), (b_node, b)| {
        b.clearance_mm
            .total_cmp(&a.clearance_mm)
            .then_with(|| a_node.cmp(b_node))
    });
    let result: Vec<_> = regions
        .into_iter()
        .take(limit)
        .map(|(node_id, region)| {
            let mut entry = json!(region);
            entry["node_id"] = json!(node_id);
            entry
        })
        .collect();
    Ok(json!({ "query": "mounting_regions", "result": result }))
}

fn frame_to_json(frame: &CoordFrame3D) -> Value {
    json!({
        "origin_mm": frame.origin,
        "x_axis": frame.x_axis,
        "y_axis": frame.y_axis,
        "z_axis": frame.z_axis,
        "rotation_deg": frame.to_euler_zyx_deg(),
        "matrix_4x4": frame.to_world_matrix().m,
    })
}

fn query_datum(session: &DocumentSession, args: QueryGeometryArgs) -> Result<Value, GatewayError> {
    let frames = session.datum_frames();
    let planes = session.datum_planes();
    let curves = session.curves_3d();
    let mut result = json!({});
    if args.from_frame.is_some() || args.to_frame.is_some() || args.point_mm.is_some() {
        let from_id = args.from_frame.as_deref().unwrap_or("world");
        let to_id = args.to_frame.as_deref().unwrap_or("world");
        let frame = |id: &str, field: &str| match id {
            "world" => Ok(CoordFrame3D::world()),
            _ => frames.get(&NodeId::from(id)).copied().ok_or_else(|| {
                GatewayError::invalid(format!("unknown datum frame `{id}` for {field}"))
            }),
        };
        let from = frame(from_id, "from_frame")?;
        let to = frame(to_id, "to_frame")?;
        // Express the source frame in destination coordinates, not a solid placement.
        let relative = from.relative_to(&to);
        let matrix = relative.to_world_matrix();
        if !matrix.m.iter().flatten().all(|component| component.is_finite()) {
            return Err(GatewayError::invalid(
                "relative datum transform is not finite",
            ));
        }
        let mut transform = json!({
            "from_frame": from_id,
            "to_frame": to_id,
            "matrix_4x4": matrix.m,
            "translation_mm": relative.origin,
            "rotation_deg": relative.to_euler_zyx_deg(),
        });
        if let Some(point) = args.point_mm {
            let converted = matrix.transform_point(point);
            if !converted.into_iter().all(f64::is_finite) {
                return Err(GatewayError::invalid("transformed datum point is not finite"));
            }
            transform["transformed_point_mm"] = json!(converted);
        }
        result["relative_transform"] = transform;
    }
    if let Some(cid) = args.curve_id.as_deref() {
        let curve = curves
            .get(&NodeId::from(cid))
            .ok_or_else(|| GatewayError::invalid(format!("unknown curve_3d `{cid}`")))?;
        let t = args.parameter.unwrap_or(0.0);
        if !t.is_finite() || !(0.0..=1.0).contains(&t) {
            return Err(GatewayError::invalid(
                "curve parameter must be finite and within [0.0, 1.0]",
            ));
        }
        let point = curve.point_at(t);
        let tangent = curve
            .tangent_at(t)
            .map_err(|err| GatewayError::invalid(err.to_string()))?;
        let frame = curve
            .frame_at(t, None)
            .map_err(|err| GatewayError::invalid(err.to_string()))?;
        result["curve_sample"] = json!({
            "curve_id": cid,
            "parameter": t,
            "point_mm": point,
            "tangent": tangent,
            "origin_mm": frame.origin,
            "x_axis": frame.x_axis,
            "y_axis": frame.y_axis,
            "z_axis": frame.z_axis,
        });
    }
    let datum_frames: serde_json::Map<String, Value> = frames
        .iter()
        .map(|(id, frame)| (id.to_string(), frame_to_json(frame)))
        .collect();
    let datum_planes: serde_json::Map<String, Value> = planes
        .iter()
        .map(|(id, plane)| (id.to_string(), frame_to_json(plane)))
        .collect();
    let curves_3d: serde_json::Map<String, Value> = curves
        .iter()
        .map(|(id, curve)| {
            (
                id.to_string(),
                json!({
                    "closed": curve.is_closed(),
                    "arc_length_mm": curve.arc_length_mm(),
                    "start_point_mm": curve.start_point(),
                    "end_point_mm": curve.end_point(),
                    "start_tangent": curve.start_tangent(),
                    "end_tangent": curve.end_tangent(),
                    "sample_count": curve.sampled_points().len(),
                }),
            )
        })
        .collect();
    result["datum_points"] = json!(session.datum_points());
    result["datum_frames"] = Value::Object(datum_frames);
    result["datum_planes"] = Value::Object(datum_planes);
    result["curves_3d"] = Value::Object(curves_3d);
    Ok(json!({ "query": "datum", "result": result }))
}

fn enforce_external_actor(
    session: &DocumentSession,
    is_http: bool,
    actor: Actor,
) -> Result<Actor, GatewayError> {
    if session.mode() == RuntimeMode::LiveAttached || is_http {
        match &actor {
            Actor::ExternalAgent { client, session_id }
                if !client.trim().is_empty() && !session_id.trim().is_empty() =>
            {
                Ok(actor)
            }
            _ => Err(GatewayError::unauthorized(
                "untrusted MCP/HTTP callers must use a non-empty external_agent actor",
            )),
        }
    } else {
        Ok(actor)
    }
}

fn apply(
    session: &mut DocumentSession,
    args: &Value,
    ctx: TransportContext<'_>,
) -> Result<Value, GatewayError> {
    let parsed: ApplyCommandsArgs = parse_args(args)?;
    let expected = parsed.expected_revision;
    let actor: Actor = serde_json::from_value(parsed.actor).map_err(|err| {
        GatewayError::invalid(format!(
            "{err}. actor.kind must be human_ui, builtin_agent, external_agent, python_sdk, or kcl_view. kind=agent is invalid. external_agent requires client and a non-empty caller-chosen session_id, for example {{\"kind\":\"external_agent\",\"client\":\"claude-code\",\"session_id\":\"s1\"}}."
        ))
    })?;
    let actor = enforce_external_actor(session, ctx.is_http, actor)?;
    let effective_token = parsed.approval_token.as_deref().or(ctx.approval_token);
    let commands: Vec<cad_api::SemanticCommand> = serde_json::from_value(parsed.commands)
        .map_err(|err| GatewayError::new("E400_INVALID_COMMAND", err.to_string()))?;
    if commands.is_empty() {
        return Err(GatewayError::new(
            "E400_INVALID_COMMAND",
            "commands must contain at least one SemanticCommand",
        ));
    }
    let policy = parsed.branch_policy.as_deref().unwrap_or("preview");
    match policy {
        "active" => exec_with_approval(
            session,
            expected,
            actor,
            BranchTarget::Active,
            commands,
            effective_token,
        ),
        "main" => exec_with_approval(
            session,
            expected,
            actor,
            BranchTarget::Main,
            commands,
            effective_token,
        ),
        "commit_if_pass" => commit_if_pass(session, expected, actor, commands),
        name if name.starts_with("named:") => {
            let branch = named_branch_policy(name).expect("matched named policy");
            if branch.is_empty() {
                return Err(GatewayError::invalid("named branch is empty"));
            }
            let target = if branch == "main" {
                BranchTarget::Main
            } else {
                BranchTarget::Named(branch.to_owned())
            };
            exec_with_approval(session, expected, actor, target, commands, effective_token)
        }
        "preview" => {
            let branch = preview_branch(&actor);
            ensure_preview(session, &branch, expected)?;
            let outcome = session.exec_semantic_cmds_with_approval(
                Some(expected),
                actor,
                BranchTarget::Named(branch.clone()),
                commands,
                effective_token,
            )?;
            let mut body = json!({
                "revision": outcome.revision,
                "branch": outcome.branch,
                "summary": outcome.summary,
                "created_nodes": outcome.created_nodes,
                "modified_nodes": outcome.modified_nodes,
                "deleted_nodes": outcome.deleted_nodes,
                "solids": outcome.solids,
                "committed": false,
            });
            attach_recovery_hints(&mut body, &outcome.recovery_hints);
            Ok(body)
        }
        _ => Err(GatewayError::invalid(
            "branch_policy must be preview, active, main, commit_if_pass, or named:<branch>",
        )),
    }
}

fn commit_if_pass(
    session: &mut DocumentSession,
    expected: u64,
    actor: Actor,
    commands: Vec<cad_api::SemanticCommand>,
) -> Result<Value, GatewayError> {
    let result = session.exec_semantic_cmds_commit_if_pass(Some(expected), actor, commands)?;
    if result.committed {
        let mut body = json!({
            "committed": true,
            "revision": result.outcome.revision,
            "branch": result.outcome.branch,
            "summary": result.outcome.summary,
            "created_nodes": result.outcome.created_nodes,
            "modified_nodes": result.outcome.modified_nodes,
            "deleted_nodes": result.outcome.deleted_nodes,
            "solids": result.outcome.solids,
            "report": result.report,
        });
        attach_recovery_hints(&mut body, &result.outcome.recovery_hints);
        return Ok(body);
    }
    let mut body = json!({
        "committed": false,
        "revision": result.outcome.revision,
        "branch": result.outcome.branch,
        "summary": result.outcome.summary,
        "report": result.report,
        "message": "Fast L0-L2 is not all PASS, so commit_if_pass discarded the staging preview without modifying main.",
    });
    attach_recovery_hints(&mut body, &result.outcome.recovery_hints);
    Ok(body)
}

fn exec_with_approval(
    session: &mut DocumentSession,
    expected: u64,
    actor: Actor,
    target: BranchTarget,
    commands: Vec<cad_api::SemanticCommand>,
    approval_token: Option<&str>,
) -> Result<Value, GatewayError> {
    let outcome = session.exec_semantic_cmds_with_approval(
        Some(expected),
        actor,
        target,
        commands,
        approval_token,
    )?;
    let mut body = json!({
        "revision": outcome.revision,
        "branch": outcome.branch,
        "summary": outcome.summary,
        "created_nodes": outcome.created_nodes,
        "modified_nodes": outcome.modified_nodes,
        "deleted_nodes": outcome.deleted_nodes,
        "solids": outcome.solids,
    });
    attach_recovery_hints(&mut body, &outcome.recovery_hints);
    Ok(body)
}

fn sync_kcl(
    session: &mut DocumentSession,
    args: &Value,
    ctx: TransportContext<'_>,
) -> Result<Value, GatewayError> {
    let parsed: SyncKclViewArgs = parse_args(args)?;
    match parsed.action.as_str() {
        "emit" => {
            let kcl = session.emit_kcl_view()?;
            Ok(json!({ "action": "emit", "kcl": kcl, "revision": session.revision() }))
        }
        "sync" => {
            let expected = parsed
                .expected_revision
                .ok_or_else(|| GatewayError::invalid("expected_revision is required"))?;
            let actor = parsed
                .actor
                .ok_or_else(|| GatewayError::invalid("actor is required"))?;
            let actor = enforce_external_actor(session, ctx.is_http, actor)?;
            let kcl = parsed
                .kcl
                .as_deref()
                .ok_or_else(|| GatewayError::invalid("sync requires kcl"))?;
            let effective_token = parsed.approval_token.as_deref().or(ctx.approval_token);
            let outcome = session.sync_kcl_view_with_approval(
                Some(expected),
                actor,
                kcl,
                effective_token,
            )?;
            let mut body = json!({
                "action": "sync",
                "revision": outcome.revision,
                "branch": outcome.branch,
                "summary": outcome.summary,
                "solids": outcome.solids,
            });
            attach_recovery_hints(&mut body, &outcome.recovery_hints);
            Ok(body)
        }
        _ => Err(GatewayError::invalid("action must be emit or sync")),
    }
}

fn verify(session: &mut DocumentSession, args: &Value) -> Result<Value, GatewayError> {
    let parsed: VerifyAndRenderArgs = parse_args(args)?;
    let profile = parse_profile(parsed.profile.as_deref())?;
    let requested = parsed.render.unwrap_or(false);
    let mut views = Vec::new();
    if requested {
        for view in parsed.views.iter().flatten().map(String::as_str) {
            if !matches!(view, "iso" | "front" | "top" | "right") {
                return Err(GatewayError::invalid(
                    "views must be iso, front, top, or right",
                ));
            }
            if !views.contains(&view) {
                views.push(view);
            }
        }
        if views.is_empty() {
            views.extend(["iso", "front", "top", "right"]);
        }
    }
    let mut payload = if let Some(branches) = parsed.branches {
        if branches.is_empty() {
            return Err(GatewayError::invalid("branches must not be empty"));
        }
        let outcomes = session.verify_branches_concurrent(&branches, profile)?;
        let mut payload = json!({ "profile": profile.as_str(), "branches": outcomes });
        if parsed.pareto {
            let entries: Vec<_> = outcomes.iter().map(ParetoBranchInput::from).collect();
            payload["pareto_frontier"] = json!(rank_pareto_branches(&entries));
        }
        payload
    } else {
        json!({
            "profile": profile.as_str(),
            "report": session.verify(profile),
            "solids": session.solids(),
        })
    };
    let mut images = Vec::new();
    let mut metadata = Vec::new();
    let mut render = json!({ "requested": requested, "status": "UNKNOWN", "views": views });
    if requested {
        const WIDTH: u32 = 512;
        const HEIGHT: u32 = 384;
        render["note"] = json!("Advisory visual inspection only; pixels are not a PASS verdict.");
        render["branch"] = json!(session.active_branch());
        match session.render_views(&views, WIDTH, HEIGHT, true) {
            Ok(rendered) => {
                for view in rendered {
                    let mut entry = json!({
                        "view": view.view,
                        "width": WIDTH,
                        "height": HEIGHT,
                        "content_index": images.len() + 1,
                    });
                    images.push(view.png);
                    if let Some(semantic) = view.semantic {
                        entry["semantic_legend"] = json!(semantic.entries);
                        entry["semantic_mask_content_index"] = json!(images.len() + 1);
                        images.push(semantic.mask_png);
                    }
                    metadata.push(entry);
                }
            }
            Err(err) => {
                let reason = render_availability_diagnostic(&err).unwrap_or(match &err {
                    RuntimeError::ValidationFailed(_) => "The active branch has no renderable solid.",
                    _ => "The offscreen renderer could not complete.",
                });
                render["diagnostic"] = json!(format!("No PNGs rendered ({}): {reason}", err.code()));
            }
        }
    }
    render["images"] = json!(metadata);
    payload["render"] = render;
    Ok(tool_result_with_images(payload, images, false))
}

fn branch(
    session: &mut DocumentSession,
    args: &Value,
    ctx: TransportContext<'_>,
) -> Result<Value, GatewayError> {
    let parsed: BranchControlArgs = parse_args(args)?;
    let require_branch_name = |branch: Option<String>| -> Result<String, GatewayError> {
        branch
            .filter(|value| !value.is_empty())
            .ok_or_else(|| GatewayError::invalid("branch is required"))
    };
    let external_actor = ctx.actor.cloned().unwrap_or_else(|| Actor::ExternalAgent {
        client: "mcp".to_owned(),
        session_id: "branch_control".to_owned(),
    });
    let effective_token = parsed.approval_token.as_deref().or(ctx.approval_token);
    match parsed.action.as_str() {
        "list" => Ok(json!({ "action": "list", "branches": session.list_branches()? })),
        "diff" => {
            let name = require_branch_name(parsed.branch)?;
            Ok(json!({ "action": "diff", "diff": session.diff_branch(&name)? }))
        }
        "request_review" => {
            let name = match parsed.branch {
                Some(name) if !name.is_empty() => name,
                _ => session.active_branch().to_owned(),
            };
            let revisions = review_revisions(session, &name)?;
            let diff = session.diff_branch(&name)?;
            let current = review_revisions(session, &name)?;
            check_review_revision(
                &name,
                Some(revisions.branch_revision),
                current.branch_revision,
            )?;
            check_review_revision("main", Some(revisions.main_revision), current.main_revision)?;
            Ok(json!({
                "action": "request_review",
                "branch": name,
                "branch_revision": revisions.branch_revision,
                "main_revision": revisions.main_revision,
                "diff": diff,
                "desktop_delivery": "UNKNOWN",
                "message": "No desktop Change Preview host is attached. Use the diff as the review payload.",
            }))
        }
        "commit_preview" => {
            let name = require_branch_name(parsed.branch.clone())?;
            let expected = expected_review_revision(session, &name, &parsed)?;
            let outcome = session.commit_preview_with_approval(
                &name,
                external_actor,
                expected,
                effective_token,
            )?;
            let mut body = json!({
                "action": "commit_preview",
                "revision": outcome.revision,
                "branch": outcome.branch,
                "summary": outcome.summary,
                "solids": outcome.solids,
            });
            attach_recovery_hints(&mut body, &outcome.recovery_hints);
            Ok(body)
        }
        "discard_preview" => {
            let name = require_branch_name(parsed.branch.clone())?;
            let expected = expected_review_revision(session, &name, &parsed)?;
            session.discard_preview_with_approval(
                &name,
                external_actor,
                expected,
                effective_token,
            )?;
            Ok(json!({ "action": "discard_preview", "branch": name, "revision": session.revision() }))
        }
        "undo" => {
            let outcome = session.undo_with_approval(
                external_actor,
                parsed.expected_revision,
                effective_token,
            )?;
            Ok(json!({ "action": "undo", "outcome": outcome }))
        }
        "redo" => {
            let outcome = session.redo_with_approval(
                external_actor,
                parsed.expected_revision,
                effective_token,
            )?;
            Ok(json!({ "action": "redo", "outcome": outcome }))
        }
        _ => Err(GatewayError::invalid(
            "action must be list, diff, request_review, commit_preview, discard_preview, undo, or redo",
        )),
    }
}

fn review_revisions(
    session: &DocumentSession,
    branch: &str,
) -> Result<ReviewRevisions, GatewayError> {
    let branches = session.list_branches()?;
    let head = |name: &str| {
        branches
            .iter()
            .find(|info| info.branch_name == name)
            .map(|info| u64::try_from(info.head_seq).unwrap_or_default())
            .ok_or_else(|| RuntimeError::UnknownBranch(name.to_owned()))
    };
    Ok(ReviewRevisions {
        branch_revision: head(branch)?,
        main_revision: head("main")?,
    })
}

fn check_review_revision(
    branch: &str,
    expected: Option<u64>,
    actual: u64,
) -> Result<(), GatewayError> {
    if let Some(expected) = expected.filter(|expected| *expected != actual) {
        return Err(RuntimeError::RevisionConflict {
            expected,
            actual,
            latest_summary: format!("{branch} revision {actual}"),
        }
        .into());
    }
    Ok(())
}

fn expected_review_revision(
    session: &DocumentSession,
    branch: &str,
    args: &BranchControlArgs,
) -> Result<Option<u64>, GatewayError> {
    if matches!((args.expected_revision, args.expected_branch_revision), (Some(a), Some(b)) if a != b)
    {
        return Err(GatewayError::invalid(
            "expected_revision and expected_branch_revision disagree",
        ));
    }
    let expected = args.expected_branch_revision.or(args.expected_revision);
    if let Some(main) = args.expected_main_revision {
        let revisions = review_revisions(session, branch)?;
        check_review_revision("main", Some(main), revisions.main_revision)?;
        // Promotion independently checks that main still equals the fork base in its write transaction.
        if args.action == "commit_preview" && branch != "main" {
            let base = session
                .list_branches()?
                .into_iter()
                .find(|info| info.branch_name == branch)
                .and_then(|info| info.base_seq)
                .unwrap_or_default();
            let base_revision = u64::try_from(base).unwrap_or_default();
            if main != base_revision {
                return Err(RuntimeError::PreviewDiverged {
                    main_revision: main,
                    base_revision,
                }
                .into());
            }
        }
        return Ok(Some(expected.unwrap_or(revisions.branch_revision)));
    }
    Ok(expected)
}

fn export(session: &DocumentSession, args: &Value) -> Result<Value, GatewayError> {
    let parsed: ExportArtifactsArgs = parse_args(args)?;
    if parsed.format.is_empty() {
        return Err(GatewayError::invalid("format is required"));
    }
    if parsed.path.is_empty() {
        return Err(GatewayError::invalid("path is required"));
    }
    let label = parsed
        .part_label
        .as_deref()
        .map(sanitize_untrusted_label);
    let node_id = parsed
        .node_id
        .as_deref()
        .map(sanitize_untrusted_label);
    if cad_runtime::canonical_gbt_drawing_format(&parsed.format).is_some() {
        let opts = parsed.drawing_options.unwrap_or_default();
        let result = cad_runtime::export_auto_drawing_artifact(
            session,
            &parsed.format,
            Path::new(&parsed.path),
            label.as_deref(),
            node_id.as_deref(),
            &opts,
        )?;
        let mut body = serde_json::to_value(&result.artifact)
            .map_err(|err| GatewayError::invalid(err.to_string()))?;
        body["scale"] = json!(result.scale);
        body["scale_label"] = json!(result.scale_label);
        if let Some(report) = &result.auto_dim_report {
            body["auto_dim_report"] = serde_json::to_value(report)
                .map_err(|err| GatewayError::invalid(err.to_string()))?;
        }
        if let Some(refresh) = &result.refresh_report {
            body["refresh_report"] = serde_json::to_value(refresh)
                .map_err(|err| GatewayError::invalid(err.to_string()))?;
        }
        body["untrusted_asset_labels"] = json!(label.into_iter().collect::<Vec<_>>());
        return Ok(body);
    }
    if parsed.drawing_options.is_some() {
        return Err(GatewayError::invalid(
            "drawing_options is only valid for gbt_svg, gbt_dxf, gbt_pdf, or gbt_drawing_json",
        ));
    }
    let report = session.export_artifact_selection(
        &parsed.format,
        Path::new(&parsed.path),
        label.as_deref(),
        node_id.as_deref(),
    )?;
    let mut body = serde_json::to_value(&report)
        .map_err(|err| GatewayError::invalid(err.to_string()))?;
    body["untrusted_asset_labels"] = json!(label.into_iter().collect::<Vec<_>>());
    Ok(body)
}

fn ensure_preview(
    session: &mut DocumentSession,
    branch: &str,
    expected: u64,
) -> Result<(), GatewayError> {
    if branch_revision(session, branch)?.is_some() {
        return Ok(());
    }
    match session.branch_preview_at(branch, Some(expected)) {
        Ok(_) => Ok(()),
        Err(err) if err.code() == "E_BRANCH_EXISTS" => Ok(()),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn named_branch_policy(policy: &str) -> Option<&str> {
    policy.strip_prefix("named:").map(str::trim)
}

pub(crate) fn preview_branch(actor: &Actor) -> String {
    let (client, session_id) = match actor {
        Actor::ExternalAgent { client, session_id } => (client.as_str(), session_id.as_str()),
        _ => ("mcp", "default"),
    };
    format!(
        "agent/{}/{}",
        cad_runtime::sanitize_branch_component(client),
        cad_runtime::sanitize_branch_component(session_id)
    )
}

fn branch_revision(session: &DocumentSession, name: &str) -> Result<Option<u64>, GatewayError> {
    if session.active_branch() == name {
        return Ok(Some(session.revision()));
    }
    let branches = session.list_branches()?;
    Ok(branches.into_iter().find(|info| info.branch_name == name).map(|info| {
        u64::try_from(info.head_seq).unwrap_or(0)
    }))
}

fn measure_failure(
    err: cad_topo::MeasurementError,
    snapshot: &TopoSnapshot,
) -> GatewayError {
    let base = GatewayError::from(err.clone());
    let cad_topo::MeasurementError::AmbiguousReference { entity_ids, .. } = &err else {
        return base;
    };
    let matched = matching_candidates(snapshot, entity_ids);
    let hint = build_ambiguous_topo_hints(&matched, 8);
    let hint_text = serde_json::to_string(&hint).unwrap_or_default();
    let hint_value = serde_json::to_value(&hint).ok();
    GatewayError::new(
        base.code,
        format!("{} recovery_hints={hint_text}", base.message),
    )
    .with_recovery_hints(hint_value.into_iter().collect())
}

fn topo_failure(err: TopoError, snapshot: &TopoSnapshot) -> GatewayError {
    if let TopoError::AmbiguousMatch { candidates, .. } = &err {
        let matched = matching_candidates(snapshot, candidates);
        let hint = build_ambiguous_topo_hints(&matched, 8);
        let hint_text = serde_json::to_string(&hint).unwrap_or_default();
        let hint_value = serde_json::to_value(&hint).ok();
        return GatewayError::new(
            "E201_AMBIGUOUS_TOPOLOGY",
            format!("{err}. recovery_hints={hint_text}"),
        )
        .with_recovery_hints(hint_value.into_iter().collect());
    }
    err.into()
}

fn matching_candidates(snapshot: &TopoSnapshot, ids: &[TopoEntityId]) -> Vec<CandidateEntity> {
    snapshot
        .candidates
        .iter()
        .filter(|candidate| ids.iter().any(|id| id == &candidate.entity_id))
        .cloned()
        .collect()
}

fn snapshot_from(session: &DocumentSession, wires: Option<Vec<WireCandidate>>) -> TopoSnapshot {
    let Some(wires) = wires else {
        return session.topo_snapshot().clone();
    };
    let candidates = wires
        .into_iter()
        .map(|wire| CandidateEntity {
            entity_id: TopoEntityId(wire.entity_id),
            creator_node_id: wire.creator_node_id,
            local_output_slot: wire.local_output_slot,
            evolution_chain: wire.evolution_chain,
            fingerprint: wire.fingerprint,
            provenance_tags: wire.provenance_tags,
        })
        .collect();
    TopoSnapshot::new(candidates)
}

#[derive(Debug, Deserialize)]
struct WireCandidate {
    entity_id: String,
    creator_node_id: String,
    local_output_slot: String,
    #[serde(default)]
    evolution_chain: Vec<EvolutionRecord>,
    fingerprint: GeometricFingerprint,
    #[serde(default)]
    provenance_tags: Vec<String>,
}

fn untrusted_labels(graph: &CanonicalGraph, offset: usize, limit: usize) -> Vec<String> {
    graph
        .nodes
        .values()
        .skip(offset)
        .take(limit)
        .filter(|node| {
            node.kind == cad_ir::NodeKind::ImportAsset
                && matches!(
                    node.try_feature_spec(),
                    Ok(cad_api::FeatureSpec::ImportStep { .. })
                )
        })
        .map(|node| sanitize_untrusted_label(&node.name))
        .collect()
}

fn finished_solid_measure(
    session: &DocumentSession,
    kind: Option<&str>,
) -> Option<Result<Value, GatewayError>> {
    let kind = kind?;
    if !matches!(kind, "volume" | "Volume" | "bounding_box" | "BoundingBox") {
        return None;
    }
    let solids = session.solids();
    let canonical = if kind.eq_ignore_ascii_case("volume") {
        "volume"
    } else {
        "bounding_box"
    };
    Some(Ok(json!({
        "query": "measure",
        "result": {
            "kind": canonical,
            "volume_mm3": solids.total_volume_mm3,
            "bbox_min_mm": solids.bbox_min,
            "bbox_max_mm": solids.bbox_max,
            "unit": "mm",
        }
    })))
}

fn parse_distance_kind(name: &str) -> Result<MeasurementKind, GatewayError> {
    serde_json::from_value(Value::String(name.to_owned())).map_err(|_| {
        GatewayError::invalid(format!(
            "unknown measure kind `{name}`. Use volume, bounding_box, CentroidDistance, ParallelPlaneDistance, Coaxiality, or AngleDeg."
        ))
    })
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": properties,
        "required": required,
    })
}

fn tool(name: &str, description: &str, schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
    })
}
