//! Clicks through the real interface, without a window.

use std::time::{Duration, Instant};

use eframe::egui::{Key, Modifiers, OutputCommand, Role, UiBuilder, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use super::App;
use super::theme;
use crate::model::Model;
use crate::model::testing::TestModel;
use crate::model::viewer::Tab;

struct Window {
    harness: Harness<'static, App>,
    files: TestModel,
}

impl Window {
    /// Opens the window on a project with `chats` (JSON), or without a project.
    fn open(name: &str, project: bool, trusted: bool, chats: Option<&str>) -> Self {
        let files = TestModel::new(name);
        let path = files.project("shop");
        if let Some(chats) = chats {
            files.stored("chats.json", &format!("{{{path:?}: [{chats}]}}"));
        }
        // Nothing is run by these tests, but the program has to exist.
        let command = std::env::current_exe().unwrap();
        files.stored(
            "settings.json",
            &format!("{{\"chatCommand\": {command:?}}}"),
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
    assert!(!window.has(Role::DisclosureTriangle, "Проект"));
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
fn the_sidebar_is_hidden_resized_and_reordered() {
    let mut window = Window::open("ui-sidebar", true, true, None);
    window.step();
    let header = |window: &Window, name| {
        window
            .harness
            .get_by_role_and_label(Role::DisclosureTriangle, name)
            .rect()
    };
    assert_eq!(header(&window, "Проект").width(), 320.0);
    window.drag(pos2(320.0, 300.0), pos2(400.0, 300.0));
    assert_eq!(header(&window, "Проект").width(), 400.0);

    let start = header(&window, "Проект").center();
    window.drag(start, pos2(start.x, 795.0));
    assert!(header(&window, "Проект").top() > header(&window, "Git").top());

    window.click(Role::DisclosureTriangle, "Git");
    window
        .harness
        .key_press_modifiers(Modifiers::COMMAND, Key::B);
    window.step();
    assert!(!window.has(Role::DisclosureTriangle, "Проект"));

    let model = window.model();
    assert_eq!(model.setting::<f32>("sidebarWidth"), Some(400.0));
    assert_eq!(model.setting::<bool>("sidebarCollapsed"), Some(true));
    assert_eq!(model.setting::<bool>("graphCollapsed"), Some(true));
    let order = model.setting::<Vec<String>>("sidebarOrder").unwrap();
    assert_eq!(order, ["chats", "graph", "tree"]);
}
