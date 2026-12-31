//! The project's files in the sidebar.

use eframe::egui::{Color32, Popup, RichText, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2};

use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::text::gradle_modules::ModuleKind;

const ROW: f32 = 22.0;
const INDENT: f32 = 14.0;

pub fn buttons(ui: &mut Ui, model: &mut Model) {
    let refresh = Button::icon(
        icons::REFRESH_CW,
        tr!("Обновить файлы", "Refresh the files"),
    )
    .small();
    if refresh
        .busy(model.tree.loading())
        .hint(ui, tr!("Обновить", "Refresh"))
        .clicked()
    {
        model.refresh_project_data();
    }
    let collapse = Button::icon(
        icons::CHEVRONS_DOWN_UP,
        tr!("Свернуть все папки", "Collapse all folders"),
    )
    .small();
    if collapse
        .hint(ui, tr!("Свернуть все папки", "Collapse all folders"))
        .clicked()
    {
        model.collapse_all_folders();
    }
    if model.has_git() {
        let only = model.shows_only_changed();
        let name = tr!("Только изменённые файлы", "Only changed files");
        let button = Button::icon(icons::FILE_PEN, name).small().on(only);
        let hint = tr!(
            "Только изменённые файлы, которые ещё не закоммичены",
            "Only changed files that are not committed yet"
        );
        if button.hint(ui, hint).clicked() {
            model.show_only_changed(!only);
        }
    }
    let search = Button::icon(icons::SEARCH, tr!("Поиск по проекту", "Search the project")).small();
    if search
        .hint(
            ui,
            tr!(
                "Поиск по проекту (дважды Shift)",
                "Search the project (Shift twice)"
            ),
        )
        .clicked()
    {
        model.open_search();
    }
    if !model.tree.modules.is_empty() {
        let button = Button::icon(icons::PACKAGE, tr!("Модули проекта", "Project modules")).small();
        let response = button.hint(ui, tr!("Модули проекта", "Project modules"));
        Popup::menu(&response).show(|ui| modules(ui, model));
    }
}

/// The word for a kind of module, a colour for its icon.
fn describe(kind: ModuleKind) -> (&'static str, Color32) {
    match kind {
        ModuleKind::App => (tr!("приложение", "app"), GREEN),
        ModuleKind::Feature => (tr!("по запросу", "on demand"), ORANGE),
        ModuleKind::Library => (tr!("Android-модуль", "Android module"), BLUE),
        ModuleKind::Multiplatform => ("multiplatform", LANES[3]),
        ModuleKind::Jvm => ("Kotlin / Java", YELLOW),
        ModuleKind::Test => (tr!("тесты", "tests"), LANES[5]),
        ModuleKind::Other => (tr!("модуль", "module"), TEXT),
    }
}

/// All the modules; a click finds one in the tree.
fn modules(ui: &mut Ui, model: &mut Model) {
    const WIDTH: f32 = 300.0;
    ui.set_width(WIDTH);
    ui.spacing_mut().item_spacing.y = 0.0;
    menu_title(
        ui,
        &trf!("Модули: {}", "Modules: {}", model.tree.modules.len()),
    );
    let mut chosen = None;
    let area = ScrollArea::vertical().max_height(420.0);
    // Otherwise the menu cuts the list short, for it does not know its height in advance.
    area.min_scrolled_height(420.0).show(ui, |ui| {
        for module in &model.tree.modules {
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::MenuItem, true, &module.name));
            if response.hovered() || response.has_focus() {
                ui.painter().rect_filled(rect, 5.0, BG_ACTIVE);
            }
            let (kind, color) = describe(module.kind);
            let y = rect.center().y;
            let icon = pos2(rect.left() + 16.0, y);
            draw_icon(ui.painter(), icon, icons::PACKAGE, 14.0, color);
            let kind = line(ui, kind, theme::sans(11.0), TEXT_DIM, 100.0);
            let right = rect.right() - 9.0 - kind.size().x;
            draw_line(ui.painter(), right, y, kind);
            let left = rect.left() + 30.0;
            let font = theme::sans(TEXT_SIZE);
            let name = line(ui, &module.name, font, TEXT_BRIGHT, right - left - 8.0);
            draw_line(ui.painter(), left, y, name);
            if response.on_hover_text(&module.path).clicked() {
                chosen = Some(module.path.clone());
            }
        }
    });
    if let Some(path) = chosen {
        model.reveal_folder(&path);
        ui.close();
    }
}

