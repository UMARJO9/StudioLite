//! Output of the running or last task.

use std::time::Duration;

use eframe::egui::{
    Align, Color32, Id, Layout, Rect, RichText, Role, Sense, Ui, WidgetInfo, pos2, text::LayoutJob,
    vec2,
};

use super::icons;
use super::lines::{LineView, Lines, Selection};
use super::theme::{self, *};
use super::viewer::with_spaces;
use super::widgets::*;
use crate::backend::gradle::launching;
use crate::model::Model;
use crate::model::console::{Console, MAX_LINES};
use crate::model::tasks::{Outcome, TaskKind, Tasks};
use crate::text::build_progress::describe;
use crate::text::chat_steps::plural;
use crate::text::console_level::Level;
use crate::text::time;

const BAR: f32 = 28.0;
const FONT: f32 = 12.0;
/// Height of the part that shows how far the build has come.
const PROGRESS: f32 = 76.0;

#[derive(Default)]
pub struct ConsoleView {
    selection: Selection,
    /// The end was in view the last time.
    at_end: bool,
}

impl Lines for Console {
    fn count(&self) -> usize {
        self.lines.len()
    }

    fn text(&self, line: usize) -> &str {
        &self.lines[line].text
    }

    fn layout(&self, line: usize) -> LayoutJob {
        let color = match self.lines[line].level {
            Level::Normal => TEXT,
            Level::Error => RED,
            Level::Warning => YELLOW,
            Level::Info => BLUE,
            Level::Success => GREEN,
        };
        LayoutJob::simple_singleline(self.lines[line].text.clone(), theme::mono(FONT), color)
    }

    fn longest(&self) -> usize {
        self.longest_line
    }

    fn first(&self) -> usize {
        self.dropped
    }

    fn background(&self, line: usize) -> Option<Color32> {
        (self.lines[line].level == Level::Error).then_some(BG_ERROR_LINE)
    }
}

/// How far the build has come, or how it has ended.
fn progress(ui: &mut Ui, tasks: &Tasks) {
    let progress = &tasks.progress;
    let rect = ui.max_rect();
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, (1.0, BORDER));
    let inner = rect.shrink2(vec2(14.0, 0.0));
    let (top, middle, bottom) = (rect.top() + 18.0, rect.top() + 39.0, rect.top() + 59.0);
    let mark = pos2(inner.left() + 8.0, top);
    let left = inner.left() + 24.0;
    let track = Rect::from_x_y_ranges(inner.x_range(), middle - 4.0..=middle + 4.0);
    ui.painter().rect_filled(track, 4.0, BG_INPUT);
    let fill = |from: f32, to: f32, color: Color32| {
        let at = |share: f32| track.left() + track.width() * share;
        let part = Rect::from_x_y_ranges(at(from)..=at(to), track.y_range());
        if part.width() > 0.5 {
            ui.painter().rect_filled(part, 4.0, color);
        }
    };
    let name = |task: &str| match describe(task) {
        Some(text) => format!("{text} · {task}"),
        None => task.to_string(),
    };
    let done = progress.done();
    let counted = plural(
        done,
        tr!("задача", "task"),
        tr!("задачи", "tasks"),
        tr!("задач", "tasks"),
    );
    let id = ui.scope_id().with("share");

    // On the right: the percentage and the time. On the left: what it is and what it does.
    let (title, big, color, detail, right);
    if let Some(running) = &tasks.running {
        // The seconds go on without any output.
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        draw_spinner(ui, mark, 15.0, ACCENT);
        color = TEXT_BRIGHT;
        title = tasks.title(running.kind).to_string();
        let percent = progress.percent().filter(|_| !running.stopping);
        match percent {
            Some(percent) => {
                let share = percent as f32 / 100.0;
                let share = ui.ctx().animate_value_with_time(id, share, 0.3);
                fill(0.0, share, ACCENT);
                big = format!("{percent} %");
            }
            None => {
                // How much there is to do is not known: a piece runs along the track.
                let time = ui.input(|i| i.time) as f32;
                let at = (time * 0.6).fract() * 1.3 - 0.3;
                fill(at.max(0.0), (at + 0.3).min(1.0), ACCENT);
                ui.ctx().request_repaint();
                big = String::new();
            }
        }
        detail = if running.stopping {
            tr!("Останавливается…", "Stopping…").to_string()
        } else if running.kind == TaskKind::Run && running.stage == launching() {
            launching().to_string()
        } else if done > 0 {
            name(&progress.task)
        } else if !progress.preparing.is_empty() {
            format!("{}…", progress.preparing)
        } else if running.stage.is_empty() {
            tr!("Начинает…", "Starting…").to_string()
        } else {
            running.stage.clone()
        };
        let passed = clock(running.started.elapsed().as_secs());
        right = match progress.known {
            Some(known) => trf!(
                "{passed} · прошлый раз {}",
                "{passed} · last time {}",
                clock(known.duration_ms / 1000)
            ),
            None if done > 0 => format!("{counted} · {passed}"),
            None => passed,
        };
    } else if let Some(last) = &tasks.last {
        let (icon, tint, word) = match last.outcome {
            Outcome::Success => (icons::CIRCLE_CHECK, GREEN, tr!("готово", "done")),
            Outcome::Cancelled => (icons::BAN, YELLOW, tr!("остановлено", "stopped")),
            Outcome::Failed | Outcome::Error => (icons::CIRCLE_X, RED, tr!("ошибка", "error")),
        };
        draw_icon(ui.painter(), mark, icon, 16.0, tint);
        title = format!("{} — {word}", tasks.title(last.kind));
        color = tint;
        let success = last.outcome == Outcome::Success;
        let share = match progress.percent() {
            _ if success => 1.0,
            Some(percent) => percent as f32 / 100.0,
            None => 0.0,
        };
        // It starts from here the next time.
        ui.ctx().animate_value_with_time(id, 0.0, 0.0);
        fill(0.0, share, tint);
        big = if success {
            "100 %".to_string()
        } else {
            String::new()
        };
        detail = match &progress.failed {
            Some(task) if !success => trf!("Не удалось: {}", "Failed: {}", name(task)),
            _ if done == 0 => String::new(),
            _ if progress.skipped > 0 => {
                let fresh = done - progress.skipped;
                trf!(
                    "{counted}: выполнено {fresh}, без изменений {}",
                    "{counted}: {fresh} executed, {} up to date",
                    progress.skipped
                )
            }
            _ => counted,
        };
        right = time::duration(last.duration_ms);
    } else {
        return;
    }

    ui.interact(rect, id, Sense::hover()).widget_info(|| {
        let text = format!("{title} {big}");
        WidgetInfo::labeled(Role::ProgressIndicator, true, text.trim())
    });
    let big = line(ui, &big, theme::bold(18.0), color, 90.0);
    let mut edge = inner.right() - big.size().x;
    draw_line(ui.painter(), edge, top, big);
    for (count, words, color) in [
        (
            progress.warnings,
            [
                tr!("предупреждение", "warning"),
                tr!("предупреждения", "warnings"),
                tr!("предупреждений", "warnings"),
            ],
            YELLOW,
        ),
        (
            progress.errors,
            [
                tr!("ошибка", "error"),
                tr!("ошибки", "errors"),
                tr!("ошибок", "errors"),
            ],
            RED,
        ),
    ] {
        if count > 0 {
            let [one, few, many] = words;
            let text = plural(count, one, few, many);
            let text = line(ui, &text, theme::sans(11.5), color, 160.0);
            edge -= text.size().x + 12.0;
            draw_line(ui.painter(), edge, top, text);
        }
    }
    let title = line(
        ui,
        &title,
        theme::bold(14.0),
        TEXT_BRIGHT,
        edge - left - 12.0,
    );
    draw_line(ui.painter(), left, top, title);
    let right = line(ui, &right, theme::sans(12.0), TEXT_DIM, inner.width() / 2.0);
    let edge = inner.right() - right.size().x;
    draw_line(ui.painter(), edge, bottom, right);
    let width = edge - inner.left() - 12.0;
    let detail = line(ui, &detail, theme::sans(12.0), TEXT, width);
    draw_line(ui.painter(), inner.left(), bottom, detail);
}

