//! Generalise complete named OSM ways at city scale, retaining each way's endpoints.
use super::atlas::{Atlas, Strokes};
use super::{Line, MapCamera, Point, Rect, screen_line};
use crate::city_map::streets::Streets;
use dear_imgui_rs::{DrawListMut, Ui};

const LIMIT: usize = 6_800;
const LOCAL: [f32; 4] = [0.35, 0.46, 0.56, 1.0];
const MAIN: [f32; 4] = [0.94, 0.79, 0.51, 1.0];

#[derive(Default)]
pub(super) struct Layer {
    styled: Strokes,
    local: Vec<Line>,
    main: Vec<Line>,
    labels: Vec<(String, Point, bool)>,
}

fn major(name: &str) -> bool {
    ["проспект", "шоссе", "тракт", "магистраль", "объездная"]
        .iter()
        .any(|&key| name.contains(key))
        || matches!(
            name,
            "Советская улица" | "Салмышская улица" | "Туркестанская улица" | "улица Чкалова"
        )
}

// Douglas-Peucker with balanced splits after a depth limit on pathological inputs.
pub(super) fn simplify(points: &[Point], tolerance2: f32, depth: usize, output: &mut Vec<Point>) {
    let a = points[0];
    let b = points[points.len() - 1];
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let norm = (dx * dx + dy * dy).max(f32::EPSILON);
    let mut error = tolerance2;
    let mut split = 0;
    for (i, &[x, y]) in points.iter().enumerate().take(points.len() - 1).skip(1) {
        let t = (((x - a[0]) * dx + (y - a[1]) * dy) / norm).clamp(0.0, 1.0);
        let d = (x - a[0] - t * dx).powi(2) + (y - a[1] - t * dy).powi(2);
        if d > error {
            error = d;
            split = i;
        }
    }
    if split == 0 {
        output.push(b);
    } else {
        if depth >= 18 {
            split = points.len() / 2;
        }
        simplify(&points[..=split], tolerance2, depth + 1, output);
        simplify(&points[split..], tolerance2, depth + 1, output);
    }
}

impl Layer {
    pub(super) fn len(&self) -> usize {
        self.local.len() + self.main.len() + self.styled.count
    }

