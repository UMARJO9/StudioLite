//! Clicks through the real interface, without a window.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{Event, Key, Modifiers, OutputCommand, Role, Shape, UiBuilder, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use super::App;
use super::theme;
use crate::backend::downloads::Local;
use crate::backend::paths::{Paths, Place, Status};
use crate::model::Model;
use crate::model::downloads::{List, Page};
use crate::model::git::Changes;
use crate::model::testing::TestModel;
use crate::model::viewer::{Authors, Tab};
use crate::text::downloads::{Archive, Catalog, Jdk, License, Package};
use crate::text::git_patch::Kind;
use crate::text::lang::Lang;

struct Window {
    harness: Harness<'static, App>,
    files: TestModel,
}

impl Window {
    /// Opens the window on a project with `chats` (JSON), or without a project.
    fn open(name: &str, project: bool, trusted: bool, chats: Option<&str>) -> Self {
        let files = TestModel::new(name);
        let path = files.project("shop");
        if cfg!(windows) {
            std::fs::write(files.dir.join("shop").join("gradlew.bat"), "").unwrap();
        }
        if let Some(chats) = chats {
            files.stored("chats.json", &format!("{{{path:?}: [{chats}]}}"));
        }
        // Nothing is run by these tests, but the program has to exist.
        let command = std::env::current_exe().unwrap();
        files.stored(
            "settings.json",
            &format!("{{\"chatCommand\": {command:?}, \"chatHistoryOpen\": true}}"),
        );
        let mut model = files.another();
        if project {
            model.open_project(path);
        }
        let started = Instant::now();
        while project
            && (model.tree.rows.is_empty() || (chats.is_some() && model.chats.list().is_empty()))
        {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the project did not open"
            );
            model.update();
            std::thread::sleep(Duration::from_millis(5));
        }
        if trusted {
            model.trust_project();
        }
        let harness = Harness::builder()
            .with_size(theme::WINDOW_SIZE)
            .with_context_setup(theme::install)
            .with_step_dt(0.02)
            .build_ui_state(
                |ui, app: &mut App| {
                    // The test's own margin is not there in the real window.
                    let rect = ui.ctx().content_rect();
                    let mut ui = ui.new_child(UiBuilder::new().max_rect(rect));
                    ui.set_clip_rect(rect);
                    app.show(&mut ui);
                },
                App::new(model),
            );
        Self { harness, files }
    }

    fn model(&mut self) -> &mut Model {
        &mut self.harness.state_mut().model
    }

    fn step(&mut self) {
        // Popups and focus settle over a few frames.
        self.harness.run_steps(4);
    }

    fn click(&mut self, role: Role, label: &str) {
        self.harness.get_by_role_and_label(role, label).click();
        self.step();
    }

    fn has(&self, role: Role, label: &str) -> bool {
        self.harness.query_by_role_and_label(role, label).is_some()
    }

    fn wait(&mut self, what: &str, check: impl Fn(&Model) -> bool) {
        let started = Instant::now();
        while !check(self.model()) {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "waited too long: {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
            self.harness.step();
        }
        self.step();
    }

    fn copied(&self) -> Option<String> {
        let commands = &self.harness.output().platform_output.commands;
        commands.iter().find_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
    }

    fn drag(&mut self, from: eframe::egui::Pos2, to: eframe::egui::Pos2) {
        self.harness.drag_at(from);
        self.harness.step();
        for part in 1..=4 {
            self.harness
                .hover_at(from + (to - from) * (part as f32 / 4.0));
            self.harness.step();
        }
        self.harness.drop_at(to);
        self.step();
    }
}

fn chat(id: &str, items: &str) -> String {
    format!(r#"{{"id":"{id}","title":"{id}","updatedAt":1,"items":[{items}]}}"#)
}

const MESSAGE: &str = r#"{"id":1,"kind":"user","text":"hello"}"#;

#[test]
fn starts_by_asking_for_a_project() {
    let mut window = Window::open("ui-welcome", false, false, None);
    window.step();
    assert!(window.has(Role::Button, "Выбрать папку"));
    assert!(!window.has(Role::Heading, "Проект"));
}

#[test]
fn opens_files_from_the_tree() {
    let mut window = Window::open("ui-files", true, false, None);
    window.step();
    window.click(Role::TreeItem, "shop.kt");
    assert!(window.model().viewer.files[0].preview);
    window.wait("contents", |m| m.viewer.files[0].document.lines.len() > 1);

    // Dragging over the text selects it.
    let text = window
        .harness
        .get_by_role_and_label(Role::Document, "shop.kt")
        .rect()
        .min;
    window.drag(text + vec2(200.0, 9.0), text + vec2(2.0, 9.0));
    window.harness.event(eframe::egui::Event::Copy);
    window.harness.step();
    assert_eq!(window.copied().as_deref(), Some("fun main() {}"));

    // A second click soon after the first keeps the tab.
    let row = window
        .harness
        .get_by_role_and_label(Role::TreeItem, "gradlew");
    row.click();
    row.click();
    window.step();
    assert_eq!(window.model().viewer.files.len(), 1);
    assert!(!window.model().viewer.files[0].preview);

    window.click(Role::Button, "Закрыть gradlew");
    assert!(window.model().viewer.active == Tab::None);
}

#[test]
fn folders_unfold() {
    let mut window = Window::open("ui-folders", true, false, None);
    window.step();
    let rows = window.model().tree.rows.len();
    std::fs::write(window.files.dir.join("shop/src/inner.txt"), "").unwrap();
    window.click(Role::TreeItem, "src");
    window.wait("folder", |m| m.tree.rows.len() > rows);
    assert!(window.has(Role::TreeItem, "inner.txt"));
}

#[test]
fn nothing_runs_before_the_project_is_trusted() {
    let mut window = Window::open("ui-trust", true, false, Some(&chat("a", MESSAGE)));
    window.step();
    window.click(Role::ListItem, "a");
    window.model().chats.runtime_mut("a").draft = "text".into();
    window.step();
    window.click(Role::Button, "Отправить");
    assert!(!window.model().chats.is_running("a"));
    let disabled = |window: &Window, label| {
        let node = window.harness.get_by_role_and_label(Role::Button, label);
        node.accesskit_node().is_disabled()
    };
    assert!(disabled(&window, "Сборка APK") && disabled(&window, "Отправить"));
    window.click(Role::Button, "Доверять проекту");
    assert!(!window.has(Role::Button, "Доверять проекту"));
    window.wait("chat program", |m| m.chats.is_configured());
    assert!(!disabled(&window, "Сборка APK") && !disabled(&window, "Отправить"));
}

#[test]
fn enter_sends_and_shift_enter_adds_a_line() {
    let mut window = Window::open("ui-send", true, true, Some(&chat("a", MESSAGE)));
    window.wait("chat program", |m| m.chats.is_configured());
    window.click(Role::ListItem, "a");
    let input = |window: &Window, text: &str| {
        window.harness.event(eframe::egui::Event::Text(text.into()));
    };
    // The box has the keyboard as soon as the chat is opened.
    input(&window, "один");
    window
        .harness
        .key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    input(&window, "два");
    window.step();
    assert_eq!(
        window.model().chats.runtime("a").unwrap().draft,
        "один\nдва"
    );
    window.harness.key_press(Key::Enter);
    window.step();
    assert_eq!(window.model().chats.runtime("a").unwrap().draft, "");
    assert_eq!(
        window.model().chats.get("a").unwrap().items[1].item.text,
        "один\nдва"
    );
}

#[test]
fn a_chat_with_messages_is_removed_by_the_second_click() {
    let chats = format!("{},{}", chat("a", MESSAGE), chat("empty", ""));
    let mut window = Window::open("ui-remove", true, true, Some(&chats));
    window.step();
    for (chat, clicks, left) in [("empty", 1, 1), ("a", 1, 1), ("a", 1, 0)] {
        if let Some(row) = window.harness.query_by_role_and_label(Role::ListItem, chat) {
            row.hover();
        }
        window.step();
        for _ in 0..clicks {
            let button = window
                .harness
                .query_by_role_and_label(Role::Button, "Удалить?");
            let button = button.unwrap_or_else(|| {
                window
                    .harness
                    .get_by_role_and_label(Role::Button, "Удалить чат")
            });
            // Both are at the right end of the row, so the pointer stays on it.
            button.click();
            window.step();
        }
        assert_eq!(window.model().chats.list().len(), left);
    }
}

#[test]
fn a_message_is_copied_from_its_menu() {
    let mut window = Window::open("ui-copy", true, true, Some(&chat("a", MESSAGE)));
    window.step();
    window.click(Role::ListItem, "a");
    window
        .harness
        .get_all_by_value("hello")
        .next()
        .unwrap()
        .click_secondary();
    window.step();
    window
        .harness
        .get_by_role_and_label(Role::MenuItem, "Копировать сообщение")
        .click();
    window.harness.step();
    let mut copied = window.copied();
    for _ in 0..3 {
        window.harness.step();
        copied = copied.or(window.copied());
    }
    assert_eq!(copied.as_deref(), Some("hello"));
}

#[test]
fn the_sidebar_is_hidden_and_resized() {
    let mut window = Window::open("ui-sidebar", true, true, None);
    window.step();
    let header = |window: &Window| {
        let header = window
            .harness
            .get_by_role_and_label(Role::Heading, "Проект");
        header.rect()
    };
    assert_eq!(header(&window).width(), 320.0);
    window.drag(pos2(320.0, 300.0), pos2(400.0, 300.0));
    assert_eq!(header(&window).width(), 400.0);
    // The graph of commits is in its tab only.
    assert!(!window.has(Role::DisclosureTriangle, "Git"));

    window
        .harness
        .key_press_modifiers(Modifiers::COMMAND, Key::B);
    window.step();
    assert!(!window.has(Role::Heading, "Проект"));

    let model = window.model();
    assert_eq!(model.setting::<f32>("sidebarWidth"), Some(400.0));
    assert_eq!(model.setting::<bool>("sidebarCollapsed"), Some(true));
}

/// As if the chat's program had asked for a decision.
fn ask(window: &mut Window, request: serde_json::Value) {
    window.wait("chat program", |m| m.chats.is_configured());
    window.model().open_chat("a");
    window.model().ask_for_test("a", &request.to_string());
    window.step();
}

fn request(tool: &str, input: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"type": "control_request", "request_id": "r", "request": {
        "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": "t", "input": input,
        "permission_suggestions": [{"type": "addRules", "rules": [
            {"toolName": tool, "ruleContent": "x"}]}]}})
}

#[test]
fn a_command_is_allowed_or_declined() {
    let mut window = Window::open("ui-permission", true, true, Some(&chat("a", MESSAGE)));
    window.step();
    for button in ["Разрешить", "Разрешать всегда", "Отклонить"] {
        ask(
            &mut window,
            request("Bash", serde_json::json!({"command": "ls -la"})),
        );
        assert!(window.harness.query_all_by_value("ls -la").next().is_some());
        window.click(Role::Button, button);
        assert!(!window.model().chats.is_waiting("a"), "{button}");
    }
}

#[test]
fn questions_are_answered_by_choosing() {
    let mut window = Window::open("ui-questions", true, true, Some(&chat("a", MESSAGE)));
    window.step();
    let options = serde_json::json!([{"label": "Синий", "description": "как небо"},
        {"label": "Красный"}]);
    let input = serde_json::json!({"questions": [
        {"question": "Цвет?", "header": "Цвет", "options": options},
        {"question": "Какие?", "header": "", "options": options, "multiSelect": true}]});
    ask(&mut window, request("AskUserQuestion", input));
    let answer =
        |window: &mut Window| window.model().chats.runtime("a").unwrap().requests[0].decision();
    window.click(Role::RadioButton, "Красный");
    window.click(Role::RadioButton, "Синий");
    assert_eq!(answer(&mut window), None);
    window.click(Role::CheckBox, "Красный");
    window.click(Role::CheckBox, "Синий");
    let expected = [("Цвет?", "Синий"), ("Какие?", "Синий, Красный")];
    let expected = expected.map(|(q, a)| (q.to_string(), a.to_string()));
    let decision = crate::text::chat_protocol::Decision::Answers(expected.to_vec());
    assert_eq!(answer(&mut window), Some(decision));
    window.click(Role::Button, "Ответить");
    assert!(!window.model().chats.is_waiting("a"));
}

