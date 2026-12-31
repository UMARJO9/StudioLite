//! Tabs in the middle of the window: the build output, files and chats.

use std::ops::Range;
use std::sync::Arc;

use super::Model;
use crate::backend::error::AppResult;
use crate::backend::fs::{self, FileContent, FileEntry};
use crate::backend::git;
use crate::text::git_blame::Blame;
use crate::text::highlight::Document;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Tab {
    /// Nothing is open.
    #[default]
    None,
    Build,
    /// Unit tests and what has come of them.
    Tests,
    /// The network inspector.
    Network,
    /// The log of the device.
    Logcat,
    /// The screens of the application being measured.
    Screens,
    /// How the application performs.
    Performance,
    /// The screen of the device, live.
    Mirror,
    /// The graph of commits.
    History,
    /// By path.
    File(String),
    /// By chat id.
    Chat(String),
}

/// What is known about the authors of a file's lines.
#[derive(Default)]
pub enum Authors {
    #[default]
    Unknown,
    Known(Blame),
    /// Git cannot tell, and why.
    Missing(String),
}

pub struct FileTab {
    pub path: String,
    pub name: String,
    /// A preview tab is reused by the next single click; double click or pinning keeps it.
    pub preview: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub document: Arc<Document>,
    pub binary: bool,
    pub truncated: bool,
    pub size: u64,
    pub authors: Authors,
    /// Git has to be asked about the authors, again or for the first time.
    ask_authors: bool,
    asking: bool,
    /// Brought back from the last session and not read until it is looked at.
    unread: bool,
    /// Where to go once the file is there: a line and characters in it.
    reveal: Option<(usize, Range<usize>)>,
}

impl FileTab {
    pub(super) fn new(path: &str, name: &str, preview: bool) -> Self {
        Self {
            path: path.into(),
            name: name.into(),
            preview,
            loading: true,
            error: None,
            document: Default::default(),
            binary: false,
            truncated: false,
            size: 0,
            authors: Authors::Unknown,
            ask_authors: true,
            asking: false,
            unread: false,
            reveal: None,
        }
    }
}

#[derive(Default)]
pub struct Viewer {
    pub files: Vec<FileTab>,
    pub active: Tab,
    /// All the tabs as the user has arranged them. Those just opened are not here yet.
    order: Vec<Tab>,
    /// The build output appears when a task starts and can be closed like any other tab.
    pub build_open: bool,
    /// Who wrote each line is not shown.
    pub(super) hide_authors: bool,
}

/// Removes `list[index]` and returns what is now next to the gap.
fn remove_and_neighbour<T>(list: &mut Vec<T>, index: usize) -> Option<&T> {
    list.remove(index);
    list.get(index).or(list.last())
}

impl Viewer {
    fn file_mut(&mut self, path: &str) -> Option<&mut FileTab> {
        self.files.iter_mut().find(|tab| tab.path == path)
    }

    pub fn active_file(&self) -> Option<&FileTab> {
        match &self.active {
            Tab::File(path) => self.files.iter().find(|tab| tab.path == *path),
            _ => None,
        }
    }

    /// The place to show in the file on screen, only once.
    pub fn take_reveal(&mut self) -> Option<(usize, Range<usize>)> {
        let Tab::File(path) = self.active.clone() else {
            return None;
        };
        let tab = self.file_mut(&path).filter(|tab| !tab.loading)?;
        let count = tab.document.lines.len();
        let (line, range) = tab.reveal.take().filter(|(line, _)| *line < count)?;
        if range.is_empty() {
            // Only the line is known: all of it is shown.
            let text = tab.document.pieces(line).into_iter();
            return Some((line, 0..text.map(|(text, _)| text.chars().count()).sum()));
        }
        Some((line, range))
    }

    /// Adds a tab whose file will be read when it is selected.
    pub(super) fn add_unread(&mut self, mut tab: FileTab) {
        if self.file_mut(&tab.path).is_some() {
            return;
        }
        // There is only one preview.
        tab.preview &= !self.files.iter().any(|other| other.preview);
        tab.unread = true;
        self.files.push(tab);
    }

    pub(super) fn is_preview(&self, path: &str) -> bool {
        let mut files = self.files.iter();
        files.any(|tab| tab.path == path && tab.preview)
    }

    pub(super) fn arrange_first(&mut self, mut tabs: Vec<Tab>) {
        self.order.retain(|tab| !tabs.contains(tab));
        tabs.append(&mut self.order);
        self.order = tabs;
    }

