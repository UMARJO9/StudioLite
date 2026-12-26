use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::{Duration, Instant};

use crate::backend::events::Channel;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::backend::android::{BootStage, WIRELESS, boot_avd};
use crate::backend::config::{ARTIFACTS_DIR, BuildConfig};
use crate::backend::error::{AppError, AppResult};
use crate::backend::fs::{gradlew_path, project_dir};
use crate::backend::paths::{self, Place};
use crate::backend::process::{
    TaskEvent, TaskHandle, TaskOutput, TaskState, command, run_capture, run_streaming,
};
use crate::backend::sdk::{self, Sdk};
use crate::backend::shell_env::{self, ShellEnv};

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RunTarget {
    /// A connected device or a running emulator.
    Device { serial: String },
    /// An AVD that has to be started first.
    Avd { name: String },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskResult {
    pub success: bool,
    pub cancelled: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    /// Device the app was deployed to (Run only).
    pub serial: Option<String>,
    /// Folder the APK/AAB files were copied to (packaging only).
    pub output_dir: Option<String>,
    /// The collected files are not signed, so they can't be installed as is (packaging only).
    pub unsigned: bool,
}

// ---------------------------------------------------------------------------
// Environment for Gradle
// ---------------------------------------------------------------------------

fn from_studio() -> &'static str {
    tr!("из Android Studio", "from Android Studio")
}

fn java_exe() -> &'static str {
    if cfg!(windows) { "java.exe" } else { "java" }
}

pub fn is_java_home(dir: &Path) -> bool {
    dir.join("bin").join(java_exe()).is_file()
}

fn java_on_path(env: &ShellEnv) -> Option<PathBuf> {
    let path = env.var("PATH")?;
    let mut files = std::env::split_paths(&path).map(|dir| dir.join(java_exe()));
    files.find(|file| {
        // macOS ships /usr/bin/java as a stub that only works when a system JDK is installed,
        // so its presence proves nothing.
        if cfg!(target_os = "macos") && file.starts_with("/usr/bin") {
            return false;
        }
        file.is_file()
    })
}

/// The JDK bundled with Android Studio, in its standard install locations.
fn android_studio_jbr() -> Option<PathBuf> {
    let home = std::env::home_dir();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        let suffix = Path::new("Android Studio.app/Contents/jbr/Contents/Home");
        candidates.push(Path::new("/Applications").join(suffix));
        if let Some(home) = &home {
            candidates.push(home.join("Applications").join(suffix));
        }
    } else if cfg!(windows) {
        for var in ["ProgramFiles", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                let base = PathBuf::from(base);
                candidates.push(base.join("Android").join("Android Studio").join("jbr"));
                candidates.push(base.join("Programs").join("Android Studio").join("jbr"));
            }
        }
    } else {
        candidates.push(PathBuf::from("/opt/android-studio/jbr"));
        candidates.push(PathBuf::from("/usr/local/android-studio/jbr"));
        candidates.push(PathBuf::from(
            "/snap/android-studio/current/android-studio/jbr",
        ));
        if let Some(home) = &home {
            candidates.push(home.join("android-studio").join("jbr"));
        }
    }
    candidates.into_iter().find(|dir| is_java_home(dir))
}

/// The Java Gradle will use if none is chosen in the settings, and where it is from.
pub fn find_java(env: &ShellEnv) -> Option<(PathBuf, &'static str)> {
    let configured = env.var("JAVA_HOME").map(PathBuf::from);
    let configured = configured.filter(|dir| is_java_home(dir));
    configured
        .map(|dir| (dir, "JAVA_HOME"))
        .or_else(|| Some((java_on_path(env)?, "PATH")))
        .or_else(|| Some((android_studio_jbr()?, from_studio())))
}

