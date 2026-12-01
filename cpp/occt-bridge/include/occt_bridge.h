#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef _WIN32
#  ifdef OCCT_BRIDGE_EXPORTS
#    define OCCT_BRIDGE_API __declspec(dllexport)
#  else
#    define OCCT_BRIDGE_API __declspec(dllimport)
#  endif
#else
#  define OCCT_BRIDGE_API __attribute__((visibility("default")))
#endif

#ifdef __cplusplus
extern "C" {
#endif

#define OCCT_OK 0
#define OCCT_ERR_BUFFER_TOO_SMALL (-10)
#define AICAD_KERNEL_ABI_VERSION 1u

typedef struct OcctBridgeBBox {
    double min[3];
    double max[3];
} OcctBridgeBBox;

typedef struct OcctBridgeMetrics {
    int32_t watertight;
    double volume_mm3;
    OcctBridgeBBox bbox;
    int32_t face_count;
    int32_t edge_count;
} OcctBridgeMetrics;

typedef struct OcctImportOptions {
    int32_t heal_geometry;
    int32_t unify_same_domain;
    double sewing_tol_mm;
    double linear_deflection_mm;
    double angular_deflection_rad;
} OcctImportOptions;

typedef struct OcctImportMetadata {
    char unit_detected[16];
    int32_t is_watertight_solid;
    int32_t open_shell_count;
    int32_t component_count;
} OcctImportMetadata;

typedef struct OcctTessellationCounts {
    int32_t face_count;
    uint32_t total_vertices;
    uint32_t total_indices;
} OcctTessellationCounts;

typedef struct OcctFaceDescriptor {
    int32_t face_index;
    int32_t surface_kind;
    double normal_or_axis[3];
    double origin_or_center[3];
    double radius_mm;
    double area_mm2;
    uint32_t tri_vertex_offset;
    uint32_t tri_vertex_count;
    uint32_t tri_index_offset;
    uint32_t tri_index_count;
} OcctFaceDescriptor;

typedef struct OcctComponentDescriptor {
    char component_id[128];
    char part_name[128];
    double transform_col_major[16];
    uint64_t shape_handle;
} OcctComponentDescriptor;

typedef struct OcctBridgeLastError {
    int32_t status_code;
    char operation[64];
    char message[512];
} OcctBridgeLastError;

// Fallible operations clear the calling thread's error on entry and set it on
// failure. Cleanup and capability queries leave it alone. Strings are NUL-terminated;
// operation is the function name without "occt_bridge_". Status calls keep their
// error codes; handle calls use -1 for invalid inputs or handles, -3 for operation
// failures, and -4 when unavailable.
// Returns 1 and consumes the error, or 0 and zeroes *out if there is no error.
// Passing NULL returns 0 without consuming the error.
OCCT_BRIDGE_API int32_t occt_bridge_take_last_error(OcctBridgeLastError* out);
OCCT_BRIDGE_API void occt_bridge_clear_last_error(void);

OCCT_BRIDGE_API const char* occt_bridge_version();
OCCT_BRIDGE_API uint32_t aicad_kernel_abi_version(void);

OCCT_BRIDGE_API uint64_t occt_bridge_make_box(
    double dx,
    double dy,
    double dz,
    double ox,
    double oy,
    double oz);

OCCT_BRIDGE_API uint64_t occt_bridge_make_cylinder(
    double diameter,
    double height,
    double ox,
    double oy,
    double oz);

// Exact right circular cylinder whose base circle is centred at `origin` and
// whose axis points along `axis` (any finite nonzero direction; normalized
// internally). The solid spans origin .. origin + height * axis/|axis|.
// Returns a caller-owned handle for a validated closed solid, or 0 (-1 for
// invalid arguments, -3 for an OCCT failure, -4 when OCCT is unavailable).
OCCT_BRIDGE_API uint64_t occt_bridge_make_cylinder_axis(
    double diameter,
    double height,
    const double origin[3],
    const double axis[3]);

// Exact cone/frustum with base diameter d1, end diameter d2, and a finite
// nonzero origin and axis. One diameter may be zero; equal diameters make a cylinder.
OCCT_BRIDGE_API uint64_t occt_bridge_make_cone_axis(
    double d1, double d2, double height, const double origin[3], const double axis[3]);

OCCT_BRIDGE_API uint64_t occt_bridge_boolean_cut(
    uint64_t base_handle,
    uint64_t tool_handle);

OCCT_BRIDGE_API uint64_t occt_bridge_boolean_cut_many(
    uint64_t base_handle,
    const uint64_t* tool_handles,
    int32_t tool_count);

OCCT_BRIDGE_API uint64_t occt_bridge_boolean_union(
    uint64_t base_handle,
    uint64_t tool_handle);

OCCT_BRIDGE_API uint64_t occt_bridge_boolean_union_many(const uint64_t* handles, int32_t count);

// Groups valid shapes without fusing them. The returned handle is caller-owned.
// Member handles remain caller-owned and may be freed independently.
OCCT_BRIDGE_API uint64_t occt_bridge_make_compound(const uint64_t* handles, int32_t count);

OCCT_BRIDGE_API uint64_t occt_bridge_boolean_intersect(
    uint64_t base_handle,
    uint64_t tool_handle);

// Inspect candidate zero-based tessellation face indices on a single closed solid.
// Writes the exact hole radius in mm or zero for each unsupported face.
OCCT_BRIDGE_API int32_t occt_bridge_read_through_holes(
    uint64_t handle, int32_t count, const int32_t* face_indices, double* out_radii);

// Resize one full cylindrical through-hole in a closed solid. Face indices are
// zero-based, as in tessellation. On success the caller owns out_handle and
// out_source_indices maps each new face index to one original face index.
// Returns -1 for bad input, -2 for unsupported geometry, -3 if the edit would
// change other topology or fail validation, -4 if native OCCT is unavailable.
OCCT_BRIDGE_API int32_t occt_bridge_offset_through_hole(
    uint64_t handle, int32_t face_index, double delta_mm,
    int32_t capacity, int32_t* out_source_indices, uint64_t* out_handle);

// Move or fill the same through-hole with exact B-Rep geometry. Move reads
// three offset components in mm and requires a perpendicular offset (-5
// otherwise). The mapping capacity equals the original face count for move
// and that count minus one for delete. Other statuses match offset.
OCCT_BRIDGE_API int32_t occt_bridge_move_through_hole(
    uint64_t handle, int32_t face_index, const double* offset_mm,
    int32_t capacity, int32_t* out_source_indices, uint64_t* out_handle);
OCCT_BRIDGE_API int32_t occt_bridge_delete_through_hole(
    uint64_t handle, int32_t face_index, int32_t capacity,
    int32_t* out_source_indices, uint64_t* out_handle);

// Return 1 only when the exact interference implementation is available.
OCCT_BRIDGE_API int32_t occt_bridge_has_exact_interference(void);

// Exact closed B-Rep solids only. Return 0 if clear, 1 for common volume
// > 1e-4 mm^3, or 2 for distance < min_clearance_mm - 1e-4 mm (when clearance
// is positive). Write volume (1) or distance (2) to out_measurement on violation.
// Negative status: -1 invalid argument/handle, -2 invalid solid topology,
// -3 OCCT operation failed, -4 exact backend unavailable. No output otherwise.
OCCT_BRIDGE_API int32_t occt_bridge_check_interference(
    uint64_t a_handle,
    uint64_t b_handle,
    double min_clearance_mm,
    double* out_measurement);

// Compare two closed B-Rep solids. An empty cut has zero volume; no mesh fallback.
// Return 0 and fill the three outputs, or -1 for invalid arguments/handles,
// -2 for invalid solid topology, -3 for an OCCT failure, -4 without OCCT,
// or -5 if an operand contains more than one solid.
typedef struct OcctBridgeSymmetricDifference {
    double candidate_only_mm3;
    double reference_only_mm3;
    double reference_volume_mm3;
} OcctBridgeSymmetricDifference;

OCCT_BRIDGE_API int32_t occt_bridge_measure_symmetric_difference(
    uint64_t candidate_handle,
    uint64_t reference_handle,
    OcctBridgeSymmetricDifference* out);

// Dress-ups return a new caller-owned handle for a validated closed solid, or
// 0 on any failure; they never return the input handle unchanged. The *_all
// variants first merge faces split by Booleans, then dress every sharp
// manifold edge (seams, degenerate and tangent edges are skipped).
OCCT_BRIDGE_API uint64_t occt_bridge_fillet_all(
    uint64_t handle,
    double radius);

OCCT_BRIDGE_API uint64_t occt_bridge_chamfer_all(
    uint64_t handle,
    double distance);

// Dress exactly the listed edges. Indices are zero-based TopExp edge-map
// indices of this handle, matching occt_bridge_extract_topology. Each index
// must be distinct and name a sharp edge shared by two faces.
OCCT_BRIDGE_API uint64_t occt_bridge_fillet_edges(
    uint64_t handle,
    double radius,
    const int32_t* edge_indices,
    int32_t edge_count);

OCCT_BRIDGE_API uint64_t occt_bridge_chamfer_edges(
    uint64_t handle,
    double distance,
    const int32_t* edge_indices,
    int32_t edge_count);

// Asymmetric chamfer on all sharp manifold edges (`edge_indices == nullptr`) or
// exactly the listed zero-based TopExp edge-map indices.
// mode == 0: two-distance (d1 > 0, d2 > 0);
// mode == 1: distance + angle (d1 > 0, 0 < angle_deg < 90).
OCCT_BRIDGE_API uint64_t occt_bridge_chamfer_edges_asymmetric(
    uint64_t handle,
    double d1,
    double d2_or_angle_deg,
    int32_t mode,
    const int32_t* edge_indices,
    int32_t edge_count);

// Select the adjacent face whose outward normal best matches ref_normal.
// NULL uses the legacy deterministic +Z, then +Y, then +X preference.
OCCT_BRIDGE_API uint64_t occt_bridge_chamfer_edges_asymmetric_on_face(
    uint64_t handle, double d1, double d2_or_angle_deg, int32_t mode,
    const int32_t* edge_indices, int32_t edge_count, const double ref_normal[3]);

// Hollow a closed solid inward, opening the face whose outward normal is
// closest to the given direction (cosine at least 0.9). Returns 0 on failure.
OCCT_BRIDGE_API uint64_t occt_bridge_shell(
    uint64_t handle,
    double thickness,
    double open_nx,
    double open_ny,
    double open_nz);

// Shell a closed solid inward (outward == 0) or outward (outward != 0),
// opening the face whose outward normal is closest to the given direction.
OCCT_BRIDGE_API uint64_t occt_bridge_shell_directed(
    uint64_t handle,
    double thickness,
    double open_nx,
    double open_ny,
    double open_nz,
    int32_t outward);

OCCT_BRIDGE_API uint64_t occt_bridge_extrude_polygon(
    int plane_code,
    const double* xy_pairs,
    int point_count,
    double height,
    int symmetric);

// Metrics of a stored shape. `watertight` is 1 only when every solid shell is
// closed and manifold, BRepCheck_Analyzer reports the shape valid and the
// enclosed volume is positive. Shapes with at most 256 faces are also checked
// for B-Rep self-intersection.
OCCT_BRIDGE_API int32_t occt_bridge_check(
    uint64_t handle,
    OcctBridgeMetrics* out_metrics);

typedef struct OcctBrepDiagnostics {
    int32_t default_valid;
    int32_t exact_valid;
    int32_t closed_shells;
    int32_t manifold_edges;
    int32_t open_shell_count;
    int32_t self_intersection_pairs;
    int32_t has_solid_overlap;
    double measured_volume_mm3;
    char summary[256];
} OcctBrepDiagnostics;

// Reports BRepCheck results, topology, and the integrated volume of closed shells.
// CheckerSI checks each assembly solid with at most 256 faces independently.
// Assemblies of at most 256 solids are also checked for positive common volume.
OCCT_BRIDGE_API int32_t occt_bridge_check_diagnostics(uint64_t handle, OcctBrepDiagnostics* out_diag);

typedef struct OcctAssemblyInterference {
    int32_t body_a;
    int32_t body_b;
    int32_t kind; // 1 = overlap (> 1e-4 mm^3), 2 = clearance violation (< min_clearance_mm - 1e-4 mm)
    int32_t _reserved;
    double overlap_volume_mm3;
    double clearance_mm;
    char name_a[128];
    char name_b[128];
} OcctAssemblyInterference;

// Body indices are zero-based. Returns the total count and fills up to max_pairs
// entries. Pass NULL and 0 to query the count. Overlaps precede clearance violations.
// Errors: -1 invalid arguments, -2 invalid handle or body, -3 OCCT failure, -4 no OCCT.
OCCT_BRIDGE_API int32_t occt_bridge_check_assembly_interferences(
    uint64_t handle, double min_clearance_mm, OcctAssemblyInterference* out_pairs, int32_t max_pairs);

// Return 1 inside or on any solid, 0 outside, -1 for invalid input or no solid,
// -3 on OCCT failure, or -4 without OCCT. The tolerance is nonnegative in mm.
OCCT_BRIDGE_API int32_t occt_bridge_classify_point_in_solid(
    uint64_t handle, const double point_mm[3], double tol_mm);

// The centroid is defined for a closed solid with positive volume.
OCCT_BRIDGE_API int32_t occt_bridge_volume_centroid(uint64_t handle, double out_mm[3]);

OCCT_BRIDGE_API int32_t occt_bridge_export_step(
    uint64_t handle,
    const char* path_utf8);

// Export the stored shape as IGES B-Rep in millimeters. Returns 0 on success.
OCCT_BRIDGE_API int32_t occt_bridge_export_iges(uint64_t handle, const char* path);

// Same STEP export with a UTF-8 product name for the root shape.
OCCT_BRIDGE_API int32_t occt_bridge_export_step_named(
    uint64_t handle, const char* path_utf8, const char* name_utf8);

// Export `count` >= 1 stored shapes as one AP242 STEP assembly. Each handle
// becomes a component product named names_utf8[i] (non-empty UTF-8) placed
// under a root assembly product named assembly_name_utf8. Shapes keep their
// stored world placement; exact geometry is written by STEPCAFControl_Writer.
// Status: 0 on success, -1 invalid arguments, -2 invalid handle, -3 transfer
// failure, -4 write failure or OCCT unavailable.
OCCT_BRIDGE_API int32_t occt_bridge_export_step_assembly(
    int32_t count, const uint64_t* handles, const char* const* names_utf8,
    const char* assembly_name_utf8, const char* path_utf8);

// Same AP242 assembly export with optional per-component RGBA surface colors.
// When colors_rgba != nullptr, it must hold 4 * count finite doubles in [0, 1].
OCCT_BRIDGE_API int32_t occt_bridge_export_step_assembly_colored(
    int32_t count, const uint64_t* handles, const char* const* names_utf8,
    const double* colors_rgba, const char* assembly_name_utf8, const char* path_utf8);

OCCT_BRIDGE_API void occt_bridge_free(uint64_t handle);

// Serialize native B-Rep geometry (without cached triangulations or bridge metadata).
// Returns 0 on success; -1 for invalid arguments, -2 for an invalid handle,
// -3 on serialization failure, or -4 without OCCT. Outputs are cleared on
// failure. Release the returned buffer with occt_bridge_free_bytes, not free().
OCCT_BRIDGE_API int32_t occt_bridge_serialize_bin(uint64_t handle, uint8_t** out_bytes, size_t* out_len);
OCCT_BRIDGE_API void occt_bridge_free_bytes(uint8_t* ptr);

// Read a BinTools payload into a new independent shape handle. Input remains
// caller-owned. Returns 0 on failure or without OCCT.
OCCT_BRIDGE_API uint64_t occt_bridge_deserialize_bin(const uint8_t* bytes, size_t len);

// Purge unused OCCT allocator memory; live handles are not affected.
OCCT_BRIDGE_API void occt_bridge_purge_memory(void);
// Diagnostic count of registered native handles. Concurrent changes may affect
// the total while the shards are being inspected. Returns 0 without OCCT.
OCCT_BRIDGE_API uint64_t occt_bridge_handle_count(void);

// Formats: 0 = extension-based detection, 1 = STEP, 2 = IGES, 3 = BREP.
OCCT_BRIDGE_API uint64_t occt_bridge_import_file(
    const char* path_utf8, int32_t format, const OcctImportOptions* opts,
    OcctImportMetadata* out_meta, char* err_buf, int32_t err_buf_len);

// Null output or zero capacity queries the count without allocating any handles.
// Each returned shape_handle is local to the part and must be freed independently.
OCCT_BRIDGE_API int32_t occt_bridge_get_components(
    uint64_t root_handle, OcctComponentDescriptor* out_items, int32_t max_items);

// For each occurrence, return the first component index with exactly the same
// local OCCT shape, including location and orientation. Order and count match
// get_components. No handles are allocated; this is not geometric matching.
OCCT_BRIDGE_API int32_t occt_bridge_get_component_prototypes(
    uint64_t root_handle, int32_t* out_indices, int32_t capacity);

// Fill uses the latest successful mesh query on the calling thread, for that
// same handle. Concurrent threads get independent snapshots.
OCCT_BRIDGE_API int32_t occt_bridge_mesh_and_query_counts(
    uint64_t handle, const OcctImportOptions* opts, OcctTessellationCounts* out_counts);

// Position/normal lengths are 3 * max_vertices. Indices are local to each face.
// Insufficient capacity returns OCCT_ERR_BUFFER_TOO_SMALL without writing output.
OCCT_BRIDGE_API int32_t occt_bridge_extract_tessellation(
    uint64_t handle, int32_t max_faces, uint32_t max_vertices, uint32_t max_indices,
    OcctFaceDescriptor* out_faces, double* out_positions_mm, double* out_normals,
    uint32_t* out_indices);

typedef struct OcctTopologyUse {
    uint32_t face_index;
    int32_t is_seam;
} OcctTopologyUse;

typedef struct OcctTopologyEdge {
    int32_t curve_kind; // 0=line, 1=circle, 2=ellipse, 3=B-spline, 4=other
    int32_t is_degenerate;
    uint32_t use_offset;
    uint32_t use_count;
    int32_t has_geometry; // 1 if start_mm/mid_mm/end_mm hold valid 3D curve samples
    int32_t _reserved;
    double start_mm[3];
    double mid_mm[3];
    double end_mm[3];
} OcctTopologyEdge;

typedef struct OcctTopologyResult {
    const int32_t* face_surface_kinds; // Same codes as OcctFaceDescriptor.
    const OcctTopologyEdge* edges;
    const OcctTopologyUse* uses;
    uint32_t face_count, edge_count, use_count;
    void* storage;
} OcctTopologyResult;

// Exact B-Rep topology, no tessellation. Face and edge IDs are zero-based
// TopExp map indices for this shape. Each edge lists distinct, sorted faces.
// Use fresh/freed output storage. Free the result once, independently of the
// shape handle. Status: -1 invalid argument/handle, -3 extraction failed,
// -4 exact backend unavailable.
OCCT_BRIDGE_API int32_t occt_bridge_extract_topology(uint64_t handle, OcctTopologyResult* out);
OCCT_BRIDGE_API void occt_bridge_free_topology(OcctTopologyResult* result);

OCCT_BRIDGE_API uint64_t occt_bridge_transform(uint64_t handle, const double mat_col_major[16]);

OCCT_BRIDGE_API uint64_t occt_bridge_revolve_polygon(
    int plane_code, const double* xy_pairs, int point_count, const double axis_origin[3],
    const double axis_dir[3], double angle_deg);

// Sweep a closed simple polygon along an open polyline spine with mitred
// (right-corner) transitions. profile_xy holds profile_count >= 3 XY pairs in
// the profile plane at path[0]: with t = normalize(path[1] - path[0]),
// r = |t.z| < 0.9 ? +Z : +X, u = normalize(r x t) and v = t x u, profile point
// (x, y) maps to path[0] + x * u + y * v. path_xyz holds path_count >= 2 XYZ
// points; consecutive points must be distinct and the path must be open.
// Returns a caller-owned handle for a validated closed solid, or 0.
OCCT_BRIDGE_API uint64_t occt_bridge_sweep_polygon(
    const double* profile_xy, int32_t profile_count,
    const double* path_xyz, int32_t path_count);

// Loft through section_count >= 2 closed sketch polygons. Section i has
// section_point_counts[i] >= 3 consecutive XY pairs in xy_pairs, lying on
// sketch plane plane_codes[i] (0 = XY, 1 = XZ, 2 = YZ) at offsets[i] along
// that plane's normal. ruled != 0 joins consecutive sections with ruled
// surfaces; otherwise OCCT fits smooth surfaces through the sections.
// Returns a caller-owned handle for a validated closed solid, or 0.
OCCT_BRIDGE_API uint64_t occt_bridge_loft_polygons(
    int32_t section_count, const int32_t* section_point_counts,
    const int32_t* plane_codes, const double* offsets,
    const double* xy_pairs, int32_t ruled);

typedef struct OcctHlrPoint {
    double x, y;
} OcctHlrPoint;

typedef struct OcctHlrPolyline {
    uint32_t point_offset, point_count;
    int32_t hidden;
} OcctHlrPolyline;

typedef enum OcctHlrCurveKind {
    OCCT_HLR_CURVE_POLYLINE = 0,
    OCCT_HLR_CURVE_LINE = 1,
    OCCT_HLR_CURVE_CIRCLE = 2,
    OCCT_HLR_CURVE_ARC = 3
} OcctHlrCurveKind;

typedef struct OcctHlrAnalyticCurve {
    int32_t kind;            // OcctHlrCurveKind
    int32_t hidden;          // 0 = visible, 1 = hidden
    int32_t is_silhouette;   // 0 = sharp edge, 1 = outline/silhouette
    uint32_t polyline_index; // index into OcctHlrResult.polylines / OcctSectionHlrResult.hlr_polylines
    double p0[2];            // line start or circle/arc center
    double p1[2];            // line end (LINE only)
    double radius;           // circle/arc radius in mm
    double start_rad;        // arc start angle (CCW radians in view XY)
    double end_rad;          // arc end angle (CCW radians in view XY, end_rad > start_rad)
} OcctHlrAnalyticCurve;

typedef struct OcctHlrResult {
    const OcctHlrPoint* points;
    const OcctHlrPolyline* polylines;
    uint32_t point_count, polyline_count;
    void* storage;
} OcctHlrResult;

// Orthographic X/Y coordinates in mm, relative to the world origin. `toward_eye`
// and `view_x` define +Z and +X of the view; the bridge derives +Y. Visibility
// is solved on the B-Rep, then curves are sampled at deflection_mm.
// Pass fresh or freed output storage. On success free it once with free_hlr.
// Status: -1 invalid argument/handle, -3 HLR failed, -4 backend unavailable.
OCCT_BRIDGE_API int32_t occt_bridge_compute_hlr(
    uint64_t handle, const double toward_eye[3], const double view_x[3],
    double deflection_mm, OcctHlrResult* out);
OCCT_BRIDGE_API void occt_bridge_free_hlr(OcctHlrResult* result);

// Query exact analytic curves (lines, circles, circular arcs) extracted alongside
// polylines during occt_bridge_compute_hlr or occt_bridge_compute_section_hlr.
// The returned buffer remains valid until free_hlr / free_section_hlr is called.
OCCT_BRIDGE_API uint32_t occt_bridge_hlr_analytic_curves(
    const OcctHlrResult* result, const OcctHlrAnalyticCurve** out_curves);

typedef struct OcctSectionLoop {
    uint32_t point_offset;
    uint32_t point_count;
    int32_t body_index;
    int32_t is_hole;
} OcctSectionLoop;

typedef struct OcctSectionHlrResult {
    const OcctHlrPoint* hlr_points;
    const OcctHlrPolyline* hlr_polylines;
    uint32_t hlr_point_count;
    uint32_t hlr_polyline_count;
    const OcctHlrPoint* hatch_points;
    const OcctSectionLoop* hatch_loops;
    uint32_t hatch_point_count;
    uint32_t hatch_loop_count;
    void* storage;
} OcctSectionHlrResult;

// Section coordinates are in mm relative to plane_origin_mm. The normal points
// toward the eye. Both directions must be unit length and perpendicular.
// Hatch loops close from their last vertex to their first. Body indices are zero-based.
// Nonzero section_only leaves the HLR arrays empty. Pass fresh or freed output
// storage and release it with free_section_hlr. Status codes match compute_hlr.
OCCT_BRIDGE_API int32_t occt_bridge_compute_section_hlr(
    uint64_t handle, const double plane_origin_mm[3], const double plane_normal[3],
    const double view_x[3], double deflection_mm, int32_t section_only, OcctSectionHlrResult* out);
OCCT_BRIDGE_API void occt_bridge_free_section_hlr(OcctSectionHlrResult* result);
OCCT_BRIDGE_API uint32_t occt_bridge_section_hlr_analytic_curves(
    const OcctSectionHlrResult* result, const OcctHlrAnalyticCurve** out_curves);

// The freeform functions return a caller-owned handle, or zero on failure or
// when the OCCT backend is unavailable.
// Supply at least two sections of at least three vertices each. xyz_points
// contains consecutive XYZ triplets for each section, closed automatically.
OCCT_BRIDGE_API uint64_t occt_bridge_make_bspline_loft(
    int32_t section_count, const int32_t* section_point_counts,
    const double* xyz_points, int32_t make_solid, int32_t ruled);

// Draft planar side faces whose normals are perpendicular to pull_dir.
OCCT_BRIDGE_API uint64_t occt_bridge_draft_faces(
    uint64_t handle, double draft_angle_deg, const double pull_dir[3],
    const double neutral_origin[3], const double neutral_normal[3]);

// Draft only the selected 0-based TopExp planar side faces (or all eligible
// planar side faces when face_indices == nullptr && face_count == 0).
OCCT_BRIDGE_API uint64_t occt_bridge_draft_selected_faces(
    uint64_t handle, double draft_angle_deg, const double pull_dir[3],
    const double neutral_origin[3], const double neutral_normal[3],
    const int32_t* face_indices, int32_t face_count);

// Interpolate the radius linearly along each eligible fillet contour. Closed
// contours require equal start and end radii.
OCCT_BRIDGE_API uint64_t occt_bridge_variable_fillet(
    uint64_t handle, double r_start_mm, double r_end_mm);

// Both grid dimensions must be at least two. xyz_grid contains XYZ triplets
// in U-major order (u * nv + v).
// Zero thickness returns a face. Positive thickness sweeps the face along
// the oriented surface normal at the center of the fitted parameter domain.
OCCT_BRIDGE_API uint64_t occt_bridge_quad_grid_to_bspline_surface(
    int32_t nu, int32_t nv, const double* xyz_grid, double thickness_mm);
OCCT_BRIDGE_API uint64_t occt_bridge_sew_quad_grids(
    int32_t patch_count, const int32_t* nu_list, const int32_t* nv_list,
    const double* xyz_grids, double sewing_tol_mm, int32_t make_solid);

// Primitive centers and plane origins are in world coordinates (mm).
OCCT_BRIDGE_API uint64_t occt_bridge_make_sphere(double cx, double cy, double cz, double radius_mm);
OCCT_BRIDGE_API uint64_t occt_bridge_make_torus(
    double cx, double cy, double cz, double ax, double ay, double az,
    double major_r_mm, double minor_r_mm);

// Split returns the pieces of the target. Section returns the intersection edges.
// The half-space occupies the side pointed to by the normal.
OCCT_BRIDGE_API uint64_t occt_bridge_split_solid(uint64_t target_id, uint64_t tool_id);
OCCT_BRIDGE_API uint64_t occt_bridge_section_plane(
    uint64_t target_id, double ox, double oy, double oz, double nx, double ny, double nz);
OCCT_BRIDGE_API uint64_t occt_bridge_make_half_space(
    double ox, double oy, double oz, double nx, double ny, double nz);

// Indices are zero-based TopExp maps of the input shape. Zero open faces
// creates a closed cavity. A nonzero outward value offsets toward the outside.
OCCT_BRIDGE_API uint64_t occt_bridge_shell_faces(
    uint64_t target_id, double thickness_mm, const uint32_t* open_face_indices,
    uint32_t open_face_count, int32_t outward);
// Each selected edge takes radii at its start and end curve parameters.
OCCT_BRIDGE_API uint64_t occt_bridge_variable_fillet_edges(
    uint64_t target_id, const uint32_t* edge_indices, const double* r_start_mm,
    const double* r_end_mm, uint32_t count);

typedef struct OcctDistanceExtremaResult {
    double min_distance_mm;
    double witness_a[3];
    double witness_b[3];
    int32_t intersects;
    double penetration_volume_mm3;
} OcctDistanceExtremaResult;

// Witnesses are in world coordinates. For containment they may lie in the
// interior of a solid. Touching counts as intersection and has
// zero penetration volume. Returns 0 on success or a negative error code.
OCCT_BRIDGE_API int32_t occt_bridge_distance_extrema(
    uint64_t shape_a, uint64_t shape_b, OcctDistanceExtremaResult* out);

// History is tied to the result handle. Parent indices refer to the target
// operand (the first operand for Booleans). Child indices refer to the result.
// survived, modified and generated map parent face indices to child index
// arrays. deleted lists parent faces with no surviving or modified face.
// Returns bytes excluding NUL, or -1 on error (-4 without OCCT). The buffer
// must hold the complete JSON and its NUL terminator.
OCCT_BRIDGE_API int32_t occt_bridge_get_last_history(
    uint64_t result_shape_id, char* out_json, uint32_t out_cap);

// Exact 2D sketch segment kinds for extrusion and framed profile operations:
//   kind = 0 (Line):   (u0, v0) -> (u1, v1)
//   kind = 1 (Arc):    circular arc from (u0, v0) through midpoint (u_mid, v_mid) to (u1, v1)
//   kind = 2 (Circle): full circle centered at (u0, v0) with radius = u1; ccw = (v1 >= 0.0)
//   kind = 3 (EllipseArc): reserved indexes aux->ellipses; (u0, v0) and (u1, v1) are the exact endpoints
//   kind = 4 (BSpline2D): reserved indexes aux->bsplines; (u0, v0) and (u1, v1) are the exact endpoints
typedef struct OcctProfileSegment2D {
    int32_t kind;
    int32_t reserved;
    double u0;
    double v0;
    double u1;
    double v1;
    double u_mid;
    double v_mid;
} OcctProfileSegment2D;

// The angles are in the original (rx, ry) frame, before rotation about the center.
// A full ellipse is the only segment of its loop.
typedef struct OcctEllipse2DDesc {
    double center_u;
    double center_v;
    double rx;
    double ry;
    double rotation_rad;
    double start_rad;
    double end_rad;
    int32_t full_ellipse;
    int32_t ccw;
} OcctEllipse2DDesc;

// Poles are interleaved (u, v) pairs. Offsets are element indices, not byte offsets.
// The double buffer holds poles, weights (if rational), and distinct knots.
// The int buffer holds one multiplicity per knot. A closed (periodic) spline
// is the only segment of its loop.
typedef struct OcctBSpline2DDesc {
    int32_t degree;
    int32_t closed;
    int32_t rational;
    int32_t pole_offset;
    int32_t pole_count;
    int32_t weight_offset;
    int32_t knot_offset;
    int32_t mult_offset;
    int32_t knot_count;
} OcctBSpline2DDesc;

// Shared by all segments of the call, including all sections of a loft.
// May be NULL when the input uses only kinds 0..2.
typedef struct OcctProfileAuxBuffer {
    const double* doubles;
    int32_t double_count;
    const int32_t* ints;
    int32_t int_count;
    const OcctEllipse2DDesc* ellipses;
    int32_t ellipse_count;
    const OcctBSpline2DDesc* bsplines;
    int32_t bspline_count;
} OcctProfileAuxBuffer;

OCCT_BRIDGE_API uint64_t occt_bridge_extrude_profile(
    int32_t plane_code,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    double offset_mm,
    double height,
    int32_t symmetric);
OCCT_BRIDGE_API uint64_t occt_bridge_extrude_profile_ex(
    int32_t plane_code,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    double offset_mm,
    double height,
    int32_t symmetric,
    const OcctProfileAuxBuffer* aux);

// Each frame defines an origin, normal and local X direction in world space.
// Local Y is normal cross X. Each profile is one ordered closed loop.
typedef struct OcctProfileFrame3D {
    double origin[3];
    double normal[3];
    double x_dir[3];
} OcctProfileFrame3D;

OCCT_BRIDGE_API uint64_t occt_bridge_revolve_profile(
    const OcctProfileFrame3D* frame, const OcctProfileSegment2D* segments,
    int32_t segment_count, const double axis_origin[3], const double axis_dir[3], double angle_deg);
OCCT_BRIDGE_API uint64_t occt_bridge_revolve_profile_ex(
    const OcctProfileFrame3D* frame, const OcctProfileSegment2D* segments,
    int32_t segment_count, const double axis_origin[3], const double axis_dir[3], double angle_deg,
    const OcctProfileAuxBuffer* aux);
OCCT_BRIDGE_API uint64_t occt_bridge_sweep_profile(
    const OcctProfileFrame3D* frame, const OcctProfileSegment2D* segments,
    int32_t segment_count, const double* path_xyz, int32_t path_count);

// curve_kind: 0 = Polyline, 1 = BSplineInterpolate, 2 = Helix.
// Helix uses path_count = 4 and four triples in path_xyz:
//   {radius_mm, pitch_mm, signed_turns}, origin_mm, axis, x_dir.
// Negative signed_turns select a left-handed helix. The helix always advances
// along axis; closed and the two has_*_tangent flags must be zero.
// keep_normal: 0 = curve-following orientation, 1 = fixed orientation.
OCCT_BRIDGE_API uint64_t occt_bridge_sweep_curve_profile(
    const OcctProfileFrame3D* frame,
    const OcctProfileSegment2D* segments,
    int32_t segment_count,
    int32_t curve_kind,
    const double* path_xyz,
    int32_t path_count,
    int32_t closed,
    int32_t has_start_tangent,
    const double* start_tangent,
    int32_t has_end_tangent,
    const double* end_tangent,
    int32_t keep_normal);

OCCT_BRIDGE_API uint64_t occt_bridge_sweep_curve_polygon(
    const double* profile_xy,
    int32_t profile_count,
    int32_t curve_kind,
    const double* path_xyz,
    int32_t path_count,
    int32_t closed,
    int32_t has_start_tangent,
    const double* start_tangent,
    int32_t has_end_tangent,
    const double* end_tangent,
    int32_t keep_normal);
// Each consecutive range of segments belongs to the frame at the same index.
OCCT_BRIDGE_API uint64_t occt_bridge_loft_profiles(
    int32_t section_count, const OcctProfileFrame3D* frames,
    const int32_t* section_segment_counts, const OcctProfileSegment2D* segments,
    int32_t total_segment_count, int32_t ruled);

// Multi-loop variants accepting one outer loop plus optional inner hole loops.
OCCT_BRIDGE_API uint64_t occt_bridge_sweep_profile_loops(
    const OcctProfileFrame3D* frame,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    const double* path_xyz,
    int32_t path_count);
OCCT_BRIDGE_API uint64_t occt_bridge_sweep_profile_loops_ex(
    const OcctProfileFrame3D* frame,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    const double* path_xyz,
    int32_t path_count,
    const OcctProfileAuxBuffer* aux);

OCCT_BRIDGE_API uint64_t occt_bridge_sweep_curve_profile_loops(
    const OcctProfileFrame3D* frame,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    int32_t curve_kind,
    const double* path_xyz,
    int32_t path_count,
    int32_t closed,
    int32_t has_start_tangent,
    const double* start_tangent,
    int32_t has_end_tangent,
    const double* end_tangent,
    int32_t keep_normal);
OCCT_BRIDGE_API uint64_t occt_bridge_sweep_curve_profile_loops_ex(
    const OcctProfileFrame3D* frame,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    int32_t curve_kind,
    const double* path_xyz,
    int32_t path_count,
    int32_t closed,
    int32_t has_start_tangent,
    const double* start_tangent,
    int32_t has_end_tangent,
    const double* end_tangent,
    int32_t keep_normal,
    const OcctProfileAuxBuffer* aux);

OCCT_BRIDGE_API uint64_t occt_bridge_loft_profiles_loops(
    int32_t section_count,
    const OcctProfileFrame3D* frames,
    const int32_t* section_loop_counts,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t total_loop_count,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    int32_t ruled);
OCCT_BRIDGE_API uint64_t occt_bridge_loft_profiles_loops_ex(
    int32_t section_count,
    const OcctProfileFrame3D* frames,
    const int32_t* section_loop_counts,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t total_loop_count,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    int32_t ruled,
    const OcctProfileAuxBuffer* aux);

// Solid / body recognition descriptor returned by occt_bridge_inspect_solids.
// topology_kind: 0 = ClosedSolid, 1 = OpenShell, 2 = FreeFaceGroup.
typedef struct OcctSolidDescriptor {
    int32_t solid_index;
    int32_t component_index;
    int32_t topology_kind;
    int32_t is_watertight;
    int32_t is_valid_brep;
    int32_t is_manifold;
    int32_t face_count;
    int32_t edge_count;
    int32_t free_edge_count;
    int32_t non_manifold_edge_count;
    int32_t shell_count;
    int32_t plane_face_count;
    int32_t cylinder_face_count;
    int32_t cone_face_count;
    int32_t sphere_face_count;
    int32_t torus_face_count;
    int32_t bspline_face_count;
    int32_t other_face_count;
    double volume_mm3;
    double surface_area_mm2;
    OcctBridgeBBox bbox;
    char part_name[128];
    uint64_t shape_handle;
} OcctSolidDescriptor;

// Enumerate recognized topological solids, open shells, and free-face groups.
// Passing out_items == NULL or max_items == 0 returns the total count without
// allocating shape handles. When include_handles != 0, each returned
// shape_handle is caller-owned and must be freed via occt_bridge_free.
OCCT_BRIDGE_API int32_t occt_bridge_inspect_solids(
    uint64_t handle,
    int32_t include_handles,
    OcctSolidDescriptor* out_items,
    int32_t max_items);

typedef struct OcctRepairOptions {
    double sewing_tol_mm;
    double max_tol_mm;
    int32_t split_shared_faces;
    int32_t fill_missing_faces;
    int32_t convert_canonical;
    int32_t unify_same_domain;
} OcctRepairOptions;

typedef struct OcctRepairReport {
    int32_t solids_before;
    int32_t solids_after;
    int32_t open_shells_before;
    int32_t open_shells_after;
    int32_t free_faces_before;
    int32_t free_faces_after;
    int32_t free_edges_before;
    int32_t free_edges_after;
    int32_t non_manifold_edges_before;
    int32_t non_manifold_edges_after;
    int32_t duplicated_shared_faces;
    int32_t synthesized_cap_faces;
    int32_t canonical_faces_converted;
    int32_t repaired_watertight;
} OcctRepairReport;

// Repair open shells, shared-face missing faces between touching solids, and
// loose face collections. Returns a new caller-owned handle (preserving
// component hierarchy and placements) or 0 on failure.
OCCT_BRIDGE_API uint64_t occt_bridge_repair_solids(
    uint64_t handle,
    const OcctRepairOptions* opts,
    OcctRepairReport* out_report);

// Filter a stored shape to retain only closed, valid, positive-volume watertight
// solids (preserving component hierarchy and placements). Returns a new caller-owned
// handle, or 0 if no watertight solids remain (-1 invalid handle, -3 none found, -4 no OCCT).
OCCT_BRIDGE_API uint64_t occt_bridge_filter_watertight_solids(uint64_t handle);

// Thread-scoped native progress callback for long-running import, repair, and export operations.
// `fraction` is in [0.0, 1.0], or negative when progress is indeterminate.
typedef void (*OcctProgressCallback)(
    const char* stage_utf8,
    const char* detail_utf8,
    double fraction,
    int64_t current,
    int64_t total,
    void* user_data);

// Registers or clears (`callback == nullptr`) the calling thread's native progress callback.
OCCT_BRIDGE_API void occt_bridge_set_progress_callback(
    OcctProgressCallback callback,
    void* user_data);

// Registers or clears the calling thread's cancellation callback. Return nonzero to stop.
// OCCT may poll from worker threads during a synchronous operation. The callback and its
// data must be thread-safe and remain valid until that operation has returned.
typedef int32_t (*OcctCancelCallback)(void* user_data);
OCCT_BRIDGE_API void occt_bridge_set_cancel_callback(OcctCancelCallback callback, void* user_data);

// Extracts a single standalone handle for the body at `solid_index` from a shape previously
// inspected via `occt_bridge_inspect_solids` (populating the handle's solid cache on demand).
// Returns a caller-owned handle (to be freed with `occt_bridge_free`), or 0 on error.
OCCT_BRIDGE_API uint64_t occt_bridge_extract_solid_handle(
    uint64_t handle,
    int32_t solid_index);

// Import STEP assembly, color, and detailed semantic PMI metadata as UTF-8 JSON.
// Unlike occt_bridge_import_step_xcaf_json, this emits specific GD&T kinds,
// diameter_zone, ordered datum_refs, dimension tolerance bounds, and
// resolvable occurrence part_index values. Release out_json with occt_bridge_free_string.
OCCT_BRIDGE_API int32_t occt_bridge_import_step_xcaf_detailed_json(
    const char* step_path,
    char** out_json,
    char* err_buf,
    size_t err_cap);

#ifdef __cplusplus
} // extern "C"
#endif