#[test]
fn changes_and_results_unfold() {
    let items = format!(
        "{MESSAGE},{},{}",
        r#"{"id":2,"kind":"tool","tool":"Edit","text":"a.kt","result":"","diff":{"added":1,
            "removed":1,"hunks":[{"old_start":3,"new_start":3,
            "lines":[["removed","old line"],["added","new line"]]}]}}"#,
        r#"{"id":3,"kind":"tool","tool":"Bash","text":"ls","result":"output"}"#
    );
    let mut window = Window::open("ui-diff", true, true, Some(&chat("a", &items)));
    window.step();
    window.click(Role::ListItem, "a");
    let shown = |window: &Window, text| window.harness.query_all_by_value(text).next().is_some();
    assert!(shown(&window, "old line") && shown(&window, "new line"));
    assert!(!shown(&window, "output"));
    window.click(Role::DisclosureTriangle, "Команда ls");
    window.click(Role::DisclosureTriangle, "Правка a.kt");
    assert!(shown(&window, "output") && !shown(&window, "old line"));
}

#[test]
fn files_are_suggested_after_the_at_sign() {
    let mut window = Window::open("ui-mention", true, true, Some(&chat("a", MESSAGE)));
    window.wait("chat program", |m| m.chats.is_configured());
    window.click(Role::ListItem, "a");
    let input = |window: &mut Window, text: &str| {
        window.harness.event(eframe::egui::Event::Text(text.into()));
        window.step();
    };
    input(&mut window, "см. @");
    window.wait("files", |m| !m.chats.files.is_empty());
    assert!(window.has(Role::ListBoxOption, "gradlew"));
    input(&mut window, "sho");
    assert!(!window.has(Role::ListBoxOption, "gradlew"));
    window.harness.key_press(Key::Tab);
    window.step();
    let draft = |window: &mut Window| window.model().chats.runtime("a").unwrap().draft.clone();
    assert_eq!(draft(&mut window), "см. @shop.kt ");
    assert!(!window.has(Role::ListBoxOption, "shop.kt"));
    input(&mut window, "и @g");
    window.harness.key_press(Key::Escape);
    window.step();
    assert!(!window.has(Role::ListBoxOption, "gradlew"));
    input(&mut window, "r");
    assert!(!window.has(Role::ListBoxOption, "gradlew"));
    assert_eq!(draft(&mut window), "см. @shop.kt и @gr");
}

#[test]
fn chats_are_started_and_chosen_from_the_toolbar() {
    let mut window = Window::open("ui-history", true, true, Some(&chat("a", MESSAGE)));
    window.wait("chat program", |m| m.chats.is_configured());
    window.click(Role::Button, "Закрыть историю чатов");
    assert!(!window.has(Role::ListItem, "a"));
    window.click(Role::Button, "Чат");
    window.click(Role::MenuItem, "История чатов");
    window.click(Role::ListItem, "a");
    assert!(window.model().viewer.active == Tab::Chat("a".into()));
    assert!(window.has(Role::ListItem, "a"));
    window.click(Role::Button, "Чат");
    window.click(Role::MenuItem, "Новый чат");
    assert_eq!(window.model().chats.list().len(), 2);
    assert!(window.model().viewer.active != Tab::Chat("a".into()));
    let open = window.model().setting::<bool>("chatHistoryOpen");
    assert_eq!(open, Some(true));
}

#[test]
fn the_network_inspector_shows_socket_events() {
    use crate::backend::network::proxy::Event;
    use crate::model::network::Part;
    use crate::text::events::{self, Protocol};
    use crate::text::websocket::{self, Kind};
    let mut window = Window::open("ui-socket", true, true, None);
    window.step();
    window.click(Role::Button, "Сеть");
    let at = Instant::now();
    let mut events = vec![
        Event::Started {
            id: 1,
            at,
            method: "GET".into(),
            scheme: "https",
            host: "chat.shop".into(),
            path: "/live".into(),
            headers: Vec::new(),
        },
        Event::Responded {
            id: 1,
            at,
            status: 101,
            headers: vec![("Upgrade".into(), "websocket".into())],
        },
    ];
    for (sent, kind, data) in [
        (true, Kind::Text, r#"{"type":"join","room":7}"#),
        (false, Kind::Text, r#"{"type":"price","value":42}"#),
        (false, Kind::Ping, ""),
        (false, Kind::Close, "\u{3}\u{1}"),
    ] {
        let message = websocket::Message {
            kind,
            data: data.into(),
            size: data.len() as u64,
        };
        events.push(Event::Message {
            id: 1,
            sent,
            time: 0,
            about: events::describe(&message, Protocol::default()),
            message,
        });
    }
    for event in events {
        window.model().network.receive(0, event);
    }
    window.step();
    window.click(Role::ListItem, "GET /live");
    assert!(window.has(Role::ListItem, "Отправлено: join"));
    assert!(!window.has(Role::ListItem, "Получено: ping"));
    window.click(Role::Button, "Показывать ping и pong");
    assert!(window.has(Role::ListItem, "Получено: ping"));
    window.click(Role::Button, "Только полученные");
    assert!(!window.has(Role::ListItem, "Отправлено: join"));

    window.click(Role::ListItem, "Получено: price");
    window.wait("body", |m| m.network.has_body(1, Part::Message(1)));
    assert!(window.has(Role::Document, "Содержимое события"));
    window.click(Role::Button, "Копировать событие");
    window.click(Role::Button, "Поле с названием события");
    window.click(Role::MenuItem, "value");
    assert!(window.has(Role::ListItem, "Получено: value: 42"));
    window.click(Role::Button, "Поле с названием события");
    window.click(Role::MenuItem, "Определять автоматически");
    window.click(Role::ListItem, "Получено: close");
    assert!(!window.has(Role::Document, "Содержимое события"));
    window.click(Role::Button, "Закрыть событие");
    window.click(Role::Tab, "Обзор");
    assert!(!window.has(Role::ListItem, "Получено: price"));
}

#[test]
fn the_network_inspector_shows_requests() {
    use crate::backend::network::proxy::Event;
    use crate::model::network::Part;
    let mut window = Window::open("ui-network", true, true, None);
    window.step();
    window.click(Role::Button, "Сеть");
    assert!(window.model().viewer.active == Tab::Network);
    let at = Instant::now();
    let header = |name: &str, value: &str| (name.to_string(), value.to_string());
    let json = vec![header("Content-Type", "application/json")];
    for (id, path, status) in [(1, "/good?a=1", 200), (2, "/bad", 500)] {
        let events = [
            Event::Started {
                id,
                at,
                method: "POST".into(),
                scheme: "https",
                host: "api.shop".into(),
                path: path.into(),
                headers: json.clone(),
            },
            Event::Traffic {
                id,
                sent: true,
                size: 9,
                data: b"{\"q\":[7]}".into(),
            },
            Event::Responded {
                id,
                at,
                status,
                headers: json.clone(),
            },
            Event::Traffic {
                id,
                sent: false,
                size: 8,
                data: b"{\"r\":42}".into(),
            },
            Event::Finished {
                id,
                at,
                error: None,
            },
        ];
        for event in events {
            window.model().network.receive(0, event);
        }
    }
    window.step();
    window.click(Role::Button, "Только ошибки");
    assert!(!window.has(Role::ListItem, "POST /good?a=1"));
    assert!(window.has(Role::ListItem, "POST /bad"));
    window.click(Role::Button, "Только ошибки");

    window.click(Role::ListItem, "POST /good?a=1");
    window.wait("body", |m| m.network.has_body(1, Part::Response));
    window.click(Role::Button, "Копировать тело");
    window.click(Role::Tab, "Запрос");
    window.wait("body", |m| m.network.has_body(1, Part::Request));
    assert!(window.has(Role::Document, "Тело запроса"));
    window.click(Role::DisclosureTriangle, "Заголовки: 1");
    assert!(window.has(Role::Button, "Content-Type: application/json"));
    window.click(Role::Tab, "Обзор");
    assert!(window.has(Role::Button, "a: 1"));
    window.click(Role::Button, "Закрыть подробности");
    assert!(window.model().network.selected.is_none());
    window.click(Role::Button, "Очистить список запросов");
    assert!(window.model().network.exchanges.is_empty());
    window.click(Role::Button, "Закрыть Сеть");
    assert!(window.model().viewer.active == Tab::None);
}

#[test]
fn shift_twice_searches_the_project() {
    let mut window = Window::open("ui-search", true, true, None);
    let text = "package shop\n\nclass Basket {\n    val total = 0\n}\n";
    let folder = window.files.dir.join("shop").join("src");
    std::fs::write(folder.join("Basket.kt"), text).unwrap();
    for i in 0..30 {
        let text = "// see the basket\n".repeat(2);
        std::fs::write(folder.join(format!("Item{i:02}.java")), text).unwrap();
    }
    window.step();
    let shift = |window: &mut Window| {
        for shift in [true, false, true, false] {
            let modifiers = Modifiers {
                shift,
                ..Default::default()
            };
            window.harness.event(Event::ModifiersChanged(modifiers));
            window.harness.step();
        }
        window.step();
    };
    shift(&mut window);
    assert!(window.model().search.open);
    window.harness.event(Event::Text("basket".into()));
    window.wait("lines", |m| !m.search.busy && m.search.texts.len() == 61);
    let search = &window.model().search;
    assert_eq!(search.names[0].path, "src/Basket.kt");
    // Ten rows are seen, the rest is a scroll away.
    let class = "src/Basket.kt:3: class Basket {";
    assert!(window.has(Role::ListItem, "src/Basket.kt"));
    assert!(window.has(Role::ListItem, class));
    let far = "src/Item29.java:2: // see the basket";
    assert!(!window.has(Role::ListItem, far));
    window.harness.key_press(Key::ArrowUp);
    window.step();
    assert!(window.has(Role::ListItem, far));
    window.harness.key_press(Key::ArrowDown);
    window.step();
    window.harness.key_press(Key::ArrowDown);
    window.step();
    window.harness.key_press(Key::Enter);
    window.step();
    assert!(!window.model().search.open);
    let path = folder.join("Basket.kt").to_string_lossy().into_owned();
    assert!(window.model().viewer.active == Tab::File(path));
    window.wait("file", |m| {
        m.viewer.active_file().is_some_and(|tab| !tab.loading)
    });
    // The match is selected.
    window
        .harness
        .get_by_role_and_label(Role::Document, "Basket.kt")
        .focus();
    window.step();
    window.harness.event(Event::Copy);
    window.harness.step();
    assert_eq!(window.copied().as_deref(), Some("Basket"));

    shift(&mut window);
    window.click(Role::Tab, "Файлы");
    assert!(!window.has(Role::ListItem, class));
    window.harness.key_press(Key::Escape);
    window.step();
    assert!(!window.model().search.open);
}

#[test]
fn the_tree_can_have_only_changed_files() {
    let mut window = Window::open("ui-changed", true, true, None);
    let folder = window.files.dir.join("shop");
    let git = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(&folder);
        command.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        command.args(["-c", "commit.gpgsign=false"]).args(args);
        assert!(command.status().unwrap().success());
    };
    let toggle = "Только изменённые файлы";
    // There is nothing to compare with yet.
    assert!(!window.has(Role::Button, toggle));
    std::fs::write(folder.join("gone.kt"), "").unwrap();
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "First"]);
    let path = folder.to_string_lossy().into_owned();
    window.model().open_project(path);
    window.wait("git", |m| m.git.status_known && !m.tree.rows.is_empty());
    window.click(Role::Button, toggle);
    assert!(window.has(Role::Label, "Всё закоммичено"));

    std::fs::write(folder.join("shop.kt"), "fun changed() {}\n").unwrap();
    std::fs::remove_file(folder.join("gone.kt")).unwrap();
    let new = folder.join("feature").join("cart");
    std::fs::create_dir_all(&new).unwrap();
    std::fs::write(new.join("Cart.kt"), "").unwrap();
    window.click(Role::Button, "Обновить файлы");
    window.wait("changes", |m| m.tree.changed == 3);
    assert!(window.has(Role::Label, "Не закоммичено: 3"));
    for name in ["shop.kt", "gone.kt", "feature/cart", "Cart.kt"] {
        assert!(window.has(Role::TreeItem, name), "{name}");
    }
    assert!(!window.has(Role::TreeItem, "gradlew"));

    window.click(Role::TreeItem, "feature/cart");
    assert!(!window.has(Role::TreeItem, "Cart.kt"));
    window.click(Role::TreeItem, "feature/cart");
    window.click(Role::TreeItem, "gone.kt");
    assert!(window.model().viewer.files.is_empty());
    window.click(Role::TreeItem, "Cart.kt");
    assert!(window.model().viewer.files[0].path.ends_with("Cart.kt"));

    // Committed files leave the list.
    git(&["add", "."]);
    git(&["commit", "-qm", "Second"]);
    window.click(Role::Button, "Обновить файлы");
    window.wait("the commit", |m| m.tree.changed == 0);
    assert_eq!(window.model().setting("treeOnlyChanged"), Some(true));
    window.click(Role::Button, toggle);
    assert!(window.has(Role::TreeItem, "gradlew"));
}

