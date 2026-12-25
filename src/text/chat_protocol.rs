//! The JSON lines exchanged with the chat program: what it prints becomes updates for the chat,
//! what the user decides becomes lines for it to read.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::chat_tasks::{self, TaskUpdate, Usage};
use super::diff::Diff;
use super::limits::{Limits, Memory};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemKind {
    User,
    Assistant,
    Thinking,
    Tool,
    /// A plan proposed for approval.
    Plan,
    Info,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub kind: ItemKind,
    pub text: String,
    /// Tool name, for `ItemKind::Tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// More about a tool call than fits in one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Ties a tool call to its result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
    /// What the tool answered. None while it is at work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    /// How the tool changed a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<Diff>,
    /// How long the thinking, or the work of an agent, took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Small previews (data URLs) of the pictures sent with a user message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// What an agent has done, for the call that has sent it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Item>,
    /// Which agent it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// What the agent has used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

impl Item {
    pub fn new(kind: ItemKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            tool: None,
            detail: None,
            tool_id: None,
            result: None,
            failed: false,
            diff: None,
            duration_ms: None,
            images: Vec::new(),
            steps: Vec::new(),
            agent: None,
            usage: None,
        }
    }
}

/// The program asks whether it may use a tool, or the user for a decision.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: String,
    pub tool: String,
    pub tool_id: String,
    pub description: String,
    pub input: Value,
    /// Changes of the permissions the program offers to remember.
    pub suggestions: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub name: String,
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatModel {
    /// What is passed to the chat program.
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub hint: String,
}

#[derive(Debug, PartialEq)]
pub enum Update {
    /// The program has started and told what it can do.
    Ready {
        commands: Vec<Command>,
        models: Vec<ChatModel>,
    },
    Session(String),
    /// Permission mode now in effect.
    Mode(String),
    /// A new answer started: drop the text streamed so far.
    StreamReset,
    StreamDelta(String),
    ThinkingDelta(String),
    Item(Item),
    ToolResult {
        id: String,
        text: String,
        failed: bool,
        diff: Option<Diff>,
    },
    /// The tool goes on working in the background.
    Launched(String),
    /// Something from inside an agent, by the call that has sent it.
    Inside(String, Box<Update>),
    Task(TaskUpdate),
    /// A task could not be stopped.
    NotStopped {
        id: String,
        error: String,
    },
    Request(Request),
    /// The question with this id needs no answer any more.
    RequestGone(String),
    /// The conversation starts from an empty context.
    Cleared,
    Limits(Limits),
    /// The limits are not what they were.
    LimitsChanged,
    Memory(Memory),
    /// A change of settings was refused.
    Refused(String),
    Done {
        /// Output of a command that was carried out without the model.
        text: String,
        error: Option<String>,
        /// Stopped by the user.
        aborted: bool,
    },
}

/// Id of the request that starts the conversation; its answer lists commands and models.
const START: &str = "start";
const LIMITS: &str = "limits";
const MEMORY: &str = "memory";
/// With the id of the task after it.
const STOP_TASK: &str = "stop-task-";

const DECLINED: &str = "The user declined this action";
const DECLINED_COMMENT: &str = " and said: ";

const MAX_TOOL_TEXT: usize = 160;
const MAX_RESULT_CHARS: usize = 3000;

/// A one-line description of what a tool call is doing, from its input.
fn describe_tool_input(input: &Value) -> String {
    if let Some(questions) = input["questions"].as_array() {
        let questions = questions.iter().filter_map(|q| q["question"].as_str());
        return shorten(&questions.collect::<Vec<_>>().join(" "), MAX_TOOL_TEXT);
    }
    let keys = [
        "file_path",
        "notebook_path",
        "path",
        "command",
        "pattern",
        "query",
        "url",
        "skill",
        "description",
    ];
    let text = keys
        .iter()
        .find_map(|key| input[key].as_str().filter(|text| !text.is_empty()));
    let line = text
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    shorten(&line, MAX_TOOL_TEXT)
}

