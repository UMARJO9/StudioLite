//! Unit tests as they run, from the lines written by `assets/gradle/tests.init.gradle`.

use std::collections::HashMap;

use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Running,
    Passed,
    Failed,
    Skipped,
    /// Was running when the tests were stopped.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Event {
    event: String,
    /// The Gradle task: `:app:testDebugUnitTest`.
    task: String,
    class: String,
    name: String,
    title: String,
    result: Option<String>,
    ms: Option<u64>,
    trace: Option<String>,
}

impl Event {
    pub fn parse(line: &str) -> Option<Self> {
        serde_json::from_str(line).ok()
    }
}

#[derive(Debug)]
pub struct Test {
    /// As Gradle calls it: `adds`, `adds()`, `adds(int)[1]`.
    pub name: String,
    /// As the user knows it.
    pub title: String,
    pub status: Status,
    pub ms: u64,
    /// Of what it failed with; empty otherwise.
    pub trace: String,
}

#[derive(Debug)]
pub struct Class {
    pub task: String,
    /// With the package.
    pub name: String,
    pub tests: Vec<Test>,
    index: HashMap<String, usize>,
}

impl Class {
    /// The package and the name in it.
    pub fn parts(&self) -> (&str, &str) {
        self.name.rsplit_once('.').unwrap_or(("", &self.name))
    }

    /// `:app`, or nothing for the root project.
    pub fn module(&self) -> &str {
        self.task.rsplit_once(':').map_or("", |(module, _)| module)
    }

    pub fn count(&self, status: Status) -> usize {
        self.tests.iter().filter(|t| t.status == status).count()
    }

    pub fn ms(&self) -> u64 {
        self.tests.iter().map(|test| test.ms).sum()
    }

    /// What there is to say of all of it.
    pub fn status(&self) -> Status {
        let order = [
            Status::Failed,
            Status::Running,
            Status::Interrupted,
            Status::Passed,
        ];
        let found = order.into_iter().find(|status| self.count(*status) > 0);
        found.unwrap_or(Status::Skipped)
    }
}

#[derive(Debug, Default)]
pub struct TestRun {
    /// In the order they began.
    pub classes: Vec<Class>,
    index: HashMap<(String, String), usize>,
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub running: usize,
    /// How many there should be.
    pub expected: Option<usize>,
}

/// `adds` for `adds(int)[1]`.
fn method(name: &str) -> &str {
    let end = name.find(['(', '[']).filter(|end| *end > 0);
    name[..end.unwrap_or(name.len())].trim_end()
}

fn title(name: &str, title: &str) -> String {
    // One of several with different values: `[1] 5` says nothing by itself.
    if title.starts_with('[') && method(name) != name {
        return format!("{} {title}", method(name));
    }
    let title = if title.is_empty() { name } else { title };
    title.strip_suffix("()").unwrap_or(title).to_string()
}

/// How Gradle is asked for this test.
pub fn pattern(class: &str, name: &str) -> String {
    let method = method(name);
    // With values in the name, it is all of them together.
    let rest = &name[method.len()..];
    let any = if rest.is_empty() || rest == "()" {
        ""
    } else {
        "*"
    };
    format!("{class}.{method}{any}")
}

/// The line, from 0, where a test is written.
pub fn line_of(source: &str, name: &str) -> Option<usize> {
    let method = method(name);
    let written = [
        format!("fun `{method}`"),
        format!("fun {method}("),
        format!("void {method}("),
    ];
    let mut lines = source.lines();
    lines.position(|line| written.iter().any(|text| line.contains(text)))
}

/// How many tests a source file has, not counting how many times each is run.
pub fn count(source: &str) -> usize {
    let names = ["@Test", "@ParameterizedTest", "@org.junit.Test"];
    let is_test = |line: &str| {
        names.iter().any(|name| {
            let rest = line.trim_start().strip_prefix(name);
            // Not `@TestFactory` and the like.
            rest.is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '.'))
        })
    };
    source.lines().filter(|line| is_test(line)).count()
}

impl TestRun {
    pub fn done(&self) -> usize {
        self.passed + self.failed + self.skipped
    }

    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// Never less than what is there already.
    pub fn total(&self) -> Option<usize> {
        let seen = self.done() + self.running;
        self.expected.map(|expected| expected.max(seen))
    }

    /// Never all of it: that is for the end to say.
    pub fn percent(&self) -> Option<u32> {
        let total = self.total().filter(|total| *total > 0)?;
        Some((self.done() * 100 / total).min(99) as u32)
    }

    fn counter(&mut self, status: Status) -> Option<&mut usize> {
        match status {
            Status::Running => Some(&mut self.running),
            Status::Passed => Some(&mut self.passed),
            Status::Failed => Some(&mut self.failed),
            Status::Skipped => Some(&mut self.skipped),
            Status::Interrupted => None,
        }
    }

