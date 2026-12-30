use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use storykeep_server::{
    AppState, account, app, config::Config, routes::static_files::Client, spawn_background_tasks,
    state::connect_db,
};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,storykeep_server=debug")),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {}
        ["reset-password", username] => {
            let url = std::env::var("DATABASE_URL").context("DATABASE_URL is not set")?;
            let db = connect_db(&url, 1).await?;
            let new = account::reset_password(&db, username).await?;
            println!("New password of {username}: {new}");
            return Ok(());
        }
        _ => bail!("usage: storykeep-server [reset-password <username>]"),
    }

    let config = Config::from_env()?;
    let state = AppState::init(&config).await?;
    spawn_background_tasks(state.clone());

    if config.cookie_secure {
        tracing::info!("session cookies need HTTPS (COOKIE_SECURE=false to allow plain HTTP)");
    } else if !config.bind_addr.ip().is_loopback() {
        tracing::warn!("COOKIE_SECURE is off: session cookies can be read on the way");
    }

    let client = client(config.static_dir.clone());

    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    tracing::info!(addr = %config.bind_addr, "listening");
    warp::serve(app(state, client))
        .incoming(listener)
        .graceful(async {
            stop_signal().await;
            tracing::info!("shutting down");
        })
        .run()
        .await;
    Ok(())
}

/// Ctrl-C, or being told to stop by whatever runs the server (SIGTERM).
async fn stop_signal() {
    use tokio::signal::{
        ctrl_c,
        unix::{SignalKind, signal},
    };
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        Err(_) => {
            let _ = ctrl_c().await;
        }
    }
}

/// Where to serve the client from: `STATIC_DIR` if set, else the embedded copy (`bundle`
/// feature), else `./dist`. `None` (API only) if that has no `index.html`.
fn client(static_dir: Option<PathBuf>) -> Option<Client> {
    #[cfg(feature = "bundle")]
    if static_dir.is_none() {
        if storykeep_server::routes::static_files::embedded_has_index() {
            tracing::info!("serving the embedded client");
            return Some(Client::Embedded);
        }
        tracing::warn!("the embedded client has no index.html; serving API only");
        return None;
    }
    let dir = static_dir.unwrap_or_else(|| "dist".into());
    if dir.join("index.html").is_file() {
        tracing::info!(dir = %dir.display(), "serving static files");
        Some(Client::Dir(dir))
    } else {
        tracing::info!(
            dir = %dir.display(),
            "no index.html in static dir; serving API only"
        );
        None
    }
}
