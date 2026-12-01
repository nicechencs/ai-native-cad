//! 2D spatial obstacle field for deterministic collision-free dimension layout.
//!
//! All coordinates are in paper millimetres (lower-left origin, +Y up).
//! The [`ObstacleField2D`] trait isolates layout optimization from the backing
//! acceleration structure so small/medium sheets use a fast CPU uniform grid
//! while massive assembly sheets can swap in a GPU 2D SDF backend.

use std::collections::HashMap;

use cad_math::{dot2, sub2};

pub type Point2 = [f64; 2];

const EPS: f64 = 1.0e-9;
const DEFAULT_CELL_MM: f64 = 8.0;

/// Axis-aligned 2D rectangle in paper millimetres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect2 {
    pub min: Point2,
    pub max: Point2,
}

impl Rect2 {
    pub const EMPTY: Self = Self {
        min: [f64::INFINITY, f64::INFINITY],
        max: [f64::NEG_INFINITY, f64::NEG_INFINITY],
    };

    pub fn new(min: Point2, max: Point2) -> Self {
        Self {
            min: [min[0].min(max[0]), min[1].min(max[1])],
            max: [min[0].max(max[0]), min[1].max(max[1])],
        }
    }

    pub fn from_center_size(center: Point2, width: f64, height: f64) -> Self {
        let hw = width.abs() * 0.5;
        let hh = height.abs() * 0.5;
        Self {
            min: [center[0] - hw, center[1] - hh],
            max: [center[0] + hw, center[1] + hh],
        }
    }

    pub fn is_valid(self) -> bool {
        self.min[0].is_finite()
            && self.min[1].is_finite()
            && self.max[0].is_finite()
            && self.max[1].is_finite()
            && self.min[0] <= self.max[0]
            && self.min[1] <= self.max[1]
    }

    pub fn width(self) -> f64 {
        (self.max[0] - self.min[0]).max(0.0)
    }

    pub fn height(self) -> f64 {
        (self.max[1] - self.min[1]).max(0.0)
    }

    pub fn center(self) -> Point2 {
        [
            (self.min[0] + self.max[0]) * 0.5,
            (self.min[1] + self.max[1]) * 0.5,
        ]
    }

    pub fn expand(self, margin: f64) -> Self {
        if !self.is_valid() {
            return self;
        }
        Self {
            min: [self.min[0] - margin, self.min[1] - margin],
            max: [self.max[0] + margin, self.max[1] + margin],
        }
    }

    pub fn union(self, other: Self) -> Self {
        if !self.is_valid() {
            return other;
        }
        if !other.is_valid() {
            return self;
        }
        Self {
            min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
            max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
        }
    }

    pub fn include_point(&mut self, point: Point2) {
        if point[0].is_finite() && point[1].is_finite() {
            self.min[0] = self.min[0].min(point[0]);
            self.min[1] = self.min[1].min(point[1]);
            self.max[0] = self.max[0].max(point[0]);
            self.max[1] = self.max[1].max(point[1]);
        }
    }

    /// Positive-area intersection check (touching edges do not count as overlap).
    pub fn overlaps(self, other: Self) -> bool {
        self.is_valid()
            && other.is_valid()
            && self.min[0] + 1.0e-5 < other.max[0]
            && other.min[0] + 1.0e-5 < self.max[0]
            && self.min[1] + 1.0e-5 < other.max[1]
            && other.min[1] + 1.0e-5 < self.max[1]
    }

    pub fn contains_rect(self, inner: Self) -> bool {
        self.is_valid()
            && inner.is_valid()
            && inner.min[0] >= self.min[0] - 1.0e-5
            && inner.min[1] >= self.min[1] - 1.0e-5
            && inner.max[0] <= self.max[0] + 1.0e-5
            && inner.max[1] <= self.max[1] + 1.0e-5
    }

