//! HTTP/1.1 as text: heads of messages, where bodies end, and bodies made readable.

use std::io::Read;

pub type Headers = Vec<(String, String)>;

/// The first line and the headers of a request or a response.
#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    pub first: String,
    pub headers: Headers,
}

/// Value of the first header with this name.
pub fn header<'a>(headers: &'a Headers, name: &str) -> Option<&'a str> {
    let found = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name));
    found.map(|(_, value)| value.as_str())
}

/// Whether a header that is a list, such as `Connection`, has this word in it.
fn mentions(headers: &Headers, name: &str, word: &str) -> bool {
    headers
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case(name))
        .flat_map(|(_, value)| value.split(','))
        .any(|part| part.trim().eq_ignore_ascii_case(word))
}

/// `bytes` are everything up to and including the empty line.
pub fn parse_head(bytes: &[u8]) -> Option<Head> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.split('\n').map(|line| line.trim_end_matches('\r'));
    let first = lines.next().filter(|line| !line.is_empty())?.to_string();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_string(), value.trim().to_string()))
        .collect();
    Some(Head { first, headers })
}

impl Head {
    /// Method and target of a request.
    pub fn request(&self) -> Option<(&str, &str)> {
        let mut parts = self.first.split(' ');
        let (method, target) = (parts.next()?, parts.next()?);
        let version = parts.next()?;
        (version.starts_with("HTTP/") && !method.is_empty() && !target.is_empty())
            .then_some((method, target))
    }

    /// Status of a response.
    pub fn status(&self) -> Option<u16> {
        let rest = self.first.strip_prefix("HTTP/")?;
        rest.split(' ').nth(1)?.parse().ok()
    }

    /// Whether the connection can be used again after this message.
    pub fn keeps_alive(&self) -> bool {
        if mentions(&self.headers, "Connection", "close") {
            return false;
        }
        let old = self.first.starts_with("HTTP/1.0 ") || self.first.ends_with(" HTTP/1.0");
        !old || mentions(&self.headers, "Connection", "keep-alive")
    }
}

/// The head of a request as the server should get it: with another target and without what was
/// meant for the proxy. The rest stays as the application wrote it.
pub fn rewrite_request(head: &[u8], method: &str, target: &str) -> Vec<u8> {
    let mut result = format!("{method} {target} HTTP/1.1\r\n").into_bytes();
    for line in head.split_inclusive(|byte| *byte == b'\n').skip(1) {
        let for_proxy = line.len() > 6 && line[..6].eq_ignore_ascii_case(b"proxy-");
        if !for_proxy {
            result.extend_from_slice(line);
        }
    }
    result
}

/// `host:port`, `[::1]:443` or just a host.
pub fn split_authority(text: &str, default_port: u16) -> Option<(String, u16)> {
    let text = text.rsplit('@').next()?;
    let (host, port) = match text.strip_prefix('[') {
        Some(rest) => {
            let (host, rest) = rest.split_once(']')?;
            (host, rest.strip_prefix(':'))
        }
        None => match text.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        },
    };
    let port = match port {
        Some(port) if !port.is_empty() => port.parse().ok()?,
        _ => default_port,
    };
    (!host.is_empty()).then(|| (host.to_ascii_lowercase(), port))
}

/// `https://host:8443/path?query` in parts: the scheme, the host, the port, the path.
pub fn split_url(url: &str) -> Option<(&'static str, String, u16, String)> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    let (scheme, port) = match scheme.to_ascii_lowercase().as_str() {
        "http" => ("http", 80),
        "https" => ("https", 443),
        _ => return None,
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, port) = split_authority(&rest[..end], port)?;
    let path = rest[end..].split('#').next().unwrap_or("");
    let path = match path.starts_with('/') {
        true => path.to_string(),
        false => format!("/{path}"),
    };
    let plain = |text: &str| !text.contains(|c: char| c.is_whitespace() || c.is_control());
    (plain(&host) && plain(&path)).then_some((scheme, host, port, path))
}