/// The whole command, or the list of steps.
fn tool_detail(input: &Value) -> Option<String> {
    if let Some(todos) = input["todos"].as_array() {
        let line = |todo: &Value| {
            let mark = match todo["status"].as_str() {
                Some("completed") => '✓',
                Some("in_progress") => '●',
                _ => '○',
            };
            Some(format!("{mark} {}", todo["content"].as_str()?))
        };
        return Some(todos.iter().filter_map(line).collect::<Vec<_>>().join("\n"));
    }
    let command = input["command"].as_str()?;
    let long = command.contains('\n') || command.chars().count() > MAX_TOOL_TEXT;
    long.then(|| shorten(command, MAX_RESULT_CHARS))
}

/// Cuts the text to at most `max` characters, ending it with `…` if something was cut.
pub fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_string(),
        Some(_) => text.chars().take(max - 1).chain(['…']).collect(),
    }
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or("").to_string()
}

fn assistant_block(block: &Value, message: &Value, updates: &mut Vec<Update>) {
    match block["type"].as_str().unwrap_or("") {
        "text" => {
            let text = block["text"].as_str().unwrap_or("").trim();
            // The complete text replaces what was streamed for it.
            updates.push(Update::StreamReset);
            if !text.is_empty() {
                updates.push(Update::Item(Item::new(ItemKind::Assistant, text)));
            }
        }
        "thinking" => {
            let text = block["thinking"].as_str().unwrap_or("").trim();
            updates.push(Update::StreamReset);
            if !text.is_empty() {
                let mut item = Item::new(ItemKind::Thinking, text);
                item.duration_ms = message["thinking_duration_ms"].as_u64();
                updates.push(Update::Item(item));
            }
        }
        "tool_use" => {
            let input = &block["input"];
            let mut item = match input["plan"].as_str() {
                Some(plan) if block["name"] == "ExitPlanMode" => Item::new(ItemKind::Plan, plan),
                _ => Item::new(ItemKind::Tool, describe_tool_input(input)),
            };
            item.tool = Some(string(&block["name"]));
            item.detail = tool_detail(input);
            item.agent = input["subagent_type"].as_str().map(String::from);
            item.tool_id = block["id"].as_str().map(String::from);
            updates.push(Update::Item(item));
        }
        _ => {}
    }
}

fn tool_result(block: &Value, details: &Value) -> Update {
    // What the tool says then is meant for the model.
    if details["status"] == "async_launched" || details["backgroundTaskId"].is_string() {
        return Update::Launched(string(&block["tool_use_id"]));
    }
    // The report of an agent comes with notes for the model, but is here without them.
    let report = details["agentId"].is_string() && details["content"].is_array();
    let content = match report {
        true => &details["content"],
        false => &block["content"],
    };
    let parts = content.as_array().into_iter().flatten();
    let parts: Vec<&str> = parts.filter_map(|part| part["text"].as_str()).collect();
    let text = content.as_str().map_or(parts.join("\n"), String::from);
    let text = text
        .strip_prefix("<tool_use_error>")
        .map_or(text.as_str(), |text| {
            text.trim_end_matches("</tool_use_error>")
        });
    let failed = block["is_error"] == true;
    let diff = Diff::from_patch(&details["structuredPatch"]).or_else(|| {
        let created = details["type"] == "create";
        let content = details["content"].as_str().filter(|_| created)?;
        Some(Diff::between("", content))
    });
    let answers = details["answers"].as_object().map(|answers| {
        let answers = answers.iter();
        let lines = answers.map(|(q, a)| format!("{q} — {}", a.as_str().unwrap_or("")));
        lines.collect::<Vec<_>>().join("\n")
    });
    let declined = [DECLINED, "The user doesn't want to"]
        .iter()
        .any(|start| text.starts_with(start));
    let text = if failed && declined {
        // The rest is meant for the program.
        match text.split_once(DECLINED_COMMENT) {
            Some((_, comment)) => trf!("Отклонено: {comment}", "Declined: {comment}"),
            None => tr!("Отклонено", "Declined").into(),
        }
    } else if failed {
        shorten(text.trim_end(), MAX_RESULT_CHARS)
    } else if let Some(answers) = answers {
        answers
    } else if let Some(lines) = details["file"]["numLines"].as_u64() {
        // The contents of files that were only read are of no use in the history.
        trf!("Строк: {lines}", "Lines: {lines}")
    } else if diff.is_some() {
        String::new()
    } else {
        shorten(text.trim_end(), MAX_RESULT_CHARS)
    };
    Update::ToolResult {
        id: string(&block["tool_use_id"]),
        text,
        failed,
        diff,
    }
}

