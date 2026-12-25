//! Recorded traffic as a HAR file, the format browsers and other inspectors understand, and
//! back from it.

use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};

use super::network::{Exchange, Message, Note, Socket};
use crate::backend::network::proxy::MAX_BODY;
use crate::text::events::{self, Names, Protocol};
use crate::text::http::{self, Headers};
use crate::text::time;
use crate::text::websocket::{self, Kind};

fn headers_json(headers: &Headers) -> Value {
    let pair = |(name, value): &(String, String)| json!({"name": name, "value": value});
    headers.iter().map(pair).collect()
}

/// The body as it was before it was compressed for the way, as text if it is text.
fn content(message: &Message) -> (Vec<u8>, Value) {
    let bytes = http::decoded_body(&message.headers, &message.body);
    let mut content = json!({
        "size": bytes.len(),
        "mimeType": http::media_type(&message.headers),
    });
    match std::str::from_utf8(&bytes) {
        Ok(text) => content["text"] = text.into(),
        Err(_) => {
            content["text"] = BASE64_STANDARD.encode(&bytes).into();
            content["encoding"] = "base64".into();
        }
    }
    (bytes, content)
}

fn milliseconds(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 1e6).round() / 1e3
}

fn entry(exchange: &Exchange) -> Value {
    let end = exchange.finished.unwrap_or_else(Instant::now);
    let total = end.saturating_duration_since(exchange.started);
    let wait = exchange
        .responded
        .map_or(total, |at| at.saturating_duration_since(exchange.started));
    let query = exchange.path.split_once('?').map_or("", |(_, query)| query);
    let pair = |(name, value): (String, String)| json!({"name": name, "value": value});
    let version = if exchange.http2 { "HTTP/2" } else { "HTTP/1.1" };
    let mut request = json!({
        "method": exchange.method,
        "url": exchange.url(),
        "httpVersion": version,
        "headers": headers_json(&exchange.request.headers),
        "queryString": http::query_pairs(query).into_iter().map(pair).collect::<Value>(),
        "cookies": [],
        "headersSize": -1,
        "bodySize": exchange.request.body.len(),
    });
    if !exchange.request.body.is_empty() {
        let (_, mut data) = content(&exchange.request);
        data.as_object_mut().map(|data| data.remove("size"));
        request["postData"] = data;
    }
    let status = exchange.status.unwrap_or(0);
    let mut entry = json!({
        "startedDateTime": time::iso(exchange.time),
        "time": milliseconds(total),
        "request": request,
        "response": {
            "status": status,
            "statusText": http::reason(status),
            "httpVersion": version,
            "headers": headers_json(&exchange.response.headers),
            "cookies": [],
            "content": content(&exchange.response).1,
            "redirectURL": http::header(&exchange.response.headers, "Location").unwrap_or(""),
            "headersSize": -1,
            "bodySize": exchange.response.body.len(),
        },
        "cache": {},
        "timings": {
            "send": 0,
            "wait": milliseconds(wait),
            "receive": milliseconds(total.saturating_sub(wait)),
        },
    });
    if let Some(error) = &exchange.error {
        entry["response"]["_error"] = error.as_str().into();
    }
    // As browsers write them.
    if let Some(socket) = &exchange.socket {
        entry["_resourceType"] = "websocket".into();
        let message = |note: &Note| {
            let text = std::str::from_utf8(&note.message.data).ok();
            let opcode = match note.message.kind {
                Kind::Text => 1,
                Kind::Binary => 2,
                Kind::Close => 8,
                Kind::Ping => 9,
                Kind::Pong => 10,
            };
            json!({
                "type": if note.sent { "send" } else { "receive" },
                "time": note.time as f64 / 1000.0,
                "opcode": opcode,
                "data": match text {
                    Some(text) if opcode != 2 => text.to_string(),
                    _ => BASE64_STANDARD.encode(&note.message.data),
                },
            })
        };
        entry["_webSocketMessages"] = socket.notes.iter().map(message).collect();
    }
    entry
}

/// Connections that were not read are left out: there is nothing in them to keep.
pub fn export<'a>(exchanges: impl Iterator<Item = &'a Exchange>) -> Value {
    let entries: Vec<Value> = exchanges.filter(|e| !e.is_opaque()).map(entry).collect();
    json!({"log": {
        "version": "1.2",
        "creator": {"name": "StudioLite", "version": env!("CARGO_PKG_VERSION")},
        "entries": entries,
    }})
}

/// `HTTP/2`, `h2`, `http/2.0`
fn is_two(version: &str) -> bool {
    let version = version.to_ascii_lowercase();
    version == "h2" || version.starts_with("http/2")
}

