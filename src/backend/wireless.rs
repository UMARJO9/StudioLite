//! Phones over Wi-Fi: finding them, pairing and connecting, all through adb.
//!
//! A phone that waits for pairing announces itself in the local network. With a QR code the
//! phone takes the name and the password from the picture; otherwise it shows a code itself.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::backend::android::{self, Device, DeviceState};
use crate::backend::config::ADB_TIMEOUT;
use crate::backend::error::{AppError, AppResult};
use crate::backend::events::Channel;
use crate::backend::process::{TaskHandle, command, run_capture};
use crate::backend::sdk::{self, Sdk};

const POLL_INTERVAL: Duration = Duration::from_millis(1000);
/// The person at the phone may have to confirm something first.
const PAIR_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a paired phone gets to appear.
const APPEAR_TIMEOUT: Duration = Duration::from_secs(20);
/// adb connects to paired phones itself; only after this long it is asked to.
const OWN_CONNECT: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    /// Waits for a code or has scanned one.
    Pairing,
    /// Can be connected to by a computer it is paired with.
    Connect,
}

/// What a phone announces in the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    pub kind: ServiceKind,
    /// `192.168.1.86:37313`
    pub address: String,
}

/// Reads the output of `adb mdns services`.
fn parse_services(output: &str) -> Vec<Service> {
    let service = |line: &str| {
        let mut fields = line.split('\t').map(str::trim);
        let name = fields.next()?.to_string();
        let kind = match fields.next()?.trim_end_matches('.') {
            "_adb-tls-pairing._tcp" => ServiceKind::Pairing,
            "_adb-tls-connect._tcp" => ServiceKind::Connect,
            _ => return None,
        };
        let address = fields.next()?.to_string();
        Some(Service {
            name,
            kind,
            address,
        })
    };
    output.lines().filter_map(service).collect()
}

/// Runs adb and returns what it has said. Failures of `pair` and `connect` are in the text:
/// the exit code is often zero.
async fn adb(sdk: &Sdk, args: &[&str], timeout: Duration) -> AppResult<(bool, String)> {
    let mut cmd = command(&sdk.adb);
    cmd.args(args);
    let out = run_capture(cmd, "adb", timeout).await?;
    let text = [out.stdout, out.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    // The first call may start the server, which is announced with asterisks.
    let lines = text.lines().filter(|line| !line.starts_with('*'));
    let text = lines.collect::<Vec<_>>().join("\n").trim().to_string();
    Ok((out.status.success(), text))
}

async fn services(sdk: &Sdk) -> AppResult<Vec<Service>> {
    let (ok, text) = adb(sdk, &["mdns", "services"], ADB_TIMEOUT).await?;
    if ok {
        Ok(parse_services(&text))
    } else {
        // Programs of 2020 and before do not know the command and print their whole manual.
        let line = text
            .lines()
            .next()
            .unwrap_or(tr!("нет ответа", "no response"));
        Err(AppError::Adb(line.to_string()))
    }
}

/// Reports which phones are seen in the network until cancelled.
pub async fn watch(
    project: Option<String>,
    cancel: Arc<TaskHandle>,
    found: Channel<Result<Vec<Service>, String>>,
) {
    let sdk = match sdk::locate_for(project.as_deref()).await {
        Ok(sdk) => sdk,
        Err(e) => return found.send(Err(e.to_string())),
    };
    if let Ok((_, text)) = adb(&sdk, &["mdns", "check"], ADB_TIMEOUT).await
        && text.contains("unavailable")
    {
        return found.send(Err(tr!(
            "adb не может искать устройства в сети",
            "adb cannot look for devices on the network"
        )
        .into()));
    }
    let mut last = None;
    while !cancel.is_cancelled() {
        let now = services(&sdk).await.map_err(|e| e.to_string());
        // The window is redrawn for each message.
        if last.as_ref() != Some(&now) {
            found.send(now.clone());
            last = Some(now);
        }
        if android::pause(Some(&cancel), POLL_INTERVAL).await.is_err() {
            break;
        }
    }
}

/// Checks what the user has typed as `address:port`; a missing port is `default`, if any.
pub fn address(text: &str, default: Option<u16>) -> Result<String, &'static str> {
    let text = text.trim();
    let (host, port) = match text.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok().filter(|port| *port > 0)),
        None => (text, default),
    };
    let allowed = |c: char| c.is_ascii_alphanumeric() || ".-_:[]%".contains(c);
    if host.is_empty() || host.starts_with('-') || !host.chars().all(allowed) {
        return Err(tr!(
            "Введите адрес с экрана телефона, например 192.168.1.86:37313",
            "Enter the address from the phone's screen, for example 192.168.1.86:37313"
        ));
    }
    match port {
        Some(port) => Ok(format!("{host}:{port}")),
        None => Err(tr!(
            "После адреса нужен порт: 192.168.1.86:37313",
            "The address needs a port: 192.168.1.86:37313"
        )),
    }
}