#[test]
fn buttons_above_the_tree_fit_in_the_narrowest_sidebar() {
    let mut window = Window::open("ui-narrow-tree", true, true, None);
    let folder = window.files.dir.join("shop");
    let mut git = std::process::Command::new("git");
    let done = git.arg("-C").arg(&folder).args(["init", "-q"]).status();
    assert!(done.unwrap().success());
    std::fs::write(folder.join("settings.gradle"), "include ':app'").unwrap();
    std::fs::create_dir_all(folder.join("app")).unwrap();
    std::fs::write(folder.join("app").join("build.gradle"), "").unwrap();
    let path = folder.to_string_lossy().into_owned();
    window.model().open_project(path);
    window.wait("modules", |m| m.has_git() && !m.tree.modules.is_empty());
    for language in [Lang::Russian, Lang::English] {
        window.model().set_language(Some(language));
        window.harness.state_mut().sidebar_width = 0.0;
        window.step();
        // The first from the left. A part that is cut off would not feel the click.
        let name = tr!("Модули проекта", "Project modules");
        let button = window.harness.get_by_role_and_label(Role::Button, name);
        let edge = button.rect().left_center() + vec2(1.0, 0.0);
        window.harness.drag_at(edge);
        window.harness.step();
        window.harness.drop_at(edge);
        window.step();
        assert!(window.has(Role::MenuItem, ":app"), "{language:?}");
        window.harness.key_press(Key::Escape);
        window.step();
    }
}

#[test]
fn lines_are_signed_by_their_authors() {
    let mut window = Window::open("ui-authors", true, true, None);
    let folder = window.files.dir.join("shop");
    let git = |author: &str, args: &[&str]| {
        let user = format!("user.name={author}");
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(&folder)
            .args([
                "-c",
                &user,
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .status();
        assert!(done.unwrap().success());
    };
    let file = folder.join("shop.kt");
    git("Анна", &["init", "-q"]);
    git("Анна", &["add", "shop.kt"]);
    git("Анна", &["commit", "-qm", "First"]);
    std::fs::write(&file, "fun main() {}\nval two = 2\n").unwrap();
    git("Борис", &["commit", "-qam", "Second"]);
    std::fs::write(&file, "fun main() {}\nval two = 2\nval three = 3\n").unwrap();
    std::fs::write(folder.join("new.kt"), "val new = 1\n").unwrap();

    let path = folder.to_string_lossy().into_owned();
    window.model().open_project(path);
    window.wait("git", |m| m.shows_authors() == Some(true));
    let open = |window: &mut Window, name: &str| {
        window.model().open_found(name, None);
        window.step();
    };
    open(&mut window, "shop.kt");
    let known = |m: &Model| {
        let tab = m.viewer.active_file();
        tab.is_some_and(|tab| matches!(tab.authors, Authors::Known(_)))
    };
    window.wait("authors", known);
    let labels = ["1: Анна", "2: Борис", "3: Не закоммичено"];
    assert!(labels.iter().all(|label| window.has(Role::Label, label)));

    // A new commit is noticed when the project is read again.
    git("Вера", &["commit", "-qam", "Third"]);
    window.model().refresh_project_data();
    window.wait("new author", |m| {
        let Some(Authors::Known(blame)) = m.viewer.active_file().map(|tab| &tab.authors) else {
            return false;
        };
        blame.line(2).is_some_and(|author| author.name == "Вера")
    });

    window.click(Role::Button, "Авторы строк");
    assert!(!window.has(Role::Label, "1: Анна"));
    window.click(Role::Button, "Авторы строк");
    assert!(window.has(Role::Label, "1: Анна"));

    // Git knows nothing about this one; the text is there all the same.
    open(&mut window, "new.kt");
    window.wait("no authors", |m| {
        let tab = m.viewer.active_file();
        tab.is_some_and(|tab| matches!(tab.authors, Authors::Missing(_)))
    });
    assert!(window.has(Role::Document, "new.kt"));
}

#[test]
fn paths_are_chosen_in_the_settings() {
    let mut window = Window::open("ui-paths", true, true, None);
    let folder = window.files.dir.join("gradle home");
    std::fs::create_dir_all(&folder).unwrap();
    window.click(Role::Button, "Настройки");
    let checked = |m: &Model| {
        let window = &m.settings_window;
        window.open && !window.checking && !window.statuses.is_empty()
    };
    window.wait("paths", checked);
    assert!(!window.model().settings_window.can_save());

    let type_path = |window: &mut Window, text: &str| {
        let label = "Папка Gradle";
        window
            .harness
            .get_by_role_and_label(Role::TextInput, label)
            .focus();
        window.step();
        window
            .harness
            .key_press_modifiers(Modifiers::COMMAND, Key::A);
        window.harness.event(Event::Text(text.into()));
        window.step();
        window.wait("check", checked);
    };
    type_path(&mut window, "/nowhere/at/all");
    let status = |window: &mut Window| {
        let statuses = &window.model().settings_window.statuses;
        statuses[&Place::GradleHome].clone()
    };
    assert!(matches!(status(&mut window), Status::Wrong(_)));
    window.click(Role::Button, "Сохранить");
    assert!(window.model().settings_window.open);

    let path = folder.to_string_lossy().into_owned();
    type_path(&mut window, &format!("\"{path}\""));
    assert_eq!(status(&mut window), Status::Chosen(path.clone()));
    window.click(Role::Button, "Сохранить");
    assert!(!window.model().settings_window.open);
    let saved: Option<Paths> = window.model().setting("paths");
    assert_eq!(saved, Some(Paths::from([(Place::GradleHome, path)])));

    // An empty field means looking for it again.
    window.click(Role::Button, "Настройки");
    window.wait("paths", checked);
    window.click(Role::Button, "Очистить: Папка Gradle");
    window.wait("check", checked);
    window.click(Role::Button, "Сохранить");
    assert_eq!(window.model().setting("paths"), Some(Paths::new()));
}

#[test]
fn new_requests_come_at_the_top() {
    use crate::backend::network::proxy::Event;
    let mut window = Window::open("ui-newest", true, true, None);
    window.model().open_network();
    let add = |window: &mut Window, ids: std::ops::Range<u64>| {
        for id in ids {
            let event = Event::Started {
                id,
                at: Instant::now(),
                method: "GET".into(),
                scheme: "http",
                host: "shop.test".into(),
                path: format!("/item{id}"),
                headers: Vec::new(),
            };
            window.model().network.receive(0, event);
        }
        window.step();
    };
    add(&mut window, 100..200);
    let top = |window: &Window, id: u64| {
        let name = format!("GET /item{id}");
        let node = window
            .harness
            .query_by_role_and_label(Role::ListItem, &name);
        node.map(|node| node.rect().top())
    };
    let first = top(&window, 199).unwrap();
    assert!(top(&window, 198).unwrap() > first);
    assert!(top(&window, 100).is_none());
    add(&mut window, 200..202);
    assert_eq!(top(&window, 201), Some(first));

    // Scrolled down: what is being read does not move.
    let over = pos2(700.0, first + 60.0);
    window.harness.hover_at(over);
    window.harness.event(eframe::egui::Event::MouseWheel {
        unit: eframe::egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -400.0),
        phase: eframe::egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: eframe::egui::MouseWheelSource::Wheel,
    });
    window.harness.run_steps(60);
    let place = top(&window, 185).unwrap();
    assert!(top(&window, 201).is_none());
    add(&mut window, 202..207);
    assert!((top(&window, 185).unwrap() - place).abs() < 1.0);
}

#[test]
fn the_graph_shows_branches_and_changes() {
    let mut window = Window::open("ui-graph", true, true, None);
    let folder = window.files.dir.join("shop");
    // Only there on Windows, and the changed files are counted.
    let _ = std::fs::remove_file(folder.join("gradlew.bat"));
    let git = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(&folder);
        command.args(["-c", "user.name=Анна", "-c", "user.email=t@t"]);
        command.args(["-c", "commit.gpgsign=false"]).args(args);
        assert!(command.status().unwrap().success());
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "shop.kt"]);
    git(&["commit", "-qm", "First"]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&["checkout", "-qb", "feature/cart"]);
    std::fs::create_dir_all(folder.join("src/ui")).unwrap();
    std::fs::write(folder.join("src/ui/Cart.kt"), "one\ntwo\n").unwrap();
    std::fs::write(folder.join("shop.kt"), "changed\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "Cart\n\nWhy it is needed"]);
    git(&["checkout", "-q", "main"]);
    let path = folder.to_string_lossy().into_owned();
    window.model().open_project(path);
    window.wait("git", |m| {
        m.git.branches.len() == 3 && m.git.log.commits.len() == 2 && m.git.branch.is_some()
    });

    window.click(Role::Button, "Git");
    for branch in ["main", "feature/cart", "origin/main"] {
        let node = window
            .harness
            .query_all_by_role_and_label(Role::MenuItem, branch);
        assert!(node.count() > 0, "{branch}");
    }
    window.click(Role::Button, "Посмотреть граф");
    assert!(window.model().viewer.active == Tab::History);
    let hash = window.model().git.log.commits[0].hash.clone();
    let changes = |m: &Model| match &m.git.history.selected {
        Some((_, Changes::Ready(files, _))) => files.len(),
        _ => 0,
    };
    let choose = |window: &mut Window| {
        // The sidebar has the same commit.
        let rows = window
            .harness
            .query_all_by_role_and_label(Role::ListItem, "Cart");
        let mut rows: Vec<_> = rows.collect();
        rows.sort_by(|a, b| a.rect().left().total_cmp(&b.rect().left()));
        rows.last().unwrap().click();
        window.step();
    };
    choose(&mut window);
    window.wait("changes", |m| changes(m) == 3);
    assert_eq!(window.model().git.selected_commit().unwrap().0.hash, hash);
    assert!(window.has(Role::TreeItem, "src/ui"));
    assert!(window.has(Role::TreeItem, "Cart.kt"));
    window.click(Role::TreeItem, "src/ui");
    assert!(!window.has(Role::TreeItem, "Cart.kt"));

    // A click on a file shows what has changed in it.
    let rows = window
        .harness
        .query_all_by_role_and_label(Role::TreeItem, "shop.kt");
    let mut rows: Vec<_> = rows.collect();
    rows.sort_by(|a, b| a.rect().left().total_cmp(&b.rect().left()));
    rows.last().unwrap().click();
    window.step();
    window.wait("patch", |m| {
        m.git
            .history
            .change
            .as_ref()
            .is_some_and(|c| c.patch.is_some())
    });
    let change = window.model().git.history.change.as_ref().unwrap();
    let patch = change.patch.as_ref().unwrap().as_ref().unwrap();
    let kinds: Vec<_> = patch.rows.iter().map(|row| row.kind).collect();
    assert_eq!(kinds, [Kind::Removed, Kind::Added]);
    assert_eq!(patch.rows[1].text, "changed");
    assert!(window.has(Role::Document, "Изменения файла"));

    // The whole file opens as it is now; one that is not in the working copy does not.
    window.model().open_changed_file("src/ui/Cart.kt");
    assert!(window.model().viewer.active == Tab::History);
    window.click(Role::Button, "Открыть файл целиком");
    let file = folder.join("shop.kt").to_string_lossy().into_owned();
    assert!(window.model().viewer.active == Tab::File(file));
    window.model().open_history();
    window.step();
    window.click(Role::Button, "Коммиты");
    assert!(!window.has(Role::Document, "Изменения файла"));
    window.step();

    // Only what is in the chosen branch.
    window.click(Role::Button, "Все ветки");
    window.click(Role::MenuItem, "origin/main");
    window.wait("branch", |m| m.git.history_log().commits.len() == 1);
    assert!(window.model().git.history.selected.is_none());

    // The branch is gone: all of them again.
    git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    window.model().refresh_git_log();
    window.wait("all", |m| m.git.history.branch.is_none());
    assert_eq!(window.model().git.history_log().commits.len(), 2);
    window.click(Role::Button, "Закрыть Граф");
    assert!(window.model().viewer.active != Tab::History);
}

