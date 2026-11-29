//! CPU reference implementation of the ray-beam DFM gate.
//!
//! The evaluator intentionally uses the same triangle/LBVH representation as the
//! interference pass, with ROI centroid rebasing in `f64` for large-coordinate
//! invariance and exhaustive per-triangle coverage on faces up to 128 triangles
//! (plus smallest/largest + stratified coverage on larger faces) so localized
//! thin webs cannot slip past sparse area-weighted sampling.

use std::collections::BTreeMap;

use cad_math::distance::closest_point_on_triangle_3d;
use serde::{Deserialize, Serialize};

use crate::lbvh::{Aabb3, LbvhTree, TriRef, cross, dot, parallel_worker_count, sub};
use crate::roi::RoiAnchor;

/// Maximum non-degenerate triangles on a single face slot for which every
/// triangle's centroid is unconditionally sampled.
pub(crate) const EXHAUSTIVE_TRIANGLE_SAMPLE_LIMIT: usize = 128;

/// Maximum outward-normal dot product for an opposite wall hit during normal-ray
/// thickness measurement (`cos(104.5°) ≈ -0.25`). Ignores grazing side walls
/// within ~14.5° of perpendicular while detecting parallel, drafted, and
/// beveled opposite walls up to ~75° draft.
const OPPOSITE_WALL_MAX_DOT: f64 = -0.25;

/// Configuration for the ray-beam DFM pass.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DfmConfig {
    pub min_wall_thickness_mm: f64,
    pub min_draft_angle_deg: f64,
    /// Signed pull direction for the mold half. A zero vector disables draft.
    pub pull_dir: [f64; 3],
    /// Candidate outward directions from the surface toward the tool. An
    /// empty list disables accessibility checking.
    pub tool_axes: Vec<[f64; 3]>,
    /// Sampling budget per face slot, with at least one sample per instance
    /// contributing nondegenerate triangles to that slot.
    pub samples_per_face: usize,
}

/// The DFM conditions reported for an individual topological face slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DfmViolationKind {
    ThinWall,
    DraftAngle,
    ToolAccessibility,
}

/// Aggregated DFM metrics for a `face_slot_id`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FaceDfmMetrics {
    pub face_slot_id: u32,
    /// Minimum inward normal ray distance to an oppositely oriented triangle.
    pub min_thickness_mm: Option<f64>,
    /// Minimum sampled diameter of a sphere tangent on the inside of the mesh.
    #[serde(default)]
    pub rolling_sphere_min_thickness_mm: Option<f64>,
    /// Number of sampled points blocked in both mold pull directions.
    #[serde(default)]
    pub undercut_count: usize,
    pub draft_angle_deg: Option<f64>,
    pub accessible: bool,
    pub violations: Vec<DfmViolationKind>,
}

/// Results of evaluating all face slots in an input triangle set.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DfmReport {
    pub faces: Vec<FaceDfmMetrics>,
    /// Smallest reported rolling-sphere diameter across all face slots.
    #[serde(default)]
    pub rolling_sphere_min_thickness_mm: Option<f64>,
    /// Total number of sampled points blocked in both mold pull directions.
    #[serde(default)]
    pub undercut_count: usize,
}

impl DfmReport {
    pub(crate) fn from_faces(faces: Vec<FaceDfmMetrics>) -> Self {
        Self {
            rolling_sphere_min_thickness_mm: faces
                .iter()
                .filter_map(|face| face.rolling_sphere_min_thickness_mm)
                .reduce(f64::min),
            undercut_count: faces.iter().map(|face| face.undercut_count).sum(),
            faces,
        }
    }

    /// Returns true when every evaluated face passes all configured gates.
    pub fn is_clear(&self) -> bool {
        self.undercut_count == 0 && self.violation_count() == 0
    }

    /// Number of face slots that have at least one violation.
    pub fn violation_count(&self) -> usize {
        self.faces
            .iter()
            .filter(|face| !face.violations.is_empty() || face.undercut_count > 0)
            .count()
    }
}

