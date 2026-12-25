//! Sorting requests: what kind of content they carry and whether they are the application's
//! own or belong to the services around it.

/// What a response carries, as far as the filters go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// JSON, XML, forms, plain text, Protobuf: what an API speaks.
    Data,
    Image,
    /// Pages with their styles and scripts.
    Page,
    Socket,
    Other,
}

impl Kind {
    pub fn all() -> [(Self, &'static str); 5] {
        [
            (Self::Data, tr!("Данные", "Data")),
            (Self::Image, tr!("Картинки", "Images")),
            (Self::Page, tr!("Страницы", "Pages")),
            (Self::Socket, "WebSocket"),
            (Self::Other, tr!("Прочее", "Other")),
        ]
    }

    /// `media` is `application/json`, in small letters and without parameters.
    pub fn of(media: &str) -> Self {
        let (group, name) = media.split_once('/').unwrap_or((media, ""));
        let name = name.rsplit('+').next().unwrap_or(name);
        let name = name.strip_prefix("x-").unwrap_or(name);
        match (group, name) {
            ("image", _) => Self::Image,
            (_, "html" | "css" | "javascript" | "ecmascript" | "xhtml") => Self::Page,
            (_, "json" | "xml" | "www-form-urlencoded" | "form-data" | "protobuf" | "msgpack") => {
                Self::Data
            }
            (_, "grpc" | "graphql" | "ndjson" | "event-stream" | "plain" | "csv") => Self::Data,
            _ => Self::Other,
        }
    }
}

const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

/// The usual methods, and a name for all the others at the end.
pub fn methods() -> [&'static str; 6] {
    let [get, post, put, patch, delete] = METHODS;
    [get, post, put, patch, delete, tr!("другие", "other")]
}

/// The place of a method in `methods`.
pub fn method_index(method: &str) -> usize {
    let known = METHODS.iter().position(|known| *known == method);
    known.unwrap_or(METHODS.len())
}

/// Servers nearly every application talks to without the developer asking: statistics,
/// crash reports, advertising, the system's own checks and the clouds of phone makers.
const SERVICES: &[&str] = &[
    "googleapis.com",
    "gstatic.com",
    "google.com",
    "google-analytics.com",
    "googletagmanager.com",
    "googleadservices.com",
    "googlesyndication.com",
    "googleusercontent.com",
    "doubleclick.net",
    "gvt1.com",
    "gvt2.com",
    "app-measurement.com",
    "crashlytics.com",
    "firebaseio.com",
    "firebaseinstallations.googleapis.com",
    "android.com",
    "facebook.com",
    "fbcdn.net",
    "appsflyer.com",
    "appsflyersdk.com",
    "adjust.com",
    "branch.io",
    "amplitude.com",
    "mixpanel.com",
    "segment.io",
    "sentry.io",
    "bugsnag.com",
    "onesignal.com",
    "yandex.net",
    "appmetrica.yandex.ru",
    "mc.yandex.ru",
    "app.link",
    "unity3d.com",
    "applovin.com",
    "samsung.com",
    "samsungapps.com",
    "samsungcloud.com",
    "samsungcloudsolution.com",
    "samsungdm.com",
    "samsungosp.com",
    "samsungqbe.com",
    "xiaomi.com",
    "xiaomi.net",
    "mi.com",
    "miui.com",
    "huawei.com",
    "hicloud.com",
    "dbankcloud.com",
    "hihonor.com",
    "heytapmobi.com",
    "heytapmobile.com",
    "coloros.com",
    "oppomobile.com",
    "oneplus.com",
    "vivo.com",
    "vivoglobal.com",
];

/// `host` may have a port.
pub fn is_service(host: &str) -> bool {
    let host = host.rsplit_once(':').map_or(host, |(name, port)| {
        if port.parse::<u16>().is_ok() {
            name
        } else {
            host
        }
    });
    let host = host.to_ascii_lowercase();
    SERVICES.iter().any(|service| {
        host == *service
            || host
                .strip_suffix(service)
                .is_some_and(|rest| rest.ends_with('.'))
    })
}

/// The name of the GraphQL operation in the body of a request: all of them go to one
/// address, so the name is what tells them apart.
pub fn graphql_operation(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    // Several operations may be sent at once.
    let request = value
        .as_array()
        .map_or(&value, |list| list.first().unwrap_or(&value));
    let query = request.get("query")?.as_str()?;
    let given = request.get("operationName").and_then(|name| name.as_str());
    if let Some(name) = given.filter(|name| !name.is_empty()) {
        return Some(name.to_string());
    }
    // `query GetCart($id: ID!) { … }`
    let lines = query
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'));
    let text = lines.collect::<Vec<_>>().join(" ");
    let mut words = text.split_whitespace();
    let kind = words.next()?;
    if !["query", "mutation", "subscription"].contains(&kind) {
        return None;
    }
    let name = words.next()?.split(['(', '{', '@']).next()?;
    let valid = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    valid.then(|| name.to_string())
}

/// The messages of a gRPC body as JSON. Each one comes with a mark of compression and its
/// length before it; what is inside is Protobuf, whose fields have numbers and no names.
pub fn grpc_messages(body: &[u8], encoding: &str) -> String {
    let mut messages = Vec::new();
    let mut rest = body;
    while rest.len() >= 5 {
        let length = u32::from_be_bytes([rest[1], rest[2], rest[3], rest[4]]) as usize;
        // The end of a large body was not kept.
        let Some(data) = rest.get(5..5 + length) else {
            messages.push(serde_json::json!(tr!(
                "…сообщение сохранено не целиком",
                "…the message was not kept in full"
            )));
            break;
        };
        let unpacked = match (rest[0], encoding.trim()) {
            (0, _) => Some(data.to_vec()),
            (_, "gzip") => super::http::unpack(flate2::read::MultiGzDecoder::new(data)),
            (_, "deflate") => super::http::unpack(flate2::read::ZlibDecoder::new(data)),
            _ => None,
        };
        rest = &rest[5 + length..];
        messages.push(match unpacked {
            None => serde_json::json!(trf!(
                "сжато «{encoding}», {length} байт",
                "compressed with “{encoding}”, {length} bytes"
            )),
            Some(data) if data.is_empty() => serde_json::json!({}),
            Some(data) => match super::binary::protobuf(&data) {
                Some(value) => value,
                None => serde_json::json!(trf!(
                    "не Protobuf, {} байт",
                    "not Protobuf, {} bytes",
                    data.len()
                )),
            },
        });
    }
    let value = match messages.len() {
        1 => messages.remove(0),
        _ => serde_json::Value::Array(messages),
    };
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// How a gRPC call has gone wrong, by the headers at its end. None if it went well or this is
/// not gRPC.
pub fn grpc_error(headers: &[(String, String)]) -> Option<String> {
    let get = |name: &str| {
        headers
            .iter()
            .find(|pair| pair.0.eq_ignore_ascii_case(name))
    };
    let status = get("grpc-status")?.1.trim();
    let name = match status {
        "0" => return None,
        "1" => "CANCELLED",
        "2" => "UNKNOWN",
        "3" => "INVALID_ARGUMENT",
        "4" => "DEADLINE_EXCEEDED",
        "5" => "NOT_FOUND",
        "6" => "ALREADY_EXISTS",
        "7" => "PERMISSION_DENIED",
        "8" => "RESOURCE_EXHAUSTED",
        "9" => "FAILED_PRECONDITION",
        "10" => "ABORTED",
        "11" => "OUT_OF_RANGE",
        "12" => "UNIMPLEMENTED",
        "13" => "INTERNAL",
        "14" => "UNAVAILABLE",
        "15" => "DATA_LOSS",
        "16" => "UNAUTHENTICATED",
        _ => "",
    };
    let message = get("grpc-message").map(|pair| super::http::percent_decoded(&pair.1));
    let mut text = trf!(
        "gRPC: ошибка {status} {name}",
        "gRPC: error {status} {name}"
    )
    .trim()
    .to_string();
    if let Some(message) = message.filter(|message| !message.is_empty()) {
        text = format!("{text} — {message}");
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_requests() {
        let kinds = [
            ("application/json", Kind::Data),
            ("application/problem+json", Kind::Data),
            ("application/x-www-form-urlencoded", Kind::Data),
            ("text/plain", Kind::Data),
            ("image/webp", Kind::Image),
            ("text/html", Kind::Page),
            ("application/javascript", Kind::Page),
            ("application/octet-stream", Kind::Other),
            ("", Kind::Other),
        ];
        for (media, kind) in kinds {
            assert_eq!(Kind::of(media), kind, "{media}");
        }
        assert_eq!((method_index("PUT"), method_index("OPTIONS")), (2, 5));
        for host in [
            "firebaseinstallations.googleapis.com",
            "GOOGLE.com:443",
            "t.appsflyer.com",
            "api.samsungcloud.com",
        ] {
            assert!(is_service(host), "{host}");
        }
        for host in [
            "api.shop.com",
            "notgoogle.com",
            "taxi.com",
            "google.com.evil.io",
            "10.0.2.2:8080",
        ] {
            assert!(!is_service(host), "{host}");
        }
    }

    #[test]
    fn names_graphql_operations() {
        let name = |body: &str| graphql_operation(body.as_bytes());
        let named = r#"{"operationName":"GetCart","query":"query GetCart { cart { id } }"}"#;
        assert_eq!(name(named).as_deref(), Some("GetCart"));
        let unnamed = r##"{"query":"# корзина\nmutation AddItem($id: ID!) { add(id: $id) }"}"##;
        assert_eq!(name(unnamed).as_deref(), Some("AddItem"));
        let many = r#"[{"query":"subscription OnOrder{order{id}}"}]"#;
        assert_eq!(name(many).as_deref(), Some("OnOrder"));
        for other in [
            r#"{"query":"{ cart { id } }"}"#,
            r#"{"a":1}"#,
            "not json",
            "",
        ] {
            assert_eq!(name(other), None, "{other}");
        }
    }

    #[test]
    fn reads_grpc() {
        // Field 1 is the text "hi", field 2 is the number 7.
        let message = [0x0a, 2, b'h', b'i', 0x10, 7];
        let mut body = vec![0, 0, 0, 0, 6];
        body.extend(message);
        let one: serde_json::Value = serde_json::from_str(&grpc_messages(&body, "")).unwrap();
        assert!(one.is_object(), "{one}");
        assert!(one.to_string().contains("hi") && one.to_string().contains('7'));
        // Two of them, and a third that was cut.
        body.extend([0, 0, 0, 0, 6]);
        body.extend(message);
        body.extend([0, 0, 0, 0, 9, 1]);
        let many: serde_json::Value = serde_json::from_str(&grpc_messages(&body, "")).unwrap();
        assert_eq!(many.as_array().unwrap().len(), 3);
        assert_eq!(grpc_messages(&[], ""), "[]");

        let pair = |name: &str, value: &str| (name.to_string(), value.to_string());
        let failed = [
            pair("grpc-status", "5"),
            pair("Grpc-Message", "no%20such%20cart"),
        ];
        assert_eq!(
            grpc_error(&failed).as_deref(),
            Some("gRPC: ошибка 5 NOT_FOUND — no such cart")
        );
        assert_eq!(grpc_error(&[pair("grpc-status", "0")]), None);
        assert_eq!(grpc_error(&[pair("content-type", "x")]), None);
    }
}
