//! Storykeep backend: warp + sqlx (Postgres) + S3.
//!
//! Modules: `config` (env), `state` (DB pool/migrations/S3 wiring), `storage` (S3),
//! `auth` (sessions, passwords, CSRF), `routes` (one module per API area),
//! `validate` (input limits), `error` (`ApiError` mapping), `events` (live updates over
//! WebSockets), `limit` (rate limits).

pub mod account;
pub mod auth;
pub mod config;
pub mod error;
pub mod events;
pub mod headers;
pub mod limit;
pub mod routes;
pub mod state;
pub mod storage;
pub mod validate;

use std::time::Duration;

pub use routes::{api, app};
pub use state::AppState;

/// Spawns periodic maintenance: expired-session cleanup, emptying the trash and orphaned-image GC.
pub fn spawn_background_tasks(state: AppState) {
    auth::session::spawn_cleanup(state.db.clone(), Duration::from_secs(15 * 60));
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60 * 60));
        loop {
            interval.tick().await;
            match routes::boxes::empty_trash(&state).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(deleted = n, "emptied the trash"),
                Err(e) => tracing::warn!(error = %e, "emptying the trash failed"),
            }
            match routes::images::gc_orphans(&state, Duration::from_secs(24 * 60 * 60)).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(deleted = n, "removed orphaned images"),
                Err(e) => tracing::warn!(error = %e, "image GC failed"),
            }
        }
    });
}
