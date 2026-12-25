//! How much of the plan is used, as the chat program tells it.

use serde_json::Value;

use super::time;

#[derive(Debug, Clone, PartialEq)]
enum Scope {
    All,
    /// Only for the model, as it is called in the plan.
    Model(String),
    /// Money spent when the rest is used up.
    Extra,
}

/// A limit that starts anew after a while.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub title: String,
    scope: Scope,
    /// In percent.
    used: f64,
    /// Unix seconds.
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    /// `Max`, if it is known.
    pub plan: Option<String>,
    /// Empty for those who pay by use and have no limits.
    pub windows: Vec<Window>,
    /// What the conversation has cost, in dollars. An estimate.
    pub cost: f64,
}

/// How much of the conversation the model can still remember.
#[derive(Debug, Clone, PartialEq)]
pub struct Memory {
    pub model: String,
    pub used: u64,
    pub total: u64,
}

/// Whole percents that are used. `100` only when there is nothing left.
fn percent(used: f64) -> u32 {
    if used >= 100.0 {
        return 100;
    }
    used.max(0.0).round().min(99.0) as u32
}

impl Window {
    fn read(value: &Value, title: String, scope: Scope) -> Option<Self> {
        Some(Self {
            title,
            scope,
            used: value["utilization"].as_f64()?,
            resets_at: value["resets_at"]
                .as_str()
                .and_then(time::parse_iso)
                .map(|ms| ms.div_euclid(1000)),
        })
    }

    /// Whether it has started anew since it was read.
    pub fn is_over(&self, now: i64) -> bool {
        self.resets_at.is_some_and(|at| at <= now)
    }

    pub fn used(&self, now: i64) -> u32 {
        percent(if self.is_over(now) { 0.0 } else { self.used })
    }
}

impl Memory {
    pub fn read(response: &Value) -> Option<Self> {
        let total = response["maxTokens"].as_u64().filter(|total| *total > 0)?;
        Some(Self {
            model: response["model"].as_str().unwrap_or("").to_string(),
            used: response["totalTokens"].as_u64()?,
            total,
        })
    }

    pub fn percent(&self) -> u32 {
        percent(self.used as f64 * 100.0 / self.total as f64)
    }
}

impl Limits {
    pub fn read(response: &Value) -> Self {
        let limits = &response["rate_limits"];
        let mut windows: Vec<Window> = Vec::new();
        let mut add = |value: &Value, title: &str, scope: Scope| {
            let title = match &scope {
                Scope::Model(model) => format!("{title}, {model}"),
                _ => title.to_string(),
            };
            // The same model may be listed in two ways.
            if !windows.iter().any(|w| w.title == title) {
                windows.extend(Window::read(value, title, scope));
            }
        };
        let week = tr!("Неделя", "Week");
        add(&limits["five_hour"], tr!("5 часов", "5 hours"), Scope::All);
        add(&limits["seven_day"], week, Scope::All);
        for scoped in limits["model_scoped"].as_array().into_iter().flatten() {
            if let Some(model) = scoped["display_name"].as_str() {
                add(scoped, week, Scope::Model(model.into()));
            }
        }
        add(&limits["seven_day_opus"], week, Scope::Model("Opus".into()));
        add(
            &limits["seven_day_sonnet"],
            week,
            Scope::Model("Sonnet".into()),
        );
        if limits["extra_usage"]["is_enabled"] == true {
            add(
                &limits["extra_usage"],
                tr!("Сверх плана", "Beyond the plan"),
                Scope::Extra,
            );
        }
        let plan = response["subscription_type"].as_str().map(|plan| {
            let mut letters = plan.chars();
            let first = letters.next().map(|c| c.to_ascii_uppercase());
            first.into_iter().chain(letters).collect()
        });
        Self {
            plan,
            windows,
            cost: response["session"]["total_cost_usd"]
                .as_f64()
                .unwrap_or(0.0),
        }
    }

