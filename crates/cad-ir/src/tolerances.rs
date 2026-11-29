//! Canonical geometric and numerical tolerances shared across the CAD IR and
//! downstream geometry, topology, and verification layers.
//!
//! All linear tolerances are expressed in millimetres (`mm`), areas in `mm²`,
//! volumes in `mm³`, and angles in degrees (`deg`) or radians (`rad`) as noted
//! by each constant's suffix.

pub use cad_math::tolerance::*;
