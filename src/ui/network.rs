//! The network inspector: speed over the last minute, the list of requests and everything about
//! the selected one.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use eframe::egui::{
    Align, Color32, ColorImage, CornerRadius, Id, Image, Label, Layout, Popup, Pos2, Rect,
    RichText, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit, TextureHandle,
    TextureOptions, Ui, WidgetInfo, pos2, vec2,
};

use super::icons;
use super::lines::{LineView, Selection};
use super::network_filter::Filter;
use super::network_rules::{self, RulesWindow};
use super::network_send::SendWindow;
use super::theme::{self, *};
use super::viewer::{size_text, with_spaces};
use super::widgets::*;
use crate::backend::network::trust::Trust;
use crate::model::Model;
use crate::model::network::{Exchange, Network, Note, Part, Speed, State, View};
use crate::text::events::Names;
use crate::text::http;
use crate::text::jwt;
use crate::text::time;
use crate::text::websocket::Kind;

const BAR: f32 = 42.0;
const GRAPH: f32 = 76.0;
const ROW: f32 = 46.0;
/// The line about what is kept out of the list, and how many servers it names.
const FOREIGN: f32 = 32.0;
const FOREIGN_HOSTS: usize = 10;
const MESSAGE_ROW: f32 = 25.0;
/// Below this width the details go under the list instead of beside it.
const NARROW: f32 = 720.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    #[default]
    Response,
    Request,
    Overview,
    /// Of a WebSocket.
    Messages,
}

/// Which messages of a WebSocket are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Direction {
    #[default]
    Both,
    Sent,
    Received,
}

/// A list with the newest rows at the top. It follows them while it is scrolled to the top;
/// further down, the rows being read stay in place as new ones come in above.
#[derive(Default)]
struct NewestFirst {
    /// What is listed: another list starts from the top.
    of: Option<u64>,
    /// The first row in view, by its number, and how much of it is hidden above.
    first: Option<(u64, f32)>,
    offset: f32,
}

impl NewestFirst {
    /// Where to scroll to keep the rows in place, if they have moved.
    fn moved_to(&self, numbers: &[u64], height: f32) -> Option<f32> {
        let (number, hidden) = self.first.filter(|_| self.offset > 1.0)?;
        // The numbers go down.
        let row = numbers.partition_point(|other| *other > number);
        let offset = row as f32 * height + hidden;
        ((offset - self.offset).abs() > 0.5).then_some(offset)
    }

    /// `numbers` are of the rows from the top, `reveal` is a row to bring into the middle.
    fn show(
        &mut self,
        ui: &mut Ui,
        of: u64,
        height: f32,
        numbers: &[u64],
        reveal: Option<usize>,
        mut row: impl FnMut(&mut Ui, usize),
    ) {
        if self.of != Some(of) {
            *self = Self {
                of: Some(of),
                ..Self::default()
            };
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut scroll = ScrollArea::vertical().id_salt(of).auto_shrink(false);
        let above = (ui.available_height() - height) / 2.0;
        let revealed = reveal.map(|row| (row as f32 * height - above).max(0.0));
        if let Some(offset) = revealed.or_else(|| self.moved_to(numbers, height)) {
            scroll = scroll.vertical_scroll_offset(offset);
        }
        let output = scroll.show_rows(ui, height, numbers.len(), |ui, range| {
            for index in range {
                row(ui, index);
            }
        });
        self.offset = output.state.clamped_offset().y;
        let first = (self.offset / height).floor();
        let number = numbers.get(first as usize);
        self.first = number.map(|number| (*number, self.offset - first * height));
    }
}

pub struct NetworkView {
    requests: NewestFirst,
    events: NewestFirst,
    filter: String,
    only_failed: bool,
    page: Page,
    /// The page of a WebSocket, which has more of them.
    socket_page: Page,
    /// Which of the lists above a body are unfolded: headers, fields of a form, the token.
    lists_open: [bool; 3],
    message_filter: String,
    direction: Direction,
    /// Pings and the like are left out unless asked for.
    service: bool,
    /// The chosen message of the selected WebSocket.
    message: Option<(u64, u64)>,
    /// Show messages as they came, not as they were understood.
    as_bytes: bool,
    /// The list has just become shorter, and the chosen message may be out of sight.
    reveal: bool,
    message_share: f32,
    /// The part of the space the list takes.
    share: f32,
    selection: Selection,
    /// What `selection` and `texture` belong to.
    shown: Option<(u64, Page, Option<u64>)>,
    texture: Option<TextureHandle>,
    explain_https: bool,
    rules: RulesWindow,
    sending: SendWindow,
    filters: Filter,
}

/// Says how much is kept out of the list and whose it is.
fn foreign_strip(ui: &mut Ui, model: &mut Model, hidden: &HashSet<u64>, rect: Rect) {
    ui.painter().rect_filled(rect, 0.0, BG_PANEL);
    ui.painter()
        .hline(rect.x_range(), rect.top() + 0.5, (1.0, BORDER));
    let inner = rect.shrink2(vec2(12.0, 0.0));
    area(ui, "network-foreign", inner, |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let show = Button::text("Показать").small().outlined().show(ui);
            if show.clicked() {
                model.show_foreign(true);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let text = format!("Скрыто чужих соединений: {}", with_spaces(hidden.len()));
                let width = ui.available_width();
                let galley = line(ui, &text, theme::sans(12.0), TEXT_DIM, width);
                ui.label(galley).on_hover_ui(|ui| {
                    let mut hosts: BTreeMap<&str, usize> = BTreeMap::new();
                    for exchange in &model.network.exchanges {
                        if hidden.contains(&exchange.id) {
                            *hosts.entry(&exchange.host).or_default() += 1;
                        }
                    }
                    let mut hosts: Vec<_> = hosts.into_iter().collect();
                    hosts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
                    ui.label("Другие приложения и система. Серверы:");
                    for (host, count) in hosts.iter().take(FOREIGN_HOSTS) {
                        ui.label(RichText::new(format!("{host} — {count}")).color(TEXT_DIM));
                    }
                    if hosts.len() > FOREIGN_HOSTS {
                        let more = format!("и ещё {}", hosts.len() - FOREIGN_HOSTS);
                        ui.label(RichText::new(more).color(TEXT_DIM));
                    }
                });
            });
        });
    });
}

/// What was asked for in the menu of a request.
#[derive(Clone, Copy)]
enum Wish {
    Select,
    /// A rule that answers as the server did.
    Mock,
    /// Send it once more as it was.
    Resend,
    /// Change it and send.
    Edit,
    /// Close the details.
    Close,
    /// Nothing but the requests to its server, or everything but them.
    OnlyHost,
    HideHost,
}

impl Default for NetworkView {
    fn default() -> Self {
        Self {
            requests: NewestFirst::default(),
            events: NewestFirst::default(),
            filter: String::new(),
            only_failed: false,
            page: Page::Response,
            socket_page: Page::Messages,
            lists_open: [false; 3],
            message_filter: String::new(),
            direction: Direction::Both,
            service: false,
            message: None,
            as_bytes: false,
            reveal: false,
            message_share: 0.5,
            share: 0.48,
            selection: Selection::default(),
            shown: None,
            texture: None,
            explain_https: false,
            rules: RulesWindow::default(),
            sending: SendWindow::default(),
            filters: Filter::default(),
        }
    }
}

fn method_color(method: &str) -> Color32 {
    match method {
        "GET" | "HEAD" => BLUE,
        "POST" => GREEN,
        "PUT" | "PATCH" => YELLOW,
        "DELETE" => RED,
        _ => TEXT_DIM,
    }
}

