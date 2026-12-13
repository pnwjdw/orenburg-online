//! Shared, ordered OSM strokes for the city overview and the local inset.
use super::{MapCamera, OverviewLines, Point, Rect, network::simplify};
use dear_imgui_rs::DrawListMut;
use oren_mapgen::cartography::{CityLines, Class, LIMIT, Surface, Water};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

#[derive(Clone, Copy)]
enum Kind {
    Road(Class, Surface),
    Water(Water, f32),
}

struct Way {
    min: Point,
    max: Point,
    kind: Kind,
    points: Vec<Point>,
}

pub(super) struct Atlas(Vec<Way>);

#[derive(Default)]
pub(super) struct Strokes {
    paths: Vec<Stroke>,
    pub(super) count: usize,
}

struct Stroke {
    points: Vec<Point>,
    kind: Kind,
    width: f32,
    length: f32,
}

impl Kind {
    fn priority(self) -> u8 {
        match self {
            Self::Water(Water::River, _) => 7,
            Self::Water(Water::Stream, _) => 3,
            Self::Road(Class::Arterial, _) => 6,
            Self::Road(Class::Collector, _) => 5,
            Self::Road(Class::Street, _) => 4,
            Self::Road(Class::Service, _) => 2,
            Self::Road(Class::Path, _) => 1,
        }
    }

    fn paint_order(self) -> u8 {
        if matches!(self, Self::Water(..)) {
            0
        } else {
            self.priority()
        }
    }

    fn color(self) -> [f32; 4] {
        match self {
            Self::Water(Water::River, _) => [0.16, 0.52, 0.76, 1.0],
            Self::Water(Water::Stream, _) => [0.16, 0.38, 0.55, 1.0],
            Self::Road(_, Surface::Ground) => [0.59, 0.46, 0.31, 1.0],
            Self::Road(_, Surface::Paving) => [0.74, 0.69, 0.58, 1.0],
            Self::Road(Class::Arterial, _) => [0.96, 0.77, 0.45, 1.0],
            Self::Road(Class::Collector, _) => [0.76, 0.76, 0.68, 1.0],
            Self::Road(Class::Street, _) => [0.44, 0.55, 0.65, 1.0],
            Self::Road(Class::Service, _) => [0.31, 0.41, 0.51, 1.0],
            Self::Road(Class::Path, _) => [0.45, 0.56, 0.49, 1.0],
        }
    }

    fn width(self, scale: f32) -> f32 {
        match self {
            Self::Water(Water::River, w) => {
                (w / scale).clamp(if w >= 45.0 { 3.8 } else { 1.8 }, 180.0)
            }
            Self::Water(Water::Stream, w) => (w / scale).clamp(1.0, 28.0),
            Self::Road(Class::Arterial, _) => (10.0 / scale).clamp(1.9, 7.0),
            Self::Road(Class::Collector, _) => (7.0 / scale).clamp(1.4, 5.5),
            Self::Road(Class::Street, _) => (5.0 / scale).clamp(1.0, 4.0),
            Self::Road(Class::Service, _) => (3.0 / scale).clamp(1.0, 2.4),
            Self::Road(Class::Path, _) => (1.7 / scale).clamp(1.0, 1.6),
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Неверная геометрия улиц или другой обзор карты",
    )
}

impl Atlas {
    pub(super) fn load(
        path: &Path,
        source: &str,
        overview: &OverviewLines,
        bounds: Rect,
    ) -> io::Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > LIMIT {
            return Err(invalid());
        }
        let rows: CityLines = ron::de::from_bytes(&bytes).map_err(io::Error::other)?;
        Self::index(rows, source, overview, bounds)
    }

