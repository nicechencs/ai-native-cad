"""Staged multi-view PDF reconstruction orchestrator and closed-loop auditor.

Coordinates:
1. Exact 2D PDF vector extraction + multi-view classification + SHX/OCR crops
2. BOM parsing & Note-2 placeholder resolution via ``bom_resolver``
3. Structured 4-stage CAD reconstruction planning
4. Iterative closed-loop audit (HLR-to-PDF vector diff + STEP B-Rep metrology
   + DFM findings -> ``DrawingDiffBundle`` & prioritized repair prompts).
"""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .bom_resolver import BomResolutionReport, parse_bom_text, resolve_bom_items
from .contracts import VerificationCheck
from .drawing_diff_bridge import build_drawing_diff_bundle
from .geometry_audit import (
    audit_step_bbox_and_holes,
    compare_hlr_to_pdf_vectors,
    parse_hlr_svg_segments,
)
from .pdf_vector_extract import PdfVectorDocument, extract_pdf_vector_document
from .pdf_view_classifier import (
    AnnotationCropRegion,
    ClassifiedPdfView,
    ClassifiedSheetLayout,
    classify_pdf_views,
)

RECONSTRUCTION_STAGES: tuple[str, ...] = (
    "envelope_and_datums",
    "primary_solid_or_sheet_metal_with_draft",
    "holes_ribs_chamfers_fillets",
    "bom_components_and_mates",
)

_ORTHO_AUDIT_ROLES: tuple[str, ...] = ("front", "top", "bottom", "right", "left")


def _dedup_norm_roles(roles: Sequence[str]) -> list[str]:
    seen: set[str] = set()
    out: list[str] = []
    for role in roles:
        norm = str(role).strip().lower()
        if norm and norm not in seen:
            seen.add(norm)
            out.append(norm)
    return out


@dataclass(frozen=True, slots=True)
class MultiViewStagePlan:
    """Four-stage CAD reconstruction plan prepared from a multi-view PDF sheet."""

    part_name: str
    vector_doc: PdfVectorDocument
    layout: ClassifiedSheetLayout
    stages: tuple[str, ...]
    stage_details: tuple[dict[str, Any], ...]
    extracted_notes: str
    extracted_bom_text: str
    bom_report: BomResolutionReport | None
    detected_hole_diameters_mm: tuple[float, ...]
    ocr_texts_by_region: dict[str, str]
    required_views: tuple[str, ...] = ()
    required_hole_diameters_mm: tuple[float, ...] = ()

    @property
    def views_by_role(self) -> dict[str, ClassifiedPdfView]:
        mapped: dict[str, ClassifiedPdfView] = {}
        for view in self.layout.views:
            if view.role not in mapped:
                mapped[view.role] = view
        return mapped

    def to_dict(self) -> dict[str, Any]:
        return {
            "part_name": self.part_name,
            "stages": list(self.stages),
            "stage_details": list(self.stage_details),
            "layout": self.layout.to_digest_dict(),
            "detected_hole_diameters_mm": list(self.detected_hole_diameters_mm),
            "required_views": list(self.required_views),
            "required_hole_diameters_mm": list(self.required_hole_diameters_mm),
            "extracted_notes": self.extracted_notes,
            "extracted_bom_text": self.extracted_bom_text,
            "bom_report": self.bom_report.to_dict() if self.bom_report is not None else None,
            "ocr_texts_by_region": dict(self.ocr_texts_by_region),
        }


@dataclass(frozen=True, slots=True)
class MultiViewAuditResult:
    """Closed-loop audit output across 2D HLR views, 3D STEP metrology, and DFM."""

    passed: bool
    view_checks: tuple[VerificationCheck, ...]
    dimension_audit: VerificationCheck | None
    diff_bundle: dict[str, Any]
    repair_prompts: tuple[str, ...]

    def to_dict(self) -> dict[str, Any]:
        return {
            "passed": self.passed,
            "diff_bundle": self.diff_bundle,
            "repair_prompts": list(self.repair_prompts),
        }