/// Headers typed one in a line as `Name: value`. Lines without a colon are left out.
pub fn typed_headers(text: &str) -> Headers {
    let lines = text.lines().filter_map(|line| line.split_once(':'));
    let pairs = lines.map(|(name, value)| (name.trim().to_string(), value.trim().to_string()));
    pairs.filter(|(name, _)| !name.is_empty()).collect()
}

/// A request for a server, made of what the user has asked for. The length and the host are
/// set anew, and the connection is not kept.
pub fn build_request(
    method: &str,
    host: &str,
    path: &str,
    headers: &Headers,
    body: &[u8],
) -> Vec<u8> {
    let own = [
        "host",
        "content-length",
        "transfer-encoding",
        "connection",
        "keep-alive",
    ];
    let token = |text: &str| {
        !text.is_empty()
            && !text.contains(|c: char| c.is_whitespace() || c.is_control() || c == ':')
    };
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n");
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        let ours = own.contains(&lower.as_str()) || lower.starts_with("proxy-");
        if !ours && token(name) && !value.contains(['\r', '\n']) {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    if !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("Connection: close\r\n\r\n");
    let mut request = head.into_bytes();
    request.extend_from_slice(body);
    request
}

/// How the end of a body is found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    None,
    Length(u64),
    Chunked,
    /// The body ends when the connection does.
    Close,
}

/// None if the headers contradict each other or make no sense.
fn framing(headers: &Headers, otherwise: Framing) -> Option<Framing> {
    if mentions(headers, "Transfer-Encoding", "chunked") {
        return Some(Framing::Chunked);
    }
    let mut lengths = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
        .flat_map(|(_, value)| value.split(','))
        .map(|value| value.trim().parse::<u64>().ok());
    match lengths.next() {
        None => Some(otherwise),
        Some(Some(length)) if lengths.all(|other| other == Some(length)) => Some(match length {
            0 => Framing::None,
            _ => Framing::Length(length),
        }),
        Some(_) => None,
    }
}

pub fn request_framing(headers: &Headers) -> Option<Framing> {
    framing(headers, Framing::None)
}

pub fn response_framing(method: &str, status: u16, headers: &Headers) -> Option<Framing> {
    let no_body = method == "HEAD" || status < 200 || status == 204 || status == 304;
    if no_body {
        return Some(Framing::None);
    }
    framing(headers, Framing::Close)
}

/// Takes the body out of its chunks as they arrive.
#[derive(Debug, Default)]
pub struct Chunks {
    state: ChunkState,
    line: Vec<u8>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum ChunkState {
    #[default]
    Size,
    Data(u64),
    /// The line break after a chunk.
    DataEnd,
    Trailer,
    Done,
}

#[derive(Debug, PartialEq)]
pub struct BadChunk;

impl Chunks {
    /// Appends the content found in `bytes` to `body`. Returns how many bytes belong to the
    /// message; the rest is the next one.
    pub fn feed(&mut self, bytes: &[u8], body: &mut Vec<u8>) -> Result<usize, BadChunk> {
        let mut at = 0;
        while at < bytes.len() && self.state != ChunkState::Done {
            if let ChunkState::Data(left) = self.state {
                let available = (bytes.len() - at) as u64;
                let take = left.min(available) as usize;
                body.extend_from_slice(&bytes[at..at + take]);
                at += take;
                self.state = match left - take as u64 {
                    0 => ChunkState::DataEnd,
                    left => ChunkState::Data(left),
                };
                continue;
            }
            let byte = bytes[at];
            at += 1;
            if byte != b'\n' {
                self.line.push(byte);
                if self.line.len() > 16 * 1024 {
                    return Err(BadChunk);
                }
                continue;
            }
            let line = std::mem::take(&mut self.line);
            let line = String::from_utf8_lossy(&line);
            let line = line.trim();
            self.state = match self.state {
                ChunkState::Size => {
                    let size = line.split(';').next().unwrap_or("").trim();
                    match u64::from_str_radix(size, 16).map_err(|_| BadChunk)? {
                        0 => ChunkState::Trailer,
                        size => ChunkState::Data(size),
                    }
                }
                ChunkState::DataEnd if line.is_empty() => ChunkState::Size,
                ChunkState::DataEnd => return Err(BadChunk),
                ChunkState::Trailer if line.is_empty() => ChunkState::Done,
                state => state,
            };
        }
        Ok(at)
    }

