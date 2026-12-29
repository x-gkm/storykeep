//! Configuration read from environment variables.

use std::{net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result};

pub const DEFAULT_MAX_CONNECTIONS: u32 = 16;

#[derive(Debug, Clone)]
pub struct S3Config {
    pub endpoint: String,
    pub region: String,
    pub access_key: String,
    pub secret_key: String,
    pub bucket: String,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    /// `DATABASE_MAX_CONNECTIONS`: hosted databases allow only so many.
    pub database_max_connections: u32,
    pub s3: S3Config,
    pub bind_addr: SocketAddr,
    /// `STATIC_DIR`, if set: serve the client from this directory. Unset: the client
    /// embedded in the binary (`bundle` feature), else `dist`.
    pub static_dir: Option<PathBuf>,
    /// `COOKIE_SECURE`: only send the session cookie over HTTPS. Unset: on, unless the
    /// server only listens on this machine (local development).
    pub cookie_secure: bool,
    /// `TRUST_PROXY`: the server is only reachable through a reverse proxy that sets
    /// `X-Forwarded-For`, so rate limits count the address found there.
    pub trust_proxy: bool,
}

fn required(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("missing environment variable {name}"))
}

fn optional(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

pub fn parse_bool(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn cookie_secure(setting: Option<&str>, bind_addr: SocketAddr) -> bool {
    setting.map_or(!bind_addr.ip().is_loopback(), parse_bool)
}

impl S3Config {
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            endpoint: required("S3_ENDPOINT")?,
            region: optional("S3_REGION").unwrap_or_else(|| "us-east-1".to_owned()),
            access_key: required("S3_ACCESS_KEY")?,
            secret_key: required("S3_SECRET_KEY")?,
            bucket: required("S3_BUCKET")?,
        })
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let bind_addr: SocketAddr = optional("BIND_ADDR")
            .unwrap_or_else(|| "127.0.0.1:3030".to_owned())
            .parse()
            .context("BIND_ADDR must be a socket address like 127.0.0.1:3030")?;
        Ok(Self {
            database_url: required("DATABASE_URL")?,
            database_max_connections: optional("DATABASE_MAX_CONNECTIONS")
                .map_or(Ok(DEFAULT_MAX_CONNECTIONS), |v| v.trim().parse())
                .context("DATABASE_MAX_CONNECTIONS must be a number")?,
            s3: S3Config::from_env()?,
            bind_addr,
            static_dir: optional("STATIC_DIR").map(Into::into),
            cookie_secure: cookie_secure(optional("COOKIE_SECURE").as_deref(), bind_addr),
            trust_proxy: optional("TRUST_PROXY").is_some_and(|v| parse_bool(&v)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_are_secure_unless_local_or_told_otherwise() {
        let local = "127.0.0.1:3030".parse().unwrap();
        let public = "0.0.0.0:3030".parse().unwrap();
        assert!(!cookie_secure(None, local));
        assert!(cookie_secure(None, public));
        assert!(cookie_secure(Some("true"), local));
        assert!(!cookie_secure(Some("false"), public));
    }
}