#[test]
fn a_phone_can_be_added_from_the_list_of_devices() {
    let mut window = Window::open("ui-wifi", true, true, None);
    window.wait("devices", |m| !m.devices.loading);
    // This computer may have an SDK with emulators, or none at all.
    let devices = &mut window.model().devices;
    devices.list.clear();
    devices.error = None;
    window.step();
    window.click(Role::Button, "Нет устройств");
    window.click(Role::MenuItem, "Подключить телефон по Wi‑Fi…");
    assert!(window.has(Role::Image, "QR-код для подключения"));
    window.click(Role::Tab, "Код сопряжения");
    let code = |window: &Window, label: &str| window.has(Role::TextInput, label);
    assert!(code(&window, "Адрес и порт") && code(&window, "Код из 6 цифр"));
    window.click(Role::Tab, "По адресу");
    window
        .harness
        .get_by_role_and_label(Role::TextInput, "Адрес телефона")
        .focus();
    window.step();
    window.harness.event(Event::Text("нет".into()));
    window.step();
    window.click(Role::Button, "Подключить");
    let error = window.model().wireless.error.clone();
    assert!(error.unwrap().contains("192.168"));
    window.click(Role::Button, "Закрыть окно Wi‑Fi");
    assert!(!window.model().wireless.open);
}

#[test]
fn the_target_is_chosen_in_the_toolbar() {
    let mut window = Window::open("ui-target", true, true, None);
    let root = window.files.dir.join("shop");
    std::fs::write(root.join("settings.gradle"), "include ':app', ':wear'").unwrap();
    for module in ["app", "wear"] {
        std::fs::create_dir_all(root.join(module)).unwrap();
        let script = "id 'com.android.application'\nproductFlavors { demo {}\n paid {} }";
        std::fs::write(root.join(module).join("build.gradle"), script).unwrap();
    }
    window.model().refresh_tree();
    window.wait("modules", |m| m.tree.modules.len() == 2);
    window.click(Role::Button, "app · demo");
    window.click(Role::MenuItem, "paid");
    window.click(Role::Button, "app · paid");
    window.click(Role::MenuItem, ":wear");
    let config = window.model().build_config();
    assert_eq!(config.task("install"), ":wear:installPaidDebug");
    window.click(Role::Button, "wear · paid");
    window
        .harness
        .get_by_role_and_label(Role::TextInput, "Другой вариант")
        .focus();
    window.step();
    window.harness.event(Event::Text("stage".into()));
    window.step();
    window.click(Role::Button, "Выбрать этот вариант");
    assert!(window.has(Role::Button, "wear · stage"));
}

#[test]
fn answers_are_replaced_by_rules_and_the_network_is_slowed() {
    let mut window = Window::open("ui-rules", true, true, None);
    window.model().open_network();
    window.step();
    window.click(Role::Button, "Подмена ответов");
    window.click(Role::Button, "Добавить правило");
    window
        .harness
        .get_by_role_and_label(Role::TextInput, "Адрес содержит")
        .focus();
    window.step();
    window.harness.event(Event::Text("/cart".into()));
    window.step();
    window.click(Role::Button, "DELETE");
    window.click(Role::Button, "Оборвать связь");
    let rules = window.model().network.rules.clone();
    assert_eq!(rules.len(), 1);
    assert!(rules[0].matches("DELETE", "https://shop/cart/1"));
    assert!(window.has(Role::ListItem, "DELETE /cart"));
    window.click(Role::Button, "Включить: DELETE /cart");
    assert!(!window.model().network.rules[0].enabled);
    window.click(Role::Button, "Закрыть правила");

    // Kept for the project.
    let saved = window.model().setting::<serde_json::Value>("networkRules");
    let saved = saved
        .unwrap()
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    assert_eq!(saved[0]["action"], "fail");

    window.click(Role::Button, "Скорость сети");
    window.click(Role::MenuItem, "Медленный 3G");
    assert_eq!(window.model().network.shaping.latency_ms, 400);
    assert!(window.has(Role::Button, "Медленный 3G"));
}

#[test]
fn a_request_is_changed_before_it_is_sent_again() {
    use crate::backend::network::proxy::Event as Seen;
    let mut window = Window::open("ui-resend", true, true, None);
    window.model().open_network();
    let at = Instant::now();
    let headers = vec![
        ("Host".to_string(), "shop.com".to_string()),
        ("Accept".to_string(), "*/*".to_string()),
    ];
    let started = Seen::Started {
        id: 1,
        at,
        method: "POST".into(),
        scheme: "https",
        host: "shop.com".into(),
        path: "/cart?id=1".into(),
        headers,
    };
    let body = Seen::Traffic {
        id: 1,
        sent: true,
        size: 9,
        data: br#"{"n":1}"#.to_vec(),
    };
    for event in [started, body] {
        window.model().network.receive(0, event);
    }
    window.step();
    window.click(Role::ListItem, "POST /cart?id=1");
    // Nothing is recorded, so there is nothing to send through.
    let draft = window.model().draft_of(1).unwrap();
    assert_eq!(
        (draft.method.as_str(), draft.url.as_str()),
        ("POST", "https://shop.com/cart?id=1")
    );
    assert_eq!(
        (draft.headers.as_str(), draft.body.as_str()),
        ("Accept: */*", "{\n  \"n\": 1\n}")
    );
    assert!(window.model().resend_blocked().is_some());
    window.model().resend(1);
    window.step();
    assert!(
        window.model().toasts.items[0]
            .text
            .contains("начните запись")
    );
}

#[test]
fn requests_are_filtered_by_server_method_and_kind() {
    use crate::backend::network::proxy::Event as Seen;
    let mut window = Window::open("ui-filter", true, true, None);
    window.model().open_network();
    let at = Instant::now();
    let requests = [
        ("GET", "api.shop.com", "/cart", "application/json"),
        ("POST", "api.shop.com", "/pay", "application/json"),
        ("GET", "cdn.shop.com", "/logo.png", "image/png"),
        ("POST", "app-measurement.com", "/a", "text/plain"),
    ];
    for (number, (method, host, path, kind)) in requests.into_iter().enumerate() {
        let id = number as u64 + 1;
        let started = Seen::Started {
            id,
            at,
            method: method.into(),
            scheme: "https",
            host: host.into(),
            path: path.into(),
            headers: Vec::new(),
        };
        let responded = Seen::Responded {
            id,
            at,
            status: 200,
            headers: vec![("Content-Type".into(), kind.into())],
        };
        for event in [started, responded] {
            window.model().network.receive(0, event);
        }
    }
    window.step();
    let shown = |window: &Window| {
        let names = ["GET /cart", "POST /pay", "GET /logo.png", "POST /a"];
        names.map(|name| window.has(Role::ListItem, name))
    };
    assert_eq!(shown(&window), [true; 4]);
    window.click(Role::Button, "Фильтры запросов");
    window.click(Role::MenuItem, "Скрыть служебные запросы");
    assert_eq!(shown(&window), [true, true, true, false]);
    window.click(Role::Button, "Картинки");
    window.click(Role::Button, "POST");
    assert_eq!(shown(&window), [true, false, false, false]);
    window.click(Role::Button, "Сбросить");
    window.click(Role::MenuItem, "api.shop.com");
    assert_eq!(shown(&window), [false, false, true, true]);
}

#[test]
fn a_request_is_taken_apart() {
    use crate::backend::network::proxy::Event as Seen;
    let mut window = Window::open("ui-parts", true, true, None);
    window.model().open_network();
    let at = Instant::now();
    // {"alg":"HS256"} . {"sub":"42"}
    let token = "Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2ln";
    let ask = |id: u64, kind: &str, body: &str| {
        let headers = vec![
            ("Content-Type".to_string(), kind.to_string()),
            ("Authorization".to_string(), token.to_string()),
        ];
        let started = Seen::Started {
            id,
            at,
            method: "POST".into(),
            scheme: "https",
            host: "shop.com".into(),
            path: "/graphql".into(),
            headers,
        };
        let sent = Seen::Traffic {
            id,
            sent: true,
            size: body.len() as u64,
            data: body.as_bytes().to_vec(),
        };
        let responded = Seen::Responded {
            id,
            at,
            status: 200,
            headers: Vec::new(),
        };
        [started, sent, responded]
    };
    let form = ask(
        1,
        "application/x-www-form-urlencoded",
        "name=%D0%A7%D0%B0%D0%B9&qty=2",
    );
    let query = ask(
        2,
        "application/json",
        r#"{"query":"query GetCart { cart { id } }"}"#,
    );
    for event in form.into_iter().chain(query) {
        window.model().network.receive(0, event);
    }
    window.step();
    assert!(window.has(Role::ListItem, "POST GetCart · /graphql"));
    window.click(Role::ListItem, "POST /graphql");
    window.click(Role::Tab, "Запрос");
    window.click(Role::DisclosureTriangle, "Поля формы: 2");
    assert!(window.has(Role::Button, "name: Чай"));
    window.click(Role::DisclosureTriangle, "Токен JWT");
    assert!(window.has(Role::Button, "sub: 42"));
    assert!(window.has(Role::Button, "алгоритм подписи: HS256"));
}

