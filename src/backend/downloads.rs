//! Downloads parts of the Android SDK and Java from where their makers publish them, and changes
//! the versions of Gradle and the Android plugin in a project.

use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use ring::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY, SHA256};
use ureq::tls::{RootCerts, TlsConfig};

use crate::backend::config::ADB_TIMEOUT;
use crate::backend::error::{AppError, AppResult};
use crate::backend::events::Channel;
use crate::backend::fs::project_dir;
use crate::backend::gradle::is_java_home;
use crate::backend::network::certificate::provider;
use crate::backend::paths::exe;
use crate::backend::process::{command, run_capture};
use crate::backend::sdk;
use crate::text::downloads::{self as text, Archive, Catalog, Jdk, License, Os, Package};
use crate::text::versions::{self, Wrapper};

const SDK_BASE: &str = "https://dl.google.com/android/repository/";
const SDK_LIST: &str = "https://dl.google.com/android/repository/repository2-3.xml";
const JAVA: &str = "https://api.adoptium.net/v3";
const GRADLE_LIST: &str = "https://services.gradle.org/versions/all";
const GRADLE_FILES: &str = "https://services.gradle.org/distributions";
const PLUGIN_LIST: &str = "https://dl.google.com/dl/android/maven2/com/android/application/\
                           com.android.application.gradle.plugin/maven-metadata.xml";
const MAX_LIST: u64 = 32 * 1024 * 1024;
const DRAFT: &str = ".studiolite-download-";
const FORGOTTEN: Duration = Duration::from_secs(24 * 60 * 60);
const PIECE: usize = 128 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Progress {
    /// Bytes that have come.
    Loaded(u64),
    Unpacking,
}

/// Stops a download when it is set.
pub type Cancel = Arc<AtomicBool>;

fn failed(e: impl std::fmt::Display) -> AppError {
    AppError::Download(e.to_string())
}

// --- the network ------------------------------------------------------------------------------

fn agent() -> ureq::Agent {
    let tls = TlsConfig::builder()
        // Those of the system: an antivirus or a company may have added its own.
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(provider())
        .build();
    ureq::Agent::config_builder()
        .https_only(true)
        .user_agent("StudioLite")
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(40)))
        .tls_config(tls)
        .build()
        .new_agent()
}

fn read_list(url: &str) -> AppResult<String> {
    let mut response = agent().get(url).call().map_err(failed)?;
    let body = response.body_mut().with_config().limit(MAX_LIST);
    body.read_to_string().map_err(failed)
}

/// Downloads into a file and compares its sum with the published one.
fn load(
    archive: &Archive,
    file: &mut File,
    cancel: &Cancel,
    progress: &Channel<Progress>,
) -> AppResult<()> {
    let response = agent().get(&archive.url).call().map_err(failed)?;
    let body = response.into_body().into_with_config();
    let mut body = body.limit(archive.size + 1).reader();
    copy(&mut body, file, archive, cancel, progress)
}

fn copy(
    from: &mut impl Read,
    file: &mut File,
    archive: &Archive,
    cancel: &Cancel,
    progress: &Channel<Progress>,
) -> AppResult<()> {
    let mut sum = Context::new(match archive.sum.len() {
        40 => &SHA1_FOR_LEGACY_USE_ONLY,
        _ => &SHA256,
    });
    let mut buffer = vec![0; PIECE];
    let (mut size, mut told) = (0, 0);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::Cancelled);
        }
        let count = from.read(&mut buffer).map_err(failed)?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count])?;
        sum.update(&buffer[..count]);
        size += count as u64;
        // A hundred steps are enough for a bar.
        if size - told > archive.size / 100 {
            told = size;
            progress.send(Progress::Loaded(size));
        }
    }
    let sum = sum.finish();
    let sum: String = sum.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    if size != archive.size || !sum.eq_ignore_ascii_case(&archive.sum) {
        return Err(failed(tr!(
            "файл скачался с ошибкой: контрольная сумма не совпала. Попробуйте ещё раз",
            "the file came damaged: its checksum does not match. Try again"
        )));
    }
    Ok(())
}

