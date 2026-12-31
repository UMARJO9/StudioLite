//! The middle of the window: a strip of tabs and what the selected one shows.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{
    Color32, CursorIcon, Galley, Id, Key, PointerButton, Rect, RichText, Role, ScrollArea, Sense,
    Ui, WidgetInfo, pos2, scroll_area::ScrollBarVisibility, vec2,
};

use super::chat::ChatView;
use super::history::HistoryView;
use super::lines::Selection;
use super::logcat::LogcatView;
use super::mirror::MirrorView;
use super::network::NetworkView;
use super::performance::PerformanceView;
use super::screens::ScreensView;
use super::theme::{self, *};
use super::unit_tests::UnitTestsView;
use super::widgets::*;
use super::{console, icons, viewer};
use crate::model::Model;
use crate::model::viewer::Tab;

const HEIGHT: f32 = 30.0;
/// Seconds it takes the other tabs to make way for the dragged one.
const SLIDE: f32 = 0.12;
/// Closer to an end of the strip than this a dragged tab scrolls it.
const EDGE: f32 = 28.0;

/// A tab being dragged along the strip.
struct Drag {
    id: Id,
    /// From the left side of the tab to the pointer.
    grip: f32,
    /// When it began: the others slide from where they were then.
    since: f64,
}

/// Where the dragged tab is and where it would land.
struct Floating {
    index: usize,
    left: f32,
    width: f32,
    /// How many others would be before it.
    slot: usize,
    since: f64,
}