    pub fn done(&self) -> bool {
        self.state == ChunkState::Done
    }
}

// --- bodies -----------------------------------------------------------------------------------

/// A small body can unpack into gigabytes.
const MAX_UNPACKED: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Empty,
    /// The name's extension tells the language, as for files.
    Text {
        name: &'static str,
        text: String,
    },
    Image(Vec<u8>),
    /// The beginning as a table of bytes.
    Binary(String),
    /// Compressed in a way that is not supported.
    Packed(String),
}

/// Everything that can be unpacked; a body that was cut short still gives its beginning.
pub(super) fn unpack(reader: impl Read) -> Option<Vec<u8>> {
    let mut result = Vec::new();
    let mut reader = reader.take(MAX_UNPACKED);
    let outcome = reader.read_to_end(&mut result);
    (outcome.is_ok() || !result.is_empty()).then_some(result)
}

fn decoded(headers: &Headers, bytes: &[u8]) -> Result<Vec<u8>, String> {
    let encoding = header(headers, "Content-Encoding").unwrap_or("").trim();
    let unpacked = match encoding.to_ascii_lowercase().as_str() {
        "" | "identity" => return Ok(bytes.to_vec()),
        "gzip" | "x-gzip" => unpack(flate2::read::MultiGzDecoder::new(bytes)),
        // Some servers send it without the zlib wrapping.
        "deflate" => unpack(flate2::read::ZlibDecoder::new(bytes))
            .or_else(|| unpack(flate2::read::DeflateDecoder::new(bytes))),
        "br" => unpack(brotli_decompressor::Decompressor::new(bytes, 4096)),
        _ => None,
    };
    unpacked.ok_or_else(|| encoding.to_string())
}

/// The body as it was before it was compressed for the way; as it is if that cannot be undone.
pub fn decoded_body(headers: &Headers, bytes: &[u8]) -> Vec<u8> {
    decoded(headers, bytes).unwrap_or_else(|_| bytes.to_vec())
}

/// `application/json`, in small letters and without parameters.
pub fn media_type(headers: &Headers) -> String {
    let value = header(headers, "Content-Type").unwrap_or("");
    let value = value.split(';').next().unwrap_or("");
    value.trim().to_ascii_lowercase()
}

/// A word for the list: `json`, `png`, `html`.
pub fn short_type(headers: &Headers) -> String {
    let media = media_type(headers);
    let kind = media.rsplit('/').next().unwrap_or("");
    let kind = kind.rsplit('+').next().unwrap_or("");
    let kind = kind.strip_prefix("x-").unwrap_or(kind);
    match kind {
        "javascript" => "js".into(),
        "octet-stream" => "binary".into(),
        "www-form-urlencoded" => "form".into(),
        "form-data" => "multipart".into(),
        _ => kind.into(),
    }
}

/// Text, also when its last character was cut in half.
fn as_text(bytes: Vec<u8>) -> Result<String, Vec<u8>> {
    let valid = match std::str::from_utf8(&bytes) {
        Ok(_) => bytes.len(),
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(_) => return Err(bytes),
    };
    if bytes[..valid].contains(&0) {
        return Err(bytes);
    }
    let mut bytes = bytes;
    bytes.truncate(valid);
    String::from_utf8(bytes).map_err(|e| e.into_bytes())
}

