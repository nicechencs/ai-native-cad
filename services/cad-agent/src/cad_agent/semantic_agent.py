"""Engineering Agent 2.0: 0→1 creation and 1→N point-and-prompt edits.

The model plans ``SemanticCommand`` batches. ``cad-cli`` evaluates them.
A layer that did not run stays ``UNKNOWN``. ``UNKNOWN`` is never reported as ``PASS``.
"""

from __future__ import annotations

import base64
import importlib
import inspect
import json
import math
import re
import sys
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any, Protocol

from .context_slicer import slice_canonical_graph_dict
from .contracts import (
    VERIFICATION_LAYERS,
    BBox3D,
    DesignContract,
    KernelIdentity,
    TriVerdict,
    VerificationCheck,
    VerificationLayer,
    VerificationReport,
    aggregate_tri_verdicts,
    canonical_manufacturing_method,
)
from .dfm_digest_tools import extract_l3_repair_hints
from .multiview_drawing import (
    MultiViewDrawingSpec,
    assess_reference_drawings,
    extract_multiview_drawing_spec,
)
from .runtime_client import (
    ApplyOutcome,
    DaemonBackedCliTransport,
    RuntimeToolClient,
    RuntimeToolError,
    SubprocessCliTransport,
)
from .spec_parser import extract_drawing_spec_hints, parse_parametric_edit_intent
from .stdlib_digest import load_material_records
from .v2_context_adapter import (
    MAX_PLANNER_ROI_DIGEST_BYTES,
    ContextAssetRecord,
    ExternalInterferenceVerdict,
    sanitize_roi_digest_summary,
)
from .vision import (
    CrossSectionDrawingSpec,
    VisualReviewResult,
    attach_visual_assist,
    crop_box_norm_to_px,
    extract_profile_drawing_spec,
)

SEMANTIC_COMMAND_NAMES: frozenset[str] = frozenset(
    {
        "upsert_parameter",
        "set_feature_input",
        "remove_parameter",
        "set_design_contract",
        "create_sketch",
        "upsert_sketch_entities",
        "upsert_sketch_constraints",
        "create_primitive_box",
        "create_primitive_cylinder",
        "create_primitive_sphere",
        "create_primitive_torus",
        "create_spur_gear",
        "create_helical_gear",
        "create_keyway_bore",
        "create_helical_spring",
        "split_body",
        "create_datum_point",
        "create_datum_frame",
        "create_datum_plane",
        "create_curve_3d",
        "transform_solid",
        "extrude_sketch",
        "revolve_sketch",
        "sweep_profile",
        "loft_sections",
        "create_hole",
        "fillet_edges",
        "chamfer_edges",
        "shell_solid",
        "draft_faces",
        "pattern_feature",
        "mirror_feature",
        "boolean_solids",
        "direct_face_edit",
        "insert_component",
        "add_mate",
        "rename_node",
        "set_node_suppressed",
        "delete_node",
        "reorder_feature",
        "tag_topology",
        "add_design_assertion",
        "create_sheet_metal_base_flange",
        "add_sheet_metal_flange",
        "add_sheet_metal_curl",
    }
)

_REQUIRED_ARGS: dict[str, tuple[str, ...]] = {
    "upsert_parameter": ("name", "ir_type", "value"),
    "set_feature_input": ("node_id", "input"),
    "remove_parameter": ("name",),
    "set_design_contract": ("contract",),
    "create_sketch": ("name", "plane"),
    "upsert_sketch_entities": ("node_id", "entities"),
    "upsert_sketch_constraints": ("node_id", "constraints"),
    "create_primitive_box": ("name", "width", "depth", "height"),
    "create_primitive_cylinder": ("name", "radius", "height"),
    "create_primitive_sphere": ("name", "radius"),
    "create_primitive_torus": ("name", "major_radius", "minor_radius"),
    "create_spur_gear": ("name", "module", "teeth", "face_width"),
    "create_helical_gear": ("name", "module", "teeth", "face_width", "helix_angle"),
    "create_keyway_bore": ("name", "solid", "shaft_diameter", "depth"),
    "create_helical_spring": ("name", "wire_diameter", "mean_diameter", "active_coils", "free_length"),
    "split_body": ("name", "solid"),
    "create_datum_point": ("name", "position_mm"),
    "create_datum_frame": ("name", "definition"),
    "create_datum_plane": ("name", "definition"),
    "create_curve_3d": ("name", "definition"),
    "transform_solid": ("name", "solid", "transform"),
    "extrude_sketch": ("name", "sketch", "distance"),
    "revolve_sketch": ("name", "sketch", "angle"),
    "sweep_profile": ("name", "profile", "path"),
    "loft_sections": ("name", "sections"),
    "create_hole": ("name", "solid", "definition"),
    "fillet_edges": ("name", "solid", "radius"),
    "chamfer_edges": ("name", "solid", "distance"),
    "shell_solid": ("name", "solid", "thickness"),
    "draft_faces": ("name", "solid", "faces", "pull_direction", "neutral_plane", "angle"),
    "pattern_feature": ("name", "solid", "definition"),
    "mirror_feature": ("name", "solid", "plane"),
    "boolean_solids": ("name", "op", "target", "tools"),
    "direct_face_edit": ("name", "solid", "face", "edit"),
    "insert_component": ("name", "source"),
    "add_mate": ("name", "left", "right", "left_ref", "right_ref", "mate_kind"),
    "rename_node": ("node_id", "name"),
    "set_node_suppressed": ("node_id", "suppressed"),
    "delete_node": ("node_id",),
    "reorder_feature": ("node_id",),
    "tag_topology": ("name", "solid", "tag"),
    "add_design_assertion": ("name", "assertion_id", "kind"),
    "create_sheet_metal_base_flange": ("name", "sketch", "thickness", "default_bend_radius"),
    "add_sheet_metal_flange": (
        "name",
        "solid",
        "bend_line_start_mm",
        "bend_line_end_mm",
        "sheet_normal",
        "outward_dir",
        "angle",
        "flange_length",
    ),
    "add_sheet_metal_curl": (
        "name",
        "solid",
        "edge_start_mm",
        "edge_end_mm",
        "sheet_normal",
        "outward_dir",
        "inner_radius",
        "sweep_angle",
    ),
}

_NODE_KEYS = {
    "node_id", "sketch", "solid", "profile", "target", "left", "right", "before", "condition",
    "parent_frame", "from_frame", "to_frame", "curve", "axis_frame", "axis_point", "frame", "tool_solid",
}
_NODE_LIST_KEYS = {"sections", "guides", "tools"}
_TOPO_REF_KEYS = {"face", "target_face", "left_ref", "right_ref", "edge_ref"}
_TOPO_REF_LIST_KEYS = {"edges", "open_faces", "faces", "targets"}
_TOPO_KINDS = {"face", "edge", "vertex", "solid", "body"}
_FORBIDDEN_LOCAL_COMMANDS: frozenset[str] = frozenset({"set_design_contract"})
_CREATING_COMMANDS: frozenset[str] = frozenset(
    {
        "create_sketch",
        "create_primitive_box",
        "create_primitive_cylinder",
        "create_primitive_sphere",
        "create_primitive_torus",
        "create_spur_gear",
        "create_helical_gear",
        "create_keyway_bore",
        "create_helical_spring",
        "split_body",
        "create_datum_point",
        "create_datum_frame",
        "create_datum_plane",
        "create_curve_3d",
        "transform_solid",
        "extrude_sketch",
        "revolve_sketch",
        "sweep_profile",
        "loft_sections",
        "create_hole",
        "fillet_edges",
        "chamfer_edges",
        "shell_solid",
        "draft_faces",
        "pattern_feature",
        "mirror_feature",
        "boolean_solids",
        "direct_face_edit",
        "insert_component",
        "add_mate",
        "tag_topology",
        "add_design_assertion",
        "create_sheet_metal_base_flange",
        "add_sheet_metal_flange",
        "add_sheet_metal_curl",
    }
)
_HOLE_FEATURES = {"hole", "std_fastener_hole"}
_BODY_FEATURES = {
    "primitive_box",
    "primitive_cylinder",
    "primitive_sphere",
    "primitive_torus",
    "spur_gear",
    "helical_gear",
    "helical_spring",
    "keyway_bore",
    "split_body",
    "extrude",
    "revolve",
    "sweep",
    "loft",
    "boolean",
    "shell",
    "transform",
    "mirror",
    "pattern_linear",
    "pattern_polar",
    "fillet",
    "chamfer",
    "draft",
    "direct_face_edit",
    "sheet_metal_base_flange",
    "sheet_metal_edge_flange",
    "sheet_metal_curl",
}
_SOLVER_KEYS = ("fea_solver", "solver", "solver_id")
_ABSENT_SOLVER = {"", "UNKNOWN", "NONE", "UNMOUNTED", "MISSING"}
_THICKEN_RE = re.compile(
    r"(?:加厚|thicken|thickness)[^\d]{0,40}(\d+(?:\.\d+)?)\s*mm",
    re.IGNORECASE,
)
_HOLE_CHANGE_RE = re.compile(
    r"M\s*(\d+(?:\.\d+)?)(?:[^\nM]{0,48})M\s*(\d+(?:\.\d+)?)\s*"
    r"(countersink|counterbore|沉头|锪平|csink|cbore)",
    re.IGNORECASE,
)
_HOLE_INTENT_RE = re.compile(r"孔|hole|bore|countersink|counterbore|沉头|锪平", re.IGNORECASE)
_EXTRUDE_LEN_EDIT_RE = re.compile(
    r"(?:拉伸长度|拉伸距离|长度|extrude(?:\s+distance|\s+length)?|distance|length)"
    r"[^\d]{0,32}(\d+(?:\.\d+)?)\s*mm",
    re.IGNORECASE,
)


def _ensure_aicad_sdk_on_path() -> None:
    """Add workspace `packages/python-sdk/src` to `sys.path` if not already importable."""
    sdk_src = Path(__file__).resolve().parents[4] / "packages" / "python-sdk" / "src"
    if sdk_src.is_dir() and str(sdk_src) not in sys.path:
        sys.path.insert(0, str(sdk_src))


def _load_aicad_profile_modules() -> tuple[Any, Any]:
    """Import `aicad.profiles` and `aicad.catalog_import` with workspace fallback."""
    try:
        return importlib.import_module("aicad.profiles"), importlib.import_module("aicad.catalog_import")
    except ModuleNotFoundError:
        _ensure_aicad_sdk_on_path()
        return importlib.import_module("aicad.profiles"), importlib.import_module("aicad.catalog_import")


def _load_aicad_semantic_normalizer() -> Callable[[Mapping[str, Any]], dict[str, Any]]:
    try:
        from aicad.semantic import normalize_semantic_command
    except ModuleNotFoundError as exc:
        if exc.name != "aicad":
            raise
        _ensure_aicad_sdk_on_path()
        from aicad.semantic import normalize_semantic_command
    return normalize_semantic_command


def _lookup_material_density_g_cm3(material: Any) -> float | None:
    """Resolve material density (g/cm^3) from `schemas/materials.json`."""
    if isinstance(material, Mapping):
        direct = material.get("density_g_cm3")
        if _is_number(direct) and float(direct) > 0.0:
            return float(direct)
        mat_name = str(material.get("id") or material.get("name") or "").strip()
    else:
        mat_name = str(material or "").strip()
    if not mat_name:
        return None
    try:
        records = load_material_records()
    except Exception:
        return None
    target_lower = mat_name.lower()
    target_compact = re.sub(r"[^a-z0-9]+", "", target_lower)
    for row in records:
        candidates = [str(row.get("id") or ""), *(str(a) for a in (row.get("aliases") or []))]
        for cand in candidates:
            cand_lower = cand.strip().lower()
            if not cand_lower:
                continue
            cand_compact = re.sub(r"[^a-z0-9]+", "", cand_lower)
            if cand_lower == target_lower or (target_compact and cand_compact == target_compact):
                density = row.get("density_g_cm3")
                if _is_number(density) and float(density) > 0.0:
                    return float(density)
    return None


class SemanticCommandError(ValueError):
    """A planned batch is not a valid local ``SemanticCommand`` list."""

    def __init__(
        self,
        message: str,
        *,
        code: str = "E400_INVALID_COMMAND",
        recovery_hints: Mapping[str, Any] | None = None,
    ) -> None:
        super().__init__(message)
        self.code = code
        self.recovery_hints: dict[str, Any] = dict(recovery_hints) if recovery_hints else {}


class SemanticPlanner(Protocol):
    """Turns a contract or a local edit into one ``SemanticCommand`` batch."""

    def plan_creation(
        self,
        contract: DesignContract,
        intent: str,
        *,
        diagnostics: Sequence[Mapping[str, Any]],
        attempt: int,
    ) -> list[dict[str, Any]]:
        """Return the next 0→1 batch. ``attempt`` is 0 on the first try."""

    def plan_local_edit(
        self,
        *,
        target: str,
        instruction: str,
        context: Mapping[str, Any],
        diagnostics: Sequence[Mapping[str, Any]],
        attempt: int,
    ) -> list[dict[str, Any]]:
        """Return a batch that touches only the local edit set."""


@dataclass(slots=True)
class CreationResult:
    """Mode A result. ``passed`` is true only when every layer is ``PASS``."""

    commands: list[dict[str, Any]]
    branch: str
    revision: int | None
    report: VerificationReport | None
    attempts: int
    repairs: int
    overall_status: TriVerdict
    diagnostics: list[dict[str, Any]] = field(default_factory=list)
    error_code: str | None = None
    error_message: str | None = None
    visual_review: dict[str, Any] | None = None
    interference_status: str | None = None
    untrusted_asset_labels: list[dict[str, str]] = field(default_factory=list)

    @property
    def passed(self) -> bool:
        return (
            self.error_code is None
            and self.report is not None
            and self.report.passed
            and self.overall_status == "PASS"
        )

    def to_dict(self) -> dict[str, Any]:
        payload = {
            "mode": "create",
            "passed": self.passed,
            "overall_status": self.overall_status,
            "branch": self.branch,
            "revision": self.revision,
            "attempts": self.attempts,
            "repairs": self.repairs,
            "commands": self.commands,
            "diagnostics": self.diagnostics,
            "error_code": self.error_code,
            "error_message": self.error_message,
            "verification": None if self.report is None else self.report.to_dict(),
        }
        return _with_assist_fields(
            payload,
            visual_review=self.visual_review,
            interference_status=self.interference_status,
            untrusted_asset_labels=self.untrusted_asset_labels,
        )


@dataclass(slots=True)
class ChangePreviewPayload:
    """Mode B review packet. The caller confirms before anything lands on ``main``."""

    plan_summary: str
    diff: dict[str, Any]
    verdict: TriVerdict
    report: VerificationReport | None
    branch: str
    revision: int | None
    expected_revision: int | None
    commands: list[dict[str, Any]]
    untouched_preserved: bool
    preserved_node_ids: list[str] = field(default_factory=list)
    drifted_node_ids: list[str] = field(default_factory=list)
    approval_required: bool = True
    repairs: int = 0
    error_code: str | None = None
    error_message: str | None = None
    visual_review: dict[str, Any] | None = None
    interference_status: str | None = None
    untrusted_asset_labels: list[dict[str, str]] = field(default_factory=list)

    @property
    def passed(self) -> bool:
        return (
            self.error_code is None
            and self.untouched_preserved
            and self.report is not None
            and self.report.passed
            and self.verdict == "PASS"
        )

    def to_dict(self) -> dict[str, Any]:
        payload = {
            "mode": "local_edit",
            "plan_summary": self.plan_summary,
            "diff": self.diff,
            "verdict": self.verdict,
            "passed": self.passed,
            "approval_required": self.approval_required,
            "branch": self.branch,
            "revision": self.revision,
            "expected_revision": self.expected_revision,
            "commands": self.commands,
            "untouched_preserved": self.untouched_preserved,
            "preserved_node_ids": list(self.preserved_node_ids),
            "drifted_node_ids": list(self.drifted_node_ids),
            "repairs": self.repairs,
            "error_code": self.error_code,
            "error_message": self.error_message,
            "verification": None if self.report is None else self.report.to_dict(),
        }
        return _with_assist_fields(
            payload,
            visual_review=self.visual_review,
            interference_status=self.interference_status,
            untrusted_asset_labels=self.untrusted_asset_labels,
        )


def length_mm_value(millimeters: float) -> dict[str, Any]:
    """``IrValue::Quantity`` JSON for a millimetre length."""
    return {
        "type": "quantity",
        "value": {"dimension": "length", "value": float(millimeters), "unit": "mm"},
    }


def dim_param(name: str) -> dict[str, Any]:
    """``DimInput::Param`` JSON."""
    return {"source": "param", "param_id": name}


def _is_finite_number(value: Any) -> bool:
    return _is_number(value) and abs(value) <= sys.float_info.max


def _is_coordinate_vector(value: Any, size: int) -> bool:
    return (
        isinstance(value, Sequence)
        and not isinstance(value, (str, bytes))
        and len(value) == size
        and all(_is_finite_number(coord) for coord in value)
    )


_SKETCH_POINT_FIELDS = {
    "point": ("position_mm",),
    "line": ("start_mm", "end_mm"),
    "arc": ("center_mm", "start_mm", "end_mm"),
    "circle": ("center_mm",),
    "rectangle": ("origin_mm",),
    "spline_blob": (),
    "ellipse": ("center_mm",),
    "spline": (),
    "parametric_curve": (),
}
_SKETCH_POSITIVE_FIELDS = {
    "circle": ("radius_mm",),
    "rectangle": ("width_mm", "height_mm"),
    "ellipse": ("rx_mm", "ry_mm"),
}
_SKETCH_FLAG_FIELDS = {
    "point": ("fixed",),
    "arc": ("ccw",),
    "rectangle": ("centered",),
    "spline_blob": ("closed",),
    "spline": ("closed",),
}
_SKETCH_SEGMENT_FIELDS = {"ellipse": "segments", "spline": "segments_per_span"}


def _validate_sketch_entities(entities: Any, cmd_index: int) -> set[str]:
    prefix = f"commands[{cmd_index}].args.entities"
    if not isinstance(entities, list):
        raise SemanticCommandError(f"{prefix} must be a list")
    defined_ids: set[str] = set()
    for ent_idx, entity in enumerate(entities):
        path = f"{prefix}[{ent_idx}]"
        if not isinstance(entity, Mapping):
            raise SemanticCommandError(f"{path} must be an object")
        ent_id = entity.get("id")
        if not isinstance(ent_id, str) or not ent_id.strip():
            raise SemanticCommandError(f"{path}.id must be a non-empty string")
        if ent_id in defined_ids:
            raise SemanticCommandError(f"{prefix} has duplicate id {ent_id!r}")
        kind = entity.get("kind")
        if not isinstance(kind, str) or kind not in _SKETCH_POINT_FIELDS:
            raise SemanticCommandError(f"{path}.kind has unsupported sketch entity kind {kind!r}")
        for field in _SKETCH_POINT_FIELDS[kind]:
            if not _is_coordinate_vector(entity.get(field), 2):
                raise SemanticCommandError(f"{path}.{field} must contain two finite coordinates")
        for field in _SKETCH_POSITIVE_FIELDS.get(kind, ()):
            value = entity.get(field)
            if not _is_finite_number(value) or value <= 0:
                raise SemanticCommandError(f"{path}.{field} must be positive and finite")
        for field in ("construction", *_SKETCH_FLAG_FIELDS.get(kind, ())):
            if field in entity and not isinstance(entity[field], bool):
                raise SemanticCommandError(f"{path}.{field} must be a boolean")
        segment_field = _SKETCH_SEGMENT_FIELDS.get(kind)
        if segment_field is not None:
            count = entity.get(segment_field)
            if count is not None and (type(count) is not int or not 0 <= count <= 0xFFFFFFFF):
                raise SemanticCommandError(f"{path}.{segment_field} must be an unsigned 32-bit integer")
        if kind == "parametric_curve":
            _validate_formula_curve(entity, path, spatial=False)
        elif kind == "ellipse":
            angles = [entity.get(key) for key in ("start_angle_deg", "end_angle_deg")]
            if not _is_finite_number(entity.get("rotation_deg", 0)):
                raise SemanticCommandError(f"{path}.rotation_deg must be finite")
            if any(angle is not None for angle in angles) and (
                not all(_is_finite_number(angle) for angle in angles) or angles[0] == angles[1]
            ):
                raise SemanticCommandError(f"{path} requires two distinct finite ellipse arc angles")
        elif kind == "spline_blob":
            blob = entity.get("blob")
            if not isinstance(blob, str) or not blob.strip():
                raise SemanticCommandError(f"{path}.blob must be a non-empty string")
        elif kind == "spline":
            points = entity.get("control_points_mm")
            minimum = 3 if entity.get("closed", False) else 2
            if (
                not isinstance(points, list)
                or len(points) < minimum
                or not all(_is_coordinate_vector(point, 2) for point in points)
            ):
                raise SemanticCommandError(
                    f"{path}.control_points_mm must contain at least {minimum} finite 2D points"
                )
        defined_ids.add(ent_id)
    return defined_ids


