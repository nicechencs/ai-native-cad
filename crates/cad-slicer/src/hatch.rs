//! In-plane laser path compensation and hatch generation.

use crate::{ContourLoop, SliHatchSegment, SliceLayer, SlicerError, verify_layer_contours};

const MAX_SCANLINES: usize = 1_000_000;
const MAX_MITER_RATIO: f64 = 10.0;

/// Parameters of a parallel raster. Zero degrees scans along positive X first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HatchConfig {
    pub spacing_mm: f64,
    pub angle_deg: f64,
}

/// Offset every closed contour by a signed distance in millimeters.
///
/// Positive distances move towards the void (expand shells, shrink holes);
/// negative distances move towards material. Use half the beam diameter when
/// compensating for a circular beam. Corners are mitered. This operation does
/// not merge or split contours: intersections, collapsed edges, invalid
/// nesting and miters longer than ten times the offset are rejected.
pub fn beam_offset_mm(layer: &SliceLayer, distance_mm: f64) -> Result<SliceLayer, SlicerError> {
    if !distance_mm.is_finite() {
        return Err(SlicerError::InvalidConfig("beam offset must be finite"));
    }
    let invalid = |reason| SlicerError::InvalidContour {
        layer_index: layer.layer_index,
        reason,
    };
    if !verify_layer_contours(layer, 0.0).is_valid() {
        return Err(invalid("beam offset requires valid closed contours"));
    }
    if distance_mm == 0.0 {
        return Ok(layer.clone());
    }
    let mut result = SliceLayer {
        loops: Vec::with_capacity(layer.loops.len()),
        net_area_mm2: 0.0,
        total_perimeter_mm: 0.0,
        ..*layer
    };
    for contour in &layer.loops {
        let points = closed_points(contour);
        let normals: Vec<_> = edges(points)
            .map(|(a, b)| {
                let [dx, dy] = subtract(b, a);
                let length = dx.hypot(dy);
                [dy / length, -dx / length]
            })
            .collect();
        let mut offset = Vec::with_capacity(points.len());
        for (index, &point) in points.iter().enumerate() {
            let before = normals[(index + points.len() - 1) % points.len()];
            let after = normals[index];
            let denominator = 1.0 + dot(before, after);
            if denominator < 2.0 / MAX_MITER_RATIO.powi(2) {
                return Err(invalid("beam offset exceeds the corner miter limit"));
            }
            let direction = [
                (before[0] + after[0]) / denominator,
                (before[1] + after[1]) / denominator,
            ];
            offset.push(std::array::from_fn(|axis| {
                direction[axis].mul_add(distance_mm, point[axis])
            }));
        }
        for ((a, b), (new_a, new_b)) in edges(points).zip(edges(&offset)) {
            let [dx, dy] = subtract(b, a);
            let length = dx.hypot(dy);
            if dot([dx / length, dy / length], subtract(new_b, new_a)) <= 0.0 {
                return Err(invalid("beam offset collapses a contour edge"));
            }
        }
        let origin = offset[0];
        let area = edges(&offset)
            .map(|(a, b)| {
                let [ax, ay] = subtract(a, origin);
                let [bx, by] = subtract(b, origin);
                ax * by - ay * bx
            })
            .sum::<f64>()
            * 0.5;
        result.net_area_mm2 += area;
        result.total_perimeter_mm += edges(&offset)
            .map(|(a, b)| {
                let [dx, dy] = subtract(b, a);
                dx.hypot(dy)
            })
            .sum::<f64>();
        result.loops.push(ContourLoop {
            points_mm: offset,
            signed_area_mm2: area,
            is_hole: contour.is_hole,
            closed: true,
        });
    }
    if !result.net_area_mm2.is_finite()
        || !result.total_perimeter_mm.is_finite()
        || !verify_layer_contours(&result, 0.0).is_valid()
    {
        return Err(invalid("beam offset produces invalid contour geometry"));
    }
    // Disjoint final boundaries can still have changed containment if a large
    // offset moved a contour completely past a neighbor.
    for (i, contour) in result.loops.iter().enumerate() {
        for (j, other) in result.loops.iter().enumerate().filter(|(j, _)| *j != i) {
            if contains(closed_points(other), contour.points_mm[0])
                != contains(closed_points(&layer.loops[j]), layer.loops[i].points_mm[0])
            {
                return Err(invalid("beam offset changes contour nesting"));
            }
        }
    }
    Ok(result)
}

