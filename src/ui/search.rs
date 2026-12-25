//! Search over the project in a window of its own, opened by pressing Shift twice.

use std::ops::Range;

use eframe::egui::{
    Align, Align2, Color32, Event, EventFilter, Frame, Id, Key, Layout, Margin, Modal, Modifiers,
    Rect, RichText, Role, ScrollArea, Sense, Stroke, TextEdit, Ui, WidgetInfo, pos2,
    text::{CCursor, CCursorRange, LayoutJob, TextFormat},
    vec2,
};

use super::icons;
use super::theme::{self, *};
use super::viewer::with_spaces;
use super::widgets::*;
use crate::model::Model;
use crate::model::search::Search;
use crate::text::search::{NameHit, TextHit, split_line};

const WIDTH: f32 = 780.0;
const ROW: f32 = 34.0;
const ROWS: usize = 10;
/// Files shown before the lines when everything is searched.
const NAMES_FIRST: usize = 5;

/// Notices Shift pressed and released twice in a row with nothing in between.
#[derive(Default)]
pub struct DoubleShift {
    held: Option<f64>,
    tapped: Option<f64>,
}

impl DoubleShift {
    const HOLD: f64 = 0.4;
    const BETWEEN: f64 = 0.5;

    pub fn pressed(&mut self, events: &[Event], time: f64) -> bool {
        let mut twice = false;
        for event in events {
            match event {
                Event::ModifiersChanged(now) => {
                    let alone = !(now.ctrl || now.alt || now.command || now.mac_cmd);
                    if !alone {
                        *self = Self::default();
                    } else if now.shift {
                        self.held = self.held.or(Some(time));
                    } else if let Some(held) = self.held.take() {
                        let quick = time - held <= Self::HOLD;
                        let second = self.tapped.is_some_and(|at| held - at <= Self::BETWEEN);
                        twice |= quick && second;
                        self.tapped = (quick && !second).then_some(time);
                    }
                }
                Event::Key {
                    key: Key::ShiftLeft | Key::ShiftRight,
                    ..
                } => {}
                Event::Key { pressed: true, .. }
                | Event::Text(_)
                | Event::PointerButton { .. }
                | Event::MouseWheel { .. }
                | Event::WindowFocused(_) => *self = Self::default(),
                _ => {}
            }
        }
        twice
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Scope {
    #[default]
    All,
    Files,
    Text,
}

fn scopes() -> [(Scope, &'static str); 3] {
    [
        (Scope::All, tr!("Всё", "All")),
        (Scope::Files, tr!("Файлы", "Files")),
        (Scope::Text, tr!("Текст", "Text")),
    ]
}

#[derive(Default)]
pub struct SearchView {
    scope: Scope,
    selected: usize,
    /// The selection was moved by the keyboard: bring it into view.
    moved: bool,
    offset: f32,
    was_open: bool,
    query: String,
}

/// A row of the list.
enum Item<'a> {
    Name(&'a NameHit),
    /// A file opened lately.
    Recent(&'a str),
    /// How many more files there are.
    More(usize),
    Text(&'a TextHit),
}

fn items(search: &Search, scope: Scope) -> Vec<Item<'_>> {
    if search.query.trim().is_empty() {
        let recent = search.recent.iter().map(|path| Item::Recent(path));
        return recent.filter(|_| scope != Scope::Text).collect();
    }
    let mut items = Vec::new();
    if scope != Scope::Text {
        let shown = match scope {
            Scope::All => NAMES_FIRST,
            _ => usize::MAX,
        };
        items.extend(search.names.iter().take(shown).map(Item::Name));
        let more = search.names_count.saturating_sub(items.len());
        if scope == Scope::All && more > 0 {
            items.push(Item::More(more));
        }
    }
    if scope != Scope::Files {
        items.extend(search.texts.iter().map(Item::Text));
    }
    items
}

/// Text with some of its parts lit up.
fn marked(
    text: &str,
    marks: &[Range<usize>],
    font: eframe::egui::FontId,
    color: Color32,
    job: &mut LayoutJob,
) {
    let mut piece = |range: Range<usize>, lit: bool| {
        let format = TextFormat {
            font_id: font.clone(),
            color: if lit { Color32::WHITE } else { color },
            background: if lit { MARK } else { Color32::TRANSPARENT },
            ..Default::default()
        };
        // A tab would jump, a line break would hide the rest.
        job.append(&text[range].replace(['\t', '\n'], " "), 0.0, format);
    };
    let mut at = 0;
    for mark in marks {
        if mark.start > at {
            piece(at..mark.start, false);
        }
        piece(mark.clone(), true);
        at = mark.end;
    }
    if at < text.len() {
        piece(at..text.len(), false);
    }
}

/// `app/src/Main.kt` to the name and the folder, with the marks of each.
fn split_path(path: &str, marks: &[Range<usize>]) -> [(String, Vec<Range<usize>>); 2] {
    let at = path.rfind('/').map_or(0, |i| i + 1);
    let part = |from: usize, to: usize| {
        let inside = marks
            .iter()
            .map(|mark| mark.start.clamp(from, to) - from..mark.end.clamp(from, to) - from)
            .filter(|mark| !mark.is_empty());
        (path[from..to].to_string(), inside.collect())
    };
    [part(at, path.len()), part(0, at.saturating_sub(1))]
}

fn one_line(max_width: f32) -> LayoutJob {
    let mut job = LayoutJob {
        break_on_newline: false,
        ..Default::default()
    };
    job.wrap.max_width = max_width.max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job
}

impl SearchView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        if !model.search.open {
            self.was_open = false;
            return;
        }
        let just_opened = !std::mem::replace(&mut self.was_open, true);
        if just_opened {
            self.scope = Scope::All;
            self.selected = 0;
            self.moved = true;
        }
        model.update_search();
        let screen = ui.ctx().content_rect();
        let id = Id::unique("search");
        let top = (screen.height() * 0.12).min(110.0);
        let area = Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, top));
        let frame = Frame::popup(ui.style()).inner_margin(Margin::ZERO);
        let modal = Modal::new(id).area(area).frame(frame).show(ui.ctx(), |ui| {
            let width = WIDTH.min(screen.width() - 40.0);
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            self.content(ui, model, just_opened, screen.height() - top - 130.0)
        });
        let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if escape || modal.backdrop_response.clicked() {
            model.close_search();
        }
    }

