use super::Result;
use bevy::{gltf::GltfMaterialName, prelude::*};
use std::collections::BTreeMap;

mod atlas;

#[derive(Default, Resource)]
pub(in crate::vehicle_gallery) struct Paint {
    selection: Option<Selection>,
    originals: Vec<(Entity, Handle<StandardMaterial>)>,
    copies: BTreeMap<AssetId<StandardMaterial>, PaintedMaterial>,
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::vehicle_gallery) struct Selection {
    root: Entity,
    rgb: [f32; 3],
    remap: Option<atlas::Stock>,
}

impl Selection {
    pub(in crate::vehicle_gallery) fn new(root: Entity, rgb: [f32; 3], sha: &str) -> Self {
        Self {
            root,
            rgb,
            remap: atlas::Stock::for_asset(sha),
        }
    }
}

struct PaintedMaterial {
    material: Handle<StandardMaterial>,
    atlas: Option<PaintedAtlas>,
}

struct PaintedAtlas {
    original: Handle<Image>,
    painted: Handle<Image>,
    kind: atlas::Kind,
}

#[derive(Clone, Copy)]
enum PaintSurface {
    Factor,
    Atlas(atlas::Kind),
}

struct PreparedPaint {
    material: StandardMaterial,
    atlas: Option<(Handle<Image>, Image, atlas::Kind)>,
}

impl PreparedPaint {
    fn load(
        world: &World,
        handle: &Handle<StandardMaterial>,
        surface: PaintSurface,
        rgb: [f32; 3],
    ) -> Result<Self> {
        let mut material = world
            .resource::<Assets<StandardMaterial>>()
            .get(handle)
            .ok_or("Материал кузова ещё не загружен")?
            .clone();
        let atlas = match surface {
            PaintSurface::Factor => {
                material.base_color = Color::srgb(rgb[0], rgb[1], rgb[2]);
                None
            }
            PaintSurface::Atlas(kind) => {
                let source = material
                    .base_color_texture
                    .clone()
                    .ok_or("У кузова нет исходного атласа")?;
                let image = world
                    .resource::<Assets<Image>>()
                    .get(&source)
                    .ok_or("Атлас кузова ещё не загружен")?;
                Some((source, atlas::recolor(image, rgb, kind)?, kind))
            }
        };
        Ok(Self { material, atlas })
    }

    fn install(mut self, world: &mut World) -> PaintedMaterial {
        let atlas = self.atlas.map(|(original, image, kind)| {
            let painted = world.resource_mut::<Assets<Image>>().add(image);
            self.material.base_color_texture = Some(painted.clone());
            PaintedAtlas {
                original,
                painted,
                kind,
            }
        });
        let material = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(self.material);
        PaintedMaterial { material, atlas }
    }
}

impl PaintedMaterial {
    fn change_color(&self, world: &mut World, rgb: [f32; 3]) -> Result {
        if let Some(atlas) = &self.atlas {
            let mut images = world.resource_mut::<Assets<Image>>();
            let original = images.get(&atlas.original).ok_or("Исчез исходный атлас")?;
            let updated = atlas::recolor(original, rgb, atlas.kind)?;
            *images
                .get_mut(&atlas.painted)
                .ok_or("Исчез атлас окраски")? = updated;
        } else {
            let mut materials = world.resource_mut::<Assets<StandardMaterial>>();
            let mut material = materials
                .get_mut(&self.material)
                .ok_or("Исчез цвет витрины")?;
            material.base_color = Color::srgb(rgb[0], rgb[1], rgb[2]);
        }
        Ok(())
    }
}

pub(super) fn sync(world: &mut World, selection: Option<Selection>) -> Result {
    world
        .try_resource_scope(|world, mut paint: Mut<Paint>| paint.apply(world, selection))
        .unwrap_or(Ok(()))
}

