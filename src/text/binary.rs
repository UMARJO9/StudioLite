//! Binary formats found inside messages, turned into JSON. None of them says what it is, so
//! bytes count as a format only if all of them make sense in it.

use serde_json::{Map, Number, Value};

const MAX_DEPTH: usize = 40;

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, size: usize) -> Option<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(size)?;
        self.0 = rest;
        Some(part)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|part| part[0])
    }

    /// The highest byte first.
    fn number(&mut self, size: usize) -> Option<u64> {
        let bytes = self.take(size)?;
        Some(bytes.iter().fold(0, |sum, b| (sum << 8) | u64::from(*b)))
    }

    /// Seven bits in each byte, the lowest first.
    fn varint(&mut self) -> Option<u64> {
        let mut result = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            result |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(result);
            }
        }
        None
    }
}

fn float(value: f64) -> Value {
    Number::from_f64(value).map_or_else(|| value.to_string().into(), Value::Number)
}

fn hex(bytes: &[u8]) -> Value {
    let digits: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("0x{digits}").into()
}

// --- MessagePack ------------------------------------------------------------------------------

pub fn message_pack(bytes: &[u8]) -> Option<Value> {
    let mut reader = Reader(bytes);
    let value = packed(&mut reader, 0)?;
    // A single number or word would fit almost any bytes.
    let likely = match &value {
        Value::Object(object) => !object.is_empty(),
        Value::Array(list) => list.len() > 1,
        _ => false,
    };
    (likely && reader.0.is_empty()).then_some(value)
}

fn packed(reader: &mut Reader, depth: usize) -> Option<Value> {
    if depth > MAX_DEPTH {
        return None;
    }
    let first = reader.byte()?;
    // Length of what has its length written after the type.
    let size = |reader: &mut Reader, first: u8, base: u8| {
        let bytes = 1usize << (first - base);
        reader.number(bytes).map(|size| size as usize)
    };
    Some(match first {
        0..=0x7f => first.into(),
        0x80..=0x8f => packed_map(reader, usize::from(first & 15), depth)?,
        0x90..=0x9f => packed_list(reader, usize::from(first & 15), depth)?,
        0xa0..=0xbf => packed_text(reader, usize::from(first & 31))?,
        0xc0 => Value::Null,
        0xc1 => return None,
        0xc2 | 0xc3 => (first == 0xc3).into(),
        0xc4..=0xc6 => {
            let size = size(reader, first, 0xc4)?;
            hex(reader.take(size)?)
        }
        0xc7..=0xc9 => {
            let size = size(reader, first, 0xc7)?;
            reader.byte()?;
            hex(reader.take(size)?)
        }
        0xca => float(f32::from_bits(reader.number(4)? as u32).into()),
        0xcb => float(f64::from_bits(reader.number(8)?)),
        0xcc..=0xcf => reader.number(1 << (first - 0xcc))?.into(),
        0xd0 => (reader.number(1)? as u8 as i8).into(),
        0xd1 => (reader.number(2)? as u16 as i16).into(),
        0xd2 => (reader.number(4)? as u32 as i32).into(),
        0xd3 => (reader.number(8)? as i64).into(),
        0xd4..=0xd8 => {
            reader.byte()?;
            hex(reader.take(1 << (first - 0xd4))?)
        }
        0xd9..=0xdb => {
            let size = size(reader, first, 0xd9)?;
            packed_text(reader, size)?
        }
        0xdc | 0xdd => {
            let size = reader.number(if first == 0xdc { 2 } else { 4 })?;
            packed_list(reader, size as usize, depth)?
        }
        0xde | 0xdf => {
            let size = reader.number(if first == 0xde { 2 } else { 4 })?;
            packed_map(reader, size as usize, depth)?
        }
        0xe0.. => (first as i8).into(),
    })
}

fn packed_text(reader: &mut Reader, size: usize) -> Option<Value> {
    let text = std::str::from_utf8(reader.take(size)?).ok()?;
    Some(text.into())
}

fn packed_list(reader: &mut Reader, size: usize, depth: usize) -> Option<Value> {
    let items = (0..size).map(|_| packed(reader, depth + 1));
    items.collect::<Option<Vec<_>>>().map(Value::Array)
}

fn packed_map(reader: &mut Reader, size: usize, depth: usize) -> Option<Value> {
    let mut map = Map::new();
    for _ in 0..size {
        let key = match packed(reader, depth + 1)? {
            Value::String(key) => key,
            Value::Number(key) => key.to_string(),
            _ => return None,
        };
        map.insert(key, packed(reader, depth + 1)?);
    }
    Some(map.into())
}

// --- Protocol Buffers -------------------------------------------------------------------------

/// Names of fields are not sent, only their numbers.
pub fn protobuf(bytes: &[u8]) -> Option<Value> {
    if bytes.len() < 2 {
        return None;
    }
    fields(bytes, 0)
}

