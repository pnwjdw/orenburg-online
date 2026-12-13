//! Nearest named OSM road segment and containing district from the active map source.
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

const SOURCE_LIMIT: usize = 8 * 1024 * 1024;
const MAX_SEGMENTS: usize = 250_000;
const SEGMENT_SPAN: f32 = 256.0;
const ROAD_REACH: f32 = 45.0;
type Xz = [f32; 2];

#[derive(Deserialize)]
struct Catalog {
    version: u8,
    source_sha256: String,
    roads: Vec<Road>,
    districts: Vec<District>,
}

#[derive(Deserialize)]
struct Road {
    name: String,
    points: Vec<Xz>,
}

#[derive(Deserialize)]
struct District {
    name: String,
    outer: Vec<Xz>,
    holes: Vec<Vec<Xz>>,
}

struct Segment {
    ends: [Xz; 2],
    road: usize,
}

pub(super) struct Streets {
    roads: Vec<Road>,
    segments: Vec<Segment>,
    districts: Vec<District>,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Некорректный индекс улиц или другая карта",
    )
}

fn safe_label(label: &str) -> bool {
    !label.trim().is_empty() && label.len() <= 512 && !label.chars().any(char::is_control)
}

fn valid_point(point: &Xz) -> bool {
    point.iter().all(|coordinate| coordinate.abs() <= 32768.0)
}

impl Streets {
    pub(super) fn load(path: &Path, source: &str) -> io::Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(SOURCE_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > SOURCE_LIMIT {
            return Err(invalid());
        }
        let rows: Catalog = ron::de::from_bytes(&bytes).map_err(io::Error::other)?;
        Self::index(rows, source)
    }

    fn index(rows: Catalog, source: &str) -> io::Result<Self> {
        if rows.version != 1
            || rows.source_sha256 != source
            || rows.roads.is_empty()
            || rows.districts.len() > 64
        {
            return Err(invalid());
        }
        for district in &rows.districts {
            if !safe_label(&district.name)
                || std::iter::once(&district.outer)
                    .chain(&district.holes)
                    .any(|ring| {
                        ring.len() < 3
                            || !ring.iter().flatten().all(|value| value.abs() <= 100_000.0)
                    })
            {
                return Err(invalid());
            }
        }
        let mut segments = Vec::new();
        for (road, Road { name, points }) in rows.roads.iter().enumerate() {
            if !safe_label(name) || points.len() < 2 || !points.iter().all(valid_point) {
                return Err(invalid());
            }
            for &[mut a, mut b] in points.array_windows::<2>() {
                if a == b {
                    continue;
                }
                if a[0] > b[0] {
                    std::mem::swap(&mut a, &mut b);
                }
                // Bound the lookback in the X-sorted index, even on a long arterial.
                let count = ((b[0] - a[0]) / SEGMENT_SPAN).ceil().max(1.0) as usize;
                if segments.len() + count > MAX_SEGMENTS {
                    return Err(invalid());
                }
                let mut from = a;
                for i in 1..=count {
                    let t = i as f32 / count as f32;
                    let to = std::array::from_fn(|axis| a[axis] + (b[axis] - a[axis]) * t);
                    segments.push(Segment {
                        ends: [from, to],
                        road,
                    });
                    from = to;
                }
            }
        }
        segments.sort_unstable_by(|a, b| {
            a.ends[0][0]
                .total_cmp(&b.ends[0][0])
                .then(a.road.cmp(&b.road))
        });
        Ok(Self {
            roads: rows.roads,
            segments,
            districts: rows.districts,
        })
    }

    pub(super) fn paths(&self) -> impl Iterator<Item = (&str, &[Xz])> {
        self.roads
            .iter()
            .map(|road| (road.name.as_str(), road.points.as_slice()))
    }

    pub(super) fn district(&self, point: Xz) -> Option<&str> {
        self.districts
            .iter()
            .find(|region| {
                contains(&region.outer, point)
                    && !region.holes.iter().any(|hole| contains(hole, point))
            })
            .map(|region| region.name.as_str())
    }

    pub(super) fn near(&self, point: Xz) -> [Option<&str>; 2] {
        let start = self
            .segments
            .partition_point(|edge| edge.ends[0][0] < point[0] - ROAD_REACH - SEGMENT_SPAN);
        let mut best = ROAD_REACH * ROAD_REACH;
        let mut street = None;
        for segment in &self.segments[start..] {
            let [a, b] = segment.ends;
            if a[0] > point[0] + ROAD_REACH {
                break;
            }
            if b[0] < point[0] - ROAD_REACH
                || a[1].min(b[1]) > point[1] + ROAD_REACH
                || a[1].max(b[1]) < point[1] - ROAD_REACH
            {
                continue;
            }
            let dx = b[0] - a[0];
            let dz = b[1] - a[1];
            let px = point[0] - a[0];
            let pz = point[1] - a[1];
            let t = ((dx * px + dz * pz) / (dx * dx + dz * dz)).clamp(0.0, 1.0);
            let d2 = (px - t * dx).powi(2) + (pz - t * dz).powi(2);
            if d2 < best {
                street = Some(self.roads[segment.road].name.as_str());
                best = d2;
            }
        }
        [street, self.district(point)]
    }
}

fn contains(ring: &[Xz], [x, z]: Xz) -> bool {
    let Some(mut previous) = ring.last().copied() else {
        return false;
    };
    let mut inside = false;
    for &[bx, bz] in ring {
        let [ax, az] = previous;
        if (az > z) != (bz > z) && x < (bx - ax) * (z - az) / (bz - az) + ax {
            inside = !inside;
        }
        previous = [bx, bz];
    }
    inside
}
