//! Read-only queries against one interpolated copy of authoritative geometry.

use avian3d::prelude::Collider;
use bevy::prelude::*;
use oren_shared::{
    MAX_SURFACES, SurfaceKey, SurfaceSampleStamp, SurfaceShape, SurfaceSnapshot, Validate,
};
use std::collections::BTreeSet;

/// Collision geometry sampled at exactly the same time as the displayed characters.
#[derive(Default, Resource)]
pub struct CharacterSurfaceFrame {
    /// Shared interpolation bracket; `None` means no accepted snapshot is available.
    pub stamp: Option<SurfaceSampleStamp>,
    /// Owned copies of the server colliders, without client physics bodies.
    pub bodies: Vec<SurfaceSnapshot>,
}

/// Compile presentation geometry after the snapshot bridge and before character playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub struct CharacterSurfaceStep;

/// A real nearest surface intersection, suitable for a future support-local foot anchor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceHit {
    /// Server collider identity and geometry revision.
    pub key: SurfaceKey,
    /// Distance in metres along the unit query direction.
    pub distance: f32,
    /// Actual world-space intersection point.
    pub point: Vec3,
    /// Unit outward world-space surface normal.
    pub normal: Vec3,
    /// Intersection point in this collider's local coordinate system.
    pub local_point: Vec3,
    /// Outward normal in this collider's local coordinate system.
    pub local_normal: Vec3,
}

/// Why the first physical obstruction cannot be used as a walkable support.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceBlockReason {
    /// The query started on or inside solid geometry.
    Inside,
    /// The nearest outward normal is steeper than the caller's permitted slope.
    Steep,
}

/// A nearest obstruction; callers must not continue the ray through it to find a floor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceBlock {
    /// Server collider identity and geometry revision.
    pub key: SurfaceKey,
    /// Distance to the obstruction; zero for a solid-origin query.
    pub distance: f32,
    /// World-space obstruction point or the original solid-origin point.
    pub point: Vec3,
    /// Cause of the blocked query.
    pub reason: SurfaceBlockReason,
}

/// Outcome of a bounded ray against the complete displayed collision scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SurfaceQuery {
    /// The nearest physical intersection passed the slope test.
    Hit(SurfaceHit),
    /// The finite ray intersects no collider; no infinite support plane is substituted.
    Miss,
    /// A nearer solid obstruction prevents accepting a surface behind it.
    Blocked(SurfaceBlock),
}

/// Invalid geometry or a query that cannot be interpreted safely.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SurfaceQueryError {
    /// No sampled surface frame has been supplied, or it was explicitly cleared.
    #[error("Нет отображаемого снимка поверхностей")]
    Unavailable,
    /// A malformed frame was rejected before any collider construction.
    #[error("Некорректный снимок поверхностей: {0}")]
    InvalidFrame(String),
    /// Origin, direction, distance or slope threshold violates the bounded query contract.
    #[error("Некорректный луч поверхности")]
    InvalidRay,
    /// The geometry backend returned a non-finite or inconsistent intersection.
    #[error("Некорректное пересечение с коллайдером")]
    InvalidIntersection,
}

#[derive(Clone)]
struct CompiledSurface {
    snapshot: SurfaceSnapshot,
    collider: Collider,
    position: Vec3,
    rotation: Quat,
    /// World bounds of the posed shape, slightly padded: a ray segment
    /// outside them can neither start inside nor hit it. Terrain fitting casts
    /// thousands of rays a frame; testing every body exactly for each one cost
    /// 6 ms a frame.
    minimum: Vec3,
    maximum: Vec3,
}

/// Padded world bounds of a posed cuboid of full `size`.
fn cuboid_bounds(size: [f32; 3], position: Vec3, rotation: Quat) -> (Vec3, Vec3) {
    let half = Vec3::from_array(size) * 0.5;
    let axes = Mat3::from_quat(rotation);
    let extent = axes.x_axis.abs() * half.x
        + axes.y_axis.abs() * half.y
        + axes.z_axis.abs() * half.z
        + Vec3::splat(0.001);
    (position - extent, position + extent)
}

