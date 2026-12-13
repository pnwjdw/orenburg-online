//! Verified near-tile street fixtures and a bounded, shadowed local light budget.
pub(super) mod lighting;

use super::{Scene, facades::dusk_level};
use bevy::prelude::*;
use oren_mapgen::{
    chunks::ChunkId,
    streaming::Level,
    tile_data::{STREET_LAMP_FALLBACK, STREET_LAMP_OSM, Tile},
};
use std::collections::BTreeMap;

const POLE_HEIGHT_M: f32 = 5.0;
const WAVE_BANDS: usize = 8;

#[derive(Component, Clone, Copy)]
pub(super) struct WaveBand(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Origin {
    Osm(i64),
    SpacingRule,
}

#[derive(Clone, Copy, Component, Debug, PartialEq, Eq)]
pub(super) struct Site {
    pub(super) origin: Origin,
    pub(super) base_mm: [i32; 3],
}

pub(super) fn prepare(tile: &Tile, level: Level) -> Vec<Site> {
    if level != Level::Near {
        return Vec::new();
    }
    let [width, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let mut authored = BTreeMap::<i64, Option<[i32; 3]>>::new();
    let mut bases = BTreeMap::<[i32; 3], Origin>::new();
    for placement in &tile.objects {
        let [x, _, z] = placement.point;
        if ![i64::from(x), i64::from(z)]
            .into_iter()
            .all(|axis| (0..width).contains(&axis))
        {
            continue;
        }
        match (placement.kind, placement.osm_id) {
            (STREET_LAMP_OSM, id) if id > 0 => {
                authored
                    .entry(id)
                    .and_modify(|old| {
                        if *old != Some(placement.point) {
                            *old = None;
                        }
                    })
                    .or_insert(Some(placement.point));
            }
            (STREET_LAMP_FALLBACK, 0) => {
                bases.insert(placement.point, Origin::SpacingRule);
            }
            _ => {}
        }
    }
    for (id, point) in authored {
        if let Some(point) = point {
            let candidate = Origin::Osm(id);
            bases
                .entry(point)
                .and_modify(|origin| *origin = (*origin).min(candidate))
                .or_insert(candidate);
        }
    }
    bases
        .into_iter()
        .map(|(base_mm, origin)| Site { origin, base_mm })
        .collect()
}

#[derive(Default)]
pub(super) struct Lamps {
    assets: Option<Fixtures>,
    levels: [f32; WAVE_BANDS],
}

struct Fixtures {
    pole: Handle<Mesh>,
    cap: Handle<Mesh>,
    lens: Handle<Mesh>,
    steel: Handle<StandardMaterial>,
    glass: [Handle<StandardMaterial>; WAVE_BANDS],
}

impl Lamps {
    pub(super) fn update(
        &mut self,
        elevation: f32,
        dt: f32,
        materials: &mut Assets<StandardMaterial>,
    ) {
        let dusk = f32::from(dusk_level(elevation)) / 32.0;
        for (band, current) in self.levels.iter_mut().enumerate() {
            // Spatially stagger the same authoritative twilight curve. Manual
            // clock changes also ramp; a long render stall cannot flash to full.
            let target = wave_target(dusk, band);
            let next = approach(*current, target, frame_delta(dt));
            if next == *current {
                continue;
            }
            *current = next;
            if let Some(fixtures) = &self.assets
                && let Some(mut glass) = materials.get_mut(&fixtures.glass[band])
            {
                glass.emissive = emission(next);
            }
        }
    }

    pub(super) fn spawn(
        &mut self,
        sites: Vec<Site>,
        tile_origin: Vec3,
        scene: &mut Scene<'_, '_>,
    ) -> Vec<Entity> {
        if sites.is_empty() {
            return Vec::new();
        }
        let levels = self.levels;
        let fixtures = self
            .assets
            .get_or_insert_with(|| Fixtures::create(scene, levels));
        sites
            .into_iter()
            .map(|site| {
                let base = tile_origin + Vec3::from_array(site.base_mm.map(metres));
                let band = wave_band(base);
                let name = match site.origin {
                    Origin::Osm(_) => "Фонарь OSM",
                    Origin::SpacingRule => "Фонарь по правилу",
                };
                let root = scene
                    .commands
                    .spawn((
                        Name::new(name),
                        site,
                        WaveBand(band),
                        Transform::from_translation(base),
                        Visibility::default(),
                    ))
                    .id();
                for (mesh, material, height) in [
                    (&fixtures.pole, &fixtures.steel, POLE_HEIGHT_M * 0.5),
                    (&fixtures.cap, &fixtures.steel, POLE_HEIGHT_M),
                    (&fixtures.lens, &fixtures.glass[band], POLE_HEIGHT_M - 0.08),
                ] {
                    scene.commands.spawn((
                        ChildOf(root),
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(material.clone()),
                        Transform::from_xyz(0.0, height, 0.0),
                    ));
                }
                root
            })
            .collect()
    }
}

impl Fixtures {
    fn create(scene: &mut Scene<'_, '_>, levels: [f32; WAVE_BANDS]) -> Self {
        // The map carries base positions only. A shared straight pole and
        // symmetrical housing depict both provenances without inferred orientation.
        let pole = scene.meshes.add(Cuboid::new(0.12, POLE_HEIGHT_M, 0.12));
        let cap = scene.meshes.add(Cuboid::new(0.42, 0.14, 0.36));
        let lens = scene.meshes.add(Cuboid::new(0.32, 0.035, 0.26));
        let steel = scene.materials.add(StandardMaterial {
            base_color: Color::srgb(0.27, 0.31, 0.33),
            metallic: 0.55,
            perceptual_roughness: 0.69,
            ..default()
        });
        let glass = levels.map(|weight| {
            scene.materials.add(StandardMaterial {
                base_color: Color::srgb(0.68, 0.61, 0.50),
                emissive: emission(weight),
                perceptual_roughness: 0.41,
                ..default()
            })
        });
        Self {
            pole,
            cap,
            lens,
            steel,
            glass,
        }
    }
}

fn metres(mm: i32) -> f32 {
    (f64::from(mm) * 0.001) as f32
}

fn emission(weight: f32) -> LinearRgba {
    LinearRgba::rgb(4.2 * weight, 2.9 * weight, 1.7 * weight)
}

fn wave_band(world_base: Vec3) -> usize {
    // World-space 35 m diagonal bands, independent of tile and load ordering.
    let station = ((f64::from(world_base.x) + f64::from(world_base.z)) / 35.0).floor();
    (station as i64).rem_euclid(WAVE_BANDS as i64) as usize
}

fn wave_target(dusk: f32, band: usize) -> f32 {
    let start = band as f32 / (WAVE_BANDS as f32 * 2.0);
    ((dusk - start) / (1.0 - start)).clamp(0.0, 1.0)
}

fn frame_delta(dt: f32) -> f32 {
    if dt.is_finite() {
        dt.clamp(0.0, 0.1)
    } else {
        0.0
    }
}

fn approach(current: f32, target: f32, step: f32) -> f32 {
    current + (target - current).clamp(-step, step)
}
