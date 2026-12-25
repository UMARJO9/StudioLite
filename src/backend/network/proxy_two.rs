//! HTTP/2 between an application and a server, which is what gRPC speaks. Every stream is an
//! exchange of its own.

use std::future::poll_fn;
use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use h2::client::SendRequest;
use h2::server::SendResponse;
use h2::{Reason, RecvStream, SendStream};
use tokio::task::JoinSet;

use super::{Action, Event, Headers, Proxy, Recorder, Rule, Stream, Target, offline};

type Request = ::http::Request<RecvStream>;

fn headers_of(map: &::http::HeaderMap) -> Headers {
    let pair = |(name, value): (&::http::HeaderName, &::http::HeaderValue)| {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        (name.as_str().to_string(), value)
    };
    map.iter().map(pair).collect()
}

fn told(error: impl std::fmt::Display) -> String {
    format!("HTTP/2: {error}")
}

/// Sends as much as the other side lets through at a time.
async fn send_all(stream: &mut SendStream<Bytes>, mut data: Bytes) -> Result<(), String> {
    while !data.is_empty() {
        stream.reserve_capacity(data.len());
        let granted = poll_fn(|cx| stream.poll_capacity(cx)).await;
        let size = granted
            .ok_or(tr!("соединение закрыто", "the connection is closed"))?
            .map_err(told)?;
        let part = data.split_to(size.min(data.len()));
        stream.send_data(part, false).map_err(told)?;
    }
    Ok(())
}

impl Proxy {
    /// Serves a connection on which both sides have agreed to speak HTTP/2.
    pub(super) async fn serve_two<C: Stream + 'static, S: Stream + 'static>(
        self: &Arc<Self>,
        client: C,
        target: Target,
        server: S,
    ) {
        let (sender, connection) = match h2::client::handshake(server).await {
            Ok(pair) => pair,
            Err(e) => {
                let id = self.started(&target, "CONNECT", "", Vec::new());
                return self.finished(id, Some(told(e)));
            }
        };
        // Moves the bytes of all streams; ends with the connection.
        let upstream = tokio::spawn(async move {
            let _ = connection.await;
        });
        let Ok(mut incoming) = h2::server::handshake(client).await else {
            return upstream.abort();
        };
        let mut streams = JoinSet::new();
        loop {
            tokio::select! {
                next = incoming.accept() => match next {
                    Some(Ok((request, respond))) => {
                        let (proxy, sender, target) = (self.clone(), sender.clone(), target.clone());
                        streams.spawn(async move {
                            proxy.stream(target, request, respond, sender).await;
                        });
                    }
                    _ => break,
                },
                Some(_) = streams.join_next(), if !streams.is_empty() => {}
            }
        }
        upstream.abort();
    }

    /// One request with its response.
    async fn stream(
        &self,
        target: Target,
        request: Request,
        mut respond: SendResponse<Bytes>,
        sender: SendRequest<Bytes>,
    ) {
        let method = request.method().as_str().to_string();
        let path = request.uri().path_and_query();
        let path = path.map_or("/", |path| path.as_str()).to_string();
        let id = self.started(&target, &method, &path, headers_of(request.headers()));
        self.events.send(Event::Http2 { id });
        let shaping = self.shaping();
        if shaping.offline {
            respond.send_reset(Reason::REFUSED_STREAM);
            return self.finished(id, Some(offline().into()));
        }
        let url = format!("{}://{}{path}", target.scheme, target.shown_host());
        let rule = self.rule_for(&method, &url);
        if let Some(rule) = &rule {
            let rule = rule.title();
            self.events.send(Event::Ruled { id, rule });
        }
        let delay = rule.as_ref().map_or(0, |rule| rule.delay_ms);
        self.wait(shaping.latency_ms.saturating_add(delay)).await;
        let outcome = match &rule {
            Some(rule) if rule.action == Action::Fail => {
                respond.send_reset(Reason::CANCEL);
                return self.finished(
                    id,
                    Some(
                        tr!(
                            "соединение оборвано правилом подмены",
                            "the connection was cut off by a mock rule"
                        )
                        .into(),
                    ),
                );
            }
            Some(rule) if rule.action == Action::Respond => {
                self.respond_two(id, &method, &mut respond, rule).await
            }
            _ => {
                self.forward(id, &target, &path, request, &mut respond, sender)
                    .await
            }
        };
        if outcome.is_err() {
            respond.send_reset(Reason::CANCEL);
        }
        self.finished(id, outcome.err());
    }

