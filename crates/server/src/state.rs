//! Shared application state and startup wiring (DB pool, migrations, S3).

use std::time::Duration;

use anyhow::{Context, Result};
use sqlx::{PgPool, postgres::PgPoolOptions};

use crate::{config::Config, events::Events, limit::Limiter, storage::Storage};

#[derive(Clone, Debug)]
pub struct AppState {
    pub db: PgPool,
    pub storage: Storage,
    pub cookie_secure: bool,
    /// Requests come through our own proxy: believe its `X-Forwarded-For`.
    pub trust_proxy: bool,
    /// Open event sockets (live updates).
    pub events: Events,
    pub limiter: Limiter,
}

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

pub async fn connect_db(url: &str, max_connections: u32) -> Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect(url)
        .await
        .context("connecting to Postgres")?;
    MIGRATOR.run(&pool).await.context("running migrations")?;
    Ok(pool)
}

impl AppState {
    /// Connects to Postgres (running migrations) and S3 (creating the bucket).
    pub async fn init(config: &Config) -> Result<Self> {
        let db = connect_db(&config.database_url, config.database_max_connections).await?;
        let storage = Storage::new(&config.s3).await?;
        storage.ensure_bucket().await?;
        Ok(Self {
            db,
            storage,
            cookie_secure: config.cookie_secure,
            trust_proxy: config.trust_proxy,
            events: Events::default(),
            limiter: Limiter::default(),
        })
    }
}
