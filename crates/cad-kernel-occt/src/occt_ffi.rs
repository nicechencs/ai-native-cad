//! C++ OpenCASCADE (OCCT) dynamic FFI bridge declarations.
//! Enabled only with `--features occt-ffi` when linking against `cpp/occt-bridge`.

use crate::{
    AssemblyInterference, AssemblyInterferenceKind, BBox3, BRepEdge, BRepFace, BrepDiagnostics,
    CheckReport, ComponentMeta, CsgNode, CurveType, ExactDistanceExtrema, KernelError,
    KernelFaceHistory, KernelOperationError, KernelPayload, Mat4, NativeSolidKind,
    NativeSolidSummary, OcctImportFormat, OcctImportMetadata, OcctNativeError, OcctRepairOptions,
    OcctRepairReport, ProfileFrame3D, ProfileLoop2D, ProfileSegment2D, SketchPlane, SolidShape,
    SplitStepArtifact, SurfaceType, SweepSpine3D,
    brep_gen::{transform_preview, transform_preview_geometry},
    freeform::{BsplineLoftSpec, DraftFacesSpec, QuadGridSurfaceSpec, VariableFilletSpec},
    sketch_plane_to_occt_code,
};
use cad_syntax::Span;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{CString, c_char, c_double, c_int, c_void};
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub use crate::OcctImportOptions;
pub use crate::brep_kernel::{EXPECTED_OCCT_ABI_VERSION, validate_occt_abi_version};

pub const OCCT_OK: i32 = 0;
pub const OCCT_ERR_BUFFER_TOO_SMALL: i32 = -10;

/// Resolve and invoke `aicad_kernel_abi_version` from the loaded `occt_bridge`
/// dynamic library, verifying it matches [`EXPECTED_OCCT_ABI_VERSION`].
pub fn verify_abi_handshake() -> Result<u32, KernelError> {
    use std::sync::OnceLock;
    static HANDSHAKE: OnceLock<Result<u32, String>> = OnceLock::new();
    match HANDSHAKE.get_or_init(|| {
        validate_occt_abi_version(resolve_kernel_abi_version()).map_err(|err| err.to_string())
    }) {
        Ok(version) => Ok(*version),
        Err(message) => Err(KernelError::OperationFailed(message.clone())),
    }
}

#[cfg(windows)]
fn resolve_kernel_abi_version() -> Option<u32> {
    use std::ffi::c_void;
    use std::ptr;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(module_name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, proc_name: *const c_char) -> *const c_void;
    }

    let dll_name: Vec<u16> = "occt_bridge.dll".encode_utf16().chain([0]).collect();
    // SAFETY: `dll_name` is NUL-terminated UTF-16; `GetModuleHandleW` does not increment refcount.
    let module = unsafe {
        let m = GetModuleHandleW(dll_name.as_ptr());
        if !m.is_null() {
            m
        } else {
            GetModuleHandleW(ptr::null())
        }
    };
    if module.is_null() {
        return None;
    }
    let symbol = c"aicad_kernel_abi_version";
    // SAFETY: `module` is a valid loaded module handle and `symbol` is NUL-terminated ASCII.
    let proc = unsafe { GetProcAddress(module, symbol.as_ptr()) };
    if proc.is_null() {
        return None;
    }
    // SAFETY: `aicad_kernel_abi_version` has C signature `uint32_t aicad_kernel_abi_version(void)`.
    let func: unsafe extern "C" fn() -> u32 = unsafe { std::mem::transmute(proc) };
    Some(unsafe { func() })
}

#[cfg(unix)]
fn resolve_kernel_abi_version() -> Option<u32> {
    use std::ffi::c_void;

    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    #[cfg(target_os = "macos")]
    const RTLD_DEFAULT: *mut c_void = (-2isize) as *mut c_void;
    #[cfg(not(target_os = "macos"))]
    const RTLD_DEFAULT: *mut c_void = std::ptr::null_mut();

    let symbol = c"aicad_kernel_abi_version";
    // SAFETY: `RTLD_DEFAULT` searches loaded shared libraries and `symbol` is NUL-terminated.
    let proc = unsafe { dlsym(RTLD_DEFAULT, symbol.as_ptr()) };
    if proc.is_null() {
        return None;
    }
    // SAFETY: `aicad_kernel_abi_version` has C signature `uint32_t aicad_kernel_abi_version(void)`.
    let func: unsafe extern "C" fn() -> u32 = unsafe { std::mem::transmute(proc) };
    Some(unsafe { func() })
}

#[cfg(not(any(windows, unix)))]
fn resolve_kernel_abi_version() -> Option<u32> {
    None
}

#[derive(Debug, Clone, Default)]
#[repr(C)]
pub struct OcctBridgeBBox {
    pub min: [c_double; 3],
    pub max: [c_double; 3],
}

#[derive(Debug, Clone, Default)]
#[repr(C)]
pub struct OcctBridgeMetrics {
    pub watertight: c_int,
    pub volume_mm3: c_double,
    pub bbox: OcctBridgeBBox,
    pub face_count: c_int,
    pub edge_count: c_int,
}

#[repr(C)]
struct OcctBrepDiagnosticsRaw {
    default_valid: i32,
    exact_valid: i32,
    closed_shells: i32,
    manifold_edges: i32,
    open_shell_count: i32,
    self_intersection_pairs: i32,
    has_solid_overlap: i32,
    measured_volume_mm3: f64,
    summary: [c_char; 256],
}

#[derive(Clone)]
#[repr(C)]
struct OcctAssemblyInterferenceRaw {
    body_a: i32,
    body_b: i32,
    kind: i32,
    _reserved: i32,
    overlap_volume_mm3: f64,
    clearance_mm: f64,
    name_a: [c_char; 128],
    name_b: [c_char; 128],
}

#[repr(C)]
pub struct OcctImportMetadataRaw {
    pub unit_detected: [c_char; 16],
    pub is_watertight_solid: i32,
    pub open_shell_count: i32,
    pub component_count: i32,
}

#[derive(Default)]
#[repr(C)]
pub struct OcctTessellationCounts {
    pub face_count: i32,
    pub total_vertices: u32,
    pub total_indices: u32,
}

#[derive(Clone, Default)]
#[repr(C)]
pub struct OcctFaceDescriptor {
    pub face_index: i32,
    pub surface_kind: i32,
    pub normal_or_axis: [f64; 3],
    pub origin_or_center: [f64; 3],
    pub radius_mm: f64,
    pub area_mm2: f64,
    pub tri_vertex_offset: u32,
    pub tri_vertex_count: u32,
    pub tri_index_offset: u32,
    pub tri_index_count: u32,
}

#[derive(Clone)]
#[repr(C)]
pub struct OcctComponentDescriptor {
    pub component_id: [c_char; 128],
    pub part_name: [c_char; 128],
    pub transform_col_major: [f64; 16],
    pub shape_handle: u64,
}

#[derive(Clone)]
#[repr(C)]
struct OcctSolidDescriptorRaw {
    solid_index: i32,
    component_index: i32,
    topology_kind: i32,
    is_watertight: i32,
    is_valid_brep: i32,
    is_manifold: i32,
    face_count: i32,
    edge_count: i32,
    free_edge_count: i32,
    non_manifold_edge_count: i32,
    shell_count: i32,
    plane_face_count: i32,
    cylinder_face_count: i32,
    cone_face_count: i32,
    sphere_face_count: i32,
    torus_face_count: i32,
    bspline_face_count: i32,
    other_face_count: i32,
    volume_mm3: f64,
    surface_area_mm2: f64,
    bbox: OcctBridgeBBox,
    part_name: [c_char; 128],
    shape_handle: u64,
}

#[derive(Clone, Default)]
#[repr(C)]
struct OcctRepairReportRaw {
    solids_before: i32,
    solids_after: i32,
    open_shells_before: i32,
    open_shells_after: i32,
    free_faces_before: i32,
    free_faces_after: i32,
    free_edges_before: i32,
    free_edges_after: i32,
    non_manifold_edges_before: i32,
    non_manifold_edges_after: i32,
    duplicated_shared_faces: i32,
    synthesized_cap_faces: i32,
    canonical_faces_converted: i32,
    repaired_watertight: i32,
}

#[derive(Default)]
#[repr(C)]
struct OcctBridgeSymmetricDifference {
    candidate_only_mm3: f64,
    reference_only_mm3: f64,
    reference_volume_mm3: f64,
}

#[repr(C)]
struct OcctBridgeLastError {
    status_code: i32,
    operation: [c_char; 64],
    message: [c_char; 512],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct OcctProfileSegment2D {
    kind: i32,
    reserved: i32,
    u0: f64,
    v0: f64,
    u1: f64,
    v1: f64,
    u_mid: f64,
    v_mid: f64,
}

#[repr(C)]
struct OcctEllipse2DDesc {
    center_u: f64,
    center_v: f64,
    rx: f64,
    ry: f64,
    rotation_rad: f64,
    start_rad: f64,
    end_rad: f64,
    full_ellipse: i32,
    ccw: i32,
}

#[repr(C)]
struct OcctBSpline2DDesc {
    degree: i32,
    closed: i32,
    rational: i32,
    pole_offset: i32,
    pole_count: i32,
    weight_offset: i32,
    knot_offset: i32,
    mult_offset: i32,
    knot_count: i32,
}

#[repr(C)]
struct OcctProfileAuxBuffer {
    doubles: *const f64,
    double_count: i32,
    ints: *const i32,
    int_count: i32,
    ellipses: *const OcctEllipse2DDesc,
    ellipse_count: i32,
    bsplines: *const OcctBSpline2DDesc,
    bspline_count: i32,
}

#[repr(C)]
#[derive(Default)]
struct OcctDistanceExtremaResult {
    min_distance_mm: f64,
    witness_a: [f64; 3],
    witness_b: [f64; 3],
    intersects: i32,
    penetration_volume_mm3: f64,
}

#[repr(C)]
struct OcctProfileFrame3D {
    origin: [f64; 3],
    normal: [f64; 3],
    x_dir: [f64; 3],
}

impl From<ProfileFrame3D> for OcctProfileFrame3D {
    fn from(frame: ProfileFrame3D) -> Self {
        Self {
            origin: frame.origin_mm,
            normal: frame.normal,
            x_dir: frame.x_dir,
        }
    }
}

unsafe extern "C" {
    fn occt_bridge_make_sphere(cx: f64, cy: f64, cz: f64, radius_mm: f64) -> u64;
    fn occt_bridge_make_torus(
        cx: f64,
        cy: f64,
        cz: f64,
        ax: f64,
        ay: f64,
        az: f64,
        major_r_mm: f64,
        minor_r_mm: f64,
    ) -> u64;
    fn occt_bridge_split_solid(target: u64, tool: u64) -> u64;
    fn occt_bridge_section_plane(
        target: u64,
        ox: f64,
        oy: f64,
        oz: f64,
        nx: f64,
        ny: f64,
        nz: f64,
    ) -> u64;
    fn occt_bridge_make_half_space(ox: f64, oy: f64, oz: f64, nx: f64, ny: f64, nz: f64) -> u64;
    fn occt_bridge_shell_faces(
        target: u64,
        thickness_mm: f64,
        open_face_indices: *const u32,
        open_face_count: u32,
        outward: i32,
    ) -> u64;
    fn occt_bridge_variable_fillet_edges(
        target: u64,
        edge_indices: *const u32,
        r_start_mm: *const f64,
        r_end_mm: *const f64,
        count: u32,
    ) -> u64;
    fn occt_bridge_distance_extrema(a: u64, b: u64, out: *mut OcctDistanceExtremaResult) -> i32;
    fn occt_bridge_get_last_history(result: u64, out_json: *mut c_char, out_cap: u32) -> i32;
    fn occt_bridge_revolve_profile_ex(
        frame: *const OcctProfileFrame3D,
        segments: *const OcctProfileSegment2D,
        segment_count: i32,
        axis_origin: *const f64,
        axis_dir: *const f64,
        angle_deg: f64,
        aux: *const OcctProfileAuxBuffer,
    ) -> u64;
    fn occt_bridge_sweep_profile(
        frame: *const OcctProfileFrame3D,
        segments: *const OcctProfileSegment2D,
        segment_count: i32,
        path_xyz: *const f64,
        path_count: i32,
    ) -> u64;
    fn occt_bridge_sweep_curve_profile(
        frame: *const OcctProfileFrame3D,
        segments: *const OcctProfileSegment2D,
        segment_count: i32,
        curve_kind: i32,
        path_xyz: *const f64,
        path_count: i32,
        closed: i32,
        has_start_tangent: i32,
        start_tangent: *const f64,
        has_end_tangent: i32,
        end_tangent: *const f64,
        keep_normal: i32,
    ) -> u64;
    fn occt_bridge_sweep_curve_polygon(
        profile_xy: *const f64,
        profile_count: i32,
        curve_kind: i32,
        path_xyz: *const f64,
        path_count: i32,
        closed: i32,
        has_start_tangent: i32,
        start_tangent: *const f64,
        has_end_tangent: i32,
        end_tangent: *const f64,
        keep_normal: i32,
    ) -> u64;
    fn occt_bridge_loft_profiles(
        section_count: i32,
        frames: *const OcctProfileFrame3D,
        section_segment_counts: *const i32,
        segments: *const OcctProfileSegment2D,
        total_segment_count: i32,
        ruled: i32,
    ) -> u64;
    fn occt_bridge_sweep_profile_loops_ex(
        frame: *const OcctProfileFrame3D,
        segments: *const OcctProfileSegment2D,
        total_segment_count: i32,
        loop_segment_counts: *const i32,
        loop_is_outer: *const i32,
        loop_count: i32,
        path_xyz: *const f64,
        path_count: i32,
        aux: *const OcctProfileAuxBuffer,
    ) -> u64;
    fn occt_bridge_sweep_curve_profile_loops_ex(
        frame: *const OcctProfileFrame3D,
        segments: *const OcctProfileSegment2D,
        total_segment_count: i32,
        loop_segment_counts: *const i32,
        loop_is_outer: *const i32,
        loop_count: i32,
        curve_kind: i32,
        path_xyz: *const f64,
        path_count: i32,
        closed: i32,
        has_start_tangent: i32,
        start_tangent: *const f64,
        has_end_tangent: i32,
        end_tangent: *const f64,
        keep_normal: i32,
        aux: *const OcctProfileAuxBuffer,
    ) -> u64;
    fn occt_bridge_loft_profiles_loops_ex(
        section_count: i32,
        frames: *const OcctProfileFrame3D,
        section_loop_counts: *const i32,
        loop_segment_counts: *const i32,
        loop_is_outer: *const i32,
        total_loop_count: i32,
        segments: *const OcctProfileSegment2D,
        total_segment_count: i32,
        ruled: i32,
        aux: *const OcctProfileAuxBuffer,
    ) -> u64;
    fn occt_bridge_sew_quad_grids(
        patch_count: i32,
        nu_list: *const i32,
        nv_list: *const i32,
        xyz_grids: *const f64,
        sewing_tol_mm: f64,
        make_solid: i32,
    ) -> u64;

    fn occt_bridge_take_last_error(out: *mut OcctBridgeLastError) -> i32;
    pub fn occt_bridge_version() -> *const c_char;
    pub fn occt_bridge_make_box(
        dx: c_double,
        dy: c_double,
        dz: c_double,
        ox: c_double,
        oy: c_double,
        oz: c_double,
    ) -> u64;
    pub fn occt_bridge_make_cylinder(
        diameter: c_double,
        height: c_double,
        ox: c_double,
        oy: c_double,
        oz: c_double,
    ) -> u64;
    fn occt_bridge_classify_point_in_solid(handle: u64, point_mm: *const f64, tol_mm: f64) -> i32;
    fn occt_bridge_make_cone_axis(
        d1: f64,
        d2: f64,
        height: f64,
        origin: *const f64,
        axis: *const f64,
    ) -> u64;
    pub fn occt_bridge_boolean_cut(base_handle: u64, tool_handle: u64) -> u64;
    pub fn occt_bridge_boolean_cut_many(
        base_handle: u64,
        tool_handles: *const u64,
        tool_count: i32,
    ) -> u64;
    fn occt_bridge_make_cylinder_axis(
        diameter: c_double,
        height: c_double,
        origin: *const c_double,
        axis: *const c_double,
    ) -> u64;
    fn occt_bridge_sweep_polygon(
        profile_xy: *const c_double,
        profile_count: i32,
        path_xyz: *const c_double,
        path_count: i32,
    ) -> u64;
    fn occt_bridge_loft_polygons(
        section_count: i32,
        section_point_counts: *const i32,
        plane_codes: *const i32,
        offsets: *const c_double,
        xy_pairs: *const c_double,
        ruled: i32,
    ) -> u64;
    pub fn occt_bridge_boolean_union(base_handle: u64, tool_handle: u64) -> u64;
    fn occt_bridge_boolean_union_many(handles: *const u64, count: i32) -> u64;
    fn occt_bridge_make_compound(handles: *const u64, count: i32) -> u64;
    pub fn occt_bridge_boolean_intersect(base_handle: u64, tool_handle: u64) -> u64;
    fn occt_bridge_has_exact_interference() -> i32;
    fn occt_bridge_check_interference(
        a_handle: u64,
        b_handle: u64,
        min_clearance_mm: c_double,
        out_measurement: *mut c_double,
    ) -> i32;
    fn occt_bridge_measure_symmetric_difference(
        candidate_handle: u64,
        reference_handle: u64,
        out: *mut OcctBridgeSymmetricDifference,
    ) -> i32;
    fn occt_bridge_read_through_holes(
        handle: u64,
        count: i32,
        face_indices: *const i32,
        out_radii: *mut c_double,
    ) -> i32;
    fn occt_bridge_offset_through_hole(
        handle: u64,
        face_index: i32,
        delta_mm: f64,
        capacity: i32,
        out_source_indices: *mut i32,
        out_handle: *mut u64,
    ) -> i32;
    fn occt_bridge_move_through_hole(
        handle: u64,
        face_index: i32,
        offset_mm: *const f64,
        capacity: i32,
        out_source_indices: *mut i32,
        out_handle: *mut u64,
    ) -> i32;
    fn occt_bridge_delete_through_hole(
        handle: u64,
        face_index: i32,
        capacity: i32,
        out_source_indices: *mut i32,
        out_handle: *mut u64,
    ) -> i32;
    pub fn occt_bridge_fillet_all(handle: u64, radius: c_double) -> u64;
    pub fn occt_bridge_chamfer_all(handle: u64, distance: c_double) -> u64;
    pub fn occt_bridge_fillet_edges(
        handle: u64,
        radius: c_double,
        edge_indices: *const i32,
        edge_count: i32,
    ) -> u64;
    pub fn occt_bridge_chamfer_edges(
        handle: u64,
        distance: c_double,
        edge_indices: *const i32,
        edge_count: i32,
    ) -> u64;
    fn occt_bridge_chamfer_edges_asymmetric_on_face(
        handle: u64,
        d1: c_double,
        d2_or_angle_deg: c_double,
        mode: i32,
        edge_indices: *const i32,
        edge_count: i32,
        ref_normal: *const f64,
    ) -> u64;
    pub fn occt_bridge_shell(
        handle: u64,
        thickness: c_double,
        open_nx: c_double,
        open_ny: c_double,
        open_nz: c_double,
    ) -> u64;
    pub fn occt_bridge_shell_directed(
        handle: u64,
        thickness: c_double,
        open_nx: c_double,
        open_ny: c_double,
        open_nz: c_double,
        outward: i32,
    ) -> u64;
    pub fn occt_bridge_extrude_polygon(
        plane_code: c_int,
        xy_pairs: *const c_double,
        point_count: c_int,
        height: c_double,
        symmetric: c_int,
    ) -> u64;
    fn occt_bridge_extrude_profile_ex(
        plane_code: c_int,
        segments: *const OcctProfileSegment2D,
        total_segment_count: c_int,
        loop_segment_counts: *const c_int,
        loop_is_outer: *const c_int,
        loop_count: c_int,
        offset_mm: c_double,
        height: c_double,
        symmetric: c_int,
        aux: *const OcctProfileAuxBuffer,
    ) -> u64;
    pub fn occt_bridge_check(handle: u64, out_metrics: *mut OcctBridgeMetrics) -> c_int;
    fn occt_bridge_check_diagnostics(handle: u64, out_diag: *mut OcctBrepDiagnosticsRaw) -> i32;
    fn occt_bridge_check_assembly_interferences(
        handle: u64,
        min_clearance_mm: f64,
        out_pairs: *mut OcctAssemblyInterferenceRaw,
        max_pairs: i32,
    ) -> i32;
    pub fn occt_bridge_volume_centroid(handle: u64, out_mm: *mut f64) -> c_int;
    fn occt_bridge_export_iges(handle: u64, path_utf8: *const c_char) -> i32;
    pub fn occt_bridge_export_step_named(
        handle: u64,
        path_utf8: *const c_char,
        name_utf8: *const c_char,
    ) -> c_int;
    fn occt_bridge_export_step_assembly_colored(
        count: i32,
        handles: *const u64,
        names_utf8: *const *const c_char,
        colors_rgba: *const f64,
        assembly_name_utf8: *const c_char,
        path_utf8: *const c_char,
    ) -> c_int;
    pub fn occt_bridge_free(handle: u64);
    fn occt_bridge_serialize_bin(handle: u64, out_bytes: *mut *mut u8, out_len: *mut usize) -> i32;
    fn occt_bridge_free_bytes(ptr: *mut u8);
    fn occt_bridge_deserialize_bin(bytes: *const u8, len: usize) -> u64;
    fn occt_bridge_purge_memory();
    pub fn occt_bridge_import_file(
        path_utf8: *const c_char,
        format: i32,
        opts: *const OcctImportOptions,
        out_meta: *mut OcctImportMetadataRaw,
        err_buf: *mut c_char,
        err_buf_len: i32,
    ) -> u64;
    pub fn occt_bridge_get_components(
        root_handle: u64,
        out_items: *mut OcctComponentDescriptor,
        max_items: i32,
    ) -> i32;
    fn occt_bridge_get_component_prototypes(
        root_handle: u64,
        out_indices: *mut i32,
        capacity: i32,
    ) -> i32;
    pub fn occt_bridge_mesh_and_query_counts(
        handle: u64,
        opts: *const OcctImportOptions,
        out_counts: *mut OcctTessellationCounts,
    ) -> i32;
    pub fn occt_bridge_extract_tessellation(
        handle: u64,
        max_faces: i32,
        max_vertices: u32,
        max_indices: u32,
        out_faces: *mut OcctFaceDescriptor,
        out_positions_mm: *mut f64,
        out_normals: *mut f64,
        out_indices: *mut u32,
    ) -> i32;
    pub fn occt_bridge_transform(handle: u64, mat_col_major: *const f64) -> u64;
    pub fn occt_bridge_revolve_polygon(
        plane_code: c_int,
        xy_pairs: *const f64,
        point_count: c_int,
        axis_origin: *const f64,
        axis_dir: *const f64,
        angle_deg: f64,
    ) -> u64;
    fn occt_bridge_make_bspline_loft(
        section_count: i32,
        section_point_counts: *const i32,
        xyz_points: *const f64,
        make_solid: i32,
        ruled: i32,
    ) -> u64;
    fn occt_bridge_draft_faces(
        handle: u64,
        draft_angle_deg: f64,
        pull_dir: *const f64,
        neutral_origin: *const f64,
        neutral_normal: *const f64,
    ) -> u64;
    fn occt_bridge_draft_selected_faces(
        handle: u64,
        draft_angle_deg: f64,
        pull_dir: *const f64,
        neutral_origin: *const f64,
        neutral_normal: *const f64,
        face_indices: *const i32,
        face_count: i32,
    ) -> u64;
    fn occt_bridge_variable_fillet(handle: u64, r_start_mm: f64, r_end_mm: f64) -> u64;
    fn occt_bridge_quad_grid_to_bspline_surface(
        nu: i32,
        nv: i32,
        xyz_grid: *const f64,
        thickness_mm: f64,
    ) -> u64;
    fn occt_bridge_inspect_solids(
        handle: u64,
        include_handles: i32,
        out_items: *mut OcctSolidDescriptorRaw,
        max_items: i32,
    ) -> i32;
    fn occt_bridge_repair_solids(
        handle: u64,
        opts: *const OcctRepairOptions,
        out_report: *mut OcctRepairReportRaw,
    ) -> u64;
    fn occt_bridge_filter_watertight_solids(handle: u64) -> u64;
    fn occt_bridge_set_progress_callback(
        callback: Option<OcctNativeProgressCallback>,
        user_data: *mut c_void,
    );
    fn occt_bridge_set_cancel_callback(
        callback: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
        user_data: *mut c_void,
    );
    fn occt_bridge_extract_solid_handle(handle: u64, solid_index: i32) -> u64;
}

pub(crate) type OcctNativeProgressCallback = unsafe extern "C" fn(
    stage_utf8: *const c_char,
    detail_utf8: *const c_char,
    fraction: f64,
    current: i64,
    total: i64,
    user_data: *mut c_void,
);

pub(crate) fn set_progress_bridge(
    callback: Option<OcctNativeProgressCallback>,
    user_data: *mut c_void,
) {
    unsafe { occt_bridge_set_progress_callback(callback, user_data) };
}

std::thread_local! {
    static CANCEL_CONTEXT: std::cell::Cell<*mut c_void> =
        const { std::cell::Cell::new(std::ptr::null_mut()) };
}

pub(crate) fn has_cancel_context() -> bool {
    CANCEL_CONTEXT.with(|context| !context.get().is_null())
}

pub(crate) fn with_cancel_flags<R>(flags: &[&AtomicBool], f: impl FnOnce() -> R) -> R {
    unsafe extern "C" fn poll(user_data: *mut c_void) -> i32 {
        // SAFETY: `user_data` points to a live slice of borrowed atomics until the guard
        // restores the previous hook. Native workers finish before the FFI call returns.
        let flags = unsafe { &*user_data.cast::<&[&AtomicBool]>() };
        i32::from(flags.iter().any(|flag| flag.load(Ordering::SeqCst)))
    }

    fn install(context: *mut c_void) {
        let callback = (!context.is_null()).then_some(poll as unsafe extern "C" fn(_) -> _);
        // SAFETY: each active context is borrowed for its synchronous scope.
        unsafe { occt_bridge_set_cancel_callback(callback, context) };
    }

    struct Restore(*mut c_void);
    impl Drop for Restore {
        fn drop(&mut self) {
            install(self.0);
            CANCEL_CONTEXT.with(|context| context.set(self.0));
        }
    }

    if flags.is_empty() && !has_cancel_context() {
        return f();
    }
    let context = if flags.is_empty() {
        std::ptr::null_mut()
    } else {
        std::ptr::from_ref(&flags).cast::<c_void>().cast_mut()
    };
    let _restore = Restore(CANCEL_CONTEXT.with(|slot| slot.replace(context)));
    install(context);
    f()
}

#[derive(Debug)]
struct ShapeId {
    raw: NonZeroU64,
    is_half_space: bool,
}

impl ShapeId {
    fn from_nonzero(raw: NonZeroU64) -> Self {
        Self {
            raw,
            is_half_space: false,
        }
    }

