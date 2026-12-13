//! Original, unbranded metal-band wristwatch, fitted to the current shaped skin.
//!
//! The reconciler measures after dressing and retains the handles for cleanup.
//! The attachment belongs to lowerarm_l, proximal to hand_l, not to the hand that
//! bends at the wrist. A visible cuff covering its axial span rejects the fit.
//! These are decorative 10:10 hands, not a simulated clock or downloaded texture.

pub mod reconcile;

use super::{AccessoryGeometry, AccessoryInstance, AccessoryMeshPart, belongs_to};
use bevy::{
    gltf::GltfMaterialName,
    mesh::{
        Indices, PrimitiveTopology, VertexAttributeValues,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    prelude::*,
};
use std::f32::consts::{PI, TAU};

/// Original wardrobe identity. The future integration supplies a `watch` slot.
pub const WRISTWATCH_ID: &str = "watch/metal-band";
/// Explicit non-error-to-hide outcome for an outfit that covers the wrist.
pub const COVERED_BY_CUFF: &str = "watch attachment is covered by a visible cuff";
const LINKS: usize = 32;
const CLEARANCE: f32 = 0.002;
const THICKNESS: f32 = 0.0022;
const BAND_WIDTH: f32 = 0.014;
const HALF_SPAN: f32 = 0.019;
// Place the full measured case span 10mm proximal to the actual wrist pivot,
// rather than sizing a watch around the thicker forearm 45mm from that pivot.
const OFFSET: f32 = HALF_SPAN + 0.010;

/// A measured bind-space envelope and its exact source bone conversion.
/// All fields are private so callers cannot turn a rejected fit into a valid one.
#[derive(Clone, Debug)]
pub struct WristwatchFit {
    bone: Entity,
    hand: Entity,
    bone_from_model: Mat4,
    centre: Vec3,
    axis: Vec3,
    across: Vec3,
    dorsal: Vec3,
    radii: Vec2,
    case_radius: Vec2,
    samples: usize,
    triangles: usize,
}

impl WristwatchFit {
    /// Exact lowerarm_l entity of the measured model instance.
    pub fn bone(&self) -> Entity {
        self.bone
    }

    /// Inner semi-axes in metres, including clearance and polygon chord reserve.
    pub fn inner_radii_m(&self) -> Vec2 {
        self.radii
    }

    /// Number of actual clipped body-triangle vertices used by this fit.
    pub fn sampled_points(&self) -> usize {
        self.samples
    }

    /// Number of source body triangles intersecting the attachment slab.
    pub fn sampled_triangles(&self) -> usize {
        self.triangles
    }

    fn point(&self, across: f32, axial: f32, dorsal: f32) -> Vec3 {
        self.bone_from_model.transform_point3(
            self.centre + self.across * across + self.axis * axial + self.dorsal * dorsal,
        )
    }

    /// Generate the same bone-local arrays used by rendering and future export.
    pub fn geometry(&self) -> Result<WatchGeometry, &'static str> {
        let mut metal = AccessoryGeometry::default();
        let mut dial = AccessoryGeometry::default();
        let mut marks = AccessoryGeometry::default();
        for link in 0..LINKS {
            let middle = TAU * link as f32 / LINKS as f32;
            // Small visible seams separate original metal links; the inner
            // polygon chord reserve is calculated for the larger, gapless arc.
            let half = PI / LINKS as f32 * 0.94;
            let mut corners = [Vec3::ZERO; 8];
            for (index, corner) in corners.iter_mut().enumerate() {
                let angle = if index & 1 == 0 {
                    middle - half
                } else {
                    middle + half
                };
                let outer = if index & 2 == 0 { 0.0 } else { THICKNESS };
                let axial = if index & 4 == 0 {
                    -BAND_WIDTH * 0.5
                } else {
                    BAND_WIDTH * 0.5
                };
                *corner = self.point(
                    (self.radii.x + outer) * angle.cos(),
                    axial,
                    (self.radii.y + outer) * angle.sin(),
                );
            }
            solid(&mut metal, corners);
        }
        let base = self.radii.y + THICKNESS - 0.0003;
        self.disc(&mut metal, self.case_radius, base, base + 0.0045);
        self.disc(
            &mut dial,
            self.case_radius * 0.80,
            base + 0.0045,
            base + 0.0048,
        );
        let face = base + 0.0050;
        for tick in 0..12 {
            let a = TAU * tick as f32 / 12.0;
            let centre = Vec2::new(a.sin(), a.cos()) * self.case_radius * 0.64;
            self.mark(
                &mut marks,
                centre,
                Vec2::new(a.sin(), a.cos()),
                0.0018,
                0.00045,
                face,
            );
        }
        for (a, length, width) in [(-PI / 3.0, 0.0075, 0.00065), (PI / 3.0, 0.0105, 0.00045)] {
            let direction = Vec2::new(a.sin(), a.cos());
            self.mark(
                &mut marks,
                direction * length * 0.5,
                direction,
                length * 0.5,
                width,
                face + 0.0002,
            );
        }
        let result = WatchGeometry { metal, dial, marks };
        result.validate()?;
        Ok(result)
    }

    fn disc(&self, mesh: &mut AccessoryGeometry, radius: Vec2, from: f32, to: f32) {
        for i in 0..32 {
            let a = TAU * i as f32 / 32.0;
            let b = TAU * (i + 1) as f32 / 32.0;
            let p =
                |angle: f32, y: f32| self.point(radius.x * angle.cos(), radius.y * angle.sin(), y);
            let centre = self.point(0.0, 0.0, (from + to) * 0.5);
            face(mesh, [p(a, from), p(b, from), p(b, to), p(a, to)], centre);
            triangle(mesh, [self.point(0.0, 0.0, to), p(a, to), p(b, to)], centre);
            triangle(
                mesh,
                [self.point(0.0, 0.0, from), p(b, from), p(a, from)],
                centre,
            );
        }
    }

    fn mark(
        &self,
        mesh: &mut AccessoryGeometry,
        centre: Vec2,
        along: Vec2,
        half: f32,
        width: f32,
        height: f32,
    ) {
        let cross = Vec2::new(-along.y, along.x);
        let corners = std::array::from_fn(|i| {
            let p = centre
                + along * if i & 1 == 0 { -half } else { half }
                + cross * if i & 2 == 0 { -width } else { width };
            self.point(p.x, p.y, height + if i & 4 == 0 { 0.0 } else { 0.0003 })
        });
        solid(mesh, corners);
    }
}