pub fn readable(headers: &Headers, bytes: &[u8]) -> Body {
    if bytes.is_empty() {
        return Body::Empty;
    }
    let bytes = match decoded(headers, bytes) {
        Ok(bytes) => bytes,
        Err(encoding) => return Body::Packed(encoding),
    };
    let media = media_type(headers);
    if media.starts_with("image/") && !media.contains("svg") {
        return Body::Image(bytes);
    }
    if media.starts_with("application/grpc") {
        let packed = header(headers, "grpc-encoding").unwrap_or("");
        return Body::Text {
            name: "body.json",
            text: super::traffic::grpc_messages(&bytes, packed),
        };
    }
    let text = match as_text(bytes) {
        Ok(text) => text,
        Err(bytes) => return Body::Binary(hex_table(&bytes)),
    };
    let start = text.trim_start();
    if media.contains("json") || (start.starts_with(['{', '[']) && !media.contains("javascript")) {
        let text = pretty_json(&unescape(&text));
        return Body::Text {
            name: "body.json",
            text,
        };
    }
    if media == "application/x-www-form-urlencoded" {
        let lines = query_pairs(&text).into_iter();
        let lines = lines.map(|(name, value)| format!("{name} = {value}"));
        let text = lines.collect::<Vec<_>>().join("\n");
        return Body::Text {
            name: "body.txt",
            text,
        };
    }
    let name = match media.as_str() {
        "text/css" => "body.css",
        _ if media.contains("javascript") => "body.js",
        _ if media.contains("html") => "body.html",
        _ if media.contains("xml") || start.starts_with("<?xml") => "body.xml",
        _ => "body.txt",
    };
    Body::Text { name, text }
}

/// Letters written as `\u043f` become letters again. Everything that would change the meaning of
/// JSON, such as quotes, stays as it is.
pub fn unescape(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("\\u") {
        return text.into();
    }
    let code = |text: &str| {
        let digits = text.strip_prefix("\\u")?.get(..4)?;
        u16::from_str_radix(digits, 16).ok()
    };
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        result.push_str(&rest[..at]);
        rest = &rest[at..];
        let first = code(rest);
        // Rare characters take two.
        let second = rest.get(6..).and_then(code);
        let units: Vec<u16> = first.into_iter().chain(second).collect();
        let letter = char::decode_utf16(units).next().and_then(Result::ok);
        let letter = letter.filter(|c| *c >= '\u{a1}' && c.is_alphanumeric() || *c > '\u{2fff}');
        let size = match letter {
            Some(letter) => {
                result.push(letter);
                6 * letter.len_utf16()
            }
            // The character after a backslash belongs to it.
            None => {
                let size = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                result.push_str(&rest[..size]);
                size
            }
        };
        rest = &rest[size..];
    }
    result.push_str(rest);
    result.into()
}

