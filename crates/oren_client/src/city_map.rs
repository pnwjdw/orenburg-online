//! ImGui city map backed by the exact projection of the selected OSM cache.
mod landmark;
mod map_camera;
mod overview_lines;
mod panel;
mod streets;

use crate::{bridge::EmbeddedBridge, replication::ClientWorld};
use bevy::prelude::Resource;
use dear_imgui_rs::Ui;
use oren_shared::{ClientMessage, MapTravelOutcome, MapTravelReply, MapTravelRequest, Permission};
use oren_sim::VerifiedMap;
use std::{
    fs::File,
    io::{self, Read},
};

#[derive(Resource)]
pub(crate) struct CityMap {
    panel: panel::MapPanel,
    pub(crate) shoreline: crate::map_view::shoreline::Layer,
    feedback: Option<String>,
    pending: Option<u64>,
    next_sequence: u64,
}

impl CityMap {
    pub(crate) fn open(map: &VerifiedMap) -> io::Result<Self> {
        let storage = map.storage();
        let index = storage.index();
        let limits = &index.report.island;
        let mut bytes = Vec::new();
        File::open(storage.index_path().with_file_name("overview.bin"))?
            .take(overview_lines::OverviewLines::MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        let panel = panel::MapPanel::new(
            &bytes,
            map_camera::Rect::new(limits.min_xz_m, limits.max_xz_m)?,
            checksum(&index.source.sha256)?,
            checksum(storage.index_sha256())?,
        )?
        .with_landmarks(landmark::labels(&storage));
        Ok(Self {
            panel,
            shoreline: Default::default(),
            feedback: None,
            pending: None,
            next_sequence: 1,
        })
    }

    pub(crate) fn load_streets(&mut self, data: &std::path::Path, map: &VerifiedMap) {
        let storage = map.storage();
        let source = &storage.index().source.sha256;
        self.panel.load_lines(&data.join("city-lines.ron"), source);
        match streets::Streets::load(&data.join("street-labels.ron"), source) {
            Ok(names) => self.panel.streets = Some(names),
            Err(error) => tracing::warn!(%error, "Мини-карта доступна без названий улиц"),
        }
    }

    pub(crate) fn draw_inset(&self, ui: &Ui, [x, _, z]: [f32; 3], yaw: f32) {
        let labels = self
            .panel
            .streets
            .as_ref()
            .map(|names| names.near([x, z]))
            .unwrap_or_default();
        self.panel.inset(
            ui,
            [f64::from(x), f64::from(z)],
            yaw,
            labels,
            &self.shoreline,
        );
    }

    pub(crate) fn draw(
        &mut self,
        ui: &Ui,
        open: &mut bool,
        world: &ClientWorld,
        bridge: &mut EmbeddedBridge,
    ) {
        if let Some(reply) = world.map_travel.as_ref() {
            self.receive(reply);
        }
        let author = world
            .identity
            .as_ref()
            .filter(|_| world.disconnected.is_none());
        let travel = author.is_some_and(|player| player.permission == Permission::Dev);
        let local = author.and_then(|author| {
            world
                .snapshots
                .latest()?
                .players
                .iter()
                .find(|player| player.identity.entity == author.entity)
                .map(|player| [f64::from(player.position[0]), f64::from(player.position[2])])
        });
        let destination = self
            .panel
            .draw(ui, open, local, travel, self.feedback.as_deref());
        if let Some(target_xz) = destination
            && self.pending.is_none()
            && travel
        {
            self.request(bridge, target_xz);
        }
    }

    fn request(&mut self, bridge: &mut EmbeddedBridge, target_xz: [f32; 2]) {
        let sequence = self.next_sequence;
        let Some(next) = sequence.checked_add(1) else {
            self.feedback = Some("Лимит переходов карты исчерпан".to_owned());
            return;
        };
        let request = ClientMessage::MapTravel(MapTravelRequest {
            sequence,
            target_xz,
        });
        self.feedback = Some(match bridge.send(&request) {
            Ok(()) => {
                self.next_sequence = next;
                self.pending = Some(sequence);
                "Запрошен переход".to_owned()
            }
            Err(error) => error,
        });
    }

    fn receive(&mut self, reply: &MapTravelReply) {
        if self.pending != Some(reply.sequence) {
            return;
        }
        let feedback = match &reply.outcome {
            MapTravelOutcome::Preparing => "Подготавливается участок карты".to_owned(),
            MapTravelOutcome::Arrived { .. } => {
                self.pending = None;
                "Переход выполнен".to_owned()
            }
            MapTravelOutcome::Rejected { reason } => {
                self.pending = None;
                reason.clone()
            }
        };
        self.feedback = Some(feedback);
    }
}

fn checksum(hash: &str) -> io::Result<[u8; 32]> {
    if hash.len() != 64 || !hash.is_ascii() {
        return Err(io::Error::other("Некорректная контрольная сумма карты"));
    }
    let mut parsed = [0; 32];
    for (index, byte) in parsed.iter_mut().enumerate() {
        *byte =
            u8::from_str_radix(&hash[2 * index..2 * index + 2], 16).map_err(io::Error::other)?;
    }
    Ok(parsed)
}