/// Three bounded geometry parts; no skin weights, source material or texture.
#[derive(Clone, Debug)]
pub struct WatchGeometry {
    /// Metal bracelet links and case.
    pub metal: AccessoryGeometry,
    /// Opaque dark dial.
    pub dial: AccessoryGeometry,
    /// Raised hour marks and decorative hands.
    pub marks: AccessoryGeometry,
}

impl WatchGeometry {
    /// Validate every part before allocating any renderer asset.
    pub fn validate(&self) -> Result<(), &'static str> {
        self.metal.validate()?;
        self.dial.validate()?;
        self.marks.validate()
    }
}

/// Independently owned renderer assets, to be released on removal/model change.
#[derive(Clone, Debug)]
pub struct WatchHandle {
    /// Root below the exact lowerarm_l; children inherit its transform once.
    pub entity: Entity,
    /// Metal, dial and markings meshes, respectively.
    pub meshes: [Handle<Mesh>; 3],
    /// Unique materials in the same order; recolouring never changes a skin.
    pub materials: [Handle<StandardMaterial>; 3],
}

/// Spawn only a previously measured, still-owned attachment. `colour` is sRGB.
pub fn spawn_wristwatch(
    world: &mut World,
    owner: Entity,
    model: Entity,
    fit: &WristwatchFit,
    colour: [f32; 3],
) -> Result<WatchHandle, &'static str> {
    if !colour
        .into_iter()
        .all(|v| v.is_finite() && (0.0..=1.0).contains(&v))
    {
        return Err("invalid watch colour");
    }
    if world.get_entity(owner).is_err()
        || world.get_entity(model).is_err()
        || !belongs_to(world, model, owner)
        || !belongs_to(world, fit.bone, model)
        || !belongs_to(world, fit.hand, fit.bone)
        || world.get::<Name>(fit.bone).map(Name::as_str) != Some("lowerarm_l")
        || world.get::<Name>(fit.hand).map(Name::as_str) != Some("hand_l")
        || !world.contains_resource::<Assets<Mesh>>()
        || !world.contains_resource::<Assets<StandardMaterial>>()
    {
        return Err("watch attachment model or renderer unavailable");
    }
    let geometry = fit.geometry()?;
    let data = [
        geometry.metal.mesh()?,
        geometry.dial.mesh()?,
        geometry.marks.mesh()?,
    ];
    let meshes = data.map(|mesh| world.resource_mut::<Assets<Mesh>>().add(mesh));
    let materials = [
        StandardMaterial {
            base_color: Color::srgb(colour[0], colour[1], colour[2]),
            metallic: 0.92,
            perceptual_roughness: 0.3,
            ..default()
        },
        StandardMaterial {
            base_color: Color::srgb(0.035, 0.045, 0.05),
            metallic: 0.0,
            perceptual_roughness: 0.55,
            ..default()
        },
        StandardMaterial {
            base_color: Color::srgb(0.82, 0.82, 0.75),
            metallic: 0.25,
            perceptual_roughness: 0.4,
            ..default()
        },
    ]
    .map(|material| {
        world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(material)
    });
    let entity = world
        .spawn((
            Name::new("Accessory:watch/metal-band"),
            AccessoryInstance { owner, model },
            AccessoryMeshPart,
            Transform::IDENTITY,
            Visibility::Inherited,
            ChildOf(fit.bone),
        ))
        .id();
    for i in 0..3 {
        world.spawn((
            Name::new(format!("WatchPart:{i}")),
            AccessoryMeshPart,
            Mesh3d(meshes[i].clone()),
            MeshMaterial3d(materials[i].clone()),
            Transform::IDENTITY,
            Visibility::Inherited,
            ChildOf(entity),
        ));
    }
    Ok(WatchHandle {
        entity,
        meshes,
        materials,
    })
}

