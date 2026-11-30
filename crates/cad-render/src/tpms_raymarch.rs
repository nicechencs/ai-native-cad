//! Real-time WebGPU compute & multi-core CPU TPMS raymarching renderer.
//!
//! Renders implicit TPMS sheet lattices (`Gyroid`, `SchwarzP`, `Diamond`, `Lidinoid`)
//! directly from mathematical SDF equations without generating intermediate triangle meshes,
//! scaling to millions of unit cells with zero geometry memory explosion.

use crate::camera::{Camera, ProjectionMode};
use cad_ir::TpmsFamily;
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

/// Outer bounding domain shape for TPMS raymarching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TpmsRenderDomain {
    Box,
    CylinderZ,
}

/// World-space clipping half-space. Points with `dot(p, normal) > offset_mm` are clipped.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TpmsClipPlane {
    pub normal: [f64; 3],
    pub offset_mm: f64,
}

/// Parametric specification for implicit TPMS raymarching.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TpmsRenderSpec {
    pub family: TpmsFamily,
    pub bbox_min_mm: [f64; 3],
    pub bbox_max_mm: [f64; 3],
    pub period_mm: [f64; 3],
    pub wall_thickness_mm: f64,
    pub skin_thickness_mm: f64,
    pub domain: TpmsRenderDomain,
    pub clip_plane: Option<TpmsClipPlane>,
}

impl TpmsRenderSpec {
    /// Validates finite bounds, positive periods/wall thickness, and non-degenerate clip normal.
    pub fn validate(&self) -> Result<(), String> {
        for axis in 0..3 {
            let min_v = self.bbox_min_mm[axis];
            let max_v = self.bbox_max_mm[axis];
            let period = self.period_mm[axis];
            if !min_v.is_finite() || !max_v.is_finite() {
                return Err(format!("bbox bounds on axis {axis} must be finite"));
            }
            if max_v <= min_v {
                return Err(format!(
                    "bbox_max_mm[{axis}] ({max_v}) must be greater than bbox_min_mm[{axis}] ({min_v})"
                ));
            }
            if !period.is_finite() || period <= 0.0 {
                return Err(format!(
                    "period_mm[{axis}] ({period}) must be finite and positive"
                ));
            }
        }
        if !self.wall_thickness_mm.is_finite() || self.wall_thickness_mm <= 0.0 {
            return Err(format!(
                "wall_thickness_mm ({}) must be finite and positive",
                self.wall_thickness_mm
            ));
        }
        if !self.skin_thickness_mm.is_finite() || self.skin_thickness_mm < 0.0 {
            return Err(format!(
                "skin_thickness_mm ({}) must be finite and non-negative",
                self.skin_thickness_mm
            ));
        }
        if let Some(clip) = self.clip_plane {
            let len_sq = clip.normal[0] * clip.normal[0]
                + clip.normal[1] * clip.normal[1]
                + clip.normal[2] * clip.normal[2];
            if !clip.normal.into_iter().all(f64::is_finite)
                || !clip.offset_mm.is_finite()
                || len_sq <= 1e-24
            {
                return Err("clip_plane must have finite non-zero normal and finite offset".into());
            }
        }
        Ok(())
    }

    /// Returns the number of unit cells along `[X, Y, Z]`.
    pub fn cell_counts(&self) -> [u64; 3] {
        std::array::from_fn(|axis| {
            let extent = self.bbox_max_mm[axis] - self.bbox_min_mm[axis];
            let period = self.period_mm[axis];
            if extent.is_finite() && period.is_finite() && extent > 0.0 && period > 0.0 {
                (extent / period).round().max(1.0) as u64
            } else {
                0
            }
        })
    }

    /// Returns the total cell count (`Nx * Ny * Nz`).
    pub fn total_cells(&self) -> u64 {
        let [nx, ny, nz] = self.cell_counts();
        nx.saturating_mul(ny).saturating_mul(nz)
    }
}

/// CPU/GPU raymarched RGBA8 image buffer (row-major, top-left origin).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TpmsRgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[cfg(feature = "wgpu-renderer")]
impl From<TpmsRgbaImage> for crate::gpu::RenderImage {
    fn from(image: TpmsRgbaImage) -> Self {
        Self {
            width: image.width,
            height: image.height,
            rgba: image.rgba,
        }
    }
}

/// WGSL `@compute @workgroup_size(8, 8, 1)` shader for hardware WebGPU TPMS raymarching.
pub const WGSL_TPMS_RAYMARCH_SHADER: &str = r#"
struct TpmsUniforms {
    eye_proj: vec4<f32>,
    forward_scale: vec4<f32>,
    side_aspect: vec4<f32>,
    up_wall: vec4<f32>,
    bbox_min_skin: vec4<f32>,
    bbox_max_step: vec4<f32>,
    wave_eps: vec4<f32>,
    phase_period: vec4<f32>,
    clip_plane: vec4<f32>,
    dims_flags: vec4<u32>,
};

@group(0) @binding(0) var<uniform> u: TpmsUniforms;
@group(0) @binding(1) var<storage, read_write> pixels: array<u32>;

