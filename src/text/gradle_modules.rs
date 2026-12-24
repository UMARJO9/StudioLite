//! Finds out from Gradle's scripts which modules a project has. The scripts are only read, never
//! run, so what they compute is not known.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModuleKind {
    App,
    /// A part of the application that is installed on demand.
    Feature,
    Library,
    Multiplatform,
    /// Plain Kotlin or Java, without Android.
    Jvm,
    Test,
    Other,
}

/// What a settings script says.
#[derive(Debug, Default, PartialEq)]
pub struct Included {
    /// Names such as `:core:data` with folders relative to the project.
    pub modules: Vec<(String, String)>,
    /// Some modules are included by code, so they are not in the list.
    pub incomplete: bool,
}

/// The script without comments. Strings, which may look like comments, are kept.
fn without_comments(script: &str) -> String {
    let mut result = String::with_capacity(script.len());
    let mut chars = script.chars().peekable();
    let mut quote = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(_), '\\') => {
                result.push(c);
                result.extend(chars.next());
                continue;
            }
            // An apostrophe must not swallow the rest of the script.
            (Some(open), _) if c == open || c == '\n' => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '/') if chars.peek() == Some(&'/') => {
                while chars.next_if(|c| *c != '\n').is_some() {}
                continue;
            }
            (None, '/') if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
                result.push(' ');
                continue;
            }
            _ => {}
        }
        result.push(c);
    }
    result
}

/// The string `text` starts with, and what follows it.
fn literal(text: &str) -> Option<(&str, &str)> {
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let (content, rest) = text[1..].split_once(quote)?;
    (!content.contains('\n')).then_some((content, rest))
}

/// What follows each use of `word` as a whole word.
fn uses<'a>(script: &'a str, word: &'a str) -> impl Iterator<Item = &'a str> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    script.match_indices(word).filter_map(move |(at, _)| {
        let rest = &script[at + word.len()..];
        let whole = !script[..at].ends_with(is_word) && !rest.starts_with(is_word);
        whole.then_some(rest)
    })
}

/// Reads `settings.gradle` or `settings.gradle.kts`.
pub fn included(settings: &str) -> Included {
    let script = without_comments(settings);
    let mut result = Included::default();
    for rest in uses(&script, "include") {
        let mut rest = rest.trim_start();
        rest = rest.strip_prefix('(').unwrap_or(rest).trim_start();
        let mut found = false;
        while let Some((name, after)) = literal(rest) {
            if name.contains('$') {
                break;
            }
            found = true;
            let folder = name.trim_matches(':').replace(':', "/");
            let name = format!(":{}", name.trim_matches(':'));
            if !folder.is_empty() && !result.modules.iter().any(|m| m.0 == name) {
                result.modules.push((name, folder));
            }
            match after.trim_start().strip_prefix(',') {
                Some(next) => rest = next.trim_start(),
                None => {
                    rest = "";
                    break;
                }
            }
        }
        // A comma may also follow the last name.
        let ended = rest.is_empty() || rest.starts_with(')');
        // Something other than a call, such as `include` inside a repository filter's name.
        result.incomplete |= !found || !ended;
    }
    // project(":name").projectDir = file("folder")
    for rest in uses(&script, "project") {
        let rest = rest.trim_start().strip_prefix('(').unwrap_or("");
        let Some((name, rest)) = literal(rest.trim_start()) else {
            continue;
        };
        let line = rest.lines().next().unwrap_or("");
        let Some((_, value)) = line.split_once("projectDir") else {
            continue;
        };
        let folder = value.find(['"', '\'']).and_then(|at| literal(&value[at..]));
        let module = result.modules.iter_mut().find(|m| m.0 == name);
        if let (Some((folder, _)), Some(module)) = (folder, module)
            && !folder.contains('$')
        {
            let folder = folder.replace('\\', "/");
            module.1 = folder.trim_start_matches("./").trim_matches('/').into();
        }
    }
    result
}

