//! Decode the map primitives in one uncompressed OSM PrimitiveBlock.

mod dense;

use crate::pbf_wire::{Fields, Value, invalid, varint};
use std::{io, iter};

const MAX_BODY: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NanoDegrees {
    pub(crate) lat: i64,
    pub(crate) lon: i64,
}

pub(crate) type Tag<'a> = (&'a [u8], &'a [u8]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemberKind {
    Node,
    Way,
    Relation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Member<'a> {
    pub(crate) id: i64,
    pub(crate) kind: MemberKind,
    pub(crate) role: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Node<'data, 'view> {
    pub(crate) id: i64,
    pub(crate) location: NanoDegrees,
    pub(crate) tags: &'view [Tag<'data>],
    pub(crate) visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Way<'data, 'view> {
    pub(crate) id: i64,
    pub(crate) refs: &'view [i64],
    pub(crate) locations: Option<&'view [NanoDegrees]>,
    pub(crate) tags: &'view [Tag<'data>],
    pub(crate) visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Relation<'data, 'view> {
    pub(crate) id: i64,
    pub(crate) members: &'view [Member<'data>],
    pub(crate) tags: &'view [Tag<'data>],
    pub(crate) visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Primitive<'data, 'view> {
    Node(Node<'data, 'view>),
    Way(Way<'data, 'view>),
    Relation(Relation<'data, 'view>),
}

/// Visit verified primitives in file order. Strings borrow the block, and
/// per-primitive slices are available for the duration of the callback.
/// A later invalid primitive can follow successful callbacks for the prefix.
pub(crate) fn decode_primitive_block<'data>(
    data: &'data [u8],
    mut visit: impl for<'view> FnMut(Primitive<'data, 'view>) -> io::Result<()>,
) -> io::Result<()> {
    if data.len() >= MAX_BODY {
        return Err(invalid("Тело PrimitiveBlock OSM достигло 32 МиБ"));
    }
    let context = Context::parse(data)?;
    let mut scratch = Scratch::default();
    for field in Fields::new(data) {
        let (number, value) = field?;
        if number == 2 {
            group(bytes(value)?, &context, &mut scratch, &mut visit)?;
        }
    }
    Ok(())
}

struct Context<'a> {
    strings: Vec<&'a [u8]>,
    granularity: i64,
    date_granularity: i64,
    lat_offset: i64,
    lon_offset: i64,
}

impl<'a> Context<'a> {
    fn parse(data: &'a [u8]) -> io::Result<Self> {
        let mut result = Self {
            strings: Vec::new(),
            granularity: 100,
            date_granularity: 1_000,
            lat_offset: 0,
            lon_offset: 0,
        };
        for field in Fields::new(data) {
            let (number, value) = field?;
            match number {
                1 => {
                    for entry in Fields::new(bytes(value)?) {
                        let (number, value) = entry?;
                        if number == 1 {
                            push(&mut result.strings, bytes(value)?)?;
                        }
                    }
                }
                17 => result.granularity = i64::from(int32(integer(value)?)?),
                18 => result.date_granularity = i64::from(int32(integer(value)?)?),
                19 => result.lat_offset = integer(value)? as i64,
                20 => result.lon_offset = integer(value)? as i64,
                _ => {}
            }
        }
        if result.strings.first().is_none_or(|entry| !entry.is_empty()) {
            return Err(invalid("StringTable OSM должна начинаться с пустой строки"));
        }
        if result.granularity <= 0 || result.date_granularity <= 0 {
            return Err(invalid("Некорректная точность блока OSM"));
        }
        Ok(result)
    }

    fn string(&self, index: u32) -> io::Result<&'a [u8]> {
        self.strings
            .get(index as usize)
            .copied()
            .ok_or_else(|| invalid("Ссылка за пределами StringTable OSM"))
    }

    fn tag(&self, key: u32, value: u32) -> io::Result<Tag<'a>> {
        let (key_str, value_str) = (self.string(key)?, self.string(value)?);
        if key_str.is_empty() || value == 0 {
            return Err(invalid(
                "В теге OSM использован пустой ключ или индекс-разделитель",
            ));
        }
        Ok((key_str, value_str))
    }

    fn location(&self, lat: i64, lon: i64) -> io::Result<NanoDegrees> {
        let units = i128::from(self.granularity);
        let lat = i128::from(self.lat_offset) + units * i128::from(lat);
        let lon = i128::from(self.lon_offset) + units * i128::from(lon);
        if !(-90_000_000_000..=90_000_000_000).contains(&lat)
            || !(-180_000_000_000..=180_000_000_000).contains(&lon)
        {
            return Err(invalid(
                "Координата OSM вышла за пределы географических градусов",
            ));
        }
        Ok(NanoDegrees {
            lat: lat as i64,
            lon: lon as i64,
        })
    }

    fn timestamp(&self, time: i64) -> io::Result<()> {
        time.checked_mul(self.date_granularity)
            .ok_or_else(|| invalid("Временная отметка OSM не помещается в миллисекунды"))?;
        Ok(())
    }
}

