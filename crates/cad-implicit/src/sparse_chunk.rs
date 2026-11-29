//! Sparse-brick ROI isosurface extraction and parallel Monte Carlo volume estimation.

use crate::field::ScalarField;
use crate::isosurface::{ImplicitMesh, extract_isosurface};

/// Configuration for sparse-brick region-of-interest (ROI) isosurface extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SparseChunkConfig {
    /// Target number of grid cells along each axis of a brick.
    pub brick_cells: usize,
    /// Hard triangle budget; extraction aborts cleanly if exceeded.
    pub max_triangles: usize,
}

impl Default for SparseChunkConfig {
    fn default() -> Self {
        Self {
            brick_cells: 16,
            max_triangles: 500_000,
        }
    }
}

/// Summary statistics from [`extract_roi_isosurface`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SparseChunkStats {
    pub total_bricks: usize,
    pub active_bricks: usize,
    pub culled_bricks: usize,
    pub triangles: usize,
    pub vertices: usize,
}

#[derive(Clone, Copy)]
struct Brick {
    min_mm: [f64; 3],
    max_mm: [f64; 3],
    res: [usize; 3],
}

/// Extracts the zero isosurface inside `[roi_min, roi_max]` using coarse 9-point brick
/// culling and multi-core brick extraction via `std::thread::scope`.
pub fn extract_roi_isosurface(
    field: &dyn ScalarField,
    roi_min: [f64; 3],
    roi_max: [f64; 3],
    resolution: [usize; 3],
    config: SparseChunkConfig,
) -> Result<(ImplicitMesh, SparseChunkStats), String> {
    if config.brick_cells == 0 {
        return Err("brick_cells must be greater than zero".to_string());
    }
    if resolution.contains(&0) {
        return Err("resolution must be non-zero on all axes".to_string());
    }
    for axis in 0..3 {
        let span = roi_max[axis] - roi_min[axis];
        if !roi_min[axis].is_finite()
            || !roi_max[axis].is_finite()
            || !span.is_finite()
            || span <= 0.0
        {
            return Err(format!(
                "invalid ROI bounds on axis {axis}: [{}, {}]",
                roi_min[axis], roi_max[axis]
            ));
        }
    }

    let bricks_per_axis = resolution.map(|r| r.div_ceil(config.brick_cells));
    let total_bricks = bricks_per_axis[0]
        .checked_mul(bricks_per_axis[1])
        .and_then(|xy| xy.checked_mul(bricks_per_axis[2]))
        .ok_or_else(|| "brick count overflow".to_string())?;

    let mut all_bricks = Vec::with_capacity(total_bricks);
    for bz in 0..bricks_per_axis[2] {
        let cz0 = bz * config.brick_cells;
        let cz1 = ((bz + 1) * config.brick_cells).min(resolution[2]);
        let z_min = axis_coord(roi_min[2], roi_max[2], resolution[2], cz0);
        let z_max = axis_coord(roi_min[2], roi_max[2], resolution[2], cz1);
        for by in 0..bricks_per_axis[1] {
            let cy0 = by * config.brick_cells;
            let cy1 = ((by + 1) * config.brick_cells).min(resolution[1]);
            let y_min = axis_coord(roi_min[1], roi_max[1], resolution[1], cy0);
            let y_max = axis_coord(roi_min[1], roi_max[1], resolution[1], cy1);
            for bx in 0..bricks_per_axis[0] {
                let cx0 = bx * config.brick_cells;
                let cx1 = ((bx + 1) * config.brick_cells).min(resolution[0]);
                let x_min = axis_coord(roi_min[0], roi_max[0], resolution[0], cx0);
                let x_max = axis_coord(roi_min[0], roi_max[0], resolution[0], cx1);
                all_bricks.push(Brick {
                    min_mm: [x_min, y_min, z_min],
                    max_mm: [x_max, y_max, z_max],
                    res: [cx1 - cx0, cy1 - cy0, cz1 - cz0],
                });
            }
        }
    }

    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .max(1);

    // Phase 1: Coarse 9-point cull across bricks in parallel.
    let active_flags: Vec<bool> = if total_bricks >= 16 && workers > 1 {
        let chunk_size = total_bricks.div_ceil(workers);
        std::thread::scope(|scope| {
            let handles: Vec<_> = all_bricks
                .chunks(chunk_size)
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .map(|brick| !should_cull_brick(field, *brick))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            let mut flags = Vec::with_capacity(total_bricks);
            for handle in handles {
                flags.extend(handle.join().unwrap_or_default());
            }
            flags
        })
    } else {
        all_bricks
            .iter()
            .map(|brick| !should_cull_brick(field, *brick))
            .collect()
    };

    let active_bricks: Vec<Brick> = all_bricks
        .into_iter()
        .zip(active_flags)
        .filter_map(|(brick, active)| active.then_some(brick))
        .collect();
    let active_count = active_bricks.len();
    let culled_count = total_bricks - active_count;

    // Phase 2: Extract active bricks in parallel using std::thread::scope.
    let brick_meshes: Vec<ImplicitMesh> = if active_count > 1 && workers > 1 {
        let active_workers = workers.min(active_count);
        let chunk_size = active_count.div_ceil(active_workers);
        std::thread::scope(|scope| {
            let handles: Vec<_> = active_bricks
                .chunks(chunk_size)
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .map(|brick| {
                                extract_isosurface(field, brick.min_mm, brick.max_mm, brick.res)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            let mut meshes = Vec::with_capacity(active_count);
            for handle in handles {
                if let Ok(part) = handle.join() {
                    meshes.extend(part);
                }
            }
            meshes
        })
    } else {
        active_bricks
            .iter()
            .map(|brick| extract_isosurface(field, brick.min_mm, brick.max_mm, brick.res))
            .collect()
    };

    // Phase 3: Merge active brick meshes while enforcing the triangle budget.
    let mut merged = ImplicitMesh::default();
    let mut total_triangles = 0usize;
    for brick_mesh in brick_meshes {
        let brick_tris = brick_mesh.indices.len() / 3;
        if brick_tris == 0 {
            continue;
        }
        total_triangles = total_triangles
            .checked_add(brick_tris)
            .ok_or_else(|| "triangle count overflow".to_string())?;
        if total_triangles > config.max_triangles {
            return Err(format!(
                "extracted triangle count {total_triangles} exceeds max_triangles {}",
                config.max_triangles
            ));
        }
        let base_vertex = u32::try_from(merged.vertices.len()).map_err(|_| {
            format!(
                "merged vertex count {} exceeds u32 capacity",
                merged.vertices.len()
            )
        })?;
        merged.vertices.extend_from_slice(&brick_mesh.vertices);
        merged.normals.extend_from_slice(&brick_mesh.normals);
        merged
            .indices
            .extend(brick_mesh.indices.into_iter().map(|idx| base_vertex + idx));
    }

    let stats = SparseChunkStats {
        total_bricks,
        active_bricks: active_count,
        culled_bricks: culled_count,
        triangles: total_triangles,
        vertices: merged.vertices.len(),
    };
    Ok((merged, stats))
}

/// Estimates `(volume_mm3, relative_density)` inside `[bbox_min, bbox_max]` via
/// deterministic multi-core SplitMix64 Monte Carlo sampling.
#[must_use]
pub fn estimate_volume_parallel_mc(
    field: &dyn ScalarField,
    bbox_min: [f64; 3],
    bbox_max: [f64; 3],
    sample_count: usize,
    seed: u64,
) -> (f64, f64) {
    if sample_count == 0 {
        return (0.0, 0.0);
    }
    let extents = std::array::from_fn::<_, 3, _>(|axis| bbox_max[axis] - bbox_min[axis]);
    if !bbox_min.into_iter().all(f64::is_finite)
        || !bbox_max.into_iter().all(f64::is_finite)
        || extents.iter().any(|&len| !len.is_finite() || len <= 0.0)
    {
        return (0.0, 0.0);
    }
    let bbox_vol = extents[0] * extents[1] * extents[2];
    if !bbox_vol.is_finite() || bbox_vol <= 0.0 {
        return (0.0, 0.0);
    }

    let workers = sample_count.min(
        std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(4)
            .max(1),
    );
    let base_per_worker = sample_count / workers;
    let remainder = sample_count % workers;

    let total_inside: usize = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for worker_idx in 0..workers {
            let count = base_per_worker + usize::from(worker_idx < remainder);
            handles.push(scope.spawn(move || -> usize {
                let mut state = seed.wrapping_add((worker_idx as u64).wrapping_mul(0xD1B5_4A32_D192_ED03));
                let _ = splitmix64(&mut state);
                let mut inside = 0usize;
                for _ in 0..count {
                    let u0 = unit_f64(splitmix64(&mut state));
                    let u1 = unit_f64(splitmix64(&mut state));
                    let u2 = unit_f64(splitmix64(&mut state));
                    let p = [
                        u0.mul_add(extents[0], bbox_min[0]),
                        u1.mul_add(extents[1], bbox_min[1]),
                        u2.mul_add(extents[2], bbox_min[2]),
                    ];
                    let val = field.eval(p);
                    inside += usize::from(val.is_finite() && val < 0.0);
                }
                inside
            }));
        }
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .sum()
    });

    let density = total_inside as f64 / sample_count as f64;
    (bbox_vol * density, density)
}

