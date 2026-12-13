//! Client-only meshes for the verified map shared with the embedded simulation.

mod bus_stops;
mod camera;
mod roofs;
pub(crate) use camera::{MapCameraQuery, Soundscape};
mod facades;
mod finish;
mod geometry;
mod ground_cover;
pub(crate) mod loading;
mod ocean;
mod plaques;
mod rain;
mod ripples;
mod shadow_cleanup;
mod shop_signs;
pub(crate) mod shoreline;
mod street_lamps;
mod trees;

pub(crate) use facades::open_config as open_facades;

use crate::{
    arena_view::{FollowCamera, FollowCameraStep},
    replication::ClientWorld,
    sky_view::{SkySurfaceClimate, SkyVisualStep},
    surface_textures::SurfaceTextures,
};
use bevy::{
    asset::RenderAssetUsages,
    ecs::system::SystemParam,
    light::NotShadowCaster,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use finish::MapSurfaceMaterials;
use oren_mapgen::{
    chunks::{ChunkId, PointMm},
    material::MapMaterial,
    projection::HorizontalPoint,
    storage::{MapStorage, facades::FacadeStorage, ground_cover::GroundCoverStorage},
    streaming::{Interests, Level, Stream},
    tile_data::Tile,
};
use oren_sim::{MapRuntimeConfig, VerifiedMap, map_collision::TileCameraCollision};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    sync::{Arc, mpsc},
    thread,
};
use tracing::{debug, info, warn};

const BUILD_LIMIT: usize = 2;

/// Semantic surface families for the primary-city first frame.
#[derive(Clone, Copy, Component)]
pub(crate) enum StartupSurface {
    Ground,
    Road,
    Building,
    Window,
    Other,
}

impl StartupSurface {
    fn from_material(kind: MapMaterial) -> Self {
        match kind {
            MapMaterial::Terrain | MapMaterial::Green => Self::Ground,
            MapMaterial::Road => Self::Road,
            MapMaterial::BuildingWall | MapMaterial::BuildingRoof => Self::Building,
            _ => Self::Other,
        }
    }
}

pub(crate) fn open(
    root: &Path,
    settings: &Path,
) -> Result<VerifiedMap, Box<dyn std::error::Error>> {
    let root = root.canonicalize()?;
    let path = root.join(settings).canonicalize()?;
    if !path.starts_with(&root) {
        return Err("Конфигурация карты находится вне игры".into());
    }
    let map = MapRuntimeConfig::from_ron(&fs::read_to_string(path)?)?.open_pinned(&root)?;
    info!(
        index_sha256 = map.storage().index_sha256(),
        "Подключена проверенная карта"
    );
    Ok(map)
}