#[derive(Default)]
struct Scratch<'a> {
    tags: Vec<Tag<'a>>,
    refs: Vec<i64>,
    locations: Vec<NanoDegrees>,
    members: Vec<Member<'a>>,
}

fn group<'data>(
    data: &'data [u8],
    context: &Context<'data>,
    scratch: &mut Scratch<'data>,
    visit: &mut impl for<'view> FnMut(Primitive<'data, 'view>) -> io::Result<()>,
) -> io::Result<()> {
    let mut kind = None;
    for field in Fields::new(data) {
        let (number, value) = field?;
        if (1..=5).contains(&number) {
            bytes(value)?;
            if kind.replace(number).is_some_and(|prior| prior != number) {
                return Err(invalid("PrimitiveGroup OSM смешивает разные виды объектов"));
            }
        }
    }
    if kind == Some(2) {
        return dense::decode(data, context, &mut scratch.tags, visit);
    }
    let Some(kind) = kind else {
        return Ok(());
    };
    for field in Fields::new(data) {
        let (number, value) = field?;
        if number != kind {
            continue;
        }
        let body = bytes(value)?;
        let mut id = None;
        let mut lat = None;
        let mut lon = None;
        for field in Fields::new(body) {
            let (number, value) = field?;
            match (kind, number) {
                (1, 1) => id = Some(zigzag(integer(value)?)),
                (_, 1) => id = Some(integer(value)? as i64),
                (1, 8) => lat = Some(zigzag(integer(value)?)),
                (1, 9) => lon = Some(zigzag(integer(value)?)),
                _ => {}
            }
        }
        let id = required(id)?;
        if kind == 5 {
            // Obsolete ChangeSet messages carry no map geometry.
            continue;
        }
        let visible = info(body, context)?;
        plain_tags(body, context, &mut scratch.tags)?;
        let tags = &scratch.tags;
        let primitive = match kind {
            1 => Primitive::Node(Node {
                id,
                location: context.location(required(lat)?, required(lon)?)?,
                tags,
                visible,
            }),
            3 => {
                let locations = way_refs(body, context, &mut scratch.refs, &mut scratch.locations)?;
                Primitive::Way(Way {
                    id,
                    refs: &scratch.refs,
                    locations,
                    tags,
                    visible,
                })
            }
            4 => {
                relation_members(body, context, &mut scratch.members)?;
                Primitive::Relation(Relation {
                    id,
                    members: &scratch.members,
                    tags,
                    visible,
                })
            }
            _ => return Err(invalid("Неизвестный тип PrimitiveGroup OSM")),
        };
        visit(primitive)?;
    }
    Ok(())
}

fn info(body: &[u8], context: &Context<'_>) -> io::Result<bool> {
    let mut visible = true;
    for field in embedded(Fields::new(body), 4) {
        let (number, value) = field?;
        match number {
            1 | 4 => {
                int32(integer(value)?)?;
            }
            2 => context.timestamp(integer(value)? as i64)?,
            3 => {
                integer(value)?;
            }
            5 => {
                context.string(uint32(integer(value)?)?)?;
            }
            6 => visible = boolean(integer(value)?)?,
            _ => {}
        }
    }
    Ok(visible)
}

fn plain_tags<'a>(body: &[u8], context: &Context<'a>, output: &mut Vec<Tag<'a>>) -> io::Result<()> {
    output.clear();
    let mut values = column(Fields::new(body), 3);
    for key in column(Fields::new(body), 2) {
        let value = next(&mut values)?;
        push(output, context.tag(uint32(key?)?, uint32(value)?)?)?;
    }
    end(&mut values)
}

fn way_refs<'a>(
    body: &[u8],
    context: &Context<'_>,
    refs: &mut Vec<i64>,
    locations: &'a mut Vec<NanoDegrees>,
) -> io::Result<Option<&'a [NanoDegrees]>> {
    refs.clear();
    locations.clear();
    let mut lats = column(Fields::new(body), 9).peekable();
    let mut lons = column(Fields::new(body), 10).peekable();
    let has_locations = lats.peek().is_some() || lons.peek().is_some();
    let (mut reference, mut lat, mut lon) = (0, 0, 0);
    for raw in column(Fields::new(body), 8) {
        push(refs, delta(&mut reference, raw?)?)?;
        if has_locations {
            let lat = delta(&mut lat, next(&mut lats)?)?;
            let lon = delta(&mut lon, next(&mut lons)?)?;
            push(locations, context.location(lat, lon)?)?;
        }
    }
    end(&mut lats)?;
    end(&mut lons)?;
    Ok(has_locations.then_some(locations.as_slice()))
}

