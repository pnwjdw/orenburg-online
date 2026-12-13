//! Authoritative startup definitions. Existing placements are not replaced during play.
use crate::SimError;
use bevy_ecs::prelude::{Resource, World};
use oren_interact::Object;

#[derive(Clone, Debug, Resource)]
pub(crate) struct Catalog {
    city: Vec<Object>,
    arena: Vec<Object>,
}

impl Catalog {
    pub(crate) fn load(source: Option<&str>) -> Result<Self, SimError> {
        let read = |city| {
            match source {
                Some(data) => oren_interact::from_ron(data, city),
                None => oren_interact::catalog(city),
            }
            .map_err(SimError::Definition)
        };
        Ok(Self {
            city: read(true)?,
            arena: read(false)?,
        })
    }
}

pub(crate) fn initial(world: &World, city: bool) -> Result<Vec<Object>, SimError> {
    if let Some(config) = world.get_resource::<Catalog>() {
        Ok(if city {
            config.city.clone()
        } else {
            config.arena.clone()
        })
    } else {
        oren_interact::catalog(city).map_err(SimError::Definition)
    }
}
