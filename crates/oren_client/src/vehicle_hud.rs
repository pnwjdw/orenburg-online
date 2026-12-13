//! Driver-facing state read from the latest authoritative vehicle snapshot.
use crate::replication::ClientWorld;
use bevy::prelude::Resource;
use dear_imgui_rs::{Condition, Ui, WindowFlags};
use oren_shared::{
    HeadlightBeam, PlayerId, VehicleIgnition, VehicleInstruments, VehicleLights, VehicleSnapshot,
};

#[derive(Resource)]
pub(crate) struct Enabled {
    /// User gameplay uses the production HUD. Capture scenarios retain their baseline.
    pub in_game: bool,
}

#[derive(Debug, PartialEq)]
struct Readout {
    speed_kph: f32,
    instruments: Option<VehicleInstruments>,
    lights: VehicleLights,
}

/// Indicator line: left arrow, beam, hazard, right arrow. Arrows light in
/// the lit half of the blink period.
fn indicators(lights: VehicleLights, blink: bool) -> [(&'static str, bool); 4] {
    let beam = match lights.beam() {
        HeadlightBeam::Off => ("Фары", false),
        HeadlightBeam::Low => ("Ближний", true),
        HeadlightBeam::High => ("Дальний", true),
    };
    [
        ("<<", lights.left_blinks() && blink),
        beam,
        ("Аварийка", lights.hazard()),
        (">>", lights.right_blinks() && blink),
    ]
}

fn blink_now() -> bool {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    oren_shared::blink_lit(
        START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_secs_f64(),
    )
}

fn readout(
    player: PlayerId,
    vehicles: &[VehicleSnapshot],
    instruments: Option<VehicleInstruments>,
) -> Option<Readout> {
    let (index, car) = vehicles
        .iter()
        .enumerate()
        .find(|(_, car)| car.occupants.contains(&Some(player)))?;
    let [x, _, z] = car.velocity;
    Some(Readout {
        speed_kph: x.hypot(z) * 3.6,
        instruments: instruments.filter(|data| usize::from(data.vehicle_index) == index),
        lights: car.lights,
    })
}

pub(crate) fn draw(ui: &Ui, world: &ClientWorld, in_game: bool) {
    if world.disconnected.is_some() {
        return;
    }
    let Some((identity, snapshot)) = world.identity.as_ref().zip(world.snapshots.latest()) else {
        return;
    };
    let Some(state) = readout(
        identity.player,
        &snapshot.vehicles,
        snapshot.vehicle_instruments,
    ) else {
        return;
    };

    let (gear, rpm, engine) = match state.instruments {
        Some(data) => {
            let gear = if data.gear == -1 {
                "R".to_owned()
            } else {
                data.gear.to_string()
            };
            let engine = match data.ignition {
                VehicleIgnition::KeyOut => "Ключ вынут",
                VehicleIgnition::KeyInserted => "Ключ в замке",
                VehicleIgnition::Running => "Мотор работает",
            };
            (gear, data.rpm.to_string(), engine)
        }
        None => ("—".to_owned(), "—".to_owned(), "—"),
    };
    let speed_text = format!("{:.0} км/ч", state.speed_kph);
    let gear_text = format!("Передача {gear}");
    let rpm_text = format!("{rpm} об/мин");
    let style = ui.clone_style();
    let [space_x, _] = style.item_spacing();
    let [pad_x, pad_y] = style.window_padding();
    let widths = [
        "9999 км/ч",
        "Передача 12",
        "6300 об/мин",
        "Ключ в замке",
        "Мотор работает",
    ]
    .map(|text| ui.calc_text_size(text)[0]);
    let line_one = widths[0].max(ui.calc_text_size(&speed_text)[0]) + widths[1];
    let line_two = widths[2] + widths[3].max(widths[4]);
    let line_three = ["<<", "Дальний", "Аварийка", ">>"]
        .map(|text| ui.calc_text_size(text)[0])
        .iter()
        .sum::<f32>()
        + 2.0 * space_x;
    let size = [
        line_one.max(line_two).max(line_three) + space_x + 2.0 * pad_x + 4.0,
        2.0 * ui.text_line_height_with_spacing() + ui.text_line_height() + 2.0 * pad_y,
    ];
    let viewport = ui.main_viewport();
    let [x, y] = viewport.work_pos();
    let [width, height] = viewport.work_size();
    let margin = pad_x.max(pad_y);
    let reserved = if in_game && world.weapons.state.is_some() && !world.free_camera {
        3.0 * ui.text_line_height_with_spacing() + 42.0
    } else {
        0.0
    };
    if !width.is_finite()
        || !height.is_finite()
        || width < size[0] + 2.0 * margin
        || height < size[1] + 2.0 * margin + reserved
    {
        return;
    }

    ui.window("Приборы###vehicle-hud")
        .position(
            [
                x + width - size[0] - margin,
                y + height - size[1] - margin - reserved,
            ],
            Condition::Always,
        )
        .size(size, Condition::Always)
        .bg_alpha(0.85)
        .flags(
            WindowFlags::NO_TITLE_BAR
                | WindowFlags::NO_MOVE
                | WindowFlags::NO_RESIZE
                | WindowFlags::NO_INPUTS
                | WindowFlags::NO_SAVED_SETTINGS
                | WindowFlags::NO_SCROLLBAR
                | WindowFlags::NO_NAV,
        )
        .build(|| {
            ui.text(&speed_text);
            ui.same_line();
            ui.text(&gear_text);
            ui.text(&rpm_text);
            ui.same_line();
            if state
                .instruments
                .is_some_and(|data| data.ignition == VehicleIgnition::Running)
            {
                ui.text_colored([0.75, 0.88, 0.72, 1.0], engine);
            } else {
                ui.text_disabled(engine);
            }
            for (index, (label, lit)) in indicators(state.lights, blink_now())
                .into_iter()
                .enumerate()
            {
                if index > 0 {
                    ui.same_line();
                }
                let color = match (index, lit) {
                    (_, false) => [0.45, 0.45, 0.45, 1.0],
                    (0 | 3, true) => [0.35, 0.95, 0.35, 1.0],
                    (1, true) if state.lights.beam() == HeadlightBeam::High => {
                        [0.45, 0.65, 1.0, 1.0]
                    }
                    (1, true) => [0.5, 0.95, 0.5, 1.0],
                    (_, true) => [1.0, 0.35, 0.3, 1.0],
                };
                ui.text_colored(color, label);
            }
        });
}
