/// Face correspondence for an operation, using zero-based native topology indices.
/// Parent indices refer to the target (the first operand for Booleans).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelFaceHistory {
    pub parent_face_count: usize,
    pub child_face_count: usize,
    pub survived: Vec<(usize, usize)>,
    pub modified: Vec<(usize, Vec<usize>)>,
    pub generated: Vec<(usize, Vec<usize>)>,
    pub deleted: Vec<usize>,
}

impl KernelFaceHistory {
    #[cfg(feature = "occt-ffi")]
    pub(crate) fn from_bridge_json(json: &[u8]) -> Option<Self> {
        use std::collections::BTreeMap;

        #[derive(serde::Deserialize)]
        struct BridgeHistory {
            parent_face_count: usize,
            child_face_count: usize,
            survived: BTreeMap<usize, [usize; 1]>,
            modified: BTreeMap<usize, Vec<usize>>,
            generated: BTreeMap<usize, Vec<usize>>,
            deleted: Vec<usize>,
        }

        let raw: BridgeHistory = serde_json::from_slice(json).ok()?;
        Some(Self {
            parent_face_count: raw.parent_face_count,
            child_face_count: raw.child_face_count,
            survived: raw
                .survived
                .into_iter()
                .map(|(from, [to])| (from, to))
                .collect(),
            modified: raw.modified.into_iter().collect(),
            generated: raw.generated.into_iter().collect(),
            deleted: raw.deleted,
        })
    }
}

/// Exact minimum distance and world-space witnesses. Touching counts as
/// intersection and has zero penetration volume.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExactDistanceExtrema {
    pub min_distance_mm: f64,
    pub witness_a_mm: [f64; 3],
    pub witness_b_mm: [f64; 3],
    pub intersects: bool,
    pub penetration_volume_mm3: f64,
}

/// Placement of a 2D profile in world space. The normal and X direction
/// define the profile plane, with Y pointing along normal × X.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileFrame3D {
    pub origin_mm: [f64; 3],
    pub normal: [f64; 3],
    pub x_dir: [f64; 3],
}
