//! Read original timed ANP3 tracks with the checked binding of the selected skin.

use super::Result;
use bevy::{math::Affine3A, prelude::*};
use oren_characters::animation::supplied_motion::{
    IFP_DATA_PATH, IFP_DATA_SHA, IFP_INDEX_PATH, IFP_INDEX_SHA,
};
use oren_characters::supplied_skins::Source;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

const MAX_INDEX: u64 = 4 * 1024 * 1024;
const MAX_DATA: u64 = 256 * 1024 * 1024;
const MAX_KEYS: usize = 20_001;

#[derive(Clone, Deserialize)]
pub(super) struct Bone {
    tag: u16,
    pub node: String,
    default_translation: [f32; 3],
    parent_from_motion: [f32; 16],
    motion_from_target: [f32; 16],
    #[serde(default)]
    preview_affine: Option<PreviewAffineBone>,
}

#[derive(Clone, Deserialize)]
struct PreviewAffineBone {
    #[serde(default)]
    default_translation: Option<[f32; 3]>,
    parent_from_motion: [f32; 16],
    motion_from_target: [f32; 16],
}

impl Bone {
    fn affine_pose(&self, key: Key) -> Result<Affine3A> {
        let bases = self
            .preview_affine
            .as_ref()
            .ok_or("Нет аффинной привязки ANP3")?;
        let translation = if self.tag == 0 { key.translation } else { None }.unwrap_or_else(|| {
            Vec3::from(
                bases
                    .default_translation
                    .unwrap_or(self.default_translation),
            )
        });
        let animated = Affine3A::from_rotation_translation(key.rotation, translation);
        let apply = |basis| Affine3A::from_mat4(Mat4::from_cols_array(basis));
        let pose = apply(&bases.parent_from_motion) * animated * apply(&bases.motion_from_target);
        if !pose.is_finite() || pose.matrix3.determinant() <= 0.0 {
            return Err("Некорректная аффинная поза ANP3".into());
        }
        Ok(pose)
    }

    pub(super) fn uses_affine_preview(bindings: &[Self]) -> bool {
        bindings
            .first()
            .is_some_and(|bone| bone.preview_affine.is_some())
    }

    fn pose(&self, key: Key) -> Result<(Quat, Vec3)> {
        // Child translations can encode another character's proportions.
        // Keep the target skeleton's offsets and apply the authored root path.
        let position = if self.tag == 0 { key.translation } else { None }
            .unwrap_or_else(|| Vec3::from(self.default_translation));
        let orient = Affine3A::from_rotation_translation(key.rotation, position);
        let apply = |basis| Affine3A::from_mat4(Mat4::from_cols_array(basis));
        let pose = apply(&self.parent_from_motion) * orient * apply(&self.motion_from_target);
        let (scale, rotation, position) = pose.to_scale_rotation_translation();
        if !pose.is_finite() || (scale - Vec3::ONE).abs().max_element() > 0.000_1 {
            return Err("Не удалось преобразовать исходный ключ ANP3".into());
        }
        Ok((rotation.normalize(), position))
    }
}

#[derive(Deserialize)]
struct Profile {
    skin: String,
    joints: Vec<Bone>,
}

#[derive(Deserialize)]
pub(super) struct Motion {
    pub aliases: Vec<String>,
    offset: u64,
    bytes: usize,
    sha256: String,
    first_seconds: f32,
    last_seconds: f32,
}

impl Motion {
    pub fn duration(&self) -> f32 {
        self.last_seconds - self.first_seconds
    }
}

#[derive(Deserialize)]
struct Manifest {
    version: u16,
    profiles: Vec<Profile>,
    data_bytes: u64,
    data_sha256: String,
    motions: Vec<Motion>,
}

pub(super) struct Bank {
    asset_root: PathBuf,
    manifest: Manifest,
    keys: File,
}

