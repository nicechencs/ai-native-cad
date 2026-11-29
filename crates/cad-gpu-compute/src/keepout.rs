//! Exact full-triangle Keep-Out zone intersection and multi-body containment checks.
//!
//! Addresses the R13 sparse-sampling counterexample: instead of probing vertices,
//! edge midpoints, or centroids, every LBVH broad-phase candidate triangle is
//! tested analytically against the full triangle area (13-axis SAT for boxes,
//! exact point-to-triangle distance for spheres, exact axial slab clipping plus
//! 2D polygon-to-origin distance for finite cylinders), followed by an exact
//! opposing-ray signed-crossing containment test for zones buried wholly inside
//! a closed solid.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use cad_math::distance::closest_point_on_triangle_3d;

use serde::{Deserialize, Serialize};

use crate::interference::{
    InterferencePair, InterferenceReport, check_assembly_interference, finalize_interference_pairs,
    point_in_triangle_2d,
};
use crate::lbvh::{Aabb3, LbvhTree, TriRef, cross, dot, parallel_worker_count, sub};
use crate::roi::RoiAnchor;

const OPEN_INTERIOR_REL_EPS: f64 = 1.0e-12;

/// Analytic geometry of a Keep-Out clearance volume in world millimeters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeepOutShape {
    Box {
        min_mm: [f64; 3],
        max_mm: [f64; 3],
    },
    Sphere {
        center_mm: [f64; 3],
        radius_mm: f64,
    },
    Cylinder {
        origin_mm: [f64; 3],
        axis: [f64; 3],
        radius_mm: f64,
        height_mm: f64,
    },
}

/// Named clearance volume that must not be penetrated by part geometry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeepOutZone {
    pub zone_id: String,
    pub shape: KeepOutShape,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl KeepOutZone {
    /// Creates an axis-aligned box keep-out zone from min/max corners in millimeters.
    #[must_use]
    pub fn box_mm(zone_id: impl Into<String>, min_mm: [f64; 3], max_mm: [f64; 3]) -> Self {
        let min = std::array::from_fn(|axis| min_mm[axis].min(max_mm[axis]));
        let max = std::array::from_fn(|axis| min_mm[axis].max(max_mm[axis]));
        Self {
            zone_id: zone_id.into(),
            shape: KeepOutShape::Box {
                min_mm: min,
                max_mm: max,
            },
            description: None,
        }
    }

    /// Creates a spherical keep-out zone from center and radius in millimeters.
    #[must_use]
    pub fn sphere_mm(zone_id: impl Into<String>, center_mm: [f64; 3], radius_mm: f64) -> Self {
        Self {
            zone_id: zone_id.into(),
            shape: KeepOutShape::Sphere {
                center_mm,
                radius_mm,
            },
            description: None,
        }
    }

    /// Creates a finite cylindrical keep-out zone starting at `origin_mm` and
    /// extending by `height_mm` along `axis`.
    #[must_use]
    pub fn cylinder_mm(
        zone_id: impl Into<String>,
        origin_mm: [f64; 3],
        axis: [f64; 3],
        radius_mm: f64,
        height_mm: f64,
    ) -> Self {
        Self {
            zone_id: zone_id.into(),
            shape: KeepOutShape::Cylinder {
                origin_mm,
                axis,
                radius_mm,
                height_mm,
            },
            description: None,
        }
    }

    /// Attaches an optional human-readable description.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Computes a tight world-space bounding box for the keep-out volume.
    /// Returns `None` if the zone has invalid or non-positive dimensions.
    #[must_use]
    pub fn aabb(&self) -> Option<Aabb3> {
        match self.shape {
            KeepOutShape::Box { min_mm, max_mm } => {
                if !min_mm.into_iter().chain(max_mm).all(f64::is_finite) {
                    return None;
                }
                let min = std::array::from_fn(|axis| min_mm[axis].min(max_mm[axis]));
                let max = std::array::from_fn(|axis| min_mm[axis].max(max_mm[axis]));
                if (0..3).any(|axis| max[axis] <= min[axis]) {
                    return None;
                }
                Some(Aabb3 { min, max })
            }
            KeepOutShape::Sphere {
                center_mm,
                radius_mm,
            } => {
                if !center_mm.into_iter().all(f64::is_finite)
                    || !radius_mm.is_finite()
                    || radius_mm <= 0.0
                {
                    return None;
                }
                Some(Aabb3 {
                    min: center_mm.map(|v| v - radius_mm),
                    max: center_mm.map(|v| v + radius_mm),
                })
            }
            KeepOutShape::Cylinder {
                origin_mm,
                axis,
                radius_mm,
                height_mm,
            } => {
                if !origin_mm.into_iter().chain(axis).all(f64::is_finite)
                    || !radius_mm.is_finite()
                    || !height_mm.is_finite()
                    || radius_mm <= 0.0
                    || height_mm <= 0.0
                {
                    return None;
                }
                let u = normalize(axis)?;
                let end = [
                    origin_mm[0] + u[0] * height_mm,
                    origin_mm[1] + u[1] * height_mm,
                    origin_mm[2] + u[2] * height_mm,
                ];
                // Exact cylinder AABB radial extent along each cardinal axis: r * sqrt(1 - u_i^2).
                let radial: [f64; 3] =
                    std::array::from_fn(|i| radius_mm * (1.0 - u[i] * u[i]).max(0.0).sqrt());
                Some(Aabb3 {
                    min: std::array::from_fn(|i| origin_mm[i].min(end[i]) - radial[i]),
                    max: std::array::from_fn(|i| origin_mm[i].max(end[i]) + radial[i]),
                })
            }
        }
    }

    /// Returns a strictly interior reference point of the keep-out volume.
    #[must_use]
    pub fn interior_point(&self) -> Option<[f64; 3]> {
        match self.shape {
            KeepOutShape::Box { min_mm, max_mm } => {
                let bounds = self.aabb()?;
                let _ = (min_mm, max_mm);
                Some(std::array::from_fn(|i| bounds.min[i].midpoint(bounds.max[i])))
            }
            KeepOutShape::Sphere {
                center_mm,
                radius_mm,
            } => {
                if !center_mm.into_iter().all(f64::is_finite)
                    || !radius_mm.is_finite()
                    || radius_mm <= 0.0
                {
                    return None;
                }
                Some(center_mm)
            }
            KeepOutShape::Cylinder {
                origin_mm,
                axis,
                radius_mm,
                height_mm,
            } => {
                if !origin_mm.into_iter().chain(axis).all(f64::is_finite)
                    || !radius_mm.is_finite()
                    || !height_mm.is_finite()
                    || radius_mm <= 0.0
                    || height_mm <= 0.0
                {
                    return None;
                }
                let u = normalize(axis)?;
                Some([
                    origin_mm[0] + u[0] * (0.5 * height_mm),
                    origin_mm[1] + u[1] * (0.5 * height_mm),
                    origin_mm[2] + u[2] * (0.5 * height_mm),
                ])
            }
        }
    }

    /// Rebases this keep-out zone into ROI-local `f64` coordinates.
    #[must_use]
    pub fn rebase(&self, anchor: &RoiAnchor) -> Self {
        let shape = match self.shape {
            KeepOutShape::Box { min_mm, max_mm } => KeepOutShape::Box {
                min_mm: anchor.to_local_f64(min_mm),
                max_mm: anchor.to_local_f64(max_mm),
            },
            KeepOutShape::Sphere {
                center_mm,
                radius_mm,
            } => KeepOutShape::Sphere {
                center_mm: anchor.to_local_f64(center_mm),
                radius_mm,
            },
            KeepOutShape::Cylinder {
                origin_mm,
                axis,
                radius_mm,
                height_mm,
            } => KeepOutShape::Cylinder {
                origin_mm: anchor.to_local_f64(origin_mm),
                axis,
                radius_mm,
                height_mm,
            },
        };
        Self {
            zone_id: self.zone_id.clone(),
            shape,
            description: self.description.clone(),
        }
    }
}

