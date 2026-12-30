//! Rate limits for what can be guessed or is expensive: login, registration and looking
//! people up. Counted in memory, in fixed windows, so they are per server process.

use std::{
    collections::HashMap,
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use warp::{Filter, http::HeaderMap};

use crate::{
    error::{AppError, AppResult},
    state::AppState,
};

/// At most `max` tries per `window`.
#[derive(Debug, Clone, Copy)]
pub struct Limit {
    name: &'static str,
    max: u32,
    window: Duration,
}

const MINUTE: Duration = Duration::from_secs(60);
const QUARTER: Duration = Duration::from_secs(15 * 60);
const HOUR: Duration = Duration::from_secs(60 * 60);

/// Failed logins to one account from one address (a login that works starts over).
pub const LOGIN_ACCOUNT: Limit = Limit::new("login-account", 10, QUARTER);
/// Logins from one address, whatever the account.
pub const LOGIN_ADDRESS: Limit = Limit::new("login-address", 100, QUARTER);
/// Times one user is asked for their password again (changing it, deleting the account).
pub const PASSWORD: Limit = Limit::new("password", 10, QUARTER);
/// Accounts made from one address.
pub const REGISTER: Limit = Limit::new("register", 30, HOUR);
/// Find names one user tries, looking people up or asking to connect.
pub const FIND: Limit = Limit::new("find", 60, MINUTE);

impl Limit {
    const fn new(name: &'static str, max: u32, window: Duration) -> Self {
        Self { name, max, window }
    }
}

#[derive(Debug)]
struct Window {
    ends: Instant,
    count: u32,
}

#[derive(Debug, Default)]
struct Inner {
    windows: HashMap<(&'static str, String), Window>,
    next_prune: Option<Instant>,
}

#[derive(Clone, Debug, Default)]
pub struct Limiter {
    inner: Arc<Mutex<Inner>>,
}

impl Limiter {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A panic while holding the lock leaves a plain map behind: still usable.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts a try by `key`; 429 once there were too many.
    pub fn check(&self, limit: Limit, key: &str) -> AppResult<()> {
        self.check_at(limit, key, Instant::now())
    }

    fn check_at(&self, limit: Limit, key: &str, now: Instant) -> AppResult<()> {
        let mut inner = self.lock();
        if inner.next_prune.is_none_or(|at| now >= at) {
            inner.windows.retain(|_, w| w.ends > now);
            inner.next_prune = Some(now + MINUTE);
        }
        let w = inner
            .windows
            .entry((limit.name, key.to_owned()))
            .or_insert(Window {
                ends: now + limit.window,
                count: 0,
            });
        if w.ends <= now {
            *w = Window {
                ends: now + limit.window,
                count: 0,
            };
        }
        if w.count >= limit.max {
            let wait = w.ends.duration_since(now).as_secs() + 1;
            return Err(AppError::TooManyRequests(wait));
        }
        w.count += 1;
        Ok(())
    }

    /// Forgets the tries by `key`.
    pub fn reset(&self, limit: Limit, key: &str) {
        self.lock().windows.remove(&(limit.name, key.to_owned()));
    }
}

/// Who a request comes from, as a key for [`Limiter::check`].
pub fn address(state: AppState) -> impl Filter<Extract = (String,), Error = Infallible> + Clone {
    warp::addr::remote()
        .and(warp::header::headers_cloned())
        .map(move |remote: Option<SocketAddr>, headers: HeaderMap| {
            let ip = state
                .trust_proxy
                .then(|| forwarded_for(&headers))
                .flatten()
                .or(remote.map(|a| a.ip()));
            ip.map_or_else(|| "unknown".to_owned(), address_key)
        })
}

/// The address our own proxy saw: the last one in `X-Forwarded-For`. The ones before it
/// come from the client, who can write anything there.
fn forwarded_for(headers: &HeaderMap) -> Option<IpAddr> {
    let last = headers.get_all("x-forwarded-for").iter().next_back()?;
    last.to_str().ok()?.rsplit(',').next()?.trim().parse().ok()
}

/// One IPv6 customer has a whole /64 to pick addresses from: they count as one.
fn address_key(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWICE: Limit = Limit::new("test", 2, MINUTE);

    #[test]
    fn limits_per_key_until_the_window_ends() {
        let l = Limiter::default();
        let now = Instant::now();
        assert!(l.check_at(TWICE, "a", now).is_ok());
        assert!(l.check_at(TWICE, "a", now).is_ok());
        assert!(matches!(
            l.check_at(TWICE, "a", now),
            Err(AppError::TooManyRequests(1..=61))
        ));
        assert!(l.check_at(TWICE, "b", now).is_ok());
        assert!(l.check_at(TWICE, "a", now + MINUTE).is_ok());
    }

    #[test]
    fn reset_starts_over() {
        let l = Limiter::default();
        for _ in 0..5 {
            assert!(l.check(TWICE, "a").is_ok());
            l.reset(TWICE, "a");
        }
    }

    #[test]
    fn only_the_last_forwarded_address_counts() {
        let mut h = HeaderMap::new();
        assert_eq!(forwarded_for(&h), None);
        h.append("x-forwarded-for", "6.6.6.6, 10.0.0.1".parse().unwrap());
        assert_eq!(forwarded_for(&h), Some([10, 0, 0, 1].into()));
        h.append("x-forwarded-for", "10.0.0.2".parse().unwrap());
        assert_eq!(forwarded_for(&h), Some([10, 0, 0, 2].into()));
    }

    #[test]
    fn ipv6_counts_by_network() {
        let key = |s: &str| address_key(s.parse().unwrap());
        assert_eq!(key("2001:db8::1"), key("2001:db8::ffff"));
        assert_ne!(key("2001:db8::1"), key("2001:db8:0:1::1"));
        assert_eq!(key("::ffff:10.0.0.1"), "10.0.0.1");
    }
}
