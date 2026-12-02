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
    "drawing.assembly.occludedSectionReason",
    "drawing.bend.allowance",
    "drawing.bend.angle",
    "drawing.bend.curl",
    "drawing.bend.deduction",
    "drawing.bend.direction",
    "drawing.bend.down",
    "drawing.bend.feature",
    "drawing.bend.flatPatternLabel",
    "drawing.bend.hemDown",
    "drawing.bend.hemUp",
    "drawing.bend.id",
    "drawing.bend.innerRadius",
    "drawing.bend.kFactor",
    "drawing.bend.summaryNote",
    "drawing.bend.up",
    "drawing.bom.internalPart",
    "drawing.bom.item",
    "drawing.bom.material",
    "drawing.bom.name",
    "drawing.bom.partNo",
    "drawing.bom.qty",
    "drawing.bom.remark",
    "drawing.bom.unitMass",
    "drawing.chart.deflectionAxis",
    "drawing.chart.forceAxis",
    "drawing.chart.springTitle",
    "drawing.dimension.roughness",
    "drawing.dimension.tolerance",
    "drawing.notes.generalTolerance",
    "drawing.notes.heading",
    "drawing.notes.sheetThickness",
    "drawing.notes.units",
    "drawing.projection.firstAngle",
    "drawing.projection.thirdAngle",
    "drawing.titleBlock.approver",
    "drawing.titleBlock.changeDoc",
    "drawing.titleBlock.checker",
    "drawing.titleBlock.date",
    "drawing.titleBlock.designer",
    "drawing.titleBlock.drafter",
    "drawing.titleBlock.drawingNumber",
    "drawing.titleBlock.mark",
    "drawing.titleBlock.mass",
    "drawing.titleBlock.material",
    "drawing.titleBlock.organization",
    "drawing.titleBlock.partName",
    "drawing.titleBlock.process",
    "drawing.titleBlock.projection",
    "drawing.titleBlock.qty",
    "drawing.titleBlock.reviewer",
    "drawing.titleBlock.revision",
    "drawing.titleBlock.scale",
    "drawing.titleBlock.sheetCount",
    "drawing.titleBlock.signature",
    "drawing.titleBlock.stage",
    "drawing.titleBlock.standardizer",
    "drawing.titleBlock.title",
    "drawing.titleBlock.zone",
    "drawing.view.detail",
    "drawing.view.section",
];

