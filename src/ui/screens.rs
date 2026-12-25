//! The "Screens" tab: the screens the application has shown, with a picture of each and what
//! it cost in requests, frames and Compose functions run.

use std::sync::Arc;

use eframe::egui::{
    Align, ColorImage, Id, Image, Label, Layout, Rect, RichText, Role, ScrollArea, Sense,
    TextureHandle, TextureOptions, Ui, WidgetInfo, pos2, vec2,
};
use image::RgbaImage;

use super::icons;
use super::theme::{self, *};
use super::viewer::{size_text, with_spaces};
use super::widgets::*;
use crate::backend::screens::Helper;
use crate::model::Model;
use crate::model::screens::{State, Visit};
use crate::text::screens::{Function, runs_by_place};
use crate::text::time;

const BAR: f32 = 42.0;
const ROW: f32 = 46.0;
const NARROW: f32 = 720.0;
/// More functions than this are not listed.
const MAX_FUNCTIONS: usize = 200;

pub struct ScreensView {
    /// The part of the space the list takes.
    share: f32,
    /// The picture being shown and what it was made of.
    texture: Option<(Arc<RgbaImage>, TextureHandle)>,
    /// Functions of libraries are listed too.
    libraries: bool,
    explain: bool,
    /// The runs of functions are drawn over the picture.
    overlay: bool,
    /// The function under the pointer in the list, by its name and file.
    pointed: Option<(String, String)>,
}

impl Default for ScreensView {
    fn default() -> Self {
        Self {
            share: 0.36,
            texture: None,
            libraries: false,
            explain: false,
            overlay: true,
            pointed: None,
        }
    }
}

/// `1 мин 05 с`, `12,4 с`
fn stay(ms: i64) -> String {
    match ms {
        ..60_000 => trf!("{:.1} с", "{:.1} s", ms as f64 / 1000.0).replace('.', ","),
        _ => trf!(
            "{} мин {:02} с",
            "{} min {:02} s",
            ms / 60_000,
            ms / 1000 % 60
        ),
    }
}

