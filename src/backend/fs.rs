use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::backend::config::{HIDDEN_DIRS, MAX_VIEW_BYTES};
use crate::backend::error::{AppError, AppResult};
use crate::backend::git;

/// Canonical project directory; every command resolves its `project` argument through this.
pub fn project_dir(project: &str) -> AppResult<PathBuf> {
    let path = dunce::canonicalize(project).map_err(|_| AppError::InvalidPath(project.into()))?;
    if !path.is_dir() {
        return Err(AppError::InvalidPath(project.into()));
    }
    Ok(path)
}

/// Resolves `path` and makes sure it stays inside the project.
pub fn path_in_project(project: &str, path: &str) -> AppResult<PathBuf> {
    let root = project_dir(project)?;
    let target = dunce::canonicalize(path).map_err(|_| AppError::InvalidPath(path.into()))?;
    if !target.starts_with(&root) {
        return Err(AppError::InvalidPath(path.into()));
    }
    Ok(target)
}

pub fn gradlew_path(project: &Path) -> PathBuf {
    project.join(if cfg!(windows) {
        "gradlew.bat"
    } else {
        "gradlew"
    })
}

#[derive(Debug, Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    pub path: String,
    pub name: String,
    pub has_gradlew: bool,
    pub is_git_repo: bool,
    /// Differs from `path` when the project is a subfolder of a repository.
    pub git_root: Option<String>,
    /// False when the git executable itself could not be started.
    pub git_available: bool,
}

pub async fn open_project(path: String) -> AppResult<ProjectInfo> {
    let dir = project_dir(&path)?;
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.to_string_lossy().into_owned());
    let (git_root, git_available) = match git::toplevel(&dir).await {
        Ok(root) => (root, true),
        Err(_) => (None, false),
    };
    Ok(ProjectInfo {
        has_gradlew: gradlew_path(&dir).is_file(),
        is_git_repo: git_root.is_some(),
        git_root: git_root.map(|p| p.to_string_lossy().into_owned()),
        git_available,
        name,
        path: dir.to_string_lossy().into_owned(),
    })
}

#[derive(Debug, Serialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

/// Whether `build` inside this folder is Gradle's output: the folder is a Gradle module, i.e. has
/// a build script (which may have any name). A source package called `build` never does.
fn is_gradle_module(names: &[String]) -> bool {
    names
        .iter()
        .any(|name| name.ends_with(".gradle") || name.ends_with(".gradle.kts"))
}

/// One level of the tree: directories first, then files, both sorted by name.
/// The last `max` bytes of a text file, from the beginning of a line.
pub fn read_end(path: &Path, max: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok().filter(|meta| meta.is_file())?;
    let start = meta.len().saturating_sub(max);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(match text.split_once('\n') {
        Some((_, rest)) if start > 0 => format!("…\n{rest}"),
        _ => text.into_owned(),
    })
}

pub async fn read_dir(project: String, path: String) -> AppResult<Vec<FileEntry>> {
    let dir = path_in_project(&project, &path)?;
    let mut entries: Vec<FileEntry> = std::fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if HIDDEN_DIRS.contains(&name.as_str()) {
                return None;
            }
            let path = entry.path();
            Some(FileEntry {
                // Follows symlinks, so a linked directory can be expanded.
                is_dir: path.is_dir(),
                path: path.to_string_lossy().into_owned(),
                name,
            })
        })
        .collect();
    let names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
    if is_gradle_module(&names) {
        entries.retain(|e| !(e.is_dir && e.name == "build"));
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

/// How many files are offered when a file is mentioned in a chat.
const MAX_LISTED_FILES: usize = 30_000;

/// Paths of all the project's files relative to it, with `/` between folders. What git ignores
/// is left out.
pub async fn list_files(project: String) -> AppResult<Vec<String>> {
    let dir = project_dir(&project)?;
    let mut files = match crate::backend::git::known_files(&dir).await {
        Some(files) => files,
        None => tokio::task::spawn_blocking(move || walk(&dir))
            .await
            .map_err(|e| AppError::Io(e.to_string()))?,
    };
    files.sort_by_cached_key(|path| (path.matches('/').count(), path.to_lowercase()));
    files.truncate(MAX_LISTED_FILES);
    Ok(files)
}

fn walk(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // Links are not followed: they may lead in circles.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    if !HIDDEN_DIRS.contains(&name.as_ref()) && name != "build" {
                        folders.push(entry.path());
                    }
                }
                Ok(_) => {
                    if let Ok(path) = entry.path().strip_prefix(root) {
                        files.push(path.to_string_lossy().replace('\\', "/"));
                    }
                }
                Err(_) => {}
            }
        }
        if files.len() > MAX_LISTED_FILES {
            break;
        }
    }
    files
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileContent {
    pub path: String,
    /// Empty for binary files.
    pub content: String,
    pub size: u64,
    /// Only the first `MAX_VIEW_BYTES` were read.
    pub truncated: bool,
    pub binary: bool,
}

