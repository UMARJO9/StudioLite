//! A chat: its messages and the box for writing the next one.

use std::collections::{HashMap, HashSet};

use eframe::egui::{
    Align, ColorImage, Event, EventFilter, Frame, Id, Image, Key, KeyboardShortcut, Layout, Margin,
    Modifiers, Panel, Popup, PopupCloseBehavior, Rect, RectAlign, Response, RichText, Role,
    ScrollArea, Sense, Stroke, TextEdit, TextureHandle, TextureOptions, Ui, WidgetInfo, pos2, vec2,
};
use image::DynamicImage;

use super::chat_items::{Context, thoughts};
use super::suggest::Suggest;
use super::theme::*;
use super::widgets::*;
use super::{chat_ask, icons, markdown};
use crate::backend::chat::{ChatAccess, ChatEffort};
use crate::backend::fs::FileEntry;
use crate::model::Model;
use crate::model::chats::Chat;
use crate::model::images;

/// Lines longer than this are hard to read.
const MAX_WIDTH: f32 = 820.0;

const EFFORTS: [(ChatEffort, &str); 5] = [
    (ChatEffort::Low, "Low"),
    (ChatEffort::Medium, "Medium"),
    (ChatEffort::High, "High"),
    (ChatEffort::Xhigh, "XHigh"),
    (ChatEffort::Max, "Max"),
];

