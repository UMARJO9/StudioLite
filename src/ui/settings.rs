//! The settings window.

use eframe::egui::{
    Align, Frame, Id, Key, Label, Layout, Margin, Modal, Modifiers, RichText, ScrollArea, TextEdit,
    Ui, vec2,
};

use super::downloads;
use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::backend::paths::{Place, Status};
use crate::model::Model;
use crate::model::downloads::Page;
use crate::text::lang::Lang;

const WIDTH: f32 = 680.0;
/// All pages are equally high, so that the window does not jump.
const PAGE: f32 = 640.0;

/// The name of a field and what it is for.
fn describe(place: Place) -> (&'static str, &'static str) {
    match place {
        Place::Sdk => (
            "Android SDK",
            tr!(
                "папка с platform-tools и platforms",
                "the folder with platform-tools and platforms"
            ),
        ),
        Place::Java => (
            "JDK (Java)",
            tr!(
                "папка JDK или Android Studio, ею собирает Gradle",
                "the folder of a JDK or Android Studio, Gradle builds with it"
            ),
        ),
        Place::Git => ("git", tr!("программа git", "the git program")),
        Place::Adb => (
            "adb",
            tr!(
                "если он лежит отдельно от SDK",
                "if it is not inside the SDK"
            ),
        ),
        Place::Emulator => (
            tr!("Эмулятор", "Emulator"),
            tr!(
                "если он лежит отдельно от SDK",
                "if it is not inside the SDK"
            ),
        ),
        Place::Avds => (
            tr!("Папка эмуляторов", "Emulator folder"),
            tr!("где лежат созданные AVD", "where the created AVDs are"),
        ),
        Place::GradleHome => (
            tr!("Папка Gradle", "Gradle folder"),
            tr!(
                "загрузки и кеш, обычно .gradle",
                "downloads and cache, usually .gradle"
            ),
        ),
        Place::Chat => (
            tr!("Программа чата", "Chat program"),
            tr!(
                "имя программы или путь к ней",
                "the program's name or its path"
            ),
        ),
    }
}

pub fn show(ui: &mut Ui, model: &mut Model) {
    if !model.settings_window.open {
        return;
    }
    model.check_settings();
    model.load_downloads();
    let screen = ui.ctx().content_rect();
    let frame = Frame::popup(ui.style()).inner_margin(Margin::ZERO);
    let modal = Modal::new(Id::unique("settings")).frame(frame);
    let modal = modal.show(ui.ctx(), |ui| {
        ui.set_width(WIDTH.min(screen.width() - 40.0));
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        Frame::new().inner_margin(16).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr!("Настройки", "Settings"))
                        .font(theme::bold(16.0))
                        .color(TEXT_BRIGHT),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    language(ui, model);
                });
            });
        });
        let line = |ui: &Ui| {
            let y = ui.min_rect().bottom();
            ui.painter()
                .hline(ui.max_rect().x_range(), y, (1.0, BORDER));
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(8.0);
            for (page, title) in downloads::pages() {
                if page_tab(ui, title, model.settings_window.page == page) {
                    model.show_downloads(page);
                }
            }
        });
        line(ui);
        let height = (screen.height() - 190.0).clamp(120.0, PAGE);
        if model.settings_window.page == Page::Paths {
            ScrollArea::vertical()
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    Frame::new()
                    .inner_margin(Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
            let text = tr!(
                "Обычно всё находится само. Заполните только то, что лежит в другом месте.",
                "Everything is usually found by itself. Fill in only what is in a different \
                 place."
            );
            ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
                        ui.add_space(6.0);
                        for place in Place::ALL {
                            field(ui, model, place);
                        }
                    });
                });
        } else {
            downloads::show(ui, model, height);
        }
        line(ui);
        let mut close = false;
        Frame::new().inner_margin(12).show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let window = &model.settings_window;
                let save = Button::text(tr!("Сохранить", "Save"))
                    .primary()
                    .busy(window.checking)
                    .enabled(window.can_save());
                if save.show(ui).clicked() {
                    model.save_settings();
                }
                close = Button::text(tr!("Закрыть", "Close"))
                    .outlined()
                    .show(ui)
                    .clicked();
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

/// From right to left. Takes effect at once, without saving.
fn language(ui: &mut Ui, model: &mut Model) {
    // Languages are named in themselves: they are looked for by those who read no other.
    for (language, name) in [
        (Some(Lang::Russian), "Русский"),
        (Some(Lang::English), "English"),
        (None, tr!("Как в системе", "Same as the system")),
    ] {
        let button = Button::text(name).small().outlined();
        if button.on(model.language == language).show(ui).clicked() {
            model.set_language(language);
        }
    }
    ui.label(RichText::new(tr!("Язык", "Language")).color(TEXT_DIM));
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
    let mut list = None;
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 28.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            let choose = trf!("Выбрать: {name}", "Choose: {name}");
            pick = Button::icon(icons::FOLDER_OPEN, &choose)
                .hint(ui, tr!("Выбрать…", "Choose…"))
                .clicked();
            let page = match place {
                Place::Sdk => Some(Page::Sdk),
                Place::Java => Some(Page::Java),
                _ => None,
            };
            if page.is_some() {
                let name = trf!("Список для скачивания: {name}", "List to download: {name}");
                let button = Button::icon(icons::DOWNLOAD, &name);
                if button.hint(ui, tr!("Скачать…", "Download…")).clicked() {
                    list = page;
                }
            }
            let text = window.draft.entry(place).or_default();
            let clear = trf!("Очистить: {name}", "Clear: {name}");
            let clear = Button::icon(icons::X, &clear).enabled(!text.is_empty());
            if clear
                .hint(
                    ui,
                    tr!(
                        "Очистить — искать самостоятельно",
                        "Clear to find it automatically"
                    ),
                )
                .clicked()
            {
                text.clear();
            }
            let hint = match &status {
                Some(Status::Found(path, _)) => path,
                _ => tr!("искать автоматически", "find automatically"),
            };
            let edit = TextEdit::singleline(text)
                .hint_text(hint)
                .margin(vec2(7.0, 5.0))
                .desired_width(f32::INFINITY);
            ui.add(edit).labelled_by(label.id);
        },
    );
    let (icon, color, text) = match &status {
        None => (
            icons::INFO,
            TEXT_DIM,
            tr!("проверяем…", "checking…").to_string(),
        ),
        Some(Status::Chosen(path)) => (icons::CIRCLE_CHECK, GREEN, path.clone()),
        Some(Status::Found(_, how)) => (
            icons::CIRCLE_CHECK,
            TEXT_DIM,
            trf!("найдено: {how}", "found: {how}"),
        ),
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
    if let Some(page) = list {
        model.show_downloads(page);
    }
}