// --- unpacking --------------------------------------------------------------------------------

/// A folder for what is not ready yet, next to where it will be. Removed at the end.
struct Draft(PathBuf);

impl Draft {
    fn new(parent: &Path) -> io::Result<Self> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let id = std::process::id();
        remove_forgotten(parent, FORGOTTEN);
        let path = parent.join(format!("{DRAFT}{id}-{number}"));
        fs::create_dir_all(&path)?;
        // On Windows this form allows long paths, and the NDK has them.
        Ok(Self(fs::canonicalize(path)?))
    }
}

/// Folders of downloads that were cut short with the program. Fresh ones may belong to another
/// window of it.
fn remove_forgotten(parent: &Path, age: Duration) {
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(DRAFT);
        let changed = entry.metadata().and_then(|data| data.modified()).ok();
        let old = changed
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|passed| passed >= age);
        if ours && old {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Unpacks into `folder`. Returns where the content is: archives have one folder at the top.
fn unpack(mut file: File, zipped: bool, folder: &Path) -> AppResult<PathBuf> {
    file.rewind()?;
    let reader = io::BufReader::new(file);
    fs::create_dir_all(folder)?;
    // Neither of them writes outside of the folder.
    if zipped {
        let mut archive = zip::ZipArchive::new(reader).map_err(failed)?;
        archive.extract(folder).map_err(failed)?;
    } else {
        tar::Archive::new(flate2::read::GzDecoder::new(reader)).unpack(folder)?;
    }
    let inside: Vec<_> = fs::read_dir(folder)?.collect::<Result<_, _>>()?;
    match &inside[..] {
        [only] if only.path().is_dir() => Ok(only.path()),
        _ => Ok(folder.to_path_buf()),
    }
}

/// An antivirus looks at new files and does not let them be moved meanwhile.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(250));
            }
            result => return result,
        }
    }
}

/// Puts a ready folder in its place. What was there comes back if that fails.
fn put(ready: &Path, place: &Path, draft: &Draft) -> AppResult<()> {
    if let Some(parent) = place.parent() {
        fs::create_dir_all(parent)?;
    }
    let old = draft.0.join("old");
    let had = place.exists();
    if had {
        rename(place, &old).map_err(|e| {
            failed(trf!(
                "не удалось заменить {}: {e}. Закройте программы, которые используют эту папку",
                "could not replace {}: {e}. Close the programs that use this folder",
                place.display()
            ))
        })?;
    }
    rename(ready, place).map_err(|e| {
        if had {
            let _ = rename(&old, place);
        }
        e.into()
    })
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> AppResult<T> + Send + 'static,
) -> AppResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(failed)?
}

// --- the Android SDK --------------------------------------------------------------------------

/// Where the SDK is, or where it is usually put if there is none.
pub fn sdk_folder(known: Option<PathBuf>) -> Option<PathBuf> {
    known.or_else(|| sdk::default_locations().into_iter().next())
}

pub async fn sdk_list() -> AppResult<Catalog> {
    blocking(|| {
        let list = read_list(SDK_LIST)?;
        let list = text::catalog(&list, SDK_BASE, text::os(), std::env::consts::ARCH);
        list.ok_or_else(|| failed(tr!("список SDK не читается", "the SDK list is unreadable")))
    })
    .await
}

fn folder_of(root: &Path, package: &Package) -> PathBuf {
    package
        .path
        .split(';')
        .fold(root.into(), |dir, part| dir.join(part))
}

/// The installed revision; empty if the package is there and does not tell.
pub fn installed(root: &Path, package: &Package) -> Option<String> {
    let folder = folder_of(root, package);
    let record = fs::read_to_string(folder.join("package.xml")).ok();
    if let Some(revision) = record.and_then(|text| text::installed_revision(&text)) {
        return Some(revision);
    }
    let properties = fs::read_to_string(folder.join("source.properties"));
    if let Ok(properties) = properties {
        let mut lines = properties.lines();
        let revision = lines.find_map(|line| line.trim().strip_prefix("Pkg.Revision"));
        let revision = revision.map(|rest| rest.trim_start_matches([' ', '=']).trim());
        return Some(revision.unwrap_or_default().into());
    }
    let mut inside = fs::read_dir(folder).ok()?;
    inside.next().map(|_| String::new())
}

