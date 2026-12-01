//! Generated from locales/ by scripts/codegen/sync_i18n_catalog.py --write.
//! Keys are the exact keys in drawing.json and diagnostics.json.

pub const SUPPORTED_LOCALES: &[&str] = &["en", "zh-CN", "ja", "de"];
pub const I18N_NAMESPACES: &[&str] = &[
    "common",
    "workbench",
    "commands",
    "modeling",
    "drawing",
    "diagnostics",
    "desktop",
    "ai",
];
const DEFAULT_LOCALE_INDEX: usize = 0;

pub const DRAWING_LABEL_KEYS: &[&str] = &[
    "drawing.dimension.roughness",
    "drawing.dimension.tolerance",
    "drawing.notes.heading",
    "drawing.notes.units",
    "drawing.projection.firstAngle",
    "drawing.projection.thirdAngle",
    "drawing.titleBlock.approver",
    "drawing.titleBlock.checker",
    "drawing.titleBlock.date",
    "drawing.titleBlock.designer",
    "drawing.titleBlock.drawingNumber",
    "drawing.titleBlock.mass",
    "drawing.titleBlock.material",
    "drawing.titleBlock.partName",
    "drawing.titleBlock.revision",
    "drawing.titleBlock.scale",
    "drawing.titleBlock.sheetCount",
    "drawing.titleBlock.title",
    "drawing.view.detail",
    "drawing.view.section",
];

static DRAWING_LABEL_TEMPLATES: &[[&str; 20]] = &[
    [
        "Surface roughness",
        "Tolerance",
        "Notes",
        "Dimensions are in {unit} unless otherwise specified.",
        "First-angle projection",
        "Third-angle projection",
        "Approved by",
        "Checked by",
        "Date",
        "Designed by",
        "Drawing number",
        "Mass",
        "Material",
        "Part name",
        "Revision",
        "Scale",
        "Sheet {index} of {total}",
        "Title block",
        "Detail {label}",
        "Section {label}",
    ],
    [
        "表面粗糙度",
        "公差",
        "技术要求",
        "除另有说明外，尺寸单位为 {unit}。",
        "第一角画法",
        "第三角画法",
        "批准",
        "审核",
        "日期",
        "设计",
        "图样代号",
        "质量",
        "材料",
        "零件名称",
        "修订版次",
        "比例",
        "第 {index} 张，共 {total} 张",
        "标题栏",
        "局部放大图 {label}",
        "剖视图 {label}",
    ],
    [
        "表面粗さ",
        "公差",
        "注記",
        "特記のない寸法の単位は {unit} とする。",
        "第一角法",
        "第三角法",
        "承認",
        "照査",
        "日付",
        "設計",
        "図面番号",
        "質量",
        "材質",
        "部品名",
        "改訂番号",
        "尺度",
        "全 {total} 枚中 {index} 枚目",
        "表題欄",
        "詳細図 {label}",
        "断面図 {label}",
    ],
    [
        "Oberflächenrauheit",
        "Toleranz",
        "Hinweise",
        "Maße in {unit}, sofern nicht anders angegeben.",
        "Projektionsmethode 1",
        "Projektionsmethode 3",
        "Freigegeben",
        "Geprüft",
        "Datum",
        "Konstruiert",
        "Zeichnungsnummer",
        "Masse",
        "Werkstoff",
        "Teilebenennung",
        "Änderungsstand",
        "Maßstab",
        "Blatt {index} von {total}",
        "Schriftfeld",
        "Einzelheit {label}",
        "Schnitt {label}",
    ],
];

pub const DIAGNOSTIC_MESSAGE_KEYS: &[&str] = &[
    "diag.e102.unit_mismatch",
    "diag.e400.invalid_command",
    "diag.e404.node_not_found",
    "diag.e422.validation_failed",
];

static DIAGNOSTIC_MESSAGE_TEMPLATES: &[[&str; 4]] = &[
    [
        "Incompatible units: expected {expectedUnit}, got {actualUnit}.",
        "Command {command} is invalid: {reason}.",
        "Node {nodeId} was not found.",
        "Model validation failed: {reason}.",
    ],
    [
        "单位不相容：应为 {expectedUnit}，实际为 {actualUnit}。",
        "命令 {command} 无效：{reason}。",
        "找不到节点 {nodeId}。",
        "模型验证失败：{reason}。",
    ],
    [
        "単位が適合しません。期待値は {expectedUnit}、実際の値は {actualUnit} です。",
        "コマンド {command} は無効です。理由：{reason}。",
        "ノード {nodeId} が見つかりません。",
        "モデルの検証に失敗しました。理由：{reason}。",
    ],
    [
        "Nicht kompatible Einheiten: {expectedUnit} erwartet, {actualUnit} erhalten.",
        "Der Befehl {command} ist ungültig: {reason}.",
        "Knoten {nodeId} wurde nicht gefunden.",
        "Die Modellprüfung ist fehlgeschlagen: {reason}.",
    ],
];

fn tags_match(input: &str, canonical: &str) -> bool {
    input.len() == canonical.len()
        && input.bytes().zip(canonical.bytes()).all(|(left, right)| {
            left.eq_ignore_ascii_case(&right) || (left == b'_' && right == b'-')
        })
}

fn locale_index(locale: &str) -> usize {
    let mut tag = locale.trim();
    if !tag.split(['-', '_']).all(|part| {
        !part.is_empty() && part.len() <= 8 && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    }) {
        return DEFAULT_LOCALE_INDEX;
    }

    loop {
        if let Some(index) = SUPPORTED_LOCALES
            .iter()
            .position(|canonical| tags_match(tag, canonical))
        {
            return index;
        }
        match tag.rsplit_once(['-', '_']) {
            Some((base, _)) => tag = base,
            None => break,
        }
    }

    // A language with only regional catalogs uses the first one in manifest order.
    SUPPORTED_LOCALES
        .iter()
        .position(|canonical| {
            canonical
                .split_once('-')
                .is_some_and(|(language, _)| language.eq_ignore_ascii_case(tag))
        })
        .unwrap_or(DEFAULT_LOCALE_INDEX)
}

/// Look up a drawing label or ICU template by its catalog key.
pub fn lookup_drawing_label(locale: &str, key: &str) -> Option<&'static str> {
    let index = DRAWING_LABEL_KEYS.binary_search(&key).ok()?;
    Some(DRAWING_LABEL_TEMPLATES[locale_index(locale)][index])
}

/// Look up an ICU diagnostic template by its catalog key.
pub fn lookup_diagnostic_template(locale: &str, key: &str) -> Option<&'static str> {
    let index = DIAGNOSTIC_MESSAGE_KEYS.binary_search(&key).ok()?;
    Some(DIAGNOSTIC_MESSAGE_TEMPLATES[locale_index(locale)][index])
}
