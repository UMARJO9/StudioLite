//! Building, running and packaging the project.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::Model;
use crate::backend::android::DeviceState;
use crate::backend::config::BuildConfig;
use crate::backend::error::AppResult;
use crate::backend::gradle::{self, PackageVariant, RunTarget, TaskResult};
use crate::backend::modules::Module;
use crate::backend::process::{self, TaskEvent, TaskState};
use crate::backend::unit_tests;
use crate::text::build_progress::{Known, Progress};
use crate::text::console_level::Level;
use crate::text::gradle_command;
use crate::text::gradle_modules::ModuleKind;
use crate::text::time;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    Build,
    Run,
    Clean,
    StopDaemon,
    PackageDebug,
    PackageRelease,
    Tests,
    /// What the user has typed.
    Custom,
}

impl TaskKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Build => "Build",
            Self::Run => "Run",
            Self::Clean => "Clean",
            Self::StopDaemon => "Stop Gradle",
            Self::PackageDebug => "Debug APK",
            Self::PackageRelease => "Release APK + AAB",
            Self::Tests => tr!("Тесты", "Tests"),
            Self::Custom => "Gradle",
        }
    }
}

/// What the main split button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MainAction {
    Build,
    #[default]
    Run,
}

impl MainAction {
    pub fn kind(self) -> TaskKind {
        match self {
            Self::Build => TaskKind::Build,
            Self::Run => TaskKind::Run,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Failed,
    Cancelled,
    /// The task could not be carried out at all.
    Error,
}

pub struct RunningTask {
    pub kind: TaskKind,
    pub started: Instant,
    pub stage: String,
    pub stopping: bool,
}

pub struct FinishedTask {
    pub kind: TaskKind,
    pub outcome: Outcome,
    pub duration_ms: u64,
}

#[derive(Default)]
pub struct Tasks {
    pub running: Option<RunningTask>,
    pub last: Option<FinishedTask>,
    /// Of the running task or, after it, of the last one.
    pub progress: Progress,
    /// Remembered between sessions.
    pub main_action: MainAction,
    /// What is built and run in this project.
    pub target: Target,
    /// A flavour being typed in the menu.
    pub flavor_draft: String,
    /// The arguments of the task the user has typed, now running or the last one.
    pub command: String,
    pub(super) state: Arc<TaskState>,
}

impl Tasks {
    pub fn title(&self, kind: TaskKind) -> &str {
        match kind {
            TaskKind::Custom => &self.command,
            _ => kind.title(),
        }
    }
}

/// The module and the product flavour that Build, Run and packaging use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// As Gradle calls it: `:app`.
    pub module: String,
    /// Empty if the project has none.
    #[serde(default)]
    pub flavor: String,
}

impl Default for Target {
    fn default() -> Self {
        Self {
            module: ":app".into(),
            flavor: String::new(),
        }
    }
}

/// How long a build is, by project and by what is built.
const KNOWN: &str = "buildSizes";

/// Targets by project.
const TARGETS: &str = "buildTargets";

pub(super) fn failed() -> &'static str {
    tr!(
        "завершился с ошибкой, подробности в консоли",
        "failed, see the console for details"
    )
}

fn unsigned() -> &'static str {
    tr!(
        "Файлы не подписаны: установить или опубликовать их нельзя. \
                        Настройте signingConfig для release в проекте",
        "The files are not signed: they cannot be installed or published. Set up \
         signingConfig for release in the project"
    )
}

impl Model {
    pub(super) fn restore_main_action(&mut self) {
        self.tasks.main_action = self.setting("lastAction").unwrap_or_default();
    }

    fn saved_target(&self) -> Option<Target> {
        let targets: HashMap<String, Target> = self.setting(TARGETS)?;
        targets.get(self.project.path()?).cloned()
    }

    /// The choice made in this project before; its modules are not known yet.
    pub(super) fn restore_target(&mut self) {
        self.tasks.target = self.saved_target().unwrap_or_default();
        self.tasks.flavor_draft.clear();
    }

    /// Modules that can be built into an application.
    pub fn app_modules(&self) -> impl Iterator<Item = &Module> {
        let modules = &self.tree.modules;
        let any = modules.iter().any(|module| module.kind == ModuleKind::App);
        // Plugins of the project itself may hide what a module is.
        modules
            .iter()
            .filter(move |module| !any || module.kind == ModuleKind::App)
    }

