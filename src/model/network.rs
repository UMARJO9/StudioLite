//! The network inspector: what the device sends and receives, how fast, and whether HTTPS can be
//! read.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;

use super::Model;
use super::viewer::Tab;
use crate::backend::android::DeviceState;
use crate::backend::error::AppResult;
use crate::backend::network::device::Redirected;
use crate::backend::network::proxy::Event;
use crate::backend::network::trust::{self, Trust};
use crate::backend::network::{self, Session, Start};
use crate::text::highlight::Document;
use crate::text::http::{self, Body, Headers};
use crate::text::time;

/// Older exchanges are forgotten first.
const MAX_EXCHANGES: usize = 3000;
const MAX_KEPT_BYTES: usize = 128 * 1024 * 1024;
/// Remembers, between runs too, which device still sends its traffic to us.
const REDIRECTED: &str = "networkRedirected";

#[derive(Default)]
pub struct Message {
    pub headers: Headers,
    /// The beginning of the body as it was transferred, maybe compressed.
    pub body: Vec<u8>,
    /// Everything that went over the network, with the headers.
    pub size: u64,
}

pub struct Exchange {
    pub id: u64,
    pub method: String,
    pub scheme: &'static str,
    pub host: String,
    pub path: String,
    /// Milliseconds since 1970.
    pub time: i64,
    pub started: Instant,
    pub responded: Option<Instant>,
    pub finished: Option<Instant>,
    pub status: Option<u16>,
    pub request: Message,
    pub response: Message,
    pub error: Option<String>,
}

impl Exchange {
    /// Only the encrypted connection is seen, not what is in it.
    pub fn is_opaque(&self) -> bool {
        self.method == "CONNECT"
    }

    pub fn is_failed(&self) -> bool {
        self.status.is_some_and(|status| status >= 400)
            || (self.error.is_some() && !self.is_opaque())
    }

    pub fn url(&self) -> String {
        format!("{}://{}{}", self.scheme, self.host, self.path)
    }

    /// Until the end or, if there is none yet, until now.
    pub fn duration(&self) -> Duration {
        let end = self.finished.unwrap_or_else(Instant::now);
        end.saturating_duration_since(self.started)
    }

    pub fn message(&self, sent: bool) -> &Message {
        if sent { &self.request } else { &self.response }
    }

    fn kept(&self) -> usize {
        self.request.body.len() + self.response.body.len()
    }

    /// The request for a terminal.
    pub fn curl(&self) -> String {
        let body = match http::readable(&self.request.headers, &self.request.body) {
            Body::Empty => None,
            _ => std::str::from_utf8(&self.request.body).ok(),
        };
        http::curl(&self.method, &self.url(), &self.request.headers, body)
    }
}

/// Bytes in each half of a second of the last minute.
pub struct Speed {
    /// Sent and received, the latest last.
    pub slots: VecDeque<[u64; 2]>,
    since: Instant,
}

impl Speed {
    pub const SLOTS: usize = 120;
    pub const SLOT: Duration = Duration::from_millis(500);

    fn new(now: Instant) -> Self {
        Self {
            slots: VecDeque::from([[0; 2]; Self::SLOTS]),
            since: now,
        }
    }

    /// Moves on to the current moment.
    pub fn advance(&mut self, now: Instant) {
        let passed = now.saturating_duration_since(self.since);
        let slots = (passed.as_millis() / Self::SLOT.as_millis()) as u32;
        for _ in 0..slots.min(Self::SLOTS as u32) {
            self.slots.pop_front();
            self.slots.push_back([0; 2]);
        }
        self.since += Self::SLOT * slots;
    }

    fn add(&mut self, now: Instant, sent: bool, size: u64) {
        self.advance(now);
        if let Some(last) = self.slots.back_mut() {
            last[usize::from(!sent)] += size;
        }
    }

    /// Bytes per second over the last full second.
    pub fn current(&self) -> [u64; 2] {
        let mut sum = [0; 2];
        for slot in self.slots.iter().rev().skip(1).take(2) {
            sum[0] += slot[0];
            sum[1] += slot[1];
        }
        sum
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Off,
    Starting,
    On,
    Stopping,
}

/// A body ready to be shown.
pub enum View {
    Empty,
    Text {
        name: &'static str,
        document: Document,
    },
    Image(RgbaImage),
    /// Why there is nothing to see.
    Note(String),
}

struct Prepared {
    /// Of how many bytes the view was made; more may have come since.
    size: usize,
    view: Option<Arc<View>>,
    busy: bool,
}

pub struct Network {
    pub open: bool,
    pub state: State,
    /// Name of the device being recorded.
    pub device: String,
    /// The device is within reach.
    pub connected: bool,
    /// By id, which is also by time.
    pub exchanges: VecDeque<Exchange>,
    pub selected: Option<u64>,
    /// Sent and received since the list was cleared.
    pub total: [u64; 2],
    pub speed: Speed,
    /// Whether HTTPS can be read in this project. None until it is known.
    pub trust: Option<Trust>,
    pub installing: bool,
    session: Option<Session>,
    last_id: u64,
    kept: usize,
    /// Bodies of the selected exchange, by whether they were sent.
    prepared: HashMap<(u64, bool), Prepared>,
    restoring: bool,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            open: false,
            state: State::Off,
            device: String::new(),
            connected: true,
            exchanges: VecDeque::new(),
            selected: None,
            total: [0; 2],
            speed: Speed::new(Instant::now()),
            trust: None,
            installing: false,
            session: None,
            last_id: 0,
            kept: 0,
            prepared: HashMap::new(),
            restoring: false,
        }
    }
}