#[test]
fn the_helper_for_screens_is_added_to_debug_builds() {
    use crate::backend::screens::Helper;
    let mut window = Window::open("ui-screens", true, true, None);
    let app = window.files.dir.join("shop/app");
    std::fs::create_dir_all(app.join("src/main")).unwrap();
    let manifest = "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\"/>";
    std::fs::write(app.join("src/main/AndroidManifest.xml"), manifest).unwrap();
    window.click(Role::Button, "Экраны");
    window.wait("check", |m| {
        matches!(m.screens.helper, Some(Helper::Possible(_)))
    });
    window.click(Role::Button, "Добавить помощника");
    window.click(Role::Button, "Добавить в проект");
    window.wait("install", |m| m.screens.helper == Some(Helper::Ready));
    let probe = app.join("src/debug/java/studiolite/probe/StudioLiteProbe.java");
    assert!(
        std::fs::read_to_string(probe)
            .unwrap()
            .contains("class StudioLiteProbe")
    );
    let debug = std::fs::read_to_string(app.join("src/debug/AndroidManifest.xml")).unwrap();
    assert!(debug.contains("studiolite.probe.StudioLiteProbe"));
    assert!(!window.has(Role::Button, "Добавить помощника"));
    assert!(window.has(Role::Button, "Начать замер"));
}

#[test]
fn what_was_put_aside_is_listed_with_its_files() {
    let mut window = Window::open("ui-stash", true, true, None);
    let folder = window.files.dir.join("shop");
    // Only there on Windows, and the changed files are counted.
    let _ = std::fs::remove_file(folder.join("gradlew.bat"));
    let git = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(&folder);
        command.args(["-c", "user.name=Анна", "-c", "user.email=t@t"]);
        command.args(["-c", "commit.gpgsign=false"]).args(args);
        assert!(command.status().unwrap().success());
    };
    git(&["init", "-q", "-b", "main"]);
    // Git for Windows changes the ends of lines otherwise.
    git(&["config", "core.autocrlf", "false"]);
    git(&["add", "shop.kt"]);
    git(&["commit", "-qm", "First"]);
    std::fs::write(folder.join("shop.kt"), "changed\n").unwrap();
    std::fs::write(folder.join("draft.kt"), "new\n").unwrap();
    git(&["stash", "push", "-q", "-u", "-m", "черновик корзины"]);
    let path = folder.to_string_lossy().into_owned();
    window.model().open_project(path);
    window.wait("git", |m| {
        m.git.branch.is_some() && !m.git.log.commits.is_empty()
    });

    window.click(Role::Button, "Git");
    window.click(Role::MenuItem, "Отложенное (stash)");
    window.wait("stashes", |m| m.git.history_log().commits.len() == 1);
    assert!(window.has(Role::Button, "Отложенное (stash)"));
    window.click(Role::ListItem, "On main: черновик корзины");
    window.wait("files", |m| {
        matches!(&m.git.history.selected, Some((_, Changes::Ready(files, _))) if files.len() == 3)
    });
    assert!(window.has(Role::TreeItem, "draft.kt"));
    window.click(Role::TreeItem, "draft.kt");
    window.wait("patch", |m| {
        let change = m.git.history.change.as_ref();
        change.is_some_and(|change| change.patch.is_some())
    });
    let change = window.model().git.history.change.as_ref().unwrap();
    let patch = change.patch.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(patch.rows[0].text, "new");

    // Nothing happens before the question is answered.
    window.click(Role::Button, "Применить");
    window.click(Role::Button, "Отмена");
    assert!(!folder.join("draft.kt").exists());
    window.click(Role::Button, "Применить");
    window.click(Role::Button, "Применить набор");
    window.wait("applied", |m| !m.git.history.acting);
    assert_eq!(
        std::fs::read_to_string(folder.join("draft.kt")).unwrap(),
        "new\n"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("shop.kt")).unwrap(),
        "changed\n"
    );
    window.wait("list", |m| !m.git.history_log().loading);
    assert_eq!(window.model().git.history_log().commits.len(), 1);

    window.click(Role::Button, "Удалить");
    window.click(Role::Button, "Удалить набор");
    window.wait("removed", |m| !m.git.history.acting);
    window.wait("list", |m| m.git.history_log().commits.is_empty());
    assert!(window.model().git.history.selected.is_none());
}

/// The parts of the bar are dragged along the bar itself, and a drag is not a click.
#[test]
fn the_parts_of_the_bar_are_dragged_along_it() {
    use crate::model::toolbar::{ALL, Item};

    let mut window = Window::open("ui-toolbar-drag", true, true, None);
    let rect = |window: &Window, label: &str| {
        let button = window.harness.get_by_role_and_label(Role::Button, label);
        button.rect()
    };
    let screens = rect(&window, "Экраны").center();
    let project = rect(&window, "Открыть проект");
    window.drag(screens, project.left_center() + vec2(2.0, 0.0));
    assert_eq!(window.model().toolbar.order[0], Item::Screens);
    assert!(!window.model().screens.open);
    assert!(rect(&window, "Экраны").left() < rect(&window, "Открыть проект").left());

    // Dropped where it was, nothing changes; past the last part it goes to the end.
    let before = window.model().toolbar.order.clone();
    let screens = rect(&window, "Экраны");
    window.drag(screens.left_center() + vec2(4.0, 0.0), screens.center());
    assert_eq!(window.model().toolbar.order, before);
    let end = rect(&window, "Настроить панель").center();
    window.drag(screens.center(), end);
    assert_eq!(window.model().toolbar.order.last(), Some(&Item::Screens));
    assert_eq!(window.model().toolbar.order.len(), ALL.len());

    // Escape cancels for as long as the button is held; the next drag works again.
    let before = window.model().toolbar.order.clone();
    let from = rect(&window, "Сеть").center();
    let to = rect(&window, "Открыть проект").left_center();
    window.harness.drag_at(from);
    window.harness.step();
    window.harness.hover_at(from - vec2(200.0, 0.0));
    window.harness.step();
    window.harness.key_press(Key::Escape);
    window.harness.step();
    window.harness.hover_at(to);
    window.harness.step();
    window.harness.drop_at(to);
    window.step();
    assert_eq!(window.model().toolbar.order, before);
    window.drag(from, to);
    assert_eq!(window.model().toolbar.order[0], Item::Network);

    // The button still works as a button.
    window.click(Role::Button, "Экраны");
    assert!(window.model().screens.open);
}

/// The bar at the top is arranged by the user: parts are hidden, brought back and moved.
#[test]
fn the_bar_at_the_top_is_arranged() {
    use crate::model::toolbar::{ALL, Item};

    let mut window = Window::open("ui-toolbar", true, true, None);
    assert!(window.has(Role::Button, "Экраны"));
    window.click(Role::Button, "Настроить панель");
    window.step();
    window.click(Role::CheckBox, "Экраны");
    assert!(!window.has(Role::Button, "Экраны"));
    assert_eq!(window.model().toolbar.hidden, [Item::Screens]);
    // The list stays open, and the part is still in it.
    window.click(Role::CheckBox, "Экраны");
    assert!(window.has(Role::Button, "Экраны"));

    let centre = |window: &Window, label: &str| {
        let row = window.harness.get_by_role_and_label(Role::CheckBox, label);
        row.rect().center()
    };
    // The chat goes to the very beginning.
    let from = centre(&window, "Чат");
    let to = centre(&window, "Открыть проект и его имя") - vec2(0.0, 10.0);
    window.drag(from, to);
    assert_eq!(
        window.model().toolbar.order[..2],
        [Item::Chat, Item::Project]
    );
    let chat = window.harness.get_by_role_and_label(Role::Button, "Чат");
    let project = window
        .harness
        .get_by_role_and_label(Role::Button, "Открыть проект");
    assert!(chat.rect().left() < project.rect().left());
    // And below the last one.
    let from = centre(&window, "Чат");
    let to = centre(&window, "Настройки") + vec2(0.0, 10.0);
    window.drag(from, to);
    assert_eq!(window.model().toolbar.order.last(), Some(&Item::Chat));
    // A press without a move is not a move.
    assert!(window.model().toolbar.is_shown(Item::Chat));

    window.click(Role::Button, "Вернуть как было");
    assert_eq!(window.model().toolbar.order, ALL);
    assert!(window.model().toolbar.is_default());
}

