use super::*;
use oren_shared::{ClientUiEffect, Gesture};
use serde::Deserialize;

const GESTURES: &[(Gesture, &str, &[&str])] = &[
    (Gesture::Wave, "помахать", &["wave", "привет"]),
    (Gesture::Sit, "сесть", &["sit", "сидеть"]),
    (Gesture::Lie, "лечь", &["lie", "лежать", "lay"]),
    (
        Gesture::HandsUp,
        "рукивверх",
        &["handsup", "руки", "руки вверх"],
    ),
    (Gesture::Dance, "танец", &["dance", "танцевать"]),
    (Gesture::Lean, "облокотиться", &["lean", "опереться"]),
    (
        Gesture::FoldArms,
        "скрестить",
        &["foldarms", "скрестить руки"],
    ),
    (Gesture::Talk, "говорить", &["talk", "разговор"]),
    (Gesture::Phone, "телефон", &["phone", "звонок"]),
    (Gesture::Nod, "кивнуть", &["nod", "кивок"]),
];

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Messages {
    list: String,
    playing: String,
    unknown: String,
    busy: String,
    stopped: String,
    preview: String,
    physics: String,
}

impl Default for Messages {
    fn default() -> Self {
        Self {
            list: "Жесты для /anim — {names}. Остановить жест можно командой /stopanim.".into(),
            playing: "Жест «{name}». Для отмены начните движение или введите /stopanim.".into(),
            unknown: "Такого жеста нет. Введите /anim для просмотра списка.".into(),
            busy: "Для жеста остановитесь и встаньте на землю вне машины.".into(),
            stopped: "Жест остановлен.".into(),
            preview: "Открыт просмотр анимаций.".into(),
            physics: "Отображение параметров физики переключено.".into(),
        }
    }
}

impl Messages {
    pub(crate) fn validate(&self) -> Result<(), SimError> {
        for (text, fields) in [
            (&self.list, &[("names", 256)][..]),
            (&self.playing, &[("name", 32)][..]),
            (&self.unknown, &[]),
            (&self.busy, &[]),
            (&self.stopped, &[]),
            (&self.preview, &[]),
            (&self.physics, &[]),
        ] {
            if text.trim().is_empty() || text.chars().any(char::is_control) {
                return Err(SimError::Definition("Сообщения команд персонажа".into()));
            }
            oren_shared::text::validate_template(text, fields, 1024)
                .map_err(|error| SimError::Definition(error.to_string()))?;
        }
        Ok(())
    }
}

fn strings(world: &World) -> &Messages {
    &world.resource::<Definitions>().strings.presentation
}

fn send(world: &mut World, effect: ClientUiEffect) {
    emit(world, ServerMessage::Event(GameEvent::UiEffect { effect }));
}

pub(crate) fn cancel(world: &mut World) {
    send(world, ClientUiEffect::StopGesture);
}

pub(super) fn stop(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    player(world)?;
    cancel(world);
    Ok(strings(world).stopped.clone())
}

pub(super) fn physics(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    player(world)?;
    send(world, ClientUiEffect::TogglePhysicsInfo);
    Ok(strings(world).physics.clone())
}

fn require_idle(world: &World) -> Result<(), SimError> {
    let actor = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("animation session"))?;
    let owner = player(world)?;
    let pose = &owner.snapshot;
    let input = owner.input;
    if !pose.grounded
        || pose.water.is_some()
        || pose.crouched
        || pose.low_ledge.is_some()
        || pose.health <= 0.0
        || pose.velocity[0].hypot(pose.velocity[2]) > 0.2
        || input.movement[0].hypot(input.movement[1]) > 0.05
        || input.jump
        || input.crouch
        || input.interact
        || input.aim
        || input.fire
        || input.reload
        || !crate::map_travel::idle(world)
        || crate::interactions::busy(world)
        || crate::vehicle_world::riding::approaching_or_seated(world, actor)
    {
        return Err(SimError::Gameplay(strings(world).busy.clone()));
    }
    Ok(())
}

pub(super) fn preview(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    require_idle(world)?;
    send(world, ClientUiEffect::OpenAnimationTest);
    Ok(strings(world).preview.clone())
}

pub(super) fn play(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    player(world)?;
    let key = match command.arguments() {
        [] => {
            let names = GESTURES
                .iter()
                .map(|(_, name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ");
            return Ok(strings(world).list.replace("{names}", &names));
        }
        [ArgumentValue::Text(word)] => word.trim().to_lowercase(),
        _ => return Err(SimError::Invariant("gesture command arguments")),
    };
    let &(gesture, name, _) = GESTURES
        .iter()
        .find(|(_, name, aliases)| key == *name || aliases.contains(&key.as_str()))
        .ok_or_else(|| SimError::Gameplay(strings(world).unknown.clone()))?;
    require_idle(world)?;
    send(world, ClientUiEffect::PlayGesture(gesture));
    Ok(strings(world).playing.replace("{name}", name))
}
