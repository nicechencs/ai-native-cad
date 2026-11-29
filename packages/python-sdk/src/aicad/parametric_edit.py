"""Relative and batch parametric adjustment helpers for CanonicalGraph and `.aicad` projects."""

from __future__ import annotations

import copy
import json
import math
import shutil
import sqlite3
import subprocess
import tempfile
import zipfile
from collections.abc import Mapping, Sequence
from numbers import Real
from pathlib import Path
from typing import Any

from aicad.session import CliError, RuntimeSession, _require_cad_cli
from aicad.units import Quantity, mm

_SQLITE_MAGIC = b"SQLite format 3\x00"
_SQLITE_APP_ID = 0x41494344


def _real_number(value: Any, label: str) -> float:
    if isinstance(value, bool) or not isinstance(value, Real):
        raise TypeError(f"{label} must be a real number")
    num = float(value)
    if not math.isfinite(num):
        raise ValueError(f"{label} must be finite")
    return num


def _length_quantity_to_mm(quantity: Mapping[str, Any], label: str) -> float:
    dimension = quantity.get("dimension")
    if dimension != "length":
        raise ValueError(f"{label} expected length dimension, got {dimension!r}")
    return Quantity("length", float(quantity["value"]), quantity.get("unit")).canonical_value()


def _node_kind_name(node: Mapping[str, Any]) -> str:
    kind = node.get("kind")
    if isinstance(kind, Mapping):
        return str(kind.get("kind", ""))
    if isinstance(kind, str):
        return kind
    return ""


def _is_suppressed(node: Mapping[str, Any]) -> bool:
    state = node.get("state")
    return isinstance(state, Mapping) and state.get("status") == "suppressed"


def _node_feature_spec(node: Mapping[str, Any]) -> dict[str, Any] | None:
    inputs = node.get("inputs")
    if not isinstance(inputs, Mapping):
        return None
    raw_port = inputs.get("feature_spec") or inputs.get("__feature_spec")
    if not isinstance(raw_port, Mapping):
        return None
    val = raw_port.get("value")
    if isinstance(val, Mapping):
        return dict(val)
    if isinstance(val, str):
        parsed = json.loads(val)
        return parsed if isinstance(parsed, dict) else None
    return None


def _resolve_param_length_mm(parameters: Mapping[str, Any], param_id: str) -> float:
    param_def = parameters.get(param_id)
    if not isinstance(param_def, Mapping):
        raise ValueError(f"parameter {param_id!r} was not found in graph")
    if param_def.get("formula"):
        raise ValueError(f"cannot directly overwrite formula-driven parameter {param_id!r}")
    if param_def.get("ir_type") != "length":
        raise ValueError(f"parameter {param_id!r} has ir_type {param_def.get('ir_type')!r}, expected 'length'")
    val_obj = param_def.get("value")
    if not isinstance(val_obj, Mapping) or val_obj.get("type") != "quantity":
        raise ValueError(f"parameter {param_id!r} does not hold a quantity value")
    inner = val_obj.get("value")
    if not isinstance(inner, Mapping):
        raise ValueError(f"parameter {param_id!r} has malformed quantity payload")
    return _length_quantity_to_mm(inner, f"parameter {param_id!r}")


def _resolve_dim_input(
    dim: Mapping[str, Any],
    parameters: Mapping[str, Any],
    nodes: Mapping[str, Any],
    label: str,
) -> tuple[str, str | None, float]:
    source = dim.get("source") or dim.get("binding")
    if source == "param":
        param_id = str(dim["param_id"])
        return ("param", param_id, _resolve_param_length_mm(parameters, param_id))
    if source == "literal":
        return ("literal", None, _length_quantity_to_mm(dim, label))
    if source == "node_output":
        ref_id = str(dim["node_id"])
        ref_node = nodes.get(ref_id)
        if isinstance(ref_node, Mapping):
            kind = ref_node.get("kind")
            if isinstance(kind, Mapping) and kind.get("kind") == "parameter_ref":
                param_id = str(kind["param_id"])
                return ("param", param_id, _resolve_param_length_mm(parameters, param_id))
        raise ValueError(f"{label} is bound to node_output {ref_id!r} and cannot be adjusted")
    raise ValueError(f"{label} has unsupported dimension source {source!r}")


