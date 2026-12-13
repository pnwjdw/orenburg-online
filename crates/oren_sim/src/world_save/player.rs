//! Persistent server state. Do not copy identity, permissions, old contact
//! entities, or the seated presentation pose into a different session.
use super::{SavedPlayer, SimError, World};
use crate::{AuthoritativePlayer, Definitions, Session};
use oren_characters::sim::{CharacterDefinition, CharacterMotor, MotorInput};
use oren_shared::{PlayerInput, PlayerSnapshot};
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Vitals {
    health: f32,
    armour: f32,
    stamina: f32,
    body_yaw: f32,
    #[serde(default = "full_air")]
    oxygen: f32,
    #[serde(default)]
    pub(super) water: bool,
}

fn full_air() -> f32 {
    1.
}

impl Vitals {
    pub(super) fn from_snapshot(player: &PlayerSnapshot, oxygen: f32) -> Self {
        Self {
            health: player.health,
            armour: player.armour,
            stamina: player.stamina,
            body_yaw: player.body_yaw.rem_euclid(TAU),
            oxygen,
            water: player.water.is_some(),
        }
    }

    pub(super) fn valid(self) -> bool {
        (0.0..=100.0).contains(&self.health)
            && (0.0..=100.0).contains(&self.armour)
            && (0.0..=1.0).contains(&self.stamina)
            && (-TAU..=TAU).contains(&self.body_yaw)
            && (0.0..=1.0).contains(&self.oxygen)
    }
}

/// Streamed placement tests a standing capsule. A crouched character has a
/// lower centre, so preserve the height of the feet when saving the anchor.
pub(super) fn standing_position(player: &PlayerSnapshot) -> [f32; 3] {
    let mut position = player.position;
    if player.crouched {
        position[1] += (player.standing_height - player.capsule_height) * 0.5;
    }
    position
}

pub(super) fn restore(world: &mut World, saved: SavedPlayer) -> Result<(), SimError> {
    let entity = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("load player session"))?;
    let known_skin = world
        .resource::<Definitions>()
        .skins
        .find(saved.skin)
        .is_some();
    let definition = world.resource::<CharacterDefinition>();
    let height = definition.height;
    let capsule = definition.capsule(false)?;
    let (state, water) = {
        let mut motor = world
            .get_mut::<CharacterMotor>(entity)
            .ok_or(SimError::Invariant("load player motor"))?;
        // A v1 file did not store vitals. Retain the current player's values
        // just as loading a v1 world in the original runtime did.
        if let Some(values) = saved.vitals {
            motor.restore_vitals_and_facing(
                values.health,
                values.armour,
                values.stamina,
                values.body_yaw,
            )?;
        }
        let mut verified_water = motor.water_state();
        motor.finish_map_relocation();
        if let Some(values) = saved.vitals {
            motor.restore_oxygen(values.oxygen)?;
            if let Some(water) = verified_water.as_mut() {
                water.oxygen = values.oxygen;
            }
        }
        (motor.state(), verified_water)
    };
    let mut player = world
        .get_mut::<AuthoritativePlayer>(entity)
        .ok_or(SimError::Invariant("load player"))?;
    if known_skin {
        player.snapshot.skin = saved.skin;
    }
    player.snapshot.health = state.health;
    player.snapshot.armour = state.armour;
    player.snapshot.stamina = state.stamina;
    player.snapshot.body_yaw = state.body_yaw;
    player.snapshot.velocity = [0.0; 3];
    player.snapshot.capsule_height = height;
    player.snapshot.crouched = false;
    player.snapshot.motion = None;
    player.snapshot.water = water;
    player.snapshot.low_ledge = None;
    player.snapshot.ground_support = None;
    player.snapshot.grounded = false;
    player.route_surface = None;
    player.pressed_inputs = Default::default();
    let intent = PlayerInput {
        view_yaw: player.input.view_yaw,
        view_pitch: player.input.view_pitch,
        ..Default::default()
    };
    player.input = intent;
    world.entity_mut(entity).insert((
        capsule,
        MotorInput {
            intent,
            jump_pressed: false,
        },
    ));
    Ok(())
}
