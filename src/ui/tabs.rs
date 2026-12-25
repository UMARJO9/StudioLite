//! The middle of the window: a strip of tabs and what the selected one shows.

use std::collections::HashMap;

use eframe::egui::{
    Color32, Id, PointerButton, Rect, RichText, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2,
    scroll_area::ScrollBarVisibility, vec2,
};

use super::chat::ChatView;
use super::history::HistoryView;
use super::lines::Selection;
use super::mirror::MirrorView;
use super::network::NetworkView;
use super::screens::ScreensView;
use super::theme::{self, *};
use super::widgets::*;
use super::{console, icons, viewer};
use crate::model::Model;
use crate::model::viewer::Tab;

const HEIGHT: f32 = 30.0;

#[derive(Default)]
pub struct Center {
    chat: ChatView,
    console: console::ConsoleView,
    network: NetworkView,
    history: HistoryView,
    screens: ScreensView,
    mirror: MirrorView,
    /// Selected text by file path.
    files: HashMap<String, Selection>,
    /// The tab shown last; a newly selected one is scrolled into view.
    shown: Tab,
}

struct Label {
    tab: Tab,
    title: String,
    hint: String,
    icon: Option<char>,
    color: Option<Color32>,
    busy: bool,
    preview: bool,
}

fn labels(model: &Model) -> Vec<Label> {
    let mut labels = Vec::new();
    for tab in model.open_tabs() {
        let label = match &tab {
            Tab::None => continue,
            Tab::Build => Label {
                title: "Сборка".into(),
                hint: "Вывод сборки".into(),
                icon: Some(icons::HAMMER),
                color: None,
                busy: model.tasks.running.is_some(),
                preview: false,
                tab,
            },
            Tab::Network => Label {
                title: "Сеть".into(),
                hint: "Инспектор сети".into(),
                icon: Some(icons::ACTIVITY),
                color: None,
                busy: false,
                preview: false,
                tab,
            },
            Tab::Screens => Label {
                title: "Экраны".into(),
                hint: "Экраны приложения: запросы, кадры, рекомпозиции".into(),
                icon: Some(icons::SMARTPHONE),
                color: None,
                busy: model.screens.state == crate::model::screens::State::Starting,
                preview: false,
                tab,
            },
            Tab::Mirror => Label {
                title: "Устройство".into(),
                hint: "Экран устройства: видео и управление мышью".into(),
                icon: Some(icons::MONITOR_SMARTPHONE),
                color: None,
                busy: model.mirror.state == crate::model::mirror::State::Starting,
                preview: false,
                tab,
            },
            Tab::History => Label {
                title: "Граф".into(),
                hint: "Граф коммитов".into(),
                icon: Some(icons::GIT_BRANCH),
                color: None,
                busy: false,
                preview: false,
                tab,
            },
            Tab::File(path) => {
                let Some(file) = model.viewer.files.iter().find(|file| file.path == *path) else {
                    continue;
                };
                let pin = if file.preview {
                    "\nДвойной клик — закрепить вкладку"
                } else {
                    ""
                };
                Label {
                    title: file.name.clone(),
                    hint: format!("{path}{pin}"),
                    icon: None,
                    color: git_color(model.git.status.get(path)),
                    busy: false,
                    preview: file.preview,
                    tab,
                }
            }
            Tab::Chat(id) => {
                let title = model
                    .chats
                    .get(id)
                    .map_or(String::new(), |chat| chat.title.clone());
                Label {
                    hint: title.clone(),
                    title,
                    icon: Some(if model.chats.is_waiting(id) {
                        icons::CIRCLE_ALERT
                    } else {
                        icons::MESSAGE_SQUARE
                    }),
                    color: None,
                    busy: model.chats.is_running(id) && !model.chats.is_waiting(id),
                    preview: false,
                    tab,
                }
            }
        };
        labels.push(label);
    }
    labels
}

fn close(model: &mut Model, tab: &Tab) {
    match tab {
        Tab::None => {}
        Tab::Build => model.viewer.close_build(),
        Tab::Network => model.close_network(),
        Tab::History => model.close_history(),
        Tab::Screens => model.close_screens(),
        Tab::Mirror => model.close_mirror(),
        Tab::File(path) => model.viewer.close_file(path),
        Tab::Chat(id) => model.close_chat_tab(id),
    }
}

impl Center {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        let full = ui.max_rect();
        let strip = Rect::from_min_size(full.min, vec2(full.width(), HEIGHT));
        ui.painter().rect_filled(strip, 0.0, BG_PANEL);
        ui.painter()
            .hline(strip.x_range(), strip.bottom() - 0.5, (1.0, BORDER));
        area(ui, "tab-strip", strip, |ui| self.strip(ui, model));

