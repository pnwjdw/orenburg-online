//! Shared, engine-independent world object rules and spatial selection.

use serde::{Deserialize, Serialize};

/// Complete object messages must fit into one standard transport packet.
pub const MAX_OBJECTS: usize = 32;

/// A physical object whose actions are chosen by the authoritative simulation.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Kind {
    /// Closed cardboard package.
    Box,
    /// Travel bag.
    Bag,
    /// Carrying can.
    Can,
    /// Park bench with a seated pose.
    Bench,
    /// Lightweight section of fencing.
    Barrier,
    /// Hinged pedestrian gate.
    Gate,
    /// Small litter receptacle.
    Bin,
}

impl Kind {
    /// Only small items can be held or placed in a pickup bed.
    pub fn portable(self) -> bool {
        matches!(self, Self::Box | Self::Bag | Self::Can)
    }

    /// Name displayed in proximity notices.
    pub fn name(self) -> &'static str {
        match self {
            Self::Box => "Коробка",
            Self::Bag => "Сумка",
            Self::Can => "Канистра",
            Self::Bench => "Скамейка",
            Self::Barrier => "Ограждение",
            Self::Gate => "Калитка",
            Self::Bin => "Урна",
        }
    }
}

/// A world pose can be stationary, carried, attached to a vehicle or occupied.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub enum Support {
    /// Free object with ground contact.
    #[default]
    Ground,
    /// Held in front of this player's body.
    Held {
        /// Runtime entity identifier.
        player: u64,
    },
    /// Rigid offset measured in the pickup chassis reference frame.
    Bed {
        /// Runtime vehicle identifier.
        vehicle: u64,
        /// Position in vehicle coordinates.
        local: [f32; 3],
        /// Rotation relative to the chassis.
        yaw: f32,
    },
    /// This seat is unavailable to other actors.
    Seated {
        /// Runtime entity identifier.
        player: u64,
    },
}

/// Complete pose and physical properties of a persistent object.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Object {
    /// Stable identifier in the authored set.
    pub id: u32,
    /// Visual and interaction rules.
    pub kind: Kind,
    /// Centre of its closed envelope, metres.
    pub position: [f32; 3],
    /// Local orientation around the vertical, radians.
    pub yaw: f32,
    /// Full local width, height and depth, metres.
    pub size: [f32; 3],
    /// Mass in kilograms.
    pub mass: f32,
    /// Current support or occupant.
    #[serde(default)]
    pub support: Support,
    /// A breakable fixture after a collision.
    #[serde(default)]
    pub broken: bool,
    /// A locked gate cannot be opened.
    #[serde(default)]
    pub locked: bool,
    /// Obstruction detected during the last swing.
    #[serde(default)]
    pub blocked: bool,
    /// Fraction of a quarter turn around the hinge.
    #[serde(default)]
    pub open: f32,
}

impl Object {
    /// Ground height of a vertical envelope.
    pub fn bottom(&self) -> f32 {
        self.position[1] - self.size[1] * 0.5
    }

    /// Seat surface at the centre of the board.
    pub fn seat(&self) -> [f32; 3] {
        [
            self.position[0],
            self.bottom() + self.size[1] * 0.51,
            self.position[2],
        ]
    }

    /// Is this object held by the specified player entity?
    pub fn held_by(&self, player: u64) -> bool {
        self.support == Support::Held { player }
    }

    /// Is the specified player sitting here?
    pub fn occupied_by(&self, player: u64) -> bool {
        self.support == Support::Seated { player }
    }

    fn owner(&self) -> Option<u64> {
        match self.support {
            Support::Held { player } | Support::Seated { player } => Some(player),
            _ => None,
        }
    }

    /// Validate data before applying it as a save, external definition or frame.
    pub fn valid(&self) -> bool {
        if self.id == 0
            || !self.position.into_iter().all(|v| v.abs() <= 1_000_000.)
            || !self.size.into_iter().all(|v| (0.02..=10.).contains(&v))
            || !(0.05..=1000.).contains(&self.mass)
            || !(0.0..=1.).contains(&self.open)
            || !self.yaw.is_finite()
            || self.yaw.abs() > 100_000.
            || (self.kind != Kind::Gate && (self.locked || self.blocked || self.open != 0.))
            || (self.broken && !matches!(self.kind, Kind::Bin | Kind::Barrier | Kind::Gate))
            || (self.kind.portable() && (self.mass > 50. || self.size.into_iter().any(|v| v > 1.5)))
        {
            return false;
        }
        match self.support {
            Support::Ground => true,
            Support::Held { player } => player != 0 && self.kind.portable(),
            Support::Seated { player } => player != 0 && self.kind == Kind::Bench,
            Support::Bed {
                vehicle,
                local,
                yaw,
            } => {
                vehicle != 0
                    && self.kind.portable()
                    && yaw.abs() <= 100_000.
                    && local.into_iter().all(|v| v.abs() <= 20.)
            }
        }
    }

