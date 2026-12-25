//! The "Logcat" tab: what applications on the device write to its log.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::Model;
use super::viewer::Tab;
use crate::backend::android::{DeviceState, same_device};
use crate::backend::logcat::{self, Event, Last, Session};
use crate::text::logcat::{self as text, About, Crash, Level, Line, Place, Query};
use crate::text::time;

/// Older messages are forgotten first.
const MAX_ENTRIES: usize = 50_000;
const MAX_CRASHES: usize = 50;
/// A single minified line can be megabytes long; laying it out would freeze the view.
const MAX_LINE_CHARS: usize = 4000;
/// How often a process without a name is asked about.
const MAX_ASKS: u8 = 3;
/// Width of the column with tags, in characters.
const TAG: usize = 20;
const KEY: &str = "logcat";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Off,
    Starting,
    On,
}

/// Whose messages are shown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Scope {
    /// Of the application of the project, or everybody's while it is not known.
    #[default]
    Own,
    All,
    /// Of an application picked from those that run.
    Of(String),
}

/// A message, with those written right after it at the same moment under the same tag: long
/// ones, such as traces, come in parts.
struct Entry {
    pid: u32,
    tid: u32,
    time: String,
    level: Level,
    tag: String,
    process: Option<Arc<str>>,
    lines: Vec<String>,
    shown: bool,
}

/// A line of the list.
pub struct Row {
    /// Number of the message since the beginning.
    entry: u64,
    pub level: Level,
    /// All of it, as it is shown and copied.
    pub text: String,
    /// Where the tag and the message begin, in bytes. The tag is empty in lines that go on.
    pub tag: usize,
    pub message: usize,
}

/// A crash with the number of its first message.
struct Found {
    entry: u64,
    crash: Crash,
}

/// Kept between sessions.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    level: Option<char>,
    all: bool,
}

#[derive(Default)]
pub struct Logcat {
    pub open: bool,
    pub state: State,
    /// Whether lines are coming. The device may be out of reach for a while.
    pub connected: bool,
    /// What adb has said about that.
    pub trouble: String,
    /// Name of the device being read.
    pub device: String,
    /// The user has stopped it, so it must not start on its own.
    paused: bool,
    serial: String,
    session: Option<Session>,
    last: Arc<Mutex<Last>>,
    /// Tells apart the readings started one after another.
    run: u64,

    /// The application of the project, and whether its name is exact.
    pub package: Option<(String, bool)>,
    entries: VecDeque<Entry>,
    /// Messages forgotten so far: the number of the first one kept.
    forgotten: u64,
    names: HashMap<u32, Arc<str>>,
    asked: HashMap<u32, u8>,

    pub scope: Scope,
    pub level: Level,
    /// As typed.
    pub query: String,
    pub parsed: Query,
    /// What `rows` are for.
    applied: String,
    pub rows: VecDeque<Row>,
    /// Rows dropped from the start since the list was made.
    pub dropped: usize,
    /// Length of the longest row, in characters.
    pub longest: usize,
    /// Grows when the list is made anew.
    pub generation: u64,

    crashes: VecDeque<Found>,
    /// Crashes up to this message have been seen.
    dismissed: u64,
}

fn clock(time: &str) -> &str {
    time.split_once(' ').map_or(time, |(_, clock)| clock)
}

fn cut(text: &mut String) {
    if let Some((at, _)) = text.char_indices().nth(MAX_LINE_CHARS) {
        text.truncate(at);
        text.push_str(" …");
    }
}

impl Row {
    fn new(number: u64, entry: &Entry, index: usize) -> Self {
        let line = &entry.lines[index];
        // Lines of a trace need no more than their text; others may be messages of their own.
        let continues = index > 0
            && (entry.tag == "AndroidRuntime"
                || line.starts_with([' ', '}', ']'])
                || line.starts_with("Caused by: "));
        let mut text = String::with_capacity(TAG + 24 + line.len());
        let mut tag = 0;
        if !continues {
            text.push_str(clock(&entry.time));
            text.push(' ');
            text.push(entry.level.letter());
            text.push(' ');
            tag = text.len();
            let length = entry.tag.chars().count();
            if length > TAG {
                text.extend(entry.tag.chars().take(TAG - 1));
                text.push('…');
            } else {
                text.push_str(&entry.tag);
            }
        }
        // `10:14:00.123 I ` and the tag
        let width = 15 + TAG + 2;
        let filled = text.chars().count();
        text.extend(std::iter::repeat_n(' ', width - filled));
        let message = text.len();
        text.push_str(line);
        Self {
            entry: number,
            level: entry.level,
            text,
            tag,
            message,
        }
    }

