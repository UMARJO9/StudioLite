//! The network inspector: what the device sends and receives, how fast, and whether HTTPS can be
//! read.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;

use super::Model;
use super::har;
use super::viewer::Tab;
use crate::backend::android::{self, DeviceState};
use crate::backend::error::AppResult;
use crate::backend::network::device::Redirected;
use crate::backend::network::proxy::{Event, MAX_BODY, Outgoing};
use crate::backend::network::rules::{Rule, Shaping};
use crate::backend::network::trust::{self, Trust};
use crate::backend::network::{self, Session, Start};
use crate::text::events::{self, Names, Protocol};
use crate::text::highlight::Document;
use crate::text::http::{self, Body, Headers};
use crate::text::time;
use crate::text::traffic;
use crate::text::websocket;

/// Older exchanges are forgotten first.
const MAX_EXCHANGES: usize = 3000;
const MAX_KEPT_BYTES: usize = 128 * 1024 * 1024;
/// Of one WebSocket; the oldest are forgotten first.
const MAX_MESSAGES: usize = 5000;
const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
/// Remembers, between runs too, which device still sends its traffic to us.
const REDIRECTED: &str = "networkRedirected";
/// More of them, left behind by earlier recordings.
const WAITING: &str = "networkRedirectedWaiting";

#[derive(Default)]
pub struct Message {
    pub headers: Headers,
    /// The beginning of the body as it was transferred, maybe compressed.
    pub body: Vec<u8>,
    /// Everything that went over the network, with the headers.
    pub size: u64,
}

/// Fields that the user has chosen as names of events, by the address of the WebSocket.
const NAMES: &str = "socketNames";

/// One message of a WebSocket.
pub struct Note {
    pub number: u64,
    pub sent: bool,
    /// Milliseconds since 1970.
    pub time: i64,
    pub message: websocket::Message,
    pub about: events::Event,
}

#[derive(Default)]
pub struct Socket {
    pub notes: VecDeque<Note>,
    /// How many there have been, also those that are forgotten.
    pub count: u64,
    pub names: Names,
    pub(super) kept: usize,
}

impl Socket {
    pub fn get(&self, number: u64) -> Option<&Note> {
        let first = self.notes.front()?.number;
        self.notes.get(number.checked_sub(first)? as usize)
    }

    /// What has been learned since may change the names of former messages.
    fn rename(&mut self) {
        for note in &mut self.notes {
            note.about.name = self.names.name(&note.about);
        }
    }

    pub(super) fn add(&mut self, mut note: Note) {
        if self.names.learn(&note.about) {
            self.rename();
        }
        note.about.name = self.names.name(&note.about);
        self.count += 1;
        self.kept += note.message.data.len();
        self.notes.push_back(note);
        while self.notes.len() > MAX_MESSAGES
            || (self.kept > MAX_MESSAGE_BYTES && self.notes.len() > 1)
        {
            if let Some(old) = self.notes.pop_front() {
                self.kept -= old.message.data.len();
            }
        }
    }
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
    /// Some if the connection became a WebSocket.
    pub socket: Option<Socket>,
    pub error: Option<String>,
    /// The rule of the user that took the request over.
    pub rule: Option<String>,
    /// Sent from the inspector, not by an application.
    pub resent: bool,
    /// The name of the GraphQL operation, if this is one.
    pub operation: Option<String>,
    /// A stream of HTTP/2.
    pub http2: bool,
}

/// A request being changed before it is sent from the inspector.
pub struct Draft {
    pub method: String,
    pub url: String,
    /// One in a line.
    pub headers: String,
    pub body: String,
    /// A body that is not text, sent as it was.
    pub raw: Option<Vec<u8>>,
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

