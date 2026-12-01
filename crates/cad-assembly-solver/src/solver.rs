//! Damped Levenberg-Marquardt solver for 6-DOF assembly mates.
//!
//! Free poses store translations and rotation matrices. Each iteration builds a
//! centred finite-difference Jacobian in assembly-frame tangent coordinates
//! `[Δtx, Δty, Δtz, ωx, ωy, ωz]` (millimetres and radians), then solves
//! `(Jᵀ J + λ I) Δx = -Jᵀ r` using dense elimination or sparse block CG.
//! `continuation_steps` walks scalar mate targets from the measured initial
//! value to the requested value, warm-starting each stage from the last one.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};

use cad_math::Mat3;
use serde::{Deserialize, Serialize};

use crate::mates::{
    AnchorRef, AssemblyMate, AssemblyMateKind, MateAnchor, ResidualKind, anchors_of, blend_target,
    initial_scalar, push_residuals, world_anchor,
};
use crate::pose::{self, AssemblyComponent, RigidPose};

/// Knobs for one assembly solve.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SolveConfig {
    /// Maximum Levenberg-Marquardt iterations in each continuation stage.
    pub max_iters: usize,
    /// Euclidean residual norm that counts as converged.
    pub residual_tol: f64,
    /// Initial damping added to the diagonal of `Jᵀ J`.
    pub initial_lambda: f64,
    /// Homotopy stages from the measured mates to the requested targets.
    ///
    /// `0` and `1` both solve the requested targets in a single stage.
    pub continuation_steps: usize,
}

impl Default for SolveConfig {
    fn default() -> Self {
        Self {
            max_iters: 40,
            residual_tol: 1e-8,
            initial_lambda: 1e-3,
            continuation_steps: 4,
        }
    }
}

/// Pose solution and mate diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolveReport {
    /// True when the Euclidean residual is at or below [`SolveConfig::residual_tol`].
    pub converged: bool,
    /// Levenberg-Marquardt iterations summed across continuation stages.
    pub iterations: usize,
    /// Euclidean norm of the weighted residual vector.
    pub final_residual: f64,
    /// Solved pose of every component, including grounded ones.
    pub solved_poses: BTreeMap<String, RigidPose>,
    /// Euclidean norm of each mate's weighted residual block.
    pub mate_residuals: BTreeMap<String, f64>,
    /// Dimension of the numerical nullspace of the final Jacobian.
    ///
    /// This is the count of free motions left after the mates are applied,
    /// not the number of optimization variables.
    pub free_dof: usize,
    /// Mate ids that still carry residual after a solve that did not converge.
    pub conflicting_mates: Vec<String>,
}

/// Why a system could not be solved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AssemblySolverError {
    /// Two components share an id.
    #[error("duplicate component id `{0}`")]
    DuplicateComponent(String),

    /// Two mates share an id.
    #[error("duplicate mate id `{0}`")]
    DuplicateMate(String),

    /// A mate names a component that is not in the system.
    #[error("mate `{mate}` references unknown component `{component}`")]
    UnknownComponent { mate: String, component: String },

    /// An anchor axis has zero length, so its direction is undefined.
    #[error("mate `{mate}` has a zero-length axis on component `{component}`")]
    DegenerateAxis { mate: String, component: String },

    /// A numeric field on a component or mate is not finite.
    #[error("non-finite value in {0}")]
    NonFinite(&'static str),

    /// `SolveConfig` contains a value the solver cannot use.
    #[error("invalid solve config: {0}")]
    InvalidConfig(&'static str),
}

/// Components, mates, and the pose solver.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssemblySystem {
    pub components: Vec<AssemblyComponent>,
    pub mates: Vec<crate::mates::AssemblyMate>,
}

impl AssemblySystem {
    pub fn new(components: Vec<AssemblyComponent>, mates: Vec<AssemblyMate>) -> Self {
        Self { components, mates }
    }

    /// Solve mate residuals for every component that is not grounded.
    pub fn solve(&self, config: &SolveConfig) -> Result<SolveReport, AssemblySolverError> {
        validate_config(config)?;
        let model = Model::prepare(self)?;
        let components = connected_free_components(&model);

        let mut poses = model.template.clone();
        let mut iterations = 0usize;
        let mut free_dof = 0usize;

        if components.is_empty() {
            // Only grounded components exist.
        } else if components.len() == 1 && components[0].1.len() == model.mates.len() {
            (poses, iterations, free_dof) = solve_model(&model, config);
        } else {
            let mut active_submodels = Vec::new();
            for (free_comp_indices, sub_mate_indices) in components {
                if sub_mate_indices.is_empty() {
                    free_dof += free_comp_indices.len() * 6;
                } else {
                    active_submodels.push(SubProblem::build(
                        &model,
                        free_comp_indices,
                        sub_mate_indices,
                    ));
                }
            }

            let solve_sub = |sub: &SubProblem| -> SubSolution {
                let (sub_poses, sub_iters, sub_dof) = solve_model(&sub.model, config);
                let solved_free: Vec<(usize, RigidPose)> = sub
                    .model
                    .free_components
                    .iter()
                    .map(|&local_idx| {
                        let global_comp = sub.local_to_global[local_idx];
                        (global_comp, sub_poses[local_idx])
                    })
                    .collect();
                SubSolution {
                    iterations: sub_iters,
                    free_dof: sub_dof,
                    solved_free,
                }
            };

            let solutions = if active_submodels.len() >= 2 {
                let workers = active_submodels.len().min(available_workers());
                let next_idx = AtomicUsize::new(0);
                let dispatch = tracing::dispatcher::get_default(|d| d.clone());
                let mut ordered: Vec<Option<SubSolution>> =
                    (0..active_submodels.len()).map(|_| None).collect();
                let chunks = std::thread::scope(|scope| {
                    let mut handles = Vec::with_capacity(workers);
                    for _ in 0..workers {
                        handles.push(scope.spawn(|| {
                            tracing::dispatcher::with_default(&dispatch, || {
                                let mut local = Vec::new();
                                loop {
                                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                                    if idx >= active_submodels.len() {
                                        break;
                                    }
                                    local.push((idx, solve_sub(&active_submodels[idx])));
                                }
                                local
                            })
                        }));
                    }
                    let mut all = Vec::with_capacity(active_submodels.len());
                    for handle in handles {
                        if let Ok(part) = handle.join() {
                            all.extend(part);
                        }
                    }
                    all
                });
                for (idx, sol) in chunks {
                    ordered[idx] = Some(sol);
                }
                ordered.into_iter().flatten().collect::<Vec<_>>()
            } else {
                active_submodels.iter().map(solve_sub).collect()
            };

            for sol in solutions {
                iterations += sol.iterations;
                free_dof += sol.free_dof;
                for (comp_idx, pose) in sol.solved_free {
                    poses[comp_idx] = pose;
                }
            }
        }

        let blocks = model.residual_blocks(&poses, 1.0);
        let flat = flatten_blocks(&blocks);
        let final_residual = l2(&flat);
        let converged = final_residual.is_finite() && final_residual <= config.residual_tol;

        let mut mate_residuals = BTreeMap::new();
        let mut conflicting_mates = Vec::new();
        for (id, block) in &blocks {
            let norm = l2(block);
            if !converged && norm > config.residual_tol {
                conflicting_mates.push(id.clone());
            }
            mate_residuals.insert(id.clone(), norm);
        }
        conflicting_mates.sort();

        let mut solved_poses = BTreeMap::new();
        for (component, pose) in self.components.iter().zip(poses.iter()) {
            solved_poses.insert(component.id.clone(), *pose);
        }

        Ok(SolveReport {
            converged,
            iterations,
            final_residual,
            solved_poses,
            mate_residuals,
            free_dof,
            conflicting_mates,
        })
    }
}

struct PreparedMate {
    id: String,
    weight: f64,
    kind: ResidualKind,
    /// Measured scalar at the initial pose. `None` for alignment-only mates.
    initial_scalar: Option<f64>,
}

