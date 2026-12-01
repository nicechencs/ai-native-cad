//! Headless WebGPU execution for Morton, LBVH broad phase, ray-beam DFM, and 3D voxel FEA passes.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Mutex, mpsc},
};

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

pub use crate::backend::{GpuComputeBackend, GpuComputeError};
use crate::{
    Aabb3, BlasPrototype, DfmConfig, DfmReport, DfmViolationKind, FaceDfmMetrics, GpuLbvhNode,
    LbvhTree, ResidentCacheStats, RoiAnchor, TlasScene, TriRef,
    dfm_raybeam::{pull_ray_origin, rolling_sphere_min_thickness_per_face, select_face_samples},
    lbvh::{cross, dot, parallel_worker_count, sub},
    morton::morton_3d,
    shaders::{
        DF32_WGSL_LIB, LBVH_BROADPHASE_WGSL, MORTON_WGSL, RAYBEAM_DFM_WGSL,
        SURFACE_DEVIATION_WGSL, VOXEL_FEA_WGSL,
    },
    voxel_fea::{
        PreparedVoxelFea, VoxelFeaConfig, VoxelFeaReport, apply_matrix_free_stiffness,
        finalize_voxel_fea_report, l2_norm, prepare_voxel_fea, solve_prepared_voxel_fea_cpu,
    },
};

const WORKGROUP_SIZE: u32 = 64;
const MORTON_BINS: usize = 1024;
const MAX_PAGE_BYTES: usize = 128 * 1024 * 1024;
// Pipeline B caps a sample page at 4,194,240 samples for 65,535 workgroups * 64.
const MAX_DFM_SAMPLES_PER_PAGE: usize = 4_194_240;
// The aggregation shader stores unsigned micrometers with a reserved sentinel.
const MAX_DFM_DISTANCE_MM: f32 = 4_294_966.0;
// Voxel FEA GPU dispatch threshold and inner f32 PCG batching.
pub(crate) const GPU_VOXEL_FEA_MIN_DOFS: usize = 300;
const FEA_BATCH_ITERS: usize = 64;
const FEA_OUTER_CYCLES: usize = 8;

/// Query bounding box + metadata for [`GpuComputeContext::broadphase_candidate_pairs`].
#[derive(Clone, Copy, Debug)]
pub struct BroadphaseQuery {
    pub bounds_local: Aabb3,
    pub instance_id: u32,
    pub face_slot_id: u32,
    pub item_id: u32,
}

const DEFAULT_RESIDENT_CACHE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug)]
struct ResidentPrototypeBuffers {
    nodes: wgpu::Buffer,
    triangles: wgpu::Buffer,
    last_used: u128,
}

impl ResidentPrototypeBuffers {
    fn bytes(&self) -> u64 {
        self.nodes.size() + self.triangles.size()
    }
}

#[derive(Debug)]
struct ResidentPrototypeBufferCache {
    budget_bytes: u64,
    stats: ResidentCacheStats,
    entries: BTreeMap<u64, ResidentPrototypeBuffers>,
    recency: BTreeSet<(u128, u64)>,
    clock: u128,
}

impl ResidentPrototypeBufferCache {
    fn new() -> Self {
        Self {
            budget_bytes: DEFAULT_RESIDENT_CACHE_BYTES,
            stats: ResidentCacheStats::default(),
            entries: BTreeMap::new(),
            recency: BTreeSet::new(),
            clock: 0,
        }
    }

    fn evict_to_fit(&mut self, additional_bytes: u64) {
        while self.stats.resident_bytes > self.budget_bytes - additional_bytes {
            let (_, hash) = self
                .recency
                .pop_first()
                .expect("resident cache has an eviction candidate");
            let entry = self
                .entries
                .remove(&hash)
                .expect("resident cache entry exists");
            self.stats.resident_bytes -= entry.bytes();
            self.stats.evictions += 1;
        }
        self.stats.entries = self.entries.len();
    }

    fn retain(&mut self, context: &GpuComputeContext, prototype: &BlasPrototype) {
        let count = prototype.triangle_count();
        if count == 0 {
            return;
        }
        let hash = prototype.prototype_hash();
        self.clock += 1;
        if let Some(entry) = self.entries.get_mut(&hash) {
            self.stats.hits += 1;
            self.recency.remove(&(entry.last_used, hash));
            entry.last_used = self.clock;
            self.recency.insert((self.clock, hash));
            return;
        }
        self.stats.misses += 1;

        let node_count = 2 * count - 1;
        let node_bytes = byte_size::<GpuNode>(node_count);
        let triangle_bytes = byte_size::<GpuTriangle>(count);
        let buffer_limit = context
            .device
            .limits()
            .max_buffer_size
            .min(context.page_bytes_limit() as u64);
        let bytes = node_bytes + triangle_bytes;
        if node_bytes > buffer_limit || triangle_bytes > buffer_limit || bytes > self.budget_bytes {
            return;
        }
        let Some(nodes) = prototype.tree().gpu_nodes([0.0; 3]) else {
            return;
        };
        let nodes: Vec<_> = nodes.into_iter().map(GpuNode::from).collect();
        let triangles: Vec<_> = prototype
            .triangles()
            .iter()
            .enumerate()
            .map(|(index, tri)| GpuTriangle {
                a: split_position(tri.a),
                b: split_position(tri.b),
                c: split_position(tri.c),
                ids: [tri.instance_id, tri.face_slot_id, index as u32, 0],
            })
            .collect();
        self.evict_to_fit(bytes);
        let storage = wgpu::BufferUsages::STORAGE;
        let entry = ResidentPrototypeBuffers {
            nodes: context.upload("Resident BLAS nodes", &nodes, storage),
            triangles: context.upload("Resident BLAS triangles", &triangles, storage),
            last_used: self.clock,
        };
        self.stats.resident_bytes += entry.bytes();
        self.entries.insert(hash, entry);
        self.recency.insert((self.clock, hash));
        self.stats.entries = self.entries.len();
    }
}

#[derive(Debug)]
pub struct GpuComputeContext {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter: wgpu::AdapterInfo,
    morton: wgpu::ComputePipeline,
    broadphase: wgpu::ComputePipeline,
    dfm_trace: wgpu::ComputePipeline,
    dfm_aggregate: wgpu::ComputePipeline,
    surface_deviation: wgpu::ComputePipeline,
    fea_bind_layout: wgpu::BindGroupLayout,
    fea_spmv_and_pap: wgpu::ComputePipeline,
    fea_reduce_pap: wgpu::ComputePipeline,
    fea_update_urz: wgpu::ComputePipeline,
    fea_reduce_rz: wgpu::ComputePipeline,
    fea_update_p: wgpu::ComputePipeline,
    resident_cache: Mutex<ResidentPrototypeBufferCache>,
}

impl GpuComputeBackend {
    pub(crate) fn from_context_result(result: Result<GpuComputeContext, GpuComputeError>) -> Self {
        match result {
            Ok(context) => Self::Wgpu(context),
            Err(error) => {
                warn_gpu_fallback(
                    "auto_backend",
                    gpu_error_type(&error),
                    format!("WebGPU backend unavailable ({error}); switching to CPU fallback"),
                );
                Self::CpuFallback
            }
        }
    }
}

impl GpuComputeContext {
    pub fn try_new() -> Result<Self, GpuComputeError> {
        cad_observe::with_gpu_driver_init_lock(|| {
            pollster::block_on(async {
                let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
                let mut last_error = GpuComputeError::NoAdapter;
                for force_fallback_adapter in [false, true] {
                    let Some(adapter) = instance
                        .request_adapter(&wgpu::RequestAdapterOptions {
                            power_preference: wgpu::PowerPreference::HighPerformance,
                            force_fallback_adapter,
                            compatible_surface: None,
                        })
                        .await
                    else {
                        continue;
                    };
                    warn_if_fallback_adapter(&adapter.get_info(), force_fallback_adapter);
                    match Self::from_adapter(adapter).await {
                        Ok(context) => return Ok(context),
                        Err(error) => last_error = error,
                    }
                }
                Err(last_error)
            })
        })
    }