fn assistant_message(data: &Value, updates: &mut Vec<Update>) {
    for block in data["message"]["content"].as_array().into_iter().flatten() {
        assistant_block(block, data, updates);
    }
}

fn tool_results(data: &Value, updates: &mut Vec<Update>) {
    for block in data["message"]["content"].as_array().into_iter().flatten() {
        if block["type"] == "tool_result" {
            updates.push(tool_result(block, &data["tool_use_result"]));
        }
    }
}

fn ready(response: &Value) -> Update {
    let list = |key: &str| response[key].as_array().into_iter().flatten();
    let commands = list("commands").filter_map(|command| {
        let hint = command["menuDescription"]
            .as_str()
            .or(command["description"].as_str());
        Some(Command {
            name: command["name"].as_str()?.to_string(),
            hint: shorten(hint.unwrap_or(""), MAX_TOOL_TEXT),
        })
    });
    let models = list("models").filter_map(|model| {
        let id = model["value"].as_str().filter(|id| *id != "default")?;
        Some(ChatModel {
            id: id.to_string(),
            label: string(&model["displayName"]),
            hint: string(&model["description"]),
        })
    });
    Update::Ready {
        commands: commands.collect(),
        models: models.collect(),
    }
}

fn done(data: &Value) -> Update {
    let text = string(&data["result"]);
    let aborted = data["terminal_reason"]
        .as_str()
        .is_some_and(|reason| reason.starts_with("aborted"));
    let error = (data["is_error"] == true && !aborted).then(|| {
        let errors = data["errors"].as_array().into_iter().flatten();
        let errors: Vec<&str> = errors.filter_map(Value::as_str).collect();
        if !text.is_empty() {
            text.clone()
        } else if !errors.is_empty() {
            errors.join("\n")
        } else {
            let kind = data["subtype"].as_str().unwrap_or("?");
            trf!(
                "Запрос завершился с ошибкой ({kind})",
                "The request failed ({kind})"
            )
        }
    });
    // An answer of the model has already been received as messages.
    let shown = data["num_turns"] != 0;
    Update::Done {
        text: if shown { String::new() } else { text },
        error,
        aborted,
    }
}

