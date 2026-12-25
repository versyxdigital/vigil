use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use futures_util::SinkExt;
use serde::Deserialize;

use super::AppState;
use crate::sampler::SamplerDemand;

#[derive(Deserialize)]
pub struct ConnectQuery {
    id: Option<String>,
}

/// One reserved WebSocket slot. Reserved before the upgrade and released on
/// drop, so the cap holds even when many clients connect at once and a
/// slot is returned whether the session ends normally, errors, or the
/// upgrade never completes.
struct Slot {
    active: Arc<AtomicUsize>,
    demand: Arc<SamplerDemand>,
}

impl Slot {
    fn try_reserve(
        active: &Arc<AtomicUsize>,
        max: usize,
        demand: &Arc<SamplerDemand>,
    ) -> Option<Self> {
        // Explicit CAS loop rather than ``fetch_update``, which Rust 1.99
        // deprecates in favour of ``try_update`` (not available on our
        // 1.95 MSRV).
        let mut n = active.load(Ordering::Acquire);
        loop {
            if n >= max {
                return None;
            }
            match active.compare_exchange_weak(n, n + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    demand.ws_enter();
                    return Some(Slot {
                        active: active.clone(),
                        demand: demand.clone(),
                    });
                }
                Err(current) => n = current,
            }
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
        self.demand.ws_leave();
    }
}

pub async fn connect(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Query(q): Query<ConnectQuery>,
) -> axum::response::Response {
    let id = q.id.unwrap_or_default();
    if id.is_empty() {
        return (StatusCode::BAD_REQUEST, "missing worker id").into_response();
    }
    // Check capacity before claiming, so a client turned away for capacity
    // keeps its worker id and can retry within the expiry window.
    let max = state.max_ws.load(Ordering::Acquire);
    let Some(slot) = Slot::try_reserve(&state.active_ws, max, &state.demand) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Server is at full capacity. Please try again later.",
        )
            .into_response();
    };
    if !state.workers.claim(&id) {
        return (StatusCode::FORBIDDEN, "Invalid worker id").into_response();
    }
    ws.on_upgrade(move |socket| run_session(socket, state, slot))
}

async fn run_session(mut socket: WebSocket, state: AppState, _slot: Slot) {
    if let Err(e) = push_loop(&mut socket, &state).await {
        tracing::debug!("ws session ended: {}", e);
    }
    // ``Sink::close`` flushes the close-frame reply tungstenite queued when
    // the peer's Close arrived (or sends our own Close if we're the side
    // ending the session). Without it the client never sees the handshake
    // complete and reports an abnormal closure (1006).
    let _ = socket.close().await;
}

