//! Lines of `logcat -v threadtime`: what they say, which of them are wanted, crashes in them.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use super::search::pattern;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Level {
    #[default]
    Verbose,
    Debug,
    Info,
    Warning,
    Error,
    Fatal,
}

impl Level {
    pub fn letter(self) -> char {
        match self {
            Self::Verbose => 'V',
            Self::Debug => 'D',
            Self::Info => 'I',
            Self::Warning => 'W',
            Self::Error => 'E',
            Self::Fatal => 'F',
        }
    }

    pub fn from_letter(letter: char) -> Option<Self> {
        let all = [
            Self::Verbose,
            Self::Debug,
            Self::Info,
            Self::Warning,
            Self::Error,
            Self::Fatal,
        ];
        all.into_iter().find(|level| level.letter() == letter)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// `12-25 10:14:00.123` by the clock of the device.
    pub time: String,
    pub pid: u32,
    pub tid: u32,
    pub level: Level,
    pub tag: String,
    pub text: String,
}

/// `12-25 10:14:00.123  1234  5678 I Tag     : text`. Some devices add a user after the time.
pub fn parse(raw: &str) -> Option<Line> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| {
        let head = r"^(?:\d{4}-)?(\d\d-\d\d \d\d:\d\d:\d\d\.\d{3})\d*\s+(?:[a-z]\w*\s+)?(\d+)\s+(\d+) ([VDIWEFA]) ";
        Regex::new(head).expect("a valid pattern")
    });
    let head = HEAD.captures(raw)?;
    let rest = &raw[head.get(0)?.end()..];
    // A tag may have colons of its own, but not followed by a space.
    let (tag, text) = match rest.split_once(": ") {
        Some(parts) => parts,
        None => (rest.strip_suffix(':')?, ""),
    };
    let letter = head[4].chars().next()?;
    Some(Line {
        time: head[1].to_string(),
        pid: head[2].parse().ok()?,
        tid: head[3].parse().ok()?,
        // Assert is what Fatal is called in the code of applications.
        level: Level::from_letter(if letter == 'A' { 'F' } else { letter })?,
        tag: tag.trim_end().to_string(),
        text: text.replace('\t', "    "),
    })
}

/// Processes from what `ps` writes: a header with `PID` and `NAME`, then a row for each.
pub fn processes(output: &str) -> Vec<(u32, String)> {
    let mut rows = output.lines();
    let Some(header) = rows.find(|row| row.contains("PID") && row.contains("NAME")) else {
        return Vec::new();
    };
    let Some(at) = header.split_whitespace().position(|name| name == "PID") else {
        return Vec::new();
    };
    let read = |row: &str| {
        let words: Vec<&str> = row.split_whitespace().collect();
        let name = *words.last()?;
        // One that has no name of its own yet.
        let ready = !name.starts_with('<') && !name.starts_with("zygote") && name != "usap64";
        let pid = words.get(at)?.parse().ok()?;
        ready.then(|| (pid, name.to_string()))
    };
    rows.filter_map(read).collect()
}

/// What the system says about a process of some application.
#[derive(Debug, PartialEq)]
pub enum About {
    Started {
        pid: u32,
        name: String,
    },
    /// It is gone, hangs or was killed.
    Other {
        name: String,
    },
}

pub fn about(line: &Line) -> Option<About> {
    static STARTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^Start proc (\d+):([\w.:]+)/").expect("a valid pattern"));
    static CRASHED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^Process: ([\w.:]+), PID: (\d+)").expect("a valid pattern"));
    static OTHER: LazyLock<Regex> = LazyLock::new(|| {
        let other = r"^(?:Process ([\w.:]+) \(pid \d+\) has died|ANR in ([\w.:]+)|Killing \d+:([\w.:]+)/|Force stopping ([\w.:]+) )";
        Regex::new(other).expect("a valid pattern")
    });
    match line.tag.as_str() {
        "ActivityManager" => {
            if let Some(found) = STARTED.captures(&line.text) {
                let (pid, name) = (found[1].parse().ok()?, found[2].to_string());
                return Some(About::Started { pid, name });
            }
            let found = OTHER.captures(&line.text)?;
            let name = found.iter().skip(1).flatten().next()?;
            Some(About::Other {
                name: name.as_str().to_string(),
            })
        }
        "AndroidRuntime" => {
            let found = CRASHED.captures(&line.text)?;
            Some(About::Started {
                pid: found[2].parse().ok()?,
                name: found[1].to_string(),
            })
        }
        _ => None,
    }
}

