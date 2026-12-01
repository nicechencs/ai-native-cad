//! Unified 2D/3D B-Spline interpolation, evaluation, derivatives, arc-length,
//! and Rotation Minimizing Frame (RMF) computation.

use crate::{
    CoordFrame3D, SpatialError, add3, cross3, dist3, dot3, finite3, norm3, normalize3, scale3,
    sub3, tolerance::LINEAR_TOLERANCE_MM,
};

const DEFAULT_SAMPLES_PER_SPAN: usize = 16;
const MIN_SAMPLES_PER_SPAN: usize = 4;
const MAX_SAMPLES_PER_SPAN: usize = 64;
const PIVOT_ZERO_EPS: f64 = 1.0e-14;

/// 5-point Gauss-Legendre quadrature nodes and weights on `[0.0, 1.0]`.
const GL5_NODES: [f64; 5] = [
    0.046_910_077_030_668_004,
    0.230_765_344_947_158_45,
    0.5,
    0.769_234_655_052_841_5,
    0.953_089_922_969_332,
];
const GL5_WEIGHTS: [f64; 5] = [
    0.118_463_442_528_094_54,
    0.239_314_335_249_683_24,
    0.284_444_444_444_444_44,
    0.239_314_335_249_683_24,
    0.118_463_442_528_094_54,
];

/// Knot parameterization strategy for B-Spline interpolation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CurveParameterization {
    #[default]
    Centripetal,
    ChordLength,
    Uniform,
}

/// Interpolated 3D B-Spline curve (degree 1 for 2-point linear, degree 3 otherwise).
#[derive(Debug, Clone, PartialEq)]
pub struct BSpline3D {
    degree: usize,
    closed: bool,
    knots: Vec<f64>,
    poles: Vec<[f64; 3]>,
    span_count: usize,
}

impl BSpline3D {
    /// Interpolate a 3D B-Spline through `points` using centripetal parameterization.
    pub fn interpolate(
        points: &[[f64; 3]],
        closed: bool,
        start_tangent: Option<[f64; 3]>,
        end_tangent: Option<[f64; 3]>,
    ) -> Result<Self, SpatialError> {
        Self::interpolate_with(
            points,
            closed,
            CurveParameterization::Centripetal,
            start_tangent,
            end_tangent,
        )
    }

    /// Interpolate a 3D B-Spline through `points` with an explicit parameterization.
    pub fn interpolate_with(
        points: &[[f64; 3]],
        closed: bool,
        parameterization: CurveParameterization,
        start_tangent: Option<[f64; 3]>,
        end_tangent: Option<[f64; 3]>,
    ) -> Result<Self, SpatialError> {
        for &p in points {
            if !finite3(p) {
                return Err(SpatialError::NonFiniteNumber);
            }
        }
        let start_dir = match start_tangent {
            Some(t) => Some(normalize3(t)?),
            None => None,
        };
        let end_dir = match end_tangent {
            Some(t) => Some(normalize3(t)?),
            None => None,
        };

        let distinct = deduplicate_points(points, closed);
        let min_points = if closed { 3 } else { 2 };
        if distinct.len() < min_points {
            return Err(SpatialError::InsufficientPoints);
        }

        if !closed && distinct.len() == 2 {
            let spline = Self::build_two_point(distinct[0], distinct[1], start_dir, end_dir);
            if !spline.poles.iter().copied().all(finite3) {
                return Err(SpatialError::NonFiniteNumber);
            }
            return Ok(spline);
        }

        if closed {
            Self::build_closed_cubic(&distinct, parameterization)
        } else {
            Self::build_open_cubic(&distinct, parameterization, start_dir, end_dir)
        }
    }

    fn build_two_point(
        p0: [f64; 3],
        p1: [f64; 3],
        start_dir: Option<[f64; 3]>,
        end_dir: Option<[f64; 3]>,
    ) -> Self {
        if start_dir.is_none() && end_dir.is_none() {
            return Self {
                degree: 1,
                closed: false,
                knots: vec![0.0, 0.0, 1.0, 1.0],
                poles: vec![p0, p1],
                span_count: 1,
            };
        }

        let chord = dist3(p0, p1);
        let handle_len = chord / 3.0;
        let q1 = match start_dir {
            Some(dir) => add3(p0, scale3(dir, handle_len)),
            None => p0,
        };
        let q2 = match end_dir {
            Some(dir) => sub3(p1, scale3(dir, handle_len)),
            None => p1,
        };
        // If only one tangent is supplied, enforce natural zero-curvature at the free end.
        let (q1, q2) = match (start_dir, end_dir) {
            (None, Some(_)) => (scale3(add3(p0, q2), 0.5), q2),
            (Some(_), None) => (q1, scale3(add3(q1, p1), 0.5)),
            _ => (q1, q2),
        };

        Self {
            degree: 3,
            closed: false,
            knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
            poles: vec![p0, q1, q2, p1],
            span_count: 1,
        }
    }

