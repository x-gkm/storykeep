//! Live updates: every open event socket of a user, and publishing [`ServerEvent`]s to
//! them.
//!
//! A socket is opened with a one-time ticket (`POST /api/events/ticket`, then
//! `GET /api/events/socket?ticket=…`) rather than the session cookie: the ticket request
//! carries the CSRF header, so another site can't open a socket in the user's name,
//! and it works behind proxies that don't pass cookies on to WebSockets.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use storykeep_shared::ServerEvent;
use tokio::sync::mpsc::{self, error::TrySendError};
use uuid::Uuid;

use crate::auth::session::generate_token;

/// How long a ticket stays good for opening a socket.
const TICKET_TTL: Duration = Duration::from_secs(30);
/// Events waiting to go out on one socket. One that falls further behind is closed: its
/// client reconnects and fetches everything again.
const QUEUE: usize = 256;

/// One open socket.
#[derive(Debug)]
struct Subscriber {
    client_id: Uuid,
    /// The session it was opened with (closed when that session ends).
    token_hash: Vec<u8>,
    tx: mpsc::Sender<Arc<str>>,
}

/// Who a ticket opens a socket for.
#[derive(Debug, Clone)]
pub struct Ticket {
    pub user_id: Uuid,
    /// The raw session token, to check the session is still alive while the socket is
    /// open. Only ever kept in memory.
    pub token: String,
    issued: Instant,
}

#[derive(Debug, Default)]
struct Inner {
    by_user: HashMap<Uuid, Vec<Subscriber>>,
    tickets: HashMap<String, Ticket>,
    /// The box open in each socket's tab: client id → (user, box).
    viewing: HashMap<Uuid, (Uuid, Uuid)>,
    /// Counts the changes to `viewing`.
    viewing_version: u64,
}

/// The open event sockets, by user.
#[derive(Clone, Debug, Default)]
pub struct Events {
    inner: Arc<Mutex<Inner>>,
}

impl Events {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A panic while holding the lock leaves plain maps behind: still usable.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A ticket that opens one socket for `user_id`, within [`TICKET_TTL`].
    pub fn issue_ticket(&self, user_id: Uuid, token: &str) -> String {
        let ticket = generate_token();
        let mut inner = self.lock();
        inner.tickets.retain(|_, t| t.issued.elapsed() < TICKET_TTL);
        inner.tickets.insert(
            ticket.clone(),
            Ticket {
                user_id,
                token: token.to_owned(),
                issued: Instant::now(),
            },
        );
        ticket
    }

    /// Uses up a ticket.
    pub fn redeem(&self, ticket: &str) -> Option<Ticket> {
        self.lock()
            .tickets
            .remove(ticket)
            .filter(|t| t.issued.elapsed() < TICKET_TTL)
    }

    /// Registers a socket; events for `user_id` arrive on the receiver (as JSON) until
    /// [`Events::unsubscribe`] or the session ends.
    pub fn subscribe(
        &self,
        user_id: Uuid,
        token_hash: Vec<u8>,
    ) -> (Uuid, mpsc::Receiver<Arc<str>>) {
        let client_id = Uuid::new_v4();
        let (tx, rx) = mpsc::channel(QUEUE);
        self.lock()
            .by_user
            .entry(user_id)
            .or_default()
            .push(Subscriber {
                client_id,
                token_hash,
                tx,
            });
        (client_id, rx)
    }

    /// Returns the box that was open in its tab.
    pub fn unsubscribe(&self, user_id: Uuid, client_id: Uuid) -> Option<Uuid> {
        let mut inner = self.lock();
        let open = inner.viewing.remove(&client_id).map(|(_, b)| b);
        inner.viewing_version += 1;
        if let Some(subs) = inner.by_user.get_mut(&user_id) {
            subs.retain(|s| s.client_id != client_id);
            if subs.is_empty() {
                inner.by_user.remove(&user_id);
            }
        }
        open
    }

    /// Notes which box is open in a tab of `user_id`, and returns the one that was
    /// before. `None`: no such socket of theirs.
    pub fn set_viewing(
        &self,
        user_id: Uuid,
        client_id: Uuid,
        box_id: Option<Uuid>,
    ) -> Option<Option<Uuid>> {
        let mut inner = self.lock();
        let subs = inner.by_user.get(&user_id)?;
        if !subs.iter().any(|s| s.client_id == client_id) {
            return None;
        }
        inner.viewing_version += 1;
        let old = match box_id {
            Some(b) => inner.viewing.insert(client_id, (user_id, b)),
            None => inner.viewing.remove(&client_id),
        };
        Some(old.map(|(_, b)| b))
    }

