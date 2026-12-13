//! Read-only measurements from one authoritative snapshot. No interpolated poses.
use crate::replication::ClientWorld;
use bevy::math::Vec3;
use dear_imgui_rs::{Condition, Ui, WindowFlags};
use oren_shared::{PlayerSnapshot, VehicleSnapshot, WorldSnapshot};

const NEARBY_M: f32 = 15.0;
const ACCENT: [f32; 4] = [0.55, 0.84, 0.96, 1.0];

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum Location {
    Driver,
    Passenger,
    OnBoard,
    Nearby,
}

#[derive(Copy, Clone)]
pub(crate) struct Vehicle<'a> {
    pub index: usize,
    pub car: &'a VehicleSnapshot,
    pub location: Location,
}

impl Vehicle<'_> {
    pub fn seated(self) -> bool {
        matches!(self.location, Location::Driver | Location::Passenger)
    }
}

pub(crate) struct Frame<'a> {
    pub state: &'a WorldSnapshot,
    pub player: &'a PlayerSnapshot,
    pub vehicle: Option<Vehicle<'a>>,
}

impl<'a> Frame<'a> {
    pub fn read(world: &'a ClientWorld) -> Option<Self> {
        if world.disconnected.is_some() {
            return None;
        }
        let identity = world.identity.as_ref()?;
        let state = world.snapshots.latest()?;
        let player = state.players.iter().find(|actor| {
            actor.identity.entity == identity.entity && actor.identity.player == identity.player
        })?;
        let vehicle = select_car(player, &state.vehicles);
        Some(Self {
            state,
            player,
            vehicle,
        })
    }
}

pub(crate) fn select_car<'a>(
    player: &PlayerSnapshot,
    cars: &'a [VehicleSnapshot],
) -> Option<Vehicle<'a>> {
    let supporting = player
        .ground_support
        .and_then(|support| support.surface)
        .map(|surface| surface.key.id);
    let mut chosen = None;
    let mut best = NEARBY_M * NEARBY_M;
    for (index, car) in cars.iter().enumerate() {
        if let Some(seat) = car
            .occupants
            .iter()
            .position(|id| *id == Some(player.identity.player))
        {
            let location = if seat == 0 {
                Location::Driver
            } else {
                Location::Passenger
            };
            return Some(Vehicle {
                index,
                car,
                location,
            });
        }
        if Some(car.id) == supporting {
            chosen = Some(Vehicle {
                index,
                car,
                location: Location::OnBoard,
            });
            best = -1.0;
            continue;
        }
        let distance =
            Vec3::from_array(player.position).distance_squared(Vec3::from_array(car.pose.position));
        if distance < best || (chosen.is_none() && distance == best) {
            best = distance;
            chosen = Some(Vehicle {
                index,
                car,
                location: Location::Nearby,
            });
        }
    }
    chosen
}

#[derive(Debug, PartialEq)]
struct Suspension {
    count: usize,
    min_mm: f32,
    max_mm: f32,
    front_steer_deg: f32,
}

fn suspension(car: &VehicleSnapshot) -> Suspension {
    let mut range = Suspension {
        count: 0,
        min_mm: f32::INFINITY,
        max_mm: f32::NEG_INFINITY,
        front_steer_deg: (0.5 * (car.wheels[0].steer + car.wheels[1].steer)).to_degrees(),
    };
    for wheel in car
        .wheels
        .iter()
        .chain(car.middle_wheels.as_slice().as_flattened())
        .chain(car.front_middle_wheels.as_slice().as_flattened())
    {
        range.count += 1;
        range.min_mm = range.min_mm.min(wheel.lift * 1000.0);
        range.max_mm = range.max_mm.max(wheel.lift * 1000.0);
    }
    range
}

fn horizontal([x, _, z]: [f32; 3]) -> f32 {
    x.hypot(z)
}

