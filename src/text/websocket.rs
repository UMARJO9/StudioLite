//! WebSocket messages: taking them out of a stream of bytes and finding out what they are about.

use flate2::{Decompress, FlushDecompress, Status};
use serde_json::Value;

use super::http::{self, Headers};

/// How much of each message is kept.
const MAX_MESSAGE: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub kind: Kind,
    /// Unpacked; the beginning if it is large.
    pub data: Vec<u8>,
    /// Size of the whole message, unpacked.
    pub size: u64,
}

/// What the two sides agreed on about compression.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Compression {
    /// Each message is packed on its own, by whether it was sent.
    pub alone: [bool; 2],
}

/// Whether this answer turns the connection into a WebSocket.
pub fn is_websocket(status: u16, headers: &Headers) -> bool {
    let upgrade = http::header(headers, "Upgrade").unwrap_or("");
    status == 101 && upgrade.eq_ignore_ascii_case("websocket")
}

pub fn compression(headers: &Headers) -> Option<Compression> {
    let value = http::header(headers, "Sec-WebSocket-Extensions")?.to_ascii_lowercase();
    let has = |word: &str| value.contains(word);
    has("permessage-deflate").then(|| Compression {
        alone: [
            has("server_no_context_takeover"),
            has("client_no_context_takeover"),
        ],
    })
}

/// A message being received.
struct Partial {
    kind: Kind,
    packed: bool,
    data: Vec<u8>,
    size: u64,
}

impl Partial {
    fn add(&mut self, bytes: &[u8]) {
        let space = MAX_MESSAGE - self.data.len();
        self.data
            .extend_from_slice(&bytes[..bytes.len().min(space)]);
        self.size += bytes.len() as u64;
    }
}

struct Frame {
    last: bool,
    control: Option<Partial>,
    left: u64,
    mask: Option<[u8; 4]>,
    at: usize,
}

/// Reads one direction of a connection.
pub struct Messages {
    header: Vec<u8>,
    frame: Option<Frame>,
    message: Option<Partial>,
    inflate: Option<Decompress>,
    alone: bool,
    /// The bytes made no sense, so nothing after them would either.
    broken: bool,
}

/// Length of a frame's header, or None if more bytes are needed to tell.
fn header_size(header: &[u8]) -> Option<usize> {
    let second = *header.get(1)?;
    let length = match second & 0x7f {
        126 => 2,
        127 => 8,
        _ => 0,
    };
    Some(2 + length + if second & 0x80 != 0 { 4 } else { 0 })
}

impl Messages {
    pub fn new(compression: Option<Compression>, sent: bool) -> Self {
        Self {
            header: Vec::new(),
            frame: None,
            message: None,
            inflate: compression.map(|_| Decompress::new(false)),
            alone: compression.is_some_and(|c| c.alone[usize::from(sent)]),
            broken: false,
        }
    }

    /// Returns the messages that these bytes complete.
    pub fn feed(&mut self, mut bytes: &[u8]) -> Vec<Message> {
        let mut done = Vec::new();
        while !self.broken {
            let Some(frame) = &mut self.frame else {
                let Some((byte, rest)) = bytes.split_first() else {
                    break;
                };
                self.header.push(*byte);
                bytes = rest;
                if header_size(&self.header) == Some(self.header.len()) {
                    self.begin();
                }
                continue;
            };
            if frame.left > 0 {
                if bytes.is_empty() {
                    break;
                }
                let size = frame.left.min(bytes.len() as u64) as usize;
                let mut part = bytes[..size].to_vec();
                if let Some(mask) = frame.mask {
                    for byte in &mut part {
                        *byte ^= mask[frame.at % 4];
                        frame.at += 1;
                    }
                }
                frame.left -= size as u64;
                bytes = &bytes[size..];
                match &mut frame.control {
                    Some(control) => control.add(&part),
                    None => self.add(&part),
                }
                continue;
            }
            done.extend(self.end());
        }
        done
    }

    /// The header is complete.
    fn begin(&mut self) {
        let header = std::mem::take(&mut self.header);
        let (first, second) = (header[0], header[1]);
        let masked = second & 0x80 != 0;
        let end = header.len() - if masked { 4 } else { 0 };
        let left = match &header[2..end] {
            [] => u64::from(second & 0x7f),
            length => length.iter().fold(0, |sum, b| (sum << 8) | u64::from(*b)),
        };
        let mask = masked.then(|| [0, 1, 2, 3].map(|i| header[end + i]));
        let partial = |kind| Partial {
            kind,
            packed: first & 0x40 != 0,
            data: Vec::new(),
            size: 0,
        };
        let mut control = None;
        match (first & 0x0f, self.message.is_some()) {
            (0, true) => {}
            (1, false) => self.message = Some(partial(Kind::Text)),
            (2, false) => self.message = Some(partial(Kind::Binary)),
            (8, _) => control = Some(partial(Kind::Close)),
            (9, _) => control = Some(partial(Kind::Ping)),
            (10, _) => control = Some(partial(Kind::Pong)),
            _ => self.broken = true,
        }
        self.frame = Some(Frame {
            last: first & 0x80 != 0,
            control,
            left,
            mask,
            at: 0,
        });
    }

