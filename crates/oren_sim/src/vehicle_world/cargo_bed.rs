//! Convert verified stock-model measurements into one shared physical shape.

use avian3d::prelude::{Collider, Sleeping};
use bevy_ecs::prelude::{Entity, World};
use bevy_math::{Quat, Vec3};
use oren_shared::{CargoBedHull, SurfaceShape};
use oren_vehicles::{CargoBedCatalog, CargoBedGeometry, StockChassis, VehicleId};

use super::{VehicleSupport, stock_definition};
use crate::{Definitions, SimError};

// All edges must survive millimetre quantization, including separate importer
// measurements of the two rails and tail. Do not silently fit another shell.
const MAX_EDGE_ERROR_M: f32 = 0.001;

fn millimetres(metres: f32) -> Result<u16, SimError> {
    let rounded = (metres * 1_000.0).round();
    if !(0.0..=f32::from(u16::MAX)).contains(&rounded) {
        return Err(SimError::Definition("размер открытого кузова".into()));
    }
    Ok(rounded as u16)
}

fn encode(stock: &StockChassis, geometry: CargoBedGeometry) -> Result<SurfaceShape, SimError> {
    let boxes = geometry
        .shell_boxes(stock.body_bounds)
        .ok_or_else(|| SimError::Definition(format!("границы кузова {}", stock.id)))?;
    let [low, high] = stock.body_bounds.map(Vec3::from_array);
    let size = high - low;
    let centre = (low + high) * 0.5;
    let [_, cab, _, right, tail] = boxes;
    let dimensions = [
        size.x,
        size.y,
        size.z,
        cab[1][2] - low.z,
        tail[0][2] - low.z,
        right[0][0] - centre.x,
        geometry.floor_y() - low.y,
        right[1][1] - low.y,
    ];
    let mut packed = [0; 8];
    for (output, metres) in packed.iter_mut().zip(dimensions) {
        *output = millimetres(metres)?;
    }
    let shape = SurfaceShape::Bed(CargoBedHull::from_millimeters(packed)?);
    for (part, original) in shape.boxes().zip(boxes) {
        let offset = Vec3::from_array(part.center) + centre;
        let extent = Vec3::from_array(part.size) * 0.5;
        for (decoded, authored) in [offset - extent, offset + extent].into_iter().zip(original) {
            if (decoded - Vec3::from_array(authored)).abs().max_element() > MAX_EDGE_ERROR_M {
                return Err(SimError::Definition(format!(
                    "размеры кузова {} не сохраняются с точностью 1 мм",
                    stock.id
                )));
            }
        }
    }
    Ok(shape)
}

pub(crate) fn shape_for_stock(
    stock: &StockChassis,
    catalog: Option<&CargoBedCatalog>,
) -> Result<SurfaceShape, SimError> {
    if let Some(geometry) = catalog.and_then(|entries| entries.geometry_for(stock)) {
        return encode(stock, geometry);
    }
    let [low, high] = stock.body_bounds.map(Vec3::from_array);
    Ok(SurfaceShape::Cuboid {
        size: (high - low).to_array(),
    })
}

fn open_shape(
    stock: &StockChassis,
    hull: CargoBedHull,
    floor_end_z: f32,
    deck: [[f32; 3]; 2],
) -> Result<SurfaceShape, SimError> {
    let [low, high] = stock.body_bounds.map(Vec3::from_array);
    let centre = (low + high) * 0.5;
    let [start, end] = deck.map(Vec3::from_array);
    let dimensions = [
        floor_end_z - low.z,
        start.z - low.z,
        end.z - low.z,
        end.x - centre.x,
        start.y - low.y,
        end.y - low.y,
    ];
    let mut packed = [0; 6];
    for (output, metres) in packed.iter_mut().zip(dimensions) {
        *output = millimetres(metres)?;
    }
    let shape = SurfaceShape::Bed(hull.with_open_tailgate(packed)?);
    let mut boxes = shape.boxes();
    let floor = boxes
        .next()
        .ok_or(SimError::Invariant("missing pickup floor"))?;
    let gate = boxes
        .last()
        .ok_or(SimError::Invariant("missing open gate"))?;
    let gate_centre = Vec3::from_array(gate.center) + centre;
    let extent = Vec3::from_array(gate.size) * 0.5;
    if (gate_centre - extent - start).abs().max_element() > MAX_EDGE_ERROR_M
        || (gate_centre + extent - end).abs().max_element() > MAX_EDGE_ERROR_M
        || (floor.center[2] + floor.size[2] * 0.5 + centre.z - floor_end_z).abs() > MAX_EDGE_ERROR_M
    {
        return Err(SimError::Definition(format!(
            "откинутый борт {} не сохраняется с точностью 1 мм",
            stock.id
        )));
    }
    Ok(shape)
}

pub(super) fn set_tailgate(
    world: &mut World,
    entity: Entity,
    model: &VehicleId,
    open: bool,
) -> Result<(), SimError> {
    let support = world
        .get::<VehicleSupport>(entity)
        .ok_or(SimError::Invariant("pickup support"))?;
    let SurfaceShape::Bed(hull) = support.shape else {
        return Ok(());
    };
    if hull.tailgate_open() == open {
        return Ok(());
    }
    let shape = if open {
        let stock = stock_definition(world, model)?;
        let Some((edge, deck)) = world
            .resource::<Definitions>()
            .cargo_beds
            .as_ref()
            .and_then(|catalog| catalog.geometry_for(&stock))
            .and_then(CargoBedGeometry::open_tailgate)
        else {
            return Ok(());
        };
        open_shape(&stock, hull, edge, deck)?
    } else {
        SurfaceShape::Bed(hull.closed_tailgate())
    };
    let centre = support.centre;
    let revision = support
        .revision
        .checked_add(1)
        .ok_or(SimError::Invariant("pickup surface revision"))?;
    let collision = collider(shape, centre);
    let mut body = world.entity_mut(entity);
    let mut support = body
        .get_mut::<VehicleSupport>()
        .ok_or(SimError::Invariant("pickup support before update"))?;
    support.shape = shape;
    support.revision = revision;
    body.insert(collision).remove::<Sleeping>();
    Ok(())
}
pub(super) fn collider(shape: SurfaceShape, centre: Vec3) -> Collider {
    Collider::compound(
        shape
            .boxes()
            .map(|part| {
                let [width, height, length] = part.size;
                (
                    centre + Vec3::from_array(part.center),
                    Quat::IDENTITY,
                    Collider::cuboid(width, height, length),
                )
            })
            .collect(),
    )
}