/// Clip parallel scanlines against all closed loops using the even-odd rule.
///
/// Angles are counterclockwise from X. Spacing is measured perpendicular to
/// the hatch direction, with the first line half a spacing from the lower
/// projected bound. Consecutive rows reverse both segment order and direction.
/// The returned vectors can be written as SLI hatches.
pub fn generate_hatch(
    layer: &SliceLayer,
    config: &HatchConfig,
) -> Result<Vec<SliHatchSegment>, SlicerError> {
    if !config.spacing_mm.is_finite() || config.spacing_mm <= 0.0 || !config.angle_deg.is_finite() {
        return Err(SlicerError::InvalidConfig(
            "hatch spacing must be finite and positive, and angle finite",
        ));
    }
    if layer.loops.is_empty() {
        return Ok(Vec::new());
    }
    let invalid = |reason| SlicerError::InvalidContour {
        layer_index: layer.layer_index,
        reason,
    };
    if !verify_layer_contours(layer, 0.0).is_valid() {
        return Err(invalid("hatching requires valid closed contours"));
    }
    let angle = (config.angle_deg % 360.0).to_radians();
    let (sin, cos) = angle.sin_cos();
    let direction = [cos, sin];
    let normal = [-sin, cos];
    let origin = layer.loops[0].points_mm[0];
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    let projected: Vec<Vec<_>> = layer
        .loops
        .iter()
        .map(|contour| {
            closed_points(contour)
                .iter()
                .map(|&point| {
                    let relative = subtract(point, origin);
                    let [u, v] = [dot(relative, direction), dot(relative, normal)];
                    min_v = min_v.min(v);
                    max_v = max_v.max(v);
                    [u, v]
                })
                .collect()
        })
        .collect();
    if projected
        .iter()
        .flatten()
        .flatten()
        .any(|value| !value.is_finite())
    {
        return Err(invalid("hatch projection is out of range"));
    }
    let row_count = ((max_v - min_v) / config.spacing_mm - 0.5).ceil().max(0.0);
    if !row_count.is_finite() || row_count > MAX_SCANLINES as f64 {
        return Err(SlicerError::InvalidConfig(
            "hatch scanline count is too large",
        ));
    }
    let mut hatch = Vec::new();
    let mut intersections = Vec::new();
    let mut previous_v = min_v;
    for row in 0..row_count as usize {
        let v = (row as f64 + 0.5).mul_add(config.spacing_mm, min_v);
        if v >= max_v {
            break;
        }
        if v <= previous_v {
            return Err(SlicerError::InvalidConfig(
                "hatch spacing is below coordinate precision",
            ));
        }
        previous_v = v;
        intersections.clear();
        intersections.extend(
            projected
                .iter()
                .flat_map(|points| edges(points))
                .filter_map(|(a, b)| crossing(a, b, v)),
        );
        if intersections.iter().any(|u| !u.is_finite()) || intersections.len() % 2 != 0 {
            return Err(invalid("invalid hatch scanline intersections"));
        }
        intersections.sort_unstable_by(f64::total_cmp);
        if row % 2 == 1 {
            intersections.reverse();
        }
        let world = |u: f64| {
            std::array::from_fn(|axis| {
                u.mul_add(direction[axis], v.mul_add(normal[axis], origin[axis]))
            })
        };
        for pair in intersections
            .chunks_exact(2)
            .filter(|pair| pair[0] != pair[1])
        {
            let [start_mm, end_mm] = [world(pair[0]), world(pair[1])];
            if !start_mm.into_iter().chain(end_mm).all(f64::is_finite) || start_mm == end_mm {
                return Err(invalid("hatch segment is out of coordinate precision"));
            }
            hatch.push(SliHatchSegment { start_mm, end_mm });
        }
    }
    Ok(hatch)
}

fn closed_points(contour: &ContourLoop) -> &[[f64; 2]] {
    let points = &contour.points_mm;
    if points.len() > 1 && points.first() == points.last() {
        &points[..points.len() - 1]
    } else {
        points
    }
}

fn edges(points: &[[f64; 2]]) -> impl Iterator<Item = ([f64; 2], [f64; 2])> + '_ {
    points
        .iter()
        .copied()
        .zip(points.iter().copied().cycle().skip(1))
}

fn subtract(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn crossing(a: [f64; 2], b: [f64; 2], v: f64) -> Option<f64> {
    // Half-open edge intervals count a shared vertex only once at a crossing.
    ((a[1] > v) != (b[1] > v)).then(|| {
        let (low, high) = if a[1] < b[1] { (a, b) } else { (b, a) };
        ((v - low[1]) / (high[1] - low[1])).mul_add(high[0] - low[0], low[0])
    })
}

fn contains(points: &[[f64; 2]], [x, y]: [f64; 2]) -> bool {
    edges(points)
        .filter_map(|(a, b)| crossing(a, b, y))
        .filter(|u| *u > x)
        .count()
        % 2
        == 1
}