/// Also releases assets after a parent model has already despawned recursively.
pub fn remove_wristwatch(world: &mut World, handle: WatchHandle) {
    if world.get_entity(handle.entity).is_ok() {
        world.despawn(handle.entity);
    }
    if let Some(mut meshes) = world.get_resource_mut::<Assets<Mesh>>() {
        for mesh in handle.meshes {
            meshes.remove(mesh.id());
        }
    }
    if let Some(mut materials) = world.get_resource_mut::<Assets<StandardMaterial>>() {
        for material in handle.materials {
            materials.remove(material.id());
        }
    }
}

/// Measure actual shaped body triangles, including triangle/slab intersections.
/// Hidden Body primitives still supply anatomy. Only directly visible top-item
/// meshes veto a fit; a pending model's hidden ancestor does not conceal cuffs.
pub fn measure_wristwatch(world: &World, model: Entity) -> Result<WristwatchFit, &'static str> {
    let meshes = world
        .get_resource::<Assets<Mesh>>()
        .ok_or("watch meshes unavailable")?;
    let inverse = world
        .get_resource::<Assets<SkinnedMeshInverseBindposes>>()
        .ok_or("watch binds unavailable")?;
    let entities = descendants(world, model)?;
    let named = |name: &str| -> Result<Entity, &'static str> {
        let found: Vec<_> = entities
            .iter()
            .copied()
            .filter(|e| world.get::<Name>(*e).map(Name::as_str) == Some(name))
            .collect();
        if found.len() != 1 {
            return Err("watch requires unique named wrist/hand bones");
        }
        Ok(found[0])
    };
    let bone = named("lowerarm_l")?;
    let hand = named("hand_l")?;
    let index = named("index_01_l")?;
    let pinky = named("pinky_01_l")?;
    if !belongs_to(world, hand, bone) {
        return Err("watch hand is not below its forearm");
    }
    let mut frame: Option<Frame> = None;
    let mut body = Vec::new();
    let mut cuffs = Vec::new();
    let mut inspected = 0;
    let mut triangles = 0;
    for entity in entities {
        if world.get::<AccessoryMeshPart>(entity).is_some() {
            continue;
        }
        let Some(name) = world.get::<GltfMaterialName>(entity) else {
            continue;
        };
        let is_body = name.0.starts_with("Body:");
        let is_cuff = name.0.starts_with("Item:top/")
            && world.get::<Visibility>(entity) != Some(&Visibility::Hidden);
        if !is_body && !is_cuff {
            continue;
        }
        let skin = world
            .get::<SkinnedMesh>(entity)
            .ok_or("watch source is not skinned")?;
        let binds = inverse
            .get(&skin.inverse_bindposes)
            .ok_or("watch bind data absent")?;
        let bind = |joint: Entity| -> Result<Mat4, &'static str> {
            let i = skin
                .joints
                .iter()
                .position(|e| *e == joint)
                .ok_or("watch joint missing from skin")?;
            let matrix = *binds.get(i).ok_or("watch joint bind missing")?;
            if !matrix.is_finite() || matrix.determinant() <= 1e-8 {
                return Err("watch bind is singular or reflected");
            }
            Ok(matrix)
        };
        let current = Frame::new(bind(bone)?, bind(hand)?, bind(index)?, bind(pinky)?)?;
        if frame.as_ref().is_some_and(|old| !old.same(&current)) {
            return Err("watch primitives have different bind frames");
        }
        frame = Some(current);
        let mesh = meshes
            .get(
                &world
                    .get::<Mesh3d>(entity)
                    .ok_or("watch source mesh absent")?
                    .0,
            )
            .ok_or("watch source mesh not loaded")?;
        if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
            return Err("watch source must be triangles");
        }
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            return Err("watch POSITION absent");
        };
        let Some(VertexAttributeValues::Uint16x4(joints)) =
            mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX)
        else {
            return Err("watch JOINTS absent");
        };
        let Some(VertexAttributeValues::Float32x4(weights)) =
            mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
        else {
            return Err("watch WEIGHTS absent");
        };
        if positions.len() != joints.len() || positions.len() != weights.len() {
            return Err("watch source arrays disagree");
        }
        let mut selected = Vec::with_capacity(positions.len());
        for ((p, j), w) in positions.iter().zip(joints).zip(weights) {
            if !Vec3::from_array(*p).is_finite()
                || w.iter().any(|v| !v.is_finite() || *v < 0.0)
                || j.iter().any(|v| usize::from(*v) >= skin.joints.len())
                || (w.iter().sum::<f32>() - 1.0).abs() > 0.001
            {
                return Err("invalid watch source vertex");
            }
            let arm: f32 = j
                .iter()
                .zip(w)
                .filter(|(j, _)| {
                    matches!(
                        world
                            .get::<Name>(skin.joints[usize::from(**j)])
                            .map(Name::as_str),
                        Some("upperarm_l" | "lowerarm_l" | "hand_l")
                    )
                })
                .map(|(_, w)| *w)
                .sum();
            selected.push(arm > 0.1);
        }
        let indices: Vec<usize> = match mesh.indices() {
            Some(Indices::U16(values)) => values.iter().map(|i| usize::from(*i)).collect(),
            Some(Indices::U32(values)) => values.iter().map(|i| *i as usize).collect(),
            None => (0..positions.len()).collect(),
        };
        inspected += indices.len();
        if inspected > 2_000_000 || !indices.len().is_multiple_of(3) {
            return Err("watch triangle budget or topology invalid");
        }
        for triangle in indices.as_chunks::<3>().0 {
            if triangle.iter().any(|i| *i >= positions.len()) {
                return Err("watch index out of range");
            }
            if !triangle.iter().any(|i| selected[*i]) {
                continue;
            }
            let points = triangle.map(|i| current.local(Vec3::from_array(positions[i])));
            let clipped = clip_slab(&points, HALF_SPAN);
            if clipped.is_empty() {
                continue;
            }
            if is_body {
                body.extend(clipped);
                triangles += 1;
            } else {
                cuffs.push(clipped);
            }
        }
    }
    let frame = frame.ok_or("watch body geometry absent")?;
    let fit = frame.fit(bone, hand, &body, triangles)?;
    // Even a loose sleeve that encloses the complete case should hide the watch.
    // These are actual LEFT-arm top triangles intersecting the case's axial
    // span, not a style-name guess or a proximity test that misses broad cuffs.
    if !cuffs.is_empty() {
        return Err(COVERED_BY_CUFF);
    }
    Ok(fit)
}

