//! Authoritative OpenCASCADE B-Rep kernel.
//!
//! Every construction, sketch feature, Boolean, dress-up, check and STEP
//! export produced by [`OcctKernel`] operates on native `KernelPayload::Occt`
//! handles built directly by the bridge (no analytic intermediate, no
//! faceted preview, no handwritten STEP). Failures are reported as errors;
//! the legacy infallible constructors of [`GeometryKernel`] log the error and
//! return an empty solid that `check_solid` rejects. No operation silently
//! returns its input or substitutes approximate geometry.

use crate::occt_ffi::{self, DressUpKind};
use crate::{
    AnalyticKernel, BRepKernelMetadata, CheckReport, CsgNode, DraftFacesSpec, ExactDistanceExtrema,
    GeometryKernel, KernelError, KernelFaceHistory, KernelOperationError, KernelPayload, Mat4,
    ProfileFrame3D, ProfileLoop2D, ProfileSegment2D, QuadGridSurfaceSpec, SketchPlane, SolidShape,
    SweepSpine3D, try_transform_solid,
};
use cad_syntax::Span;

/// OpenCASCADE-backed implementation of [`GeometryKernel`] and
/// [`crate::IBRepKernel`]. Use [`OcctKernel::is_available`] to check that the
/// loaded bridge is the real native backend rather than the mock build.
#[derive(Debug, Default, Clone, Copy)]
pub struct OcctKernel;

impl OcctKernel {
    pub fn new() -> Self {
        Self
    }

    /// Whether the linked `occt_bridge` is the real OCCT backend.
    pub fn is_available() -> bool {
        crate::brep_kernel::loaded_occt_version().is_some()
    }

    /// Fillet exactly the listed native edges (zero-based indices from
    /// [`crate::topology::extract`] of this shape).
    pub fn fillet_edges(
        &self,
        shape: &SolidShape,
        radius: f64,
        edges: &[usize],
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        occt_ffi::dress_up(shape, DressUpKind::Fillet, radius, Some(edges), span)
    }

    /// Chamfer exactly the listed native edges (zero-based indices from
    /// [`crate::topology::extract`] of this shape).
    pub fn chamfer_edges(
        &self,
        shape: &SolidShape,
        distance: f64,
        edges: &[usize],
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        occt_ffi::dress_up(shape, DressUpKind::Chamfer, distance, Some(edges), span)
    }

    /// Native mitred sweep of a closed profile along an open polyline.
    pub fn try_sweep(
        &self,
        profile_2d: &[[f64; 2]],
        path_3d: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::sweep(profile_2d, path_3d, span)
    }

    /// Native sweep of a closed 2D polygon along a 3D spine curve.
    pub fn try_sweep_curve_polygon(
        &self,
        profile_2d: &[[f64; 2]],
        spine: &SweepSpine3D,
        keep_normal: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::sweep_curve_polygon(profile_2d, spine, keep_normal, span)
    }

    /// Native ruled loft through the sketch sections in the given order.
    pub fn try_loft(
        &self,
        sections: &[(Vec<[f64; 2]>, SketchPlane, f64)],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::loft(sections, span)
    }

    fn union_all(&self, items: Vec<SolidShape>, name: &str) -> SolidShape {
        self.try_boolean_union(items, name)
            .unwrap_or_else(|err| failed(name, "boolean union", err))
    }

    fn transformed_copies(
        &self,
        feature: &SolidShape,
        matrices: impl IntoIterator<Item = Mat4>,
    ) -> Result<Vec<SolidShape>, KernelError> {
        let native = occt_ffi::to_native(feature)?;
        matrices
            .into_iter()
            .map(|matrix| try_transform_solid(&native, matrix))
            .collect()
    }
}

/// Infallible trait methods cannot return the error. Record it and return an
/// empty solid, which never checks as watertight and cannot be exported.
fn failed(name: &str, operation: &str, err: impl std::fmt::Display) -> SolidShape {
    tracing::error!(
        component = "cad-kernel-occt",
        operation,
        part = name,
        "native OCCT {operation} failed: {err}"
    );
    SolidShape::empty(name)
}

fn is_empty_solid(shape: &SolidShape) -> bool {
    matches!(shape.payload, KernelPayload::Analytic)
        && matches!(shape.csg, CsgNode::Empty)
        && shape.faces.is_empty()
}

fn reject_mesh<'a>(items: impl IntoIterator<Item = &'a SolidShape>) -> Result<(), KernelError> {
    for item in items {
        match &item.payload {
            KernelPayload::TriMesh => return Err(KernelError::UnsupportedMixedBoolean),
            KernelPayload::Occt(handle) if handle.is_open_shell() => {
                return Err(KernelError::OpenShell);
            }
            _ => {}
        }
    }
    Ok(())
}