/// One value per line. Numbers and the order of keys stay as they came, and so does text that
/// is not JSON after all.
pub fn pretty_json(text: &str) -> String {
    let mut result = String::with_capacity(text.len() * 2);
    let mut depth = 0usize;
    let new_line = |result: &mut String, depth: usize| {
        result.push('\n');
        // Deeper levels are not moved further, or a hostile body would take all the memory.
        result.extend(std::iter::repeat_n("  ", depth.min(60)));
    };
    let mut chars = text.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                result.push(c);
                while let Some(c) = chars.next() {
                    result.push(c);
                    match c {
                        '\\' => result.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '{' | '[' => {
                result.push(c);
                while chars.next_if(|c| c.is_whitespace()).is_some() {}
                let close = if c == '{' { '}' } else { ']' };
                if let Some(c) = chars.next_if_eq(&close) {
                    result.push(c);
                } else {
                    depth += 1;
                    new_line(&mut result, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                new_line(&mut result, depth);
                result.push(c);
            }
            ',' => {
                result.push(c);
                new_line(&mut result, depth);
            }
            ':' => result.push_str(": "),
            // Values one after another, as in streams of events.
            '\n' if depth == 0 => result.push(c),
            c if c.is_whitespace() => {}
            c => result.push(c),
        }
    }
    result
}

/// `00000010  7b 22 61 …  {"a…`
pub fn hex_table(bytes: &[u8]) -> String {
    const MAX: usize = 64 * 1024;
    let mut result = String::new();
    for (index, row) in bytes[..bytes.len().min(MAX)].chunks(16).enumerate() {
        let hex: Vec<String> = row.iter().map(|byte| format!("{byte:02x}")).collect();
        let text = row.iter().map(|byte| match byte {
            0x20..0x7f => *byte as char,
            _ => '.',
        });
        let text: String = text.collect();
        if index > 0 {
            result.push('\n');
        }
        result.push_str(&format!(
            "{:08x}  {:<47}  {text}",
            index * 16,
            hex.join(" ")
        ));
    }
    result
}

pub(crate) fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = text.get(at + 1..at + 3);
        let code = code.filter(|code| code.bytes().all(|b| b.is_ascii_hexdigit()));
        match (
            bytes[at],
            code.and_then(|code| u8::from_str_radix(code, 16).ok()),
        ) {
            (b'%', Some(byte)) => {
                result.push(byte);
                at += 2;
            }
            (b'+', _) => result.push(b' '),
            (byte, _) => result.push(byte),
        }
        at += 1;
    }
    String::from_utf8_lossy(&result).into_owned()
}

/// The words that go with a status code.
pub fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

/// `a=1&b=x%20y`
pub fn query_pairs(query: &str) -> Vec<(String, String)> {
    let parts = query.split('&').filter(|part| !part.is_empty());
    let pairs = parts.map(|part| part.split_once('=').unwrap_or((part, "")));
    pairs
        .map(|(name, value)| (percent_decoded(name), percent_decoded(value)))
        .collect()
}

