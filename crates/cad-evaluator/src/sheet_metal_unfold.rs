//! Develop rectangular sheet-metal parts with one upward bend per selected edge.

use std::collections::{BTreeMap, BTreeSet};

use cad_ir::{
    CanonicalGraph, FlatPattern2D, FlatPatternBendLine, FlatPatternCircle, FlatPatternPolyline,
    NodeId,
};
use cad_kernel_occt::SolidShape;
use cad_mesh_io::Mesh;
use cad_stdlib::{BendAllowanceResult, compute_bend_allowance, default_k_factor, lookup_material};

use crate::brep_unfold::{BRepUnfoldOptions, recognize_and_unfold_brep};
use crate::graph_eval::SheetMetalBodyState;
use crate::graph_eval_topo::collect_consumed_node_ids;

/// SSOT flat-pattern extractor shared across CLI, Runtime/MCP, and Desktop:
/// unfolds the terminal history-based [`SheetMetalBodyState`] when available,
/// or optionally falls back to B-Rep face-graph recognition when `allow_brep_fallback` is true.
pub fn extract_terminal_flat_pattern(
    graph: &CanonicalGraph,
    states: &BTreeMap<NodeId, SheetMetalBodyState>,
    solid: &SolidShape,
    allow_brep_fallback: bool,
) -> Option<FlatPattern2D> {
    if !states.is_empty() {
        let mut consumed = BTreeSet::new();
        for node in graph.nodes.values() {
            collect_consumed_node_ids(node, &mut consumed);
        }
        let selected = graph
            .outputs
            .iter()
            .rev()
            .filter(|id| !consumed.contains(*id))
            .find_map(|id| states.get(id))
            .or_else(|| graph.outputs.iter().rev().find_map(|id| states.get(id)))
            .or_else(|| {
                states
                    .iter()
                    .find(|(id, _)| !consumed.contains(*id))
                    .map(|(_, state)| state)
            })
            .or_else(|| states.values().next_back());
        if let Some(state) = selected
            && let Ok(pattern) = unfold_sheet_metal_body(state)
        {
            return Some(pattern);
        }
    }
    if allow_brep_fallback
        && let Ok((pattern, _)) = recognize_and_unfold_brep(solid, &BRepUnfoldOptions::default())
    {
        return Some(pattern);
    }
    None
}

/// An edge of the base rectangle in the XY plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SheetMetalEdgeSide {
    NegY,
    PosX,
    PosY,
    NegX,
}

impl SheetMetalEdgeSide {
    const COUNTERCLOCKWISE: [Self; 4] = [Self::NegY, Self::PosX, Self::PosY, Self::NegX];

