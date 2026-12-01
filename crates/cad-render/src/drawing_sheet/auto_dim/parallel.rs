//! Multi-core CPU parallel evaluation helpers with strict bit-for-bit
//! determinism regardless of worker thread count.

use std::thread;

use super::extract::DimRequirement;
use super::visibility::{
    SolidVisibilityOracle, VisibilityClass, classify_requirement_visibility, true_shape_score,
};
use crate::drawing_sheet::views::ProjectedViewContext;

/// Minimum `(requirements * eligible_views)` work items before spawning scoped
/// worker threads, keeping small parts free of thread-spawn overhead.
const PARALLEL_WORK_THRESHOLD: usize = 16;

/// Default CPU worker count capped for predictable scaling.
pub(crate) fn default_worker_count() -> usize {
    thread::available_parallelism()
        .map(|n| n.get().clamp(1, 8))
        .unwrap_or(1)
}

/// Evaluate `(true_shape_score, VisibilityClass)` for every `(requirement, eligible_view)`
/// pair in deterministic row-major order, parallelizing across `std::thread::scope`
/// when work exceeds [`PARALLEL_WORK_THRESHOLD`].
///
/// Output layout: `matrix[req_idx][slot_idx]` corresponds to `eligible_views[slot_idx]`.
pub(crate) fn eval_visibility_matrix(
    views: &[ProjectedViewContext],
    eligible_views: &[usize],
    reqs: &[DimRequirement],
    oracle: &SolidVisibilityOracle,
    max_threads: usize,
) -> Vec<Vec<(f64, VisibilityClass)>> {
    let total_work = reqs.len() * eligible_views.len();
    let workers = max_threads.clamp(1, reqs.len().max(1));

    if workers <= 1 || total_work < PARALLEL_WORK_THRESHOLD {
        return eval_chunk(views, eligible_views, reqs, oracle);
    }

    let chunk_size = reqs.len().div_ceil(workers);
    let mut results: Vec<Vec<(f64, VisibilityClass)>> = Vec::with_capacity(reqs.len());

    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in reqs.chunks(chunk_size) {
            handles.push(scope.spawn(move || eval_chunk(views, eligible_views, chunk, oracle)));
        }
        for handle in handles {
            let chunk_rows = handle
                .join()
                .expect("auto_dim visibility worker thread panicked");
            results.extend(chunk_rows);
        }
    });

    results
}

fn eval_chunk(
    views: &[ProjectedViewContext],
    eligible_views: &[usize],
    reqs: &[DimRequirement],
    oracle: &SolidVisibilityOracle,
) -> Vec<Vec<(f64, VisibilityClass)>> {
    reqs.iter()
        .map(|req| {
            eligible_views
                .iter()
                .map(|&vi| {
                    let view = &views[vi];
                    let ts = true_shape_score(view, &req.geometry);
                    if ts <= 0.0 {
                        (0.0, VisibilityClass::ClippedOut)
                    } else {
                        let vis = classify_requirement_visibility(view, &req.geometry, oracle);
                        (ts, vis)
                    }
                })
                .collect()
        })
        .collect()
}
