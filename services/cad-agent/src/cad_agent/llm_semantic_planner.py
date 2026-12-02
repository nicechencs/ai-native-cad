"""LLM-backed ``SemanticPlanner``.

The model proposes a ``SemanticCommand`` batch. This module validates that
batch and, for a local edit, rejects nodes or parameters outside the slice.
A rejected completion is sent back once with the failure diagnostic. It is
never replaced by a heuristic template.
"""

from __future__ import annotations

import json
import re
from collections.abc import Mapping, Sequence
from typing import Any

from .dfm_digest_tools import extract_l3_repair_hints
from .drawing_pdf import crop_view_regions, is_pdf_bytes
from .i18n_lexicon import normalize_locale
from .llm import LLMClient
from .pdf_vector_extract import extract_pdf_vector_document
from .pdf_view_classifier import classify_pdf_views
from .multiview_drawing import (
    MULTIVIEW_PLANNER_GUIDANCE,
    MultiViewDrawingSpec,
    _extract_image_bytes,
    assess_reference_drawings,
    extract_multiview_drawing_spec,
)
from .prompt_support import SEMANTIC_FEATURE_GUIDANCE
from .semantic_agent import (
    SEMANTIC_COMMAND_NAMES,
    SemanticCommandError,
    _REQUIRED_ARGS,
    _validate_local_edit_bounds,
    validate_semantic_batch,
)
from .stdlib_digest import build_stdlib_digest
from .v2_context_adapter import MAX_PLANNER_ROI_DIGEST_BYTES, sanitize_roi_digest_summary
from .vision import CrossSectionDrawingSpec, crop_box_norm_to_px, extract_profile_drawing_spec

_FENCE_RE = re.compile(r"```(?:json)?\s*(.*?)```", re.DOTALL | re.IGNORECASE)
_GRAPH_LIMIT = 6000
_KCL_LIMIT = 1500

_TEXT_OUTPUT = (
    "Return ONLY a JSON array of SemanticCommand objects "
    '{"command": "<name>", "args": {...}}. No markdown and no prose. '
)
_TOOL_OUTPUT = (
    "Call submit_semantic_commands once with the complete command batch. "
    "If inspect_and_slice is available, you may use it first to read a node in the current slice. "
)
_SUBMIT_TOOL = {
    "name": "submit_semantic_commands",
    "description": "Submit the complete, ordered batch of SemanticCommand objects.",
    "parameters": {
        "type": "object",
        "properties": {
            "commands": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "command": {"type": "string", "enum": sorted(SEMANTIC_COMMAND_NAMES)},
                        "args": {"type": "object", "description": "Arguments from the command contract."},
                    },
                    "required": ["command", "args"],
                },
            },
        },
        "required": ["commands"],
    },
}
_INSPECT_TOOL = {
    "name": "inspect_and_slice",
    "description": "Read one node from the current edit slice without modifying the model.",
    "parameters": {
        "type": "object",
        "properties": {"node_id": {"type": "string"}},
        "required": ["node_id"],
    },
}

_SYSTEM_PROMPT = (
    "You are the semantic planner for an AI-native CAD kernel. {output}"
    f"{SEMANTIC_FEATURE_GUIDANCE}"
    "Copy fastener, counterbore, countersink, bearing, ISO 286, and material "
    "numbers from the stdlib digest verbatim. Never calculate a missing size. "
    "If the digest marks a size absent, do not guess its dimensions. "
    "When diagnostics include recovery_hints or l3_repair_hints "
    "(DfmRepairHint: min_measured_wall_mm, delta_hint, recommended_direction; "
    "FeaRepairHint: peak_stress_point_mm, recommended_direction), apply them directly: "
    "increase wall thickness by at least delta_hint, add ribs/gussets or thicken load-bearing "
    "sections near peak_stress_point_mm, clear keep_out_zones, and satisfy roi_interface_digest "
    "mating_planes and bolt_hole_patterns via insert_component and add_mate."
)

_LOCAL_RULES = (
    "Local edit rules: modify only editable_node_ids and allowed_parameters. "
    "Do not reference read_only_node_ids or any other existing node. "
    "New node ids are allowed only for features created in this batch. "
    "For editable sketch_2d nodes: update constrained dimensions via upsert_parameter when bound "
    "to an allowed parameter, or via upsert_sketch_constraints {node_id, constraints} for literal "
    "constraints; update unconstrained sketch entities (such as inner hole circle radii) via "
    "upsert_sketch_entities {node_id, entities} preserving existing ids, centers, and keys. "
    "E201_AMBIGUOUS_TOPOLOGY: follow suggested_disambiguator "
    "(normal, bbox, radius, or tag). Do not take the first candidate. "
    "GeometryBoundExceeded: set the named parameter to limit_mm when it is present. "
    "A recovery hint suggested_mm replaces that parameter value."
)

_IMAGE_PROFILE_GUIDANCE = (
    "Reference images attached: inspect symmetry and trace the perimeter with connected lines "
    "and corner arcs in create_sketch. Mark each outer profile loop with is_outer=true and "
    "each inner bore or cavity loop with is_outer=false, then extrude via extrude_sketch. "
    "Copy standard profile specs from stdlib_digest when cited."
)