struct Model {
    template: Vec<RigidPose>,
    /// Component indices that contribute six free variables, in input order.
    free_components: Vec<usize>,
    /// Inverse map `component_index -> Option<free_slot>`.
    free_slot_of: Vec<Option<usize>>,
    mates: Vec<PreparedMate>,
    /// Deduplicated mate indices incident to each free component slot.
    incident_mates: Vec<Vec<usize>>,
    /// Starting row offset of each mate in the stacked residual vector.
    mate_row_offsets: Vec<usize>,
    total_rows: usize,
}

impl Model {
    fn from_parts(
        template: Vec<RigidPose>,
        free_components: Vec<usize>,
        mates: Vec<PreparedMate>,
    ) -> Self {
        let mut free_slot_of = vec![None; template.len()];
        for (slot, &comp_idx) in free_components.iter().enumerate() {
            free_slot_of[comp_idx] = Some(slot);
        }
        let mut incident_mates = vec![Vec::new(); free_components.len()];
        let mut mate_row_offsets = Vec::with_capacity(mates.len());
        let mut row_cursor = 0usize;
        for (mate_idx, mate) in mates.iter().enumerate() {
            mate_row_offsets.push(row_cursor);
            row_cursor += mate_residual_len(&mate.kind);
            let (comp_a, comp_b) = mate_components(&mate.kind);
            if let Some(slot_a) = free_slot_of[comp_a] {
                incident_mates[slot_a].push(mate_idx);
            }
            if comp_b != comp_a
                && let Some(slot_b) = free_slot_of[comp_b]
            {
                incident_mates[slot_b].push(mate_idx);
            }
        }
        Self {
            template,
            free_components,
            free_slot_of,
            mates,
            incident_mates,
            mate_row_offsets,
            total_rows: row_cursor,
        }
    }

    fn prepare(system: &AssemblySystem) -> Result<Self, AssemblySolverError> {
        let mut seen_components = BTreeSet::new();
        let mut index_of = BTreeMap::new();
        for (index, component) in system.components.iter().enumerate() {
            if !seen_components.insert(component.id.clone()) {
                return Err(AssemblySolverError::DuplicateComponent(
                    component.id.clone(),
                ));
            }
            if !pose_is_finite(&component.pose) {
                return Err(AssemblySolverError::NonFinite("component pose"));
            }
            index_of.insert(component.id.clone(), index);
        }

        let mut seen_mates = BTreeSet::new();
        let mut mates = Vec::with_capacity(system.mates.len());
        let template: Vec<RigidPose> = system.components.iter().map(|c| c.pose).collect();

        for mate in &system.mates {
            if !seen_mates.insert(mate.id.clone()) {
                return Err(AssemblySolverError::DuplicateMate(mate.id.clone()));
            }
            if !mate.weight.is_finite() {
                return Err(AssemblySolverError::NonFinite("mate weight"));
            }
            if !kind_is_finite(&mate.kind) {
                return Err(AssemblySolverError::NonFinite("mate parameter"));
            }
            let (anchor_a, anchor_b) = anchors_of(&mate.kind);
            let a = resolve_anchor(&mate.id, anchor_a, &index_of)?;
            let b = resolve_anchor(&mate.id, anchor_b, &index_of)?;
            let kind = bind_kind(&mate.kind, a, b);
            let initial_scalar = initial_scalar(&kind, &template);
            mates.push(PreparedMate {
                id: mate.id.clone(),
                weight: mate.weight,
                kind,
                initial_scalar,
            });
        }

        let free_components = system
            .components
            .iter()
            .enumerate()
            .filter_map(|(index, component)| (!component.grounded).then_some(index))
            .collect();

        Ok(Self::from_parts(template, free_components, mates))
    }

    fn residual_blocks(&self, poses: &[RigidPose], t: f64) -> Vec<(String, Vec<f64>)> {
        self.mates
            .iter()
            .map(|mate| {
                let kind = blend_target(mate.kind, mate.initial_scalar, t);
                let mut block = Vec::new();
                push_residuals(&kind, poses, mate.weight, &mut block);
                (mate.id.clone(), block)
            })
            .collect()
    }

    fn residuals(&self, poses: &[RigidPose], t: f64) -> Vec<f64> {
        let mut out = Vec::new();
        for mate in &self.mates {
            let kind = blend_target(mate.kind, mate.initial_scalar, t);
            push_residuals(&kind, poses, mate.weight, &mut out);
        }
        out
    }
}

#[derive(Clone, Copy)]
struct PoseState {
    translation_mm: [f64; 3],
    rot_mat: [[f64; 3]; 3],
}

fn solve_model(model: &Model, config: &SolveConfig) -> (Vec<RigidPose>, usize, usize) {
    let mut poses = model.template.clone();
    let mut state: Vec<_> = model
        .free_components
        .iter()
        .map(|&index| PoseState {
            translation_mm: poses[index].translation_mm,
            rot_mat: poses[index].rotation_matrix(),
        })
        .collect();
    let mut iterations = 0;
    let stages = config.continuation_steps.max(1);
    for stage in 1..=stages {
        let t = stage as f64 / stages as f64;
        iterations += levenberg_marquardt(model, &mut state, &mut poses, t, config);
    }
    let jacobian = sparse_finite_difference_jacobian(model, &state, &poses, 1.0);
    let free_dof = sparse_nullity(&jacobian, jacobian.cols);
    (poses, iterations, free_dof)
}

fn levenberg_marquardt(
    model: &Model,
    state: &mut [PoseState],
    poses: &mut [RigidPose],
    t: f64,
    config: &SolveConfig,
) -> usize {
    if model.mates.is_empty() {
        return 0;
    }

    let mut lambda = config.initial_lambda;
    let mut iterations = 0usize;

    while iterations < config.max_iters {
        let residual = model.residuals(poses, t);
        let residual_norm = l2(&residual);
        if !residual_norm.is_finite() {
            break;
        }
        if residual_norm <= config.residual_tol {
            break;
        }

        iterations += 1;
        tracing::trace!(
            component = "cad-assembly-solver",
            operation = "lm_iteration",
            iter = iterations,
            residual_norm,
            lambda,
            t,
            "assembly solver iteration"
        );
        let jacobian = sparse_finite_difference_jacobian(model, state, poses, t);
        let mut accepted = false;
        for _attempt in 0..12 {
            let Some(mut step) = solve_normal_step(&jacobian, &residual, lambda) else {
                lambda = (lambda * 10.0).min(LAMBDA_MAX);
                continue;
            };
            limit_step(&mut step);
            if step.iter().all(|&value| value == 0.0) {
                break;
            }
            if accept_step(
                model,
                state,
                poses,
                &step,
                residual_norm,
                t,
                config.residual_tol,
            ) {
                lambda = (lambda * 0.3).max(LAMBDA_MIN);
                accepted = true;
                break;
            }
            lambda = (lambda * 10.0).min(LAMBDA_MAX);
            if lambda >= LAMBDA_MAX {
                break;
            }
        }
        if !accepted {
            if try_break_symmetry(model, state, poses, &residual, t, config.residual_tol) {
                lambda = config.initial_lambda;
                continue;
            }
            break;
        }
    }

    iterations
}

enum SymmetryMotion {
    Separate { distance: f64, target: f64 },
    Rotate { angle: f64 },
}

#[derive(Clone, Copy)]
struct SymmetryEndpoint {
    component: usize,
    point: [f64; 3],
    axis: [f64; 3],
}

struct SymmetrySeed {
    mate_idx: usize,
    ends: [SymmetryEndpoint; 2],
    motion: SymmetryMotion,
}

