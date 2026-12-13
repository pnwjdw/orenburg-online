use crate::catalog::{Catalog, Definition, Reload, Trigger, WeaponClass, ticks};
use std::{collections::BTreeMap, sync::Arc};
use thiserror::Error;

/// One authoritative step's explicit equipment control.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Control<'a> {
    /// Keep the currently selected equipment and action.
    #[default]
    None,
    /// Begin a reload when the magazine can accept ammunition.
    Reload,
    /// Abort any unfinished reload, preserving completed transfers.
    Interrupt,
    /// Select a previously granted catalog entry.
    Select(&'a str),
}

/// Authoritatively sampled trigger and control for one simulation tick.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Input<'a> {
    /// Physical trigger level after joining or collecting remote input.
    pub trigger: bool,
    /// At most one selection or reload control per tick.
    pub control: Control<'a>,
}

/// Current game magazine and loose reserve rounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rounds {
    /// Rounds already available in the magazine.
    pub loaded: u16,
    /// Rounds remaining outside this magazine.
    pub reserve: u16,
}

/// Read-only inventory view for authoritative snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Equipment<'a> {
    /// Stable catalog identity.
    pub id: &'a str,
    /// Selected slot is in use. The other owned slots are stored.
    pub active: bool,
    /// Magazine view when ammunition applies.
    pub rounds: Option<Rounds>,
}

/// Confirmed game-state changes in their deterministic tick order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// An owned item became active.
    Selected(String),
    /// The requested item is not owned.
    SelectionUnavailable,
    /// An available reload was scheduled.
    ReloadStarted {
        /// Ticks until the first committed transfer.
        ticks: u32,
        /// Whether the initial magazine had no rounds.
        was_empty: bool,
    },
    /// One reload transfer committed.
    ReloadTransferred {
        /// Rounds transferred from reserve.
        rounds: u16,
        /// Whether the reload has finished.
        finished: bool,
    },
    /// A pending transfer was interrupted.
    ReloadInterrupted,
    /// The authoritative game clock accepted an attack action.
    Attack(WeaponClass),
    /// New trigger press on an empty magazine.
    Empty,
}

/// A trusted inventory grant was rejected without changing the inventory.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum GrantError {
    /// Catalog does not recognize the equipment identifier.
    #[error("Неизвестное оружие")]
    Unknown,
    /// Ammunition cannot be granted to the unarmed slot.
    #[error("Кулачному бою не нужны патроны")]
    CannotLoad,
    /// The inventory's round count would overflow.
    #[error("Слишком большой запас патронов")]
    Overflow,
}

/// The server should advance the inventory once per contiguous game tick.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("Ожидался следующий такт оружия после {previous}, получено {received}")]
pub struct StepError {
    /// Last accepted clock value.
    pub previous: u64,
    /// Unexpected clock value.
    pub received: u64,
}

struct Slot {
    definition: Arc<Definition>,
    rounds: Option<Rounds>,
}

impl Slot {
    fn new(definition: Arc<Definition>, supply: u16) -> Result<Self, GrantError> {
        let rounds = if let Some(capacity) = definition.magazine_capacity() {
            let loaded = supply.min(capacity);
            Some(Rounds {
                loaded,
                reserve: supply - loaded,
            })
        } else {
            if supply != 0 {
                return Err(GrantError::CannotLoad);
            }
            None
        };
        Ok(Self { definition, rounds })
    }

    fn add_reserve(&mut self, amount: u16) -> Result<(), GrantError> {
        match self.rounds.as_mut() {
            Some(rounds) => {
                let reserve = rounds
                    .reserve
                    .checked_add(amount)
                    .ok_or(GrantError::Overflow)?;
                rounds
                    .loaded
                    .checked_add(reserve)
                    .ok_or(GrantError::Overflow)?;
                rounds.reserve = reserve;
                Ok(())
            }
            None if amount == 0 => Ok(()),
            None => Err(GrantError::CannotLoad),
        }
    }

    fn view(&self, active: bool) -> Equipment<'_> {
        Equipment {
            id: self.definition.id(),
            active,
            rounds: self.rounds,
        }
    }
}

#[derive(Clone, Copy)]
struct ReloadTimer {
    remaining: u32,
    interval_per_round: Option<u32>,
}

/// One player's authoritative inventory and shared action clock.
pub struct Inventory {
    catalog: Arc<Catalog>,
    active: Slot,
    stored: BTreeMap<String, Slot>,
    recovery: u32,
    reload: Option<ReloadTimer>,
    trigger: bool,
    last_tick: Option<u64>,
}

impl Inventory {
    /// Start with the catalog's default unarmed slot.
    pub fn new(catalog: Arc<Catalog>) -> Self {
        Self {
            active: Slot {
                definition: catalog.initial(),
                rounds: None,
            },
            catalog,
            stored: BTreeMap::new(),
            recovery: 0,
            reload: None,
            trigger: false,
            last_tick: None,
        }
    }

