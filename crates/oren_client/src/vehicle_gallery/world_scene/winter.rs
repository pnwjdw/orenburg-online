//! Per-car exposure from the server's weather clock, separate from replicated
//! mud/water. Only a few nearby cars need additional render geometry.

mod geometry;
mod material;

use super::{VehicleView, WorldCars};
use crate::{arena_view::FollowCamera, replication::ClientWorld};
use bevy::prelude::*;
use oren_shared::{ClimateFrame, NetId, SIMULATION_HZ, VehicleIgnition, WiperMode};
use std::collections::BTreeMap;

const RANGE_M: f32 = 42.0;
const MAX_VISIBLE: usize = 4;
const LEVELS: f32 = 16.0;

#[derive(Component, Clone, Copy)]
pub(super) struct BodyBounds(pub(super) [Vec3; 2]);

#[derive(Default, Resource)]
struct WinterView {
    cars: BTreeMap<NetId, Coating>,
    materials: material::Palette,
    last_tick: Option<u64>,
}

struct Coating {
    root: Entity,
    cover: Cover,
    shells: geometry::Shells,
}

#[derive(Default, Debug)]
struct Cover {
    snow: f32,
    frost: f32,
    windscreen: f32,
    heat: f32,
}

#[derive(Clone, Copy)]
struct Conditions {
    running: bool,
    speed: f32,
    water: f32,
    wipers: WiperMode,
    washer: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
struct Levels {
    snow: u8,
    frost: u8,
    windscreen: u8,
}

impl Cover {
    fn levels(&self) -> Levels {
        let step = |v: f32| (v * LEVELS).round() as u8;
        Levels {
            snow: step(self.snow),
            frost: step(self.frost),
            windscreen: step(self.windscreen),
        }
    }

