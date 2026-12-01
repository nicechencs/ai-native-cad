//! Multi-stage 3D solid similarity comparison, pose/scale alignment,
//! surface deviation analysis, topological face diffing, and part retrieval.
//!
//! Pipeline:
//! - **L0 (`SolidDescriptor`)**: Pose- & scale-invariant geometric moments (via
//!   `cad_math::symmetric_eigen_3x3`), B-Rep AAG surface/edge distributions,
//!   deterministic WL-2 graph coloring histogram, Osada D2 shape distribution,
//!   and recognized `FeatureSignature`.
//! - **L1 (`align_solids`)**: PCA + octahedral symmetry / axisymmetric candidate
//!   enumeration + 15% trimmed LBVH point-to-surface ICP via `cad_math::align_point_sets_rigid`.
//! - **L2 (`analyze_mesh_deviation_with_backend`)**: Multi-core CPU / WebGPU LBVH
//!   bidirectional signed surface deviation (Hausdorff, RMS, P95, P99).
//! - **L3 (`FaceDiffSummary` & `VolumetricComparison`)**: Optimal greedy face matching
//!   using `cad_topo::fingerprint_similarity` + OCCT/lattice volumetric IoU closure.

use std::collections::{BTreeMap, BTreeSet};

use cad_gpu_compute::{
    DeviationConfig, DeviationReport, GpuComputeBackend, LbvhTree, TriRef,
    analyze_mesh_deviation_with_backend,
};
use cad_kernel_occt::{AnalyticKernel, BBox3, CsgNode, GeometryKernel, SolidShape};
use cad_math::{
    Mat3, Mat4, align_point_sets_rigid, cross3, dot3, norm3, normalize3, scale3, sub3,
    symmetric_eigen_3x3,
};
use cad_topo::{GeometricFingerprint, MatchTolerances, fingerprint_similarity};
use serde::{Deserialize, Serialize};

use crate::{
    FaceId,
    aag::{AagSurfaceKind, AttributedAdjacencyGraph, EdgeConvexity},
    recognize::{
        BaseStock, DefaultFeatureRecognizer, FeatureRecognizer, HoleKind, RecognitionOptions,
        RecognitionResult,
    },
    reconstruct::solid_to_tri_refs,
};

const D2_BINS: usize = 32;
const D2_MAX_NORM_DIST: f64 = 4.0;
const D2_SAMPLE_COUNT: usize = 512;
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Compact feature count summary extracted from [`RecognitionResult`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FeatureSignature {
    pub base_kind: Option<String>,
    pub hole_count: usize,
    pub counterbore_count: usize,
    pub countersink_count: usize,
    pub boss_count: usize,
    pub pocket_count: usize,
    pub pattern_count: usize,
}

impl FeatureSignature {
    #[must_use]
    pub fn from_recognition(rec: &RecognitionResult) -> Self {
        let base_kind = rec.base_stock.as_ref().map(|base| match base {
            BaseStock::BaseBox { .. } => "base_box".to_owned(),
            BaseStock::BaseCylinder { .. } => "base_cylinder".to_owned(),
            BaseStock::SketchExtrusion { .. } => "sketch_extrusion".to_owned(),
            BaseStock::BaseRevolve { .. } => "base_revolve".to_owned(),
            BaseStock::BaseSphere { .. } => "base_sphere".to_owned(),
            BaseStock::BaseTorus { .. } => "base_torus".to_owned(),
        });
        let mut hole_count = rec.holes.len();
        let mut counterbore_count = 0usize;
        let mut countersink_count = 0usize;
        for h in &rec.holes {
            match h.kind {
                HoleKind::CounterboreThrough | HoleKind::CounterboreBlind => counterbore_count += 1,
                HoleKind::CountersinkThrough | HoleKind::CountersinkBlind => countersink_count += 1,
                HoleKind::ThroughHole | HoleKind::BlindHole => {}
            }
        }
        for pat in &rec.hole_patterns {
            let count = pat.instance_centers_mm.len().max(1);
            hole_count += count;
            match pat.seed_hole.kind {
                HoleKind::CounterboreThrough | HoleKind::CounterboreBlind => {
                    counterbore_count += count
                }
                HoleKind::CountersinkThrough | HoleKind::CountersinkBlind => {
                    countersink_count += count
                }
                HoleKind::ThroughHole | HoleKind::BlindHole => {}
            }
        }
        Self {
            base_kind,
            hole_count,
            counterbore_count,
            countersink_count,
            boss_count: rec.bosses.len(),
            pocket_count: rec.pockets.len(),
            pattern_count: rec.hole_patterns.len(),
        }
    }
}

/// Pose- and scale-capable L0 geometric & topological descriptor of a 3D solid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolidDescriptor {
    pub part_name: String,
    pub face_count: usize,
    pub edge_count: usize,
    pub surface_area_mm2: f64,
    pub volume_mm3: f64,
    pub sphericity: f64,
    pub centroid_mm: [f64; 3],
    pub principal_axes: [[f64; 3]; 3],
    pub principal_extents_mm: [f64; 3],
    pub eigenvalue_ratios: [f64; 3],
    pub radius_of_gyration_mm: f64,
    /// Normalized area ratios across `[Plane, Cylinder, Cone, Sphere, Torus, BSpline, Mesh, Other]`.
    pub surface_area_ratios: [f64; 8],
    /// Normalized edge length ratios across `[Convex, Concave, Smooth, NonManifold, Unknown]`.
    pub edge_convexity_ratios: [f64; 5],
    /// Deterministic WL-2 topological neighborhood color histogram.
    pub wl_histogram: BTreeMap<u64, u32>,
    /// Normalized Osada D2 pairwise surface distance distribution (`radius_of_gyration` normalized).
    pub d2_histogram: Vec<f64>,
    pub features: FeatureSignature,
}

impl SolidDescriptor {
    /// Computes the full L0 descriptor from a [`SolidShape`].
    #[must_use]
    pub fn from_solid(solid: &SolidShape) -> Self {
        let aag = AttributedAdjacencyGraph::from_solid(solid);
        let recognition = DefaultFeatureRecognizer.recognize(&aag, &RecognitionOptions::default());
        Self::from_solid_with_aag(solid, &aag, &recognition)
    }

