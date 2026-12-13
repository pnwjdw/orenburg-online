//! Russian registration plates on every car (§727): the number from the
//! snapshot drawn with the game's font into a 520 × 112 mm plate, front
//! and rear, region 56 with the RUS mark and flag on the right.

use super::{
    Overlay, VehicleView, WorldCars,
    lamps::{body_extent, body_points, snap_to_body},
};
use crate::replication::ClientWorld;
use bevy::{
    asset::RenderAssetUsages,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use oren_shared::NetId;
use std::collections::BTreeMap;
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source},
    zeno::Format,
};

/// Plate size in metres and pixels (one pixel per millimetre).
const WIDTH_M: f32 = 0.52;
const HEIGHT_M: f32 = 0.112;
const WIDTH_PX: u32 = 520;
const HEIGHT_PX: u32 = 112;
/// The region part starts here.
const REGION_X: u32 = 400;
const REGION: &str = "56";

/// A greyscale canvas, 255 = white.
pub(crate) struct Canvas {
    pixels: Vec<u8>,
}

impl Canvas {
    fn new() -> Self {
        Self {
            pixels: vec![255; (WIDTH_PX * HEIGHT_PX) as usize],
        }
    }

    fn darken(&mut self, x: i32, y: i32, ink: u8) {
        if x < 0 || y < 0 || x >= WIDTH_PX as i32 || y >= HEIGHT_PX as i32 {
            return;
        }
        let pixel = &mut self.pixels[(y as u32 * WIDTH_PX + x as u32) as usize];
        *pixel = (*pixel).min(255 - ink);
    }

    fn fill(&mut self, x0: u32, y0: u32, x1: u32, y1: u32) {
        for y in y0..y1.min(HEIGHT_PX) {
            for x in x0..x1.min(WIDTH_PX) {
                self.darken(x as i32, y as i32, 255);
            }
        }
    }

    /// Ink at a pixel, 0 (paper) to 255 (black).
    pub(crate) fn ink(&self, x: u32, y: u32) -> u8 {
        255 - self.pixels[(y * WIDTH_PX + x) as usize]
    }
}

/// Lay out `text` at `size` pixels with its baseline at `baseline`,
/// centred on `centre_x`.
fn draw_text(
    canvas: &mut Canvas,
    font: FontRef,
    text: &str,
    size: f32,
    centre_x: f32,
    baseline: f32,
) {
    let mut context = ScaleContext::new();
    let mut scaler = context.builder(font).size(size).hint(true).build();
    let metrics = font.glyph_metrics(&[]).scale(size);
    let charmap = font.charmap();
    let glyphs: Vec<_> = text.chars().map(|c| charmap.map(c)).collect();
    let width: f32 = glyphs
        .iter()
        .map(|glyph| metrics.advance_width(*glyph))
        .sum();
    let mut pen = centre_x - width * 0.5;
    for glyph in glyphs {
        if let Some(image) = Render::new(&[Source::Outline])
            .format(Format::Alpha)
            .render(&mut scaler, glyph)
        {
            let placement = image.placement;
            for row in 0..placement.height {
                for column in 0..placement.width {
                    let alpha = image.data[(row * placement.width + column) as usize];
                    canvas.darken(
                        pen.round() as i32 + placement.left + column as i32,
                        baseline.round() as i32 - placement.top + row as i32,
                        alpha,
                    );
                }
            }
        }
        pen += metrics.advance_width(glyph);
    }
}

/// Draw a plate: border, the number in two sizes (letters smaller than the
/// digits, as on real plates), the region and the RUS mark.
pub(crate) fn draw(plate: &str) -> Option<Canvas> {
    let font = FontRef::from_index(crate::font_asset::BUNDLED, 0)?;
    let mut canvas = Canvas::new();
    // Border and the region divider.
    canvas.fill(0, 0, WIDTH_PX, 4);
    canvas.fill(0, HEIGHT_PX - 4, WIDTH_PX, HEIGHT_PX);
    canvas.fill(0, 0, 4, HEIGHT_PX);
    canvas.fill(WIDTH_PX - 4, 0, WIDTH_PX, HEIGHT_PX);
    canvas.fill(REGION_X, 0, REGION_X + 3, HEIGHT_PX);
    // Number: each character in its own cell across the main field.
    let characters: Vec<char> = plate.chars().collect();
    if !characters.is_empty() {
        let cell = (REGION_X as f32 - 24.0) / characters.len() as f32;
        for (index, character) in characters.iter().enumerate() {
            let digit = character.is_ascii_digit();
            let size = if digit { 96.0 } else { 78.0 };
            let centre = 12.0 + cell * (index as f32 + 0.5);
            draw_text(
                &mut canvas,
                font,
                &character.to_string(),
                size,
                centre,
                if digit { 92.0 } else { 90.0 },
            );
        }
    }
    let region_centre = (REGION_X + WIDTH_PX) as f32 * 0.5;
    draw_text(&mut canvas, font, REGION, 70.0, region_centre, 70.0);
    draw_text(&mut canvas, font, "RUS", 20.0, region_centre - 16.0, 98.0);
    Some(canvas)
}

