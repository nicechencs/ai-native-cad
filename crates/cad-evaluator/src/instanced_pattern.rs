//! Zero-copy instanced pattern & datum array engine.
//!
//! Represents regular linear grids, polar rings, and composed patterns
//! symbolically in `O(dims)` memory so millions of instances can be evaluated,
//! collision-screened, queried at arbitrary indices, or streamed to
//! [`EvaluatedScene`] and [`TlasScene`] without materializing fused B-Reps.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::thread;

use cad_gpu_compute::{BlasPrototype, TlasInstance, TlasScene, TriRef};
use cad_ir::CoordFrame3D;
use cad_kernel_occt::{BBox3, CheckReport, SolidShape};
use cad_math::{Mat4, add3, cross3, dot3, norm3, normalize3, scale3, sub3};
use serde::{Deserialize, Serialize};

use crate::scene_graph::{
    EvaluatedInstance, EvaluatedPrototype, EvaluatedScene, PrototypeHash, fingerprint,
};

/// Upper bound on copies fused into a single B-Rep boolean union.
pub const MAX_FUSED_PATTERN_COPIES: usize = 256;

/// Upper bound on total logical copies in an instanced pattern or datum array.
pub const MAX_INSTANCED_PATTERN_COPIES: u64 = 10_000_000;

const SEPARATION_EPS: f64 = 1e-6;
const PARALLEL_THRESHOLD: usize = 2048;

/// Single axis specification for an N-dimensional [`PatternTransformRule::LinearGrid`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinearAxisStep {
    pub direction: [f64; 3],
    pub count: u32,
    pub spacing_mm: f64,
}

/// Symbolic rigid-transform generator for an instanced pattern or datum array.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PatternTransformRule {
    LinearGrid {
        axes: Vec<LinearAxisStep>,
    },
    PolarRing {
        axis_origin_mm: [f64; 3],
        axis_direction: [f64; 3],
        count: u32,
        step_angle_deg: f64,
        start_angle_deg: f64,
        radial_offset_mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        radial_dir: Option<[f64; 3]>,
    },
    /// Explicit sequence of rigid affine 4x4 row-major transforms (used when
    /// composing rigid `Transform` steps onto a pattern or datum array).
    RigidTransforms {
        matrices: Vec<[[f64; 4]; 4]>,
    },
    /// Outer-to-inner composition of pattern rules.
    Composed(Vec<PatternTransformRule>),
}

impl PatternTransformRule {
    /// Total number of logical instances, returning `None` on `u64` overflow.
    pub fn total_instances(&self) -> Option<u64> {
        match self {
            Self::LinearGrid { axes } => axes
                .iter()
                .try_fold(1u64, |acc, axis| acc.checked_mul(u64::from(axis.count))),
            Self::PolarRing { count, .. } => Some(u64::from(*count)),
            Self::RigidTransforms { matrices } => Some(matrices.len() as u64),
            Self::Composed(rules) => rules
                .iter()
                .try_fold(1u64, |acc, rule| acc.checked_mul(rule.total_instances()?)),
        }
    }

    /// Compose `outer` around `inner`, flattening nested `Composed` rules and
    /// coalescing adjacent `LinearGrid` steps into a single `LinearGrid`.
    pub fn compose(outer: Self, inner: Self) -> Self {
        let mut flat = Vec::new();
        push_flattened(outer, &mut flat);
        push_flattened(inner, &mut flat);

        let mut coalesced: Vec<PatternTransformRule> = Vec::with_capacity(flat.len());
        for rule in flat {
            match (coalesced.last_mut(), rule) {
                (
                    Some(Self::LinearGrid { axes: prev_axes }),
                    Self::LinearGrid { axes: next_axes },
                ) => {
                    prev_axes.extend(next_axes);
                }
                (_, other) => coalesced.push(other),
            }
        }

        match coalesced.len() {
            0 => Self::Composed(Vec::new()),
            1 => coalesced.pop().expect("single rule"),
            _ => Self::Composed(coalesced),
        }
    }

    /// Compute the local-to-world affine transform for `index` in `O(dims)` time.
    pub fn mat4_at(&self, index: u64) -> Mat4 {
        match self {
            Self::LinearGrid { axes } => {
                let mut rem = index;
                let mut offset = [0.0_f64; 3];
                for axis in axes.iter().rev() {
                    let count = u64::from(axis.count);
                    if count == 0 {
                        return Mat4::identity();
                    }
                    let coord = rem % count;
                    rem /= count;
                    if coord != 0 {
                        let dir = normalize_or_zero(axis.direction);
                        let dist = (coord as f64) * axis.spacing_mm;
                        offset[0] += dir[0] * dist;
                        offset[1] += dir[1] * dist;
                        offset[2] += dir[2] * dist;
                    }
                }
                Mat4::from_translation(offset)
            }
            Self::PolarRing {
                axis_origin_mm,
                axis_direction,
                count,
                step_angle_deg,
                start_angle_deg,
                radial_offset_mm,
                radial_dir,
            } => {
                if *count == 0 {
                    return Mat4::identity();
                }
                let Ok(axis) = normalize3(*axis_direction) else {
                    return Mat4::identity();
                };
                let angle_deg = start_angle_deg + step_angle_deg * (index as f64);
                let rot = Mat4::from_axis_angle_about(*axis_origin_mm, axis, angle_deg.to_radians())
                    .unwrap_or_else(|_| Mat4::identity());
                match radial_offset_mm {
                    Some(r) if *r != 0.0 => {
                        let r_dir = polar_radial_dir_with_hint(axis, *radial_dir);
                        rot.mul_mat(Mat4::from_translation(scale3(r_dir, *r)))
                    }
                    _ => rot,
                }
            }
            Self::RigidTransforms { matrices } => matrices
                .get(index as usize)
                .map(|rows| Mat4::from_rows(*rows))
                .unwrap_or_else(Mat4::identity),
            Self::Composed(rules) => {
                let mut rem = index;
                let mut mat = Mat4::identity();
                for rule in rules.iter().rev() {
                    let Some(cnt) = rule.total_instances() else {
                        return Mat4::identity();
                    };
                    if cnt == 0 {
                        return Mat4::identity();
                    }
                    let sub_idx = rem % cnt;
                    rem /= cnt;
                    mat = rule.mat4_at(sub_idx).mul_mat(mat);
                }
                mat
            }
        }
    }