    /// Computes the L0 descriptor reusing an existing [`AttributedAdjacencyGraph`] and [`RecognitionResult`].
    #[must_use]
    pub fn from_solid_with_aag(
        solid: &SolidShape,
        aag: &AttributedAdjacencyGraph,
        recognition: &RecognitionResult,
    ) -> Self {
        let tris = solid_to_tri_refs(solid, 0);
        let (centroid_mm, cov, total_tri_area) = compute_surface_moments(&tris, solid);

        let eig = symmetric_eigen_3x3(cov).ok();
        let (eigenvalues, axes_mat) = match eig {
            Some(e) => (e.values.map(|v| v.max(0.0)), e.vectors),
            None => ([0.0; 3], Mat3::identity()),
        };
        let principal_axes = axes_mat.transpose().m;
        let eig_sum = (eigenvalues[0] + eigenvalues[1] + eigenvalues[2]).max(1e-18);
        let eigenvalue_ratios = [
            eigenvalues[0] / eig_sum,
            eigenvalues[1] / eig_sum,
            eigenvalues[2] / eig_sum,
        ];
        let radius_of_gyration_mm = (eigenvalues[0] + eigenvalues[1] + eigenvalues[2])
            .max(0.0)
            .sqrt();
        let principal_extents_mm = compute_principal_extents(&tris, centroid_mm, principal_axes);

        let surface_area_mm2 = if total_tri_area > 1e-12 {
            total_tri_area
        } else {
            aag.faces.iter().map(|f| f.area_mm2.max(0.0)).sum()
        };
        let volume_mm3 = if aag.solid_volume_mm3 > 0.0 {
            aag.solid_volume_mm3
        } else {
            let checked = AnalyticKernel::new().check_solid(solid).volume_mm3;
            if checked > 0.0 {
                checked
            } else {
                signed_mesh_volume(&tris)
            }
        };
        let sphericity = if surface_area_mm2 > 1e-12 && volume_mm3 > 0.0 {
            ((36.0 * std::f64::consts::PI * volume_mm3 * volume_mm3).cbrt() / surface_area_mm2)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };

        let mut surface_area_ratios = [0.0_f64; 8];
        let mut aag_area_sum = 0.0_f64;
        for f in &aag.faces {
            let area = f.area_mm2.max(0.0);
            aag_area_sum += area;
            surface_area_ratios[surface_kind_slot(f.surface_kind)] += area;
        }
        if aag_area_sum > 1e-12 {
            for r in &mut surface_area_ratios {
                *r /= aag_area_sum;
            }
        }

        let mut edge_convexity_ratios = [0.0_f64; 5];
        let mut edge_len_sum = 0.0_f64;
        for e in &aag.edges {
            let w = if e.length_mm > 1e-9 { e.length_mm } else { 1.0 };
            edge_len_sum += w;
            edge_convexity_ratios[edge_convexity_slot(e.convexity)] += w;
        }
        if edge_len_sum > 1e-12 {
            for r in &mut edge_convexity_ratios {
                *r /= edge_len_sum;
            }
        }

        let wl_histogram = compute_wl2_histogram(aag);
        let d2_histogram = compute_d2_histogram(&tris, radius_of_gyration_mm);

        Self {
            part_name: solid.part_name.clone(),
            face_count: aag.faces.len(),
            edge_count: aag.edges.len(),
            surface_area_mm2,
            volume_mm3,
            sphericity,
            centroid_mm,
            principal_axes,
            principal_extents_mm,
            eigenvalue_ratios,
            radius_of_gyration_mm,
            surface_area_ratios,
            edge_convexity_ratios,
            wl_histogram,
            d2_histogram,
            features: FeatureSignature::from_recognition(recognition),
        }
    }

    fn is_pure_mesh(&self) -> bool {
        self.surface_area_ratios[surface_kind_slot(AagSurfaceKind::Mesh)] > 0.99
            && self.edge_count == 0
    }
}

/// Component-wise L0 descriptor similarity breakdown (`0.0..=1.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DescriptorSimilarity {
    pub overall_score: f64,
    pub shape_only_score: f64,
    pub topology_score: f64,
    pub feature_score: f64,
    pub d2_distribution_score: f64,
    pub global_invariant_score: f64,
    pub dimension_score: f64,
}

/// Computes deterministic descriptor similarity in `0.0..=1.0`.
#[must_use]
pub fn descriptor_similarity(
    a: &SolidDescriptor,
    b: &SolidDescriptor,
    scale_invariant: bool,
) -> DescriptorSimilarity {
    let d2_distribution_score = histogram_intersection(&a.d2_histogram, &b.d2_histogram);
    let eig_sim = (0..3)
        .map(|k| 1.0 - (a.eigenvalue_ratios[k] - b.eigenvalue_ratios[k]).abs())
        .sum::<f64>()
        / 3.0;
    let sph_sim = 1.0 - (a.sphericity - b.sphericity).abs();
    let global_invariant_score = (0.7 * eig_sim + 0.3 * sph_sim).clamp(0.0, 1.0);

    let surf_sim = histogram_intersection(&a.surface_area_ratios, &b.surface_area_ratios);
    let edge_sim = if a.edge_count == 0 && b.edge_count == 0 {
        1.0
    } else if a.edge_count == 0 || b.edge_count == 0 {
        0.0
    } else {
        histogram_intersection(&a.edge_convexity_ratios, &b.edge_convexity_ratios)
    };
    let wl_sim = wl_histogram_cosine(&a.wl_histogram, &b.wl_histogram);
    let topology_score = (0.35 * surf_sim + 0.25 * edge_sim + 0.40 * wl_sim).clamp(0.0, 1.0);

    let feature_score = feature_signature_similarity(&a.features, &b.features);

    let shape_only_score = if a.is_pure_mesh() && b.is_pure_mesh() {
        (0.65 * d2_distribution_score + 0.35 * global_invariant_score).clamp(0.0, 1.0)
    } else if a.is_pure_mesh() || b.is_pure_mesh() {
        (0.50 * d2_distribution_score + 0.30 * global_invariant_score + 0.20 * topology_score)
            .clamp(0.0, 1.0)
    } else {
        (0.32 * d2_distribution_score
            + 0.20 * global_invariant_score
            + 0.28 * topology_score
            + 0.20 * feature_score)
            .clamp(0.0, 1.0)
    };

    let dimension_score = if scale_invariant {
        1.0
    } else {
        let rg_sim = ratio_similarity(a.radius_of_gyration_mm, b.radius_of_gyration_mm);
        let area_sim = ratio_similarity(a.surface_area_mm2, b.surface_area_mm2).sqrt();
        let vol_sim = ratio_similarity(a.volume_mm3, b.volume_mm3).cbrt();
        let ext_sim = (0..3)
            .map(|k| ratio_similarity(a.principal_extents_mm[k], b.principal_extents_mm[k]))
            .sum::<f64>()
            / 3.0;
        (0.30 * rg_sim + 0.20 * area_sim + 0.25 * vol_sim + 0.25 * ext_sim).clamp(0.0, 1.0)
    };

    let overall_score = if scale_invariant {
        shape_only_score
    } else {
        (0.75 * shape_only_score + 0.25 * dimension_score).clamp(0.0, 1.0)
    };

    DescriptorSimilarity {
        overall_score,
        shape_only_score,
        topology_score,
        feature_score,
        d2_distribution_score,
        global_invariant_score,
        dimension_score,
    }
}

/// Ranked entry returned by [`SolidSimilarityIndex::query_top_k`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimilarityMatch {
    pub id: String,
    pub part_name: String,
    pub similarity: DescriptorSimilarity,
}

/// Multi-core searchable in-memory repository of [`SolidDescriptor`]s.
#[derive(Debug, Clone, Default)]
pub struct SolidSimilarityIndex {
    entries: Vec<(String, SolidDescriptor)>,
}

