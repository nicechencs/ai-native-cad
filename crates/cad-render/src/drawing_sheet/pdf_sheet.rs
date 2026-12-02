//! Vector drawing PDF and importer for the companion sheet SVG renderer.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use serde::{Deserialize, Serialize};

use super::{
    TextAnchor, VectorLayer, VectorPrimitive, VectorSheet,
    pdf_ttf::{FontFallbackChain, GlyphOutline, is_japanese_locale, is_kana, locale_starts_with},
    text_width,
};

pub use super::pdf_ttf::register_bundled_font_dir;

const POINTS_PER_MM: f64 = 72.0 / 25.4;
const CIRCLE_CONTROL: f64 = 0.552_284_749_830_793_6;

/// How drawing text is represented in a PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PdfFontMode {
    #[default]
    EmbedSubset,
    ReferenceOnly,
    OutlinePaths,
}

impl PdfFontMode {
    /// Accept case-insensitive names with optional underscores, hyphens, or spaces.
    pub fn parse_loose(value: &str) -> Option<Self> {
        let name: String = value
            .chars()
            .filter(|ch| !ch.is_whitespace() && !matches!(ch, '_' | '-'))
            .map(|ch| ch.to_ascii_lowercase())
            .collect();
        match name.as_str() {
            "embedsubset" | "embed" => Some(Self::EmbedSubset),
            "referenceonly" | "reference" => Some(Self::ReferenceOnly),
            "outlinepaths" | "outline" => Some(Self::OutlinePaths),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PdfRenderOptions {
    pub font_mode: PdfFontMode,
    pub locale: Option<String>,
}

/// Write a one-page vector PDF at the sheet's physical size.
pub fn render_pdf(sheet: &VectorSheet) -> Vec<u8> {
    render_pdf_with_options(sheet, &PdfRenderOptions::default())
}

/// Write a one-page vector PDF with the requested font representation and locale.
pub fn render_pdf_with_options(sheet: &VectorSheet, options: &PdfRenderOptions) -> Vec<u8> {
    let mut content = String::new();
    let mut fonts = TextFonts::new(sheet, options);
    let _ = writeln!(
        content,
        "q\n{POINTS_PER_MM:.12} 0 0 {POINTS_PER_MM:.12} 0 0 cm\n0 G\n0 g"
    );
    for item in &sheet.items {
        match item {
            VectorPrimitive::Path {
                layer,
                points,
                closed,
                filled,
            } => {
                let minimum = if *filled { 3 } else { 2 };
                if points.len() < minimum {
                    continue;
                }
                if !*filled {
                    stroke_style(&mut content, layer);
                } else {
                    fill_style(&mut content, layer);
                }
                let [x, y] = points[0];
                let _ = writeln!(content, "{x:.6} {y:.6} m");
                for [x, y] in &points[1..] {
                    let _ = writeln!(content, "{x:.6} {y:.6} l");
                }
                if *closed {
                    content.push_str("h\n");
                }
                content.push_str(if *filled { "f\n" } else { "S\n" });
            }
            VectorPrimitive::Circle {
                layer,
                center_mm,
                radius_mm,
                filled,
            } => {
                if *radius_mm <= 0.0 {
                    continue;
                }
                if !*filled {
                    stroke_style(&mut content, layer);
                } else {
                    fill_style(&mut content, layer);
                }
                circle_path(&mut content, *center_mm, *radius_mm);
                content.push_str(if *filled { "f\n" } else { "S\n" });
            }
            VectorPrimitive::Arc {
                layer,
                center_mm,
                radius_mm,
                start_deg,
                end_deg,
            } => {
                if *radius_mm <= 0.0 || *end_deg <= *start_deg {
                    continue;
                }
                stroke_style(&mut content, layer);
                arc_path(&mut content, *center_mm, *radius_mm, *start_deg, *end_deg);
                content.push_str("S\n");
            }
            VectorPrimitive::Text {
                layer,
                pos_mm,
                text,
                size_mm,
                anchor,
                bold,
                angle_deg,
            } => {
                fill_style(&mut content, layer);
                stroke_color(&mut content, layer);
                write_text(
                    &mut content,
                    &mut fonts,
                    layer,
                    text,
                    *pos_mm,
                    *size_mm,
                    anchor,
                    *bold,
                    *angle_deg,
                );
            }
        }
    }
    content.push_str("Q\n");
    write_pdf(sheet, &content, &fonts)
}

fn fill_style(out: &mut String, layer: &VectorLayer) {
    match layer {
        VectorLayer::DimDangling => out.push_str("0.82 0.14 0.18 rg\n"),
        VectorLayer::BendUp => out.push_str("0.10 0.50 0.22 rg\n"),
        VectorLayer::BendDown => out.push_str("0.04 0.41 0.85 rg\n"),
        _ => out.push_str("0 g\n"),
    }
}

fn stroke_color(out: &mut String, layer: &VectorLayer) {
    match layer {
        VectorLayer::DimDangling => out.push_str("0.82 0.14 0.18 RG\n"),
        VectorLayer::BendUp => out.push_str("0.10 0.50 0.22 RG\n"),
        VectorLayer::BendDown => out.push_str("0.04 0.41 0.85 RG\n"),
        _ => out.push_str("0 G\n"),
    }
}

fn stroke_style(out: &mut String, layer: &VectorLayer) {
    stroke_color(out, layer);
    let _ = write!(out, "{:.6} w\n[", layer.width_mm());
    for dash in layer.dash_mm() {
        let _ = write!(out, " {dash:.6}");
    }
    out.push_str("] 0 d\n");
}

fn circle_path(out: &mut String, [x, y]: [f64; 2], r: f64) {
    let k = r * CIRCLE_CONTROL;
    let (right, top, left, bottom) = (x + r, y + r, x - r, y - r);
    let _ = writeln!(out, "{right:.6} {y:.6} m");
    for [a, b, c, d, e, f] in [
        [right, y + k, x + k, top, x, top],
        [x - k, top, left, y + k, left, y],
        [left, y - k, x - k, bottom, x, bottom],
        [x + k, bottom, right, y - k, right, y],
    ] {
        let _ = writeln!(out, "{a:.6} {b:.6} {c:.6} {d:.6} {e:.6} {f:.6} c");
    }
    out.push_str("h\n");
}

fn arc_path(out: &mut String, [cx, cy]: [f64; 2], r: f64, start_deg: f64, end_deg: f64) {
    let total_rad = (end_deg - start_deg).to_radians();
    let segments = (total_rad / std::f64::consts::FRAC_PI_2).ceil().max(1.0) as usize;
    let step = total_rad / segments as f64;
    let k = (4.0 / 3.0) * (step * 0.25).tan();
    let a_start = start_deg.to_radians();
    let _ = writeln!(
        out,
        "{:.6} {:.6} m",
        cx + r * a_start.cos(),
        cy + r * a_start.sin()
    );
    for i in 0..segments {
        let a0 = a_start + step * i as f64;
        let a1 = a0 + step;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();
        let p1x = cx + r * (c0 - k * s0);
        let p1y = cy + r * (s0 + k * c0);
        let p2x = cx + r * (c1 + k * s1);
        let p2y = cy + r * (s1 - k * c1);
        let ex = cx + r * c1;
        let ey = cy + r * s1;
        let _ = writeln!(out, "{p1x:.6} {p1y:.6} {p2x:.6} {p2y:.6} {ex:.6} {ey:.6} c");
    }
}

// Adobe Helvetica metrics for printable ASCII and the WinAnsi 0x80–0x9F mapping.
const HELVETICA_WIDTHS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];
const HELVETICA_BOLD_WIDTHS: [u16; 95] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611, 975, 722, 722, 722, 722, 667,
    611, 778, 722, 278, 556, 722, 611, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 333, 278, 333, 584, 556, 333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556,
    278, 889, 611, 611, 611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
];
const WIN_ANSI_EXTENDED: &str = "€\0‚ƒ„…†‡ˆ‰Š‹Œ\0Ž\0\0‘’“”•–—˜™š›œ\0žŸ";

fn win_ansi(character: char) -> Option<u8> {
    match character {
        ' '..='~' | '\u{a0}'..='\u{ff}' => Some(character as u8),
        '\0' => None,
        _ => WIN_ANSI_EXTENDED
            .chars()
            .position(|entry| entry == character)
            .map(|index| 128 + index as u8),
    }
}

fn latin_width(character: char, bold: bool) -> u16 {
    let widths = if bold {
        &HELVETICA_BOLD_WIDTHS
    } else {
        &HELVETICA_WIDTHS
    };
    let base = match character {
        ' '..='~' => character,
        'À'..='Å' => 'A',
        'È'..='Ë' => 'E',
        'Ì'..='Ï' => 'I',
        'Ò'..='Ö' | 'Ø' => 'O',
        'Ù'..='Ü' => 'U',
        'à'..='å' => 'a',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ò'..='ö' | 'ø' => 'o',
        'ù'..='ü' => 'u',
        'Ç' => 'C',
        'ç' => 'c',
        'Ñ' => 'N',
        'ñ' => 'n',
        'Ý' | 'Ÿ' => 'Y',
        'ý' | 'ÿ' => 'y',
        'Š' => 'S',
        'š' => 's',
        'Ž' => 'Z',
        'ž' => 'z',
        'Ð' => 'D',
        'ð' => 'o',
        'Þ' => 'P',
        'þ' => 'p',
        '\u{a0}' => ' ',
        '\u{ad}' => '-',
        '…' | '‰' | '—' | 'Æ' | 'Œ' => return 1000,
        'æ' => return 889,
        'œ' => return 944,
        'ß' => return 611,
        '–' => return 556,
        '×' | '÷' | '¬' | '±' => return 584,
        '°' => return 400,
        '·' | '‘' | '’' | '‚' => return if bold { 278 } else { 222 },
        '“' | '”' | '„' => return if bold { 500 } else { 333 },
        _ => return 556,
    };
    widths[(base as u8 - b' ') as usize]
}

// Engineering glyphs not reliably provided by the Adobe-GB1 CMap.
const ENGINEERING_GLYPHS: [(char, &str, u16); 12] = [
    ('⌀', "diameter", 1000),
    ('⌴', "counterbore", 1000),
    ('↧', "depth", 1000),
    ('−', "minus", 1000),
    ('√', "radical", 1000),
    ('α', "alpha", 1000),
    ('β', "beta", 1000),
    ('μ', "mu", 1000),
    ('⌵', "countersink", 1000),
    ('\u{0304}', "combiningmacron", 0),
    ('↑', "arrowup", 1000),
    ('↓', "arrowdown", 1000),
];

fn is_latin_char(ch: char) -> bool {
    ch <= '\u{024f}' || ('\u{1e00}'..='\u{1eff}').contains(&ch)
}

struct EmbeddedCjkGlyph {
    character: char,
    outline: GlyphOutline,
}

struct TextFonts {
    mode: PdfFontMode,
    japanese_cid: bool,
    latin_fonts: [bool; 2],
    cid_chars: BTreeSet<char>,
    cid_ja_chars: BTreeSet<char>,
    embedded_cjk: Vec<EmbeddedCjkGlyph>,
    embedded_cjk_map: BTreeMap<char, Option<usize>>,
    latin_chain: Option<FontFallbackChain>,
    font_chain: Option<FontFallbackChain>,
    outlined: BTreeMap<char, Option<(u16, String)>>,
    engineering: bool,
    supplementary: BTreeMap<char, usize>,
}

impl TextFonts {
    fn new(sheet: &VectorSheet, options: &PdfRenderOptions) -> Self {
        let locale = options.locale.as_deref();
        let chinese_locale = locale.is_some_and(|value| locale_starts_with(value, "zh"));
        let has_kana = sheet.items.iter().any(|item| {
            matches!(item, VectorPrimitive::Text { text, .. } if text.chars().any(is_kana))
        });
        let japanese_cid = is_japanese_locale(locale) || (!chinese_locale && has_kana);
        let latin_chain = (options.font_mode == PdfFontMode::OutlinePaths)
            .then(FontFallbackChain::discover_latin_only);
        let font_chain = match options.font_mode {
            PdfFontMode::EmbedSubset => Some(FontFallbackChain::discover_for_locale(locale, false)),
            PdfFontMode::ReferenceOnly => None,
            PdfFontMode::OutlinePaths => Some(FontFallbackChain::discover_for_locale(locale, true)),
        };
        Self {
            mode: options.font_mode,
            japanese_cid,
            latin_fonts: [false; 2],
            cid_chars: BTreeSet::new(),
            cid_ja_chars: BTreeSet::new(),
            embedded_cjk: Vec::new(),
            embedded_cjk_map: BTreeMap::new(),
            latin_chain,
            font_chain,
            outlined: BTreeMap::new(),
            engineering: false,
            supplementary: BTreeMap::new(),
        }
    }

