//! The settings window.

use eframe::egui::{
    Align, Frame, Id, Key, Label, Layout, Margin, Modal, Modifiers, RichText, ScrollArea, TextEdit,
    Ui, vec2,
};

use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::backend::paths::{Place, Status};
use crate::model::Model;

const WIDTH: f32 = 680.0;

/// The name of a field and what it is for.
fn describe(place: Place) -> (&'static str, &'static str) {
    match place {
        Place::Sdk => ("Android SDK", "папка с platform-tools и platforms"),
        Place::Java => (
            "JDK (Java)",
            "папка JDK или Android Studio, ею собирает Gradle",
        ),
        Place::Git => ("git", "программа git"),
        Place::Adb => ("adb", "если он лежит отдельно от SDK"),
        Place::Emulator => ("Эмулятор", "если он лежит отдельно от SDK"),
        Place::Avds => ("Папка эмуляторов", "где лежат созданные AVD"),
        Place::GradleHome => ("Папка Gradle", "загрузки и кеш, обычно .gradle"),
        Place::Chat => ("Программа чата", "имя программы или путь к ней"),
    }
}

pub fn show(ui: &mut Ui, model: &mut Model) {
    if !model.settings_window.open {
        return;
    }
    model.check_settings();
    let screen = ui.ctx().content_rect();
    let frame = Frame::popup(ui.style()).inner_margin(Margin::ZERO);
    let modal = Modal::new(Id::unique("settings")).frame(frame);
    let modal = modal.show(ui.ctx(), |ui| {
        ui.set_width(WIDTH.min(screen.width() - 40.0));
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        Frame::new().inner_margin(16).show(ui, |ui| {
            ui.label(
                RichText::new("Настройки путей")
                    .font(theme::bold(16.0))
                    .color(TEXT_BRIGHT),
            );
            let text = "Обычно всё находится само. Заполните только то, что лежит в другом месте.";
            ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
        });
        let line = |ui: &Ui| {
            let y = ui.min_rect().bottom();
            ui.painter()
                .hline(ui.max_rect().x_range(), y, (1.0, BORDER));
        };
        line(ui);
        ScrollArea::vertical()
            .max_height((screen.height() - 190.0).max(120.0))
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for place in Place::ALL {
                            field(ui, model, place);
                        }
                    });
            });
        line(ui);
        let mut close = false;
        Frame::new().inner_margin(12).show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let window = &model.settings_window;
                let save = Button::text("Сохранить")
                    .primary()
                    .busy(window.checking)
                    .enabled(window.can_save());
                if save.show(ui).clicked() {
                    model.save_settings();
                }
                close = Button::text("Закрыть").outlined().show(ui).clicked();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let version = concat!("StudioLite ", env!("CARGO_PKG_VERSION"));
                    ui.label(RichText::new(version).size(12.0).color(TEXT_DIM));
                });
            });
        });
        close
    });
    // The window is placed by its former size, which is not known at first.
    let shift = modal.response.rect.center() - screen.center();
    if shift.length() > 1.0 {
        ui.ctx().request_repaint();
    }
    let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    // A click past the window must not lose what has been typed.
    let outside = modal.backdrop_response.clicked() && !model.settings_window.changed();
    if modal.inner || escape || outside {
        model.close_settings();
    }
}

fn field(ui: &mut Ui, model: &mut Model, place: Place) {
    let (name, about) = describe(place);
    let window = &mut model.settings_window;
    let status = window.statuses.get(&place).cloned();
    let label = ui
        .horizontal(|ui| {
            let label = ui.label(RichText::new(name).color(TEXT_BRIGHT));
            ui.label(RichText::new(about).size(11.0).color(TEXT_DIM));
            label
        })
        .inner;
    let mut pick = false;
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 28.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            let choose = format!("Выбрать: {name}");
            pick = Button::icon(icons::FOLDER_OPEN, &choose)
                .hint(ui, "Выбрать…")
                .clicked();
            let text = window.draft.entry(place).or_default();
            let clear = format!("Очистить: {name}");
            let clear = Button::icon(icons::X, &clear).enabled(!text.is_empty());
            if clear.hint(ui, "Очистить — искать самостоятельно").clicked()
            {
                text.clear();
            }
            let hint = match &status {
                Some(Status::Found(path, _)) => path,
                _ => "искать автоматически",
            };
            let edit = TextEdit::singleline(text)
                .hint_text(hint)
                .margin(vec2(7.0, 5.0))
                .desired_width(f32::INFINITY);
            ui.add(edit).labelled_by(label.id);
        },
    );
    let (icon, color, text) = match &status {
        None => (icons::INFO, TEXT_DIM, "проверяем…".to_string()),
        Some(Status::Chosen(path)) => (icons::CIRCLE_CHECK, GREEN, path.clone()),
        Some(Status::Found(_, how)) => (icons::CIRCLE_CHECK, TEXT_DIM, format!("найдено: {how}")),
        Some(Status::Missing(text)) => (icons::CIRCLE_ALERT, YELLOW, text.to_string()),
        Some(Status::Wrong(text)) => (icons::CIRCLE_X, RED, text.clone()),
    };
    ui.horizontal(|ui| {
        let icon = RichText::new(icon).font(theme::icon_font(12.0));
        ui.label(icon.color(color));
        ui.add(Label::new(RichText::new(text).size(11.0).color(color)).truncate());
    });
    ui.add_space(6.0);
    if pick {
        model.pick_path(place);
    }
}
