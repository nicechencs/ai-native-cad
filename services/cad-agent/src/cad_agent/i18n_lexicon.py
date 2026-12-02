"""Normalize multilingual CAD input and resolve terminology and display messages."""

from __future__ import annotations

import json
import os
import re
import sys
import unicodedata
from functools import cache
from pathlib import Path
from typing import Any

from ._i18n_terminology import CONCEPT_ALIASES_BY_LOCALE, SUPPORTED_LOCALES

# Extra input forms and concepts used by the agent's deterministic parser.
_AGENT_ALIASES = {
    "thread": ("thread", "threads", "threaded", "螺纹", "攻丝", "ねじ", "ネジ", "Gewinde"),
    "stainless_steel": ("stainless steel", "不锈钢", "ステンレス鋼", "ステンレス", "Edelstahl"),
    "extrusion_profile": (
        "extrusion profile", "铝型材", "押出形材", "アルミ形材", "アルミフレーム", "押し出し形材",
        "Strangpressprofil", "Aluminiumprofil", "Aluprofil",
    ),
    "through_hole": (
        "through holes", "through-holes", "貫通孔", "通し孔",
        "Durchgangsbohrungen", "Durchgangslöcher",
    ),
    "blind_hole": ("blind hole", "blind holes", "盲孔", "止まり穴", "止め穴", "Sackloch", "Sacklöcher"),
    "counterbore": ("counterbores", "Senkbohrung", "Senkbohrungen", "ザグリ穴", "座グリ"),
    "countersink": ("countersinks", "皿ザグリ"),
    "tapped_hole": ("tapped holes", "threaded holes", "Gewindebohrungen", "ネジ穴"),
    "hole": (
        "holes", "Lagerbohrung", "Lagerbohrungen", "Zentrierbohrung", "Zentrierbohrungen",
        "Befestigungsbohrung", "Befestigungsbohrungen",
    ),
    "flange": ("flanges", "Lagerflansch", "Flanschplatte"),
    "fillet": (
        "fillets", "Verrundungen", "Abrundungen", "Außenverrundung", "Außenverrundungen",
        "verrunden", "abrunden", "アール",
    ),
    "chamfer": ("chamfers", "Fasen", "C面"),
    "enclosure": (
        "enclosure", "壳体", "外壳", "筐体", "ハウジング", "ケース",
        "Gehäuse", "Steuergehäuse", "Lagergehäuse", "Flanschlagergehäuse",
    ),
    "bearing": ("bearing", "轴承", "軸受", "ベアリング", "Wälzlager", "Kugellager"),
    "bracket": ("bracket", "brackets", "支架", "ブラケット", "L型ブラケット", "Halterung", "Winkelhalter", "Motorhalterung", "L-Halterung"),
    "ellipse": ("ellipse", "椭圆", "楕円", "Ellipse", "elliptisch"),
    "gear": ("gear", "齿轮", "歯車", "ギヤ", "ギア", "Zahnrad", "Zahnräder", "Stirnrad"),
    "spring": ("spring", "弹簧", "ばね", "バネ", "スプリング", "Feder", "Druckfeder"),
    "wall_thickness": ("板厚",),
}
_GERMAN_COMPOUND_ROOTS: tuple[tuple[str, str], ...] = (
    ("durchgangsbohrung", "through_hole"),
    ("gewindebohrung", "tapped_hole"),
    ("senkbohrung", "counterbore"),
    ("bohrung", "hole"),
    ("senkung", "counterbore"),
    ("sackloch", "blind_hole"),
    ("verrundung", "fillet"),
    ("abrundung", "fillet"),
    ("halterung", "bracket"),
    ("gehäuse", "enclosure"),
    ("gehaeuse", "enclosure"),
    ("flansch", "flange"),
)
_KANA = re.compile(r"[ぁ-ゖァ-ヺㇰ-ㇿ]")
_HAN = re.compile(r"[㐀-鿿\U00020000-\U000323af]")
_LATIN_WORD = r"[0-9A-Za-z_À-ÖØ-öø-ÿẞ]"
_LATIN_LETTER_OR_UNDERSCORE = r"[A-Za-z_À-ÖØ-öø-ÿẞ]"
_GERMAN_WORD_TOKEN = re.compile(r"[a-zäöüßẞ]{5,}")
_GERMAN_WORDS = re.compile(
    r"(?:\b(?:extrudieren|fasen?|verrunden|abrunden|edelstahl|werkstoff|blech(?:teil)?|"
    r"baugruppe|strangpressprofil|zahnrad|zahnräder|stirnrad|passfedernut|schraubenfeder|"
    r"draufsicht|vorderansicht|seitenansicht|schnittansicht|detailansicht|laenge|breite|hoehe|"
    r"wandst(?:ä|ae)rke|durchmesser|außendurchmesser|erstelle|fertige|entwirf|modelliere|"
    r"verl(?:ä|ae)ngern|vergr(?:ö|oe)(?:ß|ss)ern|verk(?:ü|ue)rzen)\b|"
    r"[a-zäöüß]*bohrung(?:en)?|[a-zäöüß]*senkung(?:en)?|gewinde[a-zäöüß]*|"
    r"[a-zäöüß]*verrundung(?:en)?|[a-zäöüß]*abrundung(?:en)?|"
    r"[a-zäöüß]*flansch[a-zäöüß]*|[a-zäöüß]*sackl(?:och|öcher)|"
    r"[a-zäöüß]*halterung(?:en)?|[a-zäöüß]*geh(?:ä|ae)use)",
    re.IGNORECASE,
)

