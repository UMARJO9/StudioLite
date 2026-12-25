//! Tests of the model against real folders and a scripted chat program.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::Model;
use super::tasks::TaskKind;
use super::viewer::Tab;
use crate::backend::android::{Device, DeviceKind, DeviceState};
use crate::backend::fs::{FileEntry, ProjectInfo};

/// A model with its own data folder, removed at the end.
pub struct TestModel {
    pub model: Model,
    pub dir: PathBuf,
    _runtime: tokio::runtime::Runtime,
}

impl Drop for TestModel {
    fn drop(&mut self) {
        self.model.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl std::ops::Deref for TestModel {
    type Target = Model;
    fn deref(&self) -> &Model {
        &self.model
    }
}

impl std::ops::DerefMut for TestModel {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.model
    }
}

impl TestModel {
    pub fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("studiolite-model-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).unwrap();
        // The backend reports resolved paths (/tmp is a link on macOS).
        let dir = dunce::canonicalize(dir).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let model = Model::new(&dir.join("data"), runtime.handle().clone(), || {});
        Self {
            model,
            dir,
            _runtime: runtime,
        }
    }

    /// One more model with the same data, as if the program was started again.
    pub fn another(&self) -> Model {
        let mut model = Model::new(
            &self.dir.join("data"),
            self._runtime.handle().clone(),
            || {},
        );
        model.start();
        model
    }

    pub fn stored(&self, file: &str, json: &str) {
        std::fs::write(self.dir.join("data").join(file), json).unwrap();
    }

    /// A project folder with a file named after it.
    pub fn project(&self, name: &str) -> String {
        let path = self.dir.join(name);
        std::fs::create_dir_all(path.join("src")).unwrap();
        std::fs::write(path.join(format!("{name}.kt")), "fun main() {}\n").unwrap();
        std::fs::write(path.join("gradlew"), "").unwrap();
        path.to_string_lossy().into_owned()
    }

    /// Opens a project without waiting for anything to be read.
    pub fn switch_to(&mut self, path: &str) {
        let info = ProjectInfo {
            path: path.into(),
            name: path.into(),
            has_gradlew: true,
            ..Default::default()
        };
        self.model.project_opened(info);
    }

