use super::ChassisError;
use bevy_math::Vec3;
use oren_vehicles::{Handling, physics::SpringParameters};

/// Explicit SI-unit phase-A inputs. These defaults are a suspension fixture for
/// the generated S-1 geometry, not measured handling/performance calibration.
#[derive(Clone, Debug)]
pub struct ChassisConfig {
    /// Whole sprung mass; collider density never silently adds a second mass.
    pub mass_kg: f32,
    /// Root-local mass centre, relative to the generated ground-centred origin.
    pub center_of_mass_m: [f32; 3],
    /// Principal inertia about that mass centre, in chassis XYZ axes.
    pub inertia_kg_m2: [f32; 3],
    /// Simple body collision surrogate's full dimensions.
    pub collider_size_m: [f32; 3],
    /// Root-local centre of that surrogate; separate from the mass centre.
    pub collider_center_m: [f32; 3],
    /// Actual generated suspension hardpoints, ordered FL/FR/RL/RR.
    pub mounts_m: [[f32; 3]; 4],
    pub(super) middle_axle: Option<MiddleAxle>,
    pub(super) front_middle_axle: Option<MiddleAxle>,
    /// Front ray-wheel radius, also used at the rear when no rear radius is set.
    pub wheel_radius_m: f32,
    /// Rear radius for vehicles with different front and rear tyres.
    pub rear_wheel_radius_m: Option<f32>,
    /// Common authored spring data; each wheel evaluates its own actual contact.
    pub spring: SpringParameters,
    /// Minimum world-up dot for a supporting face; closest steep blockers remain rejected.
    pub minimum_normal_y: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MiddleAxle {
    pub(super) mounts_m: [[f32; 3]; 2],
    pub(super) radii_m: [f32; 2],
    /// Reference for wheel articulation before the loaded suspension extends.
    stock_length_m: f64,
}

impl ChassisConfig {
    pub(crate) fn wheel_geometry(&self) -> impl Iterator<Item = ([f32; 3], f32)> {
        self.mounts_m
            .into_iter()
            .enumerate()
            .map(|(index, mount)| (mount, self.wheel_radius(index)))
            .chain(
                [self.middle_axle, self.front_middle_axle]
                    .into_iter()
                    .flatten()
                    .flat_map(|axle| axle.mounts_m.into_iter().zip(axle.radii_m)),
            )
    }

    pub(super) fn wheel_count(&self) -> usize {
        4 + 2
            * (usize::from(self.middle_axle.is_some())
                + usize::from(self.front_middle_axle.is_some()))
    }

    pub(super) fn stock_spring_length(&self) -> f64 {
        if let Some(axle) = self.middle_axle {
            return axle.stock_length_m;
        }
        self.spring.rest_length_m
            - f64::from(self.mass_kg) * 9.81
                / (self.wheel_count() as f64 * self.spring.stiffness_n_per_m)
    }

    pub(super) fn with_middle_axles(
        mut self,
        [middle, front_middle]: [Option<oren_vehicles::AuxiliaryGeometry>; 2],
    ) -> Result<Self, ChassisError> {
        if self.middle_axle.is_some() || self.front_middle_axle.is_some() {
            return Err(ChassisError::Invalid("middle axle already assigned"));
        }
        let stock_length_m = self.stock_spring_length();
        let stroke = stock_length_m as f32;
        let mount = |geometry: oren_vehicles::AuxiliaryGeometry| MiddleAxle {
            mounts_m: geometry.wheel_centres.map(|mut centre| {
                centre[1] += stroke;
                centre
            }),
            radii_m: geometry.wheel_radii_m,
            stock_length_m,
        };
        self.middle_axle = middle.map(mount);
        self.front_middle_axle = front_middle.map(mount);
        let per_wheel = 4.0 / self.wheel_count() as f64;
        self.spring.stiffness_n_per_m *= per_wheel;
        self.spring.compression_damping_ns_per_m *= per_wheel;
        self.spring.rebound_damping_ns_per_m *= per_wheel;
        self.set_tandem_preload();
        self.validate()?;
        Ok(self)
    }

