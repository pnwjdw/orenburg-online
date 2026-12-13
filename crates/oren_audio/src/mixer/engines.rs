use crate::{EngineSound, EngineVoice, Listener};

const ACTIVE_ENGINES: usize = 8;
const ENGINE_SLOTS: usize = ACTIVE_ENGINES * 2;
const ENGINE_RANGE: f32 = 58.0;

/// One verified operating point, with a stable identity across incoming frames.
#[derive(Clone, Copy, Debug)]
pub struct EngineSource {
    /// Nonzero authoritative instance identity.
    pub id: u64,
    /// Installed model's acoustic family.
    pub sound: EngineSound,
    /// Authoritative source position in world metres.
    pub position: [f32; 3],
    /// Measured engine speed in revolutions per minute.
    pub rpm: f32,
    /// Accepted engine load on a linear scale from zero to one.
    pub load: f32,
}

/// Only the eight current nearest engines and up to eight fading tails are mixed.
#[derive(Default)]
pub(super) struct Engines {
    slots: [Option<PlayingEngine>; ENGINE_SLOTS],
}

struct PlayingEngine {
    source: EngineSource,
    voice: EngineVoice,
    stopping: bool,
}

impl Engines {
    pub(super) fn update(&mut self, sources: &[EngineSource], rate: u32) -> bool {
        if sources.len() > ACTIVE_ENGINES || !(16_000..=192_000).contains(&rate) {
            return false;
        }
        for (index, source) in sources.iter().enumerate() {
            if source.id == 0
                || !(0.0..=16_000.0).contains(&source.rpm)
                || !(0.0..=1.0).contains(&source.load)
                || !source.position.into_iter().all(f32::is_finite)
                || sources[..index].iter().any(|prior| prior.id == source.id)
                || matches!(source.sound, EngineSound::Combustion { firing_pulses: Some(pulses), .. } if !(2..=16).contains(&pulses))
            {
                return false;
            }
        }
        for playing in self.slots.iter_mut().flatten() {
            if !sources.iter().any(|source| playing.matches(source)) {
                playing.stopping = true;
                playing.voice.update(0.0, 0.0, false);
            }
        }
        for source in sources {
            if let Some(playing) = self
                .slots
                .iter_mut()
                .flatten()
                .find(|playing| playing.matches(source))
            {
                playing.source = *source;
                playing.stopping = false;
                playing.voice.update(source.rpm, source.load, true);
                continue;
            }
            let slot = self.slots.iter().position(Option::is_none).or_else(|| {
                self.slots
                    .iter()
                    .position(|slot| slot.as_ref().is_some_and(|playing| playing.stopping))
            });
            if let (Some(slot), Some(mut voice)) = (slot, EngineVoice::new(source.sound, rate)) {
                voice.update(source.rpm, source.load, true);
                self.slots[slot] = Some(PlayingEngine {
                    source: *source,
                    voice,
                    stopping: false,
                });
            }
        }
        true
    }

    pub(super) fn render(
        &mut self,
        frames: &mut [[f32; 2]],
        scratch: &mut [f32],
        listener: Listener,
        gain: f32,
    ) {
        for slot in &mut self.slots {
            let Some(playing) = slot else {
                continue;
            };
            let [left, right] =
                super::spatial_gains(playing.source.position, listener, ENGINE_RANGE, 0.032);
            let left = left * gain;
            let right = right * gain;
            playing.voice.render(scratch);
            for ([l, r], sample) in frames.iter_mut().zip(scratch.iter()) {
                *l += left * sample;
                *r += right * sample;
            }
            if playing.voice.finished() {
                *slot = None;
            }
        }
    }
}

impl PlayingEngine {
    fn matches(&self, source: &EngineSource) -> bool {
        self.source.id == source.id && self.source.sound == source.sound
    }
}
