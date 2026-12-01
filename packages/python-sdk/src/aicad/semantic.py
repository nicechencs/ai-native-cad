"""Pythonic builder for V2 SemanticCommand batches.

Each modeling call records one command in the shape produced by
``crates/cad-api``: ``{"command": "<snake_name>", "args": {...}}``.
Compiling the batch locally builds a CanonicalGraph the ``.aicad`` writer
already knows how to save. A running ``cad-cli`` is optional.
"""

from __future__ import annotations

import copy
import json
import math
import re
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from numbers import Real
from typing import Any

from aicad.curves import _parametric_curve_fields, decode_spline_blob, encode_spline_blob, sha256_hex
from aicad.graph import GraphBuilder, ir_node_ref, ir_quantity
from aicad.spatial import CoordFrame3D, Mat4
from aicad.units import Quantity, deg, mm


_ORIGIN = (0.0, 0.0, 0.0)
_Z_AXIS = (0.0, 0.0, 1.0)
_NEG_Z_AXIS = (0.0, 0.0, -1.0)
_X_AXIS = (1.0, 0.0, 0.0)
_MECHANICAL_LENGTHS = {
    "create_primitive_sphere": ("radius",),
    "create_primitive_torus": ("major_radius", "minor_radius"),
    "create_spur_gear": ("module", "face_width", "backlash", "bore_diameter", "hub_diameter", "hub_length"),
    "create_helical_gear": ("module", "face_width", "backlash", "bore_diameter"),
    "create_keyway_bore": ("shaft_diameter", "custom_width", "custom_depth"),
    "create_helical_spring": ("wire_diameter", "mean_diameter", "free_length"),
    "split_body": (),
}
_MECHANICAL_ANGLES = {
    "create_spur_gear": ("pressure_angle",),
    "create_helical_gear": ("pressure_angle", "helix_angle"),
}
_GEAR_COMMANDS = {"create_spur_gear", "create_helical_gear"}
_AXIS_DEFAULTS = {"axis_origin_mm": list(_ORIGIN), "axis_direction": list(_Z_AXIS)}
_COMMAND_DEFAULTS: dict[str, dict[str, Any]] = {
    "create_primitive_box": {"origin_mm": list(_ORIGIN)},
    "create_primitive_cylinder": {"origin_mm": list(_ORIGIN), "axis": list(_Z_AXIS)},
    "revolve_sketch": _AXIS_DEFAULTS,
    "create_primitive_sphere": {"origin_mm": list(_ORIGIN)},
    "create_primitive_torus": {"origin_mm": list(_ORIGIN), "axis": list(_Z_AXIS)},
    "create_spur_gear": {"origin_mm": list(_ORIGIN), "axis": list(_Z_AXIS), "keyway": False},
    "create_helical_gear": {"origin_mm": list(_ORIGIN), "axis": list(_Z_AXIS), "keyway": False},
    "create_keyway_bore": {
        "origin_mm": list(_ORIGIN), "axis": list(_NEG_Z_AXIS), "key_direction": list(_X_AXIS),
        "standard_din6885": True,
    },
    "create_helical_spring": {
        "origin_mm": list(_ORIGIN), "axis": list(_Z_AXIS), "end_style": "closed_ground", "left_handed": False,
    },
    "split_body": {"keep_positive": True},
    "create_hole": {"origin_mm": list(_ORIGIN), "axis": list(_NEG_Z_AXIS)},
    "insert_component": {
        "translation_mm": list(_ORIGIN),
        "rotation_deg": list(_ORIGIN),
        "grounded": False,
        "placeholder_envelope": False,
    },
    "shell_solid": {"inward": True, "open_faces": []},
    "mirror_feature": {"keep_original": True},
}


def normalize_semantic_command(command: Mapping[str, Any]) -> dict[str, Any]:
    """Copy a command and apply Rust field aliases and modeling defaults.

    Explicit values and any envelope metadata are preserved. Conflicting Boolean
    aliases raise ValueError, as they do when Rust deserializes the command.
    """
    if not isinstance(command, Mapping) or not isinstance(command.get("args"), Mapping):
        raise ValueError("expected a SemanticCommand object with an args mapping")
    name = command.get("command")
    if not isinstance(name, str):
        raise ValueError("missing a command name")

    args = dict(command["args"])
    if name == "boolean_solids":
        for alias, canonical in (("operation", "op"), ("base", "target"), ("solids", "tools")):
            if alias in args:
                if canonical in args:
                    raise ValueError(f"boolean_solids received both {alias!r} and {canonical!r}")
                args[canonical] = args.pop(alias)

    definition = args.get("definition")
    if (
        name == "pattern_feature"
        and isinstance(definition, Mapping)
        and definition.get("pattern") == "polar"
    ):
        polar = dict(definition)
        for key, value in _AXIS_DEFAULTS.items():
            polar.setdefault(key, value)
        args["definition"] = polar
    for key, value in _COMMAND_DEFAULTS.get(name, {}).items():
        args.setdefault(key, value)
    return copy.deepcopy({**command, "args": args})


def _semantic_command(method: Any) -> Any:
    """Mark a SemanticModelBuilder method whose name is a cad-api command."""
    method._aicad_semantic_command = True
    return method


CONTRACT_NODE_ID = "__design_contract"
_FNV_OFFSET = 0xCBF29CE484222325
_FNV_PRIME = 0x100000001B3
_IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_PARAM_NAME = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
_PART_NAME = re.compile(r"^[A-Za-z][A-Za-z0-9_]*$")
_FORMULA_WORDS = {
    "mm",
    "cm",
    "m",
    "in",
    "um",
    "deg",
    "rad",
    "N",
    "kN",
    "Pa",
    "MPa",
    "g",
    "kg",
    "min",
    "max",
    "abs",
    "sqrt",
    "sin",
    "cos",
    "tan",
    "dot",
    "cross",
    "norm",
    "normalize",
    "dist",
    "atan2",
    "rotate_vec",
    "pi",
}
_BODY_OPS = {
    "new_body": "new_body",
    "new": "new_body",
    "join": "join",
    "cut": "cut",
    "intersect": "intersect",
}
_BOOLEAN_OPS = {
    "union": "union",
    "subtract": "subtract",
    "cut": "subtract",
    "intersect": "intersect",
}
_FASTENER_STANDARDS = {
    "iso4762_counterbore",
    "iso10642_countersink",
    "metric_tap_drill",
    "metric_clearance",
}
_CLEARANCE = {"close", "normal", "loose"}
_MATE_KINDS = {
    "coincident",
    "concentric",
    "parallel",
    "perpendicular",
    "distance",
    "angle",
    "gear",
}
_PLANES = {"xy", "xz", "yz"}
_ANCHORS = {"point", "start", "end", "center", "midpoint"}
_FEATURE_COMMANDS = {
    "create_sketch": "sketch",
    "create_datum_point": "datum_point",
    "create_datum_frame": "datum_frame",
    "create_datum_plane": "datum_plane",
    "create_curve_3d": "curve_3d",
    "transform_solid": "transform",
    "create_primitive_box": "box",
    "create_primitive_cylinder": "cylinder",
    **{command: command.removeprefix("create_") for command in _MECHANICAL_LENGTHS},
    "create_primitive_sphere": "sphere",
    "create_primitive_torus": "torus",
    "extrude_sketch": "extrude",
    "revolve_sketch": "revolve",
    "sweep_profile": "sweep",
    "loft_sections": "loft",
    "create_hole": "hole",
    "fillet_edges": "fillet",
    "chamfer_edges": "chamfer",
    "shell_solid": "shell",
    "draft_faces": "draft",
    "pattern_feature": "pattern",
    "mirror_feature": "mirror",
    "boolean_solids": "boolean",
    "direct_face_edit": "face_edit",
    "insert_component": "component",
    "add_mate": "mate",
    "tag_topology": "tag",
    "add_design_assertion": "assertion",
    "create_sheet_metal_base_flange": "sheet_metal_base",
    "add_sheet_metal_flange": "sheet_metal_flange",
    "add_sheet_metal_curl": "sheet_metal_curl",
}


def fnv1a64(data: bytes) -> int:
    """FNV-1a 64-bit hash used by ``cad-api`` patch ids."""
    digest = _FNV_OFFSET
    for byte in data:
        digest ^= byte
        digest = (digest * _FNV_PRIME) & 0xFFFFFFFFFFFFFFFF
    return digest


def semantic_patch_id(commands: Sequence[Mapping[str, Any]]) -> str:
    """Return ``sem-empty`` or ``sem-`` plus the FNV-1a 64 of the command JSON."""
    if len(commands) == 0:
        return "sem-empty"
    payload = _compact_json(list(commands)).encode("utf-8")
    return f"sem-{fnv1a64(payload):016x}"


def line_entity(
    entity_id: str,
    start_mm: Sequence[float],
    end_mm: Sequence[float],
    *,
    construction: bool = False,
) -> dict[str, Any]:
    """One sketch line. Coordinates are millimetres."""
    _flag(construction, "construction")
    return {
        "kind": "line",
        "id": _entity_id(entity_id),
        "start_mm": _vec2(start_mm),
        "end_mm": _vec2(end_mm),
        "construction": construction,
    }


def circle_entity(
    entity_id: str,
    center_mm: Sequence[float],
    radius_mm: float,
    *,
    construction: bool = False,
) -> dict[str, Any]:
    """One sketch circle. ``radius_mm`` must be positive."""
    _flag(construction, "construction")
    radius = _num(radius_mm, "radius_mm")
    if radius <= 0.0:
        raise ValueError("circle radius must be positive")
    return {
        "kind": "circle",
        "id": _entity_id(entity_id),
        "center_mm": _vec2(center_mm),
        "radius_mm": radius,
        "construction": construction,
    }


def ellipse_entity(
    entity_id: str,
    center_mm: Sequence[float],
    rx_mm: float,
    ry_mm: float,
    *,
    rotation_deg: float = 0.0,
    start_angle_deg: float | None = None,
    end_angle_deg: float | None = None,
    segments: int | None = None,
    construction: bool = False,
) -> dict[str, Any]:
    """Create an ellipse or an elliptical arc when both angles are supplied."""
    _flag(construction, "construction")
    entity = {
        "kind": "ellipse",
        "id": _entity_id(entity_id),
        "center_mm": _vec2(center_mm),
        "rx_mm": _positive_num(rx_mm, "rx_mm"),
        "ry_mm": _positive_num(ry_mm, "ry_mm"),
        "rotation_deg": _num(rotation_deg, "rotation_deg"),
        "construction": construction,
    }
    if start_angle_deg is not None or end_angle_deg is not None:
        if start_angle_deg is None or end_angle_deg is None or start_angle_deg == end_angle_deg:
            raise ValueError("ellipse requires two distinct arc angles when either is set")
        entity["start_angle_deg"] = _num(start_angle_deg, "start_angle_deg")
        entity["end_angle_deg"] = _num(end_angle_deg, "end_angle_deg")
    if segments is not None:
        entity["segments"] = _sketch_segment_count(segments, "segments")
    return entity


def parametric_curve_entity(
    entity_id: str,
    t_min: str,
    t_max: str,
    x_expr: str,
    y_expr: str,
    *,
    t_param: str = "t",
    closed: bool = False,
    chord_tolerance_mm: float | None = None,
    max_samples: int | None = None,
    construction: bool = False,
) -> dict[str, Any]:
    """Create a 2D formula curve with string expressions for bounds and coordinates."""
    _flag(construction, "construction")
    fields = _parametric_curve_fields({
        "t_param": t_param, "t_min": t_min, "t_max": t_max, "x_expr": x_expr, "y_expr": y_expr,
        "closed": closed, "chord_tolerance_mm": chord_tolerance_mm, "max_samples": max_samples,
    }, spatial=False)
    return {
        "kind": "parametric_curve", "id": _entity_id(entity_id), **fields,
        "construction": construction,
    }


def polar_sketch_pattern(
    pattern_id: str,
    source_entity_ids: Sequence[str],
    center_mm: Sequence[float],
    count: Any,
    total_angle: Any,
    *,
    include_end: bool = False,
    join_into_closed_loop: bool = False,
) -> dict[str, Any]:
    """Repeat source entities around a center. Numeric angles are degrees."""
    _flag(include_end, "include_end")
    _flag(join_into_closed_loop, "join_into_closed_loop")
    return {
        "kind": "polar",
        "id": _entity_id(pattern_id),
        "source_entity_ids": _pattern_source_ids(source_entity_ids),
        "center_mm": _vec2(center_mm),
        "count": _count_input(count, maximum=256),
        "total_angle": _sketch_dim(total_angle, "angle"),
        "include_end": include_end,
        "join_into_closed_loop": join_into_closed_loop,
    }


