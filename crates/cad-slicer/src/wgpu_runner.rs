//! Headless WebGPU sampling with persistent buffers for batched TPMS layers.

use std::sync::{Mutex, OnceLock, mpsc};

use bytemuck::{Pod, Zeroable};

use crate::{SliceConfig, TpmsSliceSpec, WGSL_TPMS_LAYER_SLICE_SHADER};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SliceParams {
    grid_min_mm: [f32; 2],
    grid_max_mm: [f32; 2],
    bbox_min_mm: [f32; 3],
    z_start_mm: f32,
    bbox_max_mm: [f32; 3],
    z_step_mm: f32,
    period_mm: [f32; 3],
    wall_thickness_mm: f32,
    grid_size: [u32; 2],
    tpms_variant: u32,
    domain: u32,
    skin_thickness_mm: f32,
    batch_layers: u32,
    padding: [u32; 2],
}

const _: () = assert!(size_of::<SliceParams>() == 96);

struct CachedBuffers {
    output: wgpu::Buffer,
    staging: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    capacity_bytes: u64,
}

struct SharedWgpuCore {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    dispatch_lock: Mutex<()>,
}

impl SharedWgpuCore {
    fn get() -> Option<&'static Self> {
        static CORE: OnceLock<Option<SharedWgpuCore>> = OnceLock::new();
        CORE.get_or_init(|| {
            cad_observe::with_gpu_driver_init_lock(|| {
                pollster::block_on(async {
                    let instance =
                        wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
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
                        if let Some(core) = Self::from_adapter(adapter).await {
                            return Some(core);
                        }
                    }
                    None
                })
            })
        })
        .as_ref()
    }

    async fn from_adapter(adapter: wgpu::Adapter) -> Option<Self> {
        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("TPMS layer sampler"),
                    required_limits: wgpu::Limits::downlevel_defaults(),
                    ..Default::default()
                },
                None,
            )
            .await
            .ok()?;
        push_error_scopes(&device);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("TPMS layer shader"),
            source: wgpu::ShaderSource::Wgsl(WGSL_TPMS_LAYER_SLICE_SHADER.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("TPMS layer pipeline"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        pop_error_scopes(&device).await.then_some(Self {
            device,
            queue,
            pipeline,
            dispatch_lock: Mutex::new(()),
        })
    }
}

pub(crate) struct WgpuLayerSampler {
    core: &'static SharedWgpuCore,
    uniform: wgpu::Buffer,
    cached: Option<CachedBuffers>,
}

impl WgpuLayerSampler {
    pub(crate) fn try_new() -> Option<Self> {
        let core = SharedWgpuCore::get()?;
        let uniform = core.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("TPMS parameters"),
            size: size_of::<SliceParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Some(Self {
            core,
            uniform,
            cached: None,
        })
    }

    pub(crate) fn sample_batch(
        &mut self,
        field: &TpmsSliceSpec,
        slab_xy: &SliceConfig,
        z_values: &[f64],
        [width, height]: [usize; 2],
    ) -> Option<Vec<Vec<f32>>> {
        if z_values.is_empty() {
            return Some(Vec::new());
        }
        if width < 2 || height < 2 || z_values.iter().any(|z| !z.is_finite()) {
            return None;
        }
        let min = [slab_xy.bbox_min_mm[0], slab_xy.bbox_min_mm[1]];
        let max = [slab_xy.bbox_max_mm[0], slab_xy.bbox_max_mm[1]];
        let dimensions = [width, height];
        let grid_size = [u32::try_from(width).ok()?, u32::try_from(height).ok()?];

        let bbox_min_mm = field.bbox_min_mm.map(|v| v as f32);
        let bbox_max_mm = field.bbox_max_mm.map(|v| v as f32);
        let period_mm = field.period_mm.map(|v| v as f32);
        let wall_thickness_mm = field.wall_thickness_mm as f32;
        let skin_thickness_mm = field.skin_thickness_mm as f32;
        if !bbox_min_mm.into_iter().zip(bbox_max_mm).all(|(a, b)| {
            let span = b - a;
            span.is_finite() && span > 0.0
        }) || !period_mm.into_iter().all(|p| p.is_normal() && p > 0.0)
            || !wall_thickness_mm.is_normal()
            || wall_thickness_mm <= 0.0
            || !skin_thickness_mm.is_finite()
            || skin_thickness_mm < 0.0
        {
            return None;
        }

        let min_thickness = if field.skin_thickness_mm > 0.0 {
            field.wall_thickness_mm.min(field.skin_thickness_mm)
        } else {
            field.wall_thickness_mm
        };

        // Use f64 on the CPU when f32 rounding could collapse grid nodes or
        // when coordinate quantization is significant relative to the pattern.
        for axis in 0..3 {
            let (a, b, cell_size) = if axis < 2 {
                (
                    min[axis],
                    max[axis],
                    (max[axis] - min[axis]) / (dimensions[axis] - 1) as f64,
                )
            } else {
                let z_min = z_values.iter().copied().fold(f64::INFINITY, f64::min);
                let z_max = z_values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                (z_min, z_max, f64::INFINITY)
            };
            let magnitude = a
                .abs()
                .max(b.abs())
                .max(field.bbox_min_mm[axis].abs())
                .max(field.bbox_max_mm[axis].abs());
            let rounding = magnitude * f64::from(f32::EPSILON);
            if !(magnitude as f32).is_finite()
                || rounding >= 0.01 * cell_size.min(field.period_mm[axis]).min(min_thickness)
            {
                return None;
            }
        }

        let layer_elems = width.checked_mul(height)?;
        let layer_bytes = u64::try_from(layer_elems.checked_mul(size_of::<f32>())?).ok()?;
        let [groups_x, groups_y] = grid_size.map(|v| v.div_ceil(8));
        let limits = self.core.device.limits();
        if groups_x.max(groups_y) > limits.max_compute_workgroups_per_dimension {
            return None;
        }

        let max_by_storage = (u64::from(limits.max_storage_buffer_binding_size) / layer_bytes) as usize;
        let max_by_buffer = (limits.max_buffer_size / layer_bytes) as usize;
        let max_by_wg = limits.max_compute_workgroups_per_dimension as usize;
        let max_dispatch_layers = max_by_storage.min(max_by_buffer).min(max_by_wg);
        if max_dispatch_layers == 0 {
            return None;
        }

        let z_tol = 0.01 * field.period_mm[2].min(min_thickness);
        let mut out_layers = Vec::with_capacity(z_values.len());
        let mut start = 0usize;
        while start < z_values.len() {
            let z_start = z_values[start];
            let z_start_f32 = z_start as f32;
            let z_step = if start + 1 < z_values.len() {
                z_values[start + 1] - z_start
            } else {
                0.0
            };
            let z_step_f32 = z_step as f32;
            let max_end = (start + max_dispatch_layers).min(z_values.len());
            let mut end = start + 1;
            while end < max_end {
                let offset = (end - start) as f64;
                let expected_f64 = offset.mul_add(z_step, z_start);
                let represented_f64 = f64::from(z_start_f32 + (end - start) as f32 * z_step_f32);
                if (z_values[end] - expected_f64).abs() > 1e-6 * z_step.abs().max(1.0)
                    || (represented_f64 - z_values[end]).abs() > z_tol
                {
                    break;
                }
                end += 1;
            }

            let batch_layers = u32::try_from(end - start).ok()?;
            let params = SliceParams {
                grid_min_mm: min.map(|v| v as f32),
                grid_max_mm: max.map(|v| v as f32),
                bbox_min_mm,
                z_start_mm: z_start_f32,
                bbox_max_mm,
                z_step_mm: z_step_f32,
                period_mm,
                wall_thickness_mm,
                grid_size,
                tpms_variant: field.kind as u32,
                domain: field.domain as u32,
                skin_thickness_mm,
                batch_layers,
                padding: [0; 2],
            };
            let flat = self.dispatch_batch(
                &params,
                groups_x,
                groups_y,
                batch_layers,
                layer_bytes,
            )?;
            for chunk in flat.chunks_exact(layer_elems) {
                out_layers.push(chunk.to_vec());
            }
            start = end;
        }

        Some(out_layers)
    }