fn status_color(status: u16) -> Color32 {
    match status {
        0..200 => BLUE,
        200..300 => GREEN,
        300..400 => YELLOW,
        400..500 => ORANGE,
        _ => RED,
    }
}

/// The usual words for a status, which HTTP/2 does not even send any more.
fn milliseconds(duration: Duration) -> String {
    time::duration(duration.as_millis() as u64)
}

/// A small coloured label. Returns where it ends.
fn pill(ui: &Ui, x: f32, y: f32, text: &str, color: Color32) -> f32 {
    let galley = line(ui, text, theme::bold(11.0), color, 90.0);
    let rect = Rect::from_min_size(pos2(x, y - 9.0), vec2(galley.size().x + 12.0, 18.0));
    ui.painter()
        .rect_filled(rect, 5.0, color.gamma_multiply(0.16));
    draw_line(ui.painter(), x + 6.0, y, galley);
    rect.right()
}

impl NetworkView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        if model.network.state == State::On {
            // The graph moves on even when nothing happens.
            ui.ctx().request_repaint_after(Speed::SLOT);
        }
        model.network.speed.advance(Instant::now());
        let mut rest = ui.max_rect();
        let mut take = |height: f32| {
            let part = Rect::from_min_size(rest.min, vec2(rest.width(), height));
            rest.min.y += height;
            part
        };
        let bar = take(BAR);
        area(ui, "network-bar", bar.shrink2(vec2(10.0, 0.0)), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                self.bar(ui, model);
            });
        });
        // Rules can be made before anything is recorded.
        self.rules.show(ui, model);
        self.sending.show(ui, model);
        if model.network.state == State::Off && model.network.exchanges.is_empty() {
            ui.painter()
                .hline(bar.x_range(), bar.bottom() - 0.5, (1.0, BORDER));
            return area(ui, "network-start", rest, |ui| start(ui, model));
        }
        let graph_rect = take(GRAPH);
        graph(ui, model, graph_rect);
        if !matches!(model.network.trust, None | Some(Trust::Ready)) {
            let height = if self.explain_https { 106.0 } else { 34.0 };
            let strip = take(height);
            self.https(ui, model, strip);
        }
        self.content(ui, model, rest);
    }

    fn bar(&mut self, ui: &mut Ui, model: &mut Model) {
        let state = model.network.state;
        let busy = matches!(state, State::Starting | State::Stopping);
        if state == State::On || state == State::Stopping {
            let stop = Button::text("Остановить")
                .with_icon(icons::SQUARE)
                .color(RED)
                .outlined()
                .busy(busy)
                .enabled(!busy);
            let hint = "Остановить запись и вернуть настройки сети на устройстве";
            if stop.hint(ui, hint).clicked() {
                model.stop_network();
            }
        } else {
            let blocked = model.network_blocked();
            let start = Button::text("Начать запись")
                .with_icon(icons::PLAY)
                .primary()
                .busy(busy)
                .enabled(!busy && blocked.is_none());
            let hint = blocked.unwrap_or("Записывать запросы приложений на выбранном устройстве");
            if start.hint(ui, hint).clicked() {
                model.start_network();
            }
        }
        if state == State::On {
            let (color, text) = match model.network.connected {
                true => (GREEN, model.network.device.clone()),
                false => (YELLOW, format!("{} — нет связи", model.network.device)),
            };
            let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 3.5, color);
            let galley = line(ui, &text, theme::sans(12.0), TEXT_DIM, 170.0);
            ui.label(galley).on_hover_text(text);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let empty = model.network.exchanges.is_empty();
            let clear = Button::icon(icons::TRASH_2, "Очистить список запросов").small();
            if clear.enabled(!empty).hint(ui, "Очистить список").clicked() {
                model.network.clear();
            }
            self.files(ui, model);
            network_rules::speed(ui, model);
            let active = model
                .network
                .rules
                .iter()
                .filter(|rule| rule.enabled)
                .count();
            let rules = Button::icon(icons::REPLACE, "Подмена ответов").small();
            let hint = match active {
                0 => "Подмена ответов: свой ответ, задержка или обрыв связи".to_string(),
                count => format!("Подмена ответов — включено правил: {count}"),
            };
            if rules.on(active > 0).hint(ui, &hint).clicked() {
                self.rules.open = true;
            }
            self.filters.button(ui, &model.network);
            let foreign = model.network.show_foreign;
            let others = Button::icon(icons::SMARTPHONE, "Показывать чужие соединения").small();
            let hint = "Показывать соединения других приложений и системы: через инспектор идёт \
                        трафик всего устройства";
            if others.on(foreign).hint(ui, hint).clicked() {
                model.show_foreign(!foreign);
            }
            let failed = Button::icon(icons::CIRCLE_ALERT, "Только ошибки").small();
            if failed
                .on(self.only_failed)
                .hint(ui, "Только ошибки")
                .clicked()
            {
                self.only_failed = !self.only_failed;
            }
            let width = ui.available_width().min(260.0);
            if width > 90.0 {
                let search = TextEdit::singleline(&mut self.filter)
                    .hint_text("Адрес, метод или код")
                    .margin(vec2(7.0, 4.0))
                    .desired_width(width - 20.0);
                let response = ui.add(search);
                response.widget_info(|| {
                    WidgetInfo::labeled(Role::TextInput, true, "Поиск по запросам")
                });
            }
        });
    }

    /// Saving what is listed and opening what was saved.
    fn files(&mut self, ui: &mut Ui, model: &mut Model) {
        let button = Button::icon(icons::SAVE, "Сохранить или открыть запись").small();
        let response = button.hint(ui, "Сохранить запись в файл или открыть сохранённую");
        Popup::menu(&response).show(|ui| {
            ui.set_width(270.0);
            let hidden = self.foreign(&model.network);
            let shown = model.network.exchanges.iter();
            let shown = shown.filter(|e| self.matches(e) && !hidden.contains(&e.id));
            let ids: Vec<u64> = shown.map(|exchange| exchange.id).collect();
            let save = MenuRow {
                icon: Some(icons::SAVE),
                enabled: !ids.is_empty(),
                hint: "то, что сейчас в списке; формат понимают браузеры и другие инспекторы",
                ..MenuRow::new("Сохранить в HAR…")
            };
            if save.show(ui).clicked() {
                model.save_har(&ids);
            }
            let blocked = model.open_har_blocked();
            let open = MenuRow {
                icon: Some(icons::FOLDER_OPEN),
                enabled: blocked.is_none(),
                hint: blocked.unwrap_or("показать сохранённую запись вместо списка"),
                ..MenuRow::new("Открыть HAR…")
            };
            if open.show(ui).clicked() {
                model.open_har();
            }
        });
    }

    /// Requests of other applications that are kept out of the list.
    fn foreign(&self, network: &Network) -> HashSet<u64> {
        // Not if the user has asked for this very server.
        if network.show_foreign || self.filters.only_host.is_some() {
            return HashSet::new();
        }
        network.foreign()
    }

    fn matches(&self, exchange: &Exchange) -> bool {
        if (self.only_failed && !exchange.is_failed()) || !self.filters.matches(exchange) {
            return false;
        }
        // Every word has to be there.
        self.filter.split_whitespace().all(|word| {
            let word = word.to_lowercase();
            exchange.url().to_lowercase().contains(&word)
                || exchange.method.to_lowercase() == word
                || exchange
                    .status
                    .is_some_and(|s| s.to_string().starts_with(&word))
        })
    }

    /// Why HTTPS is not readable yet and what can be done about it.
    fn https(&mut self, ui: &mut Ui, model: &mut Model, rect: Rect) {
        ui.painter().rect_filled(rect, 0.0, BG_BANNER);
        ui.painter()
            .hline(rect.x_range(), rect.bottom() - 0.5, (1.0, BORDER));
        let head = rect.with_max_y(rect.top() + 34.0).shrink2(vec2(12.0, 0.0));
        area(ui, "network-https", head, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let title = if self.explain_https {
                    "Свернуть"
                } else {
                    "Показывать HTTPS"
                };
                if Button::text(title).small().outlined().show(ui).clicked() {
                    self.explain_https = !self.explain_https;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.label(
                        RichText::new(icons::LOCK)
                            .font(theme::icon_font(14.0))
                            .color(YELLOW),
                    );
                    let text = "HTTPS зашифрован: видны только адреса и скорость, без содержимого.";
                    let galley = line(ui, text, theme::sans(12.0), YELLOW, ui.available_width());
                    ui.label(galley).on_hover_text(text);
                });
            });
        });
        if !self.explain_https {
            return;
        }
        let body = rect.with_min_y(head.bottom()).shrink2(vec2(12.0, 0.0));
        area(ui, "network-https-body", body, |ui| {
            let small = |text: String| RichText::new(text).size(12.0).color(TEXT);
            match model.network.trust.clone() {
                Some(Trust::Possible(files)) => {
                    let text = "Приложение должно доверять сертификату StudioLite. Для этого в \
                                проект добавятся файлы ниже: только в debug-сборку, релиз не \
                                меняется.";
                    ui.add(Label::new(small(text.into())).wrap());
                    let list = files.join(", ");
                    let galley = line(ui, &list, theme::mono(11.0), TEXT_DIM, ui.available_width());
                    ui.label(galley).on_hover_text(files.join("\n"));
                    let add = Button::text("Добавить в проект")
                        .with_icon(icons::PLUS)
                        .small()
                        .primary();
                    let busy = model.network.installing;
                    if add.busy(busy).enabled(!busy).show(ui).clicked() {
                        model.install_trust();
                    }
                }
                Some(Trust::Impossible(reason)) => {
                    let text = format!("Настроить автоматически не получилось: {reason}.");
                    ScrollArea::vertical().show(ui, |ui| {
                        ui.add(Label::new(small(text)).wrap().selectable(true));
                    });
                }
                _ => {}
            }
        });
    }

    fn content(&mut self, ui: &mut Ui, model: &mut Model, rect: Rect) {
        let selected = model.network.selected;
        if selected.is_none_or(|id| model.network.get(id).is_none()) {
            return area(ui, "network-list", rect, |ui| self.list(ui, model));
        }
        let vertical = rect.width() >= NARROW;
        let share = self.share.clamp(0.2, 0.8);
        let (list, line, details) = if vertical {
            let x = rect.left() + rect.width() * share;
            (
                rect.with_max_x(x),
                Rect::from_x_y_ranges(x..=x + 1.0, rect.y_range()),
                rect.with_min_x(x + 1.0),
            )
        } else {
            let y = rect.top() + rect.height() * share;
            (
                rect.with_max_y(y),
                Rect::from_x_y_ranges(rect.x_range(), y..=y + 1.0),
                rect.with_min_y(y + 1.0),
            )
        };
        area(ui, "network-list", list, |ui| self.list(ui, model));
        area(ui, "network-details", details, |ui| self.details(ui, model));
        let (pointer, _) = splitter(ui, "network-split", line, vertical);
        if let Some(at) = pointer {
            self.share = if vertical {
                (at - rect.left()) / rect.width()
            } else {
                (at - rect.top()) / rect.height()
            };
        }
    }

    fn list(&mut self, ui: &mut Ui, model: &mut Model) {
        let hidden = self.foreign(&model.network);
        if !hidden.is_empty() {
            let rect = ui.max_rect();
            let strip = rect.with_min_y(rect.bottom() - FOREIGN);
            foreign_strip(ui, model, &hidden, strip);
            let rest = rect.with_max_y(strip.top());
            return area(ui, "network-own", rest, |ui| self.rows(ui, model, &hidden));
        }
        self.rows(ui, model, &hidden);
    }

    fn rows(&mut self, ui: &mut Ui, model: &mut Model, hidden: &HashSet<u64>) {
        let network = &model.network;
        let shown: Vec<&Exchange> = network
            .exchanges
            .iter()
            .rev()
            .filter(|e| !hidden.contains(&e.id) && self.matches(e))
            .collect();
        if shown.is_empty() {
            let nothing = network.exchanges.len() == hidden.len();
            let text = match (nothing, network.state) {
                (false, _) => "По этому фильтру ничего нет.".to_string(),
                (true, State::On) => format!(
                    "Запись идёт. Откройте приложение на «{}» — его запросы появятся здесь.",
                    network.device
                ),
                (true, _) => "Запросов пока нет.".into(),
            };
            return empty_state(ui, &text, |_| {});
        }
        let (mut chosen, mut asked) = (None, None);
        let can_send = model.resend_blocked();
        let network = &model.network;
        let numbers: Vec<u64> = shown.iter().map(|exchange| exchange.id).collect();
        self.requests.show(ui, 0, ROW, &numbers, None, |ui, index| {
            let exchange = shown[index];
            let selected = network.selected == Some(exchange.id);
            match row(ui, exchange, selected, can_send) {
                Some(Wish::Select) => chosen = Some((!selected).then_some(exchange.id)),
                Some(wish) => asked = Some((exchange.id, wish)),
                None => {}
            }
        });
        if let Some(chosen) = chosen {
            model.network.select(chosen);
        }
        if let Some((id, wish)) = asked {
            self.grant(model, id, wish);
        }
    }

    /// Does what was asked for in the menu of a request or with the buttons above it.
    fn grant(&mut self, model: &mut Model, id: u64, wish: Wish) {
        match wish {
            Wish::Select => model.network.select(Some(id)),
            Wish::Close => model.network.select(None),
            Wish::Mock => {
                if let Some(exchange) = model.network.get(id) {
                    let rule = network_rules::rule_from(exchange);
                    self.rules.add(model, rule);
                }
            }
            Wish::Resend => model.resend(id),
            Wish::Edit => self.sending.draft = model.draft_of(id),
            Wish::OnlyHost | Wish::HideHost => {
                let Some(host) = model.network.get(id).map(|exchange| exchange.host.clone()) else {
                    return;
                };
                match wish {
                    Wish::OnlyHost => self.filters.only_host = Some(host),
                    _ => self.filters.hide_host(&host),
                }
            }
        }
    }

    fn details(&mut self, ui: &mut Ui, model: &mut Model) {
        let Some(exchange) = model.network.selected.and_then(|id| model.network.get(id)) else {
            return;
        };
        let id = exchange.id;
        let opaque = exchange.is_opaque();
        let socket = exchange.socket.is_some();
        let page = match (opaque, socket) {
            (true, _) => Page::Overview,
            (_, true) => self.socket_page,
            _ => self.page,
        };
        let message = self.message.filter(|(of, _)| *of == id);
        let shown = Some((id, page, message.map(|(_, number)| number)));
        if self.shown != shown {
            self.shown = shown;
            self.selection = Selection::default();
            self.texture = None;
        }
        let full = ui.max_rect();
        let head = Rect::from_min_size(full.min, vec2(full.width(), 78.0));
        let mut wish = None;
        let can_send = model.resend_blocked();
        area(ui, "network-head", head.shrink2(vec2(12.0, 0.0)), |ui| {
            wish = summary(ui, exchange, can_send);
        });
        let tabs = Rect::from_min_size(head.left_bottom(), vec2(full.width(), 30.0));
        ui.painter()
            .hline(tabs.x_range(), tabs.bottom() - 0.5, (1.0, BORDER));
        if !opaque {
            area(ui, "network-pages", tabs.shrink2(vec2(6.0, 0.0)), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.horizontal(|ui| {
                    for (this, title) in [
                        (Page::Messages, "События"),
                        (Page::Response, "Ответ"),
                        (Page::Request, "Запрос"),
                        (Page::Overview, "Обзор"),
                    ] {
                        if this == Page::Messages && !socket {
                            continue;
                        }
                        if page_tab(ui, title, page == this) {
                            match socket {
                                true => self.socket_page = this,
                                false => self.page = this,
                            }
                        }
                    }
                });
            });
        }
        let body = full.with_min_y(if opaque { head.bottom() } else { tabs.bottom() });
        area(ui, "network-page", body, |ui| match page {
            Page::Overview => {
                if let Some(exchange) = model.network.get(id) {
                    overview(ui, exchange);
                }
            }
            Page::Request => self.message(ui, model, id, true),
            Page::Response => self.message(ui, model, id, false),
            Page::Messages => self.messages(ui, model, id),
        });
        if let Some(wish) = wish {
            self.grant(model, id, wish);
        }
    }

    /// Headers and the body of the request or the response.
    fn message(&mut self, ui: &mut Ui, model: &mut Model, id: u64, sent: bool) {
        let part = if sent { Part::Request } else { Part::Response };
        let view = model.network_body(id, part);
        let Some(exchange) = model.network.get(id) else {
            return;
        };
        let message = exchange.message(sent);
        if !sent && exchange.status.is_none() {
            let text = match &exchange.error {
                Some(error) => format!("Ответа нет: {error}."),
                None => "Ждём ответа…".into(),
            };
            return empty_state(ui, &text, |_| {});
        }
        let full = ui.max_rect();
        let mut rest = full;

        let mut lists = vec![(
            format!("Заголовки: {}", message.headers.len()),
            message.headers.clone(),
        )];
        // What is packed into the request, taken apart.
        let form = http::media_type(&message.headers) == "application/x-www-form-urlencoded";
        let fields = match std::str::from_utf8(&message.body) {
            Ok(text) if sent && form => http::query_pairs(text),
            _ => Vec::new(),
        };
        lists.push((format!("Поля формы: {}", fields.len()), fields));
        let now = time::now_ms() / 1000;
        let token = message
            .headers
            .iter()
            .find_map(|(_, value)| jwt::claims(value, now));
        lists.push(("Токен JWT".to_string(), token.unwrap_or_default()));
        for (index, (title, list)) in lists.iter().enumerate() {
            if list.is_empty() && index > 0 {
                continue;
            }
            let strip = Rect::from_min_size(rest.min, vec2(rest.width(), 28.0));
            rest.min.y = strip.bottom();
            if index > 0 {
                ui.painter()
                    .hline(strip.x_range(), strip.top() + 0.5, (1.0, BORDER));
            }
            if fold(ui, strip, index, title, self.lists_open[index]) {
                self.lists_open[index] = !self.lists_open[index];
            }
            if self.lists_open[index] {
                let height = (list.len() as f32 * 21.0 + 10.0).min(rest.height() * 0.4);
                let rect = Rect::from_min_size(rest.min, vec2(rest.width(), height));
                rest.min.y = rect.bottom();
                area(ui, &format!("network-list-{index}"), rect, |ui| {
                    let scroll = ScrollArea::vertical().id_salt(index);
                    scroll.auto_shrink(false).show(ui, |ui| {
                        ui.add_space(3.0);
                        pairs(ui, list);
                    });
                });
            }
        }

        let strip = Rect::from_min_size(rest.min, vec2(rest.width(), 28.0));
        rest.min.y = strip.bottom();
        ui.painter()
            .hline(strip.x_range(), strip.top() + 0.5, (1.0, BORDER));
        let copy = match view.as_deref() {
            Some(View::Text { document, .. }) => Some(&document.text),
            _ => None,
        };
        let mut save = false;
        area(
            ui,
            "network-body-bar",
            strip.shrink2(vec2(12.0, 0.0)),
            |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(text) = copy {
                        let button = Button::icon(icons::COPY, "Копировать тело").small();
                        if button.hint(ui, "Копировать тело").clicked() {
                            ui.ctx().copy_text(text.clone());
                        }
                    }
                    if !message.body.is_empty() {
                        let button = Button::icon(icons::DOWNLOAD, "Сохранить тело в файл");
                        save = button.small().hint(ui, "Сохранить тело в файл").clicked();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.label(RichText::new("Тело").size(12.0).color(TEXT));
                        let mut parts = Vec::new();
                        let kind = http::media_type(&message.headers);
                        if !kind.is_empty() && !message.body.is_empty() {
                            parts.push(kind);
                        }
                        if !message.body.is_empty() {
                            parts.push(size_text(message.body.len() as u64));
                        }
                        if let Some(encoding) = http::header(&message.headers, "Content-Encoding") {
                            parts.push(format!("сжато: {encoding}"));
                        }
                        if message.size > message.body.len() as u64 + 256 * 1024 {
                            parts.push("показано начало".into());
                        }
                        if !sent && exchange.finished.is_none() && exchange.socket.is_none() {
                            parts.push("загружается…".into());
                        }
                        let text = parts.join(" · ");
                        let width = ui.available_width();
                        ui.label(line(ui, &text, theme::sans(11.0), TEXT_DIM, width));
                    });
                });
            },
        );
        let name = if sent {
            "Тело запроса"
        } else {
            "Тело ответа"
        };
        self.body(ui, rest, (id, part), name, view.as_deref());
        if save {
            model.save_body(id, sent);
        }
    }

    fn body(&mut self, ui: &mut Ui, rect: Rect, key: (u64, Part), name: &str, view: Option<&View>) {
        ui.painter().rect_filled(rect, 0.0, BG_CODE);
        area(ui, "network-body", rect, |ui| match view {
            None => empty_state(ui, "Загрузка…", |_| {}),
            Some(View::Empty) => empty_state(ui, "Тела нет.", |_| {}),
            Some(View::Note(text)) => empty_state(ui, text, |_| {}),
            Some(View::Image(image)) => {
                let texture = self.texture.get_or_insert_with(|| {
                    let size = [image.width() as usize, image.height() as usize];
                    let pixels = ColorImage::from_rgba_unmultiplied(size, image);
                    ui.ctx()
                        .load_texture("network-image", pixels, TextureOptions::LINEAR)
                });
                let size = texture.resolution_vec2();
                let space = rect.shrink(16.0).size();
                let scale = (space / size).min_elem().clamp(0.01, 1.0);
                let place = Rect::from_center_size(rect.center(), size * scale);
                Image::new(&*texture).paint_at(ui, place);
            }
            Some(View::Text {
                name: file,
                document,
            }) => {
                let view = LineView {
                    id: Id::unique(("network-text", key)),
                    name,
                    row_height: 18.0,
                    font_size: 12.5,
                    numbers: *file != "body.bin",
                    follow: false,
                    scroll_to_end: false,
                    scroll_to: None,
                    side: None,
                    actions: None,
                };
                view.show(ui, document, &mut self.selection);
            }
        });
    }

    fn message_matches(&self, note: &Note) -> bool {
        if (note.about.service && !self.service)
            || (note.sent && self.direction == Direction::Received)
            || (!note.sent && self.direction == Direction::Sent)
        {
            return false;
        }
        self.message_filter.split_whitespace().all(|word| {
            let word = word.to_lowercase();
            note.about.name.to_lowercase().contains(&word)
                || note.about.preview.to_lowercase().contains(&word)
        })
    }

    /// What has been said over a WebSocket, and the chosen message in full.
    fn messages(&mut self, ui: &mut Ui, model: &mut Model, id: u64) {
        let chosen = self.message.filter(|(of, _)| *of == id).map(|(_, n)| n);
        let part = |number| match self.as_bytes {
            true => Part::Bytes(number),
            false => Part::Message(number),
        };
        let chosen_part = chosen.map(part);
        let view = chosen_part.and_then(|part| model.network_body(id, part));
        let Some(exchange) = model.network.get(id) else {
            return;
        };
        let Some(socket) = &exchange.socket else {
            return;
        };
        let full = ui.max_rect();
        let strip = Rect::from_min_size(full.min, vec2(full.width(), 34.0));
        ui.painter()
            .hline(strip.x_range(), strip.bottom() - 0.5, (1.0, BORDER));
        let inner = strip.shrink2(vec2(10.0, 0.0));
        // Some if another field was chosen as the name.
        let mut renamed = None;
        area(ui, "socket-bar", inner, |ui| {
            self.message_bar(ui, &socket.names, &mut renamed);
        });

        let note = chosen.and_then(|number| socket.get(number));
        let rest = full.with_min_y(strip.bottom());
        let y = rest.top() + rest.height() * self.message_share.clamp(0.15, 0.85);
        let list = if note.is_some() {
            rest.with_max_y(y)
        } else {
            rest
        };
        area(ui, "socket-list", list, |ui| {
            let shown: Vec<&Note> = socket
                .notes
                .iter()
                .rev()
                .filter(|note| self.message_matches(note))
                .collect();
            if shown.is_empty() {
                let text = match (socket.notes.is_empty(), exchange.finished.is_none()) {
                    (true, true) => "Соединение открыто. События появятся здесь.",
                    (true, false) => "Событий не было.",
                    _ => "По этому фильтру ничего нет.",
                };
                return empty_state(ui, text, |_| {});
            }
            let numbers: Vec<u64> = shown.iter().map(|note| note.number).collect();
            let place = || numbers.iter().position(|number| chosen == Some(*number));
            let reveal = std::mem::take(&mut self.reveal).then(place).flatten();
            let mut clicked = None;
            let list = &mut self.events;
            list.show(ui, id, MESSAGE_ROW, &numbers, reveal, |ui, index| {
                let selected = chosen == Some(numbers[index]);
                if message_row(ui, id, shown[index], selected) {
                    clicked = Some((numbers[index], selected));
                }
            });
            if let Some((number, selected)) = clicked {
                self.reveal = chosen.is_none();
                self.message = (!selected).then_some((id, number));
            }
        });
        let Some((note, part)) = note.zip(chosen_part) else {
            if let Some(path) = renamed {
                model.name_events_by(id, path);
            }
            return;
        };

        let line_rect = Rect::from_x_y_ranges(rest.x_range(), y..=y + 1.0);
        let head = Rect::from_min_size(pos2(rest.left(), y + 1.0), vec2(rest.width(), 30.0));
        area(ui, "socket-head", head.shrink2(vec2(12.0, 0.0)), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let close = Button::icon(icons::X, "Закрыть событие").small();
                if close.hint(ui, "Закрыть").clicked() {
                    self.message = None;
                }
                if let Some(View::Text { document, .. }) = view.as_deref() {
                    let copy = Button::icon(icons::COPY, "Копировать событие").small();
                    if copy.hint(ui, "Копировать содержимое").clicked() {
                        ui.ctx().copy_text(document.text.clone());
                    }
                }
                if !note.about.format.is_empty() {
                    let raw = Button::icon(icons::BINARY, "Показать байты").small();
                    let hint = "Показать сообщение как есть, байтами";
                    if raw.on(self.as_bytes).hint(ui, hint).clicked() {
                        self.as_bytes = !self.as_bytes;
                    }
                }
                let mut parts = vec![time::clock(note.time), size_text(note.message.size)];
                if !note.about.format.is_empty() {
                    parts.push(note.about.format.into());
                }
                if note.message.size > note.message.data.len() as u64 {
                    parts.push("показано начало".into());
                }
                let side = if note.sent {
                    "Отправлено"
                } else {
                    "Получено"
                };
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let title = match note.about.name.as_str() {
                        "" => side,
                        name => name,
                    };
                    let width = ui.available_width();
                    ui.label(line(ui, title, theme::bold(12.0), TEXT_BRIGHT, width * 0.5));
                    let text = parts.join(" · ");
                    let width = ui.available_width();
                    ui.label(line(ui, &text, theme::sans(11.0), TEXT_DIM, width));
                });
            });
        });
        let body = rest.with_min_y(head.bottom());
        if note.message.kind == Kind::Close {
            // Two bytes of a code and a reason, already readable in the list.
            area(ui, "socket-close", body, |ui| {
                empty_state(ui, &close_text(&note.about.preview), |_| {});
            });
        } else {
            self.body(ui, body, (id, part), "Содержимое события", view.as_deref());
        }
        if let (Some(at), _) = splitter(ui, "socket-split", line_rect, false) {
            self.message_share = (at - rest.top()) / rest.height();
        }
        if let Some(path) = renamed {
            model.name_events_by(id, path);
        }
    }

    fn message_bar(&mut self, ui: &mut Ui, names: &Names, renamed: &mut Option<Option<String>>) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button = Button::icon(icons::TAG, "Поле с названием события").small();
            let hint = match names.chosen() {
                Some(path) => format!("Название события берётся из поля «{path}»"),
                None => "Название события определяется само. Нажмите, чтобы выбрать поле".into(),
            };
            let response = button.on(names.chosen().is_some()).hint(ui, &hint);
            Popup::menu(&response).show(|ui| {
                ui.set_width(290.0);
                menu_title(ui, "Откуда брать название события");
                let automatic = MenuRow {
                    checked: names.chosen().is_none(),
                    hint: "По значениям, которые повторяются",
                    ..MenuRow::new("Определять автоматически")
                };
                if automatic.show(ui).clicked() {
                    *renamed = Some(None);
                }
                let options = names.options();
                if options.is_empty() {
                    menu_title(ui, "Поля появятся с первыми сообщениями");
                }
                ScrollArea::vertical()
                    .max_height(320.0)
                    .min_scrolled_height(320.0)
                    .show(ui, |ui| {
                        for (path, examples) in &options {
                            let row = MenuRow {
                                checked: names.chosen() == Some(path),
                                hint: examples,
                                ..MenuRow::new(path)
                            };
                            if row.show(ui).clicked() {
                                *renamed = Some(Some(path.clone()));
                            }
                        }
                    });
            });
            let button = Button::icon(icons::ACTIVITY, "Показывать ping и pong").small();
            let hint = "Показывать служебные сообщения: ping и pong";
            if button.on(self.service).hint(ui, hint).clicked() {
                self.service = !self.service;
            }
            for (direction, icon, name) in [
                (Direction::Sent, icons::ARROW_UP, "Только отправленные"),
                (Direction::Received, icons::ARROW_DOWN, "Только полученные"),
            ] {
                let on = self.direction == direction;
                let button = Button::icon(icon, name).small();
                if button.on(on).hint(ui, name).clicked() {
                    self.direction = if on { Direction::Both } else { direction };
                }
            }
            let width = ui.available_width();
            if width > 60.0 {
                let search = TextEdit::singleline(&mut self.message_filter)
                    .hint_text("Название или начало текста")
                    .margin(vec2(7.0, 3.0))
                    .desired_width(width - 20.0);
                let response = ui.add(search);
                response.widget_info(|| {
                    WidgetInfo::labeled(Role::TextInput, true, "Поиск по событиям")
                });
            }
        });
    }
}

