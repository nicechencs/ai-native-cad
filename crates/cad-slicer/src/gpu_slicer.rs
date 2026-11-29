//! Bounded TPMS layer sampling and incremental CLI geometry export.

use std::f64::consts::TAU;
use std::io::Write;
use std::sync::Mutex;

#[cfg(feature = "wgpu-slicer")]
use crate::wgpu_runner::WgpuLayerSampler;
use crate::{
    SliceConfig, SliceField, SliceStack, export_cli_ascii, slice_field, verify_layer_contours,
};
pub use crate::{SliceLayer as LayerSlice, SlicerError as SliceError};

const MAX_GRID_BYTES: usize = 64 * 1024 * 1024;
const MAX_GRID_NODES: usize = (MAX_GRID_BYTES - 1) / size_of::<f64>();
const MAX_LAYERS: usize = 100_000;
const MAX_BATCH_LAYERS: usize = 16;
const GEOMETRY_START: &str = "$$GEOMETRYSTART\n";
const GEOMETRY_END: &str = "$$GEOMETRYEND\n";

/// WebGPU compute shader for batched XY layers, with `main` as the entry point.
///
/// Group 0 binding 0 is a 96-byte uniform (`SliceParams`). Its fields are laid out
/// as declared, with 8 bytes of trailing padding. The grid spans both XY endpoints
/// and has at least two nodes per axis. Domain 0 is a box. Domain 1 is a Z-aligned
/// capped cylinder inscribed in the box, with radius half the smaller XY extent.
/// Variant values correspond to [`TpmsVariant`].
///
/// Group 0 binding 1 is a writable row-major array of
/// `batch_layers * grid_size.x * grid_size.y` f32 samples. Dispatch
/// `ceil(width / 8)` by `ceil(height / 8)` by `batch_layers` workgroups.
pub const WGSL_TPMS_LAYER_SLICE_SHADER: &str = r#"
struct SliceParams {
    grid_min_mm: vec2f,
    grid_max_mm: vec2f,
    bbox_min_mm: vec3f,
    z_start_mm: f32,
    bbox_max_mm: vec3f,
    z_step_mm: f32,
    period_mm: vec3f,
    wall_thickness_mm: f32,
    grid_size: vec2u,
    tpms_variant: u32,
    domain: u32,
    skin_thickness_mm: f32,
    batch_layers: u32,
    padding: vec2u,
}

@group(0) @binding(0) var<uniform> params: SliceParams;
@group(0) @binding(1) var<storage, read_write> samples: array<f32>;

const TAU: f32 = 6.283185307179586;

// Each function returns (phase gradient, level-set value).
fn tpms_gyroid(s: vec3f, c: vec3f) -> vec4f {
    let gradient = c * c.yzx - s.zxy * s;
    return vec4f(gradient, dot(s, c.yzx));
}

fn tpms_schwarz_p(s: vec3f, c: vec3f) -> vec4f {
    return vec4f(-s, c.x + c.y + c.z);
}

fn tpms_diamond(s: vec3f, c: vec3f) -> vec4f {
    let a = s.yzx * s.zxy + c.yzx * c.zxy;
    let b = s.yzx * c.zxy + c.yzx * s.zxy;
    return vec4f(c * a - s * b, s.x * a.x + c.x * b.x);
}

fn tpms_lidinoid(s: vec3f, c: vec3f) -> vec4f {
    let s2 = 2.0 * s * c;
    let c2 = c * c - s * s;
    let value = 0.5 * dot(s2, c.yzx * s.zxy) - 0.5 * dot(c2, c2.yzx) + 0.15;
    let gradient = c2 * c.yzx * s.zxy
        + 0.5 * s2.yzx * c.zxy * c
        - 0.5 * s2.zxy * s * s.yzx
        + s2 * (c2.yzx + c2.zxy);
    return vec4f(gradient, value);
}

fn tpms_sheet_sdf(p: vec3f) -> f32 {
    let phase = (p % params.period_mm) / params.period_mm * TAU;
    let s = sin(phase);
    let c = cos(phase);
    var surface: vec4f;
    switch params.tpms_variant {
        case 1u: { surface = tpms_schwarz_p(s, c); }
        case 2u: { surface = tpms_diamond(s, c); }
        case 3u: { surface = tpms_lidinoid(s, c); }
        default: { surface = tpms_gyroid(s, c); }
    }
    let spatial_grad = surface.xyz / params.period_mm;
    let min_grad = 1e-6 / max(params.period_mm.x, max(params.period_mm.y, params.period_mm.z));
    let distance_mm = abs(surface.w) / (max(length(spatial_grad), min_grad) * TAU);
    return distance_mm - 0.5 * params.wall_thickness_mm;
}

