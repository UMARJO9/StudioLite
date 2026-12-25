//! What WebSocket messages are about. The protocol itself has no names of events, every server
//! has its own way. So the messages of a connection are compared: the field whose values repeat
//! and tell messages apart is the name, whatever it is called.

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::Value;

use super::binary;
use super::http::{self, Headers};
use super::websocket::{Kind, Message};

/// How many fields of a message are looked at, and how deep.
const MAX_FIELDS: usize = 24;
const MAX_DEPTH: usize = 4;
/// Different fields and different values of one field that are counted.
const MAX_PATHS: usize = 300;
const MAX_VALUES: usize = 64;

/// What is known about a connection before its first message.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Protocol {
    socket_io: bool,
    mqtt: bool,
}

impl Protocol {
    /// `address` has the query in it, `headers` are those of the answer.
    pub fn new(address: &str, headers: &Headers) -> Self {
        let agreed = http::header(headers, "Sec-WebSocket-Protocol").unwrap_or("");
        Self {
            socket_io: address.contains("/socket.io") || address.contains("EIO="),
            mqtt: agreed.to_ascii_lowercase().starts_with("mqtt"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// `data.type`; places in a list are numbers.
    pub path: String,
    pub value: String,
    number: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Event {
    pub name: String,
    /// The content in one line.
    pub preview: String,
    /// Keeps the connection alive and means nothing else.
    pub service: bool,
    /// What the bytes turned out to be. Empty for plain text and JSON.
    pub format: &'static str,
    /// Set by a protocol that does have names.
    fixed: Option<String>,
    /// Used if nothing better is found.
    shape: String,
    fields: Vec<Field>,
}

/// A message without its wrapping.
#[derive(Default)]
struct Opened<'a> {
    name: Option<String>,
    service: bool,
    format: &'static str,
    /// None if these are bytes of an unknown kind.
    text: Option<Cow<'a, str>>,
    value: Option<Value>,
    /// The part of the text worth showing in the list, if not all of it.
    brief: Option<String>,
}

impl Opened<'_> {
    fn named(name: &str) -> Self {
        Self {
            name: Some(name.into()),
            ..Default::default()
        }
    }

    fn service(name: &str) -> Self {
        Self {
            service: true,
            text: Some("".into()),
            ..Self::named(name)
        }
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

fn json(text: &str) -> Option<Value> {
    let likely = text.trim_start().starts_with(['{', '[']);
    likely.then(|| serde_json::from_str(text).ok()).flatten()
}

fn open(data: &[u8], protocol: Protocol) -> Opened<'_> {
    if protocol.mqtt
        && let Some(packet) = binary::mqtt(data)
    {
        if matches!(packet.kind, "ping" | "pong") {
            return Opened::service(packet.kind);
        }
        let mut opened = match packet.topic {
            "" => Opened::named(packet.kind),
            topic => Opened {
                name: Some(topic.into()),
                ..open_bytes(packet.content)
            },
        };
        opened.format = "MQTT";
        return opened;
    }
    if protocol.socket_io
        && let Some(text) = text_of(data)
        && let Some(opened) = open_socket_io(text)
    {
        return opened;
    }
    open_bytes(data)
}

fn open_bytes(data: &[u8]) -> Opened<'_> {
    let odd = |c: char| c.is_control() && !c.is_whitespace() && !matches!(c, '\0' | '\u{1e}');
    if let Some(text) = text_of(data).filter(|text| !text.contains(odd)) {
        if let Some(opened) = open_stomp(text) {
            return opened;
        }
        if !text.contains('\0') {
            return open_text(text);
        }
    }
    if let Some(unpacked) = unpack(data) {
        let text = text_of(&unpacked);
        if let Some(text) = text.filter(|text| !text.contains(odd)) {
            let opened = open_text(text);
            return Opened {
                format: tr!("сжато", "compressed"),
                text: opened.text.map(|text| Cow::Owned(text.into_owned())),
                ..opened
            };
        }
        return Opened {
            format: tr!("сжато", "compressed"),
            ..open_binary(&unpacked)
        };
    }
    open_binary(data)
}

fn unpack(data: &[u8]) -> Option<Vec<u8>> {
    match data {
        [0x1f, 0x8b, ..] => http::unpack(flate2::read::GzDecoder::new(data)),
        [0x78, 0x01 | 0x5e | 0x9c | 0xda, ..] => http::unpack(flate2::read::ZlibDecoder::new(data)),
        _ => None,
    }
}

fn open_binary(data: &[u8]) -> Opened<'static> {
    let found = binary::message_pack(data).map(|value| ("MessagePack", value));
    let found = found.or_else(|| binary::protobuf(data).map(|value| ("Protobuf", value)));
    match found {
        Some((format, value)) => Opened {
            format,
            text: Some(value.to_string().into()),
            value: Some(value),
            ..Default::default()
        },
        None => Opened {
            format: tr!("двоичные данные", "binary data"),
            ..Default::default()
        },
    }
}

fn open_text(text: &str) -> Opened<'_> {
    if text.trim().is_empty() {
        return Opened::service("heartbeat");
    }
    // SignalR ends each of its messages with this.
    if text.contains('\u{1e}') {
        let parts: Vec<&str> = text.split('\u{1e}').filter(|p| !p.is_empty()).collect();
        let value = parts.first().and_then(|part| json(part));
        let ping = value.as_ref().is_some_and(|v| v["type"] == 6);
        return Opened {
            name: ping.then(|| "ping".into()),
            service: ping,
            text: Some(parts.join("\n").into()),
            value,
            ..Default::default()
        };
    }
    // SockJS puts messages into a list of strings: a["…"] from the server, ["…"] to it.
    match text {
        "o" => return Opened::named("open").with(text),
        "h" => return Opened::service("heartbeat"),
        _ => {}
    }
    let list = text.strip_prefix('a').unwrap_or(text);
    if list.starts_with("[\"")
        && let Ok(parts) = serde_json::from_str::<Vec<String>>(list)
        && let [first, rest @ ..] = &parts[..]
        && (list != text || (rest.is_empty() && first.starts_with(['{', '[']) || is_stomp(first)))
    {
        let inner = open_stomp(first).unwrap_or_else(|| open_text(first));
        let own = match rest.is_empty() {
            true => inner.text.map(Cow::into_owned),
            false => Some(parts.join("\n")),
        };
        return Opened {
            name: inner.name,
            service: inner.service,
            format: "SockJS",
            text: own.map(Cow::Owned),
            value: inner.value,
            brief: inner.brief,
        };
    }
    Opened {
        value: json(text),
        ..Opened::default().with(text)
    }
}

