//! Bidirectional surface distance deviation engine (Hausdorff / RMS / P95 / P99).
//!
//! Computes exact triangle-to-surface closest-point distances over deterministic
//! per-face surface samples using an LBVH hierarchy on multi-core CPU or WebGPU.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::backend::{GpuComputeBackend, GpuComputeError};
use crate::lbvh::{LbvhTree, TriRef, cross, dot, parallel_worker_count, sub};

/// Configuration for bidirectional surface deviation analysis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviationConfig {
    /// Pass/fail tolerance band in millimetres for `in_tolerance_ratio`.
    pub tolerance_mm: f64,
    /// Target sample budget per `face_slot_id`.
    pub samples_per_face: usize,
    /// Hard upper bound on samples generated per mesh direction (`source -> target` and `target -> source`).
    pub max_samples_per_direction: usize,
    /// Include per-sample deviation cloud in the output report.
    pub include_sample_cloud: bool,
    /// Maximum number of worst-case hotspot face records retained per side.
    pub max_hotspot_faces: usize,
}

impl Default for DeviationConfig {
    fn default() -> Self {
        Self {
            tolerance_mm: 0.05,
            samples_per_face: 32,
            max_samples_per_direction: 16_384,
            include_sample_cloud: false,
            max_hotspot_faces: 16,
        }
    }
}

/// Aggregated surface deviation metrics for one topological face slot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FaceDeviationMetrics {
    pub face_slot_id: u32,
    pub sample_count: usize,
    pub max_abs_mm: f64,
    pub max_positive_mm: f64,
    pub max_negative_mm: f64,
    pub rms_mm: f64,
    pub mean_abs_mm: f64,
    pub out_of_tolerance_ratio: f64,
}

/// One sampled point with its signed deviation (`+` excess, `-` undercut) in millimetres.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviationSamplePoint {
    pub position_mm: [f64; 3],
    pub signed_distance_mm: f64,
    pub face_slot_id: u32,
    pub from_source: bool,
}

/// Complete bidirectional surface deviation report between `source` and `target`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviationReport {
    pub hausdorff_mm: f64,
    pub source_to_target_max_mm: f64,
    pub target_to_source_max_mm: f64,
    pub max_positive_mm: f64,
    pub max_negative_mm: f64,
    pub rms_mm: f64,
    pub mean_abs_mm: f64,
    pub p95_mm: f64,
    pub p99_mm: f64,
    pub in_tolerance_ratio: f64,
    pub tolerance_mm: f64,
    pub source_sample_count: usize,
    pub target_sample_count: usize,
    pub source_face_metrics: Vec<FaceDeviationMetrics>,
    pub target_face_metrics: Vec<FaceDeviationMetrics>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sample_cloud: Vec<DeviationSamplePoint>,
    pub backend: String,
}

