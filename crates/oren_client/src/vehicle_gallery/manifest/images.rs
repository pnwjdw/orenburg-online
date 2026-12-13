use super::{Result, word};
use oren_vehicles::{MAX_VEHICLE_PNG_BYTES, MAX_VEHICLE_TEXTURES};
use serde_json::Value;

pub(super) fn verify(document: &Value, bytes: &[u8], bin_header: usize, allowed: bool) -> Result {
    let Some(images) = document.get("images") else {
        return Ok(());
    };
    let images = images.as_array().ok_or("Массив изображений GLB неверен")?;
    if images.is_empty() {
        return Ok(());
    }
    if !allowed
        || images.len() > MAX_VEHICLE_TEXTURES
        || word(bytes, bin_header + 4)? != 0x004e_4942
    {
        return Err("Ожидались разрешённые встроенные PNG".into());
    }
    let bin_size = word(bytes, bin_header)?;
    let bin = bytes
        .get(bin_header + 8..)
        .and_then(|bin| bin.get(..bin_size))
        .ok_or("Обрезанный BIN GLB")?;
    let views = document["bufferViews"]
        .as_array()
        .ok_or("Нет bufferViews для изображений")?;
    for image in images {
        if image["mimeType"] != "image/png" || image.get("uri").is_some() {
            return Err("Текстура должна быть PNG внутри GLB".into());
        }
        let index = number(&image["bufferView"])?;
        let view = views.get(index).ok_or("Ссылка изображения вышла из GLB")?;
        if view["buffer"].as_u64() != Some(0) || view.get("byteStride").is_some() {
            return Err("Текстура должна лежать в отдельном срезе BIN".into());
        }
        let offset = if let Some(offset) = view.get("byteOffset") {
            number(offset)?
        } else {
            0
        };
        let length = number(&view["byteLength"])?;
        if length > MAX_VEHICLE_PNG_BYTES {
            return Err("Встроенный PNG превышает размер".into());
        }
        let png = bin
            .get(offset..)
            .and_then(|tail| tail.get(..length))
            .ok_or("PNG вышел за BIN")?;
        if png.get(..16) != Some(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR")
            || !valid_dimension(png.get(16..20))
            || !valid_dimension(png.get(20..24))
        {
            return Err("Неверный заголовок или размер PNG".into());
        }
    }
    let textures = document["textures"]
        .as_array()
        .ok_or("Нет указателей на PNG")?;
    if textures.len() > MAX_VEHICLE_TEXTURES
        || textures.iter().any(|texture| {
            texture.get("extensions").is_some()
                || !number(&texture["source"]).is_ok_and(|index| index < images.len())
        })
    {
        return Err("Неверные ссылки встроенных текстур".into());
    }
    Ok(())
}

fn number(value: &Value) -> Result<usize> {
    value
        .as_u64()
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| "Неверная позиция в GLB".into())
}

fn valid_dimension(bytes: Option<&[u8]>) -> bool {
    bytes
        .and_then(|bytes| bytes.try_into().ok())
        .map(u32::from_be_bytes)
        .is_some_and(|value| (1..=4096).contains(&value))
}