    pub fn wait(&mut self, what: &str, check: impl Fn(&Model) -> bool) {
        let started = Instant::now();
        loop {
            self.model.update();
            if check(&self.model) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "waited too long: {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits for the scripted phone. Until the project is trusted, the devices of this
    /// computer's own SDK are listed, and those must not be touched.
    #[cfg(unix)]
    fn wait_for_phone(&mut self) {
        self.wait("phone", |m| {
            m.devices.selected().is_some_and(|d| d.id == "PHONE")
        });
    }

    fn toasts(&self) -> String {
        self.model
            .toasts
            .items
            .iter()
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn chat_json(id: &str, session: &str) -> String {
    // As written by the version on Tauri.
    format!(
        r#"{{"id":"{id}","title":"{id}","sessionId":{session},"access":"auto","model":null,
            "effort":"medium","createdAt":1,"updatedAt":1,
            "items":[{{"id":7,"kind":"user","text":"hello","images":["data:x"]}}]}}"#
    )
}

fn row_names(model: &Model) -> Vec<String> {
    model
        .tree
        .rows
        .iter()
        .map(|row| row.entry.name.clone())
        .collect()
}

fn device(id: &str, avd: Option<&str>, state: DeviceState) -> Device {
    Device {
        id: id.into(),
        kind: if avd.is_some() {
            DeviceKind::Emulator
        } else {
            DeviceKind::Physical
        },
        name: avd.unwrap_or("Pixel 7").into(),
        serial: (state != DeviceState::Stopped).then(|| id.into()),
        avd: avd.map(String::from),
        state,
    }
}

#[test]
fn a_new_project_is_not_held_up_by_the_previous_one() {
    let mut m = TestModel::new("switch");
    let (a, b) = (m.project("a"), m.project("b"));
    m.switch_to(&a);
    assert!(m.tree.loading());
    m.switch_to(&b);
    m.wait("tree", |m| !m.tree.loading());
    // Give late answers about the first project time to arrive.
    std::thread::sleep(Duration::from_millis(50));
    m.update();
    assert_eq!(row_names(&m), ["src", "b.kt", "gradlew"]);
    assert_eq!(m.toasts(), "");
}

#[test]
fn folders_open_close_and_survive_a_refresh() {
    let mut m = TestModel::new("folders");
    let a = m.project("a");
    std::fs::write(m.dir.join("a/src/x.kt"), "").unwrap();
    m.switch_to(&a);
    m.wait("tree", |m| !m.tree.loading());
    let src = m.tree.rows[0].entry.clone();
    m.toggle_folder(&src);
    m.wait("folder", |m| m.tree.rows.len() == 4);
    assert_eq!(m.tree.rows[1].depth, 1);
    m.refresh_tree();
    m.wait("refresh", |m| !m.tree.loading());
    assert_eq!(row_names(&m), ["src", "x.kt", "a.kt", "gradlew"]);

    std::fs::remove_dir_all(m.dir.join("a/src")).unwrap();
    m.refresh_tree();
    m.wait("removed", |m| !m.tree.loading());
    assert_eq!(row_names(&m), ["a.kt", "gradlew"]);
    assert_eq!(m.toasts(), "");
}

#[test]
fn a_module_is_found_in_the_tree() {
    let mut m = TestModel::new("modules");
    let a = m.project("a");
    let root = m.dir.join("a");
    std::fs::create_dir_all(root.join("core/data")).unwrap();
    std::fs::write(root.join("core/data/build.gradle"), "").unwrap();
    std::fs::write(root.join("settings.gradle"), "include ':core:data'").unwrap();
    m.switch_to(&a);
    m.wait("modules", |m| !m.tree.modules.is_empty());
    let module = m.tree.modules[0].clone();
    assert_eq!(module.name, ":core:data");
    m.reveal_folder(&module.path);
    m.wait("folders", |m| m.tree.rows.len() == 7);
    let row = m.tree.rows.iter().find(|r| r.entry.path == module.path);
    assert_eq!(row.unwrap().depth, 1);
    assert!(m.tree.module(&module.path).is_some());
}

#[test]
fn preview_tabs_are_reused_and_closing_goes_to_a_neighbour() {
    let mut m = TestModel::new("tabs");
    let a = m.project("a");
    m.switch_to(&a);
    let file = |name: &str| FileEntry {
        name: name.into(),
        path: format!("{a}/{name}"),
        is_dir: false,
    };
    let names = |m: &Model| {
        m.viewer
            .files
            .iter()
            .map(|t| t.name.clone())
            .collect::<Vec<_>>()
    };
    m.open_file(&file("a.kt"), false);
    m.open_file(&file("gradlew"), false);
    assert_eq!(names(&m), ["gradlew"]);
    m.open_file(&file("gradlew"), true);
    m.open_file(&file("a.kt"), false);
    assert_eq!(names(&m), ["gradlew", "a.kt"]);
    m.wait("file", |m| !m.viewer.files[1].loading);
    assert_eq!(m.viewer.files[1].document.lines.len(), 2);

    m.viewer.show_build();
    m.viewer.close_build();
    m.update();
    assert_eq!(m.viewer.active, Tab::File(format!("{a}/a.kt")));
    m.viewer.close_file(&format!("{a}/a.kt"));
    assert_eq!(m.viewer.active, Tab::File(format!("{a}/gradlew")));
    m.viewer.close_file(&format!("{a}/gradlew"));
    m.update();
    assert_eq!(m.viewer.active, Tab::None);
}

#[test]
fn the_chosen_device_is_never_replaced() {
    let mut m = TestModel::new("devices");
    let a = m.project("a");
    m.switch_to(&a);
    m.trust_project();
    // The real list must not get in the way.
    m.wait("devices", |m| !m.devices.loading);
    let phone = device("PHONE", None, DeviceState::Online);
    let emulator = device("emulator-5554", Some("Pix"), DeviceState::Online);
    let stopped = device("avd:Pix", Some("Pix"), DeviceState::Stopped);
    let selected = |m: &Model| m.devices.selected().map(|d| d.id.clone());

    // Picked by itself only until the user chooses, and not remembered.
    m.devices.show(vec![emulator.clone()]);
    assert_eq!(selected(&m).as_deref(), Some("emulator-5554"));
    m.devices.show(vec![phone.clone()]);
    assert_eq!(selected(&m).as_deref(), Some("PHONE"));
    assert!(m.setting::<serde_json::Value>("selectedDevice").is_none());

    m.devices.show(vec![emulator.clone(), phone.clone()]);
    m.select_device(&phone);
    m.devices.show(vec![emulator.clone()]);
    assert_eq!((selected(&m), m.devices.missing()), (None, Some("Pixel 7")));
    assert!(m.task_blocked(TaskKind::Run).unwrap().contains("Pixel 7"));
    assert_eq!(m.task_blocked(TaskKind::Build), None);
    m.devices.show(vec![emulator.clone(), phone.clone()]);
    assert_eq!(
        (selected(&m).as_deref(), m.devices.missing()),
        (Some("PHONE"), None)
    );

    // An emulator is followed when it stops.
    m.select_device(&emulator);
    m.devices.show(vec![phone, stopped]);
    assert_eq!(selected(&m).as_deref(), Some("avd:Pix"));
}

#[test]
fn nothing_from_the_project_runs_until_it_is_trusted() {
    let mut m = TestModel::new("trust");
    let (a, b) = (m.project("a"), m.project("b"));
    m.stored("settings.json", "{\"trustedProjects\": []}");
    m.switch_to(&a);
    assert!(
        m.task_blocked(TaskKind::Build)
            .unwrap()
            .contains("доверяете")
    );
    m.trust_project();
    assert_eq!(m.task_blocked(TaskKind::Build), None);
    m.switch_to(&b);
    assert!(!m.project.trusted());

    m.settings.flush();
    let data = m.dir.join("data");
    let mut again = Model::new(&data, m.jobs.runtime.clone(), || {});
    again.restore_project();
    let path = a.clone();
    again.project_opened(ProjectInfo {
        path,
        ..Default::default()
    });
    assert!(again.project.trusted());
}

#[test]
fn settings_of_the_tauri_version_are_understood() {
    let mut m = TestModel::new("upgrade");
    let a = m.project("a");
    let settings = serde_json::json!({
        "lastProject": a,
        "selectedDevice": {"id": "PHONE", "avd": null, "name": "Pixel 7"},
        "lastAction": "build",
        "chatModels": [{"id": "m1", "label": "One", "hint": ""}],
    });
    m.stored("settings.json", &settings.to_string());
    m.start();
    m.wait("project", |m| m.project.info.is_some());
    // The project in use has been built already, so it needs no question.
    assert!(m.project.trusted());
    assert_eq!(m.devices.missing(), Some("Pixel 7"));
    assert_eq!(m.tasks.main_action.kind(), TaskKind::Build);
    assert_eq!(m.chats.models[0].id, "m1");
}

#[cfg(unix)]
mod chats {
    use super::*;
    use crate::backend::chat::ChatAccess;
    use crate::text::chat_protocol::{Decision, ItemKind};

    const SESSION: &str = "e985accf-53a1-4cdd-b510-2790be8872d6";

    /// A chat program that answers with "partial" and, once the file `go` exists, "done".
    /// Words in the message make it do something else.
    const AGENT: &str = r#"#!/bin/sh
say() { printf '%s\n' "$1"; }
text() { say '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$1"'"}]}}'; }
done_() { say '{"type":"result","is_error":false,"num_turns":1}'; }
echo "$*" >> DIR/args
case "$*" in *"--resume 00000000"*)
  say '{"type":"result","is_error":true,"session_id":"11111111-1","errors":["No conversation found with session ID: 0"]}'
  exit 1;;
esac
while read -r line; do
  printf '%s\n' "$line" >> DIR/lines
  case "$line" in
  *'"initialize"'*)
    say '{"type":"control_response","response":{"subtype":"success","request_id":"start","response":{"commands":[{"name":"compact","description":"d"}],"models":[{"value":"m2","displayName":"Two"}]}}}'
    say '{"type":"system","subtype":"init","session_id":"SESSION"}';;
  *'"get_usage"'*)
    say '{"type":"control_response","response":{"subtype":"success","request_id":"limits","response":{"subscription_type":"pro","rate_limits":{"five_hour":{"utilization":40,"resets_at":null}}}}}';;
  *'"get_context_usage"'*)
    say '{"type":"control_response","response":{"subtype":"success","request_id":"memory","response":{"model":"m","totalTokens":50,"maxTokens":200}}}';;
  *'"interrupt"'*) say '{"type":"result","is_error":true,"terminal_reason":"aborted_streaming"}';;
  *'"control_response"'*)
    say '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]},"tool_use_result":{"structuredPatch":[{"oldStart":1,"newStart":1,"lines":["-a","+b"]}]}}'
    text after; done_;;
  *'"set_permission_mode"'*) say '{"type":"system","subtype":"status","permissionMode":"plan"}';;
  *edit*)
    say '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"DIR/a/a.kt"}}]}}'
    say '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Edit","tool_use_id":"t1","input":{"file_path":"DIR/a/a.kt","old_string":"main","new_string":"start"},"permission_suggestions":[{"type":"setMode","mode":"acceptEdits"}]}}';;
  *endless*) say '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"partial"}}}';;
  *quick*) text quick; done_;;
  *'"type":"user"'*)
    say '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"partial"}}}'
    while [ ! -e DIR/go ]; do sleep 0.05; done
    text done; done_;;
  esac
