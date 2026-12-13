//! Fixed-step authoritative ECS world behind a typed Transport boundary.
//! The client receives owned snapshots and events, never a mutable world reference.

mod arena;
mod climate_replication;
mod commands;
mod conversation;
mod data;
pub(crate) mod interactions;
pub mod looks;
pub mod map_collision;
mod map_travel;
mod object_catalog;
mod pacer;
pub mod physics;
mod player_recovery;
mod reload;
pub mod vehicle_chassis;
mod vehicle_damage;
mod vehicle_world;
mod weapon_combat;
mod weapon_inventory;
mod world_save;

pub use map_collision::runtime::{
    MapArrival, MapRuntimeConfig, MapTravelStatus, MapWaterColumn, MapWaterContact,
    MapWaterDrySupport, MapWaterPoint, VerifiedMap,
};
pub use pacer::FixedStepPacer;

use bevy_app::{App, FixedUpdate, Plugin};
use bevy_ecs::prelude::*;
use commands::{InstalledHandler, command_handlers};
use data::CoreStrings;
pub use data::{SimulationData, SimulationDefinition};
use oren_chat::sim::conversation::{
    ChatRateLimiter, ConversationError, ConversationPlugin, ConversationRules,
};
use oren_chat::sim::{CommandCatalog, CommandCatalogPlugin, CommandError};
use oren_env::{ClockFault, Environment, EnvironmentError, EnvironmentPlugin, EnvironmentStep};
use oren_net::{Transport, TransportError};
use oren_shared::{
    CharacterId, ChatKind, ClientMessage, CommandRequest, GameEvent, IdAllocator, InputEdges,
    PlayerId, PlayerIdentity, PlayerInput, PlayerSnapshot, ProtocolError, ServerMessage, Validate,
    WorldSnapshot,
};
use std::collections::{BTreeMap, VecDeque};

/// Maximum intents consumed in one fixed step, independent of render frame rate.
pub const MAX_INTENTS_PER_STEP: usize = 64;
/// Reliable event budget; full queues apply backpressure instead of dropping commands.
pub const MAX_PENDING_EVENTS: usize = 256;
// An accepted voiced RP command emits a chat line, gesture and RPC receipt.
const MAX_RELIABLE_PER_INTENT: usize = 3;
// This process currently owns one player; reserve every possible physical change
// before consuming commands, so motion events cannot exceed the reliable budget.
const MAX_PHYSICAL_EVENTS_PER_STEP: usize = oren_characters::sim::MAX_MOTION_CHANGES_PER_STEP;

