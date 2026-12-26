//! The menu from which any Gradle task is run.

use eframe::egui::{
    Id, Key, Popup, PopupCloseBehavior, Response, Role, ScrollArea, Sense, TextEdit, Ui,
    WidgetInfo, pos2, vec2,
};
use eframe::egui::{Rect, RichText};

use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::model::tasks::TaskKind;

const WIDTH: f32 = 380.0;

/// A command and its star. Returns whether each was clicked.
fn row(ui: &mut Ui, command: &str, favorite: bool, enabled: bool) -> (bool, bool) {
    let size = vec2(ui.available_width(), 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::MenuItem, enabled, command));
    if enabled && response.contains_pointer() {
        ui.painter().rect_filled(rect, 5.0, BG_ACTIVE);
    }
    let y = rect.center().y;
    let mut painter = ui.painter().clone();
    if !enabled {
        painter.multiply_opacity(ui.visuals().disabled_alpha);
    }
    draw_icon(
        &painter,
        pos2(rect.left() + 16.0, y),
        icons::PLAY,
        12.0,
        GREEN,
    );
    let text = line(
        ui,
        command,
        theme::mono(12.0),
        TEXT_BRIGHT,
        rect.width() - 64.0,
    );
    draw_line(&painter, rect.left() + 30.0, y, text);

    let place = Rect::from_center_size(pos2(rect.right() - 16.0, y), vec2(22.0, 22.0));
    let star = ui.interact(place, response.id.with("star"), Sense::click());
    let name = match favorite {
        true => trf!(
            "Убрать из избранного: {command}",
            "Remove from favorites: {command}"
        ),
        false => trf!("В избранное: {command}", "Add to favorites: {command}"),
    };
    star.widget_info(|| WidgetInfo::selected(Role::Button, true, favorite, &name));
    let color = match (favorite, star.hovered()) {
        (true, _) | (_, true) => YELLOW,
        _ => TEXT_DIM,
    };
    draw_icon(ui.painter(), place.center(), icons::STAR, 14.0, color);
    let starred = star.on_hover_text(name).clicked();
    (enabled && response.clicked() && !starred, starred)
}

pub fn menu(model: &mut Model, button: &Response) {
    let opened = button.clicked();
    let popup = Popup::from_toggle_button_response(button)
        .width(WIDTH)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    let mut run = None;
    let mut star = None;
    popup.show(|ui| {
        ui.set_width(WIDTH);
        ui.spacing_mut().item_spacing.y = 0.0;
        let blocked = model.task_blocked(TaskKind::Custom);
        let free = blocked.is_none();
        menu_title(ui, tr!("Задача Gradle", "Gradle task"));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(9.0);
            let draft = &mut model.gradle_tasks.draft;
            let edit = TextEdit::singleline(draft)
                .id(Id::unique("gradle-command"))
                .font(theme::mono(12.0))
                .hint_text(":app:lintDebug --info")
                .margin(vec2(7.0, 6.0))
                .desired_width(WIDTH - 100.0);
            let edit = ui.add(edit);
            edit.widget_info(|| {
                WidgetInfo::labeled(Role::TextInput, true, tr!("Задача Gradle", "Gradle task"))
            });
            if opened {
                edit.request_focus();
            }
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let command = model.gradle_tasks.draft.trim().to_string();
            let written = !command.is_empty();
            let title = tr!("Выполнить", "Run");
            let ok = Button::icon(icons::PLAY, title).primary();
            let hint = blocked.as_deref().unwrap_or(title);
            if ok.enabled(written && free).hint(ui, hint).clicked() || (entered && written) {
                run = Some(command.clone());
            }
            let title = tr!("Добавить в избранное", "Add to favorites");
            let known = model.gradle_tasks.is_favorite(&command);
            let add = Button::icon(icons::STAR, title).on(known);
            if add.enabled(written && !known).hint(ui, title).clicked() {
                star = Some((command, true));
            }
        });
        ui.add_space(6.0);
        if let Some(reason) = &blocked {
            menu_title(ui, reason);
        }
        let commands = model.gradle_tasks.commands.clone();
        let suggested = match commands == Default::default() {
            true => model.suggested_commands(),
            false => Vec::new(),
        };
        ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            for (title, list, favorite) in [
                (tr!("Избранное", "Favorites"), &commands.favorites, true),
                (tr!("Недавние", "Recent"), &commands.recent, false),
                (tr!("Например", "For example"), &suggested, false),
            ] {
                if list.is_empty() {
                    continue;
                }
                ui.separator();
                menu_title(ui, title);
                for command in list {
                    let (chosen, starred) = row(ui, command, favorite, free);
                    if chosen {
                        run = Some(command.clone());
                    }
                    if starred {
                        star = Some((command.clone(), !favorite));
                    }
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(9.0);
            let text = tr!(
                "Всё, что вы написали бы после gradlew. Звёздочка — в избранное.",
                "Whatever you would write after gradlew. The star adds to favorites."
            );
            ui.label(RichText::new(text).size(11.0).color(TEXT_DIM));
        });
        ui.add_space(4.0);
        if let Some(command) = &run
            && model.run_command(command)
        {
            model.gradle_tasks.draft.clear();
            ui.close();
        }
    });
    if let Some((command, favorite)) = star {
        model.set_favorite_command(&command, favorite);
    }
}