pub(super) async fn gradle_command(
    project: &Path,
    sdk: Option<&Sdk>,
    args: &[&str],
    out: &TaskOutput,
) -> AppResult<Command> {
    let gradlew = gradlew_path(project);
    if !gradlew.is_file() {
        return Err(AppError::GradlewNotFound);
    }
    // `sh gradlew` also works when the wrapper has lost its executable bit.
    #[cfg(unix)]
    let mut cmd = {
        let mut cmd = command("sh");
        cmd.arg(&gradlew);
        cmd
    };
    #[cfg(windows)]
    let mut cmd = command(&gradlew);

    cmd.current_dir(project).args(args).arg("--console=plain");

    let env = shell_env::get().await;
    if let Some(shell) = &env.shell {
        out.info(trf!(
            "Переменные окружения взяты из {shell}",
            "Environment variables are taken from {shell}"
        ));
    }
    cmd.envs(env.vars.iter().map(|(key, value)| (key, value)));
    if let Some(java_home) = paths::chosen(Place::Java)? {
        out.info(trf!(
            "JDK из настроек: {}",
            "JDK from the settings: {}",
            java_home.display()
        ));
        cmd.env("JAVA_HOME", java_home);
    } else if let Some((java_home, how)) = find_java(env)
        && how == from_studio()
    {
        out.info(trf!(
            "JAVA_HOME не задан, используется JDK из Android Studio: {}",
            "JAVA_HOME is not set, using the JDK from Android Studio: {}",
            java_home.display()
        ));
        cmd.env("JAVA_HOME", java_home);
    }
    if let Some(folder) = paths::chosen(Place::GradleHome)? {
        out.info(trf!(
            "Папка Gradle из настроек: {}",
            "Gradle folder from the settings: {}",
            folder.display()
        ));
        cmd.env("GRADLE_USER_HOME", folder);
    }
    if let Some(sdk) = sdk
        && let Some(root) = &sdk.root
    {
        if sdk.chosen {
            out.info(trf!(
                "Android SDK из настроек: {}",
                "Android SDK from the settings: {}",
                root.display()
            ));
            // Gradle refuses to work when these two differ.
            cmd.env("ANDROID_HOME", root).env("ANDROID_SDK_ROOT", root);
            if let Some(own) = sdk::sdk_dir_from_local_properties(project)
                && own != *root
            {
                out.info(trf!(
                    "Внимание: в local.properties проекта указан другой SDK, и Gradle возьмёт \
                     его: {}",
                    "Note: the project's local.properties names another SDK, and Gradle \
                         will use it: {}",
                    own.display()
                ));
            }
        } else if env.var("ANDROID_HOME").is_none_or(|v| v.is_empty()) {
            cmd.env("ANDROID_HOME", root);
        }
    }
    out.info(format!("> gradlew {} --console=plain", args.join(" ")));
    Ok(cmd)
}

pub(super) fn exit_code(status: ExitStatus) -> i32 {
    // No code means the process was killed by a signal.
    status.code().unwrap_or(-1)
}

// ---------------------------------------------------------------------------
// Build
// ---------------------------------------------------------------------------

async fn build_steps(
    project: &Path,
    config: &BuildConfig,
    handle: &TaskHandle,
    out: &TaskOutput,
) -> AppResult<i32> {
    let task = config.task("assemble");
    out.stage(task.clone());
    shell_env::get().await;
    let sdk = sdk::locate(Some(project)).ok();
    let cmd = gradle_command(project, sdk.as_ref(), &[&task], out).await?;
    Ok(exit_code(run_streaming(cmd, "gradlew", handle, out).await?))
}

pub async fn build_project(
    project: String,
    config: Option<BuildConfig>,
    on_event: Channel<TaskEvent>,
    state: &TaskState,
) -> AppResult<TaskResult> {
    let project = project_dir(&project)?;
    let config = config.unwrap_or_default();
    config.validate()?;

    let guard = state.begin()?;
    let started = Instant::now();
    let (out, forwarder) = TaskOutput::start(on_event);
    let result = build_steps(&project, &config, &guard.handle, &out).await;
    drop(out);
    let _ = forwarder.await;
    finish(result, started, None)
}

// ---------------------------------------------------------------------------
// Maintenance: clean, stop daemons
// ---------------------------------------------------------------------------

/// Runs one Gradle invocation as a task, with the same streaming and Stop as a build.
async fn run_gradle_task(
    project: String,
    args: &[&str],
    stage: &str,
    on_event: Channel<TaskEvent>,
    state: &TaskState,
) -> AppResult<TaskResult> {
    let project = project_dir(&project)?;
    let guard = state.begin()?;
    let started = Instant::now();
    let (out, forwarder) = TaskOutput::start(on_event);
    let result = async {
        out.stage(stage);
        shell_env::get().await;
        let sdk = sdk::locate(Some(&project)).ok();
        let cmd = gradle_command(&project, sdk.as_ref(), args, &out).await?;
        Ok(exit_code(
            run_streaming(cmd, "gradlew", &guard.handle, &out).await?,
        ))
    }
    .await;
    drop(out);
    let _ = forwarder.await;
    finish(result, started, None)
}