    fn module(&self, name: &str) -> Option<&Module> {
        self.tree.modules.iter().find(|module| module.name == name)
    }

    /// Flavours of the chosen module, as far as its build script tells.
    pub fn target_flavors(&self) -> &[String] {
        let module = self.module(&self.tasks.target.module);
        module.map_or(&[], |module| &module.flavors)
    }

    /// Makes the target fit the project: a module that is gone or a flavour that is needed.
    pub(super) fn modules_found(&mut self) {
        if self.tree.modules.is_empty() {
            return;
        }
        let mut target = self.tasks.target.clone();
        if self.module(&target.module).is_none() {
            let first = self.app_modules().next();
            target = Target {
                module: first.map_or(target.module, |module| module.name.clone()),
                flavor: String::new(),
            };
        }
        // Without one, there is nothing to install: every flavour is an application of its own.
        let flavors = self.module(&target.module).map(|module| &module.flavors);
        if target.flavor.is_empty()
            && let Some(first) = flavors.and_then(|flavors| flavors.first())
        {
            target.flavor.clone_from(first);
        }
        // Not saved: it is a guess, and the user has not chosen anything.
        self.tasks.target = target;
        self.find_package();
    }

    pub fn select_target(&mut self, module: &str, flavor: &str) {
        let mut target = Target {
            module: module.into(),
            flavor: flavor.trim().into(),
        };
        if target.module != self.tasks.target.module {
            let flavors = self
                .module(module)
                .map_or(&[][..], |module| &module.flavors);
            if !flavors.contains(&target.flavor) {
                target.flavor = flavors.first().cloned().unwrap_or_default();
            }
        }
        let Some(project) = self.project.path().map(String::from) else {
            return;
        };
        let mut targets: HashMap<String, Target> = self.setting(TARGETS).unwrap_or_default();
        targets.insert(project, target.clone());
        self.save_setting(TARGETS, &targets);
        self.tasks.target = target;
        self.tasks.flavor_draft.clear();
        // HTTPS is made readable in the module that is run, and the helper is added to it.
        self.check_trust();
        self.check_helper();
        self.find_package();
        self.restart_performance();
    }

    /// What Gradle is asked to build.
    pub fn build_config(&self) -> BuildConfig {
        let target = &self.tasks.target;
        let module = self.module(&target.module);
        BuildConfig {
            module: target.module.clone(),
            folder: module.map(|module| (&module.path).into()),
            flavor: target.flavor.clone(),
            ..Default::default()
        }
    }

    /// Why a task of this kind cannot start right now, or None if it can.
    pub fn task_blocked(&self, kind: TaskKind) -> Option<String> {
        let reason = if self.tasks.running.is_some() {
            tr!(
                "Дождитесь завершения текущей задачи",
                "Wait for the current task to finish"
            )
        } else if self.project.info.is_none() {
            tr!("Сначала откройте проект", "Open a project first")
        } else if !self.project.trusted() {
            tr!(
                "Сначала подтвердите, что доверяете проекту",
                "First confirm that you trust the project"
            )
        } else if self
            .project
            .info
            .as_ref()
            .is_some_and(|info| !info.has_gradlew)
        {
            tr!("В проекте нет gradlew", "The project has no gradlew")
        } else if kind != TaskKind::Run {
            return None;
        } else {
            match (
                self.devices.selected().map(|d| d.state),
                self.devices.missing(),
            ) {
                (None, Some(name)) => {
                    return Some(trf!(
                        "«{name}» не подключено. Подключите его или выберите другое устройство",
                        "“{name}” is not connected. Connect it or choose another device"
                    ));
                }
                (None, None) => tr!("Выберите устройство", "Choose a device"),
                (Some(DeviceState::Unauthorized), _) => tr!(
                    "Подтвердите отладку по USB на устройстве",
                    "Allow USB debugging on the device"
                ),
                (Some(DeviceState::Offline), _) => {
                    tr!("Устройство не в сети", "The device is offline")
                }
                // Run would start the same emulator once more.
                (Some(DeviceState::Stopped), _) if self.selected_is_booting() => {
                    tr!(
                        "Эмулятор ещё запускается, подождите",
                        "The emulator is still starting, please wait"
                    )
                }
                (Some(DeviceState::Online | DeviceState::Stopped), _) => return None,
            }
        };
        Some(reason.to_string())
    }

