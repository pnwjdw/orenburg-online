//! Original in-game business names and markers selected from data/brands.ron.

use dear_imgui_rs::DrawListMut;
use serde::Deserialize;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
};

const MAX_BYTES: u64 = 32 * 1024;
pub(super) const NEUTRAL_MALL: &str = "Торговый центр";

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Book {
    version: u16,
    entries: BTreeMap<String, Brand>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Brand {
    display: String,
    style: Style,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Style {
    foreground: [u8; 3],
    background: [u8; 3],
    mark: Mark,
}

#[derive(Clone, Copy, Deserialize)]
enum Mark {
    Six,
    Cross,
    Diamond,
    Peak,
    Orbit,
    Bars,
    Fork,
    Stack,
}

impl Book {
    pub(super) fn load() -> Self {
        let read = || -> io::Result<Self> {
            let mut text = String::new();
            File::open("data/brands.ron")?
                .take(MAX_BYTES + 1)
                .read_to_string(&mut text)?;
            Self::parse(&text)
        };
        read().unwrap_or_else(|error| {
            tracing::warn!(%error, "Список игровых брендов недоступен");
            Self::default()
        })
    }

    fn parse(text: &str) -> io::Result<Self> {
        if text.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("Список брендов слишком велик"));
        }
        let mut value: Self = ron::from_str(text).map_err(io::Error::other)?;
        if value.version != 1 {
            return Err(io::Error::other("Неизвестная версия списка брендов"));
        }
        value.entries.retain(|source, brand| {
            let display = brand.display.trim();
            !display.is_empty()
                && display.chars().count() <= 48
                && !display.chars().any(char::is_control)
                && display.to_lowercase() != source.trim().to_lowercase()
        });
        Ok(value)
    }

    pub(super) fn mall(
        &self,
        brand: Option<&str>,
        name: &str,
    ) -> (Cow<'static, str>, Option<Style>) {
        brand
            .and_then(|tag| self.entries.get(tag))
            .or_else(|| self.entries.get(name))
            .map_or((Cow::Borrowed(NEUTRAL_MALL), None), |entry| {
                (Cow::Owned(entry.display.clone()), Some(entry.style))
            })
    }
}

impl Style {
    pub(super) fn background(self) -> [f32; 4] {
        rgba(self.background, 0.96)
    }

    pub(super) fn draw_mark(self, draw: &DrawListMut<'_>, [x, y]: [f32; 2]) {
        let color = rgba(self.foreground, 1.0);
        let line = |a: [f32; 2], b: [f32; 2]| {
            draw.add_line([x + a[0], y + a[1]], [x + b[0], y + b[1]], color)
                .thickness(1.2)
                .build();
        };
        match self.mark {
            Mark::Six => {
                draw.add_circle([x, y + 1.0], 1.9, color)
                    .thickness(1.2)
                    .build();
                line([-1.9, 1.0], [-1.4, -1.6]);
                line([-1.4, -1.6], [1.5, -3.0]);
            }
            Mark::Cross => {
                line([-3.0, 0.0], [3.0, 0.0]);
                line([0.0, -3.0], [0.0, 3.0]);
            }
            Mark::Diamond => {
                let corners = [
                    [0.0, -3.0],
                    [3.0, 0.0],
                    [0.0, 3.0],
                    [-3.0, 0.0],
                    [0.0, -3.0],
                ];
                for edge in corners.windows(2) {
                    line(edge[0], edge[1]);
                }
            }
            Mark::Peak => {
                line([-3.0, 2.0], [0.0, -3.0]);
                line([0.0, -3.0], [3.0, 2.0]);
                line([-1.8, 1.0], [1.8, 1.0]);
            }
            Mark::Orbit => {
                draw.add_circle([x, y], 2.7, color).build();
                line([-2.0, 1.8], [2.0, -1.8]);
            }
            Mark::Bars => {
                line([-2.0, -2.0], [-2.0, 2.0]);
                line([2.0, -2.0], [2.0, 2.0]);
                line([-2.0, 0.0], [2.0, 0.0]);
            }
            Mark::Fork => {
                line([-3.0, -2.0], [0.0, 0.1]);
                line([3.0, -2.0], [0.0, 0.1]);
                line([0.0, 0.1], [0.0, 3.0]);
            }
            Mark::Stack => {
                line([-1.3, -2.0], [1.3, -2.0]);
                line([-2.1, 0.0], [2.1, 0.0]);
                line([-3.0, 2.0], [3.0, 2.0]);
            }
        }
    }
}

fn rgba([r, g, b]: [u8; 3], alpha: f32) -> [f32; 4] {
    [
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        alpha,
    ]
}
