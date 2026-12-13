//! Presentation of authoritative weapon events: the HUD (crosshair, ammunition,
//! hit marker), the recoil kick on the camera, tracers, muzzle flashes, impact
//! puffs, decals and training dummies. Nothing here decides a shot or a hit.
use oren_shared::{DummyState, HitZone, NetId, WeaponEvent, WeaponState};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(crate) mod held;
pub(crate) mod hud;
pub(crate) mod scene;

/// Transient events kept for the scene at most.
const MAX_TRANSIENT: usize = 256;
/// Quiet time after the last kick before the camera starts returning.
const RETURN_DELAY: Duration = Duration::from_millis(110);
/// Return speed of the camera after a burst, degrees per second.
const RETURN_DEGREES_PER_SECOND: f32 = 14.0;
/// Share of the kick that returns after firing stops (§9).
const RETURN_FRACTION: f32 = 0.6;
/// Crosshair bloom decay, degrees per second.
const BLOOM_DECAY: f32 = 5.0;
/// Hit marker lifetime.
pub(crate) const MARKER_LIFETIME: Duration = Duration::from_millis(260);

/// Over-the-shoulder offset of the follow camera's focus while armed, in the
/// view frame (right, up): the crosshair clears the character's head.
pub(crate) const SHOULDER_OFFSET: [f32; 2] = [0.6, 0.3];

/// Focus point of the follow camera: shifted to the right shoulder when armed.
pub(crate) fn shoulder_focus(
    focus: bevy::math::Vec3,
    view_yaw: f32,
    armed: bool,
) -> bevy::math::Vec3 {
    use bevy::math::{Quat, Vec3};
    if !armed || !view_yaw.is_finite() {
        return focus;
    }
    focus + Quat::from_rotation_y(view_yaw) * Vec3::new(SHOULDER_OFFSET[0], SHOULDER_OFFSET[1], 0.0)
}

/// Accumulated camera recoil: what the client still has to apply to the view
/// and the share that returns once the burst ends.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct RecoilView {
    pending: [f32; 2],
    returnable: [f32; 2],
    last_kick: Option<Instant>,
}

impl RecoilView {
    /// Register an authoritative kick, degrees (pitch up, yaw right).
    pub(crate) fn kick(&mut self, kick: [f32; 2], now: Instant) {
        if !(kick[0].is_finite() && kick[1].is_finite()) {
            return;
        }
        for axis in 0..2 {
            self.pending[axis] += kick[axis];
            self.returnable[axis] += kick[axis] * RETURN_FRACTION;
        }
        self.last_kick = Some(now);
    }

    /// View change for this frame in radians (pitch up, yaw right).
    pub(crate) fn take(&mut self, now: Instant, dt: f32) -> [f32; 2] {
        let mut delta = std::mem::take(&mut self.pending);
        let quiet = self
            .last_kick
            .is_none_or(|last| now.saturating_duration_since(last) >= RETURN_DELAY);
        let length = self.returnable[0].hypot(self.returnable[1]);
        if quiet && length > 1e-5 && dt.is_finite() && dt > 0.0 {
            let step = (RETURN_DEGREES_PER_SECOND * dt.min(0.25)).min(length);
            let scale = step / length;
            for axis in 0..2 {
                let back = self.returnable[axis] * scale;
                delta[axis] -= back;
                self.returnable[axis] -= back;
            }
        }
        [delta[0].to_radians(), delta[1].to_radians()]
    }
}

/// Local hit confirmation for the HUD.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HitMarker {
    pub(crate) at: Instant,
    pub(crate) fatal: bool,
    pub(crate) head: bool,
}

/// Reload progress of the local weapon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ReloadTimer {
    pub(crate) started: Instant,
    pub(crate) duration: Duration,
}

/// Audible weapon moments kept for the mixer at most.
const MAX_SOUNDS: usize = 64;

/// A sound cue for the audio pipe. `position` is `None` for the local
/// character's own mechanical sounds, played at the listener.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SoundCue {
    pub(crate) cue: oren_audio::WeaponCue,
    pub(crate) position: Option<[f32; 3]>,
    /// Extra delay after the event, seconds (mechanics after a shot).
    pub(crate) delay: f32,
    /// Shot ray (unit direction, muzzle speed m/s) for the near-miss whiz.
    pub(crate) ray: Option<([f32; 3], f32)>,
    /// Fired by the local character.
    pub(crate) own: bool,
}

