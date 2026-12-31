//! Reads the log of a device through adb and keeps doing so when the connection is lost.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::Notify;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::backend::config::{ADB_QUERY_TIMEOUT, BuildConfig};
use crate::backend::error::AppResult;
use crate::backend::events::Channel;
use crate::backend::process::{command, run_capture};
use crate::backend::{gradle, modules, sdk};
use crate::text::gradle_modules;
use crate::text::logcat::{self, Line};

/// How many lines written before are shown at first.
const HISTORY: &str = "5000";
/// Lines are handed over together: a busy device writes thousands in a second.
const BATCH: Duration = Duration::from_millis(60);
const MAX_BATCH: usize = 2000;
const RECONNECT: Duration = Duration::from_millis(1500);
/// Processes are not listed more often than this.
const LIST: Duration = Duration::from_millis(1000);

pub enum Event {
    Lines(Vec<Line>),
    /// Processes that run now.
    Processes(Vec<(u32, String)>),
    /// The device is out of reach, and why if adb has told. It is tried again.
    Lost(String),
}

/// The last moment that has been read, to go on from there without repeating anything.
#[derive(Default)]
pub struct Last {
    time: String,
    lines: Vec<String>,
}

impl Last {
    /// False for a line that has been read before the connection was lost.
    fn is_new(&mut self, time: &str, raw: &str, repeated: &mut Vec<String>) -> bool {
        if self.time == time {
            if let Some(at) = repeated.iter().position(|line| line == raw) {
                repeated.swap_remove(at);
                return false;
            }
        } else {
            self.time = time.to_string();
            self.lines.clear();
        }
        self.lines.push(raw.to_string());
        true
    }
}

struct Adb {
    program: PathBuf,
    serial: String,
}

impl Adb {
    /// One run of `adb logcat`, until it ends. Returns what adb has complained about.
    async fn read(&self, last: &Mutex<Last>, events: &Channel<Event>) -> String {
        let mut cmd = command(&self.program);
        cmd.args(["-s", &self.serial, "logcat", "-v", "threadtime", "-T"]);
        let mut repeated = {
            let last = last.lock().unwrap_or_else(|e| e.into_inner());
            cmd.arg(if last.time.is_empty() {
                HISTORY
            } else {
                &last.time
            });
            last.lines.clone()
        };
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => return e.to_string(),
        };
        let (Some(output), Some(errors)) = (child.stdout.take(), child.stderr.take()) else {
            return String::new();
        };
        let complaints = tokio::spawn(async move {
            let mut text = Vec::new();
            let _ = errors.take(4096).read_to_end(&mut text).await;
            String::from_utf8_lossy(&text).trim().to_string()
        });
        let mut output = BufReader::with_capacity(64 * 1024, output);
        let mut batch = Vec::new();
        let mut raw = Vec::new();
        let mut due = Instant::now() + BATCH;
        loop {
            // What has been read of a line stays in `raw` when the time is up first.
            let read = tokio::select! {
                read = output.read_until(b'\n', &mut raw) => Some(read),
                () = tokio::time::sleep_until(due), if !batch.is_empty() => None,
            };
            let ended = match read {
                Some(Ok(count)) => count == 0,
                Some(Err(_)) => true,
                None => false,
            };
            if read.is_some() && !raw.is_empty() {
                let text = String::from_utf8_lossy(&raw);
                let text = text.trim_end_matches(['\n', '\r']);
                if let Some(line) = logcat::parse(text) {
                    let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
                    if last.is_new(&line.time, text, &mut repeated) {
                        if batch.is_empty() {
                            due = Instant::now() + BATCH;
                        }
                        batch.push(line);
                    }
                }
                raw.clear();
            }
            if !batch.is_empty() && (ended || batch.len() >= MAX_BATCH || Instant::now() >= due) {
                events.send(Event::Lines(std::mem::take(&mut batch)));
            }
            if ended {
                break;
            }
        }
        let _ = child.kill().await;
        complaints.await.unwrap_or_default()
    }
}

/// What runs on the device now. Empty if it does not answer.
pub async fn processes(adb: &Path, serial: &str) -> Vec<(u32, String)> {
    // Before Android 8 `ps` knows none of these.
    for ask in ["ps -A -o PID,NAME", "ps"] {
        let mut cmd = command(adb);
        cmd.args(["-s", serial, "shell", ask]);
        if let Ok(out) = run_capture(cmd, "adb", ADB_QUERY_TIMEOUT).await {
            let list = logcat::processes(&String::from_utf8_lossy(&out.stdout));
            if !list.is_empty() {
                return list;
            }
        }
    }
    Vec::new()
}

/// Reading the log. Dropping it stops everything.
pub struct Session {
    ask: Arc<Notify>,
    tasks: [AbortHandle; 2],
}

impl Session {
    /// Asks which processes there are now.
    pub fn list_processes(&self) {
        self.ask.notify_one();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

pub async fn start(
    project: Option<String>,
    serial: String,
    last: Arc<Mutex<Last>>,
    events: Channel<Event>,
) -> AppResult<Session> {
    let sdk = sdk::locate_for(project.as_deref()).await?;
    let adb = Arc::new(Adb {
        program: sdk.adb,
        serial,
    });
    let ask = Arc::new(Notify::new());
    ask.notify_one();
    let reading = {
        let (adb, events, ask) = (adb.clone(), events.clone(), ask.clone());
        tokio::spawn(async move {
            loop {
                let complaint = adb.read(&last, &events).await;
                events.send(Event::Lost(complaint));
                tokio::time::sleep(RECONNECT).await;
                // The device may have been restarted.
                ask.notify_one();
            }
        })
    };
    let listing = {
        let ask = ask.clone();
        tokio::spawn(async move {
            loop {
                ask.notified().await;
                let list = processes(&adb.program, &adb.serial).await;
                events.send(Event::Processes(list));
                tokio::time::sleep(LIST).await;
            }
        })
    };
    Ok(Session {
        ask,
        tasks: [reading.abort_handle(), listing.abort_handle()],
    })
}

/// The name of the application that is built, and whether it is exactly this one: a build tells
/// it, a script only what variants may add to.
pub fn package(project: &Path, config: &BuildConfig) -> Option<(String, bool)> {
    if let Ok(name) = gradle::read_application_id(project, config) {
        return Some((name, true));
    }
    let script = modules::build_script(&config.module_dir(project))?;
    Some((gradle_modules::application_id(&script)?, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_on_where_it_stopped() {
        let mut last = Last::default();
        let mut none = Vec::new();
        for (time, raw) in [("1", "1 a"), ("2", "2 b"), ("2", "2 b"), ("2", "2 c")] {
            assert!(last.is_new(time, raw, &mut none));
        }
        // The device writes everything from that moment again, and something new.
        let mut repeated = last.lines.clone();
        let again = ["2 b", "2 b", "2 c", "2 d", "2 b"];
        let new = again.map(|raw| last.is_new("2", raw, &mut repeated));
        assert_eq!(new, [false, false, false, true, true]);
        assert!(last.is_new("3", "3 b", &mut repeated));
        assert_eq!(last.lines, ["3 b"]);
    }
}