    pub fn pin(&mut self, path: &str) {
        if let Some(tab) = self.file_mut(path) {
            tab.preview = false;
        }
    }

    pub fn close_file(&mut self, path: &str) {
        let Some(index) = self.files.iter().position(|tab| tab.path == path) else {
            return;
        };
        self.files.remove(index);
        self.leave(&Tab::File(path.to_string()));
    }

    /// Takes a closed tab out of the order. If it was selected, the one next to it is now.
    pub(super) fn leave(&mut self, tab: &Tab) {
        let index = self.order.iter().position(|other| other == tab);
        let next = match index {
            Some(index) => remove_and_neighbour(&mut self.order, index),
            None => self.order.last(),
        };
        if self.active == *tab {
            self.active = next.cloned().unwrap_or_default();
        }
    }

    pub fn show_build(&mut self) {
        self.build_open = true;
        self.active = Tab::Build;
    }

    pub fn close_build(&mut self) {
        self.build_open = false;
        self.leave(&Tab::Build);
    }

    pub(super) fn reset(&mut self) {
        self.files.clear();
        self.active = if self.build_open {
            Tab::Build
        } else {
            Tab::None
        };
    }
}

impl Model {
    /// Every open tab, in the order they are shown.
    pub fn open_tabs(&self) -> Vec<Tab> {
        let build = self.viewer.build_open.then_some(Tab::Build);
        let tests = self.unit_tests.open.then_some(Tab::Tests);
        let network = self.network.open.then_some(Tab::Network);
        let logcat = self.logcat.open.then_some(Tab::Logcat);
        let screens = self.screens.open.then_some(Tab::Screens);
        let performance = self.performance.open.then_some(Tab::Performance);
        let mirror = self.mirror.open.then_some(Tab::Mirror);
        let history = self.git.history.open.then_some(Tab::History);
        let files = self
            .viewer
            .files
            .iter()
            .map(|tab| Tab::File(tab.path.clone()));
        let chats = self.chats.open_ids.iter().map(|id| Tab::Chat(id.clone()));
        let mut tabs: Vec<Tab> = build
            .into_iter()
            .chain(tests)
            .chain(network)
            .chain(logcat)
            .chain(screens)
            .chain(performance)
            .chain(mirror)
            .chain(history)
            .chain(files)
            .chain(chats)
            .collect();
        // What is not in the order yet comes last.
        let order = &self.viewer.order;
        let place = |tab: &Tab| order.iter().position(|other| other == tab);
        tabs.sort_by_key(|tab| place(tab).unwrap_or(usize::MAX));
        tabs
    }

    /// Moves a tab so that `index` others are before it.
    pub fn move_tab(&mut self, tab: &Tab, index: usize) {
        let mut tabs = self.open_tabs();
        let Some(from) = tabs.iter().position(|other| other == tab) else {
            return;
        };
        let moved = tabs.remove(from);
        tabs.insert(index.min(tabs.len()), moved);
        self.viewer.order = tabs;
        // A place chosen by hand must not go to the next file that is looked at.
        if let Tab::File(path) = tab
            && from != index
        {
            self.viewer.pin(path);
        }
    }

    /// Takes note of the tabs opened and closed. When the selected one goes away, falls back to
    /// one next to it.
    pub(super) fn keep_active_tab_valid(&mut self) {
        let tabs = self.open_tabs();
        let viewer = &mut self.viewer;
        if !tabs.contains(&viewer.active) {
            let order = &viewer.order;
            let at = order.iter().position(|tab| *tab == viewer.active);
            let (before, after) = order.split_at(at.unwrap_or(order.len()));
            let mut near = after.iter().chain(before.iter().rev());
            let next = near.find(|tab| tabs.contains(tab)).or(tabs.last());
            viewer.active = next.cloned().unwrap_or_default();
        }
        viewer.order = tabs;
        if let Tab::File(path) = viewer.active.clone()
            && viewer.file_mut(&path).is_some_and(|tab| tab.unread)
        {
            self.load_file(path);
        }
    }