    fn new(raw: u64, op: &str) -> Result<Self, KernelError> {
        verify_abi_handshake()?;
        Self::from_ffi(raw, op).map_err(Into::into)
    }

    fn from_ffi(raw: u64, op: &str) -> Result<Self, KernelOperationError> {
        verify_abi_handshake()?;
        NonZeroU64::new(raw)
            .map(Self::from_nonzero)
            .ok_or_else(|| ffi_failure(op))
    }

    fn raw(&self) -> u64 {
        self.raw.get()
    }

    fn metrics(&self) -> Result<OcctBridgeMetrics, KernelError> {
        let mut metrics = OcctBridgeMetrics::default();
        status(
            unsafe { occt_bridge_check(self.raw(), &mut metrics) },
            "check",
        )?;
        let bbox = BBox3 {
            min: metrics.bbox.min,
            max: metrics.bbox.max,
        };
        if !bbox.is_valid()
            || !bbox.min.into_iter().chain(bbox.max).all(f64::is_finite)
            || !metrics.volume_mm3.is_finite()
            || metrics.face_count < 0
            || metrics.edge_count < 0
        {
            return Err(failure("invalid native shape metrics"));
        }
        Ok(metrics)
    }

    fn check_diagnostics(&self) -> Result<BrepDiagnostics, KernelError> {
        let mut raw = std::mem::MaybeUninit::<OcctBrepDiagnosticsRaw>::uninit();
        // The bridge initializes the entire output struct on success.
        status(
            unsafe { occt_bridge_check_diagnostics(self.raw(), raw.as_mut_ptr()) },
            "inspect B-Rep diagnostics",
        )?;
        let raw = unsafe { raw.assume_init() };
        Ok(BrepDiagnostics {
            default_valid: raw.default_valid == 1,
            exact_valid: raw.exact_valid == 1,
            closed_shells: raw.closed_shells == 1,
            manifold_edges: raw.manifold_edges == 1,
            open_shell_count: raw.open_shell_count.max(0) as u32,
            self_intersection_pairs: raw.self_intersection_pairs,
            has_solid_overlap: raw.has_solid_overlap == 1,
            measured_volume_mm3: raw.measured_volume_mm3,
            summary: text(&raw.summary),
        })
    }

    fn invalid_brep_issues(&self) -> Vec<String> {
        if self.is_half_space {
            return vec!["unbounded half-space has no finite volume".into()];
        }
        let Ok(diag) = self.check_diagnostics() else {
            return vec![KernelError::OpenShell.to_string()];
        };
        let mut issues = Vec::new();
        if !diag.closed_shells || !diag.manifold_edges || diag.open_shell_count > 0 {
            issues.push(KernelError::OpenShell.to_string());
        }
        if !diag.summary.is_empty() {
            issues.push(diag.summary);
        } else if issues.is_empty() {
            issues.push("native B-Rep failed the watertight check".into());
        }
        issues
    }

    fn transformed(&self, matrix: Mat4) -> Result<Self, KernelError> {
        if !is_rigid(matrix) {
            return Err(failure("placement is not a finite rigid transform"));
        }
        let data: [f64; 16] = std::array::from_fn(|i| matrix.m[i % 4][i / 4]);
        let mut transformed = Self::new(
            unsafe { occt_bridge_transform(self.raw(), data.as_ptr()) },
            "transform",
        )?;
        transformed.is_half_space = self.is_half_space;
        Ok(transformed)
    }
}

impl Drop for ShapeId {
    fn drop(&mut self) {
        // All handles returned by the ABI refer to independent registry entries.
        unsafe { occt_bridge_free(self.raw()) };
    }
}

#[derive(Debug, Clone)]
struct NativeComponent {
    shape: Arc<ShapeId>,
    matrix: Mat4,
    prototype: usize,
    id: String,
    name: String,
}

impl NativeComponent {
    fn placed_shape(&self) -> Result<ShapeId, KernelError> {
        self.shape.transformed(self.matrix)
    }

    fn metadata(&self, metrics: &OcctBridgeMetrics) -> ComponentMeta {
        let m = self.matrix.m;
        let pitch = (-m[2][0]).clamp(-1.0, 1.0).asin();
        let (roll, yaw) = if pitch.cos().abs() > 1e-10 {
            (m[2][1].atan2(m[2][2]), m[1][0].atan2(m[0][0]))
        } else {
            (0.0, (-m[0][1]).atan2(m[1][1]))
        };
        ComponentMeta {
            component_id: self.id.clone(),
            part_name: self.name.clone(),
            origin_mm: self.matrix.transform_point([0.0; 3]),
            rotation_deg: [roll.to_degrees(), pitch.to_degrees(), yaw.to_degrees()],
            volume_mm3: metrics.volume_mm3,
            bbox_mm: BBox3 {
                min: metrics.bbox.min,
                max: metrics.bbox.max,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct OcctShapeGuard {
    id: Arc<ShapeId>,
    metrics: OcctBridgeMetrics,
    options: OcctImportOptions,
    components: Vec<NativeComponent>,
    pub(crate) brep_only: bool,
}

impl OcctShapeGuard {
    pub(crate) fn raw_handle(&self) -> u64 {
        self.id.raw()
    }

    pub(crate) fn is_open_shell(&self) -> bool {
        !self.id.is_half_space
            && self.metrics.watertight != 1
            && (self.metrics.face_count > 0
                || self.metrics.edge_count > 0
                || !self.components.is_empty())
    }

    /// Classifies a point against the native solids, including their boundary.
    pub fn contains_point(&self, point_mm: [f64; 3]) -> Option<bool> {
        match unsafe {
            occt_bridge_classify_point_in_solid(
                self.id.raw(),
                point_mm.as_ptr(),
                cad_math::tolerance::LINEAR_TOLERANCE_MM,
            )
        } {
            1 => Some(true),
            0 => Some(false),
            _ => None,
        }
    }

    fn check_diagnostics(&self) -> Result<BrepDiagnostics, KernelError> {
        self.id.check_diagnostics()
    }

    pub(crate) fn is_watertight(&self) -> bool {
        self.metrics.watertight == 1
    }

    pub(crate) fn report(&self, shape: &SolidShape) -> CheckReport {
        let m = &self.metrics;
        CheckReport {
            watertight: m.watertight == 1,
            volume_mm3: m.volume_mm3,
            surface_area_mm2: shape.faces.iter().map(|f| f.area_mm2).sum(),
            bbox_mm: BBox3 {
                min: m.bbox.min,
                max: m.bbox.max,
            },
            face_count: m.face_count as usize,
            edge_count: m.edge_count as usize,
            open_edge_count: if m.watertight == 1 || self.id.is_half_space {
                0
            } else {
                match inspect_solids(self) {
                    Ok(solids) if !solids.is_empty() => {
                        solids.iter().map(|solid| solid.free_edge_count).sum()
                    }
                    _ => crate::topology::extract(self).map_or(0, |topology| {
                        topology
                            .edges
                            .iter()
                            .filter(|edge| !edge.is_degenerate && edge.face_uses.len() == 1)
                            .count()
                    }),
                }
            },
            issues: if self.id.is_half_space {
                vec!["unbounded half-space has no finite volume".into()]
            } else if m.watertight != 1 && m.face_count > 0 {
                self.id.invalid_brep_issues()
            } else if self.is_open_shell() {
                vec![KernelError::OpenShell.to_string()]
            } else if m.face_count == 0 {
                vec!["solid has zero B-Rep faces".into()]
            } else {
                vec![]
            },
        }
    }

    /// Returns the volume centroid of a closed native solid in millimeters.
    pub fn volume_centroid_mm(&self) -> Result<[f64; 3], KernelError> {
        let mut centroid = [0.0; 3];
        status(
            unsafe { occt_bridge_volume_centroid(self.id.raw(), centroid.as_mut_ptr()) },
            "measure volume centroid",
        )?;
        Ok(centroid)
    }

    pub(crate) fn export_step(&self, name: &str) -> Result<String, KernelOperationError> {
        let dir = PrivateDir::new()?;
        let path = dir.0.join("export.step");
        self.export_step_to_path(name, &path)?;
        fs::read_to_string(path)
            .map(|text| compact_step_entities(&text))
            .map_err(io_failure)
            .map_err(Into::into)
    }

    pub(crate) fn export_step_to_path(&self, name: &str, path: &Path) -> Result<(), KernelError> {
        let path_c = path_string(path)?;
        let name_c = CString::new(name).map_err(|_| failure("STEP product name contains NUL"))?;
        status(
            unsafe {
                occt_bridge_export_step_named(self.id.raw(), path_c.as_ptr(), name_c.as_ptr())
            },
            "export STEP",
        )
    }
}

/// Write `#N = ENTITY(` instance headers as `#N=ENTITY(`. Part 21 ignores this
/// whitespace; only line-leading instance names are touched, never strings.
fn compact_step_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let digits = line
            .strip_prefix('#')
            .map(|rest| rest.bytes().take_while(u8::is_ascii_digit).count())
            .unwrap_or(0);
        match line.get(1 + digits..).and_then(|rest| rest.strip_prefix(" = ")) {
            Some(body) if digits > 0 => {
                out.push_str(&line[..1 + digits]);
                out.push('=');
                out.push_str(body);
            }
            _ => out.push_str(line),
        }
    }
    out
}

fn failure(op: &str) -> KernelError {
    KernelError::OperationFailed(format!("OCCT: {op}"))
}

/// Call only on the same thread and before the next bridge operation.
fn take_bridge_error() -> Option<OcctNativeError> {
    let mut raw = std::mem::MaybeUninit::<OcctBridgeLastError>::uninit();
    if unsafe { occt_bridge_take_last_error(raw.as_mut_ptr()) } != 1 {
        return None;
    }
    // The bridge initializes the record and NUL-terminates both arrays on success.
    let raw = unsafe { raw.assume_init() };
    Some(OcctNativeError {
        operation: text(&raw.operation),
        status_code: raw.status_code,
        message: text(&raw.message),
    })
}

pub(crate) fn take_last_error() -> Option<OcctNativeError> {
    let err = take_bridge_error()?;
    crate::record_native_error(&err);
    Some(err)
}

fn ffi_failure(op: &str) -> KernelOperationError {
    match take_last_error() {
        Some(error) => error.into(),
        None => failure(op).into(),
    }
}

fn ffi_status(status: i32, op: &str) -> Result<(), KernelOperationError> {
    if status == OCCT_OK {
        Ok(())
    } else {
        Err(match take_last_error() {
            Some(error) => error.into(),
            None => failure(&format!("{op} failed ({status})")).into(),
        })
    }
}

fn status(status: i32, op: &str) -> Result<(), KernelError> {
    ffi_status(status, op).map_err(Into::into)
}

pub(crate) fn export_iges(solid: &SolidShape, path: &Path) -> Result<(), KernelOperationError> {
    let KernelPayload::Occt(handle) = &solid.payload else {
        return Err(KernelOperationError::Unsupported(
            "authoritative IGES export requires native OCCT kernel".into(),
        ));
    };
    let path = path_string(path)?;
    ffi_status(
        unsafe { occt_bridge_export_iges(handle.raw_handle(), path.as_ptr()) },
        "export IGES",
    )
}

pub(crate) fn serialize_solid_brep_bin(solid: &SolidShape) -> Result<Option<Vec<u8>>, KernelError> {
    let KernelPayload::Occt(guard) = &solid.payload else {
        return Ok(None);
    };
    // BinTools stores the shape, not the bridge's component registry, special
    // half-space semantics, or the preview-only policy on the handle.
    if !guard.components.is_empty() || guard.brep_only || guard.id.is_half_space {
        return Ok(None);
    }
    let mut bytes = std::ptr::null_mut();
    let mut len = 0;
    let result = unsafe { occt_bridge_serialize_bin(guard.raw_handle(), &mut bytes, &mut len) };
    if result == -4 {
        return Ok(None);
    }
    status(result, "serialize binary B-Rep")?;

    struct BridgeBytes(*mut u8);
    impl Drop for BridgeBytes {
        fn drop(&mut self) {
            unsafe { occt_bridge_free_bytes(self.0) };
        }
    }
    let bytes = BridgeBytes(bytes);
    if bytes.0.is_null() || len == 0 || len > isize::MAX as usize {
        return Err(failure("invalid buffer returned by binary B-Rep serialization"));
    }
    // The bridge owns this buffer until BridgeBytes drops it.
    Ok(Some(unsafe { std::slice::from_raw_parts(bytes.0, len) }.to_vec()))
}

pub(crate) fn deserialize_solid_brep_bin(bytes: &[u8], name: &str) -> Result<SolidShape, KernelError> {
    let id = ShapeId::new(
        unsafe { occt_bridge_deserialize_bin(bytes.as_ptr(), bytes.len()) },
        "deserialize binary B-Rep",
    )?;
    build_shape(
        Arc::new(id),
        name,
        Span::default(),
        OcctImportOptions::default(),
        Vec::new(),
    )
}

pub(crate) fn purge_kernel_memory() {
    unsafe { occt_bridge_purge_memory() };
}

fn io_failure(err: io::Error) -> KernelError {
    failure(&format!("temporary file I/O failed: {err}"))
}

fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

fn path_string(path: &Path) -> Result<CString, KernelError> {
    let cleaned = strip_windows_verbatim_prefix(path);
    cleaned
        .to_str()
        .and_then(|s| CString::new(s).ok())
        .ok_or_else(|| failure("path cannot be encoded as UTF-8"))
}

struct PrivateDir(PathBuf);

impl PrivateDir {
    fn new() -> Result<Self, KernelError> {
        // Create the directory atomically: never accept a pre-existing path or link.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let seed = RandomState::new();
        let temp = std::env::temp_dir();
        for _ in 0..32 {
            let nonce = seed.hash_one(NEXT.fetch_add(1, Ordering::Relaxed));
            let path = temp.join(format!("cad-occt-{:016x}", nonce));
            match create_private_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(io_failure(err)),
            }
        }
        Err(failure("could not create a private temporary directory"))
    }
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(windows)]
fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr};

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        descriptor: *mut c_void,
        inherit_handle: i32,
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl: *const u16,
            revision: u32,
            out: *mut *mut c_void,
            size: *mut u32,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateDirectoryW(path: *const u16, attributes: *const SecurityAttributes) -> i32;
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    // Protected DACL: grant only Owner Rights and LocalSystem, inherited by
    // files in the directory. Do not rely on permissions inherited from TEMP.
    let sddl: Vec<u16> = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)"
        .encode_utf16()
        .chain([0])
        .collect();
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut descriptor = ptr::null_mut();
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SecurityAttributes {
            length: size_of::<SecurityAttributes>() as u32,
            descriptor,
            inherit_handle: 0,
        };
        let success = CreateDirectoryW(wide.as_ptr(), &attributes) != 0;
        let result = if success {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
        LocalFree(descriptor);
        result
    }
}

#[cfg(not(any(unix, windows)))]
fn create_private_dir(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "private temporary directories unavailable",
    ))
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text<const N: usize>(value: &[c_char; N]) -> String {
    let bytes: Vec<u8> = value
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn is_rigid(matrix: Mat4) -> bool {
    let m = matrix.m;
    m.iter().flatten().all(|val| val.is_finite())
        && m[3] == [0.0, 0.0, 0.0, 1.0]
        && (0..3).all(|a| {
            (0..3).all(|b| {
                let dot: f64 = (0..3).map(|i| m[i][a] * m[i][b]).sum();
                (dot - f64::from(a == b)).abs() <= 1e-9
            })
        })
}

fn component_descriptors(root: &ShapeId) -> Result<Vec<NativeComponent>, KernelError> {
    let count = unsafe { occt_bridge_get_components(root.raw(), std::ptr::null_mut(), 0) };
    if count < 0 {
        return Err(ffi_failure("component count query failed").into());
    }
    if count == 0 {
        return Ok(vec![]);
    }
    let zero = OcctComponentDescriptor {
        component_id: [0; 128],
        part_name: [0; 128],
        transform_col_major: [0.0; 16],
        shape_handle: 0,
    };
    let mut buf = buffer(count as usize, zero)?;
    let mut prototypes = buffer(count as usize, 0)?;
    if count > 1
        && unsafe { occt_bridge_get_component_prototypes(root.raw(), prototypes.as_mut_ptr(), count) }
            != count
    {
        // This query is only for an optimization; fall back to distinct prototypes.
        for (index, prototype) in prototypes.iter_mut().enumerate() {
            *prototype = index as i32;
        }
    }
    let got = unsafe { occt_bridge_get_components(root.raw(), buf.as_mut_ptr(), count) };
    // Take ownership of every returned handle before interpreting any descriptors.
    let mut items = Vec::new();
    let mut missing = false;
    for (index, item) in buf.into_iter().enumerate() {
        let Some(shape) = NonZeroU64::new(item.shape_handle).map(ShapeId::from_nonzero) else {
            missing = true;
            continue;
        };
        items.push(NativeComponent {
            shape: Arc::new(shape),
            matrix: Mat4 {
                m: std::array::from_fn(|i| {
                    std::array::from_fn(|j| item.transform_col_major[4 * j + i])
                }),
            },
            prototype: usize::try_from(prototypes[index])
                .ok()
                .filter(|&first| first <= index && prototypes[first] == first as i32)
                .unwrap_or(index),
            id: text(&item.component_id),
            name: text(&item.part_name),
        });
    }
    if got != count || missing {
        return Err(failure("component extraction failed"));
    }
    Ok(items)
}

fn validate_import_options(options: &OcctImportOptions) -> Result<(), KernelError> {
    if ![
        options.sewing_tol_mm,
        options.linear_deflection_mm,
        options.angular_deflection_rad,
    ]
    .into_iter()
    .all(|val| val.is_finite() && val > 0.0)
    {
        return Err(failure("import tolerances must be positive and finite"));
    }
    Ok(())
}

pub(crate) fn import_bytes(
    bytes: &[u8],
    format: OcctImportFormat,
    options: &OcctImportOptions,
    component: Option<&str>,
    allow_open_shell: bool,
    span: Span,
) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
    import_bytes_with_mode(bytes, format, options, component, allow_open_shell, span, false)
}

pub(crate) fn import_bytes_with_mode(
    bytes: &[u8],
    format: OcctImportFormat,
    options: &OcctImportOptions,
    component: Option<&str>,
    allow_open_shell: bool,
    span: Span,
    brep_only: bool,
) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
    verify_abi_handshake()?;
    if bytes.is_empty() {
        return Err(failure("empty import"));
    }
    validate_import_options(options)?;
    let dir = PrivateDir::new()?;
    let name = match format {
        OcctImportFormat::Step => "import.step",
        OcctImportFormat::Brep => "import.brep",
        OcctImportFormat::Iges => "import.iges",
    };
    let path = dir.0.join(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(io_failure)?;
    file.write_all(bytes).map_err(io_failure)?;
    drop(file);
    let result = import_path_inner(
        &path, format, options, component, allow_open_shell, span, brep_only,
    );
    drop(dir);
    result
}

pub(crate) fn import_file_direct(
    path: &Path,
    format: OcctImportFormat,
    options: &OcctImportOptions,
    component: Option<&str>,
    allow_open_shell: bool,
    span: Span,
) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
    import_file_direct_with_mode(path, format, options, component, allow_open_shell, span, false)
}

