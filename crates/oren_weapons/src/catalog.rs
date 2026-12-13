use crate::aim_control::MotionRules;
use crate::ballistics::{Ballistics, ZoneScale};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use thiserror::Error;

/// Simulation rate used by the equipment state.
pub const WEAPON_TICK_HZ: u32 = 60;
const MAX_BYTES: usize = 64 * 1024;
const MAX_ITEMS: usize = 128;

/// Gameplay categories from the original game specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
pub enum WeaponClass {
    /// Default unarmed slot.
    Unarmed,
    /// Standard light sidearm class.
    Pistol,
    /// Slow heavy sidearm class.
    HeavyPistol,
    /// Compact automatic class.
    Compact,
    /// Incremental-reload class.
    Shotgun,
    /// Standard automatic class.
    Rifle,
    /// Long-interval scoped class.
    Scoped,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
pub(crate) enum Trigger {
    Press,
    Hold,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Reload {
    Magazine { tactical_ms: u16, empty_ms: u16 },
    Incremental { round_ms: u16 },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Magazine {
    pub(crate) capacity: u16,
    pub(crate) reload: Reload,
}

/// One validated definition. Mutable inventory and timing are stored separately.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    id: String,
    label: String,
    class: WeaponClass,
    interval_ms: u16,
    pub(crate) trigger: Trigger,
    pub(crate) ammo: Option<Magazine>,
    ballistics: Ballistics,
}

impl Definition {
    /// Stable catalog identifier.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Human-facing name.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Class of the equipment.
    pub fn class(&self) -> WeaponClass {
        self.class
    }

    /// Earliest simulated interval rounded up to a whole fixed step.
    pub fn interval_ticks(&self) -> u32 {
        ticks(self.interval_ms)
    }

    /// Flight, damage, spread and recoil rules.
    pub fn ballistics(&self) -> &Ballistics {
        &self.ballistics
    }

    /// The trigger fires repeatedly while held.
    pub fn automatic(&self) -> bool {
        self.trigger == Trigger::Hold
    }

    /// Maximum rounds in the game magazine, if the class has one.
    pub fn magazine_capacity(&self) -> Option<u16> {
        self.ammo.map(|ammo| ammo.capacity)
    }

