//! Directional variants sampled from authored clips in the actual rig basis.

use bevy::{animation::AnimationTargetId, animation::animated_field, prelude::*};
use std::collections::BTreeSet;

const SAMPLE_RATE: f32 = 120.0;
const TRANSFORM_TOLERANCE: f32 = 0.001;

/// One bind-local joint in a topologically ordered, common skeleton.
pub(super) struct RigJoint {
    /// Unique canonical bone name.
    pub name: String,
    /// Target identifier shared by every skin and authored clip.
    pub target: AnimationTargetId,
    /// Earlier joint index, or none for the only root.
    pub parent: Option<usize>,
    /// Unit-scale transform relative to the parent at bind time.
    pub bind: Transform,
}

#[derive(Default)]
struct JointSamples {
    translations: Vec<(f32, Vec3)>,
    rotations: Vec<(f32, Quat)>,
    scales: Vec<(f32, Vec3)>,
}

/// Rotate an authored lower-body trajectory without rotating its upper-body pose.
pub(super) fn derive(
    source: &AnimationClip,
    joints: &[RigJoint],
    armature: Transform,
    yaw_delta: f32,
    reverse: bool,
) -> Result<AnimationClip, String> {
    let duration = source.duration();
    if !duration.is_finite() || duration <= 0.0 || duration > 60.0 || !yaw_delta.is_finite() {
        return Err("Invalid directional clip duration or yaw".into());
    }
    let (armature, spine) = validate_rig(joints, armature)?;
    let yaw = Quat::from_rotation_y(yaw_delta.rem_euclid(std::f32::consts::TAU));
    let local_yaw = armature.rotation.inverse() * yaw * armature.rotation;
    let segments = (duration * SAMPLE_RATE).ceil().max(1.0) as usize;
    let mut samples: Vec<_> = joints
        .iter()
        .map(|_| JointSamples {
            translations: Vec::with_capacity(segments + 1),
            rotations: Vec::with_capacity(segments + 1),
            scales: Vec::with_capacity(segments + 1),
        })
        .collect();
    let mut locals = vec![Transform::IDENTITY; joints.len()];
    let mut original_worlds = vec![Transform::IDENTITY; joints.len()];
    let mut corrected_worlds = vec![Transform::IDENTITY; joints.len()];

    for sample_index in 0..=segments {
        let time = (f64::from(duration) * sample_index as f64 / segments as f64) as f32;
        let source_time = if reverse { duration - time } else { time };
        for (index, joint) in joints.iter().enumerate() {
            locals[index] = sample_local(source, joint, source_time)?;
            let parent = joint
                .parent
                .map_or(armature, |parent| original_worlds[parent]);
            original_worlds[index] = parent.mul_transform(locals[index]);
        }
        for (index, joint) in joints.iter().enumerate() {
            let parent = joint
                .parent
                .map_or(armature, |parent| corrected_worlds[parent]);
            let mut local = locals[index];
            if index == 0 {
                local.rotation = (local_yaw * local.rotation).normalize();
                local.translation = joint.bind.translation
                    + local_yaw * (local.translation - joint.bind.translation);
            } else if index == spine {
                // The pelvis can animate in any basis. Undo the game-space yaw
                // at this boundary using this sample's corrected parent frame.
                local.rotation =
                    (parent.rotation.inverse() * original_worlds[index].rotation).normalize();
            }
            corrected_worlds[index] = parent.mul_transform(local);
            let output = &mut samples[index];
            output.translations.push((time, local.translation));
            output.rotations.push((time, local.rotation));
            output.scales.push((time, local.scale));
        }
    }

    let mut derived = AnimationClip::default();
    for (joint, samples) in joints.iter().zip(samples) {
        derived.add_curve_to_target(
            joint.target,
            AnimatableCurve::new(
                animated_field!(Transform::translation),
                AnimatableKeyframeCurve::new(samples.translations)
                    .map_err(|error| error.to_string())?,
            ),
        );
        derived.add_curve_to_target(
            joint.target,
            AnimatableCurve::new(
                animated_field!(Transform::rotation),
                AnimatableKeyframeCurve::new(samples.rotations)
                    .map_err(|error| error.to_string())?,
            ),
        );
        derived.add_curve_to_target(
            joint.target,
            AnimatableCurve::new(
                animated_field!(Transform::scale),
                AnimatableKeyframeCurve::new(samples.scales).map_err(|error| error.to_string())?,
            ),
        );
    }
    derived.set_duration(duration);
    Ok(derived)
}

fn validate_rig(joints: &[RigJoint], armature: Transform) -> Result<(Transform, usize), String> {
    if !(3..=128).contains(&joints.len()) {
        return Err("Directional skeleton must contain 3..128 joints".into());
    }
    let armature = validate_transform(armature)?;
    let mut names = BTreeSet::new();
    let mut targets = BTreeSet::new();
    let mut spine = None;
    for (index, joint) in joints.iter().enumerate() {
        if joint.name.is_empty()
            || joint.name.len() > 128
            || !names.insert(joint.name.as_str())
            || !targets.insert(joint.target)
            || (index == 0 && (joint.name != "root" || joint.parent.is_some()))
            || (index > 0 && joint.parent.is_none_or(|parent| parent >= index))
        {
            return Err("Directional skeleton names, targets or hierarchy are invalid".into());
        }
        validate_transform(joint.bind)?;
        if joint.name == "spine_01" {
            spine = Some(index);
        }
    }
    Ok((
        armature,
        spine.ok_or("Directional skeleton has no spine_01 boundary")?,
    ))
}

fn validate_transform(mut transform: Transform) -> Result<Transform, String> {
    if !transform.translation.is_finite()
        || transform.translation.abs().max_element() > 10_000.0
        || !transform.rotation.is_finite()
        || (transform.rotation.length_squared() - 1.0).abs() > TRANSFORM_TOLERANCE
        || !transform.scale.is_finite()
        || (transform.scale - Vec3::ONE).abs().max_element() > TRANSFORM_TOLERANCE
    {
        return Err("Directional skeleton requires finite, unit-scale rigid transforms".into());
    }
    // Remove floating-point normalization noise before composing rigid frames.
    transform.rotation = transform.rotation.normalize();
    transform.scale = Vec3::ONE;
    Ok(transform)
}

fn sample_local(source: &AnimationClip, joint: &RigJoint, time: f32) -> Result<Transform, String> {
    validate_transform(Transform {
        translation: source
            .sample_clamped(animated_field!(Transform::translation), joint.target, time)
            .unwrap_or(joint.bind.translation),
        rotation: source
            .sample_clamped(animated_field!(Transform::rotation), joint.target, time)
            .unwrap_or(joint.bind.rotation),
        scale: source
            .sample_clamped(animated_field!(Transform::scale), joint.target, time)
            .unwrap_or(joint.bind.scale),
    })
}
