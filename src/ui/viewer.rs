//! A file, read-only.

use std::hash::{DefaultHasher, Hash, Hasher};

use eframe::egui::{
    Align, Color32, Id, Label, Layout, Rect, RichText, Role, Sense, Ui, WidgetInfo,
    text::LayoutJob, text::TextFormat, vec2,
};

use super::icons;
use super::lines::{LineView, Lines, Selection, Side};
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::model::viewer::Authors;
use crate::text::git_blame::{Author, Blame};
use crate::text::highlight::Document;
use crate::text::time;

const BAR: f32 = 28.0;
const FONT: f32 = 12.5;
const AUTHORS: f32 = 210.0;
const DATE: f32 = 82.0;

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
        0..1024 => trf!("{size} Б", "{size} B"),
        1024..1_048_576 => trf!("{:.1} КБ", "{:.1} KB", size as f64 / 1024.0),
        _ => trf!("{:.1} МБ", "{:.1} MB", size as f64 / 1_048_576.0),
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

/// The same colour for the same person everywhere.
fn author_color(author: &Author) -> Color32 {
    if author.hash.is_none() {
        return TEXT_DIM;
    }
    let mut hasher = DefaultHasher::new();
    author.name.hash(&mut hasher);
    // Red would look like an error.
    let colors = LANES.iter().filter(|color| **color != RED);
    let index = hasher.finish() as usize % (LANES.len() - 1);
    colors.copied().nth(index).unwrap_or(TEXT)
}

/// Who wrote a line and how long ago; the whole story is in the hint.
fn author_tag(ui: &mut Ui, blame: &Blame, line_index: usize, rect: Rect, first: bool, now: i64) {
    let Some(author) = blame.line(line_index) else {
        return;
    };
    let name = match author.hash {
        Some(_) => &author.name,
        None => tr!("Не закоммичено", "Not committed"),
    };
    let id = Id::unique(("line-author", line_index));
    let response = ui.interact(rect, id, Sense::hover());
    let label = || format!("{}: {name}", line_index + 1);
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, label()));
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, BG_HOVER);
        ui.set_cursor_icon(eframe::egui::CursorIcon::Default);
    }
    let color = author_color(author);
    let bar = Rect::from_min_size(rect.min, vec2(3.0, rect.height()));
    ui.painter().rect_filled(bar, 0.0, color);
    // Every line is signed, but where a commit begins stands out.
    let begins = first || !blame.continues(line_index);
    let [bright, dim] = match begins {
        true => [color, TEXT_DIM],
        false => [color.gamma_multiply(0.45), TEXT_DIM.gamma_multiply(0.45)],
    };
    let y = rect.center().y;
    let font = theme::sans(11.0);
    let mut right = rect.right() - 4.0;
    if author.hash.is_some() && rect.width() > DATE * 1.8 {
        let date = line(
            ui,
            &time::relative(author.time, now),
            font.clone(),
            dim,
            DATE,
        );
        right -= date.size().x;
        draw_line(ui.painter(), right, y, date);
        right -= 8.0;
    }
    let left = rect.left() + 10.0;
    let name = line(ui, name, font, bright, right - left);
    draw_line(ui.painter(), left, y, name);

    response.on_hover_ui(|ui| {
        ui.set_max_width(420.0);
        let Some(hash) = &author.hash else {
            ui.label(tr!(
                "Эта строка изменена и ещё не попала в коммит.",
                "This line has been changed and is not in a commit yet."
            ));
            return;
        };
        ui.label(RichText::new(&author.name).strong().color(color));
        ui.label(&author.subject);
        let when = time::date_time(author.time);
        let short = hash.get(..8).unwrap_or(hash);
        ui.label(
            RichText::new(format!("{when} · {short}"))
                .size(11.0)
                .color(TEXT_DIM),
        );
    });
}

pub fn show(ui: &mut Ui, model: &mut Model, selection: &mut Selection) {
    model.load_authors();
    let shows_authors = model.shows_authors();
    let mut toggle = false;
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
            let button = Button::icon(
                icons::EXTERNAL_LINK,
                tr!(
                    "Открыть в программе по умолчанию",
                    "Open in the default program"
                ),
            );
            open = button
                .small()
                .hint(
                    ui,
                    tr!(
                        "Открыть в программе по умолчанию",
                        "Open in the default program"
                    ),
                )
                .clicked();
            if let Some(shown) = shows_authors.filter(|_| !tab.binary) {
                let button = Button::icon(icons::USER, tr!("Авторы строк", "Line authors"))
                    .small()
                    .on(shown);
                toggle = button
                    .hint(
                        ui,
                        tr!(
                            "Кто написал каждую строку (git blame)",
                            "Who wrote each line (git blame)"
                        ),
                    )
                    .clicked();
            }
            let small = |text: String| RichText::new(text).size(11.0).color(TEXT_DIM);
            if !tab.loading && tab.error.is_none() {
                let mut text = size_text(tab.size);
                if !tab.binary {
                    let count = with_spaces(tab.document.lines.len());
                    text = trf!("{count} строк · {text}", "{count} lines · {text}");
                }
                ui.label(small(text));
            }
            if shows_authors == Some(true)
                && let Authors::Missing(reason) = &tab.authors
            {
                let text = ui.label(small(
                    tr!("авторов строк в git нет ·", "git has no line authors ·").into(),
                ));
                text.on_hover_text(trf!(
                    "Скорее всего, файл ещё ни разу не попал в коммит.\n{reason}",
                    "The file has most likely never been committed.\n{reason}"
                ));
            }
            let read_only = ui.label(small(tr!("только чтение ·", "read only ·").into()));
            read_only.on_hover_text(tr!(
                "StudioLite не редактирует файлы",
                "StudioLite does not edit files"
            ));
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
        let text = tr!(
            "Файл большой: показано только начало. Целиком откройте его во внешней программе.",
            "The file is large: only the beginning is shown. Open it in another program \
                 to see all of it."
        );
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
                tr!(
                    "Это не текстовый файл — показать его нельзя.",
                    "This is not a text file, so it cannot be shown."
                ),
                |ui| {
                    ui.add_space(8.0);
                    let button = Button::text(tr!("Открыть в системе", "Open in the system"))
                        .with_icon(icons::EXTERNAL_LINK);
                    open |= button.outlined().show(ui).clicked();
                },
            );
        } else if tab.loading && tab.document.lines.is_empty() {
            empty_state(ui, tr!("Загрузка…", "Loading…"), |_| {});
        } else {
            let now = time::now_ms() / 1000;
            let draw = |ui: &mut Ui, line: usize, rect: Rect, first: bool| {
                if let Authors::Known(blame) = &tab.authors {
                    author_tag(ui, blame, line, rect, first, now);
                }
            };
            // The place is kept while git is thinking, or the text would jump.
            let missing = matches!(tab.authors, Authors::Missing(_));
            let side = (shows_authors == Some(true) && !missing).then(|| Side {
                width: AUTHORS.min(ui.available_width() * 0.3),
                draw: &draw,
            });
            let view = LineView {
                id: Id::unique(("file", &tab.path)),
                name: &tab.name,
                row_height: 19.0,
                font_size: FONT,
                numbers: true,
                follow: false,
                scroll_to_end: false,
                scroll_to: reveal.map(|(line, range)| (line, range.end)),
                side,
                actions: None,
            };
            view.show(ui, tab.document.as_ref(), selection);
        }
    });
    let path = tab.path.clone();
    if toggle {
        model.show_authors(shows_authors == Some(false));
    }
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
