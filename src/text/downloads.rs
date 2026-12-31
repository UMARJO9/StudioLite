//! What can be downloaded: the lists Google, Eclipse Temurin and Gradle publish.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use serde_json::Value;

/// The computer to download for, in words of the lists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Os {
    Windows,
    Mac,
    Linux,
}

pub const fn os() -> Os {
    if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Mac
    } else {
        Os::Linux
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Archive {
    pub url: String,
    pub size: u64,
    /// In hexadecimal digits: SHA-1 for the SDK, SHA-256 for the rest.
    pub sum: String,
}

/// A part of the Android SDK.
#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    /// `platforms;android-36`
    pub path: String,
    pub name: String,
    pub revision: String,
    pub license: String,
    pub archive: Archive,
    /// What Google's own tools write next to an installed package.
    pub record: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct License {
    pub text: String,
    /// By which Google's tools know that it was accepted.
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Catalog {
    pub packages: Vec<Package>,
    pub licenses: BTreeMap<String, License>,
}

/// A version of the Java Development Kit.
#[derive(Debug, Clone, PartialEq)]
pub struct Jdk {
    pub major: u64,
    /// `21.0.13.1+2`
    pub version: String,
    pub archive: Archive,
}

/// Compares numbers in versions: `9.10` is newer than `9.9`.
pub fn compare(a: &str, b: &str) -> Ordering {
    let numbers = |text: &str| -> Vec<u64> {
        let parts = text.split(|c: char| !c.is_ascii_digit());
        let parts = parts.filter(|part| !part.is_empty());
        parts.map(|part| part.parse().unwrap_or(u64::MAX)).collect()
    };
    numbers(a).cmp(&numbers(b))
}

// --- the Android SDK --------------------------------------------------------------------------

/// Groups in the order they are shown.
pub const GROUPS: [&str; 7] = [
    "platform-tools",
    "emulator",
    "cmdline-tools",
    "platforms",
    "build-tools",
    "ndk",
    "cmake",
];

impl Package {
    pub fn group(&self) -> &str {
        self.path.split(';').next().unwrap_or_default()
    }
}

/// Paths become folders, so nothing unusual is let through.
fn is_safe(path: &str) -> bool {
    path.split(';').all(|part| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    })
}

fn is_wanted(path: &str) -> bool {
    // Neither beta versions nor extensions for those who write system applications.
    let number = |name: &str| name.chars().all(|c| c.is_ascii_digit() || c == '.');
    match path.split_once(';') {
        // Each version has a folder of its own, but only this one is used by other tools.
        Some(("cmdline-tools", version)) => version == "latest",
        Some(("platforms", name)) => name.strip_prefix("android-").is_some_and(number),
        Some((group, version)) => GROUPS.contains(&group) && number(version),
        None => GROUPS.contains(&path),
    }
}

/// As the tools of Google do before they count the sum.
fn trim_license(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim_start_matches([' ', '\t']))
        .collect();
    let mut result = String::new();
    // Lines of a paragraph are joined; empty lines between paragraphs stay.
    for (index, line) in lines.iter().enumerate() {
        result.push_str(line);
        let next = lines.get(index + 1);
        match next {
            None => {}
            Some(next) if !line.is_empty() && !next.is_empty() => result.push(' '),
            Some(_) => result.push('\n'),
        }
    }
    while result.contains("  ") {
        result = result.replace("  ", " ");
    }
    result.trim().to_string()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `base` is where the archives are. None if this is not the list.
pub fn catalog(xml: &str, base: &str, os: Os, arch: &str) -> Option<Catalog> {
    let document = roxmltree::Document::parse(xml).ok()?;
    let root = document.root_element();
    let child = |node: roxmltree::Node, name: &str| -> Option<String> {
        let mut children = node.children();
        let found = children.find(|n| n.has_tag_name(name))?;
        Some(found.text().unwrap_or_default().trim().to_string())
    };
    let mut catalog = Catalog::default();
    let mut raw = BTreeMap::new();
    for node in root.children().filter(|n| n.has_tag_name("license")) {
        let (Some(id), Some(text)) = (node.attribute("id"), node.text()) else {
            continue;
        };
        let hash = trim_license(text);
        let hash = hex(digest(&SHA1_FOR_LEGACY_USE_ONLY, hash.as_bytes()).as_ref());
        let text = text.trim().to_string();
        catalog
            .licenses
            .insert(id.to_string(), License { text, hash });
        raw.insert(id.to_string(), &xml[node.range()]);
    }
    let names: String = root
        .namespaces()
        .filter_map(|n| Some(format!(" xmlns:{}=\"{}\"", n.name()?, n.uri())))
        .collect();
    let host = match os {
        Os::Windows => "windows",
        Os::Mac => "macosx",
        Os::Linux => "linux",
    };
    let host_arch = if arch == "aarch64" { "aarch64" } else { "x64" };
    for node in root.children().filter(|n| n.has_tag_name("remotePackage")) {
        let path = node.attribute("path").unwrap_or_default();
        let find = |name: &str| node.children().find(|n| n.has_tag_name(name));
        let stable = find("channelRef").and_then(|n| n.attribute("ref")) == Some("channel-0");
        let obsolete = node.attribute("obsolete") == Some("true");
        if !stable || obsolete || !is_safe(path) || !is_wanted(path) {
            continue;
        }
        let archives = find("archives").into_iter().flat_map(|n| n.children());
        let archive = archives
            .filter(|n| n.has_tag_name("archive"))
            .find(|n| {
                child(*n, "host-os").is_none_or(|os| os == host)
                    && child(*n, "host-arch").is_none_or(|arch| arch == host_arch)
            })
            .and_then(|n| n.children().find(|n| n.has_tag_name("complete")))
            .and_then(|n| {
                let url = child(n, "url").filter(|url| url.ends_with(".zip"))?;
                Some(Archive {
                    url: format!("{base}{url}"),
                    size: child(n, "size")?.parse().ok()?,
                    sum: child(n, "checksum")?,
                })
            });
        let revision = find("revision").map(|n| {
            let numbers = ["major", "minor", "micro"].map(|name| child(n, name));
            let numbers: Vec<String> = numbers.into_iter().flatten().collect();
            numbers.join(".")
        });
        let license = find("uses-license").and_then(|n| n.attribute("ref"));
        let (Some(archive), Some(revision), Some(name)) =
            (archive, revision, child(node, "display-name"))
        else {
            continue;
        };
        let license = license.unwrap_or_default().to_string();
        let kept = [
            "type-details",
            "revision",
            "display-name",
            "uses-license",
            "dependencies",
        ];
        let kept: String = kept
            .iter()
            .filter_map(|name| Some(&xml[find(name)?.range()]))
            .collect();
        let record = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
             <common:repository{names}>{}<localPackage path=\"{path}\" obsolete=\"false\">\
             {kept}</localPackage></common:repository>\n",
            raw.get(&license).copied().unwrap_or_default(),
        );
        catalog.packages.push(Package {
            path: path.into(),
            name,
            revision,
            license,
            archive,
            record,
        });
    }
    // The newest first, and only the last revision of each.
    let group = |p: &Package| GROUPS.iter().position(|g| *g == p.group());
    catalog.packages.sort_by(|a, b| {
        let newer = compare(&b.path, &a.path).then_with(|| b.path.cmp(&a.path));
        let revision = compare(&b.revision, &a.revision);
        group(a).cmp(&group(b)).then(newer).then(revision)
    });
    catalog.packages.dedup_by(|b, a| a.path == b.path);
    (!catalog.packages.is_empty()).then_some(catalog)
}