class MultiViewReconstructionOrchestrator:
    """Orchestrates staged 2D-PDF -> 3D-CAD planning and HLR/STEP closed-loop auditing."""

    def prepare_from_pdf(
        self,
        pdf_source: Path | bytes,
        *,
        drawing_scale: float = 1.0,
        drawing_notes: str = "",
        bom_text: str = "",
        ocr_reader: Callable[[AnnotationCropRegion, bytes | Path], str] | None = None,
        part_name: str = "part",
    ) -> MultiViewStagePlan:
        """Extract PDF vectors, classify views, run optional SHX OCR crops, and build the 4-stage plan."""
        vec_doc = extract_pdf_vector_document(pdf_source, drawing_scale=drawing_scale)
        if vec_doc is None:
            raise ValueError("Unable to extract vector geometry from PDF source.")

        layout = classify_pdf_views(vec_doc)

        ocr_texts_by_region: dict[str, str] = {}
        ocr_notes: list[str] = []
        ocr_bom: list[str] = []
        ocr_dims: list[str] = []
        if ocr_reader is not None:
            for region in layout.annotation_regions:
                text = str(ocr_reader(region, pdf_source) or "").strip()
                if not text:
                    continue
                ocr_texts_by_region[region.region_id] = text
                if region.kind in ("notes_block", "title_block"):
                    ocr_notes.append(text)
                elif region.kind == "bom_table":
                    ocr_bom.append(text)
                elif region.kind == "view_dimensions":
                    ocr_dims.append(f"[{region.region_id}] {text}")

        combined_notes = "\n".join(part for part in (drawing_notes.strip(), *ocr_notes, *ocr_dims) if part)
        combined_bom = "\n".join(part for part in (bom_text.strip(), *ocr_bom) if part)

        bom_report: BomResolutionReport | None = None
        if combined_bom:
            parsed_items = parse_bom_text(combined_bom)
            if parsed_items:
                bom_report = resolve_bom_items(parsed_items, drawing_notes=combined_notes)

        classified_roles = {v.role for v in layout.views}
        required_views = tuple(role for role in _ORTHO_AUDIT_ROLES if role in classified_roles)
        if not required_views:
            required_views = ("front",)

        hole_dias = tuple(sorted({round(c.diameter_mm, 3) for c in vec_doc.circles}))
        stage_details = _build_stage_details(
            layout=layout,
            hole_diameters_mm=hole_dias,
            bom_report=bom_report,
            notes=combined_notes,
        )

        return MultiViewStagePlan(
            part_name=part_name,
            vector_doc=vec_doc,
            layout=layout,
            stages=RECONSTRUCTION_STAGES,
            stage_details=stage_details,
            extracted_notes=combined_notes,
            extracted_bom_text=combined_bom,
            bom_report=bom_report,
            detected_hole_diameters_mm=hole_dias,
            ocr_texts_by_region=ocr_texts_by_region,
            required_views=required_views,
            required_hole_diameters_mm=hole_dias,
        )

    def audit_iteration(
        self,
        stage_plan: MultiViewStagePlan,
        *,
        hlr_svg_by_view: Mapping[str, Path | str],
        step_path: Path | None = None,
        expected_bbox_mm: tuple[float | None, float | None, float | None] | None = None,
        expected_hole_diameters_mm: Sequence[float] = (),
        dfm_findings: Sequence[Mapping[str, Any]] = (),
        hlr_tolerance: float = 0.08,
        required_views: Sequence[str] | None = None,
        dfm_checked: bool | None = None,
        dfm_checked_domains: Sequence[str] = (),
        require_dfm: bool = False,
    ) -> MultiViewAuditResult:
        """Compare 3D HLR SVGs and STEP B-Rep geometry against the classified PDF layout."""
        norm_hlr: dict[str, Path | str] = {
            str(k).strip().lower(): v for k, v in hlr_svg_by_view.items()
        }
        views_by_role = stage_plan.views_by_role

        if required_views is not None:
            effective_required_views = _dedup_norm_roles(required_views)
        elif stage_plan.required_views:
            effective_required_views = _dedup_norm_roles(stage_plan.required_views)
        else:
            effective_required_views = _dedup_norm_roles(
                [role for role in _ORTHO_AUDIT_ROLES if role in views_by_role]
            )

        audit_roles = list(effective_required_views)
        seen_roles = set(audit_roles)
        for role in _ORTHO_AUDIT_ROLES:
            if role not in seen_roles and role in views_by_role and role in norm_hlr:
                seen_roles.add(role)
                audit_roles.append(role)

        view_checks: list[VerificationCheck] = []
        for role in audit_roles:
            pdf_view = views_by_role.get(role)
            svg_src = norm_hlr.get(role)
            if pdf_view is None or svg_src is None:
                missing_parts = []
                if pdf_view is None:
                    missing_parts.append("PDF view")
                if svg_src is None:
                    missing_parts.append("HLR SVG projection")
                view_checks.append(
                    VerificationCheck(
                        code="L2_HLR_VECTOR_DIFF",
                        layer="L2_interfaces_constraints",
                        status="UNKNOWN",
                        message=f"Missing {' and '.join(missing_parts)} for required view `{role}`.",
                        evidence={
                            "view": role,
                            "pdf_segment_count": len(pdf_view.visible_segments) if pdf_view else 0,
                            "hlr_segment_count": 0,
                            "missing_evidence": True,
                            "remediation": f"Supply HLR SVG projection for required view `{role}`.",
                        },
                    )
                )
                continue
            hlr_segs = parse_hlr_svg_segments(svg_src)
            chk = compare_hlr_to_pdf_vectors(
                pdf_view.visible_segments,
                hlr_segs,
                view_name=role,
                tolerance=hlr_tolerance,
            )
            view_checks.append(chk)

        missing_views = [
            role
            for role in effective_required_views
            if views_by_role.get(role) is None or norm_hlr.get(role) is None
        ]

        has_expected_dims = (
            expected_bbox_mm is not None and any(v is not None for v in expected_bbox_mm)
        ) or bool(expected_hole_diameters_mm)

        dim_chk: VerificationCheck | None = None
        if step_path is not None:
            dim_chk = audit_step_bbox_and_holes(
                Path(step_path),
                expected_bbox_size_mm=expected_bbox_mm,
                expected_hole_diameters_mm=expected_hole_diameters_mm,
            )
            dims_ok = dim_chk.status == "PASS" if has_expected_dims else dim_chk.status != "FAIL"
        elif has_expected_dims:
            dim_chk = VerificationCheck(
                code="L2_PART_DIMENSIONS",
                layer="L2_interfaces_constraints",
                status="UNKNOWN",
                message="Expected dimensions were specified, but no STEP B-Rep artifact was provided.",
                evidence={
                    "checked_count": 0,
                    "dimensions": [],
                    "failed": [],
                    "missing_step": True,
                },
            )
            dims_ok = False
        else:
            dims_ok = True

        has_dfm_error = any(str(f.get("severity") or "").strip().lower() == "error" for f in dfm_findings)
        if has_dfm_error:
            dfm_status = "FAIL"
        elif dfm_checked is not True and not dfm_checked_domains and not dfm_findings:
            dfm_status = "UNKNOWN"
        else:
            dfm_status = "PASS"

        views_ok = bool(view_checks) and all(chk.status == "PASS" for chk in view_checks)
        passed = views_ok and dims_ok and not has_dfm_error and (not require_dfm or dfm_status == "PASS")

        if (
            any(chk.status == "FAIL" for chk in view_checks)
            or (dim_chk is not None and dim_chk.status == "FAIL")
            or has_dfm_error
        ):
            overall_status = "FAIL"
        elif passed:
            overall_status = "PASS"
        else:
            overall_status = "UNKNOWN"

        diff_bundle = build_drawing_diff_bundle(
            stage_plan.part_name,
            view_diffs=view_checks,
            dimension_audit=dim_chk,
            dfm_findings=dfm_findings,
            required_views=effective_required_views,
            missing_views=missing_views,
            overall_status=overall_status,
            dfm_checked=dfm_checked,
            dfm_checked_domains=dfm_checked_domains,
            dfm_status=dfm_status,
        )

        repair_prompts = _build_repair_prompts(
            view_checks=view_checks,
            dim_chk=dim_chk,
            dfm_findings=dfm_findings,
            views_by_role=views_by_role,
            norm_hlr=norm_hlr,
            missing_views=missing_views,
            missing_step_artifact=(step_path is None and has_expected_dims),
        )

        return MultiViewAuditResult(
            passed=passed,
            view_checks=tuple(view_checks),
            dimension_audit=dim_chk,
            diff_bundle=diff_bundle,
            repair_prompts=tuple(repair_prompts),
        )


