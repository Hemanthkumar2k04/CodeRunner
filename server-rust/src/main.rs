//! The CodeRunner server. See README.md for what it can do so far.

mod config;
mod docker;
mod files;
mod runner;
mod session;
mod socket;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    http::{HeaderValue, header, request::Parts},
    routing::get,
};
use futures_util::future::join_all;
use socketioxide::{SocketIo, extract::SocketRef};
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
    time::timeout,
};
use tower_http::cors::{Any, CorsLayer};

use crate::{
    config::Config,
    docker::Docker,
    session::{Session, lock},
};

/// Room for the largest allowed run request, including JSON escapes.
const MAX_MESSAGE_BYTES: usize = 2 * files::MAX_TOTAL_BYTES;

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

type Sessions = Arc<Mutex<HashMap<String, Arc<Session>>>>;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().init();
    let config = Arc::new(Config::from_env()?);
    let docker = Docker::connect().await?;
    // Left over if the server was killed.
    docker
        .remove_everything()
        .await
        .context("removing old containers")?;

    let sessions = Sessions::default();
    let (socket_layer, io) = SocketIo::builder()
        .max_payload(MAX_MESSAGE_BYTES as u64)
        .ws_max_message_size(MAX_MESSAGE_BYTES)
        .ws_max_frame_size(MAX_MESSAGE_BYTES)
        .build_layer();
    let on_connect = {
        let (docker, config, sessions) = (docker.clone(), config.clone(), sessions.clone());
        move |socket: SocketRef| {
            connect(&socket, &docker, &config, &sessions);
            async {}
        }
    };
    io.ns("/", on_connect);

    let started = Instant::now();
    let health = move || async move {
        Json(serde_json::json!({ "status": "ok", "uptime": started.elapsed().as_secs_f64() }))
    };
    let app = Router::new()
        .route("/api/health", get(health))
        .layer(socket_layer)
        .layer(
            CorsLayer::new()
                .allow_methods(Any)
                .allow_headers(Any)
                .allow_origin(tower_http::cors::AllowOrigin::predicate(is_same_host)),
        );

    let listener = TcpListener::bind(("0.0.0.0", config.port))
        .await
        .with_context(|| format!("cannot listen on port {}", config.port))?;
    tracing::info!("listening on http://localhost:{}", config.port);
    tokio::select! {
        result = async { axum::serve(listener, app).await } => result?,
        result = shutdown_requested() => result?,
    }

    tracing::info!("shutting down");
    let open: Vec<_> = lock(&sessions).values().cloned().collect();
    if timeout(
        SHUTDOWN_TIMEOUT,
        join_all(open.iter().map(|session| session.close())),
    )
    .await
    .is_err()
    {
        tracing::warn!("some sessions did not close in time");
    }
    docker.remove_everything().await
}

fn connect(socket: &SocketRef, docker: &Docker, config: &Arc<Config>, sessions: &Sessions) {
    let id = socket.id.to_string();
    tracing::info!("connected: {id}");
    let session = Arc::new(Session::new(id.clone(), docker.clone(), config.clone()));
    lock(sessions).insert(id.clone(), session.clone());
    socket::listen(socket, &session);

    let sessions = sessions.clone();
    socket.on_disconnect(move || async move {
        session.close().await;
        lock(&sessions).remove(&id);
        tracing::info!("disconnected: {id}");
    });
}

/// Whether a page comes from this machine, on whichever port. The development
/// client is served by Vite on another port than the server.
fn is_same_host(origin: &HeaderValue, request: &Parts) -> bool {
    let host_of = |value: &str| {
        let authority: axum::http::uri::Authority = value.parse().ok()?;
        Some(authority.host().to_ascii_lowercase())
    };
    let origin = origin
        .to_str()
        .ok()
        .and_then(|origin| origin.split_once("://"))
        .and_then(|(_, rest)| host_of(rest));
    let host = request
        .headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .and_then(host_of);
    origin.is_some() && origin == host
}

/// Wait for Ctrl+C or for `docker stop`.
async fn shutdown_requested() -> Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result?,
        _ = terminate.recv() => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(origin: &str, host: &str) -> bool {
        let request = axum::http::Request::builder()
            .header(header::HOST, host)
            .body(())
            .unwrap();
        is_same_host(
            &HeaderValue::from_str(origin).unwrap(),
            &request.into_parts().0,
        )
    }

    #[test]
    fn allows_other_ports_of_the_same_host_only() {
        assert!(allowed("http://localhost:5173", "localhost:3000"));
        assert!(allowed("http://192.168.0.114:5173", "192.168.0.114:3000"));
        assert!(!allowed("https://example.com", "localhost:3000"));
        assert!(!allowed("http://localhost.example.com", "localhost:3000"));
        assert!(!allowed("null", "localhost:3000"));
    }
}
