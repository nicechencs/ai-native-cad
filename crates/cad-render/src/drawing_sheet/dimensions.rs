use std::f64::consts::{PI, TAU};

use cad_ir::{PmiDimKind, ToleranceSpec};

use super::{DimDrawKind, ExplicitDimensionSpec, TextAnchor, VectorLayer, VectorSheet, text_width};

pub(super) type Point = [f64; 2];
const DIM: VectorLayer = VectorLayer::Dim;
const TEXT_SIZE: f64 = 3.5;
const TOL_SIZE: f64 = 2.5;
const ARROW: f64 = 2.8;
const EXTENSION_GAP: f64 = 0.8;
const EXTENSION_OVERHANG: f64 = 1.5;
const TEXT_GAP: f64 = 0.8;
const EPS: f64 = 1e-9;

pub(super) fn add(a: Point, b: Point) -> Point {
    [a[0] + b[0], a[1] + b[1]]
}

pub(super) fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}

pub(super) fn mul(a: Point, k: f64) -> Point {
    [a[0] * k, a[1] * k]
}

pub(super) fn length(a: Point) -> f64 {
    a[0].hypot(a[1])
}

pub(super) fn unit(a: Point) -> Option<Point> {
    let len = length(a);
    (len.is_finite() && len > EPS).then(|| mul(a, 1.0 / len))
}

