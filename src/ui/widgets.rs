//! Building blocks of the interface: buttons, menus, dividers, text that fits.

use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    Align2, Color32, CursorIcon, FontId, Galley, Id, Painter, Pos2, Rect, Response, Role, Sense,
    Shape, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, text::LayoutJob, vec2,
};

use super::icons;
use super::theme::{self, *};
use crate::model::Model;

/// Something the user asked for while the interface was being drawn, done right after.
pub type Action = Option<Box<dyn FnOnce(&mut Model)>>;

pub fn action(run: impl FnOnce(&mut Model) + 'static) -> Action {
    Some(Box::new(run))
}

/// One line of text, cut with `…` if it is wider than `max_width`.
pub fn line(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.replace(['\n', '\t'], " "), font, color);
    job.wrap.max_width = max_width.max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

/// Draws a line of text centred on `y`. Returns where it ends.
pub fn draw_line(painter: &Painter, x: f32, y: f32, galley: Arc<Galley>) -> f32 {
    let right = x + galley.size().x;
    painter.galley(pos2(x, y - galley.size().y / 2.0), galley, TEXT);
    right
}

pub fn draw_icon(painter: &Painter, center: Pos2, icon: char, size: f32, color: Color32) {
    painter.text(
        center,
        Align2::CENTER_CENTER,
        icon,
        theme::icon_font(size),
        color,
    );
}

/// A turning arc. Redrawn a dozen times a second, which is enough to look alive.
pub fn draw_spinner(ui: &Ui, center: Pos2, size: f32, color: Color32) {
    ui.ctx().request_repaint_after(Duration::from_millis(80));
    let start = ui.input(|i| (i.time * 12.0).floor() as f32) * 0.52;
    let point = |i: i32| {
        let angle = start + i as f32 * 0.3;
        center + size * 0.42 * vec2(angle.cos(), angle.sin())
    };
    let points = (0..=15).map(point).collect();
    ui.painter()
        .add(Shape::line(points, Stroke::new(1.6, color)));
}

/// An icon, or a spinner in its place while something is going on.
pub fn icon_or_spinner(ui: &Ui, center: Pos2, icon: char, size: f32, color: Color32, busy: bool) {
    if busy {
        draw_spinner(ui, center, size, ACCENT);
    } else {
        draw_icon(ui.painter(), center, icon, size, color);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Plain,
    Primary,
    Outlined,
}

pub struct Button<'a> {
    icon: Option<char>,
    icon_size: f32,
    text: &'a str,
    detail: &'a str,
    tail: Option<char>,
    name: &'a str,
    look: Look,
    small: bool,
    enabled: bool,
    on: bool,
    busy: bool,
    color: Option<Color32>,
    max_text: f32,
    dot: Option<Color32>,
    compact: bool,
}

impl<'a> Button<'a> {
    const GAP: f32 = 6.0;

    pub fn text(text: &'a str) -> Self {
        Self {
            icon: None,
            icon_size: 15.0,
            text,
            detail: "",
            tail: None,
            name: text,
            look: Look::Plain,
            small: false,
            enabled: true,
            on: false,
            busy: false,
            color: None,
            max_text: f32::INFINITY,
            dot: None,
            compact: false,
        }
    }

    /// A button with only an icon; `name` is its tooltip and what a screen reader says.
    pub fn icon(icon: char, name: &'a str) -> Self {
        Self {
            icon: Some(icon),
            name,
            ..Self::text("")
        }
    }

    pub fn with_icon(mut self, icon: char) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Leaves the text out, all but its meaning for a screen reader. Saves `text_room`.
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    /// The room a text takes in a button, with the gap after it.
    pub fn text_room(ui: &Ui, text: &str, max: f32) -> f32 {
        let text = line(ui, text, theme::sans(TEXT_SIZE), TEXT, max);
        text.size().x + Self::GAP
    }

    pub fn icon_size(mut self, size: f32) -> Self {
        self.icon_size = size;
        self
    }

    pub fn tail(mut self, icon: char) -> Self {
        self.tail = Some(icon);
        self
    }

    /// Dimmer text after the main one.
    pub fn detail(mut self, detail: &'a str) -> Self {
        self.detail = detail;
        self
    }

    pub fn primary(mut self) -> Self {
        self.look = Look::Primary;
        self
    }

    pub fn outlined(mut self) -> Self {
        self.look = Look::Outlined;
        self
    }

    pub fn small(mut self) -> Self {
        self.small = true;
        self.icon_size = 13.0;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }

    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    pub fn color(mut self, color: Color32) -> Self {
        self.color = Some(color);
        self
    }

    pub fn max_text(mut self, width: f32) -> Self {
        self.max_text = width;
        self
    }

    pub fn dot(mut self, color: Option<Color32>) -> Self {
        self.dot = color;
        self
    }