    /// Who has which box open: (box, user) pairs, each once, and the version of that.
    pub fn viewing(&self) -> (u64, HashSet<(Uuid, Uuid)>) {
        let inner = self.lock();
        let pairs = inner.viewing.values().map(|&(u, b)| (b, u)).collect();
        (inner.viewing_version, pairs)
    }

    /// Closes every socket opened with this session (logout).
    pub fn end_session(&self, token_hash: &[u8]) {
        let mut inner = self.lock();
        for subs in inner.by_user.values_mut() {
            subs.retain(|s| s.token_hash != token_hash);
        }
        inner.by_user.retain(|_, subs| !subs.is_empty());
    }

    /// Sends `event` to every socket of `users`, except the socket `except` (the one
    /// whose request made the change: it has the answer already).
    pub fn publish(
        &self,
        users: impl IntoIterator<Item = Uuid>,
        event: &ServerEvent,
        except: Option<Uuid>,
    ) {
        let json: Arc<str> = match serde_json::to_string(event) {
            Ok(s) => s.into(),
            Err(e) => {
                tracing::warn!(error = %e, "could not encode event");
                return;
            }
        };
        let users: HashSet<Uuid> = users.into_iter().collect();
        let mut inner = self.lock();
        for user in users {
            let Some(subs) = inner.by_user.get_mut(&user) else {
                continue;
            };
            // Dropping the sender ends the socket's task. (One closed already is cleaned
            // up by its own.)
            subs.retain(|s| {
                Some(s.client_id) == except
                    || !matches!(s.tx.try_send(json.clone()), Err(TrySendError::Full(_)))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_skips_the_origin_and_other_users() {
        let events = Events::default();
        let (alice, bob) = (Uuid::new_v4(), Uuid::new_v4());
        let (a1, mut rx1) = events.subscribe(alice, vec![1]);
        let (_a2, mut rx2) = events.subscribe(alice, vec![2]);
        let (_b, mut rx_bob) = events.subscribe(bob, vec![3]);
        events.publish([alice], &ServerEvent::Boxes, Some(a1));
        assert!(rx1.try_recv().is_err());
        assert_eq!(&*rx2.try_recv().unwrap(), r#"{"type":"boxes"}"#);
        assert!(rx_bob.try_recv().is_err());
    }

    #[test]
    fn a_socket_that_falls_behind_is_closed() {
        let events = Events::default();
        let user = Uuid::new_v4();
        let (_, mut slow) = events.subscribe(user, vec![1]);
        let (_, mut fine) = events.subscribe(user, vec![2]);
        for _ in 0..=QUEUE {
            events.publish([user], &ServerEvent::Boxes, None);
            assert!(fine.try_recv().is_ok());
        }
        for _ in 0..QUEUE {
            assert!(slow.try_recv().is_ok());
        }
        assert_eq!(
            slow.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        );
    }

    #[test]
    fn viewing_ends_with_the_socket() {
        let events = Events::default();
        let (user, a, b) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (tab, _rx) = events.subscribe(user, vec![1]);
        assert_eq!(events.set_viewing(user, tab, Some(a)), Some(None));
        assert_eq!(events.set_viewing(user, tab, Some(b)), Some(Some(a)));
        // Somebody else's socket, or none.
        assert!(events.set_viewing(Uuid::new_v4(), tab, Some(a)).is_none());
        assert!(events.set_viewing(user, Uuid::new_v4(), Some(a)).is_none());
        assert_eq!(events.viewing().1, HashSet::from([(b, user)]));
        events.end_session(&[1]);
        assert_eq!(events.unsubscribe(user, tab), Some(b));
        assert!(events.viewing().1.is_empty());
    }

    #[test]
    fn tickets_are_single_use() {
        let events = Events::default();
        let user = Uuid::new_v4();
        let t = events.issue_ticket(user, "token");
        assert_eq!(events.redeem(&t).map(|t| t.user_id), Some(user));
        assert!(events.redeem(&t).is_none());
        assert!(events.redeem("nope").is_none());
    }

    #[test]
    fn ending_a_session_closes_its_sockets() {
        let events = Events::default();
        let user = Uuid::new_v4();
        let (_, mut gone) = events.subscribe(user, vec![1]);
        let (_, mut kept) = events.subscribe(user, vec![2]);
        events.end_session(&[1]);
        events.publish([user], &ServerEvent::Connections, None);
        assert!(gone.try_recv().is_err());
        assert!(kept.try_recv().is_ok());
    }
}
