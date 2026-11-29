//! Two-level spatial queries over shared local-space triangle geometry.

use std::{collections::BTreeMap, sync::Arc, thread};

use cad_math::Mat4;

use crate::{
    Aabb3, LbvhTree, RayHit, TriRef,
    lbvh::{dot, parallel_worker_count, sub},
    morton_3d,
};

/// Local-space geometry shared by every instance of a prototype. The LBVH owns
/// the triangle vector in input order. A hash must identify immutable geometry
/// and face slots across all scenes on the same backend.
#[derive(Debug)]
pub struct BlasPrototype {
    tree: LbvhTree,
    local_bounds: Aabb3,
    prototype_hash: u64,
    triangle_count: usize,
}

impl BlasPrototype {
    pub fn build(prototype_hash: u64, triangles: &[TriRef]) -> Self {
        let tree = LbvhTree::build(triangles);
        let local_bounds = tree.scene_bounds().unwrap_or(Aabb3 {
            min: [0.0; 3],
            max: [0.0; 3],
        });
        Self {
            tree,
            local_bounds,
            prototype_hash,
            triangle_count: triangles.len(),
        }
    }

    pub fn tree(&self) -> &LbvhTree {
        &self.tree
    }

    pub fn local_bounds(&self) -> &Aabb3 {
        &self.local_bounds
    }

    pub fn prototype_hash(&self) -> u64 {
        self.prototype_hash
    }

    pub fn triangle_count(&self) -> usize {
        self.triangle_count
    }