static DRAWING_LABEL_TEMPLATES: &[[&str; 61]] = &[
    [
        "Assembly part \"{partName}\" is occluded in standard orthographic views; enable Section A-A to expose internal structure.",
        "Bend allowance",
        "Bend angle",
        "Curl",
        "Bend deduction",
        "Direction",
        "Down",
        "Feature",
        "Flat pattern {scale}",
        "Hem down",
        "Hem up",
        "Bend ID",
        "Inner radius",
        "K-factor",
        "Thickness {thickness} mm · Inner radius {radius} mm · K-factor {kFactor} · Flat size {width} × {height} mm · Area {area} mm²",
        "Up",
        "Internal part",
        "Item",
        "Material",
        "Part name",
        "Part number",
        "Quantity",
        "Remarks",
        "Unit mass",
        "Deflection",
        "Force",
        "Spring characteristic",
        "Surface roughness",
        "Tolerance",
        "General tolerance: {value}",
        "Notes",
        "Sheet thickness t = {thickness} mm, default bend R{radius}",
        "Dimensions are in {unit} unless otherwise specified.",
        "First-angle projection",
        "Third-angle projection",
        "Approved by",
        "Change document",
        "Checked by",
        "Date",
        "Designed by",
        "Drawn by",
        "Drawing number",
        "Mark",
        "Mass",
        "Material",
        "Organization",
        "Part name",
        "Process review",
        "Projection",
        "Quantity",
        "Reviewed by",
        "Revision",
        "Scale",
        "Sheet {index} of {total}",
        "Signature",
        "Stage",
        "Standards check",
        "Title block",
        "Zone",
        "Detail {label}",
        "Section {label}",
    ],
    [
        "装配体零件「{partName}」在当前正投影视图中被遮挡，建议启用剖视 A-A 暴露内部结构。",
        "折弯余量",
        "折弯角度",
        "卷边",
        "折弯扣除",
        "折弯方向",
        "向下",
        "特征",
        "展开图 {scale}",
        "向下压边",
        "向上压边",
        "折弯编号",
        "内半径",
        "K 因子",
        "板厚 {thickness} mm · 内半径 {radius} mm · K 因子 {kFactor} · 展开尺寸 {width} × {height} mm · 面积 {area} mm²",
        "向上",
        "内部零件",
        "序号",
        "材料",
        "名称",
        "零件号",
        "数量",
        "备注",
        "单件质量",
        "变形量",
        "力",
        "弹簧特性曲线",
        "表面粗糙度",
        "公差",
        "未注公差：{value}",
        "技术要求",
        "板厚 t = {thickness} mm，默认折弯 R{radius}",
        "除另有说明外，尺寸单位为 {unit}。",
        "第一角画法",
        "第三角画法",
        "批准",
        "更改文件号",
        "审核",
        "日期",
        "设计",
        "制图",
        "图样代号",
        "标记",
        "质量",
        "材料",
        "单位",
        "零件名称",
        "工艺",
        "投影法",
        "处数",
        "审定",
        "修订版次",
        "比例",
        "第 {index} 张，共 {total} 张",
        "签名",
        "阶段",
        "标准化",
        "标题栏",
        "分区",
        "局部放大图 {label}",
        "剖视图 {label}",
    ],
    [
        "アセンブリ部品「{partName}」は標準の正投影図で隠れているため、断面 A-A を有効にして内部構造を表示してください。",
        "曲げ伸び",
        "曲げ角度",
        "カール",
        "曲げ控除",
        "曲げ方向",
        "下曲げ",
        "フィーチャー",
        "展開図 {scale}",
        "下向きヘミング",
        "上向きヘミング",
        "曲げ番号",
        "内側半径",
        "K ファクター",
        "板厚 {thickness} mm · 内側半径 {radius} mm · K ファクター {kFactor} · 展開寸法 {width} × {height} mm · 面積 {area} mm²",
        "上曲げ",
        "内部部品",
        "項番",
        "材質",
        "部品名",
        "部品番号",
        "数量",
        "備考",
        "単体質量",
        "たわみ",
        "荷重",
        "ばね特性曲線",
        "表面粗さ",
        "公差",
        "一般公差: {value}",
        "注記",
        "板厚 t = {thickness} mm、既定曲げ R{radius}",
        "特記のない寸法の単位は {unit} とする。",
        "第一角法",
        "第三角法",
        "承認",
        "変更文書番号",
        "照査",
        "日付",
        "設計",
        "製図",
        "図面番号",
        "記号",
        "質量",
        "材質",
        "組織名",
        "部品名",
        "工程確認",
        "投影法",
        "箇所数",
        "審査",
        "改訂番号",
        "尺度",
        "全 {total} 枚中 {index} 枚目",
        "署名",
        "段階",
        "規格確認",
        "表題欄",
        "区画",
        "詳細図 {label}",
        "断面図 {label}",
    ],
    [
        "Das Baugruppenteil „{partName}“ ist in den orthografischen Standardansichten verdeckt; aktivieren Sie Schnitt A-A, um die Innenstruktur sichtbar zu machen.",
        "Biegezugabe",
        "Biegewinkel",
        "Umschlag",
        "Biegeverkürzung",
        "Biegerichtung",
        "Nach unten",
        "Formelement",
        "Abwicklung {scale}",
        "Falz nach unten",
        "Falz nach oben",
        "Biegenummer",
        "Innenradius",
        "K-Faktor",
        "Blechdicke {thickness} mm · Innenradius {radius} mm · K-Faktor {kFactor} · Abwicklung {width} × {height} mm · Fläche {area} mm²",
        "Nach oben",
        "Internes Teil",
        "Pos.",
        "Werkstoff",
        "Benennung",
        "Teilenummer",
        "Menge",
        "Bemerkung",
        "Stückmasse",
        "Federweg",
        "Kraft",
        "Federkennlinie",
        "Oberflächenrauheit",
        "Toleranz",
        "Allgemeintoleranz: {value}",
        "Hinweise",
        "Blechdicke t = {thickness} mm, Standardbiegeradius R{radius}",
        "Maße in {unit}, sofern nicht anders angegeben.",
        "Projektionsmethode 1",
        "Projektionsmethode 3",
        "Freigegeben",
        "Änderungsdokument",
        "Geprüft",
        "Datum",
        "Konstruiert",
        "Gezeichnet von",
        "Zeichnungsnummer",
        "Kennzeichen",
        "Masse",
        "Werkstoff",
        "Organisation",
        "Teilebenennung",
        "Fertigungsprüfung",
        "Projektionsmethode",
        "Anzahl",
        "Freigabeprüfung",
        "Änderungsstand",
        "Maßstab",
        "Blatt {index} von {total}",
        "Unterschrift",
        "Phase",
        "Normprüfung",
        "Schriftfeld",
        "Feld",
        "Einzelheit {label}",
        "Schnitt {label}",
    ],
];

