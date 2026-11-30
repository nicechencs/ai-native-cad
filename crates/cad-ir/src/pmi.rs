//! Model-based definition and three-dimensional product manufacturing information.

use cad_topo::TopoRef;
use serde::{Deserialize, Serialize};

/// Tolerance or reference status of a nominal dimension.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToleranceSpec {
    #[default]
    None,
    Symmetric {
        plus_minus_mm: f64,
    },
    Limits {
        upper_mm: f64,
        lower_mm: f64,
    },
    IsoFit {
        code: String,
        #[serde(default)]
        upper_mm: Option<f64>,
        #[serde(default)]
        lower_mm: Option<f64>,
    },
    Reference,
}

/// Geometrical tolerance characteristics in ISO 1101 and GB/T 1182.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GdtCharacteristic {
    Straightness,
    Flatness,
    Circularity,
    Cylindricity,
    ProfileOfLine,
    ProfileOfSurface,
    Parallelism,
    Perpendicularity,
    Angularity,
    Position,
    Concentricity,
    Symmetry,
    CircularRunout,
    TotalRunout,
}

impl GdtCharacteristic {
    /// Symbol for the characteristic in a feature control frame.
    pub fn unicode_symbol(self) -> &'static str {
        match self {
            Self::Straightness => "⏤",
            Self::Flatness => "⏥",
            Self::Circularity => "○",
            Self::Cylindricity => "⌭",
            Self::ProfileOfLine => "⌒",
            Self::ProfileOfSurface => "⌓",
            Self::Parallelism => "∥",
            Self::Perpendicularity => "⟂",
            Self::Angularity => "∠",
            Self::Position => "⌖",
            Self::Concentricity => "◎",
            Self::Symmetry => "⌯",
            Self::CircularRunout => "↗",
            Self::TotalRunout => "⌰",
        }
    }

    /// Stable characteristic name used in JSON.
    pub fn code(self) -> &'static str {
        match self {
            Self::Straightness => "straightness",
            Self::Flatness => "flatness",
            Self::Circularity => "circularity",
            Self::Cylindricity => "cylindricity",
            Self::ProfileOfLine => "profile_of_line",
            Self::ProfileOfSurface => "profile_of_surface",
            Self::Parallelism => "parallelism",
            Self::Perpendicularity => "perpendicularity",
            Self::Angularity => "angularity",
            Self::Position => "position",
            Self::Concentricity => "concentricity",
            Self::Symmetry => "symmetry",
            Self::CircularRunout => "circular_runout",
            Self::TotalRunout => "total_runout",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialModifier {
    Rfs,
    Mmc,
    Lmc,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatumRefSpec {
    /// Single datum or a compound label such as `A-B` or `A--B`.
    pub label: String,
    #[serde(default)]
    pub modifier: Option<MaterialModifier>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoughnessProcess {
    Any,
    #[default]
    Machined,
    Unmachined,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoughnessSpec {
    #[serde(default)]
    pub process: RoughnessProcess,
    pub parameter: String,
    #[serde(default)]
    pub value_um: Option<f64>,
    #[serde(default)]
    pub extra_note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeldType {
    Fillet,
    VGroove,
    BevelGroove,
    DoubleVGroove,
    Plug,
    Spot,
    Seam,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeldSpec {
    pub weld_type: WeldType,
    #[serde(default)]
    pub leg_size_mm: Option<f64>,
    #[serde(default)]
    pub pitch_mm: Option<f64>,
    #[serde(default)]
    pub angle_deg: Option<f64>,
    #[serde(default)]
    pub root_gap_mm: Option<f64>,
    #[serde(default = "default_true")]
    pub arrow_side: bool,
    #[serde(default)]
    pub both_sides: bool,
    #[serde(default)]
    pub all_around: bool,
    #[serde(default)]
    pub field_weld: bool,
    #[serde(default)]
    pub tail_note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmiDimKind {
    Linear,
    Diameter,
    Radius,
    Angle,
    Chamfer,
    Thread,
    Taper,
    HoleCallout,
}

/// Model association and annotation placement in model coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PmiAnchor3D {
    pub topo_ref: Option<TopoRef>,
    pub target_tags: Vec<String>,
    pub component_id: Option<String>,
    pub point_mm: [f64; 3],
    pub secondary_point_mm: Option<[f64; 3]>,
    pub normal: [f64; 3],
    pub display_plane_x: [f64; 3],
    pub display_plane_y: [f64; 3],
    pub text_offset_mm: [f64; 3],
}

impl Default for PmiAnchor3D {
    fn default() -> Self {
        Self {
            topo_ref: None,
            target_tags: Vec::new(),
            component_id: None,
            point_mm: [0.0; 3],
            secondary_point_mm: None,
            normal: [0.0, 0.0, 1.0],
            display_plane_x: [1.0, 0.0, 0.0],
            display_plane_y: [0.0, 1.0, 0.0],
            text_offset_mm: [0.0; 3],
        }
    }
}

/// Semantic annotation content, shared by a 3D annotation and a drawing overlay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PmiPayload {
    Dimension {
        dim_kind: PmiDimKind,
        nominal: f64,
        unit: String,
        #[serde(default)]
        prefix: Option<String>,
        #[serde(default)]
        suffix: Option<String>,
        #[serde(default)]
        tolerance: ToleranceSpec,
        #[serde(default)]
        display_text: Option<String>,
    },
    Datum {
        label: String,
        #[serde(default)]
        flatness_mm: Option<f64>,
    },
    Gdt {
        characteristic: GdtCharacteristic,
        #[serde(default)]
        diameter_zone: bool,
        tolerance_mm: f64,
        #[serde(default)]
        modifier: Option<MaterialModifier>,
        #[serde(default)]
        datums: Vec<DatumRefSpec>,
    },
    Roughness(RoughnessSpec),
    Weld(WeldSpec),
    Balloon {
        item_number: u32,
        #[serde(default)]
        part_name: Option<String>,
    },
    Note {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PmiAnnotation3D {
    pub id: String,
    #[serde(default)]
    pub view_capture: Option<String>,
    #[serde(default)]
    pub anchor: PmiAnchor3D,
    pub payload: PmiPayload,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PmiDocument {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub part_name: String,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub general_tolerance: Option<String>,
    #[serde(default)]
    pub annotations: Vec<PmiAnnotation3D>,
}

fn default_true() -> bool {
    true
}

fn default_schema_version() -> u32 {
    1
}

/// PMI standard-library operations shared across KCL lowering and graph evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmiOperation {
    Legacy,
    Gdt(GdtCharacteristic),
    Runout,
    Profile,
    Roughness,
    Weld,
    Note,
}

impl PmiOperation {
    pub fn parse(name: &str) -> Option<Self> {
        use GdtCharacteristic::*;
        Some(match name {
            "pmi::datum"
            | "pmi::flatness"
            | "pmi::perpendicularity"
            | "pmi::tolerance"
            | "pmi::thread" => Self::Legacy,
            "pmi::concentricity" => Self::Gdt(Concentricity),
            "pmi::parallelism" => Self::Gdt(Parallelism),
            "pmi::symmetry" => Self::Gdt(Symmetry),
            "pmi::position" => Self::Gdt(Position),
            "pmi::cylindricity" => Self::Gdt(Cylindricity),
            "pmi::circularity" => Self::Gdt(Circularity),
            "pmi::runout" => Self::Runout,
            "pmi::profile" => Self::Profile,
            "pmi::roughness" => Self::Roughness,
            "pmi::weld" => Self::Weld,
            "pmi::note" => Self::Note,
            _ => return None,
        })
    }

    pub fn positional_ports(self) -> Option<&'static [&'static str]> {
        Some(match self {
            Self::Legacy => return None,
            Self::Gdt(GdtCharacteristic::Cylindricity | GdtCharacteristic::Circularity) => &["tol"],
            Self::Gdt(_) | Self::Runout | Self::Profile => &["tol", "datum"],
            Self::Roughness => &["value", "parameter"],
            Self::Weld => &["weld_type", "leg_size"],
            Self::Note => &["text"],
        })
    }
}