    pub fn read(&mut self, event: Event) {
        let status = match (event.event.as_str(), event.result.as_deref()) {
            ("started", _) => Status::Running,
            (_, Some("SUCCESS")) => Status::Passed,
            (_, Some("SKIPPED")) => Status::Skipped,
            (_, Some("FAILURE")) => Status::Failed,
            _ => return,
        };
        let key = (event.task, event.class);
        let at = match self.index.get(&key) {
            Some(at) => *at,
            None => {
                let at = self.classes.len();
                self.classes.push(Class {
                    task: key.0.clone(),
                    name: key.1.clone(),
                    tests: Vec::new(),
                    index: HashMap::new(),
                });
                self.index.insert(key, at);
                at
            }
        };
        let class = &mut self.classes[at];
        let test = Test {
            title: title(&event.name, &event.title),
            name: event.name,
            status,
            ms: event.ms.unwrap_or(0),
            trace: event.trace.unwrap_or_default(),
        };
        // Begun before, or run once more after a failure.
        let former = match class.index.get(&test.name) {
            Some(at) => Some(std::mem::replace(&mut class.tests[*at], test).status),
            None => {
                class.index.insert(test.name.clone(), class.tests.len());
                class.tests.push(test);
                None
            }
        };
        if let Some(count) = former.and_then(|former| self.counter(former)) {
            *count -= 1;
        }
        if let Some(count) = self.counter(status) {
            *count += 1;
        }
    }

    /// Nothing more will come.
    pub fn finish(&mut self) {
        self.running = 0;
        let tests = self.classes.iter_mut().flat_map(|class| &mut class.tests);
        for test in tests.filter(|test| test.status == Status::Running) {
            test.status = Status::Interrupted;
        }
    }

    /// What to ask Gradle for to run the failed ones again.
    pub fn failed_patterns(&self) -> Vec<String> {
        let mut patterns = Vec::new();
        for class in &self.classes {
            for test in class.tests.iter().filter(|t| t.status == Status::Failed) {
                let pattern = pattern(&class.name, &test.name);
                if !patterns.contains(&pattern) {
                    patterns.push(pattern);
                }
            }
        }
        patterns
    }

    /// The class and the test in it.
    pub fn first_failed(&self) -> Option<(usize, usize)> {
        self.classes.iter().enumerate().find_map(|(at, class)| {
            let mut tests = class.tests.iter();
            Some((at, tests.position(|test| test.status == Status::Failed)?))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(class: &str, name: &str) -> String {
        format!(
            r#"{{"event":"started","task":":app:test","class":"{class}","name":"{name}","title":"{name}"}}"#
        )
    }

    fn finished(class: &str, name: &str, result: &str) -> String {
        format!(
            r#"{{"event":"finished","result":"{result}","ms":5,"task":":app:test","class":"{class}","name":"{name}","title":"{name}","trace":"x"}}"#
        )
    }

    fn read(run: &mut TestRun, line: String) {
        run.read(Event::parse(&line).expect("a line of the script"));
    }

    #[test]
    fn follows_the_tests() {
        let mut run = TestRun {
            expected: Some(4),
            ..Default::default()
        };
        read(&mut run, started("shop.CartTest", "adds"));
        assert_eq!((run.running, run.percent()), (1, Some(0)));
        read(&mut run, finished("shop.CartTest", "adds", "SUCCESS"));
        read(&mut run, started("shop.PriceTest", "many(int)[2]"));
        read(
            &mut run,
            finished("shop.PriceTest", "many(int)[2]", "FAILURE"),
        );
        assert_eq!((run.passed, run.failed, run.running), (1, 1, 0));
        assert_eq!(run.percent(), Some(50));
        assert_eq!(run.first_failed(), Some((1, 0)));
        assert_eq!(run.failed_patterns(), ["shop.PriceTest.many*"]);
        assert_eq!(run.classes[1].parts(), ("shop", "PriceTest"));
        assert_eq!(run.classes[1].module(), ":app");

        // Run once more by a plugin, and it is all right now.
        read(&mut run, started("shop.PriceTest", "many(int)[2]"));
        assert_eq!((run.failed, run.running), (0, 1));
        read(
            &mut run,
            finished("shop.PriceTest", "many(int)[2]", "SUCCESS"),
        );
        assert_eq!((run.passed, run.classes[1].tests.len()), (2, 1));

        // More than expected is not more than everything.
        for number in 0..5 {
            read(
                &mut run,
                finished("shop.PriceTest", &format!("t{number}"), "SKIPPED"),
            );
        }
        assert_eq!((run.total(), run.percent()), (Some(7), Some(99)));

        read(&mut run, started("shop.LongTest", "waits"));
        run.finish();
        assert_eq!(run.classes[2].status(), Status::Interrupted);
        assert_eq!((run.running, run.done()), (0, 7));
        assert!(Event::parse("{\"event\":").is_none());
    }

    #[test]
    fn names_tests() {
        assert_eq!(title("adds()", "adds()"), "adds");
        assert_eq!(title("adds()", "Цена со скидкой"), "Цена со скидкой");
        assert_eq!(title("many(int)[1]", "[1] 5"), "many [1] 5");
        assert_eq!(title("sum[0]", "sum[0]"), "sum[0]");
        assert_eq!(pattern("a.B", "adds()"), "a.B.adds");
        assert_eq!(pattern("a.B", "adds two"), "a.B.adds two");
        assert_eq!(pattern("a.B$In", "sum[0]"), "a.B$In.sum*");
    }

    #[test]
    fn finds_tests_in_the_code() {
        let source = "class T {\n    @Test\n    fun `adds two`() {}\n    // @Test\n    \
                      @Test fun adds() = run {}\n    @TestFactory\n    fun many() {}\n    \
                      @Test(expected = X::class)\n    fun throws() {}\n    @ParameterizedTest\n}";
        assert_eq!(count(source), 4);
        assert_eq!(line_of(source, "adds two"), Some(2));
        assert_eq!(line_of(source, "adds()"), Some(4));
        assert_eq!(line_of(source, "gone"), None);
        assert_eq!(line_of("  public void adds() {", "adds"), Some(0));
    }
}
