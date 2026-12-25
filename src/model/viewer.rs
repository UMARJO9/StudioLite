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
    /// The network inspector.
    Network,
    /// The screens of the application being measured.
    Screens,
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
    /// Where to go once the file is there: a line and characters in it.
    reveal: Option<(usize, Range<usize>)>,
}

#[derive(Default)]
pub struct Viewer {
    pub files: Vec<FileTab>,
    pub active: Tab,
    /// The build output appears when a task starts and can be closed like any other tab.
    pub build_open: bool,
    /// Who wrote each line is not shown.
    pub(super) hide_authors: bool,
}

/// Removes `list[index]` and returns what is now next to the gap.
pub(super) fn remove_and_neighbour<T>(list: &mut Vec<T>, index: usize) -> Option<&T> {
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

    pub fn pin(&mut self, path: &str) {
        if let Some(tab) = self.file_mut(path) {
            tab.preview = false;
        }
    }

    pub fn close_file(&mut self, path: &str) {
        let Some(index) = self.files.iter().position(|tab| tab.path == path) else {
            return;
        };
        let next = remove_and_neighbour(&mut self.files, index).map(|tab| tab.path.clone());
        if self.active == Tab::File(path.to_string()) {
            self.active = next.map_or(Tab::None, Tab::File);
        }
    }

    pub fn show_build(&mut self) {
        self.build_open = true;
        self.active = Tab::Build;
    }

    pub fn close_build(&mut self) {
        self.build_open = false;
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
        let network = self.network.open.then_some(Tab::Network);
        let screens = self.screens.open.then_some(Tab::Screens);
        let mirror = self.mirror.open.then_some(Tab::Mirror);
        let history = self.git.history.open.then_some(Tab::History);
        let files = self
            .viewer
            .files
            .iter()
            .map(|tab| Tab::File(tab.path.clone()));
        let chats = self.chats.open_ids.iter().map(|id| Tab::Chat(id.clone()));
        build
            .into_iter()
            .chain(network)
            .chain(screens)
            .chain(mirror)
            .chain(history)
            .chain(files)
            .chain(chats)
            .collect()
    }

    /// When the selected tab goes away, falls back to any tab left.
    pub(super) fn keep_active_tab_valid(&mut self) {
        let tabs = self.open_tabs();
        if !tabs.contains(&self.viewer.active) {
            self.viewer.active = tabs.last().cloned().unwrap_or_default();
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
        let tab = FileTab {
            path: entry.path.clone(),
            name: entry.name.clone(),
            preview: !pin,
            loading: true,
            error: None,
            document: Default::default(),
            binary: false,
            truncated: false,
            size: 0,
            authors: Authors::Unknown,
            ask_authors: true,
            asking: false,
            reveal: None,
        };
        match self.viewer.files.iter_mut().find(|tab| tab.preview && !pin) {
            Some(preview) => *preview = tab,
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
