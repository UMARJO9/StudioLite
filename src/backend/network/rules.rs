//! What the user makes of the traffic: answers given in place of the server, and a slow network.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    /// The server answers as usual; only the delay is added.
    #[default]
    Pass,
    /// The application gets this answer, and the server is not asked.
    Respond,
    /// The connection is closed without an answer.
    Fail,
}

/// What to do with the requests that match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Rule {
    pub enabled: bool,
    /// Empty for any.
    pub method: String,
    /// A part of the address; `*` stands for anything.
    pub pattern: String,
    pub action: Action,
    /// Before anything else is done.
    pub delay_ms: u32,
    pub status: u16,
    pub content_type: String,
    pub body: String,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            enabled: true,
            method: String::new(),
            pattern: String::new(),
            action: Action::Respond,
            delay_ms: 0,
            status: 200,
            content_type: "application/json".into(),
            body: String::new(),
        }
    }
}

impl Rule {
    /// `url` is whole: `https://host/path?query`.
    pub fn matches(&self, method: &str, url: &str) -> bool {
        let pattern = self.pattern.trim();
        if !self.enabled || pattern.is_empty() {
            return false;
        }
        let any = self.method.trim().is_empty();
        if !any && !self.method.trim().eq_ignore_ascii_case(method) {
            return false;
        }
        // The parts have to come one after another, with anything between them.
        let (url, pattern) = (url.to_lowercase(), pattern.to_lowercase());
        let mut rest = url.as_str();
        pattern.split('*').all(|part| match rest.find(part) {
            Some(at) => {
                rest = &rest[at + part.len()..];
                true
            }
            None => false,
        })
    }

    /// `GET api.shop.com/cart`
    pub fn title(&self) -> String {
        let method = self.method.trim().to_uppercase();
        let pattern = match self.pattern.trim() {
            "" => tr!("адрес не задан", "no address given"),
            pattern => pattern,
        };
        format!("{method} {pattern}").trim().to_string()
    }
}

/// A network worse than it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Shaping {
    /// Nothing gets through.
    pub offline: bool,
    /// Added to every request.
    pub latency_ms: u32,
    /// Bytes a second for everything together; 0 for no limit.
    pub down: u32,
    pub up: u32,
}

impl Shaping {
    /// Names, descriptions and what they stand for.
    pub fn presets() -> [(&'static str, &'static str, Self); 5] {
        [
            (
                tr!("Без ограничений", "No limits"),
                tr!("как есть", "as is"),
                Self::new(false, 0, 0, 0),
            ),
            (
                tr!("Wi‑Fi с помехами", "Poor Wi‑Fi"),
                tr!("5 Мбит/с, задержка 40 мс", "5 Mbit/s, 40 ms delay"),
                Self::new(false, 40, 625_000, 250_000),
            ),
            (
                tr!("Быстрый 3G", "Fast 3G"),
                tr!("1,6 Мбит/с, задержка 150 мс", "1.6 Mbit/s, 150 ms delay"),
                Self::new(false, 150, 200_000, 93_750),
            ),
            (
                tr!("Медленный 3G", "Slow 3G"),
                tr!("400 кбит/с, задержка 400 мс", "400 kbit/s, 400 ms delay"),
                Self::new(false, 400, 50_000, 50_000),
            ),
            (
                tr!("Нет сети", "No network"),
                tr!("запросы обрываются", "requests fail"),
                Self::new(true, 0, 0, 0),
            ),
        ]
    }

    const fn new(offline: bool, latency_ms: u32, down: u32, up: u32) -> Self {
        Self {
            offline,
            latency_ms,
            down,
            up,
        }
    }

    pub fn is_off(&self) -> bool {
        *self == Self::default()
    }

    /// The name of the preset, if it is one.
    pub fn name(&self) -> &'static str {
        let preset = Self::presets().into_iter().find(|preset| preset.2 == *self);
        preset.map_or(tr!("Своя скорость", "Custom speed"), |preset| {
            preset.0
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_match_parts_of_addresses() {
        let rule = |method: &str, pattern: &str| Rule {
            method: method.into(),
            pattern: pattern.into(),
            ..Default::default()
        };
        let url = "https://api.shop.com/v1/cart/42?full=1";
        assert!(rule("", "/cart").matches("GET", url));
        assert!(rule("post", "API.shop.com/*/cart/*").matches("POST", url));
        assert!(!rule("POST", "/cart").matches("GET", url));
        assert!(!rule("", "cart*api").matches("GET", url));
        assert!(!rule("", " ").matches("GET", url));
        let off = Rule {
            enabled: false,
            ..rule("", "/cart")
        };
        assert!(!off.matches("GET", url));
        assert_eq!(rule("get", " /cart ").title(), "GET /cart");
        assert_eq!(Shaping::default().name(), "Без ограничений");
        assert_eq!(Shaping::presets()[3].2.name(), "Медленный 3G");
    }
}
