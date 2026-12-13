//! Only the vertices of the fixed precipitation mesh change. Retain the
//! original CPU mesh and Bevy allocation, including immutable indices.
use super::{CAPACITY, RainBatch};
use bevy::{
    camera::primitives::MeshAabb,
    core_pipeline::core_3d::{Transparent3d, TransparentSortingInfo3d},
    prelude::*,
    render::{
        Extract, ExtractSchedule, Render, RenderApp, RenderSystems,
        mesh::{RenderMesh, allocator::MeshAllocator},
        render_asset::{RenderAssets, prepare_assets},
        render_phase::ViewSortedRenderPhases,
        renderer::RenderQueue,
        sync_world::MainEntity,
    },
};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const VERTICES: usize = 4 * CAPACITY;
const STRIDE: u64 = 32;
const BYTES: usize = VERTICES * STRIDE as usize;

/// A render backend with an incompatible buffer layout must fall back to
/// tracked mesh uploads. The flag is shared with the pipelined main world.
#[derive(Clone, Resource)]
pub(in crate::map_view) struct Direct(Arc<AtomicBool>);

impl Direct {
    fn enabled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn fallback(&self) {
        if self.0.swap(false, Ordering::Relaxed) {
            warn!("Осадки: несовместимый буфер вершин, дальнейшая загрузка через Assets<Mesh>");
        }
    }
}

pub(super) fn update_mesh(
    mut meshes: Mut<Assets<Mesh>>,
    id: AssetId<Mesh>,
    direct: Option<&Direct>,
    write: impl FnOnce(&mut Mesh) -> Option<usize>,
) -> Option<usize> {
    if direct.is_some_and(Direct::enabled) {
        // Extraction reads this fixed mesh every frame. Suppress both the
        // resource change tick and the individual asset modification event.
        meshes
            .bypass_change_detection()
            .get_mut_untracked(id)
            .and_then(write)
    } else {
        meshes.get_mut(id).and_then(|mut mesh| write(&mut mesh))
    }
}

pub(super) fn install(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    let mode = Direct(Arc::new(AtomicBool::new(true)));
    render
        .insert_resource(mode.clone())
        .init_resource::<Vertices>()
        .add_systems(ExtractSchedule, extract)
        .add_systems(
            Render,
            refresh_sorting
                .after(RenderSystems::Queue)
                .before(RenderSystems::PhaseSort),
        )
        .add_systems(
            Render,
            write
                .in_set(RenderSystems::PrepareAssets)
                .after(prepare_assets::<RenderMesh>),
        );
    app.insert_resource(mode);
    info!("Осадки: обновление вершин через RenderQueue");
}

#[derive(Resource, Default)]
struct Vertices {
    id: Option<AssetId<Mesh>>,
    center: Vec3,
    sort_key: Option<(MainEntity, Vec3)>,
    bytes: Vec<u8>,
}

impl Vertices {
    fn capture(&mut self, id: AssetId<Mesh>, mesh: &Mesh) -> bool {
        self.id = None;
        let expected = [
            Mesh::ATTRIBUTE_POSITION,
            Mesh::ATTRIBUTE_NORMAL,
            Mesh::ATTRIBUTE_UV_0,
        ];
        let Ok(attributes) = mesh.try_attributes() else {
            return false;
        };
        if !attributes
            .map(|(a, v)| (a.id, a.format, v.len()))
            .eq(expected.map(|a| (a.id, a.format, VERTICES)))
            || mesh.get_vertex_buffer_size() != BYTES
        {
            return false;
        }
        let Some(bounds) = mesh.get_aabb() else {
            return false;
        };
        self.center = bounds.center.into();
        self.bytes.resize(BYTES, 0);
        mesh.write_packed_vertex_buffer_data(wgpu::WriteOnly::from_mut(self.bytes.as_mut_slice()));
        self.id = Some(id);
        true
    }
}

