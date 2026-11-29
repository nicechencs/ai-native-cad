"""Bridge from 2D HLR-to-PDF and 3D STEP metrology checks to Studio UI diff bundles.

Emits a versioned JSON-serializable ``DrawingDiffBundle`` payload consumed by
the Studio UI / agent diagnostic stream without coupling UI code to Python
verification internals.
"""

from __future__ import annotations

import math
from collections.abc import Mapping, Sequence
from typing import Any

from .contracts import VALID_TRI_VERDICTS, VerificationCheck

DRAWING_DIFF_SCHEMA_VERSION = 1

_VALID_SEVERITIES = ("info", "warning", "error")


def _opt_float(value: Any) -> float | None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    f = float(value)
    return f if math.isfinite(f) else None


def _opt_int(value: Any, default: int = 0) -> int:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return default
    f = float(value)
    return int(f) if math.isfinite(f) else default


def _norm_tri_verdict(value: Any, default: str = "UNKNOWN") -> str:
    text = str(value or "").strip().upper()
    return text if text in VALID_TRI_VERDICTS else default


def _dedup_names(values: Sequence[str]) -> list[str]:
    seen: set[str] = set()
    out: list[str] = []
    for item in values:
        name = str(item).strip().lower()
        if name and name not in seen:
            seen.add(name)
            out.append(name)
    return out


def _view_entry_from_check(check: VerificationCheck) -> dict[str, Any]:
    ev = check.evidence if isinstance(check.evidence, Mapping) else {}
    view_name = str(ev.get("view") or ev.get("view_name") or "unknown")
    status = _norm_tri_verdict(check.status)
    remediation = ev.get("remediation")
    if remediation is None:
        remediation = "" if status == "PASS" else str(check.message or "")
    return {
        "view_name": view_name,
        "status": status,
        "mean_chamfer_error": _opt_float(ev.get("mean_chamfer_error")),
        "p95_hausdorff_error": _opt_float(ev.get("p95_hausdorff_error")),
        "aspect_delta": _opt_float(ev.get("aspect_delta")),
        "pdf_segment_count": max(0, _opt_int(ev.get("pdf_segment_count"), 0)),
        "hlr_segment_count": max(0, _opt_int(ev.get("hlr_segment_count"), 0)),
        "missing_evidence": bool(ev.get("missing_evidence", False)),
        "remediation": str(remediation),
    }


def _normalize_dimension_entry(item: Mapping[str, Any]) -> dict[str, Any]:
    label = str(item.get("label") or item.get("id") or "").strip() or "dimension"
    dim_id = str(item.get("id") or label).strip() or label
    expected_mm = _opt_float(item.get("expected_mm"))
    measured_mm = _opt_float(item.get("measured_mm"))
    tolerance_mm = _opt_float(item.get("tolerance_mm"))
    abs_error_mm = _opt_float(item.get("abs_error_mm"))
    if abs_error_mm is None and expected_mm is not None and measured_mm is not None:
        abs_error_mm = round(abs(measured_mm - expected_mm), 4)
    return {
        "id": dim_id,
        "label": label,
        "expected_mm": 0.0 if expected_mm is None else expected_mm,
        "measured_mm": 0.0 if measured_mm is None else measured_mm,
        "tolerance_mm": 0.0 if tolerance_mm is None else max(0.0, tolerance_mm),
        "abs_error_mm": 0.0 if abs_error_mm is None else max(0.0, abs_error_mm),
        "passed": bool(item.get("passed", False)),
    }


def _dimension_audit_payload(check: VerificationCheck | None) -> dict[str, Any]:
    if check is None:
        return {
            "status": "UNKNOWN",
            "code": "L2_PART_DIMENSIONS",
            "message": "",
            "checked_count": 0,
            "max_abs_error_mm": None,
            "dimensions": [],
            "failed": [],
            "missing_step": True,
        }
    ev = dict(check.evidence) if isinstance(check.evidence, Mapping) else {}
    raw_dims = ev.get("dimensions") or ()
    norm_dims = [
        _normalize_dimension_entry(item)
        for item in raw_dims
        if isinstance(item, Mapping)
    ]
    raw_max_err = _opt_float(ev.get("max_abs_error_mm"))
    payload: dict[str, Any] = {
        "status": _norm_tri_verdict(check.status),
        "code": str(check.code or "L2_PART_DIMENSIONS"),
        "message": str(check.message or ""),
        "checked_count": max(0, _opt_int(ev.get("checked_count"), len(norm_dims))),
        "max_abs_error_mm": None if raw_max_err is None else max(0.0, raw_max_err),
        "dimensions": norm_dims,
        "failed": [str(item) for item in (ev.get("failed") or ())],
        "missing_step": bool(ev.get("missing_step", False)),
    }
    if "mass" in ev and (isinstance(ev["mass"], Mapping) or ev["mass"] is None or _opt_float(ev["mass"]) is not None):
        payload["mass"] = dict(ev["mass"]) if isinstance(ev["mass"], Mapping) else _opt_float(ev["mass"])
    return payload