    fn ensure_buffers(&mut self, needed_bytes: u64) -> &CachedBuffers {
        let needs_alloc = self
            .cached
            .as_ref()
            .is_none_or(|buf| needed_bytes > buf.capacity_bytes);
        if needs_alloc {
            let output = self.core.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("TPMS samples"),
                size: needed_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let staging = self.core.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("TPMS readback"),
                size: needed_bytes,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = self.core.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("TPMS grid bindings"),
                layout: &self.core.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: output.as_entire_binding(),
                    },
                ],
            });
            self.cached = Some(CachedBuffers {
                output,
                staging,
                bind_group,
                capacity_bytes: needed_bytes,
            });
        }
        self.cached.as_ref().expect("cached buffers initialized")
    }

    fn dispatch_batch(
        &mut self,
        params: &SliceParams,
        groups_x: u32,
        groups_y: u32,
        batch_layers: u32,
        layer_bytes: u64,
    ) -> Option<Vec<f32>> {
        let needed_bytes = layer_bytes.checked_mul(u64::from(batch_layers))?;
        let _dispatch_guard = self
            .core
            .dispatch_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        push_error_scopes(&self.core.device);
        self.core
            .queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(params));

        self.ensure_buffers(needed_bytes);
        let cached = self.cached.as_ref().expect("cached buffers initialized");

        let mut encoder = self.core.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.core.pipeline);
            pass.set_bind_group(0, &cached.bind_group, &[]);
            pass.dispatch_workgroups(groups_x, groups_y, batch_layers);
        }
        encoder.copy_buffer_to_buffer(&cached.output, 0, &cached.staging, 0, needed_bytes);
        let submission = self.core.queue.submit(Some(encoder.finish()));

        let mapped = cached.staging.slice(..needed_bytes);
        let (send, receive) = mpsc::channel();
        mapped.map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
        let _ = self.core.device.poll(wgpu::Maintain::wait_for(submission));
        let map_ok = receive.try_recv().ok().and_then(Result::ok).is_some();
        let scope_ok = pollster::block_on(pop_error_scopes(&self.core.device));
        if !map_ok || !scope_ok {
            if map_ok {
                cached.staging.unmap();
            }
            if !scope_ok {
                self.cached = None;
            }
            return None;
        }
        let data = mapped.get_mapped_range();
        let samples: &[f32] = bytemuck::cast_slice(&data);
        let all_finite = samples.iter().all(|value| value.is_finite());
        let values = all_finite.then(|| samples.to_vec());
        drop(data);
        cached.staging.unmap();
        values
    }
}

fn push_error_scopes(device: &wgpu::Device) {
    for filter in [
        wgpu::ErrorFilter::Internal,
        wgpu::ErrorFilter::OutOfMemory,
        wgpu::ErrorFilter::Validation,
    ] {
        device.push_error_scope(filter);
    }
}

async fn pop_error_scopes(device: &wgpu::Device) -> bool {
    let mut ok = true;
    for _ in 0..3 {
        ok &= device.pop_error_scope().await.is_none();
    }
    ok
}
