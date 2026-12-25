//! The messages of a chat: text, thoughts, tool calls with their results, plans.

use std::collections::HashSet;

use eframe::egui::{
    Align, Color32, CornerRadius, CursorIcon, Frame, Id, Image, Label, Layout, Margin, Popup, Rect,
    RichText, Role, Sense, SetOpenCommand, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2,
    text::LayoutJob, vec2,
};

use super::chat::ChatView;
use super::chat_ask::{code_colored, relative};
use super::theme::{self, *};
use super::widgets::*;
use super::{chat_tasks, diff, icons, markdown};
use crate::model::chats::{ChatItem, Task};
use crate::text::chat_protocol::{Item, ItemKind};
use crate::text::chat_steps::{Step, Summary, step};

/// So much of a change is shown before the rest is asked for.
const DIFF_LINES: usize = 16;
/// Height of the line of a step.
const STEP: f32 = 28.0;

/// What the messages need to know about their chat.
pub struct Context<'a> {
    pub project: &'a str,
    /// Tool calls being carried out.
    pub active: Option<&'a HashSet<String>>,
    /// Agents and commands at work, also after the answer.
    pub tasks: &'a [Task],
    /// A file to show in the viewer.
    pub open_file: &'a mut Option<String>,
    /// A former message to be written once more.
    pub again: &'a mut Option<String>,
}

pub fn step_icon(step: Step) -> char {
    match step {
        Step::Read => icons::FILE_TEXT,
        Step::Search => icons::SEARCH,
        Step::Edit => icons::FILE_PEN,
        Step::Command => icons::SQUARE_TERMINAL,
        Step::Web => icons::GLOBE,
        Step::Question => icons::MESSAGE_SQUARE,
        Step::Plan => icons::LIST_CHECKS,
        Step::Agent => icons::USER,
        Step::Other => icons::WRENCH,
    }
}

/// The space above a message, by what comes before it: steps keep together, turns apart.
pub fn gap(before: ItemKind, kind: ItemKind) -> f32 {
    let step = |kind| matches!(kind, ItemKind::Tool | ItemKind::Thinking);
    match (before, kind) {
        (_, ItemKind::User) => 26.0,
        (ItemKind::User, kind) if step(kind) => 16.0,
        // Room for the button that comes up above an answer.
        (_, ItemKind::Assistant) => 22.0,
        (a, b) if step(a) && step(b) => 2.0,
        _ => 12.0,
    }
}

/// Whether the details of a tool call are of interest without being asked for.
fn starts_open(item: &Item) -> bool {
    let own_plan =
        item.text.contains("/.claude/plans/") || item.text.contains("\\.claude\\plans\\");
    let tool = item.tool.as_deref().unwrap_or("");
    let telling = matches!(tool, "AskUserQuestion" | "TodoWrite");
    item.kind == ItemKind::Tool && !own_plan && (item.failed || item.diff.is_some() || telling)
}

pub fn seconds(ms: u64) -> String {
    match ms / 1000 {
        s if s < 60 => trf!("{} с", "{} s", s.max(1)),
        s => trf!("{} мин {} с", "{} min {} s", s / 60, s % 60),
    }
}

impl ChatView {
    pub(super) fn item(&mut self, ui: &mut Ui, item: &ChatItem, context: &mut Context) {
        let width = ui.available_width();
        if let Some((version, height)) = self.heights.get(&item.id)
            && *version == item.version
        {
            let rect = Rect::from_min_size(ui.cursor().min, vec2(width, *height));
            // A little beyond the edges, so that nothing pops up while scrolling.
            if !ui.clip_rect().expand(100.0).intersects(rect) {
                ui.allocate_space(rect.size());
                return;
            }
        }
        let builder = eframe::egui::UiBuilder::new().scope_id(Id::unique(("chat-item", item.id)));
        let response = ui.scope_builder(builder, |ui| {
            let text = &item.item.text;
            match item.item.kind {
                ItemKind::User => self.user_message(ui, item),
                ItemKind::Assistant => {
                    ui.vertical(|ui| markdown::show(ui, item.blocks()));
                }
                ItemKind::Thinking => {
                    let title = match item.item.duration_ms {
                        Some(ms) => trf!("Размышлял {}", "Thought for {}", seconds(ms)),
                        None => tr!("Размышлял", "Thought").into(),
                    };
                    if self.fold(ui, item, &title, false) {
                        thoughts(ui, text);
                    }
                }
                ItemKind::Tool => self.tool(ui, item, context),
                ItemKind::Plan => plan(ui, item),
                ItemKind::Info => note(ui, text, BLUE, TEXT),
                ItemKind::Error => note(ui, text, RED, RED),
            }
        });
        let rect = response.response.rect;
        self.heights.insert(item.id, (item.version, rect.height()));
        menu(ui, rect, item, context);
        if matches!(item.item.kind, ItemKind::User | ItemKind::Assistant) {
            // Answers are as wide as their text, but the buttons keep to one place.
            self.actions(ui, rect.with_max_x(rect.left() + width), item, context);
        }
    }

