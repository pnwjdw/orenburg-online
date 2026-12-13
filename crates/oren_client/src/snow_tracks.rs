//! Snow impressions from the current presentation frame. No synthetic steps
//! or trails extrapolated across a lost contact, teleport or unloaded tile.
mod draw;

pub(crate) mod footsteps;
mod ground;
mod shoes;

use crate::{
    arena_view::FollowCamera,
    replication::{ClientWorld, VehicleFrame},
    sky_view::SkySurfaceClimate,
};
use bevy::prelude::*;
use ground::{Ground, Hit, Layer};
use oren_characters::view::{CharacterSeatFrame, CharacterViewFrame, CharacterVisual, FootPlant};
use oren_shared::{ClimateSurfaces, NetId, VehicleSnapshot};
use oren_vehicles::{StockChassis, StockChassisCatalog};
use std::collections::{BTreeMap, VecDeque};

const LIMIT: usize = 768;
const LIFETIME: f32 = 55.;
const MAX_SOURCES: usize = 12;
const RADIUS: f32 = 48.;
const COVER: f32 = 1. / 255.;
const CHASSIS: &str = include_str!("../../../data/vehicles/stock-chassis.ron");

pub(crate) fn install(app: &mut App) {
    let stock = StockChassisCatalog::from_ron(CHASSIS)
        .map_err(|error| {
            tracing::warn!(%error,"Недоступна геометрия шин для следов в снегу");
        })
        .ok();
    app.insert_resource(Tracks { stock, ..default() })
        .add_systems(PostUpdate, update.after(TransformSystems::Propagate));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pattern {
    Left,
    Right,
    Tire,
}

struct Mark {
    pattern: Pattern,
    time: f64,
    normal: Vec3,
    layer: Layer,
    snow: f32,
    owner: Entity,
    quad: [Vec3; 4],
}

fn opacity(snow: f32, age: f32) -> f32 {
    let remaining = ((LIFETIME - age) / (LIFETIME * 0.65)).clamp(0., 1.);
    remaining * remaining * (3. - 2. * remaining) * snow.clamp(0., 1.).sqrt()
}

#[derive(Default)]
struct Stance {
    down: bool,
    last: Option<Vec3>,
}
impl Stance {
    fn release(&mut self) {
        self.down = false;
    }
    fn accept(&mut self, point: Vec3) -> bool {
        if self.down {
            return false;
        }
        self.down = true;
        if self
            .last
            .is_some_and(|p| point.distance_squared(p) < 0.035 * 0.035)
        {
            return false;
        }
        self.last = Some(point);
        true
    }
}

struct Walker {
    shoes: shoes::Shoes,
    stance: [Stance; 2],
}

#[derive(Default)]
struct Trail {
    anchor: Option<Hit>,
    observed: f64,
}

impl Trail {
    fn segment(&mut self, hit: Hit, now: f64) -> Option<(Vec3, Vec3)> {
        let before = self.anchor.replace(hit);
        let time = std::mem::replace(&mut self.observed, now);
        let last = before?;
        let length = hit.point.distance(last.point);
        if now - time > 0.15
            || length > 3.5
            || hit.layer != last.layer
            || last.normal.dot(hit.normal) < 0.96
        {
            return None;
        }
        if length < 0.145 {
            self.anchor = before;
            return None;
        }
        Some((last.point, hit.point))
    }
}

fn wheel_touch(hit: Hit, tire_bottom: Vec3) -> Option<Hit> {
    let gap = (tire_bottom - hit.point).dot(hit.normal);
    (hit.normal.y >= std::f32::consts::FRAC_1_SQRT_2 && (-0.045..=0.028).contains(&gap))
        .then_some(hit)
}

/// The solver encodes air, steep faces and rejected bodies as maximum
/// extension. The ordinary and tandem mounts share the same stock stroke.
fn unloaded_lift(body: &StockChassis) -> Option<f32> {
    let chassis = oren_sim::vehicle_chassis::ChassisConfig::from_stock_geometry(
        &body.handling,
        body.wheel_centres.map(Vec3::from_array),
        body.body_bounds.map(Vec3::from_array),
    )
    .ok()?;
    let loaded = chassis.mounts_m[0][1] - body.wheel_centres[0][1];
    Some(loaded - chassis.spring.maximum_length_m as f32)
}

#[derive(Resource, Default)]
struct Tracks {
    stock: Option<StockChassisCatalog>,
    walkers: BTreeMap<NetId, Walker>,
    tires: BTreeMap<NetId, [Trail; 8]>,
    ground: Ground,
    marks: VecDeque<Mark>,
    batch: Option<draw::Batch>,
    last_sample: f64,
    last_draw: f64,
}

fn update(world: &mut World) {
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    let climate = world.resource::<SkySurfaceClimate>().layers;
    let active = [
        climate.asphalt,
        climate.paving,
        climate.ground,
        climate.metal,
    ]
    .iter()
    .any(|layer| layer.snow >= COVER)
        && world
            .get_resource::<ClientWorld>()
            .is_some_and(|client| client.disconnected.is_none() && client.identity.is_some());
    if !active
        && world.resource::<Tracks>().marks.is_empty()
        && world.resource::<Tracks>().last_sample == 0.
    {
        return;
    }
    world.resource_scope(|world, mut tracks: Mut<Tracks>| {
        let tracks = &mut *tracks;
        if !active {
            tracks.walkers.clear();
            tracks.tires.clear();
            tracks.ground = Ground::default();
            tracks.marks.clear();
            tracks.last_sample = 0.;
            draw::Batch::show(world, &mut tracks.batch, &tracks.marks, now, climate);
            return;
        }
        if now - tracks.last_sample < 1. / 45. {
            return;
        }
        tracks.last_sample = now;
        let Ok(camera) = world
            .query_filtered::<&GlobalTransform, With<FollowCamera>>()
            .single(world)
            .map(GlobalTransform::translation)
        else {
            return;
        };
        let count = tracks.marks.len();
        tracks.marks.retain(|mark| {
            now - mark.time < f64::from(LIFETIME)
                && mark.layer.snow(climate) >= COVER
                && world.get::<Mesh3d>(mark.owner).is_some()
        });
        let changed = count != tracks.marks.len();
        let mut frame = Frame {
            world,
            now,
            climate,
            ground: &mut tracks.ground,
            marks: &mut tracks.marks,
            changed,
        };
        walkers(&mut frame, &mut tracks.walkers, camera);
        if let Some(stock) = &tracks.stock {
            vehicles(&mut frame, stock, &mut tracks.tires, camera);
        }
        if frame.changed || (!frame.marks.is_empty() && now - tracks.last_draw > 0.12) {
            tracks.last_draw = now;
            draw::Batch::show(world, &mut tracks.batch, &tracks.marks, now, climate);
        }
    });
}

struct Frame<'a> {
    world: &'a mut World,
    now: f64,
    climate: ClimateSurfaces,
    ground: &'a mut Ground,
    marks: &'a mut VecDeque<Mark>,
    changed: bool,
}