/// The six digits, however they are grouped.
pub fn code(text: &str) -> Option<String> {
    let code: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    (code.len() == 6 && code.chars().all(|c| c.is_ascii_digit())).then_some(code)
}

/// The permanent name of a phone: `adb-R58M123ABC-vWgJpq` in `[guid=…]`.
fn guid(answer: &str) -> Option<&str> {
    let (_, rest) = answer.split_once("[guid=")?;
    let (guid, _) = rest.split_once(']')?;
    (!guid.is_empty()).then_some(guid)
}

/// Pairs with a phone and waits until it is connected.
pub async fn pair(project: Option<String>, address: String, secret: String) -> AppResult<Device> {
    let sdk = sdk::locate_for(project.as_deref()).await?;
    let (_, text) = adb(&sdk, &["pair", &address, &secret], PAIR_TIMEOUT).await?;
    if !text.contains("Successfully paired") {
        return Err(AppError::Wireless(if text.contains("Wrong password") {
            tr!(
                "телефон не принял код. Он одноразовый: откройте на телефоне новый",
                "the phone did not accept the code. Each code works once: open a new one on \
                 the phone"
            )
            .into()
        } else {
            trf!(
                "телефон {address} не ответил. Возможно, на нём закрыли окно с кодом ({text})",
                "phone {address} did not respond. The window with the code may have been \
                 closed on it ({text})"
            )
        }));
    }
    let guid = guid(&text).map(String::from);
    let host = address
        .rsplit_once(':')
        .map_or("", |(host, _)| host)
        .to_string();
    let started = Instant::now();
    let mut connected = None;
    while started.elapsed() < APPEAR_TIMEOUT {
        let devices = android::connected(&sdk).await?;
        let is_it = |device: &&Device| {
            let named = guid.as_ref().is_some_and(|g| device.id.starts_with(g));
            named || connected.as_ref() == Some(&device.id)
        };
        let online = |device: &&Device| device.state == DeviceState::Online;
        if let Some(device) = devices.iter().filter(is_it).find(online) {
            return Ok(device.clone());
        }
        if started.elapsed() > OWN_CONNECT && connected.is_none() {
            let found = services(&sdk).await.unwrap_or_default();
            let service = found.into_iter().find(|service| {
                service.kind == ServiceKind::Connect
                    && match &guid {
                        Some(guid) => service.name == *guid,
                        None => service.address.starts_with(&format!("{host}:")),
                    }
            });
            if let Some(service) = service
                && connect_to(&sdk, &service.address).await.is_ok()
            {
                connected = Some(service.address);
            }
        }
        android::pause(None, Duration::from_millis(500)).await?;
    }
    Err(AppError::Wireless(
        tr!(
            "код принят, но телефон не подключился. Введите на вкладке «По адресу» адрес \
         с экрана «Отладка по Wi‑Fi»",
            "the code was accepted, but the phone did not connect. On the “By address” tab, \
             enter the address from the “Wireless debugging” screen"
        )
        .into(),
    ))
}

async fn connect_to(sdk: &Sdk, address: &str) -> AppResult<()> {
    let (_, text) = adb(sdk, &["connect", address], PAIR_TIMEOUT).await?;
    let text = text.as_str();
    if text.starts_with("connected to") || text.starts_with("already connected") {
        return Ok(());
    }
    Err(AppError::Wireless(trf!(
        "не удалось подключиться к {address}. Телефон должен быть в той же сети и уже \
         сопряжён с этим компьютером ({text})",
        "could not connect to {address}. The phone must be on the same network and \
             already paired with this computer ({text})"
    )))
}

