//! Directional ambience from the same resident near geometry that is shown to the player.

use super::{MapCameraQuery, camera_tile};
use bevy::prelude::*;
use oren_mapgen::{material::MapMaterial, streaming::Level, tile_data::Tile};

const REACH: f32 = 76.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Soundscape {
    pub(crate) city: f32,
    pub(crate) water: [f32; 2],
    pub(crate) birds: [f32; 2],
}

#[derive(Default)]
struct Sources {
    urban: Option<Vec3>,
    water: Option<Vec3>,
    tree: Option<Vec3>,
    grove: f32,
}

fn nearer(old: &mut Option<Vec3>, delta: Vec3) {
    let square = delta.length_squared();
    if square < REACH * REACH && old.is_none_or(|v| square < v.length_squared()) {
        *old = Some(delta);
    }
}

fn edge(a: Vec3, b: Vec3) -> Vec3 {
    let d = b - a;
    let t = -a.dot(d) / d.length_squared().max(1e-10);
    a + d * t.clamp(0., 1.)
}

// Coordinates are relative to the listener. Degenerate triangles reduce to segments.
fn closest([a, b, c]: [Vec3; 3]) -> Vec3 {
    let n = (b - a).cross(c - a);
    if n.length_squared() > 1e-10
        && [(a, b), (b, c), (c, a)]
            .into_iter()
            .all(|(p, q)| (q - p).cross(-p).dot(n) >= 0.)
    {
        return n * (a.dot(n) / n.length_squared());
    }
    [edge(a, b), edge(b, c), edge(c, a)]
        .into_iter()
        .min_by(|p, q| p.length_squared().total_cmp(&q.length_squared()))
        .unwrap_or(a)
}

impl Sources {
    fn surfaces(&mut self, tile: &Tile, ear: Vec3) {
        let [x, z] = tile.id.origin_mm();
        let delta = Vec3::new(x as f32 * 0.001, 0., z as f32 * 0.001) - ear;
        for face in &tile.lods[0] {
            let target = match MapMaterial::try_from(face.material) {
                Ok(MapMaterial::Road | MapMaterial::Rail | MapMaterial::BuildingWall) => {
                    &mut self.urban
                }
                Ok(MapMaterial::Water) => &mut self.water,
                _ => continue,
            };
            let tri = face
                .triangle
                .map(|point| Vec3::from_array(point.map(|v| v as f32 * 0.001)) + delta);
            let [a, b, c] = tri;
            let limit = target.map_or(REACH * REACH, Vec3::length_squared);
            let lower = a.min(b).min(c);
            let upper = a.max(b).max(c);
            if Vec3::ZERO.clamp(lower, upper).length_squared() < limit {
                nearer(target, closest(tri));
            }
        }
    }

    fn tree(&mut self, to_canopy: Vec3) {
        let d2 = to_canopy.length_squared();
        if d2 < 38. * 38. {
            self.grove += 1. - d2 / (38. * 38.);
            nearer(&mut self.tree, to_canopy);
        }
    }

    fn finish(&self, right: Vec3) -> Soundscape {
        let pair = |to: Option<Vec3>, range: f32| {
            let Some(to) = to else {
                return [0.; 2];
            };
            let distance = to.length();
            let level = (1. - distance / range).clamp(0., 1.);
            let pan = right.dot(to) / distance.max(2.);
            [level * level, pan.clamp(-1., 1.)]
        };
        let mut birds = pair(self.tree, 38.);
        birds[0] *= ((self.grove - 1.) / 4.).clamp(0., 1.);
        Soundscape {
            city: pair(self.urban, REACH)[0],
            water: pair(self.water, 56.),
            birds,
        }
    }
}

impl MapCameraQuery<'_> {
    pub(crate) fn soundscape(
        &self,
        ear: Vec3,
        right: Vec3,
        positions: &Query<&GlobalTransform>,
    ) -> Soundscape {
        let Some(view) = self.view.as_deref() else {
            return Soundscape::default();
        };
        let (Some(first), Some(last)) = (
            camera_tile(ear - Vec3::splat(REACH)),
            camera_tile(ear + Vec3::splat(REACH)),
        ) else {
            return Soundscape::default();
        };
        let mut sources = Sources::default();
        for (id, usage, tile) in view.stream.ready() {
            if usage.render != Some(Level::Near)
                || id.x < first.x
                || id.x > last.x
                || id.z < first.z
                || id.z > last.z
            {
                continue;
            }
            let Some(live) = view
                .active
                .get(&id)
                .filter(|live| live.level == Level::Near)
            else {
                continue;
            };
            sources.surfaces(tile, ear);
            for &entity in &live.trees {
                if let Ok(world) = positions.get(entity) {
                    sources.tree(world.translation() + Vec3::Y * 4. - ear);
                }
            }
        }
        sources.finish(right)
    }
}