    fn outward(self) -> [f64; 2] {
        match self {
            Self::NegY => [0.0, -1.0],
            Self::PosX => [1.0, 0.0],
            Self::PosY => [0.0, 1.0],
            Self::NegX => [-1.0, 0.0],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SheetMetalFlangeSpec {
    pub edge: SheetMetalEdgeSide,
    /// The turn from the base plane towards +Z, strictly between 0 and 180 degrees.
    pub angle_deg: f64,
    /// Outside leg length, measured from the virtual sharp bend to the flange tip.
    pub leg_length_mm: f64,
    /// Defaults to the material's minimum inside bend radius.
    pub inner_radius_mm: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SheetMetalPartSpec {
    pub material_code: String,
    pub thickness_mm: f64,
    /// X span between outside mold lines at bent edges and cut lines at free edges.
    pub base_width_mm: f64,
    /// Y span measured the same way as the width.
    pub base_depth_mm: f64,
    pub flanges: Vec<SheetMetalFlangeSpec>,
}

/// Centerline of a developed bend strip, with its bend parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct BendLine2D {
    pub edge: SheetMetalEdgeSide,
    pub start_mm: [f64; 2],
    pub end_mm: [f64; 2],
    pub angle_deg: f64,
    pub inner_radius_mm: f64,
    pub k_factor: f64,
    pub bend_allowance_mm: f64,
    pub bend_deduction_mm: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnfoldedSheetPattern {
    pub outer_bbox_min_mm: [f64; 2],
    pub outer_bbox_max_mm: [f64; 2],
    pub flat_width_mm: f64,
    pub flat_depth_mm: f64,
    pub flat_area_mm2: f64,
    pub bend_lines: Vec<BendLine2D>,
    /// Counterclockwise outline with an implicit closing edge.
    pub outline_polygon_mm: Vec<[f64; 2]>,
    pub folded_mesh: Mesh,
}

#[derive(Clone, Copy)]
struct Bend {
    angle_deg: f64,
    inner_radius_mm: f64,
    allowance: BendAllowanceResult,
    outside_setback_mm: f64,
    straight_leg_mm: f64,
}

impl Bend {
    fn flat_extension_mm(self) -> f64 {
        self.straight_leg_mm + self.allowance.bend_allowance_mm
    }
}

fn positive(value: f64, name: &str) -> Result<(), String> {
    if value.is_finite() && value > 0.0 {
        Ok(())
    } else {
        Err(format!("{name} must be finite and positive"))
    }
}

fn minimum_radius_mm(material: &str, thickness_mm: f64) -> f64 {
    // Nominal press-brake design minima. The 5052-H32 thickness bands follow the
    // Atlas Steels bend table at 3.2 and 12 mm, with a 1T floor for thinner sheet.
    let ratio = match material {
        "AL-5052-H32" if thickness_mm >= 12.0 => 2.0,
        "AL-5052-H32" if thickness_mm >= 3.2 => 1.5,
        "SS-304" | "SS-316L" => 1.5,
        "AL-6061-T6" => 3.0,
        _ => 1.0,
    };
    thickness_mm * ratio
}

fn resolve_bend(
    flange: &SheetMetalFlangeSpec,
    thickness_mm: f64,
    min_radius_mm: f64,
    k_material: Option<&str>,
) -> Result<Bend, String> {
    positive(flange.leg_length_mm, "flange leg length")?;
    let radius = flange.inner_radius_mm.unwrap_or(min_radius_mm);
    if !radius.is_finite() || radius < min_radius_mm {
        return Err(format!(
            "{:?} inner bend radius must be finite and at least {min_radius_mm} mm",
            flange.edge
        ));
    }
    let k_factor = k_material.map_or(0.40, |material| {
        default_k_factor(material, radius / thickness_mm)
    });
    let allowance = compute_bend_allowance(thickness_mm, radius, flange.angle_deg, k_factor)
        .map_err(|error| format!("{:?}: {error}", flange.edge))?;
    let outside_setback_mm = (radius + thickness_mm) * (flange.angle_deg * 0.5).to_radians().tan();
    let straight_leg_mm = flange.leg_length_mm - outside_setback_mm;
    let rounding_tolerance = f64::EPSILON * flange.leg_length_mm;
    if straight_leg_mm < -rounding_tolerance {
        return Err(format!(
            "{:?} flange leg length must reach the bend tangent ({outside_setback_mm} mm)",
            flange.edge
        ));
    }
    Ok(Bend {
        angle_deg: flange.angle_deg,
        inner_radius_mm: radius,
        allowance,
        outside_setback_mm,
        straight_leg_mm: if straight_leg_mm > rounding_tolerance {
            straight_leg_mm
        } else {
            0.0
        },
    })
}

fn offset(point: [f64; 2], direction: [f64; 2], distance: f64) -> [f64; 2] {
    std::array::from_fn(|i| point[i] + direction[i] * distance)
}

/// Unfold a rectangular base and its edge flanges using neutral-axis bend lengths.
///
/// The virtual base rectangle starts at (0, 0). Bends trim back the base to its
/// tangent lines, and flanges span those trimmed edges, leaving open corners.
/// The folded underside of the base is at Z = 0. The folded mesh represents the
/// prescribed bends and may self-intersect when long flanges turn past 90 degrees.
pub fn unfold_sheet_metal_part(spec: &SheetMetalPartSpec) -> Result<UnfoldedSheetPattern, String> {
    positive(spec.thickness_mm, "thickness")?;
    positive(spec.base_width_mm, "base width")?;
    positive(spec.base_depth_mm, "base depth")?;

    let material = spec.material_code.trim().to_ascii_uppercase();
    let min_radius_mm = minimum_radius_mm(&material, spec.thickness_mm);
    // Map sheet grades outside the catalog to the corresponding air-bend rows.
    let k_material = match material.as_str() {
        "AL-5052-H32" | "AL-6061-T6" => Some("Al-6061-T6"),
        "AL-7075-T6" => Some("Al-7075-T6"),
        "SS-304" | "SS-316L" => Some(material.as_str()),
        "SPCC" => Some("Steel-45"),
        _ => {
            let code = spec.material_code.trim();
            lookup_material(code).is_ok().then_some(code)
        }
    };
    let mut bends = [None; 4];
    for flange in &spec.flanges {
        let bend = &mut bends[flange.edge as usize];
        if bend.is_some() {
            return Err(format!("duplicate flange on {:?} edge", flange.edge));
        }
        *bend = Some(resolve_bend(
            flange,
            spec.thickness_mm,
            min_radius_mm,
            k_material,
        )?);
    }

    let [neg_y, pos_x, pos_y, neg_x] = bends.map(|bend| bend.map_or(0.0, |b| b.outside_setback_mm));
    let [x_min, y_min] = [neg_x, neg_y];
    let [x_max, y_max] = [spec.base_width_mm - pos_x, spec.base_depth_mm - pos_y];
    let tangent_width = x_max - x_min;
    let tangent_depth = y_max - y_min;
    if tangent_width <= 0.0 || tangent_depth <= 0.0 {
        return Err("bend setbacks leave no flat base between tangents".to_string());
    }
    let base_corners = [
        [x_min, y_min],
        [x_max, y_min],
        [x_max, y_max],
        [x_min, y_max],
    ];
    let mut outline_polygon_mm = Vec::with_capacity(4 + 2 * spec.flanges.len());
    let mut bend_lines = Vec::with_capacity(spec.flanges.len());
    let mut flat_area_mm2 = tangent_width * tangent_depth;
    for edge in SheetMetalEdgeSide::COUNTERCLOCKWISE {
        let i = edge as usize;
        let start = base_corners[i];
        let end = base_corners[(i + 1) % 4];
        outline_polygon_mm.push(start);
        if let Some(bend) = bends[i] {
            let direction = edge.outward();
            let extension = bend.flat_extension_mm();
            outline_polygon_mm.push(offset(start, direction, extension));
            outline_polygon_mm.push(offset(end, direction, extension));
            let bend_center = bend.allowance.bend_allowance_mm * 0.5;
            bend_lines.push(BendLine2D {
                edge,
                start_mm: offset(start, direction, bend_center),
                end_mm: offset(end, direction, bend_center),
                angle_deg: bend.angle_deg,
                inner_radius_mm: bend.inner_radius_mm,
                k_factor: bend.allowance.k_factor,
                bend_allowance_mm: bend.allowance.bend_allowance_mm,
                bend_deduction_mm: bend.allowance.bend_deduction_mm,
            });
            flat_area_mm2 += extension * (end[0] - start[0]).hypot(end[1] - start[1]);
        }
    }

    let [neg_y, pos_x, pos_y, neg_x] = bends.map(|bend| bend.map_or(0.0, Bend::flat_extension_mm));
    let outer_bbox_min_mm = [x_min - neg_x, y_min - neg_y];
    let outer_bbox_max_mm = [x_max + pos_x, y_max + pos_y];
    let flat_width_mm = outer_bbox_max_mm[0] - outer_bbox_min_mm[0];
    let flat_depth_mm = outer_bbox_max_mm[1] - outer_bbox_min_mm[1];
    positive(flat_width_mm, "flat width")?;
    positive(flat_depth_mm, "flat depth")?;
    positive(flat_area_mm2, "flat area")?;

    let folded_mesh = build_folded_mesh(base_corners, spec.thickness_mm, bends);
    folded_mesh
        .validate_closed_manifold()
        .map_err(|error| format!("invalid folded sheet metal mesh: {error}"))?;
    Ok(UnfoldedSheetPattern {
        outer_bbox_min_mm,
        outer_bbox_max_mm,
        flat_width_mm,
        flat_depth_mm,
        flat_area_mm2,
        bend_lines,
        outline_polygon_mm,
        folded_mesh,
    })
}

fn quad(mesh: &mut Mesh, [a, b, c, d]: [u32; 4]) {
    mesh.triangles.extend([[a, b, c], [a, c, d]]);
}

fn build_folded_mesh(corners: [[f64; 2]; 4], thickness: f64, bends: [Option<Bend>; 4]) -> Mesh {
    let mut mesh = Mesh::default();
    for z in [0.0, thickness] {
        mesh.vertices.extend(corners.map(|[x, y]| [x, y, z]));
    }
    quad(&mut mesh, [0, 3, 2, 1]);
    quad(&mut mesh, [4, 5, 6, 7]);
    for edge in SheetMetalEdgeSide::COUNTERCLOCKWISE {
        let i = edge as usize;
        let next = (i + 1) % 4;
        let start = [i as u32, next as u32, next as u32 + 4, i as u32 + 4];
        if let Some(bend) = bends[i] {
            append_flange(&mut mesh, start, edge.outward(), thickness, bend);
        } else {
            quad(&mut mesh, start);
        }
    }
    mesh
}

fn append_flange(
    mesh: &mut Mesh,
    mut section: [u32; 4],
    outward: [f64; 2],
    thickness: f64,
    bend: Bend,
) {
    let seam = [section[0], section[1]].map(|index| {
        let [x, y, _] = mesh.vertices[index as usize];
        [x, y]
    });
    let angle_rad = bend.angle_deg.to_radians();
    let offsets_at = |angle: f64, leg: f64| {
        let (sin, cos) = angle.sin_cos();
        // The half-angle form retains the rise even for shallow bends.
        let rise = 2.0 * (angle * 0.5).sin().powi(2);
        let inner = bend.inner_radius_mm;
        let outer = inner + thickness;
        [
            [outer * sin + leg * cos, outer * rise + leg * sin],
            [
                inner * sin + leg * cos,
                thickness + inner * rise + leg * sin,
            ],
        ]
    };
    // Bound the angular step and include the bend's exact tangent endpoints.
    let segments = (bend.angle_deg / 5.0).ceil().max(1.0) as u32;
    for segment in 1..=segments {
        let angle = angle_rad * (f64::from(segment) / f64::from(segments));
        section = extend_section(mesh, section, seam, outward, offsets_at(angle, 0.0));
    }
    if bend.straight_leg_mm > 0.0 {
        section = extend_section(
            mesh,
            section,
            seam,
            outward,
            offsets_at(angle_rad, bend.straight_leg_mm),
        );
    }
    quad(mesh, section);
}

fn extend_section(
    mesh: &mut Mesh,
    previous: [u32; 4],
    [a, b]: [[f64; 2]; 2],
    outward: [f64; 2],
    [outer, inner]: [[f64; 2]; 2],
) -> [u32; 4] {
    let first = mesh.vertices.len() as u32;
    for (origin, [distance, z]) in [(a, outer), (b, outer), (b, inner), (a, inner)] {
        let [x, y] = offset(origin, outward, distance);
        mesh.vertices.push([x, y, z]);
    }
    let section = [first, first + 1, first + 2, first + 3];
    for i in 0..4 {
        let next = (i + 1) % 4;
        quad(
            mesh,
            [previous[i], previous[next], section[next], section[i]],
        );
    }
    section
}

/// Unfold an evaluated [`SheetMetalBodyState`] (base flange, edge flanges, curls, and holes)
/// into a pure-data 2D flat pattern.
pub fn unfold_sheet_metal_body(state: &SheetMetalBodyState) -> Result<FlatPattern2D, String> {
    positive(state.thickness_mm, "thickness")?;
    positive(state.default_bend_radius_mm, "default bend radius")?;
    if !state.k_factor.is_finite() || state.k_factor <= 0.0 || state.k_factor >= 1.0 {
        return Err("k_factor must be finite and within (0, 1)".to_owned());
    }
    if state.base_outer_loops_2d.is_empty() {
        return Err("sheet-metal body has no base outer contour".to_owned());
    }

    let mut outer_polys: Vec<Vec<[f64; 2]>> = state
        .base_outer_loops_2d
        .iter()
        .filter_map(|poly| normalize_ccw_loop(poly))
        .collect();
    if outer_polys.is_empty() {
        return Err("sheet-metal body has no valid closed base outer contour".to_owned());
    }

    let mut hole_contours: Vec<FlatPatternPolyline> = state
        .base_hole_loops_2d
        .iter()
        .filter_map(|poly| normalize_ccw_loop(poly))
        .map(|points_mm| FlatPatternPolyline {
            points_mm,
            closed: true,
            is_hole: true,
        })
        .collect();
    let mut hole_circles: Vec<FlatPatternCircle> = state.base_hole_circles_2d.clone();
    let mut bend_lines: Vec<FlatPatternBendLine> = Vec::with_capacity(state.bends.len());

    for bend in &state.bends {
        let net_extension = bend.bend_allowance_mm + bend.straight_leg_mm - bend.inward_shift_mm;
        if !net_extension.is_finite() {
            return Err(format!(
                "bend `{}` flat extension must be finite",
                bend.feature_id
            ));
        }

        bend_lines.push(FlatPatternBendLine {
            feature_id: bend.feature_id.clone(),
            start_mm: offset(
                bend.bend_line_start_2d,
                bend.outward_dir_2d,
                bend.centerline_offset_mm - bend.inward_shift_mm,
            ),
            end_mm: offset(
                bend.bend_line_end_2d,
                bend.outward_dir_2d,
                bend.centerline_offset_mm - bend.inward_shift_mm,
            ),
            bend_side: bend.bend_side,
            angle_deg: bend.angle_deg,
            inner_radius_mm: bend.inner_radius_mm,
            k_factor: bend.k_factor,
            bend_allowance_mm: bend.bend_allowance_mm,
            bend_deduction_mm: bend.bend_deduction_mm,
            is_curl: bend.is_curl,
        });

        if let Some(custom_uv) = &bend.custom_profile_uv {
            if !splice_custom_flange_into_outer_polys(
                &mut outer_polys,
                bend.bend_line_start_2d,
                bend.bend_line_end_2d,
                bend.outward_dir_2d,
                bend.bend_allowance_mm - bend.inward_shift_mm,
                bend.outside_setback_mm,
                custom_uv,
            ) {
                let plate_polys = map_custom_uv_to_flat_polys(
                    bend.bend_line_start_2d,
                    bend.bend_line_end_2d,
                    bend.outward_dir_2d,
                    bend.bend_allowance_mm - bend.inward_shift_mm,
                    bend.outside_setback_mm,
                    custom_uv,
                );
                outer_polys.extend(plate_polys);
            }
        } else if net_extension.abs() > 1e-6 {
            if !splice_flange_into_outer_polys(
                &mut outer_polys,
                bend.bend_line_start_2d,
                bend.bend_line_end_2d,
                bend.outward_dir_2d,
                net_extension,
            ) && net_extension > 0.0
            {
                let strip = [
                    bend.bend_line_start_2d,
                    bend.bend_line_end_2d,
                    offset(bend.bend_line_end_2d, bend.outward_dir_2d, net_extension),
                    offset(bend.bend_line_start_2d, bend.outward_dir_2d, net_extension),
                ];
                if let Some(ccw) = normalize_ccw_loop(&strip) {
                    outer_polys.push(ccw);
                }
            }
        }

        let edge_dx = bend.bend_line_end_2d[0] - bend.bend_line_start_2d[0];
        let edge_dy = bend.bend_line_end_2d[1] - bend.bend_line_start_2d[1];
        let edge_len = edge_dx.hypot(edge_dy);
        if edge_len > 1e-9 {
            let edge_dir = [edge_dx / edge_len, edge_dy / edge_len];
            for hole in &bend.holes {
                let along = offset(bend.bend_line_start_2d, edge_dir, hole.u_along_edge_mm);
                let center = offset(
                    along,
                    bend.outward_dir_2d,
                    hole.v_flat_from_tangent_mm - bend.inward_shift_mm,
                );
                if let Some(slot_len) = hole.slot_length_mm
                    && slot_len > hole.diameter_mm + 1e-6
                {
                    let axis_2d = if hole.slot_axis_along_edge {
                        edge_dir
                    } else {
                        bend.outward_dir_2d
                    };
                    hole_contours.push(FlatPatternPolyline {
                        points_mm: sample_obround_2d(center, axis_2d, slot_len, hole.diameter_mm),
                        closed: true,
                        is_hole: true,
                    });
                } else {
                    hole_circles.push(FlatPatternCircle {
                        center_mm: center,
                        radius_mm: 0.5 * hole.diameter_mm,
                        feature_id: bend.feature_id.clone(),
                    });
                }
            }
        }
    }

    let mut bbox_min_mm = [f64::INFINITY; 2];
    let mut bbox_max_mm = [f64::NEG_INFINITY; 2];
    for poly in &outer_polys {
        for p in poly {
            bbox_min_mm[0] = bbox_min_mm[0].min(p[0]);
            bbox_min_mm[1] = bbox_min_mm[1].min(p[1]);
            bbox_max_mm[0] = bbox_max_mm[0].max(p[0]);
            bbox_max_mm[1] = bbox_max_mm[1].max(p[1]);
        }
    }
    let flat_width_mm = bbox_max_mm[0] - bbox_min_mm[0];
    let flat_height_mm = bbox_max_mm[1] - bbox_min_mm[1];
    positive(flat_width_mm, "flat width")?;
    positive(flat_height_mm, "flat height")?;

    let outer_area: f64 = outer_polys.iter().map(|p| signed_area_2d(p).abs()).sum();
    let hole_poly_area: f64 = hole_contours
        .iter()
        .map(|h| signed_area_2d(&h.points_mm).abs())
        .sum();
    let hole_circle_area: f64 = hole_circles
        .iter()
        .map(|c| std::f64::consts::PI * c.radius_mm * c.radius_mm)
        .sum();
    let flat_area_mm2 = (outer_area - hole_poly_area - hole_circle_area).max(0.0);
    positive(flat_area_mm2, "flat area")?;

    let outer_contours = outer_polys
        .into_iter()
        .map(|points_mm| FlatPatternPolyline {
            points_mm,
            closed: true,
            is_hole: false,
        })
        .collect();

    Ok(FlatPattern2D {
        thickness_mm: state.thickness_mm,
        default_bend_radius_mm: state.default_bend_radius_mm,
        k_factor: state.k_factor,
        bbox_min_mm,
        bbox_max_mm,
        flat_width_mm,
        flat_height_mm,
        flat_area_mm2,
        outer_contours,
        hole_contours,
        hole_circles,
        bend_lines,
    })
}

fn normalize_ccw_loop(poly: &[[f64; 2]]) -> Option<Vec<[f64; 2]>> {
    let mut pts = poly.to_vec();
    if pts.len() >= 3
        && let (Some(first), Some(last)) = (pts.first(), pts.last())
        && (first[0] - last[0]).hypot(first[1] - last[1]) <= 1e-9
    {
        pts.pop();
    }
    if pts.len() < 3 {
        return None;
    }
    if signed_area_2d(&pts) < 0.0 {
        pts.reverse();
    }
    Some(pts)
}

pub(crate) fn signed_area_2d(poly: &[[f64; 2]]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let j = (i + 1) % poly.len();
        sum += poly[i][0] * poly[j][1] - poly[j][0] * poly[i][1];
    }
    0.5 * sum
}

fn splice_flange_into_outer_polys(
    outer_polys: &mut [Vec<[f64; 2]>],
    a: [f64; 2],
    b: [f64; 2],
    outward: [f64; 2],
    extension: f64,
) -> bool {
    const TOL: f64 = 1e-2;
    for poly in outer_polys.iter_mut() {
        let n = poly.len();
        for i in 0..n {
            let p0 = poly[i];
            let p1 = poly[(i + 1) % n];
            let dx = p1[0] - p0[0];
            let dy = p1[1] - p0[1];
            let seg_len = dx.hypot(dy);
            if seg_len <= 1e-6 {
                continue;
            }
            let dir = [dx / seg_len, dy / seg_len];
            let edge_out = [dir[1], -dir[0]];
            if outward[0] * edge_out[0] + outward[1] * edge_out[1] < 0.9 {
                continue;
            }
            let dist_a = ((a[0] - p0[0]) * edge_out[0] + (a[1] - p0[1]) * edge_out[1]).abs();
            let dist_b = ((b[0] - p0[0]) * edge_out[0] + (b[1] - p0[1]) * edge_out[1]).abs();
            if dist_a > TOL || dist_b > TOL {
                continue;
            }
            let ta = (a[0] - p0[0]) * dir[0] + (a[1] - p0[1]) * dir[1];
            let tb = (b[0] - p0[0]) * dir[0] + (b[1] - p0[1]) * dir[1];
            let t_min = ta.min(tb);
            let t_max = ta.max(tb);
            if t_min < -TOL || t_max > seg_len + TOL {
                continue;
            }
            let (s0, s1) = if ta <= tb { (a, b) } else { (b, a) };
            let mut insert = Vec::with_capacity(4);
            if (s0[0] - p0[0]).hypot(s0[1] - p0[1]) > 1e-3 {
                insert.push(s0);
            }
            insert.push(offset(s0, outward, extension));
            insert.push(offset(s1, outward, extension));
            if (s1[0] - p1[0]).hypot(s1[1] - p1[1]) > 1e-3 {
                insert.push(s1);
            }
            let insert_pos = i + 1;
            poly.splice(insert_pos..insert_pos, insert);
            return true;
        }
    }
    false
}

fn clip_uv_min_v(poly: &[[f64; 2]], min_v: f64) -> Vec<[f64; 2]> {
    if poly.is_empty() {
        return Vec::new();
    }
    let mut output = poly.to_vec();
    let inside = |p: [f64; 2]| p[1] >= min_v - 1e-9;
    let intersect = |a: [f64; 2], b: [f64; 2]| {
        let dv = b[1] - a[1];
        if dv.abs() <= 1e-12 {
            [a[0], min_v]
        } else {
            let t = ((min_v - a[1]) / dv).clamp(0.0, 1.0);
            [a[0] + t * (b[0] - a[0]), min_v]
        }
    };
    let input = std::mem::take(&mut output);
    for i in 0..input.len() {
        let prev = input[(i + input.len() - 1) % input.len()];
        let curr = input[i];
        match (inside(prev), inside(curr)) {
            (true, true) => output.push(curr),
            (false, true) => {
                output.push(intersect(prev, curr));
                output.push(curr);
            }
            (true, false) => output.push(intersect(prev, curr)),
            (false, false) => {}
        }
    }
    output
}

fn map_uv_point(
    bend_start_2d: [f64; 2],
    edge_dir: [f64; 2],
    outward: [f64; 2],
    flat_seam_offset: f64,
    outside_setback: f64,
    uv: [f64; 2],
) -> [f64; 2] {
    let along = offset(bend_start_2d, edge_dir, uv[0]);
    offset(along, outward, flat_seam_offset + (uv[1] - outside_setback))
}

fn map_custom_uv_to_flat_polys(
    bend_start_2d: [f64; 2],
    bend_end_2d: [f64; 2],
    outward: [f64; 2],
    flat_seam_offset: f64,
    outside_setback: f64,
    custom_uv: &[[f64; 2]],
) -> Vec<Vec<[f64; 2]>> {
    let dx = bend_end_2d[0] - bend_start_2d[0];
    let dy = bend_end_2d[1] - bend_start_2d[1];
    let span = dx.hypot(dy);
    if span <= 1e-6 {
        return Vec::new();
    }
    let edge_dir = [dx / span, dy / span];
    let clipped = clip_uv_min_v(custom_uv, outside_setback);
    let mapped: Vec<[f64; 2]> = clipped
        .into_iter()
        .map(|uv| {
            map_uv_point(
                bend_start_2d,
                edge_dir,
                outward,
                flat_seam_offset,
                outside_setback,
                uv,
            )
        })
        .collect();
    normalize_ccw_loop(&mapped).into_iter().collect()
}

fn splice_custom_flange_into_outer_polys(
    outer_polys: &mut [Vec<[f64; 2]>],
    a: [f64; 2],
    b: [f64; 2],
    outward: [f64; 2],
    flat_seam_offset: f64,
    outside_setback: f64,
    custom_uv: &[[f64; 2]],
) -> bool {
    const TOL: f64 = 1e-2;
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let span = abx.hypot(aby);
    if span <= 1e-6 {
        return false;
    }
    let bend_dir = [abx / span, aby / span];
    let Some(clipped_ccw) = normalize_ccw_loop(&clip_uv_min_v(custom_uv, outside_setback)) else {
        return false;
    };

    for poly in outer_polys.iter_mut() {
        let n = poly.len();
        for i in 0..n {
            let p0 = poly[i];
            let p1 = poly[(i + 1) % n];
            let dx = p1[0] - p0[0];
            let dy = p1[1] - p0[1];
            let seg_len = dx.hypot(dy);
            if seg_len <= 1e-6 {
                continue;
            }
            let dir = [dx / seg_len, dy / seg_len];
            let edge_out = [dir[1], -dir[0]];
            if outward[0] * edge_out[0] + outward[1] * edge_out[1] < 0.9 {
                continue;
            }
            let dist_a = ((a[0] - p0[0]) * edge_out[0] + (a[1] - p0[1]) * edge_out[1]).abs();
            let dist_b = ((b[0] - p0[0]) * edge_out[0] + (b[1] - p0[1]) * edge_out[1]).abs();
            if dist_a > TOL || dist_b > TOL {
                continue;
            }
            let ta = (a[0] - p0[0]) * dir[0] + (a[1] - p0[1]) * dir[1];
            let tb = (b[0] - p0[0]) * dir[0] + (b[1] - p0[1]) * dir[1];
            if ta.min(tb) < -TOL || ta.max(tb) > seg_len + TOL {
                continue;
            }

            // Walk perimeter of `clipped_ccw` from start_uv to end_uv along the wing side.
            let forward = ta <= tb;
            let s0_2d = if forward { a } else { b };
            let s1_2d = if forward { b } else { a };
            let s0_u = if forward { 0.0 } else { span };
            let s1_u = if forward { span } else { 0.0 };

            let seam_pts: Vec<(usize, f64)> = clipped_ccw
                .iter()
                .enumerate()
                .filter(|(_, p)| (p[1] - outside_setback).abs() <= 1e-4)
                .map(|(idx, p)| (idx, p[0]))
                .collect();
            if seam_pts.len() < 2 {
                return false;
            }

            // Determine walk orientation so the perimeter steps off v = outside_setback into v > outside_setback.
            let m = clipped_ccw.len();
            let start_idx = seam_pts
                .iter()
                .min_by(|(_, u0), (_, u1)| (*u0 - s0_u).abs().total_cmp(&(*u1 - s0_u).abs()))
                .map(|(idx, _)| *idx)
                .unwrap_or(0);
            let next_pt = clipped_ccw[(start_idx + 1) % m];
            let step_forward = next_pt[1] > outside_setback + 1e-4;

            let mut chain: Vec<[f64; 2]> = Vec::with_capacity(m + 4);
            if (s0_2d[0] - p0[0]).hypot(s0_2d[1] - p0[1]) > 1e-3 {
                chain.push(s0_2d);
            }
            chain.push(map_uv_point(
                a,
                bend_dir,
                outward,
                flat_seam_offset,
                outside_setback,
                [s0_u, outside_setback],
            ));
            if (clipped_ccw[start_idx][0] - s0_u).abs() > 1e-4 {
                chain.push(map_uv_point(
                    a,
                    bend_dir,
                    outward,
                    flat_seam_offset,
                    outside_setback,
                    clipped_ccw[start_idx],
                ));
            }

            for step in 1..m {
                let idx = if step_forward {
                    (start_idx + step) % m
                } else {
                    (start_idx + m - step) % m
                };
                let pt = clipped_ccw[idx];
                if (pt[1] - outside_setback).abs() <= 1e-4 && (pt[0] - s1_u).abs() <= 1e-4 {
                    break;
                }
                if (pt[1] - outside_setback).abs() <= 1e-4 && (pt[0] - s0_u).abs() <= 1e-4 {
                    continue;
                }
                chain.push(map_uv_point(
                    a,
                    bend_dir,
                    outward,
                    flat_seam_offset,
                    outside_setback,
                    pt,
                ));
            }
            chain.push(map_uv_point(
                a,
                bend_dir,
                outward,
                flat_seam_offset,
                outside_setback,
                [s1_u, outside_setback],
            ));
            if (s1_2d[0] - p1[0]).hypot(s1_2d[1] - p1[1]) > 1e-3 {
                chain.push(s1_2d);
            }

            let insert_pos = i + 1;
            poly.splice(insert_pos..insert_pos, chain);
            return true;
        }
    }
    false
}

fn sample_obround_2d(
    center: [f64; 2],
    axis_dir: [f64; 2],
    slot_length: f64,
    diameter: f64,
) -> Vec<[f64; 2]> {
    let radius = 0.5 * diameter;
    let half_flat = 0.5 * (slot_length - diameter);
    let perp = [-axis_dir[1], axis_dir[0]];
    let mut pts = Vec::with_capacity(32);
    let c_pos = offset(center, axis_dir, half_flat);
    let c_neg = offset(center, axis_dir, -half_flat);
    for k in 0..=16 {
        let ang = -std::f64::consts::FRAC_PI_2 + std::f64::consts::PI * (k as f64 / 16.0);
        let (s, c) = ang.sin_cos();
        pts.push([
            c_pos[0] + radius * (c * axis_dir[0] + s * perp[0]),
            c_pos[1] + radius * (c * axis_dir[1] + s * perp[1]),
        ]);
    }
    for k in 0..=16 {
        let ang = std::f64::consts::FRAC_PI_2 + std::f64::consts::PI * (k as f64 / 16.0);
        let (s, c) = ang.sin_cos();
        pts.push([
            c_neg[0] + radius * (c * axis_dir[0] + s * perp[0]),
            c_neg[1] + radius * (c * axis_dir[1] + s * perp[1]),
        ]);
    }
    pts
}