/// Connects to a phone that is paired already or listens without pairing (`adb tcpip`).
pub async fn connect(project: Option<String>, address: String) -> AppResult<Device> {
    let sdk = sdk::locate_for(project.as_deref()).await?;
    connect_to(&sdk, &address).await?;
    let started = Instant::now();
    loop {
        let devices = android::connected(&sdk).await?;
        let device = devices.into_iter().find(|device| device.id == address);
        match device {
            // One that asks for permission on its screen is shown in the list as such.
            Some(device) if device.state != DeviceState::Offline => return Ok(device),
            _ if started.elapsed() > Duration::from_secs(8) => {
                let text = trf!(
                    "{address} подключился, но не отвечает",
                    "{address} has connected but does not respond"
                );
                return Err(AppError::Wireless(text));
            }
            _ => android::pause(None, Duration::from_millis(400)).await?,
        }
    }
}

/// What a QR code tells the phone.
#[derive(Clone)]
pub struct Invitation {
    /// The name under which the phone will announce itself.
    pub service: String,
    pub password: String,
}

impl Invitation {
    pub fn new() -> AppResult<Self> {
        let random = |count: usize| {
            const LETTERS: &[u8; 64] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
            let mut bytes = vec![0; count];
            getrandom::fill(&mut bytes).map_err(|e| AppError::Wireless(e.to_string()))?;
            let letter = |byte: &u8| char::from(LETTERS[usize::from(byte % 64)]);
            AppResult::Ok(bytes.iter().map(letter).collect::<String>())
        };
        Ok(Self {
            service: format!("studio-{}", random(10)?),
            password: random(12)?,
        })
    }

    /// The text Android expects in the picture.
    pub fn text(&self) -> String {
        format!("WIFI:T:ADB;S:{};P:{};;", self.service, self.password)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_adb_says() {
        // Older versions end the type with a dot.
        let output = "List of discovered mdns services\n\
            adb-R58M123ABC-vWgJpq\t_adb-tls-connect._tcp\t192.168.1.86:39149\n\
            studio-Test123\t_adb-tls-pairing._tcp.\t192.168.1.86:37313\n\
            other\t_adb._tcp\t192.168.1.9:5555\n\n";
        let found = parse_services(output);
        let short: Vec<_> = found
            .iter()
            .map(|s| (s.name.as_str(), s.kind, s.address.as_str()))
            .collect();
        assert_eq!(
            short,
            [
                (
                    "adb-R58M123ABC-vWgJpq",
                    ServiceKind::Connect,
                    "192.168.1.86:39149"
                ),
                ("studio-Test123", ServiceKind::Pairing, "192.168.1.86:37313"),
            ]
        );
        let answer = "Successfully paired to 192.168.1.86:37313 [guid=adb-R58M-vWgJpq]";
        assert_eq!(guid(answer), Some("adb-R58M-vWgJpq"));
        assert_eq!(guid("Successfully paired to x"), None);
    }

    #[test]
    fn checks_what_is_typed() {
        assert_eq!(address(" 10.0.0.2:4000 ", None).unwrap(), "10.0.0.2:4000");
        assert_eq!(address("10.0.0.2", Some(5555)).unwrap(), "10.0.0.2:5555");
        for wrong in [
            "",
            "10.0.0.2",
            "10.0.0.2:x",
            "10.0.0.2:0",
            "-s:1",
            "a b:1",
            ":5",
        ] {
            assert!(address(wrong, None).is_err(), "{wrong}");
        }
        assert_eq!(code(" 123 456 ").as_deref(), Some("123456"));
        assert_eq!((code("12345"), code("12345a")), (None, None));
    }

    #[test]
    fn invitations_differ() {
        let [a, b] = [Invitation::new().unwrap(), Invitation::new().unwrap()];
        assert!(a.service != b.service && a.password != b.password);
        let text = a.text();
        assert!(text.starts_with("WIFI:T:ADB;S:studio-") && text.ends_with(";;"));
        assert_eq!(text.matches(';').count(), 4);
    }
}
