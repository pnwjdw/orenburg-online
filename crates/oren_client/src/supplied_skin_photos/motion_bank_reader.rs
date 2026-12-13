//! Read the requested clip without loading the entire motion bank.

use bevy::prelude::{Quat, Vec3};
use oren_characters::animation::supplied_motion::{DATA_PATH, INDEX_PATH, INDEX_SHA, SKELETON_SHA};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    error::Error,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub const JOINTS: usize = 32;
const JOINT_BYTES: usize = 7 * size_of::<f32>();
const FRAME_BYTES: usize = JOINTS * JOINT_BYTES;
const MAX_INDEX: u64 = 2 * 1024 * 1024;
const MAX_DATA: u64 = 256 * 1024 * 1024;
const MAX_FRAMES: usize = 20_001;

#[derive(Clone, Copy)]
pub struct Pose {
    pub rotation: Quat,
    pub position: Vec3,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Joint {
    pub name: String,
    pub parent: Option<usize>,
    position: [f32; 3],
    rotation: [f32; 4],
}

impl Joint {
    pub fn pose(&self) -> Pose {
        Pose {
            rotation: Quat::from_array(self.rotation),
            position: Vec3::from_array(self.position),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Motion {
    offset: u64,
    bytes: u64,
    frames: usize,
    stored_frames: usize,
    original_rate: u16,
    pub looped: bool,
    sha256: String,
    source_buffers: Vec<String>,
    pub names: Vec<String>,
}

impl Motion {
    pub fn duration(&self) -> f32 {
        (self.frames - 1) as f32 / f32::from(self.original_rate)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u16,
    skeleton_sha256: String,
    joints: [Joint; JOINTS],
    source_packages: usize,
    distinct_source_buffers: usize,
    data_bytes: u64,
    motion_count: usize,
    bytes_per_frame: usize,
    motions: Vec<Motion>,
}

pub struct Bank {
    manifest: Manifest,
    data: File,
}

impl Bank {
    pub fn open(root: &Path) -> Result<Self> {
        let root = root.canonicalize()?;
        let directory = root.join("assets").canonicalize()?;
        if !directory.starts_with(&root) {
            return Err("Папка ассетов вышла за пределы игры".into());
        }
        let open = |name| -> Result<File> {
            let path = directory.join(name).canonicalize()?;
            if !path.starts_with(&directory) {
                return Err("Файл движений вышел за пределы папки банка".into());
            }
            Ok(File::open(path)?)
        };
        let mut index = Vec::new();
        open(INDEX_PATH)?
            .take(MAX_INDEX + 1)
            .read_to_end(&mut index)?;
        if index.len() as u64 > MAX_INDEX || digest(&index) != INDEX_SHA {
            return Err("Изменился индекс библиотеки движений".into());
        }
        let manifest: Manifest = serde_json::from_slice(&index)?;
        let data = open(DATA_PATH)?;
        manifest.validate(data.metadata()?.len())?;
        Ok(Self { manifest, data })
    }

    pub fn joints(&self) -> &[Joint; JOINTS] {
        &self.manifest.joints
    }

    pub fn motions(&self) -> &[Motion] {
        &self.manifest.motions
    }

    pub fn read(&mut self, index: usize) -> Result<Clip> {
        let motion = self
            .manifest
            .motions
            .get(index)
            .ok_or("Движение отсутствует в библиотеке")?;
        let mut bytes = vec![0; usize::try_from(motion.bytes)?];
        self.data.seek(SeekFrom::Start(motion.offset))?;
        self.data.read_exact(&mut bytes)?;
        if digest(&bytes) != motion.sha256 {
            return Err(format!("Повреждены кадры {}", motion.names[0]).into());
        }
        let mut frames = Vec::with_capacity(motion.frames);
        let (frame_bytes, []) = bytes.as_chunks::<FRAME_BYTES>() else {
            return Err("Неполный кадр исходного движения".into());
        };
        for frame in frame_bytes {
            let mut poses = [Pose {
                rotation: Quat::IDENTITY,
                position: Vec3::ZERO,
            }; JOINTS];
            for (pose, joint) in poses.iter_mut().zip(frame.as_chunks::<JOINT_BYTES>().0) {
                let mut values = [0.0; 7];
                for (value, field) in values.iter_mut().zip(joint.as_chunks::<4>().0) {
                    *value = f32::from_le_bytes(*field);
                }
                let [x, y, z, w, px, py, pz] = values;
                *pose = Pose {
                    rotation: Quat::from_xyzw(x, y, z, w),
                    position: Vec3::new(px, py, pz),
                };
                if !valid_pose(*pose) {
                    return Err(format!("Недопустимая поза в {}", motion.names[0]).into());
                }
            }
            frames.push(poses);
        }
        if motion.looped && bytes[..FRAME_BYTES] != bytes[bytes.len() - FRAME_BYTES..] {
            return Err("Замыкающий кадр отличается от первого".into());
        }
        Ok(Clip {
            frames,
            rate: f32::from(motion.original_rate),
        })
    }
}

pub struct Clip {
    frames: Vec<[Pose; JOINTS]>,
    rate: f32,
}

impl Clip {
    pub fn sample(&self, seconds: f32) -> Option<(&[Pose; JOINTS], &[Pose; JOINTS], f32)> {
        if !seconds.is_finite() {
            return None;
        }
        let last = self.frames.len() - 1;
        let phase = (seconds * self.rate).clamp(0.0, last as f32);
        let first = phase.floor() as usize;
        Some((
            &self.frames[first],
            &self.frames[(first + 1).min(last)],
            phase - first as f32,
        ))
    }
}

impl Manifest {
    fn validate(&self, data_len: u64) -> Result<()> {
        if self.version != 1
            || self.skeleton_sha256 != SKELETON_SHA
            || self.bytes_per_frame != FRAME_BYTES
            || self.data_bytes != data_len
            || data_len > MAX_DATA
            || self.motions.len() != self.motion_count
            || self.motions.is_empty()
        {
            return Err("Неверный заголовок файла движений".into());
        }
        let mut joints = BTreeSet::new();
        for (index, joint) in self.joints.iter().enumerate() {
            if joint.parent.map_or(index != 0, |parent| parent >= index)
                || !valid_pose(joint.pose())
                || !valid_name(&joint.name)
                || !joints.insert(joint.name.as_str())
            {
                return Err("Неверный скелет движения".into());
            }
        }
        let mut names = BTreeSet::new();
        let mut buffers = BTreeSet::new();
        let mut position = 0;
        for motion in &self.motions {
            if motion.offset != position
                || !(1..=MAX_FRAMES).contains(&motion.frames)
                || motion.bytes != motion.frames as u64 * FRAME_BYTES as u64
                || motion.stored_frames == 0
                || motion.stored_frames > motion.frames - usize::from(motion.looped)
                || motion.original_rate != 30
                || !valid_hash(&motion.sha256)
                || motion.names.is_empty()
                || motion
                    .names
                    .iter()
                    .any(|name| !valid_name(name) || !names.insert(name))
                || motion.source_buffers.is_empty()
                || motion
                    .source_buffers
                    .iter()
                    .any(|hash| !valid_hash(hash) || !buffers.insert(hash))
            {
                return Err("Повреждена запись движения".into());
            }
            position = position
                .checked_add(motion.bytes)
                .ok_or("Переполнение смещения движения")?;
        }
        if position != data_len
            || names.len() != self.source_packages
            || buffers.len() != self.distinct_source_buffers
        {
            return Err("Индекс и файл движений расходятся".into());
        }
        Ok(())
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 240 && !name.chars().any(char::is_control)
}

fn valid_pose(pose: Pose) -> bool {
    pose.rotation.is_finite()
        && (pose.rotation.length_squared() - 1.0).abs() <= 0.0002
        && pose.position.is_finite()
}