    async fn from_adapter(adapter: wgpu::Adapter) -> Result<Self, GpuComputeError> {
        let adapter_info = adapter.get_info();
        let adapter_limits = adapter.limits();
        let (device, queue) = match adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("cad-gpu-compute"),
                    required_limits: adapter_limits,
                    ..Default::default()
                },
                None,
            )
            .await
        {
            Ok(pair) => pair,
            Err(_) => {
                adapter
                    .request_device(
                        &wgpu::DeviceDescriptor {
                            label: Some("cad-gpu-compute"),
                            required_limits: wgpu::Limits::downlevel_defaults(),
                            ..Default::default()
                        },
                        None,
                    )
                    .await?
            }
        };

        device.push_error_scope(wgpu::ErrorFilter::Internal);
        device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let morton = shader(&device, "Morton", MORTON_WGSL);
        let broadphase = shader(&device, "LBVH broad phase", LBVH_BROADPHASE_WGSL);
        let dfm = shader(
            &device,
            "Ray-beam DFM",
            &format!("{DF32_WGSL_LIB}{RAYBEAM_DFM_WGSL}"),
        );
        let fea = shader(&device, "Voxel FEA", VOXEL_FEA_WGSL);
        let surface_dev_shader = shader(&device, "Surface deviation", SURFACE_DEVIATION_WGSL);
        let morton = pipeline(&device, &morton, "main");
        let broadphase = pipeline(&device, &broadphase, "main");
        let dfm_trace = pipeline(&device, &dfm, "main");
        let dfm_aggregate = pipeline(&device, &dfm, "aggregate");
        let surface_deviation = pipeline(&device, &surface_dev_shader, "main");

        let fea_bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("voxel-fea-layout"),
            entries: &[
                storage_layout_entry(0, wgpu::BufferBindingType::Uniform),
                storage_layout_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                storage_layout_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                storage_layout_entry(3, wgpu::BufferBindingType::Storage { read_only: true }),
                storage_layout_entry(4, wgpu::BufferBindingType::Storage { read_only: true }),
                storage_layout_entry(5, wgpu::BufferBindingType::Storage { read_only: false }),
                storage_layout_entry(6, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let fea_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("voxel-fea-pipeline-layout"),
            bind_group_layouts: &[&fea_bind_layout],
            push_constant_ranges: &[],
        });
        let fea_spmv_and_pap =
            pipeline_with_layout(&device, &fea_pipe_layout, &fea, "spmv_and_pap");
        let fea_reduce_pap = pipeline_with_layout(&device, &fea_pipe_layout, &fea, "reduce_pap");
        let fea_update_urz =
            pipeline_with_layout(&device, &fea_pipe_layout, &fea, "update_urz_and_reduce");
        let fea_reduce_rz = pipeline_with_layout(
            &device,
            &fea_pipe_layout,
            &fea,
            "reduce_rz_and_update_p_prep",
        );
        let fea_update_p = pipeline_with_layout(&device, &fea_pipe_layout, &fea, "update_p");

        let validation_error = device.pop_error_scope().await;
        let memory_error = device.pop_error_scope().await;
        let internal_error = device.pop_error_scope().await;
        if let Some(error) = validation_error.or(memory_error).or(internal_error) {
            return Err(GpuComputeError::Pipeline(error));
        }

        Ok(Self {
            device,
            queue,
            adapter: adapter_info,
            morton,
            broadphase,
            dfm_trace,
            dfm_aggregate,
            surface_deviation,
            fea_bind_layout,
            fea_spmv_and_pap,
            fea_reduce_pap,
            fea_update_urz,
            fea_reduce_rz,
            fea_update_p,
            resident_cache: Mutex::new(ResidentPrototypeBufferCache::new()),
        })
    }

    pub fn adapter_info(&self) -> String {
        format!(
            "{} ({:?}, {:?})",
            self.adapter.name, self.adapter.backend, self.adapter.device_type
        )
    }

    pub fn is_software_adapter(&self) -> bool {
        self.adapter.device_type == wgpu::DeviceType::Cpu
    }

    pub fn resident_cache_stats(&self) -> ResidentCacheStats {
        self.resident_cache
            .lock()
            .expect("resident cache lock poisoned")
            .stats
    }

    /// Changes the byte limit for resident prototype buffers, evicting LRU entries as needed.
    pub fn set_resident_cache_budget_bytes(&self, budget_bytes: u64) {
        let mut cache = self
            .resident_cache
            .lock()
            .expect("resident cache lock poisoned");
        cache.budget_bytes = budget_bytes;
        cache.evict_to_fit(0);
    }

    pub(crate) fn retain_scene_prototypes(&self, scene: &TlasScene) {
        let mut cache = self
            .resident_cache
            .lock()
            .expect("resident cache lock poisoned");
        for prototype in scene.prototypes() {
            cache.retain(self, prototype);
        }
    }

    pub(crate) fn tlas_broadphase_pairs(
        &self,
        scene: &TlasScene,
        clearance_mm: f64,
    ) -> Result<Vec<(u32, u32)>, GpuComputeError> {
        let instances = scene.instances();
        let nodes = scene.nodes();
        if instances.len() < 2 {
            return Ok(Vec::new());
        }
        if instances.len() > self.dispatch_capacity()
            || instances.len() > self.page_capacity::<GpuBroadphaseQuery>()
            || nodes.len() > self.page_capacity::<GpuNode>()
        {
            return Err(GpuComputeError::WorkloadLimit);
        }
        let root = nodes[0].bounds;
        let origin = std::array::from_fn(|i| root.min[i].midpoint(root.max[i]));
        let mut queries = Vec::with_capacity(instances.len());
        let mut ids = Vec::with_capacity(instances.len());
        for (i, instance) in instances.iter().enumerate() {
            let (lo, hi) = gpu_tlas_bounds(instance.world_aabb.expand(clearance_mm), origin)?;
            let instance_ids = [instance.instance_id, 0, i as u32, 0];
            ids.push(instance_ids);
            queries.push(GpuBroadphaseQuery {
                lo,
                hi,
                ids: instance_ids,
            });
        }
        let gpu_nodes: Vec<_> = nodes
            .iter()
            .map(|node| {
                let (lo, hi) = gpu_tlas_bounds(node.bounds, origin)?;
                Ok(GpuNode {
                    lo,
                    hi,
                    links: [
                        node.escape as u32,
                        node.instance_index.map_or(u32::MAX, |i| i as u32),
                        0,
                        0,
                    ],
                })
            })
            .collect::<Result<_, GpuComputeError>>()?;

        let capacity = (instances.len() * 16).min(self.page_bytes_limit().saturating_sub(16) / 16);
        if capacity == 0 {
            return Err(GpuComputeError::WorkloadLimit);
        }
        let storage = wgpu::BufferUsages::STORAGE;
        let params = self.upload(
            "TLAS broadphase params",
            &[BroadphaseParams {
                query_start: 0,
                query_count: instances.len() as u32,
                node_count: nodes.len() as u32,
                output_capacity: capacity as u32,
                clearance_mm: 0.0,
                _pad: [0.0; 3],
            }],
            wgpu::BufferUsages::UNIFORM,
        );
        let queries = self.upload("TLAS broadphase queries", &queries, storage);
        let nodes = self.upload("TLAS broadphase nodes", &gpu_nodes, storage);
        let ids = self.upload("TLAS instance IDs", &ids, storage);
        let output = self.buffer(
            "TLAS broadphase output",
            byte_size::<[u32; 4]>(1 + capacity),
            storage | wgpu::BufferUsages::COPY_SRC,
        );
        let bindings = self.bind(
            &self.broadphase,
            &[
                (0, &params),
                (1, &queries),
                (2, &nodes),
                (3, &ids),
                (4, &output),
            ],
        );
        let header: Vec<[u32; 4]> = self.readback(&output, 1, |encoder| {
            dispatch(encoder, &self.broadphase, &bindings, instances.len());
        })?;
        if header[0][1] != 0 {
            return Err(GpuComputeError::WorkloadLimit);
        }
        let candidates: Vec<[u32; 4]> = self.readback_range(&output, 16, header[0][0] as usize)?;
        let mut pairs = Vec::with_capacity(candidates.len());
        for [a, b, _, _] in candidates {
            let a = &instances[a as usize];
            let b = &instances[b as usize];
            if a.world_aabb.expand(clearance_mm).intersects(&b.world_aabb) {
                pairs.push((a.instance_id, b.instance_id));
            }
        }
        pairs.sort_unstable();
        Ok(pairs)
    }

    pub fn compute_morton_codes(
        &self,
        centroids: &[[f32; 3]],
        scene_min: [f32; 3],
        scene_max: [f32; 3],
    ) -> Result<Vec<u32>, GpuComputeError> {
        if centroids.is_empty() {
            return Ok(Vec::new());
        }

        let thresholds = morton_thresholds(scene_min, scene_max);
        let thresholds = self.upload(
            "Morton thresholds",
            &thresholds,
            wgpu::BufferUsages::STORAGE,
        );
        let batch_size = self
            .dispatch_capacity()
            .min(self.page_capacity::<[u32; 4]>());
        let mut codes = Vec::with_capacity(centroids.len());
        for batch in centroids.chunks(batch_size) {
            let points: Vec<_> = batch
                .iter()
                .map(|point| {
                    let [x, y, z] = point.map(f32::to_bits);
                    [x, y, z, 0]
                })
                .collect();
            let params = self.upload(
                "Morton parameters",
                &[[batch.len() as u32, 0, 0, 0]],
                wgpu::BufferUsages::UNIFORM,
            );
            let points = self.upload("Morton centroids", &points, wgpu::BufferUsages::STORAGE);
            let output = self.buffer(
                "Morton codes",
                byte_size::<u32>(batch.len()),
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            );
            let bindings = self.bind(
                &self.morton,
                &[(0, &params), (1, &points), (2, &thresholds), (3, &output)],
            );
            codes.extend(self.readback::<u32>(&output, batch.len(), |encoder| {
                dispatch(encoder, &self.morton, &bindings, batch.len());
            })?);
        }
        Ok(codes)
    }

    /// Computes signed closest-point distances `(signed_distance_mm, nearest_tri_idx)`
    /// from `queries` to `tree` using the WebGPU LBVH surface deviation kernel.
    pub fn closest_point_distances(
        &self,
        tree: &LbvhTree,
        queries: &[[f64; 3]],
        roi: RoiAnchor,
    ) -> Result<Vec<(f64, u32)>, GpuComputeError> {
        if queries.is_empty() {
            return Ok(Vec::new());
        }
        let triangles = tree.triangles();
        if triangles.is_empty() {
            return Err(GpuComputeError::WorkloadLimit);
        }
        let gpu_nodes: Vec<GpuNode> = tree
            .gpu_nodes(roi.origin_mm)
            .ok_or(GpuComputeError::DfmGeometryRange)?
            .into_iter()
            .map(GpuNode::from)
            .collect();
        if gpu_nodes.len() > self.page_capacity::<GpuNode>()
            || triangles.len() > self.page_capacity::<GpuDevTriangle>()
        {
            return Err(GpuComputeError::WorkloadLimit);
        }

        let mut gpu_tris = Vec::with_capacity(triangles.len());
        for tri in triangles {
            let a = roi
                .to_local_f32(tri.a)
                .ok_or(GpuComputeError::DfmGeometryRange)?;
            let b = roi
                .to_local_f32(tri.b)
                .ok_or(GpuComputeError::DfmGeometryRange)?;
            let c = roi
                .to_local_f32(tri.c)
                .ok_or(GpuComputeError::DfmGeometryRange)?;
            gpu_tris.push(GpuDevTriangle {
                a: [a[0], a[1], a[2], 0.0],
                b: [b[0], b[1], b[2], 0.0],
                c: [c[0], c[1], c[2], 0.0],
            });
        }

        let storage = wgpu::BufferUsages::STORAGE;
        let nodes_buf = self.upload("Dev LBVH nodes", &gpu_nodes, storage);
        let tris_buf = self.upload("Dev triangles", &gpu_tris, storage);

        let batch_size = self
            .dispatch_capacity()
            .min(self.page_capacity::<[f32; 4]>())
            .min(self.page_capacity::<GpuDevResult>());
        let mut out = Vec::with_capacity(queries.len());
        for chunk in queries.chunks(batch_size) {
            let mut gpu_queries = Vec::with_capacity(chunk.len());
            for &q in chunk {
                let lq = roi
                    .to_local_f32(q)
                    .ok_or(GpuComputeError::DfmGeometryRange)?;
                gpu_queries.push([lq[0], lq[1], lq[2], 0.0]);
            }
            let params_buf = self.upload(
                "Dev params",
                &[DevParams {
                    query_count: chunk.len() as u32,
                    node_count: gpu_nodes.len() as u32,
                    tri_count: gpu_tris.len() as u32,
                    _pad: 0,
                }],
                wgpu::BufferUsages::UNIFORM,
            );
            let queries_buf = self.upload("Dev queries", &gpu_queries, storage);
            let results_buf = self.buffer(
                "Dev results",
                byte_size::<GpuDevResult>(chunk.len()),
                storage | wgpu::BufferUsages::COPY_SRC,
            );
            let bindings = self.bind(
                &self.surface_deviation,
                &[
                    (0, &params_buf),
                    (1, &queries_buf),
                    (2, &nodes_buf),
                    (3, &tris_buf),
                    (4, &results_buf),
                ],
            );
            let raw: Vec<GpuDevResult> = self.readback(&results_buf, chunk.len(), |encoder| {
                dispatch(encoder, &self.surface_deviation, &bindings, chunk.len());
            })?;
            for (idx, res) in raw.into_iter().enumerate() {
                if (res.flags & 1) != 0 || res.nearest_tri_idx == u32::MAX {
                    if let Some(hit) = tree.closest_point(chunk[idx]) {
                        out.push((hit.signed_distance_mm, hit.triangle_index as u32));
                    } else {
                        out.push((f64::INFINITY, u32::MAX));
                    }
                } else {
                    out.push((f64::from(res.signed_dist), res.nearest_tri_idx));
                }
            }
        }
        Ok(out)
    }

    /// Runs GPU LBVH broad-phase candidate filtering across `<= 128 MiB` query and
    /// target pages with a conservative `4.0 * anchor.max_f32_ulp_mm(...)` margin.
    ///
    /// Returns `[query_item_id, target_triangle_id, query_face_slot, target_face_slot]`
    /// records for pairs where `query.instance_id < target.instance_id`.
    pub fn broadphase_candidate_pairs(
        &self,
        queries: &[BroadphaseQuery],
        local_targets: &[TriRef],
        anchor: &RoiAnchor,
        clearance_mm: f64,
    ) -> Result<Vec<[u32; 4]>, GpuComputeError> {
        self.broadphase_candidate_pairs_with_target_group(
            queries,
            local_targets,
            None,
            anchor,
            clearance_mm,
        )
    }

    pub(crate) fn broadphase_candidate_pairs_with_target_group(
        &self,
        queries: &[BroadphaseQuery],
        local_targets: &[TriRef],
        target_group_override: Option<u32>,
        anchor: &RoiAnchor,
        clearance_mm: f64,
    ) -> Result<Vec<[u32; 4]>, GpuComputeError> {
        if queries.is_empty() || local_targets.is_empty() {
            return Ok(Vec::new());
        }

        let mut overall_min = [f64::INFINITY; 3];
        let mut overall_max = [f64::NEG_INFINITY; 3];
        let mut gpu_queries = Vec::with_capacity(queries.len());
        for q in queries {
            let Some(lo) = to_finite_vec4(q.bounds_local.min) else {
                return Err(GpuComputeError::DfmGeometryRange);
            };
            let Some(hi) = to_finite_vec4(q.bounds_local.max) else {
                return Err(GpuComputeError::DfmGeometryRange);
            };
            for axis in 0..3 {
                overall_min[axis] = overall_min[axis].min(q.bounds_local.min[axis]);
                overall_max[axis] = overall_max[axis].max(q.bounds_local.max[axis]);
            }
            gpu_queries.push(GpuBroadphaseQuery {
                lo,
                hi,
                ids: [q.instance_id, q.face_slot_id, q.item_id, 0],
            });
        }
        for tri in local_targets {
            for pt in [tri.a, tri.b, tri.c] {
                for axis in 0..3 {
                    if !pt[axis].is_finite() {
                        return Err(GpuComputeError::DfmGeometryRange);
                    }
                    overall_min[axis] = overall_min[axis].min(pt[axis]);
                    overall_max[axis] = overall_max[axis].max(pt[axis]);
                }
            }
        }

        let ulp_mm = anchor.max_f32_ulp_mm(&Aabb3 {
            min: overall_min,
            max: overall_max,
        });
        let base_clearance = clearance_mm.max(0.0);
        let clearance_f32_base = base_clearance as f32;
        if !ulp_mm.is_finite() || !clearance_f32_base.is_finite() {
            return Err(GpuComputeError::DfmGeometryRange);
        }
        let clearance_ulp = f64::from(clearance_f32_base.next_up() - clearance_f32_base);
        let conservative = base_clearance + 4.0 * ulp_mm + 4.0 * clearance_ulp;
        let clearance_f32 = (conservative as f32).next_up();
        if !clearance_f32.is_finite() {
            return Err(GpuComputeError::DfmGeometryRange);
        }

        let query_page_cap = self
            .page_capacity::<GpuBroadphaseQuery>()
            .min(self.dispatch_capacity())
            .max(1);
        let target_page_cap = self
            .page_capacity::<[u32; 4]>()
            .min((self.page_capacity::<GpuNode>() + 1) / 2)
            .max(1);
        let max_output_cap = ((self.page_bytes_limit().saturating_sub(16)) / size_of::<[u32; 4]>())
            .max(1);

        let mut results = Vec::new();
        for (target_page_idx, target_chunk) in local_targets.chunks(target_page_cap).enumerate() {
            let target_base = target_page_idx * target_page_cap;
            for query_chunk in gpu_queries.chunks(query_page_cap) {
                let query_buf = self.upload(
                    "Broadphase queries",
                    query_chunk,
                    wgpu::BufferUsages::STORAGE,
                );
                self.dispatch_broadphase_target_slice(
                    &query_buf,
                    query_chunk.len(),
                    target_chunk,
                    target_base,
                    target_group_override,
                    clearance_f32,
                    max_output_cap,
                    &mut results,
                )?;
            }
        }
        Ok(results)
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_broadphase_target_slice(
        &self,
        query_buf: &wgpu::Buffer,
        total_queries: usize,
        target_slice: &[TriRef],
        target_base: usize,
        target_group_override: Option<u32>,
        clearance_f32: f32,
        max_output_cap: usize,
        results: &mut Vec<[u32; 4]>,
    ) -> Result<(), GpuComputeError> {
        let mut target_stack: Vec<(usize, &[TriRef], usize, usize)> =
            vec![(target_base, target_slice, 0, total_queries)];

        while let Some((slice_base, slice, q_start_init, q_count_init)) = target_stack.pop() {
            let tree = LbvhTree::build(slice);
            let gpu_nodes = tree
                .gpu_nodes([0.0; 3])
                .ok_or(GpuComputeError::DfmGeometryRange)?;
            let nodes: Vec<GpuNode> = gpu_nodes
                .into_iter()
                .map(|node| GpuNode {
                    lo: node.lo,
                    hi: node.hi,
                    links: node.links,
                })
                .collect();
            let target_ids: Vec<[u32; 4]> = slice
                .iter()
                .enumerate()
                .map(|(local_idx, tri)| {
                    [
                        target_group_override.unwrap_or(tri.instance_id),
                        tri.face_slot_id,
                        (slice_base + local_idx) as u32,
                        0,
                    ]
                })
                .collect();

            let node_count = nodes.len() as u32;
            let nodes_buf = self.upload("Broadphase nodes", &nodes, wgpu::BufferUsages::STORAGE);
            let ids_buf = self.upload(
                "Broadphase target ids",
                &target_ids,
                wgpu::BufferUsages::STORAGE,
            );

            let mut out_cap = (q_count_init.saturating_mul(16)).clamp(4096, max_output_cap);
            let mut out_buf = self.buffer(
                "Broadphase candidate page",
                16 + byte_size::<[u32; 4]>(out_cap),
                wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
            );
            let params_buf = self.buffer(
                "Broadphase params",
                size_of::<BroadphaseParams>() as u64,
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            );
            let mut bind_group = self.bind(
                &self.broadphase,
                &[
                    (0, &params_buf),
                    (1, query_buf),
                    (2, &nodes_buf),
                    (3, &ids_buf),
                    (4, &out_buf),
                ],
            );

            let mut query_stack = vec![(q_start_init, q_count_init)];
            while let Some((q_start, q_count)) = query_stack.pop() {
                self.queue.write_buffer(&out_buf, 0, &[0u8; 16]);
                let params = BroadphaseParams {
                    query_start: q_start as u32,
                    query_count: q_count as u32,
                    node_count,
                    output_capacity: out_cap as u32,
                    clearance_mm: clearance_f32,
                    _pad: [0.0; 3],
                };
                self.queue
                    .write_buffer(&params_buf, 0, bytemuck::bytes_of(&params));

                if out_cap <= 65_536 {
                    let words: Vec<[u32; 4]> = self.readback(&out_buf, 1 + out_cap, |encoder| {
                        dispatch(encoder, &self.broadphase, &bind_group, q_count);
                    })?;
                    let count = words[0][0] as usize;
                    let overflow = words[0][1];
                    if overflow == 0 {
                        results.extend_from_slice(&words[1..1 + count.min(out_cap)]);
                        continue;
                    }
                } else {
                    let header: Vec<[u32; 4]> = self.readback(&out_buf, 1, |encoder| {
                        dispatch(encoder, &self.broadphase, &bind_group, q_count);
                    })?;
                    let count = header[0][0] as usize;
                    let overflow = header[0][1];
                    if overflow == 0 {
                        if count > 0 {
                            let pairs: Vec<[u32; 4]> =
                                self.readback_range(&out_buf, 16, count.min(out_cap))?;
                            results.extend(pairs);
                        }
                        continue;
                    }
                }

                // Atomic overflow: grow output buffer up to max_output_cap, then subdivide
                // query range, and finally subdivide target page if a single query overflows.
                if out_cap < max_output_cap {
                    out_cap = out_cap.saturating_mul(4).min(max_output_cap);
                    out_buf = self.buffer(
                        "Broadphase candidate page",
                        16 + byte_size::<[u32; 4]>(out_cap),
                        wgpu::BufferUsages::STORAGE
                            | wgpu::BufferUsages::COPY_DST
                            | wgpu::BufferUsages::COPY_SRC,
                    );
                    bind_group = self.bind(
                        &self.broadphase,
                        &[
                            (0, &params_buf),
                            (1, query_buf),
                            (2, &nodes_buf),
                            (3, &ids_buf),
                            (4, &out_buf),
                        ],
                    );
                    query_stack.push((q_start, q_count));
                } else if q_count > 1 {
                    let half = q_count / 2;
                    query_stack.push((q_start + half, q_count - half));
                    query_stack.push((q_start, half));
                } else if slice.len() > 1 {
                    let mid = slice.len() / 2;
                    let (left, right) = slice.split_at(mid);
                    target_stack.push((slice_base + mid, right, q_start, 1));
                    target_stack.push((slice_base, left, q_start, 1));
                }
            }
        }

        Ok(())
    }

    /// The GPU kernel reports thickness in micrometers and draft in hundredths
    /// of a degree. Violation thresholds are applied to those reported values.
    /// Dispatches across `<= 128 MiB` geometry, ray, sample, and face pages.
    pub fn analyze_dfm_raybeams(
        &self,
        triangles: &[TriRef],
        config: &DfmConfig,
    ) -> Result<DfmReport, GpuComputeError> {
        self.analyze_dfm_impl(triangles, config, false)
    }

    /// Uses bidirectional draft and the rolling-sphere thickness criterion.
    /// Pull visibility is traced on the GPU; sphere contact uses the shared
    /// host refinement to avoid quantizing distances for curved contacts.
    pub fn analyze_rolling_sphere_dfm(
        &self,
        triangles: &[TriRef],
        config: &DfmConfig,
    ) -> Result<DfmReport, GpuComputeError> {
        self.analyze_dfm_impl(triangles, config, true)
    }

    fn analyze_dfm_impl(
        &self,
        triangles: &[TriRef],
        config: &DfmConfig,
        split_line: bool,
    ) -> Result<DfmReport, GpuComputeError> {
        if triangles.is_empty() {
            return Ok(DfmReport::default());
        }

        let origin = dfm_origin(triangles)?;
        let geom_workers = parallel_worker_count(triangles.len());
        let geometry: Vec<([f64; 3], f64)> = if geom_workers <= 1 {
            triangles.iter().map(triangle_geometry).collect()
        } else {
            let chunk_size = triangles.len().div_ceil(geom_workers);
            let mut out = vec![([0.0; 3], 0.0); triangles.len()];
            std::thread::scope(|scope| {
                for (tri_chunk, dst_chunk) in triangles
                    .chunks(chunk_size)
                    .zip(out.chunks_mut(chunk_size))
                {
                    scope.spawn(move || {
                        for (tri, dst) in tri_chunk.iter().zip(dst_chunk.iter_mut()) {
                            *dst = triangle_geometry(tri);
                        }
                    });
                }
            });
            out
        };

        let mut slots: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (index, tri) in triangles.iter().enumerate() {
            slots.entry(tri.face_slot_id).or_default().push(index);
        }

        let geom_page_cap = self
            .page_capacity::<GpuTriangle>()
            .min((self.page_capacity::<GpuNode>() + 1) / 2)
            .max(1);
        let ray_page_cap = self
            .dispatch_capacity()
            .min(self.page_capacity::<GpuRay>())
            .min(self.page_capacity::<[u32; 4]>())
            .max(1);
        let sample_page_cap = self
            .dispatch_capacity()
            .min(MAX_DFM_SAMPLES_PER_PAGE)
            .min(self.page_capacity::<GpuSample>())
            .max(1);
        let face_page_cap = self.page_capacity::<[u32; 8]>().max(1);

        // Build geometry pages (and upload once when there is a single geometry page).
        let mut geom_pages_cpu: Vec<(Vec<GpuNode>, Vec<GpuTriangle>)> = Vec::new();
        for (page_idx, tri_chunk) in triangles.chunks(geom_page_cap).enumerate() {
            let tri_base = page_idx * geom_page_cap;
            let gpu_nodes = LbvhTree::build(tri_chunk)
                .gpu_nodes(origin)
                .ok_or(GpuComputeError::DfmGeometryRange)?;
            let nodes: Vec<GpuNode> = gpu_nodes
                .into_iter()
                .map(|node| GpuNode {
                    lo: node.lo,
                    hi: node.hi,
                    links: node.links,
                })
                .collect();
            let gpu_tris: Vec<GpuTriangle> = tri_chunk
                .iter()
                .enumerate()
                .map(|(local_idx, tri)| GpuTriangle {
                    a: split_position(sub(tri.a, origin)),
                    b: split_position(sub(tri.b, origin)),
                    c: split_position(sub(tri.c, origin)),
                    ids: [
                        tri.instance_id,
                        tri.face_slot_id,
                        (tri_base + local_idx) as u32,
                        0,
                    ],
                })
                .collect();
            geom_pages_cpu.push((nodes, gpu_tris));
        }

        let storage = wgpu::BufferUsages::STORAGE;
        let cached_single_geom = if geom_pages_cpu.len() == 1 {
            let (nodes, gpu_tris) = &geom_pages_cpu[0];
            Some((
                self.upload("DFM nodes", nodes, storage),
                self.upload("DFM triangles", gpu_tris, storage),
                nodes.len() as u32,
                gpu_tris.len() as u32,
            ))
        } else {
            None
        };

        let axes: Vec<_> = config
            .tool_axes
            .iter()
            .copied()
            .map(normalize)
            .filter(|axis| *axis != [0.0; 3])
            .collect();
        let pull_normalized = normalize(config.pull_dir);
        let draft_enabled = pull_normalized != [0.0; 3];
        let mut pull = vector4(pull_normalized);
        pull[3] = if split_line { 1.0 } else { 0.0 };
        let pull_rays = [
            (pull_normalized, 2),
            (pull_normalized.map(|value| -value), 3),
        ];
        let pull_rays = if draft_enabled { &pull_rays[..] } else { &[] };
        if 1 + axes.len() + pull_rays.len() > ray_page_cap {
            return Err(GpuComputeError::WorkloadLimit);
        }

        let slot_entries: Vec<(u32, Vec<usize>)> = slots.into_iter().collect();
        let mut all_faces = Vec::with_capacity(slot_entries.len());

        for face_chunk in slot_entries.chunks(face_page_cap) {
            let mut face_ids = Vec::with_capacity(face_chunk.len());
            let mut pages: Vec<(Vec<GpuRay>, Vec<GpuSample>)> = Vec::new();
            let mut cur_rays: Vec<GpuRay> = Vec::new();
            let mut cur_samples: Vec<GpuSample> = Vec::new();

            let flush_page =
                |pages: &mut Vec<(Vec<GpuRay>, Vec<GpuSample>)>,
                 rays: &mut Vec<GpuRay>,
                 samples: &mut Vec<GpuSample>| {
                    if !samples.is_empty() || !rays.is_empty() {
                        pages.push((std::mem::take(rays), std::mem::take(samples)));
                    }
                };

            for (local_face_idx, (face_id, indices)) in face_chunk.iter().enumerate() {
                face_ids.push(*face_id);
                if draft_enabled {
                    for &index in indices {
                        let (normal, area) = geometry[index];
                        if area == 0.0 {
                            continue;
                        }
                        if cur_samples.len() == sample_page_cap {
                            flush_page(&mut pages, &mut cur_rays, &mut cur_samples);
                        }
                        cur_samples.push(GpuSample {
                            normal: vector4(normal),
                            info: [0, 0, local_face_idx as u32, 0],
                        });
                    }
                }
                let sampling =
                    select_face_samples(triangles, &geometry, indices, config.samples_per_face);
                for (index, (u, v)) in sampling {
                    let tri = &triangles[index];
                    let normal = geometry[index].0;
                    let needed_rays = 1
                        + pull_rays.len()
                        + axes.iter().filter(|axis| dot(**axis, normal) > 0.0).count();
                    if cur_samples.len() == sample_page_cap
                        || cur_rays.len() + needed_rays > ray_page_cap
                    {
                        flush_page(&mut pages, &mut cur_rays, &mut cur_samples);
                    }
                    let ab = sub(tri.b, tri.a);
                    let ac = sub(tri.c, tri.a);
                    let a = sub(tri.a, origin);
                    let local_pos = std::array::from_fn(|axis| {
                        a[axis] + (ab[axis] * u + ac[axis] * v)
                    });
                    let position = split_position(local_pos);
                    let pull_origin = split_position(pull_ray_origin(local_pos, normal));
                    let first = cur_rays.len();
                    let directions = [(normal.map(|value| -value), 0)]
                        .into_iter()
                        .chain(
                            axes.iter()
                                .copied()
                                .filter(|axis| dot(*axis, normal) > 0.0)
                                .map(|axis| (axis, 1)),
                        )
                        .chain(pull_rays.iter().copied());
                    for (direction, mode) in directions {
                        cur_rays.push(GpuRay {
                            origin: if mode == 2 || mode == 3 {
                                pull_origin
                            } else {
                                position
                            },
                            direction: vector4(direction),
                            normal: vector4(normal),
                            ids: [index as u32, tri.instance_id, mode, 0],
                        });
                    }
                    cur_samples.push(GpuSample {
                        normal: vector4(normal),
                        info: [
                            first as u32,
                            (cur_rays.len() - first) as u32,
                            local_face_idx as u32,
                            u32::from(!config.tool_axes.is_empty()),
                        ],
                    });
                }
            }
            flush_page(&mut pages, &mut cur_rays, &mut cur_samples);

            if pages.is_empty() {
                let empty_stats = vec![[u32::MAX, u32::MAX, 0, 0, 0, 0, 0, 0]; face_ids.len()];
                all_faces.extend(build_dfm_face_metrics(
                    &face_ids,
                    &empty_stats,
                    config,
                    split_line,
                ));
                continue;
            }

            let stats_buf = self.upload(
                "DFM face stats",
                &vec![[u32::MAX, u32::MAX, 0, 0, 0, 0, 0, 0]; face_ids.len()],
                storage | wgpu::BufferUsages::COPY_SRC,
            );

            for (page_rays, page_samples) in &pages {
                let ray_count = page_rays.len();
                let sample_count = page_samples.len();
                let rays_buf = if ray_count > 0 {
                    self.upload("DFM rays", page_rays, storage)
                } else {
                    self.upload("DFM rays dummy", &[GpuRay::zeroed()], storage)
                };
                let hits_buf =
                    self.buffer("DFM hits", byte_size::<[u32; 4]>(ray_count.max(1)), storage);
                let samples_buf = if sample_count > 0 {
                    self.upload("DFM samples", page_samples, storage)
                } else {
                    self.upload("DFM samples dummy", &[GpuSample::zeroed()], storage)
                };

                if ray_count > 0 {
                    if let Some((nodes_buf, tris_buf, node_count, tri_count)) = &cached_single_geom
                    {
                        let params = self.upload(
                            "DFM parameters",
                            &[DfmParams {
                                counts: [
                                    ray_count as u32,
                                    sample_count as u32,
                                    *node_count,
                                    *tri_count,
                                ],
                                pull,
                                distance: [MAX_DFM_DISTANCE_MM, 0.0, 0.0, 0.0],
                            }],
                            wgpu::BufferUsages::UNIFORM,
                        );
                        let trace_bind = self.bind(
                            &self.dfm_trace,
                            &[
                                (0, &params),
                                (1, &rays_buf),
                                (2, nodes_buf),
                                (3, tris_buf),
                                (4, &hits_buf),
                            ],
                        );
                        let agg_bind = self.bind(
                            &self.dfm_aggregate,
                            &[
                                (0, &params),
                                (1, &rays_buf),
                                (4, &hits_buf),
                                (5, &samples_buf),
                                (6, &stats_buf),
                            ],
                        );
                        let mut encoder = self
                            .device
                            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                        dispatch(&mut encoder, &self.dfm_trace, &trace_bind, ray_count);
                        if sample_count > 0 {
                            dispatch(&mut encoder, &self.dfm_aggregate, &agg_bind, sample_count);
                        }
                        let submission = self.queue.submit([encoder.finish()]);
                        let _ = self.device.poll(wgpu::Maintain::wait_for(submission));
                    } else {
                        for (nodes_cpu, tris_cpu) in &geom_pages_cpu {
                            let nodes_buf = self.upload("DFM nodes page", nodes_cpu, storage);
                            let tris_buf = self.upload("DFM triangles page", tris_cpu, storage);
                            let params = self.upload(
                                "DFM parameters",
                                &[DfmParams {
                                    counts: [
                                        ray_count as u32,
                                        sample_count as u32,
                                        nodes_cpu.len() as u32,
                                        tris_cpu.len() as u32,
                                    ],
                                    pull,
                                    distance: [MAX_DFM_DISTANCE_MM, 0.0, 0.0, 0.0],
                                }],
                                wgpu::BufferUsages::UNIFORM,
                            );
                            let trace_bind = self.bind(
                                &self.dfm_trace,
                                &[
                                    (0, &params),
                                    (1, &rays_buf),
                                    (2, &nodes_buf),
                                    (3, &tris_buf),
                                    (4, &hits_buf),
                                ],
                            );
                            let mut encoder = self
                                .device
                                .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                            dispatch(&mut encoder, &self.dfm_trace, &trace_bind, ray_count);
                            let submission = self.queue.submit([encoder.finish()]);
                            let _ = self.device.poll(wgpu::Maintain::wait_for(submission));
                        }
                        if sample_count > 0 {
                            let params = self.upload(
                                "DFM aggregate parameters",
                                &[DfmParams {
                                    counts: [ray_count as u32, sample_count as u32, 0, 0],
                                    pull,
                                    distance: [MAX_DFM_DISTANCE_MM, 0.0, 0.0, 0.0],
                                }],
                                wgpu::BufferUsages::UNIFORM,
                            );
                            let agg_bind = self.bind(
                                &self.dfm_aggregate,
                                &[
                                    (0, &params),
                                    (1, &rays_buf),
                                    (4, &hits_buf),
                                    (5, &samples_buf),
                                    (6, &stats_buf),
                                ],
                            );
                            let mut encoder = self
                                .device
                                .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                            dispatch(&mut encoder, &self.dfm_aggregate, &agg_bind, sample_count);
                            let submission = self.queue.submit([encoder.finish()]);
                            let _ = self.device.poll(wgpu::Maintain::wait_for(submission));
                        }
                    }
                } else if sample_count > 0 {
                    let params = self.upload(
                        "DFM aggregate parameters",
                        &[DfmParams {
                            counts: [0, sample_count as u32, 0, 0],
                            pull,
                            distance: [MAX_DFM_DISTANCE_MM, 0.0, 0.0, 0.0],
                        }],
                        wgpu::BufferUsages::UNIFORM,
                    );
                    let agg_bind = self.bind(
                        &self.dfm_aggregate,
                        &[
                            (0, &params),
                            (1, &rays_buf),
                            (4, &hits_buf),
                            (5, &samples_buf),
                            (6, &stats_buf),
                        ],
                    );
                    let mut encoder = self
                        .device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                    dispatch(&mut encoder, &self.dfm_aggregate, &agg_bind, sample_count);
                    let submission = self.queue.submit([encoder.finish()]);
                    let _ = self.device.poll(wgpu::Maintain::wait_for(submission));
                }
            }

            let stats: Vec<[u32; 8]> = self.readback_range(&stats_buf, 0, face_ids.len())?;
            all_faces.extend(build_dfm_face_metrics(
                &face_ids, &stats, config, split_line,
            ));
        }

        let sphere = rolling_sphere_min_thickness_per_face(triangles, config.samples_per_face);
        for face in &mut all_faces {
            face.rolling_sphere_min_thickness_mm = sphere.get(&face.face_slot_id).copied();
            if split_line {
                // Insert before the other flags, preserving CPU report order.
                if face
                    .rolling_sphere_min_thickness_mm
                    .is_some_and(|thickness| thickness < config.min_wall_thickness_mm)
                {
                    face.violations.insert(0, DfmViolationKind::ThinWall);
                }
            }
        }
        Ok(DfmReport::from_faces(all_faces))
    }

    /// Runs the 3D matrix-free H8 voxel FEA static solver on WebGPU using
    /// mixed-precision `f32` GPU PCG + `f64` host defect correction and residual verification.
    pub fn solve_voxel_fea(
        &self,
        grid: &crate::VoxelGrid,
        config: &VoxelFeaConfig,
    ) -> Result<VoxelFeaReport, GpuComputeError> {
        let prepared = match prepare_voxel_fea(grid, config) {
            Ok(p) => p,
            Err(report) => return Ok(*report),
        };
        if prepared.active_dof_count < GPU_VOXEL_FEA_MIN_DOFS {
            return Ok(solve_prepared_voxel_fea_cpu(&prepared, config, None, 0));
        }
        self.solve_voxel_fea_prepared(&prepared, config)
    }

    pub(crate) fn solve_voxel_fea_prepared(
        &self,
        prepared: &PreparedVoxelFea,
        config: &VoxelFeaConfig,
    ) -> Result<VoxelFeaReport, GpuComputeError> {
        let n_nodes = prepared.active_node_count;
        let n_voxels = prepared.active_voxel_count;
        let n_dof = prepared.active_dof_count;
        let node_wgs = (n_nodes as u32).div_ceil(WORKGROUP_SIZE);
        let dof_wgs = (n_dof as u32).div_ceil(WORKGROUP_SIZE);
        let max_wgs = self.device.limits().max_compute_workgroups_per_dimension;
        if node_wgs > max_wgs || dof_wgs > max_wgs {
            return Err(GpuComputeError::WorkloadLimit);
        }

        let max_storage = self.page_bytes_limit();
        let partials_len = (node_wgs.max(dof_wgs) as usize).max(1);
        let state_bytes = size_of::<PcgStateHeader>() + partials_len * size_of::<[f32; 4]>();
        if 6 * n_dof * size_of::<f32>() > max_storage
            || 8 * n_nodes * size_of::<u32>() > max_storage
            || 8 * n_voxels * size_of::<u32>() > max_storage
            || state_bytes > max_storage
        {
            return Err(GpuComputeError::WorkloadLimit);
        }

        let mut ke_scale = 0.0_f64;
        for i in 0..24 {
            ke_scale = ke_scale.max(prepared.ke[i][i].abs());
        }
        if !ke_scale.is_finite() || ke_scale <= 1.0e-30 {
            ke_scale = 1.0;
        }
        let inv_ke_scale = 1.0 / ke_scale;

        let mut ke_f32 = vec![0.0_f32; 576];
        for r in 0..24 {
            for c in 0..24 {
                ke_f32[r * 24 + c] = (prepared.ke[r][c] * inv_ke_scale) as f32;
            }
        }

        let mut node_elems_u32 = Vec::with_capacity(n_nodes * 8);
        for corners in &prepared.node_elems {
            for &elem_idx in corners {
                node_elems_u32.push(if elem_idx == usize::MAX {
                    u32::MAX
                } else {
                    elem_idx as u32
                });
            }
        }

        let mut elem_nodes_u32 = Vec::with_capacity(n_voxels * 8);
        for corners in &prepared.elem_nodes {
            for &nid in corners {
                elem_nodes_u32.push(nid as u32);
            }
        }

        let mut node_fixed_u32 = Vec::with_capacity(n_nodes);
        for nid in 0..n_nodes {
            let mask = u32::from(prepared.fixed[3 * nid])
                | (u32::from(prepared.fixed[3 * nid + 1]) << 1)
                | (u32::from(prepared.fixed[3 * nid + 2]) << 2);
            node_fixed_u32.push(mask);
        }

        let inv_diag_f32: Vec<f32> = prepared
            .inv_diag
            .iter()
            .map(|&v| (v * ke_scale) as f32)
            .collect();

        let storage = wgpu::BufferUsages::STORAGE;
        let ke_buf = self.upload("FEA Ke", &ke_f32, storage);
        let node_elems_buf = self.upload("FEA node_elems", &node_elems_u32, storage);
        let elem_nodes_buf = self.upload("FEA elem_nodes", &elem_nodes_u32, storage);
        let node_fixed_buf = self.upload("FEA node_fixed", &node_fixed_u32, storage);
        let vectors_buf = self.buffer(
            "FEA vectors",
            byte_size::<f32>(6 * n_dof),
            storage | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        );
        let state_buf = self.buffer(
            "FEA PCG state",
            state_bytes as u64,
            storage | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        );
        let params_buf = self.buffer(
            "FEA params",
            size_of::<FeaParams>() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("voxel-fea-bind"),
            layout: &self.fea_bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: ke_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: node_elems_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: elem_nodes_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: node_fixed_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: vectors_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: state_buf.as_entire_binding(),
                },
            ],
        });

        self.queue.write_buffer(
            &vectors_buf,
            byte_size::<f32>(5 * n_dof),
            bytemuck::cast_slice(&inv_diag_f32),
        );

        let mut u_f64 = vec![0.0_f64; n_dof];
        let mut r_f64 = prepared.rhs.clone();
        let mut ap_f64 = vec![0.0_f64; n_dof];
        let mut total_iters = 0usize;
        let mut rel_res = l2_norm(&r_f64) / prepared.rhs_norm;

        let mut vec_init = vec![0.0_f32; 4 * n_dof];
        for _cycle in 0..FEA_OUTER_CYCLES {
            if rel_res <= config.tolerance || total_iters >= config.max_iters {
                break;
            }
            let r_norm = l2_norm(&r_f64);
            if !r_norm.is_finite() || r_norm == 0.0 {
                break;
            }
            let inv_r_norm = 1.0 / r_norm;

            // Pack [u=0, r=r_scaled, z=inv_diag*r, p=z] in vec_init.
            let mut rz0 = 0.0_f64;
            let mut rr0 = 0.0_f64;
            for i in 0..n_dof {
                let ri = (r_f64[i] * inv_r_norm) as f32;
                let zi = ri * inv_diag_f32[i];
                vec_init[i] = 0.0;
                vec_init[n_dof + i] = ri;
                vec_init[2 * n_dof + i] = zi;
                vec_init[3 * n_dof + i] = zi;
                rr0 += f64::from(ri) * f64::from(ri);
                rz0 += f64::from(ri) * f64::from(zi);
            }

            let target_rel = (config.tolerance / rel_res * 0.1).clamp(3.0e-5, 1.0e-3);
            let target_r_norm_sq = (target_rel * target_rel * rr0) as f32;
            let params = FeaParams {
                active_node_count: n_nodes as u32,
                active_voxel_count: n_voxels as u32,
                node_wgs,
                dof_wgs,
                target_r_norm_sq,
                _pad: [0.0; 3],
            };
            let init_state = PcgStateHeader {
                rz: rz0 as f32,
                rz_new: 0.0,
                pap: 0.0,
                r_norm_sq: rr0 as f32,
                alpha: 0.0,
                beta: 0.0,
                converged: 0,
                iter_count: 0,
            };
            self.queue
                .write_buffer(&params_buf, 0, bytemuck::bytes_of(&params));
            self.queue
                .write_buffer(&vectors_buf, 0, bytemuck::cast_slice(&vec_init));
            self.queue
                .write_buffer(&state_buf, 0, bytemuck::bytes_of(&init_state));

            let mut cycle_iters = 0usize;
            let mut prev_rr = rr0 as f32;
            let max_cycle_iters = config.max_iters - total_iters;
            while cycle_iters < max_cycle_iters {
                let batch = FEA_BATCH_ITERS.min(max_cycle_iters - cycle_iters);
                let mut encoder = self
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                {
                    let mut pass =
                        encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                    for _ in 0..batch {
                        pass.set_pipeline(&self.fea_spmv_and_pap);
                        pass.set_bind_group(0, &bind_group, &[]);
                        pass.dispatch_workgroups(node_wgs, 1, 1);

                        pass.set_pipeline(&self.fea_reduce_pap);
                        pass.set_bind_group(0, &bind_group, &[]);
                        pass.dispatch_workgroups(1, 1, 1);

                        pass.set_pipeline(&self.fea_update_urz);
                        pass.set_bind_group(0, &bind_group, &[]);
                        pass.dispatch_workgroups(dof_wgs, 1, 1);

                        pass.set_pipeline(&self.fea_reduce_rz);
                        pass.set_bind_group(0, &bind_group, &[]);
                        pass.dispatch_workgroups(1, 1, 1);

                        pass.set_pipeline(&self.fea_update_p);
                        pass.set_bind_group(0, &bind_group, &[]);
                        pass.dispatch_workgroups(dof_wgs, 1, 1);
                    }
                }
                let staging = self.buffer(
                    "FEA state readback",
                    size_of::<PcgStateHeader>() as u64,
                    wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                );
                encoder.copy_buffer_to_buffer(
                    &state_buf,
                    0,
                    &staging,
                    0,
                    size_of::<PcgStateHeader>() as u64,
                );
                let submission = self.queue.submit([encoder.finish()]);
                let (send, recv) = mpsc::channel();
                let slice = staging.slice(..);
                slice.map_async(wgpu::MapMode::Read, move |res| {
                    let _ = send.send(res);
                });
                let _ = self.device.poll(wgpu::Maintain::wait_for(submission));
                recv.recv().map_err(|_| GpuComputeError::ReadbackDropped)??;
                let state: PcgStateHeader = {
                    let data = slice.get_mapped_range();
                    *bytemuck::from_bytes(&data)
                };
                staging.unmap();

                cycle_iters = state.iter_count as usize;
                if state.converged != 0 {
                    break;
                }
                if !state.r_norm_sq.is_finite()
                    || (cycle_iters >= 2 * FEA_BATCH_ITERS && state.r_norm_sq >= prev_rr * 0.999)
                {
                    break;
                }
                prev_rr = state.r_norm_sq;
            }
            total_iters += cycle_iters;

            let du_f32: Vec<f32> = self.readback_range(&vectors_buf, 0, n_dof)?;
            let scale = r_norm * inv_ke_scale;
            let mut u_trial = u_f64.clone();
            for i in 0..n_dof {
                u_trial[i] += scale * f64::from(du_f32[i]);
            }
            apply_matrix_free_stiffness(
                &prepared.elem_nodes,
                &prepared.node_elems,
                &prepared.ke,
                &prepared.fixed,
                &u_trial,
                &mut ap_f64,
            );
            let mut r_trial = vec![0.0_f64; n_dof];
            for i in 0..n_dof {
                r_trial[i] = prepared.rhs[i] - ap_f64[i];
            }
            let trial_rel_res = l2_norm(&r_trial) / prepared.rhs_norm;
            if !trial_rel_res.is_finite() || trial_rel_res >= rel_res {
                break;
            }
            u_f64 = u_trial;
            r_f64 = r_trial;
            rel_res = trial_rel_res;
        }

        if rel_res <= config.tolerance {
            Ok(finalize_voxel_fea_report(
                prepared,
                config,
                &u_f64,
                total_iters,
                rel_res,
            ))
        } else {
            Ok(solve_prepared_voxel_fea_cpu(
                prepared,
                config,
                Some(u_f64),
                total_iters,
            ))
        }
    }

    fn dispatch_capacity(&self) -> usize {
        (self.device.limits().max_compute_workgroups_per_dimension * WORKGROUP_SIZE) as usize
    }

    fn page_bytes_limit(&self) -> usize {
        (self.device.limits().max_storage_buffer_binding_size as usize).min(MAX_PAGE_BYTES)
    }

    fn page_capacity<T>(&self) -> usize {
        (self.page_bytes_limit() / size_of::<T>()).max(1)
    }

    fn upload<T: Pod>(&self, label: &str, data: &[T], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(data),
                usage,
            })
    }

    fn buffer(&self, label: &str, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        })
    }

    fn bind(
        &self,
        pipeline: &wgpu::ComputePipeline,
        buffers: &[(u32, &wgpu::Buffer)],
    ) -> wgpu::BindGroup {
        let entries: Vec<_> = buffers
            .iter()
            .map(|&(binding, buffer)| wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            })
            .collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        })
    }

    fn readback<T: Pod>(
        &self,
        output: &wgpu::Buffer,
        len: usize,
        encode: impl FnOnce(&mut wgpu::CommandEncoder),
    ) -> Result<Vec<T>, GpuComputeError> {
        let size = byte_size::<T>(len);
        let staging = self.buffer(
            "Compute readback",
            size,
            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        );
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encode(&mut encoder);
        encoder.copy_buffer_to_buffer(output, 0, &staging, 0, size);
        let submission = self.queue.submit([encoder.finish()]);

        let (send, receive) = mpsc::channel();
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
        let _ = self.device.poll(wgpu::Maintain::wait_for(submission));
        receive
            .recv()
            .map_err(|_| GpuComputeError::ReadbackDropped)??;
        let data = slice.get_mapped_range();
        let result = bytemuck::cast_slice(&data).to_vec();
        drop(data);
        staging.unmap();
        Ok(result)
    }

    fn readback_range<T: Pod>(
        &self,
        output: &wgpu::Buffer,
        offset_bytes: u64,
        len: usize,
    ) -> Result<Vec<T>, GpuComputeError> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let size = byte_size::<T>(len);
        let staging = self.buffer(
            "Compute range readback",
            size,
            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        );
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_buffer_to_buffer(output, offset_bytes, &staging, 0, size);
        let submission = self.queue.submit([encoder.finish()]);

        let (send, receive) = mpsc::channel();
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
        let _ = self.device.poll(wgpu::Maintain::wait_for(submission));
        receive
            .recv()
            .map_err(|_| GpuComputeError::ReadbackDropped)??;
        let data = slice.get_mapped_range();
        let result = bytemuck::cast_slice(&data).to_vec();
        drop(data);
        staging.unmap();
        Ok(result)
    }
}

