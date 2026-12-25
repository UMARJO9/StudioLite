//! The "Logcat" tab.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use eframe::egui::{
    Align, Color32, Id, Key, Layout, Popup, Rect, RichText, Role, ScrollArea, Sense, Stroke,
    TextEdit, TextFormat, Ui, WidgetInfo, pos2, text::LayoutJob, vec2,
};

use super::icons;
use super::lines::{Actions, LineView, Lines, Selection, Side};
use super::theme::{self, *};
use super::viewer::with_spaces;
use super::widgets::*;
use crate::model::Model;
use crate::model::logcat::{Logcat, Scope, State};
use crate::text::logcat::{Level, Place, place, tag_filter};

const BAR: f32 = 42.0;
const FOOT: f32 = 24.0;
const CRASH: f32 = 54.0;
const FONT: f32 = 12.0;
/// Width of the names of processes when everybody's messages are shown.
pub const PROCESS: f32 = 170.0;

fn levels() -> [(Level, &'static str, &'static str); 5] {
    [
        (
            Level::Verbose,
            "Verbose",
            tr!("все сообщения", "all messages"),
        ),
        (
            Level::Debug,
            "Debug",
            tr!("отладочные и важнее", "debug and above"),
        ),
        (
            Level::Info,
            "Info",
            tr!("обычные и важнее", "info and above"),
        ),
        (
            Level::Warning,
            "Warning",
            tr!("предупреждения и ошибки", "warnings and errors"),
        ),
        (Level::Error, "Error", tr!("только ошибки", "errors only")),
    ]
}

fn color(level: Level) -> Color32 {
    match level {
        Level::Verbose => TEXT_DIM,
        Level::Debug => BLUE,
        Level::Info => GREEN,
        Level::Warning => YELLOW,
        Level::Error | Level::Fatal => RED,
    }
}

/// The same tag always has the same colour, so that it is easy to follow.
fn tag_color(tag: &str) -> Color32 {
    let hash = tag
        .bytes()
        .fold(5381_u32, |hash, byte| hash.wrapping_mul(33) ^ byte as u32);
    let color = LANES[hash as usize % LANES.len()];
    // Red is for errors.
    if color == RED { TEXT } else { color }
}

#[derive(Default)]
pub struct LogcatView {
    selection: Selection,
    /// The list the selection is in.
    generation: u64,
    at_end: bool,
    /// Go to the end, or to a row, with the next picture.
    to_end: bool,
    to_row: Option<usize>,
    /// The files of the project, and the list they were taken from.
    names: HashSet<String>,
    names_of: Option<Arc<Vec<String>>>,
}

struct View<'a> {
    log: &'a Logcat,
    names: &'a HashSet<String>,
}

impl View<'_> {
    /// A place in the project's code named in a row.
    fn place(&self, row: usize) -> Option<Place> {
        let row = self.log.rows.get(row)?;
        let mut found = place(&row.text[row.message..])?;
        found.range = found.range.start + row.message..found.range.end + row.message;
        self.names.contains(&found.file).then_some(found)
    }

    fn link(&self, row: usize) -> Option<Range<usize>> {
        let found = self.place(row)?;
        let text = &self.log.rows[row].text;
        let start = text[..found.range.start].chars().count();
        // Names of files and numbers.
        Some(start..start + text[found.range].chars().count())
    }
}