#[derive(Default)]
pub struct Center {
    chat: ChatView,
    console: console::ConsoleView,
    unit_tests: UnitTestsView,
    network: NetworkView,
    history: HistoryView,
    screens: ScreensView,
    logcat: LogcatView,
    mirror: MirrorView,
    performance: PerformanceView,
    /// Selected text by file path.
    files: HashMap<String, Selection>,
    /// The tab shown last; a newly selected one is scrolled into view.
    shown: Tab,
    drag: Option<Drag>,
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

impl Label {
    fn icon_width(&self) -> f32 {
        if self.icon.is_some() { 19.0 } else { 0.0 }
    }
}

fn labels(model: &Model) -> Vec<Label> {
    let mut labels = Vec::new();
    for tab in model.open_tabs() {
        let label = match &tab {
            Tab::None => continue,
            Tab::Build => Label {
                title: match (&model.tasks.running, model.tasks.progress.percent()) {
                    (Some(_), Some(percent)) => trf!("Сборка {percent} %", "Build {percent} %"),
                    _ => tr!("Сборка", "Build").into(),
                },
                hint: tr!("Вывод сборки", "Build output").into(),
                icon: Some(icons::HAMMER),
                color: None,
                busy: model.tasks.running.is_some(),
                preview: false,
                tab,
            },
            Tab::Tests => {
                let run = &model.unit_tests.run;
                let running = model.unit_tests.running;
                let title = match run.percent().filter(|_| running && !run.is_empty()) {
                    Some(percent) => trf!("Тесты {percent} %", "Tests {percent} %"),
                    None => tr!("Тесты", "Tests").into(),
                };
                Label {
                    title,
                    hint: tr!("Unit-тесты", "Unit tests").into(),
                    icon: Some(icons::FLASK_CONICAL),
                    color: (run.failed > 0).then_some(RED),
                    busy: running,
                    preview: false,
                    tab,
                }
            }
            Tab::Network => Label {
                title: tr!("Сеть", "Network").into(),
                hint: tr!("Инспектор сети", "Network inspector").into(),
                icon: Some(icons::ACTIVITY),
                color: None,
                busy: false,
                preview: false,
                tab,
            },
            Tab::Logcat => Label {
                title: "Logcat".into(),
                hint: tr!("Лог устройства", "Device log").into(),
                icon: Some(icons::SQUARE_TERMINAL),
                color: model.logcat.crash().map(|_| RED),
                busy: model.logcat.state == crate::model::logcat::State::Starting,
                preview: false,
                tab,
            },
            Tab::Screens => Label {
                title: tr!("Экраны", "Screens").into(),
                hint: tr!(
                    "Экраны приложения: запросы, кадры, рекомпозиции",
                    "App screens: requests, frames, recompositions"
                )
                .into(),
                icon: Some(icons::SMARTPHONE),
                color: None,
                busy: model.screens.state == crate::model::screens::State::Starting,
                preview: false,
                tab,
            },
            Tab::Performance => Label {
                title: tr!("Производительность", "Performance").into(),
                hint: tr!(
                    "Процессор, память и кадры приложения",
                    "The app's processor, memory and frames"
                )
                .into(),
                icon: Some(icons::GAUGE),
                color: None,
                busy: model.performance.state == crate::model::performance::State::Starting,
                preview: false,
                tab,
            },
            Tab::Mirror => Label {
                title: tr!("Устройство", "Device").into(),
                hint: tr!(
                    "Экран устройства: видео и управление мышью",
                    "Device screen: video and mouse control"
                )
                .into(),
                icon: Some(icons::MONITOR_SMARTPHONE),
                color: None,
                busy: model.mirror.state == crate::model::mirror::State::Starting,
                preview: false,
                tab,
            },
            Tab::History => Label {
                title: tr!("Граф", "Graph").into(),
                hint: tr!("Граф коммитов", "Commit graph").into(),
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
                    tr!(
                        "\nДвойной клик — закрепить вкладку",
                        "\nDouble-click to keep the tab"
                    )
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
                    busy: model.chats.is_busy(id) && !model.chats.is_waiting(id),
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
        Tab::Tests => model.close_tests(),
        Tab::Network => model.close_network(),
        Tab::History => model.close_history(),
        Tab::Logcat => model.close_logcat(),
        Tab::Screens => model.close_screens(),
        Tab::Mirror => model.close_mirror(),
        Tab::Performance => model.close_performance(),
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
            Tab::None => empty_state(
                ui,
                tr!("Нет открытых вкладок.", "No open tabs."),
                |ui| {
                    ui.set_max_width(420.0);
                    let text = tr!(
                        "Выберите файл в дереве, начните чат или запустите сборку — её вывод \
                            откроется здесь.",
                        "Choose a file in the tree, start a chat or run a build: its output \
                     will open here."
                    );
                    ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
                },
            ),
            Tab::Build => self.console.show(ui, model),
            Tab::Tests => self.unit_tests.show(ui, model),
            Tab::Network => self.network.show(ui, model),
            Tab::History => self.history.show(ui, model),
            Tab::Logcat => self.logcat.show(ui, model),
            Tab::Screens => self.screens.show(ui, model),
            Tab::Mirror => self.mirror.show(ui, model),
            Tab::Performance => self.performance.show(ui, model),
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
                let labels = labels(model).into_iter();
                let tabs: Vec<Measured> = labels
                    .map(|label| Measured::new(ui, label, &model.viewer.active))
                    .collect();
                let total = tabs.iter().map(|tab| tab.width).sum();
                let (_, all) = ui.allocate_space(vec2(total, HEIGHT));
                let place = |left: f32, width: f32| {
                    Rect::from_min_size(pos2(left, all.top()), vec2(width, HEIGHT))
                };
                let floating = self.drag(ui, &tabs, all, &mut todo);
                let mut lifted = None;
                let mut left = all.left();
                for (index, tab) in tabs.into_iter().enumerate() {
                    let mut x = left;
                    if let Some(floating) = &floating {
                        if index == floating.index {
                            lifted = Some((tab, floating.left));
                            continue;
                        }
                        // The others leave a gap where the dragged one would land.
                        let before = index - usize::from(index > floating.index);
                        if before >= floating.slot {
                            x += floating.width;
                        }
                        let id = tab.id.with(("slide", floating.since.to_bits()));
                        let shift = x - all.left();
                        x = all.left() + ui.ctx().animate_value_with_time(id, shift, SLIDE);
                    }
                    let rect = place(x, tab.width);
                    if tab.active && scroll_to_active {
                        ui.scroll_to_rect(rect, None);
                    }
                    left += tab.width;
                    tab.show(ui, rect, false, &mut todo);
                }
                if let Some((tab, left)) = lifted {
                    let rect = place(left, tab.width);
                    tab.show(ui, rect, true, &mut todo);
                }
            });
        if let Some(todo) = todo {
            todo(model);
        }
    }

    /// Follows the tab being dragged. When it is let go, puts it where it was brought.
    fn drag(
        &mut self,
        ui: &Ui,
        tabs: &[Measured],
        all: Rect,
        todo: &mut Action,
    ) -> Option<Floating> {
        let ctx = ui.ctx();
        let (origin, pointer, primary, escape, now) = ui.input(|i| {
            let pointer = &i.pointer;
            (
                pointer.press_origin(),
                pointer.latest_pos(),
                pointer.primary_down(),
                i.key_pressed(Key::Escape),
                i.time,
            )
        });
        if let (Some(started), Some(origin), true) = (ctx.drag_started_id(), origin, primary) {
            let mut left = all.left();
            for tab in tabs {
                if tab.id == started {
                    self.drag = Some(Drag {
                        id: tab.id,
                        grip: origin.x - left,
                        since: now,
                    });
                    let target = tab.label.tab.clone();
                    *todo = action(move |model| model.viewer.active = target);
                }
                left += tab.width;
            }
        }
        let drag = self.drag.as_ref()?;
        let index = tabs.iter().position(|tab| tab.id == drag.id);
        let (Some(index), Some(pointer)) = (index, pointer) else {
            self.drag = None;
            return None;
        };
        let width = tabs[index].width;
        let left = (pointer.x - drag.grip).clamp(all.left(), all.right() - width);
        // It takes the place of a neighbour once it covers half of it.
        let mut edge = all.left();
        let others = tabs.iter().filter(|tab| tab.id != drag.id);
        let slot = others
            .take_while(|tab| {
                edge += tab.width;
                edge - tab.width / 2.0 < left
            })
            .count();
        let floating = Floating {
            index,
            left,
            width,
            slot,
            since: drag.since,
        };
        if ctx.is_being_dragged(drag.id) {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
            let view = ui.clip_rect();
            let scroll = if pointer.x < view.left() + EDGE {
                8.0
            } else if pointer.x > view.right() - EDGE {
                -8.0
            } else {
                0.0
            };
            if scroll != 0.0 && all.width() > view.width() {
                ui.scroll_with_delta(vec2(scroll, 0.0));
                ctx.request_repaint();
            }
            return Some(floating);
        }
        let dropped = ctx.drag_stopped_id() == Some(drag.id) && !escape;
        self.drag = None;
        ctx.request_repaint();
        if !dropped {
            return None;
        }
        let tab = tabs[index].label.tab.clone();
        if slot != index {
            *todo = action(move |model| model.move_tab(&tab, slot));
        }
        Some(floating)
    }
}

/// A tab with what is needed to find its place.
struct Measured {
    label: Label,
    id: Id,
    title: Arc<Galley>,
    width: f32,
    active: bool,
}

impl Measured {
    fn new(ui: &Ui, label: Label, active: &Tab) -> Self {
        let active = label.tab == *active;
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
        Self {
            id: Id::unique(("tab", format!("{:?}", label.tab))),
            width: 14.0 + label.icon_width() + title.size().x + 28.0,
            label,
            title,
            active,
        }
    }

