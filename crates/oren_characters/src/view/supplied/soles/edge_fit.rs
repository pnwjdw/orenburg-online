//! Fit stationary original shoes to an actual, finite top face.
use bevy_math::{Quat, Vec2, Vec3};

const EDGE_MARGIN_M: f32 = 0.001;
const MAX_INSET_M: f32 = 0.12;
const MAX_HEIGHT_CHANGE_M: f32 = 0.02;
const CONTACT_TOLERANCE_M: f32 = 0.000_2;
const QUERY_STEPS: usize = 3;

#[derive(Clone, Copy)]
pub(super) struct TopFace {
    center: Vec3,
    half: Vec3,
    rotation: Quat,
}

struct Footprint {
    minimum: Vec3,
    maximum: Vec3,
}

impl TopFace {
    pub(super) fn new(center: Vec3, half: Vec3, rotation: Quat) -> Option<Self> {
        if !center.is_finite()
            || !half.is_finite()
            || half.min_element() <= 0.0
            || !rotation.is_finite()
            || !(rotation * Vec3::Y).abs_diff_eq(Vec3::Y, 0.000_01)
        {
            return None;
        }
        Some(Self {
            center,
            half,
            rotation,
        })
    }

    fn local(self, world: Vec3) -> Vec3 {
        self.rotation.inverse() * (world - self.center)
    }

    pub(super) fn has_overhang(self, mut points: impl Iterator<Item = Vec3>) -> bool {
        points.any(|world| {
            let point = self.local(world).abs();
            point.x > self.half.x || point.z > self.half.z
        })
    }

    fn footprint(self, vertices: &[Vec3]) -> Option<Footprint> {
        let mut minimum = self.local(*vertices.first()?);
        let mut maximum = minimum;
        if !minimum.is_finite() {
            return None;
        }
        for &vertex in &vertices[1..] {
            let point = self.local(vertex);
            if !point.is_finite() {
                return None;
            }
            minimum = minimum.min(point);
            maximum = maximum.max(point);
        }
        Some(Footprint { minimum, maximum })
    }

    fn contacts(self, vertices: &[Vec3]) -> impl Iterator<Item = Vec3> + '_ {
        let top_y = self.center.y + self.half.y;
        vertices
            .iter()
            .copied()
            .filter(move |point| (point.y - top_y).abs() <= MAX_HEIGHT_CHANGE_M)
    }

    fn clearance(self, footprint: &Footprint) -> f32 {
        (self.half.x - footprint.minimum.x.abs().max(footprint.maximum.x.abs()))
            .min(self.half.z - footprint.minimum.z.abs().max(footprint.maximum.z.abs()))
    }

    fn correction(self, footprint: &Footprint) -> Option<Vec3> {
        let axis = |low: f32, high: f32, half: f32| {
            let minimum = EDGE_MARGIN_M - half - low;
            let maximum = half - EDGE_MARGIN_M - high;
            (minimum <= maximum).then(|| 0.0_f32.clamp(minimum, maximum))
        };
        let lateral = axis(footprint.minimum.x, footprint.maximum.x, self.half.x)?;
        let longitudinal = axis(footprint.minimum.z, footprint.maximum.z, self.half.z)?;
        Some(Vec3::new(
            lateral,
            self.half.y - footprint.minimum.y,
            longitudinal,
        ))
    }

    // A candidate is transactional. The original pose stays intact if the
    // nearest real hit changes, the foot is unreachable, or a vertex remains out.
    pub(super) fn fit<P: Copy>(
        self,
        authored: P,
        mut vertices: impl FnMut(&P) -> Vec<Vec3>,
        mut actual_top_hit: impl FnMut(Vec3) -> bool,
        mut move_ankle: impl FnMut(&mut P, Vec3) -> bool,
    ) -> Option<P> {
        let original = vertices(&authored);
        let footprint = self.footprint(&original)?;
        if self.clearance(&footprint) >= 0.0
            || (self.half.y - footprint.minimum.y).abs() > MAX_HEIGHT_CHANGE_M
            || !self.contacts(&original).any(&mut actual_top_hit)
        {
            return None;
        }
        let mut fitted = authored;
        let mut total = Vec3::ZERO;
        let mut delta = self.correction(&footprint)?;
        for _ in 0..QUERY_STEPS {
            total += delta;
            if Vec2::new(total.x, total.z).length() > MAX_INSET_M
                || total.y.abs() > MAX_HEIGHT_CHANGE_M
                || !move_ankle(&mut fitted, self.rotation * delta)
            {
                return None;
            }
            let actual = vertices(&fitted);
            let footprint = self.footprint(&actual)?;
            if self.clearance(&footprint) >= CONTACT_TOLERANCE_M
                && (self.half.y - footprint.minimum.y).abs() <= CONTACT_TOLERANCE_M
            {
                let mut contacts = self.contacts(&actual).peekable();
                if contacts.peek().is_some() && contacts.all(&mut actual_top_hit) {
                    return Some(fitted);
                }
                return None;
            }
            delta = self.correction(&footprint)?;
        }
        None
    }
}