impl Lines for View<'_> {
    fn count(&self) -> usize {
        self.log.rows.len()
    }

    fn text(&self, line: usize) -> &str {
        &self.log.rows[line].text
    }

    fn layout(&self, line: usize) -> LayoutJob {
        let row = &self.log.rows[line];
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        let format = |color| TextFormat::simple(theme::mono(FONT), color);
        let mut add = |range: Range<usize>, format: TextFormat| {
            if !range.is_empty() {
                job.append(&row.text[range], 0.0, format);
            }
        };
        if row.is_head() {
            // `10:14:00.123 I Tag`
            add(0..row.tag - 2, format(TEXT_DIM));
            add(row.tag - 2..row.tag, format(color(row.level)));
            let tag = &row.text[row.tag..row.message];
            add(row.tag..row.message, format(tag_color(tag.trim_end())));
        } else {
            add(0..row.message, format(TEXT_DIM));
        }
        let color = match row.level {
            Level::Verbose => TEXT_DIM,
            Level::Debug | Level::Info => TEXT,
            level => color(level),
        };
        let message = &row.text[row.message..];
        let marks = self.log.parsed.marks(message);
        let link = self.place(line);
        // Where the look changes.
        let mut cuts = vec![row.message, row.text.len()];
        for mark in &marks {
            cuts.extend([mark.start + row.message, mark.end + row.message]);
        }
        if let Some(link) = &link {
            cuts.extend([link.range.start, link.range.end]);
        }
        cuts.sort_unstable();
        cuts.dedup();
        for part in cuts.windows(2) {
            let mut look = format(color);
            let is_link = link
                .as_ref()
                .is_some_and(|link| link.range.contains(&part[0]));
            if is_link {
                look.color = BLUE;
                look.underline = Stroke::new(1.0, BLUE);
            }
            if marks
                .iter()
                .any(|mark| mark.contains(&(part[0] - row.message)))
            {
                look.background = MARK;
            }
            add(part[0]..part[1], look);
        }
        job
    }

    fn longest(&self) -> usize {
        self.log.longest
    }

    fn first(&self) -> usize {
        self.log.dropped
    }

    fn background(&self, line: usize) -> Option<Color32> {
        (self.log.rows[line].level >= Level::Error).then_some(BG_ERROR_LINE)
    }
}