/// Whether a process belongs to the application. `exact` is false for a name from a build
/// script, to which a variant may have added something.
pub fn belongs(process: &str, package: &str, exact: bool) -> bool {
    process.strip_prefix(package).is_some_and(|rest| {
        rest.is_empty() || rest.starts_with(':') || (!exact && rest.starts_with('.'))
    })
}

/// A place in the code named in a line: `(CartScreen.kt:42)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub file: String,
    /// From one.
    pub line: usize,
    /// Folders of the package, if the line tells: `com/shop/ui`.
    pub folder: String,
    /// Where it is in the text, in bytes.
    pub range: Range<usize>,
}

pub fn place(text: &str) -> Option<Place> {
    static PLACE: LazyLock<Regex> = LazyLock::new(|| {
        let place = r"(?:([\w.$]+)\.[\w$<>-]+)?\(([\w$-]+\.(?:kt|java)):(\d+)\)";
        Regex::new(place).expect("a valid pattern")
    });
    // Nearly no line has one.
    if !text.contains(".kt:") && !text.contains(".java:") {
        return None;
    }
    let found = PLACE.captures(text)?;
    let file = found.get(2)?;
    let line = found.get(3)?;
    let class = found.get(1).map_or("", |class| class.as_str());
    let package = class.rsplit_once('.').map_or("", |(package, _)| package);
    Some(Place {
        file: file.as_str().to_string(),
        line: line.as_str().parse().ok().filter(|line| *line > 0)?,
        folder: package.replace('.', "/"),
        range: file.start()..line.end(),
    })
}

/// The file of the project that is meant. Several may have the same name.
pub fn file_of<'a>(place: &Place, files: &'a [String]) -> Option<&'a str> {
    let named = files.iter().filter(|path| {
        let rest = path.strip_suffix(&place.file);
        rest.is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
    });
    let common = |path: &&String| {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let (mut a, mut b) = (folder.rsplit('/'), place.folder.rsplit('/'));
        let mut count = 0;
        while let (Some(x), Some(y)) = (a.next(), b.next()) {
            if x != y {
                break;
            }
            count += 1;
        }
        count
    };
    named.max_by_key(common).map(String::as_str)
}

/// What is typed to find lines: words, all of which have to be there, `-word`, `tag:Name`,
/// `-tag:Name`, `"several words"`.
#[derive(Debug, Default)]
pub struct Query {
    words: Vec<Regex>,
    without: Vec<Regex>,
    tags: Vec<String>,
    hidden_tags: Vec<String>,
}