fn box_sdf(p: vec3f) -> f32 {
    let q = max(params.bbox_min_mm - p, p - params.bbox_max_mm);
    return length(max(q, vec3f(0.0))) + min(max(q.x, max(q.y, q.z)), 0.0);
}

fn cylinder_sdf(p: vec3f) -> f32 {
    let half_extent = (params.bbox_max_mm.xy - params.bbox_min_mm.xy) * 0.5;
    let center = params.bbox_min_mm.xy + half_extent;
    let radial = length(p.xy - center) - min(half_extent.x, half_extent.y);
    let axial = max(params.bbox_min_mm.z - p.z, p.z - params.bbox_max_mm.z);
    let q = vec2f(radial, axial);
    return length(max(q, vec2f(0.0))) + min(max(radial, axial), 0.0);
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= params.grid_size) || id.z >= params.batch_layers {
        return;
    }
    let t = vec2f(id.xy) / vec2f(params.grid_size - vec2u(1));
    let z = params.z_start_mm + f32(id.z) * params.z_step_mm;
    let p = vec3f(mix(params.grid_min_mm, params.grid_max_mm, t), z);
    var domain_sdf = box_sdf(p);
    if params.domain == 1u {
        domain_sdf = cylinder_sdf(p);
    }
    let sheet_clipped = max(domain_sdf, tpms_sheet_sdf(p));
    var sdf = sheet_clipped;
    if params.skin_thickness_mm > 0.0 {
        let skin_shell = max(domain_sdf, -(domain_sdf + params.skin_thickness_mm));
        sdf = min(sheet_clipped, skin_shell);
    }
    if id.z == 0u {
        samples[id.y * params.grid_size.x + id.x] = sdf;
    } else {
        samples[id.z * (params.grid_size.x * params.grid_size.y) + id.y * params.grid_size.x + id.x] = sdf;
    }
}
"#;

/// TPMS sheet families, using the same discriminants as the WGSL uniform.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TpmsVariant {
    Gyroid = 0,
    SchwarzP = 1,
    Diamond = 2,
    Lidinoid = 3,
}

/// Clipping domain geometry for [`TpmsSliceSpec`].
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TpmsDomainKind {
    #[default]
    Box = 0,
    Cylinder = 1,
}

/// Periodic sheet infill clipped to an axis-aligned box in millimeters.
///
/// The wall thickness is the full thickness. Distances to the TPMS sheet use
/// a first-order approximation based on the analytic gradient of the level set.
/// Evaluation returns NaN for invalid bounds, a non-finite sample position, or
/// a period or wall thickness that is non-finite or non-positive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TpmsLayerFieldSpec {
    pub kind: TpmsVariant,
    pub bbox_min_mm: [f64; 3],
    pub bbox_max_mm: [f64; 3],
    pub period_mm: f64,
    pub wall_thickness_mm: f64,
}

/// Anisotropic TPMS sheet infill with optional outer skin and box/cylinder domain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TpmsSliceSpec {
    pub kind: TpmsVariant,
    pub domain: TpmsDomainKind,
    pub bbox_min_mm: [f64; 3],
    pub bbox_max_mm: [f64; 3],
    pub period_mm: [f64; 3],
    pub wall_thickness_mm: f64,
    pub skin_thickness_mm: f64,
}

impl From<&TpmsLayerFieldSpec> for TpmsSliceSpec {
    fn from(spec: &TpmsLayerFieldSpec) -> Self {
        Self {
            kind: spec.kind,
            domain: TpmsDomainKind::Box,
            bbox_min_mm: spec.bbox_min_mm,
            bbox_max_mm: spec.bbox_max_mm,
            period_mm: [spec.period_mm; 3],
            wall_thickness_mm: spec.wall_thickness_mm,
            skin_thickness_mm: 0.0,
        }
    }
}

