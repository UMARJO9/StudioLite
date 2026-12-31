//! The file tree. A folder is read when it is first expanded.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::Model;
use crate::backend::error::AppError;
use crate::backend::fs::{self, FileEntry};
use crate::backend::git::GitStatusKind;
use crate::backend::modules::{self, Module};
use crate::text::git_changes::{self, ChangedFile, Row};
use crate::text::git_status::StatusIndex;

pub struct TreeRow {
    pub entry: FileEntry,
    pub depth: usize,
    pub expanded: bool,
}

#[derive(Default)]
pub struct Tree {
    /// The tree flattened to what is currently visible.
    pub rows: Vec<TreeRow>,
    pub selected: Option<String>,
    /// The project's Gradle modules.
    pub modules: Vec<Module>,
    /// Scroll to this entry as soon as it is there.
    pub reveal: Option<String>,
    /// Loaded listings by folder path.
    children: HashMap<String, Vec<FileEntry>>,
    expanded: HashSet<String>,
    /// Only files that are not committed yet, if there is git.
    only_changed: bool,
    /// How many of them there are.
    pub changed: usize,
    /// Closed folders among them: there all are open at first.
    folded: HashSet<String>,
    /// Folders still being read by the current refresh.
    pending: usize,
    /// Changes on reset, so that answers about the previous project are ignored.
    generation: u64,
}

impl Tree {
    pub fn loading(&self) -> bool {
        self.pending > 0
    }

    /// The module this folder belongs to as a whole.
    pub fn module(&self, folder: &str) -> Option<&Module> {
        self.modules.iter().find(|module| module.path == folder)
    }

    pub(super) fn reset(&mut self) {
        *self = Self {
            generation: self.generation + 1,
            only_changed: self.only_changed,
            ..Default::default()
        };
    }

    fn rebuild(&mut self, root: &str) {
        self.rows.clear();
        let mut stack = vec![self.children.get(root).into_iter().flatten()];
        while let Some(siblings) = stack.last_mut() {
            let Some(entry) = siblings.next() else {
                stack.pop();
                continue;
            };
            let expanded = entry.is_dir && self.expanded.contains(&entry.path);
            let depth = stack.len() - 1;
            self.rows.push(TreeRow {
                entry: entry.clone(),
                depth,
                expanded,
            });
            if expanded {
                stack.push(self.children.get(&entry.path).into_iter().flatten());
            }
        }
    }

    /// Made of what git says and not of folders: deleted files are there too.
    fn rebuild_changed(&mut self, root: &str, status: &StatusIndex) {
        let files = status.inside(Path::new(root)).into_iter();
        let files: Vec<ChangedFile> = files
            .map(|(path, kind)| ChangedFile {
                path,
                renamed_from: None,
                kind,
                lines: None,
            })
            .collect();
        self.changed = files.len();
        self.rows.clear();
        let full_path = |path: &str| {
            let parts = path.split('/').filter(|part| !part.is_empty());
            let path = parts.fold(PathBuf::from(root), |path, part| path.join(part));
            path.to_string_lossy().into_owned()
        };
        // Rows deeper than this are in a closed folder.
        let mut closed = None;
        for row in git_changes::tree(&files) {
            let depth = row.depth();
            if closed.is_some_and(|closed| depth > closed) {
                continue;
            }
            closed = None;
            let (name, path, is_dir) = match row {
                Row::Folder { name, path, .. } => (name, full_path(&path), true),
                Row::File { index, .. } => {
                    let path = &files[index].path;
                    let name = path.rsplit('/').next().unwrap_or(path);
                    (name.to_string(), full_path(path), false)
                }
            };
            let expanded = is_dir && !self.folded.contains(&path);
            if is_dir && !expanded {
                closed = Some(depth);
            }
            self.rows.push(TreeRow {
                entry: FileEntry { name, path, is_dir },
                depth,
                expanded,
            });
        }
    }
}

impl Model {
    pub(super) fn restore_tree(&mut self) {
        self.tree.only_changed = self.setting("treeOnlyChanged") == Some(true);
    }

    /// Whether the tree has only files that are not committed yet.
    pub fn shows_only_changed(&self) -> bool {
        self.tree.only_changed && self.has_git()
    }

    pub fn has_git(&self) -> bool {
        self.repository().is_some()
    }

    pub fn show_only_changed(&mut self, only: bool) {
        self.tree.only_changed = only;
        self.tree.folded.clear();
        self.save_setting("treeOnlyChanged", only);
        self.rebuild_tree();
        self.refresh_git_status();
    }

    /// Re-reads the root and every expanded folder.
    pub fn refresh_tree(&mut self) {
        let Some(root) = self.project.path().map(String::from) else {
            return;
        };
        if self.tree.loading() {
            return;
        }
        let folders: Vec<String> = [root]
            .into_iter()
            .chain(self.tree.expanded.iter().cloned())
            .collect();
        self.tree.pending = folders.len();
        for folder in folders {
            self.load_folder(folder, |model, _| model.tree.pending -= 1);
        }
        self.find_modules();
    }