fn headers_of(value: &Value) -> Headers {
    let list = value.as_array().map_or(&[][..], Vec::as_slice);
    let pair = |pair: &Value| {
        let name = pair["name"].as_str()?;
        // The bodies in the file are not compressed any more.
        let packed = name.eq_ignore_ascii_case("content-encoding");
        (!packed).then(|| {
            (
                name.to_string(),
                pair["value"].as_str().unwrap_or("").to_string(),
            )
        })
    };
    list.iter().filter_map(pair).collect()
}

fn body_of(content: &Value) -> Vec<u8> {
    let text = content["text"].as_str().unwrap_or("");
    let mut bytes = match content["encoding"].as_str() {
        Some("base64") => BASE64_STANDARD.decode(text).unwrap_or_default(),
        _ => text.as_bytes().to_vec(),
    };
    bytes.truncate(MAX_BODY as usize);
    bytes
}

fn duration(value: &Value) -> Duration {
    let milliseconds = value.as_f64().filter(|ms| ms.is_finite() && *ms > 0.0);
    Duration::from_secs_f64(milliseconds.unwrap_or(0.0).min(86_400_000.0) / 1000.0)
}

fn exchange_of(entry: &Value, id: u64, now: Instant) -> Option<Exchange> {
    let (request, response) = (&entry["request"], &entry["response"]);
    let url = request["url"].as_str()?;
    let (scheme, host, port, path) = http::split_url(url)?;
    let host = match (scheme, port) {
        ("http", 80) | ("https", 443) => host,
        _ => format!("{host}:{port}"),
    };
    let total = duration(&entry["time"]);
    let wait = duration(&entry["timings"]["wait"]).min(total);
    // The moments are gone; only what lay between them is known.
    let started = now.checked_sub(total).unwrap_or(now);
    let status = response["status"].as_u64().filter(|status| *status > 0);
    let request_body = body_of(&request["postData"]);
    let response_body = body_of(&response["content"]);
    let message = |headers: &Value, body: Vec<u8>| Message {
        headers: headers_of(headers),
        size: body.len() as u64,
        body,
    };
    let mut exchange = Exchange {
        id,
        method: request["method"].as_str().unwrap_or("GET").to_uppercase(),
        scheme,
        host,
        path,
        time: entry["startedDateTime"]
            .as_str()
            .and_then(time::parse_iso)
            .unwrap_or(0),
        started,
        responded: status.map(|_| started + wait),
        finished: Some(started + total),
        status: status.map(|status| status.min(999) as u16),
        request: message(&request["headers"], request_body),
        response: message(&response["headers"], response_body),
        socket: None,
        error: response["_error"].as_str().map(String::from),
        rule: None,
        resent: false,
        operation: None,
        http2: request["httpVersion"].as_str().is_some_and(is_two),
    };
    if let Some(messages) = entry["_webSocketMessages"].as_array() {
        let address = format!("GET {} HTTP/1.1", exchange.path);
        let protocol = Protocol::new(&address, &exchange.response.headers);
        let mut socket = Socket {
            names: Names::new(None),
            ..Default::default()
        };
        for message in messages {
            let text = message["data"].as_str().unwrap_or("");
            let kind = match message["opcode"].as_u64() {
                Some(2) => Kind::Binary,
                Some(8) => Kind::Close,
                Some(9) => Kind::Ping,
                Some(10) => Kind::Pong,
                _ => Kind::Text,
            };
            let data = match kind {
                Kind::Binary => BASE64_STANDARD.decode(text).unwrap_or_default(),
                _ => text.as_bytes().to_vec(),
            };
            let message_of = websocket::Message {
                kind,
                size: data.len() as u64,
                data,
            };
            socket.add(Note {
                number: socket.count,
                sent: message["type"].as_str() == Some("send"),
                time: (message["time"].as_f64().unwrap_or(0.0) * 1000.0) as i64,
                about: events::describe(&message_of, protocol),
                message: message_of,
            });
        }
        exchange.socket = Some(socket);
    }
    Some(exchange)
}