    /// `lifted` is over the others, under the pointer that drags it.
    fn show(self, ui: &mut Ui, rect: Rect, lifted: bool, todo: &mut Action) {
        let Self {
            label,
            id,
            title,
            active,
            ..
        } = self;
        let icon_width = label.icon_width();
        let response = ui.interact(rect, id, Sense::click_and_drag());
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
        if lifted {
            ui.painter()
                .vline(rect.left() + 0.5, rect.y_range(), (1.0, BORDER_STRONG));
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
            let name = trf!("Закрыть {}", "Close {}", label.title);
            cross.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
            if cross.hovered() {
                ui.painter().rect_filled(button, 3.0, BG_INPUT);
            }
            draw_icon(ui.painter(), button.center(), icons::X, 12.0, TEXT_DIM);
            let hint = match label.tab {
                Tab::Build => tr!(
                    "Закрыть (откроется снова при следующей сборке)",
                    "Close (opens again with the next build)"
                ),
                Tab::Network => tr!("Закрыть и остановить запись", "Close and stop recording"),
                Tab::Logcat => tr!("Закрыть и остановить чтение", "Close and stop reading"),
                Tab::Screens | Tab::Performance => {
                    tr!("Закрыть и остановить замер", "Close and stop measuring")
                }
                Tab::Mirror => tr!(
                    "Закрыть и остановить показ экрана",
                    "Close and stop showing the screen"
                ),
                Tab::Chat(_) => tr!(
                    "Закрыть вкладку (чат останется в списке)",
                    "Close the tab (the chat stays in the list)"
                ),
                _ => tr!("Закрыть", "Close"),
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
        if !lifted {
            response.on_hover_text(label.hint);
        }
    }
}
