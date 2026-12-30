//! Changing passwords and deleting accounts, for the API and for whoever runs the server
//! (`storykeep-server reset-password <username>`: there is no e-mail to send a link to).

use anyhow::{Context, Result, bail};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    auth::{password, session},
    error::AppResult,
    state::AppState,
};

/// Sets a new password and ends every session but `keep` (a token hash). Returns the ended
/// ones, whose sockets are still to be closed.
pub async fn set_password(
    db: &PgPool,
    user: Uuid,
    new: String,
    keep: &[u8],
) -> AppResult<Vec<Vec<u8>>> {
    let hash = password::hash(new).await?;
    let mut tx = db.begin().await?;
    sqlx::query!(
        "UPDATE users SET password_hash = $2 WHERE id = $1",
        user,
        hash
    )
    .execute(&mut *tx)
    .await?;
    let ended = session::delete_others(&mut *tx, user, keep).await?;
    tx.commit().await?;
    Ok(ended)
}

/// Gives `username` a random password, which it returns, and signs them out everywhere.
pub async fn reset_password(db: &PgPool, username: &str) -> Result<String> {
    let user = sqlx::query_scalar!(
        "SELECT id FROM users WHERE username = $1::text::citext",
        username
    )
    .fetch_optional(db)
    .await
    .context("looking up the user")?;
    let Some(user) = user else {
        bail!("there is no user {username:?}");
    };
    let new: String = session::generate_token().chars().take(16).collect();
    set_password(db, user, new.clone(), &[]).await?;
    Ok(new)
}

/// Deletes the account with its boxes, items, photos and connections.
pub async fn delete(state: &AppState, user: Uuid) -> AppResult<()> {
    let mut tx = state.db.begin().await?;
    // Locked, so no upload slips in between (see `images::upload`).
    sqlx::query!("SELECT id FROM users WHERE id = $1 FOR UPDATE", user)
        .fetch_optional(&mut *tx)
        .await?;
    let photos = sqlx::query_scalar!("SELECT s3_key FROM images WHERE owner_id = $1", user)
        .fetch_all(&mut *tx)
        .await?;
    let sessions = session::delete_others(&mut *tx, user, &[]).await?;
    // Their boxes with everything in them, and what they put into boxes of others.
    sqlx::query!("DELETE FROM memory_boxes WHERE owner_id = $1", user)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM box_items WHERE author_id = $1", user)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM users WHERE id = $1", user)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    for hash in sessions {
        state.events.end_session(&hash);
    }
    // Nothing points at these any more: nobody can open them, whether or not this works.
    for key in photos {
        if let Err(e) = state.storage.delete(&key).await {
            tracing::warn!(error = ?e, key, "could not delete a photo of a deleted account");
        }
    }
    Ok(())
}