/// Splits at spaces that are not between quotes. The quotes are removed.
fn words(text: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => words.push(String::new()),
            c => words.last_mut().expect("never empty").push(c),
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

/// What to add to a query to see only a tag, or not to see it.
pub fn tag_filter(tag: &str, hide: bool) -> String {
    let quote = if tag.contains(char::is_whitespace) {
        "\""
    } else {
        ""
    };
    let sign = if hide { "-" } else { "" };
    format!("{sign}{quote}tag:{tag}{quote}")
}

impl Query {
    pub fn new(text: &str) -> Self {
        let mut query = Self::default();
        for word in words(text) {
            let (hide, word) = match word.strip_prefix('-') {
                // A dash alone is being typed, or is looked for.
                Some(rest) if !rest.is_empty() => (true, rest),
                _ => (false, word.as_str()),
            };
            match (word.strip_prefix("tag:"), hide) {
                (Some(""), _) => {}
                (Some(tag), false) => query.tags.push(tag.to_lowercase()),
                (Some(tag), true) => query.hidden_tags.push(tag.to_lowercase()),
                (None, false) => query.words.extend(pattern(word)),
                (None, true) => query.without.extend(pattern(word)),
            }
        }
        query
    }

    /// `lines` are those of one message.
    pub fn matches(&self, tag: &str, lines: &[String]) -> bool {
        let has = |word: &Regex| word.is_match(tag) || lines.iter().any(|line| word.is_match(line));
        let named = |tags: &[String]| {
            let tag = tag.to_lowercase();
            tags.contains(&tag)
        };
        (self.tags.is_empty() || named(&self.tags))
            && (self.hidden_tags.is_empty() || !named(&self.hidden_tags))
            && self.words.iter().all(has)
            && !self.without.iter().any(has)
    }

    /// Where the words are, in bytes, in order and without overlaps.
    pub fn marks(&self, text: &str) -> Vec<Range<usize>> {
        let found = self.words.iter().flat_map(|word| word.find_iter(text));
        let mut found: Vec<Range<usize>> = found.map(|found| found.range()).collect();
        found.sort_by_key(|range| (range.start, range.end));
        let mut marks: Vec<Range<usize>> = Vec::new();
        for range in found {
            match marks.last_mut() {
                Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                _ => marks.push(range),
            }
        }
        marks
    }
}

/// An application that has crashed or hangs.
#[derive(Debug, Clone, PartialEq)]
pub struct Crash {
    pub time: String,
    pub pid: u32,
    pub process: String,
    /// All that was written about it.
    pub lines: Vec<String>,
    pub hangs: bool,
}

impl Crash {
    /// A crash this line begins.
    pub fn begins(line: &Line) -> Option<Self> {
        let new = |process: &str, hangs| Self {
            time: line.time.clone(),
            pid: line.pid,
            process: process.to_string(),
            lines: vec![line.text.clone()],
            hangs,
        };
        match line.tag.as_str() {
            "AndroidRuntime" if line.text.starts_with("FATAL EXCEPTION") => Some(new("", false)),
            "libc" if line.text.starts_with("Fatal signal") => {
                // `…, pid 1234 (com.shop)`
                let name = line
                    .text
                    .rsplit_once(" (")
                    .and_then(|(_, end)| end.strip_suffix(')'));
                Some(new(name.unwrap_or(""), false))
            }
            "ActivityManager" => {
                let name = line.text.strip_prefix("ANR in ")?;
                Some(new(name.split_whitespace().next()?, true))
            }
            _ => None,
        }
    }

    /// Takes a line that goes on telling about it. False if the line is about something else.
    pub fn takes(&mut self, line: &Line) -> bool {
        let same = match line.tag.as_str() {
            "AndroidRuntime" => !self.hangs && line.level >= Level::Error,
            // The load of the processor that follows is of no use.
            "ActivityManager" => self.hangs && self.lines.len() < 5 && line.level >= Level::Error,
            _ => false,
        };
        if !same || line.pid != self.pid || line.text.starts_with("FATAL EXCEPTION") {
            return false;
        }
        if let Some(About::Started { name, .. }) = about(line) {
            self.process = name;
        }
        self.lines.push(line.text.clone());
        true
    }

    /// The exception all began with.
    pub fn cause(&self) -> &str {
        let lines = &self.lines;
        if self.hangs {
            let reason = lines.iter().find_map(|line| line.strip_prefix("Reason: "));
            return reason.unwrap_or(tr!("Приложение не отвечает", "The app is not responding"));
        }
        let causes = lines.iter().rev();
        if let Some(cause) = causes
            .filter_map(|line| line.strip_prefix("Caused by: "))
            .next()
        {
            return cause;
        }
        let begins =
            |line: &&String| !line.starts_with("FATAL EXCEPTION") && !line.starts_with("Process: ");
        lines
            .iter()
            .find(begins)
            .or(lines.first())
            .map_or("", |line| line)
    }

    /// The first place in the project's own code, beginning from the cause.
    pub fn place<'a>(&self, files: &'a [String]) -> Option<(Place, &'a str)> {
        let cause = self
            .lines
            .iter()
            .rposition(|line| line.starts_with("Caused by: "));
        let (before, after) = self.lines.split_at(cause.unwrap_or(0));
        after.iter().chain(before).find_map(|line| {
            let place = place(line)?;
            let file = file_of(&place, files)?;
            Some((place, file))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(tag: &str, text: &str) -> Line {
        let raw = format!("12-25 10:14:00.123  1234  5678 E {tag:<8}: {text}");
        parse(&raw).unwrap()
    }

    #[test]
    fn reads_lines() {
        let read = parse("12-25 10:14:00.123  1234  5678 W My:Tag  : a: \tb").unwrap();
        assert_eq!(
            (read.pid, read.tid, read.level),
            (1234, 5678, Level::Warning)
        );
        assert_eq!(
            (read.tag.as_str(), read.text.as_str()),
            ("My:Tag", "a:     b")
        );
        assert_eq!(read.time, "12-25 10:14:00.123");
        // An empty message, one with a user and one with microseconds.
        assert_eq!(parse("12-25 10:14:00.123  1  2 F Tag:").unwrap().text, "");
        let read = parse("12-25 10:14:00.123  u0_a7  1  2 A Tag: x").unwrap();
        assert_eq!((read.pid, read.level), (1, Level::Fatal));
        assert_eq!(
            parse("2026-12-25 10:14:00.123456  1  2 I Tag: x")
                .unwrap()
                .time,
            "12-25 10:14:00.123"
        );
        assert_eq!(parse("--------- beginning of main"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn learns_the_names_of_processes() {
        let new =
            "  PID NAME\n    1 init\n  900 zygote64\n 1234 com.shop:sync\n 77 <pre-initialized>";
        let expected = [(1, "init".to_string()), (1234, "com.shop:sync".to_string())];
        assert_eq!(processes(new), expected);
        let old = "USER     PID   PPID  VSIZE  RSS   WCHAN    PC   NAME\nu0_a7  1234  88  1  2 ffff 0 S com.shop";
        assert_eq!(processes(old), [(1234, "com.shop".to_string())]);
        assert!(processes("sh: ps: not found").is_empty());

        let started = |pid, name: &str| About::Started {
            pid,
            name: name.into(),
        };
        let other = |name: &str| About::Other { name: name.into() };
        let cases = [
            (
                "ActivityManager",
                "Start proc 77:com.shop:sync/u0a12 for service",
                started(77, "com.shop:sync"),
            ),
            (
                "AndroidRuntime",
                "Process: com.shop, PID: 77",
                started(77, "com.shop"),
            ),
            (
                "ActivityManager",
                "Process com.shop (pid 77) has died: fg TOP",
                other("com.shop"),
            ),
            (
                "ActivityManager",
                "ANR in com.shop (com.shop/.Main)",
                other("com.shop"),
            ),
            (
                "ActivityManager",
                "Killing 77:com.shop/u0a12 (adj 900): empty",
                other("com.shop"),
            ),
        ];
        for (tag, text, expected) in cases {
            assert_eq!(about(&line(tag, text)), Some(expected), "{text}");
        }
        assert_eq!(about(&line("App", "Process: com.shop, PID: 77")), None);
    }

    #[test]
    fn knows_the_processes_of_an_application() {
        for (process, exact, expected) in [
            ("com.shop", true, true),
            ("com.shop:sync", true, true),
            ("com.shopping", false, false),
            ("com.shop.debug", true, false),
            ("com.shop.debug", false, true),
        ] {
            assert_eq!(belongs(process, "com.shop", exact), expected, "{process}");
        }
    }

    #[test]
    fn finds_places_in_the_code() {
        let text = "    at com.shop.ui.CartScreenKt$Cart$1.invoke(CartScreen.kt:42)";
        let found = place(text).unwrap();
        assert_eq!((found.file.as_str(), found.line), ("CartScreen.kt", 42));
        assert_eq!(found.folder, "com/shop/ui");
        assert_eq!(&text[found.range.clone()], "CartScreen.kt:42");
        let files = [
            "a/src/com/old/CartScreen.kt",
            "b/src/com/shop/ui/CartScreen.kt",
            "c/MyCartScreen.kt",
        ];
        let files = files.map(String::from);
        assert_eq!(file_of(&found, &files), Some(files[1].as_str()));
        assert_eq!(file_of(&place("(Other.java:1)").unwrap(), &files), None);
        for text in ["at a.b(Unknown Source:3)", "a.kt: no", "at a.b(A.kt:0)"] {
            assert_eq!(place(text), None);
        }
    }

    #[test]
    fn finds_what_is_typed() {
        let lines = ["Loading cart".to_string(), "Total: 5".to_string()];
        for (query, expected) in [
            ("", true),
            ("CART total", true),
            ("cart basket", false),
            ("\"loading cart\"", true),
            ("\"cart loading\"", false),
            ("cart -total", false),
            ("tag:shop", true),
            ("tag:sho", false),
            ("tag:other tag:Shop", true),
            ("-tag:shop", false),
            ("-tag:other shop", true),
            ("-", false),
            ("tag:", true),
        ] {
            assert_eq!(
                Query::new(query).matches("Shop", &lines),
                expected,
                "{query}"
            );
        }
        let query = Query::new("cart art load");
        assert_eq!(query.marks("Loading cart"), [0..4, 8..12]);
        for tag in ["Shop", "My tag"] {
            let only = Query::new(&tag_filter(tag, false));
            assert!(only.matches(tag, &[]) && !only.matches("Else", &[]));
            assert!(!Query::new(&tag_filter(tag, true)).matches(tag, &[]));
        }
    }

    #[test]
    fn tells_what_a_crash_is_about() {
        let text = [
            "FATAL EXCEPTION: main",
            "Process: com.shop, PID: 1234",
            "java.lang.RuntimeException: Unable to start activity",
            "    at android.app.ActivityThread.main(ActivityThread.java:1)",
            "    at com.shop.Main.onCreate(Main.kt:7)",
            "Caused by: java.lang.NullPointerException: cart",
            "    at com.shop.Cart.load(Cart.kt:42)",
        ];
        let mut crash = Crash::begins(&line("AndroidRuntime", text[0])).unwrap();
        for text in &text[1..] {
            assert!(crash.takes(&line("AndroidRuntime", text)));
        }
        assert!(!crash.takes(&line("Other", "x")));
        assert!(!crash.takes(&line("AndroidRuntime", text[0])));
        assert_eq!(crash.process, "com.shop");
        assert_eq!(crash.cause(), "java.lang.NullPointerException: cart");
        let files = ["src/Main.kt".to_string(), "src/Cart.kt".to_string()];
        assert_eq!(crash.place(&files).unwrap().1, "src/Cart.kt");
        assert_eq!(crash.place(&files[..1]).unwrap().0.line, 7);
        crash.lines.truncate(5);
        assert_eq!(
            crash.cause(),
            "java.lang.RuntimeException: Unable to start activity"
        );

        let mut hang =
            Crash::begins(&line("ActivityManager", "ANR in com.shop (com.shop/.Main)")).unwrap();
        assert!(hang.takes(&line("ActivityManager", "PID: 77")));
        assert!(hang.takes(&line(
            "ActivityManager",
            "Reason: Input dispatching timed out"
        )));
        assert!(hang.hangs && hang.process == "com.shop");
        assert_eq!(hang.cause(), "Input dispatching timed out");

        let native =
            "Fatal signal 11 (SIGSEGV), code 1, fault addr 0x0 in tid 5 (main), pid 5 (com.shop)";
        let native = Crash::begins(&line("libc", native)).unwrap();
        assert_eq!(native.process, "com.shop");
        assert!(native.cause().starts_with("Fatal signal 11"));
    }
}