impl Network {
    pub fn get(&self, id: u64) -> Option<&Exchange> {
        let index = self.exchanges.binary_search_by_key(&id, |e| e.id).ok()?;
        self.exchanges.get(index)
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Exchange> {
        let index = self.exchanges.binary_search_by_key(&id, |e| e.id).ok()?;
        self.exchanges.get_mut(index)
    }

    /// Ids start anew with every recording, hence `base`.
    pub(crate) fn receive(&mut self, base: u64, event: Event) {
        match event {
            Event::Started {
                id,
                at,
                method,
                scheme,
                host,
                path,
                headers,
            } => {
                let id = base + id;
                self.last_id = self.last_id.max(id);
                let exchange = Exchange {
                    id,
                    method,
                    scheme,
                    host,
                    path,
                    time: time::now_ms() - at.elapsed().as_millis() as i64,
                    started: at,
                    responded: None,
                    finished: None,
                    status: None,
                    request: Message {
                        headers,
                        ..Default::default()
                    },
                    response: Message::default(),
                    error: None,
                };
                // Two that start at once may be reported in the other order.
                let place = self.exchanges.partition_point(|e| e.id < id);
                self.exchanges.insert(place, exchange);
                self.forget_old();
            }
            Event::Traffic {
                id,
                sent,
                size,
                data,
            } => {
                self.speed.add(Instant::now(), sent, size);
                self.total[usize::from(!sent)] += size;
                if let Some(exchange) = self.get_mut(base + id) {
                    let message = match sent {
                        true => &mut exchange.request,
                        false => &mut exchange.response,
                    };
                    message.size += size;
                    message.body.extend_from_slice(&data);
                    self.kept += data.len();
                    self.forget_old();
                }
            }
            Event::Responded {
                id,
                at,
                status,
                headers,
            } => {
                if let Some(exchange) = self.get_mut(base + id) {
                    exchange.responded = Some(at);
                    exchange.status = Some(status);
                    exchange.response.headers = headers;
                }
            }
            Event::Finished { id, at, error } => {
                if let Some(exchange) = self.get_mut(base + id) {
                    exchange.finished = Some(at);
                    exchange.error = error;
                }
            }
        }
    }

    fn forget_old(&mut self) {
        while self.exchanges.len() > MAX_EXCHANGES
            || (self.kept > MAX_KEPT_BYTES && self.exchanges.len() > 1)
        {
            let Some(old) = self.exchanges.pop_front() else {
                break;
            };
            self.kept -= old.kept();
            if self.selected == Some(old.id) {
                self.selected = None;
            }
        }
    }

    /// Whether a body is ready to be shown.
    pub fn has_body(&self, id: u64, sent: bool) -> bool {
        let known = self.prepared.get(&(id, sent));
        known.is_some_and(|known| known.view.is_some())
    }

    pub fn clear(&mut self) {
        self.exchanges.clear();
        self.kept = 0;
        self.total = [0; 2];
        self.selected = None;
        self.prepared.clear();
    }

    pub fn select(&mut self, id: Option<u64>) {
        if self.selected != id {
            self.selected = id;
            self.prepared.clear();
        }
    }

    /// Whatever was going on when the recording ended will not get an end of its own.
    fn end_all(&mut self) {
        let now = Instant::now();
        for exchange in &mut self.exchanges {
            if exchange.finished.is_none() {
                exchange.finished = Some(now);
                exchange.error = Some("запись остановлена".into());
            }
        }
    }

    /// Lets HTTPS be opened if the application trusts us, also after former refusals.
    pub(super) fn retry_https(&self) {
        if let Some(session) = &self.session {
            session.set_decrypt(self.trust == Some(Trust::Ready));
        }
    }
}

fn view(headers: &Headers, bytes: &[u8]) -> View {
    match http::readable(headers, bytes) {
        Body::Empty => View::Empty,
        Body::Text { name, text } => View::Text {
            name,
            document: Document::new(name, &text),
        },
        Body::Binary(text) => View::Text {
            name: "body.bin",
            document: Document::new("body.txt", &text),
        },
        Body::Image(bytes) => match image::load_from_memory(&bytes) {
            Ok(image) if image.width().max(image.height()) > 1600 => {
                View::Image(image.thumbnail(1600, 1600).into_rgba8())
            }
            Ok(image) => View::Image(image.into_rgba8()),
            Err(_) => View::Note("Не удалось показать это изображение".into()),
        },
        Body::Packed(encoding) => View::Note(format!("Сжатие «{encoding}» не поддерживается")),
    }
}

impl Model {
    pub fn open_network(&mut self) {
        self.network.open = true;
        self.viewer.active = Tab::Network;
        self.check_trust();
    }