    fn add(&mut self, bytes: &[u8]) {
        let Some(message) = &mut self.message else {
            return;
        };
        if !message.packed {
            return message.add(bytes);
        }
        let Some(inflate) = &mut self.inflate else {
            self.broken = true;
            return;
        };
        let mut rest = bytes;
        let mut output = [0; 8192];
        loop {
            let (read, written) = (inflate.total_in(), inflate.total_out());
            let status = inflate.decompress(rest, &mut output, FlushDecompress::Sync);
            let read = (inflate.total_in() - read) as usize;
            let written = (inflate.total_out() - written) as usize;
            message.add(&output[..written]);
            rest = &rest[read..];
            match status {
                Ok(Status::StreamEnd) => {
                    // A sender may end the stream; the next message starts another.
                    inflate.reset(false);
                    break;
                }
                Ok(_) if read == 0 && written == 0 => break,
                // A full buffer means there may be more to come.
                Ok(_) if rest.is_empty() && written < output.len() => break,
                Ok(_) => {}
                Err(_) => {
                    self.broken = true;
                    break;
                }
            }
        }
    }

    /// The frame is complete, and maybe the message too.
    fn end(&mut self) -> Option<Message> {
        let frame = self.frame.take()?;
        let whole = match frame.control {
            Some(control) => control,
            None if !frame.last => return None,
            None => {
                if self.message.as_ref().is_some_and(|m| m.packed) {
                    // The sender leaves these bytes out.
                    self.add(&[0, 0, 0xff, 0xff]);
                    if let Some(inflate) = self.inflate.as_mut().filter(|_| self.alone) {
                        inflate.reset(false);
                    }
                }
                self.message.take()?
            }
        };
        Some(Message {
            kind: whole.kind,
            data: whole.data,
            size: whole.size,
        })
    }
}

// --- what a message is about ------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Event {
    /// Empty if the message does not name one.
    pub name: String,
    /// The content in one line.
    pub preview: String,
    /// Keeps the connection alive and means nothing else.
    pub service: bool,
}

/// Socket.IO puts a few digits before its JSON, which mean nothing in other protocols.
pub fn is_socket_io(path: &str) -> bool {
    path.contains("/socket.io") || path.contains("EIO=")
}

fn short(text: &str) -> String {
    let words = text.chars().take(600).collect::<String>();
    let words: Vec<&str> = words.split_whitespace().take(120).collect();
    words.join(" ").chars().take(300).collect()
}

/// Packet type, JSON after it. `42/chat,7["name",{}]`
fn socket_io(text: &str) -> Option<(&'static str, &str)> {
    let named = [
        ("40", "connect"),
        ("41", "disconnect"),
        ("42", "event"),
        ("43", "ack"),
        ("44", "error"),
        ("45", "event"),
        ("46", "ack"),
        ("0", "open"),
        ("1", "close"),
        ("2", "ping"),
        ("3", "pong"),
        ("5", "upgrade"),
        ("6", "noop"),
    ];
    let (prefix, name) = named.iter().find(|(prefix, _)| text.starts_with(prefix))?;
    let mut rest = &text[prefix.len()..];
    if let Some(start) = rest.find(['[', '{', '"']) {
        // A namespace, a number for the answer.
        rest = &rest[start..];
    }
    Some((name, rest))
}