    fn build_open_cubic(
        points: &[[f64; 3]],
        parameterization: CurveParameterization,
        start_dir: Option<[f64; 3]>,
        end_dir: Option<[f64; 3]>,
    ) -> Result<Self, SpatialError> {
        let n = points.len();
        let params = compute_parameters(points, false, parameterization)?;

        let degree = 3usize;
        let pole_count = n + 2;
        let mut knots = Vec::with_capacity(n + 6);
        knots.extend_from_slice(&[0.0, 0.0, 0.0, 0.0]);
        knots.extend_from_slice(&params[1..(n - 1)]);
        knots.extend_from_slice(&[1.0, 1.0, 1.0, 1.0]);

        let mut matrix = vec![vec![0.0_f64; pole_count]; pole_count];
        let mut rhs = vec![[0.0_f64; 3]; pole_count];

        // Row 0: C(0) = P_0
        matrix[0][0] = 1.0;
        rhs[0] = points[0];

        // Row 1: start tangent constraint or natural C''(0) = 0
        let ders_start = ders_basis_funs(3, 0.0, degree, 2, &knots);
        if let Some(dir) = start_dir {
            let d0 = dist3(points[0], points[1]);
            let u1 = params[1];
            let tangent_mag = d0 / u1;
            for j in 0..=degree {
                matrix[1][j] = ders_start[1][j];
            }
            rhs[1] = scale3(dir, tangent_mag);
        } else {
            for j in 0..=degree {
                matrix[1][j] = ders_start[2][j];
            }
        }

        // Rows 2..n: interior interpolation C(u_i) = P_i for i = 1..n-1
        for i in 1..(n - 1) {
            let u = params[i];
            let span = find_span_in_knots(&knots, pole_count, degree, u);
            let ders = ders_basis_funs(span, u, degree, 0, &knots);
            let row = i + 1;
            for j in 0..=degree {
                matrix[row][span - degree + j] = ders[0][j];
            }
            rhs[row] = points[i];
        }

        // Row n: end tangent constraint or natural C''(1) = 0
        let last_span = pole_count - 1;
        let ders_end = ders_basis_funs(last_span, 1.0, degree, 2, &knots);
        if let Some(dir) = end_dir {
            let d_last = dist3(points[n - 2], points[n - 1]);
            let du_last = 1.0 - params[n - 2];
            let tangent_mag = d_last / du_last;
            for j in 0..=degree {
                matrix[n][last_span - degree + j] = ders_end[1][j];
            }
            rhs[n] = scale3(dir, tangent_mag);
        } else {
            for j in 0..=degree {
                matrix[n][last_span - degree + j] = ders_end[2][j];
            }
        }

        // Row n + 1: C(1) = P_{n-1}
        matrix[n + 1][pole_count - 1] = 1.0;
        rhs[n + 1] = points[n - 1];

        solve_linear_system(&mut matrix, &mut rhs)?;

        Ok(Self {
            degree,
            closed: false,
            knots,
            poles: rhs,
            span_count: n - 1,
        })
    }

    fn build_closed_cubic(
        points: &[[f64; 3]],
        parameterization: CurveParameterization,
    ) -> Result<Self, SpatialError> {
        let n = points.len();
        let params = compute_parameters(points, true, parameterization)?;

        let degree = 3usize;
        // Periodic knot sequence with `n + 7` knots so `[0.0, 1.0]` spans indices `3..=n+3`.
        let mut knots = Vec::with_capacity(n + 7);
        for j in 0..(n + 7) {
            let k = j as isize - 3;
            let n_isize = n as isize;
            let wrap = k.div_euclid(n_isize);
            let rem = k.rem_euclid(n_isize) as usize;
            knots.push(params[rem] + wrap as f64);
        }
        // A shift by one period can round very close exterior knots together.
        if !knots.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err(SpatialError::SingularMatrix);
        }

