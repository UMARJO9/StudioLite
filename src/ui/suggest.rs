//! Suggestions while a message is written: files after `@`, commands after `/`.

use std::sync::Arc;

use eframe::egui::{
    Frame, Id, Key, Modifiers, Popup, PopupCloseBehavior, Rect, RectAlign, Response, Role,
    ScrollArea, Sense, Ui, WidgetInfo,
    text::{CCursor, CCursorRange},
    vec2,
};

use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::text::completion::{self, Kind, Query};

const MAX_FOUND: usize = 30;
const ROW: f32 = 24.0;

#[derive(Default)]
pub struct Suggest {
    query: Option<Query>,
    /// The words after `@` or `/`, with explanations.
    found: Vec<(String, String)>,
    /// What `found` was made from.
    files: Arc<Vec<String>>,
    commands: usize,
    selected: usize,
    /// The selection moved by the keyboard: bring it into view.
    moved: bool,
    /// Closed with Escape; stays so until another word is started.
    dismissed: Option<usize>,
}

impl Suggest {
    /// Looks at the text before the box is drawn and takes the keys meant for the list.
    /// Returns whether the text was changed.
    pub fn update(&mut self, ui: &mut Ui, model: &mut Model, id: &str, input: Id) -> bool {
        let focused = ui.memory(|memory| memory.has_focus(input));
        let state = eframe::egui::TextEdit::load_state(ui.ctx(), input);
        let cursor = state.and_then(|state| state.cursor.char_range());
        let cursor = cursor.filter(|range| range.is_empty() && focused);
        let draft = model.chats.runtime(id).map_or("", |rt| &rt.draft);
        let query =
            cursor.and_then(|range| completion::query_at(draft, range.primary.index.into()));
        if query.as_ref().map(|query| query.start) != self.dismissed {
            self.dismissed = None;
        }
        let Some(query) = query.filter(|_| self.dismissed.is_none()) else {
            self.found.clear();
            self.query = None;
            return false;
        };
        self.find(model, query);
        if self.found.is_empty() {
            return false;
        }

        let key = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let last = self.found.len() - 1;
        if key(Key::ArrowDown) {
            self.selected = if self.selected == last {
                0
            } else {
                self.selected + 1
            };
            self.moved = true;
        }
        if key(Key::ArrowUp) {
            self.selected = self.selected.checked_sub(1).unwrap_or(last);
            self.moved = true;
        }
        if key(Key::Escape) {
            self.dismissed = self.query.take().map(|query| query.start);
            self.found.clear();
            return false;
        }
        // Enter on a command written in full sends it.
        let complete = self.query.as_ref().is_some_and(|query| {
            query.kind == Kind::Command && self.found[self.selected].0 == query.text
        });
        if key(Key::Tab) || (!complete && key(Key::Enter)) {
            self.accept(ui, model, id, input, self.selected);
            return true;
        }
        false
    }

    fn find(&mut self, model: &mut Model, query: Query) {
        if query.kind == Kind::File {
            model.load_chat_files();
        }
        let chats = &model.chats;
        if self.query.as_ref() == Some(&query)
            && Arc::ptr_eq(&self.files, &chats.files)
            && self.commands == chats.commands.len()
        {
            return;
        }
        self.files = chats.files.clone();
        self.commands = chats.commands.len();
        self.found = match query.kind {
            Kind::File => {
                let names = self.files.iter().map(String::as_str);
                let best = completion::best(names, &query.text, MAX_FOUND);
                let file = |i: usize| (self.files[i].clone(), String::new());
                best.into_iter().map(file).collect()
            }
            Kind::Command => {
                let names = chats.commands.iter().map(|command| command.name.as_str());
                let best = completion::best(names, &query.text, usize::MAX);
                let commands = best.into_iter().map(|i| &chats.commands[i]);
                commands.map(|c| (c.name.clone(), c.hint.clone())).collect()
            }
        };
        self.query = Some(query);
        self.selected = 0;
        self.moved = true;
    }

    fn accept(&mut self, ui: &Ui, model: &mut Model, id: &str, input: Id, index: usize) {
        let mut state = eframe::egui::TextEdit::load_state(ui.ctx(), input).unwrap_or_default();
        let cursor = state.cursor.char_range();
        let (Some(query), Some(cursor)) = (self.query.take(), cursor) else {
            return;
        };
        let draft = &mut model.chats.runtime_mut(id).draft;
        let choice = &self.found[index].0;
        let (text, position) =
            completion::insert(draft, cursor.primary.index.into(), &query, choice);
        *draft = text;
        let position = CCursorRange::one(CCursor::new(position));
        state.cursor.set_char_range(Some(position));
        state.store(ui.ctx(), input);
        self.found.clear();
    }

    pub fn is_open(&self) -> bool {
        !self.found.is_empty()
    }

    /// Draws the list above the box.
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model, id: &str, input: &Response, over: Rect) {
        if self.found.is_empty() {
            return;
        }
        let mut clicked = None;
        let moved = std::mem::take(&mut self.moved);
        let width = over.width().min(560.0);
        Popup::from_response(input)
            .id(Id::unique(("suggest", id)))
            .anchor(over)
            .open(true)
            .align(RectAlign::TOP_START)
            .gap(6.0)
            .close_behavior(PopupCloseBehavior::IgnoreClicks)
            .show(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 0.0;
                Frame::new().show(ui, |ui| {
                    let list = ScrollArea::vertical().max_height(ROW * 9.0);
                    list.show(ui, |ui| {
                        for (index, (name, hint)) in self.found.iter().enumerate() {
                            let selected = index == self.selected;
                            let response = row(ui, name, hint, selected);
                            if selected && moved {
                                response.scroll_to_me(None);
                            }
                            if response.clicked() {
                                clicked = Some(index);
                            }
                        }
                    });
                });
            });
        if let Some(index) = clicked {
            self.accept(ui, model, id, input.id, index);
            ui.memory_mut(|memory| memory.request_focus(input.id));
        }
    }
}

/// The name of a file or a command and, dimmer, its folder or what it does.
fn row(ui: &mut Ui, name: &str, hint: &str, selected: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, selected, name));
    if selected || response.hovered() {
        let fill = if selected { BG_ACTIVE } else { BG_HOVER };
        ui.painter().rect_filled(rect, 4.0, fill);
    }
    let is_file = hint.is_empty() && name.contains('/');
    let (title, detail) = match name.rsplit_once('/') {
        Some((folder, file)) if is_file => (file, folder),
        _ => (name, hint),
    };
    let (left, y) = (rect.left() + 8.0, rect.center().y);
    let space = rect.width() - 16.0;
    let title = line(ui, title, theme::sans(TEXT_SIZE), TEXT_BRIGHT, space);
    let end = draw_line(ui.painter(), left, y, title) + 10.0;
    let room = rect.right() - 8.0 - end;
    if room > 20.0 {
        let detail = line(ui, detail, theme::sans(11.5), TEXT_DIM, room);
        draw_line(ui.painter(), end, y, detail);
    }
    response
}