/// `gradlew clean`: deletes the build directories of every module.
pub async fn clean_project(
    project: String,
    on_event: Channel<TaskEvent>,
    state: &TaskState,
) -> AppResult<TaskResult> {
    run_gradle_task(project, &["clean"], "clean", on_event, state).await
}

/// Whatever the user has typed.
pub async fn run_arguments(
    project: String,
    arguments: Vec<String>,
    on_event: Channel<TaskEvent>,
    state: &TaskState,
) -> AppResult<TaskResult> {
    let args: Vec<&str> = arguments.iter().map(String::as_str).collect();
    run_gradle_task(project, &args, "", on_event, state).await
}

/// `gradlew --stop`: stops the Gradle daemons of this Gradle version, freeing their memory.
pub async fn stop_gradle_daemons(
    project: String,
    on_event: Channel<TaskEvent>,
    state: &TaskState,
) -> AppResult<TaskResult> {
    run_gradle_task(
        project,
        &["--stop"],
        tr!("остановка Gradle daemon", "stopping the Gradle daemon"),
        on_event,
        state,
    )
    .await
}

// ---------------------------------------------------------------------------
// Packaging: build distributable files and collect them in one folder
// ---------------------------------------------------------------------------

/// The stage of a run after the build.
pub fn launching() -> &'static str {
    tr!("Запуск приложения", "Launching the app")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PackageVariant {
    /// Debug APK.
    Debug,
    /// Release APK and AAB.
    Release,
}

impl PackageVariant {
    fn name(self) -> &'static str {
        match self {
            PackageVariant::Debug => "debug",
            PackageVariant::Release => "release",
        }
    }
}

fn files_with_extension(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|e| e == extension))
        .collect();
    files.sort();
    files
}

/// `versionName` from the APK metadata, reduced to characters that are safe in a file name.
fn version_name(project: &Path, config: &BuildConfig) -> Option<String> {
    let text = std::fs::read_to_string(config.output_metadata_path(project)).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    let version = json.get("elements")?.get(0)?.get("versionName")?.as_str()?;
    let safe: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    (!safe.is_empty()).then_some(safe)
}

#[derive(Debug)]
struct Artifacts {
    dir: PathBuf,
    unsigned: bool,
}

/// AGP names an APK built without a signing config `app-release-unsigned.apk`.
fn is_unsigned_apk(path: &Path) -> bool {
    path.file_stem()
        .is_some_and(|stem| stem.to_string_lossy().ends_with("-unsigned"))
}

/// Copies the built APK/AAB files to `<project>/dist/<variant>`, replacing what was there.
/// A single file gets a readable name (`MyApp-1.2-release.apk`); split APKs keep theirs.
fn collect_artifacts(
    project: &Path,
    config: &BuildConfig,
    out: &TaskOutput,
) -> AppResult<Artifacts> {
    let outputs = config.outputs_dir(project);
    let sources = [
        ("apk", files_with_extension(&config.apk_dir(project), "apk")),
        (
            "aab",
            files_with_extension(&config.bundle_dir(project), "aab"),
        ),
    ];
    let variant = config.variant();
    if sources.iter().all(|(_, files)| files.is_empty()) {
        return Err(AppError::Gradle(trf!(
            "сборка прошла, но в {} нет ни APK, ни AAB для варианта «{variant}»",
            "the build succeeded, but {} has neither an APK nor an AAB for the variant \
                 “{variant}”",
            outputs.display()
        )));
    }

    let dest = project.join(ARTIFACTS_DIR).join(&variant);
    std::fs::create_dir_all(&dest)?;
    // Keeps the packages out of git without touching the project's own .gitignore.
    let ignore = dest.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(&ignore, "*\n")?;
    }
    for extension in ["apk", "aab"] {
        for stale in files_with_extension(&dest, extension) {
            std::fs::remove_file(stale)?;
        }
    }

    let project_name = project
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "app".into());
    let mut base_name = match version_name(project, config) {
        Some(version) => format!("{project_name}-{version}-{variant}"),
        None => format!("{project_name}-{variant}"),
    };
    // The AAB's own name never tells, but it shares the variant's signing config with the APK.
    let unsigned = sources[0].1.iter().any(|apk| is_unsigned_apk(apk));
    if unsigned {
        base_name.push_str("-unsigned");
    }

    for (extension, files) in sources {
        for source in &files {
            let name = if files.len() == 1 {
                format!("{base_name}.{extension}")
            } else {
                source
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            };
            let target = dest.join(&name);
            let bytes = std::fs::copy(source, &target)?;
            out.info(trf!(
                "{} ({:.1} МБ)",
                "{} ({:.1} MB)",
                target.display(),
                bytes as f64 / (1024.0 * 1024.0)
            ));
        }
    }
    Ok(Artifacts {
        dir: dest,
        unsigned,
    })
}