/// `1:05`
fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

impl ConsoleView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        let mut full = ui.max_rect();
        if model.tasks.running.is_some() || model.tasks.last.is_some() {
            let top = full.with_max_y(full.top() + PROGRESS);
            full.min.y = top.bottom();
            area(ui, "build-progress", top, |ui| progress(ui, &model.tasks));
        }
        let bar = Rect::from_min_size(full.min, vec2(full.width(), BAR));
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, (1.0, BORDER));
        let count = model.console.lines.len();
        let mut to_end = false;
        area(ui, "console-bar", bar.shrink2(vec2(10.0, 0.0)), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let clear =
                    Button::icon(icons::TRASH_2, tr!("Очистить консоль", "Clear the console"))
                        .small();
                if clear
                    .enabled(count > 0)
                    .hint(ui, tr!("Очистить консоль", "Clear the console"))
                    .clicked()
                {
                    model.console.clear();
                    self.selection = Selection::default();
                }
                let end = Button::icon(
                    icons::ARROW_DOWN_TO_LINE,
                    tr!("Следить за выводом", "Follow the output"),
                )
                .small();
                let hint = if self.at_end {
                    tr!(
                        "Новый вывод прокручивается сам. Чтобы остановить, прокрутите вверх",
                        "New output scrolls by itself. To stop it, scroll up"
                    )
                } else {
                    tr!("К концу вывода", "To the end of the output")
                };
                to_end = end.on(self.at_end && count > 0).hint(ui, hint).clicked();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let mut text = trf!("{} строк", "{} lines", with_spaces(count));
                    if count >= MAX_LINES {
                        text = trf!(
                            "{text} (показаны последние {})",
                            "{text} (the last {} are shown)",
                            with_spaces(MAX_LINES)
                        );
                    }
                    ui.label(RichText::new(text).size(11.0).color(TEXT_DIM));
                });
            });
        });
        let body = full.with_min_y(bar.bottom());
        area(ui, "console-body", body, |ui| {
            if model.console.lines.is_empty() {
                let text = tr!(
                    "Здесь появится вывод сборки. Нажмите Build или Run.",
                    "The build output will appear here. Click Build or Run."
                );
                self.at_end = true;
                return empty_state(ui, text, |_| {});
            }
            let view = LineView {
                id: Id::unique("console"),
                name: tr!("Вывод сборки", "Build output"),
                row_height: 18.0,
                font_size: FONT,
                numbers: false,
                follow: true,
                scroll_to_end: to_end,
                scroll_to: None,
                side: None,
                actions: None,
            };
            self.at_end = view.show(ui, &model.console, &mut self.selection);
        });
    }
}
