//! Standard GB/EU metric T-slot and V-slot aluminum extrusion profiles.
//!
//! Nominal cross-section geometry is returned in millimetres on a centered 2D
//! coordinate frame (`[-width/2, +width/2] x [-height/2, +height/2]`) as exact
//! 2D lines, corner fillet arcs, and circular center bores ready to lower into
//! `StructuredSketch2D`.

use serde::{Deserialize, Serialize};

use crate::StdLibError;

/// Structural slot geometry family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileSeries {
    MetricTSlot,
    VSlot,
}

/// Parametric dimensions of a standard aluminum extrusion profile.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ExtrusionProfileSpec {
    pub code: &'static str,
    pub aliases: &'static [&'static str],
    pub standard: &'static str,
    pub series: ProfileSeries,
    pub pitch_mm: f64,
    pub cols: usize,
    pub rows: usize,
    pub width_mm: f64,
    pub height_mm: f64,
    pub slot_width_mm: f64,
    pub slot_mouth_width_mm: f64,
    pub slot_inner_width_mm: f64,
    pub slot_depth_mm: f64,
    pub slot_lip_thickness_mm: f64,
    pub center_bore_diameter_mm: f64,
    pub wall_thickness_mm: f64,
    pub outer_fillet_radius_mm: f64,
    pub nominal_area_mm2: f64,
    pub linear_mass_kg_per_m: f64,
    pub recommended_material: &'static str,
}

/// Single 2D curve primitive in a generated extrusion cross section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileEntity2D {
    Line {
        id: String,
        start_mm: [f64; 2],
        end_mm: [f64; 2],
    },
    Arc {
        id: String,
        center_mm: [f64; 2],
        start_mm: [f64; 2],
        end_mm: [f64; 2],
        ccw: bool,
    },
    Circle {
        id: String,
        center_mm: [f64; 2],
        radius_mm: f64,
    },
}

/// Closed loop referencing entity IDs in [`ExtrusionCrossSection2D::entities`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileLoopSpec2D {
    pub id: String,
    pub entity_ids: Vec<String>,
    pub is_outer: bool,
}

/// Exact 2D cross section generated for one standard extrusion profile.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExtrusionCrossSection2D {
    pub spec: ExtrusionProfileSpec,
    pub entities: Vec<ProfileEntity2D>,
    pub loops: Vec<ProfileLoopSpec2D>,
    pub enclosed_area_mm2: f64,
}

