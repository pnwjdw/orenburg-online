//! Client-owned copies and interpolation; no access to the authoritative ECS world.

use crate::animation_gallery::GestureRequest;
use bevy::{
    math::{DQuat, Quat, Vec3},
    prelude::Resource,
};
use oren_shared::{
    GameEvent, NetId, PlayerIdentity, PlayerSnapshot, ProtocolError, SIMULATION_HZ, ServerMessage,
    SurfacePose, SurfaceSampleStamp, SurfaceSnapshot, Validate, VehicleSnapshot, VehicleWheelPose,
    WorldSnapshot,
};
use std::{
    collections::{BTreeMap, VecDeque},
    time::Instant,
};
mod climate;
mod damage;
mod motion;
mod timeline;

#[derive(Default)]
pub(crate) struct SnapshotBuffer {
    history: VecDeque<WorldSnapshot>,
    clock: Option<timeline::PresentationClock>,
}

/// Keep presentation on the render frame clock even when Update runs at a
/// different point in successive frames. Input and other messages use arrival time.
#[derive(Default, Resource)]
pub(crate) struct PresentationFrameClock {
    sampled_at: Option<Instant>,
}

impl PresentationFrameClock {
    pub fn advance(&mut self, real: Option<Instant>, received: Instant) -> Instant {
        let candidate = real.unwrap_or(received).min(received);
        let sampled_at = self
            .sampled_at
            .map_or(candidate, |last| last.max(candidate));
        self.sampled_at = Some(sampled_at);
        sampled_at
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Admission {
    Applied,
    Stale,
    /// Valid snapshot waiting for elapsed presentation time to make room.
    Deferred(Box<WorldSnapshot>),
}

/// One presentation sample shared by character poses, surface queries, meshes and camera.
pub(crate) struct SampledSnapshot {
    pub stamp: SurfaceSampleStamp,
    pub players: Vec<PlayerSnapshot>,
    pub surfaces: Vec<SurfaceSnapshot>,
    pub vehicles: Vec<VehicleSnapshot>,
}

#[derive(Default, Resource)]
pub(crate) struct VehicleFrame(pub Vec<VehicleSnapshot>);

impl SnapshotBuffer {
    pub fn push(
        &mut self,
        state: WorldSnapshot,
        received: Instant,
    ) -> Result<Admission, ProtocolError> {
        state.validate()?;
        if self
            .latest()
            .is_some_and(|current| current.tick >= state.tick)
        {
            return Ok(Admission::Stale);
        }
        if let Some(current) = self.latest() {
            for car in &state.vehicles {
                if let Ok(index) = current
                    .vehicles
                    .binary_search_by_key(&car.id, |vehicle| vehicle.id)
                {
                    let prior = &current.vehicles[index];
                    if car.model != prior.model || car.model_sha256 != prior.model_sha256 {
                        return Err(ProtocolError::InvalidInput(
                            "поменялся кузов у действующей машины",
                        ));
                    }
                    if car.middle_wheels.is_some() != prior.middle_wheels.is_some()
                        || car.front_middle_wheels.is_some() != prior.front_middle_wheels.is_some()
                    {
                        return Err(ProtocolError::InvalidInput(
                            "поменялись мосты у действующей машины",
                        ));
                    }
                }
            }
            for surface in &state.surfaces {
                let Some(previous) = current
                    .surfaces
                    .iter()
                    .find(|previous| previous.key.id == surface.key.id)
                else {
                    continue;
                };
                if surface.key.revision < previous.key.revision
                    || (surface.key.revision == previous.key.revision
                        && (surface.shape != previous.shape
                            || surface.data_name != previous.data_name))
                {
                    return Err(ProtocolError::InvalidInput(
                        "ревизия поверхности не соответствует принятой геометрии",
                    ));
                }
            }
        }
        // Evaluate elapsed time against the OLD accepted history. Receiving any
        // number of packets at this Instant cannot itself advance presentation.
        let mut clock = self.clock.map_or_else(
            || timeline::PresentationClock::new(state.tick, received),
            |clock| clock.rebase(received, self.latest().map_or(state.tick, |old| old.tick)),
        );
        let remove = timeline::consumed_prefix(&self.history, clock.cursor());
        if self.history.len() - remove >= timeline::MAX_PRESENTATION_SNAPSHOTS {
            return Ok(Admission::Deferred(Box::new(state)));
        }
        clock.follow(state.tick, self.history.len() >= 2);
        // Validation and the bounded-capacity check precede every mutation.
        self.history.drain(..remove);
        self.history.push_back(state);
        self.clock = Some(clock);
        Ok(Admission::Applied)
    }

    pub fn latest(&self) -> Option<&WorldSnapshot> {
        self.history.back()
    }

    pub fn sample(&self, now: Instant) -> Result<Option<SampledSnapshot>, ProtocolError> {
        let Some(current) = self.latest() else {
            return Ok(None);
        };
        let clock = self
            .clock
            .ok_or(ProtocolError::InvalidInput("нет времени отображения"))?;
        let (older, newer, stamp) =
            timeline::bracket(&self.history, clock.at(now, current.tick))
                .ok_or(ProtocolError::InvalidInput("нет интервала отображения"))?;
        let mut vehicles = current.vehicles.clone();
        for car in &mut vehicles {
            let id = car.id;
            match (find_vehicle(older, id), find_vehicle(newer, id)) {
                (Some(before), Some(after)) => {
                    car.pose = interpolate_surface(before.pose, after.pose, stamp.alpha);
                    let dt = f64::from(SIMULATION_HZ).recip()
                        * newer.tick.saturating_sub(older.tick) as f64;
                    car.wheels = std::array::from_fn(|index| {
                        interpolate_wheel(
                            before.wheels[index],
                            after.wheels[index],
                            stamp.alpha,
                            dt,
                        )
                    });
                    car.middle_wheels = interpolate_axle(
                        before.middle_wheels,
                        after.middle_wheels,
                        stamp.alpha,
                        dt,
                    );
                    car.front_middle_wheels = interpolate_axle(
                        before.front_middle_wheels,
                        after.front_middle_wheels,
                        stamp.alpha,
                        dt,
                    );
                }
                (Some(one), None) | (None, Some(one)) => {
                    car.pose = one.pose;
                    car.wheels = one.wheels;
                    car.middle_wheels = one.middle_wheels;
                    car.front_middle_wheels = one.front_middle_wheels;
                }
                (None, None) => {
                    if let Some(first) = self
                        .history
                        .iter()
                        .find_map(|state| find_vehicle(state, id))
                    {
                        car.pose = first.pose;
                        car.wheels = first.wheels;
                        car.middle_wheels = first.middle_wheels;
                        car.front_middle_wheels = first.front_middle_wheels;
                    }
                }
            }
        }
        // Start from the newest complete set: removed surfaces are never resurrected.
        let mut surfaces = current.surfaces.clone();
        for surface in &mut surfaces {
            if let Ok(index) = vehicles.binary_search_by_key(&surface.key.id, |car| car.id) {
                let root = current.vehicles[index].pose;
                let sampled = vehicles[index].pose;
                let offset = Quat::from_array(root.rotation).inverse()
                    * (Vec3::from_array(surface.pose.position) - Vec3::from_array(root.position));
                surface.pose = SurfacePose {
                    position: (Vec3::from_array(sampled.position)
                        + Quat::from_array(sampled.rotation) * offset)
                        .to_array(),
                    rotation: sampled.rotation,
                };
                continue;
            }
            let matches = |candidate: &&SurfaceSnapshot| {
                candidate.key == surface.key && candidate.shape == surface.shape
            };
            let before = older.surfaces.iter().find(matches);
            let after = newer.surfaces.iter().find(matches);
            surface.pose = match (before, after) {
                (Some(before), Some(after)) => {
                    interpolate_surface(before.pose, after.pose, stamp.alpha)
                }
                // Membership/revisions are immediate. A new epoch uses its first
                // actual pose until the cursor reaches it, never an old collider.
                (Some(one), None) | (None, Some(one)) => one.pose,
                (None, None) => self
                    .history
                    .iter()
                    .flat_map(|state| &state.surfaces)
                    .find(matches)
                    .map_or(surface.pose, |first| first.pose),
            };
        }
        let mut players = current.players.clone();
        for player in &mut players {
            // This pose can be older than the latest authoritative ledge phase.
            // Keep the wire proof in history until the view samples it separately.
            player.low_ledge = None;
            let rider = player.identity.player;
            if let Some(at) = current
                .vehicles
                .iter()
                .position(|car| car.occupants.contains(&Some(rider)))
            {
                let source = current.vehicles[at].pose;
                let sampled = vehicles[at].pose;
                let local = Quat::from_array(source.rotation).inverse()
                    * (Vec3::from_array(player.position) - Vec3::from_array(source.position));
                player.position = sampled.world_point(local.to_array())?;
                continue;
            }
            if [older, newer].into_iter().any(|state| {
                state
                    .vehicles
                    .iter()
                    .any(|car| car.occupants.contains(&Some(rider)))
            }) {
                // Leaving the cabin changes the meaning of the actor's position.
                // Until both endpoints are on foot, present the confirmed safe exit.
                continue;
            }
            let matches =
                |candidate: &&PlayerSnapshot| candidate.identity.entity == player.identity.entity;
            let before = older.players.iter().find(matches);
            let after = newer.players.iter().find(matches);
            let (before, after, alpha) = match (before, after) {
                (Some(before), Some(after)) => (before, after, stamp.alpha),
                (Some(one), None) | (None, Some(one)) => (one, one, 1.0),
                (None, None) => {
                    let first = self
                        .history
                        .iter()
                        .flat_map(|state| &state.players)
                        .find(matches)
                        .ok_or(ProtocolError::InvalidInput("нет снимка персонажа"))?;
                    (first, first, 1.0)
                }
            };
            interpolate_player(before, after, player, alpha);
            let displayed = if alpha == 1.0 { after } else { before };
            sample_support(player, displayed, &surfaces)?;
        }
        Ok(Some(SampledSnapshot {
            stamp,
            players,
            surfaces,
            vehicles,
        }))
    }
}

fn find_vehicle(state: &WorldSnapshot, id: NetId) -> Option<&VehicleSnapshot> {
    let at = state
        .vehicles
        .binary_search_by_key(&id, |vehicle| vehicle.id)
        .ok()?;
    Some(&state.vehicles[at])
}

fn interpolate_axle(
    before: Option<[VehicleWheelPose; 2]>,
    after: Option<[VehicleWheelPose; 2]>,
    alpha: f64,
    dt: f64,
) -> Option<[VehicleWheelPose; 2]> {
    match (before, after) {
        (Some(before), Some(after)) => Some(std::array::from_fn(|index| {
            interpolate_wheel(before[index], after[index], alpha, dt)
        })),
        (before, after) => after.or(before),
    }
}

fn interpolate_wheel(
    before: VehicleWheelPose,
    after: VehicleWheelPose,
    alpha: f64,
    dt: f64,
) -> VehicleWheelPose {
    if alpha == 0.0 {
        return before;
    }
    if alpha == 1.0 {
        return after;
    }
    use std::f64::consts::TAU;
    let start = f64::from(before.spin);
    let direct = f64::from(after.spin) - start;
    // An airborne driven wheel can turn through half a revolution per step.
    // Recover the nearest winding consistent with both physical endpoint rates.
    let expected = (f64::from(before.spin_rate) + f64::from(after.spin_rate)) * (dt * 0.5);
    let swept = direct + ((expected - direct) / TAU).round() * TAU;
    VehicleWheelPose {
        spin: (start + swept * alpha).rem_euclid(TAU) as f32,
        spin_rate: lerp(before.spin_rate, after.spin_rate, alpha),
        steer: lerp(before.steer, after.steer, alpha),
        lift: lerp(before.lift, after.lift, alpha),
    }
}

fn interpolate_surface(older: SurfacePose, current: SurfacePose, alpha: f64) -> SurfacePose {
    if alpha == 0.0 {
        return older;
    }
    if alpha == 1.0 {
        return current;
    }
    let old_rotation = DQuat::from_array(older.rotation.map(f64::from)).normalize();
    let new_rotation = DQuat::from_array(current.rotation.map(f64::from)).normalize();
    SurfacePose {
        position: std::array::from_fn(|axis| {
            lerp(older.position[axis], current.position[axis], alpha)
        }),
        rotation: old_rotation
            .slerp(new_rotation, alpha)
            .normalize()
            .to_array()
            .map(|v| v as f32),
    }
}

/// Reproject a verified contact onto its own surface at the presentation time.
/// A historical key can be absent or have been replaced by a newer revision.
fn place_support(
    support: &mut oren_shared::GroundSupport,
    surfaces: &[SurfaceSnapshot],
) -> Result<bool, ProtocolError> {
    let Some(contact) = support.surface else {
        return Ok(surfaces.is_empty());
    };
    let Some(surface) = surfaces.iter().find(|surface| surface.key == contact.key) else {
        return Ok(false);
    };
    support.point = surface.pose.world_point(contact.local_point)?;
    support.normal = surface.pose.world_normal(contact.local_normal)?;
    Ok(true)
}

fn sample_support(
    player: &mut PlayerSnapshot,
    displayed: &PlayerSnapshot,
    surfaces: &[SurfaceSnapshot],
) -> Result<(), ProtocolError> {
    // The latest confirmed plane cannot support a pose that is still in the air.
    if !displayed.grounded {
        player.ground_support = None;
        return Ok(());
    }
    let Some(latest) = &mut player.ground_support else {
        return Ok(());
    };
    if !place_support(latest, surfaces)? {
        return Err(ProtocolError::InvalidInput(
            "интерполированная опора отсутствует",
        ));
    }
    // Keep the latest plane whenever the displayed capsule can still reach it.
    // A packet burst can put that point metres ahead of the visible player.
    // Never blend contacts across faces or discard the continuous player pose.
    if player.validate().is_ok() {
        return Ok(());
    }
    player.ground_support = displayed.ground_support;
    if let Some(contact) = &mut player.ground_support
        && place_support(contact, surfaces)?
        && player.validate().is_ok()
    {
        return Ok(());
    }
    // No reachable verified contact remains. Preserve the authoritative grounded
    // flag and propagate any validation error unrelated to the contact.
    player.ground_support = None;
    player.validate()
}

fn interpolate_player(
    older: &PlayerSnapshot,
    newer: &PlayerSnapshot,
    interpolated: &mut PlayerSnapshot,
    alpha: f64,
) {
    // f64 avoids overflow from subtracting two finite but distant f32 coordinates.
    for axis in 0..3 {
        interpolated.position[axis] = lerp(older.position[axis], newer.position[axis], alpha);
        interpolated.velocity[axis] = lerp(older.velocity[axis], newer.velocity[axis], alpha);
    }
    let older_feet = f64::from(older.position[1]) - f64::from(older.capsule_height) * 0.5;
    let current_feet = f64::from(newer.position[1]) - f64::from(newer.capsule_height) * 0.5;
    interpolated.position[1] = (older_feet * (1.0 - alpha)
        + current_feet * alpha
        + f64::from(interpolated.capsule_height) * 0.5) as f32;
    let delta = (f64::from(newer.body_yaw) - f64::from(older.body_yaw) + std::f64::consts::PI)
        .rem_euclid(std::f64::consts::TAU)
        - std::f64::consts::PI;
    interpolated.body_yaw =
        (f64::from(older.body_yaw).rem_euclid(std::f64::consts::TAU) + delta * alpha) as f32;
}

fn lerp(from: f32, to: f32, alpha: f64) -> f32 {
    (f64::from(from) * (1.0 - alpha) + f64::from(to) * alpha) as f32
}

#[derive(Default, Resource)]
pub(crate) struct ClientWorld {
    pub identity: Option<PlayerIdentity>,
    pub skin_catalog: Option<oren_shared::skins::SkinCatalog>,
    pub snapshots: SnapshotBuffer,
    pub(crate) objects: Vec<oren_interact::Object>,
    pub(crate) objects_tick: u64,
    pub events: VecDeque<GameEvent>,
    pub chat: oren_chat::view::ChatHistory,
    pub disconnected: Option<String>,
    pub fps_visible: bool,
    /// Read-only physics overlay toggled by the server, scoped to this connection.
    pub physics_info_open: bool,
    /// The `/video` window is open.
    pub video_window: bool,
    /// The server-authorized `/screenshot` window is open.
    pub screenshot_window: bool,
    /// Only confirmed presentation requests may start a local gesture.
    pub(crate) gesture: Option<GestureRequest>,
    /// The authorized free-camera mode for this connection.
    pub(crate) free_camera: bool,
    pub map_travel: Option<oren_shared::MapTravelReply>,
    /// Authoritative weapon presentation state.
    pub(crate) weapons: crate::weapon_view::WeaponFeed,
    /// Latest authoritative damage per vehicle.
    pub(crate) vehicle_damage: BTreeMap<NetId, oren_shared::VehicleDamageState>,
    /// Impacts not yet presented (sounds, glass, sparks), newest last.
    pub(crate) vehicle_impacts: VecDeque<(NetId, oren_shared::VehicleImpactNote)>,
    damage_inbox: damage::Inbox,
    climate: climate::ClimateTimeline,
    motion: motion::MotionInbox,
}

impl ClientWorld {
    pub(crate) fn toggle_fps(&mut self) {
        self.fps_visible = !self.fps_visible;
    }

    /// Weather at the presentation tick and the independently retained material layers.
    /// Without a fresh weather frame, the scene can use its ordinary snapshot atmosphere.
    pub(crate) fn presented_climate(
        &mut self,
        stamp: Option<SurfaceSampleStamp>,
    ) -> (
        Option<oren_shared::ClimateFrame>,
        oren_shared::ClimateSurfaces,
    ) {
        self.climate.present(stamp)
    }

    pub(crate) fn presented_climate_layers(&self) -> Option<oren_shared::ClimateSurfaces> {
        self.climate.presented_layers()
    }

    /// Return the original climate packet applicable to an admitted server tick.
    pub(crate) fn raw_climate_at_tick(&self, tick: u64) -> Option<oren_shared::ClimateFrame> {
        self.climate.raw_at_tick(tick)
    }

    /// Publish both views from one timestamp, including the empty/disconnected state.
    pub fn sample_presentation(
        &self,
        now: Instant,
        characters: &mut oren_characters::view::CharacterViewFrame,
        surfaces: &mut oren_characters::view::CharacterSurfaceFrame,
        vehicles: &mut VehicleFrame,
    ) -> Result<(), ProtocolError> {
        let sample = self.snapshots.sample(now)?;
        characters.0.clear();
        surfaces.stamp = None;
        surfaces.bodies.clear();
        vehicles.0.clear();
        if let Some(sample) = sample {
            characters.0 = sample.players;
            surfaces.stamp = Some(sample.stamp);
            surfaces.bodies = sample.surfaces;
            vehicles.0 = sample.vehicles;
        }
        Ok(())
    }

    pub fn apply(
        &mut self,
        message: ServerMessage,
        received: Instant,
    ) -> Result<Admission, ProtocolError> {
        message.validate()?;
        match message {
            ServerMessage::Connected(identity) => {
                self.identity = Some(identity);
                self.objects.clear();
                self.objects_tick = 0;
                self.gesture = Some(GestureRequest::Stop);
                self.physics_info_open = false;
                self.weapons.clear();
                // A new server session may start at a lower tick and reuse
                // the same numeric vehicle IDs as the previous connection.
                self.snapshots = SnapshotBuffer::default();
                self.clear_damage();
                self.disconnected = None;
                self.free_camera = false;
                self.climate = climate::ClimateTimeline::default();
            }
            ServerMessage::Objects { tick, objects } => {
                if self.identity.is_none() || self.disconnected.is_some() {
                    return Err(ProtocolError::InvalidInput("предметы вне активной сессии"));
                }
                if tick <= self.objects_tick {
                    return Ok(Admission::Stale);
                }
                self.objects_tick = tick;
                self.objects = objects;
            }
            ServerMessage::Climate(frame) => {
                if self.identity.is_none() || self.disconnected.is_some() {
                    return Err(ProtocolError::InvalidInput("климат вне активной сессии"));
                }
                if !self.climate.push(frame) {
                    return Ok(Admission::Stale);
                }
            }
            ServerMessage::SkinCatalog(catalog) => self.skin_catalog = Some(catalog),
            ServerMessage::Snapshot(snapshot) => {
                if let Some(catalog) = &self.skin_catalog
                    && snapshot
                        .players
                        .iter()
                        .any(|player| catalog.find(player.skin).is_none())
                {
                    return Err(ProtocolError::InvalidInput("скин вне серверного каталога"));
                }
                let admission = self.snapshots.push(snapshot, received)?;
                if matches!(admission, Admission::Applied) {
                    self.reconcile_damage();
                }
                return Ok(admission);
            }
            ServerMessage::Event(event) => {
                if let GameEvent::MotionTransition { entity, transition } = event {
                    self.motion.push(entity, transition)?;
                    return Ok(Admission::Applied);
                }
                if let GameEvent::VehicleDamage(state) = event {
                    return Ok(self.receive_damage(state));
                }
                if let GameEvent::Weapon(weapon) = event {
                    let local = self.identity.as_ref().map(|identity| identity.entity);
                    self.weapons.receive(local, weapon, received);
                    return Ok(Admission::Applied);
                }
                if let GameEvent::UiEffect { effect } = &event
                    && let Some(request) = GestureRequest::from_effect(*effect)
                {
                    if self.identity.is_some() && self.disconnected.is_none() {
                        self.gesture = Some(request);
                    }
                    return Ok(Admission::Applied);
                }
                self.chat.apply(&event, received)?;
                match &event {
                    GameEvent::CommandReply { visible: false, .. } => {
                        return Ok(Admission::Applied);
                    }
                    GameEvent::UiEffect {
                        effect: oren_shared::ClientUiEffect::ClearChat,
                    } => {
                        self.events.clear();
                        return Ok(Admission::Applied);
                    }
                    GameEvent::UiEffect {
                        effect: oren_shared::ClientUiEffect::ToggleFps,
                    } => {
                        self.toggle_fps();
                        return Ok(Admission::Applied);
                    }
                    GameEvent::UiEffect {
                        effect: oren_shared::ClientUiEffect::TogglePhysicsInfo,
                    } => {
                        if self.disconnected.is_none() && self.identity.is_some() {
                            self.physics_info_open = !self.physics_info_open;
                        }
                        return Ok(Admission::Applied);
                    }
                    GameEvent::UiEffect {
                        effect: oren_shared::ClientUiEffect::ToggleVideo,
                    } => {
                        self.video_window = !self.video_window;
                        return Ok(Admission::Applied);
                    }
                    GameEvent::UiEffect {
                        effect: oren_shared::ClientUiEffect::ToggleScreenshot,
                    } => {
                        self.screenshot_window = !self.screenshot_window;
                        return Ok(Admission::Applied);
                    }
                    GameEvent::SpeechGesture {
                        character,
                        start_tick,
                        duration_ticks,
                    } if self.disconnected.is_none()
                        && self
                            .identity
                            .as_ref()
                            .is_some_and(|id| id.character == *character)
                        && self.gesture.is_none_or(GestureRequest::is_speech) =>
                    {
                        self.gesture = Some(GestureRequest::Speech {
                            start: *start_tick,
                            end: start_tick.saturating_add(u64::from(*duration_ticks)),
                        });
                    }
                    GameEvent::UiEffect {
                        effect: oren_shared::ClientUiEffect::ToggleFreeCamera,
                    } => {
                        if self.disconnected.is_none()
                            && self.identity.as_ref().is_some_and(|identity| {
                                identity.permission == oren_shared::Permission::Dev
                            })
                        {
                            self.free_camera = !self.free_camera;
                        }
                        return Ok(Admission::Applied);
                    }
                    _ => {}
                }
                if self.events.len() == 500 {
                    self.events.pop_front();
                }
                self.events.push_back(event);
            }
            ServerMessage::MapTravel(reply) => {
                if self.replaces_map_travel(&reply) {
                    self.map_travel = Some(reply);
                }
            }
            ServerMessage::Disconnected { reason } => {
                self.disconnected = Some(reason);
                self.clear_damage();
                self.objects.clear();
                self.objects_tick = 0;
                self.gesture = Some(GestureRequest::Stop);
                self.physics_info_open = false;
                self.weapons.clear();
                self.free_camera = false;
                self.climate = climate::ClimateTimeline::default();
            }
        }
        Ok(Admission::Applied)
    }

    /// Whether normal admission publishes this MapTravel reply for the client.
    pub(crate) fn replaces_map_travel(&self, reply: &oren_shared::MapTravelReply) -> bool {
        self.map_travel.as_ref().is_none_or(|current| {
            reply.sequence > current.sequence
                || (reply.sequence == current.sequence
                    && matches!(current.outcome, oren_shared::MapTravelOutcome::Preparing))
        })
    }

    /// Drain reliable transitions only once their authoritative state can be presented.
    pub fn take_motion_events(&mut self) -> Vec<(NetId, oren_shared::MotionTransition)> {
        let Some(snapshot) = self.snapshots.latest() else {
            return Vec::new();
        };
        self.motion.take_ready(snapshot.tick, &snapshot.players)
    }
}