/// The revision in the record of an installed package.
pub fn installed_revision(record: &str) -> Option<String> {
    let document = roxmltree::Document::parse(record).ok()?;
    let mut nodes = document.descendants();
    let revision = nodes.find(|n| n.has_tag_name("revision"))?;
    let numbers = ["major", "minor", "micro"].iter().filter_map(|name| {
        let node = revision.children().find(|n| n.has_tag_name(*name))?;
        node.text().map(str::trim)
    });
    Some(numbers.collect::<Vec<_>>().join("."))
}

// --- Java and Gradle --------------------------------------------------------------------------

/// Which major versions to offer: those supported for years, and the last one.
pub fn jdk_majors(json: &str) -> Vec<u64> {
    let list: Value = serde_json::from_str(json).unwrap_or_default();
    let stable = list["available_lts_releases"].as_array();
    let mut majors: Vec<u64> = stable
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .collect();
    majors.extend(list["most_recent_feature_release"].as_u64());
    majors.sort_unstable_by(|a, b| b.cmp(a));
    majors.dedup();
    majors
}

/// The newest build of a major version, from a list of a single one.
pub fn jdk(json: &str, major: u64) -> Option<Jdk> {
    let list: Value = serde_json::from_str(json).ok()?;
    let release = list.get(0)?;
    let package = &release["binary"]["package"];
    let version = release["release_name"].as_str()?;
    let version = version.trim_start_matches("jdk").trim_start_matches('-');
    let known = |c: char| c.is_ascii_alphanumeric() || "._+-".contains(c);
    if version.is_empty() || !version.chars().all(known) {
        return None;
    }
    Some(Jdk {
        major,
        version: version.into(),
        archive: Archive {
            url: package["link"].as_str()?.into(),
            size: package["size"].as_u64()?,
            sum: package["checksum"].as_str()?.into(),
        },
    })
}