class LLMPlanError(SemanticCommandError):
    """The model batch was rejected. No heuristic template was substituted."""

    def __init__(
        self,
        message: str,
        *,
        code: str = "E400_INVALID_COMMAND",
        diagnostics: Sequence[Mapping[str, Any]] | None = None,
        recovery_hints: Mapping[str, Any] | None = None,
    ) -> None:
        super().__init__(message, code=code)
        self.diagnostics = [dict(item) for item in diagnostics] if diagnostics else []
        if recovery_hints is not None:
            self.recovery_hints: dict[str, Any] = dict(recovery_hints)
        elif self.diagnostics and isinstance(self.diagnostics[-1].get("recovery_hints"), Mapping):
            self.recovery_hints = dict(self.diagnostics[-1]["recovery_hints"])
        else:
            self.recovery_hints = {}


class LLMSemanticPlanner:
    """Request a command batch with native tools or JSON text, then validate it."""

    def __init__(
        self,
        client: LLMClient,
        *,
        max_model_tries: int = 2,
        reference_images: Sequence[Any] = (),
        user_locale: str | None = None,
    ) -> None:
        complete = getattr(client, "complete", None)
        if not callable(complete):
            raise TypeError("LLMSemanticPlanner requires an LLMClient with complete()")
        if isinstance(max_model_tries, bool) or not isinstance(max_model_tries, int) or max_model_tries < 1:
            raise ValueError("max_model_tries must be an integer >= 1")
        self.client = client
        self.user_locale = normalize_locale(user_locale) if user_locale is not None else None
        self.max_model_tries = max_model_tries
        self.reference_images: tuple[Any, ...] = tuple(reference_images)
        self.last_drawing_spec: CrossSectionDrawingSpec | None = None
        self.last_multiview_spec: MultiViewDrawingSpec | None = None

    def plan_creation(
        self,
        contract: Any,
        intent: str,
        *,
        diagnostics: Sequence[Mapping[str, Any]],
        attempt: int,
        roi_digest: Mapping[str, Any] | None = None,
    ) -> list[dict[str, Any]]:
        """Plan a 0→1 batch from the contract, the stdlib digest, ROI interface digest, and prior failures."""
        notes = getattr(contract, "notes", "") if not isinstance(contract, Mapping) else contract.get("notes", "")
        summary = getattr(contract, "summary", "") if not isinstance(contract, Mapping) else contract.get("summary", "")
        drawing_prompt = intent or str(notes or summary or "")

        drawing_spec: CrossSectionDrawingSpec | None = None
        multiview_spec: MultiViewDrawingSpec | None = None
        pdf_vector_digest: dict[str, Any] | None = None
        pdf_view_layout_digest: dict[str, Any] | None = None
        multimodal_extra_blocks: list[dict[str, Any]] = []
        image_guidance_override: str | None = None

        if self.reference_images:
            sheet_analysis, drawing_kind = assess_reference_drawings(
                self.reference_images,
                prompt=drawing_prompt,
            )
            first_bytes = _extract_image_bytes(self.reference_images[0])
            first_path = (
                self.reference_images[0].get("path")
                if isinstance(self.reference_images[0], Mapping)
                else self.reference_images[0]
            )
            pdf_src: Any = None
            if first_bytes is not None and is_pdf_bytes(first_bytes):
                pdf_src = first_bytes
            elif isinstance(first_path, (str, __import__("pathlib").Path)) and str(first_path).lower().endswith(".pdf"):
                pdf_src = __import__("pathlib").Path(first_path)
            if pdf_src is not None:
                try:
                    vec_doc = extract_pdf_vector_document(
                        pdf_src,
                        view_regions=sheet_analysis.view_regions if sheet_analysis is not None else None,
                    )
                    if vec_doc is not None:
                        pdf_vector_digest = vec_doc.to_digest_dict()
                        if vec_doc.view_clusters:
                            try:
                                pdf_view_layout_digest = classify_pdf_views(vec_doc).to_digest_dict()
                            except Exception:
                                pdf_view_layout_digest = None
                except Exception:
                    pdf_vector_digest = None
                    pdf_view_layout_digest = None
            if drawing_kind in {"multiview_part_drawing", "assembly_drawing"}:
                if attempt == 0 or self.last_multiview_spec is None:
                    self.last_multiview_spec = extract_multiview_drawing_spec(
                        self.reference_images,
                        prompt=drawing_prompt,
                        llm_client=self.client,
                        sheet_analysis=sheet_analysis,
                    )
                multiview_spec = self.last_multiview_spec
                if multiview_spec.reconstructability == "under_constrained_refuse":
                    missing = "; ".join(multiview_spec.missing_constraints) or (
                        "2D drawing defers undimensioned geometry to 3D master data or omits sub-part dimensions."
                    )
                    raise LLMPlanError(
                        f"Refusing blind 3D reconstruction of under-constrained {multiview_spec.drawing_kind}: {missing}",
                        code="E422_UNDERCONSTRAINED_DRAWING",
                        recovery_hints={
                            "drawing_kind": multiview_spec.drawing_kind,
                            "reconstructability": multiview_spec.reconstructability,
                            "requires_3d_master_data": multiview_spec.requires_3d_master_data,
                            "missing_constraints": list(multiview_spec.missing_constraints),
                            "sheet_analysis": multiview_spec.sheet_analysis,
                        },
                    )
                image_guidance_override = MULTIVIEW_PLANNER_GUIDANCE
                first_bytes = _extract_image_bytes(self.reference_images[0])
                if first_bytes is not None and sheet_analysis is not None and sheet_analysis.view_regions:
                    for vid, crop_png, _cw, _ch in crop_view_regions(first_bytes, sheet_analysis, max_crops=2):
                        multimodal_extra_blocks.append(
                            {
                                "name": f"{vid}.png",
                                "mime_type": "image/png",
                                "data_base64": __import__("base64").b64encode(crop_png).decode("ascii"),
                            }
                        )
            else:
                if attempt == 0 or self.last_drawing_spec is None:
                    self.last_drawing_spec = extract_profile_drawing_spec(
                        self.reference_images,
                        prompt=drawing_prompt,
                        llm_client=self.client,
                    )
                drawing_spec = self.last_drawing_spec

        contract_payload = _contract_payload(contract)
        resolved_roi = _resolve_roi_digest_for_creation(contract_payload, roi_digest)
        digest_text = intent or ""
        body: dict[str, Any] = {
            "intent": intent or "",
            "design_contract": contract_payload,
        }
        if pdf_vector_digest is not None:
            body["pdf_vector_geometry"] = pdf_vector_digest
        if pdf_view_layout_digest is not None:
            body["pdf_view_layout"] = pdf_view_layout_digest
        if multiview_spec is not None:
            body["multiview_drawing_spec"] = multiview_spec.to_dict()
            if multiview_spec.material:
                digest_text = f"{digest_text} {multiview_spec.material}".strip()
            fp = contract_payload.get("feature_params")
            fp_dict = dict(fp) if isinstance(fp, Mapping) else {}
            if multiview_spec.mass_g is not None and "target_mass_g" not in fp_dict:
                fp_dict["target_mass_g"] = multiview_spec.mass_g
            if multiview_spec.sheet_thickness_mm is not None and "sheet_thickness_mm" not in fp_dict:
                fp_dict["sheet_thickness_mm"] = multiview_spec.sheet_thickness_mm
            if fp_dict:
                contract_payload["feature_params"] = fp_dict
        if drawing_spec is not None:
            drawing_dict = drawing_spec.to_dict()
            crop_box_px = (
                crop_box_norm_to_px(drawing_spec.crop_box_norm, self.reference_images[0])
                if drawing_spec.crop_box_norm is not None and self.reference_images
                else None
            )
            if crop_box_px is not None:
                drawing_dict["crop_box_px"] = list(crop_box_px)
            body["drawing_spec"] = drawing_dict
            fp = contract_payload.get("feature_params")
            fp_dict = dict(fp) if isinstance(fp, Mapping) else {}
            if drawing_spec.profile_code and "profile_code" not in fp_dict:
                fp_dict["profile_code"] = drawing_spec.profile_code
                digest_text = f"{digest_text} {drawing_spec.profile_code}".strip()
            if drawing_spec.width_mm is not None and "width_mm" not in fp_dict:
                fp_dict["width_mm"] = drawing_spec.width_mm
            if drawing_spec.height_mm is not None and "height_mm" not in fp_dict:
                fp_dict["height_mm"] = drawing_spec.height_mm
            if drawing_spec.linear_mass_kg_per_m is not None and "linear_mass_kg_per_m" not in fp_dict:
                fp_dict["linear_mass_kg_per_m"] = drawing_spec.linear_mass_kg_per_m
            if crop_box_px is not None:
                fp_dict.setdefault("crop_box_px", list(crop_box_px))
            if fp_dict:
                contract_payload["feature_params"] = fp_dict

        digest = build_stdlib_digest(digest_text, contract, locale=self.user_locale)
        return self._plan(
            mode="create",
            attempt=attempt,
            diagnostics=diagnostics,
            digest=digest,
            body=body,
            roi_digest=resolved_roi,
            image_guidance=image_guidance_override,
            extra_images=multimodal_extra_blocks,
        )

    def plan_local_edit(
        self,
        *,
        target: str,
        instruction: str,
        context: Mapping[str, Any],
        diagnostics: Sequence[Mapping[str, Any]],
        attempt: int,
        roi_digest: Mapping[str, Any] | None = None,
    ) -> list[dict[str, Any]]:
        """Plan a 1→N batch that may touch only the sliced edit set."""
        if not isinstance(context, Mapping):
            raise SemanticCommandError("plan_local_edit context must be a slice_context mapping")
        digest = build_stdlib_digest(_local_digest_text(target, instruction, context), locale=self.user_locale)
        resolved_roi = _resolve_roi_digest_for_edit(context, roi_digest)
        return self._plan(
            mode="local_edit",
            attempt=attempt,
            diagnostics=diagnostics,
            digest=digest,
            body=_local_prompt_body(target, instruction, context),
            check_bounds=True,
            bounds_context=context,
            roi_digest=resolved_roi,
        )

    def _plan(
        self,
        *,
        mode: str,
        attempt: int,
        diagnostics: Sequence[Mapping[str, Any]] | None,
        digest: str,
        body: Mapping[str, Any],
        check_bounds: bool = False,
        bounds_context: Mapping[str, Any] | None = None,
        roi_digest: Mapping[str, Any] | None = None,
        image_guidance: str | None = None,
        extra_images: Sequence[Mapping[str, Any]] = (),
    ) -> list[dict[str, Any]]:
        pending = _diagnostics_payload(diagnostics)
        caller_count = len(pending)
        last_error: SemanticCommandError | None = None
        for model_try in range(self.max_model_tries):
            user_prompt = _user_prompt(
                mode=mode,
                attempt=attempt,
                model_try=model_try,
                body=body,
                digest=digest,
                diagnostics=pending,
                roi_digest=roi_digest,
                user_locale=self.user_locale,
            )
            try:
                proposed = self._request_commands(
                    user_prompt,
                    image_guidance=image_guidance,
                    images=[*self.reference_images, *extra_images],
                    context=bounds_context,
                )
                commands = validate_semantic_batch(proposed)
                if check_bounds:
                    _assert_edit_bounds(commands, bounds_context or {})
            except SemanticCommandError as exc:
                last_error = exc
                pending.append(_failure_diagnostic(exc))
                continue
            return commands
        assert last_error is not None
        raise LLMPlanError(
            "LLMSemanticPlanner rejected the model output after "
            f"{self.max_model_tries} attempts: {last_error}. "
            "A heuristic template was not substituted.",
            code=getattr(last_error, "code", "E400_INVALID_COMMAND"),
            diagnostics=pending[caller_count:],
            recovery_hints=getattr(last_error, "recovery_hints", None),
        )

    def _request_commands(
        self,
        user_prompt: str,
        *,
        image_guidance: str | None,
        images: list[Any],
        context: Mapping[str, Any] | None,
    ) -> list[Any]:
        system = _SYSTEM_PROMPT
        if images:
            system = f"{system} {image_guidance or _IMAGE_PROFILE_GUIDANCE}"
        complete_with_tools = getattr(self.client, "complete_with_tools", None)
        if callable(complete_with_tools):
            graph = context.get("graph") if context is not None else None
            nodes = graph.get("nodes") if isinstance(graph, Mapping) else None
            tools = [_SUBMIT_TOOL]
            if isinstance(nodes, Mapping) and nodes:
                tools.append(_INSPECT_TOOL)
            tool_system = system.replace("{output}", _TOOL_OUTPUT, 1)
            response = complete_with_tools(
                system=tool_system, user=user_prompt, images=images or None, tools=tools,
            )
            if (
                isinstance(nodes, Mapping) and nodes
                and len(response.tool_calls) == 1
                and response.tool_calls[0].name == "inspect_and_slice"
            ):
                node_id = response.tool_calls[0].arguments.get("node_id")
                if not isinstance(node_id, str) or node_id not in nodes:
                    raise LLMPlanError("inspect_and_slice requires a node_id in the current slice")
                result = {"node_id": node_id, "node": _cap_json(nodes[node_id])}
                user_prompt += "\ninspect_and_slice result:\n" + json.dumps(result, ensure_ascii=False, default=str)
                response = complete_with_tools(
                    system=tool_system, user=user_prompt, images=images or None, tools=[_SUBMIT_TOOL]
                )
            if response.tool_calls:
                if len(response.tool_calls) != 1 or response.tool_calls[0].name != "submit_semantic_commands":
                    raise LLMPlanError("Expected a single submit_semantic_commands call")
                commands = response.tool_calls[0].arguments.get("commands")
                if not isinstance(commands, list):
                    raise LLMPlanError("submit_semantic_commands requires a commands array")
                return commands
            if response.text:
                try:
                    return _parse_command_list(response.text)
                except LLMPlanError:
                    pass

        text_system = system.replace("{output}", _TEXT_OUTPUT, 1)
        user_prompt += "\nReturn the JSON array only."
        if images:
            multimodal = getattr(self.client, "complete_multimodal", None)
            if not callable(multimodal):
                raise LLMPlanError("Configured LLM client does not support multimodal reference image input")
            raw = multimodal(text_system, user_prompt, images)
        else:
            raw = self.client.complete(text_system, user_prompt)
        if not isinstance(raw, str):
            raise LLMPlanError("LLMClient.complete must return text")
        return _parse_command_list(raw)


