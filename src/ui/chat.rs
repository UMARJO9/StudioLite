//! A chat: its messages and the box for writing the next one.

use std::collections::{HashMap, HashSet};

use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{
    Align, ColorImage, CursorIcon, Event, EventFilter, Frame, Id, Image, Key, KeyboardShortcut,
    Layout, Margin, Modifiers, Panel, Popup, PopupCloseBehavior, Rect, RectAlign, Response,
    RichText, Role, ScrollArea, Sense, Stroke, TextEdit, TextureHandle, TextureOptions, Ui,
    WidgetInfo, pos2, vec2,
};
use image::DynamicImage;

use super::chat_items::{Context, gap, thoughts};
use super::suggest::Suggest;
use super::theme::*;
use super::widgets::*;
use super::{chat_ask, chat_limits, chat_tasks, icons, markdown};
use crate::backend::chat::{ChatAccess, ChatEffort};
use crate::backend::fs::FileEntry;
use crate::model::Model;
use crate::model::chats::Chat;
use crate::model::images;
use crate::text::chat_protocol::ItemKind;
use crate::text::chat_steps;
use crate::text::limits::tokens;

/// Lines longer than this are hard to read.
const MAX_WIDTH: f32 = 780.0;
/// Closer to the end than this counts as being there.
const NEAR_END: f32 = 60.0;