/// `1000 reason` in words.
fn close_text(preview: &str) -> String {
    let (code, reason) = preview.split_once(' ').unwrap_or((preview, ""));
    let meaning = match code {
        "" => "без указания причины",
        "1000" => "обычное завершение",
        "1001" => "сторона уходит",
        "1002" => "ошибка протокола",
        "1003" => "неподдерживаемые данные",
        "1007" => "неверные данные",
        "1008" => "нарушение правил сервера",
        "1009" => "слишком большое сообщение",
        "1011" => "ошибка на сервере",
        "1012" => "сервер перезапускается",
        "1013" => "сервер перегружен",
        _ => "код приложения",
    };
    let mut text = format!("Соединение закрывается: {meaning}");
    if !code.is_empty() {
        text.push_str(&format!(" ({code})"));
    }
    if !reason.is_empty() {
        text.push_str(&format!(" — {reason}"));
    }
    text
}

/// Returns whether it was clicked.
fn message_row(ui: &mut Ui, id: u64, note: &Note, selected: bool) -> bool {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), MESSAGE_ROW));
    let id = Id::unique(("message", id, note.number));
    let response = ui.interact(rect, id, Sense::click());
    let about = &note.about;
    let side = if note.sent {
        "Отправлено"
    } else {
        "Получено"
    };
    let name = match about.name.as_str() {
        "" => format!("{side}: {}", about.preview),
        name => format!("{side}: {name}"),
    };
    response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, &name));
    if selected || response.hovered() {
        let fill = if selected { BG_ACTIVE } else { BG_HOVER };
        ui.painter().rect_filled(rect, 0.0, fill);
    }
    let y = rect.center().y;
    let (icon, color) = match note.sent {
        true => (icons::ARROW_UP, GREEN),
        false => (icons::ARROW_DOWN, BLUE),
    };
    draw_icon(ui.painter(), pos2(rect.left() + 18.0, y), icon, 13.0, color);
    let clock = time::clock(note.time);
    let clock = line(ui, &clock, theme::mono(11.0), TEXT_DIM, 100.0);
    let right = rect.right() - 12.0 - clock.size().x;
    draw_line(ui.painter(), right, y, clock);
    let edge = right - 10.0;
    let mut x = rect.left() + 32.0;
    if !about.name.is_empty() {
        let color = match (note.message.kind, about.service) {
            (Kind::Close, _) => YELLOW,
            (_, true) => TEXT_DIM,
            _ => TEXT_BRIGHT,
        };
        let width = (edge - x) * 0.6;
        let title = line(ui, &about.name, theme::bold(12.0), color, width);
        x = draw_line(ui.painter(), x, y, title) + 9.0;
    }
    let preview = line(ui, &about.preview, theme::mono(11.5), TEXT_DIM, edge - x);
    draw_line(ui.painter(), x, y, preview);
    response.clicked()
}