    /// Grant equipment through the trusted server path. Repeat grants add reserve only.
    pub fn grant(&mut self, id: &str, supply: u16) -> Result<(), GrantError> {
        if self.active.definition.id() == id {
            return self.active.add_reserve(supply);
        }
        if let Some(slot) = self.stored.get_mut(id) {
            return slot.add_reserve(supply);
        }
        let definition = self.catalog.owned(id).ok_or(GrantError::Unknown)?;
        self.stored
            .insert(id.to_owned(), Slot::new(definition, supply)?);
        Ok(())
    }

    /// The currently active item and any ammunition.
    pub fn active(&self) -> Equipment<'_> {
        self.active.view(true)
    }

    /// A reload is in progress.
    pub fn reloading(&self) -> bool {
        self.reload.is_some()
    }

    /// Stored items with stable ordering.
    pub fn stored(&self) -> impl Iterator<Item = Equipment<'_>> {
        self.stored.values().map(|slot| slot.view(false))
    }

    /// Apply one contiguous server tick. The first tick can be the actor's join tick.
    ///
    /// Equipment switching and explicit interruption precede unfinished transfers.
    /// Due transfers precede the trigger. Recovery cannot be reset by any input.
    pub fn step(&mut self, tick: u64, input: Input<'_>) -> Result<Vec<Event>, StepError> {
        if let Some(previous) = self.last_tick
            && previous.checked_add(1) != Some(tick)
        {
            return Err(StepError {
                previous,
                received: tick,
            });
        }
        self.last_tick = Some(tick);
        self.recovery = self.recovery.saturating_sub(1);
        let prior_trigger = std::mem::replace(&mut self.trigger, input.trigger);
        let pressed = input.trigger && !prior_trigger;
        let mut events = Vec::new();

        match input.control {
            Control::Interrupt => self.interrupt(&mut events),
            Control::Select(id) if id != self.active.definition.id() => {
                if let Some(next) = self.stored.remove(id) {
                    self.interrupt(&mut events);
                    let previous = std::mem::replace(&mut self.active, next);
                    self.stored
                        .insert(previous.definition.id().to_owned(), previous);
                    events.push(Event::Selected(id.to_owned()));
                } else {
                    self.advance_reload(&mut events);
                    events.push(Event::SelectionUnavailable);
                }
            }
            _ => {
                self.advance_reload(&mut events);
                if input.control == Control::Reload {
                    self.start_reload(&mut events);
                } else if input.control == Control::None
                    && (pressed || self.active.definition.trigger == Trigger::Hold && input.trigger)
                {
                    self.attack(pressed, &mut events);
                }
            }
        }
        Ok(events)
    }

    fn interrupt(&mut self, events: &mut Vec<Event>) {
        if self.reload.take().is_some() {
            events.push(Event::ReloadInterrupted);
        }
    }

    fn start_reload(&mut self, events: &mut Vec<Event>) {
        if self.reload.is_some() {
            return;
        }
        let (Some(magazine), Some(rounds)) = (self.active.definition.ammo, self.active.rounds)
        else {
            return;
        };
        if rounds.loaded >= magazine.capacity || rounds.reserve == 0 {
            return;
        }
        let was_empty = rounds.loaded == 0;
        let reload = match magazine.reload {
            Reload::Magazine {
                tactical_ms,
                empty_ms,
            } => ReloadTimer {
                remaining: ticks(if was_empty { empty_ms } else { tactical_ms }),
                interval_per_round: None,
            },
            Reload::Incremental { round_ms } => {
                let interval = ticks(round_ms);
                ReloadTimer {
                    remaining: interval,
                    interval_per_round: Some(interval),
                }
            }
        };
        events.push(Event::ReloadStarted {
            ticks: reload.remaining,
            was_empty,
        });
        self.reload = Some(reload);
    }

    fn advance_reload(&mut self, events: &mut Vec<Event>) {
        let Some(timer) = self.reload.as_mut() else {
            return;
        };
        timer.remaining -= 1;
        if timer.remaining != 0 {
            return;
        }
        let repeat = timer.interval_per_round;
        let (Some(magazine), Some(rounds)) =
            (self.active.definition.ammo, self.active.rounds.as_mut())
        else {
            self.reload = None;
            return;
        };
        let available = (magazine.capacity - rounds.loaded).min(rounds.reserve);
        let quantity = if repeat.is_some() {
            available.min(1)
        } else {
            available
        };
        rounds.loaded += quantity;
        rounds.reserve -= quantity;
        self.reload = repeat
            .filter(|_| rounds.reserve != 0 && rounds.loaded < magazine.capacity)
            .map(|remaining| ReloadTimer {
                remaining,
                interval_per_round: repeat,
            });
        events.push(Event::ReloadTransferred {
            rounds: quantity,
            finished: self.reload.is_none(),
        });
    }

    fn attack(&mut self, pressed: bool, events: &mut Vec<Event>) {
        if self.recovery != 0
            || self
                .reload
                .is_some_and(|timer| timer.interval_per_round.is_none())
        {
            return;
        }
        if let Some(rounds) = self.active.rounds.as_mut() {
            if rounds.loaded == 0 {
                if pressed && self.reload.is_none() {
                    events.push(Event::Empty);
                }
                return;
            }
            rounds.loaded -= 1;
        }
        self.interrupt(events);
        self.recovery = self.active.definition.interval_ticks();
        events.push(Event::Attack(self.active.definition.class()));
    }
}
