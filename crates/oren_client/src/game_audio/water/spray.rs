//! A single short-lived, depth-tested batch for wake rings, drops and bubbles.
use super::{Contact, FollowCamera, Water, WaterCue};
use bevy::{
    asset::RenderAssetUsages,
    camera::visibility::NoFrustumCulling,
    light::NotShadowCaster,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use std::{collections::VecDeque, f32::consts::TAU};

const MAX_RINGS: usize = 24;
const MAX_DROPS: usize = 96;
const SEGMENTS: usize = 28;

#[derive(Clone, Copy)]
struct Ring {
    at: Vec3,
    start: f64,
    force: f32,
}
#[derive(Clone, Copy)]
struct Drop {
    at: Vec3,
    start: f64,
    velocity: Vec3,
    surface: f32,
    bubble: bool,
    size: f32,
}

impl Drop {
    fn position(self, now: f64) -> Option<Vec3> {
        let age = (now - self.start) as f32;
        let mut point = self.at + self.velocity * age;
        if self.bubble {
            (age < 1.6 && point.y < self.surface).then_some(point)
        } else {
            point.y -= 4.905 * age * age;
            (age < 1. && point.y >= self.surface).then_some(point)
        }
    }
}

#[derive(Default)]
pub(super) struct Spray {
    time: f64,
    rings: VecDeque<Ring>,
    drops: VecDeque<Drop>,
    seed: u32,
}

impl Spray {
    pub(super) fn clear(&mut self) {
        self.rings.clear();
        self.drops.clear();
    }
    pub(super) fn advance(&mut self, time: f64) {
        if time < self.time {
            self.clear();
        }
        self.time = time;
        self.rings.retain(|r| time - r.start < 1.35);
        self.drops.retain(|d| d.position(time).is_some());
    }
    fn random(&mut self) -> f32 {
        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.seed >> 8) as f32 / 16_777_216.
    }
    pub(super) fn emit(&mut self, event: Contact) {
        let bubble = matches!(event.cue, WaterCue::Bubbles | WaterCue::Pull);
        if !bubble {
            if self.rings.len() == MAX_RINGS {
                self.rings.pop_front();
            }
            self.rings.push_back(Ring {
                at: event.position.with_y(event.surface + 0.009),
                start: self.time,
                force: event.force,
            });
        }
        let count = match event.cue {
            WaterCue::Dive | WaterCue::Enter | WaterCue::Surface => 13,
            WaterCue::Stroke => 7,
            WaterCue::Wade | WaterCue::Exit => 5,
            WaterCue::Bubbles | WaterCue::Pull => 3,
        };
        for _ in 0..count {
            let angle = self.random() * TAU;
            let radial = Vec3::new(angle.cos(), 0., angle.sin());
            let speed = (0.45 + self.random()) * event.force;
            let vertical = if bubble {
                0.33 + 0.34 * self.random()
            } else {
                0.52 + 1.83 * self.random() * event.force
            };
            let velocity = radial * speed * if bubble { 0.12 } else { 1. } + Vec3::Y * vertical;
            let size = 0.009 + 0.018 * self.random();
            if self.drops.len() == MAX_DROPS {
                self.drops.pop_front();
            }
            self.drops.push_back(Drop {
                at: event.position + 0.04 * radial,
                start: self.time,
                velocity,
                surface: event.surface,
                bubble,
                size,
            });
        }
    }
}

#[derive(Default)]
struct Geometry {
    positions: Vec<[f32; 3]>,
    colors: Vec<[f32; 4]>,
    indices: Vec<u32>,
}
impl Geometry {
    fn quad(&mut self, vertices: [Vec3; 4], alpha: [f32; 4]) {
        let i = self.positions.len() as u32;
        self.positions.extend(vertices.map(|p| p.to_array()));
        self.colors.extend(alpha.map(|a| [0.66, 0.87, 0.94, a]));
        self.indices.extend([i, i + 1, i + 2, i + 2, i + 1, i + 3]);
    }
    fn mesh(spray: &Spray, camera: &GlobalTransform) -> Mesh {
        let mut g = Self::default();
        for ring in &spray.rings {
            let age = ((spray.time - ring.start) / 1.35) as f32;
            let radius = 0.09 + age * (1.15 + ring.force * 0.52);
            let width = 0.019 + age * 0.048;
            let alpha = (1. - age).powi(2) * ring.force * 0.84;
            let rim = |i: usize| {
                let angle = TAU * i as f32 / SEGMENTS as f32;
                let unit = Vec3::new(angle.cos(), 0., angle.sin());
                let wave = 0.009 * (angle * 5. + age * 9.).sin();
                [
                    ring.at + unit * (radius + wave - width),
                    ring.at + unit * (radius + wave),
                ]
            };
            for i in 0..SEGMENTS {
                let [a, b] = rim(i);
                let [c, d] = rim(i + 1);
                g.quad([a, b, c, d], [0., alpha, 0., alpha]);
            }
        }
        for &drop in &spray.drops {
            let Some(point) = drop.position(spray.time) else {
                continue;
            };
            let right = camera.rotation() * Vec3::X * drop.size;
            let up = camera.rotation() * Vec3::Y * drop.size * if drop.bubble { 1. } else { 1.7 };
            g.quad(
                [point - up, point - right, point + right, point + up],
                [0.22, 0.63, 0.64, 0.45],
            );
        }
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        mesh.insert_attribute(
            Mesh::ATTRIBUTE_NORMAL,
            vec![[0., 1., 0.]; g.positions.len()],
        );
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, g.positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, g.colors);
        mesh.insert_indices(Indices::U32(g.indices));
        mesh
    }
}

pub(super) struct Batch {
    entity: Entity,
    mesh: Handle<Mesh>,
    visible: bool,
    drawn_at: f64,
}

pub(super) fn draw(
    mut commands: Commands,
    state: Res<Water>,
    cameras: Query<&GlobalTransform, With<FollowCamera>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut batch: Local<Option<Batch>>,
) {
    let spray = &state.effects;
    if spray.rings.is_empty() && spray.drops.is_empty() {
        if let Some(current) = batch.as_mut()
            && current.visible
        {
            commands.entity(current.entity).insert(Visibility::Hidden);
            current.visible = false;
        }
        return;
    }
    let Ok(camera) = cameras.single() else {
        return;
    };
    if let Some(current) = batch.as_mut() {
        if current.visible && (0.0..1. / 60.).contains(&(spray.time - current.drawn_at)) {
            return;
        }
        if let Some(mut slot) = meshes.get_mut(&current.mesh) {
            *slot = Geometry::mesh(spray, camera);
        }
        if !current.visible {
            commands.entity(current.entity).insert(Visibility::Visible);
        }
        current.visible = true;
        current.drawn_at = spray.time;
        return;
    }
    let mesh = meshes.add(Geometry::mesh(spray, camera));
    let material = materials.add(StandardMaterial {
        alpha_mode: AlphaMode::Blend,
        cull_mode: None,
        perceptual_roughness: 0.42,
        ..default()
    });
    let entity = commands
        .spawn((
            Name::new("Круги и брызги на воде"),
            Mesh3d(mesh.clone()),
            MeshMaterial3d(material),
            Transform::IDENTITY,
            NoFrustumCulling,
            NotShadowCaster,
        ))
        .id();
    *batch = Some(Batch {
        entity,
        mesh,
        visible: true,
        drawn_at: spray.time,
    });
}
