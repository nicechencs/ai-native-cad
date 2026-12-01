#![forbid(unsafe_code)]

pub mod continuation;
pub mod dof;
pub mod offset;
pub mod trim;

pub use continuation::{
    ContinuationConfig, ContinuationReport, OrientationLock, solve_with_continuation,
};
pub use dof::{DofAnalysis, DofStatus, analyze_dof};

use serde::{Deserialize, Serialize};

pub type PointId = usize;
pub type EdgeId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point2 {
    pub id: PointId,
    pub x: f64,
    pub y: f64,
    pub fixed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SketchGeom {
    Line {
        id: EdgeId,
        p1: PointId,
        p2: PointId,
    },
    Arc {
        id: EdgeId,
        p1: PointId,
        p2: PointId,
        center: PointId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ccw: Option<bool>,
    },
    Circle {
        id: EdgeId,
        center: PointId,
        radius: f64,
        radius_fixed: bool,
    },
    Rectangle {
        id: EdgeId,
        corners: [PointId; 4],
    },
}

/// Exact 2D segment recovered when sampling a closed region.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SketchLoopSegment2D {
    Line {
        start: [f64; 2],
        end: [f64; 2],
    },
    Arc {
        start: [f64; 2],
        mid: [f64; 2],
        end: [f64; 2],
    },
    Circle {
        center: [f64; 2],
        radius: f64,
        ccw: bool,
    },
}

/// Whether a constraint restricts geometry or only reports a measurement.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConstraintRole {
    #[default]
    Driving,
    Driven,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Constraint {
    Coincident {
        name: String,
        p1: PointId,
        p2: PointId,
    },
    PointOnLine {
        name: String,
        point: PointId,
        line_p1: PointId,
        line_p2: PointId,
    },
    Horizontal {
        name: String,
        p1: PointId,
        p2: PointId,
    },
    Vertical {
        name: String,
        p1: PointId,
        p2: PointId,
    },
    Parallel {
        name: String,
        a1: PointId,
        a2: PointId,
        b1: PointId,
        b2: PointId,
    },
    Perpendicular {
        name: String,
        a1: PointId,
        a2: PointId,
        b1: PointId,
        b2: PointId,
    },
    TangentLineArc {
        name: String,
        arc_id: EdgeId,
        line_dir: [f64; 2],
        line_point: [f64; 2],
        at_point: Option<PointId>,
    },
    TangentLineArcLive {
        name: String,
        arc_id: EdgeId,
        line_p1: PointId,
        line_p2: PointId,
        at_point: Option<PointId>,
    },
    TangentArcs {
        name: String,
        arc1: EdgeId,
        arc2: EdgeId,
    },
    Distance {
        name: String,
        p1: PointId,
        p2: PointId,
        target: f64,
    },
    Radius {
        name: String,
        edge_id: EdgeId,
        target: f64,
    },
    Symmetric {
        name: String,
        p1: PointId,
        p2: PointId,
        axis_p1: PointId,
        axis_p2: PointId,
    },
    Angle {
        name: String,
        a1: PointId,
        a2: PointId,
        b1: PointId,
        b2: PointId,
        target_rad: f64,
    },
    /// Couples the current lengths of two segments.
    EqualLength {
        name: String,
        a1: PointId,
        a2: PointId,
        b1: PointId,
        b2: PointId,
    },
    /// Couples the current radii of two arcs or circles.
    EqualRadius {
        name: String,
        edge_a: EdgeId,
        edge_b: EdgeId,
    },
    /// Makes two arcs or circles share a center.
    Concentric {
        name: String,
        edge_a: EdgeId,
        edge_b: EdgeId,
    },
    /// Places both endpoints of B on the supporting line of A.
    Collinear {
        name: String,
        a1: PointId,
        a2: PointId,
        b1: PointId,
        b2: PointId,
    },
    /// Places a point halfway between the endpoints.
    Midpoint {
        name: String,
        point: PointId,
        line_p1: PointId,
        line_p2: PointId,
    },
    /// Places a point on the supporting circle of an arc or circle.
    PointOnCircle {
        name: String,
        point: PointId,
        edge_id: EdgeId,
    },
    /// Assigns a role without changing legacy variant fields or serialization.
    /// If nested, the outermost role takes precedence.
    WithRole {
        #[serde(default)]
        role: ConstraintRole,
        constraint: Box<Constraint>,
    },
}

impl Constraint {
    pub fn role(&self) -> ConstraintRole {
        match self {
            Self::WithRole { role, .. } => *role,
            _ => ConstraintRole::Driving,
        }
    }

    /// Sets the role, retaining the legacy representation for driving constraints.
    pub fn with_role(mut self, role: ConstraintRole) -> Self {
        while let Self::WithRole { constraint, .. } = self {
            self = *constraint;
        }
        if role == ConstraintRole::Driving {
            self
        } else {
            Self::WithRole {
                role,
                constraint: Box::new(self),
            }
        }
    }

    fn definition(&self) -> &Self {
        let mut inner = self;
        while let Self::WithRole { constraint, .. } = inner {
            inner = constraint;
        }
        inner
    }

    fn definition_mut(&mut self) -> &mut Self {
        let mut inner = self;
        while let Self::WithRole { constraint, .. } = inner {
            inner = constraint;
        }
        inner
    }

