//! The server flushes reliable events before its latest complete roster.
//! A spawn and a deletion may both fit between two admitted snapshots.
use super::{Admission, ClientWorld, find_vehicle};
use oren_shared::{NetId, VehicleDamageState, VehicleImpactNote};
use std::collections::{BTreeMap, VecDeque};

// One full reliable backlog, separate from the current roster. A long run
// without a snapshot must never displace a confirmed vehicle's damage.
const MAX_PENDING: usize = oren_sim::MAX_PENDING_EVENTS;
const MAX_IMPACTS: usize = 64;

type Impacts = VecDeque<(NetId, VehicleImpactNote)>;

#[derive(Default)]
pub(super) struct Inbox {
    // The session allocator never recycles IDs. Once a full roster excludes
    // an already observed ID we need no per-vehicle tombstone.
    highest: Option<NetId>,
    pending: BTreeMap<NetId, VehicleDamageState>,
    impacts: Impacts,
}

fn queue_hit(queue: &mut Impacts, id: NetId, hit: VehicleImpactNote) {
    if queue.len() == MAX_IMPACTS {
        queue.pop_front();
    }
    queue.push_back((id, hit));
}

impl ClientWorld {
    pub(super) fn clear_damage(&mut self) {
        self.vehicle_damage.clear();
        self.vehicle_impacts.clear();
        self.damage_inbox = Inbox::default();
    }

    pub(super) fn receive_damage(&mut self, state: VehicleDamageState) -> Admission {
        if self.disconnected.is_some() {
            return Admission::Stale;
        }
        let id = state.vehicle;
        let confirmed = self
            .snapshots
            .latest()
            .is_some_and(|s| find_vehicle(s, id).is_some());
        let (states, hits) = if confirmed {
            (&mut self.vehicle_damage, &mut self.vehicle_impacts)
        } else {
            let inbox = &mut self.damage_inbox;
            if inbox.highest.is_some_and(|high| id <= high) {
                return Admission::Stale;
            }
            if inbox.pending.len() == MAX_PENDING && !inbox.pending.contains_key(&id) {
                // Under exceptional churn retain the newest candidate spawns.
                if inbox
                    .pending
                    .first_key_value()
                    .is_some_and(|(&first, _)| id < first)
                {
                    return Admission::Stale;
                }
                if let Some((removed, _)) = inbox.pending.pop_first() {
                    inbox.impacts.retain(|&(vehicle, _)| vehicle != removed);
                }
            }
            (&mut inbox.pending, &mut inbox.impacts)
        };
        if let Some(previous) = states.get(&id) {
            // The simulation increments this serial with wrapping_add.
            let delta = state.revision.wrapping_sub(previous.revision);
            if delta == 0 || delta > u32::MAX / 2 {
                return Admission::Stale;
            }
        }
        if let Some(hit) = state.impact {
            queue_hit(hits, id, hit);
        }
        states.insert(id, state);
        Admission::Applied
    }

    /// Only call after a complete snapshot passed validation and admission.
    /// Presentation uses the newest roster even when the pose clock lags.
    pub(super) fn reconcile_damage(&mut self) {
        let Some(snapshot) = self.snapshots.latest() else {
            return;
        };
        let present = |id| find_vehicle(snapshot, id).is_some();
        let inbox = &mut self.damage_inbox;
        inbox.highest = inbox
            .highest
            .max(snapshot.vehicles.last().map(|car| car.id))
            .max(inbox.pending.last_key_value().map(|(&id, _)| id));
        self.vehicle_damage.retain(|&id, _| present(id));
        self.vehicle_impacts.retain(|&(id, _)| present(id));
        for (id, damage) in std::mem::take(&mut inbox.pending) {
            if present(id) {
                self.vehicle_damage.insert(id, damage);
            }
        }
        for (id, hit) in inbox.impacts.drain(..) {
            if present(id) {
                queue_hit(&mut self.vehicle_impacts, id, hit);
            }
        }
    }
}