    fn selected_is_booting(&self) -> bool {
        let devices = &self.devices;
        devices.selected().is_some_and(|d| devices.is_booting(d))
    }

    fn run_target(&self) -> Option<RunTarget> {
        let device = self.devices.selected()?;
        if device.state == DeviceState::Stopped {
            device.avd.clone().map(|name| RunTarget::Avd { name })
        } else {
            device
                .serial
                .clone()
                .map(|serial| RunTarget::Device { serial })
        }
    }

    /// What to compare a build of this kind with.
    fn known_build(&self, kind: TaskKind) -> Option<Known> {
        let all: HashMap<String, Known> = self.setting(KNOWN)?;
        let known = |kind| all.get(&self.build_key(kind)?).copied();
        // Running is building with one task more.
        known(kind).or_else(|| match kind {
            TaskKind::Build => known(TaskKind::Run),
            TaskKind::Run => known(TaskKind::Build),
            _ => None,
        })
    }

    fn build_key(&self, kind: TaskKind) -> Option<String> {
        let (project, target) = (self.project.path()?, &self.tasks.target);
        let (module, flavor) = (&target.module, &target.flavor);
        let title = match kind {
            // The same in every language.
            TaskKind::Tests => "Tests",
            _ => self.tasks.title(kind),
        };
        Some(format!("{project}|{title}|{module}|{flavor}"))
    }

    fn remember_build(&self, key: Option<String>, duration_ms: u64) {
        let tasks = self.tasks.progress.done();
        let Some(key) = key.filter(|_| tasks > 0) else {
            return;
        };
        let mut all: HashMap<String, Known> = self.setting(KNOWN).unwrap_or_default();
        all.insert(key, Known { tasks, duration_ms });
        self.save_setting(KNOWN, &all);
    }

    pub fn start_task(&mut self, kind: TaskKind) {
        if let Some(reason) = self.task_blocked(kind) {
            self.toasts.warning(reason);
            return;
        }
        let Some(path) = self.project.path().map(String::from) else {
            return;
        };
        let target = self.run_target();
        let config = Some(self.build_config());
        let action = match kind {
            TaskKind::Build => Some(MainAction::Build),
            TaskKind::Run => Some(MainAction::Run),
            _ => None,
        };
        if let Some(action) = action {
            self.tasks.main_action = action;
            self.save_setting("lastAction", action);
        }

        self.tasks.last = None;
        self.tasks.progress = Progress::new(self.known_build(kind));
        // The target may be changed while it is being built.
        let key = self.build_key(kind);
        self.tasks.running = Some(RunningTask {
            kind,
            started: Instant::now(),
            stage: String::new(),
            stopping: false,
        });
        self.console.clear();
        let tests = (kind == TaskKind::Tests).then(|| self.tests_started(&path));
        if tests.is_none() {
            // Bring the output into view: its tab is closed until a task runs.
            self.viewer.show_build();
        }
        let arguments = gradle_command::arguments(&self.tasks.command).unwrap_or_default();

        let events = self.jobs.channel(|model, event| match event {
            TaskEvent::Lines { lines } => {
                for line in &lines {
                    model.tasks.progress.read(&line.text);
                }
                model.console.append(lines);
            }
            TaskEvent::Stage { label } => {
                if let Some(running) = &mut model.tasks.running {
                    running.stage = label;
                }
                // The application that is about to start may trust the inspector.
                model.network.retry_https();
            }
        });
        let shown = path.clone();
        let test_events = self.jobs.channel(move |model, event| {
            if model.project.path() == Some(&shown) && model.unit_tests.running {
                model.test_event(event);
            }
        });
        let state = self.tasks.state.clone();
        let project = path.clone();
        let work = async move {
            if let Some(tests) = tests {
                return unit_tests::run(tests, events, test_events, &state).await;
            }
            match (kind, target) {
                (TaskKind::Run, Some(target)) => {
                    gradle::run_project(path, target, config, events, &state).await
                }
                (TaskKind::PackageDebug, _) => {
                    gradle::package_project(path, PackageVariant::Debug, config, events, &state)
                        .await
                }
                (TaskKind::PackageRelease, _) => {
                    gradle::package_project(path, PackageVariant::Release, config, events, &state)
                        .await
                }
                (TaskKind::Clean, _) => gradle::clean_project(path, events, &state).await,
                (TaskKind::StopDaemon, _) => {
                    gradle::stop_gradle_daemons(path, events, &state).await
                }
                (TaskKind::Custom, _) => {
                    gradle::run_arguments(path, arguments, events, &state).await
                }
                (TaskKind::Build | TaskKind::Run | TaskKind::Tests, _) => {
                    gradle::build_project(path, config, events, &state).await
                }
            }
        };
        self.jobs.spawn(work, move |model, result| {
            if let Ok(result) = &result
                && result.success
            {
                model.remember_build(key, result.duration_ms);
            }
            model.task_finished(kind, project, result)
        });
    }