fn eval_domain(p: vec3<f32>) -> f32 {
    let bmin = u.bbox_min_skin.xyz;
    let bmax = u.bbox_max_step.xyz;
    let center = 0.5 * (bmin + bmax);
    let half_ext = 0.5 * (bmax - bmin);
    if ((u.dims_flags.w & 1u) != 0u) {
        let radius = min(half_ext.x, half_ext.y);
        let d_xy = length(p.xy - center.xy) - radius;
        let d_z = abs(p.z - center.z) - half_ext.z;
        let outside = length(max(vec2<f32>(d_xy, d_z), vec2<f32>(0.0)));
        let inside = min(max(d_xy, d_z), 0.0);
        return outside + inside;
    }
    let q = abs(p - center) - half_ext;
    let outside = length(max(q, vec3<f32>(0.0)));
    let inside = min(max(q.x, max(q.y, q.z)), 0.0);
    return outside + inside;
}

fn eval_tpms_field_and_grad(p: vec3<f32>) -> vec4<f32> {
    let k = u.wave_eps.xyz;
    let period = vec3<f32>(6.283185307179586) / k;
    let p_wrapped = p - period * floor(p / period);
    let phase = p_wrapped * k + u.phase_period.xyz;
    let sx = sin(phase.x);
    let cx = cos(phase.x);
    let sy = sin(phase.y);
    let cy = cos(phase.y);
    let sz = sin(phase.z);
    let cz = cos(phase.z);

    let family = u.dims_flags.z;
    var val = 0.0;
    var g = vec3<f32>(0.0);

    if (family == 0u) {
        // Gyroid
        val = sx * cy + sy * cz + sz * cx;
        g = vec3<f32>(
            cx * cy - sz * sx,
            -sx * sy + cy * cz,
            -sy * sz + cz * cx
        );
    } else if (family == 1u) {
        // SchwarzP
        val = cx + cy + cz;
        g = vec3<f32>(-sx, -sy, -sz);
    } else if (family == 2u) {
        // Diamond
        val = sx * sy * sz + sx * cy * cz + cx * sy * cz + cx * cy * sz;
        g = vec3<f32>(
            cx * (sy * sz + cy * cz) - sx * (sy * cz + cy * sz),
            cy * (sx * sz + cx * cz) - sy * (sx * cz + cx * sz),
            cz * (sx * sy + cx * cy) - sz * (sx * cy + cx * sy)
        );
    } else {
        // Lidinoid
        let p2 = phase * 2.0;
        let s2x = sin(p2.x);
        let c2x = cos(p2.x);
        let s2y = sin(p2.y);
        let c2y = cos(p2.y);
        let s2z = sin(p2.z);
        let c2z = cos(p2.z);
        val = 0.5 * (s2x * cy * sz + s2y * cz * sx + s2z * cx * sy)
            - 0.5 * (c2x * c2y + c2y * c2z + c2z * c2x)
            + 0.15;
        g = vec3<f32>(
            c2x * cy * sz + 0.5 * s2y * cz * cx - 0.5 * s2z * sx * sy + s2x * (c2y + c2z),
            c2y * cz * sx + 0.5 * s2z * cx * cy - 0.5 * s2x * sy * sz + s2y * (c2z + c2x),
            c2z * cx * sy + 0.5 * s2x * cy * cz - 0.5 * s2y * sz * sx + s2z * (c2x + c2y)
        );
    }

    return vec4<f32>(g * k, val);
}

fn lipschitz_factor(family: u32) -> f32 {
    if (family == 1u) {
        return 1.0;
    } else if (family == 3u) {
        return 3.5;
    }
    return 1.41421356;
}

fn eval_sdf(p: vec3<f32>) -> f32 {
    let domain = eval_domain(p);
    let fg = eval_tpms_field_and_grad(p);
    let g_mag = max(length(fg.xyz), u.wave_eps.w);
    let d_sheet = abs(fg.w) / g_mag - u.up_wall.w;
    let skin = u.bbox_min_skin.w;
    var material = d_sheet;
    if (skin > 0.0) {
        material = min(d_sheet, -domain - skin);
    }
    return max(domain, material);
}

fn eval_march(p: vec3<f32>) -> vec2<f32> {
    let domain = eval_domain(p);
    let fg = eval_tpms_field_and_grad(p);
    let g_mag = max(length(fg.xyz), u.wave_eps.w);
    let half_wall = u.up_wall.w;
    let d_sheet = abs(fg.w) / g_mag - half_wall;

    let l_max = lipschitz_factor(u.dims_flags.z) * length(u.wave_eps.xyz);
    let d_lip = abs(fg.w) / max(l_max, u.wave_eps.w) - half_wall;

    let step_factor = u.bbox_max_step.w;
    var step_sheet = step_factor * d_sheet;
    if (d_lip > 0.0) {
        step_sheet = min(step_sheet, 0.85 * d_lip);
    }

    var d_exact = d_sheet;
    var step_material = step_sheet;
    let skin = u.bbox_min_skin.w;
    if (skin > 0.0) {
        let d_skin = -domain - skin;
        d_exact = min(d_sheet, d_skin);
        step_material = min(step_sheet, step_factor * d_skin);
    }

    return vec2<f32>(max(domain, d_exact), max(domain * 0.9, step_material));
}

fn calc_normal(p: vec3<f32>, eps: f32) -> vec3<f32> {
    let h = max(eps * 1.5, 1e-4);
    let k0 = vec3<f32>( 1.0, -1.0, -1.0);
    let k1 = vec3<f32>(-1.0, -1.0,  1.0);
    let k2 = vec3<f32>(-1.0,  1.0, -1.0);
    let k3 = vec3<f32>( 1.0,  1.0,  1.0);
    let n = k0 * eval_sdf(p + k0 * h)
          + k1 * eval_sdf(p + k1 * h)
          + k2 * eval_sdf(p + k2 * h)
          + k3 * eval_sdf(p + k3 * h);
    let len = length(n);
    if (len < 1e-8) {
        return vec3<f32>(0.0, 0.0, 1.0);
    }
    return n / len;
}