#[derive(Clone, Copy)]
struct Sample {
    position: [f64; 3],
    normal: [f64; 3],
    triangle_index: usize,
    instance_id: u32,
}

/// Evaluate DFM with legacy normal-ray thickness and signed draft gates.
///
/// Also reports rolling-sphere thickness and bidirectional pull obstructions.
/// Triangles use outward winding and are rebased in `f64` before building the
/// LBVH. All surface queries ignore triangles from other instances.
pub fn evaluate_raybeam_dfm(tris: &[TriRef], config: &DfmConfig) -> DfmReport {
    evaluate_dfm(tris, config, false)
}

/// Evaluate DFM using rolling-sphere wall thickness and two mold halves.
///
/// A sample's wall thickness is the diameter of the largest sphere tangent
/// at that sample on the inside of the mesh. Use closed, outward-wound meshes
/// for solid measurements. Each triangle's draft angle is measured relative to
/// the pull direction facing its mold half; the worst angle on the face is
/// reported. A point obstructed in both pull directions is an undercut.
pub fn evaluate_rolling_sphere_dfm(tris: &[TriRef], config: &DfmConfig) -> DfmReport {
    evaluate_dfm(tris, config, true)
}

fn evaluate_dfm(tris: &[TriRef], config: &DfmConfig, two_mold_halves: bool) -> DfmReport {
    if tris.is_empty() {
        return DfmReport::default();
    }

    let anchor = RoiAnchor::from_triangles(tris);
    let local_tris = anchor.rebase_triangles(tris);
    let tree = LbvhTree::build(&local_tris);

    let geom_workers = parallel_worker_count(local_tris.len());
    let geometry: Vec<_> = if geom_workers <= 1 {
        local_tris.iter().map(triangle_geometry).collect()
    } else {
        let chunk_size = local_tris.len().div_ceil(geom_workers);
        let mut geom = vec![([0.0; 3], 0.0); local_tris.len()];
        std::thread::scope(|scope| {
            for (tri_chunk, dst_chunk) in local_tris
                .chunks(chunk_size)
                .zip(geom.chunks_mut(chunk_size))
            {
                scope.spawn(move || {
                    for (tri, dst) in tri_chunk.iter().zip(dst_chunk.iter_mut()) {
                        *dst = triangle_geometry(tri);
                    }
                });
            }
        });
        geom
    };

    let normalized_pull = normalize(config.pull_dir);
    let tool_axes = config
        .tool_axes
        .iter()
        .copied()
        .map(normalize)
        .filter(|axis| axis != &[0.0, 0.0, 0.0])
        .collect::<Vec<_>>();

    let mut slots: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (index, tri) in local_tris.iter().enumerate() {
        slots.entry(tri.face_slot_id).or_default().push(index);
    }

    struct FacePrepared {
        face_slot_id: u32,
        draft_angle_deg: Option<f64>,
        has_samples: bool,
    }

    let mut face_prep = Vec::with_capacity(slots.len());
    let mut flat_samples: Vec<(usize, Sample)> = Vec::new();
    for (face_idx, (face_slot_id, triangle_indices)) in slots.into_iter().enumerate() {
        let sample_plan = select_face_samples(
            &local_tris,
            &geometry,
            &triangle_indices,
            config.samples_per_face,
        );
        let draft_angle_deg = if normalized_pull == [0.0, 0.0, 0.0] {
            None
        } else {
            triangle_indices
                .iter()
                .filter_map(|&triangle_index| {
                    let (normal, _) = geometry[triangle_index];
                    (normal != [0.0, 0.0, 0.0]).then(|| {
                        let alignment = dot(normal, normalized_pull).clamp(-1.0, 1.0);
                        let mold_alignment = if two_mold_halves {
                            alignment.abs()
                        } else {
                            alignment
                        };
                        mold_alignment.asin().to_degrees()
                    })
                })
                .reduce(f64::min)
        };
        let has_samples = !sample_plan.is_empty();
        for (triangle_index, bary) in sample_plan {
            flat_samples.push((
                face_idx,
                sample_at(&local_tris, &geometry, triangle_index, bary),
            ));
        }
        face_prep.push(FacePrepared {
            face_slot_id,
            draft_angle_deg,
            has_samples,
        });
    }

    let check_tool = !config.tool_axes.is_empty();
    let evaluate_chunk = |chunk: &[(usize, Sample)]| {
        let mut metrics = vec![SurfaceMetrics::default(); face_prep.len()];
        for &(face_idx, sample) in chunk {
            let face = &mut metrics[face_idx];
            let ray_thickness = first_opposite_wall_hit(&tree, &geometry, sample);
            face.ray_thickness = min_measurement(face.ray_thickness, ray_thickness);
            face.sphere_thickness = min_measurement(
                face.sphere_thickness,
                rolling_sphere_diameter(&tree, &geometry, sample, ray_thickness),
            );
            if check_tool && face.accessible {
                face.accessible = has_accessible_tool_axis(&tree, sample, &tool_axes);
            }
            let pull_origin = pull_ray_origin(sample.position, sample.normal);
            face.undercut_count += usize::from(
                normalized_pull != [0.0; 3]
                    && has_surface_blocker_from(&tree, pull_origin, sample, normalized_pull)
                    && has_surface_blocker_from(
                        &tree,
                        pull_origin,
                        sample,
                        scale(normalized_pull, -1.0),
                    ),
            );
        }
        metrics
    };
    let sample_workers = parallel_worker_count(flat_samples.len());
    let surface_metrics = if sample_workers <= 1 {
        evaluate_chunk(&flat_samples)
    } else {
        let chunk_size = flat_samples.len().div_ceil(sample_workers);
        std::thread::scope(|scope| {
            let mut handles = flat_samples
                .chunks(chunk_size)
                .map(|chunk| scope.spawn(|| evaluate_chunk(chunk)));
            let mut merged = handles
                .next()
                .expect("parallel DFM evaluation requires samples")
                .join()
                .expect("dfm raybeam worker panicked");
            for handle in handles {
                for (merged, partial) in merged
                    .iter_mut()
                    .zip(handle.join().expect("dfm raybeam worker panicked"))
                {
                    merged.ray_thickness =
                        min_measurement(merged.ray_thickness, partial.ray_thickness);
                    merged.sphere_thickness =
                        min_measurement(merged.sphere_thickness, partial.sphere_thickness);
                    merged.accessible &= partial.accessible;
                    merged.undercut_count += partial.undercut_count;
                }
            }
            merged
        })
    };

    let faces = face_prep
        .into_iter()
        .zip(surface_metrics)
        .map(|(prep, surface)| {
            let draft_angle_deg = prep.draft_angle_deg;
            let accessible = prep.has_samples && surface.accessible;
            let wall_thickness = if two_mold_halves {
                surface.sphere_thickness
            } else {
                surface.ray_thickness
            };
            let mut violations = Vec::new();
            if wall_thickness.is_some_and(|thickness| thickness < config.min_wall_thickness_mm) {
                violations.push(DfmViolationKind::ThinWall);
            }
            if draft_angle_deg.is_some_and(|angle| angle < config.min_draft_angle_deg) {
                violations.push(DfmViolationKind::DraftAngle);
            }
            if !accessible {
                violations.push(DfmViolationKind::ToolAccessibility);
            }
            FaceDfmMetrics {
                face_slot_id: prep.face_slot_id,
                min_thickness_mm: surface.ray_thickness,
                rolling_sphere_min_thickness_mm: surface.sphere_thickness,
                undercut_count: surface.undercut_count,
                draft_angle_deg,
                accessible,
                violations,
            }
        })
        .collect();

    DfmReport::from_faces(faces)
}

