//! The tabs of a project come back when it is opened again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Model;
use super::viewer::{FileTab, Tab};

/// Setting with the tabs of every project, by its path.
const KEY: &str = "openTabs";

/// Tabs that show something running, like a build, are not kept: after a restart it runs no more.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SavedTab {
    /// The path from the project's folder, with `/`.
    File {
        path: String,
        #[serde(default)]
        preview: bool,
    },
    Chat(String),
    History,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    tabs: Vec<SavedTab>,
    /// Which of them was selected.
    active: Option<usize>,
}

type All = BTreeMap<String, Saved>;

#[derive(Default)]
pub struct Session {
    /// What is in the settings for this project.
    saved: Saved,
    /// Still to be opened again. Nothing is saved until then.
    waiting: Option<Saved>,
    /// It is known which of the files still exist.
    checked: bool,
    /// The tab selected before that; if the user has picked another, it stays.
    before: Tab,
}

fn full_path(root: &str, path: &str) -> PathBuf {
    let mut full = PathBuf::from(root);
    // One by one, for the separators of this system.
    full.extend(path.split('/'));
    full
}

impl Model {
    /// Begins to bring the tabs back, right after a project has been opened.
    pub(super) fn restore_tabs(&mut self) {
        let Some(root) = self.project.path().map(String::from) else {
            return;
        };
        let mut all: All = self.setting(KEY).unwrap_or_default();
        let saved = all.remove(&root).unwrap_or_default();
        self.session = Session {
            waiting: (!saved.tabs.is_empty()).then(|| saved.clone()),
            saved: saved.clone(),
            checked: false,
            before: self.viewer.active.clone(),
        };
        if saved.tabs.is_empty() {
            return;
        }
        let folder = root.clone();
        let check = move || {
            let exists = |tab: &SavedTab| match tab {
                SavedTab::File { path, .. } => full_path(&folder, path).is_file(),
                _ => true,
            };
            saved.tabs.iter().map(exists).collect::<Vec<bool>>()
        };
        self.jobs.spawn_blocking(check, move |model, exist| {
            if model.project.path() != Some(&root) {
                return;
            }
            let session = &mut model.session;
            if let Some(waiting) = session.waiting.as_mut().filter(|_| !session.checked) {
                session.checked = true;
                let active = waiting.active.and_then(|i| waiting.tabs.get(i)).cloned();
                let mut exist = exist.into_iter();
                waiting.tabs.retain(|_| exist.next().unwrap_or(false));
                waiting.active = waiting
                    .tabs
                    .iter()
                    .position(|tab| active.as_ref() == Some(tab));
            }
        });
    }

    /// Opens the tabs once the files are checked and the chats are read.
    pub(super) fn finish_restoring(&mut self) {
        if !self.session.checked || self.chats.is_loading() {
            return;
        }
        let (Some(saved), Some(root)) = (self.session.waiting.take(), self.project.path()) else {
            return;
        };
        let root = root.to_string();
        let mut opened = Vec::new();
        for (index, tab) in saved.tabs.into_iter().enumerate() {
            let tab = match tab {
                SavedTab::File { path, preview } => {
                    let full = full_path(&root, &path).to_string_lossy().into_owned();
                    let name = path.rsplit('/').next().unwrap_or(&path);
                    self.viewer.add_unread(FileTab::new(&full, name, preview));
                    Tab::File(full)
                }
                SavedTab::Chat(id) if self.chats.get(&id).is_some() => {
                    if !self.chats.open_ids.contains(&id) {
                        self.chats.open_ids.push(id.clone());
                    }
                    Tab::Chat(id)
                }
                SavedTab::History if self.repository().is_some() => {
                    self.git.history.open = true;
                    Tab::History
                }
                _ => continue,
            };
            if saved.active == Some(index) && self.viewer.active == self.session.before {
                self.viewer.active = tab.clone();
            }
            opened.push(tab);
        }
        // Those opened in the meantime come after them.
        self.viewer.arrange_first(opened);
    }

    /// Remembers the tabs if they are not what they were.
    pub(super) fn save_tabs(&mut self) {
        let Some(root) = self.project.path() else {
            return;
        };
        if self.session.waiting.is_some() {
            return;
        }
        let mut now = Saved::default();
        for tab in self.open_tabs() {
            let saved = match &tab {
                Tab::File(path) => {
                    let Ok(inside) = Path::new(path).strip_prefix(root) else {
                        continue;
                    };
                    let parts = inside.iter().map(|part| part.to_string_lossy());
                    SavedTab::File {
                        path: parts.collect::<Vec<_>>().join("/"),
                        preview: self.viewer.is_preview(path),
                    }
                }
                Tab::Chat(id) => SavedTab::Chat(id.clone()),
                Tab::History => SavedTab::History,
                _ => continue,
            };
            if tab == self.viewer.active {
                now.active = Some(now.tabs.len());
            }
            now.tabs.push(saved);
        }
        if now == self.session.saved {
            return;
        }
        // Read again: another window may have changed those of other projects.
        let mut all: All = self.setting(KEY).unwrap_or_default();
        if now.tabs.is_empty() {
            all.remove(root);
        } else {
            all.insert(root.to_string(), now.clone());
        }
        self.save_setting(KEY, &all);
        self.session.saved = now;
    }
}
