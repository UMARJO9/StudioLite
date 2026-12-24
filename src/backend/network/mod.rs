//! The network inspector: records what the applications on a device send and receive.

pub mod certificate;
pub mod device;
pub mod proxy;
pub mod rules;
pub mod trust;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;

use crate::backend::error::{AppError, AppResult};
use crate::backend::events::Channel;
use crate::backend::sdk;
use certificate::Authority;
use device::{Adb, Redirected};
use proxy::{Event, Proxy};
use rules::{Rule, Shaping};

const CHECK_INTERVAL: Duration = Duration::from_secs(5);
/// Closing the window must not take long, even if the device does not answer.
const RESTORE_TIMEOUT: Duration = Duration::from_secs(4);

pub struct Session {
    pub redirected: Redirected,
    proxy: Arc<Proxy>,
    adb: Arc<Adb>,
    tasks: Vec<tokio::task::AbortHandle>,
}

impl Session {
    pub fn set_decrypt(&self, decrypt: bool) {
        self.proxy.set_decrypt(decrypt);
    }

    /// For sending requests of the user's own.
    pub fn proxy(&self) -> Arc<Proxy> {
        self.proxy.clone()
    }

    pub fn set_rules(&self, rules: Vec<Rule>) {
        self.proxy.set_rules(rules);
    }

    pub fn set_shaping(&self, shaping: Shaping) {
        self.proxy.set_shaping(shaping);
    }

    fn abort(&self) {
        for task in &self.tasks {
            task.abort();
        }
    }

    /// Puts the device's settings back and then closes the proxy.
    pub async fn stop(self) -> AppResult<()> {
        // Otherwise the check could turn the redirection on again.
        if let Some(watch) = self.tasks.last() {
            watch.abort();
        }
        let restoring = self.adb.restore(&self.redirected);
        let result = tokio::time::timeout(RESTORE_TIMEOUT, restoring).await;
        result.unwrap_or_else(|_| Err(AppError::Timeout("adb".into())))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.abort();
    }
}

pub struct Start {
    /// Whose SDK to use, as for the list of devices.
    pub project: Option<String>,
    pub serial: String,
    pub data_dir: PathBuf,
    pub decrypt: bool,
    pub rules: Vec<Rule>,
    pub shaping: Shaping,
    pub events: Channel<Event>,
    /// Told whether the device is within reach.
    pub connected: Channel<bool>,
    /// Remembers what to put back. Called before anything on the device is changed.
    pub remember: Box<dyn Fn(&Redirected) + Send>,
}

pub async fn start(options: Start) -> AppResult<Session> {
    let sdk = sdk::locate_for(options.project.as_deref()).await?;
    let adb = Arc::new(Adb::new(&sdk.adb, &options.serial));
    let folder = options.data_dir;
    let events = options.events;
    let emulator = options.serial.starts_with("emulator-");
    let proxy = tokio::task::spawn_blocking(move || {
        let authority = Arc::new(Authority::load(&folder)?);
        Proxy::new(events, authority, emulator, Vec::new())
    });
    let proxy = proxy.await.map_err(|e| AppError::Io(e.to_string()))??;
    let proxy = Arc::new(proxy);
    proxy.set_decrypt(options.decrypt);
    proxy.set_rules(options.rules);
    proxy.set_shaping(options.shaping);

    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let redirected = Redirected {
        serial: options.serial,
        port,
        previous: adb.previous_proxy().await?,
    };
    let serving = tokio::spawn(proxy.clone().run(listener)).abort_handle();
    let mut session = Session {
        redirected,
        proxy,
        adb: adb.clone(),
        tasks: vec![serving],
    };
    (options.remember)(&session.redirected);
    if let Err(e) = adb.redirect(port).await {
        let _ = session.stop().await;
        return Err(e);
    }
    let connected = options.connected;
    let watch = tokio::spawn(async move {
        loop {
            tokio::time::sleep(CHECK_INTERVAL).await;
            // After a restart of the device or a pulled cable, everything is set anew.
            let reachable = match adb.is_redirected(port).await {
                Ok(true) => true,
                Ok(false) => adb.redirect(port).await.is_ok(),
                Err(_) => false,
            };
            connected.send(reachable);
        }
    });
    session.tasks.push(watch.abort_handle());
    Ok(session)
}

/// Cleans up a device after a run that ended without doing so.
pub async fn restore(project: Option<String>, redirected: Redirected) -> AppResult<()> {
    let sdk = sdk::locate_for(project.as_deref()).await?;
    let adb = Adb::new(&sdk.adb, &redirected.serial);
    adb.restore(&redirected).await
}