        let body = full.with_min_y(strip.bottom());
        let active = model.viewer.active.clone();
        area(ui, "tab-body", body, |ui| match &active {
            Tab::None => empty_state(ui, "Нет открытых вкладок.", |ui| {
                ui.set_max_width(420.0);
                let text = "Выберите файл в дереве, начните чат или запустите сборку — её вывод \
                            откроется здесь.";
                ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
            }),
            Tab::Build => self.console.show(ui, model),
            Tab::Network => self.network.show(ui, model),
            Tab::History => self.history.show(ui, model),
            Tab::Screens => self.screens.show(ui, model),
            Tab::Mirror => self.mirror.show(ui, model),
            Tab::File(path) => {
                viewer::show(ui, model, self.files.entry(path.clone()).or_default());
            }
            Tab::Chat(id) => self.chat.show(ui, model, id),
        });
        self.files
            .retain(|path, _| model.viewer.files.iter().any(|file| file.path == *path));
    }

    fn strip(&mut self, ui: &mut Ui, model: &mut Model) {
        ui.spacing_mut().item_spacing.x = 0.0;
        let scroll_to_active = self.shown != model.viewer.active;
        self.shown = model.viewer.active.clone();
        let mut todo: Action = None;
        ScrollArea::horizontal()
            .auto_shrink(false)
            .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for label in labels(model) {
                        let active = label.tab == model.viewer.active;
                        let rect = tab(ui, label, active, &mut todo);
                        if active && scroll_to_active {
                            ui.scroll_to_rect(rect, None);
                        }
                    }
                });
            });
        if let Some(todo) = todo {
            todo(model);
        }
    }
}

fn tab(ui: &mut Ui, label: Label, active: bool, todo: &mut Action) -> Rect {
    let color = match label.color {
        Some(color) => color,
        None if active => TEXT_BRIGHT,
        None => TEXT_DIM,
    };
    let mut job = eframe::egui::text::LayoutJob::default();
    let format = eframe::egui::TextFormat {
        font_id: theme::sans(12.0),
        color,
        // A slanted title marks a preview.
        italics: label.preview,
        ..Default::default()
    };
    job.append(&label.title, 0.0, format);
    job.wrap.max_width = 180.0;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let title = ui.painter().layout_job(job);

    let icon_width = if label.icon.is_some() { 19.0 } else { 0.0 };
    let width = 14.0 + icon_width + title.size().x + 28.0;
    let (_, rect) = ui.allocate_space(vec2(width, HEIGHT));
    let id = Id::unique(("tab", format!("{:?}", label.tab)));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, &label.title));
    let hovered = response.contains_pointer();
    if hovered && !active {
        ui.painter().rect_filled(rect, 0.0, BG_HOVER);
    }
    if active {
        ui.painter().rect_filled(rect, 0.0, BG);
        let mark = rect.with_min_y(rect.bottom() - 2.0);
        ui.painter().rect_filled(mark, 0.0, ACCENT);
    }
    ui.painter()
        .vline(rect.right() - 0.5, rect.y_range(), (1.0, BORDER));
    let y = rect.center().y;
    if let Some(icon) = label.icon {
        icon_or_spinner(
            ui,
            pos2(rect.left() + 18.0, y),
            icon,
            13.0,
            TEXT_DIM,
            label.busy,
        );
    }
    draw_line(ui.painter(), rect.left() + 12.0 + icon_width, y, title);

    let mut close_clicked = false;
    if active || hovered {
        let button = Rect::from_center_size(pos2(rect.right() - 14.0, y), vec2(16.0, 16.0));
        let cross = ui.interact(button, id.with("close"), Sense::click());
        let name = format!("Закрыть {}", label.title);
        cross.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
        if cross.hovered() {
            ui.painter().rect_filled(button, 3.0, BG_INPUT);
        }
        draw_icon(ui.painter(), button.center(), icons::X, 12.0, TEXT_DIM);
        let hint = match label.tab {
            Tab::Build => "Закрыть (откроется снова при следующей сборке)",
            Tab::Network => "Закрыть и остановить запись",
            Tab::Screens => "Закрыть и остановить замер",
            Tab::Mirror => "Закрыть и остановить показ экрана",
            Tab::Chat(_) => "Закрыть вкладку (чат останется в списке)",
            _ => "Закрыть",
        };
        close_clicked = cross.on_hover_text(hint).clicked();
    }
    let target = label.tab;
    if close_clicked || response.clicked_by(PointerButton::Middle) {
        *todo = action(move |model| close(model, &target));
    } else if response.clicked() {
        let pin = response.double_clicked();
        *todo = action(move |model| {
            if let Tab::File(path) = &target
                && pin
            {
                model.viewer.pin(path);
            }
            model.viewer.active = target;
        });
    }
    response.on_hover_text(label.hint);
    rect
}
