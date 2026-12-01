//! Portable WebGPU compute kernels. Storage records have 16-byte strides or
//! multiples thereof. Bind each page at no more than 128 MiB, and use the
//! same ROI-relative millimeter coordinates for all pages in a job.
//! [`crate::LbvhTree::gpu_nodes`] exports the shared node layout.

/// Double-float primitives to prepend to a WGSL shader. Inputs should be
/// finite and intermediate results should stay in the normal `f32` range
/// (WebGPU implementations may flush subnormal values to zero).
///
/// `hi` is the leading component and `lo` the residual. The EFT primitives
/// operate on significand bits so GPU reassociation or non-fused `fma` cannot
/// erase the residual. Use ROI-relative coordinates.
pub const DF32_WGSL_LIB: &str = r#"
struct Df32 {
    hi: f32,
    lo: f32,
};

struct Df32Vec3 {
    x: Df32,
    y: Df32,
    z: Df32,
};

// Round addition explicitly: GPU compilers can reassociate native float
// operations, which erases the residual in TwoSum. Three low bits hold
// guard, round and sticky; a large exponent gap cannot affect the result.
fn df32_round_add(a: f32, b: f32) -> f32 {
    let a_bits = bitcast<u32>(a);
    let b_bits = bitcast<u32>(b);
    let a_abs = a_bits & 0x7fffffffu;
    let b_abs = b_bits & 0x7fffffffu;
    let big = select(a_bits, b_bits, b_abs > a_abs);
    let small = select(b_bits, a_bits, b_abs > a_abs);
    let sign = big & 0x80000000u;
    var exponent = i32((big >> 23u) & 255u);
    let small_exponent = i32((small >> 23u) & 255u);
    let gap = u32(exponent - small_exponent);
    if (small_exponent == 0 || gap > 25u) {
        return bitcast<f32>(big);
    }
    let big_mantissa = ((big & 0x7fffffu) | 0x800000u) << 3u;
    let small_mantissa = ((small & 0x7fffffu) | 0x800000u) << 3u;
    let sticky_mask = (1u << gap) - 1u;
    let aligned = (small_mantissa >> gap) | u32((small_mantissa & sticky_mask) != 0u);
    var mantissa = select(big_mantissa + aligned, big_mantissa - aligned, (big ^ small) >> 31u != 0u);
    if (mantissa == 0u) {
        return 0.0;
    }
    if (mantissa >= 0x8000000u) {
        mantissa = (mantissa >> 1u) | (mantissa & 1u);
        exponent += 1;
    } else {
        let shift = 26u - firstLeadingBit(mantissa);
        mantissa <<= shift;
        exponent -= i32(shift);
    }
    let rounded = (mantissa + 3u + ((mantissa >> 3u) & 1u)) >> 3u;
    if (exponent <= 0) {
        return 0.0;
    }
    return bitcast<f32>(sign | min((u32(exponent - 1) << 23u) + rounded, 0x7f800000u));
}

fn df32_two_sum(a: f32, b: f32) -> Df32 {
    let s = df32_round_add(a, b);
    let b_virtual = df32_round_add(s, -a);
    let a_virtual = df32_round_add(s, -b_virtual);
    return Df32(s, df32_round_add(df32_round_add(a, -a_virtual), df32_round_add(b, -b_virtual)));
}

fn df32_two_prod(a: f32, b: f32) -> Df32 {
    let a_bits = bitcast<u32>(a);
    let b_bits = bitcast<u32>(b);
    let a_exp = i32((a_bits >> 23u) & 255u);
    let b_exp = i32((b_bits >> 23u) & 255u);
    if (a_exp == 0 || b_exp == 0) {
        return Df32(0.0, 0.0);
    }
    // Multiply two 24-bit significands exactly using 12-bit partial products.
    let ah = ((a_bits & 0x7fffffu) | 0x800000u) >> 12u;
    let bh = ((b_bits & 0x7fffffu) | 0x800000u) >> 12u;
    let al = a_bits & 0xfffu;
    let bl = b_bits & 0xfffu;
    let cross_terms = ah * bl + al * bh + ((al * bl) >> 12u);
    let high = ah * bh + (cross_terms >> 12u);
    let low = ((cross_terms & 0xfffu) << 12u) | ((al * bl) & 0xfffu);
    let narrow = high < 0x800000u;
    let mantissa = select(high, (high << 1u) | (low >> 23u), narrow);
    let residual_bits = select(low, low & 0x7fffffu, narrow);
    let half = select(0x800000u, 0x400000u, narrow);
    let round_up = residual_bits > half || (residual_bits == half && (mantissa & 1u) != 0u);
    let residual = i32(residual_bits) - select(0, i32(half << 1u), round_up);
    let sign = select(1.0, -1.0, (a_bits ^ b_bits) >> 31u != 0u);
    let scale_exp = a_exp + b_exp - 300;
    let high_exp = scale_exp + select(24, 23, narrow);
    return Df32(sign * ldexp(f32(mantissa + u32(round_up)), high_exp), sign * ldexp(f32(residual), scale_exp));
}