# Tokenize brackets along with numbers so commas in calls, tuples and arrays stay intact.
_NUMERIC_TOKEN = re.compile(
    r"(?P<bracket>[()\[\]{}])|"
    r"(?:(?<![0-9A-Za-z_.,])|(?<=[rm])|(?<=\d[xX]))"
    r"(?P<whole>\d+)(?P<separator>,|[ \t]+komma[ \t]+)(?P<fraction>\d+)(?!\d|\.\d)",
    re.IGNORECASE,
)
_LENGTH_UNIT = (
    r"(?:millimet(?:er|re)s?|zentimet(?:er|re)s?|centimet(?:er|re)s?|met(?:er|re)s?|"
    r"inch(?:es)?|zoll|mm|cm|m|毫米|公厘|厘米|公分|米|公尺|英寸|"
    r"ミリ(?:メートル)?|センチ(?:メートル)?|メートル|インチ)"
)
_MEASUREMENT_AFTER = re.compile(
    rf"\s*(?:{_LENGTH_UNIT}|k?n|deg|grad|°|度|(?:kg|g)\s*/\s*m)(?![0-9A-Za-z_])",
    re.IGNORECASE,
)
_DIMENSION_CHAIN_AFTER = re.compile(r"\s*[x×*]\s*\d", re.IGNORECASE)
_DIMENSION_BEFORE = re.compile(r"(?:[=Øø⌀∅Φφ]|\bR)\s*[+-]?\s*$", re.IGNORECASE)
_DIMENSION_CHAIN_BEFORE = re.compile(r"(?<![0-9A-Za-z_])\d+(?:[.,]\d+)?\s*[x×*]\s*$", re.IGNORECASE)
_THREAD_BEFORE = re.compile(r"(?<![0-9A-Za-z_])M(?:\s*\d+(?:[.,]\d+)?\s*[x×*])?\s*$", re.IGNORECASE)
_FUNC_CALL_BEFORE = re.compile(
    r"(?<![0-9A-Za-z_])(?:"
    r"[a-z]+_[a-z0-9_]+"
    r"|(?!M\d)(?:[a-z]+\d+)"
    r"|(?:point|vec|box|rect|rectangle|circle|arc|line|ellipse|polygon|polyline|"
    r"spline|helix|cylinder|sphere|cone|torus|frame|plane|pose|sketch|extrude|"
    r"revolve|sweep|loft|fillet|chamfer|shell|hole|mirror|pattern|translate|"
    r"rotate|scale|sin|cos|tan|asin|acos|atan|sqrt|abs|min|max|pow|exp|log|"
    r"clamp|lerp|dot|cross|norm|tuple|list|set|dict|f|g|h)"
    r")$",
    re.IGNORECASE,
)
_WORD_AFTER = re.compile(r"[A-Za-z_]")
_LIST_AFTER = re.compile(r",\s*[+-]?\d")
_PLACEHOLDER = re.compile(r"\{([a-zA-Z_][a-zA-Z_0-9]*)\}")
_LOCALE_TAG_RE = re.compile(r"^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{1,8})*$", re.ASCII)


