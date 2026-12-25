//! Where the programs StudioLite needs are: chosen in the settings or found in the usual places.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use crate::backend::error::{AppError, AppResult};
use crate::backend::shell_env::{self, ShellEnv};
use crate::backend::{chat, gradle, sdk};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Place {
    Sdk,
    Adb,
    Emulator,
    /// The folder with virtual devices.
    Avds,
    Java,
    /// Gradle's own folder: downloads and caches.
    GradleHome,
    Git,
    Chat,
}

impl Place {
    pub const ALL: [Self; 8] = [
        Self::Sdk,
        Self::Java,
        Self::Git,
        Self::Adb,
        Self::Emulator,
        Self::Avds,
        Self::GradleHome,
        Self::Chat,
    ];

    pub fn is_folder(self) -> bool {
        matches!(self, Self::Sdk | Self::Avds | Self::Java | Self::GradleHome)
    }
}

/// As typed by the user; a place that is not here is looked for.
pub type Paths = BTreeMap<Place, String>;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// The user's choice, as it will be used.
    Chosen(String),
    /// Found without the user's help, and how.
    Found(String, &'static str),
    Missing(&'static str),
    Wrong(String),
}

static CURRENT: RwLock<Paths> = RwLock::new(BTreeMap::new());

pub fn set(paths: Paths) {
    *CURRENT.write().unwrap() = paths;
}

pub fn current() -> Paths {
    CURRENT.read().unwrap().clone()
}

/// The path from the settings, if there is one.
pub fn chosen(place: Place) -> AppResult<Option<PathBuf>> {
    chosen_in(&current(), place)
}

pub fn chosen_in(paths: &Paths, place: Place) -> AppResult<Option<PathBuf>> {
    let text = paths.get(&place).map_or("", String::as_str);
    if clean(text).is_empty() {
        return Ok(None);
    }
    resolve(place, text).map(Some).map_err(AppError::Setting)
}

/// Without the quotes that Explorer's "Copy as path" adds.
fn clean(text: &str) -> &str {
    text.trim().trim_matches(['"', '\'']).trim()
}

pub fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// What the user meant: the folder one level up or down is understood too.
fn resolve(place: Place, text: &str) -> Result<PathBuf, String> {
    let text = clean(text);
    let home = text.strip_prefix('~').filter(|rest| {
        // `~name` is another user's folder.
        rest.is_empty() || rest.starts_with(['/', '\\'])
    });
    let path = match (home, std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(text),
    };
    if !path.is_absolute() {
        return Err(tr!("нужен полный путь", "a full path is needed").into());
    }
    if !path.exists() {
        return Err(trf!(
            "пути не существует: {}",
            "the path does not exist: {}",
            path.display()
        ));
    }
    let program = |name: &str, folders: &[&str]| {
        let inside = folders
            .iter()
            .map(|folder| path.join(folder).join(exe(name)));
        let file = std::iter::once(path.clone()).chain(inside);
        let file = file.into_iter().find(|file| file.is_file());
        let file = file.ok_or(trf!(
            "в этой папке нет {}",
            "this folder has no {}",
            exe(name)
        ))?;
        if is_executable(&file) {
            Ok(file)
        } else {
            Err(tr!(
                "этот файл не запускается: это не программа",
                "this file cannot be run: it is not a program"
            )
            .into())
        }
    };
    match place {
        Place::Sdk => {
            let up = path.parent().map(Path::to_path_buf);
            let found = std::iter::once(path).chain(up).find(|dir| is_sdk(dir));
            found.ok_or(
                tr!(
                    "это не Android SDK: внутри нет platform-tools или platforms",
                    "this is not an Android SDK: it has no platform-tools or platforms inside"
                )
                .into(),
            )
        }
        Place::Java => {
            let up = path.ancestors().skip(1).take(2).map(Path::to_path_buf);
            // Android Studio carries a JDK, on macOS each is wrapped in one more folder.
            let down = [
                "Contents/Home",
                "jbr",
                "jbr/Contents/Home",
                "Contents/jbr/Contents/Home",
            ];
            let down = down.iter().map(|folder| path.join(folder));
            let mut all = std::iter::once(path.clone()).chain(down).chain(up);
            all.find(|dir| gradle::is_java_home(dir)).ok_or(trf!(
                "это не JDK: внутри нет bin/{}",
                "this is not a JDK: it has no bin/{} inside",
                exe("java")
            ))
        }
        Place::Adb => program("adb", &["", "platform-tools"]),
        Place::Emulator => program("emulator", &["", "emulator"]),
        Place::Git => program("git", &["", "cmd", "bin"]),
        Place::Avds | Place::GradleHome if !path.is_dir() => Err(tr!(
            "нужна папка, а это файл",
            "a folder is needed, and this is a file"
        )
        .into()),
        Place::Avds if path.join("avd").is_dir() => Ok(path.join("avd")),
        Place::Avds | Place::GradleHome => Ok(path),
        Place::Chat => Ok(path),
    }
}

fn is_sdk(dir: &Path) -> bool {
    let parts = ["platform-tools", "platforms", "build-tools"];
    parts.iter().any(|part| dir.join(part).is_dir())
}

#[cfg(unix)]
fn is_executable(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.metadata()
        .is_ok_and(|data| data.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_file: &Path) -> bool {
    true
}

// --- git --------------------------------------------------------------------------------------

fn find_git() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<PathBuf> = std::env::split_paths(&path).collect();
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(var).map(PathBuf::from) {
                folders.push(base.join("Git").join("cmd"));
                folders.push(base.join("Programs").join("Git").join("cmd"));
            }
        }
    } else {
        let usual = ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"];
        folders.extend(usual.map(PathBuf::from));
    }
    let mut files = folders.into_iter().map(|dir| dir.join(exe("git")));
    files.find(|file| file.is_file())
}