    /// Buttons that come up next to a message under the pointer. They take no space.
    fn actions(&mut self, ui: &mut Ui, rect: Rect, item: &ChatItem, context: &mut Context) {
        let user = item.item.kind == ItemKind::User;
        // Up to the button of an answer, which is above it.
        let reach = rect.with_min_y(rect.top() - if user { 0.0 } else { 22.0 });
        if !ui.rect_contains_pointer(reach) {
            return;
        }
        let size = vec2(
            if user { 52.0 } else { 26.0 },
            if user { 26.0 } else { 22.0 },
        );
        let place = match self.bubble.filter(|_| user) {
            Some((id, left)) if id == item.id => {
                Rect::from_min_size(pos2(left - size.x - 6.0, rect.top() + 4.0), size)
            }
            _ if user => return,
            _ => Rect::from_min_size(pos2(rect.right() - size.x, rect.top() - 21.0), size),
        };
        let name = format!("message-actions-{}", item.id);
        area(ui, &name, place, |ui| {
            if !user {
                let kind = StrokeKind::Inside;
                ui.painter()
                    .rect(place, 6.0, BG_PANEL, Stroke::new(1.0, BORDER), kind);
            }
            let center = Layout::left_to_right(Align::Center);
            ui.with_layout(center.with_main_justify(false), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.add_space(2.0);
                let id = Id::unique(("copied", item.id));
                let name = if user {
                    tr!("Копировать", "Copy")
                } else {
                    tr!("Копировать ответ", "Copy the response")
                };
                copy_button(ui, name, id, || item.item.text.clone());
                if user {
                    let again =
                        Button::icon(icons::PENCIL, tr!("Написать ещё раз", "Write again")).small();
                    let hint = tr!(
                        "Вставить этот текст в поле ввода, чтобы исправить и отправить снова",
                        "Put this text in the input box to edit it and send it again"
                    );
                    if again.color(TEXT_DIM).hint(ui, hint).clicked() {
                        *context.again = Some(item.item.text.clone());
                    }
                }
            });
        });
    }

    /// The line that stands for several steps. Returns whether they are to be shown.
    pub(super) fn steps(&mut self, ui: &mut Ui, first: u64, summary: &Summary) -> bool {
        let open = self.groups.contains(&first);
        let size = vec2(ui.available_width(), STEP);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(Role::DisclosureTriangle, true, open, &summary.title)
        });
        let hovered = response.hovered();
        ui.painter()
            .rect_filled(rect, 6.0, if hovered { BG_HOVER } else { BG_PANEL });
        let y = rect.center().y;
        let color = if hovered { TEXT_BRIGHT } else { TEXT };
        let icon = pos2(rect.left() + 14.0, y);
        draw_icon(ui.painter(), icon, icons::LIST_TREE, 14.0, TEXT_DIM);
        let mut right = rect.right() - 24.0;
        let chevron = match open {
            true => icons::CHEVRON_DOWN,
            false => icons::CHEVRON_RIGHT,
        };
        draw_icon(
            ui.painter(),
            pos2(rect.right() - 12.0, y),
            chevron,
            13.0,
            color,
        );
        if summary.failed > 0 {
            let text = trf!("с ошибкой: {}", "failed: {}", summary.failed);
            let failed = line(ui, &text, theme::sans(11.5), RED, 120.0);
            right -= failed.size().x + 4.0;
            draw_line(ui.painter(), right, y, failed);
            right -= 8.0;
        }
        let left = rect.left() + 28.0;
        let title = line(ui, &summary.title, theme::sans(12.5), color, right - left);
        let left = draw_line(ui.painter(), left, y, title) + 8.0;
        let parts = line(
            ui,
            &summary.parts,
            theme::sans(12.0),
            TEXT_DIM,
            right - left,
        );
        draw_line(ui.painter(), left, y, parts);
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        if response.clicked() && !self.groups.remove(&first) {
            self.groups.insert(first);
        }
        open
    }

    /// A line that unfolds what is below it. Returns whether that is to be shown.
    fn fold(&mut self, ui: &mut Ui, item: &ChatItem, title: &str, start: bool) -> bool {
        let open = start != self.toggled.contains(&item.id);
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), STEP), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, true, open, title));
        let hovered = response.hovered();
        let color = if hovered { TEXT_BRIGHT } else { TEXT_DIM };
        let icon = if open {
            icons::CHEVRON_DOWN
        } else {
            icons::CHEVRON_RIGHT
        };
        let y = rect.center().y;
        if hovered {
            ui.painter().rect_filled(rect, 6.0, BG_PANEL);
        }
        let brain = pos2(rect.left() + 14.0, y);
        draw_icon(ui.painter(), brain, icons::BRAIN, 14.0, TEXT_DIM);
        let text = line(ui, title, theme::sans(12.5), color, rect.width() - 60.0);
        draw_line(ui.painter(), rect.left() + 28.0, y, text);
        draw_icon(
            ui.painter(),
            pos2(rect.right() - 12.0, y),
            icon,
            13.0,
            color,
        );
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            self.toggle(item.id);
        }
        open
    }

    fn toggle(&mut self, id: u64) {
        if !self.toggled.remove(&id) {
            self.toggled.insert(id);
        }
        self.heights.remove(&id);
    }

    fn tool(&mut self, ui: &mut Ui, item: &ChatItem, context: &mut Context) {
        let call = &item.item;
        let result = call.result.as_deref().unwrap_or("");
        let foldable = !result.is_empty()
            || call.diff.is_some()
            || call.detail.is_some()
            || !call.steps.is_empty();
        let open = foldable && starts_open(call) != self.toggled.contains(&item.id);
        let active = call.tool_id.as_ref().is_some_and(|id| {
            let active = context.active;
            active.is_some_and(|active| active.contains(id))
        });
        let mut tasks = context.tasks.iter();
        let task = tasks.find(|task| Some(&task.call) == call.tool_id.as_ref());
        let active = active || task.is_some();

        let sense = if foldable {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, mut response) = ui.allocate_exact_size(vec2(ui.available_width(), STEP), sense);
        let (kind, name) = step(call.tool.as_deref().unwrap_or(""));
        let name = &match &call.agent {
            Some(agent) => format!("{name} · {agent}"),
            None => name.to_string(),
        };
        let text = relative(&call.text, context.project);
        response.widget_info(|| {
            let label = format!("{name} {text}");
            WidgetInfo::selected(Role::DisclosureTriangle, foldable, open, label)
        });
        let hovered = foldable && response.hovered();
        if hovered {
            ui.painter().rect_filled(rect, 6.0, BG_PANEL);
        }
        let y = rect.center().y;
        let color = if call.failed { RED } else { TEXT_DIM };
        let center = pos2(rect.left() + 14.0, y);
        icon_or_spinner(ui, center, step_icon(kind), 14.0, color, active);
        let mut right = rect.right() - 6.0;
        if foldable {
            let icon = if open {
                icons::CHEVRON_DOWN
            } else {
                icons::CHEVRON_RIGHT
            };
            let color = if hovered { TEXT_BRIGHT } else { TEXT_DIM };
            draw_icon(ui.painter(), pos2(right - 6.0, y), icon, 13.0, color);
            right -= 20.0;
        }
        let mut notes = chat_tasks::notes(call);
        if let Some(task) = task.filter(|task| task.is_aside()) {
            notes.push(chat_tasks::passed(task));
        } else if let Some(ms) = call.duration_ms {
            notes.push(seconds(ms));
        }
        if !notes.is_empty() {
            let width = rect.width() * 0.45;
            let notes = line(ui, &notes.join(" · "), theme::sans(11.5), TEXT_DIM, width);
            right -= notes.size().x;
            draw_line(ui.painter(), right, y, notes);
            right -= 10.0;
        }
        if call.failed {
            let failed = line(ui, tr!("ошибка", "error"), theme::sans(11.5), RED, 80.0);
            right -= failed.size().x;
            draw_line(ui.painter(), right, y, failed);
            right -= 10.0;
        }
        if let Some(changes) = &call.diff {
            right = diff::counts(ui, right, y, changes);
        }
        let left = rect.left() + 28.0;
        let title = line(ui, name, theme::sans(12.5), TEXT, right - left);
        let left = draw_line(ui.painter(), left, y, title) + 8.0;
        let inside = text.len() != call.text.len();
        let text = line(ui, text, theme::mono(12.0), TEXT_DIM, right - left - 26.0);
        let end = draw_line(ui.painter(), left, y, text);
        // The file it was about is a click away.
        if ui.rect_contains_pointer(rect)
            && inside
            && matches!(kind, Step::Read | Step::Edit)
            && std::path::Path::new(&call.text).is_file()
        {
            let place = Rect::from_min_size(pos2(end + 4.0, y - 11.0), vec2(22.0, 22.0));
            let id = format!("open-file-{}", item.id);
            let open = Button::icon(icons::EXTERNAL_LINK, tr!("Открыть файл", "Open file")).small();
            if area(ui, &id, place, |ui| {
                open.hint(ui, tr!("Открыть файл", "Open file")).clicked()
            }) {
                *context.open_file = Some(call.text.clone());
                return;
            }
        }
        if foldable {
            response = response.on_hover_cursor(CursorIcon::PointingHand);
        }
        if let Some(usage) = &call.usage {
            response = response.on_hover_text(chat_tasks::explain(usage));
        }
        if response.clicked() {
            self.toggle(item.id);
        }
        if !open {
            return;
        }

        ui.indent_details(|ui| {
            if let Some(detail) = &call.detail {
                code_colored(ui, detail, TEXT_BRIGHT);
            }
            if let Some(changes) = &call.diff {
                let whole = self.expanded.contains(&item.id);
                let lines = if whole { usize::MAX - 2 } else { DIFF_LINES };
                if diff::show(ui, changes, lines) {
                    let more = Button::text(tr!("Показать всё", "Show all")).small();
                    if more.show(ui).clicked() {
                        self.expanded.insert(item.id);
                        self.heights.remove(&item.id);
                    }
                }
            }
            if !call.steps.is_empty() {
                chat_tasks::steps(ui, call, context.project);
                ui.add_space(8.0);
            }
            if kind == Step::Agent && !call.failed {
                // A report is written like an answer.
                markdown::show(ui, &crate::text::markdown::parse(result));
            } else if !result.is_empty() && call.tool.as_deref() != Some("TodoWrite") {
                code_colored(ui, result, if call.failed { RED } else { TEXT });
            }
        });
    }

    /// A bubble at the right edge, as wide as its content.
    fn user_message(&mut self, ui: &mut Ui, item: &ChatItem) {
        const PADDING: Vec2 = vec2(14.0, 10.0);
        const GAP: f32 = 8.0;
        let (text, images) = (&item.item.text, &item.item.images);
        let full = ui.available_width();
        let max_width = full * 0.82 - PADDING.x * 2.0;
        let mut job = LayoutJob::simple(
            text.clone(),
            theme::sans(markdown::SIZE),
            TEXT_BRIGHT,
            max_width,
        );
        for section in &mut job.sections {
            section.format.line_height = Some(markdown::LINE_HEIGHT);
        }
        let galley = (!text.is_empty()).then(|| ui.painter().layout_job(job));
        let textures: Vec<_> = images
            .iter()
            .map(|url| self.texture(ui, url).cloned())
            .collect();
        let sizes: Vec<_> = textures
            .iter()
            .map(|texture| match texture {
                Some(texture) => {
                    let size = texture.resolution_vec2();
                    size * (160.0 / size.max_elem()).min(1.0)
                }
                None => vec2(90.0, 20.0),
            })
            .collect();
        // Pictures in rows, from left to right.
        let mut places = Vec::new();
        let (mut x, mut y, mut row_height, mut images_width) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
        for size in &sizes {
            if x > 0.0 && x + size.x > max_width {
                y += row_height + GAP;
                (x, row_height) = (0.0, 0.0);
            }
            places.push(Rect::from_min_size(pos2(x, y), *size));
            images_width = images_width.max(x + size.x);
            row_height = row_height.max(size.y);
            x += size.x + GAP;
        }
        let images_height = y + row_height;

        let text_size = galley
            .as_ref()
            .map_or(vec2(0.0, 0.0), |galley| galley.size());
        let gap = if galley.is_some() && !sizes.is_empty() {
            GAP
        } else {
            0.0
        };
        let content = vec2(
            images_width.max(text_size.x),
            images_height + gap + text_size.y,
        );
        let (_, row) = ui.allocate_space(vec2(full, content.y + PADDING.y * 2.0));
        let bubble = row.with_min_x(row.right() - content.x - PADDING.x * 2.0);
        let corners = CornerRadius {
            se: 4,
            ..CornerRadius::same(14)
        };
        ui.painter().rect_filled(bubble, corners, BG_BUBBLE);
        if ui.rect_contains_pointer(row) {
            self.bubble = Some((item.id, bubble.left()));
        }
        let origin = bubble.min + PADDING;
        for (texture, place) in textures.iter().zip(places) {
            let place = place.translate(origin.to_vec2());
            match texture {
                Some(texture) => {
                    Image::from_texture(texture)
                        .corner_radius(6)
                        .paint_at(ui, place);
                }
                None => {
                    let galley = line(
                        ui,
                        tr!("изображение", "image"),
                        theme::sans(12.0),
                        TEXT_DIM,
                        90.0,
                    );
                    draw_line(ui.painter(), place.left(), place.center().y, galley);
                }
            }
        }
        if let Some(galley) = galley {
            let at = origin + vec2(0.0, images_height + gap);
            ui.put(
                Rect::from_min_size(at, text_size),
                Label::new(galley).selectable(true),
            );
        }
    }
}