        let mut matrix = vec![vec![0.0_f64; n]; n];
        let mut rhs = points.to_vec();

        let unwrapped_pole_count = n + 3;
        for (i, &u) in params.iter().enumerate().take(n) {
            let span = find_span_in_knots(&knots, unwrapped_pole_count, degree, u);
            let ders = ders_basis_funs(span, u, degree, 0, &knots);
            for (j, &weight) in ders[0].iter().enumerate().take(degree + 1) {
                let col = (span - degree + j) % n;
                matrix[i][col] += weight;
            }
        }

        solve_linear_system(&mut matrix, &mut rhs)?;

        let mut poles = Vec::with_capacity(unwrapped_pole_count);
        poles.extend_from_slice(&rhs);
        poles.push(rhs[0]);
        poles.push(rhs[1]);
        poles.push(rhs[2]);

        Ok(Self {
            degree,
            closed: true,
            knots,
            poles,
            span_count: n,
        })
    }

    pub fn degree(&self) -> usize {
        self.degree
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn knots(&self) -> &[f64] {
        &self.knots
    }

    pub fn poles(&self) -> &[[f64; 3]] {
        &self.poles
    }

    /// Return unique knots and multiplicities for OCCT with `Periodic = false`,
    /// using [`Self::poles`] as-is. The multiplicities sum to `poles + degree + 1`.
    /// Open curves are clamped with end multiplicities `degree + 1`. Closed curves
    /// keep the exterior simple knots and repeated poles of the unrolled spline.
    /// Their active domain is still `[0, 1]`, with a C² seam at its endpoints.
    pub fn to_occt_knots_mults(&self) -> (Vec<f64>, Vec<i32>) {
        let mut knots = Vec::new();
        let mut mults = Vec::new();
        for &knot in &self.knots {
            if knots.last() == Some(&knot) {
                *mults.last_mut().expect("knot multiplicity exists") += 1;
            } else {
                knots.push(knot);
                mults.push(1);
            }
        }
        debug_assert!(knots.windows(2).all(|pair| pair[0] < pair[1]));
        debug_assert_eq!(
            mults.iter().map(|&mult| mult as usize).sum::<usize>(),
            self.poles.len() + self.degree + 1,
        );
        if !self.closed {
            debug_assert_eq!(mults.first(), Some(&(self.degree as i32 + 1)));
            debug_assert_eq!(mults.last(), mults.first());
        }
        (knots, mults)
    }

    pub fn span_count(&self) -> usize {
        self.span_count
    }

    /// Evaluate curve position at parameter `t` in `[0.0, 1.0]` (clamped if open, wrapped mod 1.0 if closed).
    pub fn eval(&self, t: f64) -> [f64; 3] {
        self.eval_derivative(t, 0)
    }

    /// Evaluate first derivative `C'(t)` at parameter `t`.
    pub fn deriv1(&self, t: f64) -> [f64; 3] {
        self.eval_derivative(t, 1)
    }

    /// Evaluate second derivative `C''(t)` at parameter `t`.
    pub fn deriv2(&self, t: f64) -> [f64; 3] {
        self.eval_derivative(t, 2)
    }

    /// Evaluate normalized unit tangent vector at parameter `t`.
    pub fn tangent(&self, t: f64) -> Result<[f64; 3], SpatialError> {
        if !t.is_finite() {
            return Err(SpatialError::NonFiniteNumber);
        }
        normalize3(self.deriv1(t))
    }

    /// Sample `samples_per_span` subdivisions per knot span (clamped to `4..=64`),
    /// returning `span_count * clamped + 1` points. For closed curves, the last point
    /// equals `eval(1.0) == eval(0.0)`.
    pub fn sample(&self, samples_per_span: usize) -> Vec<[f64; 3]> {
        self.station_params(samples_per_span)
            .into_iter()
            .map(|t| self.eval(t))
            .collect()
    }

    /// Sample each knot span in parameter order so each chord stays within
    /// `chord_tol_mm` of its curve segment. Includes both ends of `[0, 1]`.
    /// Returns [`SpatialError::SampleLimitExceeded`] if the limit is below four
    /// or the requested tolerance cannot be met within the limit.
    pub fn sample_adaptive(
        &self,
        chord_tol_mm: f64,
        max_samples: usize,
    ) -> Result<Vec<[f64; 3]>, SpatialError> {
        if !chord_tol_mm.is_finite() || chord_tol_mm <= 0.0 {
            return Err(SpatialError::InvalidChordTolerance);
        }
        if max_samples < 4 || max_samples <= self.span_count {
            return Err(SpatialError::SampleLimitExceeded);
        }

        let mut samples = Vec::with_capacity(self.span_count + 1);
        let mut start = self.adaptive_station(0.0)?;
        samples.push(start.point);
        for span in 0..self.span_count {
            let end = self.adaptive_station(self.knots[self.degree + span + 1])?;
            // Leave one sample for each subsequent span endpoint.
            let span_limit = max_samples - (self.span_count - span - 1);
            self.subdivide_span(start, end, chord_tol_mm, span_limit, &mut samples)?;
            start = end;
        }
        Ok(samples)
    }

    fn adaptive_station(&self, t: f64) -> Result<SplineStation, SpatialError> {
        let point = self.eval(t);
        let derivative = self.deriv1(t);
        if !finite3(point) || !finite3(derivative) {
            return Err(SpatialError::NonFiniteNumber);
        }
        Ok(SplineStation {
            t,
            point,
            derivative,
        })
    }

    fn subdivide_span(
        &self,
        start: SplineStation,
        end: SplineStation,
        tol: f64,
        limit: usize,
        samples: &mut Vec<[f64; 3]>,
    ) -> Result<(), SpatialError> {
        if samples.len() == limit {
            return Err(SpatialError::SampleLimitExceeded);
        }
        let mid = self.adaptive_station(start.t.midpoint(end.t))?;
        let handle = (end.t - start.t) / 3.0;
        // Each span is at most cubic. Its Bézier control points bound the
        // distance to the chord even if the midpoint lies on an inflection.
        let controls = [
            mid.point,
            add3(start.point, scale3(start.derivative, handle)),
            sub3(end.point, scale3(end.derivative, handle)),
        ];
        let mut flat = true;
        for point in controls {
            let deviation = chord_distance(point, start.point, end.point);
            if !deviation.is_finite() {
                return Err(SpatialError::NonFiniteNumber);
            }
            flat &= deviation <= tol;
        }
        if flat {
            samples.push(end.point);
            return Ok(());
        }
        if samples.len() + 1 == limit || mid.t <= start.t || mid.t >= end.t {
            return Err(SpatialError::SampleLimitExceeded);
        }
        self.subdivide_span(start, mid, tol, limit - 1, samples)?;
        self.subdivide_span(mid, end, tol, limit, samples)
    }

    /// Approximate arc length by 5-point Gauss-Legendre quadrature across `samples_per_span`
    /// subdivisions per knot span (clamped to `4..=64`).
    pub fn arc_length(&self, samples_per_span: usize) -> f64 {
        let segs = samples_per_span.clamp(MIN_SAMPLES_PER_SPAN, MAX_SAMPLES_PER_SPAN);
        let mut total = 0.0_f64;
        for s in 0..self.span_count {
            let u0 = self.knots[self.degree + s];
            let u1 = self.knots[self.degree + s + 1];
            let step = (u1 - u0) / segs as f64;
            for k in 0..segs {
                let a = u0 + step * k as f64;
                for (&node, &weight) in GL5_NODES.iter().zip(GL5_WEIGHTS.iter()) {
                    let t = a + step * node;
                    total += weight * step * norm3(self.deriv1(t));
                }
            }
        }
        total
    }

    /// Compute the Rotation Minimizing Frame at `t` by Double-Reflection integration from `0.0` to `t`.
    pub fn frame_at(&self, t: f64, up_hint: Option<[f64; 3]>) -> Result<CoordFrame3D, SpatialError> {
        if !t.is_finite() {
            return Err(SpatialError::NonFiniteNumber);
        }
        let u_target = self.normalize_param(t);
        let frame0 = self.initial_frame(up_hint)?;
        if u_target == 0.0 {
            return Ok(frame0);
        }

        let mut frame = frame0;
        let mut prev_t = 0.0_f64;
        let mut prev_pos = frame.origin;
        let mut prev_tan = frame.z_axis;

        for s in 0..self.span_count {
            let span_a = self.knots[self.degree + s];
            let span_b = self.knots[self.degree + s + 1];
            if span_a >= u_target {
                break;
            }
            let seg_end = span_b.min(u_target);
            let span_len = span_b - span_a;
            let frac = ((seg_end - span_a) / span_len).clamp(0.0, 1.0);
            let substeps = ((DEFAULT_SAMPLES_PER_SPAN as f64) * frac)
                .ceil()
                .max(1.0) as usize;

            for k in 1..=substeps {
                let next_t = if k == substeps {
                    seg_end
                } else {
                    span_a + (seg_end - span_a) * (k as f64 / substeps as f64)
                };
                if next_t <= prev_t {
                    continue;
                }
                let next_pos = self.eval(next_t);
                let next_tan = self.tangent(next_t)?;
                frame = advance_rmf_double_reflection(
                    frame, prev_pos, prev_tan, next_pos, next_tan,
                )?;
                prev_t = next_t;
                prev_pos = next_pos;
                prev_tan = next_tan;
            }
        }

        Ok(frame)
    }

    /// Sample coordinate frames aligned 1-to-1 with `sample(samples_per_span)`.
    /// When `keep_normal` is `true`, keeps the initial orientation fixed and only updates `origin`.
    /// When `keep_normal` is `false`, propagates the Double-Reflection RMF along the stations.
    pub fn sample_rmf_frames(
        &self,
        samples_per_span: usize,
        up_hint: Option<[f64; 3]>,
        keep_normal: bool,
    ) -> Result<Vec<CoordFrame3D>, SpatialError> {
        let params = self.station_params(samples_per_span);
        let frame0 = self.initial_frame(up_hint)?;
        let mut frames = Vec::with_capacity(params.len());
        frames.push(frame0);

        if keep_normal {
            for &t in &params[1..] {
                frames.push(CoordFrame3D {
                    origin: self.eval(t),
                    ..frame0
                });
            }
            return Ok(frames);
        }

        let mut cur = frame0;
        for &t in &params[1..] {
            let next_pos = self.eval(t);
            let next_tan = self.tangent(t)?;
            cur = advance_rmf_double_reflection(cur, cur.origin, cur.z_axis, next_pos, next_tan)?;
            frames.push(cur);
        }
        Ok(frames)
    }

    fn initial_frame(&self, up_hint: Option<[f64; 3]>) -> Result<CoordFrame3D, SpatialError> {
        let origin0 = self.eval(0.0);
        let tan0 = self.tangent(0.0)?;
        CoordFrame3D::from_origin_z_x(origin0, tan0, up_hint)
    }

    fn station_params(&self, samples_per_span: usize) -> Vec<f64> {
        let segs = samples_per_span.clamp(MIN_SAMPLES_PER_SPAN, MAX_SAMPLES_PER_SPAN);
        let mut params = Vec::with_capacity(self.span_count * segs + 1);
        params.push(0.0);
        for s in 0..self.span_count {
            let u0 = self.knots[self.degree + s];
            let u1 = self.knots[self.degree + s + 1];
            for k in 1..=segs {
                let t = if s + 1 == self.span_count && k == segs {
                    1.0
                } else {
                    u0 + (u1 - u0) * (k as f64 / segs as f64)
                };
                params.push(t);
            }
        }
        params
    }

    fn normalize_param(&self, t: f64) -> f64 {
        if !t.is_finite() {
            return f64::NAN;
        }
        if self.closed {
            if (0.0..=1.0).contains(&t) {
                t
            } else {
                let wrapped = t.rem_euclid(1.0);
                if wrapped == 1.0 { 0.0 } else { wrapped }
            }
        } else {
            t.clamp(0.0, 1.0)
        }
    }

    fn eval_derivative(&self, t: f64, order: usize) -> [f64; 3] {
        let u = self.normalize_param(t);
        if !u.is_finite() {
            return [f64::NAN; 3];
        }
        let span = find_span_in_knots(&self.knots, self.poles.len(), self.degree, u);
        let ders = ders_basis_funs(span, u, self.degree, order, &self.knots);
        let mut acc = [0.0_f64; 3];
        for (j, &w) in ders[order].iter().enumerate().take(self.degree + 1) {
            let pole = self.poles[span - self.degree + j];
            acc[0] += w * pole[0];
            acc[1] += w * pole[1];
            acc[2] += w * pole[2];
        }
        acc
    }
}