def _build_stage_details(
    *,
    layout: ClassifiedSheetLayout,
    hole_diameters_mm: tuple[float, ...],
    bom_report: BomResolutionReport | None,
    notes: str,
) -> tuple[dict[str, Any], ...]:
    ortho_views = [
        {
            "view_id": v.view_id,
            "role": v.role,
            "width_mm": round(v.width_mm, 3),
            "height_mm": round(v.height_mm, 3),
        }
        for v in layout.views
        if v.role in _ORTHO_AUDIT_ROLES
    ]
    bom_summary = (
        {
            "requires_3d_master_data": bom_report.requires_3d_master_data,
            "standard_count": bom_report.standard_count,
            "sheet_metal_count": bom_report.sheet_metal_count,
            "placeholder_count": bom_report.placeholder_count,
        }
        if bom_report is not None
        else None
    )
    return (
        {
            "stage": RECONSTRUCTION_STAGES[0],
            "projection_system": layout.projection_system,
            "orthographic_views": ortho_views,
        },
        {
            "stage": RECONSTRUCTION_STAGES[1],
            "view_count": len(ortho_views),
            "has_notes": bool(notes),
        },
        {
            "stage": RECONSTRUCTION_STAGES[2],
            "detected_hole_diameters_mm": list(hole_diameters_mm),
        },
        {
            "stage": RECONSTRUCTION_STAGES[3],
            "bom_summary": bom_summary,
        },
    )