pub(crate) fn install(
    app: &mut App,
    root: &Path,
    map: &VerifiedMap,
    facades: Option<FacadeStorage>,
) -> io::Result<()> {
    let window_materials = facades
        .as_ref()
        .map(|_| facades::WindowMaterials::create(app.world_mut()))
        .transpose()?;
    let storage = map.storage();
    let ground = GroundCoverStorage::open_for_map(root, &storage)?;
    if ground.is_some() && !app.world().contains_resource::<Assets<Image>>() {
        return Err(io::Error::other(
            "Ресурс текстур для слоя покрытия грунта недоступен",
        ));
    }
    let plaque_materials = plaques::Materials::load(app.world_mut(), &storage, facades.as_ref());
    let (shops, shop_finish) =
        shop_signs::load(app.world_mut(), root, &storage.index().source.sha256);
    let stream = Stream::start(Arc::clone(&storage))?;
    let builder = MeshBuilder::start_with_root(
        facades,
        Some(Arc::clone(&storage)),
        ground,
        shops,
        Some(root),
    )?;
    let mut materials = MapSurfaceMaterials::default();
    ocean::install(app.world_mut(), &storage, &mut materials)?;
    ripples::install(app.world_mut(), &mut materials);
    rain::install(app);
    shadow_cleanup::install(app);
    app.insert_non_send(MapView {
        stream,
        builder,
        spawn: map.spawn_tile(),
        grove_lods: trees::GroveLods::default(),
        active: BTreeMap::new(),
        waiting: BTreeMap::new(),
        failed: BTreeMap::new(),
        read_failures: BTreeSet::new(),
        materials,
        ground: ground_cover::Materials::default(),
        window_materials,
        plaque_materials,
        shop_finish,
        lamps: street_lamps::Lamps::default(),
        trees: trees::Trees::default(),
        bus_stops: bus_stops::BusStopSigns::default(),
    })
    .add_systems(
        Update,
        map_view
            .in_set(MapVisualStep)
            .after(FollowCameraStep)
            .after(SkyVisualStep),
    )
    .add_systems(
        Update,
        (
            street_lamps::lighting::update,
            facades::porches::illuminate,
            rain::draw,
            ripples::update,
        )
            .after(MapVisualStep),
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub(crate) struct MapVisualStep;

/// Live surface entities used to place tracks on the current snow-covered tile.
pub(crate) fn flight_tile(world: &World, id: ChunkId) -> Option<(Level, Vec<Entity>)> {
    let tile = world.get_non_send::<MapView>()?.active.get(&id)?;
    Some((
        tile.level,
        tile.parts.iter().map(|(entity, _)| *entity).collect(),
    ))
}

/// The registered stock material for a streamed map surface.
pub(crate) fn registered_surface(
    world: &World,
    kind: MapMaterial,
) -> Option<&Handle<StandardMaterial>> {
    world
        .get_non_send::<MapView>()?
        .materials
        .registered_chunk(kind)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BuildLod {
    level: Level,
    grove: Level,
    reuse_grove: bool,
}

impl From<Level> for BuildLod {
    fn from(level: Level) -> Self {
        Self {
            level,
            grove: level,
            reuse_grove: false,
        }
    }
}

type TileKey = (ChunkId, BuildLod);
type BuiltTile = (TileKey, io::Result<PreparedTile>);

struct MeshBuilder {
    ready: mpsc::Receiver<BuiltTile>,
    queue: Option<mpsc::SyncSender<(TileKey, Arc<Tile>)>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl MeshBuilder {
    fn start_with_root(
        facades: Option<FacadeStorage>,
        map: Option<Arc<MapStorage>>,
        ground: Option<GroundCoverStorage>,
        shops: shop_signs::Catalogue,
        root: Option<&Path>,
    ) -> io::Result<Self> {
        let root = root.map(Path::to_path_buf);
        let (queue, input) = mpsc::sync_channel::<(TileKey, Arc<Tile>)>(BUILD_LIMIT);
        let (output, ready) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("oren-map-mesh".into())
            .spawn(move || {
                let housing = facades::housing::Catalogue::load(
                    root.as_deref(),
                    map.as_deref(),
                    facades.as_ref(),
                );
                let porches = facades::porches::Catalogue::load(root.as_deref(), map.as_deref());
                let panel_walls = match facades::wall_finish::Catalogue::load(facades.as_ref()) {
                    Ok(walls) => walls,
                    Err(error) => {
                        warn!(%error, "Не удалось прочитать данные для материала стен");
                        facades::wall_finish::Catalogue::default()
                    }
                };
                let mut roof_cache = roofs::Cache::default();
                while let Ok((key, tile)) = input.recv() {
                    let mut prepared = prepare_tile(
                        &tile,
                        key.1,
                        map.as_deref().map(|map| (map, &mut roof_cache)),
                    )
                    .and_then(|mut prepared| {
                        if let Some(layer) = &ground {
                            prepared.ground =
                                ground_cover::prepare(layer, key.0, &mut prepared.parts)?;
                        }
                        Ok(prepared)
                    });
                    if let Ok(result) = &mut prepared {
                        result.shops = shops.prepare(&tile, key.1.level);
                        result.panel_wall = panel_walls.take(key.0, &mut result.parts);
                        let sites = porches.sites(key.0, key.1.level);
                        match facades::near_meshes(
                            facades.as_ref(),
                            map.as_deref(),
                            key.0,
                            key.1.level,
                            Some((&housing, &tile, sites)),
                        ) {
                            Ok(windows) => {
                                result.windows = windows;
                                if facades.is_some() {
                                    result.porches = facades::porches::prepare(sites);
                                }
                            }
                            Err(error) => warn!(id = ?key.0, %error, "Фасады тайла отклонены"),
                        }
                        if let Some(map) = map.as_deref() {
                            match plaques::prepare(
                                map,
                                facades.as_ref(),
                                &tile,
                                key.1.level,
                                result.origin,
                            ) {
                                Ok(plaque) => result.plaque = plaque,
                                Err(error) => {
                                    warn!(id = ?key.0, %error, "Адресная табличка отклонена")
                                }
                            }
                        }
                    }
                    if output.send((key, prepared)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            ready,
            queue: Some(queue),
            worker: Some(worker),
        })
    }

    fn request(
        &self,
        (id, lod): (ChunkId, impl Into<BuildLod>),
        tile: Arc<Tile>,
    ) -> io::Result<bool> {
        let key = (id, lod.into());
        let queue = self.queue.as_ref().ok_or_else(builder_closed)?;
        match queue.try_send((key, tile)) {
            Ok(()) => Ok(true),
            Err(mpsc::TrySendError::Full(_)) => Ok(false),
            Err(mpsc::TrySendError::Disconnected(_)) => Err(builder_closed()),
        }
    }

    fn receive(&self) -> io::Result<Option<BuiltTile>> {
        match self.ready.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(builder_closed()),
        }
    }
}

impl Drop for MeshBuilder {
    fn drop(&mut self) {
        self.queue.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn builder_closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "Сборка визуальной карты завершилась",
    )
}

struct PreparedTile {
    origin: Vec3,
    shoreline: shoreline::Water,
    parts: Vec<(MapMaterial, Mesh)>,
    pavers: Option<Mesh>,
    ground: Option<ground_cover::Prepared>,
    windows: Vec<(facades::FacadeFinish, Mesh)>,
    porches: Option<(Mesh, facades::porches::Lenses)>,
    plaque: Option<(plaques::Kind, Mesh)>,
    shops: Option<Mesh>,
    panel_wall: Option<Mesh>,
    triangles: usize,
    lamps: Vec<street_lamps::Site>,
    trees: Vec<trees::Site>,
    grove: Option<trees::Grove>,
    bus_stops: Vec<bus_stops::Site>,
    rain_shelter: Option<rain::Shelter>,
    camera: Option<TileCameraCollision>,
}

fn prepare_tile(
    tile: &Tile,
    lod: impl Into<BuildLod>,
    context: Option<(&MapStorage, &mut roofs::Cache)>,
) -> io::Result<PreparedTile> {
    let (map, mut roofs) = context.unzip();
    let lod = lod.into();
    let level = lod.level;
    let geometry = geometry::prepare(tile, level)?;
    let mut triangles = 0;
    let mut mesh_for = |material, mut source: geometry::SurfaceMesh| {
        triangles += source.indices.len() / 3;
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        if let Some(uvs) = geometry::ground_texture_uvs(tile.id, material, &source.positions) {
            mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
        }
        if material == MapMaterial::Water {
            ripples::surface(&mut mesh, &source.positions);
        }
        if material == MapMaterial::BuildingRoof {
            let colors = roofs::roof_colors(tile.id, &mut source, map.zip(roofs.as_deref_mut()));
            mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
        }
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, source.positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, source.normals);
        mesh.insert_indices(Indices::U32(source.indices));
        mesh
    };
    let parts = geometry
        .materials
        .into_iter()
        .map(|(kind, source)| (kind, mesh_for(kind, source)))
        .collect();
    // Both road finishes use a two-metre repeat in metric world coordinates.
    let pavers = geometry
        .pavers
        .map(|source| mesh_for(MapMaterial::Road, source));
    let camera = if level == Level::Near {
        match TileCameraCollision::from_verified_tile(tile) {
            Ok(collision) => Some(collision),
            Err(error) => {
                warn!(id = ?tile.id, %error, "Коллизия камеры тайла отклонена");
                None
            }
        }
    } else {
        None
    };
    Ok(PreparedTile {
        origin: Vec3::from_array(geometry.origin),
        shoreline: shoreline::prepare(tile, level),
        parts,
        pavers,
        ground: None,
        windows: Vec::new(),
        porches: None,
        plaque: None,
        shops: None,
        panel_wall: None,
        triangles,
        lamps: street_lamps::prepare(tile, level),
        trees: trees::prepare(tile, level),
        grove: if lod.reuse_grove {
            None
        } else {
            trees::grove(tile, lod.grove)
        },
        bus_stops: bus_stops::prepare(tile, level, map),
        rain_shelter: (level == Level::Near).then(|| rain::Shelter::from_signed_tile(tile)),
        camera,
    })
}

struct MapView {
    stream: Stream,
    builder: MeshBuilder,
    spawn: ChunkId,
    grove_lods: trees::GroveLods,
    active: BTreeMap<ChunkId, RenderedTile>,
    waiting: BTreeMap<ChunkId, Level>,
    failed: BTreeMap<ChunkId, BuildLod>,
    read_failures: BTreeSet<ChunkId>,
    materials: MapSurfaceMaterials,
    ground: ground_cover::Materials,
    window_materials: Option<facades::WindowMaterials>,
    plaque_materials: plaques::Materials,
    shop_finish: shop_signs::Finish,
    lamps: street_lamps::Lamps,
    trees: trees::Trees,
    bus_stops: bus_stops::BusStopSigns,
}

struct RenderedTile {
    level: Level,
    grove_level: Level,
    parts: Vec<(Entity, Handle<Mesh>)>,
    windows: Vec<(Entity, Handle<Mesh>)>,
    plaque: Option<(Entity, Handle<Mesh>)>,
    shops: Option<(Entity, Handle<Mesh>)>,
    lamps: Vec<Entity>,
    trees: Vec<Entity>,
    /// Merged yard trees: entities and meshes owned by this tile.
    grove: Vec<(Entity, Handle<Mesh>)>,
    bus_stops: Vec<Entity>,
    rain_shelter: Option<rain::Shelter>,
    camera: Option<TileCameraCollision>,
}

#[derive(SystemParam)]
struct Scene<'w, 's> {
    commands: Commands<'w, 's>,
    city: Option<ResMut<'w, crate::city_map::CityMap>>,
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
    images: Option<ResMut<'w, Assets<Image>>>,
    surface_textures: Option<Res<'w, SurfaceTextures>>,
}

fn map_view(
    mut view: NonSendMut<MapView>,
    game: Res<ClientWorld>,
    climate: Res<SkySurfaceClimate>,
    camera: Query<&Transform, With<FollowCamera>>,
    time: Res<Time<Real>>,
    mut scene: Scene,
) -> Result {
    let focus = if game.identity.is_some() {
        camera
            .single()
            .ok()
            .and_then(|camera| camera_tile(camera.translation).map(|id| (id, camera.translation.y)))
    } else {
        None
    }
    .unwrap_or((view.spawn, 0.));
    view.materials.update(climate.layers, &mut scene.materials);
    view.trees.season(
        game.snapshots.latest(),
        climate.layers.ground.snow,
        &mut scene.materials,
    );
    let ground_finish = view.materials.ground_finish();
    if let Some(images) = scene.images.as_deref_mut() {
        view.ground
            .update(ground_finish, images, &mut scene.materials);
    }
    if let Some(materials) = &mut view.window_materials {
        if let Some(images) = scene.images.as_deref_mut() {
            materials.weather(climate.layers, images);
        }
        materials.update(climate.sun_elevation_degrees, &mut scene.materials);
    }
    view.shop_finish
        .update(climate.sun_elevation_degrees, &mut scene.materials);
    view.lamps.update(
        climate.sun_elevation_degrees,
        time.delta_secs(),
        &mut scene.materials,
    );
    view.poll(focus.0, focus.1, &mut scene)?;
    Ok(())
}

fn camera_tile(position: Vec3) -> Option<ChunkId> {
    PointMm::from_projection(HorizontalPoint {
        x_m: f64::from(position.x),
        z_m: f64::from(position.z),
    })
    .map(ChunkId::containing)
}

impl MapView {
    fn build_lod(&self, id: ChunkId, level: Level) -> BuildLod {
        let grove = self.grove_lods.level(id, level);
        BuildLod {
            level,
            grove,
            reuse_grove: self
                .active
                .get(&id)
                .is_some_and(|tile| tile.grove_level == grove && !tile.grove.is_empty()),
        }
    }

    fn poll(&mut self, center: ChunkId, camera_y: f32, scene: &mut Scene) -> io::Result<()> {
        self.stream.update(Interests {
            camera: Some(center),
            player: None,
            destination: None,
        })?;
        self.grove_lods.update(&self.stream, camera_y);
        let ground = &mut self.ground;
        self.active.retain(|id, tile| {
            let keep = self.stream.render_level(*id).is_some();
            if !keep {
                retire(scene, tile);
                if let Some(city) = scene.city.as_deref_mut() {
                    city.shoreline.retire(*id);
                }
                ground.remove(*id, scene.images.as_deref_mut(), &mut scene.materials);
            }
            keep
        });
        self.failed.retain(|&id, lod| {
            self.stream.render_level(id) == Some(lod.level)
                && self.grove_lods.level(id, lod.level) == lod.grove
        });
        self.read_failures
            .retain(|id| self.stream.failures().contains_key(id));
        for (&id, error) in self.stream.failures() {
            if self.read_failures.insert(id) {
                warn!(?id, %error, "Визуальный тайл карты отклонён");
            }
        }

        // A late result may not replace a newer visible level. Keep the previous
        // complete tile until the full replacement is ready.
        if let Some(((id, lod), result)) = self.builder.receive()? {
            self.waiting.remove(&id);
            if self.stream.render_level(id) == Some(lod.level)
                && self.build_lod(id, lod.level) == lod
            {
                match result {
                    Ok(tile) => self.publish(id, lod, tile, scene)?,
                    Err(error) => {
                        self.failed.insert(id, lod);
                        warn!(?id, ?lod, %error, "Не готов визуальный меш карты");
                    }
                }
            }
        }
        if self.waiting.len() == BUILD_LIMIT {
            return Ok(());
        }
        let next = self
            .stream
            .ready()
            .filter_map(|(id, use_for, tile)| {
                let level = use_for.render?;
                let grove = self.grove_lods.level(id, level);
                if self.active.get(&id).is_some_and(|rendered| {
                    rendered.level == level && rendered.grove_level == grove
                }) || self.waiting.contains_key(&id)
                {
                    return None;
                }
                let lod = self.build_lod(id, level);
                (self.failed.get(&id) != Some(&lod)).then_some((id, lod, tile))
            })
            .min_by_key(|(id, _, _)| (id.x.abs_diff(center.x).max(id.z.abs_diff(center.z)), *id));
        if let Some((id, lod, tile)) = next
            && self.builder.request((id, lod), Arc::clone(tile))?
        {
            self.waiting.insert(id, lod.level);
        }
        Ok(())
    }

    fn publish(
        &mut self,
        id: ChunkId,
        lod: BuildLod,
        tile: PreparedTile,
        scene: &mut Scene,
    ) -> io::Result<()> {
        let level = lod.level;
        let (painted_parts, paint) = if let Some(ground) = tile.ground {
            let images = scene
                .images
                .as_deref_mut()
                .ok_or_else(|| io::Error::other("Текстуры покрытия грунта недоступны"))?;
            let paint = self
                .ground
                .bind(id, ground.mask, images, &mut scene.materials);
            (ground.parts, Some(paint))
        } else {
            self.ground
                .remove(id, scene.images.as_deref_mut(), &mut scene.materials);
            (Vec::new(), None)
        };
        let mut reused = None;
        if let Some(mut previous) = self.active.remove(&id) {
            // Same verified tile and identical grove detail: these exact mesh
            // assets and both entities remain valid across the tile LOD swap.
            if lod.reuse_grove {
                reused = Some(std::mem::take(&mut previous.grove));
            }
            retire(scene, &previous);
        }
        let mut parts = Vec::with_capacity(
            tile.parts.len() + painted_parts.len() + usize::from(tile.pavers.is_some()),
        );
        let textures = scene.surface_textures.as_deref();
        let surfaces = tile
            .parts
            .into_iter()
            .map(|(kind, mesh)| (kind, mesh, false, None))
            .chain(
                tile.pavers
                    .into_iter()
                    .map(|mesh| (MapMaterial::Road, mesh, true, None)),
            )
            .chain(
                painted_parts
                    .into_iter()
                    .map(|(kind, mesh)| (kind, mesh, false, paint.clone())),
            );
        for (kind, value, is_paving_stones, paint) in surfaces {
            let material = if let Some(paint) = paint {
                paint
            } else if is_paving_stones {
                self.materials
                    .for_pavers(scene.images.as_deref_mut(), &mut scene.materials)
            } else {
                let albedo = textures.and_then(|textures| match kind {
                    MapMaterial::Road | MapMaterial::Sidewalk => Some(textures.grain_albedo()),
                    MapMaterial::Green => textures.grass_albedo(),
                    _ => None,
                });
                self.materials.for_chunk(kind, albedo, &mut scene.materials)
            };
            let mesh = scene.meshes.add(value);
            let mut entity = scene.commands.spawn((
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material),
                Transform::from_translation(tile.origin),
                StartupSurface::from_material(kind),
            ));
            if kind == MapMaterial::Water {
                entity.insert(ripples::Sheet);
            }
            parts.push((entity.id(), mesh));
        }
        if let Some(panel) = tile.panel_wall {
            let material = self
                .materials
                .for_panel_wall(scene.surface_textures.as_deref(), &mut scene.materials);
            let mesh = scene.meshes.add(panel);
            let entity = scene
                .commands
                .spawn((
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(material),
                    StartupSurface::Building,
                    Transform::from_translation(tile.origin),
                ))
                .id();
            parts.push((entity, mesh));
        }
        let mut windows = Vec::with_capacity(tile.windows.len());
        if let Some(materials) = &self.window_materials {
            if let Some((geometry, lenses)) = tile.porches {
                let mesh = scene.meshes.add(geometry);
                let entity = scene
                    .commands
                    .spawn((
                        Name::new("Входы в жилые дома"),
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(materials.porch.clone()),
                        Transform::from_translation(tile.origin),
                        StartupSurface::Building,
                        lenses,
                    ))
                    .id();
                parts.push((entity, mesh));
            }
            for (finish, value) in tile.windows {
                let mesh = scene.meshes.add(value);
                let entity = scene
                    .commands
                    .spawn((
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(materials.material(finish)),
                        Transform::from_translation(tile.origin),
                        match finish {
                            facades::FacadeFinish::Window(_) => StartupSurface::Window,
                            facades::FacadeFinish::Entry => StartupSurface::Building,
                        },
                        NotShadowCaster,
                    ))
                    .id();
                windows.push((entity, mesh));
            }
        }
        let lamps = self.lamps.spawn(tile.lamps, tile.origin, scene);
        let trees = self.trees.spawn(tile.trees, tile.origin, scene);
        let grove =
            reused.unwrap_or_else(|| self.trees.spawn_grove(tile.grove, tile.origin, scene));
        let bus_stops = self.bus_stops.spawn(tile.bus_stops, tile.origin, scene);
        let shops = tile.shops.and_then(|value| {
            let material = self.shop_finish.material.clone()?;
            let mesh = scene.meshes.add(value);
            let entity = scene
                .commands
                .spawn((
                    Name::new(format!("Вывески магазинов [{}, {}]", id.x, id.z)),
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(material),
                    Transform::from_translation(tile.origin),
                    NotShadowCaster,
                ))
                .id();
            Some((entity, mesh))
        });
        let plaque = tile.plaque.and_then(|(kind, value)| {
            let material = self.plaque_materials.get(kind)?;
            let mesh = scene.meshes.add(value);
            let entity = scene
                .commands
                .spawn((
                    Name::new(format!("city-plaque-osm-way-{}", kind.way())),
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(material),
                    Transform::from_translation(tile.origin),
                    NotShadowCaster,
                ))
                .id();
            Some((entity, mesh))
        });
        if let Some(city) = scene.city.as_deref_mut() {
            city.shoreline.publish(id, tile.shoreline);
        }
        self.active.insert(
            id,
            RenderedTile {
                level,
                grove_level: lod.grove,
                parts,
                windows,
                plaque,
                shops,
                lamps,
                trees,
                grove,
                bus_stops,
                rain_shelter: tile.rain_shelter,
                camera: tile.camera,
            },
        );
        debug!(
            ?id,
            ?level,
            triangles = tile.triangles,
            active = self.active.len(),
            "Визуальный тайл карты установлен"
        );
        Ok(())
    }
}

fn retire(scene: &mut Scene, tile: &RenderedTile) {
    for &stop in &tile.bus_stops {
        scene.commands.entity(stop).despawn();
    }
    for &tree in &tile.trees {
        scene.commands.entity(tree).despawn();
    }
    for &lamp in &tile.lamps {
        scene.commands.entity(lamp).despawn();
    }
    for (entity, mesh) in tile
        .parts
        .iter()
        .chain(&tile.windows)
        .chain(&tile.plaque)
        .chain(&tile.shops)
        .chain(&tile.grove)
    {
        scene.commands.entity(*entity).despawn();
        scene.meshes.remove(mesh.id());
    }
}

fn surface_material(kind: MapMaterial) -> StandardMaterial {
    let [r, g, b] = match kind {
        MapMaterial::Terrain => [0.47, 0.49, 0.36],
        MapMaterial::Water => [0.17, 0.34, 0.46],
        MapMaterial::Road => [0.33, 0.34, 0.35],
        MapMaterial::Sidewalk => [0.61, 0.58, 0.52],
        MapMaterial::BuildingWall => [0.72, 0.65, 0.56],
        // Each roof carries its own vertex colour (`roofs`).
        MapMaterial::BuildingRoof => [1.0, 1.0, 1.0],
        MapMaterial::Rail => [0.42, 0.37, 0.31],
        MapMaterial::Green => [0.30, 0.42, 0.25],
        MapMaterial::RoadMarking => [0.90, 0.87, 0.69],
    };
    if kind == MapMaterial::Water {
        StandardMaterial {
            base_color: Color::srgba(r, g, b, 0.88),
            perceptual_roughness: 0.32,
            alpha_mode: AlphaMode::Blend,
            // A single water sheet also forms the ceiling during a dive.
            // Flip the back-face normal for lighting, without adding geometry.
            double_sided: true,
            cull_mode: None,
            ..default()
        }
    } else {
        StandardMaterial {
            base_color: Color::srgb(r, g, b),
            perceptual_roughness: 0.89,
            ..default()
        }
    }
}