def semantic_command_contract() -> str:
    """List required args from the validator and summarize optional wire fields."""
    optional = {
        "upsert_parameter": "formula",
        "set_feature_input": "length_mm or vector_mm",
        "create_datum_point": "parent_frame",
        "create_datum_frame": "parent_frame",
        "create_curve_3d": "parent_frame",
        "transform_solid": "copy",
        "create_sketch": "entities, profiles, constraints, patterns",
        "upsert_sketch_entities": "replace",
        "upsert_sketch_constraints": "replace",
        "create_primitive_box": "origin_mm",
        "create_primitive_cylinder": "origin_mm, axis",
        "create_primitive_sphere": "origin_mm",
        "create_primitive_torus": "origin_mm, axis",
        "create_spur_gear": "pressure_angle, profile_shift_x, backlash, bore_diameter, keyway, hub_diameter, hub_length, origin_mm, axis",
        "create_helical_gear": "pressure_angle, profile_shift_x, backlash, bore_diameter, keyway, origin_mm, axis",
        "create_keyway_bore": "origin_mm, axis, key_direction, standard_din6885, custom_width, custom_depth",
        "create_helical_spring": "end_style, left_handed, origin_mm, axis",
        "split_body": "exactly one of plane or tool_solid, keep_positive",
        "extrude_sketch": "direction, symmetric, operation, target, depth_spec",
        "revolve_sketch": "axis_origin_mm,axis_direction,axis_frame?,axis_point?,operation,target",
        "sweep_profile": "keep_normal,twist_angle?,end_scale?",
        "loft_sections": "guides, closed, as_surface",
        "create_hole": "target_face, origin_mm, axis",
        "fillet_edges": "edges, end_radius",
        "chamfer_edges": "edges, distance2, angle",
        "shell_solid": "open_faces, inward",
        "mirror_feature": "keep_original",
        "insert_component": "translation_mm, rotation_deg, grounded, placeholder_envelope, placeholder_note",
        "add_mate": "flip",
        "reorder_feature": "before (omit or null to move to end)",
        "tag_topology": "targets",
        "add_design_assertion": "target",
        "create_sheet_metal_base_flange": "k_factor, relief",
        "add_sheet_metal_flange": (
            "edge_ref, bend_side, bend_position, inner_radius, k_factor, start_offset, end_offset, relief, holes, profile_2d"
        ),
        "add_sheet_metal_curl": "bend_side, lead_in, symmetric_u_crimp, k_factor, relief",
    }
    lines = [
        'Return [{"command": <name>, "args": {...}}, ...].',
        "Optional:+ or ?. node_id optional. Vec3=[x,y,z].",
    ]
    for name in sorted(SEMANTIC_COMMAND_NAMES):
        fields = ", ".join(_REQUIRED_ARGS[name])
        extra = f" + {optional[name]}" if name in optional else ""
        lines.append(f"{name}: {fields}{extra}")
    lines.append(
        'upsert_parameter value:{"type":"quantity","value":{"dimension":"length","value":80,"unit":"mm"}}'
        ' (or angle/deg).'
    )
    lines.extend([
        'DimInput:{"source":"param","param_id":"name"}|'
        '{"source":"literal","dimension":"length","value":80,"unit":"mm"} (or angle/deg).',
        'contract:{part_name,summary?,material?,manufacturing_method?,attributes?:{string:string}}.',
        'Edit literals: set_feature_input(length_mm|vector_mm); params: upsert_parameter.',
        'parent_frame or world for datum_point/frame/curve_3d. Frame:'
        '{mode:"origin_xy", origin_mm, x_axis, y_hint}|{mode:"pose", translation_mm?, rotation_deg?}|'
        '{mode:"three_points", origin_mm, x_point_mm, xy_point_mm}|'
        '{mode:"three_point_refs",origin:Pt3,x_point:Pt3,xy_point:Pt3}|'
        '{mode:"on_curve",curve,parameter?,up_hint?}|'
        '{mode:"origin_normal_x",origin_mm,normal,x_axis?}|{mode:"from_matrix",matrix:4x4}.',
        'Pt3(Point3Input):{source:"literal",position_mm}|{source:"datum_point",node_id}. '
        'Plane def:{mode:"from_frame",frame,plane?:"xy"|"xz"|"yz",offset?}|'
        '{mode:"offset_datum",plane,offset}|{mode:"through_three_points",origin:Pt3,x_point:Pt3,xy_point:Pt3}|'
        '{mode:"normal_to_curve",curve,parameter?,up_hint?}.',
        'Curve3D def:{kind:"spline_interpolate"|"polyline",points:[Pt3,...],closed?}|'
        '{kind:"helix",radius:DimInput,pitch:DimInput,turns,origin_mm?,left_handed?}|'
        '{kind:"parametric",z_expr,...FormulaCurve}.',
        'FormulaCurve:{t_param?:"t",t_min,t_max,x_expr,y_expr,closed?,chord_tolerance_mm?,max_samples?}. '
        'Bounds and coordinate expressions are strings.',
        'transform:{mode:"translate_rotate",translation_mm?,rotation_deg?}|'
        '{mode:"rotate_axis", axis_origin_mm?, axis_direction, angle:DimInput}|'
        '{mode:"frame_to_frame", from_frame?, to_frame}|{mode:"matrix",matrix:4x4}.',
        'plane/neutral_plane:{kind:"datum",plane:"xy"|"xz"|"yz",offset?}|{kind:"face_ref",face,offset?}|'
        '{kind:"frame_ref", frame, offset?}|{kind:"plane_ref",plane,offset?}|'
        '{kind:"custom",origin_mm,normal,x_axis?}. '
        'offset:{"binding":"literal","dimension":"length","value":5,"unit":"mm"}|'
        '{"binding":"param","param_id":"name"}. Draft faces=selectors; mirror keep_original=true.',
        'Sketch(id,kind,[x,y]):line(start_mm,end_mm),arc(center_mm,start_mm,end_mm,ccw?),'
        'circle(center_mm,radius_mm),rectangle(origin_mm,width_mm,height_mm),'
        'ellipse(center_mm,rx_mm,ry_mm,rotation_deg?,start_angle_deg?,end_angle_deg?,segments?),'
        'parametric_curve(...FormulaCurve). Ellipse arcs require both start and end angles. '
        'Profiles:[{"id":"outer","entity_ids":["rect"],"is_outer":true},'
        '{"id":"hole","entity_ids":["circle"],"is_outer":false}]. '
        'Constraint:{"kind":"diameter","name":"hole_d","entity":"circle",'
        '"value":{"binding":"param","param_id":"bore_d"}}.',
        'sketch_pattern in patterns:[{kind:"polar",id,source_entity_ids,center_mm,count,total_angle,include_end?,join_into_closed_loop?}|'
        '{kind:"linear",id,source_entity_ids,direction,count,spacing,second_direction?:{direction,count,spacing}}]. '
        'Sketch total_angle and spacing use binding:literal|param like offset.',
        'Extrude/revolve op:new_body|join|cut|intersect(target). Extrude depth_spec:'
        '{mode:"blind",distance:DimInput}|{mode:"through_all"}|{mode:"up_to_next"}|{mode:"up_to_face",face:selector}. '
        'Supply target for through_all and up_to_next. Keep distance as a length DimInput.',
        'Boolean op:union|subtract|intersect. DimInput for lengths/angles, including fillet end_radius. '
        'Gear teeth use the count format below. Keyway depth uses the hole depth format.',
        'sweep_profile path: {"path":"sketch","node_id":"path_sketch"} or {path:"polyline", points_mm:[...]}'
        ' or {"path":"curve_3d","node_id":"curve"}. Loft guides=sketch|curve_3d.',
        'Hole def:{hole:"standard",standard:"iso4762_counterbore"|"iso10642_countersink"|'
        '"metric_tap_drill"|"metric_clearance",designation,depth,clearance_class?,thread_depth?}|'
        '{hole:"generic",diameter:DimInput,depth,profile}. '
        'depth:{"kind":"through_all"}|{kind:"blind",depth:DimInput}. '
        'profile:{kind:"simple"}|{kind:"counterbore",bore_diameter,bore_depth}|'
        '{kind:"countersink",sink_diameter,sink_angle}.',
        'Pattern def:{pattern:"linear",direction,count,spacing:DimInput,frame?,'
        'second_direction?:{direction, count, spacing}}|'
        '{pattern:"polar", axis_origin_mm?, axis_direction?, count, total_angle:DimInput, radius?, start_angle?},polar:frame?,axis_point?. '
        'count:{"source":"literal","value":4}|{"source":"param","param_id":"name"}. '
        'Polar radius and start_angle use DimInput (length and angle).',
        'direct_face_edit:{op:"offset", distance:DimInput} | {op:"move", delta_mm} | {op:"delete_and_heal"}.',
        'Assertion kind:{rule:"volume_bounds", min_mm3?, max_mm3?}|'
        '{rule:"min_wall_thickness", min:DimInput} | {rule:"boolean_condition", condition:node_id}|'
        '{rule:"custom", expression, params?:{string:string}}.',
        'Component:{kind:"local_node",node_id}|{kind:"external_ref",ref_id}. '
        'placeholder_envelope=bool,placeholder_note=str.',
        'Mate left/right=IDs,left_ref/right_ref=selectors. '
        'mate_kind:{kind:"coincident"|"concentric"|"parallel"|"perpendicular"}|'
        '{kind:"distance"|"angle", value:DimInput} | {kind:"gear", ratio:number}.',
        'Sheet-metal:offsets/lead_in=DimInput,k_factor=num,bend_side=up|down,'
        'bend_position=bend_outside|material_inside|material_outside,'
        'relief:{kind:"rectangular"|"obround"|"none",width_mm?,depth_mm?},edge_ref=sel,'
        'profile_2d=[[u,v]],holes:[{u_along_edge_mm,v_from_bend_mm,diameter_mm,slot_length_mm?,slot_axis_along_edge?}].',
    ])
    return "\n".join(lines)


