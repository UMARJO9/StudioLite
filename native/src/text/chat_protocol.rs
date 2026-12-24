//! Turns the JSON lines printed by the chat program (its "stream-json" output) into updates
//! for the chat view.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemKind {
    User,
    Assistant,
    Tool,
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
    /// Small previews (data URLs) of the pictures sent with a user message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

impl Item {
    pub fn new(kind: ItemKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            tool: None,
            images: Vec::new(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Update {
    Session(String),
    /// A new answer started: drop the text streamed so far.
    StreamReset,
    StreamDelta(String),
    Item(Item),
    Done,
}

const MAX_TOOL_TEXT: usize = 160;

/// A one-line description of what a tool call is doing, from its input.
fn describe_tool_input(input: &Value) -> String {
    let keys = [
        "file_path",
        "path",
        "command",
        "pattern",
        "query",
        "url",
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

/// Cuts the text to at most `max` characters, ending it with `…` if something was cut.
pub fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_string(),
        Some(_) => text.chars().take(max - 1).chain(['…']).collect(),
    }
}

pub fn interpret(line: &str) -> Vec<Update> {
    let mut updates = Vec::new();
    let Ok(data) = serde_json::from_str::<Value>(line) else {
        return updates;
    };
    let session = data["session_id"].as_str().filter(|id| !id.is_empty());
    let session = session.map(|id| Update::Session(id.to_string()));
    // Messages produced inside a sub-agent are its internal work, not part of the answer.
    let from_sub_agent = data["parent_tool_use_id"].is_string();

    match data["type"].as_str().unwrap_or("") {
        "system" if data["subtype"] == "init" => updates.extend(session),
        "stream_event" if !from_sub_agent => {
            let event = &data["event"];
            if event["type"] == "message_start" {
                updates.push(Update::StreamReset);
            } else if event["type"] == "content_block_delta"
                && event["delta"]["type"] == "text_delta"
            {
                let text = event["delta"]["text"].as_str().unwrap_or("");
                updates.push(Update::StreamDelta(text.to_string()));
            }
        }
        "assistant" if !from_sub_agent => {
            for block in data["message"]["content"].as_array().into_iter().flatten() {
                let text = block["text"].as_str().unwrap_or("");
                if block["type"] == "text" && !text.trim().is_empty() {
                    // The complete text replaces what was streamed for it.
                    updates.push(Update::StreamReset);
                    updates.push(Update::Item(Item::new(ItemKind::Assistant, text)));
                } else if block["type"] == "tool_use" {
                    let mut item = Item::new(ItemKind::Tool, describe_tool_input(&block["input"]));
                    item.tool = Some(block["name"].as_str().unwrap_or("").to_string());
                    updates.push(Update::Item(item));
                }
            }
        }
        "result" => {
            updates.extend(session);
            let mut denied: Vec<&str> = Vec::new();
            for denial in data["permission_denials"].as_array().into_iter().flatten() {
                match denial["tool_name"].as_str() {
                    Some(name) if !name.is_empty() && !denied.contains(&name) => denied.push(name),
                    _ => {}
                }
            }
            if !denied.is_empty() {
                let text = format!(
                    "Не выполнено из-за режима доступа: {}. Чтобы разрешить правку файлов, \
                     переключите режим чата.",
                    denied.join(", ")
                );
                updates.push(Update::Item(Item::new(ItemKind::Info, text)));
            }
            if data["is_error"] == true {
                let text = match data["result"].as_str() {
                    Some(text) if !text.is_empty() => text.to_string(),
                    _ => format!(
                        "Запрос завершился с ошибкой ({})",
                        data["subtype"].as_str().unwrap_or("?")
                    ),
                };
                updates.push(Update::Item(Item::new(ItemKind::Error, text)));
            }
            updates.push(Update::Done);
        }
        _ => {}
    }
    updates
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(data: Value) -> Vec<Update> {
        interpret(&data.to_string())
    }

    #[test]
    fn ignores_lines_of_no_interest() {
        assert!(interpret("warning: something").is_empty());
        assert!(interpret("[1,2]").is_empty());
        assert!(run(json!({"type": "rate_limit_event", "session_id": "s"})).is_empty());
        assert!(run(json!({"type": "system", "subtype": "status"})).is_empty());
        // Thinking is not shown, nor are the internal messages of sub-agents.
        assert!(
            run(
                json!({"type": "stream_event", "event": {"type": "content_block_delta",
            "delta": {"type": "thinking_delta", "thinking": "x"}}})
            )
            .is_empty()
        );
        assert!(
            run(json!({"type": "assistant", "parent_tool_use_id": "t",
            "message": {"content": [{"type": "text", "text": "internal"}]}}))
            .is_empty()
        );
    }

    #[test]
    fn reads_the_session_and_the_stream() {
        let init = json!({"type": "system", "subtype": "init", "session_id": "abc"});
        assert_eq!(run(init), [Update::Session("abc".into())]);
        let start = json!({"type": "stream_event", "event": {"type": "message_start"}});
        assert_eq!(run(start), [Update::StreamReset]);
        let delta = json!({"type": "stream_event", "event": {"type": "content_block_delta",
            "delta": {"type": "text_delta", "text": "Hel"}}});
        assert_eq!(run(delta), [Update::StreamDelta("Hel".into())]);
    }

    #[test]
    fn turns_a_finished_message_into_items() {
        let updates = run(
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {
            "content": [
                {"type": "thinking", "thinking": ""},
                {"type": "text", "text": "Смотрю файл."},
                {"type": "tool_use", "name": "Read", "input": {"file_path": "/p/Main.kt"}}
            ]}}),
        );
        let mut tool = Item::new(ItemKind::Tool, "/p/Main.kt");
        tool.tool = Some("Read".into());
        assert_eq!(
            updates,
            [
                Update::StreamReset,
                Update::Item(Item::new(ItemKind::Assistant, "Смотрю файл.")),
                Update::Item(tool),
            ]
        );
    }

    #[test]
    fn reports_the_result_refusals_and_errors() {
        let ok = json!({"type": "result", "is_error": false, "session_id": "s1",
            "permission_denials": []});
        assert_eq!(run(ok), [Update::Session("s1".into()), Update::Done]);

        let failed = run(
            json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "result": "", "permission_denials":
            [{"tool_name": "Edit"}, {"tool_name": "Edit"}, {"tool_name": "Bash"}]}),
        );
        let [Update::Item(info), Update::Item(error), Update::Done] = &failed[..] else {
            panic!("{failed:?}")
        };
        assert!(info.kind == ItemKind::Info && info.text.contains("Edit, Bash"));
        assert_eq!(
            error.text,
            "Запрос завершился с ошибкой (error_during_execution)"
        );
    }

    #[test]
    fn describes_tool_input_in_one_short_line() {
        assert_eq!(
            describe_tool_input(&json!({"command": "git  status\n--short"})),
            "git status --short"
        );
        assert_eq!(
            describe_tool_input(&json!({"pattern": "TODO", "path": "/src"})),
            "/src"
        );
        assert_eq!(describe_tool_input(&json!({"other": 1})), "");
        assert_eq!(describe_tool_input(&json!("x")), "");
        let long = describe_tool_input(&json!({"command": "я".repeat(500)}));
        assert_eq!(long.chars().count(), 160);
    }
}
