//! A file, read-only.

use eframe::egui::{
    Align, Id, Label, Layout, Rect, RichText, Ui, text::LayoutJob, text::TextFormat, vec2,
};

use super::icons;
use super::lines::{LineView, Lines, Selection};
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::text::highlight::Document;

const BAR: f32 = 28.0;
const FONT: f32 = 12.5;

/// Colours a line of a document.
pub fn layout_line(document: &Document, line: usize, font_size: f32, job: &mut LayoutJob) {
    for (text, token) in document.pieces(line) {
        let format = TextFormat {
            font_id: theme::mono(font_size),
            color: theme::token_color(token),
            ..Default::default()
        };
        job.append(text, 0.0, format);
    }
}

impl Lines for Document {
    fn count(&self) -> usize {
        self.lines.len()
    }

    fn text(&self, line: usize) -> &str {
        &self.text[self.lines[line].clone()]
    }

    fn layout(&self, line: usize) -> LayoutJob {
        let mut job = LayoutJob {
            break_on_newline: false,
            ..Default::default()
        };
        job.wrap.max_width = f32::INFINITY;
        layout_line(self, line, FONT, &mut job);
        job
    }

    fn longest(&self) -> usize {
        // Tabs are drawn wider than one character.
        let tabs = self.text.contains('\t');
        if tabs {
            self.longest_line * 2
        } else {
            self.longest_line
        }
    }
}

pub fn size_text(size: u64) -> String {
    match size {
        0..1024 => format!("{size} Б"),
        1024..1_048_576 => format!("{:.1} КБ", size as f64 / 1024.0),
        _ => format!("{:.1} МБ", size as f64 / 1_048_576.0),
    }
}

/// `12 345`
pub fn with_spaces(number: usize) -> String {
    let digits = number.to_string();
    let mut result = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            result.push('\u{a0}');
        }
        result.push(digit);
    }
    result
}

pub fn show(ui: &mut Ui, model: &mut Model, selection: &mut Selection) {
    let reveal = model.viewer.take_reveal();
    if let Some((line, range)) = &reveal {
        *selection = Selection::within(*line, range.clone());
    }
    let Some(tab) = model.viewer.active_file() else {
        return;
    };
    let full = ui.max_rect();
    let bar = Rect::from_min_size(full.min, vec2(full.width(), BAR));
    let mut open = false;
    ui.painter()
        .hline(bar.x_range(), bar.bottom() - 0.5, (1.0, BORDER));
    let root = model.project.path().unwrap_or("");
    let relative = tab
        .path
        .strip_prefix(root)
        .unwrap_or(&tab.path)
        .trim_start_matches(['/', '\\']);
    area(ui, "file-bar", bar.shrink2(vec2(10.0, 0.0)), |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button = Button::icon(icons::EXTERNAL_LINK, "Открыть в программе по умолчанию");
            open = button
                .small()
                .hint(ui, "Открыть в программе по умолчанию")
                .clicked();
            let small = |text: String| RichText::new(text).size(11.0).color(TEXT_DIM);
            if !tab.loading && tab.error.is_none() {
                let mut text = size_text(tab.size);
                if !tab.binary {
                    let count = with_spaces(tab.document.lines.len());
                    text = format!("{count} строк · {text}");
                }
                ui.label(small(text));
            }
            let read_only = ui.label(small("только чтение ·".into()));
            read_only.on_hover_text("StudioLite не редактирует файлы");
            ui.label(
                RichText::new(icons::LOCK)
                    .font(theme::icon_font(12.0))
                    .color(TEXT_DIM),
            );
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let path = RichText::new(relative).size(12.0).color(TEXT_DIM);
                ui.add(Label::new(path).truncate()).on_hover_text(&tab.path);
            });
        });
    });

    let mut body = full.with_min_y(bar.bottom());
    if tab.truncated {
        let notice = Rect::from_min_size(body.min, vec2(body.width(), 26.0));
        body.min.y = notice.bottom();
        ui.painter().rect_filled(notice, 0.0, BG_BANNER);
        let text =
            "Файл большой: показано только начало. Целиком откройте его во внешней программе.";
        let galley = line(ui, text, theme::sans(12.0), YELLOW, notice.width() - 20.0);
        draw_line(
            ui.painter(),
            notice.left() + 10.0,
            notice.center().y,
            galley,
        );
    }
    area(ui, "file-body", body, |ui| {
        if let Some(error) = &tab.error {
            empty_state(ui, "", |ui| {
                ui.colored_label(RED, error);
            });
        } else if tab.binary {
            empty_state(
                ui,
                "Это не текстовый файл — показать его нельзя.",
                |ui| {
                    ui.add_space(8.0);
                    let button = Button::text("Открыть в системе").with_icon(icons::EXTERNAL_LINK);
                    open |= button.outlined().show(ui).clicked();
                },
            );
        } else if tab.loading && tab.document.lines.is_empty() {
            empty_state(ui, "Загрузка…", |_| {});
        } else {
            let view = LineView {
                id: Id::unique(("file", &tab.path)),
                name: &tab.name,
                row_height: 19.0,
                font_size: FONT,
                numbers: true,
                follow: false,
                scroll_to_end: false,
                scroll_to: reveal.map(|(line, range)| (line, range.end)),
            };
            view.show(ui, tab.document.as_ref(), selection);
        }
    });
    let path = tab.path.clone();
    if open {
        model.open_in_system(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_numbers_and_sizes() {
        assert_eq!(with_spaces(12), "12");
        assert_eq!(with_spaces(1_234_567), "1\u{a0}234\u{a0}567");
        assert_eq!(size_text(100), "100 Б");
        assert_eq!(size_text(1536), "1.5 КБ");
        assert_eq!(size_text(3 << 20), "3.0 МБ");
    }
}