fn intersect_aabb(ro: vec3<f32>, rd: vec3<f32>, bmin: vec3<f32>, bmax: vec3<f32>) -> vec2<f32> {
    var t0 = 0.0;
    var t1 = 1e30;
    for (var i = 0u; i < 3u; i = i + 1u) {
        let d = rd[i];
        if (abs(d) < 1e-8) {
            if (ro[i] < bmin[i] || ro[i] > bmax[i]) {
                return vec2<f32>(1.0, -1.0);
            }
        } else {
            let inv = 1.0 / d;
            var ta = (bmin[i] - ro[i]) * inv;
            var tb = (bmax[i] - ro[i]) * inv;
            if (ta > tb) {
                let tmp = ta;
                ta = tb;
                tb = tmp;
            }
            t0 = max(t0, ta);
            t1 = min(t1, tb);
            if (t0 > t1) {
                return vec2<f32>(1.0, -1.0);
            }
        }
    }
    return vec2<f32>(t0, t1);
}

fn pack_rgba8(rgb: vec3<f32>) -> u32 {
    let clamped = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let srgb = pow(clamped, vec3<f32>(1.0 / 2.2));
    let r = u32(clamp(srgb.x * 255.0 + 0.5, 0.0, 255.0));
    let g = u32(clamp(srgb.y * 255.0 + 0.5, 0.0, 255.0));
    let b = u32(clamp(srgb.z * 255.0 + 0.5, 0.0, 255.0));
    return r | (g << 8u) | (b << 16u) | (255u << 24u);
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let width = u.dims_flags.x;
    let height = u.dims_flags.y;
    if (gid.x >= width || gid.y >= height) {
        return;
    }

    let bg_packed = 15u | (23u << 8u) | (42u << 16u) | (255u << 24u);
    let idx = gid.y * width + gid.x;

    let ndc_x = ((f32(gid.x) + 0.5) / f32(width)) * 2.0 - 1.0;
    let ndc_y = 1.0 - ((f32(gid.y) + 0.5) / f32(height)) * 2.0;

    let half_h = u.forward_scale.w;
    let half_w = half_h * u.side_aspect.w;
    let forward = u.forward_scale.xyz;
    let side = u.side_aspect.xyz;
    let up = u.up_wall.xyz;

    var ro = u.eye_proj.xyz;
    var rd = forward;
    if (u.eye_proj.w < 0.5) {
        ro = ro + side * (ndc_x * half_w) + up * (ndc_y * half_h);
    } else {
        rd = normalize(forward + side * (ndc_x * half_w) + up * (ndc_y * half_h));
    }

    let span = intersect_aabb(ro, rd, u.bbox_min_skin.xyz, u.bbox_max_step.xyz);
    var t0 = span.x;
    var t1 = span.y;
    if (t0 > t1) {
        pixels[idx] = bg_packed;
        return;
    }

    let clip_on = (u.dims_flags.w & 2u) != 0u;
    var clip_entry = false;
    if (clip_on) {
        let cn = u.clip_plane.xyz;
        let denom = dot(rd, cn);
        let num = u.clip_plane.w - dot(ro, cn);
        if (abs(denom) < 1e-8) {
            if (num < 0.0) {
                pixels[idx] = bg_packed;
                return;
            }
        } else {
            let t_plane = num / denom;
            if (denom > 0.0) {
                t1 = min(t1, t_plane);
            } else if (t_plane > t0) {
                t0 = t_plane;
                clip_entry = true;
            }
            if (t0 > t1) {
                pixels[idx] = bg_packed;
                return;
            }
        }
    }

    let min_period = u.phase_period.w;
    let hit_eps = clamp(min_period * 0.002, 1e-5, 0.02);
    let min_step = max(hit_eps * 0.25, 1e-5);

    var t = t0;
    var hit = false;
    var hit_clip = false;

    for (var step = 0u; step < 320u; step = step + 1u) {
        if (t > t1) {
            break;
        }
        let p = ro + rd * t;
        let res = eval_march(p);
        if (res.x <= hit_eps) {
            hit = true;
            hit_clip = (step == 0u) && clip_entry;
            break;
        }
        t = t + max(res.y, min_step);
    }

    if (!hit) {
        pixels[idx] = bg_packed;
        return;
    }

    let p = ro + rd * t;
    var n = vec3<f32>(0.0);
    if (hit_clip) {
        n = normalize(u.clip_plane.xyz);
    } else {
        n = calc_normal(p, hit_eps);
    }
    if (dot(n, rd) > 0.0) {
        n = -n;
    }

    // Soft ambient occlusion (4 taps along surface normal)
    var ao = 1.0;
    for (var i = 1u; i <= 4u; i = i + 1u) {
        let s = min_period * (0.06 * f32(i * i));
        let d_ao = eval_sdf(p + n * s);
        ao = ao - clamp((s - d_ao) / max(s, 1e-4), 0.0, 1.0) * (0.22 / f32(i));
    }
    ao = clamp(ao, 0.20, 1.0);

    // Two-light studio CAD shading
    let key_dir = normalize(vec3<f32>(0.55, -0.45, 0.70));
    let fill_dir = normalize(vec3<f32>(-0.65, 0.60, 0.45));
    let view_dir = -rd;

    let diff_key = max(dot(n, key_dir), 0.0);
    let diff_fill = max(dot(n, fill_dir), 0.0);
    let half_vec = normalize(key_dir + view_dir);
    let spec = pow(max(dot(n, half_vec), 0.0), 40.0) * 0.30;

    var base_color = vec3<f32>(0.44, 0.52, 0.62);
    if (hit_clip) {
        base_color = vec3<f32>(0.85, 0.42, 0.14);
    }

    let lit = base_color * (0.16 * ao + 0.72 * diff_key * ao + 0.32 * diff_fill * vec3<f32>(0.68, 0.80, 1.0))
            + vec3<f32>(1.0, 0.97, 0.92) * (spec * ao);

    pixels[idx] = pack_rgba8(lit);
}
"#;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "wgpu-renderer", derive(bytemuck::Pod, bytemuck::Zeroable))]
struct TpmsUniforms {
    eye_proj: [f32; 4],
    forward_scale: [f32; 4],
    side_aspect: [f32; 4],
    up_wall: [f32; 4],
    bbox_min_skin: [f32; 4],
    bbox_max_step: [f32; 4],
    wave_eps: [f32; 4],
    phase_period: [f32; 4],
    clip_plane: [f32; 4],
    dims_flags: [u32; 4],
}