    pub fn triangles(&self) -> &[TriRef] {
        self.tree.triangles()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TlasInstance {
    pub instance_id: u32,
    pub prototype_hash: u64,
    pub world_from_local: [[f64; 4]; 4],
    pub local_from_world: [[f64; 4]; 4],
    pub world_aabb: Aabb3,
}

impl TlasInstance {
    /// Computes the inverse and world bounds for a row-major affine transform.
    /// Singular or non-finite transforms and non-finite bounds return `None`.
    pub fn from_matrix(
        instance_id: u32,
        prototype_hash: u64,
        world_from_local: [[f64; 4]; 4],
        local_bounds: &Aabb3,
    ) -> Option<Self> {
        if world_from_local[3] != [0.0, 0.0, 0.0, 1.0] || !valid_bounds(local_bounds) {
            return None;
        }
        let world = Mat4::from_rows(world_from_local);
        // Invert just the linear part so large translations never become pivots.
        let inverse_linear = world.linear_mat3().try_inverse().ok()?;
        let inverse_translation = inverse_linear.mul_vec(world.translation().map(|v| -v));
        let local_from_world =
            Mat4::from_rotation_translation(inverse_linear, inverse_translation).m;
        let world_aabb = transform_bounds(&world, local_bounds);
        (inverse_translation.into_iter().all(f64::is_finite) && valid_bounds(&world_aabb))
            .then_some(Self {
                instance_id,
                prototype_hash,
                world_from_local,
                local_from_world,
                world_aabb,
            })
    }
}

#[derive(Debug)]
pub struct TlasScene {
    prototypes: BTreeMap<u64, Arc<BlasPrototype>>,
    instances: Vec<TlasInstance>,
    instance_lookup: BTreeMap<u32, usize>,
    triangle_offsets: Vec<usize>,
    nodes: Vec<TlasNode>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TlasNode {
    pub(crate) bounds: Aabb3,
    pub(crate) instance_index: Option<usize>,
    pub(crate) escape: usize,
}

impl TlasScene {
    /// Builds a Morton-ordered BVH over the supplied instance bounds.
    ///
    /// # Panics
    /// Panics if instance IDs repeat, a referenced prototype is missing or
    /// mismatched, bounds are invalid, or the logical triangle count overflows.
    pub fn build(
        prototypes: BTreeMap<u64, Arc<BlasPrototype>>,
        instances: Vec<TlasInstance>,
    ) -> Self {
        let mut triangle_count = 0usize;
        let mut triangle_offsets = Vec::with_capacity(instances.len());
        let mut instance_lookup = BTreeMap::new();
        let mut referenced = BTreeMap::new();
        for (index, instance) in instances.iter().enumerate() {
            assert!(
                instance_lookup
                    .insert(instance.instance_id, index)
                    .is_none(),
                "duplicate TLAS instance ID"
            );
            assert!(
                valid_bounds(&instance.world_aabb),
                "invalid TLAS instance bounds"
            );
            let prototype = referenced
                .entry(instance.prototype_hash)
                .or_insert_with(|| {
                    let prototype = &prototypes[&instance.prototype_hash];
                    assert_eq!(instance.prototype_hash, prototype.prototype_hash());
                    Arc::clone(prototype)
                });
            triangle_offsets.push(triangle_count);
            triangle_count = triangle_count
                .checked_add(prototype.triangle_count())
                .expect("TLAS triangle count overflow");
        }

        let mut nodes = Vec::new();
        if let Some(scene_bounds) = instances
            .iter()
            .map(|instance| instance.world_aabb)
            .reduce(Aabb3::union)
        {
            let mut leaves = vec![(0, 0); instances.len()];
            let workers = parallel_worker_count(instances.len());
            if workers == 1 {
                morton_keys(&instances, &mut leaves, 0, scene_bounds);
            } else {
                let chunk_size = instances.len().div_ceil(workers);
                thread::scope(|scope| {
                    for (i, (instances, leaves)) in instances
                        .chunks(chunk_size)
                        .zip(leaves.chunks_mut(chunk_size))
                        .enumerate()
                    {
                        scope.spawn(move || {
                            morton_keys(instances, leaves, i * chunk_size, scene_bounds)
                        });
                    }
                });
            }
            leaves.sort_unstable();
            nodes.reserve(2 * leaves.len() - 1);
            build_subtree(&mut nodes, &leaves, &instances);
        }
        Self {
            prototypes: referenced,
            instances,
            instance_lookup,
            triangle_offsets,
            nodes,
        }
    }

    /// Returns sorted instance ID pairs, including touching AABBs. The clearance
    /// pads one box per test on each axis, as in the triangle broad phase.
    /// BVH pruning gives typical O(N log N) traversal for sparse assemblies.
    /// Dense or poorly separated bounds can require quadratic work.
    pub fn broadphase_instance_pairs(&self, clearance_mm: f64) -> Vec<(u32, u32)> {
        let workers = parallel_worker_count(self.instances.len());
        let mut pairs = if workers == 1 {
            self.query_instance_pairs(&self.instances, clearance_mm)
        } else {
            thread::scope(|scope| {
                let jobs: Vec<_> = self
                    .instances
                    .chunks(self.instances.len().div_ceil(workers))
                    .map(|chunk| {
                        scope.spawn(move || self.query_instance_pairs(chunk, clearance_mm))
                    })
                    .collect();
                jobs.into_iter()
                    .flat_map(|job| job.join().expect("TLAS query worker panicked"))
                    .collect()
            })
        };
        pairs.sort_unstable();
        pairs
    }

    fn query_instance_pairs(
        &self,
        instances: &[TlasInstance],
        clearance_mm: f64,
    ) -> Vec<(u32, u32)> {
        let mut pairs = Vec::new();
        for instance in instances {
            let query = instance.world_aabb.expand(clearance_mm);
            let mut index = 0;
            while let Some(node) = self.nodes.get(index) {
                if !node.bounds.intersects(&query) {
                    index = node.escape;
                    continue;
                }
                if let Some(other) = node.instance_index {
                    let other_id = self.instances[other].instance_id;
                    if instance.instance_id < other_id {
                        pairs.push((instance.instance_id, other_id));
                    }
                }
                index += 1;
            }
        }
        pairs
    }

    /// Casts a two-sided ray. The result uses the instance ID and the index
    /// the triangle would have if the instances were flattened in input order.
    pub fn raycast_closest(&self, origin: [f64; 3], direction: [f64; 3]) -> Option<RayHit> {
        let (direction, _, _) = normalize_ray(direction)?;
        if !origin.into_iter().all(f64::is_finite) {
            return None;
        }
        let mut best: Option<RayHit> = None;
        let mut index = 0;
        while let Some(node) = self.nodes.get(index) {
            if !node.bounds.ray_intersects(origin, direction) {
                index = node.escape;
                continue;
            }
            index += 1;
            let Some(instance_index) = node.instance_index else {
                continue;
            };
            let instance = &self.instances[instance_index];
            let world = Mat4::from_rows(instance.world_from_local);
            let local = Mat4::from_rows(instance.local_from_world);
            let local_origin = local.transform_vector(sub(origin, world.translation()));
            let local_dir = local.transform_vector(direction);
            let Some((_, scale, magnitude)) = normalize_ray(local_dir) else {
                continue;
            };
            let prototype = &self.prototypes[&instance.prototype_hash];
            let Some(mut hit) =
                prototype
                    .tree()
                    .cast_ray_nearest_where(local_origin, local_dir, |_, _, _| true)
            else {
                continue;
            };
            // Undo local direction normalization to recover the world ray parameter.
            hit.distance_mm = (hit.distance_mm / magnitude) / scale;
            hit.instance_id = instance.instance_id;
            hit.triangle_index += self.triangle_offsets[instance_index];
            if hit.distance_mm.is_finite()
                && best.is_none_or(|old| {
                    (hit.distance_mm, hit.triangle_index) < (old.distance_mm, old.triangle_index)
                })
            {
                best = Some(hit);
            }
        }
        best
    }

    /// Keeps instance pairs for which at least one pair of world-space triangle
    /// AABBs overlaps within the requested clearance.
    pub fn intersecting_instance_triangle_pairs(&self, clearance_mm: f64) -> Vec<(u32, u32)> {
        self.broadphase_instance_pairs(clearance_mm)
            .into_iter()
            .filter(|&(a, b)| {
                let a = &self.instances[self.instance_lookup[&a]];
                let b = &self.instances[self.instance_lookup[&b]];
                let world_a = Mat4::from_rows(a.world_from_local);
                let world_b = Mat4::from_rows(b.world_from_local);
                let triangles_a = self.prototypes[&a.prototype_hash].triangles();
                let triangles_b = self.prototypes[&b.prototype_hash].triangles();
                triangles_a.iter().any(|tri_a| {
                    let query = triangle_bounds(&world_a, tri_a).expand(clearance_mm);
                    query.intersects(&b.world_aabb)
                        && triangles_b
                            .iter()
                            .any(|tri_b| query.intersects(&triangle_bounds(&world_b, tri_b)))
                })
            })
            .collect()
    }

    #[cfg(feature = "wgpu-compute")]
    pub(crate) fn prototypes(&self) -> impl Iterator<Item = &BlasPrototype> {
        self.prototypes.values().map(Arc::as_ref)
    }

    #[cfg(feature = "wgpu-compute")]
    pub(crate) fn instances(&self) -> &[TlasInstance] {
        &self.instances
    }

    #[cfg(feature = "wgpu-compute")]
    pub(crate) fn nodes(&self) -> &[TlasNode] {
        &self.nodes
    }
}

fn morton_keys(instances: &[TlasInstance], leaves: &mut [(u32, usize)], base: usize, scene: Aabb3) {
    for (offset, (instance, key)) in instances.iter().zip(leaves).enumerate() {
        let bounds = instance.world_aabb;
        let [x, y, z] = std::array::from_fn(|i| bounds.min[i].midpoint(bounds.max[i]));
        *key = (morton_3d(x, y, z, scene.min, scene.max), base + offset);
    }
}

fn build_subtree(
    nodes: &mut Vec<TlasNode>,
    leaves: &[(u32, usize)],
    instances: &[TlasInstance],
) -> Aabb3 {
    let index = nodes.len();
    let mut node = TlasNode {
        bounds: instances[leaves[0].1].world_aabb,
        instance_index: None,
        escape: 0,
    };
    nodes.push(node);
    if let [(_, instance_index)] = leaves {
        node.instance_index = Some(*instance_index);
    } else {
        let (left, right) = leaves.split_at(leaves.len() / 2);
        node.bounds =
            build_subtree(nodes, left, instances).union(build_subtree(nodes, right, instances));
    }
    node.escape = nodes.len();
    nodes[index] = node;
    node.bounds
}

fn valid_bounds(bounds: &Aabb3) -> bool {
    (0..3).all(|i| {
        bounds.min[i].is_finite() && bounds.max[i].is_finite() && bounds.min[i] <= bounds.max[i]
    })
}

fn transform_bounds(transform: &Mat4, bounds: &Aabb3) -> Aabb3 {
    // Each affine output coordinate takes its extrema at the corners selected
    // by the signs of the corresponding matrix row.
    let corner = |row: usize, max: bool| {
        std::array::from_fn(|i| {
            if (transform.m[row][i] >= 0.0) == max {
                bounds.max[i]
            } else {
                bounds.min[i]
            }
        })
    };
    Aabb3 {
        min: std::array::from_fn(|row| transform.transform_point(corner(row, false))[row]),
        max: std::array::from_fn(|row| transform.transform_point(corner(row, true))[row]),
    }
}

fn triangle_bounds(transform: &Mat4, tri: &TriRef) -> Aabb3 {
    TriRef {
        a: transform.transform_point(tri.a),
        b: transform.transform_point(tri.b),
        c: transform.transform_point(tri.c),
        ..*tri
    }
    .aabb()
}

fn normalize_ray(direction: [f64; 3]) -> Option<([f64; 3], f64, f64)> {
    let scale = direction.map(f64::abs).into_iter().fold(0.0, f64::max);
    if scale == 0.0 || !direction.into_iter().all(f64::is_finite) {
        return None;
    }
    let direction = direction.map(|v| v / scale);
    let magnitude = dot(direction, direction).sqrt();
    Some((direction.map(|v| v / magnitude), scale, magnitude))
}
