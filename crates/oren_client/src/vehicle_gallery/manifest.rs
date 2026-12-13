use super::{Result, scene::paint::supports_stock_color};
mod collection;
#[path = "../../../../data/vehicles/cybertruck_family.rs"]
pub(super) mod cybertruck_family;
mod images;
mod multicatalog;
use bevy::prelude::Vec3;
pub(super) use collection::Catalog;
use cybertruck_family as cybertruck;
use oren_vehicles::{PartId, TuningSlot, VehicleCatalog, VehicleId};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

const MAX_INDEX: usize = 2 * 1024 * 1024;
const MAX_GLB: usize = 32 * 1024 * 1024;
pub(super) const MAX_NODES: usize = 2048;
const ORIGINAL_SOURCE: &str = "orenburg-original-vehicle";
const ORIGINAL_LICENSE: &str = "MIT OR Apache-2.0";
const SUPPLIED_SOURCE: &str = "user-supplied-vehicle";
const SUPPLIED_LICENSE: &str = "Permission granted by the asset author";

fn valid_provenance(version: u16, source: &str, license: &str) -> bool {
    (source == ORIGINAL_SOURCE && license == ORIGINAL_LICENSE)
        || (matches!(version, 3 | 4) && source == SUPPLIED_SOURCE && license == SUPPLIED_LICENSE)
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Hardpoint {
    pub name: String,
    pub parent: String,
    pub position: [f32; 3],
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Model {
    pub path: String,
    pub sha256: String,
    pub bytes: usize,
    pub triangles: usize,
    pub bounds: [[f32; 3]; 2],
    pub hardpoints: Vec<Hardpoint>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Vehicle {
    pub id: VehicleId,
    pub name: String,
    pub definition: String,
    pub model: Model,
    #[serde(default)]
    pub slot_labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Part {
    pub id: PartId,
    pub name: String,
    pub slot: String,
    pub mount: String,
    pub fit: String,
    pub replace_nodes: Vec<String>,
    pub model: Model,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Index {
    pub version: u16,
    pub source: String,
    pub license: String,
    pub vehicle: Vehicle,
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug)]
pub(super) struct Node {
    pub parent: Option<String>,
    pub translation: Vec3,
    pub mesh: bool,
}

#[derive(Clone, Debug)]
pub(super) struct VerifiedModel {
    pub metadata: Model,
    pub nodes: BTreeMap<String, Node>,
    pub fits: Vec<String>,
    pub paint_available: bool,
}

pub(super) struct Entry {
    pub root: PathBuf,
    pub index: Index,
    pub definitions: VehicleCatalog,
    pub stock: VerifiedModel,
    pub parts: BTreeMap<PartId, VerifiedModel>,
}

pub(super) fn slot_name(slot: TuningSlot) -> &'static str {
    slot.asset_key()
}

fn read(path: &Path, maximum: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .take(maximum as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > maximum {
        return Err("Файл витрины превышает допустимый размер".into());
    }
    Ok(bytes)
}

fn valid_slot_labels(labels: &BTreeMap<String, String>, parts: &[Part]) -> bool {
    labels.iter().all(|(slot, label)| {
        parts.iter().any(|part| part.slot == *slot)
            && !label.trim().is_empty()
            && label.chars().count() <= 40
            && !label.chars().any(char::is_control)
            && !label.contains("##")
    })
}

/// No absolute/ADS/parent paths; canonical containment rejects redirected assets.
fn file(root: &Path, relative: &str) -> Result<PathBuf> {
    if relative.is_empty()
        || relative.len() > 240
        || relative.contains(['\\', ':', '#'])
        || relative
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        || Path::new(relative)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("Небезопасный путь ресурса витрины".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    require_z(&root)?;
    let path = root
        .join(relative)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !path.starts_with(&root) || !path.is_file() {
        return Err("Ресурс вышел за корень каталога".into());
    }
    Ok(path)
}

impl Entry {
    pub(super) fn user_supplied(&self) -> bool {
        self.index.source == SUPPLIED_SOURCE
    }

    fn load(game_root: &Path, index: Index, definition_pin: Option<(&str, usize)>) -> Result<Self> {
        if !valid_slot_labels(&index.vehicle.slot_labels, &index.parts) {
            return Err("Неверные названия доступных видов тюнинга".into());
        }
        let root = game_root.canonicalize().map_err(|e| e.to_string())?;
        require_z(&root)?;
        if !matches!(index.version, 1..=4)
            || !valid_provenance(index.version, &index.source, &index.license)
            || index.parts.len() > 64
            || !index.vehicle.definition.starts_with("vehicles/")
        {
            return Err("Неизвестный каталог оригинальной витрины".into());
        }
        let definition_bytes = read(
            &file(&root.join("data"), &index.vehicle.definition)?,
            oren_vehicles::MAX_CATALOG_BYTES,
        )?;
        if let Some((hash, bytes)) = definition_pin
            && (definition_bytes.len() != bytes
                || format!("{:x}", Sha256::digest(&definition_bytes)) != hash)
        {
            return Err("RON автомобиля не прошёл проверку размера/SHA-256".into());
        }
        let text = String::from_utf8(definition_bytes).map_err(|e| e.to_string())?;
        let definitions = VehicleCatalog::from_ron(&text).map_err(|e| e.to_string())?;
        let vehicle = definitions
            .vehicle(&index.vehicle.id)
            .ok_or("Автомобиль не объявлен в RON")?;
        if definitions.vehicles().count() != 1
            || definitions.parts().count() != index.parts.len()
            || vehicle.name != index.vehicle.name
        {
            return Err("RON и подготовленный каталог расходятся".into());
        }
        let allow_images = index.source == SUPPLIED_SOURCE;
        let stock = verify(
            &root,
            &index.vehicle.model,
            index.vehicle.id.as_str(),
            "ground_center",
            allow_images,
        )?;
        if vehicle
            .mounts
            .iter()
            .any(|mount| !stock.fits.iter().any(|fit| fit == mount.fit.as_str()))
        {
            return Err("GLB не объявляет интерфейс крепления из RON".into());
        }
        let mut parts = BTreeMap::new();
        let mut replaced = BTreeSet::new();
        for part in &index.parts {
            let definition = definitions
                .part(&part.id)
                .ok_or("Деталь не объявлена в RON")?;
            let mount = vehicle
                .mounts
                .iter()
                .find(|m| m.slot == definition.slot)
                .ok_or("Нет крепления в RON")?;
            if part.name != definition.name
                || part.slot != slot_name(definition.slot)
                || part.mount != mount.id.as_str()
                || part.fit != definition.fit.as_str()
                || !definition.vehicles.contains(&vehicle.id)
            {
                return Err("Метаданные детали расходятся с RON".into());
            }
            let model = verify_fitted_part(&root, &stock, part, allow_images)?;
            for name in &part.replace_nodes {
                // Different variants of the SAME slot may replace the same stock node.
                if replaced
                    .iter()
                    .any(|(n, slot)| n == name && *slot != definition.slot)
                {
                    return Err("Разные слоты скрывают одну штатную деталь".into());
                }
                replaced.insert((name.clone(), definition.slot));
            }
            if parts.insert(part.id.clone(), model).is_some() {
                return Err("Повтор ID детали".into());
            }
        }
        for mount in &vehicle.mounts {
            if !stock.nodes.contains_key(mount.id.as_str()) {
                return Err("Нет одного из объявленных креплений".into());
            }
        }
        Ok(Self {
            root,
            index,
            definitions,
            stock,
            parts,
        })
    }

    pub fn part(&self, id: &PartId) -> Result<&Part> {
        self.index
            .parts
            .iter()
            .find(|p| &p.id == id)
            .ok_or_else(|| "Нет подготовленной детали".into())
    }

    pub fn recheck(&self, model: &VerifiedModel) -> Result {
        let _ = verified_bytes(&self.root, &model.metadata)?;
        Ok(())
    }
}

fn require_z(path: &Path) -> Result {
    use std::path::Prefix;
    match path.components().next() {
        Some(Component::Prefix(prefix))
            if matches!(
                prefix.kind(),
                Prefix::Disk(b'Z' | b'z' | b'F' | b'f')
                    | Prefix::VerbatimDisk(b'Z' | b'z' | b'F' | b'f')
            ) =>
        {
            Ok(())
        }
        _ => Err("Ресурсы витрины должны находиться на диске Z".into()),
    }
}

fn validate_replacements(part: &Part, slot: TuningSlot, stock: &VerifiedModel) -> Result {
    let full_square_hood = slot == TuningSlot::Hood
        && part.id.as_str() == "g63_w464_hood1"
        && part.fit == "g63_w464_square_hood"
        && part.mount == "mount_hood"
        && stock.metadata.sha256
            == "99ebcbe1b6bf47fb4d2b12edeb0862343b047f60c6d688187ead85a1c74bd073"
        && part.model.sha256 == "e785f994483579e4a361052a0bc69261a3ba1b7008e4ac28df8ab6aed20cfc42";
    let allowed = if full_square_hood {
        let child = |name, mesh| {
            stock
                .nodes
                .get(name)
                .is_some_and(|node| node.parent.as_deref() == Some("hood") && node.mesh == mesh)
        };
        if !stock
            .nodes
            .get("hood")
            .is_some_and(|node| node.parent.as_deref() == Some("body") && !node.mesh)
            || !child("hood_shell", true)
            || !child("mount_hood", false)
        {
            return Err("Неверный шарнир и крепление капота W464".into());
        }
        &["hood_shell"][..]
    } else {
        slot.stock_replacements_for(
            stock
                .nodes
                .get(TuningSlot::STOCK_SIDE_SKIRTS)
                .is_some_and(|node| node.mesh),
        )
    };
    let names: BTreeSet<_> = part.replace_nodes.iter().map(String::as_str).collect();
    if names.len() != part.replace_nodes.len()
        || names != allowed.iter().copied().collect()
        || names
            .iter()
            .any(|name| stock.nodes.get(*name).is_none_or(|node| !node.mesh))
    {
        return Err("Неверный список заменяемых штатных узлов".into());
    }
    Ok(())
}

fn verified_bytes(root: &Path, metadata: &Model) -> Result<Vec<u8>> {
    if metadata.bytes < 20
        || metadata.bytes > MAX_GLB
        || metadata.hardpoints.len() > MAX_NODES
        || metadata.triangles == 0
        || metadata.sha256.len() != 64
        || !metadata.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        || !metadata.path.starts_with("vehicles/")
        || !metadata.path.ends_with(".glb")
        || metadata.bounds.iter().flatten().any(|x| !x.is_finite())
        || (0..3).any(|i| metadata.bounds[0][i] >= metadata.bounds[1][i])
    {
        return Err("Некорректные границы/метаданные GLB".into());
    }
    let bytes = read(&file(&root.join("assets"), &metadata.path)?, MAX_GLB)?;
    if bytes.len() != metadata.bytes || format!("{:x}", Sha256::digest(&bytes)) != metadata.sha256 {
        return Err("GLB не прошёл проверку размера/SHA-256".into());
    }
    Ok(bytes)
}

fn word(bytes: &[u8], offset: usize) -> Result<usize> {
    let value: [u8; 4] = bytes
        .get(offset..offset + 4)
        .ok_or("Обрезанный GLB")?
        .try_into()
        .map_err(|_| "Обрезанный GLB")?;
    Ok(u32::from_le_bytes(value) as usize)
}

fn verify(
    root: &Path,
    metadata: &Model,
    id: &str,
    origin: &str,
    allow_images: bool,
) -> Result<VerifiedModel> {
    let bytes = verified_bytes(root, metadata)?;
    if bytes.get(..4) != Some(b"glTF")
        || word(&bytes, 4)? != 2
        || word(&bytes, 8)? != bytes.len()
        || word(&bytes, 16)? != 0x4e4f534a
    {
        return Err("Неверный заголовок GLB".into());
    }
    let length = word(&bytes, 12)?;
    if length > MAX_INDEX || !length.is_multiple_of(4) {
        return Err("Неверный JSON GLB".into());
    }
    let value: Value =
        serde_json::from_slice(bytes.get(20..20 + length).ok_or("Обрезанный JSON GLB")?)
            .map_err(|e| e.to_string())?;
    if value.get("skins").is_some()
        || value.get("animations").is_some()
        || value["buffers"]
            .as_array()
            .is_none_or(|a| a.len() != 1 || a[0].get("uri").is_some())
    {
        return Err("Витрина ожидает самостоятельную статическую GLB-модель".into());
    }
    images::verify(&value, &bytes, 20 + length, allow_images)?;
    let nodes = parse_nodes(&value, id, origin)?;
    let mut fits: Vec<String> =
        serde_json::from_value(value["nodes"][0]["extras"]["fit_profiles"].clone())
            .map_err(|e| e.to_string())?;
    if fits.is_empty()
        || fits.len() > TuningSlot::ALL.len() + 1
        || fits.iter().collect::<BTreeSet<_>>().len() != fits.len()
        || fits.iter().any(|fit| fit.is_empty() || fit.len() > 64)
    {
        return Err("Неверный список интерфейсов GLB".into());
    }
    let mut seen = BTreeSet::new();
    for point in &metadata.hardpoints {
        if !seen.insert(&point.name) || !point.position.iter().all(|x| x.is_finite()) {
            return Err("Некорректный hardpoint".into());
        }
        let node = nodes
            .get(&point.name)
            .ok_or("Hardpoint отсутствует в GLB")?;
        if node.parent.as_deref() != Some(point.parent.as_str()) || node.mesh {
            return Err("Родитель/тип hardpoint расходится с GLB".into());
        }
        let mut current = Some(point.name.as_str());
        let mut position = Vec3::ZERO;
        while let Some(name) = current {
            let node = nodes.get(name).ok_or("Нет родителя hardpoint")?;
            position += node.translation;
            current = node.parent.as_deref();
        }
        if position.distance(Vec3::from_array(point.position)) > 1e-5 {
            return Err("Положение hardpoint расходится с GLB".into());
        }
    }
    // This exact original body predates the shared kit's name. The verified
    // wheels use the same mounting plane and centres at all four stock nodes.
    if id == cybertruck::STOCK_ID
        && cybertruck::is_finish(id, &metadata.sha256)
        && fits.iter().any(|fit| fit == cybertruck::STOCK_FIT)
        && metadata.hardpoints.iter().any(|point| {
            point.name == cybertruck::WHEEL_MOUNT
                && point.parent == "body"
                && point.position == [0.0; 3]
        })
    {
        fits.push(cybertruck::SEASONAL_ID.to_owned());
    }
    Ok(VerifiedModel {
        metadata: metadata.clone(),
        nodes,
        fits,
        paint_available: has_painted_primitive(&value, &metadata.sha256),
    })
}

fn has_painted_primitive(model: &Value, sha: &str) -> bool {
    model["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| indexed_value(&model["meshes"], &node["mesh"]))
        .filter_map(|mesh| mesh["primitives"].as_array())
        .flatten()
        .filter_map(|primitive| indexed_value(&model["materials"], &primitive["material"]))
        .filter_map(|material| material["name"].as_str())
        .any(|name| supports_stock_color(name, sha))
}

fn indexed_value<'a>(values: &'a Value, index: &Value) -> Option<&'a Value> {
    values.get(usize::try_from(index.as_u64()?).ok()?)
}

pub(super) fn verify_world_model(
    root: &Path,
    model: &Model,
    id: &VehicleId,
) -> Result<VerifiedModel> {
    verify(root, model, id.as_str(), "ground_center", true)
}

pub(super) fn verify_fitted_part(
    root: &Path,
    stock: &VerifiedModel,
    part: &Part,
    allow_images: bool,
) -> Result<VerifiedModel> {
    let slot = TuningSlot::ALL
        .into_iter()
        .find(|slot| slot_name(*slot) == part.slot)
        .ok_or("Неизвестный слот детали")?;
    if !stock
        .metadata
        .hardpoints
        .iter()
        .any(|point| point.name == part.mount)
        || !stock.fits.contains(&part.fit)
    {
        return Err("Нет подтверждённого крепления в штатном GLB".into());
    }
    validate_replacements(part, slot, stock)?;
    let model = verify(
        root,
        &part.model,
        part.id.as_str(),
        "mount_relative",
        allow_images,
    )?;
    if model.fits.as_slice() != [part.fit.as_str()] {
        return Err("GLB детали объявляет другой интерфейс".into());
    }
    Ok(model)
}

fn parse_nodes(value: &Value, id: &str, origin: &str) -> Result<BTreeMap<String, Node>> {
    let raw = value["nodes"].as_array().ok_or("Нет GLB nodes")?;
    if raw.is_empty()
        || raw.len() > MAX_NODES
        || value["scene"] != 0
        || value["scenes"][0]["nodes"] != serde_json::json!([0])
        || value["scenes"][0].get("name").is_some()
        || raw[0]["name"] != id
        || raw[0]["extras"]["origin"] != origin
        || raw[0]["extras"]["units"] != "metres"
        || raw[0]["extras"]["forward"] != serde_json::json!([0, 0, -1])
        || raw[0]["extras"]["right"] != serde_json::json!([1, 0, 0])
        || raw[0]["extras"]["up"] != serde_json::json!([0, 1, 0])
    {
        return Err("Неверная корневая сцена/система координат GLB".into());
    }
    let mut parents = vec![None; raw.len()];
    for (index, node) in raw.iter().enumerate() {
        if let Some(children) = node.get("children") {
            for child in children.as_array().ok_or("Неверный список детей")? {
                let child = child.as_u64().ok_or("Неверный индекс ребёнка")? as usize;
                if child <= index || child >= raw.len() || parents[child].replace(index).is_some() {
                    return Err("Цикл/повтор родителя GLB".into());
                }
            }
        }
    }
    let mut nodes = BTreeMap::new();
    for (index, node) in raw.iter().enumerate() {
        let name = node["name"].as_str().ok_or("Нет имени узла GLB")?;
        if name.is_empty()
            || name.len() > 96
            || name.chars().any(char::is_control)
            || (index != 0 && parents[index].is_none())
            || node.get("matrix").is_some()
            || node.get("rotation").is_some()
            || node.get("scale").is_some()
        {
            return Err("Неподдерживаемое имя/преобразование узла GLB".into());
        }
        let translation: [f32; 3] = match node.get("translation") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|e| e.to_string())?,
            None => [0.0; 3],
        };
        if !translation.iter().all(|x| x.is_finite()) {
            return Err("Нечисловой pivot GLB".into());
        }
        let parent = parents[index].map(|p| raw[p]["name"].as_str().unwrap_or("").to_owned());
        let mesh = match node.get("mesh") {
            None => false,
            Some(mesh) => {
                let index = mesh.as_u64().ok_or("Неверный mesh index")? as usize;
                if value["meshes"].as_array().is_none_or(|m| index >= m.len()) {
                    return Err("Нет mesh узла".into());
                }
                true
            }
        };
        if nodes
            .insert(
                name.to_owned(),
                Node {
                    parent,
                    translation: Vec3::from_array(translation),
                    mesh,
                },
            )
            .is_some()
        {
            return Err("Повтор имени GLB".into());
        }
    }
    Ok(nodes)
}