async fn package_steps(
    project: &Path,
    variant: PackageVariant,
    config: BuildConfig,
    handle: &TaskHandle,
    out: &TaskOutput,
    artifacts: &mut Option<Artifacts>,
) -> AppResult<i32> {
    let config = BuildConfig {
        build_type: variant.name().into(),
        ..config
    };
    config.validate()?;
    let mut tasks = vec![config.task("assemble")];
    if variant == PackageVariant::Release {
        tasks.push(config.task("bundle"));
    }
    out.stage(tasks.join(" "));
    shell_env::get().await;
    let sdk = sdk::locate(Some(project)).ok();
    let args: Vec<&str> = tasks.iter().map(String::as_str).collect();
    let cmd = gradle_command(project, sdk.as_ref(), &args, out).await?;
    let code = exit_code(run_streaming(cmd, "gradlew", handle, out).await?);
    if code != 0 {
        return Ok(code);
    }

    out.stage(tr!("копирование файлов", "copying files"));
    out.info(tr!("Готовые файлы:", "Finished files:"));
    *artifacts = Some(collect_artifacts(project, &config, out)?);
    Ok(0)
}

/// Builds a debug APK, or a release APK plus AAB, and collects the files in `dist/<variant>`.
pub async fn package_project(
    project: String,
    variant: PackageVariant,
    config: Option<BuildConfig>,
    on_event: Channel<TaskEvent>,
    state: &TaskState,
) -> AppResult<TaskResult> {
    let project = project_dir(&project)?;
    let config = config.unwrap_or_default();
    let guard = state.begin()?;
    let started = Instant::now();
    let (out, forwarder) = TaskOutput::start(on_event);
    let mut artifacts = None;
    let handle = &guard.handle;
    let result = package_steps(&project, variant, config, handle, &out, &mut artifacts).await;
    drop(out);
    let _ = forwarder.await;
    let mut result = finish(result, started, None)?;
    if let Some(artifacts) = artifacts {
        result.output_dir = Some(artifacts.dir.to_string_lossy().into_owned());
        result.unsigned = artifacts.unsigned;
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// Run
// ---------------------------------------------------------------------------

fn is_valid_serial(serial: &str) -> bool {
    // A phone on Wi-Fi may be called `adb-R58M-vWgJpq (2)._adb-tls-connect._tcp`.
    let found = serial.strip_suffix(WIRELESS);
    let numbered = found.and_then(|name| name.strip_suffix(')')?.rsplit_once(" ("));
    let plain = match numbered {
        Some((name, number)) if number.chars().all(|c| c.is_ascii_digit()) => name,
        _ => serial,
    };
    !plain.is_empty()
        && !plain.starts_with('-')
        && plain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".:_-[]%".contains(c))
}

fn is_valid_application_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._".contains(c))
}

/// Reads `applicationId` from the metadata AGP writes next to the APK.
pub(super) fn read_application_id(project: &Path, config: &BuildConfig) -> AppResult<String> {
    let path = config.output_metadata_path(project);
    let text = std::fs::read_to_string(&path).map_err(|e| {
        AppError::Gradle(trf!(
            "не удалось прочитать {}: {e}. Модуль «{}» должен быть Android-приложением, а \
             вариант «{}» — существовать. Выберите их кнопкой слева от Run",
            "could not read {}: {e}. The module “{}” must be an Android app, and the \
                 variant “{}” must exist. Choose them with the button to the left of Run",
            path.display(),
            config.module,
            config.variant()
        ))
    })?;
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| AppError::Gradle(format!("{}: {e}", path.display())))?;
    let id = json
        .get("applicationId")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if !is_valid_application_id(id) {
        return Err(AppError::Gradle(trf!(
            "в {} нет корректного applicationId",
            "{} has no valid applicationId",
            path.display()
        )));
    }
    Ok(id.to_string())
}

