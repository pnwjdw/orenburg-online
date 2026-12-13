//! Server-owned road material data bound to actual authoritative surface keys.
//! Geometry stays in the existing Arena/SurfaceSnapshot path. This resource is
//! not a second scene and neither weather nor material edits alter the protocol.

use super::*;
use crate::SimError;
use oren_env::{
    ClimateSample, ClockFault, Environment,
    surfaces::{Accumulation, Material},
};
use oren_shared::{MAX_SURFACES, SurfaceKey, Validate, arena::ArenaDefinition};
use oren_vehicles::physics::RoadFriction;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One authored material. Wet endpoints are data, not a universal friction rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceProfile {
    /// Unique bounded ASCII identifier inside this catalog version.
    pub id: String,
    /// Declared dry longitudinal/lateral coefficients.
    pub dry: RoadFriction,
    /// Declared fully wet longitudinal/lateral coefficients.
    pub wet: RoadFriction,
    /// Material exposed to changing weather. Older authored surfaces omit this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure: Option<Material>,
}

/// Authoring name is resolved to a SurfaceKey before installation. It is never
/// used to guess a material during a physical ray query.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceBinding {
    /// Exact ArenaDefinition box name.
    pub name: String,
    /// Explicit SurfaceProfile identifier.
    pub profile: String,
}

/// Versioned file, loaded and cross-validated with arena.ron before commit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceDefinitions {
    /// Current schema is one; unknown schemas are errors.
    pub version: u16,
    /// Starting wetness; a changed authored value explicitly updates live wetness.
    /// An unchanged value does not reset a later authoritative weather update.
    pub initial_wetness: f64,
    /// Bounded material catalog in stable declared order.
    pub profiles: Vec<SurfaceProfile>,
    /// Exactly one material for every current arena collider.
    pub arena_bindings: Vec<SurfaceBinding>,
    /// Exact arena collider names whose authored shape forbids assisted traversal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_climbs: Vec<String>,
}

impl SurfaceDefinitions {
    /// Parse a bounded standalone definition; arena consistency is a second check.
    pub fn from_ron(text: &str) -> Result<Self, SimError> {
        if text.len() > 1024 * 1024 {
            return Err(definition("file exceeds 1 MiB"));
        }
        let value: Self = ron::from_str(text).map_err(|e| SimError::Definition(e.to_string()))?;
        value.validate()?;
        Ok(value)
    }
    /// Same data as the packaged file, for existing explicit fallback policy.
    pub fn bundled() -> Result<Self, SimError> {
        Self::from_ron(include_str!("../../../../data/surfaces.ron"))
    }
    /// Reject duplicates, unknown profiles and non-finite coefficients.
    pub fn validate(&self) -> Result<(), SimError> {
        if self.version != 1
            || !(1..=64).contains(&self.profiles.len())
            || self.arena_bindings.len() > MAX_SURFACES
            || self.blocked_climbs.len() > MAX_SURFACES
            || !valid_wetness(self.initial_wetness)
        {
            return Err(definition("version/count/wetness"));
        }
        let mut ids = BTreeSet::new();
        for profile in &self.profiles {
            if profile.id.is_empty()
                || profile.id.len() > 32
                || !profile
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                || !ids.insert(profile.id.as_str())
            {
                return Err(definition("material identity"));
            }
            for mu in [profile.dry, profile.wet] {
                if ![mu.longitudinal, mu.lateral]
                    .into_iter()
                    .all(|v| v.is_finite() && (0.0..=5.0).contains(&v))
                {
                    return Err(definition("friction coefficient"));
                }
            }
        }
        if self
            .profiles
            .iter()
            .any(|profile| profile.exposure.is_some())
            && !(ids.contains("snow") && ids.contains("ice"))
        {
            return Err(definition(
                "exposed material requires snow and ice coefficients",
            ));
        }
        let mut names = BTreeSet::new();
        for binding in &self.arena_bindings {
            if binding.name.is_empty()
                || binding.name.len() > 64
                || !names.insert(binding.name.as_str())
                || !ids.contains(binding.profile.as_str())
            {
                return Err(definition("duplicate/unknown arena binding"));
            }
        }
        let blocked: BTreeSet<_> = self.blocked_climbs.iter().map(String::as_str).collect();
        if blocked.len() != self.blocked_climbs.len() || !blocked.is_subset(&names) {
            return Err(definition("duplicate/unknown blocked climb"));
        }
        Ok(())
    }
    /// No undeclared collider or silently unused binding is accepted.
    pub fn validate_arena(&self, arena: &ArenaDefinition) -> Result<(), SimError> {
        self.validate()?;
        arena.validate()?;
        let declared: BTreeSet<_> = self
            .arena_bindings
            .iter()
            .map(|b| b.name.as_str())
            .collect();
        let actual: BTreeSet<_> = arena.boxes.iter().map(|b| b.name.as_str()).collect();
        if declared != actual {
            return Err(definition("arena/material names differ"));
        }
        Ok(())
    }
}

