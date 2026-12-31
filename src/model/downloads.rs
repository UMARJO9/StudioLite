//! Lists of what can be downloaded, in the settings window: parts of the SDK, Java, and the
//! versions of Gradle and the Android plugin for the project.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use super::Model;
use super::tasks::TaskKind;
use crate::backend::downloads::{self, Cancel, Local, Progress, ProjectVersions};
use crate::backend::error::{AppError, AppResult};
use crate::backend::paths::{Place, Status};
use crate::text::downloads::{Catalog, Jdk, Package};

/// Pages of the settings window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    #[default]
    Paths,
    Sdk,
    Java,
    Gradle,
    Plugin,
}

#[derive(Default)]
pub enum List<T> {
    #[default]
    Unknown,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> List<T> {
    fn start(&mut self) -> bool {
        let needed = matches!(self, Self::Unknown);
        if needed {
            *self = Self::Loading;
        }
        needed
    }

    fn finish(&mut self, result: AppResult<T>) {
        *self = match result {
            Ok(list) => Self::Ready(list),
            Err(e) => Self::Failed(e.to_string()),
        };
    }
}

pub struct Running {
    pub progress: Progress,
    cancel: Cancel,
}

/// What is on the disk of all that the list of the SDK has.
#[derive(Default)]
pub struct Installed {
    pub root: PathBuf,
    /// Revisions by paths of packages.
    pub revisions: BTreeMap<String, String>,
    /// Names of licenses.
    accepted: BTreeSet<String>,
}

/// It outlives the window: downloads go on when that is closed.
#[derive(Default)]
pub struct Downloads {
    pub sdk: List<Catalog>,
    pub java: List<Vec<Jdk>>,
    pub gradle: List<Vec<String>>,
    pub plugin: List<Vec<String>>,
    pub installed: Option<Installed>,
    /// The folder that was looked at last, or is being looked at.
    looked: Option<PathBuf>,
    pub local: Option<Vec<Local>>,
    /// Of the project with this path.
    pub versions: Option<(String, ProjectVersions)>,
    versions_asked: Option<String>,
    /// By paths of packages; Java is `java;21`.
    pub running: BTreeMap<String, Running>,
    /// Waits until its license is accepted.
    pub consent: Option<Package>,
    /// Groups that are shown as a whole.
    pub expanded: BTreeSet<String>,
}

pub fn java_id(jdk: &Jdk) -> String {
    format!("java;{}", jdk.major)
}

impl Model {
    pub fn show_downloads(&mut self, page: Page) {
        self.settings_window.page = page;
        self.downloads.consent = None;
    }

    /// Asks for what the open page needs. Nothing is asked for twice.
    pub fn load_downloads(&mut self) {
        match self.settings_window.page {
            Page::Paths => {}
            Page::Sdk => {
                if self.downloads.sdk.start() {
                    self.jobs.spawn(downloads::sdk_list(), |model, list| {
                        model.downloads.sdk.finish(list);
                    });
                }
                self.look_at_sdk();
            }
            Page::Java => {
                if self.downloads.java.start() {
                    self.jobs.spawn(downloads::java_list(), |model, list| {
                        model.downloads.java.finish(list);
                    });
                    self.look_for_java();
                }
            }
            Page::Gradle => {
                if self.downloads.gradle.start() {
                    self.jobs.spawn(downloads::gradle_list(), |model, list| {
                        model.downloads.gradle.finish(list);
                    });
                }
                self.look_at_versions();
            }
            Page::Plugin => {
                if self.downloads.plugin.start() {
                    self.jobs.spawn(downloads::plugin_list(), |model, list| {
                        model.downloads.plugin.finish(list);
                    });
                }
                self.look_at_versions();
            }
        }
    }

    /// After a failure, or to see what is new.
    pub fn reload_downloads(&mut self) {
        let downloads = &mut self.downloads;
        match self.settings_window.page {
            Page::Paths => {}
            Page::Sdk => downloads.sdk = List::Unknown,
            Page::Java => downloads.java = List::Unknown,
            Page::Gradle => downloads.gradle = List::Unknown,
            Page::Plugin => downloads.plugin = List::Unknown,
        }
        self.forget_what_is_installed();
    }

