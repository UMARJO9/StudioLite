//! Which colour a line of build output gets.

use crate::backend::process::Stream;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Normal,
    Error,
    Warning,
    Info,
    Success,
}

/// `e:` / `w:` are Kotlin compiler prefixes; the words cover Gradle, AAPT, javac and lint.
const ERROR_WORDS: &[&str] = &["error", "errors", "failed", "failure", "exception"];
const WARNING_WORDS: &[&str] = &["warn", "warns", "warning", "warnings", "deprecated"];

pub fn classify(stream: Stream, text: &str) -> Level {
    if matches!(stream, Stream::Info) {
        return Level::Info;
    }
    if text.starts_with("BUILD SUCCESSFUL") {
        return Level::Success;
    }
    let has = |words: &[&str]| {
        text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| words.iter().any(|w| w.eq_ignore_ascii_case(word)))
    };
    if text.starts_with("e: ") || text.starts_with("Caused by:") || has(ERROR_WORDS) {
        Level::Error
    } else if text.starts_with("w: ") || has(WARNING_WORDS) {
        Level::Warning
    } else {
        Level::Normal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_build_output() {
        let cases = [
            (
                "e: file:///app/Main.kt:12:5 Unresolved reference: foo",
                Level::Error,
            ),
            ("> Task :app:compileDebugKotlin FAILED", Level::Error),
            ("FAILURE: Build failed with an exception.", Level::Error),
            ("Caused by: java.lang.IllegalStateException", Level::Error),
            ("error: cannot find symbol", Level::Error),
            (
                "w: file:///app/Main.kt:3:1 Parameter is never used",
                Level::Warning,
            ),
            (
                "warning: [options] source value 8 is obsolete",
                Level::Warning,
            ),
            ("WARNING: API is deprecated", Level::Warning),
            ("BUILD SUCCESSFUL in 12s", Level::Success),
            ("> Task :app:mergeDebugResources UP-TO-DATE", Level::Normal),
        ];
        for (text, level) in cases {
            assert_eq!(classify(Stream::Stdout, text), level, "{text}");
        }
        let own = classify(Stream::Info, "> gradlew :app:assembleDebug (error?)");
        assert_eq!(own, Level::Info);
    }
}
