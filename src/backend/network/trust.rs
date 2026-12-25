//! Makes debug builds of the project trust the inspector's certificate, without which HTTPS
//! cannot be read. Everything goes to `src/debug`, so release builds are not affected.

use std::path::{Path, PathBuf};

use super::certificate::Authority;
use crate::backend::config::BuildConfig;
use crate::backend::error::{AppError, AppResult};
use crate::backend::fs::project_dir;
use crate::backend::modules;
use crate::text::android_xml::{self as xml, RESOURCE};
use crate::text::gradle_modules::ModuleKind;

#[derive(Debug, Clone, PartialEq)]
pub enum Trust {
    /// Debug builds already trust the certificate.
    Ready,
    /// These files, relative to the project, would be written.
    Possible(Vec<String>),
    /// Why it cannot be done automatically.
    Impossible(String),
}

const OWN_CONFIG: &str = "studiolite_network";

struct Plan {
    root: PathBuf,
    /// What each file should contain.
    files: Vec<(PathBuf, String)>,
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// The folder of the module that Run installs.
pub(crate) async fn application(root: &Path, chosen: Option<PathBuf>) -> AppResult<PathBuf> {
    let usual = chosen.unwrap_or_else(|| root.join(BuildConfig::default().module));
    if usual.join("src/main/AndroidManifest.xml").is_file() {
        return Ok(usual);
    }
    let found = modules::find_modules(root.to_string_lossy().into_owned()).await?;
    let app = found.into_iter().find(|m| m.kind == ModuleKind::App);
    app.map(|module| PathBuf::from(module.path))
        .filter(|path| path.join("src/main/AndroidManifest.xml").is_file())
        .ok_or_else(|| {
            AppError::Network(
                tr!(
                    "в проекте не найден модуль приложения",
                    "no app module was found in the project"
                )
                .into(),
            )
        })
}

fn plan(root: &Path, app: &Path, certificate: &str) -> Result<Plan, String> {
    let (main, debug) = (app.join("src/main"), app.join("src/debug"));
    let manifest = |folder: &Path| folder.join("AndroidManifest.xml");
    let main_manifest = read(&manifest(&main)).ok_or(tr!(
        "не удалось прочитать AndroidManifest.xml",
        "could not read AndroidManifest.xml"
    ))?;
    let debug_manifest = read(&manifest(&debug));
    let mut files = vec![(
        debug.join(format!("res/raw/{RESOURCE}.pem")),
        certificate.to_string(),
    )];
    let config = |text: &str| xml::application_attribute(text, "networkSecurityConfig");
    let existing = debug_manifest.as_deref().and_then(config);
    match existing.or_else(|| config(&main_manifest)) {
        Some(value) => {
            // The application has rules of its own: debug builds get a copy with one more.
            let name = value.strip_prefix("@xml/").filter(|name| {
                let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
                !name.is_empty() && name.chars().all(plain)
            });
            let name = name.ok_or(trf!(
                "не удалось понять networkSecurityConfig «{value}»",
                "could not understand networkSecurityConfig “{value}”"
            ))?;
            let file = format!("res/xml/{name}.xml");
            let source = read(&debug.join(&file)).or_else(|| read(&main.join(&file)));
            let source =
                source.ok_or(trf!("не найден файл {file}", "file {file} was not found"))?;
            let text = xml::trust_certificate(&source).ok_or(trf!(
                "не удалось дополнить {file}. Добавьте в него сами \
                 <debug-overrides><trust-anchors><certificates src=\"@raw/{RESOURCE}\"/>\
                 </trust-anchors></debug-overrides>",
                "could not extend {file}. Add this to it yourself: \
                     <debug-overrides><trust-anchors><certificates \
                     src=\"@raw/{RESOURCE}\"/></trust-anchors></debug-overrides>"
            ))?;
            files.push((debug.join(file), text));
        }
        None => {
            // Rules, once there are any, replace this attribute, so it is carried over.
            let clear = "usesCleartextTraffic";
            let clear = debug_manifest
                .as_deref()
                .and_then(|text| xml::application_attribute(text, clear))
                .or_else(|| xml::application_attribute(&main_manifest, clear));
            let file = debug.join(format!("res/xml/{OWN_CONFIG}.xml"));
            files.push((file, xml::security_config(clear.as_deref())));
            let attribute = format!("android:networkSecurityConfig=\"@xml/{OWN_CONFIG}\"");
            let text = match &debug_manifest {
                Some(text) => xml::with_application_attribute(text, &attribute).ok_or(tr!(
                    "не удалось дополнить src/debug/AndroidManifest.xml",
                    "could not extend src/debug/AndroidManifest.xml"
                ))?,
                None => xml::manifest(&attribute),
            };
            files.push((manifest(&debug), text));
        }
    }
    files.retain(|(path, text)| read(path).as_ref() != Some(text));
    Ok(Plan {
        root: root.into(),
        files,
    })
}

async fn prepare(
    project: &str,
    module: Option<PathBuf>,
    data_dir: PathBuf,
) -> AppResult<Result<Plan, String>> {
    let root = project_dir(project)?;
    let app = match application(&root, module).await {
        Ok(app) => app,
        Err(AppError::Network(reason)) => return Ok(Err(reason)),
        Err(e) => return Err(e),
    };
    tokio::task::spawn_blocking(move || {
        let authority = Authority::load(&data_dir)?;
        Ok(plan(&root, &app, authority.pem()))
    })
    .await
    .map_err(|e| AppError::Io(e.to_string()))?
}

/// `module` is the folder of the module that is run, if it is known.
pub async fn check(
    project: String,
    module: Option<PathBuf>,
    data_dir: PathBuf,
) -> AppResult<Trust> {
    Ok(match prepare(&project, module, data_dir).await? {
        Err(reason) => Trust::Impossible(reason),
        Ok(plan) if plan.files.is_empty() => Trust::Ready,
        Ok(plan) => {
            let shown = |path: &Path| {
                let path = path.strip_prefix(&plan.root).unwrap_or(path);
                path.to_string_lossy().replace('\\', "/")
            };
            Trust::Possible(plan.files.iter().map(|(path, _)| shown(path)).collect())
        }
    })
}

/// Writes the files `check` named.
pub async fn install(project: String, module: Option<PathBuf>, data_dir: PathBuf) -> AppResult<()> {
    let plan = prepare(&project, module, data_dir).await?;
    let plan = plan.map_err(AppError::Network)?;
    for (path, text) in plan.files {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(path, text)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\
        \n    <application android:label=\"x\">\n    </application>\n</manifest>\n";

    struct Project(PathBuf);

    impl Project {
        fn new(name: &str, manifest: &str) -> Self {
            let id = std::process::id();
            let root = std::env::temp_dir().join(format!("studiolite-trust-{name}-{id}"));
            let _ = std::fs::remove_dir_all(&root);
            let project = Self(root);
            project.write("app/src/main/AndroidManifest.xml", manifest);
            project
        }

        fn write(&self, file: &str, text: &str) {
            let path = self.0.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn read(&self, file: &str) -> String {
            read(&self.0.join(file)).unwrap()
        }

        async fn check(&self) -> Trust {
            let path = self.0.to_string_lossy().into_owned();
            check(path, None, self.0.join("data")).await.unwrap()
        }

        async fn install(&self) {
            let path = self.0.to_string_lossy().into_owned();
            install(path, None, self.0.join("data")).await.unwrap();
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn adds_rules_to_debug_builds() {
        let manifest = MANIFEST.replace("android:label", "android:usesCleartextTraffic=\"true\" x");
        let project = Project::new("new", &manifest);
        let files = [
            "app/src/debug/res/raw/studiolite_ca.pem",
            "app/src/debug/res/xml/studiolite_network.xml",
            "app/src/debug/AndroidManifest.xml",
        ];
        assert_eq!(
            project.check().await,
            Trust::Possible(files.map(String::from).into())
        );
        project.install().await;
        assert_eq!(project.check().await, Trust::Ready);
        assert!(
            project
                .read(files[1])
                .contains("cleartextTrafficPermitted=\"true\"")
        );
        assert_eq!(project.read("app/src/main/AndroidManifest.xml"), manifest);
        // The certificate of another computer is replaced.
        project.write(files[0], "other");
        assert_eq!(
            project.check().await,
            Trust::Possible(vec![files[0].into()])
        );
    }

    #[tokio::test]
    async fn keeps_the_rules_an_application_has() {
        let attribute = "android:networkSecurityConfig=\"@xml/rules\" android:label";
        let manifest = MANIFEST.replace("android:label", attribute);
        let project = Project::new("own", &manifest);
        assert!(matches!(project.check().await, Trust::Impossible(_)));
        let rules = "<network-security-config>\n    <base-config/>\n</network-security-config>";
        project.write("app/src/main/res/xml/rules.xml", rules);
        project.install().await;
        assert_eq!(project.check().await, Trust::Ready);
        let copy = project.read("app/src/debug/res/xml/rules.xml");
        assert!(copy.contains("<base-config/>") && copy.contains("@raw/studiolite_ca"));
        assert_eq!(project.read("app/src/main/res/xml/rules.xml"), rules);
        assert!(!project.0.join("app/src/debug/AndroidManifest.xml").exists());
    }

    #[tokio::test]
    async fn adds_to_an_existing_debug_manifest() {
        let project = Project::new("debug", MANIFEST);
        project.write("app/src/debug/AndroidManifest.xml", MANIFEST);
        project.install().await;
        assert_eq!(project.check().await, Trust::Ready);
        let text = project.read("app/src/debug/AndroidManifest.xml");
        assert!(text.contains("android:label=\"x\"") && text.contains("@xml/studiolite_network"));
    }

    #[tokio::test]
    async fn says_when_there_is_no_application() {
        let project = Project::new("none", MANIFEST);
        std::fs::remove_dir_all(project.0.join("app")).unwrap();
        assert!(matches!(project.check().await, Trust::Impossible(_)));
    }
}