impl SoundCue {
    /// A cue at a point (or at the listener when `None`), right away.
    pub(crate) fn at(cue: oren_audio::WeaponCue, position: Option<[f32; 3]>) -> Self {
        Self {
            cue,
            position,
            delay: 0.0,
            ray: None,
            own: false,
        }
    }
}

/// Muzzle speed of a weapon class, m/s (§9), for presentation timing only.
pub(crate) fn muzzle_speed(weapon: &str) -> f32 {
    match weapon {
        "pistol" => 350.0,
        "heavy_pistol" => 420.0,
        "compact" => 400.0,
        "shotgun" => 380.0,
        "rifle" => 715.0,
        "scoped" => 830.0,
        _ => 0.0,
    }
}

/// Sound family of a weapon shot.
pub(crate) fn shot_cue(weapon: &str) -> oren_audio::WeaponCue {
    use oren_audio::WeaponCue;
    match weapon {
        "pistol" => WeaponCue::Pistol,
        "heavy_pistol" => WeaponCue::HeavyPistol,
        "compact" => WeaponCue::Compact,
        "shotgun" => WeaponCue::Shotgun,
        "rifle" => WeaponCue::Rifle,
        "scoped" => WeaponCue::Scoped,
        _ => WeaponCue::Punch,
    }
}

/// Sound family of a surface response.
pub(crate) fn impact_cue(effect: oren_shared::ImpactEffect) -> oren_audio::WeaponCue {
    use oren_audio::WeaponCue;
    use oren_shared::ImpactEffect;
    match effect {
        ImpactEffect::Dust | ImpactEffect::BrickDust => WeaponCue::ImpactHard,
        ImpactEffect::Sparks => WeaponCue::ImpactMetal,
        ImpactEffect::Splinters | ImpactEffect::Shards => WeaponCue::ImpactWood,
        ImpactEffect::Cracks => WeaponCue::ImpactGlass,
        ImpactEffect::Soil | ImpactEffect::Snow => WeaponCue::ImpactSoft,
        ImpactEffect::Splash => WeaponCue::ImpactWater,
        ImpactEffect::Flesh => WeaponCue::ImpactFlesh,
    }
}

/// Everything the presentation knows about weapons, fed only by server events.
#[derive(Debug, Default)]
pub(crate) struct WeaponFeed {
    pub(crate) sounds: VecDeque<SoundCue>,
    /// Where the local character's last bullet landed, and when.
    pub(crate) last_impact: Option<([f32; 3], Instant)>,
    /// That point on screen this frame (logical pixels), when in view.
    pub(crate) impact_screen: Option<[f32; 2]>,
    pub(crate) state: Option<WeaponState>,
    pub(crate) dummies: Vec<DummyState>,
    pub(crate) dummies_revision: u64,
    pub(crate) transient: VecDeque<WeaponEvent>,
    pub(crate) recoil: RecoilView,
    pub(crate) bloom: f32,
    bloom_at: Option<Instant>,
    pub(crate) marker: Option<HitMarker>,
    pub(crate) empty_click: Option<Instant>,
    pub(crate) reload: Option<ReloadTimer>,
    pub(crate) shots_seen: u64,
    pub(crate) hits_seen: u64,
}

impl WeaponFeed {
    /// Admit one validated event. `local` is the character the client controls.
    pub(crate) fn receive(&mut self, local: Option<NetId>, event: WeaponEvent, now: Instant) {
        let mine = |id: NetId| local == Some(id);
        let current = self.state.as_ref().map(|state| state.weapon.clone());
        for cue in sounds_of(&event, local, current.as_deref()) {
            self.push_sound(cue);
        }
        match &event {
            WeaponEvent::State(state) => {
                if mine(state.character) {
                    if !state.reloading {
                        self.reload = None;
                    }
                    self.state = Some(state.clone());
                }
                return;
            }
            WeaponEvent::Shot(shot) => {
                self.shots_seen += 1;
                if mine(shot.character) {
                    self.recoil.kick(shot.kick, now);
                    self.bloom = shot.spread;
                    self.bloom_at = Some(now);
                }
            }
            WeaponEvent::Hit(hit) => {
                self.hits_seen += 1;
                if mine(hit.character) {
                    self.marker = Some(HitMarker {
                        at: now,
                        fatal: hit.fatal,
                        head: hit.zone == HitZone::Head,
                    });
                }
            }
            WeaponEvent::Impact(impact) => {
                if mine(impact.character) {
                    self.last_impact = Some((impact.point, now));
                }
            }
            WeaponEvent::Empty { character } => {
                if mine(*character) {
                    self.empty_click = Some(now);
                }
                return;
            }
            WeaponEvent::ReloadStarted {
                character, ticks, ..
            } => {
                if mine(*character) {
                    self.reload = Some(ReloadTimer {
                        started: now,
                        duration: Duration::from_secs_f32(
                            f32::from(u16::try_from(*ticks).unwrap_or(u16::MAX)) / 60.0,
                        ),
                    });
                }
                return;
            }
            WeaponEvent::Dummies(list) => {
                self.dummies.clone_from(list);
                self.dummies_revision += 1;
                return;
            }
        }
        if self.transient.len() == MAX_TRANSIENT {
            self.transient.pop_front();
        }
        self.transient.push_back(event);
    }

