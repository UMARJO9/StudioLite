//! Draws the changes of a file: removed lines red, added lines green.

use eframe::egui::{Color32, Frame, Label, Margin, RichText, Stroke, Ui, pos2, vec2};

use super::theme::{self, *};
use super::widgets::*;
use crate::text::diff::{Change, Diff};

const NUMBERS: f32 = 38.0;
const FONT: f32 = 11.5;

/// Shows at most `max_lines` lines. Returns whether some were left out because of that.
pub fn show(ui: &mut Ui, diff: &Diff, max_lines: usize) -> bool {
    let total: usize = diff.hunks.iter().map(|hunk| hunk.lines.len()).sum();
    // One line less is not worth a button.
    let mut left = if total <= max_lines + 2 {
        total
    } else {
        max_lines
    };
    let frame = Frame::new()
        .fill(BG_CODE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(0, 4));
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.set_width(ui.available_width());
        for (index, hunk) in diff.hunks.iter().enumerate() {
            if left == 0 {
                break;
            }
            if index > 0 {
                separator(ui);
            }
            let (mut old, mut new) = (hunk.old_start, hunk.new_start);
            for (change, text) in hunk.lines.iter().take(left) {
                let number = if *change == Change::Removed { old } else { new };
                row(ui, *change, number, text);
                old += usize::from(*change != Change::Added);
                new += usize::from(*change != Change::Removed);
            }
            left = left.saturating_sub(hunk.lines.len());
        }
        if diff.cut && total <= max_lines + 2 {
            separator(ui);
        }
    });
    total > max_lines + 2
}

fn separator(ui: &mut Ui) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 13.0));
    let dots = line(ui, "⋯", theme::mono(FONT), TEXT_DIM, 20.0);
    draw_line(
        ui.painter(),
        rect.left() + NUMBERS + 8.0,
        rect.center().y,
        dots,
    );
}

fn row(ui: &mut Ui, change: Change, number: usize, text: &str) {
    let (sign, color, fill) = match change {
        Change::Same => ("", TEXT, Color32::TRANSPARENT),
        Change::Added => ("+", GREEN, BG_ADDED),
        Change::Removed => ("−", RED, BG_REMOVED),
    };
    let background = ui.painter().add(eframe::egui::Shape::Noop);
    let margin = Margin {
        left: NUMBERS as i8 + 20,
        right: 8,
        top: 1,
        bottom: 1,
    };
    let response = Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let text = text.replace('\t', "    ");
        let text = if text.is_empty() { " ".into() } else { text };
        let text = RichText::new(text).font(theme::mono(FONT));
        let color = if change == Change::Same {
            TEXT
        } else {
            TEXT_BRIGHT
        };
        ui.add(Label::new(text.color(color)).wrap().selectable(true));
    });
    let rect = response.response.rect;
    let shape = eframe::egui::Shape::rect_filled(rect, 0.0, fill);
    ui.painter().set(background, shape);
    let y = rect.top() + 9.0;
    let galley = line(
        ui,
        &number.to_string(),
        theme::mono(10.0),
        TEXT_DIM,
        NUMBERS,
    );
    let left = rect.left() + NUMBERS - galley.size().x;
    draw_line(ui.painter(), left, y, galley);
    let sign = line(ui, sign, theme::mono(FONT), color, 10.0);
    draw_line(
        ui.painter(),
        pos2(rect.left() + NUMBERS + 8.0, y).x,
        y,
        sign,
    );
}

/// `+3 −1`, drawn from right to left. Returns where it starts.
pub fn counts(ui: &Ui, right: f32, y: f32, diff: &Diff) -> f32 {
    let mut x = right;
    for (sign, count, color) in [("−", diff.removed, RED), ("+", diff.added, GREEN)] {
        if count > 0 {
            let galley = line(
                ui,
                &format!("{sign}{count}"),
                theme::mono(11.0),
                color,
                80.0,
            );
            x -= galley.size().x;
            draw_line(ui.painter(), x, y, galley);
            x -= 6.0;
        }
    }
    x
}