    pub(super) fn task_finished(
        &mut self,
        kind: TaskKind,
        project: String,
        result: AppResult<TaskResult>,
    ) {
        let title = self.tasks.title(kind).to_string();
        let title = title.as_str();
        let started = self.tasks.running.take().map(|running| running.started);
        let (outcome, duration_ms) = match result {
            Ok(result) => {
                let time = time::duration(result.duration_ms);
                let outcome = if result.cancelled {
                    let text = trf!(
                        "{title}: остановлено через {time}",
                        "{title}: stopped after {time}"
                    );
                    self.console.push(text, Level::Warning);
                    Outcome::Cancelled
                } else if result.success {
                    self.console.push(
                        trf!("{title}: успешно за {time}", "{title}: succeeded in {time}"),
                        Level::Success,
                    );
                    self.show_packages(&project, &result);
                    Outcome::Success
                } else {
                    let code = result.exit_code.map_or("?".into(), |code| code.to_string());
                    let text = trf!(
                        "{title}: ошибка (код {code}) за {time}",
                        "{title}: failed (code {code}) in {time}"
                    );
                    self.console.push(text, Level::Error);
                    // Of tests there is more to say, see below.
                    if kind != TaskKind::Tests {
                        self.toasts.error(title, failed());
                    }
                    Outcome::Failed
                };
                (outcome, result.duration_ms)
            }
            Err(e) => {
                self.console.push(format!("{title}: {e}"), Level::Error);
                self.toasts.error(title, e);
                (
                    Outcome::Error,
                    started.map_or(0, |at| at.elapsed().as_millis() as u64),
                )
            }
        };
        if kind == TaskKind::Tests {
            let told = self.tests_finished(outcome, duration_ms);
            if outcome == Outcome::Failed {
                self.toasts.error(title, told);
            }
        }
        self.tasks.last = Some(FinishedTask {
            kind,
            outcome,
            duration_ms,
        });

        // The build may have changed generated or tracked files, and Run may have booted a device.
        self.refresh_git_status();
        self.refresh_tree();
        self.find_package();
        self.refresh_devices(false);
    }

    fn show_packages(&mut self, project: &str, result: &TaskResult) {
        let Some(dir) = &result.output_dir else {
            return;
        };
        if result.unsigned {
            self.console.push(unsigned().to_string(), Level::Warning);
            self.toasts
                .warning(trf!("{}. Папка: {dir}", "{}. Folder: {dir}", unsigned()));
        } else {
            self.toasts.success(trf!(
                "Файлы собраны в {dir}",
                "The files are collected in {dir}"
            ));
        }
        // Show the folder so the files don't have to be hunted down.
        if self.project.path() == Some(project) {
            self.reveal_in_file_manager(dir.clone());
        }
    }

    pub fn stop_task(&mut self) {
        let Some(running) = self
            .tasks
            .running
            .as_mut()
            .filter(|running| !running.stopping)
        else {
            return;
        };
        running.stopping = true;
        let state = self.tasks.state.clone();
        self.jobs.spawn(
            async move { process::stop_task(&state).await },
            |model, result| {
                if let Err(e) = result {
                    if let Some(running) = &mut model.tasks.running {
                        running.stopping = false;
                    }
                    model.toasts.error("Stop", e);
                }
            },
        );
    }
}