/// Interpolated 2D B-Spline curve backed by `BSpline3D` in the XY plane (`z = 0`).
#[derive(Debug, Clone, PartialEq)]
pub struct BSpline2D {
    inner: BSpline3D,
}

impl BSpline2D {
    /// Interpolate a 2D B-Spline through `points` using centripetal parameterization.
    pub fn interpolate(points: &[[f64; 2]], closed: bool) -> Result<Self, SpatialError> {
        Self::interpolate_with(points, closed, CurveParameterization::Centripetal)
    }

    /// Interpolate a 2D B-Spline through `points` with an explicit parameterization.
    pub fn interpolate_with(
        points: &[[f64; 2]],
        closed: bool,
        parameterization: CurveParameterization,
    ) -> Result<Self, SpatialError> {
        Self::interpolate_planar(points, closed, parameterization, None, None)
    }

    /// Interpolate with centripetal parameters and optional endpoint tangent
    /// directions. Closed curves use periodic constraints at the seam.
    pub fn interpolate_with_tangents(
        points: &[[f64; 2]],
        closed: bool,
        start_tangent: Option<[f64; 2]>,
        end_tangent: Option<[f64; 2]>,
    ) -> Result<Self, SpatialError> {
        Self::interpolate_planar(
            points,
            closed,
            CurveParameterization::Centripetal,
            start_tangent,
            end_tangent,
        )
    }