impl Bank {
    pub fn open(root: &Path) -> Result<Self> {
        let root = root.canonicalize()?;
        let assets = root.join("assets").canonicalize()?;
        if !assets.starts_with(&root) {
            return Err("Папка анимаций находится вне игры".into());
        }
        let open = |relative: &str| -> Result<File> {
            let path = assets.join(relative).canonicalize()?;
            if !path.starts_with(&assets) {
                return Err("Файл анимаций ANP3 находится вне ассетов".into());
            }
            Ok(File::open(path)?)
        };
        let mut bytes = Vec::new();
        open(IFP_INDEX_PATH)?
            .take(MAX_INDEX + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_INDEX || digest(&bytes) != IFP_INDEX_SHA {
            return Err("Изменился проверенный каталог ANP3".into());
        }
        let manifest: Manifest = serde_json::from_slice(&bytes)?;
        let keys = open(IFP_DATA_PATH)?;
        let size = keys.metadata()?.len();
        if manifest.version != 1
            || manifest.data_sha256 != IFP_DATA_SHA
            || manifest.data_bytes != size
            || size > MAX_DATA
            || manifest.profiles.len() != 2
        {
            return Err("Некорректный размер или версия банка ANP3".into());
        }
        Ok(Self {
            asset_root: assets,
            manifest,
            keys,
        })
    }

    pub fn motions(&self) -> &[Motion] {
        &self.manifest.motions
    }

    pub fn joints(&self, skin: &str) -> Result<&[Bone]> {
        let joints = self
            .manifest
            .profiles
            .iter()
            .find(|profile| profile.skin == skin)
            .ok_or("Нет проверенной привязки ANP3 для выбранного скина")?
            .joints
            .as_slice();
        validate_joints(joints)?;
        Ok(joints)
    }

    pub fn joints_for(&self, source: &Source) -> Result<Vec<Bone>> {
        let Some(expected) = source.ifp_profile_sha else {
            return Ok(self.joints(source.id)?.to_vec());
        };
        let path = self
            .asset_root
            .join(format!(
                "characters/supplied/ifp/profiles/{}.json",
                source.id
            ))
            .canonicalize()?;
        if !path.starts_with(&self.asset_root) {
            return Err("Привязка ANP3 находится вне ассетов".into());
        }
        const MAX_PROFILE: u64 = 64 * 1024;
        let mut data = Vec::new();
        File::open(path)?
            .take(MAX_PROFILE + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > MAX_PROFILE || digest(&data) != expected {
            return Err("Изменилась проверенная привязка ANP3".into());
        }
        let profile: Profile = serde_json::from_slice(&data)?;
        if profile.skin != source.id {
            return Err("Привязка ANP3 принадлежит другому скину".into());
        }
        validate_joints(&profile.joints)?;
        Ok(profile.joints)
    }

    pub fn read(&mut self, index: usize) -> Result<Clip> {
        let motion = self
            .motions()
            .get(index)
            .ok_or("Нет исходного движения ANP3")?;
        const MAX_CLIP: usize = 32 * MAX_KEYS * 32 + 32 * 7 + 2;
        if !(2..=MAX_CLIP).contains(&motion.bytes)
            || !motion.first_seconds.is_finite()
            || !motion.last_seconds.is_finite()
            || motion.last_seconds < motion.first_seconds
        {
            return Err("Неверный размер или длительность движения ANP3".into());
        }
        let expected = motion.sha256.clone();
        let offset = motion.offset;
        let (first, last) = (motion.first_seconds, motion.last_seconds);
        let mut bytes = vec![0; motion.bytes];
        self.keys.seek(SeekFrom::Start(offset))?;
        self.keys.read_exact(&mut bytes)?;
        if digest(&bytes) != expected {
            return Err("Повреждены исходные ключи движения ANP3".into());
        }
        Clip::decode(&bytes, first, last)
    }
}

fn validate_joints(joints: &[Bone]) -> Result<()> {
    let affine = Bone::uses_affine_preview(joints);
    let valid_matrix = |values: &[f32; 16]| {
        let matrix = Mat4::from_cols_array(values);
        matrix.is_finite()
            && matrix.row(3) == Vec4::W
            && Affine3A::from_mat4(matrix).matrix3.determinant() > 0.0
    };
    if joints.len() != 32
        || !joints.windows(2).all(|pair| pair[0].tag < pair[1].tag)
        || !joints.iter().all(|bone| match &bone.preview_affine {
            None => !affine,
            Some(basis) => {
                affine
                    && basis
                        .default_translation
                        .is_none_or(|value| Vec3::from_array(value).is_finite())
                    && valid_matrix(&basis.parent_from_motion)
                    && valid_matrix(&basis.motion_from_target)
            }
        })
    {
        return Err("Неверный набор собственных костей ANP3".into());
    }
    Ok(())
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Clone, Copy)]
struct Key {
    time: f32,
    rotation: Quat,
    translation: Option<Vec3>,
}

struct Track {
    tag: u16,
    keys: Vec<Key>,
}

impl Track {
    fn sample(&self, seconds: f32) -> Key {
        let next = self.keys.partition_point(|key| key.time <= seconds);
        let first = self.keys[next.saturating_sub(1)];
        let Some(&next) = self.keys.get(next) else {
            return first;
        };
        // Enter at the first key of a repeated time, then use the last
        // authored key at that exact timestamp and when leaving it.
        if seconds <= first.time {
            return first;
        }
        let weight = ((seconds - first.time) / (next.time - first.time)).clamp(0.0, 1.0);
        Key {
            time: seconds,
            rotation: first.rotation.slerp(next.rotation, weight).normalize(),
            translation: first
                .translation
                .zip(next.translation)
                .map(|(a, b)| a.lerp(b, weight)),
        }
    }
}

pub(super) struct Clip {
    tracks: Vec<Track>,
    first: f32,
    last: f32,
}

impl Clip {
    fn decode(bytes: &[u8], first: f32, last: f32) -> Result<Self> {
        let mut input = KeyReader(bytes);
        let count = usize::from(u16::from_le_bytes(input.take()?));
        if !(1..=32).contains(&count) {
            return Err("Неверное число дорожек ANP3".into());
        }
        let mut tracks = Vec::<Track>::with_capacity(count);
        for _ in 0..count {
            let tag = u16::from_le_bytes(input.take()?);
            let count = u32::from_le_bytes(input.take()?) as usize;
            let [translation] = input.take()?;
            if !(1..=MAX_KEYS).contains(&count)
                || translation > 1
                || tracks.last().is_some_and(|track| track.tag >= tag)
            {
                return Err("Неверная структура движения ANP3".into());
            }
            let mut keys = Vec::<Key>::with_capacity(count);
            for _ in 0..count {
                let time = input.scalar()?;
                let rotation = Quat::from_array(input.scalars()?);
                let translation = if translation == 1 {
                    Some(Vec3::from_array(input.scalars()?))
                } else {
                    None
                };
                if !(first..=last).contains(&time)
                    || (rotation.length_squared() - 1.0).abs() > 0.001
                    || keys.last().is_some_and(|key| key.time > time)
                {
                    return Err("Ключи ANP3 содержат неверное время или поворот".into());
                }
                keys.push(Key {
                    time,
                    rotation,
                    translation,
                });
            }
            tracks.push(Track { tag, keys });
        }
        if !input.0.is_empty() {
            return Err("После движения ANP3 остались лишние данные".into());
        }
        Ok(Self {
            tracks,
            first,
            last,
        })
    }

