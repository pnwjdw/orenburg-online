//! Authoritative speech rules and tick-based rate limiting, independent of presentation.

use bevy_app::{App, Plugin};
use bevy_ecs::{component::Component, resource::Resource};
use oren_shared::{ChatKind, ClientMessage, MAX_MESSAGE_CHARACTERS, Validate};
use serde::{Deserialize, Serialize};

const KINDS: [ChatKind; 7] = [
    ChatKind::Speech,
    ChatKind::Shout,
    ChatKind::Whisper,
    ChatKind::Action,
    ChatKind::Description,
    ChatKind::Attempt,
    ChatKind::OutOfCharacter,
];

/// Invalid definitions or rejected speech never modify the live chat rules.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConversationError {
    /// A definition, template or interval is invalid.
    #[error("Определение чата: {0}")]
    Definition(String),
    /// Empty or overlong content after stripping control characters.
    #[error("Некорректная длина сообщения")]
    InvalidMessage,
    /// Sender identity does not satisfy the shared protocol contract.
    #[error("Некорректное имя отправителя")]
    InvalidSender,
    /// An attempt needs an authoritative random roll; other kinds must not consume one.
    #[error("Некорректный результат попытки")]
    InvalidRoll,
    /// A rate limiter must never be stepped backwards.
    #[error("Счётчик времени чата пошёл назад")]
    ClockRegression,
}

/// One RP channel's semantic formatting and hearing radius.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelDefinition {
    /// One of the seven player message categories, never System.
    pub kind: ChatKind,
    /// Authoritative hearing radius in metres, greater than zero through 500.
    pub radius: f32,
    /// Russian template with name/text and, only for Attempt, result.
    pub format: String,
    /// Whether acceptance requests a synchronized speech gesture.
    pub gesture: bool,
}

/// Duration of a speech gesture measured only in authoritative ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeechTiming {
    /// Minimum length, one through 600 ticks.
    pub minimum_ticks: u32,
    /// Maximum length, at least the minimum and at most 1800 ticks.
    pub maximum_ticks: u32,
    /// Ticks per Unicode scalar, one through 60.
    pub ticks_per_character: u32,
}

/// Per-player token-bucket policy shared by text and commands on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RatePolicy {
    /// Maximum immediate burst, one through 32 requests.
    pub burst: u16,
    /// Ticks required to earn one token, one through 3600.
    pub refill_ticks: u32,
    /// Minimum interval between unsolicited spam notices, one through 3600 ticks.
    pub warning_interval_ticks: u32,
}

impl RatePolicy {
    /// Check all divisors and bounds before creating or retuning a limiter.
    pub fn validate(&self) -> Result<(), ConversationError> {
        if !(1..=32).contains(&self.burst)
            || !(1..=3600).contains(&self.refill_ticks)
            || !(1..=3600).contains(&self.warning_interval_ticks)
        {
            return Err(ConversationError::Definition("ограничение частоты".into()));
        }
        Ok(())
    }
}

/// Versioned editable conversation data, validated as a complete set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationDefinition {
    /// Current schema version, one.
    pub version: u16,
    /// Exactly one definition for every player message kind.
    pub channels: Vec<ChannelDefinition>,
    /// Speech gesture timing.
    pub speech: SpeechTiming,
    /// Server token-bucket policy.
    pub rate: RatePolicy,
    /// Russian successful /try result.
    pub try_success: String,
    /// Russian unsuccessful /try result.
    pub try_failure: String,
    /// Localized rejection of empty/overlong body text.
    pub invalid_message: String,
    /// Localized spam notice with a seconds placeholder.
    pub spam_warning: String,
}

/// Immutable validated rules; a replacement is constructed before a running plugin is changed.
#[derive(Debug, Clone, PartialEq, Resource)]
pub struct ConversationRules {
    definition: ConversationDefinition,
}