pub fn is_accepted(root: &Path, id: &str, license: &License) -> bool {
    let known = fs::read_to_string(root.join("licenses").join(id)).unwrap_or_default();
    known.lines().any(|line| line.trim() == license.hash)
}

/// Notes the consent where the tools of Google look for it.
pub fn accept(root: &Path, id: &str, license: &License) -> AppResult<()> {
    if is_accepted(root, id, license) {
        return Ok(());
    }
    let folder = root.join("licenses");
    fs::create_dir_all(&folder)?;
    let known = fs::read_to_string(folder.join(id)).unwrap_or_default();
    fs::write(
        folder.join(id),
        format!("{}\n{}", known.trim_end(), license.hash),
    )?;
    Ok(())
}

pub async fn install_package(
    root: PathBuf,
    package: Package,
    cancel: Cancel,
    progress: Channel<Progress>,
) -> AppResult<()> {
    let place = folder_of(&root, &package);
    let (draft, ready) = {
        let package = package.clone();
        let root = root.clone();
        blocking(move || {
            fs::create_dir_all(&root)?;
            let draft = Draft::new(&root)?;
            let ready = prepare(&draft, &package.archive, true, &cancel, &progress)?;
            fs::write(ready.join("package.xml"), &package.record)?;
            Ok((draft, ready))
        })
        .await?
    };
    let adb = place.join(exe("adb"));
    if package.path == "platform-tools" && adb.is_file() {
        // Its server goes on running, and Windows does not let go of a program that runs.
        let mut stop = command(&adb);
        stop.arg("kill-server");
        let _ = run_capture(stop, "adb", ADB_TIMEOUT).await;
    }
    blocking(move || put(&ready, &place, &draft)).await
}

fn prepare(
    draft: &Draft,
    archive: &Archive,
    zipped: bool,
    cancel: &Cancel,
    progress: &Channel<Progress>,
) -> AppResult<PathBuf> {
    let path = draft.0.join("archive");
    let mut options = File::options();
    let mut file = options.create_new(true).read(true).write(true).open(path)?;
    load(archive, &mut file, cancel, progress)?;
    progress.send(Progress::Unpacking);
    unpack(file, zipped, &draft.0.join("content"))
}

// --- Java -------------------------------------------------------------------------------------

pub async fn java_list() -> AppResult<Vec<Jdk>> {
    blocking(|| {
        let majors = text::jdk_majors(&read_list(&format!("{JAVA}/info/available_releases"))?);
        let os = match text::os() {
            Os::Windows => "windows",
            Os::Mac => "mac",
            Os::Linux => "linux",
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            arch => arch,
        };
        // Some are not made for every computer.
        let ask = |major: u64| {
            let url = format!(
                "{JAVA}/assets/latest/{major}/hotspot?architecture={arch}&image_type=jdk&os={os}\
                 &vendor=eclipse"
            );
            text::jdk(&read_list(&url).ok()?, major)
        };
        let list: Vec<Jdk> = std::thread::scope(|scope| {
            let asked: Vec<_> = majors
                .into_iter()
                .map(|m| scope.spawn(move || ask(m)))
                .collect();
            let answers = asked.into_iter().filter_map(|a| a.join().ok().flatten());
            answers.collect()
        });
        match list.is_empty() {
            true => Err(failed(tr!("список Java пуст", "the list of Java is empty"))),
            false => Ok(list),
        }
    })
    .await
}

/// Where IntelliJ IDEA and Android Studio keep the JDKs they download, and look for them.
fn jdks_folder() -> AppResult<PathBuf> {
    let home = std::env::home_dir();
    let home = home.ok_or_else(|| failed(tr!("нет домашней папки", "there is no home folder")))?;
    Ok(home.join(".jdks"))
}

fn jdk_name(jdk: &Jdk) -> String {
    format!("temurin-{}", jdk.version.replace('+', "_"))
}

