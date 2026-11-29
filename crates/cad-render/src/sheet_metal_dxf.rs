//! Sheet-metal 2D flat-pattern DXF (AC1015, metric mm) exporter.

use std::fmt::Write;

use cad_ir::{FlatPattern2D, FlatPatternPolyline, SheetMetalBendSide};

/// Export a [`FlatPattern2D`] as an AC1015 metric millimetre DXF with dedicated
/// cut, bend-up, bend-down, and bend-note layers.
pub fn render_flat_pattern_dxf(pattern: &FlatPattern2D) -> String {
    let mut out = String::new();
    out.push_str(
        "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$INSUNITS\n70\n4\n9\n$MEASUREMENT\n70\n1\n0\nENDSEC\n",
    );
    out.push_str("0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLTYPE\n70\n2\n");
    out.push_str(
        "0\nLTYPE\n100\nAcDbSymbolTableRecord\n100\nAcDbLinetypeTableRecord\n2\nCONTINUOUS\n70\n0\n3\nSolid line\n72\n65\n73\n0\n40\n0.0\n",
    );
    out.push_str(
        "0\nLTYPE\n100\nAcDbSymbolTableRecord\n100\nAcDbLinetypeTableRecord\n2\nDASHED\n70\n0\n3\nDashed __ __ __\n72\n65\n73\n2\n40\n6.0\n49\n4.0\n74\n0\n49\n-2.0\n74\n0\n",
    );
    out.push_str("0\nENDTAB\n0\nTABLE\n2\nLAYER\n70\n6\n");

    let layers = [
        ("0", 7, "CONTINUOUS"),
        ("CUT_OUTER", 7, "CONTINUOUS"),
        ("CUT_HOLES", 1, "CONTINUOUS"),
        ("BEND_UP", 3, "DASHED"),
        ("BEND_DOWN", 5, "DASHED"),
        ("BEND_NOTE", 4, "CONTINUOUS"),
    ];
    for (layer, color, line_type) in layers {
        let _ = write!(
            out,
            "0\nLAYER\n100\nAcDbSymbolTableRecord\n100\nAcDbLayerTableRecord\n2\n{layer}\n70\n0\n62\n{color}\n6\n{line_type}\n290\n1\n"
        );
    }
    out.push_str("0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n");

    for poly in &pattern.outer_contours {
        write_polyline(&mut out, "CUT_OUTER", poly);
    }
    for poly in &pattern.hole_contours {
        write_polyline(&mut out, "CUT_HOLES", poly);
    }
    for circle in &pattern.hole_circles {
        let _ = write!(
            out,
            "0\nCIRCLE\n100\nAcDbEntity\n8\nCUT_HOLES\n100\nAcDbCircle\n10\n{:.9}\n20\n{:.9}\n30\n0.0\n40\n{:.9}\n",
            circle.center_mm[0], circle.center_mm[1], circle.radius_mm
        );
    }

    let text_height = (pattern.flat_width_mm.max(pattern.flat_height_mm) * 0.025).clamp(1.5, 5.0);
    for bend in &pattern.bend_lines {
        let (layer, dir_label) = match bend.bend_side {
            SheetMetalBendSide::Up => ("BEND_UP", "UP"),
            SheetMetalBendSide::Down => ("BEND_DOWN", "DOWN"),
        };
        let [x0, y0] = bend.start_mm;
        let [x1, y1] = bend.end_mm;
        let _ = write!(
            out,
            "0\nLINE\n100\nAcDbEntity\n8\n{layer}\n100\nAcDbLine\n10\n{x0:.9}\n20\n{y0:.9}\n30\n0.0\n11\n{x1:.9}\n21\n{y1:.9}\n31\n0.0\n"
        );

        let mid_x = 0.5 * (x0 + x1);
        let mid_y = 0.5 * (y0 + y1);
        let mut rot_deg = (y1 - y0).atan2(x1 - x0).to_degrees();
        if rot_deg > 90.0 {
            rot_deg -= 180.0;
        } else if rot_deg <= -90.0 {
            rot_deg += 180.0;
        }
        let note = if bend.is_curl {
            format!(
                "CURL {dir_label} {:.1}deg R{:.2}",
                bend.angle_deg, bend.inner_radius_mm
            )
        } else {
            format!(
                "{dir_label} {:.1}deg R{:.2}",
                bend.angle_deg, bend.inner_radius_mm
            )
        };
        write_text(&mut out, "BEND_NOTE", mid_x, mid_y, text_height, rot_deg, &note);
    }

    let summary_y = pattern.bbox_min_mm[1] - text_height * 2.5;
    let summary = format!(
        "T={:.2}mm K={:.2} FLAT={:.2}x{:.2}mm",
        pattern.thickness_mm, pattern.k_factor, pattern.flat_width_mm, pattern.flat_height_mm
    );
    write_text(
        &mut out,
        "BEND_NOTE",
        pattern.bbox_min_mm[0],
        summary_y,
        text_height,
        0.0,
        &summary,
    );

    out.push_str("0\nENDSEC\n0\nEOF\n");
    out.replace('\n', "\r\n")
}

fn write_polyline(out: &mut String, layer: &str, poly: &FlatPatternPolyline) {
    if poly.points_mm.len() < 2 {
        return;
    }
    let flags = if poly.closed { 1 } else { 0 };
    let _ = write!(
        out,
        "0\nLWPOLYLINE\n100\nAcDbEntity\n8\n{layer}\n100\nAcDbPolyline\n90\n{}\n70\n{flags}\n",
        poly.points_mm.len()
    );
    for [x, y] in &poly.points_mm {
        let _ = write!(out, "10\n{x:.9}\n20\n{y:.9}\n");
    }
}

fn write_text(
    out: &mut String,
    layer: &str,
    x: f64,
    y: f64,
    height: f64,
    angle_deg: f64,
    text: &str,
) {
    let _ = write!(
        out,
        "0\nTEXT\n100\nAcDbEntity\n8\n{layer}\n100\nAcDbText\n10\n{x:.9}\n20\n{y:.9}\n30\n0.0\n40\n{height:.9}\n1\n{text}\n50\n{angle_deg:.6}\n100\nAcDbText\n"
    );
}
