//! Standardized electromechanical catalog entries: ISO/DIN flange nuts,
//! automotive bolt-down & blade fuses (MIDI / MEGA / MINI / LP-MINI), fuse holders,
//! and standard mounting brackets.
//!
//! All lookup helpers are deterministic and read-only (`#![forbid(unsafe_code)]`).

use serde::{Deserialize, Serialize};

use crate::StdLibError;

/// Coarse functional family of a standard electromechanical component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElectromechCategory {
    FlangeNut,
    BoltDownFuse,
    BladeFuse,
    FuseHolder,
    MountingBracket,
}

/// Verified physical specification of an off-the-shelf electromechanical component.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ElectromechPartSpec {
    pub code: &'static str,
    pub standard: &'static str,
    pub category: ElectromechCategory,
    pub description: &'static str,
    /// Bounding envelope `[length_mm, width_mm, height_mm]` in canonical orientation.
    pub envelope_mm: [f64; 3],
    pub mounting_hole_dia_mm: Option<f64>,
    pub mounting_pitch_mm: Option<f64>,
    pub thread_size: Option<&'static str>,
    pub rated_current_a: Option<u32>,
    pub mass_g: f64,
    pub material_code: &'static str,
    pub default_color_rgba: [f32; 4],
}

const fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if h.len() < n.len() {
        return false;
    }
    let mut i = 0;
    while i <= h.len() - n.len() {
        let mut j = 0;
        let mut matched = true;
        while j < n.len() {
            if !h[i + j].eq_ignore_ascii_case(&n[j]) {
                matched = false;
                break;
            }
            j += 1;
        }
        if matched {
            return true;
        }
        i += 1;
    }
    false
}

