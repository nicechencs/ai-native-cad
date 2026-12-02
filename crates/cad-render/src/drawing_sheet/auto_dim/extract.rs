//! Stage 1: Dual-track 3D semantic dimension requirement extraction.
//!
//! Track A consumes parametric `CanonicalGraph` feature specs and `PmiDocument`
//! annotations to capture design intent (fastener holes, depths, tolerances,
//! patterns, sheet-metal bend/thickness data).
//! Track B inspects the final evaluated `SolidShape` and `TopoSnapshot` directly
//! so imported STEP/B-Rep solids and boolean-modified features still receive
//! accurate, topology-bound engineering dimensions.

use std::collections::BTreeMap;

use cad_ir::{
    AssociativeDimBinding, AssociativeDimState, AutoDimDetailLevel, AutoDimPolicy,
    CanonicalGraph, DimInput, DimMeasureRule, DimOrigin, FeatureSpec, HoleDepthSpec,
    HoleProfileSpec, LayoutLock, NodeId, NodeState, PmiAnnotation3D, PmiDimKind, PmiDocument,
    PmiPayload, ToleranceSpec,
};
use cad_kernel_occt::{BBox3, BRepFace, SolidShape, SurfaceType};
use cad_math::{add3, cross3, dot3, norm3, normalize3, scale3, sub3};
use cad_topo::{CoordAxis, EntityKind, SurfaceClass, TopoEntityId, TopoRef, TopoSnapshot};

use crate::drawing_sheet::tables::{drawing_label, fill_drawing_template};

const COORD_MERGE_MM: f64 = 0.08;
const RADIUS_MERGE_MM: f64 = 0.05;
const AXIS_COS_TOL: f64 = 0.996; // ~5 degrees
const EPS: f64 = 1.0e-9;

/// Deterministic priority tiers governing view selection, pruning, and budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RequirementPriority {
    P0Pmi = 0,
    P1Envelope = 1,
    P2PrimaryFeature = 2,
    P3Position = 3,
    P4SecondaryStep = 4,
    P5BossSpan = 5,
    P6Dressup = 6,
}

/// How visibility & witness silhouette edges should be evaluated for a `LinearSpan`.
#[derive(Debug, Clone)]
pub(crate) enum LinearSpanProbe {
    /// Standard surface/point endpoints (3D PMI or explicit point-to-point spans).
    Endpoints,
    /// Overall part bounding box — always visible in any true-shape orthographic view.
    Envelope,
    /// Hole center offset or pitch; visible in the hole's circular view when its entry rim
    /// is visible (or in a section view cutting the hole).
    HolePosition {
        hole_axis: [f64; 3],
        hole_radius_mm: f64,
        hole_min_t: f64,
        hole_max_t: f64,
        hole_origin: [f64; 3],
    },
    /// External boss/shaft axial span; visible in side views along its outer silhouette wall.
    BossAxial {
        axis_dir: [f64; 3],
        radius_mm: f64,
    },
    /// Planar step face; evaluated across actual outer boundary samples of the face.
    PlanarStep {
        face_boundary_samples: Vec<[f64; 3]>,
    },
}

impl LinearSpanProbe {
    pub(crate) fn is_envelope(&self) -> bool {
        matches!(self, Self::Envelope)
    }
}

/// 3D geometric payload of one semantic dimension requirement prior to view projection.
#[derive(Debug, Clone)]
pub(crate) enum RequirementGeometry {
    LinearSpan {
        p1_3d: [f64; 3],
        p2_3d: [f64; 3],
        measure_dir: [f64; 3],
        witness_normal: Option<[f64; 3]>,
        probe: LinearSpanProbe,
        axis: Option<CoordAxis>,
    },
    Diameter {
        center_3d: [f64; 3],
        axis_dir: [f64; 3],
        radius_mm: f64,
        axial_span_mm: f64,
        is_hole: bool,
        pattern_centers_3d: Vec<[f64; 3]>,
    },
    Radius {
        center_3d: [f64; 3],
        rim_point_3d: [f64; 3],
        axis_dir: [f64; 3],
        radius_mm: f64,
    },
    Chamfer {
        anchor_3d: [f64; 3],
        face_normal: [f64; 3],
    },
    PitchCircle {
        center_3d: [f64; 3],
        axis_dir: [f64; 3],
        radius_mm: f64,
    },
}

/// One candidate 3D engineering dimension ready for view scoring and 2D layout.
#[derive(Debug, Clone)]
pub(crate) struct DimRequirement {
    pub id: String,
    pub label: String,
    pub priority: RequirementPriority,
    pub nominal: f64,
    pub nominal_text: Option<String>,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    pub tolerance: ToleranceSpec,
    pub second_line: Option<String>,
    pub binding: AssociativeDimBinding,
    pub geometry: RequirementGeometry,
    pub preferred_view_hint: Option<String>,
    pub group_key: Option<String>,
}

/// One non-dimension 3D PMI annotation (GD&T, datum, roughness, weld, balloon)
/// queued for view selection and leader routing.
#[derive(Debug, Clone)]
pub(crate) struct OverlayRequirement {
    pub id: String,
    pub anchor_3d: [f64; 3],
    pub normal_3d: [f64; 3],
    pub payload: PmiPayload,
    pub preferred_view_hint: Option<String>,
}

/// Complete Stage 1 output passed to Stage 2/3.
#[derive(Debug, Clone)]
pub(crate) struct DimRequirementSet {
    pub bbox_mm: BBox3,
    pub requirements: Vec<DimRequirement>,
    pub overlays: Vec<OverlayRequirement>,
    pub general_notes: Vec<String>,
}

/// Clustered cylindrical feature merged from split OCCT/analytic cylinder faces.
#[derive(Debug, Clone)]
struct CylinderCluster {
    axis_origin: [f64; 3],
    axis_dir: [f64; 3],
    radius_mm: f64,
    min_t: f64,
    max_t: f64,
    sweep_deg: f64,
    is_hole: bool,
    sample_rim_point: [f64; 3],
    face_indices: Vec<usize>,
    topo_refs: Vec<TopoRef>,
    entity_ids: Vec<TopoEntityId>,
    // Parametric enrichment from Track A
    feature_node_id: Option<NodeId>,
    origin: DimOrigin,
    callout_suffix: Option<String>,
    second_line: Option<String>,
    depth_rule: Option<DimMeasureRule>,
}

impl CylinderCluster {
    fn axial_span(&self) -> f64 {
        (self.max_t - self.min_t).max(0.0)
    }

    fn midpoint(&self) -> [f64; 3] {
        add3(
            self.axis_origin,
            scale3(self.axis_dir, 0.5 * (self.min_t + self.max_t)),
        )
    }

    fn end_point(&self, top: bool) -> [f64; 3] {
        let t = if top { self.max_t } else { self.min_t };
        add3(self.axis_origin, scale3(self.axis_dir, t))
    }

    fn is_full_circle(&self) -> bool {
        self.sweep_deg >= 240.0
    }
}

#[derive(Debug, Clone)]
struct ParametricHoleMeta {
    node_id: NodeId,
    origin_mm: [f64; 3],
    axis_dir: [f64; 3],
    diameter_mm: f64,
    through: bool,
    depth_mm: Option<f64>,
    counterbore_dia_mm: Option<f64>,
    counterbore_depth_mm: Option<f64>,
    countersink_dia_mm: Option<f64>,
    countersink_angle_deg: Option<f64>,
    thread_designation: Option<String>,
}

/// Extract prioritized, deduplicated 3D dimension & overlay requirements from
/// parametric graph, PMI document, solid geometry, and topology snapshot.
pub(crate) fn extract_requirements(
    graph: Option<&CanonicalGraph>,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    pmi: Option<&PmiDocument>,
    policy: &AutoDimPolicy,
    locale: Option<&str>,
) -> DimRequirementSet {
    let bbox_mm = compute_solid_bbox(solid);
    let datum_origin_mm = infer_datum_origin(bbox_mm, pmi);

    let mut requirements = Vec::new();
    let mut overlays = Vec::new();
    let mut general_notes = Vec::new();

    // 1) Extract 3D PMI requirements (P0) and general notes.
    if let Some(pmi_doc) = pmi {
        if let Some(general_tol) = &pmi_doc.general_tolerance {
            if !general_tol.trim().is_empty() {
                let template = drawing_label(
                    locale,
                    "drawing.notes.generalTolerance",
                    "General tolerance: {value}",
                );
                general_notes.push(fill_drawing_template(
                    template,
                    &[("value", general_tol.trim())],
                ));
            }
        }
        for ann in &pmi_doc.annotations {
            match &ann.payload {
                PmiPayload::Note { text } => {
                    if !text.trim().is_empty() {
                        general_notes.push(text.trim().to_owned());
                    }
                }
                PmiPayload::Dimension { .. } if policy.project_pmi => {
                    if let Some(req) = requirement_from_pmi(ann, snapshot) {
                        requirements.push(req);
                    }
                }
                PmiPayload::Datum { .. }
                | PmiPayload::Gdt { .. }
                | PmiPayload::Roughness(_)
                | PmiPayload::Weld(_)
                | PmiPayload::Balloon { .. }
                    if policy.project_pmi =>
                {
                    overlays.push(OverlayRequirement {
                        id: ann.id.clone(),
                        anchor_3d: ann.anchor.point_mm,
                        normal_3d: normalize3(ann.anchor.normal).unwrap_or([0.0, 0.0, 1.0]),
                        payload: ann.payload.clone(),
                        preferred_view_hint: ann.view_capture.clone(),
                    });
                }
                _ => {}
            }
        }
    }

    // 2) Always extract overall envelope dimensions (P1).
    let cylinders = extract_cylinders(solid, snapshot, graph);
    let is_pure_z_revolution = detect_pure_revolution(&cylinders, bbox_mm);
    extract_envelope_requirements(
        bbox_mm,
        snapshot,
        is_pure_z_revolution,
        &mut requirements,
    );

    if policy.detail_level == AutoDimDetailLevel::Envelope {
        return DimRequirementSet {
            bbox_mm,
            requirements,
            overlays,
            general_notes,
        };
    }

    // 3) Extract cylindrical features: holes, patterns, bolt circles, bosses, fillets.
    extract_cylinder_requirements(
        &cylinders,
        bbox_mm,
        datum_origin_mm,
        snapshot,
        policy,
        &mut requirements,
    );

    // 4) Extract planar steps / flanges / wall thicknesses along principal axes.
    extract_planar_step_requirements(
        solid,
        bbox_mm,
        datum_origin_mm,
        snapshot,
        policy,
        &mut requirements,
    );

    // 5) Extract chamfers (45 deg bevels / cones).
    extract_chamfer_requirements(solid, bbox_mm, snapshot, graph, policy, &mut requirements);

    // 6) Sheet-metal thickness note if present on CanonicalGraph.
    if let Some(g) = graph {
        extract_sheet_metal_notes(g, &mut general_notes, locale);
    }

    // Deterministic priority + id ordering.
    requirements.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));

    DimRequirementSet {
        bbox_mm,
        requirements,
        overlays,
        general_notes,
    }
}