done
"#;

    /// Opens project `a` with chat `a`, and `b` with chat `b`, and sends a message to the first.
    fn start_chat(name: &str, session: &str, message: &str) -> (TestModel, String, String) {
        use std::os::unix::fs::PermissionsExt;
        let mut m = TestModel::new(name);
        let (a, b) = (m.project("a"), m.project("b"));
        let agent = m.dir.join("agent");
        let script = AGENT.replace("DIR", &m.dir.to_string_lossy());
        let script = script.replace("SESSION", SESSION);
        std::fs::write(&agent, script).unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        m.stored(
            "chats.json",
            &format!(
                "{{\"{a}\": [{}], \"{b}\": [{}]}}",
                chat_json("a", session),
                chat_json("b", "null")
            ),
        );
        m.set_chat_command(agent.to_string_lossy().into_owned(), false);
        m.switch_to(&a);
        m.trust_project();
        m.wait("agent and chats", |m| {
            m.chats.is_configured() && !m.chats.list().is_empty()
        });
        send(&mut m, message);
        (m, a, b)
    }

    fn send(m: &mut TestModel, message: &str) {
        m.chats.runtime_mut("a").draft = message.into();
        m.send_message("a");
    }

    fn start_answer(name: &str) -> (TestModel, String, String) {
        let (mut m, a, b) = start_chat(name, "null", " question ");
        m.wait("answer", |m| {
            m.chats.runtime("a").unwrap().streaming == "partial"
        });
        (m, a, b)
    }

    fn sent(m: &TestModel, file: &str) -> String {
        std::fs::read_to_string(m.dir.join(file)).unwrap_or_default()
    }

    fn texts(m: &TestModel) -> Vec<String> {
        let items = &m.chats.get("a").unwrap().items;
        items.iter().map(|i| i.item.text.clone()).collect()
    }

    fn stored_texts(m: &TestModel, project: &str) -> Vec<String> {
        let chats = m
            .chats
            .storage
            .get::<Vec<super::super::chats::Chat>>(project)
            .unwrap()
            .unwrap();
        chats
            .iter()
            .flat_map(|c| &c.items)
            .map(|i| i.item.text.clone())
            .collect()
    }

    #[test]
    fn an_answer_is_received_and_kept() {
        let (mut m, a, _) = start_answer("answer");
        // The session is saved at once, not at the end.
        let stored = m
            .chats
            .storage
            .get::<serde_json::Value>(&a)
            .unwrap()
            .unwrap();
        assert_eq!(stored[0]["sessionId"], SESSION);
        std::fs::write(m.dir.join("go"), "").unwrap();
        m.wait("end", |m| !m.chats.is_running("a"));
        assert_eq!(stored_texts(&m, &a), ["hello", "question", "done"]);
        let ids: Vec<u64> = m
            .chats
            .get("a")
            .unwrap()
            .items
            .iter()
            .map(|i| i.id)
            .collect();
        assert!(ids.is_sorted_by(|x, y| x < y), "{ids:?}");
    }

    #[test]
    fn one_program_answers_all_messages() {
        let (mut m, ..) = start_answer("queue");
        send(&mut m, "quick");
        // It waits for the first answer.
        assert_eq!(m.chats.runtime("a").unwrap().queue.len(), 1);
        std::fs::write(m.dir.join("go"), "").unwrap();
        m.wait("end", |m| !m.chats.is_running("a"));
        assert_eq!(texts(&m), ["hello", "question", "done", "quick", "quick"]);
        assert_eq!(sent(&m, "args").lines().count(), 1);
        assert_eq!(m.chats.commands[0].name, "compact");
        assert_eq!(m.chats.model_options().next().unwrap().label, "Two");

        m.set_chat_model("a", Some("m2".into()));
        m.set_chat_access("a", ChatAccess::Auto);
        // What the program reports is what counts.
        m.wait("mode", |m| {
            m.chats.get("a").unwrap().access == ChatAccess::Plan
        });
        assert!(sent(&m, "lines").contains(r#""model":"m2""#));

        // Reading only takes a new program, which continues the conversation.
        m.set_chat_access("a", ChatAccess::ReadOnly);
        send(&mut m, "quick");
        m.wait("end", |m| !m.chats.is_running("a"));
        let args = sent(&m, "args");
        let last = args.lines().last().unwrap();
        assert!(
            last.contains("--disallowedTools") && last.contains("--model m2"),
            "{last}"
        );
        assert!(last.contains(&format!("--resume {SESSION}")), "{last}");
    }

    #[test]
    fn an_edit_waits_for_permission() {
        let (mut m, a, _) = start_chat("ask", "null", "edit");
        m.wait("question", |m| {
            let rt = m.chats.runtime("a").unwrap();
            rt.requests.front().is_some_and(|p| p.diff.is_some())
        });
        let pending = &m.chats.runtime("a").unwrap().requests[0];
        let diff = pending.diff.as_ref().unwrap();
        assert_eq!(diff.hunks[0].lines[0].1, "fun main() {}");
        assert_eq!(diff.hunks[0].lines[1].1, "fun start() {}");
        assert!(m.toasts().contains("ждёт"), "{}", m.toasts());
        m.decide("a", Decision::Allow);
        m.wait("end", |m| !m.chats.is_running("a"));
        let answer = sent(&m, "lines");
        assert!(answer.contains(r#""behavior":"allow""#), "{answer}");
        assert_eq!(stored_texts(&m, &a).last().unwrap(), "after");
        let item = &m.chats.get("a").unwrap().items[2].item;
        assert_eq!(item.diff.as_ref().unwrap().added, 1);
        assert!(m.chats.runtime("a").unwrap().active_tools.is_empty());
    }

    #[test]
    fn a_stopped_answer_leaves_the_program_running() {
        let (mut m, ..) = start_chat("interrupt", "null", "endless");
        m.wait("answer", |m| {
            m.chats.runtime("a").unwrap().streaming == "partial"
        });
        send(&mut m, "later");
        m.stop_chat("a");
        m.wait("stopped", |m| !m.chats.is_running("a"));
        assert_eq!(
            texts(&m),
            ["hello", "endless", "partial", "Ответ остановлен."]
        );
        assert_eq!(m.chats.runtime("a").unwrap().draft, "later");
        send(&mut m, "quick");
        m.wait("end", |m| !m.chats.is_running("a"));
        assert_eq!(sent(&m, "args").lines().count(), 1);
    }

    #[test]
    fn a_forgotten_conversation_is_started_anew() {
        let (mut m, ..) = start_chat("lost", "\"00000000-0\"", "quick");
        m.wait("end", |m| !m.chats.is_running("a"));
        let texts = texts(&m);
        assert_eq!((texts.len(), texts[3].as_str()), (4, "quick"), "{texts:?}");
        assert!(texts[2].contains("начат новый"));
        let session = m.chats.get("a").unwrap().session_id.clone();
        assert_eq!(session.as_deref(), Some(SESSION));
        // Its tokens are still those of this chat.
        assert_eq!(m.chats.get("a").unwrap().past_sessions[0], "00000000-0");
    }

    #[test]
    fn the_program_is_ready_before_the_first_message() {
        let (mut m, ..) = start_chat("prepare", "null", "");
        m.prepare_chat("a");
        m.prepare_chat("a");
        m.wait("commands", |m| !m.chats.commands.is_empty());
        assert!(!m.chats.is_running("a"));
        send(&mut m, "quick");
        m.wait("end", |m| !m.chats.is_running("a"));
        assert_eq!(sent(&m, "args").lines().count(), 1);
        m.load_chat_files();
        m.wait("files", |m| !m.chats.files.is_empty());
        assert_eq!(*m.chats.files, ["a.kt", "gradlew"]);
        m.close_chat_tab("a");
        assert!(m.chats.state.handles().len() <= 1);
    }

    #[test]
    fn switching_projects_during_an_answer_keeps_both_histories() {
        let (mut m, a, b) = start_answer("mid-answer");
        m.switch_to(&b);
        m.wait("stopped", |m| {
            !m.chats.is_running("a") && !m.chats.list().is_empty()
        });
        assert_eq!(m.chats.list()[0].id, "b");
        assert_eq!(stored_texts(&m, &b), ["hello"]);
        let kept = ["hello", "question", "partial", "Ответ остановлен."];
        assert_eq!(stored_texts(&m, &a), kept);
        m.switch_to(&a);
        assert_eq!(m.chats.list()[0].items.len(), 4);
    }

    #[test]
    fn exit_keeps_what_was_written_and_stops_the_program() {
        let (mut m, a, _) = start_answer("exit");
        m.model.shutdown();
        let text = std::fs::read_to_string(m.dir.join("data/chats.json")).unwrap();
        assert!(text.contains("partial"), "{text}");
        assert_eq!(stored_texts(&m, &a).len(), 4);
    }

    #[test]
    fn work_in_the_background_keeps_the_program() {
        let (mut m, a, _) = start_chat("chat-aside", "null", "quick");
        m.wait("answer", |m| !m.chats.is_running("a"));
        let started = r#"{"type":"system","subtype":"task_started","task_id":"b",
            "tool_use_id":"t","task_type":"local_bash","description":"x"}"#;
        m.ask_for_test("a", started);
        m.close_idle_now("a");
        assert!(m.has_program("a") && m.chats.is_busy("a"));
        // Closing the tab does not end it either.
        m.open_chat("a");
        m.close_chat_tab("a");
        assert!(m.has_program("a"));

        let ended = r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#;
        m.ask_for_test("a", ended);
        assert!(!m.chats.is_busy("a"));
        m.close_idle_now("a");
        assert!(!m.has_program("a"));
        assert_eq!(m.toasts(), "");

        // Another project ends it all, which is said.
        m.prepare_chat("a");
        m.ask_for_test("a", started);
        let b = m.project("b");
        m.switch_to(&b);
        assert!(!m.has_program("a") && !m.chats.is_busy("a"));
        assert!(m.toasts().contains("фоновые команды"));
        m.switch_to(&a);
    }

    #[test]
    fn the_limits_are_learnt_from_the_program() {
        let (mut m, ..) = start_chat("chat-limits", "null", "quick");
        m.wait("limits", |m| m.chats.limits.is_some());
        m.wait("memory", |m| m.chats.runtime("a").unwrap().memory.is_some());
        let (limits, _) = m.chats.limits.clone().unwrap();
        assert_eq!(limits.windows[0].used(0), 40);
        assert!(!m.chats.limits_loading());
        // A chat whose program is not running starts it for this.
        m.wait("answer", |m| !m.chats.is_running("a"));
        m.close_session_now("a");
        m.chats.limits = None;
        m.refresh_limits("a");
        m.wait("limits again", |m| m.chats.limits.is_some());
        assert!(!m.chats.is_running("a"));
    }

    #[test]
    fn a_program_that_fails_is_reported() {
        let mut m = TestModel::new("failing");
        let a = m.project("a");
        // It is in another folder on macOS.
        let places = ["/bin/false", "/usr/bin/false"];
        let program = places
            .into_iter()
            .find(|p| std::path::Path::new(p).exists());
        m.set_chat_command(program.unwrap().into(), false);
        m.switch_to(&a);
        m.trust_project();
        m.wait("program", |m| m.chats.is_configured());
        m.create_chat();
        let id = m.chats.list()[0].id.clone();
        assert!(!m.can_send(&id));
        m.chats.runtime_mut(&id).draft = "x".into();
        m.send_message(&id);
        m.wait("end", |m| !m.chats.is_running(&id));
        let items = &m.chats.get(&id).unwrap().items;
        assert_eq!(items.last().unwrap().item.kind, ItemKind::Error);
    }

    #[test]
    fn chats_that_could_not_be_read_are_not_overwritten() {
        let mut m = TestModel::new("unreadable");
        let a = m.project("a");
        let original = format!("{{\"{a}\":[{{\"title\":1}}]}}");
        m.stored("chats.json", &original);
        m.switch_to(&a);
        m.wait("failure", |m| !m.toasts.items.is_empty());
        m.create_chat();
        let id = m.chats.list()[0].id.clone();
        m.remove_chat(&id);
        m.chats.storage.flush();
        let now = std::fs::read_to_string(m.dir.join("data/chats.json")).unwrap();
        assert_eq!(now, original);
    }

    #[test]
    fn a_chat_created_while_the_stored_ones_are_read_is_kept() {
        let mut m = TestModel::new("created-early");
        let a = m.project("a");
        m.stored(
            "chats.json",
            &format!("{{\"{a}\": [{}]}}", chat_json("old", "null")),
        );
        m.switch_to(&a);
        m.create_chat();
        m.wait("chats", |m| m.chats.list().len() == 2);
        let new = m.chats.list()[1].id.clone();
        assert_eq!(m.viewer.active, Tab::Chat(new));
    }
}

/// Records through a scripted adb with one phone. The phone's settings are files.
#[cfg(unix)]
#[test]
fn a_phone_gets_its_network_settings_back() {
    use super::network::State;
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;

    // These come before the project's own SDK, and a real one must not be touched.
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if set("ANDROID_HOME") || set("ANDROID_SDK_ROOT") {
        return;
    }
    let mut m = TestModel::new("network");
    let a = m.project("a");
    let tools = m.dir.join("sdk/platform-tools");
    std::fs::create_dir_all(&tools).unwrap();
    let proxy = m.dir.join("proxy");
    let script = r#"#!/bin/sh
proxy="$(dirname "$0")/../../proxy"
if [ "$1" = devices ]; then echo "PHONE device model:Pixel"; exit; fi
case "$4" in
  *"put global http_proxy :0"*) rm -f "$proxy" ;;
  *"put global http_proxy"*) echo "${4##* }" > "$proxy" ;;
  *"get global http_proxy"*) cat "$proxy" 2>/dev/null || echo null ;;
