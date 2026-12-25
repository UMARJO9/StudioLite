//! What the chat's program does aside: agents it has sent and commands left running.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::chat_protocol::{Item, ItemKind};
use super::chat_steps::plural;
use super::time;

/// Steps of an agent kept with its call; the earliest are dropped first.
pub const MAX_STEPS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Agent,
    Command,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Started {
    pub id: String,
    /// The call it comes from.
    pub call: String,
    pub kind: Kind,
    pub title: String,
    /// Which agent it is.
    pub agent: Option<String>,
    /// The answer does not wait for it.
    pub background: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TaskUpdate {
    Started(Started),
    /// What it does now, in the words of the program.
    Progress {
        id: String,
        doing: String,
    },
    /// The answer goes on without waiting for it any more.
    Moved(String),
    Ended {
        id: String,
        outcome: Outcome,
        /// The report of an agent, or what is said of a command.
        summary: String,
        /// Where a command has written to.
        output: String,
        duration_ms: Option<u64>,
    },
    /// All that run in the background now.
    Alive(Vec<String>),
}

/// Tokens of all requests an agent has made. Every request sends the whole conversation, most of
/// it from the cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, rename = "input_tokens")]
    pub input: u64,
    #[serde(default, rename = "cache_creation_input_tokens")]
    pub written: u64,
    #[serde(default, rename = "cache_read_input_tokens")]
    pub read: u64,
    #[serde(default, rename = "output_tokens")]
    pub output: u64,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.input + self.written + self.read + self.output
    }

    /// Sums up the record the program keeps of an agent, a line for each message.
    pub fn sum(record: &str) -> Option<Self> {
        let mut answers = Answers::default();
        answers.read(record);
        (!answers.0.is_empty()).then(|| answers.sum())
    }
}

/// What each answer has taken, by its id.
#[derive(Default)]
pub struct Answers(HashMap<String, Usage>);

impl Answers {
    pub fn read(&mut self, record: &str) {
        #[derive(Deserialize)]
        struct Line {
            message: Message,
        }
        #[derive(Deserialize)]
        struct Message {
            id: String,
            usage: Usage,
        }
        let lines = record.lines().filter(|line| line.contains("\"usage\""));
        let lines = lines.filter_map(|line| serde_json::from_str::<Line>(line).ok());
        // An answer takes a line for each of its parts, all with the numbers of the whole.
        self.0
            .extend(lines.map(|line| (line.message.id, line.message.usage)));
    }

    pub fn sum(&self) -> Usage {
        self.0.values().fold(Usage::default(), |sum, usage| Usage {
            input: sum.input + usage.input,
            written: sum.written + usage.written,
            read: sum.read + usage.read,
            output: sum.output + usage.output,
        })
    }
}

/// What a whole chat has used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatUsage {
    pub all: Usage,
    /// The part of it that went to agents.
    pub agents: u64,
}

pub fn read(data: &Value) -> Option<TaskUpdate> {
    let text = |key: &str| data[key].as_str().unwrap_or("").to_string();
    let id = text("task_id");
    // The program's own housekeeping is of no interest.
    if data["ambient"] == true || data["skip_transcript"] == true {
        return None;
    }
    Some(match data["subtype"].as_str()? {
        "task_started" => TaskUpdate::Started(Started {
            id,
            call: text("tool_use_id"),
            kind: match data["task_type"].as_str().unwrap_or("") {
                "local_agent" | "remote_agent" => Kind::Agent,
                "local_bash" => Kind::Command,
                // Older programs do not tell the type.
                "" if data["subagent_type"].is_string() => Kind::Agent,
                _ => Kind::Other,
            },
            title: text("description"),
            agent: data["subagent_type"].as_str().map(String::from),
            background: data["is_backgrounded"] != false,
        }),
        "task_progress" => TaskUpdate::Progress {
            id,
            doing: match text("summary") {
                summary if summary.is_empty() => text("description"),
                summary => summary,
            },
        },
        "task_updated" if data["patch"]["is_backgrounded"] == true => TaskUpdate::Moved(id),
        "task_notification" => TaskUpdate::Ended {
            id,
            outcome: match data["status"].as_str() {
                Some("failed") => Outcome::Failed,
                Some("stopped") => Outcome::Stopped,
                _ => Outcome::Done,
            },
            summary: text("summary"),
            output: text("output_file"),
            duration_ms: data["duration_ms"]
                .as_u64()
                .or(data["usage"]["duration_ms"].as_u64()),
        },
        "background_tasks_changed" => {
            let tasks = data["tasks"].as_array()?.iter();
            let ids = tasks.filter_map(|task| task["task_id"].as_str());
            TaskUpdate::Alive(ids.map(String::from).collect())
        }
        _ => return None,
    })
}

