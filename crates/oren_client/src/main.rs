//! Клиент Оренбурга. Город и арена работают с локальной симуляцией.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod animation_gallery;
mod appearance_ui;
mod arena_view;
mod bridge;
mod capture_pipelines;
mod chat_view;
mod city_map;
mod client_input;
mod font_asset;
mod game_audio;
mod graphics_view;
mod map_profiles;
mod map_view;
mod physics_info;
mod renderer_startup;
mod replication;
mod runtime_text;
mod scene_capture;
mod screenshot;
mod settings_ui;
mod shader_warmup;
mod showcase;
mod sky_view;
mod snow_tracks;
mod startup_trace;
mod supplied_accessories;
mod supplied_skin_photos;
mod surface_textures;
mod vehicle_gallery;
mod vehicle_hud;
mod video;
mod view_diagnostics;
mod weapon_view;
mod world_objects;

use bevy::{
    app::AppExit,
    prelude::*,
    render::{
        RenderPlugin,
        settings::{MemoryHints, PowerPreference, RenderCreation, WgpuSettings},
        view::screenshot::trigger_screenshots,
    },
};
use bridge::EmbeddedBridge;
use dear_imgui_bevy::prelude::*;
use dear_imgui_rs::{FontSource, StbTrueTypeFontData, StyleColor};
use oren_client::settings::GraphicsPreset;
use oren_shared::{ClientMessage, GAME_TITLE, ServerMessage};
use oren_sim::SimulationData;
use replication::{ClientWorld, PresentationFrameClock};
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

type ClientResult<T = ()> = std::result::Result<T, Box<dyn Error>>;

#[derive(Resource, Default)]
struct StartupNotices {
    messages: Vec<String>,
}

enum Scene {
    City(PathBuf),
    Arena,
    Gallery(Option<String>),
    Showcase,
}

struct Launch {
    scene: Scene,
    player: bool,
    recording: Option<PathBuf>,
}

impl Launch {
    fn parse() -> ClientResult<Self> {
        let mut arguments: Vec<_> = std::env::args().skip(1).collect();
        let recording = match arguments.iter().position(|argument| argument == "--record") {
            Some(index) if index + 1 < arguments.len() => {
                let path = PathBuf::from(arguments.remove(index + 1));
                arguments.remove(index);
                Some(path)
            }
            Some(_) => return Err("После --record нужен путь к файлу .mp4".into()),
            None => None,
        };
        let explicit_player = arguments.first().is_some_and(|flag| flag == "--as-player");
        if explicit_player {
            arguments.remove(0);
        }
        let player = explicit_player || arguments.is_empty();
        let scene = match arguments.as_slice() {
            [] => Scene::City("data/orenburg-map.ron".into()),
            [flag, path] if flag == "--map" => Scene::City(PathBuf::from(path)),
            [flag] if flag == "--arena" => Scene::Arena,
            [flag] if flag == "--showcase" && !explicit_player => Scene::Showcase,
            [flag, rest @ ..] if flag == "--vehicle-gallery" && rest.len() <= 1 && !explicit_player => {
                Scene::Gallery(rest.first().cloned())
            }
            _ => return Err(
                "Параметры запуска: [--as-player] [--map <файл.ron> | --arena], --vehicle-gallery [id], --showcase, --record <файл.mp4>".into()
            ),
        };
        Ok(Self {
            scene,
            player,
            recording,
        })
    }
}

