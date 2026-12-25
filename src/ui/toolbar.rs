//! The bar at the top: project, device, tasks.

use eframe::egui::{
    Align, Color32, CursorIcon, Id, Key, Layout, Popup, PopupCloseBehavior, Rect, RichText, Role,
    ScrollArea, Sense, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use std::time::Duration;

use super::theme::{self, *};
use super::widgets::*;
use super::{history, icons};
use crate::backend::android::{Device, DeviceKind, DeviceState};
use crate::backend::config::BuildConfig;
use crate::model::Model;
use crate::model::devices::{Devices, boot_stage_text};
use crate::model::network::State;
use crate::model::tasks::{MainAction, Outcome, TaskKind};
use crate::model::toolbar::Item;
use crate::text::time;

pub const HEIGHT: f32 = 40.0;
/// A press has to move this far to drag a part of the bar. Less is a click.
const DRAG_START: f32 = 6.0;

/// What is given up, one after another, when there is no room for the whole bar.
#[derive(Clone, Copy)]
enum Fold {
    /// Texts of buttons.
    Screens,
    Logcat,
    Network,
    Chat,
    Open,
    Package,
    /// Rare tasks move to the menu of the main one.
    Tasks,
    Build,
    /// The name of the project.
    Name,
    Target,
    Device,
    /// A part of the space between the buttons.
    Gaps,
}

const FOLDS: usize = Fold::Gaps as usize + 1;
const NARROW_GAP: f32 = 3.0;
/// Room for what is said of a build, when it is there.
const STATUS: f32 = 150.0;

/// Makes the bar fit: how much is folded, and what each step saves.
struct Folds {
    count: usize,
    saves: [f32; FOLDS],
}

impl Folds {
    /// Whether a part is to be folded. It tells what this saves in either case.
    fn is(&mut self, fold: Fold, saves: f32) -> bool {
        self.saves[fold as usize] = saves;
        self.count > fold as usize
    }

    fn text(&mut self, ui: &Ui, fold: Fold, text: &str) -> bool {
        self.is(fold, Button::text_room(ui, text, f32::INFINITY))
    }

    /// How much has to be folded, when what is drawn now takes `used`.
    fn needed(&self, used: f32, room: f32) -> usize {
        let mut width = used + self.saves[..self.count].iter().sum::<f32>();
        for (count, saves) in self.saves.iter().enumerate() {
            if width <= room {
                return count;
            }
            width -= saves;
        }
        FOLDS
    }
}

/// `history` is whether the list of chats is shown.
pub fn show(ui: &mut Ui, model: &mut Model, history: &mut bool) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, BG_PANEL);
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, (1.0, BORDER));
    let inner = rect.shrink2(vec2(8.0, 0.0));
    area(ui, "toolbar-content", inner, |ui| {
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let start = ui.cursor().left();
            let fitting = Id::unique("toolbar-compact");
            let count: usize = ui.data(|data| data.get_temp(fitting)).unwrap_or(0);
            let mut folds = Folds {
                count,
                saves: [0.0; FOLDS],
            };
            let gap = ui.spacing().item_spacing.x;
            if count > Fold::Gaps as usize {
                ui.spacing_mut().item_spacing.x = NARROW_GAP;
            }
            let mut places = Vec::new();
            for item in model.toolbar.shown() {
                let left = ui.cursor().left();
                match item {
                    Item::Project => project(ui, model, &mut folds),
                    Item::Git => git(ui, model),
                    Item::Device => device_selector(ui, model, &mut folds),
                    Item::Mirror => mirror(ui, model),
                    Item::Target => target(ui, model, &mut folds),
                    Item::Build => build(ui, model, &mut folds),
                    Item::Package => package(ui, model, &mut folds),
                    Item::Chat => chat(ui, model, history, &mut folds),
                    Item::Network => network(ui, model, &mut folds),
                    Item::Logcat => logcat(ui, model, &mut folds),
                    Item::Screens => screens(ui, model, &mut folds),
                    Item::Settings => {
                        let settings = Button::icon(icons::SETTINGS, "Настройки путей");
                        let hint = "Настройки: пути к SDK, Java, git (⌘, / Ctrl+,)";
                        if settings.hint(ui, hint).clicked() {
                            model.open_settings();
                        }
                    }
                }
                let right = ui.cursor().left() - ui.spacing().item_spacing.x;
                // A part may have nothing to show, like git without a project.
                if right > left {
                    places.push((item, Rect::from_x_y_ranges(left..=right, rect.y_range())));
                }
            }
            rearrange(ui, model, &places);
            customize(ui, model);
            let used = ui.cursor().left() - start;
            // One after each part and after the button of the bar itself, and one more within
            // the tasks: everything else is folded by then.
            let gaps = places.len() + 1 + usize::from(model.toolbar.is_shown(Item::Build));
            folds.is(Fold::Gaps, gaps as f32 * (gap - NARROW_GAP));
            let has_status = model.tasks.running.is_some() || model.tasks.last.is_some();
            let room = inner.width() - if has_status { STATUS } else { 0.0 };
            let needed = folds.needed(used, room);
            if needed != count {
                ui.data_mut(|data| data.insert_temp(fitting, needed));
                ui.ctx().request_discard("the bar has to fit");
                ui.ctx().request_repaint();
            }
            divider(ui);
            status(ui, model);
        });
    });
}

