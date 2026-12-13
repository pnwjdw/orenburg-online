mod bindings;

use bevy::{
    pbr::{ExtractedPointLight, PointAndSpotLightViewEntities},
    prelude::*,
    render::{Render, RenderApp, RenderSystems},
};

pub(super) fn install(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render.add_systems(Render, bindings::retire.in_set(RenderSystems::Cleanup));
    render.add_systems(
        Render,
        release_hidden
            .after(RenderSystems::ExtractCommands)
            .before(RenderSystems::CreateViews),
    );
}

// Bevy removes ExtractedPointLight on cull but leaves its required collection.
// Removing that owner invokes PBR's observer to despawn the old shadow views.
fn release_hidden(
    mut commands: Commands,
    hidden: Query<(Entity, &PointAndSpotLightViewEntities), Without<ExtractedPointLight>>,
) {
    for (light, views) in &hidden {
        if !views.is_empty() {
            commands
                .entity(light)
                .remove::<PointAndSpotLightViewEntities>();
        }
    }
}