/// What a new chat can begin with: an icon, a title, what it does and the text for the box.
/// A text that ends with a space is to be finished by the user.
fn starts() -> [(char, &'static str, &'static str, &'static str); 4] {
    [
        (
            icons::BOOK_OPEN,
            tr!("Объяснить проект", "Explain the project"),
            tr!(
                "Модули, главные экраны, с чего начать",
                "Modules, main screens, where to start"
            ),
            tr!(
                "Объясни, как устроен этот проект: какие в нём модули и главные экраны и с чего начать \
         читать код.",
                "Explain how this project is built: which modules and main screens it has and \
             where to start reading the code."
            ),
        ),
        (
            icons::BUG,
            tr!("Найти ошибку", "Find a bug"),
            tr!("Опишите, что идёт не так", "Describe what goes wrong"),
            tr!(
                "Найди причину ошибки и предложи исправление: ",
                "Find the cause of the bug and suggest a fix: "
            ),
        ),
        (
            icons::GIT_BRANCH,
            tr!("Проверить изменения", "Review the changes"),
            tr!("Что в них может сломаться", "What they might break"),
            tr!(
                "Посмотри незакоммиченные изменения и скажи, что в них может сломаться.",
                "Look at the uncommitted changes and tell me what they might break."
            ),
        ),
        (
            icons::FLASK_CONICAL,
            tr!("Написать тесты", "Write tests"),
            tr!(
                "Для класса, экрана или функции",
                "For a class, a screen or a function"
            ),
            tr!("Напиши тесты для ", "Write tests for "),
        ),
    ]
}

const EFFORTS: [(ChatEffort, &str); 5] = [
    (ChatEffort::Low, "Low"),
    (ChatEffort::Medium, "Medium"),
    (ChatEffort::High, "High"),
    (ChatEffort::Xhigh, "XHigh"),
    (ChatEffort::Max, "Max"),
];

fn access_levels() -> [(ChatAccess, char, &'static str, &'static str); 5] {
    [
        (
            ChatAccess::Ask,
            icons::SHIELD_ALERT,
            tr!("Спрашивать", "Ask"),
            tr!(
                "Просит разрешения перед каждой правкой и командой",
                "Asks for permission before every edit and command"
            ),
        ),
        (
            ChatAccess::ReadOnly,
            icons::EYE,
            tr!("Только чтение", "Read only"),
            tr!(
                "Читает и ищет по проекту. Правки и команды отклоняются",
                "Reads and searches the project. Edits and commands are declined"
            ),
        ),
        (
            ChatAccess::Plan,
            icons::LIST_CHECKS,
            tr!("План", "Plan"),
            tr!(
                "Изучает проект и предлагает план, ничего не меняя",
                "Studies the project and suggests a plan without changing anything"
            ),
        ),
        (
            ChatAccess::EditFiles,
            icons::FILE_PEN,
            tr!("Правка файлов", "Edit files"),
            tr!(
                "Меняет файлы проекта без вопросов, о командах спрашивает",
                "Changes project files without asking, asks about commands"
            ),
        ),
        (
            ChatAccess::Auto,
            icons::ZAP,
            tr!("Авто", "Auto"),
            tr!(
                "Сам решает, что безопасно: правит файлы и запускает команды",
                "Decides what is safe on its own: edits files and runs commands"
            ),
        ),
    ]
}

#[derive(Default)]
pub struct ChatView {
    /// The chat shown last; a newly shown one gets the keyboard.
    shown: String,
    /// Heights of the shown chat's messages at `width`, so that those out of view cost nothing.
    /// With the version of the message they were measured for.
    pub(super) heights: HashMap<u64, (u32, f32)>,
    width: f32,
    /// A message was just sent: show the end, wherever the user had scrolled.
    to_end: bool,
    /// Pictures by their data URL; None if one can't be decoded.
    textures: HashMap<String, Option<TextureHandle>>,
    /// Messages folded or unfolded by the user.
    pub(super) toggled: HashSet<u64>,
    /// Long changes shown in full.
    pub(super) expanded: HashSet<u64>,
    /// Stretches of steps unfolded by the user, by the first message in them.
    pub(super) groups: HashSet<u64>,
    /// The user's message under the pointer and where its bubble begins.
    pub(super) bubble: Option<(u64, f32)>,
    suggest: Suggest,
}

/// Space on both sides that keeps the content in a readable column.
fn side_margin(width: f32) -> f32 {
    ((width - (width - 32.0).min(MAX_WIDTH)) / 2.0).floor()
}

impl ChatView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model, id: &str) {
        if model.chats.get(id).is_none() {
            return;
        }
        let switched = self.shown != id;
        if switched {
            self.shown = id.to_string();
            self.heights.clear();
            self.textures.clear();
            self.toggled.clear();
            self.expanded.clear();
            self.groups.clear();
            self.bubble = None;
            self.suggest = Suggest::default();
        }
        self.receive_images(ui, model, id);
        Panel::bottom("composer")
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new())
            .show(ui, |ui| self.composer(ui, model, id, switched));
        self.messages(ui, model, id);
    }

    pub(super) fn texture(&mut self, ui: &Ui, data_url: &str) -> Option<&TextureHandle> {
        if !self.textures.contains_key(data_url) {
            let texture = images::decode_preview(data_url).map(|image| {
                let size = [image.width() as usize, image.height() as usize];
                let pixels = ColorImage::from_rgba_unmultiplied(size, &image.to_rgba8());
                ui.ctx()
                    .load_texture("chat-image", pixels, TextureOptions::LINEAR)
            });
            self.textures.insert(data_url.to_string(), texture);
        }
        self.textures.get(data_url)?.as_ref()
    }

    // --- messages -----------------------------------------------------------------------------

    fn messages(&mut self, ui: &mut Ui, model: &mut Model, id: &str) {
        let Some(chat) = model.chats.get(id) else {
            return;
        };
        let rt = model.chats.runtime(id);
        let running = rt.is_some_and(|rt| rt.running);
        if chat.items.is_empty() && !running {
            if let Some(text) = welcome(ui, model) {
                write(ui, model, id, text.to_string());
            }
            return;
        }
        let groups = chat_steps::groups(chat.items.iter().map(|item| &item.item), running);
        let mut open_file = None;
        let mut again = None;
        let mut context = Context {
            project: model.project.path().unwrap_or(""),
            active: rt.map(|rt| &rt.active_tools),
            tasks: rt.map_or(&[], |rt| &rt.tasks),
            open_file: &mut open_file,
            again: &mut again,
        };
        let output = ScrollArea::vertical()
            .id_salt(id)
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                let width = ui.available_width();
                let side = side_margin(width);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.add_space(side);
                    ui.vertical(|ui| {
                        ui.set_width(width - side * 2.0);
                        if self.width != width {
                            self.width = width;
                            self.heights.clear();
                        }
                        ui.add_space(16.0);
                        let mut before: Option<ItemKind> = None;
                        let mut groups = groups.iter().peekable();
                        let mut folded_until = 0;
                        for (index, item) in chat.items.iter().enumerate() {
                            if index < folded_until {
                                continue;
                            }
                            let kind = item.item.kind;
                            if let Some(before) = before.replace(kind) {
                                ui.add_space(gap(before, kind));
                            }
                            if let Some(group) = groups.next_if(|group| group.start == index) {
                                let steps = chat.items[group.clone()].iter();
                                let summary = chat_steps::summary(steps.map(|item| &item.item));
                                if !self.steps(ui, item.id, &summary) {
                                    folded_until = group.end;
                                    before = Some(ItemKind::Tool);
                                    continue;
                                }
                                ui.add_space(2.0);
                            }
                            self.item(ui, item, &mut context);
                        }
                        if let Some(rt) = rt.filter(|rt| rt.running) {
                            ui.add_space(12.0);
                            if !rt.streaming.is_empty() {
                                markdown::show(ui, &crate::text::markdown::parse(&rt.streaming));
                            } else if !rt.thinking.is_empty() {
                                thoughts(ui, last_part(&rt.thinking));
                            }
                            let state = if rt.stopping {
                                tr!("Останавливается…", "Stopping…")
                            } else if !rt.requests.is_empty() {
                                tr!("Ждёт вашего ответа", "Waiting for your answer")
                            } else if !rt.thinking.is_empty() && rt.streaming.is_empty() {
                                tr!("Размышляет…", "Thinking…")
                            } else {
                                tr!("Работает…", "Working…")
                            };
                            if !rt.streaming.is_empty() || !rt.thinking.is_empty() {
                                ui.add_space(12.0);
                            }
                            let passed =
                                rt.started.map_or(0, |started| started.elapsed().as_secs());
                            working(ui, state, passed, !rt.requests.is_empty());
                        }
                        ui.add_space(20.0);
                        if std::mem::take(&mut self.to_end) {
                            ui.scroll_to_cursor(Some(Align::BOTTOM));
                        }
                    });
                });
            });
        let hidden =
            output.content_size.y - output.inner_rect.height() - output.state.clamped_offset().y;
        if hidden > NEAR_END && to_end_button(ui, output.inner_rect) {
            self.to_end = true;
            ui.ctx().request_repaint();
        }
        if let Some(text) = again {
            write(ui, model, id, text);
        }
        if let Some(path) = open_file {
            let name = path.rsplit(['/', '\\']).next().unwrap_or("").to_string();
            let entry = FileEntry {
                name,
                path,
                is_dir: false,
            };
            model.open_file(&entry, true);
        }
    }

    // --- writing ------------------------------------------------------------------------------

    /// Pictures pasted or dropped anywhere in the window while a chat is open.
    fn receive_images(&mut self, ui: &Ui, model: &mut Model, id: &str) {
        let (pasted, dropped) = ui.input(|i| {
            let pasted: Vec<_> = i
                .events
                .iter()
                .filter_map(|event| match event {
                    Event::PasteImage(image) => Some(image.clone()),
                    _ => None,
                })
                .collect();
            let dropped: Vec<_> = i
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect();
            (pasted, dropped)
        });
        if model.chat_blocked().is_some() {
            return;
        }
        for image in pasted {
            model.attach_images(id, move || {
                let [width, height] = image.resolution().map(|side| side as u32);
                let bytes = image
                    .pixels()
                    .iter()
                    .flat_map(|p| p.to_srgba_unmultiplied())
                    .collect();
                let pixels = image::RgbaImage::from_raw(width, height, bytes);
                let pixels = pixels.ok_or(
                    tr!(
                        "не удалось прочитать изображение",
                        "could not read the image"
                    )
                    .to_string(),
                );
                let prepare = |pixels| {
                    images::from_pixels(
                        tr!("изображение", "image").into(),
                        DynamicImage::ImageRgba8(pixels),
                    )
                };
                vec![pixels.and_then(prepare)]
            });
        }
        if !dropped.is_empty() {
            model.attach_images(id, move || {
                dropped.iter().map(|path| read_image(path)).collect()
            });
        }
    }

    fn composer(&mut self, ui: &mut Ui, model: &mut Model, id: &str, switched: bool) {
        let width = ui.available_width();
        let dragging = ui.input(|i| !i.raw.hovered_files.is_empty());
        let blocked = model.chat_blocked();
        let input_id = Id::unique(("composer", id));
        let focused = ui.memory(|memory| memory.has_focus(input_id));
        let border = if focused || dragging {
            ACCENT
        } else {
            BORDER_STRONG
        };
        let side = side_margin(width);

        let frame_rect = ui.available_rect_before_wrap();
        let inner = Rect::from_min_max(
            pos2(frame_rect.left() + side, frame_rect.top() + 6.0),
            pos2(frame_rect.right() - side, frame_rect.bottom()),
        );
        let mut child = ui.new_child(eframe::egui::UiBuilder::new().max_rect(inner));
        // After a decision the box is where the next thing is written.
        let answered = chat_ask::show(&mut child, model, id);
        chat_tasks::show(&mut child, model, id);
        queue(&mut child, model, id);
        let frame = Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(12)
            .inner_margin(8);
        frame.show(&mut child, |ui| {
            ui.set_width(ui.available_width());
            self.attachments(ui, model, id);
            let enter = self.input(ui, model, id, input_id, blocked);
            if (switched || answered) && blocked.is_none() {
                ui.memory_mut(|memory| memory.request_focus(input_id));
            }
            ui.horizontal(|ui| self.composer_bar(ui, model, id, blocked.is_some(), enter));
        });
        // How to write is said below the box, where it does not vanish with the first letter.
        model.count_chat_usage(id);
        let usage = model.chats.get(id).and_then(|chat| chat.usage);
        let wide = inner.width() > 560.0;
        let below = if wide || usage.is_some() { 24.0 } else { 12.0 };
        let y = child.min_rect().bottom() + 12.0;
        let font = crate::ui::theme::sans(11.0);
        let mut right = inner.right() - 6.0;
        if let Some(usage) = &usage {
            let text = trf!(
                "Весь чат: {} токенов",
                "Whole chat: {} tokens",
                tokens(usage.all.total())
            );
            let galley = line(&child, &text, font.clone(), TEXT_DIM, inner.width());
            right -= galley.size().x;
            let rect = Rect::from_min_size(pos2(right, y - 9.0), vec2(galley.size().x, 18.0));
            let response = child.interact(rect, input_id.with("usage"), Sense::hover());
            response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
            draw_line(child.painter(), right, y, galley);
            response.on_hover_text(chat_tasks::explain_chat(usage));
        }
        if wide {
            let text = tr!(
                "Enter — отправить   ·   Shift+Enter — новая строка   ·   @ — файл   ·   / — команда",
                "Enter — send   ·   Shift+Enter — new line   ·   @ — file   ·   / — command"
            );
            let left = inner.left() + 6.0;
            let room = if usage.is_some() {
                right - 16.0 - left
            } else {
                inner.width()
            };
            let text = line(&child, text, font, TEXT_DIM, room);
            let left = match usage {
                Some(_) => left,
                None => inner.center().x - text.size().x / 2.0,
            };
            draw_line(child.painter(), left, y, text);
        }
        let used = child.min_rect().bottom() - frame_rect.top() + below;
        ui.allocate_space(vec2(width, used));
    }

    fn attachments(&mut self, ui: &mut Ui, model: &mut Model, id: &str) {
        let count = model.chats.runtime(id).map_or(0, |rt| rt.attachments.len());
        if count == 0 {
            return;
        }
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for index in 0..count {
                let Some(attachment) = model
                    .chats
                    .runtime(id)
                    .and_then(|rt| rt.attachments.get(index))
                else {
                    continue;
                };
                let (rect, response) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
                if let Some(texture) = self.texture(ui, &attachment.preview) {
                    Image::from_texture(texture)
                        .corner_radius(6)
                        .paint_at(ui, rect);
                }
                response.on_hover_text(&attachment.name);
                let corner =
                    Rect::from_center_size(rect.right_top() + vec2(-9.0, 9.0), vec2(18.0, 18.0));
                let cross = ui.interact(corner, Id::unique(("detach", id, index)), Sense::click());
                let name = trf!("Убрать {}", "Remove {}", attachment.name);
                cross.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
                let fill = if cross.hovered() { RED } else { BG };
                ui.painter()
                    .circle(corner.center(), 9.0, fill, Stroke::new(1.0, BORDER_STRONG));
                draw_icon(ui.painter(), corner.center(), icons::X, 11.0, TEXT_BRIGHT);
                if cross.on_hover_text(tr!("Убрать", "Remove")).clicked() {
                    remove = Some(index);
                }
            }
        });
        if let Some(index) = remove {
            model.chats.runtime_mut(id).attachments.remove(index);
        }
    }

    /// The text box. Returns whether Enter was pressed in it.
    fn input(
        &mut self,
        ui: &mut Ui,
        model: &mut Model,
        id: &str,
        input_id: Id,
        blocked: Option<&str>,
    ) -> bool {
        let hint = blocked.unwrap_or(tr!(
            "Напишите, что сделать в проекте…",
            "Write what to do in the project…"
        ));
        if self.suggest.update(ui, model, id, input_id) {
            ui.ctx().request_repaint();
        }
        if model
            .chats
            .runtime(id)
            .is_some_and(|rt| !rt.draft.is_empty())
        {
            model.prepare_chat(id);
        }
        let draft = &mut model.chats.runtime_mut(id).draft;
        let edit = TextEdit::multiline(draft)
            .id(input_id)
            .frame(Frame::new())
            .margin(Margin::symmetric(6, 4))
            .hint_text(RichText::new(hint).color(TEXT_DIM))
            .font(crate::ui::theme::sans(markdown::SIZE))
            .text_color(TEXT_BRIGHT)
            .desired_rows(1)
            .desired_width(f32::INFINITY)
            .interactive(blocked.is_none())
            // Plain Enter sends.
            .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
        let response = ScrollArea::vertical()
            .id_salt(("composer-scroll", id))
            .max_height(200.0)
            .show(ui, |ui| ui.add(edit))
            .inner;
        let over = ui.max_rect().with_min_y(response.rect.top() - 8.0);
        self.suggest.show(ui, model, id, &response, over);
        if self.suggest.is_open() {
            // Tab and Escape are meant for the list, not for leaving the box.
            let filter = EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(input_id, filter));
        }
        response.has_focus()
            && ui.input(|i| {
                // Enter that ends composing a character is not meant to send.
                let composing = i.events.iter().any(|event| matches!(event, Event::Ime(_)));
                i.key_pressed(Key::Enter) && i.modifiers.is_none() && !composing
            })
    }

    fn composer_bar(
        &mut self,
        ui: &mut Ui,
        model: &mut Model,
        id: &str,
        blocked: bool,
        enter: bool,
    ) {
        let bar = ui.available_width();
        let narrow = bar < 400.0;
        let attach = Button::icon(
            icons::PAPERCLIP,
            tr!("Прикрепить изображение", "Attach an image"),
        )
        .small()
        .enabled(!blocked);
        let hint = tr!(
            "Прикрепить изображение (можно также вставить из буфера или перетащить)",
            "Attach an image (you can also paste or drag one)"
        );
        if attach.hint(ui, hint).clicked() {
            pick_images(model, id);
        }
        let running = model.chats.is_running(id);
        if let Some(chat) = model.chats.get(id).map(Settings::from) {
            model_pill(ui, model, id, &chat, if narrow { 60.0 } else { 160.0 });
            access_pill(ui, model, id, &chat, running, narrow);
            if !blocked {
                chat_limits::pill(ui, model, id, bar < 560.0);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if running {
                let stopping = model.chats.runtime(id).is_some_and(|rt| rt.stopping);
                let stop = Button::text(if narrow { "" } else { tr!("Стоп", "Stop") })
                    .with_icon(icons::SQUARE);
                let stop = stop.outlined().color(RED);
                if stop
                    .enabled(!stopping)
                    .hint(ui, tr!("Остановить ответ", "Stop the response"))
                    .clicked()
                {
                    model.stop_chat(id);
                    ui.memory_mut(|memory| memory.request_focus(Id::unique(("composer", id))));
                }
            }
            let can_send = model.can_send(id);
            if running && !can_send {
                return;
            }
            let hint = if running {
                tr!(
                    "Отправить после того, как закончится ответ (Enter)",
                    "Send when the response is finished (Enter)"
                )
            } else {
                tr!("Отправить (Enter)", "Send (Enter)")
            };
            let send = if narrow || running {
                Button::icon(icons::ARROW_UP, tr!("Отправить", "Send")).primary()
            } else {
                Button::text(tr!("Отправить", "Send"))
                    .with_icon(icons::ARROW_UP)
                    .primary()
            };
            let clicked = send.enabled(can_send).hint(ui, hint).clicked();
            if can_send && (clicked || enter) {
                model.send_message(id);
                self.to_end = true;
                ui.memory_mut(|memory| memory.request_focus(Id::unique(("composer", id))));
            }
        });
    }
}