/// Lets the parts of the bar be dragged along it. A press that moves is not a click for the
/// buttons, so they need not know of this.
fn rearrange(ui: &mut Ui, model: &mut Model, places: &[(Item, Rect)]) {
    let id = Id::unique("toolbar-drag");
    let (origin, pointer, down) = ui.input(|i| {
        let pointer = &i.pointer;
        (
            pointer.press_origin(),
            pointer.latest_pos(),
            pointer.primary_down(),
        )
    });
    // None inside: this press was cancelled, and nothing is dragged until the next one.
    let state: Option<Option<Item>> = ui.data(|data| data.get_temp(id));
    if state == Some(None) {
        if !down {
            ui.data_mut(|data| data.remove::<Option<Item>>(id));
        }
        return;
    }
    let mut dragged = state.flatten();
    if dragged.is_none()
        && down
        && let (Some(origin), Some(pointer)) = (origin, pointer)
        && origin.distance(pointer) > DRAG_START
        // Not what lies over the bar, such as an open menu.
        && ui.ctx().layer_id_at(origin) == Some(ui.layer_id())
    {
        let grabbed = places.iter().find(|(_, rect)| rect.contains(origin));
        dragged = grabbed.map(|(item, _)| *item);
    }
    let (Some(item), Some(pointer)) = (dragged, pointer) else {
        return;
    };
    let slot = places
        .iter()
        .filter(|(_, rect)| rect.center().x < pointer.x)
        .count();
    let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
    if down && !cancelled {
        ui.data_mut(|data| data.insert_temp(id, Some(item)));
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        if let Some((_, rect)) = places.iter().find(|(other, _)| *other == item) {
            let rect = rect.shrink2(vec2(0.0, 4.0));
            ui.painter()
                .rect_filled(rect, 5.0, BLUE.gamma_multiply(0.25));
        }
        let x = match places.get(slot) {
            Some((_, rect)) => rect.left() - 3.0,
            None => places.last().map_or(0.0, |(_, rect)| rect.right() + 3.0),
        };
        let y = ui.max_rect().y_range().shrink(5.0);
        ui.painter().vline(x, y, (2.0, BLUE));
        return;
    }
    if cancelled && down {
        ui.data_mut(|data| data.insert_temp(id, None::<Item>));
        return;
    }
    ui.data_mut(|data| data.remove::<Option<Item>>(id));
    if !cancelled {
        // Counted among all that are to be shown, those with nothing to show too.
        let shown = model.toolbar.shown();
        let next = places.get(slot).map(|(next, _)| next);
        let slot = next.and_then(|next| shown.iter().position(|other| other == next));
        model.move_shown_toolbar_item(item, slot.unwrap_or(shown.len()));
    }
}

