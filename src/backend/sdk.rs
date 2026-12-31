use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::backend::error::{AppError, AppResult};
use crate::backend::fs::project_dir;
use crate::backend::paths::{self, Paths, Place, exe};
use crate::backend::shell_env;

pub struct Sdk {
    /// None if only adb is known, from the settings.
    pub root: Option<PathBuf>,
    pub adb: PathBuf,
    /// The emulator package is optional: a machine may only ever use physical devices.
    pub emulator: Option<PathBuf>,
    /// Where the path came from, for diagnostics.
    pub source: &'static str,
    /// The user has named the folder in the settings.
    pub chosen: bool,
}

/// `sdk.dir` from local.properties. Java properties escape `\` and `:` (`C\:\\Users\\me`).
pub fn sdk_dir_from_local_properties(project: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(project.join("local.properties")).ok()?;
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && !line.starts_with('!'))
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "sdk.dir").then(|| unescape_property(value.trim()))
        })
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn unescape_property(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn default_locations() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let home = std::env::home_dir();
    if cfg!(target_os = "macos") {
        if let Some(home) = &home {
            paths.push(home.join("Library").join("Android").join("sdk"));
        }
    } else if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            paths.push(PathBuf::from(local).join("Android").join("Sdk"));
        }
        if let Some(home) = &home {
            paths.push(
                home.join("AppData")
                    .join("Local")
                    .join("Android")
                    .join("Sdk"),
            );
        }
    } else {
        if let Some(home) = &home {
            paths.push(home.join("Android").join("Sdk"));
        }
        paths.push(PathBuf::from("/usr/lib/android-sdk"));
        paths.push(PathBuf::from("/opt/android-sdk"));
    }
    paths
}

/// Search order: the settings, ANDROID_HOME, ANDROID_SDK_ROOT, sdk.dir of the project, OS defaults.
pub fn locate(project: Option<&Path>) -> AppResult<Sdk> {
    locate_in(&paths::current(), project)
}

pub fn locate_in(paths: &Paths, project: Option<&Path>) -> AppResult<Sdk> {
    let chosen = paths::chosen_in(paths, Place::Sdk)?;
    let adb = paths::chosen_in(paths, Place::Adb)?;
    let emulator = paths::chosen_in(paths, Place::Emulator)?;
    let is_chosen = chosen.is_some();
    let candidates = match chosen {
        Some(dir) => vec![(tr!("настройки", "settings"), dir)],
        None => candidates(project),
    };
    let mut sdk_without_adb = false;
    for (source, root) in candidates {
        if !root.is_dir() {
            continue;
        }
        let own = || root.join("platform-tools").join(exe("adb"));
        let adb = adb.clone().unwrap_or_else(own);
        if !adb.is_file() {
            sdk_without_adb = true;
            continue;
        }
        let own = root.join("emulator").join(exe("emulator"));
        return Ok(Sdk {
            emulator: emulator.or_else(|| own.is_file().then_some(own)),
            adb,
            root: Some(root),
            source,
            chosen: is_chosen,
        });
    }
    if let Some(adb) = adb {
        return Ok(Sdk {
            root: None,
            adb,
            emulator,
            source: tr!("настройки", "settings"),
            chosen: false,
        });
    }
    Err(if sdk_without_adb {
        AppError::SdkToolMissing("platform-tools (adb)".into())
    } else {
        AppError::SdkNotFound
    })
}

fn candidates(project: Option<&Path>) -> Vec<(&'static str, PathBuf)> {
    let mut candidates = Vec::new();
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        // A program started from the Dock knows them only from the shell.
        if let Some(value) = shell_env::var(var).filter(|v| !v.is_empty()) {
            candidates.push((var, PathBuf::from(value)));
        }
    }
    if let Some(dir) = project.and_then(sdk_dir_from_local_properties) {
        candidates.push(("local.properties", dir));
    }
    for dir in default_locations() {
        candidates.push((tr!("стандартный путь", "the default path"), dir));
    }
    candidates
}

/// `project` is optional so devices can be listed before any project is open.
pub async fn locate_for(project: Option<&str>) -> AppResult<Sdk> {
    shell_env::get().await;
    let dir = project.and_then(|p| project_dir(p).ok());
    locate(dir.as_deref())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SdkInfo {
    pub path: Option<String>,
    pub adb: String,
    pub emulator: Option<String>,
    pub source: String,
}

pub async fn find_sdk(project: Option<String>) -> AppResult<SdkInfo> {
    let sdk = locate_for(project.as_deref()).await?;
    Ok(SdkInfo {
        path: sdk.root.map(|p| p.to_string_lossy().into_owned()),
        adb: sdk.adb.to_string_lossy().into_owned(),
        emulator: sdk.emulator.map(|p| p.to_string_lossy().into_owned()),
        source: sdk.source.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_windows_sdk_dir() {
        assert_eq!(
            unescape_property(r"C\:\\Users\\me\\AppData\\Local\\Android\\Sdk"),
            r"C:\Users\me\AppData\Local\Android\Sdk"
        );
        assert_eq!(
            unescape_property("/Users/me/Library/Android/sdk"),
            "/Users/me/Library/Android/sdk"
        );
    }
}