    /// What tells one WebSocket from another: the address without the query.
    fn socket_key(&self) -> String {
        let path = self.path.split('?').next().unwrap_or("");
        format!("{}{path}", self.host)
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
        let messages = self.socket.as_ref().map_or(0, |socket| socket.kept);
        self.request.body.len() + self.response.body.len() + messages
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

/// What of an exchange is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Request,
    Response,
    /// Number of a WebSocket message.
    Message(u64),
    /// The same message as it came.
    Bytes(u64),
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
    /// Bodies of the selected exchange.
    prepared: HashMap<(u64, Part), Prepared>,
    restoring: bool,
    /// See `NAMES`.
    socket_names: HashMap<String, String>,
    /// Answers given in place of the server, in this project.
    pub rules: Vec<Rule>,
    /// A network made worse; forgotten when the program is closed.
    pub shaping: Shaping,
    /// The next request sent from here is to be selected.
    follow: bool,
    /// Also list what other applications on the device do.
    pub show_foreign: bool,
}

const SHOW_FOREIGN: &str = "networkShowForeign";

/// Rules by project.
const RULES: &str = "networkRules";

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
            socket_names: HashMap::new(),
            rules: Vec::new(),
            shaping: Shaping::default(),
            follow: false,
            show_foreign: false,
        }
    }
}