fn not_exact_report(shape: &SolidShape, issue: String) -> CheckReport {
    let mut report = AnalyticKernel::new().check_solid(shape);
    report.watertight = false;
    report.issues.push(issue);
    report
}

impl GeometryKernel for OcctKernel {
    fn serialize_solid_brep_bin(&self, solid: &SolidShape) -> Result<Option<Vec<u8>>, KernelError> {
        occt_ffi::serialize_solid_brep_bin(solid)
    }

    fn deserialize_solid_brep_bin(
        &self,
        bytes: &[u8],
        part_name: &str,
    ) -> Result<Option<SolidShape>, KernelError> {
        if !Self::is_available() {
            return Ok(None);
        }
        occt_ffi::deserialize_solid_brep_bin(bytes, part_name).map(Some)
    }

    fn purge_kernel_memory(&self) {
        occt_ffi::purge_kernel_memory();
    }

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

    fn backend_name(&self) -> &'static str {
        "occt"
    }

    fn kernel_metadata(&self) -> BRepKernelMetadata {
        crate::brep_kernel::occt_metadata()
    }

    fn supports_authoritative_delivery(&self) -> bool {
        crate::brep_kernel::loaded_occt_version().is_some()
    }

    fn as_sync_kernel(&self) -> Option<&(dyn GeometryKernel + Sync)> {
        // Evaluator workers do not inherit thread-local hooks. Keep cancellable node
        // evaluation on the calling thread; OCCT still parallelizes within an operation.
        if occt_ffi::has_cancel_context() {
            return None;
        }
        Some(self)
    }

    fn exact_import_cache_namespace(&self) -> Option<&'static str> {
        // Same native import path as AnalyticKernel.
        Some("cad-kernel-occt/default")
    }

    fn import_exact_file(
        &self,
        path: &std::path::Path,
        format: crate::OcctImportFormat,
        options: &crate::OcctImportOptions,
        component: Option<&str>,
        allow_open_shell: bool,
        span: Span,
    ) -> Result<(SolidShape, crate::OcctImportMetadata), KernelError> {
        crate::import_occt_file(path, format, options, component, allow_open_shell, span)
    }

    fn import_exact_brep_only(
        &self,
        bytes: &[u8],
        format: crate::OcctImportFormat,
        options: &crate::OcctImportOptions,
        component: Option<&str>,
        allow_open_shell: bool,
        span: Span,
    ) -> Result<(SolidShape, crate::OcctImportMetadata), KernelError> {
        crate::import_occt_bytes_brep_only(bytes, format, options, component, allow_open_shell, span)
    }

    fn import_exact_file_brep_only(
        &self,
        path: &std::path::Path,
        format: crate::OcctImportFormat,
        options: &crate::OcctImportOptions,
        component: Option<&str>,
        allow_open_shell: bool,
        span: Span,
    ) -> Result<(SolidShape, crate::OcctImportMetadata), KernelError> {
        crate::import_occt_file_brep_only(path, format, options, component, allow_open_shell, span)
    }

    fn make_box(&self, size: [f64; 3], origin: [f64; 3], span: Span) -> SolidShape {
        self.try_make_box(size, origin, span)
            .unwrap_or_else(|err| failed("box", "make_box", err))
    }

    fn make_cylinder(
        &self,
        diameter: f64,
        height: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        _exact_brep: bool,
        span: Span,
    ) -> SolidShape {
        // The native cylinder is always exact.
        self.try_make_cylinder(diameter, height, origin, axis, span)
            .unwrap_or_else(|err| failed("cylinder", "make_cylinder", err))
    }

    fn extrude(
        &self,
        plane: SketchPlane,
        polygon_2d: &[[f64; 2]],
        height: f64,
        symmetric: bool,
        span: Span,
    ) -> SolidShape {
        self.try_extrude(plane, polygon_2d, height, symmetric, span)
            .unwrap_or_else(|err| failed("extrude", "extrude", err))
    }

    fn revolve(
        &self,
        plane: SketchPlane,
        polygon_2d: &[[f64; 2]],
        axis: [f64; 3],
        angle_deg: f64,
        span: Span,
    ) -> SolidShape {
        self.try_revolve(plane, polygon_2d, axis, angle_deg, span)
            .unwrap_or_else(|err| failed("revolve", "revolve", err))
    }

    fn try_make_box(
        &self,
        size: [f64; 3],
        origin: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::make_box(size, origin, span)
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
        occt_ffi::make_cone_axis(d1, d2, height, origin, axis, span)
    }

    fn try_make_cylinder(
        &self,
        diameter: f64,
        height: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::make_cylinder(diameter, height, origin, axis, span)
    }

    fn try_extrude(
        &self,
        plane: SketchPlane,
        polygon_2d: &[[f64; 2]],
        height: f64,
        symmetric: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::extrude(plane, polygon_2d, height, symmetric, span)
    }

    fn try_extrude_profile(
        &self,
        plane: SketchPlane,
        offset_mm: f64,
        loops: &[ProfileLoop2D],
        height: f64,
        symmetric: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::extrude_profile(plane, offset_mm, loops, height, symmetric, span)
    }

    fn try_revolve(
        &self,
        plane: SketchPlane,
        polygon_2d: &[[f64; 2]],
        axis: [f64; 3],
        angle_deg: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::revolve(plane, polygon_2d, axis, angle_deg, span)
    }

    fn fillet(&self, shape: &SolidShape, radius: f64, span: Span) -> Result<SolidShape, String> {
        // Analytic `fillet` on a box rounds the plan-view corners and extrudes
        // the full height. `fillet_all` also rounds the top and bottom rims, so
        // a corner radius of half the plate thickness (a valid plan fillet)
        // collapses the side faces and OCCT rejects it.
        if let Some(edges) = axis_aligned_box_vertical_edges(shape) {
            let plan = shape.csg.bbox().size();
            let plan_min = plan[0].min(plan[1]);
            if plan_min > 0.0 && radius >= 0.5 * plan_min {
                return Err(format!(
                    "fillet radius {radius:.2} mm exceeds half of minimum edge-pair dimension ({:.2} mm)",
                    0.5 * plan_min
                ));
            }
            return occt_ffi::dress_up(shape, DressUpKind::Fillet, radius, Some(&edges), span)
                .map_err(|e| e.to_string());
        }
        occt_ffi::dress_up(shape, DressUpKind::Fillet, radius, None, span)
            .map_err(|e| e.to_string())
    }

    fn chamfer(&self, shape: &SolidShape, dist: f64, span: Span) -> Result<SolidShape, String> {
        occt_ffi::dress_up(shape, DressUpKind::Chamfer, dist, None, span).map_err(|e| e.to_string())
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
        let native_edges = resolve_native_edge_indices(shape, edge_indices)?;
        self.fillet_edges(shape, radius, &native_edges, span)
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
        let native_edges = resolve_native_edge_indices(shape, edge_indices)?;
        self.chamfer_edges(shape, distance, &native_edges, span)
            .map_err(Into::into)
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
        self.try_chamfer_edges_asymmetric_on_face(
            shape,
            d1,
            d2_or_angle_deg,
            is_distance_angle,
            edge_indices,
            None,
            span,
        )
    }

    fn try_chamfer_edges_asymmetric_on_face(
        &self,
        shape: &SolidShape,
        d1: f64,
        d2_or_angle_deg: f64,
        is_distance_angle: bool,
        edge_indices: &[usize],
        ref_face_normal: Option<[f64; 3]>,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        let native_edges = if edge_indices.is_empty() {
            None
        } else {
            Some(resolve_native_edge_indices(shape, edge_indices)?)
        };
        occt_ffi::chamfer_edges_asymmetric_on_face(
            shape,
            d1,
            d2_or_angle_deg,
            is_distance_angle,
            native_edges.as_deref(),
            ref_face_normal,
            span,
        )
    }

    fn shell(
        &self,
        shape: &SolidShape,
        thickness: f64,
        open_normals: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, String> {
        occt_ffi::shell_open_normals_directed(shape, thickness, open_normals, true, span)
            .map_err(|e| e.to_string())
    }

    fn try_shell_directed(
        &self,
        shape: &SolidShape,
        thickness: f64,
        open_normals: &[[f64; 3]],
        inward: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::shell_open_normals_directed(shape, thickness, open_normals, inward, span)
            .map_err(Into::into)
    }

    fn sweep(
        &self,
        profile_2d: &[[f64; 2]],
        path_3d: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, String> {
        self.try_sweep(profile_2d, path_3d, span)
            .map_err(|e| e.to_string())
    }

    fn sweep_curve_polygon(
        &self,
        profile_2d: &[[f64; 2]],
        spine: &SweepSpine3D,
        keep_normal: bool,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        self.try_sweep_curve_polygon(profile_2d, spine, keep_normal, span)
            .map_err(KernelError::from)
    }

    fn loft(
        &self,
        sections: &[(Vec<[f64; 2]>, SketchPlane, f64)],
        span: Span,
    ) -> Result<SolidShape, String> {
        self.try_loft(sections, span).map_err(|e| e.to_string())
    }

    fn mirror(&self, shape: &SolidShape, plane: SketchPlane, merge: bool) -> SolidShape {
        let mirrored = match self.transformed_copies(shape, [Mat4::reflect(plane)]) {
            Ok(mut copies) => copies.remove(0),
            Err(err) => return failed(&shape.part_name, "mirror", err),
        };
        if merge {
            self.union_all(vec![shape.clone(), mirrored], &shape.part_name)
        } else {
            mirrored
        }
    }

    fn hole_tapped(
        &self,
        spec: &str,
        depth: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, String> {
        let analytic = AnalyticKernel::new().hole_tapped(spec, depth, origin, axis, span)?;
        occt_ffi::to_native(&analytic).map_err(|e| e.to_string())
    }

    fn hole_simple(
        &self,
        diameter: f64,
        depth: f64,
        origin: [f64; 3],
        axis: [f64; 3],
        span: Span,
    ) -> SolidShape {
        self.try_make_cylinder(diameter, depth, origin, axis, span)
            .unwrap_or_else(|err| failed("hole", "hole_simple", err))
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
        let analytic = crate::brep_gen::make_counterbore_shape(
            d_through,
            d_cbore,
            depth_cbore,
            depth_through,
            origin,
            span,
        );
        let name = analytic.part_name.clone();
        occt_ffi::to_native(&analytic).unwrap_or_else(|err| failed(&name, "hole_counterbore", err))
    }

    fn array_linear(
        &self,
        feature: &SolidShape,
        axis: [f64; 3],
        count: usize,
        spacing: f64,
    ) -> SolidShape {
        let name = format!("{}_linear_array", feature.part_name);
        if count == 0 {
            return SolidShape::empty("empty_linear_array");
        }
        let matrices = (0..count).map(|i| {
            let d = i as f64 * spacing;
            Mat4::translate(axis[0] * d, axis[1] * d, axis[2] * d)
        });
        match self.transformed_copies(feature, matrices) {
            Ok(instances) => self.union_all(instances, &name),
            Err(err) => failed(&name, "array_linear", err),
        }
    }

    fn array_polar(
        &self,
        feature: &SolidShape,
        axis: [f64; 3],
        count: usize,
        radius: Option<f64>,
        start_angle_deg: f64,
    ) -> SolidShape {
        let name = format!("{}_polar_array", feature.part_name);
        if count == 0 {
            return SolidShape::empty("empty_polar_array");
        }
        let bbox = feature.csg.bbox();
        let cx = 0.5 * (bbox.min[0] + bbox.max[0]);
        let cy = 0.5 * (bbox.min[1] + bbox.max[1]);
        let radial = radius.filter(|_| cx.hypot(cy) < 1e-3);
        let matrices = (0..count).map(|i| {
            let angle_deg = start_angle_deg + (360.0 * i as f64) / (count as f64);
            let rotation = Mat4::rotate_axis(axis, angle_deg.to_radians());
            match radial {
                Some(r) => rotation.mul_mat(Mat4::translate(r, 0.0, 0.0)),
                None => rotation,
            }
        });
        match self.transformed_copies(feature, matrices) {
            Ok(instances) => self.union_all(instances, &name),
            Err(err) => failed(&name, "array_polar", err),
        }
    }

    fn boolean_union(&self, items: Vec<SolidShape>, name: &str) -> SolidShape {
        self.union_all(items, name)
    }

    fn boolean_subtract(&self, base: SolidShape, tools: Vec<SolidShape>) -> SolidShape {
        let name = base.part_name.clone();
        self.try_boolean_subtract(base, tools)
            .unwrap_or_else(|err| failed(&name, "boolean subtract", err))
    }

    fn try_boolean_union(
        &self,
        items: Vec<SolidShape>,
        name: &str,
    ) -> Result<SolidShape, KernelError> {
        reject_mesh(&items)?;
        Ok(occt_ffi::boolean_union(items, name)?)
    }

    fn try_boolean_subtract(
        &self,
        base: SolidShape,
        tools: Vec<SolidShape>,
    ) -> Result<SolidShape, KernelError> {
        reject_mesh(std::iter::once(&base).chain(&tools))?;
        // An empty operand is a failed upstream construction. Subtracting it
        // would hand back the unmodified base as if the cut had succeeded.
        if is_empty_solid(&base) {
            return Err(KernelError::OperationFailed(format!(
                "boolean subtract base `{}` is empty",
                base.part_name
            )));
        }
        if let Some(tool) = tools.iter().find(|tool| is_empty_solid(tool)) {
            return Err(KernelError::OperationFailed(format!(
                "boolean subtract tool `{}` is empty; refusing to return `{}` unchanged",
                tool.part_name, base.part_name
            )));
        }
        Ok(occt_ffi::boolean_subtract(base, tools)?)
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
        reject_mesh([&base, &tool])?;
        occt_ffi::boolean_intersect(base, tool)
    }

    fn try_make_sphere(
        &self,
        center_mm: [f64; 3],
        radius_mm: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::make_sphere(center_mm, radius_mm, span)
    }

    fn try_make_torus(
        &self,
        center_mm: [f64; 3],
        axis_dir: [f64; 3],
        major_r_mm: f64,
        minor_r_mm: f64,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::make_torus(center_mm, axis_dir, major_r_mm, minor_r_mm, span)
    }

    fn try_split_solid(
        &self,
        target: &SolidShape,
        tool: &SolidShape,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::split_solid(target, tool, span)
    }

    fn try_section_plane(
        &self,
        target: &SolidShape,
        origin_mm: [f64; 3],
        normal: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::section_plane(target, origin_mm, normal, span)
    }

    fn try_make_half_space(
        &self,
        origin_mm: [f64; 3],
        normal: [f64; 3],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::make_half_space(origin_mm, normal, span)
    }

    fn try_shell_faces(
        &self,
        target: &SolidShape,
        thickness_mm: f64,
        open_face_indices: &[u32],
        outward: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::shell_faces(target, thickness_mm, open_face_indices, outward, span)
    }

    fn try_variable_fillet_edges(
        &self,
        target: &SolidShape,
        edge_radii: &[(u32, f64, f64)],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::variable_fillet_edges(target, edge_radii, span)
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
        occt_ffi::revolve_profile(frame, segments, axis_origin_mm, axis_dir, angle_deg, span)
    }

    fn try_sweep_profile(
        &self,
        frame: ProfileFrame3D,
        segments: &[ProfileSegment2D],
        path_xyz: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::sweep_profile(frame, segments, path_xyz, span)
    }

    fn try_sweep_profile_loops(
        &self,
        frame: ProfileFrame3D,
        loops: &[ProfileLoop2D],
        path_xyz: &[[f64; 3]],
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::sweep_profile_loops(frame, loops, path_xyz, span)
    }

    fn try_sweep_curve_profile(
        &self,
        frame: ProfileFrame3D,
        segments: &[ProfileSegment2D],
        spine: &SweepSpine3D,
        keep_normal: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::sweep_curve_profile(frame, segments, spine, keep_normal, span)
    }

    fn try_sweep_curve_profile_loops(
        &self,
        frame: ProfileFrame3D,
        loops: &[ProfileLoop2D],
        spine: &SweepSpine3D,
        keep_normal: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::sweep_curve_profile_loops(frame, loops, spine, keep_normal, span)
    }

    fn try_loft_profiles(
        &self,
        frames: &[ProfileFrame3D],
        section_segments: &[Vec<ProfileSegment2D>],
        ruled: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::loft_profiles(frames, section_segments, ruled, span)
    }

    fn try_loft_profiles_loops(
        &self,
        frames: &[ProfileFrame3D],
        section_loops: &[Vec<ProfileLoop2D>],
        ruled: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::loft_profiles_loops(frames, section_loops, ruled, span)
    }

    fn try_sew_bspline_patches(
        &self,
        patches: &[QuadGridSurfaceSpec],
        sewing_tol_mm: f64,
        make_solid: bool,
        span: Span,
    ) -> Result<SolidShape, KernelOperationError> {
        occt_ffi::sew_bspline_patches(patches, sewing_tol_mm, make_solid, span)
    }

    fn measure_exact_distance_extrema(
        &self,
        shape_a: &SolidShape,
        shape_b: &SolidShape,
    ) -> Result<Option<ExactDistanceExtrema>, KernelOperationError> {
        occt_ffi::distance_extrema(shape_a, shape_b).map(Some)
    }

    fn last_operation_history(&self, result_shape: &SolidShape) -> Option<KernelFaceHistory> {
        occt_ffi::last_operation_history(result_shape)
    }

    fn try_draft_faces(
        &self,
        shape: &SolidShape,
        spec: &DraftFacesSpec,
        selected_faces: Option<&[usize]>,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        match selected_faces {
            Some(face_indices) => crate::draft_solid_selected_faces(shape, spec, face_indices, span),
            None => crate::draft_solid_faces(shape, spec, span),
        }
    }

    fn try_quad_grid_to_bspline(
        &self,
        spec: &QuadGridSurfaceSpec,
        span: Span,
    ) -> Result<SolidShape, KernelError> {
        crate::quad_grid_to_bspline_solid(spec, span)
    }

    fn check_solid(&self, shape: &SolidShape) -> CheckReport {
        match &shape.payload {
            // BRepCheck_Analyzer validity, closed manifold shells, positive
            // volume and exact topology counts from the native shape.
            KernelPayload::Occt(handle) => handle.report(shape),
            KernelPayload::Analytic if is_empty_solid(shape) => {
                AnalyticKernel::new().check_solid(shape)
            }
            KernelPayload::Analytic
                if shape.exact_brep && crate::is_liftable_exact_csg(&shape.csg) =>
            {
                match occt_ffi::to_native(shape) {
                    Ok(native) => match &native.payload {
                        KernelPayload::Occt(handle) => handle.report(&native),
                        _ => not_exact_report(
                            shape,
                            "exact construction produced no native B-Rep solid".into(),
                        ),
                    },
                    Err(err) => CheckReport {
                        watertight: false,
                        volume_mm3: 0.0,
                        surface_area_mm2: 0.0,
                        bbox_mm: shape.csg.bbox(),
                        face_count: 0,
                        edge_count: 0,
                        open_edge_count: 0,
                        issues: vec![format!("native B-Rep construction failed: {err}")],
                    },
                }
            }
            KernelPayload::Analytic if occt_ffi::is_native_group(&shape.csg) => {
                // An assembly groups independent native solids; check each one.
                occt_ffi::native_group_report(shape).unwrap_or_else(|err| {
                    not_exact_report(shape, format!("native assembly check failed: {err}"))
                })
            }
            KernelPayload::Analytic => not_exact_report(
                shape,
                "faceted approximation is not an exact native B-Rep solid".into(),
            ),
            // Mesh payloads are explicitly meshes; check their mesh topology.
            KernelPayload::TriMesh => AnalyticKernel::new().check_solid(shape),
        }
    }

    fn try_export_iges(
        &self,
        solid: &SolidShape,
        path: &std::path::Path,
    ) -> Result<(), KernelOperationError> {
        occt_ffi::export_iges(solid, path)
    }

    fn export_step(&self, shape: &SolidShape) -> Result<String, String> {
        match &shape.payload {
            KernelPayload::Occt(_) => crate::export_step_ap242(shape),
            // Assemblies of native solids are written as an XCAF assembly.
            KernelPayload::Analytic if occt_ffi::is_native_group(&shape.csg) => {
                crate::export_step_ap242(shape)
            }
            KernelPayload::Analytic
                if shape.exact_brep && crate::is_liftable_exact_csg(&shape.csg) =>
            {
                occt_ffi::export_native_step(shape).map_err(|e| e.to_string())
            }
            // Never fall back to the handwritten STEP writer.
            KernelPayload::Analytic => Err(
                "native STEP export requires exact B-Rep geometry; faceted approximations and \
                 assemblies with non-native members are not exported"
                    .into(),
            ),
            KernelPayload::TriMesh => Err(KernelError::UnsupportedMixedBoolean.to_string()),
        }
    }
}

/// Map `SolidShape::edges` preview indices to zero-based native OCCT `TopExp::MapShapes`
/// edge indices via 3-point incident-face matching, curve-kind compatibility, and uniqueness checks.
pub(crate) fn resolve_native_edge_indices(
    shape: &SolidShape,
    preview_edge_indices: &[usize],
) -> Result<Vec<usize>, KernelError> {
    use std::collections::BTreeSet;
    use crate::topology::{self, CurveKind};

    let KernelPayload::Occt(guard) = &shape.payload else {
        return Err(KernelError::OperationFailed(
            "local edge-indexed dress-up requires a native OCCT solid".into(),
        ));
    };
    let topo = topology::extract(guard)?;
    let mut native_edges = BTreeSet::new();
    for &preview_idx in preview_edge_indices {
        let preview = shape.edges.get(preview_idx).ok_or_else(|| {
            KernelError::OperationFailed(format!(
                "preview edge index {preview_idx} is out of range (edge count {})",
                shape.edges.len()
            ))
        })?;
        let point_count = preview.polyline.len() / 3;
        if point_count < 2 || preview.polyline.len() % 3 != 0 {
            return Err(KernelError::OperationFailed(format!(
                "preview edge {preview_idx} has fewer than two valid 3D points"
            )));
        }
        let pt = |k: usize| {
            [
                preview.polyline[k * 3],
                preview.polyline[k * 3 + 1],
                preview.polyline[k * 3 + 2],
            ]
        };
        let (p, mid, q) = if point_count >= 4 && dist_sq(pt(0), pt(point_count - 1)) <= 1e-8 {
            // Closed circular/elliptic seam edge: pick three distinct vertices around the loop.
            (pt(0), pt(point_count / 3), pt((2 * point_count) / 3))
        } else if point_count >= 3 {
            (pt(0), pt(point_count / 2), pt(point_count - 1))
        } else {
            let a = pt(0);
            let b = pt(1);
            let m = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1]), 0.5 * (a[2] + b[2])];
            (a, m, b)
        };
        let incident_faces = incident_occt_faces(shape, p, mid, q);
        if incident_faces.len() < 2 {
            return Err(KernelError::OperationFailed(format!(
                "preview edge {preview_idx} could not be mapped to two incident native B-Rep faces"
            )));
        }
        let is_straight = is_straight_polyline(&preview.polyline);
        let matches_face_set = |face_set: &BTreeSet<u32>| -> bool {
            if face_set.len() < 2 {
                return false;
            }
            if incident_faces.len() == 2 {
                *face_set == incident_faces
            } else {
                face_set.is_subset(&incident_faces)
            }
        };

        let mut all_matches = Vec::new();
        let mut kind_matches = Vec::new();
        for (native_idx, edge) in topo.edges.iter().enumerate() {
            if edge.is_degenerate {
                continue;
            }
            let face_set: BTreeSet<u32> = edge
                .face_uses
                .iter()
                .filter(|u| !u.is_seam)
                .map(|u| u.face_index)
                .collect();
            if !matches_face_set(&face_set) {
                continue;
            }
            all_matches.push(native_idx);
            let kind_ok = if is_straight {
                edge.curve_kind == CurveKind::Line
            } else {
                edge.curve_kind != CurveKind::Line
            };
            if kind_ok {
                kind_matches.push(native_idx);
            }
        }
        let selected = if !kind_matches.is_empty() {
            &kind_matches
        } else {
            &all_matches
        };
        if selected.is_empty() {
            return Err(KernelError::OperationFailed(format!(
                "preview edge {preview_idx} did not match any sharp native OCCT edge"
            )));
        }
        if selected.len() == 1 {
            native_edges.insert(selected[0]);
        } else {
            let mut scored: Vec<(f64, usize)> = selected
                .iter()
                .filter_map(|&idx| {
                    let geom = topo.edges[idx].geometry.as_ref()?;
                    let err = topology::edge_polyline_match_error(geom, &preview.polyline);
                    err.is_finite().then_some((err, idx))
                })
                .collect();
            scored.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let resolved = match scored.as_slice() {
                [(best_err, best_idx)] if *best_err <= 0.15 => Some(*best_idx),
                [(best_err, best_idx), (second_err, _), ..]
                    if *best_err <= 0.15 && *second_err > best_err * 2.0 + 1e-3 =>
                {
                    Some(*best_idx)
                }
                _ => None,
            };
            if let Some(best_idx) = resolved {
                native_edges.insert(best_idx);
            } else {
                return Err(KernelError::OperationFailed(format!(
                    "preview edge {preview_idx} ambiguously matched {} native OCCT edges",
                    selected.len()
                )));
            }
        }
    }
    Ok(native_edges.into_iter().collect())
}