fn axis_coord(min: f64, max: f64, res: usize, c: usize) -> f64 {
    if c == res {
        max
    } else {
        let t = c as f64 / res as f64;
        t.mul_add(max - min, min)
    }
}

fn should_cull_brick(field: &dyn ScalarField, brick: Brick) -> bool {
    let [x0, y0, z0] = brick.min_mm;
    let [x1, y1, z1] = brick.max_mm;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let dz = z1 - z0;
    let brick_diag = (dx * dx + dy * dy + dz * dz).sqrt();
    let half_diag = 0.5 * brick_diag;

    let points = [
        [x0, y0, z0],
        [x1, y0, z0],
        [x0, y1, z0],
        [x1, y1, z0],
        [x0, y0, z1],
        [x1, y0, z1],
        [x0, y1, z1],
        [x1, y1, z1],
        [0.5 * (x0 + x1), 0.5 * (y0 + y1), 0.5 * (z0 + z1)],
    ];

    let mut all_negative = true;
    let mut all_positive = true;
    let mut min_abs = f64::INFINITY;
    for p in points {
        let v = field.eval(p);
        if !v.is_finite() {
            return false;
        }
        all_negative &= v < 0.0;
        all_positive &= v > 0.0;
        min_abs = min_abs.min(v.abs());
    }
    (all_negative || all_positive) && min_abs > half_diag
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn unit_f64(bits: u64) -> f64 {
    ((bits >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}
