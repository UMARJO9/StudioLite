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
    pub const ALL: [(Self, &'static str); 5] = [
        (Self::Data, "Данные"),
        (Self::Image, "Картинки"),
        (Self::Page, "Страницы"),
        (Self::Socket, "WebSocket"),
        (Self::Other, "Прочее"),
    ];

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

pub const METHODS: [&str; 6] = ["GET", "POST", "PUT", "PATCH", "DELETE", "другие"];

/// The place of a method in `METHODS`.
pub fn method_index(method: &str) -> usize {
    let known = METHODS.iter().position(|known| *known == method);
    known.unwrap_or(METHODS.len() - 1)
}

/// Servers nearly every application talks to without the developer asking: statistics,
/// crash reports, advertising, the system's own checks.
const SERVICES: [&str; 34] = [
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
        ] {
            assert!(is_service(host), "{host}");
        }
        for host in [
            "api.shop.com",
            "notgoogle.com",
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
}
