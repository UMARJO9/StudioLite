//! Small additions to Android's XML files that leave the rest of the text as it is.

/// Name of the certificate among the application's resources.
pub const RESOURCE: &str = "studiolite_ca";

/// The text with comments blanked out. Positions stay the same.
fn without_comments(text: &str) -> String {
    let mut result = text.as_bytes().to_vec();
    let mut from = 0;
    while let Some(start) = text[from..].find("<!--").map(|at| from + at) {
        let end = text[start..]
            .find("-->")
            .map_or(text.len(), |at| start + at + 3);
        result[start..end].fill(b' ');
        from = end;
    }
    // Whole characters were replaced, so this is still valid text.
    String::from_utf8(result).unwrap_or_default()
}

/// Where the opening tag `<name …>` begins and ends in text without comments.
fn tag(text: &str, name: &str) -> Option<(usize, usize)> {
    let open = format!("<{name}");
    let ends = |c: char| c.is_whitespace() || c == '>' || c == '/';
    let start = text
        .match_indices(&open)
        .map(|(at, _)| at)
        .find(|at| text[at + open.len()..].starts_with(ends))?;
    let mut quote = None;
    for (at, c) in text[start..].char_indices() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return Some((start, start + at + 1)),
            None => {}
        }
    }
    None
}

/// Value of `android:name` of the application in a manifest.
pub fn application_attribute(manifest: &str, name: &str) -> Option<String> {
    let text = without_comments(manifest);
    let (start, end) = tag(&text, "application")?;
    let (_, rest) = text[start..end].split_once(&format!("android:{name}"))?;
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let (value, _) = rest[1..].split_once(quote)?;
    Some(value.to_string())
}

fn insert(text: &str, at: usize, addition: &str) -> String {
    format!("{}{addition}{}", &text[..at], &text[at..])
}

/// Adds an attribute, and the tag itself if the manifest has none.
pub fn with_application_attribute(manifest: &str, attribute: &str) -> Option<String> {
    let text = without_comments(manifest);
    if !text.contains("xmlns:android") {
        return None;
    }
    if let Some((start, _)) = tag(&text, "application") {
        let at = start + "<application".len();
        return Some(insert(manifest, at, &format!(" {attribute}")));
    }
    let end = text.rfind("</manifest>")?;
    let addition = format!("    <application {attribute} />\n");
    Some(insert(manifest, end, &addition))
}

/// Adds the certificate to the rules that apply to debug builds only.
pub fn trust_certificate(config: &str) -> Option<String> {
    let text = without_comments(config);
    let source = format!("@raw/{RESOURCE}");
    if text.contains(&source) {
        return Some(config.to_string());
    }
    let certificates = format!("\n            <certificates src=\"{source}\" />");
    if let Some((start, end)) = tag(&text, "debug-overrides") {
        if text[start..end].ends_with("/>") {
            return None;
        }
        let close = end + text[end..].find("</debug-overrides>")?;
        return match tag(&text[end..close], "trust-anchors") {
            Some((from, to)) if !text[end + from..end + to].ends_with("/>") => {
                Some(insert(config, end + to, &certificates))
            }
            Some(_) => None,
            None => {
                let anchors =
                    format!("\n        <trust-anchors>{certificates}\n        </trust-anchors>");
                Some(insert(config, end, &anchors))
            }
        };
    }
    let end = text.rfind("</network-security-config>")?;
    Some(insert(config, end, &overrides()))
}

fn overrides() -> String {
    let about = tr!(
        "инспектор сети показывает HTTPS в debug-сборке",
        "the network inspector shows HTTPS in the debug build"
    );
    format!(
        "    <!-- StudioLite: {about} -->
    <debug-overrides>
        <trust-anchors>
            <certificates src=\"@raw/{RESOURCE}\" />
        </trust-anchors>
    </debug-overrides>
"
    )
}

/// Rules for an application that has none. `clear` is its `usesCleartextTraffic`.
pub fn security_config(clear: Option<&str>) -> String {
    let base = match clear {
        Some(value) => format!("    <base-config cleartextTrafficPermitted=\"{value}\" />\n"),
        None => String::new(),
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<network-security-config>\n{base}{}\
         </network-security-config>\n",
        overrides()
    )
}

/// The class of the helper that tells StudioLite about screens.
pub const PROBE_CLASS: &str = "studiolite.probe.StudioLiteProbe";

fn probe_provider() -> String {
    format!(
        "<provider\n            android:name=\"{PROBE_CLASS}\"\n            \
         android:authorities=\"${{applicationId}}.studiolite-probe\"\n            \
         android:exported=\"false\" />"
    )
}

const INTERNET: &str = "<uses-permission android:name=\"android.permission.INTERNET\" />";