def _user_prompt(
    *,
    mode: str,
    attempt: int,
    model_try: int,
    body: Mapping[str, Any],
    digest: str,
    diagnostics: Sequence[Mapping[str, Any]],
    roi_digest: Mapping[str, Any] | None = None,
    user_locale: str | None = None,
) -> str:
    sections = [
        f"mode: {mode}",
        f"attempt: {attempt}",
        f"model_try: {model_try}",
        "request:",
        json.dumps(body, ensure_ascii=False, default=str),
        "stdlib_digest:",
        digest,
        "semantic_command_contract:",
        semantic_command_contract(),
    ]
    if roi_digest:
        sections.extend(
            [
                "roi_interface_digest:",
                json.dumps(roi_digest, ensure_ascii=False, separators=(",", ":"), default=str),
            ]
        )
    l3_summary = _structured_l3_repair_payload(diagnostics)
    if l3_summary:
        sections.extend(
            [
                "l3_repair_hints:",
                json.dumps(l3_summary, ensure_ascii=False, separators=(",", ":"), default=str),
            ]
        )
    sections.extend(
        [
            "diagnostics:",
            json.dumps(list(diagnostics), ensure_ascii=False, default=str),
        ]
    )
    if mode == "local_edit":
        sections.append(_LOCAL_RULES)
    if user_locale is not None:
        sections.append(
            f"user_locale: {user_locale}. Use this locale only for user-facing summaries, "
            "explanations, and notes in existing free-text fields (such as contract.summary). "
            "Keep semantic commands, parameter names, units, and IDs in canonical English."
        )
    return "\n".join(sections)


