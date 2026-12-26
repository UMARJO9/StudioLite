//! How far a build has come, from what Gradle writes. It gives no percentage unless it draws in
//! a terminal, but it names every task, and there are as many of them as the last time.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// What is remembered about a build that went well.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Known {
    pub tasks: usize,
    pub duration_ms: u64,
}

#[derive(Debug, Default)]
pub struct Progress {
    /// From the last build of the same kind, if there was one.
    pub known: Option<Known>,
    seen: HashSet<String>,
    /// Tasks that had nothing to do.
    pub skipped: usize,
    /// The task named last.
    pub task: String,
    /// What Gradle does while there are no tasks yet.
    pub preparing: &'static str,
    /// Messages of the Kotlin compiler.
    pub errors: usize,
    pub warnings: usize,
    /// The task that broke the build.
    pub failed: Option<String>,
    /// All of them: there are several if Gradle goes on after a failure.
    pub all_failed: Vec<String>,
}

impl Progress {
    pub fn new(known: Option<Known>) -> Self {
        Self {
            known: known.filter(|known| known.tasks > 0),
            ..Default::default()
        }
    }

    pub fn done(&self) -> usize {
        self.seen.len()
    }

    /// In percent. Never all of it: that is for the end of the build to say. None if there is
    /// nothing to compare with.
    pub fn percent(&self) -> Option<u32> {
        let total = self.known?.tasks;
        // The project may have grown since.
        let total = total.max(self.done() + 1);
        Some((self.done() * 100 / total).min(99) as u32)
    }

    pub fn read(&mut self, line: &str) {
        if let Some(rest) = line.strip_prefix("> Task ") {
            let mut words = rest.split_whitespace();
            let Some(task) = words.next() else {
                return;
            };
            let outcome = words.next().unwrap_or("");
            // A task is named again when it writes something after another one did.
            if self.seen.insert(task.to_string())
                && matches!(
                    outcome,
                    "UP-TO-DATE" | "FROM-CACHE" | "NO-SOURCE" | "SKIPPED"
                )
            {
                self.skipped += 1;
            }
            if outcome == "FAILED" {
                self.failed = Some(task.to_string());
                self.all_failed.push(task.to_string());
            }
            self.task = task.to_string();
        } else if line.starts_with("> Configure project") {
            self.preparing = tr!("Читает настройки проекта", "Reading the project settings");
        } else if line.starts_with("Starting a Gradle Daemon") {
            self.preparing = tr!("Запускает Gradle", "Starting Gradle");
        } else if line.starts_with("Downloading https://services.gradle.org") {
            self.preparing = tr!("Скачивает Gradle", "Downloading Gradle");
        } else if line.starts_with("e: ") {
            self.errors += 1;
        } else if line.starts_with("w: ") {
            self.warnings += 1;
        }
    }
}

/// What a task does, in the user's words. `:app:dexBuilderDebug` is about DEX files.
pub fn describe(task: &str) -> Option<&'static str> {
    let name = task.rsplit(':').next().unwrap_or(task);
    let starts = |words: &[&str]| words.iter().any(|word| name.starts_with(word));
    let known = if starts(&["ksp", "kapt"]) {
        tr!("Генерация кода", "Generating code")
    } else if starts(&["compile"]) && name.contains("Kotlin") {
        tr!("Компиляция Kotlin", "Compiling Kotlin")
    } else if starts(&["compile", "hiltJavaCompile"]) && name.contains("Java") {
        tr!("Компиляция Java", "Compiling Java")
    } else if starts(&["install"]) {
        tr!("Установка на устройство", "Installing on the device")
    } else if starts(&["minify"]) {
        tr!("Сжатие кода (R8)", "Shrinking code (R8)")
    } else if name.contains("Dex") || starts(&["dex"]) {
        tr!("Сборка DEX", "Building DEX")
    } else if name.contains("NativeLibs") || name.contains("JniLib") || name.contains("CMake") {
        tr!("Нативные библиотеки", "Native libraries")
    } else if name.contains("Resource") || name.contains("Assets") {
        tr!("Ресурсы", "Resources")
    } else if name.contains("Manifest") {
        tr!("Манифест", "Manifest")
    } else if starts(&["lint"]) {
        tr!("Проверка кода (lint)", "Checking code (lint)")
    } else if name.contains("igning") {
        tr!("Подпись", "Signing")
    } else if starts(&["package", "bundle", "sign", "assemble"]) {
        tr!("Упаковка", "Packaging")
    } else {
        return None;
    };
    Some(known)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUT: &str = "Starting a Gradle Daemon (subsequent builds will be faster)
> Configure project :app
> Task :app:preBuild UP-TO-DATE
> Task :app:processDebugResources NO-SOURCE

> Task :app:compileDebugKotlin
w: file:///A.kt:1:1 deprecated
> Task :core:compileDebugKotlin FROM-CACHE

> Task :app:compileDebugKotlin
w: file:///B.kt:1:1 deprecated
> Task :app:dexBuilderDebug";

    #[test]
    fn counts_the_tasks() {
        let known = Known {
            tasks: 8,
            duration_ms: 1000,
        };
        let mut progress = Progress::new(Some(known));
        assert_eq!(progress.percent(), Some(0));
        progress.read("Starting a Gradle Daemon (subsequent builds will be faster)");
        assert_eq!(progress.preparing, "Запускает Gradle");
        for line in OUTPUT.lines() {
            progress.read(line);
        }
        // The one named twice is one.
        assert_eq!((progress.done(), progress.skipped), (5, 3));
        assert_eq!(progress.percent(), Some(62));
        assert_eq!((progress.errors, progress.warnings), (0, 2));
        assert_eq!(progress.task, ":app:dexBuilderDebug");
        // More tasks than the last time do not make more than everything.
        for number in 0..500 {
            progress.read(&format!("> Task :app:more{number}"));
        }
        assert_eq!(progress.percent(), Some(99));
        progress.read("> Task :app:packageDebug FAILED");
        assert_eq!(progress.failed.as_deref(), Some(":app:packageDebug"));
    }

    #[test]
    fn the_first_build_has_nothing_to_compare_with() {
        let mut progress = Progress::new(None);
        progress.read("> Task :app:preBuild UP-TO-DATE");
        assert_eq!((progress.percent(), progress.done()), (None, 1));
    }

    #[test]
    fn says_what_a_task_does() {
        let cases = [
            (":app:kspDebugKotlin", Some("Генерация кода")),
            (":app:compileDebugKotlin", Some("Компиляция Kotlin")),
            (":app:compileDebugJavaWithJavac", Some("Компиляция Java")),
            (":app:mergeDebugResources", Some("Ресурсы")),
            (":app:processDebugMainManifest", Some("Манифест")),
            (":app:mergeProjectDexDebug", Some("Сборка DEX")),
            (":app:packageDebug", Some("Упаковка")),
            (":app:installFullDebug", Some("Установка на устройство")),
            (":app:minifyReleaseWithR8", Some("Сжатие кода (R8)")),
            (":app:validateSigningDebug", Some("Подпись")),
            (":app:checkDebugAarMetadata", None),
        ];
        for (task, expected) in cases {
            assert_eq!(describe(task), expected, "{task}");
        }
    }
}