/// What is seen before anything has been recorded.
fn start(ui: &mut Ui, model: &mut Model) {
    let height = ui.available_height();
    ui.vertical_centered(|ui| {
        ui.add_space((height * 0.28).max(8.0));
        ui.label(
            RichText::new(icons::ACTIVITY)
                .font(theme::icon_font(40.0))
                .color(BLUE),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("Инспектор сети")
                .font(theme::bold(18.0))
                .color(TEXT_BRIGHT),
        );
        let text = "Покажет запросы и ответы приложений на устройстве: адреса, заголовки, тела и \
                    скорость сети. На время записи трафик устройства идёт через этот компьютер, \
                    после остановки настройки возвращаются.";
        ui.scope(|ui| {
            ui.set_max_width(460.0);
            ui.add(Label::new(RichText::new(text).color(TEXT_DIM)).wrap());
        });
        ui.add_space(6.0);
        if let Some(reason) = model.network_blocked() {
            ui.label(RichText::new(reason).size(12.0).color(YELLOW));
        }
    });
}

/// Two numbers and how they changed over the last minute.
fn graph(ui: &mut Ui, model: &Model, rect: Rect) {
    ui.painter().rect_filled(rect, 0.0, BG_CODE);
    for y in [rect.top() + 0.5, rect.bottom() - 0.5] {
        ui.painter().hline(rect.x_range(), y, (1.0, BORDER));
    }
    let network = &model.network;
    let speed = network.speed.current();
    let colors = [GREEN, BLUE];
    let left = rect.left() + 14.0;
    // Received is what people look for first.
    for (row, side) in [1, 0].into_iter().enumerate() {
        let y = rect.top() + 21.0 + row as f32 * 20.0;
        let icon = if side == 1 {
            icons::ARROW_DOWN
        } else {
            icons::ARROW_UP
        };
        draw_icon(ui.painter(), pos2(left + 5.0, y), icon, 13.0, colors[side]);
        let text = format!("{}/с", size_text(speed[side]));
        let galley = line(ui, &text, theme::bold(13.0), TEXT_BRIGHT, 110.0);
        draw_line(ui.painter(), left + 16.0, y, galley);
    }
    let total = format!(
        "{} запр. · ↓{} ↑{}",
        with_spaces(network.exchanges.len()),
        size_text(network.total[1]),
        size_text(network.total[0])
    );
    let galley = line(ui, &total, theme::sans(11.0), TEXT_DIM, 190.0);
    draw_line(ui.painter(), left, rect.bottom() - 13.0, galley);

    let plot = Rect::from_min_max(
        pos2(rect.left() + 215.0, rect.top() + 14.0),
        pos2(rect.right() - 12.0, rect.bottom() - 8.0),
    );
    if plot.width() < 60.0 {
        return;
    }
    let slots = &network.speed.slots;
    let peak = slots.iter().flatten().copied().max().unwrap_or(0).max(512);
    for part in 0..=2 {
        let y = plot.bottom() - plot.height() * part as f32 / 2.0;
        let stroke = Stroke::new(1.0, BORDER.gamma_multiply(0.6));
        ui.painter().hline(plot.x_range(), y.round() + 0.5, stroke);
    }
    let step = plot.width() / (Speed::SLOTS - 1) as f32;
    for side in [1, 0] {
        let point = |(index, slot): (usize, &[u64; 2])| {
            let height = slot[side] as f32 / peak as f32 * plot.height();
            pos2(plot.left() + index as f32 * step, plot.bottom() - height)
        };
        let points: Vec<Pos2> = slots.iter().enumerate().map(point).collect();
        for pair in points.windows(2) {
            if pair.iter().any(|p| p.y < plot.bottom()) {
                let bottom = |x| pos2(x, plot.bottom());
                let area = vec![pair[0], pair[1], bottom(pair[1].x), bottom(pair[0].x)];
                let fill = colors[side].gamma_multiply(0.18);
                ui.painter()
                    .add(Shape::convex_polygon(area, fill, Stroke::NONE));
            }
        }
        ui.painter()
            .add(Shape::line(points, Stroke::new(1.5, colors[side])));
    }
    let slots_per_second = 1000 / Speed::SLOT.as_millis() as u64;
    let text = format!("{}/с", size_text(peak * slots_per_second));
    let galley = line(ui, &text, theme::sans(10.0), TEXT_DIM, 90.0);
    let x = plot.right() - galley.size().x;
    draw_line(ui.painter(), x, plot.top() - 6.0, galley);
}

