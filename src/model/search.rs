//! Search over the whole project: files by name and text inside them.

use std::path::{MAIN_SEPARATOR_STR, Path};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::Model;
use crate::backend::fs::FileEntry;
use crate::backend::search;
use crate::text::search::{self as find, NameHit, TextHit};

const MAX_NAMES: usize = 200;
const MAX_RECENT: usize = 30;
/// Reading all files begins only after a pause in typing.
const PAUSE: Duration = Duration::from_millis(140);
/// One letter is in every file.
const MIN_TEXT: usize = 2;

#[derive(Default)]
pub struct Search {
    pub open: bool,
    pub query: String,
    pub names: Vec<NameHit>,
    /// All of them, also those not in `names`.
    pub names_count: usize,
    pub texts: Vec<TextHit>,
    /// There are more lines than are shown.
    pub cut: bool,
    pub busy: bool,
    /// Files opened lately, the last first, relative to the project.
    pub recent: Vec<String>,
    /// What the results are for.
    asked: String,
    files: Arc<Vec<String>>,
    /// Grows with every search; those before stop.
    current: Arc<AtomicU64>,
}

impl Search {
    pub(super) fn reset(&mut self) {
        self.current.fetch_add(1, Ordering::Relaxed);
        *self = Self {
            current: self.current.clone(),
            ..Default::default()
        };
    }

    /// The query for text is long enough.
    pub fn looks_inside(&self) -> bool {
        self.query.trim().chars().count() >= MIN_TEXT
    }
}

impl Model {
    pub fn open_search(&mut self) {
        if self.project.info.is_some() {
            self.search.open = true;
            // Files may have changed since the last time.
            self.search.asked.clear();
        }
    }

    pub fn close_search(&mut self) {
        self.search.open = false;
        self.search.busy = false;
        self.search.current.fetch_add(1, Ordering::Relaxed);
    }

    /// Starts over if the query or the list of files has changed.
    pub fn update_search(&mut self) {
        self.load_chat_files();
        let query = self.search.query.trim().to_string();
        let files = self.chats.files.clone();
        if query == self.search.asked && Arc::ptr_eq(&files, &self.search.files) {
            return;
        }
        let number = self.search.current.fetch_add(1, Ordering::Relaxed) + 1;
        self.search.asked = query.clone();
        self.search.files = files.clone();
        let Some(root) = self.project.path().map(String::from) else {
            return;
        };
        if query.is_empty() {
            self.search.names.clear();
            self.search.names_count = 0;
            self.search.texts.clear();
            self.search.busy = false;
            return;
        }
        let looks_inside = self.search.looks_inside();
        self.search.busy = looks_inside;
        if !looks_inside {
            self.search.texts.clear();
        }
        let current = self.search.current.clone();
        let is_current = move || current.load(Ordering::Relaxed) == number;

        let (by_name, all, folder) = (query.clone(), files.clone(), root.clone());
        self.jobs.spawn_blocking(
            move || {
                let (name, _) = find::split_line(&by_name);
                let (mut hits, count) = find::names(&all, name, MAX_NAMES);
                // Git also names files that have just been deleted.
                let before = hits.len();
                hits.retain(|hit| Path::new(&folder).join(&hit.path).is_file());
                let gone = before - hits.len();
                (hits, count - gone)
            },
            {
                let is_current = is_current.clone();
                move |model, (hits, count)| {
                    if is_current() {
                        model.search.names = hits;
                        model.search.names_count = count;
                    }
                }
            },
        );
        if !looks_inside {
            return;
        }
        // The former results stay until there are new ones, or the list would blink.
        let receive = {
            let is_current = is_current.clone();
            move |model: &mut Model, part: search::Part| {
                if !is_current() {
                    return;
                }
                if part.first {
                    model.search.texts.clear();
                }
                model.search.texts.extend(part.hits);
                model.search.cut = part.cut;
                model.search.busy = !part.last;
            }
        };
        let parts = self.jobs.channel(receive);
        let work = async move {
            tokio::time::sleep(PAUSE).await;
            if is_current() {
                let run =
                    move || search::run(Path::new(&root), &files, &query, &is_current, &parts);
                let _ = tokio::task::spawn_blocking(run).await;
            }
        };
        self.jobs.spawn(work, |_, ()| {});
    }

    /// Opens a file by its path in the project, at `place` (characters of a line) if given.
    pub fn open_found(&mut self, path: &str, place: Option<(usize, std::ops::Range<usize>)>) {
        let Some(root) = self.project.path() else {
            return;
        };
        let full = Path::new(root).join(path.replace('/', MAIN_SEPARATOR_STR));
        let entry = FileEntry {
            name: path.rsplit('/').next().unwrap_or(path).into(),
            path: full.to_string_lossy().into_owned(),
            is_dir: false,
        };
        self.open_file(&entry, true);
        if let Some((line, range)) = place {
            self.reveal_in_file(&entry.path, line, range);
        }
        self.close_search();
    }

    pub(super) fn remember_file(&mut self, path: &str) {
        let Some(root) = self.project.path() else {
            return;
        };
        let Ok(relative) = Path::new(path).strip_prefix(root) else {
            return;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        self.search.recent.retain(|known| *known != relative);
        self.search.recent.insert(0, relative);
        self.search.recent.truncate(MAX_RECENT);
    }
}