/// Text of a project file for the read-only viewer.
pub async fn read_file(project: String, path: String) -> AppResult<FileContent> {
    use std::io::Read;

    let target = path_in_project(&project, &path)?;
    if !target.is_file() {
        return Err(AppError::InvalidPath(path));
    }
    let size = target.metadata()?.len();
    let mut bytes = Vec::new();
    std::fs::File::open(&target)?
        .take(MAX_VIEW_BYTES)
        .read_to_end(&mut bytes)?;
    // Same heuristic git uses: a NUL byte near the start means "not text".
    let binary = bytes.iter().take(8000).any(|b| *b == 0);
    Ok(FileContent {
        path: target.to_string_lossy().into_owned(),
        content: if binary {
            String::new()
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        },
        size,
        truncated: size > MAX_VIEW_BYTES,
        binary,
    })
}

/// Opens a file with the default application.
pub async fn open_in_system(project: String, path: String) -> AppResult<()> {
    let target = path_in_project(&project, &path)?;
    open::that_detached(target).map_err(|e| AppError::Io(e.to_string()))
}

/// Shows the item in Finder / Explorer / the file manager.
pub async fn reveal_in_file_manager(project: String, path: String) -> AppResult<()> {
    let target = path_in_project(&project, &path)?;
    reveal(&target).await
}

#[cfg(target_os = "macos")]
async fn reveal(target: &Path) -> AppResult<()> {
    let mut cmd = super::process::command("open");
    cmd.arg("-R").arg(target);
    super::process::run_capture(cmd, "open", REVEAL_TIMEOUT).await?;
    Ok(())
}

#[cfg(windows)]
async fn reveal(target: &Path) -> AppResult<()> {
    // Explorer has its own quoting rules, and exits with 1 even when it succeeds.
    let mut cmd = super::process::command("explorer.exe");
    cmd.raw_arg(format!("/select,\"{}\"", target.display()));
    super::process::run_capture(cmd, "explorer", REVEAL_TIMEOUT).await?;
    Ok(())
}

/// Asks the desktop's file manager to select the item; opens the folder if it can't.
#[cfg(all(unix, not(target_os = "macos")))]
async fn reveal(target: &Path) -> AppResult<()> {
    let mut cmd = super::process::command("dbus-send");
    cmd.args([
        "--session",
        "--print-reply",
        "--dest=org.freedesktop.FileManager1",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1.ShowItems",
    ]);
    cmd.arg(format!("array:string:{}", file_uri(target)))
        .arg("string:");
    let shown = super::process::run_capture(cmd, "dbus-send", REVEAL_TIMEOUT).await;
    if shown.is_ok_and(|output| output.status.success()) {
        return Ok(());
    }
    let folder = if target.is_dir() {
        target
    } else {
        target.parent().unwrap_or(target)
    };
    open::that_detached(folder).map_err(|e| AppError::Io(e.to_string()))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

const REVEAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hides_gradle_output_but_not_a_package_called_build() {
        let root = std::env::temp_dir().join(format!("studiolite-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let package = root.join("app/src/com/example");
        for dir in [
            root.join("app/build"),
            package.join("build"),
            root.join(".git"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(root.join("app/app.gradle.kts"), "").unwrap();

        let list = async |dir: &Path| -> Vec<String> {
            let path = dir.to_string_lossy().into_owned();
            let entries = read_dir(root.to_string_lossy().into_owned(), path)
                .await
                .unwrap();
            entries.into_iter().map(|e| e.name).collect()
        };
        assert_eq!(list(&root).await, ["app"]);
        assert_eq!(list(&root.join("app")).await, ["src", "app.gradle.kts"]);
        assert_eq!(list(&package).await, ["build"]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