def _validate_sketch_patterns(patterns: Any, entity_ids: set[str], cmd_index: int) -> None:
    prefix = f"commands[{cmd_index}].args.patterns"
    if not isinstance(patterns, list):
        raise SemanticCommandError(f"{prefix} must be a list")
    seen: set[str] = set()
    for index, pattern in enumerate(patterns):
        path = f"{prefix}[{index}]"
        if not isinstance(pattern, Mapping) or pattern.get("kind") not in ("polar", "linear"):
            raise SemanticCommandError(f"{path} must be a polar or linear sketch pattern")
        identifier = pattern.get("id")
        _validate_non_empty_str(identifier, f"{path}.id")
        if identifier in seen:
            raise SemanticCommandError(f"{path}.id duplicates sketch pattern {identifier!r}")
        seen.add(identifier)
        sources = pattern.get("source_entity_ids")
        if not isinstance(sources, list) or not sources or not all(
            isinstance(source, str) and source in entity_ids for source in sources
        ):
            raise SemanticCommandError(f"{path}.source_entity_ids must reference existing sketch entities")
        if pattern["kind"] == "polar":
            if not _is_coordinate_vector(pattern.get("center_mm"), 2):
                raise SemanticCommandError(f"{path}.center_mm must contain two finite coordinates")
            axes = [(pattern, "total_angle", path)]
        else:
            axes = [(pattern, "spacing", path)]
            if pattern.get("second_direction") is not None:
                axes.append((pattern["second_direction"], "spacing", f"{path}.second_direction"))
        for axis, dimension, axis_path in axes:
            if not isinstance(axis, Mapping):
                raise SemanticCommandError(f"{axis_path} must be an object")
            if dimension == "spacing" and not _is_coordinate_vector(axis.get("direction"), 2):
                raise SemanticCommandError(f"{axis_path}.direction must contain two finite coordinates")
            if not isinstance(axis.get("count"), Mapping) or not isinstance(axis.get(dimension), Mapping):
                raise SemanticCommandError(f"{axis_path} requires a count and {dimension} binding")


def _validate_sketch_constraints(constraints: Any, cmd_index: int) -> None:
    if not isinstance(constraints, list):
        raise SemanticCommandError(f"commands[{cmd_index}].args.constraints must be a list")
    for c_idx, constraint in enumerate(constraints):
        if not isinstance(constraint, Mapping):
            raise SemanticCommandError(
                f"commands[{cmd_index}].args.constraints[{c_idx}] must be an object"
            )
        kind = constraint.get("kind")
        if not isinstance(kind, str) or not kind.strip():
            raise SemanticCommandError(
                f"commands[{cmd_index}].args.constraints[{c_idx}].kind must be a non-empty string"
            )
        if kind in {"diameter", "radius", "distance", "angle"}:
            if "driven" in constraint and not isinstance(constraint["driven"], bool):
                raise SemanticCommandError(
                    f"commands[{cmd_index}].args.constraints[{c_idx}].driven must be a boolean"
                )
            val = constraint.get("value")
            if not isinstance(val, Mapping):
                raise SemanticCommandError(
                    f"commands[{cmd_index}].args.constraints[{c_idx}].value must be an object"
                )
            binding = val.get("binding")
            if binding == "param":
                pid = val.get("param_id")
                if not isinstance(pid, str) or not pid.strip():
                    raise SemanticCommandError(
                        f"commands[{cmd_index}].args.constraints[{c_idx}].value.param_id must be a non-empty string"
                    )
            elif binding == "literal":
                num = val.get("value")
                if not _is_finite_number(num) or num <= 0:
                    raise SemanticCommandError(
                        f"commands[{cmd_index}].args.constraints[{c_idx}].value.value must be positive"
                    )
            else:
                raise SemanticCommandError(
                    f"commands[{cmd_index}].args.constraints[{c_idx}].value.binding must be 'literal' or 'param'"
                )


def _validate_non_empty_str(value: Any, path: str, label: str = "non-empty string") -> None:
    if not isinstance(value, str) or not value.strip():
        raise SemanticCommandError(f"{path} must be a {label}")


def _validate_point3_input(point: Any, path: str) -> None:
    if not isinstance(point, Mapping):
        raise SemanticCommandError(f"{path} must be an object")
    source = point.get("source")
    if source == "literal":
        if not _is_coordinate_vector(point.get("position_mm"), 3):
            raise SemanticCommandError(f"{path}.position_mm must contain three finite coordinates")
    elif source == "datum_point":
        _validate_non_empty_str(point.get("node_id"), f"{path}.node_id", "non-empty datum_point node id")
    else:
        raise SemanticCommandError(f"{path}.source must be 'literal' or 'datum_point'")


def _validate_three_point_refs(defn: Mapping[str, Any], path: str) -> None:
    for field_name in ("origin", "x_point", "xy_point"):
        _validate_point3_input(defn.get(field_name), f"{path}.{field_name}")


def _validate_curve_ref_and_param(defn: Mapping[str, Any], path: str) -> None:
    _validate_non_empty_str(defn.get("curve"), f"{path}.curve", "non-empty curve_3d node id")
    if "parameter" in defn and defn["parameter"] is not None:
        param = defn["parameter"]
        if not _is_finite_number(param) or not 0.0 <= float(param) <= 1.0:
            raise SemanticCommandError(f"{path}.parameter must be a finite number in 0.0..=1.0")
    if defn.get("up_hint") is not None and not _is_coordinate_vector(defn["up_hint"], 3):
        raise SemanticCommandError(f"{path}.up_hint must contain three finite coordinates")


def _validate_plane_spec(plane: Any, path: str, cmd_index: int, cmd_name: str) -> None:
    if not isinstance(plane, Mapping) or not isinstance(plane.get("kind"), str) or not plane["kind"].strip():
        raise SemanticCommandError(
            f"commands[{cmd_index}] ({cmd_name}) requires {path.split('.args.', 1)[-1]} with a non-empty kind"
            if ".args." in path
            else f"{path} must be an object with a non-empty kind"
        )
    kind = plane["kind"]
    if kind == "plane_ref":
        _validate_non_empty_str(plane.get("plane"), f"{path}.plane", "non-empty node id")
    elif kind == "frame_ref":
        _validate_non_empty_str(plane.get("frame"), f"{path}.frame", "non-empty node id")
    elif kind == "face_ref":
        _validate_non_empty_str(plane.get("face"), f"{path}.face", "non-empty topology ref")


def _validate_datum_frame_def(defn: Any, cmd_index: int) -> None:
    path = f"commands[{cmd_index}].args.definition"
    if not isinstance(defn, Mapping) or not isinstance(defn.get("mode"), str) or not defn["mode"].strip():
        raise SemanticCommandError(f"{path} must be an object with a non-empty mode")
    mode = defn["mode"]
    if mode == "three_point_refs":
        _validate_three_point_refs(defn, path)
    elif mode == "on_curve":
        _validate_curve_ref_and_param(defn, path)


def _validate_datum_plane_def(defn: Any, cmd_index: int) -> None:
    path = f"commands[{cmd_index}].args.definition"
    if not isinstance(defn, Mapping):
        raise SemanticCommandError(f"{path} must be an object")
    mode = defn.get("mode")
    if mode == "from_frame":
        _validate_non_empty_str(defn.get("frame"), f"{path}.frame", "non-empty node id")
        if defn.get("plane") is not None and defn["plane"] not in {"xy", "xz", "yz"}:
            raise SemanticCommandError(f"{path}.plane must be 'xy', 'xz', or 'yz'")
        if defn.get("offset") is not None and not isinstance(defn["offset"], Mapping):
            raise SemanticCommandError(f"{path}.offset must be an object")
    elif mode == "offset_datum":
        if defn.get("plane") not in {"xy", "xz", "yz"}:
            raise SemanticCommandError(f"{path}.plane must be 'xy', 'xz', or 'yz'")
        if not isinstance(defn.get("offset"), Mapping):
            raise SemanticCommandError(f"{path}.offset must be an object")
    elif mode == "through_three_points":
        _validate_three_point_refs(defn, path)
    elif mode == "normal_to_curve":
        _validate_curve_ref_and_param(defn, path)
    else:
        raise SemanticCommandError(
            f"{path}.mode must be 'from_frame', 'offset_datum', 'through_three_points', or 'normal_to_curve'"
        )


def _validate_formula_curve(curve: Mapping[str, Any], path: str, *, spatial: bool) -> None:
    fields = ("t_min", "t_max", "x_expr", "y_expr")
    if spatial:
        fields += ("z_expr",)
    for field in fields:
        _validate_non_empty_str(curve.get(field), f"{path}.{field}", "non-empty expression string")
    _validate_non_empty_str(curve.get("t_param", "t"), f"{path}.t_param", "non-empty string")
    if not isinstance(curve.get("closed", False), bool):
        raise SemanticCommandError(f"{path}.closed must be a boolean")
    tolerance = curve.get("chord_tolerance_mm")
    if tolerance is not None and (not _is_finite_number(tolerance) or not 1e-5 <= tolerance <= 1.0):
        raise SemanticCommandError(f"{path}.chord_tolerance_mm must be in 1e-5..=1.0")
    samples = curve.get("max_samples")
    if samples is not None and (type(samples) is not int or not 4 <= samples <= 1024):
        raise SemanticCommandError(f"{path}.max_samples must be an integer in 4..=1024")


def _validate_curve_3d_def(defn: Any, cmd_index: int) -> None:
    path = f"commands[{cmd_index}].args.definition"
    if not isinstance(defn, Mapping):
        raise SemanticCommandError(f"{path} must be an object")
    kind = defn.get("kind")
    if kind in {"spline_interpolate", "polyline"}:
        closed = defn.get("closed", False)
        if not isinstance(closed, bool):
            raise SemanticCommandError(f"{path}.closed must be a boolean")
        points = defn.get("points")
        min_pts = 3 if closed else 2
        if not isinstance(points, list) or len(points) < min_pts:
            raise SemanticCommandError(f"{path}.points must contain at least {min_pts} Point3Input items")
        for pt_idx, pt in enumerate(points):
            _validate_point3_input(pt, f"{path}.points[{pt_idx}]")
        if kind == "spline_interpolate":
            for vec_key in ("start_tangent", "end_tangent"):
                if defn.get(vec_key) is not None and not _is_coordinate_vector(defn[vec_key], 3):
                    raise SemanticCommandError(f"{path}.{vec_key} must contain three finite coordinates")
            samples = defn.get("samples_per_span")
            if samples is not None and (type(samples) is not int or samples < 1):
                raise SemanticCommandError(f"{path}.samples_per_span must be >= 1")
    elif kind == "helix":
        for dim_key in ("radius", "pitch"):
            if not isinstance(defn.get(dim_key), Mapping):
                raise SemanticCommandError(f"{path}.{dim_key} must be a DimInput object")
        turns = defn.get("turns")
        if not _is_finite_number(turns) or float(turns) <= 0.0:
            raise SemanticCommandError(f"{path}.turns must be positive and finite")
        if defn.get("origin_mm") is not None and not _is_coordinate_vector(defn["origin_mm"], 3):
            raise SemanticCommandError(f"{path}.origin_mm must contain three finite coordinates")
        if "left_handed" in defn and not isinstance(defn["left_handed"], bool):
            raise SemanticCommandError(f"{path}.left_handed must be a boolean")
        samples = defn.get("samples_per_turn")
        if samples is not None and (type(samples) is not int or samples < 1):
            raise SemanticCommandError(f"{path}.samples_per_turn must be >= 1")
    elif kind == "parametric":
        _validate_formula_curve(defn, path, spatial=True)
    else:
        raise SemanticCommandError(f"{path}.kind must be 'spline_interpolate', 'polyline', 'helix', or 'parametric'")


def _validate_sweep_path(sweep_path: Any, cmd_index: int) -> None:
    path = f"commands[{cmd_index}].args.path"
    if not isinstance(sweep_path, Mapping) or not isinstance(sweep_path.get("path"), str) or not sweep_path["path"].strip():
        raise SemanticCommandError(f"{path} must be an object with a non-empty path")
    kind = sweep_path["path"]
    if kind in {"sketch", "curve_3d"}:
        _validate_non_empty_str(sweep_path.get("node_id"), f"{path}.node_id", "non-empty node id")
    elif kind == "polyline":
        pts = sweep_path.get("points_mm")
        if not isinstance(pts, list) or len(pts) < 2 or not all(_is_coordinate_vector(p, 3) for p in pts):
            raise SemanticCommandError(f"{path}.points_mm must contain at least 2 finite 3D points")
    else:
        raise SemanticCommandError(f"{path}.path must be 'sketch', 'curve_3d', or 'polyline'")


def validate_semantic_batch(commands: Sequence[Mapping[str, Any]]) -> list[dict[str, Any]]:
    """Return normalized copies of ``commands`` or raise ``SemanticCommandError``.

    The wire shape matches ``crates/cad-api/src/command.rs``: each item is
    ``{"command": "<snake_name>", "args": { ... }}`` with the required args.
    """
    if not isinstance(commands, Sequence) or isinstance(commands, (str, bytes)):
        raise SemanticCommandError("commands must be a list of SemanticCommand objects")
    if len(commands) == 0:
        raise SemanticCommandError("commands must contain at least one SemanticCommand")
    normalize = _load_aicad_semantic_normalizer()
    validated: list[dict[str, Any]] = []
    for index, raw in enumerate(commands):
        if not isinstance(raw, Mapping):
            raise SemanticCommandError(f"commands[{index}] must be an object")
        extra = set(raw) - {"command", "args"}
        if extra:
            raise SemanticCommandError(
                f"commands[{index}] has unknown fields {sorted(extra)}; "
                "only 'command' and 'args' are accepted"
            )
        name = raw.get("command")
        if not isinstance(name, str) or name not in SEMANTIC_COMMAND_NAMES:
            raise SemanticCommandError(
                f"commands[{index}].command must be one of the Semantic CAD API commands, "
                f"got {name!r}"
            )
        raw_args = raw.get("args")
        if not isinstance(raw_args, Mapping):
            raise SemanticCommandError(f"commands[{index}].args must be an object")
        try:
            normalized = normalize({"command": name, "args": _json_copy(raw_args)})
        except (TypeError, ValueError) as exc:
            raise SemanticCommandError(f"commands[{index}] ({name}): {exc}") from exc
        args = normalized["args"]
        missing = [key for key in _REQUIRED_ARGS.get(name, ()) if key not in args]
        if missing:
            raise SemanticCommandError(
                f"commands[{index}] ({name}) is missing args: {', '.join(missing)}"
            )
        if name == "boolean_solids":
            prefix = f"commands[{index}].args"
            if args["op"] not in ("union", "subtract", "intersect"):
                raise SemanticCommandError(f"{prefix}.op must be 'union', 'subtract', or 'intersect'")
            if not isinstance(args["target"], str) or not args["target"].strip():
                raise SemanticCommandError(f"{prefix}.target must be a non-empty node id")
            tools = args["tools"]
            if not isinstance(tools, list) or not all(isinstance(tool, str) and tool.strip() for tool in tools):
                raise SemanticCommandError(f"{prefix}.tools must be a list of node ids")
        elif name == "create_sketch":
            _validate_plane_spec(args.get("plane"), f"commands[{index}].args.plane", index, name)
            defined_ids: set[str] = set()
            if args.get("entities") is not None:
                defined_ids = _validate_sketch_entities(args.get("entities"), index)
            if "constraints" in args:
                _validate_sketch_constraints(args["constraints"], index)
            if "patterns" in args:
                _validate_sketch_patterns(args["patterns"], defined_ids, index)
            profiles = args.get("profiles")
            if profiles is not None:
                if not isinstance(profiles, list):
                    raise SemanticCommandError(f"commands[{index}].args.profiles must be a list")
                if profiles and not any(isinstance(p, Mapping) and p.get("is_outer") is True for p in profiles):
                    raise SemanticCommandError(
                        f"commands[{index}].args.profiles must declare at least one is_outer=true loop"
                    )
                for p_idx, prof in enumerate(profiles):
                    if not isinstance(prof, Mapping):
                        raise SemanticCommandError(
                            f"commands[{index}].args.profiles[{p_idx}] must be an object"
                        )
                    if "is_outer" in prof and not isinstance(prof["is_outer"], bool):
                        raise SemanticCommandError(
                            f"commands[{index}].args.profiles[{p_idx}].is_outer must be a boolean"
                        )
                    pid = prof.get("id")
                    ent_ids = prof.get("entity_ids")
                    if not isinstance(pid, str) or not pid.strip():
                        raise SemanticCommandError(
                            f"commands[{index}].args.profiles[{p_idx}].id must be a non-empty string"
                        )
                    if not isinstance(ent_ids, list) or not ent_ids or not all(isinstance(eid, str) and eid for eid in ent_ids):
                        raise SemanticCommandError(
                            f"commands[{index}].args.profiles[{p_idx}].entity_ids must be a non-empty list of entity ids"
                        )
                    unknown = [eid for eid in ent_ids if eid not in defined_ids]
                    if unknown:
                        raise SemanticCommandError(
                            f"commands[{index}].args.profiles[{p_idx}] references unknown entity_ids: {', '.join(unknown)}"
                        )
        elif name == "extrude_sketch" and args.get("depth_spec") is not None:
            depth = args["depth_spec"]
            path = f"commands[{index}].args.depth_spec"
            if not isinstance(depth, Mapping) or depth.get("mode") not in (
                "blind", "through_all", "up_to_next", "up_to_face",
            ):
                raise SemanticCommandError(f"{path} must specify a supported extrusion depth mode")
            if depth["mode"] == "blind" and not isinstance(depth.get("distance"), Mapping):
                raise SemanticCommandError(f"{path}.distance must be a DimInput object")
            if depth["mode"] == "up_to_face":
                _validate_non_empty_str(depth.get("face"), f"{path}.face", "non-empty selector")
        elif name == "fillet_edges" and args.get("end_radius") is not None:
            if not isinstance(args["end_radius"], Mapping):
                raise SemanticCommandError(f"commands[{index}].args.end_radius must be a DimInput object")
        elif name == "split_body":
            path = f"commands[{index}].args"
            _validate_non_empty_str(args.get("solid"), f"{path}.solid", "non-empty node id")
            plane, tool = args.get("plane"), args.get("tool_solid")
            if (plane is None) == (tool is None):
                raise SemanticCommandError(f"{path} requires exactly one of plane or tool_solid")
            if plane is not None:
                _validate_plane_spec(plane, f"{path}.plane", index, name)
            else:
                _validate_non_empty_str(tool, f"{path}.tool_solid", "non-empty node id")
                if tool == args["solid"]:
                    raise SemanticCommandError(f"{path}.tool_solid must be distinct from solid")
        elif name == "create_datum_point":
            if args.get("parent_frame") is not None:
                _validate_non_empty_str(args["parent_frame"], f"commands[{index}].args.parent_frame", "non-empty node id")
        elif name == "create_datum_frame":
            _validate_datum_frame_def(args.get("definition"), index)
            if args.get("parent_frame") is not None:
                _validate_non_empty_str(args["parent_frame"], f"commands[{index}].args.parent_frame", "non-empty node id")
        elif name == "create_datum_plane":
            _validate_datum_plane_def(args.get("definition"), index)
        elif name == "create_curve_3d":
            _validate_curve_3d_def(args.get("definition"), index)
            if args.get("parent_frame") is not None:
                _validate_non_empty_str(args["parent_frame"], f"commands[{index}].args.parent_frame", "non-empty node id")
        elif name == "revolve_sketch":
            _validate_non_empty_str(args.get("sketch"), f"commands[{index}].args.sketch", "non-empty node id")
            if args.get("axis_frame") is not None:
                _validate_non_empty_str(args["axis_frame"], f"commands[{index}].args.axis_frame", "non-empty frame node id")
            if args.get("axis_point") is not None:
                _validate_non_empty_str(args["axis_point"], f"commands[{index}].args.axis_point", "non-empty datum_point node id")
        elif name == "sweep_profile":
            _validate_non_empty_str(args.get("profile"), f"commands[{index}].args.profile", "non-empty node id")
            _validate_sweep_path(args.get("path"), index)
            if args.get("twist_angle") is not None and not isinstance(args["twist_angle"], Mapping):
                raise SemanticCommandError(f"commands[{index}].args.twist_angle must be a DimInput object")
            if args.get("end_scale") is not None:
                end_scale = args["end_scale"]
                if not _is_finite_number(end_scale) or float(end_scale) <= 0.0:
                    raise SemanticCommandError(f"commands[{index}].args.end_scale must be positive and finite")
        elif name == "loft_sections":
            sections = args.get("sections")
            if not isinstance(sections, list) or len(sections) < 2:
                raise SemanticCommandError(f"commands[{index}].args.sections must contain at least 2 sketch node ids")
            for s_idx, sec in enumerate(sections):
                _validate_non_empty_str(sec, f"commands[{index}].args.sections[{s_idx}]", "non-empty sketch node id")
            guides = args.get("guides")
            if guides is not None:
                if not isinstance(guides, list):
                    raise SemanticCommandError(f"commands[{index}].args.guides must be a list of node ids")
                section_set = set(sections)
                seen_guides: set[str] = set()
                for g_idx, guide in enumerate(guides):
                    _validate_non_empty_str(guide, f"commands[{index}].args.guides[{g_idx}]", "non-empty sketch or curve_3d node id")
                    if guide in section_set:
                        raise SemanticCommandError(f"commands[{index}].args.guides[{g_idx}] cannot duplicate a section")
                    if guide in seen_guides:
                        raise SemanticCommandError(f"commands[{index}].args.guides[{g_idx}] is duplicated")
                    seen_guides.add(guide)
        elif name == "pattern_feature":
            _validate_non_empty_str(args.get("solid"), f"commands[{index}].args.solid", "non-empty node id")
            defn = args.get("definition")
            if not isinstance(defn, Mapping):
                raise SemanticCommandError(f"commands[{index}].args.definition must be an object")
            pattern_kind = defn.get("pattern")
            if pattern_kind not in {"linear", "polar"}:
                raise SemanticCommandError(f"commands[{index}].args.definition.pattern must be 'linear' or 'polar'")
            if defn.get("frame") is not None:
                _validate_non_empty_str(defn["frame"], f"commands[{index}].args.definition.frame", "non-empty frame node id")
            if pattern_kind == "polar" and defn.get("axis_point") is not None:
                _validate_non_empty_str(defn["axis_point"], f"commands[{index}].args.definition.axis_point", "non-empty datum_point node id")
        elif name == "draft_faces":
            _validate_plane_spec(args.get("neutral_plane"), f"commands[{index}].args.neutral_plane", index, name)
        elif name == "mirror_feature":
            _validate_plane_spec(args.get("plane"), f"commands[{index}].args.plane", index, name)
        elif name == "set_feature_input":
            length, vector = args.get("length_mm"), args.get("vector_mm")
            prefix = f"commands[{index}] (set_feature_input).args"
            if (length is None) == (vector is None):
                raise SemanticCommandError(f"{prefix} requires exactly one of length_mm or vector_mm")
            if length is not None and not _is_finite_number(length):
                raise SemanticCommandError(f"{prefix}.length_mm must be finite")
            if vector is not None and not _is_coordinate_vector(vector, 3):
                raise SemanticCommandError(f"{prefix}.vector_mm must contain three finite coordinates")
        elif name == "upsert_sketch_entities":
            target_id = args.get("node_id")
            if not isinstance(target_id, str) or not target_id.strip():
                raise SemanticCommandError(
                    f"commands[{index}] (upsert_sketch_entities) requires non-empty args.node_id"
                )
            entities = args.get("entities")
            if not isinstance(entities, list) or not entities:
                raise SemanticCommandError(
                    f"commands[{index}] (upsert_sketch_entities) requires a non-empty entities list"
                )
            _validate_sketch_entities(entities, index)
        elif name == "upsert_sketch_constraints":
            target_id = args.get("node_id")
            if not isinstance(target_id, str) or not target_id.strip():
                raise SemanticCommandError(
                    f"commands[{index}] (upsert_sketch_constraints) requires non-empty args.node_id"
                )
            constraints = args.get("constraints")
            if not isinstance(constraints, list) or not constraints:
                raise SemanticCommandError(
                    f"commands[{index}] (upsert_sketch_constraints) requires a non-empty constraints list"
                )
            _validate_sketch_constraints(constraints, index)
        validated.append(normalized)
    return validated


