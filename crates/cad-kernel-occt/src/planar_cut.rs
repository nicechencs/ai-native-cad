//! Boundary reconstruction for a planar stock and a planar cutting tool.
use super::{
    BRepEdge, BRepFace, CsgNode, SurfaceType, cross, dot3, make_line_edge, norm, ortho_basis,
    point_in_polygon_2d, project_to_2d, retriangulate_face_in_place, scale3, sub,
};
use std::collections::{BTreeMap, BTreeSet};

const EPS: f64 = 1e-7;
type Point = [f64; 3];
type Key = [i64; 3];
type Edge = (Key, Key);

#[derive(Clone, Copy)]
struct Plane {
    normal: Point,
    offset: f64,
}

impl Plane {
    fn distance(self, p: Point) -> f64 {
        dot3(self.normal, p) - self.offset
    }

    fn reversed(self) -> Self {
        Self {
            normal: scale3(self.normal, -1.),
            offset: -self.offset,
        }
    }

    fn coincides(self, other: Self) -> bool {
        norm(sub(self.normal, other.normal)) <= EPS && (self.offset - other.offset).abs() <= EPS
    }
}

struct Patch<'a> {
    plane: Plane,
    source: &'a BRepFace,
    ring: Vec<Point>,
}

pub(super) fn cut_preserving_disjoint(
    stock: &[BRepFace],
    stock_edges: &[BRepEdge],
    tool: &[BRepFace],
    result: &CsgNode,
) -> Option<(Vec<BRepFace>, Vec<BRepEdge>)> {
    if tool.is_empty() || stock.is_empty() {
        return cut(stock, tool, result);
    }
    let tool_bb = faces_bbox(tool)?;
    let n = stock.len();
    let face_bbs: Vec<([f64; 3], [f64; 3])> = stock.iter().map(face_bbox).collect();

    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let mut key_owner: BTreeMap<Key, usize> = BTreeMap::new();
    for (fi, face) in stock.iter().enumerate() {
        for ring in std::iter::once(&face.outer_loop)
            .chain(face.top_loop.iter())
            .chain(&face.inner_loops)
        {
            for &p in ring {
                let k = point_key(p);
                if let Some(&other) = key_owner.get(&k) {
                    let ra = find(&mut parent, fi);
                    let rb = find(&mut parent, other);
                    if ra != rb {
                        parent[rb] = ra;
                    }
                } else {
                    key_owner.insert(k, fi);
                }
            }
        }
    }
    for i in 0..n {
        for j in (i + 1)..n {
            if bboxes_overlap(face_bbs[i].0, face_bbs[i].1, face_bbs[j].0, face_bbs[j].1, 1e-4) {
                let ra = find(&mut parent, i);
                let rb = find(&mut parent, j);
                if ra != rb {
                    parent[rb] = ra;
                }
            }
        }
    }

    let mut active_roots = BTreeSet::new();
    for (i, &(fmin, fmax)) in face_bbs.iter().enumerate() {
        if bboxes_overlap(fmin, fmax, tool_bb.0, tool_bb.1, 1e-3) {
            active_roots.insert(find(&mut parent, i));
        }
    }

    let mut active_faces = Vec::new();
    let mut untouched_faces = Vec::new();
    for (i, face) in stock.iter().enumerate() {
        if active_roots.contains(&find(&mut parent, i)) {
            active_faces.push(face.clone());
        } else {
            untouched_faces.push(face.clone());
        }
    }

    if untouched_faces.is_empty() {
        return cut(stock, tool, result);
    }
    if active_faces.is_empty() {
        let mut comp_bbs: BTreeMap<usize, ([f64; 3], [f64; 3])> = BTreeMap::new();
        for (i, &(fmin, fmax)) in face_bbs.iter().enumerate() {
            let root = find(&mut parent, i);
            comp_bbs
                .entry(root)
                .and_modify(|(cmin, cmax)| {
                    for k in 0..3 {
                        cmin[k] = cmin[k].min(fmin[k]);
                        cmax[k] = cmax[k].max(fmax[k]);
                    }
                })
                .or_insert((fmin, fmax));
        }
        if comp_bbs
            .values()
            .any(|&(cmin, cmax)| bboxes_overlap(cmin, cmax, tool_bb.0, tool_bb.1, 1e-3))
        {
            return None;
        }
        return Some((stock.to_vec(), stock_edges.to_vec()));
    }

    let (mut cut_faces, mut cut_edges) = cut(&active_faces, tool, result)?;
    let mut untouched_keys: BTreeSet<Key> = BTreeSet::new();
    for face in &untouched_faces {
        for ring in std::iter::once(&face.outer_loop)
            .chain(face.top_loop.iter())
            .chain(&face.inner_loops)
        {
            for &p in ring {
                untouched_keys.insert(point_key(p));
            }
        }
        for &p in face.vertices.as_chunks::<3>().0 {
            untouched_keys.insert(point_key(p));
        }
    }
    for edge in stock_edges {
        if edge
            .polyline
            .as_chunks::<3>()
            .0
            .iter()
            .any(|&p| untouched_keys.contains(&point_key(p)))
        {
            cut_edges.push(edge.clone());
        }
    }
    cut_faces.extend(untouched_faces);
    Some((cut_faces, cut_edges))
}

