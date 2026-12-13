//! Soft continuous terrain for use when no approved elevation model is available.

use crate::projection::HorizontalPoint;

/// Sample fallback height in metres, with all rivers and open water sharing Y=0.
/// Signed shore distance is positive on land and negative below water.
pub fn fallback_height(point: HorizontalPoint, signed_shore_m: f64) -> Option<f64> {
    if !point.x_m.is_finite() || !point.z_m.is_finite() || !signed_shore_m.is_finite() {
        return None;
    }
    let phases = [
        (point.x_m / 1_960.0 + point.z_m / 2_300.0).sin(),
        (point.z_m / 1_380.0 - point.x_m / 2_500.0).cos(),
        (point.x_m / 6_150.0).cos() * (point.z_m / 5_600.0).sin(),
    ];
    if signed_shore_m >= 0.0 {
        let hills_m = 12.0 + 2.6 * phases[0] + 1.9 * phases[1] + 2.3 * phases[2];
        Some(hills_m * smooth(signed_shore_m / 260.0))
    } else {
        let depth_m = 4.0 + phases[0] + phases[1];
        Some(-depth_m * smooth(-signed_shore_m / 45.0))
    }
}

fn smooth(fraction: f64) -> f64 {
    let t = fraction.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
