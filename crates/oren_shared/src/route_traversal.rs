//! Compact provenance for accepted mid-height thin and broad routes.

use crate::{
    MotionChange, NetId, ProtocolError, SurfaceKey, SurfaceSnapshot, TakeoffCause, Validate,
    WorldSnapshot,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Proven authoritative capsule route at a middle-height obstacle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RouteKind {
    /// Cross and descend on the far side.
    #[serde(rename = "t")]
    Thin,
    /// Cross the front lip and finish on top.
    #[serde(rename = "b")]
    Broad,
}

/// Approach-side face chosen from the actual upright cuboid hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeFace {
    /// Face whose outward normal points along local positive X.
    #[serde(rename = "x")]
    PositiveX,
    /// Face whose outward normal points along local negative X.
    #[serde(rename = "X")]
    NegativeX,
    /// Face whose outward normal points along local positive Z.
    #[serde(rename = "z")]
    PositiveZ,
    /// Face whose outward normal points along local negative Z.
    #[serde(rename = "Z")]
    NegativeZ,
}

impl EdgeFace {
    /// Choose the one signed box face consistent with the actual local side-ray hit.
    pub fn from_hit(local_point: [f32; 3], local_normal: [f32; 3], half: [f32; 3]) -> Option<Self> {
        if half.iter().any(|axis| !axis.is_finite() || *axis <= 0.0)
            || !local_point
                .iter()
                .zip(half)
                .all(|(position, extent)| position.is_finite() && position.abs() <= extent + 0.001)
        {
            return None;
        }
        [
            Self::PositiveX,
            Self::NegativeX,
            Self::PositiveZ,
            Self::NegativeZ,
        ]
        .into_iter()
        .find(|face| {
            let (axis, sign) = face.axis_sign();
            let axis_normal = face.local_normal();
            local_normal
                .iter()
                .zip(axis_normal)
                .all(|(actual, expected)| (actual - expected).abs() <= 0.0001)
                && (local_point[axis] - sign * half[axis]).abs() <= 0.001
        })
    }

    fn axis_sign(self) -> (usize, f32) {
        match self {
            Self::PositiveX => (0, 1.0),
            Self::NegativeX => (0, -1.0),
            Self::PositiveZ => (2, 1.0),
            Self::NegativeZ => (2, -1.0),
        }
    }

    fn local_normal(self) -> [f32; 3] {
        let (axis, sign) = self.axis_sign();
        let mut normal = [0.0; 3];
        normal[axis] = sign;
        normal
    }
}

/// Derived endpoints and approach-facing normal in the snapshot's physical world coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TraversalEdge {
    /// Start of the physical top edge, oriented from the approaching actor's left to right.
    pub from: [f32; 3],
    /// End of the same physical top edge.
    pub to: [f32; 3],
    /// Unit outward normal of the face used by the measured route.
    pub outward: [f32; 3],
}

/// Evidence of the one currently active, server-accepted middle route of the given actor.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteTraversal {
    /// Entity whose authoritative motor accepted this route.
    #[serde(rename = "a")]
    pub actor: NetId,
    /// Obstacle identity and geometry revision recorded by the motor.
    #[serde(rename = "s")]
    pub surface: SurfaceKey,
    /// Motion transition serial for this takeoff.
    #[serde(rename = "m")]
    pub takeoff_serial: u64,
    /// Whether the accepted trajectory crosses the obstacle or lands on top.
    #[serde(rename = "k")]
    pub kind: RouteKind,
    /// Obstacle face struck by the forward probe.
    #[serde(rename = "f")]
    pub face: EdgeFace,
    /// Height of the top edge relative to the takeoff support, in metres.
    #[serde(rename = "h")]
    pub rise_m: f32,
}

impl Validate for RouteTraversal {
    fn validate(&self) -> Result<(), ProtocolError> {
        self.surface.validate()?;
        if self.takeoff_serial == 0
            || !(1.0..=1.5).contains(&self.rise_m)
            || (self.kind == RouteKind::Broad && self.rise_m == 1.0)
        {
            return Err(ProtocolError::InvalidInput("начало маршрута перелезания"));
        }
        Ok(())
    }
}

impl RouteTraversal {
    /// Reconstruct the actual edge using the exact surface identity, revision, shape and pose.
    pub fn edge(self, surface: &SurfaceSnapshot) -> Result<TraversalEdge, ProtocolError> {
        surface.validate()?;
        self.edge_on_valid_surface(surface)
    }

    fn edge_on_valid_surface(
        self,
        surface: &SurfaceSnapshot,
    ) -> Result<TraversalEdge, ProtocolError> {
        if surface.key != self.surface || surface.pose.world_normal([0.0, 1.0, 0.0])?[1] < 0.999_999
        {
            return Err(ProtocolError::InvalidInput("кромка маршрута перелезания"));
        }
        let size = surface
            .shape
            .cuboid_size()
            .ok_or(ProtocolError::InvalidInput("кромка маршрута перелезания"))?;
        let half = size.map(|extent| extent * 0.5);
        let (axis, sign) = self.face.axis_sign();
        let tangent = 2 - axis;
        let mut from = [0.0, half[1], 0.0];
        from[axis] = sign * half[axis];
        // Outward +Z means a -Z approach and +X actor-right. Outward +X
        // means a -X approach and -Z actor-right.
        let actor_right = if axis == 2 { sign } else { -sign };
        from[tangent] = -actor_right * half[tangent];
        let mut to = from;
        to[tangent] = -from[tangent];
        Ok(TraversalEdge {
            from: surface.pose.world_point(from)?,
            to: surface.pose.world_point(to)?,
            outward: surface.pose.world_normal(self.face.local_normal())?,
        })
    }

    /// Age in simulation ticks of the matching accepted jump in this same snapshot.
    pub fn age_ticks(self, world: &WorldSnapshot) -> Option<u64> {
        let actor = world
            .players
            .iter()
            .find(|p| p.identity.entity == self.actor)?;
        let transition = actor.motion?;
        if actor.grounded
            || actor.low_ledge.is_some()
            || actor.health <= 0.0
            || transition.serial != self.takeoff_serial
            || transition.change
                != (MotionChange::Takeoff {
                    cause: TakeoffCause::Jump,
                })
        {
            return None;
        }
        world.tick.checked_sub(transition.tick)
    }
}

pub(crate) fn validate_routes(
    world: &WorldSnapshot,
    surfaces: &BTreeMap<NetId, &SurfaceSnapshot>,
) -> Result<(), ProtocolError> {
    if world.routes.len() > world.players.len()
        || world
            .routes
            .windows(2)
            .any(|pair| pair[0].actor >= pair[1].actor)
    {
        return Err(ProtocolError::InvalidInput(
            "идентичности маршрутов перелезания",
        ));
    }
    for route in &world.routes {
        route.validate()?;
        let surface = surfaces
            .get(&route.surface.id)
            .ok_or(ProtocolError::InvalidInput(
                "поверхность маршрута отсутствует",
            ))?;
        route.edge_on_valid_surface(surface)?;
        if route.age_ticks(world).is_none()
            || world
                .vehicles
                .binary_search_by_key(&surface.key.id, |vehicle| vehicle.id)
                .is_ok()
            || world
                .vehicles
                .iter()
                .flat_map(|v| v.occupants)
                .flatten()
                .any(|p| {
                    world
                        .players
                        .iter()
                        .any(|a| a.identity.entity == route.actor && a.identity.player == p)
                })
        {
            return Err(ProtocolError::InvalidInput(
                "маршрут вне подтверждённого прыжка",
            ));
        }
    }
    Ok(())
}