/// Exact provenance accompanying effective friction, distinct from geometry revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceMaterialStamp {
    /// Checked monotonic revision of profile definitions and name bindings.
    pub catalog_revision: u64,
    /// Checked monotonic revision of authoritative wetness.
    pub condition_revision: u64,
    /// Index in the declared profile list of this exact catalog revision.
    pub profile_index: u16,
}

/// Immutable across a physics step. Updates happen through validated exclusive
/// server calls, never through a client SurfaceScene or render-frame clock.
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct RoadSurfaces {
    definitions: SurfaceDefinitions,
    catalog_revision: u64,
    condition_revision: u64,
    wetness: f64,
    climate: [WeatherTraction; 4],
    bindings: BTreeMap<SurfaceKey, u16>,
}

impl RoadSurfaces {
    pub(crate) fn prepare<'a>(
        definitions: &SurfaceDefinitions,
        keys: impl IntoIterator<Item = (&'a str, SurfaceKey)>,
        previous: Option<&Self>,
    ) -> Result<Self, SimError> {
        definitions.validate()?;
        let mut bindings = BTreeMap::new();
        let mut names = BTreeSet::new();
        for (name, key) in keys {
            key.validate()?;
            if bindings.len() >= MAX_SURFACES || !names.insert(name.to_owned()) {
                return Err(definition("duplicate/excess actual surface"));
            }
            let binding = definitions
                .arena_bindings
                .iter()
                .find(|b| b.name == name)
                .ok_or_else(|| definition("undeclared actual surface"))?;
            let index = definitions
                .profiles
                .iter()
                .position(|p| p.id == binding.profile)
                .ok_or_else(|| definition("unknown actual profile"))?;
            if bindings.insert(key, index as u16).is_some() {
                return Err(definition("duplicate actual surface key"));
            }
        }
        if names.len() != definitions.arena_bindings.len() {
            return Err(definition("extra material binding"));
        }
        let (catalog_revision, condition_revision, wetness) = if let Some(old) = previous {
            let changed = definitions.profiles != old.definitions.profiles
                || definitions.arena_bindings != old.definitions.arena_bindings;
            let catalog = increment(old.catalog_revision, changed)?;
            let wetness = if definitions.initial_wetness != old.definitions.initial_wetness {
                definitions.initial_wetness
            } else {
                old.wetness
            };
            (
                catalog,
                increment(old.condition_revision, wetness != old.wetness)?,
                wetness,
            )
        } else {
            (1, 1, definitions.initial_wetness)
        };
        let mut definitions = definitions.clone();
        definitions.blocked_climbs.sort_unstable();
        Ok(Self {
            definitions,
            catalog_revision,
            condition_revision,
            wetness,
            climate: previous.map(|old| old.climate).unwrap_or_default(),
            bindings,
        })
    }
    /// Current validated definition, for provenance/reporting; no mutation access.
    pub fn definitions(&self) -> &SurfaceDefinitions {
        &self.definitions
    }
    /// Current explicit wetness in [0,1].
    pub fn wetness(&self) -> f64 {
        self.wetness
    }
    /// Exact current wetness revision; unchanged values do not consume revisions.
    pub fn condition_revision(&self) -> u64 {
        self.condition_revision
    }
    /// Resolve an exact authoritative identity/revision; no nearest-name/default lookup.
    pub fn resolve(
        &self,
        key: SurfaceKey,
    ) -> Result<(RoadFriction, SurfaceMaterialStamp), ChassisError> {
        let index = *self
            .bindings
            .get(&key)
            .ok_or_else(|| ChassisError::Runtime("surface key absent from road catalog".into()))?;
        self.resolve_profile(index)
    }

    pub(super) fn resolve_profile_id(
        &self,
        id: &str,
    ) -> Result<(RoadFriction, SurfaceMaterialStamp), ChassisError> {
        let index = self
            .definitions
            .profiles
            .iter()
            .position(|profile| profile.id == id)
            .ok_or_else(|| ChassisError::Runtime("verified map tire profile missing".into()))?;
        self.resolve_profile(index as u16)
    }

