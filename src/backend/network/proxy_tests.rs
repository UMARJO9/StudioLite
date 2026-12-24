//! The proxy between a small client and a small server, with and without encryption.

use super::*;
use crate::backend::network::rules::{Action, Rule, Shaping};
use crate::text::websocket::tests::frame;
use rustls::pki_types::pem::PemObject;
use std::path::PathBuf;

/// What was reported about one exchange.
#[derive(Default, Debug, Clone)]
struct Seen {
    method: String,
    url: String,
    status: Option<u16>,
    sent: (u64, Vec<u8>),
    received: (u64, Vec<u8>),
    /// Names of events and whether they were sent.
    messages: Vec<(bool, String)>,
    /// Some once it is over.
    end: Option<Option<String>>,
}

struct World {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    proxy: Arc<Proxy>,
    authority: Arc<Authority>,
    /// Signs the certificates of the servers.
    outside: Arc<Authority>,
    folder: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

impl World {
    async fn new(name: &str) -> Self {
        let id = std::process::id();
        let folder = std::env::temp_dir().join(format!("studiolite-proxy-{name}-{id}"));
        let _ = std::fs::remove_dir_all(&folder);
        let authority = Arc::new(Authority::load(&folder.join("own")).unwrap());
        let outside = Arc::new(Authority::load(&folder.join("outside")).unwrap());
        let seen: Arc<Mutex<Vec<Seen>>> = Default::default();
        let sink = seen.clone();
        let events = Channel::new(move |event| {
            let mut seen = sink.lock().unwrap();
            let mut at = |id: u64| seen.get_mut(id as usize - 1).cloned();
            let (id, new) = match event {
                Event::Started {
                    id,
                    method,
                    scheme,
                    host,
                    path,
                    ..
                } => {
                    let url = format!("{scheme}://{host}{path}");
                    seen.push(Seen {
                        method,
                        url,
                        ..Default::default()
                    });
                    return assert_eq!(seen.len() as u64, id);
                }
                Event::Traffic {
                    id,
                    sent,
                    size,
                    data,
                } => {
                    let mut new = at(id).unwrap();
                    let side = if sent {
                        &mut new.sent
                    } else {
                        &mut new.received
                    };
                    side.0 += size;
                    side.1.extend(data);
                    (id, new)
                }
                Event::Message {
                    id, sent, about, ..
                } => {
                    let mut new = at(id).unwrap();
                    new.messages.push((sent, about.name));
                    (id, new)
                }
                Event::Resent { id } => {
                    let mut new = at(id).unwrap();
                    new.messages.push((true, "resent".into()));
                    (id, new)
                }
                Event::Http2 { id } => {
                    let mut new = at(id).unwrap();
                    new.messages.push((false, "http2".into()));
                    (id, new)
                }
                Event::Trailers { id, headers } => {
                    let mut new = at(id).unwrap();
                    let status = http::header(&headers, "grpc-status").unwrap_or("?");
                    new.messages.push((false, format!("trailers {status}")));
                    (id, new)
                }
                Event::Ruled { id, rule } => {
                    let mut new = at(id).unwrap();
                    new.messages.push((false, format!("rule {rule}")));
                    (id, new)
                }
                Event::Responded { id, status, .. } => (
                    id,
                    Seen {
                        status: Some(status),
                        ..at(id).unwrap()
                    },
                ),
                Event::Finished { id, error, .. } => (
                    id,
                    Seen {
                        end: Some(error),
                        ..at(id).unwrap()
                    },
                ),
            };
            seen[id as usize - 1] = new;
        });
        let root = CertificateDer::from_pem_slice(outside.pem().as_bytes()).unwrap();
        let proxy = Proxy::new(events, authority.clone(), true, vec![root]).unwrap();
        let proxy = Arc::new(proxy);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(proxy.clone().run(listener));
        Self {
            port,
            seen,
            proxy,
            authority,
            outside,
            folder,
        }
    }

