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
    use crate::text::chat_protocol::ItemKind;

    const SESSION: &str = "e985accf-53a1-4cdd-b510-2790be8872d6";

    /// Starts an answer that writes "partial" and then waits for the file `go` to finish.
    fn start_answer(name: &str) -> (TestModel, String, String) {
        use std::os::unix::fs::PermissionsExt;
        let mut m = TestModel::new(name);
        let (a, b) = (m.project("a"), m.project("b"));
        let agent = m.dir.join("agent");
        let go = m.dir.join("go");
        let script = format!(
            r#"#!/bin/sh
cat > /dev/null
echo '{{"type":"system","subtype":"init","session_id":"{SESSION}"}}'
echo '{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"partial"}}}}}}'
while [ ! -e '{}' ]; do sleep 0.05; done
echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"done"}}]}}}}'
echo '{{"type":"result","is_error":false}}'
"#,
            go.display()
        );
        std::fs::write(&agent, script).unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        m.stored(
            "chats.json",
            &format!(
                "{{\"{a}\": [{}], \"{b}\": [{}]}}",
                chat_json("a", "null"),
                chat_json("b", "null")
            ),
        );
        m.set_chat_command(agent.to_string_lossy().into_owned(), false);
        m.switch_to(&a);
        m.trust_project();
        m.wait("agent and chats", |m| {
            m.chats.is_configured() && !m.chats.list().is_empty()
        });
        m.chats.runtime_mut("a").draft = " question ".into();
        m.send_message("a");
        m.wait("answer", |m| {
            m.chats.runtime("a").unwrap().streaming == "partial"
        });
        (m, a, b)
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
    fn a_program_that_fails_is_reported() {
        let mut m = TestModel::new("failing");
        let a = m.project("a");
        m.set_chat_command("/bin/false".into(), false);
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
