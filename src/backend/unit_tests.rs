//! Runs unit tests with Gradle and tells about each of them as it happens.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::backend::error::AppResult;
use crate::backend::events::Channel;
use crate::backend::fs::project_dir;
use crate::backend::gradle::{TaskResult, exit_code, finish, gradle_command};
use crate::backend::process::{TaskEvent, TaskOutput, TaskState, run_streaming};
use crate::backend::{sdk, shell_env};
use crate::text::test_run::{self, Event};

/// Makes Gradle write down what happens to every test. Not a part of the project.
const SCRIPT: &str = include_str!("../../assets/gradle/tests.init.gradle");
/// The task the script adds to every module.
const TASK: &str = "studioLiteTests";
const POLL: Duration = Duration::from_millis(100);
/// Tests lie no deeper than this in a module.
const MAX_DEPTH: usize = 24;

pub struct Request {
    pub project: String,
    /// As Gradle calls it: `:core:data`; None for all of them.
    pub module: Option<String>,
    /// `DemoDebug`
    pub variant: String,
    /// Patterns of tests, or nothing for all.
    pub only: Vec<String>,
    /// Where the tests are looked for to know how many there are.
    pub folders: Vec<PathBuf>,
    /// A folder of StudioLite's own.
    pub data: PathBuf,
}

pub enum TestEvent {
    /// How many tests the code has.
    Found(usize),
    Happened(Vec<Event>),
}

fn task(module: Option<&str>) -> String {
    match module.map(|module| module.trim_matches(':')) {
        None => TASK.into(),
        Some("") => format!(":{TASK}"),
        Some(module) => format!(":{module}:{TASK}"),
    }
}

/// Whether a folder of `src` has unit tests: `test`, `testDebug`, `commonTest`, but not those
/// that need a device or another system.
fn has_unit_tests(source_set: &str) -> bool {
    let foreign = ["android", "ios", "js", "wasm", "native", "macos", "linux"];
    match source_set {
        "androidUnitTest" | "androidHostTest" => true,
        "testRelease" | "testFixtures" => false,
        name if name.ends_with("Test") => !foreign.iter().any(|word| name.starts_with(word)),
        name => name.starts_with("test"),
    }
}

fn count_in(folder: &Path, depth: usize) -> usize {
    let mut count = 0;
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() && depth < MAX_DEPTH {
            count += count_in(&path, depth + 1);
        } else if kind.is_file()
            && path.extension().is_some_and(|e| e == "kt" || e == "java")
            && let Ok(source) = std::fs::read(&path)
        {
            count += test_run::count(&String::from_utf8_lossy(&source));
        }
    }
    count
}

fn count(modules: &[PathBuf]) -> usize {
    let mut count = 0;
    for module in modules {
        let sets = std::fs::read_dir(module.join("src"));
        for set in sets.into_iter().flatten().flatten() {
            if has_unit_tests(&set.file_name().to_string_lossy()) {
                count += count_in(&set.path(), 0);
            }
        }
    }
    count
}

/// The file the script writes to. Removed at the end.
struct Journal {
    path: PathBuf,
    read: u64,
    /// The beginning of a line that is still being written.
    rest: Vec<u8>,
}

