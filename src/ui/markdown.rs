//! Draws the parsed Markdown of a chat answer.

use eframe::egui::{
    Color32, Frame, Label, Margin, RichText, ScrollArea, Stroke, Ui, pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};

use super::icons;
use super::theme::{self, *};
use super::viewer::layout_line;
use super::widgets::Button;
use crate::text::highlight::Document;
use crate::text::markdown::{Block, Inline, Style};

const LINE_HEIGHT: f32 = 20.0;

fn layout(inline: &Inline, heading: bool, width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    for (style, text) in inline {
        let mut format = TextFormat {
            font_id: if heading {
                theme::bold(15.0)
            } else {
                theme::sans(TEXT_SIZE)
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
                format.font_id = theme::mono(12.0);
                format.background = BG_INPUT;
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
    ui.spacing_mut().item_spacing.y = 8.0;
    for (index, block) in blocks.iter().enumerate() {
        match block {
            Block::Paragraph(inline) => text(ui, inline, false),
            Block::Heading(inline) => {
                if index > 0 {
                    ui.add_space(4.0);
                }
                text(ui, inline, true);
            }
            Block::List { ordered, items } => {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    for (number, item) in items.iter().enumerate() {
                        list_item(ui, ordered.then_some(number + 1), item);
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
            Block::Code { language, document } => code(ui, index, language, document),
        }
    }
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
            let font = theme::sans(TEXT_SIZE);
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
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new(language).size(11.0).color(TEXT_DIM));
            let layout = eframe::egui::Layout::right_to_left(eframe::egui::Align::Center);
            ui.with_layout(layout, |ui| {
                ui.add_space(3.0);
                let copy = Button::icon(icons::COPY, "Копировать код").small();
                if copy.color(TEXT_DIM).hint(ui, "Копировать код").clicked() {
                    ui.ctx().copy_text(document.text.clone());
                }
            });
        });
        ScrollArea::horizontal().id_salt(index).show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin {
                    left: 10,
                    right: 10,
                    top: 2,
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
