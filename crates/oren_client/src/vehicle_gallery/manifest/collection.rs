//! Small legacy catalogs verify every entry eagerly. Fleet catalogs verify the
//! selected file set in full before allowing it to replace the active model.
use super::*;
use std::ops::Deref;

pub(in crate::vehicle_gallery) struct Catalog {
    active: Entry,
    others: BTreeMap<VehicleId, Entry>,
    deferred: BTreeMap<VehicleId, Deferred>,
}

struct Deferred {
    index: Index,
    hash: String,
    bytes: usize,
}

impl Deferred {
    fn verify(&self, root: &Path) -> Result<Entry> {
        Entry::load(root, self.index.clone(), Some((&self.hash, self.bytes)))
    }

    fn user_supplied(&self) -> bool {
        self.index.source == SUPPLIED_SOURCE
    }
}

impl Deref for Catalog {
    type Target = Entry;
    fn deref(&self) -> &Entry {
        &self.active
    }
}

impl Catalog {
    fn source(&self, id: &VehicleId) -> Option<&Index> {
        self.entry(id)
            .ok()
            .map(|entry| &entry.index)
            .or_else(|| self.deferred.get(id).map(|record| &record.index))
    }

    pub fn world_model(&self, id: &VehicleId) -> Result<(PathBuf, Model)> {
        let source = self
            .source(id)
            .ok_or("В установленном каталоге отсутствует штатный кузов")?;
        Ok((self.active.root.clone(), source.vehicle.model.clone()))
    }

    pub fn world_parts(
        &self,
        id: &VehicleId,
        parts: &[String],
    ) -> Result<(PathBuf, Vec<Part>, bool)> {
        let source = self
            .source(id)
            .ok_or("В установленном каталоге отсутствует штатный кузов")?;
        let selected = parts
            .iter()
            .map(|id| {
                source
                    .parts
                    .iter()
                    .find(|part| part.id.as_str() == id)
                    .cloned()
                    .ok_or_else(|| format!("Деталь {id} отсутствует в установленном каталоге"))
            })
            .collect::<Result<_>>()?;
        Ok((
            self.active.root.clone(),
            selected,
            source.source == SUPPLIED_SOURCE,
        ))
    }

    pub fn load(game_root: &Path) -> Result<Self> {
        let bytes = read(
            &file(&game_root.join("assets"), "vehicles/catalog.json")?,
            multicatalog::MAX_FLEET_INDEX,
        )?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let mut entries = BTreeMap::new();
        let mut deferred = BTreeMap::new();
        match value.get("version").and_then(Value::as_u64) {
            Some(1) => {
                // Retain the original strict v1 schema and every previous byte,
                // geometry, mount and replacement check for existing installs.
                if bytes.len() > MAX_INDEX {
                    return Err("Файл витрины превышает допустимый размер".into());
                }
                let index: Index = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                let entry = Entry::load(game_root, index, None)?;
                entries.insert(entry.index.vehicle.id.clone(), entry);
            }
            Some(2..=4) => {
                let index = multicatalog::parse(&bytes)?;
                for vehicle in index.vehicles {
                    let (source, license) = vehicle.provenance.map_or_else(
                        || (index.source.clone(), index.license.clone()),
                        |record| (record.source, record.license),
                    );
                    let record = Deferred {
                        hash: vehicle.definition_sha256,
                        bytes: vehicle.definition_bytes,
                        index: Index {
                            version: index.version,
                            source,
                            license,
                            vehicle: Vehicle {
                                id: vehicle.id,
                                name: vehicle.name,
                                definition: vehicle.definition,
                                model: vehicle.model,
                                slot_labels: vehicle.slot_labels,
                            },
                            parts: vehicle.parts,
                        },
                    };
                    let id = record.index.vehicle.id.clone();
                    if index.version == 4 {
                        deferred.insert(id, record);
                    } else {
                        entries.insert(id, record.verify(game_root)?);
                    }
                }
            }
            _ => return Err("Неподдерживаемая версия каталога витрины".into()),
        }
        let default = VehicleId::new("oren_s1").map_err(|e| e.to_string())?;
        let active = if let Some(entry) = entries.remove(&default) {
            entry
        } else if let Some(record) = deferred
            .remove(&default)
            .or_else(|| deferred.pop_first().map(|(_, record)| record))
        {
            record.verify(game_root)?
        } else {
            entries.pop_first().ok_or("Пустой каталог витрины")?.1
        };
        Ok(Self {
            active,
            others: entries,
            deferred,
        })
    }

    pub fn entry(&self, id: &VehicleId) -> Result<&Entry> {
        if &self.active.index.vehicle.id == id {
            Ok(&self.active)
        } else {
            self.others
                .get(id)
                .ok_or_else(|| "Нет проверенного автомобиля".into())
        }
    }

    pub fn vehicle_metadata(&self, id: &VehicleId) -> Option<&Vehicle> {
        self.source(id).map(|index| &index.vehicle)
    }
    pub fn vehicles(&self) -> Vec<&Vehicle> {
        let mut entries: Vec<_> = std::iter::once(&self.active)
            .chain(self.others.values())
            .map(|entry| &entry.index.vehicle)
            .chain(self.deferred.values().map(|record| &record.index.vehicle))
            .collect();
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        entries
    }

    /// The ordinary showroom exposes the supplied collection when it is installed.
    pub fn prefer_supplied(&mut self) -> Result {
        if !self.active.user_supplied() {
            let selected = self
                .others
                .iter()
                .find(|(_, entry)| entry.user_supplied())
                .map(|(id, _)| id)
                .or_else(|| {
                    self.deferred
                        .iter()
                        .find(|(id, record)| id.as_str() == "napier" && record.user_supplied())
                        .or_else(|| {
                            self.deferred
                                .iter()
                                .find(|(_, record)| record.user_supplied())
                        })
                        .map(|(id, _)| id)
                });
            if let Some(id) = selected.cloned() {
                self.activate(&id)?;
            }
        }
        if self.active.user_supplied() {
            self.others.retain(|_, entry| entry.user_supplied());
            self.deferred.retain(|_, record| record.user_supplied());
        }
        Ok(())
    }

    pub fn contains(&self, id: &VehicleId) -> bool {
        &self.active.index.vehicle.id == id
            || self.others.contains_key(id)
            || self.deferred.contains_key(id)
    }

    pub fn verify_selection(&mut self, id: &VehicleId) -> Result {
        if let Some(record) = self.deferred.get(id) {
            let entry = record.verify(&self.active.root)?;
            self.deferred.remove(id);
            self.others.insert(id.clone(), entry);
        }
        self.entry(id).map(|_| ())
    }

    pub fn activate(&mut self, id: &VehicleId) -> Result {
        if &self.active.index.vehicle.id == id {
            return Ok(());
        }
        self.verify_selection(id)?;
        let next = self
            .others
            .remove(id)
            .ok_or("Нет проверенного автомобиля")?;
        let old = std::mem::replace(&mut self.active, next);
        self.others.insert(old.index.vehicle.id.clone(), old);
        Ok(())
    }
}