fn main() -> ExitCode {
    match renderer_startup::bootstrap::launch_if_enabled() {
        Ok(Some(status)) => return status,
        Ok(None) => {}
        Err(error) => {
            eprintln!("Ошибка запуска: {error}");
            return ExitCode::FAILURE;
        }
    }
    match run(startup_trace::LaunchClock::from_environment()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Ошибка запуска: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(startup: Option<startup_trace::LaunchClock>) -> ClientResult {
    let paths = oren_persist::RuntimePaths::initialize()?;
    let mut supervised = renderer_startup::bootstrap::ChildStartup::open(&paths)?;
    let startup = startup.or_else(|| {
        supervised
            .as_ref()
            .map(|_| startup_trace::LaunchClock::now())
    });
    let log_started_ms = startup.map(startup_trace::LaunchClock::elapsed_ms);
    let log = oren_persist::RunLog::start(&paths.userdata(), "client", env!("CARGO_PKG_VERSION"))?;
    log.install_panic_hook();
    log.install_tracing()?;
    if let Some((startup, log_started_ms)) = startup.zip(log_started_ms) {
        startup.log_ready(log_started_ms);
    }
    let result = run_game(&paths, startup, &mut supervised);
    if result.is_err()
        && let Some(startup) = supervised.as_mut()
    {
        startup.launch_error()?;
    }
    if let Err(error) = &result {
        log.record("ERROR", &error.to_string())?;
    }
    log.record(
        "INFO",
        if result.is_ok() {
            "Клиент завершён штатно"
        } else {
            "Клиент завершён с ошибкой"
        },
    )?;
    log.sync()?;
    result
}

fn run_game(
    paths: &oren_persist::RuntimePaths,
    startup: Option<startup_trace::LaunchClock>,
    supervised: &mut Option<renderer_startup::bootstrap::ChildStartup>,
) -> ClientResult {
    let Launch {
        scene,
        player,
        recording,
    } = Launch::parse()?;
    let selected_map = match &scene {
        Scene::City(path) => Some(map_view::open(paths.root(), path)?),
        _ => None,
    };
    let showcase = matches!(scene, Scene::Showcase);
    let in_game = matches!(scene, Scene::City(_) | Scene::Arena);
    let map_facades = match &selected_map {
        Some(map) => map_view::open_facades(paths.root(), &map.storage())?,
        None => None,
    };
    let data_directory = PathBuf::from("data");
    let settings_directory = PathBuf::from("userdata");
    fs::create_dir_all(settings_directory.join("reports"))?;
    let (runtime_labels, runtime_warning) = runtime_text::Labels::load(&data_directory)?;
    if let Some(clock) = startup {
        tracing::info!(target: "oren_startup", event = "adapter_probe_begin", elapsed_ms = clock.elapsed_ms());
    }
    let backend = match renderer_startup::select_backend() {
        Ok(backend) => {
            if let Some(startup) = supervised.as_mut() {
                startup.adapter_available()?;
            }
            backend
        }
        Err(error) => {
            let diagnostic = format!("DirectX 12 и Vulkan недоступны: {error}");
            error!("{diagnostic}");
            if let Some(startup) = supervised.as_mut() {
                startup.adapter_unavailable()?;
            } else {
                renderer_startup::show_failure_window(runtime_labels.failure_title())?;
            }
            return Err(diagnostic.into());
        }
    };
    if let Some(clock) = startup {
        tracing::info!(target: "oren_startup", event = "adapter_probe_selected", ?backend, elapsed_ms = clock.elapsed_ms());
    }
    let synchronous_pipeline_compilation = std::env::var_os("OREN_RENDER_PIPELINE_MODE").as_deref()
        == Some(std::ffi::OsStr::new("synchronous"));
    if synchronous_pipeline_compilation {
        info!("Render shader pipeline compilation is synchronous");
    }
    let mut app = create_app(paths.root(), backend, synchronous_pipeline_compilation)?;
    if let Some(clock) = startup {
        tracing::info!(target: "oren_startup", event = "renderer_plugin_registered", elapsed_ms = clock.elapsed_ms());
    }
    let startup_permission = supervised.as_ref().map(|startup| startup.permission());
    if let Some(startup) = supervised.as_mut() {
        startup.loading_scene_data()?;
        install_supervised_app(&mut app);
    }
    if let Some(permission) = startup_permission.clone() {
        app.insert_resource(permission);
    }
    app.add_plugins(client_input::GameInputPlugin::from_directory(
        &data_directory,
    )?);
    let mut settings = settings_ui::SettingsRuntime::load(&settings_directory, &data_directory)?;
    settings.set_startup_save_gate(
        startup_permission
            .as_ref()
            .map(|permission| permission.save_gate()),
    );
    if settings.first_launch()
        && !showcase
        && let Some((name, integrated, software)) = renderer_startup::adapter()
    {
        let preset = GraphicsPreset::for_adapter(name, *integrated, *software);
        let mut chosen = settings.current().clone();
        chosen.graphics = settings.graphics_presets()[preset as usize];
        settings.replace(chosen)?;
        println!("Пресет графики по видеокарте: {}", preset.label());
    }
    app.insert_resource(settings);
    app.add_plugins(settings_ui::SettingsPlugin);
    if in_game {
        app.insert_resource(vehicle_hud::Enabled { in_game });
        app.add_plugins(game_audio::GameAudioPlugin {
            root: paths.root().to_owned(),
        });
    }
    app.add_plugins(view_diagnostics::FrameStatisticsPlugin);
    let (mut data, warning) = SimulationData::from_directory_or_bundled(&data_directory)?;
    if player {
        data.definition.permission = oren_shared::Permission::Player;
    }
    let (animation_definition, animation_library, animation_warnings) =
        oren_characters::animation::library::LibraryPolicy::load_with_definition_or_bundled(
            &data_directory,
        )?;
    app.insert_resource(animation_definition);
    app.insert_resource(animation_library);
    let mut notices = StartupNotices::default();
    for warning in [runtime_warning, warning]
        .into_iter()
        .flatten()
        .chain(animation_warnings)
    {
        warn!("{warning}");
        if notices.messages.is_empty() {
            let input = app.world().resource::<client_input::InputRuntime>();
            notices
                .messages
                .push(input.data_recovery_notice().to_owned());
        }
    }
    app.insert_resource(notices);

    let startup = startup.map(|clock| startup_trace::SessionTrace {
        clock,
        role: data.definition.permission,
        scene: if selected_map.is_some() {
            "city"
        } else {
            "arena"
        },
    });
    let interactive = in_game && recording.is_none();
    let sample_startup_city = supervised.is_some() && selected_map.is_some() && interactive;
    let sample_startup_arena = startup.is_some() && selected_map.is_none() && interactive;
    if let Some(startup) = startup {
        info!(
            target: "oren_startup",
            event = "session_selected",
            role = ?startup.role,
            scene = startup.scene,
            backend = ?backend,
            composed_arena_probe = sample_startup_arena,
            composed_city_probe = sample_startup_city,
            elapsed_ms = startup.clock.elapsed_ms(),
        );
        app.insert_resource(startup);
    }

    let looks = (!showcase).then(|| settings_directory.join("server"));
    let foreground_warmup = backend == wgpu::Backends::DX12
        && data.definition.permission == oren_shared::Permission::Player
        && in_game;
    let warmup = shader_warmup::ShaderWarmupPlugin::select(foreground_warmup, false);
    if sample_startup_city {
        capture_pipelines::foreground::install_city(&mut app)?;
        startup_trace::city::install(&mut app);
    } else if warmup.foreground() {
        capture_pipelines::foreground::install(&mut app)?;
    }
    let mut bridge = match &selected_map {
        Some(map) => EmbeddedBridge::start_on_map(data, looks, map.clone(), startup)?,
        None => EmbeddedBridge::start_with_looks(data, looks, startup)?,
    };
    if let Some(map) = &selected_map {
        map_view::install(&mut app, paths.root(), map, map_facades)?;
        snow_tracks::install(&mut app);
        let show_loading = player && supervised.is_none() && interactive;
        if show_loading {
            capture_pipelines::install(&mut app)?;
            map_view::loading::install(&mut app);
        }
        match city_map::CityMap::open(map) {
            Ok(mut overview) => {
                overview.load_streets(&data_directory, map);
                app.insert_resource(overview);
            }
            Err(error) => warn!(%error, "Не удалось открыть обзорную карту"),
        }
    }
    bridge.send(&ClientMessage::Hello {
        name: runtime_labels.player_name,
    })?;
    app.insert_non_send(bridge);
    app.init_resource::<ClientWorld>()
        .init_resource::<replication::VehicleFrame>()
        .init_resource::<PresentationFrameClock>();
    // Для города модели персонажей подгружаем по мере появления в мире.
    if selected_map.is_some() && interactive && !synchronous_pipeline_compilation {
        app.insert_resource(oren_characters::view::SnapshotSkinDemand);
        info!(target: "oren_startup", event = "admin_skin_load_policy", mode = "snapshot");
    }

    if in_game {
        app.insert_resource(arena_view::LiveVehicleChase);
        app.insert_resource(arena_view::first_person::cabin::LiveCabin);
        app.insert_resource(arena_view::free_camera::Enabled);
    }
    app.add_plugins((
        oren_characters::view::CharacterViewPlugin,
        arena_view::ArenaViewPlugin,
    ));
    world_objects::install(&mut app);
    weapon_view::scene::install(&mut app);
    if in_game {
        arena_view::first_person::install(&mut app);
    }
    app.configure_sets(
        Update,
        oren_characters::view::CharacterSurfaceStep.after(update_bridge),
    );
    if sample_startup_arena {
        match capture_pipelines::install_arena(&mut app) {
            Ok(()) => startup_trace::install_arena_sample(&mut app),
            Err(reason) => warn!(
                target: "oren_startup",
                event = "arena_composed_frame_unverified",
                reason,
            ),
        }
    }
    if showcase {
        app.insert_resource(client_input::AssumeFocus);
        app.insert_resource(bevy::winit::WinitSettings {
            focused_mode: bevy::winit::UpdateMode::Continuous,
            unfocused_mode: bevy::winit::UpdateMode::Continuous,
        });
        app.add_plugins(showcase::ShowcasePlugin);
    }
    app.add_plugins((
        sky_view::SkyViewPlugin,
        surface_textures::SurfaceTexturesPlugin {
            city_grass: selected_map.is_some(),
        },
        warmup,
        appearance_ui::AppearanceEditorPlugin,
    ));
    if !showcase {
        supplied_accessories::install(&mut app, paths.root());
        animation_gallery::install(&mut app);
        supplied_skin_photos::gallery::install(&mut app, paths.root().to_owned());
        install_gallery(&mut app, paths.root(), &scene)?;
    }
    video::install_panic_hook();
    app.add_plugins(video::VideoPlugin {
        settings_directory: settings_directory.clone(),
        game_root: paths.root().to_owned(),
        record_to: recording,
        ready: shader_warmup::finished,
    });
    app.insert_resource(screenshot::Screenshots::new(
        settings_directory,
        paths.root().to_owned(),
    ));
    let city_camera = selected_map.is_some();
    app.add_systems(
        Startup,
        (
            move |commands: Commands| setup(commands, city_camera),
            configure_fonts,
        ),
    );
    install_runtime_loop(&mut app);
    let pass = app.imgui_primary_pass()?;
    app.add_imgui_systems(&pass, pass.system(draw_ui))?;
    if let Some(startup) = supervised.take() {
        app.insert_resource(startup);
    }
    let (exit, worker_report) = run_client_app(&mut app)?;
    tracing::info!(ticks = worker_report.ticks, "Симуляция остановлена");
    if exit.is_error() {
        return Err("Клиент завершился с ошибкой. Подробности в userdata/logs".into());
    }
    Ok(())
}

fn create_app(
    root: &Path,
    backend: wgpu::Backends,
    synchronous_pipeline_compilation: bool,
) -> ClientResult<App> {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .set(bevy::asset::AssetPlugin {
                file_path: root.join("assets").to_string_lossy().into_owned(),
                ..default()
            })
            .disable::<bevy::log::LogPlugin>()
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: format!("{GAME_TITLE} {}", env!("CARGO_PKG_VERSION")),
                    resolution: (1280, 720).into(),
                    ..default()
                }),
                ..default()
            })
            .set(RenderPlugin {
                synchronous_pipeline_compilation,
                render_creation: RenderCreation::Automatic(Box::new(WgpuSettings {
                    backends: Some(backend),
                    power_preference: PowerPreference::HighPerformance,
                    memory_hints: MemoryHints::MemoryUsage,
                    ..default()
                })),
                ..default()
            }),
    );
    app.try_install_imgui(ImguiPlugin::default())?;
    Ok(app)
}

