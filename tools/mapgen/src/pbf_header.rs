//! Inspect the envelope of an OSM PBF source before decoding its blobs.

use crate::pbf_wire::{Fields, Value, invalid};
use std::io::{self, Read};

pub(crate) const MAX_HEADER: u32 = 64 * 1024;
pub(crate) const MAX_BLOB: u32 = 32 * 1024 * 1024;

/// The sizes of the first serialized OSM PBF blob header and blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirstBlock {
    /// Size of the serialized BlobHeader, excluding the four framing bytes.
    pub header_bytes: u32,
    /// Size of the serialized Blob as advertised by that header.
    pub blob_bytes: u32,
}

/// Verify first-block framing against the recorded full file length.
pub fn probe(mut input: impl Read, source_len: u64) -> io::Result<FirstBlock> {
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix)?;
    let header_bytes = u32::from_be_bytes(prefix);
    if !(1..MAX_HEADER).contains(&header_bytes) {
        return Err(invalid("Неверный размер BlobHeader OSM"));
    }
    if u64::from(4 + header_bytes) >= source_len {
        return Err(invalid("Первый блок OSM обрезан"));
    }
    let mut header = vec![0; header_bytes as usize];
    input.read_exact(&mut header)?;
    let (kind, blob_bytes) = read_header(&header)?;
    if kind != "OSMHeader" {
        return Err(invalid("Первый блок должен иметь тип OSMHeader"));
    }
    if u64::from(4 + header_bytes + blob_bytes) > source_len {
        return Err(invalid("Первый блок OSM обрезан"));
    }
    Ok(FirstBlock {
        header_bytes,
        blob_bytes,
    })
}

pub(crate) fn read_header(header: &[u8]) -> io::Result<(&str, u32)> {
    let mut kind = None;
    let mut size = None;
    for field in Fields::new(header) {
        match field? {
            (1, Value::Bytes(name)) if kind.is_none() && !name.is_empty() => {
                kind = Some(
                    std::str::from_utf8(name)
                        .map_err(|_| invalid("Тип блока OSM не является UTF-8"))?,
                );
            }
            (2, Value::Bytes(_)) => {}
            (3, Value::Varint(bytes)) if size.is_none() => {
                let bytes =
                    u32::try_from(bytes).map_err(|_| invalid("Слишком большой блок OSM"))?;
                if !(1..MAX_BLOB).contains(&bytes) {
                    return Err(invalid("Неверный размер блока OSM"));
                }
                size = Some(bytes);
            }
            (1..=3, _) => {
                return Err(invalid(
                    "Неверные или повторные обязательные поля BlobHeader",
                ));
            }
            _ => {}
        }
    }
    kind.zip(size)
        .ok_or_else(|| invalid("Не заполнены обязательные поля BlobHeader"))
}
