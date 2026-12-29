//! Argon2id password hashing (run on the blocking pool; it's CPU heavy).

use std::sync::OnceLock;

use anyhow::{Context, Result, anyhow};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use tokio::sync::Semaphore;

/// Hashes worked out at the same time: each takes a core and 19 MiB for a while, and the
/// rest of the server needs some too.
static HASHING: Semaphore = Semaphore::const_new(4);

pub async fn hash(password: String) -> Result<String> {
    let _turn = HASHING.acquire().await?;
    tokio::task::spawn_blocking(move || hash_blocking(&password))
        .await
        .context("password hashing task failed")?
}

fn hash_blocking(password: &str) -> Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| anyhow!("hashing password: {e}"))
}

/// Verifies `password` against a PHC hash. With `None` it verifies against a dummy
/// hash so unknown usernames take as long as wrong passwords.
pub async fn verify(password: String, phc: Option<String>) -> Result<bool> {
    let _turn = HASHING.acquire().await?;
    tokio::task::spawn_blocking(move || {
        let phc = match phc {
            Some(p) => p,
            None => {
                let dummy = dummy_hash()?;
                let _ = verify_blocking(&password, dummy);
                return Ok(false);
            }
        };
        verify_blocking(&password, &phc)
    })
    .await
    .context("password verify task failed")?
}

fn verify_blocking(password: &str, phc: &str) -> Result<bool> {
    let parsed = PasswordHash::new(phc).map_err(|e| anyhow!("stored hash is invalid: {e}"))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

fn dummy_hash() -> Result<&'static str> {
    static DUMMY: OnceLock<String> = OnceLock::new();
    if let Some(h) = DUMMY.get() {
        return Ok(h);
    }
    let h = hash_blocking("storykeep-dummy-password")?;
    Ok(DUMMY.get_or_init(|| h))
}