def _structured_l3_repair_payload(diagnostics: Sequence[Mapping[str, Any]]) -> dict[str, Any] | None:
    if not diagnostics:
        return None
    extracted = extract_l3_repair_hints(list(diagnostics))
    dfm_hints = [item.to_dict() for item in extracted["dfm_hints"]]
    fea_hints = [item.to_dict() for item in extracted["fea_hints"]]
    if not dfm_hints and not fea_hints and extracted["min_measured_wall_mm"] is None and extracted["peak_stress_point_mm"] is None:
        return None
    payload: dict[str, Any] = {}
    if extracted["min_measured_wall_mm"] is not None:
        payload["min_measured_wall_mm"] = extracted["min_measured_wall_mm"]
    if extracted["peak_stress_point_mm"] is not None:
        payload["peak_stress_point_mm"] = list(extracted["peak_stress_point_mm"])
    if extracted["recommended_directions"]:
        payload["recommended_directions"] = extracted["recommended_directions"]
    if extracted["delta_hints"]:
        payload["delta_hints"] = extracted["delta_hints"]
    if dfm_hints:
        payload["dfm_repair_hints"] = dfm_hints
    if fea_hints:
        payload["fea_repair_hints"] = fea_hints
    if extracted["prompt_summary"]:
        payload["summary"] = extracted["prompt_summary"]
    return payload


