//! Draw source trees and woodland canopy anchored to a streamed tile.

use super::{RenderAssetUsages, Scene};
use bevy::{
    camera::{
        primitives::{Aabb, MeshAabb},
        visibility::NoAutoAabb,
    },
    prelude::*,
};
use oren_mapgen::{
    chunks::ChunkId,
    streaming::Level,
    tile_data::{TREE_OSM, TREE_WOODLAND, Tile, ZAAURALNAYA_GROVE_OSM_RELATION, dry_tree_support},
    tile_mesh::WorldVertex,
};
use std::collections::BTreeMap;

mod altitude;
mod canopy;
pub(super) use altitude::GroveLods;
mod foliage;
mod geometry;
use geometry::Detail;

/// Marker for the masked colour pass during initial city loading.
#[derive(Component)]
pub(super) struct NearCanopy;

#[derive(Clone, Copy)]
enum Origin {
    OsmNode(i64),
    Woodland { x: i64, z: i64 },
}

impl Origin {
    fn appearance(self) -> (&'static str, i64) {
        match self {
            Self::OsmNode(id) => ("Дерево OpenStreetMap", id),
            Self::Woodland { x, z } => {
                let seed = x.wrapping_mul(73_856_093) ^ z.wrapping_mul(19_349_663);
                ("Дерево Зауральной рощи", seed.rem_euclid(899))
            }
        }
    }
}

#[derive(Component, Clone, Copy)]
pub(super) struct Site {
    origin: Origin,
    detail: Detail,
    pub(super) base_mm: WorldVertex,
}