/// Returns what was asked for with a click or in its menu.
fn row(ui: &mut Ui, exchange: &Exchange, selected: bool, can_send: Option<&str>) -> Option<Wish> {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let id = Id::unique(("exchange", exchange.id));
    let response = ui.interact(rect, id, Sense::click());
    let opaque = exchange.is_opaque();
    let title = match (&exchange.operation, opaque) {
        (_, true) => exchange.host.clone(),
        // All of GraphQL goes to one address; the operation tells the requests apart.
        (Some(operation), _) => format!("{operation} · {}", exchange.path),
        (None, false) => exchange.path.clone(),
    };
    let name = format!("{} {title}", exchange.method);
    response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, &name));
    if selected || response.hovered() {
        let fill = if selected { BG_ACTIVE } else { BG_HOVER };
        ui.painter().rect_filled(rect, 0.0, fill);
    }
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        (1.0, BORDER.gamma_multiply(0.5)),
    );
    let (top, bottom) = (rect.top() + 15.0, rect.top() + 32.0);

    let mark = pos2(rect.left() + 30.0, rect.center().y);
    match (exchange.status, &exchange.error) {
        _ if opaque && exchange.finished.is_some() => {
            draw_icon(ui.painter(), mark, icons::LOCK, 14.0, TEXT_DIM);
        }
        (Some(status), _) => {
            let color = status_color(status);
            let badge = Rect::from_center_size(mark, vec2(36.0, 20.0));
            ui.painter()
                .rect_filled(badge, 5.0, color.gamma_multiply(0.16));
            let galley = line(ui, &status.to_string(), theme::bold(11.5), color, 36.0);
            let x = mark.x - galley.size().x / 2.0;
            draw_line(ui.painter(), x, mark.y, galley);
        }
        (None, Some(_)) => draw_icon(ui.painter(), mark, icons::CIRCLE_X, 16.0, RED),
        (None, None) => draw_spinner(ui, mark, 15.0, ACCENT),
    }

    let time = milliseconds(exchange.duration());
    let slow =
        !opaque && exchange.socket.is_none() && exchange.duration() >= Duration::from_secs(1);
    let color = if slow { YELLOW } else { TEXT };
    let time = line(ui, &time, theme::sans(11.5), color, 80.0);
    let size = size_text(exchange.response.size + exchange.request.size);
    let size = line(ui, &size, theme::sans(11.0), TEXT_DIM, 80.0);
    let right = rect.right() - 12.0;
    let edge = right - time.size().x.max(size.size().x) - 10.0;
    let x = right - time.size().x;
    draw_line(ui.painter(), x, top, time);
    let x = right - size.size().x;
    draw_line(ui.painter(), x, bottom, size);

    let mut x = rect.left() + 58.0;
    if !opaque {
        let color = method_color(&exchange.method);
        let method = line(ui, &exchange.method, theme::bold(11.5), color, 70.0);
        x = draw_line(ui.painter(), x, top, method) + 7.0;
    }
    let title = line(ui, &title, theme::sans(TEXT_SIZE), TEXT_BRIGHT, edge - x);
    draw_line(ui.painter(), x, top, title);
    let kind = match &exchange.socket {
        Some(socket) => format!(
            "WebSocket · событий: {}",
            with_spaces(socket.count as usize)
        ),
        None => http::short_type(&exchange.response.headers),
    };
    let mut below = match (&exchange.error, opaque) {
        (Some(error), _) => error.clone(),
        (None, true) => "HTTPS без расшифровки".into(),
        (None, false) => exchange.host.clone(),
    };
    if exchange.rule.is_some() {
        below = format!("подмена · {below}");
    }
    if exchange.resent {
        below = format!("повтор · {below}");
    }
    if !kind.is_empty() {
        below = format!("{below} · {kind}");
    }
    let color = match exchange.error.is_some() && !opaque {
        true => RED,
        false => TEXT_DIM,
    };
    let left = rect.left() + 58.0;
    let below = line(ui, &below, theme::sans(11.0), color, edge - left);
    draw_line(ui.painter(), left, bottom, below);

    let mut wish = response.clicked().then_some(Wish::Select);
    response.context_menu(|ui| {
        ui.set_width(210.0);
        copy_menu(ui, exchange);
        ui.separator();
        for (action, title) in [
            (Wish::OnlyHost, "Только этот сервер"),
            (Wish::HideHost, "Скрыть этот сервер"),
        ] {
            if MenuRow::new(title).show(ui).clicked() {
                wish = Some(action);
                ui.close();
            }
        }
        if !opaque {
            ui.separator();
            let actions = [
                (Wish::Resend, icons::SEND, "Повторить запрос", true),
                (Wish::Edit, icons::PENCIL, "Изменить и повторить…", true),
                (Wish::Mock, icons::REPLACE, "Подменить ответ…", false),
            ];
            for (action, icon, title, sends) in actions {
                // The greeting of a WebSocket cannot be said twice.
                if sends && exchange.socket.is_some() {
                    continue;
                }
                let row = MenuRow {
                    icon: Some(icon),
                    enabled: !sends || can_send.is_none(),
                    hint: can_send.filter(|_| sends).unwrap_or(""),
                    ..MenuRow::new(title)
                };
                if row.show(ui).clicked() {
                    wish = Some(action);
                    ui.close();
                }
            }
        }
    });
    wish
}