    fn lookup_embedded_cjk(&mut self, character: char) -> Option<(usize, u16, u16)> {
        let index = (*self.embedded_cjk_map.entry(character).or_insert_with(|| {
            let outline = self.font_chain.as_ref()?.glyph_for_char(character)?;
            let index = self.embedded_cjk.len();
            self.embedded_cjk
                .push(EmbeddedCjkGlyph { character, outline });
            Some(index)
        }))?;
        Some((
            index / TYPE3_CODES,
            (index % TYPE3_CODES + 1) as u16,
            self.embedded_cjk[index].outline.advance_width,
        ))
    }

    fn outline_width(&mut self, character: char) -> Option<u16> {
        let prefer_latin = is_latin_char(character);
        self.outlined
            .entry(character)
            .or_insert_with(|| {
                if prefer_latin
                    && let Some(ops) = self
                        .latin_chain
                        .as_ref()
                        .and_then(|chain| chain.outline_path_ops(character))
                {
                    return Some(ops);
                }
                self.font_chain.as_ref()?.outline_path_ops(character)
            })
            .as_ref()
            .map(|(width, _)| *width)
    }
}

const TYPE3_CODES: usize = 255;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextFont {
    Regular,
    Bold,
    Cid,
    CidJapanese,
    EmbeddedCjk(usize),
    Engineering,
    Supplementary(usize),
}

impl TextFont {
    fn resource(self) -> String {
        match self {
            Self::Regular => "FR".into(),
            Self::Bold => "FB".into(),
            Self::Cid => "FC".into(),
            Self::CidJapanese => "FCJ".into(),
            Self::EmbeddedCjk(subset) => format!("FC{subset}"),
            Self::Engineering => "FD".into(),
            Self::Supplementary(subset) => format!("FS{subset}"),
        }
    }
}

struct TextRun {
    kind: TextRunKind,
    width: f64,
}

enum TextRunKind {
    Encoded { font: TextFont, hex: String },
    TrueType(char),
    MissingOutline { width: u16, draw_box: bool },
    Engineering(char),
    MissingSupplementary(char),
}

fn push_encoded(runs: &mut Vec<TextRun>, font: TextFont, code: u16, width: u16) {
    let hex_width = if matches!(font, TextFont::Cid | TextFont::CidJapanese) {
        4
    } else {
        2
    };
    if let Some(run) = runs.last_mut()
        && let TextRunKind::Encoded {
            font: previous,
            hex,
        } = &mut run.kind
        && *previous == font
    {
        let _ = write!(hex, "{code:0hex_width$X}");
        run.width += f64::from(width);
    } else {
        runs.push(TextRun {
            kind: TextRunKind::Encoded {
                font,
                hex: format!("{code:0hex_width$X}"),
            },
            width: f64::from(width),
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn write_text(
    out: &mut String,
    fonts: &mut TextFonts,
    layer: &VectorLayer,
    text: &str,
    [x, y]: [f64; 2],
    size: f64,
    anchor: &TextAnchor,
    bold: bool,
    angle: f64,
) {
    if text.is_empty() || size <= 0.0 {
        return;
    }
    let text = text.replace(char::is_control, " ");
    let mut runs = Vec::new();
    let latin_font = if bold {
        TextFont::Bold
    } else {
        TextFont::Regular
    };
    for character in text.chars() {
        if let Some(index) = ENGINEERING_GLYPHS
            .iter()
            .position(|&(glyph, _, _)| glyph == character)
        {
            let width = ENGINEERING_GLYPHS[index].2;
            if fonts.mode == PdfFontMode::EmbedSubset {
                fonts.engineering = true;
                push_encoded(&mut runs, TextFont::Engineering, index as u16 + 1, width);
            } else {
                runs.push(TextRun {
                    kind: TextRunKind::Engineering(character),
                    width: f64::from(width),
                });
            }
        } else if fonts.mode == PdfFontMode::OutlinePaths {
            if let Some(width) = fonts.outline_width(character) {
                runs.push(TextRun {
                    kind: TextRunKind::TrueType(character),
                    width: f64::from(width),
                });
            } else if character.is_whitespace() {
                runs.push(TextRun {
                    kind: TextRunKind::MissingOutline {
                        width: latin_width(' ', bold),
                        draw_box: false,
                    },
                    width: f64::from(latin_width(' ', bold)),
                });
            } else {
                cad_observe::tracing::warn!(
                    component = "cad-render.pdf_sheet",
                    operation = "outline_paths",
                    error_type = "MissingGlyphOutline",
                    codepoint = format_args!("U+{:04X}", u32::from(character)),
                    font_mode = "outline_paths",
                    "glyph outline unavailable in OutlinePaths mode; emitting vector fallback box"
                );
                let width = if is_latin_char(character) {
                    latin_width(character, bold)
                } else {
                    1000
                };
                runs.push(TextRun {
                    kind: TextRunKind::MissingOutline {
                        width,
                        draw_box: true,
                    },
                    width: f64::from(width),
                });
            }
        } else if let Some(code) = win_ansi(character) {
            fonts.latin_fonts[usize::from(bold)] = true;
            push_encoded(
                &mut runs,
                latin_font,
                u16::from(code),
                latin_width(character, bold),
            );
        } else if fonts.mode == PdfFontMode::EmbedSubset
            && let Some((subset, code, width)) = fonts.lookup_embedded_cjk(character)
        {
            push_encoded(&mut runs, TextFont::EmbeddedCjk(subset), code, width);
        } else if let Ok(code) = u16::try_from(u32::from(character)) {
            if !fonts.japanese_cid && is_kana(character) {
                fonts.cid_ja_chars.insert(character);
                push_encoded(&mut runs, TextFont::CidJapanese, code, 1000);
            } else {
                fonts.cid_chars.insert(character);
                push_encoded(&mut runs, TextFont::Cid, code, 1000);
            }
        } else if fonts.mode == PdfFontMode::EmbedSubset {
            // The predefined UCS-2 CMaps cannot encode supplementary characters.
            let next_code = fonts.supplementary.len();
            let code = *fonts.supplementary.entry(character).or_insert(next_code);
            push_encoded(
                &mut runs,
                TextFont::Supplementary(code / TYPE3_CODES),
                (code % TYPE3_CODES + 1) as u16,
                1000,
            );
        } else {
            fonts.latin_fonts[usize::from(bold)] = true;
            runs.push(TextRun {
                kind: TextRunKind::MissingSupplementary(character),
                width: f64::from(latin_width('?', bold)),
            });
        }
    }
    // Preserve the width used by the shared sheet layout for anchoring and fitting.
    let width = text_width(&text, size);
    let em = size / 1000.0;
    let natural_width = runs.iter().map(|run| run.width).sum::<f64>() * em;
    let scale = if natural_width > 0.0 {
        width / natural_width
    } else {
        1.0
    };
    let mut offset = match anchor {
        TextAnchor::Start => 0.0,
        TextAnchor::Middle => -width / 2.0,
        TextAnchor::End => -width,
    };
    let (sin, cos) = angle.to_radians().sin_cos();
    let (a, b, c, d) = (cos * scale, sin * scale, -sin, cos);
    for run in runs {
        let (e, f) = (x + offset * cos, y + offset * sin);
        let matrix = [a, b, c, d, e, f];
        match run.kind {
            TextRunKind::Encoded { font, hex } => write_text_run(out, font, size, matrix, &hex),
            TextRunKind::MissingSupplementary(character) => {
                begin_actual_text(out, character);
                write_text_run(out, latin_font, size, matrix, "3F");
                out.push_str("EMC\n");
            }
            TextRunKind::TrueType(character) => {
                if let Some((_, path)) = &fonts.outlined[&character]
                    && !path.is_empty()
                {
                    begin_glyph_path(out, em, matrix);
                    out.push_str(path);
                    out.push_str("Q\n");
                }
            }
            TextRunKind::MissingOutline {
                width: glyph_w,
                draw_box,
            } => {
                if draw_box {
                    let box_right = (f64::from(glyph_w) - 100.0).max(300.0);
                    begin_glyph_path(out, em, matrix);
                    stroke_color(out, layer);
                    let _ = write!(
                        out,
                        "[] 0 d\n65 w\n1 j\n100 0 m\n{box_right:.0} 0 l\n{box_right:.0} 700 l\n100 700 l\nh\nS\nQ\n"
                    );
                }
            }
            TextRunKind::Engineering(character) => {
                let reference = fonts.mode == PdfFontMode::ReferenceOnly;
                if reference {
                    begin_actual_text(out, character);
                }
                begin_glyph_path(out, em, matrix);
                stroke_color(out, layer);
                write_engineering_path(out, character);
                out.push_str("Q\n");
                if reference {
                    out.push_str("EMC\n");
                }
            }
        }
        offset += run.width * em * scale;
    }
}

fn write_text_run(
    out: &mut String,
    font: TextFont,
    size: f64,
    [a, b, c, d, e, f]: [f64; 6],
    hex: &str,
) {
    let font = font.resource();
    let _ = writeln!(
        out,
        "BT\n/{font} {size:.6} Tf\n{a:.6} {b:.6} {c:.6} {d:.6} {e:.6} {f:.6} Tm\n<{hex}> Tj\nET"
    );
}

fn begin_glyph_path(out: &mut String, em: f64, [a, b, c, d, e, f]: [f64; 6]) {
    let _ = writeln!(
        out,
        "q\n{:.9} {:.9} {:.9} {:.9} {e:.6} {f:.6} cm",
        a * em,
        b * em,
        c * em,
        d * em
    );
}

fn begin_actual_text(out: &mut String, character: char) {
    out.push_str("/Span << /ActualText <FEFF");
    for unit in character.encode_utf16(&mut [0; 2]) {
        let _ = write!(out, "{unit:04X}");
    }
    out.push_str("> >> BDC\n");
}

fn write_engineering_path(out: &mut String, character: char) {
    out.push_str("[] 0 d\n65 w\n1 J\n1 j\n");
    let strokes = match character {
        '⌀' => {
            circle_path(out, [500.0, 400.0], 285.0);
            "250 80 m\n750 720 l\n"
        }
        '⌴' => "160 650 m\n160 130 l\n840 130 l\n840 650 l\n",
        '↧' => "250 730 m\n750 730 l\n500 730 m\n500 90 l\n290 310 m\n500 90 l\n710 310 l\n",
        '−' => "220 400 m\n780 400 l\n",
        '√' => "145 350 m\n245 390 l\n385 100 l\n570 780 l\n850 780 l\n",
        'α' => {
            "665 520 m\n620 385 585 105 385 105 c\n150 105 155 560 405 560 c\n570 560 610 360 665 210 c\n710 95 760 80 850 130 c\n"
        }
        'β' => {
            "280 5 m\n280 545 l\n280 700 365 790 510 790 c\n755 790 755 510 530 470 c\n790 460 835 100 557 100 c\n414 100 315 171 280 255 c\n"
        }
        'μ' => {
            "255 5 m\n255 560 l\n255 240 260 100 455 100 c\n650 100 700 280 700 560 c\n700 200 l\n700 128 747 100 820 100 c\n"
        }
        '⌵' => "160 650 m\n500 130 l\n840 650 l\n",
        '\u{0304}' => "-480 790 m\n-60 790 l\n",
        '↑' => "500 90 m\n500 750 l\n290 530 m\n500 750 l\n710 530 l\n",
        '↓' => "500 750 m\n500 90 l\n290 310 m\n500 90 l\n710 310 l\n",
        _ => unreachable!("engineering glyph has no outline"),
    };
    out.push_str(strokes);
    out.push_str("S\n");
}

fn stream(content: &str) -> String {
    format!(
        "<< /Length {} >>\nstream\n{content}endstream",
        content.len()
    )
}

fn unicode_map(name: &str, code_width: usize, mappings: &[(u16, char)]) -> String {
    let mut cmap = format!(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /{name} def\n/CMapType 2 def\n1 begincodespacerange\n<{}> <{}>\nendcodespacerange\n",
        "0".repeat(code_width),
        "F".repeat(code_width),
    );
    for chunk in mappings.chunks(100) {
        let _ = writeln!(cmap, "{} beginbfchar", chunk.len());
        for &(code, character) in chunk {
            let _ = write!(cmap, "<{code:0code_width$X}> <");
            for unit in character.encode_utf16(&mut [0; 2]) {
                let _ = write!(cmap, "{unit:04X}");
            }
            cmap.push_str(">\n");
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    cmap
}

fn write_type3(
    objects: &mut Vec<String>,
    cmap_name: &str,
    glyphs: &[(char, String, usize)],
) -> usize {
    let entries: Vec<_> = glyphs
        .iter()
        .map(|(ch, name, outline)| (*ch, name.clone(), *outline, 1000u16))
        .collect();
    write_type3_with_metrics(objects, cmap_name, [100, -30, 900, 830], &entries)
}

fn write_type3_with_metrics(
    objects: &mut Vec<String>,
    cmap_name: &str,
    bbox: [i32; 4],
    glyphs: &[(char, String, usize, u16)],
) -> usize {
    let mut procs = String::new();
    let mut differences = String::from("1");
    let mut widths = String::new();
    let mut mappings = Vec::with_capacity(glyphs.len());
    for (i, (character, name, outline, width)) in glyphs.iter().enumerate() {
        let _ = write!(procs, " /{name} {outline} 0 R");
        let _ = write!(differences, " /{name}");
        if i > 0 {
            widths.push(' ');
        }
        let _ = write!(widths, "{width}");
        mappings.push((i as u16 + 1, *character));
    }
    objects.push(stream(&unicode_map(cmap_name, 2, &mappings)));
    let cmap = objects.len();
    let count = glyphs.len();
    objects.push(format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [{} {} {} {}] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs <<{procs} >> /Encoding << /Differences [{differences}] >> /FirstChar 1 /LastChar {count} /Widths [{widths}] /Resources << >> /ToUnicode {cmap} 0 R >>",
        bbox[0], bbox[1], bbox[2], bbox[3],
    ));
    objects.len()
}

fn write_pdf(sheet: &VectorSheet, content: &str, fonts: &TextFonts) -> Vec<u8> {
    let width = sheet.page_w_mm * POINTS_PER_MM;
    let height = sheet.page_h_mm * POINTS_PER_MM;
    let mut font_resources = String::new();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        String::new(),
        stream(content),
    ];
    for (used, font, base_font) in [
        (fonts.latin_fonts[0], TextFont::Regular, "Helvetica"),
        (fonts.latin_fonts[1], TextFont::Bold, "Helvetica-Bold"),
    ] {
        if used {
            objects.push(format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /{base_font} /Encoding /WinAnsiEncoding >>"
            ));
            let _ = write!(
                font_resources,
                " /{} {} 0 R",
                font.resource(),
                objects.len()
            );
        }
    }
    if !fonts.cid_chars.is_empty() {
        write_cid_font(
            &mut objects,
            &mut font_resources,
            "FC",
            "DrawingSheetUnicode",
            fonts.japanese_cid,
            &fonts.cid_chars,
            fonts.mode,
        );
    }
    if !fonts.cid_ja_chars.is_empty() {
        write_cid_font(
            &mut objects,
            &mut font_resources,
            "FCJ",
            "DrawingSheetUnicodeJa",
            true,
            &fonts.cid_ja_chars,
            fonts.mode,
        );
    }
    if fonts.engineering {
        let mut entries = Vec::with_capacity(ENGINEERING_GLYPHS.len());
        for (character, name, width) in ENGINEERING_GLYPHS {
            let mut outline = if character == '\u{0304}' {
                String::from("0 0 -520 740 -20 840 d1\n")
            } else {
                String::from("1000 0 100 -30 900 830 d1\n")
            };
            write_engineering_path(&mut outline, character);
            objects.push(stream(&outline));
            entries.push((character, name.to_owned(), objects.len(), width));
        }
        let id = write_type3_with_metrics(
            &mut objects,
            "DrawingSheetEngineering",
            [-520, -30, 900, 840],
            &entries,
        );
        let _ = write!(font_resources, " /FD {id} 0 R");
    }
    if !fonts.embedded_cjk.is_empty() {
        for (subset, chunk) in fonts.embedded_cjk.chunks(TYPE3_CODES).enumerate() {
            let mut entries = Vec::with_capacity(chunk.len());
            let mut font_bbox = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for item in chunk {
                objects.push(stream(&item.outline.proc_stream));
                let obj_id = objects.len();
                let b = item.outline.bbox;
                font_bbox[0] = font_bbox[0].min(b[0]);
                font_bbox[1] = font_bbox[1].min(b[1]);
                font_bbox[2] = font_bbox[2].max(b[2]);
                font_bbox[3] = font_bbox[3].max(b[3]);
                entries.push((
                    item.character,
                    format!("u{:04X}", u32::from(item.character)),
                    obj_id,
                    item.outline.advance_width,
                ));
            }
            if font_bbox[0] > font_bbox[2] {
                font_bbox = [0, 0, 0, 0];
            }
            let id = write_type3_with_metrics(
                &mut objects,
                &format!("DrawingSheetCjk{subset}"),
                font_bbox,
                &entries,
            );
            let resource = TextFont::EmbeddedCjk(subset).resource();
            let _ = write!(font_resources, " /{resource} {id} 0 R");
        }
    }
    if !fonts.supplementary.is_empty() {
        objects.push(stream(concat!(
            "1000 0 100 -30 900 830 d1\n[] 0 d\n65 w\n1 j\n",
            "200 100 600 600 re\nS\n",
        )));
        let outline = objects.len();
        let mut glyphs: Vec<_> = fonts.supplementary.iter().collect();
        glyphs.sort_unstable_by_key(|&(_, &index)| index);
        for (subset, chunk) in glyphs.chunks(TYPE3_CODES).enumerate() {
            let glyphs: Vec<_> = chunk
                .iter()
                .map(|&(&c, _)| (c, format!("uni{:X}", u32::from(c)), outline))
                .collect();
            let id = write_type3(
                &mut objects,
                &format!("DrawingSheetSupplementary{subset}"),
                &glyphs,
            );
            let resource = TextFont::Supplementary(subset).resource();
            let _ = write!(font_resources, " /{resource} {id} 0 R");
        }
    }
    objects[2] = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width:.6} {height:.6}] /Resources << /Font << {font_resources} >> >> /Contents 4 0 R >>"
    );
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        let _ = write!(pdf, "{} 0 obj\n{object}\nendobj\n", index + 1);
    }
    let xref = pdf.len();
    let count = offsets.len() + 1;
    let _ = write!(pdf, "xref\n0 {count}\n0000000000 65535 f \n");
    for offset in offsets {
        let _ = writeln!(pdf, "{offset:010} 00000 n ");
    }
    let _ = write!(
        pdf,
        "trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    );
    pdf.into_bytes()
}

fn write_cid_font(
    objects: &mut Vec<String>,
    font_resources: &mut String,
    resource_name: &str,
    cmap_name: &str,
    japanese: bool,
    chars: &BTreeSet<char>,
    mode: PdfFontMode,
) {
    let (base_font, encoding, ordering, supplement, metrics) = if japanese {
        (
            "HeiseiKakuGo-W5",
            "UniJIS-UCS2-H",
            "Japan1",
            4,
            "/Flags 4 /FontBBox [-92 -250 1010 922] /Ascent 752 /Descent -221 /CapHeight 737 /StemV 114",
        )
    } else {
        (
            "STSong-Light",
            "UniGB-UCS2-H",
            "GB1",
            4,
            "/Flags 6 /FontBBox [-25 -254 1000 880] /Ascent 880 /Descent -120 /CapHeight 880 /StemV 80",
        )
    };
    if mode == PdfFontMode::EmbedSubset {
        cad_observe::tracing::warn!(
            component = "cad-render.pdf_sheet",
            operation = "embed_subset",
            error_type = "CidFontFallback",
            char_count = chars.len(),
            base_font,
            "CJK font outline unavailable in EmbedSubset mode; falling back to CIDFont"
        );
    }
    let fd_id = objects.len() + 1;
    let cid_id = fd_id + 1;
    let cmap_id = fd_id + 2;
    let type0_id = fd_id + 3;
    let _ = write!(font_resources, " /{resource_name} {type0_id} 0 R");
    let mappings: Vec<_> = chars.iter().map(|&c| (c as u16, c)).collect();
    objects.extend([
        format!("<< /Type /FontDescriptor /FontName /{base_font} /ItalicAngle 0 {metrics} >>"),
        format!(
            "<< /Type /Font /Subtype /CIDFontType0 /BaseFont /{base_font} /DW 1000 /CIDSystemInfo << /Registry (Adobe) /Ordering ({ordering}) /Supplement {supplement} >> /FontDescriptor {fd_id} 0 R >>"
        ),
        stream(&unicode_map(cmap_name, 4, &mappings)),
        format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /{base_font} /Encoding /{encoding} /DescendantFonts [{cid_id} 0 R] /ToUnicode {cmap_id} 0 R >>"
        ),
    ]);
}