    fn find_modules(&mut self) {
        let Some(root) = self.project.path().map(String::from) else {
            return;
        };
        let generation = self.tree.generation;
        self.jobs
            .spawn(modules::find_modules(root), move |model, modules| {
                if let Ok(modules) = modules
                    && model.tree.generation == generation
                {
                    model.tree.modules = modules;
                    model.modules_found();
                }
            });
    }

    /// Unfolds everything down to this folder and selects it.
    pub fn reveal_folder(&mut self, path: &str) {
        let Some(root) = self.project.path().map(String::from) else {
            return;
        };
        if !Path::new(path).starts_with(&root) {
            self.toasts.info(trf!(
                "Модуль лежит вне папки проекта: {path}",
                "The module is outside the project folder: {path}"
            ));
            return;
        }
        if self.shows_only_changed() {
            // The folder may have no changes.
            self.show_only_changed(false);
        }
        let folders = Path::new(path).ancestors();
        for folder in folders.take_while(|folder| *folder != Path::new(&root)) {
            let folder = folder.to_string_lossy().into_owned();
            self.tree.expanded.insert(folder.clone());
            if !self.tree.children.contains_key(&folder) {
                self.load_folder(folder, |_, _| {});
            }
        }
        self.tree.selected = Some(path.to_string());
        self.tree.reveal = Some(path.to_string());
        self.rebuild_tree();
    }

    /// `done` gets whether the folder could be read. Not called if the project was switched.
    fn load_folder(
        &mut self,
        folder: String,
        done: impl FnOnce(&mut Model, bool) + Send + 'static,
    ) {
        let Some(root) = self.project.path().map(String::from) else {
            return;
        };
        let generation = self.tree.generation;
        self.jobs
            .spawn(fs::read_dir(root, folder.clone()), move |model, result| {
                if model.tree.generation == generation {
                    let ok = result.is_ok();
                    model.folder_loaded(folder, result);
                    done(model, ok);
                }
            });
    }

    fn folder_loaded(&mut self, folder: String, result: Result<Vec<FileEntry>, AppError>) {
        let Some(root) = self.project.path().map(String::from) else {
            return;
        };
        match result {
            Ok(entries) => {
                self.tree.children.insert(folder, entries);
            }
            Err(e) => {
                // Removed on disk, perhaps; drop it instead of showing stale content.
                self.tree.children.remove(&folder);
                self.tree.expanded.remove(&folder);
                if folder == root {
                    self.toasts.error(tr!("Дерево файлов", "File tree"), e);
                }
            }
        }
        self.rebuild_tree();
    }

    pub fn toggle_folder(&mut self, entry: &FileEntry) {
        let path = entry.path.clone();
        if self.shows_only_changed() {
            if !self.tree.folded.remove(&path) {
                self.tree.folded.insert(path);
            }
            return self.rebuild_tree();
        }
        if !self.tree.expanded.remove(&path) {
            self.tree.expanded.insert(path.clone());
            if !self.tree.children.contains_key(&path) {
                let name = entry.name.clone();
                self.load_folder(path, move |model, ok| {
                    if !ok {
                        model.toasts.warning(trf!(
                            "Не удалось прочитать папку {name}",
                            "Could not read the folder {name}"
                        ));
                    }
                });
            }
        }
        self.rebuild_tree();
    }

    pub fn collapse_all_folders(&mut self) {
        if self.shows_only_changed() {
            // Those inside closed folders are not among the rows.
            self.tree.folded.clear();
            self.rebuild_tree();
            let folders = self.tree.rows.iter().filter(|row| row.entry.is_dir);
            self.tree.folded = folders.map(|row| row.entry.path.clone()).collect();
        } else {
            self.tree.expanded.clear();
        }
        self.rebuild_tree();
    }

    pub(super) fn rebuild_tree(&mut self) {
        let Some(root) = self.project.path().map(String::from) else {
            return;
        };
        if self.shows_only_changed() {
            self.tree.rebuild_changed(&root, &self.git.status);
        } else {
            self.tree.rebuild(&root);
        }
    }

    pub fn is_deleted(&self, path: &str) -> bool {
        self.git.status.get(path) == Some(GitStatusKind::Deleted)
    }

    pub fn open_in_system(&mut self, path: String) {
        if let Some(root) = self.project.path().map(String::from) {
            self.jobs
                .spawn(fs::open_in_system(root, path), |model, result| {
                    if let Err(e) = result {
                        model
                            .toasts
                            .error(tr!("Открыть в системе", "Open in the system"), e);
                    }
                });
        }
    }

    pub fn reveal_in_file_manager(&mut self, path: String) {
        if let Some(root) = self.project.path().map(String::from) {
            self.jobs
                .spawn(fs::reveal_in_file_manager(root, path), |model, result| {
                    if let Err(e) = result {
                        model
                            .toasts
                            .error(tr!("Показать в проводнике", "Show in the file manager"), e);
                    }
                });
        }
    }
}