/// Evaluates the first-order signed distance to an anisotropic TPMS sheet.
pub(crate) fn eval_tpms_sheet_anisotropic(
    kind: TpmsVariant,
    point: [f64; 3],
    period_mm: [f64; 3],
    wall_thickness_mm: f64,
) -> f64 {
    let [(sx, cx), (sy, cy), (sz, cz)] = std::array::from_fn(|axis| {
        let p = period_mm[axis];
        (((point[axis] % p) / p) * TAU).sin_cos()
    });
    let (value, [dx, dy, dz]) = match kind {
        TpmsVariant::Gyroid => (
            sx * cy + sy * cz + sz * cx,
            [cx * cy - sz * sx, cy * cz - sx * sy, cz * cx - sy * sz],
        ),
        TpmsVariant::SchwarzP => (cx + cy + cz, [-sx, -sy, -sz]),
        TpmsVariant::Diamond => {
            let a = [sy * sz + cy * cz, sz * sx + cz * cx, sx * sy + cx * cy];
            let b = [sy * cz + cy * sz, sz * cx + cz * sx, sx * cy + cx * sy];
            (
                sx * a[0] + cx * b[0],
                [
                    cx * a[0] - sx * b[0],
                    cy * a[1] - sy * b[1],
                    cz * a[2] - sz * b[2],
                ],
            )
        }
        TpmsVariant::Lidinoid => {
            let [s2x, s2y, s2z] = [2.0 * sx * cx, 2.0 * sy * cy, 2.0 * sz * cz];
            let [c2x, c2y, c2z] = [cx * cx - sx * sx, cy * cy - sy * sy, cz * cz - sz * sz];
            let value = 0.5 * (s2x * cy * sz + s2y * cz * sx + s2z * cx * sy)
                - 0.5 * (c2x * c2y + c2y * c2z + c2z * c2x)
                + 0.15;
            let grad = [
                c2x * cy * sz + 0.5 * s2y * cz * cx - 0.5 * s2z * sx * sy + s2x * (c2y + c2z),
                c2y * cz * sx + 0.5 * s2z * cx * cy - 0.5 * s2x * sy * sz + s2y * (c2z + c2x),
                c2z * cx * sy + 0.5 * s2x * cy * cz - 0.5 * s2y * sz * sx + s2z * (c2x + c2y),
            ];
            (value, grad)
        }
    };
    let distance_mm = if period_mm[0] == period_mm[1] && period_mm[1] == period_mm[2] {
        let gradient = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-6);
        (value.abs() / gradient / TAU) * period_mm[0]
    } else {
        let [gx, gy, gz] = [dx / period_mm[0], dy / period_mm[1], dz / period_mm[2]];
        let min_grad = 1e-6 / period_mm[0].max(period_mm[1]).max(period_mm[2]);
        let spatial_grad = (gx * gx + gy * gy + gz * gz).sqrt().max(min_grad);
        value.abs() / (spatial_grad * TAU)
    };
    distance_mm - 0.5 * wall_thickness_mm
}

impl SliceField for TpmsSliceSpec {
    fn eval(&self, x_mm: f64, y_mm: f64, z_mm: f64) -> f64 {
        let point = [x_mm, y_mm, z_mm];
        if !self.period_mm.into_iter().all(positive_finite)
            || !positive_finite(self.wall_thickness_mm)
            || !self.skin_thickness_mm.is_finite()
            || self.skin_thickness_mm < 0.0
            || !point.into_iter().all(f64::is_finite)
            || !valid_bounds(self.bbox_min_mm, self.bbox_max_mm)
        {
            return f64::NAN;
        }

        let sheet = eval_tpms_sheet_anisotropic(
            self.kind,
            point,
            self.period_mm,
            self.wall_thickness_mm,
        );
        let domain = match self.domain {
            TpmsDomainKind::Box => {
                let [x, y, z] = std::array::from_fn(|axis| {
                    (self.bbox_min_mm[axis] - point[axis]).max(point[axis] - self.bbox_max_mm[axis])
                });
                let outside = x.max(0.0).hypot(y.max(0.0)).hypot(z.max(0.0));
                outside + x.max(y).max(z).min(0.0)
            }
            TpmsDomainKind::Cylinder => {
                let half_x = (self.bbox_max_mm[0] - self.bbox_min_mm[0]) * 0.5;
                let half_y = (self.bbox_max_mm[1] - self.bbox_min_mm[1]) * 0.5;
                let center_x = self.bbox_min_mm[0] + half_x;
                let center_y = self.bbox_min_mm[1] + half_y;
                let radial = (x_mm - center_x).hypot(y_mm - center_y) - half_x.min(half_y);
                let axial = (self.bbox_min_mm[2] - z_mm).max(z_mm - self.bbox_max_mm[2]);
                radial.max(0.0).hypot(axial.max(0.0)) + radial.max(axial).min(0.0)
            }
        };
        let sheet_clipped = domain.max(sheet);
        if self.skin_thickness_mm > 0.0 {
            let skin_shell = domain.max(-(domain + self.skin_thickness_mm));
            sheet_clipped.min(skin_shell)
        } else {
            sheet_clipped
        }
    }
}

impl SliceField for TpmsLayerFieldSpec {
    fn eval(&self, x_mm: f64, y_mm: f64, z_mm: f64) -> f64 {
        TpmsSliceSpec::from(self).eval(x_mm, y_mm, z_mm)
    }
}