fn install_gallery(app: &mut App, root: &Path, scene: &Scene) -> ClientResult {
    let open = matches!(scene, Scene::Gallery(_));
    if !open && !root.join("assets/vehicles/catalog.json").is_file() {
        return Ok(());
    }
    let gallery = match scene {
        Scene::Gallery(Some(id)) => vehicle_gallery::Gallery::load_vehicle(root, Some(id.as_str())),
        _ => vehicle_gallery::Gallery::load_interactive(root),
    };
    match gallery {
        Ok(mut gallery) => {
            if open {
                gallery.open();
                app.world_mut()
                    .resource_mut::<client_input::InputRuntime>()
                    .gallery_open = true;
            }
            vehicle_gallery::install(app, gallery);
        }
        Err(error) if open => return Err(error.into()),
        Err(error) => warn!("Витрина транспорта: {error}"),
    }
    Ok(())
}

fn startup_actions_allowed(
    supervised: Option<Res<renderer_startup::bootstrap::StartupPermission>>,
) -> bool {
    supervised.is_none_or(|permission| permission.enabled())
}

fn install_supervised_app(app: &mut App) {
    use bevy::render::error_handler::{RenderErrorHandler, RenderErrorPolicy};
    app.add_systems(First, report_user_close)
        .add_systems(Update, enable_supervised_imgui_ini);
    app.insert_resource(RenderErrorHandler(|error, world, _| {
        if let Some(mut startup) =
            world.get_resource_mut::<renderer_startup::bootstrap::ChildStartup>()
            && let Err(reason) = startup.renderer_failed()
        {
            warn!("Startup render failure report: {reason}");
        }
        error!("Quitting the application due to {:?} RenderError", error.ty);
        world.write_message(AppExit::error());
        RenderErrorPolicy::StopRendering
    }));
}