    /// The device must not go on sending its traffic here unseen, so closing also stops.
    pub fn close_network(&mut self) {
        self.network.open = false;
        self.stop_network();
    }

    /// Why recording cannot start, or None if it can.
    pub fn network_blocked(&self) -> Option<&'static str> {
        match self.devices.selected().map(|device| device.state) {
            None => Some("Выберите устройство"),
            Some(DeviceState::Stopped) => Some("Сначала запустите эмулятор"),
            Some(DeviceState::Unauthorized) => Some("Подтвердите отладку по USB на устройстве"),
            Some(DeviceState::Offline) => Some("Устройство не в сети"),
            Some(DeviceState::Online) => None,
        }
    }

    pub fn start_network(&mut self) {
        if self.network.state != State::Off || self.network.restoring {
            return;
        }
        if let Some(reason) = self.network_blocked() {
            return self.toasts.warning(reason);
        }
        let Some(device) = self.devices.selected() else {
            return;
        };
        let Some(serial) = device.serial.clone() else {
            return;
        };
        self.network.device = device.name.clone();
        self.network.state = State::Starting;
        self.network.connected = true;
        let base = self.network.last_id;
        let settings = self.settings.clone();
        let options = Start {
            project: self.sdk_project(),
            serial,
            data_dir: self.data_dir.clone(),
            decrypt: self.network.trust == Some(Trust::Ready),
            events: self
                .jobs
                .channel(move |model, event| model.network.receive(base, event)),
            connected: self
                .jobs
                .channel(|model, connected| model.network.connected = connected),
            remember: Box::new(move |redirected| {
                if let Err(e) = settings.set(REDIRECTED, &Some(redirected)) {
                    eprintln!("setting {REDIRECTED}: {e}");
                }
                settings.flush();
            }),
        };
        self.jobs
            .spawn(network::start(options), |model, result| match result {
                Ok(session) => {
                    model.network.session = Some(session);
                    let stop = model.network.state == State::Stopping;
                    model.network.state = State::On;
                    // The project may have changed, or the tab may be closed already.
                    model.network.retry_https();
                    if stop {
                        model.stop_network();
                    }
                }
                Err(e) => {
                    model.network.state = State::Off;
                    model.toasts.error("Инспектор сети", e);
                    // If the device was changed halfway, this puts it back.
                    model.refresh_devices(false);
                }
            });
    }

    pub fn stop_network(&mut self) {
        match (self.network.state, self.network.session.take()) {
            (State::On, Some(session)) => {
                self.network.state = State::Stopping;
                self.jobs.spawn(session.stop(), |model, result| {
                    model.network.state = State::Off;
                    model.network.end_all();
                    model.network_restored(result);
                });
            }
            (State::Starting, _) => self.network.state = State::Stopping,
            _ => {}
        }
    }

    fn network_restored(&mut self, result: AppResult<()>) {
        match result {
            Ok(()) => self.save_setting(REDIRECTED, None::<Redirected>),
            Err(e) => {
                eprintln!("network: {e}");
                self.toasts.warning(
                    "Не удалось вернуть настройки сети на устройстве. Подключите его снова — \
                     StudioLite вернёт их сам",
                );
            }
        }
    }

    /// Cleans up a device that was out of reach, or a former run that was killed.
    pub(super) fn restore_redirected(&mut self) {
        if self.network.state != State::Off || self.network.restoring {
            return;
        }
        let Some(redirected) = self.setting::<Redirected>(REDIRECTED) else {
            return;
        };
        let online = self.devices.list.iter().any(|device| {
            device.serial.as_ref() == Some(&redirected.serial)
                && device.state == DeviceState::Online
        });
        if !online {
            return;
        }
        self.network.restoring = true;
        let work = network::restore(self.sdk_project(), redirected);
        self.jobs.spawn(work, |model, result| {
            model.network.restoring = false;
            match result {
                Ok(()) => {
                    model.save_setting(REDIRECTED, None::<Redirected>);
                    model.toasts.info("Настройки сети на устройстве возвращены");
                }
                // The next look at the devices tries again.
                Err(e) => eprintln!("network: {e}"),
            }
        });
    }