fn df32_add(a: Df32, b: Df32) -> Df32 {
    let s = df32_two_sum(a.hi, b.hi);
    let t = df32_two_sum(a.lo, b.lo);
    let u = df32_two_sum(s.hi, df32_round_add(s.lo, t.hi));
    return df32_two_sum(u.hi, df32_round_add(u.lo, t.lo));
}

fn df32_sub(a: Df32, b: Df32) -> Df32 {
    return df32_add(a, Df32(-b.hi, -b.lo));
}

fn df32_product_tail(a: Df32, b: Df32) -> Df32 {
    let cross_terms = df32_add(df32_two_prod(a.hi, b.lo), df32_two_prod(a.lo, b.hi));
    return df32_add(cross_terms, df32_two_prod(a.lo, b.lo));
}

fn df32_mul(a: Df32, b: Df32) -> Df32 {
    return df32_add(df32_two_prod(a.hi, b.hi), df32_product_tail(a, b));
}

fn df32_fma(a: Df32, b: Df32, c: Df32) -> Df32 {
    let sum = df32_add(df32_two_prod(a.hi, b.hi), c);
    return df32_add(sum, df32_product_tail(a, b));
}

fn df32_vec3_sub(a: Df32Vec3, b: Df32Vec3) -> Df32Vec3 {
    return Df32Vec3(df32_sub(a.x, b.x), df32_sub(a.y, b.y), df32_sub(a.z, b.z));
}

fn df32_vec3_dot(a: Df32Vec3, b: Df32Vec3) -> Df32 {
    let px = df32_two_prod(a.x.hi, b.x.hi);
    let py = df32_two_prod(a.y.hi, b.y.hi);
    let pz = df32_two_prod(a.z.hi, b.z.hi);
    let tx = df32_product_tail(a.x, b.x);
    let ty = df32_product_tail(a.y, b.y);
    let tz = df32_product_tail(a.z, b.z);
    return df32_add(df32_add(df32_add(px, py), pz), df32_add(df32_add(tx, ty), tz));
}

fn df32_det(a: Df32, b: Df32, c: Df32, d: Df32) -> Df32 {
    let leading = df32_sub(df32_two_prod(a.hi, b.hi), df32_two_prod(c.hi, d.hi));
    let trailing = df32_sub(df32_product_tail(a, b), df32_product_tail(c, d));
    return df32_add(leading, trailing);
}

fn df32_vec3_cross(a: Df32Vec3, b: Df32Vec3) -> Df32Vec3 {
    return Df32Vec3(
        df32_det(a.y, b.z, a.z, b.y),
        df32_det(a.z, b.x, a.x, b.z),
        df32_det(a.x, b.y, a.y, b.x),
    );
}
"#;

/// Pipeline A broad phase. Dispatch `main` with 64 threads per workgroup.
///
/// Group 0 bindings are a 32-byte uniform, query AABBs, BVH nodes, target
/// metadata, and a candidate output page. The host builds one preorder LBVH
/// per target page and dispatches each query page against each target page,
/// including itself. A leaf's primitive index is local to the target page.
/// Each metadata vector stores `(instance_id, face_slot_id, triangle_id, 0)`;
/// triangle IDs refer to the original input across pages.
/// Include the ROI's `f32` rounding margin in the uniform's clearance.
///
/// Initialize the output header's count and overflow flag to zero. Output
/// records store `(triangle_a, triangle_b, face_a, face_b)`, ordered by
/// increasing instance IDs. Count is bounded by capacity. On overflow the
/// host subdivides the query range or target page and retries. The output is
/// conservative and can feed the CPU triangle narrow phase.
pub const LBVH_BROADPHASE_WGSL: &str = r#"
const NO_TRIANGLE: u32 = 0xffffffffu;

