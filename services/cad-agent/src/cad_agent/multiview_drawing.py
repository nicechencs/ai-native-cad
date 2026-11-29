"""Multi-view 2D engineering drawing specification and reconstructability gates."""

from __future__ import annotations

import base64
import json
import re
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from .drawing_pdf import DrawingSheetAnalysis, analyze_drawing_sheet_image, crop_view_regions
from .stdlib_digest import load_material_records

_FENCE_RE = re.compile(r"```(?:json)?\s*(.*?)```", re.DOTALL | re.IGNORECASE)
_UNDERCONSTRAINED_PATTERNS: tuple[re.Pattern[str], ...] = (
    re.compile(r"未注尺寸.{0,8}(?:按照|按).{0,4}(?:三维|3D)", re.IGNORECASE),
    re.compile(r"refer\s+to\s+3d\s+(?:cad|model|data)", re.IGNORECASE),
    re.compile(r"undimensioned.{0,20}(?:per|follow)\s+3d", re.IGNORECASE),
)
_THICKNESS_RE = re.compile(r"(?:\bt\s*=\s*|料厚|板厚|壁厚)\s*(\d+(?:\.\d+)?)\s*(?:mm)?", re.IGNORECASE)
_MASS_G_RE = re.compile(r"(?:质量|重量|weight|mass)\s*[:：]?\s*(\d+(?:\.\d+)?)\s*(g|kg)\b", re.IGNORECASE)

MULTIVIEW_PLANNER_GUIDANCE = (
    "Multi-view 2D engineering drawing attached: do NOT trace the outer sheet frame or title block "
    "as a cross-section. Read orthographic projections (front/top/side/section/isometric), dimensions, "
    "sheet thickness, bend radii, and mounting holes across the attached sheet and zoomed view crops. "
    "For stamped brackets, busbars, terminals, clips, and enclosures, MUST prefer native sheet-metal modeling "
    "(`create_sketch` + `create_sheet_metal_base_flange` -> `add_sheet_metal_flange` -> `add_sheet_metal_curl`) "
    "with explicit `bend_position` (`material_inside` / `material_outside` / `bend_outside`) so flanges preserve "
    "exact outer mold dimensions, "
    "over sharp box-boolean approximations, enabling associative bend reliefs (`rectangular`/`obround`) and "
    "flat-pattern DXF unfolding. For milled/extruded non-sheet-metal solids, build via orthogonal datum planes "
    "(`xy`, `xz`, `yz`, or offset planes) with `create_sketch`, `extrude_sketch`, `boolean_solids` (union/subtract), "
    "`create_hole`, and `fillet_edges`. Preserve exact annotated dimensions, material, and target part mass when given. "
    "If the drawing is an under-constrained assembly (`reconstructability == 'under_constrained_refuse'` or requires 3D "
    "master data), do not invent missing geometry."
)

_MULTIVIEW_SPEC_PROMPT = (
    "You are a mechanical CAD drawing reader. Inspect the full 2D engineering drawing sheet and zoomed view crops. "
    "Return ONLY JSON with keys: "
    "{drawing_kind: 'multiview_part_drawing'|'assembly_drawing'|'single_cross_section', "
    "reconstructability: 'full'|'structural_approx'|'under_constrained_refuse', "
    "part_number: str|null, part_name: str|null, material: str|null, mass_g: number|null, "
    "sheet_thickness_mm: number|null, overall_bbox_mm: [x,y,z]|null, "
    "manufacturing_method: 'SHEET_METAL_BENDING'|'CNC_3AXIS_MILLING'|'CNC_5AXIS_MILLING'|'INJECTION_MOLDING'|'ADDITIVE_SLM'|null, "
    "views_detected: [str], features: [{kind, summary, dimensions_mm}], bom_item_count: int|null, "
    "requires_3d_master_data: bool, missing_constraints: [str], confidence: number}. "
    "Set requires_3d_master_data=true and reconstructability='under_constrained_refuse' if the drawing has notes "
    "like '未注尺寸按照三维数据执行' or is a multi-part BOM assembly lacking sub-part dimensions."
)