impl ScreensView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        if model.screens.state == State::On {
            model.refresh_picture();
            // Durations and requests go on while nothing else changes.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(500));
        }
        let mut rest = ui.max_rect();
        let mut take = |height: f32| {
            let part = Rect::from_min_size(rest.min, vec2(rest.width(), height));
            rest.min.y += height;
            part
        };
        let bar = take(BAR);
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, (1.0, BORDER));
        area(ui, "screens-bar", bar.shrink2(vec2(10.0, 0.0)), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                self.bar(ui, model)
            });
        });
        if !matches!(model.screens.helper, None | Some(Helper::Ready)) {
            let height = if self.explain { 122.0 } else { 34.0 };
            let strip = take(height);
            self.helper(ui, model, strip);
        }
        if model.screens.visits.is_empty() {
            return area(ui, "screens-start", rest, |ui| start(ui, model));
        }
        let selected = model.screens.selected;
        if selected.is_none_or(|id| model.screens.get(id).is_none()) {
            return area(ui, "screens-list", rest, |ui| list(ui, model));
        }
        let vertical = rest.width() >= NARROW;
        let share = self.share.clamp(0.2, 0.8);
        let (list_rect, line, details) = if vertical {
            let x = rest.left() + rest.width() * share;
            (
                rest.with_max_x(x),
                Rect::from_x_y_ranges(x..=x + 1.0, rest.y_range()),
                rest.with_min_x(x + 1.0),
            )
        } else {
            let y = rest.top() + rest.height() * share;
            (
                rest.with_max_y(y),
                Rect::from_x_y_ranges(rest.x_range(), y..=y + 1.0),
                rest.with_min_y(y + 1.0),
            )
        };
        area(ui, "screens-list", list_rect, |ui| list(ui, model));
        area(ui, "screens-details", details, |ui| self.details(ui, model));
        let (pointer, _) = splitter(ui, "screens-split", line, vertical);
        if let Some(at) = pointer {
            self.share = match vertical {
                true => (at - rest.left()) / rest.width(),
                false => (at - rest.top()) / rest.height(),
            };
        }
    }

    fn bar(&mut self, ui: &mut Ui, model: &mut Model) {
        let state = model.screens.state;
        if state == State::Off {
            let blocked = model.screens_blocked();
            let start = Button::text(tr!("Начать замер", "Start measuring"))
                .with_icon(icons::PLAY)
                .primary()
                .enabled(blocked.is_none());
            let hint = blocked.unwrap_or(tr!(
                "Следить за экранами приложения на выбранном устройстве",
                "Follow the screens of the app on the selected device"
            ));
            if start.hint(ui, hint).clicked() {
                model.start_screens();
            }
        } else {
            let stop = Button::text(tr!("Остановить", "Stop"))
                .with_icon(icons::SQUARE)
                .color(RED)
                .outlined()
                .busy(state == State::Starting);
            if stop
                .hint(ui, tr!("Остановить замер", "Stop measuring"))
                .clicked()
            {
                model.stop_screens();
            }
            let (color, text) = match &model.screens.app {
                Some(app) => (GREEN, format!("{} · {app}", model.screens.device)),
                None => (
                    YELLOW,
                    trf!(
                        "{} — ждём приложение",
                        "{} — waiting for the app",
                        model.screens.device
                    ),
                ),
            };
            let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 3.5, color);
            let galley = line(ui, &text, theme::sans(12.0), TEXT_DIM, 300.0);
            let waiting = tr!(
                "Запустите на устройстве отладочную сборку приложения (Run). Она \
                           сама свяжется со StudioLite за несколько секунд.",
                "Start the debug build of the app on the device (Run). It will contact \
                 StudioLite by itself in a few seconds."
            );
            let label = ui.label(galley);
            if model.screens.app.is_none() {
                label.on_hover_text(waiting);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let empty = model.screens.visits.is_empty();
            let clear = Button::icon(
                icons::TRASH_2,
                tr!("Очистить список экранов", "Clear the list of screens"),
            )
            .small();
            if clear
                .enabled(!empty)
                .hint(ui, tr!("Очистить список", "Clear the list"))
                .clicked()
            {
                model.screens.clear();
            }
            let open = model
                .screens
                .visits
                .last()
                .is_some_and(|v| v.ended.is_none());
            let mark = Button::text(tr!("Отметка", "Mark"))
                .with_icon(icons::PLUS)
                .small()
                .outlined();
            let hint = tr!(
                "Начать новый замер на том же экране: например, перед прокруткой списка",
                "Start a new measurement on the same screen: for example, before scrolling \
                 a list"
            );
            if mark.enabled(open).hint(ui, hint).clicked() {
                model.mark_screen();
            }
            if model.network.state != crate::model::network::State::On {
                let button = Button::text(tr!("Считать запросы", "Count requests"))
                    .with_icon(icons::ACTIVITY);
                let hint = model.network_blocked().unwrap_or(tr!(
                    "Запросы экранов видны, пока идёт запись инспектора сети. Нажмите, чтобы \
                     её начать",
                    "The requests of screens are visible while the network inspector is \
                         recording. Click to start it"
                ));
                let enabled = model.network_blocked().is_none();
                if button
                    .small()
                    .outlined()
                    .enabled(enabled)
                    .hint(ui, hint)
                    .clicked()
                {
                    model.start_network();
                }
            }
        });
    }

    /// What is missing in the project for screens to be told apart, and the way to add it.
    fn helper(&mut self, ui: &mut Ui, model: &mut Model, rect: Rect) {
        ui.painter().rect_filled(rect, 0.0, BG_BANNER);
        ui.painter()
            .hline(rect.x_range(), rect.bottom() - 0.5, (1.0, BORDER));
        let head = rect.with_max_y(rect.top() + 34.0).shrink2(vec2(12.0, 0.0));
        area(ui, "screens-helper", head, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let title = if self.explain {
                    tr!("Свернуть", "Collapse")
                } else {
                    tr!("Добавить помощника", "Add the helper")
                };
                if Button::text(title).small().outlined().show(ui).clicked() {
                    self.explain = !self.explain;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let icon = RichText::new(icons::INFO).font(theme::icon_font(14.0));
                    ui.label(icon.color(YELLOW));
                    let text = tr!(
                        "В отладочной сборке проекта нет помощника StudioLite: без него \
                                экраны и рекомпозиции не видны.",
                        "The debug build of the project has no StudioLite helper: without \
                         it, screens and recompositions are not visible."
                    );
                    let galley = line(ui, text, theme::sans(12.0), YELLOW, ui.available_width());
                    ui.label(galley).on_hover_text(text);
                });
            });
        });
        if !self.explain {
            return;
        }
        let body = rect.with_min_y(head.bottom()).shrink2(vec2(12.0, 0.0));
        area(ui, "screens-helper-body", body, |ui| {
            let small = |text: String| RichText::new(text).size(12.0).color(TEXT);
            match model.screens.helper.clone() {
                Some(Helper::Possible(files)) => {
                    let text = tr!(
                        "Помощник — один файл на Java, который сообщает StudioLite, \
                                какой экран открыт, как он рисуется и какие функции Compose \
                                запускаются. Он попадает только в debug-сборку, релиз не \
                                меняется. В проект добавятся файлы:",
                        "The helper is one Java file that tells StudioLite which screen is \
                         open, how it is drawn and which Compose functions run. It only \
                         gets into the debug build, the release does not change. These \
                         files will be added to the project:"
                    );
                    ui.add(Label::new(small(text.into())).wrap());
                    let list = files.join(", ");
                    let galley = line(ui, &list, theme::mono(11.0), TEXT_DIM, ui.available_width());
                    ui.label(galley).on_hover_text(files.join("\n"));
                    let add = Button::text(tr!("Добавить в проект", "Add to the project"))
                        .with_icon(icons::PLUS)
                        .small()
                        .primary();
                    let busy = model.screens.installing;
                    if add.busy(busy).enabled(!busy).show(ui).clicked() {
                        model.install_helper();
                    }
                }
                Some(Helper::Impossible(reason)) => {
                    let text = trf!(
                        "Добавить помощника автоматически не получилось: {reason}.",
                        "Could not add the helper automatically: {reason}."
                    );
                    ui.add(Label::new(small(text)).wrap());
                }
                _ => {}
            }
        });
    }

    fn details(&mut self, ui: &mut Ui, model: &mut Model) {
        let Some(visit) = model.screens.selected.and_then(|id| model.screens.get(id)) else {
            return;
        };
        let now = time::now_ms();
        let full = ui.max_rect();
        let head = Rect::from_min_size(full.min, vec2(full.width(), 52.0));
        ui.painter()
            .hline(head.x_range(), head.bottom() - 0.5, (1.0, BORDER));
        let mut close = false;
        area(ui, "screens-head", head.shrink2(vec2(12.0, 0.0)), |ui| {
            let rect = ui.max_rect();
            let title = line(
                ui,
                &visit.place.title(),
                theme::bold(14.5),
                TEXT_BRIGHT,
                rect.width() - 40.0,
            );
            draw_line(ui.painter(), rect.left(), rect.top() + 18.0, title);
            let mut about = format!(
                "{} · {} · {}",
                visit.place.activity,
                time::clock(visit.started),
                stay(visit.duration_ms(now))
            );
            if visit.ended.is_none() {
                about.push_str(tr!(" · открыт сейчас", " · open now"));
            }
            let about = line(ui, &about, theme::sans(11.5), TEXT_DIM, rect.width() - 40.0);
            draw_line(ui.painter(), rect.left(), rect.top() + 37.0, about);
            let slot = Rect::from_center_size(
                pos2(rect.right() - 12.0, rect.center().y),
                vec2(24.0, 24.0),
            );
            area(ui, "screens-close", slot, |ui| {
                let button =
                    Button::icon(icons::X, tr!("Закрыть экран", "Close the screen")).small();
                close = button.hint(ui, tr!("Закрыть", "Close")).clicked();
            });
        });
        let body = full.with_min_y(head.bottom());
        // The picture takes a third at most, and nothing if the tab is narrow.
        let picture = visit.image.clone().filter(|_| body.width() > 520.0);
        let facts = match &picture {
            Some(image) => {
                let ratio = image.width() as f32 / image.height().max(1) as f32;
                let width = (body.height() * ratio).min(body.width() * 0.38) + 24.0;
                let place = body.with_max_x(body.left() + width);
                ui.painter().rect_filled(place, 0.0, BG_CODE);
                let shown = self.picture(ui, image, place.shrink(12.0));
                if let (true, Some(shown)) = (self.overlay, shown) {
                    self.areas(ui, visit, shown);
                }
                ui.painter()
                    .vline(place.right(), body.y_range(), (1.0, BORDER));
                body.with_min_x(place.right() + 1.0)
            }
            None => body,
        };
        let mut open = None;
        area(ui, "screens-facts", facts, |ui| {
            open = self.facts(ui, model, visit, now);
        });
        if close {
            model.screens.selected = None;
        }
        if let Some(id) = open {
            model.open_network();
            model.network.select(Some(id));
        }
    }

    /// Draws the runs of the functions over the places where they are on the picture.
    fn areas(&self, ui: &mut Ui, visit: &Visit, shown: Rect) {
        let Some(((width, _), areas)) = &visit.outline else {
            return;
        };
        let runs = runs_by_place(visit.composed.iter());
        let scale = shown.width() / (*width).max(1) as f32;
        let mut boxes: Vec<(Rect, &str, &str, u64)> = Vec::new();
        for (name, file, left, top, right, bottom) in areas {
            let count = runs
                .get(&(name.as_str(), file.as_str()))
                .copied()
                .unwrap_or(0);
            let min = shown.min + vec2(*left as f32, *top as f32) * scale;
            let max = shown.min + vec2(*right as f32, *bottom as f32) * scale;
            let rect = Rect::from_min_max(min, max).intersect(shown);
            let same = |known: &(Rect, &str, &str, u64)| known.0 == rect && known.1 == name;
            if count > 0 && rect.width() >= 3.0 && rect.height() >= 3.0 && !boxes.iter().any(same) {
                boxes.push((rect, name, file, count));
            }
        }
        // The larger ones first, so that those inside them stay in sight.
        boxes.sort_by(|a, b| b.0.area().total_cmp(&a.0.area()));
        let most = boxes.iter().map(|area| area.3).max().unwrap_or(1).max(2);
        let pointer = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|at| shown.contains(*at));
        // The smallest one under the pointer is the one meant.
        let hovered = pointer.and_then(|at| boxes.iter().rev().find(|area| area.0.contains(at)));
        let painter = ui.painter_at(shown);
        for area in &boxes {
            let (rect, name, file, count) = *area;
            let listed = self.pointed.as_ref();
            let pointed = listed.is_some_and(|(n, f)| n == name && f == file)
                || hovered.is_some_and(|hovered| hovered.1 == name && hovered.2 == file);
            let color = heat(count, most);
            if pointed {
                painter.rect_filled(rect, 2.0, color.gamma_multiply(0.28));
            }
            let width = if pointed { 2.0 } else { 1.2 };
            let stroke = eframe::egui::Stroke::new(width, color);
            painter.rect_stroke(rect, 2.0, stroke, eframe::egui::StrokeKind::Inside);
            let text = with_spaces(count as usize);
            let number = line(
                ui,
                &text,
                theme::bold(10.0),
                eframe::egui::Color32::BLACK,
                60.0,
            );
            let size = number.size() + vec2(6.0, 2.0);
            if rect.width() >= size.x + 2.0 && rect.height() >= size.y + 2.0 {
                let badge = Rect::from_min_size(rect.min, size);
                painter.rect_filled(badge, 2.0, color);
                painter.galley(
                    badge.min + vec2(3.0, 1.0),
                    number,
                    eframe::egui::Color32::BLACK,
                );
            }
        }
        if let Some((rect, name, file, count)) = hovered {
            let id = Id::unique("screen-area");
            let response = ui.interact(*rect, id, Sense::hover());
            response.on_hover_text_at_pointer(trf!(
                "{name} — {file}\nЗапусков: {} (всего по функции на этом экране)",
                "{name} — {file}\nRuns: {} (all of the function on this screen)",
                with_spaces(*count as usize)
            ));
        }
    }

    /// Returns where the picture was drawn.
    fn picture(&mut self, ui: &mut Ui, image: &Arc<RgbaImage>, rect: Rect) -> Option<Rect> {
        let same = self
            .texture
            .as_ref()
            .is_some_and(|(of, _)| Arc::ptr_eq(of, image));
        if !same {
            let size = [image.width() as usize, image.height() as usize];
            let pixels = ColorImage::from_rgba_unmultiplied(size, image);
            let texture = ui
                .ctx()
                .load_texture("screen", pixels, TextureOptions::LINEAR);
            self.texture = Some((image.clone(), texture));
        }
        let (_, texture) = self.texture.as_ref()?;
        let size = texture.resolution_vec2();
        let scale = (rect.size() / size).min_elem().clamp(0.01, 1.0);
        let place = Rect::from_center_size(rect.center(), size * scale);
        Image::new(texture).paint_at(ui, place);
        let response = ui.allocate_rect(place, Sense::hover());
        response.widget_info(|| {
            WidgetInfo::labeled(Role::Image, true, tr!("Снимок экрана", "Screenshot"))
        });
        Some(place)
    }

    /// Returns a request to show in the inspector.
    fn facts(&mut self, ui: &mut Ui, model: &Model, visit: &Visit, now: i64) -> Option<u64> {
        let mut open = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let requests = model.requests_of(visit);
            let recording = model.network.state == crate::model::network::State::On;
            section(ui, tr!("Запросы",
                "Requests"));
            if requests.list.is_empty() {
                let text = match recording {
                    true => tr!("На этом экране запросов не было.",
                        "There were no requests on this screen."),
                    false => {
                        tr!("Запросы считаются, пока идёт запись инспектора сети (кнопка \
                              «Считать запросы» вверху).",
                            "Requests are counted while the network inspector is recording \
                             (the “Count requests” button at the top).")
                    }
                };
                note(ui, text);
            } else {
                let mut text = format!(
                    "{} · {}",
                    with_spaces(requests.list.len()),
                    size_text(requests.bytes)
                );
                if requests.failed > 0 {
                    text.push_str(&trf!(" · с ошибкой: {}",
                        " · failed: {}", requests.failed));
                }
                fact(ui, tr!("Всего",
                    "Total"), &text, None);
                if let Some(slowest) = requests.slowest {
                    let text = trf!("{} мс — {}",
                        "{} ms — {}", slowest.duration().as_millis(), slowest.path);
                    fact(ui, tr!("Самый долгий",
                        "Slowest"), &text, None);
                }
                ui.add_space(4.0);
                for exchange in requests.list.iter().take(100) {
                    let status = exchange
                        .status
                        .map_or("—".into(), |status| status.to_string());
                    let name = format!("{status}  {} {}", exchange.method, exchange.path);
                    let value = trf!("{} мс",
                        "{} ms", exchange.duration().as_millis());
                    let color = exchange.is_failed().then_some(RED);
                    if request(ui, exchange.id, &name, &value, color) {
                        open = Some(exchange.id);
                    }
                }
            }

            section(ui, tr!("Кадры",
                "Frames"));
            if visit.frames == 0 {
                note(ui, tr!("Данных нет: помощник ещё ничего не сообщил.",
                    "No data: the helper has not reported anything yet."));
            } else {
                let share = f64::from(visit.slow) * 100.0 / f64::from(visit.frames);
                let color = (share >= 10.0).then_some(YELLOW);
                fact(ui, tr!("Нарисовано",
                    "Drawn"), &with_spaces(visit.frames as usize), None);
                let text = format!("{} — {share:.1} %", with_spaces(visit.slow as usize));
                fact(ui, tr!("Пропущено",
                    "Dropped"), &text.replace('.', ","), color);
                let color = (visit.frozen > 0).then_some(RED);
                let text = with_spaces(visit.frozen as usize);
                fact(ui, tr!("Зависаний (от 0,7 с)",
                    "Freezes (0.7 s or longer)"), &text, color);
            }

            section(ui, tr!("Функции Compose",
                "Compose functions"));
            let top = visit.top(self.libraries);
            if !model.screens.compose && visit.composed.is_empty() {
                note(
                    ui,
                    tr!("Приложение не использует Compose, или его функции ещё не запускались.",
                        "The app does not use Compose, or its functions have not run yet."),
                );
            } else {
                let text = trf!(
                    "{} запусков своих функций. Запуск — это первый показ или рекомпозиция; \
                     функция, которая запускается чаще других, перерисовывается зря.",
                        "{} runs of your own functions. A run is the first composition or a \
                         recomposition; a function that runs more often than others is \
                         redrawn for nothing.",
                    with_spaces(visit.runs as usize)
                );
                note(ui, &text);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    let button = Button::text(tr!("Показывать библиотечные",
                        "Show library functions")).small().outlined();
                    if button.on(self.libraries).show(ui).clicked() {
                        self.libraries = !self.libraries;
                    }
                    let button = Button::text(tr!("Наложение на снимок",
                        "Overlay on the screenshot")).small().outlined();
                    let hint = match visit.outline.is_some() {
                        true => {
                            tr!("Рамки на снимке: где находится функция и сколько раз она запускалась",
                                "Frames on the screenshot: where a function is and how many \
                                 times it has run")
                        }
                        false => {
                            tr!("Места функций пока не получены: помощник сообщает их раз в две \
                                  секунды, а в Android до версии 10 не сообщает вовсе",
                                "The places of the functions are not known yet: the helper \
                                 reports them every two seconds, and before Android 10 not \
                                 at all")
                        }
                    };
                    if button.on(self.overlay).hint(ui, hint).clicked() {
                        self.overlay = !self.overlay;
                    }
                });
                ui.add_space(4.0);
                let most = top.first().map_or(1, |first| first.1).max(1);
                let mut pointed = None;
                for (info, count) in top.iter().take(MAX_FUNCTIONS) {
                    if function(ui, info, *count, most) {
                        let function = Function::new(info);
                        let place = function.place;
                        let file = place.rsplit_once(':').map_or(place, |(file, _)| file);
                        pointed = Some((function.name.to_string(), file.to_string()));
                    }
                }
                self.pointed = pointed;
                if top.len() > MAX_FUNCTIONS {
                    note(ui, &trf!("…и ещё {}",
                        "…and {} more", top.len() - MAX_FUNCTIONS));
                }
            }
            ui.add_space(12.0);
            let _ = now;
        });
        open
    }
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(10.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    let title = line(
        ui,
        &title.to_uppercase(),
        theme::bold(11.0),
        TEXT_DIM,
        rect.width(),
    );
    draw_line(ui.painter(), rect.left() + 12.0, rect.center().y, title);
}

