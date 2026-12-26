//! Any Gradle task the user types: those run lately and the favorites of each project.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::Model;
use super::tasks::TaskKind;
use crate::text::gradle_command;

const KEY: &str = "gradleTasks";
const MAX_RECENT: usize = 8;

/// The commands of a project, without `gradlew`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Commands {
    #[serde(default)]
    pub favorites: Vec<String>,
    /// The latest first; favorites are not repeated here.
    #[serde(default)]
    pub recent: Vec<String>,
}

#[derive(Default)]
pub struct GradleTasks {
    pub commands: Commands,
    /// What is being typed.
    pub draft: String,
}

impl GradleTasks {
    pub fn is_favorite(&self, command: &str) -> bool {
        self.commands.favorites.iter().any(|known| known == command)
    }
}

/// The same command however it was typed.
fn tidy(command: &str) -> &str {
    let command = command.trim();
    let mut words = command.splitn(2, char::is_whitespace);
    let first = words.next().unwrap_or_default();
    match first.rsplit(['/', '\\']).next() {
        Some("gradlew" | "gradlew.bat" | "gradle") => words.next().unwrap_or_default().trim(),
        _ => command,
    }
}

impl Model {
    pub(super) fn restore_gradle_tasks(&mut self) {
        let all: HashMap<String, Commands> = self.setting(KEY).unwrap_or_default();
        let own = self.project.path().and_then(|path| all.get(path)).cloned();
        self.gradle_tasks = GradleTasks {
            commands: own.unwrap_or_default(),
            draft: String::new(),
        };
    }

    fn save_gradle_tasks(&self) {
        let Some(project) = self.project.path() else {
            return;
        };
        let mut all: HashMap<String, Commands> = self.setting(KEY).unwrap_or_default();
        all.insert(project.into(), self.gradle_tasks.commands.clone());
        self.save_setting(KEY, &all);
    }

    pub fn set_favorite_command(&mut self, command: &str, favorite: bool) {
        let command = tidy(command).to_string();
        if command.is_empty() {
            return;
        }
        let commands = &mut self.gradle_tasks.commands;
        commands.recent.retain(|known| *known != command);
        if !favorite {
            commands.favorites.retain(|known| *known != command);
            commands.recent.insert(0, command);
            commands.recent.truncate(MAX_RECENT);
        } else if !commands.favorites.contains(&command) {
            commands.favorites.push(command);
        }
        self.save_gradle_tasks();
    }

    /// Runs what the user has typed or chosen. Returns whether it was started.
    pub fn run_command(&mut self, command: &str) -> bool {
        let command = tidy(command);
        if command.is_empty() {
            return false;
        }
        if gradle_command::arguments(command).is_none() {
            self.toasts.warning(tr!(
                "В команде не закрыта кавычка",
                "A quote in the command is not closed"
            ));
            return false;
        }
        if let Some(reason) = self.task_blocked(TaskKind::Custom) {
            self.toasts.warning(reason);
            return false;
        }
        let commands = &mut self.gradle_tasks.commands;
        if !commands.favorites.iter().any(|known| known == command) {
            commands.recent.retain(|known| known != command);
            commands.recent.insert(0, command.into());
            commands.recent.truncate(MAX_RECENT);
            self.save_gradle_tasks();
        }
        self.tasks.command = command.into();
        self.start_task(TaskKind::Custom);
        true
    }

    /// For a project where nothing has been run yet.
    pub fn suggested_commands(&self) -> Vec<String> {
        let config = self.build_config();
        let module = config.module.trim_matches(':');
        vec![
            config.task("lint"),
            format!(
                ":{module}:dependencies --configuration {}RuntimeClasspath",
                config.variant()
            ),
            format!(":{module}:signingReport"),
            "tasks --all".into(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testing::TestModel;

    #[test]
    fn favorites_are_kept_for_each_project() {
        let mut m = TestModel::new("commands");
        let (a, b) = (m.project("a"), m.project("b"));
        m.switch_to(&a);
        m.set_favorite_command(" ./gradlew  lint ", true);
        m.set_favorite_command("lint", true);
        m.set_favorite_command("  ", true);
        assert_eq!(m.gradle_tasks.commands.favorites, ["lint"]);
        m.switch_to(&b);
        assert_eq!(m.gradle_tasks.commands, Commands::default());
        m.switch_to(&a);
        assert!(m.gradle_tasks.is_favorite("lint"));
        // It is still at hand after that.
        m.set_favorite_command("lint", false);
        assert_eq!(m.gradle_tasks.commands.recent, ["lint"]);
        assert!(!m.gradle_tasks.is_favorite("lint"));
        assert!(!m.run_command("lint 'x"));
        assert!(!m.run_command("gradlew"));
        // Not trusted yet.
        assert!(!m.run_command("clean"));
        assert_eq!(m.gradle_tasks.commands.recent, ["lint"]);
    }
}