    /// Compute `(origin_mm, rotation_deg_xyz, matrix)` for `index` in `O(dims)` time.
    ///
    /// `rotation_deg_xyz` follows the evaluator's `[rx, ry, rz]` (`Rz * Ry * Rx`)
    /// Euler degree convention so `Mat4::from_pose(origin_mm, rotation_deg_xyz)`
    /// reconstructs `matrix`.
    pub fn pose_at(&self, index: u64) -> ([f64; 3], [f64; 3], Mat4) {
        let mat = self.mat4_at(index);
        let origin = mat.translation().map(clean_zero);
        let rot = mat.linear_mat3().to_euler_zyx_deg().map(clean_zero);
        (origin, rot, mat)
    }

    /// Conservative `O(1)` (in instance count) pairwise disjointness test.
    ///
    /// Returns `true` only when no two distinct instances can overlap.
    pub fn is_guaranteed_disjoint(&self, local_bbox: BBox3) -> bool {
        if !local_bbox.is_valid() {
            return false;
        }
        match self {
            Self::LinearGrid { axes } => is_linear_grid_disjoint(axes, local_bbox),
            Self::PolarRing {
                axis_origin_mm,
                axis_direction,
                count,
                step_angle_deg,
                start_angle_deg,
                radial_offset_mm,
                radial_dir,
            } => is_polar_ring_disjoint(
                local_bbox,
                *axis_origin_mm,
                *axis_direction,
                *count,
                *step_angle_deg,
                *start_angle_deg,
                *radial_offset_mm,
                *radial_dir,
            ),
            Self::RigidTransforms { matrices } => {
                if matrices.len() <= 1 {
                    return true;
                }
                if matrices.len() > 64 {
                    return false;
                }
                let boxes: Vec<BBox3> = matrices
                    .iter()
                    .map(|rows| transform_bbox_mat4(local_bbox, Mat4::from_rows(*rows)))
                    .collect();
                for i in 0..boxes.len() {
                    for j in (i + 1)..boxes.len() {
                        if boxes_overlap(boxes[i], boxes[j], SEPARATION_EPS) {
                            return false;
                        }
                    }
                }
                true
            }
            Self::Composed(rules) => {
                let mut cur_bbox = local_bbox;
                for rule in rules.iter().rev() {
                    if !rule.is_guaranteed_disjoint(cur_bbox) {
                        return false;
                    }
                    cur_bbox = rule.world_bbox(cur_bbox);
                    if !cur_bbox.is_valid() {
                        return false;
                    }
                }
                true
            }
        }
    }

