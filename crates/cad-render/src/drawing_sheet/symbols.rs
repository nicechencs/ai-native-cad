use std::f64::consts::PI;

use cad_ir::{
    DatumRefSpec, DrawingOverlay, GdtCharacteristic, MaterialModifier, PmiPayload,
    RoughnessProcess, RoughnessSpec, WeldSpec, WeldType,
};

use super::dimensions::{
    Point, add, arrow, length, mul, normal, number, render_pmi_dimension, sub, unit,
};
use super::{
    GeneralRoughnessCorner, ProjectionStandard, SectionMarkerSpec, TextAnchor, VectorLayer,
    VectorSheet, text_width,
};

const GDT: VectorLayer = VectorLayer::Gdt;
const ROUGH: VectorLayer = VectorLayer::Roughness;
const WELD: VectorLayer = VectorLayer::Weld;
const BALLOON: VectorLayer = VectorLayer::Balloon;
const SIZE: f64 = 3.5;

pub(super) fn render_overlay(scene: &mut VectorSheet, overlay: &DrawingOverlay, origin: Point) {
    let at = add(origin, overlay.placement_mm);
    let points: Vec<_> = overlay
        .leader_points_mm
        .iter()
        .map(|&p| add(origin, p))
        .collect();
    match &overlay.payload {
        PmiPayload::Dimension { .. } => {
            leader(
                scene,
                VectorLayer::Dim,
                &points,
                at,
                Attachment::Point,
                true,
            );
            render_pmi_dimension(scene, at, &overlay.payload);
        }
        PmiPayload::Datum { label, flatness_mm } => {
            datum(scene, at, &points, label, *flatness_mm);
        }
        PmiPayload::Gdt {
            characteristic,
            diameter_zone,
            tolerance_mm,
            modifier,
            datums,
        } => {
            feature_frame(
                scene,
                at,
                &points,
                *characteristic,
                *diameter_zone,
                *tolerance_mm,
                *modifier,
                datums,
            );
        }
        PmiPayload::Roughness(spec) => {
            leader(scene, ROUGH, &points, at, Attachment::Point, true);
            roughness(scene, spec, at);
        }
        PmiPayload::Weld(spec) => weld(scene, at, &points, spec),
        PmiPayload::Balloon {
            item_number,
            part_name,
        } => {
            let label = item_number.to_string();
            let radius = (text_width(&label, SIZE) * 0.5 + 1.2).max(3.3);
            let ordered = route(&points, at);
            if let Some(&anchor) = ordered.first()
                && length(sub(anchor, at)) > radius + 1.5
            {
                // GB/T 4458.2: filled termination dot on the pointed component surface.
                scene.circle(BALLOON, anchor, 0.65, true);
            }
            leader(
                scene,
                BALLOON,
                &points,
                at,
                Attachment::Circle(radius),
                false,
            );
            scene.circle(BALLOON, at, radius, false);
            text_center(scene, BALLOON, at, &label, SIZE);
            if let Some(name) = part_name.as_deref().filter(|name| !name.is_empty()) {
                scene.text(
                    BALLOON,
                    add(at, [0.0, -radius - 3.2]),
                    name,
                    2.5,
                    TextAnchor::Middle,
                    false,
                );
            }
        }
        PmiPayload::Note { text } => {
            leader(
                scene,
                VectorLayer::Text,
                &points,
                at,
                Attachment::Point,
                true,
            );
            for (i, line) in text.lines().enumerate() {
                scene.text(
                    VectorLayer::Text,
                    add(at, [0.0, -4.5 * i as f64]),
                    line,
                    SIZE,
                    TextAnchor::Start,
                    false,
                );
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Attachment {
    Point,
    Circle(f64),
    Rect { width: f64, height: f64 },
}

impl Attachment {
    /// Rectangles use the left midpoint as their placement; circles use the center.
    fn attach(self, at: Point, from: Point) -> Point {
        match self {
            Self::Point => at,
            Self::Circle(r) => unit(sub(from, at)).map_or(at, |d| add(at, mul(d, r))),
            Self::Rect { width, height } => {
                let center = add(at, [width * 0.5, 0.0]);
                let d = sub(from, center);
                let k = (d[0].abs() / (width * 0.5)).max(d[1].abs() / (height * 0.5));
                if k > 0.0 {
                    add(center, mul(d, 1.0 / k))
                } else {
                    at
                }
            }
        }
    }
}

fn route(points: &[Point], at: Point) -> Vec<Point> {
    // A route runs from the feature to the annotation. Accept either ordering
    // when an explicit terminal point was supplied at the annotation end.
    let mut route = points.to_vec();
    if let (Some(first), Some(last)) = (route.first(), route.last()) {
        if length(sub(*first, at)) + 1e-6 < length(sub(*last, at)) {
            route.reverse();
        }
    }
    route.dedup_by(|a, b| length(sub(*a, *b)) < 1e-9);
    route
}

fn leader_route(route: &mut Vec<Point>, at: Point, attachment: Attachment) {
    let Some(&last) = route.last() else {
        return;
    };
    let from = if length(sub(last, at)) < 1e-6 && route.len() > 1 {
        route.pop();
        route[route.len() - 1]
    } else {
        last
    };
    let join = attachment.attach(at, from);
    if length(sub(join, from)) > 1e-9 {
        route.push(join);
    }
}

fn draw_route(scene: &mut VectorSheet, layer: VectorLayer, route: &[Point]) {
    for segment in route.windows(2) {
        scene.line(layer, segment[0], segment[1]);
    }
}

fn leader(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    points: &[Point],
    at: Point,
    attachment: Attachment,
    head: bool,
) {
    let mut route = route(points, at);
    leader_route(&mut route, at, attachment);
    draw_route(scene, layer, &route);
    if head {
        if let [tip, from, ..] = route.as_slice() {
            arrow(scene, layer, *tip, *from, 2.6);
        }
    }
}

fn rect(scene: &mut VectorSheet, layer: VectorLayer, center: Point, width: f64, height: f64) {
    let (x, y) = (width * 0.5, height * 0.5);
    scene.path(
        layer,
        vec![
            add(center, [-x, -y]),
            add(center, [x, -y]),
            add(center, [x, y]),
            add(center, [-x, y]),
        ],
        true,
        false,
    );
}

fn text_center(scene: &mut VectorSheet, layer: VectorLayer, center: Point, text: &str, size: f64) {
    scene.text(
        layer,
        add(center, [0.0, -size * 0.32]),
        text,
        size,
        TextAnchor::Middle,
        false,
    );
}

fn datum(scene: &mut VectorSheet, at: Point, points: &[Point], label: &str, flatness: Option<f64>) {
    let width = (text_width(label, SIZE) + 2.4).max(6.0);
    let attachment = Attachment::Rect { width, height: 6.0 };
    let mut route = route(points, at);
    leader_route(&mut route, at, attachment);
    draw_route(scene, GDT, &route);
    if let [tip, from, ..] = route.as_slice() {
        // The IR has no open/filled option; use the filled datum triangle.
        if let Some(d) = unit(sub(*from, *tip)) {
            let base = add(*tip, mul(d, 2.8));
            let edge = mul(normal(d), 1.5);
            scene.path(
                GDT,
                vec![*tip, add(base, edge), sub(base, edge)],
                true,
                true,
            );
        }
    }
    let center = add(at, [width * 0.5, 0.0]);
    rect(scene, GDT, center, width, 6.0);
    text_center(scene, GDT, center, label, SIZE);
    if let Some(flatness) = flatness {
        feature_frame(
            scene,
            add(at, [width + 1.0, 0.0]),
            &[],
            GdtCharacteristic::Flatness,
            false,
            flatness,
            None,
            &[],
        );
    }
}

struct FrameCell {
    text: String,
    modifier: Option<MaterialModifier>,
    diameter: bool,
}

impl FrameCell {
    fn body_width(&self) -> f64 {
        text_width(&self.text, SIZE)
            + if self.modifier.is_some() { 4.4 } else { 0.0 }
            + if self.diameter { 3.8 } else { 0.0 }
    }

    fn width(&self) -> f64 {
        (self.body_width() + 2.4).max(6.5)
    }

    fn draw(&self, scene: &mut VectorSheet, center: Point) {
        let mut left = center[0] - self.body_width() * 0.5;
        if self.diameter {
            let symbol = [left + 1.5, center[1]];
            scene.circle(GDT, symbol, 1.05, false);
            scene.line(GDT, add(symbol, [-1.1, -1.4]), add(symbol, [1.1, 1.4]));
            left += 3.8;
        }
        scene.text(
            GDT,
            [left, center[1] - SIZE * 0.32],
            &self.text,
            SIZE,
            TextAnchor::Start,
            false,
        );
        if let Some(modifier) = self.modifier {
            let mark = match modifier {
                MaterialModifier::Rfs => "S",
                MaterialModifier::Mmc => "M",
                MaterialModifier::Lmc => "L",
            };
            let at = [left + text_width(&self.text, SIZE) + 2.35, center[1]];
            scene.circle(GDT, at, 1.55, false);
            text_center(scene, GDT, at, mark, 2.4);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn feature_frame(
    scene: &mut VectorSheet,
    at: Point,
    points: &[Point],
    characteristic: GdtCharacteristic,
    diameter: bool,
    tolerance: f64,
    modifier: Option<MaterialModifier>,
    datums: &[DatumRefSpec],
) {
    const HEIGHT: f64 = 6.0;
    const SYMBOL_WIDTH: f64 = 6.5;
    let mut cells = vec![FrameCell {
        text: number(tolerance),
        modifier,
        diameter,
    }];
    cells.extend(datums.iter().map(|d| FrameCell {
        text: d.label.clone(),
        modifier: d.modifier,
        diameter: false,
    }));
    let width = SYMBOL_WIDTH + cells.iter().map(FrameCell::width).sum::<f64>();
    leader(
        scene,
        GDT,
        points,
        at,
        Attachment::Rect {
            width,
            height: HEIGHT,
        },
        true,
    );
    rect(scene, GDT, add(at, [width * 0.5, 0.0]), width, HEIGHT);
    characteristic_symbol(scene, characteristic, add(at, [SYMBOL_WIDTH * 0.5, 0.0]));
    let mut x = SYMBOL_WIDTH;
    for cell in cells {
        scene.line(GDT, add(at, [x, -HEIGHT * 0.5]), add(at, [x, HEIGHT * 0.5]));
        let w = cell.width();
        cell.draw(scene, add(at, [x + w * 0.5, 0.0]));
        x += w;
    }
}

/// Geometric characteristics are strokes, not font glyphs, so all exporters can draw them.
fn characteristic_symbol(scene: &mut VectorSheet, characteristic: GdtCharacteristic, at: Point) {
    use GdtCharacteristic::*;
    let line = |scene: &mut VectorSheet, a, b| scene.line(GDT, add(at, a), add(at, b));
    let path = |scene: &mut VectorSheet, points: &[Point], closed| {
        scene.path(
            GDT,
            points.iter().map(|&p| add(at, p)).collect(),
            closed,
            false,
        );
    };
    let diagonal_arrow = |scene: &mut VectorSheet, a, b| {
        line(scene, a, b);
        arrow(scene, GDT, add(at, b), add(at, a), 0.95);
    };
    match characteristic {
        Straightness => line(scene, [-2.0, 0.0], [2.0, 0.0]),
        Flatness => path(
            scene,
            &[[-2.2, -1.15], [0.9, -1.15], [2.2, 1.15], [-0.9, 1.15]],
            true,
        ),
        Circularity => scene.circle(GDT, at, 1.55, false),
        Cylindricity => {
            scene.circle(GDT, at, 1.22, false);
            line(scene, [-2.05, -1.15], [-0.2, 1.8]);
            line(scene, [0.2, -1.8], [2.05, 1.15]);
        }
        ProfileOfLine | ProfileOfSurface => {
            let arc: Vec<_> = (0..=16)
                .map(|i| {
                    let theta = PI * (1.0 - f64::from(i) / 16.0);
                    [1.85 * theta.cos(), -0.75 + 1.85 * theta.sin()]
                })
                .collect();
            path(scene, &arc, characteristic == ProfileOfSurface);
        }
        Parallelism => {
            line(scene, [-1.95, -1.5], [0.0, 1.5]);
            line(scene, [0.0, -1.5], [1.95, 1.5]);
        }
        Perpendicularity => path(scene, &[[-1.95, -1.35], [1.95, -1.35]], false),
        Angularity => path(scene, &[[0.6, 1.55], [-1.85, -1.35], [1.95, -1.35]], false),
        Position => {
            scene.circle(GDT, at, 1.1, false);
            line(scene, [-1.95, 0.0], [1.95, 0.0]);
            line(scene, [0.0, -1.95], [0.0, 1.95]);
        }
        Concentricity => {
            scene.circle(GDT, at, 1.7, false);
            scene.circle(GDT, at, 0.8, false);
        }
        Symmetry => {
            line(scene, [-1.35, 1.0], [1.35, 1.0]);
            line(scene, [-2.05, 0.0], [2.05, 0.0]);
            line(scene, [-1.35, -1.0], [1.35, -1.0]);
        }
        CircularRunout => diagonal_arrow(scene, [-1.4, -1.4], [1.4, 1.4]),
        TotalRunout => {
            diagonal_arrow(scene, [-2.2, -1.35], [0.5, 1.35]);
            diagonal_arrow(scene, [-0.5, -1.35], [2.2, 1.35]);
            line(scene, [-2.2, -1.35], [-0.5, -1.35]);
        }
    }
    if characteristic == Perpendicularity {
        line(scene, [0.0, -1.35], [0.0, 1.65]);
    }
}

fn roughness_labels(spec: &RoughnessSpec) -> (String, &str) {
    let label = spec
        .value_um
        .filter(|&value| value.is_finite() && value >= 0.0)
        .map_or_else(String::new, |value| {
            format!("{}{}", spec.parameter.trim(), number(value))
        });
    let note = spec.extra_note.as_deref().unwrap_or_default().trim();
    (label, note)
}

fn roughness_width(label: &str, note: &str) -> f64 {
    6.0 + text_width(label, SIZE).max(text_width(note, 2.5))
}

fn roughness(scene: &mut VectorSheet, spec: &RoughnessSpec, at: Point) {
    let slope = 3.0_f64.sqrt();
    let (short, elbow, end) = ([-1.5, 1.5 * slope], [0.0, 0.0], [3.0, 3.0 * slope]);
    scene.path(
        ROUGH,
        vec![add(at, short), add(at, elbow), add(at, end)],
        false,
        false,
    );
    match spec.process {
        RoughnessProcess::Any => {}
        RoughnessProcess::Machined => {
            scene.line(ROUGH, add(at, short), add(at, [-short[0], short[1]]))
        }
        RoughnessProcess::Unmachined => scene.circle(ROUGH, add(at, [0.0, 2.5]), 1.25, false),
    }
    let (label, note) = roughness_labels(spec);
    if !label.is_empty() || !note.is_empty() {
        let width = roughness_width(&label, note);
        scene.line(ROUGH, add(at, end), add(at, [width, end[1]]));
    }
    if !label.is_empty() {
        scene.text(
            ROUGH,
            add(at, [5.05, 6.0]),
            label,
            SIZE,
            TextAnchor::Start,
            false,
        );
    }
    if !note.is_empty() {
        scene.text(
            ROUGH,
            add(at, [5.05, 2.0]),
            note,
            2.5,
            TextAnchor::Start,
            false,
        );
    }
}

pub(super) fn render_general_roughness(
    scene: &mut VectorSheet,
    spec: &GeneralRoughnessCorner,
    placement: Point,
) {
    let (label, note) = roughness_labels(&spec.spec);
    let width = roughness_width(&label, note);
    // With the automatic corner placement, keep the entire mark to its left.
    let placement = if spec.placement_mm.is_none() {
        sub(
            placement,
            [
                width + if spec.has_other_surfaces { 12.0 } else { 0.0 },
                0.0,
            ],
        )
    } else {
        placement
    };
    roughness(scene, &spec.spec, placement);
    if spec.has_other_surfaces {
        let at = add(placement, [width + 3.0, 5.4]);
        text_center(scene, ROUGH, add(at, [0.0, 1.75]), "(", 5.0);
        scene.path(
            ROUGH,
            vec![
                add(at, [2.0, 2.0]),
                add(at, [3.15, 0.0]),
                add(at, [5.0, 4.0]),
            ],
            false,
            false,
        );
        text_center(scene, ROUGH, add(at, [7.3, 1.75]), ")", 5.0);
    }
}

fn weld(scene: &mut VectorSheet, at: Point, points: &[Point], spec: &WeldSpec) {
    let direction = if route(points, at)
        .iter()
        .rev()
        .find(|p| length(sub(**p, at)) > 1e-6)
        .is_some_and(|p| p[0] > at[0])
    {
        -1.0
    } else {
        1.0
    };
    let mut left = 4.0_f64;
    let mut right = 4.0_f64;
    let size = spec.leg_size_mm.map(number);
    let pitch = spec.pitch_mm.map(number);
    if let Some(size) = &size {
        left += text_width(size, SIZE);
    }
    if let Some(pitch) = &pitch {
        right += text_width(pitch, SIZE);
    }
    let (before, after) = if direction > 0.0 {
        (left, right)
    } else {
        (right, left)
    };
    let weld_x = before + 3.0;
    let end_x = weld_x + 3.0 + after;
    let end = add(at, [direction * end_x, 0.0]);
    leader(scene, WELD, points, at, Attachment::Point, true);
    scene.line(WELD, at, end);
    if spec.all_around {
        scene.circle(WELD, at, 1.25, false);
    }
    if spec.field_weld {
        scene.path(
            WELD,
            vec![
                at,
                add(at, [0.0, 6.4]),
                add(at, [direction * 3.9, 5.0]),
                add(at, [0.0, 3.7]),
            ],
            false,
            false,
        );
    }
    let center = add(at, [direction * weld_x, 0.0]);
    for (show_parameters, side) in [
        (spec.arrow_side || spec.both_sides, -1.0),
        (!spec.arrow_side || spec.both_sides, 1.0),
    ] {
        if show_parameters || spec.weld_type == WeldType::DoubleVGroove {
            weld_glyph(scene, center, side, spec.weld_type);
        }
        if !show_parameters {
            continue;
        }
        let baseline = if side < 0.0 { -3.55 } else { 0.95 };
        if let Some(size) = &size {
            scene.text(
                WELD,
                add(center, [-3.6, baseline]),
                size,
                SIZE,
                TextAnchor::End,
                false,
            );
        }
        if let Some(pitch) = &pitch {
            // This payload has pitch but no weld length; show only the supplied value.
            scene.text(
                WELD,
                add(center, [3.6, baseline]),
                pitch,
                SIZE,
                TextAnchor::Start,
                false,
            );
        }
        if let Some(angle) = spec.angle_deg {
            let pos = if side < 0.0 { -8.8 } else { 6.6 };
            scene.text(
                WELD,
                add(center, [0.0, pos]),
                format!("{}°", number(angle)),
                2.5,
                TextAnchor::Middle,
                false,
            );
        }
        if let Some(gap) = spec.root_gap_mm {
            let pos = if side < 0.0 { -5.8 } else { 3.6 };
            scene.text(
                WELD,
                add(center, [0.0, pos]),
                number(gap),
                2.5,
                TextAnchor::Middle,
                false,
            );
        }
    }
    if let Some(note) = spec.tail_note.as_deref().filter(|s| !s.is_empty()) {
        scene.path(
            WELD,
            vec![
                add(end, [direction * 3.0, 2.0]),
                end,
                add(end, [direction * 3.0, -2.0]),
            ],
            false,
            false,
        );
        let anchor = if direction > 0.0 {
            TextAnchor::Start
        } else {
            TextAnchor::End
        };
        scene.text(
            WELD,
            add(end, [direction * 3.8, -0.9]),
            note,
            2.8,
            anchor,
            false,
        );
    }
}

fn weld_glyph(scene: &mut VectorSheet, center: Point, side: f64, typ: WeldType) {
    let at = |p: Point| add(center, [p[0], p[1] * side]);
    let path = |scene: &mut VectorSheet, points: &[Point], closed| {
        scene.path(
            WELD,
            points.iter().copied().map(at).collect(),
            closed,
            false,
        );
    };
    match typ {
        WeldType::Fillet => path(scene, &[[-1.7, 0.0], [-1.7, 3.0], [1.9, 0.0]], false),
        WeldType::VGroove | WeldType::DoubleVGroove => {
            path(scene, &[[-1.8, 3.1], [0.0, 0.0], [1.8, 3.1]], false)
        }
        WeldType::BevelGroove => path(scene, &[[0.0, 3.1], [0.0, 0.0], [1.9, 3.1]], false),
        WeldType::Plug => path(
            scene,
            &[[-1.9, 0.0], [-1.65, 2.45], [1.65, 2.45], [1.9, 0.0]],
            true,
        ),
        WeldType::Spot => scene.circle(WELD, at([0.0, 1.65]), 1.35, false),
        WeldType::Seam => {
            path(scene, &[[-2.0, 0.95], [2.0, 0.95]], false);
            path(scene, &[[-2.0, 2.35], [2.0, 2.35]], false);
        }
    }
}

pub(super) fn render_section_marker(
    scene: &mut VectorSheet,
    spec: &SectionMarkerSpec,
    origin: Point,
) {
    let points: Vec<_> = spec.cut_points_mm.iter().map(|&p| add(origin, p)).collect();
    if points.len() < 2 {
        return;
    }
    let first = points[0];
    let last = points[points.len() - 1];
    let direction = unit(spec.arrow_dir).or_else(|| unit(normal(sub(last, first))));
    let Some(direction) = direction else {
        return;
    };
    let len = spec
        .arrow_len_mm
        .filter(|&v| v.is_finite() && v > 0.0)
        .unwrap_or(6.0);
    scene.path(VectorLayer::Center, points, false, false);
    for end in [first, last] {
        let tail = sub(end, mul(direction, len));
        scene.line(VectorLayer::Dim, tail, end);
        arrow(scene, VectorLayer::Dim, end, tail, 2.8_f64.min(len * 0.8));
        let label = sub(tail, mul(direction, 2.7));
        text_center(scene, VectorLayer::Dim, label, &spec.label, SIZE);
    }
}

pub(super) fn projection_symbol(
    scene: &mut VectorSheet,
    center: Point,
    scale: f64,
    projection: ProjectionStandard,
) {
    if !scale.is_finite() || scale <= 0.0 {
        return;
    }
    let (cone_x, circle_x) = match projection {
        ProjectionStandard::FirstAngle => (-5.0, 7.5),
        ProjectionStandard::ThirdAngle => (5.0, -7.5),
    };
    let at = |x, y| add(center, mul([x, y], scale));
    scene.path(
        VectorLayer::Visible,
        vec![
            at(cone_x - 4.7, -2.1),
            at(cone_x + 4.7, -4.25),
            at(cone_x + 4.7, 4.25),
            at(cone_x - 4.7, 2.1),
        ],
        true,
        false,
    );
    scene.circle(VectorLayer::Visible, at(circle_x, 0.0), 4.25 * scale, false);
    scene.circle(VectorLayer::Visible, at(circle_x, 0.0), 2.1 * scale, false);
    scene.line(VectorLayer::Center, at(-13.0, 0.0), at(13.0, 0.0));
    scene.line(VectorLayer::Center, at(circle_x, -5.55), at(circle_x, 5.55));
}