def _resolve_roi_digest_for_creation(
    contract_body: Mapping[str, Any],
    explicit_roi: Mapping[str, Any] | None,
) -> dict[str, Any] | None:
    if isinstance(explicit_roi, Mapping):
        return sanitize_roi_digest_summary(explicit_roi, max_bytes=MAX_PLANNER_ROI_DIGEST_BYTES)
    attrs = contract_body.get("attributes")
    if isinstance(attrs, Mapping) and isinstance(attrs.get("roi_digest_summary"), Mapping):
        return sanitize_roi_digest_summary(attrs["roi_digest_summary"], max_bytes=MAX_PLANNER_ROI_DIGEST_BYTES)
    ext = contract_body.get("external_context")
    interfaces = contract_body.get("interfaces")
    zones = contract_body.get("keep_out_zones")
    if isinstance(ext, Mapping) or isinstance(interfaces, list) or isinstance(zones, list):
        synthetic: dict[str, Any] = {
            "schema_version": "1.0",
            "roi_min_mm": (ext.get("bbox_mm", {}).get("min") if isinstance(ext, Mapping) and isinstance(ext.get("bbox_mm"), Mapping) else None) or [0.0, 0.0, 0.0],
            "roi_max_mm": (ext.get("bbox_mm", {}).get("max") if isinstance(ext, Mapping) and isinstance(ext.get("bbox_mm"), Mapping) else None) or [0.0, 0.0, 0.0],
            "components": [],
            "mating_planes": ext.get("datum_planes") if isinstance(ext, Mapping) and isinstance(ext.get("datum_planes"), list) else [],
            "bolt_hole_patterns": ext.get("hole_groups") if isinstance(ext, Mapping) and isinstance(ext.get("hole_groups"), list) else [],
            "keep_out_zones": zones if isinstance(zones, list) else [],
        }
        if synthetic["mating_planes"] or synthetic["bolt_hole_patterns"] or synthetic["keep_out_zones"]:
            return sanitize_roi_digest_summary(synthetic, max_bytes=MAX_PLANNER_ROI_DIGEST_BYTES)
    return None


