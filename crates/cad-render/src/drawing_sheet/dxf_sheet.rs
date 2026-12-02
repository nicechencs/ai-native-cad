//! AC1021 engineering sheets in model space, with paper dimensions in millimetres.

use std::fmt::Write;

use super::{TextAnchor, VectorLayer, VectorPrimitive, VectorSheet};

const TEXT_STYLES: [[(&str, &str); 2]; 2] = [
    [("STANDARD", "arial.ttf"), ("SHEET_BOLD", "arialbd.ttf")],
    [("SHEET_CJK", "msyh.ttc"), ("SHEET_CJK_BOLD", "msyhbd.ttc")],
];

/// Write a metric engineering drawing with UTF-8 text and layer-based styling.
pub fn render_dxf(sheet: &VectorSheet) -> String {
    render_dxf_for_locale(sheet, None)
}

/// Write a metric DXF with CJK text styles suited to the drawing locale.
pub fn render_dxf_for_locale(sheet: &VectorSheet, locale: Option<&str>) -> String {
    let mut text_styles = TEXT_STYLES;
    let has_kana = sheet.items.iter().any(|item| {
        matches!(item, VectorPrimitive::Text { text, .. } if text.chars().any(super::pdf_ttf::is_kana))
    });
    let is_japanese = super::pdf_ttf::is_japanese_locale(locale) || (locale.is_none() && has_kana);
    if is_japanese {
        text_styles[1][0].1 = "meiryo.ttc";
        text_styles[1][1].1 = "meiryob.ttc";
    }
    let codepage = if is_japanese {
        "ANSI_932"
    } else if locale.is_none_or(|value| super::pdf_ttf::locale_starts_with(value, "zh")) {
        "ANSI_936"
    } else {
        "ANSI_1252"
    };
    // AC1021 stores text as UTF-8 regardless of the legacy $DWGCODEPAGE value.
    let mut out = format!(
        "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1021\n9\n$DWGCODEPAGE\n3\n{codepage}\n9\n$INSUNITS\n70\n4\n9\n$MEASUREMENT\n70\n1\n9\n$LWDISPLAY\n290\n1\n",
    );
    let _ = write!(
        out,
        "9\n$LIMMIN\n10\n0.0\n20\n0.0\n9\n$LIMMAX\n10\n{:.9}\n20\n{:.9}\n0\nENDSEC\n",
        sheet.page_w_mm, sheet.page_h_mm,
    );
    write_tables(&mut out, &text_styles);
    out.push_str("0\nSECTION\n2\nENTITIES\n");
    for item in &sheet.items {
        match item {
            VectorPrimitive::Path {
                layer,
                points,
                closed,
                filled,
            } => {
                let points = if (*closed || *filled)
                    && points.len() > 2
                    && points.first() == points.last()
                {
                    &points[..points.len() - 1]
                } else {
                    points.as_slice()
                };
                if *filled && points.len() >= 3 {
                    hatch_start(&mut out, layer);
                    let _ = write!(out, "92\n3\n72\n0\n73\n1\n93\n{}\n", points.len());
                    write_points(&mut out, points);
                    hatch_end(&mut out);
                } else if !*filled && points.len() >= 2 {
                    entity(&mut out, "LWPOLYLINE", layer, "AcDbPolyline");
                    // PLINEGEN keeps the dash phase continuous through the vertices.
                    let flags = 128 + u8::from(*closed);
                    let _ = write!(out, "90\n{}\n70\n{flags}\n", points.len());
                    write_points(&mut out, points);
                }
            }
            VectorPrimitive::Circle {
                layer,
                center_mm,
                radius_mm,
                filled,
            } => {
                if *filled {
                    hatch_start(&mut out, layer);
                    out.push_str("92\n1\n93\n1\n72\n2\n");
                    write_points(&mut out, &[*center_mm]);
                    let _ = write!(out, "40\n{radius_mm:.9}\n50\n0.0\n51\n360.0\n73\n1\n");
                    hatch_end(&mut out);
                } else {
                    entity(&mut out, "CIRCLE", layer, "AcDbCircle");
                    write_points(&mut out, &[*center_mm]);
                    let _ = write!(out, "30\n0.0\n40\n{radius_mm:.9}\n");
                }
            }
            VectorPrimitive::Arc {
                layer,
                center_mm,
                radius_mm,
                start_deg,
                end_deg,
            } => {
                entity(&mut out, "ARC", layer, "AcDbCircle");
                write_points(&mut out, &[*center_mm]);
                let start = start_deg.rem_euclid(360.0);
                let end = end_deg.rem_euclid(360.0);
                let _ = write!(
                    out,
                    "30\n0.0\n40\n{radius_mm:.9}\n100\nAcDbArc\n50\n{start:.9}\n51\n{end:.9}\n"
                );
            }
            VectorPrimitive::Text {
                layer,
                pos_mm: [x, y],
                text,
                size_mm,
                anchor,
                bold,
                angle_deg,
            } => {
                entity(&mut out, "TEXT", layer, "AcDbText");
                let alignment = match anchor {
                    TextAnchor::Start => 0,
                    TextAnchor::Middle => 1,
                    TextAnchor::End => 2,
                };
                let (style, _) =
                    text_styles[usize::from(text.chars().any(is_cjk))][usize::from(*bold)];
                // A text DXF group value occupies exactly one line; map `⌀` to AutoCAD `%%c`.
                let text = text.replace(char::is_control, " ").replace('⌀', "%%c");
                let _ = write!(
                    out,
                    "10\n{x:.9}\n20\n{y:.9}\n30\n0.0\n40\n{size_mm:.9}\n1\n{text}\n50\n{angle_deg:.9}\n7\n{style}\n72\n{alignment}\n11\n{x:.9}\n21\n{y:.9}\n31\n0.0\n100\nAcDbText\n73\n0\n",
                );
            }
        }
    }
    out.push_str("0\nENDSEC\n0\nEOF\n");
    out.replace('\n', "\r\n")
}