#[test]
fn steps_in_a_row_are_folded_into_one_line() {
    let step = |id: u32, tool: &str, text: &str| {
        format!(r#"{{"id":{id},"kind":"tool","tool":"{tool}","text":"{text}","result":"r"}}"#)
    };
    let items = [
        MESSAGE.to_string(),
        step(2, "Read", "a.kt"),
        step(3, "Read", "b.kt"),
        step(4, "Bash", "ls"),
        r#"{"id":5,"kind":"assistant","text":"done"}"#.to_string(),
        step(6, "Read", "c.kt"),
    ];
    let chats = chat("a", &items.join(","));
    let mut window = Window::open("ui-steps", true, true, Some(&chats));
    window.step();
    window.click(Role::ListItem, "a");
    assert!(!window.has(Role::DisclosureTriangle, "Чтение a.kt"));
    // One alone stays as it is.
    assert!(window.has(Role::DisclosureTriangle, "Чтение c.kt"));
    window.click(Role::DisclosureTriangle, "3 шага");
    for step in ["Чтение a.kt", "Чтение b.kt", "Команда ls"] {
        assert!(window.has(Role::DisclosureTriangle, step), "{step}");
    }
    window.click(Role::DisclosureTriangle, "3 шага");
    assert!(!window.has(Role::DisclosureTriangle, "Команда ls"));
}

#[test]
fn a_new_chat_suggests_how_to_begin() {
    let mut window = Window::open("ui-begin", true, true, Some(&chat("a", "")));
    window.wait("chat program", |m| m.chats.is_configured());
    window.click(Role::ListItem, "a");
    window.click(Role::Button, "Написать тесты");
    // The text is only put into the box, and the user goes on from its end.
    window.harness.event(Event::Text("Cart".into()));
    window.step();
    let draft = window.model().chats.runtime("a").unwrap().draft.clone();
    assert_eq!(draft, "Напиши тесты для Cart");
    assert!(window.model().chats.get("a").unwrap().items.is_empty());
}

#[test]
fn a_message_is_written_once_more() {
    let mut window = Window::open("ui-again", true, true, Some(&chat("a", MESSAGE)));
    window.wait("chat program", |m| m.chats.is_configured());
    window.click(Role::ListItem, "a");
    let message = window.harness.get_all_by_value("hello").next().unwrap();
    message.hover();
    window.step();
    window.click(Role::Button, "Написать ещё раз");
    let draft = window.model().chats.runtime("a").unwrap().draft.clone();
    assert_eq!(draft, "hello");
}

#[test]
fn chats_are_searched_by_what_was_said() {
    let said = |id: &str, text: &str| {
        let item = format!(r#"{{"id":1,"kind":"assistant","text":"{text}"}}"#);
        chat(id, &item)
    };
    let few = [said("a", "Скидка в корзине"), said("b", "Профиль")];
    let mut window = Window::open("ui-few", true, true, Some(&few.join(",")));
    window.step();
    assert!(!window.has(Role::TextInput, "Найти в чатах"));

    let more = ["c", "d", "e"].map(|id| said(id, "скидка"));
    let chats = [few.join(","), more.join(",")].join(",");
    let mut window = Window::open("ui-find", true, true, Some(&chats));
    window.step();
    let field = |window: &mut Window, text: &str| {
        let field = window
            .harness
            .get_by_role_and_label(Role::TextInput, "Найти в чатах");
        field.focus();
        window.step();
        window
            .harness
            .key_press_modifiers(Modifiers::COMMAND, Key::A);
        window.harness.event(Event::Text(text.into()));
        window.step();
    };
    // Words in any order, whatever their case.
    field(&mut window, "корзине СКИДКА");
    assert!(window.has(Role::ListItem, "a"));
    assert!(!window.has(Role::ListItem, "b") && !window.has(Role::ListItem, "c"));
    field(&mut window, "нет такого");
    assert!(!window.has(Role::ListItem, "a"));
}

#[test]
fn the_chat_shows_what_is_left_of_the_plan() {
    let mut window = Window::open("ui-limits", true, true, Some(&chat("a", MESSAGE)));
    window.wait("chat program", |m| m.chats.is_configured());
    window.click(Role::ListItem, "a");
    assert!(window.has(Role::Button, "Лимиты"));
    let now = crate::text::time::now_ms() / 1000;
    let mut show = |answer: serde_json::Value| {
        let limits = crate::text::limits::Limits::read(&answer);
        window.model().chats.limits = Some((limits, now));
        window.step();
    };
    show(serde_json::json!({"rate_limits": {
        "five_hour": {"utilization": 42, "resets_at": null},
        "seven_day": {"utilization": 100, "resets_at": "2020-01-01T00:00:00Z"},
    }}));
    window.click(Role::Button, "Использовано 42 %");
    window.step();
    assert!(window.has(Role::ProgressIndicator, "5 часов: использовано 42 %"));
    // It has started anew long ago.
    assert!(window.has(Role::ProgressIndicator, "Неделя: использовано 0 %"));
}

#[test]
fn the_chat_shows_what_it_has_used() {
    let used = r#""usage":{"all":{"input_tokens":200,"output_tokens":45000},"agents":0},"items":"#;
    let chats = chat("a", MESSAGE).replacen(r#""items":"#, used, 1);
    let mut window = Window::open("ui-usage", true, true, Some(&chats));
    window.click(Role::ListItem, "a");
    assert!(window.has(Role::Label, "Весь чат: 45 тыс. токенов"));
}

#[test]
fn tabs_are_dragged_along_the_strip() {
    let mut window = Window::open("ui-tab-drag", true, true, Some(&chat("a", MESSAGE)));
    window.step();
    for row in ["shop.kt", "gradlew"] {
        let file = window.harness.get_by_role_and_label(Role::TreeItem, row);
        file.click();
        file.click();
        window.step();
    }
    window.click(Role::ListItem, "a");
    let names = |window: &mut Window| -> Vec<String> {
        let tabs = window.model().open_tabs();
        let name = |tab: &Tab| match tab {
            Tab::File(path) => path.rsplit(['/', '\\']).next().unwrap().to_string(),
            Tab::Chat(id) => id.clone(),
            other => format!("{other:?}"),
        };
        tabs.iter().map(name).collect()
    };
    let rect = |window: &Window, label: &str| {
        let tab = window.harness.get_by_role_and_label(Role::Tab, label);
        tab.rect()
    };
    assert_eq!(names(&mut window), ["shop.kt", "gradlew", "a"]);

    // A chat may stand before the files. The dragged tab is the selected one.
    let (chat, shop) = (rect(&window, "a").center(), rect(&window, "shop.kt"));
    window.click(Role::Tab, "gradlew");
    window.drag(chat, shop.left_center() + vec2(2.0, 0.0));
    assert_eq!(names(&mut window), ["a", "shop.kt", "gradlew"]);
    assert!(window.model().viewer.active == Tab::Chat("a".into()));
    assert!(rect(&window, "a").left() < rect(&window, "shop.kt").left());

    // Moved a little, it stays where it was.
    let from = rect(&window, "shop.kt").center();
    window.drag(from, from + vec2(12.0, 0.0));
    assert_eq!(names(&mut window), ["a", "shop.kt", "gradlew"]);

    // Escape cancels.
    let end = rect(&window, "gradlew").right_center();
    window.harness.drag_at(from);
    window.harness.step();
    window.harness.hover_at(end);
    window.harness.step();
    window.harness.key_press(Key::Escape);
    window.harness.step();
    window.harness.drop_at(end);
    window.step();
    assert_eq!(names(&mut window), ["a", "shop.kt", "gradlew"]);
    window.drag(from, end);
    assert_eq!(names(&mut window), ["a", "gradlew", "shop.kt"]);

    // The next one in the strip is selected after closing, whatever it is.
    window.click(Role::Tab, "a");
    window.click(Role::Button, "Закрыть a");
    assert!(matches!(&window.model().viewer.active, Tab::File(path) if path.ends_with("gradlew")));
    assert_eq!(names(&mut window), ["gradlew", "shop.kt"]);
}

#[test]
fn connections_of_other_applications_are_kept_out() {
    use crate::backend::network::proxy::Event as Seen;
    let mut window = Window::open("ui-foreign", true, true, None);
    window.model().open_network();
    let mut last = 0;
    let mut add = |window: &mut Window, method: &str, scheme: &'static str, host: &str| {
        last += 1;
        let started = Seen::Started {
            id: last,
            at: Instant::now(),
            method: method.into(),
            scheme,
            host: host.into(),
            path: if method == "GET" { "/a" } else { "" }.into(),
            headers: Vec::new(),
        };
        window.model().network.receive(0, started);
        window.step();
    };
    let hidden = |window: &Window| {
        let text = |count| format!("Скрыто чужих соединений: {count}");
        (0..9).find(|count| window.has(Role::Label, &text(*count)))
    };
    // Nothing has been read yet: this may be the application itself.
    add(&mut window, "CONNECT", "https", "api.shop.com");
    assert_eq!(hidden(&window), None);
    add(&mut window, "CONNECT", "https", "api.samsungcloud.com");
    assert_eq!(hidden(&window), Some(1));
    // Now it is known to trust us, and whatever stays closed belongs to others.
    add(&mut window, "CONNECT", "https", "chat.example.com");
    assert_eq!(hidden(&window), Some(1));
    add(&mut window, "GET", "https", "api.shop.com");
    assert_eq!(hidden(&window), Some(2));
    // Unencrypted requests are the application's, unless the server is the system's.
    add(&mut window, "GET", "http", "10.0.2.2:8080");
    assert_eq!(hidden(&window), Some(2));
    add(&mut window, "GET", "http", "connectivitycheck.gstatic.com");
    assert_eq!(hidden(&window), Some(3));

    window.click(Role::Button, "Показать");
    assert_eq!(hidden(&window), None);
    assert_eq!(window.model().setting("networkShowForeign"), Some(true));
    window.click(Role::Button, "Показывать чужие соединения");
    assert_eq!(hidden(&window), Some(3));
}

#[test]
fn a_long_list_of_models_scrolls() {
    let mut window = Window::open("ui-models", true, true, Some(&chat("a", MESSAGE)));
    let models: Vec<_> = (0..14)
        .map(|n| serde_json::json!({"id": format!("m{n}"), "label": format!("Model {n}"), "hint": "x"}))
        .collect();
    window.model().save_setting("chatKnownModels", &models);
    window.model().restore_chat_settings();
    window.model().open_chat("a");
    window.model().set_chat_model("a", Some("m13".into()));
    window.step();
    window.click(Role::Button, "Model 13");
    window.step();
    let rect = |window: &Window, role, label: &str| {
        let node = window.harness.get_by_role_and_label(role, label);
        node.rect()
    };
    // The chosen one is in view, right above the effort, though it is the last.
    let title = rect(&window, Role::Label, "Выбор модели");
    let effort = rect(&window, Role::RadioButton, "Medium");
    let chosen = rect(&window, Role::MenuItem, "Model 13");
    assert!(effort.top() - title.bottom() < 340.0);
    assert!(title.bottom() < chosen.top() && chosen.bottom() < effort.top());
}

#[test]
fn the_log_leads_to_the_code_and_to_the_chat() {
    let mut window = Window::open("ui-logcat", true, true, Some(&chat("a", MESSAGE)));
    window.click(Role::Button, "Logcat");
    assert!(window.has(Role::Tab, "Logcat"));
    window.wait("files", |m| !m.chats.files.is_empty());
    let lines = [
        ("D Cart", "opened"),
        ("E AndroidRuntime", "FATAL EXCEPTION: main"),
        ("E AndroidRuntime", "Process: com.shop, PID: 1"),
        ("E AndroidRuntime", "java.lang.IllegalStateException: empty"),
        ("E AndroidRuntime", "    at com.shop.Shop.run(shop.kt:1)"),
    ];
    let lines = lines.map(|(tag, text)| {
        let raw = format!("12-25 10:14:00.123  1  1 {tag}: {text}");
        crate::text::logcat::parse(&raw).unwrap()
    });
    window.model().log_lines(lines.to_vec());
    window.step();
    assert!(window.has(Role::Document, "Лог"));
    assert!(window.has(Role::Alert, "com.shop упало в 10:14:00"));

    window.click(Role::Button, "shop.kt:1");
    window.wait("file", |m| m.viewer.active_file().is_some());
    window.click(Role::Tab, "Logcat");

    // The place in the trace is a link of its own.
    let list = window
        .harness
        .get_by_role_and_label(Role::Document, "Лог")
        .rect();
    let trace = "    at com.shop.Shop.run(".len() as f32;
    let x = list.left() + crate::ui::logcat::PROCESS + 10.0 + (37.0 + trace + 3.0) * 7.2;
    let at = eframe::egui::pos2(x, list.top() + 4.5 * 18.0);
    window.harness.hover_at(at);
    window.step();
    window.harness.drag_at(at);
    window.harness.drop_at(at);
    window.step();
    assert!(window.model().viewer.active_file().is_some());
    window.click(Role::Tab, "Logcat");

    window.click(Role::Button, "Verbose");
    window.click(Role::MenuItem, "Error");
    assert!(window.has(Role::Button, "Error"));
    assert_eq!(window.model().logcat.rows.len(), 4);

    window.click(Role::Button, "Спросить в чате");
    let Tab::Chat(id) = window.model().viewer.active.clone() else {
        panic!("no chat");
    };
    let draft = &window.model().chats.runtime(&id).unwrap().draft;
    assert!(draft.starts_with("Приложение упало."));
    assert!(
        draft.contains("IllegalStateException: empty\n    at com.shop.Shop.run(shop.kt:1)\n```")
    );
    // It is for the user to send it.
    assert!(!window.model().chats.is_running(&id));

    window.click(Role::Tab, "Logcat");
    window.click(Role::Button, "Скрыть сообщение о падении");
    assert!(!window.has(Role::Alert, "com.shop упало в 10:14:00"));
    window.click(Role::Button, "Закрыть Logcat");
    assert!(!window.has(Role::Tab, "Logcat"));
}

#[test]
fn a_crash_stays_in_place_while_the_log_goes_on() {
    let mut window = Window::open("ui-logcat-place", true, true, None);
    window.click(Role::Button, "Logcat");
    window.wait("files", |m| !m.chats.files.is_empty());
    let line = |number: usize, tag: &str, text: &str| {
        let raw = format!("12-25 10:14:00.{number:06}  1  1 {tag}: {text}");
        crate::text::logcat::parse(&raw).unwrap()
    };
    let noise = |range: std::ops::Range<usize>| -> Vec<_> {
        // Every one of another moment, or they would be parts of one message.
        range
            .map(|n| line(n, ["D A", "D B"][n % 2], "text"))
            .collect()
    };
    let mut lines = noise(0..30_000);
    for text in [
        "FATAL EXCEPTION: main",
        "Process: com.shop, PID: 1",
        "    at com.shop.Shop.run(shop.kt:1)",
    ] {
        lines.push(line(30_000, "E AndroidRuntime", text));
    }
    lines.extend(noise(30_001..50_000));
    window.model().log_lines(lines);
    window.step();
    window.click(Role::Button, "Показать");
    // Three hundred old lines give way to new ones.
    window.model().log_lines(noise(50_000..50_300));
    window.step();
    assert_eq!(window.model().logcat.dropped, 300);

    let list = window
        .harness
        .get_by_role_and_label(Role::Document, "Лог")
        .rect();
    let head = list.top() + (30_000.0 - 300.0) * 18.0;
    let trace = "    at com.shop.Shop.run(".len() as f32;
    let left = list.left() + crate::ui::logcat::PROCESS + 10.0;
    let at = eframe::egui::pos2(left + (37.0 + trace + 3.0) * 7.2, head + 2.5 * 18.0);
    // Otherwise it is out of view, and the click goes nowhere.
    window.harness.hover_at(at);
    window.step();
    window.harness.drag_at(at);
    window.harness.drop_at(at);
    window.step();
    assert!(window.model().viewer.active_file().is_some());
}

#[test]
fn the_bar_at_the_top_fits_the_window() {
    bar_fits("ui-toolbar-fit", Lang::Russian);
}

#[test]
fn the_bar_at_the_top_fits_the_window_in_english() {
    bar_fits("ui-toolbar-fit-en", Lang::English);
}

fn bar_fits(name: &str, language: Lang) {
    let mut window = Window::open(name, true, true, None);
    window.model().set_language(Some(language));
    let width = |window: &Window, label: &str| {
        let button = window.harness.get_by_role_and_label(Role::Button, label);
        button.rect().width()
    };
    window.harness.set_size(vec2(2000.0, 800.0));
    window.step();
    let full = [tr!("Экраны", "Screens"), tr!("Чат", "Chat")].map(|label| width(&window, label));
    let mut compact = 0;
    for size in [1280.0, 1200.0, 1100.0, 1000.0, 900.0, 800.0, 2000.0] {
        window.harness.set_size(vec2(size, 800.0));
        window.step();
        let last = window
            .harness
            .get_by_role_and_label(
                Role::Button,
                tr!("Настроить панель", "Customize the toolbar"),
            )
            .rect();
        assert!(last.right() <= size, "{size}: {last}");
        compact += usize::from(width(&window, tr!("Экраны", "Screens")) < full[0]);
    }
    // All the text is back where there is room again.
    assert_eq!(
        [tr!("Экраны", "Screens"), tr!("Чат", "Chat")].map(|label| width(&window, label)),
        full
    );
    assert!(compact > 0);

    // The narrowest window with the most in the bar: long names, every dot, a finished task.
    let info = window.model().project.info.as_mut().unwrap();
    info.has_gradlew = true;
    info.name = "A project with a very long name indeed".into();
    let model = window.model();
    model.tasks.target.module = ":application".into();
    model.tasks.target.flavor = "production".into();
    model.network.state = crate::model::network::State::On;
    model.screens.state = crate::model::screens::State::On;
    let crash = "12-25 10:14:00.123  1  1 E AndroidRuntime: FATAL EXCEPTION: main";
    model.log_lines(vec![crate::text::logcat::parse(crash).unwrap()]);
    model.logcat.scope = crate::model::logcat::Scope::All;
    model.logcat.state = crate::model::logcat::State::On;
    model.tasks.last = Some(crate::model::tasks::FinishedTask {
        kind: crate::model::tasks::TaskKind::Build,
        outcome: crate::model::tasks::Outcome::Success,
        duration_ms: 754_000,
    });
    for size in [1280.0, 1000.0, theme::MIN_WINDOW_SIZE.x] {
        window.harness.set_size(vec2(size, 800.0));
        window.step();
        for (role, label) in [
            (
                Role::Button,
                tr!("Настроить панель", "Customize the toolbar"),
            ),
            (Role::Status, tr!("Build: успешно", "Build: succeeded")),
        ] {
            let rect = window.harness.get_by_role_and_label(role, label).rect();
            assert!(rect.right() <= size, "{size} {label}: {rect}");
        }
    }
    // What has gone from the bar is in the menu.
    assert!(!window.has(Role::Button, "Clean"));
    window.click(Role::Button, tr!("Выбрать действие", "Choose an action"));
    assert!(window.has(Role::MenuItem, "Clean"));
    assert!(window.has(Role::MenuItem, "Stop Gradle"));
}

#[test]
fn agents_and_background_commands_are_seen() {
    use serde_json::json;
    let mut window = Window::open("ui-tasks", true, true, Some(&chat("a", MESSAGE)));
    window.wait("chat program", |m| m.chats.is_configured());
    window.model().open_chat("a");
    let tell = |window: &mut Window, line: serde_json::Value| {
        window.model().ask_for_test("a", &line.to_string());
    };
    let message = |kind: &str, parent: Option<&str>, block: serde_json::Value| json!({"type": kind, "parent_tool_use_id": parent, "message": {"content": [block]}});
    let call = |id: &str, name: &str, input: serde_json::Value| json!({"type": "tool_use", "id": id, "name": name, "input": input});
    let task = |id: &str, call: &str, kind: &str, title: &str| {
        json!({"type": "system", "subtype": "task_started", "task_id": id, "tool_use_id": call,
            "task_type": kind, "description": title, "is_backgrounded": true})
    };
    let ended = |id: &str, status: &str, summary: &str, output: &str| {
        json!({"type": "system", "subtype": "task_notification", "task_id": id,
            "status": status, "summary": summary, "output_file": output, "duration_ms": 9000})
    };
    let agent = call(
        "t1",
        "Agent",
        json!({"description": "Check the cart", "subagent_type": "reviewer"}),
    );
    let command = call("t2", "Bash", json!({"command": "gradle test"}));
    tell(&mut window, message("assistant", None, agent));
    tell(
        &mut window,
        task("a1", "t1", "local_agent", "Check the cart"),
    );
    tell(&mut window, message("assistant", None, command));
    tell(&mut window, task("b1", "t2", "local_bash", "Run tests"));
    for id in ["t1", "t2"] {
        let block = json!({"type": "tool_result", "tool_use_id": id, "content": "internal"});
        let mut line = message("user", None, block);
        line["tool_use_result"] = json!({"status": "async_launched"});
        tell(&mut window, line);
    }
    tell(
        &mut window,
        json!({"type": "result", "num_turns": 1, "result": "ok"}),
    );
    window.step();
    // The answer is over, but the work is not.
    assert!(!window.model().chats.is_running("a") && window.model().chats.is_busy("a"));
    let read = call("t3", "Read", json!({"file_path": "Cart.kt"}));
    tell(&mut window, message("assistant", Some("t1"), read));
    let block = json!({"type": "tool_result", "tool_use_id": "t3", "content": "1 fun a()"});
    tell(&mut window, message("user", Some("t1"), block));
    window.step();
    window.click(Role::Button, "Работают: 1 агент, 1 команда");
    assert!(window.has(Role::ListItem, "Check the cart"));
    assert!(window.has(Role::ListItem, "Run tests"));
    window.harness.key_press(Key::Escape);
    window.step();

    // The steps are in the call, and the report after them.
    window.click(Role::DisclosureTriangle, "Агент · reviewer Check the cart");
    assert!(window.has(Role::ListItem, "Чтение Cart.kt"));
    let report = json!({"type": "text", "text": "All is well in the cart"});
    tell(&mut window, message("assistant", Some("t1"), report));
    tell(&mut window, ended("a1", "completed", "All is", ""));
    window.step();
    assert!(window.has(Role::Button, "Работают: 1 команда"));
    let agent = window.model().chats.call("a", "t1").unwrap();
    assert_eq!(agent.result.as_deref(), Some("All is well in the cart"));
    assert_eq!(agent.steps.len(), 1);
    assert_eq!(agent.duration_ms, Some(9000));

    // The end of the output of a command is read from its file.
    let output = window.files.dir.join("output");
    std::fs::write(&output, "BUILD SUCCESSFUL\n").unwrap();
    let output = output.to_string_lossy().into_owned();
    tell(
        &mut window,
        ended("b1", "completed", "exit code 0", &output),
    );
    let result = |m: &Model| m.chats.call("a", "t2").unwrap().result.clone().unwrap();
    window.wait("output", |m| result(m).starts_with("BUILD SUCCESSFUL"));
    assert!(result(window.model()).ends_with("Завершено за 9.0 с"));
    assert!(!window.model().chats.is_busy("a"));

    // What ends with the program is not shown as if it was still at work.
    let again = call("t4", "Bash", json!({"command": "sleep 100"}));
    tell(&mut window, message("assistant", None, again));
    tell(&mut window, task("b2", "t4", "local_bash", "Wait"));
    window.model().close_session_now("a");
    window.step();
    assert!(!window.model().chats.is_busy("a"));
    let stopped = window.model().chats.call("a", "t4").unwrap();
    assert_eq!(stopped.result.as_deref(), Some("Остановлено"));
}

/// What is drawn in Russian letters.
/// One test that has passed, one that has not and one that was not run.
fn some_tests(model: &mut Model) {
    use crate::text::test_run::Event;
    model.open_tests();
    let tests = &mut model.unit_tests;
    for (class, name, result) in [
        ("GoodTest", "adds", "SUCCESS"),
        ("CartTest", "total", "FAILURE"),
        ("CartTest", "later", "SKIPPED"),
    ] {
        let line = serde_json::json!({
            "event": "finished", "result": result, "ms": 1200, "task": ":app:testDebugUnitTest",
            "class": format!("shop.{class}"), "name": name, "title": name,
            "trace": if result == "FAILURE" {
                "java.lang.AssertionError: expected:<3> but was:<4>\n\
                 \tat org.junit.Assert.fail(Assert.java:89)\n\
                 \tat shop.CartTest.total(shop.kt:1)"
            } else { "" },
        });
        tests.run.read(Event::parse(&line.to_string()).unwrap());
    }
    tests.ended = Some((crate::model::tasks::Outcome::Failed, 5000));
    tests.selected = Some((1, 0));
    tests.broken = vec![":core:compileDebugKotlin".into()];
}

#[test]
fn tests_are_listed_and_lead_to_the_code() {
    let mut window = Window::open("ui-tests", true, true, None);
    window.wait("files", |m| {
        m.chats.is_configured() || !m.tree.rows.is_empty()
    });
    window.click(Role::Button, "Тесты");
    assert!(window.has(Role::MenuItem, "Тесты всего проекта"));
    assert!(!window.has(Role::MenuItem, "Только упавшие (1)"));
    window.click(Role::MenuItem, "Показать результаты");
    assert!(window.has(Role::Button, "Запустить тесты"));

    some_tests(window.model());
    window.model().load_chat_files();
    window.wait("files", |m| !m.chats.files.is_empty());
    assert!(window.has(
        Role::ProgressIndicator,
        "Тесты: весь проект — есть ошибки 1/3"
    ));
    let row = |window: &Window, label: &str| {
        let row = window.harness.get_by_role_and_label(Role::TreeItem, label);
        row.rect().top()
    };
    let alert = "Протестировано не всё, не удалось собрать: :core:compileDebugKotlin";
    assert!(window.has(Role::Alert, alert));
    // Those that failed are above, though they ran later.
    assert!(row(&window, "total, не прошёл") < row(&window, "adds, прошёл"));

    window.click(Role::Button, "Прошли");
    assert!(!window.has(Role::TreeItem, "total, не прошёл"));
    window.click(Role::Button, "Все");
    window.click(Role::TreeItem, "CartTest");
    assert!(!window.has(Role::TreeItem, "total, не прошёл"));
    window.click(Role::TreeItem, "CartTest");
    window.click(Role::TreeItem, "adds, прошёл");
    assert_eq!(window.model().unit_tests.selected, Some((0, 0)));
    window.click(Role::TreeItem, "total, не прошёл");

    window.click(Role::Button, "Спросить в чате");
    let Tab::Chat(id) = window.model().viewer.active.clone() else {
        panic!("a chat has to be open");
    };
    let draft = window.model().chats.runtime(&id).unwrap().draft.clone();
    assert!(draft.contains("shop.CartTest > total\njava.lang.AssertionError"));
    window.model().open_tests();
    window.step();
    window.click(Role::Button, "shop.kt:1");
    assert!(matches!(&window.model().viewer.active, Tab::File(path) if path.ends_with("shop.kt")));
}

#[test]
fn any_gradle_task_is_typed_and_kept() {
    let mut window = Window::open("ui-gradle", true, true, None);
    window.click(Role::Button, "Задача Gradle");
    // For a start there is something to choose from.
    assert!(window.has(Role::MenuItem, ":app:lintDebug"));
    window.harness.event(Event::Text("lint --info".into()));
    window.step();
    assert_eq!(window.model().gradle_tasks.draft, "lint --info");
    window.click(Role::Button, "Добавить в избранное");
    assert!(window.has(Role::MenuItem, "lint --info"));
    assert!(!window.has(Role::MenuItem, ":app:lintDebug"));
    window.click(Role::MenuItem, "lint --info");
    assert_eq!(window.model().tasks.command, "lint --info");
    assert!(window.model().viewer.active == Tab::Build);
    window.wait("the end", |m| m.tasks.running.is_none());

    window.click(Role::Button, "Задача Gradle");
    window.click(Role::Button, "Убрать из избранного: lint --info");
    assert_eq!(window.model().gradle_tasks.commands.recent, ["lint --info"]);
    assert!(window.model().gradle_tasks.commands.favorites.is_empty());
}

fn some_package(path: &str) -> Package {
    Package {
        path: path.into(),
        name: format!("Android SDK {path}"),
        revision: "2.0.0".into(),
        license: "own".into(),
        // Refused before anything is sent: only https is allowed.
        archive: Archive {
            url: "http://localhost/x.zip".into(),
            size: 70_000_000,
            sum: String::new(),
        },
        record: String::new(),
    }
}

/// Opens a page of the settings with lists that did not come from the network.
fn some_downloads(model: &mut Model, page: Page) {
    let mut packages = vec![some_package("platform-tools")];
    packages.extend(
        (30..38)
            .rev()
            .map(|n| some_package(&format!("platforms;android-{n}"))),
    );
    packages.push(some_package("ndk;1.0"));
    let license = License {
        text: "Terms and conditions".into(),
        hash: "ab".into(),
    };
    model.downloads.sdk = List::Ready(Catalog {
        packages,
        licenses: [("own".into(), license)].into(),
    });
    let jdk = |major: u64| Jdk {
        major,
        version: format!("{major}.0.1+2"),
        archive: some_package("x").archive,
    };
    model.downloads.java = List::Ready([25, 21, 17].map(jdk).into());
    model.downloads.local = Some(vec![Local {
        home: "/jdks/temurin-21".into(),
        version: "21.0.1".into(),
    }]);
    let versions = (0..20).rev().map(|n| format!("9.{n}.0"));
    model.downloads.gradle = List::Ready(versions.clone().collect());
    model.downloads.plugin = List::Ready(versions.collect());
    if !model.settings_window.open {
        model.open_settings();
    }
    model.show_downloads(page);
}

#[test]
fn parts_of_the_sdk_are_downloaded_from_the_settings() {
    let mut window = Window::open("ui-sdk-list", true, true, None);
    let root = window.files.dir.join("sdk");
    let installed = root.join("platforms").join("android-37");
    std::fs::create_dir_all(&installed).unwrap();
    std::fs::write(installed.join("source.properties"), "Pkg.Revision=1").unwrap();
    some_downloads(window.model(), Page::Paths);
    let path = root.to_string_lossy().into_owned();
    window.model().settings_window.draft = Paths::from([(Place::Sdk, path)]);
    window.wait("paths", |m| {
        let window = &m.settings_window;
        !window.checking && !window.statuses.is_empty()
    });
    window.click(Role::Button, "Список для скачивания: Android SDK");
    let looked = move |m: &Model| {
        let installed = m.downloads.installed.as_ref();
        installed.is_some_and(|i| i.root == root && !i.revisions.is_empty())
    };
    window.wait("the disk", looked);
    assert!(window.has(Role::Button, "Обновить: platforms;android-37"));
    assert!(window.has(Role::Button, "Скачать: platforms;android-36"));
    // Old ones are not in the way.
    assert!(!window.has(Role::Button, "Скачать: platforms;android-30"));
    window.click(Role::Button, "Показать все (8)");
    assert!(window.has(Role::Button, "Скачать: platforms;android-30"));

    window.click(Role::Button, "Скачать: platforms;android-36");
    assert!(window.has(Role::Label, "Terms and conditions"));
    window.click(Role::Button, "Не принимаю");
    assert!(window.model().downloads.running.is_empty());
    window.click(Role::Button, "Скачать: platforms;android-36");
    window
        .harness
        .get_by_role_and_label(Role::Button, "Принимаю, скачать")
        .click();
    window.wait("the failure", |m| {
        m.downloads.consent.is_none() && m.downloads.running.is_empty()
    });
    // What was typed is still there.
    window.click(Role::Tab, "Основные");
    assert!(window.model().settings_window.changed());
}

#[test]
fn versions_of_the_project_are_chosen_in_the_settings() {
    let mut window = Window::open("ui-versions", true, true, None);
    let project = PathBuf::from(window.model().project.path().unwrap());
    let wrapper = project.join("gradle").join("wrapper");
    std::fs::create_dir_all(&wrapper).unwrap();
    let wrapper = wrapper.join("gradle-wrapper.properties");
    std::fs::write(&wrapper, "distributionUrl=x/gradle-9.1.0-bin.zip").unwrap();
    let script = project.join("build.gradle");
    std::fs::write(&script, "id 'com.android.library' version '9.1.0'").unwrap();

    some_downloads(window.model(), Page::Java);
    window.step();
    window.click(Role::Button, "Выбрать: /jdks/temurin-21");
    let draft = &window.model().settings_window.draft;
    assert_eq!(draft[&Place::Java], "/jdks/temurin-21");

    window.click(Role::Tab, "Gradle");
    window.wait("versions", |m| m.project_versions().is_some());
    let needed = "Плагину Android 9.1.0 нужен Gradle 9.3.1 или новее.";
    assert!(window.has(Role::Label, needed));
    let version = |m: &Model| Some(m.project_versions()?.gradle.as_ref()?.version.clone());
    window.click(Role::Button, "Применить: 9.18.0");
    window.wait("gradle", move |m| version(m).as_deref() == Some("9.18.0"));
    assert!(
        std::fs::read_to_string(&wrapper)
            .unwrap()
            .contains("9.18.0")
    );

    window.click(Role::Tab, "Плагин Android");
    window.click(Role::Button, "Применить: 9.17.0");
    window.wait("the plugin", |m| {
        m.project_versions()
            .is_some_and(|v| v.plugin.as_deref() == Some("9.17.0"))
    });
    assert!(std::fs::read_to_string(&script).unwrap().contains("9.17.0"));
}

fn russian_texts(window: &Window) -> Vec<String> {
    fn collect(shape: &Shape, found: &mut Vec<String>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, found)),
            Shape::Text(text) => found.push(text.galley.text().to_string()),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for shape in &window.harness.output().shapes {
        collect(&shape.shape, &mut found);
    }
    assert!(!found.is_empty());
    found.retain(|text| text.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c)));
    found
}