def enforce_honest_verdict(
    report: VerificationReport,
    *,
    loads_declared: bool,
) -> VerificationReport:
    """Recompute the tri-state verdict. Never promote ``UNKNOWN`` or a missing solver to ``PASS``."""
    checks = [
        VerificationCheck(
            code=check.code,
            layer=check.layer,
            status=check.status,
            message=check.message,
            evidence=dict(check.evidence),
        )
        for check in report.checks
    ]
    layers: dict[VerificationLayer, TriVerdict] = {
        layer: report.layers.get(layer, "UNKNOWN") for layer in VERIFICATION_LAYERS
    }
    if loads_declared and not _has_fea_solver(checks) and layers["L3_manufacturability_physics"] != "FAIL":
        layers["L3_manufacturability_physics"] = "UNKNOWN"
        if not any(check.code == "L3_FEA_UNAVAILABLE" for check in checks):
            checks.append(
                VerificationCheck(
                    code="L3_FEA_UNAVAILABLE",
                    layer="L3_manufacturability_physics",
                    status="UNKNOWN",
                    message="Structural loads are declared but no FEA solver is mounted",
                    evidence={"loads_declared": True, "solver": None},
                )
            )
    for layer in VERIFICATION_LAYERS:
        layer_statuses = [check.status for check in checks if check.layer == layer]
        if "UNKNOWN" in layer_statuses and layers[layer] == "PASS":
            layers[layer] = "UNKNOWN"
        if layer_statuses and "FAIL" in layer_statuses:
            layers[layer] = "FAIL"
    rebuilt = VerificationReport(
        kernel_identity=report.kernel_identity,
        layers=layers,
        checks=checks,
        overall_status=None,
        schema_version=report.schema_version,
        summary=report.summary,
    )
    expected = aggregate_tri_verdicts(rebuilt.layers[layer] for layer in VERIFICATION_LAYERS)
    if rebuilt.overall_status != expected or (
        rebuilt.overall_status == "PASS" and any(rebuilt.layers[layer] != "PASS" for layer in VERIFICATION_LAYERS)
    ):
        raise SemanticCommandError(
            f"honest verdict drifted: overall={rebuilt.overall_status!r} aggregate={expected!r}"
        )
    return rebuilt


def merge_mating_contract(base: DesignContract, record: ContextAssetRecord) -> DesignContract:
    """Add trusted mating geometry. Asset labels stay on the record, not the contract."""
    taken_interfaces = {item.interface_id for item in base.interfaces}
    taken_zones = {item.zone_id for item in base.keep_out_zones}
    interfaces = [
        item for item in record.contract.interfaces if item.interface_id not in taken_interfaces
    ]
    zones = [item for item in record.contract.keep_out_zones if item.zone_id not in taken_zones]
    return replace(
        base,
        interfaces=[*base.interfaces, *interfaces],
        keep_out_zones=[*base.keep_out_zones, *zones],
        external_context=record.summary,
    )


def unknown_external_interference(message: str) -> ExternalInterferenceVerdict:
    """An exact recheck that did not run, or cannot be trusted, stays ``UNKNOWN``."""
    check = VerificationCheck(
        code="L2_EXTERNAL_BREP_INTERFERENCE",
        layer="L2_interfaces_constraints",
        status="UNKNOWN",
        message=message,
        evidence={
            "exact_brep_check": False,
            "used_preview_mesh": False,
            "authoritative": False,
            "kernel_backend": "unknown",
            "diagnostic_codes": [],
            "asset_format": "UNKNOWN",
        },
    )
    return ExternalInterferenceVerdict(
        status="UNKNOWN",
        message=message,
        kernel_identity=KernelIdentity(provider="unknown", version="unknown", authoritative=False),
        check=check,
    )


def merge_external_interference(
    report: VerificationReport,
    verdict: ExternalInterferenceVerdict,
) -> VerificationReport:
    """Fold an exact-interference check into the report.

    A non-authoritative kernel is forced to ``UNKNOWN``. A ``PASS`` check cannot
    promote a geometric ``FAIL`` or ``UNKNOWN``.
    """
    check = verdict.check
    if not verdict.kernel_identity.authoritative and check.status != "FAIL":
        check = VerificationCheck(
            code=check.code,
            layer=check.layer,
            status="UNKNOWN",
            message=verdict.message or "Non-authoritative kernel cannot prove exact external clearance.",
            evidence={
                **dict(check.evidence),
                "authoritative": False,
                "exact_brep_check": False,
            },
        )
    before_layers = {layer: report.layers[layer] for layer in VERIFICATION_LAYERS}
    before_overall = report.overall_status or "UNKNOWN"
    rebuilt = VerificationReport(
        kernel_identity=report.kernel_identity,
        layers=dict(before_layers),
        checks=[*report.checks, check],
        overall_status=None,
        schema_version=report.schema_version,
        summary=report.summary,
    )
    if before_overall in {"FAIL", "UNKNOWN"} and rebuilt.overall_status == "PASS":
        return report
    for layer, status in before_layers.items():
        if status in {"FAIL", "UNKNOWN"} and rebuilt.layers.get(layer) == "PASS":
            return report
    return rebuilt


def _with_assist_fields(
    payload: dict[str, Any],
    *,
    visual_review: dict[str, Any] | None,
    interference_status: str | None,
    untrusted_asset_labels: list[dict[str, str]],
) -> dict[str, Any]:
    if visual_review is not None:
        payload["visual_review"] = visual_review
    if interference_status is not None:
        payload["interference_status"] = interference_status
    if untrusted_asset_labels:
        payload["untrusted_asset_labels"] = list(untrusted_asset_labels)
    return payload


def report_from_verify_payload(payload: Mapping[str, Any]) -> VerificationReport:
    """Read the ``report`` object from ``cad-cli verify --json``."""
    raw_report = payload.get("report", payload)
    if not isinstance(raw_report, Mapping):
        raise SemanticCommandError("verify payload is missing a report object", code="E_IO")
    return VerificationReport.from_dict(dict(raw_report))


def diagnostics_from_report(report: VerificationReport) -> list[dict[str, Any]]:
    """FAIL checks plus machine-readable recovery hints. ``UNKNOWN`` is not a repair trigger."""
    found: list[dict[str, Any]] = []
    for check in report.checks:
        if check.status != "FAIL":
            continue
        hints = dict(check.evidence)
        embedded = _hints_in_message(check.message)
        hints.update(embedded)
        l3 = extract_l3_repair_hints(
            {"checks": [{"code": check.code, "message": check.message, "evidence": hints}]}
        )
        if l3["min_measured_wall_mm"] is not None and "min_measured_wall_mm" not in hints:
            hints["min_measured_wall_mm"] = l3["min_measured_wall_mm"]
        if l3["peak_stress_point_mm"] is not None and "peak_stress_point_mm" not in hints:
            hints["peak_stress_point_mm"] = list(l3["peak_stress_point_mm"])
        if l3["recommended_directions"] and "recommended_direction" not in hints:
            hints["recommended_direction"] = l3["recommended_directions"][0]
        if l3["delta_hints"] and "delta_hint" not in hints:
            hints["delta_hint"] = l3["delta_hints"][0]
        if l3["dfm_hints"]:
            hints["dfm_repair_hints"] = [item.to_dict() for item in l3["dfm_hints"]]
        if l3["fea_hints"]:
            hints["fea_repair_hints"] = [item.to_dict() for item in l3["fea_hints"]]
        node_id = hints.get("node_id")
        entry: dict[str, Any] = {
            "code": check.code,
            "layer": check.layer,
            "message": check.message,
            "node_id": node_id if isinstance(node_id, str) else None,
            "recovery_hints": hints,
        }
        if l3["min_measured_wall_mm"] is not None:
            entry["min_measured_wall_mm"] = l3["min_measured_wall_mm"]
        if l3["peak_stress_point_mm"] is not None:
            entry["peak_stress_point_mm"] = list(l3["peak_stress_point_mm"])
        if "recommended_direction" in hints:
            entry["recommended_direction"] = hints["recommended_direction"]
        if "delta_hint" in hints:
            entry["delta_hint"] = hints["delta_hint"]
        found.append(entry)
    return found


def focus_node_from_target(target: str) -> str:
    """Use the creator node of a ``TopoRef`` (``node::face``) or the node id itself."""
    text = target.strip()
    if "::" in text:
        head, _tail = text.split("::", 1)
        head = head.strip()
        if head and ":" not in head:
            return head
    return text


def preview_branch_name(session_id: str, *, client: str = "cad-agent") -> str:
    """Candidate branch ``agent/<client>/<session>``."""
    return f"agent/{_branch_component(client)}/{_branch_component(session_id)}"


def slice_context(
    project_or_graph: Mapping[str, Any] | Any,
    focus_nodes: Sequence[str],
    *,
    client: RuntimeToolClient | None = None,
    upstream_depth: int = 1,
    downstream_depth: int = 1,
) -> dict[str, Any]:
    """Local neighborhood. In-memory graphs stay in-process. Files go through ``cad-cli``."""
    seeds = [focus_node_from_target(str(node)) for node in focus_nodes if str(node).strip()]
    if not seeds:
        raise SemanticCommandError("slice_context requires a focus node or TopoRef")
    if isinstance(project_or_graph, Mapping):
        sliced = slice_canonical_graph_dict(
            project_or_graph,
            seeds,
            upstream_depth=upstream_depth,
            downstream_depth=downstream_depth,
        )
        kept = [str(node_id) for node_id in sliced.get("nodes", {})]
        return {
            "source": "memory",
            "focus_nodes": seeds,
            "graph": sliced,
            "neighborhood_node_ids": kept,
            "kcl_view": "",
        }
    if client is None:
        raise SemanticCommandError(
            "slice_context needs a document graph or a RuntimeToolClient",
            code="E400_INVALID_ARGUMENT",
        )
    payload = client.slice_context(
        seeds,
        upstream_depth=upstream_depth,
        downstream_depth=downstream_depth,
    )
    graph = payload.get("graph") if isinstance(payload.get("graph"), Mapping) else {}
    kept_raw = payload.get("kept_nodes")
    if isinstance(kept_raw, list) and kept_raw:
        kept = [str(node_id) for node_id in kept_raw]
    else:
        kept = [str(node_id) for node_id in graph.get("nodes", {})] if isinstance(graph, Mapping) else []
    return {
        "source": "cad-cli",
        "focus_nodes": seeds,
        "graph": dict(graph) if isinstance(graph, Mapping) else {},
        "neighborhood_node_ids": kept,
        "kcl_view": payload.get("kcl") if isinstance(payload.get("kcl"), str) else "",
        "raw": payload,
    }


class HeuristicSemanticPlanner:
    """Deterministic planner used when no model client is injected.

    It emits parametric boxes, stdlib aluminum extrusion profiles, raster-vectorized
    reference-image profiles, and standard holes from the contract, and it applies
    ``recovery_hints`` for parameter or extrusion-length bounds. Local edits handle
    parameter thickening, hole retargeting, and extrusion distance edits.
    """

    def __init__(
        self,
        *,
        reference_images: Sequence[Any] = (),
        llm_client: Any = None,
    ) -> None:
        self.reference_images: tuple[Any, ...] = tuple(reference_images)
        self.llm_client = llm_client
        self.last_drawing_spec: CrossSectionDrawingSpec | None = None
        self.last_multiview_spec: MultiViewDrawingSpec | None = None

    @staticmethod
    def _image_source(img: Any) -> str | Path | bytes | None:
        if isinstance(img, Path):
            return img if img.is_file() else None
        if isinstance(img, str):
            p = Path(img)
            return p if p.is_file() else (img or None)
        if isinstance(img, Mapping):
            source_kind = img.get("source_kind")
            path_val = img.get("path")
            raw = img.get("data_bytes")
            if source_kind == "pdf_page" or (
                isinstance(path_val, (str, Path)) and Path(path_val).suffix.lower() == ".pdf"
            ):
                if isinstance(raw, (bytes, bytearray)):
                    return bytes(raw)
                b64 = img.get("data_base64") or img.get("data")
                if isinstance(b64, str) and b64.strip():
                    return base64.b64decode(b64)
            if isinstance(path_val, (str, Path)) and Path(path_val).is_file():
                return Path(path_val)
            if isinstance(raw, (bytes, bytearray)):
                return bytes(raw)
            b64 = img.get("data_base64") or img.get("data")
            if isinstance(b64, str) and b64.strip():
                return base64.b64decode(b64)
            return None
        source_kind = getattr(img, "source_kind", "image")
        path_val = getattr(img, "path", None)
        raw = getattr(img, "data_bytes", None)
        if source_kind == "pdf_page" or (
            isinstance(path_val, (str, Path)) and Path(path_val).suffix.lower() == ".pdf"
        ):
            if isinstance(raw, (bytes, bytearray)):
                return bytes(raw)
            b64 = getattr(img, "data_base64", None) or getattr(img, "data", None)
            if isinstance(b64, str) and b64.strip():
                return base64.b64decode(b64)
        if isinstance(path_val, (str, Path)) and Path(path_val).is_file():
            return Path(path_val)
        if isinstance(raw, (bytes, bytearray)):
            return bytes(raw)
        b64 = getattr(img, "data_base64", None) or getattr(img, "data", None)
        if isinstance(b64, str) and b64.strip():
            return base64.b64decode(b64)
        return None

    def plan_creation(
        self,
        contract: DesignContract,
        intent: str,
        *,
        diagnostics: Sequence[Mapping[str, Any]],
        attempt: int,
    ) -> list[dict[str, Any]]:
        drawing_spec: CrossSectionDrawingSpec | None = None
        if self.reference_images or self.llm_client is not None:
            if attempt == 0 or self.last_drawing_spec is None:
                self.last_drawing_spec = extract_profile_drawing_spec(
                    self.reference_images,
                    prompt=intent or contract.notes or contract.summary,
                    llm_client=self.llm_client,
                )
            drawing_spec = self.last_drawing_spec

        params = _numeric_params(contract.feature_params)
        bbox_dims = contract.keep_in_bbox_mm.dimensions
        sec_w = float(
            params.get("section_width_mm")
            or params.get("width")
            or (drawing_spec.width_mm if drawing_spec is not None else None)
            or bbox_dims[0]
            or 30.0
        )
        sec_h = float(
            params.get("section_height_mm")
            or params.get("depth")
            or (drawing_spec.height_mm if drawing_spec is not None else None)
            or bbox_dims[1]
            or 30.0
        )
        length_mm = float(
            params.get("length_mm")
            or params.get("distance")
            or (drawing_spec.extrude_mm if drawing_spec is not None else None)
            or params.get("height")
            or bbox_dims[2]
            or 100.0
        )
        for diagnostic in diagnostics:
            hints = diagnostic.get("recovery_hints")
            hints_map = hints if isinstance(hints, Mapping) else {}
            if diagnostic.get("code") == "L2_LINEAR_MASS":
                sw = hints_map.get("suggested_section_width_mm")
                sh = hints_map.get("suggested_section_height_mm")
                if _is_number(sw) and _is_number(sh) and float(sw) > 0.0 and float(sh) > 0.0:
                    sec_w = float(sw)
                    sec_h = float(sh)
                    if "width" in params and "depth" in params:
                        params["width"] = sec_w
                        params["depth"] = sec_h
                    continue
                scale = hints_map.get("linear_scale_factor")
                if _is_number(scale) and float(scale) > 0.0:
                    factor = float(scale)
                    sec_w = round(sec_w * factor, 4)
                    sec_h = round(sec_h * factor, 4)
                    if "width" in params and "depth" in params:
                        params["width"] = round(params["width"] * factor, 4)
                        params["depth"] = round(params["depth"] * factor, 4)
                    continue
            name = hints_map.get("parameter")
            suggested = hints_map.get("suggested_mm")
            if isinstance(name, str) and _is_number(suggested):
                params[name] = float(suggested)
                if name in {"distance", "length_mm", "height"}:
                    length_mm = float(suggested)
                continue
            limit = hints_map.get("limit_mm")
            if _is_number(limit) and name in {None, "distance", "length_mm", "height"}:
                length_mm = float(limit)
                params["length_mm"] = length_mm
                continue
            msg = str(diagnostic.get("message") or "").lower()
            if (
                diagnostic.get("layer") == "L3_design_contract"
                or "keep_in" in msg
                or "bbox" in msg
            ) and bbox_dims[2] > 0.0 and length_mm > bbox_dims[2]:
                length_mm = float(bbox_dims[2])
                params["length_mm"] = length_mm

        commands: list[dict[str, Any]] = [_design_contract_command(contract)]
        profile_code = contract.feature_params.get("profile_code") or (
            drawing_spec.profile_code if drawing_spec is not None else None
        )
        if isinstance(profile_code, str) and profile_code.strip():
            profiles_mod, _catalog_mod = _load_aicad_profile_modules()
            try:
                profile_cmds = profiles_mod.extrusion_profile_commands(
                    profile_code.strip(),
                    length_mm,
                    sketch_id="profile_sk",
                    body_id="profile_body",
                )
                commands.extend(profile_cmds)
                return commands
            except KeyError:
                pass

        if self.reference_images:
            prompt_text = intent or contract.notes or contract.summary
            sheet_analysis, drawing_kind = assess_reference_drawings(
                self.reference_images,
                prompt=prompt_text,
            )
            has_explicit_crop = drawing_spec is not None and drawing_spec.crop_box_norm is not None
            if (
                drawing_kind in {"multiview_part_drawing", "assembly_drawing"}
                and not has_explicit_crop
            ):
                if attempt == 0 or self.last_multiview_spec is None:
                    self.last_multiview_spec = extract_multiview_drawing_spec(
                        self.reference_images,
                        prompt=prompt_text,
                        llm_client=self.llm_client,
                        sheet_analysis=sheet_analysis,
                    )
                mv = self.last_multiview_spec
                if mv.reconstructability == "under_constrained_refuse":
                    missing = "; ".join(mv.missing_constraints) or (
                        "2D drawing defers undimensioned geometry to 3D master data or lacks sub-part dimensions."
                    )
                    raise SemanticCommandError(
                        f"Refusing 3D reconstruction of under-constrained {mv.drawing_kind}: {missing}",
                        code="E422_UNDERCONSTRAINED_DRAWING",
                        recovery_hints={
                            "drawing_kind": mv.drawing_kind,
                            "reconstructability": mv.reconstructability,
                            "requires_3d_master_data": mv.requires_3d_master_data,
                            "missing_constraints": list(mv.missing_constraints),
                            "sheet_analysis": mv.sheet_analysis,
                        },
                    )
                paper = (sheet_analysis.paper_format if sheet_analysis else None) or "drawing sheet"
                regions = len(sheet_analysis.view_regions) if sheet_analysis else 0
                raise SemanticCommandError(
                    f"Detected {mv.drawing_kind} ({paper}, {regions} view ROI(s)); offline single-section "
                    "raster tracing cannot reconstruct multi-view 3D parts without tracing sheet borders. "
                    "Configure a multimodal VLM provider (`openai`/`gemini`) or supply an explicit cross-section crop.",
                    code="E422_MULTIVIEW_REQUIRES_VLM",
                    recovery_hints={
                        "drawing_kind": mv.drawing_kind,
                        "reconstructability": mv.reconstructability,
                        "view_region_count": regions,
                        "sheet_analysis": mv.sheet_analysis,
                    },
                )

            img_source = self._image_source(self.reference_images[0])
            if img_source is not None:
                _profiles_mod, catalog_mod = _load_aicad_profile_modules()
                crop_box_px = (
                    crop_box_norm_to_px(drawing_spec.crop_box_norm, self.reference_images[0])
                    if drawing_spec is not None and drawing_spec.crop_box_norm is not None
                    else None
                )
                if (
                    crop_box_px is None
                    and drawing_spec is not None
                    and drawing_spec.crop_box_norm is not None
                ):
                    crop_box_px = crop_box_norm_to_px(drawing_spec.crop_box_norm, img_source)
                if crop_box_px is not None:
                    vec = catalog_mod.vectorize_cross_section_image(
                        img_source,
                        width_mm=sec_w,
                        height_mm=sec_h,
                        crop_box=crop_box_px,
                    )
                    img_cmds = vec.to_commands(
                        extrude_mm=length_mm,
                        sketch_id="profile_sk",
                        body_id="profile_body",
                    )
                else:
                    img_cmds = catalog_mod.load_image_profile_commands(
                        img_source,
                        width_mm=sec_w,
                        height_mm=sec_h,
                        extrude_mm=length_mm,
                        sketch_id="profile_sk",
                        body_id="profile_body",
                    )
                commands.extend(img_cmds)
                return commands

        if isinstance(profile_code, str) and profile_code.strip() and not (
            {"width", "depth", "height"} <= set(params)
        ):
            params.setdefault("width", sec_w)
            params.setdefault("depth", sec_h)
            params.setdefault("height", length_mm)

        for name in sorted(params):
            commands.append(_upsert_length(name, params[name]))
        if {"width", "depth", "height"} <= set(params):
            raw_origin = contract.feature_params.get("origin_mm")
            if (
                isinstance(raw_origin, Sequence)
                and not isinstance(raw_origin, (str, bytes))
                and len(raw_origin) == 3
                and all(_is_number(v) and math.isfinite(float(v)) for v in raw_origin)
            ):
                origin_mm = [float(v) for v in raw_origin]
            else:
                cx, cy, _ = contract.keep_in_bbox_mm.center
                origin_mm = [
                    round(cx - float(params["width"]) * 0.5, 6),
                    round(cy - float(params["depth"]) * 0.5, 6),
                    round(float(contract.keep_in_bbox_mm.min[2]), 6),
                ]
            commands.append(
                {
                    "command": "create_primitive_box",
                    "args": {
                        "node_id": "body",
                        "name": contract.part_name,
                        "width": dim_param("width"),
                        "depth": dim_param("depth"),
                        "height": dim_param("height"),
                        "origin_mm": origin_mm,
                    },
                }
            )
        return commands

    def plan_local_edit(
        self,
        *,
        target: str,
        instruction: str,
        context: Mapping[str, Any],
        diagnostics: Sequence[Mapping[str, Any]],
        attempt: int,
    ) -> list[dict[str, Any]]:
        del attempt
        commands: list[dict[str, Any]] = []
        allowed = set(context.get("editable_node_ids") or [])
        allowed_params = set(context.get("allowed_parameters") or [])
        param_values = _current_param_values_mm(context)
        emitted_params: set[str] = set()
        recreated_holes: set[str] = set()

        thicken = _THICKEN_RE.search(instruction)
        if thicken is not None:
            delta = float(thicken.group(1))
            param_name, current = _thickness_parameter(context)
            suggested = _suggested_override(diagnostics, param_name)
            if param_name is not None and current is not None:
                updated = suggested if suggested is not None else current + delta
                commands.append(_upsert_length(param_name, updated))
                emitted_params.add(param_name)

        hole_change = _HOLE_CHANGE_RE.search(instruction)
        if hole_change is not None:
            designation = f"M{hole_change.group(2)}"
            kind_word = hole_change.group(3).lower()
            standard = (
                "iso4762_counterbore"
                if kind_word in {"counterbore", "cbore", "锪平"}
                else "iso10642_countersink"
            )
            solid = _body_solid(context, target, allowed)
            for hole_id in sorted(node for node in allowed if _feature_of(node, context) in _HOLE_FEATURES):
                recreated_holes.add(hole_id)
                commands.append({"command": "delete_node", "args": {"node_id": hole_id}})
                commands.append(
                    {
                        "command": "create_hole",
                        "args": {
                            "node_id": f"{hole_id}_edited",
                            "name": f"{designation} hole",
                            "solid": solid or focus_node_from_target(target),
                            "definition": {
                                "hole": "standard",
                                "standard": standard,
                                "designation": designation,
                                "depth": {"kind": "through_all"},
                            },
                        },
                    }
                )

        edit_intent = parse_parametric_edit_intent(instruction)
        has_length_intent = (
            edit_intent["length_delta_mm"] is not None or edit_intent["length_set_mm"] is not None
        )
        has_hole_intent = (
            edit_intent["hole_diameter_delta_mm"] is not None
            or edit_intent["hole_diameter_set_mm"] is not None
        )

        if has_length_intent:
            commands.extend(
                _plan_extrude_length_edits(
                    context=context,
                    allowed=allowed,
                    allowed_params=allowed_params,
                    param_values=param_values,
                    emitted_params=emitted_params,
                    length_delta_mm=edit_intent["length_delta_mm"],
                    length_set_mm=edit_intent["length_set_mm"],
                )
            )
        elif not commands:
            extrude_edit = _EXTRUDE_LEN_EDIT_RE.search(instruction)
            if extrude_edit is not None:
                commands.extend(
                    _plan_extrude_length_edits(
                        context=context,
                        allowed=allowed,
                        allowed_params=allowed_params,
                        param_values=param_values,
                        emitted_params=emitted_params,
                        length_delta_mm=None,
                        length_set_mm=float(extrude_edit.group(1)),
                    )
                )

        if has_hole_intent:
            commands.extend(
                _plan_hole_diameter_edits(
                    context=context,
                    allowed=allowed,
                    allowed_params=allowed_params,
                    param_values=param_values,
                    emitted_params=emitted_params,
                    recreated_holes=recreated_holes,
                    hole_diameter_delta_mm=edit_intent["hole_diameter_delta_mm"],
                    hole_diameter_set_mm=edit_intent["hole_diameter_set_mm"],
                )
            )

        if not commands:
            raise SemanticCommandError(
                "the local edit instruction did not resolve to a parameter, extrusion distance, "
                "or hole change inside the sliced neighborhood"
            )
        return commands