    fn resolve_profile(
        &self,
        index: u16,
    ) -> Result<(RoadFriction, SurfaceMaterialStamp), ChassisError> {
        let profile = self
            .definitions
            .profiles
            .get(usize::from(index))
            .ok_or_else(|| ChassisError::Runtime("road profile disappeared".into()))?;
        let mut friction = mixed(profile.dry, profile.wet, self.wetness);
        if let Some(material) = profile.exposure {
            let weather = self.climate[exposure_index(material)];
            let bin = |value| f64::from(value) / f64::from(TRACTION_STEPS);
            friction = mixed(
                profile.dry,
                profile.wet,
                self.wetness.max(bin(weather.film)),
            );
            for (id, strength) in [("snow", weather.snow), ("ice", weather.ice)] {
                if strength != 0 {
                    let over = self
                        .definitions
                        .profiles
                        .iter()
                        .find(|candidate| candidate.id == id)
                        .ok_or_else(|| {
                            ChassisError::Runtime("winter tire coefficient missing".into())
                        })?;
                    friction = mixed(friction, over.dry, bin(strength));
                }
            }
        }
        Ok((
            friction,
            SurfaceMaterialStamp {
                catalog_revision: self.catalog_revision,
                condition_revision: self.condition_revision,
                profile_index: index,
            },
        ))
    }
    /// Resolve a material label only for a matching catalog stamp, never a stale index.
    pub fn profile_id(&self, stamp: SurfaceMaterialStamp) -> Result<&str, ChassisError> {
        if stamp.catalog_revision != self.catalog_revision {
            return Err(ChassisError::Runtime("stale material catalog stamp".into()));
        }
        self.definitions
            .profiles
            .get(usize::from(stamp.profile_index))
            .map(|p| p.id.as_str())
            .ok_or_else(|| ChassisError::Runtime("material index missing".into()))
    }
}

const TRACTION_STEPS: u16 = 1_024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WeatherTraction {
    film: u16,
    snow: u16,
    ice: u16,
}

impl WeatherTraction {
    fn from_layers(layers: Accumulation) -> Self {
        let [_, _, snow, ice] = layers.layers();
        let bin = |value: f32| (value * f32::from(TRACTION_STEPS)).round() as u16;
        Self {
            film: bin(layers.road_wetness()),
            snow: bin(snow),
            ice: bin(ice),
        }
    }
}

fn exposure_index(material: Material) -> usize {
    match material {
        Material::Asphalt => 0,
        Material::Paving => 1,
        Material::Ground => 2,
        Material::Metal => 3,
    }
}

fn mixed(a: RoadFriction, b: RoadFriction, t: f64) -> RoadFriction {
    let mix = |from, to| (1.0 - t) * from + t * to;
    RoadFriction {
        longitudinal: mix(a.longitudinal, b.longitudinal),
        lateral: mix(a.lateral, b.lateral),
    }
}

fn weather_tractions(sample: ClimateSample) -> [WeatherTraction; 4] {
    [sample.asphalt, sample.paving, sample.ground, sample.metal].map(WeatherTraction::from_layers)
}

pub(crate) fn advance_road_weather(
    environment: Res<Environment>,
    clock_fault: Res<ClockFault>,
    mut roads: ResMut<RoadSurfaces>,
    mut fault: ResMut<crate::CoreFault>,
) {
    if clock_fault.error().is_some() || fault.0.is_some() {
        return;
    }
    let result = (|| -> Result<(), SimError> {
        let next = weather_tractions(environment.climate()?);
        let exposed_is_changed = roads.definitions.profiles.iter().any(|profile| {
            profile.exposure.is_some_and(|material| {
                let index = exposure_index(material);
                next[index] != roads.climate[index]
            })
        });
        if exposed_is_changed {
            roads.condition_revision = increment(roads.condition_revision, true)?;
            roads.climate = next;
        }
        Ok(())
    })();
    if let Err(error) = result {
        fault.0 = Some(error);
    }
}

/// Base wetness supplied by authored data or simulation tools. Actual rain can
/// add wetter conditions, and frozen layers use their own authored coefficients.
pub fn set_road_wetness(world: &mut World, wetness: f64) -> Result<bool, SimError> {
    if !valid_wetness(wetness) {
        return Err(definition("wetness"));
    }
    let previous = world
        .get_resource::<RoadSurfaces>()
        .ok_or(SimError::Invariant("road surfaces not installed"))?;
    if wetness == previous.wetness {
        return Ok(false);
    }
    let next = increment(previous.condition_revision, true)?;
    let mut surfaces = world.resource_mut::<RoadSurfaces>();
    surfaces.wetness = wetness;
    surfaces.condition_revision = next;
    Ok(true)
}

fn valid_wetness(v: f64) -> bool {
    v.is_finite() && (0.0..=1.0).contains(&v)
}
fn increment(old: u64, changed: bool) -> Result<u64, SimError> {
    if changed {
        old.checked_add(1)
            .ok_or(SimError::Invariant("road data revision exhausted"))
    } else {
        Ok(old)
    }
}
fn definition(reason: &str) -> SimError {
    SimError::Definition(format!("surfaces.ron: {reason}"))
}
