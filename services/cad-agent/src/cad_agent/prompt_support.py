"""Recognize known gaps before turning a prompt into template geometry."""

from __future__ import annotations

import json
import re
import unicodedata
from pathlib import Path

from .i18n_lexicon import normalize_locale


_RULES = tuple(
    (rule["id"], rule["labels"], re.compile(rule["pattern"], re.IGNORECASE))
    for rule in json.loads(Path(__file__).with_name("unsupported_features.json").read_text(encoding="utf-8"))
)
_LABELS = {feature: labels for feature, labels, _ in _RULES}
_ERROR_TEXT = {
    "zh-CN": ("、", "自然语言建模暂不支持：{features}。未生成模型。"),
    "en": (", ", "Natural-language modeling does not yet support {features}. No model was generated."),
    "ja": ("、", "自然言語によるモデリングは、{features}にまだ対応していません。モデルは生成されませんでした。"),
    "de": (", ", "Die Modellierung per Texteingabe unterstützt derzeit Folgendes nicht: {features}. Es wurde kein Modell erstellt."),
}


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
    def __init__(self, features: list[str], labels: list[str], locale: str | None = None) -> None:
        self.features = features
        self.labels = labels
        super().__init__(self.localized_message(locale))

    def localized_message(self, locale: str | None = None) -> str:
        language = "zh-CN" if locale is None or not locale.strip() else normalize_locale(locale)
        joiner, template = _ERROR_TEXT.get(language, _ERROR_TEXT["en"])
        labels = self.labels
        if language != "zh-CN" and len(self.features) == len(labels):
            labels = [
                _LABELS[feature].get(language, _LABELS[feature].get("en", label))
                if feature in _LABELS and label == _LABELS[feature].get("zh-CN") else label
                for feature, label in zip(self.features, labels)
            ]
        return template.format(features=joiner.join(labels))


def check_template_prompt(prompt: str, locale: str | None = None) -> None:
    normalized = unicodedata.normalize("NFKC", prompt)
    matches = [
        (feature, labels.get("zh-CN") or labels.get("en") or feature)
        for feature, labels, pattern in _RULES
        if pattern.search(normalized)
    ]
    if matches:
        raise UnsupportedFeaturesError(
            [feature for feature, _ in matches], [label for _, label in matches], locale=locale,
        )