fn fields(bytes: &[u8], depth: usize) -> Option<Value> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut reader = Reader(bytes);
    let mut map = Map::new();
    while !reader.0.is_empty() {
        let key = reader.varint()?;
        let number = key >> 3;
        if number == 0 || number > 20_000 {
            return None;
        }
        let value = match key & 7 {
            0 => reader.varint()?.into(),
            1 => {
                let bits = reader.number(8)?.swap_bytes();
                likely_float(f64::from_bits(bits)).unwrap_or_else(|| bits.into())
            }
            2 => {
                let size = usize::try_from(reader.varint()?).ok()?;
                let part = reader.take(size)?;
                nested(part, depth)
            }
            5 => {
                let bits = (reader.number(4)? as u32).swap_bytes();
                likely_float(f32::from_bits(bits).into()).unwrap_or_else(|| bits.into())
            }
            _ => return None,
        };
        match map.get_mut(&number.to_string()) {
            None => {
                map.insert(number.to_string(), Repeated::one(value));
            }
            Some(known) => Repeated::add(known, value),
        }
    }
    Some(Repeated::finish(map))
}

/// A field that comes more than once is a list. Until the end every field is one.
struct Repeated;

impl Repeated {
    fn one(value: Value) -> Value {
        vec![value].into()
    }

    fn add(known: &mut Value, value: Value) {
        if let Value::Array(list) = known {
            list.push(value);
        }
    }

    fn finish(map: Map<String, Value>) -> Value {
        let single = |value| match value {
            Value::Array(mut list) if list.len() == 1 => list.remove(0),
            other => other,
        };
        let map: Map<_, _> = map.into_iter().map(|(k, v)| (k, single(v))).collect();
        map.into()
    }
}

fn likely_float(value: f64) -> Option<Value> {
    let size = value.abs();
    (value == 0.0 || (1e-9..1e15).contains(&size)).then(|| float(value))
}

fn nested(bytes: &[u8], depth: usize) -> Value {
    let text = std::str::from_utf8(bytes).ok();
    let text = text.filter(|text| !text.contains(|c: char| c.is_control() && !c.is_whitespace()));
    // The number of a first field looks like a line break or another control character.
    let maybe_message = bytes.first().is_some_and(|first| *first < 0x20) || text.is_none();
    let message = maybe_message.then(|| fields(bytes, depth + 1)).flatten();
    match (message, text) {
        (Some(message), _) => message,
        (None, Some(text)) => text.into(),
        (None, None) => hex(bytes),
    }
}

// --- MQTT -------------------------------------------------------------------------------------

pub struct Mqtt<'a> {
    pub kind: &'static str,
    /// Empty unless something is published.
    pub topic: &'a str,
    pub content: &'a [u8],
}

pub fn mqtt(bytes: &[u8]) -> Option<Mqtt<'_>> {
    let mut reader = Reader(bytes);
    let first = reader.byte()?;
    let size = reader.varint()? as usize;
    let mut reader = Reader(reader.take(size)?);
    let kinds = [
        "CONNECT",
        "CONNACK",
        "PUBLISH",
        "PUBACK",
        "PUBREC",
        "PUBREL",
        "PUBCOMP",
        "SUBSCRIBE",
        "SUBACK",
        "UNSUBSCRIBE",
        "UNSUBACK",
        "ping",
        "pong",
        "DISCONNECT",
        "AUTH",
    ];
    let kind = *kinds.get(usize::from(first >> 4).checked_sub(1)?)?;
    let mut topic = "";
    if kind == "PUBLISH" {
        let size = reader.number(2)? as usize;
        topic = std::str::from_utf8(reader.take(size)?).ok()?;
        if first & 0b110 != 0 {
            reader.take(2)?;
        }
        // Version 5 has properties here; most often there are none.
        if reader.0.first() == Some(&0) {
            reader.take(1)?;
        }
    }
    Some(Mqtt {
        kind,
        topic,
        content: reader.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_message_pack() {
        let bytes =
            b"\x83\xa4type\xa5price\xa1v\x93\x01\xd1\xff\x00\xcb\x3f\xf8\0\0\0\0\0\0\xa1n\xc0";
        let expected = json!({"type": "price", "v": [1, -256, 1.5], "n": null});
        assert_eq!(message_pack(bytes), Some(expected));
        // Something is missing, something is left, nothing to speak of.
        assert_eq!(message_pack(&bytes[..9]), None);
        assert_eq!(message_pack(b"\x81\xa1a\x01\x02"), None);
        assert_eq!(message_pack(b"\x05"), None);
        assert_eq!(message_pack(&[0x91; 1000]), None);
        assert_eq!(message_pack(b"\xdd\xff\xff\xff\xff"), None);
    }

    #[test]
    fn reads_protobuf() {
        // 1: "order", 2: {1: 150, 2: "ok"}, 3: 1.5, 4: 7, 4: 8, 5: bytes
        let bytes = b"\x0a\x05order\x12\x07\x08\x96\x01\x12\x02ok\x1d\0\0\xc0\x3f\
                      \x20\x07\x20\x08\x2a\x02\xff\xfe";
        let expected = json!({
            "1": "order", "2": {"1": 150, "2": "ok"}, "3": 1.5, "4": [7, 8], "5": "0xfffe",
        });
        assert_eq!(protobuf(bytes), Some(expected));
        assert_eq!(protobuf(&bytes[..10]), None);
        assert_eq!(protobuf(b"\x00\x01"), None);
    }

    #[test]
    fn reads_mqtt() {
        let packet = mqtt(b"\x32\x0a\0\x03a/b\0\x01{}!").unwrap();
        assert_eq!((packet.kind, packet.topic), ("PUBLISH", "a/b"));
        assert_eq!(packet.content, b"{}!");
        assert_eq!(mqtt(b"\xc0\0").unwrap().kind, "ping");
        assert!(mqtt(b"\x32\x0a\0").is_none());
    }
}