impl Paint {
    pub(in crate::vehicle_gallery) fn apply(
        &mut self,
        world: &mut World,
        selection: Option<Selection>,
    ) -> Result {
        if selection.is_some_and(|paint| paint.rgb.iter().any(|value| !(0.0..=1.0).contains(value)))
        {
            return Err("Недопустимый цвет кузова".into());
        }
        if self.selection == selection {
            return Ok(());
        }
        if let (Some(old), Some(new)) = (self.selection, selection)
            && old.root == new.root
            && old.remap == new.remap
        {
            for copy in self.copies.values() {
                copy.change_color(world, new.rgb)?;
            }
            self.selection = selection;
            return Ok(());
        }
        self.restore(world);
        let Some(Selection { root, rgb, remap }) = selection else {
            return Ok(());
        };
        let sources = source_materials(world, root, remap)?;
        let mut prepared = BTreeMap::new();
        for (_, handle, surface) in &sources {
            if let std::collections::btree_map::Entry::Vacant(entry) = prepared.entry(handle.id()) {
                entry.insert(PreparedPaint::load(world, handle, *surface, rgb)?);
            }
        }
        self.copies = prepared
            .into_iter()
            .map(|(id, value)| (id, value.install(world)))
            .collect();
        for (entity, original, _) in &sources {
            world
                .entity_mut(*entity)
                .insert(MeshMaterial3d(self.copies[&original.id()].material.clone()));
        }
        self.originals = sources
            .into_iter()
            .map(|(entity, handle, _)| (entity, handle))
            .collect();
        self.selection = selection;
        Ok(())
    }
}

type SourceMaterials = Vec<(Entity, Handle<StandardMaterial>, PaintSurface)>;

pub(in crate::vehicle_gallery) fn supports_stock_color(name: &str, sha: &str) -> bool {
    paint_surface(name, atlas::Stock::for_asset(sha)).is_some()
}

fn paint_surface(name: &str, remap: Option<atlas::Stock>) -> Option<PaintSurface> {
    match name {
        "MI_primary" => Some(PaintSurface::Factor),
        "forklift_body_paint_atlas" => Some(PaintSurface::Atlas(atlas::Kind::Forklift)),
        "combine_body_paint_atlas" => Some(PaintSurface::Atlas(atlas::Kind::Combine)),
        _ => remap
            .filter(|stock| stock.material() == name)
            .map(|stock| PaintSurface::Atlas(atlas::Kind::Remap(stock))),
    }
}

fn source_materials(
    world: &World,
    root: Entity,
    remap: Option<atlas::Stock>,
) -> Result<SourceMaterials> {
    let mut pending = vec![root];
    let mut visited = 0;
    let mut sources = Vec::new();
    while let Some(entity) = pending.pop() {
        visited += 1;
        if visited > 2048 {
            return Err("Дерево окраски превысило бюджет витрины".into());
        }
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
        let Some(surface) = world
            .get::<GltfMaterialName>(entity)
            .and_then(|name| paint_surface(name.0.as_str(), remap))
        else {
            continue;
        };
        if let Some(material) = world.get::<MeshMaterial3d<StandardMaterial>>(entity) {
            sources.push((entity, material.0.clone(), surface));
        }
    }
    if sources.is_empty() {
        return Err("У этой модели не найден материал окраски кузова".into());
    }
    Ok(sources)
}

impl Paint {
    pub(in crate::vehicle_gallery) fn restore(&mut self, world: &mut World) {
        for (entity, original) in self.originals.drain(..) {
            if let Ok(mut entity) = world.get_entity_mut(entity) {
                entity.insert(MeshMaterial3d(original));
            }
        }
        for copy in std::mem::take(&mut self.copies).into_values() {
            world
                .resource_mut::<Assets<StandardMaterial>>()
                .remove(copy.material.id());
            if let Some(atlas) = copy.atlas {
                world
                    .resource_mut::<Assets<Image>>()
                    .remove(atlas.painted.id());
            }
        }
        self.selection = None;
    }
}
