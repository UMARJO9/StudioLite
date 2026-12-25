//! Draws the parsed Markdown of a chat answer.

use eframe::egui::{
    Color32, Frame, Label, Margin, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};

use super::theme::{self, *};
use super::viewer::layout_line;
use super::widgets::copy_button;
use crate::text::highlight::Document;
use crate::text::markdown::{Block, Inline, Side, Style, Table};

/// Answers are read, not skimmed: larger than the rest of the interface.
pub const SIZE: f32 = 14.0;
pub const LINE_HEIGHT: f32 = 22.0;

fn layout(inline: &Inline, heading: bool, width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    for (style, text) in inline {
        let mut format = TextFormat {
            font_id: if heading {
                theme::bold(16.0)
            } else {
                theme::sans(SIZE)
            },
            color: TEXT_BRIGHT,
            line_height: Some(LINE_HEIGHT),
            ..Default::default()
        };
        match style {
            Style::Plain => {}
            Style::Bold => format.font_id = theme::bold(format.font_id.size),
            Style::Italic => format.italics = true,
            Style::Link => format.color = BLUE,
            Style::Code => {
                format.font_id = theme::mono(12.5);
                format.color = CODE;
                format.background = BG_PANEL;
                format.expand_bg = 1.0;
                format.valign = eframe::egui::Align::Center;
            }
        }
        job.append(text, 0.0, format);
    }
    job
}

fn text(ui: &mut Ui, inline: &Inline, heading: bool) {
    let job = layout(inline, heading, ui.available_width());
    ui.add(Label::new(job).wrap().selectable(true));
}

pub fn show(ui: &mut Ui, blocks: &[Block]) {
    ui.spacing_mut().item_spacing.y = 10.0;
    for (index, block) in blocks.iter().enumerate() {
        match block {
            Block::Paragraph(inline) => text(ui, inline, false),
            Block::Heading(inline) => {
                if index > 0 {
                    ui.add_space(6.0);
                }
                text(ui, inline, true);
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for (number, item) in items.iter().enumerate() {
                        list_item(ui, ordered.then_some(start + number), item);
                    }
                });
            }
            Block::Quote(inline) => {
                let frame = Frame::new().inner_margin(Margin {
                    left: 12,
                    ..Margin::ZERO
                });
                let rect = frame.show(ui, |ui| text(ui, inline, false)).response.rect;
                let stroke = Stroke::new(3.0, BORDER_STRONG);
                ui.painter()
                    .vline(rect.left() + 1.5, rect.y_range(), stroke);
            }
            Block::Rule => {
                let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 9.0));
                ui.painter()
                    .hline(rect.x_range(), rect.center().y, (1.0, BORDER));
            }
            Block::Table(content) => table(ui, index, content),
            Block::Code { language, document } => code(ui, index, language, document),
        }
    }
}

/// Widths of the columns: as wide as the contents if they fit, otherwise the long ones wrap,
/// but no column gets narrower than its longest word.
fn column_widths(natural: &[f32], least: &[f32], available: f32) -> Vec<f32> {
    let wanted: f32 = natural.iter().sum();
    if wanted <= available {
        return natural.to_vec();
    }
    let needed: f32 = least.iter().sum();
    let share = ((available - needed) / (wanted - needed).max(1.0)).max(0.0);
    let widths = natural.iter().zip(least);
    widths.map(|(n, l)| l + (n - l) * share).collect()
}