    fn validate(&self) -> Result<(), CatalogError> {
        if !valid_id(&self.id)
            || self.label.trim().is_empty()
            || self.label.chars().count() > 64
            || self.label.chars().any(char::is_control)
            || self.interval_ms == 0
            || !self.ballistics.valid()
            || self.ballistics.melee() != (self.class == WeaponClass::Unarmed)
            || (self.ballistics.pellets > 1) != (self.class == WeaponClass::Shotgun)
        {
            return Err(CatalogError::Definition(self.id.clone()));
        }
        match (self.class, self.ammo) {
            (WeaponClass::Unarmed, None) if self.trigger == Trigger::Press => Ok(()),
            (WeaponClass::Unarmed, _) | (_, None) => Err(CatalogError::Definition(self.id.clone())),
            (_, Some(magazine)) => match (self.class, magazine.reload) {
                (WeaponClass::Shotgun, Reload::Incremental { round_ms })
                    if round_ms != 0 && magazine.capacity != 0 =>
                {
                    Ok(())
                }
                (WeaponClass::Shotgun, _) | (_, Reload::Incremental { .. }) => {
                    Err(CatalogError::Definition(self.id.clone()))
                }
                (
                    _,
                    Reload::Magazine {
                        tactical_ms,
                        empty_ms,
                    },
                ) if tactical_ms != 0 && empty_ms >= tactical_ms && magazine.capacity != 0 => {
                    Ok(())
                }
                _ => Err(CatalogError::Definition(self.id.clone())),
            },
        }
    }
}

fn valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub(crate) fn ticks(milliseconds: u16) -> u32 {
    (u32::from(milliseconds) * WEAPON_TICK_HZ).div_ceil(1000)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCatalog {
    version: u16,
    default: String,
    aiming: RawMotionRules,
    zones: ZoneScale,
    weapons: Vec<Definition>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMotionRules {
    turn_degrees_per_second: f32,
    alignment_degrees: f32,
    ordinary_wait_ms: u16,
    release_window_ms: u16,
    slide_min_mps: f32,
}

impl RawMotionRules {
    fn validated(self) -> Result<MotionRules, CatalogError> {
        let rules = MotionRules {
            turn_per_tick: self.turn_degrees_per_second.to_radians() / WEAPON_TICK_HZ as f32,
            alignment: self.alignment_degrees.to_radians(),
            normal_wait_ticks: ticks(self.ordinary_wait_ms),
            slide_ticks: ticks(self.release_window_ms),
            slide_speed: self.slide_min_mps,
        };
        if self.ordinary_wait_ms > 150 || !rules.valid() {
            return Err(CatalogError::Aiming);
        }
        Ok(rules)
    }
}

/// An invalid game definition is rejected before inventory can use it.
#[derive(Debug, Error)]
pub enum CatalogError {
    /// Encoded input is too large for a definition catalog.
    #[error("Слишком большой каталог оружия")]
    Size,
    /// Invalid RON or unknown data field.
    #[error("Некорректная схема оружия: {0}")]
    Format(#[from] ron::error::SpannedError),
    /// Unsupported catalog version.
    #[error("Неподдерживаемая версия каталога оружия: {0}")]
    Version(u16),
    /// Invalid or duplicated identifier, timing, name, class or ammunition.
    #[error("Некорректные данные оружия: {0}")]
    Definition(String),
    /// Invalid alignment, turn limit, or physical release window.
    #[error("Некорректные параметры наведения")]
    Aiming,
    /// Missing required default or game class.
    #[error("Нет исходного класса или состояния без оружия")]
    Missing,
}

/// Immutable server catalog of game definitions.
pub struct Catalog {
    default: Arc<Definition>,
    aiming: MotionRules,
    zones: ZoneScale,
    weapons: BTreeMap<String, Arc<Definition>>,
}

impl Catalog {
    /// Read and validate a versioned game catalog from RON.
    pub fn from_ron(text: &str) -> Result<Self, CatalogError> {
        if text.len() > MAX_BYTES {
            return Err(CatalogError::Size);
        }
        let raw: RawCatalog = ron::from_str(text)?;
        if raw.version != 1 {
            return Err(CatalogError::Version(raw.version));
        }
        if raw.weapons.len() > MAX_ITEMS {
            return Err(CatalogError::Size);
        }
        let aiming = raw.aiming.validated()?;
        let zones = raw.zones;
        if ![zones.head, zones.torso, zones.limb]
            .iter()
            .all(|v| v.is_finite() && (0.1..=5.0).contains(v))
        {
            return Err(CatalogError::Definition("zones".into()));
        }
        let mut weapons = BTreeMap::new();
        let mut classes = BTreeSet::new();
        for definition in raw.weapons {
            definition.validate()?;
            let id = definition.id.clone();
            classes.insert(definition.class);
            if weapons.insert(id.clone(), Arc::new(definition)).is_some() {
                return Err(CatalogError::Definition(id));
            }
        }
        let default = weapons
            .get(&raw.default)
            .filter(|definition| definition.class == WeaponClass::Unarmed)
            .cloned()
            .ok_or(CatalogError::Missing)?;
        if classes.len() != 7 {
            return Err(CatalogError::Missing);
        }
        Ok(Self {
            default,
            aiming,
            zones,
            weapons,
        })
    }

    /// The configured pose and release limits for a new avatar.
    pub fn motion_rules(&self) -> MotionRules {
        self.aiming
    }

    /// Damage multipliers of the body zones.
    pub fn zones(&self) -> ZoneScale {
        self.zones
    }

    /// Look up a definition by its stable identifier.
    pub fn find(&self, id: &str) -> Option<&Definition> {
        self.weapons.get(id).map(AsRef::as_ref)
    }

    /// Access all definitions in stable identifier order.
    pub fn definitions(&self) -> impl Iterator<Item = &Definition> {
        self.weapons.values().map(AsRef::as_ref)
    }

    pub(crate) fn initial(&self) -> Arc<Definition> {
        Arc::clone(&self.default)
    }

    pub(crate) fn owned(&self, id: &str) -> Option<Arc<Definition>> {
        self.weapons.get(id).cloned()
    }
}