fn note(ui: &mut Ui, text: &str) {
    let margin = eframe::egui::Margin::symmetric(12, 2);
    eframe::egui::Frame::new()
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.add(Label::new(RichText::new(text).size(12.0).color(TEXT_DIM)).wrap());
        });
}

fn fact(ui: &mut Ui, name: &str, value: &str, color: Option<eframe::egui::Color32>) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 21.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{name}: {value}")));
    let y = rect.center().y;
    let column = (rect.width() * 0.4).min(190.0);
    let galley = line(ui, name, theme::sans(12.0), TEXT_DIM, column - 8.0);
    draw_line(ui.painter(), rect.left() + 12.0, y, galley);
    let x = rect.left() + 12.0 + column;
    let color = color.unwrap_or(TEXT_BRIGHT);
    let galley = line(ui, value, theme::sans(12.0), color, rect.right() - x - 10.0);
    draw_line(ui.painter(), x, y, galley);
}

/// A request of the screen; a click shows it in the inspector.
fn request(
    ui: &mut Ui,
    id: u64,
    name: &str,
    value: &str,
    color: Option<eframe::egui::Color32>,
) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 21.0), Sense::hover());
    let response = ui.interact(rect, Id::unique(("screen-request", id)), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, BG_HOVER);
    }
    let y = rect.center().y;
    let time = line(ui, value, theme::sans(11.5), TEXT_DIM, 90.0);
    let right = rect.right() - 12.0 - time.size().x;
    draw_line(ui.painter(), right, y, time);
    let color = color.unwrap_or(TEXT);
    let left = rect.left() + 12.0;
    let galley = line(ui, name, theme::mono(11.5), color, right - left - 8.0);
    draw_line(ui.painter(), left, y, galley);
    response
        .on_hover_text(tr!(
            "Показать в инспекторе сети",
            "Show in the network inspector"
        ))
        .clicked()
}

