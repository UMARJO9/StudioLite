//! Output of the running or last task.

use eframe::egui::{Align, Color32, Id, Layout, Rect, RichText, Ui, text::LayoutJob, vec2};

use super::icons;
use super::lines::{LineView, Lines, Selection};
use super::theme::{self, *};
use super::viewer::with_spaces;
use super::widgets::*;
use crate::model::Model;
use crate::model::console::{Console, MAX_LINES};
use crate::text::console_level::Level;

const BAR: f32 = 28.0;
const FONT: f32 = 12.0;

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

impl ConsoleView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        let full = ui.max_rect();
        let bar = Rect::from_min_size(full.min, vec2(full.width(), BAR));
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, (1.0, BORDER));
        let count = model.console.lines.len();
        let mut to_end = false;
        area(ui, "console-bar", bar.shrink2(vec2(10.0, 0.0)), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let clear = Button::icon(icons::TRASH_2, "Очистить консоль").small();
                if clear
                    .enabled(count > 0)
                    .hint(ui, "Очистить консоль")
                    .clicked()
                {
                    model.console.clear();
                    self.selection = Selection::default();
                }
                let end = Button::icon(icons::ARROW_DOWN_TO_LINE, "Следить за выводом").small();
                let hint = if self.at_end {
                    "Новый вывод прокручивается сам. Чтобы остановить, прокрутите вверх"
                } else {
                    "К концу вывода"
                };
                to_end = end.on(self.at_end && count > 0).hint(ui, hint).clicked();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let mut text = format!("{} строк", with_spaces(count));
                    if count >= MAX_LINES {
                        text = format!("{text} (показаны последние {})", with_spaces(MAX_LINES));
                    }
                    ui.label(RichText::new(text).size(11.0).color(TEXT_DIM));
                });
            });
        });
        let body = full.with_min_y(bar.bottom());
        area(ui, "console-body", body, |ui| {
            if model.console.lines.is_empty() {
                let text = "Здесь появится вывод сборки. Нажмите Build или Run.";
                self.at_end = true;
                return empty_state(ui, text, |_| {});
            }
            let view = LineView {
                id: Id::unique("console"),
                name: "Вывод сборки",
                row_height: 18.0,
                font_size: FONT,
                numbers: false,
                follow: true,
                scroll_to_end: to_end,
                scroll_to: None,
                side: None,
            };
            self.at_end = view.show(ui, &model.console, &mut self.selection);
        });
    }
}