/// One detected Keep-Out zone intrusion witness.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeepOutViolation {
    pub zone_id: String,
    pub instance_id: u32,
    pub face_slot_id: Option<u32>,
    /// Positive penetration depth into the keep-out interior, in millimeters.
    pub penetration_mm: f64,
    /// World-space witness point inside the violated keep-out zone, in millimeters.
    pub witness_point_mm: [f64; 3],
    /// True when the keep-out zone lies wholly inside the closed solid with no
    /// surface triangle intersecting the zone boundary.
    pub enclosed: bool,
}

/// Result of checking a triangle set against all Keep-Out zones.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KeepOutReport {
    pub violations: Vec<KeepOutViolation>,
}

impl KeepOutReport {
    /// Returns true when no keep-out zone is violated.
    #[must_use]
    pub fn is_clear(&self) -> bool {
        self.violations.is_empty()
    }

    /// Number of violated `(zone_id, instance_id)` entries.
    #[must_use]
    pub fn violation_count(&self) -> usize {
        self.violations.len()
    }
}

/// Checks every triangle against every Keep-Out zone using LBVH broad-phase,
/// ROI-rebased `f64` local coordinates, exact full-triangle narrow-phase tests,
/// and closed-solid containment checks.
#[must_use]
pub fn check_keepout_zones(tris: &[TriRef], zones: &[KeepOutZone]) -> KeepOutReport {
    if tris.is_empty() || zones.is_empty() {
        return KeepOutReport::default();
    }

    let zone_aabbs: Vec<Aabb3> = zones.iter().filter_map(KeepOutZone::aabb).collect();
    let anchor = RoiAnchor::from_triangles_and_aabbs(tris, &zone_aabbs);
    let local_tris = anchor.rebase_triangles(tris);
    let tree = LbvhTree::build(&local_tris);

    let local_zones: Vec<(usize, KeepOutZone, Aabb3)> = zones
        .iter()
        .enumerate()
        .filter_map(|(idx, zone)| {
            let local_zone = zone.rebase(&anchor);
            let local_aabb = local_zone.aabb()?;
            Some((idx, local_zone, local_aabb))
        })
        .collect();

    let workers = parallel_worker_count(local_zones.len());
    let zone_candidates: Vec<Vec<usize>> = if workers <= 1 {
        local_zones
            .iter()
            .map(|(_, _, local_aabb)| tree.query_aabb(local_aabb))
            .collect()
    } else {
        let chunk_size = local_zones.len().div_ceil(workers);
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for chunk in local_zones.chunks(chunk_size) {
                let tree_ref = &tree;
                handles.push(scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(_, _, local_aabb)| tree_ref.query_aabb(local_aabb))
                        .collect::<Vec<_>>()
                }));
            }
            let mut all = Vec::with_capacity(local_zones.len());
            for handle in handles {
                all.extend(handle.join().expect("keepout broadphase worker panicked"));
            }
            all
        })
    };

    evaluate_keepout_candidates(
        &anchor,
        &local_tris,
        zones,
        &local_zones,
        &zone_candidates,
        Some(&tree),
    )
}

