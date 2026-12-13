//! Installed authoritative handlers referenced by the declarative catalog.

use super::*;
use oren_chat::sim::{ArgumentKind, ArgumentValue, ParsedCommand};

pub(crate) mod gestures;

pub(crate) type Handler = fn(&mut World, &ParsedCommand) -> Result<String, SimError>;

#[derive(Clone, Copy)]
pub(crate) struct InstalledHandler {
    pub execute: Handler,
    pub reply_visible: bool,
    pub rate_exempt: bool,
}

pub(crate) struct HandlerDefinition {
    pub key: &'static str,
    pub execute: Handler,
    pub reply_visible: bool,
    pub rate_exempt: bool,
    arguments: HandlerArguments,
    minimum_permission: oren_shared::Permission,
}

enum HandlerArguments {
    Integer,
    OptionalInteger,
    None,
    Number,
    OptionalWord,
    Word,
    Text,
    VehicleModelAndColor,
    WeaponAndRounds,
}

pub(crate) fn command_handlers() -> &'static [HandlerDefinition] {
    use HandlerArguments::{
        Integer, None, Number, OptionalInteger, OptionalWord, Text, VehicleModelAndColor,
        WeaponAndRounds, Word,
    };
    use oren_shared::Permission::{Dev, Player};
    &[
        HandlerDefinition {
            key: "player.anim",
            execute: gestures::play,
            reply_visible: true,
            rate_exempt: false,
            arguments: OptionalWord,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "player.stopanim",
            execute: gestures::stop,
            reply_visible: false,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "player.animtest",
            execute: gestures::preview,
            reply_visible: false,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "system.physinfo",
            execute: gestures::physics,
            reply_visible: false,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "player.hp",
            execute: crate::player_recovery::hp,
            reply_visible: true,
            rate_exempt: false,
            arguments: Integer,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "player.armour",
            execute: crate::player_recovery::armour,
            reply_visible: true,
            rate_exempt: false,
            arguments: Integer,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "player.respawn",
            execute: crate::player_recovery::respawn,
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "player.unstuck",
            execute: crate::player_recovery::unstuck,
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "weapon.grant",
            execute: crate::weapon_inventory::grant,
            reply_visible: true,
            rate_exempt: false,
            arguments: WeaponAndRounds,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "weapon.dummy",
            execute: crate::weapon_combat::dummy,
            reply_visible: true,
            rate_exempt: false,
            arguments: OptionalWord,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.fix",
            execute: crate::vehicle_damage::fix,
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "weapon.range",
            execute: crate::weapon_combat::range,
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.flip",
            execute: crate::vehicle_world::service::flip,
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.color",
            execute: crate::vehicle_world::service::recolour,
            reply_visible: true,
            rate_exempt: false,
            arguments: Text,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.plate",
            execute: crate::vehicle_world::service::replate,
            reply_visible: true,
            rate_exempt: false,
            arguments: Text,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.wash",
            execute: crate::vehicle_world::service::wash,
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.info",
            execute: crate::vehicle_world::service::info,
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.spawn",
            execute: spawn_vehicle,
            reply_visible: true,
            rate_exempt: false,
            arguments: VehicleModelAndColor,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.delete",
            execute: delete_vehicle,
            reply_visible: true,
            rate_exempt: false,
            arguments: OptionalInteger,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.key",
            execute: |world, _| vehicle_action(world, oren_shared::VehicleAction::Key),
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.lights",
            execute: |world, _| vehicle_action(world, oren_shared::VehicleAction::Lights),
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.engine",
            execute: |world, _| vehicle_action(world, oren_shared::VehicleAction::Engine),
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.esc",
            execute: |world, _| crate::vehicle_world::drive_modes::esc(world),
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.drive",
            execute: select_drive,
            reply_visible: true,
            rate_exempt: false,
            arguments: Word,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.door",
            execute: door,
            reply_visible: true,
            rate_exempt: false,
            arguments: Integer,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.hood",
            execute: |world, _| {
                vehicle_action(
                    world,
                    oren_shared::VehicleAction::Panel(oren_shared::VehiclePanel::Hood),
                )
            },
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.trunk",
            execute: |world, _| {
                vehicle_action(
                    world,
                    oren_shared::VehicleAction::Panel(oren_shared::VehiclePanel::Trunk),
                )
            },
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "vehicle.lock",
            execute: |world, _| vehicle_action(world, oren_shared::VehicleAction::Lock),
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "player.skin",
            execute: skin,
            reply_visible: true,
            rate_exempt: false,
            arguments: Integer,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "system.help",
            execute: help,
            reply_visible: true,
            rate_exempt: false,
            arguments: OptionalWord,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "world.places",
            execute: crate::map_travel::places,
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "world.save",
            execute: |world, _| crate::world_save::save(world),
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "world.load",
            execute: |world, _| crate::world_save::load(world),
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "world.teleport",
            execute: |world, command| {
                let result = crate::map_travel::teleport(world, command)?;
                gestures::cancel(world);
                Ok(result)
            },
            reply_visible: true,
            rate_exempt: false,
            arguments: Text,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "world.fly",
            execute: fly,
            reply_visible: false,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "world.time",
            execute: time,
            reply_visible: true,
            rate_exempt: false,
            arguments: Number,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "world.timespeed",
            execute: timespeed,
            reply_visible: true,
            rate_exempt: false,
            arguments: Number,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "world.weather",
            execute: weather,
            reply_visible: true,
            rate_exempt: false,
            arguments: Word,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "world.date",
            execute: date,
            reply_visible: true,
            rate_exempt: false,
            arguments: Word,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "world.temperature",
            execute: temperature,
            reply_visible: true,
            rate_exempt: false,
            arguments: Number,
            minimum_permission: Dev,
        },
        HandlerDefinition {
            key: "player.position",
            execute: position,
            reply_visible: true,
            rate_exempt: false,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "system.quit",
            execute: quit,
            reply_visible: true,
            rate_exempt: true,
            arguments: None,
            minimum_permission: Player,
        },
        HandlerDefinition {
            key: "chat.shout",
            execute: shout,
            arguments: Text,
            minimum_permission: Player,
            reply_visible: false,
            rate_exempt: false,
        },
        HandlerDefinition {
            key: "chat.whisper",
            execute: whisper,
            arguments: Text,
            minimum_permission: Player,
            reply_visible: false,
            rate_exempt: false,
        },
        HandlerDefinition {
            key: "chat.action",
            execute: action,
            arguments: Text,
            minimum_permission: Player,
            reply_visible: false,
            rate_exempt: false,
        },
        HandlerDefinition {
            key: "chat.description",
            execute: description,
            arguments: Text,
            minimum_permission: Player,
            reply_visible: false,
            rate_exempt: false,
        },
        HandlerDefinition {
            key: "chat.attempt",
            execute: attempt,
            arguments: Text,
            minimum_permission: Player,
            reply_visible: false,
            rate_exempt: false,
        },
        HandlerDefinition {
            key: "chat.ooc",
            execute: ooc,
            arguments: Text,
            minimum_permission: Player,
            reply_visible: false,
            rate_exempt: false,
        },
        HandlerDefinition {
            key: "system.clear",
            execute: clear,
            arguments: None,
            minimum_permission: Player,
            reply_visible: false,
            rate_exempt: false,
        },
        HandlerDefinition {
            key: "system.fps",
            execute: fps,
            arguments: None,
            minimum_permission: Player,
            reply_visible: false,
            rate_exempt: false,
        },
        HandlerDefinition {
            key: "system.video",
            execute: video,
            arguments: None,
            minimum_permission: Player,
            reply_visible: false,
            rate_exempt: false,
        },
        HandlerDefinition {
            key: "system.screenshot",
            execute: screenshot,
            arguments: None,
            minimum_permission: Player,
            reply_visible: false,
            rate_exempt: false,
        },
    ]
}

