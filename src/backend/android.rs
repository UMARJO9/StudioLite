use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::backend::events::Channel;
use serde::Serialize;

use crate::backend::config::{
    ADB_QUERY_TIMEOUT, ADB_TIMEOUT, EMULATOR_BOOT_TIMEOUT, EMULATOR_POLL_INTERVAL,
};
use crate::backend::error::{AppError, AppResult};
use crate::backend::paths::{self, Place};
use crate::backend::process::{TaskHandle, command, run_capture};
use crate::backend::sdk::{self, Sdk};
use crate::backend::shell_env;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    Emulator,
    Physical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceState {
    Online,
    Offline,
    Unauthorized,
    /// An AVD that exists but is not running.
    Stopped,
}

#[derive(Debug, Serialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    /// Serial for connected devices, `avd:<name>` for AVDs that are not running.
    pub id: String,
    pub kind: DeviceKind,
    pub name: String,
    pub serial: Option<String>,
    pub avd: Option<String>,
    pub state: DeviceState,
}

/// The end of the serial of a phone adb has found in the network itself.
pub(super) const WIRELESS: &str = "._adb-tls-connect._tcp";

impl Device {
    /// Its short serial or address, if it is connected over Wi-Fi.
    pub fn wireless(&self) -> Option<&str> {
        let serial = self.serial.as_deref()?;
        if let Some(name) = serial.strip_suffix(WIRELESS) {
            let name = name.strip_prefix("adb-").unwrap_or(name);
            return Some(name.split_once('-').map_or(name, |(serial, _)| serial));
        }
        // `192.168.1.86:39149`
        let port = serial.rsplit_once(':').map(|(_, port)| port);
        let is_port = port.is_some_and(|port| port.parse::<u16>().is_ok());
        is_port.then_some(serial)
    }
}

/// Whether two serials are of one phone: over Wi-Fi the port changes with every connection,
/// and a name found in the network may get a number, ` (2)`.
pub fn same_device(a: &str, b: &str) -> bool {
    fn identity(serial: &str) -> &str {
        if let Some(name) = serial.strip_suffix(WIRELESS) {
            let numbered = name
                .strip_suffix(')')
                .and_then(|name| name.rsplit_once(" ("));
            return numbered.map_or(name, |(name, _)| name);
        }
        match serial.rsplit_once(':') {
            Some((host, port)) if port.parse::<u16>().is_ok() => host,
            _ => serial,
        }
    }
    a == b || (identity(a) == identity(b) && identity(a) != a)
}

#[derive(Debug, PartialEq)]
struct AdbDevice {
    serial: String,
    state: DeviceState,
    model: Option<String>,
}

impl AdbDevice {
    fn is_emulator(&self) -> bool {
        self.serial.starts_with("emulator-")
    }
}

impl From<AdbDevice> for Device {
    /// For anything but an emulator.
    fn from(dev: AdbDevice) -> Self {
        Self {
            id: dev.serial.clone(),
            kind: DeviceKind::Physical,
            name: dev.model.unwrap_or_else(|| dev.serial.clone()),
            serial: Some(dev.serial),
            avd: None,
            state: dev.state,
        }
    }
}

fn parse_adb_devices(output: &str) -> Vec<AdbDevice> {
    output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('*') && !l.starts_with("List of devices"))
        .filter_map(|line| {
            // Names of phones on Wi-Fi may have spaces: `adb-R58M-vWgJpq (2)._adb-tls-connect._tcp`.
            let end = match line.find(WIRELESS) {
                Some(at) => at + WIRELESS.len(),
                None => line.find(char::is_whitespace)?,
            };
            let (serial, rest) = line.split_at(end);
            let serial = serial.to_string();
            let mut parts = rest.split_whitespace();
            let state = match parts.next()? {
                "device" => DeviceState::Online,
                "unauthorized" => DeviceState::Unauthorized,
                _ => DeviceState::Offline,
            };
            let model = parts
                .find_map(|kv| kv.strip_prefix("model:"))
                .map(|m| m.replace('_', " "));
            Some(AdbDevice {
                serial,
                state,
                model,
            })
        })
        .collect()
}