fn face_bbox(face: &BRepFace) -> ([f64; 3], [f64; 3]) {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for p in face
        .outer_loop
        .iter()
        .chain(face.top_loop.iter().flatten())
        .chain(face.inner_loops.iter().flatten())
        .chain(face.vertices.as_chunks::<3>().0)
    {
        for k in 0..3 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    (min, max)
}

pub(super) fn cut(
    stock: &[BRepFace],
    tool: &[BRepFace],
    result: &CsgNode,
) -> Option<(Vec<BRepFace>, Vec<BRepEdge>)> {
    let mut patches = Vec::with_capacity(stock.len() + tool.len());
    for face in stock.iter().chain(tool) {
        patches.extend(face_to_patches(face)?);
    }
    let patch_bbs: Vec<([f64; 3], [f64; 3])> =
        patches.iter().map(|p| ring_bbox(&p.ring)).collect();

    let mut planes: Vec<(Plane, [f64; 3], [f64; 3])> = Vec::new();
    for (patch, &(pmin, pmax)) in patches.iter().zip(&patch_bbs) {
        if let Some((_, p_min, p_max)) = planes
            .iter_mut()
            .find(|(p, _, _)| p.coincides(patch.plane) || p.coincides(patch.plane.reversed()))
        {
            for k in 0..3 {
                p_min[k] = p_min[k].min(pmin[k]);
                p_max[k] = p_max[k].max(pmax[k]);
            }
        } else {
            planes.push((patch.plane, pmin, pmax));
        }
    }

    // Splitting at every supporting plane makes occupancy constant on each side
    // of a fragment. Discard both buried stock faces and cutter faces outside stock.
    let mut groups: Vec<(Plane, Vec<Patch<'_>>)> = Vec::new();
    for (patch, (pmin, pmax)) in patches.into_iter().zip(patch_bbs) {
        let mut pieces = vec![patch.ring];
        for &(plane, pl_min, pl_max) in &planes {
            if !bboxes_overlap(pmin, pmax, pl_min, pl_max, 1e-3)
                || plane.coincides(patch.plane)
                || plane.coincides(patch.plane.reversed())
            {
                continue;
            }
            pieces = pieces
                .into_iter()
                .flat_map(|ring| split(ring, plane))
                .collect();
            if pieces.len() > 4096 {
                return None;
            }
        }
        for mut ring in pieces {
            let center = mean_point(&ring);
            let plane = patch.plane;
            let front = result.contains(std::array::from_fn(|i| {
                center[i] + plane.normal[i] * (4. * EPS)
            }));
            let back = result.contains(std::array::from_fn(|i| {
                center[i] - plane.normal[i] * (4. * EPS)
            }));
            let outward = match (front, back) {
                (false, true) => plane,
                (true, false) => {
                    ring.reverse();
                    plane.reversed()
                }
                _ => continue,
            };
            let piece = Patch {
                plane: outward,
                source: patch.source,
                ring,
            };
            if let Some((_, group)) = groups
                .iter_mut()
                .find(|(plane, _)| plane.coincides(outward))
            {
                group.push(piece);
            } else {
                groups.push((outward, vec![piece]));
            }
        }
    }

    let points: BTreeMap<_, _> = groups
        .iter()
        .flat_map(|(_, patches)| patches)
        .flat_map(|patch| &patch.ring)
        .map(|&p| (point_key(p), p))
        .collect();
    let mut faces = Vec::new();
    for (plane, patches) in groups {
        faces.extend(merge_plane(plane, patches, &points)?);
    }
    let edges = closed_edges(&faces)?;
    Some((faces, edges))
}

fn mean_point(points: &[Point]) -> Point {
    std::array::from_fn(|i| points.iter().map(|p| p[i]).sum::<f64>() / points.len() as f64)
}

fn point_key(p: Point) -> Key {
    p.map(|v| (v / EPS).round() as i64)
}

fn ring_edges<P: Copy>(ring: &[P]) -> impl Iterator<Item = (P, P)> + '_ {
    ring.iter()
        .copied()
        .zip(ring.iter().copied().cycle().skip(1))
}

fn area_vector(ring: &[Point]) -> Point {
    let origin = ring[0];
    ring_edges(ring)
        .map(|(a, b)| cross(sub(a, origin), sub(b, origin)))
        .fold([0.; 3], |a, b| std::array::from_fn(|i| a[i] + b[i]))
}

fn ring_bbox(ring: &[Point]) -> ([f64; 3], [f64; 3]) {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for p in ring {
        for k in 0..3 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    (min, max)
}

fn faces_bbox(faces: &[BRepFace]) -> Option<([f64; 3], [f64; 3])> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for face in faces {
        for p in &face.outer_loop {
            any = true;
            for k in 0..3 {
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
        }
    }
    any.then_some((min, max))
}

fn bboxes_overlap(
    a_min: [f64; 3],
    a_max: [f64; 3],
    b_min: [f64; 3],
    b_max: [f64; 3],
    margin: f64,
) -> bool {
    (0..3).all(|k| a_min[k] <= b_max[k] + margin && a_max[k] >= b_min[k] - margin)
}

fn face_to_patches(face: &BRepFace) -> Option<Vec<Patch<'_>>> {
    if let Some(patch) = convex_patch(face) {
        return Some(vec![patch]);
    }
    if face.surface_type != SurfaceType::Plane
        || face.top_loop.is_some()
        || face.outer_loop.len() < 3
        || face.indices.is_empty()
        || face.vertices.len() < 9
    {
        return None;
    }
    let hint_len = norm(face.normal_hint);
    if hint_len < EPS {
        return None;
    }
    let normal = scale3(face.normal_hint, 1.0 / hint_len);
    let plane = Plane {
        normal,
        offset: dot3(normal, face.outer_loop[0]),
    };
    let verts = face.vertices.as_chunks::<3>().0;
    if verts.iter().any(|&p| plane.distance(p).abs() > 1e-5) {
        return None;
    }
    let mut tris = Vec::new();
    for &tri in face.indices.as_chunks::<3>().0 {
        let (Some(&a), Some(&b), Some(&c)) = (
            verts.get(tri[0] as usize),
            verts.get(tri[1] as usize),
            verts.get(tri[2] as usize),
        ) else {
            return None;
        };
        let area = cross(sub(b, a), sub(c, a));
        if norm(area) <= EPS * EPS {
            continue;
        }
        let ring = if dot3(area, normal) >= 0.0 {
            vec![a, b, c]
        } else {
            vec![a, c, b]
        };
        tris.push(Patch {
            plane,
            source: face,
            ring,
        });
    }
    (!tris.is_empty()).then_some(tris)
}

fn convex_patch(face: &BRepFace) -> Option<Patch<'_>> {
    if face.surface_type != SurfaceType::Plane
        || face.top_loop.is_some()
        || !face.inner_loops.is_empty()
        || face.outer_loop.len() < 3
    {
        return None;
    }
    let mut ring = face.outer_loop.clone();
    let area = area_vector(&ring);
    if norm(area) < EPS * EPS {
        return None;
    }
    let mut normal = scale3(area, 1. / norm(area));
    if dot3(normal, face.normal_hint) < 0. {
        normal = scale3(normal, -1.);
        ring.reverse();
    }
    let plane = Plane {
        normal,
        offset: dot3(normal, ring[0]),
    };
    if ring.iter().any(|&p| plane.distance(p).abs() > EPS)
        || ring_edges(&ring).any(|(a, b)| {
            let direction = sub(b, a);
            ring.iter()
                .any(|&p| dot3(cross(direction, sub(p, a)), normal) < -EPS)
        })
    {
        return None;
    }
    Some(Patch {
        plane,
        source: face,
        ring,
    })
}

