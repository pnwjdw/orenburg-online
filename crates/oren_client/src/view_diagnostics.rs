//! Скользящее среднее за 120 кадров для индикатора FPS.
use bevy::prelude::*;
use std::{collections::VecDeque, time::Duration};

#[derive(Default, Resource)]
pub(crate) struct FrameStatistics {
    samples: VecDeque<f64>,
    total: f64,
}

impl FrameStatistics {
    fn sample(&mut self, seconds: f64) {
        if !seconds.is_finite() || seconds <= 0.0 || seconds > Duration::MAX.as_secs_f64() {
            return;
        }
        self.samples.push_back(seconds);
        self.total += seconds;
        if self.samples.len() > 120
            && let Some(old) = self.samples.pop_front()
        {
            self.total -= old;
        }
    }
    pub fn fps(&self) -> Option<f64> {
        (!self.samples.is_empty()).then(|| self.samples.len() as f64 / self.total)
    }
    pub fn frame_ms(&self) -> Option<f64> {
        (!self.samples.is_empty()).then(|| self.total * 1000.0 / self.samples.len() as f64)
    }
}

pub(crate) struct FrameStatisticsPlugin;

impl Plugin for FrameStatisticsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FrameStatistics>()
            .add_systems(Update, record_frame);
    }
}

fn record_frame(time: Res<Time<Real>>, mut statistics: ResMut<FrameStatistics>) {
    statistics.sample(time.delta_secs_f64());
}