impl<'a> Opened<'a> {
    fn with(self, text: &'a str) -> Opened<'a> {
        Opened {
            text: Some(text.into()),
            ..self
        }
    }
}

const STOMP: [&str; 15] = [
    "CONNECTED",
    "CONNECT",
    "STOMP",
    "SEND",
    "SUBSCRIBE",
    "UNSUBSCRIBE",
    "MESSAGE",
    "RECEIPT",
    "ERROR",
    "ACK",
    "NACK",
    "BEGIN",
    "COMMIT",
    "ABORT",
    "DISCONNECT",
];

fn is_stomp(text: &str) -> bool {
    let first = text.lines().next().unwrap_or("");
    STOMP.contains(&first) && text.trim_end().ends_with('\0')
}

fn open_stomp(text: &str) -> Option<Opened<'_>> {
    if !is_stomp(text) {
        return None;
    }
    let text = text.trim_end().trim_end_matches('\0');
    let (command, _) = text.split_once('\n')?;
    let head = text.replace("\r\n", "\n");
    let (head, body) = head.split_once("\n\n").unwrap_or((&head, ""));
    let place = head
        .lines()
        .find_map(|line| line.strip_prefix("destination:"));
    let command = command.trim();
    let name = match (command, place) {
        ("MESSAGE" | "SEND", Some(place)) => place.to_string(),
        (_, Some(place)) => format!("{command} {place}"),
        _ => command.to_string(),
    };
    Some(Opened {
        name: Some(name),
        format: "STOMP",
        text: Some(if body.is_empty() { head } else { body }.to_string().into()),
        value: json(body),
        ..Default::default()
    })
}

