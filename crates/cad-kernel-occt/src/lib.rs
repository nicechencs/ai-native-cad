pub mod brep_gen;
pub mod brep_kernel;
pub mod csg;
pub mod freeform;
pub mod geomd_client;
pub mod history;
pub mod hlr;
#[cfg(feature = "occt-ffi")]
pub mod occt_ffi;
#[cfg(feature = "occt-ffi")]
pub mod occt_kernel;
mod step_geometry;
pub mod step_policy;
pub mod step_writer;
mod symmetric_difference;
#[cfg(feature = "occt-ffi")]
pub mod topology;
pub mod types;
pub mod xcaf;

pub use brep_gen::*;
pub use brep_kernel::{
    BRepKernelMetadata, IBRepKernel, KernelCapabilities, KernelProviderKind, default_brep_kernel,
};
pub use csg::*;
#[cfg(feature = "occt-ffi")]
pub use occt_ffi::DressUpKind;
#[cfg(feature = "occt-ffi")]
pub use occt_kernel::OcctKernel;
pub use freeform::{
    BsplineLoftSpec, DraftFacesSpec, QuadGridSurfaceSpec, VariableFilletSpec,
    draft_solid_faces, draft_solid_selected_faces, make_bspline_loft,
    quad_grid_to_bspline_solid, variable_fillet_solid,
};
pub use geomd_client::{
    CAD_GEOMD_BIN_ENV, GEOMD_MAX_FRAME_BYTES, GEOMD_PROTOCOL_MAGIC, GeomdBooleanOp,
    GeomdCapabilities, GeomdClient, GeomdClientConfig, GeomdError, GeomdKernelPreference,
    GeomdMeshResponse, GeomdPingResponse, GeomdShapeResponse, GeomdShutdownResponse,
    GeomdTessellationParams, decode_frame, encode_frame, locate_geomd_binary, read_frame,
    write_frame,
};
pub use history::{ExactDistanceExtrema, KernelFaceHistory, ProfileFrame3D};
pub use step_policy::{
    NON_AUTHORITATIVE_STEP_REJECT_MESSAGE, StepExportOutcome, StepExportPolicy,
    check_step_export_policy, export_step_with_policy, is_authoritative_step_solid,
};
pub use step_writer::{
    AUTHORITATIVE_KERNEL_REQUIRED_CODE, NON_AUTHORITATIVE_STEP_MARKER, StepExportAuthority,
    StepExportOutput, export_step_ap242, try_export_authoritative_step_ap242,
    try_export_step_ap242, try_export_step_ap242_with_authority,
};
pub use symmetric_difference::{SymmetricDifference, measure_symmetric_difference};
pub use types::curve_sweep::SweepSpine3D;
pub use types::*;
pub use xcaf::{
    XcafAssemblyNode, XcafPmiItem, XcafStats, XcafStepMetadata, import_step_xcaf_metadata,
    parse_xcaf_metadata_json, try_export_solid_step_xcaf,
};

use cad_syntax::Span;
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

/// Sweep a polygon using the analytic fallback.
pub fn sweep_profile_along_curve(
    profile_2d: &[[f64; 2]],
    spine: &SweepSpine3D,
    keep_normal: bool,
    span: Span,
) -> Result<SolidShape, String> {
    brep_gen::sweep_profile_along_curve(profile_2d, &spine.sampled()?, keep_normal, span)
}

/// Sweep a framed multi-loop profile using the analytic fallback.
pub fn sweep_curve_profile_loops_analytic(
    frame: ProfileFrame3D,
    loops: &[ProfileLoop2D],
    spine: &SweepSpine3D,
    keep_normal: bool,
    span: Span,
) -> Result<SolidShape, String> {
    brep_gen::sweep_curve_profile_loops_analytic(frame, loops, &spine.sampled()?, keep_normal, span)
}

/// Progress snapshot emitted by long-running OCCT native and B-Rep pipeline stages.
#[derive(Debug, Clone, Copy)]
pub struct OcctProgressEvent<'a> {
    pub stage: &'a str,
    pub detail: &'a str,
    /// Completion ratio in `[0.0, 1.0]`, or negative when progress is indeterminate.
    pub fraction: f64,
    pub current: i64,
    pub total: i64,
}

type RustProgressFn = unsafe fn(*mut c_void, OcctProgressEvent<'_>);

std::thread_local! {
    static RUST_PROGRESS_HOOK: std::cell::Cell<(Option<RustProgressFn>, *mut c_void)> =
        const { std::cell::Cell::new((None, std::ptr::null_mut())) };
}

/// Emits a progress update to the active [`with_occt_progress`] observer, if any.
pub fn emit_occt_progress(
    stage: &str,
    detail: &str,
    fraction: f64,
    current: i64,
    total: i64,
) {
    let (cb, user_data) = RUST_PROGRESS_HOOK.with(|cell| cell.get());
    if let Some(cb) = cb {
        let ev = OcctProgressEvent {
            stage,
            detail,
            fraction,
            current,
            total,
        };
        // SAFETY: `user_data` points to the live stack-pinned mutex inside `with_occt_progress`.
        unsafe { cb(user_data, ev) };
    }
}

/// Runs `f` on the current thread while routing both C++ OCCT bridge progress events
/// and Rust-side B-Rep stage updates into `on_progress`.
pub fn with_occt_progress<R, F, P>(on_progress: P, f: F) -> R
where
    P: FnMut(OcctProgressEvent<'_>) + Send,
    F: FnOnce() -> R,
{
    unsafe fn trampoline<P: FnMut(OcctProgressEvent<'_>)>(
        user_data: *mut c_void,
        ev: OcctProgressEvent<'_>,
    ) {
        // SAFETY: `user_data` is `&Mutex<P>` kept alive on the stack until `Drop` restores hooks.
        let lock = unsafe { &*(user_data as *const Mutex<P>) };
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Ok(mut cb) = lock.lock() {
                cb(ev);
            }
        }));
    }

    let state = Mutex::new(on_progress);
    let state_ptr = (&raw const state).cast::<c_void>().cast_mut();
    let prev_rust = RUST_PROGRESS_HOOK.with(|cell| cell.replace((Some(trampoline::<P>), state_ptr)));

    #[cfg(feature = "occt-ffi")]
    {
        unsafe extern "C" fn native_trampoline<P: FnMut(OcctProgressEvent<'_>)>(
            stage_utf8: *const std::ffi::c_char,
            detail_utf8: *const std::ffi::c_char,
            fraction: f64,
            current: i64,
            total: i64,
            user_data: *mut c_void,
        ) {
            if user_data.is_null() {
                return;
            }
            // SAFETY: caller C++ pointers are NUL-terminated for the duration of this synchronous callback.
            let stage = if stage_utf8.is_null() {
                ""
            } else {
                unsafe { std::ffi::CStr::from_ptr(stage_utf8) }
                    .to_str()
                    .unwrap_or("")
            };
            let detail = if detail_utf8.is_null() {
                ""
            } else {
                unsafe { std::ffi::CStr::from_ptr(detail_utf8) }
                    .to_str()
                    .unwrap_or("")
            };
            unsafe {
                trampoline::<P>(
                    user_data,
                    OcctProgressEvent {
                        stage,
                        detail,
                        fraction,
                        current,
                        total,
                    },
                );
            }
        }

        struct NativeGuard {
            prev_rust: (Option<RustProgressFn>, *mut c_void),
            prev_native_ptr: *mut c_void,
        }
        impl Drop for NativeGuard {
            fn drop(&mut self) {
                if self.prev_rust.0.is_some() {
                    occt_ffi::set_progress_bridge(Some(native_restore_shim), self.prev_native_ptr);
                } else {
                    occt_ffi::set_progress_bridge(None, std::ptr::null_mut());
                }
                RUST_PROGRESS_HOOK.with(|cell| cell.set(self.prev_rust));
            }
        }
        unsafe extern "C" fn native_restore_shim(
            stage_utf8: *const std::ffi::c_char,
            detail_utf8: *const std::ffi::c_char,
            fraction: f64,
            current: i64,
            total: i64,
            _user_data: *mut c_void,
        ) {
            let stage = if stage_utf8.is_null() {
                ""
            } else {
                unsafe { std::ffi::CStr::from_ptr(stage_utf8) }
                    .to_str()
                    .unwrap_or("")
            };
            let detail = if detail_utf8.is_null() {
                ""
            } else {
                unsafe { std::ffi::CStr::from_ptr(detail_utf8) }
                    .to_str()
                    .unwrap_or("")
            };
            emit_occt_progress(stage, detail, fraction, current, total);
        }

        let prev_native_ptr = prev_rust.1;
        occt_ffi::set_progress_bridge(Some(native_trampoline::<P>), state_ptr);
        let _guard = NativeGuard {
            prev_rust,
            prev_native_ptr,
        };
        f()
    }

    #[cfg(not(feature = "occt-ffi"))]
    {
        struct RustGuard((Option<RustProgressFn>, *mut c_void));
        impl Drop for RustGuard {
            fn drop(&mut self) {
                RUST_PROGRESS_HOOK.with(|cell| cell.set(self.0));
            }
        }
        let _guard = RustGuard(prev_rust);
        f()
    }
}

/// Runs a synchronous operation with a thread-scoped native OCCT cancellation flag.
/// Passing `None` temporarily clears the hook. Nested scopes restore it even during unwinding.
pub fn with_occt_cancel_flag<R>(
    flag: Option<&std::sync::atomic::AtomicBool>,
    f: impl FnOnce() -> R,
) -> R {
    with_occt_cancel_flags(flag.as_slice(), f)
}

/// Runs a synchronous OCCT operation that can be cancelled by any of the supplied flags.
pub fn with_occt_cancel_flags<R>(
    flags: &[&std::sync::atomic::AtomicBool],
    f: impl FnOnce() -> R,
) -> R {
    #[cfg(feature = "occt-ffi")]
    {
        occt_ffi::with_cancel_flags(flags, f)
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = flags;
        f()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum OcctImportFormat {
    Step = 1,
    Iges = 2,
    Brep = 3,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct OcctImportOptions {
    pub heal_geometry: i32,
    pub unify_same_domain: i32,
    pub sewing_tol_mm: f64,
    pub linear_deflection_mm: f64,
    pub angular_deflection_rad: f64,
}

impl Default for OcctImportOptions {
    fn default() -> Self {
        Self {
            heal_geometry: 0,
            unify_same_domain: 0,
            sewing_tol_mm: 1e-3,
            linear_deflection_mm: 0.05,
            angular_deflection_rad: 0.2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcctImportMetadata {
    pub unit_detected: String,
    pub is_watertight_solid: bool,
    pub open_shell_count: usize,
    pub component_count: usize,
}

/// Topological category of a recognized body returned by [`inspect_native_solids`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeSolidKind {
    ClosedSolid,
    OpenShell,
    FreeFaceGroup,
}

/// Exact B-Rep recognition summary for one solid, open shell, or free-face group.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NativeSolidSummary {
    pub solid_index: usize,
    pub component_index: Option<usize>,
    pub part_name: String,
    pub kind: NativeSolidKind,
    pub watertight: bool,
    pub valid_brep: bool,
    pub manifold: bool,
    pub face_count: usize,
    pub edge_count: usize,
    pub free_edge_count: usize,
    pub non_manifold_edge_count: usize,
    pub shell_count: usize,
    pub plane_faces: usize,
    pub cylinder_faces: usize,
    pub cone_faces: usize,
    pub sphere_faces: usize,
    pub torus_faces: usize,
    pub bspline_faces: usize,
    pub other_faces: usize,
    pub volume_mm3: f64,
    pub surface_area_mm2: f64,
    pub bbox_mm: BBox3,
}

/// Kind of interference between two assembly bodies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssemblyInterferenceKind {
    Overlap,
    ClearanceViolation,
}

/// Exact interference measurement for two zero-based assembly body indices.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AssemblyInterference {
    pub body_a: usize,
    pub body_b: usize,
    pub name_a: String,
    pub name_b: String,
    pub kind: AssemblyInterferenceKind,
    pub overlap_volume_mm3: f64,
    pub clearance_mm: f64,
}

/// Controls for [`repair_native_solids`] (matches C ABI `OcctRepairOptions`).
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct OcctRepairOptions {
    pub sewing_tol_mm: f64,
    pub max_tol_mm: f64,
    pub split_shared_faces: i32,
    pub fill_missing_faces: i32,
    pub convert_canonical: i32,
    pub unify_same_domain: i32,
}

impl Default for OcctRepairOptions {
    fn default() -> Self {
        Self {
            sewing_tol_mm: 0.01,
            max_tol_mm: 0.05,
            split_shared_faces: 1,
            fill_missing_faces: 1,
            convert_canonical: 1,
            unify_same_domain: 0,
        }
    }
}

/// Before/after topology diagnostics produced by [`repair_native_solids`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OcctRepairReport {
    pub solids_before: usize,
    pub solids_after: usize,
    pub open_shells_before: usize,
    pub open_shells_after: usize,
    pub free_faces_before: usize,
    pub free_faces_after: usize,
    pub free_edges_before: usize,
    pub free_edges_after: usize,
    pub non_manifold_edges_before: usize,
    pub non_manifold_edges_after: usize,
    pub duplicated_shared_faces: usize,
    pub synthesized_cap_faces: usize,
    pub canonical_faces_converted: usize,
    pub repaired_watertight: bool,
}

/// One standalone AP242 STEP artifact produced by splitting a multi-body or assembly B-Rep.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SplitStepArtifact {
    pub solid: NativeSolidSummary,
    pub file_name: String,
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum KernelError {
    #[error("the OCCT backend is unavailable; build with the occt-ffi feature")]
    BackendUnavailable,
    #[error("geometry contains an open or non-manifold shell")]
    OpenShell,
    #[error(
        "this boolean requires exact geometry; use STEP/BREP instead of a mesh or approximate feature"
    )]
    UnsupportedMixedBoolean,
    #[error("{0}")]
    OperationFailed(String),
}

