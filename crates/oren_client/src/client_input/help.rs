use super::{ClientWorld, InputRuntime};
use bevy_input::keyboard::KeyCode;
use dear_imgui_rs::{Condition, Ui, WindowFlags};
use oren_chat::sim::CommandDefinition;
use oren_client::input::{Action, Binding, ControlContext, Modifier, PhysicalButton};

impl InputRuntime {
    pub(super) fn help_commands<'a>(
        &'a self,
        world: &'a ClientWorld,
    ) -> impl Iterator<Item = &'a CommandDefinition> {
        world
            .identity
            .iter()
            .flat_map(move |identity| self.data.catalog.available(identity.permission))
    }

    pub(crate) fn draw_help(&mut self, ui: &Ui, world: &ClientWorld) {
        if !self.help_open {
            return;
        }
        let [width, height] = self.viewport;
        let size = [
            (width - 24.0).clamp(1.0, 640.0),
            (height - 24.0).clamp(1.0, 540.0),
        ];
        let position = [(width - size[0]) * 0.5, (height - size[1]) * 0.5];
        let mut open = self.help_open;
        ui.window("Справка###game-help")
            .position(position, Condition::Always)
            .size(size, Condition::Always)
            .opened(&mut open)
            .flags(
                WindowFlags::NO_MOVE
                    | WindowFlags::NO_RESIZE
                    | WindowFlags::NO_COLLAPSE
                    | WindowFlags::NO_SAVED_SETTINGS,
            )
            .build(|| {
                if let Some(_tabs) = ui.tab_bar("##help-tabs") {
                    if let Some(_tab) = ui.tab_item("Управление") {
                        ui.child_window("##help-controls").build(ui, || {
                            let trip = self.trip_steps(world);
                            if !trip.is_empty() {
                                ui.text_colored([0.58, 0.83, 0.96, 1.0], "Первая поездка");
                                for (index, step) in trip.iter().enumerate() {
                                    ui.text_wrapped(format!("{}. {step}", index + 1));
                                }
                                ui.spacing();
                                ui.separator();
                                ui.spacing();
                            }
                            self.draw_help_controls(ui);
                        });
                    }
                    if let Some(_tab) = ui.tab_item("Команды") {
                        ui.child_window("##help-commands").build(ui, || {
                            if world.identity.is_none() {
                                ui.text("Подключение к серверу…");
                            }
                            for command in self.help_commands(world) {
                                ui.text_wrapped(command.usage());
                                ui.text_wrapped(&command.description);
                                ui.spacing();
                            }
                        });
                    }
                }
            });
        self.help_open = open;
    }

    pub(super) fn trip_steps(&self, world: &ClientWorld) -> Vec<String> {
        if world.identity.is_none() || world.disconnected.is_some() {
            return Vec::new();
        }
        let command = |handler: &str| {
            self.help_commands(world)
                .find(|cmd| cmd.handler == handler)
                .map(|cmd| format!("/{}", cmd.name))
        };
        let keys = |context, action| {
            self.active_bindings()
                .bindings
                .iter()
                .filter(|binding| binding.context == context && binding.action == action)
                .map(binding_chord)
                .collect::<Vec<_>>()
                .join(" или ")
        };
        let on_foot = |action| keys(ControlContext::OnFoot, action);
        let driving = |action| keys(ControlContext::Vehicle, action);
        let chat = keys(ControlContext::Global, Action::OpenChat);
        let mut steps = Vec::new();
        if !chat.is_empty()
            && let Some(spawn) = command("vehicle.spawn")
        {
            steps.push(format!(
                "На свободном месте откройте чат ({chat}), введите {spawn} sedan и нажмите Enter."
            ));
        }
        let driver = on_foot(Action::EnterDriver);
        let passenger = on_foot(Action::EnterPassenger);
        if !driver.is_empty() {
            let mut line = format!("Подойдите к двери и нажмите {driver}, чтобы сесть за руль.");
            if !passenger.is_empty() {
                line.push_str(&format!(" Пассажирское место — {passenger}."));
            }
            steps.push(line);
        }
        let shortcut = |action, handler: &str| {
            let key = driving(action);
            match (
                key.is_empty(),
                command(handler).filter(|_| !chat.is_empty()),
            ) {
                (true, Some(cmd)) => cmd,
                (false, Some(cmd)) => format!("{key} или {cmd}"),
                (_, None) => key,
            }
        };
        let key = shortcut(Action::Key, "vehicle.key");
        let engine = shortcut(Action::Engine, "vehicle.engine");
        if !key.is_empty() && !engine.is_empty() {
            steps.push(format!(
                "Вставьте ключ ({key}), затем запустите двигатель ({engine})."
            ));
        }
        let controls = [
            (Action::Throttle, "газ"),
            (Action::Brake, "тормоз и задний ход"),
            (Action::SteerLeft, "влево"),
            (Action::SteerRight, "вправо"),
        ]
        .into_iter()
        .filter_map(|(action, label)| {
            let button = driving(action);
            (!button.is_empty()).then(|| format!("{button} — {label}"))
        })
        .collect::<Vec<_>>();
        if !controls.is_empty() {
            steps.push(format!("{}.", controls.join(", ")));
        }
        let exit = driving(Action::EnterDriver);
        if !exit.is_empty() {
            steps.push(format!("Остановитесь и нажмите {exit}, чтобы выйти."));
        }
        steps
    }

    fn draw_help_controls(&self, ui: &Ui) {
        for (context, title) in [
            (ControlContext::Global, "Интерфейс и камера"),
            (ControlContext::OnFoot, "Пешком"),
            (ControlContext::Vehicle, "В машине"),
        ] {
            let mut bindings = self
                .active_bindings()
                .bindings
                .iter()
                .filter(|binding| binding.context == context)
                .peekable();
            if bindings.peek().is_none() {
                continue;
            }
            ui.text_disabled(title);
            for binding in bindings {
                ui.text_wrapped(format!(
                    "{} — {}",
                    binding_chord(binding),
                    action_title(binding.action)
                ));
            }
            ui.spacing();
        }
    }
}