esac
"#;
    std::fs::write(tools.join("adb"), script).unwrap();
    std::fs::set_permissions(tools.join("adb"), PermissionsExt::from_mode(0o755)).unwrap();
    let sdk = format!("sdk.dir={}", m.dir.join("sdk").display());
    std::fs::write(m.dir.join("a/local.properties"), sdk).unwrap();
    std::fs::write(&proxy, "company.com:3128\n").unwrap();
    let setting = || std::fs::read_to_string(&proxy).unwrap_or_default();

    m.switch_to(&a);
    m.trust_project();
    m.wait_for_phone();
    m.open_network();
    m.start_network();
    m.wait("start", |m| m.network.state == State::On);
    let address = setting().trim().to_string();
    assert!(address.starts_with("127.0.0.1:"), "{address}");

    // Nothing listens on port 1, which is an answer too.
    let mut client = std::net::TcpStream::connect(&address).unwrap();
    let ask = b"GET http://127.0.0.1:1/a HTTP/1.1\r\n\r\n";
    client.write_all(ask).unwrap();
    let mut answer = String::new();
    client.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 502"));
    m.wait("request", |m| {
        let last = m.network.exchanges.back();
        last.is_some_and(|e| e.path == "/a" && e.is_failed() && e.finished.is_some())
    });

    m.close_network();
    m.wait("stop", |m| m.network.state == State::Off);
    assert_eq!(setting(), "company.com:3128\n");
    assert_eq!(m.toasts(), "");

    // A run that was killed leaves the phone as it is; the next one cleans up.
    std::fs::write(&proxy, "127.0.0.1:5\n").unwrap();
    m.save_setting(
        "networkRedirected",
        serde_json::json!({"serial": "PHONE", "port": 5, "previous": null}),
    );
    m.refresh_devices(false);
    m.wait("restored", |m| !m.toasts.items.is_empty());
    assert_eq!(setting(), "");
    assert!(
        m.setting::<serde_json::Value>("networkRedirected")
            .is_none()
    );

    // A phone that is away is not forgotten when another one is recorded.
    m.toasts.items.clear();
    m.save_setting(
        "networkRedirected",
        serde_json::json!({"serial": "AWAY", "port": 5, "previous": null}),
    );
    m.start_network();
    m.wait("start", |m| m.network.state == State::On);
    m.close_network();
    m.wait("stop", |m| m.network.state == State::Off);
    let waiting = m.setting::<serde_json::Value>("networkRedirectedWaiting");
    assert_eq!(waiting.unwrap()[0]["serial"], "AWAY");

    // The phone that was away comes back over Wi-Fi on another port.
    let script = std::fs::read_to_string(tools.join("adb")).unwrap();
    let script = script.replace("PHONE device", "10.0.0.7:41000 device");
    std::fs::write(tools.join("adb"), script).unwrap();
    std::fs::write(&proxy, "127.0.0.1:6\n").unwrap();
    m.save_setting(
        "networkRedirectedWaiting",
        serde_json::json!([{"serial": "10.0.0.7:39000", "port": 6, "previous": null}]),
    );
    m.refresh_devices(false);
    m.wait("restored over wifi", |m| {
        let waiting = m.setting::<serde_json::Value>("networkRedirectedWaiting");
        waiting.is_some_and(|list| list.as_array().is_some_and(|list| list.is_empty()))
    });
    assert_eq!(setting(), "");
    let waiting = m.setting::<serde_json::Value>("networkRedirectedWaiting");
    assert_eq!(waiting.unwrap().as_array().unwrap().len(), 0);
    assert!(
        m.setting::<serde_json::Value>("networkRedirected")
            .is_none()
    );
}

