//! Condensation from a running combustion engine. The outlet belongs to the
//! verified GLB. Once emitted, the cloud moves independently of its parent.

mod batch;

use super::{VehicleView, WorldCars, manifest::Model};
use crate::{arena_view::FollowCamera, replication::ClientWorld};
use bevy::{ecs::system::SystemParam, prelude::*};
use oren_audio::{EngineCatalog, EngineSound};
use oren_shared::{ClimateAir, VehicleEngineSample, VehicleIgnition, VehicleInstruments};
use std::sync::OnceLock;

const ENGINES: &str = include_str!("../../../../../data/vehicles/stock-engine-audio.ron");
const IMPORTED: &str = include_str!("exhaust/outlets.ron");
type Outlets = Vec<(&'static str, &'static str, [f32; 3])>;
const RANGE_M: f32 = 38.0;
const LIFE: f32 = 0.8;
const CAPACITY: usize = 32;

#[derive(Component)]
pub(super) struct Tailpipe {
    outlet: Vec3,
    direction: Vec3,
    next_tick: u64,
}

fn imported(id: &str, digest: &str) -> Option<Vec3> {
    static TABLE: OnceLock<Outlets> = OnceLock::new();
    let rows = TABLE.get_or_init(|| {
        ron::from_str(IMPORTED).unwrap_or_else(|error| {
            warn!("Не удалось прочитать точки выхлопа: {error}");
            Vec::new()
        })
    });
    let index = rows.binary_search_by(|row| row.0.cmp(id)).ok()?;
    let (_, sha, point) = rows[index];
    (digest == sha).then(|| Vec3::from_array(point))
}

pub(super) fn bind(id: &str, model: &Model) -> Option<Tailpipe> {
    // Sound playback is optional. Read the same SHA-bound propulsion roster
    // even when the audio device is disabled.
    static CATALOG: OnceLock<Option<EngineCatalog>> = OnceLock::new();
    let catalog = CATALOG
        .get_or_init(|| {
            EngineCatalog::from_ron(ENGINES)
                .map_err(|error| {
                    warn!("Нет профилей двигателей для выхлопа: {error}");
                })
                .ok()
        })
        .as_ref()?;
    if !matches!(
        catalog.sound(id, &model.sha256),
        Some(EngineSound::Combustion { .. })
    ) {
        return None;
    }
    // Never use mount_exhaust or exhaust_pipe: these are tuning slots, and
    // the Cargo van actually uses this slot for its interior.
    let outlet = model
        .hardpoints
        .iter()
        .find(|p| p.name == "exhaust")
        .map(|p| Vec3::from_array(p.position))
        .or_else(|| imported(id, &model.sha256))?;
    let [low, high] = model.bounds.map(Vec3::from_array);
    if !outlet.is_finite()
        || outlet.y <= 0.0
        || !outlet.cmpge(low - Vec3::splat(0.25)).all()
        || !outlet.cmple(high + Vec3::splat(0.25)).all()
    {
        return None;
    }
    // The exported point has a position only. Prefer a vertical stack high
    // on a vehicle, otherwise discharge towards the nearer side or rear.
    let side = (outlet.x - low.x).min(high.x - outlet.x);
    let direction = if outlet.y > high.y * 0.75 {
        Vec3::Y
    } else if side < high.z - outlet.z && outlet.x.abs() > 0.1 {
        Vec3::X * outlet.x.signum()
    } else {
        Vec3::Z
    };
    Some(Tailpipe {
        outlet,
        direction,
        next_tick: 0,
    })
}

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct ExhaustStep;

pub(super) fn install(app: &mut App) {
    app.add_systems(Startup, batch::spawn).add_systems(
        Update,
        draw.in_set(ExhaustStep)
            .after(super::sync_world_cars)
            .after(crate::arena_view::FollowCameraStep),
    );
}

fn cold_running(
    temperature: f32,
    engine: VehicleEngineSample,
    gauges: Option<VehicleInstruments>,
) -> bool {
    temperature < 0.0
        && engine.rpm > 0
        && gauges.is_none_or(|g| {
            g.vehicle_index != engine.vehicle_index
                || (g.ignition == VehicleIgnition::Running && g.rpm > 0)
        })
}

struct Puff {
    origin: Vec3,
    velocity: Vec3,
    wind: Vec3,
    age: f32,
    density: f32,
}