pub const DIAGNOSTIC_MESSAGE_KEYS: &[&str] = &[
    "diag.e002.syntax_error",
    "diag.e101.undefined_identifier",
    "diag.e102.dimensional_mismatch",
    "diag.e102.unit_mismatch",
    "diag.e103.type_mismatch",
    "diag.e104.argument_error",
    "diag.e105.division_by_zero",
    "diag.e110.tier_violation",
    "diag.e120.constraint_error",
    "diag.e201.boolean_failed",
    "diag.e202.kernel_error",
    "diag.e203.import_failed",
    "diag.e204.mesh_failed",
    "diag.e301.internal_error",
    "diag.e400.invalid_command",
    "diag.e404.node_not_found",
    "diag.e422.validation_failed",
    "diag.fallback.with_code",
];

static DIAGNOSTIC_MESSAGE_TEMPLATES: &[[&str; 18]] = &[
    [
        "Syntax error: {detail}",
        "Undefined identifier: {name}",
        "Incompatible dimensions: {detail}",
        "Incompatible units: expected {expectedUnit}, got {actualUnit}.",
        "Type mismatch: expected {expected}, got {actual}.",
        "Invalid argument: {detail}",
        "Division by zero.",
        "Sync tier {tier} violation: {detail}",
        "Constraint error: {detail}",
        "Boolean operation failed: {detail}",
        "Geometry kernel error: {detail}",
        "Geometry import failed: {detail}",
        "Mesh processing failed: {detail}",
        "Internal error: {detail}",
        "Command {command} is invalid: {reason}.",
        "Node {nodeId} was not found.",
        "Model validation failed: {reason}.",
        "[{code}] {message}",
    ],
    [
        "语法错误：{detail}",
        "未定义的标识符：{name}",
        "量纲不匹配：{detail}",
        "单位不相容：应为 {expectedUnit}，实际为 {actualUnit}。",
        "类型不匹配：应为 {expected}，实际为 {actual}。",
        "实参错误：{detail}",
        "不能除以零。",
        "不符合编辑同步层级 {tier} 的要求：{detail}",
        "约束错误：{detail}",
        "布尔运算失败：{detail}",
        "几何内核错误：{detail}",
        "几何导入失败：{detail}",
        "网格处理失败：{detail}",
        "内部错误：{detail}",
        "命令 {command} 无效：{reason}。",
        "找不到节点 {nodeId}。",
        "模型验证失败：{reason}。",
        "[{code}] {message}",
    ],
    [
        "構文エラー：{detail}",
        "未定義の識別子：{name}",
        "物理次元が一致しません：{detail}",
        "単位が適合しません。期待値は {expectedUnit}、実際の値は {actualUnit} です。",
        "型が一致しません。期待する型は {expected}、実際の型は {actual} です。",
        "引数エラー：{detail}",
        "ゼロで除算できません。",
        "編集同期レベル {tier} の要件を満たしていません：{detail}",
        "拘束エラー：{detail}",
        "ブーリアン演算に失敗しました：{detail}",
        "幾何カーネルエラー：{detail}",
        "形状のインポートに失敗しました：{detail}",
        "メッシュ処理に失敗しました：{detail}",
        "内部エラー：{detail}",
        "コマンド {command} は無効です。理由：{reason}。",
        "ノード {nodeId} が見つかりません。",
        "モデルの検証に失敗しました。理由：{reason}。",
        "[{code}] {message}",
    ],
    [
        "Syntaxfehler: {detail}",
        "Nicht definierter Bezeichner: {name}",
        "Nicht kompatible physikalische Dimensionen: {detail}",
        "Nicht kompatible Einheiten: {expectedUnit} erwartet, {actualUnit} erhalten.",
        "Typkonflikt: {expected} erwartet, {actual} erhalten.",
        "Ungültiges Argument: {detail}",
        "Division durch null.",
        "Anforderung der Synchronisationsstufe {tier} verletzt: {detail}",
        "Fehler bei einer geometrischen Zwangsbedingung: {detail}",
        "Boolesche Operation fehlgeschlagen: {detail}",
        "Fehler im Geometriekern: {detail}",
        "Geometrieimport fehlgeschlagen: {detail}",
        "Netzverarbeitung fehlgeschlagen: {detail}",
        "Interner Fehler: {detail}",
        "Der Befehl {command} ist ungültig: {reason}.",
        "Knoten {nodeId} wurde nicht gefunden.",
        "Die Modellprüfung ist fehlgeschlagen: {reason}.",
        "[{code}] {message}",
    ],
];

