//! Nominal DIN 6885-1 form A / GB/T 1095 parallel keyway dimensions.

use serde::{Deserialize, Serialize};

use crate::StdLibError;

/// Nominal dimensions of the parallel key and its radial seats, in millimetres.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct KeywaySpec {
    /// Key and keyway width, `b`.
    pub key_width_mm: f64,
    /// Key height, `h`.
    pub key_height_mm: f64,
    /// Shaft keyway depth, `t1`, measured inward from the shaft surface.
    pub shaft_depth_mm: f64,
    /// Hub keyway depth, `t2`, measured outward from the bore surface.
    pub hub_depth_mm: f64,
}

// DIN 6885-1, as reproduced in SKF Couplings, table 1 (p. 83).
// Columns: inclusive upper shaft diameter, b, h, t1, t2. Catalog capped at Ø500.
const DIN_6885: &[(f64, f64, f64, f64, f64)] = &[
    (8.0, 2.0, 2.0, 1.2, 1.0),
    (10.0, 3.0, 3.0, 1.8, 1.4),
    (12.0, 4.0, 4.0, 2.5, 1.8),
    (17.0, 5.0, 5.0, 3.0, 2.3),
    (22.0, 6.0, 6.0, 3.5, 2.8),
    (30.0, 8.0, 7.0, 4.0, 3.3),
    (38.0, 10.0, 8.0, 5.0, 3.3),
    (44.0, 12.0, 8.0, 5.0, 3.3),
    (50.0, 14.0, 9.0, 5.5, 3.8),
    (58.0, 16.0, 10.0, 6.0, 4.3),
    (65.0, 18.0, 11.0, 7.0, 4.4),
    (75.0, 20.0, 12.0, 7.5, 4.9),
    (85.0, 22.0, 14.0, 9.0, 5.4),
    (95.0, 25.0, 14.0, 9.0, 5.4),
    (110.0, 28.0, 16.0, 10.0, 6.4),
    (130.0, 32.0, 18.0, 11.0, 7.4),
    (150.0, 36.0, 20.0, 12.0, 8.4),
    (170.0, 40.0, 22.0, 13.0, 9.4),
    (200.0, 45.0, 25.0, 15.0, 10.4),
    (230.0, 50.0, 28.0, 17.0, 11.4),
    (260.0, 56.0, 32.0, 20.0, 12.4),
    (290.0, 63.0, 32.0, 20.0, 12.4),
    (330.0, 70.0, 36.0, 22.0, 14.4),
    (380.0, 80.0, 40.0, 25.0, 15.4),
    (440.0, 90.0, 45.0, 28.0, 17.4),
    (500.0, 100.0, 50.0, 31.0, 19.5),
];

/// Look up a shaft diameter in `6..=500` mm. A shared boundary belongs to the
/// smaller key (e.g. Ø10 uses 3 × 3); Ø6 uses the first row.
pub fn lookup_din6885_keyway(shaft_diameter_mm: f64) -> Result<KeywaySpec, StdLibError> {
    if shaft_diameter_mm >= 6.0
        && let Some(&(_, b, h, t1, t2)) = DIN_6885.iter().find(|row| shaft_diameter_mm <= row.0)
    {
        return Ok(KeywaySpec {
            key_width_mm: b,
            key_height_mm: h,
            shaft_depth_mm: t1,
            hub_depth_mm: t2,
        });
    }
    Err(StdLibError::InvalidKeyway(format!(
        "shaft diameter {shaft_diameter_mm} mm is outside the DIN 6885-1 catalog (6–500 mm)"
    )))
}