fn incident_occt_faces(
    shape: &SolidShape,
    p: [f64; 3],
    mid: [f64; 3],
    q: [f64; 3],
) -> std::collections::BTreeSet<u32> {
    const ENDPOINT_TOL_SQ: f64 = 1e-8;
    const MID_TOL_SQ: f64 = 1e-6;
    let mut faces = std::collections::BTreeSet::new();
    for face in &shape.faces {
        let Some(face_idx) = face
            .face_id
            .strip_prefix("occt_face_")
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let mut has_p = false;
        let mut has_q = false;
        let mut has_mid_vertex = false;
        for chunk in face.vertices.chunks_exact(3) {
            let v = [chunk[0], chunk[1], chunk[2]];
            if !has_p && dist_sq(v, p) <= ENDPOINT_TOL_SQ {
                has_p = true;
            }
            if !has_q && dist_sq(v, q) <= ENDPOINT_TOL_SQ {
                has_q = true;
            }
            if !has_mid_vertex && dist_sq(v, mid) <= MID_TOL_SQ {
                has_mid_vertex = true;
            }
            if has_p && has_q && has_mid_vertex {
                break;
            }
        }
        if has_p && has_q && (has_mid_vertex || point_on_face_triangles(face, mid, MID_TOL_SQ)) {
            faces.insert(face_idx);
        }
    }
    faces
}