/// Diagnostic captured on the calling thread immediately after an OCCT bridge failure.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[error("OCCT: {operation} failed (status {status_code}): {message}")]
pub struct OcctNativeError {
    pub operation: String,
    pub status_code: i32,
    pub message: String,
}

/// An operation error that preserves the native diagnostic when the bridge supplies one.
#[derive(Debug, thiserror::Error)]
pub enum KernelOperationError {
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error(transparent)]
    Native(#[from] OcctNativeError),
    #[error("{0}")]
    Unsupported(String),
}

impl From<KernelOperationError> for KernelError {
    fn from(error: KernelOperationError) -> Self {
        match error {
            KernelOperationError::Kernel(error) => error,
            KernelOperationError::Native(error) => Self::OperationFailed(error.to_string()),
            KernelOperationError::Unsupported(message) => Self::OperationFailed(message),
        }
    }
}

fn is_windows_abs_path(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn is_unix_abs_path(token: &str) -> bool {
    token.starts_with('/') && token.len() > 2 && token[1..].contains('/')
}

fn sanitize_native_message(message: &str) -> String {
    let scrubbed = message
        .split_whitespace()
        .map(|token| {
            let trimmed_start = token.trim_start_matches(['\'', '"', '(', '[']);
            let prefix_len = token.len() - trimmed_start.len();
            let prefix = &token[..prefix_len];
            let core = trimmed_start.trim_end_matches(['\'', '"', ')', ']', ',', ';', ':']);
            let suffix = &trimmed_start[core.len()..];
            if is_windows_abs_path(core) || is_unix_abs_path(core) {
                format!("{prefix}{}{suffix}", cad_observe::sanitize_path(core, None))
            } else {
                token.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    cad_observe::sanitize_message(&scrubbed)
}

#[cfg_attr(not(feature = "occt-ffi"), allow(dead_code))]
pub(crate) fn record_native_error(err: &OcctNativeError) {
    let message = sanitize_native_message(&err.message);
    tracing::error!(
        component = "cad-kernel-occt",
        operation = err.operation.as_str(),
        code = cad_observe::codes::R012_KERNEL_NATIVE,
        native_status = err.status_code,
        "{message}"
    );
}

/// The native shape is released when the last SolidShape clone owning it is dropped.
#[cfg(feature = "occt-ffi")]
pub use occt_ffi::OcctShapeGuard;

/// An uninhabited native handle when OCCT support was not compiled in.
#[cfg(not(feature = "occt-ffi"))]
#[derive(Debug)]
pub enum OcctShapeGuard {}

/// Import exactly the bytes supplied by the asset resolver, not a path to reopen.
pub fn import_occt_bytes(
    bytes: &[u8],
    format: OcctImportFormat,
    options: &OcctImportOptions,
    component: Option<&str>,
    allow_open_shell: bool,
    span: Span,
) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
    #[cfg(feature = "occt-ffi")]
    {
        occt_ffi::import_bytes(bytes, format, options, component, allow_open_shell, span)
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (bytes, format, options, component, allow_open_shell, span);
        Err(KernelError::BackendUnavailable)
    }
}

/// Import a verified exact-geometry file directly without copying large payloads
/// into a temporary buffer. Callers must pass a sandbox-verified file path.
pub fn import_occt_file(
    path: &std::path::Path,
    format: OcctImportFormat,
    options: &OcctImportOptions,
    component: Option<&str>,
    allow_open_shell: bool,
    span: Span,
) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
    #[cfg(feature = "occt-ffi")]
    {
        occt_ffi::import_file_direct(path, format, options, component, allow_open_shell, span)
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (path, format, options, component, allow_open_shell, span);
        Err(KernelError::BackendUnavailable)
    }
}

/// Import exact OCCT geometry from bytes without generating preview faces or edges.
pub fn import_occt_bytes_brep_only(
    bytes: &[u8],
    format: OcctImportFormat,
    options: &OcctImportOptions,
    component: Option<&str>,
    allow_open_shell: bool,
    span: Span,
) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
    #[cfg(feature = "occt-ffi")]
    {
        occt_ffi::import_bytes_with_mode(bytes, format, options, component, allow_open_shell, span, true)
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (bytes, format, options, component, allow_open_shell, span);
        Err(KernelError::BackendUnavailable)
    }
}

/// Import exact OCCT geometry directly from a sandbox-verified path without tessellating.
pub fn import_occt_file_brep_only(
    path: &std::path::Path,
    format: OcctImportFormat,
    options: &OcctImportOptions,
    component: Option<&str>,
    allow_open_shell: bool,
    span: Span,
) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
    #[cfg(feature = "occt-ffi")]
    {
        occt_ffi::import_file_direct_with_mode(
            path, format, options, component, allow_open_shell, span, true,
        )
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (path, format, options, component, allow_open_shell, span);
        Err(KernelError::BackendUnavailable)
    }
}

/// OCCT validity, shell topology, interference, and volume diagnostics.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BrepDiagnostics {
    pub default_valid: bool,
    pub exact_valid: bool,
    pub closed_shells: bool,
    pub manifold_edges: bool,
    pub open_shell_count: u32,
    /// CheckerSI can count boundary contacts between distinct solids.
    pub self_intersection_pairs: i32,
    pub has_solid_overlap: bool,
    pub measured_volume_mm3: f64,
    pub summary: String,
}

/// Inspect a native OCCT B-Rep, including shapes that fail its watertight check.
pub fn inspect_brep_diagnostics(shape: &SolidShape) -> Option<BrepDiagnostics> {
    #[cfg(feature = "occt-ffi")]
    {
        occt_ffi::inspect_brep_diagnostics(shape)
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = shape;
        None
    }
}

/// Enumerate exact B-Rep solids, open shells, and free-face groups on a native OCCT shape.
pub fn inspect_native_solids(shape: &SolidShape) -> Result<Vec<NativeSolidSummary>, KernelError> {
    #[cfg(feature = "occt-ffi")]
    if let KernelPayload::Occt(handle) = &shape.payload {
        return occt_ffi::inspect_solids(handle);
    } else {
        return Err(KernelError::OperationFailed(
            "solid recognition requires a native OCCT shape".into(),
        ));
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = shape;
        Err(KernelError::BackendUnavailable)
    }
}

/// Inspect a native OCCT shape for overlapping bodies and insufficient clearance.
/// A zero clearance threshold checks for overlap only.
pub fn inspect_assembly_interferences(
    shape: &SolidShape,
    min_clearance_mm: f64,
) -> Result<Vec<AssemblyInterference>, KernelError> {
    if !min_clearance_mm.is_finite() || min_clearance_mm < 0.0 {
        return Err(KernelError::OperationFailed(
            "minimum clearance must be finite and non-negative".into(),
        ));
    }
    #[cfg(feature = "occt-ffi")]
    if let KernelPayload::Occt(handle) = &shape.payload {
        occt_ffi::inspect_assembly_interferences(handle, min_clearance_mm)
    } else {
        Err(KernelError::OperationFailed(
            "assembly interference check requires a native OCCT shape".into(),
        ))
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = shape;
        Err(KernelError::BackendUnavailable)
    }
}

/// Repair open shells, shared-face missing faces between touching bodies, and loose
/// surfaces on a native OCCT shape, returning the repaired shape and diagnostic report.
pub fn repair_native_solids(
    shape: &SolidShape,
    options: &OcctRepairOptions,
    span: Span,
) -> Result<(SolidShape, OcctRepairReport), KernelError> {
    #[cfg(feature = "occt-ffi")]
    if let KernelPayload::Occt(handle) = &shape.payload {
        return occt_ffi::repair_solids(shape, handle, options, span);
    } else {
        return Err(KernelError::OperationFailed(
            "solid repair requires a native OCCT shape".into(),
        ));
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (shape, options, span);
        Err(KernelError::BackendUnavailable)
    }
}

/// Filter a native OCCT shape to retain only closed, valid, positive-volume watertight
/// solids, preserving component hierarchy and placements.
pub fn filter_watertight_native_solids(
    shape: &SolidShape,
    span: Span,
) -> Result<SolidShape, KernelError> {
    #[cfg(feature = "occt-ffi")]
    if let KernelPayload::Occt(handle) = &shape.payload {
        return occt_ffi::filter_watertight_solids(shape, handle, span);
    } else {
        return Err(KernelError::OperationFailed(
            "watertight filtering requires a native OCCT shape".into(),
        ));
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (shape, span);
        Err(KernelError::BackendUnavailable)
    }
}

/// Export a native OCCT shape directly to an AP242 STEP file on disk without
/// buffering the entire STEP document in memory.
pub fn export_native_step_to_path(
    shape: &SolidShape,
    path: &std::path::Path,
) -> Result<(), KernelError> {
    #[cfg(feature = "occt-ffi")]
    if let KernelPayload::Occt(handle) = &shape.payload {
        return handle.export_step_to_path(&shape.part_name, path);
    } else {
        return Err(KernelError::OperationFailed(
            "direct STEP export requires a native OCCT shape".into(),
        ));
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (shape, path);
        Err(KernelError::BackendUnavailable)
    }
}

/// Split a native OCCT multi-body or assembly shape into standalone world-placed
/// AP242 STEP files under `out_dir`, also returning the full recognized solid inventory
/// from the same single native topology pass.
pub fn split_native_solids_with_summary(
    shape: &SolidShape,
    out_dir: &std::path::Path,
    include_open: bool,
    max_bodies: Option<usize>,
) -> Result<(Vec<NativeSolidSummary>, Vec<SplitStepArtifact>), KernelError> {
    #[cfg(feature = "occt-ffi")]
    if let KernelPayload::Occt(handle) = &shape.payload {
        return occt_ffi::split_solids_to_steps(handle, out_dir, include_open, max_bodies);
    } else {
        return Err(KernelError::OperationFailed(
            "solid splitting requires a native OCCT shape".into(),
        ));
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (shape, out_dir, include_open, max_bodies);
        Err(KernelError::BackendUnavailable)
    }
}

/// Split a native OCCT multi-body or assembly shape into standalone world-placed
/// AP242 STEP files under `out_dir`.
pub fn split_native_solids_to_steps(
    shape: &SolidShape,
    out_dir: &std::path::Path,
    include_open: bool,
    max_bodies: Option<usize>,
) -> Result<Vec<SplitStepArtifact>, KernelError> {
    split_native_solids_with_summary(shape, out_dir, include_open, max_bodies)
        .map(|(_, artifacts)| artifacts)
}

/// Check candidate tessellation indices on the current solid and return their native
/// through-hole radii in the same order. Zero marks an unsupported face.
pub fn through_hole_radii(shape: &SolidShape, face_indices: &[usize]) -> Option<Vec<f64>> {
    #[cfg(feature = "occt-ffi")]
    if let KernelPayload::Occt(handle) = &shape.payload {
        return occt_ffi::through_hole_radii(handle, face_indices);
    }
    let _ = (shape, face_indices);
    None
}

/// Resize one full straight cylindrical through-hole on the supplied native solid.
/// `face_index` must belong to this revision's `faces` array; no analytic or mesh
/// fallback is provided. Positive deltas grow the hole radius.
pub fn try_offset_through_hole(
    shape: &SolidShape,
    face_index: usize,
    delta_mm: f64,
    span: Span,
) -> Result<SolidShape, KernelError> {
    if !delta_mm.is_finite() {
        return Err(KernelError::OperationFailed(
            "face::offset requires a finite delta".into(),
        ));
    }
    edit_through_hole(shape, face_index, ThroughHoleEdit::Offset(delta_mm), span)
}

/// Translate one full straight cylindrical through-hole perpendicular to its axis.
pub fn try_move_through_hole(
    shape: &SolidShape,
    face_index: usize,
    offset_mm: [f64; 3],
    span: Span,
) -> Result<SolidShape, KernelError> {
    if !offset_mm.iter().all(|value| value.is_finite()) {
        return Err(KernelError::OperationFailed(
            "face::move requires a finite offset".into(),
        ));
    }
    edit_through_hole(shape, face_index, ThroughHoleEdit::Move(offset_mm), span)
}

/// Fill one full straight cylindrical through-hole on the supplied native solid.
pub fn try_delete_through_hole(
    shape: &SolidShape,
    face_index: usize,
    span: Span,
) -> Result<SolidShape, KernelError> {
    edit_through_hole(shape, face_index, ThroughHoleEdit::Delete, span)
}

#[cfg_attr(not(feature = "occt-ffi"), allow(dead_code))]
#[derive(Clone, Copy)]
enum ThroughHoleEdit {
    Offset(f64),
    Move([f64; 3]),
    Delete,
}

impl ThroughHoleEdit {
    fn name(self) -> &'static str {
        match self {
            Self::Offset(_) => "face::offset",
            Self::Move(_) => "face::move",
            Self::Delete => "face::delete",
        }
    }
}

fn edit_through_hole(
    shape: &SolidShape,
    face_index: usize,
    edit: ThroughHoleEdit,
    span: Span,
) -> Result<SolidShape, KernelError> {
    if !matches!(shape.payload, KernelPayload::Occt(_)) {
        return Err(KernelError::OperationFailed(format!(
            "{} requires a native solid; analytic and mesh solids are unsupported",
            edit.name()
        )));
    }
    #[cfg(feature = "occt-ffi")]
    if let KernelPayload::Occt(handle) = &shape.payload {
        if handle.is_open_shell() {
            return Err(KernelError::OpenShell);
        }
        return occt_ffi::edit_through_hole(shape, handle, face_index, edit, span);
    }
    let _ = (face_index, span);
    Err(KernelError::BackendUnavailable)
}

