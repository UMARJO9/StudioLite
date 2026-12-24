//! Sidebar section: the project's files.

use eframe::egui::{Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2};

use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;

const ROW: f32 = 22.0;
const INDENT: f32 = 14.0;

pub fn buttons(ui: &mut Ui, model: &mut Model) {
    let refresh = Button::icon(icons::REFRESH_CW, "Обновить файлы").small();
    if refresh
        .busy(model.tree.loading())
        .hint(ui, "Обновить")
        .clicked()
    {
        model.refresh_project_data();
    }
    let collapse = Button::icon(icons::CHEVRONS_DOWN_UP, "Свернуть все папки").small();
    if collapse.hint(ui, "Свернуть все папки").clicked() {
        model.collapse_all_folders();
    }
}

pub fn show(ui: &mut Ui, model: &mut Model) {
    if model.tree.rows.is_empty() {
        let text = if model.tree.loading() {
            "Загрузка…"
        } else {
            "Папка пуста"
        };
        return empty_state(ui, text, |_| {});
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut todo: Action = None;
    let count = model.tree.rows.len();
    ScrollArea::vertical()
        .auto_shrink(false)
        .show_rows(ui, ROW, count, |ui, range| {
            for index in range {
                row(ui, model, index, &mut todo);
            }
        });
    if let Some(todo) = todo {
        todo(model);
    }
}

fn row(ui: &mut Ui, model: &Model, index: usize, todo: &mut Action) {
    let row = &model.tree.rows[index];
    let entry = &row.entry;
    let width = ui.available_width();
    let (_, rect) = ui.allocate_space(vec2(width, ROW));
    // The id follows the file, not its place: the list may change between two clicks.
    let id = ui.scope_id().with(&entry.path);
    let response = ui.interact(rect, id, Sense::click());
    let selected = model.tree.selected.as_ref() == Some(&entry.path);
    response.widget_info(|| WidgetInfo::selected(Role::TreeItem, true, selected, &entry.name));

    let painter = ui.painter();
    if selected || response.hovered() {
        painter.rect_filled(rect, 0.0, if selected { BG_ACTIVE } else { BG_HOVER });
    }
    let y = rect.center().y;
    let left = rect.left() + 6.0 + row.depth as f32 * INDENT;
    if entry.is_dir {
        let arrow = if row.expanded {
            icons::CHEVRON_DOWN
        } else {
            icons::CHEVRON_RIGHT
        };
        draw_icon(painter, pos2(left + 7.0, y), arrow, 13.0, TEXT_DIM);
    }
    let (icon, icon_color) = match (entry.is_dir, row.expanded) {
        (true, true) => (icons::FOLDER_OPEN, TEXT_DIM),
        (true, false) => (icons::FOLDER, TEXT_DIM),
        (false, _) => (icons::FILE, TEXT_DIM),
    };
    draw_icon(painter, pos2(left + 23.0, y), icon, 14.0, icon_color);
    let color = git_color(model.git.status.get(&entry.path)).unwrap_or(TEXT);
    let name_left = left + 35.0;
    let name = line(
        ui,
        &entry.name,
        theme::sans(TEXT_SIZE),
        color,
        rect.right() - name_left - 6.0,
    );
    draw_line(painter, name_left, y, name);

    if response.clicked() || response.secondary_clicked() {
        let (entry, open) = (entry.clone(), response.clicked());
        let pin = response.double_clicked();
        *todo = action(move |model| {
            model.tree.selected = Some(entry.path.clone());
            if open && !entry.is_dir {
                // A single click previews a file, a double click keeps its tab open.
                model.open_file(&entry, pin);
            } else if open {
                model.toggle_folder(&entry);
            }
        });
    }
    response.context_menu(|ui| {
        ui.set_width(210.0);
        let path = || entry.path.clone();
        let item = |ui: &mut Ui, icon, title| {
            let row = MenuRow {
                icon: Some(icon),
                ..MenuRow::new(title)
            };
            row.show(ui).clicked()
        };
        if item(ui, icons::EXTERNAL_LINK, "Открыть в системе") {
            let path = path();
            *todo = action(move |model| model.open_in_system(path));
            ui.close();
        }
        if item(ui, icons::FOLDER_SEARCH, "Показать в проводнике") {
            let path = path();
            *todo = action(move |model| model.reveal_in_file_manager(path));
            ui.close();
        }
        if item(ui, icons::COPY, "Копировать путь") {
            ui.ctx().copy_text(path());
            *todo = action(|model| model.toasts.info("Путь скопирован"));
            ui.close();
        }
    });
    response.on_hover_text(&entry.path);
}