pub(crate) fn import_file_direct_with_mode(
    path: &Path,
    format: OcctImportFormat,
    options: &OcctImportOptions,
    component: Option<&str>,
    allow_open_shell: bool,
    span: Span,
    brep_only: bool,
) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
    verify_abi_handshake()?;
    validate_import_options(options)?;
    let meta = fs::metadata(path).map_err(io_failure)?;
    if meta.len() == 0 {
        return Err(failure("empty import"));
    }
    import_path_inner(path, format, options, component, allow_open_shell, span, brep_only)
}

fn import_path_inner(
    path: &Path,
    format: OcctImportFormat,
    options: &OcctImportOptions,
    component: Option<&str>,
    allow_open_shell: bool,
    span: Span,
    brep_only: bool,
) -> Result<(SolidShape, OcctImportMetadata), KernelError> {
    let mut raw = OcctImportMetadataRaw {
        unit_detected: [0; 16],
        is_watertight_solid: 0,
        open_shell_count: 0,
        component_count: 0,
    };
    let mut error = [0; 1024];
    let path_c = path_string(path)?;
    let root_raw = unsafe {
        occt_bridge_import_file(
            path_c.as_ptr(),
            format as i32,
            options,
            &mut raw,
            error.as_mut_ptr(),
            error.len() as i32,
        )
    };
    let root = ShapeId::new(root_raw, &format!("import failed: {}", text(&error)))?;
    if component.is_none() && !allow_open_shell && raw.is_watertight_solid != 1 {
        return Err(KernelError::OpenShell);
    }
    let mut parts = component_descriptors(&root)?;
    let unit_detected = text(&raw.unit_detected);
    let count = parts.len();
    if usize::try_from(raw.component_count).ok() != Some(count) {
        return Err(failure("inconsistent import component count"));
    }
    let (id, name, metadata) = if let Some(query) = component {
        let index = if let Some(index) = parts.iter().position(|part| part.id == query) {
            index
        } else {
            let mut matches = parts
                .iter()
                .enumerate()
                .filter(|(_, part)| part.name == query);
            let index = matches
                .next()
                .map(|(i, _)| i)
                .ok_or_else(|| failure(&format!("component {query:?} was not found")))?;
            if matches.next().is_some() {
                return Err(failure(&format!(
                    "component name {query:?} is ambiguous; select by ID"
                )));
            }
            index
        };
        let part = parts.swap_remove(index);
        let id = part.placed_shape()?;
        let metrics = id.metrics()?;
        if !allow_open_shell && metrics.watertight != 1 {
            return Err(KernelError::OpenShell);
        }
        let name = part.name.clone();
        parts = vec![part];
        let metadata = OcctImportMetadata {
            unit_detected,
            is_watertight_solid: metrics.watertight == 1,
            // `check` does not expose the number of open shells for a leaf.
            open_shell_count: usize::from(metrics.watertight != 1),
            component_count: 1,
        };
        (id, name, metadata)
    } else {
        let name = if let [part] = parts.as_slice() {
            part.name.clone()
        } else {
            "imported_assembly".into()
        };
        let metadata = OcctImportMetadata {
            unit_detected,
            is_watertight_solid: raw.is_watertight_solid == 1,
            open_shell_count: raw.open_shell_count.max(0) as usize,
            component_count: count,
        };
        (root, name, metadata)
    };
    let solid = build_shape_with_mode(Arc::new(id), &name, span, *options, parts, brep_only)?;
    if !allow_open_shell
        && let KernelPayload::Occt(handle) = &solid.payload
        && handle.is_open_shell()
    {
        return Err(KernelError::OpenShell);
    }
    Ok((solid, metadata))
}

fn buffer<T: Clone>(len: usize, value: T) -> Result<Vec<T>, KernelError> {
    let mut out = Vec::new();
    out.try_reserve_exact(len)
        .map_err(|_| failure("tessellation allocation failed"))?;
    out.resize(len, value);
    Ok(out)
}

fn slice_range(
    offset: u32,
    count: u32,
    stride: usize,
) -> Result<std::ops::Range<usize>, KernelError> {
    let start = (offset as usize).checked_mul(stride);
    let end = offset
        .checked_add(count)
        .and_then(|end| (end as usize).checked_mul(stride));
    start
        .zip(end)
        .map(|(start, end)| start..end)
        .ok_or_else(|| failure("invalid tessellation range"))
}

fn vertices_and_faces(
    id: &ShapeId,
    options: &OcctImportOptions,
    span: Span,
) -> Result<(Vec<BRepFace>, Vec<BRepEdge>), KernelError> {
    let mut counts = OcctTessellationCounts::default();
    status(
        unsafe { occt_bridge_mesh_and_query_counts(id.raw(), options, &mut counts) },
        "mesh counts",
    )?;
    let n_faces = usize::try_from(counts.face_count).map_err(|_| failure("invalid face count"))?;
    let n_coords = (counts.total_vertices as usize)
        .checked_mul(3)
        .ok_or_else(|| failure("invalid vertex count"))?;
    let mut descriptors = buffer(n_faces, OcctFaceDescriptor::default())?;
    let mut positions = buffer(n_coords, 0.0)?;
    let mut normals = buffer(n_coords, 0.0)?;
    let mut indices = buffer(counts.total_indices as usize, 0u32)?;
    status(
        unsafe {
            occt_bridge_extract_tessellation(
                id.raw(),
                counts.face_count,
                counts.total_vertices,
                counts.total_indices,
                descriptors.as_mut_ptr(),
                positions.as_mut_ptr(),
                normals.as_mut_ptr(),
                indices.as_mut_ptr(),
            )
        },
        "mesh extraction",
    )?;
    if positions.iter().chain(&normals).any(|val| !val.is_finite()) {
        return Err(failure("non-finite tessellation coordinate"));
    }
    let mut faces = Vec::new();
    let mut mesh_segments = Vec::new();
    let mut next_vert = 0;
    let mut next_index = 0;
    let mut face_indexes = BTreeSet::new();
    for desc in descriptors {
        let vr = slice_range(desc.tri_vertex_offset, desc.tri_vertex_count, 3)?;
        let ir = slice_range(desc.tri_index_offset, desc.tri_index_count, 1)?;
        if vr.start != next_vert
            || ir.start != next_index
            || ir.len() % 3 != 0
            || !face_indexes.insert(desc.face_index)
            || !desc.area_mm2.is_finite()
            || desc.area_mm2 < 0.0
            || !desc
                .origin_or_center
                .iter()
                .chain(&desc.normal_or_axis)
                .all(|x| x.is_finite())
        {
            return Err(failure(&format!(
                "invalid face descriptor (face_index={}, kind={}, area={}, origin={:?}, normal={:?}, vr={:?}/next={}, ir={:?}/next={})",
                desc.face_index,
                desc.surface_kind,
                desc.area_mm2,
                desc.origin_or_center,
                desc.normal_or_axis,
                vr,
                next_vert,
                ir,
                next_index,
            )));
        }
        next_vert = vr.end;
        next_index = ir.end;
        let vertices = positions
            .get(vr.clone())
            .ok_or_else(|| failure("face vertices out of range"))?;
        let face_normals = normals
            .get(vr)
            .ok_or_else(|| failure("face normals out of range"))?;
        let face_indices = indices
            .get(ir)
            .ok_or_else(|| failure("face indices out of range"))?;
        if face_indices.iter().any(|&idx| idx >= desc.tri_vertex_count) {
            return Err(failure("face-local triangle index out of range"));
        }
        let (outer_loop, inner_loops) = face_boundaries(vertices, face_indices, |p, q| {
            // Collect unique mesh-boundary segments; they are later grouped onto
            // exact native B-Rep edges so a hole rim stays one Circle, not dozens
            // of Other polylines.
            if p != q {
                mesh_segments.push((p, q));
            }
        });
        let surface_type = match desc.surface_kind {
            0 => SurfaceType::Plane,
            1 => SurfaceType::Cylinder,
            2 => SurfaceType::Cone,
            3 => SurfaceType::Sphere,
            4 => SurfaceType::Torus,
            5 => SurfaceType::Bspline,
            _ => SurfaceType::Mesh,
        };
        faces.push(BRepFace {
            face_id: format!("occt_face_{}", desc.face_index),
            surface_type,
            normal_hint: desc.normal_or_axis,
            center_hint: desc.origin_or_center,
            radius_hint: (desc.radius_mm.is_finite() && desc.radius_mm > 0.0)
                .then_some(desc.radius_mm),
            area_mm2: desc.area_mm2,
            vertices: vertices.to_vec(),
            normals: face_normals.to_vec(),
            indices: face_indices.to_vec(),
            outer_loop,
            top_loop: None,
            inner_loops,
            provenance_tags: Vec::new(),
            exact_interface: matches!(surface_type, SurfaceType::Plane | SurfaceType::Cylinder),
            component_id: None,
            ast_span: span,
        });
    }
    if next_vert != positions.len() || next_index != indices.len() {
        return Err(failure("incomplete tessellation ranges"));
    }
    let edges = if faces.len() > 4000 {
        // Large single-prototype assemblies (thousands of faces) skip O(N) native
        // edge-to-chord regrouping to avoid multi-minute spatial indexing overhead.
        preview_edges_from_mesh_chords(&mesh_segments, span)
    } else {
        preview_edges_from_native_topology(id, &faces, &mesh_segments, span)?
    };
    Ok((faces, edges))
}

fn curve_type_from_native(kind: crate::topology::CurveKind) -> CurveType {
    match kind {
        crate::topology::CurveKind::Line => CurveType::Line,
        crate::topology::CurveKind::Circle => CurveType::Circle,
        crate::topology::CurveKind::Ellipse => CurveType::Ellipse,
        crate::topology::CurveKind::BSpline => CurveType::Bspline,
        crate::topology::CurveKind::Other => CurveType::Polyline,
    }
}

fn quantize_point(p: [f64; 3]) -> [i64; 3] {
    p.map(|x| (x * 1e7).round() as i64)
}

fn face_index_of(face: &BRepFace) -> Option<u32> {
    face.face_id
        .strip_prefix("occt_face_")
        .and_then(|s| s.parse().ok())
}

struct FaceVertexSpatialIndex {
    inv_cell: f64,
    tol_sq: f64,
    cells: HashMap<[i64; 3], Vec<(u32, [f64; 3])>>,
}

impl FaceVertexSpatialIndex {
    fn build(faces: &[BRepFace], tol: f64) -> Self {
        let inv_cell = 1.0 / tol;
        let tol_sq = tol * tol;
        let total_verts: usize = faces.iter().map(|f| f.vertices.len() / 3).sum();
        let mut cells: HashMap<[i64; 3], Vec<(u32, [f64; 3])>> =
            HashMap::with_capacity(total_verts);
        for face in faces {
            let Some(idx) = face_index_of(face) else {
                continue;
            };
            for chunk in face.vertices.chunks_exact(3) {
                let p = [chunk[0], chunk[1], chunk[2]];
                let key = Self::cell_of(p, inv_cell);
                cells.entry(key).or_default().push((idx, p));
            }
        }
        Self {
            inv_cell,
            tol_sq,
            cells,
        }
    }

    #[inline]
    fn cell_of(p: [f64; 3], inv_cell: f64) -> [i64; 3] {
        [
            (p[0] * inv_cell).floor() as i64,
            (p[1] * inv_cell).floor() as i64,
            (p[2] * inv_cell).floor() as i64,
        ]
    }

    fn faces_near(&self, p: [f64; 3], out: &mut BTreeSet<u32>) {
        out.clear();
        let base = Self::cell_of(p, self.inv_cell);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let key = [base[0] + dx, base[1] + dy, base[2] + dz];
                    if let Some(bucket) = self.cells.get(&key) {
                        for &(face_idx, v) in bucket {
                            let d0 = v[0] - p[0];
                            let d1 = v[1] - p[1];
                            let d2 = v[2] - p[2];
                            if d0 * d0 + d1 * d1 + d2 * d2 <= self.tol_sq {
                                out.insert(face_idx);
                            }
                        }
                    }
                }
            }
        }
    }

    fn incident_faces(&self, p: [f64; 3], q: [f64; 3], scratch_p: &mut BTreeSet<u32>, scratch_q: &mut BTreeSet<u32>) -> BTreeSet<u32> {
        self.faces_near(p, scratch_p);
        if scratch_p.is_empty() {
            return BTreeSet::new();
        }
        self.faces_near(q, scratch_q);
        scratch_p.intersection(scratch_q).copied().collect()
    }
}

fn chain_segment_polylines(segments: &[([f64; 3], [f64; 3])]) -> Vec<Vec<f64>> {
    if segments.is_empty() {
        return Vec::new();
    }
    // Map quantized vertices to dense deterministic vertex IDs (BTreeMap order matches
    // the previous deterministic ordering while eliminating O(E^2) full-map scans).
    let mut key_to_vid: BTreeMap<[i64; 3], usize> = BTreeMap::new();
    let seg_keys: Vec<([i64; 3], [i64; 3])> = segments
        .iter()
        .map(|(a, b)| (quantize_point(*a), quantize_point(*b)))
        .collect();
    for &(ka, kb) in &seg_keys {
        key_to_vid.entry(ka).or_insert(0);
        key_to_vid.entry(kb).or_insert(0);
    }
    let num_verts = key_to_vid.len();
    for (vid, slot) in key_to_vid.values_mut().enumerate() {
        *slot = vid;
    }
    let mut adjacency: Vec<Vec<(usize, bool, usize)>> = vec![Vec::new(); num_verts];
    let mut degree: Vec<usize> = vec![0; num_verts];
    for (seg_idx, &(ka, kb)) in seg_keys.iter().enumerate() {
        let va = key_to_vid[&ka];
        let vb = key_to_vid[&kb];
        adjacency[va].push((seg_idx, false, vb));
        adjacency[vb].push((seg_idx, true, va));
        degree[va] += 1;
        degree[vb] += 1;
    }
    let mut adj_cursor = vec![0usize; num_verts];
    let mut used = vec![false; segments.len()];
    let mut open_queue: Vec<usize> = (0..num_verts).rev().filter(|&v| degree[v] == 1).collect();
    let mut next_loop_v = 0usize;
    let mut chains = Vec::new();

    let take_next = |v: usize,
                     adjacency: &[Vec<(usize, bool, usize)>],
                     adj_cursor: &mut [usize],
                     used: &mut [bool],
                     degree: &mut [usize],
                     open_queue: &mut Vec<usize>|
     -> Option<(usize, bool, usize)> {
        let entries = &adjacency[v];
        while adj_cursor[v] < entries.len() {
            let (seg_idx, reversed, other_v) = entries[adj_cursor[v]];
            adj_cursor[v] += 1;
            if !used[seg_idx] {
                used[seg_idx] = true;
                degree[v] = degree[v].saturating_sub(1);
                degree[other_v] = degree[other_v].saturating_sub(1);
                if degree[other_v] == 1 {
                    open_queue.push(other_v);
                }
                return Some((seg_idx, reversed, other_v));
            }
        }
        None
    };

    loop {
        // Prefer open endpoints (degree == 1 among unused segments) so open edges
        // trace end-to-end rather than splitting in the middle; otherwise pick
        // the next remaining vertex to trace a closed loop.
        let mut start_v = None;
        while let Some(v) = open_queue.pop() {
            if degree[v] == 1 {
                start_v = Some(v);
                break;
            }
        }
        if start_v.is_none() {
            while next_loop_v < num_verts && degree[next_loop_v] == 0 {
                next_loop_v += 1;
            }
            if next_loop_v < num_verts {
                start_v = Some(next_loop_v);
            }
        }
        let Some(start_v) = start_v else {
            break;
        };

        let Some((first, reversed, mut cur_v)) = take_next(
            start_v,
            &adjacency,
            &mut adj_cursor,
            &mut used,
            &mut degree,
            &mut open_queue,
        ) else {
            continue;
        };
        let mut points = Vec::new();
        let (a, b) = segments[first];
        let (start, end) = if reversed { (b, a) } else { (a, b) };
        points.extend(start);
        points.extend(end);

        if cur_v != start_v {
            while let Some((idx, reversed, next_v)) = take_next(
                cur_v,
                &adjacency,
                &mut adj_cursor,
                &mut used,
                &mut degree,
                &mut open_queue,
            ) {
                let (a, b) = segments[idx];
                let end = if reversed { a } else { b };
                points.extend(end);
                cur_v = next_v;
                if points.len() >= 6 && cur_v == start_v {
                    break;
                }
            }
        }
        if points.len() >= 6 {
            chains.push(points);
        }
    }
    chains
}

fn preview_edges_from_native_topology(
    id: &ShapeId,
    faces: &[BRepFace],
    mesh_segments: &[([f64; 3], [f64; 3])],
    span: Span,
) -> Result<Vec<BRepEdge>, KernelError> {
    const FACE_TOL: f64 = 1e-4;
    let topo = crate::topology::extract_from_handle(id.raw())?;
    let spatial = FaceVertexSpatialIndex::build(faces, FACE_TOL);

    let native_meta: Vec<(usize, crate::topology::CurveKind, BTreeSet<u32>, BTreeSet<u32>)> = topo
        .edges
        .iter()
        .enumerate()
        .filter(|(_, edge)| !edge.is_degenerate)
        .map(|(native_idx, edge)| {
            let face_set: BTreeSet<u32> = edge
                .face_uses
                .iter()
                .filter(|u| !u.is_seam)
                .map(|u| u.face_index)
                .collect();
            let all_faces: BTreeSet<u32> = edge.face_uses.iter().map(|u| u.face_index).collect();
            (native_idx, edge.curve_kind, face_set, all_faces)
        })
        .collect();

    // Inverted index: face_index -> ascending list of native_meta indices incident to that face.
    // Every matching native edge must include every face in `incident` within `all_faces`,
    // so probing the incident face with the fewest candidate edges is O(1) and mathematically exact.
    let mut face_to_meta: HashMap<u32, Vec<usize>> = HashMap::with_capacity(faces.len());
    for (meta_idx, (_, _, _, all_faces)) in native_meta.iter().enumerate() {
        for &face_idx in all_faces {
            face_to_meta.entry(face_idx).or_default().push(meta_idx);
        }
    }

    let mut unique = BTreeSet::new();
    let mut buckets: BTreeMap<Vec<usize>, Vec<([f64; 3], [f64; 3])>> = BTreeMap::new();
    let mut scratch_p = BTreeSet::new();
    let mut scratch_q = BTreeSet::new();
    for &(p, q) in mesh_segments {
        let mut key = [quantize_point(p), quantize_point(q)];
        key.sort_unstable();
        if key[0] == key[1] || !unique.insert(key) {
            continue;
        }
        let incident = spatial.incident_faces(p, q, &mut scratch_p, &mut scratch_q);
        if incident.is_empty() {
            continue;
        }
        let Some(candidates) = incident
            .iter()
            .filter_map(|face_idx| face_to_meta.get(face_idx))
            .min_by_key(|list| list.len())
        else {
            continue;
        };
        let matching: Vec<usize> = candidates
            .iter()
            .filter_map(|&meta_idx| {
                let (native_idx, _, ref face_set, ref all_faces) = native_meta[meta_idx];
                let hits = if !face_set.is_empty()
                    && incident.is_subset(face_set)
                    && incident.len() >= face_set.len().min(2)
                {
                    true
                } else {
                    !all_faces.is_empty() && incident == *all_faces
                };
                hits.then_some(native_idx)
            })
            .collect();
        if matching.len() > 1 {
            // If every candidate is a line with native 3D endpoints, assign this chord
            // to the closest line segment so disjoint/coplanar lines never chain together.
            let line_best = matching
                .iter()
                .filter_map(|&idx| {
                    let edge = &topo.edges[idx];
                    let geom = (edge.curve_kind == crate::topology::CurveKind::Line)
                        .then_some(edge.geometry)??;
                    let mid = [
                        0.5 * (p[0] + q[0]),
                        0.5 * (p[1] + q[1]),
                        0.5 * (p[2] + q[2]),
                    ];
                    let err = crate::topology::point_segment_dist(p, geom.start_mm, geom.end_mm)
                        .max(crate::topology::point_segment_dist(q, geom.start_mm, geom.end_mm))
                        .max(crate::topology::point_segment_dist(mid, geom.start_mm, geom.end_mm));
                    Some((err, idx))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((err, best_idx)) = line_best
                && err <= 0.15
            {
                buckets.entry(vec![best_idx]).or_default().push((p, q));
                continue;
            }
        }
        if !matching.is_empty() {
            buckets.entry(matching).or_default().push((p, q));
        }
    }

    let mut keyed_edges: Vec<((usize, usize), BRepEdge)> = Vec::new();
    let mut assigned_native_counts: BTreeMap<usize, usize> = BTreeMap::new();
    for (matching, segs) in buckets {
        let polylines = chain_segment_polylines(&segs);
        for polyline in polylines {
            let native_idx = if matching.len() == 1 {
                matching[0]
            } else {
                matching
                    .iter()
                    .filter_map(|&idx| {
                        let err = topo.edges[idx]
                            .geometry
                            .as_ref()
                            .map(|g| crate::topology::edge_polyline_match_error(g, &polyline))
                            .unwrap_or(f64::INFINITY);
                        let used_penalty = if assigned_native_counts.contains_key(&idx) { 1u8 } else { 0u8 };
                        Some((used_penalty, err, idx))
                    })
                    .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)).then_with(|| a.2.cmp(&b.2)))
                    .map(|(_, _, idx)| idx)
                    .unwrap_or(matching[0])
            };
            let seen_count = assigned_native_counts.entry(native_idx).or_insert(0);
            let sub_idx = *seen_count;
            *seen_count += 1;
            let curve_kind = topo.edges[native_idx].curve_kind;
            let edge_id = if sub_idx == 0 {
                format!("occt_edge_{native_idx}")
            } else {
                format!("occt_edge_{native_idx}_{sub_idx}")
            };
            keyed_edges.push((
                (native_idx, sub_idx),
                BRepEdge {
                    edge_id,
                    curve_type: curve_type_from_native(curve_kind),
                    polyline,
                    provenance_tags: Vec::new(),
                    component_id: None,
                    ast_span: span,
                },
            ));
        }
    }
    keyed_edges.sort_by_key(|(sort_key, _)| *sort_key);
    let edges: Vec<BRepEdge> = keyed_edges.into_iter().map(|(_, edge)| edge).collect();
    if edges.is_empty() {
        // Do not fail solid construction if grouping cannot publish edges.
        // The pre-fix preview (each mesh chord as an Other polyline) stays as
        // a last-resort fallback so open/evaluate of valid solids still works.
        return Ok(preview_edges_from_mesh_chords(mesh_segments, span));
    }
    Ok(edges)
}

fn preview_edges_from_mesh_chords(
    mesh_segments: &[([f64; 3], [f64; 3])],
    span: Span,
) -> Vec<BRepEdge> {
    let mut unique = BTreeSet::new();
    let mut edges = Vec::new();
    for &(p, q) in mesh_segments {
        let mut key = [quantize_point(p), quantize_point(q)];
        key.sort_unstable();
        if key[0] == key[1] || !unique.insert(key) {
            continue;
        }
        let mut polyline = Vec::with_capacity(6);
        polyline.extend(p);
        polyline.extend(q);
        let idx = edges.len();
        edges.push(BRepEdge {
            edge_id: format!("occt_edge_{idx}"),
            curve_type: CurveType::Polyline,
            polyline,
            provenance_tags: Vec::new(),
            component_id: None,
            ast_span: span,
        });
    }
    edges
}