/// The button and the list for choosing what the bar holds and in which order.
fn customize(ui: &mut Ui, model: &mut Model) {
    let button = Button::icon(icons::SLIDERS_HORIZONTAL, "Настроить панель");
    let hint = "Настроить панель: порядок кнопок и какие из них показывать";
    let button = button.hint(ui, hint);
    // Under a name of its own: the button moves as parts come and go, the list stays open.
    let popup = Popup::menu(&button)
        .id(Id::unique("toolbar-customize"))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    popup.show(|ui| {
        ui.set_width(270.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let text = "Галочка — показывать кнопку. Порядок меняется перетаскиванием: строк здесь или самих кнопок на панели.";
        ui.label(RichText::new(text).size(11.0).color(TEXT_DIM));
        ui.add_space(6.0);
        let order = model.toolbar.order.clone();
        let mut rows = Vec::new();
        for item in &order {
            let size = vec2(ui.available_width(), 28.0);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
            let shown = model.toolbar.is_shown(*item);
            response
                .widget_info(|| WidgetInfo::selected(Role::CheckBox, true, shown, item.title()));
            rows.push((rect, response, shown));
        }
        let pointer = ui.input(|i| i.pointer.latest_pos());
        // Before which row the dragged one would land.
        let slot = |y: f32| rows.iter().filter(|(rect, ..)| rect.center().y < y).count();
        let dragged = rows.iter().position(|(_, response, _)| response.dragged());
        for (index, (rect, response, shown)) in rows.iter().enumerate() {
            let item = order[index];
            let painter = ui.painter();
            if dragged == Some(index) {
                painter.rect_filled(*rect, 5.0, BG_ACTIVE);
            } else if dragged.is_none() && response.hovered() {
                painter.rect_filled(*rect, 5.0, BG_INPUT);
            }
            let y = rect.center().y;
            draw_icon(
                painter,
                pos2(rect.left() + 10.0, y),
                icons::GRIP_VERTICAL,
                14.0,
                TEXT_DIM,
            );
            let check = Rect::from_center_size(pos2(rect.left() + 32.0, y), vec2(15.0, 15.0));
            let fill = if *shown { BLUE } else { BG_INPUT };
            painter.rect_filled(check, 3.0, fill);
            if *shown {
                draw_icon(painter, check.center(), icons::CHECK, 12.0, Color32::WHITE);
            } else {
                let kind = eframe::egui::StrokeKind::Inside;
                painter.rect_stroke(check, 3.0, (1.0, BORDER_STRONG), kind);
            }
            let color = if *shown { TEXT_BRIGHT } else { TEXT_DIM };
            let title = line(
                ui,
                item.title(),
                theme::sans(TEXT_SIZE),
                color,
                rect.width() - 56.0,
            );
            let at = pos2(rect.left() + 48.0, y - title.size().y / 2.0);
            painter.galley(at, title, color);
            if response.clicked() {
                model.show_toolbar_item(item, !shown);
            }
            if response.drag_stopped()
                && let Some(pointer) = pointer
            {
                model.move_toolbar_item(index, slot(pointer.y));
            }
        }
        if let (Some(_), Some(pointer)) = (dragged, pointer) {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let slot = slot(pointer.y);
            let y = match rows.get(slot) {
                Some((rect, ..)) => rect.top(),
                None => rows.last().map_or(0.0, |(rect, ..)| rect.bottom()),
            };
            let across = rows[0].0.x_range();
            ui.painter().hline(across, y, (2.0, BLUE));
        }
        ui.add_space(6.0);
        let reset = Button::text("Вернуть как было").small().outlined();
        let reset = reset.enabled(!model.toolbar.is_default());
        if reset.hint(ui, "Все кнопки в исходном порядке").clicked() {
            model.reset_toolbar();
        }
    });
}

fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 20.0), Sense::hover());
    ui.painter()
        .vline(rect.center().x, rect.y_range(), (1.0, BORDER_STRONG));
}

fn project(ui: &mut Ui, model: &mut Model, folds: &mut Folds) {
    const TITLE: &str = "Открыть проект";
    let name = model.project.info.as_ref().map(|info| {
        let name = line(ui, &info.name, theme::bold(TEXT_SIZE), TEXT_BRIGHT, 200.0);
        let saves = name.size().x + ui.spacing().item_spacing.x;
        (name, folds.is(Fold::Name, saves))
    });
    let open = Button::text(TITLE)
        .compact(folds.text(ui, Fold::Open, TITLE))
        .with_icon(icons::FOLDER_OPEN)
        .enabled(!model.project.opening);
    let hint = match (&model.project.info, &name) {
        // Otherwise nothing would tell which one is open.
        (Some(info), Some((_, true))) => {
            format!("Открыть папку Android-проекта. Сейчас открыт {}", info.name)
        }
        _ => "Открыть папку Android-проекта".into(),
    };
    if open.hint(ui, &hint).clicked() {
        model.pick_project();
    }
    if let (Some(info), Some((name, false))) = (&model.project.info, name) {
        ui.label(name).on_hover_text(&info.path);
    }
}

