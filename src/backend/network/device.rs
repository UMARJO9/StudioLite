//! Sends a device's traffic to the proxy on this computer and puts everything back afterwards.
//!
//! `adb reverse` makes a port of this computer reachable from the device, so neither has to be on
//! the same network. The proxy itself is a global setting of Android.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::backend::config::ADB_TIMEOUT;
use crate::backend::error::{AppError, AppResult};
use crate::backend::process::{command, run_capture};

/// What has to be put back on a device. Stored on disk while the inspector is on: if StudioLite
/// is killed, the device would otherwise stay without a network.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Redirected {
    pub serial: String,
    pub port: u16,
    /// The proxy the user had before.
    pub previous: Option<String>,
}

pub struct Adb {
    pub program: PathBuf,
    pub serial: String,
}

/// `host:port`; anything else must not get into a shell command.
fn is_proxy(text: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-_:[]".contains(c);
    !text.is_empty() && !text.starts_with(':') && text.contains(':') && text.chars().all(plain)
}

fn own_address(port: u16) -> String {
    format!("127.0.0.1:{port}")
}

fn not_allowed() -> &'static str {
    tr!(
        "устройство не разрешает менять прокси через adb. На Xiaomi, Redmi и POCO \
    включите в настройках для разработчиков «Отладка по USB (настройки безопасности)»; на \
    некоторых других — «Отключить контроль разрешений»",
        "the device does not allow changing the proxy over adb. On Xiaomi, Redmi and POCO, \
         turn on “USB debugging (Security settings)” in Developer options; on some others, \
         “Disable permission monitoring”"
    )
}

impl Adb {
    pub fn new(program: &Path, serial: &str) -> Self {
        Self {
            program: program.into(),
            serial: serial.into(),
        }
    }

    async fn run(&self, args: &[&str]) -> AppResult<String> {
        let mut cmd = command(&self.program);
        cmd.args(["-s", &self.serial]).args(args);
        let out = run_capture(cmd, "adb", ADB_TIMEOUT).await?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let errors = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if out.status.success() {
            return Ok(text);
        }
        let message = if errors.is_empty() { text } else { errors };
        if message.contains("SecurityException") || message.contains("WRITE_SECURE_SETTINGS") {
            return Err(AppError::Network(not_allowed().into()));
        }
        Err(AppError::Adb(message))
    }

    async fn proxy(&self) -> AppResult<Option<String>> {
        let value = self
            .run(&["shell", "settings get global http_proxy"])
            .await?;
        Ok(Some(value).filter(|value| is_proxy(value)))
    }

    /// The proxy in use, unless it is one a former run of StudioLite left behind.
    pub async fn previous_proxy(&self) -> AppResult<Option<String>> {
        let proxy = self.proxy().await?;
        Ok(proxy.filter(|proxy| !proxy.starts_with("127.0.0.1:")))
    }

    pub async fn redirect(&self, port: u16) -> AppResult<()> {
        let tcp = format!("tcp:{port}");
        self.run(&["reverse", &tcp, &tcp]).await?;
        let own = own_address(port);
        let set = format!("settings put global http_proxy {own}");
        self.run(&["shell", &set]).await?;
        // Some devices refuse without saying so.
        if self.proxy().await?.as_deref() != Some(own.as_str()) {
            return Err(AppError::Network(not_allowed().into()));
        }
        Ok(())
    }

    /// Whether the port still leads here. It does not after the cable was pulled out.
    pub async fn is_redirected(&self, port: u16) -> AppResult<bool> {
        let list = self.run(&["reverse", "--list"]).await?;
        let tcp = format!("tcp:{port}");
        Ok(list
            .lines()
            .any(|line| line.split_whitespace().any(|word| word == tcp)))
    }

    pub async fn restore(&self, redirected: &Redirected) -> AppResult<()> {
        // The user, or another program, may have set another proxy meanwhile.
        let ours = Some(own_address(redirected.port));
        if self.proxy().await? == ours {
            let previous = redirected.previous.as_deref().filter(|p| is_proxy(p));
            let command = match previous {
                Some(previous) => format!("settings put global http_proxy {previous}"),
                // `:0` takes effect at once; deleting alone would only do so after a restart.
                None => "settings put global http_proxy :0; \
                         settings delete global http_proxy; \
                         settings delete global global_http_proxy_host; \
                         settings delete global global_http_proxy_port; \
                         settings delete global global_http_proxy_exclusion_list"
                    .into(),
            };
            self.run(&["shell", &command]).await?;
        }
        // Already gone if the device was reconnected.
        let tcp = format!("tcp:{}", redirected.port);
        let _ = self.run(&["reverse", "--remove", &tcp]).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_get_into_commands() {
        assert!(is_proxy("proxy.company.com:3128"));
        for wrong in ["null", "", ":0", "x:1; reboot", "$(x):1"] {
            assert!(!is_proxy(wrong), "{wrong}");
        }
    }
}