fn is_cjk(character: char) -> bool {
    matches!(
        character,
        '\u{1100}'..='\u{11ff}' // Hangul Jamo
            | '\u{2e80}'..='\u{33ff}' // CJK radicals, punctuation and phonetic scripts
            | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' // Han ideographs
            | '\u{ac00}'..='\u{d7ff}' // Hangul syllables and extended Jamo
            | '\u{f900}'..='\u{faff}' // Compatibility ideographs
            | '\u{ff00}'..='\u{ffef}' // Fullwidth and halfwidth forms
            | '\u{20000}'..='\u{2fa1f}' | '\u{30000}'..='\u{323af}' // Supplementary Han
    )
}

fn linetype(layer: &VectorLayer) -> &str {
    match layer {
        VectorLayer::Hidden => "DASHED",
        VectorLayer::BendUp | VectorLayer::BendDown => "BEND_DASH",
        VectorLayer::Center => "CENTER",
        _ => "CONTINUOUS",
    }
}

fn layer_aci_color(layer: &VectorLayer) -> i16 {
    match layer {
        VectorLayer::DimDangling => 1,
        VectorLayer::BendUp => 3,
        VectorLayer::BendDown => 5,
        _ => 7,
    }
}

fn write_tables(out: &mut String, text_styles: &[[(&str, &str); 2]; 2]) {
    let mut dashed: Vec<(&str, &[f64])> = Vec::new();
    for layer in &VectorLayer::ALL {
        let pattern = layer.dash_mm();
        if pattern.is_empty() {
            continue;
        }
        let name = linetype(layer);
        if !dashed.iter().any(|(existing, _)| *existing == name) {
            dashed.push((name, pattern));
        }
    }
    let _ = write!(
        out,
        "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLTYPE\n70\n{}\n",
        1 + dashed.len()
    );
    write_linetype(out, "CONTINUOUS", &[]);
    for (name, pattern) in dashed {
        write_linetype(out, name, pattern);
    }
    let _ = write!(
        out,
        "0\nENDTAB\n0\nTABLE\n2\nLAYER\n70\n{}\n",
        1 + VectorLayer::ALL.len()
    );
    write_layer(out, "0", "CONTINUOUS", -3, 7);
    for layer in &VectorLayer::ALL {
        // DXF stores one of these standard widths in hundredths of a millimetre.
        const LINEWEIGHTS: [i16; 24] = [
            0, 5, 9, 13, 15, 18, 20, 25, 30, 35, 40, 50, 53, 60, 70, 80, 90, 100, 106, 120, 140,
            158, 200, 211,
        ];
        let width = layer.width_mm() * 100.0;
        let weight = LINEWEIGHTS
            .into_iter()
            .min_by(|a, b| {
                (f64::from(*a) - width)
                    .abs()
                    .total_cmp(&(f64::from(*b) - width).abs())
            })
            .unwrap_or(-3);
        write_layer(
            out,
            layer.name(),
            linetype(layer),
            weight,
            layer_aci_color(layer),
        );
    }
    let _ = writeln!(
        out,
        "0\nENDTAB\n0\nTABLE\n2\nSTYLE\n70\n{}",
        text_styles.iter().flatten().count(),
    );
    for &(name, font) in text_styles.iter().flatten() {
        let _ = write!(
            out,
            "0\nSTYLE\n100\nAcDbSymbolTableRecord\n100\nAcDbTextStyleTableRecord\n2\n{name}\n70\n0\n40\n0.0\n41\n1.0\n50\n0.0\n71\n0\n42\n2.5\n3\n{font}\n4\n\n"
        );
    }
    out.push_str("0\nENDTAB\n0\nENDSEC\n");
}