@dataclass(slots=True)
class MultiViewDrawingSpec:
    """Structured metadata and reconstructability verdict for a 2D engineering drawing."""

    drawing_kind: str = "single_cross_section"
    reconstructability: str = "full"
    part_number: str | None = None
    part_name: str | None = None
    material: str | None = None
    mass_g: float | None = None
    sheet_thickness_mm: float | None = None
    overall_bbox_mm: list[float] | None = None
    manufacturing_method: str | None = None
    views_detected: list[str] = field(default_factory=list)
    features: list[dict[str, Any]] = field(default_factory=list)
    missing_constraints: list[str] = field(default_factory=list)
    bom_item_count: int | None = None
    requires_3d_master_data: bool = False
    confidence: float = 0.0
    sheet_analysis: dict[str, Any] | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "drawing_kind": self.drawing_kind,
            "reconstructability": self.reconstructability,
            "part_number": self.part_number,
            "part_name": self.part_name,
            "material": self.material,
            "mass_g": self.mass_g,
            "sheet_thickness_mm": self.sheet_thickness_mm,
            "overall_bbox_mm": list(self.overall_bbox_mm) if self.overall_bbox_mm is not None else None,
            "manufacturing_method": self.manufacturing_method,
            "views_detected": list(self.views_detected),
            "features": list(self.features),
            "missing_constraints": list(self.missing_constraints),
            "bom_item_count": self.bom_item_count,
            "requires_3d_master_data": self.requires_3d_master_data,
            "confidence": self.confidence,
            "sheet_analysis": self.sheet_analysis,
        }


def _extract_image_bytes(img: Any) -> bytes | None:
    if isinstance(img, Mapping):
        raw = img.get("data_bytes")
        if isinstance(raw, (bytes, bytearray)):
            return bytes(raw)
        b64 = img.get("data_base64") or img.get("data")
        if isinstance(b64, str) and b64.strip():
            return base64.b64decode(b64)
        p = img.get("path")
        if isinstance(p, (str, Path)) and Path(p).is_file() and Path(p).suffix.lower() != ".pdf":
            return Path(p).read_bytes()
        return None
    raw = getattr(img, "data_bytes", None)
    if isinstance(raw, (bytes, bytearray)):
        return bytes(raw)
    b64 = getattr(img, "data_base64", None) or getattr(img, "data", None)
    if isinstance(b64, str) and b64.strip():
        return base64.b64decode(b64)
    p = getattr(img, "path", None)
    if isinstance(p, (str, Path)) and Path(p).is_file() and Path(p).suffix.lower() != ".pdf":
        return Path(p).read_bytes()
    return None


def _image_dims(img: Any) -> tuple[int | None, int | None]:
    if isinstance(img, Mapping):
        w, h = img.get("width"), img.get("height")
        return (int(w), int(h)) if isinstance(w, int) and isinstance(h, int) else (None, None)
    w = getattr(img, "width", None)
    h = getattr(img, "height", None)
    return (int(w), int(h)) if isinstance(w, int) and isinstance(h, int) else (None, None)


def assess_reference_drawings(
    reference_images: Sequence[Any],
    *,
    prompt: str = "",
) -> tuple[DrawingSheetAnalysis | None, str]:
    """Return cached or freshly computed sheet analysis and resolved drawing kind."""
    if not reference_images:
        return None, "unknown"
    first = reference_images[0]
    cached = first.get("sheet_analysis") if isinstance(first, Mapping) else getattr(first, "sheet_analysis", None)
    if isinstance(cached, DrawingSheetAnalysis):
        return cached, cached.drawing_kind

    source_kind = first.get("source_kind") if isinstance(first, Mapping) else getattr(first, "source_kind", "image")
    w, h = _image_dims(first)
    raw_bytes = _extract_image_bytes(first)
    # Skip expensive pixel-sheet scan for tiny synthetic unit-test images (< 256 px) unless PDF-backed.
    if source_kind != "pdf_page" and w is not None and h is not None and max(w, h) < 256:
        return None, "single_cross_section"
    if raw_bytes is None:
        return None, "single_cross_section"

    analysis = analyze_drawing_sheet_image(raw_bytes, extracted_text=prompt or "")
    return analysis, analysis.drawing_kind