/// A formatted line ready for the simulation to attach position, identity, time and recipients.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedSpeech {
    /// Validated category.
    pub kind: ChatKind,
    /// Literal rendered body, including any user color markers.
    pub text: String,
    /// Hearing radius in metres; client rendering does not decide recipient authority.
    pub radius: f32,
    /// Duration requested for a speech gesture, or None for nonverbal RP.
    pub gesture_ticks: Option<u32>,
}

impl ConversationRules {
    /// Load and validate bounded RON definitions.
    pub fn from_ron(text: &str) -> Result<Self, ConversationError> {
        if text.len() > 1024 * 1024 {
            return Err(ConversationError::Definition("файл больше 1 МиБ".into()));
        }
        let definition = ron::from_str(text)
            .map_err(|error| ConversationError::Definition(error.to_string()))?;
        Self::new(definition)
    }

    /// Defaults come from the same editable file shipped with the game.
    pub fn bundled() -> Result<Self, ConversationError> {
        Self::from_ron(include_str!("../../../../data/chat.ron"))
    }

    /// Reject missing channels, invalid ranges and unknown template fields before activation.
    pub fn new(definition: ConversationDefinition) -> Result<Self, ConversationError> {
        definition.rate.validate()?;
        let timing = definition.speech;
        if definition.version != 1
            || definition.channels.len() != KINDS.len()
            || !(1..=600).contains(&timing.minimum_ticks)
            || !(timing.minimum_ticks..=1800).contains(&timing.maximum_ticks)
            || !(1..=60).contains(&timing.ticks_per_character)
        {
            return Err(ConversationError::Definition(
                "версия, каналы или длительность речи".into(),
            ));
        }
        for text in [
            &definition.try_success,
            &definition.try_failure,
            &definition.invalid_message,
        ] {
            validate_plain(text)?;
        }
        let max_name = "n".repeat(32);
        let max_text = "t".repeat(MAX_MESSAGE_CHARACTERS);
        let max_result = "r".repeat(
            definition
                .try_success
                .chars()
                .count()
                .max(definition.try_failure.chars().count()),
        );
        for kind in KINDS {
            let channels: Vec<_> = definition
                .channels
                .iter()
                .filter(|channel| channel.kind == kind)
                .collect();
            if channels.len() != 1 {
                return Err(ConversationError::Definition(
                    "отсутствует или повторяется канал".into(),
                ));
            }
            let channel = channels[0];
            if !channel.radius.is_finite() || !(0.01..=500.0).contains(&channel.radius) {
                return Err(ConversationError::Definition("радиус слышимости".into()));
            }
            let fields = if kind == ChatKind::Attempt {
                &["name", "text", "result"][..]
            } else {
                &["name", "text"][..]
            };
            validate_template(&channel.format, fields)?;
            if !fields
                .iter()
                .all(|field| channel.format.contains(&format!("{{{field}}}")))
            {
                return Err(ConversationError::Definition(
                    "обязательное поле шаблона".into(),
                ));
            }
            let expanded = render(
                &channel.format,
                &[
                    ("name", &max_name),
                    ("text", &max_text),
                    ("result", &max_result),
                ],
            );
            if expanded.chars().count() > oren_shared::MAX_SERVER_TEXT_CHARACTERS {
                return Err(ConversationError::Definition(
                    "развёрнутый шаблон превышает предел протокола".into(),
                ));
            }
        }
        validate_template(&definition.spam_warning, &["seconds"])?;
        if !definition.spam_warning.contains("{seconds}") {
            return Err(ConversationError::Definition("поле seconds".into()));
        }
        Ok(Self { definition })
    }

    /// Read-only data for diagnostics, serialization and future content editors.
    pub fn definition(&self) -> &ConversationDefinition {
        &self.definition
    }