/// The git to run.
pub fn git() -> PathBuf {
    match chosen(Place::Git) {
        Ok(Some(path)) => path,
        Ok(None) => find_git().unwrap_or("git".into()),
        // Fails to start, and the message names the path.
        Err(_) => current().remove(&Place::Git).unwrap_or_default().into(),
    }
}

// --- folders ----------------------------------------------------------------------------------

fn find_avds(env: &ShellEnv) -> Option<(PathBuf, &'static str)> {
    let var = |name: &str| env.var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let usual = || Some(std::env::home_dir()?.join(".android").join("avd"));
    let places = [
        (var("ANDROID_AVD_HOME"), "ANDROID_AVD_HOME"),
        (
            var("ANDROID_USER_HOME").map(|dir| dir.join("avd")),
            "ANDROID_USER_HOME",
        ),
        (usual(), tr!("стандартный путь", "the default path")),
    ];
    let mut places = places
        .into_iter()
        .filter_map(|(dir, how)| Some((dir?, how)));
    places.find(|(dir, _)| dir.is_dir())
}

fn find_gradle_home(env: &ShellEnv) -> Option<(PathBuf, &'static str)> {
    let var = env.var("GRADLE_USER_HOME").filter(|v| !v.is_empty());
    let usual = || {
        Some((
            std::env::home_dir()?.join(".gradle"),
            tr!("стандартный путь", "the default path"),
        ))
    };
    var.map(|dir| (dir.into(), "GRADLE_USER_HOME"))
        .or_else(usual)
}

// --- all of them ------------------------------------------------------------------------------

/// What every place would be with these settings.
pub async fn check(paths: Paths, project: Option<String>) -> BTreeMap<Place, Status> {
    let env = shell_env::get().await;
    let work = move || {
        let status = |place| (place, check_one(place, &paths, project.as_deref(), env));
        Place::ALL.into_iter().map(status).collect()
    };
    tokio::task::spawn_blocking(work).await.unwrap_or_default()
}

