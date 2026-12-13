use crate::Action;

/// A validated movement snapshot and the matching evaluated foot contacts.
#[derive(Clone, Copy, Debug)]
pub struct ContactFrame {
    /// The authoritative motor currently stands on a verified surface.
    pub supported: bool,
    /// Character speed relative to the support, in metres per second.
    pub speed_mps: f32,
    /// Authored contact weights in left, right order. A missing or unreachable
    /// visible sole has no weight.
    pub soles: [Option<f32>; 2],
    /// An accepted landing event, containing its authoritative serial and
    /// downward impact speed. The same serial may appear in several frames.
    pub landing: Option<(u64, f32)>,
}

/// Location used to position a contact voice at the time of the event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContactSource {
    /// The left visible foot.
    Left,
    /// The right visible foot.
    Right,
    /// The actual projected support below the capsule.
    Landing,
}

/// A contact sound ready to be resolved against its physical surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactSound {
    /// The impact or step age is zero at this point.
    pub action: Action,
    /// Position source for the spatial mixer.
    pub source: ContactSource,
    /// The normalized input intensity used by the sound bank.
    pub intensity: f32,
}

/// Tracks phase crossings and authoritative landing serials for one character.
#[derive(Default)]
pub struct ContactSequence {
    prior_contact: Option<[bool; 2]>,
    landing_serial: Option<u64>,
}

impl ContactSequence {
    /// Consume the current movement frame. Results are stable even if the
    /// incoming physics snapshot is shown for several rendered frames.
    pub fn update(&mut self, frame: ContactFrame) -> [Option<ContactSound>; 2] {
        let mut sounds = [None, None];
        let old = self.prior_contact.unwrap_or([false; 2]);
        let threshold = |index: usize| if old[index] { 0.25 } else { 0.60 };
        let planted = std::array::from_fn(|index| {
            frame.supported
                && frame.soles[index]
                    .is_some_and(|weight| (threshold(index)..=1.0).contains(&weight))
        });
        let primed = self.prior_contact.replace(planted).is_some();
        if let Some((serial, speed)) = frame.landing.filter(|(serial, _)| {
            *serial != 0 && self.landing_serial.is_none_or(|prior| *serial > prior)
        }) {
            self.landing_serial = Some(serial);
            if primed && frame.supported && speed.is_finite() && speed >= 1.0 {
                sounds[0] = Some(ContactSound {
                    action: Action::Landing,
                    source: ContactSource::Landing,
                    intensity: (speed * 0.15).clamp(0.15, 1.0),
                });
                return sounds;
            }
        }
        if !primed || !frame.supported || !frame.speed_mps.is_finite() || frame.speed_mps < 0.50 {
            return sounds;
        }
        let action = if frame.speed_mps >= 3.4 {
            Action::Run
        } else {
            Action::Step
        };
        let intensity = (0.27 + frame.speed_mps * 0.10).min(1.0);
        for (side, output) in sounds.iter_mut().enumerate() {
            if !old[side] && planted[side] {
                let source = [ContactSource::Left, ContactSource::Right][side];
                *output = Some(ContactSound {
                    action,
                    source,
                    intensity,
                });
            }
        }
        sounds
    }
}