/// Messages that will be sent when the current answer is over.
fn queue(ui: &mut Ui, model: &mut Model, id: &str) {
    let Some(rt) = model.chats.runtime(id).filter(|rt| !rt.queue.is_empty()) else {
        return;
    };
    let mut remove = None;
    for (index, message) in rt.queue.iter().enumerate() {
        ui.horizontal(|ui| {
            let width = ui.available_width() - 40.0;
            let text = match message.text.as_str() {
                "" => tr!("изображение", "image"),
                text => text,
            };
            let text = trf!("Далее: {text}", "Next: {text}");
            let galley = line(ui, &text, crate::ui::theme::sans(12.0), TEXT_DIM, width);
            let (rect, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
            draw_line(ui.painter(), rect.left() + 10.0, rect.center().y, galley);
            let back = Button::icon(
                icons::X,
                tr!("Вернуть в поле ввода", "Return to the input box"),
            )
            .small();
            if back
                .hint(ui, tr!("Вернуть в поле ввода", "Return to the input box"))
                .clicked()
            {
                remove = Some(index);
            }
        });
    }
    ui.add_space(4.0);
    if let Some(index) = remove {
        model.unqueue(id, index);
    }
}

/// What the pills under the text box show.
struct Settings {
    model: Option<String>,
    effort: ChatEffort,
    access: ChatAccess,
}

impl From<&Chat> for Settings {
    fn from(chat: &Chat) -> Self {
        Self {
            model: chat.model.clone(),
            effort: chat.effort,
            access: chat.access,
        }
    }
}

pub(super) fn pill_popup(response: &Response) -> Popup<'_> {
    Popup::from_toggle_button_response(response)
        .align(RectAlign::TOP_START)
        .width(320.0)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
}