fn tags_match(input: &str, canonical: &str) -> bool {
    input.len() == canonical.len()
        && input.bytes().zip(canonical.bytes()).all(|(left, right)| {
            left.eq_ignore_ascii_case(&right) || (left == b'_' && right == b'-')
        })
}

fn locale_index(locale: &str) -> usize {
    let base_tag = locale.trim().split(['.', '@']).next().unwrap_or("");
    if !base_tag.split(['-', '_']).all(|part| {
        !part.is_empty() && part.len() <= 8 && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    }) {
        return DEFAULT_LOCALE_INDEX;
    }

    let mut tag = base_tag;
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

    // Match `<lang>-<script>-<region>` (for example `zh-Hans-CN`) to `<lang>-<region>` before language-only fallback.
    let mut parts = base_tag.split(['-', '_']);
    if let (Some(lang), Some(script), Some(region)) = (parts.next(), parts.next(), parts.next())
        && script.len() == 4
        && script.bytes().all(|byte| byte.is_ascii_alphabetic())
        && let Some(index) = SUPPORTED_LOCALES.iter().position(|canonical| {
            canonical
                .split_once('-')
                .is_some_and(|(c_lang, c_region)| {
                    c_lang.eq_ignore_ascii_case(lang) && c_region.eq_ignore_ascii_case(region)
                })
        })
    {
        return index;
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

/// Resolve a locale tag to its supported catalog, falling back to the source locale.
pub fn normalize_locale(locale: &str) -> &'static str {
    SUPPORTED_LOCALES[locale_index(locale)]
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

/// Look up the unformatted diagnostic message by its catalog key.
pub fn lookup_diagnostic_message(locale: &str, key: &str) -> Option<&'static str> {
    lookup_diagnostic_template(locale, key)
}

/// Replace simple `{arg}` tokens once. Missing arguments and unmatched braces are preserved.
/// Inserted values are treated as literal text.
pub fn format_diagnostic_message(
    locale: &str,
    key: &str,
    args: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let template = lookup_diagnostic_message(locale, key)?;
    let mut message = String::with_capacity(template.len());
    for segment in template.split_inclusive('}') {
        if let Some((prefix, token)) = segment.rsplit_once('{')
            && let Some(name) = token.strip_suffix('}')
            && let Some(value) = args.get(name)
        {
            message.push_str(prefix);
            message.push_str(value);
        } else {
            message.push_str(segment);
        }
    }
    Some(message)
}
