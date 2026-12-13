//! Session-owned equipment grants and fixed-step selection.

use crate::{Session, SimError};
use bevy_ecs::prelude::*;
use oren_chat::sim::{ArgumentValue, ParsedCommand};
use oren_weapons::{Catalog, Inventory, WEAPON_TICK_HZ};
use std::{fmt, sync::Arc};

const _: () = assert!(WEAPON_TICK_HZ == oren_shared::SIMULATION_HZ);

#[derive(Clone, Resource)]
pub(crate) struct StartingCatalog(Arc<Catalog>);

impl fmt::Debug for StartingCatalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartingCatalog")
            .field("definitions", &self.0.definitions().count())
            .finish()
    }
}

impl StartingCatalog {
    pub(crate) fn from_ron(source: &str) -> Result<Self, SimError> {
        Catalog::from_ron(source)
            .map(|catalog| Self(Arc::new(catalog)))
            .map_err(|error| SimError::Definition(error.to_string()))
    }

    pub(crate) fn new_inventory(&self) -> PlayerInventory {
        PlayerInventory {
            inventory: Inventory::new(Arc::clone(&self.0)),
            pending_selection: None,
            combat: crate::weapon_combat::CombatState::new(self.0.motion_rules()),
        }
    }

    pub(crate) fn catalog(&self) -> &Catalog {
        &self.0
    }
}

#[derive(Component)]
pub(crate) struct PlayerInventory {
    pub(crate) inventory: Inventory,
    pub(crate) pending_selection: Option<String>,
    pub(crate) combat: crate::weapon_combat::CombatState,
}

pub(crate) fn grant(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let (item, supplied) = match command.arguments() {
        [ArgumentValue::Text(item)] => (item.as_str(), None),
        [ArgumentValue::Text(item), ArgumentValue::Integer(supplied)] => (
            item.as_str(),
            Some(u16::try_from(*supplied).map_err(|_| SimError::Invariant("weapon grant rounds"))?),
        ),
        _ => return Err(SimError::Invariant("weapon grant arguments")),
    };
    let (label, supplied) = {
        let catalog = world.resource::<StartingCatalog>();
        let definition = catalog
            .0
            .find(item)
            .ok_or_else(|| SimError::Gameplay(oren_weapons::GrantError::Unknown.to_string()))?;
        let supplied = supplied.unwrap_or_else(|| definition.magazine_capacity().unwrap_or(0));
        (definition.label().to_owned(), supplied)
    };
    let entity = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("weapon grant session"))?;
    let mut gear = world
        .get_mut::<PlayerInventory>(entity)
        .ok_or(SimError::Invariant("weapon grant inventory"))?;
    gear.inventory
        .grant(item, supplied)
        .map_err(|error| SimError::Gameplay(error.to_string()))?;
    gear.pending_selection = Some(item.to_owned());
    if supplied == 0 {
        Ok(format!("Выбрано «{label}»."))
    } else {
        Ok(format!("Получено «{label}», патронов {supplied}."))
    }
}
