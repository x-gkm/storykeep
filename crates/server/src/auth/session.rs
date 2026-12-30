//! Cookie sessions. The cookie holds 32 random bytes (base64url); the DB stores only
//! their SHA-256. Expiry slides on use, bumped at most once a minute.

use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use sha2::{Digest, Sha256};
use sqlx::{PgExecutor, PgPool};
use storykeep_shared::{CLIENT_ID_HEADER, SESSION_COOKIE};
use uuid::Uuid;
use warp::{Filter, Rejection};

use crate::{
    error::{AppError, AppResult, reject},
    state::AppState,
};

/// Session lifetime (and cookie Max-Age), 30 days.
pub const SESSION_TTL_SECS: i64 = 30 * 24 * 60 * 60;
/// Don't bump `last_seen_at` more often than this.
const BUMP_INTERVAL_SECS: i64 = 60;

/// The authenticated caller.
#[derive(Debug, Clone)]
pub struct Session {
    pub user_id: Uuid,
    /// Raw cookie token (needed to re-issue the cookie).
    pub token: String,
    pub token_hash: Vec<u8>,
    /// The caller's event socket ([`CLIENT_ID_HEADER`]): changes it makes aren't
    /// echoed back to it.
    pub client: Option<Uuid>,
}

pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes[..]);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub fn session_cookie(token: &str, secure: bool) -> String {
    format!(
        "{SESSION_COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={SESSION_TTL_SECS}{}",
        if secure { "; Secure" } else { "" }
    )
}

pub fn clear_cookie(secure: bool) -> String {
    format!(
        "{SESSION_COOKIE}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{}",
        if secure { "; Secure" } else { "" }
    )
}

/// Creates a session row and returns the raw token for the cookie.
pub async fn create(db: &PgPool, user_id: Uuid) -> AppResult<String> {
    let token = generate_token();
    let hash = hash_token(&token);
    let expires_at = Utc::now() + chrono::Duration::seconds(SESSION_TTL_SECS);
    sqlx::query!(
        "INSERT INTO sessions (token_hash, user_id, expires_at) VALUES ($1, $2, $3)",
        hash,
        user_id,
        expires_at
    )
    .execute(db)
    .await?;
    Ok(token)
}

pub async fn delete(db: &PgPool, token_hash: &[u8]) -> AppResult<()> {
    sqlx::query!("DELETE FROM sessions WHERE token_hash = $1", token_hash)
        .execute(db)
        .await?;
    Ok(())
}

/// Ends every session of the user but the one with token hash `keep`; returns the ended ones.
pub async fn delete_others(
    db: impl PgExecutor<'_>,
    user: Uuid,
    keep: &[u8],
) -> AppResult<Vec<Vec<u8>>> {
    Ok(sqlx::query_scalar!(
        "DELETE FROM sessions WHERE user_id = $1 AND token_hash <> $2 RETURNING token_hash",
        user,
        keep
    )
    .fetch_all(db)
    .await?)
}

/// Looks up a session by raw token, sliding its expiry if due.
pub async fn lookup(db: &PgPool, token: &str) -> AppResult<Option<Session>> {
    let hash = hash_token(token);
    let row = sqlx::query!(
        r#"SELECT user_id, last_seen_at FROM sessions
           WHERE token_hash = $1 AND expires_at > now()"#,
        hash
    )
    .fetch_optional(db)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    if (Utc::now() - row.last_seen_at).num_seconds() >= BUMP_INTERVAL_SECS {
        let expires_at = Utc::now() + chrono::Duration::seconds(SESSION_TTL_SECS);
        sqlx::query!(
            "UPDATE sessions SET last_seen_at = now(), expires_at = $2 WHERE token_hash = $1",
            hash,
            expires_at
        )
        .execute(db)
        .await?;
    }
    Ok(Some(Session {
        user_id: row.user_id,
        token: token.to_owned(),
        token_hash: hash,
        client: None,
    }))
}

pub async fn delete_expired(db: &PgPool) -> AppResult<u64> {
    let res = sqlx::query!("DELETE FROM sessions WHERE expires_at <= now()")
        .execute(db)
        .await?;
    Ok(res.rows_affected())
}

/// Periodically deletes expired sessions.
pub fn spawn_cleanup(db: PgPool, every: Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(every);
        loop {
            interval.tick().await;
            match delete_expired(&db).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(deleted = n, "removed expired sessions"),
                Err(e) => tracing::warn!(error = %e, "session cleanup failed"),
            }
        }
    })
}

/// Requires a valid session cookie; rejects with 401 otherwise.
pub fn auth(state: AppState) -> impl Filter<Extract = (Session,), Error = Rejection> + Clone {
    warp::cookie::optional::<String>(SESSION_COOKIE)
        .and(warp::header::optional::<String>(CLIENT_ID_HEADER))
        .and_then(move |token: Option<String>, client: Option<String>| {
            let db = state.db.clone();
            async move {
                let token = token
                    .filter(|t| !t.is_empty())
                    .ok_or_else(|| reject(AppError::Unauthorized))?;
                match lookup(&db, &token).await {
                    Ok(Some(s)) => Ok(Session {
                        // A malformed id only means the change is echoed back.
                        client: client.and_then(|c| c.parse().ok()),
                        ..s
                    }),
                    Ok(None) => Err(reject(AppError::Unauthorized)),
                    Err(e) => Err(reject(e)),
                }
            }
        })
}

/// Header value required on state-changing requests (CSRF protection).
pub const CSRF_HEADER: &str = "x-requested-with";
pub const CSRF_VALUE: &str = "storykeep";

/// Rejects with 403 unless `X-Requested-With: storykeep` is present.
pub fn csrf() -> impl Filter<Extract = (), Error = Rejection> + Clone {
    warp::header::optional::<String>(CSRF_HEADER)
        .and_then(|v: Option<String>| async move {
            if v.as_deref() == Some(CSRF_VALUE) {
                Ok(())
            } else {
                Err(reject(AppError::forbidden(
                    "missing or invalid X-Requested-With header",
                )))
            }
        })
        .untuple_one()
}