fn vertex(vertices: &[f64], index: u32) -> [f64; 3] {
    let i = 3 * index as usize;
    [vertices[i], vertices[i + 1], vertices[i + 2]]
}

// Use the triangle topology, not a global spatial weld: coincident vertices on
// opposite sides of a periodic face seam must stay distinct while tracing loops.
fn face_boundaries(
    vertices: &[f64],
    indices: &[u32],
    mut edge: impl FnMut([f64; 3], [f64; 3]),
) -> (Vec<[f64; 3]>, Vec<Vec<[f64; 3]>>) {
    let mut counts = BTreeMap::new();
    for tri in indices.chunks_exact(3) {
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            if a != b {
                let (count, _) = counts.entry((a.min(b), a.max(b))).or_insert((0u32, (a, b)));
                *count += 1;
            }
        }
    }
    let mut boundary = BTreeSet::new();
    for (count, (a, b)) in counts.into_values() {
        if count == 1 {
            edge(vertex(vertices, a), vertex(vertices, b));
            boundary.insert((a, b));
        }
    }
    let mut loops = Vec::new();
    while let Some((first, mut next)) = boundary.pop_first() {
        let mut points = vec![vertex(vertices, first)];
        while next != first {
            points.push(vertex(vertices, next));
            let Some(&(a, b)) = boundary.range((next, 0)..=(next, u32::MAX)).next() else {
                break;
            };
            boundary.remove(&(a, b));
            next = b;
        }
        if next == first && points.len() >= 3 {
            loops.push(points);
        }
    }
    // The largest projected boundary area is the planar outer rim (a small
    // perforation can have more points than its rectangular outer rim).
    let area = |points: &Vec<[f64; 3]>| {
        let mut n = [0.0; 3];
        let origin = points[0];
        for pair in points[1..].windows(2) {
            let a = std::array::from_fn(|i| pair[0][i] - origin[i]);
            let b = std::array::from_fn(|i| pair[1][i] - origin[i]);
            let cross = cross(a, b);
            for i in 0..3 {
                n[i] += cross[i];
            }
        }
        n.into_iter().map(|x| x * x).sum::<f64>()
    };
    if let Some((i, _)) = loops
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| area(a).total_cmp(&area(b)))
    {
        (loops.remove(i), loops)
    } else {
        (Vec::new(), loops)
    }
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn native_csg(faces: &[BRepFace], guard: &Arc<OcctShapeGuard>) -> CsgNode {
    let metrics = &guard.metrics;
    let triangles: Arc<[_]> = faces
        .iter()
        .flat_map(|face| {
            face.indices
                .chunks_exact(3)
                .map(|tri| std::array::from_fn(|i| vertex(&face.vertices, tri[i])))
        })
        .collect();
    CsgNode::Occt {
        bbox: BBox3 {
            min: metrics.bbox.min,
            max: metrics.bbox.max,
        },
        volume_mm3: metrics.volume_mm3,
        triangles,
        native: Some(guard.clone()),
    }
}

struct ComponentGeometry {
    metrics: OcctBridgeMetrics,
    faces: Vec<BRepFace>,
    edges: Vec<BRepEdge>,
}

impl ComponentGeometry {
    fn read(id: &ShapeId, options: &OcctImportOptions, span: Span) -> Result<Self, KernelError> {
        let metrics = id.metrics()?;
        let (faces, edges) = if metrics.face_count == 0 {
            (Vec::new(), Vec::new())
        } else {
            vertices_and_faces(id, options, span)?
        };
        Ok(Self {
            metrics,
            faces,
            edges,
        })
    }

    fn transformed_rigid(&self, pose: Mat4) -> Option<Self> {
        let corner_bbox = transform_bbox_corners(&self.metrics.bbox, pose);
        if !corner_bbox
            .min
            .into_iter()
            .chain(corner_bbox.max)
            .all(f64::is_finite)
        {
            return None;
        }
        let (mut faces, mut edges) = (self.faces.clone(), self.edges.clone());
        if pose != Mat4::identity() {
            transform_preview_geometry(&mut faces, &mut edges, pose);
        }
        // Rigid transforms preserve volume, topology counts, and watertightness.
        // For pure translations and 90-degree axis-aligned rotations/reflections,
        // transforming the 8 B-Rep AABB corners is mathematically exact.
        // For arbitrary rotations, derive a tight AABB from the transformed vertices
        // clamped inside the transformed corner hull.
        let bbox = if is_axis_aligned_rigid(pose) || faces.is_empty() {
            corner_bbox
        } else {
            let mut min = [f64::INFINITY; 3];
            let mut max = [f64::NEG_INFINITY; 3];
            let mut any = false;
            for f in &faces {
                for chunk in f.vertices.chunks_exact(3) {
                    any = true;
                    for axis in 0..3 {
                        min[axis] = min[axis].min(chunk[axis]);
                        max[axis] = max[axis].max(chunk[axis]);
                    }
                }
            }
            if any && min.into_iter().chain(max).all(f64::is_finite) {
                OcctBridgeBBox {
                    min: std::array::from_fn(|a| min[a].max(corner_bbox.min[a])),
                    max: std::array::from_fn(|a| max[a].min(corner_bbox.max[a])),
                }
            } else {
                corner_bbox
            }
        };
        let mut metrics = self.metrics.clone();
        metrics.bbox = bbox;
        Some(Self {
            metrics,
            faces,
            edges,
        })
    }
}

fn is_axis_aligned_rigid(matrix: Mat4) -> bool {
    if !is_rigid(matrix) {
        return false;
    }
    (0..3).all(|i| {
        (0..3).all(|j| {
            let v = matrix.m[i][j].abs();
            v <= 1e-9 || (v - 1.0).abs() <= 1e-9
        })
    })
}

fn transform_bbox_corners(bbox: &OcctBridgeBBox, pose: Mat4) -> OcctBridgeBBox {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for ix in 0..2 {
        let x = if ix == 0 { bbox.min[0] } else { bbox.max[0] };
        for iy in 0..2 {
            let y = if iy == 0 { bbox.min[1] } else { bbox.max[1] };
            for iz in 0..2 {
                let z = if iz == 0 { bbox.min[2] } else { bbox.max[2] };
                let p = pose.transform_point([x, y, z]);
                for a in 0..3 {
                    min[a] = min[a].min(p[a]);
                    max[a] = max[a].max(p[a]);
                }
            }
        }
    }
    OcctBridgeBBox { min, max }
}

fn build_shape(
    id: Arc<ShapeId>,
    name: &str,
    span: Span,
    options: OcctImportOptions,
    parts: Vec<NativeComponent>,
) -> Result<SolidShape, KernelError> {
    build_shape_with_mode(id, name, span, options, parts, false)
}

fn build_shape_with_mode(
    id: Arc<ShapeId>,
    name: &str,
    span: Span,
    options: OcctImportOptions,
    parts: Vec<NativeComponent>,
    brep_only: bool,
) -> Result<SolidShape, KernelError> {
    let metrics = id.metrics()?;
    let brep_only = brep_only || id.is_half_space;
    let mut components = Vec::new();
    let (faces, edges) = if brep_only {
        components = brep_only_component_metadata(&parts)?;
        (Vec::new(), Vec::new())
    } else if !parts.is_empty() {
        // The root is still authoritative for exact shape metrics and
        // watertightness. Reuse local tessellation across all rigidly placed
        // occurrences of the same native prototype.
        let mut rigid_counts = BTreeMap::new();
        for part in &parts {
            if is_rigid(part.matrix) {
                *rigid_counts.entry(part.prototype).or_insert(0usize) += 1;
            }
        }
        let mut prototypes = BTreeMap::new();
        let mut faces = Vec::new();
        let mut edges = Vec::new();
        let large_assembly = parts.len() > 8;
        components.reserve(parts.len());
        for part in &parts {
            let reused = if is_rigid(part.matrix) && rigid_counts[&part.prototype] > 1 {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    prototypes.entry(part.prototype)
                {
                    entry.insert(ComponentGeometry::read(&part.shape, &options, span)?);
                }
                prototypes[&part.prototype].transformed_rigid(part.matrix)
            } else if part.matrix != Mat4::identity()
                && is_rigid(part.matrix)
                && (is_axis_aligned_rigid(part.matrix) || large_assembly)
            {
                // Avoid deep-copying large single-instance B-Rep prototypes via
                // BRepBuilderAPI_Transform just to tessellate in world space.
                ComponentGeometry::read(&part.shape, &options, span)?
                    .transformed_rigid(part.matrix)
            } else {
                None
            };
            let ComponentGeometry {
                metrics,
                faces: part_faces,
                edges: part_edges,
            } = match reused {
                Some(geometry) => geometry,
                None if part.matrix == Mat4::identity() => {
                    ComponentGeometry::read(&part.shape, &options, span)?
                }
                None => ComponentGeometry::read(&part.placed_shape()?, &options, span)?,
            };
            components.push(part.metadata(&metrics));
            faces.extend(part_faces.into_iter().map(|mut face| {
                face.face_id = format!("{}_{}", part.id, face.face_id);
                face.component_id = Some(part.id.clone());
                face
            }));
            edges.extend(part_edges.into_iter().map(|mut edge| {
                edge.edge_id = format!("{}_{}", part.id, edge.edge_id);
                edge.component_id = Some(part.id.clone());
                edge
            }));
        }
        (faces, edges)
    } else if metrics.face_count == 0 {
        (vec![], vec![])
    } else {
        vertices_and_faces(&id, &options, span)?
    };
    let guard = Arc::new(OcctShapeGuard {
        id,
        metrics,
        options,
        components: parts,
        brep_only,
    });
    Ok(SolidShape {
        csg: native_csg(&faces, &guard),
        faces,
        edges,
        components,
        payload: KernelPayload::Occt(guard),
        ..SolidShape::empty(name)
    })
}

fn brep_only_component_metadata(
    parts: &[NativeComponent],
) -> Result<Vec<ComponentMeta>, KernelError> {
    let mut prototypes = BTreeMap::<_, OcctBridgeMetrics>::new();
    let mut components = Vec::with_capacity(parts.len());
    for part in parts {
        let metrics = if is_rigid(part.matrix) {
            // Rigid placements preserve volume. Map the prototype bounds into world space.
            let metrics = match prototypes.entry(part.prototype) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(part.shape.metrics()?)
                }
            };
            let mut metrics = metrics.clone();
            metrics.bbox = transform_bbox_corners(&metrics.bbox, part.matrix);
            metrics
        } else {
            part.placed_shape()?.metrics()?
        };
        components.push(part.metadata(&metrics));
    }
    Ok(components)
}

fn component_metadata(parts: &[NativeComponent]) -> Result<Vec<ComponentMeta>, KernelError> {
    parts
        .iter()
        .map(|part| Ok(part.metadata(&part.placed_shape()?.metrics()?)))
        .collect()
}

pub(crate) fn transform(
    shape: &SolidShape,
    handle: &OcctShapeGuard,
    matrix: Mat4,
) -> Result<SolidShape, KernelError> {
    let id = handle.id.transformed(matrix)?;
    let mut out = transform_preview(shape, matrix);
    let mut metrics = id.metrics()?;
    // Rigid placement cannot repair a native import that failed CheckerSI.
    if !handle.is_watertight() {
        metrics.watertight = 0;
    }
    let mut parts = handle.components.clone();
    for part in &mut parts {
        part.matrix = matrix.mul_mat(part.matrix);
    }
    out.components = if handle.brep_only {
        brep_only_component_metadata(&parts)?
    } else {
        component_metadata(&parts)?
    };
    let guard = Arc::new(OcctShapeGuard {
        id: Arc::new(id),
        metrics,
        components: parts,
        options: handle.options,
        brep_only: handle.brep_only,
    });
    out.csg = native_csg(&out.faces, &guard);
    out.payload = KernelPayload::Occt(guard);
    Ok(out)
}

fn raw_solid_summary(item: &OcctSolidDescriptorRaw) -> NativeSolidSummary {
    NativeSolidSummary {
        solid_index: item.solid_index.max(0) as usize,
        component_index: (item.component_index >= 0).then_some(item.component_index as usize),
        part_name: text(&item.part_name),
        kind: match item.topology_kind {
            0 => NativeSolidKind::ClosedSolid,
            1 => NativeSolidKind::OpenShell,
            _ => NativeSolidKind::FreeFaceGroup,
        },
        watertight: item.is_watertight == 1,
        valid_brep: item.is_valid_brep == 1,
        manifold: item.is_manifold == 1,
        face_count: item.face_count.max(0) as usize,
        edge_count: item.edge_count.max(0) as usize,
        free_edge_count: item.free_edge_count.max(0) as usize,
        non_manifold_edge_count: item.non_manifold_edge_count.max(0) as usize,
        shell_count: item.shell_count.max(0) as usize,
        plane_faces: item.plane_face_count.max(0) as usize,
        cylinder_faces: item.cylinder_face_count.max(0) as usize,
        cone_faces: item.cone_face_count.max(0) as usize,
        sphere_faces: item.sphere_face_count.max(0) as usize,
        torus_faces: item.torus_face_count.max(0) as usize,
        bspline_faces: item.bspline_face_count.max(0) as usize,
        other_faces: item.other_face_count.max(0) as usize,
        volume_mm3: item.volume_mm3,
        surface_area_mm2: item.surface_area_mm2,
        bbox_mm: BBox3 {
            min: item.bbox.min,
            max: item.bbox.max,
        },
    }
}

fn zero_solid_descriptor_raw() -> OcctSolidDescriptorRaw {
    OcctSolidDescriptorRaw {
        solid_index: 0,
        component_index: -1,
        topology_kind: 0,
        is_watertight: 0,
        is_valid_brep: 0,
        is_manifold: 0,
        face_count: 0,
        edge_count: 0,
        free_edge_count: 0,
        non_manifold_edge_count: 0,
        shell_count: 0,
        plane_face_count: 0,
        cylinder_face_count: 0,
        cone_face_count: 0,
        sphere_face_count: 0,
        torus_face_count: 0,
        bspline_face_count: 0,
        other_face_count: 0,
        volume_mm3: 0.0,
        surface_area_mm2: 0.0,
        bbox: OcctBridgeBBox::default(),
        part_name: [0; 128],
        shape_handle: 0,
    }
}

fn sanitize_split_stem(part_name: &str, kind: NativeSolidKind) -> String {
    let fallback = match kind {
        NativeSolidKind::ClosedSolid => "solid",
        NativeSolidKind::OpenShell => "open_shell",
        NativeSolidKind::FreeFaceGroup => "free_faces",
    };
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in part_name.trim().chars() {
        if out.chars().count() >= 48 {
            break;
        }
        let illegal = ch.is_control()
            || matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
        if illegal || ch.is_whitespace() {
            if !prev_sep && !out.is_empty() {
                out.push('_');
                prev_sep = true;
            }
        } else {
            out.push(ch);
            prev_sep = false;
        }
    }
    let cleaned = out.trim_matches(['_', '.', ' ']);
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned.to_owned()
    }
}

pub(crate) fn inspect_brep_diagnostics(shape: &SolidShape) -> Option<BrepDiagnostics> {
    let KernelPayload::Occt(handle) = &shape.payload else {
        return None;
    };
    handle.check_diagnostics().ok()
}

