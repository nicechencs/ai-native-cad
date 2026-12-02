"""Parse mechanical requirements into validated design contracts."""

from __future__ import annotations

import json
import re
from collections.abc import Sequence
from dataclasses import replace
from pathlib import Path
from typing import Any

from ._agent_utils import _RepairCountingLLMClient, _to_pascal_case
from .contracts import (
    BBox3D,
    ContractValidationError,
    DesignContract,
    ExternalInterfaceSummary,
    LoadCase,
    MechanicalInterface,
)
from .i18n_lexicon import canonicalize_terminology, normalize_user_prompt, terminology_pattern
from .llm import LLMClient
from .prompt_support import check_template_prompt
from .structured import parse_contract_with_repair

_CATALOG_PROFILE_CODE_RE = re.compile(
    r"(?<![A-Za-z0-9])("
    r"(?:ATY05-F-|TXCL-H6-|AOB0[25]-|AGB06-|ATS0[25]-|FL-|EU-|GB-|T-)[JH]?"
    r"(?:1020|1530|2020|2040|2080|3030|3060|4040|4060|4080|40120|4545|4590|6060|8080|9090|8840)"
    r"(?:[-_]?(?:V|VSLOT|GEE|REE|EE|GE|RE|RY|E|G|D|R|M|Y))?"
    r"|(?:2020|2040)-?V|V-?(?:2020|2040)"
    r"|(?:1020|1530|2020|2040|2080|3030|3060|4040|4060|4080|40120|4545|4590|6060|8080|9090|8840)[DEGRMY]+"
    r"|[JH](?:3030|4040|4080)[DEGRMY]*"
    r")(?![A-Za-z0-9])",
    re.IGNORECASE,
)
_BARE_PROFILE_SERIES_RE = re.compile(
    r"(?<![A-Za-z0-9])(1020|1530|2020|2040|2080|3030|3060|4040|4060|4080|40120|4545|4590|6060|8080|9090)(?![A-Za-z0-9])"
)
_SYMBOLIC_PROFILE_CODE_RE = re.compile(
    r"(?<![A-Za-z0-9])([A-Za-z]{2,8}\d{0,3}(?:[-_][A-Za-z]{1,6}\d*)*[-_]A(\d+(?:\.\d+)?)[-_]B(\d+(?:\.\d+)?))(?![A-Za-z0-9])",
    re.IGNORECASE,
)
_SYMBOLIC_AB_RE = re.compile(
    r"(?<![A-Za-z0-9])A(\d+(?:\.\d+)?)[-_]B(\d+(?:\.\d+)?)(?![A-Za-z0-9])",
    re.IGNORECASE,
)
_LINEAR_MASS_KG_M_RE = re.compile(
    r"(?<![A-Za-z0-9.])(\d+(?:\.\d+)?)\s*(?:kg\s*/\s*m|kg[_-]m|公斤\s*/\s*米|千克\s*/\s*米)(?![A-Za-z0-9])",
    re.IGNORECASE,
)
_LINEAR_MASS_G_M_RE = re.compile(
    r"(?<![A-Za-z0-9.])(\d+(?:\.\d+)?)\s*g\s*/\s*m(?![A-Za-z0-9])",
    re.IGNORECASE,
)
_DIA_HOLE_CALLOUT_RE = re.compile(
    r"(?:(\d+)\s*[-x×*]\s*)?[ØøΦφ⌀∅]\s*(\d+(?:\.\d+)?)"
)
_METRIC_HOLE_CALLOUT_RE = re.compile(
    r"(?<![A-Za-z0-9])(\d+)\s*[-x×*]\s*M(\d+(?:\.\d+)?)(?:\s*[x×]\s*(\d+(?:\.\d+)?))?(?![A-Za-z0-9])",
    re.IGNORECASE,
)
_NUM_TOKEN = r"(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?"


def _parse_float(raw: str) -> float:
    return float(raw.replace(",", ""))


_MM_VALUE = rf"(?<![0-9.,])({_NUM_TOKEN})\s*(?:mm(?![A-Za-z_])|毫米|ミリ(?:メートル)?)"
_EXTRUDE_TERM = terminology_pattern("extrude")
_EXTRUDE_LEN_RE = re.compile(
    rf"(?:拉伸长度|拉伸距离|长度|长|押し出し長さ|押出長さ|押し出す|Länge|Extrusionslänge|length|"
    rf"{_EXTRUDE_TERM}(?:\s+(?:distance|length|auf|um))?)\s*[:=为]?\s*{_MM_VALUE}"
    rf"|{_MM_VALUE}\s*(?:{_EXTRUDE_TERM}|押し出す)",
    re.IGNORECASE,
)
_SECTION_2D_RE = re.compile(
    rf"(?:截面|断面|section|cross[- ]section|Querschnitt|Profilquerschnitt)[^\d]{{0,16}}(?<![A-Za-z0-9.,])({_NUM_TOKEN})\s*(?:mm)?\s*[x×*]\s*(?<![A-Za-z0-9.,])({_NUM_TOKEN})\s*(?:mm)?",
    re.IGNORECASE,
)
_LENGTH_UNIT_FACTORS: dict[str, float] = {
    "mm": 1.0,
    "millimeter": 1.0,
    "millimetre": 1.0,
    "毫米": 1.0,
    "公厘": 1.0,
    "ミリ": 1.0,
    "ミリメートル": 1.0,
    "cm": 10.0,
    "centimeter": 10.0,
    "centimetre": 10.0,
    "厘米": 10.0,
    "公分": 10.0,
    "センチ": 10.0,
    "センチメートル": 10.0,
    "zentimeter": 10.0,
    "m": 1000.0,
    "meter": 1000.0,
    "metre": 1000.0,
    "米": 1000.0,
    "公尺": 1000.0,
    "メートル": 1000.0,
    "in": 25.4,
    "inch": 25.4,
    "inches": 25.4,
    "zoll": 25.4,
    "英寸": 25.4,
    "インチ": 25.4,
}
_LENGTH_UNITS_PATTERN = "|".join(sorted(_LENGTH_UNIT_FACTORS, key=len, reverse=True))
_DIMS_3D_RE = re.compile(
    rf"(?<![A-Za-z0-9.])({_NUM_TOKEN})\s*(?:({_LENGTH_UNITS_PATTERN})(?![A-Za-z0-9_]))?\s*[x×*]\s*"
    rf"(?<![0-9.,])({_NUM_TOKEN})\s*(?:({_LENGTH_UNITS_PATTERN})(?![A-Za-z0-9_]))?\s*[x×*]\s*"
    rf"(?<![0-9.,])({_NUM_TOKEN})\s*({_LENGTH_UNITS_PATTERN})(?![A-Za-z0-9_])",
    re.IGNORECASE,
)