/// Packet type, a namespace, a number for the answer, then JSON: `42/chat,7["name",{}]`
fn open_socket_io(text: &str) -> Option<Opened<'_>> {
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
    if matches!(*name, "ping" | "pong" | "noop") {
        return Some(Opened::service(name));
    }
    let mut rest = &text[prefix.len()..];
    if let Some(start) = rest.find(['[', '{', '"']) {
        rest = &rest[start..];
    }
    let mut opened = Opened::named(name).with(rest);
    opened.value = json(rest);
    if *name == "event"
        && let Some(list) = rest.strip_prefix('[')
    {
        // The name is always first; what is left is the content, in the order it came.
        let mut first = serde_json::Deserializer::from_str(list).into_iter::<Value>();
        if let Some(Ok(value)) = first.next() {
            opened.name = scalar(&value).map(|(name, _)| name);
            let rest = &list[first.byte_offset()..];
            let rest = rest.strip_suffix(']').unwrap_or(rest);
            opened.brief = Some(rest.trim_start_matches(',').chars().take(4000).collect());
        }
    }
    Some(opened)
}

/// The content for reading. None if it is only bytes.
pub fn content(message: &Message, protocol: Protocol) -> Option<String> {
    open(&message.data, protocol).text.map(Cow::into_owned)
}

fn short(text: &str) -> String {
    let words = text.chars().take(600).collect::<String>();
    let words: Vec<&str> = words.split_whitespace().take(120).collect();
    words.join(" ").chars().take(300).collect()
}

/// The name is set by `Names`, which knows the other messages too.
pub fn describe(message: &Message, protocol: Protocol) -> Event {
    let known = |name: &str, preview: String, service| Event {
        name: name.into(),
        fixed: Some(name.into()),
        preview,
        service,
        ..Default::default()
    };
    let note = || short(&String::from_utf8_lossy(&message.data));
    match message.kind {
        Kind::Ping => return known("ping", note(), true),
        Kind::Pong => return known("pong", note(), true),
        Kind::Close => {
            let code = message.data.get(..2);
            let code = code.map(|c| u16::from_be_bytes([c[0], c[1]]));
            let reason = message.data.get(2..).unwrap_or_default();
            let code = code.map_or(String::new(), |code| code.to_string());
            let text = format!("{code} {}", String::from_utf8_lossy(reason));
            return known("close", short(&text), false);
        }
        Kind::Text | Kind::Binary => {}
    }
    let opened = open(&message.data, protocol);
    let is_json = opened.value.is_some();
    let preview = match (&opened.brief, &opened.text) {
        (Some(text), _) => short(&http::unescape(text)),
        (None, Some(text)) if is_json => {
            // Letters are worth reading only where they can be seen.
            let end = text.char_indices().nth(4000).map(|(at, _)| at);
            short(&http::unescape(&text[..end.unwrap_or(text.len())]))
        }
        (None, Some(text)) => short(text),
        (None, None) => {
            let hex = message.data.iter().take(32).map(|b| format!("{b:02x}"));
            hex.collect::<Vec<_>>().join(" ")
        }
    };
    let mut fields = Vec::new();
    let shape = match (&opened.value, &opened.text) {
        (Some(value), _) => {
            fields = fields_of(value);
            shape_of(value)
        }
        (None, Some(text)) => {
            // `JOIN #room` and the like.
            let first = text.trim_start().split([' ', '\n', ':', '|', ',']).next();
            fields.extend(first.filter(|w| is_word(w)).map(|word| Field {
                path: FIRST_WORD.into(),
                value: word.into(),
                number: false,
            }));
            tr!("текст", "text").into()
        }
        (None, None) => tr!("байты", "bytes").into(),
    };
    Event {
        name: opened.name.clone().unwrap_or_else(|| shape.clone()),
        preview,
        service: opened.service,
        format: opened.format,
        fixed: opened.name,
        shape,
        fields,
    }
}

// --- fields -----------------------------------------------------------------------------------