pub(crate) fn evaluate_keepout_candidates(
    anchor: &RoiAnchor,
    local_tris: &[TriRef],
    zones: &[KeepOutZone],
    local_zones: &[(usize, KeepOutZone, Aabb3)],
    zone_candidates: &[Vec<usize>],
    existing_tree: Option<&LbvhTree>,
) -> KeepOutReport {
    let instance_bounds = collect_instance_bounds(local_tris);
    let total_candidates: usize = zone_candidates.iter().map(Vec::len).sum();
    let zone_workers = if local_zones.len() > 1 && total_candidates >= 512 {
        parallel_worker_count(local_zones.len().max(total_candidates))
            .min(local_zones.len())
            .max(1)
    } else {
        1
    };

    let best_per_zone: Vec<BTreeMap<u32, (u32, usize, f64, [f64; 3])>> = if zone_workers <= 1 {
        local_zones
            .iter()
            .zip(zone_candidates.iter())
            .map(|((_, local_zone, _), candidates)| {
                narrow_phase_zone(local_tris, &local_zone.shape, candidates)
            })
            .collect()
    } else {
        let chunk_size = local_zones.len().div_ceil(zone_workers);
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(zone_workers);
            for (z_chunk, c_chunk) in local_zones
                .chunks(chunk_size)
                .zip(zone_candidates.chunks(chunk_size))
            {
                handles.push(scope.spawn(move || {
                    z_chunk
                        .iter()
                        .zip(c_chunk.iter())
                        .map(|((_, local_zone, _), candidates)| {
                            narrow_phase_zone(local_tris, &local_zone.shape, candidates)
                        })
                        .collect::<Vec<_>>()
                }));
            }
            let mut all = Vec::with_capacity(local_zones.len());
            for handle in handles {
                all.extend(handle.join().expect("keepout narrow-phase worker panicked"));
            }
            all
        })
    };

    let needs_containment = local_zones
        .iter()
        .zip(best_per_zone.iter())
        .any(|((_, local_zone, local_aabb), best_by_instance)| {
            local_zone.interior_point().is_some()
                && instance_bounds.iter().any(|(instance_id, inst_aabb)| {
                    !best_by_instance.contains_key(instance_id) && inst_aabb.intersects(local_aabb)
                })
        });

    let owned_tree = if needs_containment && existing_tree.is_none() {
        Some(LbvhTree::build(local_tris))
    } else {
        None
    };
    let tree_ref = existing_tree.or(owned_tree.as_ref());

    let mut violations = Vec::new();
    for ((orig_idx, local_zone, local_aabb), best_by_instance) in
        local_zones.iter().zip(best_per_zone.iter())
    {
        let zone = &zones[*orig_idx];
        for (instance_id, &(face_slot_id, _, penetration_mm, witness_local)) in best_by_instance {
            violations.push(KeepOutViolation {
                zone_id: zone.zone_id.clone(),
                instance_id: *instance_id,
                face_slot_id: Some(face_slot_id),
                penetration_mm,
                witness_point_mm: anchor.to_world_f64(witness_local),
                enclosed: false,
            });
        }

        // Containment pass: catch keep-out zones buried wholly inside a closed solid.
        if let (Some(local_interior), Some(tree)) = (local_zone.interior_point(), tree_ref) {
            for (&instance_id, &inst_aabb) in &instance_bounds {
                if best_by_instance.contains_key(&instance_id) {
                    continue;
                }
                if !inst_aabb.intersects(local_aabb) {
                    continue;
                }
                if point_inside_instance_solid(tree, local_tris, instance_id, local_interior) {
                    let radius_est = zone_inscribed_radius(&local_zone.shape);
                    violations.push(KeepOutViolation {
                        zone_id: zone.zone_id.clone(),
                        instance_id,
                        face_slot_id: None,
                        penetration_mm: radius_est,
                        witness_point_mm: anchor.to_world_f64(local_interior),
                        enclosed: true,
                    });
                }
            }
        }
    }

    violations.sort_by(|left, right| {
        left.zone_id
            .cmp(&right.zone_id)
            .then_with(|| left.instance_id.cmp(&right.instance_id))
            .then_with(|| left.face_slot_id.cmp(&right.face_slot_id))
    });

    KeepOutReport { violations }
}

