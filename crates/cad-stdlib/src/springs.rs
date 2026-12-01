//! Nominal geometry of cylindrical helical compression springs (DIN 2095).

use serde::{Deserialize, Serialize};

use crate::StdLibError;

/// Treatment of both spring ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpringEndStyle {
    /// Plain, unground ends.
    Open,
    /// Closed (squared), unground ends.
    Closed,
    /// Closed (squared) and ground ends.
    ClosedGround,
}

/// Nominal compression spring dimensions and active coil count.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HelicalSpringInput {
    pub wire_diameter_mm: f64,
    /// Diameter measured between wire centrelines.
    pub mean_diameter_mm: f64,
    /// Number of working turns; fractional turns are allowed.
    pub active_coils: f64,
    pub free_length_mm: f64,
    pub end_style: SpringEndStyle,
}

/// Nominal dimensions; these do not include manufacturing tolerances.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelicalSpringSpec {
    pub spring_index: f64,
    pub wahl_factor: f64,
    pub total_coils: f64,
    pub solid_height_mm: f64,
    /// Axial centre-to-centre pitch over the active turns in the free state.
    pub pitch_mm: f64,
    pub outer_diameter_mm: f64,
    pub inner_diameter_mm: f64,
    pub spring_index_warning: Option<String>,
}

/// Calculate nominal compression spring geometry, not a load or fatigue rating.
/// Closed ends add two inactive turns; unground ends add one wire diameter to
/// the nominal solid height beyond the stack of total turns.
pub fn compute_helical_spring(
    input: &HelicalSpringInput,
) -> Result<HelicalSpringSpec, StdLibError> {
    let HelicalSpringInput {
        wire_diameter_mm: d,
        mean_diameter_mm: mean,
        active_coils,
        free_length_mm,
        end_style,
    } = *input;
    if ![d, mean, active_coils, free_length_mm]
        .into_iter()
        .all(f64::is_finite)
        || d <= 0.0
        || mean <= d
        || active_coils <= 0.0
    {
        return Err(StdLibError::InvalidSpring(
            "dimensions and coil count must be finite, with mean diameter > wire diameter > 0 and active coils > 0".into(),
        ));
    }

    // Nominal end geometry per Shigley's Mechanical Engineering Design, Table 10–1.
    let (inactive_coils, unground_allowance) = match end_style {
        SpringEndStyle::Open => (0.0, 1.0),
        SpringEndStyle::Closed => (2.0, 1.0),
        SpringEndStyle::ClosedGround => (2.0, 0.0),
    };
    let total_coils = active_coils + inactive_coils;
    let end_allowance = inactive_coils + unground_allowance;
    let solid_height_mm = d * (active_coils + end_allowance);
    if free_length_mm <= solid_height_mm {
        return Err(StdLibError::InvalidSpring(format!(
            "free length {free_length_mm} mm must exceed solid height {solid_height_mm} mm"
        )));
    }

    let spring_index = mean / d;
    // Algebraically (4C - 1)/(4C - 4) + 0.615/C, without multiplying a large C by 4.
    let wahl_factor = 1.0 + 0.75 * (d / (mean - d)) + 0.615 / spring_index;
    let pitch_mm = d + (free_length_mm - solid_height_mm) / active_coils;
    let outer_diameter_mm = mean + d;
    if ![spring_index, wahl_factor, pitch_mm, outer_diameter_mm]
        .into_iter()
        .all(f64::is_finite)
    {
        return Err(StdLibError::InvalidSpring(
            "derived spring geometry is outside the representable range".into(),
        ));
    }

    Ok(HelicalSpringSpec {
        spring_index,
        wahl_factor,
        total_coils,
        solid_height_mm,
        pitch_mm,
        outer_diameter_mm,
        inner_diameter_mm: mean - d,
        spring_index_warning: (!(4.0..=16.0).contains(&spring_index)).then(|| {
            format!("spring index {spring_index:.3} is outside the recommended range 4–16")
        }),
    })
}
