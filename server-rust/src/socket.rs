//! The Socket.IO events that the React client uses to run code.
//!
//! Socketioxide calls handlers in the order in which messages arrive, but polls the
//! futures they return on any thread. Whatever depends on the order (typed input, or
//! a stop right after a run) therefore happens before the `async` block.

use std::{sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use socketioxide::{
    SendError, SocketError,
    extract::{SocketRef, TryData},
};
use tokio::{
    sync::mpsc,
    time::{Instant, sleep, timeout_at},
};

use crate::{
    runner::{Chunk, Source},
    session::{RegisteredRun, RunRequest, Session},
};

/// Output is sent in batches: at most this often, unless a batch grows large.
const BATCH_TIME: Duration = Duration::from_millis(50);
const BATCH_BYTES: usize = 64 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Output<'a> {
    session_id: &'a str,
    r#type: &'static str,
    data: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Exit<'a> {
    session_id: &'a str,
    code: i64,
    execution_time: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Failure<'a> {
    /// Without it the client does not know which console to show the message in.
    session_id: Option<&'a str>,
    message: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stop {
    session_id: String,
}

pub fn listen(socket: &SocketRef, session: &Arc<Session>) {
    let on_run = {
        let session = session.clone();
        move |socket: SocketRef, TryData::<Value>(data)| {
            let data = data.unwrap_or_default();
            let run_id = data["sessionId"].as_str().map(str::to_owned);
            let request = serde_json::from_value::<RunRequest>(data);
            let run = request.map(|request| session.register(request));
            async move {
                match run {
                    Ok(Some(run)) => execute(&socket, &session, run).await,
                    Ok(None) => {} // the session is closing, so nobody waits for a result
                    Err(error) => {
                        tracing::warn!("malformed run request: {error}");
                        let message = "The server did not understand the request.";
                        let session_id = run_id.as_deref();
                        emit(
                            &socket,
                            "error",
                            &Failure {
                                session_id,
                                message,
                            },
                        )
                        .await;
                    }
                }
            }
        }
    };
    let on_input = {
        let session = session.clone();
        move |TryData::<String>(text)| {
            if let Ok(text) = text {
                session.input(text);
            }
            async {}
        }
    };
    let on_stop = {
        let session = session.clone();
        move |TryData::<Stop>(request)| {
            if let Ok(request) = request {
                session.stop(&request.session_id);
            }
            async {}
        }
    };
    socket.on("run", on_run);
    socket.on("input", on_input);
    socket.on("stop", on_stop);
}

async fn execute(socket: &SocketRef, session: &Session, run: RegisteredRun) {
    let run_id = run.id().to_owned();
    let (sender, receiver) = mpsc::channel(16);
    let (outcome, ()) = tokio::join!(
        session.run(run, sender),
        send_output(socket, &run_id, receiver)
    );

    if let Some(message) = &outcome.message {
        let data = &format!("{message}\n");
        emit(
            socket,
            "output",
            &Output {
                session_id: &run_id,
                r#type: "stderr",
                data,
            },
        )
        .await;
    }
    let execution_time = outcome.time.as_millis() as u64;
    emit(
        socket,
        "exit",
        &Exit {
            session_id: &run_id,
            code: outcome.code,
            execution_time,
        },
    )
    .await;
}

/// Pass on output until the run ends.
async fn send_output(socket: &SocketRef, run_id: &str, mut receiver: mpsc::Receiver<Chunk>) {
    while let Some(first) = receiver.recv().await {
        let deadline = Instant::now() + BATCH_TIME;
        let mut size = first.text.len();
        let mut batch = vec![first];
        while size < BATCH_BYTES {
            let Ok(Some(chunk)) = timeout_at(deadline, receiver.recv()).await else {
                break;
            };
            size += chunk.text.len();
            append(&mut batch, chunk);
        }
        for Chunk { source, text } in &batch {
            let r#type = match source {
                Source::Stdout => "stdout",
                Source::Stderr => "stderr",
            };
            emit(
                socket,
                "output",
                &Output {
                    session_id: run_id,
                    r#type,
                    data: text,
                },
            )
            .await;
        }
    }
}

/// Add a chunk to a batch, joining it to the last one if both have the same source.
fn append(batch: &mut Vec<Chunk>, chunk: Chunk) {
    match batch.last_mut() {
        Some(last) if last.source == chunk.source => last.text.push_str(&chunk.text),
        _ => batch.push(chunk),
    }
}

/// Send an event, waiting while the connection has too much to send already.
/// Without the wait the library drops the event.
async fn emit<T: Serialize>(socket: &SocketRef, event: &str, data: &T) {
    while let Err(error) = socket.emit(event, data) {
        match error {
            SendError::Socket(SocketError::InternalChannelFull) => {
                sleep(Duration::from_millis(5)).await
            }
            SendError::Socket(SocketError::Closed) => return, // nobody is listening any more
            SendError::Serialize(error) => {
                return tracing::error!("could not send {event}: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_neighbouring_output_from_the_same_source() {
        let chunk = |source, text: &str| Chunk {
            source,
            text: text.into(),
        };
        let mut batch = vec![chunk(Source::Stdout, "a")];
        for next in [
            chunk(Source::Stdout, "b"),
            chunk(Source::Stderr, "c"),
            chunk(Source::Stdout, "d"),
        ] {
            append(&mut batch, next);
        }
        assert_eq!(
            batch,
            [
                chunk(Source::Stdout, "ab"),
                chunk(Source::Stderr, "c"),
                chunk(Source::Stdout, "d")
            ]
        );
    }

    #[test]
    fn uses_the_field_names_the_client_expects() {
        let output = Output {
            session_id: "1",
            r#type: "stdout",
            data: "hi",
        };
        assert_eq!(
            serde_json::to_string(&output).unwrap(),
            r#"{"sessionId":"1","type":"stdout","data":"hi"}"#
        );
        let exit = Exit {
            session_id: "1",
            code: 0,
            execution_time: 5,
        };
        assert_eq!(
            serde_json::to_string(&exit).unwrap(),
            r#"{"sessionId":"1","code":0,"executionTime":5}"#
        );
    }
}