pub(super) fn binding_chord(binding: &Binding) -> String {
    use bevy_input::mouse::MouseButton;

    let mut chord = String::new();
    for modifier in &binding.modifiers {
        chord.push_str(match modifier {
            Modifier::Control => "Ctrl+",
            Modifier::Shift => "Shift+",
            Modifier::Alt => "Alt+",
            Modifier::Super => "Win+",
        });
    }
    match binding.button {
        PhysicalButton::Key(key) => match key {
            KeyCode::Escape => chord.push_str("Esc"),
            KeyCode::Space => chord.push_str("Пробел"),
            KeyCode::ShiftLeft => chord.push_str("Левый Shift"),
            KeyCode::ShiftRight => chord.push_str("Правый Shift"),
            KeyCode::AltLeft => chord.push_str("Левый Alt"),
            KeyCode::AltRight => chord.push_str("Правый Alt"),
            _ => {
                let name = format!("{key:?}");
                chord.push_str(
                    name.strip_prefix("Key")
                        .or_else(|| name.strip_prefix("Digit"))
                        .unwrap_or(&name),
                );
            }
        },
        PhysicalButton::Mouse(button) => match button {
            MouseButton::Left => chord.push_str("ЛКМ"),
            MouseButton::Right => chord.push_str("ПКМ"),
            MouseButton::Middle => chord.push_str("СКМ"),
            MouseButton::Back => chord.push_str("Мышь 4"),
            MouseButton::Forward => chord.push_str("Мышь 5"),
            MouseButton::Other(index) => chord.push_str(&format!("Мышь {index}")),
        },
    }
    chord
}

fn action_title(action: Action) -> &'static str {
    match action {
        Action::MoveForward => "Вперёд",
        Action::MoveBack => "Назад",
        Action::MoveLeft => "Влево",
        Action::MoveRight => "Вправо",
        Action::Sprint => "Бег",
        Action::Walk => "Медленный шаг",
        Action::Jump => "Прыжок и преодоление препятствия",
        Action::Crouch => "Присесть или нырнуть",
        Action::EnterDriver => "Сесть за руль или выйти",
        Action::EnterPassenger => "Сесть пассажиром",
        Action::Interact => "Действие рядом",
        Action::CameraCycle => "Сменить вид камеры",
        Action::FreeCamera => "Свободная камера",
        Action::Appearance => "Редактор внешности",
        Action::Weapon1 => "Оружие 1",
        Action::Weapon2 => "Оружие 2",
        Action::Weapon3 => "Оружие 3",
        Action::Weapon4 => "Оружие 4",
        Action::Weapon5 => "Оружие 5",
        Action::Weapon6 => "Оружие 6",
        Action::Weapon7 => "Оружие 7",
        Action::PreviousWeapon => "Предыдущее оружие",
        Action::NextWeapon => "Следующее оружие",
        Action::Fire => "Стрельба",
        Action::Aim => "Прицелиться",
        Action::Reload => "Перезарядить",
        Action::OpenChat => "Открыть чат",
        Action::Map => "Карта",
        Action::Menu => "Меню паузы",
        Action::Help => "Справка",
        Action::Fps => "FPS и время кадра",
        Action::Screenshot => "Скриншот",
        Action::HideUi => "Показать или скрыть HUD",
        Action::Throttle => "Газ",
        Action::Brake => "Тормоз и задний ход",
        Action::SteerLeft => "Руль влево",
        Action::SteerRight => "Руль вправо",
        Action::Handbrake => "Ручник",
        Action::Key => "Вставить или вынуть ключ",
        Action::Engine => "Двигатель",
        Action::Lights => "Фары",
        Action::IndicatorLeft => "Левый поворотник",
        Action::IndicatorRight => "Правый поворотник",
        Action::Hazard => "Аварийная сигнализация",
        Action::Horn => "Сигнал",
        Action::Door => "Дверь",
        Action::Hood => "Капот",
        Action::Trunk => "Багажник или откидной борт",
        Action::Lock => "Замок машины",
        Action::Wipers => "Стеклоочиститель",
        Action::Washer => "Омыватель",
        Action::Window => "Стекло двери",
        Action::InteriorLight => "Свет в салоне",
        Action::LookBack => "Посмотреть назад",
    }
}