/// Convert this module's companion SVG sheet format to a vector PDF.
///
/// Supports a millimetre-sized `svg` with a matching zero-origin viewBox,
/// `g` groups with `data-layer`, self-closing `polyline`, `polygon`, and
/// `circle` primitives, and plain `text` with XML escapes and optional rotation.
/// Geometry uses paper units and style comes from the sheet layers. CSS,
/// arbitrary transforms, nested viewports, and general SVG artwork are outside this format.
pub fn render_svg_to_pdf(svg: &str) -> Result<Vec<u8>, String> {
    render_svg_to_pdf_with_options(svg, &PdfRenderOptions::default())
}

/// Convert a companion sheet SVG to a vector PDF with the requested font options.
pub fn render_svg_to_pdf_with_options(
    svg: &str,
    options: &PdfRenderOptions,
) -> Result<Vec<u8>, String> {
    let mut source = svg.trim_start_matches('\u{feff}');
    let root = next_tag(&mut source)?;
    if root.name != "svg" {
        return Err("Expected a drawing SVG root".into());
    }
    let page_w_mm = millimetres(root.required("width")?)?;
    let page_h_mm = millimetres(root.required("height")?)?;
    let view_box = numbers(root.required("viewBox")?)?;
    match view_box.as_slice() {
        &[0.0, 0.0, width, height]
            if (width - page_w_mm).abs() <= 1e-6 && (height - page_h_mm).abs() <= 1e-6 => {}
        _ => {
            return Err("Expected a zero-origin viewBox matching the drawing SVG page size".into());
        }
    }
    let mut sheet = VectorSheet {
        page_w_mm,
        page_h_mm,
        items: Vec::new(),
    };
    // A root sentinel keeps stray closing groups from being accepted.
    let mut groups = if root.empty { vec![] } else { vec![None] };
    while !groups.is_empty() {
        let tag = next_tag(&mut source)?;
        match tag.name {
            "/svg" if groups.len() == 1 => break,
            "/g" if groups.len() > 1 => {
                groups.pop();
                continue;
            }
            "g" => {
                if !tag.empty {
                    groups.push(
                        tag.get("data-layer")
                            .or_else(|| groups.last().copied().flatten()),
                    );
                }
                continue;
            }
            "polyline" | "polygon" | "circle" | "path" | "text" => {}
            _ => return Err(format!("Unexpected drawing SVG element <{}>", tag.name)),
        }
        let layer = tag
            .get("data-layer")
            .or_else(|| groups.last().copied().flatten());
        let layer = match layer {
            Some(name) => VectorLayer::ALL
                .into_iter()
                .find(|layer| layer.name() == name)
                .ok_or_else(|| format!("Unknown drawing SVG layer {name}"))?,
            None => return Err(format!("Missing data-layer for drawing SVG <{}>", tag.name)),
        };
        sheet
            .items
            .push(svg_primitive(&tag, layer, page_h_mm, &mut source)?);
    }
    if !skip_preamble(source)?.is_empty() {
        return Err("Unexpected content after drawing SVG root".into());
    }
    Ok(render_pdf_with_options(&sheet, options))
}