pub(crate) fn inspect_solids(handle: &OcctShapeGuard) -> Result<Vec<NativeSolidSummary>, KernelError> {
    verify_abi_handshake()?;
    let count = unsafe { occt_bridge_inspect_solids(handle.id.raw(), 0, std::ptr::null_mut(), 0) };
    if count < 0 {
        return Err(ffi_failure("inspect solids count failed").into());
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut raw_items = buffer(count as usize, zero_solid_descriptor_raw())?;
    let got = unsafe {
        occt_bridge_inspect_solids(handle.id.raw(), 0, raw_items.as_mut_ptr(), count)
    };
    if got != count {
        return Err(ffi_failure("inspect solids fill failed").into());
    }
    Ok(raw_items.iter().map(raw_solid_summary).collect())
}

pub(crate) fn inspect_assembly_interferences(
    handle: &OcctShapeGuard,
    min_clearance_mm: f64,
) -> Result<Vec<AssemblyInterference>, KernelError> {
    verify_abi_handshake()?;
    // SAFETY: The guard owns a live handle. A null buffer with zero capacity queries the count.
    let count = unsafe {
        occt_bridge_check_assembly_interferences(
            handle.id.raw(),
            min_clearance_mm,
            std::ptr::null_mut(),
            0,
        )
    };
    match count {
        -4 => return Err(KernelError::BackendUnavailable),
        ..=-1 => return Err(ffi_failure("query assembly interference count").into()),
        0 => return Ok(Vec::new()),
        _ => {}
    }
    let mut raw_pairs = buffer(
        count as usize,
        OcctAssemblyInterferenceRaw {
            body_a: -1,
            body_b: -1,
            kind: 0,
            _reserved: 0,
            overlap_volume_mm3: 0.0,
            clearance_mm: 0.0,
            name_a: [0; 128],
            name_b: [0; 128],
        },
    )?;
    // SAFETY: The buffer holds `count` writable entries with the C ABI layout.
    let got = unsafe {
        occt_bridge_check_assembly_interferences(
            handle.id.raw(),
            min_clearance_mm,
            raw_pairs.as_mut_ptr(),
            count,
        )
    };
    if got == -4 {
        return Err(KernelError::BackendUnavailable);
    }
    if got < 0 {
        return Err(ffi_failure("read assembly interferences").into());
    }
    if got != count {
        return Err(failure(
            "assembly interference count changed between queries",
        ));
    }
    raw_pairs
        .iter()
        .map(|raw| {
            let kind = match raw.kind {
                1 => AssemblyInterferenceKind::Overlap,
                2 => AssemblyInterferenceKind::ClearanceViolation,
                _ => return Err(failure("unknown assembly interference kind")),
            };
            let body_index = |index| {
                usize::try_from(index)
                    .map_err(|_| failure("invalid assembly interference body index"))
            };
            Ok(AssemblyInterference {
                body_a: body_index(raw.body_a)?,
                body_b: body_index(raw.body_b)?,
                name_a: text(&raw.name_a),
                name_b: text(&raw.name_b),
                kind,
                overlap_volume_mm3: raw.overlap_volume_mm3,
                clearance_mm: raw.clearance_mm,
            })
        })
        .collect()
}

pub(crate) fn split_solids_to_steps(
    handle: &OcctShapeGuard,
    out_dir: &Path,
    include_open: bool,
    max_bodies: Option<usize>,
) -> Result<(Vec<NativeSolidSummary>, Vec<SplitStepArtifact>), KernelError> {
    let all_summaries = inspect_solids(handle)?;
    if all_summaries.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    fs::create_dir_all(out_dir).map_err(io_failure)?;
    let limit = max_bodies.unwrap_or(usize::MAX);
    let selected: Vec<NativeSolidSummary> = all_summaries
        .iter()
        .filter(|summary| include_open || matches!(summary.kind, NativeSolidKind::ClosedSolid))
        .take(limit)
        .cloned()
        .collect();
    let export_total = selected.len() as i64;
    let mut exported = Vec::with_capacity(selected.len());
    for (idx, summary) in selected.into_iter().enumerate() {
        let seq = idx + 1;
        let stem = sanitize_split_stem(&summary.part_name, summary.kind);
        let file_name = format!("{seq:04}_{stem}.stp");
        let out_path = out_dir.join(&file_name);
        crate::emit_occt_progress(
            "split_export",
            &file_name,
            (idx as f64) / (export_total.max(1) as f64),
            idx as i64,
            export_total,
        );
        let solid_idx = i32::try_from(summary.solid_index)
            .map_err(|_| failure("split solid index exceeds i32 range"))?;
        let body_raw = unsafe { occt_bridge_extract_solid_handle(handle.id.raw(), solid_idx) };
        let body_id = ShapeId::new(body_raw, "extract split solid")?;
        let path_c = path_string(&out_path)?;
        let product_name = if summary.part_name.trim().is_empty() {
            format!("body_{seq:04}")
        } else {
            summary.part_name.replace('\0', "")
        };
        let name_c = CString::new(product_name)
            .map_err(|_| failure("STEP product name contains NUL"))?;
        status(
            unsafe {
                occt_bridge_export_step_named(body_id.raw(), path_c.as_ptr(), name_c.as_ptr())
            },
            "export split STEP",
        )?;
        let bytes = fs::metadata(&out_path).map_err(io_failure)?.len();
        exported.push(SplitStepArtifact {
            solid: summary,
            file_name,
            path: out_path.to_string_lossy().into_owned(),
            bytes,
        });
    }
    if export_total > 0 {
        crate::emit_occt_progress("split_export", "done", 1.0, export_total, export_total);
    }
    Ok((all_summaries, exported))
}

pub(crate) fn repair_solids(
    shape: &SolidShape,
    handle: &OcctShapeGuard,
    options: &OcctRepairOptions,
    span: Span,
) -> Result<(SolidShape, OcctRepairReport), KernelError> {
    verify_abi_handshake()?;
    if !options.sewing_tol_mm.is_finite()
        || options.sewing_tol_mm < 0.0
        || !options.max_tol_mm.is_finite()
        || options.max_tol_mm < 0.0
    {
        return Err(failure("repair tolerances must be finite and non-negative"));
    }
    let mut raw_report = OcctRepairReportRaw::default();
    let new_raw = unsafe {
        occt_bridge_repair_solids(handle.id.raw(), options, &mut raw_report)
    };
    let new_root = ShapeId::new(new_raw, "repair solids")?;
    let parts = component_descriptors(&new_root)?;
    let repaired = build_shape_with_mode(
        Arc::new(new_root),
        &shape.part_name,
        span,
        handle.options,
        parts,
        handle.brep_only,
    )?;
    let report = OcctRepairReport {
        solids_before: raw_report.solids_before.max(0) as usize,
        solids_after: raw_report.solids_after.max(0) as usize,
        open_shells_before: raw_report.open_shells_before.max(0) as usize,
        open_shells_after: raw_report.open_shells_after.max(0) as usize,
        free_faces_before: raw_report.free_faces_before.max(0) as usize,
        free_faces_after: raw_report.free_faces_after.max(0) as usize,
        free_edges_before: raw_report.free_edges_before.max(0) as usize,
        free_edges_after: raw_report.free_edges_after.max(0) as usize,
        non_manifold_edges_before: raw_report.non_manifold_edges_before.max(0) as usize,
        non_manifold_edges_after: raw_report.non_manifold_edges_after.max(0) as usize,
        duplicated_shared_faces: raw_report.duplicated_shared_faces.max(0) as usize,
        synthesized_cap_faces: raw_report.synthesized_cap_faces.max(0) as usize,
        canonical_faces_converted: raw_report.canonical_faces_converted.max(0) as usize,
        repaired_watertight: raw_report.repaired_watertight == 1,
    };
    Ok((repaired, report))
}

pub(crate) fn filter_watertight_solids(
    shape: &SolidShape,
    handle: &OcctShapeGuard,
    span: Span,
) -> Result<SolidShape, KernelError> {
    verify_abi_handshake()?;
    let new_raw = unsafe { occt_bridge_filter_watertight_solids(handle.id.raw()) };
    let new_root = ShapeId::new(new_raw, "filter watertight solids")?;
    let parts = component_descriptors(&new_root)?;
    build_shape_with_mode(
        Arc::new(new_root),
        &shape.part_name,
        span,
        handle.options,
        parts,
        handle.brep_only,
    )
}

pub(crate) fn through_hole_radii(
    handle: &OcctShapeGuard,
    face_indices: &[usize],
) -> Option<Vec<f64>> {
    let indices = face_indices
        .iter()
        .map(|&index| i32::try_from(index))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let count = i32::try_from(indices.len()).ok()?;
    let mut radii = vec![0.0; indices.len()];
    let status = handle.with_single_operand(|id| {
        Ok(unsafe {
            occt_bridge_read_through_holes(id.raw(), count, indices.as_ptr(), radii.as_mut_ptr())
        })
    }).ok()?;
    (status == OCCT_OK).then_some(radii)
}

impl OcctShapeGuard {
    fn with_single_operand<T>(
        &self,
        operation: impl FnOnce(&ShapeId) -> Result<T, KernelError>,
    ) -> Result<T, KernelError> {
        // Use the same placed component whose triangulation defines the face indices.
        match self.components.as_slice() {
            [] => operation(&self.id),
            [part] if part.matrix == Mat4::identity() => operation(&part.shape),
            [part] => operation(&part.placed_shape()?),
            _ => Err(KernelError::OperationFailed("requires a single native solid".into())),
        }
    }
}

pub(super) fn edit_through_hole(
    shape: &SolidShape,
    handle: &OcctShapeGuard,
    face_index: usize,
    edit: crate::ThroughHoleEdit,
    span: Span,
) -> Result<SolidShape, KernelError> {
    use crate::ThroughHoleEdit;

    let invalid = |message: &str| failure(&format!("{} {message}", edit.name()));
    let count = i32::try_from(shape.faces.len()).map_err(|_| invalid("has too many faces"))?;
    let index = i32::try_from(face_index)
        .ok()
        .filter(|&index| index < count)
        .ok_or_else(|| invalid("selection does not identify a face of this operand"))?;
    let capacity = count - i32::from(matches!(edit, ThroughHoleEdit::Delete));
    let mut sources = vec![-1; capacity as usize];
    let mut raw = 0;
    let status = handle.with_single_operand(|id| {
        let (handle, sources) = (id.raw(), sources.as_mut_ptr());
        Ok(unsafe {
            match edit {
                ThroughHoleEdit::Offset(delta) => {
                    occt_bridge_offset_through_hole(handle, index, delta, capacity, sources, &mut raw)
                }
                ThroughHoleEdit::Move(offset) => occt_bridge_move_through_hole(
                    handle,
                    index,
                    offset.as_ptr(),
                    capacity,
                    sources,
                    &mut raw,
                ),
                ThroughHoleEdit::Delete => {
                    occt_bridge_delete_through_hole(handle, index, capacity, sources, &mut raw)
                }
            }
        })
    })?;
    match status {
        OCCT_OK => {}
        -2 => {
            return Err(invalid(
                "supports only a single full straight cylindrical through-hole with perpendicular planar openings",
            ));
        }
        -3 if matches!(edit, ThroughHoleEdit::Offset(_)) => {
            return Err(invalid(
                "would collapse the hole, change other topology, or produce invalid geometry",
            ));
        }
        -3 => return Err(invalid("would change other topology or fail native geometry validation")),
        -4 => return Err(KernelError::BackendUnavailable),
        -5 => return Err(invalid("requires an offset perpendicular to the hole axis")),
        _ => return Err(invalid("could not resolve the selected native face")),
    }
    let id = Arc::new(ShapeId::new(raw, &format!("{} returned no solid", edit.name()))?);
    let mut result = build_shape(id, &shape.part_name, span, handle.options, vec![])?;
    if sources.len() != result.faces.len() {
        return Err(invalid("returned an invalid face mapping"));
    }
    for (new_face, old_index) in result.faces.iter_mut().zip(sources) {
        let old_face = usize::try_from(old_index)
            .ok()
            .and_then(|i| shape.faces.get(i))
            .ok_or_else(|| invalid("returned an invalid face mapping"))?;
        new_face.provenance_tags.clone_from(&old_face.provenance_tags);
    }
    result.pmi.clone_from(&shape.pmi);
    Ok(result)
}

pub(crate) fn make_bspline_loft(
    spec: &BsplineLoftSpec,
    span: Span,
) -> Result<SolidShape, KernelError> {
    let count =
        i32::try_from(spec.sections.len()).map_err(|_| failure("too many loft sections"))?;
    let counts = spec
        .sections
        .iter()
        .map(|section| {
            i32::try_from(section.len()).map_err(|_| failure("loft section is too large"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let points: Vec<[f64; 3]> = spec.sections.iter().flatten().copied().collect();
    // The counts describe the consecutive triplets in points, and both buffers live through the call.
    let raw = unsafe {
        occt_bridge_make_bspline_loft(
            count,
            counts.as_ptr(),
            points.as_flattened().as_ptr(),
            i32::from(spec.make_solid),
            i32::from(spec.ruled),
        )
    };
    let id = Arc::new(ShapeId::new(raw, "B-spline loft failed")?);
    build_shape(
        id,
        "bspline loft",
        span,
        OcctImportOptions::default(),
        vec![],
    )
}

pub(crate) fn draft_solid_faces(
    shape: &SolidShape,
    spec: &DraftFacesSpec,
    span: Span,
) -> Result<SolidShape, KernelError> {
    draft_solid_faces_impl(shape, spec, None, span)
}

pub(crate) fn draft_solid_selected_faces(
    shape: &SolidShape,
    spec: &DraftFacesSpec,
    face_indices: &[usize],
    span: Span,
) -> Result<SolidShape, KernelError> {
    draft_solid_faces_impl(shape, spec, Some(face_indices), span)
}

fn draft_solid_faces_impl(
    shape: &SolidShape,
    spec: &DraftFacesSpec,
    selected_faces: Option<&[usize]>,
    span: Span,
) -> Result<SolidShape, KernelError> {
    // Scale before OCCT normalizes the directions to avoid squaring very large or small components.
    fn scaled_direction(direction: [f64; 3]) -> [f64; 3] {
        let scale = direction.into_iter().map(f64::abs).fold(0.0, f64::max);
        direction.map(|component| component / scale)
    }

    let native_indices = match selected_faces {
        Some(indices) => {
            if indices.is_empty() {
                return Err(failure("draft requires at least one selected face"));
            }
            let mut seen = std::collections::BTreeSet::new();
            let mut mapped = Vec::with_capacity(indices.len());
            for &idx in indices {
                let face = shape
                    .faces
                    .get(idx)
                    .ok_or_else(|| failure("draft face index out of range"))?;
                let native_idx = face_index_of(face).ok_or_else(|| {
                    failure("selective face draft requires a native OCCT solid with native face IDs")
                })?;
                if !seen.insert(native_idx) {
                    return Err(failure("duplicate draft face index"));
                }
                let raw_idx = i32::try_from(native_idx)
                    .map_err(|_| failure("draft face index out of range"))?;
                mapped.push(raw_idx);
            }
            let _ = i32::try_from(mapped.len())
                .map_err(|_| failure("too many draft faces selected"))?;
            Some(mapped)
        }
        None => None,
    };

    let pull = scaled_direction(spec.pull_dir);
    let normal = scaled_direction(spec.neutral_normal);
    let operation = if native_indices.is_some() {
        "draft selected faces"
    } else {
        "draft faces"
    };
    edit_freeform_shape(shape, span, operation, |handle| {
        // All three pointers refer to live three-element arrays.
        unsafe {
            match native_indices.as_deref() {
                Some(indices) => occt_bridge_draft_selected_faces(
                    handle,
                    spec.draft_angle_deg,
                    pull.as_ptr(),
                    spec.neutral_origin_mm.as_ptr(),
                    normal.as_ptr(),
                    indices.as_ptr(),
                    indices.len() as i32,
                ),
                None => occt_bridge_draft_faces(
                    handle,
                    spec.draft_angle_deg,
                    pull.as_ptr(),
                    spec.neutral_origin_mm.as_ptr(),
                    normal.as_ptr(),
                ),
            }
        }
    })
}

pub(crate) fn variable_fillet_solid(
    shape: &SolidShape,
    spec: &VariableFilletSpec,
    span: Span,
) -> Result<SolidShape, KernelError> {
    edit_freeform_shape(shape, span, "variable fillet", |handle| unsafe {
        occt_bridge_variable_fillet(handle, spec.r_start_mm, spec.r_end_mm)
    })
}

pub(crate) fn fillet(
    shape: &SolidShape,
    radius: f64,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    edit_native_shape(shape, span, "fillet", |handle| unsafe {
        occt_bridge_fillet_all(handle, radius)
    })
}

pub(crate) fn chamfer(
    shape: &SolidShape,
    distance: f64,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    edit_native_shape(shape, span, "chamfer", |handle| unsafe {
        occt_bridge_chamfer_all(handle, distance)
    })
}

pub(crate) fn shell(
    shape: &SolidShape,
    thickness: f64,
    [x, y, z]: [f64; 3],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    edit_native_shape(shape, span, "shell", |handle| unsafe {
        occt_bridge_shell(handle, thickness, x, y, z)
    })
}

fn edit_freeform_shape(
    shape: &SolidShape,
    span: Span,
    operation: &str,
    edit: impl FnOnce(u64) -> u64,
) -> Result<SolidShape, KernelError> {
    edit_native_shape(shape, span, operation, edit).map_err(Into::into)
}

fn edit_native_shape(
    shape: &SolidShape,
    span: Span,
    operation: &str,
    edit: impl FnOnce(u64) -> u64,
) -> Result<SolidShape, KernelOperationError> {
    let operand = native_operand(shape)?
        .ok_or_else(|| failure(&format!("{operation} requires a nonempty shape")))?;
    let id = Arc::new(ShapeId::from_ffi(
        edit(operand.raw()),
        &format!("{operation} failed"),
    )?);
    Ok(build_shape(
        id,
        &shape.part_name,
        span,
        native_options([shape]),
        vec![],
    )?)
}

pub(crate) fn quad_grid_to_bspline_solid(
    spec: &QuadGridSurfaceSpec,
    span: Span,
) -> Result<SolidShape, KernelError> {
    let invalid = || failure("invalid B-spline grid dimensions");
    let nu = i32::try_from(spec.nu).map_err(|_| invalid())?;
    let nv = i32::try_from(spec.nv).map_err(|_| invalid())?;
    if nu.checked_mul(nv).map(|count| count as usize) != Some(spec.xyz_grid.len()) {
        return Err(invalid());
    }
    // The buffer contains exactly nu * nv triplets in U-major order.
    let raw = unsafe {
        occt_bridge_quad_grid_to_bspline_surface(
            nu,
            nv,
            spec.xyz_grid.as_flattened().as_ptr(),
            spec.thickness_mm,
        )
    };
    let id = Arc::new(ShapeId::new(raw, "quad-grid B-spline surface fit failed")?);
    build_shape(
        id,
        "quad grid surface",
        span,
        OcctImportOptions::default(),
        vec![],
    )
}

pub(crate) fn make_sphere(
    [x, y, z]: [f64; 3],
    radius_mm: f64,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let raw = unsafe { occt_bridge_make_sphere(x, y, z, radius_mm) };
    constructed(ShapeId::from_ffi(raw, "sphere")?, "sphere", span)
}

pub(crate) fn make_torus(
    [x, y, z]: [f64; 3],
    [ax, ay, az]: [f64; 3],
    major_r_mm: f64,
    minor_r_mm: f64,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let raw = unsafe { occt_bridge_make_torus(x, y, z, ax, ay, az, major_r_mm, minor_r_mm) };
    constructed(ShapeId::from_ffi(raw, "torus")?, "torus", span)
}

pub(crate) fn split_solid(
    target: &SolidShape,
    tool: &SolidShape,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let tool = exact_geometry_operand(tool, "split tool")?;
    edit_native_shape(target, span, "split solid", |target| unsafe {
        occt_bridge_split_solid(target, tool.raw())
    })
}

pub(crate) fn section_plane(
    target: &SolidShape,
    [ox, oy, oz]: [f64; 3],
    [nx, ny, nz]: [f64; 3],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let target_id = exact_geometry_operand(target, "section target")?;
    let raw = unsafe { occt_bridge_section_plane(target_id.raw(), ox, oy, oz, nx, ny, nz) };
    let id = Arc::new(ShapeId::from_ffi(raw, "plane section")?);
    Ok(build_shape(
        id,
        &target.part_name,
        span,
        native_options([target]),
        vec![],
    )?)
}

pub(crate) fn make_half_space(
    [ox, oy, oz]: [f64; 3],
    [nx, ny, nz]: [f64; 3],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let raw = unsafe { occt_bridge_make_half_space(ox, oy, oz, nx, ny, nz) };
    let mut id = ShapeId::from_ffi(raw, "half-space")?;
    id.is_half_space = true;
    Ok(build_shape(
        Arc::new(id),
        "half-space",
        span,
        OcctImportOptions::default(),
        vec![],
    )?)
}

pub(crate) fn shell_faces(
    target: &SolidShape,
    thickness_mm: f64,
    open_face_indices: &[u32],
    outward: bool,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let count =
        u32::try_from(open_face_indices.len()).map_err(|_| failure("too many open faces"))?;
    edit_native_shape(target, span, "shell faces", |target| unsafe {
        occt_bridge_shell_faces(
            target,
            thickness_mm,
            open_face_indices.as_ptr(),
            count,
            i32::from(outward),
        )
    })
}

pub(crate) fn variable_fillet_edges(
    target: &SolidShape,
    edge_radii: &[(u32, f64, f64)],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let count = u32::try_from(edge_radii.len()).map_err(|_| failure("too many fillet edges"))?;
    let mut indices = Vec::with_capacity(edge_radii.len());
    let mut starts = Vec::with_capacity(edge_radii.len());
    let mut ends = Vec::with_capacity(edge_radii.len());
    for &(index, start, end) in edge_radii {
        indices.push(index);
        starts.push(start);
        ends.push(end);
    }
    edit_native_shape(target, span, "variable fillet edges", |target| unsafe {
        occt_bridge_variable_fillet_edges(
            target,
            indices.as_ptr(),
            starts.as_ptr(),
            ends.as_ptr(),
            count,
        )
    })
}

#[derive(Default)]
struct OcctProfileAuxEncoder {
    segments: Vec<OcctProfileSegment2D>,
    doubles: Vec<f64>,
    ints: Vec<i32>,
    ellipses: Vec<OcctEllipse2DDesc>,
    bsplines: Vec<OcctBSpline2DDesc>,
}

impl OcctProfileAuxEncoder {
    fn extend(&mut self, segments: &[ProfileSegment2D]) -> Result<(), KernelOperationError> {
        for segment in segments {
            self.push(segment)?;
        }
        Ok(())
    }

    fn push(&mut self, segment: &ProfileSegment2D) -> Result<(), KernelOperationError> {
        let encoded = match segment {
            ProfileSegment2D::EllipseArc {
                center,
                rx,
                ry,
                rotation_rad,
                start_rad,
                end_rad,
                full,
                ccw,
            } => {
                finite_vector(center, "profile ellipse center")?;
                finite_vector(
                    &[*rx, *ry, *rotation_rad, *start_rad, *end_rad],
                    "profile ellipse parameters",
                )?;
                let index = profile_buffer_count(self.ellipses.len())?;
                self.ellipses.push(OcctEllipse2DDesc {
                    center_u: center[0],
                    center_v: center[1],
                    rx: *rx,
                    ry: *ry,
                    rotation_rad: *rotation_rad,
                    start_rad: *start_rad,
                    end_rad: *end_rad,
                    full_ellipse: i32::from(*full),
                    ccw: i32::from(*ccw),
                });
                encode_aux_segment(segment, 3, index)?
            }
            ProfileSegment2D::BSpline2D {
                degree,
                closed,
                poles,
                weights,
                knots,
                multiplicities,
            } => {
                if knots.len() != multiplicities.len()
                    || weights.as_ref().is_some_and(|w| w.len() != poles.len())
                {
                    return Err(
                        failure("B-spline knot, multiplicity or weight count mismatch").into(),
                    );
                }
                let index = profile_buffer_count(self.bsplines.len())?;
                let pole_offset = profile_buffer_count(self.doubles.len())?;
                self.doubles.extend_from_slice(poles.as_flattened());
                let weight_offset = if let Some(weights) = weights {
                    let offset = profile_buffer_count(self.doubles.len())?;
                    self.doubles.extend_from_slice(weights);
                    offset
                } else {
                    -1
                };
                let knot_offset = profile_buffer_count(self.doubles.len())?;
                self.doubles.extend_from_slice(knots);
                let mult_offset = profile_buffer_count(self.ints.len())?;
                self.ints.extend_from_slice(multiplicities);
                self.bsplines.push(OcctBSpline2DDesc {
                    degree: i32::try_from(*degree)
                        .map_err(|_| failure("B-spline degree exceeds i32"))?,
                    closed: i32::from(*closed),
                    rational: i32::from(weights.is_some()),
                    pole_offset,
                    pole_count: profile_buffer_count(poles.len())?,
                    weight_offset,
                    knot_offset,
                    mult_offset,
                    knot_count: profile_buffer_count(knots.len())?,
                });
                encode_aux_segment(segment, 4, index)?
            }
            _ => encode_legacy_profile_segment(segment)?,
        };
        self.segments.push(encoded);
        Ok(())
    }

    fn aux(&self) -> Result<Option<OcctProfileAuxBuffer>, KernelOperationError> {
        if self.ellipses.is_empty() && self.bsplines.is_empty() {
            return Ok(None);
        }
        // The caller keeps this encoder and its immutable backing buffers alive
        // until the synchronous bridge operation returns.
        Ok(Some(OcctProfileAuxBuffer {
            doubles: self.doubles.as_ptr(),
            double_count: profile_buffer_count(self.doubles.len())?,
            ints: self.ints.as_ptr(),
            int_count: profile_buffer_count(self.ints.len())?,
            ellipses: self.ellipses.as_ptr(),
            ellipse_count: profile_buffer_count(self.ellipses.len())?,
            bsplines: self.bsplines.as_ptr(),
            bspline_count: profile_buffer_count(self.bsplines.len())?,
        }))
    }
}

fn profile_buffer_count(len: usize) -> Result<i32, KernelOperationError> {
    i32::try_from(len).map_err(|_| failure("profile buffer length exceeds i32").into())
}

fn encode_aux_segment(
    segment: &ProfileSegment2D,
    kind: i32,
    reserved: i32,
) -> Result<OcctProfileSegment2D, KernelOperationError> {
    let ([u0, v0], [u1, v1]) = segment
        .curve_endpoints()
        .ok_or_else(|| failure("invalid exact profile curve endpoints"))?;
    Ok(OcctProfileSegment2D {
        kind,
        reserved,
        u0,
        v0,
        u1,
        v1,
        u_mid: 0.0,
        v_mid: 0.0,
    })
}

pub(crate) fn revolve_profile(
    frame: ProfileFrame3D,
    segments: &[ProfileSegment2D],
    axis_origin_mm: [f64; 3],
    axis_dir: [f64; 3],
    angle_deg: f64,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let mut encoder = OcctProfileAuxEncoder::default();
    encoder.extend(segments)?;
    let count = profile_buffer_count(encoder.segments.len())?;
    let aux = encoder.aux()?;
    let raw = unsafe {
        occt_bridge_revolve_profile_ex(
            &frame.into(),
            encoder.segments.as_ptr(),
            count,
            axis_origin_mm.as_ptr(),
            axis_dir.as_ptr(),
            angle_deg,
            aux.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
        )
    };
    constructed(
        ShapeId::from_ffi(raw, "profile revolve")?,
        "profile revolve",
        span,
    )
}

struct EncodedSweepSpine<'a> {
    curve_kind: i32,
    points: Cow<'a, [[f64; 3]]>,
    path_count: i32,
    closed: i32,
    has_start_tangent: i32,
    has_end_tangent: i32,
    start_tangent: Option<[f64; 3]>,
    end_tangent: Option<[f64; 3]>,
}

fn encode_sweep_spine<'a>(
    spine: &'a SweepSpine3D,
) -> Result<EncodedSweepSpine<'a>, KernelOperationError> {
    let (curve_kind, points, closed, start_tangent, end_tangent) = match spine {
        SweepSpine3D::Polyline { points, closed } => {
            (0, Cow::Borrowed(points.as_slice()), *closed, None, None)
        }
        SweepSpine3D::BSplineInterpolate {
            points,
            closed,
            start_tangent,
            end_tangent,
            ..
        } => (
            1,
            Cow::Borrowed(points.as_slice()),
            *closed,
            *start_tangent,
            *end_tangent,
        ),
        SweepSpine3D::Helix {
            radius_mm,
            pitch_mm,
            turns,
            origin_mm,
            axis,
            x_dir,
            left_handed,
            ..
        } => {
            spine
                .helix_geometry()
                .map_err(KernelError::OperationFailed)?;
            let signed_turns = if *left_handed { -*turns } else { *turns };
            let parameters = vec![
                [*radius_mm, *pitch_mm, signed_turns],
                *origin_mm,
                *axis,
                *x_dir,
            ];
            (2, Cow::Owned(parameters), false, None, None)
        }
    };
    if points.len() < 2 {
        return Err(failure("sweep path requires at least 2 3D points").into());
    }
    for point in points.iter() {
        finite_vector(point, "sweep path point")?;
    }
    let path_count = i32::try_from(points.len()).map_err(|_| failure("sweep path is too large"))?;
    let has_start_tangent = match start_tangent {
        Some(ref tangent) => {
            finite_vector(tangent, "sweep start tangent")?;
            1
        }
        None => 0,
    };
    let has_end_tangent = match end_tangent {
        Some(ref tangent) => {
            finite_vector(tangent, "sweep end tangent")?;
            1
        }
        None => 0,
    };
    Ok(EncodedSweepSpine {
        curve_kind,
        points,
        path_count,
        closed: i32::from(closed),
        has_start_tangent,
        has_end_tangent,
        start_tangent,
        end_tangent,
    })
}

pub(crate) fn sweep_profile(
    frame: ProfileFrame3D,
    segments: &[ProfileSegment2D],
    path_xyz: &[[f64; 3]],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    if segments.iter().any(ProfileSegment2D::uses_profile_aux) {
        return sweep_profile_loops(frame, &[profile_loop(segments.to_vec())], path_xyz, span);
    }
    let path_count =
        i32::try_from(path_xyz.len()).map_err(|_| failure("too many sweep path points"))?;
    let count = profile_buffer_count(segments.len())?;
    let segments = segments
        .iter()
        .map(encode_legacy_profile_segment)
        .collect::<Result<Vec<_>, _>>()?;
    let raw = unsafe {
        occt_bridge_sweep_profile(
            &frame.into(),
            segments.as_ptr(),
            count,
            path_xyz.as_flattened().as_ptr(),
            path_count,
        )
    };
    constructed(
        ShapeId::from_ffi(raw, "profile sweep")?,
        "profile sweep",
        span,
    )
}

pub(crate) fn sweep_curve_profile(
    frame: ProfileFrame3D,
    segments: &[ProfileSegment2D],
    spine: &SweepSpine3D,
    keep_normal: bool,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    if segments.iter().any(ProfileSegment2D::uses_profile_aux) {
        return sweep_curve_profile_loops(
            frame,
            &[profile_loop(segments.to_vec())],
            spine,
            keep_normal,
            span,
        );
    }
    let count = profile_buffer_count(segments.len())?;
    let segments = segments
        .iter()
        .map(encode_legacy_profile_segment)
        .collect::<Result<Vec<_>, _>>()?;
    let encoded = encode_sweep_spine(spine)?;
    let start_ptr = encoded
        .start_tangent
        .as_ref()
        .map_or(std::ptr::null(), |v| v.as_ptr());
    let end_ptr = encoded
        .end_tangent
        .as_ref()
        .map_or(std::ptr::null(), |v| v.as_ptr());
    let raw = unsafe {
        occt_bridge_sweep_curve_profile(
            &frame.into(),
            segments.as_ptr(),
            count,
            encoded.curve_kind,
            encoded.points.as_flattened().as_ptr(),
            encoded.path_count,
            encoded.closed,
            encoded.has_start_tangent,
            start_ptr,
            encoded.has_end_tangent,
            end_ptr,
            i32::from(keep_normal),
        )
    };
    constructed(
        ShapeId::from_ffi(raw, "curve profile sweep")?,
        "curve profile sweep",
        span,
    )
}

pub(crate) fn loft_profiles(
    frames: &[ProfileFrame3D],
    section_segments: &[Vec<ProfileSegment2D>],
    ruled: bool,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    if frames.len() < 2 || frames.len() != section_segments.len() {
        return Err(failure(
            "profile loft requires at least two frames and one segment list per frame",
        )
        .into());
    }
    if section_segments
        .iter()
        .flatten()
        .any(ProfileSegment2D::uses_profile_aux)
    {
        let sections: Vec<_> = section_segments
            .iter()
            .map(|s| vec![profile_loop(s.clone())])
            .collect();
        return loft_profiles_loops(frames, &sections, ruled, span);
    }
    let section_count =
        i32::try_from(frames.len()).map_err(|_| failure("too many loft sections"))?;
    let frames: Vec<_> = frames
        .iter()
        .copied()
        .map(OcctProfileFrame3D::from)
        .collect();
    let mut counts = Vec::with_capacity(frames.len());
    let mut segments = Vec::new();
    let mut total = 0i32;
    for section in section_segments {
        let count = i32::try_from(section.len()).map_err(|_| failure("too many loft segments"))?;
        total = total
            .checked_add(count)
            .ok_or_else(|| failure("too many loft segments"))?;
        counts.push(count);
        for segment in section {
            segments.push(encode_legacy_profile_segment(segment)?);
        }
    }
    let raw = unsafe {
        occt_bridge_loft_profiles(
            section_count,
            frames.as_ptr(),
            counts.as_ptr(),
            segments.as_ptr(),
            total,
            i32::from(ruled),
        )
    };
    constructed(
        ShapeId::from_ffi(raw, "profile loft")?,
        "profile loft",
        span,
    )
}

fn profile_loop(segments: Vec<ProfileSegment2D>) -> ProfileLoop2D {
    ProfileLoop2D {
        segments,
        polygon_2d: Vec::new(),
        is_outer: true,
    }
}

fn encode_profile_loop_list(
    loops: &[ProfileLoop2D],
    encoder: &mut OcctProfileAuxEncoder,
    loop_segment_counts: &mut Vec<i32>,
    loop_is_outer: &mut Vec<i32>,
) -> Result<(), KernelOperationError> {
    if loops.is_empty() {
        return Err(failure("profile requires at least one closed loop").into());
    }
    for lp in loops {
        let before = encoder.segments.len();
        if !lp.segments.is_empty() {
            encoder.extend(&lp.segments)?;
        } else {
            let mut poly = lp.polygon_2d.as_slice();
            if let [first, .., last] = poly
                && poly.len() > 3
                && (first[0] - last[0]).abs() <= 1e-9
                && (first[1] - last[1]).abs() <= 1e-9
            {
                poly = &poly[..poly.len() - 1];
            }
            if poly.len() < 3 {
                return Err(
                    failure("profile loop polygon requires at least 3 distinct vertices").into(),
                );
            }
            for (&start, &end) in poly.iter().zip(poly.iter().cycle().skip(1)) {
                encoder.push(&ProfileSegment2D::Line { start, end })?;
            }
        }
        loop_segment_counts.push(profile_buffer_count(encoder.segments.len() - before)?);
        loop_is_outer.push(i32::from(lp.is_outer));
    }
    Ok(())
}

pub(crate) fn sweep_profile_loops(
    frame: ProfileFrame3D,
    loops: &[ProfileLoop2D],
    path_xyz: &[[f64; 3]],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let path_count =
        i32::try_from(path_xyz.len()).map_err(|_| failure("too many sweep path points"))?;
    let mut encoder = OcctProfileAuxEncoder::default();
    let mut loop_counts = Vec::with_capacity(loops.len());
    let mut loop_outer = Vec::with_capacity(loops.len());
    encode_profile_loop_list(loops, &mut encoder, &mut loop_counts, &mut loop_outer)?;
    let total_segs = profile_buffer_count(encoder.segments.len())?;
    let total_loops =
        i32::try_from(loop_counts.len()).map_err(|_| failure("too many profile loops"))?;
    let aux = encoder.aux()?;
    let raw = unsafe {
        occt_bridge_sweep_profile_loops_ex(
            &frame.into(),
            encoder.segments.as_ptr(),
            total_segs,
            loop_counts.as_ptr(),
            loop_outer.as_ptr(),
            total_loops,
            path_xyz.as_flattened().as_ptr(),
            path_count,
            aux.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
        )
    };
    constructed(
        ShapeId::from_ffi(raw, "profile sweep loops")?,
        "profile sweep loops",
        span,
    )
}

pub(crate) fn sweep_curve_profile_loops(
    frame: ProfileFrame3D,
    loops: &[ProfileLoop2D],
    spine: &SweepSpine3D,
    keep_normal: bool,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let mut encoder = OcctProfileAuxEncoder::default();
    let mut loop_counts = Vec::with_capacity(loops.len());
    let mut loop_outer = Vec::with_capacity(loops.len());
    encode_profile_loop_list(loops, &mut encoder, &mut loop_counts, &mut loop_outer)?;
    let total_segs = profile_buffer_count(encoder.segments.len())?;
    let total_loops =
        i32::try_from(loop_counts.len()).map_err(|_| failure("too many profile loops"))?;
    let encoded = encode_sweep_spine(spine)?;
    let start_ptr = encoded
        .start_tangent
        .as_ref()
        .map_or(std::ptr::null(), |v| v.as_ptr());
    let end_ptr = encoded
        .end_tangent
        .as_ref()
        .map_or(std::ptr::null(), |v| v.as_ptr());
    let aux = encoder.aux()?;
    let raw = unsafe {
        occt_bridge_sweep_curve_profile_loops_ex(
            &frame.into(),
            encoder.segments.as_ptr(),
            total_segs,
            loop_counts.as_ptr(),
            loop_outer.as_ptr(),
            total_loops,
            encoded.curve_kind,
            encoded.points.as_flattened().as_ptr(),
            encoded.path_count,
            encoded.closed,
            encoded.has_start_tangent,
            start_ptr,
            encoded.has_end_tangent,
            end_ptr,
            i32::from(keep_normal),
            aux.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
        )
    };
    constructed(
        ShapeId::from_ffi(raw, "curve profile sweep loops")?,
        "curve profile sweep loops",
        span,
    )
}

pub(crate) fn loft_profiles_loops(
    frames: &[ProfileFrame3D],
    section_loops: &[Vec<ProfileLoop2D>],
    ruled: bool,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    if frames.len() < 2 || frames.len() != section_loops.len() {
        return Err(failure(
            "profile loft requires at least two frames and one loop list per frame",
        )
        .into());
    }
    let section_count =
        i32::try_from(frames.len()).map_err(|_| failure("too many loft sections"))?;
    let frames: Vec<_> = frames
        .iter()
        .copied()
        .map(OcctProfileFrame3D::from)
        .collect();
    let mut section_loop_counts = Vec::with_capacity(frames.len());
    let mut loop_counts = Vec::new();
    let mut loop_outer = Vec::new();
    let mut encoder = OcctProfileAuxEncoder::default();
    for sec in section_loops {
        let lc = i32::try_from(sec.len()).map_err(|_| failure("too many loft loops"))?;
        section_loop_counts.push(lc);
        encode_profile_loop_list(sec, &mut encoder, &mut loop_counts, &mut loop_outer)?;
    }
    let total_loops =
        i32::try_from(loop_counts.len()).map_err(|_| failure("too many loft loops"))?;
    let total_segs = profile_buffer_count(encoder.segments.len())?;
    let aux = encoder.aux()?;
    let raw = unsafe {
        occt_bridge_loft_profiles_loops_ex(
            section_count,
            frames.as_ptr(),
            section_loop_counts.as_ptr(),
            loop_counts.as_ptr(),
            loop_outer.as_ptr(),
            total_loops,
            encoder.segments.as_ptr(),
            total_segs,
            i32::from(ruled),
            aux.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
        )
    };
    constructed(
        ShapeId::from_ffi(raw, "profile loft loops")?,
        "profile loft loops",
        span,
    )
}

pub(crate) fn sew_bspline_patches(
    patches: &[QuadGridSurfaceSpec],
    sewing_tol_mm: f64,
    make_solid: bool,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    crate::freeform::validate_sewing(patches, sewing_tol_mm)?;
    let count = i32::try_from(patches.len()).map_err(|_| failure("too many B-spline patches"))?;
    let mut nu = Vec::with_capacity(patches.len());
    let mut nv = Vec::with_capacity(patches.len());
    let mut points = Vec::new();
    for patch in patches {
        // validate_sewing bounds both dimensions and checks the exact buffer length.
        nu.push(patch.nu as i32);
        nv.push(patch.nv as i32);
        points.extend_from_slice(&patch.xyz_grid);
    }
    let raw = unsafe {
        occt_bridge_sew_quad_grids(
            count,
            nu.as_ptr(),
            nv.as_ptr(),
            points.as_flattened().as_ptr(),
            sewing_tol_mm,
            i32::from(make_solid),
        )
    };
    let id = ShapeId::from_ffi(raw, "sew B-spline patches")?;
    if make_solid {
        constructed(id, "sewn B-spline solid", span)
    } else {
        Ok(build_shape(
            Arc::new(id),
            "sewn B-spline patches",
            span,
            OcctImportOptions::default(),
            vec![],
        )?)
    }
}

fn exact_geometry_operand(
    shape: &SolidShape,
    name: &str,
) -> Result<Arc<ShapeId>, KernelOperationError> {
    if let KernelPayload::Occt(handle) = &shape.payload
        && handle.metrics.edge_count > 0
    {
        return Ok(handle.id.clone());
    }
    native_operand(shape)?
        .ok_or_else(|| failure(&format!("{name} requires nonempty geometry")).into())
}

pub(crate) fn distance_extrema(
    a: &SolidShape,
    b: &SolidShape,
) -> Result<ExactDistanceExtrema, KernelOperationError> {
    let a = exact_geometry_operand(a, "first distance operand")?;
    let b = exact_geometry_operand(b, "second distance operand")?;
    let mut out = OcctDistanceExtremaResult::default();
    ffi_status(
        unsafe { occt_bridge_distance_extrema(a.raw(), b.raw(), &mut out) },
        "distance extrema",
    )?;
    Ok(ExactDistanceExtrema {
        min_distance_mm: out.min_distance_mm,
        witness_a_mm: out.witness_a,
        witness_b_mm: out.witness_b,
        intersects: out.intersects != 0,
        penetration_volume_mm3: out.penetration_volume_mm3,
    })
}

pub(crate) fn last_operation_history(result: &SolidShape) -> Option<KernelFaceHistory> {
    let KernelPayload::Occt(handle) = &result.payload else {
        return None;
    };
    let mut json = vec![0u8; 4096];
    let max_cap = i32::MAX as usize + 1;
    loop {
        let status = unsafe {
            occt_bridge_get_last_history(
                handle.raw_handle(),
                json.as_mut_ptr().cast(),
                json.len() as u32,
            )
        };
        if let Ok(len) = usize::try_from(status) {
            return KernelFaceHistory::from_bridge_json(json.get(..len)?);
        }
        // Missing history uses the same return code as an undersized buffer.
        // Only retry the latter, and consume the diagnostic without publishing it.
        let err = take_bridge_error()?;
        if err.message != "History output buffer is too small" || json.len() == max_cap {
            return None;
        }
        let cap = json.len().saturating_mul(2).min(max_cap);
        json.try_reserve_exact(cap - json.len()).ok()?;
        json.resize(cap, 0);
    }
}

type NativeBoolean = unsafe extern "C" fn(u64, u64) -> u64;

fn apply(
    op: NativeBoolean,
    base: &ShapeId,
    tool: &ShapeId,
) -> Result<Arc<ShapeId>, KernelOperationError> {
    ShapeId::from_ffi(
        unsafe { op(base.raw(), tool.raw()) },
        "boolean operation failed",
    )
    .map(Arc::new)
}

fn native_operand(shape: &SolidShape) -> Result<Option<Arc<ShapeId>>, KernelOperationError> {
    match &shape.payload {
        KernelPayload::Analytic => lift_analytic_to_occt(&shape.csg),
        KernelPayload::Occt(handle) => {
            Ok((handle.metrics.face_count > 0).then(|| handle.id.clone()))
        }
        KernelPayload::TriMesh => Err(KernelError::UnsupportedMixedBoolean.into()),
    }
}

pub(crate) fn check_interference(
    a: &SolidShape,
    b: &SolidShape,
    min_clearance_mm: f64,
) -> Result<Option<crate::InterferenceViolation>, KernelError> {
    use crate::InterferenceViolation;

    if unsafe { occt_bridge_has_exact_interference() } != 1 {
        return Err(KernelError::BackendUnavailable);
    }
    let a = native_operand(a)?.ok_or(KernelError::OpenShell)?;
    let b = native_operand(b)?.ok_or(KernelError::OpenShell)?;
    let mut measurement = f64::NAN;
    let status = unsafe {
        occt_bridge_check_interference(a.raw(), b.raw(), min_clearance_mm, &mut measurement)
    };
    match status {
        OCCT_OK => Ok(None),
        1 if measurement.is_finite() && measurement > 0.0 => {
            Ok(Some(InterferenceViolation::Overlap {
                volume_mm3: measurement,
            }))
        }
        2 if measurement.is_finite() && measurement >= 0.0 => {
            Ok(Some(InterferenceViolation::Clearance {
                distance_mm: measurement,
            }))
        }
        -2 => Err(KernelError::OpenShell),
        -4 => Err(KernelError::BackendUnavailable),
        _ => Err(ffi_failure("exact interference check failed").into()),
    }
}

pub(crate) fn measure_symmetric_difference(
    candidate: &SolidShape,
    reference: &SolidShape,
) -> Result<crate::SymmetricDifference, KernelError> {
    let candidate = native_operand(candidate)?.ok_or(KernelError::OpenShell)?;
    let reference = native_operand(reference)?.ok_or(KernelError::OpenShell)?;
    let mut volumes = OcctBridgeSymmetricDifference::default();
    let status = unsafe {
        occt_bridge_measure_symmetric_difference(candidate.raw(), reference.raw(), &mut volumes)
    };
    match status {
        OCCT_OK => crate::SymmetricDifference::from_volumes(
            volumes.candidate_only_mm3,
            volumes.reference_only_mm3,
            volumes.reference_volume_mm3,
        ),
        -2 => Err(KernelError::OpenShell),
        -4 => Err(KernelError::BackendUnavailable),
        -5 => Err(failure("exact comparison requires one solid per operand")),
        _ => Err(ffi_failure("exact OCCT symmetric difference failed").into()),
    }
}

fn native_options<'a>(shapes: impl IntoIterator<Item = &'a SolidShape>) -> OcctImportOptions {
    shapes
        .into_iter()
        .find_map(|shape| match &shape.payload {
            KernelPayload::Occt(handle) => Some(handle.options),
            _ => None,
        })
        .unwrap_or_default()
}

pub(crate) fn boolean_union(
    mut shapes: Vec<SolidShape>,
    name: &str,
) -> Result<SolidShape, KernelOperationError> {
    let options = native_options(&shapes);
    let operands: Vec<_> = shapes
        .iter()
        .enumerate()
        .filter_map(|(i, shape)| {
            native_operand(shape)
                .transpose()
                .map(|id| id.map(|id| (i, id)))
        })
        .collect::<Result<_, _>>()?;
    let id = match operands.as_slice() {
        [] => return Ok(SolidShape::empty(name)),
        [(i, _)] => {
            let mut solid = shapes.swap_remove(*i);
            solid.part_name = name.into();
            return Ok(solid);
        }
        [(_, a), (_, b)] => apply(occt_bridge_boolean_union, a, b)?,
        _ => {
            let handles: Vec<_> = operands.iter().map(|(_, id)| id.raw()).collect();
            let count = i32::try_from(handles.len())
                .map_err(|_| failure("boolean union operand count exceeds ABI limit"))?;
            // SAFETY: `handles` contains `count` live native handles owned by `operands`.
            let raw = unsafe { occt_bridge_boolean_union_many(handles.as_ptr(), count) };
            Arc::new(ShapeId::from_ffi(raw, "boolean union many")?)
        }
    };
    let span = first_span(&shapes[operands[0].0]);
    let mut result = build_boolean(id, name, span, options)?;
    propagate_face_tags(&mut result, shapes.iter().flat_map(|shape| &shape.faces));
    result
        .pmi
        .extend(shapes.into_iter().flat_map(|shape| shape.pmi));
    Ok(result)
}

pub(crate) fn boolean_subtract(
    base: SolidShape,
    tools: Vec<SolidShape>,
) -> Result<SolidShape, KernelOperationError> {
    let options = native_options(std::iter::once(&base).chain(&tools));
    let Some(base_id) = native_operand(&base)? else {
        return Ok(base);
    };
    let mut tool_ids = Vec::with_capacity(tools.len());
    for tool in &tools {
        if let Some(tool_id) = native_operand(tool)? {
            tool_ids.push(tool_id);
        }
    }
    if tool_ids.is_empty() {
        return Ok(base);
    }
    let id = if tool_ids.len() == 1 {
        apply(occt_bridge_boolean_cut, &base_id, &tool_ids[0])?
    } else {
        let handles: Vec<u64> = tool_ids.iter().map(|tool_id| tool_id.raw()).collect();
        let count = i32::try_from(handles.len())
            .map_err(|_| failure("boolean subtract tool count exceeds ABI limit"))?;
        std::sync::Arc::new(ShapeId::from_ffi(
            unsafe { occt_bridge_boolean_cut_many(base_id.raw(), handles.as_ptr(), count) },
            "boolean cut many",
        )?)
    };
    let mut result = build_boolean(id, &base.part_name, first_span(&base), options)?;
    propagate_face_tags(
        &mut result,
        base.faces
            .iter()
            .chain(tools.iter().flat_map(|tool| &tool.faces)),
    );
    result.pmi = base.pmi;
    result
        .pmi
        .extend(tools.into_iter().flat_map(|tool| tool.pmi));
    Ok(result)
}

pub(crate) fn boolean_intersect(
    base: SolidShape,
    tool: SolidShape,
) -> Result<SolidShape, KernelOperationError> {
    let options = native_options([&base, &tool]);
    let (Some(a), Some(b)) = (native_operand(&base)?, native_operand(&tool)?) else {
        return Ok(SolidShape::empty(&base.part_name));
    };
    let id = apply(occt_bridge_boolean_intersect, &a, &b)?;
    let mut result = build_boolean(id, &base.part_name, first_span(&base), options)?;
    propagate_face_tags(&mut result, base.faces.iter().chain(&tool.faces));
    Ok(result)
}

fn build_boolean(
    id: Arc<ShapeId>,
    name: &str,
    span: Span,
    options: OcctImportOptions,
) -> Result<SolidShape, KernelError> {
    let solid = build_shape(id, name, span, options, vec![])?;
    if let KernelPayload::Occt(handle) = &solid.payload
        && handle.is_open_shell()
    {
        return Err(KernelError::OpenShell);
    }
    Ok(solid)
}

fn face_bbox(face: &BRepFace) -> BBox3 {
    let mut bbox = BBox3::empty();
    for p in face.vertices.chunks_exact(3) {
        bbox.expand_point([p[0], p[1], p[2]]);
    }
    bbox
}

fn norm(v: [f64; 3]) -> f64 {
    v[0].hypot(v[1]).hypot(v[2])
}

fn axis_hint(face: &BRepFace) -> [f64; 3] {
    // Legacy analytic cylinders store a radial normal but expose the two rims.
    if face.surface_type == SurfaceType::Cylinder
        && let Some(a) = face.outer_loop.first()
        && let Some(b) = face.top_loop.as_ref().and_then(|points| points.first())
    {
        let v: [f64; 3] = std::array::from_fn(|i| b[i] - a[i]);
        let len = norm(v);
        if len > 1e-9 {
            return v.map(|x| x / len);
        }
    }
    face.normal_hint
}

// Phase A does not expose OCCT Boolean history. Preserve a tag only for a
// uniquely matched planar/cylindrical source face. Never use a face index from
// either operand as a result index (the boolean may renumber, split or fuse it).
fn propagate_face_tags<'a>(solid: &mut SolidShape, sources: impl Iterator<Item = &'a BRepFace>) {
    const TOL: f64 = 1e-6;
    let tagged: Vec<_> = sources
        .filter(|face| !face.provenance_tags.is_empty())
        .map(|face| (face, face_bbox(face), axis_hint(face)))
        .collect();
    if tagged.is_empty() {
        return;
    }
    for face in &mut solid.faces {
        let bbox = face_bbox(face);
        let mut compatible = tagged.iter().filter(|(src, bounds, axis)| {
            if src.surface_type != face.surface_type
                || !bounds.is_valid()
                || !bbox.is_valid()
                || norm(cross(*axis, face.normal_hint)) > TOL
            {
                return false;
            }
            let delta: [f64; 3] = std::array::from_fn(|i| src.center_hint[i] - face.center_hint[i]);
            match face.surface_type {
                SurfaceType::Plane => {
                    delta
                        .into_iter()
                        .zip(axis)
                        .map(|(a, b)| a * b)
                        .sum::<f64>()
                        .abs()
                        <= TOL
                        && (0..3).all(|i| {
                            bbox.min[i] >= bounds.min[i] - TOL && bbox.max[i] <= bounds.max[i] + TOL
                        })
                }
                SurfaceType::Cylinder => {
                    let (Some(a), Some(b)) = (src.radius_hint, face.radius_hint) else {
                        return false;
                    };
                    if (a - b).abs() > TOL || norm(cross(delta, *axis)) > TOL {
                        return false;
                    }
                    // A cut bore is an axial subset of the tool cylinder. Compare
                    // that span, not the tessellation AABB: samples at different
                    // angles sit outside each other's chordal bounding box even
                    // when both lie on the same exact cylinder.
                    let interval = |f: &BRepFace| {
                        f.vertices
                            .chunks_exact(3)
                            .map(|p| p.iter().zip(axis).map(|(x, d)| x * d).sum::<f64>())
                            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                                (lo.min(v), hi.max(v))
                            })
                    };
                    let (a0, a1) = interval(src);
                    let (b0, b1) = interval(face);
                    a1.is_finite() && b1.is_finite() && b0 >= a0 - TOL && b1 <= a1 + TOL
                }
                _ => false,
            }
        });
        if let Some((src, _, _)) = compatible.next()
            && compatible.next().is_none()
        {
            face.provenance_tags.clone_from(&src.provenance_tags);
            face.ast_span = src.ast_span;
        }
    }
}