/// Give a newly evaluated import a distinct topology owner without duplicating
/// immutable geometry from the shared asset cache.
pub fn scope_native_import_instance(shape: &mut SolidShape) {
    #[cfg(feature = "occt-ffi")]
    if let KernelPayload::Occt(handle) = &mut shape.payload {
        *handle = std::sync::Arc::new(handle.as_ref().clone());
    }
    #[cfg(not(feature = "occt-ffi"))]
    let _ = shape;
}

pub fn try_transform_solid(shape: &SolidShape, matrix: Mat4) -> Result<SolidShape, KernelError> {
    #[cfg(feature = "occt-ffi")]
    if let KernelPayload::Occt(handle) = &shape.payload {
        return occt_ffi::transform(shape, handle, matrix);
    }
    let mut out = brep_gen::transform_preview(shape, matrix);
    if out
        .faces
        .iter()
        .any(|face| face.discretization_deflection_mm() > 0.0)
    {
        // The largest absolute row sum of AᵀA bounds the squared stretch.
        let columns = [0, 1, 2].map(|i| [matrix.m[0][i], matrix.m[1][i], matrix.m[2][i]]);
        let scale = columns
            .iter()
            .map(|&a| {
                columns
                    .iter()
                    .map(|&b| cad_math::dot3(a, b).abs())
                    .sum::<f64>()
            })
            .fold(0.0, f64::max)
            .sqrt();
        for face in &mut out.faces {
            let bound = face.discretization_deflection_mm();
            if bound > 0.0 {
                face.set_discretization_deflection_mm(bound * scale);
            }
        }
    }
    Ok(out)
}

fn check_boolean_operands<'a>(
    items: impl IntoIterator<Item = &'a SolidShape>,
) -> Result<bool, KernelError> {
    let mut mesh = false;
    let mut native = false;
    for item in items {
        match &item.payload {
            KernelPayload::Analytic => {}
            KernelPayload::TriMesh => {
                if !item.csg.is_closed_mesh() {
                    return Err(KernelError::OpenShell);
                }
                mesh = true;
            }
            KernelPayload::Occt(handle) => {
                #[cfg(feature = "occt-ffi")]
                if handle.is_open_shell() {
                    return Err(KernelError::OpenShell);
                }
                #[cfg(not(feature = "occt-ffi"))]
                let _ = handle;
                native = true;
            }
        }
    }
    if mesh {
        Err(KernelError::UnsupportedMixedBoolean)
    } else {
        Ok(native)
    }
}

pub fn try_boolean_union(items: Vec<SolidShape>, name: &str) -> Result<SolidShape, KernelError> {
    AnalyticKernel::new().try_boolean_union(items, name)
}

pub fn try_boolean_subtract(
    base: SolidShape,
    tools: Vec<SolidShape>,
) -> Result<SolidShape, KernelError> {
    AnalyticKernel::new().try_boolean_subtract(base, tools)
}

/// Exact intersection. There was no legacy analytic intersection operator.
pub fn try_boolean_intersect(
    base: SolidShape,
    tool: SolidShape,
) -> Result<SolidShape, KernelError> {
    try_boolean_intersect_detailed(base, tool).map_err(Into::into)
}

/// Exact intersection with the native diagnostic preserved on failure.
pub fn try_boolean_intersect_detailed(
    base: SolidShape,
    tool: SolidShape,
) -> Result<SolidShape, KernelOperationError> {
    check_boolean_operands([&base, &tool])?;
    #[cfg(feature = "occt-ffi")]
    return occt_ffi::boolean_intersect(base, tool);
    #[cfg(not(feature = "occt-ffi"))]
    Err(KernelError::BackendUnavailable.into())
}

/// A violation measured on exact OCCT B-Rep geometry (millimetre units).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InterferenceViolation {
    Overlap { volume_mm3: f64 },
    Clearance { distance_mm: f64 },
}

/// Check two closed solids in their supplied coordinates. A positive common
/// volume above 1e-4 mm³ takes precedence over insufficient clearance, which
/// is a minimum distance strictly below `min_clearance_mm - 1e-4` mm.
/// `Ok(None)` means the exact check passed; no approximate fallback is used.
pub fn check_interference(
    a: &SolidShape,
    b: &SolidShape,
    min_clearance_mm: f64,
) -> Result<Option<InterferenceViolation>, KernelError> {
    if !min_clearance_mm.is_finite() || min_clearance_mm < 0.0 {
        return Err(KernelError::OperationFailed(
            "minimum clearance must be a finite, nonnegative length".into(),
        ));
    }
    check_exact_operand(a)?;
    check_exact_operand(b)?;
    #[cfg(feature = "occt-ffi")]
    return occt_ffi::check_interference(a, b, min_clearance_mm);
    #[cfg(not(feature = "occt-ffi"))]
    Err(KernelError::BackendUnavailable)
}

fn check_exact_operand(solid: &SolidShape) -> Result<(), KernelError> {
    match &solid.payload {
        KernelPayload::TriMesh => Err(KernelError::UnsupportedMixedBoolean),
        KernelPayload::Analytic if !solid.exact_brep || !is_liftable_exact_csg(&solid.csg) => {
            Err(KernelError::UnsupportedMixedBoolean)
        }
        _ => Ok(()),
    }
}

fn is_liftable_exact_csg(csg: &CsgNode) -> bool {
    match csg {
        CsgNode::Mesh { .. } | CsgNode::Occt { .. } | CsgNode::ChamferedBox { .. } => false,
        CsgNode::Transform { child, .. } | CsgNode::Reflect { child, .. } => {
            is_liftable_exact_csg(child)
        }
        CsgNode::Union(items) => items.iter().all(is_liftable_exact_csg),
        CsgNode::Subtract { base, tools } => {
            is_liftable_exact_csg(base) && tools.iter().all(is_liftable_exact_csg)
        }
        CsgNode::Empty
        | CsgNode::Box { .. }
        | CsgNode::Cylinder { .. }
        | CsgNode::Counterbore { .. }
        | CsgNode::Prism { .. }
        | CsgNode::Revolve { .. } => true,
    }
}

/// Geometry operations used by the Rust evaluator and its hosts.
/// Native OCCT routing remains the default for existing `SolidShape` payloads.
pub trait GeometryKernel {
    fn backend_name(&self) -> &'static str;

    /// Encode an exact native B-Rep, or return `None` if this solid is not supported.
    fn serialize_solid_brep_bin(&self, _solid: &SolidShape) -> Result<Option<Vec<u8>>, KernelError> {
        Ok(None)
    }

    /// Decode a native B-Rep, or return `None` if this kernel has no binary codec.
    fn deserialize_solid_brep_bin(
        &self,
        _bytes: &[u8],
        _part_name: &str,
    ) -> Result<Option<SolidShape>, KernelError> {
        Ok(None)
    }

    /// Release unused native allocator memory without invalidating live solids.
    fn purge_kernel_memory(&self) {}

    fn kernel_metadata(&self) -> BRepKernelMetadata {
        BRepKernelMetadata {
            provider: KernelProviderKind::CommercialPlugin(self.backend_name().to_owned()),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            capabilities: KernelCapabilities::NONE,
        }
    }

    fn capabilities(&self) -> KernelCapabilities {
        self.kernel_metadata().capabilities
    }

    fn supports_authoritative_delivery(&self) -> bool {
        false
    }

    fn as_sync_kernel(&self) -> Option<&(dyn GeometryKernel + Sync)> {
        None
    }

    fn make_box(&self, size: [f64; 3], origin: [f64; 3], span: Span) -> SolidShape;

    fn make_cylinder(
        &self,
        diameter: f64,
        height: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        exact_brep: bool,
        span: Span,
    ) -> SolidShape;

    fn extrude(
        &self,
        plane: SketchPlane,
        polygon_2d: &[[f64; 2]],
        height: f64,
        symmetric: bool,
        span: Span,
    ) -> SolidShape;

    fn revolve(
        &self,
        plane: SketchPlane,
        polygon_2d: &[[f64; 2]],
        axis: [f64; 3],
        angle_deg: f64,
        span: Span,
    ) -> SolidShape;

    fn fillet(&self, shape: &SolidShape, radius: f64, span: Span) -> Result<SolidShape, String>;

    fn chamfer(&self, shape: &SolidShape, dist: f64, span: Span) -> Result<SolidShape, String>;

