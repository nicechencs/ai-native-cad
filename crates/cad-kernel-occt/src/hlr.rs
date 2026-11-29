use crate::{KernelError, KernelPayload, SolidShape};

#[cfg(feature = "occt-ffi")]
fn project_native<T>(
    shape: &SolidShape,
    project: impl FnOnce(&crate::OcctShapeGuard) -> Result<T, KernelError>,
) -> Result<Option<T>, KernelError> {
    if let KernelPayload::Occt(handle) = &shape.payload {
        return project(handle).map(Some);
    }
    let Some(members) = crate::occt_ffi::native_group_ids(&shape.csg)? else {
        return Ok(None);
    };
    if members.is_empty() {
        return Ok(None);
    }
    let compound = crate::occt_ffi::make_compound(&members)?;
    project(&compound).map(Some)
}

/// Projected curves in millimetres. Visibility is exact B-Rep HLR; the
/// resulting visible and hidden curve intervals are sampled for vector export.
#[derive(Debug, Default, PartialEq)]
pub struct HlrProjection {
    pub visible: Vec<Vec<[f64; 2]>>,
    pub hidden: Vec<Vec<[f64; 2]>>,
}

/// Computes an orthographic projection for a native B-Rep or native assembly.
/// Shapes without native geometry return `Ok(None)`.
/// `toward_eye` and `view_x` specify the camera's +Z and +X directions.
pub fn compute_hlr(
    shape: &SolidShape,
    toward_eye: [f64; 3],
    view_x: [f64; 3],
    deflection_mm: f64,
) -> Result<Option<HlrProjection>, KernelError> {
    #[cfg(feature = "occt-ffi")]
    {
        project_native(shape, |handle| {
            crate::occt_ffi::compute_hlr(handle, toward_eye, view_x, deflection_mm)
        })
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (toward_eye, view_x, deflection_mm);
        match &shape.payload {
            KernelPayload::Occt(_) => Err(KernelError::BackendUnavailable),
            _ => Ok(None),
        }
    }
}

/// A closed section contour. The final point connects back to the first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SectionHatchLoop {
    pub points: Vec<[f64; 2]>,
    /// Zero-based index of the sectioned body.
    pub body_index: usize,
    pub is_hole: bool,
}

/// Section curves and hatch contours in millimetres relative to the section origin.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SectionHlrProjection {
    pub visible: Vec<Vec<[f64; 2]>>,
    pub hidden: Vec<Vec<[f64; 2]>>,
    pub hatch_loops: Vec<SectionHatchLoop>,
}

/// Projects a native B-Rep section. The plane normal points toward the eye,
/// and it and `view_x` must be perpendicular unit vectors. Set `section_only`
/// to skip the visible and hidden curves. Non-native shapes return `Ok(None)`.
pub fn compute_section_hlr(
    shape: &SolidShape,
    plane_origin_mm: [f64; 3],
    plane_normal: [f64; 3],
    view_x: [f64; 3],
    deflection_mm: f64,
    section_only: bool,
) -> Result<Option<SectionHlrProjection>, KernelError> {
    #[cfg(feature = "occt-ffi")]
    {
        project_native(shape, |handle| {
            crate::occt_ffi::compute_section_hlr(
                handle,
                plane_origin_mm,
                plane_normal,
                view_x,
                deflection_mm,
                section_only,
            )
        })
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (
            plane_origin_mm,
            plane_normal,
            view_x,
            deflection_mm,
            section_only,
        );
        match &shape.payload {
            KernelPayload::Occt(_) => Err(KernelError::BackendUnavailable),
            _ => Ok(None),
        }
    }
}