/// From calm blue through yellow to red for the functions that run most.
fn heat(count: u64, most: u64) -> eframe::egui::Color32 {
    // Counts differ by orders of magnitude, so the scale is not even.
    let part = ((count as f32).ln() / (most as f32).ln()).clamp(0.0, 1.0);
    let mix = |from: eframe::egui::Color32, to: eframe::egui::Color32, part: f32| {
        let channel = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * part) as u8;
        eframe::egui::Color32::from_rgb(
            channel(from.r(), to.r()),
            channel(from.g(), to.g()),
            channel(from.b(), to.b()),
        )
    };
    match part < 0.5 {
        true => mix(BLUE, YELLOW, part * 2.0),
        false => mix(YELLOW, RED, part * 2.0 - 1.0),
    }
}

/// A Compose function with the number of its runs, as a bar against the busiest one. Returns
/// whether the pointer is over it.
fn function(ui: &mut Ui, info: &str, count: u64, most: u64) -> bool {
    let function = Function::new(info);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
    let label = format!("{}: {count}", function.name);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, BG_HOVER);
    }
    let y = rect.center().y;
    let number = line(
        ui,
        &with_spaces(count as usize),
        theme::bold(11.5),
        TEXT_BRIGHT,
        80.0,
    );
    let right = rect.right() - 12.0;
    draw_line(ui.painter(), right - number.size().x, y, number);
    let track = Rect::from_x_y_ranges(right - 150.0..=right - 62.0, y - 3.0..=y + 3.0);
    ui.painter().rect_filled(track, 3.0, BG_INPUT);
    let part = (count as f32 / most as f32).clamp(0.02, 1.0);
    let color = if function.is_own() {
        ACCENT
    } else {
        BORDER_STRONG
    };
    let filled = track.with_max_x(track.left() + track.width() * part);
    ui.painter().rect_filled(filled, 3.0, color);
    let left = rect.left() + 12.0;
    let color = if function.is_own() {
        TEXT_BRIGHT
    } else {
        TEXT_DIM
    };
    let name = line(
        ui,
        function.name,
        theme::mono(12.0),
        color,
        track.left() - left - 12.0,
    );
    let end = draw_line(ui.painter(), left, y, name);
    let place = line(
        ui,
        function.place,
        theme::sans(11.0),
        TEXT_DIM,
        track.left() - end - 20.0,
    );
    draw_line(ui.painter(), end + 8.0, y, place);
    if response.clicked() {
        ui.ctx()
            .copy_text(format!("{}.{}", function.package, function.name));
    }
    let hovered = response.hovered();
    response.on_hover_text(trf!(
        "{}.{}\n{}\nЗапусков: {count}\n\nНажмите, чтобы скопировать имя",
        "{}.{}\n{}\nRuns: {count}\n\nClick to copy the name",
        function.package,
        function.name,
        function.place
    ));
    hovered
}