    /// Conservative `O(dims)` world bounding box enclosing all instances of `local_bbox`.
    pub fn world_bbox(&self, local_bbox: BBox3) -> BBox3 {
        if !local_bbox.is_valid() {
            return local_bbox;
        }
        match self {
            Self::LinearGrid { axes } => {
                if axes.iter().any(|a| a.count == 0) {
                    return BBox3::empty();
                }
                let mut bbox = local_bbox;
                for axis in axes {
                    if axis.count <= 1 {
                        continue;
                    }
                    let dir = normalize_or_zero(axis.direction);
                    let max_shift = f64::from(axis.count - 1) * axis.spacing_mm;
                    for i in 0..3 {
                        let delta = dir[i] * max_shift;
                        if delta >= 0.0 {
                            bbox.max[i] += delta;
                        } else {
                            bbox.min[i] += delta;
                        }
                    }
                }
                bbox
            }
            Self::PolarRing {
                axis_origin_mm,
                axis_direction,
                count,
                radial_offset_mm,
                radial_dir,
                ..
            } => {
                if *count == 0 {
                    return BBox3::empty();
                }
                if *count <= 64 {
                    let mut out = BBox3::empty();
                    for i in 0..u64::from(*count) {
                        out = out.union(transform_bbox_mat4(local_bbox, self.mat4_at(i)));
                    }
                    return out;
                }
                let Ok(axis) = normalize3(*axis_direction) else {
                    return local_bbox;
                };
                let shifted = match radial_offset_mm {
                    Some(r) if *r != 0.0 => {
                        let shift = scale3(polar_radial_dir_with_hint(axis, *radial_dir), *r);
                        BBox3 {
                            min: add3(local_bbox.min, shift),
                            max: add3(local_bbox.max, shift),
                        }
                    }
                    _ => local_bbox,
                };
                let (u, v) = plane_basis(axis);
                let mut z_min = f64::INFINITY;
                let mut z_max = f64::NEG_INFINITY;
                let mut r_max_sq = 0.0_f64;
                for corner in bbox_corners(shifted) {
                    let rel = sub3(corner, *axis_origin_mm);
                    let z = dot3(rel, axis);
                    z_min = z_min.min(z);
                    z_max = z_max.max(z);
                    let pu = dot3(rel, u);
                    let pv = dot3(rel, v);
                    r_max_sq = r_max_sq.max(pu * pu + pv * pv);
                }
                let r_max = r_max_sq.sqrt();
                let mut min = [0.0_f64; 3];
                let mut max = [0.0_f64; 3];
                for i in 0..3 {
                    let a = axis[i];
                    let radial_extent = r_max * (1.0 - a * a).max(0.0).sqrt();
                    let z0 = z_min * a;
                    let z1 = z_max * a;
                    min[i] = axis_origin_mm[i] + z0.min(z1) - radial_extent;
                    max[i] = axis_origin_mm[i] + z0.max(z1) + radial_extent;
                }
                BBox3 { min, max }
            }
            Self::RigidTransforms { matrices } => {
                let mut out = BBox3::empty();
                for rows in matrices {
                    out = out.union(transform_bbox_mat4(local_bbox, Mat4::from_rows(*rows)));
                }
                out
            }
            Self::Composed(rules) => {
                let mut cur = local_bbox;
                for rule in rules.iter().rev() {
                    cur = rule.world_bbox(cur);
                    if !cur.is_valid() {
                        return cur;
                    }
                }
                cur
            }
        }
    }

    /// Materialize affine transforms for `range` in parallel across CPU cores.
    pub fn materialize_transforms_parallel(&self, range: Range<u64>) -> Vec<Mat4> {
        materialize_parallel_with(range, Mat4::identity(), |idx| self.mat4_at(idx))
    }

    /// Materialize transformed points for `range` in parallel across CPU cores.
    pub fn materialize_points_parallel(&self, seed: [f64; 3], range: Range<u64>) -> Vec<[f64; 3]> {
        materialize_parallel_with(range, [0.0; 3], |idx| {
            self.mat4_at(idx).transform_point(seed)
        })
    }

    /// Materialize transformed frames for `range` in parallel across CPU cores.
    pub fn materialize_frames_parallel(
        &self,
        seed: CoordFrame3D,
        range: Range<u64>,
    ) -> Vec<CoordFrame3D> {
        materialize_parallel_with(range, CoordFrame3D::world(), |idx| {
            transform_frame(seed, self.mat4_at(idx))
        })
    }

    fn validate(&self) -> Result<(), String> {
        match self {
            Self::LinearGrid { axes } => {
                for (idx, axis) in axes.iter().enumerate() {
                    if !axis.direction.iter().all(|v| v.is_finite()) {
                        return Err(format!("linear axis {idx} direction must be finite"));
                    }
                    if !axis.spacing_mm.is_finite() {
                        return Err(format!("linear axis {idx} spacing_mm must be finite"));
                    }
                    if axis.count > 1 && norm3(axis.direction) <= 1e-12 {
                        return Err(format!(
                            "linear axis {idx} direction must be non-zero when count > 1"
                        ));
                    }
                }
                Ok(())
            }
            Self::PolarRing {
                axis_origin_mm,
                axis_direction,
                step_angle_deg,
                start_angle_deg,
                radial_offset_mm,
                ..
            } => {
                if !axis_origin_mm.iter().all(|v| v.is_finite()) {
                    return Err("polar axis_origin_mm must be finite".into());
                }
                if normalize3(*axis_direction).is_err() {
                    return Err("polar axis_direction must be finite and non-zero".into());
                }
                if !step_angle_deg.is_finite() || !start_angle_deg.is_finite() {
                    return Err("polar angles must be finite".into());
                }
                if let Some(r) = radial_offset_mm
                    && !r.is_finite()
                {
                    return Err("polar radial_offset_mm must be finite".into());
                }
                Ok(())
            }
            Self::RigidTransforms { matrices } => {
                if matrices.is_empty() {
                    return Err("rigid transform list cannot be empty".into());
                }
                for (idx, rows) in matrices.iter().enumerate() {
                    if !rows.iter().flatten().all(|v| v.is_finite()) {
                        return Err(format!("rigid transform {idx} contains non-finite values"));
                    }
                    if !Mat4::from_rows(*rows).is_rigid(1e-4) {
                        return Err(format!("rigid transform {idx} is not a rigid motion"));
                    }
                }
                Ok(())
            }
            Self::Composed(rules) => {
                for rule in rules {
                    rule.validate()?;
                }
                Ok(())
            }
        }
    }
}

/// Seed datum geometry replicated by [`EvaluatedDatumArray`].
#[derive(Debug, Clone)]
pub enum DatumArraySeed {
    Point([f64; 3]),
    Frame(CoordFrame3D),
}