const EXTRUSION_PROFILES: &[ExtrusionProfileSpec] = &[
    ExtrusionProfileSpec {
        code: "1020",
        aliases: &["10x20", "20x10", "EU-1020", "AOB05-1020M"],
        standard: "GB/T 5237 / Mini 10x20 Slot-4",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 10.0,
        cols: 2,
        rows: 1,
        width_mm: 20.0,
        height_mm: 10.0,
        slot_width_mm: 4.3,
        slot_mouth_width_mm: 4.3,
        slot_inner_width_mm: 7.6,
        slot_depth_mm: 4.5,
        slot_lip_thickness_mm: 1.5,
        center_bore_diameter_mm: 3.3,
        wall_thickness_mm: 1.5,
        outer_fillet_radius_mm: 0.8,
        nominal_area_mm2: 118.0,
        linear_mass_kg_per_m: 0.32,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "1530",
        aliases: &["15x30", "30x15", "EU-1530", "GB-1530", "FL-1530", "AOB05-1530"],
        standard: "GB/T 5237 / EU 15x30 Slot-6",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 15.0,
        cols: 1,
        rows: 1,
        width_mm: 30.0,
        height_mm: 15.0,
        slot_width_mm: 6.5,
        slot_mouth_width_mm: 6.5,
        slot_inner_width_mm: 10.6,
        slot_depth_mm: 10.3,
        slot_lip_thickness_mm: 2.4,
        center_bore_diameter_mm: 5.0,
        wall_thickness_mm: 2.2,
        outer_fillet_radius_mm: 1.0,
        nominal_area_mm2: 235.0,
        linear_mass_kg_per_m: 0.63,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "2020",
        aliases: &["20x20", "EU-2020", "GB-2020", "T-2020"],
        standard: "GB/T 5237 / EU 20 Slot-6",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 20.0,
        cols: 1,
        rows: 1,
        width_mm: 20.0,
        height_mm: 20.0,
        slot_width_mm: 6.2,
        slot_mouth_width_mm: 6.2,
        slot_inner_width_mm: 11.0,
        slot_depth_mm: 5.8,
        slot_lip_thickness_mm: 1.8,
        center_bore_diameter_mm: 4.2,
        wall_thickness_mm: 1.8,
        outer_fillet_radius_mm: 1.0,
        nominal_area_mm2: 162.0,
        linear_mass_kg_per_m: 0.44,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "2040",
        aliases: &["20x40", "EU-2040", "GB-2040", "T-2040"],
        standard: "GB/T 5237 / EU 20 Slot-6",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 20.0,
        cols: 1,
        rows: 2,
        width_mm: 20.0,
        height_mm: 40.0,
        slot_width_mm: 6.2,
        slot_mouth_width_mm: 6.2,
        slot_inner_width_mm: 11.0,
        slot_depth_mm: 5.8,
        slot_lip_thickness_mm: 1.8,
        center_bore_diameter_mm: 4.2,
        wall_thickness_mm: 1.8,
        outer_fillet_radius_mm: 1.0,
        nominal_area_mm2: 315.0,
        linear_mass_kg_per_m: 0.85,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "2080",
        aliases: &["20x80", "80x20", "EU-2080", "GB-2080", "H2080", "AOB02-H2080"],
        standard: "GB/T 5237 / EU 20x80 Slot-6",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 20.0,
        cols: 4,
        rows: 1,
        width_mm: 80.0,
        height_mm: 20.0,
        slot_width_mm: 6.2,
        slot_mouth_width_mm: 6.2,
        slot_inner_width_mm: 11.0,
        slot_depth_mm: 5.8,
        slot_lip_thickness_mm: 1.8,
        center_bore_diameter_mm: 5.0,
        wall_thickness_mm: 2.0,
        outer_fillet_radius_mm: 1.5,
        nominal_area_mm2: 560.0,
        linear_mass_kg_per_m: 1.51,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "3030",
        aliases: &["30x30", "EU-3030", "GB-3030", "T-3030"],
        standard: "GB/T 5237 / EU 30 Slot-8",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 30.0,
        cols: 1,
        rows: 1,
        width_mm: 30.0,
        height_mm: 30.0,
        slot_width_mm: 8.2,
        slot_mouth_width_mm: 8.2,
        slot_inner_width_mm: 16.0,
        slot_depth_mm: 9.0,
        slot_lip_thickness_mm: 2.5,
        center_bore_diameter_mm: 6.8,
        wall_thickness_mm: 2.2,
        outer_fillet_radius_mm: 2.0,
        nominal_area_mm2: 342.0,
        linear_mass_kg_per_m: 0.92,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "3060",
        aliases: &["30x60", "EU-3060", "GB-3060", "T-3060"],
        standard: "GB/T 5237 / EU 30 Slot-8",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 30.0,
        cols: 1,
        rows: 2,
        width_mm: 30.0,
        height_mm: 60.0,
        slot_width_mm: 8.2,
        slot_mouth_width_mm: 8.2,
        slot_inner_width_mm: 16.0,
        slot_depth_mm: 9.0,
        slot_lip_thickness_mm: 2.5,
        center_bore_diameter_mm: 6.8,
        wall_thickness_mm: 2.2,
        outer_fillet_radius_mm: 2.0,
        nominal_area_mm2: 675.0,
        linear_mass_kg_per_m: 1.82,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "4040",
        aliases: &["40x40", "EU-4040", "GB-4040", "T-4040"],
        standard: "GB/T 5237 / EU 40 Slot-8",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 40.0,
        cols: 1,
        rows: 1,
        width_mm: 40.0,
        height_mm: 40.0,
        slot_width_mm: 8.2,
        slot_mouth_width_mm: 8.2,
        slot_inner_width_mm: 18.6,
        slot_depth_mm: 12.0,
        slot_lip_thickness_mm: 3.2,
        center_bore_diameter_mm: 10.2,
        wall_thickness_mm: 2.8,
        outer_fillet_radius_mm: 2.5,
        nominal_area_mm2: 590.0,
        linear_mass_kg_per_m: 1.59,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "4060",
        aliases: &["40x60", "60x40", "EU-4060", "GB-4060", "H4060", "AOB02-H4060"],
        standard: "GB/T 5237 / EU 40x60 Slot-8",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 40.0,
        cols: 1,
        rows: 1,
        width_mm: 60.0,
        height_mm: 40.0,
        slot_width_mm: 8.2,
        slot_mouth_width_mm: 8.2,
        slot_inner_width_mm: 18.6,
        slot_depth_mm: 11.0,
        slot_lip_thickness_mm: 3.0,
        center_bore_diameter_mm: 10.2,
        wall_thickness_mm: 2.6,
        outer_fillet_radius_mm: 2.0,
        nominal_area_mm2: 920.0,
        linear_mass_kg_per_m: 2.48,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "4080",
        aliases: &["40x80", "EU-4080", "GB-4080", "T-4080"],
        standard: "GB/T 5237 / EU 40 Slot-8",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 40.0,
        cols: 1,
        rows: 2,
        width_mm: 40.0,
        height_mm: 80.0,
        slot_width_mm: 8.2,
        slot_mouth_width_mm: 8.2,
        slot_inner_width_mm: 18.6,
        slot_depth_mm: 12.0,
        slot_lip_thickness_mm: 3.2,
        center_bore_diameter_mm: 10.2,
        wall_thickness_mm: 2.8,
        outer_fillet_radius_mm: 2.5,
        nominal_area_mm2: 1170.0,
        linear_mass_kg_per_m: 3.16,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "40120",
        aliases: &["40x120", "120x40", "EU-40120", "GB-40120", "AGB06-40120YA"],
        standard: "GB/T 5237 / EU 40x120 Slot-8",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 40.0,
        cols: 3,
        rows: 1,
        width_mm: 120.0,
        height_mm: 40.0,
        slot_width_mm: 8.2,
        slot_mouth_width_mm: 8.2,
        slot_inner_width_mm: 18.6,
        slot_depth_mm: 11.5,
        slot_lip_thickness_mm: 3.2,
        center_bore_diameter_mm: 6.8,
        wall_thickness_mm: 2.8,
        outer_fillet_radius_mm: 1.5,
        nominal_area_mm2: 1740.0,
        linear_mass_kg_per_m: 4.70,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "4545",
        aliases: &["45x45", "EU-4545", "GB-4545", "T-4545"],
        standard: "Bosch Rexroth 45 Slot-10",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 45.0,
        cols: 1,
        rows: 1,
        width_mm: 45.0,
        height_mm: 45.0,
        slot_width_mm: 10.2,
        slot_mouth_width_mm: 10.2,
        slot_inner_width_mm: 22.0,
        slot_depth_mm: 13.5,
        slot_lip_thickness_mm: 3.5,
        center_bore_diameter_mm: 10.2,
        wall_thickness_mm: 3.0,
        outer_fillet_radius_mm: 2.5,
        nominal_area_mm2: 760.0,
        linear_mass_kg_per_m: 2.05,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "4590",
        aliases: &["45x90", "90x45", "EU-4590", "GB-4590", "H4590Y", "AOB02-H4590Y"],
        standard: "Bosch Rexroth 45x90 Slot-10",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 45.0,
        cols: 2,
        rows: 1,
        width_mm: 90.0,
        height_mm: 45.0,
        slot_width_mm: 10.2,
        slot_mouth_width_mm: 10.2,
        slot_inner_width_mm: 22.0,
        slot_depth_mm: 13.5,
        slot_lip_thickness_mm: 3.5,
        center_bore_diameter_mm: 10.2,
        wall_thickness_mm: 3.0,
        outer_fillet_radius_mm: 2.5,
        nominal_area_mm2: 1480.0,
        linear_mass_kg_per_m: 4.00,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "6060",
        aliases: &["60x60", "EU-6060", "GB-6060", "T-6060"],
        standard: "GB/T 5237 / EU 30-grid 60x60 Slot-8",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 30.0,
        cols: 2,
        rows: 2,
        width_mm: 60.0,
        height_mm: 60.0,
        slot_width_mm: 8.2,
        slot_mouth_width_mm: 8.2,
        slot_inner_width_mm: 16.0,
        slot_depth_mm: 9.0,
        slot_lip_thickness_mm: 2.5,
        center_bore_diameter_mm: 6.8,
        wall_thickness_mm: 2.5,
        outer_fillet_radius_mm: 2.0,
        nominal_area_mm2: 1410.0,
        linear_mass_kg_per_m: 3.81,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "8080",
        aliases: &["80x80", "EU-8080", "GB-8080", "T-8080", "8840"],
        standard: "GB/T 5237 / EU 40-grid 80x80 Slot-8",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 40.0,
        cols: 2,
        rows: 2,
        width_mm: 80.0,
        height_mm: 80.0,
        slot_width_mm: 8.2,
        slot_mouth_width_mm: 8.2,
        slot_inner_width_mm: 18.6,
        slot_depth_mm: 12.0,
        slot_lip_thickness_mm: 3.2,
        center_bore_diameter_mm: 10.2,
        wall_thickness_mm: 3.0,
        outer_fillet_radius_mm: 2.5,
        nominal_area_mm2: 2420.0,
        linear_mass_kg_per_m: 6.53,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "9090",
        aliases: &["90x90", "EU-9090", "GB-9090", "H9090Y", "AOB02-H9090Y"],
        standard: "Bosch Rexroth 90x90 Slot-10",
        series: ProfileSeries::MetricTSlot,
        pitch_mm: 45.0,
        cols: 2,
        rows: 2,
        width_mm: 90.0,
        height_mm: 90.0,
        slot_width_mm: 10.2,
        slot_mouth_width_mm: 10.2,
        slot_inner_width_mm: 22.0,
        slot_depth_mm: 13.5,
        slot_lip_thickness_mm: 3.5,
        center_bore_diameter_mm: 10.2,
        wall_thickness_mm: 3.0,
        outer_fillet_radius_mm: 2.0,
        nominal_area_mm2: 3120.0,
        linear_mass_kg_per_m: 8.42,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "2020-V",
        aliases: &["V-2020", "V2020", "2020V", "2020-V-SLOT"],
        standard: "OpenBuilds V-Slot 2020",
        series: ProfileSeries::VSlot,
        pitch_mm: 20.0,
        cols: 1,
        rows: 1,
        width_mm: 20.0,
        height_mm: 20.0,
        slot_width_mm: 6.2,
        slot_mouth_width_mm: 9.2,
        slot_inner_width_mm: 11.0,
        slot_depth_mm: 6.0,
        slot_lip_thickness_mm: 1.8,
        center_bore_diameter_mm: 4.2,
        wall_thickness_mm: 1.8,
        outer_fillet_radius_mm: 1.0,
        nominal_area_mm2: 155.0,
        linear_mass_kg_per_m: 0.42,
        recommended_material: "Al-6063-T5",
    },
    ExtrusionProfileSpec {
        code: "2040-V",
        aliases: &["V-2040", "V2040", "2040V", "2040-V-SLOT"],
        standard: "OpenBuilds V-Slot 2040",
        series: ProfileSeries::VSlot,
        pitch_mm: 20.0,
        cols: 1,
        rows: 2,
        width_mm: 20.0,
        height_mm: 40.0,
        slot_width_mm: 6.2,
        slot_mouth_width_mm: 9.2,
        slot_inner_width_mm: 11.0,
        slot_depth_mm: 6.0,
        slot_lip_thickness_mm: 1.8,
        center_bore_diameter_mm: 4.2,
        wall_thickness_mm: 1.8,
        outer_fillet_radius_mm: 1.0,
        nominal_area_mm2: 304.0,
        linear_mass_kg_per_m: 0.82,
        recommended_material: "Al-6063-T5",
    },
];

