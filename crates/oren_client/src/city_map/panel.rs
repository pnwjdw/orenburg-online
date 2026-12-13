//! Native ImGui control for a verified city overview.
use super::landmark::LandmarkLabel;
use super::map_camera::{MapCamera, Rect};
use super::overview_lines::OverviewLines;
use dear_imgui_rs::{Condition, MouseButton, Ui, WindowFlags};
use std::{collections::HashSet, io};

mod atlas;
mod inset;
mod network;

const BACKGROUND: [f32; 4] = [0.0784, 0.1059, 0.1412, 1.0];
const ROAD: [f32; 4] = [0.4980, 0.5686, 0.6392, 1.0];
const PLAYER: [f32; 4] = [0.5333, 0.8196, 0.9059, 1.0];
const MARKER: [f32; 4] = [0.9490, 0.7608, 0.3647, 1.0];

type Point = [f32; 2];
type Line = [Point; 2];

/// Verified linework, pointer ownership and current settings for the large city map.
pub struct MapPanel {
    bounds: Rect,
    roads: OverviewLines,
    pub(super) streets: Option<super::streets::Streets>,
    network: network::Layer,
    atlas: Option<atlas::Atlas>,
    view: Option<MapCamera>,
    marker: Option<[f64; 2]>,
    landmarks: Vec<LandmarkLabel>,
    cached: Vec<Line>,
    viewport: Option<[Point; 2]>,
    dragged: bool,
}

impl MapPanel {
    /// Create a panel only for the exact map corresponding to the embedded linework.
    pub fn new(bytes: &[u8], bounds: Rect, source: [u8; 32], index: [u8; 32]) -> io::Result<Self> {
        Ok(Self {
            bounds,
            roads: OverviewLines::decode(bytes, source, index)?,
            streets: None,
            network: network::Layer::default(),
            atlas: None,
            view: None,
            marker: None,
            landmarks: Vec::new(),
            cached: Vec::new(),
            viewport: None,
            dragged: false,
        })
    }

    pub(super) fn with_landmarks(mut self, landmarks: Vec<LandmarkLabel>) -> Self {
        self.landmarks = landmarks;
        self
    }

    pub(super) fn load_lines(&mut self, path: &std::path::Path, source: &str) {
        self.atlas = match atlas::Atlas::load(path, source, &self.roads, self.bounds) {
            Ok(data) => Some(data),
            Err(error) => {
                tracing::warn!(%error, "Карта доступна без классификации улиц и русел рек");
                None
            }
        };
        self.viewport = None;
    }

    /// Open the north-up map. A double click returns a server travel intention.
    pub fn draw(
        &mut self,
        ui: &Ui,
        opened: &mut bool,
        player: Option<[f64; 2]>,
        travel: bool,
        feedback: Option<&str>,
    ) -> Option<[f32; 2]> {
        let size = ui.io().display_size();
        if size[0] < 120.0 || size[1] < 100.0 {
            return None;
        }
        let margin = (size[0].min(size[1]) * 0.045).clamp(12.0, 36.0);
        ui.window("Карта Оренбурга")
            .bg_alpha(0.98)
            .opened(opened)
            .position([margin, margin], Condition::Always)
            .size(size.map(|length| length - 2.0 * margin), Condition::Always)
            .flags(
                WindowFlags::NO_MOVE
                    | WindowFlags::NO_RESIZE
                    | WindowFlags::NO_COLLAPSE
                    | WindowFlags::NO_SCROLLBAR
                    | WindowFlags::NO_SCROLL_WITH_MOUSE
                    | WindowFlags::NO_SAVED_SETTINGS,
            )
            .build(|| self.canvas(ui, player, travel, feedback))
            .flatten()
    }