/// Zero-copy symbolic array of datum points or coordinate frames.
#[derive(Debug, Clone)]
pub struct EvaluatedDatumArray {
    pub seed: DatumArraySeed,
    pub rule: PatternTransformRule,
    pub total_count: u64,
}

impl EvaluatedDatumArray {
    /// Construct a datum point array without materializing all `total_count` points.
    pub fn from_point(seed: [f64; 3], rule: PatternTransformRule) -> Result<Self, String> {
        if !seed.iter().all(|v| v.is_finite()) {
            return Err("datum array seed point must be finite".into());
        }
        let total_count = validate_rule_count(&rule)?;
        Ok(Self {
            seed: DatumArraySeed::Point(seed),
            rule,
            total_count,
        })
    }

    /// Construct a datum coordinate frame array without materializing all `total_count` frames.
    pub fn from_frame(seed: CoordFrame3D, rule: PatternTransformRule) -> Result<Self, String> {
        if !frame_is_finite(&seed) {
            return Err("datum array seed frame must be finite".into());
        }
        let total_count = validate_rule_count(&rule)?;
        Ok(Self {
            seed: DatumArraySeed::Frame(seed),
            rule,
            total_count,
        })
    }

    /// Wrap this array with an additional outer [`PatternTransformRule`].
    pub fn chain(&self, outer_rule: PatternTransformRule) -> Result<Self, String> {
        outer_rule.validate()?;
        let composed = PatternTransformRule::compose(outer_rule, self.rule.clone());
        let total_count = validate_rule_count(&composed)?;
        Ok(Self {
            seed: self.seed.clone(),
            rule: composed,
            total_count,
        })
    }

    /// Query the `index`-th datum point in `O(dims)` time.
    pub fn point_at(&self, index: u64) -> Option<[f64; 3]> {
        if index >= self.total_count {
            return None;
        }
        let origin = match &self.seed {
            DatumArraySeed::Point(p) => *p,
            DatumArraySeed::Frame(f) => f.origin,
        };
        Some(self.rule.mat4_at(index).transform_point(origin))
    }

    /// Query the `index`-th datum frame in `O(dims)` time.
    pub fn frame_at(&self, index: u64) -> Option<CoordFrame3D> {
        if index >= self.total_count {
            return None;
        }
        match &self.seed {
            DatumArraySeed::Frame(f) => Some(transform_frame(*f, self.rule.mat4_at(index))),
            DatumArraySeed::Point(_) => None,
        }
    }

    /// Materialize a contiguous slice `[range.start, range.end)` of points in parallel.
    pub fn materialize_points_parallel(&self, range: Range<u64>) -> Result<Vec<[f64; 3]>, String> {
        validate_range(&range, self.total_count)?;
        let origin = match &self.seed {
            DatumArraySeed::Point(p) => *p,
            DatumArraySeed::Frame(f) => f.origin,
        };
        Ok(self.rule.materialize_points_parallel(origin, range))
    }

    /// Materialize a contiguous slice `[range.start, range.end)` of frames in parallel.
    pub fn materialize_frames_parallel(
        &self,
        range: Range<u64>,
    ) -> Result<Vec<CoordFrame3D>, String> {
        validate_range(&range, self.total_count)?;
        let DatumArraySeed::Frame(seed) = &self.seed else {
            return Err("cannot materialize frames from a Point datum array".into());
        };
        Ok(self.rule.materialize_frames_parallel(*seed, range))
    }
}

/// Zero-copy symbolic instanced solid pattern backed by a single prototype B-Rep.
#[derive(Debug, Clone)]
pub struct EvaluatedInstancedPattern {
    pub part_name: String,
    pub prototype: Arc<SolidShape>,
    pub prototype_check: CheckReport,
    pub prototype_hash: PrototypeHash,
    pub rule: PatternTransformRule,
    pub total_instances: u64,
    pub is_disjoint: bool,
    pub total_volume_mm3: Option<f64>,
    pub total_bbox_mm: BBox3,
}

impl EvaluatedInstancedPattern {
    /// Construct an instanced pattern in `O(dims)` time and `O(1)` prototype memory.
    pub fn new(
        part_name: impl Into<String>,
        prototype: Arc<SolidShape>,
        prototype_check: CheckReport,
        rule: PatternTransformRule,
    ) -> Result<Self, String> {
        let part_name = part_name.into();
        let total_instances = validate_rule_count(&rule)?;
        let prototype_hash = fingerprint(&prototype, &part_name);
        let local_bbox = prototype_check.bbox_mm;
        let is_disjoint = rule.is_guaranteed_disjoint(local_bbox);
        let total_volume_mm3 = if is_disjoint {
            Some(prototype_check.volume_mm3 * (total_instances as f64))
        } else {
            None
        };
        let total_bbox_mm = rule.world_bbox(local_bbox);
        Ok(Self {
            part_name,
            prototype,
            prototype_check,
            prototype_hash,
            rule,
            total_instances,
            is_disjoint,
            total_volume_mm3,
            total_bbox_mm,
        })
    }