    pub fn is_head(&self) -> bool {
        self.tag > 0
    }
}

impl Logcat {
    fn entry(&self, number: u64) -> Option<&Entry> {
        self.entries
            .get(number.checked_sub(self.forgotten)? as usize)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether everybody's messages are shown, so that it has to be said whose each one is.
    pub fn shows_all(&self) -> bool {
        match &self.scope {
            Scope::Own => self.package.is_none(),
            Scope::All => true,
            Scope::Of(_) => false,
        }
    }

    fn is_wanted(&self, process: Option<&str>) -> bool {
        let (name, exact) = match (&self.scope, &self.package) {
            (Scope::Of(name), _) => (name, true),
            (Scope::Own, Some((name, exact))) => (name, *exact),
            _ => return true,
        };
        process.is_some_and(|process| text::belongs(process, name, exact))
    }

    fn matches(&self, entry: &Entry) -> bool {
        entry.level >= self.level
            && self.is_wanted(entry.process.as_deref())
            && self.parsed.matches(&entry.tag, &entry.lines)
    }

    pub fn tag_of(&self, row: usize) -> Option<&str> {
        Some(&self.entry(self.rows.get(row)?.entry)?.tag)
    }

    pub fn process_of(&self, row: usize) -> Option<&str> {
        self.entry(self.rows.get(row)?.entry)?.process.as_deref()
    }

    /// All lines of the message a row belongs to.
    pub fn message_of(&self, row: usize) -> Option<String> {
        let entry = self.entry(self.rows.get(row)?.entry)?;
        let head = format!("{} {}: ", entry.level.letter(), entry.tag);
        Some(head + &entry.lines.join("\n"))
    }

    /// Applications that run, by name, the one of the project aside.
    pub fn applications(&self) -> Vec<Arc<str>> {
        let names = self.names.values().filter(|name| {
            // Programs of the system have no dots in their names, or begin with a path.
            name.contains('.') && !name.contains(['/', ':', '@']) && !name.starts_with("android.")
        });
        let mut names: Vec<Arc<str>> = names.cloned().collect();
        names.sort();
        names.dedup();
        names
    }

    fn show_row(&mut self, index: usize, line: usize) {
        let number = self.forgotten + index as u64;
        let row = Row::new(number, &self.entries[index], line);
        self.longest = self.longest.max(row.text.chars().count());
        self.rows.push_back(row);
    }

    /// Makes the list anew.
    fn filter(&mut self) {
        self.rows.clear();
        self.dropped = 0;
        self.longest = 0;
        self.generation += 1;
        for index in 0..self.entries.len() {
            let shown = self.matches(&self.entries[index]);
            self.entries[index].shown = shown;
            if shown {
                for line in 0..self.entries[index].lines.len() {
                    self.show_row(index, line);
                }
            }
        }
    }

    /// Takes in what has been typed since.
    pub fn apply_query(&mut self) {
        if self.query != self.applied {
            self.applied = self.query.clone();
            self.parsed = Query::new(&self.query);
            self.filter();
        }
    }

    /// Learns the name of a process. Returns whether messages were waiting for it.
    fn name(&mut self, pid: u32, name: &str) -> bool {
        if self.names.get(&pid).is_some_and(|known| **known == *name) {
            return false;
        }
        let name: Arc<str> = name.into();
        self.names.insert(pid, name.clone());
        self.asked.remove(&pid);
        let mut found = false;
        // A number may be given out again, so those that have a name keep it.
        for entry in &mut self.entries {
            if entry.pid == pid && entry.process.is_none() {
                entry.process = Some(name.clone());
                found = true;
            }
        }
        found
    }

    fn follow_crash(&mut self, line: &Line, number: u64) {
        if let Some(last) = self.crashes.back_mut()
            && last.crash.takes(line)
        {
            return;
        }
        if let Some(crash) = Crash::begins(line) {
            self.crashes.push_back(Found {
                entry: number,
                crash,
            });
            if self.crashes.len() > MAX_CRASHES {
                self.crashes.pop_front();
            }
        }
    }

    /// Returns whether there are processes to ask about.
    fn receive(&mut self, lines: Vec<Line>) -> bool {
        let mut renamed = false;
        let mut ask = false;
        for mut line in lines {
            cut(&mut line.text);
            let about = text::about(&line);
            if let Some(About::Started { pid, name }) = &about {
                renamed |= self.name(*pid, name);
            }
            let same = self.entries.back().is_some_and(|last| {
                (last.pid, last.tid, last.level) == (line.pid, line.tid, line.level)
                    && last.time == line.time
                    && last.tag == line.tag
            });
            let next = self.forgotten + self.entries.len() as u64;
            self.follow_crash(&line, if same { next - 1 } else { next });
            // What the system says of an application is about that application.
            let subject = match about {
                Some(About::Started { name, .. } | About::Other { name }) => Some(name.into()),
                None => None,
            };
            if same {
                let index = self.entries.len() - 1;
                let last = &mut self.entries[index];
                last.lines.push(line.text);
                let (shown, count) = (last.shown, last.lines.len());
                if shown {
                    self.show_row(index, count - 1);
                } else if self.matches(&self.entries[index]) {
                    self.entries[index].shown = true;
                    for line in 0..count {
                        self.show_row(index, line);
                    }
                }
                continue;
            }
            let process = subject.or_else(|| self.names.get(&line.pid).cloned());
            if process.is_none() {
                let asks = self.asked.entry(line.pid).or_default();
                ask |= *asks < MAX_ASKS;
            }
            let mut entry = Entry {
                pid: line.pid,
                tid: line.tid,
                time: line.time,
                level: line.level,
                tag: line.tag,
                process,
                lines: vec![line.text],
                shown: false,
            };
            entry.shown = self.matches(&entry);
            let shown = entry.shown;
            self.entries.push_back(entry);
            if shown {
                self.show_row(self.entries.len() - 1, 0);
            }
        }
        if renamed {
            self.filter();
        }
        self.forget_old();
        ask
    }

    fn forget_old(&mut self) {
        let extra = self.entries.len().saturating_sub(MAX_ENTRIES);
        self.entries.drain(..extra);
        self.forgotten += extra as u64;
        let old = self.rows.iter();
        let old = old.take_while(|row| row.entry < self.forgotten).count();
        self.rows.drain(..old);
        self.dropped += old;
        while self
            .crashes
            .front()
            .is_some_and(|c| c.entry < self.forgotten)
        {
            self.crashes.pop_front();
        }
    }

    fn receive_processes(&mut self, list: Vec<(u32, String)>) {
        let mut renamed = false;
        for (pid, name) in &list {
            renamed |= self.name(*pid, name);
        }
        for (pid, asks) in &mut self.asked {
            if !self.names.contains_key(pid) {
                *asks = asks.saturating_add(1);
            }
        }
        if renamed {
            self.filter();
        }
    }

    pub fn clear(&mut self) {
        self.dismissed = self.forgotten + self.entries.len() as u64;
        self.forgotten = self.dismissed;
        self.entries.clear();
        self.crashes.clear();
        self.filter();
    }

    /// The last crash of the applications shown, unless it was put aside.
    pub fn crash(&self) -> Option<&Crash> {
        let found = self.crashes.iter().rev().find(|found| {
            let process = Some(found.crash.process.as_str());
            self.is_wanted(process.filter(|name| !name.is_empty()))
        })?;
        (found.entry >= self.dismissed).then_some(&found.crash)
    }

    pub fn dismiss_crash(&mut self) {
        self.dismissed = self.forgotten + self.entries.len() as u64;
    }

    /// Goes to the crash. Returns its row, for which the filters may have to be put aside.
    pub fn row_of_crash(&mut self) -> Option<usize> {
        let crash = self.crash()?;
        let found = self.crashes.iter().rev().find(|f| f.crash == *crash)?;
        let entry = found.entry;
        if !self.entry(entry)?.shown {
            self.query.clear();
            self.level = Level::Verbose;
            self.applied.clear();
            self.parsed = Query::default();
            self.filter();
        }
        self.rows.iter().position(|row| row.entry == entry)
    }
}

impl Model {
    pub(super) fn restore_logcat(&mut self) {
        let saved: Saved = self.setting(KEY).unwrap_or_default();
        let level = saved.level.and_then(Level::from_letter);
        self.logcat.level = level.unwrap_or_default();
        if saved.all {
            self.logcat.scope = Scope::All;
        }
    }