    fn name(&self) -> &str {
        match self.definition() {
            Constraint::Coincident { name, .. }
            | Constraint::PointOnLine { name, .. }
            | Constraint::Horizontal { name, .. }
            | Constraint::Vertical { name, .. }
            | Constraint::Parallel { name, .. }
            | Constraint::Perpendicular { name, .. }
            | Constraint::TangentLineArc { name, .. }
            | Constraint::TangentLineArcLive { name, .. }
            | Constraint::TangentArcs { name, .. }
            | Constraint::Distance { name, .. }
            | Constraint::Radius { name, .. }
            | Constraint::EqualLength { name, .. }
            | Constraint::EqualRadius { name, .. }
            | Constraint::Symmetric { name, .. }
            | Constraint::Angle { name, .. }
            | Constraint::Concentric { name, .. }
            | Constraint::Collinear { name, .. }
            | Constraint::Midpoint { name, .. }
            | Constraint::PointOnCircle { name, .. } => name,
            Constraint::WithRole { .. } => unreachable!(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SolveStatus {
    Converged,
    OverConstrained,
    FailedToConverge,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConstraintResidual {
    pub name: String,
    pub residual: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrivenMeasurement {
    pub name: String,
    /// Distance/radius in sketch units, angle in radians, or signed equation
    /// components for other relations. Non-finite components are `None`.
    pub values: Vec<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolveReport {
    pub status: SolveStatus,
    pub iterations: usize,
    pub rms_residual: f64,
    pub degrees_of_freedom: isize,
    pub residuals: Vec<ConstraintResidual>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub driven_measurements: Vec<DrivenMeasurement>,
}

#[derive(Debug, Default, Clone)]
pub struct SketchSystem {
    pub points: Vec<Point2>,
    pub geoms: Vec<SketchGeom>,
    pub constraints: Vec<Constraint>,
}

impl SketchSystem {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_point(&mut self, x: f64, y: f64, fixed: bool) -> PointId {
        let id = self.points.len();
        self.points.push(Point2 { id, x, y, fixed });
        id
    }

    pub fn add_line(&mut self, p1: PointId, p2: PointId) -> EdgeId {
        let id = self.geoms.len();
        self.geoms.push(SketchGeom::Line { id, p1, p2 });
        id
    }

    pub fn add_arc(&mut self, p1: PointId, p2: PointId, center: Option<(f64, f64)>) -> EdgeId {
        self.add_arc_oriented(p1, p2, center, None)
    }

    pub fn add_arc_oriented(
        &mut self,
        p1: PointId,
        p2: PointId,
        center: Option<(f64, f64)>,
        ccw: Option<bool>,
    ) -> EdgeId {
        let (cx, cy) = center.unwrap_or_else(|| {
            let a = self.points[p1];
            let b = self.points[p2];
            let mx = 0.5 * (a.x + b.x);
            let my = 0.5 * (a.y + b.y);
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            // Deterministic non-degenerate initial offset perpendicular to chord
            (mx - 0.5 * dy, my + 0.5 * dx)
        });
        let center_id = self.add_point(cx, cy, false);
        let id = self.geoms.len();
        self.geoms.push(SketchGeom::Arc {
            id,
            p1,
            p2,
            center: center_id,
            ccw,
        });
        id
    }

    pub fn add_circle(&mut self, cx: f64, cy: f64, radius: f64, fixed_center: bool) -> EdgeId {
        let center = self.add_point(cx, cy, fixed_center);
        let id = self.geoms.len();
        self.geoms.push(SketchGeom::Circle {
            id,
            center,
            radius,
            radius_fixed: true,
        });
        id
    }

    pub fn add_rectangle(&mut self, x: f64, y: f64, w: f64, h: f64, fixed: bool) -> EdgeId {
        let p0 = self.add_point(x, y, fixed);
        let p1 = self.add_point(x + w, y, fixed);
        let p2 = self.add_point(x + w, y + h, fixed);
        let p3 = self.add_point(x, y + h, fixed);
        let id = self.geoms.len();
        self.geoms.push(SketchGeom::Rectangle {
            id,
            corners: [p0, p1, p2, p3],
        });
        id
    }

    pub fn add_constraint(&mut self, c: Constraint) {
        self.constraints.push(c);
    }

    /// Adds a reference dimension or a measurement of a geometric relation.
    pub fn add_driven_constraint(&mut self, constraint: Constraint) {
        self.add_constraint(constraint.with_role(ConstraintRole::Driven));
    }

    /// Solves the 2D constraint system using damped Levenberg-Marquardt.
    pub fn solve(&mut self, max_iters: usize, tol: f64) -> SolveReport {
        let mut variables = SolverVariables::new(self);
        let mut x_vec = std::mem::take(&mut variables.values);
        let lookup = variables.lookup();
        let n_vars = x_vec.len();

        let (mut r0, mut sources) = self.eval_residuals_with_sources(&x_vec, &lookup);
        let n_eqs = r0.len();
        let arc_contacts = self.arc_tangent_contacts();
        self.append_arc_contact_residuals(&mut r0, &arc_contacts, &x_vec, &lookup);
        sources.extend(
            arc_contacts
                .iter()
                .map(|contact| Some(contact.constraint_index)),
        );
        // Enforce the angular tolerance even when the solver's RMS tolerance is loose.
        let arc_ranges_satisfied = |residuals: &[f64]| residuals[n_eqs..].iter().all(|&r| r == 0.0);

        if n_eqs == 0 {
            return SolveReport {
                status: SolveStatus::Converged,
                iterations: 0,
                rms_residual: 0.0,
                degrees_of_freedom: n_vars as isize,
                residuals: Vec::new(),
                driven_measurements: self.measure_driven(&x_vec, &lookup),
            };
        }

        if n_vars == 0 {
            let rms = rms_norm(&r0, n_eqs);
            let status = if rms.is_finite() && rms <= tol && arc_ranges_satisfied(&r0) {
                SolveStatus::Converged
            } else {
                SolveStatus::OverConstrained
            };
            return SolveReport {
                status,
                iterations: 0,
                rms_residual: rms,
                degrees_of_freedom: -(n_eqs as isize),
                residuals: self.named_residuals(&r0, &sources),
                driven_measurements: self.measure_driven(&x_vec, &lookup),
            };
        }

        // Below 24 variables thread startup is likely to dominate residual evaluation.
        let jacobian_workers = if n_vars >= 24 {
            std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(n_vars / 12)
        } else {
            1
        };
        let mut lambda = 1e-3;
        let mut iter = 0usize;
        let mut current_r = r0;
        let mut current_cost = 0.5 * dot(&current_r, &current_r);

        while iter < max_iters {
            let rms = rms_norm(&current_r, n_eqs);
            if !rms.is_finite() || (rms <= tol && arc_ranges_satisfied(&current_r)) {
                break;
            }
            iter += 1;
            tracing::trace!(
                component = "cad-gcs",
                operation = "solve_iteration",
                iter,
                rms,
                lambda,
                "gcs iteration"
            );

            let jac =
                self.numeric_jacobian(&x_vec, &lookup, &arc_contacts, &current_r, jacobian_workers);
            // Compute A = J^T J + lambda * diag(J^T J) and g = -J^T r
            let mut a = vec![vec![0.0; n_vars]; n_vars];
            let mut g = vec![0.0; n_vars];
            for row in 0..current_r.len() {
                for j in 0..n_vars {
                    let j_rj = jac[row][j];
                    g[j] -= j_rj * current_r[row];
                    for k in j..n_vars {
                        a[j][k] += j_rj * jac[row][k];
                    }
                }
            }
            for j in 0..n_vars {
                for k in 0..j {
                    a[j][k] = a[k][j];
                }
                let diag = a[j][j].max(1e-6);
                a[j][j] += lambda * diag + 1e-9;
            }

            let Some(step) = solve_linear_system(&mut a, &mut g) else {
                lambda *= 10.0;
                continue;
            };

            let mut candidate_x = x_vec.clone();
            for j in 0..n_vars {
                candidate_x[j] += step[j];
            }
            let cand_r = self.eval_solver_residuals(&candidate_x, &lookup, &arc_contacts);
            let cand_cost = 0.5 * dot(&cand_r, &cand_r);

            if cand_cost < current_cost {
                x_vec = candidate_x;
                current_r = cand_r;
                current_cost = cand_cost;
                lambda = (lambda * 0.3).max(1e-10);
                if norm(&step) < 1e-12 {
                    break;
                }
            } else {
                lambda *= 5.0;
                if lambda > 1e12 {
                    break;
                }
            }
        }

        // Write solved coordinates back
        self.apply_vars(&x_vec, &variables.map);

        let final_rms = rms_norm(&current_r, n_eqs);
        let named = self.named_residuals(&current_r, &sources);
        let dof = (n_vars as isize) - (n_eqs as isize);

        let status =
            if final_rms.is_finite() && final_rms <= tol * 10.0 && arc_ranges_satisfied(&current_r)
            {
                SolveStatus::Converged
            } else if n_eqs > n_vars {
                SolveStatus::OverConstrained
            } else {
                SolveStatus::FailedToConverge
            };

        SolveReport {
            status,
            iterations: iter,
            rms_residual: final_rms,
            degrees_of_freedom: dof,
            residuals: named,
            driven_measurements: self.measure_driven(&x_vec, &lookup),
        }
    }

    fn apply_vars(&mut self, x: &[f64], var_map: &[(VarKind, usize)]) {
        for (idx, (kind, id)) in var_map.iter().enumerate() {
            match kind {
                VarKind::PointX => self.points[*id].x = x[idx],
                VarKind::PointY => self.points[*id].y = x[idx],
                VarKind::CircleRadius => {
                    if let SketchGeom::Circle { radius, .. } = &mut self.geoms[*id] {
                        *radius = positive_circle_radius(x[idx]);
                    }
                }
            }
        }
    }

    fn numeric_jacobian(
        &self,
        x: &[f64],
        lookup: &VarLookup<'_>,
        arc_contacts: &[ArcTangentContact],
        base_r: &[f64],
        workers: usize,
    ) -> Vec<Vec<f64>> {
        let n = x.len();
        let mut jac = vec![vec![0.0; n]; base_r.len()];
        let evaluate_column = |xp: &mut [f64], j| {
            const EPS: f64 = 1e-7;
            xp[j] = x[j] + EPS;
            let mut residuals = self.eval_solver_residuals(xp, lookup, arc_contacts);
            xp[j] = x[j];
            for (value, base) in residuals.iter_mut().zip(base_r) {
                *value = (*value - base) / EPS;
            }
            residuals
        };
        let mut write_column = |j, column: Vec<f64>| {
            for (row, value) in jac.iter_mut().zip(column) {
                row[j] = value;
            }
        };
        if workers <= 1 {
            let mut xp = x.to_vec();
            for j in 0..n {
                write_column(j, evaluate_column(&mut xp, j));
            }
        } else {
            let columns_per_worker = n.div_ceil(workers);
            std::thread::scope(|scope| {
                let chunks: Vec<_> = (0..n)
                    .step_by(columns_per_worker)
                    .map(|start| {
                        let end = (start + columns_per_worker).min(n);
                        scope.spawn(move || {
                            let mut xp = x.to_vec();
                            (start..end)
                                .map(|j| evaluate_column(&mut xp, j))
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                // Assemble columns in index order without changing any solver sums.
                for (chunk, handle) in chunks.into_iter().enumerate() {
                    for (offset, column) in handle
                        .join()
                        .expect("Jacobian worker panicked")
                        .into_iter()
                        .enumerate()
                    {
                        write_column(chunk * columns_per_worker + offset, column);
                    }
                }
            });
        }
        jac
    }

    #[inline]
    fn point_xy(&self, pid: PointId, x: &[f64], lookup: &VarLookup<'_>) -> (f64, f64) {
        let (ix, iy) = lookup.point_vars[pid];
        let px = match ix {
            Some(i) => x[i],
            None => self.points[pid].x,
        };
        let py = match iy {
            Some(i) => x[i],
            None => self.points[pid].y,
        };
        (px, py)
    }

    fn point_distance(&self, p1: PointId, p2: PointId, x: &[f64], lookup: &VarLookup<'_>) -> f64 {
        let (x1, y1) = self.point_xy(p1, x, lookup);
        let (x2, y2) = self.point_xy(p2, x, lookup);
        (x2 - x1).hypot(y2 - y1)
    }

    fn edge_radius(&self, eid: EdgeId, x: &[f64], lookup: &VarLookup<'_>) -> Option<f64> {
        match *self.geoms.get(eid)? {
            SketchGeom::Arc { p1, center, .. } => Some(self.point_distance(p1, center, x, lookup)),
            SketchGeom::Circle { id, radius, .. } => {
                Some(lookup.circle_vars[id].map_or(radius, |i| positive_circle_radius(x[i])))
            }
            _ => None,
        }
    }

    fn eval_residuals(&self, x: &[f64], var_map: &VarLookup<'_>) -> Vec<f64> {
        self.eval_residuals_impl(x, var_map, None)
    }

    fn eval_residuals_with_sources(
        &self,
        x: &[f64],
        var_map: &VarLookup<'_>,
    ) -> (Vec<f64>, Vec<Option<usize>>) {
        let mut sources = Vec::new();
        let residuals = self.eval_residuals_impl(x, var_map, Some(&mut sources));
        (residuals, sources)
    }

    fn eval_solver_residuals(
        &self,
        x: &[f64],
        lookup: &VarLookup<'_>,
        arc_contacts: &[ArcTangentContact],
    ) -> Vec<f64> {
        let mut residuals = self.eval_residuals(x, lookup);
        self.append_arc_contact_residuals(&mut residuals, arc_contacts, x, lookup);
        residuals
    }

    fn residual_rms(&self) -> f64 {
        let variables = SolverVariables::new(self);
        let arc_contacts = self.arc_tangent_contacts();
        let r = self.eval_solver_residuals(&variables.values, &variables.lookup(), &arc_contacts);
        rms_norm(&r, r.len() - arc_contacts.len())
    }

    // Interior contacts have a range inequality. Keep it out of the equality
    // Jacobian used to count degrees of freedom.
    fn arc_tangent_contacts(&self) -> Vec<ArcTangentContact> {
        self.constraints
            .iter()
            .enumerate()
            .filter_map(|(constraint_index, constraint)| {
                if constraint.role() == ConstraintRole::Driven {
                    return None;
                }
                let (arc_id, point) = match *constraint.definition() {
                    Constraint::TangentLineArc {
                        arc_id,
                        at_point: Some(point),
                        ..
                    }
                    | Constraint::TangentLineArcLive {
                        arc_id,
                        at_point: Some(point),
                        ..
                    } => (arc_id, point),
                    _ => return None,
                };
                let SketchGeom::Arc {
                    p1,
                    p2,
                    center,
                    ccw,
                    ..
                } = *self.geoms.get(arc_id)?
                else {
                    return None;
                };
                (point != p1 && point != p2 && point < self.points.len()).then_some(
                    ArcTangentContact {
                        constraint_index,
                        p1,
                        p2,
                        center,
                        ccw,
                        point,
                    },
                )
            })
            .collect()
    }

    fn append_arc_contact_residuals(
        &self,
        residuals: &mut Vec<f64>,
        contacts: &[ArcTangentContact],
        x: &[f64],
        lookup: &VarLookup<'_>,
    ) {
        residuals.extend(contacts.iter().map(|contact| {
            let (cx, cy) = self.point_xy(contact.center, x, lookup);
            let radial = |point| {
                let (px, py) = self.point_xy(point, x, lookup);
                (px - cx, py - cy)
            };
            let (sx, sy) = radial(contact.p1);
            let (ex, ey) = radial(contact.p2);
            let (px, py) = radial(contact.point);
            arc_range_residual(
                sx.hypot(sy),
                sy.atan2(sx),
                ey.atan2(ex),
                py.atan2(px),
                contact.ccw,
            )
        }));
    }

    fn eval_residuals_impl(
        &self,
        x: &[f64],
        var_map: &VarLookup<'_>,
        mut sources: Option<&mut Vec<Option<usize>>>,
    ) -> Vec<f64> {
        let mut res = Vec::new();
        // Implicit arc equal-radius constraints: |p1 - c| - |p2 - c| = 0
        for g in &self.geoms {
            if let SketchGeom::Arc { p1, p2, center, .. } = g {
                let r1 = self.point_distance(*p1, *center, x, var_map);
                let r2 = self.point_distance(*p2, *center, x, var_map);
                res.push(r1 - r2);
            }
        }

        if let Some(sources) = &mut sources {
            sources.resize(res.len(), None);
        }

        for (index, c) in self.constraints.iter().enumerate() {
            if c.role() == ConstraintRole::Driven {
                continue;
            }
            self.eval_constraint(c, x, var_map, false, &mut res);
            if let Some(sources) = &mut sources {
                sources.resize(res.len(), Some(index));
            }
        }
        res
    }

    fn edge_center(&self, edge: EdgeId) -> Option<PointId> {
        match self.geoms.get(edge)? {
            SketchGeom::Arc { center, .. } | SketchGeom::Circle { center, .. }
                if *center < self.points.len() =>
            {
                Some(*center)
            }
            _ => None,
        }
    }

    fn eval_constraint(
        &self,
        c: &Constraint,
        x: &[f64],
        var_map: &VarLookup<'_>,
        measure: bool,
        res: &mut Vec<f64>,
    ) {
        match c.definition() {
            Constraint::Coincident { p1, p2, .. } => {
                let (x1, y1) = self.point_xy(*p1, x, var_map);
                let (x2, y2) = self.point_xy(*p2, x, var_map);
                res.push(x1 - x2);
                res.push(y1 - y2);
            }
            Constraint::PointOnLine {
                point,
                line_p1,
                line_p2,
                ..
            } => {
                let (px, py) = self.point_xy(*point, x, var_map);
                let (ax, ay) = self.point_xy(*line_p1, x, var_map);
                let (bx, by) = self.point_xy(*line_p2, x, var_map);
                let dx = bx - ax;
                let dy = by - ay;
                let len = (dx * dx + dy * dy).sqrt().max(1e-9);
                res.push(((px - ax) * dy - (py - ay) * dx) / len);
            }
            Constraint::Horizontal { p1, p2, .. } => {
                let (_, y1) = self.point_xy(*p1, x, var_map);
                let (_, y2) = self.point_xy(*p2, x, var_map);
                res.push(y1 - y2);
            }
            Constraint::Vertical { p1, p2, .. } => {
                let (x1, _) = self.point_xy(*p1, x, var_map);
                let (x2, _) = self.point_xy(*p2, x, var_map);
                res.push(x1 - x2);
            }
            Constraint::Parallel { a1, a2, b1, b2, .. } => {
                let (ax1, ay1) = self.point_xy(*a1, x, var_map);
                let (ax2, ay2) = self.point_xy(*a2, x, var_map);
                let (bx1, by1) = self.point_xy(*b1, x, var_map);
                let (bx2, by2) = self.point_xy(*b2, x, var_map);
                let dax = ax2 - ax1;
                let day = ay2 - ay1;
                let dbx = bx2 - bx1;
                let dby = by2 - by1;
                let la = (dax * dax + day * day).sqrt().max(1e-9);
                let lb = (dbx * dbx + dby * dby).sqrt().max(1e-9);
                res.push((dax * dby - day * dbx) / (la * lb) * 10.0);
            }
            Constraint::Perpendicular { a1, a2, b1, b2, .. } => {
                let (ax1, ay1) = self.point_xy(*a1, x, var_map);
                let (ax2, ay2) = self.point_xy(*a2, x, var_map);
                let (bx1, by1) = self.point_xy(*b1, x, var_map);
                let (bx2, by2) = self.point_xy(*b2, x, var_map);
                let dax = ax2 - ax1;
                let day = ay2 - ay1;
                let dbx = bx2 - bx1;
                let dby = by2 - by1;
                let la = (dax * dax + day * day).sqrt().max(1e-9);
                let lb = (dbx * dbx + dby * dby).sqrt().max(1e-9);
                res.push((dax * dbx + day * dby) / (la * lb) * 10.0);
            }
            Constraint::TangentLineArc {
                arc_id,
                line_dir,
                line_point,
                at_point,
                ..
            } => {
                if let SketchGeom::Arc { p1, p2, center, .. } = self.geoms[*arc_id] {
                    let (cx, cy) = self.point_xy(center, x, var_map);
                    let (x1, y1) = self.point_xy(p1, x, var_map);
                    let r = (x1 - cx).hypot(y1 - cy);
                    let lnorm = (line_dir[0] * line_dir[0] + line_dir[1] * line_dir[1])
                        .sqrt()
                        .max(1e-9);
                    let tx = line_dir[0] / lnorm;
                    let ty = line_dir[1] / lnorm;
                    if let Some(at_pid) = at_point {
                        let (ax, ay) = self.point_xy(*at_pid, x, var_map);
                        // Radius vector (ax - cx, ay - cy) perpendicular to line tangent (tx, ty)
                        res.push((ax - cx) * tx + (ay - cy) * ty);
                        // Also point on target line
                        let nx = -ty;
                        let ny = tx;
                        res.push((ax - line_point[0]) * nx + (ay - line_point[1]) * ny);
                        if *at_pid != p1 && *at_pid != p2 {
                            res.push((ax - cx).hypot(ay - cy) - r);
                        }
                    } else {
                        let nx = -ty;
                        let ny = tx;
                        let dist = ((cx - line_point[0]) * nx + (cy - line_point[1]) * ny).abs();
                        res.push(dist - r);
                    }
                }
            }
            Constraint::TangentLineArcLive {
                arc_id,
                line_p1,
                line_p2,
                at_point,
                ..
            } => {
                let arc_endpoints = match self.geoms.get(*arc_id) {
                    Some(SketchGeom::Arc { p1, p2, .. }) => Some((*p1, *p2)),
                    _ => None,
                };
                let expected_eqs = match at_point {
                    None => 1,
                    Some(at_pid) => {
                        1 + usize::from(*at_pid != *line_p1 && *at_pid != *line_p2)
                            + usize::from(
                                !matches!(arc_endpoints, Some((ep1, ep2)) if *at_pid == ep1 || *at_pid == ep2),
                            )
                    }
                };
                if *line_p1 >= self.points.len()
                    || *line_p2 >= self.points.len()
                    || at_point.is_some_and(|pid| pid >= self.points.len())
                {
                    res.resize(res.len() + expected_eqs, f64::INFINITY);
                    return;
                }
                let (Some(center), Some(r)) = (
                    self.edge_center(*arc_id),
                    self.edge_radius(*arc_id, x, var_map),
                ) else {
                    res.resize(res.len() + expected_eqs, f64::INFINITY);
                    return;
                };
                let (lx1, ly1) = self.point_xy(*line_p1, x, var_map);
                let (lx2, ly2) = self.point_xy(*line_p2, x, var_map);
                let dx = lx2 - lx1;
                let dy = ly2 - ly1;
                let len = dx.hypot(dy);
                if !len.is_finite()
                    || len <= cad_math::tolerance::LINEAR_TOLERANCE_MM
                    || !r.is_finite()
                {
                    res.resize(res.len() + expected_eqs, f64::INFINITY);
                    return;
                }
                let (cx, cy) = self.point_xy(center, x, var_map);
                let tx = dx / len;
                let ty = dy / len;
                let nx = -ty;
                let ny = tx;
                if let Some(at_pid) = at_point {
                    let (ax, ay) = self.point_xy(*at_pid, x, var_map);
                    res.push((ax - cx) * tx + (ay - cy) * ty);
                    if *at_pid != *line_p1 && *at_pid != *line_p2 {
                        res.push((ax - lx1) * nx + (ay - ly1) * ny);
                    }
                    if !matches!(arc_endpoints, Some((ep1, ep2)) if *at_pid == ep1 || *at_pid == ep2)
                    {
                        res.push((ax - cx).hypot(ay - cy) - r);
                    }
                } else {
                    let dist = ((cx - lx1) * nx + (cy - ly1) * ny).abs();
                    res.push(dist - r);
                }
            }
            Constraint::TangentArcs { arc1, arc2, .. } => {
                if let (
                    SketchGeom::Arc {
                        p1: a1p1,
                        center: c1,
                        ..
                    },
                    SketchGeom::Arc {
                        p1: a2p1,
                        center: c2,
                        ..
                    },
                ) = (&self.geoms[*arc1], &self.geoms[*arc2])
                {
                    let (c1x, c1y) = self.point_xy(*c1, x, var_map);
                    let (c2x, c2y) = self.point_xy(*c2, x, var_map);
                    let (p1x, p1y) = self.point_xy(*a1p1, x, var_map);
                    let (p2x, p2y) = self.point_xy(*a2p1, x, var_map);
                    let r1 = ((p1x - c1x).powi(2) + (p1y - c1y).powi(2)).sqrt();
                    let r2 = ((p2x - c2x).powi(2) + (p2y - c2y).powi(2)).sqrt();
                    let d = ((c1x - c2x).powi(2) + (c1y - c2y).powi(2)).sqrt();
                    res.push(d - (r1 + r2));
                }
            }
            Constraint::Distance { p1, p2, target, .. } => {
                res.push(
                    self.point_distance(*p1, *p2, x, var_map) - if measure { 0.0 } else { *target },
                );
            }
            Constraint::Radius {
                edge_id, target, ..
            } => {
                if let Some(radius) = self.edge_radius(*edge_id, x, var_map) {
                    res.push(radius - if measure { 0.0 } else { *target });
                }
            }
            Constraint::EqualLength { a1, a2, b1, b2, .. } => {
                let residual = if [a1, a2, b1, b2].iter().all(|&&id| id < self.points.len()) {
                    self.point_distance(*a1, *a2, x, var_map)
                        - self.point_distance(*b1, *b2, x, var_map)
                } else {
                    f64::INFINITY
                };
                res.push(residual);
            }
            Constraint::EqualRadius { edge_a, edge_b, .. } => {
                let a = self.edge_radius(*edge_a, x, var_map);
                let b = self.edge_radius(*edge_b, x, var_map);
                res.push(a.zip(b).map_or(f64::INFINITY, |(a, b)| a - b));
            }
            Constraint::Symmetric {
                p1,
                p2,
                axis_p1,
                axis_p2,
                ..
            } => {
                let (x1, y1) = self.point_xy(*p1, x, var_map);
                let (x2, y2) = self.point_xy(*p2, x, var_map);
                let (ax1, ay1) = self.point_xy(*axis_p1, x, var_map);
                let (ax2, ay2) = self.point_xy(*axis_p2, x, var_map);
                let dx = ax2 - ax1;
                let dy = ay2 - ay1;
                let len = (dx * dx + dy * dy).sqrt().max(1e-9);
                let mx = 0.5 * (x1 + x2);
                let my = 0.5 * (y1 + y2);
                res.push(((mx - ax1) * dy - (my - ay1) * dx) / len);
                res.push(((x2 - x1) * dx + (y2 - y1) * dy) / len);
            }
            Constraint::Angle {
                a1,
                a2,
                b1,
                b2,
                target_rad,
                ..
            } => {
                let (ax1, ay1) = self.point_xy(*a1, x, var_map);
                let (ax2, ay2) = self.point_xy(*a2, x, var_map);
                let (bx1, by1) = self.point_xy(*b1, x, var_map);
                let (bx2, by2) = self.point_xy(*b2, x, var_map);
                let dax = ax2 - ax1;
                let day = ay2 - ay1;
                let dbx = bx2 - bx1;
                let dby = by2 - by1;
                let la = (dax * dax + day * day).sqrt().max(1e-9);
                let lb = (dbx * dbx + dby * dby).sqrt().max(1e-9);
                let uax = dax / la;
                let uay = day / la;
                let ubx = dbx / lb;
                let uby = dby / lb;
                let theta = (uax * uby - uay * ubx).atan2(uax * ubx + uay * uby);
                res.push(if measure {
                    theta
                } else {
                    wrap_angle(theta - wrap_angle(*target_rad)) * 10.0
                });
            }
            Constraint::Concentric { edge_a, edge_b, .. } => {
                if let Some((a, b)) = self.edge_center(*edge_a).zip(self.edge_center(*edge_b)) {
                    let (ax, ay) = self.point_xy(a, x, var_map);
                    let (bx, by) = self.point_xy(b, x, var_map);
                    res.extend([ax - bx, ay - by]);
                } else {
                    res.extend([f64::INFINITY; 2]);
                }
            }
            Constraint::Collinear { a1, a2, b1, b2, .. } => {
                if [a1, a2, b1, b2]
                    .into_iter()
                    .all(|&id| id < self.points.len())
                {
                    let (ax, ay) = self.point_xy(*a1, x, var_map);
                    let (bx, by) = self.point_xy(*a2, x, var_map);
                    let (dx, dy) = (bx - ax, by - ay);
                    let len = dx.hypot(dy);
                    if len > cad_math::tolerance::ZERO_LENGTH_EPSILON_MM {
                        for point in [b1, b2] {
                            let (px, py) = self.point_xy(*point, x, var_map);
                            res.push((px - ax) * (dy / len) - (py - ay) * (dx / len));
                        }
                        return;
                    }
                }
                res.extend([f64::INFINITY; 2]);
            }
            Constraint::Midpoint {
                point,
                line_p1,
                line_p2,
                ..
            } => {
                if [point, line_p1, line_p2]
                    .into_iter()
                    .all(|&id| id < self.points.len())
                {
                    let (px, py) = self.point_xy(*point, x, var_map);
                    let (ax, ay) = self.point_xy(*line_p1, x, var_map);
                    let (bx, by) = self.point_xy(*line_p2, x, var_map);
                    res.extend([px - ax.midpoint(bx), py - ay.midpoint(by)]);
                } else {
                    res.extend([f64::INFINITY; 2]);
                }
            }
            Constraint::PointOnCircle { point, edge_id, .. } => {
                if let Some(center) = self.edge_center(*edge_id)
                    && *point < self.points.len()
                    && let Some(radius) = self.edge_radius(*edge_id, x, var_map)
                {
                    res.push(self.point_distance(*point, center, x, var_map) - radius);
                } else {
                    res.push(f64::INFINITY);
                }
            }
            Constraint::WithRole { .. } => unreachable!(),
        }
    }

    fn measure_driven(&self, x: &[f64], lookup: &VarLookup<'_>) -> Vec<DrivenMeasurement> {
        self.constraints
            .iter()
            .filter(|c| c.role() == ConstraintRole::Driven)
            .map(|c| {
                let mut values = Vec::new();
                self.eval_constraint(c, x, lookup, true, &mut values);
                DrivenMeasurement {
                    name: c.name().to_owned(),
                    values: values
                        .into_iter()
                        .map(|value| value.is_finite().then_some(value))
                        .collect(),
                }
            })
            .collect()
    }

    fn named_residuals(&self, raw: &[f64], sources: &[Option<usize>]) -> Vec<ConstraintResidual> {
        let mut out = Vec::new();
        for g in &self.geoms {
            if let SketchGeom::Arc { id, .. } = g {
                out.push(ConstraintResidual {
                    name: format!("arc_{id}_equal_radius"),
                    residual: raw[out.len()].abs(),
                });
            }
        }
        let explicit_start = out.len();
        let mut magnitudes = vec![0.0_f64; self.constraints.len()];
        for (&residual, &source) in raw.iter().zip(sources).skip(explicit_start) {
            if let Some(index) = source {
                magnitudes[index] = magnitudes[index].max(residual.abs());
            }
        }
        out.extend(
            self.constraints
                .iter()
                .zip(magnitudes)
                .filter(|(c, _)| c.role() == ConstraintRole::Driving)
                .map(|(c, residual)| ConstraintResidual {
                    name: c.name().to_owned(),
                    residual,
                }),
        );
        out
    }

    /// Resolve an arc edge's start, midpoint, end, radius, and signed sweep angle (radians).
    pub fn resolve_arc_sweep(
        &self,
        eid: EdgeId,
        reverse: bool,
    ) -> Result<([f64; 2], [f64; 2], [f64; 2], f64, f64), String> {
        let Some(SketchGeom::Arc {
            p1,
            p2,
            center,
            ccw,
            ..
        }) = self.geoms.get(eid)
        else {
            return Err(format!("sketch edge {eid} is not an arc"));
        };
        let a = self.points[*p1];
        let b = self.points[*p2];
        let c = self.points[*center];
        let (start_p, end_p) = if reverse { (b, a) } else { (a, b) };
        let r = ((start_p.x - c.x).powi(2) + (start_p.y - c.y).powi(2)).sqrt();
        if !r.is_finite() || r <= 1e-6 {
            return Err(format!("degenerate arc {eid} with zero radius"));
        }
        let a1 = (start_p.y - c.y).atan2(start_p.x - c.x);
        let a2 = (end_p.y - c.y).atan2(end_p.x - c.x);
        let dtheta = signed_arc_sweep(a2 - a1, ccw.map(|ccw| ccw ^ reverse));
        let mid_angle = a1 + 0.5 * dtheta;
        let mid_xy = [c.x + r * mid_angle.cos(), c.y + r * mid_angle.sin()];
        Ok((
            [start_p.x, start_p.y],
            mid_xy,
            [end_p.x, end_p.y],
            r,
            dtheta,
        ))
    }

    /// Samples a closed region formed by the given edge IDs into a closed 2D polygon loop.
    /// Strictly validates segment connectivity, closure, positive area, and non-self-intersection (R14).
    pub fn sample_closed_region(
        &self,
        edge_ids: &[EdgeId],
        arc_segments: usize,
    ) -> Result<Vec<[f64; 2]>, String> {
        self.sample_closed_region_with_segments(edge_ids, arc_segments)
            .map(|(poly, _)| poly)
    }

    /// Samples a closed region formed by the given edge IDs and also returns
    /// exact 2D geometric segments (`Line`, 3-point `Arc`, or `Circle`) for
    /// native B-Rep profile extrusion.
    pub fn sample_closed_region_with_segments(
        &self,
        edge_ids: &[EdgeId],
        arc_segments: usize,
    ) -> Result<(Vec<[f64; 2]>, Vec<SketchLoopSegment2D>), String> {
        if edge_ids.is_empty() {
            return Err("empty closed region".to_string());
        }
        // Single circle or rectangle
        if edge_ids.len() == 1 {
            let geom = self
                .geoms
                .get(edge_ids[0])
                .ok_or_else(|| format!("unknown sketch edge id {}", edge_ids[0]))?;
            match geom {
                SketchGeom::Circle { center, radius, .. } => {
                    if *radius <= 1e-6 {
                        return Err("degenerate circle with zero radius".to_string());
                    }
                    let c = self.points[*center];
                    let n = arc_segments.max(24);
                    let mut pts = Vec::with_capacity(n);
                    for i in 0..n {
                        let theta = 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
                        pts.push([c.x + radius * theta.cos(), c.y + radius * theta.sin()]);
                    }
                    let segs = vec![SketchLoopSegment2D::Circle {
                        center: [c.x, c.y],
                        radius: *radius,
                        ccw: true,
                    }];
                    return Ok((pts, segs));
                }
                SketchGeom::Rectangle { corners, .. } => {
                    let poly: Vec<[f64; 2]> = corners
                        .iter()
                        .map(|&pid| [self.points[pid].x, self.points[pid].y])
                        .collect();
                    if polygon_area_2d(&poly) <= 1e-6 {
                        return Err("degenerate rectangle with zero area".to_string());
                    }
                    let segs = (0..poly.len())
                        .map(|i| SketchLoopSegment2D::Line {
                            start: poly[i],
                            end: poly[(i + 1) % poly.len()],
                        })
                        .collect();
                    return Ok((poly, segs));
                }
                SketchGeom::Line { .. } | SketchGeom::Arc { .. } => {
                    return Err(
                        "open sketch contour: a single line or arc cannot form a closed region"
                            .to_string(),
                    );
                }
            }
        }

        const CONN_TOL: f64 = cad_math::tolerance::SKETCH_CLOSURE_TOLERANCE_MM;
        let mut poly: Vec<[f64; 2]> = Vec::new();
        let mut segs_out: Vec<SketchLoopSegment2D> = Vec::with_capacity(edge_ids.len());
        let mut loop_start: Option<[f64; 2]> = None;
        let mut cur_end: Option<[f64; 2]> = None;

        for (idx, &eid) in edge_ids.iter().enumerate() {
            let geom = self
                .geoms
                .get(eid)
                .ok_or_else(|| format!("unknown sketch edge id {eid}"))?;
            match geom {
                SketchGeom::Line { p1, p2, .. } => {
                    let a = [self.points[*p1].x, self.points[*p1].y];
                    let b = [self.points[*p2].x, self.points[*p2].y];
                    if idx == 0 {
                        loop_start = Some(a);
                        poly.push(a);
                        poly.push(b);
                        cur_end = Some(b);
                        segs_out.push(SketchLoopSegment2D::Line { start: a, end: b });
                    } else {
                        let prev = cur_end.unwrap();
                        if dist2(prev, a) <= CONN_TOL {
                            poly.push(b);
                            cur_end = Some(b);
                            segs_out.push(SketchLoopSegment2D::Line { start: a, end: b });
                        } else if dist2(prev, b) <= CONN_TOL {
                            poly.push(a);
                            cur_end = Some(a);
                            segs_out.push(SketchLoopSegment2D::Line { start: b, end: a });
                        } else {
                            return Err(format!(
                                "open sketch contour: edge {idx} is disconnected from previous edge"
                            ));
                        }
                    }
                }
                SketchGeom::Arc {
                    p1,
                    p2,
                    center,
                    ccw,
                    ..
                } => {
                    let a = self.points[*p1];
                    let b = self.points[*p2];
                    let c = self.points[*center];
                    let a_pt = [a.x, a.y];
                    let b_pt = [b.x, b.y];
                    let reverse = if idx == 0 {
                        loop_start = Some(a_pt);
                        poly.push(a_pt);
                        false
                    } else {
                        let prev = cur_end.unwrap();
                        if dist2(prev, a_pt) <= CONN_TOL {
                            false
                        } else if dist2(prev, b_pt) <= CONN_TOL {
                            true
                        } else {
                            return Err(format!(
                                "open sketch contour: arc {idx} is disconnected from previous edge"
                            ));
                        }
                    };

                    let (start_xy, _mid_xy, end_xy, r, dtheta) =
                        self.resolve_arc_sweep(eid, reverse)?;
                    let a1 = (start_xy[1] - c.y).atan2(start_xy[0] - c.x);
                    let mut chosen_dtheta = dtheta;
                    let mut segs = (((chosen_dtheta.abs() / std::f64::consts::PI)
                        * (arc_segments as f64))
                        .ceil() as usize)
                        .max(8);
                    if ccw.is_none() && edge_ids.len() >= 3 {
                        let alt_dtheta = if dtheta >= 0.0 {
                            dtheta - 2.0 * std::f64::consts::PI
                        } else {
                            dtheta + 2.0 * std::f64::consts::PI
                        };
                        let mut test_short = poly.clone();
                        for s in 1..=segs {
                            let t = (s as f64) / (segs as f64);
                            let th = a1 + dtheta * t;
                            test_short.push([c.x + r * th.cos(), c.y + r * th.sin()]);
                        }
                        if has_self_intersection_2d(&test_short) {
                            let alt_segs = (((alt_dtheta.abs() / std::f64::consts::PI)
                                * (arc_segments as f64))
                                .ceil() as usize)
                                .max(8);
                            let mut test_alt = poly.clone();
                            for s in 1..=alt_segs {
                                let t = (s as f64) / (alt_segs as f64);
                                let th = a1 + alt_dtheta * t;
                                test_alt.push([c.x + r * th.cos(), c.y + r * th.sin()]);
                            }
                            if !has_self_intersection_2d(&test_alt) {
                                chosen_dtheta = alt_dtheta;
                                segs = alt_segs;
                            }
                        }
                    }
                    let mid_theta = a1 + 0.5 * chosen_dtheta;
                    let mid_xy = [c.x + r * mid_theta.cos(), c.y + r * mid_theta.sin()];
                    segs_out.push(SketchLoopSegment2D::Arc {
                        start: start_xy,
                        mid: mid_xy,
                        end: end_xy,
                    });
                    for s in 1..=segs {
                        let t = (s as f64) / (segs as f64);
                        let theta = a1 + chosen_dtheta * t;
                        poly.push([c.x + r * theta.cos(), c.y + r * theta.sin()]);
                    }
                    cur_end = Some(end_xy);
                }
                SketchGeom::Circle { .. } | SketchGeom::Rectangle { .. } => {
                    return Err(
                        "circle/rectangle cannot be mixed inside multi-edge region".to_string()
                    );
                }
            }
        }

        // Strict end-to-start closure check
        match (loop_start, cur_end) {
            (Some(s), Some(e)) if dist2(s, e) <= CONN_TOL => {
                poly.pop();
            }
            (Some(s), Some(e)) => {
                return Err(format!(
                    "open sketch contour: end ({:.3}, {:.3}) does not close to start ({:.3}, {:.3})",
                    e[0], e[1], s[0], s[1]
                ));
            }
            _ => return Err("empty closed region".to_string()),
        }

        if poly.len() < 3 {
            return Err("closed region has fewer than 3 vertices".to_string());
        }
        if has_self_intersection_2d(&poly) {
            return Err("closed region is self-intersecting".to_string());
        }
        if polygon_area_2d(&poly) <= 1e-4 {
            return Err("closed region has zero or degenerate area".to_string());
        }
        Ok((poly, segs_out))
    }
}

struct ArcTangentContact {
    constraint_index: usize,
    p1: PointId,
    p2: PointId,
    center: PointId,
    ccw: Option<bool>,
    point: PointId,
}

struct SolverVariables {
    map: Vec<(VarKind, usize)>,
    values: Vec<f64>,
    point_vars: Vec<(Option<usize>, Option<usize>)>,
    circle_vars: Vec<Option<usize>>,
}

impl SolverVariables {
    fn new(sketch: &SketchSystem) -> Self {
        let mut variables = Self {
            map: Vec::new(),
            values: Vec::new(),
            point_vars: vec![(None, None); sketch.points.len()],
            circle_vars: vec![None; sketch.geoms.len()],
        };
        for point in &sketch.points {
            if !point.fixed {
                let x = variables.map.len();
                variables
                    .map
                    .extend([(VarKind::PointX, point.id), (VarKind::PointY, point.id)]);
                let position = sketch.points[point.id];
                variables.values.extend([position.x, position.y]);
                variables.point_vars[point.id] = (Some(x), Some(x + 1));
            }
        }
        for geom in &sketch.geoms {
            if let SketchGeom::Circle {
                id,
                radius,
                radius_fixed: false,
                ..
            } = geom
            {
                let radius_index = variables.map.len();
                variables.map.push((VarKind::CircleRadius, *id));
                variables.values.push(positive_circle_radius(*radius));
                variables.circle_vars[*id] = Some(radius_index);
            }
        }
        variables
    }

    fn lookup(&self) -> VarLookup<'_> {
        VarLookup {
            point_vars: &self.point_vars,
            circle_vars: &self.circle_vars,
        }
    }
}

struct VarLookup<'a> {
    point_vars: &'a [(Option<usize>, Option<usize>)],
    circle_vars: &'a [Option<usize>],
}

fn polygon_area_2d(pts: &[[f64; 2]]) -> f64 {
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let j = (i + 1) % pts.len();
        sum += pts[i][0] * pts[j][1] - pts[j][0] * pts[i][1];
    }
    0.5 * sum.abs()
}

fn has_self_intersection_2d(poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    if n < 4 {
        return false;
    }
    for i in 0..n {
        let i_next = (i + 1) % n;
        for j in (i + 2)..n {
            let j_next = (j + 1) % n;
            if j_next == i {
                continue;
            }
            if segments_properly_intersect(poly[i], poly[i_next], poly[j], poly[j_next]) {
                return true;
            }
        }
    }
    false
}

fn segments_properly_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let orient = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| -> f64 {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    o1 * o2 < -1e-9 && o3 * o4 < -1e-9
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VarKind {
    PointX,
    PointY,
    CircleRadius,
}

fn wrap_angle(angle: f64) -> f64 {
    use std::f64::consts::{PI, TAU};

    let angle = angle % TAU;
    if angle > PI {
        angle - TAU
    } else if angle <= -PI {
        angle + TAU
    } else {
        angle
    }
}

fn signed_arc_sweep(delta: f64, ccw: Option<bool>) -> f64 {
    use std::f64::consts::TAU;

    let Some(ccw) = ccw else {
        return wrap_angle(delta);
    };
    let sweep = delta.rem_euclid(TAU);
    if ccw {
        if sweep <= 1e-9 { TAU } else { sweep }
    } else if sweep <= 1e-9 {
        -TAU
    } else {
        sweep - TAU
    }
}

fn arc_range_residual(radius: f64, start: f64, end: f64, angle: f64, ccw: Option<bool>) -> f64 {
    use cad_math::tolerance::{ANGULAR_TOLERANCE_RAD, LINEAR_TOLERANCE_MM};
    use std::f64::consts::TAU;

    let sweep = signed_arc_sweep(end - start, ccw);
    let progress = ((angle - start) * sweep.signum()).rem_euclid(TAU);
    if !progress.is_finite() || !sweep.is_finite() || !radius.is_finite() {
        return f64::INFINITY;
    }
    let radius = radius.max(LINEAR_TOLERANCE_MM);
    let tol = ANGULAR_TOLERANCE_RAD.min(LINEAR_TOLERANCE_MM / radius);
    let past_end = progress - sweep.abs() - tol;
    let before_start = TAU - progress - tol;
    if past_end <= 0.0 || before_start <= 0.0 {
        return 0.0;
    }

    // Blend the two endpoint distances to avoid a cusp halfway across the gap.
    // The quadratic ramp gives a zero slope at either end of the allowed span.
    let overshoot = past_end * (before_start / (past_end + before_start));
    radius * overshoot * (overshoot / (overshoot + tol))
}

fn positive_circle_radius(radius: f64) -> f64 {
    if radius.is_finite() {
        radius.abs().max(1e-4)
    } else {
        radius
    }
}

fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

fn norm(a: &[f64]) -> f64 {
    dot(a, a).sqrt()
}

fn rms_norm(residuals: &[f64], equation_count: usize) -> f64 {
    // Satisfied range inequalities should not dilute the equality residuals.
    (dot(residuals, residuals) / equation_count.max(1) as f64).sqrt()
}

fn solve_linear_system(a: &mut [Vec<f64>], b: &mut [f64]) -> Option<Vec<f64>> {
    let n = b.len();
    for i in 0..n {
        let mut max_row = i;
        let mut max_val = a[i][i].abs();
        for r in (i + 1)..n {
            if a[r][i].abs() > max_val {
                max_val = a[r][i].abs();
                max_row = r;
            }
        }
        if max_val < 1e-14 {
            return None;
        }
        if max_row != i {
            a.swap(i, max_row);
            b.swap(i, max_row);
        }
        let pivot = a[i][i];
        for r in (i + 1)..n {
            let factor = a[r][i] / pivot;
            if factor.abs() < 1e-16 {
                continue;
            }
            for c in i..n {
                a[r][c] -= factor * a[i][c];
            }
            b[r] -= factor * b[i];
        }
    }
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let mut sum = b[i];
        for c in (i + 1)..n {
            sum -= a[i][c] * x[c];
        }
        x[i] = sum / a[i][i];
    }
    Some(x)
}
