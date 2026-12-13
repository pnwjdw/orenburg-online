//! Retarget a canonical player pose to the author's 32-joint skeleton.

use bevy_math::{Mat4, Quat, Vec3};
use std::{collections::BTreeMap, f32::consts::FRAC_PI_2};

const JOINTS: [(&str, &str); 26] = [
    ("Root", "root"),
    ("-Pelvis", "pelvis"),
    ("-Spine", "spine_01"),
    ("-Spine1", "spine_03"),
    ("-Neck", "neck_01"),
    ("-Head", "Head"),
    ("Bip01-L-Clavicle", "clavicle_l"),
    ("-L-UpperArm", "upperarm_l"),
    ("-L-ForeArm", "lowerarm_l"),
    ("-L-Hand", "hand_l"),
    ("-L-Finger", "middle_01_l"),
    ("L-Finger01", "middle_02_l"),
    ("Bip01-R-Clavicle", "clavicle_r"),
    ("-R-UpperArm", "upperarm_r"),
    ("-R-ForeArm", "lowerarm_r"),
    ("-R-Hand", "hand_r"),
    ("-R-Finger", "middle_01_r"),
    ("R-Finger01", "middle_02_r"),
    ("-L-Thigh", "thigh_l"),
    ("-L-Calf", "calf_l"),
    ("-L-Foot", "foot_l"),
    ("-L-Toe0", "ball_l"),
    ("-R-Thigh", "thigh_r"),
    ("-R-Calf", "calf_r"),
    ("-R-Foot", "foot_r"),
    ("-R-Toe0", "ball_r"),
];

const ARM_AXES: [(&str, &str, &str); 6] = [
    ("-L-UpperArm", "-L-ForeArm", "lowerarm_l"),
    ("-L-ForeArm", "-L-Hand", "hand_l"),
    ("-L-Hand", "-L-Finger", "middle_01_l"),
    ("-R-UpperArm", "-R-ForeArm", "lowerarm_r"),
    ("-R-ForeArm", "-R-Hand", "hand_r"),
    ("-R-Hand", "-R-Finger", "middle_01_r"),
];

#[derive(Clone)]
pub(in crate::view) struct BindJoint {
    pub name: String,
    pub parent: Option<usize>,
    pub local: Mat4,
}

struct DriverJoint {
    parent: Option<usize>,
    inverse_bind_rotation: Quat,
    bind_local: Mat4,
    bind_parent: Mat4,
}

struct Link {
    driver_index: usize,
    native_bind_rotation: Quat,
    inverse_native_bind_parent: Mat4,
    carries_translation: bool,
    aim: Option<ArmAxis>,
}

struct ArmAxis {
    driver_child: usize,
    native_direction: Vec3,
}

struct NativeJoint {
    parent: Option<usize>,
    bind: Mat4,
    link: Option<Link>,
}

pub(super) struct Retarget {
    driver: Vec<DriverJoint>,
    native: Vec<NativeJoint>,
    driver_frame: Mat4,
    native_frame: Mat4,
    player_from_native: Quat,
}

fn world_bind(joints: &[BindJoint], frame: Mat4) -> Result<Vec<Mat4>, String> {
    let mut world: Vec<Mat4> = Vec::with_capacity(joints.len());
    let mut names = BTreeMap::new();
    for (index, joint) in joints.iter().enumerate() {
        if joint.name.is_empty() || names.insert(joint.name.as_str(), index).is_some() {
            return Err(format!("Повторное или пустое имя кости {}", joint.name));
        }
        let parent = match joint.parent {
            None => frame,
            Some(parent) => *world
                .get(parent)
                .ok_or_else(|| format!("Неверная иерархия кости {}", joint.name))?,
        };
        let posed = parent * joint.local;
        if !posed.is_finite() || posed.determinant() <= 1e-12 {
            return Err(format!("Вырожденная опорная матрица {}", joint.name));
        }
        world.push(posed);
    }
    Ok(world)
}

fn rotation(transform: Mat4) -> Quat {
    transform.to_scale_rotation_translation().1.normalize()
}