fn is_straight_polyline(polyline: &[f64]) -> bool {
    let n = polyline.len() / 3;
    if n <= 2 {
        return true;
    }
    let a = [polyline[0], polyline[1], polyline[2]];
    let b = [
        polyline[(n - 1) * 3],
        polyline[(n - 1) * 3 + 1],
        polyline[(n - 1) * 3 + 2],
    ];
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ab_len_sq = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
    if ab_len_sq <= 1e-8 {
        return false;
    }
    for k in 1..(n - 1) {
        let pt = [polyline[k * 3], polyline[k * 3 + 1], polyline[k * 3 + 2]];
        let ap = [pt[0] - a[0], pt[1] - a[1], pt[2] - a[2]];
        let cross = [
            ap[1] * ab[2] - ap[2] * ab[1],
            ap[2] * ab[0] - ap[0] * ab[2],
            ap[0] * ab[1] - ap[1] * ab[0],
        ];
        let perp_sq = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]) / ab_len_sq;
        if perp_sq > 1e-4 {
            return false;
        }
    }
    true
}

fn point_on_face_triangles(face: &crate::BRepFace, point: [f64; 3], tol_sq: f64) -> bool {
    let verts = &face.vertices;
    for tri in face.indices.chunks_exact(3) {
        let i0 = tri[0] as usize * 3;
        let i1 = tri[1] as usize * 3;
        let i2 = tri[2] as usize * 3;
        if i0 + 2 >= verts.len() || i1 + 2 >= verts.len() || i2 + 2 >= verts.len() {
            continue;
        }
        let a = [verts[i0], verts[i0 + 1], verts[i0 + 2]];
        let b = [verts[i1], verts[i1 + 1], verts[i1 + 2]];
        let c = [verts[i2], verts[i2 + 1], verts[i2 + 2]];
        if point_triangle_dist_sq(point, a, b, c) <= tol_sq {
            return true;
        }
    }
    false
}

