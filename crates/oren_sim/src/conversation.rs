//! Authoritative sender, audience, seeded attempt result and rate-policy integration.

use super::*;
use oren_chat::sim::conversation::{RateDecision, within_hearing};

pub(crate) fn spend_token(world: &mut World, entity: Entity) -> Result<RateDecision, SimError> {
    let tick = world.resource::<Environment>().tick();
    Ok(world
        .get_mut::<ChatRateLimiter>(entity)
        .ok_or(SimError::Invariant("chat limiter"))?
        .try_accept(tick)?)
}

pub(crate) fn publish(world: &mut World, kind: ChatKind, text: &str) -> Result<(), SimError> {
    // The dispatcher applies the per-player token policy before calling a handler.
    oren_shared::ChatMessage { text: text.into() }.validate()?;
    let entity = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("speech connection"))?;
    let player = world
        .get::<AuthoritativePlayer>(entity)
        .ok_or(SimError::Invariant("speech player"))?;
    let identity = player.snapshot.identity.clone();
    let position = player.snapshot.position;
    let roll = if kind == ChatKind::Attempt {
        Some(world.resource_mut::<Environment>().next_random_u64())
    } else {
        None
    };
    let prepared =
        world
            .resource::<ConversationRules>()
            .prepare(kind, &identity.name, text, roll)?;
    let time = event_time(world);
    let metadata = oren_shared::ChatMetadata {
        time,
        audience: Some(oren_shared::ChatAudience {
            origin: position,
            radius: prepared.radius,
        }),
    };
    // This loopback connection owns the local listener. The metadata and predicate
    // remain available to a future server transport's per-connection fan-out.
    let listener = world
        .get::<AuthoritativePlayer>(entity)
        .ok_or(SimError::Invariant("speech listener"))?
        .snapshot
        .position;
    if within_hearing(position, listener, prepared.radius) {
        emit(
            world,
            ServerMessage::Event(GameEvent::ChatLine {
                sender: Some(identity.player),
                kind: prepared.kind,
                text: prepared.text,
                metadata,
            }),
        );
    }
    if let Some(duration_ticks) = prepared.gesture_ticks {
        emit(
            world,
            ServerMessage::Event(GameEvent::SpeechGesture {
                character: identity.character,
                duration_ticks,
                start_tick: time.tick,
            }),
        );
    }
    Ok(())
}