/// Kept in the settings as the user's choice, so it is the same in every language.
const FIRST_WORD: &str = "первое слово";

/// The name of a field for the user.
pub fn path_title(path: &str) -> &str {
    match path {
        FIRST_WORD => tr!("первое слово", "first word"),
        path => path,
    }
}

fn scalar(value: &Value) -> Option<(String, bool)> {
    match value {
        Value::String(text) if !text.is_empty() => Some((short(text), false)),
        Value::Number(number) => Some((number.to_string(), true)),
        _ => None,
    }
}

/// Those near the top come first.
fn fields_of(value: &Value) -> Vec<Field> {
    let mut found = Vec::new();
    // Phoenix: [join, number, topic, event, content]
    if let Value::Array(list) = value
        && let [_, _, Value::String(_), Value::String(event), _] = &list[..]
    {
        found.push(Field {
            path: "event".into(),
            value: short(event),
            number: false,
        });
    }
    let mut level = vec![(String::new(), Cow::Borrowed(value))];
    for depth in 0..MAX_DEPTH {
        let mut next = Vec::new();
        for (path, value) in level {
            let join = |key: &str| match path.as_str() {
                "" => key.to_string(),
                path => format!("{path}.{key}"),
            };
            let children: Vec<(String, Value)> = match value.as_ref() {
                Value::Object(object) => {
                    let few = object.iter().take(100);
                    few.map(|(key, value)| (join(key), value.clone())).collect()
                }
                // A list of things says less than its place at the top does.
                Value::Array(list) => {
                    let few = list.iter().take(if depth == 0 { 5 } else { 1 }).enumerate();
                    few.map(|(i, value)| (join(&i.to_string()), value.clone()))
                        .collect()
                }
                _ => Vec::new(),
            };
            for (path, value) in children {
                if found.len() >= MAX_FIELDS {
                    return found;
                }
                // JSON is often sent as text inside JSON.
                let inner = value.as_str().and_then(json);
                if let Some(inner) = inner.or_else(|| value.is_object().then(|| value.clone())) {
                    next.push((path, Cow::Owned(inner)));
                } else if value.is_array() {
                    next.push((path, Cow::Owned(value)));
                } else if let Some((value, number)) = scalar(&value)
                    && value.chars().count() <= 80
                {
                    found.push(Field {
                        path,
                        value,
                        number,
                    });
                }
            }
        }
        level = next;
    }
    found
}

/// `{symbol, price…}`
fn shape_of(value: &Value) -> String {
    match value {
        Value::Object(object) => {
            let keys: Vec<&str> = object.keys().take(3).map(String::as_str).collect();
            let more = if object.len() > 3 { "…" } else { "" };
            short(&format!("{{{}{more}}}", keys.join(", ")))
        }
        Value::Array(_) => tr!("[список]", "[list]").into(),
        _ => tr!("текст", "text").into(),
    }
}

// --- finding the name -------------------------------------------------------------------------

/// Usual names for the field, the clearest first.
const USUAL: [&str; 17] = [
    "event",
    "eventname",
    "eventtype",
    "target",
    "messagetype",
    "msgtype",
    "action",
    "type",
    "kind",
    "method",
    "command",
    "cmd",
    "operation",
    "op",
    "opcode",
    "topic",
    "channel",
];

/// Looks like something a programmer has made up, not like data.
fn is_word(text: &str) -> bool {
    let fine = |c: char| c.is_alphanumeric() || "_-.:/#$@".contains(c);
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    let digits = text.chars().filter(char::is_ascii_digit).count();
    text.len() <= 64 && text.chars().all(fine) && letters > digits
}

#[derive(Default)]
struct Counted {
    /// Messages that have this field.
    count: u32,
    values: HashMap<String, u32>,
    /// How many times a value was seen for the first time.
    fresh: u32,
    odd: u32,
    numbers: u32,
}

