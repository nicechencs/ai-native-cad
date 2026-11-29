"""Quantitative multi-view silhouette comparison for 2D-to-3D projection verification."""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from statistics import median
from typing import Any

from .contracts import TriVerdict, VerificationCheck, VerificationLayer

CANONICAL_VIEW_KEYS: tuple[str, ...] = ("front", "top", "right", "bottom", "left", "iso")
_L2_LAYER: VerificationLayer = "L2_interfaces_constraints"
_CHECK_CODE = "L2_MULTIVIEW_PROJECTION"


@dataclass(frozen=True)
class SilhouetteMetrics:
    """Normalized 2D silhouette statistics extracted from one projection image."""

    width: int
    height: int
    bbox_norm: tuple[float, float, float, float]
    aspect_ratio: float
    occupancy: float
    centroid_norm: tuple[float, float]


def _load_pil_image() -> Any | None:
    try:
        from PIL import Image  # type: ignore[import-not-found]
    except ImportError:
        return None
    return Image


def _corner_samples(width: int, height: int, values: list[Any]) -> list[Any]:
    coords = (
        (0, 0),
        (width - 1, 0),
        (0, height - 1),
        (width - 1, height - 1),
    )
    return [values[y * width + x] for x, y in coords]


def _foreground_indices(img: Any, *, white_threshold: int) -> tuple[int, int, list[int]]:
    width, height = img.size
    if width <= 0 or height <= 0:
        return width, height, []

    if "A" in img.getbands():
        rgba = img.convert("RGBA")
        alphas = [px[3] for px in rgba.getdata()]
        corner_alphas = _corner_samples(width, height, alphas)
        if median(corner_alphas) < 16:
            return width, height, [idx for idx, alpha in enumerate(alphas) if alpha >= 16]

    gray = img.convert("L")
    lumas = list(gray.getdata())
    bg_luma = float(median(_corner_samples(width, height, lumas)))

    if bg_luma >= 128.0:
        cutoff = float(white_threshold) if bg_luma >= float(white_threshold) else max(0.0, bg_luma - 18.0)
        return width, height, [idx for idx, px in enumerate(lumas) if px < cutoff]

    dark_margin = float(max(0, 255 - white_threshold))
    cutoff = dark_margin if bg_luma <= dark_margin else min(255.0, bg_luma + 18.0)
    return width, height, [idx for idx, px in enumerate(lumas) if px > cutoff]


def extract_silhouette_metrics(
    image_path: Path,
    *,
    white_threshold: int = 242,
) -> SilhouetteMetrics | None:
    """Extract normalized silhouette bounding box, aspect ratio, occupancy, and centroid.

    Automatically detects light-background CAD drawing sheets vs dark-background
    rendered PNGs by sampling corner pixels to determine background polarity.
    Returns ``None`` when Pillow is unavailable, the file cannot be read, or no
    foreground silhouette pixels exist.
    """
    image_cls = _load_pil_image()
    if image_cls is None:
        return None
    path = Path(image_path)
    if not path.is_file():
        return None

    try:
        with image_cls.open(path) as opened:
            width, height, fg = _foreground_indices(opened, white_threshold=white_threshold)
    except OSError:
        return None

    if width <= 0 or height <= 0 or not fg:
        return None

    min_x = width
    max_x = -1
    min_y = height
    max_y = -1
    sum_x = 0
    sum_y = 0

    for idx in fg:
        x = idx % width
        y = idx // width
        if x < min_x:
            min_x = x
        if x > max_x:
            max_x = x
        if y < min_y:
            min_y = y
        if y > max_y:
            max_y = y
        sum_x += x
        sum_y += y

    bbox_w = max(1, max_x - min_x + 1)
    bbox_h = max(1, max_y - min_y + 1)
    count = len(fg)
    occupancy = min(1.0, count / float(bbox_w * bbox_h))
    centroid_x = ((sum_x / count) + 0.5) / float(width)
    centroid_y = ((sum_y / count) + 0.5) / float(height)

    return SilhouetteMetrics(
        width=width,
        height=height,
        bbox_norm=(
            min_x / float(width),
            min_y / float(height),
            (max_x + 1) / float(width),
            (max_y + 1) / float(height),
        ),
        aspect_ratio=bbox_w / float(bbox_h),
        occupancy=occupancy,
        centroid_norm=(centroid_x, centroid_y),
    )