def linear_sketch_pattern(
    pattern_id: str,
    source_entity_ids: Sequence[str],
    direction: Sequence[float],
    count: Any,
    spacing: Any,
    *,
    second_direction: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """Repeat source entities along one axis or a grid with a second axis."""
    pattern = {
        "kind": "linear",
        "id": _entity_id(pattern_id),
        "source_entity_ids": _pattern_source_ids(source_entity_ids),
        **_sketch_pattern_axis(direction, count, spacing),
    }
    if second_direction is not None:
        pattern["second_direction"] = _sketch_pattern_axis(**second_direction)
    return pattern


def extrude_depth_blind(distance: Any) -> dict[str, Any]:
    """Extrude by a length, a parameter name, or a wire-format DimInput."""
    return {"mode": "blind", "distance": _dimension_input(distance, "length")}


def extrude_depth_through_all() -> dict[str, Any]:
    """Extrude through the target body."""
    return {"mode": "through_all"}


def extrude_depth_up_to_next() -> dict[str, Any]:
    """Extrude to the next face of the target body."""
    return {"mode": "up_to_next"}


def extrude_depth_up_to_face(face: str) -> dict[str, Any]:
    """Extrude to a face selected by a topology reference expression."""
    if not _text(face, "face").strip():
        raise ValueError("face cannot be empty")
    return {"mode": "up_to_face", "face": face}


def rectangle_entity(
    entity_id: str,
    origin_mm: Sequence[float],
    width_mm: float,
    height_mm: float,
    *,
    centered: bool = False,
    construction: bool = False,
) -> dict[str, Any]:
    """One sketch rectangle. Width and height are millimetres."""
    _flag(centered, "centered")
    _flag(construction, "construction")
    width = _num(width_mm, "width_mm")
    height = _num(height_mm, "height_mm")
    if width <= 0.0 or height <= 0.0:
        raise ValueError("rectangle width and height must be positive")
    return {
        "kind": "rectangle",
        "id": _entity_id(entity_id),
        "origin_mm": _vec2(origin_mm),
        "width_mm": width,
        "height_mm": height,
        "centered": centered,
        "construction": construction,
    }


def spline_blob_entity(
    entity_id: str,
    blob: str,
    *,
    closed: bool = False,
    construction: bool = False,
) -> dict[str, Any]:
    """A sketch curve stored in a spline blob. ``blob`` is the blob handle."""
    _flag(closed, "closed")
    _flag(construction, "construction")
    if not isinstance(blob, str) or not blob.strip():
        raise ValueError("spline blob handle cannot be empty")
    return {
        "kind": "spline_blob",
        "id": _entity_id(entity_id),
        "blob": blob,
        "closed": closed,
        "construction": construction,
    }


def profile_loop(
    loop_id: str,
    entity_ids: Sequence[str],
    *,
    is_outer: bool = False,
) -> dict[str, Any]:
    """A profile made from sketch entity ids. ``is_outer`` defaults to false."""
    _flag(is_outer, "is_outer")
    if not isinstance(loop_id, str) or not loop_id.strip():
        raise ValueError("profile id cannot be empty")
    if not entity_ids:
        raise ValueError(f"sketch profile {loop_id!r} cannot be empty")
    ids = []
    for entity_id in entity_ids:
        if not isinstance(entity_id, str) or not entity_id.strip():
            raise ValueError("profile entity id cannot be empty")
        ids.append(entity_id)
    return {"id": loop_id, "entity_ids": ids, "is_outer": is_outer}


def polyline_entities(
    points: Sequence[Sequence[float]],
    *,
    prefix: str = "seg",
    closed: bool = True,
    construction: bool = False,
) -> list[dict[str, Any]]:
    """Turn a 2D point list into connected line entities."""
    _flag(closed, "closed")
    _flag(construction, "construction")
    if not isinstance(prefix, str) or not prefix.strip():
        raise ValueError("polyline prefix cannot be empty")
    coords = [_vec2(point) for point in points]
    if closed and len(coords) < 3:
        raise ValueError("a closed polyline needs at least 3 points")
    if not closed and len(coords) < 2:
        raise ValueError("a polyline needs at least 2 points")
    count = len(coords) if closed else len(coords) - 1
    return [
        line_entity(
            f"{prefix}_{index + 1}",
            coords[index],
            coords[(index + 1) % len(coords)],
            construction=construction,
        )
        for index in range(count)
    ]


def topo_query_all_faces() -> str:
    """Return a deterministic ``TopoRef::Query`` selector matching all active faces."""
    return _compact_json(
        {
            "Query": {
                "entity_kind": "Face",
                "filters": [],
                "tie_breakers": [],
                "require_unique": False,
            }
        }
    )


def topo_query_edges_in_bbox(
    min_mm: Sequence[float],
    max_mm: Sequence[float],
    *,
    circle_only: bool = False,
) -> str:
    """Return a deterministic ``TopoRef::Query`` selector for edges inside ``[min_mm, max_mm]``."""
    _flag(circle_only, "circle_only")
    lo = _vec3(min_mm)
    hi = _vec3(max_mm)
    if any(a > b for a, b in zip(lo, hi)):
        raise ValueError("min_mm must be componentwise <= max_mm")
    filters: list[dict[str, Any]] = [{"WithinBBox": {"min_mm": lo, "max_mm": hi}}]
    if circle_only:
        filters.append({"Curve": "Circle"})
    return _compact_json(
        {
            "Query": {
                "entity_kind": "Edge",
                "filters": filters,
                "tie_breakers": [],
                "require_unique": False,
            }
        }
    )


def _positive_num(value: Any, label: str) -> float:
    number = _num(value, label)
    if number <= 0.0:
        raise ValueError(f"{label} must be positive")
    return number


def _non_negative_num(value: Any, label: str) -> float:
    number = _num(value, label)
    if number < 0.0:
        raise ValueError(f"{label} must be non-negative")
    return number


def _datum_plane(plane: str, offset_mm: float = 0.0) -> str | dict[str, Any]:
    if offset_mm == 0.0:
        return plane
    return {
        "kind": "datum",
        "plane": plane,
        "offset": {
            "binding": "literal",
            "dimension": "length",
            "value": float(offset_mm),
            "unit": "mm",
        },
    }


def frame_plane(frame: str, offset: Any = None) -> dict[str, Any]:
    """Use the XY plane of a datum frame, optionally offset along its local Z axis."""
    if not isinstance(frame, str) or not frame.strip():
        raise ValueError("frame must be a non-empty string")
    plane: dict[str, Any] = {"kind": "frame_ref", "frame": frame}
    if offset is not None:
        plane["offset"] = _sketch_dim(offset, "length")
    return plane


def plane_ref(plane: str, offset: Any = None) -> dict[str, Any]:
    """Reference a ``datum_plane`` node, optionally offset along its local normal."""
    if not isinstance(plane, str) or not plane.strip():
        raise ValueError("plane must be a non-empty string")
    ref: dict[str, Any] = {"kind": "plane_ref", "plane": plane}
    if offset is not None:
        ref["offset"] = _sketch_dim(offset, "length")
    return ref


def datum_point_ref(node_id: str) -> dict[str, Any]:
    """Reference a ``datum_point`` node as a :class:`Point3Input`."""
    if not isinstance(node_id, str) or not node_id.strip():
        raise ValueError("node_id must be a non-empty string")
    return {"source": "datum_point", "node_id": node_id}


def point3_literal(position_mm: Sequence[float]) -> dict[str, Any]:
    """Construct a literal millimeter :class:`Point3Input`."""
    return {"source": "literal", "position_mm": list(_vec3(position_mm))}


def datum_plane_from_frame_def(
    frame: str,
    plane: str = "xy",
    offset: Any = None,
) -> dict[str, Any]:
    """Construct a ``from_frame`` definition for :meth:`SemanticModelBuilder.create_datum_plane`."""
    if not isinstance(frame, str) or not frame.strip():
        raise ValueError("frame must be a non-empty string")
    if not isinstance(plane, str) or plane not in _PLANES:
        raise ValueError("plane must be xy, xz, or yz")
    definition: dict[str, Any] = {"mode": "from_frame", "frame": frame, "plane": plane}
    if offset is not None:
        definition["offset"] = _sketch_dim(offset, "length")
    return definition


def _recipe_prefix(prefix: str) -> str:
    if not isinstance(prefix, str) or not prefix.strip():
        raise ValueError("node_id_prefix cannot be empty")
    return prefix.strip()


@dataclass
class _LiveNode:
    id: str
    name: str
    kind: str
    output_type: str
    inputs: dict[str, Any]
    metadata: dict[str, str] = field(default_factory=dict)
    state: dict[str, str] = field(default_factory=lambda: {"status": "valid"})
    refs: set[str] = field(default_factory=set)
    outline: bool = True


class SemanticModelBuilder:
    """Record a SemanticCommand batch and the graph those commands describe."""

    def __init__(self) -> None:
        self.commands: list[dict[str, Any]] = []
        self.parameters: dict[str, dict[str, Any]] = {}
        self.nodes: dict[str, _LiveNode] = {}
        self.outline: list[str] = []
        self.blobs: dict[str, dict[str, Any]] = {}

    @_semantic_command
    def upsert_parameter(
        self, name: str, value: Any, formula: str | None = None, *, ir_type: str | None = None
    ) -> str:
        """Add or replace a named parameter. ``name`` is the parameter id.

        ``value`` is a :class:`Quantity`, ``int``, ``bool``, or ``str``.
        A bare float is rejected so a length is not stored without a unit.
        Pass three numeric components with ``ir_type="vec3_length"`` (millimetres)
        or ``ir_type="vec3_dir"`` (unitless) to define a vector parameter.
        ``formula`` is omitted from the command when it is ``None``.
        """
        parameter_name = _parameter_name(name)
        if ir_type in {"vec3_length", "vec3_dir"}:
            ir_value = _vec3_ir(_vec3(value))
            raw_value = ir_value
        else:
            inferred_type, ir_value, raw_value = _parameter_binding(value)
            if ir_type is not None and ir_type != inferred_type:
                raise TypeError(f"parameter type {ir_type!r} does not match {inferred_type!r}")
            ir_type = inferred_type
        if formula is not None:
            if not isinstance(formula, str) or not formula.strip():
                raise ValueError("formula must be a non-empty string or None")
            for dep in _formula_dependencies(formula, parameter_name):
                if dep not in self.parameters:
                    raise ValueError(f"formula refers to unknown parameter {dep!r}")
        args: dict[str, Any] = {"name": parameter_name, "ir_type": ir_type, "value": ir_value}
        if formula is not None:
            args["formula"] = formula
        self._ingest(
            {"command": "upsert_parameter", "args": args},
            pending_parameter={
                "name": parameter_name,
                "ir_type": ir_type,
                "raw_value": raw_value,
                "formula": formula,
            },
        )
        return parameter_name

    @_semantic_command
    def set_design_contract(
        self,
        part_name: str,
        *,
        summary: str | None = None,
        material: str | None = None,
        manufacturing_method: str | None = None,
        attributes: Mapping[str, str] | None = None,
    ) -> str:
        """Store the part contract on the reserved ``__design_contract`` node."""
        if not isinstance(part_name, str) or _PART_NAME.fullmatch(part_name) is None:
            raise ValueError(
                "design contract part_name must start with a letter and contain only letters, digits, and underscores"
            )
        contract: dict[str, Any] = {"part_name": part_name}
        if summary is not None:
            contract["summary"] = _text(summary, "summary")
        if material is not None:
            contract["material"] = _text(material, "material")
        if manufacturing_method is not None:
            contract["manufacturing_method"] = _text(manufacturing_method, "manufacturing_method")
        if attributes:
            if not isinstance(attributes, Mapping):
                raise TypeError("attributes must be a mapping of strings")
            contract["attributes"] = {
                _text(key, "attribute name"): _text(attributes[key], f"attribute {key!r}")
                for key in sorted(attributes)
            }
        self._ingest({"command": "set_design_contract", "args": {"contract": contract}})
        return CONTRACT_NODE_ID

    def add_spline_blob(
        self,
        handle: str,
        points: Sequence[Sequence[float]],
        degree: int = 3,
        closed: bool = False,
    ) -> str:
        """Store a spline blob on the document. This is not a SemanticCommand.

        Sketch entities reference ``handle``. The bytes are written when the
        project is saved.
        """
        blob_handle = _handle(handle)
        if blob_handle in self.blobs:
            raise ValueError(f"blob {blob_handle!r} already exists")
        payload = encode_spline_blob(points, degree=degree, closed=closed)
        decoded = decode_spline_blob(payload)
        self.blobs[blob_handle] = {
            "points": decoded["points"],
            "degree": decoded["degree"],
            "closed": decoded["closed"],
            "sha256": sha256_hex(payload),
            "byte_len": len(payload),
            "relative_path": f"blobs/splines/{sha256_hex(payload)}.bin",
        }
        return blob_handle

    def create_box(
        self,
        name: str,
        width: Any,
        depth: Any,
        height: Any,
        *,
        node_id: str | None = None,
        origin_mm: Sequence[float] = (0.0, 0.0, 0.0),
    ) -> str:
        """Box primitive. Bare numbers are millimetres. A string names a length parameter."""
        identifier = self._allocate(name, node_id, "box")
        self._ingest(
            {
                "command": "create_primitive_box",
                "args": {
                    "node_id": identifier,
                    "name": _feature_name(name),
                    "width": self._dim(width, "length"),
                    "depth": self._dim(depth, "length"),
                    "height": self._dim(height, "length"),
                    "origin_mm": _vec3(origin_mm),
                },
            }
        )
        return identifier

    def create_cylinder(
        self,
        name: str,
        radius: Any,
        height: Any,
        *,
        node_id: str | None = None,
        origin_mm: Sequence[float] = (0.0, 0.0, 0.0),
        axis: Sequence[float] = (0.0, 0.0, 1.0),
    ) -> str:
        """Cylinder primitive. Bare numbers are millimetres."""
        identifier = self._allocate(name, node_id, "cylinder")
        self._ingest(
            {
                "command": "create_primitive_cylinder",
                "args": {
                    "node_id": identifier,
                    "name": _feature_name(name),
                    "radius": self._dim(radius, "length"),
                    "height": self._dim(height, "length"),
                    "origin_mm": _vec3(origin_mm),
                    "axis": _direction(axis, "cylinder axis"),
                },
            }
        )
        return identifier

    @_semantic_command
    def create_datum_point(
        self,
        name: str,
        position_mm: Sequence[float],
        *,
        parent_frame: str | None = None,
        node_id: str | None = None,
    ) -> str:
        """Create a point in millimetres in world or parent-frame coordinates."""
        identifier = self._allocate(name, node_id, "datum_point")
        args: dict[str, Any] = {
            "node_id": identifier, "name": _feature_name(name), "position_mm": position_mm
        }
        if parent_frame is not None:
            args["parent_frame"] = parent_frame
        self._ingest({"command": "create_datum_point", "args": args})
        return identifier

    @_semantic_command
    def create_datum_frame(
        self,
        name: str,
        definition: Mapping[str, Any] | CoordFrame3D,
        *,
        parent_frame: str | None = None,
        node_id: str | None = None,
    ) -> str:
        """Create a coordinate frame in world or parent-frame coordinates."""
        identifier = self._allocate(name, node_id, "datum_frame")
        if isinstance(definition, CoordFrame3D):
            definition = definition.to_datum_frame_definition()
        args: dict[str, Any] = {
            "node_id": identifier, "name": _feature_name(name), "definition": definition
        }
        if parent_frame is not None:
            args["parent_frame"] = parent_frame
        self._ingest({"command": "create_datum_frame", "args": args})
        return identifier

    @_semantic_command
    def create_datum_plane(
        self,
        name: str,
        definition: Mapping[str, Any],
        *,
        node_id: str | None = None,
    ) -> str:
        """Create a datum plane from a frame, datum offset, three points, or a 3D curve."""
        identifier = self._allocate(name, node_id, "datum_plane")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "definition": definition,
        }
        self._ingest({"command": "create_datum_plane", "args": args})
        return identifier

    def create_datum_plane_from_frame(
        self,
        name: str,
        frame: str,
        *,
        plane: str = "xy",
        offset: Any = None,
        node_id: str | None = None,
    ) -> str:
        """Create a datum plane aligned to ``xy``, ``xz``, or ``yz`` of ``frame``."""
        return self.create_datum_plane(
            name,
            datum_plane_from_frame_def(frame, plane=plane, offset=offset),
            node_id=node_id,
        )

    @_semantic_command
    def create_curve_3d(
        self,
        name: str,
        definition: Mapping[str, Any],
        *,
        parent_frame: str | None = None,
        node_id: str | None = None,
    ) -> str:
        """Create a parametric 3D curve in world or parent-frame coordinates."""
        identifier = self._allocate(name, node_id, "curve_3d")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "definition": definition,
        }
        if parent_frame is not None:
            args["parent_frame"] = parent_frame
        self._ingest({"command": "create_curve_3d", "args": args})
        return identifier

    def create_parametric_curve_3d(
        self,
        name: str,
        t_min: str,
        t_max: str,
        x_expr: str,
        y_expr: str,
        z_expr: str,
        *,
        t_param: str = "t",
        closed: bool = False,
        chord_tolerance_mm: float | None = None,
        max_samples: int | None = None,
        parent_frame: str | None = None,
        node_id: str | None = None,
    ) -> str:
        """Create a 3D formula curve in world or parent-frame coordinates."""
        return self.create_curve_3d(
            name,
            {
                "kind": "parametric", "t_param": t_param, "t_min": t_min, "t_max": t_max,
                "x_expr": x_expr, "y_expr": y_expr, "z_expr": z_expr, "closed": closed,
                "chord_tolerance_mm": chord_tolerance_mm, "max_samples": max_samples,
            },
            parent_frame=parent_frame,
            node_id=node_id,
        )

    def create_spline_3d(
        self,
        name: str,
        points: Sequence[str | Sequence[float] | Mapping[str, Any]],
        *,
        closed: bool = False,
        parent_frame: str | None = None,
        start_tangent: Sequence[float] | None = None,
        end_tangent: Sequence[float] | None = None,
        samples_per_span: int | None = None,
        node_id: str | None = None,
    ) -> str:
        """Create an interpolating 3D spline from datum point ids, XYZ tuples, or Point3Inputs."""
        if isinstance(points, (str, bytes)) or not isinstance(points, Sequence):
            raise TypeError(
                "points must be a sequence of datum point ids, XYZ sequences, or Point3Input mappings"
            )
        point_inputs: list[dict[str, Any]] = []
        for pt in points:
            if isinstance(pt, str):
                self._require_node(pt, "point3")
                point_inputs.append(datum_point_ref(pt))
            elif isinstance(pt, Mapping):
                point_inputs.append(_point3_input(pt))
            elif isinstance(pt, Sequence) and not isinstance(pt, bytes):
                point_inputs.append(point3_literal(pt))
            else:
                raise TypeError(
                    "each spline point must be a datum_point node id, a 3-number sequence, or a Point3Input mapping"
                )
        definition: dict[str, Any] = {
            "kind": "spline_interpolate",
            "points": point_inputs,
            "closed": closed,
        }
        if start_tangent is not None:
            definition["start_tangent"] = _direction(start_tangent, "start_tangent")
        if end_tangent is not None:
            definition["end_tangent"] = _direction(end_tangent, "end_tangent")
        if samples_per_span is not None:
            definition["samples_per_span"] = samples_per_span
        return self.create_curve_3d(
            name,
            definition,
            parent_frame=parent_frame,
            node_id=node_id,
        )

    @_semantic_command
    def transform_solid(
        self,
        name: str,
        solid: str,
        transform: Mapping[str, Any] | Mat4,
        *,
        copy: bool = False,
        node_id: str | None = None,
    ) -> str:
        """Apply a rigid transform to a solid, optionally keeping the original."""
        identifier = self._allocate(name, node_id, "transform")
        if isinstance(transform, Mat4):
            transform = transform.to_matrix_transform_spec()
        args = {
            "node_id": identifier,
            "name": _feature_name(name),
            "solid": solid,
            "transform": transform,
            "copy": copy,
        }
        self._ingest({"command": "transform_solid", "args": args})
        return identifier

    @_semantic_command
    def create_sketch(
        self,
        name: str,
        plane: str | Mapping[str, Any] = "xy",
        *,
        node_id: str | None = None,
        entities: Sequence[Mapping[str, Any]] | None = None,
        profiles: Sequence[Mapping[str, Any]] | None = None,
        constraints: Sequence[Mapping[str, Any]] | None = None,
        patterns: Sequence[Mapping[str, Any]] | None = None,
    ) -> str:
        """Sketch on ``xy``, ``xz``, ``yz``, or a plane object."""
        identifier = self._allocate(name, node_id, "sketch")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "plane": _plane(plane),
        }
        if entities:
            args["entities"] = entities
        if profiles:
            args["profiles"] = profiles
        if constraints:
            args["constraints"] = constraints
        if patterns:
            args["patterns"] = patterns
        self._ingest({"command": "create_sketch", "args": args})
        return identifier

    def extrude(
        self,
        name: str,
        sketch: str,
        distance: Any,
        *,
        depth_spec: Mapping[str, Any] | None = None,
        node_id: str | None = None,
        direction: Sequence[float] | None = None,
        symmetric: bool = False,
        operation: str = "new_body",
        target: str | None = None,
    ) -> str:
        """Extrude a sketch. A numeric ``distance`` is millimetres."""
        _flag(symmetric, "symmetric")
        identifier = self._allocate(name, node_id, "extrude")
        self._require_node(sketch, "sketch")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "sketch": sketch,
            "distance": self._dim(distance, "length"),
        }
        if direction is not None:
            args["direction"] = _direction(direction, "extrude direction")
        if depth_spec is not None:
            args["depth_spec"] = depth_spec
        args["symmetric"] = symmetric
        args["operation"] = _body_op(operation)
        if target is not None:
            self._require_node(target, "solid")
            args["target"] = target
        self._ingest({"command": "extrude_sketch", "args": args})
        return identifier

    def revolve(
        self,
        name: str,
        sketch: str,
        angle: Any,
        *,
        node_id: str | None = None,
        axis_origin_mm: Sequence[float] = (0.0, 0.0, 0.0),
        axis_direction: Sequence[float] = (0.0, 0.0, 1.0),
        axis_frame: str | None = None,
        axis_point: str | None = None,
        operation: str = "new_body",
        target: str | None = None,
    ) -> str:
        """Revolve a sketch. A numeric ``angle`` is degrees."""
        identifier = self._allocate(name, node_id, "revolve")
        self._require_node(sketch, "sketch")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "sketch": sketch,
            "axis_origin_mm": _vec3(axis_origin_mm),
            "axis_direction": _direction(axis_direction, "revolve axis"),
            "angle": self._dim(angle, "angle"),
            "operation": _body_op(operation),
        }
        if axis_frame is not None:
            self._require_node(axis_frame, "frame")
            args["axis_frame"] = axis_frame
        if axis_point is not None:
            self._require_node(axis_point, "point3")
            args["axis_point"] = axis_point
        if target is not None:
            self._require_node(target, "solid")
            args["target"] = target
        self._ingest({"command": "revolve_sketch", "args": args})
        return identifier

    def sweep(
        self,
        name: str,
        profile: str,
        path: str | Sequence[Sequence[float]] | Mapping[str, Any],
        *,
        node_id: str | None = None,
        keep_normal: bool = False,
        twist_angle: Any = None,
        end_scale: float | None = None,
    ) -> str:
        """Sweep a sketch profile along another sketch, a 3D curve, or a 3D polyline."""
        _flag(keep_normal, "keep_normal")
        identifier = self._allocate(name, node_id, "sweep")
        self._require_node(profile, "sketch")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "profile": profile,
            "path": self._sweep_path(path),
            "keep_normal": keep_normal,
        }
        if twist_angle is not None:
            args["twist_angle"] = self._dim(twist_angle, "angle")
        if end_scale is not None:
            args["end_scale"] = _positive_num(end_scale, "end_scale")
        self._ingest({"command": "sweep_profile", "args": args})
        return identifier

    def loft(
        self,
        name: str,
        sections: Sequence[str],
        *,
        node_id: str | None = None,
        guides: Sequence[str] | None = None,
        closed: bool = False,
        as_surface: bool = False,
    ) -> str:
        """Loft through two or more sketch sections."""
        _flag(closed, "closed")
        _flag(as_surface, "as_surface")
        identifier = self._allocate(name, node_id, "loft")
        section_ids = self._sketch_ids(sections, "loft section")
        if len(section_ids) < 2:
            raise ValueError("loft requires at least 2 section sketches")
        guide_ids = self._loft_guide_ids([] if guides is None else guides, section_ids)
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "sections": section_ids,
        }
        if guide_ids:
            args["guides"] = guide_ids
        args["closed"] = closed
        args["as_surface"] = as_surface
        self._ingest({"command": "loft_sections", "args": args})
        return identifier

    @_semantic_command
    def create_hole(
        self,
        name: str,
        solid: str,
        diameter: Any,
        *,
        node_id: str | None = None,
        origin_mm: Sequence[float] = (0.0, 0.0, 0.0),
        axis: Sequence[float] = (0.0, 0.0, -1.0),
        depth: Any = "through_all",
        profile: str = "simple",
        target_face: str | None = None,
        bore_diameter: Any = None,
        bore_depth: Any = None,
        sink_diameter: Any = None,
        sink_angle: Any = None,
    ) -> str:
        """Generic hole. ``profile`` is ``simple``, ``counterbore``, or ``countersink``."""
        identifier = self._allocate(name, node_id, "hole")
        self._require_node(solid, "solid")
        definition: dict[str, Any] = {
            "hole": "generic",
            "diameter": self._dim(diameter, "length"),
            "depth": self._hole_depth(depth),
            "profile": self._hole_profile(
                profile,
                bore_diameter,
                bore_depth,
                sink_diameter,
                sink_angle,
            ),
        }
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "solid": solid,
        }
        face = _optional_text(target_face, "target_face")
        if face is not None:
            args["target_face"] = face
        args["origin_mm"] = _vec3(origin_mm)
        args["axis"] = _direction(axis, "hole axis")
        args["definition"] = definition
        self._ingest({"command": "create_hole", "args": args})
        return identifier

    def create_std_fastener_hole(
        self,
        name: str,
        solid: str,
        standard: str,
        designation: str,
        *,
        node_id: str | None = None,
        clearance_class: str | None = None,
        depth: Any = "through_all",
        thread_depth: Any = None,
        origin_mm: Sequence[float] = (0.0, 0.0, 0.0),
        axis: Sequence[float] = (0.0, 0.0, -1.0),
        target_face: str | None = None,
    ) -> str:
        """Catalog hole such as ``iso4762_counterbore`` or ``metric_tap_drill``.

        The command is still ``create_hole`` with ``hole: standard``.
        """
        if standard not in _FASTENER_STANDARDS:
            raise ValueError(
                "standard must be iso4762_counterbore, iso10642_countersink, "
                f"metric_tap_drill, or metric_clearance, got {standard!r}"
            )
        if not isinstance(designation, str) or not designation.strip():
            raise ValueError("fastener designation cannot be empty")
        if clearance_class is not None and clearance_class not in _CLEARANCE:
            raise ValueError("clearance_class must be close, normal, or loose")
        identifier = self._allocate(name, node_id, "hole")
        self._require_node(solid, "solid")
        definition: dict[str, Any] = {
            "hole": "standard",
            "standard": standard,
            "designation": designation,
        }
        if clearance_class is not None:
            definition["clearance_class"] = clearance_class
        definition["depth"] = self._hole_depth(depth)
        if thread_depth is not None:
            definition["thread_depth"] = self._dim(thread_depth, "length")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "solid": solid,
        }
        face = _optional_text(target_face, "target_face")
        if face is not None:
            args["target_face"] = face
        args["origin_mm"] = _vec3(origin_mm)
        args["axis"] = _direction(axis, "hole axis")
        args["definition"] = definition
        self._ingest({"command": "create_hole", "args": args})
        return identifier

    def fillet(
        self,
        name: str,
        solid: str,
        radius: Any,
        *,
        node_id: str | None = None,
        edges: Sequence[str] | None = None,
        end_radius: Any = None,
    ) -> str:
        """Round edges of a solid. A numeric radius is millimetres."""
        identifier = self._allocate(name, node_id, "fillet")
        self._require_node(solid, "solid")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "solid": solid,
        }
        selectors = _selectors(edges, "edge")
        if selectors:
            args["edges"] = selectors
        args["radius"] = self._dim(radius, "length")
        if end_radius is not None:
            args["end_radius"] = end_radius
        self._ingest({"command": "fillet_edges", "args": args})
        return identifier

    def chamfer(
        self,
        name: str,
        solid: str,
        distance: Any,
        *,
        node_id: str | None = None,
        edges: Sequence[str] | None = None,
        distance2: Any = None,
        angle: Any = None,
    ) -> str:
        """Chamfer edges. Distances are millimetres. ``angle`` is degrees."""
        identifier = self._allocate(name, node_id, "chamfer")
        self._require_node(solid, "solid")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "solid": solid,
        }
        selectors = _selectors(edges, "edge")
        if selectors:
            args["edges"] = selectors
        args["distance"] = self._dim(distance, "length")
        if distance2 is not None:
            args["distance2"] = self._dim(distance2, "length")
        if angle is not None:
            args["angle"] = self._dim(angle, "angle")
        self._ingest({"command": "chamfer_edges", "args": args})
        return identifier

    def shell(
        self,
        name: str,
        solid: str,
        thickness: Any,
        *,
        node_id: str | None = None,
        open_faces: Sequence[str] | None = None,
        inward: bool = True,
    ) -> str:
        """Hollow a solid. A numeric thickness is millimetres."""
        _flag(inward, "inward")
        identifier = self._allocate(name, node_id, "shell")
        self._require_node(solid, "solid")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "solid": solid,
        }
        args["open_faces"] = _selectors(open_faces, "face")
        args["thickness"] = self._dim(thickness, "length")
        args["inward"] = inward
        self._ingest({"command": "shell_solid", "args": args})
        return identifier

    def linear_pattern(
        self,
        name: str,
        solid: str,
        direction: Sequence[float],
        count: Any,
        spacing: Any,
        *,
        node_id: str | None = None,
        second_direction: tuple[Sequence[float], Any, Any] | None = None,
        frame: str | None = None,
    ) -> str:
        """Linear pattern. ``count`` is an int or an int parameter id."""
        definition: dict[str, Any] = {
            "pattern": "linear",
            "direction": direction,
            "count": count,
            "spacing": spacing,
        }
        if second_direction is not None:
            second_dir, second_count, second_spacing = second_direction
            definition["second_direction"] = {
                "direction": second_dir,
                "count": second_count,
                "spacing": second_spacing,
            }
        if frame is not None:
            self._require_node(frame, "frame")
            definition["frame"] = frame
        return self.pattern_feature(name, solid, definition, node_id=node_id)

    def polar_pattern(
        self,
        name: str,
        solid: str,
        count: Any,
        total_angle: Any,
        *,
        node_id: str | None = None,
        axis_origin_mm: Sequence[float] = (0.0, 0.0, 0.0),
        axis_direction: Sequence[float] = (0.0, 0.0, 1.0),
        radius: Any = None,
        start_angle: Any = None,
        frame: str | None = None,
        axis_point: str | None = None,
    ) -> str:
        """Polar pattern. A numeric ``total_angle`` is degrees."""
        definition: dict[str, Any] = {
            "pattern": "polar",
            "axis_origin_mm": axis_origin_mm,
            "axis_direction": axis_direction,
            "count": count,
            "total_angle": total_angle,
            "radius": radius,
            "start_angle": start_angle,
        }
        if frame is not None:
            self._require_node(frame, "frame")
            definition["frame"] = frame
        if axis_point is not None:
            self._require_node(axis_point, "point3")
            definition["axis_point"] = axis_point
        return self.pattern_feature(name, solid, definition, node_id=node_id)

    def mirror(
        self,
        name: str,
        solid: str,
        plane: str | Mapping[str, Any],
        *,
        node_id: str | None = None,
        keep_original: bool = True,
    ) -> str:
        """Mirror a solid across a datum plane or a plane object."""
        _flag(keep_original, "keep_original")
        identifier = self._allocate(name, node_id, "mirror")
        self._require_node(solid, "solid")
        self._ingest(
            {
                "command": "mirror_feature",
                "args": {
                    "node_id": identifier,
                    "name": _feature_name(name),
                    "solid": solid,
                    "plane": _plane(plane),
                    "keep_original": keep_original,
                },
            }
        )
        return identifier

    def boolean(
        self,
        name: str,
        op: str,
        target: str,
        tools: Sequence[str],
        *,
        node_id: str | None = None,
    ) -> str:
        """Boolean ``union``, ``subtract``, or ``intersect``."""
        identifier = self._allocate(name, node_id, "boolean")
        self._require_node(target, "solid")
        tool_ids = [self._require_node(tool, "solid").id for tool in tools]
        if not tool_ids:
            raise ValueError("boolean feature requires at least one tool solid")
        self._ingest(
            {
                "command": "boolean_solids",
                "args": {
                    "node_id": identifier,
                    "name": _feature_name(name),
                    "op": _boolean_op(op),
                    "target": target,
                    "tools": tool_ids,
                },
            }
        )
        return identifier

    @_semantic_command
    def create_sheet_metal_base_flange(
        self,
        name: str,
        sketch: str,
        thickness: Any,
        default_bend_radius: Any,
        *,
        k_factor: float | None = None,
        relief: Mapping[str, Any] | None = None,
        node_id: str | None = None,
    ) -> str:
        """Create a sheet-metal base flange solid from a closed 2D sketch."""
        self._require_node(sketch, "sketch")
        identifier = self._allocate(name, node_id, "sheet_metal_base")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "sketch": sketch,
            "thickness": self._dim(thickness, "length"),
            "default_bend_radius": self._dim(default_bend_radius, "length"),
        }
        if k_factor is not None:
            k_val = _num(k_factor, "k_factor")
            if k_val <= 0.0 or k_val >= 1.0:
                raise ValueError("k_factor must lie strictly within (0, 1)")
            args["k_factor"] = k_val
        if relief is not None:
            args["relief"] = relief
        self._ingest({"command": "create_sheet_metal_base_flange", "args": args})
        return identifier

    @_semantic_command
    def add_sheet_metal_flange(
        self,
        name: str,
        solid: str,
        bend_line_start_mm: Sequence[float],
        bend_line_end_mm: Sequence[float],
        sheet_normal: Sequence[float],
        outward_dir: Sequence[float],
        angle: Any,
        flange_length: Any,
        *,
        bend_side: str = "up",
        bend_position: str = "bend_outside",
        inner_radius: Any | None = None,
        k_factor: float | None = None,
        start_offset: Any | None = None,
        end_offset: Any | None = None,
        edge_ref: str | None = None,
        relief: Mapping[str, Any] | None = None,
        holes: Sequence[Mapping[str, Any]] = (),
        profile_2d: Sequence[Sequence[float]] | None = None,
        node_id: str | None = None,
    ) -> str:
        """Add an edge flange with concentric cylindrical bend faces and optional reliefs/holes/profile."""
        self._require_node(solid, "solid")
        if bend_position not in {"bend_outside", "material_inside", "material_outside"}:
            raise ValueError(
                "bend_position must be one of 'bend_outside', 'material_inside', 'material_outside'"
            )
        identifier = self._allocate(name, node_id, "sheet_metal_flange")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "solid": solid,
            "bend_line_start_mm": _vec3(bend_line_start_mm),
            "bend_line_end_mm": _vec3(bend_line_end_mm),
            "sheet_normal": _vec3(sheet_normal),
            "outward_dir": _vec3(outward_dir),
            "bend_side": bend_side,
            "angle": self._dim(angle, "angle"),
            "flange_length": self._dim(flange_length, "length"),
        }
        if bend_position != "bend_outside":
            args["bend_position"] = bend_position
        if edge_ref is not None:
            args["edge_ref"] = str(edge_ref)
        if inner_radius is not None:
            args["inner_radius"] = self._dim(inner_radius, "length")
        if k_factor is not None:
            k_val = _num(k_factor, "k_factor")
            if k_val <= 0.0 or k_val >= 1.0:
                raise ValueError("k_factor must lie strictly within (0, 1)")
            args["k_factor"] = k_val
        if start_offset is not None:
            args["start_offset"] = self._dim(start_offset, "length")
        if end_offset is not None:
            args["end_offset"] = self._dim(end_offset, "length")
        if relief is not None:
            args["relief"] = relief
        if holes:
            args["holes"] = holes
        if profile_2d is not None:
            pts = list(profile_2d)
            if len(pts) < 3:
                raise ValueError("profile_2d requires at least 3 [u, v] vertices")
            validated_pts: list[list[float]] = []
            for pt in pts:
                coords = list(pt)
                if len(coords) != 2:
                    raise ValueError("each profile_2d point must contain exactly 2 numbers [u, v]")
                validated_pts.append([_num(coords[0], "profile_2d u"), _num(coords[1], "profile_2d v")])
            args["profile_2d"] = validated_pts
        self._ingest({"command": "add_sheet_metal_flange", "args": args})
        return identifier

    @_semantic_command
    def add_sheet_metal_curl(
        self,
        name: str,
        solid: str,
        edge_start_mm: Sequence[float],
        edge_end_mm: Sequence[float],
        sheet_normal: Sequence[float],
        outward_dir: Sequence[float],
        inner_radius: Any,
        sweep_angle: Any,
        *,
        bend_side: str = "up",
        lead_in: Any | None = None,
        symmetric_u_crimp: bool = False,
        k_factor: float | None = None,
        relief: Mapping[str, Any] | None = None,
        node_id: str | None = None,
    ) -> str:
        """Add a rolled hem, hinge curl, or symmetric U-crimp wire barrel."""
        self._require_node(solid, "solid")
        _flag(symmetric_u_crimp, "symmetric_u_crimp")
        identifier = self._allocate(name, node_id, "sheet_metal_curl")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "solid": solid,
            "edge_start_mm": _vec3(edge_start_mm),
            "edge_end_mm": _vec3(edge_end_mm),
            "sheet_normal": _vec3(sheet_normal),
            "outward_dir": _vec3(outward_dir),
            "bend_side": bend_side,
            "inner_radius": self._dim(inner_radius, "length"),
            "sweep_angle": self._dim(sweep_angle, "angle"),
            "symmetric_u_crimp": symmetric_u_crimp,
        }
        if lead_in is not None:
            args["lead_in"] = self._dim(lead_in, "length")
        if k_factor is not None:
            k_val = _num(k_factor, "k_factor")
            if k_val <= 0.0 or k_val >= 1.0:
                raise ValueError("k_factor must lie strictly within (0, 1)")
            args["k_factor"] = k_val
        if relief is not None:
            args["relief"] = relief
        self._ingest({"command": "add_sheet_metal_curl", "args": args})
        return identifier

    def set_suppressed(self, node_id: str, suppressed: bool = True) -> str:
        """Suppress or restore a node."""
        _flag(suppressed, "suppressed")
        self._require_node(node_id)
        self._ingest(
            {
                "command": "set_node_suppressed",
                "args": {"node_id": node_id, "suppressed": suppressed},
            }
        )
        return node_id

    @_semantic_command
    def set_feature_input(
        self,
        node_id: str,
        input_name: str,
        *,
        length_mm: float | None = None,
        vector_mm: Sequence[float] | None = None,
    ) -> str:
        """Update a literal input. Pass lengths in mm and bend angles in degrees via length_mm."""
        self._require_node(node_id)
        if not isinstance(input_name, str) or not input_name.strip():
            raise ValueError("set_feature_input requires a non-empty input name")
        args: dict[str, Any] = {"node_id": node_id, "input": input_name.strip()}
        if length_mm is not None:
            args["length_mm"] = _num(length_mm, "length_mm")
        if vector_mm is not None:
            args["vector_mm"] = _vec3(vector_mm)
        if "length_mm" not in args and "vector_mm" not in args:
            raise ValueError("set_feature_input requires either length_mm or vector_mm")
        if "length_mm" in args and "vector_mm" in args:
            raise ValueError("set_feature_input accepts length_mm or vector_mm, not both")
        self._ingest({"command": "set_feature_input", "args": args})
        return node_id

    @_semantic_command
    def rename_node(self, node_id: str, name: str) -> str:
        """Rename a node. The id stays the same."""
        self._require_node(node_id)
        self._ingest(
            {
                "command": "rename_node",
                "args": {"node_id": node_id, "name": _feature_name(name)},
            }
        )
        return node_id

    @_semantic_command
    def delete_node(self, node_id: str) -> str:
        """Delete a node that no other node still references."""
        self._require_node(node_id)
        users = [
            other.id
            for other in self.nodes.values()
            if other.id != node_id and node_id in other.refs
        ]
        if users:
            raise ValueError(f"node {node_id!r} is still used by {', '.join(users)}")
        self._ingest({"command": "delete_node", "args": {"node_id": node_id}})
        return node_id

    @_semantic_command
    def insert_component(
        self,
        name: str,
        source: str | Mapping[str, Any],
        *,
        translation_mm: Sequence[float] = (0.0, 0.0, 0.0),
        rotation_deg: Sequence[float] = (0.0, 0.0, 0.0),
        grounded: bool = False,
        placeholder_envelope: bool = False,
        placeholder_note: str | None = None,
        node_id: str | None = None,
    ) -> str:
        """Place a solid, surface, or assembly in the assembly as a component."""
        _flag(grounded, "grounded")
        _flag(placeholder_envelope, "placeholder_envelope")
        identifier = self._allocate(name, node_id, "component")
        source_spec = self._component_source(source)
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "source": source_spec,
            "translation_mm": _vec3(translation_mm),
            "rotation_deg": _vec3(rotation_deg),
            "grounded": grounded,
            "placeholder_envelope": placeholder_envelope,
        }
        if placeholder_note is not None:
            args["placeholder_note"] = str(placeholder_note)
        self._ingest(
            {
                "command": "insert_component",
                "args": args,
            }
        )
        return identifier

    @_semantic_command
    def add_mate(
        self,
        name: str,
        left: str,
        right: str,
        left_ref: str,
        right_ref: str,
        mate_kind: str = "coincident",
        *,
        flip: bool = False,
        node_id: str | None = None,
        value: Any = None,
        ratio: float | None = None,
    ) -> str:
        """Mate two components. ``distance`` and ``angle`` need ``value``. ``gear`` needs ``ratio``."""
        _flag(flip, "flip")
        identifier = self._allocate(name, node_id, "mate")
        self._require_node(left, "component")
        self._require_node(right, "component")
        if mate_kind not in _MATE_KINDS:
            raise ValueError(f"unknown mate kind {mate_kind!r}")
        if not isinstance(left_ref, str) or not left_ref.strip():
            raise ValueError("left_ref cannot be empty")
        if not isinstance(right_ref, str) or not right_ref.strip():
            raise ValueError("right_ref cannot be empty")
        kind: dict[str, Any]
        if mate_kind == "distance":
            if value is None:
                raise ValueError("distance mate requires value")
            kind = {"kind": "distance", "value": self._dim(value, "length")}
        elif mate_kind == "angle":
            if value is None:
                raise ValueError("angle mate requires value")
            kind = {"kind": "angle", "value": self._dim(value, "angle")}
        elif mate_kind == "gear":
            if ratio is None:
                raise ValueError("gear mate requires ratio")
            number = _num(ratio, "gear ratio")
            if number == 0.0:
                raise ValueError("gear mate ratio cannot be zero")
            kind = {"kind": "gear", "ratio": number}
        else:
            if value is not None or ratio is not None:
                raise ValueError(f"{mate_kind} mate does not take value or ratio")
            kind = {"kind": mate_kind}
        self._ingest(
            {
                "command": "add_mate",
                "args": {
                    "node_id": identifier,
                    "name": _feature_name(name),
                    "left": left,
                    "right": right,
                    "left_ref": left_ref,
                    "right_ref": right_ref,
                    "mate_kind": kind,
                    "flip": flip,
                },
            }
        )
        return identifier

    @_semantic_command
    def remove_parameter(self, name: str) -> str:
        """Remove a parameter that no formula or feature still uses."""
        parameter_name = _parameter_name(name)
        self._ingest({"command": "remove_parameter", "args": {"name": parameter_name}})
        return parameter_name

    @_semantic_command
    def upsert_sketch_entities(
        self,
        node_id: str,
        entities: Sequence[Mapping[str, Any]],
        *,
        replace: bool = False,
    ) -> str:
        """Add or replace sketch entities. ``replace`` drops the previous entities."""
        _flag(replace, "replace")
        self._require_node(node_id, "sketch")
        normalized = _normalize_entities(entities)
        if not normalized:
            raise ValueError("sketch entity upsert cannot be empty")
        self._ingest(
            {
                "command": "upsert_sketch_entities",
                "args": {"node_id": node_id, "entities": normalized, "replace": replace},
            }
        )
        return node_id

    @_semantic_command
    def upsert_sketch_constraints(
        self,
        node_id: str,
        constraints: Sequence[Mapping[str, Any]],
        *,
        replace: bool = False,
    ) -> str:
        """Add or replace sketch constraints. Named constraints replace the same name."""
        _flag(replace, "replace")
        self._require_node(node_id, "sketch")
        self._ingest(
            {
                "command": "upsert_sketch_constraints",
                "args": {
                    "node_id": node_id,
                    "constraints": list(constraints),
                    "replace": replace,
                },
            }
        )
        return node_id

    @_semantic_command
    def create_primitive_box(
        self,
        name: str,
        width: Any,
        depth: Any,
        height: Any,
        *,
        node_id: str | None = None,
        origin_mm: Sequence[float] = (0.0, 0.0, 0.0),
    ) -> str:
        """Box primitive. Same command as :meth:`create_box`."""
        return self.create_box(
            name, width, depth, height, node_id=node_id, origin_mm=origin_mm
        )

    @_semantic_command
    def create_primitive_cylinder(
        self,
        name: str,
        radius: Any,
        height: Any,
        *,
        node_id: str | None = None,
        origin_mm: Sequence[float] = (0.0, 0.0, 0.0),
        axis: Sequence[float] = (0.0, 0.0, 1.0),
    ) -> str:
        """Cylinder primitive. Same command as :meth:`create_cylinder`."""
        return self.create_cylinder(
            name, radius, height, node_id=node_id, origin_mm=origin_mm, axis=axis
        )

    @_semantic_command
    def create_primitive_sphere(
        self, name: str, radius: Any, *, node_id: str | None = None,
        origin_mm: Sequence[float] = _ORIGIN,
    ) -> str:
        """Create a sphere centered at ``origin_mm``."""
        return self._create_mechanical_feature(
            "create_primitive_sphere", name, node_id, radius=radius, origin_mm=origin_mm,
        )

    @_semantic_command
    def create_primitive_torus(
        self, name: str, major_radius: Any, minor_radius: Any, *, node_id: str | None = None,
        origin_mm: Sequence[float] = _ORIGIN, axis: Sequence[float] = _Z_AXIS,
    ) -> str:
        """Create a torus from a major radius and a tube radius."""
        return self._create_mechanical_feature(
            "create_primitive_torus", name, node_id, major_radius=major_radius,
            minor_radius=minor_radius, origin_mm=origin_mm, axis=axis,
        )

    @_semantic_command
    def create_spur_gear(
        self, name: str, module: Any, teeth: Any, face_width: Any, *,
        pressure_angle: Any = None, profile_shift_x: float | None = None,
        backlash: Any = None, bore_diameter: Any = None, keyway: bool = False,
        hub_diameter: Any = None, hub_length: Any = None,
        origin_mm: Sequence[float] = _ORIGIN, axis: Sequence[float] = _Z_AXIS,
        node_id: str | None = None,
    ) -> str:
        """Create an external involute spur gear with optional bore, keyway, and hub."""
        return self._create_mechanical_feature(
            "create_spur_gear", name, node_id, module=module, teeth=teeth, face_width=face_width,
            pressure_angle=pressure_angle, profile_shift_x=profile_shift_x, backlash=backlash,
            bore_diameter=bore_diameter, keyway=keyway, hub_diameter=hub_diameter,
            hub_length=hub_length, origin_mm=origin_mm, axis=axis,
        )

    @_semantic_command
    def create_helical_gear(
        self, name: str, module: Any, teeth: Any, face_width: Any, helix_angle: Any, *,
        pressure_angle: Any = None, profile_shift_x: float | None = None,
        backlash: Any = None, bore_diameter: Any = None, keyway: bool = False,
        origin_mm: Sequence[float] = _ORIGIN, axis: Sequence[float] = _Z_AXIS,
        node_id: str | None = None,
    ) -> str:
        """Create a helical involute gear. Module and pressure angle use the normal system."""
        return self._create_mechanical_feature(
            "create_helical_gear", name, node_id, module=module, teeth=teeth, face_width=face_width,
            helix_angle=helix_angle, pressure_angle=pressure_angle, profile_shift_x=profile_shift_x,
            backlash=backlash, bore_diameter=bore_diameter, keyway=keyway, origin_mm=origin_mm, axis=axis,
        )

    @_semantic_command
    def create_keyway_bore(
        self, name: str, solid: str, shaft_diameter: Any, depth: Any = "through_all", *,
        origin_mm: Sequence[float] = _ORIGIN, axis: Sequence[float] = _NEG_Z_AXIS,
        key_direction: Sequence[float] = _X_AXIS, standard_din6885: bool = True,
        custom_width: Any = None, custom_depth: Any = None, node_id: str | None = None,
    ) -> str:
        """Cut a keyed bore using DIN 6885-A or explicit keyway width and radial depth."""
        return self._create_mechanical_feature(
            "create_keyway_bore", name, node_id, solid=solid, shaft_diameter=shaft_diameter,
            depth="through_all" if depth is None else depth, origin_mm=origin_mm, axis=axis,
            key_direction=key_direction,
            standard_din6885=standard_din6885, custom_width=custom_width, custom_depth=custom_depth,
        )

    @_semantic_command
    def create_helical_spring(
        self, name: str, wire_diameter: Any, mean_diameter: Any, active_coils: float,
        free_length: Any, *, end_style: str = "closed_ground", left_handed: bool = False,
        origin_mm: Sequence[float] = _ORIGIN, axis: Sequence[float] = _Z_AXIS,
        node_id: str | None = None,
    ) -> str:
        """Create a helical compression spring with nominal DIN 2095 geometry."""
        return self._create_mechanical_feature(
            "create_helical_spring", name, node_id, wire_diameter=wire_diameter,
            mean_diameter=mean_diameter, active_coils=active_coils, free_length=free_length,
            end_style=end_style, left_handed=left_handed, origin_mm=origin_mm, axis=axis,
        )

    @_semantic_command
    def split_body(
        self, name: str, solid: str, *, plane: str | Mapping[str, Any] | None = None,
        tool_solid: str | None = None, keep_positive: bool = True, node_id: str | None = None,
    ) -> str:
        """Split a solid with exactly one of a plane or a tool solid."""
        return self._create_mechanical_feature(
            "split_body", name, node_id, solid=solid, plane=plane,
            tool_solid=tool_solid, keep_positive=keep_positive,
        )

    def _create_mechanical_feature(
        self, command: str, name: str, node_id: str | None, **fields: Any,
    ) -> str:
        identifier = self._allocate(name, node_id, _FEATURE_COMMANDS[command])
        args = {"node_id": identifier, "name": name}
        args.update({key: value for key, value in fields.items() if value is not None})
        self._ingest({"command": command, "args": args})
        return identifier

    @_semantic_command
    def extrude_sketch(
        self,
        name: str,
        sketch: str,
        distance: Any,
        *,
        depth_spec: Mapping[str, Any] | None = None,
        node_id: str | None = None,
        direction: Sequence[float] | None = None,
        symmetric: bool = False,
        operation: str = "new_body",
        target: str | None = None,
    ) -> str:
        """Extrude a sketch. Same command as :meth:`extrude`."""
        depth_options = {} if depth_spec is None else {"depth_spec": depth_spec}
        return self.extrude(
            name,
            sketch,
            distance,
            node_id=node_id,
            direction=direction,
            symmetric=symmetric,
            operation=operation,
            target=target,
            **depth_options,
        )

    @_semantic_command
    def revolve_sketch(
        self,
        name: str,
        sketch: str,
        angle: Any,
        *,
        node_id: str | None = None,
        axis_origin_mm: Sequence[float] = (0.0, 0.0, 0.0),
        axis_direction: Sequence[float] = (0.0, 0.0, 1.0),
        axis_frame: str | None = None,
        axis_point: str | None = None,
        operation: str = "new_body",
        target: str | None = None,
    ) -> str:
        """Revolve a sketch. Same command as :meth:`revolve`."""
        return self.revolve(
            name,
            sketch,
            angle,
            node_id=node_id,
            axis_origin_mm=axis_origin_mm,
            axis_direction=axis_direction,
            axis_frame=axis_frame,
            axis_point=axis_point,
            operation=operation,
            target=target,
        )

    @_semantic_command
    def sweep_profile(
        self,
        name: str,
        profile: str,
        path: str | Sequence[Sequence[float]] | Mapping[str, Any],
        *,
        node_id: str | None = None,
        keep_normal: bool = False,
        twist_angle: Any = None,
        end_scale: float | None = None,
    ) -> str:
        """Sweep a profile. Same command as :meth:`sweep`."""
        return self.sweep(
            name,
            profile,
            path,
            node_id=node_id,
            keep_normal=keep_normal,
            twist_angle=twist_angle,
            end_scale=end_scale,
        )

    @_semantic_command
    def loft_sections(
        self,
        name: str,
        sections: Sequence[str],
        *,
        node_id: str | None = None,
        guides: Sequence[str] | None = None,
        closed: bool = False,
        as_surface: bool = False,
    ) -> str:
        """Loft sections. Same command as :meth:`loft`."""
        return self.loft(
            name,
            sections,
            node_id=node_id,
            guides=guides,
            closed=closed,
            as_surface=as_surface,
        )

    @_semantic_command
    def fillet_edges(
        self,
        name: str,
        solid: str,
        radius: Any,
        *,
        node_id: str | None = None,
        edges: Sequence[str] | None = None,
        end_radius: Any = None,
    ) -> str:
        """Fillet edges. Same command as :meth:`fillet`."""
        radius_options = {} if end_radius is None else {"end_radius": end_radius}
        return self.fillet(name, solid, radius, node_id=node_id, edges=edges, **radius_options)

    @_semantic_command
    def chamfer_edges(
        self,
        name: str,
        solid: str,
        distance: Any,
        *,
        node_id: str | None = None,
        edges: Sequence[str] | None = None,
        distance2: Any = None,
        angle: Any = None,
    ) -> str:
        """Chamfer edges. Same command as :meth:`chamfer`."""
        return self.chamfer(
            name,
            solid,
            distance,
            node_id=node_id,
            edges=edges,
            distance2=distance2,
            angle=angle,
        )

    @_semantic_command
    def shell_solid(
        self,
        name: str,
        solid: str,
        thickness: Any,
        *,
        node_id: str | None = None,
        open_faces: Sequence[str] | None = None,
        inward: bool = True,
    ) -> str:
        """Shell a solid. Same command as :meth:`shell`."""
        return self.shell(
            name, solid, thickness, node_id=node_id, open_faces=open_faces, inward=inward
        )

    @_semantic_command
    def draft_faces(
        self,
        name: str,
        solid: str,
        faces: Sequence[str],
        pull_direction: Sequence[float],
        neutral_plane: str | Mapping[str, Any],
        angle: Any,
        *,
        node_id: str | None = None,
    ) -> str:
        """Draft faces. ``angle`` is degrees. ``neutral_plane`` is xy, xz, yz, or a plane object."""
        selectors = _selectors(faces, "face")
        if not selectors:
            raise ValueError("draft requires at least one face")
        identifier = self._allocate(name, node_id, "draft")
        self._require_node(solid, "solid")
        self._ingest(
            {
                "command": "draft_faces",
                "args": {
                    "node_id": identifier,
                    "name": _feature_name(name),
                    "solid": solid,
                    "faces": selectors,
                    "pull_direction": _direction(pull_direction, "pull direction"),
                    "neutral_plane": _plane(neutral_plane),
                    "angle": self._dim(angle, "angle"),
                },
            }
        )
        return identifier

    @_semantic_command
    def pattern_feature(
        self,
        name: str,
        solid: str,
        definition: Mapping[str, Any],
        *,
        node_id: str | None = None,
    ) -> str:
        """Linear or polar pattern. ``definition['pattern']`` is ``linear`` or ``polar``."""
        wire = self._normalize_pattern(definition)
        identifier = self._allocate(name, node_id, "pattern")
        self._require_node(solid, "solid", "point3", "frame")
        self._ingest(
            {
                "command": "pattern_feature",
                "args": {
                    "node_id": identifier,
                    "name": _feature_name(name),
                    "solid": solid,
                    "definition": wire,
                },
            }
        )
        return identifier

    @_semantic_command
    def mirror_feature(
        self,
        name: str,
        solid: str,
        plane: str | Mapping[str, Any],
        *,
        node_id: str | None = None,
        keep_original: bool = True,
    ) -> str:
        """Mirror a solid. Same command as :meth:`mirror`."""
        return self.mirror(name, solid, plane, node_id=node_id, keep_original=keep_original)

    @_semantic_command
    def boolean_solids(
        self,
        name: str,
        op: str,
        target: str,
        tools: Sequence[str],
        *,
        node_id: str | None = None,
    ) -> str:
        """Boolean solids. Same command as :meth:`boolean`."""
        return self.boolean(name, op, target, tools, node_id=node_id)

    @_semantic_command
    def direct_face_edit(
        self,
        name: str,
        solid: str,
        face: str,
        edit: str | Mapping[str, Any],
        *,
        node_id: str | None = None,
        distance: Any = None,
        delta_mm: Sequence[float] | None = None,
    ) -> str:
        """Offset, move, or delete one face. ``edit`` is ``offset``, ``move``, ``delete_and_heal``, or that object."""
        if not isinstance(face, str) or not face.strip():
            raise ValueError("face reference cannot be empty")
        identifier = self._allocate(name, node_id, "face_edit")
        self._require_node(solid, "solid")
        self._ingest(
            {
                "command": "direct_face_edit",
                "args": {
                    "node_id": identifier,
                    "name": _feature_name(name),
                    "solid": solid,
                    "face": face,
                    "edit": self._face_edit(edit, distance=distance, delta_mm=delta_mm),
                },
            }
        )
        return identifier

    @_semantic_command
    def set_node_suppressed(self, node_id: str, suppressed: bool = True) -> str:
        """Suppress or restore a node. Same command as :meth:`set_suppressed`."""
        return self.set_suppressed(node_id, suppressed)

    @_semantic_command
    def reorder_feature(self, node_id: str, before: str | None = None) -> str:
        """Move a feature immediately before ``before``. ``None`` moves it to the end."""
        self._ingest(
            {
                "command": "reorder_feature",
                "args": {"node_id": node_id, "before": before},
            }
        )
        return node_id

    @_semantic_command
    def tag_topology(
        self,
        name: str,
        solid: str,
        tag: str,
        targets: Sequence[str] | None = None,
        *,
        node_id: str | None = None,
    ) -> str:
        """Name topology on a solid or surface. Empty targets are omitted from the wire."""
        if not isinstance(tag, str) or not tag.strip():
            raise ValueError("topology tag cannot be empty")
        selectors = _selectors(targets, "target")
        identifier = self._allocate(name, node_id, "tag")
        self._require_node(solid, "solid", "surface")
        args: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
            "solid": solid,
            "tag": tag,
        }
        if selectors:
            args["targets"] = selectors
        self._ingest({"command": "tag_topology", "args": args})
        return identifier

    @_semantic_command
    def add_design_assertion(
        self,
        name: str,
        assertion_id: str,
        kind: Mapping[str, Any],
        *,
        target: str | None = None,
        node_id: str | None = None,
    ) -> str:
        """Add a design assertion. ``kind['rule']`` selects the Rust rule object."""
        if not isinstance(assertion_id, str) or not assertion_id.strip():
            raise ValueError("assertion id cannot be empty")
        identifier = self._allocate(name, node_id, "assertion")
        wire_kind = self._assertion_kind(kind)
        if target is not None:
            self._require_node(target)
        if wire_kind["rule"] == "boolean_condition":
            self._require_node(wire_kind["condition"], "bool")
        ordered: dict[str, Any] = {
            "node_id": identifier,
            "name": _feature_name(name),
        }
        if target is not None:
            ordered["target"] = target
        ordered["assertion_id"] = assertion_id
        ordered["kind"] = wire_kind
        self._ingest({"command": "add_design_assertion", "args": ordered})
        return identifier

    def _circle_sketch(
        self,
        name: str,
        plane: str | Mapping[str, Any],
        center_mm: Sequence[float],
        radius_mm: float,
        *,
        prefix: str,
        node_id: str,
    ) -> str:
        circle = circle_entity(f"{prefix}_circle", center_mm, radius_mm)
        return self.create_sketch(
            name,
            plane,
            node_id=node_id,
            entities=[circle],
            profiles=[profile_loop(f"{prefix}_outer", [circle["id"]], is_outer=True)],
        )

    def build_iso4161_hex_flange_nut(
        self,
        name: str,
        *,
        flat_width_s: float,
        flange_dia: float,
        nut_height: float,
        stud_dia: float,
        stud_height: float,
        node_id_prefix: str = "nut",
    ) -> str:
        """Build an ISO 4161 hex flange nut with crown chamfer and stud-tip chamfer."""
        p = _recipe_prefix(node_id_prefix)
        s_mm = _positive_num(flat_width_s, "flat_width_s")
        flange_d = _positive_num(flange_dia, "flange_dia")
        nut_h = _positive_num(nut_height, "nut_height")
        stud_d = _positive_num(stud_dia, "stud_dia")
        stud_h = _positive_num(stud_height, "stud_height")
        if flange_d <= s_mm:
            raise ValueError("flange_dia must exceed flat_width_s")
        if stud_d >= s_mm:
            raise ValueError("stud_dia must be smaller than flat_width_s")

        flange_h = max(0.6, min(nut_h * 0.25, flange_d * 0.14))
        flange = self.create_cylinder(
            f"{name} flange",
            flange_d * 0.5,
            flange_h,
            origin_mm=(0.0, 0.0, 0.0),
            node_id=f"{p}_flange",
        )

        hex_r = s_mm / math.sqrt(3.0)
        hex_pts = [
            (hex_r * math.cos(math.radians(60.0 * idx)), hex_r * math.sin(math.radians(60.0 * idx)))
            for idx in range(6)
        ]
        hex_entities = polyline_entities(hex_pts, prefix=f"{p}_hex")
        hex_sketch = self.create_sketch(
            f"{name} hex sketch",
            _datum_plane("xy", flange_h * 0.5),
            node_id=f"{p}_hex_sketch",
            entities=hex_entities,
            profiles=[profile_loop(f"{p}_hex_outer", [item["id"] for item in hex_entities], is_outer=True)],
        )
        hex_extrude = self.extrude(
            f"{name} hex body",
            hex_sketch,
            nut_h - flange_h * 0.5,
            node_id=f"{p}_hex_body",
        )
        crown_chamfer = min(nut_h * 0.12, s_mm * 0.08, 1.0)
        crown_selector = topo_query_edges_in_bbox(
            (-hex_r - 0.5, -hex_r - 0.5, nut_h - 0.1),
            (hex_r + 0.5, hex_r + 0.5, nut_h + 0.1),
        )
        hex_chamfered = self.chamfer_edges(
            f"{name} hex crown chamfer",
            hex_extrude,
            crown_chamfer,
            edges=[crown_selector],
            node_id=f"{p}_hex_chamfer",
        )

        stud_r = stud_d * 0.5
        stud_top_z = nut_h + stud_h
        stud_raw = self.create_cylinder(
            f"{name} stud",
            stud_r,
            stud_top_z,
            origin_mm=(0.0, 0.0, 0.0),
            node_id=f"{p}_stud_raw",
        )
        stud_chamfer = min(stud_d * 0.12, stud_h * 0.15, 0.8)
        stud_tip_selector = topo_query_edges_in_bbox(
            (-stud_r - 0.5, -stud_r - 0.5, stud_top_z - 0.1),
            (stud_r + 0.5, stud_r + 0.5, stud_top_z + 0.1),
            circle_only=True,
        )
        stud_chamfered = self.chamfer_edges(
            f"{name} stud tip chamfer",
            stud_raw,
            stud_chamfer,
            edges=[stud_tip_selector],
            node_id=f"{p}_stud_chamfer",
        )

        return self.boolean_solids(
            name,
            "union",
            flange,
            [hex_chamfered, stud_chamfered],
            node_id=f"{p}_solid",
        )

    def build_bolted_fuse_body(
        self,
        name: str,
        *,
        width_x: float,
        length_y: float,
        pitch_y: float,
        blade_thick: float,
        blade_hole_dia: float,
        body_len_y: float,
        body_height_z: float,
        draft_deg: float = 1.5,
        fillet_radius: float = 0.9,
        node_id_prefix: str = "fuse",
    ) -> str:
        """Build a bolt-down fuse with rounded blade, two bolt holes, drafted body, and recess."""
        p = _recipe_prefix(node_id_prefix)
        wx = _positive_num(width_x, "width_x")
        ly = _positive_num(length_y, "length_y")
        py = _positive_num(pitch_y, "pitch_y")
        bt = _positive_num(blade_thick, "blade_thick")
        hd = _positive_num(blade_hole_dia, "blade_hole_dia")
        bly = _positive_num(body_len_y, "body_len_y")
        bhz = _positive_num(body_height_z, "body_height_z")
        draft = _non_negative_num(draft_deg, "draft_deg")
        fillet_r = _positive_num(fillet_radius, "fillet_radius")
        if py >= ly:
            raise ValueError("pitch_y must be smaller than length_y")
        if hd >= wx:
            raise ValueError("blade_hole_dia must be smaller than width_x")
        if bly >= ly:
            raise ValueError("body_len_y must be smaller than length_y")
        if bhz <= bt:
            raise ValueError("body_height_z must exceed blade_thick")
        if draft >= 45.0:
            raise ValueError("draft_deg must be strictly below 45")

        blade_raw = self.create_box(
            f"{name} blade raw",
            wx,
            ly,
            bt,
            origin_mm=(-wx * 0.5, -ly * 0.5, 0.0),
            node_id=f"{p}_blade_raw",
        )
        blade_r = min(wx * 0.25, (ly - py) * 0.35, 2.5)
        blade_edge_sel = topo_query_edges_in_bbox(
            (-wx, -ly, bt * 0.2),
            (wx, ly, bt * 0.8),
        )
        blade_rounded = self.fillet_edges(
            f"{name} blade rounded",
            blade_raw,
            blade_r,
            edges=[blade_edge_sel],
            node_id=f"{p}_blade_fillet",
        )
        hole_neg = self.create_hole(
            f"{name} bolt hole 1",
            blade_rounded,
            hd,
            origin_mm=(0.0, -py * 0.5, bt),
            axis=(0.0, 0.0, -1.0),
            depth="through_all",
            node_id=f"{p}_blade_hole_1",
        )
        blade_ready = self.create_hole(
            f"{name} bolt hole 2",
            hole_neg,
            hd,
            origin_mm=(0.0, py * 0.5, bt),
            axis=(0.0, 0.0, -1.0),
            depth="through_all",
            node_id=f"{p}_blade_hole_2",
        )

        body_node = self.create_box(
            f"{name} body raw",
            wx,
            bly,
            bhz,
            origin_mm=(-wx * 0.5, -bly * 0.5, 0.0),
            node_id=f"{p}_body_raw",
        )
        if draft > 0.0:
            body_node = self.draft_faces(
                f"{name} body draft",
                body_node,
                [topo_query_all_faces()],
                (0.0, 0.0, 1.0),
                "xy",
                draft,
                node_id=f"{p}_body_draft",
            )
        clamped_r = min(fillet_r, wx * 0.15, bly * 0.15, bhz * 0.25)
        body_filleted = self.fillet_edges(
            f"{name} body fillet",
            body_node,
            clamped_r,
            node_id=f"{p}_body_fillet",
        )
        recess_w = wx * 0.45
        recess_l = bly * 0.35
        recess_d = min(bhz * 0.25, 2.0)
        recess_tool = self.create_box(
            f"{name} recess tool",
            recess_w,
            recess_l,
            recess_d + 0.5,
            origin_mm=(-recess_w * 0.5, -recess_l * 0.5, bhz - recess_d),
            node_id=f"{p}_recess_tool",
        )
        body_recessed = self.boolean_solids(
            f"{name} body recessed",
            "subtract",
            body_filleted,
            [recess_tool],
            node_id=f"{p}_body_recessed",
        )

        return self.boolean_solids(
            name,
            "union",
            blade_ready,
            [body_recessed],
            node_id=f"{p}_solid",
        )

    def build_ribbed_mounting_bracket(
        self,
        name: str,
        *,
        width: float,
        reach: float,
        hole_center: tuple[float, float],
        hole_dia: float,
        horizontal_left: bool = False,
        draft_deg: float = 1.5,
        boss_draft_deg: float = 2.0,
        base_thickness: float | None = None,
        wall_height: float | None = None,
        node_id_prefix: str = "brk",
    ) -> str:
        """Build a drafted ribbed mounting bracket with lofted conical boss and mouth chamfer."""
        _flag(horizontal_left, "horizontal_left")
        p = _recipe_prefix(node_id_prefix)
        w = _positive_num(width, "width")
        r = _positive_num(reach, "reach")
        hd = _positive_num(hole_dia, "hole_dia")
        hx, hy = _vec2(hole_center)
        draft = _non_negative_num(draft_deg, "draft_deg")
        boss_draft = _non_negative_num(boss_draft_deg, "boss_draft_deg")
        if draft >= 45.0 or boss_draft >= 45.0:
            raise ValueError("draft angles must be strictly below 45 degrees")

        base_t = (
            _positive_num(base_thickness, "base_thickness")
            if base_thickness is not None
            else max(2.5, min(w, r) * 0.12)
        )
        wall_t = base_t
        wall_h = (
            _positive_num(wall_height, "wall_height")
            if wall_height is not None
            else max(r * 0.65, hd * 2.2)
        )
        x_sign = -1.0 if horizontal_left else 1.0
        base_x0 = -r if horizontal_left else 0.0
        wall_x0 = -wall_t if horizontal_left else 0.0

        base_box = self.create_box(
            f"{name} base",
            r,
            w,
            base_t,
            origin_mm=(base_x0, -w * 0.5, 0.0),
            node_id=f"{p}_base",
        )
        wall_box = self.create_box(
            f"{name} wall",
            wall_t,
            w,
            wall_h,
            origin_mm=(wall_x0, -w * 0.5, 0.0),
            node_id=f"{p}_wall",
        )
        if draft > 0.0:
            base_drafted = self.draft_faces(
                f"{name} base draft",
                base_box,
                [topo_query_all_faces()],
                (0.0, 0.0, 1.0),
                "xy",
                draft,
                node_id=f"{p}_base_draft",
            )
            max_wall_draft = math.degrees(math.atan((0.35 * wall_t) / max(wall_h, 1.0)))
            wall_draft = min(draft, max_wall_draft)
            wall_drafted = (
                self.draft_faces(
                    f"{name} wall draft",
                    wall_box,
                    [topo_query_all_faces()],
                    (0.0, 0.0, 1.0),
                    "xy",
                    wall_draft,
                    node_id=f"{p}_wall_draft",
                )
                if wall_draft > 0.05
                else wall_box
            )
            bracket_body = self.boolean_solids(
                f"{name} shell draft union",
                "union",
                base_drafted,
                [wall_drafted],
                node_id=f"{p}_shell_draft",
            )
        else:
            bracket_body = self.boolean_solids(
                f"{name} shell raw",
                "union",
                base_box,
                [wall_box],
                node_id=f"{p}_shell_raw",
            )

        rib_t = max(1.8, min(3.0, w * 0.08))
        rib_y_offset = w * 0.36
        # Anchor inside the drafted wall centerline so tilted wall faces never expose the rib tip.
        rib_x_inner = x_sign * (wall_t * 0.5)
        rib_x_outer = x_sign * max(wall_t + 2.0, r * 0.6)
        rib_pts = [
            (rib_x_inner, base_t - 0.2),
            (rib_x_outer, base_t - 0.2),
            (rib_x_inner, wall_h * 0.75),
        ]
        ribs: list[str] = []
        for side, y_pos in (("left", -rib_y_offset - rib_t * 0.5), ("right", rib_y_offset - rib_t * 0.5)):
            rib_entities = polyline_entities(rib_pts, prefix=f"{p}_rib_{side}")
            rib_sketch = self.create_sketch(
                f"{name} rib {side} sketch",
                _datum_plane("xz", y_pos),
                node_id=f"{p}_rib_{side}_sketch",
                entities=rib_entities,
                profiles=[profile_loop(f"{p}_rib_{side}_outer", [item["id"] for item in rib_entities], is_outer=True)],
            )
            ribs.append(
                self.extrude(
                    f"{name} rib {side}",
                    rib_sketch,
                    rib_t,
                    node_id=f"{p}_rib_{side}",
                )
            )

        boss_base_z = max(0.5, base_t - 0.2)
        boss_h = max(3.0, min(8.0, hd * 0.7))
        boss_top_z = base_t + boss_h
        boss_top_r = hd * 0.85
        boss_base_r = boss_top_r + boss_h * math.tan(math.radians(boss_draft))
        boss_bot_sketch = self._circle_sketch(
            f"{name} boss base",
            _datum_plane("xy", boss_base_z),
            (hx, hy),
            boss_base_r,
            prefix=f"{p}_boss_bot",
            node_id=f"{p}_boss_bot_sketch",
        )
        boss_top_sketch = self._circle_sketch(
            f"{name} boss top",
            _datum_plane("xy", boss_top_z),
            (hx, hy),
            boss_top_r,
            prefix=f"{p}_boss_top",
            node_id=f"{p}_boss_top_sketch",
        )
        boss = self.loft_sections(
            f"{name} conical boss",
            [boss_bot_sketch, boss_top_sketch],
            node_id=f"{p}_boss",
        )

        merged = self.boolean_solids(
            f"{name} merged",
            "union",
            bracket_body,
            [*ribs, boss],
            node_id=f"{p}_merged",
        )
        holed = self.create_hole(
            f"{name} mounting hole",
            merged,
            hd,
            origin_mm=(hx, hy, boss_top_z),
            axis=(0.0, 0.0, -1.0),
            depth="through_all",
            node_id=f"{p}_hole",
        )
        margin = hd * 0.55
        mouth_selector = topo_query_edges_in_bbox(
            (hx - margin, hy - margin, boss_top_z - 0.2),
            (hx + margin, hy + margin, boss_top_z + 0.2),
            circle_only=True,
        )
        mouth_chamfer = min(0.6, hd * 0.08, (boss_top_r - hd * 0.5) * 0.45)
        return self.chamfer_edges(
            name,
            holed,
            mouth_chamfer,
            edges=[mouth_selector],
            node_id=f"{p}_solid",
        )

    def to_commands(self) -> list[dict[str, Any]]:
        """Return a deep copy of the command batch."""
        return copy.deepcopy(self.commands)

    def to_commands_json(self, *, indent: int | None = None) -> str:
        """Serialize the command batch. The default encoding is compact."""
        if indent is None:
            return _compact_json(self.to_commands())
        return json.dumps(self.to_commands(), indent=indent, allow_nan=False, ensure_ascii=False)

    def to_patch(self) -> dict[str, Any]:
        """Build the GraphPatch these commands would apply, including spline blobs."""
        ops: list[dict[str, Any]] = []
        for handle in self.blobs:
            blob = self.blobs[handle]
            ops.append(
                {
                    "op": "upsert_blob",
                    "value": {
                        "handle": handle,
                        "kind": "spline",
                        "sha256": blob["sha256"],
                        "byte_len": blob["byte_len"],
                        "relative_path": blob["relative_path"],
                    },
                }
            )
        outline: list[str] = []
        contract_present = False
        patch_nodes: dict[str, _LiveNode] = {}
        for command in self.commands:
            command_name = command["command"]
            args = command["args"]
            if command_name == "remove_parameter":
                ops.append({"op": "remove_parameter", "value": {"name": args["name"]}})
                continue
            if command_name == "upsert_parameter":
                ops.append(
                    {
                        "op": "upsert_parameter",
                        "value": {
                            "name": args["name"],
                            "ir_type": args["ir_type"],
                            "value": copy.deepcopy(args["value"]),
                            "formula": args.get("formula"),
                        },
                    }
                )
                continue
            if command_name == "set_design_contract":
                if contract_present:
                    ops.append({"op": "remove_node", "value": {"id": CONTRACT_NODE_ID}})
                ops.append({"op": "add_node", "value": _contract_node(args["contract"])})
                contract_present = True
                continue
            if command_name == "rename_node":
                ops.append(
                    {
                        "op": "update_node",
                        "value": {
                            "id": args["node_id"],
                            "name": args["name"],
                            "inputs": None,
                            "kind": None,
                        },
                    }
                )
                continue
            if command_name == "set_feature_input":
                node_id = args["node_id"]
                node = patch_nodes[node_id]
                _apply_feature_input_update(node, args)
                ops.append(
                    {
                        "op": "update_node",
                        "value": {
                            "id": node_id,
                            "name": None,
                            "inputs": copy.deepcopy(node.inputs),
                            "kind": None,
                        },
                    }
                )
                continue
            if command_name == "set_node_suppressed":
                ops.append(
                    {
                        "op": "set_node_state",
                        "value": {
                            "id": args["node_id"],
                            "state": {
                                "status": "suppressed" if args["suppressed"] else "valid"
                            },
                        },
                    }
                )
                continue
            if command_name == "delete_node":
                patch_nodes.pop(args["node_id"], None)
                outline = [node_id for node_id in outline if node_id != args["node_id"]]
                ops.append({"op": "remove_node", "value": {"id": args["node_id"]}})
                ops.append({"op": "set_outputs", "value": list(outline)})
                continue
            if command_name in {"upsert_sketch_entities", "upsert_sketch_constraints"}:
                node_id = args["node_id"]
                node = patch_nodes[node_id]
                spec = _next_sketch_spec(json.loads(node.inputs["feature_spec"]["value"]), command)
                node.inputs = _sketch_inputs(spec)
                ops.append(
                    {
                        "op": "update_node",
                        "value": {
                            "id": node_id,
                            "name": None,
                            "inputs": copy.deepcopy(node.inputs),
                            "kind": None,
                        },
                    }
                )
                continue
            if command_name == "reorder_feature":
                node_id = args["node_id"]
                outline = [item for item in outline if item != node_id]
                before = args.get("before")
                if before is None:
                    outline.append(node_id)
                else:
                    outline.insert(outline.index(before), node_id)
                ops.append({"op": "set_outputs", "value": list(outline)})
                continue
            node = _materialize_feature(command, patch_nodes)
            patch_nodes[node.id] = node
            outline.append(node.id)
            ops.append({"op": "add_node", "value": _node_dict(node)})
            ops.append({"op": "set_outputs", "value": list(outline)})
        if self.commands:
            description = ", ".join(command["command"] for command in self.commands)
        else:
            description = "No semantic changes"
        return {
            "patch_id": semantic_patch_id(self.commands),
            "description": description,
            "ops": ops,
        }

    def compile(self, graph_id: str) -> GraphBuilder:
        """Lower the live model into a :class:`GraphBuilder`."""
        builder = GraphBuilder(graph_id)
        for name, parameter in self.parameters.items():
            builder.add_parameter(
                name,
                parameter["ir_type"],
                parameter["raw_value"],
                formula=parameter["formula"],
            )
        for handle, blob in self.blobs.items():
            builder.add_spline_blob(
                handle,
                blob["points"],
                degree=blob["degree"],
                closed=blob["closed"],
            )
        for node in self.nodes.values():
            builder.add_node(
                node.id,
                node.name,
                node.kind,
                node.inputs,
                node.output_type,
                node.state,
                metadata=node.metadata,
            )
        builder.set_outputs(self.outline)
        return builder

    def load_commands(self, commands: Sequence[Mapping[str, Any]]) -> None:
        """Replay a saved batch onto an empty command list. Blobs may already exist."""
        if self.commands or self.nodes or self.parameters:
            raise RuntimeError("load_commands expects a model with no commands yet")
        if not isinstance(commands, Sequence) or isinstance(commands, (str, bytes)):
            raise TypeError("commands must be a list")
        for index, command in enumerate(commands):
            try:
                normalized = normalize_semantic_command(command)
            except ValueError as exc:
                raise ValueError(f"command {index}: {exc}") from exc
            self._ingest({"command": normalized["command"], "args": normalized["args"]})

    def _ingest(
        self,
        command: dict[str, Any],
        *,
        pending_parameter: dict[str, Any] | None = None,
    ) -> None:
        command_name = command["command"]
        args = command["args"]
        if command_name == "upsert_parameter":
            pending = pending_parameter or _pending_parameter(command)
            if pending is None:
                raise ValueError("upsert_parameter is missing a value")
            existing = self.parameters.get(pending["name"])
            if existing is not None and existing["ir_type"] != pending["ir_type"]:
                raise ValueError(
                    f"parameter {pending['name']!r} is {existing['ir_type']}; "
                    f"refusing to change it to {pending['ir_type']}"
                )
            self.parameters[pending["name"]] = pending
            self.commands.append(command)
            return
        if command_name == "set_design_contract":
            node = _contract_live_node(args["contract"])
            self.nodes[node.id] = node
            self.commands.append(command)
            return
        if command_name == "rename_node":
            node = self._require_node(args["node_id"])
            node.name = args["name"]
            self.commands.append(command)
            return
        if command_name == "set_feature_input":
            node = self._require_node(args["node_id"])
            _apply_feature_input_update(node, args)
            self.commands.append(command)
            return
        if command_name == "set_node_suppressed":
            node = self._require_node(args["node_id"])
            node.state = {"status": "suppressed" if args["suppressed"] else "valid"}
            self.commands.append(command)
            return
        if command_name == "delete_node":
            node_id = args["node_id"]
            self._require_node(node_id)
            users = [
                other.id
                for other in self.nodes.values()
                if other.id != node_id and node_id in other.refs
            ]
            if users:
                raise ValueError(f"node {node_id!r} is still used by {', '.join(users)}")
            del self.nodes[node_id]
            self.outline = [item for item in self.outline if item != node_id]
            self.commands.append(command)
            return
        if command_name == "remove_parameter":
            parameter_name = _parameter_name(args["name"])
            if parameter_name not in self.parameters:
                raise ValueError(f"parameter {parameter_name!r} was not found")
            users = self._parameter_users(parameter_name)
            if users:
                raise ValueError(
                    f"parameter {parameter_name!r} is still used by {', '.join(users)}"
                )
            del self.parameters[parameter_name]
            args["name"] = parameter_name
            self.commands.append(command)
            return
        if command_name in {"upsert_sketch_entities", "upsert_sketch_constraints"}:
            self._ingest_sketch_update(command)
            return
        if command_name == "reorder_feature":
            self._ingest_reorder(command)
            return
        if command_name not in _FEATURE_COMMANDS:
            raise ValueError(f"unknown semantic command {command_name!r}")
        if command_name in {"create_datum_point", "create_datum_frame", "create_curve_3d"}:
            parent = args.get("parent_frame")
            if parent is None:
                args.pop("parent_frame", None)
            else:
                self._require_node(parent, "frame")
            if command_name == "create_datum_point":
                args["position_mm"] = _vec3(args.get("position_mm"))
            elif command_name == "create_datum_frame":
                defn = _datum_frame_definition(args.get("definition"))
                self._check_datum_frame_refs(defn)
                args["definition"] = defn
            else:
                defn = self._curve_3d_definition(args.get("definition"))
                self._check_curve_3d_refs(defn)
                args["definition"] = defn
        elif command_name == "create_datum_plane":
            defn = _datum_plane_definition(args.get("definition"))
            self._check_datum_plane_refs(defn)
            args["definition"] = defn
        elif command_name == "transform_solid":
            self._require_node(args.get("solid"), "solid")
            _flag(args.get("copy", False), "copy")
            args["transform"] = self._transform_spec(args.get("transform"))
        elif command_name in {"create_sketch", "mirror_feature", "draft_faces"}:
            key = "neutral_plane" if command_name == "draft_faces" else "plane"
            plane = args[key]
            if isinstance(plane, Mapping) and plane.get("kind") in {"frame_ref", "plane_ref"}:
                plane = _plane(plane)
                if plane["kind"] == "frame_ref":
                    self._require_node(plane["frame"], "frame")
                else:
                    self._require_node(plane["plane"], "plane")
                offset = plane.get("offset")
                if offset is not None and offset["binding"] == "param":
                    self._require_param(offset["param_id"], "length")
                args[key] = plane
            elif isinstance(plane, Mapping) and plane.get("offset") is not None:
                offset = plane["offset"]
                if isinstance(offset, Mapping) and offset.get("binding") == "param":
                    self._require_param(offset["param_id"], "length")
        if command_name in _MECHANICAL_LENGTHS:
            self._normalize_mechanical_args(command_name, args)
        if command_name == "extrude_sketch" and args.get("depth_spec") is not None:
            depth = args["depth_spec"]
            if not isinstance(depth, Mapping):
                raise TypeError("depth_spec must be a mapping")
            mode = depth.get("mode")
            if mode == "blind":
                args["depth_spec"] = {"mode": mode, "distance": self._dim(depth["distance"], "length")}
            elif mode == "up_to_face":
                args["depth_spec"] = extrude_depth_up_to_face(depth["face"])
            elif mode not in ("through_all", "up_to_next"):
                raise ValueError(f"unknown extrude depth mode {mode!r}")
        if command_name == "fillet_edges" and args.get("end_radius") is not None:
            args["end_radius"] = self._dim(args["end_radius"], "length")
        if command_name == "create_sketch":
            entities = _normalize_entities(args.get("entities"))
            if "entities" in args:
                args["entities"] = entities
            if "profiles" in args:
                args["profiles"] = _normalize_profiles(args["profiles"], entities)
            if "constraints" in args:
                args["constraints"] = _normalize_constraints(args["constraints"], entities)
            if "patterns" in args:
                args["patterns"] = _normalize_patterns(args["patterns"], entities)
                self._check_sketch_pattern_bindings(args["patterns"])
        if command_name in {"create_sheet_metal_base_flange", "add_sheet_metal_flange", "add_sheet_metal_curl"}:
            if args.get("relief") is not None:
                args["relief"] = _normalize_sheet_metal_relief(args["relief"])
            if command_name == "add_sheet_metal_flange" and "holes" in args:
                holes = args["holes"]
                if isinstance(holes, (str, bytes)) or not isinstance(holes, Sequence):
                    raise TypeError("holes must be a list of flange hole objects")
                args["holes"] = [_normalize_flange_hole(hole) for hole in holes]
        node = _materialize_feature(command, self.nodes)
        if node.id in self.nodes or node.id == CONTRACT_NODE_ID:
            raise ValueError(f"node id {node.id!r} already exists")
        self._check_feature_refs(command, node)
        self.nodes[node.id] = node
        self.outline.append(node.id)
        self.commands.append(command)

    def _normalize_mechanical_args(self, command: str, args: dict[str, Any]) -> None:
        for key, default in _COMMAND_DEFAULTS[command].items():
            args.setdefault(key, default)
        for field in _MECHANICAL_LENGTHS[command]:
            if args.get(field) is not None:
                args[field] = self._dim(args[field], "length")
        for field in _MECHANICAL_ANGLES.get(command, ()):
            if args.get(field) is not None:
                args[field] = self._dim(args[field], "angle")
        if "origin_mm" in args:
            args["origin_mm"] = _vec3(args["origin_mm"])
        if "axis" in args:
            args["axis"] = _direction(args["axis"], "axis")
        if command in _GEAR_COMMANDS:
            _flag(args["keyway"], "keyway")
            teeth = _count_input(args["teeth"], maximum=0xFFFFFFFF)
            self._check_count_binding(teeth)
            args["teeth"] = teeth
            if args.get("profile_shift_x") is not None:
                args["profile_shift_x"] = _num(args["profile_shift_x"], "profile_shift_x")
        elif command == "create_keyway_bore":
            self._require_node(args["solid"], "solid")
            _flag(args["standard_din6885"], "standard_din6885")
            if not args["standard_din6885"] and any(
                args.get(field) is None for field in ("custom_width", "custom_depth")
            ):
                raise ValueError("custom keyway requires custom_width and custom_depth")
            args["key_direction"] = _direction(args["key_direction"], "key_direction")
            args["depth"] = self._hole_depth(args["depth"])
        elif command == "create_helical_spring":
            _flag(args["left_handed"], "left_handed")
            args["active_coils"] = _positive_num(args["active_coils"], "active_coils")
            if args["end_style"] not in ("open", "closed", "closed_ground"):
                raise ValueError("end_style must be open, closed, or closed_ground")
        elif command == "create_primitive_torus":
            major, minor = args["major_radius"], args["minor_radius"]
            if major["source"] == minor["source"] == "literal":
                major_mm = Quantity("length", major["value"], major["unit"]).canonical_value()
                minor_mm = Quantity("length", minor["value"], minor["unit"]).canonical_value()
                if major_mm <= minor_mm:
                    raise ValueError("torus major_radius must exceed minor_radius")
        elif command == "split_body":
            self._require_node(args["solid"], "solid")
            _flag(args["keep_positive"], "keep_positive")
            plane, tool = args.get("plane"), args.get("tool_solid")
            if (plane is None) == (tool is None):
                raise ValueError("split_body requires exactly one of plane or tool_solid")
            if tool is not None:
                self._require_node(tool, "solid")
                if tool == args["solid"]:
                    raise ValueError("split_body requires a distinct tool_solid")
            else:
                args["plane"] = _plane(plane)
                if args["plane"]["kind"] == "frame_ref":
                    self._require_node(args["plane"]["frame"], "frame")
                elif args["plane"]["kind"] == "plane_ref":
                    self._require_node(args["plane"]["plane"], "plane")
                offset = args["plane"].get("offset")
                if isinstance(offset, Mapping) and offset.get("binding") == "param":
                    self._require_param(offset["param_id"], "length")

    def _check_count_binding(self, count: Mapping[str, Any]) -> None:
        if count["source"] == "param":
            self._require_param(count["param_id"], "int")
        elif count["source"] == "node_output":
            self._require_node(count["node_id"], "int")

    def _check_sketch_pattern_bindings(self, patterns: Sequence[Mapping[str, Any]]) -> None:
        for pattern in patterns:
            if pattern["kind"] == "polar":
                axes = [(pattern, "total_angle", "angle")]
            else:
                axes = [(pattern, "spacing", "length")]
                if "second_direction" in pattern:
                    axes.append((pattern["second_direction"], "spacing", "length"))
            for axis, field, dimension in axes:
                self._check_count_binding(axis["count"])
                dim = axis[field]
                if dim["binding"] == "param":
                    self._require_param(dim["param_id"], dimension)

    def _check_feature_refs(self, command: dict[str, Any], node: _LiveNode) -> None:
        command_name = command["command"]
        args = command["args"]
        if command_name == "create_sketch":
            for entity in args.get("entities", []):
                if entity.get("kind") == "spline_blob" and entity["blob"] not in self.blobs:
                    raise ValueError(f"blob {entity['blob']!r} was not found")
            return
        for ref in node.refs:
            if ref not in self.nodes:
                raise ValueError(f"node {ref!r} was not found")
        if command_name == "add_mate":
            self._require_node(args["left"], "component")
            self._require_node(args["right"], "component")
        elif command_name == "insert_component":
            source = args["source"]
            if source.get("kind") == "local_node":
                self._require_node(source["node_id"], "solid", "surface", "assembly")
        elif command_name == "tag_topology":
            self._require_node(args["solid"], "solid", "surface")
        elif command_name == "add_design_assertion":
            if "target" in args:
                self._require_node(args["target"])
            if args["kind"]["rule"] == "boolean_condition":
                self._require_node(args["kind"]["condition"], "bool")
        elif command_name in {"extrude_sketch", "revolve_sketch", "create_sheet_metal_base_flange"}:
            self._require_node(args["sketch"], "sketch")
            if "target" in args:
                self._require_node(args["target"], "solid")
            if command_name == "revolve_sketch":
                if args.get("axis_frame") is not None:
                    self._require_node(args["axis_frame"], "frame")
                if args.get("axis_point") is not None:
                    self._require_node(args["axis_point"], "point3")
        elif command_name == "sweep_profile":
            self._require_node(args["profile"], "sketch")
            path = args["path"]
            if path.get("path") == "sketch":
                self._require_node(path["node_id"], "sketch")
            elif path.get("path") == "curve_3d":
                self._require_node(path["node_id"], "curve_3d")
            if args.get("twist_angle") is not None:
                self._dim(args["twist_angle"], "angle")
            if args.get("end_scale") is not None:
                _positive_num(args["end_scale"], "end_scale")
        elif command_name == "loft_sections":
            sections = args["sections"]
            for section in sections:
                self._require_node(section, "sketch")
            section_set = set(sections)
            seen_guides: set[str] = set()
            for guide in args.get("guides", []):
                self._require_node(guide, "sketch", "curve_3d")
                if guide in section_set:
                    raise ValueError(f"loft guide {guide!r} cannot duplicate a section")
                if guide in seen_guides:
                    raise ValueError(f"loft guide {guide!r} is duplicated")
                seen_guides.add(guide)
        elif command_name == "boolean_solids":
            self._require_node(args["target"], "solid")
            for tool in args["tools"]:
                self._require_node(tool, "solid")
        elif command_name == "pattern_feature":
            self._require_node(args["solid"], "solid", "point3", "frame")
            defn = args["definition"]
            if defn.get("frame") is not None:
                self._require_node(defn["frame"], "frame")
            if defn.get("pattern") == "polar" and defn.get("axis_point") is not None:
                self._require_node(defn["axis_point"], "point3")
        elif command_name in {
            "create_hole",
            "fillet_edges",
            "chamfer_edges",
            "shell_solid",
            "draft_faces",
            "mirror_feature",
            "direct_face_edit",
            "add_sheet_metal_flange",
            "add_sheet_metal_curl",
        }:
            self._require_node(args["solid"], "solid")

    def _allocate(self, name: str, node_id: str | None, prefix: str) -> str:
        _feature_name(name)
        if node_id is None:
            return self._auto_id(name, prefix)
        return _explicit_id(node_id, self.nodes)

    def _auto_id(self, name: str, prefix: str) -> str:
        raw = re.sub(r"[^0-9A-Za-z_]+", "_", name.strip()).strip("_").lower()
        if not raw or not raw[0].isalpha():
            raw = prefix
        candidate = raw
        number = 2
        while candidate in self.nodes or candidate == CONTRACT_NODE_ID:
            candidate = f"{raw}_{number}"
            number += 1
        return candidate

    def _require_node(self, node_id: str, *output_types: str) -> _LiveNode:
        if not isinstance(node_id, str) or not node_id.strip():
            raise ValueError("node id cannot be empty")
        node = self.nodes.get(node_id)
        if node is None:
            raise ValueError(f"node {node_id!r} was not found")
        if output_types and node.output_type not in output_types:
            expected = " or ".join(output_types)
            raise TypeError(f"node {node_id!r} outputs {node.output_type}, expected {expected}")
        return node

    def _require_param(self, name: str, ir_type: str) -> None:
        parameter = self.parameters.get(name)
        if parameter is None:
            raise ValueError(f"parameter {name!r} was not found")
        if parameter["ir_type"] != ir_type:
            raise TypeError(
                f"parameter {name!r} is {parameter['ir_type']}, expected {ir_type}"
            )

    def _dim(self, value: Any, dimension: str) -> dict[str, Any]:
        if isinstance(value, str):
            self._require_param(value, dimension)
            return {"source": "param", "param_id": value}
        if isinstance(value, Mapping) and value.get("source") == "param":
            self._require_param(str(value["param_id"]), dimension)
            return {"source": "param", "param_id": str(value["param_id"])}
        if isinstance(value, Mapping) and value.get("source") == "literal":
            return _literal_dim(value, dimension)
        if isinstance(value, Mapping) and value.get("source") == "node_output":
            node_id = value.get("node_id")
            self._require_node(node_id, dimension)
            return {"source": "node_output", "node_id": node_id, "port": value.get("port", "out")}
        quantity = _coerce_quantity(value, dimension)
        payload = {"source": "literal"}
        payload.update(quantity.to_json())
        return payload

    def _transform_spec(self, transform: Any) -> dict[str, Any]:
        if not isinstance(transform, Mapping):
            raise TypeError("transform must be a mapping or Mat4")
        mode = transform.get("mode")
        spec: dict[str, Any] = {"mode": mode}
        if mode == "translate_rotate":
            spec.update(_spatial_pose(transform))
        elif mode == "rotate_axis":
            spec["axis_origin_mm"] = _vec3(transform.get("axis_origin_mm", (0, 0, 0)))
            spec["axis_direction"] = _direction(transform.get("axis_direction"), "rotation axis")
            spec["angle"] = self._dim(transform.get("angle"), "angle")
        elif mode == "matrix":
            matrix = Mat4.from_rows(transform.get("matrix", ()))
            if not matrix.is_rigid(tol=1e-4):
                raise ValueError("transform matrix must be rigid")
            spec["matrix"] = matrix.to_rows()
        elif mode == "frame_to_frame":
            source = transform.get("from_frame")
            target = transform.get("to_frame")
            if source is not None:
                self._require_node(source, "frame")
            self._require_node(target, "frame")
            spec.update(from_frame=source, to_frame=target)
        else:
            raise ValueError(f"unknown transform mode {mode!r}")
        return _checked_spatial_spec(transform, spec)

    def _int_input(self, value: Any) -> dict[str, Any]:
        if isinstance(value, str):
            self._require_param(value, "int")
            return {"source": "param", "param_id": value}
        if isinstance(value, Mapping) and value.get("source") == "param":
            self._require_param(str(value["param_id"]), "int")
            return {"source": "param", "param_id": str(value["param_id"])}
        if isinstance(value, Mapping) and value.get("source") == "literal":
            number = value.get("value")
            if isinstance(number, bool) or not isinstance(number, int) or number < 1:
                raise ValueError("count must be an int >= 1")
            return {"source": "literal", "value": number}
        if isinstance(value, bool) or not isinstance(value, int):
            raise TypeError("count must be an int >= 1 or a parameter name")
        if value < 1:
            raise ValueError("count must be at least 1")
        return {"source": "literal", "value": value}

    def _hole_depth(self, depth: Any) -> dict[str, Any]:
        if depth is None or depth == "through_all":
            return {"kind": "through_all"}
        if isinstance(depth, Mapping) and depth.get("kind") == "through_all":
            return {"kind": "through_all"}
        if isinstance(depth, Mapping) and depth.get("kind") == "blind":
            return {"kind": "blind", "depth": self._dim(depth.get("depth"), "length")}
        if isinstance(depth, tuple) and len(depth) == 2 and depth[0] == "blind":
            return {"kind": "blind", "depth": self._dim(depth[1], "length")}
        return {"kind": "blind", "depth": self._dim(depth, "length")}

    def _hole_profile(
        self,
        profile: str,
        bore_diameter: Any,
        bore_depth: Any,
        sink_diameter: Any,
        sink_angle: Any,
    ) -> dict[str, Any]:
        if profile in (None, "simple"):
            return {"kind": "simple"}
        if profile == "counterbore":
            if bore_diameter is None or bore_depth is None:
                raise ValueError("counterbore profile requires bore_diameter and bore_depth")
            return {
                "kind": "counterbore",
                "bore_diameter": self._dim(bore_diameter, "length"),
                "bore_depth": self._dim(bore_depth, "length"),
            }
        if profile == "countersink":
            if sink_diameter is None or sink_angle is None:
                raise ValueError("countersink profile requires sink_diameter and sink_angle")
            return {
                "kind": "countersink",
                "sink_diameter": self._dim(sink_diameter, "length"),
                "sink_angle": self._dim(sink_angle, "angle"),
            }
        raise ValueError("profile must be simple, counterbore, or countersink")

    def _sweep_path(
        self,
        path: str | Sequence[Sequence[float]] | Mapping[str, Any],
    ) -> dict[str, Any]:
        if isinstance(path, str):
            node = self._require_node(path)
            if node.output_type == "curve_3d":
                return {"path": "curve_3d", "node_id": path}
            if node.output_type == "sketch":
                return {"path": "sketch", "node_id": path}
            raise ValueError(
                f"sweep path node {path!r} outputs {node.output_type}, expected sketch or curve_3d"
            )
        if isinstance(path, Mapping):
            kind = path.get("path")
            if kind == "sketch":
                node_id = path.get("node_id")
                if not isinstance(node_id, str) or not node_id.strip():
                    raise ValueError("sweep sketch path requires a non-empty node_id")
                self._require_node(node_id, "sketch")
                return {"path": "sketch", "node_id": node_id}
            if kind == "curve_3d":
                node_id = path.get("node_id")
                if not isinstance(node_id, str) or not node_id.strip():
                    raise ValueError("sweep curve_3d path requires a non-empty node_id")
                self._require_node(node_id, "curve_3d")
                return {"path": "curve_3d", "node_id": node_id}
            if kind == "polyline":
                raw_points = path.get("points_mm")
                if isinstance(raw_points, (str, bytes)) or not isinstance(raw_points, Sequence):
                    raise TypeError("sweep polyline path points_mm must be a list of 3D points")
                points = [_vec3(point) for point in raw_points]
                if len(points) < 2:
                    raise ValueError("sweep polyline path requires at least 2 points")
                return {"path": "polyline", "points_mm": points}
            raise ValueError(f"unknown sweep path kind {kind!r}")
        if isinstance(path, Sequence) and not isinstance(path, (str, bytes)):
            points = [_vec3(point) for point in path]
            if len(points) < 2:
                raise ValueError("sweep polyline path requires at least 2 points")
            return {"path": "polyline", "points_mm": points}
        raise TypeError("sweep path must be a sketch or curve_3d id, path mapping, or list of 3D points")

    def _check_point3_refs(self, points: Sequence[Mapping[str, Any]]) -> None:
        for point in points:
            if point.get("source") == "datum_point":
                self._require_node(point["node_id"], "point3")

    def _check_datum_frame_refs(self, definition: Mapping[str, Any]) -> None:
        mode = definition["mode"]
        if mode == "three_point_refs":
            self._check_point3_refs(
                (definition["origin"], definition["x_point"], definition["xy_point"])
            )
        elif mode == "on_curve":
            self._require_node(definition["curve"], "curve_3d")

    def _check_datum_plane_refs(self, definition: Mapping[str, Any]) -> None:
        mode = definition["mode"]
        if mode == "from_frame":
            self._require_node(definition["frame"], "frame")
            if (offset := definition.get("offset")) is not None and offset["binding"] == "param":
                self._require_param(offset["param_id"], "length")
        elif mode == "offset_datum":
            offset = definition["offset"]
            if offset["binding"] == "param":
                self._require_param(offset["param_id"], "length")
        elif mode == "through_three_points":
            self._check_point3_refs(
                (definition["origin"], definition["x_point"], definition["xy_point"])
            )
        elif mode == "normal_to_curve":
            self._require_node(definition["curve"], "curve_3d")

    def _check_curve_3d_refs(self, definition: Mapping[str, Any]) -> None:
        if definition["kind"] in {"spline_interpolate", "polyline"}:
            self._check_point3_refs(definition["points"])

    def _curve_3d_definition(self, definition: Any) -> dict[str, Any]:
        if not isinstance(definition, Mapping):
            raise TypeError("curve_3d definition must be a mapping")
        kind = definition.get("kind")
        spec: dict[str, Any] = {"kind": kind}
        if kind in {"spline_interpolate", "polyline"}:
            closed = definition.get("closed", False)
            _flag(closed, "closed")
            raw_points = definition.get("points")
            if isinstance(raw_points, (str, bytes)) or not isinstance(raw_points, Sequence):
                raise TypeError("curve_3d points must be a list of Point3Input objects")
            min_pts = 3 if closed else 2
            if len(raw_points) < min_pts:
                raise ValueError(f"curve_3d {kind} requires at least {min_pts} points")
            spec.update(points=[_point3_input(pt) for pt in raw_points], closed=closed)
            if kind == "spline_interpolate":
                start_t = definition.get("start_tangent")
                end_t = definition.get("end_tangent")
                samples = definition.get("samples_per_span")
                spec.update(
                    start_tangent=_direction(start_t, "start_tangent")
                    if start_t is not None
                    else None,
                    end_tangent=_direction(end_t, "end_tangent")
                    if end_t is not None
                    else None,
                    samples_per_span=_curve_sample_count(samples, "samples_per_span")
                    if samples is not None
                    else None,
                )
        elif kind == "helix":
            radius = self._dim(definition.get("radius"), "length")
            if radius["source"] == "literal" and radius["value"] <= 0.0:
                raise ValueError("curve_3d helix radius must be positive")
            pitch = self._dim(definition.get("pitch"), "length")
            if pitch["source"] == "literal" and pitch["value"] <= 0.0:
                raise ValueError("curve_3d helix pitch must be positive")
            turns = _positive_num(definition.get("turns"), "turns")
            origin = _vec3(definition.get("origin_mm", _ORIGIN))
            left_handed = definition.get("left_handed", False)
            _flag(left_handed, "left_handed")
            samples = definition.get("samples_per_turn")
            spec.update(
                radius=radius,
                pitch=pitch,
                turns=turns,
                origin_mm=origin,
                left_handed=left_handed,
                samples_per_turn=_curve_sample_count(samples, "samples_per_turn")
                if samples is not None
                else None,
            )
        elif kind == "parametric":
            spec.update(chord_tolerance_mm=None, max_samples=None)
            spec.update(_parametric_curve_fields(definition, spatial=True))
        else:
            raise ValueError(f"unknown curve_3d kind {kind!r}")
        return _checked_curve_spec(definition, spec)

    def _sketch_ids(self, values: Sequence[str], label: str) -> list[str]:
        if isinstance(values, (str, bytes)) or not isinstance(values, Sequence):
            raise TypeError(f"{label} must be a list of sketch ids")
        ids: list[str] = []
        for value in values:
            if not isinstance(value, str):
                raise TypeError(f"{label} must be a sketch id")
            self._require_node(value, "sketch")
            ids.append(value)
        return ids

    def _loft_guide_ids(self, values: Sequence[str], section_ids: Sequence[str]) -> list[str]:
        if isinstance(values, (str, bytes)) or not isinstance(values, Sequence):
            raise TypeError("loft guide must be a list of sketch or curve_3d ids")
        section_set = set(section_ids)
        seen: set[str] = set()
        ids: list[str] = []
        for value in values:
            if not isinstance(value, str):
                raise TypeError("loft guide must be a sketch or curve_3d id")
            self._require_node(value, "sketch", "curve_3d")
            if value in section_set:
                raise ValueError(f"loft guide {value!r} cannot duplicate a section")
            if value in seen:
                raise ValueError(f"loft guide {value!r} is duplicated")
            seen.add(value)
            ids.append(value)
        return ids

    def _component_source(self, source: str | Mapping[str, Any]) -> dict[str, Any]:
        if isinstance(source, str):
            self._require_node(source, "solid", "surface", "assembly")
            return {"kind": "local_node", "node_id": source}
        if isinstance(source, Mapping):
            kind = source.get("kind")
            if kind == "local_node":
                node_id = source.get("node_id")
                if not isinstance(node_id, str):
                    raise TypeError("local component source needs a node id")
                self._require_node(node_id, "solid", "surface", "assembly")
                return {"kind": "local_node", "node_id": node_id}
            if kind == "external_ref":
                ref_id = source.get("ref_id")
                if not isinstance(ref_id, str) or not ref_id.strip():
                    raise ValueError("external component source needs a ref id")
                return {"kind": "external_ref", "ref_id": ref_id}
        raise TypeError("component source must be a node id or a source object")

    def _normalize_pattern(self, definition: Mapping[str, Any]) -> dict[str, Any]:
        if not isinstance(definition, Mapping):
            raise TypeError("pattern definition must be an object")
        kind = definition.get("pattern")
        if kind == "linear":
            wire: dict[str, Any] = {
                "pattern": "linear",
                "direction": _direction(definition["direction"], "pattern direction"),
                "count": self._int_input(definition["count"]),
                "spacing": self._dim(definition["spacing"], "length"),
            }
            second = definition.get("second_direction")
            if second is not None:
                if not isinstance(second, Mapping):
                    raise TypeError("second pattern direction must be an object")
                wire["second_direction"] = {
                    "direction": _direction(second["direction"], "second pattern direction"),
                    "count": self._int_input(second["count"]),
                    "spacing": self._dim(second["spacing"], "length"),
                }
            if (frame := definition.get("frame")) is not None:
                self._require_node(frame, "frame")
                wire["frame"] = frame
            return wire
        if kind == "polar":
            wire = {
                "pattern": "polar",
                "axis_origin_mm": _vec3(definition.get("axis_origin_mm", (0.0, 0.0, 0.0))),
                "axis_direction": _direction(
                    definition.get("axis_direction", (0.0, 0.0, 1.0)),
                    "pattern axis",
                ),
                "count": self._int_input(definition["count"]),
                "total_angle": self._dim(definition["total_angle"], "angle"),
            }
            for field, dimension in (("radius", "length"), ("start_angle", "angle")):
                if (value := definition.get(field)) is not None:
                    wire[field] = self._dim(value, dimension)
            if (frame := definition.get("frame")) is not None:
                self._require_node(frame, "frame")
                wire["frame"] = frame
            if (axis_point := definition.get("axis_point")) is not None:
                self._require_node(axis_point, "point3")
                wire["axis_point"] = axis_point
            return wire
        raise ValueError("pattern must be linear or polar")

    def _face_edit(
        self,
        edit: str | Mapping[str, Any],
        *,
        distance: Any = None,
        delta_mm: Sequence[float] | None = None,
    ) -> dict[str, Any]:
        payload: Mapping[str, Any]
        if isinstance(edit, str):
            op = edit
            payload = {}
        elif isinstance(edit, Mapping):
            op = edit.get("op")
            payload = edit
        else:
            raise TypeError("face edit must be offset, move, delete_and_heal, or an edit object")
        if op == "offset":
            value = distance if distance is not None else payload.get("distance")
            if value is None:
                raise ValueError("face offset requires distance")
            return {"op": "offset", "distance": self._dim(value, "length")}
        if op == "move":
            delta = delta_mm if delta_mm is not None else payload.get("delta_mm")
            if delta is None:
                raise ValueError("face move requires delta_mm")
            return {"op": "move", "delta_mm": _vec3(delta)}
        if op == "delete_and_heal":
            return {"op": "delete_and_heal"}
        raise ValueError("face edit must be offset, move, or delete_and_heal")

    def _assertion_kind(self, kind: Mapping[str, Any]) -> dict[str, Any]:
        if not isinstance(kind, Mapping):
            raise TypeError("assertion kind must be an object")
        rule = kind.get("rule")
        if rule == "volume_bounds":
            wire: dict[str, Any] = {"rule": "volume_bounds"}
            for key in ("min_mm3", "max_mm3"):
                if key in kind and kind[key] is not None:
                    wire[key] = _num(kind[key], key)
            return wire
        if rule == "min_wall_thickness":
            return {"rule": "min_wall_thickness", "min": self._dim(kind.get("min"), "length")}
        if rule == "boolean_condition":
            condition = kind.get("condition")
            if not isinstance(condition, str) or not condition.strip():
                raise ValueError("boolean condition requires a node id")
            return {"rule": "boolean_condition", "condition": condition}
        if rule == "custom":
            expression = kind.get("expression")
            if not isinstance(expression, str) or not expression.strip():
                raise ValueError("custom assertion expression cannot be empty")
            params = kind.get("params", {})
            if not isinstance(params, Mapping):
                raise TypeError("custom assertion params must be an object")
            ordered: dict[str, str] = {}
            for key in sorted(params, key=str):
                value = params[key]
                if not isinstance(key, str) or not isinstance(value, str):
                    raise TypeError("custom assertion params must be strings")
                ordered[key] = value
            return {"rule": "custom", "expression": expression, "params": ordered}
        raise ValueError(
            "assertion rule must be volume_bounds, min_wall_thickness, boolean_condition, or custom"
        )

    def _parameter_users(self, name: str) -> list[str]:
        users: list[str] = []
        for other, parameter in self.parameters.items():
            if other == name:
                continue
            formula = parameter.get("formula")
            if isinstance(formula, str) and name in _formula_dependencies(formula, other):
                users.append(f"parameter `{other}`")
        for node in self.nodes.values():
            if _tree_mentions_param(node.inputs, name):
                users.append(f"node `{node.id}`")
        return users

    def _ingest_sketch_update(self, command: dict[str, Any]) -> None:
        args = command["args"]
        node = self._require_node(args["node_id"], "sketch")
        current = json.loads(node.inputs["feature_spec"]["value"])
        if "replace" in args:
            _flag(args["replace"], "replace")
        args["replace"] = bool(args.get("replace", False))
        if command["command"] == "upsert_sketch_entities":
            incoming = _normalize_entities(args.get("entities"))
            if not incoming:
                raise ValueError("sketch entity upsert cannot be empty")
            args["entities"] = incoming
        else:
            incoming_constraints = _normalize_constraints(
                args.get("constraints"),
                current.get("entities", []),
            )
            if not incoming_constraints:
                raise ValueError("sketch constraint upsert cannot be empty")
            args["constraints"] = incoming_constraints
        spec = _next_sketch_spec(current, command)
        for entity in spec.get("entities", []):
            if entity.get("kind") == "spline_blob" and entity["blob"] not in self.blobs:
                raise ValueError(f"blob {entity['blob']!r} was not found")
        node.inputs = _sketch_inputs(spec)
        node.refs = _collect_refs(node.inputs)
        self.commands.append(command)

    def _ingest_reorder(self, command: dict[str, Any]) -> None:
        args = command["args"]
        node_id = args["node_id"]
        self._require_node(node_id)
        if node_id not in self.outline:
            raise ValueError(f"feature {node_id!r} is not in the feature tree")
        before = args.get("before")
        if before is None:
            args.pop("before", None)
            self.outline = [item for item in self.outline if item != node_id]
            self.outline.append(node_id)
        else:
            if not isinstance(before, str) or not before.strip():
                raise ValueError("reorder target cannot be empty")
            if before == node_id:
                raise ValueError("reorder target cannot be the same node")
            self._require_node(before)
            if before not in self.outline:
                raise ValueError(f"feature {before!r} is not in the feature tree")
            self.outline = [item for item in self.outline if item != node_id]
            self.outline.insert(self.outline.index(before), node_id)
        self.commands.append(command)