    pub fn overlap_area(self, other: Self) -> f64 {
        if !self.overlaps(other) {
            return 0.0;
        }
        let dx = (self.max[0].min(other.max[0]) - self.min[0].max(other.min[0])).max(0.0);
        let dy = (self.max[1].min(other.max[1]) - self.min[1].max(other.min[1])).max(0.0);
        dx * dy
    }

    pub fn distance_to_rect(self, other: Self) -> f64 {
        if !self.is_valid() || !other.is_valid() {
            return f64::INFINITY;
        }
        let dx = (self.min[0] - other.max[0])
            .max(other.min[0] - self.max[0])
            .max(0.0);
        let dy = (self.min[1] - other.max[1])
            .max(other.min[1] - self.max[1])
            .max(0.0);
        dx.hypot(dy)
    }
}

/// Semantic category of a 2D sheet obstacle for weighted collision scoring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObstacleKind {
    Contour,
    HiddenContour,
    Hatch,
    Centerline,
    DimLine,
    DimText,
    ViewBounds,
    TitleBlock,
    Notes,
    Symbol,
}

impl ObstacleKind {
    fn text_overlap_weight(self) -> f64 {
        match self {
            Self::DimText | Self::TitleBlock | Self::Notes | Self::Symbol => 1200.0,
            Self::Contour => 1000.0,
            Self::ViewBounds => 600.0,
            Self::DimLine => 500.0,
            Self::HiddenContour | Self::Hatch => 350.0,
            Self::Centerline => 60.0,
        }
    }

    fn leader_crossing_weight(self) -> f64 {
        match self {
            Self::DimText | Self::TitleBlock | Self::Notes | Self::Symbol => 900.0,
            Self::DimLine => 400.0,
            Self::Contour => 150.0,
            Self::HiddenContour | Self::Hatch => 70.0,
            Self::ViewBounds => 40.0,
            Self::Centerline => 15.0,
        }
    }

    fn is_hard_text_blocker(self) -> bool {
        matches!(
            self,
            Self::DimText
                | Self::Contour
                | Self::TitleBlock
                | Self::Notes
                | Self::Symbol
                | Self::DimLine
        )
    }
}

/// Backend-agnostic 2D spatial obstacle query interface.
pub trait ObstacleField2D: Send + Sync {
    fn insert_segment(&mut self, a: Point2, b: Point2, kind: ObstacleKind);
    fn insert_rect(&mut self, rect: Rect2, kind: ObstacleKind);
    fn rect_overlap_score(&self, rect: Rect2) -> f64;
    fn rect_has_hard_overlap(&self, rect: Rect2) -> bool;
    fn segment_crossing_score(&self, a: Point2, b: Point2, trim_start_mm: f64) -> f64;
    fn segment_count(&self) -> usize;
    fn rect_count(&self) -> usize;
}

#[derive(Debug, Clone, Copy)]
struct ObstacleSegment {
    a: Point2,
    b: Point2,
    bounds: Rect2,
    kind: ObstacleKind,
}

#[derive(Debug, Clone, Copy)]
struct ObstacleRect {
    rect: Rect2,
    kind: ObstacleKind,
}

/// Uniform-grid 2D spatial index optimized for engineering drawing collision queries.
#[derive(Debug, Clone)]
pub struct CpuGridObstacleField {
    cell_size: f64,
    segments: Vec<ObstacleSegment>,
    rects: Vec<ObstacleRect>,
    seg_cells: HashMap<(i32, i32), Vec<usize>>,
    rect_cells: HashMap<(i32, i32), Vec<usize>>,
}

impl Default for CpuGridObstacleField {
    fn default() -> Self {
        Self::new(DEFAULT_CELL_MM)
    }
}

impl CpuGridObstacleField {
    pub fn new(cell_size_mm: f64) -> Self {
        let cell_size = if cell_size_mm.is_finite() && cell_size_mm >= 1.0 {
            cell_size_mm
        } else {
            DEFAULT_CELL_MM
        };
        Self {
            cell_size,
            segments: Vec::new(),
            rects: Vec::new(),
            seg_cells: HashMap::new(),
            rect_cells: HashMap::new(),
        }
    }