/// How a task ended, in a word or two.
pub fn ending(outcome: Outcome, duration_ms: Option<u64>) -> String {
    let word = match outcome {
        Outcome::Done => tr!("Завершено", "Completed"),
        Outcome::Failed => tr!("Завершено с ошибкой", "Failed"),
        Outcome::Stopped => return tr!("Остановлено", "Stopped").into(),
    };
    match duration_ms {
        Some(ms) => trf!("{word} за {}", "{word} in {}", time::duration(ms)),
        None => word.into(),
    }
}

/// `2 агента, 1 команда`.
pub fn count(kinds: impl Iterator<Item = Kind>) -> String {
    let mut counts = [0; 3];
    for kind in kinds {
        counts[kind as usize] += 1;
    }
    let words = [
        (
            tr!("агент", "agent"),
            tr!("агента", "agents"),
            tr!("агентов", "agents"),
        ),
        (
            tr!("команда", "command"),
            tr!("команды", "commands"),
            tr!("команд", "commands"),
        ),
        (
            tr!("задача", "task"),
            tr!("задачи", "tasks"),
            tr!("задач", "tasks"),
        ),
    ];
    let parts = counts.iter().zip(words).filter(|(count, _)| **count > 0);
    let parts: Vec<String> = parts
        .map(|(count, (one, few, many))| plural(*count, one, few, many))
        .collect();
    parts.join(", ")
}

/// The call with this id, also among the steps of agents.
pub fn find<'a>(item: &'a mut Item, call: &str) -> Option<&'a mut Item> {
    if item.tool_id.as_deref() == Some(call) {
        return Some(item);
    }
    let mut steps = item.steps.iter_mut().rev();
    steps.find_map(|step| find(step, call))
}

/// The same, only to look at it.
pub fn look<'a>(item: &'a Item, call: &str) -> Option<&'a Item> {
    if item.tool_id.as_deref() == Some(call) {
        return Some(item);
    }
    item.steps.iter().rev().find_map(|step| look(step, call))
}

pub fn add_step(call: &mut Item, step: Item) {
    call.steps.push(step);
    let extra = call.steps.len().saturating_sub(MAX_STEPS);
    call.steps.drain(..extra);
}