/// Pre-sampled nodal scalar grid for one XY layer, falling back to `field` for saddle probes.
pub(crate) struct SampledLayer<'a, F: ?Sized, T = f32> {
    field: &'a F,
    min: [f64; 2],
    max: [f64; 2],
    dimensions: [usize; 2],
    z: f64,
    values: Vec<T>,
}

impl<'a, F: ?Sized, T> SampledLayer<'a, F, T> {
    pub(crate) fn new(
        field: &'a F,
        min: [f64; 2],
        max: [f64; 2],
        dimensions: [usize; 2],
        z: f64,
        values: Vec<T>,
    ) -> Self {
        Self {
            field,
            min,
            max,
            dimensions,
            z,
            values,
        }
    }

    // The extraction grid uses uniform spacing in f64. Match the exact nodal
    // coordinates; off-grid saddle probes still evaluate the original field.
    fn node_index(&self, axis: usize, point: f64) -> Option<usize> {
        let min = self.min[axis];
        let max = self.max[axis];
        let cells = self.dimensions[axis] - 1;
        if point == max {
            return Some(cells);
        }
        let extent = max - min;
        let index = (((point - min) / extent) * cells as f64).round() as usize;
        (index < cells && (index as f64 / cells as f64).mul_add(extent, min) == point)
            .then_some(index)
    }
}

impl<F: SliceField + ?Sized, T: Copy + Into<f64>> SliceField for SampledLayer<'_, F, T> {
    fn eval(&self, x: f64, y: f64, z: f64) -> f64 {
        if z == self.z
            && let (Some(column), Some(row)) = (self.node_index(0, x), self.node_index(1, y))
        {
            return self.values[row * self.dimensions[0] + column].into();
        }
        self.field.eval(x, y, z)
    }
}

/// Sampling backend used by a CLI stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SlicerComputeBackend {
    /// Every layer's grid was sampled by WebGPU. Extraction stays on the CPU.
    Wgpu,
    /// At least one layer's grid was sampled by the CPU.
    #[default]
    CpuFallback,
}

/// Optional checks for streaming CLI export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamingSliceConfig {
    /// Validate each layer with the slice stitch tolerance before exporting it.
    /// An invalid layer returns an error and is not passed to the callback.
    pub verify_contours: bool,
}

/// Measurements from the finished CLI stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamingSliceStats {
    pub layer_count: usize,
    pub total_contours: usize,
    /// Number of polyline edges, including each closing edge.
    pub total_segments: usize,
    /// Peak bytes of the f64 scalar grid for one layer.
    pub peak_layer_grid_bytes: usize,
    pub cli_byte_len: usize,
    pub backend: SlicerComputeBackend,
    /// Number of layers whose scalar grids were sampled by WebGPU.
    pub gpu_layer_count: usize,
    /// Number of layers that passed the optional inline verification.
    pub verified_layer_count: usize,
}

/// Samples and writes one CPU slab at a time, using 1 mm CLI units.
///
/// The callback runs after the current layer has been encoded. The f64 scalar
/// grid must fit below 64 MiB. The returned String holds all encoded records.
pub fn stream_slice_to_cli<F: SliceField>(
    field: &F,
    config: &SliceConfig,
    on_layer: impl FnMut(&LayerSlice),
) -> Result<(String, StreamingSliceStats), SliceError> {
    stream_slice_to_cli_with_config(field, config, &StreamingSliceConfig::default(), on_layer)
}

/// CPU streaming export with optional inline verification.
pub fn stream_slice_to_cli_with_config<F: SliceField>(
    field: &F,
    config: &SliceConfig,
    streaming: &StreamingSliceConfig,
    on_layer: impl FnMut(&LayerSlice),
) -> Result<(String, StreamingSliceStats), SliceError> {
    stream_layers(config, streaming, on_layer, |slab, _| {
        Ok((slice_field(field, slab)?.layers, false))
    })
}

/// Streams a TPMS field, sampling each grid with WebGPU when available.
///
/// Without `wgpu-slicer`, or if WebGPU cannot sample a grid, this uses the CPU.
/// GPU grid values use f32; saddle decisions and contour extraction use the CPU.
pub fn stream_tpms_slice_to_cli(
    field: &TpmsLayerFieldSpec,
    config: &SliceConfig,
    streaming: &StreamingSliceConfig,
    on_layer: impl FnMut(&LayerSlice),
) -> Result<(String, StreamingSliceStats), SliceError> {
    let spec = TpmsSliceSpec::from(field);
    let mut output_bytes = Vec::new();
    let stats = stream_tpms_slice_to_writer(&spec, config, streaming, &mut output_bytes, on_layer)?;
    let cli = String::from_utf8(output_bytes).expect("CLI ASCII output is valid UTF-8");
    Ok((cli, stats))
}