def _extract_dims_3d(text: str) -> tuple[float, float, float] | None:
    match = _DIMS_3D_RE.search(text)
    if match is None:
        return None
    v1, u1, v2, u2, v3, u3 = match.groups()
    f3 = _LENGTH_UNIT_FACTORS[u3.lower()]
    f1 = _LENGTH_UNIT_FACTORS[u1.lower()] if u1 else f3
    f2 = _LENGTH_UNIT_FACTORS[u2.lower()] if u2 else f3
    return _parse_float(v1) * f1, _parse_float(v2) * f2, _parse_float(v3) * f3


_WALL_TERM = terminology_pattern("wall_thickness")
_WALL_PREFIX_RE = re.compile(rf"(?:walls?\b|{_WALL_TERM})\s*[:=]?\s*{_MM_VALUE}", re.IGNORECASE)
_WALL_SUFFIX_RE = re.compile(
    rf"(?<![A-Za-z0-9.×*])(?<![x×*]\s){_MM_VALUE}\s*(?:walls?\b|{_WALL_TERM})",
    re.IGNORECASE,
)
_FILLET_RADIUS_RE = re.compile(
    rf"(?:{terminology_pattern('fillet')}|corner\s+radius)"
    rf"(?:\s*(?:radius|半径))?\s*[:=]?\s*R?\s*{_MM_VALUE}",
    re.IGNORECASE,
)
_CHAMFER_RE = re.compile(
    rf"{terminology_pattern('chamfer')}\s*[:=]?\s*{_MM_VALUE}", re.IGNORECASE,
)
_NAMED_HOLE_RE = re.compile(
    rf"(?:(?<![A-Za-z0-9.])(\d+)(?:\s+|\s*[x×*个個]\s*))?"
    rf"(?<!中心)(?<!轴承)(?!bore\b){terminology_pattern('through_hole', 'tapped_hole', 'hole')}"
    rf"(?:\s*(?:diameter|Durchmesser|直径|径))?\s*[:=]?\s*{_MM_VALUE}"
    rf"(?!\s*(?:deep|depth|in\s+depth|tief|Tiefe|深|深度|深さ)(?![A-Za-z_]))",
    re.IGNORECASE,
)
_THREAD_SPEC_RE = re.compile(
    r"(?<![A-Za-z0-9_])(m\d+(?:\.\d+)?(?:[x×]\d+(?:\.\d+)?)?(?:-\d+[a-z])?)(?![A-Za-z0-9_])",
    re.IGNORECASE,
)
_SIDE_HOLE_PITCH_RE = re.compile(
    r"(?:side\s+hole\s+pitch|hole\s+pitch|侧孔距|孔距|节距)\s*[:=]?\s*(\d+(?:\.\d+)?)\s*mm",
    re.IGNORECASE,
)