#[derive(Clone, Copy)]
struct Frame {
    bone_from_model: Mat4,
    centre: Vec3,
    axis: Vec3,
    across: Vec3,
    dorsal: Vec3,
}

impl Frame {
    fn new(bone: Mat4, hand: Mat4, index: Mat4, pinky: Mat4) -> Result<Self, &'static str> {
        let origin = |m: Mat4| m.inverse().transform_point3(Vec3::ZERO);
        let elbow = origin(bone);
        let wrist = origin(hand);
        let axis = (wrist - elbow)
            .try_normalize()
            .ok_or("watch forearm has zero length")?;
        if !(0.15..=0.40).contains(&wrist.distance(elbow)) {
            return Err("unsupported watch forearm length");
        }
        let width = origin(index) - origin(pinky);
        let mut across = (width - axis * width.dot(axis))
            .try_normalize()
            .ok_or("watch knuckle span unavailable")?;
        let mut dorsal = axis.cross(across).normalize();
        // Prepared UBC bind is a horizontal T-pose; the back of the hand faces
        // upward. Reject a different bind convention rather than guessing it.
        if dorsal.y.abs() < 0.7 {
            return Err("unsupported wrist bind convention");
        }
        if dorsal.y < 0.0 {
            across = -across;
            dorsal = -dorsal;
        }
        Ok(Self {
            bone_from_model: bone,
            centre: wrist - axis * OFFSET,
            axis,
            across,
            dorsal,
        })
    }

    fn same(&self, other: &Self) -> bool {
        self.bone_from_model
            .to_cols_array()
            .into_iter()
            .zip(other.bone_from_model.to_cols_array())
            .all(|(a, b)| (a - b).abs() < 1e-5)
            && self.centre.distance(other.centre) < 1e-5
            && self.axis.distance(other.axis) < 1e-5
            && self.across.distance(other.across) < 1e-5
    }

    fn local(&self, p: Vec3) -> Vec3 {
        let delta = p - self.centre;
        Vec3::new(
            delta.dot(self.across),
            delta.dot(self.axis),
            delta.dot(self.dorsal),
        )
    }

    fn fit(
        self,
        bone: Entity,
        hand: Entity,
        points: &[Vec3],
        triangles: usize,
    ) -> Result<WristwatchFit, &'static str> {
        if points.len() < 24 || triangles < 8 || points.iter().any(|p| !p.is_finite()) {
            return Err("insufficient wrist surface triangles");
        }
        let min = points
            .iter()
            .fold(Vec3::splat(f32::INFINITY), |a, p| a.min(*p));
        let max = points
            .iter()
            .fold(Vec3::splat(f32::NEG_INFINITY), |a, p| a.max(*p));
        if min.y > -HALF_SPAN + 0.001 || max.y < HALF_SPAN - 0.001 {
            return Err("wrist slab is not fully sampled");
        }
        let centre = Vec2::new((min.x + max.x) * 0.5, (min.z + max.z) * 0.5);
        let radii = Vec2::new((max.x - min.x) * 0.5, (max.z - min.z) * 0.5);
        // The supported shape data includes wrists thicker than a nominal
        // 35mm semi-axis. Size eligibility is decided by the FINAL enclosing
        // bracelet below (including clearance/chord reserve), not that guessed
        // per-axis input maximum. Degenerate/thin anatomy remains rejected.
        if radii.x < 0.012 || radii.y < 0.009 {
            return Err("unsupported measured wrist dimensions");
        }
        let enclosure = points
            .iter()
            .map(|p| ((Vec2::new(p.x, p.z) - centre) / radii).length())
            .fold(1.0, f32::max);
        let measured = radii * enclosure;
        // A homothetic enlargement includes a 2mm Minkowski ball. Dividing by
        // cos(pi/N) then encloses that ellipse with every straight inner link.
        let inner =
            measured * (1.0 + CLEARANCE / measured.min_element()) / (PI / LINKS as f32).cos();
        if inner.max_element() > 0.05 {
            return Err("watch envelope too large for a credible fit");
        }
        Ok(WristwatchFit {
            bone,
            hand,
            bone_from_model: self.bone_from_model,
            centre: self.centre + self.across * centre.x + self.dorsal * centre.y,
            axis: self.axis,
            across: self.across,
            dorsal: self.dorsal,
            radii: inner,
            case_radius: Vec2::new((radii.x * 0.85).clamp(0.015, 0.019), 0.016),
            samples: points.len(),
            triangles,
        })
    }
}