impl Frame<'_> {
    fn impress(&mut self, hit: Hit, pattern: Pattern, along: Vec3, across: Vec3) {
        let snow = hit.layer.snow(self.climate);
        if snow < COVER {
            return;
        }
        let mut quad = [Vec3::ZERO; 4];
        for (corner, delta) in quad.iter_mut().zip([
            -along - across,
            -along + across,
            along - across,
            along + across,
        ]) {
            let target = hit.point + delta;
            let Some(actual) = self.ground.at(self.world, target) else {
                return;
            };
            if actual.layer != hit.layer
                || actual.normal.dot(hit.normal) < 0.97
                || (actual.point - hit.point).dot(hit.normal).abs() > 0.008
            {
                return;
            }
            // Offset only enough to avoid coplanar depth fighting.
            *corner = actual.point + actual.normal * 0.003;
        }
        if self.marks.len() == LIMIT {
            self.marks.pop_front();
        }
        self.marks.push_back(Mark {
            pattern,
            time: self.now,
            normal: hit.normal,
            layer: hit.layer,
            snow,
            owner: hit.owner,
            quad,
        });
        self.changed = true;
    }
}

fn tangent(vector: Vec3, normal: Vec3) -> Option<Vec3> {
    (vector - normal * normal.dot(vector)).try_normalize()
}

fn walkers(frame: &mut Frame<'_>, walkers: &mut BTreeMap<NetId, Walker>, camera: Vec3) {
    let mut visuals = frame
        .world
        .query::<(&CharacterVisual, Option<&FootPlant>)>();
    let actors = frame.world.resource::<CharacterViewFrame>();
    let seats = frame.world.resource::<CharacterSeatFrame>();
    let mut samples = Vec::new();
    for (visual, plant) in visuals.iter(frame.world) {
        let id = visual.id();
        let Some(model) = visual.active_model() else {
            continue;
        };
        let Some(actor) = actors.0.iter().find(|p| p.identity.entity == id) else {
            continue;
        };
        if !actor.grounded
            || actor.water.is_some()
            || actor.health <= 0.
            || seats.0.contains_key(&id)
            || actor.ground_support.is_some_and(|s| s.surface.is_some())
            || frame
                .world
                .resource::<ClientWorld>()
                .objects
                .iter()
                .any(|o| o.occupied_by(id.get()))
            || Vec3::from_array(actor.position).distance_squared(camera) > RADIUS * RADIUS
        {
            continue;
        }
        let Some(hit) = frame.ground.under_capsule(
            frame.world,
            Vec3::from_array(actor.position),
            actor.capsule_height,
        ) else {
            continue;
        };
        let up = hit.normal;
        let Some(axis) = tangent(Quat::from_rotation_y(actor.body_yaw) * Vec3::NEG_Z, up) else {
            continue;
        };
        let anchor = hit.point;
        let phase = plant.map(|feet| {
            feet.contacts()
                .map(|foot| foot.source_weight > 0.42 && !foot.reach_limited)
        });
        samples.push((id, model, up, axis, anchor, phase));
        if samples.len() >= MAX_SOURCES {
            break;
        }
    }
    walkers.retain(|id, _| samples.iter().any(|sample| sample.0 == *id));
    for (id, model, up, axis, anchor, phase) in samples {
        if walkers
            .get(&id)
            .is_none_or(|w| !w.shoes.current(frame.world, model, frame.now))
        {
            walkers.insert(
                id,
                Walker {
                    shoes: shoes::Shoes::load(frame.world, model, frame.now),
                    stance: default(),
                },
            );
        }
        let Some(walker) = walkers.get_mut(&id) else {
            continue;
        };
        let feet = walker.shoes.measure(frame.world, axis, up);
        for (side, (sole, stance)) in feet.into_iter().zip(&mut walker.stance).enumerate() {
            let contact = sole
                .filter(|p| {
                    phase.is_none_or(|planted| planted[side])
                        && p.distance_squared(anchor) < 1.5
                        && (*p - anchor).dot(up).abs() < 0.085
                })
                .and_then(|p| {
                    frame.ground.at(frame.world, p).filter(|hit| {
                        hit.layer.snow(frame.climate) >= COVER
                            && hit.normal.dot(up) > 0.92
                            && (p - hit.point).dot(hit.normal).abs() <= 0.035
                    })
                });
            let Some(hit) = contact else {
                stance.release();
                continue;
            };
            if stance.accept(hit.point)
                && let Some(direction) = tangent(axis, hit.normal)
            {
                let pattern = if side == 0 {
                    Pattern::Left
                } else {
                    Pattern::Right
                };
                frame.impress(
                    hit,
                    pattern,
                    direction * 0.146,
                    direction.cross(hit.normal) * 0.064,
                );
            }
        }
    }
}

