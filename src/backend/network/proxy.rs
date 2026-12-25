//! The proxy the device's traffic goes through. It passes everything on as it is and reports
//! what it sees. HTTPS is opened only if the application trusts the inspector's certificate;
//! otherwise the encrypted bytes are just counted.

use std::collections::HashSet;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{AlertDescription, ClientConfig, RootCertStore};
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf, ReadHalf, WriteHalf, split,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use super::certificate::{Authority, provider};
use super::rules::{Action, Rule, Shaping};
use crate::backend::error::{AppError, AppResult};
use crate::backend::events::Channel;
use crate::text::events::{self, Protocol};
use crate::text::http::{self, Chunks, Framing, Head, Headers};
use crate::text::time;
use crate::text::websocket::{self, Messages};

/// How much of each body is kept. The rest is passed on and only counted.
pub const MAX_BODY: u64 = 2 * 1024 * 1024;
const MAX_HEAD: usize = 256 * 1024;
const PIECE: usize = 16 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// In a tunnel the application speaks first, unless it is something other than HTTP.
const FIRST_BYTES_TIMEOUT: Duration = Duration::from_millis(1500);

pub enum Event {
    Started {
        id: u64,
        at: Instant,
        method: String,
        scheme: &'static str,
        /// With the port if it is not the usual one.
        host: String,
        /// With the query. Empty if only the encrypted connection is seen.
        path: String,
        headers: Headers,
    },
    Traffic {
        id: u64,
        /// From the application to the server.
        sent: bool,
        /// How much went over the network.
        size: u64,
        /// What of it belongs to the body and is kept.
        data: Vec<u8>,
    },
    /// A whole message of a WebSocket. Its bytes have been reported as traffic already.
    Message {
        id: u64,
        sent: bool,
        /// Milliseconds since 1970.
        time: i64,
        message: websocket::Message,
        about: events::Event,
    },
    /// The request was sent from the inspector, not by an application.
    Resent { id: u64 },
    /// The exchange is a stream of HTTP/2.
    Http2 { id: u64 },
    /// Headers that came after the body of the response.
    Trailers { id: u64, headers: Headers },
    /// A rule of the user has taken the request over.
    Ruled {
        id: u64,
        /// The title of the rule.
        rule: String,
    },
    Responded {
        id: u64,
        at: Instant,
        status: u16,
        headers: Headers,
    },
    Finished {
        id: u64,
        at: Instant,
        error: Option<String>,
    },
}

/// A request the user sends from the inspector.
pub struct Outgoing {
    pub method: String,
    /// Whole, with the scheme.
    pub url: String,
    pub headers: Headers,
    pub body: Vec<u8>,
}

pub struct Proxy {
    events: Channel<Event>,
    authority: Arc<Authority>,
    connector: TlsConnector,
    /// For servers that are spoken to in HTTP/2.
    connector_two: TlsConnector,
    /// Whether to open HTTPS at all.
    decrypt: AtomicBool,
    /// Hosts whose applications did not accept the certificate; they are left alone.
    refused: Mutex<HashSet<String>>,
    /// Hosts whose handshake was dropped once without a word: twice is a refusal.
    dropped: Mutex<HashSet<String>>,
    next_id: AtomicU64,
    /// On an emulator this computer has an address of its own.
    emulator: bool,
    rules: Mutex<Arc<Vec<Rule>>>,
    shaping: Mutex<Shaping>,
    /// When the next bytes may go up and down under the limit of speed.
    free_at: [Mutex<Instant>; 2],
}

fn offline() -> &'static str {
    tr!("включён режим «Нет сети»", "“No network” mode is on")
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// Gives back bytes that were read ahead before going on with the connection.
struct Replay<S> {
    first: Vec<u8>,
    at: usize,
    stream: S,
}