const ACCESS: [(ChatAccess, char, &str, &str); 5] = [
    (
        ChatAccess::Ask,
        icons::SHIELD_ALERT,
        "Спрашивать",
        "Просит разрешения перед каждой правкой и командой",
    ),
    (
        ChatAccess::ReadOnly,
        icons::EYE,
        "Только чтение",
        "Читает и ищет по проекту. Правки и команды отклоняются",
    ),
    (
        ChatAccess::Plan,
        icons::LIST_CHECKS,
        "План",
        "Изучает проект и предлагает план, ничего не меняя",
    ),
    (
        ChatAccess::EditFiles,
        icons::FILE_PEN,
        "Правка файлов",
        "Меняет файлы проекта без вопросов, о командах спрашивает",
    ),
    (
        ChatAccess::Auto,
        icons::ZAP,
        "Авто",
        "Сам решает, что безопасно: правит файлы и запускает команды",
    ),
];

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
            return empty_state(
                ui,
                "Напишите, что нужно сделать в проекте.",
                |ui| {
                    let text = "Чат работает в папке открытого проекта.";
                    ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
                },
            );
        }
        let mut open_file = None;
        let mut context = Context {
            project: model.project.path().unwrap_or(""),
            active: rt.map(|rt| &rt.active_tools),
            open_file: &mut open_file,
        };
        ScrollArea::vertical()
            .id_salt(id)
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                let width = ui.available_width();
                let side = side_margin(width);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 10.0);
                    ui.add_space(side);
                    ui.vertical(|ui| {
                        ui.set_width(width - side * 2.0);
                        if self.width != width {
                            self.width = width;
                            self.heights.clear();
                        }
                        ui.add_space(8.0);
                        for item in &chat.items {
                            self.item(ui, item, &mut context);
                        }
                        if let Some(rt) = rt.filter(|rt| rt.running) {
                            if !rt.streaming.is_empty() {
                                markdown::show(ui, &crate::text::markdown::parse(&rt.streaming));
                            } else if !rt.thinking.is_empty() {
                                thoughts(ui, last_part(&rt.thinking));
                            }
                            let state = if rt.stopping {
                                "Останавливается…"
                            } else if !rt.requests.is_empty() {
                                "Ждёт вашего ответа"
                            } else if !rt.thinking.is_empty() && rt.streaming.is_empty() {
                                "Размышляет…"
                            } else {
                                "Работает…"
                            };
                            working(ui, state, !rt.requests.is_empty());
                        }
                        ui.add_space(8.0);
                        if std::mem::take(&mut self.to_end) {
                            ui.scroll_to_cursor(Some(Align::BOTTOM));
                        }
                    });
                });
            });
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
                let pixels = pixels.ok_or("не удалось прочитать изображение".to_string());
                let prepare = |pixels| {
                    images::from_pixels("изображение".into(), DynamicImage::ImageRgba8(pixels))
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
        queue(&mut child, model, id);
        let frame = Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(10)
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
        let used = child.min_rect().bottom() - frame_rect.top() + 14.0;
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
                let name = format!("Убрать {}", attachment.name);
                cross.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
                let fill = if cross.hovered() { RED } else { BG };
                ui.painter()
                    .circle(corner.center(), 9.0, fill, Stroke::new(1.0, BORDER_STRONG));
                draw_icon(ui.painter(), corner.center(), icons::X, 11.0, TEXT_BRIGHT);
                if cross.on_hover_text("Убрать").clicked() {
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
        let hint = blocked.unwrap_or(
            "Сообщение… (@ — файл, / — команда, Enter — отправить, Shift+Enter — новая строка)",
        );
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
        let narrow = ui.available_width() < 400.0;
        let attach = Button::icon(icons::PAPERCLIP, "Прикрепить изображение")
            .small()
            .enabled(!blocked);
        let hint = "Прикрепить изображение (можно также вставить из буфера или перетащить)";
        if attach.hint(ui, hint).clicked() {
            pick_images(model, id);
        }
        let running = model.chats.is_running(id);
        if let Some(chat) = model.chats.get(id).map(Settings::from) {
            model_pill(ui, model, id, &chat, if narrow { 80.0 } else { 160.0 });
            access_pill(ui, model, id, &chat, running);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if running {
                let stopping = model.chats.runtime(id).is_some_and(|rt| rt.stopping);
                let stop = Button::text(if narrow { "" } else { "Стоп" }).with_icon(icons::SQUARE);
                let stop = stop.outlined().color(RED);
                if stop
                    .enabled(!stopping)
                    .hint(ui, "Остановить ответ")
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
                "Отправить после того, как закончится ответ (Enter)"
            } else {
                "Отправить (Enter)"
            };
            let send = if narrow || running {
                Button::icon(icons::ARROW_UP, "Отправить").primary()
            } else {
                Button::text("Отправить")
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
                "" => "изображение",
                text => text,
            };
            let text = format!("Далее: {text}");
            let galley = line(ui, &text, crate::ui::theme::sans(12.0), TEXT_DIM, width);
            let (rect, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
            draw_line(ui.painter(), rect.left() + 10.0, rect.center().y, galley);
            let back = Button::icon(icons::X, "Вернуть в поле ввода").small();
            if back.hint(ui, "Вернуть в поле ввода").clicked() {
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

fn pill_popup(response: &Response) -> Popup<'_> {
    Popup::from_toggle_button_response(response)
        .align(RectAlign::TOP_START)
        .width(320.0)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
}

fn model_pill(ui: &mut Ui, model: &mut Model, id: &str, chat: &Settings, max_text: f32) {
    const DEFAULT: &str = "По умолчанию";
    let current = match &chat.model {
        None => DEFAULT.to_string(),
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
        .detail(EFFORTS[effort].1)
        .small()
        .max_text(max_text);
    let response = button.hint(ui, "Модель и уровень усилий");
    pill_popup(&response).show(|ui| {
        ui.set_width(320.0);
        menu_title(ui, "Выбор модели");
        let mut picked: Option<Option<String>> = None;
        let checked = chat.model.is_none();
        let row = MenuRow {
            hint: "Модель, выбранная в самой программе",
            checked,
            ..MenuRow::new(DEFAULT)
        };
        if row.show(ui).clicked() {
            picked = Some(None);
        }
        for option in model.chats.model_options() {
            let checked = chat.model.as_ref() == Some(&option.id);
            let label = if option.label.is_empty() {
                &option.id
            } else {
                &option.label
            };
            if (MenuRow {
                hint: &option.hint,
                checked,
                ..MenuRow::new(label)
            })
            .show(ui)
            .clicked()
            {
                picked = Some(Some(option.id.clone()));
            }
        }
        if model.chats.model_options().next().is_none() {
            let text = "Другие модели появятся здесь после первого сообщения.";
            ui.label(RichText::new(text).size(11.0).color(TEXT_DIM));
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.add_space(9.0);
            ui.label(RichText::new("Усилие").color(TEXT_BRIGHT));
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
}

fn access_pill(ui: &mut Ui, model: &mut Model, id: &str, chat: &Settings, running: bool) {
    let current = ACCESS
        .iter()
        .find(|option| option.0 == chat.access)
        .unwrap_or(&ACCESS[0]);
    let button = Button::text(current.2).with_icon(current.1).small();
    let response = button.hint(ui, "Что чату разрешено делать в проекте");
    pill_popup(&response).show(|ui| {
        ui.set_width(320.0);
        menu_title(ui, "Разрешения");
        for (access, icon, title, hint) in ACCESS {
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
    let name = path.file_name().map_or("изображение".into(), |n| {
        n.to_string_lossy().into_owned()
    });
    let bytes = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
    images::from_file(name.clone(), &bytes).map_err(|e| format!("{name}: {e}"))
}

fn pick_images(model: &mut Model, id: &str) {
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("Прикрепить изображения")
        .add_filter("Изображения", &["png", "jpg", "jpeg", "gif", "webp", "bmp"]);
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

fn working(ui: &mut Ui, text: &str, waiting: bool) {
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
        ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
    });
}