    /// Shows the button with a tooltip.
    pub fn hint(self, ui: &mut Ui, hint: &str) -> Response {
        self.show(ui)
            .on_hover_text(hint)
            .on_disabled_hover_text(hint)
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let height = if self.small { 22.0 } else { 28.0 };
        let font_size = if self.small { 12.0 } else { TEXT_SIZE };
        let only_icon = self.text.is_empty() && self.tail.is_none();
        let galley = |text: &str, color| {
            (!text.is_empty()).then(|| line(ui, text, theme::sans(font_size), color, self.max_text))
        };
        // Laid out in a placeholder colour: the real one depends on hovering.
        let text = if self.compact { "" } else { self.text };
        let text = galley(text, Color32::PLACEHOLDER);
        let detail = galley(self.detail, TEXT_DIM);

        const GAP: f32 = Button::GAP;
        let parts = [
            self.icon.map(|_| self.icon_size),
            text.as_ref().map(|g| g.size().x),
            detail.as_ref().map(|g| g.size().x),
            self.dot.map(|_| 7.0),
            self.tail.map(|_| 13.0),
        ];
        let count = parts.iter().flatten().count();
        let content = parts.iter().flatten().sum::<f32>() + GAP * count.saturating_sub(1) as f32;
        let padding = if self.small { 8.0 } else { 10.0 };
        let width = if only_icon {
            height
        } else {
            content + padding * 2.0
        };

        let sense = if self.enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, mut response) = ui.allocate_exact_size(vec2(width, height), sense);
        response
            .widget_info(|| WidgetInfo::selected(Role::Button, self.enabled, self.on, self.name));
        if !self.enabled {
            response = response.on_hover_cursor(CursorIcon::Default);
        }
        if !ui.is_rect_visible(rect) {
            return response;
        }

        let hovered = self.enabled && response.hovered();
        let mut painter = ui.painter().clone();
        if !self.enabled {
            painter.multiply_opacity(ui.visuals().disabled_alpha);
        }
        let radius = if self.small { 4.0 } else { 6.0 };
        let fill = match self.look {
            Look::Primary if hovered => ACCENT_HOVER,
            Look::Primary => ACCENT,
            _ if self.on => BG_ACTIVE,
            _ if hovered => BG_HOVER,
            _ => Color32::TRANSPARENT,
        };
        painter.rect_filled(rect, radius, fill);
        if self.look == Look::Outlined {
            let stroke = Stroke::new(1.0, BORDER_STRONG);
            painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        }
        if response.has_focus() {
            let stroke = Stroke::new(1.5, ACCENT_HOVER);
            painter.rect_stroke(rect, radius, stroke, StrokeKind::Outside);
        }
        let color = match self.look {
            _ if self.color.is_some() => self.color.unwrap_or(TEXT),
            Look::Primary => Color32::WHITE,
            _ if hovered || self.on => TEXT_BRIGHT,
            _ => TEXT,
        };

        let y = rect.center().y;
        let mut x = if only_icon {
            rect.center().x - content / 2.0
        } else {
            rect.left() + padding
        };
        if let Some(icon) = self.icon {
            let center = pos2(x + self.icon_size / 2.0, y);
            if self.busy {
                draw_spinner(ui, center, self.icon_size, color);
            } else {
                draw_icon(&painter, center, icon, self.icon_size, color);
            }
            x += self.icon_size + GAP;
        }
        for galley in [text, detail].into_iter().flatten() {
            let size = galley.size();
            painter.galley(pos2(x, y - size.y / 2.0), galley, color);
            x += size.x + GAP;
        }
        if let Some(dot) = self.dot {
            painter.circle_filled(pos2(x + 3.5, y), 3.5, dot);
            x += 7.0 + GAP;
        }
        if let Some(tail) = self.tail {
            draw_icon(&painter, pos2(x + 6.5, y), tail, 13.0, color);
        }
        response
    }
}

/// A small button that copies `text` and shows for a moment that it has.
pub fn copy_button(ui: &mut Ui, name: &str, id: Id, text: impl FnOnce() -> String) {
    const SHOWN: f64 = 1.5;
    let now = ui.input(|i| i.time);
    let copied: Option<f64> = ui.data(|data| data.get_temp(id));
    let done = copied.is_some_and(|at| now - at < SHOWN);
    let (icon, color) = match done {
        true => (icons::CHECK, GREEN),
        false => (icons::COPY, TEXT_DIM),
    };
    let button = Button::icon(icon, name).small().color(color);
    if button
        .hint(
            ui,
            if done {
                tr!("Скопировано", "Copied")
            } else {
                name
            },
        )
        .clicked()
    {
        ui.ctx().copy_text(text());
        ui.data_mut(|data| data.insert_temp(id, now));
    }
    if done {
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }
}

/// A row of a menu: an icon, a title with an optional explanation below, a tick.
pub struct MenuRow<'a> {
    pub icon: Option<char>,
    pub title: &'a str,
    pub hint: &'a str,
    pub checked: bool,
    pub enabled: bool,
}