impl SolidSimilarityIndex {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, id: impl Into<String>, descriptor: SolidDescriptor) {
        self.entries.push((id.into(), descriptor));
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Queries the top-`k` most similar solids, parallelizing across CPU cores for large indexes.
    #[must_use]
    pub fn query_top_k(
        &self,
        query: &SolidDescriptor,
        k: usize,
        scale_invariant: bool,
    ) -> Vec<SimilarityMatch> {
        if k == 0 || self.entries.is_empty() {
            return Vec::new();
        }
        let mut matches: Vec<SimilarityMatch> = if self.entries.len() < 256 {
            self.entries
                .iter()
                .map(|(id, desc)| SimilarityMatch {
                    id: id.clone(),
                    part_name: desc.part_name.clone(),
                    similarity: descriptor_similarity(query, desc, scale_invariant),
                })
                .collect()
        } else {
            let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
            let workers = cpus.min(self.entries.len().div_ceil(128)).max(1);
            let chunk_size = self.entries.len().div_ceil(workers);
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(workers);
                for chunk in self.entries.chunks(chunk_size) {
                    handles.push(scope.spawn(move || {
                        chunk
                            .iter()
                            .map(|(id, desc)| SimilarityMatch {
                                id: id.clone(),
                                part_name: desc.part_name.clone(),
                                similarity: descriptor_similarity(query, desc, scale_invariant),
                            })
                            .collect::<Vec<_>>()
                    }));
                }
                let mut all = Vec::with_capacity(self.entries.len());
                for handle in handles {
                    all.extend(handle.join().expect("similarity index worker panicked"));
                }
                all
            })
        };

        matches.sort_by(|a, b| {
            b.similarity
                .overall_score
                .total_cmp(&a.similarity.overall_score)
                .then_with(|| a.id.cmp(&b.id))
        });
        matches.truncate(k);
        matches
    }
}

/// Alignment strategy applied before surface deviation & face diffing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignmentMode {
    /// Compare in supplied world coordinates without registration.
    InPlace,
    /// Rigid 6-DoF alignment (rotation + translation).
    #[default]
    AutoRigid,
    /// Similarity 7-DoF alignment (uniform scale + rotation + translation).
    AutoSimilarity,
}

/// Result of aligning `candidate` onto `reference`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlignmentResult {
    pub mode: AlignmentMode,
    pub transform_4x4: [[f64; 4]; 4],
    pub scale_factor: f64,
    pub translation_mm: [f64; 3],
    pub rotation_angle_deg: f64,
    pub aligned_rms_mm: f64,
    pub converged: bool,
    pub iterations: usize,
}

/// Aligns `candidate` onto `reference` using PCA + octahedral/axisymmetric candidate
/// enumeration followed by trimmed point-to-surface LBVH ICP.
#[must_use]
pub fn align_solids(
    candidate: &SolidShape,
    reference: &SolidShape,
    mode: AlignmentMode,
    max_icp_iterations: usize,
) -> AlignmentResult {
    let cand_tris = solid_to_tri_refs(candidate, 0);
    let ref_tris = solid_to_tri_refs(reference, 1);
    if cand_tris.is_empty() || ref_tris.is_empty() {
        return AlignmentResult {
            mode,
            transform_4x4: Mat4::identity().m,
            scale_factor: 1.0,
            translation_mm: [0.0; 3],
            rotation_angle_deg: 0.0,
            aligned_rms_mm: f64::INFINITY,
            converged: false,
            iterations: 0,
        };
    }

    let ref_tree = LbvhTree::build(&ref_tris);
    let cand_pts = sample_surface_points(&cand_tris, 512);
    let coarse_pts = sample_surface_points(&cand_tris, 128);
    let in_place_rms = compute_rms_against_tree(&cand_pts, &ref_tree, Mat3::identity(), [0.0; 3], 1.0);

    if mode == AlignmentMode::InPlace || cand_pts.len() < 6 {
        return AlignmentResult {
            mode,
            transform_4x4: Mat4::identity().m,
            scale_factor: 1.0,
            translation_mm: [0.0; 3],
            rotation_angle_deg: 0.0,
            aligned_rms_mm: in_place_rms,
            converged: true,
            iterations: 0,
        };
    }

    let cand_desc = SolidDescriptor::from_solid(candidate);
    let ref_desc = SolidDescriptor::from_solid(reference);
    let scale_factor = if mode == AlignmentMode::AutoSimilarity
        && cand_desc.radius_of_gyration_mm > 1e-9
        && ref_desc.radius_of_gyration_mm > 1e-9
    {
        (ref_desc.radius_of_gyration_mm / cand_desc.radius_of_gyration_mm).clamp(1e-4, 1e4)
    } else {
        1.0
    };

    let cand_u = Mat3::from_cols(cand_desc.principal_axes);
    let ref_v = Mat3::from_cols(ref_desc.principal_axes);
    let candidates = build_candidate_rotations(
        cand_u,
        ref_v,
        &cand_desc.eigenvalue_ratios,
        &ref_desc.eigenvalue_ratios,
        &ref_desc.principal_axes,
    );

    let mut best_rot = Mat3::identity();
    let mut best_trans = sub3(ref_desc.centroid_mm, scale3(cand_desc.centroid_mm, scale_factor));
    let mut best_coarse_rms = f64::INFINITY;
    for rot in candidates {
        let trans = sub3(
            ref_desc.centroid_mm,
            rot.mul_vec(scale3(cand_desc.centroid_mm, scale_factor)),
        );
        let rms = compute_rms_against_tree(&coarse_pts, &ref_tree, rot, trans, scale_factor);
        if rms < best_coarse_rms {
            best_coarse_rms = rms;
            best_rot = rot;
            best_trans = trans;
        }
    }

    // Run 15%-trimmed point-to-surface ICP refinement.
    let mut rot = best_rot;
    let mut trans = best_trans;
    let mut prev_rms = compute_rms_against_tree(&cand_pts, &ref_tree, rot, trans, scale_factor);
    let mut converged = false;
    let mut iterations = 0usize;

    let scaled_cand_pts: Vec<[f64; 3]> = cand_pts
        .iter()
        .map(|&p| scale3(p, scale_factor))
        .collect();

    for iter in 0..max_icp_iterations {
        iterations = iter + 1;
        let mut pairs: Vec<(f64, [f64; 3], [f64; 3])> = Vec::with_capacity(scaled_cand_pts.len());
        for &sp in &scaled_cand_pts {
            let moved = add3_local(rot.mul_vec(sp), trans);
            if let Some(hit) = ref_tree.closest_point(moved) {
                pairs.push((hit.distance_mm, sp, hit.closest_point_mm));
            }
        }
        if pairs.len() < 6 {
            break;
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let keep = ((pairs.len() * 85) / 100).max(6).min(pairs.len());
        let src_trimmed: Vec<[f64; 3]> = pairs[..keep].iter().map(|p| p.1).collect();
        let dst_trimmed: Vec<[f64; 3]> = pairs[..keep].iter().map(|p| p.2).collect();

        let Ok(fit) = align_point_sets_rigid(&src_trimmed, &dst_trimmed) else {
            break;
        };
        let next_rms =
            compute_rms_against_tree(&cand_pts, &ref_tree, fit.rotation, fit.translation, scale_factor);
        if next_rms <= prev_rms + 1e-9 {
            let delta = (prev_rms - next_rms).abs();
            rot = fit.rotation;
            trans = fit.translation;
            prev_rms = next_rms;
            if delta < 1e-5 {
                converged = true;
                break;
            }
        } else {
            converged = true;
            break;
        }
    }

    if mode == AlignmentMode::AutoRigid && in_place_rms <= prev_rms + 1e-9 {
        return AlignmentResult {
            mode,
            transform_4x4: Mat4::identity().m,
            scale_factor: 1.0,
            translation_mm: [0.0; 3],
            rotation_angle_deg: 0.0,
            aligned_rms_mm: in_place_rms,
            converged: true,
            iterations: 0,
        };
    }

    let transform = compose_similarity_mat4(rot, trans, scale_factor);
    let rotation_angle_deg = norm3(rot.so3_log()).to_degrees();

    AlignmentResult {
        mode,
        transform_4x4: transform.m,
        scale_factor,
        translation_mm: trans,
        rotation_angle_deg,
        aligned_rms_mm: prev_rms,
        converged,
        iterations,
    }
}

/// Topological face change status between `candidate` and `reference`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaceDiffKind {
    Unchanged,
    Modified,
    Added,
    Removed,
}