fn word(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(short(text)),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Names under which protocols usually say what happened.
const KEYS: [&str; 9] = [
    "event",
    "eventName",
    "event_type",
    "target",
    "action",
    "type",
    "method",
    "cmd",
    "op",
];

fn name_in(value: &Value) -> Option<String> {
    match value {
        Value::Object(object) => KEYS.iter().find_map(|key| word(object.get(*key)?)),
        // Phoenix: [join, number, topic, event, content]
        Value::Array(list) if list.len() == 5 && list[2].is_string() => word(&list[3]),
        Value::Array(list) if list.len() > 1 && list[0].is_string() => word(&list[0]),
        _ => None,
    }
}

pub fn describe(message: &Message, socket_io_path: bool) -> Event {
    let service = |name: &str| Event {
        name: name.into(),
        preview: short(&String::from_utf8_lossy(&message.data)),
        service: true,
    };
    match message.kind {
        Kind::Ping => return service("ping"),
        Kind::Pong => return service("pong"),
        Kind::Close => {
            let code = message.data.get(..2);
            let code = code.map(|c| u16::from_be_bytes([c[0], c[1]]));
            let reason = message.data.get(2..).unwrap_or_default();
            let code = code.map_or(String::new(), |code| code.to_string());
            let text = format!("{code} {}", String::from_utf8_lossy(reason));
            return Event {
                name: "close".into(),
                preview: short(&text),
                service: false,
            };
        }
        Kind::Text | Kind::Binary => {}
    }
    let odd = |c: char| c.is_control() && !c.is_whitespace() && c != '\u{1e}';
    let Some(text) = text_of(&message.data).filter(|text| !text.contains(odd)) else {
        let hex = message.data.iter().take(32).map(|b| format!("{b:02x}"));
        return Event {
            preview: hex.collect::<Vec<_>>().join(" "),
            ..Default::default()
        };
    };
    let packet = socket_io_path.then(|| socket_io(text)).flatten();
    let (packet, body) = packet.map_or((None, text), |(name, rest)| (Some(name), rest));
    if matches!(packet, Some("ping" | "pong" | "noop")) {
        return service(packet.unwrap_or_default());
    }
    // SignalR ends its messages with a separator.
    let body = body.trim_end_matches('\u{1e}');
    let value: Option<Value> = Some(body)
        .filter(|body| body.trim_start().starts_with(['{', '[']))
        .and_then(|body| serde_json::from_str(body).ok());
    let mut name = match packet {
        None | Some("event") => value.as_ref().and_then(name_in),
        Some(packet) => Some(packet.to_string()),
    };
    // Letters are worth reading only where they can be seen.
    let brief = |text: &str| {
        let end = text
            .char_indices()
            .nth(4000)
            .map_or(text.len(), |(at, _)| at);
        short(&http::unescape(&text[..end]))
    };
    let mut preview = if value.is_some() {
        brief(body)
    } else {
        short(body)
    };
    if packet == Some("event")
        && let Some(list) = body.strip_prefix('[')
    {
        // The name is always first; what is left is the content, in the order it came.
        let mut first = serde_json::Deserializer::from_str(list).into_iter::<Value>();
        if let Some(Ok(value)) = first.next() {
            name = word(&value);
            let rest = &list[first.byte_offset()..];
            let rest = rest.strip_suffix(']').unwrap_or(rest);
            preview = brief(rest.trim_start_matches(','));
        }
    }
    Event {
        name: name.unwrap_or_default(),
        preview,
        service: false,
    }
}

/// A large message may end in the middle of a character.
fn text_of(data: &[u8]) -> Option<&str> {
    match std::str::from_utf8(data) {
        Ok(text) => Some(text),
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&data[..e.valid_up_to()]).ok(),
        Err(_) => None,
    }
}