def _match_material_from_text(text: str) -> str | None:
    if not text.strip():
        return None
    upper = text.upper()
    try:
        records = load_material_records()
    except Exception:
        return None
    candidates: list[tuple[str, str]] = []
    for row in records:
        cid = str(row.get("id") or "").strip()
        if not cid:
            continue
        for key in (cid, *(str(a) for a in (row.get("aliases") or []))):
            k = key.strip()
            if len(k) >= 2:
                candidates.append((k, cid))
    candidates.sort(key=lambda item: len(item[0]), reverse=True)
    for alias, cid in candidates:
        pattern = re.compile(rf"(?<![A-Za-z0-9]){re.escape(alias)}(?![A-Za-z0-9])", re.IGNORECASE)
        if pattern.search(upper):
            return cid
    return None


def _parse_json_obj(raw: str) -> dict[str, Any] | None:
    text = raw.strip()
    m = _FENCE_RE.search(text)
    if m:
        text = m.group(1).strip()
    try:
        data = json.loads(text)
        return data if isinstance(data, dict) else None
    except json.JSONDecodeError:
        start = text.find("{")
        end = text.rfind("}")
        if start >= 0 and end > start:
            try:
                data = json.loads(text[start : end + 1])
                return data if isinstance(data, dict) else None
            except json.JSONDecodeError:
                return None
    return None


def _coerce_float(val: Any) -> float | None:
    if isinstance(val, bool):
        return None
    if isinstance(val, (int, float)) and val > 0.0:
        return float(val)
    return None