    /// Compose an outer pattern rule around this instanced pattern in `O(dims)` time.
    pub fn chain(&self, outer_rule: PatternTransformRule) -> Result<Self, String> {
        outer_rule.validate()?;
        let composed = PatternTransformRule::compose(outer_rule, self.rule.clone());
        let total_instances = validate_rule_count(&composed)?;
        let local_bbox = self.prototype_check.bbox_mm;
        let is_disjoint = composed.is_guaranteed_disjoint(local_bbox);
        let total_volume_mm3 = if is_disjoint {
            Some(self.prototype_check.volume_mm3 * (total_instances as f64))
        } else {
            None
        };
        let total_bbox_mm = composed.world_bbox(local_bbox);
        Ok(Self {
            part_name: self.part_name.clone(),
            prototype: Arc::clone(&self.prototype),
            prototype_check: self.prototype_check.clone(),
            prototype_hash: self.prototype_hash,
            rule: composed,
            total_instances,
            is_disjoint,
            total_volume_mm3,
            total_bbox_mm,
        })
    }

    /// Expand instances into an [`EvaluatedScene`] sharing a single [`EvaluatedPrototype`],
    /// guarded by `max_instances`.
    pub fn expand_into_evaluated_scene(
        &self,
        max_instances: usize,
    ) -> Result<EvaluatedScene, String> {
        let count = usize::try_from(self.total_instances)
            .map_err(|_| "pattern instance count exceeds usize::MAX".to_owned())?;
        if count > max_instances {
            return Err(format!(
                "pattern has {count} instances, exceeding max_instances ({max_instances})"
            ));
        }

        let mut prototypes = BTreeMap::new();
        prototypes.insert(
            self.prototype_hash,
            Arc::new(EvaluatedPrototype {
                hash: self.prototype_hash,
                part_name: self.part_name.clone(),
                solid: Arc::clone(&self.prototype),
                check: self.prototype_check.clone(),
                local_bbox_mm: self.prototype_check.bbox_mm,
            }),
        );

        let local_bbox = self.prototype_check.bbox_mm;
        let instances = expand_scene_instances_parallel(
            count,
            &self.part_name,
            self.prototype_hash,
            local_bbox,
            &self.rule,
        );

        Ok(EvaluatedScene {
            part_name: self.part_name.clone(),
            is_assembly: count > 1,
            prototypes,
            instances,
            total_bbox_mm: self.total_bbox_mm,
            diagnostics: Vec::new(),
        })
    }

    /// Build a two-level [`TlasScene`] with 1 [`BlasPrototype`] and `N` [`TlasInstance`]s,
    /// guarded by `max_instances`.
    pub fn to_tlas_scene(&self, max_instances: usize) -> Result<TlasScene, String> {
        let count = usize::try_from(self.total_instances)
            .map_err(|_| "pattern instance count exceeds usize::MAX".to_owned())?;
        if count > max_instances {
            return Err(format!(
                "pattern has {count} instances, exceeding max_instances ({max_instances})"
            ));
        }
        if u32::try_from(count).is_err() {
            return Err(format!(
                "TLAS instance count {count} exceeds u32::MAX"
            ));
        }

        let triangles = extract_solid_triangles(&self.prototype)?;
        let blas = Arc::new(BlasPrototype::build(self.prototype_hash.0, &triangles));
        let local_bounds = *blas.local_bounds();

        let instances = build_tlas_instances_parallel(
            count,
            self.prototype_hash.0,
            local_bounds,
            &self.rule,
        )?;

        let mut prototypes = BTreeMap::new();
        prototypes.insert(self.prototype_hash.0, blas);
        Ok(TlasScene::build(prototypes, instances))
    }
}

fn push_flattened(rule: PatternTransformRule, out: &mut Vec<PatternTransformRule>) {
    match rule {
        PatternTransformRule::Composed(inner) => {
            for r in inner {
                push_flattened(r, out);
            }
        }
        other => out.push(other),
    }
}

fn validate_rule_count(rule: &PatternTransformRule) -> Result<u64, String> {
    rule.validate()?;
    let total = rule
        .total_instances()
        .ok_or_else(|| "pattern instance count overflow".to_owned())?;
    if total == 0 {
        return Err("pattern must contain at least 1 instance".into());
    }
    if total > MAX_INSTANCED_PATTERN_COPIES {
        return Err(format!(
            "pattern instance count {total} exceeds MAX_INSTANCED_PATTERN_COPIES ({MAX_INSTANCED_PATTERN_COPIES})"
        ));
    }
    Ok(total)
}

fn validate_range(range: &Range<u64>, total_count: u64) -> Result<(), String> {
    if range.end > total_count {
        return Err(format!(
            "materialization range end {} exceeds total_count {total_count}",
            range.end
        ));
    }
    Ok(())
}

fn clean_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn normalize_or_zero(v: [f64; 3]) -> [f64; 3] {
    normalize3(v).unwrap_or([0.0, 0.0, 0.0])
}

fn frame_is_finite(frame: &CoordFrame3D) -> bool {
    frame.origin.iter().all(|v| v.is_finite())
        && frame.x_axis.iter().all(|v| v.is_finite())
        && frame.y_axis.iter().all(|v| v.is_finite())
        && frame.z_axis.iter().all(|v| v.is_finite())
}

