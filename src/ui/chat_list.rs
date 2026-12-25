//! The panel on the right: the project's chats and the settings they need.

use std::collections::HashSet;

use eframe::egui::{Rect, RichText, Role, ScrollArea, Sense, TextEdit, Ui, WidgetInfo, pos2, vec2};

use super::icons;
use super::sidebar::HEADER;
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::model::chats::{Chat, ChatModel};
use crate::model::viewer::Tab;
use crate::text::chat_protocol::ItemKind;
use crate::text::time;

const PROGRAM: &str = "Claude Code";
const INSTALL: &str = "npm install -g @anthropic-ai/claude-code";
const ROW: f32 = 46.0;
/// With fewer chats than this there is nothing to search in.
const SEARCHED_FROM: usize = 5;

/// The part of the list a chat belongs to, by the days since it was used last.
fn period(days: i64) -> &'static str {
    match days {
        ..=0 => tr!("Сегодня", "Today"),
        1 => tr!("Вчера", "Yesterday"),
        2..7 => tr!("На этой неделе", "This week"),
        7..30 => tr!("В этом месяце", "This month"),
        _ => tr!("Раньше", "Earlier"),
    }
}

/// Whether every word of the query is somewhere in the chat.
fn matches(chat: &Chat, words: &[String]) -> bool {
    let written = [ItemKind::User, ItemKind::Assistant];
    let items = chat.items.iter().map(|item| &item.item);
    let texts = items.filter(|item| written.contains(&item.kind));
    let texts = std::iter::once(&chat.title).chain(texts.map(|item| &item.text));
    let mut left: Vec<&String> = words.iter().collect();
    for text in texts {
        if left.is_empty() {
            break;
        }
        let text = text.to_lowercase();
        left.retain(|word| !text.contains(word.as_str()));
    }
    left.is_empty()
}

#[derive(Default)]
pub struct ChatList {
    /// Contents of the settings form while it is open.
    form: Option<Form>,
    /// The form is waiting for the program to be checked.
    saving: bool,
    /// Chat whose remove button was pressed once; the second press removes it for good.
    confirming: Option<String>,
    query: String,
    /// The query and the number of chats that `found` is for.
    searched: (String, usize),
    found: HashSet<String>,
}

struct Form {
    command: String,
    /// One model per line: `id | name | description`.
    models: String,
}

