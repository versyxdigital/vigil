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