impl DeviationReport {
    fn empty(tolerance_mm: f64, both_empty: bool, backend: &str) -> Self {
        let missing_dist = if both_empty { 0.0 } else { f64::INFINITY };
        Self {
            hausdorff_mm: missing_dist,
            source_to_target_max_mm: missing_dist,
            target_to_source_max_mm: missing_dist,
            max_positive_mm: 0.0,
            max_negative_mm: 0.0,
            rms_mm: missing_dist,
            mean_abs_mm: missing_dist,
            p95_mm: missing_dist,
            p99_mm: missing_dist,
            in_tolerance_ratio: if both_empty { 1.0 } else { 0.0 },
            tolerance_mm,
            source_sample_count: 0,
            target_sample_count: 0,
            source_face_metrics: Vec::new(),
            target_face_metrics: Vec::new(),
            sample_cloud: Vec::new(),
            backend: backend.to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SurfaceSample {
    position_mm: [f64; 3],
    face_slot_id: u32,
}

/// Computes bidirectional surface deviation using the multi-core CPU LBVH backend.
#[must_use]
pub fn analyze_mesh_deviation(
    source: &[TriRef],
    target: &[TriRef],
    config: &DeviationConfig,
) -> DeviationReport {
    analyze_mesh_deviation_cpu(source, target, config)
}

/// Computes bidirectional surface deviation using `backend` (WebGPU when active and
/// within page/range bounds, otherwise deterministic multi-core CPU LBVH).
pub fn analyze_mesh_deviation_with_backend(
    source: &[TriRef],
    target: &[TriRef],
    config: &DeviationConfig,
    backend: &GpuComputeBackend,
) -> Result<DeviationReport, GpuComputeError> {
    backend.analyze_mesh_deviation(source, target, config)
}

pub(crate) fn analyze_mesh_deviation_cpu(
    source: &[TriRef],
    target: &[TriRef],
    config: &DeviationConfig,
) -> DeviationReport {
    let tolerance_mm = sanitized_tolerance(config.tolerance_mm);
    if source.is_empty() || target.is_empty() {
        return DeviationReport::empty(
            tolerance_mm,
            source.is_empty() && target.is_empty(),
            "cpu-lbvh",
        );
    }

    let source_samples = sample_mesh_surfaces(source, config);
    let target_samples = sample_mesh_surfaces(target, config);
    if source_samples.is_empty() || target_samples.is_empty() {
        return DeviationReport::empty(tolerance_mm, false, "cpu-lbvh");
    }

    let (source_tree, target_tree) = std::thread::scope(|scope| {
        let s_handle = scope.spawn(|| LbvhTree::build(source));
        let t_handle = scope.spawn(|| LbvhTree::build(target));
        (
            s_handle.join().expect("source lbvh worker panicked"),
            t_handle.join().expect("target lbvh worker panicked"),
        )
    });

    let (src_signed, tgt_signed) = std::thread::scope(|scope| {
        let f_handle =
            scope.spawn(|| query_signed_distances_cpu(&target_tree, &source_samples, false));
        let r_handle =
            scope.spawn(|| query_signed_distances_cpu(&source_tree, &target_samples, true));
        (
            f_handle.join().expect("source->target query panicked"),
            r_handle.join().expect("target->source query panicked"),
        )
    });

    build_deviation_report(
        &source_samples,
        &src_signed,
        &target_samples,
        &tgt_signed,
        config,
        tolerance_mm,
        "cpu-lbvh",
    )
}

#[cfg(feature = "wgpu-compute")]
pub(crate) fn analyze_mesh_deviation_gpu(
    context: &crate::wgpu_runner::GpuComputeContext,
    source: &[TriRef],
    target: &[TriRef],
    config: &DeviationConfig,
) -> Result<DeviationReport, GpuComputeError> {
    let tolerance_mm = sanitized_tolerance(config.tolerance_mm);
    if source.is_empty() || target.is_empty() {
        return Ok(DeviationReport::empty(
            tolerance_mm,
            source.is_empty() && target.is_empty(),
            "wgpu",
        ));
    }

    let source_samples = sample_mesh_surfaces(source, config);
    let target_samples = sample_mesh_surfaces(target, config);
    if source_samples.is_empty() || target_samples.is_empty() {
        return Ok(DeviationReport::empty(tolerance_mm, false, "wgpu"));
    }

    let (source_tree, target_tree) = std::thread::scope(|scope| {
        let s_handle = scope.spawn(|| LbvhTree::build(source));
        let t_handle = scope.spawn(|| LbvhTree::build(target));
        (
            s_handle.join().expect("source lbvh worker panicked"),
            t_handle.join().expect("target lbvh worker panicked"),
        )
    });

    let mut combined_tris = Vec::with_capacity(source.len() + target.len());
    combined_tris.extend_from_slice(source);
    combined_tris.extend_from_slice(target);
    let roi = crate::roi::RoiAnchor::from_triangles(&combined_tris);
    let max_ulp = roi.max_f32_ulp_mm(&crate::lbvh::Aabb3 {
        min: roi.to_local_f64(
            source_tree
                .scene_bounds()
                .zip(target_tree.scene_bounds())
                .map_or([0.0; 3], |(a, b)| {
                    std::array::from_fn(|k| a.min[k].min(b.min[k]))
                }),
        ),
        max: roi.to_local_f64(
            source_tree
                .scene_bounds()
                .zip(target_tree.scene_bounds())
                .map_or([0.0; 3], |(a, b)| {
                    std::array::from_fn(|k| a.max[k].max(b.max[k]))
                }),
        ),
    });
    if !max_ulp.is_finite() || max_ulp > 1.0e-3 {
        return Err(GpuComputeError::DfmGeometryRange);
    }

    let src_pts: Vec<[f64; 3]> = source_samples.iter().map(|s| s.position_mm).collect();
    let tgt_pts: Vec<[f64; 3]> = target_samples.iter().map(|s| s.position_mm).collect();

    let src_hits = context.closest_point_distances(&target_tree, &src_pts, roi)?;
    let tgt_hits = context.closest_point_distances(&source_tree, &tgt_pts, roi)?;

    let src_signed: Vec<f64> = src_hits.into_iter().map(|(d, _)| d).collect();
    let tgt_signed: Vec<f64> = tgt_hits.into_iter().map(|(d, _)| -d).collect();

    Ok(build_deviation_report(
        &source_samples,
        &src_signed,
        &target_samples,
        &tgt_signed,
        config,
        tolerance_mm,
        "wgpu",
    ))
}

fn query_signed_distances_cpu(
    tree: &LbvhTree,
    samples: &[SurfaceSample],
    negate_sign: bool,
) -> Vec<f64> {
    let workers = parallel_worker_count(samples.len());
    let sign_mul = if negate_sign { -1.0 } else { 1.0 };
    if workers <= 1 {
        return samples
            .iter()
            .map(|s| {
                tree.closest_point(s.position_mm)
                    .map_or(f64::INFINITY, |hit| hit.signed_distance_mm * sign_mul)
            })
            .collect();
    }

    let chunk_size = samples.len().div_ceil(workers);
    let mut out = vec![0.0_f64; samples.len()];
    std::thread::scope(|scope| {
        for (sample_chunk, out_chunk) in samples.chunks(chunk_size).zip(out.chunks_mut(chunk_size))
        {
            scope.spawn(move || {
                for (sample, dst) in sample_chunk.iter().zip(out_chunk.iter_mut()) {
                    *dst = tree
                        .closest_point(sample.position_mm)
                        .map_or(f64::INFINITY, |hit| hit.signed_distance_mm * sign_mul);
                }
            });
        }
    });
    out
}

fn build_deviation_report(
    source_samples: &[SurfaceSample],
    src_signed: &[f64],
    target_samples: &[SurfaceSample],
    tgt_signed: &[f64],
    config: &DeviationConfig,
    tolerance_mm: f64,
    backend: &str,
) -> DeviationReport {
    let source_to_target_max_mm = src_signed
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .map(f64::abs)
        .fold(0.0_f64, f64::max);
    let target_to_source_max_mm = tgt_signed
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .map(f64::abs)
        .fold(0.0_f64, f64::max);
    let hausdorff_mm = source_to_target_max_mm.max(target_to_source_max_mm);

    let mut max_positive_mm = 0.0_f64;
    let mut max_negative_mm = 0.0_f64;
    let mut sq_sum = 0.0_f64;
    let mut abs_sum = 0.0_f64;
    let mut in_tol_count = 0usize;
    let mut abs_vals = Vec::with_capacity(src_signed.len() + tgt_signed.len());

    for &d in src_signed.iter().chain(tgt_signed.iter()) {
        if !d.is_finite() {
            continue;
        }
        if d > max_positive_mm {
            max_positive_mm = d;
        }
        if d < max_negative_mm {
            max_negative_mm = d;
        }
        let abs_d = d.abs();
        sq_sum += abs_d * abs_d;
        abs_sum += abs_d;
        if abs_d <= tolerance_mm {
            in_tol_count += 1;
        }
        abs_vals.push(abs_d);
    }

    let n = abs_vals.len();
    let (rms_mm, mean_abs_mm, p95_mm, p99_mm, in_tolerance_ratio) = if n == 0 {
        (f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::INFINITY, 0.0)
    } else {
        abs_vals.sort_unstable_by(f64::total_cmp);
        (
            (sq_sum / n as f64).sqrt(),
            abs_sum / n as f64,
            percentile_sorted(&abs_vals, 0.95),
            percentile_sorted(&abs_vals, 0.99),
            in_tol_count as f64 / n as f64,
        )
    };

    let source_face_metrics = aggregate_face_metrics(
        source_samples,
        src_signed,
        tolerance_mm,
        config.max_hotspot_faces,
    );
    let target_face_metrics = aggregate_face_metrics(
        target_samples,
        tgt_signed,
        tolerance_mm,
        config.max_hotspot_faces,
    );

    let sample_cloud = if config.include_sample_cloud {
        let mut cloud = Vec::with_capacity(source_samples.len() + target_samples.len());
        for (sample, &d) in source_samples.iter().zip(src_signed.iter()) {
            cloud.push(DeviationSamplePoint {
                position_mm: sample.position_mm,
                signed_distance_mm: d,
                face_slot_id: sample.face_slot_id,
                from_source: true,
            });
        }
        for (sample, &d) in target_samples.iter().zip(tgt_signed.iter()) {
            cloud.push(DeviationSamplePoint {
                position_mm: sample.position_mm,
                signed_distance_mm: d,
                face_slot_id: sample.face_slot_id,
                from_source: false,
            });
        }
        cloud
    } else {
        Vec::new()
    };

    DeviationReport {
        hausdorff_mm,
        source_to_target_max_mm,
        target_to_source_max_mm,
        max_positive_mm,
        max_negative_mm,
        rms_mm,
        mean_abs_mm,
        p95_mm,
        p99_mm,
        in_tolerance_ratio,
        tolerance_mm,
        source_sample_count: source_samples.len(),
        target_sample_count: target_samples.len(),
        source_face_metrics,
        target_face_metrics,
        sample_cloud,
        backend: backend.to_owned(),
    }
}

fn aggregate_face_metrics(
    samples: &[SurfaceSample],
    signed: &[f64],
    tolerance_mm: f64,
    max_faces: usize,
) -> Vec<FaceDeviationMetrics> {
    #[derive(Default)]
    struct Acc {
        count: usize,
        max_abs: f64,
        max_pos: f64,
        max_neg: f64,
        sq_sum: f64,
        abs_sum: f64,
        out_tol: usize,
    }

    let mut by_face: BTreeMap<u32, Acc> = BTreeMap::new();
    for (sample, &d) in samples.iter().zip(signed.iter()) {
        if !d.is_finite() {
            continue;
        }
        let acc = by_face.entry(sample.face_slot_id).or_default();
        acc.count += 1;
        let abs_d = d.abs();
        acc.max_abs = acc.max_abs.max(abs_d);
        acc.max_pos = acc.max_pos.max(d);
        acc.max_neg = acc.max_neg.min(d);
        acc.sq_sum += abs_d * abs_d;
        acc.abs_sum += abs_d;
        if abs_d > tolerance_mm {
            acc.out_tol += 1;
        }
    }

    let mut metrics: Vec<FaceDeviationMetrics> = by_face
        .into_iter()
        .map(|(face_slot_id, acc)| {
            let n = acc.count.max(1) as f64;
            FaceDeviationMetrics {
                face_slot_id,
                sample_count: acc.count,
                max_abs_mm: acc.max_abs,
                max_positive_mm: acc.max_pos,
                max_negative_mm: acc.max_neg,
                rms_mm: (acc.sq_sum / n).sqrt(),
                mean_abs_mm: acc.abs_sum / n,
                out_of_tolerance_ratio: acc.out_tol as f64 / n,
            }
        })
        .collect();

    metrics.sort_by(|a, b| {
        b.max_abs_mm
            .total_cmp(&a.max_abs_mm)
            .then_with(|| a.face_slot_id.cmp(&b.face_slot_id))
    });
    if max_faces > 0 && metrics.len() > max_faces {
        metrics.truncate(max_faces);
    }
    metrics
}

fn sample_mesh_surfaces(triangles: &[TriRef], config: &DeviationConfig) -> Vec<SurfaceSample> {
    let mut by_face: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (idx, tri) in triangles.iter().enumerate() {
        if !tri_is_finite(tri) {
            continue;
        }
        by_face.entry(tri.face_slot_id).or_default().push(idx);
    }
    if by_face.is_empty() {
        return Vec::new();
    }

    let max_total = config.max_samples_per_direction.max(1);
    let face_count = by_face.len();
    let per_face_budget = config
        .samples_per_face
        .max(4)
        .min((max_total / face_count).max(1));

    let mut samples = Vec::with_capacity((per_face_budget * face_count).min(max_total));

    for (face_slot_id, tri_indices) in by_face {
        let mut face_pts = Vec::new();
        let mut seen_verts: BTreeSet<[i64; 3]> = BTreeSet::new();

        // 1. Unique vertices capture exact polyhedral corners for Hausdorff accuracy.
        let mut unique_verts = Vec::new();
        for &ti in &tri_indices {
            let tri = &triangles[ti];
            for p in [tri.a, tri.b, tri.c] {
                let q = [
                    (p[0] * 1.0e6).round() as i64,
                    (p[1] * 1.0e6).round() as i64,
                    (p[2] * 1.0e6).round() as i64,
                ];
                if seen_verts.insert(q) {
                    unique_verts.push(p);
                }
            }
        }
        let vert_cap = (per_face_budget * 2) / 3;
        append_strided(&unique_verts, vert_cap.max(1), &mut face_pts);

        // 2. Triangle centroids.
        let mut centroids = Vec::with_capacity(tri_indices.len());
        let mut tri_areas = Vec::with_capacity(tri_indices.len());
        let mut total_area = 0.0_f64;
        for &ti in &tri_indices {
            let tri = &triangles[ti];
            let c = [
                (tri.a[0] + tri.b[0] + tri.c[0]) / 3.0,
                (tri.a[1] + tri.b[1] + tri.c[1]) / 3.0,
                (tri.a[2] + tri.b[2] + tri.c[2]) / 3.0,
            ];
            let area = 0.5 * {
                let n = cross(sub(tri.b, tri.a), sub(tri.c, tri.a));
                dot(n, n).sqrt()
            };
            centroids.push(c);
            let safe_area = if area.is_finite() && area > 0.0 {
                area
            } else {
                0.0
            };
            tri_areas.push(safe_area);
            total_area += safe_area;
        }
        let rem_for_centroids = per_face_budget.saturating_sub(face_pts.len());
        if rem_for_centroids > 0 {
            append_strided(&centroids, rem_for_centroids, &mut face_pts);
        }

        // 3. Deterministic area-weighted Halton(2, 3) interior samples if budget remains.
        if face_pts.len() < per_face_budget && total_area > 1.0e-12 {
            let extra = per_face_budget - face_pts.len();
            let mut prefix = Vec::with_capacity(tri_areas.len());
            let mut accum = 0.0_f64;
            for area in tri_areas {
                accum += area / total_area;
                prefix.push(accum);
            }
            for k in 0..extra {
                let target_u = halton(k + 1, 2);
                let tri_pos = prefix
                    .partition_point(|&cdf| cdf < target_u)
                    .min(tri_indices.len() - 1);
                let tri = &triangles[tri_indices[tri_pos]];
                let r1 = halton(k + 1, 3).sqrt();
                let r2 = halton(k + 1, 5);
                let w0 = 1.0 - r1;
                let w1 = r1 * (1.0 - r2);
                let w2 = r1 * r2;
                let p = [
                    w0 * tri.a[0] + w1 * tri.b[0] + w2 * tri.c[0],
                    w0 * tri.a[1] + w1 * tri.b[1] + w2 * tri.c[1],
                    w0 * tri.a[2] + w1 * tri.b[2] + w2 * tri.c[2],
                ];
                face_pts.push(p);
            }
        }

        for position_mm in face_pts {
            samples.push(SurfaceSample {
                position_mm,
                face_slot_id,
            });
        }
    }

    if samples.len() > max_total {
        let mut capped = Vec::with_capacity(max_total);
        for i in 0..max_total {
            let idx = (i * samples.len()) / max_total;
            capped.push(samples[idx]);
        }
        return capped;
    }
    samples
}

fn append_strided(src: &[[f64; 3]], max_count: usize, dst: &mut Vec<[f64; 3]>) {
    if src.is_empty() || max_count == 0 {
        return;
    }
    if src.len() <= max_count {
        dst.extend_from_slice(src);
        return;
    }
    for i in 0..max_count {
        let idx = (i * src.len()) / max_count;
        dst.push(src[idx]);
    }
}

fn halton(mut index: usize, base: usize) -> f64 {
    let mut f = 1.0_f64;
    let mut r = 0.0_f64;
    let b = base as f64;
    while index > 0 {
        f /= b;
        r += f * (index % base) as f64;
        index /= base;
    }
    r
}

fn tri_is_finite(tri: &TriRef) -> bool {
    tri.a
        .into_iter()
        .chain(tri.b)
        .chain(tri.c)
        .all(f64::is_finite)
}

fn sanitized_tolerance(tol: f64) -> f64 {
    if tol.is_finite() && tol > 0.0 {
        tol
    } else {
        0.05
    }
}

fn percentile_sorted(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}