    /// The limit that will be reached first with this model. Of those already reached, the one
    /// that holds longest.
    pub fn tightest(&self, model: &str, now: i64) -> Option<&Window> {
        let model = model.to_lowercase();
        let concerns = |window: &&Window| match &window.scope {
            Scope::All => true,
            Scope::Model(only) => model.contains(&only.to_lowercase()),
            Scope::Extra => false,
        };
        let windows = self.windows.iter().filter(concerns);
        windows.min_by_key(|w| {
            let used = w.used(now);
            let later = std::cmp::Reverse(w.resets_at.unwrap_or(0));
            (std::cmp::Reverse(used), (used == 100).then_some(later))
        })
    }
}

/// `35 тыс.`
pub fn tokens(count: u64) -> String {
    match count {
        ..1000 => count.to_string(),
        1000..1_000_000 => trf!("{} тыс.", "{}K", (count + 500) / 1000),
        _ => trf!("{:.1} млн", "{:.1}M", count as f64 / 1e6).replace(".0", ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 2026-12-25T12:00:00Z
    const NOW: i64 = 1_798_200_000;

    #[test]
    fn reads_what_is_used() {
        let window = |used: Value, at: &str| json!({"utilization": used, "resets_at": at});
        let limits = Limits::read(&json!({
            "session": {"total_cost_usd": 0.5},
            "subscription_type": "max",
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": window(json!(42.4), "2026-12-25T14:13:00.123456+00:00"),
                "seven_day": window(json!(30), "2026-12-28T12:00:00Z"),
                "seven_day_opus": window(json!(99.8), "2026-12-28T12:00:00Z"),
                "seven_day_sonnet": null,
                "seven_day_oauth_apps": window(json!(100), "2026-12-28T12:00:00Z"),
                "model_scoped": [
                    {"display_name": "Opus", "utilization": 99.8, "resets_at": null},
                    {"display_name": "New", "utilization": null, "resets_at": null},
                ],
                "extra_usage": {"is_enabled": true, "utilization": 100.0},
            },
        }));
        assert_eq!(limits.plan.as_deref(), Some("Max"));
        let shown = limits
            .windows
            .iter()
            .map(|w| (w.title.as_str(), w.used(NOW)));
        let expected = [
            ("5 часов", 42),
            ("Неделя", 30),
            ("Неделя, Opus", 99),
            ("Сверх плана", 100),
        ];
        assert_eq!(shown.collect::<Vec<_>>(), expected);
        assert_eq!(limits.windows[0].resets_at, Some(NOW + 2 * 3600 + 13 * 60));
        // A limit of one model matters only when it is used.
        let tightest = |model, now| limits.tightest(model, now).unwrap().title.as_str();
        assert_eq!(tightest("claude-sonnet-5", NOW), "5 часов");
        assert_eq!(tightest("claude-opus-5", NOW), "Неделя, Opus");
        // The first one has started anew by then.
        assert_eq!(limits.windows[0].used(NOW + 3 * 3600), 0);
        assert_eq!(tightest("", NOW + 3 * 3600), "Неделя");
    }

    #[test]
    fn of_two_reached_limits_the_longer_one_counts() {
        let window = |at: &str| json!({"utilization": 100, "resets_at": at});
        let limits = Limits::read(&json!({"rate_limits": {
            "five_hour": window("2026-12-25T14:00:00Z"),
            "seven_day": window("2026-12-28T12:00:00Z"),
        }}));
        assert_eq!(limits.tightest("", NOW).unwrap().title, "Неделя");
    }

    #[test]
    fn there_may_be_no_limits() {
        let answer = json!({"session": {"total_cost_usd": 0.25}, "subscription_type": null,
            "rate_limits_available": false, "rate_limits": null});
        let limits = Limits::read(&answer);
        assert!(limits.windows.is_empty() && limits.plan.is_none());
        assert_eq!(limits.cost, 0.25);
        assert_eq!(limits.tightest("", NOW), None);
        assert_eq!(Memory::read(&json!({})), None);
    }

    #[test]
    fn counts_tokens() {
        let answer = json!({"totalTokens": 35_400, "maxTokens": 200_000, "model": "m"});
        assert_eq!(Memory::read(&answer).unwrap().percent(), 18);
        let texts = [512, 35_400, 200_000, 1_000_000, 1_250_000].map(tokens);
        assert_eq!(texts, ["512", "35 тыс.", "200 тыс.", "1 млн", "1.2 млн"]);
    }
}
