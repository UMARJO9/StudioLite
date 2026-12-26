//! Running unit tests and what has come of them.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::Model;
use super::tasks::{self, Outcome, TaskKind};
use super::viewer::Tab;
use crate::backend::unit_tests::{Request, TestEvent};
use crate::text::logcat::{self, Place};
use crate::text::test_run::{self, Class, Status, Test, TestRun};

/// How many tests there were the last time, by project and by what was tested.
const KNOWN: &str = "testCounts";
/// The patterns go to Gradle in an environment variable, which Windows keeps below 32 KB.
const MAX_PATTERNS: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Scope {
    /// Every module of the project.
    #[default]
    Project,
    /// As Gradle calls it: `:app`.
    Module(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Show {
    #[default]
    All,
    Failed,
    Passed,
    Skipped,
}

impl Show {
    pub fn holds(self, status: Status) -> bool {
        match self {
            Self::All => true,
            Self::Failed => status == Status::Failed,
            Self::Passed => status == Status::Passed,
            Self::Skipped => matches!(status, Status::Skipped | Status::Interrupted),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Known {
    /// Tests in the code.
    found: usize,
    /// Those run. A test with several values is several.
    ran: usize,
}

#[derive(Default)]
pub struct UnitTests {
    pub open: bool,
    pub run: TestRun,
    /// What was tested the last time, all of it. None if nothing was.
    pub scope: Option<Scope>,
    /// Only a part of it is tested now: so many patterns.
    pub part: bool,
    pub running: bool,
    /// How the last run has ended and how long it was.
    pub ended: Option<(Outcome, u64)>,
    /// Tasks that failed before it came to the tests: what depends on them was not tested.
    pub broken: Vec<String>,
    pub show: Show,
    /// Folded classes, by task and name.
    pub folded: HashSet<(String, String)>,
    /// A class and a test in it.
    pub selected: Option<(usize, usize)>,
    /// What is about to be asked for.
    next: (Scope, Vec<String>),
    found: Option<usize>,
}

impl UnitTests {
    pub fn chosen(&self) -> Option<(&Class, &Test)> {
        let (class, test) = self.selected?;
        let class = self.run.classes.get(class)?;
        Some((class, class.tests.get(test)?))
    }

    /// Classes in the order to show them. At the end those that failed are the first.
    pub fn order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.run.classes.len()).collect();
        if !self.running {
            order.sort_by_key(|at| self.run.classes[*at].status() != Status::Failed);
        }
        order
    }

    pub fn is_folded(&self, class: &Class) -> bool {
        let key = (class.task.clone(), class.name.clone());
        !self.folded.is_empty() && self.folded.contains(&key)
    }

    pub fn fold(&mut self, class: usize, fold: bool) {
        let Some(class) = self.run.classes.get(class) else {
            return;
        };
        let key = (class.task.clone(), class.name.clone());
        match fold {
            true => self.folded.insert(key),
            false => self.folded.remove(&key),
        };
    }
}

impl Model {
    pub fn open_tests(&mut self) {
        self.unit_tests.open = true;
        self.viewer.active = Tab::Tests;
    }

    pub fn close_tests(&mut self) {
        self.unit_tests.open = false;
        self.viewer.leave(&Tab::Tests);
    }

    /// The tests of the former project. Those still running go on without being shown.
    pub(super) fn reset_tests(&mut self) {
        self.unit_tests = UnitTests::default();
    }

    pub fn run_tests(&mut self, scope: Scope) {
        self.start_tests(scope, Vec::new());
    }

    /// Everything that was tested the last time.
    pub fn run_tests_again(&mut self) {
        let own = Scope::Module(self.tasks.target.module.clone());
        self.run_tests(self.unit_tests.scope.clone().unwrap_or(own));
    }

    pub fn run_failed_tests(&mut self) {
        let mut patterns = self.unit_tests.run.failed_patterns();
        if patterns.iter().map(|p| p.len() + 1).sum::<usize>() > MAX_PATTERNS {
            // Whole classes then.
            let classes = self.unit_tests.run.classes.iter();
            let failed = classes.filter(|class| class.status() == Status::Failed);
            patterns = failed.map(|class| class.name.clone()).collect();
        }
        if !patterns.is_empty() {
            let scope = self.unit_tests.next.0.clone();
            self.start_tests(scope, patterns);
        }
    }

    /// One class, or one test of it.
    pub fn run_one_test(&mut self, class: usize, test: Option<usize>) {
        let Some(class) = self.unit_tests.run.classes.get(class) else {
            return;
        };
        let pattern = match test.and_then(|test| class.tests.get(test)) {
            Some(test) => test_run::pattern(&class.name, &test.name),
            None => class.name.clone(),
        };
        self.start_tests(Scope::Module(class.module().into()), vec![pattern]);
    }

    fn start_tests(&mut self, scope: Scope, only: Vec<String>) {
        if self.task_blocked(TaskKind::Tests).is_none() {
            self.unit_tests.next = (scope, only);
        }
        self.start_task(TaskKind::Tests);
    }

    /// The task is about to start: forgets the former results and tells what to test.
    pub(super) fn tests_started(&mut self, project: &str) -> Request {
        let tests = &mut self.unit_tests;
        let (scope, only) = tests.next.clone();
        tests.run = TestRun::default();
        tests.part = !only.is_empty();
        if !tests.part {
            tests.scope = Some(scope.clone());
        }
        tests.running = true;
        tests.ended = None;
        tests.broken.clear();
        tests.selected = None;
        tests.found = None;
        tests.show = Show::All;
        self.open_tests();
        // The output of Gradle is at hand too, if something does not compile.
        self.viewer.build_open = true;
        // To lead from a failure to the code.
        self.load_chat_files();

        let modules = &self.tree.modules;
        let folders: Vec<PathBuf> = match &scope {
            Scope::Project => modules.iter().map(|module| (&module.path).into()).collect(),
            Scope::Module(name) => {
                let mut modules = modules.iter();
                let module = modules.find(|module| module.name == *name);
                module.map(|m| (&m.path).into()).into_iter().collect()
            }
        };
        Request {
            project: project.into(),
            module: match scope {
                Scope::Project => None,
                Scope::Module(name) => Some(name),
            },
            variant: self.build_config().task_suffix(),
            only,
            folders,
            data: self.data_dir.join("tests"),
        }
    }

    fn tests_key(&self) -> Option<String> {
        let module = match self.unit_tests.scope.as_ref()? {
            Scope::Project => "",
            Scope::Module(name) => name,
        };
        let variant = self.build_config().variant();
        Some(format!("{}|{module}|{variant}", self.project.path()?))
    }

    pub(super) fn test_event(&mut self, event: TestEvent) {
        match event {
            TestEvent::Found(found) => {
                let known: HashMap<String, Known> = self.setting(KNOWN).unwrap_or_default();
                let known = self.tests_key().and_then(|key| known.get(&key).copied());
                // As many as the last time, and those written since.
                let expected = known.map_or(found, |known| {
                    (known.ran + found).saturating_sub(known.found)
                });
                self.unit_tests.found = Some(found);
                self.unit_tests.run.expected = Some(expected).filter(|count| *count > 0);
            }
            TestEvent::Happened(events) => {
                for event in events {
                    self.unit_tests.run.read(event);
                }
            }
        }
    }

    /// Returns what to tell the user if something has failed.
    pub(super) fn tests_finished(&mut self, outcome: Outcome, duration_ms: u64) -> String {
        let key = self.tests_key();
        let tests = &mut self.unit_tests;
        if !std::mem::take(&mut tests.running) {
            return tasks::failed().into(); // of a project that is not open any more
        }
        tests.run.finish();
        tests.ended = Some((outcome, duration_ms));
        // The tasks that run tests fail too, but of those there is a list.
        let failed = self.tasks.progress.all_failed.iter();
        let tested = |task: &&String| tests.run.classes.iter().any(|class| class.task == **task);
        tests.broken = failed.filter(|task| !tested(task)).cloned().collect();
        tests.selected = tests.selected.or(tests.run.first_failed());
        let (ran, failed) = (tests.run.done(), tests.run.failed);
        let whole =
            tests.broken.is_empty() && matches!(outcome, Outcome::Success | Outcome::Failed);
        if let (Some(key), Some(found)) = (key, tests.found)
            && whole
            && !tests.part
            && ran > 0
        {
            let mut all: HashMap<String, Known> = self.setting(KNOWN).unwrap_or_default();
            all.insert(key, Known { found, ran });
            self.save_setting(KNOWN, &all);
        }
        if failed > 0 {
            return trf!("не прошли {failed} из {ran}", "{failed} of {ran} failed");
        }
        tr!(
            "сборка не удалась, подробности в выводе Gradle",
            "the build failed, see the output of Gradle for details"
        )
        .into()
    }

    /// The place in the project's code where a test has failed.
    pub fn failure_place(&self, test: &Test) -> Option<Place> {
        let mut places = test.trace.lines().filter_map(logcat::place);
        places.find(|place| self.log_file(place).is_some())
    }

    /// Shows the code of a test.
    pub fn open_test(&mut self, class: usize, test: Option<usize>) {
        let Some(class) = self.unit_tests.run.classes.get(class) else {
            return;
        };
        let (package, name) = class.parts();
        let outer = name.split('$').next().unwrap_or(name);
        // The file of a Kotlin class is not always called after it, but this is the custom.
        let places = ["kt", "java"].map(|extension| Place {
            file: format!("{outer}.{extension}"),
            line: 1,
            folder: package.replace('.', "/"),
            range: 0..0,
        });
        let test = test.and_then(|test| class.tests.get(test));
        let found = places.iter().find_map(|place| self.log_file(place));
        let Some(path) = found.map(String::from) else {
            let text = trf!(
                "Файл с {outer} не найден в проекте",
                "The file with {outer} was not found in the project"
            );
            self.toasts.warning(text);
            return;
        };
        let line = test.and_then(|test| {
            let full = PathBuf::from(self.project.path()?).join(&path);
            test_run::line_of(&std::fs::read_to_string(full).ok()?, &test.name)
        });
        self.open_found(&path, line.map(|line| (line, 0..0)));
    }

    pub fn ask_about_test(&mut self) {
        let Some((class, test)) = self.unit_tests.chosen() else {
            return;
        };
        let text = format!("{} > {}\n{}", class.name, test.title, test.trace);
        let request = tr!(
            "Этот тест не проходит. Найди причину в проекте и предложи исправление.",
            "This test fails. Find the cause in the project and suggest a fix."
        );
        self.ask_about_log(request, &text);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::model::testing::TestModel;

    /// Answers like Gradle with the script of StudioLite, a test at a time.
    const GRADLEW: &str = r#"#!/bin/sh
echo "$STUDIOLITE_TESTS" > asked; echo "$@" >> asked; echo "$STUDIOLITE_TEST_VARIANT" >> asked
say() { printf '%s\n' "$1" >> "$STUDIOLITE_TEST_EVENTS"; }
test() {
  say '{"event":"started","task":":app:testDebugUnitTest","class":"shop.'$1'","name":"'$2'","title":"'$2'"}'
  [ "$3" = wait ] && while [ ! -e go ]; do sleep 0.02; done
  say '{"event":"finished","result":"'$4'","ms":7,"task":":app:testDebugUnitTest","class":"shop.'$1'","name":"'$2'","title":"'$2'","trace":"'"$5"'"}'
}
echo "> Task :app:compileDebugKotlin"
[ -e broken ] && { echo "e: file:///A.kt:1:1 no"; exit 1; }
test GoodTest adds no SUCCESS
test CartTest total wait FAILURE 'java.lang.AssertionError: 3\n\tat org.junit.Assert.fail(Assert.java:1)\n\tat shop.CartTest.total(CartTest.kt:4)'
test CartTest later no SKIPPED
[ -e half ] && echo "> Task :core:compileDebugKotlin FAILED"
echo "> Task :app:testDebugUnitTest FAILED"
exit 1
"#;

    #[test]
    fn shows_tests_as_they_run() {
        let mut m = TestModel::new("unit-tests");
        let a = m.project("a");
        let folder = m.dir.join("a");
        std::fs::write(folder.join("gradlew"), GRADLEW).unwrap();
        let write = |path: &str, text: &str| {
            let path = folder.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("settings.gradle", "include ':app'");
        write("app/build.gradle", "id 'com.android.application'");
        let code = "package shop\nclass CartTest {\n  @Test\n  fun total() {}\n  @Test fun later() {}\n}\n";
        write("app/src/test/java/shop/CartTest.kt", code);
        m.switch_to(&a);
        m.trust_project();
        m.wait("modules", |m| !m.tree.modules.is_empty());

        m.run_tests(Scope::Module(":app".into()));
        assert_eq!(m.viewer.active, Tab::Tests);
        m.wait("the first tests", |m| {
            m.unit_tests.run.running == 1 && m.unit_tests.run.expected.is_some()
        });
        // Two in the code and one that is not there, as when it has several values.
        assert_eq!(m.unit_tests.run.passed, 1);
        assert_eq!(m.unit_tests.run.percent(), Some(50));
        std::fs::write(folder.join("go"), "").unwrap();
        m.wait("the end", |m| m.tasks.running.is_none());
        let run = &m.unit_tests.run;
        assert_eq!((run.passed, run.failed, run.skipped), (1, 1, 1));
        assert_eq!(m.unit_tests.ended.unwrap().0, Outcome::Failed);
        let asked = std::fs::read_to_string(folder.join("asked")).unwrap();
        assert!(asked.contains("--continue :app:studioLiteTests"), "{asked}");
        assert!(asked.ends_with("Debug\n"), "{asked}");
        // The class that failed is the first, and the failure is on the screen.
        assert_eq!(m.unit_tests.order(), [1, 0]);
        assert_eq!(m.unit_tests.chosen().unwrap().1.title, "total");

        // The place is in the project, not in the library.
        m.wait("files", |m| !m.chats.files.is_empty());
        let place = m.failure_place(m.unit_tests.chosen().unwrap().1).unwrap();
        assert_eq!((place.file.as_str(), place.line), ("CartTest.kt", 4));
        m.open_test(1, Some(0));
        let is_test = |tab: &Tab| matches!(tab, Tab::File(path) if path.ends_with("CartTest.kt"));
        assert!(is_test(&m.viewer.active));
        m.wait("the code", |m| !m.viewer.files[0].loading);
        assert_eq!(m.viewer.take_reveal().unwrap().0, 3);

        // The failed one alone. The rest are not forgotten: the number of all is kept.
        m.run_failed_tests();
        m.wait("the second", |m| m.tasks.running.is_none());
        let asked = std::fs::read_to_string(folder.join("asked")).unwrap();
        assert!(asked.starts_with("shop.CartTest.total\n"), "{asked}");
        assert!(m.unit_tests.part);
        let known: serde_json::Value = m.setting(KNOWN).unwrap();
        assert_eq!(known[format!("{a}|:app|debug")]["ran"], 3);

        // Another module has not compiled, though the tests of this one have run.
        std::fs::write(folder.join("half"), "").unwrap();
        m.run_tests_again();
        m.wait("half of it", |m| m.tasks.running.is_none());
        assert_eq!(m.unit_tests.broken, [":core:compileDebugKotlin"]);
        assert_eq!(m.unit_tests.run.done(), 3);

        // What does not compile is not tested.
        std::fs::write(folder.join("broken"), "").unwrap();
        m.run_tests_again();
        m.wait("the third", |m| m.tasks.running.is_none());
        assert!(m.unit_tests.run.is_empty() && !m.unit_tests.part);
        assert_eq!(m.tasks.progress.errors, 1);
        // Nothing is left behind.
        let left = std::fs::read_dir(m.dir.join("data/tests")).unwrap();
        let names: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["tests.init.gradle"]);
    }

    #[test]
    fn another_project_does_not_get_the_results() {
        let mut m = TestModel::new("unit-tests-switch");
        let (a, b) = (m.project("a"), m.project("b"));
        std::fs::write(m.dir.join("a/gradlew"), GRADLEW).unwrap();
        m.switch_to(&a);
        m.trust_project();
        m.run_tests(Scope::Project);
        m.wait("the first tests", |m| m.unit_tests.run.running == 1);
        m.switch_to(&b);
        std::fs::write(m.dir.join("a/go"), "").unwrap();
        m.wait("the end", |m| m.tasks.running.is_none());
        assert!(m.unit_tests.run.is_empty() && !m.unit_tests.open);
    }

    #[test]
    fn a_typed_command_is_run() {
        let mut m = TestModel::new("command-run");
        let a = m.project("a");
        let script = "#!/bin/sh\nfor arg in \"$@\"; do echo \"$arg\" >> asked; done\n";
        std::fs::write(m.dir.join("a/gradlew"), script).unwrap();
        m.switch_to(&a);
        m.trust_project();
        assert!(m.run_command("./gradlew test --tests 'a.B adds two'"));
        assert_eq!(m.viewer.active, Tab::Build);
        m.wait("the end", |m| m.tasks.running.is_none());
        let asked = std::fs::read_to_string(m.dir.join("a/asked")).unwrap();
        assert_eq!(asked, "test\n--tests\na.B adds two\n--console=plain\n");
        assert_eq!(
            m.gradle_tasks.commands.recent,
            ["test --tests 'a.B adds two'"]
        );
        assert_eq!(m.tasks.last.as_ref().unwrap().outcome, Outcome::Success);
    }
}