/// Height of the list of models: some six of them.
const MODELS: f32 = 290.0;

fn model_pill(ui: &mut Ui, model: &mut Model, id: &str, chat: &Settings, max_text: f32) {
    let default = tr!("По умолчанию", "Default");
    let current = match &chat.model {
        None => default.to_string(),
        Some(wanted) => {
            let known = model.chats.model_options().find(|m| m.id == *wanted);
            known.map_or(wanted.clone(), |m| m.label.clone())
        }
    };
    let effort = EFFORTS
        .iter()
        .position(|(effort, _)| *effort == chat.effort)
        .unwrap_or(0);
    let button = Button::text(&current)
        // In a narrow place it is only in the menu.
        .detail(if max_text > 100.0 {
            EFFORTS[effort].1
        } else {
            ""
        })
        .small()
        .tail(icons::CHEVRON_DOWN)
        .max_text(max_text);
    let response = button.hint(ui, tr!("Модель и уровень усилий", "Model and effort level"));
    // The chosen model is brought into view when the menu opens, and left alone after that.
    let shown_for = response.id.with("frames");
    let frames: u8 = ui.data(|data| data.get_temp(shown_for)).unwrap_or(0);
    let opening = frames < 3;
    let popup = pill_popup(&response).show(|ui| {
        ui.set_width(320.0);
        menu_title(ui, tr!("Выбор модели", "Choose a model"));
        let mut picked: Option<Option<String>> = None;
        // The effort below stays in view however many models there are.
        let height = (ui.ctx().content_rect().height() - 220.0).clamp(120.0, MODELS);
        let scroll = ScrollArea::vertical().max_height(height).animated(false);
        // Otherwise the menu cuts the list short, for it does not know its height in advance.
        scroll.min_scrolled_height(height).show(ui, |ui| {
            let checked = chat.model.is_none();
            let row = MenuRow {
                hint: tr!(
                    "Модель, выбранная в самой программе",
                    "The model chosen in the program itself"
                ),
                checked,
                ..MenuRow::new(default)
            };
            let row = row.show(ui);
            if row.clicked() {
                picked = Some(None);
            }
            for option in model.chats.model_options() {
                let checked = chat.model.as_ref() == Some(&option.id);
                let label = if option.label.is_empty() {
                    &option.id
                } else {
                    &option.label
                };
                let row = MenuRow {
                    hint: &option.hint,
                    checked,
                    ..MenuRow::new(label)
                };
                let row = row.show(ui);
                if checked && opening {
                    row.scroll_to_me(Some(Align::Center));
                }
                if row.clicked() {
                    picked = Some(Some(option.id.clone()));
                }
            }
            if model.chats.model_options().next().is_none() {
                let text = tr!(
                    "Другие модели появятся здесь после первого сообщения.",
                    "Other models will appear here after the first message."
                );
                ui.label(RichText::new(text).size(11.0).color(TEXT_DIM));
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.add_space(9.0);
            ui.label(RichText::new(tr!("Усилие", "Effort")).color(TEXT_BRIGHT));
            ui.label(RichText::new(EFFORTS[effort].1).color(TEXT_DIM));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (index, (value, label)) in EFFORTS.iter().enumerate().rev() {
                    let (rect, response) = ui.allocate_exact_size(vec2(24.0, 22.0), Sense::click());
                    let selected = index == effort;
                    response.widget_info(|| {
                        WidgetInfo::selected(Role::RadioButton, true, selected, label)
                    });
                    let radius = if selected || response.hovered() {
                        6.0
                    } else {
                        4.0
                    };
                    let color = if index <= effort {
                        ACCENT
                    } else {
                        BORDER_STRONG
                    };
                    ui.painter().circle_filled(rect.center(), radius, color);
                    if response.on_hover_text(*label).clicked() {
                        model.set_chat_effort(id, *value);
                    }
                }
            });
        });
        if let Some(picked) = picked {
            model.set_chat_model(id, picked);
            ui.close();
        }
    });
    let frames = match popup {
        Some(_) => frames.saturating_add(1),
        None => 0,
    };
    ui.data_mut(|data| data.insert_temp(shown_for, frames));
}