    /// Answers each connection with `answers`, one per request head, and collects the requests.
    async fn server(&self, tls: Option<&Arc<Authority>>, answers: &[&str]) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let answers: Vec<String> = answers.iter().map(|a| a.to_string()).collect();
        let config = tls.map(|authority| authority.server_config("localhost", false).unwrap());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (config, answers) = (config.clone(), answers.clone());
                tokio::spawn(async move {
                    match config {
                        Some(config) => {
                            if let Ok(s) = TlsAcceptor::from(config).accept(stream).await {
                                answer(s, answers).await;
                            }
                        }
                        None => answer(stream, answers).await,
                    }
                });
            }
        });
        port
    }

    async fn client(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.port)).await.unwrap()
    }

    /// Asks for a tunnel and starts TLS in it, trusting only `authority`.
    async fn secure(
        &self,
        port: u16,
        authority: &Authority,
        alpn: &[&str],
    ) -> io::Result<tokio_rustls::client::TlsStream<TcpStream>> {
        let mut stream = self.client().await;
        let ask = format!("CONNECT localhost:{port} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n");
        stream.write_all(ask.as_bytes()).await?;
        let mut buffer = Vec::new();
        let head = read_head(&mut stream, &mut buffer).await?.unwrap();
        assert!(head.starts_with(b"HTTP/1.1 200"));
        let mut roots = RootCertStore::empty();
        let root = CertificateDer::from_pem_slice(authority.pem().as_bytes()).unwrap();
        roots.add(root).unwrap();
        let mut config = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = alpn.iter().map(|p| p.as_bytes().to_vec()).collect();
        let name = ServerName::try_from("localhost").unwrap();
        TlsConnector::from(Arc::new(config))
            .connect(name, stream)
            .await
    }

    async fn wait(&self, count: usize) -> Vec<Seen> {
        for _ in 0..500 {
            let seen = self.seen.lock().unwrap().clone();
            if seen.len() >= count && seen.iter().all(|s| s.end.is_some()) {
                return seen;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("waited too long: {:?}", self.seen.lock().unwrap());
    }
}

async fn answer(mut stream: impl Stream, answers: Vec<String>) {
    let mut buffer = Vec::new();
    for text in answers {
        let Ok(Some(head)) = read_head(&mut stream, &mut buffer).await else {
            return;
        };
        let head = http::parse_head(&head).unwrap();
        assert!(!head.first.contains("http://"), "{}", head.first);
        assert!(http::header(&head.headers, "Proxy-Connection").is_none());
        // `@` waits for the body, as a server that reads everything first.
        let (wait, text) = match text.strip_prefix('@') {
            Some(text) => (true, text.to_string()),
            None => (false, text),
        };
        if wait {
            if http::header(&head.headers, "Expect").is_some() {
                let go_on = b"HTTP/1.1 100 Continue\r\n\r\n";
                stream.write_all(go_on).await.unwrap();
            }
            let length = http::header(&head.headers, "Content-Length").unwrap();
            let length: usize = length.parse().unwrap();
            while buffer.len() < length {
                assert!(fill(&mut stream, &mut buffer).await.unwrap());
            }
            buffer.drain(..length);
        }
        // `~` stands for a WebSocket message that comes along.
        let mut bytes = text.clone().into_bytes();
        if bytes.pop_if(|b| *b == b'~').is_some() {
            bytes.extend(frame(0x81, br#"{"type":"hello"}"#, None));
        }
        stream.write_all(&bytes).await.unwrap();
        stream.flush().await.unwrap();
        if text.contains("Connection: close") {
            let _ = stream.shutdown().await;
            return;
        }
    }
    // Keeps the connection open and gives back what comes, as after a change of protocol.
    while fill(&mut stream, &mut buffer).await.unwrap_or(false) {
        stream.write_all(&buffer).await.unwrap();
        stream.flush().await.unwrap();
        buffer.clear();
    }
}

async fn read_until(stream: &mut (impl AsyncRead + Unpin), end: &str) -> String {
    let mut buffer = Vec::new();
    let reading = async {
        while !String::from_utf8_lossy(&buffer).ends_with(end) {
            assert!(fill(stream, &mut buffer).await.unwrap(), "closed too early");
        }
    };
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, reading)
        .await
        .expect("no answer");
    String::from_utf8_lossy(&buffer).into_owned()
}

const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
const CHUNKED: &str = "HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n\
                       3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";

#[tokio::test]
async fn records_plain_requests_on_one_connection() {
    let world = World::new("plain").await;
    let first = world.server(None, &[OK, &format!("@{CHUNKED}")]).await;
    let second = world.server(None, &[OK]).await;
    let mut client = world.client().await;
    let ask = format!(
        "GET http://localhost:{first}/a?b=1 HTTP/1.1\r\nHost: x\r\nProxy-Connection: x\r\n\r\n"
    );
    client.write_all(ask.as_bytes()).await.unwrap();
    assert_eq!(read_until(&mut client, "hello").await, OK);
    let ask = format!(
        "POST http://localhost:{first}/c HTTP/1.1\r\nContent-Length: 4\r\nExpect: 100-continue\r\n\r\n"
    );
    client.write_all(ask.as_bytes()).await.unwrap();
    let go_on = read_until(&mut client, "\r\n\r\n").await;
    assert!(go_on.starts_with("HTTP/1.1 100"));
    client.write_all(b"body").await.unwrap();
    assert_eq!(read_until(&mut client, "0\r\n\r\n").await, CHUNKED);
    // Another server through the same connection.
    let ask = format!("GET http://LOCALHOST:{second} HTTP/1.1\r\nConnection: close\r\n\r\n");
    client.write_all(ask.as_bytes()).await.unwrap();
    assert_eq!(read_until(&mut client, "hello").await, OK);

    let seen = world.wait(3).await;
    assert_eq!(seen[0].url, format!("http://localhost:{first}/a?b=1"));
    assert_eq!(
        (seen[0].status, seen[0].received.1.as_slice()),
        (Some(200), &b"hello"[..])
    );
    assert_eq!(seen[0].received.0, OK.len() as u64);
    assert_eq!(
        (seen[1].method.as_str(), seen[1].sent.1.as_slice()),
        ("POST", &b"body"[..])
    );
    assert_eq!(
        (seen[1].status, seen[1].received.1.as_slice()),
        (Some(201), &b"abcde"[..])
    );
    assert_eq!(seen[2].url, format!("http://localhost:{second}/"));
    assert!(seen.iter().all(|s| s.end == Some(None)), "{seen:?}");
}

#[tokio::test]
async fn opens_https_for_an_application_that_trusts_it() {
    let world = World::new("tls").await;
    world.proxy.set_decrypt(true);
    let port = world.server(Some(&world.outside), &[OK, CHUNKED]).await;
    let mut client = world
        .secure(port, &world.authority, &["h2", "http/1.1"])
        .await
        .unwrap();
    assert_eq!(client.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
    for (path, answer) in [("/one", OK), ("/two", CHUNKED)] {
        let ask = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        client.write_all(ask.as_bytes()).await.unwrap();
        client.flush().await.unwrap();
        assert_eq!(
            read_until(&mut client, &answer[answer.len() - 5..]).await,
            answer
        );
    }
    let seen = world.wait(2).await;
    assert_eq!(seen[1].url, format!("https://localhost:{port}/two"));
    assert_eq!(seen[1].received.1, b"abcde");
    assert_eq!(seen[1].end, Some(None));
}

#[tokio::test]
async fn leaves_https_alone_when_it_is_not_trusted() {
    let world = World::new("refused").await;
    let port = world.server(Some(&world.outside), &[OK]).await;
    let get = async |alpn: &[&str]| -> io::Result<()> {
        let mut client = world.secure(port, &world.outside, alpn).await?;
        client.write_all(b"GET / HTTP/1.1\r\n\r\n").await?;
        client.flush().await?;
        assert_eq!(read_until(&mut client, "hello").await, OK);
        let _ = client.shutdown().await;
        Ok(())
    };
    // Turned off: the application sees the server's own certificate.
    get(&["http/1.1"]).await.unwrap();
    world.proxy.set_decrypt(true);
    // Only HTTP/2 is spoken, which is not taken apart. The server here has no HTTP/2 either.
    assert!(get(&["h2"]).await.is_err());
    // Refuses once, then the host is left alone.
    assert!(get(&["http/1.1"]).await.is_err());
    get(&["http/1.1"]).await.unwrap();
    let seen = world.wait(4).await;
    assert!(
        seen.iter()
            .all(|s| s.method == "CONNECT" && s.received.1.is_empty())
    );
    assert_eq!(seen[0].end, Some(None));
    assert!(seen[0].received.0 > OK.len() as u64);
    let note = |index: usize| seen[index].end.clone().unwrap().unwrap();
    assert!(note(1).contains("HTTP/2"));
    assert!(note(2).contains("не доверяет"));
    assert_eq!(seen[3].end, Some(None));
}

#[tokio::test]
async fn does_not_vouch_for_servers_it_cannot_check() {
    let world = World::new("unknown").await;
    world.proxy.set_decrypt(true);
    // Signed by nobody the proxy knows.
    let stranger = Arc::new(Authority::load(&world.folder.join("stranger")).unwrap());
    let port = world.server(Some(&stranger), &[OK]).await;
    assert!(world.secure(port, &world.authority, &[]).await.is_err());
    // An application with an exception for this server still works.
    assert!(world.secure(port, &stranger, &[]).await.is_ok());
    let seen = world.wait(2).await;
    assert!(
        seen[1]
            .end
            .clone()
            .unwrap()
            .unwrap()
            .contains("не проверен")
    );
}

#[tokio::test]
async fn follows_a_change_of_protocol() {
    let world = World::new("upgrade").await;
    let switch = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n";
    let port = world.server(None, &[switch]).await;
    let mut client = world.client().await;
    let ask = format!("GET ws://localhost:{port}/ws HTTP/1.1\r\nUpgrade: websocket\r\n\r\n");
    client.write_all(ask.as_bytes()).await.unwrap();
    assert_eq!(read_until(&mut client, "\r\n\r\n").await, switch);
    client.write_all(b"ping").await.unwrap();
    assert_eq!(read_until(&mut client, "ping").await, "ping");
    drop(client);
    let seen = world.wait(1).await;
    assert_eq!(
        (seen[0].status, seen[0].end.clone()),
        (Some(101), Some(None))
    );
    assert_eq!(seen[0].received.0, switch.len() as u64 + 4);
}

#[tokio::test]
async fn reads_websocket_messages() {
    let world = World::new("websocket").await;
    world.proxy.set_decrypt(true);
    // The first message may come together with the answer.
    let switch = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: WebSocket\r\n\r\n~";
    let port = world.server(Some(&world.outside), &[switch]).await;
    let stream = world.secure(port, &world.authority, &["http/1.1"]).await;
    let mut client = stream.unwrap();
    let ask = b"GET /socket.io/?EIO=4 HTTP/1.1\r\nUpgrade: websocket\r\n\r\n";
    client.write_all(ask).await.unwrap();
    read_until(&mut client, "\"hello\"}").await;
    // The server sends everything back.
    let sent = frame(0x81, br#"42["join",7]"#, Some([0; 4]));
    client.write_all(&sent).await.unwrap();
    read_until(&mut client, "7]").await;
    drop(client);
    let seen = world.wait(1).await;
    // Names that need other messages to be known are found later.
    let expected = [(false, "{type}"), (true, "join"), (false, "join")];
    assert_eq!(
        seen[0].messages,
        expected.map(|(sent, name)| (sent, name.to_string()))
    );
}

#[tokio::test]
async fn tells_what_went_wrong() {
    let world = World::new("errors").await;
    // Nobody listens there.
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut client = world.client().await;
    // This computer as an emulator sees it.
    let ask = format!("GET http://10.0.2.2:{closed}/ HTTP/1.1\r\n\r\n");
    client.write_all(ask.as_bytes()).await.unwrap();
    let text = read_until(&mut client, "соединения").await;
    assert!(text.starts_with("HTTP/1.1 502"));

    let short = "HTTP/1.1 200 OK\r\nContent-Length: 50\r\nConnection: close\r\n\r\nhello";
    let port = world.server(None, &[short]).await;
    let mut client = world.client().await;
    let ask = format!("GET http://localhost:{port}/ HTTP/1.1\r\n\r\n");
    client.write_all(ask.as_bytes()).await.unwrap();
    read_until(&mut client, "hello").await;

    // The application does not want to wait any longer.
    let port = world.server(None, &[]).await;
    let mut client = world.client().await;
    let ask = format!("GET http://localhost:{port}/slow HTTP/1.1\r\nX: ");
    client.write_all(ask.as_bytes()).await.unwrap();
    client.write_all(b"1\r\n\r\n").await.unwrap();
    // The server above gives the request back, which is no answer.
    let seen = world.wait(3).await;
    let error = |index: usize| seen[index].end.clone().unwrap().unwrap();
    assert!(error(0).contains("не принимает"));
    assert!(error(1).contains("оборвалось"));
    assert!(error(2).contains("неверный ответ"));
}

#[tokio::test]
async fn keeps_only_the_beginning_of_large_bodies() {
    let world = World::new("large").await;
    let size = MAX_BODY as usize + 100_000;
    let large = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\n{}",
        "x".repeat(size)
    );
    let port = world.server(None, &[&large]).await;
    let mut client = world.client().await;
    let ask = format!("GET http://localhost:{port}/ HTTP/1.1\r\nConnection: close\r\n\r\n");
    client.write_all(ask.as_bytes()).await.unwrap();
    let mut all = Vec::new();
    client.read_to_end(&mut all).await.unwrap();
    assert_eq!(all.len(), large.len());
    let seen = world.wait(1).await;
    assert_eq!(seen[0].received.0, large.len() as u64);
    assert_eq!(seen[0].received.1.len() as u64, MAX_BODY);
}

#[tokio::test]
async fn answers_in_place_of_the_server_and_slows_the_network() {
    let world = World::new("rules").await;
    let port = world.server(None, &[OK, OK]).await;
    let rule = |pattern: &str, action| Rule {
        pattern: pattern.into(),
        action,
        status: 503,
        content_type: "text/plain".into(),
        body: "занято".into(),
        ..Default::default()
    };
    let fail = Rule {
        method: "DELETE".into(),
        ..rule("/gone", Action::Fail)
    };
    let slow = Rule {
        delay_ms: 150,
        ..rule("/slow", Action::Pass)
    };
    world
        .proxy
        .set_rules(vec![rule("localhost:*/mock", Action::Respond), fail, slow]);
    let mut client = world.client().await;
    let ask = |method: &str, path: &str, rest: &str| {
        format!("{method} http://localhost:{port}{path} HTTP/1.1\r\nHost: x\r\n{rest}\r\n")
    };
    // The body of the request is read, and the connection goes on.
    let post = ask("POST", "/mock?a=1", "Content-Length: 3\r\n") + "abc";
    client.write_all(post.as_bytes()).await.unwrap();
    let answer = read_until(&mut client, "занято").await;
    assert!(
        answer.starts_with("HTTP/1.1 503 Service Unavailable\r\n"),
        "{answer}"
    );
    assert!(answer.contains("Content-Length: 12\r\n") && answer.contains("text/plain"));
    let started = Instant::now();
    client
        .write_all(ask("GET", "/slow", "").as_bytes())
        .await
        .unwrap();
    assert_eq!(read_until(&mut client, "hello").await, OK);
    assert!(started.elapsed() >= Duration::from_millis(150));
    client
        .write_all(ask("DELETE", "/gone", "").as_bytes())
        .await
        .unwrap();
    let mut rest = Vec::new();
    assert_eq!(client.read_to_end(&mut rest).await.unwrap(), 0);

    // Two kilobytes a second: five bytes are not held, a larger answer is.
    let shaping = Shaping {
        down: 2000,
        ..Default::default()
    };
    world.proxy.set_shaping(shaping);
    world.proxy.set_rules(vec![Rule {
        body: "x".repeat(1000),
        ..rule("/big", Action::Respond)
    }]);
    let mut client = world.client().await;
    let started = Instant::now();
    client
        .write_all(ask("GET", "/big", "").as_bytes())
        .await
        .unwrap();
    client
        .write_all(ask("GET", "/after", "").as_bytes())
        .await
        .unwrap();
    read_until(&mut client, "hello").await;
    assert!(
        started.elapsed() >= Duration::from_millis(450),
        "{:?}",
        started.elapsed()
    );
    // An application that leaves as soon as it has the whole answer has not given up waiting.
    drop(client);

    world.proxy.set_shaping(Shaping {
        offline: true,
        ..Default::default()
    });
    let mut client = world.client().await;
    client
        .write_all(ask("GET", "/x", "").as_bytes())
        .await
        .unwrap();
    assert_eq!(client.read_to_end(&mut rest).await.unwrap(), 0);

    let seen = world.wait(6).await;
    assert_eq!(seen[0].status, Some(503));
    assert_eq!(seen[0].sent.1, b"abc");
    assert_eq!(seen[0].received.1, "занято".as_bytes());
    assert_eq!(seen[0].messages[0].1, "rule localhost:*/mock");
    assert_eq!(seen[0].end, Some(None));
    assert_eq!(seen[1].status, Some(200));
    assert_eq!(
        (seen[4].status, seen[4].end.clone()),
        (Some(200), Some(None))
    );
    assert!(seen[2].end.clone().unwrap().unwrap().contains("правилом"));
    assert!(seen[5].end.clone().unwrap().unwrap().contains("Нет сети"));
}

#[tokio::test]
async fn sends_requests_of_its_own() {
    let world = World::new("send").await;
    let plain = world.server(None, &[&format!("@{OK}")]).await;
    let secure = world.server(Some(&world.outside), &[CHUNKED]).await;
    let send = async |method: &str, url: String, body: &str| {
        let request = Outgoing {
            method: method.into(),
            url,
            headers: vec![("X-Id".into(), "7".into()), ("Host".into(), "wrong".into())],
            body: body.into(),
        };
        world.proxy.send(request).await
    };
    send("post", format!("http://localhost:{plain}/a?b=1"), "abc")
        .await
        .unwrap();
    send("GET", format!("https://localhost:{secure}/s"), "")
        .await
        .unwrap();
    send("GET", "http://127.0.0.1:1/none".into(), "")
        .await
        .unwrap();
    assert!(send("GET", "localhost/x".into(), "").await.is_err());
    assert!(send("G T", "http://localhost/x".into(), "").await.is_err());

    let seen = world.wait(3).await;
    assert_eq!(
        (seen[0].method.as_str(), seen[0].status),
        ("POST", Some(200))
    );
    assert_eq!(seen[0].url, format!("http://localhost:{plain}/a?b=1"));
    assert_eq!(
        (seen[0].sent.1.as_slice(), seen[0].received.1.as_slice()),
        (&b"abc"[..], &b"hello"[..])
    );
    assert_eq!(seen[0].messages, [(true, "resent".to_string())]);
    assert_eq!(seen[0].end, Some(None));
    assert_eq!(
        (seen[1].status, seen[1].received.1.as_slice()),
        (Some(201), &b"abcde"[..])
    );
    assert_eq!(seen[1].end, Some(None));
    assert!(seen[2].status.is_none() && seen[2].end.clone().unwrap().is_some());
}

#[tokio::test]
async fn takes_http2_apart_stream_by_stream() {
    let world = World::new("two").await;
    // A server that says back what it was told, as a gRPC call that fails at the end.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = world.outside.server_config("localhost", true).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let config = config.clone();
            tokio::spawn(async move {
                let Ok(stream) = TlsAcceptor::from(config).accept(stream).await else {
                    return;
                };
                let mut connection = h2::server::handshake(stream).await.unwrap();
                while let Some(Ok((request, mut respond))) = connection.accept().await {
                    tokio::spawn(async move {
                        let mut body = request.into_body();
                        let mut all = Vec::new();
                        while let Some(Ok(chunk)) = body.data().await {
                            let _ = body.flow_control().release_capacity(chunk.len());
                            all.extend_from_slice(&chunk);
                        }
                        let response = ::http::Response::builder()
                            .header("content-type", "application/grpc")
                            .body(())
                            .unwrap();
                        let mut send = respond.send_response(response, false).unwrap();
                        send.send_data(all.into(), false).unwrap();
                        let mut trailers = ::http::HeaderMap::new();
                        trailers.insert("grpc-status", "5".parse().unwrap());
                        send.send_trailers(trailers).unwrap();
                    });
                }
            });
        }
    });

    world.proxy.set_decrypt(true);
    let stream = world.secure(port, &world.authority, &["h2"]).await.unwrap();
    let (mut client, connection) = h2::client::handshake(stream).await.unwrap();
    tokio::spawn(connection);
    let mut call = async |path: &str, body: &'static [u8]| {
        let request = ::http::Request::post(format!("https://localhost:{port}{path}"))
            .header("content-type", "application/grpc")
            .body(())
            .unwrap();
        let (response, mut send) = client.send_request(request, false).unwrap();
        send.send_data(body.into(), true).unwrap();
        let response = response.await.unwrap();
        let status = response.status().as_u16();
        let mut body = response.into_body();
        let mut all = Vec::new();
        while let Some(chunk) = body.data().await {
            let chunk = chunk.unwrap();
            let _ = body.flow_control().release_capacity(chunk.len());
            all.extend_from_slice(&chunk);
        }
        let trailers = body.trailers().await.unwrap().unwrap();
        (
            status,
            all,
            trailers["grpc-status"].to_str().unwrap().to_string(),
        )
    };
    let message = b"\0\0\0\0\x06\x0a\x02hi\x10\x07";
    assert_eq!(
        call("/shop.Cart/Get", message).await,
        (200, message.to_vec(), "5".into())
    );
    // A rule answers the second call, on the same connection.
    world.proxy.set_rules(vec![Rule {
        pattern: "/shop.Cart/Add".into(),
        status: 200,
        body: "своё".into(),
        ..Default::default()
    }]);
    let request = ::http::Request::post(format!("https://localhost:{port}/shop.Cart/Add"));
    let (response, _) = client
        .send_request(request.body(()).unwrap(), true)
        .unwrap();
    let mut body = response.await.unwrap().into_body();
    assert_eq!(body.data().await.unwrap().unwrap(), "своё".as_bytes());

    let seen = world.wait(2).await;
    assert_eq!(seen[0].method, "POST");
    assert_eq!(
        seen[0].url,
        format!("https://localhost:{port}/shop.Cart/Get")
    );
    assert_eq!(
        (seen[0].status, seen[0].end.clone()),
        (Some(200), Some(None))
    );
    assert_eq!(
        (seen[0].sent.1.as_slice(), seen[0].received.1.as_slice()),
        (&message[..], &message[..])
    );
    let notes: Vec<&str> = seen[0].messages.iter().map(|m| m.1.as_str()).collect();
    assert_eq!(notes, ["http2", "trailers 5"]);
    assert_eq!(seen[1].received.1, "своё".as_bytes());
    assert!(seen[1].messages.iter().any(|m| m.1.starts_with("rule ")));
}
