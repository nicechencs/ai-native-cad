//! Exact face and edge incidence from a native OCCT handle.

use crate::{KernelError, OcctShapeGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceKind {
    Plane,
    Cylinder,
    Cone,
    Sphere,
    Torus,
    BSpline,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurveKind {
    Line,
    Circle,
    Ellipse,
    BSpline,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaceUse {
    pub face_index: u32,
    pub is_seam: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeGeometry {
    pub start_mm: [f64; 3],
    pub mid_mm: [f64; 3],
    pub end_mm: [f64; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub curve_kind: CurveKind,
    pub is_degenerate: bool,
    pub face_uses: Vec<FaceUse>,
    pub geometry: Option<EdgeGeometry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExactTopology {
    pub faces: Vec<SurfaceKind>,
    pub edges: Vec<Edge>,
}

#[repr(C)]
struct RawUse {
    face_index: u32,
    is_seam: i32,
}

#[repr(C)]
struct RawEdge {
    curve_kind: i32,
    is_degenerate: i32,
    use_offset: u32,
    use_count: u32,
    has_geometry: i32,
    _reserved: i32,
    start_mm: [f64; 3],
    mid_mm: [f64; 3],
    end_mm: [f64; 3],
}

#[derive(Default)]
#[repr(C)]
struct RawResult {
    face_surface_kinds: *const i32,
    edges: *const RawEdge,
    uses: *const RawUse,
    face_count: u32,
    edge_count: u32,
    use_count: u32,
    storage: *mut std::ffi::c_void,
}

unsafe extern "C" {
    fn occt_bridge_extract_topology(handle: u64, out: *mut RawResult) -> i32;
    fn occt_bridge_free_topology(result: *mut RawResult);
}

impl Drop for RawResult {
    fn drop(&mut self) {
        unsafe { occt_bridge_free_topology(self) };
    }
}

fn invalid() -> KernelError {
    KernelError::OperationFailed("OCCT: invalid exact topology output".into())
}

// Safety: for a nonempty slice the native buffer must have `count` initialized
// elements and remain live for the duration of the borrow of `owner`.
unsafe fn native_slice<T>(
    _owner: &RawResult,
    data: *const T,
    count: u32,
) -> Result<&[T], KernelError> {
    let count = count as usize;
    if count == 0 {
        return Ok(&[]);
    }
    if data.is_null() || !data.is_aligned() || count > isize::MAX as usize / size_of::<T>() {
        return Err(invalid());
    }
    Ok(unsafe { std::slice::from_raw_parts(data, count) })
}

fn flag(value: i32) -> Result<bool, KernelError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(invalid()),
    }
}

/// Reads the shape's original B-Rep, without consulting its preview mesh.
/// Vector indices are shape-local IDs; face indices correspond to the native
/// mesh descriptors (`occt_face_<index>`) for the same shape.
pub fn extract(handle: &OcctShapeGuard) -> Result<ExactTopology, KernelError> {
    extract_from_handle(handle.raw_handle())
}

pub fn extract_from_handle(raw_handle: u64) -> Result<ExactTopology, KernelError> {
    let mut raw = RawResult::default();
    match unsafe { occt_bridge_extract_topology(raw_handle, &mut raw) } {
        0 => (),
        -4 => return Err(KernelError::BackendUnavailable),
        status => {
            return Err(KernelError::OperationFailed(format!(
                "OCCT: exact topology extraction failed ({status})"
            )));
        }
    }
    if raw.storage.is_null() {
        return Err(invalid());
    }
    // The buffers are owned by `raw` until Drop. No borrowed data is returned.
    let faces = unsafe { native_slice(&raw, raw.face_surface_kinds, raw.face_count) }?;
    let edges = unsafe { native_slice(&raw, raw.edges, raw.edge_count) }?;
    let uses = unsafe { native_slice(&raw, raw.uses, raw.use_count) }?;
    let faces = faces
        .iter()
        .map(|kind| {
            Ok(match kind {
                0 => SurfaceKind::Plane,
                1 => SurfaceKind::Cylinder,
                2 => SurfaceKind::Cone,
                3 => SurfaceKind::Sphere,
                4 => SurfaceKind::Torus,
                5 => SurfaceKind::BSpline,
                6 => SurfaceKind::Other,
                _ => return Err(invalid()),
            })
        })
        .collect::<Result<_, _>>()?;
    let mut next = 0usize;
    let mut owned_edges = Vec::with_capacity(edges.len());
    for edge in edges {
        let end = next
            .checked_add(edge.use_count as usize)
            .ok_or_else(invalid)?;
        if edge.use_offset as usize != next {
            return Err(invalid());
        }
        let face_uses = uses.get(next..end).ok_or_else(invalid)?;
        if face_uses
            .windows(2)
            .any(|w| w[0].face_index >= w[1].face_index)
        {
            return Err(invalid());
        }
        let face_uses = face_uses
            .iter()
            .map(|face_use| {
                if face_use.face_index >= raw.face_count {
                    return Err(invalid());
                }
                Ok(FaceUse {
                    face_index: face_use.face_index,
                    is_seam: flag(face_use.is_seam)?,
                })
            })
            .collect::<Result<_, _>>()?;
        let has_geometry = flag(edge.has_geometry)?;
        let geometry = if has_geometry {
            let finite = |p: &[f64; 3]| p.iter().all(|v| v.is_finite());
            if !finite(&edge.start_mm) || !finite(&edge.mid_mm) || !finite(&edge.end_mm) {
                return Err(invalid());
            }
            Some(EdgeGeometry {
                start_mm: edge.start_mm,
                mid_mm: edge.mid_mm,
                end_mm: edge.end_mm,
            })
        } else {
            None
        };
        owned_edges.push(Edge {
            curve_kind: match edge.curve_kind {
                0 => CurveKind::Line,
                1 => CurveKind::Circle,
                2 => CurveKind::Ellipse,
                3 => CurveKind::BSpline,
                4 => CurveKind::Other,
                _ => return Err(invalid()),
            },
            is_degenerate: flag(edge.is_degenerate)?,
            face_uses,
            geometry,
        });
        next = end;
    }
    if next != uses.len() {
        return Err(invalid());
    }
    Ok(ExactTopology {
        faces,
        edges: owned_edges,
    })
}

pub(crate) fn point_segment_dist(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
    let ab_len_sq = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
    let t = if ab_len_sq <= 1e-18 {
        0.0
    } else {
        ((ap[0] * ab[0] + ap[1] * ab[1] + ap[2] * ab[2]) / ab_len_sq).clamp(0.0, 1.0)
    };
    let dx = p[0] - (a[0] + t * ab[0]);
    let dy = p[1] - (a[1] + t * ab[1]);
    let dz = p[2] - (a[2] + t * ab[2]);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn point_to_polyline_dist(pt: [f64; 3], polyline: &[f64]) -> f64 {
    let n = polyline.len() / 3;
    if n == 0 {
        return f64::INFINITY;
    }
    if n == 1 {
        let a = [polyline[0], polyline[1], polyline[2]];
        return point_segment_dist(pt, a, a);
    }
    let mut best = f64::INFINITY;
    for k in 0..(n - 1) {
        let a = [polyline[k * 3], polyline[k * 3 + 1], polyline[k * 3 + 2]];
        let b = [
            polyline[(k + 1) * 3],
            polyline[(k + 1) * 3 + 1],
            polyline[(k + 1) * 3 + 2],
        ];
        best = best.min(point_segment_dist(pt, a, b));
    }
    best
}

/// Hausdorff-like discrepancy (in mm) between a native edge's 3-sample curve
/// geometry `(start_mm, mid_mm, end_mm)` and a triangulated preview polyline.
pub(crate) fn edge_polyline_match_error(geom: &EdgeGeometry, polyline: &[f64]) -> f64 {
    let n = polyline.len() / 3;
    if n < 2 {
        return f64::INFINITY;
    }
    let mid_err = point_to_polyline_dist(geom.mid_mm, polyline);
    let closed_geom = point_segment_dist(geom.start_mm, geom.end_mm, geom.end_mm) <= 1e-4;
    if closed_geom {
        return point_to_polyline_dist(geom.start_mm, polyline).max(mid_err);
    }
    let p0 = [polyline[0], polyline[1], polyline[2]];
    let p1 = [
        polyline[(n - 1) * 3],
        polyline[(n - 1) * 3 + 1],
        polyline[(n - 1) * 3 + 2],
    ];
    let dist = |u: [f64; 3], v: [f64; 3]| point_segment_dist(u, v, v);
    let fwd = dist(p0, geom.start_mm).max(dist(p1, geom.end_mm));
    let rev = dist(p0, geom.end_mm).max(dist(p1, geom.start_mm));
    fwd.min(rev).max(mid_err)
}