impl SymmetrySeed {
    fn detect(mate_idx: usize, kind: &ResidualKind, poses: &[RigidPose]) -> Option<Self> {
        let (a, b) = mate_anchors(kind);
        if a.component_index == b.component_index {
            return None;
        }
        let (pa, na) = world_anchor(&poses[a.component_index], &a);
        let (pb, nb) = world_anchor(&poses[b.component_index], &b);
        let motion = match *kind {
            ResidualKind::Distance { target_mm, .. } => {
                let distance = pose::length(pose::sub(pb, pa));
                if distance > 1e-5 || target_mm < 0.0 || distance == target_mm {
                    return None;
                }
                SymmetryMotion::Separate {
                    distance,
                    target: target_mm,
                }
            }
            ResidualKind::Angle { target_deg, .. } => {
                let sin = pose::length(pose::cross(na, nb));
                if sin > 1e-5 || !(0.0..=180.0).contains(&target_deg) {
                    return None;
                }
                let angle = (target_deg.to_radians() - sin.atan2(pose::dot(na, nb))).abs();
                SymmetryMotion::Rotate { angle }
            }
            ResidualKind::Coincident { anti_aligned, .. } => {
                let sign = if anti_aligned { -1.0 } else { 1.0 };
                if sign * pose::dot(na, nb) > -1.0 + 1e-5 {
                    return None;
                }
                let sin = pose::length(pose::cross(na, nb));
                SymmetryMotion::Rotate {
                    angle: sin.atan2(sign * pose::dot(na, nb)),
                }
            }
            ResidualKind::Coaxial { .. } | ResidualKind::Parallel { .. } => return None,
        };
        Some(Self {
            mate_idx,
            ends: [
                SymmetryEndpoint {
                    component: a.component_index,
                    point: pa,
                    axis: na,
                },
                SymmetryEndpoint {
                    component: b.component_index,
                    point: pb,
                    axis: nb,
                },
            ],
            motion,
        })
    }
}

fn try_break_symmetry(
    model: &Model,
    state: &mut [PoseState],
    poses: &mut [RigidPose],
    residual: &[f64],
    t: f64,
    residual_tol: f64,
) -> bool {
    if state.is_empty() {
        return false;
    }
    let kinds: Vec<_> = model
        .mates
        .iter()
        .map(|mate| blend_target(mate.kind, mate.initial_scalar, t))
        .collect();
    let mate_norms: Vec<_> = kinds
        .iter()
        .zip(&model.mate_row_offsets)
        .map(|(kind, &row)| l2(&residual[row..row + mate_residual_len(kind)]))
        .collect();
    // Several small mate blocks can exceed the requested norm together.
    let mate_tol = residual_tol / (kinds.len() as f64).sqrt();
    let mut seeds: Vec<_> = kinds
        .iter()
        .enumerate()
        .filter(|&(i, _)| mate_norms[i] > mate_tol)
        .filter_map(|(i, kind)| SymmetrySeed::detect(i, kind, poses))
        .collect();
    seeds.sort_by(|a, b| mate_norms[b.mate_idx].total_cmp(&mate_norms[a.mate_idx]));
    if seeds.is_empty() {
        return false;
    }

    let initial_norm = l2(residual);
    let mut search = SymmetrySearch {
        model,
        kinds: &kinds,
        poses,
        state,
        trial_poses: poses.to_vec(),
        trial_residual: Vec::with_capacity(model.total_rows),
        best: Vec::new(),
        best_norm: initial_norm,
        initial_norm,
        residual_tol,
    };
    for seed in &seeds {
        for side in [1, 0] {
            let comp = seed.ends[side].component;
            if model.free_slot_of[comp].is_some() {
                search.try_seed(seed, side, &[comp]);
            }
        }
    }

    if search.best_norm > residual_tol && state.len() > 1 {
        for seed in &seeds {
            for side in [1, 0] {
                let moving = seed.ends[side].component;
                let fixed = seed.ends[1 - side].component;
                if model.free_slot_of[moving].is_none() {
                    continue;
                }
                let active = |i: usize| model.mates[i].weight != 0.0;
                let downstream = free_mate_distances(model, moving, fixed, active);
                let upstream = free_mate_distances(model, fixed, moving, active);
                let coupled = free_mate_distances(model, moving, fixed, |i| {
                    active(i) && mate_norms[i] <= mate_tol
                });
                let groups: [Vec<_>; 4] = [
                    // Keep the whole downstream branch when the mate separates a chain.
                    (0..poses.len())
                        .filter(|&i| downstream[i] != usize::MAX)
                        .collect(),
                    // Try both assignments for vertices equally far from the ends of a loop.
                    (0..poses.len())
                        .filter(|&i| downstream[i] < upstream[i])
                        .collect(),
                    (0..poses.len())
                        .filter(|&i| downstream[i] != usize::MAX && downstream[i] <= upstream[i])
                        .collect(),
                    // A satisfied rigid cluster can be smaller than either free branch.
                    (0..poses.len())
                        .filter(|&i| coupled[i] != usize::MAX)
                        .collect(),
                ];
                for (i, group) in groups.iter().enumerate() {
                    if group.len() > 1 && !groups[..i].contains(group) {
                        search.try_seed(seed, side, group);
                    }
                }
            }
        }
    }

    let best = search.best;
    if best.is_empty() {
        return false;
    }
    for (comp, new_pose) in best {
        poses[comp] = new_pose;
        state[model.free_slot_of[comp].unwrap()] = PoseState {
            translation_mm: new_pose.translation_mm,
            rot_mat: new_pose.rotation_matrix(),
        };
    }
    true
}

fn free_mate_distances(
    model: &Model,
    start: usize,
    blocked: usize,
    follows: impl Fn(usize) -> bool,
) -> Vec<usize> {
    let mut distances = vec![usize::MAX; model.template.len()];
    if model.free_slot_of[start].is_none() {
        return distances;
    }
    distances[start] = 0;
    let mut queue = VecDeque::from([start]);
    while let Some(comp) = queue.pop_front() {
        for &mate_idx in &model.incident_mates[model.free_slot_of[comp].unwrap()] {
            let (a, b) = mate_components(&model.mates[mate_idx].kind);
            let next = if a == comp { b } else { a };
            if next != blocked
                && distances[next] == usize::MAX
                && model.free_slot_of[next].is_some()
                && follows(mate_idx)
            {
                distances[next] = distances[comp] + 1;
                queue.push_back(next);
            }
        }
    }
    distances
}

#[derive(Clone, Copy)]
enum SymmetryKick {
    Translation([f64; 3]),
    Rotation { pivot: [f64; 3], rotation: Mat3 },
}

struct SymmetrySearch<'a> {
    model: &'a Model,
    kinds: &'a [ResidualKind],
    poses: &'a [RigidPose],
    state: &'a [PoseState],
    trial_poses: Vec<RigidPose>,
    trial_residual: Vec<f64>,
    best: Vec<(usize, RigidPose)>,
    best_norm: f64,
    initial_norm: f64,
    residual_tol: f64,
}