fn relation_members<'a>(
    body: &[u8],
    context: &Context<'a>,
    output: &mut Vec<Member<'a>>,
) -> io::Result<()> {
    output.clear();
    let mut roles = column(Fields::new(body), 8);
    let mut kinds = column(Fields::new(body), 10);
    let mut member = 0;
    for raw in column(Fields::new(body), 9) {
        let id = delta(&mut member, raw?)?;
        let role = u32::try_from(int32(next(&mut roles)?)?)
            .map_err(|_| invalid("Отрицательный индекс роли OSM"))?;
        let kind = match next(&mut kinds)? {
            0 => MemberKind::Node,
            1 => MemberKind::Way,
            2 => MemberKind::Relation,
            _ => return Err(invalid("Неизвестный тип участника отношения OSM")),
        };
        push(
            output,
            Member {
                id,
                kind,
                role: context.string(role)?,
            },
        )?;
    }
    end(&mut roles)?;
    end(&mut kinds)
}

fn column<'a>(
    mut fields: impl Iterator<Item = io::Result<(u32, Value<'a>)>>,
    column: u32,
) -> impl Iterator<Item = io::Result<u64>> {
    let mut packed = &[][..];
    iter::from_fn(move || {
        loop {
            if !packed.is_empty() {
                let value = varint(&mut packed);
                if value.is_err() {
                    packed = &[];
                }
                return Some(value);
            }
            match fields.next()? {
                Ok((number, _)) if number != column => {}
                Ok((_, Value::Bytes(body))) => packed = body,
                Ok((_, Value::Varint(value))) => return Some(Ok(value)),
                Ok(_) => return Some(Err(invalid("Некорректный тип столбца OSM"))),
                Err(error) => return Some(Err(error)),
            }
        }
    })
}

fn embedded<'a>(
    mut fields: impl Iterator<Item = io::Result<(u32, Value<'a>)>>,
    number: u32,
) -> impl Iterator<Item = io::Result<(u32, Value<'a>)>> {
    let mut inner = Fields::new(&[]);
    iter::from_fn(move || {
        loop {
            if let Some(field) = inner.next() {
                return Some(field);
            }
            match fields.next()? {
                Ok((tag, _)) if tag != number => {}
                Ok((_, Value::Bytes(body))) => inner = Fields::new(body),
                Ok(_) => return Some(Err(invalid("Ожидалось вложенное сообщение OSM"))),
                Err(error) => return Some(Err(error)),
            }
        }
    })
}

fn next<T>(column: &mut impl Iterator<Item = io::Result<T>>) -> io::Result<T> {
    column
        .next()
        .ok_or_else(|| invalid("В параллельном столбце OSM не хватает значений"))?
}

fn end<T>(column: &mut impl Iterator<Item = io::Result<T>>) -> io::Result<()> {
    if column.next().transpose()?.is_some() {
        return Err(invalid("В параллельном столбце OSM есть лишние значения"));
    }
    Ok(())
}

fn required<T>(value: Option<T>) -> io::Result<T> {
    value.ok_or_else(|| invalid("В примитиве OSM отсутствует обязательное поле"))
}

fn push<T>(output: &mut Vec<T>, value: T) -> io::Result<()> {
    output
        .try_reserve(1)
        .map_err(|error| io::Error::new(io::ErrorKind::OutOfMemory, error))?;
    output.push(value);
    Ok(())
}

fn bytes(value: Value<'_>) -> io::Result<&[u8]> {
    match value {
        Value::Bytes(bytes) => Ok(bytes),
        _ => Err(invalid("Ожидалось строковое поле или сообщение OSM")),
    }
}

fn integer(value: Value<'_>) -> io::Result<u64> {
    match value {
        Value::Varint(number) => Ok(number),
        _ => Err(invalid("Ожидалось целое поле OSM")),
    }
}

fn uint32(value: u64) -> io::Result<u32> {
    u32::try_from(value).map_err(|_| invalid("Поле OSM не помещается в uint32"))
}

fn int32(value: u64) -> io::Result<i32> {
    i32::try_from(value as i64).map_err(|_| invalid("Поле OSM не помещается в int32"))
}

fn zigzag(value: u64) -> i64 {
    ((value >> 1) as i64) ^ -((value & 1) as i64)
}

fn delta(last: &mut i64, encoded: u64) -> io::Result<i64> {
    *last = last
        .checked_add(zigzag(encoded))
        .ok_or_else(|| invalid("Переполнение разности OSM"))?;
    Ok(*last)
}

fn boolean(value: u64) -> io::Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(invalid("Некорректный флаг OSM")),
    }
}