pub(crate) fn validate_bindings(catalog: &CommandCatalog) -> Result<(), SimError> {
    for command in catalog.available(oren_shared::Permission::Dev) {
        let handler = command_handlers()
            .iter()
            .find(|handler| handler.key == command.handler)
            .ok_or(SimError::Invariant("catalog binding"))?;
        let arguments = &command.arguments;
        let valid_arguments = match handler.arguments {
            HandlerArguments::Integer => {
                arguments.len() == 1
                    && arguments.first().is_some_and(|argument| {
                        !argument.optional && matches!(argument.kind, ArgumentKind::Integer { .. })
                    })
            }
            HandlerArguments::OptionalInteger => {
                arguments.len() == 1
                    && arguments.first().is_some_and(|argument| {
                        argument.optional
                            && matches!(argument.kind, ArgumentKind::Integer { min: 1, .. })
                    })
            }
            HandlerArguments::VehicleModelAndColor => matches!(
                arguments.as_slice(),
                [model, colour]
                if !model.optional && colour.optional
                    && matches!(model.kind, ArgumentKind::Word)
                    && matches!(colour.kind, ArgumentKind::Word)
            ),
            HandlerArguments::WeaponAndRounds => matches!(
                arguments.as_slice(),
                [item, rounds]
                if !item.optional && rounds.optional
                    && matches!(item.kind, ArgumentKind::Word)
                    && matches!(rounds.kind, ArgumentKind::Integer { min: 0, max: 65_535 })
            ),
            HandlerArguments::None => arguments.is_empty(),
            HandlerArguments::Number => {
                arguments.len() == 1
                    && arguments.first().is_some_and(|argument| {
                        !argument.optional && matches!(argument.kind, ArgumentKind::Float { .. })
                    })
            }
            HandlerArguments::Word => matches!(
                arguments.as_slice(),
                [argument] if !argument.optional && matches!(argument.kind, ArgumentKind::Word)
            ),
            HandlerArguments::OptionalWord => {
                arguments.is_empty()
                    || (arguments.len() == 1
                        && arguments.first().is_some_and(|argument| {
                            argument.optional && matches!(argument.kind, ArgumentKind::Word)
                        }))
            }
            HandlerArguments::Text => {
                arguments.len() == 1
                    && arguments.first().is_some_and(|argument| {
                        !argument.optional && matches!(argument.kind, ArgumentKind::Text)
                    })
            }
        };
        if !valid_arguments || command.permission < handler.minimum_permission {
            return Err(SimError::Definition(format!(
                "аргументы или минимальные права обработчика {}",
                command.handler
            )));
        }
    }
    Ok(())
}