trait Indent {
    fn indent_details(&mut self, add: impl FnOnce(&mut Ui));
}

impl Indent for Ui {
    fn indent_details(&mut self, add: impl FnOnce(&mut Ui)) {
        let margin = Margin {
            left: 28,
            top: 4,
            bottom: 6,
            ..Margin::ZERO
        };
        Frame::new().inner_margin(margin).show(self, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.vertical(add);
        });
    }
}

/// Thoughts are not the answer, so they are dimmer than it.
pub fn thoughts(ui: &mut Ui, text: &str) {
    let margin = Margin {
        left: 28,
        top: 4,
        bottom: 4,
        ..Margin::ZERO
    };
    let response = Frame::new().inner_margin(margin).show(ui, |ui| {
        let text = RichText::new(text).size(12.5).italics().color(TEXT_DIM);
        ui.add(Label::new(text).wrap().selectable(true));
    });
    let rect = response.response.rect;
    let stroke = Stroke::new(2.0, BORDER);
    ui.painter()
        .vline(rect.left() + 14.0, rect.y_range(), stroke);
}

fn plan(ui: &mut Ui, item: &ChatItem) {
    let frame = Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0, BORDER_STRONG))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(14, 10));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 8.0;
        let (title, color) = match (&item.item.result, item.item.failed) {
            (Some(_), false) => (tr!("План принят", "Plan accepted"), GREEN),
            (Some(_), true) => (tr!("План отклонён", "Plan declined"), RED),
            (None, _) => (tr!("План", "Plan"), TEXT_DIM),
        };
        ui.label(RichText::new(title).size(11.0).color(color));
        markdown::show(ui, item.blocks());
    });
}