    fn interpolate_planar(
        points: &[[f64; 2]],
        closed: bool,
        parameterization: CurveParameterization,
        start_tangent: Option<[f64; 2]>,
        end_tangent: Option<[f64; 2]>,
    ) -> Result<Self, SpatialError> {
        let lift = |[x, y]: [f64; 2]| [x, y, 0.0];
        let lifted: Vec<_> = points.iter().copied().map(lift).collect();
        let inner = BSpline3D::interpolate_with(
            &lifted,
            closed,
            parameterization,
            start_tangent.map(lift),
            end_tangent.map(lift),
        )?;
        Ok(Self { inner })
    }

    pub fn degree(&self) -> usize {
        self.inner.degree()
    }

    pub fn is_closed(&self) -> bool {
        self.inner.is_closed()
    }

    pub fn knots(&self) -> &[f64] {
        self.inner.knots()
    }

    pub fn span_count(&self) -> usize {
        self.inner.span_count()
    }

    pub fn eval(&self, t: f64) -> [f64; 2] {
        let [x, y, _] = self.inner.eval(t);
        [x, y]
    }

    /// Return the XY control points in OCCT pole order.
    pub fn poles(&self) -> Vec<[f64; 2]> {
        self.inner.poles().iter().map(|&[x, y, _]| [x, y]).collect()
    }