/// Adds phones through a scripted adb: `services` is what is seen in the network.
#[cfg(unix)]
#[test]
fn phones_are_added_over_wifi() {
    use super::wireless::Way;
    use std::os::unix::fs::PermissionsExt;

    // These come before the project's own SDK, and a real one must not be touched.
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if set("ANDROID_HOME") || set("ANDROID_SDK_ROOT") {
        return;
    }
    let mut m = TestModel::new("wireless");
    let a = m.project("a");
    let tools = m.dir.join("sdk/platform-tools");
    std::fs::create_dir_all(&tools).unwrap();
    let script = r#"#!/bin/sh
cd "$(dirname "$0")/../.."
case "$1 $2" in
  "devices -l") echo "List of devices attached"; cat devices 2>/dev/null ;;
  "mdns check") echo "mdns daemon version [adb discovery 0.0.0]" ;;
  "mdns services") echo "List of discovered mdns services"; cat services 2>/dev/null ;;
  "pair "*) echo "$2 $3" >> pairs
    if [ "$3" = 000000 ]; then echo "Failed: Wrong password or connection was dropped."; exit; fi
    echo "adb-R58M-abc (2)._adb-tls-connect._tcp device product:x model:Pixel_8" > devices
    echo "Successfully paired to $2 [guid=adb-R58M-abc]" ;;
  "connect "*) if [ "$2" = 10.0.0.9:5555 ]; then echo "$2 device model:Old" >> devices
      echo "connected to $2"; else echo "failed to connect to '$2': Connection refused"; fi ;;
esac
exit 0
"#;
    std::fs::write(tools.join("adb"), script).unwrap();
    std::fs::set_permissions(tools.join("adb"), PermissionsExt::from_mode(0o755)).unwrap();
    let sdk = format!("sdk.dir={}", m.dir.join("sdk").display());
    std::fs::write(m.dir.join("a/local.properties"), sdk).unwrap();
    m.switch_to(&a);
    m.trust_project();
    m.wait("no phones", |m| !m.devices.loading);
    let dir = m.dir.clone();
    let announce = |text: String| {
        // At once, or half of a line could be read.
        std::fs::write(dir.join("services.new"), text).unwrap();
        std::fs::rename(dir.join("services.new"), dir.join("services")).unwrap();
    };

    // The phone reads the picture and announces itself under the name from there.
    m.open_wireless();
    let invitation = m.wireless.invitation.clone().unwrap();
    announce(format!(
        "studio-other\t_adb-tls-pairing._tcp\t10.0.0.3:1\n\
         {}\t_adb-tls-pairing._tcp\t10.0.0.2:4000\n",
        invitation.service
    ));
    m.wait("scanned", |m| !m.wireless.open);
    m.wait("phone", |m| {
        m.devices.selected().is_some_and(|d| d.name == "Pixel 8")
    });
    let device = m.devices.selected().unwrap();
    assert_eq!(
        (device.name.as_str(), device.wireless()),
        ("Pixel 8", Some("R58M"))
    );
    let pairs = std::fs::read_to_string(m.dir.join("pairs")).unwrap();
    assert_eq!(pairs, format!("10.0.0.2:4000 {}\n", invitation.password));

    // A code: the address is found, a wrong code can be corrected.
    m.open_wireless();
    m.wireless.way = Way::Code;
    announce("adb-X1-y\t_adb-tls-pairing._tcp\t10.0.0.4:4001\n".into());
    m.wait("address", |m| m.wireless.address == "10.0.0.4:4001");
    announce("adb-X1-y\t_adb-tls-pairing._tcp\t10.0.0.4:4002\n".into());
    m.wait("new port", |m| m.wireless.address == "10.0.0.4:4002");
    m.wireless.code = "12".into();
    m.pair_with_code();
    assert!(!m.wireless.busy && m.wireless.error.is_some());
    m.wireless.code = "000 000".into();
    m.pair_with_code();
    m.wait("refused", |m| !m.wireless.busy);
    assert!(m.wireless.open && m.wireless.error.as_ref().unwrap().contains("код"));

    // An address without a port.
    m.wireless.connect_to = "10.0.0.8".into();
    m.connect_by_address();
    m.wait("no answer", |m| !m.wireless.busy);
    assert!(m.wireless.error.as_ref().unwrap().contains("refused"));
    m.wireless.connect_to = "10.0.0.9".into();
    m.connect_by_address();
    m.wait("connected", |m| !m.wireless.open);
    m.wait("old phone", |m| {
        m.devices.selected().is_some_and(|d| d.name == "Old")
    });
    assert_eq!(
        m.devices.selected().unwrap().wireless(),
        Some("10.0.0.9:5555")
    );
    assert_eq!(m.toasts().matches("подключён по Wi‑Fi").count(), 2);
}