/// Paired or unmatched face difference entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceDiffEntry {
    pub kind: FaceDiffKind,
    pub candidate_face_id: Option<String>,
    pub reference_face_id: Option<String>,
    pub similarity_score: f64,
    pub area_delta_mm2: f64,
    pub centroid_delta_mm: f64,
    pub max_surface_deviation_mm: Option<f64>,
}

/// Face-level topological diff summary derived from AAG + `cad_topo::fingerprint_similarity`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceDiffSummary {
    pub unchanged_count: usize,
    pub modified_count: usize,
    pub added_count: usize,
    pub removed_count: usize,
    pub entries: Vec<FaceDiffEntry>,
}

/// Method used to compute volumetric parity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumetricMethod {
    OcctSymmetricDifference,
    LatticeOccupancy,
    VolumeRatioOnly,
}

/// Volumetric difference and IoU comparison between `candidate` and `reference`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumetricComparison {
    pub method: VolumetricMethod,
    pub candidate_volume_mm3: f64,
    pub reference_volume_mm3: f64,
    pub symmetric_difference_mm3: f64,
    pub relative_volume_error: f64,
    pub volumetric_iou: f64,
}

/// Tri-state/four-state semantic verdict of solid similarity comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ComparisonVerdict {
    Equivalent,
    Similar,
    Different,
    Unknown,
}

/// Options controlling [`compare_solids`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolidComparisonOptions {
    pub alignment: AlignmentMode,
    pub tolerance_mm: f64,
    pub scale_invariant: bool,
    pub similar_score_threshold: f64,
    pub equivalent_relative_volume_error: f64,
    pub use_gpu: bool,
    pub include_sample_cloud: bool,
    pub max_icp_iterations: usize,
    pub samples_per_face: usize,
}

impl Default for SolidComparisonOptions {
    fn default() -> Self {
        Self {
            alignment: AlignmentMode::AutoRigid,
            tolerance_mm: 0.05,
            scale_invariant: false,
            similar_score_threshold: 0.75,
            equivalent_relative_volume_error: 1e-3,
            use_gpu: true,
            include_sample_cloud: false,
            max_icp_iterations: 25,
            samples_per_face: 32,
        }
    }
}

/// Comprehensive L0–L3 comparison report between `candidate` and `reference`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolidComparisonReport {
    pub verdict: ComparisonVerdict,
    pub overall_similarity: f64,
    pub descriptor_similarity: DescriptorSimilarity,
    pub alignment: AlignmentResult,
    pub surface_deviation: DeviationReport,
    pub face_diff: FaceDiffSummary,
    pub volumetric: VolumetricComparison,
    pub candidate_descriptor: SolidDescriptor,
    pub reference_descriptor: SolidDescriptor,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Runs the complete L0–L3 solid similarity comparison pipeline.
#[must_use]
pub fn compare_solids(
    candidate: &SolidShape,
    reference: &SolidShape,
    kernel: Option<&dyn GeometryKernel>,
    options: &SolidComparisonOptions,
) -> SolidComparisonReport {
    let mut notes = Vec::new();
    let cand_aag = AttributedAdjacencyGraph::from_solid(candidate);
    let ref_aag = AttributedAdjacencyGraph::from_solid(reference);
    let rec_opts = RecognitionOptions::default();
    let cand_rec = DefaultFeatureRecognizer.recognize(&cand_aag, &rec_opts);
    let ref_rec = DefaultFeatureRecognizer.recognize(&ref_aag, &rec_opts);

    let candidate_descriptor =
        SolidDescriptor::from_solid_with_aag(candidate, &cand_aag, &cand_rec);
    let reference_descriptor =
        SolidDescriptor::from_solid_with_aag(reference, &ref_aag, &ref_rec);
    let descriptor_similarity = descriptor_similarity(
        &candidate_descriptor,
        &reference_descriptor,
        options.scale_invariant,
    );

    let alignment = align_solids(
        candidate,
        reference,
        options.alignment,
        options.max_icp_iterations,
    );

    let cand_tris_raw = solid_to_tri_refs(candidate, 0);
    let ref_tris = solid_to_tri_refs(reference, 1);

    let empty_or_invalid = cand_tris_raw.is_empty()
        || ref_tris.is_empty()
        || !alignment.aligned_rms_mm.is_finite();

    let transform = Mat4::from_rows(alignment.transform_4x4);
    let cand_tris_aligned: Vec<TriRef> = cand_tris_raw
        .iter()
        .map(|tri| TriRef {
            instance_id: tri.instance_id,
            face_slot_id: tri.face_slot_id,
            a: transform.transform_point(tri.a),
            b: transform.transform_point(tri.b),
            c: transform.transform_point(tri.c),
        })
        .collect();

    let dev_cfg = DeviationConfig {
        tolerance_mm: options.tolerance_mm,
        samples_per_face: options.samples_per_face,
        include_sample_cloud: options.include_sample_cloud,
        ..Default::default()
    };
    let backend = if options.use_gpu {
        GpuComputeBackend::shared_auto()
    } else {
        &GpuComputeBackend::CpuFallback
    };
    let surface_deviation =
        analyze_mesh_deviation_with_backend(&cand_tris_aligned, &ref_tris, &dev_cfg, backend)
            .unwrap_or_else(|err| {
                notes.push(format!("GPU deviation fallback to CPU: {err}"));
                cad_gpu_compute::analyze_mesh_deviation(&cand_tris_aligned, &ref_tris, &dev_cfg)
            });

    let face_diff = compute_face_diff(
        &cand_aag,
        &ref_aag,
        &transform,
        alignment.scale_factor,
        &surface_deviation,
        options.tolerance_mm,
    );

    let volumetric = compute_volumetric_comparison(
        candidate,
        reference,
        &cand_tris_raw,
        &ref_tris,
        &candidate_descriptor,
        &reference_descriptor,
        &alignment,
        kernel,
    );

    let overall_similarity = compute_overall_similarity(
        &descriptor_similarity,
        &surface_deviation,
        &face_diff,
        &volumetric,
        &reference_descriptor,
        options,
    );

    let verdict = if empty_or_invalid || !surface_deviation.hausdorff_mm.is_finite() {
        notes.push("Missing or non-finite triangle geometry prevented comparison.".to_owned());
        ComparisonVerdict::Unknown
    } else if is_equivalent(
        &surface_deviation,
        &face_diff,
        &volumetric,
        &alignment,
        options,
    ) {
        ComparisonVerdict::Equivalent
    } else if overall_similarity >= options.similar_score_threshold {
        ComparisonVerdict::Similar
    } else {
        ComparisonVerdict::Different
    };

    SolidComparisonReport {
        verdict,
        overall_similarity,
        descriptor_similarity,
        alignment,
        surface_deviation,
        face_diff,
        volumetric,
        candidate_descriptor,
        reference_descriptor,
        notes,
    }
}

