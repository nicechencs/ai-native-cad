//! Unit-direction lines, oriented planes, and least-squares rigid fitting.

use crate::{
    Mat3, Mat4, SpatialError, add3, cross3, dist3, dot3, finite3, norm_sq3, norm3, normalize3,
    orthonormal_basis, scale3, sub3, tolerance::ZERO_LENGTH_EPSILON_MM,
};

const PARALLEL_TOLERANCE: f64 = 1e-12;

/// An oriented plane with a unit normal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plane3D {
    pub origin: [f64; 3],
    pub normal: [f64; 3],
}

impl Plane3D {
    pub fn from_origin_normal(origin: [f64; 3], normal: [f64; 3]) -> Result<Self, SpatialError> {
        if !finite3(origin) {
            return Err(SpatialError::NonFiniteNumber);
        }
        Ok(Self {
            origin,
            normal: normalize3(normal)?,
        })
    }

    /// Points in counterclockwise order determine the positive normal.
    pub fn from_three_points(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Result<Self, SpatialError> {
        let edge = |point| normalize3(sub3(point, a)).map_err(collinear_if_zero);
        let normal = normalize3(cross3(edge(b)?, edge(c)?)).map_err(collinear_if_zero)?;
        Ok(Self { origin: a, normal })
    }

    pub fn signed_distance(&self, point: [f64; 3]) -> f64 {
        dot3(sub3(point, self.origin), self.normal)
    }

    pub fn project_point(&self, point: [f64; 3]) -> [f64; 3] {
        sub3(point, scale3(self.normal, self.signed_distance(point)))
    }

    pub fn reflect_point(&self, point: [f64; 3]) -> [f64; 3] {
        sub3(
            point,
            scale3(self.normal, 2.0 * self.signed_distance(point)),
        )
    }

    pub fn reflection_matrix(&self) -> Mat4 {
        Mat4::reflection(
            self.normal,
            scale3(self.normal, 2.0 * dot3(self.origin, self.normal)),
        )
    }

    /// Return the unique intersection. Parallel or contained lines yield `None`.
    pub fn intersect_line(&self, line: Line3D) -> Option<[f64; 3]> {
        let denominator = dot3(self.normal, line.direction);
        if denominator.abs() <= PARALLEL_TOLERANCE {
            return None;
        }
        let point = line.point_at(-self.signed_distance(line.origin) / denominator);
        finite3(point).then_some(point)
    }

    /// Return the unique intersection line. Parallel or coincident planes yield `None`.
    pub fn intersect_plane(&self, other: Self) -> Option<Line3D> {
        let cross = cross3(self.normal, other.normal);
        let sin = norm3(cross);
        if sin <= PARALLEL_TOLERANCE {
            return None;
        }
        let direction = cross.map(|v| v / sin);
        let offset = -other.signed_distance(self.origin);
        let origin = add3(
            self.origin,
            scale3(cross3(direction, self.normal), offset / sin),
        );
        (finite3(origin) && finite3(direction)).then_some(Line3D { origin, direction })
    }
}

fn collinear_if_zero(err: SpatialError) -> SpatialError {
    match err {
        SpatialError::ZeroLengthVector => SpatialError::CollinearPoints,
        _ => err,
    }
}

/// An infinite line with a unit direction, so its parameter is in millimetres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line3D {
    pub origin: [f64; 3],
    pub direction: [f64; 3],
}

impl Line3D {
    pub fn from_origin_dir(origin: [f64; 3], direction: [f64; 3]) -> Result<Self, SpatialError> {
        if !finite3(origin) {
            return Err(SpatialError::NonFiniteNumber);
        }
        Ok(Self {
            origin,
            direction: normalize3(direction)?,
        })
    }

    pub fn from_two_points(a: [f64; 3], b: [f64; 3]) -> Result<Self, SpatialError> {
        Self::from_origin_dir(a, sub3(b, a))
    }

    pub fn point_at(&self, t: f64) -> [f64; 3] {
        add3(self.origin, scale3(self.direction, t))
    }