fn spawn_vehicle(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    match command.arguments() {
        [ArgumentValue::Text(model)] => crate::vehicle_world::create(world, model, None),
        [ArgumentValue::Text(model), ArgumentValue::Text(colour)] => {
            crate::vehicle_world::create(world, model, Some(colour))
        }
        _ => Err(SimError::Invariant("vehicle model/colour arguments")),
    }
}

fn delete_vehicle(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let id = match command.arguments() {
        [] => None,
        [ArgumentValue::Integer(number)] => Some(
            oren_shared::NetId::new(*number as u64)
                .ok_or(SimError::Invariant("vehicle integer identity"))?,
        ),
        _ => return Err(SimError::Invariant("vehicle delete argument")),
    };
    crate::vehicle_world::delete(world, id)
}

fn door(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let Some(ArgumentValue::Integer(number)) = command.arguments().first() else {
        return Err(SimError::Invariant("door integer argument"));
    };
    let panel = oren_shared::VehiclePanel::door(*number)
        .ok_or_else(|| SimError::Gameplay("Номер двери должен быть от 1 до 4".into()))?;
    vehicle_action(world, oren_shared::VehicleAction::Panel(panel))
}

fn vehicle_action(
    world: &mut World,
    action: oren_shared::VehicleAction,
) -> Result<String, SimError> {
    let actor = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("vehicle action session"))?;
    crate::vehicle_world::riding::action(world, actor, action)
}

fn select_drive(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let [ArgumentValue::Text(mode)] = command.arguments() else {
        return Err(SimError::Invariant("drive word argument"));
    };
    crate::vehicle_world::drive_modes::drive(world, mode)
}