impl TpmsUniforms {
    fn from_inputs(spec: &TpmsRenderSpec, camera: &Camera, width: u32, height: u32) -> Self {
        let eye = camera.eye_mm();
        let eye_rel = [
            (eye[0] - camera.target_mm[0]) as f32,
            (eye[1] - camera.target_mm[1]) as f32,
            (eye[2] - camera.target_mm[2]) as f32,
        ];

        let to_target = [
            camera.target_mm[0] - eye[0],
            camera.target_mm[1] - eye[1],
            camera.target_mm[2] - eye[2],
        ];
        let to_len = norm3_f64(to_target);
        let forward_f64 = if to_len > 1e-12 {
            [
                to_target[0] / to_len,
                to_target[1] / to_len,
                to_target[2] / to_len,
            ]
        } else {
            let yaw = camera.yaw_deg.to_radians();
            let pitch = camera.pitch_deg.to_radians();
            let flat = pitch.cos();
            [-yaw.sin() * flat, yaw.cos() * flat, -pitch.sin()]
        };

        let world_up = if forward_f64[2].abs() > 0.95 {
            [0.0, 1.0, 0.0]
        } else {
            [0.0, 0.0, 1.0]
        };
        let side_f64 = normalize3_f64(cross3_f64(forward_f64, world_up));
        let lifted_f64 = cross3_f64(side_f64, forward_f64);

        let (proj_flag, scale) = match camera.projection {
            ProjectionMode::Orthographic => (0.0_f32, (0.5 * camera.ortho_height_mm.max(1e-6)) as f32),
            ProjectionMode::Perspective => (
                1.0_f32,
                (0.5 * camera.fov_y_deg.clamp(1.0, 175.0).to_radians()).tan() as f32,
            ),
        };
        let aspect = (f64::from(width) / f64::from(height)) as f32;

        let bbox_min_rel = [
            (spec.bbox_min_mm[0] - camera.target_mm[0]) as f32,
            (spec.bbox_min_mm[1] - camera.target_mm[1]) as f32,
            (spec.bbox_min_mm[2] - camera.target_mm[2]) as f32,
        ];
        let bbox_max_rel = [
            (spec.bbox_max_mm[0] - camera.target_mm[0]) as f32,
            (spec.bbox_max_mm[1] - camera.target_mm[1]) as f32,
            (spec.bbox_max_mm[2] - camera.target_mm[2]) as f32,
        ];

        let wave_numbers = [
            (TAU / spec.period_mm[0]) as f32,
            (TAU / spec.period_mm[1]) as f32,
            (TAU / spec.period_mm[2]) as f32,
        ];
        let min_k = wave_numbers[0].min(wave_numbers[1]).min(wave_numbers[2]);
        let min_period = spec.period_mm[0].min(spec.period_mm[1]).min(spec.period_mm[2]) as f32;

        let phase_at_target: [f32; 3] = std::array::from_fn(|axis| {
            let p = spec.period_mm[axis];
            ((camera.target_mm[axis].rem_euclid(p) / p) * TAU) as f32
        });

        let (clip_plane, clip_bit) = match spec.clip_plane {
            Some(cp) => {
                let n = normalize3_f64(cp.normal);
                let target_dot = n[0] * camera.target_mm[0]
                    + n[1] * camera.target_mm[1]
                    + n[2] * camera.target_mm[2];
                let offset_rel = (cp.offset_mm - target_dot) as f32;
                ([n[0] as f32, n[1] as f32, n[2] as f32, offset_rel], 2u32)
            }
            None => ([0.0, 0.0, 1.0, 0.0], 0u32),
        };

        let family_id = match spec.family {
            TpmsFamily::Gyroid => 0u32,
            TpmsFamily::SchwarzP => 1u32,
            TpmsFamily::Diamond => 2u32,
            TpmsFamily::Lidinoid => 3u32,
        };
        let domain_bit = match spec.domain {
            TpmsRenderDomain::Box => 0u32,
            TpmsRenderDomain::CylinderZ => 1u32,
        };

        Self {
            eye_proj: [eye_rel[0], eye_rel[1], eye_rel[2], proj_flag],
            forward_scale: [
                forward_f64[0] as f32,
                forward_f64[1] as f32,
                forward_f64[2] as f32,
                scale,
            ],
            side_aspect: [
                side_f64[0] as f32,
                side_f64[1] as f32,
                side_f64[2] as f32,
                aspect,
            ],
            up_wall: [
                lifted_f64[0] as f32,
                lifted_f64[1] as f32,
                lifted_f64[2] as f32,
                (0.5 * spec.wall_thickness_mm) as f32,
            ],
            bbox_min_skin: [
                bbox_min_rel[0],
                bbox_min_rel[1],
                bbox_min_rel[2],
                spec.skin_thickness_mm as f32,
            ],
            bbox_max_step: [bbox_max_rel[0], bbox_max_rel[1], bbox_max_rel[2], 0.55],
            wave_eps: [
                wave_numbers[0],
                wave_numbers[1],
                wave_numbers[2],
                min_k * 1e-6,
            ],
            phase_period: [
                phase_at_target[0],
                phase_at_target[1],
                phase_at_target[2],
                min_period,
            ],
            clip_plane,
            dims_flags: [width, height, family_id, domain_bit | clip_bit],
        }
    }
}