/// The branches and the way to the graph.
fn git(ui: &mut Ui, model: &mut Model) {
    let Some(info) = &model.project.info else {
        return;
    };
    let is_repo = info.is_git_repo;
    let hint = match &model.git.branch {
        _ if !info.git_available => "git не найден: укажите путь к нему в настройках".into(),
        _ if !is_repo => "Папка не является git-репозиторием".into(),
        Some(branch) => format!("Git: ветка {branch}"),
        None => "Git".into(),
    };
    let button = Button::icon(icons::GIT_BRANCH, "Git")
        .color(GIT)
        .tail(icons::CHEVRON_DOWN)
        .outlined()
        .enabled(is_repo);
    let response = button.hint(ui, &hint);
    if response.clicked() {
        model.load_branches();
    }
    Popup::menu(&response).show(|ui| {
        ui.set_width(300.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        menu_title(ui, "Текущая ветка");
        let name = model.git.branch.as_deref().unwrap_or("нет");
        let current = model.git.branches.iter().find(|branch| branch.current);
        let current = current.map(|branch| branch.full.clone());
        let row = MenuRow {
            icon: Some(icons::GIT_BRANCH),
            checked: true,
            ..MenuRow::new(name)
        };
        let mut chosen = row.show(ui).clicked().then_some(current);
        ui.separator();
        if let Some(branch) = history::branches(ui, &model.git, None) {
            chosen = Some(Some(branch));
        }
        ui.separator();
        let aside = MenuRow {
            icon: Some(icons::PACKAGE),
            hint: "то, что убрано командой git stash",
            ..MenuRow::new(history::STASHES_TITLE)
        };
        if aside.show(ui).clicked() {
            chosen = Some(Some(crate::model::git::STASHES.to_string()));
        }
        ui.separator();
        ui.add_space(4.0);
        let graph = Button::text("Посмотреть граф").with_icon(icons::GIT_BRANCH);
        ui.vertical_centered(|ui| {
            if graph.primary().show(ui).clicked() {
                chosen = Some(None);
            }
        });
        ui.add_space(4.0);
        if let Some(branch) = chosen {
            model.open_history();
            model.show_branch(branch);
            ui.close();
        }
    });
}

// --- devices ----------------------------------------------------------------------------------

fn state_color(state: DeviceState) -> Color32 {
    match state {
        DeviceState::Online => GREEN,
        DeviceState::Unauthorized => YELLOW,
        DeviceState::Offline => RED,
        DeviceState::Stopped => TEXT_DIM,
    }
}

fn device_icon(device: &Device) -> char {
    match device.kind {
        DeviceKind::Physical => icons::SMARTPHONE,
        DeviceKind::Emulator => icons::MONITOR_SMARTPHONE,
    }
}

fn selector_label(devices: &Devices) -> String {
    if let Some(device) = devices.selected() {
        device.name.clone()
    } else if devices.loading && devices.list.is_empty() {
        "Поиск устройств…".into()
    } else if devices.error.is_some() {
        "Устройства недоступны".into()
    } else if let Some(name) = devices.missing() {
        format!("{name} — не подключено")
    } else {
        "Нет устройств".into()
    }
}

fn device_selector(ui: &mut Ui, model: &mut Model, folds: &mut Folds) {
    const MAX: f32 = 190.0;
    let devices = &model.devices;
    let label = selector_label(devices);
    let selected = devices.selected();
    let compact = folds.is(Fold::Device, Button::text_room(ui, &label, MAX));
    let button = Button::text(&label)
        .compact(compact)
        .with_icon(selected.map_or(icons::MONITOR_SMARTPHONE, device_icon))
        .busy(selected.is_some_and(|device| devices.is_booting(device)))
        .dot(selected.map(|device| state_color(device.state)))
        .tail(icons::CHEVRON_DOWN)
        .max_text(MAX)
        .outlined();
    let hint = devices.error.clone().unwrap_or(match compact {
        true => format!("Устройство для запуска: {label}"),
        false => "Устройство для запуска".into(),
    });
    let response = button.hint(ui, &hint);
    Popup::from_toggle_button_response(&response)
        .width(330.0)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(330.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            device_list(ui, model);
        });
}

fn device_list(ui: &mut Ui, model: &mut Model) {
    let mut todo: Action = None;
    let devices = &model.devices;
    ui.horizontal(|ui| {
        ui.add_space(9.0);
        ui.label(RichText::new("Устройства").font(theme::bold(12.0)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let refresh = Button::icon(icons::REFRESH_CW, "Обновить список").small();
            if refresh
                .busy(devices.loading)
                .hint(ui, "Обновить список")
                .clicked()
            {
                todo = action(|model| model.refresh_devices(true));
            }
        });
    });
    let message = match &devices.error {
        Some(error) => Some((error.as_str(), RED)),
        None if !devices.list.is_empty() => None,
        None if devices.loading => Some(("Поиск устройств…", TEXT_DIM)),
        None => Some(("Нет ни устройств, ни эмуляторов", TEXT_DIM)),
    };
    if let Some((text, color)) = message {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(9.0);
            ui.label(RichText::new(text).size(12.0).color(color));
        });
        if devices.error.is_some() {
            ui.horizontal(|ui| {
                ui.add_space(9.0);
                let button = Button::text("Указать пути…").with_icon(icons::SETTINGS);
                if button.small().outlined().show(ui).clicked() {
                    todo = action(|model| model.open_settings());
                    ui.close();
                }
            });
        }
        ui.add_space(6.0);
    }
    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        for (title, stopped) in [("Запущенные", false), ("Эмуляторы (выключены)", true)]
        {
            let is_stopped = |device: &&Device| device.state == DeviceState::Stopped;
            let mut group = devices
                .list
                .iter()
                .filter(|device| is_stopped(device) == stopped)
                .peekable();
            if group.peek().is_some() {
                menu_title(ui, title);
            }
            for device in group {
                device_row(ui, devices, device, &mut todo);
            }
        }
    });
    ui.separator();
    let wireless = MenuRow {
        icon: Some(icons::WIFI),
        ..MenuRow::new("Подключить телефон по Wi‑Fi…")
    };
    if wireless.show(ui).clicked() {
        todo = action(|model| model.open_wireless());
        ui.close();
    }
    if let Some(todo) = todo {
        todo(model);
    }
}

