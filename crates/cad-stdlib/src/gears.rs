//! ISO 53 / DIN 867 / DIN 3960 external involute gears in the normal system.

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

use crate::StdLibError;

/// Normal-system dimensions for a spur or parallel-axis helical gear.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpurGearInput {
    /// Normal module, in millimetres.
    pub module_mm: f64,
    pub teeth: u32,
    /// Normal pressure angle, default 20°.
    #[serde(default = "standard_pressure_angle")]
    pub pressure_angle_deg: f64,
    /// Profile shift in multiples of the normal module.
    #[serde(default)]
    pub profile_shift_x: f64,
    /// Tooth thinning at this gear's transverse pitch circle, not pair backlash.
    #[serde(default)]
    pub backlash_mm: f64,
    #[serde(default = "standard_addendum")]
    pub addendum_factor: f64,
    #[serde(default = "standard_dedendum")]
    pub dedendum_factor: f64,
    /// Signed pitch helix angle. Zero describes a spur gear.
    #[serde(default)]
    pub helix_angle_deg: f64,
}

fn standard_pressure_angle() -> f64 {
    20.0
}

fn standard_addendum() -> f64 {
    1.0
}

fn standard_dedendum() -> f64 {
    1.25
}

impl Default for SpurGearInput {
    fn default() -> Self {
        Self {
            module_mm: 1.0,
            teeth: 20,
            pressure_angle_deg: standard_pressure_angle(),
            profile_shift_x: 0.0,
            backlash_mm: 0.0,
            addendum_factor: standard_addendum(),
            dedendum_factor: standard_dedendum(),
            helix_angle_deg: 0.0,
        }
    }
}

/// Reference geometry; the diameters and circular tooth thicknesses are transverse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpurGearSpec {
    /// Normal module.
    pub module_mm: f64,
    pub teeth: u32,
    /// Normal pressure angle.
    pub pressure_angle_deg: f64,
    pub helix_angle_deg: f64,
    /// Transverse module.
    pub mt_mm: f64,
    /// Transverse pressure angle.
    pub alpha_t_deg: f64,
    pub pitch_diameter_mm: f64,
    pub base_diameter_mm: f64,
    pub tip_diameter_mm: f64,
    pub root_diameter_mm: f64,
    pub tooth_thickness_pitch_mm: f64,
    pub tooth_thickness_tip_mm: f64,
    pub min_teeth_no_undercut: f64,
    pub undercut_warning: Option<String>,
    /// Positive axial advance per turn, if helical. See `helix_angle_deg` for hand.
    pub helix_lead_mm: Option<f64>,
}

/// Samples in traversal order, including both endpoints. Tangents are analytic
/// first derivatives (mm) with respect to normalized flank arc length in `0..=1`,
/// not unit vectors. At the base circle they give the one-sided radial derivative.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvoluteFlankSamples {
    pub points: Vec<[f64; 2]>,
    pub start_tangent: [f64; 2],
    pub end_tangent: [f64; 2],
}

/// An open transverse tooth chain whose rotated copies close counterclockwise.
/// Points are in millimetres with the gear centre at the origin and the tooth
/// centred on +X. Each arc is described by its midpoint and adjacent endpoints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SingleToothProfile2D {
    /// Sector start at angle `-pi / teeth` on the root circle.
    pub root_start: [f64; 2],
    /// Midpoint of the arc from `root_start` to the right line or flank start.
    pub right_root_arc_mid: [f64; 2],
    /// If present, a radial line runs from here to the first right flank point.
    pub right_root_line_start: Option<[f64; 2]>,
    pub right_flank: InvoluteFlankSamples,
    /// Midpoint between the last right flank point and first left flank point.
    pub tip_arc_mid: [f64; 2],
    pub left_flank: InvoluteFlankSamples,
    /// If present, a radial line runs from the last left flank point to here.
    pub left_root_line_end: Option<[f64; 2]>,
    /// Midpoint of the arc from the left line or flank end to `next_root_start`.
    pub root_arc_mid: [f64; 2],
    /// Sector end at angle `+pi / teeth` on the root circle.
    pub next_root_start: [f64; 2],
}

/// Result of an external parallel-axis mesh audit at the reference centre distance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GearMeshAudit {
    pub normal_modules_match: bool,
    pub pressure_angles_match: bool,
    pub helix_angles_match: bool,
    pub nominal_center_distance_mm: f64,
    /// Actual minus nominal, in millimetres.
    pub center_distance_error_mm: f64,
    pub center_distance_within_tolerance: bool,
}