/// macOS wraps it in two more folders.
fn java_home(folder: &Path) -> Option<PathBuf> {
    let wrapped = folder.join("Contents").join("Home");
    [wrapped, folder.to_path_buf()]
        .into_iter()
        .find(|dir| is_java_home(dir))
}

/// Returns the folder for the settings.
pub async fn install_jdk(
    jdk: Jdk,
    cancel: Cancel,
    progress: Channel<Progress>,
) -> AppResult<PathBuf> {
    blocking(move || {
        let folder = jdks_folder()?;
        let place = folder.join(jdk_name(&jdk));
        if let Some(home) = java_home(&place) {
            return Ok(home);
        }
        fs::create_dir_all(&folder)?;
        let draft = Draft::new(&folder)?;
        let zipped = jdk.archive.url.ends_with(".zip");
        let ready = prepare(&draft, &jdk.archive, zipped, &cancel, &progress)?;
        put(&ready, &place, &draft)?;
        java_home(&place)
            .ok_or_else(|| failed(tr!("в архиве нет Java", "there is no Java in the archive")))
    })
    .await
}

/// A JDK that is on this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    pub home: PathBuf,
    pub version: String,
}

fn local_jdk(folder: &Path) -> Option<Local> {
    let home = java_home(folder)?;
    // Gradle needs the compiler, and a mere runtime has none.
    home.join("bin")
        .join(exe("javac"))
        .is_file()
        .then_some(())?;
    let release = fs::read_to_string(home.join("release")).unwrap_or_default();
    let version = release
        .lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION="));
    let version = version
        .unwrap_or_default()
        .trim()
        .trim_matches('"')
        .to_string();
    Some(Local { home, version })
}

pub async fn local_jdks() -> Vec<Local> {
    let work = || {
        let mut parents: Vec<PathBuf> = jdks_folder().into_iter().collect();
        let mut single = Vec::new();
        if cfg!(windows) {
            let programs = std::env::var_os("ProgramFiles").map(PathBuf::from);
            if let Some(programs) = programs {
                let makers = ["Eclipse Adoptium", "Java", "Microsoft", "Zulu", "BellSoft"];
                parents.extend(makers.map(|maker| programs.join(maker)));
                parents.push(programs.join("Amazon Corretto"));
                single.push(programs.join("Android").join("Android Studio").join("jbr"));
            }
        } else if cfg!(target_os = "macos") {
            parents.push("/Library/Java/JavaVirtualMachines".into());
            single.push("/Applications/Android Studio.app/Contents/jbr".into());
        } else {
            parents.push("/usr/lib/jvm".into());
            single.push("/opt/android-studio/jbr".into());
        }
        for parent in parents {
            let inside = fs::read_dir(parent).into_iter().flatten().flatten();
            single.extend(inside.map(|entry| entry.path()));
        }
        let mut found: Vec<Local> = single.iter().filter_map(|dir| local_jdk(dir)).collect();
        found.sort_by(|a, b| text::compare(&b.version, &a.version));
        found.dedup_by(|b, a| fs::canonicalize(&a.home).ok() == fs::canonicalize(&b.home).ok());
        found
    };
    tokio::task::spawn_blocking(work).await.unwrap_or_default()
}

// --- the project ------------------------------------------------------------------------------

#[derive(Debug, Default, PartialEq)]
pub struct ProjectVersions {
    pub gradle: Option<Wrapper>,
    pub plugin: Option<String>,
}

fn wrapper_file(project: &Path) -> PathBuf {
    let folder = project.join("gradle").join("wrapper");
    folder.join("gradle-wrapper.properties")
}

/// Files the version of the Android plugin may be in, and whether each is a catalog.
fn plugin_files(project: &Path) -> Vec<(PathBuf, bool)> {
    let mut files = vec![(project.join("gradle").join("libs.versions.toml"), true)];
    for name in [
        "build.gradle.kts",
        "build.gradle",
        "settings.gradle.kts",
        "settings.gradle",
    ] {
        files.push((project.join(name), false));
    }
    files.push((project.join("app").join("build.gradle.kts"), false));
    files.push((project.join("app").join("build.gradle"), false));
    files
}

