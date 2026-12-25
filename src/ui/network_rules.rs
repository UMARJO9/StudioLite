//! The window with the rules that answer in place of the server, and the menu that slows the
//! network down.

use eframe::egui::{
    Align, DragValue, Frame, Id, Key, Label, Layout, Margin, Modal, Modifiers, Popup, Rect,
    RichText, Role, ScrollArea, Sense, TextEdit, Ui, WidgetInfo, vec2,
};

use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::backend::network::rules::{Action, Rule, Shaping};
use crate::model::Model;
use crate::model::network::Exchange;
use crate::text::http::{self, Body};

const WIDTH: f32 = 780.0;
const HEIGHT: f32 = 430.0;
const LIST: f32 = 260.0;

#[derive(Default)]
pub struct RulesWindow {
    pub open: bool,
    /// The rule being edited.
    selected: usize,
}

/// A rule that gives the same answer as the server has given to this request.
pub fn rule_from(exchange: &Exchange) -> Rule {
    let path = exchange.path.split('?').next().unwrap_or("");
    let response = &exchange.response;
    let body = match http::readable(&response.headers, &response.body) {
        Body::Text { text, .. } => text,
        _ => String::new(),
    };
    let kind = http::media_type(&response.headers);
    Rule {
        method: exchange.method.clone(),
        pattern: format!("{}{path}", exchange.host),
        status: exchange.status.unwrap_or(200),
        content_type: match kind.is_empty() {
            true => "application/json".into(),
            false => kind,
        },
        body,
        ..Rule::default()
    }
}

impl RulesWindow {
    /// Opens the window on a new rule.
    pub fn add(&mut self, model: &mut Model, rule: Rule) {
        let mut rules = model.network.rules.clone();
        rules.push(rule);
        self.selected = rules.len() - 1;
        self.open = true;
        model.set_rules(rules);
    }

    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        if !self.open {
            return;
        }
        let screen = ui.ctx().content_rect();
        let frame = Frame::popup(ui.style()).inner_margin(Margin::ZERO);
        let modal = Modal::new(Id::unique("network-rules")).frame(frame);
        let mut rules = model.network.rules.clone();
        let modal = modal.show(ui.ctx(), |ui| {
            ui.set_width(WIDTH.min(screen.width() - 40.0));
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let mut close = false;
            let margin = Margin {
                left: 16,
                right: 10,
                top: 12,
                bottom: 8,
            };
            Frame::new().inner_margin(margin).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let title = RichText::new(tr!("Подмена ответов", "Response mocking"));
                    ui.label(title.font(theme::bold(16.0)).color(TEXT_BRIGHT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let button =
                            Button::icon(icons::X, tr!("Закрыть правила", "Close the rules"))
                                .small();
                        close = button.hint(ui, tr!("Закрыть", "Close")).clicked();
                    });
                });
                let text = tr!(
                    "Приложение получит ваш ответ вместо ответа сервера, задержку или \
                            обрыв связи. Действует на запросы, содержимое которых видно: HTTP \
                            и расшифрованный HTTPS.",
                    "The app will get your response instead of the server's, a delay or a \
                     dropped connection. Works for requests whose content is visible: HTTP \
                     and decrypted HTTPS."
                );
                ui.add(Label::new(RichText::new(text).size(12.0).color(TEXT_DIM)).wrap());
            });
            let y = ui.min_rect().bottom();
            ui.painter()
                .hline(ui.max_rect().x_range(), y, (1.0, BORDER));
            let height = HEIGHT.min(screen.height() - 190.0).max(200.0);
            let size = vec2(ui.available_width(), height);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let list = rect.with_max_x(rect.left() + LIST);
            let line = Rect::from_x_y_ranges(list.right()..=list.right() + 1.0, rect.y_range());
            ui.painter().rect_filled(line, 0.0, BORDER);
            area(ui, "rules-list", list, |ui| self.list(ui, &mut rules));
            area(
                ui,
                "rules-editor",
                rect.with_min_x(line.right()),
                |ui| match rules.get_mut(self.selected) {
                    Some(rule) => editor(ui, rule),
                    None => empty_state(
                        ui,
                        tr!(
                            "Правил пока нет. Добавьте новое или нажмите правой кнопкой на запрос \
                         в списке — «Подменить ответ…».",
                            "No rules yet. Add one, or right-click a request in the list \
                             and choose “Mock the response…”."
                        ),
                        |_| {},
                    ),
                },
            );
            close
        });
        // The window is placed by its former size, which is not known at first.
        let shift = modal.response.rect.center() - screen.center();
        if shift.length() > 1.0 {
            ui.ctx().request_repaint();
        }
        if rules != model.network.rules {
            model.set_rules(rules);
        }
        let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if modal.inner || escape {
            self.open = false;
        }
    }

    fn list(&mut self, ui: &mut Ui, rules: &mut Vec<Rule>) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut remove = None;
        let rows = ScrollArea::vertical().id_salt("rules-rows");
        let rows = rows.max_height(ui.available_height() - 44.0);
        rows.auto_shrink([false, false]).show(ui, |ui| {
            for (index, rule) in rules.iter_mut().enumerate() {
                let size = vec2(ui.available_width(), 44.0);
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                let selected = self.selected == index;
                let title = rule.title();
                response
                    .widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, &title));
                if selected || response.hovered() {
                    let fill = if selected { BG_ACTIVE } else { BG_HOVER };
                    ui.painter().rect_filled(rect, 0.0, fill);
                }
                let y = rect.center().y;
                let toggle = rect.with_max_x(rect.left() + 34.0);
                let name = trf!("Включить: {title}", "Turn on: {title}");
                let on = area(ui, &format!("rule-on-{index}"), toggle.shrink(6.0), |ui| {
                    let button = Button::icon(icons::CHECK, &name).small().on(rule.enabled);
                    let hint = match rule.enabled {
                        true => tr!("Правило включено", "The rule is on"),
                        false => tr!("Правило выключено", "The rule is off"),
                    };
                    button.hint(ui, hint).clicked()
                });
                if on {
                    rule.enabled = !rule.enabled;
                }
                let bin = rect.with_min_x(rect.right() - 32.0);
                let name = trf!("Удалить: {title}", "Delete: {title}");
                let delete = area(ui, &format!("rule-del-{index}"), bin.shrink(6.0), |ui| {
                    let button = Button::icon(icons::TRASH_2, &name).small();
                    button
                        .hint(ui, tr!("Удалить правило", "Delete the rule"))
                        .clicked()
                });
                if delete {
                    remove = Some(index);
                }
                let left = rect.left() + 38.0;
                let width = bin.left() - left - 4.0;
                let color = if rule.enabled { TEXT_BRIGHT } else { TEXT_DIM };
                let text = line(ui, &title, theme::sans(TEXT_SIZE), color, width);
                draw_line(ui.painter(), left, y - 8.0, text);
                let about = line(ui, &about(rule), theme::sans(11.0), TEXT_DIM, width);
                draw_line(ui.painter(), left, y + 9.0, about);
                if response.clicked() {
                    self.selected = index;
                }
            }
        });
        if let Some(index) = remove {
            rules.remove(index);
            self.selected = self.selected.min(rules.len().saturating_sub(1));
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            let add = Button::text(tr!("Добавить правило", "Add a rule")).with_icon(icons::PLUS);
            if add.outlined().show(ui).clicked() {
                rules.push(Rule::default());
                self.selected = rules.len() - 1;
            }
        });
    }
}