/// Streams a batched TPMS slice directly to an [`std::io::Write`] sink in O(1) RAM.
///
/// Uses persistent-buffer batched WebGPU sampling (when `wgpu-slicer` is enabled
/// and the grid is eligible) and multi-core `std::thread::scope` contour extraction,
/// writing each layer's CLI ASCII geometry incrementally without buffering the
/// entire output in memory.
pub fn stream_tpms_slice_to_writer<W: Write>(
    field: &TpmsSliceSpec,
    config: &SliceConfig,
    streaming: &StreamingSliceConfig,
    writer: &mut W,
    mut on_layer: impl FnMut(&LayerSlice),
) -> Result<StreamingSliceStats, SliceError> {
    validate_tpms_slice_spec(field)?;
    let plan = validate_and_plan_stream(config)?;
    let mut cli_writer = CliStreamWriter::begin(config, &plan, writer)?;

    let layer_f32_bytes = plan.columns * plan.rows * size_of::<f32>();
    let batch_capacity = (MAX_GRID_BYTES / layer_f32_bytes).clamp(1, MAX_BATCH_LAYERS);

    #[cfg(feature = "wgpu-slicer")]
    let mut sampler: Option<Option<WgpuLayerSampler>> = None;

    let mut bottom = config.bbox_min_mm[2];
    let max_z = config.bbox_max_mm[2];
    let mut layer_index = 0usize;
    let mut batch: Vec<(usize, SliceConfig, f64)> = Vec::with_capacity(batch_capacity);

    while layer_index < plan.layer_count {
        batch.clear();
        while batch.len() < batch_capacity && layer_index < plan.layer_count {
            let number = layer_index + 1;
            let top = if number == plan.planned_layers {
                max_z
            } else {
                (number as f64)
                    .mul_add(config.layer_height_mm, config.bbox_min_mm[2])
                    .min(max_z)
            };
            if top <= bottom {
                return Err(SliceError::InvalidConfig(
                    "layer height is below coordinate precision",
                ));
            }
            let mut slab = *config;
            slab.bbox_min_mm[2] = bottom;
            slab.bbox_max_mm[2] = top;
            slab.layer_height_mm = top - bottom;
            let sample_z = bottom.midpoint(top);
            batch.push((layer_index, slab, sample_z));
            bottom = top;
            layer_index += 1;
        }

        #[cfg(feature = "wgpu-slicer")]
        let gpu_grids = {
            let active = sampler.get_or_insert_with(WgpuLayerSampler::try_new);
            let z_values: Vec<f64> = batch.iter().map(|(_, _, z)| *z).collect();
            let grids = active.as_mut().and_then(|s| {
                s.sample_batch(field, config, &z_values, [plan.columns, plan.rows])
            });
            if grids.is_none() {
                // Do not retry a failed or ineligible backend on subsequent batches.
                *active = None;
            }
            grids
        };
        #[cfg(not(feature = "wgpu-slicer"))]
        let gpu_grids: Option<Vec<Vec<f32>>> = None;

        let (extracted, used_gpu) = match gpu_grids {
            Some(grids) => (
                extract_gpu_batch_parallel(
                    field,
                    config,
                    [plan.columns, plan.rows],
                    &batch,
                    grids,
                ),
                true,
            ),
            None => (
                extract_cpu_batch_parallel(field, config, [plan.columns, plan.rows], &batch),
                false,
            ),
        };

        for (layer_res, &(idx, _, _)) in extracted.into_iter().zip(&batch) {
            let mut layer = layer_res?;
            layer.layer_index = idx;
            cli_writer.write_layer(layer, used_gpu, streaming, &mut on_layer)?;
        }
    }

    cli_writer.finish()
}

fn extract_gpu_batch_parallel(
    field: &TpmsSliceSpec,
    config: &SliceConfig,
    grid_size: [usize; 2],
    batch: &[(usize, SliceConfig, f64)],
    grids: Vec<Vec<f32>>,
) -> Vec<Result<LayerSlice, SliceError>> {
    let min_xy = [config.bbox_min_mm[0], config.bbox_min_mm[1]];
    let max_xy = [config.bbox_max_mm[0], config.bbox_max_mm[1]];
    let workers = available_workers(batch.len());

    if workers <= 1 {
        return batch
            .iter()
            .zip(grids)
            .map(|(&(_, slab, sample_z), values)| {
                let sampled =
                    SampledLayer::new(field, min_xy, max_xy, grid_size, sample_z, values);
                extract_single_layer(&sampled, &slab)
            })
            .collect();
    }

    let mut results: Vec<Option<Result<LayerSlice, SliceError>>> =
        (0..batch.len()).map(|_| None).collect();
    let tasks: Vec<_> = batch.iter().zip(grids).zip(results.iter_mut()).collect();
    let queue = Mutex::new(tasks.into_iter());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let task = queue.lock().expect("gpu batch queue poisoned").next();
                    let Some(((&(_, slab, sample_z), values), slot)) = task else {
                        break;
                    };
                    let sampled =
                        SampledLayer::new(field, min_xy, max_xy, grid_size, sample_z, values);
                    *slot = Some(extract_single_layer(&sampled, &slab));
                }
            });
        }
    });
    results
        .into_iter()
        .map(|slot| slot.expect("every batch layer is processed"))
        .collect()
}