_PARAM_EDIT_UNIT_FACTORS = _LENGTH_UNIT_FACTORS
_PARAM_EDIT_UNITS = _LENGTH_UNITS_PATTERN
_PARAM_EDIT_VAL_PATTERN = (
    rf"(?P<num>(?<![A-Za-z0-9.,])-?{_NUM_TOKEN})\s*(?P<unit>{_PARAM_EDIT_UNITS})(?![A-Za-z0-9²³])"
)
_PARAM_EDIT_CLAUSE_SPLIT_RE = re.compile(
    r"(?:[,，;；。、\n]+|\.(?!\d)|\s+\b(?:and|then|und|danach)\b\s+|并(?:且)?|同时|而且)",
    re.IGNORECASE,
)
_PARAM_EDIT_TARGET_SPLIT_RE = re.compile(
    r"(?=(?:把|将)?(?:所有|全部|各|每个)?(?:孔径|圆孔|通孔|螺孔|内孔|孔(?:的)?(?:尺寸|大小|直径)|型材|拉伸长度|拉伸距离|长度|"
    r"貫通穴|通し穴|穴(?:の直径|径)|押し出し長さ|押出長さ|"
    r"\b(?:all\s+)?hole(?:\s+diameters?|\s+sizes?)?\b|\b(?:extrusion\s+|extrude\s+)?lengths?\b|"
    r"\b(?:Durchgangsbohrung(?:en)?|Bohrung(?:en)?|Extrusionslänge|Länge)\b))",
    re.IGNORECASE,
)
_PARAM_EDIT_HOLE_TARGET_RE = re.compile(
    r"(?:孔径|圆孔|通孔|螺孔|内孔|孔(?:的)?(?:尺寸|大小|直径)|貫通穴|通し穴|丸穴|タップ穴|ねじ穴|穴(?:の直径|径)?|"
    r"\b(?:holes?|bores?|hole\s+diameters?|hole\s+sizes?|inner\s+circles?|"
    r"Bohrungsdurchmesser|Lochdurchmesser|Durchgangsbohrung(?:en)?|Gewindebohrung(?:en)?|Senkbohrung(?:en)?|Bohrung(?:en)?|Loch)\b)",
    re.IGNORECASE,
)
_PARAM_EDIT_LENGTH_TARGET_RE = re.compile(
    r"(?:拉伸长度|拉伸距离|长度|加长|延长|拉长|缩短|截短|押し出し長さ|押出長さ|長さ|"
    r"\b(?:extrusion\s+length|extrude\s+length|extrude\s+distance|lengths?|lengthen|extend|shorten|Länge|Extrusionslänge)\b)",
    re.IGNORECASE,
)
_PARAM_EDIT_NON_LENGTH_RE = re.compile(
    r"(?:加厚|壁厚|厚(?:度)?|宽(?:度)?|圆角|倒角|槽宽|槽深|半径|肉厚|板厚|幅|フィレット|面取り|"
    r"\b(?:thicken|thickness|wall|width|fillet|chamfer|slot|radius|"
    r"Wandstärke|Wanddicke|Dicke|Breite|Verrundung|Abrundung|Fase|Nutbreite)\b)",
    re.IGNORECASE,
)
_PARAM_EDIT_SET_RE = re.compile(
    r"(?:改为|设为|设置为|设定为|变成|变为|调整为|修改为|改成|调整到|改到|为|=|:|"
    r"\b(?:set|change|update|modify|make|adjust)(?:\s+[^,，;；。\n]{0,36})?\s+to\b|\b(?:to|auf)\b)\s*"
    + _PARAM_EDIT_VAL_PATTERN,
    re.IGNORECASE,
)
_PARAM_EDIT_JA_SET_RE = re.compile(
    _PARAM_EDIT_VAL_PATTERN + r"\s*に(?:変更|設定|調整|する)",
    re.IGNORECASE,
)
_PARAM_EDIT_INC_RE = re.compile(
    r"(?:增加(?:了)?|加上|加长(?:了)?|延长(?:了)?|拉长(?:了)?|扩大(?:了)?|放大(?:了)?|增大(?:了)?|加大(?:了)?|调大(?:了)?|变大(?:了)?|变长(?:了)?|"
    r"延長|大きく|"
    r"\b(?:increase|grow|expand|enlarge|widen|extend|lengthen|verlängern|vergrößern|erhöhen|verbreitern)"
    r"(?:\s+[^,，;；。\n]{0,36}?)?(?:\s+(?:by|um))?\b|\badd\b)\s*"
    + _PARAM_EDIT_VAL_PATTERN,
    re.IGNORECASE,
)
_PARAM_EDIT_POST_INC_RE = re.compile(
    rf"(?:(?:um|by)\s+)?{_PARAM_EDIT_VAL_PATTERN}(?:\s+[^,，;；。\n]{{0,24}}?)?\s*"
    r"(?:\b(?:verlängern|vergrößern|erhöhen|verbreitern)\b|"
    r"(?:だけ|ほど|程)?(?:延長|大きく|長く|増やす|増やし|増加|拡大)(?:する|して|します)?)",
    re.IGNORECASE,
)
_PARAM_EDIT_DEC_RE = re.compile(
    r"(?:减少(?:了)?|减小(?:了)?|缩小(?:了)?|缩短(?:了)?|变小(?:了)?|变短(?:了)?|降低(?:了)?|调小(?:了)?|减去|减|"
    r"短縮|短く|小さく|"
    r"\b(?:decrease|reduce|shrink|shorten|narrow|verkürzen|verkleinern|verringern|reduzieren|kürzen)"
    r"(?:\s+[^,，;；。\n]{0,36}?)?(?:\s+(?:by|um))?\b|\bsubtract\b)\s*"
    + _PARAM_EDIT_VAL_PATTERN,
    re.IGNORECASE,
)
_PARAM_EDIT_POST_DEC_RE = re.compile(
    rf"(?:(?:um|by)\s+)?{_PARAM_EDIT_VAL_PATTERN}(?:\s+[^,，;；。\n]{{0,24}}?)?\s*"
    r"(?:\b(?:verkürzen|verkleinern|verringern|reduzieren|kürzen)\b|"
    r"(?:だけ|ほど|程)?(?:短縮|短く|小さく|減らす|減らし|減少|縮小)(?:する|して|します)?)",
    re.IGNORECASE,
)


def _to_mm_positive(num_text: str, unit_text: str) -> float | None:
    try:
        raw = _parse_float(num_text)
    except ValueError:
        return None
    if raw <= 0.0:
        return None
    factor = _PARAM_EDIT_UNIT_FACTORS.get(unit_text.lower(), 1.0)
    return raw * factor


def _split_parametric_clauses(instruction: str) -> list[str]:
    clauses: list[str] = []
    for chunk in _PARAM_EDIT_CLAUSE_SPLIT_RE.split(instruction):
        part = chunk.strip()
        if not part:
            continue
        subparts = [sub.strip() for sub in _PARAM_EDIT_TARGET_SPLIT_RE.split(part) if sub.strip()]
        if len(subparts) > 1 and sum(
            1 for sub in subparts if re.search(_PARAM_EDIT_VAL_PATTERN, sub, re.IGNORECASE)
        ) > 1:
            clauses.extend(subparts)
        else:
            clauses.append(part)
    return clauses


