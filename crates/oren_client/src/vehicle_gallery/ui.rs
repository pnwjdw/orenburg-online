mod finishes;

use super::Gallery;
use crate::replication::ClientWorld;
use bevy::math::Vec3;
use dear_imgui_rs::{Condition, ListClipper, StyleColor, Ui, WindowFlags};
use oren_shared::{
    VEHICLE_TUNING_DISTANCE, VEHICLE_TUNING_SPEED, VehicleCustomization, VehicleSnapshot,
};
use oren_vehicles::TuningSlot;

impl Gallery {
    pub(crate) fn draw(&mut self, ui: &Ui, world: &ClientWorld) -> Option<VehicleCustomization> {
        if !self.open {
            return None;
        }
        let mut keep = true;
        let busy = self.is_busy();
        let mut choice = None;
        let mut vehicle_choice = None;
        let mut apply = None;
        let can_paint = self.can_choose_body_color();
        let can_customize = can_paint || !self.catalog.index.parts.is_empty();
        let target = can_customize.then(|| self.tuning_target(world)).flatten();
        if can_paint
            && !self.paint_edited
            && let Some(car) = target
        {
            self.paint_rgb = car
                .paint
                .map(|rgb| rgb.map(|channel| f32::from(channel) / 255.0));
        }
        ui.window("Автомобиль и тюнинг###vehicle-gallery")
            .opened(&mut keep)
            .position([16.0, 60.0], Condition::FirstUseEver)
            .size([390.0, 428.0], Condition::FirstUseEver)
            .flags(WindowFlags::NO_SAVED_SETTINGS)
            .build(|| {
                let groups = finishes::groups(|id| self.catalog.vehicle_metadata(id));
                let current = self.loadout.vehicle();
                let current_finish = finishes::family_of(&groups, current);
                let current_name = current_finish
                    .map_or(self.catalog.index.vehicle.name.as_str(), |(family, _)| {
                        family.name
                    });
                if busy {
                    ui.text(current_name);
                } else if let Some(_combo) = ui.begin_combo("Автомобиль", current_name) {
                    ui.input_text("Поиск автомобиля", &mut self.vehicle_search)
                        .build();
                    let query = self.vehicle_search.trim().to_lowercase();
                    let rows = finishes::vehicle_rows(&self.catalog.vehicles(), &groups, &query);
                    if rows.is_empty() {
                        ui.text_disabled("Автомобили не найдены");
                    }
                    for row in ListClipper::new(rows.len()).begin(ui).iter() {
                        let vehicle = rows[row];
                        let family = finishes::family_of(&groups, &vehicle.id);
                        let name = family.map_or(vehicle.name.as_str(), |(group, _)| group.name);
                        let selected = family.map_or(&vehicle.id == current, |(group, _)| {
                            group.variants.iter().any(|variant| &variant.id == current)
                        });
                        if ui
                            .selectable_config(format!("{name}##vehicle-{}", vehicle.id))
                            .selected(selected)
                            .build()
                            && !selected
                        {
                            vehicle_choice = Some(vehicle.id.clone());
                        }
                    }
                }
                if let Some((family, mut finish)) = current_finish {
                    if busy {
                        ui.text(family.labels[finish]);
                    } else if ui.combo_simple_string("Исполнение", &mut finish, &family.labels)
                    {
                        vehicle_choice = family.variants.get(finish).map(|row| row.id.clone());
                    }
                }
                ui.separator();
                if can_paint && !busy {
                    let mut rgb = self.paint_rgb.unwrap_or([1.0; 3]);
                    if ui.color_edit3("Цвет кузова", &mut rgb) {
                        self.paint_rgb = Some(rgb.map(|value| value.clamp(0.0, 1.0)));
                        self.paint_edited = true;
                    }
                    if self.paint_rgb.is_some() && ui.button("Исходный цвет") {
                        self.paint_rgb = None;
                        self.paint_edited = true;
                    }
                }
                for slot in TuningSlot::ALL {
                    let default_label = match slot {
                        TuningSlot::FrontBumper => "Передний бампер",
                        TuningSlot::RearBumper => "Задний бампер",
                        TuningSlot::SideSkirts => "Пороги",
                        TuningSlot::Spoiler if self.loadout.vehicle().as_str() == "g6319amg" => {
                            "Навеска сзади"
                        }
                        TuningSlot::Spoiler => "Спойлер",
                        TuningSlot::Wheels => "Колёса",
                        TuningSlot::Hood => "Накладка капота",
                        TuningSlot::Roof => "Крыша",
                        TuningSlot::Exhaust => "Выхлоп",
                    };
                    let label = self
                        .catalog
                        .index
                        .vehicle
                        .slot_labels
                        .get(slot.asset_key())
                        .map_or(default_label, String::as_str);
                    let parts: Vec<_> = self
                        .catalog
                        .definitions
                        .parts_for(self.loadout.vehicle())
                        .filter(|part| part.slot == slot)
                        .collect();
                    if parts.is_empty() {
                        continue;
                    }
                    let mut labels = vec!["Штатная комплектация"];
                    labels.extend(parts.iter().map(|part| part.name.as_str()));
                    let mut selected = self
                        .loadout
                        .installed(slot)
                        .and_then(|id| parts.iter().position(|part| &part.id == id))
                        .map_or(0, |index| index + 1);
                    if busy {
                        ui.text(format!("{label}: {}", labels[selected]));
                    } else {
                        ui.set_next_item_width(228.0);
                        if ui.combo_simple_string(label, &mut selected, &labels) {
                            let selected_part = selected
                                .checked_sub(1)
                                .and_then(|index| parts.get(index))
                                .map(|part| part.id.clone());
                            choice = Some((slot, selected_part));
                        }
                    }
                }
                ui.separator();
                ui.slider("Ракурс", -180.0, 180.0, &mut self.azimuth);
                ui.slider("Высота взгляда", 4.0, 65.0, &mut self.elevation);
                let (_, distance) = super::stock_framing(self.catalog.stock.metadata.bounds);
                ui.slider(
                    "Расстояние",
                    4.0,
                    (distance * 1.4).max(12.0),
                    &mut self.distance,
                );
                if ui.button("Исходный ракурс") {
                    self.azimuth = -145.0;
                    self.elevation = 22.0;
                    self.distance = distance;
                }
                if busy && self.error.is_none() {
                    ui.text_disabled("Загрузка модели…");
                }
                if let Some(error) = &self.error {
                    let _color = ui.push_style_color(StyleColor::Text, [1.0, 0.48, 0.40, 1.0]);
                    ui.text_wrapped(error);
                }
                if let Some(car) = target {
                    let label = format!("Установить на машину № {}", car.id.get());
                    if !busy && ui.button(label) {
                        apply = Some(self.customization(car));
                    }
                } else if !busy && !can_customize {
                    ui.text_disabled("Для этой модели пока нет доступных вариантов тюнинга.");
                } else if !busy {
                    ui.text_wrapped(
                        "Для установки подойдите к своей припаркованной машине этой модели.",
                    );
                }
            });
        if !keep {
            self.close();
        }
        if let Some(id) = vehicle_choice {
            if let Err(error) = self.select_vehicle(&id) {
                self.error = Some(error);
            }
            return None;
        }
        if let Some((slot, part)) = choice
            && let Err(error) = self.select(slot, part)
        {
            self.error = Some(error);
        }
        apply
    }

