//! The Socket.IO events that the notebook editor uses. As in `socket.rs`, everything
//! that depends on the order of messages happens before the `async` blocks.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;
use socketioxide::extract::{SocketRef, TryData};
use tokio::sync::mpsc;

use crate::{
    kernel::{self, Event, Kernel, Kind, NOT_RUN, Phase, Status},
    session::{OpenKernel, Session},
    socket::{Piece, emit, next_batch},
};

/// For a kernel that this connection does not have, usually because the connection was
/// lost and the browser opened a new one.
const GONE: &str = "The kernel of this notebook is gone, and so are its variables. \
                    Run a cell to start a new one.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    /// The client's ID of the file.
    notebook_id: String,
    #[serde(default)]
    language: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Execute {
    kernel_id: String,
    cell_id: String,
    code: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    kernel_id: String,
}

pub fn listen(socket: &SocketRef, session: &Arc<Session>) {
    let on_start = {
        let session = session.clone();
        move |socket: SocketRef, TryData::<Start>(request)| {
            let opened = request.map(
                |Start {
                     notebook_id,
                     language,
                 }| {
                    let opened = match language.as_deref() {
                        None | Some("python") => session.open_kernel(&notebook_id),
                        Some(_) => Err("Notebooks can only run Python.".to_owned()),
                    };
                    (notebook_id, opened)
                },
            );
            async move {
                match opened {
                    Err(error) => tracing::warn!("malformed kernel:start: {error}"),
                    Ok((notebook, Err(message))) => {
                        fail(&socket, &notebook, &message).await;
                        send_status(&socket, None, Status::Dead).await;
                    }
                    Ok((notebook, Ok(OpenKernel::Existing(kernel)))) => {
                        if kernel.wake() == Phase::Ready {
                            send_started(&socket, &notebook, &kernel.id).await;
                        }
                    }
                    Ok((_, Ok(OpenKernel::New(kernel, _unfinished)))) => {
                        let (sender, receiver) = mpsc::channel(16);
                        let sending = send_events(&socket, &kernel, receiver);
                        tokio::join!(kernel::run(&kernel, &session, sender), sending);
                    }
                }
            }
        }
    };
    let on_execute = {
        let session = session.clone();
        move |socket: SocketRef, TryData::<Execute>(request)| {
            let result = request.map(
                |Execute {
                     kernel_id,
                     cell_id,
                     code,
                 }| {
                    let kernel = session.kernel(&kernel_id);
                    let result = kernel.map(|kernel| kernel.execute(cell_id.clone(), code));
                    (kernel_id, cell_id, result)
                },
            );
            async move {
                match result {
                    Err(error) => tracing::warn!("malformed kernel:execute: {error}"),
                    Ok((_, _, Some(Ok(false)))) => {} // the kernel will say when it starts
                    // If the notebook was closed and opened again while a cell runs, the
                    // client does not know that the kernel is busy.
                    Ok((kernel, _, Some(Ok(true)))) => {
                        send_status(&socket, Some(&kernel), Status::Busy).await;
                    }
                    Ok((kernel, cell, Some(Err(message)))) => {
                        end_cell(&socket, &kernel, &cell, message).await;
                    }
                    Ok((kernel, cell, None)) => {
                        end_cell(&socket, &kernel, &cell, GONE).await;
                        send_status(&socket, Some(&kernel), Status::Dead).await;
                    }
                }
            }
        }
    };
    socket.on("kernel:start", on_start);
    socket.on("kernel:execute", on_execute);

    type Act = fn(&Kernel) -> Vec<String>;
    let events: [(&str, Act); 3] = [
        ("kernel:interrupt", Kernel::interrupt),
        ("kernel:restart", Kernel::restart),
        ("kernel:shutdown", Kernel::shut_down),
    ];
    for (event, act) in events {
        let session = session.clone();
        let on_event = move |socket: SocketRef, TryData::<Target>(request)| {
            let result = request.map(|Target { kernel_id }| {
                let dropped = session.kernel(&kernel_id).map(|kernel| act(&kernel));
                (kernel_id, dropped)
            });
            async move {
                match result {
                    Err(error) => tracing::warn!("malformed {event}: {error}"),
                    Ok((kernel, Some(dropped))) => {
                        for cell in dropped {
                            end_cell(&socket, &kernel, &cell, NOT_RUN).await;
                        }
                    }
                    Ok((kernel, None)) => {
                        let error = json!({ "kernelId": kernel, "error": GONE });
                        emit(&socket, "kernel:error", &error).await;
                        send_status(&socket, Some(&kernel), Status::Dead).await;
                    }
                }
            }
        };
        socket.on(event, on_event);
    }
}