const XYZ_AXES: [[f64; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

impl SymmetrySearch<'_> {
    fn try_seed(&mut self, seed: &SymmetrySeed, side: usize, group: &[usize]) {
        let SymmetryEndpoint {
            point: pivot, axis, ..
        } = seed.ends[side];
        let SymmetryEndpoint {
            point: other_pivot,
            axis: other_axis,
            ..
        } = seed.ends[1 - side];
        let (u, v) = ortho_perp_basis(axis);
        let (angle, distances) = match seed.motion {
            SymmetryMotion::Separate { distance, target } => {
                let separation_axis = pose::unit(pose::sub(pivot, other_pivot));
                let distances = [(0.05 * target).min(1.0), (target - distance).abs()];
                self.try_translations(
                    group,
                    [axis, other_axis, u, v, separation_axis]
                        .into_iter()
                        .chain(XYZ_AXES)
                        .chain([
                            pose::unit(pose::add(u, v)),
                            pose::unit(pose::sub(u, v)),
                            pose::unit(pose::add(axis, u)),
                            pose::unit(pose::sub(axis, u)),
                            pose::unit(pose::add(axis, v)),
                            pose::unit(pose::sub(axis, v)),
                        ]),
                    distances,
                );
                (std::f64::consts::FRAC_PI_2, Some(distances))
            }
            SymmetryMotion::Rotate { angle } => {
                let plane_axis = pose::unit(pose::cross(axis, other_axis));
                self.try_rotations(group, pivot, [u, v, plane_axis], angle);
                (angle, None)
            }
        };
        if group.len() == 1 {
            if self.best_norm > self.residual_tol {
                self.try_rotations(
                    group,
                    pivot,
                    XYZ_AXES.into_iter().chain([axis, other_axis]),
                    angle,
                );
            }
            return;
        }
        if self.best_norm == 0.0 {
            return;
        }

        let inv_size = 1.0 / group.len() as f64;
        let centroid = group.iter().fold([0.0; 3], |sum, &comp| {
            pose::add(sum, pose::scale(self.poses[comp].translation_mm, inv_size))
        });
        let long_axis = group
            .iter()
            .map(|&comp| pose::sub(self.poses[comp].translation_mm, centroid))
            .max_by(|&a, &b| pose::dot(a, a).total_cmp(&pose::dot(b, b)))
            .map(pose::unit)
            .unwrap_or([0.0; 3]);
        self.try_rotations(
            group,
            centroid,
            XYZ_AXES.into_iter().chain([long_axis, u, v]),
            angle,
        );
        self.try_rotations(
            group,
            pivot,
            XYZ_AXES.into_iter().chain([axis, other_axis]),
            angle,
        );
        if other_pivot != pivot {
            self.try_rotations(group, other_pivot, [u, v, axis, other_axis], angle);
        }

        // A boundary mate can supply the hinge axis and the point it passes through.
        for &comp in group {
            for &mate_idx in &self.model.incident_mates[self.model.free_slot_of[comp].unwrap()] {
                let kind = &self.kinds[mate_idx];
                if mate_idx == seed.mate_idx
                    || self.model.mates[mate_idx].weight == 0.0
                    || matches!(kind, ResidualKind::Distance { .. })
                {
                    continue;
                }
                let (a, b) = mate_anchors(kind);
                let outside = if a.component_index == comp { b } else { a };
                if group.binary_search(&outside.component_index).is_err() {
                    let (point, axis) =
                        world_anchor(&self.poses[outside.component_index], &outside);
                    if let Some(distances) = distances
                        && matches!(kind, ResidualKind::Coaxial { .. })
                    {
                        self.try_translations(group, [axis], distances);
                    }
                    let pivot = if matches!(kind, ResidualKind::Parallel { .. }) {
                        centroid
                    } else {
                        point
                    };
                    self.try_rotations(group, pivot, [axis], angle);
                }
            }
        }
    }

    fn try_translations(
        &mut self,
        group: &[usize],
        axes: impl IntoIterator<Item = [f64; 3]>,
        distances: [f64; 2],
    ) {
        for axis in axes {
            if axis == [0.0; 3] || !pose::finite3(axis) {
                continue;
            }
            for distance in distances.into_iter().filter(|&d| d > 0.0) {
                for delta in [distance, -distance] {
                    self.consider(group, SymmetryKick::Translation(pose::scale(axis, delta)));
                }
            }
        }
    }

    fn try_rotations(
        &mut self,
        group: &[usize],
        pivot: [f64; 3],
        axes: impl IntoIterator<Item = [f64; 3]>,
        target_angle: f64,
    ) {
        use std::f64::consts::{FRAC_PI_2, PI};
        let angles = [
            target_angle,
            -target_angle,
            0.1,
            -0.1,
            0.5,
            -0.5,
            FRAC_PI_2,
            -FRAC_PI_2,
            PI,
        ];
        for axis in axes {
            if axis == [0.0; 3] || !pose::finite3(axis) {
                continue;
            }
            for (i, &angle) in angles.iter().enumerate() {
                if angle != 0.0 && !angles[..i].contains(&angle) {
                    let rotation = Mat3::so3_exp(pose::scale(axis, angle));
                    self.consider(group, SymmetryKick::Rotation { pivot, rotation });
                }
            }
        }
    }

    fn consider(&mut self, group: &[usize], kick: SymmetryKick) {
        if self.best_norm == 0.0 {
            return;
        }
        for &comp in group {
            let base = self.state[self.model.free_slot_of[comp].unwrap()];
            self.trial_poses[comp] = match kick {
                SymmetryKick::Translation(delta) => RigidPose {
                    translation_mm: pose::add(base.translation_mm, delta),
                    ..self.poses[comp]
                },
                SymmetryKick::Rotation { pivot, rotation } => {
                    let translated = pose::add(
                        pivot,
                        rotation.mul_vec(pose::sub(base.translation_mm, pivot)),
                    );
                    let rotated =
                        pose::orthonormalize_mat3(pose::mat3_mul(rotation.m, base.rot_mat));
                    RigidPose::from_matrix(translated, rotated)
                }
            };
        }
        if group
            .iter()
            .all(|&comp| pose_is_finite(&self.trial_poses[comp]))
        {
            self.trial_residual.clear();
            for (kind, mate) in self.kinds.iter().zip(&self.model.mates) {
                push_residuals(
                    kind,
                    &self.trial_poses,
                    mate.weight,
                    &mut self.trial_residual,
                );
            }
            let norm = l2(&self.trial_residual);
            // Stream the residual ranking. Equal scores keep the first candidate in seed order.
            if norm < self.best_norm
                && residual_improved(norm, self.initial_norm, self.residual_tol)
            {
                self.best_norm = norm;
                self.best.clear();
                self.best
                    .extend(group.iter().map(|&comp| (comp, self.trial_poses[comp])));
            }
        }
        for &comp in group {
            self.trial_poses[comp] = self.poses[comp];
        }
    }
}

fn residual_improved(next: f64, current: f64, tol: f64) -> bool {
    // Ignore roundoff-sized progress above tolerance without an absolute cutoff.
    next.is_finite() && (next <= tol || current - next > 8.0 * f64::EPSILON * current)
}

fn ortho_perp_basis(axis: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let unit_ax = pose::unit(axis);
    if unit_ax == [0.0; 3] {
        return ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    }
    let ref_v = if unit_ax[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let u = pose::unit(pose::cross(ref_v, unit_ax));
    let v = pose::unit(pose::cross(unit_ax, u));
    (u, v)
}

fn accept_step(
    model: &Model,
    state: &mut [PoseState],
    poses: &mut [RigidPose],
    step: &[f64],
    residual_norm: f64,
    t: f64,
    residual_tol: f64,
) -> bool {
    if !step.iter().all(|v| v.is_finite()) {
        return false;
    }
    let mut candidate = state.to_vec();
    let mut trial_poses = poses.to_vec();
    let mut scale = 1.0;
    for _halving in 0..8 {
        for ((&index, base), (trial, delta)) in model
            .free_components
            .iter()
            .zip(state.iter())
            .zip(candidate.iter_mut().zip(step.chunks_exact(6)))
        {
            let translation_delta = [delta[0], delta[1], delta[2]];
            let translation_mm =
                pose::add(base.translation_mm, pose::scale(translation_delta, scale));
            let omega = pose::scale([delta[3], delta[4], delta[5]], scale);
            let rot_mat = if omega == [0.0; 3] {
                trial_poses[index] = RigidPose {
                    translation_mm,
                    ..poses[index]
                };
                base.rot_mat
            } else {
                let rot_mat =
                    pose::orthonormalize_mat3(pose::mat3_mul(pose::so3_exp(omega), base.rot_mat));
                trial_poses[index] = RigidPose::from_matrix(translation_mm, rot_mat);
                rot_mat
            };
            *trial = PoseState {
                translation_mm,
                rot_mat,
            };
        }
        if candidate
            .iter()
            .all(|pose| pose::finite3(pose.translation_mm))
        {
            let next_norm = l2(&model.residuals(&trial_poses, t));
            if residual_improved(next_norm, residual_norm, residual_tol) {
                state.copy_from_slice(&candidate);
                poses.copy_from_slice(&trial_poses);
                return true;
            }
        }
        scale *= 0.5;
    }
    false
}

const SPARSE_JACOBIAN_PAR_COLS: usize = 48;
const SPARSE_SOLVE_MIN_COLS: usize = 96;

#[derive(Clone, Copy)]
struct SparseEntry {
    row: usize,
    value: f64,
}

struct SparseJacobian {
    rows: usize,
    cols: usize,
    columns: Vec<Vec<SparseEntry>>,
}

impl SparseJacobian {
    fn to_dense(&self) -> Vec<Vec<f64>> {
        let mut dense = vec![vec![0.0; self.cols]; self.rows];
        for (col, entries) in self.columns.iter().enumerate() {
            for &entry in entries {
                dense[entry.row][col] = entry.value;
            }
        }
        dense
    }

    fn mul_vec(&self, x: &[f64], y: &mut [f64]) {
        y.fill(0.0);
        for (col, entries) in self.columns.iter().enumerate() {
            let x_c = x[col];
            if x_c == 0.0 {
                continue;
            }
            for &entry in entries {
                y[entry.row] += entry.value * x_c;
            }
        }
    }

    fn mul_transpose_vec(&self, v: &[f64], out: &mut [f64]) {
        for (value, entries) in out.iter_mut().zip(&self.columns) {
            *value = entries.iter().map(|entry| entry.value * v[entry.row]).sum();
        }
    }
}

fn available_workers() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .max(1)
}

fn mate_residual_len(kind: &ResidualKind) -> usize {
    match kind {
        ResidualKind::Coaxial { .. } => 6,
        ResidualKind::Coincident { .. } => 4,
        ResidualKind::Distance { .. } | ResidualKind::Angle { .. } => 1,
        ResidualKind::Parallel { .. } => 3,
    }
}

fn mate_components(kind: &ResidualKind) -> (usize, usize) {
    let (a, b) = mate_anchors(kind);
    (a.component_index, b.component_index)
}

fn mate_anchors(kind: &ResidualKind) -> (AnchorRef, AnchorRef) {
    match *kind {
        ResidualKind::Coaxial { a, b }
        | ResidualKind::Coincident { a, b, .. }
        | ResidualKind::Distance { a, b, .. }
        | ResidualKind::Parallel { a, b }
        | ResidualKind::Angle { a, b, .. } => (a, b),
    }
}

fn remap_kind(kind: ResidualKind, map_comp: &dyn Fn(usize) -> usize) -> ResidualKind {
    let remap_anchor = |mut anchor: AnchorRef| -> AnchorRef {
        anchor.component_index = map_comp(anchor.component_index);
        anchor
    };
    match kind {
        ResidualKind::Coaxial { a, b } => ResidualKind::Coaxial {
            a: remap_anchor(a),
            b: remap_anchor(b),
        },
        ResidualKind::Coincident {
            a,
            b,
            offset_mm,
            anti_aligned,
        } => ResidualKind::Coincident {
            a: remap_anchor(a),
            b: remap_anchor(b),
            offset_mm,
            anti_aligned,
        },
        ResidualKind::Distance { a, b, target_mm } => ResidualKind::Distance {
            a: remap_anchor(a),
            b: remap_anchor(b),
            target_mm,
        },
        ResidualKind::Parallel { a, b } => ResidualKind::Parallel {
            a: remap_anchor(a),
            b: remap_anchor(b),
        },
        ResidualKind::Angle { a, b, target_deg } => ResidualKind::Angle {
            a: remap_anchor(a),
            b: remap_anchor(b),
            target_deg,
        },
    }
}

struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            rank: vec![0; n],
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        let mut root = x;
        while self.parent[root] != root {
            root = self.parent[root];
        }
        while self.parent[x] != root {
            let next = self.parent[x];
            self.parent[x] = root;
            x = next;
        }
        root
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        if self.rank[ra] < self.rank[rb] {
            self.parent[ra] = rb;
        } else if self.rank[ra] > self.rank[rb] {
            self.parent[rb] = ra;
        } else {
            self.parent[rb] = ra;
            self.rank[ra] += 1;
        }
    }
}