    fn recorder(&self, id: u64, sent: bool) -> Recorder<'_> {
        Recorder {
            proxy: self,
            id,
            sent,
            kept: 0,
        }
    }

    /// Answers in place of the server.
    async fn respond_two(
        &self,
        id: u64,
        method: &str,
        respond: &mut SendResponse<Bytes>,
        rule: &Rule,
    ) -> Result<(), String> {
        let status = rule.status.clamp(200, 599);
        let bodiless = method == "HEAD" || matches!(status, 204 | 304) || rule.body.is_empty();
        let mut response = ::http::Response::builder().status(status);
        let kind = rule.content_type.trim();
        if !kind.is_empty() && !bodiless {
            response = response.header("content-type", kind);
        }
        response = response.header("x-studiolite", "mock");
        let response = response.body(()).map_err(told)?;
        self.events.send(Event::Responded {
            id,
            at: Instant::now(),
            status,
            headers: headers_of(response.headers()),
        });
        let mut down = respond.send_response(response, bodiless).map_err(told)?;
        if bodiless {
            return Ok(());
        }
        let body = Bytes::copy_from_slice(rule.body.as_bytes());
        self.pace(false, body.len()).await;
        self.recorder(id, false).add(body.len(), body.to_vec());
        send_all(&mut down, body).await?;
        down.send_data(Bytes::new(), true).map_err(told)
    }

    /// Passes a stream on to the server and its answer back.
    async fn forward(
        &self,
        id: u64,
        target: &Target,
        path: &str,
        request: Request,
        respond: &mut SendResponse<Bytes>,
        sender: SendRequest<Bytes>,
    ) -> Result<(), String> {
        let (parts, mut body) = request.into_parts();
        let authority = parts.uri.authority().map(|authority| authority.to_string());
        let authority = authority.unwrap_or_else(|| target.shown_host());
        let mut asked = ::http::Request::builder()
            .method(parts.method)
            .uri(format!("https://{authority}{path}"))
            .version(::http::Version::HTTP_2);
        if let Some(headers) = asked.headers_mut() {
            *headers = parts.headers;
        }
        let asked = asked.body(()).map_err(told)?;
        let bodiless = body.is_end_stream();
        let mut sender = sender.ready().await.map_err(told)?;
        let (answer, mut up) = sender.send_request(asked, bodiless).map_err(told)?;

        let send = async {
            if bodiless {
                return Ok(());
            }
            let mut recorder = self.recorder(id, true);
            while let Some(chunk) = body.data().await {
                let chunk = chunk.map_err(told)?;
                let _ = body.flow_control().release_capacity(chunk.len());
                self.pace(true, chunk.len()).await;
                recorder.add(chunk.len(), chunk.to_vec());
                send_all(&mut up, chunk).await?;
            }
            match body.trailers().await.map_err(told)? {
                Some(trailers) => up.send_trailers(trailers).map_err(told),
                None => up.send_data(Bytes::new(), true).map_err(told),
            }
        };
        let receive = async {
            let answer = answer.await.map_err(told)?;
            let (parts, mut body) = answer.into_parts();
            self.events.send(Event::Responded {
                id,
                at: Instant::now(),
                status: parts.status.as_u16(),
                headers: headers_of(&parts.headers),
            });
            let bodiless = body.is_end_stream();
            let answer = ::http::Response::from_parts(parts, ());
            let mut down = respond.send_response(answer, bodiless).map_err(told)?;
            if bodiless {
                return Ok(());
            }
            let mut recorder = self.recorder(id, false);
            while let Some(chunk) = body.data().await {
                let chunk = chunk.map_err(told)?;
                let _ = body.flow_control().release_capacity(chunk.len());
                self.pace(false, chunk.len()).await;
                recorder.add(chunk.len(), chunk.to_vec());
                send_all(&mut down, chunk).await?;
            }
            match body.trailers().await.map_err(told)? {
                Some(trailers) => {
                    // gRPC tells here how the call has ended.
                    let headers = headers_of(&trailers);
                    self.events.send(Event::Trailers { id, headers });
                    down.send_trailers(trailers).map_err(told)
                }
                None => down.send_data(Bytes::new(), true).map_err(told),
            }
        };
        // The server may answer and close before it has read everything.
        let (_, received) = tokio::join!(send, receive);
        received
    }
}
