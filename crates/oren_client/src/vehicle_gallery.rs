//! Local, nonphysical preview of the verified original vehicle and tuning.
//!
//! The shell owns input capture and Dear ImGui registration. No player/server
//! state, world visibility or ordinary camera is modified by this module.

mod manifest;
mod scene;
mod ui;
mod world_scene;
pub(crate) use world_scene::WorldCars;

use bevy::prelude::*;
use manifest::Catalog;
use oren_vehicles::{LOADOUT_VERSION, Loadout, LoadoutDefinition, PartId, TuningSlot, VehicleId};
use std::path::Path;

type Result<T = ()> = std::result::Result<T, String>;

/// Camera with its own framing and studio exposure.
#[derive(Component)]
pub(crate) struct GalleryCamera;

#[derive(Resource)]
pub(crate) struct Gallery {
    catalog: Catalog,
    loadout: Loadout,
    open: bool,
    request: Option<(TuningSlot, Option<PartId>)>,
    vehicle_request: Option<VehicleId>,
    vehicle_search: String,
    scene: Option<scene::Preview>,
    error: Option<String>,
    azimuth: f32,
    elevation: f32,
    distance: f32,
    paint_rgb: Option<[f32; 3]>,
    paint_edited: bool,
}

impl Gallery {
    /// Load the optional vehicle ID supplied by the gallery command line.
    pub(crate) fn load_vehicle(game_root: &Path, vehicle: Option<&str>) -> Result<Self> {
        let mut catalog = Catalog::load(game_root)?;
        if let Some(id) = vehicle {
            catalog.activate(&VehicleId::new(id).map_err(|e| e.to_string())?)?;
        }
        Self::from_catalog(catalog)
    }

    pub(crate) fn load_interactive(game_root: &Path) -> Result<Self> {
        let mut catalog = Catalog::load(game_root)?;
        catalog.prefer_supplied()?;
        Self::from_catalog(catalog)
    }

    fn from_catalog(catalog: Catalog) -> Result<Self> {
        let loadout = stock_loadout(&catalog)?;
        let (_, distance) = stock_framing(catalog.stock.metadata.bounds);
        Ok(Self {
            catalog,
            loadout,
            open: false,
            request: None,
            vehicle_request: None,
            vehicle_search: String::new(),
            scene: None,
            error: None,
            azimuth: -145.0,
            elevation: 22.0,
            distance,
            paint_rgb: None,
            paint_edited: false,
        })
    }

    pub(crate) fn open(&mut self) {
        if !self.open {
            self.error = None;
        }
        self.open = true;
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.request = None;
        self.vehicle_request = None;
        self.paint_rgb = None;
        self.paint_edited = false;
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.request.is_some()
            || self.vehicle_request.is_some()
            || self
                .scene
                .as_ref()
                .is_none_or(|scene| scene.pending.is_some() || scene.stock.is_none())
    }

    /// A new stock model is loaded hidden and becomes selected only on commit.
    pub(crate) fn select_vehicle(&mut self, id: &VehicleId) -> Result {
        if !self.open || self.is_busy() {
            return Err("Сейчас нельзя сменить автомобиль витрины".into());
        }
        if !self.catalog.contains(id) {
            return Err("Автомобиля нет в каталоге".into());
        }
        if id != self.loadout.vehicle() {
            self.vehicle_request = Some(id.clone());
        }
        Ok(())
    }

    /// Atomic requested selection. Accepted Loadout changes only after actual
    /// replacement scene readiness/validation; failed assets keep the old mesh.
    pub(crate) fn select(&mut self, slot: TuningSlot, part: Option<PartId>) -> Result {
        if !self.open || self.is_busy() {
            return Err("Витрина ещё не готова к смене детали".into());
        }
        let mut candidate = self.loadout.clone();
        if let Some(id) = &part {
            let definition = self
                .catalog
                .definitions
                .part(id)
                .ok_or("Нет такой детали")?;
            if definition.slot != slot {
                return Err("Деталь относится к другому слоту".into());
            }
            candidate
                .install(id, &self.catalog.definitions)
                .map_err(|e| e.to_string())?;
        } else {
            candidate.remove(slot);
        }
        if candidate != self.loadout {
            self.request = Some((slot, part));
        }
        Ok(())
    }
}

const SMALL_STUDIO_TARGET: Vec3 = Vec3::new(0.0, 0.72, 0.0);

fn stock_framing(bounds: [[f32; 3]; 2]) -> (Vec3, f32) {
    let low = Vec3::from_array(bounds[0]);
    let high = Vec3::from_array(bounds[1]);
    let extent = high - low;
    if extent.max_element() <= 6.0 && extent.y <= 3.0 {
        (SMALL_STUDIO_TARGET, 7.5)
    } else {
        // The studio has a 42° vertical field of view. Use the bounding sphere
        // with a 2° inset so a wide implement fits at both quarter angles.
        (
            (low + high) * 0.5,
            extent.length() * 0.5 / 19_f32.to_radians().sin(),
        )
    }
}

fn stock_loadout(catalog: &manifest::Entry) -> Result<Loadout> {
    Loadout::new(
        LoadoutDefinition {
            version: LOADOUT_VERSION,
            vehicle: catalog.index.vehicle.id.clone(),
            installed: Vec::new(),
        },
        &catalog.definitions,
    )
    .map_err(|e| e.to_string())
}

/// Call once after the normal render/asset plugins. UI stays in the shell's
/// existing primary ImGui pass; its modal input policy should use `is_open()`.
pub(crate) fn install(app: &mut App, gallery: Gallery) {
    app.insert_resource(gallery);
    scene::install(app);
    world_scene::install(app);
}
