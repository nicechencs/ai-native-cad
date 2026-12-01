//! Stateful CAD document runtime.
//!
//! One process hosts a [`DocumentSession`] over a SQLite `.aicad` file.
//! Desktop and headless hosts share this crate. Geometry, patches, and history
//! stay in `cad-api`, `cad-container`, `cad-evaluator`, and `cad-kcl-bridge`.
//!
//! [`DocumentSession::export_artifact`] exports native IGES and mesh-based
//! URDF and OpenUSD simulation assets. Mass properties integrate the closed
//! export mesh in SI units. Simulation joints describe the evaluated rest pose.

#![forbid(unsafe_code)]

pub mod ai_geometry_queries;
mod atomic_write;
mod cadpack_roi;
mod discovery;
mod error;
pub mod geom_worker;
mod l3_dfm;
mod l3_fea;
pub mod local_server;
mod render_export;
mod sandbox;
pub mod scheduler;
mod session;
mod session_eval;
mod session_export;
mod session_history;
mod session_verify;
mod types;

pub use ai_geometry_queries::{
    ClearMountingRegion, MatingInterfaceSummary, ParetoBranchInput, ParetoRankedBranch,
    query_clear_mounting_regions, query_mating_interfaces, rank_pareto_branches,
};
pub use atomic_write::write_file_atomic;
pub use cadpack_roi::{inspect_cadpack_roi_digest, load_cadpack_index};

pub use discovery::{
    DISCOVERY_PROTOCOL_VERSION, PublishedDiscovery, RUNTIME_DISCOVERY_FILE, RuntimeDiscoveryInfo,
    cleanup_runtime_discovery, default_ipc_endpoint, discovery_pid_is_stale,
    publish_runtime_discovery, read_runtime_discovery, sha256_file_streaming, sha256_hex,
    write_runtime_discovery,
};
pub use error::RuntimeError;
pub use geom_worker::{
    GeomWorkerClient, GeomWorkerLaunchConfig, GeomWorkerRequest, GeomWorkerResponse,
    WorkerRequestEnvelope, run_geom_worker_stdio,
};
pub use l3_fea::{
    FeaGateSummaryPayload, FeaRepairHint, L3FeaEvaluation, StructuralFeaContract, evaluate_l3_fea,
    evaluate_l3_fea_triangles, resolve_fea_material,
};
pub use local_server::{CadLocalServer, CadLocalServerHandle};
pub use render_export::{
    RenderPaths, RenderRequest, RenderedSemantic, RenderedSemanticEntry, RenderedView,
    render_availability_diagnostic, render_views_in_memory,
};
pub use sandbox::resolve_in_workspace;
pub use scheduler::{ComputeScheduler, JobError, Priority, SchedulerStats};
pub use session::{
    DocumentRuntime, DocumentSession, encode_solid_3mf, fast_verification_passes,
    sanitize_branch_component,
};
pub use session_export::{
    SessionDrawingExportOptions, SessionDrawingExportResult, auto_draft_session_drawing,
    canonical_gbt_drawing_format, export_auto_drawing_artifact, refresh_session_drawing,
};
pub use types::{
    Actor, BBoxDelta, BranchDiff, BranchTarget, BranchVerificationOutcome, CameraPose, CancelToken,
    CommitIfPassOutcome, ExecOutcome, ExportArtifactReport, HistoryDirection, HistoryOutcome,
    LiveAttachApprovalGrant, LiveAttachApprovalRequest, LiveAttachOperation, MetricDelta,
    RuntimeMode, SessionContext, SolidDigest, VerificationProfile, ViewportContext,
};

pub use cad_api::{CanonicalGraph, ChangeSummary, NodeId, NodeRecoveryHint, SemanticCommand};
pub use cad_container::{BranchInfo, BranchPurpose, BranchStatus, KernelFingerprint};
pub use cad_evaluator::{CoordFrame3D, EvaluatedCurve3D};
pub use cad_ir::KernelIdentity;
pub use cad_kernel_occt::{
    GeometryKernel, NON_AUTHORITATIVE_STEP_REJECT_MESSAGE, StepExportOutcome, StepExportPolicy,
    check_step_export_policy, export_step_with_policy, is_authoritative_step_solid,
};