fn note(ui: &mut Ui, text: &str, bar: Color32, color: Color32) {
    let frame = Frame::new()
        .fill(BG_PANEL)
        .corner_radius(6)
        .inner_margin(Margin::symmetric(14, 9));
    let response = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let text = RichText::new(text).size(12.0).color(color);
        ui.add(Label::new(text).wrap().selectable(true));
    });
    let rect = response.response.rect;
    ui.painter()
        .rect_filled(rect.with_max_x(rect.left() + 3.0), 0.0, bar);
}

/// Right click on a message copies all of it, also what is out of view.
fn menu(ui: &Ui, rect: Rect, item: &ChatItem, context: &mut Context) {
    let id = Id::unique(("copy-menu", item.id));
    let clicked = ui.rect_contains_pointer(rect) && ui.input(|i| i.pointer.secondary_clicked());
    if !clicked && !Popup::is_id_open(ui.ctx(), id) {
        return;
    }
    let call = &item.item;
    let inside = relative(&call.text, context.project) != call.text;
    // The text may also be a folder that was searched or a command that starts with a path.
    let file = call.kind == ItemKind::Tool && inside && std::path::Path::new(&call.text).is_file();
    let pointer = eframe::egui::PopupAnchor::PointerFixed;
    Popup::new(id, ui.ctx().clone(), pointer, ui.layer_id())
        .kind(eframe::egui::PopupKind::Menu)
        .open_memory(clicked.then_some(SetOpenCommand::Bool(true)))
        .show(|ui| {
            ui.set_width(230.0);
            let row = |ui: &mut Ui, icon, title| {
                let icon = Some(icon);
                let row = MenuRow {
                    icon,
                    ..MenuRow::new(title)
                };
                row.show(ui).clicked()
            };
            if file && row(ui, icons::FILE, tr!("Открыть файл", "Open file")) {
                *context.open_file = Some(call.text.clone());
                ui.close();
            }
            if row(
                ui,
                icons::COPY,
                tr!("Копировать сообщение", "Copy the message"),
            ) {
                let result = call.result.as_deref().filter(|result| !result.is_empty());
                let text = call.detail.as_ref().unwrap_or(&call.text);
                let text = match result {
                    Some(result) if call.kind == ItemKind::Tool => format!("{text}\n{result}"),
                    _ => text.clone(),
                };
                ui.ctx().copy_text(text);
                ui.close();
            }
        });
}