    /// `pin: false` (single click) shows the file in the reusable preview tab.
    pub fn open_file(&mut self, entry: &FileEntry, pin: bool) {
        if entry.is_dir {
            return;
        }
        self.remember_file(&entry.path);
        self.viewer.active = Tab::File(entry.path.clone());
        if let Some(tab) = self.viewer.file_mut(&entry.path) {
            tab.preview &= !pin;
            return;
        }
        let tab = FileTab::new(&entry.path, &entry.name, !pin);
        match self.viewer.files.iter_mut().find(|tab| tab.preview && !pin) {
            Some(preview) => {
                // The new file takes the place of the former one in the strip too.
                let former = Tab::File(preview.path.clone());
                let mut order = self.viewer.order.iter_mut();
                if let Some(place) = order.find(|tab| **tab == former) {
                    *place = Tab::File(tab.path.clone());
                }
                *preview = tab;
            }
            None => self.viewer.files.push(tab),
        }
        self.load_file(entry.path.clone());
    }

    /// Reads the file again first: the place is from what is on the disk now.
    pub(super) fn reveal_in_file(&mut self, path: &str, line: usize, range: Range<usize>) {
        let Some(tab) = self.viewer.file_mut(path) else {
            return;
        };
        tab.reveal = Some((line, range));
        if !tab.loading {
            tab.loading = true;
            self.load_file(path.into());
        }
    }

    /// Re-reads the file on screen: it may have been edited in another program.
    pub(super) fn reload_active_file(&mut self) {
        // There may be new commits, which concerns the other tabs too.
        for tab in &mut self.viewer.files {
            tab.ask_authors = true;
        }
        if let Tab::File(path) = &self.viewer.active {
            self.load_file(path.clone());
        }
    }

    /// Whether the authors of lines are shown, or None without git.
    pub fn shows_authors(&self) -> Option<bool> {
        self.repository()?;
        Some(!self.viewer.hide_authors)
    }

    pub fn show_authors(&mut self, show: bool) {
        self.viewer.hide_authors = !show;
        self.save_setting("showLineAuthors", show);
    }

    /// Asks git who wrote the lines of the file on screen, if that is shown and not known.
    pub fn load_authors(&mut self) {
        if self.shows_authors() != Some(true) {
            return;
        }
        let (Some(project), Tab::File(path)) = (self.repository(), self.viewer.active.clone())
        else {
            return;
        };
        let Some(tab) = self.viewer.file_mut(&path) else {
            return;
        };
        let readable = !tab.loading && !tab.binary && tab.error.is_none();
        if !readable || !tab.ask_authors || tab.asking {
            return;
        }
        tab.ask_authors = false;
        tab.asking = true;
        let document = tab.document.clone();
        let asked = document.clone();
        let file = path.clone();
        let work = async move {
            let raw = git::git_blame(project, file).await?;
            tokio::task::spawn_blocking(move || Blame::parse(&raw, &document))
                .await
                .map_err(|e| crate::backend::error::AppError::Io(e.to_string()))
        };
        self.jobs.spawn(work, move |model, result: AppResult<_>| {
            let Some(tab) = model.viewer.file_mut(&path) else {
                return; // closed while waiting
            };
            tab.asking = false;
            if tab.document.text != asked.text {
                // The file has been read again since.
                tab.ask_authors = true;
                return;
            }
            tab.authors = match result {
                Ok(blame) => Authors::Known(blame),
                Err(e) => Authors::Missing(e.to_string()),
            };
        });
    }

    fn load_file(&mut self, path: String) {
        let Some(root) = self.project.path().map(String::from) else {
            return;
        };
        if let Some(tab) = self.viewer.file_mut(&path) {
            tab.unread = false;
        }
        let requested = path.clone();
        let work = async move {
            let file = fs::read_file(root, path).await?;
            let highlight = move || {
                let name = file.path.rsplit(['/', '\\']).next().unwrap_or("");
                let document = Document::new(name, if file.binary { "" } else { &file.content });
                (
                    FileContent {
                        content: String::new(),
                        ..file
                    },
                    Arc::new(document),
                )
            };
            tokio::task::spawn_blocking(highlight)
                .await
                .map_err(|e| crate::backend::error::AppError::Io(e.to_string()))
        };
        self.jobs.spawn(work, move |model, result: AppResult<_>| {
            let Some(tab) = model.viewer.file_mut(&requested) else {
                return; // closed while loading
            };
            tab.loading = false;
            match result {
                Ok((file, document)) => {
                    // The authors are of the former text.
                    if tab.document.text != document.text {
                        tab.authors = Authors::Unknown;
                    }
                    tab.document = document;
                    tab.binary = file.binary;
                    tab.truncated = file.truncated;
                    tab.size = file.size;
                    tab.error = None;
                }
                Err(e) => {
                    tab.document = Default::default();
                    tab.error = Some(e.to_string());
                }
            }
        });
    }
}