def parse_parametric_edit_intent(instruction: str, locale: str | None = None) -> dict[str, float | None]:
    """Parse length and hole-diameter edit requests into millimetres."""
    result: dict[str, float | None] = {
        "length_delta_mm": None,
        "length_set_mm": None,
        "hole_diameter_delta_mm": None,
        "hole_diameter_set_mm": None,
    }
    text = normalize_user_prompt(instruction or "", locale).strip()
    if not text:
        return result

    for clause in _split_parametric_clauses(text):
        has_hole = _PARAM_EDIT_HOLE_TARGET_RE.search(clause) is not None
        has_length = _PARAM_EDIT_LENGTH_TARGET_RE.search(clause) is not None
        has_non_length = _PARAM_EDIT_NON_LENGTH_RE.search(clause) is not None

        set_matches = sorted(
            (*_PARAM_EDIT_SET_RE.finditer(clause), *_PARAM_EDIT_JA_SET_RE.finditer(clause)),
            key=lambda match: match.start(),
        )
        inc_matches = sorted(
            (*_PARAM_EDIT_INC_RE.finditer(clause), *_PARAM_EDIT_POST_INC_RE.finditer(clause)),
            key=lambda match: match.start(),
        )
        dec_matches = sorted(
            (*_PARAM_EDIT_DEC_RE.finditer(clause), *_PARAM_EDIT_POST_DEC_RE.finditer(clause)),
            key=lambda match: match.start(),
        )

        if has_hole and not has_length:
            target = "hole"
        elif has_length and not has_hole:
            target = "length"
        elif not has_hole and not has_non_length and (inc_matches or dec_matches):
            target = "length"
        else:
            continue

        if set_matches:
            val_mm = _to_mm_positive(set_matches[-1].group("num"), set_matches[-1].group("unit"))
            if val_mm is not None:
                if target == "length":
                    result["length_set_mm"] = val_mm
                    result["length_delta_mm"] = None
                else:
                    result["hole_diameter_set_mm"] = val_mm
                    result["hole_diameter_delta_mm"] = None
            continue

        if inc_matches:
            val_mm = _to_mm_positive(inc_matches[-1].group("num"), inc_matches[-1].group("unit"))
            if val_mm is not None:
                if target == "length":
                    result["length_delta_mm"] = val_mm
                    result["length_set_mm"] = None
                else:
                    result["hole_diameter_delta_mm"] = val_mm
                    result["hole_diameter_set_mm"] = None
            continue

        if dec_matches:
            val_mm = _to_mm_positive(dec_matches[-1].group("num"), dec_matches[-1].group("unit"))
            if val_mm is not None:
                if target == "length":
                    result["length_delta_mm"] = -val_mm
                    result["length_set_mm"] = None
                else:
                    result["hole_diameter_delta_mm"] = -val_mm
                    result["hole_diameter_set_mm"] = None

    return result


def parse_hole_callouts(text: str, locale: str | None = None) -> list[dict[str, Any]]:
    """Extract hole counts and diameters from engineering callouts like ``4-Ø4.2``, ``4xΦ4.2``, ``2-M6``."""
    if not text:
        return []
    text = normalize_user_prompt(text, locale)
    callouts: list[dict[str, Any]] = []
    for match in _DIA_HOLE_CALLOUT_RE.finditer(text):
        count = int(match.group(1)) if match.group(1) else 1
        dia = float(match.group(2))
        if count >= 1 and dia > 0.0:
            callouts.append(
                {
                    "count": count,
                    "diameter_mm": dia,
                    "kind": "diameter",
                    "raw": match.group(0),
                }
            )
    for match in _METRIC_HOLE_CALLOUT_RE.finditer(text):
        count = int(match.group(1))
        m_size = float(match.group(2))
        if count >= 1 and m_size > 0.0:
            callouts.append(
                {
                    "count": count,
                    "nominal_mm": m_size,
                    "diameter_mm": m_size,
                    "clearance_mm": round(m_size * 1.1, 2),
                    "kind": "metric_thread",
                    "designation": f"M{match.group(2)}",
                    "raw": match.group(0),
                }
            )
    for match in _NAMED_HOLE_RE.finditer(text):
        count = int(match.group(1)) if match.group(1) else 1
        diameter = float(match.group(2))
        if count > 0 and diameter > 0:
            callouts.append({"count": count, "diameter_mm": diameter, "kind": "diameter", "raw": match.group()})
    return callouts


def extract_drawing_spec_hints(text: str, locale: str | None = None) -> dict[str, Any]:
    """Deterministically parse symbolic profile codes, linear mass, dimensions, and hole callouts."""
    cleaned = normalize_user_prompt(text or "", locale).strip()
    if not cleaned:
        return {}
    lower = cleaned.lower()
    hints: dict[str, Any] = {}

    profile_code_match = _CATALOG_PROFILE_CODE_RE.search(cleaned)
    profile_terms = terminology_pattern("extrusion_profile")
    if profile_code_match is None and re.search(rf"{profile_terms}|型材|profile|extrusion|t-?slot|v-?slot", lower):
        profile_code_match = _BARE_PROFILE_SERIES_RE.search(cleaned)

    profile_spec: dict[str, Any] | None = None
    if profile_code_match is not None:
        code_raw = profile_code_match.group(1)
        hints["profile_code"] = code_raw
        try:
            from .stdlib_digest import lookup_extrusion_profile

            profile_spec = lookup_extrusion_profile(code_raw)
        except Exception:
            profile_spec = None
        if profile_spec is not None:
            hints["is_catalog_profile"] = True
            hints["width_mm"] = float(profile_spec["width_mm"])
            hints["height_mm"] = float(profile_spec["height_mm"])
            if profile_spec.get("outer_fillet_radius_mm") is not None:
                hints["outer_fillet_radius_mm"] = float(profile_spec["outer_fillet_radius_mm"])
            if profile_spec.get("center_bore_diameter_mm"):
                hints["center_bore_diameter_mm"] = float(profile_spec["center_bore_diameter_mm"])

    symbolic_match = _SYMBOLIC_PROFILE_CODE_RE.search(cleaned)
    if symbolic_match is not None:
        sym_code = symbolic_match.group(1)
        sym_w = float(symbolic_match.group(2))
        sym_h = float(symbolic_match.group(3))
        if sym_w > 0.0 and sym_h > 0.0:
            hints.setdefault("profile_code", sym_code)
            hints.setdefault("width_mm", sym_w)
            hints.setdefault("height_mm", sym_h)
            hints["symbolic_profile_code"] = sym_code
    else:
        ab_match = _SYMBOLIC_AB_RE.search(cleaned)
        if ab_match is not None:
            sym_w = float(ab_match.group(1))
            sym_h = float(ab_match.group(2))
            if sym_w > 0.0 and sym_h > 0.0:
                hints.setdefault("width_mm", sym_w)
                hints.setdefault("height_mm", sym_h)

    section_2d_match = _SECTION_2D_RE.search(lower)
    if section_2d_match is not None:
        hints["width_mm"] = _parse_float(section_2d_match.group(1))
        hints["height_mm"] = _parse_float(section_2d_match.group(2))

    dims_3d = _extract_dims_3d(lower)
    if dims_3d is not None and "width_mm" not in hints:
        hints["width_mm"], hints["height_mm"] = dims_3d[0], dims_3d[1]
        hints.setdefault("extrude_mm", dims_3d[2])

    extrude_match = _EXTRUDE_LEN_RE.search(lower)
    if extrude_match is not None:
        hints["extrude_mm"] = _parse_float(extrude_match.group(1) or extrude_match.group(2))

    mass_kg_m = _LINEAR_MASS_KG_M_RE.search(cleaned)
    if mass_kg_m is not None:
        val = float(mass_kg_m.group(1))
        if val > 0.0:
            hints["linear_mass_kg_per_m"] = val
    else:
        mass_g_m = _LINEAR_MASS_G_M_RE.search(cleaned)
        if mass_g_m is not None:
            val = float(mass_g_m.group(1)) / 1000.0
            if val > 0.0:
                hints["linear_mass_kg_per_m"] = val

    wall_m = _WALL_PREFIX_RE.search(lower) or _WALL_SUFFIX_RE.search(lower)
    if wall_m is not None:
        val = _parse_float(wall_m.group(1))
        if val > 0.0:
            hints["wall_thickness_mm"] = val

    fillet_m = _FILLET_RADIUS_RE.search(cleaned)
    if fillet_m is not None:
        val = _parse_float(fillet_m.group(1))
        if val > 0.0:
            hints["outer_fillet_radius_mm"] = val

    chamfer_m = _CHAMFER_RE.search(cleaned)
    if chamfer_m is not None and _parse_float(chamfer_m.group(1)) > 0.0:
        hints["chamfer_mm"] = _parse_float(chamfer_m.group(1))

    pitch_m = _SIDE_HOLE_PITCH_RE.search(cleaned)
    if pitch_m is not None:
        val = float(pitch_m.group(1))
        if val > 0.0:
            hints["side_hole_pitch_mm"] = val

    hole_callouts = parse_hole_callouts(cleaned, locale)
    if hole_callouts:
        hints["hole_callouts"] = hole_callouts
        hints["hole_count"] = sum(int(item["count"]) for item in hole_callouts)
        unique_dias: list[float] = []
        for item in hole_callouts:
            dia = float(item["diameter_mm"])
            if dia not in unique_dias:
                unique_dias.append(dia)
        hints["hole_diameters_mm"] = unique_dias

    return hints


