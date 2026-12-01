//! Pluggable GPU / CPU LBVH compute backend selection.
//!
//! [`GpuComputeBackend::auto`] selects a WebGPU compute context when built with
//! the `wgpu-compute` feature and an adapter is available, and falls back
//! deterministically to the CPU LBVH reference implementation in headless CI.

use std::sync::OnceLock;

use crate::deviation::{DeviationConfig, DeviationReport, analyze_mesh_deviation_cpu};
#[cfg(feature = "wgpu-compute")]
use crate::deviation::analyze_mesh_deviation_gpu;
use crate::dfm_gate::{DfmAnalysisRequest, DfmGateSummary, run_dfm_gate_with_backend, run_gate};
use crate::dfm_raybeam::{DfmConfig, DfmReport, evaluate_raybeam_dfm, evaluate_rolling_sphere_dfm};
use crate::interference::InterferenceReport;
#[cfg(feature = "wgpu-compute")]
use crate::interference::check_interference_candidates;
use crate::keepout::{
    KeepOutReport, KeepOutZone, check_keepout_zones, detect_mesh_interference_pairs,
};
#[cfg(feature = "wgpu-compute")]
use crate::keepout::{append_containment_interference, evaluate_keepout_candidates};
#[cfg(feature = "wgpu-compute")]
use crate::lbvh::Aabb3;
use crate::lbvh::{RayHit, TriRef};
use crate::morton::morton_3d;
#[cfg(feature = "wgpu-compute")]
use crate::roi::RoiAnchor;
use crate::tlas_blas::TlasScene;
#[cfg(feature = "wgpu-compute")]
use crate::voxel_fea::solve_prepared_voxel_fea_cpu;
use crate::voxel_fea::{VoxelFeaConfig, VoxelFeaReport, VoxelGrid, solve_voxel_fea_cpu};