fn copy_menu(ui: &mut Ui, exchange: &Exchange) {
    if MenuRow::new("Копировать адрес").show(ui).clicked() {
        ui.ctx().copy_text(exchange.url());
        ui.close();
    }
    if !exchange.is_opaque() && MenuRow::new("Копировать как cURL").show(ui).clicked()
    {
        ui.ctx().copy_text(exchange.curl());
        ui.close();
    }
}

/// The address and the outcome. Returns what was asked for with its buttons.
fn summary(ui: &mut Ui, exchange: &Exchange, can_send: Option<&str>) -> Option<Wish> {
    let rect = ui.max_rect();
    let y = rect.top() + 20.0;
    let mut x = rect.left();
    if let Some(status) = exchange.status {
        let text = format!("{status} {}", http::reason(status));
        x = pill(ui, x, y, text.trim(), status_color(status)) + 6.0;
    }
    let method = if exchange.is_opaque() {
        "HTTPS"
    } else {
        &exchange.method
    };
    x = pill(ui, x, y, method, method_color(method)) + 10.0;
    let mut wish = None;
    let buttons = Rect::from_min_max(
        pos2(rect.right() - 134.0, y - 14.0),
        pos2(rect.right(), y + 14.0),
    );
    let facts = format!(
        "{} · ↓{} ↑{}",
        milliseconds(exchange.duration()),
        size_text(exchange.response.size),
        size_text(exchange.request.size)
    );
    let facts = line(
        ui,
        &facts,
        theme::sans(11.5),
        TEXT_DIM,
        buttons.left() - x - 4.0,
    );
    draw_line(ui.painter(), x, y, facts);
    area(ui, "network-actions", buttons, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button = Button::icon(icons::X, "Закрыть подробности").small();
            if button.hint(ui, "Закрыть").clicked() {
                wish = Some(Wish::Close);
            }
            if !exchange.is_opaque() && exchange.socket.is_none() {
                let hint = can_send.unwrap_or("Изменить запрос и отправить ещё раз");
                let button = Button::icon(icons::PENCIL, "Изменить и повторить").small();
                if button.enabled(can_send.is_none()).hint(ui, hint).clicked() {
                    wish = Some(Wish::Edit);
                }
                let hint = can_send.unwrap_or("Отправить этот запрос ещё раз");
                let button = Button::icon(icons::SEND, "Повторить запрос").small();
                if button.enabled(can_send.is_none()).hint(ui, hint).clicked() {
                    wish = Some(Wish::Resend);
                }
            }
            if !exchange.is_opaque() {
                let button = Button::icon(icons::ZAP, "Копировать как cURL").small();
                if button.hint(ui, "Копировать как команду cURL").clicked() {
                    ui.ctx().copy_text(exchange.curl());
                }
            }
            let button = Button::icon(icons::COPY, "Копировать адрес").small();
            if button.hint(ui, "Копировать адрес").clicked() {
                ui.ctx().copy_text(exchange.url());
            }
        });
    });
    // Two lines are enough for most addresses; the rest is in the tooltip.
    let url = exchange.url();
    let mut job = eframe::egui::text::LayoutJob::simple(
        url.clone(),
        theme::mono(12.0),
        TEXT_BRIGHT,
        rect.width(),
    );
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let place = Rect::from_min_size(pos2(rect.left(), rect.top() + 38.0), galley.size());
    ui.painter().galley(place.min, galley, TEXT_BRIGHT);
    ui.interact(place, Id::unique("network-url"), Sense::hover())
        .on_hover_text(url);
    wish
}