fn first_span(shape: &SolidShape) -> Span {
    shape
        .faces
        .first()
        .map(|face| face.ast_span)
        .unwrap_or_default()
}

fn cylinder(
    origin: [f64; 3],
    axis: [f64; 3],
    radius: f64,
    height: f64,
) -> Result<ShapeId, KernelError> {
    // Exact placement: the bridge builds the cylinder on gp_Ax2(origin, axis).
    ShapeId::new(
        unsafe { occt_bridge_make_cylinder_axis(radius * 2.0, height, origin.as_ptr(), axis.as_ptr()) },
        "make cylinder",
    )
}

/// Wrap a freshly constructed native solid. Constructors only ever return
/// validated closed solids; anything else is reported, never substituted.
fn constructed(id: ShapeId, name: &str, span: Span) -> Result<SolidShape, KernelOperationError> {
    let solid = build_shape(Arc::new(id), name, span, OcctImportOptions::default(), vec![])?;
    match &solid.payload {
        KernelPayload::Occt(handle) if handle.is_open_shell() => Err(KernelError::OpenShell.into()),
        KernelPayload::Occt(handle) if handle.metrics.face_count == 0 => {
            Err(failure(&format!("{name} produced an empty native shape")).into())
        }
        _ => Ok(solid),
    }
}