fn svg_primitive(
    tag: &SvgTag<'_>,
    layer: VectorLayer,
    height: f64,
    source: &mut &str,
) -> Result<VectorPrimitive, String> {
    let attribute_number = |key| number(tag.required(key)?);
    if tag.name == "text" {
        let text = if tag.empty {
            String::new()
        } else {
            let (raw, _) = source.split_once('<').ok_or("Unclosed drawing SVG text")?;
            *source = &source[raw.len()..];
            if next_tag(source)?.name != "/text" {
                return Err("Expected plain drawing SVG text".into());
            }
            xml_text(raw)?
        };
        let anchor = match tag.get("text-anchor").unwrap_or("start") {
            "start" => TextAnchor::Start,
            "middle" => TextAnchor::Middle,
            "end" => TextAnchor::End,
            _ => return Err("Invalid drawing SVG text anchor".into()),
        };
        let bold = match tag.get("font-weight").unwrap_or("normal") {
            "normal" => false,
            "bold" => true,
            _ => return Err("Invalid drawing SVG font weight".into()),
        };
        let (mut x, mut y) = (attribute_number("x")?, attribute_number("y")?);
        let mut angle_deg = 0.0;
        if let Some(rotation) = tag.get("transform") {
            let args = rotation
                .strip_prefix("rotate(")
                .and_then(|value| value.strip_suffix(')'))
                .ok_or("Expected a drawing SVG text rotation")?;
            let args = numbers(args)?;
            let &[angle, cx, cy] = args.as_slice() else {
                return Err("Expected rotate(angle x y) in drawing SVG text".into());
            };
            let (sin, cos) = angle.to_radians().sin_cos();
            (x, y) = (
                cx + (x - cx) * cos - (y - cy) * sin,
                cy + (x - cx) * sin + (y - cy) * cos,
            );
            angle_deg = -angle;
        }
        return Ok(VectorPrimitive::Text {
            layer,
            pos_mm: [x, height - y],
            text,
            size_mm: attribute_number("font-size")?,
            anchor,
            bold,
            angle_deg,
        });
    }
    if !tag.empty {
        return Err(format!(
            "Expected a self-closing drawing SVG <{}>",
            tag.name
        ));
    }
    let filled = match tag.get("fill").unwrap_or("none") {
        "#000" | "#d1242f" | "#1a7f37" | "#0969da" => true,
        "none" => false,
        _ => return Err("Invalid drawing SVG fill".into()),
    };
    if tag.name == "circle" {
        return Ok(VectorPrimitive::Circle {
            layer,
            center_mm: [attribute_number("cx")?, height - attribute_number("cy")?],
            radius_mm: attribute_number("r")?,
            filled,
        });
    }
    if tag.name == "path" {
        if let Some(arc_spec) = tag.get("data-arc") {
            let vals = numbers(arc_spec)?;
            if vals.len() == 5 {
                return Ok(VectorPrimitive::Arc {
                    layer,
                    center_mm: [vals[0], vals[1]],
                    radius_mm: vals[2],
                    start_deg: vals[3],
                    end_deg: vals[4],
                });
            }
        }
        return Err("Unsupported drawing SVG <path> element".into());
    }
    let coords = numbers(tag.required("points")?)?;
    let (pairs, remainder) = coords.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err("Expected pairs of drawing SVG point coordinates".into());
    }
    Ok(VectorPrimitive::Path {
        layer,
        points: pairs.iter().map(|&[x, y]| [x, height - y]).collect(),
        closed: tag.name == "polygon",
        filled,
    })
}