    fn content(&mut self, ui: &mut Ui, model: &mut Model, just_opened: bool, space: f32) {
        let input = Id::unique("search-input");
        let key = |ui: &mut Ui, modifiers, key| ui.input_mut(|i| i.consume_key(modifiers, key));
        let place = scopes().iter().position(|(scope, _)| *scope == self.scope);
        let place = place.unwrap_or(0);
        let before = self.scope;
        // Shift first: without it the other would take both.
        if key(ui, Modifiers::SHIFT, Key::Tab) {
            self.scope = scopes()[(place + 2) % 3].0;
        } else if key(ui, Modifiers::NONE, Key::Tab) {
            self.scope = scopes()[(place + 1) % 3].0;
        }

        self.tabs(ui, &model.search);
        self.input(ui, &mut model.search.query, input, just_opened);
        if self.query != model.search.query || self.scope != before {
            self.query.clone_from(&model.search.query);
            self.selected = 0;
            self.moved = true;
        }

        let items = items(&model.search, self.scope);
        let last = items.len().saturating_sub(1);
        self.selected = self.selected.min(last);
        let rows = ((space / ROW) as usize).clamp(3, ROWS);
        for (pressed, step) in [
            (Key::ArrowDown, 1),
            (Key::ArrowUp, -1),
            (Key::PageDown, rows as isize),
            (Key::PageUp, -(rows as isize)),
        ] {
            if key(ui, Modifiers::NONE, pressed) {
                let next = self.selected as isize + step;
                self.selected = match step {
                    // One step past the end goes round, a page does not.
                    1 if self.selected == last => 0,
                    -1 if self.selected == 0 => last,
                    _ => next.clamp(0, last as isize) as usize,
                };
                self.moved = true;
            }
        }
        let mut chosen = key(ui, Modifiers::NONE, Key::Enter).then_some(self.selected);

        let size = vec2(ui.available_width(), rows as f32 * ROW + 8.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter()
            .hline(rect.x_range(), rect.top() + 0.5, (1.0, BORDER));
        area_of(ui, rect.shrink2(vec2(0.0, 4.0)), |ui| {
            if items.is_empty() {
                return empty_state(ui, self.nothing(&model.search), |_| {});
            }
            let mut scroll = ScrollArea::vertical().auto_shrink(false);
            if std::mem::take(&mut self.moved) {
                let top = self.selected as f32 * ROW;
                let lowest = top - (rows as f32 - 1.0) * ROW;
                scroll = scroll.vertical_scroll_offset(self.offset.clamp(lowest.max(0.0), top));
            }
            let output = scroll.show_rows(ui, ROW, items.len(), |ui, range| {
                for index in range {
                    let clicked = row(ui, &items[index], index, index == self.selected);
                    if clicked {
                        chosen = Some(index);
                    }
                }
            });
            self.offset = output.state.clamped_offset().y;
        });
        self.footer(ui, items.get(self.selected));

        let Some(item) = chosen.and_then(|index| items.get(index)) else {
            return;
        };
        let (path, place) = match item {
            Item::More(_) => {
                self.scope = Scope::Files;
                self.selected = NAMES_FIRST;
                self.moved = true;
                return;
            }
            Item::Recent(path) => (path.to_string(), None),
            Item::Name(hit) => {
                let line = split_line(model.search.query.trim()).1;
                (hit.path.clone(), line.map(|line| (line, 0..0)))
            }
            Item::Text(hit) => (hit.path.clone(), Some((hit.line, hit.place.clone()))),
        };
        model.open_found(&path, place);
    }

    fn nothing(&self, search: &Search) -> &'static str {
        match () {
            _ if search.query.trim().is_empty() => tr!(
                "Начните вводить имя файла или текст из него.",
                "Start typing the name of a file or text from it."
            ),
            _ if search.busy => tr!("Ищем…", "Searching…"),
            _ if self.scope == Scope::Text && !search.looks_inside() => {
                tr!(
                    "Для поиска по тексту нужно хотя бы два символа.",
                    "Searching in text needs at least two characters."
                )
            }
            _ => tr!("Ничего не найдено.", "Nothing found."),
        }
    }