fn split(ring: Vec<Point>, plane: Plane) -> Vec<Vec<Point>> {
    let distances: Vec<_> = ring.iter().map(|&p| plane.distance(p)).collect();
    if !distances.iter().any(|&d| d > EPS) || !distances.iter().any(|&d| d < -EPS) {
        return vec![ring];
    }
    let mut front = Vec::new();
    let mut back = Vec::new();
    for ((a, b), (da, db)) in ring_edges(&ring).zip(ring_edges(&distances)) {
        if da >= -EPS {
            front.push(a);
        }
        if da <= EPS {
            back.push(a);
        }
        if (da > EPS && db < -EPS) || (da < -EPS && db > EPS) {
            let t = da / (da - db);
            let p = std::array::from_fn(|i| a[i] + t * (b[i] - a[i]));
            front.push(p);
            back.push(p);
        }
    }
    vec![front, back]
}

// Split every segment where it meets another patch, including T-junctions on a plane.
fn subdivide(ring: &[Point], points: &BTreeMap<Key, Point>) -> Vec<Key> {
    let mut subdivided = Vec::new();
    for (a, b) in ring_edges(ring) {
        let d = sub(b, a);
        let length = norm(d);
        if length <= EPS {
            continue;
        }
        let unit = scale3(d, 1. / length);
        let mut interior: Vec<_> = points
            .iter()
            .filter_map(|(&key, &p)| {
                let v = sub(p, a);
                let position = dot3(v, unit);
                (position > EPS && position < length - EPS && norm(cross(v, unit)) < EPS)
                    .then_some((position, key))
            })
            .collect();
        interior.sort_by(|a, b| a.0.total_cmp(&b.0));
        subdivided.push(point_key(a));
        subdivided.extend(interior.into_iter().map(|(_, key)| key));
    }
    subdivided
}