fn collect_instance_bounds(local_tris: &[TriRef]) -> BTreeMap<u32, Aabb3> {
    let mut instance_bounds: BTreeMap<u32, Aabb3> = BTreeMap::new();
    for tri in local_tris {
        let b = tri.aabb();
        instance_bounds
            .entry(tri.instance_id)
            .and_modify(|acc| *acc = acc.union(b))
            .or_insert(b);
    }
    instance_bounds
}

fn narrow_phase_zone(
    local_tris: &[TriRef],
    shape: &KeepOutShape,
    candidates: &[usize],
) -> BTreeMap<u32, (u32, usize, f64, [f64; 3])> {
    let workers = parallel_worker_count(candidates.len());
    if workers <= 1 {
        let mut best = BTreeMap::new();
        for &tri_idx in candidates {
            let tri = &local_tris[tri_idx];
            if let Some((penetration_mm, witness_local)) = triangle_keepout_penetration(tri, shape) {
                merge_keepout_best(
                    &mut best,
                    tri.instance_id,
                    tri.face_slot_id,
                    tri_idx,
                    penetration_mm,
                    witness_local,
                );
            }
        }
        return best;
    }

    let chunk_size = candidates.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in candidates.chunks(chunk_size) {
            handles.push(scope.spawn(move || {
                let mut local_best = BTreeMap::new();
                for &tri_idx in chunk {
                    let tri = &local_tris[tri_idx];
                    if let Some((penetration_mm, witness_local)) =
                        triangle_keepout_penetration(tri, shape)
                    {
                        merge_keepout_best(
                            &mut local_best,
                            tri.instance_id,
                            tri.face_slot_id,
                            tri_idx,
                            penetration_mm,
                            witness_local,
                        );
                    }
                }
                local_best
            }));
        }
        let mut merged = BTreeMap::new();
        for handle in handles {
            let local_best = handle.join().expect("keepout chunk worker panicked");
            for (instance_id, (face_slot_id, tri_idx, penetration_mm, witness_local)) in
                local_best
            {
                merge_keepout_best(
                    &mut merged,
                    instance_id,
                    face_slot_id,
                    tri_idx,
                    penetration_mm,
                    witness_local,
                );
            }
        }
        merged
    })
}

fn merge_keepout_best(
    best: &mut BTreeMap<u32, (u32, usize, f64, [f64; 3])>,
    instance_id: u32,
    face_slot_id: u32,
    tri_idx: usize,
    penetration_mm: f64,
    witness_local: [f64; 3],
) {
    best.entry(instance_id)
        .and_modify(|current| {
            let better = penetration_mm > current.2
                || (penetration_mm == current.2
                    && (face_slot_id < current.0
                        || (face_slot_id == current.0 && tri_idx < current.1)));
            if better {
                *current = (face_slot_id, tri_idx, penetration_mm, witness_local);
            }
        })
        .or_insert((face_slot_id, tri_idx, penetration_mm, witness_local));
}

/// Runs LBVH broad-phase + exact Möller–Trumbore triangle-triangle narrow-phase
/// interference AND closed-solid containment checks between distinct instances,
/// in ROI-rebased `f64` local coordinates.
#[must_use]
pub fn detect_mesh_interference_pairs(tris: &[TriRef], min_clearance_mm: f64) -> InterferenceReport {
    if tris.is_empty() {
        return InterferenceReport::default();
    }

    let anchor = RoiAnchor::from_triangles(tris);
    let local_tris = anchor.rebase_triangles(tris);
    let report = check_assembly_interference(&local_tris, min_clearance_mm);
    append_containment_interference(&local_tris, report)
}