    /// It is looked at again when a page needs it.
    pub(super) fn forget_what_is_installed(&mut self) {
        self.downloads.looked = None;
        self.downloads.versions_asked = None;
    }

    // --- the SDK ------------------------------------------------------------------------------

    /// The folder in the field, or the one that was found. None while it is being checked, or if
    /// the field is wrong.
    pub fn sdk_folder(&self) -> Option<PathBuf> {
        let window = &self.settings_window;
        if window.checking {
            return None;
        }
        match window.statuses.get(&Place::Sdk)? {
            Status::Chosen(path) | Status::Found(path, _) => Some(path.into()),
            Status::Missing(_) => downloads::sdk_folder(None),
            Status::Wrong(_) => None,
        }
    }

    fn look_at_sdk(&mut self) {
        let List::Ready(catalog) = &self.downloads.sdk else {
            return;
        };
        let Some(root) = self.sdk_folder() else {
            return;
        };
        if self.downloads.looked.as_ref() == Some(&root) {
            return;
        }
        self.downloads.looked = Some(root.clone());
        let catalog = catalog.clone();
        let work = move || {
            let revision = |package: &Package| {
                let revision = downloads::installed(&root, package)?;
                Some((package.path.clone(), revision))
            };
            let licenses = catalog.licenses.iter();
            let accepted = licenses.filter(|(id, text)| downloads::is_accepted(&root, id, text));
            Installed {
                revisions: catalog.packages.iter().filter_map(revision).collect(),
                accepted: accepted.map(|(id, _)| id.clone()).collect(),
                root,
            }
        };
        self.jobs.spawn_blocking(work, |model, installed| {
            if model.downloads.looked.as_ref() == Some(&installed.root) {
                model.downloads.installed = Some(installed);
            }
        });
    }

    /// Shows the license first if it has not been accepted on this computer.
    pub fn download_package(&mut self, package: &Package) {
        let Some(installed) = &self.downloads.installed else {
            return;
        };
        if installed.accepted.contains(&package.license) {
            self.install_package(package.clone());
        } else {
            self.downloads.consent = Some(package.clone());
        }
    }

    pub fn accept_license(&mut self) {
        let Some(package) = self.downloads.consent.take() else {
            return;
        };
        if let Some(installed) = &mut self.downloads.installed {
            installed.accepted.insert(package.license.clone());
        }
        self.install_package(package);
    }

    fn install_package(&mut self, package: Package) {
        let (List::Ready(catalog), Some(installed)) =
            (&self.downloads.sdk, &self.downloads.installed)
        else {
            return;
        };
        let root = installed.root.clone();
        let license = catalog.licenses.get(&package.license).cloned();
        let id = package.path.clone();
        let Some((cancel, progress)) = self.start_download(&id) else {
            return;
        };
        let name = package.name.clone();
        let tools = package.path == "platform-tools";
        let work = async move {
            if let Some(license) = license {
                downloads::accept(&root, &package.license, &license)?;
            }
            downloads::install_package(root, package, cancel, progress).await
        };
        self.jobs.spawn(work, move |model, result| {
            model.downloads.running.remove(&id);
            // A new SDK may be found now, and the settings are to know of it.
            model.forget_what_is_installed();
            model.settings_window.check_again();
            if model.tell_result(&name, &result) || tools {
                model.refresh_devices_anew();
            }
        });
    }

    // --- Java ---------------------------------------------------------------------------------

    fn look_for_java(&mut self) {
        self.jobs.spawn(downloads::local_jdks(), |model, found| {
            model.downloads.local = Some(found);
        });
    }

    pub fn download_java(&mut self, jdk: &Jdk) {
        let id = java_id(jdk);
        let Some((cancel, progress)) = self.start_download(&id) else {
            return;
        };
        let name = format!("Java {}", jdk.version);
        let work = downloads::install_jdk(jdk.clone(), cancel, progress);
        self.jobs.spawn(work, move |model, result| {
            model.downloads.running.remove(&id);
            model.look_for_java();
            if model.tell_result(&name, &result)
                && let Ok(home) = result
            {
                model.choose_java(&home);
            }
        });
    }