/// The exchanges of a HAR file, numbered from `first_id`. At most `limit` of them, the latest.
pub fn import(har: &Value, first_id: u64, limit: usize) -> Result<Vec<Exchange>, &'static str> {
    let entries = har["log"]["entries"].as_array();
    let entries = entries.ok_or(tr!(
        "в файле нет записи запросов (log.entries)",
        "the file has no recorded requests (log.entries)"
    ))?;
    let now = Instant::now();
    let skipped = entries.len().saturating_sub(limit);
    let entries = entries.iter().skip(skipped).zip(first_id..);
    Ok(entries
        .filter_map(|(entry, id)| exchange_of(entry, id, now))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::network::proxy::Event;
    use crate::model::network::Network;

    #[test]
    fn what_is_saved_can_be_opened() {
        let mut network = Network::default();
        let at = Instant::now();
        let pair = |name: &str, value: &str| (name.to_string(), value.to_string());
        let started = |id, method: &str, path: &str| Event::Started {
            id,
            at,
            method: method.into(),
            scheme: "https",
            host: "shop.com:8443".into(),
            path: path.into(),
            headers: vec![pair("Content-Type", "application/json")],
        };
        let responded = |id, status, headers| Event::Responded {
            id,
            at,
            status,
            headers,
        };
        let traffic = |id, sent, data: &[u8]| Event::Traffic {
            id,
            sent,
            size: data.len() as u64,
            data: data.to_vec(),
        };
        // gzip of `{"ok":true}`
        let packed = [
            0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3, 0xab, 0x56, 0xca, 0xcf, 0x56, 0xb2, 0x2a, 0x29,
            0x2a, 0x4d, 0xad, 5, 0, 0x8b, 0x99, 0xb8, 0xd7, 11, 0, 0, 0,
        ];
        let json = vec![
            pair("Content-Type", "application/json"),
            pair("Content-Encoding", "gzip"),
        ];
        let upgrade = vec![pair("Upgrade", "websocket"), pair("Connection", "Upgrade")];
        let hello = websocket::Message {
            kind: Kind::Text,
            data: br#"{"type":"hello"}"#.to_vec(),
            size: 16,
        };
        let events = [
            started(1, "POST", "/cart?id=7"),
            traffic(1, true, br#"{"qty":2}"#),
            responded(1, 201, json),
            traffic(1, false, &packed),
            Event::Finished {
                id: 1,
                at,
                error: None,
            },
            started(2, "GET", "/img"),
            responded(2, 200, vec![pair("Content-Type", "image/png")]),
            traffic(2, false, &[0x89, 0x50, 0xff, 0x00]),
            Event::Finished {
                id: 2,
                at,
                error: Some("оборвалось".into()),
            },
            started(3, "GET", "/ws"),
            responded(3, 101, upgrade),
            Event::Message {
                id: 3,
                sent: false,
                time: 1_798_103_112_345,
                about: events::describe(&hello, Protocol::new("GET /ws HTTP/1.1", &Vec::new())),
                message: hello,
            },
            // Nothing is known about what is inside.
            started(4, "CONNECT", ""),
        ];
        for event in events {
            network.receive(0, event);
        }
        let har = export(network.exchanges.iter());
        let text = serde_json::to_string(&har).unwrap();
        let again = import(&serde_json::from_str(&text).unwrap(), 10, 100).unwrap();
        let short: Vec<_> = again
            .iter()
            .map(|e| (e.id, e.method.as_str(), e.url(), e.status))
            .collect();
        assert_eq!(
            short,
            [
                (
                    10,
                    "POST",
                    "https://shop.com:8443/cart?id=7".to_string(),
                    Some(201)
                ),
                (
                    11,
                    "GET",
                    "https://shop.com:8443/img".to_string(),
                    Some(200)
                ),
                (12, "GET", "https://shop.com:8443/ws".to_string(), Some(101)),
            ]
        );
        assert_eq!(again[0].request.body, br#"{"qty":2}"#);
        // Unpacked, and no longer said to be packed.
        assert_eq!(again[0].response.body, br#"{"ok":true}"#);
        assert!(http::header(&again[0].response.headers, "Content-Encoding").is_none());
        assert_eq!(again[1].response.body, [0x89, 0x50, 0xff, 0x00]);
        assert_eq!(again[1].error.as_deref(), Some("оборвалось"));
        let socket = again[2].socket.as_ref().unwrap();
        assert_eq!((socket.count, socket.notes[0].sent), (1, false));
        assert_eq!(socket.notes[0].about.name, "hello");
        assert_eq!(socket.notes[0].time, 1_798_103_112_345);
        assert!(
            har["log"]["entries"][0]["startedDateTime"]
                .as_str()
                .unwrap()
                .ends_with('Z')
        );

        // Files of other programs: only the latest fit, and nonsense is told apart.
        assert_eq!(import(&har, 1, 2).unwrap()[0].path, "/img");
        assert!(import(&json!({"a": 1}), 1, 10).is_err());
    }
}