impl Network {
    /// Requests that most likely belong to other applications: the whole device goes through the
    /// inspector. Only the application being developed trusts our certificate, so once some of
    /// its HTTPS has been read, whatever stays closed is not its own. Before that, only the
    /// servers known to serve the system are told apart.
    pub fn foreign(&self) -> HashSet<u64> {
        let read = self.exchanges.iter();
        let read = read.filter(|e| e.scheme == "https" && !e.is_opaque());
        // Some connections to a server may be closed on purpose while others are read.
        let own: HashSet<&str> = read.map(|e| e.host.as_str()).collect();
        let is_foreign = |e: &&Exchange| {
            let closed = e.is_opaque() || e.scheme == "http";
            closed
                && !own.contains(e.host.as_str())
                && ((e.is_opaque() && !own.is_empty()) || traffic::is_service(&e.host))
        };
        let foreign = self.exchanges.iter().filter(is_foreign);
        foreign.map(|e| e.id).collect()
    }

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
                    socket: None,
                    error: None,
                    rule: None,
                    resent: false,
                    operation: None,
                    http2: false,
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
            Event::Message {
                id,
                sent,
                time,
                message,
                about,
            } => {
                if let Some(exchange) = self.get_mut(base + id) {
                    let socket = exchange.socket.get_or_insert_default();
                    let before = socket.kept;
                    socket.add(Note {
                        number: socket.count,
                        sent,
                        time,
                        message,
                        about,
                    });
                    let after = socket.kept;
                    self.kept = self.kept + after - before;
                    self.forget_old();
                }
            }
            Event::Resent { id } => {
                let id = base + id;
                if let Some(exchange) = self.get_mut(id) {
                    exchange.resent = true;
                }
                // The user has just asked for it and wants to see what comes of it.
                if std::mem::take(&mut self.follow) {
                    self.select(Some(id));
                }
            }
            Event::Http2 { id } => {
                if let Some(exchange) = self.get_mut(base + id) {
                    exchange.http2 = true;
                }
            }
            Event::Trailers { id, headers } => {
                if let Some(exchange) = self.get_mut(base + id) {
                    exchange.error = traffic::grpc_error(&headers);
                    exchange.response.headers.extend(headers);
                }
            }
            Event::Ruled { id, rule } => {
                if let Some(exchange) = self.get_mut(base + id) {
                    exchange.rule = Some(rule);
                }
            }
            Event::Responded {
                id,
                at,
                status,
                headers,
            } => {
                let names = std::mem::take(&mut self.socket_names);
                if let Some(exchange) = self.get_mut(base + id) {
                    exchange.responded = Some(at);
                    exchange.status = Some(status);
                    // The whole request has usually been sent by now.
                    let request = &exchange.request;
                    if http::media_type(&request.headers).ends_with("json") {
                        exchange.operation = traffic::graphql_operation(&request.body);
                    }
                    if websocket::is_websocket(status, &headers) {
                        let chosen = names.get(&exchange.socket_key()).cloned();
                        exchange.socket = Some(Socket {
                            names: Names::new(chosen),
                            ..Default::default()
                        });
                    }
                    // A gRPC call that fails at once says so in its first headers.
                    exchange.error = traffic::grpc_error(&headers);
                    exchange.response.headers = headers;
                }
                self.socket_names = names;
            }
            Event::Finished { id, at, error } => {
                if let Some(exchange) = self.get_mut(base + id) {
                    exchange.finished = Some(at);
                    // A gRPC call may have told how it failed already.
                    if error.is_some() {
                        exchange.error = error;
                    }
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

    /// Shows what was read from a file in place of what is there.
    fn load(&mut self, exchanges: Vec<Exchange>) {
        self.clear();
        self.kept = exchanges.iter().map(Exchange::kept).sum();
        self.last_id = exchanges.last().map_or(self.last_id, |last| last.id);
        self.exchanges = exchanges.into();
        self.forget_old();
    }

    /// Whether a body is ready to be shown.
    pub fn has_body(&self, id: u64, part: Part) -> bool {
        let known = self.prepared.get(&(id, part));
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
                exchange.error = Some(tr!("запись остановлена", "recording is stopped").into());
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

fn bytes_view(bytes: &[u8]) -> View {
    View::Text {
        name: "body.bin",
        document: Document::new("body.txt", &http::hex_table(bytes)),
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
            Err(_) => View::Note(
                tr!(
                    "Не удалось показать это изображение",
                    "Could not show this image"
                )
                .into(),
            ),
        },
        Body::Packed(encoding) => View::Note(trf!(
            "Сжатие «{encoding}» не поддерживается",
            "The “{encoding}” compression is not supported"
        )),
    }
}

impl Model {
    pub fn open_network(&mut self) {
        self.network.open = true;
        self.network.socket_names = self.setting(NAMES).unwrap_or_default();
        self.viewer.active = Tab::Network;
        self.check_trust();
    }

    /// Writes the exchanges with these ids to a HAR file the user chooses.
    pub fn save_har(&mut self, ids: &[u64]) {
        let exchanges = ids.iter().filter_map(|id| self.network.get(*id));
        let har = har::export(exchanges);
        let count = har["log"]["entries"].as_array().map_or(0, Vec::len);
        if count == 0 {
            let text = tr!(
                "Сохранять нечего: в списке нет запросов с видимым содержимым",
                "Nothing to save: no request in the list has visible content"
            );
            return self.toasts.warning(text.to_string());
        }
        let name = format!(
            "studiolite-{}.har",
            time::iso(time::now_ms())[..10].replace('-', "")
        );
        let dialog = rfd::AsyncFileDialog::new()
            .set_title(tr!("Сохранить запись", "Save the recording"))
            .add_filter("HAR", &["har"])
            .set_file_name(name);
        let work = async move {
            let file = dialog.save_file().await?;
            let text = serde_json::to_vec_pretty(&har).unwrap_or_default();
            Some((file.write(&text).await, file.path().to_path_buf()))
        };
        self.jobs.spawn(work, move |model, result| match result {
            Some((Ok(()), path)) => {
                let text = trf!(
                    "Запросов сохранено: {count} — {}",
                    "Requests saved: {count} — {}",
                    path.display()
                );
                model.toasts.success(text);
            }
            Some((Err(e), _)) => model
                .toasts
                .error(tr!("Сохранение записи", "Saving the recording"), e),
            None => {}
        });
    }

    /// Why a file cannot be opened in the inspector right now.
    pub fn open_har_blocked(&self) -> Option<&'static str> {
        match self.network.state {
            State::Off => None,
            _ => Some(tr!("Сначала остановите запись", "Stop the recording first")),
        }
    }

    /// Shows a HAR file in place of the list.
    pub fn open_har(&mut self) {
        if self.open_har_blocked().is_some() {
            return;
        }
        let dialog = rfd::AsyncFileDialog::new()
            .set_title(tr!("Открыть запись", "Open a recording"))
            .add_filter("HAR", &["har", "json"]);
        let first_id = self.network.last_id + 1;
        let work = async move {
            let file = dialog.pick_file().await?;
            let bytes = file.read().await;
            let read = move || {
                let har: serde_json::Value = serde_json::from_slice(&bytes)
                    .map_err(|e| trf!("это не HAR-файл: {e}", "this is not a HAR file: {e}"))?;
                Ok(har::import(&har, first_id, MAX_EXCHANGES)?)
            };
            let exchanges: Result<Vec<Exchange>, String> = tokio::task::spawn_blocking(read)
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            Some((exchanges, file.file_name()))
        };
        self.jobs.spawn(work, |model, result| match result {
            Some((Ok(exchanges), name)) if model.network.state == State::Off => {
                let text = trf!(
                    "Открыто запросов: {} — {name}",
                    "Requests opened: {} — {name}",
                    exchanges.len()
                );
                model.network.load(exchanges);
                model.toasts.success(text);
            }
            Some((Ok(_), _)) => {}
            Some((Err(e), _)) => model
                .toasts
                .error(tr!("Открытие записи", "Opening the recording"), e),
            None => {}
        });
    }

    /// Writes the body of a request or a response, uncompressed, to a file the user chooses.
    pub fn save_body(&mut self, id: u64, sent: bool) {
        let Some(exchange) = self.network.get(id) else {
            return;
        };
        let message = exchange.message(sent);
        let bytes = http::decoded_body(&message.headers, &message.body);
        // The last part of the address, with what the content is as the extension.
        let path = exchange.path.split('?').next().unwrap_or("");
        let last = path
            .rsplit('/')
            .find(|part| !part.is_empty())
            .unwrap_or("body");
        let safe = |c: char| c.is_alphanumeric() || "._-".contains(c);
        let mut name: String = last.chars().filter(|c| safe(*c)).take(80).collect();
        let kind = http::short_type(&message.headers);
        let is_word = !kind.is_empty() && kind.chars().all(|c| c.is_ascii_alphanumeric());
        if !name.contains('.') && is_word {
            name = format!(
                "{name}.{}",
                if kind == "plain" {
                    "txt"
                } else {
                    kind.as_str()
                }
            );
        }
        let dialog = rfd::AsyncFileDialog::new()
            .set_title(tr!("Сохранить тело", "Save the body"))
            .set_file_name(name);
        let work = async move {
            let file = dialog.save_file().await?;
            Some((file.write(&bytes).await, file.path().to_path_buf()))
        };
        self.jobs.spawn(work, |model, result| match result {
            Some((Ok(()), path)) => {
                model
                    .toasts
                    .success(trf!("Сохранено: {}", "Saved: {}", path.display()))
            }
            Some((Err(e), _)) => model
                .toasts
                .error(tr!("Сохранение тела", "Saving the body"), e),
            None => {}
        });
    }

    pub(super) fn restore_network(&mut self) {
        self.network.show_foreign = self.setting(SHOW_FOREIGN) == Some(true);
    }

    pub fn show_foreign(&mut self, show: bool) {
        self.network.show_foreign = show;
        self.save_setting(SHOW_FOREIGN, show);
    }

    /// Why a request cannot be sent from the inspector right now.
    pub fn resend_blocked(&self) -> Option<&'static str> {
        match self.network.state {
            State::On => None,
            _ => Some(tr!(
                "Сначала начните запись: запрос идёт через инспектор",
                "Start recording first: the request goes through the inspector"
            )),
        }
    }

    /// The request of an exchange, ready to be changed.
    pub fn draft_of(&self, id: u64) -> Option<Draft> {
        let exchange = self.network.get(id)?;
        let request = &exchange.request;
        let text = match http::readable(&request.headers, &request.body) {
            Body::Empty => Some(String::new()),
            Body::Text { text, .. } => Some(text),
            _ => None,
        };
        // What is typed is not compressed, whatever the request was.
        let dropped = |name: &str| {
            let name = name.to_ascii_lowercase();
            let own = ["host", "content-length", "transfer-encoding", "connection"];
            own.contains(&name.as_str()) || (text.is_some() && name == "content-encoding")
        };
        let headers = request.headers.iter().filter(|(name, _)| !dropped(name));
        let headers: Vec<String> = headers
            .map(|(name, value)| format!("{name}: {value}"))
            .collect();
        Some(Draft {
            method: exchange.method.clone(),
            url: exchange.url(),
            headers: headers.join("\n"),
            raw: text.is_none().then(|| request.body.clone()),
            body: text.unwrap_or_default(),
        })
    }

    /// Sends the request of an exchange once more, as it was.
    pub fn resend(&mut self, id: u64) {
        let Some(exchange) = self.network.get(id) else {
            return;
        };
        if http::media_type(&exchange.request.headers).starts_with("application/grpc") {
            let text = tr!(
                "Вызов gRPC повторить нельзя: он идёт по HTTP/2",
                "A gRPC call cannot be resent: it uses HTTP/2"
            );
            return self.toasts.warning(text.to_string());
        }
        if exchange.request.body.len() as u64 >= MAX_BODY {
            let text = tr!(
                "Тело запроса больше 2 МБ и сохранено не целиком: повторить нельзя",
                "The request body is larger than 2 MB and was not kept in full: it cannot \
                 be resent"
            );
            return self.toasts.warning(text.to_string());
        }
        let request = Outgoing {
            method: exchange.method.clone(),
            url: exchange.url(),
            headers: exchange.request.headers.clone(),
            body: exchange.request.body.clone(),
        };
        self.send_outgoing(request);
    }

    pub fn send_request(&mut self, draft: Draft) {
        let request = Outgoing {
            method: draft.method,
            url: draft.url,
            headers: http::typed_headers(&draft.headers),
            body: draft.raw.unwrap_or_else(|| draft.body.into_bytes()),
        };
        self.send_outgoing(request);
    }

    fn send_outgoing(&mut self, request: Outgoing) {
        if let Some(reason) = self.resend_blocked() {
            return self.toasts.warning(reason.to_string());
        }
        let Some(session) = &self.network.session else {
            return;
        };
        let proxy = session.proxy();
        self.network.follow = true;
        let work = async move { proxy.send(request).await };
        self.jobs.spawn(work, |model, result| {
            if let Err(reason) = result {
                model.network.follow = false;
                model
                    .toasts
                    .error(tr!("Повтор запроса", "Resending the request"), reason);
            }
        });
    }

    /// The rules made for the open project.
    pub(super) fn load_rules(&mut self) {
        let all: HashMap<String, Vec<Rule>> = self.setting(RULES).unwrap_or_default();
        let own = self.project.path().and_then(|path| all.get(path));
        self.network.rules = own.cloned().unwrap_or_default();
        if let Some(session) = &self.network.session {
            session.set_rules(self.network.rules.clone());
        }
    }

    /// Takes effect at once, for the requests that come next.
    pub fn set_rules(&mut self, rules: Vec<Rule>) {
        if let Some(project) = self.project.path().map(String::from) {
            let mut all: HashMap<String, Vec<Rule>> = self.setting(RULES).unwrap_or_default();
            all.insert(project, rules.clone());
            self.save_setting(RULES, &all);
        }
        if let Some(session) = &self.network.session {
            session.set_rules(rules.clone());
        }
        self.network.rules = rules;
    }

    pub fn set_shaping(&mut self, shaping: Shaping) {
        self.network.shaping = shaping;
        if let Some(session) = &self.network.session {
            session.set_shaping(shaping);
        }
    }

    /// Takes this field as the name of events in this WebSocket from now on, or guesses again.
    pub fn name_events_by(&mut self, id: u64, path: Option<String>) {
        let Some(key) = self.network.get(id).map(Exchange::socket_key) else {
            return;
        };
        match &path {
            Some(path) => self.network.socket_names.insert(key.clone(), path.clone()),
            None => self.network.socket_names.remove(&key),
        };
        // The application may have connected more than once.
        for exchange in &mut self.network.exchanges {
            if exchange.socket_key() == key
                && let Some(socket) = &mut exchange.socket
            {
                socket.names.choose(path.clone());
                socket.rename();
            }
        }
        self.save_setting(NAMES, &self.network.socket_names);
    }

    /// The device must not go on sending its traffic here unseen, so closing also stops.
    pub fn close_network(&mut self) {
        self.network.open = false;
        self.stop_network();
    }

    /// Why recording cannot start, or None if it can.
    pub fn network_blocked(&self) -> Option<&'static str> {
        match self.devices.selected().map(|device| device.state) {
            None => Some(tr!("Выберите устройство", "Choose a device")),
            Some(DeviceState::Stopped) => Some(tr!(
                "Сначала запустите эмулятор",
                "Start the emulator first"
            )),
            Some(DeviceState::Unauthorized) => Some(tr!(
                "Подтвердите отладку по USB на устройстве",
                "Allow USB debugging on the device"
            )),
            Some(DeviceState::Offline) => {
                Some(tr!("Устройство не в сети", "The device is offline"))
            }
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
        // Another phone may still be waiting for its settings: its record must not be lost.
        if let Some(owed) = self.setting::<Redirected>(REDIRECTED)
            && owed.serial != serial
        {
            let mut waiting = self.waiting_devices();
            waiting.retain(|other| other.serial != owed.serial);
            waiting.push(owed);
            self.save_setting(WAITING, &waiting);
        }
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
            rules: self.network.rules.clone(),
            shaping: self.network.shaping,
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
                    model
                        .toasts
                        .error(tr!("Инспектор сети", "Network inspector"), e);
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
                self.toasts.warning(tr!(
                    "Не удалось вернуть настройки сети на устройстве. Подключите его снова — \
                     StudioLite вернёт их сам",
                    "Could not restore the network settings on the device. Connect it \
                         again and StudioLite will restore them"
                ));
            }
        }
    }

    /// Devices that were out of reach when another one was recorded.
    fn waiting_devices(&self) -> Vec<Redirected> {
        self.setting(WAITING).unwrap_or_default()
    }

    /// Cleans up a device that was out of reach, or a former run that was killed.
    pub(super) fn restore_redirected(&mut self) {
        if self.network.state != State::Off || self.network.restoring {
            return;
        }
        // Over Wi-Fi the phone may have come back under another serial.
        let now = |redirected: &Redirected| {
            let online = self
                .devices
                .list
                .iter()
                .filter(|d| d.state == DeviceState::Online);
            let mut serials = online.filter_map(|device| device.serial.as_ref());
            serials.find(|serial| android::same_device(serial, &redirected.serial))
        };
        let last = self.setting::<Redirected>(REDIRECTED);
        let mut owed = last.into_iter().chain(self.waiting_devices());
        let found = owed.find_map(|redirected| Some((now(&redirected)?.clone(), redirected)));
        let Some((current, redirected)) = found else {
            return;
        };
        self.network.restoring = true;
        let serial = redirected.serial.clone();
        // The settings are touched only if they are still the ones left by StudioLite.
        let reachable = Redirected {
            serial: current,
            ..redirected
        };
        let work = network::restore(self.sdk_project(), reachable);
        self.jobs.spawn(work, move |model, result| {
            model.network.restoring = false;
            match result {
                Ok(()) => {
                    let last = model.setting::<Redirected>(REDIRECTED);
                    if last.is_some_and(|last| last.serial == serial) {
                        model.save_setting(REDIRECTED, None::<Redirected>);
                    }
                    let mut waiting = model.waiting_devices();
                    waiting.retain(|other| other.serial != serial);
                    model.save_setting(WAITING, &waiting);
                    model.toasts.info(tr!(
                        "Настройки сети на устройстве возвращены",
                        "The network settings on the device are restored"
                    ));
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
        let work = trust::check(
            project.clone(),
            self.build_config().folder,
            self.data_dir.clone(),
        );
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
        let work = trust::install(project, self.build_config().folder, self.data_dir.clone());
        self.jobs.spawn(work, |model, result| {
            model.network.installing = false;
            match result {
                Ok(()) => model.toasts.success(tr!(
                    "Готово. Запустите приложение через Run, чтобы увидеть HTTPS",
                    "Done. Start the app with Run to see HTTPS"
                )),
                Err(e) => model
                    .toasts
                    .error(tr!("HTTPS в инспекторе", "HTTPS in the inspector"), e),
            }
            model.check_trust();
            model.refresh_tree();
            model.refresh_git_status();
        });
    }

    /// A body of an exchange as it can be shown. None while it is being prepared.
    pub fn network_body(&mut self, id: u64, part: Part) -> Option<Arc<View>> {
        let exchange = self.network.get(id)?;
        let note = |number| exchange.socket.as_ref()?.get(number);
        let size = match part {
            Part::Request => exchange.request.body.len(),
            Part::Response => exchange.response.body.len(),
            Part::Message(number) | Part::Bytes(number) => note(number)?.message.data.len(),
        };
        let known = self.network.prepared.get(&(id, part));
        let stale = known.is_none_or(|known| known.size != size && !known.busy);
        if stale {
            let prepare: Box<dyn FnOnce() -> View + Send> = match part {
                Part::Request | Part::Response => {
                    let message = exchange.message(part == Part::Request);
                    let (headers, bytes) = (message.headers.clone(), message.body.clone());
                    Box::new(move || view(&headers, &bytes))
                }
                Part::Message(number) => {
                    let message = note(number)?.message.clone();
                    let protocol = Protocol::new(&exchange.path, &exchange.response.headers);
                    Box::new(move || match events::content(&message, protocol) {
                        Some(text) => view(&Headers::new(), text.as_bytes()),
                        None => bytes_view(&message.data),
                    })
                }
                Part::Bytes(number) => {
                    let data = note(number)?.message.data.clone();
                    Box::new(move || bytes_view(&data))
                }
            };
            let entry = Prepared {
                size,
                view: known.and_then(|known| known.view.clone()),
                busy: true,
            };
            self.network.prepared.insert((id, part), entry);
            self.jobs.spawn_blocking(prepare, move |model, view| {
                // Another exchange may have been selected meanwhile.
                if let Some(known) = model.network.prepared.get_mut(&(id, part)) {
                    known.busy = false;
                    known.view = Some(Arc::new(view));
                }
            });
        }
        self.network.prepared.get(&(id, part))?.view.clone()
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
    fn keeps_the_latest_messages() {
        let mut network = Network::default();
        start(&mut network, 0, 1);
        let size = MAX_MESSAGE_BYTES / 4;
        let add = |network: &mut Network, size: usize| {
            let message = websocket::Message {
                kind: websocket::Kind::Text,
                data: vec![b'a'; size],
                size: size as u64,
            };
            let (id, sent, time, about) = (1, false, 0, Default::default());
            network.receive(
                0,
                Event::Message {
                    id,
                    sent,
                    time,
                    message,
                    about,
                },
            );
        };
        for _ in 0..5 {
            add(&mut network, size);
        }
        let socket = |network: &Network| {
            let socket = network.exchanges[0].socket.as_ref().unwrap();
            assert!(socket.get(0).is_none());
            assert_eq!(
                socket.get(socket.count - 1).unwrap().number + 1,
                socket.count
            );
            (socket.notes.len(), socket.count)
        };
        assert_eq!((socket(&network), network.kept), ((4, 5), size * 4));
        for _ in 0..MAX_MESSAGES {
            add(&mut network, 1);
        }
        assert_eq!(socket(&network), (MAX_MESSAGES, MAX_MESSAGES as u64 + 5));
        assert_eq!(network.kept, MAX_MESSAGES);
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
