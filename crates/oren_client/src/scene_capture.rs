use bevy::{prelude::*, render::view::screenshot::Screenshot};
use image::RgbImage;
use std::{
    ops::RangeInclusive,
    time::{Duration, Instant},
};

const MAX_ATTEMPTS: u32 = 8;
const MIN_VISIBLE_LUMINANCE_SPAN: usize = 8;
const CITY_MIN_WIDTH: u32 = 960;
const CITY_MIN_HEIGHT: u32 = 540;
const TICKET_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_INTERVAL: Duration = Duration::from_millis(300);

/// A window readback can be lost when the swapchain cannot provide an image.
/// Accept a usable result only from the current request, with a bounded retry
/// for both missing results and callbacks containing an unrendered frame.
#[derive(Default)]
pub(crate) struct SceneCapture {
    pending: Option<Entity>,
    requested_at: Option<Instant>,
    attempts: u32,
    timeouts: u32,
    rejected: u32,
}

impl SceneCapture {
    pub(crate) fn request(
        &mut self,
        commands: &mut Commands,
    ) -> Result<Option<Entity>, &'static str> {
        self.request_at(commands, Instant::now())
    }

    pub(crate) fn request_at(
        &mut self,
        commands: &mut Commands,
        now: Instant,
    ) -> Result<Option<Entity>, &'static str> {
        let elapsed = self.requested_at.map(|sent| now.duration_since(sent));
        if let Some(entity) = self.pending {
            if elapsed.is_none_or(|elapsed| elapsed < TICKET_TIMEOUT) {
                return Ok(None);
            }
            // Keep the ticket entity alive: Bevy marks it Captured before
            // delivering a late callback, then despawns it on the next frame.
            commands.entity(entity).try_remove::<Screenshot>();
            self.pending = None;
            self.timeouts += 1;
        }
        if elapsed.is_some_and(|elapsed| elapsed < RETRY_INTERVAL) {
            return Ok(None);
        }
        if self.attempts == MAX_ATTEMPTS {
            return Err("Окно не вернуло пригодный 3D-кадр после восьми запросов");
        }
        let entity = commands.spawn(Screenshot::primary_window()).id();
        self.pending = Some(entity);
        self.requested_at = Some(now);
        self.attempts += 1;
        Ok(Some(entity))
    }

    pub(crate) fn matches(&self, entity: Entity) -> bool {
        self.pending == Some(entity)
    }

    pub(crate) fn receive(&mut self, entity: Entity, usable: bool) -> bool {
        if !self.matches(entity) {
            return false;
        }
        self.pending = None;
        self.rejected += u32::from(!usable);
        usable
    }

    pub(crate) fn attempts(&self) -> u32 {
        self.attempts
    }

    pub(crate) fn losses(&self) -> (u32, u32) {
        (self.timeouts, self.rejected)
    }
}

/// Sample the arena outside the HUD and settings panel. A clear color, UI
/// text or dithering alone cannot establish that the scene has rendered.
pub(crate) fn scene_pixels_visible(image: &RgbImage) -> bool {
    scene_luminance_span(image).is_some_and(|span| span >= MIN_VISIBLE_LUMINANCE_SPAN)
}

pub(crate) fn scene_luminance_span(image: &RgbImage) -> Option<usize> {
    if image.width() < 1280 || image.height() < 720 {
        return None;
    }
    Some(sampled_luminance_span(image))
}

/// The supervised city uses the same relative sample grid at smaller game resolutions.
pub(crate) fn city_capture_extent_supported(width: u32, height: u32) -> bool {
    width >= CITY_MIN_WIDTH && height >= CITY_MIN_HEIGHT
}

/// Screen-space evidence for the supervised city, independent of arena diagnostics.
pub(crate) fn city_scene_pixels_visible(image: &RgbImage) -> bool {
    city_capture_extent_supported(image.width(), image.height())
        && sampled_luminance_span(image) >= MIN_VISIBLE_LUMINANCE_SPAN
}

fn sampled_luminance_span(image: &RgbImage) -> usize {
    luminance_span(&sampled_luminance(image, 56..=96, 50..=94))
}

/// In the ordinary city view an unfinished DX12 frame can draw the HUD and
/// a dark silhouette against pure black. Contrast alone accepts that frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CityLoadingPixels {
    span: usize,
    lit: usize,
    samples: usize,
}

impl CityLoadingPixels {
    pub(crate) fn measure(image: &RgbImage) -> Option<Self> {
        if image.width() < 64 || image.height() < 64 {
            return None;
        }
        let histogram = sampled_luminance(image, 29..=71, 22..=70);
        Some(Self {
            span: luminance_span(&histogram),
            lit: histogram[24..].iter().sum(),
            samples: histogram.iter().sum(),
        })
    }

    pub(crate) fn visible(self, sun_elevation_degrees: f32) -> bool {
        // Keep the original shadow contrast test at night and in twilight.
        // In daylight at least one fifth of the central area must be lit.
        // This is a luminance test, independent of vegetation or snow colour.
        sun_elevation_degrees.is_finite()
            && self.span >= MIN_VISIBLE_LUMINANCE_SPAN
            && (sun_elevation_degrees < 5.0 || self.lit * 5 >= self.samples)
    }
}

fn sampled_luminance(
    image: &RgbImage,
    x_percent: RangeInclusive<u32>,
    y_percent: RangeInclusive<u32>,
) -> [usize; 256] {
    let mut luminance = [0_usize; 256];
    for y in y_percent.step_by(2) {
        for x in x_percent.clone().step_by(2) {
            let [r, g, b] = image
                .get_pixel(image.width() * x / 100, image.height() * y / 100)
                .0;
            let value = (2 * u16::from(r) + 3 * u16::from(g) + u16::from(b)) / 6;
            luminance[usize::from(value)] += 1;
        }
    }
    luminance
}

fn luminance_span(luminance: &[usize; 256]) -> usize {
    // Ignore isolated pixels and allow darker dawn/dusk versus bright noon.
    let percentile = |from_high: bool| {
        let mut count = 0;
        (0..256)
            .map(|index| if from_high { 255 - index } else { index })
            .find(|&index| {
                count += luminance[index];
                count >= 16
            })
            .unwrap_or(0)
    };
    percentile(true).saturating_sub(percentile(false))
}