pub(super) fn normal(a: Point) -> Point {
    [-a[1], a[0]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// Draw a filled arrow with its point at `tip` and shaft toward `from`.
pub(super) fn arrow(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    tip: Point,
    from: Point,
    size: f64,
) {
    let Some(direction) = unit(sub(from, tip)) else {
        return;
    };
    let base = add(tip, mul(direction, size));
    let half_width = mul(normal(direction), size * 0.16);
    scene.path(
        layer,
        vec![tip, add(base, half_width), sub(base, half_width)],
        true,
        true,
    );
}

fn extension(scene: &mut VectorSheet, layer: VectorLayer, feature: Point, endpoint: Point) {
    let offset = sub(endpoint, feature);
    if let Some(dir) = unit(offset) {
        scene.line(
            layer,
            add(feature, mul(dir, EXTENSION_GAP.min(length(offset) * 0.5))),
            add(endpoint, mul(dir, EXTENSION_OVERHANG)),
        );
    }
}

pub(super) fn number(value: f64) -> String {
    if value == 0.0 {
        "0".into()
    } else {
        value.to_string()
    }
}

fn deviation(value: f64) -> String {
    if value == 0.0 {
        "0".into()
    } else if value > 0.0 {
        format!("+{}", number(value))
    } else {
        format!("−{}", number(value.abs()))
    }
}

#[derive(Default)]
struct Label {
    main: String,
    upper: Option<String>,
    lower: Option<String>,
    second: Option<String>,
    taper: bool,
}

impl Label {
    fn new(mut main: String, tolerance: &ToleranceSpec) -> Self {
        let (upper, lower) = match tolerance {
            ToleranceSpec::None => (None, None),
            ToleranceSpec::Reference => {
                let trimmed = main.trim();
                if !(trimmed.starts_with('(') && trimmed.ends_with(')')) {
                    main = format!("({trimmed})");
                }
                (None, None)
            }
            ToleranceSpec::Symmetric { plus_minus_mm } => {
                main.push_str(&format!(" ±{}", number(plus_minus_mm.abs())));
                (None, None)
            }
            ToleranceSpec::Limits { upper_mm, lower_mm } => {
                (Some(deviation(*upper_mm)), Some(deviation(*lower_mm)))
            }
            ToleranceSpec::IsoFit {
                code,
                upper_mm,
                lower_mm,
            } => {
                let code = code.trim();
                if !code.is_empty() && !main.trim_end().ends_with(code) {
                    main.push_str(code);
                }
                (upper_mm.map(deviation), lower_mm.map(deviation))
            }
        };
        Self {
            main,
            upper,
            lower,
            ..Self::default()
        }
    }

    fn symbol_width(&self) -> f64 {
        if self.taper { 5.5 } else { 0.0 }
    }

    fn primary_width(&self) -> f64 {
        let tolerance_width = [&self.upper, &self.lower]
            .into_iter()
            .flatten()
            .map(|s| text_width(s, TOL_SIZE) + TEXT_GAP)
            .fold(0.0, f64::max);
        self.symbol_width() + text_width(&self.main, TEXT_SIZE) + tolerance_width
    }

    fn width(&self) -> f64 {
        self.second.as_ref().map_or(self.primary_width(), |second| {
            self.primary_width().max(text_width(second, TOL_SIZE))
        })
    }

    fn clearance(&self) -> f64 {
        if self.second.is_some() {
            4.7
        } else if self.lower.is_some() {
            1.4
        } else {
            TEXT_GAP
        }
    }

    /// `baseline` is the left end of the first line, in the rotated label frame.
    fn draw(&self, scene: &mut VectorSheet, layer: VectorLayer, baseline: Point, x: Point) {
        let y = normal(x);
        let at = |left, up| add(add(baseline, mul(x, left)), mul(y, up));
        let angle = x[1].atan2(x[0]).to_degrees();
        if self.taper {
            scene.path(
                layer,
                vec![at(0.0, 0.0), at(4.5, 1.25), at(0.0, 2.5)],
                true,
                false,
            );
        }
        let mut draw = |pos, text: &str, size| {
            if angle.abs() < EPS {
                scene.text(layer, pos, text, size, TextAnchor::Start, false);
            } else {
                scene.rotated_text(layer, pos, text, size, TextAnchor::Start, false, angle);
            }
        };
        draw(at(self.symbol_width(), 0.0), &self.main, TEXT_SIZE);
        let end = self.symbol_width() + text_width(&self.main, TEXT_SIZE) + TEXT_GAP;
        if let Some(upper) = &self.upper {
            draw(at(end, 1.45), upper, TOL_SIZE);
        }
        if let Some(lower) = &self.lower {
            draw(at(end, -0.95), lower, TOL_SIZE);
        }
        if let Some(second) = &self.second {
            draw(at(0.0, -4.0), second, TOL_SIZE);
        }
    }
}

fn default_prefix(kind: PmiDimKind) -> &'static str {
    match kind {
        PmiDimKind::Diameter => "⌀",
        PmiDimKind::Radius => "R",
        PmiDimKind::Chamfer => "C",
        _ => "",
    }
}

fn decorate(nominal: &str, prefix: &str, suffix: Option<&str>) -> String {
    format!("{prefix}{nominal}{}", suffix.unwrap_or_default())
}

pub(super) fn render_pmi_dimension(
    scene: &mut VectorSheet,
    position: Point,
    payload: &cad_ir::PmiPayload,
) {
    let cad_ir::PmiPayload::Dimension {
        dim_kind,
        nominal,
        unit,
        prefix,
        suffix,
        tolerance,
        display_text,
    } = payload
    else {
        return;
    };
    let unit = match unit.as_str() {
        "deg" | "°" => "°".to_owned(),
        "" if *dim_kind == PmiDimKind::Angle => "°".to_owned(),
        "" | "mm" => String::new(),
        other => format!(" {other}"),
    };
    let label = Label {
        taper: *dim_kind == PmiDimKind::Taper,
        ..Label::new(
            display_text.clone().unwrap_or_else(|| {
                decorate(
                    &format!("{}{unit}", number(*nominal)),
                    prefix
                        .as_deref()
                        .unwrap_or_else(|| default_prefix(*dim_kind)),
                    suffix.as_deref(),
                )
            }),
            tolerance,
        )
    };
    label.draw(scene, DIM, position, [1.0, 0.0]);
}

/// Render a legacy resolved associative dimension with a dimension bar and arrows
/// rather than bare floating text.
pub(super) fn render_resolved_associative_dimension(
    scene: &mut VectorSheet,
    position: Point,
    text: &str,
    dangling: bool,
) {
    let layer = if dangling {
        VectorLayer::DimDangling
    } else {
        VectorLayer::Dim
    };
    let half = (text_width(text, TEXT_SIZE) * 0.5 + ARROW + 1.5).max(6.0);
    let left = [position[0] - half, position[1]];
    let right = [position[0] + half, position[1]];
    dimension_line(scene, layer, left, right, text_width(text, TEXT_SIZE));
    scene.text(
        layer,
        [position[0], position[1] + TEXT_GAP],
        text,
        TEXT_SIZE,
        TextAnchor::Middle,
        false,
    );
}

pub(super) fn render_dimension(
    scene: &mut VectorSheet,
    spec: &ExplicitDimensionSpec,
    origin: Point,
    layer: VectorLayer,
) {
    let first = add(origin, spec.p1_mm);
    let second = spec.p2_mm.map(|p| add(origin, p));
    let center = spec.arc_center_mm.map(|p| add(origin, p));
    let text = add(origin, spec.text_pos_mm);
    let default = match spec.kind {
        DimDrawKind::Diameter => "⌀",
        DimDrawKind::Radius => "R",
        DimDrawKind::Chamfer => "C",
        _ => "",
    };
    let nominal = spec
        .nominal_text
        .clone()
        .unwrap_or_else(|| match spec.kind {
            DimDrawKind::Taper => spec
                .taper_ratio
                .clone()
                .unwrap_or_else(|| number(spec.nominal)),
            DimDrawKind::Angle => format!("{}°", number(spec.nominal)),
            _ => number(spec.nominal),
        });
    let label = Label {
        taper: matches!(spec.kind, DimDrawKind::Taper),
        second: spec.second_line.clone(),
        ..Label::new(
            decorate(
                &nominal,
                spec.prefix.as_deref().unwrap_or(default),
                spec.suffix.as_deref(),
            ),
            &spec.tolerance,
        )
    };
    match spec.kind {
        DimDrawKind::Linear | DimDrawKind::Aligned => {
            if let Some(second) = second {
                linear(
                    scene,
                    layer,
                    first,
                    second,
                    text,
                    &label,
                    matches!(spec.kind, DimDrawKind::Aligned),
                );
                return;
            }
        }
        DimDrawKind::Angle => {
            if let (Some(second), Some(center)) = (second, center) {
                if angular(
                    scene,
                    layer,
                    first,
                    second,
                    center,
                    text,
                    &label,
                    spec.nominal.abs() > 180.0,
                ) {
                    return;
                }
            }
        }
        DimDrawKind::Diameter => {
            if let Some(other) = second.or_else(|| center.map(|c| add(c, sub(c, first)))) {
                diametric(scene, layer, first, other, text, &label);
                return;
            }
        }
        DimDrawKind::Radius => {
            radial(scene, layer, first, center.or(second), text, &label);
            return;
        }
        DimDrawKind::Chamfer
        | DimDrawKind::Taper
        | DimDrawKind::HoleCallout
        | DimDrawKind::Leader => {}
    }
    callout(scene, layer, first, second, text, &label);
}

fn readable(direction: Point) -> Point {
    if direction[0] < -EPS || (direction[0].abs() <= EPS && direction[1] < 0.0) {
        mul(direction, -1.0)
    } else {
        direction
    }
}

fn centered_label(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    center: Point,
    axis: Point,
    label: &Label,
) {
    label.draw(
        scene,
        layer,
        sub(center, mul(axis, label.primary_width() * 0.5)),
        axis,
    );
}

fn linear(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    first: Point,
    second: Point,
    text: Point,
    label: &Label,
    aligned: bool,
) {
    let delta = sub(second, first);
    let Some(direction) = unit(delta) else {
        callout(scene, layer, first, None, text, label);
        return;
    };
    let axis = if aligned {
        readable(direction)
    } else {
        let midpoint = add(first, mul(delta, 0.5));
        let offset = sub(text, midpoint);
        // Linear dimensions use a sheet axis; the label offset determines which one.
        if delta[1].abs() <= EPS || (delta[0].abs() > EPS && offset[1].abs() >= offset[0].abs()) {
            [1.0, 0.0]
        } else {
            [0.0, 1.0]
        }
    };
    let n = normal(axis);
    let project = |point| add(point, mul(n, dot(sub(text, point), n)));
    let a = project(first);
    let b = project(second);
    extension(scene, layer, first, a);
    extension(scene, layer, second, b);
    dimension_line(scene, layer, a, b, label.width());
    centered_label(scene, layer, add(text, mul(n, label.clearance())), axis, label);
}

fn dimension_line(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    a: Point,
    b: Point,
    text_width: f64,
) {
    let Some(dir) = unit(sub(b, a)) else {
        return;
    };
    scene.line(layer, a, b);
    if length(sub(b, a)) < 2.0 * ARROW + text_width + 2.0 * TEXT_GAP {
        let before = sub(a, mul(dir, ARROW + EXTENSION_OVERHANG));
        let after = add(b, mul(dir, ARROW + EXTENSION_OVERHANG));
        scene.line(layer, before, a);
        scene.line(layer, b, after);
        arrow(scene, layer, a, before, ARROW);
        arrow(scene, layer, b, after, ARROW);
    } else {
        arrow(scene, layer, a, b, ARROW);
        arrow(scene, layer, b, a, ARROW);
    }
}

#[allow(clippy::too_many_arguments)]
fn angular(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    first: Point,
    second: Point,
    center: Point,
    text: Point,
    label: &Label,
    reflex: bool,
) -> bool {
    let (Some(u), Some(v)) = (unit(sub(first, center)), unit(sub(second, center))) else {
        return false;
    };
    let start = u[1].atan2(u[0]);
    let end = v[1].atan2(v[0]);
    let minor = (end - start + PI).rem_euclid(TAU) - PI;
    if minor.abs() <= EPS {
        return false;
    }
    let sweep = if (minor.abs() - PI).abs() <= EPS {
        // For a straight angle either semicircle is valid; use the label side.
        PI.copysign(dot(normal(u), sub(text, center)))
    } else if reflex {
        minor - minor.signum() * TAU
    } else {
        minor
    };
    let text_radius = length(sub(text, center));
    let radius = if text_radius > 2.0 {
        text_radius - 1.5
    } else {
        length(sub(first, center)).min(length(sub(second, center)))
    };
    let at = |angle: f64| add(center, [radius * angle.cos(), radius * angle.sin()]);
    let segments = (sweep.abs() * 18.0).ceil() as usize;
    let a = at(start);
    let b = at(start + sweep);
    extension(scene, layer, first, a);
    extension(scene, layer, second, b);
    scene.path(
        layer,
        (0..=segments)
            .map(|i| at(start + sweep * i as f64 / segments as f64))
            .collect(),
        false,
        false,
    );
    let sign = sweep.signum();
    let arrow_size = ARROW.min(radius * sweep.abs() / 3.0);
    arrow(scene, layer, a, add(a, mul(normal(u), sign)), arrow_size);
    arrow(scene, layer, b, sub(b, mul(normal(v), sign)), arrow_size);
    centered_label(scene, layer, text, [1.0, 0.0], label);
    true
}

fn diametric(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    a: Point,
    b: Point,
    text: Point,
    label: &Label,
) {
    let Some(direction) = unit(sub(b, a)) else {
        callout(scene, layer, a, None, text, label);
        return;
    };
    let axis = readable(direction);
    let along = dot(sub(text, a), direction);
    let span = length(sub(b, a));
    dimension_line(scene, layer, a, b, label.width());
    if !(0.0..=span).contains(&along) {
        let end = if along < 0.0 { a } else { b };
        let reach = add(a, mul(direction, along));
        scene.line(layer, end, reach);
    }
    let projected = add(a, mul(direction, along));
    let n = normal(axis);
    let label_center = add(
        text,
        mul(
            n,
            (label.clearance() - dot(sub(text, projected), n)).max(0.0),
        ),
    );
    centered_label(scene, layer, label_center, axis, label);
}

fn radial(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    rim: Point,
    center: Option<Point>,
    text: Point,
    label: &Label,
) {
    let Some((center, direction)) = center.and_then(|c| unit(sub(rim, c)).map(|dir| (c, dir)))
    else {
        callout(scene, layer, rim, None, text, label);
        return;
    };
    let radius = length(sub(rim, center));
    if length(sub(text, center)) < radius {
        let axis = readable(direction);
        scene.line(layer, center, rim);
        arrow(scene, layer, rim, center, ARROW.min(radius * 0.8));
        centered_label(
            scene,
            layer,
            add(text, mul(normal(axis), label.clearance())),
            axis,
            label,
        );
    } else {
        // Even with the text outside the circle, the arrow shaft points radially.
        let run = dot(sub(text, rim), direction).max(ARROW + EXTENSION_OVERHANG);
        callout(
            scene,
            layer,
            rim,
            Some(add(rim, mul(direction, run))),
            text,
            label,
        );
    }
}

fn callout(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    target: Point,
    knee: Option<Point>,
    text: Point,
    label: &Label,
) {
    let baseline = [text[0], text[1] - label.clearance()];
    let right = add(baseline, [label.width(), 0.0]);
    let next = knee.unwrap_or(target);
    let join = if next[0] <= (baseline[0] + right[0]) * 0.5 {
        baseline
    } else {
        right
    };
    let first = knee
        .filter(|&p| length(sub(p, target)) > EPS)
        .unwrap_or(join);
    if length(sub(first, target)) > EPS {
        arrow(scene, layer, target, first, ARROW);
        scene.line(layer, target, first);
    }
    if length(sub(join, first)) > EPS {
        scene.line(layer, first, join);
    }
    scene.line(layer, baseline, right);
    label.draw(scene, layer, text, [1.0, 0.0]);
}
