//! Client-only chat presentation state; no authority, window or rendering backend.

use crate::sim::CommandCatalog;
use oren_shared::{
    ChatKind, ClientUiEffect, EventTime, GameEvent, Permission, ProtocolError, Validate,
};
use std::{collections::VecDeque, time::Instant};

/// Number of complete visible messages retained independently of gameplay events.
pub const MESSAGE_HISTORY_CAPACITY: usize = 500;
/// Number of submitted editor entries retained locally.
pub const INPUT_HISTORY_CAPACITY: usize = 100;

/// Semantic color category, resolved through presentation data by the renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    /// Authoritative chat category.
    Chat(ChatKind),
    /// Visible command response; success and failure can use separate colors.
    Command(bool),
}

/// One complete server message and its local monotonic arrival time.
#[derive(Clone, Debug)]
pub struct ChatEntry {
    /// Literal validated text, including optional RGB markers.
    pub text: String,
    /// Server time, independent of local arrival time and later clock commands.
    pub time: EventTime,
    /// Semantic channel or response category.
    pub kind: LineKind,
    /// Local monotonic time used only by visual fading.
    pub received: Instant,
}

/// A separate bounded history of messages, not speech gestures or RPC receipts.
#[derive(Clone, Debug, Default)]
pub struct ChatHistory {
    entries: VecDeque<ChatEntry>,
    offset: usize,
}

impl ChatHistory {
    /// Validate an event, recording only visible text or the explicit clear effect.
    /// Invalid events leave both history and scroll position unchanged.
    pub fn apply(&mut self, event: &GameEvent, received: Instant) -> Result<(), ProtocolError> {
        event.validate()?;
        let entry = match event {
            GameEvent::ChatLine {
                kind,
                text,
                metadata,
                ..
            } => Some(ChatEntry {
                text: text.clone(),
                time: metadata.time,
                kind: LineKind::Chat(*kind),
                received,
            }),
            GameEvent::CommandReply {
                success,
                visible: true,
                text,
                time,
                ..
            } => Some(ChatEntry {
                text: text.clone(),
                time: *time,
                kind: LineKind::Command(*success),
                received,
            }),
            GameEvent::UiEffect {
                effect: ClientUiEffect::ClearChat,
            } => {
                self.entries.clear();
                self.offset = 0;
                None
            }
            _ => None,
        };
        if let Some(entry) = entry {
            if self.offset > 0 {
                self.offset = self.offset.saturating_add(1);
            }
            if self.entries.len() == MESSAGE_HISTORY_CAPACITY {
                self.entries.pop_front();
            }
            self.entries.push_back(entry);
            self.offset = self.offset.min(self.entries.len().saturating_sub(1));
        }
        Ok(())
    }

    /// All retained complete messages in chronological order.
    pub fn entries(&self) -> impl DoubleEndedIterator<Item = &ChatEntry> + ExactSizeIterator {
        self.entries.iter()
    }

    /// Page backward without ever leaving an entirely empty page.
    pub fn older(&mut self, page: usize) {
        self.offset = self
            .offset
            .saturating_add(page)
            .min(self.entries.len().saturating_sub(1));
    }

    /// Page toward the newest message; zero offset follows incoming messages.
    pub fn newer(&mut self, page: usize) {
        self.offset = self.offset.saturating_sub(page);
    }

    /// Count of newer messages below the selected page.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Selected chronological page, with at most `count` complete messages.
    pub fn page(&self, count: usize) -> impl DoubleEndedIterator<Item = &ChatEntry> {
        let end = self.entries.len().saturating_sub(self.offset);
        self.entries.range(end.saturating_sub(count)..end)
    }
}

/// A slice of literal text with its current RGB color.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorSpan<'a> {
    /// Text is passed to unformatted rendering APIs.
    pub text: &'a str,
    /// RGB bytes; opacity is applied by the renderer.
    pub color: [u8; 3],
}

