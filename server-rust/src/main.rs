//! The CodeRunner server. See README.md.

mod access;
mod api;
mod client;
mod config;
mod docker;
mod files;
mod internet;
mod kernel;
mod language;
mod notebook;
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

use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request},
    middleware::from_fn_with_state,
    routing::{get, post},
    serve::ListenerExt,
};
use socketioxide::{SocketIo, extract::SocketRef};
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
    time::timeout,
};

use crate::{client::Client, config::Config, docker::Docker, internet::Control, server::Server};

/// Room for the largest allowed run request, including JSON escapes.
const MAX_MESSAGE_BYTES: usize = 2 * files::MAX_TOTAL_BYTES;

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> Result<()> {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    match arguments[..] {
        [] => serve().await,
        ["internet"] => internet::command(config::port()?, "").await,
        ["internet", state @ ("on" | "off")] => internet::command(config::port()?, state).await,
        _ => bail!("usage: coderunner-server [internet [on|off]]"),
    }
}

async fn serve() -> Result<()> {
    tracing_subscriber::fmt().init();
    let config = Arc::new(Config::from_env()?);
    let docker = Docker::connect(config.clone()).await?;
    // Left over if the server was killed.
    docker
        .remove_everything()
        .await
        .context("removing old containers")?;
    docker.check_network().await?;
    if config.internet {
        docker.create_internet().await?;
    }
    for image in docker.missing_images().await {
        tracing::warn!("the image {image} has not been built, see README.md");
    }
    let port = config.port;
    let client = Client::new(&config.client_dir);
    let server = Arc::new(Server::new(config.clone(), docker));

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
        .fallback(move |request: Request| client.serve(request))
        .layer(DefaultBodyLimit::max(MAX_MESSAGE_BYTES))
        .with_state(server.clone())
        .layer(socket_layer)
        .layer(from_fn_with_state(config.clone(), access::guard)) // the last one runs first
        .into_make_service_with_connect_info::<SocketAddr>();

    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
        .with_context(|| format!("cannot listen on port {port}"))?
        // Send small messages at once, instead of waiting for more to send.
        .tap_io(|connection| {
            let _ = connection.set_nodelay(true);
        });
    let control = Control::new(port)?;
    let internet = if config.internet { "on" } else { "off" };
    tracing::info!("programs start with the internet {internet}");
    tracing::info!("open to this computer{}", config.allowed_networks);
    tracing::info!("listening on http://localhost:{port}");
    tokio::select! {
        result = async { axum::serve(listener, app).await } => result?,
        () = server.remove_unused() => {}
        () = control.listen(&server) => {}
        result = shutdown_requested() => result?,
    }

    tracing::info!("shutting down");
    if timeout(SHUTDOWN_TIMEOUT, server.close_all()).await.is_err() {
        tracing::warn!("some sessions did not close in time");
    }
    server.docker.remove_everything().await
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
