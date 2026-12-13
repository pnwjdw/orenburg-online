use bevy::{
    pbr::{BinUnpackingBindGroups, UniformAllocationBindGroups},
    prelude::*,
    render::batching::gpu_preprocessing::SceneUnpackingBuffers,
};

// Bevy 0.20 removes vanished views from the scene table, but the two bind
// group maps can keep the corresponding per-bin buffers alive indefinitely.
pub(super) fn retire(
    scene: Option<Res<SceneUnpackingBuffers>>,
    bins: Option<ResMut<BinUnpackingBindGroups>>,
    uniforms: Option<ResMut<UniformAllocationBindGroups>>,
) {
    let Some(scene) = scene else {
        return;
    };
    if let Some(mut bins) = bins {
        bins.0
            .retain(|key, _| scene.view_phase_buffers.contains_key(key));
    }
    if let Some(mut uniforms) = uniforms {
        uniforms
            .0
            .retain(|key, _| scene.view_phase_buffers.contains_key(key));
    }
}