/// Released versions of Gradle, the newest first.
pub fn gradle_versions(json: &str) -> Vec<String> {
    let list: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
    let versions = list.iter().filter_map(|v| v["version"].as_str());
    let mut versions: Vec<String> = versions
        .filter(|v| is_release(v))
        .map(String::from)
        .collect();
    versions.sort_by(|a, b| compare(b, a));
    versions
}

/// Released versions out of the metadata of a Maven repository, the newest first.
pub fn maven_versions(xml: &str) -> Vec<String> {
    let Ok(document) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    let nodes = document.descendants().filter(|n| n.has_tag_name("version"));
    let versions = nodes.filter_map(|n| n.text()).map(str::trim);
    let mut versions: Vec<String> = versions
        .filter(|v| is_release(v))
        .map(String::from)
        .collect();
    versions.sort_by(|a, b| compare(b, a));
    versions
}

/// `9.4.1`, but not `9.5.0-rc01`.
fn is_release(version: &str) -> bool {
    !version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.')
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDK: &str = r#"<?xml version='1.0' encoding='utf-8'?>
<sdk:sdk-repository xmlns:sdk="http://sdk/03" xmlns:common="http://common/02" xmlns:xsi="http://xsi">
  <license id="own" type="text">Terms &amp;
    conditions

  1.  Use it.
</license>
  <remotePackage path="platforms;android-9"><type-details xsi:type="sdk:p"><api-level>9</api-level></type-details>
    <revision><major>2</major></revision><display-name>Platform 9</display-name>
    <uses-license ref="own"/><channelRef ref="channel-0"/>
    <archives><archive><complete><size>5</size><checksum type="sha1">aa</checksum><url>p9.zip</url></complete></archive></archives>
  </remotePackage>
  <remotePackage path="platforms;android-36"><revision><major>1</major></revision><display-name>Platform 36</display-name>
    <uses-license ref="own"/><channelRef ref="channel-0"/>
    <archives><archive><complete><size>5</size><checksum>bb</checksum><url>p36.zip</url></complete></archive></archives>
  </remotePackage>
  <remotePackage path="platform-tools"><revision><major>37</major><minor>0</minor><micro>4</micro></revision>
    <display-name>Tools</display-name><channelRef ref="channel-2"/>
    <archives><archive><complete><size>5</size><checksum>cc</checksum><url>new.zip</url></complete></archive></archives>
  </remotePackage>
  <remotePackage path="platform-tools"><revision><major>37</major><minor>0</minor><micro>3</micro></revision>
    <display-name>Tools</display-name><uses-license ref="own"/><channelRef ref="channel-0"/>
    <archives>
      <archive><complete><size>1</size><checksum>l</checksum><url>linux.zip</url></complete><host-os>linux</host-os></archive>
      <archive><complete><size>2</size><checksum>w</checksum><url>win.zip</url></complete><host-os>windows</host-os></archive>
      <archive><complete><size>3</size><checksum>m</checksum><url>arm.zip</url></complete><host-os>macosx</host-os><host-arch>aarch64</host-arch></archive>
    </archives>
  </remotePackage>
  <remotePackage path="platforms;android-37-beta1"><revision><major>1</major></revision><display-name>B</display-name>
    <channelRef ref="channel-0"/>
    <archives><archive><complete><size>5</size><checksum>e</checksum><url>b.zip</url></complete></archive></archives>
  </remotePackage>
  <remotePackage path="platforms;../../evil"><revision><major>1</major></revision><display-name>E</display-name>
    <channelRef ref="channel-0"/>
    <archives><archive><complete><size>5</size><checksum>e</checksum><url>e.zip</url></complete></archive></archives>
  </remotePackage>
</sdk:sdk-repository>"#;

    #[test]
    fn lists_the_sdk() {
        let list = catalog(SDK, "https://x/", Os::Windows, "x86_64").unwrap();
        let paths: Vec<&str> = list.packages.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "platform-tools",
                "platforms;android-36",
                "platforms;android-9"
            ]
        );
        let tools = &list.packages[0];
        assert_eq!(tools.revision, "37.0.3");
        assert_eq!(tools.archive.url, "https://x/win.zip");
        // Nothing for this computer.
        let intel = catalog(SDK, "", Os::Mac, "x86_64").unwrap();
        assert_eq!(intel.packages.len(), 2);
        let arm = catalog(SDK, "", Os::Mac, "aarch64").unwrap();
        assert_eq!(arm.packages[0].archive.url, "arm.zip");
        assert_eq!(catalog("<html></html>", "", Os::Mac, ""), None);

        // The record can be read back, with the details of a platform.
        let record = &list.packages[2].record;
        assert_eq!(installed_revision(record), Some("2".into()));
        assert!(record.contains("<api-level>9</api-level>") && record.contains("Terms &amp;"));
        assert!(!record.contains("channelRef") && !record.contains("archives"));
    }

    #[test]
    fn licenses_are_trimmed_as_google_does() {
        assert_eq!(
            trim_license("Terms &\n    conditions\n\n  1.  Use it.\n"),
            "Terms & conditions\n\n1. Use it."
        );
    }

    #[test]
    fn lists_java() {
        let majors = r#"{"available_lts_releases":[8,17,21],"most_recent_feature_release":27}"#;
        assert_eq!(jdk_majors(majors), [27, 21, 17, 8]);
        assert_eq!(jdk_majors("oops"), [0_u64; 0]);
        let json = r#"[{"release_name":"jdk-21.0.13.1+2","binary":{"package":
            {"link":"https://x/j.zip","size":7,"checksum":"ab"}}}]"#;
        let found = jdk(json, 21).unwrap();
        assert_eq!(
            (found.version.as_str(), found.archive.size),
            ("21.0.13.1+2", 7)
        );
        // Java 8 is named in its own way.
        let old = json.replace("jdk-21.0.13.1+2", "jdk8u432-b06");
        assert_eq!(jdk(&old, 8).unwrap().version, "8u432-b06");
        assert_eq!(jdk(&json.replace("jdk-21", "../21"), 21), None);
        assert_eq!(jdk("[]", 21), None);
    }

    #[test]
    fn lists_versions() {
        let json = r#"[{"version":"9.9"},{"version":"9.10.0-rc-1"},{"version":"9.10"},{"version":"8.14.3"}]"#;
        assert_eq!(gradle_versions(json), ["9.10", "9.9", "8.14.3"]);
        let xml = "<metadata><versioning><latest>9.0.0-rc1</latest><versions>\
                   <version>8.9.0</version><version>8.13.0</version><version>9.0.0-rc1</version>\
                   </versions></versioning></metadata>";
        assert_eq!(maven_versions(xml), ["8.13.0", "8.9.0"]);
    }
}