impl LogcatView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        model.logcat.apply_query();
        model.load_chat_files();
        let files = &model.chats.files;
        if self
            .names_of
            .as_ref()
            .is_none_or(|known| !Arc::ptr_eq(known, files))
        {
            self.names_of = Some(files.clone());
            self.names = model.file_names();
        }

        let mut rest = ui.max_rect();
        let mut take = |height: f32| {
            let rect = rest.with_max_y(rest.top() + height);
            rest.min.y = rect.bottom();
            ui.painter()
                .hline(rect.x_range(), rect.bottom() - 0.5, (1.0, BORDER));
            rect
        };
        let bar = take(BAR);
        let crash = model.logcat.crash().is_some().then(|| take(CRASH));
        area(ui, "logcat-bar", bar.shrink2(vec2(10.0, 0.0)), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                self.bar(ui, model);
            });
        });
        if let Some(rect) = crash {
            area(ui, "logcat-crash", rect, |ui| self.crash(ui, model));
        }
        // The filters may have been changed just now.
        model.logcat.apply_query();
        if self.generation != model.logcat.generation {
            self.generation = model.logcat.generation;
            self.selection = Selection::default();
            self.to_end |= self.to_row.is_none() && self.at_end;
        }
        let foot = rest.with_min_y(rest.bottom() - FOOT);
        let list = rest.with_max_y(foot.top());
        area(ui, "logcat-list", list, |ui| self.list(ui, model));
        area(ui, "logcat-foot", foot, |ui| self.foot(ui, model));
    }

    fn bar(&mut self, ui: &mut Ui, model: &mut Model) {
        let blocked = model.logcat_blocked();
        if model.logcat.state == State::Off {
            let start = Button::icon(icons::PLAY, tr!("Читать лог", "Read the log")).color(GREEN);
            let hint = blocked.unwrap_or(tr!("Продолжить чтение", "Continue reading"));
            if start.enabled(blocked.is_none()).hint(ui, hint).clicked() {
                model.resume_logcat();
            }
        } else {
            let stop =
                Button::icon(icons::SQUARE, tr!("Остановить чтение", "Stop reading")).color(RED);
            if stop
                .hint(ui, tr!("Остановить чтение", "Stop reading"))
                .clicked()
            {
                model.stop_logcat();
            }
        }
        self.scope(ui, model);
        self.level(ui, model);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let empty = model.logcat.is_empty();
            let clear = Button::icon(icons::TRASH_2, tr!("Очистить лог", "Clear the log")).small();
            let hint = tr!(
                "Очистить список. На устройстве лог остаётся",
                "Clear the list. The log stays on the device"
            );
            if clear.enabled(!empty).hint(ui, hint).clicked() {
                model.logcat.clear();
            }
            let listed = !model.logcat.rows.is_empty();
            let save = Button::icon(icons::SAVE, tr!("Сохранить лог", "Save the log")).small();
            let hint = tr!(
                "Сохранить в файл то, что сейчас в списке",
                "Save what is in the list now to a file"
            );
            if save.enabled(listed).hint(ui, hint).clicked() {
                model.save_log();
            }
            let end = Button::icon(
                icons::ARROW_DOWN_TO_LINE,
                tr!("Следить за логом", "Follow the log"),
            )
            .small();
            let hint = match self.at_end {
                true => tr!(
                    "Новые сообщения прокручиваются сами. Чтобы остановить, прокрутите вверх",
                    "New messages scroll by themselves. To stop them, scroll up"
                ),
                false => tr!("К последним сообщениям", "To the latest messages"),
            };
            let following = self.at_end && listed;
            if end.on(following).hint(ui, hint).clicked() {
                self.to_end = true;
            }
            self.search(ui, &mut model.logcat.query);
        });
    }

    fn search(&self, ui: &mut Ui, query: &mut String) {
        if !query.is_empty() {
            let reset = Button::icon(icons::X, tr!("Очистить поиск", "Clear the search")).small();
            if reset
                .hint(ui, tr!("Очистить поиск", "Clear the search"))
                .clicked()
            {
                query.clear();
            }
        }
        let width = ui.available_width();
        if width < 60.0 {
            return;
        }
        let id = Id::unique("logcat-search");
        let search = TextEdit::singleline(query)
            .id(id)
            .hint_text(tr!(
                "Поиск: слово, -лишнее, tag:Имя",
                "Search: word, -exclude, tag:Name"
            ))
            .margin(vec2(7.0, 4.0))
            .desired_width(width - 20.0);
        let response = ui.add(search);
        response.widget_info(|| {
            WidgetInfo::labeled(
                Role::TextInput,
                true,
                tr!("Поиск по логу", "Search the log"),
            )
        });
        if response.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            query.clear();
        }
        response.on_hover_text(tr!(
            "Слова ищутся в тексте и теге, нужны все сразу.\n\
             -слово — без него, \"два слова\" — рядом,\n\
             tag:Имя — только этот тег, -tag:Имя — кроме него.",
            "Words are searched for in the text and the tag, all of them are \
                 needed.\n-word — without it, \"two words\" — side by side,\ntag:Name — \
                 only this tag, -tag:Name — all but it."
        ));
    }

    fn scope(&mut self, ui: &mut Ui, model: &mut Model) {
        let package = model.logcat.package.as_ref().map(|(name, _)| name.clone());
        let title = match &model.logcat.scope {
            Scope::Own if package.is_some() => tr!("Моё приложение", "My app"),
            Scope::Own | Scope::All => tr!("Все приложения", "All apps"),
            Scope::Of(name) => name,
        }
        .to_string();
        let button = Button::text(&title)
            .with_icon(icons::PACKAGE)
            .tail(icons::CHEVRON_DOWN)
            .max_text(170.0);
        let response = button.outlined().hint(
            ui,
            tr!("Чьи сообщения показывать", "Whose messages to show"),
        );
        Popup::menu(&response).show(|ui| {
            ui.set_width(300.0);
            let mut picked = None;
            let own = MenuRow {
                hint: package.as_deref().unwrap_or(tr!(
                    "имя пока неизвестно: соберите проект один раз",
                    "the name is not known yet: build the project once"
                )),
                checked: model.logcat.scope == Scope::Own && package.is_some(),
                enabled: package.is_some(),
                ..MenuRow::new(tr!("Моё приложение", "My app"))
            };
            if own.show(ui).clicked() {
                picked = Some(Scope::Own);
            }
            let all = MenuRow {
                hint: tr!(
                    "и сама система; слева видно, чьё сообщение",
                    "and the system itself; the left side shows whose message it is"
                ),
                checked: model.logcat.shows_all(),
                ..MenuRow::new(tr!("Все приложения", "All apps"))
            };
            if all.show(ui).clicked() {
                picked = Some(Scope::All);
            }
            let names = model.logcat.applications();
            if !names.is_empty() {
                ui.separator();
                menu_title(ui, tr!("Запущены сейчас", "Running now"));
                let height = (names.len() as f32 * 28.0).min(280.0);
                // Otherwise the menu cuts the list short, for it does not know its height.
                let scroll = ScrollArea::vertical()
                    .max_height(height)
                    .min_scrolled_height(height);
                scroll.show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for name in names {
                        let row = MenuRow {
                            checked: model.logcat.scope == Scope::Of(name.to_string()),
                            ..MenuRow::new(&name)
                        };
                        if row.show(ui).clicked() {
                            picked = Some(Scope::Of(name.to_string()));
                        }
                    }
                });
            }
            if let Some(scope) = picked {
                model.set_log_scope(scope);
                self.to_end = true;
                ui.close();
            }
        });
    }

    fn level(&mut self, ui: &mut Ui, model: &mut Model) {
        let current = model.logcat.level;
        let title = levels()
            .iter()
            .find(|(level, ..)| *level == current)
            .map_or("Error", |(_, title, _)| title);
        let button = Button::text(title)
            .dot(Some(color(current)))
            .tail(icons::CHEVRON_DOWN);
        let response = button.outlined().hint(
            ui,
            tr!("Какие сообщения показывать", "Which messages to show"),
        );
        Popup::menu(&response).show(|ui| {
            ui.set_width(230.0);
            for (level, title, hint) in levels() {
                let row = MenuRow {
                    hint,
                    checked: level == current,
                    ..MenuRow::new(title)
                };
                if row.show(ui).clicked() {
                    model.set_log_level(level);
                    self.to_end = true;
                    ui.close();
                }
            }
        });
    }

    fn crash(&mut self, ui: &mut Ui, model: &mut Model) {
        let Some(crash) = model.logcat.crash().cloned() else {
            return;
        };
        let rect = ui.max_rect();
        ui.painter()
            .rect_filled(rect.with_max_y(rect.bottom() - 1.0), 0.0, BG_ERROR_LINE);
        let place = crash.place(&model.chats.files).map(|(place, _)| place);
        let icon = pos2(rect.left() + 20.0, rect.center().y);
        draw_icon(ui.painter(), icon, icons::CIRCLE_X, 17.0, RED);
        let buttons = rect.shrink2(vec2(10.0, 0.0));
        let mut left_over = rect.right();
        area(ui, "logcat-crash-buttons", buttons, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let hide = Button::icon(
                    icons::X,
                    tr!("Скрыть сообщение о падении", "Hide the crash message"),
                )
                .small();
                if hide
                    .hint(
                        ui,
                        tr!("Скрыть до следующего падения", "Hide until the next crash"),
                    )
                    .clicked()
                {
                    model.logcat.dismiss_crash();
                }
                let ask = Button::text(tr!("Спросить в чате", "Ask in the chat"))
                    .small()
                    .outlined();
                let ask = ask.with_icon(icons::MESSAGE_SQUARE);
                let hint = tr!(
                    "Новый чат с этой ошибкой; отправите сами",
                    "A new chat with this error; you send it yourself"
                );
                if ask.hint(ui, hint).clicked() {
                    model.ask_about_crash();
                }
                if let Some(place) = &place {
                    let text = format!("{}:{}", place.file, place.line);
                    let open = Button::text(&text).small().outlined().max_text(170.0);
                    let hint = tr!("Открыть это место в коде", "Open this place in the code");
                    if open.with_icon(icons::FILE_TEXT).hint(ui, hint).clicked() {
                        model.open_log_place(place);
                    }
                }
                let show = Button::text(tr!("Показать", "Show")).small().outlined();
                if show
                    .hint(ui, tr!("Показать в логе", "Show in the log"))
                    .clicked()
                {
                    self.to_row = model.logcat.row_of_crash();
                }
                left_over = ui.cursor().right();
            });
        });
        let left = rect.left() + 38.0;
        let width = left_over - left - 8.0;
        if width < 40.0 {
            return;
        }
        let name = match crash.process.as_str() {
            "" => tr!("Приложение", "The app"),
            name => name,
        };
        let what = if crash.hangs {
            tr!("зависло", "froze")
        } else {
            tr!("упало", "crashed")
        };
        let time = crash
            .time
            .split_once(' ')
            .map_or("", |(_, time)| time.split('.').next().unwrap_or(time));
        let title = trf!("{name} {what} в {time}", "{name} {what} at {time}");
        let response = ui.interact(rect, Id::unique("logcat-crash-text"), Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Alert, true, &title));
        let title = line(ui, &title, theme::bold(13.0), TEXT_BRIGHT, width);
        draw_line(ui.painter(), left, rect.top() + 18.0, title);
        let cause = line(ui, crash.cause(), theme::mono(11.5), RED, width);
        draw_line(ui.painter(), left, rect.top() + 37.0, cause);
    }

    fn list(&mut self, ui: &mut Ui, model: &mut Model) {
        if model.logcat.rows.is_empty() {
            self.at_end = true;
            return nothing(ui, model);
        }
        let todo: RefCell<Action> = RefCell::new(None);
        let mut add_to_query = None;
        {
            let log = &model.logcat;
            let view = View {
                log,
                names: &self.names,
            };
            let added = RefCell::new(None);
            let link = |row: usize| view.link(row);
            let follow = |row: usize| {
                if let Some(place) = view.place(row) {
                    *todo.borrow_mut() = action(move |model| model.open_log_place(&place));
                }
            };
            let menu = |ui: &mut Ui, row: usize| {
                if let Some(place) = view.place(row) {
                    let title = trf!("Открыть {}:{}", "Open {}:{}", place.file, place.line);
                    let open = MenuRow {
                        icon: Some(icons::FILE_TEXT),
                        ..MenuRow::new(&title)
                    };
                    if open.show(ui).clicked() {
                        *todo.borrow_mut() = action(move |model| model.open_log_place(&place));
                        ui.close();
                    }
                }
                let ask = MenuRow {
                    icon: Some(icons::MESSAGE_SQUARE),
                    ..MenuRow::new(tr!("Спросить об этом в чате", "Ask about this in the chat"))
                };
                if ask.show(ui).clicked() {
                    if let Some(text) = log.message_of(row) {
                        *todo.borrow_mut() = action(move |model| {
                            model.ask_about_log(
                                tr!(
                                    "Объясни это сообщение из лога приложения.",
                                    "Explain this message from the app's log."
                                ),
                                &text,
                            );
                        });
                    }
                    ui.close();
                }
                let Some(tag) = log.tag_of(row).filter(|tag| !tag.is_empty()) else {
                    return;
                };
                for (title, icon, hide) in [
                    (
                        trf!("Только тег {tag}", "Only tag {tag}"),
                        icons::LIST_FILTER,
                        false,
                    ),
                    (trf!("Скрыть тег {tag}", "Hide tag {tag}"), icons::BAN, true),
                ] {
                    let row = MenuRow {
                        icon: Some(icon),
                        ..MenuRow::new(&title)
                    };
                    if row.show(ui).clicked() {
                        *added.borrow_mut() = Some(tag_filter(tag, hide));
                        ui.close();
                    }
                }
            };
            let side = |ui: &mut Ui, row: usize, rect: Rect, _: bool| {
                if let Some(color) = view.background(row) {
                    ui.painter().rect_filled(rect, 0.0, color);
                }
                let name = log.process_of(row).filter(|_| log.rows[row].is_head());
                if let Some(name) = name {
                    let width = rect.width() - 16.0;
                    let name = line(ui, name, theme::sans(11.0), TEXT_DIM, width);
                    draw_line(ui.painter(), rect.left() + 10.0, rect.center().y, name);
                }
            };
            let lines = LineView {
                id: Id::unique("logcat"),
                name: tr!("Лог", "Log"),
                row_height: 18.0,
                font_size: FONT,
                numbers: false,
                follow: true,
                scroll_to_end: std::mem::take(&mut self.to_end),
                scroll_to: self.to_row.take().map(|row| (row, 0)),
                side: log.shows_all().then_some(Side {
                    width: PROCESS,
                    draw: &side,
                }),
                actions: Some(Actions {
                    link: &link,
                    follow: &follow,
                    menu: &menu,
                }),
            };
            self.at_end = lines.show(ui, &view, &mut self.selection);
            if let Some(filter) = added.take() {
                add_to_query = Some(filter);
            }
        }
        if let Some(filter) = add_to_query {
            let query = &mut model.logcat.query;
            if !query.is_empty() && !query.ends_with(' ') {
                query.push(' ');
            }
            query.push_str(&filter);
            self.to_end = true;
        }
        if let Some(todo) = todo.take() {
            todo(model);
        }
    }

    fn foot(&self, ui: &mut Ui, model: &Model) {
        let log = &model.logcat;
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, BG_PANEL);
        let (color, text) = match log.state {
            State::Off if log.device.is_empty() => (TEXT_DIM, String::new()),
            State::Off => (
                TEXT_DIM,
                trf!(
                    "{} — чтение остановлено",
                    "{} — reading is stopped",
                    log.device
                ),
            ),
            _ if log.connected => (GREEN, log.device.clone()),
            State::Starting => (
                YELLOW,
                trf!("{} — подключение…", "{} — connecting…", log.device),
            ),
            State::On if log.trouble.is_empty() => (
                YELLOW,
                trf!(
                    "{} — жду сообщений…",
                    "{} — waiting for messages…",
                    log.device
                ),
            ),
            State::On => (
                YELLOW,
                trf!(
                    "{} — нет связи: {}",
                    "{} — no connection: {}",
                    log.device,
                    log.trouble
                ),
            ),
        };
        let y = rect.center().y;
        let count = trf!("строк: {}", "lines: {}", with_spaces(log.rows.len()));
        let count = line(ui, &count, theme::sans(11.0), TEXT_DIM, 140.0);
        let right = rect.right() - 10.0 - count.size().x;
        draw_line(ui.painter(), right, y, count);
        if !text.is_empty() {
            let dot = pos2(rect.left() + 14.0, y);
            ui.painter().circle_filled(dot, 3.0, color);
            let width = right - rect.left() - 36.0;
            let text = line(ui, &text, theme::sans(11.0), TEXT_DIM, width);
            draw_line(ui.painter(), rect.left() + 24.0, y, text);
        }
    }
}