/// Fatal core/configuration/transport failure; expected command errors become replies.
#[derive(Debug, thiserror::Error)]
pub enum SimError {
    /// Expected gameplay refusal presented through an unsuccessful command reply.
    #[error("{0}")]
    Gameplay(String),
    /// Invalid character physics definition before world construction.
    #[error(transparent)]
    Character(#[from] oren_characters::sim::DefinitionError),
    /// External definition could not be read.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Invalid or unsupported initial definitions.
    #[error("Некорректные данные симуляции: {0}")]
    Definition(String),
    /// Clock configuration, command, or counter failed.
    #[error(transparent)]
    Environment(#[from] EnvironmentError),
    /// Catalog/parser error.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// Conversation policy, server-time or validated definition failed.
    #[error(transparent)]
    Conversation(#[from] ConversationError),
    /// Packet invariants failed.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    /// Transport failed; queue-full is handled internally without blocking.
    #[error(transparent)]
    Transport(#[from] TransportError),
    /// An internal entity/resource contract was violated.
    #[error("Нарушен контракт симуляции: {0}")]
    Invariant(&'static str),
}

/// Server-owned session state; physical movement consumes only validated intentions.
#[derive(Debug, Component)]
pub struct AuthoritativePlayer {
    snapshot: PlayerSnapshot,
    route_surface: Option<(u64, oren_shared::SurfaceKey)>,
    input: PlayerInput,
    last_input_sequence: Option<u64>,
    accepted_inputs: u64,
    observed_movement: bool,
    observed_fire: bool,
    pressed_inputs: InputEdges,
    /// A weapon action holds the motor out of sprint this step (§9).
    sprint_suppressed: bool,
}

/// Read-only control evidence for debug reports and end-to-end input scenarios.
/// These counters do not affect gameplay, random state, or the wire protocol.
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct ControlDiagnostics {
    /// Most recent authoritative physical intention.
    pub last_input: PlayerInput,
    /// Most recent accepted input sequence.
    pub last_sequence: Option<u64>,
    /// Number of accepted, nonstale inputs, saturating only as a diagnostic counter.
    pub accepted_inputs: u64,
    /// Whether actual movement input was accepted during this session.
    pub observed_movement: bool,
    /// Whether actual fire input was accepted during this session.
    pub observed_fire: bool,
}

impl AuthoritativePlayer {
    /// Owned replication state; callers cannot mutate the simulation through it.
    pub fn snapshot(&self) -> PlayerSnapshot {
        self.snapshot.clone()
    }
    /// Latest accepted physical intention, with stale sequences filtered out.
    pub fn input(&self) -> PlayerInput {
        self.input
    }
    /// The intention the walking motor receives: sprint is dropped while a
    /// weapon action has suppressed it.
    pub fn motor_intent(&self) -> PlayerInput {
        PlayerInput {
            sprint: self.input.sprint && !self.sprint_suppressed,
            ..self.input
        }
    }
    /// Presses observed during this fixed step, even after a later release packet.
    pub fn pressed_inputs(&self) -> InputEdges {
        self.pressed_inputs
    }
}

/// Systems consuming authoritative intentions run after this set in FixedUpdate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, SystemSet)]
pub struct CoreIntentStep;

#[derive(Resource)]
struct Session {
    player: Option<Entity>,
    ids: IdAllocator,
    last_command: Option<u64>,
    last_vehicle_action: Option<u64>,
    closing: bool,
}

#[derive(Resource)]
struct Definitions {
    skins: oren_shared::skins::SkinCatalog,
    skin_revision: u64,
    initial: SimulationDefinition,
    strings: CoreStrings,
    environment: oren_env::EnvironmentConfig,
    weather: oren_env::weather::WeatherConfig,
    stock_chassis: Option<oren_vehicles::StockChassisCatalog>,
    cargo_beds: Option<oren_vehicles::CargoBedCatalog>,
    front_seats: Option<oren_vehicles::CabinCatalog>,
    stock_tuning: Option<oren_vehicles::StockTuning>,
}

#[derive(Default, Resource)]
struct Intents(VecDeque<ClientMessage>);
#[derive(Default, Resource)]
struct Outputs(VecDeque<ServerMessage>);
#[derive(Default, Resource)]
struct CoreFault(Option<SimError>);
#[derive(Resource)]
struct Handlers(BTreeMap<&'static str, InstalledHandler>);

/// Core subsystem plugin; validated definitions are installed without render/window plugins.
pub struct SimulationPlugin {
    data: SimulationData,
    arena: Option<arena::PreparedArena>,
    surfaces: vehicle_chassis::RoadSurfaces,
    environment: EnvironmentPlugin,
    physics: physics::AuthoritativePhysicsPlugin,
}

impl SimulationPlugin {
    /// Reject invalid data before the ECS world is constructed.
    pub fn new(data: SimulationData) -> Result<Self, SimError> {
        Self::prepare(data, true)
    }

    fn prepare(data: SimulationData, arena_enabled: bool) -> Result<Self, SimError> {
        data.validate()?;
        let arena = arena_enabled
            .then(|| arena::prepare_initial(data.arena.clone()))
            .transpose()?;
        let surfaces = if let Some(prepared) = &arena {
            vehicle_chassis::RoadSurfaces::prepare(&data.surfaces, prepared.surface_keys(), None)?
        } else {
            vehicle_chassis::RoadSurfaces::prepare(
                &map_collision::runtime::without_arena_bindings(&data.surfaces),
                [],
                None,
            )?
        };
        Ok(Self {
            arena,
            surfaces,
            environment: EnvironmentPlugin::with_weather(&data.environment, data.weather.clone())?,
            physics: physics::AuthoritativePhysicsPlugin::new(data.character.clone())?,
            data,
        })
    }
}

impl Plugin for SimulationPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(self.physics.clone())
            .add_plugins(vehicle_chassis::VehicleChassisPlugin)
            .add_plugins(self.environment.clone())
            .add_plugins(CommandCatalogPlugin::new(self.data.catalog.clone()))
            .add_plugins(ConversationPlugin::new(self.data.conversation.clone()))
            .insert_resource(Definitions {
                skins: self.data.skins.clone(),
                skin_revision: 0,
                initial: self.data.definition.clone(),
                stock_chassis: self.data.stock_chassis.clone(),
                cargo_beds: self.data.cargo_beds.clone(),
                front_seats: self.data.front_seats.clone(),
                stock_tuning: self.data.stock_tuning.clone(),
                strings: self.data.strings.clone(),
                environment: self.data.environment.clone(),
                weather: self.data.weather.clone(),
            })
            .insert_resource(Session {
                player: None,
                ids: self
                    .arena
                    .as_ref()
                    .map(|arena| arena.ids.clone())
                    .unwrap_or_default(),
                last_command: None,
                last_vehicle_action: None,
                closing: false,
            })
            .insert_resource(Handlers(
                command_handlers()
                    .iter()
                    .map(|handler| {
                        (
                            handler.key,
                            InstalledHandler {
                                execute: handler.execute,
                                reply_visible: handler.reply_visible,
                                rate_exempt: handler.rate_exempt,
                            },
                        )
                    })
                    .collect(),
            ))
            .init_resource::<Intents>()
            .init_resource::<looks::LookBook>()
            .init_resource::<Outputs>()
            .init_resource::<CoreFault>()
            .init_resource::<vehicle_world::WorldVehicles>()
            .init_resource::<interactions::Objects>()
            .insert_resource(self.data.objects.clone())
            .init_resource::<map_travel::MapTravelQueue>()
            .insert_resource(player_recovery::Recovery::new(self.data.hospitals.clone()))
            .insert_resource(self.data.weapons.clone())
            .add_systems(
                FixedUpdate,
                (
                    process_intents
                        .in_set(CoreIntentStep)
                        .before(EnvironmentStep),
                    vehicle_chassis::advance_road_weather
                        .after(EnvironmentStep)
                        .before(avian3d::prelude::PhysicsSystems::First),
                ),
            );
        weapon_combat::install(app, self.data.materials.clone());
        vehicle_damage::install(app, self.data.vehicle_damage);
        physics::install_player_physics(app);
        vehicle_world::ride_surface::install(app);
        if let Some(arena) = &self.arena {
            arena::install(app.world_mut(), arena.clone());
            arena::set_traversal_barriers(
                app.world_mut(),
                &self.surfaces.definitions().blocked_climbs,
            );
        }
        app.world_mut().insert_resource(self.surfaces.clone());
    }
}

/// Private authoritative App with a single-owner endpoint. Construct it on its worker thread.
pub struct Simulation {
    app: App,
    transport: Box<dyn Transport<Outbound = ServerMessage, Inbound = ClientMessage>>,
    reliable: VecDeque<ServerMessage>,
    skin_revision_queued: Option<u64>,
    pending_skin_catalog: Option<ServerMessage>,
    latest_snapshot: Option<ServerMessage>,
    climate_outbox: climate_replication::ClimateOutbox,
    object_outbox: interactions::Outbox,
    closed: bool,
    watcher: Option<reload::ReloadWatcher>,
    map: Option<map_collision::runtime::MapRuntime>,
}

impl Simulation {
    /// Build a headless world. The transport is replaceable without changing game logic.
    pub fn new(
        transport: impl Transport<Outbound = ServerMessage, Inbound = ClientMessage> + 'static,
        data: SimulationData,
    ) -> Result<Self, SimError> {
        Self::new_with_runtime(transport, data, None)
    }

    /// Start in an explicitly selected verified map. A real floor is required before Hello.
    pub fn new_on_map(
        transport: impl Transport<Outbound = ServerMessage, Inbound = ClientMessage> + 'static,
        data: SimulationData,
        runtime_root: &std::path::Path,
        config: MapRuntimeConfig,
    ) -> Result<Self, SimError> {
        Self::new_on_verified_map(transport, data, config.resolve(runtime_root)?)
    }

    /// Start physics from the same pinned map index selected by presentation.
    pub fn new_on_verified_map(
        transport: impl Transport<Outbound = ServerMessage, Inbound = ClientMessage> + 'static,
        data: SimulationData,
        map: VerifiedMap,
    ) -> Result<Self, SimError> {
        let places = data.map_places.bind(&map.storage())?;
        let world = map_collision::runtime::MapRuntime::start(map)?;
        let mut simulation = Self::new_with_runtime(transport, data, Some(world))?;
        simulation.app.insert_resource(places);
        Ok(simulation)
    }

    fn new_with_runtime(
        transport: impl Transport<Outbound = ServerMessage, Inbound = ClientMessage> + 'static,
        data: SimulationData,
        map: Option<map_collision::runtime::MapRuntime>,
    ) -> Result<Self, SimError> {
        let mut app = App::new();
        let watcher = if cfg!(debug_assertions) {
            data.source_directory
                .clone()
                .map(|directory| reload::ReloadWatcher::new(directory, data.source_files.clone()))
        } else {
            None
        };
        app.add_plugins(SimulationPlugin::prepare(data, map.is_none())?);
        // This App is stepped directly rather than consumed by App::run.
        // Avian installs collision/solver resources in plugin finish hooks.
        app.finish();
        app.cleanup();
        Ok(Self {
            app,
            transport: Box::new(transport),
            reliable: VecDeque::with_capacity(MAX_PENDING_EVENTS),
            skin_revision_queued: None,
            pending_skin_catalog: None,
            latest_snapshot: None,
            climate_outbox: Default::default(),
            object_outbox: Default::default(),
            closed: false,
            watcher,
            map,
        })
    }

    /// Queue a server-owned pedestrian transfer to a verified dry position.
    pub fn request_map_travel(&mut self, target_xz: [f32; 2]) -> Result<(), SimError> {
        self.request_map_travel_at(target_xz, None)
    }

    fn request_map_travel_at(
        &mut self,
        target_xz: [f32; 2],
        exact_y: Option<f32>,
    ) -> Result<(), SimError> {
        let map = self
            .map
            .as_mut()
            .ok_or_else(|| SimError::Gameplay("Потоковая карта ещё не открыта".into()))?;
        if matches!(map.status(), MapTravelStatus::Waiting) {
            return Err(SimError::Gameplay("Уже готовится перенос по карте".into()));
        }
        let world = self.app.world_mut();
        let actor = world
            .resource::<Session>()
            .player
            .ok_or_else(|| SimError::Gameplay("Игрок ещё не вошёл в карту".into()))?;
        map.request(world, actor, target_xz, exact_y)
    }

    /// The last verified startup or relocation result.
    pub fn map_travel_status(&self) -> Option<&MapTravelStatus> {
        self.map
            .as_ref()
            .map(map_collision::runtime::MapRuntime::status)
    }

    /// Read water at a world point from the map currently installed in authoritative physics.
    pub fn map_water_contact(&self, point: [f32; 3]) -> Result<MapWaterContact, SimError> {
        self.map
            .as_ref()
            .map_or(Ok(MapWaterContact::NotConfigured), |map| {
                map.water_contact(self.app.world(), point)
            })
    }

    /// Restore looks saved in earlier sessions (applied when a character joins).
    pub fn restore_looks(
        &mut self,
        saved: std::collections::BTreeMap<String, oren_shared::CharacterLook>,
    ) {
        let mut book = self.app.world_mut().resource_mut::<looks::LookBook>();
        book.looks = saved;
        book.dirty = false;
    }

    /// Looks changed since the last call, for the server to persist.
    pub fn take_changed_looks(
        &mut self,
    ) -> Option<std::collections::BTreeMap<String, oren_shared::CharacterLook>> {
        let mut book = self.app.world_mut().resource_mut::<looks::LookBook>();
        if !book.dirty {
            return None;
        }
        book.dirty = false;
        Some(book.looks.clone())
    }

    /// Keep world saves under `root` (`saves/world.json`): `/save`, `/load`
    /// and an autosave every five minutes.
    pub fn enable_world_saves(&mut self, root: std::path::PathBuf) {
        let tick = self.app.world().resource::<oren_env::Environment>().tick();
        let world = self.app.world_mut();
        world.insert_resource(world_save::WorldSaves {
            root,
            next_save_tick: tick + world_save::AUTOSAVE_TICKS,
            resume_pending: true,
        });
        world.init_resource::<world_save::PendingVehicles>();
    }

    /// Save the world now (the host calls this when it closes).
    pub fn save_world(&mut self) -> Result<String, SimError> {
        world_save::save(self.app.world_mut())
    }

    /// Instantiate a catalogued stock chassis at an authoritative world pose.
    pub fn spawn_catalogue_vehicle(
        &mut self,
        id: &oren_vehicles::VehicleId,
        position: [f32; 3],
        heading_radians: f32,
    ) -> Result<Entity, SimError> {
        use bevy_math::{Quat, Vec3};

        let stock = vehicle_world::stock_definition(self.app.world(), id)?;
        vehicle_world::spawn_stock(
            self.app.world_mut(),
            &stock,
            Vec3::from_array(position),
            Quat::from_rotation_y(heading_radians),
        )
        .map(|(entity, _)| entity)
    }

    /// Advance one 1/60 second step. The external scheduler, never rendering, supplies cadence.
    pub fn step(&mut self) -> Result<(), SimError> {
        if self.closed {
            return Ok(());
        }
        self.poll_reload();
        self.flush()?;
        if self.closed {
            return Ok(());
        }
        let available = MAX_PENDING_EVENTS.saturating_sub(self.reliable.len());
        let reserved =
            MAX_PHYSICAL_EVENTS_PER_STEP + usize::from(map_travel::waiting(self.app.world()));
        if available < reserved {
            // A blocked peer must not make physics advance beyond reliable capacity.
            // No intention has been consumed; draining the peer resumes this step.
            return Ok(());
        }
        let budget = MAX_INTENTS_PER_STEP.min((available - reserved) / MAX_RELIABLE_PER_INTENT);
        // Weapons advance only with a full presentation slot left after intents;
        // otherwise they pause with the blocked peer, like physics above.
        weapon_combat::set_room(
            self.app.world_mut(),
            available - reserved - budget * MAX_RELIABLE_PER_INTENT,
        );
        if let Some(map) = &mut self.map {
            map.before_step(self.app.world_mut())?;
            map_travel::complete(self.app.world_mut(), map.status());
        }
        let ready = self
            .map
            .as_ref()
            .is_none_or(map_collision::runtime::MapRuntime::spawn_ready);
        if ready && !self.app.world().resource::<Session>().closing {
            for _ in 0..budget {
                match self.transport.try_recv() {
                    Ok(Some(message)) => {
                        message.validate()?;
                        self.app
                            .world_mut()
                            .resource_mut::<Intents>()
                            .0
                            .push_back(message);
                    }
                    Ok(None) => break,
                    Err(TransportError::Closed) => {
                        self.close();
                        return Ok(());
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        }
        self.app.world_mut().run_schedule(FixedUpdate);
        self.app.world_mut().clear_trackers();
        if let Some(error) = self.app.world_mut().resource_mut::<CoreFault>().0.take() {
            return Err(error);
        }
        if let Some(error) = self.app.world().resource::<ClockFault>().error() {
            return Err(error.clone().into());
        }
        if self.reliable.len() + self.app.world().resource::<Outputs>().0.len() + 3
            <= MAX_PENDING_EVENTS
        {
            player_recovery::after_step(self.app.world_mut())?;
        }
        map_travel::start_queued(self);
        {
            let world = self.app.world_mut();
            vehicle_world::service::advance_grime(world);
            world_save::finish_pending(world)?;
            if let Some(text) = world_save::resume(world) {
                system_line(world, text);
            }
            interactions::step(world)?;
            if let Some(error) = world_save::autosave(world) {
                system_line(world, format!("Автосохранение не удалось: {error}"));
            }
        }
        self.reliable
            .append(&mut self.app.world_mut().resource_mut::<Outputs>().0);
        if self.reliable.len() > MAX_PENDING_EVENTS {
            return Err(SimError::Invariant("reliable event budget"));
        }
        if self.app.world().resource::<Session>().closing {
            self.latest_snapshot = None;
            self.pending_skin_catalog = None;
            self.climate_outbox = Default::default();
            self.object_outbox = Default::default();
        } else if self.app.world().resource::<Session>().player.is_some() {
            let definitions = self.app.world().resource::<Definitions>();
            if self.skin_revision_queued != Some(definitions.skin_revision) {
                self.pending_skin_catalog =
                    Some(ServerMessage::SkinCatalog(definitions.skins.clone()));
                self.skin_revision_queued = Some(definitions.skin_revision);
            }
            let climate = self.climate()?;
            let snapshot = self.snapshot_from_climate(false, climate)?;
            self.climate_outbox.sample(
                oren_shared::EventTime {
                    tick: snapshot.tick,
                    time_hour: snapshot.time_hour,
                },
                climate,
            );
            self.object_outbox.sample(
                snapshot.tick,
                self.app.world().resource::<interactions::Objects>(),
            );
            self.latest_snapshot = Some(ServerMessage::Snapshot(snapshot));
        }
        self.flush()?;
        if self.app.world().resource::<Session>().closing && self.reliable.is_empty() {
            self.close();
        }
        Ok(())
    }

    /// Server-owned wetness change, applied before the next real fixed step.
    /// No clock, player, collider or wheel state is reset; no client message sets it.
    pub fn set_road_wetness(&mut self, wetness: f64) -> Result<bool, SimError> {
        vehicle_chassis::set_road_wetness(self.app.world_mut(), wetness)
    }

    fn flush(&mut self) -> Result<(), SimError> {
        while let Some(message) = self.reliable.front() {
            match self.transport.try_send(message) {
                Ok(()) => {
                    self.reliable.pop_front();
                }
                Err(TransportError::QueueFull) => return Ok(()),
                Err(TransportError::Closed) => {
                    self.close();
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            }
        }
        if let Some(catalog) = &self.pending_skin_catalog {
            match self.transport.try_send(catalog) {
                Ok(()) => self.pending_skin_catalog = None,
                Err(TransportError::QueueFull) => return Ok(()),
                Err(TransportError::Closed) => {
                    self.close();
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            }
        }
        if let Some(frame) = self.climate_outbox.pending() {
            match self.transport.try_send(&ServerMessage::Climate(frame)) {
                Ok(()) => self.climate_outbox.sent(),
                Err(TransportError::QueueFull) => return Ok(()),
                Err(TransportError::Closed) => {
                    self.close();
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            }
        }
        if let Some(frame) = self.object_outbox.pending() {
            match self.transport.try_send(frame) {
                Ok(()) => self.object_outbox.sent(),
                Err(TransportError::QueueFull) => return Ok(()),
                Err(TransportError::Closed) => {
                    self.close();
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            }
        }
        if let Some(snapshot) = self.latest_snapshot.as_mut() {
            match send_snapshot(self.transport.as_mut(), snapshot) {
                Ok(()) => self.latest_snapshot = None,
                Err(TransportError::QueueFull) => {}
                Err(TransportError::Closed) => self.close(),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// Disconnect without mutating files or another thread's world.
    pub fn close(&mut self) {
        self.closed = true;
        if let Some(map) = self.map.take() {
            map.close(self.app.world_mut());
        }
        self.transport.close();
        self.reliable.clear();
        self.pending_skin_catalog = None;
        self.latest_snapshot = None;
        self.climate_outbox = Default::default();
        self.object_outbox = Default::default();
    }

    /// Whether the endpoint has ended (including an orderly quit after replies were sent).
    pub fn is_closed(&self) -> bool {
        self.closed
    }
    /// Read-only completed tick count for scheduling/reports.
    pub fn tick(&self) -> u64 {
        self.app.world().resource::<Environment>().tick()
    }

    /// Validate and apply external definitions at a step boundary without resetting state.
    /// Initial seed/hour/spawn/health/authority remain defaults for future world/character creation.
    pub fn reload_from_directory(&mut self, directory: &std::path::Path) -> Result<bool, SimError> {
        self.apply_definitions(SimulationData::from_directory(directory)?)
    }

    fn apply_definitions(&mut self, data: SimulationData) -> Result<bool, SimError> {
        data.validate()?;
        let world = self.app.world_mut();
        let loaded_skin = if let Some(entity) = world.resource::<Session>().player {
            let skin = world
                .get::<AuthoritativePlayer>(entity)
                .ok_or(SimError::Invariant("live appearance"))?
                .snapshot
                .skin;
            let canonical = data
                .skins
                .find(skin)
                .ok_or_else(|| SimError::Definition("Нельзя удалить используемый скин".into()))?;
            Some((entity, canonical.id))
        } else {
            None
        };
        let previous = world.resource::<Definitions>();
        let mut environment = world.resource::<Environment>().clone();
        let duration =
            if data.environment.day_duration_seconds != previous.environment.day_duration_seconds {
                data.environment.day_duration_seconds
            } else {
                environment.day_duration_seconds()
            };
        let multiplier = if data.environment.time_multiplier != previous.environment.time_multiplier
        {
            data.environment.time_multiplier
        } else {
            environment.time_multiplier()
        };
        environment.set_timing(duration, multiplier)?;
        let weather_changed = data.weather != previous.weather;
        if weather_changed {
            environment.set_weather_definition(data.weather.clone())?;
        }
        let next_limiter = if let Some(entity) = world.resource::<Session>().player {
            let mut limiter = world
                .get::<ChatRateLimiter>(entity)
                .ok_or(SimError::Invariant("chat limiter"))?
                .clone();
            limiter.reconfigure(data.conversation.definition().rate, environment.tick())?;
            Some((entity, limiter))
        } else {
            None
        };
        let arena = world.get_resource::<arena::InstalledArena>();
        let arena_changed = arena.is_some_and(|current| data.arena != current.definition);
        let arena_enabled = arena.is_some();
        let next_arena = if arena_changed {
            Some(arena::prepare_reload(world, data.arena.clone())?)
        } else {
            None
        };
        let previous_surfaces = world.resource::<vehicle_chassis::RoadSurfaces>();
        let next_surfaces = match (&next_arena, arena_enabled) {
            (Some(prepared), _) => vehicle_chassis::RoadSurfaces::prepare(
                &data.surfaces,
                prepared.surface_keys(),
                Some(previous_surfaces),
            )?,
            (None, true) => {
                let actual = arena::checked_reload_surfaces(world)?;
                vehicle_chassis::RoadSurfaces::prepare(
                    &data.surfaces,
                    actual
                        .iter()
                        .map(|surface| (surface.data_name.as_str(), surface.key)),
                    Some(previous_surfaces),
                )?
            }
            (None, false) => vehicle_chassis::RoadSurfaces::prepare(
                &map_collision::runtime::without_arena_bindings(&data.surfaces),
                [],
                Some(previous_surfaces),
            )?,
        };
        let surfaces_changed = &next_surfaces != previous_surfaces;
        let skin_changed = data.skins != previous.skins;
        let skin_revision = previous
            .skin_revision
            .saturating_add(u64::from(skin_changed));
        let stock_supplied = data.stock_chassis.is_some();
        let stock_chassis = data
            .stock_chassis
            .or_else(|| previous.stock_chassis.clone());
        let cargo_beds = if stock_supplied {
            data.cargo_beds
        } else {
            previous.cargo_beds.clone()
        };
        let front_seats = if stock_chassis == previous.stock_chassis {
            data.front_seats.or_else(|| previous.front_seats.clone())
        } else {
            data.front_seats
        };
        let changed_tuning = data.stock_tuning.is_some();
        let stock_tuning = if stock_chassis == previous.stock_chassis {
            data.stock_tuning.or_else(|| previous.stock_tuning.clone())
        } else {
            data.stock_tuning
        };
        let changed = data.environment != previous.environment
            || weather_changed
            || skin_changed
            || stock_chassis != previous.stock_chassis
            || cargo_beds != previous.cargo_beds
            || front_seats != previous.front_seats
            || changed_tuning
            || data.definition != previous.initial
            || data.strings != previous.strings
            || data.catalog != *world.resource::<CommandCatalog>()
            || data.conversation != *world.resource::<ConversationRules>()
            || data.character != *world.resource::<oren_characters::sim::CharacterDefinition>()
            || arena_changed
            || surfaces_changed;
        // All fallible validation has completed; replacement preserves identity/position/tick/RNG.
        world.insert_resource(environment);
        physics::apply_definition(world, data.character);
        if let Some(prepared) = next_arena {
            arena::install(world, prepared);
        }
        if arena_enabled {
            arena::set_traversal_barriers(world, &next_surfaces.definitions().blocked_climbs);
        }
        world.insert_resource(next_surfaces);
        world.insert_resource(data.catalog);
        world.insert_resource(data.conversation);
        if let Some((entity, limiter)) = next_limiter {
            world.entity_mut(entity).insert(limiter);
        }
        if let Some((entity, skin)) = loaded_skin
            && let Some(mut player) = world.get_mut::<AuthoritativePlayer>(entity)
        {
            player.snapshot.skin = skin;
        }
        world.insert_resource(Definitions {
            skins: data.skins,
            skin_revision,
            initial: data.definition,
            strings: data.strings,
            environment: data.environment,
            weather: data.weather,
            stock_chassis,
            cargo_beds,
            front_seats,
            stock_tuning,
        });
        Ok(changed)
    }

    fn poll_reload(&mut self) {
        let tick = self.tick();
        let result = self.watcher.as_mut().and_then(|watcher| watcher.poll(tick));
        let Some(result) = result else {
            return;
        };
        let message = match result {
            Ok(data) => match self.apply_definitions(data) {
                Ok(false) => return,
                Ok(true) => "Определения обновлены; текущее состояние мира сохранено.".to_owned(),
                Err(error) => format!("Замена определений отклонена: {error}"),
            },
            Err(error) => {
                format!("Повреждённые определения отклонены, действующие сохранены: {error}")
            }
        };
        if let Some(watcher) = self.watcher.as_ref() {
            watcher.record(tick, &message);
        }
    }
    /// Owned state for persistence/reporting; never exposes a mutable ECS reference.
    pub fn snapshot(&self) -> Result<WorldSnapshot, SimError> {
        self.snapshot_with_catalog(true)
    }

    /// Current server-owned climate, sampled from the simulation clock.
    pub fn climate(&self) -> Result<oren_env::ClimateSample, SimError> {
        Ok(self.app.world().resource::<Environment>().climate()?)
    }

    fn snapshot_with_catalog(&self, include_catalog: bool) -> Result<WorldSnapshot, SimError> {
        self.snapshot_from_climate(include_catalog, self.climate()?)
    }

    fn snapshot_from_climate(
        &self,
        include_catalog: bool,
        climate: oren_env::ClimateSample,
    ) -> Result<WorldSnapshot, SimError> {
        let world = self.app.world();
        let environment = world.resource::<Environment>();
        let (players, routes) = match world.resource::<Session>().player {
            Some(entity) => {
                let owner = world
                    .get::<AuthoritativePlayer>(entity)
                    .ok_or(SimError::Invariant("player entity"))?;
                let mut player = owner.snapshot();
                interactions::pose(world, &mut player);
                let route = owner.route_surface.and_then(|(serial, surface)| {
                    arena::route_provenance(world, entity, &player, serial, surface)
                });
                (vec![player], route.into_iter().collect())
            }
            None => (Vec::new(), Vec::new()),
        };
        let arena = world.get_resource::<arena::InstalledArena>();
        let mut surfaces = if arena.is_some() {
            arena::snapshots(world)?
        } else {
            Vec::new()
        };
        let vehicles = vehicle_world::snapshots(world, &mut surfaces)?;
        let vehicle_engines = vehicle_world::engine_samples(world, &vehicles, players.first());
        let vehicle_instruments =
            vehicle_world::vehicle_instruments(world, &vehicles, players.first());
        surfaces.sort_by_key(|surface| surface.key.id);

        let snapshot = WorldSnapshot {
            skin_catalog: include_catalog.then(|| world.resource::<Definitions>().skins.clone()),
            tick: environment.tick(),
            seed: environment.world_seed(),
            time_hour: environment.snapshot_hour(),
            atmosphere: Some(climate_replication::atmosphere(climate)),
            routes,
            players,
            vehicles,
            vehicle_engines,
            vehicle_instruments,
            arena: arena.map(|installed| installed.definition.clone()),
            surfaces,
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    /// Copy server-owned input evidence for the worker's report, without exposing mutable state.
    pub fn control_diagnostics(&self) -> Result<Option<ControlDiagnostics>, SimError> {
        let world = self.app.world();
        let Some(entity) = world.resource::<Session>().player else {
            return Ok(None);
        };
        let player = world
            .get::<AuthoritativePlayer>(entity)
            .ok_or(SimError::Invariant("control diagnostics player"))?;
        Ok(Some(ControlDiagnostics {
            last_input: player.input,
            last_sequence: player.last_input_sequence,
            accepted_inputs: player.accepted_inputs,
            observed_movement: player.observed_movement,
            observed_fire: player.observed_fire,
        }))
    }
}

fn send_snapshot(
    transport: &mut dyn Transport<Outbound = ServerMessage, Inbound = ClientMessage>,
    message: &mut ServerMessage,
) -> Result<(), TransportError> {
    loop {
        let result = transport.try_send(message);
        if !matches!(
            result,
            Err(TransportError::Protocol(
                ProtocolError::PacketTooLarge { .. }
            ))
        ) {
            return result;
        }
        let ServerMessage::Snapshot(frame) = message else {
            return result;
        };
        // Retry only an unsent oversized frame. Retain the local instruments
        // before considering the optional audio of up to eight nearby cars.
        if !frame.vehicle_engines.is_empty() {
            frame.vehicle_engines.clear();
        } else if frame.vehicle_instruments.take().is_none() {
            return result;
        }
    }
}

fn process_intents(world: &mut World) {
    let mut players = world.query::<&mut AuthoritativePlayer>();
    for mut player in players.iter_mut(world) {
        player.pressed_inputs = InputEdges::default();
    }
    loop {
        let message = world.resource_mut::<Intents>().0.pop_front();
        let Some(message) = message else {
            break;
        };
        if world.resource::<Session>().closing {
            continue;
        }
        if let Err(error) = process_message(world, message) {
            world.resource_mut::<CoreFault>().0 = Some(error);
            break;
        }
    }
}

fn emit(world: &mut World, message: ServerMessage) {
    world.resource_mut::<Outputs>().0.push_back(message);
}
/// Put the player back as saved: skin now, place by a map transfer (true)
/// or directly in the arena (false).
pub(crate) fn restore_saved_player(
    world: &mut World,
    saved: &world_save::SavedPlayer,
) -> Result<bool, SimError> {
    let entity = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("load player session"))?;
    let skin_known = world
        .resource::<Definitions>()
        .skins
        .find(saved.skin)
        .is_some();
    if map_travel::queue_saved(world, saved.position)? {
        if skin_known && let Some(mut player) = world.get_mut::<AuthoritativePlayer>(entity) {
            player.snapshot.skin = saved.skin;
        }
        return Ok(true);
    }
    if let Some(mut position) = world.get_mut::<avian3d::prelude::Position>(entity) {
        position.0 = bevy_math::Vec3::from_array(saved.position);
    }
    if let Some(mut velocity) = world.get_mut::<avian3d::prelude::LinearVelocity>(entity) {
        velocity.0 = bevy_math::Vec3::ZERO;
    }
    if let Some(mut player) = world.get_mut::<AuthoritativePlayer>(entity) {
        player.snapshot.position = saved.position;
        // The old support is elsewhere now; the next step finds the new one.
        player.snapshot.ground_support = None;
        player.snapshot.grounded = false;
        player.route_surface = None;
        if skin_known {
            player.snapshot.skin = saved.skin;
        }
    }
    Ok(false)
}

fn system_line(world: &mut World, text: String) {
    let metadata = oren_shared::ChatMetadata {
        time: event_time(world),
        audience: None,
    };
    emit(
        world,
        ServerMessage::Event(GameEvent::ChatLine {
            sender: None,
            kind: ChatKind::System,
            text,
            metadata,
        }),
    );
}

fn event_time(world: &World) -> oren_shared::EventTime {
    let clock = world.resource::<Environment>();
    oren_shared::EventTime {
        tick: clock.tick(),
        time_hour: clock.snapshot_hour(),
    }
}

fn process_message(world: &mut World, message: ClientMessage) -> Result<(), SimError> {
    match message {
        ClientMessage::Hello { name } => {
            if world.resource::<Session>().player.is_some() {
                let reason = world
                    .resource::<Definitions>()
                    .strings
                    .duplicate_hello
                    .clone();
                emit(world, ServerMessage::Disconnected { reason });
                world.resource_mut::<Session>().closing = true;
                return Ok(());
            }
            let (player, character, entity) = {
                let mut session = world.resource_mut::<Session>();
                let player = PlayerId::new(session.ids.allocate()?.get())
                    .ok_or(SimError::Invariant("PlayerId"))?;
                let character = CharacterId::new(session.ids.allocate()?.get())
                    .ok_or(SimError::Invariant("CharacterId"))?;
                (player, character, session.ids.allocate()?)
            };
            let initial = world.resource::<Definitions>().initial.clone();
            let identity = PlayerIdentity {
                player,
                character,
                entity,
                name,
                permission: initial.permission,
            };
            let skin = world
                .resource::<Definitions>()
                .skins
                .starter_for(identity.permission)
                .ok_or(SimError::Invariant("appearance starter skin"))?;
            let saved_look = world
                .resource::<looks::LookBook>()
                .looks
                .get(&identity.name)
                .cloned()
                .unwrap_or_default();
            let snapshot = PlayerSnapshot {
                water: None,
                low_ledge: None,
                motion: None,
                ground_support: None,
                skin,
                look: saved_look,
                standing_height: world
                    .resource::<oren_characters::sim::CharacterDefinition>()
                    .height,
                identity: identity.clone(),
                position: initial.spawn_position,
                velocity: [0.0; 3],
                body_yaw: initial.spawn_yaw,
                health: initial.initial_health,
                armour: initial.initial_armour,
                grounded: false,
                crouched: false,
                stamina: 1.0,
                capsule_height: world
                    .resource::<oren_characters::sim::CharacterDefinition>()
                    .height,
                capsule_radius: world
                    .resource::<oren_characters::sim::CharacterDefinition>()
                    .radius,
            };
            snapshot.validate()?;
            let limiter = ChatRateLimiter::new(
                world.resource::<ConversationRules>().definition().rate,
                world.resource::<Environment>().tick(),
            )?;
            let collider = world
                .resource::<oren_characters::sim::CharacterDefinition>()
                .capsule(false)?;
            let motor = oren_characters::sim::CharacterMotor::new(
                initial.initial_health,
                initial.initial_armour,
                initial.spawn_yaw,
            )?;
            let equipment = world
                .resource::<weapon_inventory::StartingCatalog>()
                .new_inventory();
            let entity = world
                .spawn((
                    AuthoritativePlayer {
                        snapshot,
                        route_surface: None,
                        input: PlayerInput::default(),
                        last_input_sequence: None,
                        accepted_inputs: 0,
                        observed_movement: false,
                        observed_fire: false,
                        sprint_suppressed: false,
                        pressed_inputs: InputEdges::default(),
                    },
                    limiter,
                    motor,
                    equipment,
                    collider,
                    avian3d::prelude::Position(bevy_math::Vec3::from_array(initial.spawn_position)),
                ))
                .id();
            world.resource_mut::<Session>().player = Some(entity);
            emit(world, ServerMessage::Connected(identity));
        }
        ClientMessage::Command(request) => process_command(world, request)?,
        ClientMessage::MapTravel(request) => map_travel::receive(world, request),
        ClientMessage::Disconnect => {
            let reason = world.resource::<Definitions>().strings.disconnected.clone();
            emit(world, ServerMessage::Disconnected { reason });
            world.resource_mut::<Session>().closing = true;
        }
        other => {
            let Some(entity) = world.resource::<Session>().player else {
                let text = world
                    .resource::<Definitions>()
                    .strings
                    .handshake_required
                    .clone();
                system_line(world, text);
                return Ok(());
            };
            match other {
                ClientMessage::PlayerInput { sequence, input } => {
                    let input = interactions::input(world, entity, input);
                    let mut player = world
                        .get_mut::<AuthoritativePlayer>(entity)
                        .ok_or(SimError::Invariant("input player"))?;
                    if player
                        .last_input_sequence
                        .is_none_or(|previous| sequence > previous)
                    {
                        let previous = player.input;
                        player.pressed_inputs.record_rising(&previous, &input);
                        player.input = input;
                        player.last_input_sequence = Some(sequence);
                        player.accepted_inputs = player.accepted_inputs.saturating_add(1);
                        player.observed_movement |= input.movement != [0.0; 2];
                        player.observed_fire |= input.fire;
                    }
                }
                ClientMessage::SetLook(look) => {
                    look.validate()?;
                    let mut player = world
                        .get_mut::<AuthoritativePlayer>(entity)
                        .ok_or(SimError::Invariant("look player"))?;
                    player.snapshot.look = look.clone();
                    let name = player.snapshot.identity.name.clone();
                    let mut book = world.resource_mut::<looks::LookBook>();
                    book.looks.insert(name, look);
                    book.dirty = true;
                }
                ClientMessage::VehicleInput {
                    sequence,
                    vehicle,
                    input,
                } => {
                    vehicle_world::riding::input(world, entity, vehicle, sequence, input)?;
                }
                ClientMessage::VehicleAction { sequence, action } => {
                    if accept_vehicle_interaction(world, sequence) {
                        match vehicle_world::riding::action(world, entity, action) {
                            Ok(text) | Err(SimError::Gameplay(text)) => system_line(world, text),
                            Err(error) => return Err(error),
                        }
                    }
                }
                ClientMessage::SetVehicle { sequence, choice } => {
                    if accept_vehicle_interaction(world, sequence) {
                        match vehicle_world::configure(world, entity, choice) {
                            Ok(text) | Err(SimError::Gameplay(text)) => system_line(world, text),
                            Err(error) => return Err(error),
                        }
                    }
                }
                ClientMessage::Chat(message) => {
                    let decision = conversation::spend_token(world, entity)?;
                    if decision.accepted {
                        conversation::publish(world, ChatKind::Speech, &message.text)?;
                    } else if decision.notify {
                        let text = world
                            .resource::<ConversationRules>()
                            .spam_notice(decision.retry_ticks);
                        system_line(world, text);
                    }
                }
                _ => return Err(SimError::Invariant("message dispatch")),
            }
        }
    }
    Ok(())
}

fn accept_vehicle_interaction(world: &mut World, sequence: u64) -> bool {
    let mut session = world.resource_mut::<Session>();
    if session
        .last_vehicle_action
        .is_some_and(|previous| sequence <= previous)
    {
        return false;
    }
    session.last_vehicle_action = Some(sequence);
    true
}

fn process_command(world: &mut World, request: CommandRequest) -> Result<(), SimError> {
    let request_id = request.request_id;
    let mut visible = true;
    let reply = if let Some(entity) = world.resource::<Session>().player {
        let permission = world
            .get::<AuthoritativePlayer>(entity)
            .ok_or(SimError::Invariant("command player"))?
            .snapshot
            .identity
            .permission;
        if world
            .resource::<Session>()
            .last_command
            .is_some_and(|previous| request_id <= previous)
        {
            let decision = conversation::spend_token(world, entity)?;
            if decision.accepted {
                Err(world
                    .resource::<Definitions>()
                    .strings
                    .stale_command
                    .clone())
            } else {
                visible = decision.notify;
                Err(world
                    .resource::<ConversationRules>()
                    .spam_notice(decision.retry_ticks))
            }
        } else {
            world.resource_mut::<Session>().last_command = Some(request_id);
            let parsed = world
                .resource::<CommandCatalog>()
                .parse(&request, permission);
            let installed = if let Ok(command) = &parsed {
                Some(
                    world
                        .resource::<Handlers>()
                        .0
                        .get(command.handler())
                        .copied()
                        .ok_or(SimError::Invariant("registered handler"))?,
                )
            } else {
                None
            };
            let decision = if installed.is_some_and(|handler| handler.rate_exempt) {
                None
            } else {
                Some(conversation::spend_token(world, entity)?)
            };
            if let Some(decision) = decision.filter(|decision| !decision.accepted) {
                visible = decision.notify;
                Err(world
                    .resource::<ConversationRules>()
                    .spam_notice(decision.retry_ticks))
            } else {
                match (parsed, installed) {
                    (Ok(command), Some(handler)) => match (handler.execute)(world, &command) {
                        Ok(text) => {
                            visible = handler.reply_visible;
                            Ok(text)
                        }
                        Err(error) => Err(error.to_string()),
                    },
                    (Err(error), _) => Err(world
                        .resource::<Definitions>()
                        .strings
                        .command_errors
                        .format(&error)),
                    _ => return Err(SimError::Invariant("parsed handler")),
                }
            }
        }
    } else {
        Err(world
            .resource::<Definitions>()
            .strings
            .handshake_required
            .clone())
    };
    let (success, text) = match reply {
        Ok(text) => (true, text),
        Err(text) => (false, text),
    };
    let time = event_time(world);
    emit(
        world,
        ServerMessage::Event(GameEvent::CommandReply {
            request_id,
            success,
            text,
            visible,
            time,
        }),
    );
    if world.resource::<Session>().closing {
        let reason = world.resource::<Definitions>().strings.disconnected.clone();
        emit(world, ServerMessage::Disconnected { reason });
    }
    Ok(())
}
