//! One tint for the shared leaf materials. Weather frames give a solar vector
//! instead of a date. Its declination tracks the growing season at any hour.
use super::foliage;
use bevy::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Palette([u8; 3]);

const SUMMER: [u8; 3] = [91, 139, 56];

impl Default for Palette {
    fn default() -> Self {
        Self(SUMMER)
    }
}

impl Palette {
    pub(super) fn from_sun([east, up, south]: [f32; 3], hour: f32, snow: f32) -> Self {
        if !Vec3::new(east, up, south).is_normalized() || !hour.is_finite() || !snow.is_finite() {
            return Self::default();
        }
        // Inverse of SolarSite::ORENBURG (UTC+5). The time correction has
        // opposite signs around the equinoxes, distinguishing buds from autumn.
        let (sin_lat, cos_lat) = 51.77_f32.to_radians().sin_cos();
        let declination = up * sin_lat - south * cos_lat;
        let (sin_h, cos_h) = ((hour - 12.0) * 15.0 + 55.1 - 75.0).to_radians().sin_cos();
        let solar_offset = -east * cos_h - (up * cos_lat + south * sin_lat) * sin_h;
        let autumn = ((solar_offset + 0.02) / 0.04).clamp(0.0, 1.0);
        let dormant = Vec3::new(115.0, 108.0, 83.0);
        let shoulder = Vec3::new(132.0, 157.0, 69.0).lerp(Vec3::new(186.0, 133.0, 53.0), autumn);
        let summer = Vec3::from_array(SUMMER.map(f32::from));
        let tint = dormant
            .lerp(shoulder, ((declination + 0.28) / 0.23).clamp(0.0, 1.0))
            .lerp(summer, ((declination - 0.01) / 0.19).clamp(0.0, 1.0));
        let cover = (snow.clamp(0.0, 1.0) * 32.0).round() / 32.0;
        Self(
            tint.lerp(Vec3::new(205.0, 213.0, 215.0), cover * 0.88)
                .to_array()
                .map(|value| value.round() as u8),
        )
    }

    pub(super) fn color(self, textured: bool) -> Color {
        let [r, g, b] = self.0.map(|v| f32::from(v) / 255.0);
        // Medium has no atlas. Compensate for the mean reflectance of its
        // neutral linear mask to avoid a brighter ring at the LOD boundary.
        let factor = if textured { 1.0 } else { 0.91 };
        Color::srgb(r * factor, g * factor, b * factor)
    }

    pub(super) fn materials(self, atlas: Option<Handle<Image>>) -> [StandardMaterial; 2] {
        let medium = StandardMaterial {
            base_color: self.color(false),
            perceptual_roughness: 0.87,
            reflectance: 0.27,
            ..default()
        };
        let mut near = medium.clone();
        if let Some(texture) = atlas {
            near.base_color = self.color(true);
            near.base_color_texture = Some(texture);
            near.alpha_mode = AlphaMode::Mask(foliage::CUTOUT);
            near.double_sided = true;
            near.cull_mode = None;
            // Thin backlit leaves transmit sunlight without a second layer of
            // geometry or an emissive term that would glow after sunset.
            near.diffuse_transmission = 0.26;
        }
        [near, medium]
    }
}