fn extract_cpu_batch_parallel(
    field: &TpmsSliceSpec,
    config: &SliceConfig,
    [columns, rows]: [usize; 2],
    batch: &[(usize, SliceConfig, f64)],
) -> Vec<Result<LayerSlice, SliceError>> {
    if batch.len() == 1 {
        let (_, slab, sample_z) = batch[0];
        let workers = available_workers(rows);
        if workers > 1 && rows >= 32 {
            let xs = axis_coordinates_f64(config.bbox_min_mm[0], config.bbox_max_mm[0], columns - 1);
            let ys = axis_coordinates_f64(config.bbox_min_mm[1], config.bbox_max_mm[1], rows - 1);
            let mut values = vec![0.0_f64; columns * rows];
            let chunk_rows = rows.div_ceil(workers);
            std::thread::scope(|scope| {
                for (chunk_idx, row_slice) in
                    values.chunks_mut(chunk_rows * columns).enumerate()
                {
                    let start_row = chunk_idx * chunk_rows;
                    let xs = &xs;
                    let ys = &ys;
                    scope.spawn(move || {
                        for (local_row, row_out) in
                            row_slice.chunks_exact_mut(columns).enumerate()
                        {
                            let y = ys[start_row + local_row];
                            for (col, out) in row_out.iter_mut().enumerate() {
                                *out = field.eval(xs[col], y, sample_z);
                            }
                        }
                    });
                }
            });
            let sampled = SampledLayer::new(
                field,
                [config.bbox_min_mm[0], config.bbox_min_mm[1]],
                [config.bbox_max_mm[0], config.bbox_max_mm[1]],
                [columns, rows],
                sample_z,
                values,
            );
            return vec![extract_single_layer(&sampled, &slab)];
        }
        return vec![extract_single_layer(field, &slab)];
    }

    let workers = available_workers(batch.len());
    if workers <= 1 {
        return batch
            .iter()
            .map(|&(_, slab, _)| extract_single_layer(field, &slab))
            .collect();
    }

    let mut results: Vec<Option<Result<LayerSlice, SliceError>>> =
        (0..batch.len()).map(|_| None).collect();
    let queue = Mutex::new(batch.iter().zip(results.iter_mut()));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let task = queue.lock().expect("cpu batch queue poisoned").next();
                    let Some((&(_, slab, _), slot)) = task else {
                        break;
                    };
                    *slot = Some(extract_single_layer(field, &slab));
                }
            });
        }
    });
    results
        .into_iter()
        .map(|slot| slot.expect("every batch layer is processed"))
        .collect()
}

fn extract_single_layer(
    field: &(impl SliceField + ?Sized),
    slab: &SliceConfig,
) -> Result<LayerSlice, SliceError> {
    let mut stack = slice_field(field, slab)?;
    Ok(stack
        .layers
        .pop()
        .expect("single-slab slice produces one layer"))
}

fn available_workers(max_tasks: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(max_tasks)
        .max(1)
}

fn axis_coordinates_f64(min: f64, max: f64, cells: usize) -> Vec<f64> {
    let mut coordinates = Vec::with_capacity(cells + 1);
    for index in 0..cells {
        coordinates.push((index as f64 / cells as f64).mul_add(max - min, min));
    }
    coordinates.push(max);
    coordinates
}

struct StreamPlan {
    columns: usize,
    rows: usize,
    planned_layers: usize,
    layer_count: usize,
}

/// Validates a [`SliceConfig`] against all streaming slicer limits (including
/// the 64 MiB XY grid cap, XY/Z coordinate precision, and CLI bounds representability).
pub fn validate_streaming_slice_config(config: &SliceConfig) -> Result<(), SliceError> {
    validate_and_plan_stream(config).map(|_| ())
}