class EngineeringDocument:
    """A named project whose model speaks SemanticCommand and saves ``.aicad``."""

    def __init__(self, project_name: str, *, graph_id: str | None = None) -> None:
        if not isinstance(project_name, str) or not any(not char.isspace() for char in project_name):
            raise ValueError("project name must contain a non-space character")
        self.project_name = project_name
        self.graph_id = graph_id if graph_id is not None else _slug(project_name, "project")
        if not isinstance(self.graph_id, str) or not any(not char.isspace() for char in self.graph_id):
            raise ValueError("graph id must contain a non-space character")
        self.model = SemanticModelBuilder()

    def __getattr__(self, name: str) -> Any:
        return getattr(self.model, name)

    def compile(self) -> GraphBuilder:
        """Lower the document to a graph builder."""
        return self.model.compile(self.graph_id)

    def save(
        self,
        path: str | Any,
        *,
        kernel_fingerprint: Mapping[str, str] | None = None,
    ) -> Any:
        """Write the ``.aicad`` directory plus ``semantic-commands.json``."""
        from pathlib import Path

        from aicad.container import save_aicad_directory

        builder = self.compile()
        dest = save_aicad_directory(
            path,
            self.project_name,
            builder,
            kernel_fingerprint=kernel_fingerprint,
        )
        sidecar = {
            "project_name": self.project_name,
            "graph_id": self.graph_id,
            "commands": self.to_commands(),
        }
        Path(dest, "semantic-commands.json").write_text(
            json.dumps(sidecar, indent=2, allow_nan=False, ensure_ascii=False) + "\n",
            encoding="utf-8",
        )
        return dest

    @classmethod
    def open(cls, path: str) -> EngineeringDocument:
        """Read a project written by :meth:`save`."""
        from pathlib import Path

        dest = Path(path)
        manifest_path = dest / "manifest.json"
        graph_path = dest / "graph.ir.json"
        commands_path = dest / "semantic-commands.json"
        if not commands_path.is_file():
            raise FileNotFoundError(f"semantic-commands.json is missing in {dest}")
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        graph = json.loads(graph_path.read_text(encoding="utf-8"))
        sidecar = json.loads(commands_path.read_text(encoding="utf-8"))
        document = cls(manifest["project_name"], graph_id=sidecar.get("graph_id", graph["graph_id"]))
        for handle, entry in graph.get("blobs", {}).items():
            if entry.get("kind") != "spline":
                continue
            payload = dest.joinpath(*entry["relative_path"].split("/")).read_bytes()
            decoded = decode_spline_blob(payload)
            document.add_spline_blob(
                handle,
                decoded["points"],
                degree=int(decoded["degree"]),
                closed=bool(decoded["closed"]),
            )
        document.load_commands(sidecar["commands"])
        return document


