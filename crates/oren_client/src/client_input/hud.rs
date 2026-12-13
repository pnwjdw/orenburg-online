//! The in-game overlay uses a single server tick for vitals, navigation and hints.
use super::{InputRuntime, help::binding_chord};
use crate::{
    city_map::CityMap,
    physics_info::{self, Frame, Location},
    replication::ClientWorld,
    view_diagnostics::FrameStatistics,
};
use bevy::math::Vec3;
use dear_imgui_rs::{Condition, Ui, WindowFlags};
use oren_client::input::{Action, ControlContext};
use oren_shared::{PlayerSnapshot, VehicleIgnition, WaterMode};

fn flags() -> WindowFlags {
    WindowFlags::NO_DECORATION
        | WindowFlags::NO_INPUTS
        | WindowFlags::NO_SAVED_SETTINGS
        | WindowFlags::NO_FOCUS_ON_APPEARING
        | WindowFlags::NO_NAV
}

fn clock(hour: f32) -> String {
    let minutes = (hour * 60.0).floor().clamp(0.0, 1439.0) as u32;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn air_colour(air: f32) -> [f32; 4] {
    if air <= 0.12 {
        [1.0, 0.34, 0.26, 1.0]
    } else if air <= 0.25 {
        [1.0, 0.73, 0.29, 1.0]
    } else {
        [0.26, 0.91, 0.88, 1.0]
    }
}

impl InputRuntime {
    pub(crate) fn water_air(&self, player: &PlayerSnapshot) -> Option<f32> {
        let water = player.water?;
        (self.hud_visible()
            && !self.menu_open
            && !self.settings_open
            && !self.help_open
            && player.health > 0.
            && (water.mode != WaterMode::Wading || water.oxygen < 1.))
            .then_some(water.oxygen)
    }

    pub(crate) fn water_hint(&self, player: &PlayerSnapshot) -> Option<String> {
        self.water_air(player)?;
        if !self.action_hints || self.chat_open {
            return None;
        }
        let water = player.water?;
        let (action, text) = match water.mode {
            WaterMode::Swimming if water.depth_m >= player.standing_height + 0.24 => {
                (Action::Crouch, "Нырнуть (удерживать)")
            }
            WaterMode::Diving => (Action::Jump, "Всплыть"),
            _ => return None,
        };
        let key = self
            .active_bindings()
            .bindings
            .iter()
            .find(|b| b.context == ControlContext::OnFoot && b.action == action)
            .map(binding_chord)?;
        Some(format!("{key}   {text}"))
    }

    pub(crate) fn draw_game_hud(
        &self,
        ui: &Ui,
        world: &ClientWorld,
        map: Option<&CityMap>,
        statistics: &FrameStatistics,
    ) {
        if self.menu_open || self.settings_open || self.help_open || !self.hud_visible() {
            return;
        }
        let Some(frame) = Frame::read(world) else {
            return;
        };
        let viewport = ui.main_viewport();
        let [x, y] = viewport.work_pos();
        let [width, height] = viewport.work_size();
        if !(width >= 320.0 && height >= 200.0) {
            return;
        }
        let margin = ui.text_line_height() * 0.8;
        let [px, py] = ui.clone_style().window_padding();
        let row = ui.text_line_height_with_spacing();
        let line = ui.text_line_height();
        let player = frame.player;
        let air = self.water_air(player).filter(|_| !world.free_camera);
        let swimming = player.water.is_some_and(|w| w.mode != WaterMode::Wading);
        let gauges = [
            ("Здоровье", player.health, [0.96, 0.38, 0.37, 1.0], false),
            ("Броня", player.armour, [0.44, 0.77, 1.0, 1.0], false),
            (
                "Силы",
                player.stamina * 100.0,
                [0.52, 0.84, 0.61, 1.0],
                false,
            ),
        ];
        let name_w = ui.calc_text_size("Здоровье")[0] + 0.75 * line;
        let numbers = ui.calc_text_size("100")[0] + 0.75 * line;
        let performance = world.fps_visible.then(|| {
            statistics.fps().zip(statistics.frame_ms()).map_or_else(
                || "FPS —".to_owned(),
                |(fps, ms)| format!("{fps:.1} FPS   {ms:.2} мс"),
            )
        });
        let panel_width = (name_w + line * 6.0 + numbers + 2.0 * px)
            .max(performance.as_ref().map_or(0.0, |value| {
                ui.calc_text_size(value)[0] + ui.calc_text_size("00:00")[0] + 2.0 * px + line
            }))
            .min(width - 2.0 * margin);
        let rows = if air.is_some() { 4.0 } else { 3.0 };
        let panel_height = 2.0 * py + rows * row + line;
        let left = x + width - margin - panel_width;
        let top = y + margin;
        ui.window("Состояние###player-vitals")
            .position([left, top], Condition::Always)
            .size([panel_width, panel_height], Condition::Always)
            .bg_alpha(0.76)
            .flags(flags())
            .build(|| {
                ui.text(clock(frame.state.time_hour));
                if let Some(value) = performance {
                    ui.same_line_with_pos(panel_width - px - ui.calc_text_size(&value)[0]);
                    ui.text_disabled(value);
                }
                let draw = ui.get_window_draw_list();
                let oxygen = air.map(|air| ("Воздух", 100.0 * air, air_colour(air), air <= 0.25));
                for (title, raw, colour, warning) in gauges.into_iter().chain(oxygen) {
                    let [start, baseline] = ui.cursor_screen_pos();
                    let a = [start + name_w, baseline + line * 0.32];
                    let b = [left + panel_width - px - numbers, baseline + line * 0.68];
                    if b[0] > a[0] {
                        draw.add_rect(a, b, [0.25, 0.29, 0.34, 0.85])
                            .filled(true)
                            .rounding(3.0)
                            .build();
                        if raw > 0.0 {
                            let end = [a[0] + (b[0] - a[0]) * (raw * 0.01).clamp(0.0, 1.0), b[1]];
                            draw.add_rect(a, end, colour)
                                .filled(true)
                                .rounding(3.0)
                                .build();
                        }
                    }
                    if warning {
                        ui.text_colored(colour, title);
                    } else {
                        ui.text(title);
                    }
                    let value = format!("{raw:.0}");
                    ui.same_line_with_pos(panel_width - px - ui.calc_text_size(&value)[0]);
                    if warning {
                        ui.text_colored(colour, value);
                    } else {
                        ui.text(value);
                    }
                }
            });
        if world.physics_info_open {
            let in_vehicle = frame.vehicle.is_some_and(|vehicle| vehicle.seated());
            let reserved = if in_vehicle {
                3.0 * row + 2.0 * py + margin
            } else {
                0.0
            } + if world.weapons.state.is_some() && !world.free_camera {
                3.0 * row + 42.0
            } else if swimming && self.action_hints {
                line + 2.0 * py + margin
            } else {
                0.0
            };
            physics_info::draw(
                ui,
                &frame,
                top + panel_height + margin,
                y + height - reserved - margin,
            );
        }
        if self.chat_open || world.free_camera {
            return;
        }
        if let Some(map) = map {
            map.draw_inset(ui, player.position, self.view_yaw);
        }
        if self.action_hints
            && let Some(message) = if swimming {
                self.water_hint(player)
            } else {
                self.object_hint(&frame, &world.objects)
                    .or_else(|| self.action_hint(&frame))
            }
        {
            // Leave room for both corner panels even on narrow viewports.
            // Keep the bound key and the verb when the full hold hint is too wide.
            let (start, end) = if swimming {
                let inset = if map.is_some() && width >= 600. && height >= 400. {
                    2. * px + (14. * line).min(0.255 * width) + margin
                } else {
                    0.
                };
                let right = if world.weapons.state.is_some() {
                    ui.calc_text_size(crate::weapon_view::hud::label("scoped"))[0] + 48.
                } else {
                    0.
                };
                (inset + margin, width - right - margin)
            } else {
                (0.25 * width + margin, 0.75 * width - margin)
            };
            let measure = |text: &str| ui.calc_text_size(text)[0] + 2. * px + 2.;
            let message = if swimming && measure(&message) >= end - start {
                message.trim_end_matches(" (удерживать)")
            } else {
                message.as_str()
            };
            let size = [measure(message), line + 2.0 * py];
            if size[0] < end - start {
                let offset = ((width - size[0]) * 0.5).clamp(start, end - size[0]);
                ui.window("Действие###interaction-hint")
                    .position(
                        [x + offset, y + height - margin - size[1]],
                        Condition::Always,
                    )
                    .size(size, Condition::Always)
                    .flags(flags())
                    .bg_alpha(0.8)
                    .build(|| ui.text(message));
            }
        }
    }

    fn object_hint(&self, frame: &Frame<'_>, objects: &[oren_interact::Object]) -> Option<String> {
        use oren_interact::{Kind, Support};
        let player = frame.player;
        if objects.is_empty()
            || player.health <= 0.
            || frame.vehicle.is_some_and(|vehicle| vehicle.seated())
        {
            return None;
        }
        let id = player.identity.entity.get();
        let held = objects.iter().find(|o| o.held_by(id));
        let seated = objects.iter().any(|o| o.occupied_by(id));
        let nearby = if held.is_none() && !seated {
            let mut feet = player.position;
            feet[1] -= 0.5 * player.capsule_height;
            Some(oren_interact::nearest(objects, feet, self.view_yaw)?)
        } else {
            None
        };
        let binding = self
            .active_bindings()
            .bindings
            .iter()
            .find(|b| b.context == ControlContext::OnFoot && b.action == Action::Interact)
            .map(binding_chord)?;
        if let Some(item) = held {
            return Some(format!(
                "{binding}   Поставить   ·   {}   {:.1} кг",
                item.kind.name(),
                item.mass
            ));
        }
        if seated {
            return Some(format!("{binding}   Встать"));
        }
        let target = objects.get(nearby?)?;
        let text = match target.kind {
            Kind::Gate if target.locked => return Some("Калитка заперта".into()),
            Kind::Gate if target.blocked => "Калитка   ·   путь закрыт".into(),
            Kind::Gate if target.open > 0.5 => "Закрыть калитку".into(),
            Kind::Gate => "Открыть калитку".into(),
            Kind::Bench => "Сесть на скамейку".into(),
            kind if kind.portable() => {
                let action = if matches!(target.support, Support::Bed { .. }) {
                    "Из кузова"
                } else {
                    "Поднять"
                };
                format!("{action}   ·   {}   {:.1} кг", kind.name(), target.mass)
            }
            _ => return None,
        };
        Some(format!("{binding}   {text}"))
    }

    fn action_hint(&self, frame: &Frame<'_>) -> Option<String> {
        let local = frame.player;
        let target = frame.vehicle?;
        let car = target.car;
        let speed = Vec3::from_array(car.velocity).length();
        let stopped = speed < 5.0 / 3.6;
        if local.health <= 0.0 || !stopped {
            return None;
        }
        let context = if target.seated() {
            ControlContext::Vehicle
        } else {
            ControlContext::OnFoot
        };
        let key = |action| {
            self.active_bindings()
                .bindings
                .iter()
                .find(|binding| binding.context == context && binding.action == action)
                .map(binding_chord)
        };
        match target.location {
            Location::Driver | Location::Passenger => {
                let ignition = frame
                    .state
                    .vehicle_instruments
                    .filter(|data| usize::from(data.vehicle_index) == target.index)
                    .map(|data| data.ignition);
                let (action, label) = match (target.location, ignition) {
                    (Location::Driver, Some(VehicleIgnition::KeyOut)) => {
                        (Action::Key, "вставить ключ")
                    }
                    (Location::Driver, Some(VehicleIgnition::KeyInserted)) => {
                        (Action::Engine, "запустить двигатель")
                    }
                    _ => (Action::EnterDriver, "выйти"),
                };
                Some(format!("{}   {label}", key(action)?))
            }
            Location::OnBoard => None,
            Location::Nearby => {
                if !local.grounded
                    || local.crouched
                    || car.panels.locked()
                    || Vec3::from_array(local.position)
                        .distance_squared(Vec3::from_array(car.pose.position))
                        > 3.5_f32.powi(2)
                {
                    return None;
                }
                let driver = car.occupants[0]
                    .is_none()
                    .then(|| key(Action::EnterDriver))
                    .flatten();
                let passenger = car.occupants[1]
                    .is_none()
                    .then(|| key(Action::EnterPassenger))
                    .flatten();
                match (driver, passenger) {
                    (Some(driver), Some(passenger)) => {
                        Some(format!("{driver}   за руль      {passenger}   пассажиром"))
                    }
                    (Some(driver), None) => Some(format!("{driver}   за руль")),
                    (None, Some(passenger)) => Some(format!("{passenger}   пассажиром")),
                    (None, None) => None,
                }
            }
        }
    }
}