pub fn show(ui: &mut Ui, model: &mut Model) {
    let only_changed = model.shows_only_changed();
    if only_changed && !model.tree.rows.is_empty() {
        let text = trf!(
            "Не закоммичено: {}",
            "Not committed: {}",
            model.tree.changed
        );
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(RichText::new(text).size(11.0).color(TEXT_DIM));
        });
    }
    if model.tree.rows.is_empty() {
        let text = if only_changed && model.git.status_known {
            tr!("Всё закоммичено", "Everything is committed")
        } else if only_changed || model.tree.loading() {
            tr!("Загрузка…", "Loading…")
        } else {
            tr!("Папка пуста", "The folder is empty")
        };
        return empty_state(ui, text, |_| {});
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut todo: Action = None;
    let count = model.tree.rows.len();
    let rows = &model.tree.rows;
    let reveal = model.tree.reveal.as_ref();
    let revealed = reveal.and_then(|path| rows.iter().position(|row| row.entry.path == *path));
    let mut area = ScrollArea::vertical().auto_shrink(false);
    if let Some(index) = revealed {
        model.tree.reveal = None;
        let above = ui.available_height() / 3.0;
        area = area.vertical_scroll_offset((index as f32 * ROW - above).max(0.0));
    }
    area.show_rows(ui, ROW, count, |ui, range| {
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
    let module = model.tree.module(&entry.path).filter(|_| entry.is_dir);
    let kind = module.map(|module| describe(module.kind));
    let (icon, icon_color) = match (entry.is_dir, row.expanded) {
        _ if kind.is_some() => (icons::PACKAGE, kind.map_or(TEXT_DIM, |kind| kind.1)),
        (true, true) => (icons::FOLDER_OPEN, TEXT_DIM),
        (true, false) => (icons::FOLDER, TEXT_DIM),
        (false, _) => (icons::FILE, TEXT_DIM),
    };
    draw_icon(painter, pos2(left + 23.0, y), icon, 14.0, icon_color);
    let color = git_color(model.git.status.get(&entry.path)).unwrap_or(TEXT);
    let name_left = left + 35.0;
    let font = match kind {
        Some(_) => theme::bold(TEXT_SIZE),
        None => theme::sans(TEXT_SIZE),
    };
    let name = line(ui, &entry.name, font, color, rect.right() - name_left - 6.0);
    let end = draw_line(painter, name_left, y, name) + 8.0;
    if let Some((kind, _)) = kind {
        let kind = line(ui, kind, theme::sans(11.0), TEXT_DIM, 100.0);
        // Only where it does not get in the way of the name.
        if end + kind.size().x < rect.right() - 6.0 {
            draw_line(painter, end, y, kind);
        }
    }

    if response.clicked() || response.secondary_clicked() {
        let (entry, open) = (entry.clone(), response.clicked());
        let pin = response.double_clicked();
        *todo = action(move |model| {
            model.tree.selected = Some(entry.path.clone());
            if open && !entry.is_dir && model.is_deleted(&entry.path) {
                let name = &entry.name;
                let text = trf!("Файл удалён: {name}", "The file is deleted: {name}");
                model.toasts.info(text);
            } else if open && !entry.is_dir {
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
        let exists = !model.is_deleted(&entry.path);
        if exists
            && item(
                ui,
                icons::EXTERNAL_LINK,
                tr!("Открыть в системе", "Open in the system"),
            )
        {
            let path = path();
            *todo = action(move |model| model.open_in_system(path));
            ui.close();
        }
        if exists
            && item(
                ui,
                icons::FOLDER_SEARCH,
                tr!("Показать в проводнике", "Show in the file manager"),
            )
        {
            let path = path();
            *todo = action(move |model| model.reveal_in_file_manager(path));
            ui.close();
        }
        if item(ui, icons::COPY, tr!("Копировать путь", "Copy the path")) {
            ui.ctx().copy_text(path());
            *todo = action(|model| model.toasts.info(tr!("Путь скопирован", "Path copied")));
            ui.close();
        }
    });
    let hint = match module {
        Some(module) => trf!("{}\nМодуль {}", "{}\nModule {}", entry.path, module.name),
        None => entry.path.clone(),
    };
    response.on_hover_text(hint);
}