/// AVD names go on the emulator's command line, so only plain identifier characters pass.
fn is_valid_avd_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn display_name(avd: &str) -> String {
    avd.replace('_', " ")
}

async fn adb_devices(sdk: &Sdk) -> AppResult<Vec<AdbDevice>> {
    let mut cmd = command(&sdk.adb);
    cmd.args(["devices", "-l"]);
    // The first call may have to start the adb server, hence the generous timeout.
    let out = run_capture(cmd, "adb", ADB_TIMEOUT).await?;
    if !out.status.success() {
        return Err(AppError::Adb(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(parse_adb_devices(&String::from_utf8_lossy(&out.stdout)))
}

/// Name of the AVD behind a running emulator; None if its console does not answer.
async fn avd_name(sdk: &Sdk, serial: &str) -> Option<String> {
    let mut cmd = command(&sdk.adb);
    cmd.args(["-s", serial, "emu", "avd", "name"]);
    let out = run_capture(cmd, "adb", ADB_QUERY_TIMEOUT).await.ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && *l != "OK")
        .map(str::to_string)
}

async fn list_avds(emulator: &Path) -> AppResult<Vec<String>> {
    let mut cmd = command(emulator);
    cmd.arg("-list-avds");
    avd_places(cmd.as_std_mut())?;
    let out = run_capture(cmd, "emulator", ADB_TIMEOUT).await?;
    if !out.status.success() {
        return Err(AppError::Emulator(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    // The emulator may print INFO/WARNING lines next to the names.
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| is_valid_avd_name(l))
        .map(str::to_string)
        .collect())
}

/// Phones and tablets adb is connected to.
pub(super) async fn connected(sdk: &Sdk) -> AppResult<Vec<Device>> {
    let devices = adb_devices(sdk).await?.into_iter();
    Ok(devices
        .filter(|device| !device.is_emulator())
        .map(Device::from)
        .collect())
}

pub async fn list_devices(project: Option<String>) -> AppResult<Vec<Device>> {
    let sdk = sdk::locate_for(project.as_deref()).await?;
    let mut devices = Vec::new();
    let mut running_avds = Vec::new();

    for dev in adb_devices(&sdk).await? {
        if dev.is_emulator() {
            let avd = avd_name(&sdk, &dev.serial).await;
            if let Some(avd) = &avd {
                running_avds.push(avd.clone());
            }
            devices.push(Device {
                id: dev.serial.clone(),
                kind: DeviceKind::Emulator,
                name: avd
                    .as_deref()
                    .map(display_name)
                    .unwrap_or_else(|| dev.serial.clone()),
                serial: Some(dev.serial),
                avd,
                state: dev.state,
            });
        } else {
            devices.push(dev.into());
        }
    }

    if let Some(emulator) = &sdk.emulator {
        let avds = match list_avds(emulator).await {
            Ok(avds) => avds,
            // A broken emulator package must not hide the devices that are connected.
            Err(e) if devices.is_empty() => return Err(e),
            Err(e) => {
                eprintln!("list_devices: {e}");
                Vec::new()
            }
        };
        for avd in avds {
            if running_avds.contains(&avd) {
                continue;
            }
            devices.push(Device {
                id: format!("avd:{avd}"),
                kind: DeviceKind::Emulator,
                name: display_name(&avd),
                serial: None,
                avd: Some(avd),
                state: DeviceState::Stopped,
            });
        }
    }
    Ok(devices)
}

// ---------------------------------------------------------------------------
// Starting an emulator
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BootStage {
    Launching,
    WaitingForDevice,
    Booting,
    Ready,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootEvent {
    pub stage: BootStage,
    pub serial: Option<String>,
    pub elapsed_secs: u64,
}

/// Tells the emulator where the AVDs are: the settings, or what the user's shell exports.
fn avd_places(cmd: &mut std::process::Command) -> AppResult<()> {
    if let Some(avds) = paths::chosen(Place::Avds)? {
        cmd.env("ANDROID_AVD_HOME", avds);
        return Ok(());
    }
    for name in [
        "ANDROID_AVD_HOME",
        "ANDROID_USER_HOME",
        "ANDROID_EMULATOR_HOME",
    ] {
        if let Some(value) = shell_env::var(name).filter(|value| !value.is_empty()) {
            cmd.env(name, value);
        }
    }
    Ok(())
}

/// Starts the emulator so that it outlives StudioLite: own session on Unix,
/// detached from our console and process group on Windows, no inherited pipes.
fn spawn_detached(sdk: &Sdk, emulator: &Path, avd: &str) -> AppResult<std::process::Child> {
    let mut cmd = std::process::Command::new(emulator);
    cmd.args(["-avd", avd])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(root) = &sdk.root {
        cmd.env("ANDROID_SDK_ROOT", root).env("ANDROID_HOME", root);
    }
    avd_places(&mut cmd)?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and touches nothing but the child itself.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().map_err(|e| AppError::Spawn {
        program: "emulator".into(),
        message: e.to_string(),
    })
}

async fn find_running_avd(sdk: &Sdk, avd: &str) -> AppResult<Option<AdbDevice>> {
    for dev in adb_devices(sdk).await? {
        if dev.is_emulator() && avd_name(sdk, &dev.serial).await.as_deref() == Some(avd) {
            return Ok(Some(dev));
        }
    }
    Ok(None)
}

async fn boot_completed(sdk: &Sdk, serial: &str) -> bool {
    let mut cmd = command(&sdk.adb);
    cmd.args(["-s", serial, "shell", "getprop", "sys.boot_completed"]);
    match run_capture(cmd, "adb", ADB_QUERY_TIMEOUT).await {
        Ok(out) => String::from_utf8_lossy(&out.stdout).trim() == "1",
        Err(_) => false,
    }
}

pub(super) async fn pause(cancel: Option<&TaskHandle>, duration: Duration) -> AppResult<()> {
    match cancel {
        Some(handle) => tokio::select! {
            _ = tokio::time::sleep(duration) => Ok(()),
            _ = handle.cancelled() => Err(AppError::Cancelled),
        },
        None => {
            tokio::time::sleep(duration).await;
            Ok(())
        }
    }
}

/// Starts `avd` (unless it is already running) and waits until Android has booted.
/// Returns the emulator's serial. Cancelling stops the wait but leaves the emulator running.
pub async fn boot_avd(
    sdk: &Sdk,
    avd: &str,
    cancel: Option<&TaskHandle>,
    mut progress: impl FnMut(BootEvent),
) -> AppResult<String> {
    if !is_valid_avd_name(avd) {
        return Err(AppError::InvalidArgument(trf!(
            "имя AVD «{avd}»",
            "AVD name “{avd}”"
        )));
    }
    let started = Instant::now();
    let mut event = |stage: BootStage, serial: Option<&str>| {
        progress(BootEvent {
            stage,
            serial: serial.map(str::to_string),
            elapsed_secs: started.elapsed().as_secs(),
        })
    };

    let mut child = None;
    if find_running_avd(sdk, avd).await?.is_none() {
        let emulator = sdk
            .emulator
            .as_deref()
            .ok_or_else(|| AppError::SdkToolMissing("emulator".into()))?;
        event(BootStage::Launching, None);
        child = Some(spawn_detached(sdk, emulator, avd)?);
    }

    let mut failures = 0;
    let result = loop {
        if started.elapsed() > EMULATOR_BOOT_TIMEOUT {
            break Err(AppError::Timeout(trf!(
                "эмулятор «{avd}» не загрузился за {} с",
                "emulator “{avd}” did not start within {} s",
                EMULATOR_BOOT_TIMEOUT.as_secs()
            )));
        }
        // adb may fail to answer once while the emulator takes all of the computer.
        let running = match find_running_avd(sdk, avd).await {
            Ok(running) => {
                failures = 0;
                running
            }
            Err(e) if failures >= 3 => break Err(e),
            Err(_) => {
                failures += 1;
                None
            }
        };
        match running {
            Some(dev) if dev.state == DeviceState::Online => {
                if boot_completed(sdk, &dev.serial).await {
                    event(BootStage::Ready, Some(&dev.serial));
                    break Ok(dev.serial);
                }
                event(BootStage::Booting, Some(&dev.serial));
            }
            Some(dev) => event(BootStage::Booting, Some(&dev.serial)),
            None => {
                // No device yet: if the launcher has already died, there never will be one.
                if let Some(Ok(Some(status))) = child.as_mut().map(|c| c.try_wait())
                    && !status.success()
                {
                    break Err(AppError::Emulator(trf!(
                        "процесс эмулятора «{avd}» завершился ({status}). \
                             Проверьте AVD в Device Manager",
                        "the process of emulator “{avd}” has ended ({status}). Check \
                             the AVD in Device Manager"
                    )));
                }
                event(BootStage::WaitingForDevice, None);
            }
        }
        if let Err(e) = pause(cancel, EMULATOR_POLL_INTERVAL).await {
            break Err(e);
        }
    };

    // Reap the launcher whenever it exits, without tying its lifetime to ours.
    if let Some(mut child) = child {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    result
}

/// Starts an AVD from the device selector. Resolves with the serial once booted.
pub async fn start_avd(
    project: Option<String>,
    avd: String,
    on_event: Channel<BootEvent>,
) -> AppResult<String> {
    let sdk = sdk::locate_for(project.as_deref()).await?;
    boot_avd(&sdk, &avd, None, |event| {
        on_event.send(event);
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_a_phone_under_another_serial() {
        let name = "adb-R58M-vWgJpq._adb-tls-connect._tcp";
        let numbered = "adb-R58M-vWgJpq (2)._adb-tls-connect._tcp";
        assert!(same_device(name, numbered));
        assert!(same_device("192.168.1.5:39149", "192.168.1.5:41000"));
        assert!(same_device("R58M", "R58M"));
        assert!(!same_device("192.168.1.5:39149", "192.168.1.6:39149"));
        assert!(!same_device("R58M", "R58N"));
        assert!(!same_device("emulator-5554", "emulator-5556"));
    }

    #[test]
    fn parses_adb_devices_output() {
        let out = "List of devices attached\n\
                   emulator-5554          device product:sdk_gphone64_arm64 model:sdk_gphone64_arm64 device:emu64a transport_id:1\n\
                   R58M12345AB            unauthorized usb:1-1 transport_id:2\n\
                   0A1B2C3D               device usb:2-1 product:panther model:Pixel_7 device:panther transport_id:3\n\
                   emulator-5556          offline transport_id:4\n\n";
        let devices = parse_adb_devices(out);
        assert_eq!(devices.len(), 4);
        assert!(devices[0].is_emulator());
        assert_eq!(devices[0].state, DeviceState::Online);
        assert_eq!(devices[1].state, DeviceState::Unauthorized);
        assert_eq!(devices[1].model, None);
        assert_eq!(devices[2].model.as_deref(), Some("Pixel 7"));
        assert!(!devices[2].is_emulator());
        assert_eq!(devices[3].state, DeviceState::Offline);
    }

    #[test]
    fn ignores_daemon_startup_noise() {
        let out = "* daemon not running; starting now at tcp:5037\n* daemon started successfully\nList of devices attached\n\n";
        assert!(parse_adb_devices(out).is_empty());
    }

    #[test]
    fn rejects_avd_names_that_could_be_options() {
        assert!(is_valid_avd_name("Pixel_7"));
        assert!(is_valid_avd_name("Pixel_7_API_34.2-ext"));
        assert!(!is_valid_avd_name("-wipe-data"));
        assert!(!is_valid_avd_name("a b"));
        assert!(!is_valid_avd_name("INFO | something"));
        assert!(!is_valid_avd_name(""));
    }
}
