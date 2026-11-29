//! Triangle BVH in prototype anchor-local coordinates.

use crate::{PartPrototype, PickRay};

const BIN_COUNT: usize = 12;
const LEAF_SIZE: usize = 4;
const MAX_DEPTH: usize = 48;
// Shared with the narrow-phase intersection so grazing hits survive slab pruning.
pub(crate) const BARYCENTRIC_EPSILON: f64 = 1e-6;

#[derive(Clone, Copy)]
struct Bounds {
    min: [f64; 3],
    max: [f64; 3],
}

impl Bounds {
    const EMPTY: Self = Self {
        min: [f64::INFINITY; 3],
        max: [f64::NEG_INFINITY; 3],
    };

    fn union(self, other: Self) -> Self {
        Self {
            min: std::array::from_fn(|axis| self.min[axis].min(other.min[axis])),
            max: std::array::from_fn(|axis| self.max[axis].max(other.max[axis])),
        }
    }

    fn area(self) -> f64 {
        let [x, y, z] = std::array::from_fn(|axis| self.max[axis] - self.min[axis]);
        2.0 * (x * y + x * z + y * z)
    }

    fn ray_entry(self, ray: PickRay, max_t: f64) -> Option<f64> {
        let mut near = 0.0_f64;
        let mut far = max_t;
        for axis in 0..3 {
            let origin = ray.origin_mm[axis];
            let direction = ray.direction[axis];
            let min = self.min[axis];
            let max = self.max[axis];
            // Up to two barycentric weights can be slightly negative. Include a
            // rounding allowance for reconstructing the hit at the ray's scale.
            let padding = 4.0 * BARYCENTRIC_EPSILON * (max - min)
                + 32.0 * f64::EPSILON * min.abs().max(max.abs()).max(origin.abs());
            let low = (min - padding).next_down();
            let high = (max + padding).next_up();
            if direction == 0.0 {
                if origin < low || origin > high {
                    return None;
                }
                continue;
            }
            let enter = if direction > 0.0 {
                (low - origin).next_down() / direction
            } else {
                (high - origin).next_up() / direction
            };
            let exit = if direction > 0.0 {
                (high - origin).next_up() / direction
            } else {
                (low - origin).next_down() / direction
            };
            near = near.max(enter.next_down());
            far = far.min(exit.next_up());
            if near > far {
                return None;
            }
        }
        Some(near)
    }
}

struct Triangle {
    ordinal: usize,
    bounds: Bounds,
    center: [f64; 3],
}

#[derive(Clone, Copy)]
struct Bin {
    bounds: Bounds,
    count: usize,
}

impl Bin {
    const EMPTY: Self = Self {
        bounds: Bounds::EMPTY,
        count: 0,
    };

    fn merge(self, other: Self) -> Self {
        Self {
            bounds: self.bounds.union(other.bounds),
            count: self.count + other.count,
        }
    }
}

struct Split {
    axis: usize,
    min: f64,
    scale: f64,
    last_left_bin: usize,
}

impl Split {
    fn bin(&self, triangle: &Triangle) -> usize {
        (((triangle.center[self.axis] - self.min) * self.scale) as usize).min(BIN_COUNT - 1)
    }
}

struct Node {
    bounds: Bounds,
    kind: NodeKind,
}

enum NodeKind {
    Leaf(std::ops::Range<usize>),
    Branch { left: usize, right: usize },
}

/// A 12-bin surface-area-heuristic BVH over the triangles of one [`PartPrototype`].
/// Reuse it across rays and instances while the prototype geometry is unchanged.
pub struct PrototypeBvh {
    nodes: Vec<Node>,
    ordinals: Vec<usize>,
}

impl PrototypeBvh {
    /// Builds from complete, indexed triangles with finite positions.
    pub fn build(prototype: &PartPrototype) -> Self {
        let mut triangles: Vec<_> = prototype
            .indices
            .chunks_exact(3)
            .enumerate()
            .filter_map(|(ordinal, indices)| {
                let points = triangle_positions(prototype, indices)?;
                if !points.iter().flatten().all(|value| value.is_finite()) {
                    return None;
                }
                let bounds = points.into_iter().fold(Bounds::EMPTY, |bounds, point| {
                    bounds.union(Bounds {
                        min: point,
                        max: point,
                    })
                });
                let center =
                    std::array::from_fn(|axis| (bounds.min[axis] + bounds.max[axis]) * 0.5);
                Some(Triangle {
                    ordinal,
                    bounds,
                    center,
                })
            })
            .collect();
        let mut nodes = Vec::new();
        if !triangles.is_empty() {
            build_node(&mut nodes, &mut triangles, 0, 0);
        }
        let ordinals = triangles
            .into_iter()
            .map(|triangle| triangle.ordinal)
            .collect();
        Self { nodes, ordinals }
    }