def _build_repair_prompts(
    *,
    view_checks: Sequence[VerificationCheck],
    dim_chk: VerificationCheck | None,
    dfm_findings: Sequence[Mapping[str, Any]],
    views_by_role: Mapping[str, ClassifiedPdfView],
    norm_hlr: Mapping[str, Path | str],
    missing_views: Sequence[str] = (),
    missing_step_artifact: bool = False,
) -> list[str]:
    prompts: list[str] = []

    if dim_chk is not None and dim_chk.status == "FAIL":
        prompts.append(f"[STEP_DIMENSION_FAIL] {dim_chk.message}")
    elif missing_step_artifact:
        prompts.append(
            "[MISSING_STEP_ARTIFACT] Expected dimensions were specified, but no STEP B-Rep artifact was provided."
        )

    failed_views = [chk for chk in view_checks if chk.status != "PASS"]
    failed_views.sort(
        key=lambda c: float(c.evidence.get("mean_chamfer_error") or 999.0),
        reverse=True,
    )
    for chk in failed_views:
        view_name = str(chk.evidence.get("view") or "unknown")
        remediation = str(chk.evidence.get("remediation") or chk.message)
        prompts.append(f"[VIEW_DIFF_{chk.status}:{view_name}] {remediation}")

    if missing_views:
        prompts.append(
            f"[MISSING_HLR_VIEWS] Supply HLR SVG projections for required PDF views: {', '.join(missing_views)}."
        )
    elif not view_checks:
        missing = [r for r in _ORTHO_AUDIT_ROLES if r in views_by_role and r not in norm_hlr]
        if missing:
            prompts.append(
                f"[MISSING_HLR_VIEWS] Supply HLR SVG projections for matched PDF views: {', '.join(missing)}."
            )
        else:
            prompts.append("[NO_COMPARABLE_VIEWS] No orthographic PDF-to-HLR view pairs were matched.")

    ordered_dfm = sorted(
        dfm_findings,
        key=lambda f: 0 if str(f.get("severity") or "").lower() == "error" else 1,
    )
    for finding in ordered_dfm:
        sev = str(finding.get("severity") or "warning").upper()
        code = str(finding.get("code") or "DFM")
        msg = str(finding.get("message") or "").strip()
        if msg or code:
            prompts.append(f"[DFM_{sev}:{code}] {msg}")

    return prompts
