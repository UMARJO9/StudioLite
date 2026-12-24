//! The window where a request is changed before it is sent again.

use eframe::egui::{
    Align, Frame, Id, Key, Label, Layout, Margin, Modal, Modifiers, RichText, ScrollArea, TextEdit,
    Ui, vec2,
};

use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::model::network::Draft;

const WIDTH: f32 = 700.0;

#[derive(Default)]
pub struct SendWindow {
    /// Some while the window is open.
    pub draft: Option<Draft>,
}

impl SendWindow {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        let screen = ui.ctx().content_rect();
        let frame = Frame::popup(ui.style()).inner_margin(Margin::ZERO);
        let modal = Modal::new(Id::unique("network-send")).frame(frame);
        let blocked = model.resend_blocked();
        // Close, or send.
        let modal = modal.show(ui.ctx(), |ui| {
            ui.set_width(WIDTH.min(screen.width() - 40.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
            let mut done = (false, false);
            Frame::new().inner_margin(16).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let title = RichText::new("Повтор запроса");
                    ui.label(title.font(theme::bold(16.0)).color(TEXT_BRIGHT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let button = Button::icon(icons::X, "Закрыть повтор запроса").small();
                        done.0 = button.hint(ui, "Закрыть").clicked();
                    });
                });
                let text = "Запрос уйдёт с этого компьютера, а не с устройства, и появится в \
                            списке вместе с ответом.";
                ui.add(Label::new(RichText::new(text).size(12.0).color(TEXT_DIM)).wrap());
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let method = TextEdit::singleline(&mut draft.method)
                        .margin(vec2(7.0, 5.0))
                        .desired_width(70.0);
                    let label = ui.add(method);
                    label.widget_info(|| labeled("Метод"));
                    let url = TextEdit::singleline(&mut draft.url)
                        .font(theme::mono(12.0))
                        .margin(vec2(7.0, 5.0))
                        .desired_width(f32::INFINITY);
                    ui.add(url).widget_info(|| labeled("Адрес запроса"));
                });
                ui.add_space(2.0);
                ui.label(RichText::new("Заголовки, по одному в строке").size(12.0));
                let height = (screen.height() - 330.0).clamp(160.0, 420.0);
                let scroll = ScrollArea::vertical().id_salt("send-fields");
                scroll.max_height(height).show(ui, |ui| {
                    let headers = TextEdit::multiline(&mut draft.headers)
                        .font(theme::mono(12.0))
                        .margin(vec2(7.0, 5.0))
                        .desired_rows(5)
                        .desired_width(f32::INFINITY);
                    ui.add(headers).widget_info(|| labeled("Заголовки запроса"));
                    ui.add_space(2.0);
                    ui.label(RichText::new("Тело").size(12.0));
                    match &draft.raw {
                        Some(raw) => {
                            let text = format!(
                                "Тело не текстовое ({} байт): оно уйдёт таким же, как было.",
                                raw.len()
                            );
                            ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
                        }
                        None => {
                            let body = TextEdit::multiline(&mut draft.body)
                                .font(theme::mono(12.0))
                                .margin(vec2(7.0, 5.0))
                                .desired_rows(7)
                                .desired_width(f32::INFINITY);
                            ui.add(body).widget_info(|| labeled("Тело запроса"));
                        }
                    }
                });
                ui.add_space(6.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let send = Button::text("Отправить").with_icon(icons::SEND).primary();
                    let hint = blocked.unwrap_or("Отправить запрос на сервер");
                    done.1 = send.enabled(blocked.is_none()).hint(ui, hint).clicked();
                    done.0 |= Button::text("Отмена").outlined().show(ui).clicked();
                    if let Some(reason) = blocked {
                        ui.label(RichText::new(reason).size(12.0).color(YELLOW));
                    }
                });
            });
            done
        });
        // The window is placed by its former size, which is not known at first.
        let shift = modal.response.rect.center() - screen.center();
        if shift.length() > 1.0 {
            ui.ctx().request_repaint();
        }
        let (close, send) = modal.inner;
        let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if send && let Some(draft) = self.draft.take() {
            model.send_request(draft);
        } else if close || escape {
            self.draft = None;
        }
    }
}

fn labeled(name: &str) -> eframe::egui::WidgetInfo {
    eframe::egui::WidgetInfo::labeled(eframe::egui::Role::TextInput, true, name)
}