#[test]
fn the_module_and_flavor_to_build_are_chosen_and_remembered() {
    let mut m = TestModel::new("target");
    let a = m.project("a");
    let root = m.dir.join("a");
    let write = |path: &str, text: &str| {
        std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        std::fs::write(root.join(path), text).unwrap();
    };
    write("settings.gradle", "include ':mobile', ':tv', ':core'");
    let flavors = "id 'com.android.application'\nandroid { productFlavors { demo {}\n full {} } }";
    write("mobile/build.gradle", flavors);
    write("tv/build.gradle", "id 'com.android.application'");
    write("core/build.gradle", "id 'com.android.library'");
    m.switch_to(&a);
    m.wait("modules", |m| m.tree.modules.len() == 3);
    // There is no :app, and a flavour is needed to install anything.
    assert_eq!(m.build_config().task("install"), ":mobile:installDemoDebug");
    let apps: Vec<_> = m.app_modules().map(|module| module.name.clone()).collect();
    assert_eq!(apps, [":mobile", ":tv"]);
    assert!(m.setting::<serde_json::Value>("buildTargets").is_none());

    m.select_target(":mobile", "full");
    let config = m.build_config();
    assert_eq!(config.task("assemble"), ":mobile:assembleFullDebug");
    assert!(
        config
            .apk_dir(&root)
            .ends_with("mobile/build/outputs/apk/full/debug")
    );
    m.select_target(":tv", "full");
    assert_eq!(m.build_config().task("assemble"), ":tv:assembleDebug");
    m.select_target(":tv", "typed");
    assert_eq!(m.build_config().task("assemble"), ":tv:assembleTypedDebug");

    // Another project has its own choice; this one is found again.
    let b = m.project("b");
    m.switch_to(&b);
    assert_eq!(m.build_config().task("assemble"), ":app:assembleDebug");
    m.switch_to(&a);
    m.wait("modules", |m| m.tree.modules.len() == 3);
    assert_eq!(m.build_config().task("assemble"), ":tv:assembleTypedDebug");
    // The module is gone.
    std::fs::remove_dir_all(root.join("tv")).unwrap();
    m.refresh_tree();
    m.wait("modules", |m| m.tree.modules.len() == 2);
    assert_eq!(
        m.build_config().task("assemble"),
        ":mobile:assembleDemoDebug"
    );
}

/// Shows the screen of a scripted phone that sends a real recording, and works it.
#[cfg(unix)]
#[test]
fn a_phone_shows_its_screen_and_is_worked() {
    use super::mirror::State;
    use crate::text::video::{Input, KEY_BACK};
    use std::os::unix::fs::PermissionsExt;

    // These come before the project's own SDK, and a real one must not be touched.
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if set("ANDROID_HOME") || set("ANDROID_SDK_ROOT") {
        return;
    }
    let mut m = TestModel::new("mirror");
    let a = m.project("a");
    let tools = m.dir.join("sdk/platform-tools");
    std::fs::create_dir_all(&tools).unwrap();
    let video = include_bytes!("../../assets/tests/screen.h264");
    std::fs::write(m.dir.join("screen.h264"), video).unwrap();
    let script = r#"#!/bin/sh
dir="$(dirname "$0")/../.."
if [ "$1" = devices ]; then echo "PHONE device model:Pixel"; exit; fi
echo "$*" >> "$dir/asked"
case "$3 $4" in
  "shell dumpsys") echo "  init=96x160 160dpi cur=96x160 app=96x160" ;;
  "exec-out screenrecord") cat "$dir/screen.h264"; exec sleep 20 ;;
  "shell ") exec cat >> "$dir/done" ;;
esac
"#;
    std::fs::write(tools.join("adb"), script).unwrap();
    std::fs::set_permissions(tools.join("adb"), PermissionsExt::from_mode(0o755)).unwrap();
    let sdk = format!("sdk.dir={}", m.dir.join("sdk").display());
    std::fs::write(m.dir.join("a/local.properties"), sdk).unwrap();
    let dir = m.dir.clone();
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();

    m.switch_to(&a);
    m.trust_project();
    m.wait_for_phone();
    m.open_mirror();
    assert_eq!(m.viewer.active, Tab::Mirror);
    assert!(m.open_tabs().contains(&Tab::Mirror));
    m.wait("video", |m| m.mirror.state == State::On && m.mirror.seen);
    assert_eq!(m.mirror.screen, Some((96, 160)));
    assert_eq!(m.mirror.device, "Pixel");
    let picture = m.mirror.take_picture().unwrap();
    assert_eq!((picture.width, picture.height), (96, 160));
    assert!(m.mirror.take_picture().is_none());
    let asked = read("asked");
    let record = "exec-out screenrecord --output-format=h264 --size 96x160";
    assert!(asked.contains(record), "{asked}");

    m.mirror_input(Input::Tap(5, 6));
    m.mirror_input(Input::Key(KEY_BACK));
    m.mirror_input(Input::Text("да ok".into()));
    let wanted = "input tap 5 6\ninput keyevent 4\ninput text '%sok'\n";
    let started = Instant::now();
    while read("done") != wanted && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(read("done"), wanted);
    // Said once only.
    m.mirror_input(Input::Text("ещё".into()));
    assert_eq!(m.toasts().matches("только латиницу").count(), 1);

    m.close_mirror();
    assert_eq!(m.mirror.state, State::Off);
    assert!(!m.open_tabs().contains(&Tab::Mirror));
    assert!(m.mirror.take_picture().is_none());
}