fn vehicles(
    frame: &mut Frame<'_>,
    stock: &StockChassisCatalog,
    tires: &mut BTreeMap<NetId, [Trail; 8]>,
    camera: Vec3,
) {
    let nearby: Vec<_> = frame
        .world
        .resource::<VehicleFrame>()
        .0
        .iter()
        .filter(|car| {
            Vec3::from_array(car.pose.position).distance_squared(camera) <= RADIUS * RADIUS
        })
        .take(MAX_SOURCES)
        .cloned()
        .collect();
    tires.retain(|id, _| nearby.iter().any(|car| car.id == *id));
    for car in nearby {
        let Ok(model) = oren_vehicles::VehicleId::new(car.model.as_str()) else {
            continue;
        };
        let Some(body) = stock
            .vehicle(&model)
            .filter(|c| c.model_sha256 == car.model_sha256)
        else {
            tires.remove(&car.id);
            continue;
        };
        stamp_wheels(frame, body, &car, tires.entry(car.id).or_default());
    }
}

fn stamp_wheels(
    frame: &mut Frame<'_>,
    body: &StockChassis,
    car: &VehicleSnapshot,
    trails: &mut [Trail; 8],
) {
    let Some(unloaded) = unloaded_lift(body) else {
        return;
    };
    let pose = Quat::from_array(car.pose.rotation).normalize();
    let position = Vec3::from_array(car.pose.position);
    let front = body.handling.wheel_radius_m;
    let rear = body.handling.rear_wheel_radius_m.unwrap_or(front);
    let main = body
        .wheel_centres
        .into_iter()
        .zip([front, front, rear, rear])
        .zip(car.wheels);
    let extra = [
        (body.tandem_axle(), car.middle_wheels),
        (body.front_middle_geometry, car.front_middle_wheels),
    ]
    .into_iter()
    .filter_map(|(geometry, wheels)| geometry.zip(wheels))
    .flat_map(|(axle, wheels)| {
        axle.wheel_centres
            .into_iter()
            .zip(axle.wheel_radii_m)
            .zip(wheels)
    });
    for (trail, ((pivot, radius), wheel)) in trails.iter_mut().zip(main.chain(extra)) {
        if wheel.lift <= unloaded + 0.001 {
            trail.anchor = None;
            continue;
        }
        let bottom = position + pose * (Vec3::from_array(pivot) + Vec3::Y * (wheel.lift - radius));
        let Some(hit) = frame
            .ground
            .at(frame.world, bottom)
            .filter(|h| h.layer.snow(frame.climate) >= COVER)
            .and_then(|hit| wheel_touch(hit, bottom))
        else {
            trail.anchor = None;
            continue;
        };
        let Some((start, end)) = trail.segment(hit, frame.now) else {
            continue;
        };
        let count = (start.distance(end) / 0.24).ceil() as usize;
        let delta = (end - start) / count as f32;
        let tread = pose * Quat::from_rotation_y(-wheel.steer) * Vec3::NEG_Z;
        for i in 0..count {
            let middle = start + delta * (i as f32 + 0.5);
            let Some(road) = frame
                .ground
                .at(frame.world, middle)
                .filter(|r| r.layer == hit.layer && (r.point.y - middle.y).abs() <= 0.022)
            else {
                continue;
            };
            let Some(vector) = tangent(tread, road.normal) else {
                continue;
            };
            let width = (radius * 0.31).clamp(0.065, 0.18);
            let along = delta * 0.5;
            frame.impress(
                road,
                Pattern::Tire,
                along,
                vector.cross(road.normal) * width,
            );
        }
    }
}