fn report_user_close(
    mut closed: MessageReader<bevy::window::WindowCloseRequested>,
    primary: Query<Entity, With<bevy::window::PrimaryWindow>>,
    mut startup: ResMut<renderer_startup::bootstrap::ChildStartup>,
) {
    if let Ok(primary) = primary.single()
        && closed.read().any(|event| event.window == primary)
        && let Err(reason) = startup.user_closed()
    {
        warn!("Startup user close report: {reason}");
    }
}

fn enable_supervised_imgui_ini(
    permission: Res<renderer_startup::bootstrap::StartupPermission>,
    mut contexts: NonSendMut<ImguiContexts>,
    mut enabled: Local<bool>,
) {
    if !permission.enabled() || *enabled {
        return;
    }
    let result = (|| -> Result {
        let primary = contexts
            .primary_id()?
            .ok_or("Нет первичного контекста ImGui")?;
        contexts.configure(primary, |context| -> Result {
            let path = PathBuf::from("userdata/imgui.ini");
            if path.is_file() {
                context.load_ini_settings_from_disk(path.clone())?;
            }
            context.set_ini_filename(Some(path))?;
            Ok(())
        })??;
        Ok(())
    })();
    match result {
        Ok(()) => *enabled = true,
        Err(error) => warn!("Startup ImGui settings: {error}"),
    }
}

