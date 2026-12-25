//! Short messages in the corner of the window.

use std::time::{Duration, Instant};

use eframe::egui::{Align2, Area, Frame, Id, Label, Order, RichText, Stroke, Ui, vec2};

use super::icons;
use super::theme::{self, *};
use super::widgets::Button;
use crate::model::Model;
use crate::model::toasts::ToastKind;

pub fn show(ui: &Ui, model: &mut Model) {
    let Some(next) = model.toasts.next_expiry() else {
        return;
    };
    let wait = next.saturating_duration_since(Instant::now()) + Duration::from_millis(10);
    ui.ctx().request_repaint_after(wait);
    let mut dismissed = None;
    Area::new(Id::unique("toasts"))
        .order(Order::Foreground)
        .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -16.0))
        .show(ui.ctx(), |ui| {
            for (index, toast) in model.toasts.items.iter().enumerate() {
                let (icon, color) = match toast.kind {
                    ToastKind::Info => (icons::INFO, BLUE),
                    ToastKind::Success => (icons::CIRCLE_CHECK, GREEN),
                    ToastKind::Warning => (icons::CIRCLE_ALERT, YELLOW),
                    ToastKind::Error => (icons::CIRCLE_X, RED),
                };
                let frame = Frame::popup(ui.style())
                    .stroke(Stroke::new(1.0, color))
                    .inner_margin(10);
                frame.show(ui, |ui| {
                    ui.set_width(340.0);
                    ui.horizontal_top(|ui| {
                        ui.label(
                            RichText::new(icon)
                                .font(theme::icon_font(16.0))
                                .color(color),
                        );
                        let text = RichText::new(&toast.text).color(TEXT_BRIGHT);
                        ui.scope(|ui| {
                            ui.set_width(280.0);
                            ui.add(Label::new(text).wrap().selectable(true));
                        });
                        let close =
                            Button::icon(icons::X, tr!("Закрыть сообщение", "Close the message"))
                                .small();
                        if close.show(ui).clicked() {
                            dismissed = Some(index);
                        }
                    });
                });
            }
        });
    if let Some(index) = dismissed {
        model.toasts.items.remove(index);
    }
}