impl<S> Replay<S> {
    fn new(first: Vec<u8>, stream: S) -> Self {
        Self {
            first,
            at: 0,
            stream,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Replay<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let size = (self.first.len() - self.at).min(buf.remaining());
        if size > 0 {
            buf.put_slice(&self.first[self.at..self.at + size]);
            self.at += size;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Replay<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// One side of a connection with what has been read from it but not used yet.
struct Side<S> {
    reader: ReadHalf<S>,
    writer: WriteHalf<S>,
    buffer: Vec<u8>,
}

/// Reads some more. Returns false at the end. Nothing is lost if it is dropped halfway.
async fn fill<R: AsyncRead + Unpin>(reader: &mut R, buffer: &mut Vec<u8>) -> io::Result<bool> {
    buffer.reserve(PIECE);
    Ok(reader.read_buf(buffer).await? > 0)
}

fn bad(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text)
}

/// Takes the head of the next message, with the empty line. None if the connection has ended.
async fn read_head<R: AsyncRead + Unpin>(
    reader: &mut R,
    buffer: &mut Vec<u8>,
) -> io::Result<Option<Vec<u8>>> {
    let mut searched = 0;
    loop {
        // An empty line between messages means nothing.
        while searched == 0 && buffer.starts_with(b"\r\n") {
            buffer.drain(..2);
        }
        let from = usize::saturating_sub(searched, 3);
        let end = buffer[from..].windows(4).position(|w| w == b"\r\n\r\n");
        if let Some(end) = end {
            let rest = buffer.split_off(from + end + 4);
            return Ok(Some(std::mem::replace(buffer, rest)));
        }
        searched = buffer.len();
        if buffer.len() > MAX_HEAD {
            return Err(bad(tr!(
                "слишком длинные заголовки",
                "the headers are too long"
            )));
        }
        if !fill(reader, buffer).await? {
            return match buffer.is_empty() {
                true => Ok(None),
                false => Err(io::ErrorKind::UnexpectedEof.into()),
            };
        }
    }
}

/// Reports the traffic of one body, keeping only its beginning.
struct Recorder<'a> {
    proxy: &'a Proxy,
    id: u64,
    sent: bool,
    kept: u64,
}

impl Recorder<'_> {
    fn add(&mut self, size: usize, mut data: Vec<u8>) {
        data.truncate((MAX_BODY - self.kept).min(data.len() as u64) as usize);
        self.kept += data.len() as u64;
        self.proxy.events.send(Event::Traffic {
            id: self.id,
            sent: self.sent,
            size: size as u64,
            data,
        });
    }
}

/// Passes a body on as it comes.
async fn copy_body<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    buffer: &mut Vec<u8>,
    writer: &mut W,
    framing: Framing,
    recorder: &mut Recorder<'_>,
) -> io::Result<()> {
    let mut left = match framing {
        Framing::None => return Ok(()),
        Framing::Length(length) => length,
        Framing::Chunked | Framing::Close => u64::MAX,
    };
    let mut chunks = Chunks::default();
    while left > 0 {
        if buffer.is_empty() && !fill(reader, buffer).await? {
            return match framing {
                Framing::Close => Ok(()),
                _ => Err(io::ErrorKind::UnexpectedEof.into()),
            };
        }
        let mut data = Vec::new();
        let used = match framing {
            Framing::Chunked => chunks.feed(buffer, &mut data).map_err(|_| {
                bad(tr!(
                    "ошибка в разбивке тела на части",
                    "the chunked body is malformed"
                ))
            })?,
            _ => {
                let used = left.min(buffer.len() as u64) as usize;
                data.extend_from_slice(&buffer[..used]);
                used
            }
        };
        // Held before they go on, so that the end of a body is not followed by a wait.
        recorder.proxy.pace(recorder.sent, used).await;
        writer.write_all(&buffer[..used]).await?;
        writer.flush().await?;
        buffer.drain(..used);
        recorder.add(used, data);
        match framing {
            Framing::Length(_) => left -= used as u64,
            _ if chunks.done() => left = 0,
            _ => {}
        }
    }
    Ok(())
}

fn explain(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::UnexpectedEof => {
            tr!("соединение оборвалось", "the connection was cut off").into()
        }
        io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe => {
            tr!("соединение сброшено", "the connection was reset").into()
        }
        io::ErrorKind::ConnectionRefused => tr!(
            "сервер не принимает соединения",
            "the server does not accept connections"
        )
        .into(),
        io::ErrorKind::TimedOut => tr!(
            "сервер не ответил вовремя",
            "the server did not respond in time"
        )
        .into(),
        _ => error.to_string(),
    }
}

/// Where a connection goes, once it is known.
#[derive(Clone, PartialEq)]
struct Target {
    scheme: &'static str,
    host: String,
    port: u16,
}

impl Target {
    fn shown_host(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        match (self.scheme, self.port) {
            ("http", 80) | ("https", 443) => host,
            (_, port) => format!("{host}:{port}"),
        }
    }
}

/// What to do with a connection after an exchange.
enum Next {
    Continue,
    Close,
    /// Another protocol from here on. The reader is there if it is WebSocket.
    Switched(Option<Box<Sockets>>),
}

/// Finds the messages of a WebSocket in both directions.
struct Sockets {
    sent: Messages,
    received: Messages,
    protocol: Protocol,
}

