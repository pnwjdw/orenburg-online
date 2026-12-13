//! Scrollable, read-only credits from the installed game's attribution files.
use super::InputRuntime;
use dear_imgui_rs::{Condition, TreeNodeFlags, Ui, WindowFlags};
use oren_mapgen::storage::{OSM_ATTRIBUTION, OSM_ATTRIBUTION_URL, OSM_LICENSE};
use std::{fs::File, io::Read, path::Path, sync::OnceLock};

const ACCENT: [f32; 4] = [0.58, 0.83, 0.96, 1.0];
const MAX_TEXT: u64 = 256 * 1024;
const LICENCES: [(&str, &str); 5] = [
    ("Noto Sans · SIL OFL 1.1", "NotoSans-OFL.txt"),
    (
        "KayKit · Character Animations",
        "KayKit-Character-Animations-CC0.txt",
    ),
    (
        "Quaternius · Universal Base Characters",
        "Quaternius-Base-CC0.txt",
    ),
    (
        "Quaternius · Universal Animation Library",
        "Quaternius-UAL1-CC0.txt",
    ),
    (
        "Quaternius · Universal Animation Library 2",
        "Quaternius-UAL2-CC0.txt",
    ),
];

#[derive(Default)]
struct Credits {
    works: Vec<Work>,
    notes: Vec<String>,
    texts: Vec<(&'static str, Option<String>)>,
}

struct Work {
    files: String,
    source: String,
    author: String,
    license: String,
    changes: String,
}

fn read_text(path: &Path) -> Option<String> {
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(MAX_TEXT + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() <= MAX_TEXT as usize && !text.trim().is_empty() && !text.contains('\0'))
        .then_some(text)
}

// Show link targets as literal text. The manifest never provides paths to read or open.
fn plain(value: &str) -> String {
    value.trim().replace(['`', '['], "").replace("](", " (")
}

impl Credits {
    fn read(assets: &Path) -> Self {
        let mut credits = Self::default();
        if let Some(text) = read_text(&assets.join("LICENSES.md")) {
            for line in text.lines().map(str::trim) {
                if line.is_empty() || line.starts_with("# ") {
                    continue;
                }
                if !line.starts_with('|') {
                    credits.notes.push(plain(line));
                    continue;
                }
                let mut fields = line.trim_matches('|').split('|').map(plain);
                if let [
                    Some(files),
                    Some(source),
                    Some(author),
                    Some(license),
                    Some(changes),
                ] = std::array::from_fn(|_| fields.next())
                    && !matches!(files.as_str(), "Файл" | "---" | "")
                    && fields.next().is_none()
                {
                    credits.works.push(Work {
                        files,
                        source,
                        author,
                        license,
                        changes,
                    });
                }
            }
        }
        let directory = assets.join("licenses");
        for (name, filename) in LICENCES {
            credits
                .texts
                .push((name, read_text(&directory.join(filename))));
        }
        credits
    }

    fn sources(&self, ui: &Ui) {
        if self.works.is_empty() {
            ui.text_wrapped("Нет сведений об ассетах. Проверьте файл assets/LICENSES.md.");
            return;
        }
        for (index, work) in self.works.iter().enumerate() {
            ui.text_colored(ACCENT, &work.author);
            ui.text_wrapped(&work.license);
            ui.text_wrapped(&work.files);
            if ui.collapsing_header(
                format!("Источник и изменения##work-{index}"),
                TreeNodeFlags::empty(),
            ) {
                ui.text_wrapped(&work.source);
                ui.spacing();
                ui.text_wrapped(&work.changes);
            }
            ui.spacing();
            ui.separator();
            ui.spacing();
        }
    }

    fn map(&self, ui: &Ui) {
        ui.text_wrapped(OSM_ATTRIBUTION_URL);
        for line in &self.notes {
            if let Some(title) = line.strip_prefix("### ") {
                ui.spacing();
                ui.text_colored(ACCENT, title);
            } else {
                ui.text_wrapped(line);
            }
            ui.spacing();
        }
    }

    fn licences(&self, ui: &Ui) {
        for (name, text) in &self.texts {
            if ui.collapsing_header(*name, TreeNodeFlags::empty()) {
                if let Some(text) = text {
                    for line in text.lines() {
                        if line.trim().is_empty() {
                            ui.spacing();
                        } else {
                            ui.text_wrapped(line.trim());
                        }
                    }
                } else {
                    ui.text_wrapped("Текст не найден в assets/licenses.");
                }
            }
        }
    }
}

impl InputRuntime {
    pub(super) fn draw_credits(&mut self, ui: &Ui) {
        static DATA: OnceLock<Credits> = OnceLock::new();
        let data = DATA.get_or_init(|| Credits::read(Path::new("assets")));
        self.credits_open = draw(ui, self.viewport, data);
    }
}

fn draw(ui: &Ui, [width, height]: [f32; 2], data: &Credits) -> bool {
    let size = [
        (width - 24.0).clamp(1.0, 790.0),
        (height - 24.0).clamp(1.0, 610.0),
    ];
    let position = [(width - size[0]) * 0.5, (height - size[1]) * 0.5];
    let mut open = true;
    let mut back = false;
    ui.window("Титры и лицензии###credits")
        .opened(&mut open)
        .position(position, Condition::Always)
        .size(size, Condition::Always)
        .flags(
            WindowFlags::NO_MOVE
                | WindowFlags::NO_RESIZE
                | WindowFlags::NO_COLLAPSE
                | WindowFlags::NO_SAVED_SETTINGS,
        )
        .build(|| {
            back = ui.button("Назад (Esc)");
            ui.same_line();
            ui.text_colored(
                ACCENT,
                format!(
                    "{}   {}",
                    oren_shared::GAME_TITLE,
                    env!("CARGO_PKG_VERSION")
                ),
            );
            ui.text_wrapped(format!("{OSM_ATTRIBUTION} · {OSM_LICENSE}"));
            ui.separator();
            if let Some(_tabs) = ui.tab_bar("##credits-pages") {
                if let Some(_page) = ui.tab_item("Авторы") {
                    ui.child_window("##credits-authors")
                        .build(ui, || data.sources(ui));
                }
                if let Some(_page) = ui.tab_item("Карта и рельеф") {
                    ui.child_window("##credits-map").build(ui, || data.map(ui));
                }
                if let Some(_page) = ui.tab_item("Лицензии") {
                    ui.child_window("##credits-licenses")
                        .build(ui, || data.licences(ui));
                }
            }
        });
    open && !back
}