/// What the tab is for, before anything is measured.
fn start(ui: &mut Ui, model: &Model) {
    let text = match (model.screens.state, &model.screens.app) {
        (State::Off, _) => {
            tr!(
                "Откройте экран в приложении — здесь появится его снимок и то, во что он обошёлся: \
             запросы, кадры и запуски функций Compose. Нажмите «Начать замер» и запустите \
             отладочную сборку через Run.",
                "Open a screen in the app, and its screenshot will appear here with what it \
                 cost: requests, frames and runs of Compose functions. Click “Start \
                 measuring” and start the debug build with Run."
            )
        }
        (_, None) => {
            tr!(
                "Ждём приложение. Запустите на устройстве отладочную сборку (Run): она сама \
             свяжется со StudioLite за несколько секунд.",
                "Waiting for the app. Start the debug build on the device (Run): it will \
                 contact StudioLite by itself in a few seconds."
            )
        }
        (_, Some(_)) => tr!(
            "Приложение на связи. Откройте в нём любой экран.",
            "The app is connected. Open any screen in it."
        ),
    };
    empty_state(ui, "", |ui| {
        let icon = RichText::new(icons::SMARTPHONE).font(theme::icon_font(34.0));
        ui.label(icon.color(ACCENT));
        ui.add_space(6.0);
        ui.label(
            RichText::new(tr!("Экраны", "Screens"))
                .font(theme::bold(17.0))
                .color(TEXT_BRIGHT),
        );
        ui.add_space(2.0);
        ui.allocate_ui(vec2(460.0, 0.0), |ui| {
            ui.set_max_width(460.0);
            let text = RichText::new(text).size(12.5).color(TEXT_DIM);
            ui.add(Label::new(text).wrap().halign(Align::Center));
        });
    });
}