def _upsert_length_param(name: str, value_mm: float) -> dict[str, Any]:
    return {
        "command": "upsert_parameter",
        "args": {
            "name": name,
            "ir_type": "length",
            "value": {
                "type": "quantity",
                "value": mm(round(float(value_mm), 6)).to_json(),
            },
        },
    }


def load_canonical_graph(
    project_path: str | Path,
    *,
    branch: str | None = None,
) -> dict[str, Any]:
    """Load a ``CanonicalGraph`` dictionary from a directory, sharded dir, ZIP, or SQLite ``.aicad``."""
    target = Path(project_path)
    if not target.exists():
        raise FileNotFoundError(f"project path not found: {target}")

    if target.is_dir():
        graphs_dir = target / "graphs"
        header_path = graphs_dir / "00_header.ir.json"
        if header_path.is_file():
            header = json.loads(header_path.read_text(encoding="utf-8"))
            merged_nodes: dict[str, Any] = {}
            seen_shard_files: dict[str, str] = {}
            for shard_file in sorted(graphs_dir.glob("*.ir.json"), key=lambda p: p.name):
                lower_file = shard_file.name.lower()
                prev_file = seen_shard_files.get(lower_file)
                if prev_file is not None:
                    raise ValueError(
                        f"case-insensitive shard file collision between {prev_file!r} and {shard_file.name!r}"
                    )
                seen_shard_files[lower_file] = shard_file.name
                if lower_file == "00_header.ir.json":
                    continue
                shard_doc = json.loads(shard_file.read_text(encoding="utf-8"))
                merged_nodes.update(shard_doc.get("nodes", {}))
            header["nodes"] = merged_nodes
            return header
        manifest_path = target / "manifest.json"
        entry_graph = "graph.ir.json"
        if manifest_path.is_file():
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            entry_graph = str(manifest.get("entry_graph", "graph.ir.json"))
        graph_path = target.joinpath(*entry_graph.split("/"))
        return json.loads(graph_path.read_text(encoding="utf-8"))

    with target.open("rb") as handle:
        magic = handle.read(16)

    if magic == _SQLITE_MAGIC:
        uri = target.resolve().as_uri() + "?mode=ro"
        conn = sqlite3.connect(uri, uri=True)
        try:
            app_id_row = conn.execute("PRAGMA application_id;").fetchone()
            app_id = int(app_id_row[0]) if app_id_row is not None else 0
            if app_id != _SQLITE_APP_ID:
                raise ValueError(f"SQLite file at {target} is not an .aicad container")
            meta_row = conn.execute(
                "SELECT ir_schema_version, active_branch, graph_id FROM container_meta WHERE singleton_id = 1"
            ).fetchone()
            if meta_row is None:
                raise ValueError(f"missing container_meta in {target}")
            ir_schema_version, active_branch, graph_id = meta_row
            selected_branch = branch or str(active_branch)
            branch_row = conn.execute(
                "SELECT graph_id, units_json FROM branches WHERE branch_name = ?",
                (selected_branch,),
            ).fetchone()
            if branch_row is None:
                raise ValueError(f"unknown branch {selected_branch!r} in {target}")
            branch_graph_id, units_json = branch_row

            parameters: dict[str, Any] = {}
            for param_name, ir_type_json, value_json, formula in conn.execute(
                "SELECT param_name, ir_type, value_json, formula FROM graph_parameters WHERE branch_name = ? ORDER BY param_name ASC",
                (selected_branch,),
            ):
                parameters[str(param_name)] = {
                    "name": str(param_name),
                    "ir_type": json.loads(ir_type_json),
                    "value": json.loads(value_json),
                    "formula": formula,
                }

            nodes: dict[str, Any] = {}
            for (
                node_id,
                name,
                kind_json,
                inputs_json,
                output_type_json,
                state_json,
                kernel_op_version,
                metadata_json,
            ) in conn.execute(
                "SELECT node_id, name, kind_json, inputs_json, output_type, state_json, kernel_op_version, metadata_json "
                "FROM graph_nodes WHERE branch_name = ? ORDER BY node_id ASC",
                (selected_branch,),
            ):
                nodes[str(node_id)] = {
                    "id": str(node_id),
                    "name": str(name),
                    "kind": json.loads(kind_json),
                    "inputs": json.loads(inputs_json),
                    "output_type": json.loads(output_type_json),
                    "state": json.loads(state_json),
                    "kernel_op_version": kernel_op_version,
                    "metadata": json.loads(metadata_json),
                }

            outputs = [
                str(row[0])
                for row in conn.execute(
                    "SELECT node_id FROM graph_outputs WHERE branch_name = ? ORDER BY ordinal ASC",
                    (selected_branch,),
                )
            ]

            return {
                "ir_schema_version": int(ir_schema_version),
                "graph_id": str(branch_graph_id or graph_id),
                "units": json.loads(units_json),
                "parameters": parameters,
                "nodes": nodes,
                "outputs": outputs,
            }
        finally:
            conn.close()

    if len(magic) >= 4 and magic[:4] in (b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"):
        with zipfile.ZipFile(target, "r") as archive:
            manifest = json.loads(archive.read("manifest.json").decode("utf-8"))
            entry_graph = str(manifest.get("entry_graph", "graph.ir.json"))
            return json.loads(archive.read(entry_graph).decode("utf-8"))

    raise ValueError(f"unsupported .aicad container format: {target}")


def build_profile_adjustment_commands(
    graph: Mapping[str, Any],
    *,
    length_delta_mm: float | None = None,
    length_set_mm: float | None = None,
    hole_diameter_delta_mm: float | None = None,
    hole_diameter_set_mm: float | None = None,
    target_node_id: str | None = None,
    min_hole_diameter_mm: float = 0.5,
) -> list[dict[str, Any]]:
    """Build SemanticCommands that relatively or absolutely adjust extrusion lengths and hole diameters."""
    if length_delta_mm is not None and length_set_mm is not None:
        raise ValueError("specify at most one of length_delta_mm or length_set_mm")
    if hole_diameter_delta_mm is not None and hole_diameter_set_mm is not None:
        raise ValueError("specify at most one of hole_diameter_delta_mm or hole_diameter_set_mm")

    min_diam = _real_number(min_hole_diameter_mm, "min_hole_diameter_mm")
    if min_diam <= 0.0:
        raise ValueError("min_hole_diameter_mm must be positive")

    len_delta = _real_number(length_delta_mm, "length_delta_mm") if length_delta_mm is not None else None
    len_set = _real_number(length_set_mm, "length_set_mm") if length_set_mm is not None else None
    if len_set is not None and len_set <= 0.0:
        raise ValueError(f"length_set_mm must be positive, got {len_set}")

    hole_delta = (
        _real_number(hole_diameter_delta_mm, "hole_diameter_delta_mm")
        if hole_diameter_delta_mm is not None
        else None
    )
    hole_set = (
        _real_number(hole_diameter_set_mm, "hole_diameter_set_mm")
        if hole_diameter_set_mm is not None
        else None
    )
    if hole_set is not None and hole_set < min_diam:
        raise ValueError(
            f"hole_diameter_set_mm ({hole_set}) is below min_hole_diameter_mm ({min_diam})"
        )

    nodes = graph.get("nodes", {})
    parameters = graph.get("parameters", {})
    if not isinstance(nodes, Mapping) or not isinstance(parameters, Mapping):
        raise TypeError("graph must contain 'nodes' and 'parameters' mappings")

    if target_node_id is not None:
        if target_node_id not in nodes:
            raise ValueError(f"target_node_id {target_node_id!r} was not found in graph")
        t_node = nodes[target_node_id]
        t_spec = _node_feature_spec(t_node)
        t_feature = str(t_spec.get("feature", "")) if t_spec is not None else _node_kind_name(t_node)
        if t_feature == "extrude":
            extrude_ids = [target_node_id]
            sk_ref = t_spec.get("sketch") if t_spec is not None else None
            sketch_ids = [str(sk_ref)] if isinstance(sk_ref, str) and sk_ref in nodes else []
            hole_ids = [
                nid
                for nid, n in nodes.items()
                if not _is_suppressed(n)
                and (s := _node_feature_spec(n)) is not None
                and s.get("feature") == "hole"
                and s.get("solid") == target_node_id
            ]
        elif t_feature == "sketch_2d":
            extrude_ids = []
            sketch_ids = [target_node_id]
            hole_ids = []
        elif t_feature == "hole":
            extrude_ids = []
            sketch_ids = []
            hole_ids = [target_node_id]
        else:
            extrude_ids = []
            sketch_ids = []
            hole_ids = []
    else:
        extrude_ids = []
        sketch_ids = []
        hole_ids = []
        for nid, node in nodes.items():
            if not isinstance(node, Mapping) or _is_suppressed(node):
                continue
            spec = _node_feature_spec(node)
            feat = str(spec.get("feature", "")) if spec is not None else _node_kind_name(node)
            if feat == "extrude":
                extrude_ids.append(str(nid))
            elif feat == "sketch_2d":
                sketch_ids.append(str(nid))
            elif feat == "hole":
                hole_ids.append(str(nid))

    param_updates: dict[str, float] = {}
    feature_cmds: list[dict[str, Any]] = []

    def record_param(param_id: str, new_mm: float) -> None:
        if param_id in param_updates:
            if abs(param_updates[param_id] - new_mm) > 1e-6:
                raise ValueError(
                    f"conflicting adjustment values for shared parameter {param_id!r}: "
                    f"{param_updates[param_id]} vs {new_mm}"
                )
            return
        param_updates[param_id] = float(new_mm)

    # 1. Extrude length adjustments
    if len_delta is not None or len_set is not None:
        for nid in extrude_ids:
            node = nodes[nid]
            spec = _node_feature_spec(node)
            if spec is None or "distance" not in spec:
                continue
            src_kind, param_id, cur_mm = _resolve_dim_input(
                spec["distance"], parameters, nodes, f"extrude {nid!r} distance"
            )
            new_len = len_set if len_set is not None else cur_mm + float(len_delta)
            if not math.isfinite(new_len) or new_len <= 0.0:
                raise ValueError(
                    f"adjusted extrude length for {nid!r} must be positive, got {new_len}"
                )
            if src_kind == "param" and param_id is not None:
                record_param(param_id, new_len)
            else:
                feature_cmds.append(
                    {
                        "command": "set_feature_input",
                        "args": {
                            "node_id": nid,
                            "input": "distance",
                            "length_mm": round(new_len, 6),
                        },
                    }
                )

    # 2. Hole diameter adjustments (constraints, unconstrained sketch hole circles, 3D hole features)
    if hole_delta is not None or hole_set is not None:
        for sk_id in sketch_ids:
            spec = _node_feature_spec(nodes[sk_id])
            if spec is None:
                continue
            entities = list(spec.get("entities", []))
            profiles = list(spec.get("profiles", []))
            constraints = list(spec.get("constraints", []))
            hole_eids = {
                str(eid)
                for lp in profiles
                if not lp.get("is_outer", True)
                for eid in lp.get("entity_ids", [])
            }

            constrained_eids: set[str] = set()
            updated_constraints: list[dict[str, Any]] = []
            saw_literal_hole_constraint = False

            for constraint in constraints:
                ckind = constraint.get("kind")
                if ckind not in {"diameter", "radius"}:
                    updated_constraints.append(copy.deepcopy(constraint))
                    continue
                eid = constraint.get("entity")
                if isinstance(eid, str):
                    constrained_eids.add(eid)
                val = constraint.get("value")
                if not isinstance(val, Mapping):
                    updated_constraints.append(copy.deepcopy(constraint))
                    continue
                binding = val.get("binding") or val.get("source")
                if binding == "param":
                    pid = str(val["param_id"])
                    cur_val_mm = _resolve_param_length_mm(parameters, pid)
                    cur_diam = cur_val_mm if ckind == "diameter" else 2.0 * cur_val_mm
                    new_diam = hole_set if hole_set is not None else cur_diam + float(hole_delta)
                    if not math.isfinite(new_diam) or new_diam < min_diam:
                        raise ValueError(
                            f"adjusted hole diameter ({new_diam} mm) for parameter {pid!r} "
                            f"is below minimum {min_diam} mm"
                        )
                    new_param_mm = new_diam if ckind == "diameter" else 0.5 * new_diam
                    record_param(pid, new_param_mm)
                    updated_constraints.append(copy.deepcopy(constraint))
                elif binding == "literal":
                    cur_val_mm = _length_quantity_to_mm(val, f"sketch {sk_id!r} {ckind} constraint")
                    cur_diam = cur_val_mm if ckind == "diameter" else 2.0 * cur_val_mm
                    new_diam = hole_set if hole_set is not None else cur_diam + float(hole_delta)
                    if not math.isfinite(new_diam) or new_diam < min_diam:
                        raise ValueError(
                            f"adjusted hole diameter ({new_diam} mm) in sketch {sk_id!r} "
                            f"is below minimum {min_diam} mm"
                        )
                    new_lit_mm = new_diam if ckind == "diameter" else 0.5 * new_diam
                    new_c = copy.deepcopy(constraint)
                    new_c["value"] = {
                        "binding": "literal",
                        "dimension": "length",
                        "value": round(new_lit_mm, 6),
                        "unit": "mm",
                    }
                    updated_constraints.append(new_c)
                    saw_literal_hole_constraint = True
                else:
                    updated_constraints.append(copy.deepcopy(constraint))

            if saw_literal_hole_constraint:
                feature_cmds.append(
                    {
                        "command": "upsert_sketch_constraints",
                        "args": {
                            "node_id": sk_id,
                            "constraints": updated_constraints,
                            "replace": True,
                        },
                    }
                )

            updated_circles: list[dict[str, Any]] = []
            for ent in entities:
                if ent.get("kind") != "circle" or ent.get("construction", False):
                    continue
                eid = str(ent.get("id", ""))
                if eid not in hole_eids or eid in constrained_eids:
                    continue
                cur_diam = 2.0 * float(ent["radius_mm"])
                new_diam = hole_set if hole_set is not None else cur_diam + float(hole_delta)
                if not math.isfinite(new_diam) or new_diam < min_diam:
                    raise ValueError(
                        f"adjusted hole diameter ({new_diam} mm) for circle {eid!r} "
                        f"in sketch {sk_id!r} is below minimum {min_diam} mm"
                    )
                new_ent = copy.deepcopy(ent)
                new_ent["radius_mm"] = round(0.5 * new_diam, 6)
                updated_circles.append(new_ent)

            if updated_circles:
                feature_cmds.append(
                    {
                        "command": "upsert_sketch_entities",
                        "args": {
                            "node_id": sk_id,
                            "entities": updated_circles,
                            "replace": False,
                        },
                    }
                )

        for hid in hole_ids:
            spec = _node_feature_spec(nodes[hid])
            if spec is None or "diameter" not in spec:
                continue
            src_kind, param_id, cur_diam = _resolve_dim_input(
                spec["diameter"], parameters, nodes, f"hole {hid!r} diameter"
            )
            new_diam = hole_set if hole_set is not None else cur_diam + float(hole_delta)
            if not math.isfinite(new_diam) or new_diam < min_diam:
                raise ValueError(
                    f"adjusted hole diameter ({new_diam} mm) for hole {hid!r} "
                    f"is below minimum {min_diam} mm"
                )
            if src_kind == "param" and param_id is not None:
                record_param(param_id, new_diam)
            else:
                feature_cmds.append(
                    {
                        "command": "set_feature_input",
                        "args": {
                            "node_id": hid,
                            "input": "diameter",
                            "length_mm": round(new_diam, 6),
                        },
                    }
                )

    param_cmds = [_upsert_length_param(pid, val_mm) for pid, val_mm in param_updates.items()]
    return [*param_cmds, *feature_cmds]


def _apply_via_runtime_session(
    sqlite_project: Path,
    workspace: Path,
    cli_bin: Path,
    commands: list[dict[str, Any]],
    *,
    verify: bool,
) -> dict[str, Any]:
    with RuntimeSession(
        sqlite_project,
        workspace=workspace,
        cad_cli_bin=cli_bin,
        use_daemon=False,
    ) as session:
        status = session.status()
        rev = status.get("revision")
        applied = session.apply(commands, expected_revision=rev)
        verify_report = session.verify() if verify else None
    solids = (
        verify_report.get("solids")
        if isinstance(verify_report, Mapping) and "solids" in verify_report
        else applied.get("solids")
    )
    volume_mm3 = solids.get("total_volume_mm3") if isinstance(solids, Mapping) else None
    return {
        "revision": applied.get("revision"),
        "branch": applied.get("branch"),
        "summary": applied.get("summary"),
        "solids": solids,
        "verify": verify_report,
        "volume_mm3": volume_mm3,
    }


def _run_cli_json(argv: list[str]) -> dict[str, Any]:
    completed = subprocess.run(
        argv,
        capture_output=True,
        check=False,
        encoding="utf-8",
    )
    if completed.returncode != 0:
        raise CliError(argv, completed)
    text = (completed.stdout or "").strip()
    return json.loads(text) if text else {}


def apply_profile_adjustments_to_project(
    project_path: str | Path,
    *,
    workspace: str | Path | None = None,
    cli_bin: str | Path | None = None,
    length_delta_mm: float | None = None,
    length_set_mm: float | None = None,
    hole_diameter_delta_mm: float | None = None,
    hole_diameter_set_mm: float | None = None,
    target_node_id: str | None = None,
    min_hole_diameter_mm: float = 0.5,
    verify: bool = True,
) -> dict[str, Any]:
    """Read a `.aicad` project, build relative/absolute adjustments, and apply via `RuntimeSession`."""
    proj = Path(project_path)
    if not proj.exists():
        raise FileNotFoundError(f"project path not found: {proj}")
    resolved_cli = _require_cad_cli(cli_bin)
    ws = Path(workspace).resolve() if workspace is not None else proj.resolve().parent

    graph = load_canonical_graph(proj)
    commands = build_profile_adjustment_commands(
        graph,
        length_delta_mm=length_delta_mm,
        length_set_mm=length_set_mm,
        hole_diameter_delta_mm=hole_diameter_delta_mm,
        hole_diameter_set_mm=hole_diameter_set_mm,
        target_node_id=target_node_id,
        min_hole_diameter_mm=min_hole_diameter_mm,
    )
    if not commands:
        return {
            "status": "no_changes",
            "project_path": str(proj),
            "commands": [],
            "commands_applied": 0,
            "revision": None,
            "branch": None,
            "solids": None,
            "verify": None,
            "volume_mm3": None,
        }

    if proj.is_file():
        outcome = _apply_via_runtime_session(
            proj,
            ws,
            resolved_cli,
            commands,
            verify=verify,
        )
    else:
        is_sharded = (proj / "graphs" / "00_header.ir.json").is_file()
        with tempfile.TemporaryDirectory(prefix="aicad-adjust-") as tmp_dir:
            tmp_root = Path(tmp_dir)
            packed = tmp_root / "staged.aicad"
            unpacked = tmp_root / "unpacked"
            _run_cli_json(
                [str(resolved_cli), "project", "pack", str(proj), "--out", str(packed), "--json"]
            )
            outcome = _apply_via_runtime_session(
                packed,
                tmp_root,
                resolved_cli,
                commands,
                verify=verify,
            )
            unpack_argv = [
                str(resolved_cli),
                "project",
                "unpack",
                str(packed),
                "--out",
                str(unpacked),
                "--json",
            ]
            if is_sharded:
                unpack_argv.append("--sharded")
            _run_cli_json(unpack_argv)
            for item in unpacked.iterdir():
                dest = proj / item.name
                if item.is_dir():
                    if dest.exists():
                        shutil.rmtree(dest)
                    shutil.copytree(item, dest)
                else:
                    shutil.copy2(item, dest)

    return {
        "status": "ok",
        "project_path": str(proj),
        "commands": commands,
        "commands_applied": len(commands),
        **outcome,
    }


def batch_adjust_aicad_projects(
    project_paths: Sequence[str | Path],
    *,
    workspace: str | Path | None = None,
    cli_bin: str | Path | None = None,
    length_delta_mm: float | None = None,
    length_set_mm: float | None = None,
    hole_diameter_delta_mm: float | None = None,
    hole_diameter_set_mm: float | None = None,
    target_node_id: str | None = None,
    min_hole_diameter_mm: float = 0.5,
    verify: bool = True,
    continue_on_error: bool = False,
) -> dict[str, Any]:
    """Apply relative/absolute parametric adjustments across a batch of `.aicad` projects."""
    if isinstance(project_paths, (str, bytes)) or not isinstance(project_paths, Sequence):
        raise TypeError("project_paths must be a sequence of paths")

    results: list[dict[str, Any]] = []
    for raw_path in project_paths:
        proj = Path(raw_path)
        try:
            item = apply_profile_adjustments_to_project(
                proj,
                workspace=workspace,
                cli_bin=cli_bin,
                length_delta_mm=length_delta_mm,
                length_set_mm=length_set_mm,
                hole_diameter_delta_mm=hole_diameter_delta_mm,
                hole_diameter_set_mm=hole_diameter_set_mm,
                target_node_id=target_node_id,
                min_hole_diameter_mm=min_hole_diameter_mm,
                verify=verify,
            )
            results.append(item)
        except Exception as exc:
            if not continue_on_error:
                raise
            results.append(
                {
                    "status": "error",
                    "project_path": str(proj),
                    "error": str(exc),
                }
            )

    succeeded = sum(1 for item in results if item.get("status") in {"ok", "no_changes"})
    failed = sum(1 for item in results if item.get("status") == "error")
    return {
        "total": len(results),
        "succeeded": succeeded,
        "failed": failed,
        "results": results,
    }