type BatchState = (
    Entity,
    &'static Mesh3d,
    &'static Visibility,
    &'static GlobalTransform,
);

fn extract(
    mode: Res<Direct>,
    mut packet: ResMut<Vertices>,
    batch: Extract<Query<BatchState, With<RainBatch>>>,
    meshes: Extract<Res<Assets<Mesh>>>,
) {
    packet.id = None;
    packet.sort_key = None;
    if !mode.enabled() {
        return;
    }
    let Ok((entity, handle, visibility, transform)) = batch.single() else {
        return;
    };
    if *visibility == Visibility::Hidden {
        return;
    }
    let id = handle.0.id();
    if let Some(mesh) = meshes.get(id) {
        if packet.capture(id, mesh) {
            packet.sort_key = Some((entity.into(), transform.transform_point(packet.center)));
        } else {
            mode.fallback();
        }
    }
}

fn update_sort_center(info: &mut TransparentSortingInfo3d, center: Vec3) {
    if let TransparentSortingInfo3d::Sorted { mesh_center, .. } = info {
        *mesh_center = center;
    }
}

// StandardMaterial caches the world-space centre in each retained view.
// Update only the existing rain entry, without disturbing other transparencies.
fn refresh_sorting(
    mode: Res<Direct>,
    packet: Res<Vertices>,
    mut views: ResMut<ViewSortedRenderPhases<Transparent3d>>,
) {
    let Some((entity, center)) = packet.sort_key.filter(|_| mode.enabled()) else {
        return;
    };
    for phase in views.values_mut() {
        if let Some(item) = phase.items.get_mut(&(Entity::PLACEHOLDER, entity)) {
            update_sort_center(&mut item.sorting_info, center);
        }
    }
}

// Slab ranges are in vertices. Never assume that our mesh starts at zero
// or that its slab stayed in the same place after a city tile was uploaded.
fn vertex_offset(range: Range<u32>, stride: u64, bytes: usize, buffer_size: u64) -> Option<u64> {
    if stride != STRIDE
        || bytes != BYTES
        || range.end.checked_sub(range.start)? as usize != VERTICES
    {
        return None;
    }
    let offset = u64::from(range.start).checked_mul(stride)?;
    (offset.checked_add(bytes as u64)? <= buffer_size).then_some(offset)
}

fn write(
    mode: Res<Direct>,
    packet: Res<Vertices>,
    allocator: Res<MeshAllocator>,
    mut rendered: ResMut<RenderAssets<RenderMesh>>,
    queue: Res<RenderQueue>,
) {
    let Some(id) = packet.id else {
        return;
    };
    // The usual first insertion may still be awaiting GPU preparation.
    let (Some(slot), Some(mesh)) = (allocator.mesh_vertex_slice(&id), rendered.get_mut(id)) else {
        return;
    };
    let layout = mesh.layout.0.layout();
    let offset = vertex_offset(
        slot.range,
        layout.array_stride,
        packet.bytes.len(),
        slot.buffer.size(),
    );
    let ids = [
        Mesh::ATTRIBUTE_POSITION.id,
        Mesh::ATTRIBUTE_NORMAL.id,
        Mesh::ATTRIBUTE_UV_0.id,
    ];
    let format = [
        (0, wgpu::VertexFormat::Float32x3),
        (12, wgpu::VertexFormat::Float32x3),
        (24, wgpu::VertexFormat::Float32x2),
    ];
    let Some(offset) = offset.filter(|_| {
        mesh.vertex_count as usize == VERTICES
            && mesh.layout.0.attribute_ids() == ids
            && layout
                .attributes
                .iter()
                .map(|a| (a.offset, a.format))
                .eq(format)
            && slot.buffer.usage().contains(wgpu::BufferUsages::COPY_DST)
    }) else {
        mode.fallback();
        return;
    };
    // The transparent phase uses the current bounding box centre for sorting.
    mesh.aabb_center = packet.center;
    queue.write_buffer(slot.buffer, offset, &packet.bytes);
}