def _normalize_dfm_finding(finding: Mapping[str, Any]) -> dict[str, Any]:
    code = str(finding.get("code") or "").strip() or "DFM"
    raw_sev = str(finding.get("severity") or "warning").strip().lower()
    if raw_sev in _VALID_SEVERITIES:
        severity = raw_sev
    elif raw_sev in ("warn",):
        severity = "warning"
    elif raw_sev in ("err", "fatal", "critical"):
        severity = "error"
    else:
        severity = "warning"
    return {
        "code": code,
        "severity": severity,
        "message": str(finding.get("message") or ""),
    }


def _resolve_dfm_status(
    norm_findings: Sequence[Mapping[str, Any]],
    *,
    dfm_checked: bool | None,
    dfm_checked_domains: Sequence[str],
    dfm_status: str | None,
) -> str:
    if dfm_status is not None and str(dfm_status).strip().upper() in VALID_TRI_VERDICTS:
        return str(dfm_status).strip().upper()
    if any(f["severity"] == "error" for f in norm_findings):
        return "FAIL"
    if dfm_checked is not True and not dfm_checked_domains and not norm_findings:
        return "UNKNOWN"
    return "PASS"


def build_drawing_diff_bundle(
    part_name: str,
    *,
    view_diffs: Sequence[VerificationCheck],
    dimension_audit: VerificationCheck | None = None,
    dfm_findings: Sequence[Mapping[str, Any]] = (),
    active_view: str | None = None,
    required_views: Sequence[str] | None = None,
    missing_views: Sequence[str] | None = None,
    overall_status: str | None = None,
    dfm_checked: bool | None = None,
    dfm_checked_domains: Sequence[str] = (),
    dfm_status: str | None = None,
) -> dict[str, Any]:
    """Build a versioned ``DrawingDiffBundle`` dictionary for Studio UI visualization."""
    views = [_view_entry_from_check(chk) for chk in view_diffs]
    resolved_active = active_view
    if not resolved_active:
        resolved_active = views[0]["view_name"] if views else None

    if required_views is None:
        resolved_required = _dedup_names(
            [v["view_name"] for v in views if v["view_name"] != "unknown"]
        )
    else:
        resolved_required = _dedup_names(required_views)

    if missing_views is None:
        views_by_name = {str(v["view_name"]).lower(): v for v in views}
        resolved_missing = [
            role
            for role in resolved_required
            if role not in views_by_name or views_by_name[role]["missing_evidence"]
        ]
    else:
        resolved_missing = _dedup_names(missing_views)

    dim_payload = _dimension_audit_payload(dimension_audit)
    norm_findings = [_normalize_dfm_finding(f) for f in dfm_findings]
    norm_domains = [str(d).strip() for d in dfm_checked_domains if str(d).strip()]
    resolved_dfm_status = _resolve_dfm_status(
        norm_findings,
        dfm_checked=dfm_checked,
        dfm_checked_domains=norm_domains,
        dfm_status=dfm_status,
    )
    dfm_audit = {
        "status": resolved_dfm_status,
        "checked_domains": norm_domains,
        "findings": norm_findings,
    }

    if overall_status is not None and str(overall_status).strip().upper() in VALID_TRI_VERDICTS:
        resolved_overall = str(overall_status).strip().upper()
    elif (
        any(v["status"] == "FAIL" for v in views)
        or dim_payload["status"] == "FAIL"
        or resolved_dfm_status == "FAIL"
    ):
        resolved_overall = "FAIL"
    elif (
        not views
        or any(v["status"] == "UNKNOWN" for v in views)
        or bool(resolved_missing)
        or dim_payload["status"] == "UNKNOWN"
        or resolved_dfm_status == "UNKNOWN"
    ):
        resolved_overall = "UNKNOWN"
    else:
        resolved_overall = "PASS"

    resolved_part_name = str(part_name).strip() or "part"
    return {
        "schema_version": DRAWING_DIFF_SCHEMA_VERSION,
        "part_name": resolved_part_name,
        "overall_status": resolved_overall,
        "active_view": resolved_active,
        "required_views": resolved_required,
        "missing_views": resolved_missing,
        "views": views,
        "dimension_audit": dim_payload,
        "dfm_audit": dfm_audit,
        "dfm_findings": norm_findings,
    }