class EngineeringSemanticAgent:
    """Runs Mode A and Mode B against one ``RuntimeToolClient``."""

    def __init__(
        self,
        client: RuntimeToolClient,
        *,
        planner: SemanticPlanner | None = None,
        max_repairs: int = 3,
        session_id: str = "session",
        preview_branch: str | None = None,
        progress_callback: Callable[[dict[str, Any]], None] | None = None,
        context_record: ContextAssetRecord | None = None,
        interference_checker: Callable[[], ExternalInterferenceVerdict | None] | None = None,
        visual_reviewer: Callable[[VerificationReport], VisualReviewResult | None] | None = None,
    ) -> None:
        if isinstance(max_repairs, bool) or not isinstance(max_repairs, int) or max_repairs < 0:
            raise ValueError("max_repairs must be an integer >= 0")
        self.client = client
        self.planner: SemanticPlanner = planner if planner is not None else HeuristicSemanticPlanner()
        self.max_repairs = max_repairs
        self.session_id = session_id
        self.preview_branch = preview_branch or preview_branch_name(session_id)
        self.progress_callback = progress_callback
        self.context_record = context_record
        self.interference_checker = interference_checker
        self.visual_reviewer = visual_reviewer
        self._last_visual: VisualReviewResult | None = None
        self._last_interference_status: str | None = None
        self._last_intent: str = ""
        self._last_commands: list[dict[str, Any]] = []

    def create_part(self, contract: DesignContract, intent: str = "") -> CreationResult:
        """Mode A: validate a command batch, apply it on a preview branch, verify, repair on FAIL."""
        self._last_visual = None
        self._last_interference_status = None
        self._last_intent = intent
        self._last_commands = []
        contract = self._prepare_contract(contract)
        contract.assert_valid()
        intent = self._planner_intent(intent)
        branch = self.preview_branch
        revision = self._initial_revision()
        base_revision = revision
        diagnostics: list[dict[str, Any]] = []
        commands: list[dict[str, Any]] = []
        report: VerificationReport | None = None
        repairs = 0
        attempts = 0
        try:
            for attempt in range(self.max_repairs + 1):
                attempts = attempt + 1
                self._emit(
                    "semantic_plan",
                    f"Planning creation batch attempt {attempts}",
                    attempt=attempts,
                    mode="create",
                )
                commands = ensure_full_design_contract_commands(
                    validate_semantic_batch(
                        self.planner.plan_creation(
                            contract,
                            intent,
                            diagnostics=diagnostics,
                            attempt=attempt,
                        )
                    ),
                    contract,
                )
                self._last_commands = commands
                try:
                    outcome, revision = self._apply_with_revision_retry(commands, revision, branch)
                except RuntimeToolError as exc:
                    if not _is_recoverable_apply_error(exc):
                        raise
                    diag = _diagnostic_from_runtime_error(exc)
                    diagnostics = [diag]
                    if attempt < self.max_repairs:
                        repairs += 1
                        continue
                    return self._annotate(
                        CreationResult(
                            commands=commands,
                            branch=branch,
                            revision=revision,
                            report=report,
                            attempts=attempts,
                            repairs=repairs,
                            overall_status="FAIL",
                            diagnostics=diagnostics,
                            error_code=exc.code,
                            error_message=str(exc),
                        )
                    )
                self.client.checkout_branch(branch)
                report = self._post_verify(
                    self._verify(contract),
                    loads_declared=bool(contract.loads),
                )
                self._emit(
                    "semantic_verified",
                    f"Creation verification {report.overall_status}",
                    overall_status=report.overall_status,
                    mode="create",
                )
                diagnostics = diagnostics_from_report(report)
                if diagnostics and attempt < self.max_repairs:
                    repairs += 1
                    if isinstance(
                        getattr(self.client, "transport", None),
                        (SubprocessCliTransport, DaemonBackedCliTransport),
                    ):
                        try:
                            self.client.rollback_branch(branch, to_seq=base_revision)
                            revision = base_revision
                        except RuntimeToolError:
                            revision = outcome.revision
                    else:
                        revision = outcome.revision
                    continue
                revision = outcome.revision
                break
        except RuntimeToolError as exc:
            return self._annotate(
                CreationResult(
                    commands=commands,
                    branch=branch,
                    revision=revision,
                    report=report,
                    attempts=attempts,
                    repairs=repairs,
                    overall_status="UNKNOWN",
                    diagnostics=diagnostics,
                    error_code=exc.code,
                    error_message=str(exc),
                )
            )
        except SemanticCommandError as exc:
            err_diagnostics = list(diagnostics)
            if not err_diagnostics:
                diag_entry: dict[str, Any] = {
                    "code": exc.code,
                    "message": str(exc),
                }
                if exc.recovery_hints:
                    diag_entry["recovery_hints"] = dict(exc.recovery_hints)
                err_diagnostics.append(diag_entry)
            return self._annotate(
                CreationResult(
                    commands=commands,
                    branch=branch,
                    revision=revision,
                    report=report,
                    attempts=attempts,
                    repairs=repairs,
                    overall_status="FAIL",
                    diagnostics=err_diagnostics,
                    error_code=exc.code,
                    error_message=str(exc),
                )
            )
        status: TriVerdict = report.overall_status if report is not None and report.overall_status else "UNKNOWN"
        return self._annotate(
            CreationResult(
                commands=commands,
                branch=branch,
                revision=revision,
                report=report,
                attempts=attempts,
                repairs=repairs,
                overall_status=status,
                diagnostics=diagnostics,
            )
        )

    def edit_local(
        self,
        target: str,
        instruction: str,
        *,
        document_graph: Mapping[str, Any] | None = None,
        upstream_depth: int = 1,
        downstream_depth: int = 1,
        loads_declared: bool = False,
    ) -> ChangePreviewPayload:
        """Mode B: slice the target, edit only that neighborhood, and return a preview."""
        self._last_visual = None
        self._last_interference_status = None
        branch = self.preview_branch
        commands: list[dict[str, Any]] = []
        report: VerificationReport | None = None
        revision: int | None = None
        expected: int | None = None
        repairs = 0
        context: dict[str, Any] = {}
        original_branch: str | None = None
        checked_out_preview = False
        payload: ChangePreviewPayload | None = None
        restore_error: RuntimeToolError | None = None
        try:
            if not target.strip():
                raise SemanticCommandError("a TopoRef or feature node id is required")
            if not instruction.strip():
                raise SemanticCommandError("a local edit instruction is required")
            status = self.client.session_status()
            original_branch = status.active_branch
            summary_payload = self.client.query_summary()
            focus = focus_node_from_target(target)
            try:
                explanation = self.client.query_explain(focus)
            except RuntimeToolError as exc:
                if exc.code != "E404_NODE_NOT_FOUND":
                    raise
                explanation = {"query": "explain", "target": focus, "explanation": None}
            sliced = slice_context(
                document_graph if document_graph is not None else self.client.project_path,
                [focus],
                client=None if document_graph is not None else self.client,
                upstream_depth=upstream_depth,
                downstream_depth=downstream_depth,
            )
            context = _assemble_context(
                target=target,
                focus=focus,
                summary_payload=summary_payload,
                explanation=explanation,
                sliced=sliced,
                instruction=instruction,
            )
            before_ids = _outline_ids(summary_payload)
            before_merkle = _merkle_map(summary_payload)
            assembly_ids = {
                str(entry["node_id"])
                for entry in _outline(summary_payload)
                if entry.get("node_id")
                and entry.get("feature") in {"component_instance", "mate_constraint"}
            }
            before_assembly = _assembly_snapshot(self.client, focus) if assembly_ids else {}
            context = self._prepare_edit_context(context)
            allowed = set(context["editable_node_ids"])
            allowed_params = set(context["allowed_parameters"])
            full_params = _parameter_names(summary_payload)
            expected = status.revision
            revision = expected
            diagnostics: list[dict[str, Any]] = []
            outcome: ApplyOutcome | None = None
            planner_instruction = instruction
            for attempt in range(self.max_repairs + 1):
                self._emit(
                    "semantic_plan",
                    f"Planning local edit attempt {attempt + 1}",
                    attempt=attempt + 1,
                    mode="local_edit",
                )
                commands = validate_semantic_batch(
                    self.planner.plan_local_edit(
                        target=target,
                        instruction=planner_instruction,
                        context=context,
                        diagnostics=diagnostics,
                        attempt=attempt,
                    )
                )
                _assert_local_batch(
                    commands,
                    document_node_ids=before_ids,
                    allowed_node_ids=allowed,
                    document_parameters=full_params,
                    allowed_parameters=allowed_params,
                )
                try:
                    outcome, revision = self._apply_with_revision_retry(commands, revision, branch)
                except RuntimeToolError as exc:
                    if not _is_recoverable_apply_error(exc):
                        raise
                    diag = _diagnostic_from_runtime_error(exc)
                    diagnostics = [diag]
                    if attempt < self.max_repairs:
                        repairs += 1
                        continue
                    payload = self._annotate(
                        _failed_preview(
                            instruction=instruction,
                            commands=commands,
                            branch=branch,
                            revision=revision,
                            expected_revision=expected,
                            report=report,
                            repairs=repairs,
                            code=exc.code,
                            message=str(exc),
                            verdict="FAIL",
                        )
                    )
                    break
                self.client.checkout_branch(branch)
                checked_out_preview = True
                report = self._post_verify(
                    self._verify_loads(
                        summary_payload,
                        loads_declared=loads_declared,
                    ),
                    loads_declared=loads_declared or _summary_declares_loads(summary_payload),
                )
                self._emit(
                    "semantic_verified",
                    f"Local edit verification {report.overall_status}",
                    overall_status=report.overall_status,
                    mode="local_edit",
                )
                diagnostics = diagnostics_from_report(report)
                if diagnostics and attempt < self.max_repairs:
                    repairs += 1
                    revision = outcome.revision
                    continue
                revision = outcome.revision
                break
            if payload is None:
                after_summary = self.client.query_summary()
                touched = _referenced_existing(commands, before_ids)
                if any(_parameter_refs(cmd) for cmd in commands):
                    touched |= allowed & before_ids
                if outcome is not None and before_assembly and focus not in outcome.deleted_nodes:
                    modified = set(outcome.modified_nodes)
                    after_merkle = _merkle_map(after_summary)
                    changed_assembly = {
                        node_id for node_id in assembly_ids & set(_graph_node_ids(before_assembly))
                        if before_merkle.get(node_id) != after_merkle.get(node_id)
                    }
                    if touched & modified and changed_assembly:
                        stable_inputs = {
                            node_id for node_id, digest in before_merkle.items()
                            if after_merkle.get(node_id) == digest
                        }
                        touched |= _unchanged_assembly_dependents(
                            before_assembly,
                            _assembly_snapshot(self.client, focus),
                            changed_assembly - modified - set(outcome.deleted_nodes),
                            touched & modified,
                            stable_inputs,
                        )
                payload = self._annotate(
                    _preview_from_apply(
                        instruction=instruction,
                        commands=commands,
                        outcome=outcome,
                        report=report,
                        branch=branch,
                        expected_revision=expected,
                        before_ids=before_ids,
                        before_merkle=before_merkle,
                        after_summary=after_summary,
                        referenced=touched,
                        repairs=repairs,
                    )
                )
        except RuntimeToolError as exc:
            payload = self._annotate(
                _failed_preview(
                    instruction=instruction,
                    commands=commands,
                    branch=branch,
                    revision=revision,
                    expected_revision=expected,
                    report=report,
                    repairs=repairs,
                    code=exc.code,
                    message=str(exc),
                    verdict="UNKNOWN",
                )
            )
        except SemanticCommandError as exc:
            payload = self._annotate(
                _failed_preview(
                    instruction=instruction,
                    commands=commands,
                    branch=branch,
                    revision=revision,
                    expected_revision=expected,
                    report=report,
                    repairs=repairs,
                    code=exc.code,
                    message=str(exc),
                    verdict="FAIL",
                )
            )
        finally:
            pending_error = sys.exc_info()[1]
            if checked_out_preview and original_branch and original_branch != branch:
                try:
                    self.client.checkout_branch(original_branch)
                except RuntimeToolError as exc:
                    message = f"failed to restore active branch {original_branch}: {exc}"
                    if pending_error is not None:
                        pending_error.add_note(message)
                    else:
                        restore_error = RuntimeToolError(message, code=exc.code or "E_IO")
        if payload is None:
            raise RuntimeToolError("local edit produced no preview", code="E_IO")
        if restore_error is not None:
            message = str(restore_error)
            if payload.error_message:
                message = f"{payload.error_message}; {message}"
            return self._annotate(
                _failed_preview(
                    instruction=instruction,
                    commands=payload.commands,
                    branch=branch,
                    revision=payload.revision,
                    expected_revision=payload.expected_revision,
                    report=payload.report,
                    repairs=payload.repairs,
                    code=restore_error.code or "E_IO",
                    message=message,
                    verdict="FAIL",
                )
            )
        return payload

    def _prepare_contract(self, contract: DesignContract) -> DesignContract:
        record = self.context_record
        if record is None:
            return contract
        if contract.external_context is None:
            return merge_mating_contract(contract, record)
        return contract

    def _planner_intent(self, intent: str) -> str:
        if self.context_record is None:
            return intent
        hints = self.context_record.planner_alignment_hints
        parts = [
            f"{intent}\n\nTrusted mating hints (asset labels omitted):\n"
            f"{json.dumps(hints, ensure_ascii=False)}"
        ]
        roi_summary = getattr(self.context_record, "roi_digest_summary", None)
        if isinstance(roi_summary, Mapping):
            bounded = sanitize_roi_digest_summary(
                roi_summary,
                context_record=self.context_record,
                max_bytes=MAX_PLANNER_ROI_DIGEST_BYTES,
            )
            parts.append(
                "\n\nROI interface digest (<= 4 KB, sanitized):\n"
                + json.dumps(bounded, ensure_ascii=False, separators=(",", ":"))
            )
        return "".join(parts)

    def _prepare_edit_context(self, context: dict[str, Any]) -> dict[str, Any]:
        prepared = dict(context)
        if self.context_record is None:
            return prepared
        explanation = prepared.get("explanation")
        if not isinstance(explanation, dict):
            explanation = {"text": explanation} if isinstance(explanation, str) else {}
        else:
            explanation = dict(explanation)
        explanation["planner_alignment_hints"] = list(self.context_record.planner_alignment_hints)
        roi_summary = getattr(self.context_record, "roi_digest_summary", None)
        if isinstance(roi_summary, Mapping):
            bounded = sanitize_roi_digest_summary(
                roi_summary,
                context_record=self.context_record,
                max_bytes=MAX_PLANNER_ROI_DIGEST_BYTES,
            )
            explanation["roi_digest_summary"] = bounded
            prepared["roi_digest_summary"] = bounded
        prepared["explanation"] = explanation
        return prepared

    def _post_verify(
        self,
        report: VerificationReport,
        *,
        loads_declared: bool,
    ) -> VerificationReport:
        if self.interference_checker is not None:
            self._emit("interference_check", "Rechecking exact external interference")
            verdict = self.interference_checker()
            if verdict is not None:
                report = enforce_honest_verdict(
                    merge_external_interference(report, verdict),
                    loads_declared=loads_declared,
                )
                if verdict.kernel_identity.authoritative or verdict.status == "FAIL":
                    self._last_interference_status = verdict.status
                else:
                    self._last_interference_status = "UNKNOWN"
        if self.visual_reviewer is not None:
            self._emit("visual_review", "Reviewing offscreen semantic masks")
            visual = self.visual_reviewer(report)
            if visual is not None:
                self._last_visual = visual
                report = attach_visual_assist(report, visual)
        return report

    def _emit(self, stage: str, message: str, **extra: Any) -> None:
        if self.progress_callback is None:
            return
        event: dict[str, Any] = {"event": "progress", "stage": stage, "message": message}
        event.update(extra)
        self.progress_callback(event)

    def _annotate(self, result: CreationResult | ChangePreviewPayload) -> CreationResult | ChangePreviewPayload:
        if self._last_visual is not None:
            visual = self._last_visual.to_dict()
            visual["advisory_only"] = True
            visual["geometric_override"] = False
            result.visual_review = visual
        result.interference_status = self._last_interference_status
        if self.context_record is not None:
            result.untrusted_asset_labels = [
                label.to_dict() for label in self.context_record.untrusted_asset_labels
            ]
        return result

    def _resolve_expected_linear_mass_kg_per_m(self, contract: DesignContract) -> float | None:
        raw = contract.feature_params.get("linear_mass_kg_per_m")
        if _is_number(raw) and float(raw) > 0.0:
            return float(raw)
        drawing_spec = getattr(self.planner, "last_drawing_spec", None)
        spec_mass = getattr(drawing_spec, "linear_mass_kg_per_m", None)
        if _is_number(spec_mass) and float(spec_mass) > 0.0:
            return float(spec_mass)
        combined = "\n".join(
            part for part in (contract.notes, contract.summary, self._last_intent) if part
        )
        if combined.strip():
            hints = extract_drawing_spec_hints(combined)
            hint_mass = hints.get("linear_mass_kg_per_m")
            if _is_number(hint_mass) and float(hint_mass) > 0.0:
                return float(hint_mass)
        return None

    def _resolve_extrude_length_mm(
        self,
        contract: DesignContract,
        solids: Mapping[str, Any] | None,
    ) -> float | None:
        if isinstance(solids, Mapping):
            bmin = solids.get("bbox_min")
            bmax = solids.get("bbox_max")
            if (
                isinstance(bmin, Sequence)
                and isinstance(bmax, Sequence)
                and len(bmin) == 3
                and len(bmax) == 3
                and all(_is_number(v) for v in (*bmin, *bmax))
            ):
                z_span = float(bmax[2]) - float(bmin[2])
                if z_span > 0.0:
                    return z_span

        param_values: dict[str, float] = {}
        for cmd in self._last_commands:
            if cmd.get("command") == "upsert_parameter":
                args = cmd.get("args", {})
                pname = args.get("name")
                val_mm = _quantity_mm(args.get("value"))
                if isinstance(pname, str) and val_mm is not None and val_mm > 0.0:
                    param_values[pname] = val_mm
        for cmd in self._last_commands:
            cname = cmd.get("command")
            args = cmd.get("args", {})
            dim_input = (
                args.get("distance")
                if cname == "extrude_sketch"
                else (args.get("height") if cname == "create_primitive_box" else None)
            )
            if isinstance(dim_input, Mapping):
                if dim_input.get("source") == "literal" and _is_number(dim_input.get("value")):
                    val = float(dim_input["value"])
                    if val > 0.0:
                        return val
                elif dim_input.get("source") == "param":
                    pid = dim_input.get("param_id")
                    if isinstance(pid, str) and pid in param_values:
                        return param_values[pid]

        for key in ("length_mm", "extrude_mm", "distance", "height"):
            val = contract.feature_params.get(key)
            if _is_number(val) and float(val) > 0.0:
                return float(val)
        z_dim = float(contract.keep_in_bbox_mm.dimensions[2])
        return z_dim if z_dim > 0.0 else None

    def _build_linear_mass_check(
        self,
        contract: DesignContract,
        solids: Mapping[str, Any] | None,
    ) -> VerificationCheck | None:
        expected_mass = self._resolve_expected_linear_mass_kg_per_m(contract)
        if expected_mass is None:
            return None

        solid_volume_mm3: float | None = None
        if isinstance(solids, Mapping):
            has_count = "output_count" in solids
            if not has_count or int(solids.get("output_count") or 0) > 0:
                raw_vol = solids.get("total_volume_mm3")
                if raw_vol is None:
                    raw_vol = solids.get("volume_mm3")
                if _is_number(raw_vol) and float(raw_vol) > 0.0:
                    solid_volume_mm3 = float(raw_vol)

        extrude_len_mm = self._resolve_extrude_length_mm(contract, solids)
        density_g_cm3 = _lookup_material_density_g_cm3(contract.material)

        if solid_volume_mm3 is None or extrude_len_mm is None or density_g_cm3 is None:
            return VerificationCheck(
                code="L2_LINEAR_MASS",
                layer="L2_interfaces_constraints",
                status="UNKNOWN",
                message=(
                    "Linear mass target declared "
                    f"({expected_mass:.4f} kg/m) but solid volume, extrude length, or material density is unavailable"
                ),
                evidence={
                    "expected_linear_mass_kg_per_m": expected_mass,
                    "solid_volume_mm3": solid_volume_mm3,
                    "extrude_length_mm": extrude_len_mm,
                    "density_g_cm3": density_g_cm3,
                },
            )

        actual_mass = (solid_volume_mm3 / extrude_len_mm) * density_g_cm3 * 1e-3
        rel_error = abs(actual_mass - expected_mass) / expected_mass
        tolerance = 0.18
        if rel_error > tolerance:
            area_scale = expected_mass / actual_mass if actual_mass > 0.0 else 1.0
            linear_scale = math.sqrt(area_scale) if area_scale > 0.0 else 1.0
            evidence: dict[str, Any] = {
                "expected_linear_mass_kg_per_m": round(expected_mass, 6),
                "actual_linear_mass_kg_per_m": round(actual_mass, 6),
                "relative_error": round(rel_error, 4),
                "tolerance": tolerance,
                "density_g_cm3": density_g_cm3,
                "extrude_length_mm": round(extrude_len_mm, 4),
                "solid_volume_mm3": round(solid_volume_mm3, 4),
                "area_scale_factor": round(area_scale, 6),
                "linear_scale_factor": round(linear_scale, 6),
                "action": "adjust_section_scale_or_holes",
                "repair": (
                    f"Actual linear mass {actual_mass:.4f} kg/m deviates {rel_error:.1%} from target "
                    f"{expected_mass:.4f} kg/m (limit {tolerance:.0%}). Scale cross-section dimensions by "
                    f"{linear_scale:.4f} or adjust wall thickness, inner holes, or crop_box ROI."
                ),
            }
            drawing_spec = getattr(self.planner, "last_drawing_spec", None)
            cur_w = contract.feature_params.get("section_width_mm") or contract.feature_params.get("width") or (
                getattr(drawing_spec, "width_mm", None)
            )
            cur_h = contract.feature_params.get("section_height_mm") or contract.feature_params.get("depth") or (
                getattr(drawing_spec, "height_mm", None)
            )
            if _is_number(cur_w) and _is_number(cur_h) and float(cur_w) > 0.0 and float(cur_h) > 0.0:
                evidence["suggested_section_width_mm"] = round(float(cur_w) * linear_scale, 4)
                evidence["suggested_section_height_mm"] = round(float(cur_h) * linear_scale, 4)
            return VerificationCheck(
                code="L2_LINEAR_MASS",
                layer="L2_interfaces_constraints",
                status="FAIL",
                message=(
                    f"linear mass {actual_mass:.4f} kg/m deviates {rel_error:.1%} from "
                    f"expected {expected_mass:.4f} kg/m (> {tolerance:.0%})"
                ),
                evidence=evidence,
            )

        return VerificationCheck(
            code="L2_LINEAR_MASS",
            layer="L2_interfaces_constraints",
            status="PASS",
            message=(
                f"linear mass {actual_mass:.4f} kg/m within {rel_error:.1%} of "
                f"expected {expected_mass:.4f} kg/m"
            ),
            evidence={
                "expected_linear_mass_kg_per_m": round(expected_mass, 6),
                "actual_linear_mass_kg_per_m": round(actual_mass, 6),
                "relative_error": round(rel_error, 4),
                "tolerance": tolerance,
                "density_g_cm3": density_g_cm3,
                "extrude_length_mm": round(extrude_len_mm, 4),
            },
        )

    def _build_profile_silhouette_check(
        self,
        contract: DesignContract,
    ) -> VerificationCheck | None:
        ref_images = getattr(self.planner, "reference_images", ())
        if not ref_images:
            return None
        sketch_cmd = next(
            (cmd for cmd in self._last_commands if cmd.get("command") == "create_sketch"),
            None,
        )
        if sketch_cmd is None:
            return None
        img_source = HeuristicSemanticPlanner._image_source(ref_images[0])
        pdf_ref = self._resolve_pdf_reference(ref_images[0])
        if img_source is None and pdf_ref is None:
            return None

        drawing_spec = getattr(self.planner, "last_drawing_spec", None)
        crop_box_px = (
            crop_box_norm_to_px(drawing_spec.crop_box_norm, ref_images[0])
            if drawing_spec is not None and drawing_spec.crop_box_norm is not None
            else None
        )
        sheet_analysis, drawing_kind = assess_reference_drawings(
            ref_images,
            prompt=contract.notes or contract.summary or self._last_intent,
        )
        rendered_views = contract.feature_params.get("rendered_views") or getattr(self, "last_rendered_views", None)
        if crop_box_px is None and (
            drawing_kind in {"multiview_part_drawing", "assembly_drawing"} or bool(rendered_views)
        ):
            hlr_check = self._build_multiview_hlr_vector_check(
                img_source=img_source,
                pdf_ref=pdf_ref,
                sheet_analysis=sheet_analysis,
                contract=contract,
            )
            if hlr_check is not None:
                return hlr_check
            if drawing_kind in {"multiview_part_drawing", "assembly_drawing"}:
                return VerificationCheck(
                    code="L2_MULTIVIEW_SILHOUETTE",
                    layer="L2_interfaces_constraints",
                    status="UNKNOWN",
                    message=(
                        "Single-section 2D silhouette IoU is skipped for multi-view engineering drawings "
                        "to prevent false PASS against sheet borders or title blocks."
                    ),
                    evidence={
                        "drawing_kind": drawing_kind,
                        "has_sheet_border": sheet_analysis.has_sheet_border if sheet_analysis else False,
                        "has_title_block": sheet_analysis.has_title_block if sheet_analysis else False,
                        "view_region_count": len(sheet_analysis.view_regions) if sheet_analysis else 0,
                    },
                )

        if img_source is None:
            return None

        try:
            _ensure_aicad_sdk_on_path()
            from aicad.profile_verify import verify_profile_fidelity  # type: ignore[import-not-found]
        except ImportError:
            return None

        width_mm = contract.feature_params.get("section_width_mm") or getattr(drawing_spec, "width_mm", None)
        height_mm = contract.feature_params.get("section_height_mm") or getattr(drawing_spec, "height_mm", None)

        try:
            sig = inspect.signature(verify_profile_fidelity)
            kwargs: dict[str, Any] = {}
            candidate_args: dict[str, Any] = {
                "profile_or_commands": self._last_commands,
                "reference_image": img_source,
                "image_source": img_source,
                "image": img_source,
                "image_path": img_source if isinstance(img_source, (str, Path)) else None,
                "sketch_command": sketch_cmd,
                "sketch": sketch_cmd.get("args"),
                "commands": self._last_commands,
                "width_mm": float(width_mm) if _is_number(width_mm) else None,
                "height_mm": float(height_mm) if _is_number(height_mm) else None,
                "material_density_g_cm3": _lookup_material_density_g_cm3(contract.material),
                "crop_box": crop_box_px,
            }
            for param_name in sig.parameters:
                val = candidate_args.get(param_name)
                if val is not None:
                    kwargs[param_name] = val
            result = verify_profile_fidelity(**kwargs)
        except Exception:
            return None

        if result is None:
            return None
        if isinstance(result, Mapping):
            passed = result.get("passed")
            if passed is None and isinstance(result.get("status"), str):
                passed = result["status"].strip().upper() == "PASS"
            iou = result.get("iou")
            if iou is None:
                iou = result.get("silhouette_iou")
            hints_val = result.get("hints")
            hints_msg = (
                "; ".join(str(h) for h in hints_val)
                if isinstance(hints_val, Sequence) and not isinstance(hints_val, (str, bytes))
                else ""
            )
            summary = str(result.get("summary") or result.get("message") or hints_msg or "")
        else:
            passed = getattr(result, "passed", None)
            if passed is None:
                status_val = getattr(result, "status", None)
                if isinstance(status_val, str):
                    passed = status_val.strip().upper() == "PASS"
            iou = getattr(result, "iou", None)
            if iou is None:
                iou = getattr(result, "silhouette_iou", None)
            hints_val = getattr(result, "hints", None)
            hints_msg = (
                "; ".join(str(h) for h in hints_val)
                if isinstance(hints_val, Sequence) and not isinstance(hints_val, (str, bytes))
                else ""
            )
            summary = str(getattr(result, "summary", "") or getattr(result, "message", "") or hints_msg or "")
        if passed is None:
            return None

        evidence: dict[str, Any] = {"advisory": False}
        if _is_number(iou):
            evidence["iou"] = round(float(iou), 4)
        if not bool(passed):
            evidence["repair"] = (
                "Generated sketch silhouette does not match reference cross-section image; "
                "refine outer contour, corner fillets, or inner hole loops."
            )
            return VerificationCheck(
                code="L2_PROFILE_SILHOUETTE",
                layer="L2_interfaces_constraints",
                status="FAIL",
                message=summary or "profile silhouette IoU check failed",
                evidence=evidence,
            )
        return VerificationCheck(
            code="L2_PROFILE_SILHOUETTE",
            layer="L2_interfaces_constraints",
            status="PASS",
            message=summary or "profile silhouette IoU check passed",
            evidence=evidence,
        )

    @staticmethod
    def _resolve_pdf_reference(img: Any) -> Path | None:
        if isinstance(img, (str, Path)):
            p = Path(img)
            return p if str(p).lower().endswith(".pdf") and p.is_file() else None
        if isinstance(img, Mapping):
            for key in ("source_path", "path"):
                val = img.get(key)
                if isinstance(val, (str, Path)) and str(val).lower().endswith(".pdf"):
                    p = Path(val)
                    if p.is_file():
                        return p
            return None
        for attr in ("source_path", "path"):
            val = getattr(img, attr, None)
            if isinstance(val, (str, Path)) and str(val).lower().endswith(".pdf"):
                p = Path(val)
                if p.is_file():
                    return p
        return None

    def _build_multiview_hlr_vector_check(
        self,
        *,
        img_source: Any,
        sheet_analysis: Any,
        contract: DesignContract,
        pdf_ref: Path | bytes | None = None,
    ) -> VerificationCheck | None:
        rendered_views = contract.feature_params.get("rendered_views") or getattr(self, "last_rendered_views", None)
        if not isinstance(rendered_views, Mapping) or not rendered_views:
            return None

        pdf_src: Path | bytes | None = pdf_ref
        if pdf_src is None:
            if isinstance(img_source, (bytes, bytearray)):
                from .drawing_pdf import is_pdf_bytes

                if is_pdf_bytes(img_source):
                    pdf_src = bytes(img_source)
            elif isinstance(img_source, (str, Path)) and str(img_source).lower().endswith(".pdf"):
                pdf_src = Path(img_source)
        if pdf_src is None:
            return None

        from .geometry_audit import compare_hlr_to_pdf_vectors, parse_hlr_svg_segments
        from .pdf_vector_extract import extract_pdf_vector_document

        vec_doc = extract_pdf_vector_document(
            pdf_src,
            view_regions=getattr(sheet_analysis, "view_regions", None),
        )
        if vec_doc is None or not vec_doc.view_clusters:
            return None

        best_check: VerificationCheck | None = None
        for view_key in ("front", "top", "right"):
            svg_val = rendered_views.get(view_key)
            if svg_val is None:
                continue
            hlr_segs = parse_hlr_svg_segments(Path(svg_val) if isinstance(svg_val, (str, Path)) and "<svg" not in str(svg_val) else str(svg_val))
            if not hlr_segs:
                continue
            pdf_segs = vec_doc.view_clusters[0].visible_segments
            for vc in vec_doc.view_clusters:
                if view_key in vc.view_id.lower() or view_key in vc.label.lower():
                    pdf_segs = vc.visible_segments
                    break
            tol = float(contract.feature_params.get("hlr_vector_tolerance", 0.08))
            chk = compare_hlr_to_pdf_vectors(pdf_segs, hlr_segs, view_name=view_key, tolerance=tol)
            if chk.status == "FAIL":
                return chk
            if best_check is None and chk.status == "PASS":
                best_check = chk
        return best_check

    def _build_step_dimension_audit_check(
        self,
        contract: DesignContract,
        solids: Mapping[str, Any] | None,
    ) -> VerificationCheck | None:
        raw_step = (
            solids.get("step_path")
            if isinstance(solids, Mapping) and solids.get("step_path")
            else contract.feature_params.get("step_path")
        )
        if not raw_step:
            return None
        step_path = Path(str(raw_step))
        if not step_path.is_file():
            return None

        from .geometry_audit import audit_step_against_targets, audit_step_bbox_and_holes
        from .multiview_verify import DimensionTarget

        raw_targets = contract.feature_params.get("dimension_targets")
        if isinstance(raw_targets, Sequence) and not isinstance(raw_targets, (str, bytes)):
            targets = [
                DimensionTarget(
                    label=str(item["label"]),
                    expected_mm=float(item["expected_mm"]),
                    measured_mm=float(item["measured_mm"]),
                    tolerance_mm=float(item.get("tolerance_mm", 0.2)),
                )
                for item in raw_targets
                if isinstance(item, Mapping)
                and "label" in item
                and "expected_mm" in item
                and "measured_mm" in item
            ]
            if targets:
                return audit_step_against_targets(step_path, targets)

        exp_bbox = contract.feature_params.get("expected_bbox_size_mm")
        exp_holes = contract.feature_params.get("expected_hole_diameters_mm") or ()
        if exp_bbox is not None or exp_holes:
            bbox_tuple = (
                tuple(None if v is None else float(v) for v in exp_bbox)
                if isinstance(exp_bbox, Sequence) and len(exp_bbox) == 3
                else None
            )
            hole_list = [float(d) for d in exp_holes]
            return audit_step_bbox_and_holes(
                step_path,
                expected_bbox_size_mm=bbox_tuple,  # type: ignore[arg-type]
                expected_hole_diameters_mm=hole_list,
                tolerance_mm=float(contract.feature_params.get("dimension_tolerance_mm", 0.2)),
            )
        return None

    def _build_part_mass_check(
        self,
        contract: DesignContract,
        solids: Mapping[str, Any] | None,
    ) -> VerificationCheck | None:
        raw_target = contract.feature_params.get("target_mass_g")
        if raw_target is None:
            mv = getattr(self.planner, "last_multiview_spec", None)
            raw_target = getattr(mv, "mass_g", None)
        if not (_is_number(raw_target) and float(raw_target) > 0.0):
            return None
        target_mass_g = float(raw_target)

        solid_volume_mm3: float | None = None
        if isinstance(solids, Mapping):
            has_count = "output_count" in solids
            if not has_count or int(solids.get("output_count") or 0) > 0:
                raw_vol = solids.get("total_volume_mm3")
                if raw_vol is None:
                    raw_vol = solids.get("volume_mm3")
                if _is_number(raw_vol) and float(raw_vol) > 0.0:
                    solid_volume_mm3 = float(raw_vol)

        density_g_cm3 = _lookup_material_density_g_cm3(contract.material)
        if solid_volume_mm3 is None or density_g_cm3 is None:
            return VerificationCheck(
                code="L2_PART_MASS",
                layer="L2_interfaces_constraints",
                status="UNKNOWN",
                message=(
                    f"Target part mass declared ({target_mass_g:.2f} g) but solid volume or "
                    "material density is unavailable"
                ),
                evidence={
                    "target_mass_g": target_mass_g,
                    "solid_volume_mm3": solid_volume_mm3,
                    "density_g_cm3": density_g_cm3,
                },
            )

        actual_mass_g = solid_volume_mm3 * density_g_cm3 * 1e-3
        rel_error = abs(actual_mass_g - target_mass_g) / target_mass_g
        tolerance = 0.15
        if rel_error > tolerance:
            linear_scale = (target_mass_g / actual_mass_g) ** (1.0 / 3.0) if actual_mass_g > 0.0 else 1.0
            return VerificationCheck(
                code="L2_PART_MASS",
                layer="L2_interfaces_constraints",
                status="FAIL",
                message=(
                    f"part mass {actual_mass_g:.2f} g deviates {rel_error:.1%} from "
                    f"expected {target_mass_g:.2f} g (> {tolerance:.0%})"
                ),
                evidence={
                    "target_mass_g": round(target_mass_g, 4),
                    "actual_mass_g": round(actual_mass_g, 4),
                    "relative_error": round(rel_error, 4),
                    "tolerance": tolerance,
                    "density_g_cm3": density_g_cm3,
                    "suggested_uniform_scale_factor": round(linear_scale, 4),
                },
            )
        return VerificationCheck(
            code="L2_PART_MASS",
            layer="L2_interfaces_constraints",
            status="PASS",
            message=(
                f"part mass {actual_mass_g:.2f} g within {rel_error:.1%} of "
                f"expected {target_mass_g:.2f} g"
            ),
            evidence={
                "target_mass_g": round(target_mass_g, 4),
                "actual_mass_g": round(actual_mass_g, 4),
                "relative_error": round(rel_error, 4),
                "tolerance": tolerance,
                "density_g_cm3": density_g_cm3,
            },
        )

    def _verify(self, contract: DesignContract) -> VerificationReport:
        payload = self.client.verify()
        report = report_from_verify_payload(payload)
        solids = payload.get("solids") if isinstance(payload, Mapping) else None
        extra_checks: list[VerificationCheck] = []
        bbox_check = verify_keep_in_bbox_check(
            contract,
            solids if isinstance(solids, Mapping) else None,
            report.checks,
        )
        if bbox_check is not None:
            extra_checks.append(bbox_check)

        mass_check = self._build_linear_mass_check(contract, solids if isinstance(solids, Mapping) else None)
        if mass_check is not None:
            extra_checks.append(mass_check)

        part_mass_check = self._build_part_mass_check(contract, solids if isinstance(solids, Mapping) else None)
        if part_mass_check is not None:
            extra_checks.append(part_mass_check)

        silhouette_check = self._build_profile_silhouette_check(contract)
        if silhouette_check is not None:
            extra_checks.append(silhouette_check)

        step_audit_check = self._build_step_dimension_audit_check(contract, solids if isinstance(solids, Mapping) else None)
        if step_audit_check is not None:
            extra_checks.append(step_audit_check)

        if extra_checks:
            checks = [*report.checks, *extra_checks]
            layers = dict(report.layers)
            if any(chk.status == "FAIL" for chk in extra_checks):
                layers["L2_interfaces_constraints"] = "FAIL"
            elif (
                any(chk.status == "UNKNOWN" for chk in extra_checks)
                and layers.get("L2_interfaces_constraints") == "PASS"
            ):
                layers["L2_interfaces_constraints"] = "UNKNOWN"
            overall = aggregate_tri_verdicts(layers.values())
            report = VerificationReport(
                schema_version=report.schema_version,
                overall_status=overall,
                kernel_identity=report.kernel_identity,
                layers=layers,
                checks=checks,
                summary=report.summary,
            )
        return enforce_honest_verdict(
            report,
            loads_declared=bool(contract.loads),
        )

    def _verify_loads(
        self,
        summary_payload: Mapping[str, Any],
        *,
        loads_declared: bool = False,
    ) -> VerificationReport:
        payload = self.client.verify()
        report = report_from_verify_payload(payload)
        declared = (
            loads_declared
            or _summary_declares_loads(summary_payload)
            or _report_declares_loads(report)
        )
        return enforce_honest_verdict(report, loads_declared=declared)

    def _initial_revision(self) -> int:
        try:
            return self.client.session_status().revision
        except RuntimeToolError as exc:
            if exc.code == "E_IO":
                return 0
            raise

    def _apply_with_revision_retry(
        self,
        commands: Sequence[Mapping[str, Any]],
        revision: int | None,
        branch: str,
    ) -> tuple[ApplyOutcome, int | None]:
        try:
            outcome = self.client.apply_commands(
                commands,
                expected_revision=revision,
                branch=branch,
            )
            return outcome, outcome.revision
        except RuntimeToolError as exc:
            if exc.code != "E409_REVISION_CONFLICT":
                raise
            refreshed = exc.actual_revision
            if refreshed is None or refreshed == revision:
                raise
            outcome = self.client.apply_commands(
                commands,
                expected_revision=refreshed,
                branch=branch,
            )
            return outcome, outcome.revision