fn run_client_app(
    app: &mut App,
) -> std::result::Result<(AppExit, bridge::WorkerReport), Box<dyn Error>> {
    let completion = app
        .world_mut()
        .get_non_send_mut::<EmbeddedBridge>()
        .ok_or("Нет связи с потоком симуляции")?
        .completion()?;
    let exit = app.run();
    let report = completion.recv_timeout(std::time::Duration::from_secs(5))??;
    Ok((exit, report))
}

fn configure_fonts(
    mut contexts: NonSendMut<ImguiContexts>,
    mut notices: ResMut<StartupNotices>,
    input: Res<client_input::InputRuntime>,
    supervised: Option<Res<renderer_startup::bootstrap::StartupPermission>>,
) -> Result {
    let primary = contexts
        .primary_id()?
        .ok_or("Нет первичного контекста ImGui")?;
    let loaded = font_asset::load(Path::new("assets/fonts/NotoSans-Regular.ttf"))
        .map_err(|error| error.to_string())?;
    if let Some(warning) = &loaded.warning {
        warn!(fallback = loaded.fallback, "{warning}");
        notices
            .messages
            .push(input.font_recovery_notice().to_owned());
    }
    let font = StbTrueTypeFontData::from_slice(&loaded.bytes)?;
    let persist_layout = supervised.is_none();
    contexts.configure(primary, move |context| -> Result {
        let ini = persist_layout.then(|| PathBuf::from("userdata/imgui.ini"));
        context.set_ini_filename(ini)?;
        context.set_log_filename::<PathBuf>(None)?;
        context
            .font_atlas()
            .add_font(&[FontSource::stb_truetype_with_size(font, 19.0)]);
        let style = context.style_mut();
        style.set_window_rounding(9.0);
        style.set_frame_rounding(5.0);
        style.set_color(StyleColor::WindowBg, [0.055, 0.065, 0.085, 0.90]);
        style.set_color(StyleColor::TitleBgActive, [0.10, 0.15, 0.20, 1.0]);
        Ok(())
    })??;
    Ok(())
}

