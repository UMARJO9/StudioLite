//! The file tree. A folder is read when it is first expanded.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::Model;
use crate::backend::error::AppError;
use crate::backend::fs::{self, FileEntry};
use crate::backend::modules::{self, Module};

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
}

impl Model {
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
        self.tree.rebuild(&root);
    }

    pub fn toggle_folder(&mut self, entry: &FileEntry) {
        let path = entry.path.clone();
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
        self.tree.expanded.clear();
        self.rebuild_tree();
    }

    fn rebuild_tree(&mut self) {
        if let Some(root) = self.project.path().map(String::from) {
            self.tree.rebuild(&root);
        }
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