impl<'a> MenuRow<'a> {
    pub fn new(title: &'a str) -> Self {
        Self {
            icon: None,
            title,
            hint: "",
            checked: false,
            enabled: true,
        }
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let width = ui.available_width();
        let left = if self.icon.is_some() { 30.0 } else { 9.0 };
        let text_width = width - left - 28.0;
        let title = line(
            ui,
            self.title,
            theme::sans(TEXT_SIZE),
            TEXT_BRIGHT,
            text_width,
        );
        let hint = (!self.hint.is_empty()).then(|| {
            ui.painter()
                .layout(self.hint.into(), theme::sans(11.0), TEXT_DIM, text_width)
        });
        let hint_height = hint.as_ref().map_or(0.0, |hint| hint.size().y + 1.0);
        let height = title.size().y + hint_height + 10.0;
        let sense = if self.enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
        response.widget_info(|| {
            WidgetInfo::selected(Role::MenuItem, self.enabled, self.checked, self.title)
        });
        let mut painter = ui.painter().clone();
        if !self.enabled {
            painter.multiply_opacity(ui.visuals().disabled_alpha);
        } else if response.hovered() || response.has_focus() {
            painter.rect_filled(rect, 5.0, BG_ACTIVE);
        }
        if let Some(icon) = self.icon {
            draw_icon(
                &painter,
                pos2(rect.left() + 16.0, rect.center().y),
                icon,
                15.0,
                TEXT,
            );
        }
        let mut at = pos2(rect.left() + left, rect.top() + 5.0);
        let title_height = title.size().y;
        painter.galley(at, title, TEXT_BRIGHT);
        if let Some(hint) = hint {
            at.y += title_height + 1.0;
            painter.galley(at, hint, TEXT_DIM);
        }
        if self.checked {
            let center = pos2(rect.right() - 14.0, rect.center().y);
            draw_icon(&painter, center, icons::CHECK, 14.0, BLUE);
        }
        response
    }
}

/// A small grey title inside a menu.
pub fn menu_title(ui: &mut Ui, text: &str) {
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        ui.add_space(9.0);
        ui.label(eframe::egui::RichText::new(text).size(11.0).color(TEXT_DIM));
    });
}

/// Calls `add` with a part of the screen of its own. What is drawn there does not leave it.
pub fn area<R>(ui: &mut Ui, name: &str, rect: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    let builder = UiBuilder::new().max_rect(rect).scope_id(Id::unique(name));
    let mut child = ui.new_child(builder);
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    add(&mut child)
}

/// A line that can be dragged. Returns the pointer's position along the axis while dragged,
/// and whether dragging has just ended.
pub fn splitter(ui: &Ui, name: &str, rect: Rect, vertical: bool) -> (Option<f32>, bool) {
    let grab = rect.expand2(if vertical {
        vec2(3.0, 0.0)
    } else {
        vec2(0.0, 3.0)
    });
    let response = ui.interact(grab, Id::unique(name), Sense::drag());
    let active = response.hovered() || response.dragged();
    ui.painter()
        .rect_filled(rect, 0.0, if active { ACCENT } else { BORDER });
    if active {
        let cursor = if vertical {
            CursorIcon::ResizeHorizontal
        } else {
            CursorIcon::ResizeVertical
        };
        ui.ctx().set_cursor_icon(cursor);
    }
    let pointer = response
        .interact_pointer_pos()
        .filter(|_| response.dragged());
    (
        pointer.map(|pos| if vertical { pos.x } else { pos.y }),
        response.drag_stopped(),
    )
}

/// One of the titles above pages that take turns. Returns whether it was clicked.
pub fn page_tab(ui: &mut Ui, title: &str, active: bool) -> bool {
    let color = if active { TEXT_BRIGHT } else { TEXT_DIM };
    let galley = line(ui, title, theme::sans(12.5), color, 120.0);
    let size = vec2(galley.size().x + 20.0, 29.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, title));
    if response.hovered() && !active {
        ui.painter().rect_filled(rect, 0.0, BG_HOVER);
    }
    draw_line(ui.painter(), rect.left() + 10.0, rect.center().y, galley);
    if active {
        let mark = rect.with_min_y(rect.bottom() - 2.0);
        ui.painter().rect_filled(mark, 0.0, ACCENT);
    }
    response.clicked()
}

/// Centred grey text for a place that has nothing to show, with whatever `add` puts below.
pub fn empty_state(ui: &mut Ui, text: &str, add: impl FnOnce(&mut Ui)) {
    let height = ui.available_height();
    ui.vertical_centered(|ui| {
        ui.add_space((height * 0.42 - 20.0).max(8.0));
        ui.add(eframe::egui::Label::new(eframe::egui::RichText::new(text).color(TEXT_DIM)).wrap());
        add(ui);
    });
}