#[derive(Clone, Copy)]
struct SurfaceMetrics {
    ray_thickness: Option<f64>,
    sphere_thickness: Option<f64>,
    accessible: bool,
    undercut_count: usize,
}

impl Default for SurfaceMetrics {
    fn default() -> Self {
        Self {
            ray_thickness: None,
            sphere_thickness: None,
            accessible: true,
            undercut_count: 0,
        }
    }
}

fn min_measurement(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        _ => a.or(b),
    }
}

/// Deterministic face-slot sampling plan shared by both the CPU LBVH evaluator
/// and the WebGPU compute runner for exact backend parity.
///
/// Guarantees:
/// - When a face slot has at most `EXHAUSTIVE_TRIANGLE_SAMPLE_LIMIT` (128)
///   non-degenerate triangles, every triangle's centroid is sampled so tiny
///   localized thin webs or ribs cannot slip past area-weighted sampling.
/// - On larger tessellations (> 128 triangles), both the largest and smallest
///   non-degenerate triangles per instance are sampled plus stratified
///   index-spaced centroids and area-weighted low-discrepancy interior points.
pub(crate) fn select_face_samples(
    tris: &[TriRef],
    geometry: &[([f64; 3], f64)],
    triangle_indices: &[usize],
    samples_per_face: usize,
) -> Vec<(usize, (f64, f64))> {
    let mut cumulative = Vec::with_capacity(triangle_indices.len());
    let mut nondegenerate = Vec::with_capacity(triangle_indices.len());
    let mut total_area = 0.0;
    let mut largest_by_instance: BTreeMap<u32, (usize, f64)> = BTreeMap::new();
    let mut smallest_by_instance: BTreeMap<u32, (usize, f64)> = BTreeMap::new();

    for &triangle_index in triangle_indices {
        let (_, area) = geometry[triangle_index];
        if area == 0.0 {
            continue;
        }
        total_area += area;
        cumulative.push((triangle_index, total_area));
        nondegenerate.push(triangle_index);
        let inst = tris[triangle_index].instance_id;
        largest_by_instance
            .entry(inst)
            .and_modify(|current| {
                if area > current.1 {
                    *current = (triangle_index, area);
                }
            })
            .or_insert((triangle_index, area));
        smallest_by_instance
            .entry(inst)
            .and_modify(|current| {
                if area < current.1 {
                    *current = (triangle_index, area);
                }
            })
            .or_insert((triangle_index, area));
    }
    if cumulative.is_empty() {
        return Vec::new();
    }

    let mut samples = Vec::new();
    if nondegenerate.len() <= EXHAUSTIVE_TRIANGLE_SAMPLE_LIMIT {
        for &triangle_index in &nondegenerate {
            samples.push((triangle_index, (1.0 / 3.0, 1.0 / 3.0)));
        }
    } else {
        for (&inst, &(largest_idx, _)) in &largest_by_instance {
            samples.push((largest_idx, (1.0 / 3.0, 1.0 / 3.0)));
            if let Some(&(smallest_idx, _)) = smallest_by_instance.get(&inst)
                && smallest_idx != largest_idx
            {
                samples.push((smallest_idx, (1.0 / 3.0, 1.0 / 3.0)));
            }
        }
        let stratified_target = samples_per_face.max(32).min(nondegenerate.len());
        for step in 0..stratified_target {
            let pos = (step * nondegenerate.len()) / stratified_target;
            samples.push((nondegenerate[pos], (1.0 / 3.0, 1.0 / 3.0)));
        }
    }

    let budget = samples_per_face.max(1).max(samples.len());
    let remaining = budget - samples.len();
    for index in 0..remaining {
        let target = ((index as f64 + 0.5) / remaining as f64) * total_area;
        let entry = cumulative.partition_point(|&(_, end)| end <= target);
        let triangle_index = cumulative[entry.min(cumulative.len() - 1)].0;
        samples.push((triangle_index, barycentric_sample(index)));
    }
    samples
}