fn access_pill(
    ui: &mut Ui,
    model: &mut Model,
    id: &str,
    chat: &Settings,
    running: bool,
    narrow: bool,
) {
    let levels = access_levels();
    let current = levels
        .iter()
        .find(|option| option.0 == chat.access)
        .unwrap_or(&levels[0]);
    let button = match narrow {
        true => Button::icon(current.1, current.2),
        false => Button::text(current.2).with_icon(current.1),
    };
    let button = button.tail(icons::CHEVRON_DOWN).small();
    let response = button.hint(
        ui,
        tr!(
            "Что чату разрешено делать в проекте",
            "What the chat may do in the project"
        ),
    );
    pill_popup(&response).show(|ui| {
        ui.set_width(320.0);
        menu_title(ui, tr!("Разрешения", "Permissions"));
        for (access, icon, title, hint) in levels {
            let checked = access == chat.access;
            let row = MenuRow {
                icon: Some(icon),
                hint,
                checked,
                // Reading only takes a restart of the program.
                enabled: !running
                    || (access == ChatAccess::ReadOnly) == (chat.access == ChatAccess::ReadOnly),
                ..MenuRow::new(title)
            };
            if row.show(ui).clicked() {
                model.set_chat_access(id, access);
                ui.close();
            }
        }
    });
}

