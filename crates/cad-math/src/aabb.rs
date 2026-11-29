//! Outward rounding for axis-aligned bounding boxes.

/// Rounds a value toward negative infinity when its cast is finite.
pub fn f64_to_f32_down(v: f64) -> f32 {
    let c = v as f32;
    if c.is_finite() && (c as f64) > v {
        c.next_down()
    } else {
        c
    }
}

/// Rounds a value toward positive infinity when its cast is finite.
pub fn f64_to_f32_up(v: f64) -> f32 {
    let c = v as f32;
    if c.is_finite() && (c as f64) < v {
        c.next_up()
    } else {
        c
    }
}

/// Subtracts the origin in `f64` and rounds each bound outward to `f32`.
/// Returns `None` if any rounded bound is non-finite.
pub fn rebased_aabb_f32_conservative(
    min_mm: [f64; 3],
    max_mm: [f64; 3],
    origin_mm: [f64; 3],
) -> Option<([f32; 3], [f32; 3])> {
    let min = std::array::from_fn(|i| f64_to_f32_down(min_mm[i] - origin_mm[i]));
    let max = std::array::from_fn(|i| f64_to_f32_up(max_mm[i] - origin_mm[i]));
    min.into_iter()
        .chain(max)
        .all(f32::is_finite)
        .then_some((min, max))
}