impl Journal {
    fn create(folder: &Path) -> AppResult<Self> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!("run-{}-{number}.jsonl", std::process::id()));
        File::create(&path)?;
        Ok(Self {
            path,
            read: 0,
            rest: Vec::new(),
        })
    }

    fn news(&mut self) -> Vec<Event> {
        let mut read = || {
            let mut file = File::open(&self.path)?;
            file.seek(SeekFrom::Start(self.read))?;
            file.read_to_end(&mut self.rest)
        };
        self.read += read().unwrap_or(0) as u64;
        let Some(end) = self.rest.iter().rposition(|byte| *byte == b'\n') else {
            return Vec::new();
        };
        let lines: Vec<u8> = self.rest.drain(..=end).collect();
        let lines = String::from_utf8_lossy(&lines);
        lines.lines().filter_map(Event::parse).collect()
    }

    fn report(&mut self, to: &Channel<TestEvent>) {
        let news = self.news();
        if !news.is_empty() {
            to.send(TestEvent::Happened(news));
        }
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub async fn run(
    request: Request,
    on_event: Channel<TaskEvent>,
    on_test: Channel<TestEvent>,
    state: &TaskState,
) -> AppResult<TaskResult> {
    let project = project_dir(&request.project)?;
    let guard = state.begin()?;
    let started = Instant::now();
    let counting = request.only.is_empty().then(|| {
        let (folders, found) = (request.folders, on_test.clone());
        tokio::task::spawn_blocking(move || found.send(TestEvent::Found(count(&folders))))
    });
    let (out, forwarder) = TaskOutput::start(on_event);
    let result = async {
        let task = task(request.module.as_deref());
        out.stage(tr!("сборка", "building"));
        std::fs::create_dir_all(&request.data)?;
        // Always at the same place, or Gradle would forget what it knows of the project.
        let script = request.data.join("tests.init.gradle");
        if std::fs::read(&script).ok().as_deref() != Some(SCRIPT.as_bytes()) {
            std::fs::write(&script, SCRIPT)?;
        }
        let mut journal = Journal::create(&request.data)?;
        shell_env::get().await;
        let sdk = sdk::locate(Some(&project)).ok();
        let script = script.to_string_lossy();
        // One failure must not keep the other modules from being tested.
        let args = ["--init-script", &script, "--continue", &task];
        let mut cmd = gradle_command(&project, sdk.as_ref(), &args, &out).await?;
        cmd.env("STUDIOLITE_TEST_EVENTS", &journal.path)
            .env("STUDIOLITE_TEST_VARIANT", &request.variant)
            .env("STUDIOLITE_TESTS", request.only.join("\n"));
        let status = {
            let work = run_streaming(cmd, "gradlew", &guard.handle, &out);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    status = &mut work => break status,
                    _ = tokio::time::sleep(POLL) => journal.report(&on_test),
                }
            }
        };
        journal.report(&on_test);
        Ok(exit_code(status?))
    }
    .await;
    drop(out);
    let _ = forwarder.await;
    if let Some(counting) = counting {
        let _ = counting.await;
    }
    finish(result, started, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_the_task_of_a_module() {
        assert_eq!(task(None), "studioLiteTests");
        assert_eq!(task(Some(":core:data")), ":core:data:studioLiteTests");
        assert_eq!(task(Some("app")), ":app:studioLiteTests");
        assert_eq!(task(Some("")), ":studioLiteTests");
    }

    #[test]
    fn counts_the_tests_of_a_module() {
        let root = std::env::temp_dir().join(format!("studiolite-count-{}", std::process::id()));
        let write = |path: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "@Test\nfun a() {}\n@Test fun b() {}\n").unwrap();
        };
        for set in ["test", "testDebug", "commonTest", "androidUnitTest"] {
            write(&format!("src/{set}/kotlin/shop/ATest.kt"));
        }
        for set in ["main", "androidTest", "iosTest", "testRelease"] {
            write(&format!("src/{set}/kotlin/shop/ATest.kt"));
        }
        write("src/test/resources/note.txt");
        assert_eq!(count(std::slice::from_ref(&root)), 8);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_only_whole_lines() {
        let mut journal = Journal::create(&std::env::temp_dir()).unwrap();
        let line = r#"{"event":"started","task":"t","class":"c","name":"n","title":"тест"}"#;
        let add = |journal: &Journal, bytes: &[u8]| {
            use std::io::Write;
            let file = File::options().append(true).open(&journal.path);
            file.unwrap().write_all(bytes).unwrap();
        };
        assert!(journal.news().is_empty());
        // Cut in the middle of a letter.
        let (start, end) = line.as_bytes().split_at(line.len() - 5);
        add(&journal, start);
        assert!(journal.news().is_empty());
        add(&journal, end);
        add(&journal, b"\nnot json\n");
        assert_eq!(journal.news(), [Event::parse(line).unwrap()]);
        assert!(journal.news().is_empty());
        let path = journal.path.clone();
        drop(journal);
        assert!(!path.exists());
    }
}
