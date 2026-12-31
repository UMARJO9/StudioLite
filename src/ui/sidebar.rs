//! The sidebar: the files of the project under a header with their buttons.

use eframe::egui::{Rect, Role, Sense, Ui, WidgetInfo, vec2};

use super::theme::{self, *};
use super::tree;
use super::widgets::*;
use crate::model::Model;

pub const HEADER: f32 = 28.0;

pub fn show(ui: &mut Ui, model: &mut Model) {
    let name = tr!("Проект", "Project");
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, BG_PANEL);
    let header = Rect::from_min_size(full.min, vec2(full.width(), HEADER));
    let response = ui.allocate_rect(header, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Heading, true, name));
    let y = header.center().y;
    let font = theme::bold(11.0);
    let title = line(ui, &name.to_uppercase(), font, TEXT_DIM, 200.0);
    let end = draw_line(ui.painter(), header.left() + 12.0, y, title);
    ui.painter()
        .hline(full.x_range(), header.bottom() - 0.5, (1.0, BORDER));

    let buttons = header
        .with_min_x(end + 4.0)
        .with_max_x(header.right() - 6.0);
    area(ui, "sidebar-buttons", buttons, |ui| {
        let layout = eframe::egui::Layout::right_to_left(eframe::egui::Align::Center);
        ui.with_layout(layout, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            tree::buttons(ui, model);
        });
    });
    let body = full.with_min_y(header.bottom());
    area(ui, "sidebar-body", body, |ui| tree::show(ui, model));
}
