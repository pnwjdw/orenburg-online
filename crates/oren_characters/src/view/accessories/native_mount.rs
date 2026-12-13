//! Fitted placements for exact original accessories and native body meshes.

use crate::supplied_skins::Source;
use bevy::prelude::*;

const CROWN: &str = "acs_icecrown";
const CROWN_SHA: &str = "3315709a2c60d5ac100c89ff5670b7479ae74071a05401c910f0698ab32ae636";

/// A measured placement in the live original bone's local axes.
#[derive(Clone, Copy)]
pub enum OriginalEditorMount {
    /// Headwear with a lower rim that remains seated when scaled.
    Crown(Transform),
    /// Wings with a measured forward bound exclusive to the fitted body.
    Wings {
        /// The measured pose relative to the original upper spine joint.
        pose: Transform,
        /// Magnitude of the allowed forward rotation in radians.
        forward_limit: f32,
    },
}

/// Animated leaf names for a verified pair of original wing geometries.
pub fn original_wing_nodes(accessory: &str, sha256: &str) -> Option<[&'static str; 2]> {
    match (accessory, sha256) {
        ("acs_wings_blue", "1d3e80b3682c272a92e96eb00f97d8dfeb3b2ebf122be57a47041ae0c681480f") => {
            Some(["acs_wings_blue", "acs_wings_blue2"])
        }
        ("acs_wings_black", "f1f7fbc3846f397b4e7531afbd0efe895b3f27f997081ebc5caf67c236626c4e") => {
            Some(["acs_wings_black", "acs_wings_black2"])
        }
        ("acs_wings_white", "f88a67ef3d182c515dcfc0030d204987f6615535368feb45210419a793bcec64") => {
            Some(["acs_wings_white", "acs_wings_white2"])
        }
        _ => None,
    }
}

/// Return an exact accessory fit when the selected bone belongs to the measured active mesh.
pub fn original_editor_mount(
    world: &World,
    model: Entity,
    bone: Entity,
    accessory: &str,
    sha256: &str,
) -> Option<OriginalEditorMount> {
    let crown = accessory == CROWN && sha256 == CROWN_SHA;
    if !crown && original_wing_nodes(accessory, sha256).is_none() {
        return None;
    }
    let head = super::super::supplied::head(world, model)?;
    if crown {
        if head.bone != bone {
            return None;
        }
        return measured(head.source).map(OriginalEditorMount::Crown);
    }
    if world.get::<Name>(bone)?.as_str() != "-Spine1" {
        return None;
    }
    let mut node = head.bone;
    for _ in 0..16 {
        node = world.get::<ChildOf>(node)?.parent();
        if node == head.scene {
            return None;
        }
        if node == bone {
            return wing_measurement(head.source);
        }
    }
    None
}

fn measured(source: &Source) -> Option<Transform> {
    // The head basis is the original GLB bind basis. These poses follow the
    // native bone independently of the animation playing at equip time.
    let (translation, orientation) = match (source.skin_id, source.sha) {
        (7, "3b501db15f20c0fca8074dae599ce65acd536cb57e4d4c1536fa98fbf91e939e") => (
            Vec3::new(0.211_684_7, -0.001_254_626, -0.002_821_234),
            Quat::from_xyzw(0.737_235_2, 0.675_632, -0.002_291_73, -0.000_637_588),
        ),
        (8, "66c373648d7e74c8647ebdfcd1c967e28dc6618fd65272514429f6df64096868") => (
            Vec3::new(0.263_667_43, -0.015_916_659, -0.002_058_125),
            Quat::from_xyzw(0.716_042_76, 0.697_263_84, 0.023_203_567, -0.023_822_376),
        ),
        _ => return None,
    };
    Some(Transform::from_translation(translation).with_rotation(orientation.normalize()))
}

fn wing_measurement(source: &Source) -> Option<OriginalEditorMount> {
    let (translation, orientation, forward_degrees) = match (source.skin_id, source.sha) {
        (7, "3b501db15f20c0fca8074dae599ce65acd536cb57e4d4c1536fa98fbf91e939e") => (
            Vec3::new(0.218_286_14, -0.096_802_72, -0.005_100_67),
            Quat::from_xyzw(0.925_397_16, 0.378_998_73, 0.000_236_515, 0.000_161_652_4),
            18.0_f32,
        ),
        (8, "66c373648d7e74c8647ebdfcd1c967e28dc6618fd65272514429f6df64096868") => (
            Vec3::new(0.191_174_22, -0.122_565_73, 0.000_131_588_82),
            Quat::from_xyzw(0.928_986_9, 0.370_112_45, 0.000_240_530_3, 0.000_164_296_2),
            26.0_f32,
        ),
        _ => return None,
    };
    Some(OriginalEditorMount::Wings {
        pose: Transform::from_translation(translation).with_rotation(orientation.normalize()),
        forward_limit: forward_degrees.to_radians(),
    })
}
