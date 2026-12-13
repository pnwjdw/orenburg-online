//! Scene and pre-GPU diagnostic labels, loaded without creating a renderer.

use oren_shared::text::{render, validate_template};
use serde::Deserialize;
use std::{error::Error, fs, io::Read, path::Path};

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Labels {
    version: u16,
    pub scene_title: String,
    pub pangram: String,
    pub summary: String,
    pub clock: String,
    pub tick: String,
    pub connecting: String,
    pub close_scene: String,
    pub renderer_unavailable: String,
    pub player_name: String,
    #[serde(default)]
    pub city_loading: Option<CityLoading>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CityLoading {
    pub stages: [String; 6],
    pub disconnected: String,
    pub map_error: String,
    pub actor_error: String,
    pub help: String,
}

impl Labels {
    pub fn parse(text: &str) -> Result<Self, Box<dyn Error>> {
        let mut labels: Self = ron::from_str(text)?;
        if labels.version != 1 {
            return Err("Версия подписей запуска не поддерживается".into());
        }
        for (text, fields) in [
            (&labels.scene_title, vec![("title", 64)]),
            (&labels.pangram, vec![]),
            (&labels.summary, vec![]),
            (&labels.clock, vec![("time", 5)]),
            (&labels.tick, vec![("tick", 20), ("hz", 3)]),
            (&labels.connecting, vec![]),
            (&labels.close_scene, vec![]),
            (&labels.renderer_unavailable, vec![("title", 64)]),
        ] {
            validate_template(text, &fields, 256)?;
        }
        if labels.player_name.trim().is_empty()
            || labels.player_name.chars().count() > 32
            || labels.player_name.chars().any(char::is_control)
        {
            return Err("Недопустимое имя игрока по умолчанию".into());
        }
        // Keep custom version-one labels from before the loading panel.
        if labels.city_loading.is_none() {
            labels.city_loading =
                ron::from_str::<Self>(include_str!("../../../data/runtime-ui.ru.ron"))?
                    .city_loading;
        }
        let panel = labels
            .city_loading
            .as_ref()
            .ok_or("Нет строк загрузки города")?;
        for line in panel.stages.iter().chain([
            &panel.disconnected,
            &panel.map_error,
            &panel.actor_error,
            &panel.help,
        ]) {
            if line.trim().is_empty()
                || line.chars().count() > 52
                || line.chars().any(char::is_control)
            {
                return Err("Недопустимая строка загрузки города".into());
            }
        }
        Ok(labels)
    }
    pub fn bundled() -> Result<Self, Box<dyn Error>> {
        Self::parse(include_str!("../../../data/runtime-ui.ru.ron"))
    }
    pub fn from_directory(directory: &Path) -> Result<Self, Box<dyn Error>> {
        let mut text = String::new();
        fs::File::open(directory.join("runtime-ui.ru.ron"))?
            .take(1024 * 1024 + 1)
            .read_to_string(&mut text)?;
        if text.len() > 1024 * 1024 {
            return Err("Таблица подписей больше 1 МиБ".into());
        }
        Self::parse(&text)
    }
    pub fn load(directory: &Path) -> Result<(Self, Option<String>), Box<dyn Error>> {
        match Self::from_directory(directory) {
            Ok(labels) => Ok((labels, None)),
            Err(error) => {
                let diagnostic =
                    format!("Подписи запуска: {error}; используются встроенные строки");
                tracing::warn!("{diagnostic}");
                Ok((Self::bundled()?, Some(diagnostic)))
            }
        }
    }
    pub fn failure_title(&self) -> String {
        render(
            &self.renderer_unavailable,
            &[("title", oren_shared::GAME_TITLE)],
        )
    }
}