fn skin(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let Some(ArgumentValue::Integer(number)) = command.arguments().first() else {
        return Err(SimError::Invariant("skin integer argument"));
    };
    let text = number.to_string();
    let id = u16::try_from(*number)
        .ok()
        .and_then(oren_shared::skins::SkinId::new);
    let definition = id
        .and_then(|id| world.resource::<Definitions>().skins.find(id))
        .cloned();
    let Some(definition) = definition else {
        return Err(SimError::Gameplay(oren_shared::text::render(
            &world.resource::<Definitions>().strings.skin_unknown,
            &[("id", &text)],
        )));
    };
    let entity = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("appearance session"))?;
    let mut player = world
        .get_mut::<AuthoritativePlayer>(entity)
        .ok_or(SimError::Invariant("appearance player"))?;
    if !definition
        .id
        .selectable_by(player.snapshot.identity.permission)
    {
        return Err(SimError::Gameplay(oren_shared::text::render(
            &world
                .resource::<Definitions>()
                .strings
                .command_errors
                .permission,
            &[("name", "skin")],
        )));
    }
    player.snapshot.skin = definition.id;
    Ok(oren_shared::text::render(
        &world.resource::<Definitions>().strings.skin_changed,
        &[("id", &text), ("name", &definition.name)],
    ))
}

fn rp(world: &mut World, command: &ParsedCommand, kind: ChatKind) -> Result<String, SimError> {
    let Some(ArgumentValue::Text(text)) = command.arguments().first() else {
        return Err(SimError::Invariant("RP text argument"));
    };
    crate::conversation::publish(world, kind, text)?;
    Ok(world.resource::<Definitions>().strings.chat_sent.clone())
}
fn shout(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    rp(world, command, ChatKind::Shout)
}
fn whisper(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    rp(world, command, ChatKind::Whisper)
}
fn action(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    rp(world, command, ChatKind::Action)
}
fn description(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    rp(world, command, ChatKind::Description)
}
fn attempt(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    rp(world, command, ChatKind::Attempt)
}
fn ooc(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    rp(world, command, ChatKind::OutOfCharacter)
}
fn clear(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    player(world)?;
    emit(
        world,
        ServerMessage::Event(GameEvent::UiEffect {
            effect: oren_shared::ClientUiEffect::ClearChat,
        }),
    );
    Ok(world.resource::<Definitions>().strings.chat_cleared.clone())
}
fn fps(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    player(world)?;
    emit(
        world,
        ServerMessage::Event(GameEvent::UiEffect {
            effect: oren_shared::ClientUiEffect::ToggleFps,
        }),
    );
    Ok(world.resource::<Definitions>().strings.fps_toggled.clone())
}
fn video(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    player(world)?;
    emit(
        world,
        ServerMessage::Event(GameEvent::UiEffect {
            effect: oren_shared::ClientUiEffect::ToggleVideo,
        }),
    );
    Ok(world
        .resource::<Definitions>()
        .strings
        .video_toggled
        .clone())
}

fn screenshot(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    player(world)?;
    emit(
        world,
        ServerMessage::Event(GameEvent::UiEffect {
            effect: oren_shared::ClientUiEffect::ToggleScreenshot,
        }),
    );
    Ok(world
        .resource::<Definitions>()
        .strings
        .screenshot_toggled
        .clone())
}

fn fly(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    player(world)?;
    emit(
        world,
        ServerMessage::Event(GameEvent::UiEffect {
            effect: oren_shared::ClientUiEffect::ToggleFreeCamera,
        }),
    );
    Ok(world.resource::<Definitions>().strings.fly_toggled.clone())
}

fn number(command: &ParsedCommand) -> Result<f64, SimError> {
    match command.arguments().first() {
        Some(ArgumentValue::Float(value)) => Ok(*value),
        _ => Err(SimError::Invariant("numeric handler argument")),
    }
}

fn time(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let hour = number(command)?;
    world.resource_mut::<Environment>().set_hour(hour)?;
    Ok(world
        .resource::<Definitions>()
        .strings
        .time_set
        .replace("{hour}", &hour.to_string()))
}