impl Counted {
    /// How well this field tells messages apart. Not at all if 0 or less.
    fn score(&self, path: &str, messages: u32) -> i32 {
        let depth = path.matches('.').count() as i32;
        let key = path.rsplit('.').next().unwrap_or(path);
        let plain: String = key.chars().filter(|c| c.is_alphanumeric()).collect();
        let plain = plain.to_lowercase();
        let place = USUAL.iter().position(|usual| *usual == plain);
        let part = |words: &[&str]| words.iter().any(|word| plain.contains(word));
        let usual = match place {
            Some(place) => 100 - place as i32,
            None if part(&["event", "action", "command", "method", "msgtype"]) => 60,
            None if plain.ends_with("type") => 55,
            None if path == "0" => 70,
            None if matches!(&*plain, "e" | "t" | "ev" | "evt" | "a" | "act" | "c") => 45,
            None => 0,
        };
        let share = |part: u32| f64::from(part) / f64::from(self.count.max(1));
        let top = self.values.values().copied().max().unwrap_or(0);
        let unique = self.count >= 6 && share(self.fresh) > 0.6;
        let odd = share(self.odd) > 0.2;
        if usual > 0 {
            let mut score = usual - 8 * depth;
            // Always the same, so there may be something better deeper inside.
            score -= if self.count >= 4 && share(top) > 0.8 {
                40
            } else {
                0
            };
            score -= if unique { 90 } else { 0 };
            score -= if odd { 60 } else { 0 };
            // `op: 10` may be a name, `a: 10` is more likely a value.
            let number = if usual < 50 { 50 } else { 30 };
            score -= if share(self.numbers) > 0.5 { number } else { 0 };
            return score;
        }
        // An unknown name has to prove itself.
        let numbered = key.bytes().all(|b| b.is_ascii_digit());
        let common = f64::from(self.count) / f64::from(messages.max(1));
        let varied = self.values.len() >= 2 && share(top) <= 0.9;
        if self.count < 6 || unique || odd || !varied || common < 0.3 {
            return 0;
        }
        if self.numbers > 0 && !numbered {
            return 0;
        }
        // Few values that come back often are the best sign.
        let repeats = (15.0 * (1.0 - share(self.fresh))) as i32;
        15 + repeats + (10.0 * common) as i32 - 5 * depth - if self.numbers > 0 { 10 } else { 0 }
    }
}

/// Learns from the messages of one connection which field is the name.
#[derive(Default)]
pub struct Names {
    messages: u32,
    counted: HashMap<String, Counted>,
    /// The best first.
    ranking: Vec<String>,
    /// Chosen by the user, comes before everything else.
    chosen: Option<String>,
}

impl Names {
    pub fn new(chosen: Option<String>) -> Self {
        Self {
            chosen,
            ..Default::default()
        }
    }

    pub fn chosen(&self) -> Option<&str> {
        self.chosen.as_deref()
    }

    pub fn choose(&mut self, path: Option<String>) {
        self.chosen = path;
    }

    /// Returns whether names given before are out of date.
    pub fn learn(&mut self, event: &Event) -> bool {
        if event.fields.is_empty() {
            return false;
        }
        self.messages += 1;
        for field in &event.fields {
            if !self.counted.contains_key(&field.path) && self.counted.len() >= MAX_PATHS {
                continue;
            }
            let counted = self.counted.entry(field.path.clone()).or_default();
            counted.count += 1;
            counted.numbers += u32::from(field.number);
            counted.odd += u32::from(!field.number && !is_word(&field.value));
            match counted.values.get_mut(&field.value) {
                Some(count) => *count += 1,
                None => {
                    counted.fresh += 1;
                    if counted.values.len() < MAX_VALUES {
                        counted.values.insert(field.value.clone(), 1);
                    }
                }
            }
        }
        // Later on, one message hardly changes anything.
        if self.messages > 64 && !self.messages.is_multiple_of(64) {
            return false;
        }
        let scored = self.counted.iter().map(|(path, counted)| {
            let score = counted.score(path, self.messages);
            (score, path)
        });
        let mut scored: Vec<_> = scored.filter(|(score, _)| *score > 0).collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        let ranking: Vec<String> = scored.into_iter().map(|(_, path)| path.clone()).collect();
        let changed = ranking != self.ranking;
        self.ranking = ranking;
        changed
    }