def _image_hint_text(reference_images: Sequence[Any]) -> str:
    tokens: list[str] = []
    for img in reference_images:
        raw_path = img.get("path") if isinstance(img, dict) else getattr(img, "path", None)
        if raw_path:
            p = Path(str(raw_path))
            tokens.append(p.name)
            tokens.append(p.stem)
        elif isinstance(img, (str, Path)):
            p = Path(img)
            tokens.append(p.name)
            tokens.append(p.stem)
        else:
            name = img.get("name") if isinstance(img, dict) else getattr(img, "name", None)
            if isinstance(name, str) and name.strip():
                tokens.append(name.strip())
    return " ".join(tokens)


def _enrich_contract_feature_params(
    contract: DesignContract,
    hints: dict[str, Any],
) -> DesignContract:
    if not hints:
        return contract
    params = dict(contract.feature_params)
    changed = False
    for src_key, dst_key in (
        ("profile_code", "profile_code"),
        ("width_mm", "section_width_mm"),
        ("height_mm", "section_height_mm"),
        ("extrude_mm", "length_mm"),
        ("linear_mass_kg_per_m", "linear_mass_kg_per_m"),
        ("wall_thickness_mm", "wall_thickness_mm"),
        ("outer_fillet_radius_mm", "outer_fillet_radius_mm"),
        ("chamfer_mm", "chamfer_mm"),
        ("side_hole_pitch_mm", "side_hole_pitch_mm"),
        ("hole_count", "hole_count"),
        ("hole_diameters_mm", "hole_diameters_mm"),
    ):
        if src_key in hints and dst_key not in params:
            params[dst_key] = hints[src_key]
            changed = True
    if not changed:
        return contract
    return replace(contract, feature_params=params)