    pub fn project_point(&self, point: [f64; 3]) -> [f64; 3] {
        self.point_at(dot3(sub3(point, self.origin), self.direction))
    }

    pub fn distance_to_point(&self, point: [f64; 3]) -> f64 {
        norm3(cross3(sub3(point, self.origin), self.direction))
    }

    /// For parallel lines, choose the point at `param_a = 0` and its projection onto `other`.
    pub fn closest_points_between_lines(&self, other: Self) -> LineClosestPoints {
        let delta = sub3(other.origin, self.origin);
        let cross = cross3(self.direction, other.direction);
        let denominator = norm_sq3(cross);
        let parallel = denominator <= PARALLEL_TOLERANCE * PARALLEL_TOLERANCE;
        let (param_a, param_b) = if parallel {
            (0.0, -dot3(delta, other.direction))
        } else {
            (
                dot3(cross3(delta, other.direction), cross) / denominator,
                dot3(cross3(delta, self.direction), cross) / denominator,
            )
        };
        let point_a = self.point_at(param_a);
        let point_b = other.point_at(param_b);
        LineClosestPoints {
            point_a,
            point_b,
            param_a,
            param_b,
            distance: dist3(point_a, point_b),
            parallel,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineClosestPoints {
    pub point_a: [f64; 3],
    pub point_b: [f64; 3],
    pub param_a: f64,
    pub param_b: f64,
    pub distance: f64,
    pub parallel: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RigidFitResult {
    pub transform: Mat4,
    pub rotation: Mat3,
    pub translation: [f64; 3],
    pub rms_error_mm: f64,
}

/// Fit the proper rotation and translation that map paired source points to
/// destination points with minimum squared error. Planar point sets are supported.
pub fn align_point_sets_rigid(
    src: &[[f64; 3]],
    dst: &[[f64; 3]],
) -> Result<RigidFitResult, SpatialError> {
    if src.len() != dst.len() || src.len() < 3 {
        return Err(SpatialError::InsufficientPoints);
    }
    if !src.iter().chain(dst).copied().all(finite3) {
        return Err(SpatialError::NonFiniteNumber);
    }
    let (src_center, a) = centered_points(src)?;
    let (dst_center, b) = centered_points(dst)?;
    let mut covariance = [[0.0; 3]; 3];
    for (a, b) in a.into_iter().zip(b) {
        for (column, a) in covariance.iter_mut().zip(a) {
            *column = add3(*column, scale3(b, a));
        }
    }
    let rotation = kabsch_rotation(covariance)?;
    let translation = sub3(dst_center, rotation.mul_vec(src_center));
    let transform = Mat4::from_rotation_translation(rotation, translation);
    let sqrt_count = (src.len() as f64).sqrt();
    let rms_error_mm = src.iter().zip(dst).fold(0.0_f64, |rms, (&a, &b)| {
        rms.hypot(dist3(transform.transform_point(a), b) / sqrt_count)
    });
    if !finite3(translation) || !rms_error_mm.is_finite() {
        return Err(SpatialError::NonFiniteNumber);
    }
    Ok(RigidFitResult {
        transform,
        rotation,
        translation,
        rms_error_mm,
    })
}

// Compute the centroid relative to an input point to retain precision when
// the point cloud is far from the world origin. Scale each cloud by a single
// scalar so the covariance does not depend on the units or extent of the data.
fn centered_points(points: &[[f64; 3]]) -> Result<([f64; 3], Vec<[f64; 3]>), SpatialError> {
    let anchor = points[0];
    let weight = 1.0 / points.len() as f64;
    let center_offset = points.iter().fold([0.0; 3], |sum, &p| {
        add3(sum, scale3(sub3(p, anchor), weight))
    });
    let center = add3(anchor, center_offset);
    if !finite3(center) {
        return Err(SpatialError::NonFiniteNumber);
    }
    let mut centered: Vec<_> = points
        .iter()
        .map(|&p| sub3(sub3(p, anchor), center_offset))
        .collect();
    let scale = centered
        .iter()
        .flatten()
        .copied()
        .map(f64::abs)
        .fold(0.0, f64::max);
    if !scale.is_finite() {
        return Err(SpatialError::NonFiniteNumber);
    }
    if scale == 0.0 {
        return Err(SpatialError::CollinearPoints);
    }
    for point in &mut centered {
        *point = point.map(|v| v / scale);
    }
    let axis = centered
        .iter()
        .copied()
        .max_by(|&a, &b| norm_sq3(a).total_cmp(&norm_sq3(b)))
        .expect("at least three points");
    let unit = normalize3(axis)?;
    if !centered
        .iter()
        .any(|&v| norm3(cross3(unit, v)) > ZERO_LENGTH_EPSILON_MM / scale)
    {
        return Err(SpatialError::CollinearPoints);
    }
    Ok((center, centered))
}

// One-sided Jacobi SVD of H = dst * src^T. Rotating each pair of columns
// diagonalizes their 2x2 Gram block while accumulating the right singular
// vectors. This avoids explicitly squaring H and losing small singular values.
fn kabsch_rotation(mut cols: [[f64; 3]; 3]) -> Result<Mat3, SpatialError> {
    let mut right = Mat3::identity().m;
    for _ in 0..32 {
        let mut changed = false;
        for (i, j) in [(0, 1), (0, 2), (1, 2)] {
            let a = norm_sq3(cols[i]);
            let b = norm_sq3(cols[j]);
            let cross = dot3(cols[i], cols[j]);
            if cross.abs() <= 4.0 * f64::EPSILON * a.sqrt() * b.sqrt() {
                continue;
            }
            let tau = (b - a) / (2.0 * cross);
            let tan = tau.signum() / (tau.abs() + tau.hypot(1.0));
            let cos = 1.0 / tan.hypot(1.0);
            let sin = cos * tan;
            for pair in [&mut cols, &mut right] {
                let (u, v) = (pair[i], pair[j]);
                pair[i] = sub3(scale3(u, cos), scale3(v, sin));
                pair[j] = add3(scale3(u, sin), scale3(v, cos));
            }
            changed = true;
        }
        if !changed {
            break;
        }
    }
    let lengths = cols.map(norm3);
    let mut order = [0, 1, 2];
    order.sort_by(|&i, &j| lengths[j].total_cmp(&lengths[i]));
    let [i, j, _] = order;
    if lengths[i] == 0.0 {
        // The covariance is zero. Every rotation has the same objective.
        return Ok(Mat3::identity());
    }
    let u = cols[i].map(|v| v / lengths[i]);
    let (u2, v2) = if lengths[j] <= 4.0 * f64::EPSILON * lengths[i] {
        // Only one rotation axis is constrained by the covariance.
        (orthonormal_basis(u)?.0, orthonormal_basis(right[i])?.0)
    } else {
        (cols[j].map(|v| v / lengths[j]), right[j])
    };
    // Complete both bases with a cross product. For full rank this applies
    // the Kabsch determinant correction on the smallest singular direction.
    let dst_basis = Mat3::from_cols([u, u2, cross3(u, u2)]).orthonormalize()?;
    let src_basis = Mat3::from_cols([right[i], v2, cross3(right[i], v2)]).orthonormalize()?;
    Ok(dst_basis.mul_mat(src_basis.transpose()))
}

/// Eigen-decomposition of a real symmetric 3x3 matrix.
///
/// Eigenvalues are sorted in descending order (`values[0] >= values[1] >= values[2]`),
/// and `vectors` columns form a deterministic right-handed orthonormal eigenbasis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SymmetricEigen3 {
    pub values: [f64; 3],
    pub vectors: Mat3,
}

/// Computes eigenvalues and eigenvectors of a real symmetric 3x3 matrix using
/// scale-normalized cyclic Jacobi rotations.
pub fn symmetric_eigen_3x3(matrix: [[f64; 3]; 3]) -> Result<SymmetricEigen3, SpatialError> {
    if !matrix.into_iter().all(finite3) {
        return Err(SpatialError::NonFiniteNumber);
    }
    let sym = [
        [
            matrix[0][0],
            0.5 * (matrix[0][1] + matrix[1][0]),
            0.5 * (matrix[0][2] + matrix[2][0]),
        ],
        [
            0.5 * (matrix[0][1] + matrix[1][0]),
            matrix[1][1],
            0.5 * (matrix[1][2] + matrix[2][1]),
        ],
        [
            0.5 * (matrix[0][2] + matrix[2][0]),
            0.5 * (matrix[1][2] + matrix[2][1]),
            matrix[2][2],
        ],
    ];
    let scale = sym
        .into_iter()
        .flatten()
        .map(f64::abs)
        .fold(0.0_f64, f64::max);
    if !scale.is_finite() {
        return Err(SpatialError::NonFiniteNumber);
    }
    if scale == 0.0 {
        return Ok(SymmetricEigen3 {
            values: [0.0; 3],
            vectors: Mat3::identity(),
        });
    }

    let mut a = sym.map(|row| row.map(|v| v / scale));
    let mut v = Mat3::identity().m;

    for _ in 0..50 {
        let mut converged = true;
        for (p, q) in [(0usize, 1usize), (0, 2), (1, 2)] {
            let apq = a[p][q];
            if apq.abs() <= 1e-15 {
                continue;
            }
            converged = false;
            let tau = (a[q][q] - a[p][p]) / (2.0 * apq);
            let t = if tau >= 0.0 {
                1.0 / (tau + (1.0 + tau * tau).sqrt())
            } else {
                -1.0 / (-tau + (1.0 + tau * tau).sqrt())
            };
            let c = 1.0 / (1.0 + t * t).sqrt();
            let s = t * c;

            let app = a[p][p];
            let aqq = a[q][q];
            a[p][p] = app - t * apq;
            a[q][q] = aqq + t * apq;
            a[p][q] = 0.0;
            a[q][p] = 0.0;

            for r in 0..3 {
                if r != p && r != q {
                    let arp = a[r][p];
                    let arq = a[r][q];
                    a[r][p] = c * arp - s * arq;
                    a[p][r] = a[r][p];
                    a[r][q] = s * arp + c * arq;
                    a[q][r] = a[r][q];
                }
                let vrp = v[r][p];
                let vrq = v[r][q];
                v[r][p] = c * vrp - s * vrq;
                v[r][q] = s * vrp + c * vrq;
            }
        }
        if converged {
            break;
        }
    }

    let raw_vals = [a[0][0] * scale, a[1][1] * scale, a[2][2] * scale];
    let raw_cols = [
        [v[0][0], v[1][0], v[2][0]],
        [v[0][1], v[1][1], v[2][1]],
        [v[0][2], v[1][2], v[2][2]],
    ];
    let mut order = [0usize, 1, 2];
    order.sort_by(|&i, &j| raw_vals[j].total_cmp(&raw_vals[i]).then_with(|| i.cmp(&j)));

    let values = [
        raw_vals[order[0]],
        raw_vals[order[1]],
        raw_vals[order[2]],
    ];
    let v0 = canonicalize_sign(normalize3(raw_cols[order[0]])?);
    let v1 = canonicalize_sign(normalize3(raw_cols[order[1]])?);
    let v2 = cross3(v0, v1);
    let vectors = Mat3::from_cols([v0, v1, v2]).orthonormalize()?;

    Ok(SymmetricEigen3 { values, vectors })
}

fn canonicalize_sign(v: [f64; 3]) -> [f64; 3] {
    let mut max_idx = 0usize;
    let mut max_abs = v[0].abs();
    for (idx, &comp) in v.iter().enumerate().skip(1) {
        if comp.abs() > max_abs + 1e-12 {
            max_abs = comp.abs();
            max_idx = idx;
        }
    }
    if v[max_idx] < 0.0 {
        scale3(v, -1.0)
    } else {
        v
    }
}