    fn tuning_target<'a>(&self, world: &'a ClientWorld) -> Option<&'a VehicleSnapshot> {
        let identity = world.identity.as_ref()?;
        let snapshot = world.snapshots.latest()?;
        let player = snapshot
            .players
            .iter()
            .find(|p| p.identity.player == identity.player)?;
        if !player.grounded || player.health <= 0.0 {
            return None;
        }
        let origin = Vec3::from_array(player.position);
        snapshot
            .vehicles
            .iter()
            .filter_map(|car| {
                let distance = origin.distance_squared(Vec3::from_array(car.pose.position));
                (car.owner == identity.player
                    && car.model == self.loadout.vehicle().as_str()
                    && car.model_sha256 == self.catalog.stock.metadata.sha256
                    && car.occupants == [None; 2]
                    && Vec3::from_array(car.velocity).length_squared()
                        <= VEHICLE_TUNING_SPEED.powi(2)
                    && distance <= VEHICLE_TUNING_DISTANCE.powi(2))
                .then_some((car, distance))
            })
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(car, _)| car)
    }

    fn can_choose_body_color(&self) -> bool {
        self.catalog.user_supplied() && self.catalog.stock.paint_available
    }

    fn customization(&self, car: &VehicleSnapshot) -> VehicleCustomization {
        VehicleCustomization {
            vehicle: car.id,
            stock_sha256: car.model_sha256.clone(),
            parts: self
                .loadout
                .definition()
                .installed
                .into_iter()
                .map(|installed| installed.part.as_str().to_owned())
                .collect(),
            paint: self
                .paint_rgb
                .filter(|_| self.can_choose_body_color())
                .map(|rgb| rgb.map(|channel| (channel * 255.0).round() as u8)),
        }
    }
}