#[derive(Debug, thiserror::Error)]
pub enum GpuComputeError {
    #[error("no compatible WebGPU adapter")]
    NoAdapter,
    #[cfg(feature = "wgpu-compute")]
    #[error("could not create WebGPU device: {0}")]
    Device(#[from] wgpu::RequestDeviceError),
    #[cfg(feature = "wgpu-compute")]
    #[error("could not compile WebGPU compute pipelines: {0}")]
    Pipeline(#[source] wgpu::Error),
    #[cfg(feature = "wgpu-compute")]
    #[error("could not map the WebGPU readback buffer: {0}")]
    Map(#[from] wgpu::BufferAsyncError),
    #[error("WebGPU readback callback dropped")]
    ReadbackDropped,
    #[error("input exceeds WebGPU buffer or dispatch limits")]
    WorkloadLimit,
    #[error("DFM geometry is outside the GPU kernel's numeric range")]
    DfmGeometryRange,
}

/// Current resident GPU allocation and cumulative cache counters for one context.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResidentCacheStats {
    pub entries: usize,
    pub resident_bytes: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

/// Active compute backend for Morton LBVH, ray-beam DFM, broad-phase, and voxel FEA workloads.
#[derive(Debug)]
pub enum GpuComputeBackend {
    #[cfg(feature = "wgpu-compute")]
    Wgpu(crate::wgpu_runner::GpuComputeContext),
    CpuFallback,
}

impl GpuComputeBackend {
    /// Auto-selects a WebGPU adapter when `wgpu-compute` is compiled in and an
    /// adapter is available; otherwise returns [`Self::CpuFallback`].
    #[must_use]
    pub fn auto() -> Self {
        #[cfg(feature = "wgpu-compute")]
        {
            Self::from_context_result(crate::wgpu_runner::GpuComputeContext::try_new())
        }
        #[cfg(not(feature = "wgpu-compute"))]
        {
            Self::CpuFallback
        }
    }

    /// Process-wide cached auto-selected backend to avoid repeated adapter probing.
    #[must_use]
    pub fn shared_auto() -> &'static Self {
        static SHARED: OnceLock<GpuComputeBackend> = OnceLock::new();
        SHARED.get_or_init(Self::auto)
    }

    /// Explicit deterministic CPU LBVH backend.
    #[must_use]
    pub const fn cpu_fallback() -> Self {
        Self::CpuFallback
    }

    /// Machine-readable identifier of the active backend (`"wgpu"` or `"cpu-lbvh"`).
    #[must_use]
    pub fn backend_name(&self) -> &'static str {
        match self {
            #[cfg(feature = "wgpu-compute")]
            Self::Wgpu(_) => "wgpu",
            Self::CpuFallback => "cpu-lbvh",
        }
    }

    /// Returns true when backed by a live WebGPU compute context.
    #[must_use]
    pub fn is_gpu(&self) -> bool {
        match self {
            #[cfg(feature = "wgpu-compute")]
            Self::Wgpu(_) => true,
            Self::CpuFallback => false,
        }
    }

    /// Returns sorted instance AABB pairs. WebGPU supplies conservative
    /// candidates. The host checks them in `f64` and handles GPU page overflow.
    pub fn tlas_broadphase_pairs(
        &self,
        scene: &TlasScene,
        clearance_mm: f64,
    ) -> Result<Vec<(u32, u32)>, GpuComputeError> {
        #[cfg(feature = "wgpu-compute")]
        if let Self::Wgpu(context) = self {
            context.retain_scene_prototypes(scene);
            match context.tlas_broadphase_pairs(scene, clearance_mm) {
                Err(GpuComputeError::WorkloadLimit | GpuComputeError::DfmGeometryRange) => {}
                result => return result,
            }
        }
        Ok(scene.broadphase_instance_pairs(clearance_mm))
    }

    /// Casts the closest-hit ray with the scene's `f64` TLAS and BLAS traversal.
    /// A WebGPU context also keeps the scene's local prototypes resident.
    pub fn tlas_raycast(
        &self,
        scene: &TlasScene,
        origin: [f64; 3],
        dir: [f64; 3],
    ) -> Result<Option<RayHit>, GpuComputeError> {
        #[cfg(feature = "wgpu-compute")]
        if let Self::Wgpu(context) = self {
            context.retain_scene_prototypes(scene);
        }
        Ok(scene.raycast_closest(origin, dir))
    }

    /// Returns a consistent cache snapshot, or all zeros for CPU fallback.
    pub fn resident_cache_stats(&self) -> ResidentCacheStats {
        match self {
            #[cfg(feature = "wgpu-compute")]
            Self::Wgpu(context) => context.resident_cache_stats(),
            Self::CpuFallback => ResidentCacheStats::default(),
        }
    }

    pub fn compute_morton_codes(
        &self,
        centroids: &[[f32; 3]],
        scene_min: [f32; 3],
        scene_max: [f32; 3],
    ) -> Result<Vec<u32>, GpuComputeError> {
        match self {
            #[cfg(feature = "wgpu-compute")]
            Self::Wgpu(context) => context.compute_morton_codes(centroids, scene_min, scene_max),
            Self::CpuFallback => {
                let min = scene_min.map(f64::from);
                let max = scene_max.map(f64::from);
                Ok(centroids
                    .iter()
                    .map(|point| {
                        let [x, y, z] = point.map(f64::from);
                        morton_3d(x, y, z, min, max)
                    })
                    .collect())
            }
        }
    }

    /// Reports DFM metrics using the available backend. Oversized geometry or
    /// geometry outside the GPU kernel's numeric range falls back to the CPU reference.
    pub fn analyze_dfm_raybeams(
        &self,
        triangles: &[TriRef],
        config: &DfmConfig,
    ) -> Result<DfmReport, GpuComputeError> {
        self.analyze_dfm(triangles, config, false)
    }

    /// Measures rolling-sphere wall thickness and checks both mold pull directions.
    pub fn analyze_rolling_sphere_dfm(
        &self,
        triangles: &[TriRef],
        config: &DfmConfig,
    ) -> Result<DfmReport, GpuComputeError> {
        self.analyze_dfm(triangles, config, true)
    }

    fn analyze_dfm(
        &self,
        triangles: &[TriRef],
        config: &DfmConfig,
        two_mold_halves: bool,
    ) -> Result<DfmReport, GpuComputeError> {
        #[cfg(feature = "wgpu-compute")]
        if let Self::Wgpu(context) = self {
            let result = if two_mold_halves {
                context.analyze_rolling_sphere_dfm(triangles, config)
            } else {
                context.analyze_dfm_raybeams(triangles, config)
            };
            match result {
                Err(
                    error @ (GpuComputeError::WorkloadLimit | GpuComputeError::DfmGeometryRange),
                ) => {
                    crate::wgpu_runner::warn_gpu_fallback(
                        if two_mold_halves {
                            "analyze_rolling_sphere_dfm"
                        } else {
                            "analyze_dfm_raybeams"
                        },
                        crate::wgpu_runner::gpu_error_type(&error),
                        format!(
                            "GPU DFM dispatch fell back to CPU reference ({error}; triangles={})",
                            triangles.len()
                        ),
                    );
                }
                result => return result,
            }
        }
        Ok(if two_mold_halves {
            evaluate_rolling_sphere_dfm(triangles, config)
        } else {
            evaluate_raybeam_dfm(triangles, config)
        })
    }

    /// Runs exact ROI-rebased Keep-Out zone intersection checks, accelerating
    /// broad-phase candidate filtering on WebGPU when active.
    #[must_use]
    pub fn check_keepout(&self, triangles: &[TriRef], zones: &[KeepOutZone]) -> KeepOutReport {
        #[cfg(feature = "wgpu-compute")]
        if let Self::Wgpu(context) = self {
            if triangles.is_empty() || zones.is_empty() {
                return KeepOutReport::default();
            }
            let zone_aabbs: Vec<Aabb3> = zones.iter().filter_map(KeepOutZone::aabb).collect();
            let anchor = RoiAnchor::from_triangles_and_aabbs(triangles, &zone_aabbs);
            let local_tris = anchor.rebase_triangles(triangles);
            let local_zones: Vec<(usize, KeepOutZone, Aabb3)> = zones
                .iter()
                .enumerate()
                .filter_map(|(idx, zone)| {
                    let local_zone = zone.rebase(&anchor);
                    let local_aabb = local_zone.aabb()?;
                    Some((idx, local_zone, local_aabb))
                })
                .collect();
            let queries: Vec<crate::wgpu_runner::BroadphaseQuery> = local_zones
                .iter()
                .enumerate()
                .map(|(dense_idx, (_, _, bounds_local))| crate::wgpu_runner::BroadphaseQuery {
                    bounds_local: *bounds_local,
                    instance_id: 0,
                    face_slot_id: dense_idx as u32,
                    item_id: dense_idx as u32,
                })
                .collect();
            match context.broadphase_candidate_pairs_with_target_group(
                &queries,
                &local_tris,
                Some(1),
                &anchor,
                0.0,
            ) {
                Ok(pairs) => {
                    let mut zone_candidates = vec![Vec::new(); local_zones.len()];
                    for pair in pairs {
                        if let Some(bucket) = zone_candidates.get_mut(pair[0] as usize) {
                            bucket.push(pair[1] as usize);
                        }
                    }
                    return evaluate_keepout_candidates(
                        &anchor,
                        &local_tris,
                        zones,
                        &local_zones,
                        &zone_candidates,
                        None,
                    );
                }
                Err(error) => {
                    crate::wgpu_runner::warn_gpu_fallback(
                        "check_keepout",
                        crate::wgpu_runner::gpu_error_type(&error),
                        format!("GPU broadphase keep-out fell back to CPU ({error})"),
                    );
                }
            }
        }
        check_keepout_zones(triangles, zones)
    }

    /// Runs exact ROI-rebased multi-body interference and containment checks,
    /// accelerating broad-phase candidate filtering on WebGPU when active.
    #[must_use]
    pub fn check_interference(
        &self,
        triangles: &[TriRef],
        min_clearance_mm: f64,
    ) -> InterferenceReport {
        #[cfg(feature = "wgpu-compute")]
        if let Self::Wgpu(context) = self {
            if triangles.is_empty() {
                return InterferenceReport::default();
            }
            let clearance = min_clearance_mm.max(0.0);
            let anchor = RoiAnchor::from_triangles(triangles);
            let local_tris = anchor.rebase_triangles(triangles);
            let queries: Vec<crate::wgpu_runner::BroadphaseQuery> = local_tris
                .iter()
                .enumerate()
                .map(|(idx, tri)| crate::wgpu_runner::BroadphaseQuery {
                    bounds_local: tri.aabb(),
                    instance_id: tri.instance_id,
                    face_slot_id: tri.face_slot_id,
                    item_id: idx as u32,
                })
                .collect();
            match context.broadphase_candidate_pairs(&queries, &local_tris, &anchor, clearance) {
                Ok(candidates) => {
                    let surface_report =
                        check_interference_candidates(&local_tris, &candidates, clearance);
                    return append_containment_interference(&local_tris, surface_report);
                }
                Err(error) => {
                    crate::wgpu_runner::warn_gpu_fallback(
                        "check_interference",
                        crate::wgpu_runner::gpu_error_type(&error),
                        format!("GPU broadphase interference fell back to CPU ({error})"),
                    );
                }
            }
        }
        detect_mesh_interference_pairs(triangles, min_clearance_mm)
    }

    /// Runs the 3D matrix-free H8 voxel FEA solver, dispatching onto WebGPU when
    /// active and `active_dof_count >= 300` with `f64` residual verification / fallback.
    #[must_use]
    pub fn solve_voxel_fea(&self, grid: &VoxelGrid, config: &VoxelFeaConfig) -> VoxelFeaReport {
        #[cfg(feature = "wgpu-compute")]
        if let Self::Wgpu(context) = self {
            let prepared = match crate::voxel_fea::prepare_voxel_fea(grid, config) {
                Ok(p) => p,
                Err(report) => return *report,
            };
            if prepared.active_dof_count < crate::wgpu_runner::GPU_VOXEL_FEA_MIN_DOFS {
                return solve_prepared_voxel_fea_cpu(&prepared, config, None, 0);
            }
            match context.solve_voxel_fea_prepared(&prepared, config) {
                Ok(report) => return report,
                Err(error) => {
                    crate::wgpu_runner::warn_gpu_fallback(
                        "solve_voxel_fea",
                        crate::wgpu_runner::gpu_error_type(&error),
                        format!("GPU voxel FEA fell back to CPU ({error})"),
                    );
                    return solve_prepared_voxel_fea_cpu(&prepared, config, None, 0);
                }
            }
        }
        solve_voxel_fea_cpu(grid, config)
    }

    /// Evaluates the full L3 DFM + Keep-Out + Interference gate and produces
    /// structured machine-readable repair hints.
    #[must_use]
    pub fn evaluate_dfm_gate(&self, request: &DfmAnalysisRequest) -> DfmGateSummary {
        run_dfm_gate_with_backend(self, request)
    }

    /// Runs the DFM gate with rolling-sphere thickness and two-half mold draft.
    #[must_use]
    pub fn evaluate_rolling_sphere_dfm_gate(&self, request: &DfmAnalysisRequest) -> DfmGateSummary {
        run_gate(self, request, true)
    }

    /// Computes bidirectional surface deviation between two triangle sets,
    /// dispatching to WebGPU when active and falling back to multi-core CPU LBVH.
    pub fn analyze_mesh_deviation(
        &self,
        source: &[TriRef],
        target: &[TriRef],
        config: &DeviationConfig,
    ) -> Result<DeviationReport, GpuComputeError> {
        #[cfg(feature = "wgpu-compute")]
        if let Self::Wgpu(context) = self {
            match analyze_mesh_deviation_gpu(context, source, target, config) {
                Err(
                    error @ (GpuComputeError::WorkloadLimit | GpuComputeError::DfmGeometryRange),
                ) => {
                    crate::wgpu_runner::warn_gpu_fallback(
                        "analyze_mesh_deviation",
                        crate::wgpu_runner::gpu_error_type(&error),
                        format!(
                            "GPU surface deviation fell back to CPU reference ({error}; src={}, tgt={})",
                            source.len(),
                            target.len()
                        ),
                    );
                }
                result => return result,
            }
        }
        Ok(analyze_mesh_deviation_cpu(source, target, config))
    }
}