fn format_models(models: &[ChatModel]) -> String {
    let line = |model: &ChatModel| {
        let parts = [&model.id, &model.label, &model.hint];
        parts
            .into_iter()
            .filter(|p| !p.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" | ")
    };
    models.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn parse_models(text: &str) -> Vec<ChatModel> {
    let parse = |line: &str| {
        let mut parts = line.split('|').map(|part| part.trim().to_string());
        let id = parts.next().filter(|id| !id.is_empty())?;
        let label = parts
            .next()
            .filter(|label| !label.is_empty())
            .unwrap_or(id.clone());
        Some(ChatModel {
            id,
            label,
            hint: parts.next().unwrap_or_default(),
        })
    };
    text.lines().filter_map(parse).collect()
}

impl ChatList {
    /// Draws the panel. Returns whether it was closed.
    pub fn panel(&mut self, ui: &mut Ui, model: &mut Model) -> bool {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, BG_PANEL);
        let header = rect.with_max_y(rect.top() + HEADER);
        let y = header.center().y;
        let title = line(
            ui,
            tr!("ИСТОРИЯ ЧАТОВ", "CHAT HISTORY"),
            theme::bold(11.0),
            TEXT_DIM,
            200.0,
        );
        let x = draw_line(ui.painter(), header.left() + 12.0, y, title);
        let count = model.chats.list().len();
        if count > 0 {
            let count = line(ui, &count.to_string(), theme::sans(11.0), TEXT_DIM, 60.0);
            draw_line(ui.painter(), x + 6.0, y, count);
        }
        ui.painter()
            .hline(rect.x_range(), header.bottom() - 0.5, (1.0, BORDER));
        let buttons = header.with_min_x(header.right() - 90.0);
        let closed = area(
            ui,
            "history-buttons",
            buttons.shrink2(vec2(6.0, 0.0)),
            |ui| {
                let layout = eframe::egui::Layout::right_to_left(eframe::egui::Align::Center);
                ui.with_layout(layout, |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let close =
                        Button::icon(icons::X, tr!("Закрыть историю чатов", "Close chat history"))
                            .small();
                    let closed = close.hint(ui, tr!("Закрыть", "Close")).clicked();
                    self.buttons(ui, model);
                    closed
                })
                .inner
            },
        );
        let body = rect.with_min_y(header.bottom());
        area(ui, "history", body, |ui| self.show(ui, model));
        closed
    }

    fn buttons(&mut self, ui: &mut Ui, model: &mut Model) {
        let create = Button::icon(icons::PLUS, tr!("Создать чат", "Create a chat")).small();
        if create
            .enabled(model.chats.is_configured())
            .hint(ui, tr!("Новый чат", "New chat"))
            .clicked()
        {
            model.create_chat();
        }
        let settings = Button::icon(
            icons::SETTINGS,
            tr!("Программа чата и модели", "Chat program and models"),
        )
        .small();
        if settings
            .on(self.form.is_some())
            .hint(
                ui,
                tr!("Программа чата и модели", "Chat program and models"),
            )
            .clicked()
        {
            self.form = if self.form.is_some() {
                None
            } else {
                Some(Form::new(model))
            };
        }
    }

    fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        if self.saving && !model.chats.checking {
            self.saving = false;
            if model.chats.is_configured() {
                self.form = None;
            }
        }
        // Nothing works without the program, so the form is there until it is found.
        if self.form.is_none() && !model.chats.is_configured() && !model.chats.checking {
            self.form = Some(Form::new(model));
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut todo: Action = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if self.form.is_some() {
                self.settings(ui, model);
            }
            let mut sorted = model.chats.sorted();
            if sorted.len() >= SEARCHED_FROM {
                self.search(ui, &sorted);
            } else {
                self.query.clear();
            }
            if !self.query.trim().is_empty() {
                sorted.retain(|chat| self.found.contains(&chat.id));
                if sorted.is_empty() {
                    ui.add_space(16.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(tr!("Ничего не найдено", "Nothing found"))
                                .color(TEXT_DIM),
                        );
                    });
                    return;
                }
            }
            if sorted.is_empty() && model.chats.is_configured() {
                empty_state(
                    ui,
                    tr!("Чатов пока нет.", "No chats yet."),
                    |ui| {
                        ui.add_space(8.0);
                        let button = Button::text(tr!("Новый чат", "New chat"))
                            .with_icon(icons::PLUS)
                            .outlined();
                        if button.show(ui).clicked() {
                            todo = action(|model| model.create_chat());
                        }
                    },
                );
            }
            let now = time::now_ms() / 1000;
            let mut shown = "";
            for chat in sorted {
                let period = period(time::days_between(chat.updated_at / 1000, now));
                if shown != period {
                    shown = period;
                    let size = vec2(ui.available_width(), 28.0);
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    let title = line(ui, period, theme::bold(11.0), TEXT_DIM, 200.0);
                    draw_line(
                        ui.painter(),
                        rect.left() + 14.0,
                        rect.center().y + 3.0,
                        title,
                    );
                }
                self.row(ui, model, chat, now, &mut todo);
            }
        });
        if let Some(todo) = todo {
            todo(model);
        }
    }

    fn search(&mut self, ui: &mut Ui, chats: &[&Chat]) {
        let margin = eframe::egui::Margin {
            left: 8,
            right: 8,
            top: 8,
            bottom: 2,
        };
        eframe::egui::Frame::new()
            .inner_margin(margin)
            .show(ui, |ui| {
                let edit = TextEdit::singleline(&mut self.query)
                    .hint_text(tr!("Найти в чатах", "Search chats"))
                    .margin(eframe::egui::Margin {
                        left: 28,
                        right: 8,
                        top: 6,
                        bottom: 6,
                    })
                    .desired_width(f32::INFINITY);
                let response = ui.add(edit);
                response.widget_info(|| {
                    WidgetInfo::labeled(Role::TextInput, true, tr!("Найти в чатах", "Search chats"))
                });
                let icon = pos2(response.rect.left() + 15.0, response.rect.center().y);
                draw_icon(ui.painter(), icon, icons::SEARCH, 13.0, TEXT_DIM);
            });
        // The texts are long, so they are gone through only when something has changed.
        let now = (self.query.clone(), chats.len());
        if self.searched != now {
            let words = self.query.split_whitespace().map(str::to_lowercase);
            let words: Vec<String> = words.collect();
            let found = chats.iter().filter(|chat| matches(chat, &words));
            self.found = found.map(|chat| chat.id.clone()).collect();
            self.searched = now;
        }
    }

    fn row(&mut self, ui: &mut Ui, model: &Model, chat: &Chat, now: i64, todo: &mut Action) {
        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
        let response = ui.interact(rect, ui.scope_id().with(&chat.id), Sense::click());
        let active = matches!(&model.viewer.active, Tab::Chat(id) if *id == chat.id);
        response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, active, &chat.title));
        let hovered = response.contains_pointer();
        let confirming = self.confirming.as_ref() == Some(&chat.id);
        if confirming && !hovered {
            self.confirming = None;
        }
        let rect = rect.shrink2(vec2(6.0, 1.0));
        if active || hovered {
            ui.painter()
                .rect_filled(rect, 7.0, if active { BG_ACTIVE } else { BG_HOVER });
        }
        let y = rect.center().y;
        let running = model.chats.is_busy(&chat.id);
        let icon = pos2(rect.left() + 16.0, y);
        if model.chats.is_waiting(&chat.id) {
            draw_icon(ui.painter(), icon, icons::CIRCLE_ALERT, 14.0, ORANGE);
        } else {
            icon_or_spinner(ui, icon, icons::MESSAGE_SQUARE, 14.0, TEXT_DIM, running);
        }
        let button_width = if !hovered {
            0.0
        } else if confirming {
            78.0
        } else {
            24.0
        };
        let left = rect.left() + 32.0;
        let width = rect.right() - left - button_width - 8.0;
        let title = line(ui, &chat.title, theme::sans(TEXT_SIZE), TEXT_BRIGHT, width);
        draw_line(ui.painter(), left, y - 8.0, title);
        let date = time::relative(chat.updated_at / 1000, now);
        draw_line(
            ui.painter(),
            left,
            y + 9.0,
            line(ui, &date, theme::sans(11.0), TEXT_DIM, width),
        );

        let mut remove = false;
        if hovered {
            let right = rect.right() - 6.0;
            let slot = Rect::from_x_y_ranges(right - button_width..=right, y - 11.0..=y + 11.0);
            let (button, hint) = if confirming {
                let button = Button::text(tr!("Удалить?", "Delete?")).small().color(RED);
                (
                    button,
                    tr!(
                        "Нажмите ещё раз: историю не восстановить",
                        "Click again: the history cannot be restored"
                    ),
                )
            } else {
                (
                    Button::icon(icons::TRASH_2, tr!("Удалить чат", "Delete chat")).small(),
                    tr!("Удалить чат", "Delete chat"),
                )
            };
            let name = format!("remove-{}", chat.id);
            remove = area(ui, &name, slot, |ui| button.hint(ui, hint).clicked());
        }
        let id = chat.id.clone();
        if remove && !confirming && !chat.items.is_empty() {
            self.confirming = Some(id);
        } else if remove {
            self.confirming = None;
            *todo = action(move |model| model.remove_chat(&id));
        } else if response.clicked() {
            *todo = action(move |model| model.open_chat(&id));
        }
    }

    fn settings(&mut self, ui: &mut Ui, model: &mut Model) {
        let Some(form) = &mut self.form else {
            return;
        };
        let hint = |text: &str| RichText::new(text).size(11.0).color(TEXT_DIM);
        let mut save = false;
        eframe::egui::Frame::new().inner_margin(10).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if !model.chats.is_configured() && model.chats.command.is_empty() {
                let text = trf!(
                    "{PROGRAM} на этом компьютере не найден. Установите его ({INSTALL}) \
                     и нажмите «Проверить», либо укажите, где он лежит.",
                    "{PROGRAM} was not found on this computer. Install it ({INSTALL}) \
                     and click “Check”, or set where it is."
                );
                ui.add(eframe::egui::Label::new(RichText::new(text).color(YELLOW)).wrap());
            }
            let label =
                ui.label(RichText::new(tr!("Программа чата", "Chat program")).color(TEXT_BRIGHT));
            ui.label(hint(tr!(
                "Обычно находится сама. Заполните, только если нужна другая: имя программы или \
                 полный путь к ней.",
                "Usually found by itself. Fill this in only if you need another one: \
                     the program's name or its full path."
            )));
            let command = TextEdit::singleline(&mut form.command)
                .hint_text(tr!("искать автоматически", "find automatically"))
                .margin(vec2(7.0, 5.0))
                .desired_width(f32::INFINITY);
            let response = ui.add(command).labelled_by(label.id);
            let enter = ui.input(|i| i.key_pressed(eframe::egui::Key::Enter));
            save |= response.lost_focus() && enter;
            ui.add_space(4.0);
            let label = ui.label(
                RichText::new(tr!("Дополнительные модели", "Additional models")).color(TEXT_BRIGHT),
            );
            ui.label(hint(tr!(
                "Необязательно: список моделей приходит от программы. По одной в строке: \
                 идентификатор | название | пояснение.",
                "Optional: the list of models comes from the program. One per line: \
                     identifier | name | description."
            )));
            let models = TextEdit::multiline(&mut form.models)
                .hint_text(tr!(
                    "идентификатор | название | пояснение",
                    "identifier | name | description"
                ))
                .font(theme::mono(12.0))
                .margin(vec2(7.0, 5.0))
                .desired_rows(4)
                .desired_width(f32::INFINITY);
            ui.add(models).labelled_by(label.id);
            if let Some(error) = &model.chats.command_error {
                ui.label(RichText::new(error).size(12.0).color(RED));
            } else if let Some(path) = &model.chats.command_path {
                ui.label(
                    RichText::new(trf!("Найдена: {path}", "Found: {path}"))
                        .size(11.0)
                        .color(GREEN),
                );
            }
            let ready = !model.chats.checking;
            let text = if model.chats.checking {
                tr!("Проверка…", "Checking…")
            } else if model.chats.is_configured() {
                tr!("Сохранить", "Save")
            } else {
                tr!("Проверить", "Check")
            };
            save |= Button::text(text)
                .primary()
                .small()
                .enabled(ready)
                .show(ui)
                .clicked();
            save &= ready;
        });
        ui.painter().hline(
            ui.max_rect().x_range(),
            ui.min_rect().bottom(),
            (1.0, BORDER),
        );
        if save {
            model.set_chat_models(parse_models(&form.models));
            model.set_chat_command(form.command.clone(), true);
            self.saving = true;
        }
    }
}

impl Form {
    fn new(model: &Model) -> Self {
        Self {
            command: model.chats.command.clone(),
            models: format_models(&model.chats.models),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_edited_as_text() {
        let models = parse_models("a | Альфа | быстрая\n\n | x\nb\nc|C");
        let labels: Vec<_> = models
            .iter()
            .map(|m| (m.id.as_str(), m.label.as_str()))
            .collect();
        assert_eq!(labels, [("a", "Альфа"), ("b", "b"), ("c", "C")]);
        assert_eq!(models[0].hint, "быстрая");
        assert_eq!(parse_models(&format_models(&models)), models);
    }
}