    fn save_logcat(&self) {
        let saved = Saved {
            level: Some(self.logcat.level.letter()),
            all: self.logcat.scope == Scope::All,
        };
        self.save_setting(KEY, saved);
    }

    pub fn set_log_level(&mut self, level: Level) {
        self.logcat.level = level;
        self.logcat.filter();
        self.save_logcat();
    }

    pub fn set_log_scope(&mut self, scope: Scope) {
        self.logcat.scope = scope;
        self.logcat.filter();
        self.save_logcat();
    }

    pub fn open_logcat(&mut self) {
        self.logcat.open = true;
        self.viewer.active = Tab::Logcat;
        self.logcat.paused = false;
        self.load_chat_files();
        self.find_package();
        self.follow_logcat();
    }

    pub fn close_logcat(&mut self) {
        self.logcat.open = false;
        self.end_logcat();
        self.viewer.leave(&Tab::Logcat);
    }

    pub fn stop_logcat(&mut self) {
        self.logcat.paused = true;
        self.end_logcat();
    }

    pub(super) fn end_logcat(&mut self) {
        let log = &mut self.logcat;
        log.state = State::Off;
        log.connected = false;
        log.session = None;
        log.run += 1;
    }

    /// Why there is nothing to read, or None if there is.
    pub fn logcat_blocked(&self) -> Option<&'static str> {
        self.screens_blocked()
    }

