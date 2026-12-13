//! Reliable physical transitions wait for their snapshot without sharing chat history.

use oren_shared::{MotionTransition, NetId, PlayerSnapshot, ProtocolError, Validate};
use std::collections::{BTreeMap, VecDeque};

// Covers both bounded transport/server queues while the following snapshot catches up.
const MAX_PENDING: usize = 1024;
const MAX_ENTITIES: usize = 1024;

#[derive(Default)]
pub(super) struct MotionInbox {
    pending: VecDeque<(NetId, MotionTransition)>,
    seen: BTreeMap<NetId, MotionTransition>,
}

impl MotionInbox {
    pub(super) fn push(
        &mut self,
        entity: NetId,
        transition: MotionTransition,
    ) -> Result<(), ProtocolError> {
        transition.validate()?;
        if let Some(previous) = self.seen.get(&entity) {
            if transition.serial < previous.serial {
                return Ok(());
            }
            if transition.serial == previous.serial {
                return if transition == *previous {
                    Ok(())
                } else {
                    Err(ProtocolError::InvalidInput(
                        "противоречивый повтор движения",
                    ))
                };
            }
            if transition.tick < previous.tick {
                return Err(ProtocolError::InvalidInput(
                    "время события движения убывает",
                ));
            }
        } else if self.seen.len() >= MAX_ENTITIES {
            return Err(ProtocolError::InvalidInput(
                "слишком много источников движения",
            ));
        }
        if self.pending.len() >= MAX_PENDING {
            return Err(ProtocolError::InvalidInput("очередь движения переполнена"));
        }
        self.seen.insert(entity, transition);
        self.pending.push_back((entity, transition));
        Ok(())
    }

    pub(super) fn take_ready(
        &mut self,
        tick: u64,
        players: &[PlayerSnapshot],
    ) -> Vec<(NetId, MotionTransition)> {
        let mut ready = Vec::new();
        let count = self.pending.len();
        for _ in 0..count {
            let Some(event) = self.pending.pop_front() else {
                break;
            };
            if event.1.tick <= tick {
                ready.push(event);
            } else {
                self.pending.push_back(event);
            }
        }
        self.seen.retain(|entity, _| {
            players
                .iter()
                .any(|player| player.identity.entity == *entity)
                || self.pending.iter().any(|(pending, _)| pending == entity)
        });
        ready
    }
}