pub(crate) fn append_containment_interference(
    local_tris: &[TriRef],
    mut report: InterferenceReport,
) -> InterferenceReport {
    let instance_bounds = collect_instance_bounds(local_tris);

    if instance_bounds.len() < 2 {
        return report;
    }

    let already_penetrating: BTreeSet<(u32, u32)> = report
        .pairs
        .iter()
        .filter(|pair| pair.penetrating)
        .map(|pair| {
            if pair.instance_a <= pair.instance_b {
                (pair.instance_a, pair.instance_b)
            } else {
                (pair.instance_b, pair.instance_a)
            }
        })
        .collect();

    let ids: Vec<u32> = instance_bounds.keys().copied().collect();
    let mut candidate_inst_pairs = Vec::new();
    for i in 0..ids.len() {
        for j in (i + 1)..ids.len() {
            let inst_a = ids[i];
            let inst_b = ids[j];
            if already_penetrating.contains(&(inst_a, inst_b)) {
                continue;
            }
            if instance_bounds[&inst_a].intersects(&instance_bounds[&inst_b]) {
                candidate_inst_pairs.push((inst_a, inst_b));
            }
        }
    }
    if candidate_inst_pairs.is_empty() {
        return report;
    }

    let tree = LbvhTree::build(local_tris);
    let workers = if local_tris.len() >= 512 && candidate_inst_pairs.len() > 1 {
        parallel_worker_count(candidate_inst_pairs.len().max(local_tris.len()))
            .min(candidate_inst_pairs.len())
            .max(1)
    } else {
        1
    };

    let instance_probes = collect_component_probes(local_tris);
    let contained_face = |source: u32, target: u32| {
        instance_probes[&source]
            .iter()
            .find(|probe| {
                probe.bounds.intersects(&instance_bounds[&target])
                    && point_inside_instance_solid(&tree, local_tris, target, probe.centroid)
            })
            .map(|probe| probe.face_slot_id)
    };
    let containment_pair = |&(inst_a, inst_b): &(u32, u32)| {
        let (face_a, face_b) = if let Some(face_a) = contained_face(inst_a, inst_b) {
            (face_a, instance_probes[&inst_b][0].face_slot_id)
        } else {
            (
                instance_probes[&inst_a][0].face_slot_id,
                contained_face(inst_b, inst_a)?,
            )
        };
        Some(InterferencePair {
            instance_a: inst_a,
            instance_b: inst_b,
            face_a,
            face_b,
            min_distance_mm: 0.0,
            penetrating: true,
        })
    };
    let extra_pairs: Vec<InterferencePair> = if workers <= 1 {
        candidate_inst_pairs
            .iter()
            .filter_map(containment_pair)
            .collect()
    } else {
        let chunk_size = candidate_inst_pairs.len().div_ceil(workers);
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for chunk in candidate_inst_pairs.chunks(chunk_size) {
                handles.push(scope.spawn(move || {
                    chunk
                        .iter()
                        .filter_map(containment_pair)
                        .collect::<Vec<_>>()
                }));
            }
            let mut all = Vec::new();
            for handle in handles {
                all.extend(handle.join().expect("containment worker panicked"));
            }
            all
        })
    };

    if !extra_pairs.is_empty() {
        report.pairs.extend(extra_pairs);
        finalize_interference_pairs(&mut report.pairs);
    }

    report
}

struct ComponentProbe {
    centroid: [f64; 3],
    face_slot_id: u32,
    bounds: Aabb3,
}

fn collect_component_probes(tris: &[TriRef]) -> HashMap<u32, Vec<ComponentProbe>> {
    let vertex_keys = |tri: &TriRef| {
        [tri.a, tri.b, tri.c].map(|vertex| {
            // Signed zeros represent the same vertex.
            (
                tri.instance_id,
                vertex.map(|coord| if coord == 0.0 { 0 } else { coord.to_bits() }),
            )
        })
    };
    let mut incident_triangles = HashMap::<_, Vec<usize>>::new();
    for (index, tri) in tris.iter().enumerate() {
        for key in vertex_keys(tri) {
            incident_triangles.entry(key).or_default().push(index);
        }
    }

    let mut probes = HashMap::<u32, Vec<ComponentProbe>>::new();
    let mut visited = vec![false; tris.len()];
    let mut pending = Vec::new();
    for (seed, tri) in tris.iter().enumerate() {
        if visited[seed] {
            continue;
        }
        let mut bounds = tri.aabb();
        visited[seed] = true;
        pending.push(seed);
        while let Some(index) = pending.pop() {
            let member = &tris[index];
            bounds = bounds.union(member.aabb());
            for key in vertex_keys(member) {
                // Process each vertex's incident triangles only once, even at high valence.
                if let Some(neighbors) = incident_triangles.remove(&key) {
                    for neighbor in neighbors {
                        if !visited[neighbor] {
                            visited[neighbor] = true;
                            pending.push(neighbor);
                        }
                    }
                }
            }
        }
        // A triangle centroid samples the shell surface even for concave shells.
        probes
            .entry(tri.instance_id)
            .or_default()
            .push(ComponentProbe {
                centroid: std::array::from_fn(|i| (tri.a[i] + tri.b[i] + tri.c[i]) / 3.0),
                face_slot_id: tri.face_slot_id,
                bounds,
            });
    }
    probes
}