    pub fn resume_logcat(&mut self) {
        self.logcat.paused = false;
        self.follow_logcat();
    }

    /// Reads the device that is selected, once it is there.
    pub(super) fn follow_logcat(&mut self) {
        if !self.logcat.open || self.logcat.paused {
            return;
        }
        let device = self.devices.selected();
        let Some(device) = device.filter(|device| device.state == DeviceState::Online) else {
            return;
        };
        let (Some(serial), name) = (device.serial.clone(), device.name.clone()) else {
            return;
        };
        let log = &mut self.logcat;
        if log.state != State::Off && log.serial == serial {
            return;
        }
        if !log.serial.is_empty() && !same_device(&log.serial, &serial) {
            // Another device has another log, with numbers of its own.
            log.clear();
            log.names.clear();
            log.asked.clear();
            log.last = Default::default();
        }
        log.device = name;
        log.serial = serial.clone();
        log.state = State::Starting;
        log.connected = false;
        log.trouble.clear();
        log.session = None;
        log.run += 1;
        let run = log.run;
        let last = log.last.clone();
        let events = self.jobs.channel(move |model, event| {
            if model.logcat.run == run {
                model.log_event(event);
            }
        });
        let work = logcat::start(self.sdk_project(), serial, last, events);
        self.jobs.spawn(work, move |model, result| {
            // Otherwise it was stopped or started anew meanwhile.
            if model.logcat.run != run {
                return;
            }
            match result {
                Ok(session) => {
                    model.logcat.session = Some(session);
                    model.logcat.state = State::On;
                }
                Err(e) => {
                    model.end_logcat();
                    model.logcat.paused = true;
                    model.toasts.error("Logcat", e);
                }
            }
        });
    }

    fn log_event(&mut self, event: Event) {
        let log = &mut self.logcat;
        match event {
            Event::Lines(lines) => {
                log.connected = true;
                log.trouble.clear();
                if log.receive(lines)
                    && let Some(session) = &log.session
                {
                    session.list_processes();
                }
            }
            Event::Processes(list) => log.receive_processes(list),
            Event::Lost(trouble) => {
                log.connected = false;
                log.trouble = trouble;
            }
        }
    }