/// What a rule does, in a few words.
fn about(rule: &Rule) -> String {
    let delay = match rule.delay_ms {
        0 => String::new(),
        ms => trf!(" · задержка {ms} мс", " · {ms} ms delay"),
    };
    match rule.action {
        Action::Respond => trf!("ответ {}{delay}", "response {}{delay}", rule.status),
        Action::Fail => trf!("обрыв связи{delay}", "dropped connection{delay}"),
        Action::Pass if rule.delay_ms == 0 => tr!("ничего не меняет", "changes nothing").into(),
        Action::Pass => trf!("задержка {} мс", "{} ms delay", rule.delay_ms),
    }
}

fn label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(TEXT_BRIGHT));
}

/// Small buttons of which one is chosen. Returns the clicked one.
fn choice<T: Copy + PartialEq>(ui: &mut Ui, options: &[(T, &str)], chosen: T) -> Option<T> {
    let mut clicked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (value, title) in options {
            let button = Button::text(title).small().outlined().on(*value == chosen);
            if button.show(ui).clicked() {
                clicked = Some(*value);
            }
        }
    });
    clicked
}

fn editor(ui: &mut Ui, rule: &mut Rule) {
    let scroll = ScrollArea::vertical().id_salt("rule-editor");
    scroll.auto_shrink(false).show(ui, |ui| {
        Frame::new().inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 5.0;
            let name = ui.label(
                RichText::new(tr!("Адрес содержит", "The address contains"))
                    .size(12.0)
                    .color(TEXT_BRIGHT),
            );
            let edit = TextEdit::singleline(&mut rule.pattern)
                .hint_text(tr!(
                    "api.shop.com/cart  или  */users/*/orders",
                    "api.shop.com/cart  or  */users/*/orders"
                ))
                .margin(vec2(7.0, 5.0))
                .desired_width(f32::INFINITY);
            ui.add(edit).labelled_by(name.id);
            let text = tr!(
                "Любая часть адреса; * заменяет что угодно. Регистр не важен.",
                "Any part of the address; * stands for anything. Case does not matter."
            );
            ui.label(RichText::new(text).size(11.0).color(TEXT_DIM));
            ui.add_space(4.0);

            label(ui, tr!("Метод", "Method"));
            let methods = ["", "GET", "POST", "PUT", "PATCH", "DELETE"];
            let current = rule.method.trim().to_uppercase();
            let known = methods.iter().position(|method| *method == current);
            let options: Vec<(usize, &str)> = methods
                .iter()
                .enumerate()
                .map(|(index, method)| {
                    (
                        index,
                        if index == 0 {
                            tr!("Любой", "Any")
                        } else {
                            method
                        },
                    )
                })
                .collect();
            if let Some(index) = choice(ui, &options, known.unwrap_or(usize::MAX)) {
                rule.method = methods[index].into();
            }
            ui.add_space(4.0);

            label(ui, tr!("Что делать", "What to do"));
            let actions = [
                (Action::Respond, tr!("Свой ответ", "Own response")),
                (Action::Pass, tr!("Только задержка", "Delay only")),
                (Action::Fail, tr!("Оборвать связь", "Drop the connection")),
            ];
            if let Some(action) = choice(ui, &actions, rule.action) {
                rule.action = action;
            }
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                let name = ui.label(
                    RichText::new(tr!("Задержка, мс", "Delay, ms"))
                        .size(12.0)
                        .color(TEXT_BRIGHT),
                );
                let delay = DragValue::new(&mut rule.delay_ms)
                    .range(0..=120_000)
                    .speed(20);
                ui.add(delay).labelled_by(name.id);
                if rule.action == Action::Respond {
                    ui.add_space(14.0);
                    let name = ui.label(
                        RichText::new(tr!("Код ответа", "Status code"))
                            .size(12.0)
                            .color(TEXT_BRIGHT),
                    );
                    let status = DragValue::new(&mut rule.status).range(200..=599);
                    ui.add(status).labelled_by(name.id);
                    for code in [200, 401, 404, 500] {
                        let text = code.to_string();
                        let button = Button::text(&text).small().outlined();
                        if button.on(rule.status == code).show(ui).clicked() {
                            rule.status = code;
                        }
                    }
                }
            });
            if rule.action != Action::Respond {
                return;
            }
            ui.add_space(4.0);
            let name = ui.label(
                RichText::new(tr!("Тип содержимого", "Content type"))
                    .size(12.0)
                    .color(TEXT_BRIGHT),
            );
            let edit = TextEdit::singleline(&mut rule.content_type)
                .margin(vec2(7.0, 5.0))
                .desired_width(f32::INFINITY);
            ui.add(edit).labelled_by(name.id);
            ui.add_space(4.0);
            let name = ui.label(
                RichText::new(tr!("Тело ответа", "Response body"))
                    .size(12.0)
                    .color(TEXT_BRIGHT),
            );
            let edit = TextEdit::multiline(&mut rule.body)
                .font(theme::mono(12.0))
                .hint_text("{ \"items\": [] }")
                .margin(vec2(7.0, 5.0))
                .desired_rows(8)
                .desired_width(f32::INFINITY);
            ui.add(edit).labelled_by(name.id);
        });
    });
}

/// The button that makes the network slower, with its menu.
pub fn speed(ui: &mut Ui, model: &mut Model) {
    let shaping = model.network.shaping;
    let icon = match shaping.offline {
        true => icons::WIFI_OFF,
        false => icons::GAUGE,
    };
    let hint = tr!(
        "Скорость сети для устройства: проверить приложение на плохой связи",
        "Network speed for the device: test the app on a poor connection"
    );
    let button = match shaping.is_off() {
        true => Button::icon(icon, tr!("Скорость сети", "Network speed")).small(),
        false => Button::text(shaping.name())
            .with_icon(icon)
            .small()
            .color(YELLOW)
            .on(true),
    };
    let response = button.hint(ui, hint);
    let mut chosen = None;
    Popup::menu(&response).show(|ui| {
        ui.set_width(250.0);
        menu_title(ui, tr!("Скорость сети", "Network speed"));
        for (title, about, preset) in Shaping::presets() {
            let row = MenuRow {
                checked: preset == shaping,
                hint: about,
                ..MenuRow::new(title)
            };
            if row.show(ui).clicked() {
                chosen = Some(preset);
            }
        }
    });
    if let Some(shaping) = chosen {
        model.set_shaping(shaping);
    }
}