impl Puff {
    fn centre(&self) -> Vec3 {
        let t = self.age;
        // A short jet loses its momentum to the surrounding air. Buoyancy
        // and wind take over as the water vapour expands and disperses.
        let carried = (1.0 - (-4.2 * t).exp()) / 4.2;
        self.origin + self.velocity * carried + self.wind * (t - carried) + Vec3::Y * (0.85 * t * t)
    }
}

impl Tailpipe {
    fn emit(
        &mut self,
        tick: u64,
        transform: &Transform,
        motion: Vec3,
        air: ClimateAir,
        engine: VehicleEngineSample,
    ) -> Option<Puff> {
        if tick < self.next_tick {
            return None;
        }
        let power = (f32::from(engine.load) / 255.0 * 0.45 + f32::from(engine.rpm) / 6300.0 * 0.55)
            .min(1.0);
        self.next_tick = tick.saturating_add(10 - (4.0 * power).round() as u64);
        let [wx, wz] = air.wind_xz_mps;
        let jet = transform.rotation * self.direction;
        Some(Puff {
            origin: transform.transform_point(self.outlet),
            velocity: motion + jet * (2.9 + 1.8 * power) + Vec3::Y * 0.3,
            wind: Vec3::new(wx, 0.0, wz) * 0.45,
            age: 0.0,
            density: (-air.temperature_c / 18.0).clamp(0.0, 1.0) * (0.39 + 0.16 * power),
        })
    }
}

type GameCamera<'w, 's> = Query<
    'w,
    's,
    (&'static Camera, &'static Transform),
    (With<FollowCamera>, Without<batch::Cloud>),
>;
type Pipes<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        &'static Visibility,
        &'static mut Tailpipe,
    ),
    Without<batch::Cloud>,
>;

#[derive(SystemParam)]
struct Sources<'w, 's> {
    game: Res<'w, ClientWorld>,
    cars: Res<'w, WorldCars>,
    camera: GameCamera<'w, 's>,
    pipes: Pipes<'w, 's>,
}

impl Sources<'_, '_> {
    fn release(&mut self, eye: Vec3, cloud: &mut batch::Cloud) {
        let Some(world) = self.game.snapshots.latest() else {
            return;
        };
        let Some(climate) = self.game.raw_climate_at_tick(world.tick) else {
            return;
        };
        // The server already bounds this list to eight running engines.
        // Match visual models by persistent ID, never by snapshot index.
        for &engine in &world.vehicle_engines {
            if cloud.puffs.len() >= CAPACITY {
                break;
            }
            if !cold_running(climate.air.temperature_c, engine, world.vehicle_instruments) {
                continue;
            }
            let Some(car) = world.vehicles.get(usize::from(engine.vehicle_index)) else {
                continue;
            };
            let Some(VehicleView::Ready { root, .. }) = self.cars.0.get(&car.id) else {
                continue;
            };
            let Ok((pose, visibility, mut pipe)) = self.pipes.get_mut(*root) else {
                continue;
            };
            if *visibility != Visibility::Hidden
                && pose.translation.distance_squared(eye) <= RANGE_M * RANGE_M
                && let Some(puff) = pipe.emit(
                    world.tick,
                    pose,
                    Vec3::from_array(car.velocity),
                    climate.air,
                    engine,
                )
            {
                cloud.puffs.push(puff);
            }
        }
    }
}

fn draw(
    mut source: Sources,
    time: Res<Time>,
    mut batch: batch::Drawing,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    let Ok((handle, mut cloud, mut transform, mut visibility)) = batch.single_mut() else {
        return;
    };
    if source.cars.0.is_empty() && cloud.puffs.is_empty() {
        return;
    }
    let Some((_, camera)) = source.camera.single().ok().filter(|(cam, _)| {
        cam.is_active && source.game.identity.is_some() && source.game.disconnected.is_none()
    }) else {
        cloud.puffs.clear();
        visibility.set_if_neq(Visibility::Hidden);
        return;
    };
    let camera = *camera;
    cloud.puffs.retain_mut(|puff| {
        puff.age += time.delta_secs();
        puff.age < LIFE
    });
    source.release(camera.translation, &mut cloud);
    if cloud.puffs.is_empty() {
        visibility.set_if_neq(Visibility::Hidden);
        return;
    }
    let visible = meshes
        .get_mut(&handle.0)
        .is_some_and(|mesh| batch::write(mesh.into_inner(), &camera, &cloud.puffs));
    transform.set_if_neq(Transform::from_translation(camera.translation));
    visibility.set_if_neq(if visible {
        Visibility::Visible
    } else {
        Visibility::Hidden
    });
}
