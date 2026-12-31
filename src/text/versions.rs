//! Versions of Gradle and of the Android plugin written in the files of a project. Only the
//! numbers are changed, everything else stays as it is.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern is correct")
}

static DISTRIBUTION: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?m)^\s*distributionUrl\s*[=:].*gradle-(\d[\w.+-]*?)-(bin|all)\.zip"));
static SUM: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?m)^\s*distributionSha256Sum\s*[=:]\s*([0-9a-fA-F]+)"));

/// `gradle-wrapper.properties`
#[derive(Debug, PartialEq)]
pub struct Wrapper {
    pub version: String,
    /// `bin` or `all`
    pub kind: String,
    /// Gradle compares what it has downloaded with a sum written there.
    pub has_sum: bool,
}

pub fn wrapper(text: &str) -> Option<Wrapper> {
    let found = DISTRIBUTION.captures(text)?;
    Some(Wrapper {
        version: found[1].into(),
        kind: found[2].into(),
        has_sum: SUM.is_match(text),
    })
}

/// `sum` is needed if there is one already.
pub fn set_wrapper(text: &str, version: &str, sum: Option<&str>) -> Option<String> {
    let mut changes = vec![(DISTRIBUTION.captures(text)?.get(1)?.range(), version)];
    if let Some(old) = SUM.captures(text) {
        changes.push((old.get(1)?.range(), sum?));
    }
    Some(replace(text, changes))
}

fn replace(text: &str, mut changes: Vec<(Range<usize>, &str)>) -> String {
    changes.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut text = text.to_string();
    for (range, new) in changes {
        text.replace_range(range, new);
    }
    text
}

const PLUGINS: &str = r"com\.android\.(?:application|library|test|dynamic-feature|lint|kotlin\.multiplatform\.library)";

/// In build scripts: `id("com.android.application") version "8.13.0"`, or the old
/// `classpath 'com.android.tools.build:gradle:8.13.0'`.
static SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?:{PLUGINS}["']\s*\)?\s*version\s*\(?\s*["']|com\.android\.tools\.build:gradle:)(\d[\w.+-]*)"#
    ))
});
/// A line of a version catalog about the plugin.
static ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?m)^[^#\n]*(?:["']{PLUGINS}["':]|["']com\.android\.tools\.build["':]:?)[^\n]*"#
    ))
});
static REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"version(?:\.ref\s*=|\s*=\s*\{\s*ref\s*=)\s*["']([\w.-]+)["']"#));
static INLINE: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?:version\s*=\s*["']|{PLUGINS}:|build:gradle:)(\d[\w.+-]*)"#
    ))
});

/// Where the version of the Android plugin is written.
fn places(text: &str, catalog: bool) -> Vec<Range<usize>> {
    let group = |regex: &Regex, text: &str| Some(regex.captures(text)?.get(1)?.range());
    if !catalog {
        // Those in comments are changed too, which does no harm.
        let found = SCRIPT.captures_iter(text);
        return found.filter_map(|c| Some(c.get(1)?.range())).collect();
    }
    let mut places = Vec::new();
    for entry in ENTRY.find_iter(text) {
        if let Some(name) = group(&REFERENCE, entry.as_str()) {
            let name = regex::escape(&entry.as_str()[name]);
            let line = regex(&format!(
                r#"(?m)^\s*["']?{name}["']?\s*=\s*["'](\d[^"']*)["']"#
            ));
            places.extend(group(&line, text));
        } else if let Some(found) = group(&INLINE, entry.as_str()) {
            places.push(found.start + entry.start()..found.end + entry.start());
        }
    }
    places.sort_by_key(|place| place.start);
    places.dedup();
    places
}

/// The version of the Android plugin. `catalog` is for `libs.versions.toml`.
pub fn plugin(text: &str, catalog: bool) -> Option<&str> {
    let place = places(text, catalog).into_iter().next()?;
    Some(&text[place])
}

/// None if there is nothing to change.
pub fn set_plugin(text: &str, catalog: bool, version: &str) -> Option<String> {
    let places = places(text, catalog);
    let changes: Vec<_> = places.into_iter().map(|place| (place, version)).collect();
    let new = replace(text, changes);
    (new != text).then_some(new)
}

