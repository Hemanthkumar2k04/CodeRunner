//! The CodeRunner server. See README.md for what it can do so far.

mod api;
mod config;
mod docker;
mod files;
mod language;
mod queue;
mod rate;
mod runner;
mod server;
mod session;
mod socket;
mod subnets;

use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, header, request::Parts},
    routing::{get, post},
};
use socketioxide::{SocketIo, extract::SocketRef};
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
    time::timeout,
};
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

use crate::{config::Config, docker::Docker, server::Server};

/// Room for the largest allowed run request, including JSON escapes.
const MAX_MESSAGE_BYTES: usize = 2 * files::MAX_TOTAL_BYTES;

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().init();
    let config = Arc::new(Config::from_env()?);
    let docker = Docker::connect(config.clone()).await?;
    // Left over if the server was killed.
    docker
        .remove_everything()
        .await
        .context("removing old containers")?;
    for image in docker.missing_images().await {
        tracing::warn!("the image {image} has not been built, see README.md");
    }
    let port = config.port;
    let server = Arc::new(Server::new(config, docker));

    let (socket_layer, io) = SocketIo::builder()
        .max_payload(MAX_MESSAGE_BYTES as u64)
        .ws_max_message_size(MAX_MESSAGE_BYTES)
        .ws_max_frame_size(MAX_MESSAGE_BYTES)
        .build_layer();
    let on_connect = {
        let server = server.clone();
        move |socket: SocketRef| {
            socket::connect(&socket, &server);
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
        .route("/api/run", post(api::run))
        .layer(DefaultBodyLimit::max(MAX_MESSAGE_BYTES))
        .with_state(server.clone())
        .layer(socket_layer)
        .layer(
            CorsLayer::new()
                .allow_methods(Any)
                .allow_headers(Any)
                .allow_origin(AllowOrigin::predicate(is_same_host)),
        )
        .into_make_service_with_connect_info::<SocketAddr>();

    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
        .with_context(|| format!("cannot listen on port {port}"))?;
    tracing::info!("listening on http://localhost:{port}");
    tokio::select! {
        result = async { axum::serve(listener, app).await } => result?,
        () = server.remove_unused() => {}
        result = shutdown_requested() => result?,
    }

    tracing::info!("shutting down");
    if timeout(SHUTDOWN_TIMEOUT, server.close_all()).await.is_err() {
        tracing::warn!("some sessions did not close in time");
    }
    server.docker.remove_everything().await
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