struct Params {
    query_start: u32,
    query_count: u32,
    node_count: u32,
    output_capacity: u32,
    clearance_mm: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

struct Query {
    lo: vec4<f32>,
    hi: vec4<f32>,
    ids: vec4<u32>,
};

// links.x is the escape index, links.y the local triangle index or NO_TRIANGLE.
// The root is at index 0 and each internal node's first child is at i + 1.
struct Node {
    lo: vec4<f32>,
    hi: vec4<f32>,
    links: vec4<u32>,
};

struct CandidatePage {
    count: atomic<u32>,
    overflow: atomic<u32>,
    _pad0: u32,
    _pad1: u32,
    pairs: array<vec4<u32>>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> queries: array<Query>;
@group(0) @binding(2) var<storage, read> nodes: array<Node>;
@group(0) @binding(3) var<storage, read> triangle_ids: array<vec4<u32>>;
@group(0) @binding(4) var<storage, read_write> output: CandidatePage;

fn write_candidate(pair: vec4<u32>) {
    let capacity = min(params.output_capacity, arrayLength(&output.pairs));
    var slot = atomicLoad(&output.count);
    loop {
        if (slot >= capacity) {
            atomicStore(&output.overflow, 1u);
            return;
        }
        let reservation = atomicCompareExchangeWeak(&output.count, slot, slot + 1u);
        if (reservation.exchanged) {
            output.pairs[slot] = pair;
            return;
        }
        slot = reservation.old_value;
    }
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let query_index = params.query_start + invocation.x;
    if (invocation.x >= params.query_count || query_index >= arrayLength(&queries)) {
        return;
    }
    let query = queries[query_index];
    let padding = vec3<f32>(max(params.clearance_mm, 0.0));
    let lo = query.lo.xyz - padding;
    let hi = query.hi.xyz + padding;
    let node_count = min(params.node_count, arrayLength(&nodes));
    var i = 0u;
    for (var step = 0u; step < node_count && i < node_count; step += 1u) {
        let node = nodes[i];
        if (!all(lo <= node.hi.xyz) || !all(node.lo.xyz <= hi)) {
            i = node.links.x;
        } else if (node.links.y == NO_TRIANGLE) {
            i += 1u;
        } else {
            if (node.links.y < arrayLength(&triangle_ids)) {
                let other = triangle_ids[node.links.y];
                if (query.ids.x < other.x) {
                    write_candidate(vec4<u32>(query.ids.z, other.z, query.ids.y, other.y));
                }
            }
            i = node.links.x;
        }
    }
}
"#;

/// Pipeline B ray traversal and per-face reduction.
///
/// For each ray page, zero binding 4 and dispatch `main` against each BVH
/// and triangle page in sequence. Every dispatch updates the same page-local
/// results, retaining the closest hit across the geometry pages. Dispatch
/// `aggregate` once per sample page after traversal. Each sample references
/// a contiguous range of rays wholly inside the bound ray page. Workgroups
/// have 64 threads in both entry points. Cap a sample page at 4,194,240 samples
/// for adapters with the default 65,535 workgroups per dispatch dimension.
///
/// Group 0 bindings are the 48-byte uniform, rays, preorder LBVH nodes,
/// triangles, mutable ray results, samples, and mutable face stats (0–6).
/// Bind only the resources used by the chosen entry point when using an
/// automatically derived pipeline layout. Bind a face page that includes
/// the dense page-local indices referenced by the samples. Initialize the
/// first two words of each face record to `u32::MAX` and the rest to zero.
///
/// Ray metadata is `(source_triangle_id, source_instance_id, mode, 0)`.
/// Modes are thickness (0), tool (1), positive pull (2), and negative pull
/// (3). Generate outward tool rays only. If tool axes are configured but a
/// sample has no outward axis, set bit 0 of its sample flags. The ray
/// result stores `(distance_bits, hit_triangle_id, hit_face_slot_id, hit)`.
/// Face stats store minimum thickness in micrometers, minimum signed draft
/// in hundredths of a degree biased by 18000, and counts of inaccessible
/// samples, undercuts, and total samples. Normals follow outward winding.
/// Prepend [`DF32_WGSL_LIB`] when compiling this kernel.
pub const RAYBEAM_DFM_WGSL: &str = r#"
const NO_TRIANGLE: u32 = 0xffffffffu;

struct Params {
    ray_count: u32,
    sample_count: u32,
    node_count: u32,
    triangle_count: u32,
    pull_dir: vec4<f32>,  // xyz: pull axis; w: use absolute draft for split-line analysis
    max_distance_mm: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

struct Node {
    lo: vec4<f32>,
    hi: vec4<f32>,
    links: vec4<u32>,
};

// Positions store two vec4s (high and low words) in ROI-local millimeters.
alias Position = array<vec4<f32>, 2>;

struct Triangle {
    a: Position,
    b: Position,
    c: Position,
    ids: vec4<u32>,  // instance_id, face_slot_id, triangle_id, padding
};

struct Ray {
    origin: Position,
    direction: vec4<f32>,
    normal: vec4<f32>,
    ids: vec4<u32>,
};

struct Sample {
    normal: vec4<f32>,
    info: vec4<u32>,  // first_ray, ray_count, dense face index, flags
};

struct FaceStats {
    min_thickness_um: atomic<u32>,
    min_draft_cdeg_bias: atomic<u32>,
    inaccessible_samples: atomic<u32>,
    undercut_samples: atomic<u32>,
    total_samples: atomic<u32>,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> rays: array<Ray>;
@group(0) @binding(2) var<storage, read> nodes: array<Node>;
@group(0) @binding(3) var<storage, read> triangles: array<Triangle>;
@group(0) @binding(4) var<storage, read_write> ray_results: array<vec4<u32>>;
@group(0) @binding(5) var<storage, read> samples: array<Sample>;
@group(0) @binding(6) var<storage, read_write> face_stats: array<FaceStats>;

fn position_delta(a: Position, b: Position) -> vec3<f32> {
    var result: vec3<f32>;
    for (var axis = 0u; axis < 3u; axis += 1u) {
        let delta = df32_sub(Df32(a[0][axis], a[1][axis]), Df32(b[0][axis], b[1][axis]));
        result[axis] = delta.hi;
    }
    return result;
}

fn ray_enters(origin: Position, direction: vec3<f32>, node: Node, limit: f32) -> bool {
    var near_t = 0.0;
    var far_t = limit;
    for (var axis = 0u; axis < 3u; axis += 1u) {
        let d = direction[axis];
        if (d == 0.0) {
            if (origin[0][axis] < node.lo[axis] || origin[0][axis] > node.hi[axis]) {
                return false;
            }
        } else {
            let t0 = df32_sub(Df32(node.lo[axis], 0.0), Df32(origin[0][axis], origin[1][axis])).hi / d;
            let t1 = df32_sub(Df32(node.hi[axis], 0.0), Df32(origin[0][axis], origin[1][axis])).hi / d;
            near_t = max(near_t, min(t0, t1));
            far_t = min(far_t, max(t0, t1));
            if (near_t > far_t) {
                return false;
            }
        }
    }
    return true;
}

fn hit_distance(from_a: vec3<f32>, direction: vec3<f32>, ab: vec3<f32>, ac: vec3<f32>) -> f32 {
    let p = cross(direction, ac);
    let determinant = dot(ab, p);
    if (determinant == 0.0) {
        return -1.0;
    }
    let u = dot(from_a, p) / determinant;
    let q = cross(from_a, ab);
    let v = dot(direction, q) / determinant;
    if (u < 0.0 || v < 0.0 || u + v > 1.0) {
        return -1.0;
    }
    return dot(ac, q) / determinant;
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let index = invocation.x;
    if (index >= min(params.ray_count, min(arrayLength(&rays), arrayLength(&ray_results)))) {
        return;
    }
    let ray = rays[index];
    if (all(ray.direction.xyz == vec3<f32>(0.0))) {
        return;
    }
    let direction = normalize(ray.direction.xyz);
    var best = ray_results[index];
    var limit = select(params.max_distance_mm, bitcast<f32>(best.x), best.w != 0u);
    let node_count = min(params.node_count, arrayLength(&nodes));
    let triangle_count = min(params.triangle_count, arrayLength(&triangles));
    var i = 0u;
    for (var step = 0u; step < node_count && i < node_count; step += 1u) {
        let node = nodes[i];
        if (!ray_enters(ray.origin, direction, node, limit)) {
            i = node.links.x;
        } else if (node.links.y == NO_TRIANGLE) {
            i += 1u;
        } else {
            if (node.links.y < triangle_count) {
                let triangle = triangles[node.links.y];
                if (triangle.ids.z != ray.ids.x && triangle.ids.x == ray.ids.y) {
                    let ab = position_delta(triangle.b, triangle.a);
                    let ac = position_delta(triangle.c, triangle.a);
                    let normal = cross(ab, ac);
                    let n_len = length(normal);
                    let r_len = length(ray.normal.xyz);
                    let is_opposite = n_len > 0.0
                        && r_len > 0.0
                        && dot(normal / n_len, ray.normal.xyz / r_len) <= -0.25;
                    if (ray.ids.z != 0u || is_opposite) {
                        let distance = hit_distance(position_delta(ray.origin, triangle.a), direction, ab, ac);
                        let closer = distance < limit || best.w == 0u || triangle.ids.z < best.y;
                        if (distance > 0.0 && distance <= limit && closer) {
                            limit = distance;
                            best = vec4<u32>(bitcast<u32>(distance), triangle.ids.z, triangle.ids.y, 1u);
                        }
                    }
                }
            }
            i = node.links.x;
        }
    }
    ray_results[index] = best;
}

@compute @workgroup_size(64)
fn aggregate(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let index = invocation.x;
    if (index >= min(params.sample_count, arrayLength(&samples))) {
        return;
    }
    let sample = samples[index];
    let face = sample.info.z;
    if (face >= arrayLength(&face_stats)) {
        return;
    }

    var tool_tested = (sample.info.w & 1u) != 0u;
    var tool_clear = false;
    var pull_positive_blocked = false;
    var pull_negative_blocked = false;
    let ray_count = min(params.ray_count, min(arrayLength(&rays), arrayLength(&ray_results)));
    for (var j = 0u; j < sample.info.y && sample.info.x + j < ray_count; j += 1u) {
        let ray_index = sample.info.x + j;
        let hit = ray_results[ray_index];
        switch rays[ray_index].ids.z {
            case 0u: {
                if (hit.w != 0u) {
                    let um = u32(min(round(bitcast<f32>(hit.x) * 1000.0), 4294967040.0));
                    atomicMin(&face_stats[face].min_thickness_um, um);
                }
            }
            case 1u: {
                tool_tested = true;
                tool_clear = tool_clear || hit.w == 0u;
            }
            case 2u: { pull_positive_blocked = pull_positive_blocked || hit.w != 0u; }
            case 3u: { pull_negative_blocked = pull_negative_blocked || hit.w != 0u; }
            default: {}
        }
    }
    if (tool_tested && !tool_clear) {
        atomicAdd(&face_stats[face].inaccessible_samples, 1u);
    }
    if (pull_positive_blocked && pull_negative_blocked) {
        atomicAdd(&face_stats[face].undercut_samples, 1u);
    }
    if (any(params.pull_dir.xyz != vec3<f32>(0.0))) {
        let cosine = dot(normalize(sample.normal.xyz), normalize(params.pull_dir.xyz));
        let signed_draft = degrees(asin(clamp(cosine, -1.0, 1.0)));
        let draft = select(signed_draft, abs(signed_draft), params.pull_dir.w != 0.0);
        atomicMin(&face_stats[face].min_draft_cdeg_bias, u32(round(draft * 100.0) + 18000.0));
    }
    atomicAdd(&face_stats[face].total_samples, 1u);
}
"#;

/// Pipeline C 3D matrix-free H8 voxel FEA PCG compute kernel.
///
/// Uses a race-free 27-point node-gather stencil (`spmv_and_pap`) where each
/// active node thread gathers stiffness contributions from its up to 8
/// incident active hexahedral voxels using the shared 24x24 `Ke` matrix.
pub const VOXEL_FEA_WGSL: &str = r#"
const NO_ELEM: u32 = 0xffffffffu;
const WORKGROUP_SIZE: u32 = 64u;

struct FeaParams {
    active_node_count: u32,
    active_voxel_count: u32,
    node_wgs: u32,
    dof_wgs: u32,
    target_r_norm_sq: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

struct PcgState {
    rz: f32,
    rz_new: f32,
    pap: f32,
    r_norm_sq: f32,
    alpha: f32,
    beta: f32,
    converged: u32,
    iter_count: u32,
    partials: array<vec4<f32>>,
};

@group(0) @binding(0) var<uniform> params: FeaParams;
@group(0) @binding(1) var<storage, read> ke: array<f32, 576>;
@group(0) @binding(2) var<storage, read> node_elems: array<u32>;
@group(0) @binding(3) var<storage, read> elem_nodes: array<u32>;
@group(0) @binding(4) var<storage, read> node_fixed: array<u32>;
@group(0) @binding(5) var<storage, read_write> vectors: array<f32>;
@group(0) @binding(6) var<storage, read_write> state: PcgState;

var<workgroup> wg_a: array<f32, 64>;
var<workgroup> wg_b: array<f32, 64>;

@compute @workgroup_size(64)
fn spmv_and_pap(
    @builtin(global_invocation_id) global_id: vec3<u32>,
    @builtin(local_invocation_id) local_id: vec3<u32>,
    @builtin(workgroup_id) wg_id: vec3<u32>,
) {
    let nid = global_id.x;
    let tid = local_id.x;
    let n_nodes = params.active_node_count;
    let n_dof = 3u * n_nodes;
    let p_off = 3u * n_dof;
    let ap_off = 4u * n_dof;
    var local_pap = 0.0;

    if (state.converged == 0u && nid < n_nodes) {
        let fixed_mask = node_fixed[nid];
        var sum = vec3<f32>(0.0, 0.0, 0.0);
        let base_ne = 8u * nid;
        for (var local_n = 0u; local_n < 8u; local_n += 1u) {
            let elem_idx = node_elems[base_ne + local_n];
            if (elem_idx == NO_ELEM) {
                continue;
            }
            let base_en = 8u * elem_idx;
            let row0 = (3u * local_n) * 24u;
            let row1 = row0 + 24u;
            let row2 = row0 + 48u;
            for (var col_n = 0u; col_n < 8u; col_n += 1u) {
                let nbr = elem_nodes[base_en + col_n];
                let nbr_fixed = node_fixed[nbr];
                let dof_b = 3u * nbr;
                let px = select(vectors[p_off + dof_b], 0.0, (nbr_fixed & 1u) != 0u);
                let py = select(vectors[p_off + dof_b + 1u], 0.0, (nbr_fixed & 2u) != 0u);
                let pz = select(vectors[p_off + dof_b + 2u], 0.0, (nbr_fixed & 4u) != 0u);
                let col_b = 3u * col_n;
                sum.x += ke[row0 + col_b] * px + ke[row0 + col_b + 1u] * py + ke[row0 + col_b + 2u] * pz;
                sum.y += ke[row1 + col_b] * px + ke[row1 + col_b + 1u] * py + ke[row1 + col_b + 2u] * pz;
                sum.z += ke[row2 + col_b] * px + ke[row2 + col_b + 1u] * py + ke[row2 + col_b + 2u] * pz;
            }
        }
        let ap_x = select(sum.x, 0.0, (fixed_mask & 1u) != 0u);
        let ap_y = select(sum.y, 0.0, (fixed_mask & 2u) != 0u);
        let ap_z = select(sum.z, 0.0, (fixed_mask & 4u) != 0u);
        let out_b = ap_off + 3u * nid;
        vectors[out_b] = ap_x;
        vectors[out_b + 1u] = ap_y;
        vectors[out_b + 2u] = ap_z;

        let p_b = p_off + 3u * nid;
        local_pap = vectors[p_b] * ap_x + vectors[p_b + 1u] * ap_y + vectors[p_b + 2u] * ap_z;
    }

    wg_a[tid] = local_pap;
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride >>= 1u) {
        if (tid < stride) {
            wg_a[tid] += wg_a[tid + stride];
        }
        workgroupBarrier();
    }
    if (tid == 0u && wg_id.x < arrayLength(&state.partials)) {
        state.partials[wg_id.x].x = wg_a[0u];
    }
}

@compute @workgroup_size(64)
fn reduce_pap(@builtin(local_invocation_id) local_id: vec3<u32>) {
    let tid = local_id.x;
    var acc = 0.0;
    if (state.converged == 0u) {
        let count = min(params.node_wgs, arrayLength(&state.partials));
        for (var i = tid; i < count; i += WORKGROUP_SIZE) {
            acc += state.partials[i].x;
        }
    }
    wg_a[tid] = acc;
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride >>= 1u) {
        if (tid < stride) {
            wg_a[tid] += wg_a[tid + stride];
        }
        workgroupBarrier();
    }
    if (tid == 0u && state.converged == 0u) {
        let pap = wg_a[0u];
        state.pap = pap;
        if (!(pap > 1.0e-30)) {
            state.converged = 2u;
        } else {
            state.alpha = state.rz / pap;
        }
    }
}

@compute @workgroup_size(64)
fn update_urz_and_reduce(
    @builtin(global_invocation_id) global_id: vec3<u32>,
    @builtin(local_invocation_id) local_id: vec3<u32>,
    @builtin(workgroup_id) wg_id: vec3<u32>,
) {
    let dof = global_id.x;
    let tid = local_id.x;
    let n_dof = 3u * params.active_node_count;
    var local_rr = 0.0;
    var local_rz = 0.0;

    if (state.converged == 0u && dof < n_dof) {
        let r_off = n_dof;
        let z_off = 2u * n_dof;
        let p_off = 3u * n_dof;
        let ap_off = 4u * n_dof;
        let inv_diag_off = 5u * n_dof;

        let alpha = state.alpha;
        let u_new = vectors[dof] + alpha * vectors[p_off + dof];
        let r_new = vectors[r_off + dof] - alpha * vectors[ap_off + dof];
        let z_new = r_new * vectors[inv_diag_off + dof];
        vectors[dof] = u_new;
        vectors[r_off + dof] = r_new;
        vectors[z_off + dof] = z_new;
        local_rr = r_new * r_new;
        local_rz = r_new * z_new;
    }

    wg_a[tid] = local_rr;
    wg_b[tid] = local_rz;
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride >>= 1u) {
        if (tid < stride) {
            wg_a[tid] += wg_a[tid + stride];
            wg_b[tid] += wg_b[tid + stride];
        }
        workgroupBarrier();
    }
    if (tid == 0u && wg_id.x < arrayLength(&state.partials)) {
        state.partials[wg_id.x].y = wg_a[0u];
        state.partials[wg_id.x].z = wg_b[0u];
    }
}

@compute @workgroup_size(64)
fn reduce_rz_and_update_p_prep(@builtin(local_invocation_id) local_id: vec3<u32>) {
    let tid = local_id.x;
    var acc_rr = 0.0;
    var acc_rz = 0.0;
    if (state.converged == 0u) {
        let count = min(params.dof_wgs, arrayLength(&state.partials));
        for (var i = tid; i < count; i += WORKGROUP_SIZE) {
            acc_rr += state.partials[i].y;
            acc_rz += state.partials[i].z;
        }
    }
    wg_a[tid] = acc_rr;
    wg_b[tid] = acc_rz;
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride >>= 1u) {
        if (tid < stride) {
            wg_a[tid] += wg_a[tid + stride];
            wg_b[tid] += wg_b[tid + stride];
        }
        workgroupBarrier();
    }
    if (tid == 0u && state.converged == 0u) {
        let rr = wg_a[0u];
        let rz_new = wg_b[0u];
        state.r_norm_sq = rr;
        state.rz_new = rz_new;
        state.iter_count += 1u;
        if (!(rr == rr) || !(rz_new == rz_new)) {
            state.converged = 2u;
        } else if (rr <= params.target_r_norm_sq) {
            state.converged = 1u;
        } else {
            let beta = select(0.0, rz_new / state.rz, abs(state.rz) > 1.0e-30);
            state.beta = beta;
            state.rz = rz_new;
        }
    }
}

@compute @workgroup_size(64)
fn update_p(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let dof = global_id.x;
    let n_dof = 3u * params.active_node_count;
    if (state.converged != 0u || dof >= n_dof) {
        return;
    }
    let z_off = 2u * n_dof;
    let p_off = 3u * n_dof;
    vectors[p_off + dof] = vectors[z_off + dof] + state.beta * vectors[p_off + dof];
}
"#;

/// Maps ordered coordinate keys to 30-bit Morton codes using host thresholds.
pub const MORTON_WGSL: &str = r#"
@group(0) @binding(0) var<uniform> params: vec4<u32>;
@group(0) @binding(1) var<storage, read> points: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read> thresholds: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read_write> codes: array<u32>;

fn quantize(bits: u32, axis: u32) -> u32 {
    if ((bits & 0x7fffffffu) > 0x7f800000u) {
        return 0u;
    }
    let key = select(bits ^ 0x80000000u, ~bits, (bits & 0x80000000u) != 0u);
    var low = 0u;
    var high = arrayLength(&thresholds);
    while (low < high) {
        let mid = low + (high - low) / 2u;
        if (key >= thresholds[mid][axis]) {
            low = mid + 1u;
        } else {
            high = mid;
        }
    }
    return low;
}

fn spread(value: u32) -> u32 {
    let a = (value | (value << 16u)) & 0x030000ffu;
    let b = (a | (a << 8u)) & 0x0300f00fu;
    let c = (b | (b << 4u)) & 0x030c30c3u;
    return (c | (c << 2u)) & 0x09249249u;
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let i = invocation.x;
    if (i < params.x) {
        let point = points[i];
        codes[i] = spread(quantize(point.x, 0u))
            | (spread(quantize(point.y, 1u)) << 1u)
            | (spread(quantize(point.z, 2u)) << 2u);
    }
}
"#;

/// Bidirectional surface deviation closest-point LBVH kernel.
///
/// Group 0 bindings:
/// - 0: `Params` uniform (`query_count`, `node_count`, `tri_count`, `_pad`)
/// - 1: `queries` storage (`vec4<f32>` ROI-local query coordinates)
/// - 2: `nodes` storage (`GpuLbvhNode` 48-byte preorder LBVH nodes)
/// - 3: `triangles` storage (`DevTriangle`: three `vec4<f32>` vertices in ROI-local coordinates)
/// - 4: `results` read_write storage (`signed_dist_bits_or_f32`, `nearest_tri_idx`, `flags`, `_pad`)
///
/// `flags & 1u != 0u` signals traversal stack overflow so the host re-evaluates in `f64`.
pub const SURFACE_DEVIATION_WGSL: &str = r#"
const NO_TRIANGLE: u32 = 0xffffffffu;
const STACK_CAP: u32 = 64u;

struct Params {
    query_count: u32,
    node_count: u32,
    tri_count: u32,
    _pad: u32,
};

struct Node {
    lo: vec4<f32>,
    hi: vec4<f32>,
    links: vec4<u32>,
};

struct DevTriangle {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
};

struct DevResult {
    signed_dist: f32,
    nearest_tri_idx: u32,
    flags: u32,
    _pad: u32,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> queries: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> nodes: array<Node>;
@group(0) @binding(3) var<storage, read> triangles: array<DevTriangle>;
@group(0) @binding(4) var<storage, read_write> results: array<DevResult>;

fn aabb_point_dist_sq(p: vec3<f32>, lo: vec3<f32>, hi: vec3<f32>) -> f32 {
    let clamped = clamp(p, lo, hi);
    let d = p - clamped;
    return dot(d, d);
}

fn closest_point_on_segment(p: vec3<f32>, a: vec3<f32>, b: vec3<f32>) -> vec3<f32> {
    let ab = b - a;
    let len_sq = dot(ab, ab);
    if (len_sq <= 1.0e-20) {
        return a;
    }
    let t = clamp(dot(p - a, ab) / len_sq, 0.0, 1.0);
    return a + ab * t;
}

fn closest_point_on_triangle(p: vec3<f32>, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>) -> vec3<f32> {
    let ab = b - a;
    let ac = c - a;
    let n = cross(ab, ac);
    if (dot(n, n) <= 1.0e-20) {
        let p0 = closest_point_on_segment(p, a, b);
        let p1 = closest_point_on_segment(p, b, c);
        let p2 = closest_point_on_segment(p, c, a);
        let d0 = dot(p - p0, p - p0);
        let d1 = dot(p - p1, p - p1);
        let d2 = dot(p - p2, p - p2);
        if (d0 <= d1 && d0 <= d2) { return p0; }
        if (d1 <= d2) { return p1; }
        return p2;
    }

    let ap = p - a;
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if (d1 <= 0.0 && d2 <= 0.0) { return a; }

    let bp = p - b;
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if (d3 >= 0.0 && d4 <= d3) { return b; }

    let vc = d1 * d4 - d3 * d2;
    let ab_denom = d1 - d3;
    if (vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 && ab_denom > 0.0) {
        return a + ab * (d1 / ab_denom);
    }

    let cp = p - c;
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if (d6 >= 0.0 && d5 <= d6) { return c; }

    let vb = d5 * d2 - d1 * d6;
    let ac_denom = d2 - d6;
    if (vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 && ac_denom > 0.0) {
        return a + ac * (d2 / ac_denom);
    }

    let va = d3 * d6 - d5 * d4;
    let bc_b = d4 - d3;
    let bc_c = d5 - d6;
    let bc_denom = bc_b + bc_c;
    if (va <= 0.0 && bc_b >= 0.0 && bc_c >= 0.0 && bc_denom > 0.0) {
        return b + (c - b) * (bc_b / bc_denom);
    }

    let denom = va + vb + vc;
    if (denom <= 1.0e-20) {
        return a;
    }
    let inv_denom = 1.0 / denom;
    return a + ab * (vb * inv_denom) + ac * (vc * inv_denom);
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let q_idx = invocation.x;
    if (q_idx >= min(params.query_count, min(arrayLength(&queries), arrayLength(&results)))) {
        return;
    }
    let node_count = min(params.node_count, arrayLength(&nodes));
    let tri_count = min(params.tri_count, arrayLength(&triangles));
    if (node_count == 0u || tri_count == 0u) {
        results[q_idx] = DevResult(0.0, NO_TRIANGLE, 1u, 0u);
        return;
    }

    let p = queries[q_idx].xyz;
    var stack_idx: array<u32, 64>;
    var stack_lb: array<f32, 64>;
    var sp: u32 = 1u;
    stack_idx[0u] = 0u;
    stack_lb[0u] = aabb_point_dist_sq(p, nodes[0u].lo.xyz, nodes[0u].hi.xyz);

    var best_dist_sq: f32 = 3.4e38;
    var best_tri_idx: u32 = NO_TRIANGLE;
    var best_closest: vec3<f32> = vec3<f32>(0.0);
    var tied_normal_sum: vec3<f32> = vec3<f32>(0.0);
    var overflow: u32 = 0u;

    while (sp > 0u) {
        sp -= 1u;
        let idx = stack_idx[sp];
        let lb = stack_lb[sp];
        let tie_tol = max(1.0e-7, best_dist_sq * 1.0e-5);
        if (lb > best_dist_sq + tie_tol) {
            continue;
        }
        let node = nodes[idx];
        if (node.links.y != NO_TRIANGLE) {
            if (node.links.y < tri_count) {
                let tri = triangles[node.links.y];
                let closest = closest_point_on_triangle(p, tri.a.xyz, tri.b.xyz, tri.c.xyz);
                let delta = p - closest;
                let d_sq = dot(delta, delta);
                let raw_n = cross(tri.b.xyz - tri.a.xyz, tri.c.xyz - tri.a.xyz);
                let n_len = length(raw_n);
                let unit_n = select(vec3<f32>(0.0), raw_n / n_len, n_len > 1.0e-12);
                let eps = max(1.0e-7, best_dist_sq * 1.0e-5);
                if (d_sq + eps < best_dist_sq) {
                    best_dist_sq = d_sq;
                    best_tri_idx = node.links.y;
                    best_closest = closest;
                    tied_normal_sum = unit_n;
                } else if (abs(d_sq - best_dist_sq) <= eps) {
                    tied_normal_sum += unit_n;
                    if (d_sq < best_dist_sq || node.links.y < best_tri_idx) {
                        best_dist_sq = d_sq;
                        best_tri_idx = node.links.y;
                        best_closest = closest;
                    }
                }
            }
        } else {
            let left_idx = idx + 1u;
            if (left_idx >= node_count) {
                continue;
            }
            let right_idx = nodes[left_idx].links.x;
            let left_lb = aabb_point_dist_sq(p, nodes[left_idx].lo.xyz, nodes[left_idx].hi.xyz);
            let has_right = right_idx < node_count;
            let right_lb = select(3.4e38, aabb_point_dist_sq(p, nodes[right_idx].lo.xyz, nodes[right_idx].hi.xyz), has_right);
            let prune_limit = best_dist_sq + max(1.0e-7, best_dist_sq * 1.0e-5);
            if (left_lb < right_lb) {
                if (has_right && right_lb <= prune_limit) {
                    if (sp < STACK_CAP) {
                        stack_idx[sp] = right_idx;
                        stack_lb[sp] = right_lb;
                        sp += 1u;
                    } else {
                        overflow = 1u;
                    }
                }
                if (left_lb <= prune_limit) {
                    if (sp < STACK_CAP) {
                        stack_idx[sp] = left_idx;
                        stack_lb[sp] = left_lb;
                        sp += 1u;
                    } else {
                        overflow = 1u;
                    }
                }
            } else {
                if (left_lb <= prune_limit) {
                    if (sp < STACK_CAP) {
                        stack_idx[sp] = left_idx;
                        stack_lb[sp] = left_lb;
                        sp += 1u;
                    } else {
                        overflow = 1u;
                    }
                }
                if (has_right && right_lb <= prune_limit) {
                    if (sp < STACK_CAP) {
                        stack_idx[sp] = right_idx;
                        stack_lb[sp] = right_lb;
                        sp += 1u;
                    } else {
                        overflow = 1u;
                    }
                }
            }
        }
    }

    if (best_tri_idx == NO_TRIANGLE) {
        results[q_idx] = DevResult(0.0, NO_TRIANGLE, 1u, 0u);
        return;
    }
    let dist = sqrt(best_dist_sq);
    let sign = select(-1.0, 1.0, dist <= 1.0e-6 || dot(p - best_closest, tied_normal_sum) >= 0.0);
    let signed_dist = select(sign * dist, 0.0, dist <= 1.0e-6);
    results[q_idx] = DevResult(signed_dist, best_tri_idx, overflow, 0u);
}
"#;