fn encode_legacy_profile_segment(
    segment: &ProfileSegment2D,
) -> Result<OcctProfileSegment2D, KernelOperationError> {
    Ok(match *segment {
        ProfileSegment2D::Line { start, end } => {
            finite_vector(&start, "profile line start")?;
            finite_vector(&end, "profile line end")?;
            OcctProfileSegment2D {
                kind: 0,
                reserved: 0,
                u0: start[0],
                v0: start[1],
                u1: end[0],
                v1: end[1],
                u_mid: 0.0,
                v_mid: 0.0,
            }
        }
        ProfileSegment2D::Arc { start, mid, end } => {
            finite_vector(&start, "profile arc start")?;
            finite_vector(&mid, "profile arc mid")?;
            finite_vector(&end, "profile arc end")?;
            OcctProfileSegment2D {
                kind: 1,
                reserved: 0,
                u0: start[0],
                v0: start[1],
                u1: end[0],
                v1: end[1],
                u_mid: mid[0],
                v_mid: mid[1],
            }
        }
        ProfileSegment2D::Circle {
            center,
            radius,
            ccw,
        } => {
            finite_vector(&center, "profile circle center")?;
            if !radius.is_finite() || radius <= 1e-7 {
                return Err(failure(&format!(
                    "profile circle radius must be finite and > 1e-7 mm (got {radius})"
                ))
                .into());
            }
            OcctProfileSegment2D {
                kind: 2,
                reserved: 0,
                u0: center[0],
                v0: center[1],
                u1: radius,
                v1: if ccw { 1.0 } else { -1.0 },
                u_mid: 0.0,
                v_mid: 0.0,
            }
        }
        _ => return Err(failure("extended profile segment requires an aux buffer").into()),
    })
}

fn finite_vector(values: &[f64], what: &str) -> Result<(), KernelOperationError> {
    if values.iter().all(|value| value.is_finite()) {
        Ok(())
    } else {
        Err(failure(&format!("{what} must contain only finite values")).into())
    }
}

/// Native axis-aligned box spanning `origin .. origin + size` (positive sizes).
pub(crate) fn make_box(
    size: [f64; 3],
    origin: [f64; 3],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    finite_vector(&size, "box size")?;
    finite_vector(&origin, "box origin")?;
    if size.iter().any(|&extent| extent <= 0.0) {
        return Err(failure(&format!("box size must be positive in every axis (got {size:?})")).into());
    }
    let [dx, dy, dz] = size;
    let [x, y, z] = origin;
    let id = ShapeId::from_ffi(unsafe { occt_bridge_make_box(dx, dy, dz, x, y, z) }, "make box")?;
    constructed(id, "box", span)
}

/// Native exact cylinder on `gp_Ax2(origin, axis)`; the axis keeps its
/// direction and the origin its position.
pub(crate) fn make_cylinder(
    diameter: f64,
    height: f64,
    origin: [f64; 3],
    axis: [f64; 3],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    finite_vector(&[diameter, height], "cylinder dimensions")?;
    finite_vector(&origin, "cylinder origin")?;
    finite_vector(&axis, "cylinder axis")?;
    if diameter <= 0.0 || height <= 0.0 {
        return Err(failure(&format!(
            "cylinder requires a positive diameter and height (got d={diameter}, h={height})"
        ))
        .into());
    }
    let id = ShapeId::from_ffi(
        unsafe { occt_bridge_make_cylinder_axis(diameter, height, origin.as_ptr(), axis.as_ptr()) },
        "make cylinder",
    )?;
    constructed(id, "cylinder", span)
}

pub(crate) fn make_cone_axis(
    d1: f64,
    d2: f64,
    height: f64,
    origin: [f64; 3],
    axis: [f64; 3],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let id = ShapeId::from_ffi(
        unsafe { occt_bridge_make_cone_axis(d1, d2, height, origin.as_ptr(), axis.as_ptr()) },
        "make cone",
    )?;
    constructed(id, "cone", span)
}

/// Native prism of a sketch polygon. Non-symmetric extrusions run from the
/// sketch plane along the signed `height`; symmetric ones span `±height/2`.
pub(crate) fn extrude(
    plane: SketchPlane,
    polygon: &[[f64; 2]],
    height: f64,
    symmetric: bool,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let (data, count) = polygon_data(polygon)?;
    crate::validate_occt_bridge_extrude_polygon_params(plane, &polygon[..count as usize], height)
        .map_err(KernelError::OperationFailed)?;
    let id = ShapeId::from_ffi(
        unsafe {
            occt_bridge_extrude_polygon(
                sketch_plane_to_occt_code(plane),
                data.as_ptr(),
                count,
                height,
                i32::from(symmetric),
            )
        },
        "extrude polygon",
    )?;
    constructed(id, "extrude", span)
}

/// Native exact multi-loop prism with curved contours and nested inner cavities.
pub(crate) fn extrude_profile(
    plane: SketchPlane,
    offset_mm: f64,
    loops: &[ProfileLoop2D],
    height: f64,
    symmetric: bool,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    if !offset_mm.is_finite() || !height.is_finite() || height.abs() <= 1e-9 {
        return Err(failure(&format!(
            "extrude_profile requires finite offset ({offset_mm}) and non-zero height ({height})"
        ))
        .into());
    }
    if !loops.iter().any(|lp| lp.is_outer) {
        return Err(failure("extrude_profile requires at least one outer loop").into());
    }
    let mut encoder = OcctProfileAuxEncoder::default();
    let mut loop_counts = Vec::with_capacity(loops.len());
    let mut loop_outers = Vec::with_capacity(loops.len());
    encode_profile_loop_list(loops, &mut encoder, &mut loop_counts, &mut loop_outers)?;
    let total_segments = profile_buffer_count(encoder.segments.len())?;
    let loop_count = profile_buffer_count(loops.len())?;
    let aux = encoder.aux()?;

    let id = ShapeId::from_ffi(
        unsafe {
            occt_bridge_extrude_profile_ex(
                sketch_plane_to_occt_code(plane),
                encoder.segments.as_ptr(),
                total_segments,
                loop_counts.as_ptr(),
                loop_outers.as_ptr(),
                loop_count,
                offset_mm,
                height,
                i32::from(symmetric),
                aux.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
            )
        },
        "extrude profile",
    )?;
    constructed(id, "extrude_profile", span)
}

/// Native revolution of a sketch polygon about `axis` through the world origin.
pub(crate) fn revolve(
    plane: SketchPlane,
    polygon: &[[f64; 2]],
    axis: [f64; 3],
    angle_deg: f64,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    finite_vector(&axis, "revolve axis")?;
    if !angle_deg.is_finite() || angle_deg == 0.0 || angle_deg.abs() > 360.0 {
        return Err(failure(&format!(
            "revolve angle must be finite, nonzero and at most 360 degrees (got {angle_deg})"
        ))
        .into());
    }
    let (data, count) = polygon_data(polygon)?;
    let id = ShapeId::from_ffi(
        unsafe {
            occt_bridge_revolve_polygon(
                sketch_plane_to_occt_code(plane),
                data.as_ptr(),
                count,
                [0.0; 3].as_ptr(),
                axis.as_ptr(),
                angle_deg,
            )
        },
        "revolve polygon",
    )?;
    constructed(id, "revolve", span)
}

/// Native mitred sweep of a closed profile along an open polyline. The
/// profile frame at `path[0]` matches the analytic preview's frame.
pub(crate) fn sweep(
    profile: &[[f64; 2]],
    path: &[[f64; 3]],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let (data, count) = polygon_data(profile)?;
    if count < 3 {
        return Err(failure("sweep profile requires at least 3 vertices").into());
    }
    if path.len() < 2 {
        return Err(failure("sweep path requires at least 2 3D points").into());
    }
    let path_count = i32::try_from(path.len()).map_err(|_| failure("sweep path is too large"))?;
    let id = ShapeId::from_ffi(
        unsafe {
            occt_bridge_sweep_polygon(data.as_ptr(), count, path.as_flattened().as_ptr(), path_count)
        },
        "sweep polygon",
    )?;
    let mut solid = constructed(id, "sweep", span)?;
    solid.edges.push(BRepEdge {
        edge_id: "sweep_spine".to_string(),
        curve_type: CurveType::Polyline,
        polyline: path.as_flattened().to_vec(),
        provenance_tags: Vec::new(),
        component_id: None,
        ast_span: span,
    });
    Ok(solid)
}

/// Native curve sweep of a closed 2D polygon along a 3D spine.
pub(crate) fn sweep_curve_polygon(
    profile: &[[f64; 2]],
    spine: &SweepSpine3D,
    keep_normal: bool,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let (data, count) = polygon_data(profile)?;
    if count < 3 {
        return Err(failure("sweep profile requires at least 3 vertices").into());
    }
    let encoded = encode_sweep_spine(spine)?;
    let start_ptr = encoded
        .start_tangent
        .as_ref()
        .map_or(std::ptr::null(), |v| v.as_ptr());
    let end_ptr = encoded
        .end_tangent
        .as_ref()
        .map_or(std::ptr::null(), |v| v.as_ptr());
    let id = ShapeId::from_ffi(
        unsafe {
            occt_bridge_sweep_curve_polygon(
                data.as_ptr(),
                count,
                encoded.curve_kind,
                encoded.points.as_flattened().as_ptr(),
                encoded.path_count,
                encoded.closed,
                encoded.has_start_tangent,
                start_ptr,
                encoded.has_end_tangent,
                end_ptr,
                i32::from(keep_normal),
            )
        },
        "sweep curve polygon",
    )?;
    let mut solid = constructed(id, "sweep", span)?;
    let (curve_type, polyline) = match spine {
        SweepSpine3D::Polyline { points, closed } => {
            let mut poly = points.as_flattened().to_vec();
            if *closed && points.first() != points.last()
                && let Some(first) = points.first()
            {
                poly.extend_from_slice(first);
            }
            (CurveType::Polyline, poly)
        }
        SweepSpine3D::BSplineInterpolate {
            points,
            closed,
            start_tangent,
            end_tangent,
            samples_per_span,
        } => {
            let poly = cad_math::BSpline3D::interpolate(points, *closed, *start_tangent, *end_tangent)
                .map(|curve| {
                    curve
                        .sample(*samples_per_span)
                        .into_iter()
                        .flatten()
                        .collect()
                })
                .unwrap_or_else(|_| points.as_flattened().to_vec());
            (CurveType::Bspline, poly)
        }
        SweepSpine3D::Helix { .. } => (
            CurveType::Polyline,
            spine
                .helix_geometry()
                .map_err(KernelError::OperationFailed)?
                .sample_points()
                .into_flattened(),
        ),
    };
    solid.edges.push(BRepEdge {
        edge_id: "sweep_spine".to_string(),
        curve_type,
        polyline,
        provenance_tags: Vec::new(),
        component_id: None,
        ast_span: span,
    });
    Ok(solid)
}

/// Native ruled loft through sketch polygons in the given order.
pub(crate) fn loft(
    sections: &[(Vec<[f64; 2]>, SketchPlane, f64)],
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    if sections.len() < 2 {
        return Err(failure("loft requires at least 2 sketch sections").into());
    }
    let section_count =
        i32::try_from(sections.len()).map_err(|_| failure("too many loft sections"))?;
    let mut counts = Vec::with_capacity(sections.len());
    let mut planes = Vec::with_capacity(sections.len());
    let mut offsets = Vec::with_capacity(sections.len());
    let mut xy = Vec::new();
    for (index, (polygon, plane, offset)) in sections.iter().enumerate() {
        let (data, count) = polygon_data(polygon)?;
        if count < 3 {
            return Err(failure(&format!("loft section {index} has fewer than 3 vertices")).into());
        }
        counts.push(count);
        planes.push(sketch_plane_to_occt_code(*plane));
        offsets.push(*offset);
        xy.extend(data);
    }
    let id = ShapeId::from_ffi(
        unsafe {
            occt_bridge_loft_polygons(
                section_count,
                counts.as_ptr(),
                planes.as_ptr(),
                offsets.as_ptr(),
                xy.as_ptr(),
                1,
            )
        },
        "loft polygons",
    )?;
    constructed(id, "loft", span)
}

fn polygon_data(polygon: &[[f64; 2]]) -> Result<(Vec<f64>, i32), KernelError> {
    let polygon = if polygon.len() > 1 && polygon.first() == polygon.last() {
        &polygon[..polygon.len() - 1]
    } else {
        polygon
    };
    let count = i32::try_from(polygon.len()).map_err(|_| failure("polygon is too large"))?;
    Ok((polygon.iter().flatten().copied().collect(), count))
}

fn lift_analytic_to_occt(csg: &CsgNode) -> Result<Option<Arc<ShapeId>>, KernelOperationError> {
    let id = match csg {
        CsgNode::Empty => return Ok(None),
        CsgNode::Box { min, max } => ShapeId::from_ffi(
            unsafe {
                occt_bridge_make_box(
                    max[0] - min[0],
                    max[1] - min[1],
                    max[2] - min[2],
                    min[0],
                    min[1],
                    min[2],
                )
            },
            "make box",
        )?,
        CsgNode::Cylinder {
            origin,
            axis,
            radius,
            height,
        } => cylinder(*origin, *axis, *radius, *height)?,
        CsgNode::Counterbore {
            origin: [x, y, z],
            r_through,
            r_cbore,
            depth_through,
            depth_cbore,
        } => {
            let depth_at_shelf = depth_through.min(*depth_cbore);
            let upper = cylinder(
                [*x, *y, z - depth_at_shelf],
                [0.0, 0.0, 1.0],
                *r_cbore,
                1.0 + depth_at_shelf,
            )?;
            if *depth_through <= depth_at_shelf {
                upper
            } else {
                let lower = cylinder(
                    [*x, *y, z - depth_through],
                    [0.0, 0.0, 1.0],
                    *r_through,
                    depth_through - depth_at_shelf,
                )?;
                return apply(occt_bridge_boolean_union, &upper, &lower).map(Some);
            }
        }
        CsgNode::Prism {
            plane,
            polygon_2d,
            offset_min,
            offset_max,
        } => {
            let (data, count) = polygon_data(polygon_2d)?;
            let id = ShapeId::from_ffi(
                unsafe {
                    occt_bridge_extrude_polygon(
                        sketch_plane_to_occt_code(*plane),
                        data.as_ptr(),
                        count,
                        offset_max - offset_min,
                        0,
                    )
                },
                "extrude polygon",
            )?;
            if *offset_min == 0.0 {
                id
            } else {
                let [x, y, z] = plane.to_3d(0.0, 0.0, *offset_min);
                id.transformed(Mat4::translate(x, y, z))?
            }
        }
        CsgNode::Revolve {
            plane,
            polygon_2d,
            axis,
            angle_deg,
        } => {
            let (data, count) = polygon_data(polygon_2d)?;
            ShapeId::from_ffi(
                unsafe {
                    occt_bridge_revolve_polygon(
                        sketch_plane_to_occt_code(*plane),
                        data.as_ptr(),
                        count,
                        [0.0; 3].as_ptr(),
                        axis.as_ptr(),
                        *angle_deg,
                    )
                },
                "revolve polygon",
            )?
        }
        CsgNode::Transform { child, fwd, .. } => {
            let Some(child) = lift_analytic_to_occt(child)? else {
                return Ok(None);
            };
            child.transformed(*fwd)?
        }
        CsgNode::Reflect { child, plane } => {
            let Some(child) = lift_analytic_to_occt(child)? else {
                return Ok(None);
            };
            child.transformed(Mat4::reflect(*plane))?
        }
        CsgNode::Union(items) => {
            let mut acc: Option<Arc<ShapeId>> = None;
            for item in items {
                if let Some(b) = lift_analytic_to_occt(item)? {
                    acc = Some(match acc {
                        Some(a) => apply(occt_bridge_boolean_union, &a, &b)?,
                        None => b,
                    });
                }
            }
            return Ok(acc);
        }
        CsgNode::Subtract { base, tools } => {
            let Some(mut id) = lift_analytic_to_occt(base)? else {
                return Ok(None);
            };
            for tool in tools {
                if let Some(tool) = lift_analytic_to_occt(tool)? {
                    id = apply(occt_bridge_boolean_cut, &id, &tool)?;
                }
            }
            return Ok(Some(id));
        }
        // OCCT chamfer_all cuts a different set of edges than our legacy
        // horizontal-rim chamfer. Never substitute different geometry on lift.
        CsgNode::Mesh { .. } | CsgNode::Occt { .. } | CsgNode::ChamferedBox { .. } => {
            return Err(KernelError::UnsupportedMixedBoolean.into());
        }
    };
    Ok(Some(Arc::new(id)))
}

/// Rebuild an exact analytic construction as a native OCCT solid, keeping its
/// name, PMI, mates and any uniquely matched face provenance tags. Native
/// shapes are returned unchanged; mesh payloads are rejected.
pub(crate) fn to_native(shape: &SolidShape) -> Result<SolidShape, KernelError> {
    match &shape.payload {
        KernelPayload::Occt(_) => Ok(shape.clone()),
        KernelPayload::TriMesh => Err(KernelError::UnsupportedMixedBoolean),
        KernelPayload::Analytic => {
            let Some(id) = lift_analytic_to_occt(&shape.csg)? else {
                return Ok(shape.clone());
            };
            let mut result = build_shape(
                id,
                &shape.part_name,
                first_span(shape),
                OcctImportOptions::default(),
                vec![],
            )?;
            if let KernelPayload::Occt(handle) = &result.payload
                && handle.is_open_shell()
            {
                return Err(KernelError::OpenShell);
            }
            result.exact_brep = shape.exact_brep;
            propagate_face_tags(&mut result, shape.faces.iter());
            result.pmi.clone_from(&shape.pmi);
            result.mates.clone_from(&shape.mates);
            Ok(result)
        }
    }
}

/// Constant-size OCCT edge dress-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DressUpKind {
    Fillet,
    Chamfer,
}

impl DressUpKind {
    fn name(self) -> &'static str {
        match self {
            Self::Fillet => "fillet",
            Self::Chamfer => "chamfer",
        }
    }
}

fn collect_dressup_edge_indices(
    shape: &SolidShape,
    name: &str,
    edges: &[usize],
) -> Result<(Vec<i32>, i32), KernelOperationError> {
    if !matches!(shape.payload, KernelPayload::Occt(_)) {
        return Err(failure(&format!(
            "{name} by edge index requires a native solid whose topology defines the indices"
        ))
        .into());
    }
    let indices = edges
        .iter()
        .map(|&edge| i32::try_from(edge))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| failure(&format!("{name} edge index out of range")))?;
    let count =
        i32::try_from(indices.len()).map_err(|_| failure(&format!("too many {name} edges")))?;
    if count == 0 {
        return Err(failure(&format!("{name} requires at least one edge")).into());
    }
    Ok((indices, count))
}

fn finalize_dressup(
    id: Arc<ShapeId>,
    shape: &SolidShape,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    let mut result = build_boolean(id, &shape.part_name, span, native_options([shape]))?;
    propagate_face_tags(&mut result, shape.faces.iter());
    result.pmi.clone_from(&shape.pmi);
    Ok(result)
}

/// Dress up all sharp edges (`edges == None`) or exactly the listed zero-based
/// native edge indices (as reported by `topology::extract` for this shape).
/// Fails instead of returning the unmodified input.
pub(crate) fn dress_up(
    shape: &SolidShape,
    kind: DressUpKind,
    size_mm: f64,
    edges: Option<&[usize]>,
    span: Span,
) -> Result<SolidShape, KernelError> {
    let name = kind.name();
    if !size_mm.is_finite() || size_mm <= 0.0 {
        return Err(failure(&format!(
            "{name} requires a finite positive size in mm (got {size_mm})"
        )));
    }
    let edge_buf = match edges {
        None => None,
        Some(slice) => Some(collect_dressup_edge_indices(shape, name, slice)?),
    };
    let operand = native_operand(shape)?
        .ok_or_else(|| failure(&format!("{name} requires a nonempty solid")))?;
    let raw = match &edge_buf {
        None => unsafe {
            match kind {
                DressUpKind::Fillet => occt_bridge_fillet_all(operand.raw(), size_mm),
                DressUpKind::Chamfer => occt_bridge_chamfer_all(operand.raw(), size_mm),
            }
        },
        Some((indices, count)) => unsafe {
            match kind {
                DressUpKind::Fillet => {
                    occt_bridge_fillet_edges(operand.raw(), size_mm, indices.as_ptr(), *count)
                }
                DressUpKind::Chamfer => {
                    occt_bridge_chamfer_edges(operand.raw(), size_mm, indices.as_ptr(), *count)
                }
            }
        },
    };
    let id = Arc::new(ShapeId::new(
        raw,
        &format!("{name} of {size_mm} mm could not produce a valid closed solid"),
    )?);
    finalize_dressup(id, shape, span).map_err(Into::into)
}