fn connected_free_components(model: &Model) -> Vec<(Vec<usize>, Vec<usize>)> {
    let n_free = model.free_components.len();
    if n_free == 0 {
        return Vec::new();
    }
    let mut uf = UnionFind::new(n_free);
    for mate in &model.mates {
        let (comp_a, comp_b) = mate_components(&mate.kind);
        if let (Some(sa), Some(sb)) = (model.free_slot_of[comp_a], model.free_slot_of[comp_b]) {
            uf.union(sa, sb);
        }
    }
    let mut group_idx_of_root: BTreeMap<usize, usize> = BTreeMap::new();
    let mut groups: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
    for (slot, &comp_idx) in model.free_components.iter().enumerate() {
        let root = uf.find(slot);
        let group_idx = match group_idx_of_root.get(&root) {
            Some(&idx) => idx,
            None => {
                let idx = groups.len();
                group_idx_of_root.insert(root, idx);
                groups.push((Vec::new(), Vec::new()));
                idx
            }
        };
        groups[group_idx].0.push(comp_idx);
    }
    for (mate_idx, mate) in model.mates.iter().enumerate() {
        let (comp_a, comp_b) = mate_components(&mate.kind);
        let owner_slot = model.free_slot_of[comp_a].or(model.free_slot_of[comp_b]);
        if let Some(slot) = owner_slot {
            let root = uf.find(slot);
            let group_idx = group_idx_of_root[&root];
            groups[group_idx].1.push(mate_idx);
        }
    }
    groups
}

struct SubProblem {
    model: Model,
    local_to_global: Vec<usize>,
}

struct SubSolution {
    iterations: usize,
    free_dof: usize,
    solved_free: Vec<(usize, RigidPose)>,
}

impl SubProblem {
    fn build(parent: &Model, free_global: Vec<usize>, mate_indices: Vec<usize>) -> Self {
        let mut global_to_local: BTreeMap<usize, usize> = BTreeMap::new();
        let mut local_to_global = Vec::new();
        let mut intern = |g: usize| -> usize {
            if let Some(&l) = global_to_local.get(&g) {
                l
            } else {
                let l = local_to_global.len();
                global_to_local.insert(g, l);
                local_to_global.push(g);
                l
            }
        };

        let free_local: Vec<usize> = free_global.into_iter().map(&mut intern).collect();
        for &mate_idx in &mate_indices {
            let (comp_a, comp_b) = mate_components(&parent.mates[mate_idx].kind);
            intern(comp_a);
            intern(comp_b);
        }
        let template: Vec<RigidPose> = local_to_global
            .iter()
            .map(|&g| parent.template[g])
            .collect();
        let sub_mates: Vec<PreparedMate> = mate_indices
            .into_iter()
            .map(|mate_idx| {
                let mate = &parent.mates[mate_idx];
                PreparedMate {
                    id: mate.id.clone(),
                    weight: mate.weight,
                    kind: remap_kind(mate.kind, &|g| global_to_local[&g]),
                    initial_scalar: mate.initial_scalar,
                }
            })
            .collect();

        Self {
            model: Model::from_parts(template, free_local, sub_mates),
            local_to_global,
        }
    }
}