impl Proxy {
    /// `extra_roots` are trusted besides the usual authorities.
    pub fn new(
        events: Channel<Event>,
        authority: Arc<Authority>,
        emulator: bool,
        extra_roots: Vec<CertificateDer<'static>>,
    ) -> AppResult<Self> {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        // Those installed by the user or the company.
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        roots.add_parsable_certificates(extra_roots);
        let mut config = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| AppError::Network(e.to_string()))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let mut config_two = config.clone();
        config_two.alpn_protocols = vec![b"h2".to_vec()];
        Ok(Self {
            events,
            authority,
            connector: TlsConnector::from(Arc::new(config)),
            connector_two: TlsConnector::from(Arc::new(config_two)),
            decrypt: AtomicBool::new(false),
            refused: Default::default(),
            dropped: Default::default(),
            next_id: AtomicU64::new(1),
            emulator,
            rules: Default::default(),
            shaping: Default::default(),
            free_at: [Mutex::new(Instant::now()), Mutex::new(Instant::now())],
        })
    }

    /// Also gives another chance to the hosts that were refused: the application may have been
    /// installed anew.
    pub fn set_decrypt(&self, decrypt: bool) {
        self.decrypt.store(decrypt, Ordering::Relaxed);
        self.refused.lock().unwrap().clear();
        self.dropped.lock().unwrap().clear();
    }

    pub fn set_rules(&self, rules: Vec<Rule>) {
        *self.rules.lock().unwrap() = Arc::new(rules);
    }

    pub fn set_shaping(&self, shaping: Shaping) {
        *self.shaping.lock().unwrap() = shaping;
    }

    fn shaping(&self) -> Shaping {
        *self.shaping.lock().unwrap()
    }

    /// Sends a request of the user's own to the server, as if an application had done it.
    /// What comes of it is reported like any other exchange.
    pub async fn send(&self, request: Outgoing) -> Result<(), String> {
        let url = http::split_url(&request.url);
        let (scheme, host, port, path) = url.ok_or(tr!(
            "адрес должен начинаться с http:// или https://",
            "the address must start with http:// or https://"
        ))?;
        let method = request.method.trim().to_ascii_uppercase();
        if method.is_empty() || !method.chars().all(|c| c.is_ascii_alphabetic()) {
            return Err(tr!(
                "метод должен быть словом, например GET",
                "the method must be a word, such as GET"
            )
            .into());
        }
        let target = Target { scheme, host, port };
        let shown = target.shown_host();
        let raw = http::build_request(&method, &shown, &path, &request.headers, &request.body);
        let connecting = async {
            let stream = self.connect(&target).await?;
            if scheme != "https" {
                return Ok(Box::new(stream) as Box<dyn Stream>);
            }
            let name = ServerName::try_from(target.host.clone());
            let name = name.map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            let secured = self.connector.connect(name, stream).await?;
            Ok(Box::new(secured) as Box<dyn Stream>)
        };
        let server = match connecting.await {
            Ok(server) => server,
            Err(error) => {
                let error: io::Error = error;
                let id = self.started(&target, &method, &path, request.headers.clone());
                self.events.send(Event::Resent { id });
                self.finished(id, Some(explain(&error)));
                return Ok(());
            }
        };
        // The usual path is taken, with a pipe in place of the application.
        let (ours, theirs) = tokio::io::duplex(4 * PIECE);
        let (mut reader, mut writer) = split(ours);
        let asking = async {
            let _ = writer.write_all(&raw).await;
            let _ = writer.flush().await;
            // Closing would look like giving up before the answer.
            std::future::pending::<()>().await
        };
        let listening = async {
            let mut piece = vec![0; PIECE];
            while matches!(reader.read(&mut piece).await, Ok(size) if size > 0) {}
        };
        let talking = async {
            tokio::select! {
                () = asking => {}
                () = listening => {}
            }
        };
        tokio::join!(
            self.serve(theirs, Some(target.clone()), Some(server), true),
            talking
        );
        Ok(())
    }

    /// The first rule for this request.
    fn rule_for(&self, method: &str, url: &str) -> Option<Rule> {
        let rules = self.rules.lock().unwrap().clone();
        rules.iter().find(|rule| rule.matches(method, url)).cloned()
    }

    /// Holds the bytes that are about to go as long as the limit of speed asks for. The limit is
    /// for all connections together, as it is in a real network.
    async fn pace(&self, sent: bool, size: usize) {
        let shaping = self.shaping();
        let rate = if sent { shaping.up } else { shaping.down };
        if rate == 0 || size == 0 {
            return;
        }
        let taken = Duration::from_secs_f64(size as f64 / f64::from(rate));
        let until = {
            let mut free_at = self.free_at[usize::from(!sent)].lock().unwrap();
            *free_at = (*free_at).max(Instant::now()) + taken;
            *free_at
        };
        tokio::time::sleep_until(until.into()).await;
    }

    async fn wait(&self, milliseconds: u32) {
        if milliseconds > 0 {
            tokio::time::sleep(Duration::from_millis(milliseconds.into())).await;
        }
    }

    /// Serves until dropped, together with every open connection.
    pub async fn run(self: Arc<Self>, listener: TcpListener) {
        let mut connections = JoinSet::new();
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let proxy = self.clone();
                    connections.spawn(async move { proxy.connection(stream).await });
                }
                // Too many open files, for example.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
            while connections.try_join_next().is_some() {}
        }
    }

    fn started(&self, target: &Target, method: &str, path: &str, headers: Headers) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.events.send(Event::Started {
            id,
            at: Instant::now(),
            method: method.into(),
            scheme: target.scheme,
            host: target.shown_host(),
            path: path.into(),
            headers,
        });
        id
    }

    fn finished(&self, id: u64, error: Option<String>) {
        let at = Instant::now();
        self.events.send(Event::Finished { id, at, error });
    }

    async fn connect(&self, target: &Target) -> io::Result<TcpStream> {
        let host = match target.host.as_str() {
            // What an emulator calls the computer it runs on.
            "10.0.2.2" | "10.0.3.2" if self.emulator => "127.0.0.1",
            host => host,
        };
        let connecting = TcpStream::connect((host, target.port));
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }

    async fn connection(self: Arc<Self>, client: TcpStream) {
        let _ = client.set_nodelay(true);
        let mut client = client;
        let mut buffer = Vec::new();
        let Ok(Some(head)) = read_head(&mut client, &mut buffer).await else {
            return;
        };
        let connect = http::parse_head(&head).and_then(|head| {
            let (method, target) = head.request()?;
            (method == "CONNECT").then(|| http::split_authority(target, 443))
        });
        match connect {
            Some(Some((host, port))) => self.tunnel(client, buffer, host, port).await,
            Some(None) => {}
            None => {
                let mut first = head;
                first.append(&mut buffer);
                self.serve(Replay::new(first, client), None, None, false)
                    .await;
            }
        }
    }

    /// The application asked for a connection to a server, most likely for HTTPS.
    async fn tunnel(
        self: &Arc<Self>,
        mut client: TcpStream,
        mut first: Vec<u8>,
        host: String,
        port: u16,
    ) {
        let mut target = Target {
            scheme: "https",
            host,
            port,
        };
        if self.shaping().offline {
            let id = self.started(&target, "CONNECT", "", Vec::new());
            return self.finished(id, Some(offline().into()));
        }
        let server = match self.connect(&target).await {
            Ok(server) => server,
            Err(e) => {
                let id = self.started(&target, "CONNECT", "", Vec::new());
                let answer = "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n";
                let _ = client.write_all(answer.as_bytes()).await;
                return self.finished(id, Some(explain(&e)));
            }
        };
        let answer = b"HTTP/1.1 200 Connection Established\r\n\r\n";
        if client.write_all(answer).await.is_err() {
            return;
        }
        if first.is_empty() {
            let reading = fill(&mut client, &mut first);
            match tokio::time::timeout(FIRST_BYTES_TIMEOUT, reading).await {
                Ok(Ok(true)) | Err(_) => {}
                // Opened in advance and not needed.
                Ok(_) => return,
            }
        }
        match first.first() {
            Some(0x16) => self.tls(client, first, target, server).await,
            Some(byte) if byte.is_ascii_uppercase() => {
                target.scheme = "http";
                let client = Replay::new(first, client);
                self.serve(client, Some(target), Some(Box::new(server)), false)
                    .await;
            }
            _ => self.pass(client, first, target, server, None).await,
        }
    }

    /// Lets a connection through without looking inside.
    async fn pass(
        &self,
        client: TcpStream,
        first: Vec<u8>,
        target: Target,
        server: TcpStream,
        note: Option<&str>,
    ) {
        let id = self.started(&target, "CONNECT", "", Vec::new());
        self.wait(self.shaping().latency_ms).await;
        let client = Replay::new(first, client);
        let (client_reader, client_writer) = split(client);
        let (server_reader, server_writer) = split(server);
        self.relay(
            id,
            client_reader,
            client_writer,
            server_reader,
            server_writer,
            None,
        )
        .await;
        self.finished(id, note.map(String::from));
    }

    /// Copies both ways until both sides are done.
    async fn relay(
        &self,
        id: u64,
        mut client_reader: impl AsyncRead + Unpin,
        mut client_writer: impl AsyncWrite + Unpin,
        mut server_reader: impl AsyncRead + Unpin,
        mut server_writer: impl AsyncWrite + Unpin,
        sockets: Option<Box<Sockets>>,
    ) {
        let (sent, received) = match sockets {
            Some(s) => (Some((s.sent, s.protocol)), Some((s.received, s.protocol))),
            None => (None, None),
        };
        let up = self.copy(id, true, &mut client_reader, &mut server_writer, sent);
        let down = self.copy(id, false, &mut server_reader, &mut client_writer, received);
        // An error on one side ends both.
        let _ = tokio::try_join!(up, down);
    }

    async fn copy(
        &self,
        id: u64,
        sent: bool,
        reader: &mut (impl AsyncRead + Unpin),
        writer: &mut (impl AsyncWrite + Unpin),
        mut messages: Option<(Messages, Protocol)>,
    ) -> io::Result<()> {
        let mut buffer = Vec::with_capacity(PIECE);
        loop {
            buffer.clear();
            if !fill(reader, &mut buffer).await? {
                return writer.shutdown().await;
            }
            self.events.send(Event::Traffic {
                id,
                sent,
                size: buffer.len() as u64,
                data: Vec::new(),
            });
            // Reported first, so that an answer never comes before its question.
            if let Some((messages, protocol)) = &mut messages {
                for message in messages.feed(&buffer) {
                    self.events.send(Event::Message {
                        id,
                        sent,
                        time: time::now_ms(),
                        about: events::describe(&message, *protocol),
                        message,
                    });
                }
            }
            self.pace(sent, buffer.len()).await;
            writer.write_all(&buffer).await?;
            writer.flush().await?;
        }
    }

    /// Waits for the application's whole greeting. Returns the host it names and whether it can
    /// speak HTTP/1.1 and HTTP/2, or None if this is not TLS after all.
    async fn greeting(
        client: &mut TcpStream,
        first: &mut Vec<u8>,
    ) -> Option<(Option<String>, bool, bool)> {
        let mut acceptor = rustls::server::Acceptor::default();
        let mut fed = 0;
        loop {
            let mut new = &first[fed..];
            while !new.is_empty() {
                if acceptor.read_tls(&mut new).ok()? == 0 {
                    return None;
                }
            }
            fed = first.len();
            if let Some(accepted) = acceptor.accept().ok()? {
                let hello = accepted.client_hello();
                let offers = |name: &[u8]| hello.alpn().map(|mut all| all.any(|p| p == name));
                let http1 = offers(b"http/1.1").unwrap_or(true);
                let two = offers(b"h2").unwrap_or(false);
                return Some((hello.server_name().map(String::from), http1, two));
            }
            if first.len() > MAX_HEAD || !fill(client, first).await.ok()? {
                return None;
            }
        }
    }

    async fn tls(
        self: &Arc<Self>,
        mut client: TcpStream,
        mut first: Vec<u8>,
        target: Target,
        server: TcpStream,
    ) {
        let refused = |host: &str| self.refused.lock().unwrap().contains(host);
        if !self.decrypt.load(Ordering::Relaxed) || refused(&target.host) {
            return self.pass(client, first, target, server, None).await;
        }
        let greeting = Self::greeting(&mut client, &mut first).await;
        let Some((name, http1, two)) = greeting else {
            return self.pass(client, first, target, server, None).await;
        };
        if !http1 && !two {
            let note = tr!(
                "Неизвестный протокол: содержимое не показывается",
                "Unknown protocol: the content is not shown"
            );
            return self.pass(client, first, target, server, Some(note)).await;
        }
        // HTTP/2 is spoken only with those who know nothing else: gRPC, for example.
        let two = !http1;
        let name = name.unwrap_or_else(|| target.host.clone());
        let connector = if two {
            &self.connector_two
        } else {
            &self.connector
        };
        let secured = match ServerName::try_from(name.clone()) {
            Ok(server_name) => connector.connect(server_name, server).await,
            Err(e) => Err(io::Error::new(io::ErrorKind::InvalidInput, e)),
        };
        // A server that does not take up HTTP/2 cannot be spoken to in the application's stead.
        let agreed = |server: &tokio_rustls::client::TlsStream<TcpStream>| {
            !two || server.get_ref().1.alpn_protocol() == Some(b"h2")
        };
        let config = self.authority.server_config(&name, two);
        let (server, config) = match (secured, config) {
            (Ok(server), Ok(config)) if agreed(&server) => (server, config),
            // The server has a certificate this computer does not trust or wants one itself.
            // Whether to accept that is up to the application.
            _ => {
                let note = match two {
                    true => tr!(
                        "Сервер не принял HTTP/2 от инспектора: содержимое не показывается",
                        "The server did not accept HTTP/2 from the inspector: the content \
                         is not shown"
                    ),
                    false => tr!(
                        "Сертификат сервера не проверен: содержимое не показывается",
                        "The server's certificate could not be verified: the content is not \
                         shown"
                    ),
                };
                return match self.connect(&target).await {
                    Ok(server) => self.pass(client, first, target, server, Some(note)).await,
                    Err(e) => {
                        let id = self.started(&target, "CONNECT", "", Vec::new());
                        self.finished(id, Some(explain(&e)));
                    }
                };
            }
        };
        let client = Replay::new(first, client);
        match TlsAcceptor::from(config).accept(client).await {
            Ok(client) => {
                self.dropped.lock().unwrap().remove(&target.host);
                if two {
                    self.serve_two(client, target, server).await;
                } else {
                    self.serve(client, Some(target), Some(Box::new(server)), false)
                        .await;
                }
            }
            Err(e) => {
                let id = self.started(&target, "CONNECT", "", Vec::new());
                // A request cancelled this early looks the same as distrust without an alert.
                let silent = e.get_ref().is_none_or(|inner| !inner.is::<rustls::Error>());
                let first = silent && self.dropped.lock().unwrap().insert(target.host.clone());
                let error = if is_refusal(&e) && !first {
                    self.refused.lock().unwrap().insert(target.host.clone());
                    tr!(
                        "Приложение не доверяет сертификату StudioLite. Следующие запросы к этому \
                     серверу пойдут без расшифровки",
                        "The app does not trust the StudioLite certificate. Further \
                         requests to this server will pass without decryption"
                    )
                    .to_string()
                } else {
                    explain(&e)
                };
                self.finished(id, Some(error));
            }
        }
    }

    /// Requests and responses one after another. Without `target`, each request says itself
    /// where it goes, as is usual for a proxy.
    async fn serve<S: Stream>(
        &self,
        client: S,
        target: Option<Target>,
        server: Option<Box<dyn Stream>>,
        // The request is sent from here, not by an application.
        own: bool,
    ) {
        let fixed = target.is_some();
        let (reader, writer) = split(client);
        let mut client = Side {
            reader,
            writer,
            buffer: Vec::new(),
        };
        let side = |stream: Box<dyn Stream>| {
            let (reader, writer) = split(stream);
            Side {
                reader,
                writer,
                buffer: Vec::new(),
            }
        };
        let mut current = target;
        let mut server = server.map(side);
        loop {
            // Between requests the server may close the connection. The application has to learn
            // about it, or its next request would be lost.
            if client.buffer.is_empty() {
                let more = match &mut server {
                    Some(server) => tokio::select! {
                        biased;
                        more = fill(&mut client.reader, &mut client.buffer) => more,
                        _ = fill(&mut server.reader, &mut server.buffer) => Ok(false),
                    },
                    None => fill(&mut client.reader, &mut client.buffer).await,
                };
                if !more.unwrap_or(false) {
                    break;
                }
            }
            let head = read_head(&mut client.reader, &mut client.buffer).await;
            let Ok(Some(raw)) = head else { break };
            let Some(head) = http::parse_head(&raw) else {
                break;
            };
            let Some((method, address)) = head.request() else {
                break;
            };
            let (target, path) = match (&current, fixed) {
                (Some(target), true) => (target.clone(), address.to_string()),
                _ => match absolute(address, &head) {
                    Some(found) => found,
                    None => break,
                },
            };
            if current.as_ref() != Some(&target) {
                server = None;
            }
            let id = self.started(&target, method, &path, head.headers.clone());
            if own {
                self.events.send(Event::Resent { id });
            }
            let shaping = self.shaping();
            if shaping.offline {
                self.finished(id, Some(offline().into()));
                break;
            }
            let url = format!("{}://{}{path}", target.scheme, target.shown_host());
            let rule = self.rule_for(method, &url);
            if let Some(rule) = &rule {
                let rule = rule.title();
                self.events.send(Event::Ruled { id, rule });
            }
            let delay = rule.as_ref().map_or(0, |rule| rule.delay_ms);
            self.wait(shaping.latency_ms.saturating_add(delay)).await;
            match rule.as_ref().map(|rule| &rule.action) {
                Some(Action::Fail) => {
                    self.finished(
                        id,
                        Some(
                            tr!(
                                "соединение оборвано правилом подмены",
                                "the connection was cut off by a mock rule"
                            )
                            .into(),
                        ),
                    );
                    break;
                }
                Some(Action::Respond) => {
                    let rule = rule.as_ref().unwrap();
                    let answered = self.respond(id, method, &head, raw.len(), &mut client, rule);
                    match answered.await {
                        Ok(true) => {
                            self.finished(id, None);
                            continue;
                        }
                        Ok(false) => self.finished(id, None),
                        Err(e) => self.finished(id, Some(explain(&e))),
                    }
                    break;
                }
                Some(Action::Pass) | None => {}
            }
            let connected = match &mut server {
                Some(server) => server,
                None => match self.connect(&target).await {
                    Ok(stream) => server.insert(side(Box::new(stream))),
                    Err(e) => {
                        let text = explain(&e);
                        let answer = format!(
                            "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\
                             \r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                            text.len()
                        );
                        let _ = client.writer.write_all(answer.as_bytes()).await;
                        let _ = client.writer.flush().await;
                        self.finished(id, Some(text));
                        break;
                    }
                },
            };
            let sent = http::rewrite_request(&raw, method, &path);
            let next = self
                .exchange(id, method, &head, sent, &mut client, connected)
                .await;
            current = Some(target);
            match next {
                Ok(Next::Continue) => self.finished(id, None),
                Ok(Next::Close) => {
                    self.finished(id, None);
                    break;
                }
                Ok(Next::Switched(sockets)) => {
                    if let Some(server) = server.take() {
                        self.switched(id, client, server, sockets).await;
                    }
                    self.finished(id, None);
                    return;
                }
                Err(e) => {
                    self.finished(id, Some(explain(&e)));
                    break;
                }
            }
        }
        let _ = client.writer.shutdown().await;
        if let Some(mut server) = server {
            let _ = server.writer.shutdown().await;
        }
    }

    /// Answers in place of the server. Returns whether the connection can be used again.
    async fn respond<C: Stream>(
        &self,
        id: u64,
        method: &str,
        head: &Head,
        head_size: usize,
        client: &mut Side<C>,
        rule: &Rule,
    ) -> io::Result<bool> {
        let framing = http::request_framing(&head.headers);
        let framing = framing.ok_or_else(|| {
            bad(tr!(
                "неверная длина тела запроса",
                "wrong length of the request body"
            ))
        })?;
        let expects = http::header(&head.headers, "Expect");
        if expects.is_some_and(|value| value.eq_ignore_ascii_case("100-continue")) {
            client
                .writer
                .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                .await?;
            client.writer.flush().await?;
        }
        let mut recorder = Recorder {
            proxy: self,
            id,
            sent: true,
            kept: 0,
        };
        recorder.add(head_size, Vec::new());
        let (reader, buffer) = (&mut client.reader, &mut client.buffer);
        copy_body(
            reader,
            buffer,
            &mut tokio::io::sink(),
            framing,
            &mut recorder,
        )
        .await?;

        let status = rule.status.clamp(200, 599);
        let bodiless = method == "HEAD" || matches!(status, 204 | 304);
        let body = if bodiless { "" } else { rule.body.as_str() };
        let mut headers: Headers = Vec::new();
        // A line break in what the user typed would end the headers too early.
        let kind = rule.content_type.replace(['\r', '\n'], " ");
        if !kind.trim().is_empty() && !bodiless {
            headers.push(("Content-Type".into(), kind.trim().into()));
        }
        headers.push(("Content-Length".into(), body.len().to_string()));
        headers.push(("X-StudioLite".into(), "mock".into()));
        let mut answer = format!("HTTP/1.1 {status} {}\r\n", http::reason(status));
        for (name, value) in &headers {
            answer.push_str(&format!("{name}: {value}\r\n"));
        }
        answer.push_str("\r\n");
        let at = Instant::now();
        self.events.send(Event::Responded {
            id,
            at,
            status,
            headers,
        });
        let mut recorder = Recorder {
            proxy: self,
            id,
            sent: false,
            kept: 0,
        };
        client.writer.write_all(answer.as_bytes()).await?;
        recorder.add(answer.len(), Vec::new());
        for piece in body.as_bytes().chunks(PIECE) {
            self.pace(false, piece.len()).await;
            client.writer.write_all(piece).await?;
            client.writer.flush().await?;
            recorder.add(piece.len(), piece.to_vec());
        }
        client.writer.flush().await?;
        Ok(head.keeps_alive())
    }

    /// What has been read ahead belongs to the new protocol.
    async fn switched<C: Stream, S: Stream>(
        &self,
        id: u64,
        client: Side<C>,
        server: Side<S>,
        sockets: Option<Box<Sockets>>,
    ) {
        let from_client = client.buffer.as_slice().chain(client.reader);
        let from_server = server.buffer.as_slice().chain(server.reader);
        self.relay(
            id,
            from_client,
            client.writer,
            from_server,
            server.writer,
            sockets,
        )
        .await;
    }

    /// One request and its response.
    async fn exchange<C: Stream, S: Stream>(
        &self,
        id: u64,
        method: &str,
        head: &Head,
        raw: Vec<u8>,
        client: &mut Side<C>,
        server: &mut Side<S>,
    ) -> io::Result<Next> {
        let request = http::request_framing(&head.headers);
        let request = request.ok_or_else(|| {
            bad(tr!(
                "неверная длина тела запроса",
                "wrong length of the request body"
            ))
        })?;
        let address = head.first.clone();
        let recorder = |sent| Recorder {
            proxy: self,
            id,
            sent,
            kept: 0,
        };
        let request_sent = AtomicBool::new(false);
        let (client_reader, client_buffer) = (&mut client.reader, &mut client.buffer);
        let (server_reader, server_buffer) = (&mut server.reader, &mut server.buffer);
        let (client_writer, server_writer) = (&mut client.writer, &mut server.writer);

        // The server may answer before it has got everything, so both go on at the same time.
        let send = async {
            let mut recorder = recorder(true);
            server_writer.write_all(&raw).await?;
            server_writer.flush().await?;
            recorder.add(raw.len(), Vec::new());
            copy_body(
                client_reader,
                client_buffer,
                server_writer,
                request,
                &mut recorder,
            )
            .await?;
            request_sent.store(true, Ordering::Relaxed);
            // Notices when the application gives up waiting. What it sends next is kept.
            loop {
                if client_buffer.len() > MAX_HEAD {
                    std::future::pending::<()>().await;
                }
                if !fill(client_reader, client_buffer).await? {
                    let text = tr!(
                        "приложение закрыло соединение, не дождавшись ответа",
                        "the app closed the connection without waiting for the response"
                    );
                    return Err::<(), _>(io::Error::other(text));
                }
            }
        };
        let receive = async {
            let mut recorder = recorder(false);
            loop {
                let raw = read_head(server_reader, server_buffer).await?;
                let raw = raw.ok_or(io::Error::from(io::ErrorKind::UnexpectedEof))?;
                let head = http::parse_head(&raw)
                    .ok_or_else(|| bad(tr!("неверный ответ", "invalid response")))?;
                let status = head
                    .status()
                    .ok_or_else(|| bad(tr!("неверный ответ", "invalid response")))?;
                let interim = status < 200 && status != 101;
                if !interim {
                    self.events.send(Event::Responded {
                        id,
                        at: Instant::now(),
                        status,
                        headers: head.headers.clone(),
                    });
                }
                client_writer.write_all(&raw).await?;
                client_writer.flush().await?;
                recorder.add(raw.len(), Vec::new());
                if interim {
                    continue;
                }
                if status == 101 {
                    let sockets = websocket::is_websocket(status, &head.headers).then(|| {
                        let compression = websocket::compression(&head.headers);
                        Box::new(Sockets {
                            sent: Messages::new(compression, true),
                            received: Messages::new(compression, false),
                            protocol: Protocol::new(&address, &head.headers),
                        })
                    });
                    return Ok(Next::Switched(sockets));
                }
                let framing = http::response_framing(method, status, &head.headers);
                let framing = framing.ok_or_else(|| {
                    bad(tr!(
                        "неверная длина тела ответа",
                        "wrong length of the response body"
                    ))
                })?;
                copy_body(
                    server_reader,
                    server_buffer,
                    client_writer,
                    framing,
                    &mut recorder,
                )
                .await?;
                let keep = head.keeps_alive() && framing != Framing::Close;
                return Ok(if keep { Next::Continue } else { Next::Close });
            }
        };
        let next = first_done(receive, send).await?;
        let reusable = request_sent.load(Ordering::Relaxed) && head.keeps_alive();
        Ok(match next {
            Next::Continue if !reusable => Next::Close,
            next => next,
        })
    }
}

