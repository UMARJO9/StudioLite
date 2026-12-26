use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::backend::error::{AppError, AppResult};

/// Entries with these names are not shown in the file tree. Gradle's `build` folders are
/// hidden too, see `fs::is_gradle_module`.
pub const HIDDEN_DIRS: &[&str] = &[
    ".git",
    ".gradle",
    ".idea",
    ".kotlin",
    "node_modules",
    ".DS_Store",
];

pub const GIT_TIMEOUT: Duration = Duration::from_secs(30);
pub const ADB_TIMEOUT: Duration = Duration::from_secs(15);
/// Per-device helper calls (`emu avd name`, `getprop`) must not hang the whole list.
pub const ADB_QUERY_TIMEOUT: Duration = Duration::from_secs(4);
pub const EMULATOR_BOOT_TIMEOUT: Duration = Duration::from_secs(300);
pub const EMULATOR_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// How long a task gets to exit after SIGTERM before SIGKILL.
pub const KILL_GRACE: Duration = Duration::from_secs(3);
pub const GIT_LOG_MAX_LIMIT: u32 = 5000;
/// The file viewer shows at most this much of a file.
pub const MAX_VIEW_BYTES: u64 = 2 * 1024 * 1024;
/// Folder in the project root where packaged APK/AAB files are collected, one subfolder per variant.
pub const ARTIFACTS_DIR: &str = "dist";

/// Which Gradle module and variant Build/Run operate on.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildConfig {
    /// As Gradle calls it: `:app`, `feature:login`.
    pub module: String,
    /// Where the module is, if it is not in the folder its name tells.
    pub folder: Option<PathBuf>,
    /// The product flavour, or flavours of several dimensions together: `demoFree`. May be empty.
    pub flavor: String,
    /// `debug` or `release`.
    pub build_type: String,
}

impl Default for BuildConfig {
    fn default() -> Self {
        Self {
            module: "app".into(),
            folder: None,
            flavor: String::new(),
            build_type: "debug".into(),
        }
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

impl BuildConfig {
    /// All of it ends up inside a Gradle task name, so only identifier characters pass.
    pub fn validate(&self) -> AppResult<()> {
        let ok = |s: &str, extra: &[char]| {
            s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c) || extra.contains(&c))
                && !s.starts_with('-')
        };
        if self.module.trim_matches(':').is_empty() || !ok(&self.module, &[':']) {
            return Err(AppError::InvalidArgument(trf!(
                "module «{}»",
                "module “{}”",
                self.module
            )));
        }
        if self.build_type.is_empty() || !ok(&self.build_type, &[]) || !ok(&self.flavor, &[]) {
            return Err(AppError::InvalidArgument(trf!(
                "variant «{}»",
                "variant “{}”",
                self.variant()
            )));
        }
        Ok(())
    }

    /// `demoDebug`, or `debug` without flavours.
    pub fn variant(&self) -> String {
        if self.flavor.is_empty() {
            self.build_type.clone()
        } else {
            format!("{}{}", self.flavor, capitalized(&self.build_type))
        }
    }

    /// `DemoDebug`, as in the names of tasks.
    pub fn task_suffix(&self) -> String {
        capitalized(&self.variant())
    }

    /// `:app:assembleDemoDebug`
    pub fn task(&self, action: &str) -> String {
        let variant = self.task_suffix();
        format!(":{}:{}{}", self.module.trim_matches(':'), action, variant)
    }

    /// `<project>/app`
    pub fn module_dir(&self, project: &Path) -> PathBuf {
        self.folder.clone().unwrap_or_else(|| {
            let parts = self.module.split(':').filter(|s| !s.is_empty());
            parts.fold(project.to_path_buf(), |path, part| path.join(part))
        })
    }

    /// `<project>/app/build/outputs`
    pub fn outputs_dir(&self, project: &Path) -> PathBuf {
        self.module_dir(project).join("build").join("outputs")
    }

    /// `…/outputs/apk/demo/debug`
    pub fn apk_dir(&self, project: &Path) -> PathBuf {
        let mut dir = self.outputs_dir(project).join("apk");
        if !self.flavor.is_empty() {
            dir.push(&self.flavor);
        }
        dir.join(&self.build_type)
    }

    /// `…/outputs/bundle/demoRelease`
    pub fn bundle_dir(&self, project: &Path) -> PathBuf {
        self.outputs_dir(project)
            .join("bundle")
            .join(self.variant())
    }

    pub fn output_metadata_path(&self, project: &Path) -> PathBuf {
        self.apk_dir(project).join("output-metadata.json")
    }
}
