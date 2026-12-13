use super::surface_material;
use crate::surface_textures::{SurfaceTextures, paving_texture};
use bevy::prelude::*;
use oren_mapgen::material::{MapMaterial, PAVING_STONES_ROAD};
use oren_shared::{ClimateSurfaceLayers, ClimateSurfaces};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct MapSurfaceMaterials {
    handles: BTreeMap<u16, Handle<StandardMaterial>>,
    panel_wall: Option<Handle<StandardMaterial>>,
    finish: MapFinish,
}

impl MapSurfaceMaterials {
    pub(super) fn registered_chunk(&self, kind: MapMaterial) -> Option<&Handle<StandardMaterial>> {
        self.handles.get(&(kind as u16))
    }

    pub(super) fn for_chunk(
        &mut self,
        kind: MapMaterial,
        ground_albedo: Option<&Handle<Image>>,
        materials: &mut Assets<StandardMaterial>,
    ) -> Handle<StandardMaterial> {
        let finish = self.finish.for_kind(kind);
        self.handles
            .entry(kind as u16)
            .or_insert_with(|| {
                let mut material = finish.material(kind);
                if matches!(
                    kind,
                    MapMaterial::Road | MapMaterial::Sidewalk | MapMaterial::Green
                ) {
                    material.base_color_texture = ground_albedo.cloned();
                }
                materials.add(material)
            })
            .clone()
    }

    pub(super) fn for_pavers(
        &mut self,
        images: Option<&mut Assets<Image>>,
        materials: &mut Assets<StandardMaterial>,
    ) -> Handle<StandardMaterial> {
        let road_weather = self.finish.asphalt;
        self.handles
            .entry(PAVING_STONES_ROAD)
            .or_insert_with(|| {
                let mut material = road_weather.material(MapMaterial::Sidewalk);
                material.base_color_texture = images.map(|images| images.add(paving_texture()));
                materials.add(material)
            })
            .clone()
    }

    pub(super) fn for_panel_wall(
        &mut self,
        textures: Option<&SurfaceTextures>,
        materials: &mut Assets<StandardMaterial>,
    ) -> Handle<StandardMaterial> {
        let Some(textures) = textures else {
            return self.for_chunk(MapMaterial::BuildingWall, None, materials);
        };
        self.panel_wall
            .get_or_insert_with(|| {
                materials.add(StandardMaterial {
                    base_color_texture: Some(textures.panel_albedo().clone()),
                    perceptual_roughness: 0.89,
                    reflectance: 0.35,
                    ..default()
                })
            })
            .clone()
    }

    pub(super) fn ground_finish(&self) -> Finish {
        self.finish.ground
    }

    pub(super) fn update(
        &mut self,
        layers: ClimateSurfaces,
        materials: &mut Assets<StandardMaterial>,
    ) {
        let next = MapFinish::from(layers);
        if next == self.finish {
            return;
        }
        let ordinary = [
            MapMaterial::Road,
            MapMaterial::Sidewalk,
            MapMaterial::Terrain,
            MapMaterial::Green,
            MapMaterial::Rail,
            MapMaterial::BuildingRoof,
        ];
        let paved_road = (PAVING_STONES_ROAD, MapMaterial::Sidewalk, MapMaterial::Road);
        for (id, base, climate) in ordinary
            .into_iter()
            .map(|kind| (kind as u16, kind, kind))
            .chain([paved_road])
        {
            let before = self.finish.for_kind(climate);
            let after = next.for_kind(climate);
            if before != after
                && let Some(handle) = self.handles.get(&id)
                && let Some(mut material) = materials.get_mut(handle)
            {
                let next = after.material(base);
                material.base_color = next.base_color;
                material.perceptual_roughness = next.perceptual_roughness;
                material.reflectance = next.reflectance;
            }
        }
        self.finish = next;
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct MapFinish {
    asphalt: Finish,
    paving: Finish,
    ground: Finish,
    metal: Finish,
}

impl From<ClimateSurfaces> for MapFinish {
    fn from(layers: ClimateSurfaces) -> Self {
        Self {
            asphalt: layers.asphalt.into(),
            paving: layers.paving.into(),
            ground: layers.ground.into(),
            metal: layers.metal.into(),
        }
    }
}

impl MapFinish {
    fn for_kind(self, kind: MapMaterial) -> Finish {
        match kind {
            MapMaterial::Road => self.asphalt,
            MapMaterial::Sidewalk => self.paving,
            MapMaterial::Terrain | MapMaterial::Green | MapMaterial::BuildingRoof => self.ground,
            MapMaterial::Rail => self.metal,
            _ => Finish::default(),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Finish {
    film: u8,
    snow: u8,
    ice: u8,
}

impl From<ClimateSurfaceLayers> for Finish {
    fn from(layers: ClimateSurfaceLayers) -> Self {
        // Quantize changes below one display step before touching render assets.
        let unit_byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self {
            film: unit_byte(layers.film),
            snow: unit_byte(layers.snow),
            ice: unit_byte(layers.ice),
        }
    }
}

impl Finish {
    /// Liquid film multiplies all linear channels equally. Keep a dry
    /// texture in memory until a frozen covering changes the palette.
    pub(super) fn liquid_only(self) -> bool {
        self.ice == 0 && self.snow == 0
    }

    pub(super) fn material(self, kind: MapMaterial) -> StandardMaterial {
        let mut material = surface_material(kind);
        if self == Self::default() {
            return material;
        }
        let snow = f32::from(self.snow) / 255.0;
        let film = f32::from(self.film) / 255.0;
        let ice = f32::from(self.ice) / 255.0;
        let mix = |base: f32, cover: f32| base * (1.0 - snow) + cover * snow;
        material.base_color = Color::from(self.tinted_ground(material.base_color.to_linear(), 1.0));
        material.perceptual_roughness = mix(
            material.perceptual_roughness - (0.56 * film).max(0.70 * ice),
            0.94,
        );
        material.reflectance = mix(material.reflectance + 0.12 * film.max(ice), 0.50);
        material
    }

    pub(super) fn tinted_ground(self, base: LinearRgba, shade: f32) -> LinearRgba {
        let snow = f32::from(self.snow) / 255.0;
        let film = f32::from(self.film) / 255.0;
        let ice = f32::from(self.ice) / 255.0;
        // Water darkens the surface, while snow covers the ground texture.
        let darkening = 1.0 - 0.48 * film.max(ice * 0.38);
        let tint =
            |channel: f32, cover: f32| channel * shade * darkening * (1.0 - snow) + cover * snow;
        LinearRgba::rgb(
            tint(base.red, 0.62),
            tint(base.green, 0.67),
            tint(base.blue, 0.72),
        )
    }
}