    /// Validate a sender/body and render templates in one pass. User text is never reparsed.
    /// Only Attempt accepts a random value; the caller advances its seeded RNG after rate checks.
    pub fn prepare(
        &self,
        kind: ChatKind,
        name: &str,
        text: &str,
        roll: Option<u64>,
    ) -> Result<PreparedSpeech, ConversationError> {
        if name.len() > 128 {
            return Err(ConversationError::InvalidSender);
        }
        if text.len() > oren_shared::MAX_PACKET_BYTES {
            return Err(ConversationError::InvalidMessage);
        }
        ClientMessage::Hello { name: name.into() }
            .validate()
            .map_err(|_| ConversationError::InvalidSender)?;
        let text: String = text
            .chars()
            .filter(|character| !character.is_control())
            .take(MAX_MESSAGE_CHARACTERS + 1)
            .collect();
        let count = text.chars().count();
        if text.trim().is_empty() || count > MAX_MESSAGE_CHARACTERS {
            return Err(ConversationError::InvalidMessage);
        }
        if (kind == ChatKind::Attempt) != roll.is_some() {
            return Err(ConversationError::InvalidRoll);
        }
        let channel = self
            .definition
            .channels
            .iter()
            .find(|channel| channel.kind == kind)
            .ok_or_else(|| ConversationError::Definition("неподдерживаемый канал".into()))?;
        let result = match roll {
            Some(value) if value & 1 == 0 => &self.definition.try_success,
            _ => &self.definition.try_failure,
        };
        let formatted = render(
            &channel.format,
            &[("name", name), ("text", &text), ("result", result)],
        );
        let duration = (u32::try_from(count).map_err(|_| ConversationError::InvalidMessage)?
            * self.definition.speech.ticks_per_character)
            .clamp(
                self.definition.speech.minimum_ticks,
                self.definition.speech.maximum_ticks,
            );
        Ok(PreparedSpeech {
            kind,
            text: formatted,
            radius: channel.radius,
            gesture_ticks: channel.gesture.then_some(duration),
        })
    }

    /// Format a localized notice from an authoritative retry interval.
    pub fn spam_notice(&self, retry_ticks: u32) -> String {
        let seconds = retry_ticks
            .div_ceil(oren_shared::SIMULATION_HZ)
            .max(1)
            .to_string();
        render(&self.definition.spam_warning, &[("seconds", &seconds)])
    }
}

fn validate_plain(text: &str) -> Result<(), ConversationError> {
    if text.trim().is_empty() || text.chars().count() > 512 || text.chars().any(char::is_control) {
        return Err(ConversationError::Definition(
            "длина или управляющие символы строки".into(),
        ));
    }
    Ok(())
}

fn validate_template(text: &str, allowed: &[&str]) -> Result<(), ConversationError> {
    validate_plain(text)?;
    let mut tail = text;
    while let Some(start) = tail.find('{') {
        if tail[..start].contains('}') {
            return Err(ConversationError::Definition(
                "лишняя скобка шаблона".into(),
            ));
        }
        let after = &tail[start + 1..];
        let end = after
            .find('}')
            .ok_or_else(|| ConversationError::Definition("незакрытое поле шаблона".into()))?;
        let field = &after[..end];
        if !allowed.contains(&field)
            && !(field.len() == 6 && field.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            return Err(ConversationError::Definition(
                "неизвестное поле шаблона".into(),
            ));
        }
        tail = &after[end + 1..];
    }
    if tail.contains('}') {
        return Err(ConversationError::Definition(
            "лишняя скобка шаблона".into(),
        ));
    }
    Ok(())
}

fn render(template: &str, values: &[(&str, &str)]) -> String {
    let mut result = String::new();
    let mut tail = template;
    while let Some(start) = tail.find('{') {
        result.push_str(&tail[..start]);
        let after = &tail[start + 1..];
        let Some(end) = after.find('}') else {
            result.push_str(&tail[start..]);
            return result;
        };
        let field = &after[..end];
        if let Some((_, value)) = values.iter().find(|(name, _)| *name == field) {
            result.push_str(value);
        } else {
            result.push_str(&tail[start..start + end + 2]);
        }
        tail = &after[end + 1..];
    }
    result.push_str(tail);
    result
}