pub(crate) fn compute_solid_bbox(solid: &SolidShape) -> BBox3 {
    let mut bbox = BBox3::empty();
    for face in &solid.faces {
        for chunk in face.vertices.chunks_exact(3) {
            bbox.expand_point([chunk[0], chunk[1], chunk[2]]);
        }
        for &p in &face.outer_loop {
            bbox.expand_point(p);
        }
        if let Some(top) = &face.top_loop {
            for &p in top {
                bbox.expand_point(p);
            }
        }
        for inner in &face.inner_loops {
            for &p in inner {
                bbox.expand_point(p);
            }
        }
    }
    for edge in &solid.edges {
        for chunk in edge.polyline.chunks_exact(3) {
            bbox.expand_point([chunk[0], chunk[1], chunk[2]]);
        }
    }
    if bbox.is_valid() {
        bbox
    } else {
        BBox3::default()
    }
}

fn infer_datum_origin(bbox: BBox3, pmi: Option<&PmiDocument>) -> [f64; 3] {
    let mut origin = bbox.min;
    let center = [
        0.5 * (bbox.min[0] + bbox.max[0]),
        0.5 * (bbox.min[1] + bbox.max[1]),
        0.5 * (bbox.min[2] + bbox.max[2]),
    ];
    // If part is centered symmetrically around 0 on X/Y, prefer 0 as datum for radial coordinates.
    for axis in 0..2 {
        if center[axis].abs() <= 0.1 && (bbox.max[axis] - bbox.min[axis]) > 1.0 {
            origin[axis] = bbox.min[axis];
        }
    }
    if let Some(doc) = pmi {
        for ann in &doc.annotations {
            if let PmiPayload::Datum { .. } = ann.payload {
                if let Ok(n) = normalize3(ann.anchor.normal) {
                    if n[0].abs() > AXIS_COS_TOL {
                        origin[0] = ann.anchor.point_mm[0];
                    } else if n[1].abs() > AXIS_COS_TOL {
                        origin[1] = ann.anchor.point_mm[1];
                    } else if n[2].abs() > AXIS_COS_TOL {
                        origin[2] = ann.anchor.point_mm[2];
                    }
                }
            }
        }
    }
    origin
}

fn requirement_from_pmi(
    ann: &PmiAnnotation3D,
    snapshot: Option<&TopoSnapshot>,
) -> Option<DimRequirement> {
    let PmiPayload::Dimension {
        dim_kind,
        nominal,
        unit: _,
        prefix,
        suffix,
        tolerance,
        display_text,
    } = &ann.payload
    else {
        return None;
    };
    if !nominal.is_finite() || *nominal <= 0.0 {
        return None;
    }
    let anchors = ann
        .anchor
        .topo_ref
        .clone()
        .map(|r| vec![r])
        .unwrap_or_else(|| {
            find_nearest_face_ref(snapshot, ann.anchor.point_mm, None)
                .into_iter()
                .collect()
        });
    let binding = AssociativeDimBinding {
        anchors,
        rule: DimMeasureRule::PmiProjected {
            pmi_id: ann.id.clone(),
        },
        origin: DimOrigin::ProjectedPmi,
        feature_node_id: None,
        pattern_count: None,
        layout_lock: LayoutLock::Unlocked,
        state: AssociativeDimState::Resolved,
    };
    let normal = normalize3(ann.anchor.normal).unwrap_or([0.0, 0.0, 1.0]);
    let geometry = match dim_kind {
        PmiDimKind::Diameter | PmiDimKind::HoleCallout | PmiDimKind::Thread => {
            RequirementGeometry::Diameter {
                center_3d: ann.anchor.point_mm,
                axis_dir: normal,
                radius_mm: nominal * 0.5,
                axial_span_mm: 0.0,
                is_hole: true,
                pattern_centers_3d: vec![ann.anchor.point_mm],
            }
        }
        PmiDimKind::Radius => {
            let rim = ann
                .anchor
                .secondary_point_mm
                .unwrap_or_else(|| add3(ann.anchor.point_mm, scale3(ann.anchor.display_plane_x, *nominal)));
            RequirementGeometry::Radius {
                center_3d: ann.anchor.point_mm,
                rim_point_3d: rim,
                axis_dir: normal,
                radius_mm: *nominal,
            }
        }
        PmiDimKind::Chamfer => RequirementGeometry::Chamfer {
            anchor_3d: ann.anchor.point_mm,
            face_normal: normal,
        },
        PmiDimKind::Linear | PmiDimKind::Angle | PmiDimKind::Taper => {
            let p2 = ann.anchor.secondary_point_mm.unwrap_or_else(|| {
                let dir = normalize3(ann.anchor.display_plane_x).unwrap_or([1.0, 0.0, 0.0]);
                add3(ann.anchor.point_mm, scale3(dir, *nominal))
            });
            let dir = normalize3(sub3(p2, ann.anchor.point_mm)).unwrap_or([1.0, 0.0, 0.0]);
            RequirementGeometry::LinearSpan {
                p1_3d: ann.anchor.point_mm,
                p2_3d: p2,
                measure_dir: dir,
                witness_normal: Some(normal),
                probe: LinearSpanProbe::Endpoints,
                axis: principal_axis_of(dir),
            }
        }
    };
    Some(DimRequirement {
        id: format!("pmi-{}", ann.id),
        label: display_text
            .clone()
            .unwrap_or_else(|| format_clean_mm(*nominal)),
        priority: RequirementPriority::P0Pmi,
        nominal: *nominal,
        nominal_text: display_text.clone(),
        prefix: prefix.clone(),
        suffix: suffix.clone(),
        tolerance: tolerance.clone(),
        second_line: None,
        binding,
        geometry,
        preferred_view_hint: ann.view_capture.clone(),
        group_key: Some(format!("pmi-{}", ann.id)),
    })
}

fn detect_pure_revolution(cylinders: &[CylinderCluster], bbox: BBox3) -> bool {
    let [dx, dy, dz] = bbox.size();
    if dx <= 1.0 || dy <= 1.0 || dz <= 1.0 {
        return false;
    }
    if (dx - dy).abs() > 0.2 {
        return false;
    }
    let outer_r = dx * 0.5;
    cylinders.iter().any(|c| {
        !c.is_hole
            && c.is_full_circle()
            && c.axis_dir[2].abs() > AXIS_COS_TOL
            && (c.radius_mm - outer_r).abs() <= 0.15
    })
}

fn extract_envelope_requirements(
    bbox: BBox3,
    snapshot: Option<&TopoSnapshot>,
    is_pure_z_revolution: bool,
    out: &mut Vec<DimRequirement>,
) {
    let [length, depth, height] = bbox.size();
    let mid = [
        0.5 * (bbox.min[0] + bbox.max[0]),
        0.5 * (bbox.min[1] + bbox.max[1]),
        0.5 * (bbox.min[2] + bbox.max[2]),
    ];

    if length > 1.0e-4 {
        let anchors = extreme_plane_anchors(snapshot, CoordAxis::X, bbox.min[0], bbox.max[0]);
        out.push(DimRequirement {
            id: "overall-length".into(),
            label: if is_pure_z_revolution {
                format!("⌀{}", format_clean_mm(length))
            } else {
                format_clean_mm(length)
            },
            priority: RequirementPriority::P1Envelope,
            nominal: round_mm(length),
            nominal_text: None,
            prefix: is_pure_z_revolution.then(|| "⌀".into()),
            suffix: None,
            tolerance: ToleranceSpec::None,
            second_line: None,
            binding: AssociativeDimBinding {
                anchors,
                rule: DimMeasureRule::OverallSpan { axis: CoordAxis::X },
                origin: DimOrigin::AutoEnvelope,
                feature_node_id: None,
                pattern_count: None,
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            },
            geometry: RequirementGeometry::LinearSpan {
                p1_3d: [bbox.min[0], mid[1], bbox.min[2]],
                p2_3d: [bbox.max[0], mid[1], bbox.min[2]],
                measure_dir: [1.0, 0.0, 0.0],
                witness_normal: None,
                probe: LinearSpanProbe::Envelope,
                axis: Some(CoordAxis::X),
            },
            preferred_view_hint: Some("front".into()),
            group_key: Some("envelope".into()),
        });
    }

    if depth > 1.0e-4 && !is_pure_z_revolution {
        let anchors = extreme_plane_anchors(snapshot, CoordAxis::Y, bbox.min[1], bbox.max[1]);
        out.push(DimRequirement {
            id: "overall-width".into(),
            label: format_clean_mm(depth),
            priority: RequirementPriority::P1Envelope,
            nominal: round_mm(depth),
            nominal_text: None,
            prefix: None,
            suffix: None,
            tolerance: ToleranceSpec::None,
            second_line: None,
            binding: AssociativeDimBinding {
                anchors,
                rule: DimMeasureRule::OverallSpan { axis: CoordAxis::Y },
                origin: DimOrigin::AutoEnvelope,
                feature_node_id: None,
                pattern_count: None,
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            },
            geometry: RequirementGeometry::LinearSpan {
                p1_3d: [bbox.max[0], bbox.min[1], mid[2]],
                p2_3d: [bbox.max[0], bbox.max[1], mid[2]],
                measure_dir: [0.0, 1.0, 0.0],
                witness_normal: None,
                probe: LinearSpanProbe::Envelope,
                axis: Some(CoordAxis::Y),
            },
            preferred_view_hint: Some("top".into()),
            group_key: Some("envelope".into()),
        });
    }

    if height > 1.0e-4 {
        let anchors = extreme_plane_anchors(snapshot, CoordAxis::Z, bbox.min[2], bbox.max[2]);
        out.push(DimRequirement {
            id: "overall-height".into(),
            label: format_clean_mm(height),
            priority: RequirementPriority::P1Envelope,
            nominal: round_mm(height),
            nominal_text: None,
            prefix: None,
            suffix: None,
            tolerance: ToleranceSpec::None,
            second_line: None,
            binding: AssociativeDimBinding {
                anchors,
                rule: DimMeasureRule::OverallSpan { axis: CoordAxis::Z },
                origin: DimOrigin::AutoEnvelope,
                feature_node_id: None,
                pattern_count: None,
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            },
            geometry: RequirementGeometry::LinearSpan {
                p1_3d: [bbox.max[0], mid[1], bbox.min[2]],
                p2_3d: [bbox.max[0], mid[1], bbox.max[2]],
                measure_dir: [0.0, 0.0, 1.0],
                witness_normal: None,
                probe: LinearSpanProbe::Envelope,
                axis: Some(CoordAxis::Z),
            },
            preferred_view_hint: Some("front".into()),
            group_key: Some("envelope".into()),
        });
    }
}