def _positive_finite_float(value: Any) -> float | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        num = float(value)
        return num if math.isfinite(num) and num > 0.0 else None
    if isinstance(value, str):
        text = value.strip()
        if not text:
            return None
        try:
            num = float(text)
        except ValueError:
            return None
        return num if math.isfinite(num) and num > 0.0 else None
    return None


def _normalized_contract_material(contract: DesignContract) -> str | dict[str, Any] | None:
    if isinstance(contract.material, Mapping):
        name = str(contract.material.get("name", "")).strip()
        if not name:
            return None
        mat_obj: dict[str, Any] = {"name": name}
        for prop in ("yield_strength_mpa", "elastic_modulus_gpa", "density_g_cm3"):
            val = _positive_finite_float(contract.material.get(prop))
            if val is not None:
                mat_obj[prop] = val
        poisson = _positive_finite_float(contract.material.get("poissons_ratio"))
        if poisson is not None and poisson < 0.5:
            mat_obj["poissons_ratio"] = poisson
        return mat_obj
    name = contract.material_name.strip()
    return name if name else None


def _verification_specs(
    contract: DesignContract,
    key: str,
    serialized: str | None,
) -> str | None:
    specs = contract.feature_params.get(key)
    if not isinstance(specs, (list, tuple)):
        try:
            specs = json.loads(serialized) if serialized else []
        except ValueError:
            specs = None

    if key == "interfaces" and contract.interfaces:
        # The typed interface model carries the standard fields. Structured specs
        # can also supply selectors such as `target`, keyed by interface identity.
        extensions = {}
        if isinstance(specs, (list, tuple)):
            extensions = {
                spec["interface_id"]: spec
                for spec in specs
                if isinstance(spec, Mapping) and isinstance(spec.get("interface_id"), str)
            }
        specs = [
            {**extensions.get(iface.interface_id, {}), **iface.to_dict()}
            for iface in contract.interfaces
        ]

    if not isinstance(specs, (list, tuple)):
        return serialized  # Keep malformed specifications visible to the runtime verifier.
    if not specs:
        return None

    normalized = []
    for spec in specs:
        if isinstance(spec, Mapping):
            spec = dict(spec)
            tolerance = spec.get("tolerance")
            if isinstance(tolerance, str):
                try:
                    numeric = float(tolerance)
                except ValueError:
                    pass  # Retain fit designations such as H7.
                else:
                    if math.isfinite(numeric):
                        spec["tolerance"] = numeric
        normalized.append(spec)
    return json.dumps(normalized, ensure_ascii=False, allow_nan=False, separators=(",", ":"))