    fn set_tandem_preload(&mut self) {
        let Some(axle) = self.middle_axle else { return };
        // Splitting the original rear support across two longitudinal stations
        // can leave a low overhang resting on the road even at zero speed.
        // Reserve one static sag of clearance and stiffen the helper springs
        // when there is less room. Keep their damping ratio and measured pivots.
        let clearance = f64::from(self.collider_center_m[1] - self.collider_size_m[1] * 0.5);
        let static_load = f64::from(self.mass_kg) * 9.81 / self.wheel_count() as f64;
        let spring = &mut self.spring;
        let sag = static_load / spring.stiffness_n_per_m;
        if clearance >= sag {
            return;
        }
        let stiffness_scale =
            (sag / clearance.max(sag * 0.25)).min(1.0e6 / spring.stiffness_n_per_m);
        spring.stiffness_n_per_m *= stiffness_scale;
        spring.compression_damping_ns_per_m *= stiffness_scale.sqrt();
        spring.rebound_damping_ns_per_m *= stiffness_scale.sqrt();
        let loaded_length = axle.stock_length_m + (sag - clearance.max(0.0));
        spring.rest_length_m =
            (loaded_length + static_load / spring.stiffness_n_per_m).min(spring.maximum_length_m);
    }

    pub(super) fn wheel_radius(&self, index: usize) -> f32 {
        if index < 2 {
            self.wheel_radius_m
        } else {
            self.rear_wheel_radius_m.unwrap_or(self.wheel_radius_m)
        }
    }

    /// Build a rigid-body surrogate around the measured stock model. The body
    /// bounds exclude tires, and the four pivots are in ground-centred GLB space.
    pub fn from_stock_geometry(
        handling: &Handling,
        wheel_centres: [Vec3; 4],
        body_bounds: [Vec3; 2],
    ) -> Result<Self, ChassisError> {
        handling
            .validate()
            .map_err(|_| ChassisError::Invalid("handling data"))?;
        let [fl, fr, rl, rr] = wheel_centres;
        let front = (fl + fr) * 0.5;
        let rear = (rl + rr) * 0.5;
        let [low, high] = body_bounds;
        let size = high - low;
        if !wheel_centres
            .iter()
            .chain(&body_bounds)
            .all(|point| point.is_finite())
            || fl.x >= fr.x
            || rl.x >= rr.x
            || front.z >= rear.z
            || size.cmple(Vec3::ZERO).any()
        {
            return Err(ChassisError::Invalid("stock body/wheel geometry"));
        }
        let dimensions = [
            (front - rear).with_y(0.0).length(),
            (fl - fr).with_y(0.0).length(),
            (rl - rr).with_y(0.0).length(),
        ];
        let [front_track, rear_track] = handling.track_m;
        let expected = [handling.wheelbase_m, front_track, rear_track];
        if dimensions
            .into_iter()
            .zip(expected)
            .any(|(actual, source)| (actual - source).abs() > f32::max(0.025, source * 0.02))
        {
            return Err(ChassisError::Invalid("stock wheelbase/track"));
        }

        let mass = handling.mass_kg;
        let body_centre = (high + low) * 0.5;
        let mass_centre = Vec3::from_array(handling.center_of_mass_m);
        let offset = body_centre - mass_centre;
        let squared = size * size;
        let offset_squared = offset * offset;
        let inertia = mass / 12.0
            * Vec3::new(
                squared.y + squared.z,
                squared.x + squared.z,
                squared.x + squared.y,
            )
            + mass
                * Vec3::new(
                    offset_squared.y + offset_squared.z,
                    offset_squared.x + offset_squared.z,
                    offset_squared.x + offset_squared.y,
                );
        let axle_stroke = (0.21 * handling.wheel_radius_m / 0.31).clamp(0.08, 0.40);
        let mass_scale = f64::from(mass) / 1250.0;
        let stroke = f64::from(axle_stroke);
        let stiffness = 30_000.0 * mass_scale;
        let config = Self {
            mass_kg: mass,
            center_of_mass_m: mass_centre.to_array(),
            inertia_kg_m2: inertia.to_array(),
            collider_size_m: size.to_array(),
            collider_center_m: body_centre.to_array(),
            mounts_m: wheel_centres.map(|centre| (centre + Vec3::Y * axle_stroke).to_array()),
            middle_axle: None,
            front_middle_axle: None,
            wheel_radius_m: handling.wheel_radius_m,
            rear_wheel_radius_m: handling.rear_wheel_radius_m,
            spring: SpringParameters {
                minimum_length_m: stroke * 0.38,
                rest_length_m: stroke + f64::from(mass) * 9.81 / (4.0 * stiffness),
                maximum_length_m: stroke * 2.05,
                stiffness_n_per_m: stiffness,
                compression_damping_ns_per_m: 3200.0 * mass_scale,
                rebound_damping_ns_per_m: 4200.0 * mass_scale,
            },
            minimum_normal_y: std::f32::consts::FRAC_1_SQRT_2,
        };
        config.validate()?;
        Ok(config)
    }