    /// Puts it into the field; it is used once the settings are saved.
    pub fn choose_java(&mut self, home: &Path) {
        if self.settings_window.open {
            let path = home.to_string_lossy().into_owned();
            self.settings_window.draft.insert(Place::Java, path);
        }
    }

    // --- both ---------------------------------------------------------------------------------

    fn start_download(
        &mut self,
        id: &str,
    ) -> Option<(Cancel, crate::backend::events::Channel<Progress>)> {
        if self.downloads.running.contains_key(id) {
            return None;
        }
        let cancel = Cancel::default();
        let running = Running {
            progress: Progress::Loaded(0),
            cancel: cancel.clone(),
        };
        self.downloads.running.insert(id.into(), running);
        let id = id.to_string();
        let progress = self.jobs.channel(move |model, progress| {
            if let Some(running) = model.downloads.running.get_mut(&id) {
                running.progress = progress;
            }
        });
        Some((cancel, progress))
    }

    pub fn cancel_download(&mut self, id: &str) {
        if let Some(running) = self.downloads.running.get(id) {
            running.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn cancel_downloads(&mut self) {
        for running in self.downloads.running.values() {
            running.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn tell_result<T>(&mut self, name: &str, result: &AppResult<T>) -> bool {
        match result {
            Ok(_) => {
                let text = trf!("Установлено: {name}", "Installed: {name}");
                self.toasts.success(text);
            }
            Err(AppError::Cancelled) => {}
            Err(e) => self.toasts.error(name, e),
        }
        result.is_ok()
    }

    // --- the project --------------------------------------------------------------------------

    fn look_at_versions(&mut self) {
        let project = self.project.path().map(String::from);
        if self.downloads.versions_asked == project {
            return;
        }
        self.downloads.versions_asked.clone_from(&project);
        let Some(project) = project else {
            return;
        };
        let work = downloads::project_versions(project.clone());
        self.jobs.spawn(work, move |model, versions| {
            if model.project.path() == Some(&project) {
                let versions = versions.unwrap_or_default();
                model.downloads.versions = Some((project, versions));
            }
        });
    }

    /// Versions of the open project. None until they are read.
    pub fn project_versions(&self) -> Option<&ProjectVersions> {
        let (project, versions) = self.downloads.versions.as_ref()?;
        (self.project.path() == Some(project)).then_some(versions)
    }

    pub fn use_gradle(&mut self, version: &str) {
        let Some(project) = self.project.path().map(String::from) else {
            return;
        };
        let done = trf!(
            "Gradle {version} записан в проект",
            "The project uses Gradle {version} now"
        );
        let work = downloads::set_gradle(project.clone(), version.into());
        self.jobs.spawn(work, move |model, result| {
            model.version_written(&project, "Gradle", done, result);
        });
    }

    pub fn use_plugin(&mut self, version: &str) {
        let Some(project) = self.project.path().map(String::from) else {
            return;
        };
        let version = version.to_string();
        let work = downloads::set_plugin(project.clone(), version.clone());
        self.jobs.spawn(work, move |model, result| {
            let files = result
                .as_ref()
                .map(|files| files.join(", "))
                .unwrap_or_default();
            let done = trf!(
                "Плагин Android {version} записан в {files}",
                "Android plugin {version} is written to {files}"
            );
            let title = tr!("Плагин Android", "Android plugin");
            model.version_written(&project, title, done, result.map(drop));
        });
    }

    fn version_written(&mut self, project: &str, title: &str, done: String, result: AppResult<()>) {
        match result {
            Ok(()) => self.toasts.success(done),
            Err(e) => self.toasts.error(title, e),
        }
        if self.project.path() == Some(project) {
            self.forget_what_is_installed();
            self.refresh_project_data();
        }
    }

    /// Why `fetch_version` would do nothing.
    pub fn fetch_blocked(&self) -> Option<String> {
        if self.settings_window.changed() {
            let text = tr!("Сначала сохраните настройки", "Save the settings first");
            return Some(text.into());
        }
        self.task_blocked(TaskKind::Custom)
    }

    /// Gradle downloads itself and its plugins when it is started, so it is given an easy task.
    pub fn fetch_version(&mut self) {
        if let Some(reason) = self.fetch_blocked() {
            return self.toasts.warning(reason);
        }
        let gradle = self.settings_window.page == Page::Gradle;
        self.close_settings();
        self.tasks.command = if gradle { "--version" } else { "help" }.into();
        self.start_task(TaskKind::Custom);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testing::TestModel;
    use crate::text::downloads::{Archive, License};
    use std::time::{Duration, Instant};

    fn wait(files: &mut TestModel, check: impl Fn(&Model) -> bool) {
        let started = Instant::now();
        while !check(files) {
            assert!(started.elapsed() < Duration::from_secs(10));
            // The window does both in every frame.
            files.model.update();
            files.model.load_downloads();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_license_is_asked_about_once() {
        let mut files = TestModel::new("downloads-license");
        let root = files.dir.join("sdk");
        std::fs::create_dir_all(root.join("platforms").join("android-9")).unwrap();
        let package = Package {
            path: "platforms;android-9".into(),
            name: "Nine".into(),
            revision: "2".into(),
            license: "own".into(),
            // Refused before anything is sent: only https is allowed.
            archive: Archive {
                url: "http://localhost/9.zip".into(),
                size: 1,
                sum: String::new(),
            },
            record: String::new(),
        };
        let license = License {
            text: "Terms".into(),
            hash: "ab".into(),
        };
        files.downloads.sdk = List::Ready(Catalog {
            packages: vec![package.clone()],
            licenses: [("own".into(), license)].into(),
        });
        files.settings_window.open = true;
        files.settings_window.page = Page::Sdk;
        let path = root.to_string_lossy().into_owned();
        let status = Status::Chosen(path);
        files.settings_window.statuses.insert(Place::Sdk, status);
        wait(&mut files, |m| m.downloads.installed.is_some());

        files.download_package(&package);
        assert!(files.downloads.running.is_empty());
        assert!(!root.join("licenses").exists());
        files.accept_license();
        assert_eq!(files.downloads.running.len(), 1);
        wait(&mut files, |m| m.downloads.running.is_empty());
        let accepted = std::fs::read_to_string(root.join("licenses").join("own")).unwrap();
        assert_eq!(accepted.trim(), "ab");

        files.load_downloads();
        files.download_package(&package);
        assert!(files.downloads.consent.is_none());
        assert_eq!(files.downloads.running.len(), 1);
        wait(&mut files, |m| m.downloads.running.is_empty());
        // Nothing is left of what has failed.
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
    }

    #[test]
    fn versions_are_those_of_the_open_project() {
        let mut files = TestModel::new("downloads-versions");
        let shop = files.project("shop");
        let wrapper = Path::new(&shop).join("gradle").join("wrapper");
        std::fs::create_dir_all(&wrapper).unwrap();
        let file = wrapper.join("gradle-wrapper.properties");
        std::fs::write(&file, "distributionUrl=x/gradle-8.9-bin.zip").unwrap();
        files.downloads.gradle = List::Ready(vec!["9.1.0".into()]);
        files.settings_window.page = Page::Gradle;
        files.model.open_project(shop);
        let version = |m: &Model| Some(m.project_versions()?.gradle.as_ref()?.version.clone());
        wait(&mut files, |m| version(m).as_deref() == Some("8.9"));
        files.use_gradle("9.1.0");
        wait(&mut files, |_| {
            std::fs::read_to_string(&file).is_ok_and(|text| text.contains("9.1.0"))
        });
        wait(&mut files, |m| version(m).as_deref() == Some("9.1.0"));

        let other = files.project("other");
        files.model.open_project(other);
        // Those of the former one are not taken for its own.
        wait(&mut files, |m| {
            m.project_versions() == Some(&ProjectVersions::default())
        });
    }
}