    fn index(
        rows: CityLines,
        source: &str,
        overview: &OverviewLines,
        bounds: Rect,
    ) -> io::Result<Self> {
        if rows.version != 1
            || rows.source_sha256 != source
            || rows.overview_sha256 != overview.1
            || rows.roads.len() > overview.count()
            || rows.water.iter().map(|(_, _, p)| p.len()).sum::<usize>() > 250_000
        {
            return Err(invalid());
        }
        let mut atlas = Self(Vec::new());
        let mut seen = vec![false; overview.count()];
        for (class, surface, ids) in rows.roads {
            if ids.is_empty() || ids.len() > overview.count() {
                return Err(invalid());
            }
            let mut last = None;
            let mut points = Vec::with_capacity(ids.len() + 1);
            for id in ids {
                let [a, b] = overview.oriented_edge(id).ok_or_else(invalid)?;
                let index = id.unsigned_abs() as usize - 1;
                if std::mem::replace(&mut seen[index], true) || last.is_some_and(|p| p != a) {
                    return Err(invalid());
                }
                if last.is_none() {
                    points.push(a.map(|v| v as f32 * 0.001));
                }
                points.push(b.map(|v| v as f32 * 0.001));
                last = Some(b);
            }
            atlas.add(Kind::Road(class, surface), &points);
        }
        if !seen.into_iter().all(|v| v) {
            return Err(invalid());
        }
        for (class, width, points) in rows.water {
            if !(0.25..=500.0).contains(&width)
                || points.len() < 2
                || !points.iter().flatten().all(|v| v.abs() <= 32768.0)
            {
                return Err(invalid());
            }
            for run in points.split(|p| !bounds.contains(p.map(f64::from))) {
                atlas.add(Kind::Water(class, width), run);
            }
        }
        atlas
            .0
            .sort_unstable_by(|a, b| a.min[0].total_cmp(&b.min[0]));
        Ok(atlas)
    }

    // Bounded runs keep an off-screen continuation from consuming the inset budget.
    fn add(&mut self, kind: Kind, points: &[Point]) {
        for start in (0..points.len().saturating_sub(1)).step_by(64) {
            let part = &points[start..(start + 65).min(points.len())];
            let mut min = part[0];
            let mut max = min;
            for &p in part {
                for k in 0..2 {
                    min[k] = min[k].min(p[k]);
                    max[k] = max[k].max(p[k]);
                }
            }
            self.0.push(Way {
                min,
                max,
                kind,
                points: part.to_vec(),
            });
        }
    }

    pub(super) fn project(&self, view: MapCamera, limit: usize) -> Strokes {
        let [near, far] = view.visible_world().map(|v| v.map(|c| c as f32));
        let scale = (view.world_at([1., 0.])[0] - view.world_at([0., 0.])[0]) as f32;
        let mut paths = Vec::new();
        let mut simplified = Vec::new();
        let end = self.0.partition_point(|way| way.min[0] <= far[0] + 250.);
        for way in &self.0[..end] {
            let kind = way.kind;
            let width = kind.width(scale);
            let pad = width * scale * 0.5;
            if (0..2).any(|k| way.max[k] < near[k] - pad || way.min[k] > far[k] + pad) {
                continue;
            }
            let extent = (way.max[0] - way.min[0]).max(way.max[1] - way.min[1]);
            if kind.priority() <= 2 && extent < scale * 1.6 {
                continue;
            }
            simplified.clear();
            simplified.push(way.points[0]);
            let tolerance = if kind.priority() >= 5 { 0.37 } else { 0.67 };
            simplify(&way.points, (scale * tolerance).powi(2), 0, &mut simplified);
            let points: Vec<_> = simplified
                .iter()
                .map(|p| view.pixel_at(p.map(f64::from)).map(|v| v as f32))
                .collect();
            let length = points
                .array_windows::<2>()
                .map(|[a, b]| (a[0] - b[0]).hypot(a[1] - b[1]))
                .sum::<f32>();
            if length > 0.1 {
                paths.push(Stroke {
                    points,
                    kind,
                    width,
                    length,
                });
            }
        }
        paths.sort_unstable_by(|a, b| {
            b.kind
                .priority()
                .cmp(&a.kind.priority())
                .then_with(|| b.length.total_cmp(&a.length))
        });
        let mut count = 0;
        paths.retain(|stroke| {
            let cost = stroke.points.len() - 1;
            if count + cost > limit {
                return false;
            }
            count += cost;
            true
        });
        paths.sort_unstable_by_key(|s| s.kind.paint_order());
        Strokes { paths, count }
    }
}

impl Strokes {
    pub(super) fn draw(&self, draw: &DrawListMut<'_>) {
        for stroke in &self.paths {
            let color = stroke.kind.color();
            if let [a, b] = stroke.points.as_slice() {
                draw.add_line(*a, *b, color).thickness(stroke.width).build();
            } else {
                draw.add_polyline(stroke.points.clone(), color)
                    .thickness(stroke.width)
                    .build();
            }
        }
    }
}