    /// See [`BSpline3D::to_occt_knots_mults`] for the OCCT constructor contract.
    pub fn to_occt_knots_mults(&self) -> (Vec<f64>, Vec<i32>) {
        self.inner.to_occt_knots_mults()
    }

    /// Evaluate the first derivative with respect to `t`.
    pub fn eval_derivative(&self, t: f64) -> [f64; 2] {
        let [dx, dy, _] = self.inner.deriv1(t);
        [dx, dy]
    }

    pub fn sample(&self, samples_per_span: usize) -> Vec<[f64; 2]> {
        self.inner
            .sample(samples_per_span)
            .into_iter()
            .map(|[x, y, _]| [x, y])
            .collect()
    }

    /// See [`BSpline3D::sample_adaptive`] for tolerance and sample limit behavior.
    pub fn sample_adaptive(
        &self,
        chord_tol_mm: f64,
        max_samples: usize,
    ) -> Result<Vec<[f64; 2]>, SpatialError> {
        Ok(self
            .inner
            .sample_adaptive(chord_tol_mm, max_samples)?
            .into_iter()
            .map(|[x, y, _]| [x, y])
            .collect())
    }
}

#[derive(Clone, Copy)]
struct SplineStation {
    t: f64,
    point: [f64; 3],
    derivative: [f64; 3],
}

fn chord_distance(point: [f64; 3], start: [f64; 3], end: [f64; 3]) -> f64 {
    let chord = sub3(end, start);
    let offset = sub3(point, start);
    let chord_len = norm3(chord);
    if chord_len == 0.0 {
        return norm3(offset);
    }
    let unit = chord.map(|component| component / chord_len);
    let along = dot3(offset, unit).clamp(0.0, chord_len);
    norm3(sub3(offset, scale3(unit, along)))
}