impl GearMeshAudit {
    pub fn is_compatible(&self) -> bool {
        self.normal_modules_match
            && self.pressure_angles_match
            && self.helix_angles_match
            && self.center_distance_within_tolerance
    }
}

fn invalid_gear(message: impl Into<String>) -> StdLibError {
    StdLibError::InvalidGear(message.into())
}

/// Compute the standalone reference geometry of an external spur or helical gear.
/// The undercut warning is a rack-generation check, not a cutter simulation.
pub fn compute_spur_gear(input: &SpurGearInput) -> Result<SpurGearSpec, StdLibError> {
    let SpurGearInput {
        module_mm,
        teeth,
        pressure_angle_deg,
        profile_shift_x,
        backlash_mm,
        addendum_factor,
        dedendum_factor,
        helix_angle_deg,
    } = *input;
    if !module_mm.is_finite()
        || module_mm <= 0.0
        || teeth < 6
        || !(10.0..=35.0).contains(&pressure_angle_deg)
        || !(0.0..45.0).contains(&helix_angle_deg.abs())
    {
        return Err(invalid_gear(
            "expected a finite positive module, at least 6 teeth, pressure angle 10°–35° and |helix angle| < 45°",
        ));
    }
    if !profile_shift_x.is_finite()
        || !backlash_mm.is_finite()
        || backlash_mm < 0.0
        || !addendum_factor.is_finite()
        || addendum_factor <= 0.0
        || !dedendum_factor.is_finite()
        || dedendum_factor <= 0.0
    {
        return Err(invalid_gear(
            "expected finite profile shift, nonnegative backlash, and positive addendum and dedendum factors",
        ));
    }

    let beta = helix_angle_deg.to_radians();
    let cos_beta = beta.cos();
    let tan_alpha_n = pressure_angle_deg.to_radians().tan();
    let alpha_t = (tan_alpha_n / cos_beta).atan();
    let mt_mm = module_mm / cos_beta;
    let pitch_diameter_mm = mt_mm * f64::from(teeth);
    let base_diameter_mm = pitch_diameter_mm * alpha_t.cos();
    let tip_diameter_mm =
        pitch_diameter_mm + 2.0 * (module_mm * (addendum_factor + profile_shift_x));
    let root_diameter_mm =
        pitch_diameter_mm - 2.0 * (module_mm * (dedendum_factor - profile_shift_x));
    let tooth_thickness_pitch_mm =
        mt_mm * (PI / 2.0 + 2.0 * profile_shift_x * tan_alpha_n) - backlash_mm;
    let section = ToothSection::new(
        mt_mm,
        pitch_diameter_mm,
        base_diameter_mm,
        tip_diameter_mm,
        root_diameter_mm,
        tooth_thickness_pitch_mm,
    )?;

    let min_teeth_no_undercut =
        (addendum_factor - profile_shift_x).max(0.0) * (2.0 * cos_beta / alpha_t.sin().powi(2));
    let helix_lead_mm =
        (helix_angle_deg != 0.0).then(|| (pitch_diameter_mm / beta.tan().abs()) * PI);
    if !min_teeth_no_undercut.is_finite() || helix_lead_mm.is_some_and(|lead| !lead.is_finite()) {
        return Err(invalid_gear(
            "derived gear geometry is outside the representable range",
        ));
    }
    let undercut_warning = (f64::from(teeth) < min_teeth_no_undercut).then(|| {
        format!("{teeth} teeth may undercut; the theoretical minimum is {min_teeth_no_undercut:.3}")
    });

    Ok(SpurGearSpec {
        module_mm,
        teeth,
        pressure_angle_deg,
        helix_angle_deg,
        mt_mm,
        alpha_t_deg: alpha_t.to_degrees(),
        pitch_diameter_mm,
        base_diameter_mm,
        tip_diameter_mm,
        root_diameter_mm,
        tooth_thickness_pitch_mm,
        tooth_thickness_tip_mm: section.tip_thickness_mm,
        min_teeth_no_undercut,
        undercut_warning,
        helix_lead_mm,
    })
}