def _materialize_feature(
    command: Mapping[str, Any],
    nodes: Mapping[str, _LiveNode] | None = None,
) -> _LiveNode:
    command_name = str(command["command"])
    args = command["args"]
    node_id = args.get("node_id")
    if not isinstance(node_id, str) or not node_id.strip():
        raise ValueError(f"{command_name} is missing node_id")
    name = str(args["name"])
    if command_name in {"create_datum_point", "create_datum_frame"}:
        if command_name == "create_datum_point":
            kind, output_type, field = "datum_point", "point3", "position_mm"
        else:
            kind, output_type, field = "datum_frame", "frame", "definition"
        spec = {"feature": kind, field: args[field]}
        inputs: dict[str, Any] = {}
        if (parent := args.get("parent_frame")) is not None:
            spec["parent_frame"] = parent
            inputs["parent_frame"] = _node_ref(parent)
        if command_name == "create_datum_frame":
            defn = args["definition"]
            if defn["mode"] == "three_point_refs":
                inputs["points"] = _point_refs_ir(
                    (defn["origin"], defn["x_point"], defn["xy_point"])
                )
            elif defn["mode"] == "on_curve":
                inputs["curve"] = _node_ref(defn["curve"])
        return _feature_node(node_id, name, kind, output_type, spec, inputs)
    if command_name == "create_datum_plane":
        defn = args["definition"]
        spec = {"feature": "datum_plane", "definition": defn}
        inputs = {}
        mode = defn["mode"]
        if mode == "from_frame":
            inputs["frame"] = _node_ref(defn["frame"])
        elif mode == "through_three_points":
            inputs["points"] = _point_refs_ir((defn["origin"], defn["x_point"], defn["xy_point"]))
        elif mode == "normal_to_curve":
            inputs["curve"] = _node_ref(defn["curve"])
        return _feature_node(node_id, name, "datum_plane", "plane", spec, inputs)
    if command_name == "create_curve_3d":
        defn = args["definition"]
        spec = {"feature": "curve_3d", "definition": defn}
        inputs = {}
        if (parent := args.get("parent_frame")) is not None:
            spec["parent_frame"] = parent
            inputs["parent_frame"] = _node_ref(parent)
        kind = defn["kind"]
        if kind in {"spline_interpolate", "polyline"}:
            inputs["points"] = _point_refs_ir(defn["points"])
        elif kind == "helix":
            inputs["radius"] = _dim_ir(defn["radius"])
            inputs["pitch"] = _dim_ir(defn["pitch"])
        return _feature_node(node_id, name, "curve_3d", "curve_3d", spec, inputs)
    if command_name == "transform_solid":
        transform = args["transform"]
        spec = {
            "feature": "transform",
            "solid": args["solid"],
            "transform": transform,
            "copy": args.get("copy", False),
        }
        inputs = {"solid": _node_ref(args["solid"])}
        if transform["mode"] == "frame_to_frame":
            if (source := transform.get("from_frame")) is not None:
                inputs["from_frame"] = _node_ref(source)
            inputs["to_frame"] = _node_ref(transform["to_frame"])
        elif transform["mode"] == "rotate_axis":
            inputs["angle"] = _dim_ir(transform["angle"])
        return _feature_node(node_id, name, "transform", "solid", spec, inputs)
    if command_name == "create_primitive_box":
        spec = {
            "feature": "primitive_box",
            "width": args["width"],
            "depth": args["depth"],
            "height": args["height"],
            "origin_mm": args.get("origin_mm", _ORIGIN),
        }
        inputs = {
            "width": _dim_ir(args["width"]),
            "depth": _dim_ir(args["depth"]),
            "height": _dim_ir(args["height"]),
            "origin": _vec3_ir(spec["origin_mm"]),
        }
        return _feature_node(node_id, name, "primitive_box", "solid", spec, inputs)
    if command_name == "create_primitive_cylinder":
        spec = {
            "feature": "primitive_cylinder",
            "radius": args["radius"],
            "height": args["height"],
            "origin_mm": args.get("origin_mm", _ORIGIN),
            "axis": args.get("axis", _Z_AXIS),
        }
        inputs = {
            "radius": _dim_ir(args["radius"]),
            "height": _dim_ir(args["height"]),
            "origin": _vec3_ir(spec["origin_mm"]),
            "axis": _vec3_ir(spec["axis"]),
        }
        return _feature_node(node_id, name, "primitive_cylinder", "solid", spec, inputs)
    if command_name in _MECHANICAL_LENGTHS:
        feature = command_name.removeprefix("create_")
        spec = {"feature": feature, **{
            key: value for key, value in args.items()
            if key not in {"node_id", "name"} and value is not None
        }}
        inputs = {
            field: _dim_ir(args[field])
            for field in (*_MECHANICAL_LENGTHS[command_name], *_MECHANICAL_ANGLES.get(command_name, ()))
            if args.get(field) is not None
        }
        if command_name in _GEAR_COMMANDS:
            inputs["teeth"] = _int_ir(args["teeth"])
        if "solid" in args:
            inputs["solid"] = _node_ref(args["solid"])
        if command_name == "create_keyway_bore" and args["depth"]["kind"] == "blind":
            inputs["depth"] = _dim_ir(args["depth"]["depth"])
        if command_name == "split_body":
            if args.get("plane") is not None:
                inputs.update(_plane_ports(args["plane"]))
            if args.get("tool_solid") is not None:
                inputs["tool_solid"] = _node_ref(args["tool_solid"])
        return _feature_node(node_id, name, "std_lib_call", "solid", spec, inputs)
    if command_name == "create_sketch":
        entities = list(args.get("entities", []))
        profiles = list(args.get("profiles", []))
        constraints = list(args.get("constraints", []))
        spec = {
            "feature": "sketch_2d",
            "plane": args["plane"],
            "entities": entities,
            "profiles": profiles,
            "constraints": constraints,
        }
        if args.get("patterns"):
            spec["patterns"] = args["patterns"]
        return _feature_node(node_id, name, "sketch_2d", "sketch", spec, _sketch_ports(spec))
    if command_name == "extrude_sketch":
        spec = {
            "feature": "extrude",
            "sketch": args["sketch"],
            "distance": args["distance"],
        }
        if "direction" in args:
            spec["direction"] = args["direction"]
        spec["symmetric"] = args.get("symmetric", False)
        spec["operation"] = args.get("operation", "new_body")
        if "target" in args:
            spec["target"] = args["target"]
        inputs = {"sketch": _node_ref(args["sketch"]), "distance": _dim_ir(args["distance"])}
        if (depth := args.get("depth_spec")) is not None:
            spec["depth_spec"] = depth
            if depth["mode"] == "blind":
                inputs["depth_distance"] = _dim_ir(depth["distance"])
        if "direction" in args:
            inputs["direction"] = _vec3_ir(args["direction"])
        if "target" in args:
            inputs["target"] = _node_ref(args["target"])
        return _feature_node(node_id, name, "extrude", "solid", spec, inputs)
    if command_name == "revolve_sketch":
        spec = {
            "feature": "revolve",
            "sketch": args["sketch"],
            "axis_origin_mm": args.get("axis_origin_mm", _ORIGIN),
            "axis_direction": args.get("axis_direction", _Z_AXIS),
            "angle": args["angle"],
            "operation": args.get("operation", "new_body"),
        }
        if "target" in args:
            spec["target"] = args["target"]
        if args.get("axis_frame") is not None:
            spec["axis_frame"] = args["axis_frame"]
        if args.get("axis_point") is not None:
            spec["axis_point"] = args["axis_point"]
        inputs = {
            "sketch": _node_ref(args["sketch"]),
            "origin": _vec3_ir(spec["axis_origin_mm"]),
            "axis": _vec3_ir(spec["axis_direction"]),
            "angle": _dim_ir(args["angle"]),
        }
        if "target" in args:
            inputs["target"] = _node_ref(args["target"])
        if args.get("axis_frame") is not None:
            inputs["axis_frame"] = _node_ref(args["axis_frame"])
        if args.get("axis_point") is not None:
            inputs["axis_point"] = _node_ref(args["axis_point"])
        return _feature_node(node_id, name, "revolve", "solid", spec, inputs)
    if command_name == "sweep_profile":
        path = args["path"]
        spec_path = {"kind": path["path"]}
        spec_path.update({key: path[key] for key in path if key != "path"})
        spec = {
            "feature": "sweep",
            "profile": args["profile"],
            "path": spec_path,
            "keep_normal": args.get("keep_normal", False),
        }
        if args.get("twist_angle") is not None:
            spec["twist_angle"] = args["twist_angle"]
        if args.get("end_scale") is not None:
            spec["end_scale"] = args["end_scale"]
        inputs = {"profile": _node_ref(args["profile"])}
        if path["path"] in {"sketch", "curve_3d"}:
            inputs["path"] = _node_ref(path["node_id"])
        else:
            inputs["path"] = {
                "type": "list",
                "value": [_vec3_ir(point) for point in path["points_mm"]],
            }
        if args.get("twist_angle") is not None:
            inputs["twist_angle"] = _dim_ir(args["twist_angle"])
        return _feature_node(node_id, name, "sweep", "solid", spec, inputs)
    if command_name == "loft_sections":
        guides = list(args.get("guides", []))
        spec = {
            "feature": "loft",
            "sections": list(args["sections"]),
            "guides": guides,
            "closed": args.get("closed", False),
            "as_surface": args.get("as_surface", False),
        }
        inputs = {
            "sections": {
                "type": "list",
                "value": [_node_ref(section) for section in args["sections"]],
            }
        }
        if guides:
            inputs["guides"] = {
                "type": "list",
                "value": [_node_ref(guide) for guide in guides],
            }
        output = "surface" if spec["as_surface"] else "solid"
        return _feature_node(node_id, name, "loft_guided", output, spec, inputs)
    if command_name == "create_hole":
        return _hole_node(node_id, name, args)
    if command_name == "fillet_edges":
        edges = list(args.get("edges", []))
        spec = {"feature": "fillet", "solid": args["solid"], "edges": edges, "radius": args["radius"]}
        inputs = {
            "solid": _node_ref(args["solid"]),
            "edges": _topo_list(edges),
            "radius": _dim_ir(args["radius"]),
        }
        if (end_radius := args.get("end_radius")) is not None:
            spec["end_radius"] = end_radius
            inputs["end_radius"] = _dim_ir(end_radius)
        return _feature_node(node_id, name, "fillet", "solid", spec, inputs)
    if command_name == "chamfer_edges":
        edges = list(args.get("edges", []))
        spec: dict[str, Any] = {
            "feature": "chamfer",
            "solid": args["solid"],
            "edges": edges,
            "distance": args["distance"],
        }
        inputs = {
            "solid": _node_ref(args["solid"]),
            "edges": _topo_list(edges),
            "distance": _dim_ir(args["distance"]),
        }
        if "distance2" in args:
            spec["distance2"] = args["distance2"]
            inputs["distance2"] = _dim_ir(args["distance2"])
        if "angle" in args:
            spec["angle"] = args["angle"]
            inputs["angle"] = _dim_ir(args["angle"])
        return _feature_node(node_id, name, "chamfer", "solid", spec, inputs)
    if command_name == "shell_solid":
        faces = list(args.get("open_faces", []))
        spec = {
            "feature": "shell",
            "solid": args["solid"],
            "open_faces": faces,
            "thickness": args["thickness"],
            "inward": args.get("inward", True),
        }
        inputs = {
            "solid": _node_ref(args["solid"]),
            "open_faces": _topo_list(faces),
            "thickness": _dim_ir(args["thickness"]),
        }
        return _feature_node(node_id, name, "shell", "solid", spec, inputs)
    if command_name == "pattern_feature":
        source_node = nodes.get(args["solid"]) if nodes is not None else None
        output_type = source_node.output_type if source_node is not None else "solid"
        return _pattern_node(node_id, name, args, output_type=output_type)
    if command_name == "mirror_feature":
        spec = {
            "feature": "mirror",
            "solid": args["solid"],
            "plane": args["plane"],
            "keep_original": args.get("keep_original", True),
        }
        inputs = {"solid": _node_ref(args["solid"]), **_plane_ports(spec["plane"])}
        return _feature_node(node_id, name, "mirror", "solid", spec, inputs)
    if command_name == "boolean_solids":
        kind = {
            "union": "boolean_union",
            "subtract": "boolean_subtract",
            "intersect": "boolean_intersect",
        }[args["op"]]
        spec = {
            "feature": "boolean",
            "op": args["op"],
            "target": args["target"],
            "tools": list(args["tools"]),
        }
        inputs = {
            "target": _node_ref(args["target"]),
            "tools": {"type": "list", "value": [_node_ref(tool) for tool in args["tools"]]},
        }
        return _feature_node(node_id, name, kind, "solid", spec, inputs)
    if command_name == "insert_component":
        source = args["source"]
        spec = {
            "feature": "component_instance",
            "source": source,
            "translation_mm": args.get("translation_mm", _ORIGIN),
            "rotation_deg": args.get("rotation_deg", _ORIGIN),
            "grounded": args.get("grounded", False),
        }
        if args.get("placeholder_envelope"):
            spec["placeholder_envelope"] = True
        if args.get("placeholder_note") is not None:
            spec["placeholder_note"] = args["placeholder_note"]
        inputs = {}
        if source["kind"] == "local_node":
            inputs["geometry"] = _node_ref(source["node_id"])
        elif source["kind"] == "external_ref":
            inputs["external_ref"] = {"type": "external_ref", "value": source["ref_id"]}
        return _feature_node(node_id, name, "assembly_component", "component", spec, inputs)
    if command_name == "add_mate":
        spec = {
            "feature": "mate_constraint",
            "left": args["left"],
            "right": args["right"],
            "left_ref": args["left_ref"],
            "right_ref": args["right_ref"],
            "mate_kind": args["mate_kind"],
            "flip": args.get("flip", False),
        }
        inputs = {"left": _node_ref(args["left"]), "right": _node_ref(args["right"])}
        mate_kind = args["mate_kind"]
        if mate_kind["kind"] == "distance":
            inputs["distance"] = _dim_ir(mate_kind["value"])
        elif mate_kind["kind"] == "angle":
            inputs["angle"] = _dim_ir(mate_kind["value"])
        return _feature_node(node_id, name, "assembly_mate", "assembly", spec, inputs)
    if command_name == "draft_faces":
        spec = {
            "feature": "draft",
            "solid": args["solid"],
            "faces": list(args["faces"]),
            "pull_direction": args["pull_direction"],
            "neutral_plane": args["neutral_plane"],
            "angle": args["angle"],
        }
        inputs = {
            "solid": _node_ref(args["solid"]),
            "faces": _topo_list(args["faces"]),
            "pull_direction": _vec3_ir(args["pull_direction"]),
            "angle": _dim_ir(args["angle"]),
            **_plane_ports(spec["neutral_plane"]),
        }
        return _feature_node(node_id, name, "draft", "solid", spec, inputs)
    if command_name == "direct_face_edit":
        edit = args["edit"]
        spec = {
            "feature": "direct_face_edit",
            "solid": args["solid"],
            "face": args["face"],
            "edit": edit,
        }
        inputs = {
            "solid": _node_ref(args["solid"]),
            "face": {"type": "topo_ref_expr", "value": args["face"]},
        }
        if edit["op"] == "offset":
            offset = _dim_ir(edit["distance"])
            if offset is not None:
                inputs["offset"] = offset
        return _feature_node(node_id, name, "direct_face_edit", "solid", spec, inputs)
    if command_name == "tag_topology":
        targets = list(args.get("targets", []))
        spec = {
            "feature": "tag_topology",
            "solid": args["solid"],
            "tag": args["tag"],
            "targets": targets,
        }
        inputs = {
            "solid": _node_ref(args["solid"]),
            "faces": _topo_list(targets),
        }
        return _feature_node(node_id, name, "tag_faces", "solid", spec, inputs)
    if command_name == "add_design_assertion":
        spec = {
            "feature": "design_assertion",
            "assertion_id": args["assertion_id"],
            "kind": args["kind"],
        }
        if "target" in args:
            spec = {
                "feature": "design_assertion",
                "target": args["target"],
                "assertion_id": args["assertion_id"],
                "kind": args["kind"],
            }
        inputs = {}
        if "target" in args:
            inputs["target"] = _node_ref(args["target"])
        kind = args["kind"]
        if kind["rule"] == "min_wall_thickness":
            port = _dim_ir(kind["min"])
            if port is not None:
                inputs["min_wall_thickness"] = port
        elif kind["rule"] == "boolean_condition":
            inputs["condition"] = _node_ref(kind["condition"])
        return _feature_node(node_id, name, "assert_gate", "bool", spec, inputs)
    if command_name == "create_sheet_metal_base_flange":
        spec = {
            "feature": "sheet_metal_base_flange",
            "sketch": args["sketch"],
            "thickness": args["thickness"],
            "default_bend_radius": args["default_bend_radius"],
            "relief": args.get("relief", {"kind": "rectangular"}),
        }
        if args.get("k_factor") is not None:
            spec["k_factor"] = args["k_factor"]
        inputs = {"sketch": _node_ref(args["sketch"])}
        if (t_ir := _dim_ir(args["thickness"])) is not None:
            inputs["thickness"] = t_ir
        if (r_ir := _dim_ir(args["default_bend_radius"])) is not None:
            inputs["default_bend_radius"] = r_ir
        return _feature_node(node_id, name, "sheet_metal_base_flange", "solid", spec, inputs)
    if command_name == "add_sheet_metal_flange":
        spec = {
            "feature": "sheet_metal_edge_flange",
            "solid": args["solid"],
            "bend_line_start_mm": args["bend_line_start_mm"],
            "bend_line_end_mm": args["bend_line_end_mm"],
            "sheet_normal": args["sheet_normal"],
            "outward_dir": args["outward_dir"],
            "bend_side": args.get("bend_side", "up"),
            "bend_position": args.get("bend_position", "bend_outside"),
            "angle": args["angle"],
            "flange_length": args["flange_length"],
        }
        for opt_key in ("edge_ref", "inner_radius", "k_factor", "start_offset", "end_offset", "relief"):
            if args.get(opt_key) is not None:
                spec[opt_key] = args[opt_key]
        if args.get("holes"):
            spec["holes"] = list(args["holes"])
        if args.get("profile_2d") is not None:
            spec["profile_2d"] = [list(pt) for pt in args["profile_2d"]]
        inputs = {
            "solid": _node_ref(args["solid"]),
            "bend_line_start": _vec3_ir(args["bend_line_start_mm"]),
            "bend_line_end": _vec3_ir(args["bend_line_end_mm"]),
            "sheet_normal": _vec3_ir(args["sheet_normal"]),
            "outward_dir": _vec3_ir(args["outward_dir"]),
        }
        for dim_key in ("angle", "flange_length", "inner_radius", "start_offset", "end_offset"):
            if args.get(dim_key) is not None and (dim_val := _dim_ir(args[dim_key])) is not None:
                inputs[dim_key] = dim_val
        if args.get("edge_ref") is not None:
            inputs["edge_ref"] = {"type": "topo_ref_expr", "value": args["edge_ref"]}
        return _feature_node(node_id, name, "sheet_metal_edge_flange", "solid", spec, inputs)
    if command_name == "add_sheet_metal_curl":
        spec = {
            "feature": "sheet_metal_curl",
            "solid": args["solid"],
            "edge_start_mm": args["edge_start_mm"],
            "edge_end_mm": args["edge_end_mm"],
            "sheet_normal": args["sheet_normal"],
            "outward_dir": args["outward_dir"],
            "bend_side": args.get("bend_side", "up"),
            "inner_radius": args["inner_radius"],
            "sweep_angle": args["sweep_angle"],
            "symmetric_u_crimp": bool(args.get("symmetric_u_crimp", False)),
        }
        for opt_key in ("lead_in", "k_factor", "relief"):
            if args.get(opt_key) is not None:
                spec[opt_key] = args[opt_key]
        inputs = {
            "solid": _node_ref(args["solid"]),
            "edge_start": _vec3_ir(args["edge_start_mm"]),
            "edge_end": _vec3_ir(args["edge_end_mm"]),
            "sheet_normal": _vec3_ir(args["sheet_normal"]),
            "outward_dir": _vec3_ir(args["outward_dir"]),
        }
        for dim_key in ("inner_radius", "sweep_angle", "lead_in"):
            if args.get(dim_key) is not None and (dim_val := _dim_ir(args[dim_key])) is not None:
                inputs[dim_key] = dim_val
        return _feature_node(node_id, name, "sheet_metal_curl", "solid", spec, inputs)
    raise ValueError(f"unknown semantic command {command_name!r}")