fn compute_jacobian_column(
    model: &Model,
    state: &[PoseState],
    base_poses: &[RigidPose],
    t: f64,
    col: usize,
) -> Vec<SparseEntry> {
    let slot = col / 6;
    let dof = col % 6;
    let comp_idx = model.free_components[slot];
    let base = state[slot];
    let mut poses = base_poses.to_vec();
    let (plus_pose, minus_pose, span) = if dof < 3 {
        let value = base.translation_mm[dof];
        let step = finite_difference_step(value);
        let mut plus = base_poses[comp_idx];
        let mut minus = plus;
        plus.translation_mm[dof] = value + step;
        minus.translation_mm[dof] = value - step;
        (
            plus,
            minus,
            plus.translation_mm[dof] - minus.translation_mm[dof],
        )
    } else {
        // Centre each rotational column at zero in the current tangent space.
        let step = finite_difference_step(0.0);
        let perturb = |angle| {
            let mut omega = [0.0; 3];
            omega[dof - 3] = angle;
            let rot = pose::mat3_mul(pose::so3_exp(omega), base.rot_mat);
            // Adapt to the mate API at full near-pole precision.
            RigidPose::from_matrix(base.translation_mm, rot)
        };
        (perturb(step), perturb(-step), 2.0 * step)
    };

    let mut entries = Vec::new();
    let mut plus_block = Vec::with_capacity(6);
    let mut minus_block = Vec::with_capacity(6);
    for &mate_idx in &model.incident_mates[slot] {
        let mate = &model.mates[mate_idx];
        let kind = blend_target(mate.kind, mate.initial_scalar, t);
        let row_base = model.mate_row_offsets[mate_idx];

        plus_block.clear();
        poses[comp_idx] = plus_pose;
        push_residuals(&kind, &poses, mate.weight, &mut plus_block);

        minus_block.clear();
        poses[comp_idx] = minus_pose;
        push_residuals(&kind, &poses, mate.weight, &mut minus_block);

        poses[comp_idx] = base_poses[comp_idx];

        let count = plus_block.len().max(minus_block.len());
        for local_r in 0..count {
            let u = plus_block.get(local_r).copied().unwrap_or(0.0);
            let l = minus_block.get(local_r).copied().unwrap_or(0.0);
            let deriv = (u - l) / span;
            if deriv != 0.0 || !deriv.is_finite() {
                entries.push(SparseEntry {
                    row: row_base + local_r,
                    value: deriv,
                });
            }
        }
    }
    entries
}

fn sparse_finite_difference_jacobian(
    model: &Model,
    state: &[PoseState],
    base_poses: &[RigidPose],
    t: f64,
) -> SparseJacobian {
    let rows = model.total_rows;
    let cols = state.len() * 6;
    if rows == 0 || cols == 0 {
        return SparseJacobian {
            rows,
            cols,
            columns: vec![Vec::new(); cols],
        };
    }
    let columns = if cols >= SPARSE_JACOBIAN_PAR_COLS {
        let workers = cols.min(available_workers());
        let next_col = AtomicUsize::new(0);
        let mut ordered = vec![Vec::new(); cols];
        let parts = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                handles.push(scope.spawn(|| {
                    let mut local = Vec::new();
                    loop {
                        let col = next_col.fetch_add(1, Ordering::Relaxed);
                        if col >= cols {
                            break;
                        }
                        local.push((
                            col,
                            compute_jacobian_column(model, state, base_poses, t, col),
                        ));
                    }
                    local
                }));
            }
            let mut all = Vec::with_capacity(cols);
            for handle in handles {
                if let Ok(part) = handle.join() {
                    all.extend(part);
                }
            }
            all
        });
        for (col, entries) in parts {
            ordered[col] = entries;
        }
        ordered
    } else {
        (0..cols)
            .map(|col| compute_jacobian_column(model, state, base_poses, t, col))
            .collect()
    };
    SparseJacobian {
        rows,
        cols,
        columns,
    }
}

fn solve_normal_step(jacobian: &SparseJacobian, residual: &[f64], lambda: f64) -> Option<Vec<f64>> {
    if jacobian.cols >= SPARSE_SOLVE_MIN_COLS {
        if let Some(step) = sparse_block_cg(jacobian, residual, lambda) {
            return Some(step);
        }
    }
    let dense = jacobian.to_dense();
    let (mut normal, mut rhs) = normal_equations(&dense, residual, lambda);
    gaussian_elimination(&mut normal, &mut rhs)
}

fn sparse_block_cg(jacobian: &SparseJacobian, residual: &[f64], lambda: f64) -> Option<Vec<f64>> {
    let cols = jacobian.cols;
    let mut rhs = vec![0.0; cols];
    jacobian.mul_transpose_vec(residual, &mut rhs);
    for value in &mut rhs {
        *value = -*value;
        if !value.is_finite() {
            return None;
        }
    }

    // Build diagonal and 6x6 per-component block-diagonal preconditioner of (Jᵀ J + λ I).
    let n_blocks = cols / 6;
    let mut block_factors = Vec::with_capacity(n_blocks);
    let mut inv_diag = vec![0.0; cols];
    for (col, entries) in jacobian.columns.iter().enumerate() {
        let diag: f64 = entries.iter().map(|e| e.value * e.value).sum::<f64>() + lambda;
        if !diag.is_finite() || diag < 1e-18 {
            return None;
        }
        inv_diag[col] = 1.0 / diag;
    }

    // Factor each independent diagonal block once for all CG iterations.
    for block in 0..n_blocks {
        let base_col = block * 6;
        let mut mat = [[0.0; 6]; 6];
        for i in 0..6 {
            for k in i..6 {
                let ci = &jacobian.columns[base_col + i];
                let ck = &jacobian.columns[base_col + k];
                let mut dot = 0.0;
                let (mut pi, mut pk) = (0, 0);
                while pi < ci.len() && pk < ck.len() {
                    match ci[pi].row.cmp(&ck[pk].row) {
                        std::cmp::Ordering::Less => pi += 1,
                        std::cmp::Ordering::Greater => pk += 1,
                        std::cmp::Ordering::Equal => {
                            dot += ci[pi].value * ck[pk].value;
                            pi += 1;
                            pk += 1;
                        }
                    }
                }
                mat[i][k] = dot;
                mat[k][i] = dot;
            }
            mat[i][i] += lambda;
        }
        block_factors.push(cholesky_factor_6x6(mat).or_else(|| lu_factor_6x6(mat)));
    }

    let apply_precond = |r: &[f64], z: &mut [f64]| {
        let (r_blocks, r_tail) = r.as_chunks::<6>();
        let (z_blocks, z_tail) = z.as_chunks_mut::<6>();
        for (block, factor) in block_factors.iter().enumerate() {
            let r_block = &r_blocks[block];
            z_blocks[block] = match factor {
                Some(factor) => factor.solve(r_block),
                None => std::array::from_fn(|i| inv_diag[block * 6 + i] * r_block[i]),
            };
        }
        for (i, (zi, ri)) in z_tail.iter_mut().zip(r_tail).enumerate() {
            *zi = inv_diag[n_blocks * 6 + i] * ri;
        }
    };

    let mut jp = vec![0.0; jacobian.rows];
    let mut apply_a = |p: &[f64], ap: &mut [f64]| {
        jacobian.mul_vec(p, &mut jp);
        jacobian.mul_transpose_vec(&jp, ap);
        for (y, &p_i) in ap.iter_mut().zip(p) {
            *y += lambda * p_i;
        }
    };

    let mut x = vec![0.0; cols];
    let mut r = rhs.clone();
    let rhs_norm = l2(&rhs);
    if rhs_norm == 0.0 {
        return Some(x);
    }
    let tol = 1e-10 * rhs_norm.max(1.0);
    let mut z = vec![0.0; cols];
    let mut ap = vec![0.0; cols];
    apply_precond(&r, &mut z);
    let mut p = z.clone();
    let mut rz: f64 = r.iter().zip(z.iter()).map(|(ri, zi)| ri * zi).sum();
    if !rz.is_finite() {
        return None;
    }

    let max_cg_iters = (cols * 2).max(200);
    for _ in 0..max_cg_iters {
        apply_a(&p, &mut ap);
        let p_ap: f64 = p.iter().zip(ap.iter()).map(|(pi, api)| pi * api).sum();
        if !p_ap.is_finite() || p_ap <= 1e-30 {
            break;
        }
        let alpha = rz / p_ap;
        if !alpha.is_finite() {
            return None;
        }
        for i in 0..cols {
            x[i] += alpha * p[i];
            r[i] -= alpha * ap[i];
        }
        if l2(&r) <= tol {
            break;
        }
        apply_precond(&r, &mut z);
        let rz_next: f64 = r.iter().zip(z.iter()).map(|(ri, zi)| ri * zi).sum();
        if !rz_next.is_finite() || rz.abs() <= 1e-30 {
            return None;
        }
        let beta = rz_next / rz;
        for i in 0..cols {
            p[i] = z[i] + beta * p[i];
        }
        rz = rz_next;
    }

    apply_a(&x, &mut ap);
    let mut residual_err_sq = 0.0;
    for (ax_i, b_i) in ap.iter().zip(rhs.iter()) {
        let d = ax_i - b_i;
        residual_err_sq += d * d;
    }
    let rel_err = residual_err_sq.sqrt() / rhs_norm.max(1.0);
    if rel_err.is_finite() && rel_err <= 1e-7 && x.iter().all(|v| v.is_finite()) {
        Some(x)
    } else {
        None
    }
}