fn compile_collider(shape: SurfaceShape) -> Collider {
    if let Some([x, y, z]) = shape.cuboid_size() {
        return Collider::cuboid(x, y, z);
    }
    Collider::compound(
        shape
            .boxes()
            .map(|part| {
                let [x, y, z] = part.size;
                (
                    Vec3::from_array(part.center),
                    Quat::IDENTITY,
                    Collider::cuboid(x, y, z),
                )
            })
            .collect(),
    )
}

/// Cached Avian shapes for read-only presentation queries, without `PhysicsPlugins`.
#[derive(Default, Resource)]
pub struct SurfaceScene {
    stamp: Option<SurfaceSampleStamp>,
    bodies: Vec<CompiledSurface>,
    error: Option<SurfaceQueryError>,
}

impl SurfaceScene {
    /// Time shared by every collider in this compiled scene.
    pub fn stamp(&self) -> Option<SurfaceSampleStamp> {
        self.stamp
    }

    /// Exact geometry and pose at this scene's stamp, including the revision.
    ///
    /// A released, replaced or unavailable support returns `None`; a local foot
    /// anchor must not silently attach to a newer revision of the same entity.
    pub fn surface(&self, key: SurfaceKey) -> Option<&SurfaceSnapshot> {
        self.stamp?;
        let index = self
            .bodies
            .binary_search_by_key(&key, |body| body.snapshot.key)
            .ok()?;
        Some(&self.bodies[index].snapshot)
    }

    /// Complete read-only geometry at `stamp`, for finite triangle/face queries.
    /// Rejected or cleared frames expose no geometry.
    pub fn surfaces(&self) -> impl Iterator<Item = &SurfaceSnapshot> {
        self.bodies.iter().map(|body| &body.snapshot)
    }

    /// Number of actual colliders in the current scene.
    pub fn len(&self) -> usize {
        self.bodies.len()
    }

