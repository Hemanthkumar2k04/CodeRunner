//! Whether programs can reach the internet. `Server::switch_internet` does the work.
//!
//! As long as there are no logins, whoever is in charge of the machine decides, with the
//! command `coderunner-server internet on`. It talks to the running server through a
//! socket file, which no browser and no program of a student can reach.

use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::timeout,
};

use crate::server::Server;

/// Shown when a program most likely failed because it is offline.
pub const OFFLINE_NOTE: &str =
    "Programs cannot reach the internet right now. It is switched off on this server.";

/// What programs print when they cannot reach a host. Nothing on `localhost` causes it.
const SIGNS: [&str; 7] = [
    "Temporary failure in name resolution", // Python
    "Network is unreachable",
    "Network unreachable",                // Java and C
    "java.net.UnknownHostException",      // Java
    "EAI_AGAIN",                          // JavaScript
    "ENETUNREACH",                        // JavaScript
    "No matching distribution found for", // pip
];

/// Looks for signs in output that arrives in pieces.
#[derive(Default)]
pub struct Signs {
    pub found: bool,
    /// The end of the last piece, in case a sign is split.
    end: String,
}

impl Signs {
    pub fn look(&mut self, text: &str) {
        const LONGEST: usize = 40;
        if self.found {
            return;
        }
        self.end.push_str(text);
        self.found = SIGNS.iter().any(|sign| self.end.contains(sign));
        let keep_from = self
            .end
            .ceil_char_boundary(self.end.len().saturating_sub(LONGEST));
        self.end.drain(..keep_from);
    }
}

fn socket_path(port: u16) -> PathBuf {
    std::env::temp_dir().join(format!("coderunner-{port}.sock"))
}

/// Accepts commands for as long as it exists.
pub struct Control {
    listener: UnixListener,
    path: PathBuf,
}

impl Control {
    /// Only once the server has its port. Then a file that is there already must be left
    /// over from one that was killed.
    pub fn new(port: u16) -> Result<Self> {
        let path = socket_path(port);
        let create = || {
            let _ = fs::remove_file(&path);
            let listener = UnixListener::bind(&path)?;
            // For the user who runs the server, and root.
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            std::io::Result::Ok(listener)
        };
        let listener = create().with_context(|| format!("cannot create {}", path.display()))?;
        Ok(Self { listener, path })
    }

    /// Never returns.
    pub async fn listen(&self, server: &Arc<Server>) {
        loop {
            let Ok((stream, _)) = self.listener.accept().await else {
                tokio::time::sleep(Duration::from_secs(1)).await; // too many open files
                continue;
            };
            let server = server.clone();
            tokio::spawn(async move {
                if let Err(error) = answer(stream, &server).await {
                    tracing::warn!("a command failed: {error:#}");
                }
            });
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

const FAILED: &str = "failed: ";

async fn answer(mut stream: UnixStream, server: &Server) -> Result<()> {
    let mut command = String::new();
    let mut limited = (&mut stream).take(16);
    let read = limited.read_to_string(&mut command);
    timeout(Duration::from_secs(5), read)
        .await
        .context("no command came")??;
    let result = match command.as_str() {
        "on" => server.switch_internet(true).await,
        "off" => server.switch_internet(false).await,
        "" => Ok(()),
        _ => Err(anyhow::anyhow!("unknown command")),
    };
    let answer = match result {
        Ok(()) if *server.internet.borrow() => "Programs can reach the internet.".to_owned(),
        Ok(()) => "Programs cannot reach the internet.".to_owned(),
        Err(error) => format!("{FAILED}{error:#}"),
    };
    Ok(stream.write_all(answer.as_bytes()).await?)
}

/// Send a command to the server that runs on this machine, and print the answer.
pub async fn command(port: u16, command: &str) -> Result<()> {
    let path = socket_path(port);
    let mut stream = UnixStream::connect(&path).await.with_context(|| {
        format!(
            "cannot reach a server on port {port} through {}; is it running, and does it \
             belong to this user?",
            path.display()
        )
    })?;
    stream.write_all(command.as_bytes()).await?;
    stream.shutdown().await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    if let Some(error) = answer.strip_prefix(FAILED) {
        bail!("{error}");
    }
    println!("{answer}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(pieces: &[&str]) -> bool {
        let mut signs = Signs::default();
        pieces.iter().for_each(|piece| signs.look(piece));
        signs.found
    }

    #[test]
    fn finds_signs_wherever_the_output_is_split() {
        for sign in SIGNS {
            let text = format!("Fehler — é {sign} 日本");
            for (split, _) in text.char_indices() {
                assert!(
                    found(&[&text[..split], &text[split..]]),
                    "{sign} at {split}"
                );
            }
        }
        assert!(!found(&["Temporary failure", "\n", "in name resolution"]));
        assert!(!found(&[
            "ConnectionRefusedError: [Errno 111] Connection refused"
        ]));
    }
}