/// The plate as an sRGB texture, with the Russian flag beside RUS.
fn image(canvas: &Canvas) -> Image {
    let mut data = Vec::with_capacity((WIDTH_PX * HEIGHT_PX * 4) as usize);
    let flag_x = (REGION_X + WIDTH_PX) / 2 + 12;
    for y in 0..HEIGHT_PX {
        for x in 0..WIDTH_PX {
            let in_flag = (flag_x..flag_x + 30).contains(&x) && (82..100).contains(&y);
            let rgb = if in_flag {
                match (y - 82) / 6 {
                    0 => [245, 245, 245],
                    1 => [0, 57, 166],
                    _ => [213, 43, 30],
                }
            } else {
                let value = 255 - canvas.ink(x, y);
                [value, value, value.saturating_sub(4)]
            };
            data.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    Image::new(
        Extent3d {
            width: WIDTH_PX,
            height: HEIGHT_PX,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

struct CarPlates {
    root: Entity,
    plate: String,
    signs: [Entity; 2],
}

#[derive(Default, Resource)]
pub(crate) struct PlateView {
    cars: BTreeMap<NetId, CarPlates>,
    mesh: Option<Handle<Mesh>>,
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<PlateView>()
        .add_systems(Update, present_plates.after(super::sync_world_cars));
}

/// Plate centres in the root frame: low on the front bumper, higher at the
/// rear between the lamps. Front faces −Z.
pub(crate) fn plate_points(lows: Vec3, highs: Vec3) -> [Vec3; 2] {
    let middle_x = (highs.x + lows.x) * 0.5;
    let height = highs.y - lows.y;
    [
        Vec3::new(middle_x, lows.y + height * 0.25, lows.z - 0.012),
        Vec3::new(middle_x, lows.y + height * 0.36, highs.z + 0.012),
    ]
}

fn present_plates(world: &mut World) {
    world.resource_scope(|world, cars: Mut<WorldCars>| {
        world.resource_scope(|world, connection: Mut<ClientWorld>| {
            let vehicles = connection
                .snapshots
                .latest()
                .map_or(&[][..], |snapshot| snapshot.vehicles.as_slice());
            sync_plates(world, vehicles, |id| match cars.0.get(&id) {
                Some(VehicleView::Ready { root, .. }) => Some(*root),
                _ => None,
            });
        });
    });
}

fn sync_plates(
    world: &mut World,
    vehicles: &[oren_shared::VehicleSnapshot],
    ready: impl Fn(NetId) -> Option<Entity>,
) {
    world.resource_scope(|world, mut view: Mut<PlateView>| {
        view.cars.retain(|id, car| {
            let current = vehicles
                .binary_search_by_key(id, |v| v.id)
                .ok()
                .map(|i| &vehicles[i]);
            if current.is_some_and(|v| !v.plate.is_empty())
                && ready(*id) == Some(car.root)
                && car.signs.iter().all(|&sign| {
                    world
                        .get::<MeshMaterial3d<StandardMaterial>>(sign)
                        .is_some()
                })
            {
                return true;
            }
            // A root despawn normally removes both children. Also release a
            // cleared plate on a live body or a surviving half of a pair.
            for sign in car.signs {
                if let Ok(entity) = world.get_entity_mut(sign) {
                    entity.despawn();
                }
            }
            false
        });
        for vehicle in vehicles {
            let id = vehicle.id;
            let Some(root) = ready(id) else {
                continue;
            };
            let plate = &vehicle.plate;
            if plate.is_empty() || view.cars.get(&id).is_some_and(|car| car.plate == *plate) {
                continue;
            }
            if let Some(car) = view.cars.get_mut(&id) {
                let Some(material) = make_material(world, plate) else {
                    continue;
                };
                for sign in car.signs {
                    if let Some(mut handle) =
                        world.get_mut::<MeshMaterial3d<StandardMaterial>>(sign)
                    {
                        handle.0 = material.clone();
                    }
                }
                car.plate.clone_from(plate);
                continue;
            }
            let Some((lows, highs)) = body_extent(world, root) else {
                continue;
            };
            let Some(material) = make_material(world, plate) else {
                continue;
            };
            let mesh = view
                .mesh
                .get_or_insert_with(|| {
                    world
                        .resource_mut::<Assets<Mesh>>()
                        .add(Rectangle::new(WIDTH_M, HEIGHT_M))
                })
                .clone();
            let surface = body_points(world, root);
            let [front, rear] = plate_points(lows, highs);
            let front = snap_to_body(&surface, front, true, 0.12, 0.012);
            let rear = snap_to_body(&surface, rear, false, 0.12, 0.012);
            let sign = |world: &mut World, at: Vec3, rotation: Quat| {
                world
                    .spawn((
                        Overlay,
                        Name::new("vehicle-plate"),
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(material.clone()),
                        Transform::from_translation(at).with_rotation(rotation),
                        bevy::light::NotShadowCaster,
                        ChildOf(root),
                    ))
                    .id()
            };
            let signs = [
                sign(world, front, Quat::from_rotation_y(std::f32::consts::PI)),
                sign(world, rear, Quat::IDENTITY),
            ];
            view.cars.insert(
                id,
                CarPlates {
                    root,
                    plate: plate.clone(),
                    signs,
                },
            );
        }
    });
}

/// Both signs own the same material. Dropping their last handle also
/// releases this number's texture through Bevy's normal asset tracking.
fn make_material(world: &mut World, plate: &str) -> Option<Handle<StandardMaterial>> {
    let canvas = draw(plate)?;
    let texture = world.resource_mut::<Assets<Image>>().add(image(&canvas));
    Some(
        world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color_texture: Some(texture),
                perceptual_roughness: 0.45,
                reflectance: 0.4,
                ..default()
            }),
    )
}