    fn canvas(
        &mut self,
        ui: &Ui,
        player: Option<[f64; 2]>,
        travel: bool,
        feedback: Option<&str>,
    ) -> Option<[f32; 2]> {
        let controls = if travel {
            "Колесо — масштаб · Перетащить — сдвиг · Щелчок — метка · Двойной щелчок — переход"
        } else {
            "Колесо — масштаб · Перетащить — сдвиг · Щелчок — метка"
        };
        ui.text_wrapped(controls);
        let mut focus = None;
        if !self.landmarks.is_empty() {
            let current = self.landmarks.iter().find(|p| self.marker == Some(p.xz));
            let preview = current.map_or_else(
                || {
                    if self.marker.is_some() {
                        "Моя метка"
                    } else {
                        "Выбрать место на карте"
                    }
                },
                |p| p.text.as_ref(),
            );
            if let Some(_popup) = ui.begin_combo("##city-destinations", preview) {
                if ui.selectable_config("Снять метку").build() {
                    self.marker = None;
                }
                for (id, place) in self.landmarks.iter().enumerate() {
                    let name = format!("{}##destination-{id}", place.text);
                    if ui
                        .selectable_config(name)
                        .selected(self.marker == Some(place.xz))
                        .build()
                    {
                        self.marker = Some(place.xz);
                        focus = self.marker;
                    }
                }
            }
        }
        if let Some(feedback) = feedback {
            ui.text_wrapped(feedback);
        }
        let origin = ui.cursor_screen_pos();
        let size = ui.content_region_avail();
        let far = std::array::from_fn(|axis| origin[axis] + size[axis]);
        let bounds = Rect::new(origin.map(f64::from), far.map(f64::from)).ok()?;
        let mut view = self
            .view
            .or_else(|| MapCamera::overview(self.bounds, bounds).ok())?;
        let resize = self.viewport != Some([origin, far]);
        if resize {
            view.resize(bounds).ok()?;
            self.viewport = Some([origin, far]);
        }

        if let Some(xz) = focus {
            view.focus(xz);
        }
        let activate = ui.invisible_button("##city-map-canvas", size);
        let hover = ui.is_item_hovered();
        if hover && ui.is_mouse_clicked(MouseButton::Right) {
            self.marker = None;
        }
        let cursor = ui.mouse_pos().map(f64::from);
        let wheel = f64::from(ui.io().mouse_wheel());
        let zoom = hover && wheel != 0.0;
        if zoom {
            view.zoom(cursor, wheel);
        }

        let button = MouseButton::Left;
        let drag = ui.is_item_active() && ui.is_mouse_dragging(button);
        if hover && ui.is_mouse_clicked(button) {
            self.dragged = false;
        }
        if drag {
            view.drag(ui.io().mouse_delta().map(f64::from));
            self.dragged = true;
        }

        let pick = if hover && !self.dragged {
            view.pick(cursor)
        } else {
            None
        };
        let double = ui.is_mouse_double_clicked(button);
        if let Some(point) = pick
            && (activate || double)
        {
            self.marker = Some(point);
        }
        if resize || zoom || drag || focus.is_some() {
            let [near, far] = view.visible_world();
            self.network = network::Layer::prepare(
                self.streets.as_ref(),
                self.atlas.as_ref(),
                view,
                self.bounds,
            );
            self.cached.clear();
            if self.network.len() == 0 {
                self.cached = paint_lines(self.roads.candidates(near, far), view);
            }
        }
        self.view = Some(view);

        let draw = ui.get_window_draw_list();
        draw.add_rect(origin, far, BACKGROUND).filled(true).build();
        draw.with_clip_rect(origin, far, || {
            for &[from, to] in &self.cached {
                draw.add_line(from, to, ROAD).build();
            }
            self.network.draw(
                ui,
                &draw,
                [origin, far],
                [player, self.marker].map(|p| p.map(|v| view.pixel_at(v).map(|c| c as f32))),
            );
            super::landmark::draw_labels(&self.landmarks, ui, &draw, view, [origin, far]);
            if let Some(position) = self.marker {
                let pixel = view.pixel_at(position).map(|value| value as f32);
                draw.add_circle(pixel, 7.0, MARKER).thickness(2.0).build();
                draw.add_circle(pixel, 2.0, MARKER).filled(true).build();
            }
            if let Some(position) = player.filter(|point| self.bounds.contains(*point)) {
                let pixel = view.pixel_at(position).map(|value| value as f32);
                draw.add_circle(pixel, 7.0, BACKGROUND).filled(true).build();
                draw.add_circle(pixel, 5.0, PLAYER).filled(true).build();
                draw.add_circle(pixel, 2.0, [0.94, 1.0, 1.0, 1.0])
                    .filled(true)
                    .build();
            }
            let [label_width, label_height] = ui.calc_text_size("С");
            let scale = (label_height / 16.0).max(0.75);
            let label = [far[0] - label_width - 9.0 * scale, origin[1] + 7.0 * scale];
            let [x, y] = [label[0] - 8.0 * scale, label[1] + 2.0 * scale];
            let tip = [x, y];
            let color = u32::from_le_bytes([204, 224, 245, 255]);
            for end in [
                [x, y + 11.0 * scale],
                [x - 4.0 * scale, y + 4.0 * scale],
                [x + 4.0 * scale, y + 4.0 * scale],
            ] {
                draw.add_line(tip, end, color)
                    .thickness(1.6 * scale)
                    .build();
            }
            draw.add_text(label, color, "С");
        });
        if double && travel {
            pick.map(|coordinate| coordinate.map(|value| value as f32))
        } else {
            None
        }
    }
}

const MAX_ROAD_STROKES: usize = 8_192;

fn paint_lines(edges: impl Iterator<Item = [[f64; 2]; 2]>, view: MapCamera) -> Vec<Line> {
    let visible: Vec<_> = edges.filter_map(|edge| view.segment(edge)).collect();
    if visible.len() <= MAX_ROAD_STROKES {
        return visible.into_iter().map(screen_line).collect();
    }

    // Keep the 16-bit draw list bounded even at the whole-city scale.
    // Merge short segments only when both of their endpoints cover the same screen cells.
    let mut resolution = 1.0_f64;
    let mut occupied = HashSet::with_capacity(MAX_ROAD_STROKES + 1);
    let mut strokes = Vec::with_capacity(MAX_ROAD_STROKES);
    loop {
        occupied.clear();
        strokes.clear();
        for &[from, to] in &visible {
            let cell =
                |point: [f64; 2]| point.map(|coordinate| (coordinate / resolution).floor() as i32);
            let mut cells = [cell(from), cell(to)];
            cells.sort_unstable();
            if occupied.insert(cells) {
                if strokes.len() == MAX_ROAD_STROKES {
                    break;
                }
                strokes.push(screen_line([from, to]));
            }
        }
        if occupied.len() <= MAX_ROAD_STROKES {
            return strokes;
        }
        resolution *= 2.0;
    }
}

fn screen_line(line: [[f64; 2]; 2]) -> Line {
    line.map(|point| point.map(|coordinate| coordinate as f32))
}