fn shader(device: &wgpu::Device, label: &str, source: &str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

fn pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    entry: &str,
) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: shader,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

fn pipeline_with_layout(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    entry: &str,
) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: Some(layout),
        module: shader,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

fn storage_layout_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn dispatch(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::ComputePipeline,
    bindings: &wgpu::BindGroup,
    count: usize,
) {
    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bindings, &[]);
    pass.dispatch_workgroups((count as u32).div_ceil(WORKGROUP_SIZE), 1, 1);
}

fn byte_size<T>(count: usize) -> u64 {
    count as u64 * size_of::<T>() as u64
}

fn gpu_tlas_bounds(
    bounds: Aabb3,
    origin: [f64; 3],
) -> Result<([f32; 4], [f32; 4]), GpuComputeError> {
    let (mut lo, mut hi) =
        cad_math::aabb::rebased_aabb_f32_conservative(bounds.min, bounds.max, origin)
            .ok_or(GpuComputeError::DfmGeometryRange)?;
    // WGSL implementations may flush subnormal values to zero. Widen around
    // zero so the shader remains conservative even across that boundary.
    for axis in 0..3 {
        if lo[axis].abs() < f32::MIN_POSITIVE {
            lo[axis] = -f32::MIN_POSITIVE;
        }
        if hi[axis].abs() < f32::MIN_POSITIVE {
            hi[axis] = f32::MIN_POSITIVE;
        }
    }
    Ok(([lo[0], lo[1], lo[2], 0.0], [hi[0], hi[1], hi[2], 0.0]))
}

