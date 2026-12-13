//! Dear ImGui chat rendering and native editor callbacks.

use dear_imgui_rs::{HistoryDirection, InputTextCallbackHandler, TextCallbackData, Ui};
use oren_chat::{
    sim::CommandCatalog,
    view::{Completion, InputHistory, LineKind, color_spans},
};
use oren_client::settings::ChatSettings;
use oren_shared::{ChatKind, Permission};
use serde::Deserialize;
use std::time::Duration;

#[derive(Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelColor {
    kind: ChatKind,
    color: [u8; 3],
}

#[derive(Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Palette {
    version: u16,
    channels: Vec<ChannelColor>,
    command_success: [u8; 3],
    command_failure: [u8; 3],
}
impl Palette {
    pub fn parse(text: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let palette: Self = ron::from_str(text)?;
        let kinds = [
            ChatKind::System,
            ChatKind::Speech,
            ChatKind::Shout,
            ChatKind::Whisper,
            ChatKind::Action,
            ChatKind::Description,
            ChatKind::Attempt,
            ChatKind::OutOfCharacter,
        ];
        if palette.version != 1
            || palette.channels.len() != kinds.len()
            || kinds.iter().any(|kind| {
                palette
                    .channels
                    .iter()
                    .filter(|channel| channel.kind == *kind)
                    .count()
                    != 1
            })
        {
            return Err("Некорректная палитра чата".into());
        }
        Ok(palette)
    }
    pub fn color(&self, kind: LineKind) -> [u8; 3] {
        match kind {
            LineKind::Chat(kind) => self
                .channels
                .iter()
                .find(|channel| channel.kind == kind)
                .map_or([255; 3], |channel| channel.color),
            LineKind::Command(true) => self.command_success,
            LineKind::Command(false) => self.command_failure,
        }
    }
}

pub(crate) struct EditorCallbacks<'a> {
    pub history: &'a mut InputHistory,
    pub completion: &'a mut Completion,
    pub catalog: &'a CommandCatalog,
    pub permission: Permission,
    pub selection: &'a mut bool,
}
fn replace(mut data: TextCallbackData<'_>, text: &str) {
    let length = data.str().len();
    data.remove_chars(0, length);
    data.insert_chars(0, text);
    data.set_cursor_pos(text.len());
    data.clear_selection();
}
impl InputTextCallbackHandler for EditorCallbacks<'_> {
    fn char_filter(&mut self, character: char) -> Option<char> {
        (!character.is_control()).then_some(character)
    }
    fn on_history(&mut self, direction: HistoryDirection, data: TextCallbackData<'_>) {
        let selected = match direction {
            HistoryDirection::Up => self.history.up(data.str()),
            HistoryDirection::Down => self.history.down(),
        };
        if let Some(text) = selected {
            replace(data, text);
        }
    }
    fn on_completion(&mut self, data: TextCallbackData<'_>) {
        if let Some(text) = self
            .completion
            .complete(data.str(), self.catalog, self.permission)
        {
            replace(data, &text);
        }
    }
    fn on_always(&mut self, mut data: TextCallbackData<'_>) {
        *self.selection = data.has_selection();
        if let Some((boundary, _)) = data.str().char_indices().nth(144) {
            let length = data.str().len();
            data.remove_chars(boundary, length - boundary);
        }
    }
}

#[derive(Debug)]
struct RichRun<'a> {
    text: &'a str,
    color: [u8; 3],
    x: f32,
    row: usize,
}

fn layout_rich(
    text: &str,
    color: [u8; 3],
    width: f32,
    measure: impl Fn(&str) -> f32,
) -> (Vec<RichRun<'_>>, usize) {
    let mut runs = Vec::new();
    let (mut x, mut line) = (0.0, 0usize);
    for span in color_spans(text, color) {
        let mut start = 0;
        let mut run_x = x;
        for (index, character) in span.text.char_indices() {
            let end = index + character.len_utf8();
            let mut size = measure(&span.text[start..end]);
            if x > 0.0 && run_x + size > width {
                if index > start {
                    runs.push(RichRun {
                        text: &span.text[start..index],
                        color: span.color,
                        x: run_x,
                        row: line,
                    });
                }
                line += 1;
                run_x = 0.0;
                start = index;
                size = measure(&span.text[start..end]);
            }
            x = run_x + size;
        }
        if start < span.text.len() {
            runs.push(RichRun {
                text: &span.text[start..],
                color: span.color,
                x: run_x,
                row: line,
            });
        }
    }
    (runs, line + 1)
}

// Every run uses a pointer/end unformatted draw call; percent signs stay literal.
/// A passive transcript only occupies space for visible messages. Any
/// possibly wrapped message keeps the full history area available.
pub(crate) fn transcript_size(
    full: [f32; 2],
    row_height: f32,
    padding: f32,
    widths: impl Iterator<Item = f32>,
) -> [f32; 2] {
    let mut width = 0.0_f32;
    let mut count = 0;
    for measured in widths {
        if measured + padding >= full[0] {
            return full;
        }
        count += 1;
        width = width.max(measured + padding);
    }
    [
        width.max(100.).min(full[0]),
        (count.max(1) as f32 * row_height).min(full[1]),
    ]
}

pub(crate) fn draw_rich(ui: &Ui, text: &str, color: [u8; 3], width: f32, alpha: f32) -> usize {
    let origin = ui.cursor_screen_pos();
    let line_height = ui.current_font_size() + 3.0;
    let (runs, rows) = layout_rich(text, color, width, |text| ui.calc_text_size(text)[0]);
    let draw = ui.get_window_draw_list();
    for run in runs {
        let position = [origin[0] + run.x, origin[1] + run.row as f32 * line_height];
        let rgba = [
            f32::from(run.color[0]) / 255.0,
            f32::from(run.color[1]) / 255.0,
            f32::from(run.color[2]) / 255.0,
            alpha,
        ];
        draw.add_text(
            [position[0] + 1.0, position[1] + 1.0],
            [0.0, 0.0, 0.0, 0.8 * alpha],
            run.text,
        );
        draw.add_text(position, rgba, run.text);
    }
    ui.dummy([width, rows as f32 * line_height]);
    rows
}

pub(crate) fn fade_alpha(settings: &ChatSettings, age: Duration, active: bool) -> f32 {
    if active || !settings.fade_enabled {
        return 1.0;
    }
    let elapsed = (age.as_secs_f64() - f64::from(settings.fade_delay_seconds)).max(0.0);
    (1.0 - elapsed / f64::from(settings.fade_duration_seconds)).clamp(0.0, 1.0) as f32
}