enum BlockFactor {
    Cholesky([[f64; 6]; 6]),
    Lu {
        factors: [[f64; 6]; 6],
        permutation: [usize; 6],
    },
}

impl BlockFactor {
    fn solve(&self, rhs: &[f64; 6]) -> [f64; 6] {
        match self {
            Self::Cholesky(lower) => {
                let mut x = *rhs;
                for i in 0..6 {
                    let sum: f64 = (0..i).map(|j| lower[i][j] * x[j]).sum();
                    x[i] = (x[i] - sum) / lower[i][i];
                }
                for i in (0..6).rev() {
                    let sum: f64 = (i + 1..6).map(|j| lower[j][i] * x[j]).sum();
                    x[i] = (x[i] - sum) / lower[i][i];
                }
                x
            }
            Self::Lu {
                factors,
                permutation,
            } => {
                let mut x = permutation.map(|i| rhs[i]);
                for i in 0..6 {
                    let sum: f64 = (0..i).map(|j| factors[i][j] * x[j]).sum();
                    x[i] -= sum;
                }
                for i in (0..6).rev() {
                    let sum: f64 = (i + 1..6).map(|j| factors[i][j] * x[j]).sum();
                    x[i] = (x[i] - sum) / factors[i][i];
                }
                x
            }
        }
    }
}

fn cholesky_factor_6x6(mut lower: [[f64; 6]; 6]) -> Option<BlockFactor> {
    for i in 0..6 {
        for j in 0..=i {
            let sum: f64 = (0..j).map(|k| lower[i][k] * lower[j][k]).sum();
            let pivot = lower[i][j] - sum;
            if i == j {
                if !pivot.is_finite() || pivot <= 0.0 {
                    return None;
                }
                lower[i][i] = pivot.sqrt();
            } else {
                lower[i][j] = pivot / lower[j][j];
            }
        }
    }
    Some(BlockFactor::Cholesky(lower))
}

fn lu_factor_6x6(mut factors: [[f64; 6]; 6]) -> Option<BlockFactor> {
    let mut permutation = std::array::from_fn(|i| i);
    for k in 0..6 {
        let mut pivot = k;
        for i in k + 1..6 {
            if factors[i][k].abs() > factors[pivot][k].abs() {
                pivot = i;
            }
        }
        let diag = factors[pivot][k];
        if !diag.is_finite() || diag.abs() < 1e-14 {
            return None;
        }
        factors.swap(k, pivot);
        permutation.swap(k, pivot);
        for i in k + 1..6 {
            factors[i][k] /= diag;
            for j in k + 1..6 {
                factors[i][j] -= factors[i][k] * factors[k][j];
            }
        }
    }
    Some(BlockFactor::Lu {
        factors,
        permutation,
    })
}

fn sparse_nullity(jacobian: &SparseJacobian, columns: usize) -> usize {
    if columns == 0 {
        return 0;
    }
    if jacobian.rows == 0 {
        return columns;
    }
    if columns < SPARSE_SOLVE_MIN_COLS {
        let dense = jacobian.to_dense();
        return numerical_nullity(&dense, columns);
    }

    // Sparse row-wise Givens QR preserving exact orthogonal rank in O(rows * active_nnz^2).
    let mut rows: Vec<Vec<(usize, f64)>> = vec![Vec::new(); jacobian.rows];
    for (col, entries) in jacobian.columns.iter().enumerate() {
        for &entry in entries {
            if entry.value != 0.0 {
                rows[entry.row].push((col, entry.value));
            }
        }
    }
    let mut r_rows: Vec<Option<Vec<(usize, f64)>>> = vec![None; columns];
    for mut row in rows {
        while let Some(&(pivot_col, x_p)) = row.first() {
            if x_p.abs() <= 1e-18 {
                row.remove(0);
                continue;
            }
            if let Some(r_row) = &mut r_rows[pivot_col] {
                let r_p = r_row[0].1;
                let norm = r_p.hypot(x_p);
                let c = r_p / norm;
                let s = x_p / norm;

                let mut next_r = Vec::with_capacity(r_row.len() + row.len());
                let mut next_x = Vec::with_capacity(r_row.len() + row.len());
                let (mut i, mut j) = (0, 0);
                while i < r_row.len() || j < row.len() {
                    match (r_row.get(i), row.get(j)) {
                        (Some(&(ci, vi)), Some(&(cj, vj))) if ci == cj => {
                            let nr = c * vi + s * vj;
                            let nx = -s * vi + c * vj;
                            if ci == pivot_col {
                                next_r.push((ci, norm));
                            } else {
                                if nr.abs() > 1e-15 {
                                    next_r.push((ci, nr));
                                }
                                if nx.abs() > 1e-15 {
                                    next_x.push((ci, nx));
                                }
                            }
                            i += 1;
                            j += 1;
                        }
                        (Some(&(ci, vi)), Some(&(cj, _))) if ci < cj => {
                            let nr = c * vi;
                            let nx = -s * vi;
                            if ci == pivot_col {
                                next_r.push((ci, norm));
                            } else {
                                if nr.abs() > 1e-15 {
                                    next_r.push((ci, nr));
                                }
                                if nx.abs() > 1e-15 {
                                    next_x.push((ci, nx));
                                }
                            }
                            i += 1;
                        }
                        (Some(&(ci, vi)), None) => {
                            let nr = c * vi;
                            let nx = -s * vi;
                            if ci == pivot_col {
                                next_r.push((ci, norm));
                            } else {
                                if nr.abs() > 1e-15 {
                                    next_r.push((ci, nr));
                                }
                                if nx.abs() > 1e-15 {
                                    next_x.push((ci, nx));
                                }
                            }
                            i += 1;
                        }
                        (Some(_), Some(&(cj, vj))) | (None, Some(&(cj, vj))) => {
                            let nr = s * vj;
                            let nx = c * vj;
                            if nr.abs() > 1e-15 {
                                next_r.push((cj, nr));
                            }
                            if nx.abs() > 1e-15 {
                                next_x.push((cj, nx));
                            }
                            j += 1;
                        }
                        (None, None) => break,
                    }
                }
                *r_row = next_r;
                row = next_x;
            } else {
                r_rows[pivot_col] = Some(row);
                break;
            }
        }
    }

    let diag: Vec<f64> = r_rows
        .iter()
        .filter_map(|maybe_row| {
            maybe_row
                .as_ref()
                .and_then(|r| r.first())
                .map(|e| e.1.abs())
        })
        .collect();
    let r_max = diag.iter().copied().fold(0.0_f64, f64::max);
    let tolerance = 1e-6 * r_max.max(1e-9);
    let rank = diag.iter().filter(|&&d| d > tolerance).count();
    columns.saturating_sub(rank)
}

fn finite_difference_step(value: f64) -> f64 {
    1e-6_f64.max(1e-8 * value.abs())
}