fn transform_frame(seed: CoordFrame3D, mat: Mat4) -> CoordFrame3D {
    CoordFrame3D {
        origin: mat.transform_point(seed.origin),
        x_axis: mat.transform_dir(seed.x_axis),
        y_axis: mat.transform_dir(seed.y_axis),
        z_axis: mat.transform_dir(seed.z_axis),
    }
}

fn transform_bbox_mat4(bbox: BBox3, mat: Mat4) -> BBox3 {
    if !bbox.is_valid() {
        return bbox;
    }
    let mut out = BBox3::empty();
    for corner in bbox_corners(bbox) {
        out.expand_point(mat.transform_point(corner));
    }
    out
}

fn boxes_overlap(a: BBox3, b: BBox3, eps: f64) -> bool {
    if !a.is_valid() || !b.is_valid() {
        return false;
    }
    (0..3).all(|axis| a.max[axis] + eps > b.min[axis] && b.max[axis] + eps > a.min[axis])
}

fn bbox_corners(bbox: BBox3) -> [[f64; 3]; 8] {
    let [xmin, ymin, zmin] = bbox.min;
    let [xmax, ymax, zmax] = bbox.max;
    [
        [xmin, ymin, zmin],
        [xmax, ymin, zmin],
        [xmin, ymax, zmin],
        [xmax, ymax, zmin],
        [xmin, ymin, zmax],
        [xmax, ymin, zmax],
        [xmin, ymax, zmax],
        [xmax, ymax, zmax],
    ]
}

fn bbox_projected_extent(bbox: BBox3, unit_dir: [f64; 3]) -> f64 {
    let size = bbox.size();
    unit_dir[0].abs() * size[0] + unit_dir[1].abs() * size[1] + unit_dir[2].abs() * size[2]
}

fn polar_radial_dir_with_hint(axis: [f64; 3], hint: Option<[f64; 3]>) -> [f64; 3] {
    if let Some(cand) = hint {
        let proj = sub3(cand, scale3(axis, dot3(cand, axis)));
        if dot3(proj, proj).sqrt() > 1e-6
            && let Ok(unit) = normalize3(proj)
        {
            return unit;
        }
    }
    polar_radial_dir(axis)
}

fn polar_radial_dir(axis: [f64; 3]) -> [f64; 3] {
    let cand = [1.0, 0.0, 0.0];
    let proj = sub3(cand, scale3(axis, dot3(cand, axis)));
    if dot3(proj, proj).sqrt() > 1e-6
        && let Ok(unit) = normalize3(proj)
    {
        return unit;
    }
    plane_basis(axis).0
}

fn plane_basis(axis: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let helper = if axis[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let u = normalize3(cross3(helper, axis)).unwrap_or([1.0, 0.0, 0.0]);
    let v = cross3(axis, u);
    (u, v)
}

fn is_linear_grid_disjoint(axes: &[LinearAxisStep], local_bbox: BBox3) -> bool {
    if axes.iter().any(|a| a.count == 0) {
        return true;
    }

    let mut active: Vec<([f64; 3], f64)> = Vec::new();
    for axis in axes {
        if axis.count <= 1 {
            continue;
        }
        if !axis.spacing_mm.is_finite() {
            return false;
        }
        let Ok(dir) = normalize3(axis.direction) else {
            return false;
        };
        active.push((dir, axis.spacing_mm));
    }

    if active.is_empty() {
        return true;
    }

    if active.len() <= 3 && linear_hyperplane_separation(&active, local_bbox) {
        return true;
    }

    // Conservative fallback for >3 axes or linearly dependent axes:
    // iteratively accumulate bounding boxes and check projection onto each axis.
    let mut accum_bbox = local_bbox;
    for axis in axes {
        if axis.count <= 1 {
            continue;
        }
        let Ok(dir) = normalize3(axis.direction) else {
            return false;
        };
        let extent = bbox_projected_extent(accum_bbox, dir);
        if axis.spacing_mm.abs() <= extent + SEPARATION_EPS {
            return false;
        }
        let max_shift = f64::from(axis.count - 1) * axis.spacing_mm;
        for i in 0..3 {
            let delta = dir[i] * max_shift;
            if delta >= 0.0 {
                accum_bbox.max[i] += delta;
            } else {
                accum_bbox.min[i] += delta;
            }
        }
    }
    true
}

fn linear_hyperplane_separation(active: &[([f64; 3], f64)], local_bbox: BBox3) -> bool {
    let perms: &[&[usize]] = match active.len() {
        1 => &[&[0]],
        2 => &[&[0, 1], &[1, 0]],
        3 => &[
            &[0, 1, 2],
            &[0, 2, 1],
            &[1, 0, 2],
            &[1, 2, 0],
            &[2, 0, 1],
            &[2, 1, 0],
        ],
        _ => return false,
    };

    'perm: for perm in perms {
        for pos in 0..perm.len() {
            let (dir, spacing) = active[perm[pos]];
            let remaining = &perm[pos + 1..];
            let normal = match remaining.len() {
                0 => dir,
                1 => {
                    let r = active[remaining[0]].0;
                    let rej = sub3(dir, scale3(r, dot3(dir, r)));
                    let Ok(unit) = normalize3(rej) else {
                        continue 'perm;
                    };
                    unit
                }
                2 => {
                    let r1 = active[remaining[0]].0;
                    let r2 = active[remaining[1]].0;
                    let Ok(unit) = normalize3(cross3(r1, r2)) else {
                        continue 'perm;
                    };
                    unit
                }
                _ => continue 'perm,
            };
            let projected_step = (spacing * dot3(normal, dir)).abs();
            let extent = bbox_projected_extent(local_bbox, normal);
            if projected_step <= extent + SEPARATION_EPS {
                continue 'perm;
            }
        }
        return true;
    }
    false
}