    /// Queue a presentation-made sound, such as a casing landing.
    pub(crate) fn push_sound(&mut self, cue: SoundCue) {
        if self.sounds.len() == MAX_SOUNDS {
            self.sounds.pop_front();
        }
        self.sounds.push_back(cue);
    }

    /// Current crosshair bloom in degrees, decaying since the last shot.
    pub(crate) fn bloom_now(&self, now: Instant) -> f32 {
        self.bloom_at.map_or(0.0, |at| {
            (self.bloom - BLOOM_DECAY * now.saturating_duration_since(at).as_secs_f32()).max(0.0)
        })
    }

    /// Reload progress 0..=1 while a reload runs.
    pub(crate) fn reload_progress(&self, now: Instant) -> Option<f32> {
        let timer = self.reload?;
        let elapsed = now.saturating_duration_since(timer.started).as_secs_f32();
        let total = timer.duration.as_secs_f32().max(1e-3);
        (elapsed < total).then_some(elapsed / total)
    }

    /// The local character holds a firearm (not fists).
    pub(crate) fn armed(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| state.weapon != "fists")
    }

    /// Forget everything when the session ends.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Every sound an authoritative event makes. `current` is the local weapon
/// before the event.
pub(crate) fn sounds_of(
    event: &WeaponEvent,
    local: Option<NetId>,
    current: Option<&str>,
) -> Vec<SoundCue> {
    use oren_audio::WeaponCue;
    let mine = |id: NetId| local == Some(id);
    match event {
        WeaponEvent::Shot(shot) => {
            let own = mine(shot.character);
            if shot.weapon == "fists" {
                return vec![SoundCue {
                    own,
                    ..SoundCue::at(WeaponCue::Swing, Some(shot.muzzle))
                }];
            }
            let mut cues = vec![SoundCue {
                ray: Some((shot.direction, muzzle_speed(&shot.weapon))),
                own,
                ..SoundCue::at(shot_cue(&shot.weapon), Some(shot.muzzle))
            }];
            let mechanism = match shot.weapon.as_str() {
                "shotgun" => Some((WeaponCue::Pump, 0.4)),
                "scoped" => Some((WeaponCue::Bolt, 0.6)),
                _ => None,
            };
            if let Some((cue, delay)) = mechanism {
                cues.push(SoundCue {
                    delay,
                    own,
                    ..SoundCue::at(cue, Some(shot.muzzle))
                });
            }
            cues
        }
        WeaponEvent::Impact(impact) => vec![SoundCue::at(
            if impact.ricochet {
                WeaponCue::Ricochet
            } else {
                impact_cue(impact.effect)
            },
            Some(impact.point),
        )],
        WeaponEvent::Hit(hit) if mine(hit.character) => vec![SoundCue::at(
            if hit.zone == HitZone::Head {
                WeaponCue::HeadMarker
            } else {
                WeaponCue::HitMarker
            },
            None,
        )],
        WeaponEvent::Empty { character } if mine(*character) => {
            vec![SoundCue::at(WeaponCue::Empty, None)]
        }
        WeaponEvent::ReloadStarted {
            character, ticks, ..
        } if mine(*character) => {
            if current == Some("shotgun") {
                vec![SoundCue::at(WeaponCue::Reload, None)]
            } else {
                let seconds = f32::from(u16::try_from(*ticks).unwrap_or(u16::MAX)) / 60.0;
                vec![
                    SoundCue::at(WeaponCue::MagOut, None),
                    SoundCue {
                        delay: seconds * 0.65,
                        ..SoundCue::at(WeaponCue::MagIn, None)
                    },
                ]
            }
        }
        WeaponEvent::State(state) if mine(state.character) && current != Some(&state.weapon) => {
            vec![SoundCue::at(WeaponCue::Draw, None)]
        }
        _ => Vec::new(),
    }
}