/// The oldest Gradle that a version of the Android plugin works with, from
/// <https://developer.android.com/build/releases/about-agp>. None if that is not known.
pub fn needed_gradle(plugin: &str) -> Option<&'static str> {
    let mut numbers = plugin.split('.');
    let version = (numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?);
    Some(match version {
        (7, 0) => "7.0",
        (7, 1) => "7.2",
        (7, 2) => "7.3.3",
        (7, 3) => "7.4",
        (7, 4) => "7.5",
        (8, 0 | 1) => "8.0",
        (8, 2) => "8.2",
        (8, 3) => "8.4",
        (8, 4) => "8.6",
        (8, 5 | 6) => "8.7",
        (8, 7) => "8.9",
        (8, 8) => "8.10.2",
        (8, 9 | 10) => "8.11.1",
        (8, 11..=13) => "8.13",
        (9, 0) => "9.1.0",
        (9, 1) => "9.3.1",
        (9, 2) => "9.4.1",
        (9, 3) => "9.5.0",
        (9, 4 | 5) => "9.6.0",
        _ => return None::<&str>,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_which_gradle_a_plugin_needs() {
        assert_eq!(needed_gradle("8.13.2"), Some("8.13"));
        assert_eq!(needed_gradle("9.0.0-rc01"), Some("9.1.0"));
        assert_eq!(needed_gradle("99.0.0"), None);
        assert_eq!(needed_gradle("x"), None);
    }

    #[test]
    fn changes_the_wrapper() {
        let text = "# 1\ndistributionBase=GRADLE_USER_HOME\r\n\
                    distributionUrl=https\\://services.gradle.org/distributions/gradle-8.14.3-bin.zip\r\n";
        let found = wrapper(text).unwrap();
        assert_eq!(
            (found.version.as_str(), found.kind.as_str()),
            ("8.14.3", "bin")
        );
        assert!(!found.has_sum);
        let new = set_wrapper(text, "9.1.0", None).unwrap();
        assert_eq!(new, text.replace("8.14.3", "9.1.0"));
        // A sum of another archive would stop the build.
        let summed = format!("distributionSha256Sum=ab12\n{text}").replace("-bin", "-all");
        assert!(wrapper(&summed).unwrap().has_sum);
        assert_eq!(set_wrapper(&summed, "9.1.0", None), None);
        let new = set_wrapper(&summed, "9.1.0", Some("cd34")).unwrap();
        assert!(new.contains("Sum=cd34\n") && new.contains("gradle-9.1.0-all.zip"));
        // A candidate for a release, from a mirror.
        let own = "distributionUrl=https\\://mirror/gradle-9.0-rc-1-bin.zip";
        assert_eq!(wrapper(own).unwrap().version, "9.0-rc-1");
        assert_eq!(wrapper("distributionUrl="), None);
    }

    #[test]
    fn changes_the_plugin_in_a_catalog() {
        let text = r#"[versions]
kotlin = "2.1.0"
agp = "8.7.3" # the plugin

[libraries]
tools = { group = "com.android.tools.build", name = "gradle", version.ref = "agp" }
core = { module = "androidx.core:core", version = "1.0" }

[plugins]
android-application = { id = "com.android.application", version.ref = "agp" }
android-library = { id = "com.android.library", version = "8.7.3" }
test = "com.android.test:8.7.3"
kotlin = { id = "org.jetbrains.kotlin.android", version.ref = "kotlin" }
"#;
        assert_eq!(plugin(text, true), Some("8.7.3"));
        assert_eq!(
            set_plugin(text, true, "8.13.0").unwrap(),
            text.replace("8.7.3", "8.13.0")
        );
        assert_eq!(set_plugin(text, true, "8.7.3"), None);
        assert_eq!(plugin("[versions]\nagp = \"8.1\"", true), None);
    }

    #[test]
    fn changes_the_plugin_in_scripts() {
        for text in [
            "plugins { id(\"com.android.application\") version \"8.1.0\" apply false }",
            "plugins { id 'com.android.library' version '8.1.0' }",
            "classpath 'com.android.tools.build:gradle:8.1.0'",
            "classpath(\"com.android.tools.build:gradle:8.1.0\")",
        ] {
            assert_eq!(plugin(text, false), Some("8.1.0"), "{text}");
            let new = set_plugin(text, false, "9.0.0").unwrap();
            assert_eq!(new, text.replace("8.1.0", "9.0.0"));
        }
        // The number is somewhere else.
        for text in [
            "classpath \"com.android.tools.build:gradle:$agp\"",
            "id(\"com.android.application\")",
            "id(\"org.jetbrains.kotlin.android\") version \"2.0\"",
        ] {
            assert_eq!(plugin(text, false), None, "{text}");
        }
    }
}