    fn tabs(&mut self, ui: &mut Ui, search: &Search) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
        area_of(ui, rect.shrink2(vec2(12.0, 0.0)), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (scope, title) in scopes() {
                    let active = self.scope == scope;
                    let color = if active { TEXT_BRIGHT } else { TEXT_DIM };
                    let galley = line(ui, title, theme::sans(12.5), color, 100.0);
                    let size = vec2(galley.size().x + 20.0, 24.0);
                    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, title));
                    if active || response.hovered() {
                        let fill = if active { BG_ACTIVE } else { BG_HOVER };
                        ui.painter().rect_filled(rect, 6.0, fill);
                    }
                    draw_line(ui.painter(), rect.left() + 10.0, rect.center().y, galley);
                    if response.clicked() {
                        self.scope = scope;
                        self.selected = 0;
                        self.moved = true;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if search.query.trim().is_empty() {
                        if search.recent.is_empty() || self.scope == Scope::Text {
                            return;
                        }
                        let text = RichText::new(tr!("Недавние файлы", "Recent files"))
                            .size(11.5)
                            .color(TEXT_DIM);
                        ui.label(text);
                        return;
                    }
                    if search.busy {
                        let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                        draw_spinner(ui, rect.center(), 14.0, ACCENT);
                    }
                    let more = if search.cut { "+" } else { "" };
                    let text = trf!(
                        "файлов: {} · строк: {}{more}",
                        "files: {} · lines: {}{more}",
                        with_spaces(search.names_count),
                        with_spaces(search.texts.len())
                    );
                    ui.label(RichText::new(text).size(11.5).color(TEXT_DIM));
                });
            });
        });
    }

    fn input(&self, ui: &mut Ui, query: &mut String, id: Id, just_opened: bool) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, BG);
        ui.painter()
            .hline(rect.x_range(), rect.top() + 0.5, (1.0, BORDER));
        let icon = pos2(rect.left() + 24.0, rect.center().y);
        draw_icon(ui.painter(), icon, icons::SEARCH, 17.0, TEXT_DIM);
        let inner = rect.with_min_x(rect.left() + 42.0).shrink2(vec2(4.0, 6.0));
        area_of(ui, inner, |ui| {
            let edit = TextEdit::singleline(query)
                .id(id)
                .font(theme::sans(15.0))
                .hint_text(tr!(
                    "Имя файла или текст в проекте",
                    "File name or text in the project"
                ))
                .frame(Frame::NONE)
                .align(Align2::LEFT_CENTER)
                .min_size(inner.size())
                .desired_width(f32::INFINITY);
            let mut output = edit.show(ui);
            let response = &output.response;
            response.widget_info(|| {
                WidgetInfo::labeled(
                    Role::TextInput,
                    true,
                    tr!("Поиск по проекту", "Search the project"),
                )
            });
            if just_opened {
                // The former query is there to be used again or typed over.
                let end = CCursor::new(query.chars().count());
                let all = CCursorRange::two(CCursor::new(0), end);
                output.state.cursor.set_char_range(Some(all));
                output.state.store(ui.ctx(), id);
            }
            if !response.has_focus() {
                response.request_focus();
            }
            // Keys for the list would otherwise move the focus away.
            let filter = EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
        });
    }

    fn footer(&self, ui: &mut Ui, item: Option<&Item>) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
        ui.painter()
            .hline(rect.x_range(), rect.top() + 0.5, (1.0, BORDER));
        let y = rect.center().y;
        let keys = tr!(
            "↑↓ выбор · Enter открыть · Tab раздел · Esc закрыть",
            "↑↓ select · Enter open · Tab section · Esc close"
        );
        let keys = line(ui, keys, theme::sans(11.0), TEXT_DIM, 330.0);
        let x = rect.right() - 12.0 - keys.size().x;
        draw_line(ui.painter(), x, y, keys);
        let path = match item {
            Some(Item::Name(hit)) => hit.path.clone(),
            Some(Item::Recent(path)) => path.to_string(),
            Some(Item::Text(hit)) => format!("{}:{}", hit.path, hit.line + 1),
            _ => return,
        };
        let width = x - rect.left() - 30.0;
        let path = line(ui, &path, theme::sans(11.0), TEXT, width);
        draw_line(ui.painter(), rect.left() + 12.0, y, path);
    }
}