    pub(super) fn prepare(
        streets: Option<&Streets>,
        atlas: Option<&Atlas>,
        view: MapCamera,
        bounds: Rect,
    ) -> Self {
        let mut layer = Self::default();
        if let Some(atlas) = atlas {
            layer.styled = atlas.project(view, LIMIT);
        }
        let Some(streets) = streets else { return layer };
        let scale = (view.world_at([1.0, 0.0])[0] - view.world_at([0.0, 0.0])[0]) as f32;
        // At close range the verified overview contains even unnamed service roads.
        if scale <= 2.5 {
            return layer;
        }
        let mut ways = Vec::new();
        let mut path = Vec::new();
        for (name, points) in streets.paths() {
            let main = major(name);
            path.clear();
            path.push(points[0]);
            simplify(
                points,
                (scale * if main { 0.38 } else { 0.72 }).powi(2),
                0,
                &mut path,
            );
            let lines: Vec<_> = path
                .array_windows::<2>()
                .filter_map(|edge| {
                    let world = edge.map(|p| p.map(f64::from));
                    if !world.iter().all(|&p| bounds.contains(p)) {
                        return None;
                    }
                    view.segment(world).map(screen_line)
                })
                .collect();
            let length: f32 = lines
                .iter()
                .map(|[a, b]| (a[0] - b[0]).hypot(a[1] - b[1]))
                .sum();
            if length > 0.4 {
                ways.push((main, length, name, lines));
            }
        }
        ways.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.total_cmp(&a.1)));
        for (i, (main, length, name, lines)) in ways.into_iter().enumerate() {
            if layer.styled.count == 0 && layer.len() + lines.len() > LIMIT {
                continue;
            }
            let [a, b] = lines[lines.len() / 2];
            let at = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
            if scale >= 23.0 {
                if i < 180
                    && let Some(district) =
                        streets.district(view.world_at(at.map(f64::from)).map(|c| c as f32))
                {
                    layer.labels.push((district.to_owned(), at, true));
                }
            } else if (main || scale < 9.0)
                && length > 25.0
                && name.chars().count() <= 32
                && layer.labels.len() < 160
            {
                layer.labels.push((name.to_owned(), at, false));
            }
            if layer.styled.count > 0 {
                continue;
            }
            if main {
                layer.main.extend(lines);
            } else {
                layer.local.extend(lines);
            }
        }
        layer
    }

    pub(super) fn draw(
        &self,
        ui: &Ui,
        draw: &DrawListMut<'_>,
        [lo, hi]: Line,
        markers: [Option<Point>; 2],
    ) {
        self.styled.draw(draw);
        for &[a, b] in &self.local {
            draw.add_line(a, b, LOCAL).build();
        }
        for &[a, b] in &self.main {
            draw.add_line(a, b, MAIN).thickness(1.7).build();
        }
        let mut occupied: Vec<(&str, Point, Point)> = Vec::new();
        for (name, at, district) in &self.labels {
            if occupied.len() >= 12 {
                break;
            }
            if occupied.iter().any(|(n, _, _)| *n == name.as_str()) || name.chars().count() > 32 {
                continue;
            }
            let Some([a, b]) = placement(
                *at,
                ui.calc_text_size(name),
                *district,
                [lo, hi],
                &markers,
                &occupied,
            ) else {
                continue;
            };
            occupied.push((name, a, b));
            if *district {
                let end: Point = std::array::from_fn(|k| at[k].clamp(a[k], b[k]));
                let line = [0.60, 0.81, 0.92, 0.86];
                draw.add_line(*at, end, line).build();
                draw.add_circle(*at, 2.1, line).filled(true).build();
            }
            draw.add_rect(a, b, [0.055, 0.093, 0.14, 0.94])
                .filled(true)
                .rounding(4.0)
                .build();
            let ink = if *district {
                [0.76, 0.91, 1.0, 1.0]
            } else {
                MAIN
            };
            draw.add_text([a[0] + 5.0, a[1] + 2.0], ink, name);
        }
    }
}

// A central district may surround the player. Keep its anchor on the verified
// road and move just the text to a free side of the pin.
fn placement(
    [x, y]: Point,
    [w, h]: Point,
    district: bool,
    [lo, hi]: Line,
    markers: &[Option<Point>; 2],
    occupied: &[(&str, Point, Point)],
) -> Option<Line> {
    let side = if x < (lo[0] + hi[0]) * 0.5 { -1.0 } else { 1.0 };
    let distance = w * 0.5 + 36.0;
    let candidates = [
        [distance * side, -20.0],
        [distance * side, 26.0],
        [-distance * side, -20.0],
        [-distance * side, 26.0],
        [distance * side, 64.0],
        [-distance * side, 64.0],
        [0.0, -54.0],
        [0.0, 54.0],
        [0.0, -h * 0.5 - 6.5],
    ];
    let options = if district {
        &candidates[..]
    } else {
        &candidates[8..]
    };
    for &[dx, dy] in options {
        let a = [x + dx - w * 0.5 - 5.0, y + dy - h * 0.5 - 2.5];
        let b = [a[0] + w + 10.0, a[1] + h + 5.0];
        if (0..2).any(|k| a[k] < lo[k] + 6.0 || b[k] > hi[k] - 6.0)
            || (b[0] > hi[0] - 45.0 && a[1] < lo[1] + 38.0)
            || occupied
                .iter()
                .any(|(_, c, d)| (0..2).all(|k| a[k] < d[k] + 14.0 && b[k] > c[k] - 14.0))
            || markers
                .iter()
                .flatten()
                .any(|p| (0..2).all(|k| p[k] > a[k] - 12.0 && p[k] < b[k] + 12.0))
        {
            continue;
        }
        return Some([a, b]);
    }
    None
}