@cache
def _catalog(relative_path: str, repo_root: str | None) -> dict[str, Any]:
    here = Path(__file__).resolve().parent
    roots = [Path(repo_root)] if repo_root else []
    roots += [here, *here.parents, Path(sys.prefix), Path(sys.executable).resolve().parent]
    for root in dict.fromkeys(roots):
        for directory in (root / "locales", root / "resources" / "locales"):
            try:
                data = json.loads((directory / relative_path).read_text(encoding="utf-8"))
            except (OSError, ValueError):
                continue
            if isinstance(data, dict):
                return data
    return {}


@cache
def _locale_settings(repo_root: str | None) -> tuple[str, dict[str, dict[str, Any]]]:
    manifest = _catalog("manifest.json", repo_root)
    settings = {code: {} for code in SUPPORTED_LOCALES}
    entries = manifest.get("supported_locales")
    if isinstance(entries, list):
        for entry in entries:
            if isinstance(entry, dict) and entry.get("code") in SUPPORTED_LOCALES:
                settings[entry["code"]] = entry
    source = manifest.get("source_locale")
    return (source if source in SUPPORTED_LOCALES else "en"), settings


def normalize_locale(locale: str | None) -> str:
    """Return the supported locale for a language, with the catalog source as fallback."""
    source, settings = _locale_settings(os.environ.get("AICAD_REPO_ROOT"))
    raw = (locale or "").strip().split("@", 1)[0].split(".", 1)[0].replace("_", "-")
    if not _LOCALE_TAG_RE.fullmatch(raw):
        return source
    primary = raw.casefold().split("-", 1)[0]
    return next((code for code in settings if code.split("-", 1)[0].lower() == primary), source)


def detect_prompt_locale(text: str) -> str:
    """Infer a supported locale from script and common German engineering vocabulary."""
    text = unicodedata.normalize("NFKC", text)
    if _KANA.search(text):
        return "ja"
    if _HAN.search(text):
        return "zh-CN"
    if re.search(r"[äöüßẞ]|\d\s+komma\s+\d", text, re.IGNORECASE) or _GERMAN_WORDS.search(text):
        return "de"
    return "en"


def normalize_user_prompt(text: str, locale: str | None = None) -> str:
    """Normalize width and unambiguous measurement decimals while preserving coordinate syntax."""
    text = unicodedata.normalize("NFKC", text)
    language = normalize_locale(locale) if locale else detect_prompt_locale(text)
    _, settings = _locale_settings(os.environ.get("AICAD_REPO_ROOT"))
    comma_locale = settings[language].get("locale_decimal_separator", "," if language == "de" else ".") == ","
    brackets: list[bool] = []

    def normalize_token(match: re.Match[str]) -> str:
        token = match.group()
        before = text[max(0, match.start() - 64):match.start()]
        if match["bracket"]:
            if token in "([{":
                brackets.append(token != "(" or bool(_FUNC_CALL_BEFORE.search(before)))
            elif brackets:
                brackets.pop()
            return token
        after = text[match.end():match.end() + 64]
        if any(brackets) or _LIST_AFTER.match(after) or not comma_locale:
            return token
        measurement = _MEASUREMENT_AFTER.match(after) or _DIMENSION_CHAIN_AFTER.match(after)
        thread = _THREAD_BEFORE.search(before)
        dimension = _DIMENSION_BEFORE.search(before) or _DIMENSION_CHAIN_BEFORE.search(before)
        if before.endswith(("r", "R", "m", "M")) and not (thread or dimension):
            return token
        if _WORD_AFTER.match(after) and not measurement:
            return token
        if match["separator"] == "," and not (measurement or thread or dimension):
            return token
        return f"{match['whole']}.{match['fraction']}"

    return _NUMERIC_TOKEN.sub(normalize_token, text)