/// A device that sends no video is told of, not waited for.
#[cfg(unix)]
#[test]
fn a_phone_without_video_is_told_of() {
    use super::mirror::State;
    use std::os::unix::fs::PermissionsExt;

    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if set("ANDROID_HOME") || set("ANDROID_SDK_ROOT") {
        return;
    }
    let mut m = TestModel::new("mirror-none");
    let a = m.project("a");
    let tools = m.dir.join("sdk/platform-tools");
    std::fs::create_dir_all(&tools).unwrap();
    let script = r#"#!/bin/sh
if [ "$1" = devices ]; then echo "PHONE device model:Pixel"; exit; fi
case "$3 $4" in
  "shell wm") echo "Physical size: 96x160" ;;
  "exec-out screenrecord") echo "screenrecord: not found" >&2; exit 127 ;;
esac
"#;
    std::fs::write(tools.join("adb"), script).unwrap();
    std::fs::set_permissions(tools.join("adb"), PermissionsExt::from_mode(0o755)).unwrap();
    let sdk = format!("sdk.dir={}", m.dir.join("sdk").display());
    std::fs::write(m.dir.join("a/local.properties"), sdk).unwrap();

    m.switch_to(&a);
    m.trust_project();
    m.wait_for_phone();
    m.open_mirror();
    m.wait("failure", |m| m.mirror.error.is_some());
    assert_eq!(m.mirror.state, State::Off);
    assert_eq!(m.mirror.error.as_deref(), Some("screenrecord: not found"));
    assert!(m.mirror.open);
}

#[test]
fn tabs_come_back_after_a_restart() {
    let mut m = TestModel::new("session");
    let (a, b) = (m.project("a"), m.project("b"));
    m.stored(
        "chats.json",
        &format!("{{{a:?}: [{}]}}", chat_json("c", "null")),
    );
    let inside = |root: &str, path: &str| {
        let parts = path
            .split('/')
            .fold(PathBuf::from(root), |all, part| all.join(part));
        parts.to_string_lossy().into_owned()
    };
    let file = |path: String| FileEntry {
        name: path.rsplit(['/', '\\']).next().unwrap().into(),
        path,
        is_dir: false,
    };
    std::fs::write(m.dir.join("a/src/gone.kt"), "").unwrap();
    m.open_project(a.clone());
    m.wait("chats", |m| !m.chats.list().is_empty());
    m.open_file(&file(inside(&a, "a.kt")), true);
    m.open_file(&file(inside(&a, "src/gone.kt")), true);
    m.open_chat("c");
    m.open_file(&file(inside(&a, "gradlew")), false);
    m.viewer.show_build();
    m.viewer.active = Tab::File(inside(&a, "a.kt"));
    m.move_tab(&Tab::Chat("c".into()), 0);
    m.update();
    m.settings.flush();
    std::fs::remove_file(m.dir.join("a/src/gone.kt")).unwrap();

    let expected = [
        Tab::Chat("c".into()),
        Tab::File(inside(&a, "a.kt")),
        Tab::File(inside(&a, "gradlew")),
    ];
    // The build is over, and one file is no more.
    m.model = m.another();
    m.wait("tabs", |m| m.open_tabs() == expected);
    assert_eq!(m.viewer.active, expected[1]);
    m.wait("the file", |m| !m.viewer.files[0].loading);
    assert_eq!(m.viewer.files[0].document.lines.len(), 2);
    // The other one is read when it is looked at, and is still a preview.
    assert!(m.viewer.files[1].loading && m.viewer.files[1].preview);
    m.viewer.active = expected[2].clone();
    m.wait("the other", |m| !m.viewer.files[1].loading);

    // Every project has its own.
    m.open_project(b.clone());
    m.wait("b", |m| m.project.path() == Some(&b));
    assert_eq!(m.open_tabs(), []);
    m.open_file(&file(inside(&b, "b.kt")), true);
    m.open_project(a.clone());
    m.wait("a again", |m| m.open_tabs() == expected);
    assert_eq!(m.viewer.active, expected[2]);
    m.open_project(b.clone());
    m.wait("b again", |m| {
        m.open_tabs() == [Tab::File(inside(&b, "b.kt"))]
    });

    // Closed ones do not come back.
    m.viewer.close_file(&inside(&b, "b.kt"));
    m.update();
    let saved: serde_json::Value = m.setting("openTabs").unwrap();
    assert!(saved.get(&b).is_none() && saved.get(&a).is_some());
    assert_eq!(m.toasts(), "");
}

#[test]
#[cfg(unix)]
fn a_build_is_measured_by_the_former_one() {
    let mut m = TestModel::new("progress");
    let a = m.project("a");
    let script = r#"#!/bin/sh
echo "> Configure project :app"
echo "> Task :app:preBuild UP-TO-DATE"
echo "> Task :app:compileDebugKotlin"
while [ ! -e go ]; do sleep 0.05; done
echo "> Task :app:packageDebug"
echo "> Task :app:assembleDebug"
[ ! -e fail ]
"#;
    std::fs::write(m.dir.join("a/gradlew"), script).unwrap();
    let (go, fail) = (m.dir.join("a/go"), m.dir.join("a/fail"));
    m.switch_to(&a);
    m.trust_project();
    let half = |m: &Model| m.tasks.progress.done() == 2;
    let over = |m: &Model| m.tasks.running.is_none();

    m.start_task(TaskKind::Build);
    m.wait("half of the first", half);
    assert_eq!(m.tasks.progress.percent(), None);
    std::fs::write(&go, "").unwrap();
    m.wait("the first", over);
    std::fs::remove_file(&go).unwrap();

    // A failed one says nothing of how long a build is.
    std::fs::write(&fail, "").unwrap();
    m.start_task(TaskKind::Build);
    m.wait("half of the second", half);
    assert_eq!(m.tasks.progress.percent(), Some(50));
    assert_eq!(m.tasks.progress.skipped, 1);
    std::fs::write(&go, "").unwrap();
    m.wait("the second", over);
    let saved: serde_json::Value = m.setting("buildSizes").unwrap();
    assert_eq!(saved[format!("{a}|Build|:app|")]["tasks"], 4);
    // Another module is another build.
    m.select_target(":other", "");
    m.start_task(TaskKind::Build);
    assert!(m.tasks.progress.known.is_none());
    m.wait("the third", over);
}

/// A phone whose log is what is written to the file `log`. It goes away while `gone` exists.
#[cfg(unix)]
pub fn phone_with_a_log(m: &TestModel, project: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    // These come before the project's own SDK, and a real one must not be touched.
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if set("ANDROID_HOME") || set("ANDROID_SDK_ROOT") {
        return false;
    }
    let tools = m.dir.join("sdk/platform-tools");
    std::fs::create_dir_all(&tools).unwrap();
    let script = r#"#!/bin/sh
dir="$(dirname "$0")/../.."
if [ "$1" = devices ]; then echo "PHONE device model:Pixel"; exit; fi
case "$3" in
  shell) cat "$dir/processes" ;;
  logcat)
    echo "$7" >> "$dir/asked"
    [ -e "$dir/gone" ] && { echo "device 'PHONE' not found" >&2; exit 1; }
    tail -n +1 -f "$dir/log" & pid=$!
    trap "kill $pid" EXIT TERM
    while [ ! -e "$dir/gone" ] && kill -0 $PPID; do sleep 0.02; done ;;
