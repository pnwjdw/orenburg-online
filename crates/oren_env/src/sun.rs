//! Local solar direction using NOAA's declination and equation of time approximation.
//! Reference: https://gml.noaa.gov/grad/solcalc/solareqns.PDF

/// Gregorian date used for seasonal lighting, independent of real session time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    /// Initial game date for Orenburg.
    pub const ORENBURG_START: Self = Self {
        year: 2026,
        month: 6,
        day: 15,
    };

    /// Validate the date. Supported years belong to the modern Gregorian calendar.
    pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        if !(1583..=9999).contains(&year) || !(1..=12).contains(&month) {
            return None;
        }
        (1..=month_days(year, month))
            .contains(&day)
            .then_some(Self { year, month, day })
    }

    /// Current year, month and day.
    pub fn parts(self) -> (u16, u8, u8) {
        (self.year, self.month, self.day)
    }

    /// Day within the current year, starting at one on 1 January.
    pub fn ordinal(self) -> u16 {
        (1..self.month)
            .map(|month| u16::from(month_days(self.year, month)))
            .sum::<u16>()
            + u16::from(self.day)
    }

    /// Number of dates in the current Gregorian month.
    pub fn days_in_month(self) -> u8 {
        month_days(self.year, self.month)
    }

    /// Continue a saved date by a whole number of game days.
    pub fn after_days(self, days: u64) -> Option<Self> {
        let mut rest = days.checked_add(u64::from(self.ordinal() - 1))?;
        let mut year = self.year;
        let cycles = rest / 146_097;
        if cycles != 0 {
            let increase = u16::try_from(cycles.checked_mul(400)?).ok()?;
            year = year.checked_add(increase)?;
            rest %= 146_097;
        }
        while rest >= u64::from(year_days(year)) {
            rest -= u64::from(year_days(year));
            year = year.checked_add(1)?;
        }
        if year > 9999 {
            return None;
        }
        for month in 1..=12 {
            let days = u64::from(month_days(year, month));
            if rest < days {
                return Self::new(year, month, u8::try_from(rest + 1).ok()?);
            }
            rest -= days;
        }
        None
    }
}

fn year_days(year: u16) -> u16 {
    365 + u16::from(leap(year))
}

fn leap(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn month_days(year: u16, month: u8) -> u8 {
    match month {
        2 => 28 + u8::from(leap(year)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Geographic site and fixed UTC offset of the game's clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolarSite {
    latitude_degrees: f64,
    longitude_degrees: f64,
    utc_offset_hours: f64,
}

impl SolarSite {
    /// Local origin and UTC+5 game civil time for Orenburg.
    pub const ORENBURG: Self = Self {
        latitude_degrees: 51.77,
        longitude_degrees: 55.10,
        utc_offset_hours: 5.0,
    };

    /// Compute a unit direction in the game's axes, without atmospheric refraction.
    pub fn sun(self, date: Date, hour: f64) -> Option<Sun> {
        if !hour.is_finite() || !(0.0..24.0).contains(&hour) {
            return None;
        }
        let gamma = std::f64::consts::TAU / f64::from(year_days(date.year))
            * (f64::from(date.ordinal() - 1) + (hour - 12.0) / 24.0);
        let (s1, c1) = gamma.sin_cos();
        let (s2, c2) = (2.0 * gamma).sin_cos();
        let (s3, c3) = (3.0 * gamma).sin_cos();
        let equation = 229.18
            * (0.000_075 + 0.001_868 * c1 - 0.032_077 * s1 - 0.014_615 * c2 - 0.040_849 * s2);
        let declination = 0.006_918 - 0.399_912 * c1 + 0.070_257 * s1 - 0.006_758 * c2
            + 0.000_907 * s2
            - 0.002_697 * c3
            + 0.001_480 * s3;
        let delta_minutes = equation + 4.0 * self.longitude_degrees - 60.0 * self.utc_offset_hours;
        let angle = ((hour * 60.0 + delta_minutes) / 4.0 - 180.0).to_radians();
        let (lat_sin, lat_cos) = self.latitude_degrees.to_radians().sin_cos();
        let (decl_sin, decl_cos) = declination.sin_cos();
        let (angle_sin, angle_cos) = angle.sin_cos();
        let east = -decl_cos * angle_sin;
        let up = lat_sin * decl_sin + lat_cos * decl_cos * angle_cos;
        let south = lat_sin * decl_cos * angle_cos - lat_cos * decl_sin;
        Some(Sun {
            direction: [east, up, south],
            elevation_degrees: up.clamp(-1.0, 1.0).asin().to_degrees(),
            azimuth_degrees: east.atan2(-south).to_degrees().rem_euclid(360.0),
        })
    }
}

/// Geometric solar observation at one local time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sun {
    /// Vector towards the sun. X east, Y up, Z south.
    pub direction: [f64; 3],
    /// Degrees above the geometric horizon.
    pub elevation_degrees: f64,
    /// Degrees clockwise from north.
    pub azimuth_degrees: f64,
}