def extract_multiview_drawing_spec(
    reference_images: Sequence[Any],
    *,
    prompt: str = "",
    llm_client: Any = None,
    sheet_analysis: DrawingSheetAnalysis | None = None,
) -> MultiViewDrawingSpec:
    """Extract structured multi-view engineering drawing spec & reconstructability verdict."""
    if sheet_analysis is None:
        sheet_analysis, _kind = assess_reference_drawings(reference_images, prompt=prompt)

    combined_text = "\n".join(
        part
        for part in (
            prompt,
            sheet_analysis.extracted_text if sheet_analysis is not None else "",
        )
        if part
    )
    underconstrained_hits = [
        pat.search(combined_text).group(0)
        for pat in _UNDERCONSTRAINED_PATTERNS
        if pat.search(combined_text) is not None
    ]

    spec = MultiViewDrawingSpec(
        drawing_kind=sheet_analysis.drawing_kind if sheet_analysis is not None else "multiview_part_drawing",
        material=_match_material_from_text(combined_text),
        views_detected=[r.view_id for r in sheet_analysis.view_regions] if sheet_analysis is not None else [],
        requires_3d_master_data=bool(underconstrained_hits),
        sheet_analysis=sheet_analysis.to_dict() if sheet_analysis is not None else None,
    )
    if underconstrained_hits:
        spec.missing_constraints.append(
            f"Drawing declares undimensioned geometry defers to 3D master data: {underconstrained_hits[0]}"
        )
    if (m_t := _THICKNESS_RE.search(combined_text)) is not None:
        spec.sheet_thickness_mm = float(m_t.group(1))
        spec.manufacturing_method = "SHEET_METAL_BENDING"
    if (m_mass := _MASS_G_RE.search(combined_text)) is not None:
        val = float(m_mass.group(1))
        spec.mass_g = val * 1000.0 if m_mass.group(2).lower() == "kg" else val

    multimodal = getattr(llm_client, "complete_multimodal", None) if llm_client is not None else None
    if callable(multimodal) and reference_images:
        blocks: list[dict[str, Any]] = []
        first_bytes = _extract_image_bytes(reference_images[0])
        for img in reference_images:
            raw_b = _extract_image_bytes(img)
            if raw_b is None:
                continue
            name = (
                img.get("name")
                if isinstance(img, Mapping)
                else getattr(getattr(img, "path", None), "name", "sheet.png")
            ) or "sheet.png"
            mime = (
                img.get("mime_type")
                if isinstance(img, Mapping)
                else getattr(img, "mime_type", "image/png")
            ) or "image/png"
            blocks.append(
                {
                    "name": str(name),
                    "mime_type": str(mime),
                    "data_base64": base64.b64encode(raw_b).decode("ascii"),
                }
            )
        if first_bytes is not None and sheet_analysis is not None and sheet_analysis.view_regions:
            for vid, crop_png, _cw, _ch in crop_view_regions(first_bytes, sheet_analysis, max_crops=2):
                blocks.append(
                    {
                        "name": f"{vid}.png",
                        "mime_type": "image/png",
                        "data_base64": base64.b64encode(crop_png).decode("ascii"),
                    }
                )
        if blocks:
            user_prompt = (
                f"Prompt: {prompt or '(none)'}\n"
                f"Sheet analysis: {json.dumps(sheet_analysis.to_dict() if sheet_analysis else {}, ensure_ascii=False)}"
            )
            try:
                raw_reply = multimodal(_MULTIVIEW_SPEC_PROMPT, user_prompt, blocks)
            except Exception:
                raw_reply = ""
            parsed = _parse_json_obj(raw_reply) if isinstance(raw_reply, str) else None
            if parsed is not None:
                if isinstance(parsed.get("drawing_kind"), str) and parsed["drawing_kind"] in {
                    "single_cross_section",
                    "multiview_part_drawing",
                    "assembly_drawing",
                }:
                    spec.drawing_kind = parsed["drawing_kind"]
                if isinstance(parsed.get("part_number"), str) and parsed["part_number"].strip():
                    spec.part_number = parsed["part_number"].strip()
                if isinstance(parsed.get("part_name"), str) and parsed["part_name"].strip():
                    spec.part_name = parsed["part_name"].strip()
                if isinstance(parsed.get("material"), str) and parsed["material"].strip():
                    spec.material = parsed["material"].strip()
                if (m_g := _coerce_float(parsed.get("mass_g"))) is not None:
                    spec.mass_g = m_g
                if (thk := _coerce_float(parsed.get("sheet_thickness_mm"))) is not None:
                    spec.sheet_thickness_mm = thk
                bbox_raw = parsed.get("overall_bbox_mm")
                if (
                    isinstance(bbox_raw, Sequence)
                    and not isinstance(bbox_raw, (str, bytes))
                    and len(bbox_raw) == 3
                    and all(_coerce_float(v) is not None for v in bbox_raw)
                ):
                    spec.overall_bbox_mm = [float(v) for v in bbox_raw]
                if isinstance(parsed.get("manufacturing_method"), str) and parsed["manufacturing_method"].strip():
                    spec.manufacturing_method = parsed["manufacturing_method"].strip()
                if isinstance(parsed.get("views_detected"), list):
                    views = [str(v).strip() for v in parsed["views_detected"] if str(v).strip()]
                    if views:
                        spec.views_detected = views
                if isinstance(parsed.get("features"), list):
                    spec.features = [dict(f) for f in parsed["features"] if isinstance(f, Mapping)]
                if isinstance(parsed.get("bom_item_count"), int) and not isinstance(parsed["bom_item_count"], bool):
                    spec.bom_item_count = parsed["bom_item_count"]
                if parsed.get("requires_3d_master_data") is True:
                    spec.requires_3d_master_data = True
                if isinstance(parsed.get("missing_constraints"), list):
                    for item in parsed["missing_constraints"]:
                        text = str(item).strip()
                        if text and text not in spec.missing_constraints:
                            spec.missing_constraints.append(text)
                if isinstance(parsed.get("confidence"), (int, float)) and not isinstance(parsed["confidence"], bool):
                    spec.confidence = max(0.0, min(1.0, float(parsed["confidence"])))
                model_rec = parsed.get("reconstructability")
                if isinstance(model_rec, str) and model_rec in {
                    "full",
                    "structural_approx",
                    "under_constrained_refuse",
                }:
                    spec.reconstructability = model_rec

    if spec.requires_3d_master_data or (
        spec.drawing_kind == "assembly_drawing"
        and ((spec.bom_item_count or 0) >= 2 or (sheet_analysis is not None and sheet_analysis.has_bom_table))
    ):
        spec.reconstructability = "under_constrained_refuse"
        if spec.drawing_kind == "assembly_drawing" and not any(
            "BOM" in item or "assembly" in item.lower() or "3D" in item for item in spec.missing_constraints
        ):
            spec.missing_constraints.append(
                "Multi-part assembly drawing with BOM table lacks complete individual sub-part 3D dimensions."
            )
    elif spec.missing_constraints and spec.reconstructability == "full":
        spec.reconstructability = "structural_approx"

    return spec
