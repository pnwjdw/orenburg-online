use super::{
    engines::EngineBatch,
    output::{BLOCK_FRAMES, Output, Submit},
};
use oren_audio::{
    Bus, ContactSound, ContactSource, FeedbackCue, FootfallBank, Listener, Mixer, Surface,
    WeaponCue, WeaponSound,
};
use oren_client::settings::AudioSettings;
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    thread,
    time::{Duration, Instant},
};

const MAX_PENDING: usize = 64;
const MAX_ENGINE_PENDING: usize = 2;
const ENGINE_STALE: Duration = Duration::from_millis(450);
const FOOTSTEP_DISTANCE_M: f32 = 18.0;

pub(super) struct AudioPipe {
    pending: SyncSender<Command>,
    engines: SyncSender<EngineBatch>,
}

enum Command {
    Ambience(oren_audio::AmbienceFrame),
    Submersion(f32),
    Water(oren_audio::WaterCue, [f32; 3], f32),
    Feedback(FeedbackCue, [f32; 3], f32),
    Listener(Listener),
    Levels(AudioSettings),
    Contact {
        sound: ContactSound,
        position: [f32; 3],
        surface: Surface,
        wetness: f32,
    },
    Weapon {
        cue: WeaponCue,
        position: [f32; 3],
    },
    /// Ambience gain factor while shooting (1 = none).
    Duck(f32),
}

/// Audible distance and voice priority of a weapon cue.
fn weapon_reach(cue: WeaponCue) -> (f32, u8) {
    match cue {
        WeaponCue::Pistol
        | WeaponCue::HeavyPistol
        | WeaponCue::Compact
        | WeaponCue::Shotgun
        | WeaponCue::Rifle
        | WeaponCue::Scoped => (300.0, 12),
        WeaponCue::Ricochet => (60.0, 9),
        WeaponCue::Echo => (80.0, 5),
        WeaponCue::Crash => (120.0, 11),
        WeaponCue::Scrape | WeaponCue::PartDrop => (40.0, 7),
        WeaponCue::GlassShatter => (50.0, 8),
        WeaponCue::TireHiss => (25.0, 6),
        WeaponCue::Horn => (160.0, 10),
        WeaponCue::Wiper => (5.0, 3),
        WeaponCue::RelayOn | WeaponCue::RelayOff => (6.0, 4),
        WeaponCue::Casing | WeaponCue::Shell => (12.0, 3),
        WeaponCue::Empty | WeaponCue::Reload | WeaponCue::Punch => (14.0, 10),
        _ => (45.0, 6),
    }
}

impl AudioPipe {
    pub(super) fn start(bank: FootfallBank) -> std::io::Result<Self> {
        let (pending, receive) = mpsc::sync_channel(MAX_PENDING);
        let (engines, engine_receive) = mpsc::sync_channel(MAX_ENGINE_PENDING);
        thread::Builder::new()
            .name("oren-audio-mixer".into())
            .spawn(move || run(bank, receive, engine_receive))?;
        Ok(Self { pending, engines })
    }

    pub(super) fn engines(&self, sources: EngineBatch) -> bool {
        self.engines.try_send(sources).is_ok()
    }

    pub(super) fn listener(&self, listener: Listener) {
        let _ = self.pending.try_send(Command::Listener(listener));
    }

    pub(super) fn levels(&self, levels: AudioSettings) -> bool {
        self.pending.try_send(Command::Levels(levels)).is_ok()
    }

    pub(super) fn duck(&self, factor: f32) -> bool {
        self.pending.try_send(Command::Duck(factor)).is_ok()
    }

    pub(super) fn ambience(&self, frame: oren_audio::AmbienceFrame) -> bool {
        self.pending.try_send(Command::Ambience(frame)).is_ok()
    }

    pub(super) fn submersion(&self, amount: f32) -> bool {
        self.pending.try_send(Command::Submersion(amount)).is_ok()
    }

    pub(super) fn water(&self, cue: oren_audio::WaterCue, position: [f32; 3], intensity: f32) {
        let _ = self
            .pending
            .try_send(Command::Water(cue, position, intensity));
    }

    pub(super) fn feedback(&self, cue: FeedbackCue, position: [f32; 3], intensity: f32) {
        let _ = self
            .pending
            .try_send(Command::Feedback(cue, position, intensity));
    }

    pub(super) fn weapon(&self, cue: WeaponCue, position: [f32; 3]) {
        let _ = self.pending.try_send(Command::Weapon { cue, position });
    }

    pub(super) fn contact(
        &self,
        sound: ContactSound,
        position: [f32; 3],
        surface: Surface,
        wetness: f32,
    ) {
        let _ = self.pending.try_send(Command::Contact {
            sound,
            position,
            surface,
            wetness,
        });
    }
}

fn apply_levels(mixer: &mut Mixer, levels: AudioSettings, duck: f32) {
    mixer.set_master_gain(levels.master);
    for (bus, gain) in [
        (Bus::Effects, levels.effects),
        (Bus::Vehicles, levels.vehicles),
        (Bus::Ambience, levels.ambience * duck.clamp(0.0, 1.0)),
        (Bus::Interface, levels.interface),
    ] {
        mixer.set_bus_gain(bus, gain);
    }
}