fn device_row(ui: &mut Ui, devices: &Devices, device: &Device, todo: &mut Action) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    let is_selected = devices.selected() == Some(device);
    response
        .widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, is_selected, &device.name));
    let booting = devices.is_booting(device);
    let can_start = device.state == DeviceState::Stopped && !booting;
    if is_selected || response.hovered() {
        ui.painter()
            .rect_filled(rect, 5.0, if is_selected { BG_ACTIVE } else { BG_HOVER });
    }
    let y = rect.center().y;
    draw_icon(
        ui.painter(),
        pos2(rect.left() + 18.0, y),
        device_icon(device),
        16.0,
        TEXT,
    );

    let mut state = match device.state {
        DeviceState::Online => "подключено".to_string(),
        DeviceState::Offline => "не в сети".into(),
        DeviceState::Unauthorized => "нет авторизации, подтвердите отладку на устройстве".into(),
        DeviceState::Stopped => "выключен".into(),
    };
    if booting {
        let progress = devices
            .booting
            .as_ref()
            .and_then(|(_, event)| event.as_ref());
        state = progress.map_or("запуск".into(), boot_stage_text);
    }
    if let Some(name) = device.wireless() {
        state = format!("{state} · Wi‑Fi · {name}");
    } else if let Some(serial) = &device.serial {
        state = format!("{state} · {serial}");
    }
    let left = rect.left() + 34.0;
    let width = rect.right() - 34.0 - left;
    let name = line(ui, &device.name, theme::sans(TEXT_SIZE), TEXT_BRIGHT, width);
    draw_line(ui.painter(), left, y - 8.0, name);
    ui.painter()
        .circle_filled(pos2(left + 3.0, y + 9.0), 3.0, state_color(device.state));
    let state = line(ui, &state, theme::sans(11.0), TEXT_DIM, width - 11.0);
    draw_line(ui.painter(), left + 11.0, y + 9.0, state);

    let side = pos2(rect.right() - 18.0, y);
    let mut start_clicked = false;
    if booting {
        draw_spinner(ui, side, 14.0, ACCENT);
    } else if can_start {
        let slot = Rect::from_center_size(side, vec2(22.0, 22.0));
        start_clicked = area(ui, &format!("start-{}", device.id), slot, |ui| {
            let start = Button::icon(icons::PLAY, "Запустить эмулятор").small();
            start
                .enabled(devices.booting.is_none())
                .hint(ui, "Запустить эмулятор")
                .clicked()
        });
    } else if is_selected {
        draw_icon(ui.painter(), side, icons::CHECK, 14.0, BLUE);
    }
    let device = device.clone();
    if start_clicked {
        *todo = action(move |model| model.start_emulator(&device));
    } else if response.clicked() {
        *todo = action(move |model| model.select_device(&device));
        ui.close();
    }
}

// --- tasks ------------------------------------------------------------------------------------

