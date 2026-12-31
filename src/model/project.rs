//! The open project and whether its code may run.

use super::Model;
use crate::backend::fs::{self, ProjectInfo};

#[derive(Default)]
pub struct Project {
    pub info: Option<ProjectInfo>,
    pub opening: bool,
    /// The path asked for last.
    asked: Option<String>,
    trusted_paths: Vec<String>,
}

impl Project {
    pub fn path(&self) -> Option<&str> {
        self.info.as_ref().map(|info| info.path.as_str())
    }

    /// Building and chatting run code from the project (Gradle scripts, the agent's hooks and
    /// settings), so both wait until the user has said once that the project is trusted.
    pub fn trusted(&self) -> bool {
        self.path()
            .is_some_and(|path| self.trusted_paths.iter().any(|p| p == path))
    }

    /// What is missing for the project to be fully usable.
    pub fn problems(&self) -> Vec<&'static str> {
        let mut list = Vec::new();
        let Some(info) = &self.info else {
            return list;
        };
        if !info.has_gradlew {
            list.push(tr!(
                "В папке нет gradlew — сборка и запуск недоступны.",
                "The folder has no gradlew: building and running are unavailable."
            ));
        }
        if !info.git_available {
            list.push(tr!("git не найден — git-статус и граф недоступны. Путь к нему можно указать в настройках.",
                "git was not found: the git status and the graph are unavailable. You can \
                 set its path in the settings."));
        } else if !info.is_git_repo {
            list.push(tr!(
                "Папка не является git-репозиторием — git-статус и граф недоступны.",
                "The folder is not a git repository: the git status and the graph are \
                 unavailable."
            ));
        }
        list
    }
}

impl Model {
    pub(super) fn restore_project(&mut self) {
        let last: Option<String> = self.setting("lastProject");
        self.project.trusted_paths = match self.setting("trustedProjects") {
            Some(paths) => paths,
            None => {
                // Settings of a version without this question: the project in use has been
                // built already.
                let paths: Vec<String> = last.iter().cloned().collect();
                self.save_setting("trustedProjects", &paths);
                paths
            }
        };
        if let Some(last) = last {
            self.open_project_at(last, true);
        }
    }

    pub fn trust_project(&mut self) {
        if self.project.trusted() {
            return;
        }
        if let Some(path) = self.project.path().map(String::from) {
            // Another window may have trusted other projects since this one started.
            let saved: Vec<String> = self.setting("trustedProjects").unwrap_or_default();
            let known = &mut self.project.trusted_paths;
            let new: Vec<_> = saved.into_iter().filter(|p| !known.contains(p)).collect();
            known.extend(new);
            known.push(path);
            self.save_setting("trustedProjects", &self.project.trusted_paths);
            // sdk.dir of a trusted project may point at a different SDK.
            self.refresh_devices(false);
        }
    }

    /// Asks for a folder and opens it.
    pub fn pick_project(&mut self) {
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_title(tr!("Открыть Android-проект", "Open an Android project"));
        if let Some(path) = self.project.path() {
            dialog = dialog.set_directory(path);
        }
        // The dialog itself has to be created on the interface thread.
        self.jobs.spawn(dialog.pick_folder(), |model, folder| {
            if let Some(folder) = folder {
                model.open_project(folder.path().to_string_lossy().into_owned());
            }
        });
    }

    pub fn open_project(&mut self, path: String) {
        self.open_project_at(path, false);
    }

    fn open_project_at(&mut self, path: String, restoring: bool) {
        self.project.opening = true;
        self.project.asked = Some(path.clone());
        self.jobs
            .spawn(fs::open_project(path.clone()), move |model, result| {
                // Another one was asked for meanwhile, and may have opened already.
                if model.project.asked.as_ref() != Some(&path) {
                    return;
                }
                model.project.opening = false;
                match result {
                    Ok(info) => model.project_opened(info),
                    Err(_) if restoring => {
                        model.toasts.warning(trf!(
                            "Не удалось открыть последний проект: {path}",
                            "Could not open the last project: {path}"
                        ));
                    }
                    Err(e) => model.toasts.error(
                        tr!("Не удалось открыть проект", "Could not open the project"),
                        e,
                    ),
                }
            });
    }

    pub(super) fn project_opened(&mut self, info: ProjectInfo) {
        let switched = self.project.path() != Some(&info.path);
        if switched {
            // Of the project that is being left.
            self.save_tabs();
        }
        self.save_setting("lastProject", &info.path);
        self.project.info = Some(info);
        if switched {
            self.tree.reset();
            self.git.reset();
            self.restore_target();
            self.restore_gradle_tasks();
            self.reset_tests();
            self.viewer.reset();
            self.search.reset();
            self.network.trust = None;
            self.load_rules();
            self.reset_screens();
            self.reset_logcat();
            self.reset_performance();
            self.network.retry_https();
            self.load_chats();
            self.restore_tabs();
            self.refresh_devices(false);
        }
        self.refresh_project_data();
    }
}