const LAUNCHER: &str = "android.intent.category.LAUNCHER";

/// Picks the app's own launcher activity from `cmd package query-activities --brief`.
/// Debug builds may contain more than one: LeakCanary adds its own icon.
fn launcher_component(output: &str, application_id: &str) -> Option<String> {
    let components: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| {
            line.strip_prefix(application_id)
                .and_then(|rest| rest.strip_prefix('/'))
                .is_some_and(|class| {
                    !class.is_empty()
                        && class
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || "._$".contains(c))
                })
        })
        .collect();
    components
        .iter()
        .find(|c| !c.contains("/leakcanary."))
        .or(components.first())
        .map(|c| c.to_string())
}

/// Runs `adb shell` and returns its combined output, and whether adb itself succeeded.
async fn adb_shell(sdk: &Sdk, serial: &str, args: &[&str]) -> AppResult<(bool, String)> {
    let mut cmd = command(&sdk.adb);
    cmd.args(["-s", serial, "shell"]).args(args);
    let output = run_capture(cmd, "adb", Duration::from_secs(30)).await?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status.success(), text))
}

async fn launch_app(
    sdk: &Sdk,
    serial: &str,
    application_id: &str,
    out: &TaskOutput,
) -> AppResult<()> {
    let query = [
        "cmd",
        "package",
        "query-activities",
        "--brief",
        "-c",
        LAUNCHER,
        application_id,
    ];
    let (_, found) = adb_shell(sdk, serial, &query).await?;

    let component;
    let (args, failures): (Vec<&str>, &[&str]) = match launcher_component(&found, application_id) {
        Some(name) => {
            // Quoted for the device's shell: names of nested classes contain `$`.
            component = format!("'{name}'");
            (
                vec![
                    "am",
                    "start",
                    "-n",
                    &component,
                    "-a",
                    "android.intent.action.MAIN",
                    "-c",
                    LAUNCHER,
                ],
                &["Error:", "Error type"],
            )
        }
        // Android before 7 has no such query; monkey starts whatever launcher activity it finds.
        None => (
            vec!["monkey", "-p", application_id, "-c", LAUNCHER, "1"],
            &["monkey aborted", "No activities found"],
        ),
    };
    out.info(format!("> adb -s {serial} shell {}", args.join(" ")));
    let (ok, text) = adb_shell(sdk, serial, &args).await?;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        out.line(crate::backend::process::Stream::Stdout, line.trim_end());
    }
    // Both programs may exit with 0 even when nothing was started.
    // A complaint begins a line; the name of the activity, printed too, may have any words.
    let complains = |line: &str| failures.iter().any(|f| line.trim_start().starts_with(f));
    if !ok || text.lines().any(complains) {
        return Err(AppError::Adb(trf!(
            "не удалось запустить {application_id}: нет launcher-activity или устройство недоступно",
            "could not launch {application_id}: there is no launcher activity, or the \
                 device is unavailable"
        )));
    }
    Ok(())
}

