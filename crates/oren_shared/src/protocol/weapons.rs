//! Authoritative weapon events. The simulation decides every shot and hit;
//! presentation only replays these events as animation, sound and effects.
use super::{ProtocolError, Validate};
use crate::NetId;
use serde::{Deserialize, Serialize};

/// Longest catalog identifier of a weapon or material.
pub const MAX_WEAPON_ID_BYTES: usize = 32;
/// Most training dummies placed at the same time.
pub const MAX_DUMMIES: usize = 32;

fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite() && v.abs() <= 1.0e6)
}

fn valid_id(id: &str) -> Result<(), ProtocolError> {
    if !id.is_empty()
        && id.len() <= MAX_WEAPON_ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        Ok(())
    } else {
        Err(ProtocolError::InvalidInput("идентификатор оружия"))
    }
}

fn unit(v: [f32; 3]) -> bool {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (l - 1.0).abs() < 1.0e-2
}

/// Body part struck by a projectile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HitZone {
    /// Head.
    Head,
    /// Torso.
    Torso,
    /// Arms and legs.
    Limb,
}

/// Visual family of a surface response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImpactEffect {
    /// Grey dust and chips.
    Dust,
    /// Reddish brick dust.
    BrickDust,
    /// Sparks, metal only.
    Sparks,
    /// Wood splinters.
    Splinters,
    /// Light plastic shards.
    Shards,
    /// Glass cracks.
    Cracks,
    /// Soil fountain.
    Soil,
    /// Snow puff.
    Snow,
    /// Water splash.
    Splash,
    /// Restrained character hit.
    Flesh,
}

/// Current equipment of a character, sent whenever it changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponState {
    /// Character holding the equipment.
    pub character: NetId,
    /// Catalog identifier of the item in the hands.
    pub weapon: String,
    /// Rounds in the magazine.
    pub loaded: u16,
    /// Rounds in reserve.
    pub reserve: u16,
    /// A reload is in progress.
    pub reloading: bool,
    /// Owned items, active first.
    pub owned: Vec<String>,
}

/// One authoritative shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShotEvent {
    /// Shooter.
    pub character: NetId,
    /// Weapon identifier.
    pub weapon: String,
    /// Fixed tick of the shot.
    pub tick: u64,
    /// Real muzzle position.
    pub muzzle: [f32; 3],
    /// Unit direction of the first projectile.
    pub direction: [f32; 3],
    /// The shot leaves a visible tracer.
    pub tracer: bool,
    /// Fired during a half-slide along the body.
    pub semislide: bool,
    /// Aimed down sights.
    pub aimed: bool,
    /// Recoil kick applied to the aim, (pitch up, yaw right) degrees.
    pub kick: [f32; 2],
    /// Current spread cone half-angle, degrees.
    pub spread: f32,
}

/// A projectile met a surface or a body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImpactEvent {
    /// Shooter.
    pub character: NetId,
    /// Fixed tick of the contact.
    pub tick: u64,
    /// World contact point.
    pub point: [f32; 3],
    /// Unit surface normal.
    pub normal: [f32; 3],
    /// Material identifier from `materials.ron`.
    pub material: String,
    /// Visual response.
    pub effect: ImpactEffect,
    /// The projectile continued through the obstacle.
    pub penetrated: bool,
    /// An audible ricochet occurred.
    pub ricochet: bool,
}

/// A projectile or punch damaged a dummy or character.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitEvent {
    /// Shooter.
    pub character: NetId,
    /// Struck dummy or character.
    pub target: NetId,
    /// Struck zone.
    pub zone: HitZone,
    /// Damage after zone, distance and penetration.
    pub damage: f32,
    /// Remaining health of the target.
    pub health: f32,
    /// Remaining armor of the target.
    pub armor: f32,
    /// Horizontal direction of the hit, radians, for the reaction pose.
    pub from_yaw: f32,
    /// The target went down.
    pub fatal: bool,
}

/// A training dummy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DummyState {
    /// Identity of the dummy.
    pub id: NetId,
    /// Feet position.
    pub position: [f32; 3],
    /// Facing, radians.
    pub yaw: f32,
    /// Remaining health.
    pub health: f32,
    /// Remaining armor.
    pub armor: f32,
}

/// Weapon presentation event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum WeaponEvent {
    /// Equipment, ammunition and reload state changed.
    State(WeaponState),
    /// A shot was fired.
    Shot(ShotEvent),
    /// A projectile met a surface.
    Impact(ImpactEvent),
    /// A dummy or character was hit.
    Hit(HitEvent),
    /// The trigger was pulled on an empty magazine.
    Empty {
        /// Character with the empty weapon.
        character: NetId,
    },
    /// A reload started.
    ReloadStarted {
        /// Reloading character.
        character: NetId,
        /// The magazine was empty (full reload with chambering).
        empty: bool,
        /// Duration in fixed ticks.
        ticks: u32,
    },
    /// The full set of training dummies.
    Dummies(Vec<DummyState>),
}

impl Validate for WeaponEvent {
    fn validate(&self) -> Result<(), ProtocolError> {
        let ok = match self {
            Self::State(state) => {
                valid_id(&state.weapon)?;
                for id in &state.owned {
                    valid_id(id)?;
                }
                state.owned.len() <= 16
            }
            Self::Shot(shot) => {
                valid_id(&shot.weapon)?;
                finite(&shot.muzzle)
                    && finite(&shot.direction)
                    && unit(shot.direction)
                    && finite(&shot.kick)
                    && shot.spread.is_finite()
                    && (0.0..=45.0).contains(&shot.spread)
            }
            Self::Impact(impact) => {
                valid_id(&impact.material)?;
                finite(&impact.point) && finite(&impact.normal) && unit(impact.normal)
            }
            Self::Hit(hit) => {
                finite(&[hit.damage, hit.health, hit.armor, hit.from_yaw])
                    && hit.damage >= 0.0
                    && (0.0..=100.0).contains(&hit.health)
                    && (0.0..=100.0).contains(&hit.armor)
            }
            Self::Empty { .. } => true,
            Self::ReloadStarted { ticks, .. } => *ticks <= 60 * 30,
            Self::Dummies(dummies) => {
                dummies.len() <= MAX_DUMMIES
                    && dummies.iter().all(|d| {
                        finite(&d.position)
                            && d.yaw.is_finite()
                            && (0.0..=100.0).contains(&d.health)
                            && (0.0..=100.0).contains(&d.armor)
                    })
            }
        };
        if ok {
            Ok(())
        } else {
            Err(ProtocolError::InvalidInput("событие оружия"))
        }
    }
}
