//! The settings window: the language and paths to the programs that are used.

use std::collections::BTreeMap;
use std::time::Duration;

use super::Model;
use super::downloads::Page;
use crate::backend::locale;
use crate::backend::paths::{self, Paths, Place, Status};
use crate::text::lang::{self, Lang};

/// Checking waits for a pause in typing.
const PAUSE: Duration = Duration::from_millis(200);

#[derive(Default)]
pub struct Settings {
    pub open: bool,
    pub page: Page,
    /// What is in the fields, not saved yet.
    pub draft: Paths,
    pub statuses: BTreeMap<Place, Status>,
    saved: Paths,
    /// What the statuses are about, or will be when they come.
    asked: Option<Paths>,
    pub checking: bool,
}

/// Empty fields mean the same as no fields.
fn filled(paths: &Paths) -> Paths {
    let filled = paths.iter().filter(|(_, text)| !text.trim().is_empty());
    filled.map(|(place, text)| (*place, text.clone())).collect()
}

impl Settings {
    pub fn changed(&self) -> bool {
        filled(&self.draft) != self.saved
    }

    /// Something has been installed.
    pub(super) fn check_again(&mut self) {
        self.asked = None;
    }

    pub fn can_save(&self) -> bool {
        let wrong = |status: &Status| matches!(status, Status::Wrong(_));
        let checked = !self.checking && self.asked.as_ref() == Some(&self.draft);
        checked && self.changed() && !self.statuses.values().any(wrong)
    }
}

impl Model {
    pub(super) fn restore_language(&mut self) {
        self.language = self.setting("language");
        lang::set(self.language.unwrap_or_else(locale::system));
    }

    /// Takes effect at once. None for the language of the computer.
    pub fn set_language(&mut self, language: Option<Lang>) {
        self.language = language;
        self.save_setting("language", language);
        lang::set(language.unwrap_or_else(locale::system));
        // What was found is described in words.
        self.settings_window.asked = None;
    }

    pub(super) fn restore_paths(&mut self) {
        paths::set(self.setting("paths").unwrap_or_default());
    }

    pub fn open_settings(&mut self) {
        self.close_search();
        let mut saved: Paths = self.setting("paths").unwrap_or_default();
        // It has been a setting of the chat for longer.
        if !self.chats.command.is_empty() {
            saved.insert(Place::Chat, self.chats.command.clone());
        }
        // The disk may have changed since the window was open.
        self.forget_what_is_installed();
        self.settings_window = Settings {
            open: true,
            draft: saved.clone(),
            saved,
            ..Default::default()
        };
    }

    pub fn close_settings(&mut self) {
        self.downloads.consent = None;
        self.settings_window = Settings::default();
    }

    /// Looks at the paths again if they have changed.
    pub fn check_settings(&mut self) {
        let window = &mut self.settings_window;
        if window.asked.as_ref() == Some(&window.draft) {
            return;
        }
        let pause = window.asked.is_some();
        let asked = window.draft.clone();
        window.asked = Some(asked.clone());
        window.checking = true;
        let project = self.sdk_project();
        let draft = asked.clone();
        let work = async move {
            if pause {
                tokio::time::sleep(PAUSE).await;
            }
            paths::check(draft, project).await
        };
        self.jobs.spawn(work, move |model, statuses| {
            let window = &mut model.settings_window;
            if window.asked.as_ref() == Some(&asked) {
                window.statuses = statuses;
                window.checking = false;
            }
        });
    }

    pub fn pick_path(&mut self, place: Place) {
        let mut dialog =
            rfd::AsyncFileDialog::new().set_title(tr!("Выберите путь", "Choose a path"));
        let known = match self.settings_window.statuses.get(&place) {
            Some(Status::Chosen(path) | Status::Found(path, _)) => Some(path),
            _ => None,
        };
        if let Some(path) = known.map(std::path::Path::new) {
            let folder = if path.is_dir() {
                Some(path)
            } else {
                path.parent()
            };
            if let Some(folder) = folder {
                dialog = dialog.set_directory(folder);
            }
        }
        // The dialog itself has to be created on the interface thread.
        let folder = place.is_folder().then(|| dialog.clone().pick_folder());
        let file = (!place.is_folder()).then(|| dialog.pick_file());
        let work = async move {
            match (folder, file) {
                (Some(folder), _) => folder.await,
                (_, Some(file)) => file.await,
                _ => None,
            }
        };
        self.jobs.spawn(work, move |model, picked| {
            if let Some(picked) = picked.filter(|_| model.settings_window.open) {
                let path = picked.path().to_string_lossy().into_owned();
                model.settings_window.draft.insert(place, path);
            }
        });
    }

    pub fn save_settings(&mut self) {
        if !self.settings_window.can_save() {
            return;
        }
        let window = std::mem::take(&mut self.settings_window);
        let mut new = filled(&window.draft);
        for (place, text) in &mut new {
            // Exactly what the check has found.
            if let Some(Status::Chosen(path)) = window.statuses.get(place) {
                text.clone_from(path);
            }
        }
        let chat = new.remove(&Place::Chat).unwrap_or_default();
        if chat != self.chats.command {
            self.set_chat_command(chat, false);
        }
        self.save_setting("paths", &new);
        paths::set(new);
        self.toasts
            .success(tr!("Настройки сохранены", "Settings saved").to_string());
        self.refresh_devices_anew();
        if let Some(path) = self.project.path().map(String::from) {
            // Another git may see a repository where there was none.
            self.open_project(path);
        }
    }
}