fn number(value: &str) -> Result<f64, String> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("Invalid drawing SVG number {value:?}"))
}

fn numbers(value: &str) -> Result<Vec<f64>, String> {
    value
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
        .map(number)
        .collect()
}

fn millimetres(value: &str) -> Result<f64, String> {
    let mm = number(
        value
            .strip_suffix("mm")
            .ok_or("Expected drawing SVG page size in mm")?,
    )?;
    if mm <= 0.0 || !(mm * POINTS_PER_MM).is_finite() {
        return Err("Invalid drawing SVG page size".into());
    }
    Ok(mm)
}

struct SvgTag<'a> {
    name: &'a str,
    attributes: Vec<(&'a str, &'a str)>,
    empty: bool,
}

impl<'a> SvgTag<'a> {
    fn get(&self, key: &str) -> Option<&'a str> {
        self.attributes
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| *value)
    }

    fn required(&self, key: &str) -> Result<&'a str, String> {
        self.get(key)
            .ok_or_else(|| format!("Missing {key} on drawing SVG <{}>", self.name))
    }
}

fn skip_preamble(mut input: &str) -> Result<&str, String> {
    loop {
        input = input.trim_start();
        if let Some(comment) = input.strip_prefix("<!--") {
            input = comment
                .split_once("-->")
                .ok_or("Unclosed drawing SVG comment")?
                .1;
        } else if let Some(declaration) = input.strip_prefix("<?xml ") {
            input = declaration
                .split_once("?>")
                .ok_or("Unclosed drawing SVG declaration")?
                .1;
        } else {
            return Ok(input);
        }
    }
}