pub async fn project_versions(project: String) -> AppResult<ProjectVersions> {
    blocking(move || {
        let project = project_dir(&project)?;
        let wrapper = fs::read_to_string(wrapper_file(&project)).unwrap_or_default();
        let plugin = plugin_files(&project)
            .into_iter()
            .find_map(|(file, catalog)| {
                let text = fs::read_to_string(file).ok()?;
                versions::plugin(&text, catalog).map(String::from)
            });
        Ok(ProjectVersions {
            gradle: versions::wrapper(&wrapper),
            plugin,
        })
    })
    .await
}

pub async fn gradle_list() -> AppResult<Vec<String>> {
    blocking(|| Ok(text::gradle_versions(&read_list(GRADLE_LIST)?))).await
}

pub async fn plugin_list() -> AppResult<Vec<String>> {
    blocking(|| Ok(text::maven_versions(&read_list(PLUGIN_LIST)?))).await
}

/// Gradle itself is downloaded by the next build.
pub async fn set_gradle(project: String, version: String) -> AppResult<()> {
    blocking(move || {
        let file = wrapper_file(&project_dir(&project)?);
        let old = fs::read_to_string(&file)?;
        let missing = || {
            failed(tr!(
                "в gradle-wrapper.properties не найдена версия Gradle",
                "gradle-wrapper.properties has no version of Gradle"
            ))
        };
        let wrapper = versions::wrapper(&old).ok_or_else(missing)?;
        let sum = match wrapper.has_sum {
            true => {
                let kind = wrapper.kind;
                let url = format!("{GRADLE_FILES}/gradle-{version}-{kind}.zip.sha256");
                Some(read_list(&url)?.trim().to_string())
            }
            false => None,
        };
        let new = versions::set_wrapper(&old, &version, sum.as_deref()).ok_or_else(missing)?;
        fs::write(file, new)?;
        Ok(())
    })
    .await
}