fn is_polar_ring_disjoint(
    local_bbox: BBox3,
    axis_origin_mm: [f64; 3],
    axis_direction: [f64; 3],
    count: u32,
    step_angle_deg: f64,
    start_angle_deg: f64,
    radial_offset_mm: Option<f64>,
    radial_dir: Option<[f64; 3]>,
) -> bool {
    if count <= 1 {
        return true;
    }
    if !axis_origin_mm.iter().all(|v| v.is_finite())
        || !step_angle_deg.is_finite()
        || !start_angle_deg.is_finite()
    {
        return false;
    }
    let Ok(axis) = normalize3(axis_direction) else {
        return false;
    };
    let step_abs = step_angle_deg.abs();
    if step_abs <= 1e-9 || step_abs * f64::from(count) > 360.0 + 1e-4 {
        return false;
    }

    let shifted = match radial_offset_mm {
        Some(r) => {
            if !r.is_finite() {
                return false;
            }
            if r == 0.0 {
                local_bbox
            } else {
                let shift = scale3(polar_radial_dir_with_hint(axis, radial_dir), r);
                BBox3 {
                    min: add3(local_bbox.min, shift),
                    max: add3(local_bbox.max, shift),
                }
            }
        }
        None => local_bbox,
    };

    let (u, v) = plane_basis(axis);
    let corners = bbox_corners(shifted);
    let mut pts_2d = [[0.0_f64; 2]; 8];
    for (idx, corner) in corners.iter().enumerate() {
        let rel = sub3(*corner, axis_origin_mm);
        pts_2d[idx] = [dot3(rel, u), dot3(rel, v)];
    }

    let mut max_extent_sq = 0.0_f64;
    for i in 0..8 {
        for j in (i + 1)..8 {
            let dx = pts_2d[i][0] - pts_2d[j][0];
            let dy = pts_2d[i][1] - pts_2d[j][1];
            max_extent_sq = max_extent_sq.max(dx * dx + dy * dy);
        }
    }
    let max_local_extent_xy = max_extent_sq.sqrt();
    let r_min = origin_to_convex_hull_distance_2d(&pts_2d);
    let chord = 2.0 * r_min * (0.5 * step_abs.to_radians()).sin();
    chord > max_local_extent_xy + SEPARATION_EPS
}

fn origin_to_convex_hull_distance_2d(points: &[[f64; 2]]) -> f64 {
    let mut pts: Vec<[f64; 2]> = points.to_vec();
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
    pts.dedup_by(|a, b| {
        let dx = a[0] - b[0];
        let dy = a[1] - b[1];
        dx * dx + dy * dy < 1e-18
    });

    if pts.is_empty() {
        return 0.0;
    }
    if pts.len() == 1 {
        return pts[0][0].hypot(pts[0][1]);
    }

    let mut lower = Vec::with_capacity(pts.len());
    for &p in &pts {
        while lower.len() >= 2 && cross2(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0
        {
            lower.pop();
        }
        lower.push(p);
    }

    let mut upper = Vec::with_capacity(pts.len());
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross2(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0
        {
            upper.pop();
        }
        upper.push(p);
    }

    lower.pop();
    upper.pop();
    lower.extend(upper);
    let hull = lower;

    if hull.len() == 1 {
        return hull[0][0].hypot(hull[0][1]);
    }
    if hull.len() == 2 {
        return origin_to_segment_distance_2d(hull[0], hull[1]);
    }

    // Check if origin [0, 0] lies inside or on the CCW convex hull.
    let mut inside = true;
    let mut min_dist = f64::INFINITY;
    for i in 0..hull.len() {
        let a = hull[i];
        let b = hull[(i + 1) % hull.len()];
        let edge_len = (b[0] - a[0]).hypot(b[1] - a[1]);
        if cross2(a, b, [0.0, 0.0]) < -1e-12 * edge_len {
            inside = false;
        }
        min_dist = min_dist.min(origin_to_segment_distance_2d(a, b));
    }
    if inside { 0.0 } else { min_dist }
}

fn cross2(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

fn origin_to_segment_distance_2d(a: [f64; 2], b: [f64; 2]) -> f64 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let len_sq = abx * abx + aby * aby;
    if len_sq <= 1e-24 {
        return a[0].hypot(a[1]);
    }
    let t = (-(a[0] * abx + a[1] * aby) / len_sq).clamp(0.0, 1.0);
    let px = a[0] + t * abx;
    let py = a[1] + t * aby;
    px.hypot(py)
}

fn worker_count(len: usize) -> usize {
    if len < PARALLEL_THRESHOLD {
        1
    } else {
        thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .min(len)
    }
}

fn materialize_parallel_with<T, F>(range: Range<u64>, default_val: T, f: F) -> Vec<T>
where
    T: Clone + Send + Sync,
    F: Fn(u64) -> T + Sync,
{
    if range.is_empty() {
        return Vec::new();
    }
    let len = usize::try_from(range.end - range.start)
        .expect("materialized slice length must fit in usize");
    let workers = worker_count(len);
    if workers <= 1 {
        let mut out = Vec::with_capacity(len);
        for idx in range {
            out.push(f(idx));
        }
        return out;
    }

    let mut out = vec![default_val; len];
    let chunk_size = len.div_ceil(workers);
    let start = range.start;
    let f_ref = &f;
    thread::scope(|scope| {
        for (chunk_idx, chunk) in out.chunks_mut(chunk_size).enumerate() {
            let base = start + (chunk_idx * chunk_size) as u64;
            scope.spawn(move || {
                for (offset, slot) in chunk.iter_mut().enumerate() {
                    *slot = f_ref(base + offset as u64);
                }
            });
        }
    });
    out
}

fn expand_scene_instances_parallel(
    count: usize,
    part_name: &str,
    prototype_hash: PrototypeHash,
    local_bbox: BBox3,
    rule: &PatternTransformRule,
) -> Vec<EvaluatedInstance> {
    if count == 0 {
        return Vec::new();
    }
    let build_one = |idx: usize| -> EvaluatedInstance {
        let (origin_mm, rotation_deg, mat) = rule.pose_at(idx as u64);
        EvaluatedInstance {
            instance_id: format!("{part_name}#{idx}"),
            component_id: None,
            part_name: part_name.to_owned(),
            prototype_hash,
            origin_mm,
            rotation_deg,
            world_bbox_mm: transform_bbox_mat4(local_bbox, mat),
        }
    };

    let workers = worker_count(count);
    if workers <= 1 {
        return (0..count).map(build_one).collect();
    }

    let chunk_size = count.div_ceil(workers);
    let chunks: Vec<Vec<EvaluatedInstance>> = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        let mut start = 0;
        while start < count {
            let end = (start + chunk_size).min(count);
            handles.push(scope.spawn(move || {
                let mut local = Vec::with_capacity(end - start);
                for idx in start..end {
                    local.push(build_one(idx));
                }
                local
            }));
            start = end;
        }
        handles
            .into_iter()
            .map(|h| h.join().expect("scene instance worker panicked"))
            .collect()
    });

    let mut instances = Vec::with_capacity(count);
    for chunk in chunks {
        instances.extend(chunk);
    }
    instances
}

