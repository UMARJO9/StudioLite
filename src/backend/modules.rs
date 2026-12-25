//! The Gradle modules of a project.

use std::path::Path;

use crate::backend::config::HIDDEN_DIRS;
use crate::backend::error::{AppError, AppResult};
use crate::backend::fs::project_dir;
use crate::text::gradle_modules::{self, ModuleKind};

/// How deep modules are looked for when the settings script does not name them all.
const MAX_DEPTH: usize = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    /// As Gradle calls it: `:core:data`.
    pub name: String,
    pub path: String,
    pub kind: ModuleKind,
    /// Product flavours named in its build script.
    pub flavors: Vec<String>,
}

/// The module's build script. It may be called differently, for example `app.gradle.kts`.
pub(super) fn build_script(folder: &Path) -> Option<String> {
    let usual = ["build.gradle.kts", "build.gradle"];
    let usual = usual.iter().map(|name| folder.join(name));
    let name = folder.file_name()?.to_string_lossy();
    let own = ["gradle.kts", "gradle"].map(|end| folder.join(format!("{name}.{end}")));
    let script = usual.chain(own).find(|path| path.is_file())?;
    Some(String::from_utf8_lossy(&std::fs::read(script).ok()?).into_owned())
}

fn search(folder: &Path, name: &str, depth: usize, found: &mut Vec<Module>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let own = entry.file_name().to_string_lossy().into_owned();
        let skipped = own.starts_with('.')
            || ["build", "src", "buildSrc", "gradle"].contains(&own.as_str())
            || HIDDEN_DIRS.contains(&own.as_str());
        if skipped || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        // A project of its own.
        let settings = ["settings.gradle.kts", "settings.gradle"];
        if settings.iter().any(|name| path.join(name).is_file()) {
            continue;
        }
        let name = format!("{name}:{own}");
        if let Some(script) = build_script(&path) {
            found.push(Module {
                name: name.clone(),
                path: path.to_string_lossy().into_owned(),
                kind: gradle_modules::kind(&script),
                flavors: gradle_modules::flavors(&script),
            });
        }
        if depth < MAX_DEPTH {
            search(&path, &name, depth + 1, found);
        }
    }
}

fn find(root: &Path) -> Vec<Module> {
    let settings = ["settings.gradle.kts", "settings.gradle"]
        .iter()
        .find_map(|name| std::fs::read(root.join(name)).ok());
    let Some(settings) = settings else {
        return Vec::new(); // not a Gradle project
    };
    let included = gradle_modules::included(&String::from_utf8_lossy(&settings));
    let mut modules = Vec::new();
    for (name, folder) in included.modules {
        // Part by part, so that the path looks the same as in the file tree.
        let parts = folder.split('/').filter(|part| !part.is_empty());
        let path = parts.fold(root.to_path_buf(), |path, part| path.join(part));
        if path.is_dir() {
            let script = build_script(&path).unwrap_or_default();
            modules.push(Module {
                name,
                path: path.to_string_lossy().into_owned(),
                kind: gradle_modules::kind(&script),
                flavors: gradle_modules::flavors(&script),
            });
        }
    }
    if included.incomplete {
        let mut others = Vec::new();
        search(root, "", 1, &mut others);
        others.retain(|other| !modules.iter().any(|module| module.path == other.path));
        modules.append(&mut others);
    }
    modules.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    modules
}

/// Applications first, then the rest by kind and name.
pub async fn find_modules(project: String) -> AppResult<Vec<Module>> {
    let root = project_dir(&project)?;
    tokio::task::spawn_blocking(move || find(&root))
        .await
        .map_err(|e| AppError::Io(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_modules_named_in_settings_and_by_their_scripts() {
        let root = std::env::temp_dir().join(format!("studiolite-modules-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let names = || {
            let modules = find(&root).into_iter();
            modules.map(|m| (m.name, m.kind)).collect::<Vec<_>>()
        };
        write("core/data/build.gradle", "id 'com.android.library'");
        write("app/app.gradle.kts", "id(\"com.android.application\")");
        write("tool/settings.gradle", "");
        write("tool/build.gradle", "");
        write("app/build/x/build.gradle", "");
        assert_eq!(names(), []);
        let app = (":app".to_string(), ModuleKind::App);
        write("settings.gradle.kts", "include(\":app\", \":gone\")");
        assert_eq!(names(), std::slice::from_ref(&app));
        write(
            "settings.gradle.kts",
            "include(\":app\")\nx.map { include(it) }",
        );
        assert_eq!(names(), [app, (":core:data".into(), ModuleKind::Library)]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