def _hole_node(node_id: str, name: str, args: Mapping[str, Any]) -> _LiveNode:
    definition = args["definition"]
    common = {
        "solid": args["solid"],
        "origin_mm": args.get("origin_mm", _ORIGIN),
        "axis": args.get("axis", _NEG_Z_AXIS),
    }
    if "target_face" in args:
        common = {"solid": args["solid"], "target_face": args["target_face"], **{k: common[k] for k in ("origin_mm", "axis")}}
    if definition["hole"] == "generic":
        spec = {"feature": "hole", **common, "diameter": definition["diameter"], "depth": definition["depth"], "profile": definition["profile"]}
        inputs: dict[str, Any] = {
            "solid": _node_ref(args["solid"]),
            "origin": _vec3_ir(common["origin_mm"]),
            "axis": _vec3_ir(common["axis"]),
            "diameter": _dim_ir(definition["diameter"]),
        }
        depth = definition["depth"]
        if depth["kind"] == "blind":
            inputs["depth"] = _dim_ir(depth["depth"])
        profile = definition["profile"]
        if profile["kind"] == "counterbore":
            inputs["bore_diameter"] = _dim_ir(profile["bore_diameter"])
            inputs["bore_depth"] = _dim_ir(profile["bore_depth"])
        elif profile["kind"] == "countersink":
            inputs["sink_diameter"] = _dim_ir(profile["sink_diameter"])
            inputs["sink_angle"] = _dim_ir(profile["sink_angle"])
        return _feature_node(node_id, name, "hole", "solid", spec, inputs)
    spec = {
        "feature": "std_fastener_hole",
        **common,
        "standard": definition["standard"],
        "designation": definition["designation"],
    }
    if "clearance_class" in definition:
        spec["clearance_class"] = definition["clearance_class"]
    spec["depth"] = definition["depth"]
    if "thread_depth" in definition:
        spec["thread_depth"] = definition["thread_depth"]
    inputs = {
        "solid": _node_ref(args["solid"]),
        "origin": _vec3_ir(common["origin_mm"]),
        "axis": _vec3_ir(common["axis"]),
    }
    if definition["depth"]["kind"] == "blind":
        inputs["depth"] = _dim_ir(definition["depth"]["depth"])
    if "thread_depth" in definition:
        inputs["thread_depth"] = _dim_ir(definition["thread_depth"])
    return _feature_node(node_id, name, "std_lib_call", "solid", spec, inputs)