    pub(super) fn evaluate_affine(
        &self,
        seconds: f32,
        bindings: &[Bone],
    ) -> Result<Vec<(usize, Affine3A)>> {
        if !seconds.is_finite() {
            return Err("Недопустимое время ANP3".into());
        }
        let seconds = (self.first + seconds).clamp(self.first, self.last);
        self.tracks
            .iter()
            .map(|track| {
                let index = bindings
                    .binary_search_by_key(&track.tag, |bone| bone.tag)
                    .map_err(|_| "В исходном скине нет кости из ANP3")?;
                Ok((index, bindings[index].affine_pose(track.sample(seconds))?))
            })
            .collect()
    }

    pub fn evaluate(&self, seconds: f32, bindings: &[Bone]) -> Result<Vec<(usize, Quat, Vec3)>> {
        if !seconds.is_finite() {
            return Err("Недопустимое время ANP3".into());
        }
        let seconds = (self.first + seconds).clamp(self.first, self.last);
        self.tracks
            .iter()
            .map(|track| {
                let index = bindings
                    .binary_search_by_key(&track.tag, |bone| bone.tag)
                    .map_err(|_| "В исходном скине нет кости из ANP3")?;
                let (rotation, position) = bindings[index].pose(track.sample(seconds))?;
                Ok((index, rotation, position))
            })
            .collect()
    }
}

struct KeyReader<'a>(&'a [u8]);

impl KeyReader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (block, remaining) = self
            .0
            .split_at_checked(N)
            .ok_or("Обрезанное значение ANP3")?;
        self.0 = remaining;
        Ok(block.try_into()?)
    }

    fn scalar(&mut self) -> Result<f32> {
        let number = f32::from_le_bytes(self.take()?);
        if !number.is_finite() {
            return Err("Нечисловое значение исходного ключа ANP3".into());
        }
        Ok(number)
    }

    fn scalars<const N: usize>(&mut self) -> Result<[f32; N]> {
        let mut result = [0.0; N];
        for number in &mut result {
            *number = self.scalar()?;
        }
        Ok(result)
    }
}
