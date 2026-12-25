//! The "Screens" tab: a helper inside debug builds of the application tells which screen is
//! open, and the device gives pictures of it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use image::RgbaImage;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::AbortHandle;

use crate::backend::error::{AppError, AppResult};
use crate::backend::events::Channel;
use crate::backend::fs::project_dir;
use crate::backend::network::trust;
use crate::backend::process::{command, run_capture};
use crate::backend::sdk;
use crate::text::android_xml as xml;
use crate::text::screens::{self, Message, Tick};

/// The helper connects here; `adb reverse` brings the port to the device.
pub const PORT: u16 = 38917;
const PROBE: &str = include_str!("../../assets/probe/StudioLiteProbe.java");
const PROBE_FILE: &str = "src/debug/java/studiolite/probe/StudioLiteProbe.java";
const ADB_TIMEOUT: Duration = Duration::from_secs(10);
/// The device may be reconnected, which undoes the redirection.
const CHECK_INTERVAL: Duration = Duration::from_secs(5);
/// Pictures are kept no larger than this.
const MAX_SIDE: u32 = 1000;
/// A report of half a second is far below this.
const MAX_LINE: usize = 512 * 1024;

/// Whether debug builds of the project have the helper.
#[derive(Debug, Clone, PartialEq)]
pub enum Helper {
    Ready,
    /// These files, relative to the project, would be written.
    Possible(Vec<String>),
    /// Why it cannot be added automatically.
    Impossible(String),
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// The files to write, with what they should contain. Empty if all is in place.
fn plan(app: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let manifest = app.join("src/debug/AndroidManifest.xml");
    let text = xml::with_probe(read(&manifest).as_deref());
    let text = text.ok_or(tr!(
        "не удалось дополнить src/debug/AndroidManifest.xml",
        "could not extend src/debug/AndroidManifest.xml"
    ))?;
    let mut files = vec![(app.join(PROBE_FILE), PROBE.to_string()), (manifest, text)];
    files.retain(|(path, text)| read(path).as_ref() != Some(text));
    Ok(files)
}

async fn prepare(
    project: &str,
    module: Option<PathBuf>,
) -> AppResult<Result<(PathBuf, Vec<(PathBuf, String)>), String>> {
    let root = project_dir(project)?;
    let app = match trust::application(&root, module).await {
        Ok(app) => app,
        Err(AppError::Network(reason)) => return Ok(Err(reason)),
        Err(e) => return Err(e),
    };
    Ok(plan(&app).map(|files| (root, files)))
}

/// `module` is the folder of the module that is run, if it is known.
pub async fn check(project: String, module: Option<PathBuf>) -> AppResult<Helper> {
    Ok(match prepare(&project, module).await? {
        Err(reason) => Helper::Impossible(reason),
        Ok((_, files)) if files.is_empty() => Helper::Ready,
        Ok((root, files)) => {
            let shown = |path: &Path| {
                let path = path.strip_prefix(&root).unwrap_or(path);
                path.to_string_lossy().replace('\\', "/")
            };
            Helper::Possible(files.iter().map(|(path, _)| shown(path)).collect())
        }
    })
}

/// Writes the files `check` named.
pub async fn install(project: String, module: Option<PathBuf>) -> AppResult<()> {
    let (_, files) = prepare(&project, module)
        .await?
        .map_err(AppError::Screens)?;
    for (path, text) in files {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(path, text)?;
    }
    Ok(())
}

pub enum Event {
    /// The application has started with the helper inside.
    Connected {
        package: String,
        compose: bool,
    },
    Tick(Tick),
    /// The application was closed or the device is out of reach.
    Disconnected,
}

struct Adb {
    program: PathBuf,
    serial: String,
}

impl Adb {
    async fn run(&self, args: &[&str]) -> AppResult<Vec<u8>> {
        let mut cmd = command(&self.program);
        cmd.args(["-s", &self.serial]).args(args);
        let out = run_capture(cmd, "adb", ADB_TIMEOUT).await?;
        if out.status.success() {
            return Ok(out.stdout);
        }
        let errors = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(AppError::Adb(errors))
    }