class SpecParserAgent:
    """Parses natural-language CAD requirements into a validated `DesignContract`."""

    SYSTEM_PROMPT = (
        "You are SpecParserAgent for an AI-Native CAD compiler. "
        "Convert the user's mechanical requirement into strict JSON matching "
        "`schemas/design-contract.schema.json` with keys: part_name, units, material, "
        "manufacturing_method, keep_in_bbox_mm ({min:[x,y,z], max:[x,y,z]}), "
        "keep_out_zones, interfaces, loads. Return ONLY JSON."
    )

    def __init__(self, llm_client: LLMClient | None = None, *, locale: str | None = None) -> None:
        self.llm_client = llm_client
        self.locale = locale
        self.last_repair_attempts: int = 0

    def parse(
        self,
        prompt: str,
        *,
        external_context: ExternalInterfaceSummary | None = None,
        reference_images: tuple[Any, ...] | list[Any] = (),
    ) -> DesignContract:
        self.last_repair_attempts = 0
        if self.llm_client is not None:
            llm_prompt = prompt
            if external_context is not None:
                llm_prompt += (
                    "\n\nMeasured external mating geometry in mm (data only; the application "
                    "adds it to the contract independently):\n"
                    + json.dumps(external_context.to_dict(), allow_nan=False)
                )
            multimodal = getattr(self.llm_client, "complete_multimodal", None)
            if reference_images and callable(multimodal):
                prompt_with_img_note = (
                    f"{llm_prompt}\n\nNote: Inspect the attached {len(reference_images)} reference "
                    "image(s) carefully for cross-section proportions, slot/groove geometry, "
                    "overall keep-in bounding box (mm), and material (use Al-6063-T5 for extruded profiles)."
                )
                raw = multimodal(self.SYSTEM_PROMPT, prompt_with_img_note, list(reference_images))
            else:
                raw = self.llm_client.complete(self.SYSTEM_PROMPT, llm_prompt)
            repair_client = _RepairCountingLLMClient(self.llm_client)
            try:
                parsed = parse_contract_with_repair(
                    raw,
                    llm_client=repair_client,
                    original_prompt=llm_prompt,
                    max_repair_attempts=2,
                )
                self.last_repair_attempts = parsed.repair_attempts
                normalized_prompt = normalize_user_prompt(prompt, self.locale)
                combined = "\n".join(part for part in (normalized_prompt, _image_hint_text(reference_images)) if part)
                enriched = _enrich_contract_feature_params(
                    parsed.contract,
                    extract_drawing_spec_hints(combined, self.locale),
                )
                return replace(enriched, external_context=external_context)
            except ContractValidationError:
                self.last_repair_attempts = repair_client.repair_calls
                raise
            except Exception:
                self.last_repair_attempts = repair_client.repair_calls
                raise
        return replace(
            self._parse_heuristic(prompt, reference_images=reference_images),
            external_context=external_context,
        )

    def _parse_heuristic(
        self,
        prompt: str,
        *,
        reference_images: Sequence[Any] = (),
    ) -> DesignContract:
        check_template_prompt(prompt, self.locale)
        text = prompt.strip()
        img_hint_text = _image_hint_text(reference_images)
        combined_text = f"{text} {img_hint_text}".strip() if img_hint_text else text
        lexicon = canonicalize_terminology(combined_text, self.locale)
        combined_text = lexicon["normalized_text"]
        concepts = set(lexicon["concepts"])
        lower = combined_text.lower()
        hints = extract_drawing_spec_hints(combined_text, self.locale)

        materials = lexicon["materials"]
        material = materials[0] if materials else "Al-6061-T6"
        if not materials:
            if "stainless_steel" in concepts:
                material = "SUS304"
            elif "extrusion_profile" in concepts:
                material = "Al-6063-T5"
            else:
                for pattern, mat_name in (
                    (r"7075", "Al-7075-T651"),
                    (r"6063|铝材|型材|t-?slot|v-?slot", "Al-6063-T5"),
                    (r"6061", "Al-6061-T6"),
                    (r"sus\s*304|304", "SUS304"),
                    (r"ti-?6al-?4v|titanium", "Ti-6Al-4V"),
                    (r"steel|45#|q235", "45# Steel"),
                ):
                    if re.search(pattern, lower):
                        material = mat_name
                        break

        profile_code_str = hints.get("profile_code")
        profile_spec: dict[str, Any] | None = None
        if isinstance(profile_code_str, str) and profile_code_str.strip():
            try:
                from .stdlib_digest import lookup_extrusion_profile

                profile_spec = lookup_extrusion_profile(profile_code_str)
            except Exception:
                profile_spec = None
        if profile_code_str and not materials and material == "Al-6061-T6" and not re.search(r"\b6061\b", lower):
            material = "Al-6063-T5"

        section_2d_match = _SECTION_2D_RE.search(lower)
        extrude_len = hints.get("extrude_mm")

        manufacturing_method = "CNC_3AXIS_MILLING"
        if any(k in lower for k in ("5-axis", "5 axis", "五轴")):
            manufacturing_method = "CNC_5AXIS_MILLING"
        elif any(k in lower for k in ("3d print", "additive", "slm", "打印", "增材")):
            manufacturing_method = "ADDITIVE_SLM"
        elif "sheet_metal" in concepts or any(k in lower for k in ("sheet_metal_bending", "折弯")):
            manufacturing_method = "SHEET_METAL_BENDING"
        elif any(k in lower for k in ("injection mold", "injection_molding", "注塑")):
            manufacturing_method = "INJECTION_MOLDING"

        dims_3d = _extract_dims_3d(lower)

        if dims_3d is not None:
            w, d, h = dims_3d
            keep_in = BBox3D(min=[-w / 2.0, -d / 2.0, 0.0], max=[w / 2.0, d / 2.0, h])
        elif profile_spec is not None or section_2d_match is not None or (
            "width_mm" in hints and "height_mm" in hints
        ):
            if section_2d_match is not None:
                sec_w = _parse_float(section_2d_match.group(1))
                sec_h = _parse_float(section_2d_match.group(2))
            elif "width_mm" in hints and "height_mm" in hints:
                sec_w = float(hints["width_mm"])
                sec_h = float(hints["height_mm"])
            elif profile_spec is not None:
                sec_w = float(profile_spec["width_mm"])
                sec_h = float(profile_spec["height_mm"])
            else:
                sec_w, sec_h = 30.0, 30.0
            length_val = float(extrude_len or 100.0)
            keep_in = BBox3D(
                min=[-sec_w / 2.0, -sec_h / 2.0, 0.0],
                max=[sec_w / 2.0, sec_h / 2.0, length_val],
            )
        else:
            rx_match = re.search(
                r"(?:rx|major_radius|长半轴)\s*[:=]?\s*(\d+(?:\.\d+)?)\s*mm", lower
            )
            ry_match = re.search(
                r"(?:ry|minor_radius|短半轴)\s*[:=]?\s*(\d+(?:\.\d+)?)\s*mm", lower
            )
            major_d_match = re.search(
                r"(?:major\s*(?:axis|diameter)|长轴)\s*[:=]?\s*(\d+(?:\.\d+)?)\s*mm", lower
            )
            minor_d_match = re.search(
                r"(?:minor\s*(?:axis|diameter)|短轴)\s*[:=]?\s*(\d+(?:\.\d+)?)\s*mm", lower
            )
            od_match = re.search(rf"(?:od|diameter|durchmesser|außendurchmesser|直径|外径)\s*[:=]?\s*{_MM_VALUE}", lower)
            h_match = re.search(rf"(?:height|thickness|höhe|dicke|高さ|厚さ|高|厚)\s*[:=]?\s*{_MM_VALUE}", lower)
            h = _parse_float(h_match.group(1)) if h_match else float(extrude_len or 40.0)
            if rx_match and ry_match:
                w = 2.0 * float(rx_match.group(1))
                d = 2.0 * float(ry_match.group(1))
                keep_in = BBox3D(min=[-w / 2.0, -d / 2.0, 0.0], max=[w / 2.0, d / 2.0, h])
            elif major_d_match and minor_d_match:
                w = float(major_d_match.group(1))
                d = float(minor_d_match.group(1))
                keep_in = BBox3D(min=[-w / 2.0, -d / 2.0, 0.0], max=[w / 2.0, d / 2.0, h])
            else:
                od = _parse_float(od_match.group(1)) if od_match else 100.0
                keep_in = BBox3D(min=[-od / 2.0, -od / 2.0, 0.0], max=[od / 2.0, od / 2.0, h])

        interfaces: list[MechanicalInterface] = []
        bore_match = re.search(
            r"(?:(?:bore|中心孔|轴承孔)\s*[:=]?\s*(\d+(?:\.\d+)?)\s*mm"
            r"|(\d+(?:\.\d+)?)\s*mm(?:\s+[a-z]\d+)?\s*(?:bore|中心孔|轴承孔))",
            lower,
        )
        if bore_match:
            bore_val = float(bore_match.group(1) or bore_match.group(2))
            tol_match = re.search(
                r"(?<![A-Za-z0-9_])(?!M\d+(?![A-Za-z0-9_]))([A-Z]\d+)(?![A-Za-z0-9_])",
                combined_text,
            )
            interfaces.append(
                MechanicalInterface(
                    interface_id="main_bore",
                    kind="bore",
                    diameter_mm=bore_val,
                    tolerance=tol_match.group(1) if tol_match else "H7",
                    preserve_exact_brep=True,
                )
            )
        bolt_match = re.search(r"(\d+)\s*[-x×*]\s*m(\d+(?:\.\d+)?)", lower)
        if bolt_match:
            count = int(bolt_match.group(1))
            m_size = float(bolt_match.group(2))
            interfaces.append(
                MechanicalInterface(
                    interface_id="mounting_bolt_pattern",
                    kind="bolt_pattern",
                    diameter_mm=round(m_size * 1.1, 2),
                    count=count,
                    preserve_exact_brep=True,
                )
            )
        else:
            dia_callouts = [
                item
                for item in (hints.get("hole_callouts") or [])
                if item.get("kind") == "diameter"
            ]
            for idx_hole, item in enumerate(dia_callouts):
                count = int(item["count"])
                dia = float(item["diameter_mm"])
                iface_id = "mounting_bolt_pattern" if idx_hole == 0 and count > 1 else f"hole_pattern_{idx_hole}"
                interfaces.append(
                    MechanicalInterface(
                        interface_id=iface_id,
                        kind="bolt_pattern" if count > 1 else "bore",
                        diameter_mm=dia,
                        count=count,
                        preserve_exact_brep=True,
                    )
                )

        loads: list[LoadCase] = []
        load_match = re.search(rf"(?<![A-Za-z0-9.,])({_NUM_TOKEN})\s*(k?n)(?![0-9A-Za-z_])", lower)
        if load_match:
            val = _parse_float(load_match.group(1))
            if load_match.group(2) == "kn":
                val *= 1000.0
            loads.append(
                LoadCase(
                    load_id="primary_axial_load",
                    kind="force",
                    target_interface=interfaces[0].interface_id if interfaces else "primary_face",
                    magnitude=val,
                    unit="N",
                    vector=[0.0, 0.0, -val],
                    min_safety_factor=2.0,
                )
            )

        name_hint = re.sub(r"[^A-Za-z0-9\s]", " ", text)
        part_name = _to_pascal_case(name_hint, fallback="CustomBracket")
        if len(part_name) < 4:
            part_name = "CustomBracket"

        # Detect part archetype and feature parameters
        part_archetype = "parametric_part"
        feature_params: dict[str, Any] = {}
        if profile_code_str is not None and (profile_spec is not None or ("width_mm" in hints and "height_mm" in hints)):
            feature_params["profile_code"] = profile_code_str
            feature_params["section_width_mm"] = float(
                hints.get("width_mm") or (profile_spec["width_mm"] if profile_spec else 30.0)
            )
            feature_params["section_height_mm"] = float(
                hints.get("height_mm") or (profile_spec["height_mm"] if profile_spec else 30.0)
            )
            feature_params["length_mm"] = float(extrude_len or 100.0)
        elif section_2d_match is not None or ("width_mm" in hints and "height_mm" in hints):
            feature_params["section_width_mm"] = float(
                _parse_float(section_2d_match.group(1)) if section_2d_match is not None else hints["width_mm"]
            )
            feature_params["section_height_mm"] = float(
                _parse_float(section_2d_match.group(2)) if section_2d_match is not None else hints["height_mm"]
            )
            feature_params["length_mm"] = float(extrude_len or 100.0)
        elif extrude_len is not None:
            feature_params["length_mm"] = float(extrude_len)

        if hints.get("linear_mass_kg_per_m") is not None:
            feature_params["linear_mass_kg_per_m"] = float(hints["linear_mass_kg_per_m"])
        if hints.get("hole_diameters_mm"):
            feature_params["hole_diameters_mm"] = list(hints["hole_diameters_mm"])
            feature_params["hole_count"] = int(hints["hole_count"])
        if hints.get("outer_fillet_radius_mm") is not None:
            feature_params["outer_fillet_radius_mm"] = float(hints["outer_fillet_radius_mm"])
        if hints.get("side_hole_pitch_mm") is not None:
            feature_params["side_hole_pitch_mm"] = float(hints["side_hole_pitch_mm"])

        if hints.get("chamfer_mm") is not None:
            feature_params["chamfer_mm"] = float(hints["chamfer_mm"])

        is_elliptical = "ellipse" in concepts or bool(
            re.search(r"椭圆|\b(?:ellipses?|elliptic(?:al)?|ovals?)\b", lower)
        )
        if is_elliptical:
            feature_params["profile_shape"] = "ellipse"
            feature_params["rx_mm"] = round(keep_in.dimensions[0] / 2.0, 2)
            feature_params["ry_mm"] = round(keep_in.dimensions[1] / 2.0, 2)

        is_assembly = "assembly" in concepts or bool(re.search(r"\b(?:assembl(?:y|ies)|multi-part|components|mates?)\b", lower)) or any(
            k in lower for k in ("装配", "组件", "多件")
        ) or ("端盖" in lower and "底座" in lower)
        is_shelled = bool(concepts & {"shell", "enclosure"}) or any(
            k in lower for k in ("shell", "control box", "enclosure", "抽壳", "控制盒", "壳体", "外壳")
        )
        is_helical = bool(concepts & {"spring", "helical_spring"}) or bool(
            re.search(
                r"螺旋|盘管|弹簧|\b(?:helix|helices|helical|spirals?|coils?|springs?)\b",
                lower,
            )
        )
        is_spatial_curve = bool(
            re.search(
                r"空间\s*曲线|三维\s*(?:曲线|弯管|路径|扫掠)|3d\s*弯管|\b(?:(?:3d|spatial)[ -]*curves?|spline3d|3d[ -]*splines?)\b",
                lower,
            )
        )
        is_swept = (
            is_helical
            or is_spatial_curve
            or bool(concepts & {"sweep", "loft"})
            or any(
                k in lower
                for k in (
                    "sweep",
                    "swept",
                    "loft",
                    "manifold",
                    "pipe",
                    "duct",
                    "扫掠",
                    "放样",
                    "流道",
                    "管道",
                    "歧管",
                )
            )
        )
        ribbed_keywords = (
            ("bearing", "rib", "bracket", "轴承座", "支架", "加强筋")
            if is_elliptical
            else ("bearing", "rib", "bracket", "flange", "mount", "轴承座", "支架", "加强筋", "法兰")
        )
        ribbed_concepts = {"bearing", "bracket"} if is_elliptical else {"bearing", "bracket", "flange"}
        is_ribbed = bool(concepts & ribbed_concepts) or any(k in lower for k in ribbed_keywords)

        thread_m = _THREAD_SPEC_RE.search(combined_text)
        has_thread = bool(concepts & {"thread", "tapped_hole"})
        if thread_m and (is_shelled or has_thread):
            spec = thread_m.group(1).upper().replace("×", "X")
            defaults = {"M4": "M4x0.7-6H", "M5": "M5x0.8-6H", "M6": "M6x1.0-6H", "M8": "M8x1.25-6H"}
            feature_params["thread_spec"] = defaults.get(spec, spec.replace("X", "x"))

        if is_assembly:
            part_archetype = "assembly"
        elif is_shelled:
            part_archetype = "shelled_box"
            feature_params["wall_thickness_mm"] = hints.get("wall_thickness_mm", 2.5)
            if has_thread or "tapped" in lower:
                feature_params.setdefault("thread_spec", "M4x0.7-6H")
            if "thread_spec" in feature_params:
                interfaces = [iface for iface in interfaces if iface.kind != "bolt_pattern"]
                if bolt_match:
                    feature_params["tap_count"] = int(bolt_match.group(1))
            feature_params["mirror_lugs"] = bool(re.search(r"\b(?:mirror(?:ed)?|lugs?|ears?)\b", lower)) or any(
                k in lower for k in ("对称", "安装耳", "凸耳")
            )
        elif is_swept:
            part_archetype = "swept_manifold"
            if is_helical:
                feature_params["spatial_path_kind"] = "helix"
            elif is_spatial_curve:
                feature_params["spatial_path_kind"] = "spline3d"

            pitch_m = re.search(
                r"(?:pitch|螺距)\s*[:=]?\s*(\d+(?:\.\d+)?)\s*mm"
                r"|(\d+(?:\.\d+)?)\s*mm\s*(?:pitch\b|螺距)",
                lower,
            )
            if pitch_m:
                feature_params["pitch_mm"] = float(pitch_m.group(1) or pitch_m.group(2))

            turns_m = re.search(
                r"(?:turns?|圈数)\s*[:=]?\s*(\d+(?:\.\d+)?)"
                r"|(\d+(?:\.\d+)?)\s*(?:turns?\b|圈)",
                lower,
            )
            if turns_m:
                feature_params["turns"] = float(turns_m.group(1) or turns_m.group(2))

            tube_m = re.search(
                r"(?:(?:pipe|tube|wire|section)\s*diameter|管径|线径|截面直径)\s*[:=]?\s*(\d+(?:\.\d+)?)\s*mm"
                r"|(\d+(?:\.\d+)?)\s*mm\s*(?:(?:pipe|tube|wire|section)\s*diameter\b|管径|线径|截面直径)",
                lower,
            )
            pipe_m = re.search(
                r"(?:diameter|直径|管径)\s*[:=]?\s*(\d+(?:\.\d+)?)\s*mm"
                r"|(\d+(?:\.\d+)?)\s*mm\s*(?:diameter\b|直径|管径)",
                lower,
            )
            if tube_m:
                feature_params["pipe_diameter_mm"] = float(tube_m.group(1) or tube_m.group(2))
            elif pipe_m and not (is_helical and dims_3d is None):
                feature_params["pipe_diameter_mm"] = float(pipe_m.group(1) or pipe_m.group(2))
            elif is_helical or is_spatial_curve:
                feature_params["pipe_diameter_mm"] = round(min(keep_in.dimensions) * 0.16, 2)
            else:
                feature_params["pipe_diameter_mm"] = round(min(keep_in.dimensions) * 0.45, 2)
        elif is_ribbed:
            part_archetype = "ribbed_bracket"

        contract = DesignContract(
            part_name=part_name,
            units={"length": "mm", "angle": "deg", "force": "N"},
            material=material,
            manufacturing_method=manufacturing_method,
            keep_in_bbox_mm=keep_in,
            interfaces=interfaces,
            loads=loads,
            notes=text,
            summary=text,
            part_archetype=part_archetype,
            feature_params=feature_params,
        )
        contract.assert_valid()
        return contract