fn check_one(place: Place, paths: &Paths, project: Option<&str>, env: &ShellEnv) -> Status {
    let shown = |path: &Path| path.to_string_lossy().into_owned();
    if place == Place::Chat {
        let typed = clean(paths.get(&place).map_or("", String::as_str));
        return match chat::chat_check(typed) {
            Ok(path) if typed.is_empty() => {
                Status::Found(path, tr!("в обычном месте", "in the usual place"))
            }
            Ok(_) => Status::Chosen(typed.into()),
            Err(_) if typed.is_empty() => Status::Missing(tr!(
                "не найдена, чат работать не будет",
                "not found, chat will not work"
            )),
            Err(AppError::ChatCliNotFound(_)) => {
                Status::Wrong(tr!("такой программы нет", "there is no such program").into())
            }
            Err(e) => Status::Wrong(e.to_string()),
        };
    }
    match chosen_in(paths, place) {
        Ok(Some(path)) => return Status::Chosen(shown(&path)),
        Err(AppError::Setting(problem)) => return Status::Wrong(problem),
        Err(e) => return Status::Wrong(e.to_string()),
        Ok(None) => {}
    }
    let sdk = || {
        // A mistake in another field is reported there.
        let mut paths = paths.clone();
        for place in [Place::Sdk, Place::Adb, Place::Emulator] {
            if chosen_in(&paths, place).is_err() {
                paths.remove(&place);
            }
        }
        let dir = project.map(Path::new);
        sdk::locate_in(&paths, dir).ok()
    };
    let (found, missing) = match place {
        Place::Sdk => (
            sdk().and_then(|sdk| Some((sdk.root?, sdk.source))),
            tr!(
                "не найден: запуск на устройствах работать не будет",
                "not found: running on devices will not work"
            ),
        ),
        Place::Adb => (
            sdk().map(|sdk| (sdk.adb, tr!("из Android SDK", "from the Android SDK"))),
            tr!(
                "не найден: установите platform-tools в SDK Manager",
                "not found: install platform-tools in the SDK Manager"
            ),
        ),
        Place::Emulator => (
            sdk().and_then(|sdk| {
                Some((sdk.emulator?, tr!("из Android SDK", "from the Android SDK")))
            }),
            tr!(
                "не найден: нужен только для эмуляторов",
                "not found: only needed for emulators"
            ),
        ),
        Place::Avds => (
            find_avds(env),
            tr!(
                "не найдена: эмуляторов пока нет",
                "not found: there are no emulators yet"
            ),
        ),
        Place::Java => (
            gradle::find_java(env),
            tr!(
                "не найдена: сборка работать не будет",
                "not found: builds will not work"
            ),
        ),
        Place::GradleHome => (find_gradle_home(env), tr!("не найдена", "not found")),
        Place::Git => (
            find_git().map(|path| (path, tr!("в обычном месте", "in the usual place"))),
            tr!(
                "не найден: граф, статусы и авторы строк работать не будут",
                "not found: the graph, statuses and line authors will not work"
            ),
        ),
        Place::Chat => (None, ""),
    };
    match found {
        Some((path, how)) => Status::Found(shown(&path), how),
        None => Status::Missing(missing),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn program(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
    }

    #[test]
    fn understands_what_was_meant() {
        let root = std::env::temp_dir().join(format!("studiolite-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sdk = root.join("My Sdk");
        program(&sdk.join("platform-tools/adb"));
        program(&root.join("studio/jbr/bin/java"));
        std::fs::create_dir_all(root.join(".android/avd")).unwrap();
        std::fs::write(root.join("text"), "").unwrap();
        let get = |place, path: &str| resolve(place, &root.join(path).to_string_lossy());

        assert_eq!(get(Place::Sdk, "My Sdk"), Ok(sdk.clone()));
        assert_eq!(get(Place::Sdk, "My Sdk/platform-tools"), Ok(sdk.clone()));
        let quoted = format!(" \"{}\" ", sdk.display());
        assert_eq!(resolve(Place::Sdk, &quoted), Ok(sdk.clone()));
        let adb = Ok(sdk.join("platform-tools/adb"));
        assert_eq!(get(Place::Adb, "My Sdk/platform-tools/adb"), adb);
        assert_eq!(get(Place::Adb, "My Sdk"), adb);
        let jbr = Ok(root.join("studio/jbr"));
        for path in [
            "studio",
            "studio/jbr",
            "studio/jbr/bin",
            "studio/jbr/bin/java",
        ] {
            assert_eq!(get(Place::Java, path), jbr);
        }
        assert_eq!(get(Place::Avds, ".android"), Ok(root.join(".android/avd")));
        let wrong = [
            (Place::Sdk, "studio"),
            (Place::Java, "My Sdk"),
            (Place::Git, "text"),
            (Place::Git, "studio"),
            (Place::GradleHome, "text"),
            (Place::Avds, "gone"),
        ];
        for (place, path) in wrong {
            assert!(get(place, path).is_err(), "{path}");
        }
        assert!(resolve(Place::Git, "bin/git").is_err());

        // The chosen SDK comes before any other, and a wrong one is not silently replaced.
        let mut paths = Paths::from([(Place::Sdk, sdk.to_string_lossy().into_owned())]);
        let found = sdk::locate_in(&paths, None).unwrap();
        assert_eq!((found.root, found.chosen), (Some(sdk.clone()), true));
        assert_eq!(found.adb, sdk.join("platform-tools/adb"));
        let env = ShellEnv::default();
        let adb = check_one(Place::Adb, &paths, None, &env);
        assert!(matches!(adb, Status::Found(_, "из Android SDK")));
        paths.insert(Place::Sdk, root.join("gone").to_string_lossy().into_owned());
        assert!(sdk::locate_in(&paths, None).is_err());
        assert!(matches!(
            check_one(Place::Sdk, &paths, None, &env),
            Status::Wrong(_)
        ));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