    /// 1250 kg S-1: track 1.50 m, wheelbase 2.65 m, R=.31 m,
    /// suspension mounts at wheel centres +.21 m. Rest length includes mg/(4k)
    /// sag at reference 9.81 m/s², so equilibrium preserves the original origin.
    pub fn sedan_phase_a() -> Self {
        let mass = 1250.0;
        let size = Vec3::new(1.60, 0.50, 4.10);
        let offset = 0.67_f32 - 0.55;
        let parallel = mass * offset * offset;
        Self {
            mass_kg: mass,
            center_of_mass_m: [0.0, 0.55, 0.0],
            inertia_kg_m2: [
                mass * (size.y * size.y + size.z * size.z) / 12.0 + parallel,
                mass * (size.x * size.x + size.z * size.z) / 12.0,
                mass * (size.x * size.x + size.y * size.y) / 12.0 + parallel,
            ],
            collider_size_m: size.to_array(),
            collider_center_m: [0.0, 0.67, 0.0],
            mounts_m: [
                [-0.75, 0.52, -1.325],
                [0.75, 0.52, -1.325],
                [-0.75, 0.52, 1.325],
                [0.75, 0.52, 1.325],
            ],
            middle_axle: None,
            front_middle_axle: None,
            wheel_radius_m: 0.31,
            rear_wheel_radius_m: None,
            spring: SpringParameters {
                minimum_length_m: 0.08,
                rest_length_m: 0.21 + 1250.0 * 9.81 / (4.0 * 30_000.0),
                maximum_length_m: 0.43,
                stiffness_n_per_m: 30_000.0,
                compression_damping_ns_per_m: 3_200.0,
                rebound_damping_ns_per_m: 4_200.0,
            },
            minimum_normal_y: std::f32::consts::FRAC_1_SQRT_2,
        }
    }

    /// Validate every parameter before any physics entity is created.
    pub fn validate(&self) -> Result<(), ChassisError> {
        let range = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
        if !range(self.mass_kg, 100.0, 20_000.0) {
            return Err(ChassisError::Invalid("mass"));
        }
        if !self.center_of_mass_m.iter().all(|&v| range(v, -10.0, 10.0))
            || !self
                .collider_center_m
                .iter()
                .all(|&v| range(v, -10.0, 10.0))
            || !range(self.collider_size_m[0], 0.1, 12.0)
            || !range(self.collider_size_m[1], 0.1, 12.0)
            || !range(self.collider_size_m[2], 0.1, 16.0)
            || !self.inertia_kg_m2.iter().all(|&v| range(v, 1.0, 1.0e7))
            || !self
                .mounts_m
                .iter()
                .flatten()
                .all(|&v| range(v, -10.0, 10.0))
            || !range(self.wheel_radius_m, 0.1, 1.0)
            || self
                .rear_wheel_radius_m
                .is_some_and(|radius| !range(radius, 0.1, 1.0))
            || !range(self.minimum_normal_y, 0.1, 1.0)
        {
            return Err(ChassisError::Invalid("geometry/inertia"));
        }
        for (index, (mount, radius)) in self.wheel_geometry().enumerate() {
            if !mount.into_iter().all(|v| range(v, -10.0, 10.0)) || !range(radius, 0.1, 1.0) {
                return Err(ChassisError::Invalid("measured wheel mount or radius"));
            }
            if self
                .wheel_geometry()
                .take(index)
                .any(|(other, _)| Vec3::from_array(mount).distance(Vec3::from_array(other)) < 0.05)
            {
                return Err(ChassisError::Invalid("duplicate suspension mounts"));
            }
        }
        if self.front_middle_axle.is_some() && self.middle_axle.is_none() {
            return Err(ChassisError::Invalid("four axle layout"));
        }
        self.spring
            .validate()
            .map_err(|e| ChassisError::Runtime(e.to_string()))?;
        if self.spring.maximum_length_m > 2.0
            || self.spring.stiffness_n_per_m > 1e6
            || self.spring.compression_damping_ns_per_m > 1e6
            || self.spring.rebound_damping_ns_per_m > 1e6
        {
            return Err(ChassisError::Invalid("spring range"));
        }
        Ok(())
    }
}