fn sample_at(
    tris: &[TriRef],
    geometry: &[([f64; 3], f64)],
    triangle_index: usize,
    (u, v): (f64, f64),
) -> Sample {
    let tri = &tris[triangle_index];
    Sample {
        position: add(
            tri.a,
            add(scale(sub(tri.b, tri.a), u), scale(sub(tri.c, tri.a), v)),
        ),
        normal: geometry[triangle_index].0,
        triangle_index,
        instance_id: tri.instance_id,
    }
}

fn barycentric_sample(index: usize) -> (f64, f64) {
    // A low-discrepancy triangular sequence gives stable coverage without a
    // random number generator, and reflects samples back into the simplex.
    let mut u = ((index as f64 + 0.5) * 0.618_033_988_749_894_9).fract();
    let mut v = ((index as f64 + 0.5) * 0.414_213_562_373_095).fract();
    if u + v > 1.0 {
        u = 1.0 - u;
        v = 1.0 - v;
    }
    (u, v)
}

fn first_opposite_wall_hit(
    tree: &LbvhTree,
    geometry: &[([f64; 3], f64)],
    sample: Sample,
) -> Option<f64> {
    let direction = scale(sample.normal, -1.0);
    tree.cast_ray_nearest_where(sample.position, direction, |triangle_index, hit_tri, _| {
        triangle_index != sample.triangle_index
            && hit_tri.instance_id == sample.instance_id
            && dot(geometry[triangle_index].0, sample.normal) <= OPPOSITE_WALL_MAX_DOT
    })
    .map(|hit| hit.distance_mm)
}

