//! A separate north-up camera, centred on the player, never moves the full map.
use super::{BACKGROUND, MARKER, MapCamera, MapPanel, PLAYER, ROAD, Rect};
use dear_imgui_rs::{Condition, DrawListMut, Ui, WindowFlags};

const WATER: [f32; 4] = [0.102, 0.278, 0.392, 1.0];

fn water_band(draw: &DrawListMut<'_>, view: MapCamera, from: [f64; 2], to: [f64; 2]) {
    let a = view.pixel_at(from).map(|p| p as f32);
    let b = view.pixel_at(to).map(|p| p as f32);
    // AddRectFilled widens subpixel rows and scales their alpha. These rows
    // tile one opaque surface, so shared edges must have no individual fringe.
    // This primitive emits four exact vertices even at fractional coordinates.
    draw.add_rect_filled_multicolor(a, b, WATER, WATER, WATER, WATER);
}

fn heading(yaw: f32, [x, y]: [f32; 2], scale: f32) -> [[f32; 2]; 3] {
    // At zero yaw the camera faces -Z. Positive Y rotation turns west.
    let (sin, cos) = yaw.sin_cos();
    [[0.0, -10.0], [6.8, 6.5], [-6.8, 6.5]].map(|[dx, dy]| {
        [
            x + (dx * cos + dy * sin) * scale,
            y + (dy * cos - dx * sin) * scale,
        ]
    })
}

fn local_camera(centre: [f64; 2], origin: [f32; 2], far: [f32; 2]) -> Option<MapCamera> {
    let half_width = 140.0;
    let half_height = half_width * f64::from(far[1] - origin[1]) / f64::from(far[0] - origin[0]);
    let [x, z] = centre;
    let world = Rect::new(
        [x - half_width, z - half_height],
        [x + half_width, z + half_height],
    )
    .ok()?;
    MapCamera::inset(
        world,
        Rect::new(origin.map(f64::from), far.map(f64::from)).ok()?,
    )
    .ok()
}

fn marker_distance([x, z]: [f64; 2], target: [f64; 2]) -> String {
    let m = (target[0] - x).hypot(target[1] - z);
    if m < 5.0 {
        "Вы у метки".into()
    } else if m < 999.5 {
        format!("До метки  {m:.0} м")
    } else {
        format!("До метки  {:.1} км", m / 1000.).replace('.', ",")
    }
}

fn bearing([x, y]: [f32; 2], target: [f32; 2], half: [f32; 2]) -> Option<[[f32; 2]; 3]> {
    let (a, b) = (target[0] - x, target[1] - y);
    let scale = (a.abs() / half[0].max(1.)).max(b.abs() / half[1].max(1.));
    if scale <= 1. || !scale.is_finite() {
        return None;
    }
    let (dx, dy) = (a / a.hypot(b), b / a.hypot(b));
    let (tx, ty) = (x + a / scale, y + b / scale);
    Some([
        [tx, ty],
        [tx - 11. * dx - 6. * dy, ty - 11. * dy + 6. * dx],
        [tx - 11. * dx + 6. * dy, ty - 11. * dy - 6. * dx],
    ])
}

fn fit_name(ui: &Ui, value: &str, width: f32) -> String {
    if ui.calc_text_size(value)[0] <= width {
        return value.to_owned();
    }
    let mut fitted = String::new();
    let mut left = width - ui.calc_text_size("…")[0];
    for c in value.chars() {
        left -= ui.calc_text_size(c.encode_utf8(&mut [0; 4]))[0];
        if left <= 0.0 {
            break;
        }
        fitted.push(c);
    }
    fitted.push('…');
    fitted
}