/// Multi-core CPU TPMS raymarcher matching the GPU compute shader math & camera projection.
pub fn render_tpms_cpu_raymarch(
    spec: &TpmsRenderSpec,
    camera: &Camera,
    width: u32,
    height: u32,
) -> Result<TpmsRgbaImage, String> {
    if width == 0 || height == 0 {
        return Err("render dimensions must be non-zero".into());
    }
    spec.validate()?;

    let uniforms = TpmsUniforms::from_inputs(spec, camera, width, height);
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(height as usize)
        .max(1);
    let rows_per_band = (height as usize).div_ceil(threads);
    let row_bytes = (width as usize) * 4;

    std::thread::scope(|scope| {
        for (band_idx, band_slice) in rgba.chunks_mut(rows_per_band * row_bytes).enumerate() {
            let y_start = (band_idx * rows_per_band) as u32;
            let uniforms_ref = &uniforms;
            scope.spawn(move || {
                let band_rows = (band_slice.len() / row_bytes) as u32;
                for local_y in 0..band_rows {
                    let y = y_start + local_y;
                    let row_offset = (local_y as usize) * row_bytes;
                    for x in 0..width {
                        let px = cpu_trace_pixel(uniforms_ref, x, y);
                        let p_offset = row_offset + (x as usize) * 4;
                        band_slice[p_offset..p_offset + 4].copy_from_slice(&px);
                    }
                }
            });
        }
    });

    Ok(TpmsRgbaImage {
        width,
        height,
        rgba,
    })
}

fn cpu_trace_pixel(u: &TpmsUniforms, x: u32, y: u32) -> [u8; 4] {
    const BG: [u8; 4] = [15, 23, 42, 255];

    let width = u.dims_flags[0] as f32;
    let height = u.dims_flags[1] as f32;
    let ndc_x = ((x as f32 + 0.5) / width) * 2.0 - 1.0;
    let ndc_y = 1.0 - ((y as f32 + 0.5) / height) * 2.0;

    let half_h = u.forward_scale[3];
    let half_w = half_h * u.side_aspect[3];
    let forward = [u.forward_scale[0], u.forward_scale[1], u.forward_scale[2]];
    let side = [u.side_aspect[0], u.side_aspect[1], u.side_aspect[2]];
    let up = [u.up_wall[0], u.up_wall[1], u.up_wall[2]];

    let mut ro = [u.eye_proj[0], u.eye_proj[1], u.eye_proj[2]];
    let mut rd = forward;
    if u.eye_proj[3] < 0.5 {
        ro = add3(
            ro,
            add3(scale3(side, ndc_x * half_w), scale3(up, ndc_y * half_h)),
        );
    } else {
        rd = normalize3(add3(
            forward,
            add3(scale3(side, ndc_x * half_w), scale3(up, ndc_y * half_h)),
        ));
    }

    let bmin = [
        u.bbox_min_skin[0],
        u.bbox_min_skin[1],
        u.bbox_min_skin[2],
    ];
    let bmax = [
        u.bbox_max_step[0],
        u.bbox_max_step[1],
        u.bbox_max_step[2],
    ];
    let Some((mut t0, mut t1)) = cpu_intersect_aabb(ro, rd, bmin, bmax) else {
        return BG;
    };

    let clip_on = (u.dims_flags[3] & 2) != 0;
    let mut clip_entry = false;
    if clip_on {
        let cn = [u.clip_plane[0], u.clip_plane[1], u.clip_plane[2]];
        let denom = dot3(rd, cn);
        let num = u.clip_plane[3] - dot3(ro, cn);
        if denom.abs() < 1e-8 {
            if num < 0.0 {
                return BG;
            }
        } else {
            let t_plane = num / denom;
            if denom > 0.0 {
                t1 = t1.min(t_plane);
            } else if t_plane > t0 {
                t0 = t_plane;
                clip_entry = true;
            }
            if t0 > t1 {
                return BG;
            }
        }
    }

    let min_period = u.phase_period[3];
    let hit_eps = (min_period * 0.002).clamp(1e-5, 0.02);
    let min_step = (hit_eps * 0.25).max(1e-5);

    let mut t = t0;
    let mut hit = false;
    let mut hit_clip = false;

    for step in 0..320u32 {
        if t > t1 {
            break;
        }
        let p = add3(ro, scale3(rd, t));
        let (d_exact, step_safe) = cpu_eval_march(u, p);
        if d_exact <= hit_eps {
            hit = true;
            hit_clip = step == 0 && clip_entry;
            break;
        }
        t += step_safe.max(min_step);
    }

    if !hit {
        return BG;
    }

    let p = add3(ro, scale3(rd, t));
    let mut n = if hit_clip {
        normalize3([u.clip_plane[0], u.clip_plane[1], u.clip_plane[2]])
    } else {
        cpu_calc_normal(u, p, hit_eps)
    };
    if dot3(n, rd) > 0.0 {
        n = scale3(n, -1.0);
    }

    let mut ao = 1.0_f32;
    for i in 1..=4u32 {
        let s = min_period * (0.06 * (i * i) as f32);
        let d_ao = cpu_eval_sdf(u, add3(p, scale3(n, s)));
        ao -= ((s - d_ao) / s.max(1e-4)).clamp(0.0, 1.0) * (0.22 / i as f32);
    }
    ao = ao.clamp(0.20, 1.0);

    let key_dir = normalize3([0.55, -0.45, 0.70]);
    let fill_dir = normalize3([-0.65, 0.60, 0.45]);
    let view_dir = scale3(rd, -1.0);

    let diff_key = dot3(n, key_dir).max(0.0);
    let diff_fill = dot3(n, fill_dir).max(0.0);
    let half_vec = normalize3(add3(key_dir, view_dir));
    let spec = dot3(n, half_vec).max(0.0).powf(40.0) * 0.30;

    let base_color = if hit_clip {
        [0.85_f32, 0.42, 0.14]
    } else {
        [0.44_f32, 0.52, 0.62]
    };

    let lit = [
        base_color[0] * (0.16 * ao + 0.72 * diff_key * ao + 0.32 * diff_fill * 0.68)
            + 1.0 * spec * ao,
        base_color[1] * (0.16 * ao + 0.72 * diff_key * ao + 0.32 * diff_fill * 0.80)
            + 0.97 * spec * ao,
        base_color[2] * (0.16 * ao + 0.72 * diff_key * ao + 0.32 * diff_fill * 1.0)
            + 0.92 * spec * ao,
    ];

    cpu_pack_rgba8(lit)
}