/// Build `Jᵀ J + λ I` and `-Jᵀ r`.
fn normal_equations(
    jacobian: &[Vec<f64>],
    residual: &[f64],
    lambda: f64,
) -> (Vec<Vec<f64>>, Vec<f64>) {
    let cols = jacobian.first().map(|row| row.len()).unwrap_or(0);
    let mut normal = vec![vec![0.0; cols]; cols];
    let mut rhs = vec![0.0; cols];
    for (row, &residual_i) in jacobian.iter().zip(residual.iter()) {
        for i in 0..cols {
            rhs[i] -= row[i] * residual_i;
            for k in i..cols {
                normal[i][k] += row[i] * row[k];
            }
        }
    }
    for i in 0..cols {
        for k in 0..i {
            normal[i][k] = normal[k][i];
        }
        normal[i][i] += lambda;
    }
    (normal, rhs)
}

/// Gaussian elimination with partial pivoting. Returns `None` when a pivot
/// underflows or the factors are non-finite.
fn gaussian_elimination(a: &mut [Vec<f64>], b: &mut [f64]) -> Option<Vec<f64>> {
    let n = b.len();
    if n == 0 {
        return Some(Vec::new());
    }
    for k in 0..n {
        let mut pivot = k;
        let mut best = a[k][k].abs();
        for i in (k + 1)..n {
            let value = a[i][k].abs();
            if value > best {
                best = value;
                pivot = i;
            }
        }
        if !best.is_finite() || best < 1e-14 {
            return None;
        }
        if pivot != k {
            a.swap(k, pivot);
            b.swap(k, pivot);
        }
        let diag = a[k][k];
        for i in (k + 1)..n {
            let factor = a[i][k] / diag;
            if factor == 0.0 {
                continue;
            }
            for j in k..n {
                a[i][j] -= factor * a[k][j];
            }
            b[i] -= factor * b[k];
        }
    }

    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let mut sum = b[i];
        for j in (i + 1)..n {
            sum -= a[i][j] * x[j];
        }
        if !a[i][i].is_finite() || a[i][i].abs() < 1e-14 {
            return None;
        }
        x[i] = sum / a[i][i];
        if !x[i].is_finite() {
            return None;
        }
    }
    Some(x)
}

/// One-sided Jacobi singular values of an `m × n` Jacobian.
fn numerical_nullity(jacobian: &[Vec<f64>], columns: usize) -> usize {
    if columns == 0 {
        return 0;
    }
    if jacobian.is_empty() {
        return columns;
    }
    let mut working = jacobian.to_vec();
    for _sweep in 0..32 {
        let mut changed = false;
        for p in 0..columns {
            for q in (p + 1)..columns {
                let mut alpha = 0.0;
                let mut beta = 0.0;
                let mut gamma = 0.0;
                for row in &working {
                    alpha += row[p] * row[p];
                    beta += row[q] * row[q];
                    gamma += row[p] * row[q];
                }
                let scale = alpha.sqrt() * beta.sqrt();
                if scale <= 0.0 || gamma.abs() <= 1e-12 * scale {
                    continue;
                }
                changed = true;
                let tau = (beta - alpha) / (2.0 * gamma);
                let tangent = if tau >= 0.0 {
                    1.0 / (tau + tau.hypot(1.0))
                } else {
                    -1.0 / (-tau + tau.hypot(1.0))
                };
                let cosine = 1.0 / (1.0 + tangent * tangent).sqrt();
                let sine = tangent * cosine;
                for row in &mut working {
                    let bp = row[p];
                    let bq = row[q];
                    row[p] = cosine * bp - sine * bq;
                    row[q] = sine * bp + cosine * bq;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut singular = vec![0.0; columns];
    for row in &working {
        for (value, &entry) in singular.iter_mut().zip(row.iter()) {
            *value += entry * entry;
        }
    }
    for value in &mut singular {
        *value = value.sqrt();
    }
    let sigma_max = singular.iter().copied().fold(0.0_f64, f64::max);
    let tolerance = 1e-6 * sigma_max.max(1e-9);
    let rank = singular.iter().filter(|&&sigma| sigma > tolerance).count();
    columns.saturating_sub(rank)
}

fn limit_step(step: &mut [f64]) {
    let mut scale = 1.0_f64;
    for (index, &value) in step.iter().enumerate() {
        let cap = if index % 6 < 3 { 100.0 } else { 1.0 };
        if value.is_finite() {
            scale = scale.max(value.abs() / cap);
        }
    }
    if scale > 1.0 {
        for value in step {
            *value /= scale;
        }
    }
}

fn validate_config(config: &SolveConfig) -> Result<(), AssemblySolverError> {
    if !config.residual_tol.is_finite() || config.residual_tol < 0.0 {
        return Err(AssemblySolverError::InvalidConfig(
            "residual_tol must be finite and >= 0",
        ));
    }
    if !config.initial_lambda.is_finite() || config.initial_lambda <= 0.0 {
        return Err(AssemblySolverError::InvalidConfig(
            "initial_lambda must be finite and > 0",
        ));
    }
    Ok(())
}

fn resolve_anchor(
    mate_id: &str,
    anchor: &MateAnchor,
    index_of: &BTreeMap<String, usize>,
) -> Result<AnchorRef, AssemblySolverError> {
    let Some(&component_index) = index_of.get(&anchor.component_id) else {
        return Err(AssemblySolverError::UnknownComponent {
            mate: mate_id.to_string(),
            component: anchor.component_id.clone(),
        });
    };
    if !pose::finite3(anchor.origin_local_mm) || !pose::finite3(anchor.axis_local) {
        return Err(AssemblySolverError::NonFinite("mate anchor"));
    }
    if pose::length(anchor.axis_local) < 1e-12 {
        return Err(AssemblySolverError::DegenerateAxis {
            mate: mate_id.to_string(),
            component: anchor.component_id.clone(),
        });
    }
    Ok(AnchorRef {
        component_index,
        origin_local_mm: anchor.origin_local_mm,
        axis_local: anchor.axis_local,
    })
}

fn bind_kind(kind: &AssemblyMateKind, a: AnchorRef, b: AnchorRef) -> ResidualKind {
    match *kind {
        AssemblyMateKind::Coaxial { .. } => ResidualKind::Coaxial { a, b },
        AssemblyMateKind::Coincident {
            offset_mm,
            anti_aligned,
            ..
        } => ResidualKind::Coincident {
            a,
            b,
            offset_mm,
            anti_aligned,
        },
        AssemblyMateKind::Distance { target_mm, .. } => ResidualKind::Distance { a, b, target_mm },
        AssemblyMateKind::Parallel { .. } => ResidualKind::Parallel { a, b },
        AssemblyMateKind::Angle { target_deg, .. } => ResidualKind::Angle { a, b, target_deg },
    }
}

fn kind_is_finite(kind: &AssemblyMateKind) -> bool {
    match *kind {
        AssemblyMateKind::Coincident { offset_mm, .. } => offset_mm.is_finite(),
        AssemblyMateKind::Distance { target_mm, .. } => target_mm.is_finite(),
        AssemblyMateKind::Angle { target_deg, .. } => target_deg.is_finite(),
        AssemblyMateKind::Coaxial { .. } | AssemblyMateKind::Parallel { .. } => true,
    }
}

fn pose_is_finite(pose: &RigidPose) -> bool {
    pose::finite3(pose.translation_mm) && pose::finite3(pose.rotation_deg)
}

fn flatten_blocks(blocks: &[(String, Vec<f64>)]) -> Vec<f64> {
    blocks
        .iter()
        .flat_map(|(_, block)| block.iter().copied())
        .collect()
}

fn l2(values: &[f64]) -> f64 {
    values.iter().map(|value| value * value).sum::<f64>().sqrt()
}

const LAMBDA_MIN: f64 = 1e-12;
const LAMBDA_MAX: f64 = 1e12;