fn area_of<R>(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    // By place, for there may be several in one window.
    area(ui, &format!("search-{}", rect.top() as i32), rect, add)
}

/// Returns whether it was clicked.
fn row(ui: &mut Ui, item: &Item, index: usize, selected: bool) -> bool {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let id = Id::unique(("search-row", index));
    let response = ui.interact(rect, id, Sense::click());
    let inner = rect.shrink2(vec2(6.0, 1.0));
    if selected || response.hovered() {
        let fill = if selected { BG_ACTIVE } else { BG_HOVER };
        ui.painter().rect_filled(inner, 6.0, fill);
    }
    let y = rect.center().y;
    let (left, right) = (inner.left() + 10.0, inner.right() - 10.0);
    let icon = |icon, color| draw_icon(ui.painter(), pos2(left + 7.0, y), icon, 15.0, color);
    let text_left = left + 24.0;
    let name = match item {
        Item::More(count) => {
            icon(icons::CHEVRON_RIGHT, TEXT_DIM);
            let text = trf!("Ещё файлов: {}", "More files: {}", with_spaces(*count));
            let galley = line(ui, &text, theme::sans(12.5), BLUE, right - text_left);
            draw_line(ui.painter(), text_left, y, galley);
            text
        }
        Item::Name(_) | Item::Recent(_) => {
            let (path, marks): (&str, &[Range<usize>]) = match item {
                Item::Name(hit) => (&hit.path, &hit.marks),
                Item::Recent(path) => (path, &[]),
                _ => ("", &[]),
            };
            icon(icons::FILE, BLUE);
            let [(name, name_marks), (folder, folder_marks)] = split_path(path, marks);
            let mut job = one_line((right - text_left) * 0.6);
            marked(&name, &name_marks, theme::sans(13.5), TEXT_BRIGHT, &mut job);
            let galley = ui.painter().layout_job(job);
            let x = draw_line(ui.painter(), text_left, y, galley) + 12.0;
            let mut job = one_line(right - x);
            marked(
                &folder,
                &folder_marks,
                theme::sans(11.5),
                TEXT_DIM,
                &mut job,
            );
            let galley = ui.painter().layout_job(job);
            draw_line(ui.painter(), right - galley.size().x, y, galley);
            path.to_string()
        }
        Item::Text(hit) => {
            let name = hit.path.rsplit('/').next().unwrap_or(&hit.path);
            let mut job = one_line((right - text_left) * 0.42);
            marked(name, &[], theme::sans(12.0), TEXT_BRIGHT, &mut job);
            let number = format!("  {}", hit.line + 1);
            marked(&number, &[], theme::sans(11.5), TEXT_DIM, &mut job);
            let galley = ui.painter().layout_job(job);
            let place = right - galley.size().x;
            draw_line(ui.painter(), place, y, galley);
            let mut job = one_line(place - 16.0 - left);
            marked(&hit.snippet, &hit.marks, theme::mono(12.5), TEXT, &mut job);
            let galley = ui.painter().layout_job(job);
            draw_line(ui.painter(), left, y, galley);
            format!("{}:{}: {}", hit.path, hit.line + 1, hit.snippet)
        }
    };
    if selected {
        let stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.6));
        let kind = eframe::egui::StrokeKind::Inside;
        ui.painter().rect_stroke(inner, 6.0, stroke, kind);
    }
    response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, &name));
    response.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_shift_pressed_twice() {
        let change = |shift, ctrl| {
            Event::ModifiersChanged(Modifiers {
                shift,
                ctrl,
                ..Default::default()
            })
        };
        let tap = [change(true, false), change(false, false)];
        let letter = Event::Text("a".into());

        let mut keys = DoubleShift::default();
        assert!(!keys.pressed(&tap, 1.0));
        assert!(keys.pressed(&tap, 1.2));
        // The third one is the first again.
        assert!(!keys.pressed(&tap, 1.3));
        assert!(!keys.pressed(&tap, 2.5));
        // Capital letters.
        assert!(!keys.pressed(std::slice::from_ref(&letter), 2.6));
        assert!(!keys.pressed(&tap, 2.7));
        let capital = [tap[0].clone(), letter, tap[1].clone()];
        assert!(!keys.pressed(&capital, 2.8));
        // Held for long.
        assert!(!keys.pressed(&tap, 5.0));
        assert!(!keys.pressed(&tap[..1], 5.1));
        assert!(!keys.pressed(&tap[1..], 6.0));
        // Changing the keyboard's language.
        let both = [
            change(true, false),
            change(true, true),
            change(false, false),
        ];
        assert!(!keys.pressed(&tap, 7.0));
        assert!(!keys.pressed(&both, 7.1));
    }

    #[test]
    fn splits_marks_between_name_and_folder() {
        let [name, folder] = split_path("app/Main.kt", &[0..3, 4..6, 9..11]);
        assert_eq!(name, ("Main.kt".to_string(), vec![0..2, 5..7]));
        assert_eq!(folder.0, "app");
        assert_eq!(folder.1, [0..3; 1]);
        assert_eq!(split_path("a", &[])[1].0, "");
    }
}