fn merge_plane(
    plane: Plane,
    patches: Vec<Patch<'_>>,
    points: &BTreeMap<Key, Point>,
) -> Option<Vec<BRepFace>> {
    let mut seen = BTreeSet::new();
    let mut boundary = BTreeSet::new();
    for patch in &patches {
        let mut ring = subdivide(&patch.ring, points);
        let start = ring.iter().enumerate().min_by_key(|(_, p)| *p)?.0;
        ring.rotate_left(start);
        if !seen.insert(ring.clone()) {
            continue;
        }
        for (a, b) in ring_edges(&ring) {
            if !boundary.remove(&(b, a)) && !boundary.insert((a, b)) {
                return None;
            }
        }
    }
    let mut next = BTreeMap::new();
    for (a, b) in boundary {
        if next.insert(a, b).is_some() {
            return None;
        }
    }
    let mut outers = Vec::new();
    let mut holes = Vec::new();
    while let Some((&start, _)) = next.first_key_value() {
        let mut current = start;
        let mut ring = Vec::new();
        loop {
            ring.push(points[&current]);
            current = next.remove(&current)?;
            if current == start {
                break;
            }
        }
        if ring.len() < 3 {
            return None;
        }
        let winding = dot3(area_vector(&ring), plane.normal);
        if winding > EPS * EPS {
            outers.push(ring);
        } else if winding < -EPS * EPS {
            holes.push(ring);
        } else {
            return None;
        }
    }
    let (u, v) = ortho_basis(plane.normal);
    let project = |p| project_to_2d(p, [0.; 3], u, v);
    outers.sort_by(|a, b| norm(area_vector(a)).total_cmp(&norm(area_vector(b))));
    let mut faces = Vec::new();
    for (index, ring) in outers.into_iter().enumerate() {
        let projected: Vec<_> = ring.iter().copied().map(project).collect();
        let mut inner = Vec::new();
        holes.retain(|hole| {
            let [x, y] = project(hole[0]);
            if point_in_polygon_2d(x, y, &projected) {
                inner.push(hole.clone());
                false
            } else {
                true
            }
        });
        let projected_holes: Vec<Vec<_>> = inner
            .iter()
            .map(|hole| hole.iter().copied().map(project).collect())
            .collect();
        let sources: Vec<_> = patches
            .iter()
            .filter_map(|patch| {
                let [x, y] = project(mean_point(&patch.ring));
                (point_in_polygon_2d(x, y, &projected)
                    && !projected_holes
                        .iter()
                        .any(|hole| point_in_polygon_2d(x, y, hole)))
                .then_some(patch.source)
            })
            .collect();
        let mut face = (*sources.first()?).clone();
        if index != 0 {
            face.face_id = format!("{}_split{index}", face.face_id);
        }
        face.center_hint = mean_point(&ring);
        face.normal_hint = plane.normal;
        face.radius_hint = None;
        face.outer_loop = ring;
        face.inner_loops = inner;
        face.exact_interface = sources.iter().all(|source| source.exact_interface);
        face.provenance_tags = sources
            .iter()
            .flat_map(|source| source.provenance_tags.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let deflection_mm = face.discretization_deflection_mm();
        face.set_discretization_deflection_mm(deflection_mm);
        retriangulate_face_in_place(&mut face);
        if face.indices.is_empty() {
            return None;
        }
        faces.push(face);
    }
    holes.is_empty().then_some(faces)
}

fn closed_edges(faces: &[BRepFace]) -> Option<Vec<BRepEdge>> {
    let mut uses = BTreeMap::<Edge, (BRepEdge, usize, i32)>::new();
    for face in faces {
        for ring in std::iter::once(&face.outer_loop).chain(&face.inner_loops) {
            for (a, b) in ring_edges(ring) {
                let (ka, kb) = (point_key(a), point_key(b));
                if ka == kb {
                    return None;
                }
                let (key, direction) = if ka < kb {
                    ((ka, kb), 1)
                } else {
                    ((kb, ka), -1)
                };
                let next = uses.len();
                let entry = uses.entry(key).or_insert_with(|| {
                    let mut edge =
                        make_line_edge(&format!("planar_cut_edge_{next}"), a, b, face.ast_span);
                    edge.provenance_tags = face.provenance_tags.clone();
                    (edge, 0, 0)
                });
                entry.1 += 1;
                entry.2 += direction;
            }
        }
    }
    if uses.is_empty()
        || uses
            .values()
            .any(|(_, count, direction)| (*count, *direction) != (2, 0))
    {
        return None;
    }
    Some(uses.into_values().map(|(edge, _, _)| edge).collect())
}