/// Return all cataloged standard aluminum extrusion profiles.
pub fn list_extrusion_profiles() -> &'static [ExtrusionProfileSpec] {
    EXTRUSION_PROFILES
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DutyTier {
    Light,
    Standard,
    Heavy,
}

impl DutyTier {
    fn wall_scale(self) -> f64 {
        match self {
            Self::Light => 0.86,
            Self::Standard => 1.0,
            Self::Heavy => 1.15,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedProfileQuery {
    sealed_sides: [bool; 4], // Bottom, Right, Top, Left
    quarter_round: bool,
    only_top_slot: bool,
    only_lr_slots: bool,
    duty_tier: DutyTier,
}

fn find_base_spec(token: &str) -> Option<ExtrusionProfileSpec> {
    EXTRUSION_PROFILES
        .iter()
        .find(|spec| {
            spec.code.eq_ignore_ascii_case(token)
                || spec.aliases.iter().any(|alias| alias.eq_ignore_ascii_case(token))
        })
        .copied()
}

fn strip_vendor_prefixes(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_uppercase();
    for prefix in [
        "TXCL-H6-",
        "ATY05-F-",
        "ATY05-",
        "AOB05-",
        "AOB02-",
        "AGB06-",
        "ATS05-",
        "ATS02-",
        "FL-",
        "FL_",
        "EU-",
        "GB-",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_owned();
        }
    }
    if s.starts_with("T-") && s.len() > 2 && s.as_bytes()[2].is_ascii_digit() {
        s = s[2..].to_owned();
    }
    if (s.starts_with('J') || s.starts_with('H')) && s.len() > 1 && s.as_bytes()[1].is_ascii_digit() {
        s = s[1..].to_owned();
    }
    s
}

fn extract_duty_tier(tail: &str) -> (String, DutyTier) {
    if matches!(tail, "-V" | "V" | "-V-SLOT") {
        return (tail.to_owned(), DutyTier::Standard);
    }
    let mut geom = tail.to_owned();
    let mut tier = DutyTier::Standard;
    for (suffix, duty) in [
        ("-HY", DutyTier::Heavy),
        ("_HY", DutyTier::Heavy),
        ("HY", DutyTier::Heavy),
        ("-H", DutyTier::Heavy),
        ("_H", DutyTier::Heavy),
        ("H", DutyTier::Heavy),
        ("-L", DutyTier::Light),
        ("_L", DutyTier::Light),
        ("L", DutyTier::Light),
    ] {
        if suffix == "L" && geom.contains("SLOT") {
            continue;
        }
        if let Some(stripped) = geom.strip_suffix(suffix) {
            geom = stripped.to_owned();
            tier = duty;
            break;
        }
    }
    if tier == DutyTier::Standard {
        for (prefix, duty) in [
            ("-HY", DutyTier::Heavy),
            ("_HY", DutyTier::Heavy),
            ("HY", DutyTier::Heavy),
            ("-H", DutyTier::Heavy),
            ("_H", DutyTier::Heavy),
            ("H", DutyTier::Heavy),
            ("-L", DutyTier::Light),
            ("_L", DutyTier::Light),
            ("L", DutyTier::Light),
        ] {
            if let Some(stripped) = geom.strip_prefix(prefix) {
                geom = stripped.to_owned();
                tier = duty;
                break;
            }
        }
    }
    let cleaned = if matches!(geom.as_str(), "-V" | "V" | "-V-SLOT") {
        geom
    } else {
        geom.trim_matches(|c| c == '-' || c == '_').to_owned()
    };
    (cleaned, tier)
}

fn apply_duty_tier(mut spec: ExtrusionProfileSpec, duty_tier: DutyTier) -> ExtrusionProfileSpec {
    let scale = duty_tier.wall_scale();
    if (scale - 1.0).abs() > 1e-9 {
        spec.wall_thickness_mm = round6(spec.wall_thickness_mm * scale);
        let max_lip = (spec.slot_depth_mm - 1.5).max(0.8);
        spec.slot_lip_thickness_mm = round6((spec.slot_lip_thickness_mm * scale).clamp(0.8, max_lip));
    }
    spec
}

fn resolve_profile_and_variant(code: &str) -> Result<(ExtrusionProfileSpec, ParsedProfileQuery), StdLibError> {
    if let Some(spec) = find_base_spec(code.trim()) {
        return Ok((
            spec,
            ParsedProfileQuery {
                sealed_sides: [false; 4],
                quarter_round: false,
                only_top_slot: spec.code == "1020",
                only_lr_slots: spec.code == "1530",
                duty_tier: DutyTier::Standard,
            },
        ));
    }

    let normalized = strip_vendor_prefixes(code);
    if let Some(spec) = find_base_spec(&normalized) {
        return Ok((
            spec,
            ParsedProfileQuery {
                sealed_sides: [false; 4],
                quarter_round: false,
                only_top_slot: spec.code == "1020",
                only_lr_slots: spec.code == "1530",
                duty_tier: DutyTier::Standard,
            },
        ));
    }

    // Match leading numeric grid size (longest first, e.g. 40120 before 4012/4040).
    let digits_len = normalized
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits_len >= 4 {
        let (head_raw, tail) = normalized.split_at(digits_len);
        let mapped_head = if head_raw == "8840" { "8080" } else { head_raw };
        if let Some(base_spec) = find_base_spec(mapped_head) {
            let (geom_tail, duty_tier) = extract_duty_tier(tail);
            if matches!(geom_tail.as_str(), "-V" | "V" | "-V-SLOT") {
                if let Some(v_spec) = find_base_spec(&format!("{mapped_head}-V")) {
                    return Ok((
                        apply_duty_tier(v_spec, duty_tier),
                        ParsedProfileQuery {
                            sealed_sides: [false; 4],
                            quarter_round: false,
                            only_top_slot: false,
                            only_lr_slots: false,
                            duty_tier,
                        },
                    ));
                }
            }
            let has_r = head_raw == "8840" || (geom_tail.contains('R') && !geom_tail.ends_with("JR"));
            let sealed_sides = if mapped_head == "1530" && geom_tail.contains('D') {
                [false, true, false, false]
            } else if geom_tail.ends_with("GEE") || geom_tail.ends_with("GE") || geom_tail.contains("AE") {
                [true, true, false, true]
            } else if geom_tail.ends_with("EE") {
                [true, true, false, false]
            } else if geom_tail.ends_with('G') {
                [false, true, false, true]
            } else if geom_tail.ends_with('E') || geom_tail.ends_with("FE") || geom_tail.ends_with("RE") {
                [true, false, false, false]
            } else {
                [false; 4]
            };
            return Ok((
                apply_duty_tier(base_spec, duty_tier),
                ParsedProfileQuery {
                    sealed_sides,
                    quarter_round: has_r,
                    only_top_slot: mapped_head == "1020",
                    only_lr_slots: mapped_head == "1530",
                    duty_tier,
                },
            ));
        }
    }

    Err(StdLibError::UnknownProfile(code.to_owned()))
}

/// Look up an extrusion profile by canonical code, alias, or vendor variant (case-insensitive).
pub fn lookup_extrusion_profile(code: &str) -> Result<ExtrusionProfileSpec, StdLibError> {
    resolve_profile_and_variant(code).map(|(spec, _)| spec)
}

fn round6(value: f64) -> f64 {
    (value * 1.0e6).round() / 1.0e6
}

fn pt(x: f64, y: f64) -> [f64; 2] {
    [round6(x), round6(y)]
}

#[derive(Clone, Copy)]
enum Side {
    Bottom,
    Right,
    Top,
    Left,
}

fn map_side_local(side: Side, half_w: f64, half_h: f64, s: f64, n: f64) -> [f64; 2] {
    match side {
        Side::Bottom => pt(s, -half_h + n),
        Side::Right => pt(half_w - n, s),
        Side::Top => pt(-s, half_h - n),
        Side::Left => pt(-half_w + n, -s),
    }
}

fn append_slot_points(
    pts: &mut Vec<[f64; 2]>,
    side: Side,
    half_w: f64,
    half_h: f64,
    spec: &ExtrusionProfileSpec,
    center_s: f64,
    bevel_corner_web: bool,
) {
    let mouth_h = 0.5 * spec.slot_mouth_width_mm;
    let throat_h = 0.5 * spec.slot_width_mm;
    let inner_h = 0.5 * spec.slot_inner_width_mm;
    let bevel_d = if spec.series == ProfileSeries::VSlot {
        (mouth_h - throat_h).max(0.0)
    } else {
        0.0
    };
    let lip_d = spec.slot_lip_thickness_mm.max(bevel_d + 0.4);
    let shoulder_d = (lip_d + 1.2).min(spec.slot_depth_mm - 1.0);
    let depth = spec.slot_depth_mm;

    let mut push_sn = |s: f64, n: f64| pts.push(map_side_local(side, half_w, half_h, s, n));

    push_sn(center_s - mouth_h, 0.0);
    if bevel_d > 1e-6 {
        push_sn(center_s - throat_h, bevel_d);
    }
    push_sn(center_s - throat_h, lip_d);
    push_sn(center_s - inner_h, shoulder_d);
    let diag_margin = (0.55 * spec.wall_thickness_mm).max(1.0);
    let diag_limit = 0.5 * spec.pitch_mm - diag_margin;
    if bevel_corner_web && inner_h + depth > diag_limit {
        let chamfer_d = shoulder_d.max(diag_limit - inner_h).min(depth - 0.3);
        let bottom_h = (0.35 * spec.slot_width_mm).max(diag_limit - depth).min(inner_h - 0.3);
        if chamfer_d > shoulder_d + 1e-6 {
            push_sn(center_s - inner_h, chamfer_d);
        }
        push_sn(center_s - bottom_h, depth);
        push_sn(center_s + bottom_h, depth);
        if chamfer_d > shoulder_d + 1e-6 {
            push_sn(center_s + inner_h, chamfer_d);
        }
    } else {
        push_sn(center_s - inner_h, depth);
        push_sn(center_s + inner_h, depth);
    }
    push_sn(center_s + inner_h, shoulder_d);
    push_sn(center_s + throat_h, lip_d);
    if bevel_d > 1e-6 {
        push_sn(center_s + throat_h, bevel_d);
    }
    push_sn(center_s + mouth_h, 0.0);
}

fn signed_area_2d(poly: &[[f64; 2]]) -> f64 {
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let j = (i + 1) % poly.len();
        sum += poly[i][0] * poly[j][1] - poly[j][0] * poly[i][1];
    }
    0.5 * sum
}

fn add_sealed_pocket_loop(
    side: Side,
    center_s: f64,
    half_w: f64,
    half_h: f64,
    spec: &ExtrusionProfileSpec,
    pocket_idx: usize,
    bevel_corner_web: bool,
    entities: &mut Vec<ProfileEntity2D>,
    loops: &mut Vec<ProfileLoopSpec2D>,
) -> f64 {
    let inner_h = (0.5 * spec.slot_inner_width_mm).min(0.45 * spec.pitch_mm);
    let span = match side {
        Side::Bottom | Side::Top => half_h,
        Side::Right | Side::Left => half_w,
    };
    let n_outer = spec.wall_thickness_mm.max(1.8);
    let n_inner = (spec.slot_depth_mm).min(span - 0.5 * spec.center_bore_diameter_mm - 1.6);
    if n_inner - n_outer < 1.5 || inner_h < 1.5 {
        return 0.0;
    }
    // Pocket corners in CCW order when reversed/viewed as an inner cavity:
    // map_side_local increases depth `n` inward.
    let diag_margin = (0.55 * spec.wall_thickness_mm).max(1.0);
    let p_diag = 0.5 * spec.pitch_mm - diag_margin - 0.35;
    let pts: Vec<[f64; 2]> = if bevel_corner_web && inner_h + n_inner > p_diag {
        let chamfer_d = n_outer.max(p_diag - inner_h).min(n_inner - 0.3);
        let bottom_h = (0.30 * spec.slot_width_mm).max(p_diag - n_inner).min(inner_h - 0.3);
        let mut poly = vec![map_side_local(side, half_w, half_h, center_s - inner_h, n_outer)];
        if chamfer_d > n_outer + 1e-6 {
            poly.push(map_side_local(side, half_w, half_h, center_s - inner_h, chamfer_d));
        }
        poly.push(map_side_local(side, half_w, half_h, center_s - bottom_h, n_inner));
        poly.push(map_side_local(side, half_w, half_h, center_s + bottom_h, n_inner));
        if chamfer_d > n_outer + 1e-6 {
            poly.push(map_side_local(side, half_w, half_h, center_s + inner_h, chamfer_d));
        }
        poly.push(map_side_local(side, half_w, half_h, center_s + inner_h, n_outer));
        poly
    } else {
        vec![
            map_side_local(side, half_w, half_h, center_s - inner_h, n_outer),
            map_side_local(side, half_w, half_h, center_s - inner_h, n_inner),
            map_side_local(side, half_w, half_h, center_s + inner_h, n_inner),
            map_side_local(side, half_w, half_h, center_s + inner_h, n_outer),
        ]
    };
    let n_pts = pts.len();
    let mut seg_ids = Vec::with_capacity(n_pts);
    for i in 0..n_pts {
        let eid = format!("pocket_{pocket_idx}_l_{i}");
        entities.push(ProfileEntity2D::Line {
            id: eid.clone(),
            start_mm: pts[i],
            end_mm: pts[(i + 1) % n_pts],
        });
        seg_ids.push(eid);
    }
    loops.push(ProfileLoopSpec2D {
        id: format!("pocket_loop_{pocket_idx}"),
        entity_ids: seg_ids,
        is_outer: false,
    });
    signed_area_2d(&pts).abs()
}

fn arc_sweep_rad(center: [f64; 2], start: [f64; 2], end: [f64; 2], ccw: bool) -> f64 {
    let a0 = (start[1] - center[1]).atan2(start[0] - center[0]);
    let a1 = (end[1] - center[1]).atan2(end[0] - center[0]);
    let mut d = a1 - a0;
    if ccw {
        if d <= 1e-9 {
            d += std::f64::consts::TAU;
        }
    } else if d >= -1e-9 {
        d -= std::f64::consts::TAU;
    }
    d
}

fn exact_loop_area_mm2(entity_ids: &[String], entities: &[ProfileEntity2D]) -> f64 {
    let mut signed = 0.0;
    for eid in entity_ids {
        let Some(ent) = entities.iter().find(|e| match e {
            ProfileEntity2D::Line { id, .. }
            | ProfileEntity2D::Arc { id, .. }
            | ProfileEntity2D::Circle { id, .. } => id == eid,
        }) else {
            continue;
        };
        match ent {
            ProfileEntity2D::Line {
                start_mm, end_mm, ..
            } => {
                signed += 0.5 * (start_mm[0] * end_mm[1] - end_mm[0] * start_mm[1]);
            }
            ProfileEntity2D::Arc {
                center_mm,
                start_mm,
                end_mm,
                ccw,
                ..
            } => {
                signed += 0.5 * (start_mm[0] * end_mm[1] - end_mm[0] * start_mm[1]);
                let r = (start_mm[0] - center_mm[0]).hypot(start_mm[1] - center_mm[1]);
                let dth = arc_sweep_rad(*center_mm, *start_mm, *end_mm, *ccw);
                signed += 0.5 * r * r * (dth - dth.sin());
            }
            ProfileEntity2D::Circle { radius_mm, .. } => {
                return std::f64::consts::PI * radius_mm * radius_mm;
            }
        }
    }
    signed.abs()
}

fn push_relief_polygon_loop(
    relief_idx: usize,
    pts: &[[f64; 2]],
    entities: &mut Vec<ProfileEntity2D>,
    loops: &mut Vec<ProfileLoopSpec2D>,
) {
    let n = pts.len();
    let mut seg_ids = Vec::with_capacity(n);
    for i in 0..n {
        let eid = format!("relief_{relief_idx}_l_{i}");
        entities.push(ProfileEntity2D::Line {
            id: eid.clone(),
            start_mm: pts[i],
            end_mm: pts[(i + 1) % n],
        });
        seg_ids.push(eid);
    }
    loops.push(ProfileLoopSpec2D {
        id: format!("relief_loop_{relief_idx}"),
        entity_ids: seg_ids,
        is_outer: false,
    });
}

fn add_quarter_round_relief_loops(
    spec: &ExtrusionProfileSpec,
    hx: f64,
    hy: f64,
    entities: &mut Vec<ProfileEntity2D>,
    loops: &mut Vec<ProfileLoopSpec2D>,
) {
    if spec.cols >= 2 {
        // 8840R: 1 central chamfered hub pocket + 2 curved-quadrant sector chambers.
        let w_r = spec.wall_thickness_mm.max(1.8);
        let c_half = (8.0 - 0.35 * w_r).max(6.2);
        let cham = 1.5;
        let center_pts = [
            pt(-c_half, -c_half + cham),
            pt(-c_half + cham, -c_half),
            pt(c_half - cham, -c_half),
            pt(c_half, -c_half + cham),
            pt(c_half, c_half - cham),
            pt(c_half - cham, c_half),
            pt(-c_half + cham, c_half),
            pt(-c_half, c_half - cham),
        ];
        push_relief_polygon_loop(0, &center_pts, entities, loops);

        let r_in = c_half + w_r.max(2.8);
        let r_out = hx - w_r;
        let y_min = -0.5 * spec.pitch_mm + 0.5 * spec.slot_inner_width_mm + w_r;
        let rib_shift = 0.5 * w_r * std::f64::consts::SQRT_2;
        if r_out > r_in + 3.0 && y_min < -1.0 {
            let b = -2.0 * rib_shift;
            let u_out = (-b + (b * b - 8.0 * (rib_shift * rib_shift - r_out * r_out)).sqrt()) / 4.0;
            let u_in = (-b + (b * b - 8.0 * (rib_shift * rib_shift - r_in * r_in)).sqrt()) / 4.0;
            let p_out_rib = pt(u_out, u_out - rib_shift);
            let p_in_rib = pt(u_in, u_in - rib_shift);

            // relief_loop_1: lower curved-quadrant chamber
            let p_start = pt(r_in, y_min);
            let p_bot_r = pt(r_out, y_min);
            let p_arc0 = pt(r_out, 0.0);
            let p_in0 = pt(r_in, 0.0);
            let mut l1 = Vec::new();
            for (idx, (s, e)) in [
                (p_start, p_bot_r),
                (p_bot_r, p_arc0),
            ]
            .into_iter()
            .enumerate()
            {
                let eid = format!("relief_1_l_{idx}");
                entities.push(ProfileEntity2D::Line {
                    id: eid.clone(),
                    start_mm: s,
                    end_mm: e,
                });
                l1.push(eid);
            }
            let eid_arc_out = "relief_1_arc_2".to_owned();
            entities.push(ProfileEntity2D::Arc {
                id: eid_arc_out.clone(),
                center_mm: pt(0.0, 0.0),
                start_mm: p_arc0,
                end_mm: p_out_rib,
                ccw: true,
            });
            l1.push(eid_arc_out);
            let eid_rib = "relief_1_l_3".to_owned();
            entities.push(ProfileEntity2D::Line {
                id: eid_rib.clone(),
                start_mm: p_out_rib,
                end_mm: p_in_rib,
            });
            l1.push(eid_rib);
            let eid_arc_in = "relief_1_arc_4".to_owned();
            entities.push(ProfileEntity2D::Arc {
                id: eid_arc_in.clone(),
                center_mm: pt(0.0, 0.0),
                start_mm: p_in_rib,
                end_mm: p_in0,
                ccw: false,
            });
            l1.push(eid_arc_in);
            let eid_close = "relief_1_l_5".to_owned();
            entities.push(ProfileEntity2D::Line {
                id: eid_close.clone(),
                start_mm: p_in0,
                end_mm: p_start,
            });
            l1.push(eid_close);
            loops.push(ProfileLoopSpec2D {
                id: "relief_loop_1".to_owned(),
                entity_ids: l1,
                is_outer: false,
            });

            // relief_loop_2: upper curved-quadrant chamber (mirror across y = x, CCW)
            let q_start = pt(y_min, r_in);
            let q_in0 = pt(0.0, r_in);
            let q_in_rib = pt(p_in_rib[1], p_in_rib[0]);
            let q_out_rib = pt(p_out_rib[1], p_out_rib[0]);
            let q_arc0 = pt(0.0, r_out);
            let q_top_l = pt(y_min, r_out);
            let mut l2 = Vec::new();
            let eid0 = "relief_2_l_0".to_owned();
            entities.push(ProfileEntity2D::Line {
                id: eid0.clone(),
                start_mm: q_start,
                end_mm: q_in0,
            });
            l2.push(eid0);
            let eid1 = "relief_2_arc_1".to_owned();
            entities.push(ProfileEntity2D::Arc {
                id: eid1.clone(),
                center_mm: pt(0.0, 0.0),
                start_mm: q_in0,
                end_mm: q_in_rib,
                ccw: false,
            });
            l2.push(eid1);
            let eid2 = "relief_2_l_2".to_owned();
            entities.push(ProfileEntity2D::Line {
                id: eid2.clone(),
                start_mm: q_in_rib,
                end_mm: q_out_rib,
            });
            l2.push(eid2);
            let eid3 = "relief_2_arc_3".to_owned();
            entities.push(ProfileEntity2D::Arc {
                id: eid3.clone(),
                center_mm: pt(0.0, 0.0),
                start_mm: q_out_rib,
                end_mm: q_arc0,
                ccw: true,
            });
            l2.push(eid3);
            for (idx, (s, e)) in [(q_arc0, q_top_l), (q_top_l, q_start)].into_iter().enumerate() {
                let eid = format!("relief_2_l_{}", idx + 4);
                entities.push(ProfileEntity2D::Line {
                    id: eid.clone(),
                    start_mm: s,
                    end_mm: e,
                });
                l2.push(eid);
            }
            loops.push(ProfileLoopSpec2D {
                id: "relief_loop_2".to_owned(),
                entity_ids: l2,
                is_outer: false,
            });
        }
        return;
    }

    // 4040R: 3 weight-relief chambers (bottom-left corner pocket + lower/upper R40 crescents).
    let w = (1.86 * (spec.wall_thickness_mm / 2.8)).clamp(1.60, 2.30);
    let r_out = spec.width_mm - w;
    let r_hub = 0.5 * spec.center_bore_diameter_mm + w;
    let y_bot = -hy + w;
    let x_slot = 0.5 * spec.slot_inner_width_mm + w;

    // relief_loop_0: bottom-left corner pocket clearing the R2.5 corner fillet.
    let bl_cham = (y_bot + 2.2).min(-15.5);
    let bl_pts = [
        pt(-hx + w, bl_cham),
        pt(bl_cham, -hy + w),
        pt(-x_slot, -hy + w),
        pt(-x_slot, -x_slot),
        pt(-hx + w, -x_slot),
    ];
    push_relief_polygon_loop(0, &bl_pts, entities, loops);

    let rib_shift = 0.5 * (w * 1.1).max(2.0) * std::f64::consts::SQRT_2;
    let b = -2.0 * rib_shift;
    let disc_out = b * b - 8.0 * (rib_shift * rib_shift - r_out * r_out);
    let disc_hub = b * b - 8.0 * (rib_shift * rib_shift - r_hub * r_hub);
    let diag_margin = (0.55 * spec.wall_thickness_mm).max(1.0);
    let diag_limit = 0.5 * spec.pitch_mm - diag_margin;
    let chamfer_c = (diag_limit - hx) + w * std::f64::consts::SQRT_2;
    let disc_ch = 2.0 * r_hub * r_hub - chamfer_c * chamfer_c;
    if disc_out > 0.0 && disc_hub > 0.0 && disc_ch > 0.0 {
        let u_out = (-b + disc_out.sqrt()) / 4.0;
        let px_rib_out = u_out - hx;
        let py_rib_out = px_rib_out - rib_shift;
        let x_arc_bot = -hx + (r_out * r_out - (y_bot + hy) * (y_bot + hy)).sqrt();
        let xi = (-b + disc_hub.sqrt()) / 4.0;
        let yi = xi - rib_shift;
        let y_ch = chamfer_c - x_slot;
        let x_int = 0.5 * (chamfer_c + disc_ch.sqrt());
        let y_int = chamfer_c - x_int;

        let p_slot_bot = pt(x_slot, y_bot);
        let p_arc0 = pt(x_arc_bot, y_bot);
        let p_arc1 = pt(px_rib_out, py_rib_out);
        let p_hub1 = pt(xi, yi);
        let p_hub0 = pt(x_int, y_int);
        let p_slot_ch = pt(x_slot, y_ch);

        // relief_loop_1: bottom-right R40 crescent
        let mut l1 = Vec::new();
        let e0 = "relief_1_l_0".to_owned();
        entities.push(ProfileEntity2D::Line {
            id: e0.clone(),
            start_mm: p_slot_bot,
            end_mm: p_arc0,
        });
        l1.push(e0);
        let e1 = "relief_1_arc_1".to_owned();
        entities.push(ProfileEntity2D::Arc {
            id: e1.clone(),
            center_mm: pt(-hx, -hy),
            start_mm: p_arc0,
            end_mm: p_arc1,
            ccw: true,
        });
        l1.push(e1);
        let e2 = "relief_1_l_2".to_owned();
        entities.push(ProfileEntity2D::Line {
            id: e2.clone(),
            start_mm: p_arc1,
            end_mm: p_hub1,
        });
        l1.push(e2);
        let e3 = "relief_1_arc_3".to_owned();
        entities.push(ProfileEntity2D::Arc {
            id: e3.clone(),
            center_mm: pt(0.0, 0.0),
            start_mm: p_hub1,
            end_mm: p_hub0,
            ccw: false,
        });
        l1.push(e3);
        let e4 = "relief_1_l_4".to_owned();
        entities.push(ProfileEntity2D::Line {
            id: e4.clone(),
            start_mm: p_hub0,
            end_mm: p_slot_ch,
        });
        l1.push(e4);
        let e5 = "relief_1_l_5".to_owned();
        entities.push(ProfileEntity2D::Line {
            id: e5.clone(),
            start_mm: p_slot_ch,
            end_mm: p_slot_bot,
        });
        l1.push(e5);
        loops.push(ProfileLoopSpec2D {
            id: "relief_loop_1".to_owned(),
            entity_ids: l1,
            is_outer: false,
        });

        // relief_loop_2: top-left R40 crescent (mirror across y = x, CCW)
        let q_slot_bot = pt(y_bot, x_slot);
        let q_slot_ch = pt(y_ch, x_slot);
        let q_hub0 = pt(y_int, x_int);
        let q_hub1 = pt(yi, xi);
        let q_arc1 = pt(py_rib_out, px_rib_out);
        let q_arc0 = pt(y_bot, x_arc_bot);
        let mut l2 = Vec::new();
        let f0 = "relief_2_l_0".to_owned();
        entities.push(ProfileEntity2D::Line {
            id: f0.clone(),
            start_mm: q_slot_bot,
            end_mm: q_slot_ch,
        });
        l2.push(f0);
        let f1 = "relief_2_l_1".to_owned();
        entities.push(ProfileEntity2D::Line {
            id: f1.clone(),
            start_mm: q_slot_ch,
            end_mm: q_hub0,
        });
        l2.push(f1);
        let f2 = "relief_2_arc_2".to_owned();
        entities.push(ProfileEntity2D::Arc {
            id: f2.clone(),
            center_mm: pt(0.0, 0.0),
            start_mm: q_hub0,
            end_mm: q_hub1,
            ccw: false,
        });
        l2.push(f2);
        let f3 = "relief_2_l_3".to_owned();
        entities.push(ProfileEntity2D::Line {
            id: f3.clone(),
            start_mm: q_hub1,
            end_mm: q_arc1,
        });
        l2.push(f3);
        let f4 = "relief_2_arc_4".to_owned();
        entities.push(ProfileEntity2D::Arc {
            id: f4.clone(),
            center_mm: pt(-hx, -hy),
            start_mm: q_arc1,
            end_mm: q_arc0,
            ccw: true,
        });
        l2.push(f4);
        let f5 = "relief_2_l_5".to_owned();
        entities.push(ProfileEntity2D::Line {
            id: f5.clone(),
            start_mm: q_arc0,
            end_mm: q_slot_bot,
        });
        l2.push(f5);
        loops.push(ProfileLoopSpec2D {
            id: "relief_loop_2".to_owned(),
            entity_ids: l2,
            is_outer: false,
        });
    }
}

/// Generate an exact closed 2D cross section (outer T-slot / V-slot contour
/// with corner fillets plus circular center bores and any sealed-slot pockets)
/// for the given profile code or vendor variant.
pub fn build_extrusion_cross_section(code: &str) -> Result<ExtrusionCrossSection2D, StdLibError> {
    let (spec, variant) = resolve_profile_and_variant(code)?;
    let hx = 0.5 * spec.width_mm;
    let hy = 0.5 * spec.height_mm;
    let r = spec.outer_fillet_radius_mm;

    let slot_centers = |count: usize, total_len: f64| -> Vec<f64> {
        let start = -0.5 * total_len + 0.5 * spec.pitch_mm;
        (0..count)
            .map(|idx| start + (idx as f64) * spec.pitch_mm)
            .collect()
    };

    let mut entities = Vec::new();
    let mut outer_ids = Vec::new();
    let mut outer_poly_pts = Vec::new();
    let mut loops = Vec::new();
    let mut seg_idx = 0usize;
    let mut pocket_idx = 0usize;
    let mut pocket_area = 0.0;

    let push_outer_line = |cursor: &mut [f64; 2],
                           to: [f64; 2],
                           seg_idx: &mut usize,
                           outer_poly_pts: &mut Vec<[f64; 2]>,
                           outer_ids: &mut Vec<String>,
                           entities: &mut Vec<ProfileEntity2D>| {
        if (to[0] - cursor[0]).hypot(to[1] - cursor[1]) > 1e-7 {
            let id = format!("outer_l_{}", *seg_idx);
            *seg_idx += 1;
            outer_poly_pts.push(*cursor);
            outer_ids.push(id.clone());
            entities.push(ProfileEntity2D::Line {
                id,
                start_mm: *cursor,
                end_mm: to,
            });
            *cursor = to;
        }
    };

    let bevel_corner_web = !(variant.only_top_slot || variant.only_lr_slots);

    if variant.quarter_round && (spec.width_mm - spec.height_mm).abs() < 1e-6 {
        // 4040R / 8840R family: Bottom + Left T-slot faces, bottom-left corner fillet,
        // and a single large quarter-round arc.
        if spec.cols >= 2 {
            // 8840R (80x80 with R40 quadrant arc from (hx, 0) to (0, hy) centered at (0,0)).
            let first_start = pt(-hx + r, -hy);
            let mut cursor = first_start;
            let bottom_centers = slot_centers(spec.cols, spec.width_mm);
            if !variant.sealed_sides[0] {
                let mut pts = Vec::new();
                for c in &bottom_centers {
                    append_slot_points(&mut pts, Side::Bottom, hx, hy, &spec, *c, bevel_corner_web);
                }
                for p in pts {
                    push_outer_line(&mut cursor, p, &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
                }
            } else {
                for c in &bottom_centers {
                    pocket_area += add_sealed_pocket_loop(
                        Side::Bottom,
                        *c,
                        hx,
                        hy,
                        &spec,
                        pocket_idx,
                        bevel_corner_web,
                        &mut entities,
                        &mut loops,
                    );
                    pocket_idx += 1;
                }
            }
            push_outer_line(&mut cursor, pt(hx - r, -hy), &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
            if r > 1e-6 {
                let id = format!("outer_arc_{seg_idx}");
                seg_idx += 1;
                outer_poly_pts.push(cursor);
                outer_ids.push(id.clone());
                entities.push(ProfileEntity2D::Arc {
                    id,
                    center_mm: pt(hx - r, -hy + r),
                    start_mm: pt(hx - r, -hy),
                    end_mm: pt(hx, -hy + r),
                    ccw: true,
                });
                cursor = pt(hx, -hy + r);
            }
            let mut right_pts = Vec::new();
            append_slot_points(&mut right_pts, Side::Right, hx, hy, &spec, -0.5 * spec.pitch_mm, bevel_corner_web);
            for p in right_pts {
                push_outer_line(&mut cursor, p, &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
            }
            push_outer_line(&mut cursor, pt(hx, 0.0), &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
            let q_id = format!("outer_arc_{seg_idx}");
            seg_idx += 1;
            outer_poly_pts.push(cursor);
            outer_ids.push(q_id.clone());
            entities.push(ProfileEntity2D::Arc {
                id: q_id,
                center_mm: pt(0.0, 0.0),
                start_mm: pt(hx, 0.0),
                end_mm: pt(0.0, hy),
                ccw: true,
            });
            cursor = pt(0.0, hy);
            let mut top_pts = Vec::new();
            append_slot_points(&mut top_pts, Side::Top, hx, hy, &spec, 0.5 * spec.pitch_mm, bevel_corner_web);
            for p in top_pts {
                push_outer_line(&mut cursor, p, &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
            }
            push_outer_line(&mut cursor, pt(-hx + r, hy), &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
            if r > 1e-6 {
                let id = format!("outer_arc_{seg_idx}");
                seg_idx += 1;
                outer_poly_pts.push(cursor);
                outer_ids.push(id.clone());
                entities.push(ProfileEntity2D::Arc {
                    id,
                    center_mm: pt(-hx + r, hy - r),
                    start_mm: pt(-hx + r, hy),
                    end_mm: pt(-hx, hy - r),
                    ccw: true,
                });
                cursor = pt(-hx, hy - r);
            }
            let left_centers = slot_centers(spec.rows, spec.height_mm);
            if !variant.sealed_sides[3] {
                let mut pts = Vec::new();
                for c in &left_centers {
                    append_slot_points(&mut pts, Side::Left, hx, hy, &spec, *c, bevel_corner_web);
                }
                for p in pts {
                    push_outer_line(&mut cursor, p, &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
                }
            } else {
                for c in &left_centers {
                    pocket_area += add_sealed_pocket_loop(
                        Side::Left,
                        *c,
                        hx,
                        hy,
                        &spec,
                        pocket_idx,
                        bevel_corner_web,
                        &mut entities,
                        &mut loops,
                    );
                    pocket_idx += 1;
                }
            }
            push_outer_line(&mut cursor, pt(-hx, -hy + r), &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
            if r > 1e-6 {
                let id = format!("outer_arc_{seg_idx}");
                outer_poly_pts.push(cursor);
                outer_ids.push(id.clone());
                entities.push(ProfileEntity2D::Arc {
                    id,
                    center_mm: pt(-hx + r, -hy + r),
                    start_mm: pt(-hx, -hy + r),
                    end_mm: first_start,
                    ccw: true,
                });
            }
        } else {
            // 4040R (40x40 with R40 quadrant arc centered at (-hx, -hy) from (hx, -hy) to (-hx, hy))
            let first_start = pt(-hx + r, -hy);
            let mut cursor = first_start;
            if !variant.sealed_sides[0] {
                let mut pts = Vec::new();
                append_slot_points(&mut pts, Side::Bottom, hx, hy, &spec, 0.0, bevel_corner_web);
                for p in pts {
                    push_outer_line(&mut cursor, p, &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
                }
            } else {
                pocket_area += add_sealed_pocket_loop(
                    Side::Bottom,
                    0.0,
                    hx,
                    hy,
                    &spec,
                    pocket_idx,
                    bevel_corner_web,
                    &mut entities,
                    &mut loops,
                );
                pocket_idx += 1;
            }
            push_outer_line(&mut cursor, pt(hx, -hy), &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
            let q_id = format!("outer_arc_{seg_idx}");
            seg_idx += 1;
            outer_poly_pts.push(cursor);
            outer_ids.push(q_id.clone());
            entities.push(ProfileEntity2D::Arc {
                id: q_id,
                center_mm: pt(-hx, -hy),
                start_mm: pt(hx, -hy),
                end_mm: pt(-hx, hy),
                ccw: true,
            });
            cursor = pt(-hx, hy);
            if !variant.sealed_sides[3] {
                let mut pts = Vec::new();
                append_slot_points(&mut pts, Side::Left, hx, hy, &spec, 0.0, bevel_corner_web);
                for p in pts {
                    push_outer_line(&mut cursor, p, &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
                }
            } else {
                pocket_area += add_sealed_pocket_loop(
                    Side::Left,
                    0.0,
                    hx,
                    hy,
                    &spec,
                    pocket_idx,
                    bevel_corner_web,
                    &mut entities,
                    &mut loops,
                );
            }
            push_outer_line(&mut cursor, pt(-hx, -hy + r), &mut seg_idx, &mut outer_poly_pts, &mut outer_ids, &mut entities);
            if r > 1e-6 {
                let id = format!("outer_arc_{seg_idx}");
                outer_poly_pts.push(cursor);
                outer_ids.push(id.clone());
                entities.push(ProfileEntity2D::Arc {
                    id,
                    center_mm: pt(-hx + r, -hy + r),
                    start_mm: pt(-hx, -hy + r),
                    end_mm: first_start,
                    ccw: true,
                });
            }
        }
    } else {
        let bottom_centers = if variant.only_lr_slots || variant.only_top_slot {
            Vec::new()
        } else {
            slot_centers(spec.cols, spec.width_mm)
        };
        let right_centers = if variant.only_top_slot {
            Vec::new()
        } else {
            slot_centers(spec.rows, spec.height_mm)
        };
        let top_centers = if variant.only_lr_slots {
            Vec::new()
        } else if variant.only_top_slot {
            vec![0.0]
        } else {
            slot_centers(spec.cols, spec.width_mm)
        };
        let left_centers = if variant.only_top_slot {
            Vec::new()
        } else {
            slot_centers(spec.rows, spec.height_mm)
        };

        let sides = [
            (0usize, Side::Bottom, bottom_centers, pt(hx - r, -hy + r), pt(hx - r, -hy), pt(hx, -hy + r)),
            (1usize, Side::Right, right_centers, pt(hx - r, hy - r), pt(hx, hy - r), pt(hx - r, hy)),
            (2usize, Side::Top, top_centers, pt(-hx + r, hy - r), pt(-hx + r, hy), pt(-hx, hy - r)),
            (3usize, Side::Left, left_centers, pt(-hx + r, -hy + r), pt(-hx, -hy + r), pt(-hx + r, -hy)),
        ];

        let first_start = sides[3].5; // (-hx + r, -hy) after bottom-left corner arc
        let mut cursor = first_start;

        for (side_idx, side, centers, arc_center, arc_start, arc_end) in sides {
            let mut pts = Vec::new();
            if !variant.sealed_sides[side_idx] {
                for c in centers {
                    append_slot_points(&mut pts, side, hx, hy, &spec, c, bevel_corner_web);
                }
            } else {
                for c in centers {
                    pocket_area += add_sealed_pocket_loop(
                        side,
                        c,
                        hx,
                        hy,
                        &spec,
                        pocket_idx,
                        bevel_corner_web,
                        &mut entities,
                        &mut loops,
                    );
                    pocket_idx += 1;
                }
            }
            pts.push(arc_start);
            for p in pts {
                if (p[0] - cursor[0]).hypot(p[1] - cursor[1]) > 1e-7 {
                    let id = format!("outer_l_{seg_idx}");
                    seg_idx += 1;
                    outer_poly_pts.push(cursor);
                    outer_ids.push(id.clone());
                    entities.push(ProfileEntity2D::Line {
                        id,
                        start_mm: cursor,
                        end_mm: p,
                    });
                    cursor = p;
                }
            }
            if r > 1e-6 {
                let id = format!("outer_arc_{seg_idx}");
                seg_idx += 1;
                outer_poly_pts.push(cursor);
                outer_ids.push(id.clone());
                entities.push(ProfileEntity2D::Arc {
                    id,
                    center_mm: arc_center,
                    start_mm: arc_start,
                    end_mm: arc_end,
                    ccw: true,
                });
                cursor = arc_end;
            }
        }
        if (cursor[0] - first_start[0]).hypot(cursor[1] - first_start[1]) > 1e-7 {
            let id = format!("outer_l_{seg_idx}");
            outer_poly_pts.push(cursor);
            outer_ids.push(id.clone());
            entities.push(ProfileEntity2D::Line {
                id,
                start_mm: cursor,
                end_mm: first_start,
            });
        }
    }

    loops.insert(
        0,
        ProfileLoopSpec2D {
            id: "outer".to_owned(),
            entity_ids: outer_ids,
            is_outer: true,
        },
    );

    let bore_r = 0.5 * spec.center_bore_diameter_mm;
    let mut bore_idx = 0usize;
    let bore_centers: Vec<[f64; 2]> = if spec.code == "1020" {
        vec![pt(-6.5, -1.5), pt(6.5, -1.5)]
    } else if variant.quarter_round && spec.cols >= 2 {
        let p = 0.5 * spec.pitch_mm;
        vec![pt(-p, -p), pt(-p, p), pt(p, -p)]
    } else {
        let x_centers = slot_centers(spec.cols, spec.width_mm);
        let y_centers = slot_centers(spec.rows, spec.height_mm);
        let mut pts = Vec::with_capacity(x_centers.len() * y_centers.len());
        for &cy in &y_centers {
            for &cx in &x_centers {
                pts.push(pt(cx, cy));
            }
        }
        pts
    };

    if variant.quarter_round && (spec.width_mm - spec.height_mm).abs() < 1e-6 {
        add_quarter_round_relief_loops(&spec, hx, hy, &mut entities, &mut loops);
    }

    for center in bore_centers {
        let eid = format!("bore_{bore_idx}");
        let lid = format!("bore_loop_{bore_idx}");
        bore_idx += 1;
        entities.push(ProfileEntity2D::Circle {
            id: eid.clone(),
            center_mm: center,
            radius_mm: round6(bore_r),
        });
        loops.push(ProfileLoopSpec2D {
            id: lid,
            entity_ids: vec![eid],
            is_outer: false,
        });
    }

    let _ = pocket_area;
    let outer_exact = exact_loop_area_mm2(&loops[0].entity_ids, &entities);
    let inner_exact: f64 = loops[1..]
        .iter()
        .map(|l| exact_loop_area_mm2(&l.entity_ids, &entities))
        .sum();
    let enclosed_area_mm2 = (outer_exact - inner_exact).max(0.0);

    Ok(ExtrusionCrossSection2D {
        spec,
        entities,
        loops,
        enclosed_area_mm2,
    })
}