/// Tests whether `point` lies strictly inside the closed outward-wound solid
/// belonging to `instance_id` using 3 opposing perturbed ray pairs and signed
/// exit-minus-entry crossing counts (immune to open sheets and shared-edge grazes).
pub(crate) fn point_inside_instance_solid(
    tree: &LbvhTree,
    tris: &[TriRef],
    instance_id: u32,
    point: [f64; 3],
) -> bool {
    const DIRECTIONS: [[f64; 3]; 3] = [
        [1.0, 0.137_219, 0.293_711],
        [0.271_828, 1.0, 0.191_337],
        [0.183_417, 0.317_621, 1.0],
    ];

    let mut votes = 0usize;
    for dir in DIRECTIONS {
        let neg = [-dir[0], -dir[1], -dir[2]];
        let pos_exits = signed_ray_crossings(tree, tris, instance_id, point, dir);
        let neg_exits = signed_ray_crossings(tree, tris, instance_id, point, neg);
        if pos_exits > 0 && neg_exits > 0 {
            votes += 1;
        }
    }
    votes >= 2
}

fn signed_ray_crossings(
    tree: &LbvhTree,
    tris: &[TriRef],
    instance_id: u32,
    origin: [f64; 3],
    direction: [f64; 3],
) -> i32 {
    let hits = tree.cast_ray_all_hits(origin, direction);
    let mut net = 0i32;
    let mut last_dist = -1.0_f64;
    let mut last_sign = 0i32;

    for hit in hits {
        if hit.instance_id != instance_id {
            continue;
        }
        let tri = &tris[hit.triangle_index];
        let normal = cross(sub(tri.b, tri.a), sub(tri.c, tri.a));
        let alignment = dot(normal, direction);
        if alignment == 0.0 {
            continue;
        }
        let sign = if alignment > 0.0 { 1 } else { -1 };
        // Deduplicate hits that land on a shared edge between two co-oriented triangles.
        if (hit.distance_mm - last_dist).abs() <= 1.0e-9 && sign == last_sign {
            continue;
        }
        net += sign;
        last_dist = hit.distance_mm;
        last_sign = sign;
    }
    net
}

fn triangle_keepout_penetration(tri: &TriRef, shape: &KeepOutShape) -> Option<(f64, [f64; 3])> {
    match *shape {
        KeepOutShape::Box { min_mm, max_mm } => triangle_box_penetration(tri, min_mm, max_mm),
        KeepOutShape::Sphere {
            center_mm,
            radius_mm,
        } => triangle_sphere_penetration(tri, center_mm, radius_mm),
        KeepOutShape::Cylinder {
            origin_mm,
            axis,
            radius_mm,
            height_mm,
        } => triangle_cylinder_penetration(tri, origin_mm, axis, radius_mm, height_mm),
    }
}

fn zone_inscribed_radius(shape: &KeepOutShape) -> f64 {
    match *shape {
        KeepOutShape::Box { min_mm, max_mm } => {
            let half: [f64; 3] = std::array::from_fn(|i| 0.5 * (max_mm[i] - min_mm[i]).abs());
            half[0].min(half[1]).min(half[2])
        }
        KeepOutShape::Sphere { radius_mm, .. } => radius_mm,
        KeepOutShape::Cylinder {
            radius_mm,
            height_mm,
            ..
        } => radius_mm.min(0.5 * height_mm),
    }
}

/// Exact open-interior triangle vs AABB intersection using the 13-axis
/// Akenine-Möller Separating Axis Theorem. Boundary-only touch returns `None`.
fn triangle_box_penetration(
    tri: &TriRef,
    box_min: [f64; 3],
    box_max: [f64; 3],
) -> Option<(f64, [f64; 3])> {
    let min: [f64; 3] = std::array::from_fn(|i| box_min[i].min(box_max[i]));
    let max: [f64; 3] = std::array::from_fn(|i| box_min[i].max(box_max[i]));
    let center: [f64; 3] = std::array::from_fn(|i| min[i].midpoint(max[i]));
    let half: [f64; 3] = std::array::from_fn(|i| 0.5 * (max[i] - min[i]));
    if half.into_iter().any(|h| h <= 0.0 || !h.is_finite()) {
        return None;
    }

    let v0 = sub(tri.a, center);
    let v1 = sub(tri.b, center);
    let v2 = sub(tri.c, center);
    let scale = half[0]
        .max(half[1])
        .max(half[2])
        .max(max_abs(v0))
        .max(max_abs(v1))
        .max(max_abs(v2))
        .max(1.0);
    let eps = OPEN_INTERIOR_REL_EPS * scale;

    // 3 box face axes: reject if the triangle lies on or outside any open slab boundary.
    // Note: a flat axis-aligned triangle has `t_min == t_max` strictly inside `(-half, +half)`.
    let mut min_axis_penetration = f64::INFINITY;
    for axis in 0..3 {
        let t_min = v0[axis].min(v1[axis]).min(v2[axis]);
        let t_max = v0[axis].max(v1[axis]).max(v2[axis]);
        if t_max <= -half[axis] + eps || t_min >= half[axis] - eps {
            return None;
        }
        let depth_from_lo = t_max - (-half[axis]);
        let depth_from_hi = half[axis] - t_min;
        min_axis_penetration = min_axis_penetration.min(depth_from_lo.min(depth_from_hi));
    }

    let e0 = sub(v1, v0);
    let e1 = sub(v2, v1);
    let e2 = sub(v0, v2);

    // 1 triangle normal axis.
    let normal = cross(e0, sub(v2, v0));
    if !sat_axis_overlaps(normal, v0, v1, v2, half, eps) {
        return None;
    }

    // 9 edge x box-axis cross products.
    let edges = [e0, e1, e2];
    let box_axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for edge in edges {
        for box_axis in box_axes {
            let axis = cross(edge, box_axis);
            if !sat_axis_overlaps(axis, v0, v1, v2, half, eps) {
                return None;
            }
        }
    }

    // Compute a witness point inside the box near the closest point on the triangle.
    let closest = closest_point_on_triangle(center, tri);
    let witness: [f64; 3] = std::array::from_fn(|i| closest[i].clamp(min[i], max[i]));
    let witness_clearance = [
        (witness[0] - min[0]).min(max[0] - witness[0]),
        (witness[1] - min[1]).min(max[1] - witness[1]),
        (witness[2] - min[2]).min(max[2] - witness[2]),
    ]
    .into_iter()
    .fold(f64::INFINITY, f64::min);
    let penetration = witness_clearance.max(min_axis_penetration).max(eps);

    Some((penetration, witness))
}