/// What to show of a message: Socket.IO's JSON without the digits, everything else as it is.
pub fn content(message: &[u8], socket_io_path: bool) -> &[u8] {
    let text = text_of(message).filter(|_| socket_io_path);
    match text.and_then(socket_io) {
        Some((_, rest)) if rest.starts_with(['[', '{']) => rest.as_bytes(),
        _ => message,
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use flate2::{Compress, FlushCompress};

    /// A frame as a client (with a mask) or a server would send it.
    pub fn frame(first: u8, data: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
        let flag = if mask.is_some() { 0x80 } else { 0 };
        let mut result = vec![first];
        match data.len() {
            size @ 0..126 => result.push(flag | size as u8),
            size @ 126..65536 => {
                result.push(flag | 126);
                result.extend((size as u16).to_be_bytes());
            }
            size => {
                result.push(flag | 127);
                result.extend((size as u64).to_be_bytes());
            }
        }
        result.extend(mask.into_iter().flatten());
        let key = mask.unwrap_or_default();
        result.extend(data.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
        result
    }

    fn text(data: &str) -> Message {
        Message {
            kind: Kind::Text,
            data: data.into(),
            size: data.len() as u64,
        }
    }

    #[test]
    fn takes_messages_out_of_frames() {
        let long = "я".repeat(40_000);
        let mask = Some([1, 2, 3, 4]);
        let mut stream = frame(0x81, b"one", None);
        // Two parts with a ping between them.
        stream.extend(frame(0x01, b"tw", mask));
        stream.extend(frame(0x89, b"p", mask));
        stream.extend(frame(0x80, b"o", mask));
        stream.extend(frame(0x81, long.as_bytes(), mask));
        stream.extend(frame(0x81, b"", None));
        stream.extend(frame(0x88, &[3, 0xe8], None));
        for step in [1, 5, stream.len()] {
            let mut messages = Messages::new(None, true);
            let found: Vec<Message> = stream.chunks(step).flat_map(|b| messages.feed(b)).collect();
            assert_eq!(found[0], text("one"));
            assert_eq!(found[1].kind, Kind::Ping);
            assert_eq!(found[2..5], [text("two"), text(&long), text("")]);
            assert_eq!((found[5].kind, found.len()), (Kind::Close, 6));
        }
    }

    #[test]
    fn unpacks_messages() {
        let pack = |compress: &mut Compress, data: &str| {
            let mut out = Vec::with_capacity(data.len() + 100);
            let flush = FlushCompress::Sync;
            compress
                .compress_vec(data.as_bytes(), &mut out, flush)
                .unwrap();
            assert!(out.ends_with(&[0, 0, 0xff, 0xff]));
            out.truncate(out.len() - 4);
            out
        };
        let data = ["{\"a\":\"hello hello\"}".to_string(), "x".repeat(100_000)];
        let headers = |value: &str| vec![("Sec-WebSocket-Extensions".into(), value.into())];
        for alone in [false, true] {
            let agreed = match alone {
                true => "permessage-deflate; server_no_context_takeover",
                false => "permessage-deflate",
            };
            let compression = compression(&headers(agreed)).unwrap();
            assert_eq!(compression.alone, [alone, false]);
            let mut compress = Compress::new(Default::default(), false);
            let mut messages = Messages::new(Some(compression), false);
            for text_sent in [&data[0], &data[0], &data[1]] {
                if alone {
                    compress.reset();
                }
                let bytes = frame(0xc1, &pack(&mut compress, text_sent), None);
                assert_eq!(messages.feed(&bytes), [text(text_sent)]);
            }
        }
        assert_eq!(compression(&headers("x-other")), None);
        // Not packed at all, whatever the frame says.
        let mut messages = Messages::new(None, false);
        assert_eq!(messages.feed(&frame(0xc1, b"abc", None)), []);
        assert_eq!(messages.feed(&frame(0x81, b"abc", None)), []);
    }

    #[test]
    fn keeps_the_beginning_of_large_messages() {
        let data = "x".repeat(MAX_MESSAGE + 10);
        let found = Messages::new(None, false).feed(&frame(0x81, data.as_bytes(), None));
        assert_eq!(found[0].data.len(), MAX_MESSAGE);
        assert_eq!(found[0].size, data.len() as u64);
    }

    #[test]
    fn finds_names_of_events() {
        let name = |data: &str, io| {
            let event = describe(&text(data), io);
            (event.name, event.preview)
        };
        let is = |name: &str, preview: &str| (name.to_string(), preview.to_string());
        assert_eq!(
            name(r#"42["order",{"z":1,"a":3},2]"#, true),
            is("order", r#"{"z":1,"a":3},2"#)
        );
        assert_eq!(name(r#"42/chat,7["m","hi"]"#, true), is("m", "\"hi\""));
        assert_eq!(name(r#"0{"sid":"x"}"#, true).0, "open");
        assert_eq!(name("2", true).0, "ping");
        assert!(describe(&text("3"), true).service);
        // The same digits elsewhere are only text.
        assert_eq!(name("2", false), is("", "2"));
        assert_eq!(name(r#"{"id":1,"type":"price"}"#, false).0, "price");
        assert_eq!(name(r#"{"event":"sold","type":"x"}"#, false).0, "sold");
        assert_eq!(
            name("{\"type\":1,\"target\":\"Send\"}\u{1e}", false).0,
            "Send"
        );
        assert_eq!(
            name(r#"["1","2","room:1","new_msg",{}]"#, false).0,
            "new_msg"
        );
        assert_eq!(name("hello\n  world", false), is("", "hello world"));
        let close = Message {
            kind: Kind::Close,
            data: b"\x03\xe8bye".into(),
            size: 5,
        };
        assert_eq!(describe(&close, false).preview, "1000 bye");
        assert_eq!(content(b"42[\"a\",1]", true), b"[\"a\",1]");
        assert_eq!(content(b"2", true), b"2");
        assert_eq!(content(b"42[1]", false), b"42[1]");
        let binary = Message {
            kind: Kind::Binary,
            data: vec![8, 1, 18],
            size: 3,
        };
        assert_eq!(describe(&binary, false).preview, "08 01 12");
        assert_eq!(text_of("aя".as_bytes().split_last().unwrap().1), Some("a"));
    }
}