fn deduplicate_points(points: &[[f64; 3]], closed: bool) -> Vec<[f64; 3]> {
    let mut distinct: Vec<[f64; 3]> = Vec::with_capacity(points.len());
    for &p in points {
        if distinct
            .last()
            .is_none_or(|&prev| dist3(prev, p) >= LINEAR_TOLERANCE_MM)
        {
            distinct.push(p);
        }
    }
    if closed {
        while distinct.len() > 1
            && dist3(*distinct.last().expect("non-empty"), distinct[0]) < LINEAR_TOLERANCE_MM
        {
            distinct.pop();
        }
    }
    distinct
}

fn compute_parameters(
    points: &[[f64; 3]],
    closed: bool,
    parameterization: CurveParameterization,
) -> Result<Vec<f64>, SpatialError> {
    let n = points.len();
    let span_count = if closed { n } else { n - 1 };
    let mut weights = Vec::with_capacity(span_count);
    for i in 0..span_count {
        let next = if i + 1 < n { i + 1 } else { 0 };
        let d = dist3(points[i], points[next]);
        let w = match parameterization {
            CurveParameterization::Uniform => 1.0,
            CurveParameterization::ChordLength => d,
            CurveParameterization::Centripetal => d.sqrt(),
        };
        weights.push(w);
    }

    let total: f64 = weights.iter().sum();
    if !total.is_finite() {
        return Err(SpatialError::NonFiniteNumber);
    }
    let mut params = Vec::with_capacity(span_count + 1);
    params.push(0.0);
    let mut accum = 0.0_f64;
    for (idx, w) in weights.into_iter().enumerate() {
        accum += w;
        if idx + 1 == span_count {
            params.push(1.0);
        } else {
            params.push(accum / total);
        }
    }
    if !params.windows(2).all(|pair| pair[0] < pair[1]) {
        return Err(SpatialError::SingularMatrix);
    }
    Ok(params)
}

fn find_span_in_knots(knots: &[f64], pole_count: usize, degree: usize, u: f64) -> usize {
    if u >= knots[pole_count] {
        return pole_count - 1;
    }
    if u <= knots[degree] {
        return degree;
    }
    let mut low = degree;
    let mut high = pole_count;
    let mut mid = (low + high) / 2;
    while u < knots[mid] || u >= knots[mid + 1] {
        if u < knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
        mid = (low + high) / 2;
    }
    mid
}