/// Validates a [`TpmsSliceSpec`] before sampling or opening an output file.
pub fn validate_tpms_slice_spec(spec: &TpmsSliceSpec) -> Result<(), SliceError> {
    if !spec
        .period_mm
        .into_iter()
        .all(|p| positive_finite(p) && (std::f64::consts::TAU / p).is_finite())
    {
        return Err(SliceError::InvalidConfig(
            "TPMS period must be finite and positive",
        ));
    }
    if !positive_finite(spec.wall_thickness_mm) {
        return Err(SliceError::InvalidConfig(
            "TPMS wall thickness must be finite and positive",
        ));
    }
    if !spec.skin_thickness_mm.is_finite() || spec.skin_thickness_mm < 0.0 {
        return Err(SliceError::InvalidConfig(
            "TPMS skin thickness must be finite and nonnegative",
        ));
    }
    if !valid_bounds(spec.bbox_min_mm, spec.bbox_max_mm) {
        return Err(SliceError::InvalidConfig(
            "TPMS bounding-box extents must be finite and positive",
        ));
    }
    Ok(())
}

fn validate_and_plan_stream(config: &SliceConfig) -> Result<StreamPlan, SliceError> {
    if ![
        config.layer_height_mm,
        config.xy_step_mm,
        config.stitch_tol_mm,
    ]
    .into_iter()
    .all(positive_finite)
    {
        return Err(SliceError::InvalidConfig(
            "layer height, XY step and stitch tolerance must be finite and positive",
        ));
    }
    if !valid_bounds(config.bbox_min_mm, config.bbox_max_mm) {
        return Err(SliceError::InvalidConfig(
            "bounding-box extents must be finite and positive",
        ));
    }
    crate::cli_format::validate_cli_bounds(config, 1.0)?;
    let [min_x, min_y, min_z] = config.bbox_min_mm;
    let [max_x, max_y, max_z] = config.bbox_max_mm;
    let x_cells = step_count(max_x - min_x, config.xy_step_mm, MAX_GRID_NODES)?;
    let y_cells = step_count(max_y - min_y, config.xy_step_mm, MAX_GRID_NODES)?;
    let columns = x_cells + 1;
    let rows = y_cells + 1;
    if columns > MAX_GRID_NODES / rows {
        return Err(SliceError::InvalidConfig(
            "XY scalar grid must be smaller than 64 MiB",
        ));
    }
    crate::marching_squares::validate_axis_precision(min_x, max_x, x_cells)?;
    crate::marching_squares::validate_axis_precision(min_y, max_y, y_cells)?;
    let planned_layers = step_count(max_z - min_z, config.layer_height_mm, MAX_LAYERS)?;
    let mut bottom = min_z;
    let mut layer_count = 0usize;
    for number in 1..=planned_layers {
        let top = if number == planned_layers {
            max_z
        } else {
            (number as f64)
                .mul_add(config.layer_height_mm, min_z)
                .min(max_z)
        };
        if top <= bottom {
            return Err(SliceError::InvalidConfig(
                "layer height is below coordinate precision",
            ));
        }
        layer_count += 1;
        bottom = top;
        if bottom >= max_z {
            break;
        }
    }
    Ok(StreamPlan {
        columns,
        rows,
        planned_layers,
        layer_count,
    })
}

struct CliStreamWriter<'a, W: Write> {
    config: SliceConfig,
    stack: SliceStack,
    writer: &'a mut W,
    previous_cli_z: Option<f64>,
    stats: StreamingSliceStats,
}

impl<'a, W: Write> CliStreamWriter<'a, W> {
    fn begin(
        config: &SliceConfig,
        plan: &StreamPlan,
        writer: &'a mut W,
    ) -> Result<Self, SliceError> {
        let stack = SliceStack {
            config: *config,
            layers: Vec::new(),
        };
        let header = export_cli_ascii(&stack, 1.0)?;
        let prefix = header
            .strip_suffix(GEOMETRY_END)
            .expect("CLI exporter writes a geometry footer")
            .replacen("$$LAYERS/0\n", &format!("$$LAYERS/{}\n", plan.layer_count), 1);
        writer
            .write_all(prefix.as_bytes())
            .map_err(|err| SliceError::Io(err.to_string()))?;
        let stats = StreamingSliceStats {
            peak_layer_grid_bytes: plan.columns * plan.rows * size_of::<f64>(),
            cli_byte_len: prefix.len(),
            ..Default::default()
        };
        Ok(Self {
            config: *config,
            stack,
            writer,
            previous_cli_z: None,
            stats,
        })
    }