/// Sample the two involute flanks with `samples_per_flank` points each (at least
/// two). Below the base circle, radial lines connect the involutes to the root
/// circle. This is nominal geometry, not a trochoidal fillet or undercut model.
/// Neighbouring sectors have identical seam endpoints in exact arithmetic;
/// array consumers can share the rotated endpoints to avoid roundoff at seams.
pub fn sample_single_tooth_profile(
    spec: &SpurGearSpec,
    samples_per_flank: usize,
) -> Result<SingleToothProfile2D, StdLibError> {
    if samples_per_flank < 2 || spec.teeth < 6 {
        return Err(invalid_gear(
            "a tooth section needs at least two points per flank and six gear teeth",
        ));
    }
    let section = ToothSection::new(
        spec.mt_mm,
        spec.pitch_diameter_mm,
        spec.base_diameter_mm,
        spec.tip_diameter_mm,
        spec.root_diameter_mm,
        spec.tooth_thickness_pitch_mm,
    )?;
    let half_sector = PI / f64::from(spec.teeth);
    let flank_start_radius = section.root_radius.max(section.base_radius);
    let q_start = section.roll_squared_at_radius(flank_start_radius);
    let q_tip = section.roll_squared_at_radius(section.tip_radius);
    let angle_start = section.right_angle(q_start.sqrt());
    if angle_start <= -half_sector {
        return Err(invalid_gear(
            "the tooth flanks leave no space at the root circle",
        ));
    }

    let mut right_points = Vec::new();
    let mut left_points = Vec::new();
    for points in [&mut right_points, &mut left_points] {
        points
            .try_reserve_exact(samples_per_flank)
            .map_err(|_| invalid_gear("too many involute samples"))?;
    }
    let last = samples_per_flank - 1;
    let delta_q = q_tip - q_start;
    for i in 0..samples_per_flank {
        let (radius, q) = if i == 0 {
            (flank_start_radius, q_start)
        } else if i == last {
            (section.tip_radius, q_tip)
        } else {
            let q = delta_q.mul_add(i as f64 / last as f64, q_start);
            (section.base_radius * (1.0 + q).sqrt(), q)
        };
        right_points.push(polar(radius, section.right_angle(q.sqrt())));
    }
    left_points.extend(right_points.iter().rev().map(|&[x, y]| [x, -y]));

    // Arc length from the base is r_b*q/2, where q is the squared involute
    // roll parameter. dP/du for normalized arc length u is the flank length
    // times the exact unit tangent, including at q=0 by its one-sided limit.
    let flank_length = (section.base_radius / 2.0) * delta_q;
    let start_tangent = section.right_derivative(q_start.sqrt(), flank_length);
    let end_tangent = section.right_derivative(q_tip.sqrt(), flank_length);
    let line_start = (section.root_radius < section.base_radius)
        .then(|| polar(section.root_radius, angle_start));
    let root_arc_angle = (-half_sector + angle_start) / 2.0;

    Ok(SingleToothProfile2D {
        root_start: polar(section.root_radius, -half_sector),
        right_root_arc_mid: polar(section.root_radius, root_arc_angle),
        right_root_line_start: line_start,
        right_flank: InvoluteFlankSamples {
            points: right_points,
            start_tangent,
            end_tangent,
        },
        tip_arc_mid: [section.tip_radius, 0.0],
        left_flank: InvoluteFlankSamples {
            points: left_points,
            start_tangent: [-end_tangent[0], end_tangent[1]],
            end_tangent: [-start_tangent[0], start_tangent[1]],
        },
        left_root_line_end: line_start.map(|[x, y]| [x, -y]),
        root_arc_mid: polar(section.root_radius, -root_arc_angle),
        next_root_start: polar(section.root_radius, half_sector),
    })
}

struct ToothSection {
    base_radius: f64,
    root_radius: f64,
    tip_radius: f64,
    half_angle_at_base: f64,
    tip_thickness_mm: f64,
}

