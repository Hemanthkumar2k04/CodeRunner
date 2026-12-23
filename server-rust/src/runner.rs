//! Runs one program in a container and reports what it prints.
//!
//! This is the only place that runs user code. It knows nothing about browsers, so
//! anything that has a container, some input and a limit can use it.

use anyhow::Result;
use bollard::container::LogOutput;
use futures_util::StreamExt;
use tokio::{
    io::AsyncWriteExt,
    sync::{Notify, mpsc},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    config::Limits,
    docker::{Docker, Program},
    internet::Signs,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Stdout,
    Stderr,
    /// Not the program, but a note from the server.
    System,
}

/// A piece of output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub source: Source,
    pub text: String,
}

/// How a run came to an end. In every case but `Exited` the program may still be
/// alive, and it is up to the caller to reset or remove the container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Exited(i64),
    Stopped,
    TimedOut,
    /// Nothing was typed or printed for too long.
    Idle,
    TooMuchOutput,
}

/// Also returns whether the program seems to have missed the internet.
pub async fn run(
    docker: &Docker,
    container: &str,
    command: &[String],
    limits: Limits,
    stop: &CancellationToken,
    mut input: mpsc::Receiver<String>,
    output: mpsc::Sender<Chunk>,
) -> Result<(End, bool)> {
    if stop.is_cancelled() {
        return Ok((End::Stopped, false));
    }
    let command: Vec<_> = command.iter().map(String::as_str).collect();
    let mut program = docker.start(container, &command).await?;
    let mut signs = Signs::default();

    let end = {
        let Program {
            output: program_output,
            input: program_input,
            ..
        } = &mut program;

        let activity = Notify::new();
        let idle = async { while timeout(limits.idle, activity.notified()).await.is_ok() {} };

        // `None` once the program has closed its output, which it does by exiting.
        let forward_output = async {
            let (mut stdout, mut stderr) = (Decoder::default(), Decoder::default());
            let mut total = 0;
            while let Some(log) = program_output.next().await {
                let (source, decoder, bytes) = match log? {
                    LogOutput::StdErr { message } => (Source::Stderr, &mut stderr, message),
                    log => (Source::Stdout, &mut stdout, log.into_bytes()),
                };
                activity.notify_one();
                total += bytes.len();
                let text = decoder.decode(&bytes);
                signs.look(&text);
                // Waits while the reader is behind, which in turn slows the program down.
                let _ = output.send(Chunk { source, text }).await;
                if total > limits.output {
                    return Ok(Some(End::TooMuchOutput));
                }
            }
            anyhow::Ok(None)
        };
        let forward_input = async {
            while let Some(text) = input.recv().await {
                activity.notify_one();
                let written = async {
                    program_input.write_all(text.as_bytes()).await?;
                    program_input.flush().await
                };
                if written.await.is_err() {
                    break; // the program no longer reads its input
                }
            }
            let _ = program_input.shutdown().await; // tells the program that this was all
            std::future::pending::<()>().await
        };

        tokio::select! {
            end = forward_output => end?,
            () = forward_input => unreachable!("forward_input never finishes"),
            () = stop.cancelled() => Some(End::Stopped),
            () = sleep(limits.time) => Some(End::TimedOut),
            () = idle => Some(End::Idle),
        }
    };

    let end = match end {
        Some(end) => end,
        None => End::Exited(docker.exit_code(&program.exec_id).await?),
    };
    Ok((end, signs.found))
}

/// Turns bytes into text, holding back a character that is split over two pieces.
#[derive(Default)]
pub struct Decoder {
    pending: Vec<u8>,
}

impl Decoder {
    pub fn decode(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut text = String::with_capacity(self.pending.len());
        let mut incomplete = Vec::new();

        let mut chunks = self.pending.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            text.push_str(chunk.valid());
            let invalid = chunk.invalid();
            if invalid.is_empty() {
                continue;
            }
            let at_end = chunks.peek().is_none();
            let could_continue =
                std::str::from_utf8(invalid).is_err_and(|e| e.error_len().is_none());
            if at_end && could_continue {
                incomplete = invalid.to_vec();
            } else {
                text.push(char::REPLACEMENT_CHARACTER);
            }
        }
        self.pending = incomplete;
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_characters_split_at_any_point() {
        let text = "naïve — 日本語 🦀 end";
        for size in 1..=text.len() {
            let mut decoder = Decoder::default();
            let decoded: String = text
                .as_bytes()
                .chunks(size)
                .map(|part| decoder.decode(part))
                .collect();
            assert_eq!(decoded, text, "in pieces of {size}");
        }
    }

    #[test]
    fn replaces_bytes_that_are_not_text() {
        let mut decoder = Decoder::default();
        assert_eq!(decoder.decode(b"a\xffb\xe2\x82c"), "a\u{fffd}b\u{fffd}c");
        // The start of a character that never continues must not swallow what follows.
        assert_eq!(decoder.decode(b"\xe2\x82"), "");
        assert_eq!(decoder.decode(b"ok"), "\u{fffd}ok");
    }
}