fn is_equivalent(
    deviation: &DeviationReport,
    face_diff: &FaceDiffSummary,
    volumetric: &VolumetricComparison,
    alignment: &AlignmentResult,
    options: &SolidComparisonOptions,
) -> bool {
    if !options.scale_invariant && (alignment.scale_factor - 1.0).abs() > 1e-2 {
        return false;
    }
    let surface_ok = deviation.hausdorff_mm <= options.tolerance_mm
        || (deviation.in_tolerance_ratio >= 0.99 && deviation.p95_mm <= options.tolerance_mm);
    if !surface_ok {
        return false;
    }
    if volumetric.method == VolumetricMethod::OcctSymmetricDifference {
        return volumetric.relative_volume_error < options.equivalent_relative_volume_error;
    }
    let topology_clean = face_diff.added_count == 0 && face_diff.removed_count == 0;
    let vol_rel_diff = if volumetric.reference_volume_mm3 > 1e-9 {
        (volumetric.candidate_volume_mm3 - volumetric.reference_volume_mm3).abs()
            / volumetric.reference_volume_mm3
    } else {
        volumetric.relative_volume_error
    };
    let exact_surface_match = deviation.hausdorff_mm <= options.tolerance_mm
        && deviation.in_tolerance_ratio >= 0.999
        && vol_rel_diff <= options.equivalent_relative_volume_error.max(0.01);
    let vol_ok = exact_surface_match
        || volumetric.relative_volume_error <= options.equivalent_relative_volume_error.max(0.02)
        || volumetric.volumetric_iou >= 0.98;
    topology_clean && vol_ok
}

fn compute_overall_similarity(
    desc: &DescriptorSimilarity,
    deviation: &DeviationReport,
    face_diff: &FaceDiffSummary,
    volumetric: &VolumetricComparison,
    ref_desc: &SolidDescriptor,
    options: &SolidComparisonOptions,
) -> f64 {
    let char_scale = ref_desc.radius_of_gyration_mm.max(options.tolerance_mm * 10.0).max(1.0);
    let surface_score = if deviation.rms_mm.is_finite() {
        (-deviation.rms_mm / (0.25 * char_scale)).exp().clamp(0.0, 1.0)
    } else {
        0.0
    };
    let total_faces =
        face_diff.unchanged_count + face_diff.modified_count + face_diff.added_count + face_diff.removed_count;
    let face_score = if total_faces == 0 {
        desc.topology_score
    } else {
        (face_diff.unchanged_count as f64 + 0.5 * face_diff.modified_count as f64)
            / total_faces as f64
    };
    let iou_score = volumetric.volumetric_iou.clamp(0.0, 1.0);

    let desc_score = if options.scale_invariant {
        desc.shape_only_score
    } else {
        desc.overall_score
    };
    (0.35 * desc_score + 0.30 * surface_score + 0.20 * iou_score + 0.15 * face_score)
        .clamp(0.0, 1.0)
}