fn build_tlas_instances_parallel(
    count: usize,
    prototype_hash: u64,
    local_bounds: cad_gpu_compute::Aabb3,
    rule: &PatternTransformRule,
) -> Result<Vec<TlasInstance>, String> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let build_one = |idx: usize| -> Result<TlasInstance, String> {
        let mat = rule.mat4_at(idx as u64);
        TlasInstance::from_matrix(idx as u32, prototype_hash, mat.m, &local_bounds).ok_or_else(
            || {
                format!(
                    "instance {idx} produced non-invertible transform or invalid TLAS bounds"
                )
            },
        )
    };

    let workers = worker_count(count);
    if workers <= 1 {
        let mut out = Vec::with_capacity(count);
        for idx in 0..count {
            out.push(build_one(idx)?);
        }
        return Ok(out);
    }

    let chunk_size = count.div_ceil(workers);
    let results: Vec<Result<Vec<TlasInstance>, String>> = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        let mut start = 0;
        while start < count {
            let end = (start + chunk_size).min(count);
            handles.push(scope.spawn(move || {
                let mut local = Vec::with_capacity(end - start);
                for idx in start..end {
                    local.push(build_one(idx)?);
                }
                Ok(local)
            }));
            start = end;
        }
        handles
            .into_iter()
            .map(|h| h.join().expect("TLAS instance worker panicked"))
            .collect()
    });

    let mut out = Vec::with_capacity(count);
    for chunk in results {
        out.extend(chunk?);
    }
    Ok(out)
}

fn extract_solid_triangles(solid: &SolidShape) -> Result<Vec<TriRef>, String> {
    let mut triangles = Vec::new();
    for (slot, face) in solid.faces.iter().enumerate() {
        if face.indices.len() % 3 != 0 || face.vertices.len() % 3 != 0 {
            return Err(format!(
                "face `{}` has malformed vertex/index buffers",
                face.face_id
            ));
        }
        let face_slot_id = u32::try_from(slot)
            .map_err(|_| "prototype face count exceeds u32::MAX".to_owned())?;
        let point = |index: u32| -> Result<[f64; 3], String> {
            let offset = (index as usize)
                .checked_mul(3)
                .ok_or_else(|| "triangle vertex index overflow".to_owned())?;
            let slice = face
                .vertices
                .get(offset..offset + 3)
                .ok_or_else(|| format!("triangle vertex index {index} out of bounds"))?;
            let pt = [slice[0], slice[1], slice[2]];
            if !pt.iter().all(|v| v.is_finite()) {
                return Err("prototype vertex coordinate is non-finite".into());
            }
            Ok(pt)
        };
        for tri in face.indices.chunks_exact(3) {
            triangles.push(TriRef {
                instance_id: 0,
                face_slot_id,
                a: point(tri[0])?,
                b: point(tri[1])?,
                c: point(tri[2])?,
            });
        }
    }
    Ok(triangles)
}