    /// Whether there are no actual colliders; an empty scene supplies no fallback floor.
    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty()
    }

    /// Replace the whole sampled scene, reusing unchanged shapes and clearing stale entries.
    ///
    /// Validation precedes collider construction. A malformed presentation resource fails
    /// closed rather than associating old geometry with a new interpolation stamp. Network
    /// rejection and preservation of the last accepted snapshot belong to the client buffer.
    pub fn synchronize(&mut self, frame: &CharacterSurfaceFrame) -> Result<(), SurfaceQueryError> {
        if let Err(error) = self.validate_frame(frame) {
            self.stamp = None;
            self.bodies.clear();
            self.error = Some(error.clone());
            return Err(error);
        }
        let next = frame
            .bodies
            .iter()
            .map(|snapshot| {
                let collider = self
                    .bodies
                    .iter()
                    .find(|old| old.snapshot.key == snapshot.key)
                    .map(|old| old.collider.clone())
                    .unwrap_or_else(|| compile_collider(snapshot.shape));
                let position = Vec3::from_array(snapshot.pose.position);
                let rotation = Quat::from_array(snapshot.pose.rotation).normalize();
                let (minimum, maximum) =
                    cuboid_bounds(snapshot.shape.outer_size(), position, rotation);
                CompiledSurface {
                    snapshot: snapshot.clone(),
                    collider,
                    position,
                    rotation,
                    minimum,
                    maximum,
                }
            })
            .collect::<Vec<_>>();
        self.bodies = next;
        self.bodies.sort_by_key(|body| body.snapshot.key);
        self.stamp = frame.stamp;
        self.error = None;
        Ok(())
    }

    fn validate_frame(&self, frame: &CharacterSurfaceFrame) -> Result<(), SurfaceQueryError> {
        let invalid = |message: &str| SurfaceQueryError::InvalidFrame(message.into());
        if frame.bodies.len() > MAX_SURFACES + oren_shared::MAX_WORLD_VEHICLES
            || (frame.stamp.is_none() && !frame.bodies.is_empty())
        {
            return Err(invalid(
                "Нет времени снимка или превышено число коллайдеров",
            ));
        }
        if let Some(stamp) = frame.stamp {
            stamp
                .validate()
                .map_err(|error| invalid(&error.to_string()))?;
        }
        let mut ids = BTreeSet::new();
        let mut names = BTreeSet::new();
        for body in &frame.bodies {
            body.validate()
                .map_err(|error| invalid(&error.to_string()))?;
            if !ids.insert(body.key.id) || !names.insert(&body.data_name) {
                return Err(invalid("Повтор идентификатора или имени коллайдера"));
            }
            if let Some(old) = self.bodies.iter().find(|old| old.snapshot.key == body.key)
                && (old.snapshot.shape != body.shape || old.snapshot.data_name != body.data_name)
            {
                return Err(invalid("Геометрия коллайдера изменена без новой ревизии"));
            }
        }
        Ok(())
    }

    /// Cast a finite camera ray against the displayed dynamic surfaces.
    ///
    /// The origin may be anywhere inside the projected city's supported bounds.
    /// Direction must be unit length and distance must be in (0,64]m.
    pub fn query_camera(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
    ) -> Result<SurfaceQuery, SurfaceQueryError> {
        if !oren_shared::surfaces::is_world_position(origin.to_array()) {
            return Err(SurfaceQueryError::InvalidRay);
        }
        self.query_ray(origin, direction, max_distance, 0.0)
    }

    /// Find the nearest physical obstruction before applying the requested slope filter.
    ///
    /// Origin components must be within 2048m, direction must be unit length to 1e-5,
    /// distance must be in (0,64]m and minimum normal Y in [0,1]. The direction is not
    /// silently normalized: returned distances retain the caller's metre interpretation.
    pub fn query(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        min_normal_y: f32,
    ) -> Result<SurfaceQuery, SurfaceQueryError> {
        if !origin.is_finite() || origin.abs().max_element() > 2048.0 {
            return Err(SurfaceQueryError::InvalidRay);
        }
        self.query_ray(origin, direction, max_distance, min_normal_y)
    }

    fn query_ray(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        min_normal_y: f32,
    ) -> Result<SurfaceQuery, SurfaceQueryError> {
        if !direction.is_finite()
            || (direction.length_squared() - 1.0).abs() > 0.00001
            || !max_distance.is_finite()
            || max_distance <= 0.0
            || max_distance > 64.0
            || !min_normal_y.is_finite()
            || !(0.0..=1.0).contains(&min_normal_y)
        {
            return Err(SurfaceQueryError::InvalidRay);
        }
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        if self.stamp.is_none() {
            return Err(SurfaceQueryError::Unavailable);
        }
        let mut nearest: Option<SurfaceHit> = None;
        let end = origin + direction * max_distance;
        let (low, high) = (origin.min(end), origin.max(end));
        for body in &self.bodies {
            if high.cmplt(body.minimum).any() || low.cmpgt(body.maximum).any() {
                continue;
            }
            if body
                .collider
                .contains_point(body.position, body.rotation, origin)
            {
                return Ok(SurfaceQuery::Blocked(SurfaceBlock {
                    key: body.snapshot.key,
                    distance: 0.0,
                    point: origin,
                    reason: SurfaceBlockReason::Inside,
                }));
            }
            let Some((distance, normal)) = body.collider.cast_ray(
                body.position,
                body.rotation,
                origin,
                direction,
                max_distance,
                true,
            ) else {
                continue;
            };
            if !distance.is_finite()
                || distance < 0.0
                || distance > max_distance
                || !normal.is_finite()
                || (normal.length_squared() - 1.0).abs() > 0.001
            {
                return Err(SurfaceQueryError::InvalidIntersection);
            }
            let point = origin + direction * distance;
            let hit = SurfaceHit {
                key: body.snapshot.key,
                distance,
                point,
                normal,
                local_point: body.rotation.inverse() * (point - body.position),
                local_normal: body.rotation.inverse() * normal,
            };
            // At a shared edge an equally near steep face remains an obstruction.
            if nearest.is_none_or(|old| {
                distance < old.distance || (distance == old.distance && normal.y < old.normal.y)
            }) {
                nearest = Some(hit);
            }
        }
        Ok(match nearest {
            None => SurfaceQuery::Miss,
            Some(hit) if hit.normal.y >= min_normal_y => SurfaceQuery::Hit(hit),
            Some(hit) => SurfaceQuery::Blocked(SurfaceBlock {
                key: hit.key,
                distance: hit.distance,
                point: hit.point,
                reason: SurfaceBlockReason::Steep,
            }),
        })
    }
}

pub(super) fn synchronize(frame: Res<CharacterSurfaceFrame>, mut scene: ResMut<SurfaceScene>) {
    if frame.is_changed() {
        let _ = scene.synchronize(&frame);
    }
}
