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

const LEVELS: [(Level, &str, &str); 5] = [
    (Level::Verbose, "Verbose", "все сообщения"),
    (Level::Debug, "Debug", "отладочные и важнее"),
    (Level::Info, "Info", "обычные и важнее"),
    (Level::Warning, "Warning", "предупреждения и ошибки"),
    (Level::Error, "Error", "только ошибки"),
];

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
            let start = Button::icon(icons::PLAY, "Читать лог").color(GREEN);
            let hint = blocked.unwrap_or("Продолжить чтение");
            if start.enabled(blocked.is_none()).hint(ui, hint).clicked() {
                model.resume_logcat();
            }
        } else {
            let stop = Button::icon(icons::SQUARE, "Остановить чтение").color(RED);
            if stop.hint(ui, "Остановить чтение").clicked() {
                model.stop_logcat();
            }
        }
        self.scope(ui, model);
        self.level(ui, model);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let empty = model.logcat.is_empty();
            let clear = Button::icon(icons::TRASH_2, "Очистить лог").small();
            let hint = "Очистить список. На устройстве лог остаётся";
            if clear.enabled(!empty).hint(ui, hint).clicked() {
                model.logcat.clear();
            }
            let listed = !model.logcat.rows.is_empty();
            let save = Button::icon(icons::SAVE, "Сохранить лог").small();
            let hint = "Сохранить в файл то, что сейчас в списке";
            if save.enabled(listed).hint(ui, hint).clicked() {
                model.save_log();
            }
            let end = Button::icon(icons::ARROW_DOWN_TO_LINE, "Следить за логом").small();
            let hint = match self.at_end {
                true => "Новые сообщения прокручиваются сами. Чтобы остановить, прокрутите вверх",
                false => "К последним сообщениям",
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
            let reset = Button::icon(icons::X, "Очистить поиск").small();
            if reset.hint(ui, "Очистить поиск").clicked() {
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
            .hint_text("Поиск: слово, -лишнее, tag:Имя")
            .margin(vec2(7.0, 4.0))
            .desired_width(width - 20.0);
        let response = ui.add(search);
        response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "Поиск по логу"));
        if response.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            query.clear();
        }
        response.on_hover_text(
            "Слова ищутся в тексте и теге, нужны все сразу.\n\
             -слово — без него, \"два слова\" — рядом,\n\
             tag:Имя — только этот тег, -tag:Имя — кроме него.",
        );
    }

    fn scope(&mut self, ui: &mut Ui, model: &mut Model) {
        let package = model.logcat.package.as_ref().map(|(name, _)| name.clone());
        let title = match &model.logcat.scope {
            Scope::Own if package.is_some() => "Моё приложение",
            Scope::Own | Scope::All => "Все приложения",
            Scope::Of(name) => name,
        }
        .to_string();
        let button = Button::text(&title)
            .with_icon(icons::PACKAGE)
            .tail(icons::CHEVRON_DOWN)
            .max_text(170.0);
        let response = button.outlined().hint(ui, "Чьи сообщения показывать");
        Popup::menu(&response).show(|ui| {
            ui.set_width(300.0);
            let mut picked = None;
            let own = MenuRow {
                hint: package
                    .as_deref()
                    .unwrap_or("имя пока неизвестно: соберите проект один раз"),
                checked: model.logcat.scope == Scope::Own && package.is_some(),
                enabled: package.is_some(),
                ..MenuRow::new("Моё приложение")
            };
            if own.show(ui).clicked() {
                picked = Some(Scope::Own);
            }
            let all = MenuRow {
                hint: "и сама система; слева видно, чьё сообщение",
                checked: model.logcat.shows_all(),
                ..MenuRow::new("Все приложения")
            };
            if all.show(ui).clicked() {
                picked = Some(Scope::All);
            }
            let names = model.logcat.applications();
            if !names.is_empty() {
                ui.separator();
                menu_title(ui, "Запущены сейчас");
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
        let title = LEVELS
            .iter()
            .find(|(level, ..)| *level == current)
            .map_or("Error", |(_, title, _)| title);
        let button = Button::text(title)
            .dot(Some(color(current)))
            .tail(icons::CHEVRON_DOWN);
        let response = button.outlined().hint(ui, "Какие сообщения показывать");
        Popup::menu(&response).show(|ui| {
            ui.set_width(230.0);
            for (level, title, hint) in LEVELS {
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
                let hide = Button::icon(icons::X, "Скрыть сообщение о падении").small();
                if hide.hint(ui, "Скрыть до следующего падения").clicked()
                {
                    model.logcat.dismiss_crash();
                }
                let ask = Button::text("Спросить в чате").small().outlined();
                let ask = ask.with_icon(icons::MESSAGE_SQUARE);
                let hint = "Новый чат с этой ошибкой; отправите сами";
                if ask.hint(ui, hint).clicked() {
                    model.ask_about_crash();
                }
                if let Some(place) = &place {
                    let text = format!("{}:{}", place.file, place.line);
                    let open = Button::text(&text).small().outlined().max_text(170.0);
                    let hint = "Открыть это место в коде";
                    if open.with_icon(icons::FILE_TEXT).hint(ui, hint).clicked() {
                        model.open_log_place(place);
                    }
                }
                let show = Button::text("Показать").small().outlined();
                if show.hint(ui, "Показать в логе").clicked() {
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
            "" => "Приложение",
            name => name,
        };
        let what = if crash.hangs {
            "зависло"
        } else {
            "упало"
        };
        let time = crash
            .time
            .split_once(' ')
            .map_or("", |(_, time)| time.split('.').next().unwrap_or(time));
        let title = format!("{name} {what} в {time}");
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
                    let title = format!("Открыть {}:{}", place.file, place.line);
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
                    ..MenuRow::new("Спросить об этом в чате")
                };
                if ask.show(ui).clicked() {
                    if let Some(text) = log.message_of(row) {
                        *todo.borrow_mut() = action(move |model| {
                            model.ask_about_log("Объясни это сообщение из лога приложения.", &text);
                        });
                    }
                    ui.close();
                }
                let Some(tag) = log.tag_of(row).filter(|tag| !tag.is_empty()) else {
                    return;
                };
                for (title, icon, hide) in [
                    (format!("Только тег {tag}"), icons::LIST_FILTER, false),
                    (format!("Скрыть тег {tag}"), icons::BAN, true),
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
                name: "Лог",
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
            State::Off => (TEXT_DIM, format!("{} — чтение остановлено", log.device)),
            _ if log.connected => (GREEN, log.device.clone()),
            State::Starting => (YELLOW, format!("{} — подключение…", log.device)),
            State::On if log.trouble.is_empty() => {
                (YELLOW, format!("{} — жду сообщений…", log.device))
            }
            State::On => (
                YELLOW,
                format!("{} — нет связи: {}", log.device, log.trouble),
            ),
        };
        let y = rect.center().y;
        let count = format!("строк: {}", with_spaces(log.rows.len()));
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
            (_, true) => "По этому фильтру ничего нет.",
            (Scope::Own, _) => "Ваше приложение ещё ничего не написало. Запустите его через Run.",
            _ => "Это приложение ещё ничего не написало.",
        };
        let all = !log.shows_all();
        return empty_state(ui, text, |ui| {
            ui.add_space(10.0);
            if filtered
                && Button::text("Сбросить фильтр")
                    .outlined()
                    .show(ui)
                    .clicked()
            {
                model.logcat.query.clear();
                model.set_log_level(Level::Verbose);
            } else if !filtered
                && all
                && Button::text("Показать все приложения")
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
        (State::Off, Some(reason)) => format!("{reason}, и здесь появится его лог."),
        (State::Off, None) => "Чтение остановлено.".to_string(),
        _ => "Жду сообщений от устройства…".to_string(),
    };
    let stopped = log.state == State::Off && blocked.is_none();
    empty_state(ui, &text, |ui| {
        ui.add_space(10.0);
        if stopped {
            let start = Button::text("Читать лог").with_icon(icons::PLAY).primary();
            if start.show(ui).clicked() {
                model.resume_logcat();
            }
        } else {
            let text = "Уровень, приложение и слова для поиска выбираются сверху.";
            ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
        }
    });
}
