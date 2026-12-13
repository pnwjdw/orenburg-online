//! Bounded Protocol Buffers fields used by the OSM PBF schema.

use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed32(u32),
    Fixed64(u64),
}

pub(crate) struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self(data)
    }

    fn read(&mut self) -> io::Result<(u32, Value<'a>)> {
        let key = u32::try_from(varint(&mut self.0)?)
            .map_err(|_| invalid("Слишком длинный номер поля protobuf"))?;
        if key < 8 {
            return Err(invalid("Нулевой номер поля protobuf"));
        }
        let value = match key & 7 {
            0 => Value::Varint(varint(&mut self.0)?),
            1 => Value::Fixed64(u64::from_le_bytes(self.fixed()?)),
            2 => {
                let amount = usize::try_from(varint(&mut self.0)?)
                    .map_err(|_| invalid("Слишком длинное поле protobuf"))?;
                Value::Bytes(self.take(amount)?)
            }
            5 => Value::Fixed32(u32::from_le_bytes(self.fixed()?)),
            _ => return Err(invalid("Неподдерживаемый тип поля protobuf")),
        };
        Ok((key >> 3, value))
    }

    fn fixed<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        self.take(N)?
            .try_into()
            .map_err(|_| invalid("Обрезанное фиксированное поле protobuf"))
    }

    fn take(&mut self, amount: usize) -> io::Result<&'a [u8]> {
        let (field, remaining) = self
            .0
            .split_at_checked(amount)
            .ok_or_else(|| invalid("Обрезанное поле protobuf"))?;
        self.0 = remaining;
        Ok(field)
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = io::Result<(u32, Value<'a>)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let result = self.read();
        if result.is_err() {
            self.0 = &[];
        }
        Some(result)
    }
}

pub(crate) fn varint(input: &mut &[u8]) -> io::Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = input
            .split_first()
            .ok_or_else(|| invalid("Обрезанное число protobuf"))?;
        *input = rest;
        if shift == 63 && byte > 1 {
            return Err(invalid("Число protobuf не помещается в u64"));
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(invalid("Число protobuf слишком длинное"))
}

pub(crate) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