fn descendants(world: &World, model: Entity) -> Result<Vec<Entity>, &'static str> {
    let mut pending = vec![model];
    let mut result = Vec::new();
    while let Some(entity) = pending.pop() {
        if result.len() >= 4096 {
            return Err("watch hierarchy budget exceeded");
        }
        result.push(entity);
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
    }
    Ok(result)
}

fn clip_slab(points: &[Vec3], half: f32) -> Vec<Vec3> {
    clip(&clip(points, 1, half, true), 1, -half, false)
}

fn clip(points: &[Vec3], axis: usize, limit: f32, less: bool) -> Vec<Vec3> {
    let mut result = Vec::new();
    if points.is_empty() {
        return result;
    }
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        let inside = |p: Vec3| {
            if less {
                p[axis] <= limit
            } else {
                p[axis] >= limit
            }
        };
        let ia = inside(a);
        let ib = inside(b);
        if ia {
            result.push(a);
        }
        if ia != ib {
            result.push(a + (b - a) * ((limit - a[axis]) / (b[axis] - a[axis])));
        }
    }
    result
}

fn solid(mesh: &mut AccessoryGeometry, points: [Vec3; 8]) {
    let centre = points.iter().copied().sum::<Vec3>() / 8.0;
    for ids in [
        [0, 1, 3, 2],
        [4, 6, 7, 5],
        [0, 4, 5, 1],
        [2, 3, 7, 6],
        [0, 2, 6, 4],
        [1, 5, 7, 3],
    ] {
        face(mesh, ids.map(|i| points[i]), centre);
    }
}

fn face(mesh: &mut AccessoryGeometry, points: [Vec3; 4], centre: Vec3) {
    triangle(mesh, [points[0], points[1], points[2]], centre);
    triangle(mesh, [points[0], points[2], points[3]], centre);
}

fn triangle(mesh: &mut AccessoryGeometry, mut p: [Vec3; 3], centre: Vec3) {
    let mut normal = (p[1] - p[0]).cross(p[2] - p[0]).normalize();
    if normal.dot((p[0] + p[1] + p[2]) / 3.0 - centre) < 0.0 {
        p.swap(1, 2);
        normal = -normal;
    }
    let base = mesh.positions.len() as u32;
    for point in p {
        mesh.positions.push(point.to_array());
        mesh.normals.push(normal.to_array());
        mesh.uv.push([0.0, 0.0]);
    }
    mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
}