fn sat_axis_overlaps(
    axis: [f64; 3],
    v0: [f64; 3],
    v1: [f64; 3],
    v2: [f64; 3],
    half: [f64; 3],
    eps: f64,
) -> bool {
    let norm = dot(axis, axis).sqrt();
    if norm <= 1.0e-15 {
        return true;
    }
    let p0 = dot(v0, axis);
    let p1 = dot(v1, axis);
    let p2 = dot(v2, axis);
    let tri_min = p0.min(p1).min(p2);
    let tri_max = p0.max(p1).max(p2);
    let radius = half[0] * axis[0].abs() + half[1] * axis[1].abs() + half[2] * axis[2].abs();
    let tol = eps * norm;
    tri_max > -radius + tol && tri_min < radius - tol
}

/// Exact open-interior triangle vs sphere intersection via exact point-to-triangle distance.
fn triangle_sphere_penetration(
    tri: &TriRef,
    center: [f64; 3],
    radius: f64,
) -> Option<(f64, [f64; 3])> {
    if !radius.is_finite() || radius <= 0.0 {
        return None;
    }
    let witness = closest_point_on_triangle(center, tri);
    let delta = sub(center, witness);
    let dist = dot(delta, delta).sqrt();
    let eps = OPEN_INTERIOR_REL_EPS * radius.max(1.0);
    if dist < radius - eps {
        Some((radius - dist, witness))
    } else {
        None
    }
}

/// Exact open-interior triangle vs finite cylinder intersection.
///
/// Transforms the triangle into the cylinder's local `(x, y, z)` frame (where `z`
/// runs along `axis` from `0` to `height`), clips the triangle exactly against the
/// axial slab `0 <= z <= height` using Sutherland–Hodgman clipping, and computes
/// the exact minimum 2D radial distance from `(0, 0)` to the clipped convex polygon.
fn triangle_cylinder_penetration(
    tri: &TriRef,
    origin: [f64; 3],
    axis: [f64; 3],
    radius: f64,
    height: f64,
) -> Option<(f64, [f64; 3])> {
    if !radius.is_finite() || !height.is_finite() || radius <= 0.0 || height <= 0.0 {
        return None;
    }
    let u = normalize(axis)?;
    let (e1, e2) = orthonormal_basis(u);

    let to_cyl = |p: [f64; 3]| -> [f64; 3] {
        let d = sub(p, origin);
        [dot(d, e1), dot(d, e2), dot(d, u)]
    };

    let pts = [to_cyl(tri.a), to_cyl(tri.b), to_cyl(tri.c)];
    let z_min = pts[0][2].min(pts[1][2]).min(pts[2][2]);
    let z_max = pts[0][2].max(pts[1][2]).max(pts[2][2]);
    let axial_eps = OPEN_INTERIOR_REL_EPS * height.max(1.0);

    // Exclude triangles lying wholly outside or flush on an end cap.
    if z_max <= axial_eps || z_min >= height - axial_eps {
        return None;
    }

    // Clip triangle to 0 <= z <= height.
    let poly = clip_polygon_z(&pts, 0.0, height);
    if poly.is_empty() {
        return None;
    }

    let (radial_dist, witness_cyl) = closest_2d_origin_on_polygon(&poly);
    let radial_eps = OPEN_INTERIOR_REL_EPS * radius.max(1.0);
    if radial_dist >= radius - radial_eps {
        return None;
    }

    let radial_pen = radius - radial_dist;
    let axial_pen = (z_max.min(height) - z_min.max(0.0)).max(0.0);
    let penetration = radial_pen.min(axial_pen).max(1.0e-12);

    let witness_local = [
        origin[0] + e1[0] * witness_cyl[0] + e2[0] * witness_cyl[1] + u[0] * witness_cyl[2],
        origin[1] + e1[1] * witness_cyl[0] + e2[1] * witness_cyl[1] + u[1] * witness_cyl[2],
        origin[2] + e1[2] * witness_cyl[0] + e2[2] * witness_cyl[1] + u[2] * witness_cyl[2],
    ];
    Some((penetration, witness_local))
}