#[derive(bevy::ecs::system::SystemParam)]
struct UiRuntime<'w, 's> {
    world: ResMut<'w, ClientWorld>,
    input: ResMut<'w, client_input::InputRuntime>,
    settings: ResMut<'w, settings_ui::SettingsRuntime>,
    editor: ResMut<'w, appearance_ui::AppearanceEditor>,
    supervised: Option<Res<'w, renderer_startup::bootstrap::StartupPermission>>,
    accessories: Option<ResMut<'w, supplied_accessories::Accessories>>,
    video: ResMut<'w, video::VideoRecorder>,
    screenshots: ResMut<'w, screenshot::Screenshots>,
    frame_count: Res<'w, bevy::diagnostic::FrameCount>,
    galleries: client_input::GalleryControls<'w>,
    city_map: Option<ResMut<'w, city_map::CityMap>>,
    characters: Query<'w, 's, (Entity, &'static oren_characters::view::CharacterVisual)>,
    showcase: Option<Res<'w, showcase::Showcase>>,
    vehicle_hud: Option<Res<'w, vehicle_hud::Enabled>>,
    windows: Query<'w, 's, &'static Window, With<bevy::window::PrimaryWindow>>,
    notices: Res<'w, StartupNotices>,
    loading: Option<Res<'w, map_view::loading::Screen>>,
    statistics: Res<'w, view_diagnostics::FrameStatistics>,
    bridge: NonSendMut<'w, EmbeddedBridge>,
}

fn draw_ui(frame: ImguiFrame<'_>, state: UiRuntime) {
    let UiRuntime {
        mut world,
        mut input,
        mut settings,
        mut editor,
        supervised,
        mut accessories,
        mut video,
        mut screenshots,
        frame_count,
        mut galleries,
        mut city_map,
        characters,
        showcase,
        vehicle_hud,
        windows,
        notices,
        loading,
        statistics,
        mut bridge,
    } = state;
    let ui = frame.ui();
    if supervised.is_some_and(|permission| !permission.enabled()) {
        return;
    }
    if input.gallery_open {
        if let Some(choice) = galleries.draw(ui, &world)
            && let Err(error) =
                client_input::send_vehicle_message(&mut input, &mut bridge, |sequence| {
                    oren_shared::ClientMessage::SetVehicle { sequence, choice }
                })
        {
            input.failure = Some(error);
        }
        input.gallery_open = galleries.is_open();
        return;
    }
    if input.map_open {
        if let Some(map) = city_map.as_deref_mut() {
            map.draw(ui, &mut input.map_open, &world, &mut bridge);
            return;
        }
        input.map_open = false;
    }
    let local_character = world.identity.as_ref().and_then(|identity| {
        characters.iter().find_map(|(entity, character)| {
            (character.id() == identity.entity && character.active_model().is_some())
                .then_some(entity)
        })
    });
    let flying = world.free_camera;
    input.draw(ui, &mut world, &mut bridge, |ui| {
        if !flying && client_input::menu_button(ui, "Внешность") {
            editor.open = true;
            return true;
        }
        galleries.menu(ui, local_character)
    });
    input.gallery_open = galleries.is_open();
    if input.gallery_open {
        editor.open = false;
        return;
    }
    input.draw_help(ui, &world);
    let look = input.look_options();
    settings.draw(ui, &mut input.settings_open, look);
    editor.draw(ui, accessories.as_deref_mut());
    let window = windows.single().map_or((1280, 720), |window| {
        (window.physical_width(), window.physical_height())
    });
    let mut video_window = world.video_window;
    video.draw(ui, &mut video_window, window);
    world.video_window = video_window;
    screenshots.draw(
        ui,
        &mut world.screenshot_window,
        &input,
        &mut settings,
        frame_count.0,
    );
    input.screenshot_open = world.screenshot_window;
    if !input.hud_visible() {
        return;
    }
    if let Some(screen) = loading
        && !input.modal()
        && !editor.open
        && !world.video_window
        && !world.free_camera
    {
        screen.draw(ui, input.scene_labels());
        return;
    }
    let in_game = vehicle_hud.as_ref().is_some_and(|mode| mode.in_game);
    if vehicle_hud.is_some()
        && !input.menu_open
        && !input.settings_open
        && !editor.open
        && !world.video_window
        && !world.screenshot_window
    {
        vehicle_hud::draw(ui, &world, in_game);
    }
    if !input.menu_open
        && !input.settings_open
        && !editor.open
        && !world.video_window
        && !world.screenshot_window
        && !world.free_camera
    {
        weapon_view::hud::draw(
            ui,
            &world.weapons,
            input.aiming(),
            std::time::Instant::now(),
        );
    }
    input.draw_notices(ui, &notices.messages);
    if in_game {
        if !editor.open && !world.video_window && !world.screenshot_window {
            input.draw_game_hud(ui, &world, city_map.as_deref(), &statistics);
        }
        return;
    }
    input.draw_performance(
        ui,
        world.fps_visible,
        statistics.fps(),
        statistics.frame_ms(),
    );
    if let Some(showcase) = &showcase {
        showcase.draw(ui);
    }
}

fn install_runtime_loop(app: &mut App) {
    app.add_systems(
        Update,
        (
            update_bridge,
            screenshot::tick
                .after(trigger_screenshots)
                .run_if(startup_actions_allowed),
            client_input::send_intentions.run_if(startup_actions_allowed),
        )
            .chain(),
    );
}

#[derive(bevy::ecs::system::SystemParam)]
struct PresentationFrames<'w> {
    characters: ResMut<'w, oren_characters::view::CharacterViewFrame>,
    surfaces: ResMut<'w, oren_characters::view::CharacterSurfaceFrame>,
    vehicles: ResMut<'w, replication::VehicleFrame>,
    seats: ResMut<'w, oren_characters::view::CharacterSeatFrame>,
    motion: ResMut<'w, oren_characters::view::CharacterMotionEvents>,
    clock: ResMut<'w, PresentationFrameClock>,
}