impl Retarget {
    pub(super) fn build(
        driver: &[BindJoint],
        native: &[BindJoint],
        driver_frame: Mat4,
        native_frame: Mat4,
    ) -> Result<Self, String> {
        if driver.len() != 65 || native.len() != 32 {
            return Err("Ожидались 65 общих и 32 исходные кости".into());
        }
        let driver_bind = world_bind(driver, driver_frame)?;
        let native_bind = world_bind(native, native_frame)?;
        let driver_by_name: BTreeMap<_, _> = driver
            .iter()
            .enumerate()
            .map(|(index, joint)| (joint.name.as_str(), index))
            .collect();
        let native_by_name: BTreeMap<_, _> = native
            .iter()
            .enumerate()
            .map(|(index, joint)| (joint.name.as_str(), index))
            .collect();
        let mut links: BTreeMap<_, _> = JOINTS.into_iter().collect();
        let native = native
            .iter()
            .enumerate()
            .map(|(index, joint)| {
                let link = match links.remove(joint.name.as_str()) {
                    Some(name) => Some(Link {
                        driver_index: *driver_by_name
                            .get(name)
                            .ok_or_else(|| format!("Нет общей кости {name}"))?,
                        native_bind_rotation: rotation(native_bind[index]),
                        inverse_native_bind_parent: joint
                            .parent
                            .map_or(native_frame, |parent| native_bind[parent])
                            .inverse(),
                        carries_translation: matches!(name, "root" | "pelvis"),
                        aim: ARM_AXES
                            .iter()
                            .find(|&&(name, _, _)| name == joint.name)
                            .map(|&(_, native_child, driver_child)| {
                                let child = *native_by_name
                                    .get(native_child)
                                    .ok_or("Нет исходного сустава руки")?;
                                let direction = native_bind[child].w_axis.truncate()
                                    - native_bind[index].w_axis.truncate();
                                let axis = rotation(native_bind[index]).inverse() * direction;
                                Ok::<_, String>(ArmAxis {
                                    driver_child: *driver_by_name
                                        .get(driver_child)
                                        .ok_or("Нет общего сустава руки")?,
                                    native_direction: axis
                                        .try_normalize()
                                        .ok_or("Вырожденная кость руки")?,
                                })
                            })
                            .transpose()?,
                    }),
                    None => None,
                };
                Ok(NativeJoint {
                    parent: joint.parent,
                    bind: joint.local,
                    link,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        if !links.is_empty() {
            return Err(format!("Неполная исходная иерархия: {:?}", links.keys()));
        }
        let driver = driver
            .iter()
            .enumerate()
            .map(|(index, joint)| DriverJoint {
                parent: joint.parent,
                inverse_bind_rotation: rotation(driver_bind[index]).inverse(),
                bind_local: joint.local,
                bind_parent: joint
                    .parent
                    .map_or(driver_frame, |parent| driver_bind[parent]),
            })
            .collect();
        Ok(Self {
            driver,
            native,
            driver_frame,
            native_frame,
            player_from_native: Quat::from_rotation_y(FRAC_PI_2),
        })
    }

    pub(super) fn solve(&self, driver_locals: &[Mat4; 65], native_locals: &mut [Mat4; 32]) {
        if driver_locals
            .iter()
            .zip(&self.driver)
            .all(|(local, joint)| *local == joint.bind_local)
        {
            for (local, joint) in native_locals.iter_mut().zip(&self.native) {
                *local = joint.bind;
            }
            return;
        }
        let mut driver_world = [Mat4::IDENTITY; 65];
        let mut native_world = [Mat4::IDENTITY; 32];
        for (index, joint) in self.driver.iter().enumerate() {
            let parent = joint
                .parent
                .map_or(self.driver_frame, |id| driver_world[id]);
            driver_world[index] = parent * driver_locals[index];
        }
        let native_from_player = self.player_from_native.inverse();
        for (index, joint) in self.native.iter().enumerate() {
            let parent = joint
                .parent
                .map_or(self.native_frame, |id| native_world[id]);
            let mut local = joint.bind;
            if let Some(link) = &joint.link {
                let driver = &self.driver[link.driver_index];
                let source_local = driver_locals[link.driver_index];
                let source_world = driver_world[link.driver_index];
                let delta = rotation(source_world) * driver.inverse_bind_rotation;
                let mut desired = native_from_player
                    * delta
                    * self.player_from_native
                    * link.native_bind_rotation;
                if let Some(aim) = &link.aim {
                    // The canonical driver has a T-pose. These meshes already lower
                    // their arms in bind, so applying the T-pose's full swing folds
                    // the arm through the torso. Align the bone segment and retain twist.
                    let next = driver_world[aim.driver_child].w_axis.truncate();
                    let direction = native_from_player * (next - source_world.w_axis.truncate());
                    if let Some(direction) = direction.try_normalize() {
                        let current = (desired * aim.native_direction).normalize();
                        desired = Quat::from_rotation_arc(current, direction) * desired;
                    }
                }
                let (scale, _, mut position) = joint.bind.to_scale_rotation_translation();
                if link.carries_translation {
                    let local_delta =
                        source_local.w_axis.truncate() - driver.bind_local.w_axis.truncate();
                    let world_delta = driver.bind_parent.transform_vector3(local_delta);
                    let native_delta = native_from_player * world_delta;
                    position += link
                        .inverse_native_bind_parent
                        .transform_vector3(native_delta);
                }
                local = Mat4::from_scale_rotation_translation(
                    scale,
                    (rotation(parent).inverse() * desired).normalize(),
                    position,
                );
            }
            native_world[index] = parent * local;
            native_locals[index] = local;
        }
    }
}
