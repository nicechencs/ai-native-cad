//! Foundational sheet-metal types, relief/hole specifications, and 2D flat-pattern data models.

use serde::{Deserialize, Serialize};

use crate::{IrError, NodeId, wire};

/// Bend direction relative to the reference sheet normal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetMetalBendSide {
    #[default]
    Up,
    Down,
}

/// Bend edge datum placement relative to the parent sheet boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetMetalBendPosition {
    /// Flange bend arc begins tangent at the specified bend edge (`OML` expands outward).
    #[default]
    BendOutside,
    /// Flange outer mold face aligns directly with the specified bend edge (`parent` is trimmed back).
    MaterialInside,
    /// Flange inner face aligns with the specified bend edge (`parent` trims by inner radius).
    MaterialOutside,
}

/// Bend relief cutout shape at flange or curl ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetMetalReliefKind {
    None,
    #[default]
    Rectangular,
    Obround,
}

/// Bend relief geometry parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetMetalReliefSpec {
    #[serde(default)]
    pub kind: SheetMetalReliefKind,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_number"
    )]
    pub width_mm: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_number"
    )]
    pub depth_mm: Option<f64>,
}

impl Default for SheetMetalReliefSpec {
    fn default() -> Self {
        Self {
            kind: SheetMetalReliefKind::Rectangular,
            width_mm: None,
            depth_mm: None,
        }
    }
}

impl SheetMetalReliefSpec {
    pub(crate) fn validate(&self, node_id: &NodeId) -> Result<(), IrError> {
        check_opt_positive(node_id, self.width_mm, "relief.width_mm")?;
        check_opt_positive(node_id, self.depth_mm, "relief.depth_mm")?;
        Ok(())
    }
}

/// Hole or slot placed on a sheet-metal flange in local `(u, v)` coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlangeHoleSpec {
    #[serde(serialize_with = "wire::number")]
    pub u_along_edge_mm: f64,
    #[serde(serialize_with = "wire::number")]
    pub v_from_bend_mm: f64,
    #[serde(serialize_with = "wire::number")]
    pub diameter_mm: f64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_number"
    )]
    pub slot_length_mm: Option<f64>,
    #[serde(default)]
    pub slot_axis_along_edge: bool,
}

impl FlangeHoleSpec {
    pub(crate) fn validate(&self, node_id: &NodeId, index: usize) -> Result<(), IrError> {
        if !self.u_along_edge_mm.is_finite() || !self.v_from_bend_mm.is_finite() {
            return Err(IrError::NonFiniteNumber);
        }
        check_positive(
            node_id,
            self.diameter_mm,
            &format!("holes[{index}].diameter_mm"),
        )?;
        check_opt_positive(
            node_id,
            self.slot_length_mm,
            &format!("holes[{index}].slot_length_mm"),
        )?;
        Ok(())
    }
}

/// Pure-data bend or curl line in an unfolded 2D flat pattern.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlatPatternBendLine {
    pub feature_id: String,
    pub start_mm: [f64; 2],
    pub end_mm: [f64; 2],
    pub bend_side: SheetMetalBendSide,
    pub angle_deg: f64,
    pub inner_radius_mm: f64,
    pub k_factor: f64,
    pub bend_allowance_mm: f64,
    pub bend_deduction_mm: f64,
    pub is_curl: bool,
}

/// Pure-data circular cutout in an unfolded 2D flat pattern.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlatPatternCircle {
    pub center_mm: [f64; 2],
    pub radius_mm: f64,
    pub feature_id: String,
}

/// Pure-data 2D polyline contour in an unfolded flat pattern.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlatPatternPolyline {
    pub points_mm: Vec<[f64; 2]>,
    pub closed: bool,
    pub is_hole: bool,
}

/// Complete pure-data 2D flat-pattern representation for a sheet-metal body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlatPattern2D {
    pub thickness_mm: f64,
    pub default_bend_radius_mm: f64,
    pub k_factor: f64,
    pub bbox_min_mm: [f64; 2],
    pub bbox_max_mm: [f64; 2],
    pub flat_width_mm: f64,
    pub flat_height_mm: f64,
    pub flat_area_mm2: f64,
    pub outer_contours: Vec<FlatPatternPolyline>,
    pub hole_contours: Vec<FlatPatternPolyline>,
    pub hole_circles: Vec<FlatPatternCircle>,
    pub bend_lines: Vec<FlatPatternBendLine>,
}

fn serialize_opt_number<S: serde::Serializer>(
    v: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match v {
        Some(n) => wire::number(n, serializer),
        None => serializer.serialize_none(),
    }
}

fn check_positive(node_id: &NodeId, value: f64, field: &str) -> Result<(), IrError> {
    if !value.is_finite() {
        return Err(IrError::NonFiniteNumber);
    }
    if value <= 0.0 {
        return Err(IrError::InvalidFeatureSpec {
            node_id: node_id.clone(),
            message: format!("field `{field}` must be greater than zero"),
        });
    }
    Ok(())
}

fn check_opt_positive(node_id: &NodeId, value: Option<f64>, field: &str) -> Result<(), IrError> {
    if let Some(v) = value {
        check_positive(node_id, v, field)?;
    }
    Ok(())
}
