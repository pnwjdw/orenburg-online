//! Roof topology in the signed tile's millimetre grid. A shared point alone
//! does not identify a building. Both ends of the same edge must coincide.
use super::find;
use oren_mapgen::{
    chunks::ChunkId, material::MapMaterial, storage::MapStorage, tile_data::Tile,
    tile_mesh::WorldVertex,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

type Face = [WorldVertex; 3];
type Edge = [WorldVertex; 2];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Seam {
    other: ChunkId,
    // Both endpoints in local (along-edge, world height) coordinates.
    ends: [[i32; 2]; 2],
}

fn seam(id: ChunkId, [a, b]: Edge) -> Option<Seam> {
    let width = ChunkId { x: 1, z: 0 }.origin_mm()[0] as i32;
    for (axis, tangent) in [(0, 2), (2, 0)] {
        if a[axis] != b[axis] || a[tangent] == b[tangent] {
            continue;
        }
        let step = if a[axis] == 0 {
            -1
        } else if a[axis] == width {
            1
        } else {
            continue;
        };
        let mut other = id;
        let coordinate = if axis == 0 {
            &mut other.x
        } else {
            &mut other.z
        };
        *coordinate = coordinate.checked_add(step)?;
        let mut ends = [a, b].map(|p| [p[tangent], p[1]]);
        ends.sort_unstable();
        return Some(Seam { other, ends });
    }
    None
}

#[derive(Clone, Copy)]
pub(super) struct Size {
    pub(super) area_twice_mm2: u64,
    pub(super) anchor: [i64; 2],
}

impl Size {
    fn add(&mut self, other: Self) {
        self.anchor = self.anchor.min(other.anchor);
        self.area_twice_mm2 = self.area_twice_mm2.saturating_add(other.area_twice_mm2);
    }

    fn face([x, z]: [i64; 2], [a, b, c]: Face) -> Self {
        let [u, v] = [b, c].map(|p| [i64::from(p[0] - a[0]), i64::from(p[2] - a[2])]);
        let key = |p: WorldVertex| {
            [x + i64::from(p[0]), z + i64::from(p[2])].map(|mm| (mm + 250 * mm.signum()) / 500)
        };
        Self {
            anchor: key(a).min(key(b)).min(key(c)),
            area_twice_mm2: (u[0] * v[1] - u[1] * v[0]).unsigned_abs(),
        }
    }
}

struct Piece {
    size: Size,
    seams: Vec<Seam>,
}

pub(super) struct Layout {
    owners: Vec<usize>,
    pieces: Vec<Piece>,
}

impl Layout {
    pub(super) fn new(id: ChunkId, faces: &[Face]) -> Self {
        let mut owners: Vec<_> = (0..faces.len()).collect();
        let mut edges = BTreeMap::<Edge, usize>::new();
        for (i, &[a, b, c]) in faces.iter().enumerate() {
            for mut edge in [[a, b], [b, c], [c, a]] {
                edge.sort_unstable();
                if let Some(other) = edges.insert(edge, i) {
                    let root = find(&mut owners, other);
                    let current = find(&mut owners, i);
                    owners[current] = root;
                }
            }
        }
        let mut pieces: Vec<Piece> = Vec::new();
        let mut ids = BTreeMap::new();
        for i in 0..owners.len() {
            owners[i] = find(&mut owners, i);
        }
        for (owner, &face) in owners.iter_mut().zip(faces) {
            let part = *ids.entry(*owner).or_insert_with(|| {
                pieces.push(Piece {
                    size: Size {
                        area_twice_mm2: 0,
                        anchor: [i64::MAX; 2],
                    },
                    seams: Vec::new(),
                });
                pieces.len() - 1
            });
            *owner = part;
            pieces[part].size.add(Size::face(id.origin_mm(), face));
        }
        for (edge, index) in edges {
            if let Some(border) = seam(id, edge) {
                pieces[owners[index]].seams.push(border);
            }
        }
        Self { owners, pieces }
    }
}

// Generated roofs use the same source triangles at all distances. Decode only
// the signed near layer of a neighbour and discard the tile immediately.
fn boundary_pieces(tile: &Tile) -> Vec<Piece> {
    let mut seen = BTreeSet::new();
    let mut faces = Vec::new();
    for facet in &tile.lods[0] {
        if facet.material == MapMaterial::BuildingRoof as u16 {
            let mut key = facet.triangle;
            key.sort_unstable();
            if seen.insert(key) {
                faces.push(facet.triangle);
            }
        }
    }
    Layout::new(tile.id, &faces)
        .pieces
        .into_iter()
        .filter(|p| !p.seams.is_empty())
        .collect()
}

const CACHE_CAPACITY: usize = 128;

#[derive(Default)]
pub(in crate::map_view) struct Cache {
    order: VecDeque<ChunkId>,
    borders: BTreeMap<ChunkId, Box<[Piece]>>,
}

impl Cache {
    fn insert(&mut self, id: ChunkId, pieces: Vec<Piece>) {
        if self.order.len() == CACHE_CAPACITY
            && let Some(old) = self.order.pop_front()
        {
            self.borders.remove(&old);
        }
        self.order.push_back(id);
        self.borders.insert(id, pieces.into_boxed_slice());
    }

    fn read(&mut self, map: &MapStorage, id: ChunkId) -> &[Piece] {
        if !self.borders.contains_key(&id) {
            let pieces = match map.load_tile(id) {
                Ok(tile) => boundary_pieces(&tile),
                Err(error) => {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        tracing::warn!(?id, %error, "Не удалось проверить продолжение крыши");
                    }
                    Vec::new()
                }
            };
            self.insert(id, pieces);
        }
        &self.borders[&id]
    }
}

impl Layout {
    pub(super) fn resolve(
        self,
        id: ChunkId,
        source: Option<(&MapStorage, &mut Cache)>,
    ) -> (Vec<usize>, Vec<Size>) {
        let mut totals: Vec<_> = self.pieces.iter().map(|p| p.size).collect();
        let Some((map, cache)) = source else {
            return (self.owners, totals);
        };
        // A roof may turn a corner, reach the original tile again or span
        // several seams. Each component owns its first edge exclusively.
        let mut visited = BTreeSet::new();
        let mut pending = Vec::new();
        let mut local = Vec::new();
        for (i, piece) in self.pieces.iter().enumerate() {
            let Some(&first) = piece.seams.first() else {
                continue;
            };
            if !visited.insert((id, first)) {
                continue;
            }
            let mut total = piece.size;
            local.push(i);
            pending.extend(piece.seams.iter().map(|&s| (id, s)));
            while let Some((from, Seam { other, ends })) = pending.pop() {
                let neighbours = if other == id {
                    &self.pieces[..]
                } else {
                    cache.read(map, other)
                };
                let reverse = Seam { other: from, ends };
                let Some((j, adjacent)) = neighbours
                    .iter()
                    .enumerate()
                    .find(|(_, p)| p.seams.contains(&reverse))
                else {
                    continue;
                };
                if !visited.insert((other, adjacent.seams[0])) {
                    continue;
                }
                if other == id {
                    local.push(j);
                }
                total.add(adjacent.size);
                pending.extend(
                    adjacent
                        .seams
                        .iter()
                        .filter(|&&s| s != reverse)
                        .map(|&s| (other, s)),
                );
            }
            for j in local.drain(..) {
                totals[j] = total;
            }
        }
        if !cache.borders.contains_key(&id) {
            let boundary = self
                .pieces
                .into_iter()
                .filter(|p| !p.seams.is_empty())
                .collect();
            cache.insert(id, boundary);
        }
        (self.owners, totals)
    }
}
