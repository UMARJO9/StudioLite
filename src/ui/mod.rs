//! The window. Draws the model and tells it what the user does.

mod chat;
mod chat_ask;
mod chat_items;
mod chat_limits;
mod chat_list;
mod chat_tasks;
mod console;
mod diff;
mod downloads;
mod gradle_tasks;
mod graph;
mod history;
mod icons;
mod lines;
mod logcat;
mod markdown;
mod mirror;
mod network;
mod network_filter;
mod network_rules;
mod network_send;
mod performance;
mod screens;
mod search;
mod settings;
mod sidebar;
mod suggest;
mod tabs;
pub mod theme;
mod toasts;
mod toolbar;
mod tree;
mod unit_tests;
mod viewer;
mod widgets;
mod wireless;

use eframe::egui::{
    self, Align, Id, Key, Layout, Modifiers, Rect, RichText, Role, Sense, Stroke, StrokeKind, Ui,
    WidgetInfo, pos2, vec2,
};

use crate::model::Model;
use theme::*;
use widgets::*;

/// All the buttons fit next to the title.
const SIDEBAR_MIN: f32 = 200.0;
const CENTER_MIN: f32 = 300.0;
const HISTORY_MIN: f32 = 200.0;

pub struct App {
    pub model: Model,
    sidebar_width: f32,
    sidebar_collapsed: bool,
    center: tabs::Center,
    /// The list of chats on the right.
    chat_list: chat_list::ChatList,
    history_open: bool,
    history_width: f32,
    focused: bool,
    search: search::SearchView,
    double_shift: search::DoubleShift,
}

