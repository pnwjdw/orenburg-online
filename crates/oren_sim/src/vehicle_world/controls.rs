//! Ordered driver input and ignition state consumed on the authoritative fixed step.

use oren_shared::{Validate, VehicleIgnition, VehicleInput};

const INPUT_TIMEOUT_TICKS: u64 = 15;

#[derive(Clone, Copy, Default)]
enum Ignition {
    #[default]
    Empty,
    KeyInserted,
    Running,
}

#[derive(Clone, Default)]
pub(super) struct DriveControls {
    received: Option<(u64, u64, VehicleInput)>,
    ignition: Ignition,
}

impl DriveControls {
    pub(super) fn accept(
        &mut self,
        sequence: u64,
        tick: u64,
        input: VehicleInput,
    ) -> Result<bool, oren_shared::ProtocolError> {
        input.validate()?;
        if self
            .received
            .is_some_and(|(previous, _, _)| sequence <= previous)
        {
            return Ok(false);
        }
        self.received = Some((sequence, tick, input));
        Ok(true)
    }

    pub(super) fn pedals(&self, tick: u64) -> VehicleInput {
        self.received
            .filter(|(_, received, _)| tick.saturating_sub(*received) <= INPUT_TIMEOUT_TICKS)
            .map_or_else(VehicleInput::default, |(_, _, input)| input)
    }

    pub(super) fn ignition(&self) -> VehicleIgnition {
        match self.ignition {
            Ignition::Empty => VehicleIgnition::KeyOut,
            Ignition::KeyInserted => VehicleIgnition::KeyInserted,
            Ignition::Running => VehicleIgnition::Running,
        }
    }

    pub(super) fn running(&self) -> bool {
        matches!(self.ignition, Ignition::Running)
    }

    pub(super) fn key(&mut self) -> Result<(), &'static str> {
        self.ignition = match self.ignition {
            Ignition::Empty => Ignition::KeyInserted,
            Ignition::KeyInserted => Ignition::Empty,
            Ignition::Running => return Err("Сначала заглушите двигатель"),
        };
        Ok(())
    }

    pub(super) fn toggle_engine(&mut self) -> Result<bool, &'static str> {
        self.ignition = match self.ignition {
            Ignition::Empty => return Err("Вставьте ключ зажигания"),
            Ignition::KeyInserted => Ignition::Running,
            Ignition::Running => Ignition::KeyInserted,
        };
        Ok(matches!(self.ignition, Ignition::Running))
    }

    /// A dead engine stops; the key stays in.
    pub(super) fn stall(&mut self) -> bool {
        let was = matches!(self.ignition, Ignition::Running);
        if was {
            self.ignition = Ignition::KeyInserted;
        }
        was
    }

    pub(super) fn release(&mut self) {
        if let Some((_, _, input)) = &mut self.received {
            *input = VehicleInput::default();
        }
    }
}