def _normalize_view_map(views: Mapping[str, Path]) -> dict[str, Path]:
    normalized: dict[str, Path] = {}
    for key, value in views.items():
        norm_key = str(key).strip().lower()
        if norm_key in CANONICAL_VIEW_KEYS:
            normalized[norm_key] = Path(value)
    return normalized


def verify_multiview_projections(
    reference_views: Mapping[str, Path],
    rendered_views: Mapping[str, Path],
    *,
    aspect_ratio_tolerance: float = 0.25,
    occupancy_tolerance: float = 0.35,
) -> VerificationCheck:
    """Compare orthographic/isometric reference views against rendered 3D projections."""
    if _load_pil_image() is None:
        return VerificationCheck(
            code=_CHECK_CODE,
            layer=_L2_LAYER,
            status="UNKNOWN",
            message="Pillow (PIL) is unavailable; multi-view projection comparison did not run.",
            evidence={
                "reason": "pillow_unavailable",
                "comparable_views": 0,
            },
        )

    ref_map = _normalize_view_map(reference_views)
    ren_map = _normalize_view_map(rendered_views)
    shared_keys = [key for key in CANONICAL_VIEW_KEYS if key in ref_map and key in ren_map]

    compared: dict[str, dict[str, Any]] = {}
    skipped: list[dict[str, str]] = []
    mismatches: list[str] = []

    for view_key in shared_keys:
        ref_metrics = extract_silhouette_metrics(ref_map[view_key])
        ren_metrics = extract_silhouette_metrics(ren_map[view_key])
        if ref_metrics is None or ren_metrics is None:
            skipped.append(
                {
                    "view": view_key,
                    "reason": (
                        "empty_or_unreadable_reference"
                        if ref_metrics is None
                        else "empty_or_unreadable_rendered"
                    ),
                }
            )
            continue

        aspect_delta = abs(ref_metrics.aspect_ratio - ren_metrics.aspect_ratio) / max(
            ref_metrics.aspect_ratio,
            ren_metrics.aspect_ratio,
            1e-6,
        )
        occupancy_delta = abs(ref_metrics.occupancy - ren_metrics.occupancy)
        view_passed = (
            aspect_delta <= aspect_ratio_tolerance
            and occupancy_delta <= occupancy_tolerance
        )

        compared[view_key] = {
            "passed": view_passed,
            "ref_aspect_ratio": round(ref_metrics.aspect_ratio, 4),
            "ren_aspect_ratio": round(ren_metrics.aspect_ratio, 4),
            "aspect_delta": round(aspect_delta, 4),
            "ref_occupancy": round(ref_metrics.occupancy, 4),
            "ren_occupancy": round(ren_metrics.occupancy, 4),
            "occupancy_delta": round(occupancy_delta, 4),
            "ref_bbox_norm": [round(v, 4) for v in ref_metrics.bbox_norm],
            "ren_bbox_norm": [round(v, 4) for v in ren_metrics.bbox_norm],
            "ref_centroid_norm": [round(v, 4) for v in ref_metrics.centroid_norm],
            "ren_centroid_norm": [round(v, 4) for v in ren_metrics.centroid_norm],
        }

        if not view_passed:
            mismatches.append(
                f"{view_key}: aspect_delta={aspect_delta:.3f} "
                f"(ref={ref_metrics.aspect_ratio:.3f}, ren={ren_metrics.aspect_ratio:.3f}, "
                f"tol={aspect_ratio_tolerance:.3f}), occupancy_delta={occupancy_delta:.3f} "
                f"(ref={ref_metrics.occupancy:.3f}, ren={ren_metrics.occupancy:.3f}, "
                f"tol={occupancy_tolerance:.3f})"
            )

    if not compared:
        return VerificationCheck(
            code=_CHECK_CODE,
            layer=_L2_LAYER,
            status="UNKNOWN",
            message=(
                "No comparable multi-view projection pairs found between reference and rendered views."
            ),
            evidence={
                "shared_view_keys": shared_keys,
                "skipped_views": skipped,
                "comparable_views": 0,
            },
        )

    status: TriVerdict = "FAIL" if mismatches else "PASS"
    if mismatches:
        remediation = (
            "Adjust flange lengths, bend angles, or datum plane orientation so rendered projections "
            "match reference aspect ratios and silhouette fill."
        )
        message = (
            f"Multi-view silhouette mismatch across {len(mismatches)}/{len(compared)} view(s): "
            + "; ".join(mismatches)
            + f". Remediation: {remediation}"
        )
        evidence: dict[str, Any] = {
            "comparable_views": len(compared),
            "aspect_ratio_tolerance": aspect_ratio_tolerance,
            "occupancy_tolerance": occupancy_tolerance,
            "views": compared,
            "skipped_views": skipped,
            "mismatches": mismatches,
            "remediation": remediation,
        }
    else:
        message = (
            f"All {len(compared)} comparable multi-view projection(s) match within "
            f"aspect_ratio_tolerance={aspect_ratio_tolerance:.2f} and "
            f"occupancy_tolerance={occupancy_tolerance:.2f}."
        )
        evidence = {
            "comparable_views": len(compared),
            "aspect_ratio_tolerance": aspect_ratio_tolerance,
            "occupancy_tolerance": occupancy_tolerance,
            "views": compared,
            "skipped_views": skipped,
        }

    return VerificationCheck(
        code=_CHECK_CODE,
        layer=_L2_LAYER,
        status=status,
        message=message,
        evidence=evidence,
    )