fn next_tag<'a>(source: &mut &'a str) -> Result<SvgTag<'a>, String> {
    let input = skip_preamble(source)?
        .strip_prefix('<')
        .ok_or("Expected a drawing SVG tag")?;
    let name_end = input
        .find(|c: char| c.is_ascii_whitespace() || c == '>')
        .ok_or("Unclosed drawing SVG tag")?;
    let name_end = if input[..name_end].ends_with('/') {
        name_end - 1
    } else {
        name_end
    };
    let name = &input[..name_end];
    let mut rest = input[name_end..].trim_start();
    let mut tag = SvgTag {
        name,
        attributes: Vec::new(),
        empty: false,
    };
    loop {
        if let Some(next) = rest.strip_prefix('>') {
            *source = next;
            return Ok(tag);
        }
        if tag.name.starts_with('/') {
            return Err("Invalid drawing SVG closing tag".into());
        }
        if let Some(next) = rest.strip_prefix("/>") {
            tag.empty = true;
            *source = next;
            return Ok(tag);
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '=')
            .ok_or("Invalid drawing SVG attribute")?;
        let key = &rest[..end];
        if key.is_empty() || key.contains(['<', '>', '\'', '"']) || tag.get(key).is_some() {
            return Err("Invalid drawing SVG attribute name".into());
        }
        let value = rest[end..]
            .trim_start()
            .strip_prefix('=')
            .ok_or("Expected a drawing SVG attribute value")?
            .trim_start();
        let quote = value
            .chars()
            .next()
            .filter(|&c| c == '"' || c == '\'')
            .ok_or("Expected a quoted drawing SVG attribute")?;
        let (value, next) = value[1..]
            .split_once(quote)
            .ok_or("Unclosed drawing SVG attribute")?;
        if value.contains('<') {
            return Err("Invalid drawing SVG attribute value".into());
        }
        tag.attributes.push((key, value));
        rest = next.trim_start();
    }
}

fn xml_text(mut value: &str) -> Result<String, String> {
    let mut text = String::with_capacity(value.len());
    while let Some((plain, escaped)) = value.split_once('&') {
        text.push_str(plain);
        let (entity, rest) = escaped
            .split_once(';')
            .ok_or("Unclosed drawing SVG text escape")?;
        let character = match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let code = if let Some(hex) = entity.strip_prefix("#x") {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    entity
                        .strip_prefix('#')
                        .and_then(|decimal| decimal.parse::<u32>().ok())
                };
                code.and_then(char::from_u32)
                    .ok_or("Invalid drawing SVG text escape")?
            }
        };
        text.push(character);
        value = rest;
    }
    text.push_str(value);
    Ok(text)
}
