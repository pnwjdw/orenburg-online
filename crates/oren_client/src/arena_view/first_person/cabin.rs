//! Body-local eye positions proven on the exact original Lexus front cabin.

use super::EYE_NEAR_M;
use bevy::prelude::*;
use oren_shared::{NetId, PlayerId, VehicleSnapshot};
use std::f32::consts::PI;

/// Ordinary play enables the verified cabin; a native witness may opt in after its original shots.
#[derive(Resource)]
pub(crate) struct LiveCabin;

const MODEL: &str = "lexuslx";
const STOCK_SHA: &str = "b0a05fd974ecb5e92803193bdae1b04f62123df1930977e0de15e4de41e4087b";
const DRIVER_EYE: Vec3 = Vec3::new(-0.441_967, 1.544_01, -0.258_431);
const PASSENGER_EYE: Vec3 = Vec3::new(0.441_967, 1.544_01, -0.258_431);
// Exact CPU audit lower bound is over 0.141 m over the full seat eye box.
const NEAR_CORNER_BUDGET_M: f32 = 0.11;
pub(crate) const YAW_LIMIT: f32 = 1.12;
pub(crate) const PITCH_LIMIT: f32 = 0.46;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrontSeat {
    Driver,
    Passenger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CabinSeatKey {
    id: NetId,
    seat: FrontSeat,
}

impl CabinSeatKey {
    pub(crate) fn id(self) -> NetId {
        self.id
    }

    pub(super) fn is_driver(self) -> bool {
        self.seat == FrontSeat::Driver
    }

    fn local_eye(self) -> Vec3 {
        match self.seat {
            FrontSeat::Driver => DRIVER_EYE,
            FrontSeat::Passenger => PASSENGER_EYE,
        }
    }
}

/// Accept only the measured source and the stock selection for the local seat.
pub(crate) fn selected_seat(
    vehicles: &[VehicleSnapshot],
    player: PlayerId,
) -> Option<CabinSeatKey> {
    let car = vehicles
        .iter()
        .find(|car| car.occupants.contains(&Some(player)))?;
    if car.model != MODEL || car.model_sha256 != STOCK_SHA || !car.parts.is_empty() {
        return None;
    }
    let seat = if car.occupants[0] == Some(player) {
        FrontSeat::Driver
    } else {
        FrontSeat::Passenger
    };
    Some(CabinSeatKey { id: car.id, seat })
}

#[derive(Clone, Copy)]
pub(super) struct CabinEye {
    pub(super) position: Vec3,
    front_yaw: Option<f32>,
}

impl CabinEye {
    /// Resolve only if the requested seat and exact stock car agree across both frames.
    pub(super) fn resolve(
        requested: CabinSeatKey,
        player: PlayerId,
        latest: &[VehicleSnapshot],
        presented: &[VehicleSnapshot],
    ) -> Option<Self> {
        if selected_seat(latest, player) != Some(requested)
            || selected_seat(presented, player) != Some(requested)
        {
            return None;
        }
        let car = presented.iter().find(|car| car.id == requested.id)?;
        let rotation = Quat::from_array(car.pose.rotation);
        let origin = Vec3::from_array(car.pose.position);
        if !origin.is_finite()
            || !rotation.is_finite()
            || (rotation.length_squared() - 1.0).abs() > 0.001
        {
            return None;
        }
        let front = rotation * Vec3::NEG_Z;
        let front_yaw =
            (front.x * front.x + front.z * front.z > 0.0001).then(|| (-front.x).atan2(-front.z));
        Some(Self {
            position: origin + rotation * requested.local_eye(),
            front_yaw,
        })
    }

    pub(super) fn aim(self, yaw: f32, pitch: f32, looking_back: bool) -> Quat {
        if looking_back {
            Quat::from_rotation_y(self.front_yaw.unwrap_or(yaw) + PI)
        } else {
            Quat::from_rotation_y(yaw)
                * Quat::from_rotation_x(pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT))
        }
    }
}

pub(super) fn near_for_view(fov: f32, aspect_ratio: f32) -> f32 {
    let slope = (fov * 0.5).tan();
    let corner_scale = (1.0 + slope * slope * (1.0 + aspect_ratio * aspect_ratio)).sqrt();
    EYE_NEAR_M.min(NEAR_CORNER_BUDGET_M / corner_scale)
}