@dataclass(frozen=True)
class DimensionTarget:
    """Annotated engineering-drawing dimension compared against a 3D measurement."""

    label: str
    expected_mm: float
    measured_mm: float
    tolerance_mm: float = 0.2


def audit_part_dimensions(
    targets: Sequence[DimensionTarget],
    *,
    mass_expected_g: float | None = None,
    mass_measured_g: float | None = None,
    mass_tolerance_pct: float = 5.0,
) -> VerificationCheck:
    """Audit all annotated drawing dimensions and optional part mass quantitatively."""
    if not targets and (mass_expected_g is None or mass_measured_g is None):
        return VerificationCheck(
            code="L2_DIMENSION_AUDIT",
            layer="L2_interfaces_constraints",
            status="UNKNOWN",
            message="No annotated dimension targets supplied for audit.",
            evidence={"checked_count": 0, "failed": []},
        )

    dim_records: list[dict[str, Any]] = []
    failed: list[str] = []
    max_abs_error_mm = 0.0

    for target in targets:
        delta_mm = float(target.measured_mm) - float(target.expected_mm)
        abs_error_mm = abs(delta_mm)
        max_abs_error_mm = max(max_abs_error_mm, abs_error_mm)
        passed = abs_error_mm <= float(target.tolerance_mm)
        if not passed:
            failed.append(
                f"{target.label} (expected={target.expected_mm:.3f}mm, "
                f"measured={target.measured_mm:.3f}mm, tol={target.tolerance_mm:.3f}mm)"
            )
        dim_records.append(
            {
                "label": target.label,
                "expected_mm": round(float(target.expected_mm), 4),
                "measured_mm": round(float(target.measured_mm), 4),
                "delta_mm": round(delta_mm, 4),
                "tolerance_mm": round(float(target.tolerance_mm), 4),
                "passed": passed,
            }
        )

    mass_evidence: dict[str, Any] | None = None
    if mass_expected_g is not None and mass_measured_g is not None:
        exp_g = float(mass_expected_g)
        meas_g = float(mass_measured_g)
        err_pct = 0.0 if exp_g <= 0.0 else abs(meas_g - exp_g) / exp_g * 100.0
        mass_passed = exp_g > 0.0 and err_pct <= float(mass_tolerance_pct)
        if not mass_passed:
            failed.append(
                f"mass_g (expected={exp_g:.3f}g, measured={meas_g:.3f}g, "
                f"err={err_pct:.2f}% > {mass_tolerance_pct:.2f}%)"
            )
        mass_evidence = {
            "expected_g": round(exp_g, 4),
            "measured_g": round(meas_g, 4),
            "delta_g": round(meas_g - exp_g, 4),
            "error_pct": round(err_pct, 3),
            "tolerance_pct": float(mass_tolerance_pct),
            "passed": mass_passed,
        }

    status: TriVerdict = "PASS" if not failed else "FAIL"
    message = (
        f"All {len(dim_records)} dimensions passed (max |delta|={max_abs_error_mm:.4f} mm)."
        if status == "PASS"
        else f"Dimension audit failed on {len(failed)} item(s): {'; '.join(failed[:5])}."
    )
    evidence: dict[str, Any] = {
        "checked_count": len(dim_records),
        "max_abs_error_mm": round(max_abs_error_mm, 4),
        "dimensions": dim_records,
        "failed": failed,
    }
    if mass_evidence is not None:
        evidence["mass"] = mass_evidence
    return VerificationCheck(
        code="L2_DIMENSION_AUDIT",
        layer="L2_interfaces_constraints",
        status=status,
        message=message,
        evidence=evidence,
    )
