//! Authoritative switches of the exterior lamps and the horn. They belong to
//! the car, not to the driver: hazard lights keep blinking after the driver
//! leaves, and a turn signal cancels itself once the wheel returns.
use oren_shared::{HeadlightBeam, VehicleCabin, VehicleInput, VehicleLights, WiperMode};

/// Steering past this in the signal's direction arms the self-cancel.
const ARM_STEER: f32 = 0.35;
/// The armed signal cancels when the wheel is back within this.
const CENTRE_STEER: f32 = 0.1;
/// One press of the horn sounds this many fixed steps (0.6 s at 60 Hz).
const HORN_TICKS: u64 = 36;
/// One press of the washer sprays this many steps (1.5 s).
const WASHER_TICKS: u64 = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Lamps {
    beam: Option<HeadlightBeam>,
    signal: Option<Side>,
    hazard: bool,
    armed: bool,
    horn_until: u64,
    wipers: Option<WiperMode>,
    washer_until: u64,
    window_down: bool,
    interior: bool,
}

impl Lamps {
    fn beam(&self) -> HeadlightBeam {
        self.beam.unwrap_or(HeadlightBeam::Off)
    }

    /// Take the switch positions of a saved car (the pedals and horn are
    /// not switches and start released).
    pub(super) fn restore(lights: VehicleLights) -> Self {
        Self {
            beam: Some(lights.beam()),
            signal: if lights.left() {
                Some(Side::Left)
            } else if lights.right() {
                Some(Side::Right)
            } else {
                None
            },
            hazard: lights.hazard(),
            armed: false,
            horn_until: 0,
            wipers: None,
            washer_until: 0,
            window_down: false,
            interior: false,
        }
    }

    /// Take the cabin switches of a saved car.
    pub(super) fn restore_cabin(&mut self, cabin: VehicleCabin) {
        self.wipers = Some(cabin.wipers());
        self.window_down = cabin.window_down();
        self.interior = cabin.interior();
    }

    /// `P`: off → intermittent → slow → fast → off.
    pub(super) fn cycle_wipers(&mut self) -> &'static str {
        let mode = self.wipers.unwrap_or(WiperMode::Off).next();
        self.wipers = Some(mode);
        match mode {
            WiperMode::Off => "Дворники выключены",
            WiperMode::Intermittent => "Дворники: прерывистый режим",
            WiperMode::Slow => "Дворники: медленно",
            WiperMode::Fast => "Дворники: быстро",
        }
    }

    /// `Shift+P`: spray and sweep.
    pub(super) fn wash(&mut self, tick: u64) -> &'static str {
        self.washer_until = tick + WASHER_TICKS;
        "Омыватель"
    }

    /// `Z`.
    pub(super) fn window(&mut self) -> &'static str {
        self.window_down = !self.window_down;
        if self.window_down {
            "Стекло опущено"
        } else {
            "Стекло поднято"
        }
    }

    /// `I`.
    pub(super) fn interior(&mut self) -> &'static str {
        self.interior = !self.interior;
        if self.interior {
            "Свет в салоне включён"
        } else {
            "Свет в салоне выключен"
        }
    }

    /// Snapshot of the cabin controls.
    pub(super) fn cabin(&self, tick: u64) -> VehicleCabin {
        VehicleCabin::default()
            .with_wipers(self.wipers.unwrap_or(WiperMode::Off))
            .with_washer(tick < self.washer_until)
            .with_window_down(self.window_down)
            .with_interior(self.interior)
    }

    /// `L`: off → low → high → off.
    pub(super) fn cycle_beam(&mut self) -> &'static str {
        let beam = self.beam().next();
        self.beam = Some(beam);
        match beam {
            HeadlightBeam::Off => "Фары выключены",
            HeadlightBeam::Low => "Ближний свет",
            HeadlightBeam::High => "Дальний свет",
        }
    }

    /// `Q` / `E`: the same side again switches the signal off.
    pub(super) fn signal(&mut self, side: Side) -> &'static str {
        self.armed = false;
        if self.signal == Some(side) {
            self.signal = None;
            return "Поворотник выключен";
        }
        self.signal = Some(side);
        match side {
            Side::Left => "Левый поворотник",
            Side::Right => "Правый поворотник",
        }
    }

    /// `X`.
    pub(super) fn hazard(&mut self) -> &'static str {
        self.hazard = !self.hazard;
        if self.hazard {
            "Аварийная сигнализация включена"
        } else {
            "Аварийная сигнализация выключена"
        }
    }

    /// `H`: one honk from this tick.
    pub(super) fn honk(&mut self, tick: u64) {
        self.horn_until = tick + HORN_TICKS;
    }

    /// Follow the steering wheel: turning in the signal's direction arms the
    /// signal, and the wheel coming back cancels it. Positive is right.
    pub(super) fn steer(&mut self, steering: f32) {
        let Some(side) = self.signal else {
            return;
        };
        let toward = match side {
            Side::Left => -steering,
            Side::Right => steering,
        };
        if toward > ARM_STEER {
            self.armed = true;
        } else if self.armed && steering.abs() < CENTRE_STEER {
            self.signal = None;
            self.armed = false;
        }
    }

    /// Snapshot of the lamps. Stop and reversing lamps follow the driver's
    /// pedals and gear while someone drives.
    pub(super) fn snapshot(&self, driver: Option<(VehicleInput, i8)>, tick: u64) -> VehicleLights {
        let (brake, reverse) = driver.map_or((false, false), |(input, gear)| {
            (gear >= 0 && input.brake > 0.05, gear < 0)
        });
        VehicleLights::default()
            .with_beam(self.beam())
            .with_left(self.signal == Some(Side::Left))
            .with_right(self.signal == Some(Side::Right))
            .with_hazard(self.hazard)
            .with_brake(brake)
            .with_reverse(reverse)
            .with_horn(tick < self.horn_until)
    }
}