    #[cfg(test)]
    pub fn log_lines(&mut self, lines: Vec<Line>) {
        self.log_event(Event::Lines(lines));
    }

    /// Finds out what the application of the project is called.
    pub(super) fn find_package(&mut self) {
        let Some(project) = self.project.path().map(String::from) else {
            return;
        };
        if !self.logcat.open {
            return;
        }
        let config = self.build_config();
        let folder = project.clone();
        self.jobs.spawn_blocking(
            move || logcat::package(Path::new(&folder), &config),
            move |model, package| {
                if model.project.path() == Some(&project) && model.logcat.package != package {
                    model.logcat.package = package;
                    model.logcat.filter();
                }
            },
        );
    }

    /// Another project has another application.
    pub(super) fn reset_logcat(&mut self) {
        self.logcat.package = None;
        if matches!(self.logcat.scope, Scope::Of(_)) {
            self.logcat.scope = Scope::Own;
        }
        self.logcat.filter();
    }

    /// The file of the project a line of the log points at.
    pub fn log_file(&self, place: &Place) -> Option<&str> {
        text::file_of(place, &self.chats.files)
    }

    pub fn open_log_place(&mut self, place: &Place) {
        match self.log_file(place).map(String::from) {
            Some(path) => self.open_found(&path, Some((place.line - 1, 0..0))),
            None => {
                let text = trf!(
                    "Файла {} нет в проекте",
                    "File {} is not in the project",
                    place.file
                );
                self.toasts.warning(text);
            }
        }
    }

    /// Puts a part of the log into a chat, ready to be sent.
    pub fn ask_about_log(&mut self, request: &str, log: &str) {
        self.new_chat();
        let Tab::Chat(id) = self.viewer.active.clone() else {
            return;
        };
        let draft = &mut self.chats.runtime_mut(&id).draft;
        if !draft.trim().is_empty() {
            draft.push_str("\n\n");
        }
        // The fence must be longer than any in the text.
        let fence = if log.contains("```") { "````" } else { "```" };
        draft.push_str(&format!(
            "{request}\n\n{fence}\n{}\n{fence}\n",
            log.trim_end()
        ));
    }

    pub fn ask_about_crash(&mut self) {
        let Some(crash) = self.logcat.crash().cloned() else {
            return;
        };
        let request = match crash.hangs {
            true => tr!(
                "Приложение зависло (ANR). Найди причину в проекте и предложи исправление.",
                "The app has frozen (ANR). Find the cause in the project and suggest a fix."
            ),
            false => tr!(
                "Приложение упало. Найди причину в проекте и предложи исправление.",
                "The app has crashed. Find the cause in the project and suggest a fix."
            ),
        };
        self.ask_about_log(request, &crash.lines.join("\n"));
    }

    /// Asks where to and saves the lines that are listed.
    pub fn save_log(&mut self) {
        let rows = &self.logcat.rows;
        let mut text = String::new();
        for row in rows {
            text.push_str(&row.text);
            text.push('\n');
        }
        let date = time::iso(time::now_ms())[..10].replace('-', "");
        let dialog = rfd::AsyncFileDialog::new()
            .set_title(tr!("Сохранить лог", "Save the log"))
            .add_filter(tr!("Текст", "Text"), &["txt", "log"])
            .set_file_name(format!("logcat-{date}.txt"));
        let work = async move {
            let file = dialog.save_file().await?;
            Some((file.write(text.as_bytes()).await, file.path().to_path_buf()))
        };
        self.jobs.spawn(work, |model, result| match result {
            Some((Ok(()), path)) => {
                model
                    .toasts
                    .success(trf!("Лог сохранён: {}", "Log saved: {}", path.display()))
            }
            Some((Err(e), _)) => model
                .toasts
                .error(tr!("Сохранение лога", "Saving the log"), e),
            None => {}
        });
    }

    /// Names of the project's files, by which places in the code are recognized.
    pub fn file_names(&self) -> HashSet<String> {
        let names = self.chats.files.iter();
        let names = names.map(|path| path.rsplit('/').next().unwrap_or(path));
        let code = names.filter(|name| name.ends_with(".kt") || name.ends_with(".java"));
        code.map(String::from).collect()
    }
}