    fn shell(
        &self,
        shape: &SolidShape,
        thickness: f64,
        open_normals: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, String>;

    fn sweep(
        &self,
        profile_2d: &[[f64; 2]],
        path_3d: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, String>;

    /// Sweep a closed 2D polygon along a 3D spine curve.
    fn sweep_curve_polygon(
        &self,
        profile_2d: &[[f64; 2]],
        spine: &SweepSpine3D,
        _keep_normal: bool,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        let points: Vec<[f64; 3]> = match spine {
            SweepSpine3D::Polyline {
                points,
                closed: false,
            } => points.clone(),
            SweepSpine3D::BSplineInterpolate {
                points,
                closed: false,
                start_tangent,
                end_tangent,
                samples_per_span,
            } => {
                let bspline = cad_math::BSpline3D::interpolate(
                    points,
                    false,
                    *start_tangent,
                    *end_tangent,
                )
                .map_err(|err| KernelError::OperationFailed(err.to_string()))?;
                bspline.sample(*samples_per_span)
            }
            SweepSpine3D::Helix { .. } => spine
                .helix_geometry()
                .map_err(KernelError::OperationFailed)?
                .sample_points(),
            SweepSpine3D::Polyline { closed: true, .. }
            | SweepSpine3D::BSplineInterpolate { closed: true, .. } => {
                return Err(KernelError::OperationFailed(format!(
                    "closed curve sweep is not supported by kernel `{}`",
                    self.backend_name()
                )));
            }
        };
        self.sweep(profile_2d, &points, span)
            .map_err(KernelError::OperationFailed)
    }

    fn loft(
        &self,
        sections: &[(Vec<[f64; 2]>, SketchPlane, f64)],
        span: Span,
    ) -> Result<SolidShape, String>;

    /// Skin an ordered stack of 3D closed polygon rings into a closed solid.
    fn loft_rings(
        &self,
        name: &str,
        rings: &[Vec<[f64; 3]>],
        closed_loop: bool,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        brep_gen::loft_rings_shape(name, rings, closed_loop, span)
            .map_err(KernelError::OperationFailed)
    }

    fn mirror(&self, shape: &SolidShape, plane: SketchPlane, merge: bool) -> SolidShape;

    fn hole_tapped(
        &self,
        spec: &str,
        depth: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, String>;

    fn hole_simple(
        &self,
        diameter: f64,
        depth: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        span: Span,
    ) -> SolidShape;

    fn hole_counterbore(
        &self,
        d_through: f64,
        d_cbore: f64,
        depth_cbore: f64,
        depth_through: f64,
        origin: [f64; 3],
        span: Span,
    ) -> SolidShape;

    fn array_linear(
        &self,
        feature: &SolidShape,
        axis: [f64; 3],
        count: usize,
        spacing: f64,
    ) -> SolidShape;

    fn array_polar(
        &self,
        feature: &SolidShape,
        axis: [f64; 3],
        count: usize,
        radius: Option<f64>,
        start_angle_deg: f64,
    ) -> SolidShape;

    fn boolean_union(&self, items: Vec<SolidShape>, name: &str) -> SolidShape;

    fn boolean_subtract(&self, base: SolidShape, tools: Vec<SolidShape>) -> SolidShape;

    fn check_solid(&self, shape: &SolidShape) -> CheckReport;

    fn export_step(&self, shape: &SolidShape) -> Result<String, String>;

    /// Export an authoritative native solid as IGES.
    fn try_export_iges(
        &self,
        _solid: &SolidShape,
        _path: &std::path::Path,
    ) -> Result<(), KernelOperationError> {
        Err(KernelOperationError::Unsupported(
            "authoritative IGES export requires native OCCT kernel".into(),
        ))
    }

    /// Computes visible and hidden curves in the camera plane, in millimetres.
    /// `toward_eye` and `view_x` define the camera Z and X directions.
    /// Returns `Ok(None)` when this kernel cannot project the supplied shape.
    fn compute_hlr(
        &self,
        _shape: &SolidShape,
        _toward_eye: [f64; 3],
        _view_x: [f64; 3],
        _deflection_mm: f64,
    ) -> Result<Option<crate::hlr::HlrProjection>, KernelError> {
        Ok(None)
    }

    /// Projects a section of the supplied shape when exact section HLR is available.
    fn compute_section_hlr(
        &self,
        _shape: &SolidShape,
        _plane_origin_mm: [f64; 3],
        _plane_normal: [f64; 3],
        _view_x: [f64; 3],
        _deflection_mm: f64,
        _section_only: bool,
    ) -> Result<Option<crate::hlr::SectionHlrProjection>, KernelError> {
        Ok(None)
    }

    // The defaults preserve routing for analytic payloads without silently falling back to OCCT.
    // A replacement kernel can override these operations as well as construction/check/export.
    fn try_boolean_union(
        &self,
        items: Vec<SolidShape>,
        name: &str,
    ) -> Result<SolidShape, KernelError> {
        if !check_boolean_operands(&items)? {
            return Ok(self.boolean_union(items, name));
        }
        Err(KernelError::OperationFailed(format!(
            "boolean union on native operands is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    fn try_boolean_subtract(
        &self,
        base: SolidShape,
        tools: Vec<SolidShape>,
    ) -> Result<SolidShape, KernelError> {
        if !check_boolean_operands(std::iter::once(&base).chain(&tools))? {
            return Ok(self.boolean_subtract(base, tools));
        }
        Err(KernelError::OperationFailed(format!(
            "boolean subtract on native operands is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    fn try_boolean_union_detailed(
        &self,
        items: Vec<SolidShape>,
        name: &str,
    ) -> Result<SolidShape, KernelOperationError> {
        self.try_boolean_union(items, name).map_err(Into::into)
    }

    fn try_boolean_subtract_detailed(
        &self,
        base: SolidShape,
        tools: Vec<SolidShape>,
    ) -> Result<SolidShape, KernelOperationError> {
        self.try_boolean_subtract(base, tools).map_err(Into::into)
    }

    fn try_boolean_cut_many(
        &self,
        base: SolidShape,
        tools: Vec<SolidShape>,
    ) -> Result<SolidShape, KernelOperationError> {
        self.try_boolean_subtract_detailed(base, tools)
    }

    fn try_boolean_intersect_detailed(
        &self,
        base: SolidShape,
        tool: SolidShape,
    ) -> Result<SolidShape, KernelOperationError> {
        let _ = (base, tool);
        Err(KernelOperationError::Unsupported(format!(
            "boolean intersect is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    fn try_fillet(
        &self,
        shape: &SolidShape,
        radius: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        self.fillet(shape, radius, span)
            .map_err(KernelError::OperationFailed)
            .map_err(Into::into)
    }

    fn try_fillet_edges(
        &self,
        shape: &SolidShape,
        radius: f64,
        edge_indices: &[usize],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if edge_indices.is_empty() {
            return self.try_fillet(shape, radius, span);
        }
        let _ = (shape, radius, span);
        Err(KernelOperationError::Unsupported(format!(
            "local edge-indexed fillet is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    fn try_chamfer(
        &self,
        shape: &SolidShape,
        distance: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        self.chamfer(shape, distance, span)
            .map_err(KernelError::OperationFailed)
            .map_err(Into::into)
    }

    fn try_chamfer_edges(
        &self,
        shape: &SolidShape,
        distance: f64,
        edge_indices: &[usize],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if edge_indices.is_empty() {
            return self.try_chamfer(shape, distance, span);
        }
        let _ = (shape, distance, span);
        Err(KernelOperationError::Unsupported(format!(
            "local edge-indexed chamfer is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Construct a sphere at the given center.
    fn try_make_sphere(
        &self,
        _center_mm: [f64; 3],
        _radius_mm: f64,
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "make_sphere is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Construct a torus around the given axis.
    fn try_make_torus(
        &self,
        _center_mm: [f64; 3],
        _axis_dir: [f64; 3],
        _major_r_mm: f64,
        _minor_r_mm: f64,
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "make_torus is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Split the target into pieces using the tool.
    fn try_split_solid(
        &self,
        _target: &SolidShape,
        _tool: &SolidShape,
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "split_solid is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Return the exact intersection edges of the target and plane.
    /// The OCCT result has edge topology, accessible through `cad_kernel_occt::topology` with `occt-ffi`.
    fn try_section_plane(
        &self,
        _target: &SolidShape,
        _origin_mm: [f64; 3],
        _normal: [f64; 3],
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "section_plane is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Construct an unbounded Boolean tool on the side pointed to by the normal.
    fn try_make_half_space(
        &self,
        _origin_mm: [f64; 3],
        _normal: [f64; 3],
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "make_half_space is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Shell the target using zero-based native face indices. An empty list creates a closed cavity.
    fn try_shell_faces(
        &self,
        _target: &SolidShape,
        _thickness_mm: f64,
        _open_face_indices: &[u32],
        _outward: bool,
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "shell_faces is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Fillet selected zero-based native edges with start and end radii in millimetres.
    fn try_variable_fillet_edges(
        &self,
        _target: &SolidShape,
        _edge_radii: &[(u32, f64, f64)],
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "variable_fillet_edges is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Revolve an exact closed profile about a world-space axis.
    fn try_revolve_profile(
        &self,
        _frame: ProfileFrame3D,
        _segments: &[ProfileSegment2D],
        _axis_origin_mm: [f64; 3],
        _axis_dir: [f64; 3],
        _angle_deg: f64,
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "revolve_profile is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Sweep an exact closed profile along a world-space polyline.
    fn try_sweep_profile(
        &self,
        _frame: ProfileFrame3D,
        _segments: &[ProfileSegment2D],
        _path_xyz: &[[f64; 3]],
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "sweep_profile is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Sweep a multi-loop profile (one outer loop plus optional inner hole loops) along a polyline.
    fn try_sweep_profile_loops(
        &self,
        frame: ProfileFrame3D,
        loops: &[ProfileLoop2D],
        path_xyz: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if loops.len() == 1 && loops[0].is_outer {
            return self.try_sweep_profile(frame, &loops[0].segments, path_xyz, span);
        }
        Err(KernelOperationError::Unsupported(format!(
            "multi-loop sweep_profile_loops is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Sweep an exact closed profile along a 3D spine curve.
    fn try_sweep_curve_profile(
        &self,
        _frame: ProfileFrame3D,
        _segments: &[ProfileSegment2D],
        _spine: &SweepSpine3D,
        _keep_normal: bool,
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "sweep_curve_profile is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Sweep a multi-loop profile (one outer loop plus optional inner hole loops) along a 3D spine curve.
    fn try_sweep_curve_profile_loops(
        &self,
        frame: ProfileFrame3D,
        loops: &[ProfileLoop2D],
        spine: &SweepSpine3D,
        keep_normal: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if loops.len() == 1 && loops[0].is_outer {
            return self.try_sweep_curve_profile(
                frame,
                &loops[0].segments,
                spine,
                keep_normal,
                span,
            );
        }
        Err(KernelOperationError::Unsupported(format!(
            "multi-loop sweep_curve_profile_loops is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Loft closed profiles with one segment list per frame.
    fn try_loft_profiles(
        &self,
        _frames: &[ProfileFrame3D],
        _section_segments: &[Vec<ProfileSegment2D>],
        _ruled: bool,
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "loft_profiles is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Loft multi-loop profiles (one outer loop plus matching inner hole loops per section).
    fn try_loft_profiles_loops(
        &self,
        frames: &[ProfileFrame3D],
        section_loops: &[Vec<ProfileLoop2D>],
        ruled: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if section_loops
            .iter()
            .all(|sec| sec.len() == 1 && sec[0].is_outer)
        {
            let segs: Vec<Vec<ProfileSegment2D>> = section_loops
                .iter()
                .map(|sec| sec[0].segments.clone())
                .collect();
            return self.try_loft_profiles(frames, &segs, ruled, span);
        }
        Err(KernelOperationError::Unsupported(format!(
            "multi-loop loft_profiles_loops is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Fit and sew U-major surface grids. Each patch must have zero thickness.
    fn try_sew_bspline_patches(
        &self,
        _patches: &[QuadGridSurfaceSpec],
        _sewing_tol_mm: f64,
        _make_solid: bool,
        _span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        Err(KernelOperationError::Unsupported(format!(
            "sew_bspline_patches is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Measure exact B-Rep distance and intersection, when supported by this kernel.
    fn measure_exact_distance_extrema(
        &self,
        _shape_a: &SolidShape,
        _shape_b: &SolidShape,
    ) -> Result<Option<ExactDistanceExtrema>, KernelOperationError> {
        Ok(None)
    }

    /// Look up the face history stored on this operation's result handle.
    fn last_operation_history(&self, _result_shape: &SolidShape) -> Option<KernelFaceHistory> {
        None
    }

    fn try_draft_faces(
        &self,
        shape: &SolidShape,
        spec: &DraftFacesSpec,
        selected_faces: Option<&[usize]>,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        let _ = (shape, spec, selected_faces, span);
        Err(KernelError::OperationFailed(format!(
            "draft is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    fn try_quad_grid_to_bspline(
        &self,
        spec: &QuadGridSurfaceSpec,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        let _ = (spec, span);
        Err(KernelError::OperationFailed(format!(
            "quad_grid_to_bspline is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    fn try_chamfer_edges_asymmetric(
        &self,
        shape: &SolidShape,
        d1: f64,
        d2_or_angle_deg: f64,
        is_distance_angle: bool,
        edge_indices: &[usize],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        let _ = (shape, d1, d2_or_angle_deg, is_distance_angle, edge_indices, span);
        Err(KernelOperationError::Unsupported(
            "asymmetric chamfer is not supported by the active kernel; use the OCCT kernel (--features occt-ffi)".into(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn try_chamfer_edges_asymmetric_on_face(
        &self,
        shape: &SolidShape,
        d1: f64,
        d2_or_angle_deg: f64,
        is_distance_angle: bool,
        edge_indices: &[usize],
        _ref_face_normal: Option<[f64; 3]>,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        self.try_chamfer_edges_asymmetric(
            shape,
            d1,
            d2_or_angle_deg,
            is_distance_angle,
            edge_indices,
            span,
        )
    }

    fn try_shell(
        &self,
        shape: &SolidShape,
        thickness: f64,
        open_normals: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        self.shell(shape, thickness, open_normals, span)
            .map_err(KernelError::OperationFailed)
            .map_err(Into::into)
    }

    fn try_shell_directed(
        &self,
        shape: &SolidShape,
        thickness: f64,
        open_normals: &[[f64; 3]],
        inward: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if inward {
            self.try_shell(shape, thickness, open_normals, span)
        } else {
            let _ = (shape, thickness, open_normals, span);
            Err(KernelOperationError::Unsupported(
                "outward shell is not supported by the active kernel; use the OCCT kernel (--features occt-ffi)".into(),
            ))
        }
    }

    /// Fallible box construction. Invalid parameters and failed constructions
    /// are errors; an empty or substituted solid is never returned.
    fn try_make_box(
        &self,
        size: [f64; 3],
        origin: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        validate_box_params(size, origin)?;
        constructed_or_error(self.make_box(size, origin, span), "box")
    }

    /// Construct an axial cone or frustum. Either end may be an apex.
    fn try_make_cone_axis(
        &self,
        d1: f64,
        d2: f64,
        height: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        let _ = (d1, d2, height, origin, axis, span);
        Err(KernelOperationError::Unsupported(format!(
            "axial cone is not supported by kernel `{}`",
            self.backend_name()
        )))
    }

    /// Fallible cylinder construction that keeps `origin` and `axis` exactly.
    fn try_make_cylinder(
        &self,
        diameter: f64,
        height: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        validate_cylinder_params(diameter, height, origin, axis)?;
        constructed_or_error(
            self.make_cylinder(diameter, height, origin, axis, true, span),
            "cylinder",
        )
    }

    /// Fallible single-sided (signed `height`) or symmetric extrusion.
    fn try_extrude(
        &self,
        plane: SketchPlane,
        polygon_2d: &[[f64; 2]],
        height: f64,
        symmetric: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        validate_occt_bridge_extrude_polygon_params(plane, polygon_2d, height)
            .map_err(KernelError::OperationFailed)?;
        constructed_or_error(
            self.extrude(plane, polygon_2d, height, symmetric, span),
            "extrude",
        )
    }

    /// Fallible single-sided or symmetric extrusion of a planar multi-loop
    /// profile with curves and inner cavities. The default implementation
    /// uses polygon extrusion and Booleans for the analytic preview.
    fn try_extrude_profile(
        &self,
        plane: SketchPlane,
        offset_mm: f64,
        loops: &[ProfileLoop2D],
        height: f64,
        symmetric: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if !offset_mm.is_finite() {
            return Err(KernelError::OperationFailed(
                "extrude_profile offset must be finite".into(),
            )
            .into());
        }
        if !loops.iter().any(|lp| lp.is_outer) {
            return Err(KernelError::OperationFailed(
                "extrude_profile requires at least one outer loop".into(),
            )
            .into());
        }
        let mut indexed = Vec::with_capacity(loops.len());
        for lp in loops {
            let (polygon, curved) = if lp.segments.iter().any(ProfileSegment2D::uses_profile_aux)
                || (lp.polygon_2d.len() < 3 && !lp.segments.is_empty())
            {
                let (polygon, curved) =
                    brep_gen::sample_profile_segments(&lp.segments, brep_gen::PROFILE_CHORD_TOL_MM)
                        .map_err(KernelError::OperationFailed)?;
                (std::borrow::Cow::Owned(polygon), curved)
            } else {
                (
                    std::borrow::Cow::Borrowed(lp.polygon_2d.as_slice()),
                    Vec::new(),
                )
            };
            indexed.push((polygon_area_2d_abs(&polygon), lp.is_outer, polygon, curved));
        }
        // Sort largest-to-smallest so nested islands (`(outer \ hole) U island`)
        // evaluate in exact planar Boolean order on AnalyticKernel too.
        indexed.sort_by(|a, b| b.0.total_cmp(&a.0));

        let mut body: Option<SolidShape> = None;
        let mut pending_holes: Vec<SolidShape> = Vec::new();
        for (_, is_outer, polygon, curved) in indexed {
            let mut prism = self.try_extrude(plane, &polygon, height, symmetric, span)?;
            if curved.contains(&true) {
                brep_gen::tag_sampled_extrude(&mut prism, &polygon, &curved);
            }
            if is_outer {
                if let Some(current) = body.take() {
                    let base = if pending_holes.is_empty() {
                        current
                    } else {
                        self.try_boolean_subtract_detailed(current, std::mem::take(&mut pending_holes))?
                    };
                    body = Some(self.try_boolean_union_detailed(vec![base, prism], "extrude_profile")?);
                } else {
                    body = Some(prism);
                }
            } else {
                pending_holes.push(prism);
            }
        }
        let mut body = body.ok_or_else(|| {
            KernelError::OperationFailed("extrude_profile requires at least one outer loop".into())
        })?;
        if !pending_holes.is_empty() {
            body = self.try_boolean_subtract_detailed(body, pending_holes)?;
        }
        if offset_mm.abs() > 1e-9 {
            let normal = plane.normal();
            body = self
                .transform(
                    &body,
                    Mat4::translate(
                        normal[0] * offset_mm,
                        normal[1] * offset_mm,
                        normal[2] * offset_mm,
                    ),
                )
                .map_err(KernelOperationError::from)?;
        }
        Ok(body)
    }

    /// Fallible revolution about `axis` through the world origin.
    fn try_revolve(
        &self,
        plane: SketchPlane,
        polygon_2d: &[[f64; 2]],
        axis: [f64; 3],
        angle_deg: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        validate_revolve_params(polygon_2d, axis, angle_deg)?;
        constructed_or_error(
            self.revolve(plane, polygon_2d, axis, angle_deg, span),
            "revolve",
        )
    }

    fn transform(&self, shape: &SolidShape, matrix: Mat4) -> Result<SolidShape, KernelError> {
        try_transform_solid(shape, matrix)
    }

    fn import_exact(
        &self,
        bytes: &[u8],
        format: OcctImportFormat,
        options: &OcctImportOptions,
        component: Option<&str>,
        allow_open_shell: bool,
        span: Span,
    ) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
        import_occt_bytes(bytes, format, options, component, allow_open_shell, span)
    }

    /// Import an exact-geometry file directly from a sandbox-verified path.
    /// Defaults to reading bytes and calling [`Self::import_exact`] so custom
    /// or mock kernels remain compatible; OCCT-backed kernels override this to
    /// avoid duplicating large files on disk and in RAM.
    fn import_exact_file(
        &self,
        path: &std::path::Path,
        format: OcctImportFormat,
        options: &OcctImportOptions,
        component: Option<&str>,
        allow_open_shell: bool,
        span: Span,
    ) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
        let bytes = std::fs::read(path).map_err(|err| {
            KernelError::OperationFailed(format!("failed to read exact asset: {err}"))
        })?;
        self.import_exact(&bytes, format, options, component, allow_open_shell, span)
    }

    /// Import exact geometry without a preview when supported by the kernel.
    fn import_exact_brep_only(
        &self,
        bytes: &[u8],
        format: OcctImportFormat,
        options: &OcctImportOptions,
        component: Option<&str>,
        allow_open_shell: bool,
        span: Span,
    ) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
        self.import_exact(bytes, format, options, component, allow_open_shell, span)
    }

    /// Import exact geometry without a preview from a sandbox-verified path.
    fn import_exact_file_brep_only(
        &self,
        path: &std::path::Path,
        format: OcctImportFormat,
        options: &OcctImportOptions,
        component: Option<&str>,
        allow_open_shell: bool,
        span: Span,
    ) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
        let bytes = std::fs::read(path).map_err(|err| {
            KernelError::OperationFailed(format!("failed to read exact asset: {err}"))
        })?;
        self.import_exact_brep_only(&bytes, format, options, component, allow_open_shell, span)
    }

    /// Opt in to cross-evaluation exact import caching only if import results are
    /// interchangeable between all kernel instances using this namespace.
    fn exact_import_cache_namespace(&self) -> Option<&'static str> {
        None
    }

    fn scope_import_instance(&self, shape: &mut SolidShape) {
        scope_native_import_instance(shape);
    }

    fn through_hole_radii(&self, shape: &SolidShape, face_indices: &[usize]) -> Option<Vec<f64>> {
        through_hole_radii(shape, face_indices)
    }

    fn offset_through_hole(
        &self,
        shape: &SolidShape,
        face_index: usize,
        delta_mm: f64,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        try_offset_through_hole(shape, face_index, delta_mm, span)
    }

    fn move_through_hole(
        &self,
        shape: &SolidShape,
        face_index: usize,
        offset_mm: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        try_move_through_hole(shape, face_index, offset_mm, span)
    }

    fn delete_through_hole(
        &self,
        shape: &SolidShape,
        face_index: usize,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        try_delete_through_hole(shape, face_index, span)
    }

    fn check_interference(
        &self,
        a: &SolidShape,
        b: &SolidShape,
        min_clearance_mm: f64,
    ) -> Result<Option<InterferenceViolation>, KernelError> {
        check_interference(a, b, min_clearance_mm)
    }

    fn measure_symmetric_difference(
        &self,
        a: &SolidShape,
        b: &SolidShape,
    ) -> Result<SymmetricDifference, KernelError> {
        measure_symmetric_difference(a, b)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AnalyticKernel;

impl AnalyticKernel {
    pub fn new() -> Self {
        Self
    }
}

fn axial_frame(origin: [f64; 3], axis: [f64; 3]) -> Mat4 {
    let sine = axis[0].hypot(axis[1]);
    let mut frame = if sine > 0.0 {
        Mat4::rotate_axis([-axis[1] / sine, axis[0] / sine, 0.0], sine.atan2(axis[2]))
    } else if axis[2] < 0.0 {
        Mat4::rotate_euler_deg(180.0, 0.0, 0.0)
    } else {
        Mat4::identity()
    };
    for (row, value) in frame.m.iter_mut().zip(origin) {
        row[3] = value;
    }
    frame
}

fn circle_edge(id: String, ring: &[[f64; 3]], span: Span) -> BRepEdge {
    BRepEdge {
        edge_id: id,
        curve_type: CurveType::Circle,
        polyline: ring.iter().chain(ring.first()).flatten().copied().collect(),
        provenance_tags: Vec::new(),
        component_id: None,
        ast_span: span,
    }
}

fn make_analytic_cone(
    d1: f64,
    d2: f64,
    height: f64,
    origin: [f64; 3],
    axis: [f64; 3],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let length = axis[0].hypot(axis[1]).hypot(axis[2]);
    if ![d1, d2, height, length]
        .into_iter()
        .chain(origin)
        .all(f64::is_finite)
        || d1 < 0.0
        || d2 < 0.0
        || d1.max(d2) <= 0.0
        || height <= 0.0
        || length == 0.0
    {
        return Err(KernelError::OperationFailed(
            "invalid axial cone dimensions or placement".into(),
        )
        .into());
    }
    let profile = [
        [0.0, 0.0],
        [d1 * 0.5, 0.0],
        [d2 * 0.5, height],
        [0.0, height],
    ];
    let mut cone = revolve_polygon_shape(SketchPlane::Xz, &profile, [0.0, 0.0, 1.0], 360.0, span);
    cone.part_name = "cone".into();
    cone.edges = cone
        .faces
        .iter()
        .filter(|face| face.surface_type == SurfaceType::Plane)
        .enumerate()
        .map(|(i, face)| circle_edge(format!("cone_rim_{i}"), &face.outer_loop, span))
        .collect();
    Ok(transform_solid(
        &cone,
        axial_frame(origin, axis.map(|v| v / length)),
    ))
}

// Start with the clipped, two-stage bore topology. Replace its upper wall
// with a cone joined directly to the narrow wall, removing the annular shelf.
fn cut_analytic_countersink(
    base: &SolidShape,
    tools: &[SolidShape],
) -> Option<Result<SolidShape, KernelError>> {
    let [pilot, cone] = tools else { return None };
    if [&base.payload, &pilot.payload, &cone.payload]
        .into_iter()
        .any(|p| !matches!(p, KernelPayload::Analytic))
    {
        return None;
    }
    let CsgNode::Cylinder {
        origin,
        axis,
        radius,
        height,
    } = pilot.csg
    else {
        return None;
    };
    let CsgNode::Transform { child, fwd, .. } = &cone.csg else {
        return None;
    };
    let &[
        [0.0, 0.0],
        [lead, 0.0],
        [end, cone_height],
        [0.0, end_height],
    ] = child.full_axial_profile()?
    else {
        return None;
    };
    if end != radius || end_height != cone_height || lead <= end {
        return None;
    }
    let entry_direction = std::array::from_fn(|i| -fwd.m[i][2]);
    let transition = fwd.transform_point([0.0, 0.0, cone_height]);
    let frame = axial_frame(transition, entry_direction);
    let inverse = frame.inverse_rigid();
    let pilot_start = inverse.transform_point(origin);
    let pilot_end = inverse.transform_point(std::array::from_fn(|i| origin[i] + axis[i] * height));
    let tol = cad_math::tolerance::LINEAR_TOLERANCE_MM;
    if [pilot_start, pilot_end]
        .into_iter()
        .any(|p| p[0].hypot(p[1]) > tol)
        || pilot_start[2].min(pilot_end[2]) >= 0.0
        || pilot_start[2].max(pilot_end[2]) < cone_height - tol
    {
        return None;
    }
    let unsupported = || {
        KernelError::OperationFailed(
        "analytic countersink requires a single bore with a planar entry perpendicular to its axis".into()
    )
    };
    let local = transform_solid(base, inverse);
    let slope = (lead - end) / cone_height;
    let entry = local
        .faces
        .iter()
        .filter(|face| face.surface_type == SurfaceType::Plane && face.normal_hint[2] >= 1.0 - tol)
        .map(|face| face.center_hint[2])
        .filter(|&z| {
            z > tol
                && z <= cone_height + tol
                && local.csg.contains([0.0, 0.0, z - tol])
                && !local.csg.contains([0.0, 0.0, z + tol])
        })
        .max_by(f64::total_cmp);
    let Some(entry) = entry else {
        return Some(Err(unsupported()));
    };
    let entry_radius = radius + slope * entry;
    let bottom = pilot_start[2].min(pilot_end[2]);
    let span = cone
        .faces
        .first()
        .map_or_else(Span::default, |face| face.ast_span);
    let local_axis = [0.0, 0.0, 1.0];
    let cutters = vec![
        make_cylinder_shape(
            2.0 * radius,
            cone_height - bottom,
            [0.0, 0.0, bottom],
            local_axis,
            true,
            span,
        ),
        make_cylinder_shape(
            2.0 * entry_radius,
            cone_height,
            [0.0; 3],
            local_axis,
            true,
            span,
        ),
    ];
    let face_count = local.faces.len();
    let mut cut = subtract_solids(local, cutters);
    let Some([low, shelf, high, caps @ ..]) = cut.faces.get(face_count..) else {
        return Some(Err(unsupported()));
    };
    if caps.len() > 1
        || caps
            .iter()
            .any(|face| face.surface_type != SurfaceType::Plane)
        || low.surface_type != SurfaceType::Cylinder
        || shelf.surface_type != SurfaceType::Plane
        || high.surface_type != SurfaceType::Cylinder
        || shelf.center_hint[2].abs() > tol
        || high
            .top_loop
            .as_ref()
            .is_none_or(|ring| (ring[0][2] - entry).abs() > tol)
        || !cut.faces[..face_count]
            .iter()
            .zip(&base.faces)
            .any(|(face, original)| {
                face.inner_loops.len() > original.inner_loops.len()
                    && (face.center_hint[2] - entry).abs() <= tol
            })
    {
        return Some(Err(unsupported()));
    }
    let Some(join_ring) = low.top_loop.clone() else {
        return Some(Err(unsupported()));
    };
    let mut bottom = low.outer_loop[0][2];
    // The bore clipper locates a through exit by bisection. Use its exact
    // planar position in the analytical profile when the exit was punched.
    if let Some(exit) =
        cut.faces[..face_count]
            .iter()
            .zip(&base.faces)
            .find_map(|(face, original)| {
                (face.inner_loops.len() > original.inner_loops.len()
                    && (face.center_hint[2] - bottom).abs() <= tol)
                    .then_some(face.center_hint[2])
            })
    {
        bottom = exit;
    }
    let high = &mut cut.faces[face_count + 2];
    let slant = 1.0f64.hypot(slope);
    for (i, (p, n)) in high
        .vertices
        .chunks_exact_mut(3)
        .zip(high.normals.chunks_exact_mut(3))
        .enumerate()
    {
        if i % 2 == 0 {
            p.copy_from_slice(&join_ring[(i / 2) % join_ring.len()]);
        }
        n[0] /= slant;
        n[1] /= slant;
        n[2] = slope / slant;
    }
    high.surface_type = SurfaceType::Cone;
    high.outer_loop = join_ring;
    high.normal_hint = local_axis;
    high.center_hint = [0.0, 0.0, 0.5 * entry];
    high.radius_hint = Some(entry_radius);
    high.area_mm2 = std::f64::consts::PI * (radius + entry_radius) * entry * slant;
    for (id, ring) in [
        ("bottom", cut.faces[face_count].outer_loop.as_slice()),
        ("join", cut.faces[face_count + 2].outer_loop.as_slice()),
        (
            "entry",
            cut.faces[face_count + 2]
                .top_loop
                .as_deref()
                .unwrap_or_default(),
        ),
    ] {
        cut.edges.push(circle_edge(
            format!("countersink_{}_{id}", cut.edges.len()),
            ring,
            span,
        ));
    }
    cut.faces.remove(face_count + 1);
    cut.pmi.extend(pilot.pmi.iter().chain(&cone.pmi).cloned());
    let mut result = transform_solid(&cut, frame);
    result.csg = CsgNode::Subtract {
        base: Box::new(base.csg.clone()),
        tools: vec![
            CsgNode::Revolve {
                plane: SketchPlane::Xz,
                polygon_2d: vec![
                    [0.0, bottom],
                    [radius, bottom],
                    [radius, 0.0],
                    [entry_radius, entry],
                    [0.0, entry],
                ],
                axis: local_axis,
                angle_deg: 360.0,
            }
            .transformed(frame),
        ],
    };
    Some(Ok(result))
}

impl GeometryKernel for AnalyticKernel {
    fn compute_hlr(
        &self,
        shape: &SolidShape,
        toward_eye: [f64; 3],
        view_x: [f64; 3],
        deflection_mm: f64,
    ) -> Result<Option<crate::hlr::HlrProjection>, KernelError> {
        crate::hlr::compute_hlr(shape, toward_eye, view_x, deflection_mm)
    }

    fn compute_section_hlr(
        &self,
        shape: &SolidShape,
        plane_origin_mm: [f64; 3],
        plane_normal: [f64; 3],
        view_x: [f64; 3],
        deflection_mm: f64,
        section_only: bool,
    ) -> Result<Option<crate::hlr::SectionHlrProjection>, KernelError> {
        crate::hlr::compute_section_hlr(
            shape,
            plane_origin_mm,
            plane_normal,
            view_x,
            deflection_mm,
            section_only,
        )
    }

    fn kernel_metadata(&self) -> BRepKernelMetadata {
        crate::brep_kernel::analytic_metadata()
    }

    fn supports_authoritative_delivery(&self) -> bool {
        false
    }

    fn as_sync_kernel(&self) -> Option<&(dyn GeometryKernel + Sync)> {
        Some(self)
    }

    #[cfg(feature = "occt-ffi")]
    fn import_exact_file(
        &self,
        path: &std::path::Path,
        format: OcctImportFormat,
        options: &OcctImportOptions,
        component: Option<&str>,
        allow_open_shell: bool,
        span: Span,
    ) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
        import_occt_file(path, format, options, component, allow_open_shell, span)
    }

    #[cfg(feature = "occt-ffi")]
    fn import_exact_brep_only(
        &self,
        bytes: &[u8],
        format: OcctImportFormat,
        options: &OcctImportOptions,
        component: Option<&str>,
        allow_open_shell: bool,
        span: Span,
    ) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
        import_occt_bytes_brep_only(bytes, format, options, component, allow_open_shell, span)
    }

    #[cfg(feature = "occt-ffi")]
    fn import_exact_file_brep_only(
        &self,
        path: &std::path::Path,
        format: OcctImportFormat,
        options: &OcctImportOptions,
        component: Option<&str>,
        allow_open_shell: bool,
        span: Span,
    ) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
        import_occt_file_brep_only(path, format, options, component, allow_open_shell, span)
    }

    fn try_boolean_union(
        &self,
        items: Vec<SolidShape>,
        name: &str,
    ) -> Result<SolidShape, KernelError> {
        if !check_boolean_operands(&items)? {
            return Ok(self.boolean_union(items, name));
        }
        #[cfg(feature = "occt-ffi")]
        return occt_ffi::boolean_union(items, name).map_err(Into::into);
        #[cfg(not(feature = "occt-ffi"))]
        Err(KernelError::BackendUnavailable)
    }

    fn try_boolean_intersect_detailed(
        &self,
        base: SolidShape,
        tool: SolidShape,
    ) -> Result<SolidShape, KernelOperationError> {
        try_boolean_intersect_detailed(base, tool)
    }

    fn try_boolean_subtract(
        &self,
        base: SolidShape,
        tools: Vec<SolidShape>,
    ) -> Result<SolidShape, KernelError> {
        if !check_boolean_operands(std::iter::once(&base).chain(&tools))? {
            if let Some(cut) = cut_analytic_countersink(&base, &tools) {
                return cut;
            }
            let base_had_faces = !base.faces.is_empty();
            let result = self.boolean_subtract(base, tools);
            if base_had_faces && result.faces.is_empty() && !matches!(result.csg, CsgNode::Empty) {
                return Err(KernelError::OperationFailed(
                    "analytic boolean::subtract could not stitch a closed boundary for this boundary-crossing or edge-grazing cut; use the OCCT kernel (--features occt-ffi)".into(),
                ));
            }
            return Ok(result);
        }
        #[cfg(feature = "occt-ffi")]
        return occt_ffi::boolean_subtract(base, tools).map_err(Into::into);
        #[cfg(not(feature = "occt-ffi"))]
        Err(KernelError::BackendUnavailable)
    }

    #[cfg(feature = "occt-ffi")]
    fn try_boolean_union_detailed(
        &self,
        items: Vec<SolidShape>,
        name: &str,
    ) -> Result<SolidShape, KernelOperationError> {
        if check_boolean_operands(&items)? {
            return occt_ffi::boolean_union(items, name);
        }
        Ok(self.boolean_union(items, name))
    }

    #[cfg(feature = "occt-ffi")]
    fn try_boolean_subtract_detailed(
        &self,
        base: SolidShape,
        tools: Vec<SolidShape>,
    ) -> Result<SolidShape, KernelOperationError> {
        if check_boolean_operands(std::iter::once(&base).chain(&tools))? {
            return occt_ffi::boolean_subtract(base, tools);
        }
        self.try_boolean_subtract(base, tools).map_err(Into::into)
    }

    fn try_fillet(
        &self,
        shape: &SolidShape,
        radius: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        #[cfg(feature = "occt-ffi")]
        if matches!(shape.payload, KernelPayload::Occt(_)) {
            return occt_ffi::fillet(shape, radius, span);
        }
        fillet_shape(shape, radius, span)
            .map_err(KernelError::OperationFailed)
            .map_err(Into::into)
    }

    fn try_fillet_edges(
        &self,
        shape: &SolidShape,
        radius: f64,
        edge_indices: &[usize],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if edge_indices.is_empty() {
            return self.try_fillet(shape, radius, span);
        }
        #[cfg(feature = "occt-ffi")]
        if matches!(shape.payload, KernelPayload::Occt(_)) {
            let native_edges = occt_kernel::resolve_native_edge_indices(shape, edge_indices)?;
            return occt_ffi::dress_up(
                shape,
                DressUpKind::Fillet,
                radius,
                Some(&native_edges),
                span,
            )
            .map_err(Into::into);
        }
        Err(KernelError::OperationFailed(
            "local edge-indexed fillet is not supported by the active kernel; use the OCCT kernel (--features occt-ffi)".into(),
        )
        .into())
    }

    fn try_chamfer(
        &self,
        shape: &SolidShape,
        distance: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        #[cfg(feature = "occt-ffi")]
        if matches!(shape.payload, KernelPayload::Occt(_)) {
            return occt_ffi::chamfer(shape, distance, span);
        }
        chamfer_shape(shape, distance, span)
            .map_err(KernelError::OperationFailed)
            .map_err(Into::into)
    }

    fn try_chamfer_edges(
        &self,
        shape: &SolidShape,
        distance: f64,
        edge_indices: &[usize],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if edge_indices.is_empty() {
            return self.try_chamfer(shape, distance, span);
        }
        #[cfg(feature = "occt-ffi")]
        if matches!(shape.payload, KernelPayload::Occt(_)) {
            let native_edges = occt_kernel::resolve_native_edge_indices(shape, edge_indices)?;
            return occt_ffi::dress_up(
                shape,
                DressUpKind::Chamfer,
                distance,
                Some(&native_edges),
                span,
            )
            .map_err(Into::into);
        }
        Err(KernelError::OperationFailed(
            "local edge-indexed chamfer is not supported by the active kernel; use the OCCT kernel (--features occt-ffi)".into(),
        )
        .into())
    }

    fn try_draft_faces(
        &self,
        shape: &SolidShape,
        spec: &DraftFacesSpec,
        selected_faces: Option<&[usize]>,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        match selected_faces {
            Some(face_indices) => draft_solid_selected_faces(shape, spec, face_indices, span),
            None => draft_solid_faces(shape, spec, span),
        }
    }

    fn try_quad_grid_to_bspline(
        &self,
        spec: &QuadGridSurfaceSpec,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        quad_grid_to_bspline_solid(spec, span)
    }

    fn try_shell(
        &self,
        shape: &SolidShape,
        thickness: f64,
        open_normals: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        #[cfg(feature = "occt-ffi")]
        if matches!(shape.payload, KernelPayload::Occt(_)) {
            let normal = match open_normals {
                [] => [0.0, 0.0, 1.0],
                [normal] => *normal,
                _ => {
                    return Err(KernelError::OperationFailed(
                        "OCCT shell requires a single opening face".into(),
                    )
                    .into());
                }
            };
            return occt_ffi::shell(shape, thickness, normal, span);
        }
        shell_shape(shape, thickness, open_normals, span)
            .map_err(KernelError::OperationFailed)
            .map_err(Into::into)
    }

    fn backend_name(&self) -> &'static str {
        "rust-brep-mvp"
    }

    fn exact_import_cache_namespace(&self) -> Option<&'static str> {
        Some("cad-kernel-occt/default")
    }

    fn make_box(&self, size: [f64; 3], origin: [f64; 3], span: Span) -> SolidShape {
        make_box_shape(size, origin, span)
    }

    fn try_make_sphere(
        &self,
        center_mm: [f64; 3],
        radius_mm: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if center_mm.iter().any(|v| !v.is_finite()) || !radius_mm.is_finite() || radius_mm <= 0.0 {
            return Err(KernelError::OperationFailed(
                "sphere requires a finite center and positive finite radius".into(),
            )
            .into());
        }
        Ok(brep_gen::make_sphere_shape(center_mm, radius_mm, span))
    }

    fn try_make_torus(
        &self,
        center_mm: [f64; 3],
        axis_dir: [f64; 3],
        major_r_mm: f64,
        minor_r_mm: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        if center_mm.iter().any(|v| !v.is_finite())
            || !(major_r_mm > minor_r_mm && minor_r_mm > 0.0)
            || !(major_r_mm + minor_r_mm).is_finite()
        {
            return Err(KernelError::OperationFailed(
                "torus requires a finite center and finite radii with major > minor > 0".into(),
            )
            .into());
        }
        let axis = cad_math::normalize3(axis_dir).map_err(|_| {
            KernelError::OperationFailed("torus requires a finite nonzero axis".into())
        })?;
        Ok(brep_gen::make_torus_shape(
            center_mm, axis, major_r_mm, minor_r_mm, span,
        ))
    }

    fn try_make_cone_axis(
        &self,
        d1: f64,
        d2: f64,
        height: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        make_analytic_cone(d1, d2, height, origin, axis, span)
    }

    fn make_cylinder(
        &self,
        diameter: f64,
        height: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        exact_brep: bool,
        span: Span,
    ) -> SolidShape {
        make_cylinder_shape(diameter, height, origin, axis, exact_brep, span)
    }

    fn extrude(
        &self,
        plane: SketchPlane,
        polygon_2d: &[[f64; 2]],
        height: f64,
        symmetric: bool,
        span: Span,
    ) -> SolidShape {
        let (off_min, off_max) = if symmetric {
            (-0.5 * height, 0.5 * height)
        } else if height >= 0.0 {
            (0.0, height)
        } else {
            (height, 0.0)
        };
        extrude_polygon_shape(plane, polygon_2d, off_min, off_max, span)
    }

    fn revolve(
        &self,
        plane: SketchPlane,
        polygon_2d: &[[f64; 2]],
        axis: [f64; 3],
        angle_deg: f64,
        span: Span,
    ) -> SolidShape {
        revolve_polygon_shape(plane, polygon_2d, axis, angle_deg, span)
    }

    fn try_revolve_profile(
        &self,
        frame: ProfileFrame3D,
        segments: &[ProfileSegment2D],
        axis_origin_mm: [f64; 3],
        axis_dir: [f64; 3],
        angle_deg: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        let solid = brep_gen::revolve_profile_shape(
            frame,
            segments,
            axis_origin_mm,
            axis_dir,
            angle_deg,
            span,
        )
        .map_err(KernelError::OperationFailed)?;
        let report = self.check_solid(&solid);
        if !report.watertight {
            return Err(KernelError::OperationFailed(format!(
                "analytic profile revolve could not produce a watertight solid: {}",
                report.issues.join("; ")
            ))
            .into());
        }
        Ok(solid)
    }

    fn fillet(&self, shape: &SolidShape, radius: f64, span: Span) -> Result<SolidShape, String> {
        // Native solids have no analytic CSG to round; use the exact OCCT fillet.
        #[cfg(feature = "occt-ffi")]
        if matches!(shape.payload, KernelPayload::Occt(_)) {
            return occt_ffi::dress_up(shape, DressUpKind::Fillet, radius, None, span)
                .map_err(|err| err.to_string());
        }
        fillet_shape(shape, radius, span)
    }

    fn chamfer(&self, shape: &SolidShape, dist: f64, span: Span) -> Result<SolidShape, String> {
        #[cfg(feature = "occt-ffi")]
        if matches!(shape.payload, KernelPayload::Occt(_)) {
            return occt_ffi::dress_up(shape, DressUpKind::Chamfer, dist, None, span)
                .map_err(|err| err.to_string());
        }
        chamfer_shape(shape, dist, span)
    }

    fn shell(
        &self,
        shape: &SolidShape,
        thickness: f64,
        open_normals: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, String> {
        #[cfg(feature = "occt-ffi")]
        if matches!(shape.payload, KernelPayload::Occt(_)) {
            return occt_ffi::shell_open_normals(shape, thickness, open_normals, span)
                .map_err(|err| err.to_string());
        }
        shell_shape(shape, thickness, open_normals, span)
    }

    fn sweep(
        &self,
        profile_2d: &[[f64; 2]],
        path_3d: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, String> {
        sweep_profile_along_path(profile_2d, path_3d, span)
    }

    fn try_sweep_profile_loops(
        &self,
        frame: ProfileFrame3D,
        loops: &[ProfileLoop2D],
        path_xyz: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        let solid = brep_gen::sweep_profile_loops_analytic(frame, loops, path_xyz, span)
            .map_err(KernelError::OperationFailed)?;
        let report = self.check_solid(&solid);
        if !report.watertight {
            return Err(KernelError::OperationFailed(format!(
                "analytic multi-loop sweep could not produce a watertight solid: {}",
                report.issues.join("; ")
            ))
            .into());
        }
        Ok(solid)
    }

    fn try_sweep_curve_profile_loops(
        &self,
        frame: ProfileFrame3D,
        loops: &[ProfileLoop2D],
        spine: &SweepSpine3D,
        keep_normal: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        let solid = sweep_curve_profile_loops_analytic(frame, loops, spine, keep_normal, span)
            .map_err(KernelError::OperationFailed)?;
        let report = self.check_solid(&solid);
        if !report.watertight {
            return Err(KernelError::OperationFailed(format!(
                "analytic multi-loop curve sweep could not produce a watertight solid: {}",
                report.issues.join("; ")
            ))
            .into());
        }
        Ok(solid)
    }

    fn try_loft_profiles_loops(
        &self,
        frames: &[ProfileFrame3D],
        section_loops: &[Vec<ProfileLoop2D>],
        _ruled: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        let solid = brep_gen::loft_profiles_loops_analytic(frames, section_loops, span)
            .map_err(KernelError::OperationFailed)?;
        let report = self.check_solid(&solid);
        if !report.watertight {
            return Err(KernelError::OperationFailed(format!(
                "analytic multi-loop loft could not produce a watertight solid: {}",
                report.issues.join("; ")
            ))
            .into());
        }
        Ok(solid)
    }

    fn sweep_curve_polygon(
        &self,
        profile_2d: &[[f64; 2]],
        spine: &SweepSpine3D,
        keep_normal: bool,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        sweep_profile_along_curve(profile_2d, spine, keep_normal, span)
            .map_err(KernelError::OperationFailed)
    }

    fn loft(
        &self,
        sections: &[(Vec<[f64; 2]>, SketchPlane, f64)],
        span: Span,
    ) -> Result<SolidShape, String> {
        loft_sections_shape(sections, span)
    }

    fn mirror(&self, shape: &SolidShape, plane: SketchPlane, merge: bool) -> SolidShape {
        mirror_shape(shape, plane, merge)
    }

    fn hole_tapped(
        &self,
        spec: &str,
        depth: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, String> {
        let (drill_d, clean_spec) = tap_drill_diameter_mm(spec)?;
        if !depth.is_finite() || depth <= 0.0 || origin.iter().any(|v| !v.is_finite()) {
            return Err("tapped hole requires finite coordinates and a positive depth".into());
        }
        let length_sq: f64 = axis.into_iter().map(|v| v * v).sum();
        if !length_sq.is_finite() || length_sq <= 1e-12 {
            return Err("tapped hole requires a nonzero finite axis".into());
        }
        let mut s = make_cylinder_shape(drill_d, depth, origin, axis, true, span);
        let tag = format!("tapped_hole:{clean_spec}");
        for f in &mut s.faces {
            if f.surface_type == SurfaceType::Cylinder {
                f.provenance_tags.push(tag.clone());
            }
        }
        s.pmi.push(PmiRecord {
            kind: "pmi::thread".to_string(),
            label: clean_spec,
            tolerance_mm: None,
            datum: None,
            target_tags: vec![tag],
            span,
        });
        Ok(s)
    }

    fn hole_simple(
        &self,
        diameter: f64,
        depth: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        span: Span,
    ) -> SolidShape {
        make_cylinder_shape(diameter, depth, origin, axis, true, span)
    }

    fn hole_counterbore(
        &self,
        d_through: f64,
        d_cbore: f64,
        depth_cbore: f64,
        depth_through: f64,
        origin: [f64; 3],
        span: Span,
    ) -> SolidShape {
        make_counterbore_shape(d_through, d_cbore, depth_cbore, depth_through, origin, span)
    }

    fn array_linear(
        &self,
        feature: &SolidShape,
        axis: [f64; 3],
        count: usize,
        spacing: f64,
    ) -> SolidShape {
        if count == 0 {
            return SolidShape::empty("empty_linear_array");
        }
        let mut instances = Vec::with_capacity(count);
        for i in 0..count {
            let d = (i as f64) * spacing;
            let mat = Mat4::translate(axis[0] * d, axis[1] * d, axis[2] * d);
            instances.push(transform_solid(feature, mat));
        }
        union_solids(instances, &format!("{}_linear_array", feature.part_name))
    }

    fn array_polar(
        &self,
        feature: &SolidShape,
        axis: [f64; 3],
        count: usize,
        radius: Option<f64>,
        start_angle_deg: f64,
    ) -> SolidShape {
        if count == 0 {
            return SolidShape::empty("empty_polar_array");
        }
        let mut instances = Vec::with_capacity(count);
        let feat_bb = feature.csg.bbox();
        let feat_cx = 0.5 * (feat_bb.min[0] + feat_bb.max[0]);
        let feat_cy = 0.5 * (feat_bb.min[1] + feat_bb.max[1]);
        let needs_radial_offset =
            radius.is_some() && (feat_cx * feat_cx + feat_cy * feat_cy).sqrt() < 1e-3;

        for i in 0..count {
            let angle_deg = start_angle_deg + (360.0 * i as f64) / (count as f64);
            let rot = Mat4::rotate_axis(axis, angle_deg.to_radians());
            let mat = if needs_radial_offset {
                let r = radius.unwrap();
                rot.mul_mat(Mat4::translate(r, 0.0, 0.0))
            } else {
                rot
            };
            instances.push(transform_solid(feature, mat));
        }
        union_solids(instances, &format!("{}_polar_array", feature.part_name))
    }

    fn boolean_union(&self, items: Vec<SolidShape>, name: &str) -> SolidShape {
        union_solids(items, name)
    }

    fn boolean_subtract(&self, base: SolidShape, tools: Vec<SolidShape>) -> SolidShape {
        if let Some(cut) = cut_analytic_countersink(&base, &tools) {
            return cut.unwrap_or_else(|_| SolidShape::empty(base.part_name));
        }
        subtract_solids(base, tools)
    }

    /// R03: Checks finite coordinates, positive volume, non-empty face boundary loops,
    /// and exactly one half-edge in each direction per undirected mesh edge.
    fn check_solid(&self, shape: &SolidShape) -> CheckReport {
        #[cfg(feature = "occt-ffi")]
        if let KernelPayload::Occt(handle) = &shape.payload {
            return handle.report(shape);
        }
        if matches!(shape.payload, KernelPayload::TriMesh) {
            let watertight = shape.csg.is_closed_mesh();
            return CheckReport {
                watertight,
                volume_mm3: if !watertight {
                    0.0
                } else if shape.components.is_empty() {
                    shape.csg.compute_volume()
                } else {
                    shape.components.iter().map(|part| part.volume_mm3).sum()
                },
                surface_area_mm2: shape.faces.iter().map(|f| f.area_mm2).sum(),
                bbox_mm: shape.csg.bbox(),
                face_count: shape.faces.len(),
                edge_count: shape.edges.len(),
                // The mesh importer supplies manifold status, not an edge count.
                open_edge_count: 0,
                issues: if watertight {
                    vec![]
                } else {
                    vec![KernelError::OpenShell.to_string()]
                },
            };
        }
        let mut issues = Vec::new();
        let bbox_mm = shape.csg.bbox();
        let surface_area_mm2: f64 = shape.faces.iter().map(|f| f.area_mm2).sum();

        let mut has_nan = false;
        let mut missing_loop = false;
        type VertexKey = (i64, i64, i64);
        let mut edge_counts: HashMap<(VertexKey, VertexKey), [usize; 2]> = HashMap::new();

        let quant = |x: f64, y: f64, z: f64| -> (i64, i64, i64) {
            (
                (x * 10_000.0).round() as i64,
                (y * 10_000.0).round() as i64,
                (z * 10_000.0).round() as i64,
            )
        };

        for f in &shape.faces {
            if f.vertices.iter().any(|v| !v.is_finite()) {
                has_nan = true;
                break;
            }
            if f.outer_loop.len() < 3 || f.indices.is_empty() {
                missing_loop = true;
            }
            let v_count = f.vertices.len() / 3;
            for tri in f.indices.chunks_exact(3) {
                let i0 = tri[0] as usize;
                let i1 = tri[1] as usize;
                let i2 = tri[2] as usize;
                if i0 >= v_count || i1 >= v_count || i2 >= v_count {
                    continue;
                }
                let k0 = quant(
                    f.vertices[i0 * 3],
                    f.vertices[i0 * 3 + 1],
                    f.vertices[i0 * 3 + 2],
                );
                let k1 = quant(
                    f.vertices[i1 * 3],
                    f.vertices[i1 * 3 + 1],
                    f.vertices[i1 * 3 + 2],
                );
                let k2 = quant(
                    f.vertices[i2 * 3],
                    f.vertices[i2 * 3 + 1],
                    f.vertices[i2 * 3 + 2],
                );
                for (a, b) in [(k0, k1), (k1, k2), (k2, k0)] {
                    if a < b {
                        edge_counts.entry((a, b)).or_default()[0] += 1;
                    } else if b < a {
                        edge_counts.entry((b, a)).or_default()[1] += 1;
                    }
                }
            }
        }

        let mut open_edge_count = 0usize;
        let mut non_manifold_edge_count = 0usize;
        for &[forward_count, reverse_count] in edge_counts.values() {
            open_edge_count += forward_count.abs_diff(reverse_count);
            if forward_count > 1 || reverse_count > 1 {
                non_manifold_edge_count += 1;
            }
        }

        if has_nan {
            issues.push("mesh contains non-finite coordinates".to_string());
        }
        if shape.faces.is_empty() {
            issues.push("solid has zero B-Rep faces".to_string());
        }
        if missing_loop {
            issues.push("face has empty or degenerate boundary loop".to_string());
        }
        if open_edge_count > 0 {
            issues.push(format!(
                "open boundary shell: {open_edge_count} unpaired directed half-edge(s)"
            ));
        }
        if non_manifold_edge_count > 0 {
            issues.push(format!(
                "non-manifold shell: {non_manifold_edge_count} edge(s) have multiple incident half-edges in the same direction"
            ));
        }
        let internal_union_face_count = count_unstitched_union_internal_faces(shape);
        if internal_union_face_count > 0 {
            issues.push(format!(
                "non-manifold union: {internal_union_face_count} internal penetrating face(s) remain from unstitched overlapping solids (use the OCCT kernel for exact boolean union)"
            ));
        }
        let closed_boundary = !has_nan
            && !shape.faces.is_empty()
            && !missing_loop
            && open_edge_count == 0
            && non_manifold_edge_count == 0
            && internal_union_face_count == 0;
        let volume_mm3 = if closed_boundary && matches!(shape.csg, CsgNode::Subtract { .. }) {
            shape.csg.exact_subtraction_volume().unwrap_or_else(|| {
                // A coarse lattice can miss thin, widely separated pieces.
                signed_mesh_volume(shape.faces.iter().flat_map(BRepFace::mesh_triangles))
            })
        } else if !shape.components.is_empty() {
            shape.components.iter().map(|c| c.volume_mm3).sum()
        } else {
            shape.csg.compute_volume()
        };
        if volume_mm3 <= 1e-6 {
            issues.push("solid has zero or negative volume".to_string());
        }
        let watertight = closed_boundary && volume_mm3 > 1e-6;

        CheckReport {
            watertight,
            volume_mm3,
            surface_area_mm2,
            bbox_mm,
            face_count: shape.faces.len(),
            edge_count: shape.edges.len(),
            open_edge_count,
            issues,
        }
    }

    fn export_step(&self, shape: &SolidShape) -> Result<String, String> {
        export_step_ap242(shape)
    }
}

fn bboxes_overlap_positive(a: &BBox3, b: &BBox3, eps: f64) -> bool {
    (0..3).all(|k| a.min[k].max(b.min[k]) + eps < a.max[k].min(b.max[k]))
}

/// Counts faces in an analytic `CsgNode::Union` that lie strictly inside the union's
/// own volume (both sides of a face triangle are inside `shape.csg`) when at least
/// one pair of union operands has positive-volume AABB overlap.
fn collect_union_leaves<'a>(node: &'a CsgNode, out: &mut Vec<&'a CsgNode>) {
    if let CsgNode::Union(children) = node {
        for child in children {
            collect_union_leaves(child, out);
        }
    } else {
        out.push(node);
    }
}

fn count_unstitched_union_internal_faces(shape: &SolidShape) -> usize {
    let CsgNode::Union(_) = &shape.csg else {
        return 0;
    };
    if !shape.components.is_empty() {
        return 0;
    }
    let mut leaves = Vec::new();
    collect_union_leaves(&shape.csg, &mut leaves);
    if leaves.len() < 2 {
        return 0;
    }
    let bboxes: Vec<BBox3> = leaves.iter().map(|node| node.bbox()).collect();
    let has_overlap = (0..bboxes.len()).any(|i| {
        ((i + 1)..bboxes.len()).any(|j| bboxes_overlap_positive(&bboxes[i], &bboxes[j], 1e-4))
    });
    if !has_overlap {
        return 0;
    }

    let mut internal_faces = 0usize;
    for face in &shape.faces {
        // Curved tessellations (e.g. 32-gon cylinders) sit inside the exact analytic
        // surface by a sagitta of r * (1 - cos(pi/32)) ~= 0.0048 * r; probe past it
        // so exterior curved walls are not misclassified as buried internal faces.
        let probe_eps = match (face.surface_type, face.radius_hint) {
            (SurfaceType::Plane, _) => 1e-3,
            (_, Some(r)) if r.is_finite() && r > 0.0 => (0.015 * r).max(1e-2),
            _ => 1e-2,
        };
        let v_count = face.vertices.len() / 3;
        let mut face_is_internal = false;
        for tri in face.indices.chunks_exact(3) {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= v_count || i1 >= v_count || i2 >= v_count {
                continue;
            }
            let p0 = [
                face.vertices[i0 * 3],
                face.vertices[i0 * 3 + 1],
                face.vertices[i0 * 3 + 2],
            ];
            let p1 = [
                face.vertices[i1 * 3],
                face.vertices[i1 * 3 + 1],
                face.vertices[i1 * 3 + 2],
            ];
            let p2 = [
                face.vertices[i2 * 3],
                face.vertices[i2 * 3 + 1],
                face.vertices[i2 * 3 + 2],
            ];
            let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
            let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
            let n = [
                e1[1] * e2[2] - e1[2] * e2[1],
                e1[2] * e2[0] - e1[0] * e2[2],
                e1[0] * e2[1] - e1[1] * e2[0],
            ];
            let n_len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if !n_len.is_finite() || n_len <= 1e-8 {
                continue;
            }
            let inv = 1.0 / n_len;
            let u = [n[0] * inv, n[1] * inv, n[2] * inv];
            let c = [
                (p0[0] + p1[0] + p2[0]) / 3.0,
                (p0[1] + p1[1] + p2[1]) / 3.0,
                (p0[2] + p1[2] + p2[2]) / 3.0,
            ];
            let front = [
                c[0] + u[0] * probe_eps,
                c[1] + u[1] * probe_eps,
                c[2] + u[2] * probe_eps,
            ];
            let back = [
                c[0] - u[0] * probe_eps,
                c[1] - u[1] * probe_eps,
                c[2] - u[2] * probe_eps,
            ];
            if shape.csg.contains(front) && shape.csg.contains(back) {
                face_is_internal = true;
                break;
            }
        }
        if face_is_internal {
            internal_faces += 1;
        }
    }
    internal_faces
}

/// Complete list of C ABI operator symbol names exposed by `cpp/occt-bridge`.
pub const OCCT_BRIDGE_SUPPORTED_OPS: &[&str] = &[
    "occt_bridge_version",
    "occt_bridge_take_last_error",
    "occt_bridge_clear_last_error",
    "occt_bridge_make_box",
    "occt_bridge_make_cylinder",
    "occt_bridge_boolean_cut",
    "occt_bridge_boolean_union",
    "occt_bridge_boolean_union_many",
    "occt_bridge_boolean_intersect",
    "occt_bridge_fillet_all",
    "occt_bridge_chamfer_all",
    "occt_bridge_fillet_edges",
    "occt_bridge_chamfer_edges",
    "occt_bridge_shell",
    "occt_bridge_extrude_polygon",
    "occt_bridge_check",
    "occt_bridge_check_diagnostics",
    "occt_bridge_check_assembly_interferences",
    "occt_bridge_export_step",
    "occt_bridge_free",
    "occt_bridge_import_file",
    "occt_bridge_get_components",
    "occt_bridge_mesh_and_query_counts",
    "occt_bridge_extract_tessellation",
    "occt_bridge_transform",
    "occt_bridge_revolve_polygon",
    "occt_bridge_make_cylinder_axis",
    "occt_bridge_sweep_polygon",
    "occt_bridge_loft_polygons",
    "occt_bridge_make_sphere",
    "occt_bridge_make_torus",
    "occt_bridge_split_solid",
    "occt_bridge_section_plane",
    "occt_bridge_make_half_space",
    "occt_bridge_shell_faces",
    "occt_bridge_variable_fillet_edges",
    "occt_bridge_revolve_profile",
    "occt_bridge_sweep_profile",
    "occt_bridge_sweep_curve_profile",
    "occt_bridge_sweep_curve_polygon",
    "occt_bridge_loft_profiles",
    "occt_bridge_sweep_profile_loops",
    "occt_bridge_sweep_curve_profile_loops",
    "occt_bridge_loft_profiles_loops",
    "occt_bridge_sew_quad_grids",
    "occt_bridge_distance_extrema",
    "occt_bridge_get_last_history",
    "occt_bridge_compute_section_hlr",
    "occt_bridge_free_section_hlr",
];

/// Descriptor for a single C++20 OpenCASCADE dynamic FFI operator contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OcctBridgeOpDescriptor {
    pub symbol: &'static str,
    pub category: &'static str,
    pub mutates_registry: bool,
}

/// Structured descriptors for all supported `occt-bridge` C ABI operators.
pub const OCCT_BRIDGE_OP_DESCRIPTORS: &[OcctBridgeOpDescriptor] = &[
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_take_last_error",
        category: "meta",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_clear_last_error",
        category: "meta",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_version",
        category: "meta",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_make_box",
        category: "primitive",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_make_cylinder",
        category: "primitive",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_boolean_cut",
        category: "boolean",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_boolean_union",
        category: "boolean",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_boolean_union_many",
        category: "boolean",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_boolean_intersect",
        category: "boolean",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_fillet_all",
        category: "dressup",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_chamfer_all",
        category: "dressup",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_fillet_edges",
        category: "dressup",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_chamfer_edges",
        category: "dressup",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_shell",
        category: "dressup",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_extrude_polygon",
        category: "sketch_feature",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_check",
        category: "inspection",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_check_diagnostics",
        category: "inspection",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_check_assembly_interferences",
        category: "inspection",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_export_step",
        category: "exchange",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_free",
        category: "lifecycle",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_import_file",
        category: "exchange",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_get_components",
        category: "assembly",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_mesh_and_query_counts",
        category: "tessellation",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_extract_tessellation",
        category: "tessellation",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_transform",
        category: "placement",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_revolve_polygon",
        category: "sketch_feature",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_make_cylinder_axis",
        category: "primitive",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_sweep_polygon",
        category: "sketch_feature",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_loft_polygons",
        category: "sketch_feature",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_make_sphere",
        category: "primitive",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_make_torus",
        category: "primitive",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_split_solid",
        category: "boolean",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_section_plane",
        category: "sketch_feature",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_make_half_space",
        category: "primitive",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_shell_faces",
        category: "dressup",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_variable_fillet_edges",
        category: "dressup",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_revolve_profile",
        category: "sketch_feature",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_sweep_profile",
        category: "sketch_feature",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_sweep_curve_profile",
        category: "freeform",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_sweep_curve_polygon",
        category: "freeform",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_loft_profiles",
        category: "sketch_feature",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_sweep_profile_loops",
        category: "sketch_feature",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_sweep_curve_profile_loops",
        category: "freeform",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_loft_profiles_loops",
        category: "sketch_feature",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_sew_quad_grids",
        category: "freeform",
        mutates_registry: true,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_distance_extrema",
        category: "inspection",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_get_last_history",
        category: "inspection",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_compute_section_hlr",
        category: "inspection",
        mutates_registry: false,
    },
    OcctBridgeOpDescriptor {
        symbol: "occt_bridge_free_section_hlr",
        category: "inspection",
        mutates_registry: false,
    },
];

/// Returns true if the given C ABI symbol name is supported by `cpp/occt-bridge`.
pub fn is_occt_bridge_op_supported(symbol: &str) -> bool {
    OCCT_BRIDGE_SUPPORTED_OPS.contains(&symbol)
}

/// Converts a `SketchPlane` to the C ABI `plane_code` expected by `occt_bridge_extrude_polygon`.
pub const fn sketch_plane_to_occt_code(plane: SketchPlane) -> i32 {
    match plane {
        SketchPlane::Xy => 0,
        SketchPlane::Xz => 1,
        SketchPlane::Yz => 2,
    }
}

/// Converts a C ABI `plane_code` (`0 = XY`, `1 = XZ`, `2 = YZ`) into a `SketchPlane`.
pub fn occt_code_to_sketch_plane(plane_code: i32) -> Result<SketchPlane, String> {
    match plane_code {
        0 => Ok(SketchPlane::Xy),
        1 => Ok(SketchPlane::Xz),
        2 => Ok(SketchPlane::Yz),
        other => Err(format!(
            "invalid occt_bridge plane_code {other}: expected 0 (XY), 1 (XZ), or 2 (YZ)"
        )),
    }
}

/// Pre-validates non-null shape handles for binary boolean operators (`cut`, `union`, `intersect`).
pub fn validate_occt_bridge_boolean_handles(
    base_handle: u64,
    tool_handle: u64,
) -> Result<(), String> {
    if base_handle == 0 {
        return Err("occt_bridge boolean base_handle must be non-zero".to_string());
    }
    if tool_handle == 0 {
        return Err("occt_bridge boolean tool_handle must be non-zero".to_string());
    }
    Ok(())
}

/// Pre-validates handle and positive radius/distance for `occt_bridge_fillet_all` and `occt_bridge_chamfer_all`.
pub fn validate_occt_bridge_edge_dressup(
    handle: u64,
    value_mm: f64,
    op_name: &str,
) -> Result<(), String> {
    if handle == 0 {
        return Err(format!("{op_name} requires a non-zero shape handle"));
    }
    if !value_mm.is_finite() || value_mm <= 0.0 {
        return Err(format!(
            "{op_name} requires a finite positive dimension in mm (got {value_mm})"
        ));
    }
    Ok(())
}

/// Pre-validates handle, positive wall thickness, and non-zero opening normal for `occt_bridge_shell`.
pub fn validate_occt_bridge_shell_params(
    handle: u64,
    thickness_mm: f64,
    open_normal: [f64; 3],
) -> Result<[f64; 3], String> {
    if handle == 0 {
        return Err("occt_bridge_shell requires a non-zero shape handle".to_string());
    }
    if !thickness_mm.is_finite() || thickness_mm <= 0.0 {
        return Err(format!(
            "occt_bridge_shell requires a finite positive thickness (got {thickness_mm})"
        ));
    }
    if open_normal.iter().any(|v| !v.is_finite()) {
        return Err("occt_bridge_shell requires finite opening normal coordinates".to_string());
    }
    let norm_sq = open_normal[0] * open_normal[0]
        + open_normal[1] * open_normal[1]
        + open_normal[2] * open_normal[2];
    if !norm_sq.is_finite() || norm_sq <= 1.0e-12 {
        return Err("occt_bridge_shell requires a non-zero opening normal vector".to_string());
    }
    let inv_len = 1.0 / norm_sq.sqrt();
    Ok([
        open_normal[0] * inv_len,
        open_normal[1] * inv_len,
        open_normal[2] * inv_len,
    ])
}

/// Pre-validates polygon extrusion parameters for `occt_bridge_extrude_polygon` and returns
/// the flattened `(plane_code, xy_pairs)` buffer ready for FFI invocation.
pub fn validate_occt_bridge_extrude_polygon_params(
    plane: SketchPlane,
    polygon_2d: &[[f64; 2]],
    height_mm: f64,
) -> Result<(i32, Vec<f64>), String> {
    if polygon_2d.len() < 3 {
        return Err(format!(
            "occt_bridge_extrude_polygon requires at least 3 vertices (got {})",
            polygon_2d.len()
        ));
    }
    if !height_mm.is_finite() || height_mm.abs() <= 1.0e-9 {
        return Err(format!(
            "occt_bridge_extrude_polygon requires a finite non-zero height (got {height_mm})"
        ));
    }
    let mut flat_xy = Vec::with_capacity(polygon_2d.len() * 2);
    let mut double_area = 0.0;
    for (i, pt) in polygon_2d.iter().enumerate() {
        if !pt[0].is_finite() || !pt[1].is_finite() {
            return Err(format!(
                "occt_bridge_extrude_polygon vertex {i} has non-finite coordinates"
            ));
        }
        flat_xy.push(pt[0]);
        flat_xy.push(pt[1]);
        let next = &polygon_2d[(i + 1) % polygon_2d.len()];
        double_area += pt[0] * next[1] - next[0] * pt[1];
    }
    if double_area.abs() <= 1.0e-9 {
        return Err("occt_bridge_extrude_polygon rejects zero-area collinear polygon".to_string());
    }
    Ok((sketch_plane_to_occt_code(plane), flat_xy))
}

fn invalid_construction(message: String) -> KernelOperationError {
    KernelError::OperationFailed(message).into()
}

fn all_finite(values: &[f64]) -> bool {
    values.iter().all(|value| value.is_finite())
}

fn validate_box_params(size: [f64; 3], origin: [f64; 3]) -> Result<(), KernelOperationError> {
    if !all_finite(&size) || !all_finite(&origin) || size.iter().any(|&extent| extent <= 0.0) {
        return Err(invalid_construction(format!(
            "box requires finite positive size and finite origin (got size {size:?}, origin {origin:?})"
        )));
    }
    Ok(())
}

fn validate_cylinder_params(
    diameter: f64,
    height: f64,
    origin: [f64; 3],
    axis: [f64; 3],
) -> Result<(), KernelOperationError> {
    if !all_finite(&[diameter, height]) || diameter <= 0.0 || height <= 0.0 {
        return Err(invalid_construction(format!(
            "cylinder requires a finite positive diameter and height (got d={diameter}, h={height})"
        )));
    }
    let length = axis[0].hypot(axis[1]).hypot(axis[2]);
    if !all_finite(&origin) || !length.is_finite() || length <= 1.0e-12 {
        return Err(invalid_construction(format!(
            "cylinder requires a finite origin and a finite nonzero axis (got origin {origin:?}, axis {axis:?})"
        )));
    }
    Ok(())
}

fn polygon_area_2d_abs(poly: &[[f64; 2]]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let j = (i + 1) % poly.len();
        sum += poly[i][0] * poly[j][1] - poly[j][0] * poly[i][1];
    }
    0.5 * sum.abs()
}

fn validate_revolve_params(
    polygon_2d: &[[f64; 2]],
    axis: [f64; 3],
    angle_deg: f64,
) -> Result<(), KernelOperationError> {
    if polygon_2d.len() < 3 || polygon_2d.iter().any(|p| !all_finite(p)) {
        return Err(invalid_construction(
            "revolve requires a finite polygon with at least 3 vertices".into(),
        ));
    }
    let length = axis[0].hypot(axis[1]).hypot(axis[2]);
    if !length.is_finite() || length <= 1.0e-12 {
        return Err(invalid_construction(format!(
            "revolve requires a finite nonzero axis (got {axis:?})"
        )));
    }
    if !angle_deg.is_finite() || angle_deg == 0.0 || angle_deg.abs() > 360.0 {
        return Err(invalid_construction(format!(
            "revolve angle must be finite, nonzero and at most 360 degrees (got {angle_deg})"
        )));
    }
    Ok(())
}

/// Reject an empty construction result instead of passing it downstream.
fn constructed_or_error(shape: SolidShape, what: &str) -> Result<SolidShape, KernelOperationError> {
    if matches!(shape.csg, CsgNode::Empty) && shape.faces.is_empty() {
        return Err(invalid_construction(format!(
            "{what} construction produced an empty solid"
        )));
    }
    Ok(shape)
}