fn clip_polygon_z(vertices: &[[f64; 3]], z_lo: f64, z_hi: f64) -> Vec<[f64; 3]> {
    let clipped_lo = clip_halfspace_z(vertices, z_lo, true);
    clip_halfspace_z(&clipped_lo, z_hi, false)
}

fn clip_halfspace_z(vertices: &[[f64; 3]], plane_z: f64, keep_above: bool) -> Vec<[f64; 3]> {
    if vertices.is_empty() {
        return Vec::new();
    }
    let inside = |p: [f64; 3]| -> bool {
        if keep_above {
            p[2] >= plane_z
        } else {
            p[2] <= plane_z
        }
    };
    let mut output = Vec::with_capacity(vertices.len() + 1);
    let count = vertices.len();
    for i in 0..count {
        let a = vertices[i];
        let b = vertices[(i + 1) % count];
        let a_in = inside(a);
        let b_in = inside(b);
        if a_in {
            output.push(a);
        }
        if a_in != b_in {
            let dz = b[2] - a[2];
            if dz.abs() > 0.0 {
                let t = ((plane_z - a[2]) / dz).clamp(0.0, 1.0);
                output.push([
                    a[0] + (b[0] - a[0]) * t,
                    a[1] + (b[1] - a[1]) * t,
                    plane_z,
                ]);
            }
        }
    }
    output
}

fn closest_2d_origin_on_polygon(poly: &[[f64; 3]]) -> (f64, [f64; 3]) {
    if poly.len() == 1 {
        let p = poly[0];
        return (p[0].hypot(p[1]), p);
    }

    // Check if 2D origin (0, 0) lies inside the convex polygon by fanning from poly[0].
    if poly.len() >= 3 {
        let p0 = [poly[0][0], poly[0][1]];
        for i in 1..(poly.len() - 1) {
            let p1 = [poly[i][0], poly[i][1]];
            let p2 = [poly[i + 1][0], poly[i + 1][1]];
            if point_in_triangle_2d([0.0, 0.0], &[p0, p1, p2]) {
                // Interpolate z at (0, 0) via barycentric coordinates.
                let det = (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p1[1] - p0[1]) * (p2[0] - p0[0]);
                let z = if det.abs() > 1.0e-18 {
                    let u = ((0.0 - p0[0]) * (p2[1] - p0[1]) - (0.0 - p0[1]) * (p2[0] - p0[0])) / det;
                    let v = ((p1[0] - p0[0]) * (0.0 - p0[1]) - (p1[1] - p0[1]) * (0.0 - p0[0])) / det;
                    let w = 1.0 - u - v;
                    w * poly[0][2] + u * poly[i][2] + v * poly[i + 1][2]
                } else {
                    (poly[0][2] + poly[i][2] + poly[i + 1][2]) / 3.0
                };
                return (0.0, [0.0, 0.0, z]);
            }
        }
    }

    // Otherwise the closest point lies on a polygon edge.
    let mut best_sq = f64::INFINITY;
    let mut best_pt = poly[0];
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len_sq = dx * dx + dy * dy;
        let t = if len_sq > 0.0 {
            (-(a[0] * dx + a[1] * dy) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let cx = a[0] + dx * t;
        let cy = a[1] + dy * t;
        let cz = a[2] + (b[2] - a[2]) * t;
        let d_sq = cx * cx + cy * cy;
        if d_sq < best_sq {
            best_sq = d_sq;
            best_pt = [cx, cy, cz];
        }
    }
    (best_sq.sqrt(), best_pt)
}

/// Computes the exact closest point on `tri` to `point` in `f64` (Ericson Voronoi regions).
fn closest_point_on_triangle(point: [f64; 3], tri: &TriRef) -> [f64; 3] {
    closest_point_on_triangle_3d(point, tri.a, tri.b, tri.c)
}

fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = v[0].hypot(v[1]).hypot(v[2]);
    if len > 0.0 && len.is_finite() {
        Some([v[0] / len, v[1] / len, v[2] / len])
    } else {
        None
    }
}

fn orthonormal_basis(u: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let ref_vec = if u[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let e1 = normalize(cross(u, ref_vec)).unwrap_or([1.0, 0.0, 0.0]);
    let e2 = cross(u, e1);
    (e1, e2)
}

fn max_abs(v: [f64; 3]) -> f64 {
    v[0].abs().max(v[1].abs()).max(v[2].abs())
}