/// Returns the names of the changed files.
pub async fn set_plugin(project: String, version: String) -> AppResult<Vec<String>> {
    blocking(move || {
        let project = project_dir(&project)?;
        let mut changed = Vec::new();
        for (file, catalog) in plugin_files(&project) {
            let Ok(old) = fs::read_to_string(&file) else {
                continue;
            };
            if let Some(new) = versions::set_plugin(&old, catalog, &version) {
                fs::write(&file, new)?;
                let name = file.file_name().unwrap_or_default();
                changed.push(name.to_string_lossy().into_owned());
            }
        }
        Ok(changed)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let id = std::process::id();
            let path = std::env::temp_dir().join(format!("studiolite-downloads-{name}-{id}"));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.0.join(path)).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn zipped(path: &Path, files: &[(&str, &str)]) -> File {
        let mut options = File::options();
        let file = options.create(true).truncate(true).read(true).write(true);
        let mut zip = zip::ZipWriter::new(file.open(path).unwrap());
        for (name, text) in files {
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(*name, options).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap()
    }

    fn package(path: &str) -> Package {
        Package {
            path: path.into(),
            name: String::new(),
            revision: "2".into(),
            license: "own".into(),
            archive: Archive {
                url: String::new(),
                size: 0,
                sum: String::new(),
            },
            record: String::new(),
        }
    }

    #[test]
    fn puts_an_archive_in_its_place() {
        let folder = Folder::new("put");
        let place = folder.0.join("platforms").join("android-9");
        folder.write("platforms/android-9/old.txt", "old");
        {
            let draft = Draft::new(&folder.0).unwrap();
            let files = [("android-9-top/a/new.txt", "new"), ("android-9-top/b", "")];
            let file = zipped(&draft.0.join("archive"), &files);
            let ready = unpack(file, true, &draft.0.join("content")).unwrap();
            put(&ready, &place, &draft).unwrap();
        }
        assert_eq!(folder.read("platforms/android-9/a/new.txt"), "new");
        assert!(!place.join("old.txt").exists());
        // Nothing is left behind.
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1);
    }

    #[test]
    fn forgotten_downloads_are_removed() {
        let folder = Folder::new("forgotten");
        folder.write(".studiolite-download-1-1/archive", "");
        folder.write("platforms/a", "");
        remove_forgotten(&folder.0, FORGOTTEN);
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 2);
        remove_forgotten(&folder.0, Duration::ZERO);
        assert_eq!(folder.read("platforms/a"), "");
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1);
    }

    #[test]
    fn nothing_leaves_the_folder() {
        let folder = Folder::new("evil");
        let files = [("../../evil.txt", "x"), ("good.txt", "")];
        let file = zipped(&folder.0.join("archive"), &files);
        let _ = unpack(file, true, &folder.0.join("a").join("b"));
        assert!(!folder.0.join("evil.txt").exists());
        assert!(!folder.0.parent().unwrap().join("evil.txt").exists());
    }

    #[test]
    fn a_damaged_file_is_noticed() {
        let folder = Folder::new("sum");
        let archive = |size, sum: &str| Archive {
            url: String::new(),
            size,
            sum: sum.into(),
        };
        let load = |archive: &Archive, cancel: bool| {
            let mut file = File::create(folder.0.join("file")).unwrap();
            let cancel = Arc::new(AtomicBool::new(cancel));
            let progress = Channel::new(|_| {});
            copy(&mut &b"abc"[..], &mut file, archive, &cancel, &progress)
        };
        let sha1 = "a9993e364706816aba3e25717850c26c9cd0d89d";
        let sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(load(&archive(3, sha1), false).is_ok());
        assert!(load(&archive(3, sha256), false).is_ok());
        assert!(load(&archive(4, sha1), false).is_err());
        assert!(load(&archive(3, &sha1.replace('a', "b")), false).is_err());
        let stopped = load(&archive(3, sha1), true);
        assert!(matches!(stopped, Err(AppError::Cancelled)));
    }

    #[test]
    fn knows_what_is_installed_and_accepted() {
        let folder = Folder::new("sdk");
        let tools = package("build-tools;36.0.0");
        assert_eq!(installed(&folder.0, &tools), None);
        folder.write("build-tools/36.0.0/aapt", "");
        assert_eq!(installed(&folder.0, &tools), Some("".into()));
        folder.write(
            "build-tools/36.0.0/source.properties",
            "Pkg.UserSrc=false\nPkg.Revision = 36.0.0\n",
        );
        assert_eq!(installed(&folder.0, &tools), Some("36.0.0".into()));

        let license = License {
            text: String::new(),
            hash: "ab".into(),
        };
        folder.write("licenses/own", "\ncd");
        assert!(!is_accepted(&folder.0, "own", &license));
        accept(&folder.0, "own", &license).unwrap();
        assert!(is_accepted(&folder.0, "own", &license));
        assert_eq!(folder.read("licenses/own"), "\ncd\nab");
    }

    #[tokio::test]
    async fn changes_a_project() {
        let folder = Folder::new("project");
        let project = folder.0.to_string_lossy().into_owned();
        let read = || project_versions(project.clone());
        assert_eq!(read().await.unwrap(), ProjectVersions::default());
        let wrapper = "gradle/wrapper/gradle-wrapper.properties";
        folder.write(wrapper, "distributionUrl=https\\://x/gradle-8.9-bin.zip\n");
        folder.write(
            "build.gradle",
            "id 'com.android.application' version '8.7.0'",
        );
        folder.write(
            "settings.gradle",
            "id 'com.android.library' version '8.7.0'",
        );
        let found = read().await.unwrap();
        assert_eq!(found.gradle.unwrap().version, "8.9");
        assert_eq!(found.plugin.as_deref(), Some("8.7.0"));

        set_gradle(project.clone(), "9.1.0".into()).await.unwrap();
        assert!(folder.read(wrapper).contains("gradle-9.1.0-bin.zip"));
        let changed = set_plugin(project.clone(), "8.13.0".into()).await.unwrap();
        assert_eq!(changed, ["build.gradle", "settings.gradle"]);
        assert_eq!(read().await.unwrap().plugin.as_deref(), Some("8.13.0"));
    }
}
