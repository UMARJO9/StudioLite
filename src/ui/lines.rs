//! A long list of code or log lines. Only the visible ones are laid out. The selection is kept
//! as text positions rather than widgets, so it can span any number of screens.

use std::sync::Arc;

use eframe::egui::{
    CursorIcon, Event, EventFilter, Galley, Id, Key, Modifiers, PointerButton, Pos2, Rect,
    Response, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2,
    scroll_area::{DragScroll, ScrollSource},
    text::{CCursor, LayoutJob},
    vec2,
};

use super::theme::{self, *};
use super::widgets::MenuRow;

pub trait Lines {
    fn count(&self) -> usize;
    fn text(&self, line: usize) -> &str;
    fn layout(&self, line: usize) -> LayoutJob;
    /// Length of the longest line in characters.
    fn longest(&self) -> usize;
    /// Number of the first line. Grows when old lines are dropped, so that the selection stays.
    fn first(&self) -> usize {
        0
    }
    fn background(&self, _line: usize) -> Option<eframe::egui::Color32> {
        None
    }
}

/// Something said about each line, to the left of its number.
pub struct Side<'a> {
    pub width: f32,
    /// Draws what belongs to a line; true for the first one on the screen.
    pub draw: &'a dyn Fn(&mut Ui, usize, Rect, bool),
}

/// What can be done with lines besides copying.
pub struct Actions<'a> {
    /// The part of a line, in characters, that leads somewhere when clicked.
    pub link: &'a dyn Fn(usize) -> Option<std::ops::Range<usize>>,
    /// Follows the link of a line.
    pub follow: &'a dyn Fn(usize),
    /// Adds rows to the menu of a line.
    pub menu: &'a dyn Fn(&mut Ui, usize),
}

/// Line number and character in it.
type Position = (usize, usize);

#[derive(Default, Clone, Copy)]
pub struct Selection {
    range: Option<(Position, Position)>,
}

impl Selection {
    pub fn within(line: usize, range: std::ops::Range<usize>) -> Self {
        Self {
            range: Some(((line, range.start), (line, range.end))),
        }
    }

    fn ordered(&self) -> Option<(Position, Position)> {
        self.range
            .map(|(a, b)| (a.min(b), a.max(b)))
            .filter(|(a, b)| a != b)
    }

    fn text(&self, lines: &dyn Lines) -> Option<String> {
        let (start, end) = self.ordered()?;
        let first = lines.first();
        let from = start.0.max(first);
        let to = end.0.min(first + lines.count().checked_sub(1)?);
        let mut result = String::new();
        for line in from..=to {
            let skip = if line == start.0 { start.1 } else { 0 };
            let take = if line == end.0 {
                end.1.saturating_sub(skip)
            } else {
                usize::MAX
            };
            result.extend(lines.text(line - first).chars().skip(skip).take(take));
            if line != to {
                result.push('\n');
            }
        }
        Some(result)
    }

    fn all(lines: &dyn Lines) -> Self {
        let Some(last) = lines.count().checked_sub(1) else {
            return Self::default();
        };
        let end = (lines.first() + last, lines.text(last).chars().count());
        Self {
            range: Some(((lines.first(), 0), end)),
        }
    }
}

pub struct LineView<'a> {
    pub id: Id,
    pub name: &'a str,
    pub row_height: f32,
    pub font_size: f32,
    /// Show line numbers.
    pub numbers: bool,
    /// Keep the end in view as lines are added, unless the user has scrolled up.
    pub follow: bool,
    pub scroll_to_end: bool,
    /// A line and a character in it to bring into the middle.
    pub scroll_to: Option<(usize, usize)>,
    pub side: Option<Side<'a>>,
    pub actions: Option<Actions<'a>>,
}

/// The word around a character, or the single character if it is not part of one.
fn word_at(text: &str, at: usize) -> (usize, usize) {
    let is_word = |c: &char| c.is_alphanumeric() || *c == '_';
    let chars: Vec<char> = text.chars().collect();
    if !chars.get(at).is_some_and(is_word) {
        return (at.min(chars.len()), (at + 1).min(chars.len()));
    }
    let start = chars[..at]
        .iter()
        .rposition(|c| !is_word(c))
        .map_or(0, |i| i + 1);
    let end = chars[at..]
        .iter()
        .position(|c| !is_word(c))
        .map_or(chars.len(), |i| at + i);
    (start, end)
}

struct Geometry<'a> {
    lines: &'a dyn Lines,
    rect: Rect,
    text_left: f32,
    row_height: f32,
}