    fn cell_range(&self, rect: Rect2) -> (i32, i32, i32, i32) {
        let ix0 = (rect.min[0] / self.cell_size).floor() as i32;
        let iy0 = (rect.min[1] / self.cell_size).floor() as i32;
        let ix1 = (rect.max[0] / self.cell_size).floor() as i32;
        let iy1 = (rect.max[1] / self.cell_size).floor() as i32;
        (ix0, iy0, ix1, iy1)
    }

    fn collect_candidate_indices(
        &self,
        rect: Rect2,
        map: &HashMap<(i32, i32), Vec<usize>>,
    ) -> Vec<usize> {
        let (ix0, iy0, ix1, iy1) = self.cell_range(rect);
        let mut indices = Vec::new();
        for ix in ix0..=ix1 {
            for iy in iy0..=iy1 {
                if let Some(bucket) = map.get(&(ix, iy)) {
                    indices.extend_from_slice(bucket);
                }
            }
        }
        indices.sort_unstable();
        indices.dedup();
        indices
    }
}

impl ObstacleField2D for CpuGridObstacleField {
    fn insert_segment(&mut self, a: Point2, b: Point2, kind: ObstacleKind) {
        if !a.into_iter().chain(b).all(f64::is_finite) {
            return;
        }
        let d = sub2(b, a);
        if d[0].hypot(d[1]) <= 1.0e-6 {
            return;
        }
        let bounds = Rect2::new(a, b);
        let idx = self.segments.len();
        self.segments.push(ObstacleSegment { a, b, bounds, kind });
        let (ix0, iy0, ix1, iy1) = self.cell_range(bounds);
        for ix in ix0..=ix1 {
            for iy in iy0..=iy1 {
                self.seg_cells.entry((ix, iy)).or_default().push(idx);
            }
        }
    }

    fn insert_rect(&mut self, rect: Rect2, kind: ObstacleKind) {
        if !rect.is_valid() {
            return;
        }
        let idx = self.rects.len();
        self.rects.push(ObstacleRect { rect, kind });
        let (ix0, iy0, ix1, iy1) = self.cell_range(rect);
        for ix in ix0..=ix1 {
            for iy in iy0..=iy1 {
                self.rect_cells.entry((ix, iy)).or_default().push(idx);
            }
        }
    }

    fn rect_overlap_score(&self, rect: Rect2) -> f64 {
        if !rect.is_valid() {
            return 0.0;
        }
        let mut score = 0.0;
        for idx in self.collect_candidate_indices(rect, &self.rect_cells) {
            let entry = &self.rects[idx];
            if rect.overlaps(entry.rect) {
                let area = rect.overlap_area(entry.rect).max(1.0);
                score += entry.kind.text_overlap_weight() * (1.0 + area * 0.05);
            }
        }
        for idx in self.collect_candidate_indices(rect, &self.seg_cells) {
            let seg = &self.segments[idx];
            if rect.overlaps(seg.bounds) && segment_intersects_rect(seg.a, seg.b, rect) {
                score += seg.kind.text_overlap_weight();
            }
        }
        score
    }

    fn rect_has_hard_overlap(&self, rect: Rect2) -> bool {
        if !rect.is_valid() {
            return false;
        }
        for idx in self.collect_candidate_indices(rect, &self.rect_cells) {
            let entry = &self.rects[idx];
            if entry.kind.is_hard_text_blocker() && rect.overlaps(entry.rect) {
                return true;
            }
        }
        for idx in self.collect_candidate_indices(rect, &self.seg_cells) {
            let seg = &self.segments[idx];
            if seg.kind.is_hard_text_blocker()
                && rect.overlaps(seg.bounds)
                && segment_intersects_rect(seg.a, seg.b, rect)
            {
                return true;
            }
        }
        false
    }