const fn has_ascii_token_ci(haystack: &str, token: &str) -> bool {
    let h = haystack.as_bytes();
    let n = token.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return false;
    }
    let mut i = 0;
    while i <= h.len() - n.len() {
        let left_ok = i == 0 || !h[i - 1].is_ascii_alphanumeric();
        let right_idx = i + n.len();
        let right_ok = right_idx == h.len() || !h[right_idx].is_ascii_alphanumeric();
        if left_ok && right_ok {
            let mut j = 0;
            let mut matched = true;
            while j < n.len() {
                if !h[i + j].eq_ignore_ascii_case(&n[j]) {
                    matched = false;
                    break;
                }
                j += 1;
            }
            if matched {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Return a deterministic default sRGB RGBA color for a standard engineering material name/code.
pub const fn material_default_color_rgba(material: &str) -> [f32; 4] {
    if contains_ascii_ci(material, "pa66")
        || contains_ascii_ci(material, "pa6")
        || contains_ascii_ci(material, "pom")
        || contains_ascii_ci(material, "abs")
    {
        [0.18, 0.20, 0.23, 1.0]
    } else if contains_ascii_ci(material, "cuzn")
        || has_ascii_token_ci(material, "h65")
        || contains_ascii_ci(material, "brass")
    {
        [0.83, 0.68, 0.26, 1.0]
    } else if contains_ascii_ci(material, "sn-cu") || contains_ascii_ci(material, "sn_cu") {
        [0.76, 0.76, 0.72, 1.0]
    } else if has_ascii_token_ci(material, "t2")
        || contains_ascii_ci(material, "copper")
        || contains_ascii_ci(material, "cu-etp")
        || contains_ascii_ci(material, "c1100")
        || has_ascii_token_ci(material, "cu")
    {
        [0.80, 0.45, 0.22, 1.0]
    } else if contains_ascii_ci(material, "ss304")
        || contains_ascii_ci(material, "sus304")
        || contains_ascii_ci(material, "steel")
        || has_ascii_token_ci(material, "35k")
    {
        [0.72, 0.75, 0.79, 1.0]
    } else if contains_ascii_ci(material, "al-6061") || contains_ascii_ci(material, "aluminum") {
        [0.78, 0.81, 0.85, 1.0]
    } else if has_ascii_token_ci(material, "zn") {
        [0.64, 0.68, 0.72, 1.0]
    } else {
        [0.60, 0.64, 0.70, 1.0]
    }
}

/// Resolve an AP242 STEP component RGBA color `[r, g, b, a]` from component ID / part name,
/// delegating material appearance to [`material_default_color_rgba`].
pub fn component_step_color_rgba(component_id: &str, part_name: &str) -> [f64; 4] {
    let widen = |c: [f32; 4]| [c[0] as f64, c[1] as f64, c[2] as f64, c[3] as f64];
    let combined = format!("{component_id} {part_name}");
    if contains_ascii_ci(&combined, "midi") {
        [0.92, 0.62, 0.14, 1.0]
    } else if contains_ascii_ci(&combined, "mega") {
        [0.82, 0.18, 0.18, 1.0]
    } else if contains_ascii_ci(&combined, "mini") {
        [0.20, 0.48, 0.85, 1.0]
    } else if contains_ascii_ci(&combined, "fuse") {
        [0.92, 0.62, 0.14, 1.0]
    } else if contains_ascii_ci(&combined, "busbar_ljp_1077") {
        widen(material_default_color_rgba("T2"))
    } else if contains_ascii_ci(&combined, "busbar_ljp_0309") {
        widen(material_default_color_rgba("H65"))
    } else if contains_ascii_ci(&combined, "housing") || contains_ascii_ci(&combined, "bracket") {
        widen(material_default_color_rgba("PA66-GF30"))
    } else if has_ascii_token_ci(&combined, "nut")
        || has_ascii_token_ci(&combined, "m6")
        || has_ascii_token_ci(&combined, "m8")
        || contains_ascii_ci(&combined, "bolt")
        || contains_ascii_ci(&combined, "stud")
    {
        widen(material_default_color_rgba("35K"))
    } else {
        widen(material_default_color_rgba(&combined))
    }
}

const CATALOG: &[ElectromechPartSpec] = &[
    // ISO 4161 / DIN 6923 hexagon nuts with flange
    ElectromechPartSpec {
        code: "ISO4161-M5",
        standard: "ISO 4161 / DIN 6923",
        category: ElectromechCategory::FlangeNut,
        description: "M5 hexagon flange nut (s=8 mm, dc=11.8 mm, m=5.0 mm)",
        envelope_mm: [11.8, 11.8, 5.0],
        mounting_hole_dia_mm: Some(5.0),
        mounting_pitch_mm: None,
        thread_size: Some("M5"),
        rated_current_a: None,
        mass_g: 2.1,
        material_code: "35K",
        default_color_rgba: material_default_color_rgba("35K"),
    },
    ElectromechPartSpec {
        code: "ISO4161-M6",
        standard: "ISO 4161 / DIN 6923",
        category: ElectromechCategory::FlangeNut,
        description: "M6 hexagon flange nut (s=10 mm, dc=14.2 mm, m=6.0 mm)",
        envelope_mm: [14.2, 14.2, 6.0],
        mounting_hole_dia_mm: Some(6.0),
        mounting_pitch_mm: None,
        thread_size: Some("M6"),
        rated_current_a: None,
        mass_g: 3.6,
        material_code: "35K",
        default_color_rgba: material_default_color_rgba("35K"),
    },
    ElectromechPartSpec {
        code: "ISO4161-M8",
        standard: "ISO 4161 / DIN 6923",
        category: ElectromechCategory::FlangeNut,
        description: "M8 hexagon flange nut (s=13 mm, dc=17.9 mm, m=8.0 mm)",
        envelope_mm: [17.9, 17.9, 8.0],
        mounting_hole_dia_mm: Some(8.0),
        mounting_pitch_mm: None,
        thread_size: Some("M8"),
        rated_current_a: None,
        mass_g: 7.4,
        material_code: "35K",
        default_color_rgba: material_default_color_rgba("35K"),
    },
    ElectromechPartSpec {
        code: "ISO4161-M10",
        standard: "ISO 4161 / DIN 6923",
        category: ElectromechCategory::FlangeNut,
        description: "M10 hexagon flange nut (s=15 mm, dc=21.8 mm, m=10.0 mm)",
        envelope_mm: [21.8, 21.8, 10.0],
        mounting_hole_dia_mm: Some(10.0),
        mounting_pitch_mm: None,
        thread_size: Some("M10"),
        rated_current_a: None,
        mass_g: 13.8,
        material_code: "35K",
        default_color_rgba: material_default_color_rgba("35K"),
    },
    // ISO 8820-5 automotive MIDI bolt-down fuses (M5 studs, 30.0 mm pitch)
    ElectromechPartSpec {
        code: "MIDI-30A",
        standard: "ISO 8820-5",
        category: ElectromechCategory::BoltDownFuse,
        description: "MIDI automotive bolt-down fuse 30A",
        envelope_mm: [41.0, 12.0, 8.5],
        mounting_hole_dia_mm: Some(5.5),
        mounting_pitch_mm: Some(30.0),
        thread_size: Some("M5"),
        rated_current_a: Some(30),
        mass_g: 4.5,
        material_code: "Sn-Cu",
        default_color_rgba: material_default_color_rgba("Sn-Cu"),
    },
    ElectromechPartSpec {
        code: "MIDI-40A",
        standard: "ISO 8820-5",
        category: ElectromechCategory::BoltDownFuse,
        description: "MIDI automotive bolt-down fuse 40A",
        envelope_mm: [41.0, 12.0, 8.5],
        mounting_hole_dia_mm: Some(5.5),
        mounting_pitch_mm: Some(30.0),
        thread_size: Some("M5"),
        rated_current_a: Some(40),
        mass_g: 4.5,
        material_code: "Sn-Cu",
        default_color_rgba: material_default_color_rgba("Sn-Cu"),
    },
    ElectromechPartSpec {
        code: "MIDI-50A",
        standard: "ISO 8820-5",
        category: ElectromechCategory::BoltDownFuse,
        description: "MIDI automotive bolt-down fuse 50A",
        envelope_mm: [41.0, 12.0, 8.5],
        mounting_hole_dia_mm: Some(5.5),
        mounting_pitch_mm: Some(30.0),
        thread_size: Some("M5"),
        rated_current_a: Some(50),
        mass_g: 4.5,
        material_code: "Sn-Cu",
        default_color_rgba: material_default_color_rgba("Sn-Cu"),
    },
    ElectromechPartSpec {
        code: "MIDI-60A",
        standard: "ISO 8820-5",
        category: ElectromechCategory::BoltDownFuse,
        description: "MIDI automotive bolt-down fuse 60A",
        envelope_mm: [41.0, 12.0, 8.5],
        mounting_hole_dia_mm: Some(5.5),
        mounting_pitch_mm: Some(30.0),
        thread_size: Some("M5"),
        rated_current_a: Some(60),
        mass_g: 4.6,
        material_code: "Sn-Cu",
        default_color_rgba: material_default_color_rgba("Sn-Cu"),
    },
    ElectromechPartSpec {
        code: "MIDI-80A",
        standard: "ISO 8820-5",
        category: ElectromechCategory::BoltDownFuse,
        description: "MIDI automotive bolt-down fuse 80A",
        envelope_mm: [41.0, 12.0, 8.5],
        mounting_hole_dia_mm: Some(5.5),
        mounting_pitch_mm: Some(30.0),
        thread_size: Some("M5"),
        rated_current_a: Some(80),
        mass_g: 4.7,
        material_code: "Sn-Cu",
        default_color_rgba: material_default_color_rgba("Sn-Cu"),
    },
    ElectromechPartSpec {
        code: "MIDI-100A",
        standard: "ISO 8820-5",
        category: ElectromechCategory::BoltDownFuse,
        description: "MIDI automotive bolt-down fuse 100A",
        envelope_mm: [41.0, 12.0, 8.5],
        mounting_hole_dia_mm: Some(5.5),
        mounting_pitch_mm: Some(30.0),
        thread_size: Some("M5"),
        rated_current_a: Some(100),
        mass_g: 4.8,
        material_code: "Sn-Cu",
        default_color_rgba: material_default_color_rgba("Sn-Cu"),
    },
    // ISO 8820-5 automotive MEGA bolt-down fuses (M8 studs, 50.8 mm pitch)
    ElectromechPartSpec {
        code: "MEGA-125A",
        standard: "ISO 8820-5",
        category: ElectromechCategory::BoltDownFuse,
        description: "MEGA automotive bolt-down fuse 125A",
        envelope_mm: [68.6, 19.0, 9.9],
        mounting_hole_dia_mm: Some(8.5),
        mounting_pitch_mm: Some(50.8),
        thread_size: Some("M8"),
        rated_current_a: Some(125),
        mass_g: 16.0,
        material_code: "Sn-Cu",
        default_color_rgba: material_default_color_rgba("Sn-Cu"),
    },
    ElectromechPartSpec {
        code: "MEGA-150A",
        standard: "ISO 8820-5",
        category: ElectromechCategory::BoltDownFuse,
        description: "MEGA automotive bolt-down fuse 150A",
        envelope_mm: [68.6, 19.0, 9.9],
        mounting_hole_dia_mm: Some(8.5),
        mounting_pitch_mm: Some(50.8),
        thread_size: Some("M8"),
        rated_current_a: Some(150),
        mass_g: 16.0,
        material_code: "Sn-Cu",
        default_color_rgba: material_default_color_rgba("Sn-Cu"),
    },
    ElectromechPartSpec {
        code: "MEGA-200A",
        standard: "ISO 8820-5",
        category: ElectromechCategory::BoltDownFuse,
        description: "MEGA automotive bolt-down fuse 200A",
        envelope_mm: [68.6, 19.0, 9.9],
        mounting_hole_dia_mm: Some(8.5),
        mounting_pitch_mm: Some(50.8),
        thread_size: Some("M8"),
        rated_current_a: Some(200),
        mass_g: 16.5,
        material_code: "Sn-Cu",
        default_color_rgba: material_default_color_rgba("Sn-Cu"),
    },
    ElectromechPartSpec {
        code: "MEGA-250A",
        standard: "ISO 8820-5",
        category: ElectromechCategory::BoltDownFuse,
        description: "MEGA automotive bolt-down fuse 250A",
        envelope_mm: [68.6, 19.0, 9.9],
        mounting_hole_dia_mm: Some(8.5),
        mounting_pitch_mm: Some(50.8),
        thread_size: Some("M8"),
        rated_current_a: Some(250),
        mass_g: 17.0,
        material_code: "Sn-Cu",
        default_color_rgba: material_default_color_rgba("Sn-Cu"),
    },
    // ISO 8820-3 MINI & ISO 8820-9 Low-Profile MINI blade fuses + holder
    ElectromechPartSpec {
        code: "MINI-15A",
        standard: "ISO 8820-3",
        category: ElectromechCategory::BladeFuse,
        description: "MINI blade fuse 15A",
        envelope_mm: [10.9, 3.8, 16.3],
        mounting_hole_dia_mm: None,
        mounting_pitch_mm: Some(8.1),
        thread_size: None,
        rated_current_a: Some(15),
        mass_g: 0.7,
        material_code: "Zn",
        default_color_rgba: material_default_color_rgba("Zn"),
    },
    ElectromechPartSpec {
        code: "MINI-20A",
        standard: "ISO 8820-3",
        category: ElectromechCategory::BladeFuse,
        description: "MINI blade fuse 20A",
        envelope_mm: [10.9, 3.8, 16.3],
        mounting_hole_dia_mm: None,
        mounting_pitch_mm: Some(8.1),
        thread_size: None,
        rated_current_a: Some(20),
        mass_g: 0.7,
        material_code: "Zn",
        default_color_rgba: material_default_color_rgba("Zn"),
    },
    ElectromechPartSpec {
        code: "MINI-30A",
        standard: "ISO 8820-3",
        category: ElectromechCategory::BladeFuse,
        description: "MINI blade fuse 30A",
        envelope_mm: [10.9, 3.8, 16.3],
        mounting_hole_dia_mm: None,
        mounting_pitch_mm: Some(8.1),
        thread_size: None,
        rated_current_a: Some(30),
        mass_g: 0.7,
        material_code: "Zn",
        default_color_rgba: material_default_color_rgba("Zn"),
    },
    ElectromechPartSpec {
        code: "LP-MINI-15A",
        standard: "ISO 8820-9",
        category: ElectromechCategory::BladeFuse,
        description: "Low-Profile MINI (APS) blade fuse 15A",
        envelope_mm: [10.9, 3.8, 8.7],
        mounting_hole_dia_mm: None,
        mounting_pitch_mm: Some(8.1),
        thread_size: None,
        rated_current_a: Some(15),
        mass_g: 0.5,
        material_code: "Zn",
        default_color_rgba: material_default_color_rgba("Zn"),
    },
    ElectromechPartSpec {
        code: "LP-MINI-20A",
        standard: "ISO 8820-9",
        category: ElectromechCategory::BladeFuse,
        description: "Low-Profile MINI (APS) blade fuse 20A",
        envelope_mm: [10.9, 3.8, 8.7],
        mounting_hole_dia_mm: None,
        mounting_pitch_mm: Some(8.1),
        thread_size: None,
        rated_current_a: Some(20),
        mass_g: 0.5,
        material_code: "Zn",
        default_color_rgba: material_default_color_rgba("Zn"),
    },
    ElectromechPartSpec {
        code: "LP-MINI-30A",
        standard: "ISO 8820-9",
        category: ElectromechCategory::BladeFuse,
        description: "Low-Profile MINI (APS) blade fuse 30A",
        envelope_mm: [10.9, 3.8, 8.7],
        mounting_hole_dia_mm: None,
        mounting_pitch_mm: Some(8.1),
        thread_size: None,
        rated_current_a: Some(30),
        mass_g: 0.5,
        material_code: "Zn",
        default_color_rgba: material_default_color_rgba("Zn"),
    },
    ElectromechPartSpec {
        code: "MINI-FUSE-HOLDER",
        standard: "ISO 8820-3",
        category: ElectromechCategory::FuseHolder,
        description: "Single-way MINI blade fuse clip / module holder",
        envelope_mm: [18.0, 10.5, 22.0],
        mounting_hole_dia_mm: None,
        mounting_pitch_mm: Some(8.1),
        thread_size: None,
        rated_current_a: Some(30),
        mass_g: 4.2,
        material_code: "PA66",
        default_color_rgba: material_default_color_rgba("PA66"),
    },
    // Standard DIN / ISO mounting brackets
    ElectromechPartSpec {
        code: "DIN-BRACKET-35",
        standard: "EN 60715",
        category: ElectromechCategory::MountingBracket,
        description: "35 mm DIN rail snap-on mounting bracket",
        envelope_mm: [45.0, 35.0, 15.0],
        mounting_hole_dia_mm: Some(5.5),
        mounting_pitch_mm: Some(25.0),
        thread_size: Some("M5"),
        rated_current_a: None,
        mass_g: 18.0,
        material_code: "SS304",
        default_color_rgba: material_default_color_rgba("SS304"),
    },
    ElectromechPartSpec {
        code: "ISO-L-BRACKET-M6",
        standard: "Internal Standard",
        category: ElectromechCategory::MountingBracket,
        description: "Stamped L-bracket with dual M6 clearance slots",
        envelope_mm: [40.0, 30.0, 35.0],
        mounting_hole_dia_mm: Some(6.6),
        mounting_pitch_mm: Some(20.0),
        thread_size: Some("M6"),
        rated_current_a: None,
        mass_g: 28.0,
        material_code: "Al-6061",
        default_color_rgba: material_default_color_rgba("Al-6061"),
    },
];

fn normalize_code(raw: &str) -> String {
    raw.trim()
        .to_ascii_uppercase()
        .replace(['_', ' '], "-")
}

fn canonical_alias(normalized: &str) -> &str {
    match normalized {
        "M5-FLANGE-NUT" | "DIN6923-M5" => "ISO4161-M5",
        "M6-FLANGE-NUT" | "DIN6923-M6" => "ISO4161-M6",
        "M8-FLANGE-NUT" | "DIN6923-M8" => "ISO4161-M8",
        "M10-FLANGE-NUT" | "DIN6923-M10" => "ISO4161-M10",
        "MINIFUSE-HOLDER" => "MINI-FUSE-HOLDER",
        other => other,
    }
}

/// Look up an exact electromechanical catalog entry by code or well-known alias.
pub fn lookup_electromech_part(code: &str) -> Result<&'static ElectromechPartSpec, StdLibError> {
    let normalized = normalize_code(code);
    let resolved = canonical_alias(&normalized);
    CATALOG
        .iter()
        .find(|spec| spec.code == resolved)
        .ok_or_else(|| StdLibError::UnknownElectromechPart(code.trim().to_owned()))
}

/// Search electromechanical parts matching a case-insensitive substring in code, standard, or description.
pub fn search_electromech_parts(query: &str) -> Vec<&'static ElectromechPartSpec> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return CATALOG.iter().collect();
    }
    CATALOG
        .iter()
        .filter(|spec| {
            spec.code.to_ascii_lowercase().contains(&needle)
                || spec.standard.to_ascii_lowercase().contains(&needle)
                || spec.description.to_ascii_lowercase().contains(&needle)
        })
        .collect()
}

/// Return the full read-only electromechanical catalog slice.
pub fn list_electromech_parts() -> &'static [ElectromechPartSpec] {
    CATALOG
}