fn update_bridge(
    mut bridge: NonSendMut<EmbeddedBridge>,
    mut world: ResMut<ClientWorld>,
    mut frames: PresentationFrames,
    real_time: Res<Time<Real>>,
    mut exit: MessageWriter<AppExit>,
) {
    let outcome = (|| -> std::result::Result<(), String> {
        let received = Instant::now();
        let presentation = frames.clock.advance(real_time.last_update(), received);
        bridge.poll(|message| {
            // Интерполяция привязана к кадру, остальные события сохраняют время получения.
            let applied_at = if matches!(message, ServerMessage::Snapshot(_)) {
                presentation
            } else {
                received
            };
            world.apply(message, applied_at)
        })?;
        world
            .sample_presentation(
                presentation,
                &mut frames.characters,
                &mut frames.surfaces,
                &mut frames.vehicles,
            )
            .map_err(|error| error.to_string())?;
        frames.seats.0.clear();
        for car in &frames.vehicles.0 {
            for occupant in car.occupants.iter().flatten() {
                if let Some(player) = frames
                    .characters
                    .0
                    .iter()
                    .find(|p| p.identity.player == *occupant)
                {
                    frames
                        .seats
                        .0
                        .insert(player.identity.entity, Quat::from_array(car.pose.rotation));
                }
            }
        }
        frames.motion.tick = world.snapshots.latest().map_or(0, |snapshot| snapshot.tick);
        frames.motion.events = world.take_motion_events();
        Ok(())
    })();
    if let Err(error) = outcome {
        error!("Симуляция: {error}");
        let _ = fs::write("userdata/logs/simulation-error.log", error);
        exit.write(AppExit::error());
    } else if bridge.is_closed() {
        exit.write(AppExit::Success);
    }
}

fn scene_camera_projection(city: bool) -> PerspectiveProjection {
    let mut projection = PerspectiveProjection::default();
    if city {
        // Дальний угол загруженных кварталов находится примерно в 3,3 км.
        projection.far = 4096.0;
    }
    projection
}

fn setup(mut commands: Commands, city: bool) {
    commands.spawn((
        arena_view::FollowCamera,
        Camera3d::default(),
        Projection::Perspective(scene_camera_projection(city)),
        sky_view::camera_bundle(),
        Transform::from_xyz(7.0, 5.0, 9.0).looking_at(Vec3::Y, Vec3::Y),
    ));
}
