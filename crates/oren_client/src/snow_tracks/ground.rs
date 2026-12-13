//! A small XZ index of the actual Near draw meshes. The network surface scene
//! only contains bodies. City terrain is streamed separately on this client.
use crate::map_view::{self, StartupSurface};
use bevy::{
    mesh::{Indices, VertexAttributeValues},
    prelude::*,
};
use oren_mapgen::{chunks::ChunkId, material::MapMaterial, streaming::Level};
use oren_shared::ClimateSurfaces;
use std::collections::VecDeque;

const TILE: f32 = 256.;
const ROW: usize = 32;
const CACHE: usize = 6;
const MAX_FACES: usize = 32_768;
const MAX_REFERENCES: usize = 131_072;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layer {
    Ground,
    Road,
    Paving,
    Rail,
    Water,
}

impl Layer {
    pub(super) fn snow(self, climate: ClimateSurfaces) -> f32 {
        match self {
            Self::Ground => climate.ground.snow,
            Self::Road => climate.asphalt.snow,
            Self::Paving => climate.paving.snow,
            Self::Rail => climate.metal.snow,
            Self::Water => 0.,
        }
    }

    fn from_mesh(world: &World, entity: Entity) -> Option<Self> {
        match world.get::<StartupSurface>(entity)? {
            StartupSurface::Ground => Some(Self::Ground),
            StartupSurface::Road => Some(Self::Road),
            StartupSurface::Other => {
                let actual = &world.get::<MeshMaterial3d<StandardMaterial>>(entity)?.0;
                [
                    (MapMaterial::Sidewalk, Self::Paving),
                    (MapMaterial::Water, Self::Water),
                    (MapMaterial::Rail, Self::Rail),
                ]
                .into_iter()
                .find_map(|(kind, layer)| {
                    (map_view::registered_surface(world, kind) == Some(actual)).then_some(layer)
                })
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Hit {
    pub point: Vec3,
    pub normal: Vec3,
    pub layer: Layer,
    pub owner: Entity,
}

pub(super) struct Face {
    a: Vec3,
    ab: Vec2,
    ac: Vec2,
    pub normal: Vec3,
    layer: Layer,
}
impl Face {
    pub(super) fn new([a, b, c]: [Vec3; 3], layer: Layer) -> Option<Self> {
        let normal = (b - a).cross(c - a).try_normalize()?;
        if normal.y < 0.5 {
            return None;
        }
        Some(Self {
            a,
            ab: (b - a).xz(),
            ac: (c - a).xz(),
            normal,
            layer,
        })
    }
    pub(super) fn height(&self, p: Vec3) -> Option<f32> {
        let d = p.xz() - self.a.xz();
        let denominator = self.ab.perp_dot(self.ac);
        let u = d.perp_dot(self.ac) / denominator;
        let v = self.ab.perp_dot(d) / denominator;
        (u >= -0.00001 && v >= -0.00001 && u + v <= 1.00001)
            .then(|| self.a.y - self.normal.xz().dot(d) / self.normal.y)
    }
}

fn bucket(value: f32) -> usize {
    ((value * (ROW as f32 / TILE)) as usize).min(ROW - 1)
}

struct GroundTile {
    id: ChunkId,
    owner: Entity,
    base: Vec3,
    faces: Vec<Face>,
    lookup: Vec<Vec<usize>>,
}

impl GroundTile {
    fn build(world: &World, id: ChunkId) -> Option<Self> {
        let (Level::Near, parts) = map_view::flight_tile(world, id)? else {
            return None;
        };
        let base = Vec3::new(id.x as f32 * TILE, 0., id.z as f32 * TILE);
        let mut tile = Self {
            id,
            owner: *parts.first()?,
            base,
            faces: Vec::new(),
            lookup: vec![Vec::new(); ROW * ROW],
        };
        let meshes = world.get_resource::<Assets<Mesh>>()?;
        let mut references = 0;
        for entity in parts {
            let Some(layer) = Layer::from_mesh(world, entity) else {
                continue;
            };
            let mesh = meshes.get(&world.get::<Mesh3d>(entity)?.0)?;
            let transform = world.get::<GlobalTransform>(entity)?;
            let Some(VertexAttributeValues::Float32x3(vertices)) =
                mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                return None;
            };
            let Some(Indices::U32(ids)) = mesh.indices() else {
                return None;
            };
            // Draw batches are translated from tile-local coordinates. Keep
            // those coordinates local so millimetres survive at the coast.
            if transform.translation().distance(base) > 0.01 {
                return None;
            }
            for tri in ids.as_chunks::<3>().0 {
                let [a, b, c] = tri.map(|i| i as usize);
                let v =
                    [*vertices.get(a)?, *vertices.get(b)?, *vertices.get(c)?].map(Vec3::from_array);
                let Some(face) = Face::new(v, layer) else {
                    continue;
                };
                let low = v[0].min(v[1]).min(v[2]);
                let high = v[0].max(v[1]).max(v[2]);
                let index = tile.faces.len();
                if index >= MAX_FACES {
                    return None;
                }
                for z in bucket(low.z)..=bucket(high.z) {
                    for x in bucket(low.x)..=bucket(high.x) {
                        if references >= MAX_REFERENCES {
                            return None;
                        }
                        tile.lookup[z * ROW + x].push(index);
                        references += 1;
                    }
                }
                tile.faces.push(face);
            }
        }
        (!tile.faces.is_empty()).then_some(tile)
    }

    fn surface(&self, point: Vec3) -> Option<Hit> {
        let local = point - self.base;
        let indices = &self.lookup[bucket(local.z) * ROW + bucket(local.x)];
        indices
            .iter()
            .filter_map(|&i| {
                let face = &self.faces[i];
                let y = face.height(local)?;
                // Ignore a bridge overhead, but never accept ground behind a
                // raised kerb, a water surface, or a more recent road finish.
                ((point.y - 0.18..=point.y + 0.25).contains(&y)).then_some(Hit {
                    point: point.with_y(y),
                    normal: face.normal,
                    layer: face.layer,
                    owner: self.owner,
                })
            })
            .max_by(|a, b| a.point.y.total_cmp(&b.point.y))
    }
}

#[derive(Default)]
pub(super) struct Ground(VecDeque<GroundTile>);
impl Ground {
    // Terrain has no replicated cuboid ID. Only a nearby walkable triangle on
    // the currently displayed tile can resolve the grounded capsule's floor.
    pub(super) fn under_capsule(
        &mut self,
        world: &World,
        centre: Vec3,
        height: f32,
    ) -> Option<Hit> {
        if !height.is_finite() || height <= 0. {
            return None;
        }
        let bottom = centre - Vec3::Y * (height * 0.5);
        let hit = self.at(world, bottom)?;
        (hit.layer != Layer::Water
            && hit.normal.y >= std::f32::consts::FRAC_1_SQRT_2
            && (hit.point - bottom).dot(hit.normal).abs() <= 0.085)
            .then_some(hit)
    }

    pub(super) fn at(&mut self, world: &World, point: Vec3) -> Option<Hit> {
        if !point.is_finite() {
            return None;
        }
        let id = ChunkId {
            x: (point.x / TILE).floor() as i32,
            z: (point.z / TILE).floor() as i32,
        };
        if let Some(tile) = self
            .0
            .iter()
            .find(|t| t.id == id && world.get::<Mesh3d>(t.owner).is_some())
        {
            return tile.surface(point);
        }
        let tile = GroundTile::build(world, id)?;
        if self.0.len() == CACHE {
            self.0.pop_front();
        }
        self.0.push_back(tile);
        self.0.back()?.surface(point)
    }
}