    fn segment_crossing_score(&self, a: Point2, b: Point2, trim_start_mm: f64) -> f64 {
        let delta = sub2(b, a);
        let len = delta[0].hypot(delta[1]);
        if !len.is_finite() || len <= trim_start_mm + 1.0e-5 {
            return 0.0;
        }
        let t0 = (trim_start_mm / len).clamp(0.0, 0.95);
        let start = [a[0] + delta[0] * t0, a[1] + delta[1] * t0];
        let seg_box = Rect2::new(start, b);
        let mut score = 0.0;
        for idx in self.collect_candidate_indices(seg_box, &self.rect_cells) {
            let entry = &self.rects[idx];
            if seg_box.overlaps(entry.rect) && segment_intersects_rect(start, b, entry.rect) {
                score += entry.kind.leader_crossing_weight();
            }
        }
        for idx in self.collect_candidate_indices(seg_box, &self.seg_cells) {
            let seg = &self.segments[idx];
            if seg_box.overlaps(seg.bounds) && segments_intersect(start, b, seg.a, seg.b) {
                score += seg.kind.leader_crossing_weight();
            }
        }
        score
    }

    fn segment_count(&self) -> usize {
        self.segments.len()
    }

    fn rect_count(&self) -> usize {
        self.rects.len()
    }
}

/// Liang-Barsky exact 2D segment vs AABB intersection test.
pub fn segment_intersects_rect(a: Point2, b: Point2, rect: Rect2) -> bool {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for (p, q) in [
        (-dx, a[0] - rect.min[0]),
        (dx, rect.max[0] - a[0]),
        (-dy, a[1] - rect.min[1]),
        (dy, rect.max[1] - a[1]),
    ] {
        if p.abs() <= EPS {
            if q < 0.0 {
                return false;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return false;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return false;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    t0 <= t1
}

/// Exact 2D closed-segment intersection check.
pub fn segments_intersect(a1: Point2, a2: Point2, b1: Point2, b2: Point2) -> bool {
    let cross = |o: Point2, p: Point2, q: Point2| {
        (p[0] - o[0]) * (q[1] - o[1]) - (p[1] - o[1]) * (q[0] - o[0])
    };
    let d1 = cross(b1, b2, a1);
    let d2 = cross(b1, b2, a2);
    let d3 = cross(a1, a2, b1);
    let d4 = cross(a1, a2, b2);
    if ((d1 > EPS && d2 < -EPS) || (d1 < -EPS && d2 > EPS))
        && ((d3 > EPS && d4 < -EPS) || (d3 < -EPS && d4 > EPS))
    {
        return true;
    }
    let on_seg = |p: Point2, q: Point2, r: Point2| {
        r[0] >= p[0].min(q[0]) - EPS
            && r[0] <= p[0].max(q[0]) + EPS
            && r[1] >= p[1].min(q[1]) - EPS
            && r[1] <= p[1].max(q[1]) + EPS
    };
    (d1.abs() <= EPS && on_seg(b1, b2, a1))
        || (d2.abs() <= EPS && on_seg(b1, b2, a2))
        || (d3.abs() <= EPS && on_seg(a1, a2, b1))
        || (d4.abs() <= EPS && on_seg(a1, a2, b2))
}

/// Minimum squared distance from a point to a 2D segment.
pub fn point_segment_distance_sq(point: Point2, a: Point2, b: Point2) -> f64 {
    let ab = sub2(b, a);
    let denom = dot2(ab, ab);
    if denom <= EPS * EPS {
        let d = sub2(point, a);
        return dot2(d, d);
    }
    let t = (dot2(sub2(point, a), ab) / denom).clamp(0.0, 1.0);
    let proj = [a[0] + ab[0] * t, a[1] + ab[1] * t];
    let d = sub2(point, proj);
    dot2(d, d)
}