def _pattern_node(
    node_id: str,
    name: str,
    args: Mapping[str, Any],
    *,
    output_type: str = "solid",
) -> _LiveNode:
    definition = args["definition"]
    if definition["pattern"] == "linear":
        spec: dict[str, Any] = {
            "feature": "linear_pattern",
            "solid": args["solid"],
            "direction": definition["direction"],
            "count": definition["count"],
            "spacing": definition["spacing"],
        }
        inputs: dict[str, Any] = {
            "solid": _node_ref(args["solid"]),
            "direction": _vec3_ir(definition["direction"]),
            "count": _int_ir(definition["count"]),
            "spacing": _dim_ir(definition["spacing"]),
        }
        if "second_direction" in definition:
            second = definition["second_direction"]
            spec["second_direction"] = second
            inputs["second_direction"] = _vec3_ir(second["direction"])
            inputs["second_count"] = _int_ir(second["count"])
            inputs["second_spacing"] = _dim_ir(second["spacing"])
        if definition.get("frame") is not None:
            spec["frame"] = definition["frame"]
            inputs["frame"] = _node_ref(definition["frame"])
        _drop_none_ports(inputs)
        return _feature_node(node_id, name, "pattern_linear", output_type, spec, inputs)
    spec = {
        "feature": "polar_pattern",
        "solid": args["solid"],
        "axis_origin_mm": definition.get("axis_origin_mm", _ORIGIN),
        "axis_direction": definition.get("axis_direction", _Z_AXIS),
        "count": definition["count"],
        "total_angle": definition["total_angle"],
    }
    inputs = {
        "solid": _node_ref(args["solid"]),
        "axis_origin": _vec3_ir(spec["axis_origin_mm"]),
        "axis": _vec3_ir(spec["axis_direction"]),
        "count": _int_ir(definition["count"]),
        "angle": _dim_ir(definition["total_angle"]),
    }
    for field in ("radius", "start_angle"):
        if (value := definition.get(field)) is not None:
            spec[field] = value
            inputs[field] = _dim_ir(value)
    if definition.get("frame") is not None:
        spec["frame"] = definition["frame"]
        inputs["frame"] = _node_ref(definition["frame"])
    if definition.get("axis_point") is not None:
        spec["axis_point"] = definition["axis_point"]
        inputs["axis_point"] = _node_ref(definition["axis_point"])
    _drop_none_ports(inputs)
    return _feature_node(node_id, name, "pattern_polar", output_type, spec, inputs)


