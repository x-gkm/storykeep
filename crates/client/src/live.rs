//! Live updates while in the room: a WebSocket to `/api/events/socket` (see `docs/api.md`).
//!
//! A browser task fetches a one-time ticket, opens the socket and passes every
//! [`ServerEvent`] on as [`ApiReply::Live`]; the modules owning the data apply them. If
//! the socket drops it reconnects (backing off up to half a minute) and, since events
//! may have been missed meanwhile, says so with [`ApiReply::LiveReconnected`]: everything
//! is fetched again. Requests carry the socket's id so their own changes aren't echoed
//! back (`web::set_client_id`).

use bevy::prelude::*;
use storykeep_shared::{EVENTS_PATH, EventTicket, ServerEvent};
use wasm_bindgen::{JsCast, closure::Closure};
use wasm_bindgen_futures::spawn_local;
use web_sys::{MessageEvent, WebSocket};

use crate::api::{Api, ApiReply};
use crate::state::AppState;
use crate::web::{self, Body};

/// Longest wait between reconnection attempts, in seconds.
const MAX_BACKOFF: f64 = 30.0;

/// What the task waits on: its socket, its backoff timer, or being told to stop.
enum Inbound {
    /// From the socket with this number (older sockets' late events are ignored).
    Socket(u32, SocketEvent),
    /// The backoff is over.
    Wake,
    Stop,
}

enum SocketEvent {
    Open,
    Text(String),
    Closed,
}

/// The running task, while in the room.
#[derive(Resource, Default)]
struct Live(Option<async_channel::Sender<Inbound>>);

pub struct LivePlugin;

impl Plugin for LivePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Live>()
            .add_systems(OnEnter(AppState::Room), start)
            .add_systems(OnExit(AppState::Room), stop);
    }
}

fn start(mut live: ResMut<Live>, api: Res<Api>) {
    if let Some(old) = live.0.take() {
        let _ = old.try_send(Inbound::Stop);
    }
    let (tx, rx) = async_channel::unbounded();
    // Don't sit out the wait once there is reason to think it works again.
    let wake = tx.clone();
    web::on_return(move || {
        let _ = wake.try_send(Inbound::Wake);
    });
    spawn_local(run(rx, tx.clone(), api.reply_sender()));
    live.0 = Some(tx);
}

fn stop(mut live: ResMut<Live>) {
    if let Some(tx) = live.0.take() {
        let _ = tx.try_send(Inbound::Stop);
    }
}

/// An open socket; dropping it closes it and detaches its handlers.
struct Socket {
    ws: WebSocket,
    _on_open: Closure<dyn FnMut()>,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    _on_close: Closure<dyn FnMut()>,
}

impl Socket {
    fn open(n: u32, ticket: &str, tx: &async_channel::Sender<Inbound>) -> Result<Self, String> {
        let location = web_sys::window().ok_or("no window")?.location();
        let scheme = match location.protocol().map_err(|_| "no location")?.as_str() {
            "https:" => "wss:",
            _ => "ws:",
        };
        let host = location.host().map_err(|_| "no location")?;
        let url = format!("{scheme}//{host}{EVENTS_PATH}?ticket={ticket}");
        let ws = WebSocket::new(&url).map_err(|e| format!("{e:?}"))?;

        let send = move |tx: &async_channel::Sender<Inbound>, event| {
            let _ = tx.try_send(Inbound::Socket(n, event));
        };
        let t = tx.clone();
        let on_open = Closure::<dyn FnMut()>::new(move || send(&t, SocketEvent::Open));
        let t = tx.clone();
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            if let Some(text) = e.data().as_string() {
                send(&t, SocketEvent::Text(text));
            }
        });
        // An error is always followed by a close.
        let t = tx.clone();
        let on_close = Closure::<dyn FnMut()>::new(move || send(&t, SocketEvent::Closed));
        ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        Ok(Self {
            ws,
            _on_open: on_open,
            _on_message: on_message,
            _on_close: on_close,
        })
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        // Detach first: the handlers are freed with `self`.
        self.ws.set_onopen(None);
        self.ws.set_onmessage(None);
        self.ws.set_onclose(None);
        let _ = self.ws.close();
    }
}

async fn ticket() -> Result<EventTicket, web::HttpFailure> {
    let response = web::fetch("POST", "/api/events/ticket", Body::Empty).await?;
    let text = web::response_text(&response).await?;
    serde_json::from_str(&text).map_err(|e| web::HttpFailure::network(e.to_string()))
}

/// Sends [`Inbound::Wake`] after `secs`.
fn wake_after(secs: f64, tx: &async_channel::Sender<Inbound>) {
    let tx = tx.clone();
    let wake = Closure::once_into_js(move || {
        let _ = tx.try_send(Inbound::Wake);
    });
    if let Some(window) = web_sys::window() {
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            wake.unchecked_ref(),
            (secs * 1000.0) as i32,
        );
    }
}

async fn run(
    rx: async_channel::Receiver<Inbound>,
    tx: async_channel::Sender<Inbound>,
    replies: async_channel::Sender<ApiReply>,
) {
    let mut n = 0;
    let mut backoff = 1.0;
    let mut was_connected = false;
    loop {
        match ticket().await {
            Ok(t) => {
                n += 1;
                match Socket::open(n, &t.ticket, &tx) {
                    Ok(socket) => {
                        let stopped = loop {
                            match rx.recv().await {
                                Err(_) | Ok(Inbound::Stop) => break true,
                                Ok(Inbound::Socket(m, event)) if m == n => match event {
                                    SocketEvent::Open => {
                                        backoff = 1.0;
                                        // The first time too: something may have
                                        // changed since the boxes were loaded.
                                        let _ = replies.send(ApiReply::LiveReconnected).await;
                                        if was_connected && web::is_outdated().await {
                                            let _ = replies.send(ApiReply::Outdated).await;
                                        }
                                        was_connected = true;
                                    }
                                    SocketEvent::Text(text) => {
                                        match serde_json::from_str::<ServerEvent>(&text) {
                                            Ok(ServerEvent::Hello { client_id }) => {
                                                web::set_client_id(Some(client_id));
                                                let _ = replies.send(ApiReply::LiveConnected).await;
                                            }
                                            Ok(event) => {
                                                let _ = replies.send(ApiReply::Live(event)).await;
                                            }
                                            Err(e) => warn!("unknown live event ({e}): {text}"),
                                        }
                                    }
                                    SocketEvent::Closed => break false,
                                },
                                Ok(_) => {}
                            }
                        };
                        web::set_client_id(None);
                        drop(socket);
                        if stopped {
                            return;
                        }
                        let _ = replies.send(ApiReply::LiveLost).await;
                    }
                    Err(e) => warn!("could not open the live socket: {e}"),
                }
            }
            Err(e) if e.is_unauthorized() => {
                let _ = replies.send(ApiReply::SessionExpired).await;
                return;
            }
            Err(e) => warn!("could not get a live ticket: {e}"),
        }
        wake_after(backoff, &tx);
        backoff = (backoff * 2.0).min(MAX_BACKOFF);
        loop {
            match rx.recv().await {
                Err(_) | Ok(Inbound::Stop) => return,
                Ok(Inbound::Wake) => break,
                Ok(_) => {}
            }
        }
    }
}
