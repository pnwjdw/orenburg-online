//! Find the original painted iris centres on the supplied skinned triangles.

use crate::supplied_skins::{self, Source};
use bevy::prelude::{Vec2, Vec3};

pub(super) struct Face {
    pub material: &'static str,
    pub irises: [(u16, u16); 2],
    pub shutter_temple_padding_m: f32,
}

const ACCDGIRL: Face = Face {
    material: "MI_unnamed_3",
    irises: [(48, 461), (171, 464)],
    shutter_temple_padding_m: 0.0,
};
const AKI: Face = Face {
    material: "MI_unnamed_2",
    irises: [(79, 434), (435, 432)],
    shutter_temple_padding_m: -0.002,
};

pub(super) fn profile(source: &Source) -> Result<&'static Face, &'static str> {
    match source.skin_id {
        id if id == supplied_skins::ACCDGIRL.skin_id => Ok(&ACCDGIRL),
        id if id == supplied_skins::AKI.skin_id => Ok(&AKI),
        _ => Err("original eyewear profile is unavailable"),
    }
}

pub(super) fn model_to_fit(source: Vec3) -> Vec3 {
    Vec3::new(-source.z, source.y, source.x)
}

pub(super) fn original_irises(
    face: &Face,
    positions: &[[f32; 3]],
    uv: &[[f32; 2]],
    triangles: &[[usize; 3]],
) -> Result<[Vec3; 2], &'static str> {
    if positions.len() != uv.len() {
        return Err("original eyewear POSITION/UV lengths differ");
    }
    // The 512 px source atlas repeats on the negative-V tile of the face.
    let coordinates = face
        .irises
        .map(|(u, v)| Vec2::new(f32::from(u) / 512.0, f32::from(v) / 512.0 - 1.0));
    let mut irises = [None::<Vec3>; 2];
    for indices in triangles {
        if indices.iter().any(|&index| index >= uv.len()) {
            return Err("original eyewear triangle index out of bounds");
        }
        let triangle = indices.map(|index| Vec3::from_array(positions[index]));
        let [a, b, c] = triangle;
        let outward = (b - a).cross(c - a);
        if !outward.is_finite() || outward.x <= 0.5 * outward.length() {
            continue;
        }
        let triangle_uv = indices.map(|index| Vec2::from_array(uv[index]));
        for (target, point) in coordinates.into_iter().zip(&mut irises) {
            if let Some(weights) = barycentric(triangle_uv, target) {
                let candidate = model_to_fit(a * weights[0] + b * weights[1] + c * weights[2]);
                if point.is_some_and(|previous| previous.distance(candidate) > 0.000_5) {
                    return Err("ambiguous iris placement on the original atlas");
                }
                *point = Some(candidate);
            }
        }
    }
    let [Some(a), Some(b)] = irises else {
        return Err("original iris surface not found");
    };
    let mut pair = [a, b];
    pair.sort_by(|a, b| a.x.total_cmp(&b.x));
    Ok(pair)
}

fn barycentric([a, b, c]: [Vec2; 3], at: Vec2) -> Option<[f32; 3]> {
    let ab = b - a;
    let ac = c - a;
    let relative = at - a;
    let determinant = ab.perp_dot(ac);
    if determinant.abs() < 1e-8 {
        return None;
    }
    let b_weight = relative.perp_dot(ac) / determinant;
    let c_weight = ab.perp_dot(relative) / determinant;
    let weights = [1.0 - b_weight - c_weight, b_weight, c_weight];
    weights
        .into_iter()
        .all(|weight| (-0.0001..=1.0001).contains(&weight))
        .then_some(weights)
}
