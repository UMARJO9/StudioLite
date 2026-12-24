//! WebSocket messages: taking them out of a stream of bytes.

use super::http::{self, Headers};
use flate2::{Decompress, FlushDecompress, Status};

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
}