    /// Waits until the device has its settings back.
    pub(super) fn shutdown_network(&mut self) {
        if let Some(session) = self.network.session.take() {
            let result = self.jobs.runtime.block_on(session.stop());
            if result.is_ok() {
                self.save_setting(REDIRECTED, None::<Redirected>);
            }
        }
    }

    /// Looks whether debug builds of the project let HTTPS be read.
    pub(super) fn check_trust(&mut self) {
        let Some(project) = self.project.path().map(String::from) else {
            return;
        };
        // Nobody needs to know before the inspector is used.
        if !self.network.open {
            return;
        }
        let work = trust::check(project.clone(), self.data_dir.clone());
        self.jobs.spawn(work, move |model, result| {
            if model.project.path() != Some(&project) {
                return;
            }
            let trust = result.unwrap_or_else(|e| Trust::Impossible(e.to_string()));
            if model.network.trust.as_ref() != Some(&trust) {
                model.network.trust = Some(trust);
                model.network.retry_https();
            }
        });
    }

    /// Adds the files that make HTTPS readable. The user has agreed to it.
    pub fn install_trust(&mut self) {
        let Some(project) = self.project.path().map(String::from) else {
            return;
        };
        self.network.installing = true;
        let work = trust::install(project, self.data_dir.clone());
        self.jobs.spawn(work, |model, result| {
            model.network.installing = false;
            match result {
                Ok(()) => model
                    .toasts
                    .success("Готово. Запустите приложение через Run, чтобы увидеть HTTPS"),
                Err(e) => model.toasts.error("HTTPS в инспекторе", e),
            }
            model.check_trust();
            model.refresh_tree();
            model.refresh_git_status();
        });
    }

    /// A body of an exchange as it can be shown. None while it is being prepared.
    pub fn network_body(&mut self, id: u64, sent: bool) -> Option<Arc<View>> {
        let exchange = self.network.get(id)?;
        let message = exchange.message(sent);
        let size = message.body.len();
        let known = self.network.prepared.get(&(id, sent));
        let stale = known.is_none_or(|known| known.size != size && !known.busy);
        if stale {
            let (headers, bytes) = (message.headers.clone(), message.body.clone());
            let view_before = known.and_then(|known| known.view.clone());
            let entry = Prepared {
                size,
                view: view_before,
                busy: true,
            };
            self.network.prepared.insert((id, sent), entry);
            self.jobs.spawn_blocking(
                move || view(&headers, &bytes),
                move |model, view| {
                    // Another exchange may have been selected meanwhile.
                    if let Some(known) = model.network.prepared.get_mut(&(id, sent)) {
                        known.busy = false;
                        known.view = Some(Arc::new(view));
                    }
                },
            );
        }
        self.network.prepared.get(&(id, sent))?.view.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(network: &mut Network, base: u64, id: u64) {
        let event = Event::Started {
            id,
            at: Instant::now(),
            method: "GET".into(),
            scheme: "http",
            host: "x".into(),
            path: "/".into(),
            headers: Vec::new(),
        };
        network.receive(base, event);
    }

    #[test]
    fn collects_events() {
        let mut network = Network::default();
        start(&mut network, 10, 2);
        start(&mut network, 10, 1);
        let ids = |network: &Network| network.exchanges.iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids(&network), [11, 12]);
        for data in ["ab", "c"] {
            let (id, sent, size) = (1, false, 100);
            let data = data.into();
            network.receive(
                10,
                Event::Traffic {
                    id,
                    sent,
                    size,
                    data,
                },
            );
        }
        assert_eq!(network.get(11).unwrap().response.body, b"abc");
        assert_eq!((network.total, network.kept), ([0, 200], 3));
        network.select(Some(11));
        for id in 3..MAX_EXCHANGES as u64 + 2 {
            start(&mut network, 10, id);
        }
        assert_eq!(network.exchanges.len(), MAX_EXCHANGES);
        assert_eq!((network.kept, network.selected), (0, None));
        // About one that is gone.
        let (id, at, error) = (1, Instant::now(), None);
        network.receive(10, Event::Finished { id, at, error });
        network.end_all();
        assert!(network.exchanges.iter().all(|e| e.finished.is_some()));
    }

    #[test]
    fn measures_speed() {
        let start = Instant::now();
        let mut speed = Speed::new(start);
        let at = |ms| start + Duration::from_millis(ms);
        speed.add(at(100), false, 10);
        speed.add(at(600), false, 20);
        speed.add(at(700), true, 5);
        assert_eq!(speed.current(), [0, 10]);
        speed.advance(at(1000));
        assert_eq!(speed.current(), [5, 30]);
        assert_eq!(speed.slots.len(), Speed::SLOTS);
        speed.advance(at(1_000_000));
        assert!(speed.slots.iter().all(|slot| *slot == [0; 2]));
    }
}