/// A header that opens and closes what is below. Returns whether it was clicked.
fn fold(ui: &mut Ui, rect: Rect, number: usize, title: &str, open: bool) -> bool {
    let id = Id::unique(("network-fold", number));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, true, open, title));
    let color = if response.hovered() {
        TEXT_BRIGHT
    } else {
        TEXT
    };
    let y = rect.center().y;
    let arrow = if open {
        icons::CHEVRON_DOWN
    } else {
        icons::CHEVRON_RIGHT
    };
    draw_icon(
        ui.painter(),
        pos2(rect.left() + 13.0, y),
        arrow,
        13.0,
        color,
    );
    let galley = line(ui, title, theme::sans(12.0), color, rect.width() - 30.0);
    draw_line(ui.painter(), rect.left() + 24.0, y, galley);
    response.clicked()
}

/// Names and values in two columns; a click copies the value.
fn pairs(ui: &mut Ui, list: &[(String, String)]) {
    ui.spacing_mut().item_spacing.y = 0.0;
    for (name, value) in list {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 21.0), Sense::click());
        response
            .widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{name}: {value}")));
        if response.hovered() {
            ui.painter().rect_filled(rect, 0.0, BG_HOVER);
        }
        let y = rect.center().y;
        let column = (rect.width() * 0.36).min(210.0);
        let galley = line(ui, name, theme::sans(12.0), TEXT_DIM, column - 8.0);
        draw_line(ui.painter(), rect.left() + 12.0, y, galley);
        let x = rect.left() + 12.0 + column;
        let galley = line(
            ui,
            value,
            theme::mono(11.5),
            TEXT_BRIGHT,
            rect.right() - x - 10.0,
        );
        draw_line(ui.painter(), x, y, galley);
        if response.clicked() {
            ui.ctx().copy_text(value.clone());
        }
        response.on_hover_text(format!("{name}: {value}\n\nНажмите, чтобы скопировать"));
    }
}

