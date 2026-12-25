//! Which requests are listed: by server, method and kind of content.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{
    Popup, PopupCloseBehavior, RichText, Role, ScrollArea, Sense, Ui, WidgetInfo, vec2,
};

use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::model::network::{Exchange, Network};
use crate::text::http;
use crate::text::traffic::{self, Kind};

#[derive(Default)]
pub struct Filter {
    /// By their places in `Kind::all` and `traffic::methods`.
    hidden_kinds: [bool; 5],
    hidden_methods: [bool; 6],
    hidden_hosts: BTreeSet<String>,
    /// Nothing but this server.
    pub only_host: Option<String>,
    /// Statistics, advertising and the like are left out.
    hide_services: bool,
    /// Connections that could not be read are left out.
    hide_opaque: bool,
}

impl Filter {
    pub fn is_active(&self) -> bool {
        let any = |hidden: &[bool]| hidden.contains(&true);
        any(&self.hidden_kinds)
            || any(&self.hidden_methods)
            || !self.hidden_hosts.is_empty()
            || self.only_host.is_some()
            || self.hide_services
            || self.hide_opaque
    }

    pub fn hide_host(&mut self, host: &str) {
        self.hidden_hosts.insert(host.into());
        self.only_host = None;
    }

    pub fn matches(&self, exchange: &Exchange) -> bool {
        let host = &exchange.host;
        if self.only_host.as_ref().is_some_and(|only| only != host)
            || self.hidden_hosts.contains(host)
            || (self.hide_services && traffic::is_service(host))
            || (self.hide_opaque && exchange.is_opaque())
        {
            return false;
        }
        // What is inside an encrypted connection is not known.
        if exchange.is_opaque() {
            return true;
        }
        let kind = match &exchange.socket {
            Some(_) => Kind::Socket,
            // Nothing is known before the answer, and nothing is hidden for that.
            None if exchange.status.is_none() => return self.method_shown(exchange),
            None => Kind::of(&http::media_type(&exchange.response.headers)),
        };
        let place = Kind::all().iter().position(|known| known.0 == kind);
        !place.is_some_and(|place| self.hidden_kinds[place]) && self.method_shown(exchange)
    }

    fn method_shown(&self, exchange: &Exchange) -> bool {
        !self.hidden_methods[traffic::method_index(&exchange.method)]
    }

    /// The button with its menu.
    pub fn button(&mut self, ui: &mut Ui, network: &Network) {
        let button = Button::icon(
            icons::LIST_FILTER,
            tr!("Фильтры запросов", "Request filters"),
        )
        .small();
        let hint = tr!(
            "Фильтры: сервер, метод, тип содержимого",
            "Filters: server, method, content type"
        );
        let response = button.on(self.is_active()).hint(ui, hint);
        Popup::from_toggle_button_response(&response)
            .width(300.0)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(300.0);
                self.menu(ui, network);
            });
    }

    fn menu(&mut self, ui: &mut Ui, network: &Network) {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.horizontal(|ui| {
            ui.add_space(9.0);
            ui.label(RichText::new(tr!("Фильтры", "Filters")).font(theme::bold(12.0)));
            ui.with_layout(
                eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                |ui| {
                    let reset = Button::text(tr!("Сбросить", "Reset")).small().outlined();
                    if reset.enabled(self.is_active()).show(ui).clicked() {
                        *self = Self::default();
                    }
                },
            );
        });
        let service = MenuRow {
            checked: self.hide_services,
            hint: tr!(
                "статистика, реклама, отчёты об ошибках, сервисы Google и производителя телефона",
                "analytics, ads, crash reports, services of Google and the phone maker"
            ),
            ..MenuRow::new(tr!("Скрыть служебные запросы", "Hide service requests"))
        };
        if service.show(ui).clicked() {
            self.hide_services = !self.hide_services;
        }
        let opaque = MenuRow {
            checked: self.hide_opaque,
            hint: tr!(
                "HTTPS, у которого видны только адрес и объём",
                "HTTPS with only the address and size visible"
            ),
            ..MenuRow::new(tr!("Скрыть нерасшифрованные", "Hide undecrypted"))
        };
        if opaque.show(ui).clicked() {
            self.hide_opaque = !self.hide_opaque;
        }
        ui.separator();
        menu_title(ui, tr!("Тип содержимого", "Content type"));
        let kinds: Vec<&str> = Kind::all().iter().map(|kind| kind.1).collect();
        toggles(ui, &kinds, &mut self.hidden_kinds);
        menu_title(ui, tr!("Метод", "Method"));
        toggles(ui, &traffic::methods(), &mut self.hidden_methods);
        ui.separator();

        let mut hosts: BTreeMap<&str, usize> = BTreeMap::new();
        for exchange in &network.exchanges {
            *hosts.entry(&exchange.host).or_default() += 1;
        }
        let mut hosts: Vec<(&str, usize)> = hosts.into_iter().collect();
        hosts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        menu_title(ui, &trf!("Серверы: {}", "Servers: {}", hosts.len()));
        if let Some(only) = self.only_host.clone() {
            let title = trf!("Только {only}", "Only {only}");
            let row = MenuRow {
                checked: true,
                hint: tr!("нажмите, чтобы показать все", "click to show all"),
                ..MenuRow::new(&title)
            };
            if row.show(ui).clicked() {
                self.only_host = None;
            }
            return;
        }
        if hosts.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(9.0);
                ui.label(
                    RichText::new(tr!("Запросов пока нет", "No requests yet"))
                        .size(12.0)
                        .color(TEXT_DIM),
                );
            });
        }
        let height = (hosts.len() as f32 * 26.0).min(234.0);
        // Otherwise the menu cuts the list short, for it does not know its height in advance.
        let scroll = ScrollArea::vertical().max_height(height);
        scroll.min_scrolled_height(height).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (host, count) in hosts {
                let shown = !self.hidden_hosts.contains(host);
                let size = vec2(ui.available_width(), 26.0);
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                response.widget_info(|| WidgetInfo::selected(Role::MenuItem, true, shown, host));
                if response.hovered() {
                    ui.painter().rect_filled(rect, 5.0, BG_ACTIVE);
                }
                let y = rect.center().y;
                if shown {
                    let at = eframe::egui::pos2(rect.left() + 16.0, y);
                    draw_icon(ui.painter(), at, icons::CHECK, 13.0, BLUE);
                }
                let count = line(ui, &count.to_string(), theme::sans(11.0), TEXT_DIM, 60.0);
                let right = rect.right() - 9.0 - count.size().x;
                draw_line(ui.painter(), right, y, count);
                let color = if shown { TEXT_BRIGHT } else { TEXT_DIM };
                let left = rect.left() + 30.0;
                let name = line(ui, host, theme::sans(TEXT_SIZE), color, right - left - 8.0);
                draw_line(ui.painter(), left, y, name);
                if response.clicked() && !self.hidden_hosts.remove(host) {
                    self.hidden_hosts.insert(host.to_string());
                }
            }
        });
    }
}

/// Small buttons, lit for what is shown. `hidden` is changed by clicks.
fn toggles(ui: &mut Ui, names: &[&str], hidden: &mut [bool]) {
    let margin = eframe::egui::Margin::symmetric(9, 0);
    eframe::egui::Frame::new()
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for (name, hidden) in names.iter().zip(hidden) {
                    let button = Button::text(name).small().outlined().on(!*hidden);
                    if button.show(ui).clicked() {
                        *hidden = !*hidden;
                    }
                }
            });
        });
}