#[test]
fn the_language_is_changed_in_the_settings() {
    let mut window = Window::open("ui-language", true, true, Some(&chat("a", MESSAGE)));
    window.click(Role::Button, "Настройки");
    let checked = |m: &Model| {
        let window = &m.settings_window;
        window.open && !window.checking && !window.statuses.is_empty()
    };
    window.wait("paths", checked);
    window.click(Role::Button, "English");
    window.wait("paths", checked);
    assert_eq!(window.model().setting("language"), Some(Lang::English));
    // In tests the language belongs to a thread, and these come from another one.
    window.model().settings_window.statuses.clear();
    window.step();
    // The language is named in itself.
    assert_eq!(russian_texts(&window), ["Русский"]);
    window.click(Role::Button, "Close");
    assert!(window.has(Role::Heading, "Project"));

    // Every tab and window there is.
    type Open = fn(&mut Model);
    let steps: [(&str, Open); 19] = [
        ("start", |_| {}),
        ("build", |m| m.viewer.show_build()),
        ("no tests", Model::open_tests),
        ("tests", some_tests),
        ("network", Model::open_network),
        ("logcat", Model::open_logcat),
        ("screens", Model::open_screens),
        ("performance", some_performance),
        ("mirror", |m| m.viewer.active = Tab::Mirror),
        ("history", Model::open_history),
        ("chat", |m| m.open_chat("a")),
        ("search", Model::open_search),
        ("wireless", Model::open_wireless),
        ("sdk list", |m| some_downloads(m, Page::Sdk)),
        ("license", |m| {
            let package = some_package("ndk;1.0");
            m.downloads.consent = Some(package);
        }),
        ("java list", |m| some_downloads(m, Page::Java)),
        ("gradle list", |m| some_downloads(m, Page::Gradle)),
        ("plugin list", |m| some_downloads(m, Page::Plugin)),
        ("narrow", |_| {}),
    ];
    for (name, open) in steps {
        open(window.model());
        if name == "narrow" {
            window.harness.set_size(theme::MIN_WINDOW_SIZE);
        }
        window.step();
        // In the settings the language is named in itself.
        let mut found = russian_texts(&window);
        found.retain(|text| text != "Русский");
        assert_eq!(found, [""; 0], "{name}");
    }
    window.model().close_settings();
    window.model().close_wireless();
    window.model().close_search();
    window.harness.set_size(theme::WINDOW_SIZE);
    window.step();

    // Menus.
    for menu in [
        "Device to run on",
        "Customize the toolbar",
        "Permissions",
        "Choose an action",
        "Tests",
        "Gradle task",
    ] {
        if window.has(Role::Button, menu) {
            window.click(Role::Button, menu);
            assert_eq!(russian_texts(&window), [""; 0], "{menu}");
            window.harness.key_press(Key::Escape);
            window.step();
        }
    }

    window.model().set_language(Some(Lang::Russian));
    window.step();
    assert!(window.has(Role::Heading, "Проект"));
}