fn cpu_eval_domain(u: &TpmsUniforms, p: [f32; 3]) -> f32 {
    let bmin = u.bbox_min_skin;
    let bmax = u.bbox_max_step;
    let center = [
        0.5 * (bmin[0] + bmax[0]),
        0.5 * (bmin[1] + bmax[1]),
        0.5 * (bmin[2] + bmax[2]),
    ];
    let half_ext = [
        0.5 * (bmax[0] - bmin[0]),
        0.5 * (bmax[1] - bmin[1]),
        0.5 * (bmax[2] - bmin[2]),
    ];
    if (u.dims_flags[3] & 1) != 0 {
        let radius = half_ext[0].min(half_ext[1]);
        let dx = p[0] - center[0];
        let dy = p[1] - center[1];
        let d_xy = dx.hypot(dy) - radius;
        let d_z = (p[2] - center[2]).abs() - half_ext[2];
        let outside = d_xy.max(0.0).hypot(d_z.max(0.0));
        let inside = d_xy.max(d_z).min(0.0);
        return outside + inside;
    }
    let q = [
        (p[0] - center[0]).abs() - half_ext[0],
        (p[1] - center[1]).abs() - half_ext[1],
        (p[2] - center[2]).abs() - half_ext[2],
    ];
    let ox = q[0].max(0.0);
    let oy = q[1].max(0.0);
    let oz = q[2].max(0.0);
    let outside = (ox * ox + oy * oy + oz * oz).sqrt();
    let inside = q[0].max(q[1].max(q[2])).min(0.0);
    outside + inside
}

fn cpu_eval_tpms_field_and_grad(u: &TpmsUniforms, p: [f32; 3]) -> ([f32; 3], f32) {
    let k = [u.wave_eps[0], u.wave_eps[1], u.wave_eps[2]];
    let tau_f32 = std::f32::consts::TAU;
    let wrap = |coord: f32, ki: f32, phi0: f32| -> f32 {
        let period = tau_f32 / ki;
        let pw = coord - period * (coord / period).floor();
        pw * ki + phi0
    };
    let phase = [
        wrap(p[0], k[0], u.phase_period[0]),
        wrap(p[1], k[1], u.phase_period[1]),
        wrap(p[2], k[2], u.phase_period[2]),
    ];
    let (sx, cx) = phase[0].sin_cos();
    let (sy, cy) = phase[1].sin_cos();
    let (sz, cz) = phase[2].sin_cos();

    let (val, g) = match u.dims_flags[2] {
        0 => (
            sx * cy + sy * cz + sz * cx,
            [cx * cy - sz * sx, -sx * sy + cy * cz, -sy * sz + cz * cx],
        ),
        1 => (cx + cy + cz, [-sx, -sy, -sz]),
        2 => (
            sx * sy * sz + sx * cy * cz + cx * sy * cz + cx * cy * sz,
            [
                cx * (sy * sz + cy * cz) - sx * (sy * cz + cy * sz),
                cy * (sx * sz + cx * cz) - sy * (sx * cz + cx * sz),
                cz * (sx * sy + cx * cy) - sz * (sx * cy + cx * sy),
            ],
        ),
        _ => {
            let (s2x, c2x) = (2.0 * phase[0]).sin_cos();
            let (s2y, c2y) = (2.0 * phase[1]).sin_cos();
            let (s2z, c2z) = (2.0 * phase[2]).sin_cos();
            (
                0.5 * (s2x * cy * sz + s2y * cz * sx + s2z * cx * sy)
                    - 0.5 * (c2x * c2y + c2y * c2z + c2z * c2x)
                    + 0.15,
                [
                    c2x * cy * sz + 0.5 * s2y * cz * cx - 0.5 * s2z * sx * sy + s2x * (c2y + c2z),
                    c2y * cz * sx + 0.5 * s2z * cx * cy - 0.5 * s2x * sy * sz + s2y * (c2z + c2x),
                    c2z * cx * sy + 0.5 * s2x * cy * cz - 0.5 * s2y * sz * sx + s2z * (c2x + c2y),
                ],
            )
        }
    };

    ([g[0] * k[0], g[1] * k[1], g[2] * k[2]], val)
}