/// Tells the kind of a module by the plugins named in its build script. Plugins of the project
/// itself are recognized too if they are named in the usual way, as `shop.android.library`.
pub fn kind(script: &str) -> ModuleKind {
    let script = without_comments(script);
    let lines = script.lines().filter(|line| !line.contains("apply false"));
    let text = lines.collect::<Vec<_>>().join("\n").to_lowercase();
    let has = |marks: &[&str]| marks.iter().any(|mark| text.contains(mark));
    if has(&[
        "android.application",
        "androidapplication",
        "agp.application",
    ]) {
        ModuleKind::App
    } else if has(&["android.dynamic", "dynamicfeature"]) {
        ModuleKind::Feature
    } else if has(&["com.android.test", "plugins.android.test", "android.test\""]) {
        ModuleKind::Test
    } else if has(&["multiplatform"]) {
        ModuleKind::Multiplatform
    } else if has(&[
        "android.library",
        "androidlibrary",
        "agp.library",
        "android.feature",
    ]) {
        ModuleKind::Library
    } else if has(&[
        "java-library",
        "java.library",
        "kotlin.jvm",
        "kotlinjvm",
        "kotlin(\"jvm\")",
        "jvm.library",
        "id 'java'",
        "id(\"java\")",
    ]) {
        ModuleKind::Jvm
    } else {
        ModuleKind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modules(settings: &str) -> Vec<String> {
        let found = included(settings).modules.into_iter();
        found.map(|(name, dir)| format!("{name}={dir}")).collect()
    }

    #[test]
    fn reads_included_modules() {
        let kotlin = r#"
            pluginManagement { includeBuild("build-logic") }
            dependencyResolutionManagement { repositories { google { content {
                includeGroupByRegex("com\\.android.*") } } maven("https://x.y/z") } }
            rootProject.name = "Shop"
            include(":app")
            include(
                ":core:data", // данные
                ":core:ui",
            )
            // include(":old")
            /* include(":older") */
        "#;
        assert_eq!(
            modules(kotlin),
            [":app=app", ":core:data=core/data", ":core:ui=core/ui"]
        );
        assert!(!included(kotlin).incomplete);
        let groovy = "include ':app', ':lib'\ninclude 'plain'\nrootProject.name = 'x'";
        assert_eq!(modules(groovy), [":app=app", ":lib=lib", ":plain=plain"]);
        assert!(!included(groovy).incomplete);
    }

    #[test]
    fn follows_modules_to_other_folders() {
        let settings = "include ':a', ':b'\n\
            project(':a').projectDir = new File(settingsDir, './libs/a')\n\
            project(\":b\").projectDir = file(\"$root/b\")";
        assert_eq!(modules(settings), [":a=libs/a", ":b=b"]);
    }

    #[test]
    fn notices_modules_included_by_code() {
        for settings in [
            "dirs.forEach { include(it) }",
            "include(\":app\")\nlist.each { include \":lib:$it\" }",
            "include(\":a\", *others)",
        ] {
            assert!(included(settings).incomplete, "{settings}");
        }
        assert_eq!(included(""), Included::default());
    }

    #[test]
    fn tells_kinds_by_plugins() {
        use ModuleKind::*;
        for (script, expected) in [
            ("plugins { id(\"com.android.application\") }", App),
            ("apply plugin: 'com.android.library'", Library),
            ("alias(libs.plugins.android.application)", App),
            ("alias(libs.plugins.androidLibrary)", Library),
            ("alias(libs.plugins.shop.android.feature)", Library),
            ("id 'com.android.dynamic-feature'", Feature),
            ("id(\"com.android.test\")", Test),
            (
                "kotlin(\"multiplatform\")\nid(\"com.android.library\")",
                Multiplatform,
            ),
            ("plugins { `java-library`; kotlin(\"jvm\") }", Jvm),
            ("implementation(\"androidx.test:core:1\")", Other),
            ("id(\"com.android.application\") apply false", Other),
            (
                "// com.android.application\nid(\"com.android.library\")",
                Library,
            ),
        ] {
            assert_eq!(kind(script), expected, "{script}");
        }
    }
}