    /// Centre and heading of the moving gate leaf. The hinge never moves.
    pub fn pose(&self) -> ([f32; 3], f32) {
        if self.kind != Kind::Gate || self.open == 0. {
            return (self.position, self.yaw);
        }
        let half = self.size[0] * 0.5;
        let yaw = self.yaw + self.open * std::f32::consts::FRAC_PI_2;
        let [x, y, z] = self.position;
        (
            [
                x + half * (yaw.cos() - self.yaw.cos()),
                y,
                z - half * (yaw.sin() - self.yaw.sin()),
            ],
            yaw,
        )
    }
}

/// Reject duplicate IDs, mutually exclusive player actions and unbounded lists.
pub fn validate(objects: &[Object]) -> bool {
    objects.len() <= MAX_OBJECTS
        && objects.iter().enumerate().all(|(i, item)| {
            item.valid()
                && !objects[..i].iter().any(|old| {
                    old.id == item.id || item.owner().is_some_and(|p| old.owner() == Some(p))
                })
        })
}

/// Pick a reachable edge in front of the actor. Occlusion is tested separately by physics.
pub fn nearest(objects: &[Object], actor: [f32; 3], yaw: f32) -> Option<usize> {
    if !yaw.is_finite() || !actor.into_iter().all(f32::is_finite) {
        return None;
    }
    let (sin, cos) = yaw.sin_cos();
    objects
        .iter()
        .enumerate()
        .filter_map(|(idx, o)| {
            if o.broken
                || !matches!(o.support, Support::Ground | Support::Bed { .. })
                || o.kind == Kind::Barrier
                || o.kind == Kind::Bin
            {
                return None;
            }
            let ([x, y, z], rot) = o.pose();
            let dx = x - actor[0];
            let dz = z - actor[2];
            let (s, c) = rot.sin_cos();
            let half_x = o.size[0] * 0.5;
            let half_z = o.size[2] * 0.5;
            let local_x = (dx * c - dz * s).clamp(-half_x, half_x);
            let local_z = (dx * s + dz * c).clamp(-half_z, half_z);
            let x = dx - c * local_x - s * local_z;
            let z = dz + s * local_x - c * local_z;
            let range = x.hypot(z);
            let height = ((y - (actor[1] + 0.93)).abs() - o.size[1] * 0.5).max(0.);
            let forward = -x * sin - z * cos;
            if height > 1.2
                || range.hypot(height) > 1.85
                || (range > 0.28 && forward < range * 0.28)
            {
                return None;
            }
            let angle = (1. - forward / range.max(0.001)).clamp(0., 2.);
            Some((idx, range + 0.75 * angle + 0.1 * height, o.id))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.cmp(&b.2)))
        .map(|entry| entry.0)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    version: u16,
    city: Vec<Object>,
    arena: Vec<Object>,
}

/// Load checked initial placements for the city or the test arena.
pub fn from_ron(source: &str, city: bool) -> Result<Vec<Object>, String> {
    if source.len() > 128 * 1024 {
        return Err("Каталог предметов слишком велик".into());
    }
    let table: Catalog = ron::from_str(source).map_err(|e| e.to_string())?;
    if table.version != 1
        || [&table.city, &table.arena].into_iter().any(|items| {
            !validate(items)
                || items
                    .iter()
                    .any(|o| o.support != Support::Ground || o.broken || o.blocked)
        })
    {
        return Err("Ошибочные или повторяющиеся предметы".into());
    }
    Ok(if city { table.city } else { table.arena })
}

/// Bundled placements for a host without an external configuration directory.
pub fn catalog(city: bool) -> Result<Vec<Object>, String> {
    from_ron(include_str!("../../../data/objects.ron"), city)
}