esac
"#;
    std::fs::write(tools.join("adb"), script).unwrap();
    std::fs::set_permissions(tools.join("adb"), PermissionsExt::from_mode(0o755)).unwrap();
    let sdk = format!("sdk.dir={}", m.dir.join("sdk").display());
    std::fs::write(m.dir.join(project).join("local.properties"), sdk).unwrap();
    true
}

#[cfg(unix)]
#[test]
fn the_log_of_the_own_application_is_read() {
    use super::logcat::{Scope, State};
    use crate::text::logcat::Level;
    use std::io::Write;

    let mut m = TestModel::new("logcat");
    let a = m.project("a");
    if !phone_with_a_log(&m, "a") {
        return;
    }
    std::fs::create_dir_all(m.dir.join("a/app")).unwrap();
    let script = "applicationId = \"com.shop\"";
    std::fs::write(m.dir.join("a/app/build.gradle.kts"), script).unwrap();
    std::fs::write(
        m.dir.join("processes"),
        "PID NAME\n10 com.shop.debug\n20 com.other.app\n",
    )
    .unwrap();
    let path = m.dir.join("log");
    let write = |lines: &[&str]| {
        let mut file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        for line in lines {
            writeln!(file, "12-25 10:00:0{line}").unwrap();
        }
    };
    write(&[
        "0.000  10  10 D Cart: opened",
        "0.001  20  20 D Other: noise",
        "0.002   5   5 I ActivityManager: Start proc 30:com.shop.debug:sync/u0a1 for service",
        "0.003  30  31 W Sync: slow",
    ]);
    let rows = |m: &Model| -> Vec<String> {
        let rows = m.logcat.rows.iter();
        rows.map(|row| row.text[row.message..].to_string())
            .collect()
    };

    m.switch_to(&a);
    m.trust_project();
    m.wait_for_phone();
    m.open_logcat();
    m.wait("own lines", |m| {
        rows(m)
            == [
                "opened",
                "Start proc 30:com.shop.debug:sync/u0a1 for service",
                "slow",
            ]
    });
    assert_eq!(m.logcat.package, Some(("com.shop".into(), false)));
    assert!(m.logcat.connected && m.logcat.crash().is_none());
    assert!(m.logcat.rows[0].text.starts_with("10:00:00.000 D Cart "));

    m.set_log_scope(Scope::All);
    assert_eq!(m.logcat.rows.len(), 4);
    assert_eq!(m.logcat.process_of(1), Some("com.other.app"));
    assert_eq!(m.logcat.applications().len(), 2);
    m.set_log_scope(Scope::Of("com.other.app".into()));
    assert_eq!(rows(&m), ["noise"]);
    m.set_log_scope(Scope::Own);
    m.set_log_level(Level::Warning);
    assert_eq!(rows(&m), ["slow"]);
    m.logcat.query = "nothing".into();
    m.logcat.apply_query();
    assert!(m.logcat.rows.is_empty());

    // A crash is noticed whatever is shown, and only of the own application.
    write(&[
        "1.000  20  20 E AndroidRuntime: FATAL EXCEPTION: main",
        "1.000  20  20 E AndroidRuntime: Process: com.other.app, PID: 20",
        "2.000  10  10 E AndroidRuntime: FATAL EXCEPTION: main",
        "2.000  10  10 E AndroidRuntime: Process: com.shop.debug, PID: 10",
        "2.000  10  10 E AndroidRuntime: java.lang.IllegalStateException: empty cart",
        "2.000  10  10 E AndroidRuntime: \tat com.shop.A.run(a.kt:1)",
        "3.000  20  20 E AndroidRuntime: FATAL EXCEPTION: main",
    ]);
    m.wait("crash", |m| {
        m.logcat.crash().is_some_and(|crash| crash.lines.len() == 4)
    });
    let crash = m.logcat.crash().unwrap();
    assert_eq!(crash.cause(), "java.lang.IllegalStateException: empty cart");
    let row = m.logcat.row_of_crash().unwrap();
    assert_eq!(rows(&m)[row], "FATAL EXCEPTION: main");
    assert!(m.logcat.rows[row].is_head() && !m.logcat.rows[row + 1].is_head());
    // Any line of a message brings all of it.
    m.logcat.query = "tag:androidruntime cart".into();
    m.logcat.apply_query();
    assert_eq!(m.logcat.rows.len(), 4);
    m.logcat.dismiss_crash();
    assert!(m.logcat.crash().is_none());
    m.logcat.query.clear();
    m.logcat.apply_query();

    // The cable is pulled out and put back: nothing is lost or repeated.
    let before = rows(&m).len();
    std::fs::write(m.dir.join("gone"), "").unwrap();
    m.wait("lost", |m| !m.logcat.connected);
    write(&["3.000  10  10 I Cart: back"]);
    std::fs::remove_file(m.dir.join("gone")).unwrap();
    // Unlike a phone, this one writes everything again.
    let time = "12-25 10:00:03.000";
    m.wait("back", |m| rows(m).last().is_some_and(|row| row == "back"));
    let asked = std::fs::read_to_string(m.dir.join("asked")).unwrap();
    assert_eq!(asked.lines().next(), Some("5000"));
    assert_eq!(asked.lines().last(), Some(time));
    assert!(rows(&m).len() > before);

    m.logcat.clear();
    assert!(m.logcat.is_empty());
    m.stop_logcat();
    m.refresh_devices(false);
    m.wait("devices", |m| !m.devices.loading);
    assert_eq!(m.logcat.state, State::Off);
    m.resume_logcat();
    m.wait("again", |m| m.logcat.connected);
    m.close_logcat();
    assert!(!m.logcat.open && m.logcat.state == State::Off);
    assert_eq!(m.toasts(), "");
    // The level chosen by hand, not the one a crash was shown with.
    let saved = m.another();
    assert_eq!(saved.logcat.level, Level::Warning);
}

#[test]
fn old_messages_of_the_log_are_forgotten() {
    use super::logcat::Scope;
    let mut m = TestModel::new("logcat-old");
    m.logcat.scope = Scope::All;
    let line = |number: usize| crate::text::logcat::Line {
        time: format!("12-25 10:00:00.{number:06}"),
        pid: 1,
        tid: 1,
        level: Default::default(),
        tag: "Tag".into(),
        text: format!("message {number}"),
    };
    let started = Instant::now();
    m.log_lines((0..60_000).map(line).collect());
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!((m.logcat.rows.len(), m.logcat.dropped), (50_000, 10_000));
    assert!(m.logcat.rows[0].text.ends_with("message 10000"));
    assert_eq!(m.logcat.tag_of(0), Some("Tag"));
    m.logcat.query = "59999".into();
    m.logcat.apply_query();
    assert_eq!((m.logcat.rows.len(), m.logcat.dropped), (1, 0));
}
