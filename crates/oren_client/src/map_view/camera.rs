//! Read-only camera access to the already resident, verified Near tile collision.

mod acoustics;
pub(crate) use acoustics::Soundscape;

use super::{MapView, camera_tile};
use bevy::{ecs::system::SystemParam, prelude::*};
use oren_mapgen::chunks::ChunkId;

const RADIUS_M: f32 = 0.18;
const MAX_SWEEP_M: f32 = 64.0;
const TILE_M: f32 = 256.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CameraClip {
    Wall(f32),
    Pending(f32),
}

impl CameraClip {
    pub(crate) fn distance(self) -> f32 {
        match self {
            Self::Wall(value) | Self::Pending(value) => value,
        }
    }
}

#[derive(SystemParam)]
pub(crate) struct MapCameraQuery<'w> {
    view: Option<NonSend<'w, MapView>>,
}

impl MapCameraQuery<'_> {
    /// Nearest physical obstruction or not-yet-verified part of the swept boom.
    pub(crate) fn clip(&self, focus: Vec3, desired: Vec3) -> Option<CameraClip> {
        let view = self.view.as_deref()?;
        clip_segment(focus, desired, |id, from, direction, length, entry| {
            if !view.stream.contains(id) {
                return None;
            }
            let Some(tile) = view.active.get(&id).and_then(|tile| tile.camera.as_ref()) else {
                return Some(CameraClip::Pending(entry));
            };
            match tile.sweep(from, direction, length, RADIUS_M) {
                Ok(hit) => hit.map(CameraClip::Wall),
                Err(_) => Some(CameraClip::Pending(entry)),
            }
        })
    }
}

/// A sweep under 64 m and its 0.18 m sphere can touch at most four 256 m tiles.
fn clip_segment(
    focus: Vec3,
    desired: Vec3,
    mut query: impl FnMut(ChunkId, Vec3, Vec3, f32, f32) -> Option<CameraClip>,
) -> Option<CameraClip> {
    let line = desired - focus;
    let length = line.length();
    if !(0.001..=MAX_SWEEP_M).contains(&length) {
        return None;
    }
    let direction = line / length;
    let margin = Vec3::splat(RADIUS_M + 0.001);
    let first = camera_tile(focus.min(desired) - margin)?;
    let last = camera_tile(focus.max(desired) + margin)?;
    let mut best: Option<CameraClip> = None;
    for x in first.x..=last.x {
        for z in first.z..=last.z {
            let id = ChunkId { x, z };
            let limit = best.map_or(length, CameraClip::distance);
            if let Some(entry) = entry_distance(id, focus, direction, limit)
                && let Some(candidate) = query(id, focus, direction, limit, entry)
                && (best.is_none() || candidate.distance() < limit)
            {
                best = Some(candidate);
            }
        }
    }
    best
}

// Slab intersection prevents an unloaded tile in the bounding rectangle of
// an oblique sweep from shortening an orbit that never enters that tile.
fn entry_distance(id: ChunkId, from: Vec3, direction: Vec3, length: f32) -> Option<f32> {
    let edges = id.origin_mm().map(|value| (value as f64 * 0.001) as f32);
    let mut entry = 0.0_f32;
    let mut exit = length;
    for (low, start, delta) in [
        (edges[0], from.x, direction.x),
        (edges[1], from.z, direction.z),
    ] {
        let hi = low + TILE_M + RADIUS_M;
        let low = low - RADIUS_M;
        if delta.abs() < 0.000_001 {
            if !(low..=hi).contains(&start) {
                return None;
            }
        } else {
            let first = (low - start) / delta;
            let last = (hi - start) / delta;
            entry = entry.max(first.min(last));
            exit = exit.min(first.max(last));
            if entry > exit {
                return None;
            }
        }
    }
    Some(entry)
}
