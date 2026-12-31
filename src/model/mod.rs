//! The state of the program and everything the user can do with it, without any drawing.
//!
//! Slow work runs on background threads. Its result comes back as a function that is applied to
//! the model on the interface thread, so the state itself needs no locks.

pub mod chats;
pub mod console;
pub mod devices;
pub mod downloads;
pub mod git;
pub mod gradle_tasks;
mod har;
pub mod images;
pub mod logcat;
pub mod mirror;
pub mod network;
pub mod performance;
pub mod project;
pub mod screens;
pub mod search;
pub mod session;
pub mod settings;
pub mod tasks;
pub mod toasts;
pub mod toolbar;
pub mod tree;
pub mod unit_tests;
pub mod viewer;
pub mod wireless;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use serde::{Serialize, de::DeserializeOwned};

use crate::backend::events::Channel;
use crate::backend::process;
use crate::storage::JsonFile;
use crate::text::lang::Lang;

type Apply = Box<dyn FnOnce(&mut Model) + Send>;

/// Runs work in the background and brings the results back to the model.
#[derive(Clone)]
pub struct Jobs {
    runtime: tokio::runtime::Handle,
    results: Sender<Apply>,
    /// Makes the interface thread look at the results.
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Jobs {
    pub fn post(&self, apply: impl FnOnce(&mut Model) + Send + 'static) {
        if self.results.send(Box::new(apply)).is_ok() {
            (self.wake)();
        }
    }

    pub fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut Model, T) + Send + 'static,
    ) {
        let jobs = self.clone();
        self.runtime.spawn(async move {
            let result = work.await;
            jobs.post(move |model| done(model, result));
        });
    }

    /// For work that computes or blocks instead of waiting.
    pub fn spawn_blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut Model, T) + Send + 'static,
    ) {
        let jobs = self.clone();
        self.runtime.spawn_blocking(move || {
            let result = work();
            jobs.post(move |model| done(model, result));
        });
    }

    /// Where a running task reports its progress to.
    pub fn channel<E: Send + 'static>(
        &self,
        receive: impl Fn(&mut Model, E) + Clone + Send + Sync + 'static,
    ) -> Channel<E> {
        let jobs = self.clone();
        Channel::new(move |event| {
            let receive = receive.clone();
            jobs.post(move |model| receive(model, event));
        })
    }
}

const FOCUS_REFRESH_MIN_INTERVAL: Duration = Duration::from_secs(2);

pub struct Model {
    pub jobs: Jobs,
    results: Receiver<Apply>,
    pub settings: JsonFile,
    data_dir: PathBuf,
    pub project: project::Project,
    pub tree: tree::Tree,
    pub git: git::Git,
    pub devices: devices::Devices,
    pub tasks: tasks::Tasks,
    pub gradle_tasks: gradle_tasks::GradleTasks,
    pub unit_tests: unit_tests::UnitTests,
    pub console: console::Console,
    pub viewer: viewer::Viewer,
    session: session::Session,
    pub chats: chats::Chats,
    pub network: network::Network,
    pub screens: screens::Screens,
    pub logcat: logcat::Logcat,
    pub performance: performance::Performance,
    pub mirror: mirror::Mirror,
    pub toolbar: toolbar::Toolbar,
    pub search: search::Search,
    pub settings_window: settings::Settings,
    pub downloads: downloads::Downloads,
    /// The user's choice; None for the language of the computer.
    pub language: Option<Lang>,
    pub wireless: wireless::Wireless,
    pub toasts: toasts::Toasts,
    last_focus_refresh: Option<Instant>,
}

impl Model {
    pub fn new(
        data_dir: &Path,
        runtime: tokio::runtime::Handle,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (sender, results) = channel();
        Self {
            jobs: Jobs {
                runtime,
                results: sender,
                wake: Arc::new(wake),
            },
            results,
            settings: JsonFile::new(data_dir.join("settings.json")),
            data_dir: data_dir.into(),
            project: Default::default(),
            tree: Default::default(),
            git: Default::default(),
            devices: Default::default(),
            tasks: Default::default(),
            gradle_tasks: Default::default(),
            unit_tests: Default::default(),
            console: Default::default(),
            viewer: Default::default(),
            session: Default::default(),
            chats: chats::Chats::new(JsonFile::new(data_dir.join("chats.json"))),
            network: Default::default(),
            screens: Default::default(),
            logcat: Default::default(),
            performance: Default::default(),
            mirror: Default::default(),
            toolbar: Default::default(),
            search: Default::default(),
            settings_window: Default::default(),
            downloads: Default::default(),
            language: None,
            wireless: Default::default(),
            toasts: Default::default(),
            last_focus_refresh: None,
        }
    }

    /// Restores the last session.
    pub fn start(&mut self) {
        self.restore_language();
        self.restore_paths();
        self.restore_tree();
        self.restore_toolbar();
        self.restore_network();
        self.restore_logcat();
        self.restore_device();
        self.restore_main_action();
        self.restore_chat_settings();
        self.viewer.hide_authors = self.setting("showLineAuthors") == Some(false);
        self.restore_project();
        self.refresh_devices(false);
    }

    /// Applies the results of background work that have arrived.
    pub fn update(&mut self) {
        while let Ok(apply) = self.results.try_recv() {
            apply(self);
        }
        self.toasts.expire(Instant::now());
        self.finish_restoring();
        self.keep_active_tab_valid();
        self.save_tabs();
    }

    // No timers: data is reloaded when a project opens, when the window regains focus, after a
    // task finishes and on the refresh buttons.
    pub fn refresh_project_data(&mut self) {
        self.refresh_tree();
        self.refresh_git_status();
        self.refresh_git_log();
        self.reload_active_file();
        self.check_trust();
    }

    pub fn window_focused(&mut self) {
        let recent = |at: Instant| at.elapsed() < FOCUS_REFRESH_MIN_INTERVAL;
        if self.last_focus_refresh.is_some_and(recent) {
            return;
        }
        self.last_focus_refresh = Some(Instant::now());
        self.refresh_project_data();
        self.refresh_devices(false);
    }

    /// Stops what is still running and writes what is not saved yet.
    pub fn shutdown(&mut self) {
        let mut handles = self.tasks.state.handles();
        handles.extend(self.chats.state.handles());
        process::shutdown(&handles);
        self.shutdown_network();
        self.stop_screens();
        self.stop_mirror();
        self.end_logcat();
        self.stop_performance();
        self.close_wireless();
        self.cancel_downloads();
        self.save_interrupted_answers();
        self.settings.flush();
        self.chats.storage.flush();
    }

    /// A setting, or None if it is missing or unreadable.
    pub fn setting<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.settings
            .get::<Option<T>>(key)
            .map(Option::flatten)
            .unwrap_or_else(|e| {
                eprintln!("setting {key}: {e}");
                None
            })
    }

    /// A failed save must never get in the way of what the user is doing.
    pub fn save_setting<T: Serialize>(&self, key: &str, value: T) {
        if let Err(e) = self.settings.set(key, &value) {
            eprintln!("setting {key}: {e}");
        }
    }
}

#[cfg(test)]
pub mod testing;
