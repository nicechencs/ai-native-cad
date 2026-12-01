"""Recognize known gaps before turning a prompt into template geometry."""

from __future__ import annotations

import json
import re
import unicodedata
from pathlib import Path


_RULES = tuple(
    (rule["id"], rule["label"], re.compile(rule["pattern"], re.ASCII))
    for rule in json.loads(Path(__file__).with_name("unsupported_features.json").read_text(encoding="utf-8"))
)


SEMANTIC_FEATURE_GUIDANCE = (
    "Prefer create_spur_gear or create_helical_gear for involute gears, "
    "create_keyway_bore for keyed bores, and create_helical_spring for compression springs. "
    "Use ellipse or parametric_curve for analytic sketch curves, kind=parametric in create_curve_3d "
    "for spatial formula curves, and sketch_pattern entries in create_sketch.patterns for repeated entities. "
    "Keep these features analytic and editable. Avoid approximations made of segmented polygons. "
    "Use extrude_sketch.depth_spec with through_all, up_to_next, or up_to_face for geometric termination. "
    "Avoid guessing an oversized extrusion distance. Retain the required distance DimInput. "
)


class UnsupportedFeaturesError(ValueError):
    def __init__(self, features: list[str], labels: list[str]) -> None:
        self.features = features
        super().__init__(f"自然语言建模暂不支持：{'、'.join(labels)}。未生成模型。")


def check_template_prompt(prompt: str) -> None:
    normalized = unicodedata.normalize("NFKC", prompt).lower()
    matches = [(feature, label) for feature, label, pattern in _RULES if pattern.search(normalized)]
    if matches:
        raise UnsupportedFeaturesError([feature for feature, _ in matches], [label for _, label in matches])