/// Two minutes of an application that scrolls now and then.
fn some_performance(model: &mut Model) {
    use crate::backend::performance::Event;
    use crate::text::performance::{Battery, Memory, Sample};

    model.open_performance();
    model.performance_event(Event::App(Some("com.shop.debug".into())));
    for second in 0..120_u32 {
        let wave = (second as f32 / 6.0).sin().max(0.0);
        let megabytes = |count: u32| u64::from(count) << 20;
        let memory = second.is_multiple_of(4).then(|| Memory {
            java: megabytes(40 + second / 4),
            native: megabytes(60),
            graphics: megabytes(50 + (wave * 20.0) as u32),
            other: megabytes(45),
        });
        model.performance_event(Event::Sample {
            sample: Sample {
                time: f64::from(second) + 1000.0,
                cpu: Some(2.0 + wave * 18.0),
                frames: Some(wave * 118.0),
                late: Some(wave * 9.0),
                memory,
            },
            battery: Some(Battery {
                percent: 89,
                temperature: 31.5,
                charging: true,
            }),
        });
    }
}

#[test]
fn performance_is_measured() {
    let mut window = Window::open("ui-performance", true, true, None);
    window.click(Role::Button, "Производительность");
    assert!(window.has(Role::Tab, "Производительность"));
    assert!(!window.has(Role::Image, "Память: 215.0 МБ"));
    some_performance(window.model());
    window.step();
    let memory = window
        .harness
        .get_by_role_and_label(Role::Image, "Память: 233.0 МБ")
        .rect();
    // All graphs follow the pointer: the first second is at the left end.
    let right = window.harness.ctx.content_rect().right();
    let panel = memory.right() + 46.0..right - 14.0;
    window
        .harness
        .hover_at(pos2(panel.start + 1.0, memory.center().y));
    window.step();
    assert!(window.has(Role::Image, "Память: 195.0 МБ"));
    assert!(window.has(Role::Image, "Процессор: 2.0 %"));
    window.click(Role::Button, "Закрыть Производительность");
    assert!(!window.has(Role::Tab, "Производительность"));
    assert!(window.model().performance.samples.is_empty());
}