impl App {
    pub fn new(model: Model) -> Self {
        Self {
            sidebar_width: model.setting("sidebarWidth").unwrap_or(320.0),
            sidebar_collapsed: model.setting("sidebarCollapsed").unwrap_or(false),
            center: Default::default(),
            chat_list: Default::default(),
            history_open: model.setting("chatHistoryOpen").unwrap_or(false),
            history_width: model.setting("chatHistoryWidth").unwrap_or(280.0),
            // The start is not a return to the window: everything is being loaded already.
            focused: true,
            search: Default::default(),
            double_shift: Default::default(),
            model,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.model.update();
        let focused = ui.input(|i| i.viewport().focused.unwrap_or(true));
        if focused && !self.focused {
            self.model.window_focused();
        }
        self.focused = focused;
        // Cmd+B on macOS, Ctrl+B elsewhere, as in VS Code.
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B)) {
            self.toggle_sidebar();
        }

        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Comma)) {
            self.model.open_settings();
        }

        // As in the IDEs of JetBrains.
        if ui.input(|i| self.double_shift.pressed(&i.events, i.time))
            && !self.model.settings_window.open
            && !self.model.wireless.open
        {
            match self.model.search.open {
                true => self.model.close_search(),
                false => self.model.open_search(),
            }
        }

        let mut rest = ui.max_rect();
        ui.painter().rect_filled(rest, 0.0, BG);
        let mut take = |height: f32| {
            let part = Rect::from_min_size(rest.min, vec2(rest.width(), height));
            rest.min.y += height;
            part
        };
        let mut history = self.history_open;
        area(ui, "toolbar", take(toolbar::HEIGHT), |ui| {
            toolbar::show(ui, &mut self.model, &mut history)
        });
        self.show_history(history);
        let problems = self.model.project.problems();
        if !problems.is_empty() {
            let text = problems.join(" ");
            banner(
                ui,
                "problems",
                take(30.0),
                icons::TRIANGLE_ALERT,
                &text,
                None,
            );
        }
        if let Some(info) = self
            .model
            .project
            .info
            .as_ref()
            .filter(|_| !self.model.project.trusted())
        {
            let text = trf!(
                "Сборка и чат выполняют код из проекта и пока отключены. Включайте их, только \
                 если доверяете автору «{}».",
                "Builds and chat run code from the project and are off for now. Turn \
                     them on only if you trust the author of “{}”.",
                info.name
            );
            let button = Some(tr!("Доверять проекту", "Trust project"));
            if banner(ui, "trust", take(34.0), icons::SHIELD_ALERT, &text, button) {
                self.model.trust_project();
            }
        }
        if self.model.project.info.is_some() {
            self.body(ui, rest);
        } else {
            area(ui, "welcome", rest, |ui| self.welcome(ui));
        }
        self.search.show(ui, &mut self.model);
        settings::show(ui, &mut self.model);
        wireless::show(ui, &mut self.model);
        toasts::show(ui, &mut self.model);
        // What was just done may have closed the selected tab.
        self.model.update();
    }

    fn toggle_sidebar(&mut self) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.model
            .save_setting("sidebarCollapsed", self.sidebar_collapsed);
    }

    fn show_history(&mut self, open: bool) {
        if open != self.history_open {
            self.history_open = open;
            self.model.save_setting("chatHistoryOpen", open);
        }
    }

    fn welcome(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.36);
            ui.label(
                RichText::new("StudioLite")
                    .font(theme::bold(22.0))
                    .color(TEXT_BRIGHT),
            );
            let text = tr!(
                "Откройте папку Android-проекта, чтобы начать.",
                "Open the folder of an Android project to begin."
            );
            ui.label(RichText::new(text).color(TEXT_DIM));
            ui.add_space(8.0);
            let open = Button::text(tr!("Выбрать папку", "Choose a folder"))
                .with_icon(icons::FOLDER_OPEN)
                .primary();
            if open.enabled(!self.model.project.opening).show(ui).clicked() {
                self.model.pick_project();
            }
        });
    }

    fn body(&mut self, ui: &mut Ui, rect: Rect) {
        let mut center = rect;
        let reserved = if self.history_open { HISTORY_MIN } else { 0.0 };
        if !self.sidebar_collapsed {
            let max = (rect.width() - CENTER_MIN - reserved).max(SIDEBAR_MIN);
            let width = self.sidebar_width.clamp(SIDEBAR_MIN, max);
            let side = rect.with_max_x(rect.left() + width);
            area(ui, "sidebar", side, |ui| sidebar::show(ui, &mut self.model));
            center.min.x = side.right() + 1.0;
        }
        if self.history_open {
            let max = (center.width() - CENTER_MIN).max(HISTORY_MIN);
            let width = self.history_width.clamp(HISTORY_MIN, max);
            let side = center.with_min_x(center.right() - width);
            center.max.x = side.left() - 1.0;
            let closed = area(ui, "chat-history", side, |ui| {
                self.chat_list.panel(ui, &mut self.model)
            });
            let line = Rect::from_x_y_ranges(center.right()..=side.left(), rect.y_range());
            let (pointer, ended) = splitter(ui, "history-width", line, true);
            if let Some(x) = pointer {
                self.history_width = (rect.right() - x).max(HISTORY_MIN);
            }
            if ended {
                self.model
                    .save_setting("chatHistoryWidth", self.history_width);
            }
            if closed {
                self.show_history(false);
            }
        }
        area(ui, "center", center, |ui| {
            self.center.show(ui, &mut self.model)
        });
        if !self.sidebar_collapsed {
            let line = Rect::from_x_y_ranges(center.left() - 1.0..=center.left(), rect.y_range());
            let (pointer, ended) = splitter(ui, "sidebar-width", line, true);
            if let Some(x) = pointer {
                self.sidebar_width = (x - rect.left()).max(SIDEBAR_MIN);
            }
            if ended {
                self.model.save_setting("sidebarWidth", self.sidebar_width);
            }
        }
        self.sidebar_handle(ui, pos2(center.left() - 1.0, rect.center().y));
    }

    /// Sits on the sidebar's edge at mid-height, so it is a short reach from anywhere.
    fn sidebar_handle(&mut self, ui: &mut Ui, at: egui::Pos2) {
        let rect = Rect::from_min_size(at - vec2(0.0, 28.0), vec2(16.0, 56.0));
        let response = ui.interact(rect, Id::unique("sidebar-handle"), Sense::click());
        let (icon, hint) = if self.sidebar_collapsed {
            (
                icons::CHEVRON_RIGHT,
                tr!(
                    "Показать боковую панель (⌘B / Ctrl+B)",
                    "Show the sidebar (⌘B / Ctrl+B)"
                ),
            )
        } else {
            (
                icons::CHEVRON_LEFT,
                tr!(
                    "Скрыть боковую панель (⌘B / Ctrl+B)",
                    "Hide the sidebar (⌘B / Ctrl+B)"
                ),
            )
        };
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, hint));
        let hovered = response.hovered();
        // Slim until needed, so as not to cover the text beside it.
        let slim = !hovered && !self.sidebar_collapsed;
        let rect = rect.with_max_x(rect.left() + if slim { 10.0 } else { 16.0 });
        let radius = egui::CornerRadius {
            ne: 6,
            se: 6,
            ..Default::default()
        };
        let (fill, border, color) = if hovered {
            (ACCENT, ACCENT, egui::Color32::WHITE)
        } else {
            (BG_PANEL, BORDER_STRONG, TEXT_DIM)
        };
        ui.painter().rect(
            rect,
            radius,
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        draw_icon(
            ui.painter(),
            rect.center(),
            icon,
            if slim { 11.0 } else { 14.0 },
            color,
        );
        if response.on_hover_text(hint).clicked() {
            self.toggle_sidebar();
        }
    }
}

/// A yellow strip across the window. Returns whether its button was clicked.
fn banner(
    ui: &mut Ui,
    name: &str,
    rect: Rect,
    icon: char,
    text: &str,
    button: Option<&str>,
) -> bool {
    ui.painter().rect_filled(rect, 0.0, BG_BANNER);
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, (1.0, BORDER));
    area(ui, name, rect.shrink2(vec2(12.0, 0.0)), |ui| {
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.label(
                RichText::new(icon)
                    .font(theme::icon_font(14.0))
                    .color(YELLOW),
            );
            let space = if button.is_some() { 170.0 } else { 0.0 };
            let galley = line(
                ui,
                text,
                theme::sans(12.0),
                YELLOW,
                ui.available_width() - space,
            );
            ui.label(galley).on_hover_text(text);
            button.is_some_and(|text| Button::text(text).small().outlined().show(ui).clicked())
        })
        .inner
    })
}

impl eframe::App for App {
    /// Also called while the window is hidden, so that a finished build is not left waiting.
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.model.update();
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.model.shutdown();
    }
}

#[cfg(test)]
mod tests;