fn ders_basis_funs(
    span: usize,
    u: f64,
    p: usize,
    n_derivs: usize,
    knots: &[f64],
) -> [[f64; 4]; 3] {
    let mut ders = [[0.0_f64; 4]; 3];
    let mut ndu = [[0.0_f64; 4]; 4];
    let mut left = [0.0_f64; 4];
    let mut right = [0.0_f64; 4];
    let mut a = [[0.0_f64; 4]; 2];

    ndu[0][0] = 1.0;
    for j in 1..=p {
        left[j] = u - knots[span + 1 - j];
        right[j] = knots[span + j] - u;
        let mut saved = 0.0_f64;
        for r in 0..j {
            ndu[j][r] = right[r + 1] + left[j - r];
            let temp = ndu[r][j - 1] / ndu[j][r];
            ndu[r][j] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        ndu[j][j] = saved;
    }

    for j in 0..=p {
        ders[0][j] = ndu[j][p];
    }

    let max_k = n_derivs.min(p);
    for r in 0..=p {
        let mut s1 = 0usize;
        let mut s2 = 1usize;
        a[0][0] = 1.0;
        for k in 1..=max_k {
            let mut d = 0.0_f64;
            let rk = r as isize - k as isize;
            let pk = p - k;
            if r >= k {
                a[s2][0] = a[s1][0] / ndu[pk + 1][rk as usize];
                d = a[s2][0] * ndu[rk as usize][pk];
            }
            let j1 = if rk >= -1 { 1 } else { (-rk) as usize };
            let j2 = if (r as isize - 1) <= pk as isize {
                k - 1
            } else {
                p - r
            };
            for j in j1..=j2 {
                let idx = (rk + j as isize) as usize;
                a[s2][j] = (a[s1][j] - a[s1][j - 1]) / ndu[pk + 1][idx];
                d += a[s2][j] * ndu[idx][pk];
            }
            if r <= pk {
                a[s2][k] = -a[s1][k - 1] / ndu[pk + 1][r];
                d += a[s2][k] * ndu[r][pk];
            }
            ders[k][r] = d;
            std::mem::swap(&mut s1, &mut s2);
        }
    }

    let mut factor = p as f64;
    for (k, der_row) in ders.iter_mut().enumerate().take(max_k + 1).skip(1) {
        for val in der_row.iter_mut().take(p + 1) {
            *val *= factor;
        }
        factor *= (p - k) as f64;
    }

    ders
}

fn solve_linear_system(a: &mut [Vec<f64>], rhs: &mut [[f64; 3]]) -> Result<(), SpatialError> {
    let n = a.len();
    for col in 0..n {
        let mut pivot_row = col;
        let mut pivot_val = a[col][col].abs();
        for (row, a_row) in a.iter().enumerate().skip(col + 1) {
            let v = a_row[col].abs();
            if v > pivot_val {
                pivot_val = v;
                pivot_row = row;
            }
        }
        if !pivot_val.is_finite() || pivot_val <= PIVOT_ZERO_EPS {
            return Err(SpatialError::SingularMatrix);
        }
        if pivot_row != col {
            a.swap(col, pivot_row);
            rhs.swap(col, pivot_row);
        }

        let (top_rows, bottom_rows) = a.split_at_mut(col + 1);
        let pivot_row_slice = &top_rows[col];
        let diag = pivot_row_slice[col];
        let pivot_rhs = rhs[col];
        for (row_slice, rhs_row) in bottom_rows.iter_mut().zip(rhs[(col + 1)..].iter_mut()) {
            let factor = row_slice[col] / diag;
            if factor == 0.0 {
                continue;
            }
            row_slice[col] = 0.0;
            for (dst, &src) in row_slice[(col + 1)..]
                .iter_mut()
                .zip(pivot_row_slice[(col + 1)..].iter())
            {
                if src != 0.0 {
                    *dst -= factor * src;
                }
            }
            for (dst, &src) in rhs_row.iter_mut().zip(pivot_rhs.iter()) {
                *dst -= factor * src;
            }
        }
    }

    for row in (0..n).rev() {
        let diag = a[row][row];
        let mut sum = rhs[row];
        for c in (row + 1)..n {
            let coeff = a[row][c];
            if coeff != 0.0 {
                sum[0] -= coeff * rhs[c][0];
                sum[1] -= coeff * rhs[c][1];
                sum[2] -= coeff * rhs[c][2];
            }
        }
        rhs[row] = sum.map(|component| component / diag);
        if !finite3(rhs[row]) {
            return Err(SpatialError::NonFiniteNumber);
        }
    }

    Ok(())
}

fn advance_rmf_double_reflection(
    prev_frame: CoordFrame3D,
    prev_pos: [f64; 3],
    prev_tan: [f64; 3],
    next_pos: [f64; 3],
    next_tan: [f64; 3],
) -> Result<CoordFrame3D, SpatialError> {
    let v1 = sub3(next_pos, prev_pos);
    let c1 = dot3(v1, v1);

    let (r_l, t_l) = if c1 > PIVOT_ZERO_EPS * PIVOT_ZERO_EPS {
        let r_reflect = sub3(
            prev_frame.x_axis,
            scale3(v1, 2.0 * dot3(v1, prev_frame.x_axis) / c1),
        );
        let t_reflect = sub3(prev_tan, scale3(v1, 2.0 * dot3(v1, prev_tan) / c1));
        (r_reflect, t_reflect)
    } else {
        (prev_frame.x_axis, prev_tan)
    };

    let v2 = sub3(next_tan, t_l);
    let c2 = dot3(v2, v2);
    let r_next = if c2 > PIVOT_ZERO_EPS * PIVOT_ZERO_EPS {
        sub3(r_l, scale3(v2, 2.0 * dot3(v2, r_l) / c2))
    } else {
        r_l
    };

    let z_axis = normalize3(next_tan)?;
    let r_proj = sub3(r_next, scale3(z_axis, dot3(r_next, z_axis)));
    let x_raw = normalize3(r_proj)?;
    let y_axis = normalize3(cross3(z_axis, x_raw))?;
    let x_axis = cross3(y_axis, z_axis);

    Ok(CoordFrame3D {
        origin: next_pos,
        x_axis,
        y_axis,
        z_axis,
    })
}