/// Pass on what a kernel says until it is gone.
async fn send_events(socket: &SocketRef, kernel: &Kernel, mut receiver: mpsc::Receiver<Event>) {
    let id = kernel.id.as_str();
    // Until then the client has no ID for the kernel, and `null` stands for that.
    let mut started = false;
    while let Some(batch) = next_batch(&mut receiver).await {
        for event in batch {
            match event {
                Event::Started => {
                    started = true;
                    send_started(socket, &kernel.notebook, id).await;
                }
                Event::Status(status) => {
                    send_status(socket, started.then_some(id), status).await;
                }
                Event::CellStarted { cell, count } => {
                    let data = json!({ "kernelId": id, "cellId": cell, "executionCount": count });
                    emit(socket, "kernel:execution_started", &data).await;
                }
                Event::Output {
                    cell,
                    kind,
                    content,
                } => send_output(socket, id, &cell, kind, &content).await,
                Event::CellDone { cell } => send_cell_done(socket, id, &cell).await,
                Event::Failed(message) => fail(socket, &kernel.notebook, &message).await,
                Event::Restarted => send_done(socket, "kernel:restarted", id).await,
                Event::Interrupted => send_done(socket, "kernel:interrupted", id).await,
                Event::ShutDown => send_done(socket, "kernel:shutdown_complete", id).await,
            }
        }
    }
}

impl Piece for Event {
    fn size(&self) -> Option<usize> {
        match self {
            Self::Output { content, .. } => Some(content.len()),
            _ => None,
        }
    }

    fn join(&mut self, next: Self) -> Option<Self> {
        match (self, next) {
            (
                Self::Output {
                    cell,
                    kind,
                    content,
                },
                Self::Output {
                    cell: next_cell,
                    kind: next_kind,
                    content: more,
                },
            ) if *cell == next_cell && *kind == next_kind && next_kind != Kind::Image => {
                content.push_str(&more);
                None
            }
            (_, next) => Some(next),
        }
    }
}

async fn send_started(socket: &SocketRef, notebook: &str, kernel: &str) {
    let data = json!({ "notebookId": notebook, "kernelId": kernel });
    emit(socket, "kernel:started", &data).await;
}

async fn send_status(socket: &SocketRef, kernel: Option<&str>, status: Status) {
    let status = match status {
        Status::Starting => "starting",
        Status::Idle => "idle",
        Status::Busy => "busy",
        Status::Dead => "dead",
    };
    let data = json!({ "kernelId": kernel, "status": status });
    emit(socket, "kernel:status", &data).await;
}

async fn send_output(socket: &SocketRef, kernel: &str, cell: &str, kind: Kind, content: &str) {
    let kind = match kind {
        Kind::Stdout => "stdout",
        Kind::Stderr => "stderr",
        Kind::Error => "error",
        Kind::Image => "image",
    };
    let data = json!({ "kernelId": kernel, "cellId": cell, "type": kind, "content": content });
    emit(socket, "kernel:output", &data).await;
}

async fn send_cell_done(socket: &SocketRef, kernel: &str, cell: &str) {
    let data = json!({ "kernelId": kernel, "cellId": cell });
    emit(socket, "kernel:cell_complete", &data).await;
}

/// End a cell that did not get to run.
async fn end_cell(socket: &SocketRef, kernel: &str, cell: &str, message: &str) {
    send_output(socket, kernel, cell, Kind::Error, message).await;
    send_cell_done(socket, kernel, cell).await;
}

/// Say that something is done, for events that carry nothing else.
async fn send_done(socket: &SocketRef, event: &str, kernel: &str) {
    emit(socket, event, &json!({ "kernelId": kernel })).await;
}

/// Show a message above the notebook.
async fn fail(socket: &SocketRef, notebook: &str, message: &str) {
    let data = json!({ "notebookId": notebook, "error": message });
    emit(socket, "kernel:error", &data).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_only_text_of_the_same_kind_and_cell() {
        let output = |cell: &str, kind, content: &str| Event::Output {
            cell: cell.into(),
            kind,
            content: content.into(),
        };
        let mut first = output("a", Kind::Stdout, "1");
        assert_eq!(first.join(output("a", Kind::Stdout, "2")), None);
        assert_eq!(first, output("a", Kind::Stdout, "12"));
        for other in [
            output("a", Kind::Stderr, "3"),
            output("b", Kind::Stdout, "3"),
        ] {
            assert!(first.join(other).is_some());
        }
        assert!(first.join(Event::Interrupted).is_some());
        let mut image = output("a", Kind::Image, "x");
        assert!(image.join(output("a", Kind::Image, "y")).is_some());
    }
}
