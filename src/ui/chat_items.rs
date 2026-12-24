//! The messages of a chat: text, thoughts, tool calls with their results, plans.

use std::collections::HashSet;

use eframe::egui::{
    Color32, CursorIcon, Frame, Id, Image, Label, Margin, Popup, Rect, RichText, Role, Sense,
    SetOpenCommand, Stroke, Ui, Vec2, WidgetInfo, pos2, text::LayoutJob, vec2,
};

use super::chat::ChatView;
use super::chat_ask::{code_colored, relative};
use super::theme::{self, *};
use super::widgets::*;
use super::{diff, icons, markdown};
use crate::model::chats::ChatItem;
use crate::text::chat_protocol::{Item, ItemKind};

/// So much of a change is shown before the rest is asked for.
const DIFF_LINES: usize = 16;

/// What the messages need to know about their chat.
pub struct Context<'a> {
    pub project: &'a str,
    /// Tool calls being carried out.
    pub active: Option<&'a HashSet<String>>,
    /// A file to show in the viewer.
    pub open_file: &'a mut Option<String>,
}

/// Whether the details of a tool call are of interest without being asked for.
fn starts_open(item: &Item) -> bool {
    let own_plan =
        item.text.contains("/.claude/plans/") || item.text.contains("\\.claude\\plans\\");
    let tool = item.tool.as_deref().unwrap_or("");
    let telling = matches!(tool, "AskUserQuestion" | "TodoWrite");
    item.kind == ItemKind::Tool && !own_plan && (item.failed || item.diff.is_some() || telling)
}

fn seconds(ms: u64) -> String {
    match ms / 1000 {
        s if s < 60 => format!("{} с", s.max(1)),
        s => format!("{} мин {} с", s / 60, s % 60),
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
                        Some(ms) => format!("Размышлял {}", seconds(ms)),
                        None => "Размышлял".into(),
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
    }

    /// A line that unfolds what is below it. Returns whether that is to be shown.
    fn fold(&mut self, ui: &mut Ui, item: &ChatItem, title: &str, start: bool) -> bool {
        let open = start != self.toggled.contains(&item.id);
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, true, open, title));
        let hovered = response.hovered();
        let color = if hovered { TEXT_BRIGHT } else { TEXT_DIM };
        let icon = if open {
            icons::CHEVRON_DOWN
        } else {
            icons::CHEVRON_RIGHT
        };
        let y = rect.center().y;
        draw_icon(ui.painter(), pos2(rect.left() + 6.0, y), icon, 12.0, color);
        let text = line(ui, title, theme::sans(12.0), color, rect.width() - 20.0);
        draw_line(ui.painter(), rect.left() + 18.0, y, text);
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
        let foldable = !result.is_empty() || call.diff.is_some() || call.detail.is_some();
        let open = foldable && starts_open(call) != self.toggled.contains(&item.id);
        let active = call.tool_id.as_ref().is_some_and(|id| {
            let active = context.active;
            active.is_some_and(|active| active.contains(id))
        });

        let sense = if foldable {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, mut response) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), sense);
        let name = match call.tool.as_deref().unwrap_or("") {
            "AskUserQuestion" => "Вопрос",
            "TodoWrite" => "Шаги",
            name => name,
        };
        let text = relative(&call.text, context.project);
        response.widget_info(|| {
            let label = format!("{name} {text}");
            WidgetInfo::selected(Role::DisclosureTriangle, foldable, open, label)
        });
        let hovered = foldable && response.hovered();
        if hovered {
            let row = rect.expand2(vec2(4.0, 0.0));
            ui.painter().rect_filled(row, 4.0, BG_PANEL);
        }
        let y = rect.center().y;
        let (icon, color) = match &call.result {
            _ if call.failed => (icons::X, RED),
            Some(_) => (icons::CHECK, GREEN),
            None => (icons::WRENCH, TEXT_DIM),
        };
        let center = pos2(rect.left() + 6.0, y);
        icon_or_spinner(ui, center, icon, 12.0, color, active);
        let mut right = rect.right() - 4.0;
        if foldable {
            let icon = if open {
                icons::CHEVRON_DOWN
            } else {
                icons::CHEVRON_RIGHT
            };
            let color = if hovered { TEXT_BRIGHT } else { TEXT_DIM };
            draw_icon(ui.painter(), pos2(right - 6.0, y), icon, 12.0, color);
            right -= 18.0;
        }
        if let Some(changes) = &call.diff {
            right = diff::counts(ui, right, y, changes);
        }
        let left = rect.left() + 18.0;
        let title = line(ui, name, theme::mono(11.5), TEXT_BRIGHT, right - left);
        let left = draw_line(ui.painter(), left, y, title) + 7.0;
        let text = line(ui, text, theme::mono(11.5), TEXT_DIM, right - left);
        draw_line(ui.painter(), left, y, text);
        if foldable {
            response = response.on_hover_cursor(CursorIcon::PointingHand);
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
                    let more = Button::text("Показать всё").small();
                    if more.show(ui).clicked() {
                        self.expanded.insert(item.id);
                        self.heights.remove(&item.id);
                    }
                }
            }
            if !result.is_empty() && call.tool.as_deref() != Some("TodoWrite") {
                code_colored(ui, result, if call.failed { RED } else { TEXT });
            }
        });
    }

    /// A bubble at the right edge, as wide as its content.
    fn user_message(&mut self, ui: &mut Ui, item: &ChatItem) {
        const PADDING: Vec2 = vec2(12.0, 8.0);
        const GAP: f32 = 8.0;
        let (text, images) = (&item.item.text, &item.item.images);
        let full = ui.available_width();
        let max_width = full * 0.85 - PADDING.x * 2.0;
        let mut job =
            LayoutJob::simple(text.clone(), theme::sans(TEXT_SIZE), TEXT_BRIGHT, max_width);
        for section in &mut job.sections {
            section.format.line_height = Some(20.0);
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
        ui.painter().rect_filled(bubble, 10.0, BG_ACTIVE);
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
                    let galley = line(ui, "изображение", theme::sans(12.0), TEXT_DIM, 90.0);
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
            left: 18,
            top: 4,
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
        left: 18,
        top: 4,
        ..Margin::ZERO
    };
    let response = Frame::new().inner_margin(margin).show(ui, |ui| {
        let text = RichText::new(text).size(12.0).italics().color(TEXT_DIM);
        ui.add(Label::new(text).wrap().selectable(true));
    });
    let rect = response.response.rect;
    let stroke = Stroke::new(2.0, BORDER);
    ui.painter()
        .vline(rect.left() + 6.0, rect.y_range(), stroke);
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
            (Some(_), false) => ("План принят", GREEN),
            (Some(_), true) => ("План отклонён", RED),
            (None, _) => ("План", TEXT_DIM),
        };
        ui.label(RichText::new(title).size(11.0).color(color));
        markdown::show(ui, item.blocks());
    });
}

fn note(ui: &mut Ui, text: &str, bar: Color32, color: Color32) {
    let frame = Frame::new()
        .fill(BG_PANEL)
        .corner_radius(4)
        .inner_margin(Margin::symmetric(12, 7));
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
            if file && row(ui, icons::FILE, "Открыть файл") {
                *context.open_file = Some(call.text.clone());
                ui.close();
            }
            if row(ui, icons::COPY, "Копировать сообщение") {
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