/// The visits, the latest first.
fn list(ui: &mut Ui, model: &mut Model) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let now = time::now_ms();
    let mut chosen = None;
    let count = model.screens.visits.len();
    let rows = ScrollArea::vertical().auto_shrink(false);
    rows.show_rows(ui, ROW, count, |ui, range| {
        for index in range {
            let visit = &model.screens.visits[count - 1 - index];
            let selected = model.screens.selected == Some(visit.id);
            let requests = model.requests_of(visit).list.len();
            if row(ui, visit, selected, requests, now) {
                chosen = Some((!selected).then_some(visit.id));
            }
        }
    });
    if let Some(chosen) = chosen {
        model.screens.selected = chosen;
    }
}

fn row(ui: &mut Ui, visit: &Visit, selected: bool, requests: usize, now: i64) -> bool {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let response = ui.interact(rect, Id::unique(("visit", visit.id)), Sense::click());
    let title = visit.place.title();
    response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, &title));
    if selected || response.hovered() {
        let fill = if selected { BG_ACTIVE } else { BG_HOVER };
        ui.painter().rect_filled(rect, 0.0, fill);
    }
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, (1.0, BORDER));
    let (top, bottom) = (rect.top() + 15.0, rect.top() + 32.0);
    let mark = pos2(rect.left() + 20.0, rect.center().y);
    match visit.ended {
        None => {
            ui.painter().circle_filled(mark, 4.0, GREEN);
        }
        Some(_) => draw_icon(ui.painter(), mark, icons::SMARTPHONE, 14.0, TEXT_DIM),
    }
    let time = line(
        ui,
        &stay(visit.duration_ms(now)),
        theme::sans(11.5),
        TEXT,
        90.0,
    );
    let clock = time::clock(visit.started);
    let clock = line(
        ui,
        &clock[..8.min(clock.len())],
        theme::sans(11.0),
        TEXT_DIM,
        90.0,
    );
    let right = rect.right() - 12.0;
    let edge = right - time.size().x.max(clock.size().x) - 10.0;
    draw_line(ui.painter(), right - time.size().x, top, time);
    draw_line(ui.painter(), right - clock.size().x, bottom, clock);
    let left = rect.left() + 40.0;
    let name = line(ui, &title, theme::sans(TEXT_SIZE), TEXT_BRIGHT, edge - left);
    draw_line(ui.painter(), left, top, name);
    let mut below = vec![trf!("запросов: {requests}", "requests: {requests}")];
    if visit.runs > 0 {
        below.push(trf!(
            "запусков Compose: {}",
            "Compose runs: {}",
            with_spaces(visit.runs as usize)
        ));
    }
    if visit.slow > 0 {
        below.push(trf!(
            "пропущено кадров: {}",
            "frames dropped: {}",
            visit.slow
        ));
    }
    if visit.marked {
        below.insert(0, tr!("отметка", "mark").into());
    }
    let below = line(
        ui,
        &below.join(" · "),
        theme::sans(11.0),
        TEXT_DIM,
        edge - left,
    );
    draw_line(ui.painter(), left, bottom, below);
    response.clicked()
}
