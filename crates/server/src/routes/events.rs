//! `/api/events/…`: the WebSocket that pushes live updates (see `crate::events`).

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use storykeep_shared::{EventTicket, ServerEvent};
use warp::{
    Filter, Reply,
    filters::BoxedFilter,
    reply::Response,
    ws::{Message, WebSocket, Ws},
};

use super::{json, presence, run, with_state};
use crate::{
    auth::{Session, auth, csrf, session},
    error::{AppError, AppResult, reject},
    events::Ticket,
    state::AppState,
};

/// Pings keep proxies from dropping a quiet socket; each one also checks the session
/// is still alive (expired or logged out elsewhere: the socket closes).
const PING_EVERY: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
struct TicketQuery {
    ticket: String,
}

pub fn routes(state: AppState) -> BoxedFilter<(Response,)> {
    let ticket = warp::path!("events" / "ticket")
        .and(warp::post())
        .and(csrf())
        .and(with_state(state.clone()))
        .and(auth(state.clone()))
        .and_then(|s, sess| run(ticket(s, sess)));

    let socket = warp::path!("events" / "socket")
        .and(warp::get())
        .and(warp::ws())
        .and(warp::query::<TicketQuery>())
        .and(with_state(state))
        .and_then(|ws: Ws, q: TicketQuery, state: AppState| async move {
            let ticket = state
                .events
                .redeem(&q.ticket)
                .ok_or_else(|| reject(AppError::Unauthorized))?;
            Ok::<_, warp::Rejection>(
                ws.on_upgrade(move |socket| serve(state, ticket, socket))
                    .into_response(),
            )
        });

    ticket.or(socket).unify().boxed()
}

async fn ticket(state: AppState, sess: Session) -> AppResult<Response> {
    Ok(json(&EventTicket {
        ticket: state.events.issue_ticket(sess.user_id, &sess.token),
    }))
}

async fn serve(state: AppState, ticket: Ticket, socket: WebSocket) {
    let user = ticket.user_id;
    let (client_id, mut events) = state
        .events
        .subscribe(user, session::hash_token(&ticket.token));
    let (mut tx, mut rx) = socket.split();
    let hello = serde_json::to_string(&ServerEvent::Hello { client_id }).unwrap_or_default();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    if tx.send(Message::text(hello)).await.is_ok() {
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Some(json) => {
                        if tx.send(Message::text(json.to_string())).await.is_err() {
                            break;
                        }
                    }
                    // Unsubscribed: the session ended.
                    None => break,
                },
                msg = rx.next() => match msg {
                    Some(Ok(m)) if m.is_close() => break,
                    // The client only answers pings; nothing else is expected.
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                },
                _ = ping.tick() => {
                    match session::lookup(&state.db, &ticket.token).await {
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        // The database hiccuped: keep the socket, check again later.
                        Err(e) => tracing::warn!(error = %e, "event socket session check failed"),
                    }
                    if tx.send(Message::ping(Vec::new())).await.is_err() {
                        break;
                    }
                }
            }
        }
    }
    if let Some(open) = state.events.unsubscribe(user, client_id)
        && let Err(e) = presence::announce(&state, open).await
    {
        tracing::warn!(error = ?e, "could not announce who left a box");
    }
    let _ = tx.close().await;
}