/// Split valid `{RRGGBB}` markers; malformed sequences remain literal UTF-8.
pub fn color_spans(text: &str, base: [u8; 3]) -> Vec<ColorSpan<'_>> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let (mut start, mut cursor, mut color) = (0, 0, base);
    while cursor < bytes.len() {
        if bytes[cursor] == b'{' && cursor + 8 <= bytes.len() && bytes[cursor + 7] == b'}' {
            let code = &bytes[cursor + 1..cursor + 7];
            if code.iter().all(u8::is_ascii_hexdigit) {
                if start < cursor {
                    spans.push(ColorSpan {
                        text: &text[start..cursor],
                        color,
                    });
                }
                let digit = |value: u8| {
                    if value.is_ascii_digit() {
                        value - b'0'
                    } else {
                        value.to_ascii_lowercase() - b'a' + 10
                    }
                };
                color = [
                    digit(code[0]) * 16 + digit(code[1]),
                    digit(code[2]) * 16 + digit(code[3]),
                    digit(code[4]) * 16 + digit(code[5]),
                ];
                cursor += 8;
                start = cursor;
                continue;
            }
        }
        cursor += 1;
    }
    if start < text.len() {
        spans.push(ColorSpan {
            text: &text[start..],
            color,
        });
    }
    spans
}

/// Format validated server time as a 24-hour prefix; reject invalid standalone input.
pub fn timestamp(time: EventTime) -> Result<String, ProtocolError> {
    time.validate()?;
    let minutes = (f64::from(time.time_hour) * 60.0).floor() as u32;
    Ok(format!("[{:02}:{:02}]", minutes / 60, minutes % 60))
}

/// Local submitted history with a reversible unsent draft.
#[derive(Clone, Debug, Default)]
pub struct InputHistory {
    entries: VecDeque<String>,
    cursor: Option<usize>,
    draft: String,
}

impl InputHistory {
    /// Remember a sanitized submitted line, merging only consecutive duplicates.
    pub fn remember(&mut self, text: &str) {
        let text: String = text
            .chars()
            .filter(|character| !character.is_control())
            .take(144)
            .collect();
        if !text.trim().is_empty() && self.entries.back() != Some(&text) {
            if self.entries.len() == INPUT_HISTORY_CAPACITY {
                self.entries.pop_front();
            }
            self.entries.push_back(text);
        }
        self.reset_navigation();
    }
    /// Start a fresh navigation session without deleting submitted entries.
    pub fn reset_navigation(&mut self) {
        self.cursor = None;
        self.draft.clear();
    }
    /// Recall an older entry, capturing the draft on the first Up.
    pub fn up(&mut self, current: &str) -> Option<&str> {
        if self.entries.is_empty() {
            return None;
        }
        let cursor = self.cursor.map_or_else(
            || {
                self.draft = current
                    .chars()
                    .filter(|character| !character.is_control())
                    .take(144)
                    .collect();
                self.entries.len() - 1
            },
            |cursor| cursor.saturating_sub(1),
        );
        self.cursor = Some(cursor);
        self.entries.get(cursor).map(String::as_str)
    }
    /// Recall a newer entry, restoring the unsent draft at the end.
    pub fn down(&mut self) -> Option<&str> {
        let cursor = self.cursor?;
        if cursor + 1 < self.entries.len() {
            self.cursor = Some(cursor + 1);
            self.entries.get(cursor + 1).map(String::as_str)
        } else {
            self.cursor = None;
            Some(&self.draft)
        }
    }
    /// Number of retained submitted lines.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// Whether no line has been submitted.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Tab completion state, filtered using the server-assigned connection permission.
#[derive(Clone, Debug, Default)]
pub struct Completion {
    candidates: Vec<String>,
    next: usize,
    last: Option<String>,
    permission: Option<Permission>,
    catalog: Option<CommandCatalog>,
}

impl Completion {
    /// Complete only the command word, cycling matching names and aliases on repeated Tab.
    /// Arguments remain literal; their usage is exposed separately by the catalog.
    pub fn complete(
        &mut self,
        text: &str,
        catalog: &CommandCatalog,
        permission: Permission,
    ) -> Option<String> {
        if !text.starts_with('/') || text.chars().any(char::is_whitespace) {
            return None;
        }
        if self.last.as_deref() != Some(text)
            || self.permission != Some(permission)
            || self.catalog.as_ref() != Some(catalog)
        {
            self.candidates = catalog
                .complete(text, permission)
                .into_iter()
                .map(|name| format!("/{name}"))
                .collect();
            self.next = 0;
            self.permission = Some(permission);
            self.catalog = Some(catalog.clone());
        }
        let value = self.candidates.get(self.next)?.clone();
        self.next = (self.next + 1) % self.candidates.len();
        self.last = Some(value.clone());
        Some(value)
    }
}