fn extract_cylinders(
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    graph: Option<&CanonicalGraph>,
) -> Vec<CylinderCluster> {
    let mut clusters: Vec<CylinderCluster> = Vec::new();
    for (face_idx, face) in solid.faces.iter().enumerate() {
        if face.surface_type != SurfaceType::Cylinder {
            continue;
        }
        let Some(radius_mm) = face.radius_hint.filter(|r| r.is_finite() && *r > 1.0e-4) else {
            continue;
        };
        let Some(raw_axis) = face.axis_dir() else {
            continue;
        };
        let axis_dir = canonicalize_axis(raw_axis);
        let Some(axis_origin) = face.axis_origin() else {
            continue;
        };
        let (min_t, max_t, sweep_deg, is_hole, rim_point) =
            analyze_cylinder_face(face, axis_origin, axis_dir, radius_mm);
        if max_t <= min_t + 1.0e-5 {
            continue;
        }
        // Normalize axis_origin to the closest point to world origin along the axis line
        // so split half-cylinders cluster reliably.
        let origin_proj = sub3(axis_origin, scale3(axis_dir, dot3(axis_origin, axis_dir)));
        let base_shift = dot3(axis_origin, axis_dir);
        let t0 = min_t + base_shift;
        let t1 = max_t + base_shift;

        let matched_topo = find_matching_cylinder_topo(
            snapshot,
            add3(origin_proj, scale3(axis_dir, 0.5 * (t0 + t1))),
            axis_dir,
            radius_mm,
        );

        // Merge split half-cylinder faces belonging to the exact same cylinder.
        if let Some(existing) = clusters.iter_mut().find(|c| {
            dot3(c.axis_dir, axis_dir).abs() >= AXIS_COS_TOL
                && (c.radius_mm - radius_mm).abs() <= RADIUS_MERGE_MM
                && point_to_line_distance(origin_proj, c.axis_origin, c.axis_dir) <= COORD_MERGE_MM
                && (c.is_hole == is_hole)
                && t0 <= c.max_t + COORD_MERGE_MM
                && t1 >= c.min_t - COORD_MERGE_MM
        }) {
            existing.min_t = existing.min_t.min(t0);
            existing.max_t = existing.max_t.max(t1);
            existing.sweep_deg = (existing.sweep_deg + sweep_deg).min(360.0);
            existing.face_indices.push(face_idx);
            if let Some((eid, tref)) = matched_topo {
                if !existing.entity_ids.contains(&eid) {
                    existing.entity_ids.push(eid);
                    existing.topo_refs.push(tref);
                }
            }
        } else {
            let (entity_ids, topo_refs) = matched_topo
                .map(|(eid, tref)| (vec![eid], vec![tref]))
                .unwrap_or_default();
            clusters.push(CylinderCluster {
                axis_origin: origin_proj,
                axis_dir,
                radius_mm,
                min_t: t0,
                max_t: t1,
                sweep_deg: sweep_deg.min(360.0),
                is_hole,
                sample_rim_point: rim_point,
                face_indices: vec![face_idx],
                topo_refs,
                entity_ids,
                feature_node_id: None,
                origin: DimOrigin::AutoBrep,
                callout_suffix: None,
                second_line: None,
                depth_rule: None,
            });
        }
    }

    // Fold coaxial counterbores first so standard fastener counterbore pairs
    // (through-bore + counterbore) merge into one compound bore with full axial span
    // before Track A parametric enrichment runs.
    fold_coaxial_counterbores(&mut clusters);

    // Track A parametric enrichment for holes / fastener holes.
    if let Some(g) = graph {
        let param_holes = collect_parametric_holes(g);
        for meta in &param_holes {
            for cluster in clusters.iter_mut().filter(|c| c.is_hole && c.is_full_circle()) {
                let lineage_match = cluster.topo_refs.iter().any(|r| {
                    matches!(r, TopoRef::Lineage(l) if l.creator_node_id == meta.node_id.0)
                });
                let axis_match = dot3(cluster.axis_dir, meta.axis_dir).abs() >= AXIS_COS_TOL;
                let cluster_dia = cluster.radius_mm * 2.0;
                let dia_match = if meta.thread_designation.is_some() && meta.diameter_mm > 0.0 {
                    // Standard fastener holes (ISO tap drill or clearance) differ from nominal M-size.
                    cluster_dia >= meta.diameter_mm * 0.78
                        && cluster_dia <= meta.diameter_mm * 1.25 + 0.5
                } else {
                    (cluster_dia - meta.diameter_mm).abs() <= 0.25
                };
                let pos_match =
                    point_to_line_distance(meta.origin_mm, cluster.axis_origin, cluster.axis_dir)
                        <= 0.5;
                if lineage_match || (axis_match && dia_match && pos_match) {
                    cluster.feature_node_id = Some(meta.node_id.clone());
                    cluster.origin = DimOrigin::AutoParametric;
                    let (suffix, param_second) = format_hole_callout_parts(meta);
                    cluster.callout_suffix = suffix;
                    // Preserve B-Rep folded counterbore callout if parametric metadata didn't spell it out
                    // (e.g., `StdFastenerHole` ISO 4762 counterbore whose geometry came from `cad-stdlib`).
                    let (cb_dia_existing, cb_depth_existing) = match &cluster.depth_rule {
                        Some(DimMeasureRule::HoleCallout {
                            counterbore_dia_mm,
                            counterbore_depth_mm,
                            ..
                        }) => (*counterbore_dia_mm, *counterbore_depth_mm),
                        _ => (None, None),
                    };
                    if param_second.is_some() {
                        cluster.second_line = param_second;
                    }
                    cluster.depth_rule = Some(DimMeasureRule::HoleCallout {
                        through: meta.through,
                        depth_mm: meta.depth_mm,
                        counterbore_dia_mm: meta.counterbore_dia_mm.or(cb_dia_existing),
                        counterbore_depth_mm: meta.counterbore_depth_mm.or(cb_depth_existing),
                        countersink_dia_mm: meta.countersink_dia_mm,
                        countersink_angle_deg: meta.countersink_angle_deg,
                        thread_designation: meta.thread_designation.clone(),
                    });
                }
            }
        }
    }

    // Deterministic sort: holes before bosses, then by radius, axis, midpoint.
    clusters.sort_by(|a, b| {
        b.is_hole
            .cmp(&a.is_hole)
            .then_with(|| a.radius_mm.total_cmp(&b.radius_mm))
            .then_with(|| a.midpoint()[0].total_cmp(&b.midpoint()[0]))
            .then_with(|| a.midpoint()[1].total_cmp(&b.midpoint()[1]))
            .then_with(|| a.midpoint()[2].total_cmp(&b.midpoint()[2]))
    });
    clusters
}

fn fold_coaxial_counterbores(clusters: &mut Vec<CylinderCluster>) {
    let mut absorbed = vec![false; clusters.len()];
    for i in 0..clusters.len() {
        if absorbed[i] || !clusters[i].is_hole || !clusters[i].is_full_circle() {
            continue;
        }
        for j in (i + 1)..clusters.len() {
            if absorbed[j] || !clusters[j].is_hole || !clusters[j].is_full_circle() {
                continue;
            }
            let same_axis = dot3(clusters[i].axis_dir, clusters[j].axis_dir).abs() >= AXIS_COS_TOL
                && point_to_line_distance(
                    clusters[j].axis_origin,
                    clusters[i].axis_origin,
                    clusters[i].axis_dir,
                ) <= COORD_MERGE_MM;
            if !same_axis {
                continue;
            }
            let touching = (clusters[i].max_t - clusters[j].min_t).abs() <= 0.15
                || (clusters[j].max_t - clusters[i].min_t).abs() <= 0.15;
            if !touching {
                continue;
            }
            let (small_idx, big_idx) = if clusters[i].radius_mm < clusters[j].radius_mm {
                (i, j)
            } else {
                (j, i)
            };
            if clusters[big_idx].radius_mm - clusters[small_idx].radius_mm <= 0.15 {
                continue;
            }
            if clusters[small_idx].second_line.is_none() {
                let cb_dia = round_mm(clusters[big_idx].radius_mm * 2.0);
                let cb_depth = round_mm(clusters[big_idx].axial_span());
                let combined_min_t = clusters[small_idx].min_t.min(clusters[big_idx].min_t);
                let combined_max_t = clusters[small_idx].max_t.max(clusters[big_idx].max_t);
                clusters[small_idx].min_t = combined_min_t;
                clusters[small_idx].max_t = combined_max_t;
                clusters[small_idx].second_line = Some(format!(
                    "⌴⌀{}↧{}",
                    format_clean_mm(cb_dia),
                    format_clean_mm(cb_depth)
                ));
                clusters[small_idx].depth_rule = Some(DimMeasureRule::HoleCallout {
                    through: false,
                    depth_mm: Some(round_mm((combined_max_t - combined_min_t).max(0.0))),
                    counterbore_dia_mm: Some(cb_dia),
                    counterbore_depth_mm: Some(cb_depth),
                    countersink_dia_mm: None,
                    countersink_angle_deg: None,
                    thread_designation: None,
                });
                absorbed[big_idx] = true;
            }
        }
    }
    let mut keep = absorbed.into_iter().map(|a| !a);
    clusters.retain(|_| keep.next().unwrap_or(true));
}