async fn push_loop(socket: &mut WebSocket, state: &AppState) -> anyhow::Result<()> {
    let mut closing = state.closing.clone();
    let mut auth_epoch = state.auth_epoch.clone();
    let initial_epoch = auth_epoch.as_mut().map(|rx| *rx.borrow_and_update());
    loop {
        if *closing.borrow_and_update() {
            return going_away(socket).await;
        }
        if let (Some(rx), Some(init)) = (auth_epoch.as_mut(), initial_epoch)
            && *rx.borrow_and_update() != init
        {
            return auth_changed(socket).await;
        }
        let started = Instant::now();
        // Read each time round: the tick rate can change while connected.
        let interval = Duration::from_millis(state.push_interval_ms.load(Ordering::Acquire));
        // The cached blob is serde_json output, so it is valid UTF-8; the
        // conversion validates without copying.
        let bytes = state.sampler_json.ws_system();
        let text = Utf8Bytes::try_from(bytes)?;
        socket.send(Message::Text(text)).await?;

        // Drain any incoming frames while waiting for the next push. The
        // clients don't send anything meaningful, but reading keeps the
        // close handshake and ping/pong flowing and notices a peer that
        // went away.
        let wait = interval.saturating_sub(started.elapsed());
        let mut sleep = std::pin::pin!(tokio::time::sleep(wait));
        loop {
            tokio::select! {
                biased;
                _ = sleep.as_mut() => break,
                _ = closing.changed() => return going_away(socket).await,
                changed = async {
                    match auth_epoch.as_mut() {
                        Some(rx) => rx.changed().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if changed.is_ok() {
                        return auth_changed(socket).await;
                    }
                    auth_epoch = None;
                }
                msg = socket.recv() => match msg {
                    Some(Ok(Message::Close(_))) | None => return Ok(()),
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(e.into()),
                }
            }
        }
    }
}

/// Tell the client the server is shutting down. ``run_session`` then
/// completes the close handshake.
async fn going_away(socket: &mut WebSocket) -> anyhow::Result<()> {
    socket
        .send(Message::Close(Some(CloseFrame {
            code: close_code::AWAY,
            reason: Utf8Bytes::from_static("server shutting down"),
        })))
        .await?;
    Ok(())
}

/// Close an open public WebSocket session when ``api_token`` is enabled or
/// rotated so unauthenticated clients must sign in before reconnecting.
async fn auth_changed(socket: &mut WebSocket) -> anyhow::Result<()> {
    socket
        .send(Message::Close(Some(CloseFrame {
            code: close_code::POLICY,
            reason: Utf8Bytes::from_static("authentication required"),
        })))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use arc_swap::ArcSwap;
    use axum::extract::ws::close_code;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{Notify, watch};

    use super::Slot;
    use crate::history::HistoryStore;
    use crate::sampler::{Sampler, SamplerDemand};
    use crate::server::auth::PublicAuth;
    use crate::server::probes::ProbeRunner;
    use crate::server::worker::WorkerRegistry;
    use crate::server::{AppState, probes_client, router};
    use crate::snapshot::{Cpu, Snapshot};

    /// Minimal RFC 6455 client over ``TcpStream`` for testing WebSocket
    /// upgrades, text frames, and close codes without extra dev-dependencies.
    #[derive(Debug)]
    struct TestWsClient {
        stream: TcpStream,
        buf: Vec<u8>,
        pos: usize,
    }

    impl TestWsClient {
        async fn connect(port: u16, path: &str) -> Result<Self, (u16, String)> {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let request = format!(
                "GET {path} HTTP/1.1\r\n\
                 Host: 127.0.0.1:{port}\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).await.unwrap();

            let mut buf = Vec::new();
            let header_end = loop {
                if let Some(idx) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break idx + 4;
                }
                let mut chunk = [0u8; 1024];
                let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut chunk))
                    .await
                    .expect("timed out reading HTTP upgrade response")
                    .unwrap();
                assert!(n > 0, "connection closed before HTTP headers completed");
                buf.extend_from_slice(&chunk[..n]);
            };

            let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
            let status: u16 = header_text
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|code| code.parse().ok())
                .expect("valid HTTP status line");

            if status == 101 {
                // RFC 6455 section 1.3 test vector for Sec-WebSocket-Key
                // ``dGhlIHNhbXBsZSBub25jZQ==``.
                let accept = header_text
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case("sec-websocket-accept")
                            .then(|| value.trim())
                    })
                    .expect("101 response must include Sec-WebSocket-Accept");
                assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
                Ok(Self {
                    stream,
                    buf,
                    pos: header_end,
                })
            } else {
                // Parse Content-Length so rejected HTTP/1.1 keep-alive
                // responses return immediately without waiting for EOF.
                let content_len = header_text.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                });
                let mut rest = buf[header_end..].to_vec();
                if let Some(expected) = content_len {
                    while rest.len() < expected {
                        let mut chunk = [0u8; 1024];
                        let n =
                            tokio::time::timeout(Duration::from_secs(2), stream.read(&mut chunk))
                                .await
                                .expect("timed out reading HTTP error body")
                                .unwrap();
                        assert!(n > 0, "unexpected EOF reading HTTP error body");
                        rest.extend_from_slice(&chunk[..n]);
                    }
                    rest.truncate(expected);
                }
                let body = String::from_utf8_lossy(&rest).into_owned();
                Err((status, body))
            }
        }

        async fn read_exact(&mut self, len: usize) -> Vec<u8> {
            while self.buf.len() - self.pos < len {
                let mut chunk = [0u8; 1024];
                let n = tokio::time::timeout(Duration::from_secs(2), self.stream.read(&mut chunk))
                    .await
                    .expect("timed out waiting for WebSocket frame bytes")
                    .unwrap();
                assert!(n > 0, "unexpected EOF while reading WebSocket frame");
                self.buf.extend_from_slice(&chunk[..n]);
            }
            let out = self.buf[self.pos..self.pos + len].to_vec();
            self.pos += len;
            if self.pos == self.buf.len() {
                self.buf.clear();
                self.pos = 0;
            }
            out
        }

        /// Reads one RFC 6455 frame and returns ``(opcode, payload)``.
        async fn read_frame(&mut self) -> (u8, Vec<u8>) {
            let head = self.read_exact(2).await;
            let opcode = head[0] & 0x0f;
            let masked = (head[1] & 0x80) != 0;
            let len_code = head[1] & 0x7f;
            let len = match len_code {
                0..=125 => usize::from(len_code),
                126 => {
                    let ext = self.read_exact(2).await;
                    usize::from(u16::from_be_bytes([ext[0], ext[1]]))
                }
                127 => {
                    let ext = self.read_exact(8).await;
                    u64::from_be_bytes(ext.try_into().unwrap()) as usize
                }
                _ => unreachable!(),
            };
            let mask = if masked {
                Some(self.read_exact(4).await)
            } else {
                None
            };
            let mut payload = self.read_exact(len).await;
            if let Some(key) = mask {
                for (i, byte) in payload.iter_mut().enumerate() {
                    *byte ^= key[i % 4];
                }
            }
            (opcode, payload)
        }

        async fn send_masked(&mut self, opcode: u8, payload: &[u8]) {
            assert!(payload.len() < 126, "test helper supports payloads < 126");
            let mask = [0x37u8, 0xfa, 0x21, 0x3d];
            let mut frame = Vec::with_capacity(6 + payload.len());
            frame.push(0x80 | opcode);
            frame.push(0x80 | (payload.len() as u8));
            frame.extend_from_slice(&mask);
            for (i, &b) in payload.iter().enumerate() {
                frame.push(b ^ mask[i % 4]);
            }
            self.stream.write_all(&frame).await.unwrap();
        }

        async fn send_text(&mut self, text: &str) {
            self.send_masked(0x1, text.as_bytes()).await;
        }

        async fn send_close(&mut self, code: u16) {
            self.send_masked(0x8, &code.to_be_bytes()).await;
        }
    }

    fn decode_close(payload: &[u8]) -> (u16, String) {
        assert!(payload.len() >= 2, "close frame payload too short");
        let code = u16::from_be_bytes([payload[0], payload[1]]);
        let reason = String::from_utf8(payload[2..].to_vec()).unwrap();
        (code, reason)
    }

    struct WsHarness {
        port: u16,
        state: AppState,
        closing_tx: watch::Sender<bool>,
        auth_epoch_tx: watch::Sender<u64>,
        stop: Arc<Notify>,
        task: tokio::task::JoinHandle<()>,
    }

    impl WsHarness {
        async fn start(max_ws: usize, push_interval_ms: u64) -> Self {
            let sampler = Sampler::new(
                1.0,
                Default::default(),
                Default::default(),
                Default::default(),
            );
            let (closing_tx, closing) = watch::channel(false);
            let (auth_epoch_tx, auth_epoch) = watch::channel(0u64);
            let state = AppState {
                sampler_json: sampler.json(),
                stats: sampler.stats(),
                demand: sampler.demand(),
                history: Arc::new(HistoryStore::with_capacity(16)),
                alerts: sampler.alerts(),
                probes: Arc::new(ProbeRunner::new(probes_client().unwrap())),
                workers: Arc::new(WorkerRegistry::new()),
                max_ws: Arc::new(AtomicUsize::new(max_ws)),
                push_interval_ms: Arc::new(AtomicU64::new(push_interval_ms)),
                active_ws: Arc::new(AtomicUsize::new(0)),
                closing,
                auth_epoch: Some(auth_epoch),
            };
            let app = router(
                state.clone(),
                PublicAuth::new(Arc::new(ArcSwap::from_pointee(String::new()))),
            );
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let stop = Arc::new(Notify::new());
            let stop_rx = stop.clone();
            let task = tokio::spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(async move { stop_rx.notified().await })
                    .await
                    .unwrap();
            });
            Self {
                port,
                state,
                closing_tx,
                auth_epoch_tx,
                stop,
                task,
            }
        }

        async fn wait_active(&self, expected: usize) {
            let deadline = Instant::now() + Duration::from_secs(2);
            while self.state.active_ws.load(Ordering::Acquire) != expected
                && Instant::now() < deadline
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(self.state.active_ws.load(Ordering::Acquire), expected);
            assert_eq!(self.state.demand.ws_viewers(), expected);
        }

        async fn shutdown(self) {
            let _ = self.closing_tx.send(true);
            self.stop.notify_one();
            self.task.await.unwrap();
        }
    }

    #[test]
    fn slot_reserve_enforces_cap_and_updates_demand() {
        let active = Arc::new(AtomicUsize::new(0));
        let demand = Arc::new(SamplerDemand::new());

        assert!(Slot::try_reserve(&active, 0, &demand).is_none());
        assert_eq!(active.load(Ordering::Acquire), 0);
        assert_eq!(demand.ws_viewers(), 0);

        let first = Slot::try_reserve(&active, 2, &demand).expect("first slot");
        let second = Slot::try_reserve(&active, 2, &demand).expect("second slot");
        assert!(Slot::try_reserve(&active, 2, &demand).is_none());
        assert_eq!(active.load(Ordering::Acquire), 2);
        assert_eq!(demand.ws_viewers(), 2);

        drop(first);
        assert_eq!(active.load(Ordering::Acquire), 1);
        assert_eq!(demand.ws_viewers(), 1);

        let third = Slot::try_reserve(&active, 2, &demand).expect("slot freed");
        assert_eq!(active.load(Ordering::Acquire), 2);
        drop(second);
        drop(third);
        assert_eq!(active.load(Ordering::Acquire), 0);
        assert_eq!(demand.ws_viewers(), 0);
    }

    #[tokio::test]
    async fn connect_rejects_missing_invalid_and_at_capacity_preserving_worker_id() {
        let harness = WsHarness::start(0, 60_000).await;

        // Missing or empty worker id -> 400.
        let (status, body) = TestWsClient::connect(harness.port, "/connect")
            .await
            .expect_err("missing id should be rejected");
        assert_eq!(status, 400);
        assert_eq!(body, "missing worker id");
        let (status, body) = TestWsClient::connect(harness.port, "/connect?id=")
            .await
            .expect_err("empty id should be rejected");
        assert_eq!(status, 400);
        assert_eq!(body, "missing worker id");

        // At capacity (max_ws = 0) -> 503 and the issued worker ID stays usable.
        let id1 = harness.state.workers.issue();
        let (status, body) = TestWsClient::connect(harness.port, &format!("/connect?id={id1}"))
            .await
            .expect_err("zero capacity should answer 503");
        assert_eq!(status, 503);
        assert!(body.contains("full capacity"), "{body}");
        harness.wait_active(0).await;

        // Raising capacity to 1 lets the previously rejected worker ID connect.
        harness.state.max_ws.store(1, Ordering::Release);

        // Unknown worker ID -> 403 and releases its temporary slot.
        let (status, body) = TestWsClient::connect(harness.port, "/connect?id=not-a-valid-id")
            .await
            .expect_err("unknown id should answer 403");
        assert_eq!(status, 403);
        assert_eq!(body, "Invalid worker id");
        harness.wait_active(0).await;

        let mut client1 = TestWsClient::connect(harness.port, &format!("/connect?id={id1}"))
            .await
            .expect("preserved worker id should now upgrade");
        let (opcode, _) = client1.read_frame().await;
        assert_eq!(opcode, 0x1);
        harness.wait_active(1).await;

        // Second client hits the 1-connection cap (503) without consuming id2.
        let id2 = harness.state.workers.issue();
        let (status, body) = TestWsClient::connect(harness.port, &format!("/connect?id={id2}"))
            .await
            .expect_err("at capacity should answer 503");
        assert_eq!(status, 503);
        assert!(body.contains("full capacity"), "{body}");

        // Reusing an already-claimed id after freeing the slot -> 403.
        client1.send_close(close_code::NORMAL).await;
        let (close_op, _) = client1.read_frame().await;
        assert_eq!(close_op, 0x8);
        drop(client1);
        harness.wait_active(0).await;

        let (status, body) = TestWsClient::connect(harness.port, &format!("/connect?id={id1}"))
            .await
            .expect_err("reused id should answer 403");
        assert_eq!(status, 403);
        assert_eq!(body, "Invalid worker id");

        // id2 survived the earlier 503 and connects cleanly now that the slot is free.
        let mut client2 = TestWsClient::connect(harness.port, &format!("/connect?id={id2}"))
            .await
            .expect("id2 should still be claimable after 503");
        let (opcode, _) = client2.read_frame().await;
        assert_eq!(opcode, 0x1);
        client2.send_close(close_code::NORMAL).await;
        let _ = client2.read_frame().await;
        drop(client2);
        harness.wait_active(0).await;

        harness.shutdown().await;
    }

    #[tokio::test]
    async fn push_loop_streams_ws_views_ignores_client_text_and_handles_close() {
        let harness = WsHarness::start(4, 40).await;
        harness
            .state
            .sampler_json
            .publish_for_test(Arc::new(Snapshot {
                cpu: Cpu {
                    usage: 42.5,
                    ..Cpu::default()
                },
                uptime: "3 hrs".into(),
                user: "chris".into(),
                ..Snapshot::default()
            }));

        let id = harness.state.workers.issue();
        let mut client = TestWsClient::connect(harness.port, &format!("/connect?id={id}"))
            .await
            .expect("upgrade");

        // Initial frame arrives immediately with WsSystemView fields only.
        let (opcode, first_payload) = client.read_frame().await;
        assert_eq!(opcode, 0x1);
        let first: serde_json::Value = serde_json::from_slice(&first_payload).unwrap();
        assert_eq!(first["cpu"]["usage"], 42.5);
        assert_eq!(first["uptime"], "3 hrs");
        assert!(first.get("platform").is_none());
        assert!(first.get("user").is_none());

        // Client text frames are drained without closing the session; a newer
        // snapshot is pushed on the next tick.
        client.send_text("ignored-client-message").await;
        harness
            .state
            .sampler_json
            .publish_for_test(Arc::new(Snapshot {
                cpu: Cpu {
                    usage: 77.25,
                    ..Cpu::default()
                },
                uptime: "3 hrs, 1 min".into(),
                ..Snapshot::default()
            }));

        let mut saw_updated = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let (op, payload) = client.read_frame().await;
            assert_eq!(op, 0x1);
            let frame: serde_json::Value = serde_json::from_slice(&payload).unwrap();
            if frame["cpu"]["usage"] == 77.25 {
                assert_eq!(frame["uptime"], "3 hrs, 1 min");
                saw_updated = true;
                break;
            }
        }
        assert!(
            saw_updated,
            "expected updated snapshot frame from push_loop"
        );

        // Dynamic interval change is picked up on subsequent ticks.
        harness.state.push_interval_ms.store(25, Ordering::Release);
        let (op, _) = client.read_frame().await;
        assert_eq!(op, 0x1);

        // Client close handshake completes cleanly and releases the slot.
        client.send_close(close_code::NORMAL).await;
        let mut saw_close = false;
        let close_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < close_deadline {
            let (op, _) = client.read_frame().await;
            if op == 0x8 {
                saw_close = true;
                break;
            }
        }
        assert!(saw_close, "expected server Close reply after client Close");
        drop(client);
        harness.wait_active(0).await;

        harness.shutdown().await;
    }

    #[tokio::test]
    async fn post_worker_upgrades_end_to_end_and_abrupt_drop_releases_slot() {
        let harness = WsHarness::start(2, 60_000).await;
        let http = reqwest::Client::new();
        let res = http
            .post(format!("http://127.0.0.1:{}/worker", harness.port))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let body: serde_json::Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        let id = body["id"].as_str().expect("worker id");
        assert_eq!(
            body["url"].as_str(),
            Some(format!("ws://127.0.0.1:{}/connect?id={id}", harness.port).as_str())
        );

        let mut client = TestWsClient::connect(harness.port, &format!("/connect?id={id}"))
            .await
            .expect("POST /worker id should upgrade cleanly");
        let (opcode, _) = client.read_frame().await;
        assert_eq!(opcode, 0x1);
        harness.wait_active(1).await;

        // Dropping the raw TCP socket without sending a Close frame still
        // terminates the session and returns the reserved slot + demand count.
        drop(client);
        harness.wait_active(0).await;

        harness.shutdown().await;
    }

    #[tokio::test]
    async fn pre_closed_channel_sends_going_away_before_first_frame() {
        let harness = WsHarness::start(4, 60_000).await;
        let _ = harness.closing_tx.send(true);
        let id = harness.state.workers.issue();
        let mut client = TestWsClient::connect(harness.port, &format!("/connect?id={id}"))
            .await
            .expect("upgrade");

        // Top-of-loop ``closing`` check fires immediately with no text frame.
        let (opcode, payload) = client.read_frame().await;
        assert_eq!(opcode, 0x8);
        let (code, reason) = decode_close(&payload);
        assert_eq!(code, close_code::AWAY);
        assert_eq!(reason, "server shutting down");

        drop(client);
        harness.wait_active(0).await;
        harness.shutdown().await;
    }

    #[tokio::test]
    async fn dropped_auth_epoch_sender_keeps_session_streaming() {
        let harness = WsHarness::start(4, 30).await;
        let WsHarness {
            port,
            state,
            closing_tx,
            auth_epoch_tx,
            stop,
            task,
        } = harness;
        let id = state.workers.issue();
        let mut client = TestWsClient::connect(port, &format!("/connect?id={id}"))
            .await
            .expect("upgrade");

        let (opcode, _) = client.read_frame().await;
        assert_eq!(opcode, 0x1);

        // Dropping the sender yields ``Err`` on ``rx.changed()``; push_loop
        // must clear ``auth_epoch`` and keep streaming rather than closing.
        drop(auth_epoch_tx);
        let (opcode, _) = client.read_frame().await;
        assert_eq!(opcode, 0x1);

        drop(client);
        let deadline = Instant::now() + Duration::from_secs(2);
        while state.active_ws.load(Ordering::Acquire) != 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(state.active_ws.load(Ordering::Acquire), 0);
        assert_eq!(state.demand.ws_viewers(), 0);
        let _ = closing_tx.send(true);
        stop.notify_one();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn closing_channel_sends_going_away_close_frame() {
        let harness = WsHarness::start(4, 60_000).await;
        let id = harness.state.workers.issue();
        let mut client = TestWsClient::connect(harness.port, &format!("/connect?id={id}"))
            .await
            .expect("upgrade");

        // Consume the immediate initial frame so push_loop is in its select! wait.
        let (opcode, _) = client.read_frame().await;
        assert_eq!(opcode, 0x1);
        harness.wait_active(1).await;

        let _ = harness.closing_tx.send(true);
        let (opcode, payload) = client.read_frame().await;
        assert_eq!(opcode, 0x8);
        let (code, reason) = decode_close(&payload);
        assert_eq!(code, close_code::AWAY);
        assert_eq!(reason, "server shutting down");

        drop(client);
        harness.wait_active(0).await;
        harness.shutdown().await;
    }

    #[tokio::test]
    async fn auth_epoch_change_sends_policy_close_frame() {
        let harness = WsHarness::start(4, 60_000).await;
        let id = harness.state.workers.issue();
        let mut client = TestWsClient::connect(harness.port, &format!("/connect?id={id}"))
            .await
            .expect("upgrade");

        let (opcode, _) = client.read_frame().await;
        assert_eq!(opcode, 0x1);
        harness.wait_active(1).await;

        let _ = harness.auth_epoch_tx.send(1);
        let (opcode, payload) = client.read_frame().await;
        assert_eq!(opcode, 0x8);
        let (code, reason) = decode_close(&payload);
        assert_eq!(code, close_code::POLICY);
        assert_eq!(reason, "authentication required");

        drop(client);
        harness.wait_active(0).await;
        harness.shutdown().await;
    }
}