/// Which module and flavour are built and run.
fn target(ui: &mut Ui, model: &mut Model, folds: &mut Folds) {
    const MAX: f32 = 150.0;
    let has_gradle = model.project.info.as_ref().is_some_and(|i| i.has_gradlew);
    if !has_gradle {
        return;
    }
    let chosen = model.tasks.target.clone();
    let name = chosen.module.trim_start_matches(':');
    let label = match chosen.flavor.is_empty() {
        true => name.to_string(),
        false => format!("{name} · {}", chosen.flavor),
    };
    let running = model.tasks.running.is_some();
    let button = Button::text(&label)
        .compact(folds.is(Fold::Target, Button::text_room(ui, &label, MAX)))
        .with_icon(icons::PACKAGE)
        .tail(icons::CHEVRON_DOWN)
        .max_text(MAX)
        .outlined()
        .enabled(!running);
    let config = model.build_config();
    let hint = match running {
        true => "Дождитесь завершения текущей задачи".to_string(),
        false => format!("Что собирать и запускать: {}", config.task("assemble")),
    };
    let response = button.hint(ui, &hint);
    let mut select: Option<(String, String)> = None;
    Popup::from_toggle_button_response(&response)
        .width(280.0)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(280.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            let area = ScrollArea::vertical().max_height(420.0);
            area.show(ui, |ui| {
                menu_title(ui, "Модуль приложения");
                let modules: Vec<_> = model.app_modules().map(|m| m.name.clone()).collect();
                // The settings script may not have been read yet, or names them by code.
                let known = modules.contains(&chosen.module);
                let own = (!known).then(|| chosen.module.clone());
                for module in own.iter().chain(&modules) {
                    let row = MenuRow {
                        icon: Some(icons::PACKAGE),
                        checked: *module == chosen.module,
                        ..MenuRow::new(module)
                    };
                    if row.show(ui).clicked() {
                        select = Some((module.clone(), chosen.flavor.clone()));
                    }
                }
                ui.separator();
                menu_title(ui, "Вариант (flavor)");
                let flavors = model.target_flavors().to_vec();
                if flavors.is_empty() {
                    let none = MenuRow {
                        checked: chosen.flavor.is_empty(),
                        hint: "в проекте их нет",
                        ..MenuRow::new("Без вариантов")
                    };
                    if none.show(ui).clicked() {
                        select = Some((chosen.module.clone(), String::new()));
                    }
                }
                let typed = !chosen.flavor.is_empty() && !flavors.contains(&chosen.flavor);
                let own = typed.then(|| chosen.flavor.clone());
                for flavor in own.iter().chain(&flavors) {
                    let row = MenuRow {
                        checked: *flavor == chosen.flavor,
                        ..MenuRow::new(flavor)
                    };
                    if row.show(ui).clicked() {
                        select = Some((chosen.module.clone(), flavor.clone()));
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(9.0);
                let draft = &mut model.tasks.flavor_draft;
                let edit = TextEdit::singleline(draft)
                    .hint_text("другой вариант")
                    .margin(vec2(7.0, 5.0))
                    .desired_width(215.0);
                let edit = ui.add(edit);
                edit.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "Другой вариант"));
                let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let valid = draft.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                let ready = !draft.trim().is_empty() && valid;
                let ok = Button::icon(icons::CHECK, "Выбрать этот вариант").enabled(ready);
                if (ok.hint(ui, "Выбрать этот вариант").clicked() || entered) && ready
                {
                    select = Some((chosen.module.clone(), draft.trim().to_string()));
                }
            });
            ui.add_space(4.0);
            let text = format!(
                "Run и Build собирают {}. Варианты из плагинов сборки здесь не видны: \
                 впишите название сами.",
                config.task("assemble")
            );
            let margin = eframe::egui::Margin::symmetric(9, 0);
            eframe::egui::Frame::new()
                .inner_margin(margin)
                .show(ui, |ui| {
                    let text = RichText::new(text).size(11.0).color(TEXT_DIM);
                    ui.add(eframe::egui::Label::new(text).wrap());
                });
            ui.add_space(4.0);
            if select.is_some() {
                ui.close();
            }
        });
    if let Some((module, flavor)) = select {
        model.select_target(&module, &flavor);
    }
}

const MAIN_ACTIONS: [(MainAction, char, &str); 2] = [
    (MainAction::Build, icons::HAMMER, "Собрать debug APK"),
    (
        MainAction::Run,
        icons::PLAY,
        "Установить и запустить на устройстве",
    ),
];

const RARE_TASKS: [(TaskKind, char, &str); 2] = [
    (
        TaskKind::Clean,
        icons::ERASER,
        "Clean — удалить папки build (gradlew clean)",
    ),
    (
        TaskKind::StopDaemon,
        icons::POWER,
        "Остановить Gradle daemon и освободить память (gradlew --stop)",
    ),
];

fn build(ui: &mut Ui, model: &mut Model, folds: &mut Folds) {
    let current = MAIN_ACTIONS.iter().find(|a| a.0 == model.tasks.main_action);
    let (main_action, icon, hint) = *current.unwrap_or(&MAIN_ACTIONS[1]);
    let kind = main_action.kind();
    let running = model.tasks.running.is_some();
    let mut start = None;

    let gap = ui.spacing().item_spacing.x;
    let aside = folds.is(Fold::Tasks, RARE_TASKS.len() as f32 * (28.0 + gap));
    ui.spacing_mut().item_spacing.x = 1.0;
    let blocked = model.task_blocked(kind);
    let main = Button::text(kind.title())
        .compact(folds.text(ui, Fold::Build, kind.title()))
        .with_icon(icon)
        .primary()
        .enabled(blocked.is_none());
    if main.hint(ui, blocked.as_deref().unwrap_or(hint)).clicked() {
        start = Some(kind);
    }
    let caret = Button::icon(icons::CHEVRON_DOWN, "Выбрать действие")
        .primary()
        .enabled(!running);
    let caret = caret.hint(ui, "Выбрать действие");
    ui.spacing_mut().item_spacing.x = gap;
    Popup::menu(&caret).show(|ui| {
        ui.set_width(270.0);
        for (action, icon, hint) in MAIN_ACTIONS {
            let blocked = model.task_blocked(action.kind());
            let row = MenuRow {
                icon: Some(icon),
                hint: blocked.as_deref().unwrap_or(hint),
                checked: action == model.tasks.main_action,
                enabled: blocked.is_none(),
                ..MenuRow::new(action.kind().title())
            };
            if row.show(ui).clicked() {
                start = Some(action.kind());
            }
        }
        if !aside {
            return;
        }
        ui.separator();
        for (kind, icon, hint) in RARE_TASKS {
            let blocked = model.task_blocked(kind);
            let row = MenuRow {
                icon: Some(icon),
                hint: blocked.as_deref().unwrap_or(hint),
                enabled: blocked.is_none(),
                ..MenuRow::new(kind.title())
            };
            if row.show(ui).clicked() {
                start = Some(kind);
            }
        }
    });

    let stopping = model
        .tasks
        .running
        .as_ref()
        .is_some_and(|running| running.stopping);
    let stop = Button::icon(icons::SQUARE, "Остановить задачу").enabled(running && !stopping);
    let stop = if running { stop.color(RED) } else { stop };
    let hint = if stopping {
        "Останавливается…"
    } else {
        "Остановить задачу"
    };
    if stop.hint(ui, hint).clicked() {
        model.stop_task();
    }
    for (kind, icon, hint) in RARE_TASKS.into_iter().filter(|_| !aside) {
        let blocked = model.task_blocked(kind);
        let button = Button::icon(icon, kind.title()).enabled(blocked.is_none());
        if button
            .hint(ui, blocked.as_deref().unwrap_or(hint))
            .clicked()
        {
            start = Some(kind);
        }
    }
    if let Some(kind) = start {
        model.start_task(kind);
    }
}