/// Host-side rolling-sphere refinement for the GPU's ray-based DFM report.
#[cfg(feature = "wgpu-compute")]
pub(crate) fn rolling_sphere_min_thickness_per_face(
    tris: &[TriRef],
    samples_per_face: usize,
) -> BTreeMap<u32, f64> {
    let anchor = RoiAnchor::from_triangles(tris);
    let local_tris = anchor.rebase_triangles(tris);
    let tree = LbvhTree::build(&local_tris);
    let geometry = local_tris.iter().map(triangle_geometry).collect::<Vec<_>>();
    let mut slots: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (index, tri) in local_tris.iter().enumerate() {
        slots.entry(tri.face_slot_id).or_default().push(index);
    }
    slots
        .into_iter()
        .filter_map(|(face_slot_id, indices)| {
            let thickness = select_face_samples(&local_tris, &geometry, &indices, samples_per_face)
                .into_iter()
                .filter_map(|(index, bary)| {
                    let sample = sample_at(&local_tris, &geometry, index, bary);
                    let ray_thickness = first_opposite_wall_hit(&tree, &geometry, sample);
                    rolling_sphere_diameter(&tree, &geometry, sample, ray_thickness)
                })
                .reduce(f64::min)?;
            Some((face_slot_id, thickness))
        })
        .collect()
}

fn rolling_sphere_diameter(
    tree: &LbvhTree,
    geometry: &[([f64; 3], f64)],
    sample: Sample,
    normal_ray_distance: Option<f64>,
) -> Option<f64> {
    let inward = scale(sample.normal, -1.0);
    let eligible = |index: usize, tri: &TriRef| {
        index != sample.triangle_index
            && tri.instance_id == sample.instance_id
            && geometry[index].1 > 0.0
    };
    // Any intersection on the inward normal is a valid upper bound: the
    // tangent sphere extends exactly one diameter along this ray.
    let mut radius = normal_ray_distance
        .map(|distance| distance * 0.5)
        .or_else(|| {
            tree.cast_ray_nearest_where(sample.position, inward, |index, tri, _| {
                eligible(index, tri)
            })
            .map(|hit| hit.distance_mm * 0.5)
        })
        .or_else(|| {
            // For a normal-ray miss, seed from any same-instance vertex lying
            // on the inward side. No eligible vertex means no finite bound.
            tree.triangles()
                .iter()
                .enumerate()
                .filter(|&(index, tri)| eligible(index, tri))
                .flat_map(|(_, tri)| [tri.a, tri.b, tri.c])
                .filter_map(|q| contact_radius(sub(q, sample.position), inward))
                .reduce(f64::min)
        })?;
    for _ in 0..16 {
        let center = add(sample.position, scale(inward, radius));
        let search = Aabb3 {
            min: center.map(|value| value - radius),
            max: center.map(|value| value + radius),
        };
        let mut next_radius = radius;
        for index in tree.query_aabb(&search) {
            let tri = &tree.triangles()[index];
            if !eligible(index, tri) {
                continue;
            }
            let q = closest_point_on_triangle_3d(center, tri.a, tri.b, tri.c);
            if let Some(contact) = contact_radius(sub(q, sample.position), inward) {
                next_radius = next_radius.min(contact);
            }
        }
        if radius - next_radius <= radius * 1e-12 {
            return Some(next_radius * 2.0);
        }
        radius = next_radius;
    }
    Some(radius * 2.0)
}