fn ground(player: &PlayerSnapshot, seated: bool) -> String {
    if seated {
        return "В салоне".into();
    }
    if !player.grounded {
        return "В воздухе".into();
    }
    let Some(support) = player.ground_support else {
        return "На земле".into();
    };
    let tilt = support.normal[1].clamp(-1.0, 1.0).acos().to_degrees();
    let surface = support.surface.map_or_else(
        || "Земля".to_owned(),
        |body| format!("Опора №{}", body.key.id.get()),
    );
    format!("{surface}   уклон {tilt:.1}°")
}

pub(crate) fn draw(ui: &Ui, frame: &Frame<'_>, top: f32, bottom: f32) {
    let viewport = ui.main_viewport();
    let [x, _] = viewport.work_pos();
    let [width, _] = viewport.work_size();
    let margin = ui.text_line_height() * 0.8;
    let available = bottom - top;
    let rows = if frame.vehicle.is_some() { 10.0 } else { 7.0 };
    if !(available > 100.0 && width > 260.0) {
        return;
    }
    let font = ui
        .current_font_size()
        .min((available - 24.0) / rows - ui.clone_style().item_spacing()[1]);
    if font < 10.0 {
        return;
    }
    let _font = ui.push_font_with_size(None, font);
    let [px, py] = ui.clone_style().window_padding();
    let panel_width =
        (ui.calc_text_size("X -32768.00   Y -32768.00   Z -32768.00 м")[0] + 2.0 * px + 6.0)
            .min(width - 2.0 * margin);
    let panel_height = rows * ui.text_line_height_with_spacing() + 2.0 * py;
    let player = frame.player;
    let [east, elevation, south] = player.position;
    let [_, vertical, _] = player.velocity;
    let seated = frame.vehicle.is_some_and(Vehicle::seated);
    ui.window("Физика###physics-info")
        .position([x + width - panel_width - margin, top], Condition::Always)
        .size([panel_width, panel_height], Condition::Always)
        .flags(
            WindowFlags::NO_DECORATION
                | WindowFlags::NO_INPUTS
                | WindowFlags::NO_SAVED_SETTINGS
                | WindowFlags::NO_FOCUS_ON_APPEARING
                | WindowFlags::NO_NAV,
        )
        .bg_alpha(0.86)
        .build(|| {
            ui.text_colored(
                ACCENT,
                format!("Физика    такт {}    /physinfo", frame.state.tick),
            );
            ui.text(format!("X {east:.2}   Y {elevation:.2}   Z {south:.2} м"));
            ui.text(format!(
                "По земле {:.2}   по Y {vertical:+.2} м/с",
                horizontal(player.velocity)
            ));
            ui.text(format!(
                "Капсула   высота {:.2}   радиус {:.2} м",
                player.capsule_height, player.capsule_radius
            ));
            ui.text(ground(player, seated));
            if let Some(vehicle) = frame.vehicle {
                let car = vehicle.car;
                let location = match vehicle.location {
                    Location::Driver => "За рулём",
                    Location::Passenger => "Пассажир",
                    Location::OnBoard => "На кузове",
                    Location::Nearby => "Рядом",
                };
                let wheels = suspension(car);
                let [_, vy, _] = car.velocity;
                ui.text_colored(
                    ACCENT,
                    format!("{location}    {}    №{}", car.model, car.id.get()),
                );
                ui.text(format!(
                    "По земле {:.1} км/ч   Y {vy:+.2} м/с",
                    horizontal(car.velocity) * 3.6
                ));
                ui.text(format!(
                    "Колёс {}    поворот передних {:+.1}°",
                    wheels.count, wheels.front_steer_deg
                ));
                ui.text(format!(
                    "Подвеска   {:+.0} … {:+.0} мм",
                    wheels.min_mm, wheels.max_mm
                ));
                ui.text_disabled(format!(
                    "Передние колёса   {:+.1} / {:+.1} рад/с",
                    car.wheels[0].spin_rate, car.wheels[1].spin_rate
                ));
            } else {
                ui.text_colored(ACCENT, "Транспорт");
                ui.text_disabled(format!("В радиусе {NEARBY_M:.0} м нет машин"));
            }
        });
}