fn read_image(path: &std::path::Path) -> Result<images::PreparedImage, String> {
    let name = path
        .file_name()
        .map_or(tr!("изображение", "image").into(), |n| {
            n.to_string_lossy().into_owned()
        });
    let bytes = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
    images::from_file(name.clone(), &bytes).map_err(|e| format!("{name}: {e}"))
}

fn pick_images(model: &mut Model, id: &str) {
    let dialog = rfd::AsyncFileDialog::new()
        .set_title(tr!("Прикрепить изображения", "Attach images"))
        .add_filter(
            tr!("Изображения", "Images"),
            &["png", "jpg", "jpeg", "gif", "webp", "bmp"],
        );
    let id = id.to_string();
    // The dialog itself has to be created on the interface thread.
    model.jobs.spawn(dialog.pick_files(), move |model, files| {
        let paths: Vec<_> = files
            .into_iter()
            .flatten()
            .map(|f| f.path().to_path_buf())
            .collect();
        if !paths.is_empty() {
            model.attach_images(&id, move || {
                paths.iter().map(|path| read_image(path)).collect()
            });
        }
    });
}

/// The end of a long text, from the start of a line if possible.
fn last_part(text: &str) -> &str {
    const CHARS: usize = 500;
    let Some((at, _)) = text.char_indices().rev().nth(CHARS) else {
        return text;
    };
    let end = &text[at..];
    end.split_once('\n').map_or(end, |(_, rest)| rest)
}