fn package(ui: &mut Ui, model: &mut Model, folds: &mut Folds) {
    let blocked = model.task_blocked(TaskKind::PackageDebug);
    let button = Button::text("Сборка APK")
        .compact(folds.text(ui, Fold::Package, "Сборка APK"))
        .with_icon(icons::ARROW_DOWN_TO_LINE)
        .tail(icons::CHEVRON_DOWN)
        .outlined()
        .enabled(blocked.is_none());
    let hint = blocked
        .as_deref()
        .unwrap_or("Собрать APK / AAB в отдельную папку");
    let response = button.hint(ui, hint);
    Popup::menu(&response).show(|ui| {
        ui.set_width(210.0);
        let folder = |build_type: &str| {
            let config = BuildConfig {
                build_type: build_type.into(),
                ..model.build_config()
            };
            config.variant()
        };
        let debug = format!("APK → dist/{}", folder("debug"));
        let release = format!("APK и AAB → dist/{}", folder("release"));
        for (kind, title, hint) in [
            (TaskKind::PackageDebug, "Debug", debug.as_str()),
            (TaskKind::PackageRelease, "Release", release.as_str()),
        ] {
            if (MenuRow {
                hint,
                ..MenuRow::new(title)
            })
            .show(ui)
            .clicked()
            {
                model.start_task(kind);
            }
        }
    });
}

fn chat(ui: &mut Ui, model: &mut Model, history: &mut bool, folds: &mut Folds) {
    let has_project = model.project.info.is_some();
    let hint = if has_project {
        "Новый чат и история чатов"
    } else {
        "Сначала откройте проект"
    };
    let waiting = model.chats.any_waiting();
    let button = Button::text("Чат")
        .compact(folds.text(ui, Fold::Chat, "Чат"))
        .with_icon(icons::ASTERISK)
        .icon_size(18.0)
        .busy(model.chats.any_busy() && !waiting)
        .dot(waiting.then_some(ORANGE))
        .tail(icons::CHEVRON_DOWN)
        .outlined()
        .enabled(has_project);
    let response = button.hint(ui, hint);
    Popup::menu(&response).show(|ui| {
        ui.set_width(250.0);
        let create = MenuRow {
            icon: Some(icons::PLUS),
            ..MenuRow::new("Новый чат")
        };
        if create.show(ui).clicked() {
            // Without the program there is something to set up first.
            *history |= !model.chats.is_configured();
            model.new_chat();
        }
        let list = MenuRow {
            icon: Some(icons::MESSAGE_SQUARE),
            checked: *history,
            ..MenuRow::new("История чатов")
        };
        if list.show(ui).clicked() {
            *history = !*history;
        }
    });
}

fn network(ui: &mut Ui, model: &mut Model, folds: &mut Folds) {
    let recording = model.network.state == State::On;
    let button = Button::text("Сеть")
        .compact(folds.text(ui, Fold::Network, "Сеть"))
        .with_icon(icons::ACTIVITY)
        .busy(matches!(
            model.network.state,
            State::Starting | State::Stopping
        ))
        .dot(recording.then_some(if model.network.connected {
            GREEN
        } else {
            YELLOW
        }))
        .outlined()
        .enabled(model.project.info.is_some());
    let hint = match (model.project.info.is_some(), recording) {
        (false, _) => "Сначала откройте проект",
        (true, true) => "Идёт запись запросов",
        (true, false) => "Инспектор сети: запросы и ответы приложения, скорость сети",
    };
    if button.hint(ui, hint).clicked() {
        model.open_network();
    }
}

