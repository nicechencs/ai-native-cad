//! Morton-ordered hierarchy for triangle overlap and ray queries.

use cad_math::aabb::rebased_aabb_f32_conservative;

use crate::morton::morton_3d;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb3 {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Aabb3 {
    /// Tests overlap, including touching boundaries.
    pub fn intersects(&self, other: &Self) -> bool {
        (0..3).all(|axis| self.min[axis] <= other.max[axis] && other.min[axis] <= self.max[axis])
    }

    pub fn min_distance_sq(&self, other: &Self) -> f64 {
        (0..3)
            .map(|axis| {
                let gap = (self.min[axis] - other.max[axis])
                    .max(other.min[axis] - self.max[axis])
                    .max(0.0);
                gap * gap
            })
            .sum()
    }

    /// Returns the squared Euclidean distance from `point` to this AABB (`0.0` when inside).
    pub fn point_min_distance_sq(&self, point: [f64; 3]) -> f64 {
        (0..3)
            .map(|axis| {
                let d = if point[axis] < self.min[axis] {
                    self.min[axis] - point[axis]
                } else if point[axis] > self.max[axis] {
                    point[axis] - self.max[axis]
                } else {
                    0.0
                };
                d * d
            })
            .sum()
    }

    /// Pads both ends of each axis by a nonnegative distance.
    pub fn expand(&self, distance: f64) -> Self {
        let distance = distance.max(0.0);
        Self {
            min: self.min.map(|value| value - distance),
            max: self.max.map(|value| value + distance),
        }
    }

    /// Tests the forward half-ray, including origins inside the box.
    pub fn ray_intersects(&self, origin: [f64; 3], direction: [f64; 3]) -> bool {
        valid_ray(origin, direction) && self.ray_enters_before(origin, direction, f64::INFINITY)
    }

    fn ray_enters_before(&self, origin: [f64; 3], direction: [f64; 3], limit: f64) -> bool {
        let mut near = 0.0_f64;
        let mut far = limit;
        for axis in 0..3 {
            if direction[axis] == 0.0 {
                if origin[axis] < self.min[axis] || origin[axis] > self.max[axis] {
                    return false;
                }
                continue;
            }
            let start = (self.min[axis] - origin[axis]) / direction[axis];
            let end = (self.max[axis] - origin[axis]) / direction[axis];
            near = near.max(start.min(end));
            far = far.min(start.max(end));
            if near > far {
                return false;
            }
        }
        true
    }

    pub(crate) fn union(self, other: Self) -> Self {
        Self {
            min: std::array::from_fn(|axis| self.min[axis].min(other.min[axis])),
            max: std::array::from_fn(|axis| self.max[axis].max(other.max[axis])),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriRef {
    pub instance_id: u32,
    pub face_slot_id: u32,
    pub a: [f64; 3],
    pub b: [f64; 3],
    pub c: [f64; 3],
}

impl TriRef {
    pub fn aabb(&self) -> Aabb3 {
        Aabb3 {
            min: std::array::from_fn(|axis| self.a[axis].min(self.b[axis]).min(self.c[axis])),
            max: std::array::from_fn(|axis| self.a[axis].max(self.b[axis]).max(self.c[axis])),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    /// Index of the triangle in the original input slice.
    pub triangle_index: usize,
    pub instance_id: u32,
    pub face_slot_id: u32,
    /// Distance along the normalized direction, in millimeters.
    pub distance_mm: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClosestPointHit {
    /// Index of the closest triangle in the original input slice.
    pub triangle_index: usize,
    pub instance_id: u32,
    pub face_slot_id: u32,
    pub closest_point_mm: [f64; 3],
    pub distance_mm: f64,
    /// Signed distance (`+` outside outward normal, `-` inside).
    pub signed_distance_mm: f64,
}

/// One node in the 48-byte storage layout shared by both WGSL kernels.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuLbvhNode {
    pub lo: [f32; 4],
    pub hi: [f32; 4],
    /// Escape index, page-local triangle index (`u32::MAX` for an internal
    /// node), and two padding words.
    pub links: [u32; 4],
}

const _: () = assert!(size_of::<GpuLbvhNode>() == 48);

#[derive(Clone, Debug)]
struct Node {
    bounds: Aabb3,
    triangle_index: Option<usize>,
    // Nodes are in preorder. A missed subtree advances directly to escape.
    escape: usize,
}

#[derive(Clone, Debug, Default)]
pub struct LbvhTree {
    triangles: Vec<TriRef>,
    nodes: Vec<Node>,
}

type LeafKey = (u32, usize);

const PARALLEL_GRAIN: usize = 512;

pub(crate) fn parallel_worker_count(item_count: usize) -> usize {
    if item_count < PARALLEL_GRAIN {
        return 1;
    }
    let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    cpus.min(item_count.div_ceil(256)).max(1)
}

impl LbvhTree {
    /// Builds a radix hierarchy over triangle AABB centers. Input coordinates
    /// are finite millimeter coordinates in a common frame.
    pub fn build(triangles: &[TriRef]) -> Self {
        if triangles.is_empty() {
            return Self::default();
        }
        let workers = parallel_worker_count(triangles.len());
        let (bounds, scene_bounds, mut leaves) = if workers <= 1 {
            let bounds: Vec<_> = triangles.iter().map(TriRef::aabb).collect();
            let Some(scene_bounds) = bounds.iter().copied().reduce(Aabb3::union) else {
                return Self::default();
            };
            let leaves: Vec<LeafKey> = bounds
                .iter()
                .enumerate()
                .map(|(index, bounds)| {
                    let [x, y, z] =
                        std::array::from_fn(|axis| bounds.min[axis].midpoint(bounds.max[axis]));
                    (
                        morton_3d(x, y, z, scene_bounds.min, scene_bounds.max),
                        index,
                    )
                })
                .collect();
            (bounds, scene_bounds, leaves)
        } else {
            let chunk_size = triangles.len().div_ceil(workers);
            let mut bounds = vec![
                Aabb3 {
                    min: [0.0; 3],
                    max: [0.0; 3],
                };
                triangles.len()
            ];
            let scene_bounds = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(workers);
                for (tri_chunk, bound_chunk) in triangles
                    .chunks(chunk_size)
                    .zip(bounds.chunks_mut(chunk_size))
                {
                    handles.push(scope.spawn(move || {
                        let mut local_union: Option<Aabb3> = None;
                        for (tri, dst) in tri_chunk.iter().zip(bound_chunk.iter_mut()) {
                            let b = tri.aabb();
                            *dst = b;
                            local_union =
                                Some(local_union.map_or(b, |acc| acc.union(b)));
                        }
                        local_union
                    }));
                }
                handles
                    .into_iter()
                    .filter_map(|handle| handle.join().expect("lbvh aabb worker panicked"))
                    .reduce(Aabb3::union)
            });
            let Some(scene_bounds) = scene_bounds else {
                return Self::default();
            };
            let mut leaves = vec![(0u32, 0usize); triangles.len()];
            std::thread::scope(|scope| {
                for (chunk_idx, (bound_chunk, leaf_chunk)) in bounds
                    .chunks(chunk_size)
                    .zip(leaves.chunks_mut(chunk_size))
                    .enumerate()
                {
                    let base = chunk_idx * chunk_size;
                    scope.spawn(move || {
                        for (offset, (b, dst)) in
                            bound_chunk.iter().zip(leaf_chunk.iter_mut()).enumerate()
                        {
                            let [x, y, z] =
                                std::array::from_fn(|axis| b.min[axis].midpoint(b.max[axis]));
                            *dst = (
                                morton_3d(x, y, z, scene_bounds.min, scene_bounds.max),
                                base + offset,
                            );
                        }
                    });
                }
            });
            (bounds, scene_bounds, leaves)
        };

        let _ = scene_bounds;
        // The original index breaks ties between quantized centers. This
        // bounds radix depth even when all Morton codes are identical.
        leaves.sort_unstable();

        let mut nodes = Vec::with_capacity(2 * triangles.len() - 1);
        build_subtree(&mut nodes, &leaves, &bounds);
        Self {
            triangles: triangles.to_vec(),
            nodes,
        }
    }

    /// Returns the root scene bounding box, or `None` for an empty tree.
    #[must_use]
    pub fn scene_bounds(&self) -> Option<Aabb3> {
        self.nodes.first().map(|node| node.bounds)
    }

    /// Returns the input triangles stored in this tree.
    #[must_use]
    pub fn triangles(&self) -> &[TriRef] {
        &self.triangles
    }

    /// Returns original triangle indices whose AABBs overlap `bounds`.
    /// The result follows Morton traversal order.
    pub fn query_aabb(&self, bounds: &Aabb3) -> Vec<usize> {
        let mut results = Vec::new();
        let mut index = 0;
        while let Some(node) = self.nodes.get(index) {
            if !node.bounds.intersects(bounds) {
                index = node.escape;
                continue;
            }
            if let Some(triangle_index) = node.triangle_index {
                results.push(triangle_index);
            }
            index += 1;
        }
        results
    }

    /// Produces the node records for one GPU geometry page. Build each page
    /// from its corresponding slice of triangles, preserving their input order
    /// in the triangle or metadata buffer. Rebase both buffers to the same
    /// ROI origin before converting to `f32`. Returns `None` if the node page
    /// exceeds 128 MiB or the rebased bounds are outside the finite `f32` range.
    pub fn gpu_nodes(&self, roi_origin_mm: [f64; 3]) -> Option<Vec<GpuLbvhNode>> {
        const MAX_PAGE_BYTES: usize = 128 * 1024 * 1024;
        if self.nodes.len() > MAX_PAGE_BYTES / size_of::<GpuLbvhNode>() {
            return None;
        }

        self.nodes
            .iter()
            .map(|node| {
                let ([lx, ly, lz], [hx, hy, hz]) =
                    rebased_aabb_f32_conservative(node.bounds.min, node.bounds.max, roi_origin_mm)?;
                Some(GpuLbvhNode {
                    lo: [lx, ly, lz, 0.0],
                    hi: [hx, hy, hz, 0.0],
                    // The page size check bounds both indices below u32::MAX.
                    links: [
                        node.escape as u32,
                        node.triangle_index.map_or(u32::MAX, |i| i as u32),
                        0,
                        0,
                    ],
                })
            })
            .collect()
    }

    /// Returns two-sided ray hits in ascending distance, breaking ties by
    /// original triangle index. Hits at the origin are excluded.
    pub fn cast_ray_all_hits(&self, origin: [f64; 3], direction: [f64; 3]) -> Vec<RayHit> {
        let mut hits = Vec::new();
        self.visit_ray_hits(origin, direction, |hit, _| {
            hits.push(hit);
            f64::INFINITY
        });
        hits.sort_unstable_by(|a, b| {
            a.distance_mm
                .total_cmp(&b.distance_mm)
                .then_with(|| a.triangle_index.cmp(&b.triangle_index))
        });
        hits
    }

    pub(crate) fn cast_ray_nearest_where(
        &self,
        origin: [f64; 3],
        direction: [f64; 3],
        mut accept: impl FnMut(usize, &TriRef, f64) -> bool,
    ) -> Option<RayHit> {
        let mut nearest: Option<RayHit> = None;
        self.visit_ray_hits(origin, direction, |hit, triangle| {
            if nearest.is_none_or(|best| {
                (hit.distance_mm, hit.triangle_index) < (best.distance_mm, best.triangle_index)
            }) && accept(hit.triangle_index, triangle, hit.distance_mm)
            {
                nearest = Some(hit);
            }
            nearest.map_or(f64::INFINITY, |hit| hit.distance_mm)
        });
        nearest
    }

    fn visit_ray_hits(
        &self,
        origin: [f64; 3],
        direction: [f64; 3],
        mut visit: impl FnMut(RayHit, &TriRef) -> f64,
    ) {
        if !valid_ray(origin, direction) {
            return;
        }
        let scale = direction.map(f64::abs).into_iter().fold(0.0, f64::max);
        let direction = direction.map(|component| component / scale);
        let magnitude = dot(direction, direction).sqrt();
        let direction = direction.map(|component| component / magnitude);
        let mut limit = f64::INFINITY;
        let mut index = 0;
        while let Some(node) = self.nodes.get(index) {
            if !node.bounds.ray_enters_before(origin, direction, limit) {
                index = node.escape;
                continue;
            }
            if let Some(triangle_index) = node.triangle_index {
                let triangle = &self.triangles[triangle_index];
                if let Some(distance_mm) = ray_triangle(origin, direction, triangle) {
                    let hit = RayHit {
                        triangle_index,
                        instance_id: triangle.instance_id,
                        face_slot_id: triangle.face_slot_id,
                        distance_mm,
                    };
                    limit = visit(hit, triangle);
                }
            }
            index += 1;
        }
    }

    /// Finds the closest point on the indexed triangles to `point` using
    /// branch-and-bound traversal and edge-normal averaging for signed distance.
    pub fn closest_point(&self, point: [f64; 3]) -> Option<ClosestPointHit> {
        if self.nodes.is_empty() || !point.into_iter().all(f64::is_finite) {
            return None;
        }
        const TIE_TOL_SQ: f64 = 1.0e-12;
        let mut stack = Vec::with_capacity(64);
        stack.push((0usize, self.nodes[0].bounds.point_min_distance_sq(point)));

        let mut best_dist_sq = f64::INFINITY;
        let mut best_tri_idx = usize::MAX;
        let mut best_closest = [0.0_f64; 3];
        let mut tied_normal_sum = [0.0_f64; 3];

        while let Some((idx, lb_sq)) = stack.pop() {
            if lb_sq > best_dist_sq + TIE_TOL_SQ {
                continue;
            }
            let node = &self.nodes[idx];
            if let Some(triangle_index) = node.triangle_index {
                let tri = &self.triangles[triangle_index];
                let closest = cad_math::distance::closest_point_on_triangle_3d(
                    point, tri.a, tri.b, tri.c,
                );
                let delta = sub(point, closest);
                let d_sq = dot(delta, delta);
                if !d_sq.is_finite() {
                    continue;
                }
                let raw_n = cross(sub(tri.b, tri.a), sub(tri.c, tri.a));
                let n_len = dot(raw_n, raw_n).sqrt();
                let unit_n = if n_len > 1e-18 && n_len.is_finite() {
                    [raw_n[0] / n_len, raw_n[1] / n_len, raw_n[2] / n_len]
                } else {
                    [0.0; 3]
                };

                if d_sq + TIE_TOL_SQ < best_dist_sq {
                    best_dist_sq = d_sq;
                    best_tri_idx = triangle_index;
                    best_closest = closest;
                    tied_normal_sum = unit_n;
                } else if (d_sq - best_dist_sq).abs() <= TIE_TOL_SQ {
                    tied_normal_sum = [
                        tied_normal_sum[0] + unit_n[0],
                        tied_normal_sum[1] + unit_n[1],
                        tied_normal_sum[2] + unit_n[2],
                    ];
                    if d_sq < best_dist_sq
                        || ((d_sq - best_dist_sq).abs() <= 1e-18 && triangle_index < best_tri_idx)
                    {
                        best_dist_sq = d_sq;
                        best_tri_idx = triangle_index;
                        best_closest = closest;
                    }
                }
            } else {
                let left_idx = idx + 1;
                let right_idx = self.nodes[left_idx].escape;
                let left_lb = self.nodes[left_idx].bounds.point_min_distance_sq(point);
                let right_lb = if right_idx < self.nodes.len() {
                    self.nodes[right_idx].bounds.point_min_distance_sq(point)
                } else {
                    f64::INFINITY
                };
                if left_lb < right_lb {
                    if right_lb <= best_dist_sq + TIE_TOL_SQ {
                        stack.push((right_idx, right_lb));
                    }
                    if left_lb <= best_dist_sq + TIE_TOL_SQ {
                        stack.push((left_idx, left_lb));
                    }
                } else {
                    if left_lb <= best_dist_sq + TIE_TOL_SQ {
                        stack.push((left_idx, left_lb));
                    }
                    if right_lb <= best_dist_sq + TIE_TOL_SQ {
                        stack.push((right_idx, right_lb));
                    }
                }
            }
        }

        if best_tri_idx == usize::MAX {
            return None;
        }
        let tri = &self.triangles[best_tri_idx];
        let distance_mm = best_dist_sq.sqrt();
        let delta = sub(point, best_closest);
        let sign = if distance_mm <= 1e-12 || dot(delta, tied_normal_sum) >= 0.0 {
            1.0
        } else {
            -1.0
        };
        Some(ClosestPointHit {
            triangle_index: best_tri_idx,
            instance_id: tri.instance_id,
            face_slot_id: tri.face_slot_id,
            closest_point_mm: best_closest,
            distance_mm,
            signed_distance_mm: if distance_mm <= 1e-12 {
                0.0
            } else {
                sign * distance_mm
            },
        })
    }
}

fn build_subtree(nodes: &mut Vec<Node>, leaves: &[LeafKey], bounds: &[Aabb3]) -> Aabb3 {
    let index = nodes.len();
    nodes.push(Node {
        bounds: bounds[leaves[0].1],
        triangle_index: None,
        escape: 0,
    });
    let node_bounds = if let [(_, triangle_index)] = leaves {
        nodes[index].triangle_index = Some(*triangle_index);
        bounds[*triangle_index]
    } else {
        let first = leaves[0];
        let prefix = common_prefix(first, leaves[leaves.len() - 1]);
        let split = leaves.partition_point(|&key| common_prefix(first, key) > prefix);
        let left = build_subtree(nodes, &leaves[..split], bounds);
        let right = build_subtree(nodes, &leaves[split..], bounds);
        left.union(right)
    };
    nodes[index].bounds = node_bounds;
    nodes[index].escape = nodes.len();
    node_bounds
}

fn common_prefix(a: LeafKey, b: LeafKey) -> u32 {
    if a.0 == b.0 {
        u32::BITS + (a.1 ^ b.1).leading_zeros()
    } else {
        (a.0 ^ b.0).leading_zeros()
    }
}

fn valid_ray(origin: [f64; 3], direction: [f64; 3]) -> bool {
    origin.into_iter().chain(direction).all(f64::is_finite)
        && direction.into_iter().any(|component| component != 0.0)
}

fn ray_triangle(origin: [f64; 3], direction: [f64; 3], triangle: &TriRef) -> Option<f64> {
    let edge_ab = sub(triangle.b, triangle.a);
    let edge_ac = sub(triangle.c, triangle.a);
    let p = cross(direction, edge_ac);
    let determinant = dot(edge_ab, p);
    if determinant == 0.0 {
        return None;
    }

    let from_a = sub(origin, triangle.a);
    let u = dot(from_a, p) / determinant;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(from_a, edge_ab);
    let v = dot(direction, q) / determinant;
    if !(0.0..=1.0 - u).contains(&v) {
        return None;
    }
    let distance = dot(edge_ac, q) / determinant;
    (distance.is_finite() && distance > 0.0).then_some(distance)
}

pub(crate) fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