async fn run_steps(
    project: &Path,
    target: RunTarget,
    config: &BuildConfig,
    handle: &TaskHandle,
    out: &TaskOutput,
    deployed_to: &mut Option<String>,
) -> AppResult<i32> {
    shell_env::get().await;
    let sdk = sdk::locate(Some(project))?;

    let serial = match target {
        RunTarget::Device { serial } => {
            if !is_valid_serial(&serial) {
                return Err(AppError::InvalidArgument(trf!(
                    "serial «{serial}»",
                    "serial “{serial}”"
                )));
            }
            serial
        }
        RunTarget::Avd { name } => {
            out.info(format!("> emulator -avd {name}"));
            let progress = out.clone();
            let label = name.clone();
            boot_avd(&sdk, &name, Some(handle), move |event| {
                let stage = match event.stage {
                    BootStage::Launching => tr!("запуск", "starting"),
                    BootStage::WaitingForDevice => {
                        tr!("ожидание устройства", "waiting for the device")
                    }
                    BootStage::Booting => tr!("загрузка Android", "Android is booting"),
                    BootStage::Ready => tr!("готов", "ready"),
                };
                progress.stage(trf!(
                    "Эмулятор {label}: {stage}, {} с",
                    "Emulator {label}: {stage}, {} s",
                    event.elapsed_secs
                ));
            })
            .await
            .inspect(|serial| {
                out.info(trf!(
                    "Эмулятор {name} загружен: {serial}",
                    "Emulator {name} has booted: {serial}"
                ))
            })?
        }
    };
    *deployed_to = Some(serial.clone());
    handle.check()?;

    let task = config.task("install");
    out.stage(task.clone());
    let mut cmd = gradle_command(project, Some(&sdk), &[&task], out).await?;
    cmd.env("ANDROID_SERIAL", &serial);
    let code = exit_code(run_streaming(cmd, "gradlew", handle, out).await?);
    if code != 0 {
        return Ok(code);
    }

    handle.check()?;
    out.stage(launching());
    let application_id = read_application_id(project, config)?;
    launch_app(&sdk, &serial, &application_id, out).await?;
    out.info(trf!(
        "Приложение {application_id} запущено на {serial}",
        "{application_id} is running on {serial}"
    ));
    Ok(0)
}

pub async fn run_project(
    project: String,
    target: RunTarget,
    config: Option<BuildConfig>,
    on_event: Channel<TaskEvent>,
    state: &TaskState,
) -> AppResult<TaskResult> {
    let project = project_dir(&project)?;
    let config = config.unwrap_or_default();
    config.validate()?;

    let guard = state.begin()?;
    let started = Instant::now();
    let (out, forwarder) = TaskOutput::start(on_event);
    let mut serial = None;
    let result = run_steps(&project, target, &config, &guard.handle, &out, &mut serial).await;
    drop(out);
    let _ = forwarder.await;
    finish(result, started, serial)
}

/// A failed build is a normal outcome (`success: false`), cancellation too.
/// Only failures to run the task at all are returned as errors.
pub(super) fn finish(
    result: AppResult<i32>,
    started: Instant,
    serial: Option<String>,
) -> AppResult<TaskResult> {
    let duration_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(code) => Ok(TaskResult {
            success: code == 0,
            cancelled: false,
            exit_code: Some(code),
            duration_ms,
            serial,
            output_dir: None,
            unsigned: false,
        }),
        Err(AppError::Cancelled) => Ok(TaskResult {
            success: false,
            cancelled: true,
            exit_code: None,
            duration_ms,
            serial,
            output_dir: None,
            unsigned: false,
        }),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_targets_app_debug() {
        let config = BuildConfig::default();
        assert_eq!(config.task("assemble"), ":app:assembleDebug");
        assert_eq!(config.task("install"), ":app:installDebug");
        assert_eq!(
            config.output_metadata_path(Path::new("p")),
            Path::new("p/app/build/outputs/apk/debug/output-metadata.json")
        );
        let flavored = BuildConfig {
            module: ":mobile:app".into(),
            folder: Some("p/apps/mobile".into()),
            flavor: "demoFree".into(),
            build_type: "release".into(),
        };
        assert_eq!(flavored.task("bundle"), ":mobile:app:bundleDemoFreeRelease");
        let project = Path::new("p");
        assert_eq!(
            flavored.apk_dir(project),
            Path::new("p/apps/mobile/build/outputs/apk/demoFree/release")
        );
        assert_eq!(
            flavored.bundle_dir(project),
            Path::new("p/apps/mobile/build/outputs/bundle/demoFreeRelease")
        );
    }

    #[test]
    fn config_rejects_anything_that_is_not_an_identifier() {
        let bad = |module: &str, variant: &str| {
            BuildConfig {
                module: module.into(),
                build_type: variant.into(),
                ..Default::default()
            }
            .validate()
            .is_err()
        };
        assert!(bad("app --init-script x", "debug"));
        assert!(bad("app", "debug;rm"));
        assert!(bad("", "debug"));
        assert!(bad("-app", "debug"));
        assert!(!bad("feature:login", "release"));
        let flavor = |flavor: &str| BuildConfig {
            flavor: flavor.into(),
            ..Default::default()
        };
        assert!(flavor("demo free").validate().is_err());
        assert!(flavor("demoFree").validate().is_ok());
    }

    /// End-to-end checks of the task pipeline against a stand-in `gradlew` script.
    #[cfg(unix)]
    mod pipeline {
        use std::sync::{Arc, Mutex};

        use crate::backend::events::Channel;

        use super::super::*;

        const FAKE_GRADLEW: &str = r#"#!/bin/sh
echo "fake gradle $@"
echo "w: something deprecated" >&2
if [ -f slow.flag ]; then
  sleep 300 &
  echo $! > child.pid
  echo "started child"
  wait
fi
if [ -f fail.flag ]; then
  echo "FAILURE: Build failed with an exception."
  exit 3
fi
case "$*" in
  *assembleRelease*)
    mkdir -p app/build/outputs/apk/release app/build/outputs/bundle/release
    if [ -f signed.flag ]; then apk=app-release.apk; else apk=app-release-unsigned.apk; fi
    echo apk > "app/build/outputs/apk/release/$apk"
    echo '{"applicationId":"com.example","elements":[{"versionName":"1.2 beta"}]}' > app/build/outputs/apk/release/output-metadata.json
    case "$*" in *bundleRelease*) echo aab > app/build/outputs/bundle/release/app-release.aab ;; esac
    ;;