impl MapPanel {
    pub(in crate::city_map) fn inset(
        &self,
        ui: &Ui,
        centre: [f64; 2],
        yaw: f32,
        labels: [Option<&str>; 2],
        shoreline: &crate::map_view::shoreline::Layer,
    ) {
        let viewport = ui.main_viewport();
        let [x, y] = viewport.work_pos();
        let [width, height] = viewport.work_size();
        if width < 600.0 || height < 400.0 || !self.bounds.contains(centre) || !yaw.is_finite() {
            return;
        }
        let line = ui.text_line_height();
        let margin = 0.8 * line;
        let [px, py] = ui.clone_style().window_padding();
        let rows = (labels.iter().flatten().count() + usize::from(self.marker.is_some())) as f32;
        let map_width = (14.0 * line).min(0.255 * width);
        let map_height = (map_width * 0.56).min(0.215 * height);
        let size = [
            2.0 * px + map_width,
            2.0 * py + map_height + rows * ui.text_line_height_with_spacing(),
        ];
        ui.window("Мини-карта###city-inset")
            .position(
                [x + margin, y + height - margin - size[1]],
                Condition::Always,
            )
            .size(size, Condition::Always)
            .bg_alpha(0.92)
            .flags(
                WindowFlags::NO_DECORATION
                    | WindowFlags::NO_INPUTS
                    | WindowFlags::NO_SAVED_SETTINGS
                    | WindowFlags::NO_NAV
                    | WindowFlags::NO_FOCUS_ON_APPEARING,
            )
            .build(|| {
                let origin = ui.cursor_screen_pos();
                let far = [origin[0] + map_width, origin[1] + map_height];
                let Some(view) = local_camera(centre, origin, far) else {
                    return;
                };
                let [min, max] = view.visible_world();
                let draw = ui.get_window_draw_list();
                draw.add_rect(origin, far, BACKGROUND)
                    .filled(true)
                    .rounding(5.0)
                    .build();
                draw.with_clip_rect(origin, far, || {
                    shoreline.visible([min, max], |from, to| water_band(&draw, view, from, to));
                    if let Some(atlas) = &self.atlas {
                        atlas.project(view, 2048).draw(&draw);
                    } else {
                        for [from, to] in self
                            .roads
                            .candidates(min, max)
                            .filter_map(|edge| view.segment(edge))
                            .take(2048)
                        {
                            draw.add_line(from.map(|v| v as f32), to.map(|v| v as f32), ROAD)
                                .thickness(2.2)
                                .build();
                        }
                    }
                    let pixel = view.pixel_at(centre).map(|v| v as f32);
                    let [tip, right, left] = heading(yaw, pixel, line / 17.0);
                    draw.add_triangle(tip, right, left, PLAYER)
                        .filled(true)
                        .build();
                    draw.add_triangle(tip, right, left, [0.05, 0.12, 0.16, 1.0])
                        .thickness(1.3)
                        .build();
                    let north = [far[0] - line, origin[1] + line];
                    draw.add_circle(north, 0.8 * line, [0.02, 0.05, 0.09, 0.9])
                        .filled(true)
                        .build();
                    let [w, h] = ui.calc_text_size("С");
                    draw.add_text(
                        [north[0] - w * 0.5, north[1] - h * 0.5],
                        [0.88, 0.94, 1.0, 1.0],
                        "С",
                    );
                    if let Some(marker) = self.marker {
                        let spot = view.pixel_at(marker).map(|v| v as f32);
                        let half = [map_width * 0.5 - 8., map_height * 0.5 - 8.];
                        if let Some([a, b, c]) = bearing(pixel, spot, half) {
                            draw.add_triangle(a, b, c, MARKER).filled(true).build();
                            draw.add_triangle(a, b, c, BACKGROUND)
                                .thickness(1.2)
                                .build();
                        } else {
                            draw.add_circle(spot, 6., MARKER).thickness(2.5).build();
                        }
                    }
                });
                ui.dummy([map_width, map_height]);
                if let Some(target) = self.marker {
                    ui.text_colored(MARKER, marker_distance(centre, target));
                }
                if let Some(road) = labels[0] {
                    ui.text(fit_name(ui, road, map_width));
                }
                if let Some(district) = labels[1] {
                    ui.text_colored([0.72, 0.84, 0.94, 1.0], fit_name(ui, district, map_width));
                }
            });
    }
}