fn cpu_lipschitz_factor(family: u32) -> f32 {
    match family {
        1 => 1.0,
        3 => 3.5,
        _ => std::f32::consts::SQRT_2,
    }
}

fn cpu_eval_sdf(u: &TpmsUniforms, p: [f32; 3]) -> f32 {
    let domain = cpu_eval_domain(u, p);
    let (grad_p, val) = cpu_eval_tpms_field_and_grad(u, p);
    let g_mag = norm3(grad_p).max(u.wave_eps[3]);
    let d_sheet = val.abs() / g_mag - u.up_wall[3];
    let skin = u.bbox_min_skin[3];
    let material = if skin > 0.0 {
        d_sheet.min(-domain - skin)
    } else {
        d_sheet
    };
    domain.max(material)
}

fn cpu_eval_march(u: &TpmsUniforms, p: [f32; 3]) -> (f32, f32) {
    let domain = cpu_eval_domain(u, p);
    let (grad_p, val) = cpu_eval_tpms_field_and_grad(u, p);
    let g_mag = norm3(grad_p).max(u.wave_eps[3]);
    let half_wall = u.up_wall[3];
    let d_sheet = val.abs() / g_mag - half_wall;

    let k_norm = norm3([u.wave_eps[0], u.wave_eps[1], u.wave_eps[2]]);
    let l_max = cpu_lipschitz_factor(u.dims_flags[2]) * k_norm;
    let d_lip = val.abs() / l_max.max(u.wave_eps[3]) - half_wall;

    let step_factor = u.bbox_max_step[3];
    let mut step_sheet = step_factor * d_sheet;
    if d_lip > 0.0 {
        step_sheet = step_sheet.min(0.85 * d_lip);
    }

    let skin = u.bbox_min_skin[3];
    let (d_exact, step_material) = if skin > 0.0 {
        let d_skin = -domain - skin;
        (d_sheet.min(d_skin), step_sheet.min(step_factor * d_skin))
    } else {
        (d_sheet, step_sheet)
    };

    (domain.max(d_exact), (domain * 0.9).max(step_material))
}

fn cpu_calc_normal(u: &TpmsUniforms, p: [f32; 3], eps: f32) -> [f32; 3] {
    let h = (eps * 1.5).max(1e-4);
    let dirs = [
        [1.0_f32, -1.0, -1.0],
        [-1.0, -1.0, 1.0],
        [-1.0, 1.0, -1.0],
        [1.0, 1.0, 1.0],
    ];
    let mut sum = [0.0_f32; 3];
    for d in dirs {
        let s = cpu_eval_sdf(u, add3(p, scale3(d, h)));
        sum[0] += d[0] * s;
        sum[1] += d[1] * s;
        sum[2] += d[2] * s;
    }
    let len = norm3(sum);
    if len < 1e-8 {
        [0.0, 0.0, 1.0]
    } else {
        [sum[0] / len, sum[1] / len, sum[2] / len]
    }
}

fn cpu_intersect_aabb(
    ro: [f32; 3],
    rd: [f32; 3],
    bmin: [f32; 3],
    bmax: [f32; 3],
) -> Option<(f32, f32)> {
    let mut t0 = 0.0_f32;
    let mut t1 = 1e30_f32;
    for i in 0..3 {
        let d = rd[i];
        if d.abs() < 1e-8 {
            if ro[i] < bmin[i] || ro[i] > bmax[i] {
                return None;
            }
        } else {
            let inv = 1.0 / d;
            let mut ta = (bmin[i] - ro[i]) * inv;
            let mut tb = (bmax[i] - ro[i]) * inv;
            if ta > tb {
                std::mem::swap(&mut ta, &mut tb);
            }
            t0 = t0.max(ta);
            t1 = t1.min(tb);
            if t0 > t1 {
                return None;
            }
        }
    }
    Some((t0, t1))
}

fn cpu_pack_rgba8(rgb: [f32; 3]) -> [u8; 4] {
    let to_u8 = |c: f32| -> u8 {
        let srgb = c.clamp(0.0, 1.0).powf(1.0 / 2.2);
        (srgb * 255.0 + 0.5).clamp(0.0, 255.0) as u8
    };
    [to_u8(rgb[0]), to_u8(rgb[1]), to_u8(rgb[2]), 255]
}

fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale3(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm3(a: [f32; 3]) -> f32 {
    dot3(a, a).sqrt()
}

fn normalize3(a: [f32; 3]) -> [f32; 3] {
    let len = norm3(a);
    if len < 1e-8 {
        [0.0, 0.0, 1.0]
    } else {
        [a[0] / len, a[1] / len, a[2] / len]
    }
}

fn norm3_f64(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn cross3_f64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize3_f64(a: [f64; 3]) -> [f64; 3] {
    let len = norm3_f64(a);
    if len < 1e-12 {
        [0.0, 0.0, 1.0]
    } else {
        [a[0] / len, a[1] / len, a[2] / len]
    }
}

#[cfg(feature = "wgpu-renderer")]
#[derive(Clone)]
struct SharedTpmsGpuCore {
    adapter_name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
}

#[cfg(all(feature = "wgpu-renderer", not(target_arch = "wasm32")))]
static TPMS_CORE: std::sync::OnceLock<Option<SharedTpmsGpuCore>> = std::sync::OnceLock::new();

#[cfg(all(feature = "wgpu-renderer", not(target_arch = "wasm32")))]
impl SharedTpmsGpuCore {
    async fn init_async() -> Option<Self> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
        let adapter = match instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
            })
            .await
        {
            Some(adapter) => adapter,
            None => {
                instance
                    .request_adapter(&wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::HighPerformance,
                        compatible_surface: None,
                        force_fallback_adapter: true,
                    })
                    .await?
            }
        };

        let info = adapter.get_info();
        let adapter_name = format!("{} ({:?}, {:?})", info.name, info.device_type, info.backend);

        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("tpms-raymarch-device"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                    memory_hints: Default::default(),
                },
                None,
            )
            .await
            .ok()?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tpms-raymarch-wgsl"),
            source: wgpu::ShaderSource::Wgsl(WGSL_TPMS_RAYMARCH_SHADER.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tpms-raymarch-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tpms-raymarch-pipeline-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("tpms-raymarch-pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });

        Some(Self {
            adapter_name,
            device,
            queue,
            pipeline,
            bind_group_layout,
        })
    }
}

/// Hardware-accelerated WebGPU compute raymarcher for large implicit TPMS lattices.
#[cfg(feature = "wgpu-renderer")]
pub struct GpuTpmsRaymarcher {
    core: SharedTpmsGpuCore,
}

#[cfg(feature = "wgpu-renderer")]
impl GpuTpmsRaymarcher {
    /// Reuses a WebGPU compute pipeline using the best available GPU adapter
    /// (falling back to a software adapter only if no hardware adapter is present).
    pub fn try_new() -> Option<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let core = TPMS_CORE
                .get_or_init(|| {
                    cad_observe::with_gpu_driver_init_lock(|| {
                        pollster::block_on(SharedTpmsGpuCore::init_async())
                    })
                })
                .clone()?;
            Some(Self { core })
        }
    }

    /// Returns the human-readable name, type, and backend of the active WebGPU adapter.
    pub fn adapter_name(&self) -> &str {
        &self.core.adapter_name
    }

    /// Dispatches the WebGPU compute shader and reads back the RGBA8 image.
    pub fn render(
        &self,
        spec: &TpmsRenderSpec,
        camera: &Camera,
        width: u32,
        height: u32,
    ) -> Result<crate::gpu::RenderImage, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (spec, camera, width, height);
            return Err("synchronous GPU readback is unsupported on wasm32".into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            use std::sync::mpsc;
            use wgpu::util::DeviceExt;

            let SharedTpmsGpuCore {
                device,
                queue,
                pipeline,
                bind_group_layout,
                ..
            } = &self.core;

            if width == 0 || height == 0 {
                return Err("render dimensions must be non-zero".into());
            }
            spec.validate()?;

            let byte_len = u64::from(width)
                .checked_mul(u64::from(height))
                .and_then(|n| n.checked_mul(4))
                .ok_or_else(|| "image byte size overflow".to_string())?;

            let uniforms = TpmsUniforms::from_inputs(spec, camera, width, height);
            let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("tpms-uniforms"),
                contents: bytemuck::bytes_of(&uniforms),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });

            let output_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("tpms-output"),
                size: byte_len,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });

            let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("tpms-readback"),
                size: byte_len,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });

            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("tpms-bind-group"),
                layout: bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: output_buf.as_entire_binding(),
                    },
                ],
            });

            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("tpms-encoder"),
            });
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("tpms-compute-pass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
            }
            encoder.copy_buffer_to_buffer(&output_buf, 0, &readback_buf, 0, byte_len);
            let submission = queue.submit(Some(encoder.finish()));

            let slice = readback_buf.slice(..);
            let (tx, rx) = mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            let _ = device.poll(wgpu::Maintain::wait_for(submission));
            rx.recv()
                .map_err(|_| "GPU readback channel closed".to_string())?
                .map_err(|err| format!("GPU buffer map failed: {err}"))?;

            let mapped = slice.get_mapped_range();
            let mut rgba = Vec::with_capacity(byte_len as usize);
            #[cfg(target_endian = "little")]
            {
                rgba.extend_from_slice(&mapped[..byte_len as usize]);
            }
            #[cfg(target_endian = "big")]
            {
                for word in bytemuck::cast_slice::<u8, u32>(&mapped[..byte_len as usize]) {
                    rgba.extend_from_slice(&word.to_le_bytes());
                }
            }
            drop(mapped);
            readback_buf.unmap();

            Ok(crate::gpu::RenderImage {
                width,
                height,
                rgba,
            })
        }
    }
}