/// Where the time went, how fast it was, and what the address asks for.
fn overview(ui: &mut Ui, exchange: &Exchange) {
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(8.0);
        if let Some(error) = &exchange.error {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            let color = if exchange.is_opaque() { YELLOW } else { RED };
            let width = rect.width() - 24.0;
            let galley = ui
                .painter()
                .layout(format!("{error}."), theme::sans(12.5), color, width);
            let height = galley.size().y;
            ui.painter()
                .galley(rect.min + vec2(12.0, 0.0), galley, color);
            ui.add_space(height + 10.0);
        } else if exchange.is_opaque() {
            let text = "Содержимое зашифровано. Здесь видны только адрес, время и объём.";
            ui.horizontal_wrapped(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new(text).size(12.5).color(TEXT_DIM));
            });
            ui.add_space(10.0);
        }
        timeline(ui, exchange);
        let mut facts = vec![("Начало".to_string(), time::date_time(exchange.time / 1000))];
        let mut fact = |name: &str, value: String| facts.push((name.into(), value));
        if let Some(rule) = &exchange.rule {
            fact("Правило подмены", rule.clone());
        }
        if exchange.resent {
            fact("Источник", "повтор из StudioLite".into());
        }
        if exchange.http2 {
            fact("Протокол", "HTTP/2".into());
        }
        fact("Всего", milliseconds(exchange.duration()));
        if let Some(responded) = exchange.responded {
            let waited = responded.saturating_duration_since(exchange.started);
            let end = exchange.finished.unwrap_or_else(Instant::now);
            let loaded = end.saturating_duration_since(responded);
            fact("Ожидание ответа", milliseconds(waited));
            fact("Загрузка ответа", milliseconds(loaded));
            // Over a moment, the speed would say nothing.
            if loaded >= Duration::from_millis(5) {
                let speed = exchange.response.size as f64 / loaded.as_secs_f64();
                fact(
                    "Скорость загрузки",
                    format!("{}/с", size_text(speed as u64)),
                );
            }
        }
        fact("Получено", size_text(exchange.response.size));
        fact("Отправлено", size_text(exchange.request.size));
        fact("Сервер", exchange.host.clone());
        pairs(ui, &facts);
        let query = exchange.path.split_once('?').map(|(_, query)| query);
        let query = http::query_pairs(query.unwrap_or(""));
        if !query.is_empty() {
            ui.add_space(8.0);
            menu_title(ui, "Параметры адреса");
            ui.add_space(4.0);
            pairs(ui, &query);
        }
        ui.add_space(8.0);
    });
}

/// Waiting and loading as two parts of one bar.
fn timeline(ui: &mut Ui, exchange: &Exchange) {
    let total = exchange.duration().as_secs_f32();
    let (Some(responded), true) = (exchange.responded, total > 0.0) else {
        return;
    };
    let waited = responded.saturating_duration_since(exchange.started);
    let share = (waited.as_secs_f32() / total).clamp(0.0, 1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    let bar = Rect::from_min_size(rect.min + vec2(12.0, 0.0), vec2(rect.width() - 24.0, 10.0));
    let middle = bar.left() + bar.width() * share;
    let radius = CornerRadius::same(4);
    ui.painter().rect_filled(bar, radius, BLUE);
    ui.painter()
        .rect_filled(bar.with_max_x(middle), radius, YELLOW);
    ui.painter()
        .rect_stroke(bar, radius, Stroke::new(1.0, BG), StrokeKind::Outside);
    let mut x = bar.left();
    for (color, text) in [(YELLOW, "ожидание"), (BLUE, "загрузка")] {
        let y = bar.bottom() + 13.0;
        ui.painter().circle_filled(pos2(x + 4.0, y), 3.5, color);
        let galley = line(ui, text, theme::sans(11.0), TEXT_DIM, 100.0);
        x = draw_line(ui.painter(), x + 12.0, y, galley) + 14.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_being_read_stay_in_place() {
        let mut list = NewestFirst::default();
        // At the top the list follows new rows.
        assert_eq!(list.moved_to(&[9, 8, 7], 10.0), None);
        list.first = Some((7, 4.0));
        list.offset = 24.0;
        assert_eq!(list.moved_to(&[9, 8, 7], 10.0), None);
        assert_eq!(list.moved_to(&[12, 11, 9, 8, 7], 10.0), Some(44.0));
        // The row itself is gone: its place is still known.
        assert_eq!(list.moved_to(&[12, 9, 8, 6], 10.0), Some(34.0));
    }
}
