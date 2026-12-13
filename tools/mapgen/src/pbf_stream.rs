//! Read bounded PBF file blocks and expand only the supported source compressors.

use crate::{
    pbf_header::{MAX_BLOB, MAX_HEADER, read_header},
    pbf_wire::{Fields, Value, invalid},
};
use flate2::bufread::ZlibDecoder;
use std::io::{self, Read};

/// Metadata from the PBF snapshot header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotHeader {
    /// Publisher replication timestamp as UTC Unix seconds, if present.
    pub timestamp: Option<i64>,
}

/// Decoded block from a PBF snapshot stream.
#[derive(Debug, PartialEq, Eq)]
pub enum Block {
    /// The one header before the extract data.
    Header(SnapshotHeader),
    /// A decoded OSM PrimitiveBlock payload.
    Data(Vec<u8>),
}

/// Read a snapshot without loading the whole extract into memory.
pub struct SnapshotReader<R> {
    source: R,
    seen_header: bool,
    header: Vec<u8>,
    encoded: Vec<u8>,
}

impl<R: Read> SnapshotReader<R> {
    /// Initialize a reader at the start of the snapshot.
    pub fn new(source: R) -> Self {
        Self {
            source,
            seen_header: false,
            header: Vec::new(),
            encoded: Vec::new(),
        }
    }

    /// Return the next recognized block. Unknown extension blocks after the header are skipped.
    pub fn next_block(&mut self) -> io::Result<Option<Block>> {
        loop {
            let Some(header_length) = header_length(&mut self.source)? else {
                return if self.seen_header {
                    Ok(None)
                } else {
                    Err(invalid("Снимок OSM не содержит OSMHeader"))
                };
            };
            self.header.resize(header_length as usize, 0);
            self.source.read_exact(&mut self.header)?;
            let (kind, length) = read_header(&self.header)?;
            if (!self.seen_header && kind != "OSMHeader")
                || (self.seen_header && kind == "OSMHeader")
            {
                return Err(invalid(
                    "Заголовок OSM должен встретиться один раз в начале",
                ));
            }
            self.encoded.resize(length as usize, 0);
            self.source.read_exact(&mut self.encoded)?;
            match kind {
                "OSMHeader" => {
                    let header = snapshot_header(&expand(&self.encoded)?)?;
                    self.seen_header = true;
                    return Ok(Some(Block::Header(header)));
                }
                "OSMData" => return expand(&self.encoded).map(Block::Data).map(Some),
                _ => {}
            }
        }
    }
}

fn header_length(source: &mut impl Read) -> io::Result<Option<u32>> {
    let mut prefix = [0; 4];
    let first = loop {
        match source.read(&mut prefix[..1]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => break result?,
        }
    };
    if first == 0 {
        return Ok(None);
    }
    source.read_exact(&mut prefix[1..])?;
    let length = u32::from_be_bytes(prefix);
    if !(1..MAX_HEADER).contains(&length) {
        return Err(invalid("Неверный размер BlobHeader OSM"));
    }
    Ok(Some(length))
}

fn snapshot_header(data: &[u8]) -> io::Result<SnapshotHeader> {
    let mut schema = false;
    let mut timestamp = None;
    for field in Fields::new(data) {
        match field? {
            (4, Value::Bytes(b"OsmSchema-V0.6")) => schema = true,
            (4, Value::Bytes(b"DenseNodes" | b"LocationsOnWays")) => {}
            (4, _) => return Err(invalid("Снимок OSM требует неподдерживаемую возможность")),
            (32, Value::Varint(value)) if timestamp.is_none() && value <= i64::MAX as u64 => {
                timestamp = Some(value as i64);
            }
            (32, _) => return Err(invalid("Неверная или повторная дата снимка OSM")),
            _ => {}
        }
    }
    if !schema {
        return Err(invalid("Снимок не объявил схему OSM 0.6"));
    }
    Ok(SnapshotHeader { timestamp })
}

fn expand(encoded: &[u8]) -> io::Result<Vec<u8>> {
    let mut raw = None;
    let mut size = None;
    let mut compressed = None;
    for field in Fields::new(encoded) {
        match field? {
            (1, Value::Bytes(bytes)) if raw.is_none() => raw = Some(bytes),
            (2, Value::Varint(count))
                if size.is_none() && (1..u64::from(MAX_BLOB)).contains(&count) =>
            {
                size = Some(count);
            }
            (3, Value::Bytes(bytes)) if compressed.is_none() => compressed = Some(bytes),
            (1..=7, _) => return Err(invalid("Неверный или неподдерживаемый вид сжатия OSM")),
            _ => {}
        }
    }
    match (raw, compressed, size) {
        (Some(data), None, expected)
            if !data.is_empty()
                && data.len() < MAX_BLOB as usize
                && expected.is_none_or(|size| size == data.len() as u64) =>
        {
            Ok(data.to_vec())
        }
        (None, Some(compressed), Some(size)) => {
            let mut decoder = ZlibDecoder::new(compressed);
            let mut output = Vec::new();
            decoder.by_ref().take(size + 1).read_to_end(&mut output)?;
            if output.len() as u64 != size || !decoder.into_inner().is_empty() {
                return Err(invalid("Длина или граница потока zlib OSM не совпала"));
            }
            Ok(output)
        }
        _ => Err(invalid("Блок OSM должен содержать один поток данных")),
    }
}