fn write_linetype(out: &mut String, name: &str, pattern: &[f64]) {
    // SVG/PDF alternate lengths. DXF uses a negative value for each gap and
    // needs an even number of entries to preserve the phase on repetition.
    let count = if pattern.len() % 2 == 0 {
        pattern.len()
    } else {
        2 * pattern.len()
    };
    let total = pattern.iter().cycle().take(count).sum::<f64>();
    let _ = write!(
        out,
        "0\nLTYPE\n100\nAcDbSymbolTableRecord\n100\nAcDbLinetypeTableRecord\n2\n{name}\n70\n0\n3\n{name}\n72\n65\n73\n{count}\n40\n{total:.9}\n"
    );
    for (index, &length) in pattern.iter().cycle().take(count).enumerate() {
        let signed_length = if index % 2 == 0 { length } else { -length };
        let _ = write!(out, "49\n{signed_length:.9}\n74\n0\n");
    }
}

fn write_layer(out: &mut String, name: &str, linetype: &str, weight: i16, color: i16) {
    let _ = write!(
        out,
        "0\nLAYER\n100\nAcDbSymbolTableRecord\n100\nAcDbLayerTableRecord\n2\n{name}\n70\n0\n62\n{color}\n6\n{linetype}\n290\n1\n370\n{weight}\n"
    );
}

fn entity(out: &mut String, kind: &str, layer: &VectorLayer, subclass: &str) {
    let name = layer.name();
    let _ = write!(
        out,
        "0\n{kind}\n100\nAcDbEntity\n8\n{name}\n100\n{subclass}\n"
    );
}

fn write_points(out: &mut String, points: &[[f64; 2]]) {
    for [x, y] in points {
        let _ = write!(out, "10\n{x:.9}\n20\n{y:.9}\n");
    }
}

fn hatch_start(out: &mut String, layer: &VectorLayer) {
    entity(out, "HATCH", layer, "AcDbHatch");
    out.push_str(
        "10\n0.0\n20\n0.0\n30\n0.0\n210\n0.0\n220\n0.0\n230\n1.0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n",
    );
}

fn hatch_end(out: &mut String) {
    out.push_str("97\n0\n75\n0\n76\n1\n98\n0\n");
}