pub(super) fn prepare(tile: &Tile, level: Level) -> Vec<Site> {
    let detail = match level {
        Level::Near => Detail::Near,
        Level::Medium => Detail::Medium,
        Level::Far => return Vec::new(),
    };
    let [width, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let [origin_x, origin_z] = tile.id.origin_mm();
    let mut unique = BTreeMap::<[i32; 2], (Origin, Option<i32>)>::new();
    for placement in &tile.objects {
        let [x, y, z] = placement.point;
        if ![x, z]
            .into_iter()
            .all(|axis| (0..width).contains(&i64::from(axis)))
        {
            continue;
        }
        match (placement.kind, placement.osm_id) {
            (TREE_OSM, id) if id > 0 => {
                unique
                    .entry([x, z])
                    .and_modify(|(origin, support)| {
                        if !matches!(origin, Origin::OsmNode(old_id) if *old_id <= id) {
                            *origin = Origin::OsmNode(id);
                            *support = None;
                        }
                    })
                    .or_insert((Origin::OsmNode(id), None));
            }
            (TREE_WOODLAND, ZAAURALNAYA_GROVE_OSM_RELATION) if y > 0 => {
                let origin = Origin::Woodland {
                    x: origin_x + i64::from(x),
                    z: origin_z + i64::from(z),
                };
                // The map recipe has already verified every generated tree's
                // collision height and canopy clearance before sealing the tile.
                unique.entry([x, z]).or_insert((origin, Some(y)));
            }
            _ => {}
        }
    }
    unique
        .into_iter()
        .filter_map(|([x, z], (origin, support))| {
            support
                .or_else(|| dry_tree_support(tile, [x, z]))
                .map(|y| Site {
                    origin,
                    detail,
                    base_mm: [x, y, z],
                })
        })
        .collect()
}

/// Yard, park and verge trees of one tile, merged into one trunk mesh and one
/// foliage mesh (two entities per tile however many trees it holds).
pub(super) struct Grove {
    detail: Detail,
    wood: GrovePart,
    leaves: GrovePart,
}

struct GrovePart {
    mesh: Mesh,
    bounds: Aabb,
}

impl GrovePart {
    /// Only call after every tree has been transformed and merged. The worker
    /// scans these final local positions while they are still CPU-resident.
    fn finish(mut mesh: Mesh) -> Option<Self> {
        mesh.asset_usage = RenderAssetUsages::RENDER_WORLD;
        let bounds = mesh.get_aabb()?;
        Some(Self { mesh, bounds })
    }
}

/// Build the merged grove of a streamed tile from the shared placement rule.
pub(super) fn grove(tile: &Tile, level: Level) -> Option<Grove> {
    let detail = match level {
        Level::Near => Detail::Near,
        Level::Medium => Detail::Medium,
        Level::Far => return None,
    };
    let [width, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let trees = oren_mapgen::tile_data::urban_trees(tile, i32::try_from(width).ok()?);
    if trees.is_empty() {
        return None;
    }
    let forms = [0, 1].map(|form| geometry::meshes(detail, form, detail == Detail::Near));
    let mut wood: Option<Mesh> = None;
    let mut leaves: Option<Mesh> = None;
    for tree in &trees {
        let seed = tree.seed;
        let (form_wood, form_leaves) = &forms[(seed & 1) as usize];
        let scale = 0.8 + (seed >> 3) as f32 % 45.0 / 100.0;
        let yaw = (seed >> 9) as f32 % 360.0 * (std::f32::consts::TAU / 360.0);
        let place = Transform::from_translation(Vec3::from_array(tree.base.map(mm_to_m)))
            .with_rotation(Quat::from_rotation_y(yaw))
            .with_scale(Vec3::splat(scale));
        for (merged, part, crown) in [
            (&mut wood, form_wood, false),
            (&mut leaves, form_leaves, true),
        ] {
            let mut placed = part.clone().transformed_by(place);
            if crown {
                geometry::vary_tint(&mut placed, seed);
            }
            match merged {
                Some(mesh) => mesh.merge(&placed).ok()?,
                None => *merged = Some(placed),
            }
        }
    }
    Some(Grove {
        detail,
        wood: GrovePart::finish(wood?)?,
        leaves: GrovePart::finish(leaves?)?,
    })
}

#[derive(Default)]
pub(super) struct Trees {
    assets: Option<SharedMeshes>,
    grove_materials: Option<GroveMaterials>,
    palette: canopy::Palette,
}

/// One set for both the merged groves and the individual source trees.
struct GroveMaterials {
    bark: Handle<StandardMaterial>,
    foliage: [Handle<StandardMaterial>; 2],
}

struct DetailMeshes {
    wood: Handle<Mesh>,
    leaves: Handle<Mesh>,
}

struct SharedMeshes {
    forms: [[DetailMeshes; 2]; 2],
}

impl Trees {
    pub(super) fn season(
        &mut self,
        snapshot: Option<&oren_shared::WorldSnapshot>,
        snow: f32,
        materials: &mut Assets<StandardMaterial>,
    ) {
        let Some((sun, hour)) =
            snapshot.and_then(|s| Some((s.atmosphere?.sun_direction, s.time_hour)))
        else {
            return;
        };
        let next = canopy::Palette::from_sun(sun, hour, snow);
        if self.palette == next {
            return;
        }
        self.palette = next;
        if let Some(shared) = &self.grove_materials {
            for handle in &shared.foliage {
                if let Some(mut material) = materials.get_mut(handle) {
                    let textured = material.base_color_texture.is_some();
                    material.base_color = next.color(textured);
                }
            }
        }
    }

    /// Two entities for a tile's merged grove.
    pub(super) fn spawn_grove(
        &mut self,
        grove: Option<Grove>,
        tile_origin: Vec3,
        scene: &mut Scene<'_, '_>,
    ) -> Vec<(Entity, Handle<Mesh>)> {
        let Some(grove) = grove else {
            return Vec::new();
        };
        let materials = self
            .grove_materials
            .get_or_insert_with(|| GroveMaterials::create(scene, self.palette));
        let leaves = materials.foliage[grove.detail.index()].clone();
        let bark = materials.bark.clone();
        [
            (grove.wood, bark, "Деревья двора: стволы", false),
            (
                grove.leaves,
                leaves,
                "Деревья двора: кроны",
                grove.detail == Detail::Near,
            ),
        ]
        .into_iter()
        .map(|(part, material, name, crown)| {
            let mesh = scene.meshes.add(part.mesh);
            let entity = scene
                .commands
                .spawn((
                    Name::new(name),
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(material),
                    Transform::from_translation(tile_origin),
                    // LOD changes replace the entity and its immutable mesh
                    // together. Keep frustum culling, skip the Changed<Mesh3d>
                    // rescan on the first frame of each new grove.
                    part.bounds,
                    NoAutoAabb,
                    Visibility::default(),
                ))
                .id();
            if crown {
                scene.commands.entity(entity).insert(NearCanopy);
            }
            (entity, mesh)
        })
        .collect()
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
        let materials = self
            .grove_materials
            .get_or_insert_with(|| GroveMaterials::create(scene, self.palette));
        let assets = self
            .assets
            .get_or_insert_with(|| SharedMeshes::create(scene));
        sites
            .into_iter()
            .map(|site| {
                let base = tile_origin + Vec3::from_array(site.base_mm.map(mm_to_m));
                let (name, seed) = site.origin.appearance();
                let scale = 0.85 + (seed % 29) as f32 * (0.35 / 28.0);
                let yaw = (seed % 31) as f32 * (std::f32::consts::TAU / 31.0);
                let root = scene
                    .commands
                    .spawn((
                        Name::new(name),
                        site,
                        Transform::from_translation(base)
                            .with_rotation(Quat::from_rotation_y(yaw))
                            .with_scale(Vec3::splat(scale)),
                        Visibility::default(),
                    ))
                    .id();
                let form = &assets.forms[(seed & 1) as usize][site.detail.index()];
                let leaves = &materials.foliage[site.detail.index()];
                for (mesh, material, crown) in [
                    (&form.wood, &materials.bark, false),
                    (&form.leaves, leaves, site.detail == Detail::Near),
                ] {
                    let mut part = scene.commands.spawn((
                        ChildOf(root),
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(material.clone()),
                        Transform::IDENTITY,
                    ));
                    if crown {
                        part.insert(NearCanopy);
                    }
                }
                root
            })
            .collect()
    }
}

impl GroveMaterials {
    fn create(scene: &mut Scene<'_, '_>, palette: canopy::Palette) -> Self {
        let atlas = scene
            .images
            .as_deref_mut()
            .map(|images| images.add(foliage::atlas()));
        Self {
            bark: scene.materials.add(StandardMaterial {
                base_color: Color::srgb(0.25, 0.20, 0.15),
                perceptual_roughness: 0.93,
                ..default()
            }),
            foliage: palette
                .materials(atlas)
                .map(|material| scene.materials.add(material)),
        }
    }
}

impl SharedMeshes {
    fn create(scene: &mut Scene<'_, '_>) -> Self {
        let textured = scene.images.is_some();
        let forms = [0, 1].map(|form| {
            [Detail::Near, Detail::Medium].map(|detail| {
                let (wood, leaves) = geometry::meshes(detail, form, textured);
                DetailMeshes {
                    wood: scene.meshes.add(wood),
                    leaves: scene.meshes.add(leaves),
                }
            })
        });
        Self { forms }
    }
}

fn mm_to_m(mm: i32) -> f32 {
    (f64::from(mm) * 0.001) as f32
}