/// Puts a text into the box as if it was typed, ready to be finished or sent.
fn write(ui: &Ui, model: &mut Model, id: &str, text: String) {
    let input = Id::unique(("composer", id));
    let mut state = TextEdit::load_state(ui.ctx(), input).unwrap_or_default();
    let end = CCursorRange::one(CCursor::new(text.chars().count()));
    state.cursor.set_char_range(Some(end));
    state.store(ui.ctx(), input);
    model.chats.runtime_mut(id).draft = text;
    ui.memory_mut(|memory| memory.request_focus(input));
}

/// What a chat without messages shows. Returns the text of the chosen beginning.
fn welcome(ui: &mut Ui, model: &Model) -> Option<&'static str> {
    const CARD: f32 = 62.0;
    const GAP: f32 = 10.0;
    let mut chosen = None;
    let full = ui.available_rect_before_wrap();
    let width = (full.width() - 40.0).min(580.0);
    let columns = if width < 430.0 { 1 } else { 2 };
    let rows = starts().len().div_ceil(columns);
    let cards = rows as f32 * (CARD + GAP);
    let height = 92.0 + cards;
    let origin = pos2(
        (full.center().x - width / 2.0).round(),
        (full.top() + ((full.height() - height) * 0.45).max(12.0)).round(),
    );
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let size = vec2(full.width(), origin.y - full.top() + height);
        let (area, _) = ui.allocate_exact_size(size, Sense::hover());
        let shift = area.min - full.min;
        let origin = origin + shift;
        let name = model.project.info.as_ref().map_or("", |info| &info.name);
        let center = |ui: &Ui, y: f32, text: &str, font, color| {
            let text = line(ui, text, font, color, width);
            let left = origin.x + (width - text.size().x) / 2.0;
            draw_line(ui.painter(), left, y, text);
        };
        let title = trf!(
            "Что сделать в проекте {name}?",
            "What should be done in {name}?"
        );
        center(
            ui,
            origin.y + 14.0,
            &title,
            crate::ui::theme::bold(20.0),
            TEXT_BRIGHT,
        );
        let text = tr!(
            "Напишите своими словами или начните с готового",
            "Write it in your own words or start with a ready-made prompt"
        );
        center(
            ui,
            origin.y + 44.0,
            text,
            crate::ui::theme::sans(TEXT_SIZE),
            TEXT_DIM,
        );
        let blocked = model.chat_blocked().is_some();
        let card = vec2((width - GAP * (columns - 1) as f32) / columns as f32, CARD);
        for (index, (icon, title, hint, text)) in starts().into_iter().enumerate() {
            let step = vec2((index % columns) as f32, (index / columns) as f32);
            let at = origin + vec2(0.0, 76.0) + step * (card + vec2(GAP, GAP));
            let rect = Rect::from_min_size(at, card);
            let sense = if blocked {
                Sense::hover()
            } else {
                Sense::click()
            };
            let response = ui.interact(rect, ui.scope_id().with(title), sense);
            response.widget_info(|| WidgetInfo::labeled(Role::Button, !blocked, title));
            let hovered = !blocked && response.hovered();
            let mut painter = ui.painter().clone();
            if blocked {
                painter.multiply_opacity(ui.visuals().disabled_alpha);
            }
            let (fill, border) = match hovered || response.has_focus() {
                true => (BG_HOVER, ACCENT),
                false => (BG_PANEL, BORDER),
            };
            let kind = eframe::egui::StrokeKind::Inside;
            painter.rect(rect, 10.0, fill, Stroke::new(1.0, border), kind);
            let y = rect.center().y;
            draw_icon(&painter, pos2(rect.left() + 24.0, y), icon, 18.0, BLUE);
            let (left, room) = (rect.left() + 46.0, card.x - 56.0);
            let title = line(
                ui,
                title,
                crate::ui::theme::bold(TEXT_SIZE),
                TEXT_BRIGHT,
                room,
            );
            draw_line(&painter, left, y - 9.0, title);
            let hint = line(ui, hint, crate::ui::theme::sans(11.5), TEXT_DIM, room);
            draw_line(&painter, left, y + 10.0, hint);
            if !blocked && response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                chosen = Some(text);
            }
        }
    });
    chosen
}