@cache
def terminology_pattern(*concept_ids: str) -> str:
    """Build a regex fragment for canonical concepts in all supported languages."""
    wanted = set(concept_ids)
    terms = {
        term: concept for aliases in CONCEPT_ALIASES_BY_LOCALE.values()
        for term, concept in aliases.items() if concept in wanted
    }
    for concept in wanted:
        for term in _AGENT_ALIASES.get(concept, ()):
            terms.setdefault(term.casefold(), concept)
    alternatives = []
    for term in sorted(terms, key=lambda term: (-len(term), term)):
        if term == "度":
            pattern = r"(?:(?<=\d)|(?<=\d[ \t]))度"
        elif term == "米":
            pattern = r"(?<![微纳毫厘分千])米"
        elif term == "m":
            pattern = (
                r"(?<![A-Za-z_À-ÖØ-öø-ÿẞµμ])(?<![A-Za-z]-)(?<![A-Za-z]–)m"
                r"(?![0-9A-Za-z_À-ÖØ-öø-ÿẞ])(?!\s*=)(?!\s*[-–]\s*[A-Za-z])"
            )
        else:
            pattern = re.escape(term).replace(r"\ ", r"\s+")
            if re.fullmatch(_LATIN_WORD, term[0]):
                before = _LATIN_LETTER_OR_UNDERSCORE if terms[term].startswith("unit_") else _LATIN_WORD
                pattern = rf"(?<!{before}){pattern}"
            if re.fullmatch(_LATIN_WORD, term[-1]):
                pattern = rf"{pattern}(?!{_LATIN_WORD})"
        alternatives.append(pattern)
    return "(?:" + "|".join(alternatives) + ")" if alternatives else r"(?!)"


@cache
def _concept_lookup(locale: str) -> tuple[dict[str, str], re.Pattern[str]]:
    index: dict[str, str] = {}
    for code in (*SUPPORTED_LOCALES, locale):
        index.update(CONCEPT_ALIASES_BY_LOCALE[code])
    for concept, terms in _AGENT_ALIASES.items():
        for term in terms:
            index.setdefault(term.casefold(), concept)
    # Match longer phrases first, e.g. a tapped hole is one concept.
    return index, re.compile(terminology_pattern(*sorted(set(index.values()))))


def _compound_concept(word: str) -> str | None:
    for root, concept in _GERMAN_COMPOUND_ROOTS:
        if len(word) > len(root) and (word.endswith(root) or word.startswith(root)):
            return concept
    return None


def canonicalize_terminology(text: str, locale: str | None = None) -> dict[str, Any]:
    """Return the locale, normalized text, canonical concepts and matching material IDs."""
    from .stdlib_digest import StdlibDigestError, load_material_records, match_material_records

    language = normalize_locale(locale) if locale else detect_prompt_locale(text)
    normalized = normalize_user_prompt(text, language)
    folded = normalized.casefold()
    index, pattern = _concept_lookup(language)
    matches: list[tuple[int, str]] = []
    covered: list[tuple[int, int]] = []
    for match in pattern.finditer(folded):
        matches.append((match.start(), index[" ".join(match.group().split())]))
        covered.append((match.start(), match.end()))
    for word_match in _GERMAN_WORD_TOKEN.finditer(folded):
        start, end = word_match.start(), word_match.end()
        if any(not (end <= c_start or start >= c_end) for c_start, c_end in covered):
            continue
        concept = _compound_concept(word_match.group())
        if concept is not None:
            matches.append((start, concept))
    matches.sort(key=lambda item: item[0])
    concepts = list(dict.fromkeys(concept for _, concept in matches))
    try:
        materials = [row["id"] for row in match_material_records(normalized, load_material_records())]
    except StdlibDigestError:
        materials = []
    return {"locale": language, "normalized_text": normalized, "concepts": concepts, "materials": materials}


def format_agent_message(key: str, locale: str | None = None, *, fallback: str | None = None, **args: Any) -> str:
    """Format a progress or diagnostic message with simple named placeholders."""
    root = os.environ.get("AICAD_REPO_ROOT")
    source, _ = _locale_settings(root)
    language = normalize_locale(locale)
    for code in dict.fromkeys((language, source)):
        for namespace in ("ai", "diagnostics"):
            template = _catalog(f"{code}/{namespace}.json", root).get(key)
            if not isinstance(template, str):
                continue
            literal = _PLACEHOLDER.sub("", template)
            if "{" not in literal and "}" not in literal and all(name in args for name in _PLACEHOLDER.findall(template)):
                return _PLACEHOLDER.sub(lambda match: str(args[match[1]]), template)
    return key if fallback is None else fallback