def _feature_node(
    node_id: str,
    name: str,
    kind: str,
    output_type: str,
    spec: dict[str, Any],
    inputs: dict[str, Any],
) -> _LiveNode:
    stored = {key: value for key, value in inputs.items() if value is not None}
    stored["feature_spec"] = {"type": "string", "value": _compact_json(spec)}
    return _LiveNode(
        id=node_id,
        name=name,
        kind=kind,
        output_type=output_type,
        inputs=stored,
        refs=_collect_refs(stored),
    )


def _contract_payload_json(contract: Mapping[str, Any]) -> str:
    return _compact_json(dict(contract))


def _contract_live_node(contract: Mapping[str, Any]) -> _LiveNode:
    payload = _node_dict_from_contract(contract)
    return _LiveNode(
        id=payload["id"],
        name=payload["name"],
        kind="assert_gate",
        output_type="bool",
        inputs=payload["inputs"],
        metadata=payload["metadata"],
        state=payload["state"],
        refs=set(),
        outline=False,
    )


def _contract_node(contract: Mapping[str, Any]) -> dict[str, Any]:
    return _node_dict_from_contract(contract)


def _node_dict_from_contract(contract: Mapping[str, Any]) -> dict[str, Any]:
    expression = _contract_payload_json(contract)
    spec = {
        "feature": "design_assertion",
        "assertion_id": "design_contract",
        "kind": {
            "rule": "custom",
            "expression": expression,
            "params": {"role": "design_contract"},
        },
    }
    return {
        "id": CONTRACT_NODE_ID,
        "name": contract["part_name"],
        "kind": {"kind": "assert_gate"},
        "inputs": {"feature_spec": {"type": "string", "value": _compact_json(spec)}},
        "output_type": "bool",
        "state": {"status": "valid"},
        "kernel_op_version": None,
        "metadata": {"contract_json": expression, "role": "design_contract"},
    }


_EDITABLE_FEATURE_INPUTS = {
    "primitive_box": ("width", "depth", "height", "origin_mm"),
    "hole": ("diameter", "origin_mm", "axis"),
    "primitive_cylinder": ("radius", "height", "origin_mm", "axis"),
    "extrude": ("distance",),
    "sheet_metal_base_flange": ("thickness", "default_bend_radius"),
    "sheet_metal_edge_flange": ("angle", "flange_length", "inner_radius", "start_offset", "end_offset"),
    "sheet_metal_curl": ("inner_radius", "sweep_angle", "lead_in"),
}


def _apply_feature_input_update(node: _LiveNode, args: Mapping[str, Any]) -> None:
    spec_input = node.inputs.get("feature_spec")
    spec = json.loads(spec_input["value"]) if spec_input is not None else {}
    feature = spec.get("feature")
    fields = _EDITABLE_FEATURE_INPUTS.get(feature)
    if fields is None:
        raise ValueError(f"node {node.id!r} has no editable literal input")
    field = _text(args["input"], "input").strip()
    if field not in fields:
        raise ValueError(f"{feature} {field!r} is not editable; use {', '.join(fields)}")
    port = "origin" if field == "origin_mm" else field
    if field in {"origin_mm", "axis"}:
        vector = _require_vector_arg(field, args)
        if field == "axis":
            vector = _direction(vector, field)
        spec[field] = vector
        port_value = _vec3_ir(vector)
    else:
        dimension = _replacement_dimension(field, spec.get(field), args)
        spec[field] = dimension
        port_value = _dim_ir(dimension)
    node.inputs = {
        **node.inputs,
        port: port_value,
        "feature_spec": {"type": "string", "value": _compact_json(spec)},
    }


def _replacement_dimension(field: str, current: Any, args: Mapping[str, Any]) -> dict[str, Any]:
    if isinstance(current, Mapping):
        if current.get("source") == "param":
            raise ValueError(
                f"{field!r} is bound to parameter {current.get('param_id')!r}; use upsert_parameter instead"
            )
        if current.get("source") == "node_output":
            raise ValueError(
                f"{field!r} is bound to node {current.get('node_id')!r}; refusing to replace with literal"
            )
    if args.get("vector_mm") is not None:
        raise ValueError(f"{field!r} takes length_mm, not vector_mm")
    raw_value = args.get("length_mm")
    if raw_value is None:
        raise ValueError(f"{field!r} requires length_mm")
    allow_zero = field in {"start_offset", "end_offset", "lead_in"}
    validate = _non_negative_num if allow_zero else _positive_num
    value = validate(raw_value, f"{field!r} length_mm")
    if field == "angle" and value >= 180.0:
        raise ValueError("sheet_metal_edge_flange angle must be strictly below 180 deg")
    if field == "sweep_angle" and value > 330.0:
        raise ValueError("sheet_metal_curl sweep_angle must be at most 330 deg")
    quantity = deg(value) if field in {"angle", "sweep_angle"} else mm(value)
    return {"source": "literal", **quantity.to_json()}


def _require_vector_arg(field: str, args: Mapping[str, Any]) -> list[float]:
    if args.get("length_mm") is not None:
        raise ValueError(f"{field!r} takes vector_mm, not length_mm")
    vec = args.get("vector_mm")
    if vec is None:
        raise ValueError(f"{field!r} requires vector_mm")
    return _vec3(vec)


def _node_dict(node: _LiveNode) -> dict[str, Any]:
    return {
        "id": node.id,
        "name": node.name,
        "kind": {"kind": node.kind},
        "inputs": copy.deepcopy(node.inputs),
        "output_type": node.output_type,
        "state": dict(node.state),
        "kernel_op_version": None,
        "metadata": dict(node.metadata),
    }


def _pending_parameter(command: Mapping[str, Any]) -> dict[str, Any] | None:
    args = command["args"]
    ir_value = args["value"]
    ir_type = args["ir_type"]
    raw: Any
    if ir_value["type"] == "quantity":
        quantity = ir_value["value"]
        raw = Quantity(quantity["dimension"], quantity["value"], quantity.get("unit"))
    elif ir_value["type"] == "int":
        raw = ir_value["value"]
    elif ir_value["type"] == "bool":
        raw = ir_value["value"]
    elif ir_value["type"] == "string":
        raw = ir_value["value"]
    elif ir_value["type"] == "vec3" and ir_type in {"vec3_length", "vec3_dir"}:
        raw = _vec3_ir(_vec3(ir_value["value"]))
    else:
        return None
    return {
        "name": args["name"],
        "ir_type": ir_type,
        "raw_value": raw,
        "formula": args.get("formula"),
    }


def _dim_ir(value: Mapping[str, Any]) -> dict[str, Any] | None:
    source = value["source"]
    if source == "param":
        return None
    if source == "literal":
        quantity = {"dimension": value["dimension"], "value": value["value"]}
        if "unit" in value:
            quantity["unit"] = value["unit"]
        return {"type": "quantity", "value": quantity}
    if source == "node_output":
        return {
            "type": "node_ref",
            "value": {"node_id": value["node_id"], "port": value.get("port", "out")},
        }
    raise ValueError(f"unknown dimension source {source!r}")


def _int_ir(value: Mapping[str, Any]) -> dict[str, Any] | None:
    source = value["source"]
    if source == "param":
        return None
    if source == "literal":
        return {"type": "int", "value": value["value"]}
    if source == "node_output":
        return {
            "type": "node_ref",
            "value": {"node_id": value["node_id"], "port": value.get("port", "out")},
        }
    raise ValueError(f"unknown integer source {source!r}")


def _drop_none_ports(inputs: dict[str, Any]) -> None:
    for key in [key for key, value in inputs.items() if value is None]:
        del inputs[key]


def _node_ref(node_id: str) -> dict[str, Any]:
    return {"type": "node_ref", "value": {"node_id": node_id, "port": "out"}}


def _vec3_ir(values: Sequence[float]) -> dict[str, Any]:
    return {"type": "vec3", "value": list(values)}


def _selectors(values: Sequence[str] | None, kind: str) -> list[str]:
    """Topology selectors are plain strings on the command wire."""
    if values is None:
        return []
    if isinstance(values, str):
        raise TypeError(f"{kind} selectors must be a sequence of strings")
    selectors: list[str] = []
    for item in values:
        if not isinstance(item, str) or not item.strip():
            raise ValueError(f"{kind} selector must be a non-empty string")
        selectors.append(item)
    return selectors


def _topo_list(values: Sequence[str]) -> dict[str, Any]:
    return {"type": "list", "value": [{"type": "topo_ref_expr", "value": item} for item in values]}


def _collect_refs(value: Any) -> set[str]:
    found: set[str] = set()
    if isinstance(value, Mapping):
        if value.get("type") == "node_ref":
            nested = value.get("value")
            if isinstance(nested, Mapping) and isinstance(nested.get("node_id"), str):
                found.add(nested["node_id"])
        else:
            for child in value.values():
                found.update(_collect_refs(child))
    elif isinstance(value, list):
        for child in value:
            found.update(_collect_refs(child))
    return found


def _parameter_binding(value: Any) -> tuple[str, dict[str, Any], Any]:
    if isinstance(value, Quantity):
        return value.dimension, ir_quantity(value), value
    if isinstance(value, bool):
        return "bool", {"type": "bool", "value": value}, value
    if isinstance(value, int):
        return "int", {"type": "int", "value": value}, value
    if isinstance(value, str):
        return "string", {"type": "string", "value": value}, value
    raise TypeError(
        "parameter value must be a Quantity, int, bool, or str. "
        "Lengths and angles need a unit, for example mm(40) or deg(90)."
    )


def _coerce_quantity(value: Any, dimension: str) -> Quantity:
    if isinstance(value, Quantity):
        if value.dimension != dimension:
            raise TypeError(f"expected a {dimension} quantity, got {value.dimension}")
        return value
    if isinstance(value, bool) or not isinstance(value, Real):
        raise TypeError(
            f"expected a {dimension} Quantity, a number, or a parameter name"
        )
    if dimension == "length":
        return mm(float(value))
    if dimension == "angle":
        return deg(float(value))
    raise TypeError(f"a bare number cannot supply a {dimension}; pass a Quantity")


def _literal_dim(value: Mapping[str, Any], dimension: str) -> dict[str, Any]:
    if value.get("dimension") != dimension:
        raise TypeError(f"expected a {dimension} quantity, got {value.get('dimension')!r}")
    payload: dict[str, Any] = {
        "source": "literal",
        "dimension": dimension,
        "value": _num(value.get("value"), dimension),
    }
    if dimension != "density":
        unit = value.get("unit")
        if not isinstance(unit, str):
            raise ValueError("literal dimension is missing a unit")
        payload["unit"] = unit
    return payload


def _formula_dependencies(formula: str, parameter_name: str) -> list[str]:
    dependencies: list[str] = []
    for match in _IDENT.finditer(formula):
        token = match.group(0)
        if token in _FORMULA_WORDS:
            continue
        if token == parameter_name:
            raise ValueError(f"parameter {parameter_name!r} formula refers to itself")
        if token not in dependencies:
            dependencies.append(token)
    return dependencies


def _parameter_name(name: str) -> str:
    if not isinstance(name, str) or _PARAM_NAME.fullmatch(name) is None:
        raise ValueError(
            "parameter id must start with a letter or underscore and use only letters, digits, and underscores"
        )
    return name


def _feature_name(name: str) -> str:
    if not isinstance(name, str) or not name.strip():
        raise ValueError("name cannot be empty")
    return name


def _explicit_id(node_id: str, nodes: Mapping[str, _LiveNode]) -> str:
    if not isinstance(node_id, str) or not node_id.strip():
        raise ValueError("node id cannot be empty")
    if node_id == CONTRACT_NODE_ID:
        raise ValueError(f"node id {CONTRACT_NODE_ID!r} is reserved for the design contract")
    if node_id in nodes:
        raise ValueError(f"node id {node_id!r} already exists")
    return node_id


def _handle(handle: str) -> str:
    if not isinstance(handle, str) or not any(not char.isspace() for char in handle):
        raise ValueError("blob handle must contain a non-space character")
    return handle


def _text(value: Any, label: str) -> str:
    if not isinstance(value, str):
        raise TypeError(f"{label} must be a string")
    return value


def _optional_text(value: str | None, label: str) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{label} cannot be empty")
    return value


def _entity_id(entity_id: str) -> str:
    if not isinstance(entity_id, str) or not entity_id.strip():
        raise ValueError("sketch entity id cannot be empty")
    return entity_id


def _flag(value: bool, label: str) -> None:
    if not isinstance(value, bool):
        raise TypeError(f"{label} must be a bool")


def _body_op(operation: str) -> str:
    try:
        return _BODY_OPS[operation]
    except KeyError as exc:
        raise ValueError("operation must be new_body, join, cut, or intersect") from exc


def _boolean_op(operation: str) -> str:
    try:
        return _BOOLEAN_OPS[operation]
    except KeyError as exc:
        raise ValueError("boolean op must be union, subtract, or intersect") from exc


def _num(value: Any, label: str) -> float:
    if isinstance(value, bool) or not isinstance(value, Real):
        raise TypeError(f"{label} must be a real number")
    number = float(value)
    if not math.isfinite(number):
        raise ValueError(f"{label} must be finite")
    return 0.0 if number == 0.0 else number


def _vec2(value: Sequence[float]) -> list[float]:
    if isinstance(value, (str, bytes)) or not isinstance(value, Sequence) or len(value) != 2:
        raise ValueError("expected 2 numbers")
    return [_num(value[0], "x"), _num(value[1], "y")]


def _vec3(value: Sequence[float]) -> list[float]:
    if isinstance(value, (str, bytes)) or not isinstance(value, Sequence) or len(value) != 3:
        raise ValueError("expected 3 numbers")
    return [_num(item, "component") for item in value]


def _direction(value: Sequence[float], label: str) -> list[float]:
    vector = _vec3(value)
    if vector == [0.0, 0.0, 0.0]:
        raise ValueError(f"{label} cannot be the zero vector")
    return vector


def _plane(plane: str | Mapping[str, Any]) -> dict[str, Any]:
    if isinstance(plane, str):
        if plane not in _PLANES:
            raise ValueError("plane must be xy, xz, yz, or a plane object")
        return {"kind": "datum", "plane": plane}
    if isinstance(plane, Mapping):
        kind = plane.get("kind")
        if kind == "frame_ref":
            return frame_plane(plane.get("frame"), plane.get("offset"))
        if kind == "plane_ref":
            return plane_ref(plane.get("plane"), plane.get("offset"))
        if kind in {"datum", "face_ref", "custom"}:
            return copy.deepcopy(dict(plane))
    raise TypeError("plane must be xy, xz, yz, or a plane object")


def _plane_ports(plane: Mapping[str, Any]) -> dict[str, Any]:
    if plane["kind"] == "frame_ref":
        return {"plane_frame": _node_ref(plane["frame"])}
    if plane["kind"] == "plane_ref":
        return {"plane_ref": _node_ref(plane["plane"])}
    return {}


def _spatial_pose(spec: Mapping[str, Any]) -> dict[str, list[float]]:
    return {
        key: _vec3(spec.get(key, (0, 0, 0))) for key in ("translation_mm", "rotation_deg")
    }


def _checked_spatial_spec(source: Mapping[str, Any], spec: dict[str, Any]) -> dict[str, Any]:
    extra = source.keys() - spec.keys()
    if extra:
        fields = ", ".join(sorted(map(str, extra)))
        raise ValueError(f"unexpected fields for mode {spec['mode']!r}: {fields}")
    return {key: value for key, value in spec.items() if value is not None}


def _point3_input(value: Any) -> dict[str, Any]:
    if not isinstance(value, Mapping):
        raise TypeError("point3 input must be a mapping")
    source = value.get("source")
    if source == "literal":
        extra = value.keys() - {"source", "position_mm"}
        if extra:
            fields = ", ".join(sorted(map(str, extra)))
            raise ValueError(f"unexpected fields for point3 source 'literal': {fields}")
        return {"source": "literal", "position_mm": _vec3(value.get("position_mm"))}
    if source == "datum_point":
        extra = value.keys() - {"source", "node_id"}
        if extra:
            fields = ", ".join(sorted(map(str, extra)))
            raise ValueError(f"unexpected fields for point3 source 'datum_point': {fields}")
        node_id = value.get("node_id")
        if not isinstance(node_id, str) or not node_id.strip():
            raise ValueError("datum_point node_id cannot be empty")
        return {"source": "datum_point", "node_id": node_id}
    raise ValueError(f"unknown point3 source {source!r}")