/// Runs both until the response is complete. A failure to send counts only if the server says
/// nothing either: it may have refused a large body and closed its side.
async fn first_done(
    receive: impl Future<Output = io::Result<Next>>,
    send: impl Future<Output = io::Result<()>>,
) -> io::Result<Next> {
    tokio::pin!(receive, send);
    tokio::select! {
        biased;
        next = &mut receive => next,
        sent = &mut send => {
            let error = sent.err().unwrap_or(io::ErrorKind::UnexpectedEof.into());
            match error.kind() {
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset => {
                    let answer = tokio::time::timeout(Duration::from_secs(5), receive).await;
                    answer.unwrap_or(Err(error))
                }
                _ => Err(error),
            }
        }
    }
}

/// `http://host/path` of a request to a proxy.
fn absolute(address: &str, head: &Head) -> Option<(Target, String)> {
    let target = |(host, port)| Target {
        scheme: "http",
        host,
        port,
    };
    if address.starts_with('/') {
        // Not meant for a proxy; the host tells what was wanted.
        let host = http::header(&head.headers, "Host")?;
        let found = http::split_authority(host, 80)?;
        return Some((target(found), address.to_string()));
    }
    let (scheme, rest) = address.split_once("://")?;
    // Some ask for a WebSocket with its own scheme.
    if !["http", "ws"]
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s))
    {
        return None;
    }
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let found = http::split_authority(&rest[..end], 80)?;
    let path = match &rest[end..] {
        "" => "/".to_string(),
        path if path.starts_with('?') => format!("/{path}"),
        path => path.to_string(),
    };
    Some((target(found), path))
}

/// Whether the application hung up because of the certificate.
fn is_refusal(error: &io::Error) -> bool {
    let tls = error.get_ref().and_then(|e| e.downcast_ref());
    match tls {
        Some(rustls::Error::AlertReceived(alert)) => matches!(
            alert,
            AlertDescription::UnknownCA
                | AlertDescription::BadCertificate
                | AlertDescription::CertificateUnknown
                | AlertDescription::CertificateExpired
                | AlertDescription::UnsupportedCertificate
                | AlertDescription::AccessDenied
                | AlertDescription::DecryptError
                | AlertDescription::HandshakeFailure
                | AlertDescription::InternalError
        ),
        Some(_) => false,
        // Many just close the connection.
        None => matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionAborted
        ),
    }
}

#[path = "proxy_two.rs"]
mod two;

#[cfg(test)]
#[path = "proxy_tests.rs"]
mod tests;