/// A debug manifest that starts the helper with the application, made of the one there is
/// (or of nothing). None if the manifest is not understood. The same text if it is there already.
pub fn with_probe(manifest: Option<&str>) -> Option<String> {
    let Some(manifest) = manifest else {
        return Some(format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
             <manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n    \
             {INTERNET}\n    <application>\n        {}\n    </application>\n</manifest>\n",
            probe_provider()
        ));
    };
    let text = without_comments(manifest);
    if !text.contains("xmlns:android") {
        return None;
    }
    if text.contains(PROBE_CLASS) {
        return Some(manifest.to_string());
    }
    let provider = probe_provider();
    let mut result = match tag(&text, "application") {
        // `<application … />` has nothing inside yet.
        Some((_, end)) if text[..end].ends_with("/>") => {
            let inside = format!(">\n        {provider}\n    </application>");
            format!(
                "{}{inside}{}",
                manifest[..end - 2].trim_end(),
                &manifest[end..]
            )
        }
        Some(_) => {
            let end = text.rfind("</application>")?;
            insert(manifest, end, &format!("    {provider}\n    "))
        }
        None => {
            let end = text.rfind("</manifest>")?;
            let addition = format!("    <application>\n        {provider}\n    </application>\n");
            insert(manifest, end, &addition)
        }
    };
    // The helper reaches StudioLite through a socket, which is not allowed without it.
    if !text.contains("android.permission.INTERNET") {
        let end = without_comments(&result).rfind("</manifest>")?;
        result = insert(&result, end, &format!("    {INTERNET}\n"));
    }
    Some(result)
}

/// A manifest with nothing but this attribute.
pub fn manifest(attribute: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n    \
         <application {attribute} />\n</manifest>\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_adds_attributes() {
        let text = "<manifest xmlns:android=\"x\">\n<!-- <application android:a=\"no\"> да -->\n\
                    <application-x/><application\n  android:b = 'a > b' android:a=\"1\"/></manifest>";
        assert_eq!(application_attribute(text, "a").as_deref(), Some("1"));
        assert_eq!(application_attribute(text, "b").as_deref(), Some("a > b"));
        assert_eq!(application_attribute(text, "c"), None);
        let added = with_application_attribute(text, "android:c=\"2\"").unwrap();
        assert_eq!(application_attribute(&added, "c").as_deref(), Some("2"));
        assert_eq!(added.replacen(" android:c=\"2\"", "", 1), text);

        let empty = "<manifest xmlns:android=\"x\">\n</manifest>";
        let added = with_application_attribute(empty, "android:c=\"2\"").unwrap();
        assert_eq!(application_attribute(&added, "c").as_deref(), Some("2"));
        assert_eq!(with_application_attribute("<manifest/>", "x"), None);
        let own = manifest("android:c=\"2\"");
        assert_eq!(application_attribute(&own, "c").as_deref(), Some("2"));
    }

    #[test]
    fn adds_the_certificate_to_any_rules() {
        let count = |text: &str, what: &str| text.matches(what).count();
        for rules in [
            "<network-security-config>\n</network-security-config>",
            "<network-security-config><debug-overrides></debug-overrides></network-security-config>",
            "<network-security-config><base-config><trust-anchors></trust-anchors></base-config>\
             <debug-overrides><trust-anchors><certificates src=\"user\"/></trust-anchors>\
             </debug-overrides></network-security-config>",
        ] {
            let added = trust_certificate(rules).unwrap();
            assert_eq!(count(&added, "@raw/studiolite_ca"), 1, "{added}");
            assert_eq!(count(&added, "<debug-overrides>"), 1);
            let at = added.find("@raw/studiolite_ca").unwrap();
            assert!(added.find("<debug-overrides>").unwrap() < at);
            assert!(at < added.find("</debug-overrides>").unwrap());
            assert_eq!(trust_certificate(&added).as_ref(), Some(&added));
        }
        assert_eq!(trust_certificate("<network-security-config/>"), None);
        let config = security_config(Some("true"));
        assert_eq!(trust_certificate(&config), Some(config.clone()));
    }

    #[test]
    fn starts_the_helper_from_the_debug_manifest() {
        let new = with_probe(None).unwrap();
        assert!(new.contains(PROBE_CLASS) && new.contains("permission.INTERNET"));
        assert!(new.contains("${applicationId}.studiolite-probe"));
        // Nothing is added twice.
        assert_eq!(with_probe(Some(&new)).unwrap(), new);

        let head = "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">";
        let closed = format!("{head}\n    <application android:label=\"x\" />\n</manifest>");
        let opened = with_probe(Some(&closed)).unwrap();
        assert!(opened.contains("<application android:label=\"x\">\n        <provider"));
        assert!(opened.contains("</application>") && opened.ends_with("</manifest>"));
        assert_eq!(opened.matches("<provider").count(), 1);

        let full = format!(
            "{head}\n    <uses-permission android:name=\"android.permission.INTERNET\" />\n    \
             <application>\n        <activity android:name=\".A\" />\n    </application>\n</manifest>"
        );
        let added = with_probe(Some(&full)).unwrap();
        assert!(added.contains("<activity android:name=\".A\" />\n        <provider"));
        assert_eq!(added.matches("permission.INTERNET").count(), 1);

        let bare = with_probe(Some(&format!("{head}\n</manifest>"))).unwrap();
        assert!(bare.contains("<application>") && bare.contains("permission.INTERNET"));
        assert!(with_probe(Some("<manifest></manifest>")).is_none());
    }
}
