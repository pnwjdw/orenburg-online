//! Local WGS84 transverse Mercator with the central meridian through Orenburg.

const SEMI_MAJOR_M: f64 = 6_378_137.0;
const FLATTENING: f64 = 1.0 / 298.257_223_563;
const ECCENTRICITY_SQUARED: f64 = FLATTENING * (2.0 - FLATTENING);
const THIRD_FLATTENING: f64 = FLATTENING / (2.0 - FLATTENING);
const CENTER_LATITUDE: f64 = 51.77;
const CENTER_LONGITUDE: f64 = 55.10;

/// Local horizontal position in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HorizontalPoint {
    /// Distance to the east of the central meridian.
    pub x_m: f64,
    /// Distance to the south of the local origin.
    pub z_m: f64,
}

/// Precomputed parameters for WGS84 transverse Mercator at Orenburg.
pub struct OrenburgProjection {
    origin_northing: f64,
    scale_m: f64,
    alpha: [f64; 6],
}

impl Default for OrenburgProjection {
    fn default() -> Self {
        let n = THIRD_FLATTENING;
        let coefficients: [&[f64]; 6] = [
            &[
                0.5,
                -2.0 / 3.0,
                5.0 / 16.0,
                41.0 / 180.0,
                -127.0 / 288.0,
                7891.0 / 37800.0,
            ],
            &[
                13.0 / 48.0,
                -3.0 / 5.0,
                557.0 / 1440.0,
                281.0 / 630.0,
                -1983433.0 / 1935360.0,
            ],
            &[
                61.0 / 240.0,
                -103.0 / 140.0,
                15061.0 / 26880.0,
                167603.0 / 181440.0,
            ],
            &[49561.0 / 161280.0, -179.0 / 168.0, 6601661.0 / 7257600.0],
            &[34729.0 / 80640.0, -3418889.0 / 1995840.0],
            &[212378941.0 / 319334400.0],
        ];
        let scale_m = SEMI_MAJOR_M / (1.0 + n)
            * (1.0 + n.powi(2) / 4.0 + n.powi(4) / 64.0 + n.powi(6) / 256.0);
        let mut next_power = n;
        let alpha = coefficients.map(|row| {
            let polynomial = row.iter().rev().fold(0.0, |sum, value| sum * n + value);
            let value = next_power * polynomial;
            next_power *= n;
            value
        });
        let mut projection = Self {
            origin_northing: 0.0,
            scale_m,
            alpha,
        };
        projection.origin_northing = projection.rectify(CENTER_LATITUDE.to_radians(), 0.0).1;
        projection
    }
}

impl OrenburgProjection {
    /// Latitude and longitude in degrees. X increases east, Z increases south.
    pub fn project(&self, latitude: f64, longitude: f64) -> Option<HorizontalPoint> {
        if !(-90.0 < latitude && latitude < 90.0) || !(-180.0..=180.0).contains(&longitude) {
            return None;
        }
        let longitude = longitude - CENTER_LONGITUDE;
        if longitude.abs() >= 90.0 {
            return None;
        }
        let (east, north) = self.rectify(latitude.to_radians(), longitude.to_radians());
        (east.is_finite() && north.is_finite()).then_some(HorizontalPoint {
            x_m: east,
            z_m: self.origin_northing - north,
        })
    }

    /// Invert the local city projection to [latitude, longitude] in degrees.
    /// The bounded domain includes the whole 25 km extract and its surroundings.
    pub fn unproject_local(&self, point: HorizontalPoint) -> Option<[f64; 2]> {
        const LOCAL_LIMIT_M: f64 = 100_000.0;
        if ![point.x_m, point.z_m]
            .into_iter()
            .all(|value| (-LOCAL_LIMIT_M..=LOCAL_LIMIT_M).contains(&value))
        {
            return None;
        }

        let north = (self.origin_northing - point.z_m) / self.scale_m;
        let east = point.x_m / self.scale_m;
        let (mut spherical_north, mut spherical_east) = (north, east);
        // On the local domain the derivative of the correction has norm < 0.002.
        for _ in 0..4 {
            let (mut next_north, mut next_east) = (north, east);
            for (index, weight) in self.alpha.iter().enumerate() {
                let frequency = 2.0 * (index + 1) as f64;
                let (sin, cos) = (frequency * spherical_north).sin_cos();
                let hyperbolic = frequency * spherical_east;
                next_north -= weight * sin * hyperbolic.cosh();
                next_east -= weight * cos * hyperbolic.sinh();
            }
            (spherical_north, spherical_east) = (next_north, next_east);
        }
        let (sin_north, cos_north) = spherical_north.sin_cos();
        let sinh_east = spherical_east.sinh();
        let longitude = CENTER_LONGITUDE + sinh_east.atan2(cos_north).to_degrees();
        let conformal_tangent = sin_north / cos_north.hypot(sinh_east);
        let psi = conformal_tangent.asinh();
        let eccentricity = ECCENTRICITY_SQUARED.sqrt();
        let mut latitude = conformal_tangent.atan();
        for _ in 0..6 {
            latitude = (psi + eccentricity * (eccentricity * latitude.sin()).atanh())
                .sinh()
                .atan();
        }
        Some([latitude.to_degrees(), longitude])
    }

    fn rectify(&self, latitude: f64, longitude: f64) -> (f64, f64) {
        let eccentricity = ECCENTRICITY_SQUARED.sqrt();
        let conformal_tangent = (latitude.tan().asinh()
            - eccentricity * (eccentricity * latitude.sin()).atanh())
        .sinh();
        let (sin_longitude, cos_longitude) = longitude.sin_cos();
        let spherical_north = conformal_tangent.atan2(cos_longitude);
        let spherical_east = (sin_longitude / conformal_tangent.hypot(cos_longitude)).asinh();
        let mut north = spherical_north;
        let mut east = spherical_east;
        for (index, weight) in self.alpha.iter().enumerate() {
            let frequency = 2.0 * (index + 1) as f64;
            let (sin, cos) = (frequency * spherical_north).sin_cos();
            let hyperbolic = frequency * spherical_east;
            north += weight * sin * hyperbolic.cosh();
            east += weight * cos * hyperbolic.sinh();
        }
        (self.scale_m * east, self.scale_m * north)
    }
}