def _point_refs_ir(points: Sequence[Mapping[str, Any]]) -> dict[str, Any] | None:
    refs = [
        _node_ref(point["node_id"])
        for point in points
        if point.get("source") == "datum_point"
    ]
    if not refs:
        return None
    return {"type": "list", "value": refs}


def _curve_sample_count(value: Any, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise TypeError(f"{field} must be an integer")
    if not 1 <= value <= 2**32 - 1:
        raise ValueError(f"{field} must be between 1 and 2**32 - 1")
    return value


def _checked_curve_spec(source: Mapping[str, Any], spec: dict[str, Any]) -> dict[str, Any]:
    extra = source.keys() - spec.keys()
    if extra:
        fields = ", ".join(sorted(map(str, extra)))
        raise ValueError(f"unexpected fields for curve_3d kind {spec['kind']!r}: {fields}")
    return {key: value for key, value in spec.items() if value is not None}


def _datum_plane_definition(definition: Any) -> dict[str, Any]:
    if not isinstance(definition, Mapping):
        raise TypeError("datum plane definition must be a mapping")
    mode = definition.get("mode")
    spec: dict[str, Any] = {"mode": mode}
    if mode == "from_frame":
        frame = definition.get("frame")
        if not isinstance(frame, str) or not frame.strip():
            raise ValueError("datum plane from_frame requires a non-empty frame id")
        plane = definition.get("plane", "xy")
        if not isinstance(plane, str) or plane not in _PLANES:
            raise ValueError("datum plane must be xy, xz, or yz")
        offset = definition.get("offset")
        spec.update(
            frame=frame,
            plane=plane,
            offset=_sketch_dim(offset, "length") if offset is not None else None,
        )
    elif mode == "offset_datum":
        plane = definition.get("plane")
        if not isinstance(plane, str) or plane not in _PLANES:
            raise ValueError("datum plane must be xy, xz, or yz")
        if "offset" not in definition or definition["offset"] is None:
            raise ValueError("datum plane offset_datum requires offset")
        spec.update(
            plane=plane,
            offset=_sketch_dim(definition["offset"], "length"),
        )
    elif mode == "through_three_points":
        spec.update(
            origin=_point3_input(definition.get("origin")),
            x_point=_point3_input(definition.get("x_point")),
            xy_point=_point3_input(definition.get("xy_point")),
        )
    elif mode == "normal_to_curve":
        curve = definition.get("curve")
        if not isinstance(curve, str) or not curve.strip():
            raise ValueError("datum plane normal_to_curve requires a non-empty curve id")
        parameter = _num(definition.get("parameter", 0.0), "parameter")
        if not 0.0 <= parameter <= 1.0:
            raise ValueError("datum plane normal_to_curve parameter must be in 0.0..=1.0")
        up_hint = definition.get("up_hint")
        spec.update(
            curve=curve,
            parameter=parameter,
            up_hint=_direction(up_hint, "up_hint") if up_hint is not None else None,
        )
    else:
        raise ValueError(f"unknown datum plane mode {mode!r}")
    return _checked_spatial_spec(definition, spec)


def _datum_frame_definition(definition: Any) -> dict[str, Any]:
    if not isinstance(definition, Mapping):
        raise TypeError("definition must be a mapping or CoordFrame3D")
    mode = definition.get("mode")
    spec: dict[str, Any] = {"mode": mode}
    if mode == "origin_normal_x":
        origin = _vec3(definition.get("origin_mm"))
        normal = _vec3(definition.get("normal"))
        x_axis = definition.get("x_axis")
        if x_axis is None:
            CoordFrame3D.from_origin_normal(origin, normal)
        else:
            x_axis = _vec3(x_axis)
            CoordFrame3D.from_origin_z_x(origin, normal, x_axis)
        spec.update(origin_mm=origin, normal=normal, x_axis=x_axis)
    elif mode == "origin_xy":
        origin = _vec3(definition.get("origin_mm"))
        x_axis = _vec3(definition.get("x_axis"))
        y_hint = _vec3(definition.get("y_hint"))
        CoordFrame3D.from_origin_x_y(origin, x_axis, y_hint)
        spec.update(origin_mm=origin, x_axis=x_axis, y_hint=y_hint)
    elif mode == "three_points":
        origin = _vec3(definition.get("origin_mm"))
        x_point = _vec3(definition.get("x_point_mm"))
        xy_point = _vec3(definition.get("xy_point_mm"))
        CoordFrame3D.from_three_points(origin, x_point, xy_point)
        spec.update(origin_mm=origin, x_point_mm=x_point, xy_point_mm=xy_point)
    elif mode == "three_point_refs":
        spec.update(
            origin=_point3_input(definition.get("origin")),
            x_point=_point3_input(definition.get("x_point")),
            xy_point=_point3_input(definition.get("xy_point")),
        )
    elif mode == "on_curve":
        curve = definition.get("curve")
        if not isinstance(curve, str) or not curve.strip():
            raise ValueError("datum frame on_curve requires a non-empty curve id")
        parameter = _num(definition.get("parameter", 0.0), "parameter")
        if not 0.0 <= parameter <= 1.0:
            raise ValueError("datum frame on_curve parameter must be in 0.0..=1.0")
        up_hint = definition.get("up_hint")
        spec.update(
            curve=curve,
            parameter=parameter,
            up_hint=_direction(up_hint, "up_hint") if up_hint is not None else None,
        )
    elif mode == "pose":
        spec.update(_spatial_pose(definition))
    elif mode == "from_matrix":
        matrix = Mat4.from_rows(definition.get("matrix", ()))
        if not matrix.is_rigid(tol=1e-5):
            raise ValueError("datum frame matrix must be rigid")
        spec["matrix"] = matrix.to_rows()
    else:
        raise ValueError(f"unknown datum frame mode {mode!r}")
    return _checked_spatial_spec(definition, spec)


def _normalize_sheet_metal_relief(relief: Any) -> dict[str, Any]:
    if not isinstance(relief, Mapping):
        raise TypeError("relief must be an object")
    if relief.keys() - {"kind", "width_mm", "depth_mm"}:
        raise ValueError("relief accepts only kind, width_mm, and depth_mm")
    kind = relief.get("kind", "rectangular")
    if kind not in ("none", "rectangular", "obround"):
        raise ValueError("relief kind must be none, rectangular, or obround")
    result: dict[str, Any] = {"kind": kind}
    for field in ("width_mm", "depth_mm"):
        if (value := relief.get(field)) is not None:
            result[field] = _positive_num(value, f"relief.{field}")
    return result


def _normalize_flange_hole(hole: Any) -> dict[str, Any]:
    if not isinstance(hole, Mapping):
        raise TypeError("flange hole must be an object")
    required = {"u_along_edge_mm", "v_from_bend_mm", "diameter_mm"}
    if missing := required - hole.keys():
        raise ValueError(f"flange hole is missing {', '.join(sorted(missing))}")
    if hole.keys() - required - {"slot_length_mm", "slot_axis_along_edge"}:
        raise ValueError("unknown flange hole field")
    along_edge = hole.get("slot_axis_along_edge", False)
    _flag(along_edge, "slot_axis_along_edge")
    result = {
        "u_along_edge_mm": _num(hole["u_along_edge_mm"], "u_along_edge_mm"),
        "v_from_bend_mm": _num(hole["v_from_bend_mm"], "v_from_bend_mm"),
        "diameter_mm": _positive_num(hole["diameter_mm"], "diameter_mm"),
        "slot_axis_along_edge": along_edge,
    }
    if (value := hole.get("slot_length_mm")) is not None:
        result["slot_length_mm"] = _positive_num(value, "slot_length_mm")
    return result


def _sketch_segment_count(value: Any, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise TypeError(f"{field} must be an integer")
    if not 0 <= value <= 2**32 - 1:
        raise ValueError(f"{field} must fit in an unsigned 32-bit integer")
    return value


def _normalize_entities(entities: Sequence[Mapping[str, Any]] | None) -> list[dict[str, Any]]:
    if not entities:
        return []
    normalized: list[dict[str, Any]] = []
    seen: set[str] = set()
    for entity in entities:
        if not isinstance(entity, Mapping) or not isinstance(entity.get("kind"), str):
            raise TypeError("sketch entity must be an object with kind")
        kind = entity["kind"]
        entity_id = _entity_id(str(entity.get("id", "")))
        if entity_id in seen:
            raise ValueError(f"duplicate sketch entity {entity_id!r}")
        seen.add(entity_id)
        if kind == "point":
            item = {
                "kind": "point",
                "id": entity_id,
                "position_mm": _vec2(entity["position_mm"]),
                "fixed": bool(entity.get("fixed", False)),
                "construction": bool(entity.get("construction", False)),
            }
        elif kind == "line":
            item = line_entity(
                entity_id,
                entity["start_mm"],
                entity["end_mm"],
                construction=bool(entity.get("construction", False)),
            )
        elif kind == "arc":
            _flag(bool(entity.get("ccw", False)) or entity.get("ccw", False) is False, "ccw")
            item = {
                "kind": "arc",
                "id": entity_id,
                "center_mm": _vec2(entity["center_mm"]),
                "start_mm": _vec2(entity["start_mm"]),
                "end_mm": _vec2(entity["end_mm"]),
                "ccw": bool(entity.get("ccw", False)),
                "construction": bool(entity.get("construction", False)),
            }
        elif kind == "circle":
            item = circle_entity(
                entity_id,
                entity["center_mm"],
                entity["radius_mm"],
                construction=bool(entity.get("construction", False)),
            )
        elif kind == "rectangle":
            item = rectangle_entity(
                entity_id,
                entity["origin_mm"],
                entity["width_mm"],
                entity["height_mm"],
                centered=bool(entity.get("centered", False)),
                construction=bool(entity.get("construction", False)),
            )
        elif kind == "spline_blob":
            item = spline_blob_entity(
                entity_id,
                str(entity["blob"]),
                closed=bool(entity.get("closed", False)),
                construction=bool(entity.get("construction", False)),
            )
        elif kind == "ellipse":
            item = ellipse_entity(
                entity_id, entity["center_mm"], entity["rx_mm"], entity["ry_mm"],
                rotation_deg=entity.get("rotation_deg", 0.0),
                start_angle_deg=entity.get("start_angle_deg"), end_angle_deg=entity.get("end_angle_deg"),
                segments=entity.get("segments"), construction=entity.get("construction", False),
            )
            if "rotation_deg" not in entity:
                item.pop("rotation_deg")
        elif kind == "parametric_curve":
            construction = entity.get("construction", False)
            _flag(construction, "construction")
            item = {
                "kind": kind, "id": entity_id, **_parametric_curve_fields(entity, spatial=False),
                "construction": construction,
            }
        elif kind == "spline":
            construction = entity.get("construction", False)
            closed = entity.get("closed", False)
            _flag(construction, "construction")
            _flag(closed, "closed")
            points = entity["control_points_mm"]
            if isinstance(points, (str, bytes)) or not isinstance(points, Sequence):
                raise TypeError("control_points_mm must be a list of 2D points")
            minimum = 3 if closed else 2
            if len(points) < minimum:
                raise ValueError(f"spline requires at least {minimum} control points")
            item = {
                "kind": kind, "id": entity_id, "construction": construction,
                "control_points_mm": [_vec2(point) for point in points], "closed": closed,
            }
            if (segments := entity.get("segments_per_span")) is not None:
                item["segments_per_span"] = _sketch_segment_count(segments, "segments_per_span")
        else:
            raise ValueError(f"unknown sketch entity kind {kind!r}")
        normalized.append(item)
    return normalized


def _normalize_profiles(
    profiles: Sequence[Mapping[str, Any]] | None,
    entities: Sequence[Mapping[str, Any]],
) -> list[dict[str, Any]]:
    if not profiles:
        return []
    known = {str(entity["id"]) for entity in entities}
    normalized: list[dict[str, Any]] = []
    seen: set[str] = set()
    for profile in profiles:
        if not isinstance(profile, Mapping):
            raise TypeError("sketch profile must be an object")
        item = profile_loop(
            str(profile.get("id", "")),
            list(profile.get("entity_ids", [])),
            is_outer=profile.get("is_outer", False),
        )
        if item["id"] in seen:
            raise ValueError(f"duplicate sketch profile {item['id']!r}")
        seen.add(item["id"])
        for entity_id in item["entity_ids"]:
            if entity_id not in known:
                raise ValueError(f"profile {item['id']!r} references unknown entity {entity_id!r}")
        normalized.append(item)
    return normalized


def _normalize_constraints(
    constraints: Sequence[Mapping[str, Any]] | None,
    entities: Sequence[Mapping[str, Any]],
) -> list[dict[str, Any]]:
    if not constraints:
        return []
    known = {str(entity["id"]) for entity in entities}
    normalized: list[dict[str, Any]] = []
    for constraint in constraints:
        if not isinstance(constraint, Mapping) or not isinstance(constraint.get("kind"), str):
            raise TypeError("sketch constraint must be an object with kind")
        kind = constraint["kind"]
        item: dict[str, Any] = {"kind": kind}
        name = constraint.get("name")
        if name is not None:
            if not isinstance(name, str) or not name.strip():
                raise ValueError("constraint name cannot be empty")
            item["name"] = name
        if kind == "coincident":
            item["a"] = _point_ref(constraint["a"], known)
            item["b"] = _point_ref(constraint["b"], known)
        elif kind in {"point_on_line", "point_on_circle"}:
            item["point"] = _point_ref(constraint["point"], known)
            target = "line" if kind == "point_on_line" else "circle"
            item[target] = _known_entity(constraint[target], known)
        elif kind in {"horizontal", "vertical"}:
            item["entity"] = _known_entity(constraint["entity"], known)
        elif kind in {"parallel", "perpendicular", "tangent", "concentric", "equal", "collinear"}:
            item["a"] = _known_entity(constraint["a"], known)
            item["b"] = _known_entity(constraint["b"], known)
        elif kind == "symmetric":
            item["a"] = _point_ref(constraint["a"], known)
            item["b"] = _point_ref(constraint["b"], known)
            item["axis_line"] = _known_entity(constraint["axis_line"], known)
        elif kind == "distance":
            item["a"] = _point_ref(constraint["a"], known)
            item["b"] = _point_ref(constraint["b"], known)
            item["value"] = _sketch_dim(constraint["value"], "length")
        elif kind in {"radius", "diameter"}:
            item["entity"] = _known_entity(constraint["entity"], known)
            item["value"] = _sketch_dim(constraint["value"], "length")
        elif kind == "angle":
            item["a"] = _known_entity(constraint["a"], known)
            item["b"] = _known_entity(constraint["b"], known)
            item["value"] = _sketch_dim(constraint["value"], "angle")
        else:
            raise ValueError(f"unknown sketch constraint kind {kind!r}")
        if "driven" in constraint:
            if kind not in {"distance", "radius", "diameter", "angle"}:
                raise ValueError("driven applies only to dimensional constraints")
            driven = constraint["driven"]
            _flag(driven, "driven")
            item["driven"] = driven
        normalized.append(item)
    return normalized


def _known_entity(value: Any, known: set[str]) -> str:
    if not isinstance(value, str) or value not in known:
        raise ValueError(f"unknown sketch entity {value!r}")
    return value


def _point_ref(value: Any, known: set[str]) -> dict[str, str]:
    if isinstance(value, str):
        return {"entity_id": _known_entity(value, known), "anchor": "point"}
    if isinstance(value, Mapping):
        anchor = value.get("anchor", "point")
        if anchor not in _ANCHORS:
            raise ValueError("sketch anchor must be point, start, end, center, or midpoint")
        return {"entity_id": _known_entity(value.get("entity_id"), known), "anchor": str(anchor)}
    raise TypeError("sketch point reference must be an entity id or an object")


def _pattern_source_ids(values: Sequence[str]) -> list[str]:
    if isinstance(values, (str, bytes)) or not isinstance(values, Sequence) or not values:
        raise ValueError("source_entity_ids must be a non-empty sequence of entity ids")
    return [_entity_id(value) for value in values]


def _count_input(value: Any, *, maximum: int) -> dict[str, Any]:
    if isinstance(value, str):
        return {"source": "param", "param_id": _parameter_name(value)}
    if isinstance(value, Mapping):
        source = value.get("source")
        if source == "param":
            return {"source": source, "param_id": _parameter_name(value["param_id"])}
        if source == "node_output":
            return {"source": source, **ir_node_ref(value["node_id"], port=value.get("port", "out"))["value"]}
        if source != "literal":
            raise ValueError(f"unknown count source {source!r}")
        value = value["value"]
    if type(value) is not int or not 1 <= value <= maximum:
        raise ValueError(f"count must be an integer in 1..={maximum}")
    return {"source": "literal", "value": value}


def _sketch_pattern_axis(direction: Sequence[float], count: Any, spacing: Any) -> dict[str, Any]:
    direction = _vec2(direction)
    if not any(direction):
        raise ValueError("sketch pattern direction must be nonzero")
    return {"direction": direction, "count": _count_input(count, maximum=256),
            "spacing": _sketch_dim(spacing, "length")}


def _normalize_patterns(
    patterns: Sequence[Mapping[str, Any]], entities: Sequence[Mapping[str, Any]],
) -> list[dict[str, Any]]:
    if isinstance(patterns, (str, bytes)) or not isinstance(patterns, Sequence):
        raise TypeError("patterns must be a sequence of sketch pattern objects")
    known = {entity["id"] for entity in entities}
    seen: set[str] = set()
    normalized = []
    for pattern in patterns:
        if not isinstance(pattern, Mapping):
            raise TypeError("sketch pattern must be a mapping")
        fields = dict(pattern)
        kind = fields.pop("kind")
        fields["pattern_id"] = fields.pop("id")
        if kind == "polar":
            item = polar_sketch_pattern(**fields)
        elif kind == "linear":
            item = linear_sketch_pattern(**fields)
        else:
            raise ValueError(f"unknown sketch pattern kind {kind!r}")
        if item["id"] in seen:
            raise ValueError(f"duplicate sketch pattern {item['id']!r}")
        seen.add(item["id"])
        for source in item["source_entity_ids"]:
            _known_entity(source, known)
        normalized.append(item)
    return normalized


def _dimension_input(value: Any, dimension: str) -> dict[str, Any]:
    if isinstance(value, str):
        return {"source": "param", "param_id": _parameter_name(value)}
    if isinstance(value, Mapping):
        source = value.get("source")
        if source == "param":
            return {"source": source, "param_id": _parameter_name(value["param_id"])}
        if source == "node_output":
            return {"source": source, **ir_node_ref(value["node_id"], port=value.get("port", "out"))["value"]}
        if source == "literal":
            return _literal_dim(value, dimension)
    return {"source": "literal", **_coerce_quantity(value, dimension).to_json()}


def _sketch_dim(value: Any, dimension: str) -> dict[str, Any]:
    if isinstance(value, str):
        if _PARAM_NAME.fullmatch(value) is None:
            raise ValueError(f"parameter id {value!r} is not a valid name")
        return {"binding": "param", "param_id": value}
    if isinstance(value, Mapping) and value.get("binding") == "param":
        return {"binding": "param", "param_id": _parameter_name(str(value["param_id"]))}
    if isinstance(value, Mapping) and value.get("binding") == "literal":
        quantity = _coerce_quantity(
            Quantity(str(value["dimension"]), float(value["value"]), value.get("unit")),
            dimension,
        )
        payload = {"binding": "literal"}
        payload.update(quantity.to_json())
        return payload
    quantity = _coerce_quantity(value, dimension)
    payload = {"binding": "literal"}
    payload.update(quantity.to_json())
    return payload


def _slug(text: str, fallback: str) -> str:
    raw = re.sub(r"[^0-9A-Za-z_]+", "_", text.strip()).strip("_").lower()
    if not raw or not raw[0].isalpha():
        return fallback
    return raw


def _compact_json(value: Any) -> str:
    return json.dumps(value, separators=(",", ":"), allow_nan=False, ensure_ascii=False)


def semantic_command_names() -> tuple[str, ...]:
    """Names of SemanticModelBuilder methods that emit one SemanticCommand."""
    names = [
        name
        for name, member in SemanticModelBuilder.__dict__.items()
        if getattr(member, "_aicad_semantic_command", False)
    ]
    return tuple(names)


def _merge_sketch_entities(
    current: Sequence[Mapping[str, Any]],
    incoming: Sequence[Mapping[str, Any]],
    replace: bool,
) -> list[dict[str, Any]]:
    if replace:
        return [copy.deepcopy(dict(item)) for item in incoming]
    merged = [copy.deepcopy(dict(item)) for item in current]
    index = {item["id"]: position for position, item in enumerate(merged)}
    for entity in incoming:
        item = copy.deepcopy(dict(entity))
        slot = index.get(item["id"])
        if slot is None:
            index[item["id"]] = len(merged)
            merged.append(item)
        else:
            merged[slot] = item
    return merged


def _merge_sketch_constraints(
    current: Sequence[Mapping[str, Any]],
    incoming: Sequence[Mapping[str, Any]],
    replace: bool,
) -> list[dict[str, Any]]:
    if replace:
        return [copy.deepcopy(dict(item)) for item in incoming]
    merged = [copy.deepcopy(dict(item)) for item in current]
    for constraint in incoming:
        item = copy.deepcopy(dict(constraint))
        name = item.get("name")
        if isinstance(name, str):
            slot = next(
                (position for position, existing in enumerate(merged) if existing.get("name") == name),
                None,
            )
            if slot is not None:
                merged[slot] = item
                continue
        merged.append(item)
    return merged


def _next_sketch_spec(spec: Mapping[str, Any], command: Mapping[str, Any]) -> dict[str, Any]:
    args = command["args"]
    entities = list(spec.get("entities", []))
    constraints = list(spec.get("constraints", []))
    profiles = list(spec.get("profiles", []))
    if command["command"] == "upsert_sketch_entities":
        incoming = _normalize_entities(args.get("entities"))
        if not incoming:
            raise ValueError("sketch entity upsert cannot be empty")
        entities = _merge_sketch_entities(entities, incoming, bool(args.get("replace")))
    elif command["command"] == "upsert_sketch_constraints":
        incoming = _normalize_constraints(args.get("constraints"), entities)
        if not incoming:
            raise ValueError("sketch constraint upsert cannot be empty")
        constraints = _merge_sketch_constraints(constraints, incoming, bool(args.get("replace")))
    else:
        raise ValueError(f"unknown sketch update {command['command']!r}")
    updated = {
        "feature": "sketch_2d",
        "plane": copy.deepcopy(spec["plane"]),
        "entities": entities,
        "profiles": _normalize_profiles(profiles, entities),
        "constraints": _normalize_constraints(constraints, entities),
    }
    if spec.get("patterns"):
        updated["patterns"] = _normalize_patterns(spec["patterns"], entities)
    return updated


def _sketch_ports(spec: Mapping[str, Any]) -> dict[str, Any]:
    entities = spec.get("entities", [])
    inputs = _plane_ports(spec["plane"])
    count_refs = []
    for pattern in spec.get("patterns", []):
        axes = (pattern, pattern["second_direction"]) if "second_direction" in pattern else (pattern,)
        for axis in axes:
            count = axis["count"]
            if count["source"] == "node_output":
                count_refs.append(_int_ir(count))
    if count_refs:
        inputs["pattern_counts"] = {"type": "list", "value": count_refs}
    handles = [entity["blob"] for entity in entities if entity.get("kind") == "spline_blob"]
    if handles:
        inputs["blobs"] = {
            "type": "list",
            "value": [{"type": "blob_ref", "value": handle} for handle in handles],
        }
    return inputs


def _sketch_inputs(spec: Mapping[str, Any]) -> dict[str, Any]:
    return {
        **_sketch_ports(spec),
        "feature_spec": {"type": "string", "value": _compact_json(dict(spec))},
    }


def _tree_mentions_param(value: Any, name: str) -> bool:
    if isinstance(value, Mapping):
        if value.get("source") == "param" and value.get("param_id") == name:
            return True
        if value.get("binding") == "param" and value.get("param_id") == name:
            return True
        if value.get("kind") in ("parametric", "parametric_curve") and name != value.get("t_param", "t"):
            for field in ("t_min", "t_max", "x_expr", "y_expr", "z_expr"):
                expression = value.get(field)
                if isinstance(expression, str) and name not in _FORMULA_WORDS:
                    if any(match.group() == name for match in _IDENT.finditer(expression)):
                        return True
        return any(_tree_mentions_param(child, name) for child in value.values())
    if isinstance(value, list):
        return any(_tree_mentions_param(child, name) for child in value)
    if isinstance(value, str):
        text = value.strip()
        if text.startswith("{") or text.startswith("["):
            try:
                parsed = json.loads(text)
            except json.JSONDecodeError:
                return False
            return _tree_mentions_param(parsed, name)
    return False