def _design_contract_command(
    contract: DesignContract,
    *,
    summary_override: str | None = None,
) -> dict[str, Any]:
    body: dict[str, Any] = {"part_name": contract.part_name}
    summary = (
        summary_override.strip()
        if isinstance(summary_override, str) and summary_override.strip()
        else (contract.summary or contract.notes)
    )
    if summary:
        body["summary"] = summary
    material = _normalized_contract_material(contract)
    if material is not None:
        body["material"] = material
    if contract.manufacturing_method:
        body["manufacturing_method"] = canonical_manufacturing_method(
            contract.manufacturing_method
        )

    attrs: dict[str, str] = {}
    if isinstance(contract.attributes, Mapping):
        for raw_key, raw_val in contract.attributes.items():
            key = str(raw_key).strip()
            if not key or raw_val is None:
                continue
            val = str(raw_val).strip()
            if val:
                attrs[key] = val

    length_unit = contract.length_unit.strip() or "mm"
    attrs["units"] = length_unit
    attrs["keep_in_bbox_mm"] = json.dumps(
        contract.keep_in_bbox_mm.to_dict(),
        ensure_ascii=False,
        separators=(",", ":"),
    )

    if contract.keep_out_zones:
        attrs["keep_out_zones"] = json.dumps(
            [zone.to_dict() for zone in contract.keep_out_zones],
            ensure_ascii=False,
            separators=(",", ":"),
        )
    else:
        attrs.pop("keep_out_zones", None)

    for key in ("interfaces", "mate_specs"):
        specs = _verification_specs(contract, key, attrs.get(key))
        if specs is None:
            attrs.pop(key, None)
        else:
            attrs[key] = specs

    if contract.loads:
        attrs["loads"] = json.dumps(
            [load.to_dict() for load in contract.loads],
            ensure_ascii=False,
            separators=(",", ":"),
        )
    else:
        attrs.pop("loads", None)

    if contract.dfm_constraints:
        attrs["dfm_constraints"] = json.dumps(
            dict(contract.dfm_constraints),
            ensure_ascii=False,
            separators=(",", ":"),
        )
    else:
        attrs.pop("dfm_constraints", None)

    min_wall = (
        _positive_finite_float(contract.feature_params.get("min_wall_thickness_mm"))
        or _positive_finite_float(contract.feature_params.get("min_wall_mm"))
        or _positive_finite_float(attrs.get("min_wall_thickness_mm"))
        or _positive_finite_float(attrs.get("min_wall_mm"))
    )
    if min_wall is not None and "min_wall_thickness_mm" not in contract.dfm_constraints:
        attrs["min_wall_thickness_mm"] = format(min_wall, ".16g")

    max_mass = (
        _positive_finite_float(contract.feature_params.get("max_mass_g"))
        or _positive_finite_float(attrs.get("max_mass_g"))
    )
    if max_mass is not None:
        attrs["max_mass_g"] = format(max_mass, ".16g")
        if isinstance(contract.material, Mapping):
            density = _positive_finite_float(contract.material.get("density_g_cm3"))
            if density is not None:
                attrs["material_density_g_cm3"] = format(density, ".16g")
    else:
        attrs.pop("max_mass_g", None)
        attrs.pop("material_density_g_cm3", None)

    if attrs:
        body["attributes"] = attrs
    return {"command": "set_design_contract", "args": {"contract": body}}


_CONTRACT_AUTHORITATIVE_ATTR_KEYS = frozenset(
    {
        "units",
        "keep_in_bbox_mm",
        "keep_in_bbox",
        "keep_out_zones",
        "interfaces",
        "mate_specs",
        "loads",
        "dfm_constraints",
        "min_wall_thickness_mm",
        "min_wall_mm",
        "max_mass_g",
        "material_density_g_cm3",
    }
)


def _merge_authoritative_loads_with_planner_regions(
    authoritative_loads_json: str,
    planner_loads_json: str,
) -> str:
    """Attach planner spatial ``region`` hints onto matching authoritative load_ids without altering load limits."""
    try:
        auth_loads = json.loads(authoritative_loads_json)
        planner_loads = json.loads(planner_loads_json)
    except Exception:
        return authoritative_loads_json
    if not isinstance(auth_loads, list) or not isinstance(planner_loads, list):
        return authoritative_loads_json
    planner_regions: dict[str, dict[str, Any]] = {}
    for entry in planner_loads:
        if isinstance(entry, Mapping):
            load_id = str(entry.get("load_id") or "").strip()
            region = entry.get("region")
            if load_id and isinstance(region, Mapping):
                planner_regions[load_id] = _json_copy(dict(region))
    if not planner_regions:
        return authoritative_loads_json
    updated: list[Any] = []
    changed = False
    for entry in auth_loads:
        if isinstance(entry, Mapping):
            item = dict(entry)
            load_id = str(item.get("load_id") or "").strip()
            if "region" not in item and load_id in planner_regions:
                item["region"] = planner_regions[load_id]
                changed = True
            updated.append(item)
        else:
            updated.append(entry)
    return (
        json.dumps(updated, ensure_ascii=False, separators=(",", ":"))
        if changed
        else authoritative_loads_json
    )


def ensure_full_design_contract_commands(
    commands: Sequence[Mapping[str, Any]],
    contract: DesignContract,
) -> list[dict[str, Any]]:
    """Ensure ``commands`` carries full authoritative ``set_design_contract`` attributes."""
    authoritative_cmd = _design_contract_command(contract)
    authoritative_body = authoritative_cmd["args"]["contract"]
    authoritative_attrs = dict(authoritative_body.get("attributes") or {})
    updated: list[dict[str, Any]] = []
    found_contract = False
    for cmd in commands:
        copied = _json_copy(dict(cmd))
        if copied.get("command") == "set_design_contract":
            found_contract = True
            args = copied.get("args")
            if not isinstance(args, dict):
                args = {}
                copied["args"] = args
            raw_body = args.get("contract")
            body = dict(raw_body) if isinstance(raw_body, Mapping) else {}
            body.pop("material_spec", None)
            body["part_name"] = authoritative_body["part_name"]
            if "summary" in authoritative_body:
                body["summary"] = authoritative_body["summary"]
            if "material" in authoritative_body:
                body["material"] = authoritative_body["material"]
            else:
                body.pop("material", None)
            if "manufacturing_method" in authoritative_body:
                body["manufacturing_method"] = authoritative_body["manufacturing_method"]
            else:
                body.pop("manufacturing_method", None)
            merged_attrs: dict[str, str] = {}
            if isinstance(body.get("attributes"), Mapping):
                for k, v in body["attributes"].items():
                    key = str(k).strip()
                    if (
                        key
                        and key not in _CONTRACT_AUTHORITATIVE_ATTR_KEYS
                        and v is not None
                        and str(v).strip()
                    ):
                        merged_attrs[key] = str(v)
            planner_raw_loads = (
                body.get("attributes", {}).get("loads")
                if isinstance(body.get("attributes"), Mapping)
                else None
            )
            for k, v in authoritative_attrs.items():
                merged_attrs[k] = v
            if isinstance(planner_raw_loads, str) and "loads" in merged_attrs:
                merged_attrs["loads"] = _merge_authoritative_loads_with_planner_regions(
                    merged_attrs["loads"],
                    planner_raw_loads,
                )
            if merged_attrs:
                body["attributes"] = merged_attrs
            else:
                body.pop("attributes", None)
            args["contract"] = body
        updated.append(copied)
    if not found_contract:
        updated.insert(0, authoritative_cmd)
    return updated


def verify_keep_in_bbox_check(
    contract: DesignContract | None,
    solids: Mapping[str, Any] | None,
    existing_checks: Sequence[VerificationCheck | Mapping[str, Any]] = (),
) -> VerificationCheck | None:
    """Verify evaluated solid coordinates fall inside ``contract.keep_in_bbox_mm``."""
    if contract is None:
        return None

    existing_bbox_check: VerificationCheck | Mapping[str, Any] | None = None
    for chk in existing_checks:
        code = chk.code if isinstance(chk, VerificationCheck) else chk.get("code")
        if str(code or "") == "L2_KEEP_IN_BBOX":
            existing_bbox_check = chk
            break

    existing_status: str | None = None
    if existing_bbox_check is not None:
        raw_status = (
            existing_bbox_check.status
            if isinstance(existing_bbox_check, VerificationCheck)
            else existing_bbox_check.get("status")
        )
        existing_status = str(raw_status or "").upper()
        if existing_status in {"FAIL", "UNKNOWN"}:
            return None

    has_solids = isinstance(solids, Mapping) and int(solids.get("output_count") or 0) > 0
    bmin = solids.get("bbox_min") if isinstance(solids, Mapping) else None
    bmax = solids.get("bbox_max") if isinstance(solids, Mapping) else None
    coords_valid = (
        isinstance(bmin, Sequence)
        and not isinstance(bmin, (str, bytes))
        and isinstance(bmax, Sequence)
        and not isinstance(bmax, (str, bytes))
        and len(bmin) == 3
        and len(bmax) == 3
        and all(_is_number(v) and math.isfinite(float(v)) for v in (*bmin, *bmax))
    )

    if not has_solids or not coords_valid:
        if existing_status == "PASS":
            return None
        return VerificationCheck(
            code="L2_KEEP_IN_BBOX",
            layer="L2_interfaces_constraints",
            status="UNKNOWN",
            message="evaluated solid bounding box is unavailable to verify keep_in_bbox_mm",
            evidence={"keep_in_bbox_mm": contract.keep_in_bbox_mm.to_dict()},
        )

    actual_bbox = BBox3D(
        min=[float(v) for v in bmin],  # type: ignore[union-attr]
        max=[float(v) for v in bmax],  # type: ignore[union-attr]
    )
    ok, violations = contract.keep_in_bbox_mm.contains(actual_bbox, tolerance=1e-4)
    if not ok:
        return VerificationCheck(
            code="L2_KEEP_IN_BBOX",
            layer="L2_interfaces_constraints",
            status="FAIL",
            message=(
                f"evaluated solid bounding box {actual_bbox.min}..{actual_bbox.max} "
                f"violates keep_in_bbox_mm {contract.keep_in_bbox_mm.min}..{contract.keep_in_bbox_mm.max}: "
                + "; ".join(violations)
            ),
            evidence={
                "parameter": "length_mm",
                "limit_mm": float(contract.keep_in_bbox_mm.dimensions[2]),
                "keep_in_bbox_mm": contract.keep_in_bbox_mm.to_dict(),
                "actual_bbox_mm": actual_bbox.to_dict(),
                "bbox_min": list(actual_bbox.min),
                "bbox_max": list(actual_bbox.max),
                "violations": violations,
            },
        )
    if existing_status == "PASS":
        return None
    return VerificationCheck(
        code="L2_KEEP_IN_BBOX",
        layer="L2_interfaces_constraints",
        status="PASS",
        message="evaluated solid bounding box is within keep_in_bbox_mm",
        evidence={
            "keep_in_bbox_mm": contract.keep_in_bbox_mm.to_dict(),
            "actual_bbox_mm": actual_bbox.to_dict(),
        },
    )


def _upsert_length(name: str, millimeters: float) -> dict[str, Any]:
    return {
        "command": "upsert_parameter",
        "args": {
            "name": name,
            "ir_type": "length",
            "value": length_mm_value(millimeters),
        },
    }


def _numeric_params(feature_params: Mapping[str, Any]) -> dict[str, float]:
    found: dict[str, float] = {}
    for key, value in feature_params.items():
        if _is_number(value):
            found[str(key)] = float(value)
    return found


