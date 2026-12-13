use super::{Filter, Gallery};
use dear_imgui_rs::{Condition, Ui, WindowFlags};
use oren_characters::animation::library::PlaybackPolicy;

impl Gallery {
    pub(crate) fn draw(&mut self, ui: &Ui) {
        if !self.open {
            return;
        }
        let mut keep = true;
        ui.window("Анимации персонажа###animation-gallery")
            .opened(&mut keep)
            .size([420.0, 370.0], Condition::FirstUseEver)
            .position([18.0, 60.0], Condition::FirstUseEver)
            .flags(WindowFlags::NO_SAVED_SETTINGS)
            .build(|| {
                ui.text("Локальный просмотр исходных движений");
                ui.text_disabled("Закрытие возвращает обычное управление персонажем.");
                ui.input_text("Поиск", &mut self.search).build();
                let filters = [Filter::All, Filter::Loop, Filter::OneShot, Filter::Pose];
                let mut filter = filters
                    .iter()
                    .position(|value| *value == self.filter)
                    .unwrap_or(0);
                if ui.combo_simple_string(
                    "Тип",
                    &mut filter,
                    &["Все", "Циклы", "Однократные", "Позы"],
                ) {
                    self.filter = filters[filter];
                }
                let query = self.search.trim().to_lowercase();
                let matching: Vec<_> = self
                    .clips
                    .iter()
                    .filter(|clip| {
                        self.filter.accepts(clip.policy)
                            && clip.name.to_lowercase().contains(&query)
                    })
                    .collect();
                ui.text(format!(
                    "Найдено {} из {}",
                    matching.len(),
                    self.clips.len()
                ));
                let mut labels = vec!["Выберите движение"];
                labels.extend(matching.iter().map(|clip| clip.name.as_str()));
                let mut selected = matching
                    .iter()
                    .position(|clip| Some(&clip.name) == self.selected.as_ref())
                    .map_or(0, |index| index + 1);
                if ui.combo_simple_string("Клип", &mut selected, &labels)
                    && let Some(clip) = selected
                        .checked_sub(1)
                        .and_then(|index| matching.get(index))
                {
                    self.request.clip = Some(clip.name.clone());
                }
                ui.separator();
                if let Some(clip) = self
                    .selected
                    .as_ref()
                    .and_then(|name| self.clips.iter().find(|clip| &clip.name == name))
                {
                    ui.text(&clip.name);
                    if self.session.is_some() {
                        if clip.policy == PlaybackPolicy::Pose {
                            ui.text_disabled("Статическая поза");
                        } else {
                            if ui.button(if self.paused {
                                "Воспроизвести"
                            } else {
                                "Пауза"
                            }) {
                                self.request.paused = Some(!self.paused);
                            }
                            ui.same_line();
                            if ui.button("Сначала") {
                                self.request.seek = Some(0.0);
                            }
                            let mut repeat = self.repeat;
                            if ui.checkbox("Повтор", &mut repeat) {
                                self.request.repeat = Some(repeat);
                            }
                        }
                        if clip.duration > 0.0 {
                            let mut position = self.position.clamp(0.0, clip.duration);
                            if ui.slider("Позиция, с", 0.0, clip.duration, &mut position) {
                                self.request.seek = Some(position);
                            }
                            ui.text_disabled("Перемотка ставит движение на паузу.");
                        }
                    }
                }
                if let Some(error) = &self.error {
                    ui.text_colored([1.0, 0.48, 0.40, 1.0], error);
                    if ui.button("Повторить") {
                        self.error = None;
                    }
                }
            });
        if !keep {
            self.close();
        }
    }
}