fn mirror(ui: &mut Ui, model: &mut Model) {
    let showing = model.mirror.state != crate::model::mirror::State::Off;
    let button = Button::icon(icons::MONITOR_SMARTPHONE, "Экран устройства").on(showing);
    let hint = "Показать экран устройства в окне: видео и управление мышью";
    if button.hint(ui, hint).clicked() {
        model.open_mirror();
    }
}

fn logcat(ui: &mut Ui, model: &mut Model, folds: &mut Folds) {
    let log = &model.logcat;
    let crashed = log.crash().is_some();
    let dot = match log.state {
        _ if crashed => Some(RED),
        crate::model::logcat::State::Off => None,
        _ if log.connected => Some(GREEN),
        _ => Some(YELLOW),
    };
    let button = Button::text("Logcat")
        .compact(folds.text(ui, Fold::Logcat, "Logcat"))
        .with_icon(icons::SQUARE_TERMINAL)
        .dot(dot)
        .outlined()
        .enabled(model.project.info.is_some());
    let hint = match (model.project.info.is_some(), crashed) {
        (false, _) => "Сначала откройте проект",
        (true, true) => "Приложение упало — открыть лог",
        (true, false) => "Лог приложения с устройства: сообщения, ошибки, падения",
    };
    if button.hint(ui, hint).clicked() {
        model.open_logcat();
    }
}

fn screens(ui: &mut Ui, model: &mut Model, folds: &mut Folds) {
    let measuring = model.screens.state != crate::model::screens::State::Off;
    let connected = model.screens.app.is_some();
    let button = Button::text("Экраны")
        .compact(folds.text(ui, Fold::Screens, "Экраны"))
        .with_icon(icons::SMARTPHONE)
        .dot(measuring.then_some(if connected { GREEN } else { YELLOW }))
        .outlined()
        .enabled(model.project.info.is_some());
    let hint = match model.project.info.is_some() {
        false => "Сначала откройте проект",
        true => "Экраны приложения: снимок, запросы, кадры и рекомпозиции каждого",
    };
    if button.hint(ui, hint).clicked() {
        model.open_screens();
    }
}

fn status(ui: &mut Ui, model: &mut Model) {
    let (icon, color, text, time) = if let Some(task) = &model.tasks.running {
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let stage = match () {
            _ if task.stopping => "остановка…",
            _ if task.stage.is_empty() => "запуск…",
            _ => &task.stage,
        };
        let text = format!("{}: {stage}", task.kind.title());
        (
            None,
            TEXT_BRIGHT,
            text,
            format!("{} с", task.started.elapsed().as_secs()),
        )
    } else if let Some(task) = &model.tasks.last {
        let (icon, color, text) = match task.outcome {
            Outcome::Success => (icons::CIRCLE_CHECK, GREEN, "успешно"),
            Outcome::Failed => (icons::CIRCLE_X, RED, "ошибка"),
            Outcome::Cancelled => (icons::BAN, YELLOW, "остановлено"),
            Outcome::Error => (icons::CIRCLE_X, RED, "не удалось выполнить"),
        };
        let text = format!("{}: {text}", task.kind.title());
        (Some(icon), color, text, time::duration(task.duration_ms))
    } else {
        return;
    };
    const ICON: f32 = 22.0;
    let room = ui.available_width();
    let hint = format!("{text}, {time}. Показать вывод сборки");
    let mut time = line(ui, &time, theme::sans(12.0), TEXT_DIM, 100.0);
    if ICON + time.size().x > room {
        time = line(ui, "", theme::sans(12.0), TEXT_DIM, 0.0);
    }
    let max_width = room - time.size().x - ICON - 10.0;
    // A letter or two tell nothing; the icon and the time do.
    let label = if max_width < 30.0 { "" } else { &text };
    let label = line(ui, label, theme::sans(12.0), color, max_width.max(0.0));
    // The gap after the label is only there with the label.
    let (before_time, after) = match label.size().x {
        0.0 => (ICON, 0.0),
        width => (ICON + width + 8.0, 2.0),
    };
    let size = vec2(before_time + time.size().x + after, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Status, true, &text));
    let center = pos2(rect.left() + 8.0, rect.center().y);
    match icon {
        Some(icon) => draw_icon(ui.painter(), center, icon, 15.0, color),
        None => draw_spinner(ui, center, 15.0, ACCENT),
    }
    draw_line(ui.painter(), rect.left() + ICON, center.y, label);
    draw_line(ui.painter(), rect.left() + before_time, center.y, time);
    if response.on_hover_text(hint).clicked() {
        model.viewer.show_build();
    }
}