/// Why there are no lines, with a way out.
fn nothing(ui: &mut Ui, model: &mut Model) {
    let log = &model.logcat;
    if !log.is_empty() {
        let filtered = !log.query.trim().is_empty() || log.level > Level::Verbose;
        let text = match (&log.scope, filtered) {
            (_, true) => tr!(
                "По этому фильтру ничего нет.",
                "Nothing matches this filter."
            ),
            (Scope::Own, _) => tr!(
                "Ваше приложение ещё ничего не написало. Запустите его через Run.",
                "Your app has not written anything yet. Start it with Run."
            ),
            _ => tr!(
                "Это приложение ещё ничего не написало.",
                "This app has not written anything yet."
            ),
        };
        let all = !log.shows_all();
        return empty_state(ui, text, |ui| {
            ui.add_space(10.0);
            if filtered
                && Button::text(tr!("Сбросить фильтр", "Reset the filter"))
                    .outlined()
                    .show(ui)
                    .clicked()
            {
                model.logcat.query.clear();
                model.set_log_level(Level::Verbose);
            } else if !filtered
                && all
                && Button::text(tr!("Показать все приложения", "Show all apps"))
                    .outlined()
                    .show(ui)
                    .clicked()
            {
                model.set_log_scope(Scope::All);
            }
        });
    }
    let blocked = model.logcat_blocked();
    let text = match (log.state, blocked) {
        (State::Off, Some(reason)) => trf!(
            "{reason}, и здесь появится его лог.",
            "{reason}, and its log will appear here."
        ),
        (State::Off, None) => tr!("Чтение остановлено.", "Reading is stopped.").to_string(),
        _ => tr!(
            "Жду сообщений от устройства…",
            "Waiting for messages from the device…"
        )
        .to_string(),
    };
    let stopped = log.state == State::Off && blocked.is_none();
    empty_state(ui, &text, |ui| {
        ui.add_space(10.0);
        if stopped {
            let start = Button::text(tr!("Читать лог", "Read the log"))
                .with_icon(icons::PLAY)
                .primary();
            if start.show(ui).clicked() {
                model.resume_logcat();
            }
        } else {
            let text = tr!(
                "Уровень, приложение и слова для поиска выбираются сверху.",
                "The level, the app and the words to search for are chosen at the top."
            );
            ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
        }
    });
}