    /// Visits candidate triangle ordinals in traversal order for an anchor-local ray.
    /// The callback may tighten the inclusive ray limit after accepting a hit.
    /// Ordinals refer to the prototype's original `indices.chunks_exact(3)` order.
    pub fn visit_ray_candidates(
        &self,
        ray: PickRay,
        mut max_t: f64,
        mut visit: impl FnMut(usize, f64) -> f64,
    ) {
        if self
            .nodes
            .first()
            .is_some_and(|root| root.bounds.ray_entry(ray, max_t).is_some())
        {
            self.visit_node(0, ray, &mut max_t, &mut visit);
        }
    }

    fn visit_node(
        &self,
        index: usize,
        ray: PickRay,
        max_t: &mut f64,
        visit: &mut impl FnMut(usize, f64) -> f64,
    ) {
        match &self.nodes[index].kind {
            NodeKind::Leaf(range) => {
                for &ordinal in &self.ordinals[range.clone()] {
                    *max_t = max_t.min(visit(ordinal, *max_t));
                }
            }
            NodeKind::Branch { left, right } => {
                let mut children = [*left, *right]
                    .map(|child| (child, self.nodes[child].bounds.ray_entry(ray, *max_t)));
                if children[0].1.is_none()
                    || matches!((children[0].1, children[1].1), (Some(a), Some(b)) if b < a)
                {
                    children.swap(0, 1);
                }
                for (child, entry) in children {
                    if entry.is_some_and(|near| near <= *max_t) {
                        self.visit_node(child, ray, max_t, visit);
                    }
                }
            }
        }
    }
}

pub(crate) fn triangle_positions(
    prototype: &PartPrototype,
    indices: &[u32],
) -> Option<[[f64; 3]; 3]> {
    let position = |index: u32| {
        Some(
            prototype
                .vertices
                .get(index as usize)?
                .position
                .map(f64::from),
        )
    };
    Some([
        position(indices[0])?,
        position(indices[1])?,
        position(indices[2])?,
    ])
}

fn build_node(
    nodes: &mut Vec<Node>,
    triangles: &mut [Triangle],
    start: usize,
    depth: usize,
) -> usize {
    let index = nodes.len();
    let bounds = triangles
        .iter()
        .fold(Bounds::EMPTY, |bounds, tri| bounds.union(tri.bounds));
    nodes.push(Node {
        bounds,
        kind: NodeKind::Leaf(start..start + triangles.len()),
    });
    if triangles.len() > LEAF_SIZE && depth < MAX_DEPTH {
        if let Some(split) = best_split(triangles, bounds) {
            let mut middle = 0;
            for i in 0..triangles.len() {
                if split.bin(&triangles[i]) <= split.last_left_bin {
                    triangles.swap(i, middle);
                    middle += 1;
                }
            }
            let (left, right) = triangles.split_at_mut(middle);
            let left = build_node(nodes, left, start, depth + 1);
            let right = build_node(nodes, right, start + middle, depth + 1);
            nodes[index].kind = NodeKind::Branch { left, right };
        }
    }
    index
}

fn best_split(triangles: &[Triangle], bounds: Bounds) -> Option<Split> {
    let parent_area = bounds.area();
    let mut best_cost = triangles.len() as f64 * parent_area;
    let mut best = None;
    for axis in 0..3 {
        let (min, max) = triangles
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), t| {
                (min.min(t.center[axis]), max.max(t.center[axis]))
            });
        if min == max {
            continue;
        }
        let split = Split {
            axis,
            min,
            scale: BIN_COUNT as f64 / (max - min),
            last_left_bin: 0,
        };
        let mut bins = [Bin::EMPTY; BIN_COUNT];
        for triangle in triangles {
            let bin = &mut bins[split.bin(triangle)];
            *bin = bin.merge(Bin {
                bounds: triangle.bounds,
                count: 1,
            });
        }
        let mut right = [Bin::EMPTY; BIN_COUNT];
        for i in (0..BIN_COUNT - 1).rev() {
            right[i] = right[i + 1].merge(bins[i + 1]);
        }
        let mut left = Bin::EMPTY;
        for i in 0..BIN_COUNT - 1 {
            left = left.merge(bins[i]);
            let right = right[i];
            if left.count == 0 || right.count == 0 {
                continue;
            }
            let cost = parent_area
                + left.bounds.area() * left.count as f64
                + right.bounds.area() * right.count as f64;
            if cost < best_cost {
                best_cost = cost;
                best = Some(Split {
                    last_left_bin: i,
                    ..split
                });
            }
        }
    }
    best
}