    fn write_layer(
        &mut self,
        mut layer: LayerSlice,
        used_gpu: bool,
        streaming: &StreamingSliceConfig,
        on_layer: &mut impl FnMut(&LayerSlice),
    ) -> Result<(), SliceError> {
        let layer_index = layer.layer_index;
        if streaming.verify_contours {
            let report = verify_layer_contours(&layer, self.config.stitch_tol_mm);
            if !report.is_valid() {
                return Err(SliceError::InvalidContour {
                    layer_index,
                    reason: "inline contour verification failed",
                });
            }
            self.stats.verified_layer_count += 1;
        }
        self.stats.gpu_layer_count += usize::from(used_gpu);
        layer.layer_index = layer_index;
        self.stack.layers.push(layer);
        let record = export_cli_ascii(&self.stack, 1.0)?;
        let geometry = record
            .split_once(GEOMETRY_START)
            .and_then(|(_, tail)| tail.strip_suffix(GEOMETRY_END))
            .expect("CLI exporter brackets the layer records");
        let cli_z = geometry
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("$$LAYER/"))
            .and_then(|z| z.parse::<f64>().ok())
            .expect("CLI exporter writes the layer height first");
        if self
            .previous_cli_z
            .is_some_and(|previous| cli_z <= previous)
        {
            self.stack.layers.clear();
            return Err(SliceError::InvalidContour {
                layer_index,
                reason: "CLI layer heights must be strictly increasing",
            });
        }
        self.previous_cli_z = Some(cli_z);
        self.writer
            .write_all(geometry.as_bytes())
            .map_err(|err| SliceError::Io(err.to_string()))?;
        self.stats.cli_byte_len += geometry.len();

        let layer_ref = &self.stack.layers[0];
        self.stats.layer_count += 1;
        self.stats.total_contours += layer_ref.loops.len();
        self.stats.total_segments += layer_ref
            .loops
            .iter()
            .map(|contour| contour.points_mm.len())
            .sum::<usize>();
        on_layer(layer_ref);
        self.stack.layers.clear();
        Ok(())
    }

    fn finish(mut self) -> Result<StreamingSliceStats, SliceError> {
        self.writer
            .write_all(GEOMETRY_END.as_bytes())
            .map_err(|err| SliceError::Io(err.to_string()))?;
        self.stats.cli_byte_len += GEOMETRY_END.len();
        if self.stats.gpu_layer_count == self.stats.layer_count {
            self.stats.backend = SlicerComputeBackend::Wgpu;
        }
        Ok(self.stats)
    }
}

fn stream_layers(
    config: &SliceConfig,
    streaming: &StreamingSliceConfig,
    mut on_layer: impl FnMut(&LayerSlice),
    mut extract: impl FnMut(&SliceConfig, [usize; 2]) -> Result<(Vec<LayerSlice>, bool), SliceError>,
) -> Result<(String, StreamingSliceStats), SliceError> {
    let plan = validate_and_plan_stream(config)?;
    let mut output_bytes = Vec::new();
    let mut cli_writer = CliStreamWriter::begin(config, &plan, &mut output_bytes)?;

    let min_z = config.bbox_min_mm[2];
    let max_z = config.bbox_max_mm[2];
    let mut bottom = min_z;
    for layer_index in 0..plan.layer_count {
        let number = layer_index + 1;
        let top = if number == plan.planned_layers {
            max_z
        } else {
            (number as f64)
                .mul_add(config.layer_height_mm, min_z)
                .min(max_z)
        };
        if top <= bottom {
            return Err(SliceError::InvalidConfig(
                "layer height is below coordinate precision",
            ));
        }
        let mut slab = *config;
        slab.bbox_min_mm[2] = bottom;
        slab.bbox_max_mm[2] = top;
        slab.layer_height_mm = top - bottom;

        let (mut layers, used_gpu) = extract(&slab, [plan.columns, plan.rows])?;
        let mut layer = layers.remove(0);
        layer.layer_index = layer_index;
        cli_writer.write_layer(layer, used_gpu, streaming, &mut on_layer)?;
        bottom = top;
    }
    let stats = cli_writer.finish()?;
    let output = String::from_utf8(output_bytes).expect("CLI ASCII output is valid UTF-8");
    Ok((output, stats))
}

fn positive_finite(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

fn valid_bounds(min: [f64; 3], max: [f64; 3]) -> bool {
    min.into_iter()
        .zip(max)
        .all(|(min, max)| min.is_finite() && max.is_finite() && positive_finite(max - min))
}

// Mirrors the marching-squares step count, including the whole-step roundoff allowance.
fn step_count(extent: f64, step: f64, limit: usize) -> Result<usize, SliceError> {
    let ratio = extent / step;
    let nearest = ratio.round();
    let count = if nearest >= 1.0 && (ratio - nearest).abs() <= 4.0 * f64::EPSILON * nearest {
        nearest
    } else {
        ratio.ceil().max(1.0)
    };
    if !count.is_finite() || count > limit as f64 {
        return Err(SliceError::InvalidConfig(
            "grid or layer count is too large",
        ));
    }
    Ok(count as usize)
}
