//! Limit background work to one administrative skin requested by a live snapshot.

use super::{CharacterAssets, LoadedSkin, PreparedSkin, Skin, prepare_skin};
use crate::view::CharacterViewFrame;
use bevy::{
    asset::{DependencyLoadState, LoadState, RecursiveDependencyLoadState},
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
};
use oren_shared::skins::SkinId;
use std::collections::BTreeMap;

enum Work {
    Verify {
        id: SkinId,
        task: Task<Result<PreparedSkin, String>>,
    },
    Import(Box<LoadedSkin>),
}

#[derive(Default, Resource)]
pub(in crate::view) struct Demand {
    waiting: BTreeMap<SkinId, Skin>,
    checked: BTreeMap<SkinId, PreparedSkin>,
    work: Option<Work>,
}

impl Demand {
    pub(super) fn defer(&mut self, skin: Skin) {
        self.waiting.insert(skin.id, skin);
    }
}

fn requested_skin(frame: &CharacterViewFrame, eligible: impl Fn(SkinId) -> bool) -> Option<SkinId> {
    frame
        .0
        .iter()
        .map(|player| player.skin)
        .find(|&id| eligible(id))
}

pub(in crate::view) fn update(
    frame: Res<CharacterViewFrame>,
    server: Option<Res<AssetServer>>,
    mut assets: ResMut<CharacterAssets>,
    mut demand: ResMut<Demand>,
) {
    let Some(server) = server else { return };
    match demand.work.take() {
        Some(Work::Verify { id, mut task }) => match check_ready(&mut task) {
            None => {
                demand.work = Some(Work::Verify { id, task });
                return;
            }
            Some(Ok(checked)) => {
                info!(target: "oren_startup", event = "admin_skin_verified", skin = id.get());
                demand.checked.insert(id, checked);
            }
            Some(Err(error)) => {
                warn!(skin = id.get(), %error, "Административный скин не прошёл проверку");
            }
        },
        Some(Work::Import(skin)) => {
            let handle = skin.scene.scene.id();
            if server.is_loaded_with_dependencies(handle) {
                info!(target: "oren_startup", event = "admin_skin_imported", skin = skin.id.get());
                (*skin).install(&mut assets);
            } else if matches!(
                server.get_load_states(handle),
                Some(
                    (LoadState::Failed(_), _, _)
                        | (_, DependencyLoadState::Failed(_), _)
                        | (_, _, RecursiveDependencyLoadState::Failed(_))
                )
            ) {
                warn!(
                    skin = skin.id.get(),
                    "Не удалось загрузить административный скин"
                );
            } else {
                demand.work = Some(Work::Import(skin));
                return;
            }
        }
        None => {}
    }
    // A finish from a departed actor may be cached after verification. The
    // separately expensive glTF import starts only for an ID still requested.
    if let Some(id) = requested_skin(&frame, |id| demand.checked.contains_key(&id))
        && let Some(skin) = demand.checked.remove(&id)
    {
        info!(target: "oren_startup", event = "admin_skin_import_requested", skin = id.get());
        demand.work = Some(Work::Import(Box::new(skin.load(&server))));
        return;
    }
    if let Some(id) = requested_skin(&frame, |id| demand.waiting.contains_key(&id))
        && let Some(skin) = demand.waiting.remove(&id)
    {
        info!(target: "oren_startup", event = "admin_skin_verify_requested", skin = id.get());
        let task = IoTaskPool::get()
            .spawn(async move { prepare_skin(skin).map_err(|error| error.to_string()) });
        demand.work = Some(Work::Verify { id, task });
    }
}