esac
echo "BUILD SUCCESSFUL in 1s"
"#;

        fn fake_project(name: &str, flags: &[&str]) -> PathBuf {
            let dir =
                std::env::temp_dir().join(format!("studiolite-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("gradlew"), FAKE_GRADLEW).unwrap();
            for flag in flags {
                std::fs::write(dir.join(flag), "").unwrap();
            }
            dir
        }

        /// A channel that records every event as JSON text.
        fn recording_channel() -> (Channel<TaskEvent>, Arc<Mutex<Vec<String>>>) {
            let events = Arc::new(Mutex::new(Vec::new()));
            let sink = events.clone();
            let channel = Channel::new(move |event: TaskEvent| {
                let json = serde_json::to_string(&event).unwrap();
                sink.lock().unwrap().push(json);
            });
            (channel, events)
        }

        async fn run_build(project: &Path, state: &TaskState) -> (AppResult<TaskResult>, String) {
            let (channel, events) = recording_channel();
            let guard = state.begin().unwrap();
            let started = Instant::now();
            let (out, forwarder) = TaskOutput::start(channel);
            let result = build_steps(project, &BuildConfig::default(), &guard.handle, &out).await;
            drop(out);
            forwarder.await.unwrap();
            let log = events.lock().unwrap().join("\n");
            (finish(result, started, None), log)
        }

        #[tokio::test]
        async fn streams_output_and_reports_success() {
            let project = fake_project("ok", &[]);
            let state = TaskState::default();
            let (result, log) = run_build(&project, &state).await;
            let result = result.unwrap();
            assert!(result.success && !result.cancelled);
            assert_eq!(result.exit_code, Some(0));
            assert!(
                log.contains(r#""type":"stage","label":":app:assembleDebug""#),
                "{log}"
            );
            assert!(
                log.contains("fake gradle :app:assembleDebug --console=plain"),
                "{log}"
            );
            assert!(
                log.contains(r#""stream":"stderr","text":"w: something deprecated""#),
                "{log}"
            );
            assert!(log.contains("BUILD SUCCESSFUL"), "{log}");
            // The slot is free again once the task is over.
            assert!(state.begin().is_ok());
        }

        #[tokio::test]
        async fn release_package_collects_apk_and_aab_in_dist() {
            check_release_package("package", &["signed.flag"], "").await;
        }

        #[tokio::test]
        async fn unsigned_release_package_says_so() {
            check_release_package("unsigned", &[], "-unsigned").await;
        }

        async fn check_release_package(name: &str, flags: &[&str], suffix: &str) {
            let project = fake_project(name, flags);
            let stale = project.join("dist").join("release");
            std::fs::create_dir_all(&stale).unwrap();
            std::fs::write(stale.join("old.apk"), "old").unwrap();

            let (channel, events) = recording_channel();
            let state = TaskState::default();
            let guard = state.begin().unwrap();
            let (out, forwarder) = TaskOutput::start(channel);
            let mut artifacts = None;
            let code = package_steps(
                &project,
                PackageVariant::Release,
                BuildConfig::default(),
                &guard.handle,
                &out,
                &mut artifacts,
            )
            .await
            .unwrap();
            drop(out);
            forwarder.await.unwrap();

            assert_eq!(code, 0);
            let log = events.lock().unwrap().join("\n");
            assert!(
                log.contains(":app:assembleRelease :app:bundleRelease --console=plain"),
                "{log}"
            );
            let Artifacts { dir, unsigned } = artifacts.unwrap();
            assert_eq!(unsigned, !suffix.is_empty());
            assert_eq!(dir, project.join("dist").join("release"));
            let mut names: Vec<String> = std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            let project_name = project.file_name().unwrap().to_string_lossy();
            assert_eq!(
                names,
                vec![
                    ".gitignore".to_string(),
                    format!("{project_name}-1.2_beta-release{suffix}.aab"),
                    format!("{project_name}-1.2_beta-release{suffix}.apk"),
                ]
            );
        }

        #[tokio::test]
        async fn reports_a_failed_build_with_its_exit_code() {
            let project = fake_project("fail", &["fail.flag"]);
            let (result, log) = run_build(&project, &TaskState::default()).await;
            let result = result.unwrap();
            assert!(!result.success && !result.cancelled);
            assert_eq!(result.exit_code, Some(3));
            assert!(log.contains("FAILURE: Build failed"), "{log}");
        }

        #[tokio::test]
        async fn refuses_a_second_task_and_a_project_without_gradlew() {
            let state = TaskState::default();
            let _first = state.begin().unwrap();
            assert!(matches!(state.begin(), Err(AppError::TaskAlreadyRunning)));

            let project = fake_project("nogradlew", &[]);
            std::fs::remove_file(project.join("gradlew")).unwrap();
            let (result, _) = run_build(&project, &TaskState::default()).await;
            assert!(matches!(result, Err(AppError::GradlewNotFound)));
        }

        #[tokio::test]
        async fn stop_kills_the_whole_process_tree() {
            let project = fake_project("slow", &["slow.flag"]);
            let state = Arc::new(TaskState::default());
            assert!(!state.cancel_current(), "nothing to stop yet");

            let pid_file = project.join("child.pid");
            let stopper = {
                let state = state.clone();
                let pid_file = pid_file.clone();
                tokio::spawn(async move {
                    // Wait until the script has started its grandchild, then press Stop.
                    for _ in 0..100 {
                        if pid_file.is_file() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    assert!(state.cancel_current());
                })
            };

            let started = Instant::now();
            let (result, _) = run_build(&project, &state).await;
            stopper.await.unwrap();
            let result = result.unwrap();
            assert!(result.cancelled && !result.success);
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "stop must not wait for the task"
            );

            let child: libc::pid_t = std::fs::read_to_string(&pid_file)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(
                !crate::backend::process::is_alive(child),
                "grandchild `sleep` survived Stop"
            );
        }
    }

    #[test]
    fn launches_the_apps_own_activity() {
        let query = "2 activities found:\n  Activity #0:\n    priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false\n    com.example/leakcanary.internal.activity.LeakLauncherActivity\n  Activity #1:\n    priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false\n    com.example/.MainActivity\n";
        assert_eq!(
            launcher_component(query, "com.example").as_deref(),
            Some("com.example/.MainActivity")
        );
        assert_eq!(
            launcher_component("com.example/com.other.Main$Inner\r\n", "com.example").as_deref(),
            Some("com.example/com.other.Main$Inner")
        );
        assert_eq!(
            launcher_component("No activities found", "com.example"),
            None
        );
        assert_eq!(
            launcher_component("com.example/.A'; reboot", "com.example"),
            None
        );
        assert_eq!(
            launcher_component("com.example.other/.Main", "com.example"),
            None
        );
    }

    #[test]
    fn validates_serials_and_application_ids() {
        assert!(is_valid_serial("emulator-5554"));
        assert!(is_valid_serial("192.168.1.20:5555"));
        assert!(!is_valid_serial("-s"));
        assert!(!is_valid_serial("a b"));
        let wireless = "adb-R58M-vWgJpq (2)._adb-tls-connect._tcp";
        assert!(is_valid_serial(wireless));
        assert!(!is_valid_serial(&wireless.replace("2", "2;x")));
        assert!(is_valid_application_id("com.example.app_dev"));
        assert!(!is_valid_application_id("com.example; reboot"));
    }
}
