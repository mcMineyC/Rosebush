//! Just enough of the Protocol Buffers wire format for the ESPHome messages in `api.rs`.

#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    pub fn uint(mut self, field: u32, value: u64) -> Self {
        if value != 0 {
            self.varint(u64::from(field) << 3);
            self.varint(value);
        }
        self
    }

    pub fn bool(self, field: u32, value: bool) -> Self {
        self.uint(field, value.into())
    }

    pub fn bytes(mut self, field: u32, value: &[u8]) -> Self {
        self.varint(u64::from(field) << 3 | 2);
        self.varint(value.len() as u64);
        self.0.extend_from_slice(value);
        self
    }

    pub fn string(self, field: u32, value: &str) -> Self {
        self.bytes(field, value.as_bytes())
    }

    pub fn message(self, field: u32, value: Writer) -> Self {
        self.bytes(field, &value.0)
    }

    pub fn fixed32(mut self, field: u32, value: u32) -> Self {
        self.varint(u64::from(field) << 3 | 5);
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn float(self, field: u32, value: f32) -> Self {
        self.fixed32(field, value.to_bits())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

pub fn read_varint(data: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = data.split_first()?;
        *data = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// A decoded message: its fields in order.
pub struct Message<'a>(Vec<(u32, Value<'a>)>);

impl<'a> Message<'a> {
    /// `None` when the data is not a valid message.
    pub fn parse(mut data: &'a [u8]) -> Option<Self> {
        let mut fields = Vec::new();
        while !data.is_empty() {
            let tag = read_varint(&mut data)?;
            let length = match tag & 7 {
                0 => {
                    fields.push(((tag >> 3) as u32, Value::Number(read_varint(&mut data)?)));
                    continue;
                }
                1 => 8,
                2 => usize::try_from(read_varint(&mut data)?).ok()?,
                5 => 4,
                _ => return None,
            };
            let (value, rest) = data.split_at_checked(length)?;
            data = rest;
            let number = |bytes: &[u8]| bytes.iter().rev().fold(0, |number, byte| number << 8 | u64::from(*byte));
            fields.push(((tag >> 3) as u32, if tag & 7 == 2 { Value::Bytes(value) } else { Value::Number(number(value)) }));
        }
        Some(Self(fields))
    }

    pub fn uint(&self, field: u32) -> u64 {
        self.0.iter().rev().find_map(|(number, value)| match value {
            Value::Number(value) if *number == field => Some(*value),
            _ => None,
        }).unwrap_or(0)
    }

    pub fn bool(&self, field: u32) -> bool {
        self.uint(field) != 0
    }

    pub fn float(&self, field: u32) -> f32 {
        f32::from_bits(self.uint(field) as u32)
    }

    pub fn all(&self, field: u32) -> impl Iterator<Item = &'a [u8]> {
        self.0.iter().filter_map(move |(number, value)| match value {
            Value::Bytes(value) if *number == field => Some(*value),
            _ => None,
        })
    }

    pub fn string(&self, field: u32) -> String {
        self.all(field).last().map(|text| String::from_utf8_lossy(text).into_owned()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_survive_a_round_trip() {
        let data = Writer::new().uint(1, 300).string(2, "héllo").float(3, 0.25).string(2, "last").fixed32(4, 7).0;
        let message = Message::parse(&data).unwrap();
        assert_eq!((message.uint(1), message.string(2).as_str(), message.float(3), message.uint(4)), (300, "last", 0.25, 7));
        assert_eq!(message.all(2).count(), 2);
        assert_eq!(message.uint(9), 0);
    }

    #[test]
    fn broken_messages_are_refused() {
        assert!(Message::parse(&[0x12, 0xff, 0x01]).is_none());
        assert!(Message::parse(&[0x80; 11]).is_none());
        assert!(Message::parse(&[0x0b]).is_none());
    }
}
