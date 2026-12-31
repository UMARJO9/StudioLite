//! Asks a device again and again how an application performs. Nothing is installed on it.

use std::path::PathBuf;
use std::time::Duration;

use tokio::task::AbortHandle;
use tokio::time::{Instant, MissedTickBehavior};

use crate::backend::config::{ADB_TIMEOUT, BuildConfig};
use crate::backend::error::AppResult;
use crate::backend::events::Channel;
use crate::backend::process::{command, run_capture};
use crate::backend::{logcat, sdk};
use crate::text::logcat::belongs;
use crate::text::performance::{self, Battery, Reading, Sample};

const INTERVAL: Duration = Duration::from_secs(1);
/// To answer about memory, the application itself has to stop for a moment, so it is asked less
/// often.
const MEMORY: Duration = Duration::from_secs(4);
const BATTERY: Duration = Duration::from_secs(10);
/// An application may start more processes.
const LIST: Duration = Duration::from_secs(5);

pub enum Event {
    /// The application that is measured, or None while it does not run.
    App(Option<String>),
    Sample {
        sample: Sample,
        battery: Option<Battery>,
    },
    /// The device is out of reach, and why if adb has told. It is tried again.
    Lost(String),
}

/// Which application to measure.
#[derive(Clone)]
pub enum Whose {
    /// The one that is built. Its name may become known, or change, with the next build.
    Project(PathBuf, BuildConfig),
    Named(String),
}

impl Whose {
    async fn package(&self) -> Option<(String, bool)> {
        match self.clone() {
            Self::Named(name) => Some((name, true)),
            Self::Project(folder, config) => {
                let read = move || logcat::package(&folder, &config);
                tokio::task::spawn_blocking(read).await.ok().flatten()
            }
        }
    }
}

struct Adb {
    program: PathBuf,
    serial: String,
}

impl Adb {
    async fn ask(&self, question: &str) -> Result<Reading, String> {
        let mut cmd = command(&self.program);
        cmd.args(["-s", &self.serial, "shell", question]);
        let out = run_capture(cmd, "adb", ADB_TIMEOUT).await;
        let out = out.map_err(|e| e.to_string())?;
        performance::parse(&String::from_utf8_lossy(&out.stdout))
            .ok_or_else(|| String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// The processes of an application, and its name as it is on the device.
fn own(list: &[(u32, String)], package: &str, exact: bool) -> (Option<String>, Vec<u32>) {
    let own = list
        .iter()
        .filter(|(_, name)| belongs(name, package, exact));
    let mut pids: Vec<u32> = own.clone().map(|(pid, _)| *pid).collect();
    pids.sort_unstable();
    // `com.shop.debug:sync` is a process of `com.shop.debug`.
    let name = own.map(|(_, name)| name.split(':').next().unwrap_or(name));
    (name.min().map(String::from), pids)
}

/// Whether it is time for something that is done every `interval`, which begins anew then.
fn is_due(last: &mut Option<Instant>, interval: Duration) -> bool {
    let due = last.is_none_or(|last| last.elapsed() >= interval);
    if due {
        *last = Some(Instant::now());
    }
    due
}

async fn measure(adb: Adb, whose: Whose, events: Channel<Event>) {
    let mut ticks = tokio::time::interval(INTERVAL);
    // A slow device is asked less often rather than without a break.
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let (mut listed, mut memory, mut battery) = (None, None, None);
    let mut app: Option<Option<String>> = None;
    let mut pids = Vec::new();
    let mut before: Option<Reading> = None;
    loop {
        ticks.tick().await;
        if pids.is_empty() || is_due(&mut listed, LIST) {
            let list = logcat::processes(&adb.program, &adb.serial).await;
            // Without an answer nothing has changed: what follows tells what is wrong.
            if !list.is_empty() {
                let (name, found) = match whose.package().await {
                    Some((package, exact)) => own(&list, &package, exact),
                    None => (None, Vec::new()),
                };
                if found != pids {
                    // Counters of other processes cannot be compared with these.
                    before = None;
                    memory = None;
                    pids = found;
                }
                if app.as_ref() != Some(&name) {
                    events.send(Event::App(name.clone()));
                    app = Some(name);
                }
            }
        }
        let with_memory = !pids.is_empty() && is_due(&mut memory, MEMORY);
        let question = performance::question(&pids, with_memory, is_due(&mut battery, BATTERY));
        match adb.ask(&question).await {
            Ok(reading) if pids.is_empty() || reading.is_alive() => {
                events.send(Event::Sample {
                    sample: reading.since(before.as_ref()),
                    battery: reading.battery,
                });
                before = Some(reading);
            }
            // It has ended. The next round looks for it again.
            Ok(_) => pids.clear(),
            Err(trouble) => {
                events.send(Event::Lost(trouble));
                (memory, battery) = (None, None);
            }
        }
    }
}

/// Measuring. Dropping it stops everything.
pub struct Session(AbortHandle);

impl Drop for Session {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub async fn start(
    project: Option<String>,
    serial: String,
    whose: Whose,
    events: Channel<Event>,
) -> AppResult<Session> {
    let sdk = sdk::locate_for(project.as_deref()).await?;
    let adb = Adb {
        program: sdk.adb,
        serial,
    };
    let task = tokio::spawn(measure(adb, whose, events));
    Ok(Session(task.abort_handle()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_processes_of_the_application() {
        let list = [
            (30, "com.shop.debug:sync"),
            (10, "com.shop.debug"),
            (20, "com.shopping"),
            (40, "com.other"),
        ];
        let list = list.map(|(pid, name)| (pid, name.to_string()));
        // The name from a script, to which the variant has added something.
        let found = own(&list, "com.shop", false);
        assert_eq!(found, (Some("com.shop.debug".into()), vec![10, 30]));
        assert_eq!(own(&list, "com.shop", true), (None, vec![]));
    }
}