impl ToothSection {
    fn new(
        mt_mm: f64,
        pitch_diameter: f64,
        base_diameter: f64,
        tip_diameter: f64,
        root_diameter: f64,
        pitch_thickness: f64,
    ) -> Result<Self, StdLibError> {
        if !(tip_diameter.is_finite()
            && tip_diameter > pitch_diameter
            && pitch_diameter > root_diameter
            && root_diameter > 0.0
            && base_diameter > 0.0
            && base_diameter <= pitch_diameter)
        {
            return Err(invalid_gear(
                "gear diameters must be finite with 0 < root < pitch < tip and 0 < base <= pitch",
            ));
        }
        if !(mt_mm.is_finite()
            && mt_mm > 0.0
            && pitch_thickness > 0.0
            && pitch_thickness / mt_mm < PI)
        {
            return Err(invalid_gear(
                "pitch tooth thickness must be between zero and the circular pitch",
            ));
        }

        let mut section = Self {
            base_radius: base_diameter / 2.0,
            root_radius: root_diameter / 2.0,
            tip_radius: tip_diameter / 2.0,
            half_angle_at_base: pitch_thickness / pitch_diameter,
            tip_thickness_mm: 0.0,
        };
        let pitch_roll = section.roll_squared_at_radius(pitch_diameter / 2.0).sqrt();
        section.half_angle_at_base += involute_angle(pitch_roll);
        let tip_angle =
            section.right_angle(section.roll_squared_at_radius(section.tip_radius).sqrt());
        let tip_thickness_mm = -tip_diameter * tip_angle;
        if !tip_thickness_mm.is_finite() || tip_thickness_mm <= 0.05 * mt_mm {
            return Err(invalid_gear(
                "tip tooth thickness must exceed 0.05 times the transverse module",
            ));
        }
        section.tip_thickness_mm = tip_thickness_mm;
        Ok(section)
    }

    fn roll_squared_at_radius(&self, radius: f64) -> f64 {
        // (r/r_b)^2 - 1, with no cancellation near the base circle.
        let offset = (radius - self.base_radius) / self.base_radius;
        offset * (2.0 + offset)
    }

    fn right_angle(&self, roll: f64) -> f64 {
        involute_angle(roll) - self.half_angle_at_base
    }

    fn right_derivative(&self, roll: f64, flank_length: f64) -> [f64; 2] {
        // right_angle + atan(roll), simplified before evaluating.
        polar(flank_length, roll - self.half_angle_at_base)
    }
}

fn involute_angle(roll: f64) -> f64 {
    roll - roll.atan()
}

fn polar(radius: f64, angle: f64) -> [f64; 2] {
    let (sin, cos) = angle.sin_cos();
    [radius * cos, radius * sin]
}

/// Reference centre distance (half the sum of the pitch diameters), independent
/// of profile shift and backlash. Use [`audit_gear_pair_mesh`] for compatibility;
/// this does not solve for the working centre distance of a shifted pair.
pub fn gear_pair_center_distance_mm(
    a: &SpurGearSpec,
    b: &SpurGearSpec,
) -> Result<f64, StdLibError> {
    if ![a.pitch_diameter_mm, b.pitch_diameter_mm]
        .into_iter()
        .all(|d| d.is_finite() && d > 0.0)
    {
        return Err(invalid_gear(
            "both pitch diameters must be finite and positive",
        ));
    }
    Ok(a.pitch_diameter_mm / 2.0 + b.pitch_diameter_mm / 2.0)
}

/// Check an external parallel-axis pair. Helix angles must have opposite signs
/// and matching magnitudes (or both be zero for spur gears). Module comparisons
/// use a relative tolerance of 1e-9, angle comparisons an absolute 1e-9 degrees.
/// Compatibility failures are reported in the audit rather than as errors.
pub fn audit_gear_pair_mesh(
    a: &SpurGearSpec,
    b: &SpurGearSpec,
    actual_center_distance_mm: f64,
    tol_mm: f64,
) -> Result<GearMeshAudit, StdLibError> {
    if !actual_center_distance_mm.is_finite()
        || actual_center_distance_mm <= 0.0
        || !tol_mm.is_finite()
        || tol_mm < 0.0
    {
        return Err(invalid_gear(
            "mesh audit needs a finite positive centre distance and finite nonnegative tolerance",
        ));
    }
    let nominal_center_distance_mm = gear_pair_center_distance_mm(a, b)?;
    let center_distance_error_mm = actual_center_distance_mm - nominal_center_distance_mm;
    let opposite_helix = (a.helix_angle_deg == 0.0 && b.helix_angle_deg == 0.0)
        || (a.helix_angle_deg.signum() != b.helix_angle_deg.signum()
            && a.helix_angle_deg != 0.0
            && b.helix_angle_deg != 0.0);
    Ok(GearMeshAudit {
        normal_modules_match: (a.module_mm - b.module_mm).abs()
            <= 1e-9 * a.module_mm.max(b.module_mm),
        pressure_angles_match: (a.pressure_angle_deg - b.pressure_angle_deg).abs() <= 1e-9,
        helix_angles_match: opposite_helix && (a.helix_angle_deg + b.helix_angle_deg).abs() <= 1e-9,
        nominal_center_distance_mm,
        center_distance_error_mm,
        center_distance_within_tolerance: center_distance_error_mm.abs() <= tol_mm,
    })
}