def _resolve_roi_digest_for_edit(
    context: Mapping[str, Any],
    explicit_roi: Mapping[str, Any] | None,
) -> dict[str, Any] | None:
    if isinstance(explicit_roi, Mapping):
        return sanitize_roi_digest_summary(explicit_roi, max_bytes=MAX_PLANNER_ROI_DIGEST_BYTES)
    for key in ("roi_digest_summary", "roi_digest"):
        raw = context.get(key)
        if isinstance(raw, Mapping):
            return sanitize_roi_digest_summary(raw, max_bytes=MAX_PLANNER_ROI_DIGEST_BYTES)
    explanation = context.get("explanation")
    if isinstance(explanation, Mapping):
        for key in ("roi_digest_summary", "roi_digest"):
            raw = explanation.get(key)
            if isinstance(raw, Mapping):
                return sanitize_roi_digest_summary(raw, max_bytes=MAX_PLANNER_ROI_DIGEST_BYTES)
    return None


def _local_prompt_body(target: str, instruction: str, context: Mapping[str, Any]) -> dict[str, Any]:
    editable = _string_set(context.get("editable_node_ids"))
    known = _known_node_ids(context)
    graph = context.get("graph") if isinstance(context.get("graph"), Mapping) else {}
    nodes = graph.get("nodes") if isinstance(graph, Mapping) and isinstance(graph.get("nodes"), Mapping) else {}
    return {
        "target": str(target or ""),
        "instruction": str(instruction or ""),
        "editable_node_ids": sorted(editable),
        "allowed_parameters": sorted(_string_set(context.get("allowed_parameters"))),
        "read_only_node_ids": sorted(known - editable),
        "neighborhood_node_ids": sorted(_string_set(context.get("neighborhood_node_ids"))),
        "feature_outline": list(context.get("feature_outline") or []),
        "parameters": list(context.get("parameters") or []),
        "explanation": context.get("explanation"),
        "kcl_view": str(context.get("kcl_view") or "")[:_KCL_LIMIT],
        "graph_nodes": _cap_json(dict(nodes)),
    }