fn run(bank: FootfallBank, receive: Receiver<Command>, engine_receive: Receiver<EngineBatch>) {
    let mut output = Output::start();
    let mut mixer = Mixer::default();
    let mut last_rate = None;
    let mut levels = AudioSettings::default();
    let mut duck = 1.0_f32;
    let mut next_seed = 1u32;
    let mut listener = Listener {
        position: [0.0; 3],
        right: [1.0, 0.0, 0.0],
    };
    let mut waiting = None;
    let mut latest_engines: Option<EngineBatch> = None;
    let mut ambience = None;
    let mut submersion = 0.;
    let mut last_trace = Instant::now();
    let mut menu_clicks = 0_u64;
    let mut chat_messages = 0_u64;
    let mut left_steps = 0_u64;
    let mut right_steps = 0_u64;
    loop {
        let rate = output.sample_rate();
        let device_changed = rate != last_rate;
        if device_changed {
            last_rate = rate;
            mixer = Mixer::default();
            mixer.update_listener(listener);
            if let Some(rate) = rate {
                mixer.set_submersion(submersion, rate);
            }
            if let (Some(frame), Some(rate)) = (ambience, rate) {
                mixer.update_ambience(frame, rate);
            }
            apply_levels(&mut mixer, levels, duck);
        }
        for command in waiting
            .take()
            .into_iter()
            .chain(receive.try_iter())
            .take(MAX_PENDING)
        {
            match command {
                Command::Submersion(amount) => {
                    submersion = amount;
                    if let Some(rate) = rate {
                        mixer.set_submersion(amount, rate);
                    }
                }
                Command::Feedback(cue, position, intensity) => {
                    if let Some(rate) = rate {
                        next_seed = next_seed.wrapping_add(0x9e37_79b9);
                        if mixer.play_feedback(cue, position, intensity, next_seed, rate) {
                            match cue {
                                FeedbackCue::Menu => menu_clicks += 1,
                                FeedbackCue::Chat => chat_messages += 1,
                                _ => {}
                            }
                        }
                    }
                }
                Command::Water(cue, position, force) => {
                    if let Some(rate) = rate {
                        next_seed = next_seed.wrapping_add(0x9e37_79b9);
                        mixer.play_water(cue, position, force, next_seed, rate);
                    }
                }
                Command::Ambience(frame) => {
                    ambience = Some(frame);
                    if let Some(rate) = rate {
                        mixer.update_ambience(frame, rate);
                    }
                }
                Command::Listener(view) => {
                    if mixer.update_listener(view) {
                        listener = view;
                    }
                }
                Command::Levels(new_levels) => {
                    levels = new_levels;
                    apply_levels(&mut mixer, levels, duck);
                }
                Command::Contact {
                    sound,
                    position,
                    surface,
                    wetness,
                } => {
                    let Some(rate) = rate else {
                        continue;
                    };
                    next_seed = next_seed.wrapping_add(0x9e37_79b9);
                    if let Ok(voice) = bank.start(
                        surface,
                        sound.action,
                        sound.intensity,
                        wetness,
                        next_seed,
                        rate,
                    ) {
                        let priority = if sound.source == ContactSource::Landing {
                            8
                        } else {
                            4
                        };
                        if mixer.play(voice, position, FOOTSTEP_DISTANCE_M, Bus::Effects, priority)
                        {
                            match sound.source {
                                ContactSource::Left => left_steps += 1,
                                ContactSource::Right => right_steps += 1,
                                ContactSource::Landing => {}
                            }
                        }
                    }
                }
                Command::Duck(factor) => {
                    duck = factor;
                    apply_levels(&mut mixer, levels, duck);
                }
                Command::Weapon { cue, position } => {
                    let Some(rate) = rate else {
                        continue;
                    };
                    next_seed = next_seed.wrapping_add(0x9e37_79b9);
                    if let Some(sound) = WeaponSound::start(cue, next_seed, rate) {
                        let (range, priority) = weapon_reach(cue);
                        mixer.play_weapon(sound, position, range, priority);
                    }
                }
            }
        }
        let newest_engines = engine_receive.try_iter().take(MAX_ENGINE_PENDING).last();
        let now = Instant::now();
        let stale = latest_engines
            .as_ref()
            .is_some_and(|frame| now.saturating_duration_since(frame.observed) >= ENGINE_STALE);
        let new_frame = newest_engines
            .filter(|frame| now.saturating_duration_since(frame.observed) < ENGINE_STALE);
        let update = new_frame.is_some() || stale || device_changed;
        if now.saturating_duration_since(last_trace) >= Duration::from_secs(1)
            && let Some((callback_frames, audible_frames)) = output.observed_frames()
        {
            let engines = latest_engines
                .as_ref()
                .map_or(&[][..], EngineBatch::sources);
            tracing::info!(
                ?rate,
                callback_frames,
                audible_frames,
                menu_clicks,
                chat_messages,
                left_steps,
                right_steps,
                engines = engines.len(),
                first_id = engines.first().map(|source| source.id),
                rpm = engines.first().map(|source| source.rpm),
                load = engines.first().map(|source| source.load),
                "Audio device and authoritative engines"
            );
            last_trace = now;
        }
        if stale {
            latest_engines = None;
        }
        if new_frame.is_some() {
            latest_engines = new_frame;
        }
        let pause = if let Some(rate) = rate {
            if update {
                let engines = latest_engines
                    .as_ref()
                    .map_or(&[][..], EngineBatch::sources);
                mixer.update_engines(engines, rate);
            }
            let target = if rate > 96_000 { 6 } else { 3 };
            for _ in output.queued_blocks()..target {
                match output.try_send_with(|block| mixer.render(block)) {
                    Submit::Queued => {}
                    Submit::Full | Submit::Silent => break,
                }
            }
            let micros = BLOCK_FRAMES as u64 * 500_000 / u64::from(rate);
            Duration::from_micros(micros.max(300))
        } else {
            Duration::from_millis(25)
        };
        match receive.recv_timeout(pause) {
            Ok(command) => waiting = Some(command),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}