pub(super) fn point_triangle_dist_sq(p: [f64; 3], a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> f64 {
    cad_math::distance::point_triangle_dist_sq_3d(p, a, b, c)
}

fn dist_sq(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

/// Four vertical edges of an axis-aligned box, in native `MapShapes` order.
///
/// Returns `None` for every other solid so general fillets still use every
/// sharp edge. Face ids `occt_face_<index>` match `topology::extract`.
fn axis_aligned_box_vertical_edges(shape: &SolidShape) -> Option<Vec<usize>> {
    use crate::SurfaceType;
    use crate::topology::{self, CurveKind};

    let KernelPayload::Occt(guard) = &shape.payload else {
        return None;
    };
    if shape.faces.len() != 6 {
        return None;
    }
    let mut axis_of_face = [None; 6];
    let mut covered = [false; 6];
    for face in &shape.faces {
        if face.surface_type != SurfaceType::Plane {
            return None;
        }
        let axis = dominant_axis(face.normal_hint)?;
        let index: usize = face.face_id.rsplit('_').next()?.parse().ok()?;
        if index >= 6 || axis_of_face[index].is_some() {
            return None;
        }
        let slot = axis * 2 + usize::from(face.normal_hint[axis] < 0.0);
        if covered[slot] {
            return None;
        }
        covered[slot] = true;
        axis_of_face[index] = Some(axis);
    }
    if covered.iter().any(|slot| !slot) {
        return None;
    }
    let topo = topology::extract(guard).ok()?;
    if topo.faces.len() != 6 || topo.edges.len() != 12 {
        return None;
    }
    let mut vertical = Vec::with_capacity(4);
    for (index, edge) in topo.edges.iter().enumerate() {
        if edge.is_degenerate || edge.curve_kind != CurveKind::Line || edge.face_uses.len() != 2 {
            return None;
        }
        let a = axis_of_face
            .get(edge.face_uses[0].face_index as usize)?
            .as_ref()?;
        let b = axis_of_face
            .get(edge.face_uses[1].face_index as usize)?
            .as_ref()?;
        if *a != 2 && *b != 2 && a != b {
            vertical.push(index);
        }
    }
    (vertical.len() == 4).then_some(vertical)
}

fn dominant_axis(normal: [f64; 3]) -> Option<usize> {
    let mut axis = 0;
    for index in 1..3 {
        if normal[index].abs() > normal[axis].abs() {
            axis = index;
        }
    }
    if normal[axis].abs() < 1.0 - 1e-6 {
        return None;
    }
    if (0..3).any(|index| index != axis && normal[index].abs() > 1e-6) {
        return None;
    }
    Some(axis)
}