fn timespeed(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let speed = number(command)?;
    world
        .resource_mut::<Environment>()
        .set_time_multiplier(speed)?;
    Ok(world
        .resource::<Definitions>()
        .strings
        .speed_set
        .replace("{speed}", &speed.to_string()))
}

fn weather(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    use oren_env::weather::WeatherKind;
    let [ArgumentValue::Text(word)] = command.arguments() else {
        return Err(SimError::Invariant("weather word argument"));
    };
    let (kind, label) = match word.to_ascii_lowercase().as_str() {
        "auto" => {
            world.resource_mut::<Environment>().automatic_weather();
            return Ok("Автоматическая смена погоды включена.".into());
        }
        "clear" => (WeatherKind::Clear, "ясно"),
        "partly" => (WeatherKind::PartlyCloudy, "переменная облачность"),
        "overcast" => (WeatherKind::Overcast, "пасмурно"),
        "rain" => (WeatherKind::Rain, "дождь"),
        "storm" => (WeatherKind::Storm, "гроза"),
        "fog" => (WeatherKind::Fog, "туман"),
        "snow" => (WeatherKind::Snow, "снег"),
        _ => return Err(SimError::Definition("неизвестный тип погоды".into())),
    };
    world.resource_mut::<Environment>().set_weather(kind)?;
    Ok(format!("Начинается смена погоды на «{label}»."))
}

fn date(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let [ArgumentValue::Text(word)] = command.arguments() else {
        return Err(SimError::Invariant("date word argument"));
    };
    let date_error = || SimError::Definition("ожидается действительная дата ДД.ММ".into());
    let (day, month) = word.split_once('.').ok_or_else(date_error)?;
    let day = day.parse().map_err(|_| date_error())?;
    let month = month.parse().map_err(|_| date_error())?;
    let mut clock = world.resource_mut::<Environment>();
    let (year, _, _) = clock.climate()?.date.parts();
    let selected = oren_env::sun::Date::new(year, month, day).ok_or_else(date_error)?;
    clock.set_date(selected);
    Ok(format!("Установлена дата {day:02}.{month:02}.{year}."))
}

fn temperature(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let value = number(command)?;
    if !(-70.0..=65.0).contains(&value) {
        return Err(SimError::Definition(
            "температура вне диапазона −70…+65 °C".into(),
        ));
    }
    world
        .resource_mut::<Environment>()
        .set_temperature(Some(value as f32))?;
    Ok(format!("Температура воздуха {value} °C."))
}

fn player(world: &World) -> Result<&AuthoritativePlayer, SimError> {
    let entity = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("connected player"))?;
    world
        .get::<AuthoritativePlayer>(entity)
        .ok_or(SimError::Invariant("live player"))
}

fn position(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    let [x, y, z] = player(world)?.snapshot.position;
    Ok(world
        .resource::<Definitions>()
        .strings
        .position
        .replace("{x}", &format!("{x:.2}"))
        .replace("{y}", &format!("{y:.2}"))
        .replace("{z}", &format!("{z:.2}")))
}

fn help(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let permission = player(world)?.snapshot.identity.permission;
    let catalog = world.resource::<CommandCatalog>();
    if let Some(ArgumentValue::Text(name)) = command.arguments().first() {
        return match catalog.definition(name, permission) {
            Some(definition) => Ok(format!(
                "{} — {}",
                definition.usage(),
                definition.description
            )),
            None => Ok(world
                .resource::<Definitions>()
                .strings
                .unknown_help
                .replace("{command}", name)),
        };
    }
    let names = catalog
        .available(permission)
        .map(|definition| format!("/{}", definition.name))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(world
        .resource::<Definitions>()
        .strings
        .help
        .replace("{commands}", &names))
}

fn quit(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    // The endpoint closes only after this command's reliable reply has been sent.
    player(world)?;
    world.resource_mut::<Session>().closing = true;
    Ok(world.resource::<Definitions>().strings.quit.clone())
}