/// A round button over the messages while their end is out of view.
fn to_end_button(ui: &mut Ui, view: Rect) -> bool {
    let center = pos2(view.center().x, view.bottom() - 24.0);
    let rect = Rect::from_center_size(center, vec2(32.0, 32.0));
    let response = ui.interact(rect, ui.scope_id().with("to-end"), Sense::click());
    let name = tr!("К последнему сообщению", "To the last message");
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let fill = if response.hovered() {
        BG_HOVER
    } else {
        BG_PANEL
    };
    ui.painter()
        .circle(center, 16.0, fill, Stroke::new(1.0, BORDER_STRONG));
    draw_icon(ui.painter(), center, icons::ARROW_DOWN, 16.0, TEXT_BRIGHT);
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.on_hover_text(name).clicked()
}

/// `passed` is how many seconds the answer has taken so far.
fn working(ui: &mut Ui, text: &str, passed: u64, waiting: bool) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
        if waiting {
            draw_icon(
                ui.painter(),
                rect.center(),
                icons::CIRCLE_ALERT,
                14.0,
                ORANGE,
            );
        } else {
            draw_spinner(ui, rect.center(), 14.0, ACCENT);
        }
        ui.add_space(6.0);
        ui.label(RichText::new(text).size(12.5).color(TEXT));
        if passed >= 3 {
            ui.add_space(6.0);
            let passed = match passed {
                s if s < 60 => trf!("{s} с", "{s} s"),
                s => trf!("{} мин {} с", "{} min {} s", s / 60, s % 60),
            };
            ui.label(RichText::new(passed).size(12.0).color(TEXT_DIM));
        }
    });
}