/// Test a listener against an authoritative radius without f32 overflow or client-side authority.
pub fn within_hearing(origin: [f32; 3], listener: [f32; 3], radius: f32) -> bool {
    if !radius.is_finite()
        || radius < 0.0
        || origin
            .into_iter()
            .chain(listener)
            .any(|value| !value.is_finite())
    {
        return false;
    }
    origin
        .into_iter()
        .zip(listener)
        .map(|(a, b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum::<f64>()
        <= f64::from(radius).powi(2)
}

/// Result of one authoritative rate-limit attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateDecision {
    /// Whether the caller may execute this chat/command request.
    pub accepted: bool,
    /// Whether to emit one unsolicited spam notice; RPC errors still need individual replies.
    pub notify: bool,
    /// Ticks until the next token; zero when accepted.
    pub retry_ticks: u32,
}

/// Bounded per-player state; no wall clock, client timestamps or unbounded history.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct ChatRateLimiter {
    policy: RatePolicy,
    tokens: u16,
    remainder: u32,
    last_tick: u64,
    last_notice: Option<u64>,
}

impl ChatRateLimiter {
    /// Start a connection with a validated full burst at its authoritative tick.
    pub fn new(policy: RatePolicy, tick: u64) -> Result<Self, ConversationError> {
        policy.validate()?;
        Ok(Self {
            tokens: policy.burst,
            policy,
            remainder: 0,
            last_tick: tick,
            last_notice: None,
        })
    }

    fn refill(&mut self, tick: u64) -> Result<(), ConversationError> {
        let elapsed = tick
            .checked_sub(self.last_tick)
            .ok_or(ConversationError::ClockRegression)?;
        let progress = u128::from(elapsed) + u128::from(self.remainder);
        let earned = progress / u128::from(self.policy.refill_ticks);
        if earned >= u128::from(self.policy.burst - self.tokens) {
            self.tokens = self.policy.burst;
            self.remainder = 0;
        } else {
            self.tokens += u16::try_from(earned)
                .map_err(|_| ConversationError::Definition("лимит счётчика".into()))?;
            self.remainder = u32::try_from(progress % u128::from(self.policy.refill_ticks))
                .map_err(|_| ConversationError::Definition("остаток счётчика".into()))?;
        }
        self.last_tick = tick;
        Ok(())
    }

    /// Accept/spend one token, or return a bounded retry and notice decision.
    pub fn try_accept(&mut self, tick: u64) -> Result<RateDecision, ConversationError> {
        self.refill(tick)?;
        if self.tokens > 0 {
            self.tokens -= 1;
            return Ok(RateDecision {
                accepted: true,
                notify: false,
                retry_ticks: 0,
            });
        }
        let notify = self.last_notice.is_none_or(|last| {
            tick.saturating_sub(last) >= u64::from(self.policy.warning_interval_ticks)
        });
        if notify {
            self.last_notice = Some(tick);
        }
        Ok(RateDecision {
            accepted: false,
            notify,
            retry_ticks: self.policy.refill_ticks - self.remainder,
        })
    }

    /// Atomically change valid definitions, preserving tokens and fractional refill progress.
    pub fn reconfigure(&mut self, policy: RatePolicy, tick: u64) -> Result<(), ConversationError> {
        policy.validate()?;
        let mut next = self.clone();
        next.refill(tick)?;
        next.tokens = next.tokens.min(policy.burst);
        next.remainder = u32::try_from(
            u64::from(next.remainder) * u64::from(policy.refill_ticks)
                / u64::from(next.policy.refill_ticks),
        )
        .map_err(|_| ConversationError::Definition("остаток новых настроек".into()))?;
        next.policy = policy;
        *self = next;
        Ok(())
    }
}

/// Install only validated immutable rules into a headless ECS application.
pub struct ConversationPlugin {
    rules: ConversationRules,
}
impl ConversationPlugin {
    /// Handlers and recipients remain owned by the authoritative simulation.
    pub fn new(rules: ConversationRules) -> Self {
        Self { rules }
    }
}
impl Plugin for ConversationPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.rules.clone());
    }
}
