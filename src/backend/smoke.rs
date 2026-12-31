//! Read-only checks against a real project and the real Android SDK.
//! Not part of the normal test run:
//! `STUDIOLITE_SMOKE_PROJECT=/path/to/android/project cargo test smoke -- --ignored --nocapture`

use crate::backend::{android, fs, git, sdk};

fn project() -> String {
    std::env::var("STUDIOLITE_SMOKE_PROJECT").expect("set STUDIOLITE_SMOKE_PROJECT")
}

#[tokio::test]
#[ignore]
async fn smoke_project_and_git() {
    let info = fs::open_project(project()).await.unwrap();
    println!("project: {info:?}");
    assert!(info.has_gradlew);

    let entries = fs::read_dir(info.path.clone(), info.path.clone())
        .await
        .unwrap();
    println!(
        "root entries: {:?}",
        entries.iter().map(|e| &e.name).collect::<Vec<_>>()
    );
    assert!(
        entries
            .iter()
            .all(|e| !crate::backend::config::HIDDEN_DIRS.contains(&e.name.as_str()))
    );
    let first_file = entries
        .iter()
        .position(|e| !e.is_dir)
        .unwrap_or(entries.len());
    assert!(
        entries[first_file..].iter().all(|e| !e.is_dir),
        "directories must come first"
    );

    if info.is_git_repo {
        println!(
            "branch: {:?}",
            git::git_branch(info.path.clone()).await.unwrap()
        );
        let status = git::git_status(info.path.clone()).await.unwrap();
        println!(
            "status: {} entries, first: {:?}",
            status.len(),
            status.first()
        );
        let log = git::git_log(info.path.clone(), None, 0, 300).await.unwrap();
        println!("log: {} commits, head: {:?}", log.len(), log.first());
        assert!(!log.is_empty());
        assert!(log.iter().all(|c| c.hash.len() == 40));
        let page2 = git::git_log(info.path.clone(), None, log.len() as u32, 300)
            .await
            .unwrap();
        println!("next page: {} commits", page2.len());
    }
}

#[tokio::test]
#[ignore]
async fn smoke_sdk_and_devices() {
    let sdk = sdk::find_sdk(Some(project())).await.unwrap();
    println!("sdk: {sdk:?}");
    let devices = android::list_devices(Some(project())).await.unwrap();
    for device in &devices {
        println!("device: {device:?}");
    }
}

/// Measures an application that runs on the first device there is, `STUDIOLITE_SMOKE_APP`.
#[tokio::test]
#[ignore]
async fn smoke_performance() {
    use crate::backend::events::Channel;
    use crate::backend::performance::{self, Event, Whose};
    use std::sync::{Arc, Mutex};

    let app = std::env::var("STUDIOLITE_SMOKE_APP").expect("set STUDIOLITE_SMOKE_APP");
    let devices = android::list_devices(None).await.unwrap();
    let serial = devices.into_iter().find_map(|device| device.serial);
    let samples = Arc::new(Mutex::new(Vec::new()));
    let sink = samples.clone();
    let events = Channel::new(move |event| match event {
        Event::Sample { sample, battery } => {
            println!("{sample:?} {battery:?}");
            sink.lock().unwrap().push(sample);
        }
        Event::App(app) => println!("app: {app:?}"),
        Event::Lost(trouble) => println!("lost: {trouble}"),
    });
    let whose = Whose::Named(app);
    let session = performance::start(None, serial.expect("no device"), whose, events);
    let session = session.await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(8)).await;
    drop(session);
    let samples = samples.lock().unwrap();
    assert!(samples.len() >= 4, "{} samples", samples.len());
    assert!(samples.iter().any(|s| s.memory.is_some()));
    assert!(samples[1..].iter().all(|s| s.cpu.is_some()));
}

/// Downloads the smallest parts of the SDK into `STUDIOLITE_SMOKE_SDK`, an empty folder, and
/// reads the other lists. With `STUDIOLITE_SMOKE_JAVA` it installs that Java, for good.
#[tokio::test]
#[ignore]
async fn smoke_downloads() {
    use crate::backend::downloads::{self, Cancel, Progress};
    use crate::backend::events::Channel;
    use std::path::PathBuf;

    let root = std::env::var("STUDIOLITE_SMOKE_SDK").expect("set STUDIOLITE_SMOKE_SDK");
    let root = PathBuf::from(root);
    let progress = || Channel::new(|p: Progress| drop(std::hint::black_box(p)));
    let (list, java, gradle, plugin) = tokio::join!(
        downloads::sdk_list(),
        downloads::java_list(),
        downloads::gradle_list(),
        downloads::plugin_list(),
    );
    let (list, java) = (list.unwrap(), java.unwrap());
    for package in &list.packages {
        println!(
            "{} {} {}",
            package.path, package.revision, package.archive.size
        );
    }
    let versions: Vec<&str> = java.iter().map(|jdk| jdk.version.as_str()).collect();
    println!("java: {versions:?}");
    println!("local: {:?}", downloads::local_jdks().await);
    println!("gradle: {:?}", &gradle.unwrap()[..5]);
    println!("plugin: {:?}", &plugin.unwrap()[..5]);
    let license = &list.licenses["android-sdk-license"];
    // Known to everyone who has ever accepted it on a server without a screen.
    assert_eq!(license.hash, "24333f8a63b6825ea9c5514f83c2829b004d1fee");
    let platform = |p: &&crate::text::downloads::Package| p.group() == "platforms";
    let platform = list.packages.iter().find(platform).unwrap();
    let tools = &list.packages[0];
    // The second time the tools are replaced.
    for package in [tools, platform, tools] {
        assert_eq!(package.license, "android-sdk-license");
        downloads::accept(&root, &package.license, license).unwrap();
        let install = downloads::install_package(
            root.clone(),
            package.clone(),
            Cancel::default(),
            progress(),
        );
        install.await.unwrap();
        let revision = downloads::installed(&root, package);
        assert_eq!(revision.as_ref(), Some(&package.revision));
    }
    if let Ok(major) = std::env::var("STUDIOLITE_SMOKE_JAVA") {
        let jdk = java.into_iter().find(|jdk| jdk.major.to_string() == major);
        let install = downloads::install_jdk(jdk.unwrap(), Cancel::default(), progress());
        println!("installed: {}", install.await.unwrap().display());
    }
}