impl Geometry<'_> {
    fn galley(&self, ui: &Ui, line: usize) -> Arc<Galley> {
        ui.painter().layout_job(self.lines.layout(line))
    }

    fn position(&self, ui: &Ui, pointer: Pos2) -> Position {
        let last = self.lines.count() - 1;
        let row = ((pointer.y - self.rect.top()) / self.row_height)
            .floor()
            .max(0.0) as usize;
        let line = row.min(last);
        let x = pointer.x - self.text_left;
        let cursor = self.galley(ui, line).cursor_from_pos(vec2(x, 1.0));
        (self.lines.first() + line, cursor.index.0)
    }
}

impl LineView<'_> {
    /// Returns whether the end is in view.
    pub fn show(self, ui: &mut Ui, lines: &dyn Lines, selection: &mut Selection) -> bool {
        let count = lines.count();
        if count == 0 {
            return true;
        }
        let char_width = ui.fonts_mut(|f| f.glyph_width(&theme::mono(self.font_size), '0'));
        let digits = (lines.first() + count).to_string().len().max(2);
        let side = self.side.as_ref().map_or(0.0, |side| side.width);
        let numbers = if self.numbers {
            (digits as f32 + 2.0) * char_width
        } else {
            0.0
        };
        let gutter = side + numbers;
        let left = if gutter > 0.0 { gutter + 10.0 } else { 12.0 };
        let height = count as f32 * self.row_height;
        let width = left + lines.longest() as f32 * char_width + 24.0;

        let mut scroll = ScrollArea::both()
            .id_salt(self.id)
            .auto_shrink(false)
            // Staying at the end would undo going to a line.
            .stick_to_bottom(self.follow && self.scroll_to.is_none())
            .scroll_source(ScrollSource {
                drag: DragScroll::Never,
                ..ScrollSource::ALL
            });
        // What is being read stays in place when lines before it are dropped.
        let seen = self.id.with("seen");
        let before: Option<(usize, f32)> = ui.data(|data| data.get_temp(seen));
        if let Some((first, offset)) = before
            && lines.first() > first
        {
            let gone = (lines.first() - first) as f32 * self.row_height;
            scroll = scroll.vertical_scroll_offset((offset - gone).max(0.0));
        }
        if self.scroll_to_end {
            scroll = scroll.vertical_scroll_offset(height);
        }
        if let Some((line, character)) = self.scroll_to {
            let view = ui.available_size();
            let y = line as f32 * self.row_height - (view.y - self.row_height) / 2.0;
            let right = left + (character as f32 + 4.0) * char_width;
            let x = if right > view.x {
                right - view.x / 2.0
            } else {
                0.0
            };
            scroll = scroll
                .vertical_scroll_offset(y.clamp(0.0, (height - view.y).max(0.0)))
                .horizontal_scroll_offset(x);
        }
        let output = scroll.show_viewport(ui, |ui, viewport| {
            let size = vec2(width.max(viewport.width()), height.max(viewport.height()));
            let origin = ui.max_rect().min;
            let rect = Rect::from_min_size(origin, size);
            ui.allocate_rect(rect, Sense::hover());
            let response = ui.interact(rect, self.id, Sense::click_and_drag());
            response.widget_info(|| WidgetInfo::labeled(Role::Document, true, self.name));
            let geometry = Geometry {
                lines,
                rect,
                text_left: origin.x + left,
                row_height: self.row_height,
            };
            self.handle_input(ui, &geometry, &response, selection);
            self.menu(ui, &geometry, &response, selection);

            let first = (viewport.top() / self.row_height).floor().max(0.0) as usize;
            let end = (viewport.bottom() / self.row_height).ceil().max(0.0) as usize;
            let selected = selection.ordered();
            for line in first..end.min(count) {
                self.draw_row(ui, &geometry, line, selected);
            }
            if gutter > 0.0 {
                // It stays in place while the text scrolls sideways.
                let clip = ui.clip_rect();
                let strip = Rect::from_min_size(clip.min, vec2(gutter, clip.height()));
                ui.painter().rect_filled(strip, 0.0, BG);
            }
            if self.numbers {
                self.draw_numbers(ui, &geometry, first..end.min(count), gutter);
            }
            if let Some(side) = &self.side {
                let clip = ui.clip_rect();
                for line in first..end.min(count) {
                    let top = rect.top() + line as f32 * self.row_height;
                    let size = vec2(side.width, self.row_height);
                    let row = Rect::from_min_size(pos2(clip.left(), top), size);
                    (side.draw)(ui, line, row, line == first);
                }
            }
        });
        let offset = output.state.clamped_offset().y;
        let at_end = offset + output.inner_rect.height() >= height - self.row_height;
        ui.data_mut(|data| {
            if at_end {
                data.remove::<(usize, f32)>(seen);
            } else {
                data.insert_temp(seen, (lines.first(), offset));
            }
        });
        at_end
    }

    fn draw_row(
        &self,
        ui: &Ui,
        geometry: &Geometry,
        line: usize,
        selected: Option<(Position, Position)>,
    ) {
        let top = geometry.rect.top() + line as f32 * self.row_height;
        let row = Rect::from_min_size(
            pos2(geometry.rect.left(), top),
            vec2(geometry.rect.width(), self.row_height),
        );
        if let Some(color) = geometry.lines.background(line) {
            ui.painter().rect_filled(row, 0.0, color);
        }
        let galley = geometry.galley(ui, line);
        let number = geometry.lines.first() + line;
        if let Some((start, end)) = selected
            && (start.0..=end.0).contains(&number)
        {
            let x = |at: usize| galley.pos_from_cursor(CCursor::new(at)).left();
            let from = if number == start.0 { x(start.1) } else { 0.0 };
            // The line break is part of the selection too.
            let to = if number == end.0 {
                x(end.1)
            } else {
                galley.size().x + 6.0
            };
            let left = geometry.text_left;
            let area = Rect::from_x_y_ranges(left + from..=left + to, row.y_range());
            ui.painter().rect_filled(area, 0.0, SELECTION);
        }
        let y = top + (self.row_height - galley.size().y) / 2.0;
        ui.painter()
            .galley(pos2(geometry.text_left, y), galley, TEXT);
    }

    fn draw_numbers(
        &self,
        ui: &Ui,
        geometry: &Geometry,
        rows: std::ops::Range<usize>,
        gutter: f32,
    ) {
        let right = ui.clip_rect().left() + gutter;
        for line in rows {
            let y = geometry.rect.top() + (line as f32 + 0.5) * self.row_height;
            let font = theme::mono(self.font_size);
            let align = eframe::egui::Align2::RIGHT_CENTER;
            let at = pos2(right - 6.0, y);
            ui.painter().text(at, align, line + 1, font, BORDER_STRONG);
        }
    }

    fn handle_input(
        &self,
        ui: &mut Ui,
        geometry: &Geometry,
        response: &Response,
        selection: &mut Selection,
    ) {
        let lines = geometry.lines;
        let link = self.link_at(ui, geometry, response);
        if response.hovered() {
            ui.ctx().set_cursor_icon(match link {
                Some(_) => CursorIcon::PointingHand,
                None => CursorIcon::Text,
            });
        }
        let pointer = response.interact_pointer_pos();
        if response.drag_started_by(PointerButton::Primary) {
            let origin = ui.input(|i| i.pointer.press_origin()).or(pointer);
            selection.range = origin.map(|origin| {
                let start = geometry.position(ui, origin);
                (start, start)
            });
            response.request_focus();
        }
        if response.dragged_by(PointerButton::Primary)
            && let Some(pointer) = pointer
            && let Some((_, head)) = &mut selection.range
        {
            *head = geometry.position(ui, pointer);
            self.scroll_towards(ui, pointer);
        }
        if response.clicked()
            && let (Some(line), Some(actions)) = (link, &self.actions)
        {
            (actions.follow)(line);
        } else if response.clicked() {
            response.request_focus();
            let at = pointer.map(|pointer| geometry.position(ui, pointer));
            let shift = ui.input(|i| i.modifiers.shift);
            let text = at.map(|at| lines.text(at.0 - lines.first()));
            selection.range = match (at, text, selection.range) {
                (Some(at), Some(text), _) if response.triple_clicked() => {
                    Some(((at.0, 0), (at.0, text.chars().count())))
                }
                (Some(at), Some(text), _) if response.double_clicked() => {
                    let (start, end) = word_at(text, at.1);
                    Some(((at.0, start), (at.0, end)))
                }
                (Some(at), _, Some((anchor, _))) if shift => Some((anchor, at)),
                (Some(at), _, _) => Some((at, at)),
                (None, ..) => None,
            };
        }

        if !response.has_focus() {
            return;
        }
        let filter = EventFilter {
            vertical_arrows: true,
            ..Default::default()
        };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(self.id, filter));
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A)) {
            *selection = Selection::all(lines);
        }
        if ui.input(|i| i.events.iter().any(|event| matches!(event, Event::Copy)))
            && let Some(text) = selection.text(lines)
        {
            ui.ctx().copy_text(text);
        }
        let page = ui.clip_rect().height() - self.row_height;
        let keys = [
            (Key::ArrowUp, self.row_height),
            (Key::ArrowDown, -self.row_height),
            (Key::PageUp, page),
            (Key::PageDown, -page),
            (Key::Home, f32::MAX / 4.0),
            (Key::End, f32::MIN / 4.0),
        ];
        for (key, delta) in keys {
            if ui.input(|i| i.key_pressed(key)) {
                ui.scroll_with_delta(vec2(
                    0.0,
                    delta.clamp(-geometry.rect.height(), geometry.rect.height()),
                ));
            }
        }
    }

    /// The line whose link is under the pointer.
    fn link_at(&self, ui: &Ui, geometry: &Geometry, response: &Response) -> Option<usize> {
        let actions = self.actions.as_ref()?;
        let pointer = response.hover_pos()?;
        let row = (pointer.y - geometry.rect.top()) / self.row_height;
        let line = Some(row as usize).filter(|line| *line < geometry.lines.count())?;
        let link = (actions.link)(line)?;
        let galley = geometry.galley(ui, line);
        let x = |at: usize| galley.pos_from_cursor(CCursor::new(at)).left();
        let at = pointer.x - geometry.text_left;
        (x(link.start)..x(link.end)).contains(&at).then_some(line)
    }

    /// Scrolls while the pointer is held outside the view.
    fn scroll_towards(&self, ui: &mut Ui, pointer: Pos2) {
        let view = ui.clip_rect();
        let outside = |at: f32, min: f32, max: f32| (min - at).max(0.0) - (at - max).max(0.0);
        let delta = vec2(
            outside(pointer.x, view.left(), view.right()),
            outside(pointer.y, view.top(), view.bottom()),
        );
        if delta != vec2(0.0, 0.0) {
            ui.scroll_with_delta((delta * 0.4).clamp(vec2(-60.0, -60.0), vec2(60.0, 60.0)));
            ui.ctx().request_repaint();
        }
    }

    fn menu(&self, ui: &Ui, geometry: &Geometry, response: &Response, selection: &mut Selection) {
        let lines = geometry.lines;
        // The menu is about the line it was opened on, wherever the pointer goes then.
        let opened = self.id.with("menu-line");
        if response.secondary_clicked()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let line = geometry.position(ui, pointer).0;
            ui.data_mut(|data| data.insert_temp(opened, line));
        }
        response.context_menu(|ui| {
            ui.set_width(if self.actions.is_some() { 280.0 } else { 170.0 });
            let copy = MenuRow {
                enabled: selection.ordered().is_some(),
                ..MenuRow::new(tr!("Копировать", "Copy"))
            };
            if copy.show(ui).clicked() {
                if let Some(text) = selection.text(lines) {
                    ui.ctx().copy_text(text);
                }
                ui.close();
            }
            if MenuRow::new(tr!("Выделить всё", "Select all"))
                .show(ui)
                .clicked()
            {
                *selection = Selection::all(lines);
                ui.close();
            }
            let line: Option<usize> = ui.data(|data| data.get_temp(opened));
            // It may have been dropped from the start by now.
            let line = line.and_then(|line| line.checked_sub(lines.first()));
            if let (Some(actions), Some(line)) = (&self.actions, line)
                && line < lines.count()
            {
                ui.separator();
                (actions.menu)(ui, line);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(Vec<&'static str>, usize);

    impl Lines for Fake {
        fn count(&self) -> usize {
            self.0.len()
        }
        fn text(&self, line: usize) -> &str {
            self.0[line]
        }
        fn layout(&self, _: usize) -> LayoutJob {
            LayoutJob::default()
        }
        fn longest(&self) -> usize {
            0
        }
        fn first(&self) -> usize {
            self.1
        }
    }

    #[test]
    fn copies_the_selected_text() {
        let lines = Fake(vec!["один", "два", "три"], 10);
        let copy = |a, b| {
            Selection {
                range: Some((a, b)),
            }
            .text(&lines)
        };
        assert_eq!(copy((10, 2), (10, 3)).as_deref(), Some("и"));
        assert_eq!(copy((12, 1), (10, 2)).as_deref(), Some("ин\nдва\nт"));
        assert_eq!(copy((11, 1), (11, 1)), None);
        // Part of the selection has already been dropped from the start.
        assert_eq!(copy((5, 3), (10, 1)).as_deref(), Some("о"));
        assert_eq!(copy((1, 0), (2, 1)).as_deref(), Some(""));
        assert_eq!(
            Selection::all(&lines).text(&lines).as_deref(),
            Some("один\nдва\nтри")
        );
    }

    #[test]
    fn finds_words() {
        assert_eq!(word_at("val имя_1 = x", 5), (4, 9));
        assert_eq!(word_at("a = b", 2), (2, 3));
        assert_eq!(word_at("ab", 2), (2, 2));
    }
}