fn table(ui: &mut Ui, index: usize, table: &Table) {
    const PADDING: eframe::egui::Vec2 = vec2(10.0, 5.0);
    /// Longer words (paths, links) are broken.
    const MAX_WORD: f32 = 180.0;

    let cell = |inline: &Inline, header: bool, width: f32| {
        let mut job = layout(inline, false, width);
        if header {
            for section in &mut job.sections {
                section.format.font_id = theme::bold(SIZE);
            }
        }
        ui.painter().layout_job(job)
    };
    let rows = || {
        let body = table.rows.iter().map(|row| (row, false));
        std::iter::once((&table.header, true)).chain(body)
    };
    let mut natural = vec![0.0_f32; table.columns.len()];
    let mut least = natural.clone();
    for (row, header) in rows() {
        for (column, inline) in row.iter().enumerate() {
            let width = cell(inline, header, f32::INFINITY).size().x.ceil();
            natural[column] = natural[column].max(width);
            for (style, text) in inline {
                let words = text.split_whitespace();
                if let Some(word) = words.max_by_key(|word| word.chars().count()) {
                    let word = vec![(*style, word.to_string())];
                    let width = cell(&word, header, f32::INFINITY).size().x.ceil();
                    least[column] = least[column].max(width.min(MAX_WORD));
                }
            }
        }
    }
    let gaps = PADDING.x * 2.0 * table.columns.len() as f32;
    let widths = column_widths(&natural, &least, ui.available_width() - gaps);

    let rows: Vec<Vec<_>> = rows()
        .map(|(row, header)| {
            let cells = row.iter().zip(&widths);
            cells.map(|(c, width)| cell(c, header, *width)).collect()
        })
        .collect();
    let height = |row: &Vec<std::sync::Arc<eframe::egui::Galley>>| {
        let tallest = row.iter().map(|c| c.size().y).fold(LINE_HEIGHT, f32::max);
        (tallest + PADDING.y * 2.0).ceil()
    };
    let heights: Vec<f32> = rows.iter().map(height).collect();
    let size = vec2(widths.iter().sum::<f32>() + gaps, heights.iter().sum());

    ScrollArea::horizontal().id_salt(index).show(ui, |ui| {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let header = rect.with_max_y(rect.top() + heights[0]);
        ui.painter().rect_filled(rect, 6.0, BG_CODE);
        ui.painter().rect_filled(header, 6.0, BG_PANEL);
        let mut top = rect.top();
        for (number, (row, height)) in rows.into_iter().zip(&heights).enumerate() {
            if number > 0 {
                ui.painter().hline(rect.x_range(), top, (1.0, BORDER));
            }
            let mut left = rect.left();
            for ((galley, width), side) in row.into_iter().zip(&widths).zip(&table.columns) {
                if left > rect.left() {
                    let line = top..=top + height;
                    ui.painter().vline(left, line, (1.0, BORDER));
                }
                let free = (width - galley.size().x).max(0.0);
                let shift = match side {
                    Side::Left => 0.0,
                    Side::Center => (free / 2.0).round(),
                    Side::Right => free,
                };
                if !galley.is_empty() {
                    let at = pos2(left + shift, top) + PADDING;
                    let place = Rect::from_min_size(at, galley.size());
                    ui.put(place, Label::new(galley).selectable(true));
                }
                left += width + PADDING.x * 2.0;
            }
            top += height;
        }
        let stroke = Stroke::new(1.0, BORDER_STRONG);
        ui.painter()
            .rect_stroke(rect, 6.0, stroke, StrokeKind::Inside);
    });
}

fn list_item(ui: &mut Ui, number: Option<usize>, item: &Inline) {
    let frame = Frame::new().inner_margin(Margin {
        left: 22,
        ..Margin::ZERO
    });
    let rect = frame.show(ui, |ui| text(ui, item, false)).response.rect;
    let y = rect.top() + LINE_HEIGHT / 2.0;
    match number {
        None => {
            ui.painter()
                .circle_filled(pos2(rect.left() + 11.0, y), 2.2, TEXT);
        }
        Some(number) => {
            let align = eframe::egui::Align2::RIGHT_CENTER;
            let font = theme::sans(SIZE);
            ui.painter().text(
                pos2(rect.left() + 17.0, y),
                align,
                format!("{number}."),
                font,
                TEXT,
            );
        }
    }
}

fn code(ui: &mut Ui, index: usize, language: &str, document: &Document) {
    let frame = Frame::new()
        .fill(BG_CODE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(6);
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        let bar = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 26.0));
        let top = eframe::egui::CornerRadius {
            nw: 6,
            ne: 6,
            sw: 0,
            se: 0,
        };
        ui.painter().rect_filled(bar.shrink(0.5), top, BG_PANEL);
        ui.allocate_ui(bar.size(), |ui| {
            ui.horizontal_centered(|ui| {
                ui.add_space(10.0);
                let language = if language.is_empty() {
                    tr!("код", "code")
                } else {
                    language
                };
                ui.label(RichText::new(language).size(11.0).color(TEXT_DIM));
                let layout = eframe::egui::Layout::right_to_left(eframe::egui::Align::Center);
                ui.with_layout(layout, |ui| {
                    ui.add_space(3.0);
                    let id = ui.scope_id().with("copy");
                    copy_button(
                        ui,
                        tr!("Копировать код", "Copy the code"),
                        id,
                        || document.text.clone(),
                    );
                });
            })
        });
        ScrollArea::horizontal().id_salt(index).show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin {
                    left: 10,
                    right: 10,
                    top: 8,
                    bottom: 10,
                })
                .show(ui, |ui| {
                    let mut job = LayoutJob::default();
                    for line in 0..document.lines.len() {
                        if line > 0 {
                            let format = TextFormat {
                                font_id: theme::mono(12.0),
                                color: Color32::TRANSPARENT,
                                ..Default::default()
                            };
                            job.append("\n", 0.0, format);
                        }
                        layout_line(document, line, 12.0, &mut job);
                    }
                    ui.add(Label::new(job).extend().selectable(true));
                });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::column_widths;

    #[test]
    fn long_columns_give_way_to_short_ones() {
        let natural = [50.0, 450.0];
        let least = [50.0, 100.0];
        assert_eq!(column_widths(&natural, &least, 600.0), natural);
        assert_eq!(column_widths(&natural, &least, 300.0), [50.0, 250.0]);
        // Too narrow even so: the table is scrolled.
        assert_eq!(column_widths(&natural, &least, 100.0), least);
    }
}