/// Writes down how the task of a call ended.
pub fn finish(call: &mut Item, kind: Kind, outcome: Outcome, summary: &str, ms: Option<u64>) {
    call.failed = outcome == Outcome::Failed;
    if kind == Kind::Agent {
        call.duration_ms = ms;
    }
    let end = ending(outcome, ms);
    if kind != Kind::Agent || outcome == Outcome::Stopped {
        call.result = Some(end);
        return;
    }
    // The last words of an agent are its report. They may be longer than the summary.
    let last = call.steps.last();
    let report = match last {
        Some(step) if step.kind == ItemKind::Assistant && outcome == Outcome::Done => {
            call.steps.pop().map(|step| step.text)
        }
        _ => Some(summary.trim().to_string()).filter(|text| !text.is_empty()),
    };
    call.result = Some(report.unwrap_or(end));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_what_the_program_tells() {
        let started = json!({"type": "system", "subtype": "task_started", "task_id": "a1",
            "tool_use_id": "t1", "description": "Check", "subagent_type": "general-purpose",
            "is_backgrounded": false, "task_type": "local_agent"});
        let expected = Started {
            id: "a1".into(),
            call: "t1".into(),
            kind: Kind::Agent,
            title: "Check".into(),
            agent: Some("general-purpose".into()),
            background: false,
        };
        assert_eq!(read(&started), Some(TaskUpdate::Started(expected)));
        let mut own = started.clone();
        own["ambient"] = json!(true);
        assert_eq!(read(&own), None);
        let progress = json!({"subtype": "task_progress", "task_id": "a1",
            "description": "Reading a.kt", "usage": {}});
        let doing = TaskUpdate::Progress {
            id: "a1".into(),
            doing: "Reading a.kt".into(),
        };
        assert_eq!(read(&progress), Some(doing));
        let ended = json!({"subtype": "task_notification", "task_id": "b1", "status": "failed",
            "summary": "exit code 1", "output_file": "/x", "duration_ms": 9012});
        let end = TaskUpdate::Ended {
            id: "b1".into(),
            outcome: Outcome::Failed,
            summary: "exit code 1".into(),
            output: "/x".into(),
            duration_ms: Some(9012),
        };
        assert_eq!(read(&ended), Some(end));
        let alive = json!({"subtype": "background_tasks_changed", "tasks": [{"task_id": "b1"}]});
        assert_eq!(read(&alive), Some(TaskUpdate::Alive(vec!["b1".into()])));
        let moved =
            |patch| read(&json!({"subtype": "task_updated", "task_id": "b", "patch": patch}));
        assert_eq!(moved(json!({"status": "killed"})), None);
        let now = moved(json!({"is_backgrounded": true}));
        assert_eq!(now, Some(TaskUpdate::Moved("b".into())));
        assert_eq!(read(&json!({"subtype": "status"})), None);
    }

    #[test]
    fn keeps_steps_and_the_report() {
        let call = |id: &str| {
            let mut item = Item::new(ItemKind::Tool, "x");
            item.tool_id = Some(id.into());
            item
        };
        let mut agent = call("t1");
        let mut inner = call("t2");
        add_step(&mut inner, call("t3"));
        add_step(&mut agent, inner);
        assert!(find(&mut agent, "t3").is_some() && find(&mut agent, "t4").is_none());
        for _ in 0..MAX_STEPS {
            add_step(&mut agent, call("t"));
        }
        assert_eq!(agent.steps.len(), MAX_STEPS);

        add_step(
            &mut agent,
            Item::new(ItemKind::Assistant, "The whole report"),
        );
        finish(&mut agent, Kind::Agent, Outcome::Done, "The whole", None);
        assert_eq!(agent.result.as_deref(), Some("The whole report"));
        assert_eq!(agent.steps.len(), MAX_STEPS - 1);
        finish(&mut agent, Kind::Agent, Outcome::Stopped, "title", None);
        assert_eq!(agent.result.as_deref(), Some("Остановлено"));
        finish(&mut agent, Kind::Command, Outcome::Failed, "", Some(9_000));
        assert!(agent.failed);
        assert!(
            agent
                .result
                .unwrap()
                .starts_with("Завершено с ошибкой за 9")
        );
    }

    #[test]
    fn sums_up_all_requests_of_an_agent() {
        let line = |id: &str, read: u64| {
            json!({"type": "assistant", "message": {"id": id, "content": [], "usage": {
                "input_tokens": 3, "cache_creation_input_tokens": 300, "service_tier": "x",
                "cache_read_input_tokens": read, "output_tokens": 500}}})
            .to_string()
        };
        let asked = json!({"type": "user", "message": {"content": "about \"usage\""}});
        let record = [
            asked.to_string(),
            line("1", 1000),
            line("1", 1000),
            line("2", 2000),
            "{\"usage\" cut".into(),
        ];
        let usage = Usage::sum(&record.join("\n")).unwrap();
        let expected = Usage {
            input: 6,
            written: 600,
            read: 3000,
            output: 1000,
        };
        assert_eq!(usage, expected);
        assert_eq!(usage.total(), 4606);
        assert_eq!(Usage::sum(""), None);
    }

    #[test]
    fn counts_by_kind() {
        let kinds = [Kind::Command, Kind::Agent, Kind::Agent];
        assert_eq!(count(kinds.into_iter()), "2 агента, 1 команда");
        assert_eq!(count([].into_iter()), "");
    }
}