def _local_digest_text(target: str, instruction: str, context: Mapping[str, Any]) -> str:
    parts = [str(target or ""), str(instruction or "")]
    for entry in context.get("feature_outline") or []:
        if isinstance(entry, Mapping):
            parts.append(str(entry.get("name") or ""))
            parts.append(str(entry.get("feature") or ""))
    explanation = context.get("explanation")
    if isinstance(explanation, str):
        parts.append(explanation)
    elif isinstance(explanation, Mapping):
        for key in ("summary", "text", "message"):
            value = explanation.get(key)
            if isinstance(value, str):
                parts.append(value)
    return "\n".join(part for part in parts if part)


def _contract_payload(contract: Any) -> dict[str, Any]:
    to_dict = getattr(contract, "to_dict", None)
    if callable(to_dict):
        payload = to_dict()
        if isinstance(payload, Mapping):
            return dict(payload)
    if isinstance(contract, Mapping):
        return dict(contract)
    raise SemanticCommandError("plan_creation requires a DesignContract")


def _parse_command_list(raw_text: str) -> list[Any]:
    text = raw_text.strip()
    if not text:
        raise LLMPlanError("LLM returned an empty semantic plan")
    fence = _FENCE_RE.search(text)
    if fence:
        text = fence.group(1).strip()
    try:
        parsed = json.loads(text)
    except json.JSONDecodeError as exc:
        raise LLMPlanError(
            f"LLM semantic plan is not valid JSON ({exc.msg} at line {exc.lineno})"
        ) from exc
    if isinstance(parsed, Mapping) and isinstance(parsed.get("commands"), list):
        parsed = parsed["commands"]
    elif isinstance(parsed, Mapping) and isinstance(parsed.get("command"), str):
        parsed = [dict(parsed)]
    if isinstance(parsed, list):
        return parsed
    raise LLMPlanError("LLM semantic plan must be a JSON array of SemanticCommand objects")


def _assert_edit_bounds(commands: Sequence[Mapping[str, Any]], context: Mapping[str, Any]) -> None:
    editable = _string_set(context.get("editable_node_ids"))
    allowed_parameters = _string_set(context.get("allowed_parameters"))
    known_nodes = _known_node_ids(context)
    try:
        _validate_local_edit_bounds(
            commands,
            allowed_node_ids=editable,
            allowed_parameters=allowed_parameters,
            known_node_ids=known_nodes,
        )
    except SemanticCommandError as exc:
        raise LLMPlanError(
            str(exc),
            code=exc.code,
            recovery_hints=exc.recovery_hints,
        ) from exc


def _known_node_ids(context: Mapping[str, Any]) -> set[str]:
    found = _string_set(context.get("neighborhood_node_ids"))
    found.update(_string_set(context.get("editable_node_ids")))
    found.update(_string_set(context.get("read_only_node_ids")))
    focus = context.get("focus_node")
    if isinstance(focus, str) and focus.strip():
        found.add(focus.strip())
    graph = context.get("graph")
    if isinstance(graph, Mapping) and isinstance(graph.get("nodes"), Mapping):
        found.update(str(node_id) for node_id in graph["nodes"] if str(node_id).strip())
    for source in (context, context.get("summary") if isinstance(context.get("summary"), Mapping) else {}):
        if not isinstance(source, Mapping):
            continue
        outline = source.get("feature_outline")
        if isinstance(outline, list):
            for entry in outline:
                if isinstance(entry, Mapping) and entry.get("node_id"):
                    found.add(str(entry["node_id"]))
        inner = source.get("summary")
        if isinstance(inner, Mapping) and isinstance(inner.get("feature_outline"), list):
            for entry in inner["feature_outline"]:
                if isinstance(entry, Mapping) and entry.get("node_id"):
                    found.add(str(entry["node_id"]))
    return found


def _failure_diagnostic(exc: SemanticCommandError) -> dict[str, Any]:
    hints = getattr(exc, "recovery_hints", None)
    if not isinstance(hints, Mapping) or not hints:
        hints = {
            "repair": (
                "Return only a JSON array of {command, args} objects that satisfy "
                "the SemanticCommand schema."
            )
        }
    return {
        "code": getattr(exc, "code", "E400_INVALID_COMMAND"),
        "message": str(exc),
        "recovery_hints": dict(hints),
    }


def _diagnostics_payload(diagnostics: Sequence[Mapping[str, Any]] | None) -> list[dict[str, Any]]:
    if not diagnostics:
        return []
    payload: list[dict[str, Any]] = []
    for item in diagnostics:
        if isinstance(item, Mapping):
            payload.append(json.loads(json.dumps(dict(item), default=str)))
        else:
            payload.append({"message": str(item)})
    return payload


def _string_set(value: Any) -> set[str]:
    if not isinstance(value, (list, tuple, set)):
        return set()
    return {str(item) for item in value if str(item).strip()}


def _cap_json(value: Any) -> Any:
    text = json.dumps(value, ensure_ascii=False, default=str)
    if len(text) <= _GRAPH_LIMIT:
        return value
    return {"truncated": True, "preview": text[:_GRAPH_LIMIT]}