/// Apply an asymmetric chamfer (`mode = 0`: two distances `d1 x d2`, `mode = 1`:
/// distance + angle `d1 x angle_deg`) to all sharp edges (`edges == None`) or
/// the listed zero-based native edge indices.
pub(crate) fn chamfer_edges_asymmetric_on_face(
    shape: &SolidShape,
    d1: f64,
    d2_or_angle_deg: f64,
    is_distance_angle: bool,
    edges: Option<&[usize]>,
    ref_face_normal: Option<[f64; 3]>,
    span: Span,
) -> Result<SolidShape, KernelOperationError> {
    if !d1.is_finite() || d1 <= 0.0 {
        return Err(failure(&format!(
            "asymmetric chamfer requires a finite positive distance d1 in mm (got {d1})"
        ))
        .into());
    }
    let mode = if is_distance_angle {
        if !d2_or_angle_deg.is_finite() || d2_or_angle_deg <= 0.0 || d2_or_angle_deg >= 90.0 {
            return Err(failure(&format!(
                "chamfer angle must be finite and strictly between 0 and 90 degrees (got {d2_or_angle_deg})"
            ))
            .into());
        }
        1
    } else {
        if !d2_or_angle_deg.is_finite() || d2_or_angle_deg <= 0.0 {
            return Err(failure(&format!(
                "asymmetric chamfer requires a finite positive distance d2 in mm (got {d2_or_angle_deg})"
            ))
            .into());
        }
        0
    };
    let edge_buf = match edges {
        None => None,
        Some(slice) => Some(collect_dressup_edge_indices(shape, "chamfer", slice)?),
    };
    let operand = native_operand(shape)?
        .ok_or_else(|| failure("chamfer requires a nonempty solid"))?;
    let (ptr, count) = match &edge_buf {
        None => (std::ptr::null(), 0),
        Some((indices, count)) => (indices.as_ptr(), *count),
    };
    let raw = unsafe {
        occt_bridge_chamfer_edges_asymmetric_on_face(
            operand.raw(),
            d1,
            d2_or_angle_deg,
            mode,
            ptr,
            count,
            ref_face_normal
                .as_ref()
                .map_or(std::ptr::null(), |normal| normal.as_ptr()),
        )
    };
    let id = Arc::new(ShapeId::from_ffi(
        raw,
        "asymmetric chamfer could not produce a valid closed solid",
    )?);
    finalize_dressup(id, shape, span)
}

/// Hollow a solid inward with one opening face selected by its outward normal.
#[allow(dead_code)]
pub(crate) fn shell_open_normals(
    shape: &SolidShape,
    thickness_mm: f64,
    open_normals: &[[f64; 3]],
    span: Span,
) -> Result<SolidShape, KernelError> {
    shell_open_normals_directed(shape, thickness_mm, open_normals, true, span)
}

/// Shell a solid inward (`inward == true`) or outward (`inward == false`) with
/// one opening face selected by its outward normal.
pub(crate) fn shell_open_normals_directed(
    shape: &SolidShape,
    thickness_mm: f64,
    open_normals: &[[f64; 3]],
    inward: bool,
    span: Span,
) -> Result<SolidShape, KernelError> {
    let normal = match open_normals {
        [] => [0.0, 0.0, 1.0],
        [normal] => *normal,
        _ => {
            return Err(failure(
                "shell supports exactly one opening face in the native kernel",
            ));
        }
    };
    let operand =
        native_operand(shape)?.ok_or_else(|| failure("shell requires a nonempty solid"))?;
    let [nx, ny, nz] = crate::validate_occt_bridge_shell_params(operand.raw(), thickness_mm, normal)
        .map_err(KernelError::OperationFailed)?;
    let outward = if inward { 0 } else { 1 };
    let raw = unsafe { occt_bridge_shell_directed(operand.raw(), thickness_mm, nx, ny, nz, outward) };
    let id = Arc::new(ShapeId::new(
        raw,
        &format!(
            "shell of {thickness_mm} mm could not produce a valid closed solid (opening normal must match a face)"
        ),
    )?);
    finalize_dressup(id, shape, span).map_err(Into::into)
}

/// Export the exact native B-Rep (lifting exact analytic constructions first).
pub(crate) fn export_native_step(shape: &SolidShape) -> Result<String, KernelError> {
    let native = to_native(shape)?;
    match &native.payload {
        KernelPayload::Occt(handle) => Ok(handle.export_step(&shape.part_name)?),
        _ => Err(failure("cannot export an empty solid as STEP")),
    }
}

pub(crate) struct NativeGroupMember {
    id: Arc<ShapeId>,
    source_watertight: bool,
}

/// Owns a temporary, unfused compound for exact projection.
pub(crate) fn make_compound(members: &[NativeGroupMember]) -> Result<OcctShapeGuard, KernelError> {
    verify_abi_handshake()?;
    let count = i32::try_from(members.len()).map_err(|_| failure("too many compound members"))?;
    let handles: Vec<_> = members.iter().map(|member| member.id.raw()).collect();
    let raw = unsafe { occt_bridge_make_compound(handles.as_ptr(), count) };
    Ok(OcctShapeGuard {
        id: Arc::new(ShapeId::new(raw, "make_compound")?),
        metrics: OcctBridgeMetrics::default(),
        options: OcctImportOptions::default(),
        components: Vec::new(),
        brep_only: true,
    })
}

/// Collect native assembly members, lifting exact analytic members to OCCT.
pub(crate) fn native_group_ids(
    csg: &CsgNode,
) -> Result<Option<Vec<NativeGroupMember>>, KernelError> {
    if !is_native_group(csg) {
        return Ok(None);
    }
    fn collect(csg: &CsgNode, out: &mut Vec<NativeGroupMember>) -> Result<bool, KernelError> {
        if crate::is_liftable_exact_csg(csg) {
            let Some(id) = lift_analytic_to_occt(csg)? else {
                return Ok(false);
            };
            out.push(NativeGroupMember {
                id,
                source_watertight: true,
            });
            return Ok(true);
        }
        match csg {
            CsgNode::Occt { native: Some(guard), .. } => out.push(NativeGroupMember {
                id: guard.id.clone(),
                source_watertight: guard.is_watertight(),
            }),
            CsgNode::Union(items) => {
                for item in items {
                    if !collect(item, out)? {
                        return Ok(false);
                    }
                }
            }
            CsgNode::Transform { child, fwd, .. } => return place(child, *fwd, out),
            CsgNode::Reflect { child, plane } => return place(child, Mat4::reflect(*plane), out),
            _ => return Ok(false),
        }
        Ok(true)
    }
    fn place(
        child: &CsgNode,
        matrix: Mat4,
        out: &mut Vec<NativeGroupMember>,
    ) -> Result<bool, KernelError> {
        let start = out.len();
        if !collect(child, out)? {
            return Ok(false);
        }
        for member in &mut out[start..] {
            member.id = Arc::new(member.id.transformed(matrix)?);
        }
        Ok(true)
    }
    let mut members = Vec::new();
    Ok(collect(csg, &mut members)?.then_some(members))
}

/// A native group contains at least one native B-Rep and only exact members.
pub(crate) fn is_native_group(csg: &CsgNode) -> bool {
    // None indicates an unsupported member. The bool records native presence.
    fn has_native_member(csg: &CsgNode) -> Option<bool> {
        match csg {
            CsgNode::Occt { native: Some(guard), .. } if guard.metrics.face_count > 0 => Some(true),
            CsgNode::Empty => None,
            CsgNode::Union(items) if items.is_empty() => None,
            CsgNode::Union(items) => items.iter().try_fold(false, |has_native, item| {
                Some(has_native_member(item)? || has_native)
            }),
            CsgNode::Transform { child, .. } | CsgNode::Reflect { child, .. } => {
                has_native_member(child)
            }
            _ if crate::is_liftable_exact_csg(csg) => Some(false),
            _ => None,
        }
    }
    has_native_member(csg) == Some(true)
}

/// Exact checks of every grouped native solid, aggregated like an assembly:
/// each member must be watertight; volumes, areas and counts are summed.
pub(crate) fn native_group_report(shape: &SolidShape) -> Result<CheckReport, KernelError> {
    let members = native_group_ids(&shape.csg)?
        .ok_or_else(|| failure("assembly contains a non-native member"))?;
    let mut report = CheckReport {
        watertight: true,
        volume_mm3: 0.0,
        surface_area_mm2: shape.faces.iter().map(|face| face.area_mm2).sum(),
        bbox_mm: BBox3::empty(),
        face_count: 0,
        edge_count: 0,
        open_edge_count: 0,
        issues: Vec::new(),
    };
    for (index, member) in members.iter().enumerate() {
        let id = &member.id;
        let metrics = id.metrics()?;
        if !member.source_watertight || metrics.watertight != 1 {
            report.watertight = false;
            report.issues.extend(
                id.invalid_brep_issues()
                    .into_iter()
                    .map(|issue| format!("member {index}: {issue}")),
            );
        }
        report.volume_mm3 += metrics.volume_mm3;
        report.bbox_mm = report.bbox_mm.union(BBox3 {
            min: metrics.bbox.min,
            max: metrics.bbox.max,
        });
        report.face_count += metrics.face_count as usize;
        report.edge_count += metrics.edge_count as usize;
    }
    Ok(report)
}

pub(crate) fn export_solid_step_xcaf(
    path: &Path,
    shape: &SolidShape,
    assembly_name: &str,
    pmi_items: &[crate::xcaf::XcafPmiItem],
) -> Result<(), KernelOperationError> {
    use crate::xcaf::{XcafNativePart, export_native_parts_step_xcaf};

    verify_abi_handshake()?;
    let mut members = Vec::new();
    if let KernelPayload::Occt(handle) = &shape.payload
        && !handle.components.is_empty()
    {
        for component in &handle.components {
            let name = if component.name.is_empty() {
                &component.id
            } else {
                &component.name
            };
            // XCAF placements must preserve orientation. Bake reflected placements
            // into the shape, as the existing native component reader does.
            let (id, matrix) = if component.matrix.linear_determinant() < 0.0 {
                (Arc::new(component.placed_shape()?), None)
            } else {
                let matrix = std::array::from_fn(|i| component.matrix.m[i % 4][i / 4]);
                (component.shape.clone(), Some(matrix))
            };
            members.push((name.clone(), component.id.as_str(), id, matrix));
        }
    } else if matches!(shape.payload, KernelPayload::Analytic)
        && let Some(group) = native_group_ids(&shape.csg)?
    {
        for (index, member) in group.into_iter().enumerate() {
            let (name, part_name) = match shape.components.get(index) {
                Some(meta) => (meta.component_id.clone(), meta.part_name.as_str()),
                None => (
                    format!("{}_{index}", shape.part_name),
                    shape.part_name.as_str(),
                ),
            };
            members.push((name, part_name, member.id, None));
        }
    } else {
        let id = native_operand(shape)?
            .ok_or_else(|| failure("cannot export an empty solid as STEP XCAF"))?;
        let name = if shape.part_name.is_empty() {
            "part"
        } else {
            &shape.part_name
        };
        members.push((name.to_owned(), name, id, None));
    }

    // `members` keeps each handle alive during the synchronous native export.
    let parts: Vec<_> = members
        .iter()
        .map(|(name, part_name, id, matrix)| XcafNativePart {
            name,
            shape_handle: id.raw(),
            color_rgba: cad_stdlib::component_step_color_rgba(name, part_name),
            transform_col_major: *matrix,
        })
        .collect();
    export_native_parts_step_xcaf(path, assembly_name, &parts, pmi_items)
}

/// Export a group of native solids as one AP242 assembly through OCCT XCAF.
/// Component products are named after `shape.components` when they match, and
/// assigned deterministic per-component surface colors from `cad_stdlib`.
pub(crate) fn export_native_group_step(shape: &SolidShape) -> Result<String, KernelOperationError> {
    if !shape.exact_brep {
        return Err(failure("native assembly STEP export requires exact B-Rep geometry").into());
    }
    let members = native_group_ids(&shape.csg)?.ok_or_else(|| {
        failure("native assembly STEP export requires every member to be an exact native solid")
    })?;
    for (index, member) in members.iter().enumerate() {
        let id = &member.id;
        if !member.source_watertight || id.metrics()?.watertight != 1 {
            return Err(failure(&format!(
                "assembly member {index} failed the watertight check: {}",
                id.invalid_brep_issues().join("; ")
            ))
            .into());
        }
    }
    let mut colors_rgba = Vec::with_capacity(members.len() * 4);
    let names = members
        .iter()
        .enumerate()
        .map(|(index, _)| {
            let (name, part_name) = match shape.components.get(index) {
                Some(meta) if shape.components.len() == members.len() => {
                    (meta.component_id.clone(), meta.part_name.as_str())
                }
                _ => (format!("{}_{index}", shape.part_name), shape.part_name.as_str()),
            };
            colors_rgba.extend_from_slice(&cad_stdlib::component_step_color_rgba(&name, part_name));
            CString::new(name).map_err(|_| failure("STEP component name contains NUL"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let name_ptrs: Vec<*const c_char> = names.iter().map(|name| name.as_ptr()).collect();
    let handles: Vec<u64> = members.iter().map(|member| member.id.raw()).collect();
    let count = i32::try_from(members.len()).map_err(|_| failure("too many assembly members"))?;
    let assembly = CString::new(if shape.part_name.is_empty() {
        "assembly"
    } else {
        shape.part_name.as_str()
    })
    .map_err(|_| failure("STEP assembly name contains NUL"))?;
    let dir = PrivateDir::new()?;
    let path = dir.0.join("assembly.step");
    let path_c = path_string(&path)?;
    // Every buffer holds `count` live entries (and `4 * count` RGBA values) and
    // outlives the call; `members` keeps the native handles alive.
    ffi_status(
        unsafe {
            occt_bridge_export_step_assembly_colored(
                count,
                handles.as_ptr(),
                name_ptrs.as_ptr(),
                colors_rgba.as_ptr(),
                assembly.as_ptr(),
                path_c.as_ptr(),
            )
        },
        "export STEP assembly",
    )?;
    let text = fs::read_to_string(path).map_err(io_failure)?;
    Ok(compact_step_entities(&text))
}

#[repr(C)]
struct RawHlrPolyline {
    point_offset: u32,
    point_count: u32,
    hidden: i32,
}

#[repr(C)]
struct RawHlrAnalyticCurve {
    kind: i32,
    hidden: i32,
    is_silhouette: i32,
    polyline_index: u32,
    p0: [f64; 2],
    p1: [f64; 2],
    radius: f64,
    start_rad: f64,
    end_rad: f64,
}

#[derive(Default)]
#[repr(C)]
struct RawHlrResult {
    points: *const [f64; 2],
    polylines: *const RawHlrPolyline,
    point_count: u32,
    polyline_count: u32,
    storage: *mut std::ffi::c_void,
}

#[repr(C)]
struct RawSectionLoop {
    point_offset: u32,
    point_count: u32,
    body_index: i32,
    is_hole: i32,
}

#[derive(Default)]
#[repr(C)]
struct RawSectionHlrResult {
    hlr_points: *const [f64; 2],
    hlr_polylines: *const RawHlrPolyline,
    hlr_point_count: u32,
    hlr_polyline_count: u32,
    hatch_points: *const [f64; 2],
    hatch_loops: *const RawSectionLoop,
    hatch_point_count: u32,
    hatch_loop_count: u32,
    storage: *mut std::ffi::c_void,
}

unsafe extern "C" {
    fn occt_bridge_compute_hlr(
        handle: u64,
        toward_eye: *const f64,
        view_x: *const f64,
        deflection_mm: f64,
        out: *mut RawHlrResult,
    ) -> i32;
    fn occt_bridge_free_hlr(result: *mut RawHlrResult);
    fn occt_bridge_hlr_analytic_curves(
        result: *const RawHlrResult,
        out_curves: *mut *const RawHlrAnalyticCurve,
    ) -> u32;
    fn occt_bridge_compute_section_hlr(
        handle: u64,
        plane_origin_mm: *const f64,
        plane_normal: *const f64,
        view_x: *const f64,
        deflection_mm: f64,
        section_only: i32,
        out: *mut RawSectionHlrResult,
    ) -> i32;
    fn occt_bridge_free_section_hlr(result: *mut RawSectionHlrResult);
    fn occt_bridge_section_hlr_analytic_curves(
        result: *const RawSectionHlrResult,
        out_curves: *mut *const RawHlrAnalyticCurve,
    ) -> u32;
}

impl Drop for RawHlrResult {
    fn drop(&mut self) {
        unsafe { occt_bridge_free_hlr(self) };
    }
}

impl Drop for RawSectionHlrResult {
    fn drop(&mut self) {
        unsafe { occt_bridge_free_section_hlr(self) };
    }
}

pub(crate) fn compute_hlr(
    handle: &OcctShapeGuard,
    toward_eye: [f64; 3],
    view_x: [f64; 3],
    deflection_mm: f64,
) -> Result<crate::hlr::HlrProjection, KernelError> {
    verify_abi_handshake()?;
    let mut raw = RawHlrResult::default();
    let code = unsafe {
        occt_bridge_compute_hlr(
            handle.id.raw(),
            toward_eye.as_ptr(),
            view_x.as_ptr(),
            deflection_mm,
            &mut raw,
        )
    };
    if code == -4 {
        return Err(KernelError::BackendUnavailable);
    }
    status(code, "exact hidden-line projection")?;
    // The bridge owns all buffers for the lifetime of `raw`.
    let mut raw_curves: *const RawHlrAnalyticCurve = std::ptr::null();
    let raw_curve_count = unsafe { occt_bridge_hlr_analytic_curves(&raw, &mut raw_curves) };
    unsafe {
        decode_hlr(
            raw.points,
            raw.point_count,
            raw.polylines,
            raw.polyline_count,
            raw_curves,
            raw_curve_count,
        )
    }
}

pub(crate) fn compute_section_hlr(
    handle: &OcctShapeGuard,
    plane_origin_mm: [f64; 3],
    plane_normal: [f64; 3],
    view_x: [f64; 3],
    deflection_mm: f64,
    section_only: bool,
) -> Result<crate::hlr::SectionHlrProjection, KernelError> {
    verify_abi_handshake()?;
    let mut raw = RawSectionHlrResult::default();
    let code = unsafe {
        occt_bridge_compute_section_hlr(
            handle.raw_handle(),
            plane_origin_mm.as_ptr(),
            plane_normal.as_ptr(),
            view_x.as_ptr(),
            deflection_mm,
            i32::from(section_only),
            &mut raw,
        )
    };
    if code == -4 {
        return Err(KernelError::BackendUnavailable);
    }
    status(code, "exact section projection")?;
    // All arrays remain owned by `raw` until its Drop.
    let mut raw_curves: *const RawHlrAnalyticCurve = std::ptr::null();
    let raw_curve_count = unsafe { occt_bridge_section_hlr_analytic_curves(&raw, &mut raw_curves) };
    let hlr = unsafe {
        decode_hlr(
            raw.hlr_points,
            raw.hlr_point_count,
            raw.hlr_polylines,
            raw.hlr_polyline_count,
            raw_curves,
            raw_curve_count,
        )?
    };
    let invalid = || failure("invalid section hatch output");
    let hatch_points = unsafe { projection_buffer(raw.hatch_points, raw.hatch_point_count) }
        .ok_or_else(invalid)?;
    let hatch_loops =
        unsafe { projection_buffer(raw.hatch_loops, raw.hatch_loop_count) }.ok_or_else(invalid)?;
    let hatch_loops = hatch_loops
        .iter()
        .map(|contour| {
            Ok(crate::hlr::SectionHatchLoop {
                points: projection_curve(
                    hatch_points,
                    contour.point_offset,
                    contour.point_count,
                    3,
                )
                .ok_or_else(invalid)?,
                body_index: usize::try_from(contour.body_index).map_err(|_| invalid())?,
                is_hole: match contour.is_hole {
                    0 => false,
                    1 => true,
                    _ => return Err(invalid()),
                },
            })
        })
        .collect::<Result<Vec<_>, KernelError>>()?;
    Ok(crate::hlr::SectionHlrProjection {
        visible: hlr.visible,
        hidden: hlr.hidden,
        curves: hlr.curves,
        hatch_loops,
    })
}

// Nonempty arrays must point to live, initialized bridge buffers for the returned lifetime.
unsafe fn projection_buffer<'a, T>(ptr: *const T, count: u32) -> Option<&'a [T]> {
    let count = count as usize;
    if count == 0 {
        return Some(&[]);
    }
    if ptr.is_null() || count > isize::MAX as usize / size_of::<T>() {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(ptr, count) })
}

fn projection_curve(
    points: &[[f64; 2]],
    offset: u32,
    count: u32,
    min_points: usize,
) -> Option<Vec<[f64; 2]>> {
    let start = offset as usize;
    let end = start.checked_add(count as usize)?;
    let curve = points.get(start..end)?;
    (curve.len() >= min_points && curve.iter().flatten().all(|p| p.is_finite()))
        .then(|| curve.to_vec())
}

// The caller keeps the bridge buffers alive for the duration of the call.
unsafe fn decode_hlr(
    points: *const [f64; 2],
    point_count: u32,
    polylines: *const RawHlrPolyline,
    polyline_count: u32,
    analytic_curves: *const RawHlrAnalyticCurve,
    analytic_curve_count: u32,
) -> Result<crate::hlr::HlrProjection, KernelError> {
    let invalid = || failure("invalid hidden-line projection output");
    let points = unsafe { projection_buffer(points, point_count) }.ok_or_else(invalid)?;
    let polylines = unsafe { projection_buffer(polylines, polyline_count) }.ok_or_else(invalid)?;
    let mut output = crate::hlr::HlrProjection::default();
    let mut decoded_polylines = Vec::with_capacity(polylines.len());
    for line in polylines {
        let curve =
            projection_curve(points, line.point_offset, line.point_count, 2).ok_or_else(invalid)?;
        decoded_polylines.push(curve.clone());
        match line.hidden {
            0 => output.visible.push(curve),
            1 => output.hidden.push(curve),
            _ => return Err(invalid()),
        }
    }
    let raw_curves =
        unsafe { projection_buffer(analytic_curves, analytic_curve_count) }.ok_or_else(invalid)?;
    for desc in raw_curves {
        let hidden = match desc.hidden {
            0 => false,
            1 => true,
            _ => return Err(invalid()),
        };
        let is_silhouette = desc.is_silhouette != 0;
        let curve = match desc.kind {
            1 if desc.p0.iter().chain(&desc.p1).all(|v| v.is_finite()) => {
                crate::hlr::HlrAnalyticCurve::Line {
                    p0: desc.p0,
                    p1: desc.p1,
                }
            }
            2 if desc.p0.iter().all(|v| v.is_finite())
                && desc.radius.is_finite()
                && desc.radius > 0.0 =>
            {
                crate::hlr::HlrAnalyticCurve::Circle {
                    center: desc.p0,
                    radius: desc.radius,
                }
            }
            3 if desc.p0.iter().all(|v| v.is_finite())
                && desc.radius.is_finite()
                && desc.radius > 0.0
                && desc.start_rad.is_finite()
                && desc.end_rad.is_finite()
                && desc.end_rad > desc.start_rad =>
            {
                crate::hlr::HlrAnalyticCurve::Arc {
                    center: desc.p0,
                    radius: desc.radius,
                    start_rad: desc.start_rad,
                    end_rad: desc.end_rad,
                }
            }
            _ => {
                let pts = decoded_polylines
                    .get(desc.polyline_index as usize)
                    .cloned()
                    .ok_or_else(invalid)?;
                crate::hlr::HlrAnalyticCurve::Polyline(pts)
            }
        };
        output.curves.push(crate::hlr::HlrCurve2D {
            curve,
            hidden,
            is_silhouette,
        });
    }
    Ok(output)
}