fn compute_face_diff(
    cand_aag: &AttributedAdjacencyGraph,
    ref_aag: &AttributedAdjacencyGraph,
    transform: &Mat4,
    scale_factor: f64,
    deviation: &DeviationReport,
    tolerance_mm: f64,
) -> FaceDiffSummary {
    let mut src_dev_map: BTreeMap<u32, f64> = BTreeMap::new();
    for m in &deviation.source_face_metrics {
        src_dev_map.insert(m.face_slot_id, m.max_abs_mm);
    }

    let mut cand_fps: Vec<(usize, String, GeometricFingerprint)> = Vec::new();
    for (idx, face) in cand_aag.faces.iter().enumerate() {
        if let Some(mut fp) = cand_aag.to_topo_fingerprint(FaceId(idx)) {
            transform_fingerprint(&mut fp, transform, scale_factor);
            cand_fps.push((idx, face.face_id.clone(), fp));
        }
    }
    let mut ref_fps: Vec<(usize, String, GeometricFingerprint)> = Vec::new();
    for (idx, face) in ref_aag.faces.iter().enumerate() {
        if let Some(fp) = ref_aag.to_topo_fingerprint(FaceId(idx)) {
            ref_fps.push((idx, face.face_id.clone(), fp));
        }
    }

    let tolerances = MatchTolerances {
        centroid_tolerance_mm: tolerance_mm.max(0.05),
        min_score: 0.45,
        ..Default::default()
    };

    let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
    for (ci, (_, _, cfp)) in cand_fps.iter().enumerate() {
        for (ri, (_, _, rfp)) in ref_fps.iter().enumerate() {
            let score = fingerprint_similarity(cfp, rfp, &tolerances);
            if score >= 0.45 {
                pairs.push((score, ci, ri));
            }
        }
    }
    pairs.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let mut cand_used = vec![false; cand_fps.len()];
    let mut ref_used = vec![false; ref_fps.len()];
    let mut entries = Vec::new();
    let mut unchanged_count = 0usize;
    let mut modified_count = 0usize;

    for (score, ci, ri) in pairs {
        if cand_used[ci] || ref_used[ri] {
            continue;
        }
        cand_used[ci] = true;
        ref_used[ri] = true;
        let (cand_idx, ref cand_id, ref cfp) = cand_fps[ci];
        let (_, ref ref_id, ref rfp) = ref_fps[ri];
        let area_delta_mm2 = (cfp.area_or_length_mm - rfp.area_or_length_mm).abs();
        let centroid_delta_mm = norm3(sub3(cfp.centroid_mm, rfp.centroid_mm));
        let max_dev = src_dev_map.get(&(cand_idx as u32)).copied();

        let dev_ok = max_dev.is_none_or(|d| d <= tolerance_mm * 2.5);
        let geom_ok = score >= 0.92
            && centroid_delta_mm <= tolerance_mm.max(0.05) * 2.0
            && area_delta_mm2 <= 0.02 * rfp.area_or_length_mm.max(1.0);
        let kind = if dev_ok && geom_ok {
            unchanged_count += 1;
            FaceDiffKind::Unchanged
        } else {
            modified_count += 1;
            FaceDiffKind::Modified
        };
        entries.push(FaceDiffEntry {
            kind,
            candidate_face_id: Some(cand_id.clone()),
            reference_face_id: Some(ref_id.clone()),
            similarity_score: score,
            area_delta_mm2,
            centroid_delta_mm,
            max_surface_deviation_mm: max_dev,
        });
    }

    let mut added_count = 0usize;
    for (ci, (cand_idx, cand_id, cfp)) in cand_fps.iter().enumerate() {
        if !cand_used[ci] {
            added_count += 1;
            entries.push(FaceDiffEntry {
                kind: FaceDiffKind::Added,
                candidate_face_id: Some(cand_id.clone()),
                reference_face_id: None,
                similarity_score: 0.0,
                area_delta_mm2: cfp.area_or_length_mm,
                centroid_delta_mm: 0.0,
                max_surface_deviation_mm: src_dev_map.get(&(*cand_idx as u32)).copied(),
            });
        }
    }

    let mut removed_count = 0usize;
    for (ri, (_, ref_id, rfp)) in ref_fps.iter().enumerate() {
        if !ref_used[ri] {
            removed_count += 1;
            entries.push(FaceDiffEntry {
                kind: FaceDiffKind::Removed,
                candidate_face_id: None,
                reference_face_id: Some(ref_id.clone()),
                similarity_score: 0.0,
                area_delta_mm2: rfp.area_or_length_mm,
                centroid_delta_mm: 0.0,
                max_surface_deviation_mm: None,
            });
        }
    }

    FaceDiffSummary {
        unchanged_count,
        modified_count,
        added_count,
        removed_count,
        entries,
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_volumetric_comparison(
    candidate: &SolidShape,
    reference: &SolidShape,
    cand_tris_raw: &[TriRef],
    ref_tris: &[TriRef],
    cand_desc: &SolidDescriptor,
    ref_desc: &SolidDescriptor,
    alignment: &AlignmentResult,
    kernel: Option<&dyn GeometryKernel>,
) -> VolumetricComparison {
    let scaled_cand_vol = cand_desc.volume_mm3 * alignment.scale_factor.powi(3);
    let ref_vol = ref_desc.volume_mm3;

    if alignment.mode == AlignmentMode::InPlace
        && let Some(k) = kernel
        && let Ok(sym) = k.measure_symmetric_difference(candidate, reference)
    {
        let overlap = (sym.reference_volume_mm3 - sym.reference_only_mm3).max(0.0);
        let union_vol = overlap + sym.candidate_only_mm3 + sym.reference_only_mm3;
        let iou = if union_vol > 1e-12 {
            (overlap / union_vol).clamp(0.0, 1.0)
        } else {
            1.0
        };
        return VolumetricComparison {
            method: VolumetricMethod::OcctSymmetricDifference,
            candidate_volume_mm3: scaled_cand_vol,
            reference_volume_mm3: sym.reference_volume_mm3,
            symmetric_difference_mm3: sym.symmetric_difference_mm3,
            relative_volume_error: sym.relative_error,
            volumetric_iou: iou,
        };
    }

    let transform = Mat4::from_rows(alignment.transform_4x4);
    let Some(inv_transform) = transform.try_inverse().ok() else {
        let diff = (scaled_cand_vol - ref_vol).abs();
        let union_v = scaled_cand_vol.max(ref_vol).max(1e-12);
        let iou = (scaled_cand_vol.min(ref_vol) / union_v).clamp(0.0, 1.0);
        return VolumetricComparison {
            method: VolumetricMethod::VolumeRatioOnly,
            candidate_volume_mm3: scaled_cand_vol,
            reference_volume_mm3: ref_vol,
            symmetric_difference_mm3: diff,
            relative_volume_error: if ref_vol > 1e-9 { diff / ref_vol } else { 1.0 },
            volumetric_iou: iou,
        };
    };

    let mut union_bb = BBox3::empty();
    for tri in cand_tris_raw {
        for p in [tri.a, tri.b, tri.c] {
            union_bb.expand_point(transform.transform_point(p));
        }
    }
    for tri in ref_tris {
        for p in [tri.a, tri.b, tri.c] {
            union_bb.expand_point(p);
        }
    }
    let sz = union_bb.size();
    let box_vol = sz[0] * sz[1] * sz[2];
    if !union_bb.is_valid() || box_vol <= 1e-9 {
        return VolumetricComparison {
            method: VolumetricMethod::VolumeRatioOnly,
            candidate_volume_mm3: scaled_cand_vol,
            reference_volume_mm3: ref_vol,
            symmetric_difference_mm3: 0.0,
            relative_volume_error: 1.0,
            volumetric_iou: 0.0,
        };
    }

    let use_cand_tree = matches!(candidate.csg, CsgNode::Empty);
    let use_ref_tree = matches!(reference.csg, CsgNode::Empty);
    let cand_tree = use_cand_tree.then(|| LbvhTree::build(cand_tris_raw));
    let ref_tree = use_ref_tree.then(|| LbvhTree::build(ref_tris));

    const RES: usize = 24;
    let dx = sz[0] / RES as f64;
    let dy = sz[1] / RES as f64;
    let dz = sz[2] / RES as f64;
    let total = (RES * RES * RES) as f64;
    let mut both = 0usize;
    let mut only_cand = 0usize;
    let mut only_ref = 0usize;

    for ix in 0..RES {
        let x = union_bb.min[0] + (ix as f64 + 0.5) * dx;
        for iy in 0..RES {
            let y = union_bb.min[1] + (iy as f64 + 0.5) * dy;
            for iz in 0..RES {
                let z = union_bb.min[2] + (iz as f64 + 0.5) * dz;
                let p = [x, y, z];
                let p_cand = inv_transform.transform_point(p);
                let in_cand = if let Some(tree) = &cand_tree {
                    point_inside_tree(tree, p_cand)
                } else {
                    candidate.csg.contains(p_cand)
                };
                let in_ref = if let Some(tree) = &ref_tree {
                    point_inside_tree(tree, p)
                } else {
                    reference.csg.contains(p)
                };
                match (in_cand, in_ref) {
                    (true, true) => both += 1,
                    (true, false) => only_cand += 1,
                    (false, true) => only_ref += 1,
                    (false, false) => {}
                }
            }
        }
    }

    let ref_cells = both + only_ref;
    let union_cells = both + only_cand + only_ref;
    let diff_cells = only_cand + only_ref;
    let sym_vol = box_vol * (diff_cells as f64 / total);
    let rel_err = if ref_cells == 0 {
        if diff_cells == 0 { 0.0 } else { 1.0 }
    } else {
        diff_cells as f64 / ref_cells as f64
    };
    let iou = if union_cells == 0 {
        0.0
    } else {
        both as f64 / union_cells as f64
    };

    VolumetricComparison {
        method: VolumetricMethod::LatticeOccupancy,
        candidate_volume_mm3: scaled_cand_vol,
        reference_volume_mm3: ref_vol,
        symmetric_difference_mm3: sym_vol,
        relative_volume_error: rel_err,
        volumetric_iou: iou,
    }
}

fn point_inside_tree(tree: &LbvhTree, point: [f64; 3]) -> bool {
    let hits = tree.cast_ray_all_hits(point, [1.0, 0.3713, 0.1937]);
    hits.len() % 2 == 1
}

fn transform_fingerprint(fp: &mut GeometricFingerprint, transform: &Mat4, scale_factor: f64) {
    fp.centroid_mm = transform.transform_point(fp.centroid_mm);
    if let Some(dir) = fp.normal_or_axis {
        let rot = transform.transform_dir(dir);
        if let Ok(unit) = normalize3(rot) {
            fp.normal_or_axis = Some(unit);
        }
    }
    if let Some([a, b]) = fp.axis_span_mm {
        fp.axis_span_mm = Some([transform.transform_point(a), transform.transform_point(b)]);
    }
    fp.area_or_length_mm *= scale_factor * scale_factor;
    if let Some(r) = &mut fp.radius_mm {
        *r *= scale_factor;
    }
}

fn build_candidate_rotations(
    cand_u: Mat3,
    ref_v: Mat3,
    cand_ratios: &[f64; 3],
    ref_ratios: &[f64; 3],
    ref_axes: &[[f64; 3]; 3],
) -> Vec<Mat3> {
    let near_degenerate = (cand_ratios[0] - cand_ratios[1]).abs() < 0.15
        || (cand_ratios[1] - cand_ratios[2]).abs() < 0.15
        || (ref_ratios[0] - ref_ratios[1]).abs() < 0.15
        || (ref_ratios[1] - ref_ratios[2]).abs() < 0.15;

    let mut rots = vec![Mat3::identity()];

    if near_degenerate {
        // Enumerate all 24 proper signed permutation matrices of the octahedral group.
        let perms = [
            [0usize, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        for perm in perms {
            for s0 in [-1.0_f64, 1.0] {
                for s1 in [-1.0_f64, 1.0] {
                    for s2 in [-1.0_f64, 1.0] {
                        let mut p = [[0.0; 3]; 3];
                        p[perm[0]][0] = s0;
                        p[perm[1]][1] = s1;
                        p[perm[2]][2] = s2;
                        let pm = Mat3::from_rows(p);
                        if pm.determinant() > 0.0 {
                            push_unique_rot(&mut rots, ref_v.mul_mat(pm).mul_mat(cand_u.transpose()));
                        }
                    }
                }
            }
        }
        // Add azimuthal spins around the unique principal axis for axisymmetric parts.
        let spin_axis = if (ref_ratios[1] - ref_ratios[2]).abs() < (ref_ratios[0] - ref_ratios[1]).abs() {
            ref_axes[0]
        } else {
            ref_axes[2]
        };
        let base_rots = rots.clone();
        for k in 1..8 {
            let ang = (k as f64) * std::f64::consts::TAU / 8.0;
            if let Ok(spin) = Mat3::from_axis_angle(spin_axis, ang) {
                for br in base_rots.iter().take(5) {
                    push_unique_rot(&mut rots, spin.mul_mat(*br));
                }
            }
        }
    } else {
        for [s0, s1, s2] in [
            [1.0, 1.0, 1.0],
            [1.0, -1.0, -1.0],
            [-1.0, 1.0, -1.0],
            [-1.0, -1.0, 1.0],
        ] {
            let diag = Mat3::from_rows([[s0, 0.0, 0.0], [0.0, s1, 0.0], [0.0, 0.0, s2]]);
            push_unique_rot(&mut rots, ref_v.mul_mat(diag).mul_mat(cand_u.transpose()));
        }
    }
    rots
}

fn push_unique_rot(rots: &mut Vec<Mat3>, r: Mat3) {
    if !rots.iter().any(|existing| {
        (0..3)
            .flat_map(|i| (0..3).map(move |j| (existing.m[i][j] - r.m[i][j]).abs()))
            .fold(0.0_f64, f64::max)
            < 1e-4
    }) {
        rots.push(r);
    }
}

fn compose_similarity_mat4(rot: Mat3, trans: [f64; 3], scale: f64) -> Mat4 {
    let r = rot.m;
    Mat4::from_rows([
        [r[0][0] * scale, r[0][1] * scale, r[0][2] * scale, trans[0]],
        [r[1][0] * scale, r[1][1] * scale, r[1][2] * scale, trans[1]],
        [r[2][0] * scale, r[2][1] * scale, r[2][2] * scale, trans[2]],
        [0.0, 0.0, 0.0, 1.0],
    ])
}

fn compute_rms_against_tree(
    pts: &[[f64; 3]],
    tree: &LbvhTree,
    rot: Mat3,
    trans: [f64; 3],
    scale: f64,
) -> f64 {
    if pts.is_empty() {
        return f64::INFINITY;
    }
    let mut sq_sum = 0.0_f64;
    let mut count = 0usize;
    for &p in pts {
        let moved = add3_local(rot.mul_vec(scale3(p, scale)), trans);
        if let Some(hit) = tree.closest_point(moved) {
            sq_sum += hit.distance_mm * hit.distance_mm;
            count += 1;
        }
    }
    if count == 0 {
        f64::INFINITY
    } else {
        (sq_sum / count as f64).sqrt()
    }
}

fn compute_surface_moments(tris: &[TriRef], solid: &SolidShape) -> ([f64; 3], [[f64; 3]; 3], f64) {
    let mut total_area = 0.0_f64;
    let mut weighted_c = [0.0_f64; 3];
    for tri in tris {
        let area = 0.5 * norm3_local(cross3(sub3(tri.b, tri.a), sub3(tri.c, tri.a)));
        if area.is_finite() && area > 0.0 {
            let c = [
                (tri.a[0] + tri.b[0] + tri.c[0]) / 3.0,
                (tri.a[1] + tri.b[1] + tri.c[1]) / 3.0,
                (tri.a[2] + tri.b[2] + tri.c[2]) / 3.0,
            ];
            total_area += area;
            for k in 0..3 {
                weighted_c[k] += area * c[k];
            }
        }
    }
    if total_area <= 1e-12 {
        let bb = solid.csg.bbox();
        let c = if bb.is_valid() {
            [
                0.5 * (bb.min[0] + bb.max[0]),
                0.5 * (bb.min[1] + bb.max[1]),
                0.5 * (bb.min[2] + bb.max[2]),
            ]
        } else {
            [0.0; 3]
        };
        return (c, [[0.0; 3]; 3], 0.0);
    }

    let centroid = scale3(weighted_c, 1.0 / total_area);
    let mut cov = [[0.0_f64; 3]; 3];
    for tri in tris {
        let area = 0.5 * norm3_local(cross3(sub3(tri.b, tri.a), sub3(tri.c, tri.a)));
        if !area.is_finite() || area <= 0.0 {
            continue;
        }
        let p = sub3(tri.a, centroid);
        let q = sub3(tri.b, centroid);
        let r = sub3(tri.c, centroid);
        let s = [p[0] + q[0] + r[0], p[1] + q[1] + r[1], p[2] + q[2] + r[2]];
        let w = area / 12.0;
        for i in 0..3 {
            for j in 0..3 {
                cov[i][j] += w * (p[i] * p[j] + q[i] * q[j] + r[i] * r[j] + s[i] * s[j]);
            }
        }
    }
    for row in &mut cov {
        for v in row.iter_mut() {
            *v /= total_area;
        }
    }
    (centroid, cov, total_area)
}

fn signed_mesh_volume(tris: &[TriRef]) -> f64 {
    let Some(first) = tris.first() else {
        return 0.0;
    };
    let origin = first.a;
    let sum6: f64 = tris
        .iter()
        .map(|tri| {
            let a = sub3(tri.a, origin);
            let b = sub3(tri.b, origin);
            let c = sub3(tri.c, origin);
            dot3(a, cross3(b, c))
        })
        .sum();
    (sum6 / 6.0).abs()
}

fn compute_principal_extents(
    tris: &[TriRef],
    centroid: [f64; 3],
    axes: [[f64; 3]; 3],
) -> [f64; 3] {
    if tris.is_empty() {
        return [0.0; 3];
    }
    let mut mins = [f64::INFINITY; 3];
    let mut maxs = [f64::NEG_INFINITY; 3];
    for tri in tris {
        for p in [tri.a, tri.b, tri.c] {
            let rel = sub3(p, centroid);
            for k in 0..3 {
                let proj = dot3(rel, axes[k]);
                mins[k] = mins[k].min(proj);
                maxs[k] = maxs[k].max(proj);
            }
        }
    }
    let mut extents = [
        (maxs[0] - mins[0]).max(0.0),
        (maxs[1] - mins[1]).max(0.0),
        (maxs[2] - mins[2]).max(0.0),
    ];
    extents.sort_by(|a, b| b.total_cmp(a));
    extents
}

fn sample_surface_points(tris: &[TriRef], count: usize) -> Vec<[f64; 3]> {
    if tris.is_empty() || count == 0 {
        return Vec::new();
    }
    let mut prefix = Vec::with_capacity(tris.len());
    let mut total_area = 0.0_f64;
    for tri in tris {
        let area = 0.5 * norm3_local(cross3(sub3(tri.b, tri.a), sub3(tri.c, tri.a)));
        total_area += if area.is_finite() && area > 0.0 {
            area
        } else {
            0.0
        };
        prefix.push(total_area);
    }
    if total_area <= 1e-12 {
        return tris
            .iter()
            .take(count)
            .map(|t| {
                [
                    (t.a[0] + t.b[0] + t.c[0]) / 3.0,
                    (t.a[1] + t.b[1] + t.c[1]) / 3.0,
                    (t.a[2] + t.b[2] + t.c[2]) / 3.0,
                ]
            })
            .collect();
    }

    let mut pts = Vec::with_capacity(count);
    for k in 0..count {
        let u = halton(k + 1, 2) * total_area;
        let idx = prefix.partition_point(|&cdf| cdf < u).min(tris.len() - 1);
        let tri = &tris[idx];
        let r1 = halton(k + 1, 3).sqrt();
        let r2 = halton(k + 1, 5);
        let w0 = 1.0 - r1;
        let w1 = r1 * (1.0 - r2);
        let w2 = r1 * r2;
        pts.push([
            w0 * tri.a[0] + w1 * tri.b[0] + w2 * tri.c[0],
            w0 * tri.a[1] + w1 * tri.b[1] + w2 * tri.c[1],
            w0 * tri.a[2] + w1 * tri.b[2] + w2 * tri.c[2],
        ]);
    }
    pts
}

fn compute_d2_histogram(tris: &[TriRef], radius_of_gyration: f64) -> Vec<f64> {
    let mut hist = vec![0.0_f64; D2_BINS];
    if tris.is_empty() || radius_of_gyration <= 1e-9 {
        return hist;
    }
    let pts = sample_surface_points(tris, D2_SAMPLE_COUNT);
    if pts.len() < 2 {
        return hist;
    }
    let mut total_pairs = 0usize;
    let step = (pts.len() / 32).max(1);
    for i in 0..pts.len() {
        for j in ((i + 1)..pts.len()).step_by(step) {
            let d = norm3_local(sub3(pts[i], pts[j])) / radius_of_gyration;
            let bin = ((d / D2_MAX_NORM_DIST) * (D2_BINS as f64))
                .floor()
                .clamp(0.0, (D2_BINS - 1) as f64) as usize;
            hist[bin] += 1.0;
            total_pairs += 1;
        }
    }
    if total_pairs > 0 {
        for v in &mut hist {
            *v /= total_pairs as f64;
        }
    }
    hist
}

fn compute_wl2_histogram(aag: &AttributedAdjacencyGraph) -> BTreeMap<u64, u32> {
    let total_area: f64 = aag.faces.iter().map(|f| f.area_mm2.max(0.0)).sum();
    let mut colors: Vec<u64> = aag
        .faces
        .iter()
        .map(|f| {
            let mut h = FNV_OFFSET_BASIS;
            h = fnv_mix_u64(h, surface_kind_slot(f.surface_kind) as u64 + 1);
            let deg = aag.incident_edges(f.id).len().min(31) as u64;
            h = fnv_mix_u64(h, deg);
            let inner = f.inner_loops.len().min(15) as u64;
            h = fnv_mix_u64(h, inner);
            let area_bucket = if total_area > 1e-12 {
                ((f.area_mm2.max(0.0) / total_area) * 16.0).round() as u64
            } else {
                0
            };
            fnv_mix_u64(h, area_bucket)
        })
        .collect();

    let mut hist: BTreeMap<u64, u32> = BTreeMap::new();
    for &c in &colors {
        *hist.entry(c).or_insert(0) += 1;
    }

    // Two WL neighborhood aggregation rounds for local structural discrimination.
    for _round in 0..2 {
        let mut next_colors = Vec::with_capacity(colors.len());
        for (idx, &self_color) in colors.iter().enumerate() {
            let mut nbr_tokens: Vec<u64> = aag
                .neighbors(FaceId(idx))
                .into_iter()
                .map(|(nid, edge)| {
                    let nc = colors.get(nid.0).copied().unwrap_or(0);
                    let ec = edge_convexity_slot(edge.convexity) as u64 + 1;
                    fnv_mix_u64(ec, nc)
                })
                .collect();
            nbr_tokens.sort_unstable();
            let mut h = fnv_mix_u64(FNV_OFFSET_BASIS, self_color);
            for tok in nbr_tokens {
                h = fnv_mix_u64(h, tok);
            }
            next_colors.push(h);
        }
        colors = next_colors;
        for &c in &colors {
            *hist.entry(c).or_insert(0) += 1;
        }
    }
    hist
}

fn fnv_mix_u64(mut hash: u64, value: u64) -> u64 {
    for b in value.to_le_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn surface_kind_slot(kind: AagSurfaceKind) -> usize {
    match kind {
        AagSurfaceKind::Plane => 0,
        AagSurfaceKind::Cylinder => 1,
        AagSurfaceKind::Cone => 2,
        AagSurfaceKind::Sphere => 3,
        AagSurfaceKind::Torus => 4,
        AagSurfaceKind::BSpline => 5,
        AagSurfaceKind::Mesh => 6,
        AagSurfaceKind::Other => 7,
    }
}

fn edge_convexity_slot(conv: EdgeConvexity) -> usize {
    match conv {
        EdgeConvexity::Convex => 0,
        EdgeConvexity::Concave => 1,
        EdgeConvexity::Smooth => 2,
        EdgeConvexity::NonManifold => 3,
        EdgeConvexity::Unknown => 4,
    }
}

fn histogram_intersection(a: &[f64], b: &[f64]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    a.iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.min(y).max(0.0))
        .sum::<f64>()
        .clamp(0.0, 1.0)
}

fn wl_histogram_cosine(a: &BTreeMap<u64, u32>, b: &BTreeMap<u64, u32>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut dot_val = 0.0_f64;
    let mut na = 0.0_f64;
    let mut nb = 0.0_f64;
    let keys: BTreeSet<u64> = a.keys().chain(b.keys()).copied().collect();
    for k in keys {
        let va = f64::from(a.get(&k).copied().unwrap_or(0));
        let vb = f64::from(b.get(&k).copied().unwrap_or(0));
        dot_val += va * vb;
        na += va * va;
        nb += vb * vb;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom <= 1e-12 {
        0.0
    } else {
        (dot_val / denom).clamp(0.0, 1.0)
    }
}

fn feature_signature_similarity(a: &FeatureSignature, b: &FeatureSignature) -> f64 {
    let base_sim = match (&a.base_kind, &b.base_kind) {
        (Some(x), Some(y)) if x == y => 1.0,
        (None, None) => 0.5,
        _ => 0.0,
    };
    let counts = [
        count_similarity(a.hole_count, b.hole_count),
        count_similarity(a.counterbore_count, b.counterbore_count),
        count_similarity(a.countersink_count, b.countersink_count),
        count_similarity(a.boss_count, b.boss_count),
        count_similarity(a.pocket_count, b.pocket_count),
        count_similarity(a.pattern_count, b.pattern_count),
    ];
    let count_avg = counts.into_iter().sum::<f64>() / counts.len() as f64;
    (0.35 * base_sim + 0.65 * count_avg).clamp(0.0, 1.0)
}

fn count_similarity(a: usize, b: usize) -> f64 {
    if a == b {
        1.0
    } else {
        a.min(b) as f64 / a.max(b) as f64
    }
}

fn ratio_similarity(a: f64, b: f64) -> f64 {
    if a <= 1e-12 && b <= 1e-12 {
        return 1.0;
    }
    let max_v = a.max(b);
    if max_v <= 1e-12 {
        return 0.0;
    }
    (a.min(b) / max_v).clamp(0.0, 1.0)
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

fn add3_local(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn norm3_local(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}
