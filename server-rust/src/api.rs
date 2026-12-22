//! `POST /api/run`: run a program and return everything it printed at once.

use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use axum::{
    Json,
    extract::{ConnectInfo, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc;

use crate::{
    files::SourceFile,
    language::Job,
    runner::{Chunk, Source},
    server::Server,
    session::Visitor,
};

#[derive(Deserialize)]
pub struct Request {
    language: String,
    files: Vec<SourceFile>,
}

pub async fn run(
    State(server): State<Arc<Server>>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    request: Result<Json<Request>, JsonRejection>,
) -> Response {
    if !server.api_rate.allows(address.ip()) {
        let message = "Too many execution requests. Please wait and try again.";
        return failure(StatusCode::TOO_MANY_REQUESTS, message);
    }
    let request = match request {
        Ok(Json(request)) => request,
        Err(error) => return failure(error.status(), &error.body_text()),
    };
    let job = match Job::new(&request.language, request.files) {
        Ok(job) => job,
        Err(message) => return failure(StatusCode::BAD_REQUEST, &message),
    };

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let id = format!("api-{}", NEXT_ID.fetch_add(1, Ordering::Relaxed));
    let session = server.open(id.clone(), Visitor::Script);
    let Ok(run) = session.register(id, job) else {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "The server is shutting down.",
        );
    };
    // Ends the program if the caller hangs up, because that drops this function. The
    // task itself has to go on in that case, to remove the container.
    let _stop = run.stop_handle().drop_guard();
    let (respond, response) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (sender, receiver) = mpsc::channel(16);
        let result = tokio::join!(session.run(run, sender), collect(receiver));
        let _ = respond.send(result);
        server.close(&session).await;
    });

    match response.await {
        Ok((Ok(outcome), (stdout, mut stderr))) => {
            if let Some(message) = outcome.message {
                stderr.push_str(&message);
                stderr.push('\n');
            }
            Json(json!({
                "stdout": stdout,
                "stderr": stderr,
                "exitCode": outcome.code,
                "executionTime": outcome.time.as_millis() as u64,
            }))
            .into_response()
        }
        Ok((Err(busy), _)) => failure(StatusCode::SERVICE_UNAVAILABLE, &busy.to_string()),
        Err(_) => failure(StatusCode::INTERNAL_SERVER_ERROR, "The run failed."),
    }
}

fn failure(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

async fn collect(mut output: mpsc::Receiver<Chunk>) -> (String, String) {
    let (mut stdout, mut stderr) = (String::new(), String::new());
    while let Some(Chunk { source, text }) = output.recv().await {
        match source {
            Source::Stdout => stdout.push_str(&text),
            Source::Stderr => stderr.push_str(&text),
            Source::System => {}
        }
    }
    (stdout, stderr)
}