def _is_number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def _json_copy(value: Any) -> Any:
    if isinstance(value, Mapping):
        return {str(key): _json_copy(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_json_copy(item) for item in value]
    return value


def _is_recoverable_apply_error(exc: RuntimeToolError) -> bool:
    code = (exc.code or "").upper()
    if code in {"E409_REVISION_CONFLICT", "E_IO", "E_TIMEOUT", "E_PATH_ESCAPE", "E_RUNTIME"}:
        return False
    return code.startswith(("E1", "E2", "E3", "E400", "E404", "E422"))


def _diagnostic_from_runtime_error(exc: RuntimeToolError) -> dict[str, Any]:
    hints: dict[str, Any] = {}
    if isinstance(exc.payload, Mapping):
        raw_hints = exc.payload.get("recovery_hints") or exc.payload.get("recovery_hint")
        if isinstance(raw_hints, Mapping):
            hints.update(raw_hints)
    hints.update(_hints_in_message(str(exc)))
    node_id = hints.get("node_id")
    if not isinstance(node_id, str) and isinstance(exc.payload, Mapping):
        raw_node = exc.payload.get("node_id")
        if isinstance(raw_node, str):
            node_id = raw_node
    return {
        "code": exc.code,
        "layer": "L1_geometry_topology",
        "message": str(exc),
        "node_id": node_id if isinstance(node_id, str) else None,
        "recovery_hints": hints,
    }


def _hints_in_message(message: str) -> dict[str, Any]:
    marker = "recovery_hints="
    index = message.find(marker)
    if index < 0:
        return {}
    raw = message[index + len(marker):].strip()
    if not raw.startswith("{") and not raw.startswith("["):
        return {}
    try:
        parsed = json.loads(raw)
    except json.JSONDecodeError:
        return {}
    return dict(parsed) if isinstance(parsed, dict) else {}


def _has_fea_solver(checks: Sequence[VerificationCheck]) -> bool:
    for check in checks:
        if check.layer != "L3_manufacturability_physics" or check.status != "PASS":
            continue
        for key in _SOLVER_KEYS:
            value = check.evidence.get(key)
            if isinstance(value, str) and value.strip().upper() not in _ABSENT_SOLVER:
                return True
    return False


def _branch_component(raw: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9._-]+", "_", raw.strip()).strip("._")
    return cleaned or "session"


def _outline(summary_payload: Mapping[str, Any]) -> list[dict[str, Any]]:
    summary = summary_payload.get("summary")
    source = summary if isinstance(summary, Mapping) else summary_payload
    outline = source.get("feature_outline") if isinstance(source, Mapping) else None
    if not isinstance(outline, list):
        return []
    return [dict(entry) for entry in outline if isinstance(entry, Mapping)]


def _outline_ids(summary_payload: Mapping[str, Any]) -> set[str]:
    return {str(entry["node_id"]) for entry in _outline(summary_payload) if entry.get("node_id")}


def _parameter_entries(summary_payload: Mapping[str, Any]) -> list[dict[str, Any]]:
    summary = summary_payload.get("summary")
    source = summary if isinstance(summary, Mapping) else summary_payload
    raw = source.get("parameters") if isinstance(source, Mapping) else None
    if not isinstance(raw, list):
        return []
    return [dict(entry) for entry in raw if isinstance(entry, Mapping)]


def _parameter_names(summary_payload: Mapping[str, Any]) -> set[str]:
    names: set[str] = set()
    for entry in _parameter_entries(summary_payload):
        name = entry.get("name")
        if isinstance(name, str) and name:
            names.add(name)
    return names


def _merkle_map(summary_payload: Mapping[str, Any]) -> dict[str, str]:
    summary = summary_payload.get("summary")
    source = summary if isinstance(summary, Mapping) else summary_payload
    found: dict[str, str] = {}
    if isinstance(source, Mapping):
        explicit = source.get("node_merkle")
        if isinstance(explicit, Mapping):
            for key, value in explicit.items():
                if isinstance(value, str) and value:
                    found[str(key)] = value
    for entry in _outline(summary_payload):
        digest = entry.get("merkle_hash")
        node_id = entry.get("node_id")
        if isinstance(node_id, str) and isinstance(digest, str) and digest:
            found[node_id] = digest
    return found


def _length_unit_to_mm(value: float, unit: Any) -> float:
    unit_norm = str(unit or "mm").strip().lower()
    if unit_norm == "cm":
        return value * 10.0
    if unit_norm == "m":
        return value * 1000.0
    if unit_norm == "in":
        return value * 25.4
    return value


def _quantity_mm(value: Any) -> float | None:
    if not isinstance(value, Mapping):
        return None
    if value.get("type") == "quantity" and isinstance(value.get("value"), Mapping):
        inner = value["value"]
        if inner.get("dimension") == "length" and _is_number(inner.get("value")):
            return _length_unit_to_mm(float(inner["value"]), inner.get("unit"))
    if value.get("dimension") == "length" and _is_number(value.get("value")):
        return _length_unit_to_mm(float(value["value"]), value.get("unit"))
    return None


def _extract_feature_spec(node_entry: Any) -> dict[str, Any]:
    if not isinstance(node_entry, Mapping):
        return {}
    candidates: list[Any] = [
        node_entry.get("__feature_spec"),
        node_entry.get("feature_spec"),
    ]
    inputs = node_entry.get("inputs")
    if isinstance(inputs, Mapping):
        candidates.append(inputs.get("__feature_spec"))
        candidates.append(inputs.get("feature_spec"))
    for raw in candidates:
        if raw is None:
            continue
        if isinstance(raw, Mapping):
            if raw.get("type") == "string" and isinstance(raw.get("value"), str):
                try:
                    parsed = json.loads(raw["value"])
                    if isinstance(parsed, Mapping):
                        return dict(parsed)
                except json.JSONDecodeError:
                    continue
            else:
                return dict(raw)
        elif isinstance(raw, str) and raw.strip():
            try:
                parsed = json.loads(raw)
                if isinstance(parsed, Mapping):
                    return dict(parsed)
            except json.JSONDecodeError:
                continue
    return {}


def _extract_bound_params_from_node(node_entry: Any) -> set[str]:
    found: set[str] = set()
    if not isinstance(node_entry, Mapping):
        return found
    spec = _extract_feature_spec(node_entry)
    if spec.get("feature") == "sketch_2d" or (
        isinstance(node_entry.get("kind"), Mapping)
        and node_entry["kind"].get("kind") == "sketch_2d"
    ):
        plane = spec.get("plane")
        if isinstance(plane, Mapping):
            offset = plane.get("offset")
            if isinstance(offset, Mapping) and offset.get("binding") == "param":
                pid = offset.get("param_id")
                if isinstance(pid, str) and pid.strip():
                    found.add(pid.strip())
        constraints = spec.get("constraints")
        if not isinstance(constraints, list):
            constraints = node_entry.get("constraints")
        if isinstance(constraints, list):
            for constraint in constraints:
                if not isinstance(constraint, Mapping):
                    continue
                val = constraint.get("value")
                if isinstance(val, Mapping) and val.get("binding") == "param":
                    pid = val.get("param_id")
                    if isinstance(pid, str) and pid.strip():
                        found.add(pid.strip())

    def walk_dim_params(item: Any) -> None:
        if isinstance(item, Mapping):
            if item.get("source") == "param" and isinstance(item.get("param_id"), str):
                pid = item["param_id"].strip()
                if pid:
                    found.add(pid)
            for child in item.values():
                walk_dim_params(child)
        elif isinstance(item, list):
            for child in item:
                walk_dim_params(child)

    walk_dim_params(spec)
    walk_dim_params(node_entry.get("inputs"))
    return found


def _current_param_values_mm(context: Mapping[str, Any]) -> dict[str, float]:
    values: dict[str, float] = {}
    graph = context.get("graph")
    if isinstance(graph, Mapping) and isinstance(graph.get("parameters"), Mapping):
        for name, entry in graph["parameters"].items():
            if isinstance(entry, Mapping):
                val = _quantity_mm(entry.get("value"))
                if val is not None:
                    values[str(name)] = val
    for entry in context.get("parameters") or []:
        if isinstance(entry, Mapping) and isinstance(entry.get("name"), str):
            val = _quantity_mm(entry.get("value"))
            if val is not None:
                values.setdefault(entry["name"], val)
    explanation = context.get("explanation")
    if isinstance(explanation, Mapping) and isinstance(explanation.get("parameter_chain"), list):
        for link in explanation["parameter_chain"]:
            if isinstance(link, Mapping) and isinstance(link.get("name"), str):
                val = _quantity_mm(link.get("value"))
                if val is not None:
                    values.setdefault(link["name"], val)
    return values


def _resolve_dim_input_mm(
    dim_input: Any,
    param_values: Mapping[str, float],
) -> tuple[str | None, float | None]:
    if not isinstance(dim_input, Mapping):
        return None, None
    if dim_input.get("source") == "param":
        pid = dim_input.get("param_id")
        if isinstance(pid, str) and pid.strip():
            clean = pid.strip()
            return clean, param_values.get(clean)
        return None, None
    return None, _quantity_mm(dim_input)


def _graph_nodes_map(context: Mapping[str, Any]) -> Mapping[str, Any]:
    graph = context.get("graph")
    if isinstance(graph, Mapping) and isinstance(graph.get("nodes"), Mapping):
        return graph["nodes"]
    return {}


def _plan_extrude_length_edits(
    *,
    context: Mapping[str, Any],
    allowed: set[str],
    allowed_params: set[str],
    param_values: Mapping[str, float],
    emitted_params: set[str],
    length_delta_mm: float | None,
    length_set_mm: float | None,
) -> list[dict[str, Any]]:
    if length_delta_mm is None and length_set_mm is None:
        return []
    graph_nodes = _graph_nodes_map(context)
    commands: list[dict[str, Any]] = []
    for extrude_id in sorted(node_id for node_id in allowed if _feature_of(node_id, context) == "extrude"):
        node_entry = graph_nodes.get(extrude_id)
        spec = _extract_feature_spec(node_entry)
        inputs = node_entry.get("inputs") if isinstance(node_entry, Mapping) else None
        dist_input = spec.get("distance") if "distance" in spec else (
            inputs.get("distance") if isinstance(inputs, Mapping) else None
        )
        bound_param, current_mm = _resolve_dim_input_mm(dist_input, param_values)
        if bound_param is not None:
            if bound_param not in allowed_params:
                raise SemanticCommandError(
                    f"extrude node {extrude_id!r} distance parameter {bound_param!r} is outside allowed_parameters"
                )
            if length_set_mm is not None:
                new_len = float(length_set_mm)
            elif current_mm is not None and length_delta_mm is not None:
                new_len = float(current_mm) + float(length_delta_mm)
            else:
                raise SemanticCommandError(
                    f"could not determine current length for parameter {bound_param!r}"
                )
            if new_len <= 0.0:
                raise SemanticCommandError(
                    f"updated extrude length for {bound_param!r} must be > 0 mm, got {new_len}"
                )
            if bound_param not in emitted_params:
                commands.append(_upsert_length(bound_param, new_len))
                emitted_params.add(bound_param)
        else:
            if length_set_mm is not None:
                new_len = float(length_set_mm)
            elif current_mm is not None and length_delta_mm is not None:
                new_len = float(current_mm) + float(length_delta_mm)
            else:
                raise SemanticCommandError(
                    f"could not determine current distance for extrude node {extrude_id!r}"
                )
            if new_len <= 0.0:
                raise SemanticCommandError(
                    f"updated extrude length for {extrude_id!r} must be > 0 mm, got {new_len}"
                )
            commands.append(
                {
                    "command": "set_feature_input",
                    "args": {
                        "node_id": extrude_id,
                        "input": "distance",
                        "length_mm": new_len,
                    },
                }
            )
    return commands


def _compute_new_hole_diameter_mm(
    current_diameter_mm: float | None,
    *,
    hole_diameter_delta_mm: float | None,
    hole_diameter_set_mm: float | None,
    clamp_min: float | None = None,
) -> float:
    if hole_diameter_set_mm is not None:
        new_d = float(hole_diameter_set_mm)
    elif current_diameter_mm is not None and hole_diameter_delta_mm is not None:
        new_d = float(current_diameter_mm) + float(hole_diameter_delta_mm)
    else:
        raise SemanticCommandError("could not determine current hole diameter")
    if clamp_min is not None:
        return max(clamp_min, new_d)
    if new_d <= 0.0:
        raise SemanticCommandError(f"updated hole diameter must be > 0 mm, got {new_d}")
    return new_d


def _plan_hole_diameter_edits(
    *,
    context: Mapping[str, Any],
    allowed: set[str],
    allowed_params: set[str],
    param_values: Mapping[str, float],
    emitted_params: set[str],
    recreated_holes: set[str],
    hole_diameter_delta_mm: float | None,
    hole_diameter_set_mm: float | None,
) -> list[dict[str, Any]]:
    if hole_diameter_delta_mm is None and hole_diameter_set_mm is None:
        return []
    graph_nodes = _graph_nodes_map(context)
    commands: list[dict[str, Any]] = []

    for node_id in sorted(allowed):
        feature = _feature_of(node_id, context)
        node_entry = graph_nodes.get(node_id)
        spec = _extract_feature_spec(node_entry)

        if feature == "sketch_2d" or spec.get("feature") == "sketch_2d":
            entities_raw = spec.get("entities") if isinstance(spec.get("entities"), list) else []
            profiles_raw = spec.get("profiles") if isinstance(spec.get("profiles"), list) else []
            constraints_raw = (
                spec.get("constraints")
                if isinstance(spec.get("constraints"), list)
                else (
                    node_entry.get("constraints")
                    if isinstance(node_entry, Mapping) and isinstance(node_entry.get("constraints"), list)
                    else []
                )
            )

            entities_by_id: dict[str, Mapping[str, Any]] = {
                str(ent["id"]): ent
                for ent in entities_raw
                if isinstance(ent, Mapping) and isinstance(ent.get("id"), str)
            }
            outer_entity_ids: set[str] = set()
            inner_entity_ids: set[str] = set()
            for prof in profiles_raw:
                if not isinstance(prof, Mapping):
                    continue
                ent_ids = [str(eid) for eid in (prof.get("entity_ids") or []) if isinstance(eid, str)]
                if prof.get("is_outer"):
                    outer_entity_ids.update(ent_ids)
                else:
                    inner_entity_ids.update(ent_ids)

            constrained_circle_ids: set[str] = set()
            literal_constraint_updates: dict[int, dict[str, Any]] = {}
            all_updated_named = True

            for c_idx, constraint in enumerate(constraints_raw):
                if not isinstance(constraint, Mapping):
                    continue
                ckind = constraint.get("kind")
                if ckind not in {"diameter", "radius"}:
                    continue
                entity_id = constraint.get("entity")
                if not isinstance(entity_id, str):
                    continue
                ent = entities_by_id.get(entity_id)
                is_circle = isinstance(ent, Mapping) and ent.get("kind") == "circle"
                if profiles_raw:
                    is_hole = (entity_id in inner_entity_ids) or (
                        is_circle and entity_id not in outer_entity_ids
                    )
                else:
                    is_hole = is_circle
                if not is_hole:
                    continue

                constrained_circle_ids.add(entity_id)
                val = constraint.get("value")
                if not isinstance(val, Mapping):
                    continue
                binding = val.get("binding")
                if binding == "param":
                    pid = val.get("param_id")
                    if not isinstance(pid, str) or pid not in allowed_params:
                        raise SemanticCommandError(
                            f"sketch {node_id!r} hole constraint parameter {pid!r} is outside allowed_parameters"
                        )
                    cur_val = param_values.get(pid)
                    cur_d = cur_val if ckind == "diameter" else (2.0 * cur_val if cur_val is not None else None)
                    new_d = _compute_new_hole_diameter_mm(
                        cur_d,
                        hole_diameter_delta_mm=hole_diameter_delta_mm,
                        hole_diameter_set_mm=hole_diameter_set_mm,
                    )
                    target_val = new_d if ckind == "diameter" else new_d * 0.5
                    if pid not in emitted_params:
                        commands.append(_upsert_length(pid, target_val))
                        emitted_params.add(pid)
                elif binding == "literal":
                    cur_val = _quantity_mm(val)
                    cur_d = cur_val if ckind == "diameter" else (2.0 * cur_val if cur_val is not None else None)
                    new_d = _compute_new_hole_diameter_mm(
                        cur_d,
                        hole_diameter_delta_mm=hole_diameter_delta_mm,
                        hole_diameter_set_mm=hole_diameter_set_mm,
                    )
                    target_val = new_d if ckind == "diameter" else new_d * 0.5
                    updated_c = _json_copy(dict(constraint))
                    updated_c["value"] = {
                        "binding": "literal",
                        "dimension": "length",
                        "value": target_val,
                        "unit": "mm",
                    }
                    literal_constraint_updates[c_idx] = updated_c
                    if not (isinstance(constraint.get("name"), str) and constraint["name"].strip()):
                        all_updated_named = False

            if literal_constraint_updates:
                if all_updated_named:
                    commands.append(
                        {
                            "command": "upsert_sketch_constraints",
                            "args": {
                                "node_id": node_id,
                                "constraints": [
                                    literal_constraint_updates[idx]
                                    for idx in sorted(literal_constraint_updates)
                                ],
                            },
                        }
                    )
                else:
                    merged_constraints = [
                        literal_constraint_updates.get(idx, _json_copy(c))
                        for idx, c in enumerate(constraints_raw)
                        if isinstance(c, Mapping)
                    ]
                    commands.append(
                        {
                            "command": "upsert_sketch_constraints",
                            "args": {
                                "node_id": node_id,
                                "constraints": merged_constraints,
                                "replace": True,
                            },
                        }
                    )

            updated_entities: list[dict[str, Any]] = []
            for ent in entities_raw:
                if not isinstance(ent, Mapping):
                    continue
                if ent.get("kind") != "circle" or ent.get("construction"):
                    continue
                eid = ent.get("id")
                if not isinstance(eid, str):
                    continue
                if eid not in inner_entity_ids or eid in constrained_circle_ids:
                    continue
                radius_raw = ent.get("radius_mm")
                if not _is_number(radius_raw):
                    continue
                cur_d = 2.0 * float(radius_raw)
                new_d = _compute_new_hole_diameter_mm(
                    cur_d,
                    hole_diameter_delta_mm=hole_diameter_delta_mm,
                    hole_diameter_set_mm=hole_diameter_set_mm,
                    clamp_min=0.5,
                )
                new_r = max(0.25, new_d * 0.5)
                updated_ent = _json_copy(dict(ent))
                updated_ent["radius_mm"] = new_r
                updated_entities.append(updated_ent)

            if updated_entities:
                commands.append(
                    {
                        "command": "upsert_sketch_entities",
                        "args": {
                            "node_id": node_id,
                            "entities": updated_entities,
                        },
                    }
                )

        elif feature == "hole" and node_id not in recreated_holes:
            inputs = node_entry.get("inputs") if isinstance(node_entry, Mapping) else None
            dia_input = spec.get("diameter") if "diameter" in spec else (
                inputs.get("diameter") if isinstance(inputs, Mapping) else None
            )
            if dia_input is None:
                continue
            bound_param, current_mm = _resolve_dim_input_mm(dia_input, param_values)
            if bound_param is not None:
                if bound_param not in allowed_params:
                    raise SemanticCommandError(
                        f"hole node {node_id!r} diameter parameter {bound_param!r} is outside allowed_parameters"
                    )
                new_d = _compute_new_hole_diameter_mm(
                    current_mm,
                    hole_diameter_delta_mm=hole_diameter_delta_mm,
                    hole_diameter_set_mm=hole_diameter_set_mm,
                )
                if bound_param not in emitted_params:
                    commands.append(_upsert_length(bound_param, new_d))
                    emitted_params.add(bound_param)
            else:
                new_d = _compute_new_hole_diameter_mm(
                    current_mm,
                    hole_diameter_delta_mm=hole_diameter_delta_mm,
                    hole_diameter_set_mm=hole_diameter_set_mm,
                )
                commands.append(
                    {
                        "command": "set_feature_input",
                        "args": {
                            "node_id": node_id,
                            "input": "diameter",
                            "length_mm": new_d,
                        },
                    }
                )

    return commands


def _feature_of(node_id: str, context: Mapping[str, Any]) -> str:
    for entry in context.get("feature_outline") or []:
        if isinstance(entry, Mapping) and str(entry.get("node_id")) == node_id:
            feature = entry.get("feature")
            if isinstance(feature, str):
                return feature
    graph = context.get("graph")
    if isinstance(graph, Mapping):
        nodes = graph.get("nodes")
        if isinstance(nodes, Mapping) and isinstance(nodes.get(node_id), Mapping):
            kind = nodes[node_id].get("kind")
            if isinstance(kind, Mapping) and isinstance(kind.get("kind"), str):
                return kind["kind"]
    return ""


def _graph_node_ids(graph: Mapping[str, Any] | None) -> list[str]:
    if not isinstance(graph, Mapping):
        return []
    nodes = graph.get("nodes")
    if not isinstance(nodes, Mapping):
        return []
    return [str(node_id) for node_id in nodes]


def _input_node_refs(graph: Mapping[str, Any] | None, node_id: str) -> set[str]:
    if not isinstance(graph, Mapping):
        return set()
    nodes = graph.get("nodes")
    if not isinstance(nodes, Mapping) or not isinstance(nodes.get(node_id), Mapping):
        return set()
    found: set[str] = set()

    def walk(value: Any) -> None:
        if isinstance(value, Mapping):
            if value.get("type") == "node_ref" and isinstance(value.get("value"), Mapping):
                ref = value["value"].get("node_id")
                if isinstance(ref, str):
                    found.add(ref)
            for item in value.values():
                walk(item)
        elif isinstance(value, list):
            for item in value:
                walk(item)

    walk(nodes[node_id].get("inputs"))
    return found


def _editable_ids(
    *,
    focus: str,
    instruction: str,
    neighborhood: set[str],
    context: Mapping[str, Any],
) -> set[str]:
    allowed: set[str] = set()
    if focus in neighborhood or not neighborhood:
        allowed.add(focus)
    focus_feature = _feature_of(focus, context)
    wants_holes = _HOLE_INTENT_RE.search(instruction) is not None
    if focus_feature in _HOLE_FEATURES | {"fillet", "chamfer", "shell", "draft", "keyway_bore"}:
        for solid in _input_node_refs(context.get("graph"), focus):
            if solid in neighborhood and _feature_of(solid, context) in _BODY_FEATURES | {""}:
                allowed.add(solid)
    if focus_feature in {"extrude", "revolve", "sweep"}:
        for upstream in _input_node_refs(context.get("graph"), focus):
            if upstream in neighborhood and _feature_of(upstream, context) in {"sketch_2d", ""}:
                allowed.add(upstream)
    if wants_holes:
        hole_ids = [
            node_id
            for node_id in neighborhood
            if _feature_of(node_id, context) in _HOLE_FEATURES
        ]
        if focus_feature in _HOLE_FEATURES:
            allowed.add(focus)
        else:
            allowed.update(hole_ids)
        for hole_id in list(allowed):
            if _feature_of(hole_id, context) in _HOLE_FEATURES:
                for solid in _input_node_refs(context.get("graph"), hole_id):
                    if solid in neighborhood and _feature_of(solid, context) in _BODY_FEATURES | {""}:
                        allowed.add(solid)
    if focus_feature in _BODY_FEATURES or focus_feature == "":
        allowed.add(focus)
    return {node_id for node_id in allowed if node_id in neighborhood or node_id == focus}


def _allowed_parameters(
    context_parts: Mapping[str, Any],
    explanation: Mapping[str, Any],
    *,
    editable_node_ids: set[str] | None = None,
) -> set[str]:
    names: set[str] = set()
    graph = context_parts.get("graph")
    if isinstance(graph, Mapping) and isinstance(graph.get("parameters"), Mapping):
        names.update(str(name) for name in graph["parameters"])
    if isinstance(graph, Mapping) and isinstance(graph.get("nodes"), Mapping):
        target_nodes = (
            sorted(editable_node_ids)
            if editable_node_ids is not None
            else sorted(str(nid) for nid in graph["nodes"])
        )
        for node_id in target_nodes:
            node_entry = graph["nodes"].get(node_id)
            names.update(_extract_bound_params_from_node(node_entry))
    raw_explanation = explanation.get("explanation")
    if isinstance(raw_explanation, Mapping):
        chain = raw_explanation.get("parameter_chain")
        if isinstance(chain, list):
            for link in chain:
                if isinstance(link, Mapping) and isinstance(link.get("name"), str):
                    names.add(link["name"])
    return names


def _assemble_context(
    *,
    target: str,
    focus: str,
    summary_payload: Mapping[str, Any],
    explanation: Mapping[str, Any],
    sliced: Mapping[str, Any],
    instruction: str,
) -> dict[str, Any]:
    graph = sliced.get("graph") if isinstance(sliced.get("graph"), Mapping) else {}
    neighborhood = set(sliced.get("neighborhood_node_ids") or _graph_node_ids(graph))
    if focus:
        neighborhood.add(focus)
    outline = [
        entry
        for entry in _outline(summary_payload)
        if str(entry.get("node_id")) in neighborhood
    ]
    # Keep feature labels for nodes the summary knows, even when the slice is the source of ids.
    known = {str(entry.get("node_id")): entry for entry in _outline(summary_payload)}
    for node_id in sorted(neighborhood):
        if node_id not in {str(entry.get("node_id")) for entry in outline} and node_id in known:
            outline.append(known[node_id])
    context: dict[str, Any] = {
        "target": target,
        "focus_node": focus,
        "graph": graph,
        "neighborhood_node_ids": sorted(neighborhood),
        "feature_outline": outline,
        "parameters": _parameter_entries(summary_payload),
        "explanation": explanation.get("explanation"),
        "kcl_view": sliced.get("kcl_view") or "",
        "summary": summary_payload.get("summary", summary_payload),
    }
    editable_ids = _editable_ids(
        focus=focus,
        instruction=instruction,
        neighborhood=neighborhood,
        context=context,
    )
    context["editable_node_ids"] = sorted(editable_ids)
    allowed_candidates = _allowed_parameters(
        context,
        explanation,
        editable_node_ids=editable_ids,
    )
    context["allowed_parameters"] = sorted(
        allowed_candidates & _parameter_names(summary_payload)
        or allowed_candidates
    )
    return context


def _thickness_parameter(context: Mapping[str, Any]) -> tuple[str | None, float | None]:
    allowed = set(context.get("allowed_parameters") or [])
    ranked: list[tuple[int, str, float]] = []
    for entry in context.get("parameters") or []:
        if not isinstance(entry, Mapping):
            continue
        name = entry.get("name")
        if not isinstance(name, str) or name not in allowed:
            continue
        millimeters = _quantity_mm(entry.get("value"))
        if millimeters is None:
            continue
        score = 0
        lowered = name.lower()
        if any(token in lowered for token in ("thick", "plate", "base", "height")):
            score += 2
        ranked.append((score, name, millimeters))
    chain = []
    explanation = context.get("explanation")
    if isinstance(explanation, Mapping) and isinstance(explanation.get("parameter_chain"), list):
        chain = explanation["parameter_chain"]
    for link in chain:
        if not isinstance(link, Mapping):
            continue
        name = link.get("name")
        if not isinstance(name, str) or name not in allowed:
            continue
        millimeters = _quantity_mm(link.get("value"))
        if millimeters is None:
            continue
        lowered = name.lower()
        score = 1
        if any(token in lowered for token in ("thick", "plate", "base", "height")):
            score += 2
        ranked.append((score, name, millimeters))
    if not ranked:
        return None, None
    ranked.sort(key=lambda item: (-item[0], item[1]))
    _score, name, millimeters = ranked[0]
    return name, millimeters


def _suggested_override(diagnostics: Sequence[Mapping[str, Any]], param_name: str | None) -> float | None:
    if param_name is None:
        return None
    for diagnostic in diagnostics:
        hints = diagnostic.get("recovery_hints")
        if not isinstance(hints, Mapping):
            continue
        if hints.get("parameter") == param_name and _is_number(hints.get("suggested_mm")):
            return float(hints["suggested_mm"])
    return None


def _body_solid(context: Mapping[str, Any], target: str, allowed: set[str]) -> str | None:
    focus = focus_node_from_target(target)
    if _feature_of(focus, context) in _BODY_FEATURES or (
        focus in allowed and _feature_of(focus, context) not in _HOLE_FEATURES
    ):
        return focus
    for node_id in sorted(allowed):
        if _feature_of(node_id, context) in _BODY_FEATURES:
            return node_id
    return focus if focus in allowed else None


_TOPO_SELECTOR_PREFIXES = frozenset({
    "tag",
    "normal",
    "bbox",
    "radius",
    "area",
    "axis",
    "centroid",
    "plane",
    "cylinder",
    "kind",
    "surface",
})


def _extract_topo_ref_node(value: str, *, allow_bare: bool = False) -> str | None:
    text = value.strip()
    if not text:
        return None
    if "::" in text:
        head = text.split("::", 1)[0].strip()
        if not head or head.lower() in _TOPO_SELECTOR_PREFIXES:
            return None
        return head
    if ":" in text:
        parts = [part.strip() for part in text.split(":")]
        head_lower = parts[0].lower()
        if head_lower in _TOPO_SELECTOR_PREFIXES:
            return None
        if len(parts) >= 3 and head_lower in _TOPO_KINDS:
            return parts[1] or None
        if parts[0] and head_lower not in _TOPO_KINDS:
            return parts[0]
        return None
    if allow_bare:
        return text
    return None


def _iter_node_refs(value: Any, *, skip_top_node_id: bool = False) -> list[str]:
    found: list[str] = []

    def walk(item: Any, key: str | None = None, depth: int = 0) -> None:
        if isinstance(item, Mapping):
            kind = item.get("kind")
            mode = item.get("mode")
            for child_key, child in item.items():
                if skip_top_node_id and depth == 0 and child_key == "node_id":
                    continue
                if kind == "face_ref" and child_key == "face" and isinstance(child, str):
                    node_id = _extract_topo_ref_node(child, allow_bare=True)
                    if node_id:
                        found.append(node_id)
                elif isinstance(child, str) and (
                    child_key in _NODE_KEYS
                    or ((kind == "frame_ref" or mode == "from_frame") and child_key == "frame")
                    or (kind == "plane_ref" and child_key == "plane")
                ):
                    stripped = child.strip()
                    if stripped:
                        found.append(stripped)
                elif child_key in _NODE_LIST_KEYS and isinstance(child, list):
                    for entry in child:
                        if isinstance(entry, str):
                            stripped = entry.strip()
                            if stripped:
                                found.append(stripped)
                        else:
                            walk(entry, child_key, depth + 1)
                elif child_key in _TOPO_REF_KEYS and isinstance(child, str):
                    node_id = _extract_topo_ref_node(child, allow_bare=False)
                    if node_id:
                        found.append(node_id)
                elif child_key in _TOPO_REF_LIST_KEYS and isinstance(child, list):
                    for entry in child:
                        if isinstance(entry, str):
                            node_id = _extract_topo_ref_node(entry, allow_bare=False)
                            if node_id:
                                found.append(node_id)
                        else:
                            walk(entry, child_key, depth + 1)
                else:
                    walk(child, child_key, depth + 1)
        elif isinstance(item, list):
            for entry in item:
                walk(entry, key, depth + 1)

    walk(value)
    return found


def _parameter_refs(command: Mapping[str, Any]) -> list[str]:
    if command.get("command") not in {"upsert_parameter", "remove_parameter"}:
        return []
    args = command.get("args")
    if not isinstance(args, Mapping):
        return []
    name = args.get("name")
    return [name] if isinstance(name, str) else []


def _referenced_existing(commands: Sequence[Mapping[str, Any]], document_ids: set[str]) -> set[str]:
    found: set[str] = set()
    for command in commands:
        for node_id in _iter_node_refs(command.get("args")):
            if node_id in document_ids:
                found.add(node_id)
    return found


def _context_string_set(value: Any) -> set[str]:
    if not isinstance(value, (list, tuple, set, frozenset)):
        return set()
    return {str(item).strip() for item in value if str(item).strip()}


def _context_known_nodes(context: Mapping[str, Any]) -> set[str]:
    found = _context_string_set(context.get("neighborhood_node_ids"))
    found.update(_context_string_set(context.get("editable_node_ids")))
    found.update(_context_string_set(context.get("read_only_node_ids")))
    focus = context.get("focus_node")
    if isinstance(focus, str) and focus.strip():
        found.add(focus.strip())
    graph = context.get("graph")
    if isinstance(graph, Mapping) and isinstance(graph.get("nodes"), Mapping):
        found.update(str(node_id).strip() for node_id in graph["nodes"] if str(node_id).strip())
    for source in (context, context.get("summary") if isinstance(context.get("summary"), Mapping) else {}):
        if not isinstance(source, Mapping):
            continue
        outline = source.get("feature_outline")
        if isinstance(outline, list):
            for entry in outline:
                if isinstance(entry, Mapping) and entry.get("node_id"):
                    found.add(str(entry["node_id"]).strip())
        inner = source.get("summary")
        if isinstance(inner, Mapping) and isinstance(inner.get("feature_outline"), list):
            for entry in inner["feature_outline"]:
                if isinstance(entry, Mapping) and entry.get("node_id"):
                    found.add(str(entry["node_id"]).strip())
    return {node_id for node_id in found if node_id}


def _validate_local_edit_bounds(
    commands: Sequence[Mapping[str, Any]],
    *,
    allowed_node_ids: set[str],
    allowed_parameters: set[str],
    known_node_ids: set[str] | None = None,
) -> None:
    """Fail-closed local edit guard shared by both the planner and the agent."""
    editable = {node_id for node_id in allowed_node_ids if node_id}
    params = {name for name in allowed_parameters if name}
    known = {node_id for node_id in (known_node_ids or set()) if node_id}
    created_in_batch: set[str] = set()

    for index, command in enumerate(commands):
        cmd_name = command.get("command") if isinstance(command, Mapping) else None
        args = command.get("args") if isinstance(command, Mapping) else None

        if cmd_name in _FORBIDDEN_LOCAL_COMMANDS:
            raise SemanticCommandError(
                f"commands[{index}] uses {cmd_name!r}, which modifies the global design contract "
                "and is forbidden during local edits.",
                code="E400_INVALID_COMMAND",
                recovery_hints={
                    "editable_node_ids": sorted(editable),
                    "allowed_parameters": sorted(params),
                    "rejected_nodes": [],
                    "rejected_parameters": [],
                    "repair": (
                        "remove global contract commands; local edits may touch only "
                        "editable_node_ids and allowed_parameters"
                    ),
                },
            )

        for name in _parameter_refs(command):
            if name not in params:
                raise SemanticCommandError(
                    f"commands[{index}] rewrites parameter {name!r}, which is outside the sliced "
                    f"neighborhood and allowed_parameters {sorted(params)}",
                    code="E400_INVALID_COMMAND",
                    recovery_hints={
                        "editable_node_ids": sorted(editable),
                        "allowed_parameters": sorted(params),
                        "rejected_nodes": [],
                        "rejected_parameters": [name],
                        "repair": "rewrite the batch so parameters stay inside allowed_parameters",
                    },
                )

        allowed_targets = editable | created_in_batch

        if cmd_name in _CREATING_COMMANDS:
            created_id = args.get("node_id") if isinstance(args, Mapping) else None
            created_clean = created_id.strip() if isinstance(created_id, str) and created_id.strip() else None
            if created_clean is not None and created_clean in known and created_clean not in allowed_targets:
                raise SemanticCommandError(
                    f"commands[{index}] assigns node_id {created_clean!r}, which collides with a "
                    f"read-only node outside editable_node_ids {sorted(editable)}",
                    code="E400_INVALID_COMMAND",
                    recovery_hints={
                        "editable_node_ids": sorted(editable),
                        "allowed_parameters": sorted(params),
                        "rejected_nodes": [created_clean],
                        "rejected_parameters": [],
                        "repair": (
                            "use a fresh node_id for new features or edit only nodes inside "
                            "editable_node_ids"
                        ),
                    },
                )
            for node_id in _iter_node_refs(args, skip_top_node_id=True):
                if node_id not in allowed_targets:
                    raise SemanticCommandError(
                        f"commands[{index}] references {node_id!r}, which is outside "
                        f"editable_node_ids {sorted(editable)} and the point-and-prompt edit set. "
                        "Untouched features must stay unchanged.",
                        code="E400_INVALID_COMMAND",
                        recovery_hints={
                            "editable_node_ids": sorted(editable),
                            "allowed_parameters": sorted(params),
                            "rejected_nodes": [node_id],
                            "rejected_parameters": [],
                            "repair": (
                                "rewrite the batch so referenced nodes stay inside "
                                "editable_node_ids or nodes created earlier in this batch"
                            ),
                        },
                    )
            if created_clean is not None:
                created_in_batch.add(created_clean)
        else:
            for node_id in _iter_node_refs(args, skip_top_node_id=False):
                if node_id not in allowed_targets:
                    raise SemanticCommandError(
                        f"commands[{index}] references {node_id!r}, which is outside "
                        f"editable_node_ids {sorted(editable)} and the point-and-prompt edit set. "
                        "Untouched features must stay unchanged.",
                        code="E400_INVALID_COMMAND",
                        recovery_hints={
                            "editable_node_ids": sorted(editable),
                            "allowed_parameters": sorted(params),
                            "rejected_nodes": [node_id],
                            "rejected_parameters": [],
                            "repair": (
                                "rewrite the batch so modified or referenced nodes stay inside "
                                "editable_node_ids or nodes created earlier in this batch"
                            ),
                        },
                    )


def _assert_local_batch(
    commands: Sequence[Mapping[str, Any]],
    context: Mapping[str, Any] | None = None,
    *,
    document_node_ids: set[str] | None = None,
    allowed_node_ids: set[str] | None = None,
    document_parameters: set[str] | None = None,
    allowed_parameters: set[str] | None = None,
) -> None:
    del document_parameters
    if context is not None:
        if allowed_node_ids is None:
            allowed_node_ids = _context_string_set(context.get("editable_node_ids"))
        if allowed_parameters is None:
            allowed_parameters = _context_string_set(context.get("allowed_parameters"))
        if document_node_ids is None:
            document_node_ids = _context_known_nodes(context)
    _validate_local_edit_bounds(
        commands,
        allowed_node_ids=set(allowed_node_ids or ()),
        allowed_parameters=set(allowed_parameters or ()),
        known_node_ids=set(document_node_ids or ()),
    )


def _summary_declares_loads(summary_payload: Mapping[str, Any]) -> bool:
    summary = summary_payload.get("summary")
    source = summary if isinstance(summary, Mapping) else summary_payload
    contract = source.get("design_contract") if isinstance(source, Mapping) else None
    if isinstance(contract, Mapping):
        loads = contract.get("loads")
        if isinstance(loads, list) and loads:
            return True
        attributes = contract.get("attributes")
        if isinstance(attributes, Mapping) and attributes.get("loads"):
            return True
    return False


def _report_declares_loads(report: VerificationReport) -> bool:
    for check in report.checks:
        if check.evidence.get("loads_declared") is True and not _has_fea_solver([check]):
            return True
    return False


def _assembly_snapshot(client: RuntimeToolClient, focus: str) -> Mapping[str, Any]:
    # One hop from the edited solid to its component, one more to its mates.
    # This snapshot is for the drift check only, not the model's edit scope.
    payload = client.slice_context([focus], upstream_depth=0, downstream_depth=2)
    graph = payload.get("graph")
    return graph if isinstance(graph, Mapping) else {}


def _unchanged_assembly_dependents(
    before_graph: Mapping[str, Any],
    after_graph: Mapping[str, Any],
    candidates: set[str],
    edited: set[str],
    stable_inputs: set[str],
) -> set[str]:
    before_nodes, after_nodes = before_graph.get("nodes"), after_graph.get("nodes")
    if not isinstance(before_nodes, Mapping) or not isinstance(after_nodes, Mapping):
        return set()
    if any(
        before_graph.get(key) != after_graph.get(key)
        for key in ("units", "parameters", "blobs", "external_refs", "outputs")
    ):
        return set()

    # A component or mate can pick up a different transitive Merkle hash even
    # though its own IR is identical. Exempt only unchanged nodes reached via
    # the approved edit, never a new placement or a rewritten mate constraint.
    remaining = {
        node_id for node_id in candidates
        if isinstance(before_nodes.get(node_id), Mapping)
        and before_nodes[node_id] == after_nodes.get(node_id)
    }
    dependents: set[str] = set()
    while remaining:
        changed_inputs = edited | dependents
        linked = set()
        for node_id in remaining:
            inputs = _input_node_refs(before_graph, node_id)
            if inputs & changed_inputs and inputs <= stable_inputs | changed_inputs:
                linked.add(node_id)
        if not linked:
            break
        dependents |= linked
        remaining -= linked
    return dependents


def _preview_from_apply(
    *,
    instruction: str,
    commands: list[dict[str, Any]],
    outcome: ApplyOutcome | None,
    report: VerificationReport | None,
    branch: str,
    expected_revision: int | None,
    before_ids: set[str],
    before_merkle: dict[str, str],
    after_summary: Mapping[str, Any],
    referenced: set[str],
    repairs: int,
) -> ChangePreviewPayload:
    after_ids = _outline_ids(after_summary)
    after_merkle = _merkle_map(after_summary)
    modified = set(outcome.modified_nodes) if outcome is not None else set()
    deleted = set(outcome.deleted_nodes) if outcome is not None else set()
    untouched = before_ids - referenced
    drifted: list[str] = []
    for node_id in sorted(untouched):
        if node_id in modified or node_id in deleted:
            drifted.append(node_id)
            continue
        if after_ids and node_id not in after_ids:
            drifted.append(node_id)
            continue
        if before_merkle and after_merkle and node_id in before_merkle:
            if after_merkle.get(node_id) != before_merkle[node_id]:
                drifted.append(node_id)
    preserved = sorted(untouched - set(drifted))
    verdict: TriVerdict
    if report is None or report.overall_status is None:
        verdict = "UNKNOWN"
    else:
        verdict = report.overall_status
    if drifted:
        verdict = "FAIL"
    diff = {
        "commands": commands,
        "created_nodes": [] if outcome is None else list(outcome.created_nodes),
        "modified_nodes": [] if outcome is None else list(outcome.modified_nodes),
        "deleted_nodes": [] if outcome is None else list(outcome.deleted_nodes),
        "summary": {} if outcome is None else outcome.summary,
        "volume_mm3": None if outcome is None else outcome.solids.get("total_volume_mm3"),
        "branch": branch,
    }
    titles = [command["command"] for command in commands]
    plan_summary = f"{instruction.strip()} -> {', '.join(titles)}" if titles else instruction.strip()
    return ChangePreviewPayload(
        plan_summary=plan_summary,
        diff=diff,
        verdict=verdict,
        report=report,
        branch=branch,
        revision=None if outcome is None else outcome.revision,
        expected_revision=expected_revision,
        commands=commands,
        untouched_preserved=not drifted,
        preserved_node_ids=preserved,
        drifted_node_ids=drifted,
        repairs=repairs,
    )


def _failed_preview(
    *,
    instruction: str,
    commands: list[dict[str, Any]],
    branch: str,
    revision: int | None,
    expected_revision: int | None,
    report: VerificationReport | None,
    repairs: int,
    code: str,
    message: str,
    verdict: TriVerdict,
) -> ChangePreviewPayload:
    if code == "E409_REVISION_CONFLICT":
        verdict = "UNKNOWN"
    elif report is not None and report.overall_status == "FAIL":
        verdict = "FAIL"
    if verdict == "PASS":
        verdict = "UNKNOWN"
    return ChangePreviewPayload(
        plan_summary=instruction.strip(),
        diff={"commands": commands, "branch": branch},
        verdict=verdict,
        report=report,
        branch=branch,
        revision=revision,
        expected_revision=expected_revision,
        commands=commands,
        untouched_preserved=False,
        repairs=repairs,
        error_code=code,
        error_message=message,
    )
