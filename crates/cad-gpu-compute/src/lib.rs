//! LBVH interference, ray-beam DFM gate, exact Keep-Out intersection, and WGSL compute kernel modules.

#![forbid(unsafe_code)]

pub mod backend;
pub mod deviation;
pub mod dfm_gate;
pub mod dfm_raybeam;
pub mod interference;
pub mod keepout;
pub mod lbvh;
pub mod morton;
pub mod roi;
pub mod shaders;
pub mod tlas_blas;
pub mod voxel_fea;
#[cfg(feature = "wgpu-compute")]
pub mod wgpu_runner;

pub use backend::{GpuComputeBackend, GpuComputeError, ResidentCacheStats};
pub use deviation::{
    DeviationConfig, DeviationReport, DeviationSamplePoint, FaceDeviationMetrics,
    analyze_mesh_deviation, analyze_mesh_deviation_with_backend,
};
pub use dfm_gate::{
    DfmAnalysisRequest, DfmGateSummary, DfmRepairHint, DfmRepairKind, run_dfm_gate,
    run_dfm_gate_with_backend,
};
pub use dfm_raybeam::{
    DfmConfig, DfmReport, DfmViolationKind, FaceDfmMetrics, evaluate_raybeam_dfm,
    evaluate_rolling_sphere_dfm,
};
pub use interference::{
    InterferencePair, InterferenceReport, broadphase_candidate_pairs_with_margin,
    check_assembly_interference,
};
pub use keepout::{
    KeepOutReport, KeepOutShape, KeepOutViolation, KeepOutZone, check_keepout_zones,
    detect_mesh_interference_pairs,
};
pub use lbvh::{Aabb3, ClosestPointHit, GpuLbvhNode, LbvhTree, RayHit, TriRef};
pub use morton::morton_3d;
pub use roi::{Df32, Df32Vec3, RoiAnchor, two_prod, two_sum};
pub use shaders::{
    DF32_WGSL_LIB, LBVH_BROADPHASE_WGSL, MORTON_WGSL, RAYBEAM_DFM_WGSL, SURFACE_DEVIATION_WGSL,
    VOXEL_FEA_WGSL,
};
pub use tlas_blas::{BlasPrototype, TlasInstance, TlasScene};
pub use voxel_fea::{
    FeaGateVerdict, FeaMaterial, FeaRegion, FixedConstraint, ForceLoad, VoxelDisplacementField,
    VoxelFeaConfig, VoxelFeaReport, VoxelGrid, solve_mesh_voxel_fea, solve_mesh_voxel_fea_auto,
    solve_voxel_fea, voxelize_mesh, voxelize_mesh_with_max_voxels,
};