/// The request as a command for a terminal. `body` is given only if it is plain text.
pub fn curl(method: &str, url: &str, headers: &Headers, body: Option<&str>) -> String {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let mut parts = vec![format!("curl {}", quoted(url))];
    let usual = if body.is_some() { "POST" } else { "GET" };
    if method == "HEAD" {
        parts.push("-I".into());
    } else if method != usual {
        parts.push(format!("-X {}", quoted(method)));
    }
    for (name, value) in headers {
        let own = ["host", "content-length", "connection", "transfer-encoding"];
        let name_lower = name.to_ascii_lowercase();
        if name_lower == "accept-encoding" {
            parts.push("--compressed".into());
        } else if !own.contains(&name_lower.as_str()) && !name_lower.starts_with("proxy-") {
            parts.push(format!("-H {}", quoted(&format!("{name}: {value}"))));
        }
    }
    if let Some(body) = body {
        parts.push(format!("--data-raw {}", quoted(body)));
    }
    parts.join(" \\\n  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_escaped_letters() {
        let cases = [
            (r#""\u043f\u0440 \u00e9""#, "\"пр é\""),
            (r#""\ud83d\ude00!""#, "\"😀!\""),
            (r#""\\u043f \" \n""#, r#""\\u043f \" \n""#),
            (
                r#""\u0022\u000a\u200b\ud83d""#,
                r#""\u0022\u000a\u200b\ud83d""#,
            ),
            (r"\u04", r"\u04"),
            (r"\uяяяя\", r"\uяяяя\"),
        ];
        for (text, expected) in cases {
            assert_eq!(unescape(text), expected);
        }
    }

    fn headers(list: &[(&str, &str)]) -> Headers {
        let list = list.iter();
        list.map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn reads_heads() {
        let head = parse_head(b"POST /a?b=1 HTTP/1.1\r\nHost: x\r\nA:  b:c \r\n\r\n").unwrap();
        assert_eq!(head.request(), Some(("POST", "/a?b=1")));
        assert_eq!(header(&head.headers, "a"), Some("b:c"));
        assert!(head.keeps_alive());
        let head = parse_head(b"HTTP/1.0 404 Not Found\r\n\r\n").unwrap();
        assert_eq!((head.status(), head.keeps_alive()), (Some(404), false));
        assert_eq!(parse_head(b"\r\n"), None);
        assert_eq!(parse_head(b"hello\r\n\r\n").unwrap().request(), None);
        let sent = b"GET http://x/a HTTP/1.1\r\nProxy-Connection: x\r\nHost: x\r\n\r\n";
        let rewritten = rewrite_request(sent, "GET", "/a");
        assert_eq!(rewritten, b"GET /a HTTP/1.1\r\nHost: x\r\n\r\n");
    }

    #[test]
    fn makes_requests_of_what_is_typed() {
        let url = split_url(" HTTPS://Api.Shop.com:8443/cart?id=1#top ").unwrap();
        assert_eq!(
            url,
            ("https", "api.shop.com".into(), 8443, "/cart?id=1".into())
        );
        assert_eq!(
            split_url("http://x").unwrap(),
            ("http", "x".into(), 80, "/".into())
        );
        assert_eq!(split_url("http://x?a=1").unwrap().3, "/?a=1");
        for wrong in ["ftp://x/", "x/y", "http://", "http://x/a b"] {
            assert!(split_url(wrong).is_none(), "{wrong}");
        }
        let headers =
            typed_headers("Accept: */*\nHost: other\n  X-Id :  7 \nnonsense\nContent-Length: 99");
        let request = build_request("POST", "x:81", "/a", &headers, b"hi");
        let expected = "POST /a HTTP/1.1\r\nHost: x:81\r\nAccept: */*\r\nX-Id: 7\r\n\
                        Content-Length: 2\r\nConnection: close\r\n\r\nhi";
        assert_eq!(String::from_utf8(request).unwrap(), expected);
        let bare = build_request("GET", "x", "/", &Vec::new(), b"");
        assert!(!String::from_utf8(bare).unwrap().contains("Content-Length"));
    }

    #[test]
    fn splits_addresses() {
        let split = |text| split_authority(text, 80);
        assert_eq!(split("Api.X:8080"), Some(("api.x".into(), 8080)));
        assert_eq!(split("x"), Some(("x".into(), 80)));
        assert_eq!(split("[::1]:1"), Some(("::1".into(), 1)));
        assert_eq!(split("x:"), Some(("x".into(), 80)));
        for wrong in ["", ":1", "x:y", "x:99999", "[::1"] {
            assert_eq!(split(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn finds_where_bodies_end() {
        let length = headers(&[("content-length", "5")]);
        let chunked = headers(&[
            ("Transfer-Encoding", "gzip, chunked"),
            ("Content-Length", "5"),
        ]);
        assert_eq!(request_framing(&vec![]), Some(Framing::None));
        assert_eq!(request_framing(&length), Some(Framing::Length(5)));
        assert_eq!(request_framing(&chunked), Some(Framing::Chunked));
        assert_eq!(request_framing(&headers(&[("Content-Length", "-1")])), None);
        let two = headers(&[("Content-Length", "1"), ("Content-Length", "2")]);
        assert_eq!(request_framing(&two), None);
        assert_eq!(response_framing("GET", 200, &vec![]), Some(Framing::Close));
        assert_eq!(response_framing("HEAD", 200, &length), Some(Framing::None));
        assert_eq!(response_framing("GET", 304, &length), Some(Framing::None));
    }

    #[test]
    fn takes_bodies_out_of_chunks() {
        let message = b"4;x=1\r\nWiki\r\nA\r\n0123456789\r\n0\r\nTrailer: 1\r\n\r\nNEXT";
        // However the bytes are split between reads.
        for step in [1, 2, 7, message.len()] {
            let (mut chunks, mut body, mut used) = (Chunks::default(), Vec::new(), 0);
            for part in message.chunks(step) {
                used += chunks.feed(part, &mut body).unwrap();
            }
            assert!(chunks.done());
            assert_eq!(body, b"Wiki0123456789");
            assert_eq!(&message[used..], b"NEXT");
        }
        let mut body = Vec::new();
        assert_eq!(Chunks::default().feed(b"zz\r\n", &mut body), Err(BadChunk));
        assert_eq!(
            Chunks::default().feed(b"1\r\nabc\r\n", &mut body),
            Err(BadChunk)
        );
    }

    #[test]
    fn makes_json_readable_without_changing_values() {
        let text = r#"{"b":1.10,"a":[1,{"c":"x, {\" y"}],"e":{ },"f":[]}"#;
        let expected = "{\n  \"b\": 1.10,\n  \"a\": [\n    1,\n    {\n      \"c\": \"x, {\\\" y\"\n    \
                        }\n  ],\n  \"e\": {},\n  \"f\": []\n}";
        assert_eq!(pretty_json(text), expected);
        assert_eq!(pretty_json(expected), expected);
        assert_eq!(pretty_json("]]}"), "\n]\n]\n}");
    }

    #[test]
    fn unpacks_bodies() {
        use std::io::Write;
        let text = "привет ".repeat(100);
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        gzip.write_all(text.as_bytes()).unwrap();
        let gzip = gzip.finish().unwrap();
        let packed = headers(&[("Content-Encoding", "gzip"), ("Content-Type", "text/plain")]);
        let body = |bytes: &[u8]| match readable(&packed, bytes) {
            Body::Text { text, .. } => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(body(&gzip), text);
        assert!(text.starts_with(&body(&gzip[..gzip.len() - 10])));
        let mut deflate = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
        deflate.write_all(b"raw").unwrap();
        let deflate = deflate.finish().unwrap();
        let encoding = headers(&[("Content-Encoding", "deflate")]);
        assert_eq!(decoded(&encoding, &deflate).unwrap(), b"raw");
        let zstd = headers(&[("Content-Encoding", "zstd")]);
        assert_eq!(readable(&zstd, b"xx"), Body::Packed("zstd".into()));
    }

    #[test]
    fn tells_kinds_of_bodies() {
        let of = |media: &str, bytes: &[u8]| readable(&headers(&[("Content-Type", media)]), bytes);
        let text = |name, text: &str| Body::Text {
            name,
            text: text.into(),
        };
        assert_eq!(of("application/json", b""), Body::Empty);
        assert_eq!(of("text/plain", b"{}"), text("body.json", "{}"));
        assert_eq!(
            of("application/atom+xml", b"<a/>"),
            text("body.xml", "<a/>")
        );
        let form = of("application/x-www-form-urlencoded", b"a=1+2&b=%D0%B0&c=%");
        assert_eq!(form, text("body.txt", "a = 1 2\nb = а\nc = %"));
        assert_eq!(of("image/png", b"x"), Body::Image(b"x".into()));
        assert!(matches!(of("", b"\0\x01"), Body::Binary(t) if t.starts_with("00000000  00 01")));
        // Cut in the middle of a letter.
        assert_eq!(
            of("text/plain", &"да".as_bytes()[..3]),
            text("body.txt", "д")
        );
        let short = |media| short_type(&headers(&[("Content-Type", media)]));
        assert_eq!(short("application/problem+json; charset=utf-8"), "json");
        assert_eq!(short("application/x-protobuf"), "protobuf");
    }

    #[test]
    fn writes_curl_commands() {
        let list = headers(&[("Host", "x"), ("Accept-Encoding", "gzip"), ("A", "it's")]);
        assert_eq!(
            curl("PUT", "https://x/a", &list, Some("{}")),
            "curl 'https://x/a' \\\n  -X 'PUT' \\\n  --compressed \\\n  -H 'A: it'\\''s' \\\n  --data-raw '{}'"
        );
        assert_eq!(curl("GET", "http://x/", &vec![], None), "curl 'http://x/'");
    }
}