fn analyze_cylinder_face(
    face: &BRepFace,
    axis_origin: [f64; 3],
    axis_dir: [f64; 3],
    radius_mm: f64,
) -> (f64, f64, f64, bool, [f64; 3]) {
    let mut min_t = f64::INFINITY;
    let mut max_t = f64::NEG_INFINITY;

    let helper = if axis_dir[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let u_axis = normalize3(cross3(helper, axis_dir)).unwrap_or([1.0, 0.0, 0.0]);
    let v_axis = cross3(axis_dir, u_axis);

    let mut angles = Vec::new();
    let mut rim_point = add3(axis_origin, scale3(u_axis, radius_mm));
    let mut best_rim_dist = f64::INFINITY;

    let vertices = face.vertices.as_chunks::<3>().0;
    let all_pts = vertices
        .iter()
        .chain(&face.outer_loop)
        .chain(face.top_loop.iter().flatten())
        .chain(face.inner_loops.iter().flatten());

    for &p in all_pts {
        if !p.into_iter().all(f64::is_finite) {
            continue;
        }
        let rel = sub3(p, axis_origin);
        let t = dot3(rel, axis_dir);
        min_t = min_t.min(t);
        max_t = max_t.max(t);
        let radial = sub3(rel, scale3(axis_dir, t));
        let r = norm3(radial);
        if r > radius_mm * 0.2 {
            let ang = dot3(radial, v_axis).atan2(dot3(radial, u_axis));
            angles.push(ang);
            let err = (r - radius_mm).abs();
            if err < best_rim_dist {
                best_rim_dist = err;
                rim_point = p;
            }
        }
    }

    // Estimate angular sweep from the largest angular gap between sampled points.
    let sweep_deg = if angles.len() >= 3 {
        angles.sort_unstable_by(f64::total_cmp);
        let mut max_gap = 0.0_f64;
        for pair in angles.windows(2) {
            max_gap = max_gap.max(pair[1] - pair[0]);
        }
        let wrap_gap = (angles[0] + std::f64::consts::TAU) - angles[angles.len() - 1];
        max_gap = max_gap.max(wrap_gap);
        ((std::f64::consts::TAU - max_gap).to_degrees()).clamp(0.0, 360.0)
    } else if min_t < max_t && radius_mm > EPS {
        // Fallback from analytical cylinder area = radius * sweep_rad * height.
        let h = max_t - min_t;
        (face.area_mm2 / (radius_mm * h)).to_degrees().clamp(0.0, 360.0)
    } else {
        360.0
    };

    // Determine hole (inward normal) vs boss (outward normal) from mesh vertex normals.
    let mut inward_votes = 0i32;
    let normals = face.normals.as_chunks::<3>().0;
    for (p, n) in vertices.iter().zip(normals.iter()) {
        let rel = sub3(*p, axis_origin);
        let t = dot3(rel, axis_dir);
        let radial = sub3(rel, scale3(axis_dir, t));
        let d = dot3(radial, *n);
        if d < -1.0e-5 {
            inward_votes += 1;
        } else if d > 1.0e-5 {
            inward_votes -= 1;
        }
    }
    let is_hole = if inward_votes != 0 {
        inward_votes > 0
    } else {
        // Analytic kernel fallback: check provenance tags for hole hints.
        face.provenance_tags
            .iter()
            .any(|tag| tag.to_ascii_lowercase().contains("hole") || tag.contains("bore"))
    };

    (min_t, max_t, sweep_deg, is_hole, rim_point)
}

fn collect_parametric_holes(graph: &CanonicalGraph) -> Vec<ParametricHoleMeta> {
    let mut out = Vec::new();
    for node in graph.nodes.values() {
        if node.state == NodeState::Suppressed {
            continue;
        }
        let Ok(spec) = node.try_feature_spec() else {
            continue;
        };
        match spec {
            FeatureSpec::Hole {
                origin_mm,
                axis,
                diameter,
                depth,
                profile,
                ..
            } => {
                let Some(dia) = resolve_dim_input_mm(graph, &diameter) else {
                    continue;
                };
                let (through, depth_mm) = match depth {
                    HoleDepthSpec::ThroughAll => (true, None),
                    HoleDepthSpec::Blind { depth } => (false, resolve_dim_input_mm(graph, &depth)),
                };
                let (cb_dia, cb_depth, cs_dia, cs_ang) = match profile {
                    HoleProfileSpec::Simple => (None, None, None, None),
                    HoleProfileSpec::Counterbore {
                        bore_diameter,
                        bore_depth,
                    } => (
                        resolve_dim_input_mm(graph, &bore_diameter),
                        resolve_dim_input_mm(graph, &bore_depth),
                        None,
                        None,
                    ),
                    HoleProfileSpec::Countersink {
                        sink_diameter,
                        sink_angle,
                    } => (
                        None,
                        None,
                        resolve_dim_input_mm(graph, &sink_diameter),
                        resolve_dim_input_deg(graph, &sink_angle),
                    ),
                };
                out.push(ParametricHoleMeta {
                    node_id: node.id.clone(),
                    origin_mm,
                    axis_dir: normalize3(axis).unwrap_or([0.0, 0.0, -1.0]),
                    diameter_mm: dia,
                    through,
                    depth_mm,
                    counterbore_dia_mm: cb_dia,
                    counterbore_depth_mm: cb_depth,
                    countersink_dia_mm: cs_dia,
                    countersink_angle_deg: cs_ang,
                    thread_designation: None,
                });
            }
            FeatureSpec::StdFastenerHole {
                origin_mm,
                axis,
                designation,
                depth,
                thread_depth,
                ..
            } => {
                let nominal_dia = parse_metric_thread_nominal(&designation).unwrap_or(0.0);
                let (through, depth_mm) = match depth {
                    HoleDepthSpec::ThroughAll => (true, None),
                    HoleDepthSpec::Blind { depth } => (false, resolve_dim_input_mm(graph, &depth)),
                };
                let t_depth = thread_depth
                    .as_ref()
                    .and_then(|d| resolve_dim_input_mm(graph, d));
                out.push(ParametricHoleMeta {
                    node_id: node.id.clone(),
                    origin_mm,
                    axis_dir: normalize3(axis).unwrap_or([0.0, 0.0, -1.0]),
                    diameter_mm: nominal_dia,
                    through,
                    depth_mm: t_depth.or(depth_mm),
                    counterbore_dia_mm: None,
                    counterbore_depth_mm: None,
                    countersink_dia_mm: None,
                    countersink_angle_deg: None,
                    thread_designation: Some(designation),
                });
            }
            _ => {}
        }
    }
    out
}

fn format_hole_callout_parts(meta: &ParametricHoleMeta) -> (Option<String>, Option<String>) {
    let suffix = if let Some(thread) = &meta.thread_designation {
        if let Some(d) = meta.depth_mm {
            Some(format!(" ({thread} ↧{})", format_clean_mm(round_mm(d))))
        } else if meta.through {
            Some(format!(" ({thread} THRU)"))
        } else {
            Some(format!(" ({thread})"))
        }
    } else if meta.through {
        Some(" THRU".into())
    } else {
        meta.depth_mm
            .map(|d| format!(" ↧{}", format_clean_mm(round_mm(d))))
    };
    let second_line = if let (Some(d), Some(h)) = (meta.counterbore_dia_mm, meta.counterbore_depth_mm)
    {
        Some(format!(
            "⌴⌀{}↧{}",
            format_clean_mm(round_mm(d)),
            format_clean_mm(round_mm(h))
        ))
    } else if let (Some(d), Some(a)) = (meta.countersink_dia_mm, meta.countersink_angle_deg) {
        Some(format!(
            "⌵⌀{}×{}°",
            format_clean_mm(round_mm(d)),
            format_clean_mm(round_mm(a))
        ))
    } else {
        None
    };
    (suffix, second_line)
}

fn extract_cylinder_requirements(
    clusters: &[CylinderCluster],
    bbox: BBox3,
    datum_origin: [f64; 3],
    snapshot: Option<&TopoSnapshot>,
    policy: &AutoDimPolicy,
    out: &mut Vec<DimRequirement>,
) {
    let [dx, dy, dz] = bbox.size();
    let max_part_span = dx.max(dy).max(dz).max(1.0);
    let mut hole_groups: BTreeMap<String, Vec<&CylinderCluster>> = BTreeMap::new();
    let mut boss_clusters: Vec<&CylinderCluster> = Vec::new();
    let mut fillet_groups: BTreeMap<String, Vec<&CylinderCluster>> = BTreeMap::new();

    for c in clusters {
        if c.is_full_circle() {
            if c.is_hole {
                let ax_key = axis_bucket_key(c.axis_dir);
                let r_key = (c.radius_mm * 20.0).round() as i64;
                let span_key = (c.axial_span() * 10.0).round() as i64;
                let callout_key = c.second_line.as_deref().unwrap_or("");
                let key = if policy.group_patterns {
                    format!("{ax_key}:{r_key}:{span_key}:{callout_key}")
                } else {
                    format!(
                        "single-{ax_key}-{r_key}-{:.2}-{:.2}-{:.2}",
                        c.midpoint()[0],
                        c.midpoint()[1],
                        c.midpoint()[2]
                    )
                };
                hole_groups.entry(key).or_default().push(c);
            } else {
                // Skip outer cylinder that is already dimensioned as overall envelope diameter.
                let is_outer_envelope = (c.radius_mm * 2.0 - dx).abs() <= 0.15
                    && (c.radius_mm * 2.0 - dy).abs() <= 0.15
                    && c.axis_dir[2].abs() > AXIS_COS_TOL;
                if !is_outer_envelope {
                    boss_clusters.push(c);
                }
            }
        } else if c.sweep_deg >= 20.0 && c.radius_mm <= max_part_span * 0.4 {
            let ax_key = axis_bucket_key(c.axis_dir);
            let r_key = (c.radius_mm * 20.0).round() as i64;
            let key = if policy.group_patterns {
                format!("fillet:{ax_key}:{r_key}")
            } else {
                format!(
                    "fillet-{ax_key}-{r_key}-{:.2}-{:.2}",
                    c.midpoint()[0],
                    c.midpoint()[1]
                )
            };
            fillet_groups.entry(key).or_default().push(c);
        }
    }

    // 1) Emit holes (with pattern folding, PCD, and datum center positions).
    for (g_idx, (_key, group)) in hole_groups.into_iter().enumerate() {
        let rep = group[0];
        let count = group.len() as u32;
        let diameter = round_mm(rep.radius_mm * 2.0);
        let group_tag = format!("hole-group-{g_idx}");

        // Check if hole is through-all relative to the part bbox along its axis.
        let part_axis_span = match principal_axis_of(rep.axis_dir) {
            Some(CoordAxis::X) => dx,
            Some(CoordAxis::Y) => dy,
            Some(CoordAxis::Z) => dz,
            None => 0.0,
        };
        let inferred_through =
            part_axis_span > 1.0e-4 && (rep.axial_span() - part_axis_span).abs() <= 0.25;
        let suffix = rep.callout_suffix.clone().or_else(|| {
            if inferred_through {
                Some(" THRU".into())
            } else if rep.axial_span() > 0.2 {
                Some(format!(" ↧{}", format_clean_mm(round_mm(rep.axial_span()))))
            } else {
                None
            }
        });
        let prefix = if count > 1 {
            Some(format!("{count}×⌀"))
        } else {
            Some("⌀".into())
        };
        let mut rule = rep
            .depth_rule
            .clone()
            .unwrap_or(DimMeasureRule::CylinderDiameter);
        if inferred_through && rep.origin == DimOrigin::AutoBrep {
            if let DimMeasureRule::HoleCallout {
                through, depth_mm, ..
            } = &mut rule
            {
                *through = true;
                *depth_mm = None;
            }
        }
        let centers: Vec<[f64; 3]> = group.iter().map(|c| c.midpoint()).collect();
        let all_anchors: Vec<TopoRef> = group
            .iter()
            .flat_map(|c| c.topo_refs.iter().cloned())
            .collect();

        out.push(DimRequirement {
            id: format!("hole-dia-{g_idx}"),
            label: format!(
                "{}{}{}",
                prefix.as_deref().unwrap_or("⌀"),
                format_clean_mm(diameter),
                suffix.as_deref().unwrap_or("")
            ),
            priority: RequirementPriority::P2PrimaryFeature,
            nominal: diameter,
            nominal_text: None,
            prefix,
            suffix,
            tolerance: ToleranceSpec::None,
            second_line: rep.second_line.clone(),
            binding: AssociativeDimBinding {
                anchors: all_anchors.clone(),
                rule,
                origin: rep.origin,
                feature_node_id: rep.feature_node_id.clone(),
                pattern_count: (count > 1).then_some(count),
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            },
            geometry: RequirementGeometry::Diameter {
                center_3d: rep.midpoint(),
                axis_dir: rep.axis_dir,
                radius_mm: rep.radius_mm,
                axial_span_mm: rep.axial_span(),
                is_hole: true,
                pattern_centers_3d: centers.clone(),
            },
            preferred_view_hint: None,
            group_key: Some(group_tag.clone()),
        });

        // Position dimensions for this hole group (PCD bolt circle, grid pitch, or datum X/Y).
        emit_hole_group_positions(
            g_idx,
            &group,
            clusters,
            &group_tag,
            bbox,
            datum_origin,
            snapshot,
            out,
        );
    }

    // 2) Emit external bosses / stepped shaft diameters & axial lengths.
    for (b_idx, boss) in boss_clusters.into_iter().enumerate() {
        let dia = round_mm(boss.radius_mm * 2.0);
        let group_tag = format!("boss-{b_idx}");
        out.push(DimRequirement {
            id: format!("boss-dia-{b_idx}"),
            label: format!("⌀{}", format_clean_mm(dia)),
            priority: RequirementPriority::P2PrimaryFeature,
            nominal: dia,
            nominal_text: None,
            prefix: Some("⌀".into()),
            suffix: None,
            tolerance: ToleranceSpec::None,
            second_line: None,
            binding: AssociativeDimBinding {
                anchors: boss.topo_refs.clone(),
                rule: DimMeasureRule::CylinderDiameter,
                origin: boss.origin,
                feature_node_id: boss.feature_node_id.clone(),
                pattern_count: None,
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            },
            geometry: RequirementGeometry::Diameter {
                center_3d: boss.midpoint(),
                axis_dir: boss.axis_dir,
                radius_mm: boss.radius_mm,
                axial_span_mm: boss.axial_span(),
                is_hole: false,
                pattern_centers_3d: vec![boss.midpoint()],
            },
            preferred_view_hint: None,
            group_key: Some(group_tag.clone()),
        });

        // If the boss doesn't span the entire part along its axis, dimension its axial length too.
        let part_axis_span = match principal_axis_of(boss.axis_dir) {
            Some(CoordAxis::X) => dx,
            Some(CoordAxis::Y) => dy,
            Some(CoordAxis::Z) => dz,
            None => 0.0,
        };
        let span = round_mm(boss.axial_span());
        if span > 0.2 && (part_axis_span - span).abs() > 0.25 {
            out.push(DimRequirement {
                id: format!("boss-len-{b_idx}"),
                label: format_clean_mm(span),
                priority: RequirementPriority::P5BossSpan,
                nominal: span,
                nominal_text: None,
                prefix: None,
                suffix: None,
                tolerance: ToleranceSpec::None,
                second_line: None,
                binding: AssociativeDimBinding {
                    anchors: boss.topo_refs.clone(),
                    rule: DimMeasureRule::CylinderAxialSpan,
                    origin: boss.origin,
                    feature_node_id: boss.feature_node_id.clone(),
                    pattern_count: None,
                    layout_lock: LayoutLock::Unlocked,
                    state: AssociativeDimState::Resolved,
                },
                geometry: RequirementGeometry::LinearSpan {
                    p1_3d: boss.end_point(false),
                    p2_3d: boss.end_point(true),
                    measure_dir: boss.axis_dir,
                    witness_normal: None,
                    probe: LinearSpanProbe::BossAxial {
                        axis_dir: boss.axis_dir,
                        radius_mm: boss.radius_mm,
                    },
                    axis: principal_axis_of(boss.axis_dir),
                },
                preferred_view_hint: None,
                group_key: Some(group_tag),
            });
        }
    }

    // 3) Emit fillet / round radii (grouped `N×R` when repeated).
    for (f_idx, (_key, group)) in fillet_groups.into_iter().enumerate() {
        let rep = group[0];
        let count = group.len() as u32;
        let r = round_mm(rep.radius_mm);
        let prefix = if count > 1 {
            Some(format!("{count}×R"))
        } else {
            Some("R".into())
        };
        let all_anchors: Vec<TopoRef> = group
            .iter()
            .flat_map(|c| c.topo_refs.iter().cloned())
            .collect();
        out.push(DimRequirement {
            id: format!("fillet-r-{f_idx}"),
            label: format!("{}{}", prefix.as_deref().unwrap_or("R"), format_clean_mm(r)),
            priority: RequirementPriority::P6Dressup,
            nominal: r,
            nominal_text: None,
            prefix,
            suffix: None,
            tolerance: ToleranceSpec::None,
            second_line: None,
            binding: AssociativeDimBinding {
                anchors: all_anchors,
                rule: DimMeasureRule::ArcRadius,
                origin: rep.origin,
                feature_node_id: rep.feature_node_id.clone(),
                pattern_count: (count > 1).then_some(count),
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            },
            geometry: RequirementGeometry::Radius {
                center_3d: rep.midpoint(),
                rim_point_3d: rep.sample_rim_point,
                axis_dir: rep.axis_dir,
                radius_mm: rep.radius_mm,
            },
            preferred_view_hint: None,
            group_key: Some(format!("fillet-{f_idx}")),
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_hole_group_positions(
    g_idx: usize,
    group: &[&CylinderCluster],
    all_clusters: &[CylinderCluster],
    group_tag: &str,
    bbox: BBox3,
    datum_origin: [f64; 3],
    snapshot: Option<&TopoSnapshot>,
    out: &mut Vec<DimRequirement>,
) {
    let rep = group[0];
    let Some(hole_axis) = principal_axis_of(rep.axis_dir) else {
        return;
    };
    let (u_axis, v_axis) = transverse_axes(hole_axis);
    let centers: Vec<[f64; 3]> = group.iter().map(|c| c.midpoint()).collect();

    // Check if a single hole is strictly coaxial with an external full-circle cylinder
    // (e.g. central shaft bore of a circular flange/hub): concentric bores don't need X/Y rim offsets.
    if group.len() == 1 {
        let hole = group[0];
        let coaxial_with_outer = all_clusters.iter().any(|other| {
            !other.is_hole
                && other.is_full_circle()
                && dot3(other.axis_dir, hole.axis_dir).abs() >= AXIS_COS_TOL
                && point_to_line_distance(hole.axis_origin, other.axis_origin, other.axis_dir)
                    <= 0.15
        });
        if coaxial_with_outer {
            return;
        }
    }

    // Check if N >= 3 holes form a bolt circle (PCD) centered near the part's center.
    if centers.len() >= 3 {
        if let Some((pcd_center, pcd_radius)) = detect_bolt_circle(&centers, u_axis, v_axis) {
            let pcd_dia = round_mm(pcd_radius * 2.0);
            let is_rect_4 = centers.len() == 4 && is_axis_aligned_rectangle(&centers, u_axis, v_axis);
            let bbox_center = [
                0.5 * (bbox.min[0] + bbox.max[0]),
                0.5 * (bbox.min[1] + bbox.max[1]),
                0.5 * (bbox.min[2] + bbox.max[2]),
            ];
            let centered_on_part = (coord(pcd_center, u_axis) - coord(bbox_center, u_axis)).abs()
                <= 0.25
                && (coord(pcd_center, v_axis) - coord(bbox_center, v_axis)).abs() <= 0.25;
            if (!is_rect_4 || (bbox.size()[axis_idx(u_axis)] - bbox.size()[axis_idx(v_axis)]).abs() <= 0.5)
                && centered_on_part
            {
                let anchors: Vec<TopoRef> = group
                    .iter()
                    .flat_map(|c| c.topo_refs.iter().cloned())
                    .collect();
                out.push(DimRequirement {
                    id: format!("hole-pcd-{g_idx}"),
                    label: format!("PCD ⌀{} EQS", format_clean_mm(pcd_dia)),
                    priority: RequirementPriority::P3Position,
                    nominal: pcd_dia,
                    nominal_text: None,
                    prefix: Some("PCD ⌀".into()),
                    suffix: Some(" EQS".into()),
                    tolerance: ToleranceSpec::None,
                    second_line: None,
                    binding: AssociativeDimBinding {
                        anchors,
                        rule: DimMeasureRule::CenterDistance { axis: None },
                        origin: rep.origin,
                        feature_node_id: rep.feature_node_id.clone(),
                        pattern_count: Some(centers.len() as u32),
                        layout_lock: LayoutLock::Unlocked,
                        state: AssociativeDimState::Resolved,
                    },
                    geometry: RequirementGeometry::PitchCircle {
                        center_3d: pcd_center,
                        axis_dir: rep.axis_dir,
                        radius_mm: pcd_radius,
                    },
                    preferred_view_hint: None,
                    group_key: Some(group_tag.to_owned()),
                });
                return;
            }
        }
    }

    // For rectangular / linear arrays or single holes, dimension unique U and V center stations
    // cleanly relative to the datum edge (or pitch between stations).
    for (dir_tag, ax) in [("u", u_axis), ("v", v_axis)] {
        let mut stations: Vec<(f64, &CylinderCluster)> = Vec::new();
        for &c in group {
            let val = coord(c.midpoint(), ax);
            if !stations.iter().any(|(s, _)| (s - val).abs() <= COORD_MERGE_MM) {
                stations.push((val, c));
            }
        }
        stations.sort_by(|a, b| a.0.total_cmp(&b.0));

        let datum_val = coord(datum_origin, ax);
        let bbox_mid = 0.5 * (bbox.min[axis_idx(ax)] + bbox.max[axis_idx(ax)]);

        if stations.len() == 1 {
            let (val, hole) = stations[0];
            let dist = round_mm((val - datum_val).abs());
            if dist <= 0.15 {
                continue;
            }
            let p_hole = hole.end_point(true);
            let mut p_datum = p_hole;
            p_datum[axis_idx(ax)] = datum_val;
            let mut anchors = Vec::new();
            if let Some(d_ref) = find_datum_plane_ref(snapshot, ax, datum_val) {
                anchors.push(d_ref);
            }
            anchors.extend(hole.topo_refs.iter().take(1).cloned());
            out.push(DimRequirement {
                id: format!("hole-pos-{g_idx}-{dir_tag}"),
                label: format_clean_mm(dist),
                priority: RequirementPriority::P3Position,
                nominal: dist,
                nominal_text: None,
                prefix: None,
                suffix: None,
                tolerance: ToleranceSpec::None,
                second_line: None,
                binding: AssociativeDimBinding {
                    anchors,
                    rule: DimMeasureRule::CenterDistance { axis: Some(ax) },
                    origin: hole.origin,
                    feature_node_id: hole.feature_node_id.clone(),
                    pattern_count: None,
                    layout_lock: LayoutLock::Unlocked,
                    state: AssociativeDimState::Resolved,
                },
                geometry: RequirementGeometry::LinearSpan {
                    p1_3d: p_datum,
                    p2_3d: p_hole,
                    measure_dir: axis_unit(ax),
                    witness_normal: None,
                    probe: LinearSpanProbe::HolePosition {
                        hole_axis: hole.axis_dir,
                        hole_radius_mm: hole.radius_mm,
                        hole_min_t: hole.min_t,
                        hole_max_t: hole.max_t,
                        hole_origin: hole.axis_origin,
                    },
                    axis: Some(ax),
                },
                preferred_view_hint: None,
                group_key: Some(group_tag.to_owned()),
            });
        } else if stations.len() >= 2 {
            // Emit first-hole datum offset (unless symmetric around part center and we prefer pitch)
            // plus overall pitch span (e.g. `3×20=60` when uniform pitch with >= 3 stations, or pitch `s_last - s_first`).
            let (first_val, first_hole) = stations[0];
            let (last_val, last_hole) = stations[stations.len() - 1];
            let offset = round_mm((first_val - datum_val).abs());
            let symmetric = ((first_val + last_val) * 0.5 - bbox_mid).abs() <= 0.2;
            if offset > 0.15 && (!symmetric || stations.len() == 2) {
                let p_hole = first_hole.end_point(true);
                let mut p_datum = p_hole;
                p_datum[axis_idx(ax)] = datum_val;
                let mut anchors = Vec::new();
                if let Some(d_ref) = find_datum_plane_ref(snapshot, ax, datum_val) {
                    anchors.push(d_ref);
                }
                anchors.extend(first_hole.topo_refs.iter().take(1).cloned());
                out.push(DimRequirement {
                    id: format!("hole-offset-{g_idx}-{dir_tag}"),
                    label: format_clean_mm(offset),
                    priority: RequirementPriority::P3Position,
                    nominal: offset,
                    nominal_text: None,
                    prefix: None,
                    suffix: None,
                    tolerance: ToleranceSpec::None,
                    second_line: None,
                    binding: AssociativeDimBinding {
                        anchors,
                        rule: DimMeasureRule::CenterDistance { axis: Some(ax) },
                        origin: first_hole.origin,
                        feature_node_id: first_hole.feature_node_id.clone(),
                        pattern_count: None,
                        layout_lock: LayoutLock::Unlocked,
                        state: AssociativeDimState::Resolved,
                    },
                    geometry: RequirementGeometry::LinearSpan {
                        p1_3d: p_datum,
                        p2_3d: p_hole,
                        measure_dir: axis_unit(ax),
                        witness_normal: None,
                        probe: LinearSpanProbe::HolePosition {
                            hole_axis: first_hole.axis_dir,
                            hole_radius_mm: first_hole.radius_mm,
                            hole_min_t: first_hole.min_t,
                            hole_max_t: first_hole.max_t,
                            hole_origin: first_hole.axis_origin,
                        },
                        axis: Some(ax),
                    },
                    preferred_view_hint: None,
                    group_key: Some(group_tag.to_owned()),
                });
            }

            let span = round_mm((last_val - first_val).abs());
            if span > 0.15 {
                let gaps: Vec<f64> = stations.windows(2).map(|w| w[1].0 - w[0].0).collect();
                let uniform = gaps.len() >= 2
                    && gaps.iter().all(|g| (g - gaps[0]).abs() <= COORD_MERGE_MM);
                let nominal_text = if uniform {
                    let pitch = round_mm(gaps[0]);
                    Some(format!(
                        "{}×{}={}",
                        gaps.len(),
                        format_clean_mm(pitch),
                        format_clean_mm(span)
                    ))
                } else {
                    None
                };
                let mut p1 = first_hole.end_point(true);
                let mut p2 = last_hole.end_point(true);
                // Align the transverse coordinate so witness lines stay perpendicular.
                let shared_t = coord(p1, other_transverse(hole_axis, ax));
                p2[axis_idx(other_transverse(hole_axis, ax))] = shared_t;
                p1[axis_idx(ax)] = first_val;
                p2[axis_idx(ax)] = last_val;
                let mut anchors = Vec::new();
                anchors.extend(first_hole.topo_refs.iter().take(1).cloned());
                anchors.extend(last_hole.topo_refs.iter().take(1).cloned());
                out.push(DimRequirement {
                    id: format!("hole-pitch-{g_idx}-{dir_tag}"),
                    label: nominal_text
                        .clone()
                        .unwrap_or_else(|| format_clean_mm(span)),
                    priority: RequirementPriority::P3Position,
                    nominal: span,
                    nominal_text,
                    prefix: None,
                    suffix: None,
                    tolerance: ToleranceSpec::None,
                    second_line: None,
                    binding: AssociativeDimBinding {
                        anchors,
                        rule: DimMeasureRule::CenterDistance { axis: Some(ax) },
                        origin: first_hole.origin,
                        feature_node_id: first_hole.feature_node_id.clone(),
                        pattern_count: Some(stations.len() as u32),
                        layout_lock: LayoutLock::Unlocked,
                        state: AssociativeDimState::Resolved,
                    },
                    geometry: RequirementGeometry::LinearSpan {
                        p1_3d: p1,
                        p2_3d: p2,
                        measure_dir: axis_unit(ax),
                        witness_normal: None,
                        probe: LinearSpanProbe::HolePosition {
                            hole_axis: first_hole.axis_dir,
                            hole_radius_mm: first_hole.radius_mm,
                            hole_min_t: first_hole.min_t,
                            hole_max_t: first_hole.max_t,
                            hole_origin: first_hole.axis_origin,
                        },
                        axis: Some(ax),
                    },
                    preferred_view_hint: None,
                    group_key: Some(group_tag.to_owned()),
                });
            }
        }
    }
}

fn extract_planar_step_requirements(
    solid: &SolidShape,
    bbox: BBox3,
    datum_origin: [f64; 3],
    snapshot: Option<&TopoSnapshot>,
    policy: &AutoDimPolicy,
    out: &mut Vec<DimRequirement>,
) {
    let [dx, dy, dz] = bbox.size();
    let max_steps_per_axis = match policy.detail_level {
        AutoDimDetailLevel::Envelope => 0,
        AutoDimDetailLevel::Essential => 3,
        AutoDimDetailLevel::Full => 8,
    };
    if max_steps_per_axis == 0 {
        return;
    }

    for (ax, span, min_c, max_c, cross_area) in [
        (CoordAxis::X, dx, bbox.min[0], bbox.max[0], dy * dz),
        (CoordAxis::Y, dy, bbox.min[1], bbox.max[1], dx * dz),
        (CoordAxis::Z, dz, bbox.min[2], bbox.max[2], dx * dy),
    ] {
        if span <= 0.5 || cross_area <= EPS {
            continue;
        }
        let min_face_area = (cross_area * 0.015).max(1.0);
        let idx = axis_idx(ax);
        let bbox_center = [
            0.5 * (bbox.min[0] + bbox.max[0]),
            0.5 * (bbox.min[1] + bbox.max[1]),
            0.5 * (bbox.min[2] + bbox.max[2]),
        ];
        // (station_val, area_mm2, center_hint, normal, boundary_samples)
        let mut stations: Vec<(f64, f64, [f64; 3], [f64; 3], Vec<[f64; 3]>)> = Vec::new();
        for face in &solid.faces {
            if face.surface_type != SurfaceType::Plane || face.area_mm2 < min_face_area {
                continue;
            }
            let Ok(n) = normalize3(face.normal_hint) else {
                continue;
            };
            if n[idx].abs() < AXIS_COS_TOL {
                continue;
            }
            let pos = face.center_hint[idx];
            if (pos - min_c).abs() <= 0.15 || (pos - max_c).abs() <= 0.15 {
                continue;
            }
            let samples = collect_face_boundary_samples(face, ax);
            if let Some(entry) = stations
                .iter_mut()
                .find(|(s, _, _, _, _)| (*s - pos).abs() <= COORD_MERGE_MM)
            {
                if face.area_mm2 > entry.1 {
                    *entry = (pos, face.area_mm2, face.center_hint, n, samples);
                }
            } else {
                stations.push((pos, face.area_mm2, face.center_hint, n, samples));
            }
        }
        // Keep the most significant planar steps by face area, capped to avoid clutter.
        stations.sort_by(|a, b| b.1.total_cmp(&a.1));
        stations.truncate(max_steps_per_axis);
        stations.sort_by(|a, b| a.0.total_cmp(&b.0));

        let datum_val = coord(datum_origin, ax);
        for (s_idx, (station_val, _area, center, normal, boundary_samples)) in
            stations.into_iter().enumerate()
        {
            // Measure from the closer boundary (datum min or max) to keep witness lines short.
            let d_min = (station_val - datum_val).abs();
            let d_max = (max_c - station_val).abs();
            let (ref_val, dist) = if d_min <= d_max + 0.1 {
                (datum_val, round_mm(d_min))
            } else {
                (max_c, round_mm(d_max))
            };
            if dist <= 0.2 {
                continue;
            }
            // Anchor witness point on the outermost perimeter vertex of the step face
            // (so annular flange faces don't anchor inside a central hub).
            let (u_ax, v_ax) = transverse_axes(ax);
            let outer_anchor = boundary_samples
                .iter()
                .copied()
                .max_by(|a, b| {
                    let da = (coord(*a, u_ax) - coord(bbox_center, u_ax))
                        .hypot(coord(*a, v_ax) - coord(bbox_center, v_ax));
                    let db = (coord(*b, u_ax) - coord(bbox_center, u_ax))
                        .hypot(coord(*b, v_ax) - coord(bbox_center, v_ax));
                    da.total_cmp(&db)
                        .then_with(|| coord(*a, u_ax).total_cmp(&coord(*b, u_ax)))
                })
                .unwrap_or(center);
            let mut p_ref = outer_anchor;
            p_ref[idx] = ref_val;
            let mut p_step = outer_anchor;
            p_step[idx] = station_val;

            let mut anchors = Vec::new();
            if let Some(r0) = find_datum_plane_ref(snapshot, ax, ref_val) {
                anchors.push(r0);
            }
            if let Some(r1) = find_nearest_face_ref(snapshot, center, Some(SurfaceClass::Plane)) {
                anchors.push(r1);
            }
            out.push(DimRequirement {
                id: format!("step-{}-{s_idx}", axis_name(ax)),
                label: format_clean_mm(dist),
                priority: RequirementPriority::P4SecondaryStep,
                nominal: dist,
                nominal_text: None,
                prefix: None,
                suffix: None,
                tolerance: ToleranceSpec::None,
                second_line: None,
                binding: AssociativeDimBinding {
                    anchors,
                    rule: DimMeasureRule::PlaneGap,
                    origin: DimOrigin::AutoBrep,
                    feature_node_id: None,
                    pattern_count: None,
                    layout_lock: LayoutLock::Unlocked,
                    state: AssociativeDimState::Resolved,
                },
                geometry: RequirementGeometry::LinearSpan {
                    p1_3d: p_ref,
                    p2_3d: p_step,
                    measure_dir: axis_unit(ax),
                    witness_normal: Some(normal),
                    probe: LinearSpanProbe::PlanarStep {
                        face_boundary_samples: boundary_samples,
                    },
                    axis: Some(ax),
                },
                preferred_view_hint: None,
                group_key: Some(format!("steps-{}", axis_name(ax))),
            });
        }
    }
}

fn collect_face_boundary_samples(face: &BRepFace, normal_axis: CoordAxis) -> Vec<[f64; 3]> {
    let pts: Vec<[f64; 3]> = if !face.outer_loop.is_empty() {
        face.outer_loop.clone()
    } else {
        face.vertices
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect()
    };
    if pts.is_empty() {
        return vec![face.center_hint];
    }
    let (u_ax, v_ax) = transverse_axes(normal_axis);
    let dirs = [
        (1.0_f64, 0.0_f64),
        (-1.0, 0.0),
        (0.0, 1.0),
        (0.0, -1.0),
        (0.707, 0.707),
        (-0.707, 0.707),
        (0.707, -0.707),
        (-0.707, -0.707),
    ];
    let mut out = Vec::with_capacity(dirs.len());
    for (du, dv) in dirs {
        if let Some(&best) = pts.iter().max_by(|a, b| {
            let sa = coord(**a, u_ax) * du + coord(**a, v_ax) * dv;
            let sb = coord(**b, u_ax) * du + coord(**b, v_ax) * dv;
            sa.total_cmp(&sb)
        }) {
            if !out
                .iter()
                .any(|p: &[f64; 3]| norm3(sub3(*p, best)) <= 0.1)
            {
                out.push(best);
            }
        }
    }
    if out.is_empty() {
        out.push(face.center_hint);
    }
    out
}

fn extract_chamfer_requirements(
    solid: &SolidShape,
    bbox: BBox3,
    snapshot: Option<&TopoSnapshot>,
    graph: Option<&CanonicalGraph>,
    policy: &AutoDimPolicy,
    out: &mut Vec<DimRequirement>,
) {
    let [dx, dy, dz] = bbox.size();
    let max_chamfer_leg = dx.max(dy).max(dz) * 0.25;
    let mut chamfer_groups: BTreeMap<i64, Vec<([f64; 3], [f64; 3], f64, Option<TopoRef>)>> =
        BTreeMap::new();

    for face in &solid.faces {
        if face.surface_type != SurfaceType::Plane {
            continue;
        }
        let Ok(n) = normalize3(face.normal_hint) else {
            continue;
        };
        // A 45° chamfer plane has two principal components near ±sqrt(2)/2 and the third near 0.
        let mut abs_c = [n[0].abs(), n[1].abs(), n[2].abs()];
        abs_c.sort_by(f64::total_cmp);
        if abs_c[0] > 0.08 || (abs_c[1] - std::f64::consts::FRAC_1_SQRT_2).abs() > 0.08 {
            continue;
        }
        // Estimate bevel leg width from face outer loop projection onto the normal's plane.
        let Some(leg) = estimate_chamfer_leg(face, n) else {
            continue;
        };
        if leg < 0.2 || leg > max_chamfer_leg {
            continue;
        }
        let key = (leg * 20.0).round() as i64;
        let tref = find_nearest_face_ref(snapshot, face.center_hint, Some(SurfaceClass::Plane));
        chamfer_groups
            .entry(key)
            .or_default()
            .push((face.center_hint, n, leg, tref));
    }

    // Check if graph has an explicit Chamfer node for provenance tagging.
    let chamfer_node_id = graph.and_then(|g| {
        g.nodes.values().find_map(|n| {
            if n.state != NodeState::Suppressed
                && matches!(n.try_feature_spec(), Ok(FeatureSpec::Chamfer { .. }))
            {
                Some(n.id.clone())
            } else {
                None
            }
        })
    });

    for (c_idx, (_key, items)) in chamfer_groups.into_iter().enumerate() {
        let count = if policy.group_patterns {
            items.len() as u32
        } else {
            1
        };
        let (anchor, normal, leg, _) = items[0];
        let leg_r = round_mm(leg);
        let prefix = if count > 1 {
            Some(format!("{count}×C"))
        } else {
            Some("C".into())
        };
        let anchors: Vec<TopoRef> = items.into_iter().filter_map(|(_, _, _, r)| r).collect();
        out.push(DimRequirement {
            id: format!("chamfer-{c_idx}"),
            label: format!(
                "{}{}",
                prefix.as_deref().unwrap_or("C"),
                format_clean_mm(leg_r)
            ),
            priority: RequirementPriority::P6Dressup,
            nominal: leg_r,
            nominal_text: None,
            prefix,
            suffix: None,
            tolerance: ToleranceSpec::None,
            second_line: None,
            binding: AssociativeDimBinding {
                anchors,
                rule: DimMeasureRule::ChamferEdge,
                origin: if chamfer_node_id.is_some() {
                    DimOrigin::AutoParametric
                } else {
                    DimOrigin::AutoBrep
                },
                feature_node_id: chamfer_node_id.clone(),
                pattern_count: (count > 1).then_some(count),
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            },
            geometry: RequirementGeometry::Chamfer {
                anchor_3d: anchor,
                face_normal: normal,
            },
            preferred_view_hint: None,
            group_key: Some(format!("chamfer-{c_idx}")),
        });
    }
}

fn estimate_chamfer_leg(face: &BRepFace, normal: [f64; 3]) -> Option<f64> {
    let pts: Vec<[f64; 3]> = if !face.outer_loop.is_empty() {
        face.outer_loop.clone()
    } else {
        face.vertices
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect()
    };
    if pts.len() < 3 {
        return None;
    }
    // Direction perpendicular to the chamfer's crease edge lies in the bevel plane.
    let crease_axis = if normal[0].abs() < 0.1 {
        [1.0, 0.0, 0.0]
    } else if normal[1].abs() < 0.1 {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    let bevel_dir = normalize3(cross3(normal, crease_axis)).ok()?;
    let (mut min_b, mut max_b) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in pts {
        let proj = dot3(p, bevel_dir);
        min_b = min_b.min(proj);
        max_b = max_b.max(proj);
    }
    let hyp = max_b - min_b;
    (hyp.is_finite() && hyp > 0.1).then_some(hyp * std::f64::consts::FRAC_1_SQRT_2)
}

fn extract_sheet_metal_notes(
    graph: &CanonicalGraph,
    notes: &mut Vec<String>,
    locale: Option<&str>,
) {
    for node in graph.nodes.values() {
        if node.state == NodeState::Suppressed {
            continue;
        }
        if let Ok(FeatureSpec::SheetMetalBaseFlange {
            thickness,
            default_bend_radius,
            ..
        }) = node.try_feature_spec()
        {
            if let Some(t) = resolve_dim_input_mm(graph, &thickness) {
                let t_str = format_clean_mm(round_mm(t));
                if let Some(r) = resolve_dim_input_mm(graph, &default_bend_radius) {
                    let r_str = format_clean_mm(round_mm(r));
                    let template = drawing_label(
                        locale,
                        "drawing.notes.sheetThickness",
                        "Sheet thickness t = {thickness} mm, default bend R{radius}",
                    );
                    notes.push(fill_drawing_template(
                        template,
                        &[("thickness", &t_str), ("radius", &r_str)],
                    ));
                } else {
                    notes.push(format!("Sheet thickness t = {t_str} mm"));
                }
                break;
            }
        }
    }
}

fn detect_bolt_circle(
    centers: &[[f64; 3]],
    u_axis: CoordAxis,
    v_axis: CoordAxis,
) -> Option<([f64; 3], f64)> {
    let n = centers.len() as f64;
    let mean_u = centers.iter().map(|p| coord(*p, u_axis)).sum::<f64>() / n;
    let mean_v = centers.iter().map(|p| coord(*p, v_axis)).sum::<f64>() / n;
    let mean_w = centers
        .iter()
        .map(|p| p[3 - axis_idx(u_axis) - axis_idx(v_axis)])
        .sum::<f64>()
        / n;
    let radii: Vec<f64> = centers
        .iter()
        .map(|p| (coord(*p, u_axis) - mean_u).hypot(coord(*p, v_axis) - mean_v))
        .collect();
    let mean_r = radii.iter().sum::<f64>() / n;
    if mean_r < 1.0 {
        return None;
    }
    if radii.iter().all(|r| (r - mean_r).abs() <= 0.15) {
        let mut c = [0.0; 3];
        c[axis_idx(u_axis)] = mean_u;
        c[axis_idx(v_axis)] = mean_v;
        c[3 - axis_idx(u_axis) - axis_idx(v_axis)] = mean_w;
        Some((c, mean_r))
    } else {
        None
    }
}

fn is_axis_aligned_rectangle(
    centers: &[[f64; 3]],
    u_axis: CoordAxis,
    v_axis: CoordAxis,
) -> bool {
    if centers.len() != 4 {
        return false;
    }
    let mut us: Vec<f64> = centers.iter().map(|p| coord(*p, u_axis)).collect();
    let mut vs: Vec<f64> = centers.iter().map(|p| coord(*p, v_axis)).collect();
    us.sort_by(f64::total_cmp);
    vs.sort_by(f64::total_cmp);
    us.dedup_by(|a, b| (*a - *b).abs() <= COORD_MERGE_MM);
    vs.dedup_by(|a, b| (*a - *b).abs() <= COORD_MERGE_MM);
    us.len() == 2 && vs.len() == 2
}

fn resolve_dim_input_mm(graph: &CanonicalGraph, input: &DimInput) -> Option<f64> {
    match input {
        DimInput::Literal(q) => Some(q.canonical_value()),
        DimInput::Param { param_id } => graph
            .parameters
            .get(&param_id.0)
            .and_then(|p| match &p.value {
                cad_ir::IrValue::Quantity(q) => Some(q.canonical_value()),
                cad_ir::IrValue::Scalar(v) => Some(*v),
                _ => None,
            }),
        DimInput::NodeOutput { .. } => None,
    }
}

fn resolve_dim_input_deg(graph: &CanonicalGraph, input: &DimInput) -> Option<f64> {
    resolve_dim_input_mm(graph, input).map(|rad_or_deg| {
        if rad_or_deg.abs() <= std::f64::consts::TAU + 0.01 {
            rad_or_deg.to_degrees()
        } else {
            rad_or_deg
        }
    })
}

fn parse_metric_thread_nominal(designation: &str) -> Option<f64> {
    let trimmed = designation.trim().to_ascii_uppercase();
    let rest = trimmed.strip_prefix('M')?;
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    digits.parse::<f64>().ok().filter(|v| *v > 0.0)
}

fn extreme_plane_anchors(
    snapshot: Option<&TopoSnapshot>,
    axis: CoordAxis,
    min_val: f64,
    max_val: f64,
) -> Vec<TopoRef> {
    let mut anchors = Vec::new();
    if let Some(a) = find_datum_plane_ref(snapshot, axis, min_val) {
        anchors.push(a);
    }
    if let Some(b) = find_datum_plane_ref(snapshot, axis, max_val) {
        anchors.push(b);
    }
    anchors
}

fn find_datum_plane_ref(
    snapshot: Option<&TopoSnapshot>,
    axis: CoordAxis,
    target_coord: f64,
) -> Option<TopoRef> {
    let snap = snapshot?;
    let idx = axis_idx(axis);
    snap.candidates
        .iter()
        .filter(|c| {
            c.fingerprint.entity_kind == EntityKind::Face
                && c.fingerprint.surface_class == Some(SurfaceClass::Plane)
                && c.fingerprint
                    .normal_or_axis
                    .is_some_and(|n| n[idx].abs() >= AXIS_COS_TOL)
                && (c.fingerprint.centroid_mm[idx] - target_coord).abs() <= 0.25
        })
        .max_by(|a, b| {
            a.fingerprint
                .area_or_length_mm
                .total_cmp(&b.fingerprint.area_or_length_mm)
        })
        .map(|c| TopoRef::Lineage(c.to_lineage_ref()))
}

fn find_matching_cylinder_topo(
    snapshot: Option<&TopoSnapshot>,
    midpoint: [f64; 3],
    axis_dir: [f64; 3],
    radius_mm: f64,
) -> Option<(TopoEntityId, TopoRef)> {
    let snap = snapshot?;
    snap.candidates
        .iter()
        .filter(|c| {
            c.fingerprint.entity_kind == EntityKind::Face
                && c.fingerprint.surface_class == Some(SurfaceClass::Cylinder)
                && c.fingerprint
                    .radius_mm
                    .is_some_and(|r| (r - radius_mm).abs() <= 0.15)
                && c.fingerprint
                    .normal_or_axis
                    .is_some_and(|a| dot3(a, axis_dir).abs() >= AXIS_COS_TOL)
        })
        .min_by(|a, b| {
            let da = norm3(sub3(a.fingerprint.centroid_mm, midpoint));
            let db = norm3(sub3(b.fingerprint.centroid_mm, midpoint));
            da.total_cmp(&db)
        })
        .filter(|c| norm3(sub3(c.fingerprint.centroid_mm, midpoint)) <= radius_mm * 2.5 + 1.0)
        .map(|c| (c.entity_id.clone(), TopoRef::Lineage(c.to_lineage_ref())))
}

fn find_nearest_face_ref(
    snapshot: Option<&TopoSnapshot>,
    point: [f64; 3],
    surface_class: Option<SurfaceClass>,
) -> Option<TopoRef> {
    let snap = snapshot?;
    snap.candidates
        .iter()
        .filter(|c| {
            c.fingerprint.entity_kind == EntityKind::Face
                && surface_class.is_none_or(|cls| c.fingerprint.surface_class == Some(cls))
        })
        .min_by(|a, b| {
            let da = norm3(sub3(a.fingerprint.centroid_mm, point));
            let db = norm3(sub3(b.fingerprint.centroid_mm, point));
            da.total_cmp(&db)
        })
        .map(|c| TopoRef::Lineage(c.to_lineage_ref()))
}

fn canonicalize_axis(dir: [f64; 3]) -> [f64; 3] {
    let d = normalize3(dir).unwrap_or([0.0, 0.0, 1.0]);
    if d[2] < -EPS || (d[2].abs() <= EPS && d[1] < -EPS) || (d[2].abs() <= EPS && d[1].abs() <= EPS && d[0] < 0.0) {
        scale3(d, -1.0)
    } else {
        d
    }
}

fn point_to_line_distance(point: [f64; 3], line_origin: [f64; 3], line_dir: [f64; 3]) -> f64 {
    let rel = sub3(point, line_origin);
    let perp = sub3(rel, scale3(line_dir, dot3(rel, line_dir)));
    norm3(perp)
}

pub(crate) fn principal_axis_of(dir: [f64; 3]) -> Option<CoordAxis> {
    let d = normalize3(dir).ok()?;
    if d[0].abs() >= AXIS_COS_TOL {
        Some(CoordAxis::X)
    } else if d[1].abs() >= AXIS_COS_TOL {
        Some(CoordAxis::Y)
    } else if d[2].abs() >= AXIS_COS_TOL {
        Some(CoordAxis::Z)
    } else {
        None
    }
}

fn axis_bucket_key(dir: [f64; 3]) -> String {
    match principal_axis_of(dir) {
        Some(ax) => axis_name(ax).to_owned(),
        None => format!(
            "{:.1}_{:.1}_{:.1}",
            dir[0] * 10.0,
            dir[1] * 10.0,
            dir[2] * 10.0
        ),
    }
}

pub(crate) fn axis_idx(axis: CoordAxis) -> usize {
    match axis {
        CoordAxis::X => 0,
        CoordAxis::Y => 1,
        CoordAxis::Z => 2,
    }
}

pub(crate) fn axis_unit(axis: CoordAxis) -> [f64; 3] {
    match axis {
        CoordAxis::X => [1.0, 0.0, 0.0],
        CoordAxis::Y => [0.0, 1.0, 0.0],
        CoordAxis::Z => [0.0, 0.0, 1.0],
    }
}

fn axis_name(axis: CoordAxis) -> &'static str {
    match axis {
        CoordAxis::X => "x",
        CoordAxis::Y => "y",
        CoordAxis::Z => "z",
    }
}

fn coord(p: [f64; 3], axis: CoordAxis) -> f64 {
    p[axis_idx(axis)]
}

fn transverse_axes(axis: CoordAxis) -> (CoordAxis, CoordAxis) {
    match axis {
        CoordAxis::X => (CoordAxis::Y, CoordAxis::Z),
        CoordAxis::Y => (CoordAxis::X, CoordAxis::Z),
        CoordAxis::Z => (CoordAxis::X, CoordAxis::Y),
    }
}

fn other_transverse(primary: CoordAxis, one: CoordAxis) -> CoordAxis {
    let (a, b) = transverse_axes(primary);
    if one == a { b } else { a }
}

pub(crate) fn round_mm(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

pub(crate) fn format_clean_mm(v: f64) -> String {
    let rounded = round_mm(v);
    if (rounded - rounded.round()).abs() <= 1.0e-6 {
        format!("{}", rounded.round() as i64)
    } else if (rounded * 10.0 - (rounded * 10.0).round()).abs() <= 1.0e-6 {
        format!("{rounded:.1}")
    } else {
        format!("{rounded:.2}")
    }
}