fn contact_radius(offset: [f64; 3], inward: [f64; 3]) -> Option<f64> {
    let distance_sq = dot(offset, offset);
    let inward_depth = dot(offset, inward);
    // A nearly coplanar point does not constrain the tangent sphere. The
    // relative tolerance avoids roundoff when projecting coplanar triangles.
    if inward_depth <= 16.0 * f64::EPSILON * distance_sq.sqrt() {
        return None;
    }
    // Solve |q - (p + r * inward)|² = r² for r. A contact with smaller
    // r lies inside the current sphere and limits it.
    let radius = distance_sq / (2.0 * inward_depth);
    (radius.is_finite() && radius > 0.0).then_some(radius)
}

/// Offset a surface-pull ray slightly along the outward surface normal so
/// tangent boundary rays (such as vertical walls of a convex box) do not graze
/// coplanar cap edges at the perimeter.
pub(crate) fn pull_ray_origin(position_local: [f64; 3], normal: [f64; 3]) -> [f64; 3] {
    let coord_scale = position_local
        .iter()
        .map(|v| v.abs())
        .fold(1.0_f64, f64::max);
    let eps = (coord_scale * 1.0e-5).max(1.0e-5);
    [
        position_local[0] + normal[0] * eps,
        position_local[1] + normal[1] * eps,
        position_local[2] + normal[2] * eps,
    ]
}

fn has_surface_blocker_from(
    tree: &LbvhTree,
    origin: [f64; 3],
    sample: Sample,
    direction: [f64; 3],
) -> bool {
    tree.cast_ray_nearest_where(origin, direction, |triangle_index, hit_tri, _| {
        triangle_index != sample.triangle_index && hit_tri.instance_id == sample.instance_id
    })
    .is_some()
}

/// Surface-ray modes 2 (+pull) and 3 (-pull), which use the same blocker
/// predicate as mode 1 but also allow tangent and inward directions.
fn has_surface_blocker(tree: &LbvhTree, sample: Sample, direction: [f64; 3]) -> bool {
    has_surface_blocker_from(tree, sample.position, sample, direction)
}

fn has_accessible_tool_axis(tree: &LbvhTree, sample: Sample, tool_axes: &[[f64; 3]]) -> bool {
    tool_axes
        .iter()
        .copied()
        .any(|axis| dot(axis, sample.normal) > 0.0 && !has_surface_blocker(tree, sample, axis))
}

fn triangle_geometry(tri: &TriRef) -> ([f64; 3], f64) {
    let normal = cross(sub(tri.b, tri.a), sub(tri.c, tri.a));
    let length = magnitude(normal);
    if length > 0.0 && length.is_finite() {
        (normal.map(|value| value / length), length * 0.5)
    } else {
        ([0.0; 3], 0.0)
    }
}

fn normalize(vector: [f64; 3]) -> [f64; 3] {
    let length = magnitude(vector);
    if length > 0.0 && length.is_finite() {
        vector.map(|value| value / length)
    } else {
        [0.0; 3]
    }
}

fn magnitude([x, y, z]: [f64; 3]) -> f64 {
    x.hypot(y).hypot(z)
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(vector: [f64; 3], factor: f64) -> [f64; 3] {
    [vector[0] * factor, vector[1] * factor, vector[2] * factor]
}