    pub fn name(&self, event: &Event) -> String {
        let get = |path: &str| {
            let field = event.fields.iter().find(|field| field.path == path)?;
            let key = path.rsplit('.').next().unwrap_or(path);
            // A number alone says nothing.
            Some(match field.number {
                true => format!("{key}: {}", field.value),
                false => field.value.clone(),
            })
        };
        let chosen = self.chosen.as_deref().and_then(get);
        chosen
            .or_else(|| event.fixed.clone())
            .or_else(|| self.ranking.iter().find_map(|path| get(path)))
            .unwrap_or_else(|| event.shape.clone())
    }

    /// Fields to choose from, the likeliest first, each with some of its values.
    pub fn options(&self) -> Vec<(String, String)> {
        let place = |path: &String| self.ranking.iter().position(|p| p == path);
        let mut all: Vec<_> = self.counted.iter().collect();
        all.sort_by_key(|(path, counted)| {
            let place = place(path).unwrap_or(usize::MAX);
            (place, std::cmp::Reverse(counted.count), path.to_string())
        });
        let examples = |counted: &Counted| {
            let mut values: Vec<_> = counted.values.iter().collect();
            values.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            let values: Vec<&str> = values.iter().take(4).map(|(v, _)| v.as_str()).collect();
            values.join(", ")
        };
        let all = all.into_iter().take(30);
        all.map(|(path, counted)| (path.clone(), examples(counted)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(kind: Kind, data: &[u8]) -> Message {
        Message {
            kind,
            data: data.into(),
            size: data.len() as u64,
        }
    }

    fn about(text: &str, address: &str) -> Event {
        let protocol = Protocol::new(address, &Vec::new());
        describe(&message(Kind::Text, text.as_bytes()), protocol)
    }

    /// Names of all these messages once they are all known.
    fn names<T: AsRef<str>>(texts: &[T]) -> Vec<String> {
        let events: Vec<Event> = texts.iter().map(|t| about(t.as_ref(), "/")).collect();
        let mut names = Names::default();
        for event in &events {
            names.learn(event);
        }
        events.iter().map(|event| names.name(event)).collect()
    }

    #[test]
    fn knows_common_protocols() {
        let io = |text| {
            let event = about(text, "/socket.io/?EIO=4");
            (event.name, event.preview, event.service)
        };
        let is = |name: &str, preview: &str, service| (name.into(), preview.into(), service);
        let order = r#"42["order",{"z":1,"a":3},2]"#;
        assert_eq!(io(order), is("order", r#"{"z":1,"a":3},2"#, false));
        assert_eq!(io(r#"42/chat,7["m","hi"]"#), is("m", "\"hi\"", false));
        assert_eq!(io(r#"0{"sid":"x"}"#).0, "open");
        assert_eq!(io("2"), is("ping", "", true));

        let name = |text| names(&[text]).remove(0);
        assert_eq!(name("{\"type\":1,\"target\":\"Send\"}\u{1e}"), "Send");
        assert!(about("{\"type\":6}\u{1e}", "/").service);
        assert_eq!(name(r#"["1","2","room:1","new_msg",{}]"#), "new_msg");
        assert_eq!(name(r#"a["{\"type\":\"x\"}"]"#), "x");
        let stomp = "MESSAGE\ndestination:/topic/a\n\n{\"z\":1}\0";
        assert_eq!(name(stomp), "/topic/a");
        assert_eq!(about(stomp, "/").preview, r#"{"z":1}"#);
        assert!(about("\n", "/").service);
        let headers = vec![("Sec-WebSocket-Protocol".into(), "mqtt".into())];
        let packet = message(Kind::Binary, b"\x30\x07\0\x03a/b{}");
        let event = describe(&packet, Protocol::new("/", &headers));
        assert_eq!((&*event.name, &*event.preview), ("a/b", "{}"));
    }

    #[test]
    fn finds_the_name_whatever_it_is_called() {
        // An unknown key among data that repeats less or not at all.
        let kinds = ["priceChanged", "orderCreated", "userOnline"];
        let texts: Vec<String> = (0..12)
            .map(|i| {
                let kind = kinds[i % 3];
                format!(r#"{{"id":"m{i}x","chto":"{kind}","v":{{"name":"Имя {i}"}},"n":{i}}}"#)
            })
            .collect();
        let found = names(&texts);
        assert_eq!(found[..3], kinds);

        // The usual key is always the same, the real name is deeper.
        let texts = ["a", "b", "a", "c", "b", "a"]
            .map(|kind| format!(r#"{{"type":"message","data":{{"type":"{kind}"}}}}"#));
        assert_eq!(names(&texts), ["a", "b", "a", "c", "b", "a"]);
        // Also when it is text inside text.
        let inner = r#"{"type":"message","data":"{\"action\":\"KIND\"}"}"#;
        let texts = ["a", "b", "a", "c"].map(|kind| inner.replace("KIND", kind));
        assert_eq!(names(&texts), ["a", "b", "a", "c"]);

        // Each side has its own key.
        let both = [r#"{"action":"subscribe"}"#, r#"{"type":"price"}"#];
        assert_eq!(names(&both), ["subscribe", "price"]);
        // Numbers come with the key, and something is always said.
        let rest = [r#"{"op":10,"d":null}"#, r#"{"b":1,"a":2}"#, "привет всем"];
        assert_eq!(names(&rest), ["op: 10", "{a, b}", "текст"]);
        // Plain words.
        let texts = [
            "JOIN 1", "MSG 5 x", "JOIN 2", "MSG 9 y", "MSG 7 z", "JOIN 3",
        ];
        assert_eq!(names(&texts)[..2], ["JOIN", "MSG"]);
        // Positions in a list.
        let texts = ["trade", "book", "trade", "book", "book", "trade"]
            .map(|kind| format!(r#"[17,{{"p":1}},"{kind}","XBT/USD"]"#));
        assert_eq!(names(&texts)[..2], ["trade", "book"]);
    }

    #[test]
    fn listens_to_the_user() {
        let event = about(r#"{"type":"x","deep":{"code":"y"}}"#, "/");
        let mut names = Names::new(Some("deep.code".into()));
        names.learn(&event);
        assert_eq!(names.name(&event), "y");
        // A message without that field still gets a name.
        assert_eq!(names.name(&about(r#"{"type":"z"}"#, "/")), "z");
        names.choose(None);
        assert_eq!(names.name(&event), "x");
        let options = names.options();
        let option = |path: &str, value: &str| (path.to_string(), value.to_string());
        assert_eq!(options, [option("type", "x"), option("deep.code", "y")]);
    }

    #[test]
    fn opens_bytes() {
        let open = |data: &[u8]| {
            let message = message(Kind::Binary, data);
            let event = describe(&message, Protocol::default());
            let text = content(&message, Protocol::default());
            (event.format, event.preview, text)
        };
        let packed = r#"{"type":"a"}"#.to_string();
        let expected = ("MessagePack", packed.clone(), Some(packed.clone()));
        assert_eq!(open(b"\x81\xa4type\xa1a"), expected);
        assert_eq!(open(b"\x0a\x02ab").0, "Protobuf");
        assert_eq!(
            open(b"\xff\xff"),
            ("двоичные данные", "ff ff".to_string(), None)
        );
        let mut zip = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        std::io::Write::write_all(&mut zip, packed.as_bytes()).unwrap();
        let expected = ("сжато", packed.clone(), Some(packed));
        assert_eq!(open(&zip.finish().unwrap()), expected);
        assert_eq!(text_of("aя".as_bytes().split_last().unwrap().1), Some("a"));
        let close = message(Kind::Close, b"\x03\xe8bye");
        assert_eq!(describe(&close, Protocol::default()).preview, "1000 bye");
    }

    #[test]
    fn stays_small() {
        let mut names = Names::default();
        for i in 0..2000 {
            names.learn(&about(&format!(r#"{{"k{i}":"v{i}","z":"w{i}"}}"#), "/"));
        }
        assert!(names.counted.len() <= MAX_PATHS);
        assert!(names.counted["z"].values.len() <= MAX_VALUES);
        assert_eq!(names.name(&about(r#"{"z":"w1"}"#, "/")), "{z}");
    }
}