    fn advance(&mut self, dt: f32, climate: &ClimateFrame, car: Conditions) {
        let air = climate.air;
        let metal = climate.surfaces.metal;
        let freeze = (-air.temperature_c / 12.0).clamp(0.0, 1.0);
        let thaw = (air.temperature_c / 10.0).clamp(0.0, 1.0);
        let slipstream = (car.speed / 12.0).clamp(0.0, 1.0);
        // A presentation estimate only. A brief starter pulse cannot clear
        // a frozen car, and heat left after parking dissipates gradually.
        let heating = if car.running { 1.0 / 18.0 } else { -1.0 / 70.0 };
        self.heat = (self.heat + dt * heating).clamp(0.0, 1.0);

        let snowfall = if air.temperature_c < 1.0 {
            air.snow
        } else {
            0.0
        };
        let incoming = snowfall * (1.0 - slipstream) * 0.016;
        let melt = thaw * 0.047 + self.heat * 0.024 + slipstream * 0.022 + air.rain * thaw * 0.07;
        self.snow = (self.snow + dt * (incoming - melt)).clamp(0.0, 1.0);

        // Moisture is required. Cold, dry, clear air alone leaves clean panes.
        let humidity = ((climate.atmosphere.humidity - 0.64) / 0.33).clamp(0.0, 1.0);
        let moisture = humidity
            .max(car.water)
            .max(air.rain)
            .max(snowfall)
            .max(metal.film);
        let deposit = freeze * moisture * (1.0 - slipstream) * (1.0 - self.heat) * 0.024;
        let defrost = thaw * 0.085 + self.heat * 0.060;
        self.frost = (self.frost + dt * (deposit - defrost)).clamp(0.0, 1.0);
        let wipe = if car.washer {
            0.25
        } else {
            match car.wipers {
                WiperMode::Off => 0.0,
                WiperMode::Intermittent => 0.03,
                WiperMode::Slow => 0.09,
                WiperMode::Fast => 0.16,
            }
        };
        // Frozen deposits resist dry blades until the glass warms.
        self.windscreen = (self.windscreen
            + dt * (deposit - defrost - wipe * (1.0 - freeze * (1.0 - self.heat))))
            .clamp(0.0, self.frost);
    }
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<WinterView>().add_systems(
        Update,
        present
            .after(super::damage::present_damage)
            .after(crate::arena_view::FollowCameraStep),
    );
}

struct Observation {
    id: NetId,
    root: Entity,
    conditions: Conditions,
    range_squared: f32,
}

fn observations(world: &World, eye: Option<Vec3>) -> Option<(ClimateFrame, Vec<Observation>)> {
    let client = world.resource::<ClientWorld>();
    let snapshot = client.snapshots.latest()?;
    let climate = client.raw_climate_at_tick(snapshot.tick)?;
    if world.resource::<WinterView>().last_tick == Some(climate.time.tick) {
        return None;
    }
    let cars = world.resource::<WorldCars>();
    let mut list = Vec::with_capacity(cars.0.len());
    for (index, car) in snapshot.vehicles.iter().enumerate() {
        let Some(VehicleView::Ready { root, .. }) = cars.0.get(&car.id) else {
            continue;
        };
        let running = snapshot
            .vehicle_instruments
            .filter(|g| usize::from(g.vehicle_index) == index)
            .map_or_else(
                || {
                    snapshot
                        .vehicle_engines
                        .iter()
                        .any(|e| usize::from(e.vehicle_index) == index && e.rpm > 0)
                },
                |g| g.ignition == VehicleIgnition::Running && g.rpm > 0,
            );
        let conditions = Conditions {
            running,
            speed: car.velocity[0].hypot(car.velocity[2]),
            water: f32::from(car.grime[1]) / 255.0,
            wipers: car.cabin.wipers(),
            washer: car.cabin.washer(),
        };
        list.push(Observation {
            id: car.id,
            root: *root,
            conditions,
            range_squared: eye.map_or(f32::INFINITY, |at| {
                at.distance_squared(Vec3::from_array(car.pose.position))
            }),
        });
    }
    list.sort_unstable_by(|a, b| {
        a.range_squared
            .total_cmp(&b.range_squared)
            .then(a.id.cmp(&b.id))
    });
    Some((climate, list))
}

fn present(world: &mut World) {
    if world.resource::<WorldCars>().0.is_empty() {
        let mut view = world.resource_mut::<WinterView>();
        view.cars.clear();
        view.last_tick = None;
        return;
    }
    let eye = world
        .query_filtered::<(&Camera, &Transform), With<FollowCamera>>()
        .iter(world)
        .find_map(|(camera, pose)| camera.is_active.then_some(pose.translation));
    let Some((climate, observed)) = observations(world, eye) else {
        return;
    };
    world.resource_scope(|world, mut view: Mut<WinterView>| {
        let view = &mut *view;
        let tick = climate.time.tick;
        // Never advance once per render frame or catch up minutes of a
        // disconnected client using one newly received weather sample.
        let elapsed = tick.saturating_sub(view.last_tick.replace(tick).unwrap_or(tick));
        let dt = (elapsed as f32 / SIMULATION_HZ as f32).min(1.0);
        view.cars.retain(|id, car| {
            let alive = observed
                .iter()
                .any(|entry| entry.id == *id && entry.root == car.root);
            if !alive {
                car.shells.clear(world)
            }
            alive
        });
        let mut visible = 0;
        for entry in observed {
            let car = view.cars.entry(entry.id).or_insert_with(|| Coating {
                root: entry.root,
                cover: Cover::default(),
                shells: geometry::Shells::default(),
            });
            car.cover.advance(dt, &climate, entry.conditions);
            let levels = car.cover.levels();
            if entry.range_squared > RANGE_M * RANGE_M
                || visible >= MAX_VISIBLE
                || levels == Levels::default()
            {
                car.shells.clear(world);
                continue;
            }
            visible += 1;
            car.shells
                .apply(world, entry.root, tick, levels, &mut view.materials);
        }
    });
}