    async fn redirect(&self) -> AppResult<()> {
        let port = format!("tcp:{PORT}");
        self.run(&["reverse", &port, &port]).await.map(|_| ())
    }
}

/// Listening for the helper. Dropping it stops everything but leaves the redirection, which
/// `stop` takes away.
pub struct Session {
    adb: Arc<Adb>,
    tasks: Vec<AbortHandle>,
}

impl Session {
    pub async fn stop(self) {
        for task in &self.tasks {
            task.abort();
        }
        let port = format!("tcp:{PORT}");
        let _ = self.adb.run(&["reverse", "--remove", &port]).await;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

async fn listen(listener: TcpListener, events: Channel<Event>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        // One application at a time: the device shows one, and a new start replaces the old.
        let mut lines = BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.len() > MAX_LINE {
                break;
            }
            match screens::parse(&line) {
                Some(Message::Hello {
                    package, compose, ..
                }) => events.send(Event::Connected { package, compose }),
                Some(Message::Tick(tick)) => events.send(Event::Tick(tick)),
                None => {}
            }
        }
        events.send(Event::Disconnected);
    }
}

pub async fn start(
    project: Option<String>,
    serial: String,
    events: Channel<Event>,
) -> AppResult<Session> {
    let sdk = sdk::locate_for(project.as_deref()).await?;
    let adb = Arc::new(Adb {
        program: sdk.adb,
        serial,
    });
    let listener = TcpListener::bind(("127.0.0.1", PORT)).await.map_err(|e| {
        let text = trf!(
            "порт {PORT} занят ({e}). Возможно, открыто второе окно StudioLite",
            "port {PORT} is in use ({e}). Another StudioLite window may be open"
        );
        AppError::Screens(text)
    })?;
    adb.redirect().await?;
    let listening = tokio::spawn(listen(listener, events)).abort_handle();
    let watched = adb.clone();
    let watch = tokio::spawn(async move {
        loop {
            tokio::time::sleep(CHECK_INTERVAL).await;
            let _ = watched.redirect().await;
        }
    });
    Ok(Session {
        adb,
        tasks: vec![listening, watch.abort_handle()],
    })
}

/// What is on the device's screen right now, made smaller.
pub async fn screenshot(project: Option<String>, serial: String) -> AppResult<RgbaImage> {
    let sdk = sdk::locate_for(project.as_deref()).await?;
    let adb = Adb {
        program: sdk.adb,
        serial,
    };
    let png = adb.run(&["exec-out", "screencap", "-p"]).await?;
    let decode = move || {
        let image = image::load_from_memory(&png).map_err(|e| AppError::Screens(e.to_string()))?;
        let large = image.width().max(image.height()) > MAX_SIDE;
        Ok(match large {
            true => image.thumbnail(MAX_SIDE, MAX_SIDE).into_rgba8(),
            false => image.into_rgba8(),
        })
    };
    tokio::task::spawn_blocking(decode)
        .await
        .map_err(|e| AppError::Io(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_is_added_once() {
        let app = std::env::temp_dir().join(format!("studiolite-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&app);
        let files = plan(&app).unwrap();
        assert_eq!(files.len(), 2);
        for (path, text) in &files {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        assert!(plan(&app).unwrap().is_empty());
        let source = read(&app.join(PROBE_FILE)).unwrap();
        assert!(source.contains("package studiolite.probe;"));
        assert!(source.contains(&format!("PORT = {PORT};")));
        assert!(source.contains(xml::PROBE_CLASS.rsplit('.').next().unwrap()));
        // A manifest that is not one is left alone.
        std::fs::write(app.join("src/debug/AndroidManifest.xml"), "<manifest/>").unwrap();
        assert!(plan(&app).is_err());
        let _ = std::fs::remove_dir_all(&app);
    }
}