fn to_finite_vec4(point: [f64; 3]) -> Option<[f32; 4]> {
    let v = [point[0] as f32, point[1] as f32, point[2] as f32, 0.0];
    v.into_iter().all(f32::is_finite).then_some(v)
}

// WGSL has no portable f64 arithmetic. Find the first f32 key at each CPU
// quantization boundary, then let the GPU quantize and interleave using only
// integers. The sorted keys cover subnormals, both zero signs and infinities.
fn morton_thresholds(min: [f32; 3], max: [f32; 3]) -> Vec<[u32; 4]> {
    let mut thresholds = vec![[u32::MAX; 4]; MORTON_BINS - 1];
    for axis in 0..3 {
        if !min[axis].is_finite() || !max[axis].is_finite() || min[axis] >= max[axis] {
            continue;
        }
        let bounds_min = [f64::from(min[axis]), 0.0, 0.0];
        let bounds_max = [f64::from(max[axis]), 0.0, 0.0];
        let mut low = ordered_key(min[axis]);
        let last = ordered_key(max[axis]);
        for (bin, threshold) in thresholds.iter_mut().enumerate() {
            // Spreading the bits of a single axis preserves order.
            let target = morton_3d((bin + 1) as f64, 0.0, 0.0, [0.0; 3], [1024.0, 0.0, 0.0]);
            let mut high = last;
            while low < high {
                let mid = low + (high - low) / 2;
                let point = f64::from(from_ordered_key(mid));
                if morton_3d(point, 0.0, 0.0, bounds_min, bounds_max) < target {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            threshold[axis] = low;
        }
    }
    thresholds
}

fn ordered_key(value: f32) -> u32 {
    let bits = value.to_bits();
    if bits & 0x8000_0000 != 0 {
        !bits
    } else {
        bits ^ 0x8000_0000
    }
}

fn from_ordered_key(key: u32) -> f32 {
    let bits = if key & 0x8000_0000 != 0 {
        key ^ 0x8000_0000
    } else {
        !key
    };
    f32::from_bits(bits)
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BroadphaseParams {
    query_start: u32,
    query_count: u32,
    node_count: u32,
    output_capacity: u32,
    clearance_mm: f32,
    _pad: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuBroadphaseQuery {
    lo: [f32; 4],
    hi: [f32; 4],
    ids: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FeaParams {
    active_node_count: u32,
    active_voxel_count: u32,
    node_wgs: u32,
    dof_wgs: u32,
    target_r_norm_sq: f32,
    _pad: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PcgStateHeader {
    rz: f32,
    rz_new: f32,
    pap: f32,
    r_norm_sq: f32,
    alpha: f32,
    beta: f32,
    converged: u32,
    iter_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DfmParams {
    counts: [u32; 4],
    pull: [f32; 4],
    distance: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuNode {
    lo: [f32; 4],
    hi: [f32; 4],
    links: [u32; 4],
}

impl From<GpuLbvhNode> for GpuNode {
    fn from(node: GpuLbvhNode) -> Self {
        Self {
            lo: node.lo,
            hi: node.hi,
            links: node.links,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuTriangle {
    a: [[f32; 4]; 2],
    b: [[f32; 4]; 2],
    c: [[f32; 4]; 2],
    ids: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuRay {
    origin: [[f32; 4]; 2],
    direction: [f32; 4],
    normal: [f32; 4],
    ids: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuSample {
    normal: [f32; 4],
    info: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DevParams {
    query_count: u32,
    node_count: u32,
    tri_count: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuDevTriangle {
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuDevResult {
    signed_dist: f32,
    nearest_tri_idx: u32,
    flags: u32,
    _pad: u32,
}

fn build_dfm_face_metrics(
    face_ids: &[u32],
    stats: &[[u32; 8]],
    config: &DfmConfig,
    split_line: bool,
) -> Vec<FaceDfmMetrics> {
    face_ids
        .iter()
        .zip(stats)
        .map(|(&face_slot_id, stat)| {
            let min_thickness_mm = (stat[0] != u32::MAX).then(|| f64::from(stat[0]) / 1000.0);
            let draft_angle_deg =
                (stat[1] != u32::MAX).then(|| (f64::from(stat[1]) - 18000.0) / 100.0);
            let accessible = stat[2] == 0 && stat[4] != 0;
            let mut violations = Vec::new();
            if !split_line
                && min_thickness_mm
                    .is_some_and(|thickness| thickness < config.min_wall_thickness_mm)
            {
                violations.push(DfmViolationKind::ThinWall);
            }
            if draft_angle_deg.is_some_and(|angle| angle < config.min_draft_angle_deg) {
                violations.push(DfmViolationKind::DraftAngle);
            }
            if !accessible {
                violations.push(DfmViolationKind::ToolAccessibility);
            }
            let undercut_count = stat[3] as usize;
            FaceDfmMetrics {
                face_slot_id,
                min_thickness_mm,
                rolling_sphere_min_thickness_mm: None,
                undercut_count,
                draft_angle_deg,
                accessible,
                violations,
            }
        })
        .collect()
}

fn dfm_origin(triangles: &[TriRef]) -> Result<[f64; 3], GpuComputeError> {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for point in triangles.iter().flat_map(|tri| [tri.a, tri.b, tri.c]) {
        for (axis, value) in point.into_iter().enumerate() {
            if !value.is_finite() {
                return Err(GpuComputeError::DfmGeometryRange);
            }
            lo[axis] = lo[axis].min(value);
            hi[axis] = hi[axis].max(value);
        }
    }
    if magnitude(sub(hi, lo)) > f64::from(MAX_DFM_DISTANCE_MM) {
        return Err(GpuComputeError::DfmGeometryRange);
    }
    Ok(std::array::from_fn(|axis| lo[axis].midpoint(hi[axis])))
}

fn triangle_geometry(tri: &TriRef) -> ([f64; 3], f64) {
    let normal = cross(sub(tri.b, tri.a), sub(tri.c, tri.a));
    let length = magnitude(normal);
    if length > 0.0 && length.is_finite() {
        (normal.map(|value| value / length), length * 0.5)
    } else {
        ([0.0; 3], 0.0)
    }
}

fn magnitude([x, y, z]: [f64; 3]) -> f64 {
    x.hypot(y).hypot(z)
}

fn normalize(vector: [f64; 3]) -> [f64; 3] {
    let length = magnitude(vector);
    if length > 0.0 && length.is_finite() {
        vector.map(|value| value / length)
    } else {
        [0.0; 3]
    }
}

// Keep both words of each rebased coordinate until the shader forms ray/edge
// differences. A wide ROI can still collapse nearby vertices in a single f32.
fn split_position(point: [f64; 3]) -> [[f32; 4]; 2] {
    let hi = vector4(point);
    let lo = vector4(std::array::from_fn(|axis| {
        point[axis] - f64::from(hi[axis])
    }));
    [hi, lo]
}

fn vector4([x, y, z]: [f64; 3]) -> [f32; 4] {
    [x as f32, y as f32, z as f32, 0.0]
}

pub(crate) fn warn_gpu_fallback(
    operation: &str,
    error_type: &str,
    message: impl std::fmt::Display,
) {
    tracing::warn!(
        component = "cad-gpu-compute",
        operation,
        code = cad_observe::codes::R010_GPU_FALLBACK,
        error_type,
        "{message}"
    );
}

pub(crate) fn gpu_error_type(error: &GpuComputeError) -> &'static str {
    match error {
        GpuComputeError::NoAdapter => "NoAdapter",
        GpuComputeError::Device(_) => "Device",
        GpuComputeError::Pipeline(_) => "Pipeline",
        GpuComputeError::Map(_) => "Map",
        GpuComputeError::ReadbackDropped => "ReadbackDropped",
        GpuComputeError::WorkloadLimit => "WorkloadLimit",
        GpuComputeError::DfmGeometryRange => "DfmGeometryRange",
    }
}

fn warn_if_fallback_adapter(info: &wgpu::AdapterInfo, force_fallback_adapter: bool) {
    if force_fallback_adapter || info.device_type == wgpu::DeviceType::Cpu {
        let error_type = if force_fallback_adapter {
            "FallbackAdapter"
        } else {
            "SoftwareAdapter"
        };
        warn_gpu_fallback(
            "select_adapter",
            error_type,
            format!(
                "hardware WebGPU adapter unavailable; using fallback adapter {} ({:?}, {:?})",
                info.name, info.backend, info.device_type
            ),
        );
    }
}