pub fn interpret(line: &str) -> Vec<Update> {
    let mut updates = Vec::new();
    let Ok(data) = serde_json::from_str::<Value>(line) else {
        return updates;
    };
    let session = data["session_id"].as_str().filter(|id| !id.is_empty());
    let session = session.map(|id| Update::Session(id.to_string()));
    let mode = data["permissionMode"]
        .as_str()
        .map(|mode| Update::Mode(mode.to_string()));

    // Questions of a sub-agent do concern the user.
    match data["type"].as_str().unwrap_or("") {
        "control_request" if data["request"]["subtype"] == "can_use_tool" => {
            let request = &data["request"];
            updates.push(Update::Request(Request {
                id: string(&data["request_id"]),
                tool: string(&request["tool_name"]),
                tool_id: string(&request["tool_use_id"]),
                description: string(&request["description"]),
                input: request["input"].clone(),
                suggestions: request["permission_suggestions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
            }));
        }
        "control_cancel_request" => {
            updates.push(Update::RequestGone(string(&data["request_id"])));
        }
        "control_response" => {
            let response = &data["response"];
            if response["request_id"] == LIMITS {
                // Older programs do not know the question, which is no trouble of the user's.
                if response["subtype"] == "success" {
                    updates.push(Update::Limits(Limits::read(&response["response"])));
                }
            } else if let Some(id) = response["request_id"]
                .as_str()
                .and_then(|id| id.strip_prefix(STOP_TASK))
            {
                if response["subtype"] == "error" {
                    updates.push(Update::NotStopped {
                        id: id.to_string(),
                        error: string(&response["error"]),
                    });
                }
            } else if response["request_id"] == MEMORY {
                updates.extend(Memory::read(&response["response"]).map(Update::Memory));
            } else if response["subtype"] == "error" {
                updates.push(Update::Refused(string(&response["error"])));
            } else if response["request_id"] == START {
                updates.push(ready(&response["response"]));
            }
        }
        // The rest of what a sub-agent does belongs to the call that has sent it.
        kind if data["parent_tool_use_id"].is_string() => {
            let mut inside = Vec::new();
            match kind {
                "assistant" => assistant_message(&data, &mut inside),
                "user" => tool_results(&data, &mut inside),
                _ => {}
            }
            let call = string(&data["parent_tool_use_id"]);
            let inside = inside.into_iter().filter(|update| match update {
                Update::Item(item) => item.kind != ItemKind::Thinking,
                Update::ToolResult { .. } => true,
                _ => false,
            });
            updates.extend(inside.map(|update| Update::Inside(call.clone(), update.into())));
        }
        "system" if data["subtype"] == "init" => {
            updates.extend(session);
            updates.extend(mode);
        }
        "system" if data["subtype"] == "status" => updates.extend(mode),
        "system" => updates.extend(chat_tasks::read(&data).map(Update::Task)),
        "rate_limit_event" => updates.push(Update::LimitsChanged),
        "conversation_reset" => updates.push(Update::Cleared),
        "stream_event" => {
            let event = &data["event"];
            let delta = &event["delta"];
            if event["type"] == "message_start" {
                updates.push(Update::StreamReset);
            } else if event["type"] == "content_block_delta" && delta["type"] == "text_delta" {
                updates.push(Update::StreamDelta(string(&delta["text"])));
            } else if event["type"] == "content_block_delta" && delta["type"] == "thinking_delta" {
                updates.push(Update::ThinkingDelta(string(&delta["thinking"])));
            }
        }
        "assistant" => assistant_message(&data, &mut updates),
        "user" => tool_results(&data, &mut updates),
        "result" => {
            updates.extend(session);
            updates.push(done(&data));
        }
        _ => {}
    }
    updates
}

// --- lines for the program --------------------------------------------------------------------

fn control(id: &str, request: Value) -> Value {
    json!({ "type": "control_request", "request_id": id, "request": request })
}

pub fn start() -> Value {
    control(START, json!({ "subtype": "initialize", "hooks": null }))
}

pub fn ask_limits() -> Value {
    // Without a look through all the former conversations, which takes long.
    let request = json!({ "subtype": "get_usage", "skip_behaviors": true });
    control(LIMITS, request)
}

pub fn ask_memory() -> Value {
    // Estimated by the program itself, without asking the server.
    let request = json!({ "subtype": "get_context_usage", "detail": "summary" });
    control(MEMORY, request)
}

pub fn interrupt() -> Value {
    control("interrupt", json!({ "subtype": "interrupt" }))
}

pub fn stop_task(id: &str) -> Value {
    let request = json!({ "subtype": "stop_task", "task_id": id });
    control(&format!("{STOP_TASK}{id}"), request)
}

pub fn set_mode(mode: &str) -> Value {
    control(
        "mode",
        json!({ "subtype": "set_permission_mode", "mode": mode }),
    )
}

pub fn set_model(model: Option<&str>) -> Value {
    let model = model.unwrap_or("default");
    control("model", json!({ "subtype": "set_model", "model": model }))
}

pub fn set_effort(effort: &str) -> Value {
    let settings = json!({ "effortLevel": effort });
    control(
        "effort",
        json!({ "subtype": "apply_flag_settings", "settings": settings }),
    )
}

/// What the user decided about a request.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Allow,
    /// Also apply the change of permissions the program offered.
    AllowAlways,
    /// Accept the plan and continue in this permission mode.
    AcceptPlan(&'static str),
    /// Texts of the questions with the answers to them.
    Answers(Vec<(String, String)>),
    /// With a comment the program goes on and takes it into account, without one it stops.
    Deny(String),
}

fn has_type(suggestion: &Value, kind: &str) -> bool {
    suggestion["type"] == kind
}

impl Request {
    /// The offered change of permissions. Allowing one command for good must not also turn off
    /// questions about edits, so a new mode is only taken when nothing narrower is offered.
    pub fn remembered(&self) -> Vec<Value> {
        let rules = self.suggestions.iter().any(|s| has_type(s, "addRules"));
        self.suggestions
            .iter()
            .filter(|s| !(rules && has_type(s, "setMode")))
            .cloned()
            .collect()
    }

    /// Rules that `AllowAlways` would add, such as `Bash(git status)`.
    pub fn remembered_rules(&self) -> Vec<String> {
        let added = self.suggestions.iter().filter(|s| has_type(s, "addRules"));
        added
            .flat_map(|s| s["rules"].as_array().into_iter().flatten())
            .map(|rule| {
                let tool = rule["toolName"].as_str().unwrap_or("");
                match rule["ruleContent"].as_str() {
                    Some(content) => format!("{tool}({content})"),
                    None => tool.to_string(),
                }
            })
            .collect()
    }

    pub fn respond(&self, decision: &Decision) -> Value {
        let allow = |input: Value| json!({ "behavior": "allow", "updatedInput": input });
        let response = match decision {
            Decision::Allow => allow(self.input.clone()),
            Decision::AllowAlways => {
                let mut response = allow(self.input.clone());
                response["updatedPermissions"] = self.remembered().into();
                response
            }
            Decision::AcceptPlan(mode) => {
                let mut response = allow(self.input.clone());
                response["updatedPermissions"] =
                    json!([{ "type": "setMode", "mode": mode, "destination": "session" }]);
                response
            }
            Decision::Answers(answers) => {
                let answers: Map<String, Value> = answers
                    .iter()
                    .map(|(question, answer)| (question.clone(), answer.clone().into()))
                    .collect();
                let mut input = self.input.clone();
                input["answers"] = answers.into();
                allow(input)
            }
            Decision::Deny(comment) if comment.trim().is_empty() => json!({
                "behavior": "deny",
                "message": format!("{DECLINED}."),
                "interrupt": true,
            }),
            Decision::Deny(comment) => json!({
                "behavior": "deny",
                "message": format!("{DECLINED}{DECLINED_COMMENT}{}", comment.trim()),
            }),
        };
        json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": self.id, "response": response },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(data: Value) -> Vec<Update> {
        interpret(&data.to_string())
    }

    #[test]
    fn ignores_lines_of_no_interest() {
        assert!(interpret("warning: something").is_empty());
        assert!(interpret("[1,2]").is_empty());
        assert!(run(json!({"type": "system", "subtype": "status"})).is_empty());
    }

    #[test]
    fn tells_what_agents_do_from_the_answer() {
        let inside = |kind: &str, block: Value| {
            run(json!({"type": kind, "parent_tool_use_id": "t", "message": {"content": [block]}}))
        };
        let step = Item::new(ItemKind::Assistant, "looking");
        assert_eq!(
            inside("assistant", json!({"type": "text", "text": "looking"})),
            [Update::Inside("t".into(), Update::Item(step).into())]
        );
        let thought = json!({"type": "thinking", "thinking": "hm"});
        assert!(inside("assistant", thought).is_empty());
        // The task itself is already in the call.
        assert!(inside("user", json!({"type": "text", "text": "Check it"})).is_empty());
        let result = json!({"type": "tool_result", "tool_use_id": "u", "content": "ok"});
        let updates = inside("user", result);
        assert!(matches!(&updates[..], [Update::Inside(call, _)] if call == "t"));

        let result = |details: Value| {
            let block = json!({"type": "tool_result", "tool_use_id": "t",
                "content": "for the model only"});
            run(
                json!({"type": "user", "parent_tool_use_id": null, "tool_use_result": details,
                "message": {"content": [block]}}),
            )
        };
        let launched = [Update::Launched("t".into())];
        assert_eq!(
            result(json!({"status": "async_launched", "agentId": "a"})),
            launched
        );
        assert_eq!(
            result(json!({"stdout": "", "backgroundTaskId": "b"})),
            launched
        );
        let report = json!({"status": "completed", "agentId": "a",
            "content": [{"type": "text", "text": "All is well"}]});
        assert!(matches!(&result(report)[..],
            [Update::ToolResult { text, .. }] if text == "All is well"));

        let line = stop_task("a1");
        assert_eq!(
            line["request"],
            json!({"subtype": "stop_task", "task_id": "a1"})
        );
        let refused = json!({"type": "control_response", "response": {"subtype": "error",
            "request_id": line["request_id"], "error": "no such task"}});
        let expected = Update::NotStopped {
            id: "a1".into(),
            error: "no such task".into(),
        };
        assert_eq!(run(refused), [expected]);
    }

    #[test]
    fn reads_the_session_and_the_stream() {
        let init = json!({"type": "system", "subtype": "init", "session_id": "abc",
            "permissionMode": "plan"});
        assert_eq!(
            run(init),
            [Update::Session("abc".into()), Update::Mode("plan".into())]
        );
        let event = |event: Value| run(json!({"type": "stream_event", "event": event}));
        assert_eq!(
            event(json!({"type": "message_start"})),
            [Update::StreamReset]
        );
        let delta = |delta: Value| event(json!({"type": "content_block_delta", "delta": delta}));
        assert_eq!(
            delta(json!({"type": "text_delta", "text": "Hel"})),
            [Update::StreamDelta("Hel".into())]
        );
        assert_eq!(
            delta(json!({"type": "thinking_delta", "thinking": "x"})),
            [Update::ThinkingDelta("x".into())]
        );
        assert!(delta(json!({"type": "input_json_delta", "partial_json": "{"})).is_empty());
    }

    #[test]
    fn turns_a_finished_message_into_items() {
        let updates = run(json!({"type": "assistant", "parent_tool_use_id": null,
        "thinking_duration_ms": 1500, "message": {"content": [
            {"type": "thinking", "thinking": "Хм."},
            {"type": "text", "text": "Смотрю файл."},
            {"type": "tool_use", "id": "t1", "name": "Read",
             "input": {"file_path": "/p/Main.kt"}},
            {"type": "tool_use", "id": "t2", "name": "ExitPlanMode",
             "input": {"plan": "1. Раз"}}
        ]}}));
        let mut thinking = Item::new(ItemKind::Thinking, "Хм.");
        thinking.duration_ms = Some(1500);
        let mut tool = Item::new(ItemKind::Tool, "/p/Main.kt");
        (tool.tool, tool.tool_id) = (Some("Read".into()), Some("t1".into()));
        let mut plan = Item::new(ItemKind::Plan, "1. Раз");
        (plan.tool, plan.tool_id) = (Some("ExitPlanMode".into()), Some("t2".into()));
        assert_eq!(
            updates,
            [
                Update::StreamReset,
                Update::Item(thinking),
                Update::StreamReset,
                Update::Item(Item::new(ItemKind::Assistant, "Смотрю файл.")),
                Update::Item(tool),
                Update::Item(plan),
            ]
        );
    }

    #[test]
    fn reads_results_of_tools() {
        let result = |content: Value, error: bool, details: Value| {
            let block = json!({"type": "tool_result", "tool_use_id": "t", "content": content,
                "is_error": error});
            let mut updates = run(json!({"type": "user", "message": {"content": [block]},
                "tool_use_result": details}));
            match updates.remove(0) {
                Update::ToolResult {
                    id,
                    text,
                    failed,
                    diff,
                } if id == "t" => (text, failed, diff),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            result("ok\n".into(), false, json!({})),
            ("ok".into(), false, None)
        );
        let failure = "<tool_use_error>No file</tool_use_error>".into();
        assert_eq!(
            result(failure, true, "x".into()),
            ("No file".into(), true, None)
        );
        let parts = json!([{"type": "text", "text": "a"}, {"type": "image"}]);
        assert_eq!(result(parts, false, Value::Null).0, "a");
        let declined = "The user declined this action and said: иначе";
        let declined = result(declined.into(), true, json!({}));
        assert_eq!(declined.0, "Отклонено: иначе");
        let answers = json!({"answers": {"Цвет?": "Синий"}});
        assert_eq!(result("x".into(), false, answers).0, "Цвет? — Синий");
        let read = json!({"file": {"numLines": 12}});
        assert_eq!(result("1 x".into(), false, read).0, "Строк: 12");

        let patch = json!({"structuredPatch": [{"oldStart": 1, "newStart": 1,
            "lines": ["-a", "+b"]}]});
        let (text, _, diff) = result("updated".into(), false, patch);
        assert_eq!((text.as_str(), diff.unwrap().added), ("", 1));
        let created = json!({"type": "create", "content": "a\nb\n", "structuredPatch": []});
        assert_eq!(result("".into(), false, created).2.unwrap().added, 2);
    }

    #[test]
    fn reports_how_an_answer_ended() {
        let finished = |mut data: Value| {
            data["type"] = "result".into();
            match run(data).pop() {
                Some(Update::Done {
                    text,
                    error,
                    aborted,
                }) => (text, error, aborted),
                other => panic!("{other:?}"),
            }
        };
        let ok = json!({"is_error": false, "result": "x", "num_turns": 1});
        assert_eq!(finished(ok), (String::new(), None, false));
        let command = json!({"is_error": false, "result": "x", "num_turns": 0});
        assert_eq!(finished(command), ("x".into(), None, false));
        let error = |data| finished(data).1.unwrap();
        assert_eq!(
            error(json!({"is_error": true, "result": "нет сети"})),
            "нет сети"
        );
        assert_eq!(
            error(json!({"is_error": true, "errors": ["a", "b"]})),
            "a\nb"
        );
        assert_eq!(
            error(json!({"is_error": true, "subtype": "error_during_execution"})),
            "Запрос завершился с ошибкой (error_during_execution)"
        );
        let stopped = json!({"is_error": true, "terminal_reason": "aborted_streaming"});
        assert_eq!(finished(stopped), (String::new(), None, true));
        let session = run(json!({"type": "result", "session_id": "s1"}));
        assert_eq!(session[0], Update::Session("s1".into()));
    }

    #[test]
    fn learns_the_limits() {
        let answer = |id: &str, kind: &str, response: Value| {
            let response = json!({"subtype": kind, "request_id": id, "response": response});
            run(json!({"type": "control_response", "response": response}))
        };
        let window = json!({"utilization": 40, "resets_at": null});
        let limits = answer(
            "limits",
            "success",
            json!({"rate_limits": {"five_hour": window}}),
        );
        let [Update::Limits(limits)] = &limits[..] else {
            panic!("{limits:?}");
        };
        assert_eq!(limits.windows[0].used(0), 40);
        let memory = json!({"totalTokens": 50, "maxTokens": 200, "model": "m"});
        let memory = answer("memory", "success", memory);
        assert!(matches!(&memory[..], [Update::Memory(m)] if m.percent() == 25));
        // An older program does not know these questions.
        assert!(answer("limits", "error", json!(null)).is_empty());
        assert!(answer("memory", "error", json!(null)).is_empty());
        let event = json!({"type": "rate_limit_event", "session_id": "s"});
        assert_eq!(run(event), [Update::LimitsChanged]);
    }

    #[test]
    fn learns_commands_and_models() {
        let line = json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": "start", "response": {
                "commands": [{"name": "compact", "description": "Long", "menuDescription": "S"}],
                "models": [{"value": "default"}, {"value": "m", "displayName": "M",
                    "description": "d"}]}}});
        let Update::Ready { commands, models } = &run(line)[0] else {
            panic!()
        };
        assert_eq!(
            (commands[0].name.as_str(), commands[0].hint.as_str()),
            ("compact", "S")
        );
        assert_eq!((models.len(), models[0].label.as_str()), (1, "M"));
        let refused = json!({"type": "control_response", "response": {"subtype": "error",
            "request_id": "mode", "error": "no"}});
        assert_eq!(run(refused), [Update::Refused("no".into())]);
    }

    fn request(suggestions: Value) -> Request {
        let line = json!({"type": "control_request", "request_id": "r1", "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "t",
            "input": {"command": "ls"}, "permission_suggestions": suggestions}});
        match run(line).remove(0) {
            Update::Request(request) => request,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn answers_requests() {
        let rule = json!({"type": "addRules", "rules": [{"toolName": "Bash",
            "ruleContent": "ls"}]});
        let mode = json!({"type": "setMode", "mode": "acceptEdits"});
        let both = request(json!([rule, mode]));
        assert_eq!(both.remembered_rules(), ["Bash(ls)"]);
        let respond = |request: &Request, decision| {
            let line = request.respond(&decision);
            assert_eq!(line["response"]["request_id"], "r1");
            line["response"]["response"].clone()
        };
        let allow = json!({"behavior": "allow", "updatedInput": {"command": "ls"}});
        assert_eq!(respond(&both, Decision::Allow), allow);
        let always = respond(&both, Decision::AllowAlways);
        assert_eq!(always["updatedPermissions"], json!([rule]));
        let only_mode = respond(&request(json!([mode])), Decision::AllowAlways);
        assert_eq!(only_mode["updatedPermissions"], json!([mode]));

        let denied = respond(&both, Decision::Deny(" ".into()));
        assert_eq!(
            (&denied["behavior"], &denied["interrupt"]),
            (&json!("deny"), &json!(true))
        );
        let comment = respond(&both, Decision::Deny("иначе".into()));
        assert!(comment["message"].as_str().unwrap().ends_with("иначе"));
        assert!(comment["interrupt"].is_null());

        let answers = Decision::Answers(vec![("Цвет?".into(), "Синий".into())]);
        let answered = respond(&both, answers);
        assert_eq!(answered["updatedInput"]["answers"]["Цвет?"], "Синий");
        assert_eq!(answered["updatedInput"]["command"], "ls");
        let plan = respond(&both, Decision::AcceptPlan("acceptEdits"));
        assert_eq!(plan["updatedPermissions"][0]["mode"], "acceptEdits");
    }

    #[test]
    fn describes_tool_input_in_one_short_line() {
        let describe = |input: Value| describe_tool_input(&input);
        assert_eq!(
            describe(json!({"command": "git  status\n--short"})),
            "git status --short"
        );
        assert_eq!(describe(json!({"pattern": "TODO", "path": "/src"})), "/src");
        assert_eq!(describe(json!({"questions": [{"question": "Да?"}]})), "Да?");
        assert_eq!(describe(json!({"other": 1})), "");
        assert_eq!(describe(json!("x")), "");
        let todos = json!({"todos": [{"content": "a", "status": "completed"},
            {"content": "b", "status": "pending"}]});
        assert_eq!(tool_detail(&todos).unwrap(), "✓ a\n○ b");
        assert_eq!(tool_detail(&json!({"command": "a\nb"})).unwrap(), "a\nb");
        assert_eq!(tool_detail(&json!({"command": "ls"})), None);
        let long = describe(json!({"command": "я".repeat(500)}));
        assert_eq!(long.chars().count(), 160);
    }
}
