//! One user's connection: its network, its containers and its runs.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use anyhow::Result;
use serde::Deserialize;
use tokio::sync::{OnceCell, mpsc};
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

use crate::{
    config::Config,
    docker::Docker,
    files::{self, SourceFile},
    runner::{self, Chunk, End},
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRequest {
    /// Chosen by the client for each run. Not to be confused with the session here.
    #[serde(rename = "sessionId")]
    pub run_id: String,
    pub language: String,
    pub files: Vec<SourceFile>,
}

/// What to tell the user once a run is over and its program is gone.
#[derive(Debug)]
pub struct Outcome {
    pub code: i64,
    pub message: Option<String>,
    pub time: Duration,
}

pub struct Session {
    id: String,
    docker: Docker,
    config: Arc<Config>,
    /// Created with the first container, so that merely opening the page costs nothing.
    network: OnceCell<String>,
    /// A clean container, kept for the next run.
    idle: Mutex<Option<String>>,
    runs: Mutex<Vec<ActiveRun>>,
    closing: CancellationToken,
    unfinished: TaskTracker,
}

struct ActiveRun {
    id: String,
    stop: CancellationToken,
    input: mpsc::Sender<String>,
}

/// A run that `input` and `stop` can already reach, though it has not started yet.
pub struct RegisteredRun {
    request: RunRequest,
    stop: CancellationToken,
    input: mpsc::Receiver<String>,
    /// Makes `close` wait until the run has cleaned up.
    _unfinished: TaskTrackerToken,
}

impl RegisteredRun {
    pub fn id(&self) -> &str {
        &self.request.run_id
    }
}

/// Lock a mutex, even if a thread panicked while holding it. That is safe here, as
/// every critical section makes a single change.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Session {
    pub fn new(id: String, docker: Docker, config: Arc<Config>) -> Self {
        Self {
            id,
            docker,
            config,
            network: OnceCell::new(),
            idle: Mutex::new(None),
            runs: Mutex::new(Vec::new()),
            closing: CancellationToken::new(),
            unfinished: TaskTracker::new(),
        }
    }

    /// Announce a run. `None` if the session is closing.
    pub fn register(&self, request: RunRequest) -> Option<RegisteredRun> {
        let (sender, input) = mpsc::channel(1024);
        let mut runs = lock(&self.runs);
        if self.closing.is_cancelled() {
            return None;
        }
        let stop = self.closing.child_token();
        runs.push(ActiveRun {
            id: request.run_id.clone(),
            stop: stop.clone(),
            input: sender,
        });
        Some(RegisteredRun {
            request,
            stop,
            input,
            _unfinished: self.unfinished.token(),
        })
    }

    /// Carry out a run. When this returns, the program and anything it started are gone.
    pub async fn run(&self, run: RegisteredRun, output: mpsc::Sender<Chunk>) -> Outcome {
        let started = Instant::now();
        let RegisteredRun {
            request,
            stop,
            input,
            _unfinished,
        } = run;

        let result = match command(&request) {
            Err(message) => Err(message),
            Ok(command) => {
                let run = self.run_in_container(&request, &command, &stop, input, output);
                Ok(run.await)
            }
        };
        lock(&self.runs).retain(|active| active.id != request.run_id);

        let failed = |message| (1, Some(message), started.elapsed());
        let (code, message, time) = match result {
            Err(message) => failed(message),
            Ok(Err(error)) => {
                tracing::error!("run failed: {error:#}");
                failed(format!("System Error: {error:#}"))
            }
            Ok(Ok((end, time))) => {
                let (code, message) = self.describe(end);
                (code, message, time)
            }
        };
        Outcome {
            code,
            message,
            time,
        }
    }

    async fn run_in_container(
        &self,
        request: &RunRequest,
        command: &[&str],
        stop: &CancellationToken,
        input: mpsc::Receiver<String>,
        output: mpsc::Sender<Chunk>,
    ) -> Result<(End, Duration)> {
        let started = Instant::now();
        let container = self.acquire().await?;
        let result = async {
            self.docker.upload(&container, &request.files).await?;
            runner::run(
                &self.docker,
                &container,
                command,
                self.config.limits,
                stop,
                input,
                output,
            )
            .await
        };
        let result = result.await;
        let time = started.elapsed();
        self.release(container).await;
        Ok((result?, time))
    }

    fn describe(&self, end: End) -> (i64, Option<String>) {
        let limits = self.config.limits;
        match end {
            End::Exited(137) => (
                137,
                Some(
                    "The program was killed, most likely because it used too much memory."
                        .to_owned(),
                ),
            ),
            End::Exited(code) => (code, None),
            End::Stopped => (-1, None),
            End::TimedOut => (
                -1,
                Some(format!(
                    "Stopped: the program ran for more than {} seconds.",
                    limits.time.as_secs()
                )),
            ),
            End::TooMuchOutput => (
                -1,
                Some(format!(
                    "Stopped: the program printed more than {} bytes.",
                    limits.output
                )),
            ),
        }
    }

    /// Take the idle container, or create one. Runs at the same time never share a
    /// container, because ending one of them would end the others too.
    async fn acquire(&self) -> Result<String> {
        let idle = lock(&self.idle).take();
        if let Some(container) = idle {
            return Ok(container);
        }
        let network = self
            .network
            .get_or_try_init(|| self.docker.create_network(&self.id))
            .await?;
        self.docker.create_container(network, &self.config).await
    }

    /// End whatever still runs in a container, and keep the container if that worked.
    async fn release(&self, container: String) {
        if !self.closing.is_cancelled() {
            match self.docker.reset(&container).await {
                Ok(()) => {
                    let surplus = lock(&self.idle).replace(container);
                    if let Some(surplus) = surplus {
                        self.docker.remove_container(&surplus).await;
                    }
                    return;
                }
                Err(error) => tracing::warn!("replacing container {container}: {error:#}"),
            }
        }
        self.docker.remove_container(&container).await;
    }

    /// Send text to the program that was started last, as the client does not say which.
    pub fn input(&self, text: String) {
        if let Some(run) = lock(&self.runs).last() {
            let _ = run.input.try_send(text);
        }
    }

    pub fn stop(&self, run_id: &str) {
        for run in lock(&self.runs).iter().filter(|run| run.id == run_id) {
            run.stop.cancel();
        }
    }

    /// End all runs and remove everything the session created.
    pub async fn close(&self) {
        {
            // Under the lock, so that `register` either sees this or is waited for.
            let _runs = lock(&self.runs);
            self.closing.cancel();
            self.unfinished.close();
        }
        self.unfinished.wait().await;

        let idle = lock(&self.idle).take();
        if let Some(container) = idle {
            self.docker.remove_container(&container).await;
        }
        if let Some(network) = self.network.get() {
            self.docker.remove_network(network).await;
        }
    }
}

/// The command for a request, or the reason why it cannot run.
fn command(request: &RunRequest) -> Result<Vec<&str>, String> {
    files::validate(&request.files).map_err(|error| format!("Validation Error: {error}"))?;
    if request.language != "python" {
        return Err(format!(
            "Error: the Rust server cannot run '{}' yet, only python.",
            request.language
        ));
    }
    let entry = request.files.iter().find(|file| file.to_be_exec);
    let entry = entry.ok_or("Error: No entry file marked for execution.")?;
    Ok(vec!["python", "-u", &entry.path])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(language: &str, path: &str, to_be_exec: bool) -> RunRequest {
        let file = SourceFile {
            path: path.into(),
            content: String::new(),
            to_be_exec,
        };
        RunRequest {
            run_id: "1".into(),
            language: language.into(),
            files: vec![file],
        }
    }

    #[test]
    fn runs_the_marked_file() {
        assert_eq!(
            command(&request("python", "src/main.py", true)).unwrap(),
            ["python", "-u", "src/main.py"]
        );
    }

    #[test]
    fn explains_why_a_request_cannot_run() {
        let cases = [
            (request("python", "main.py", false), "No entry file"),
            (request("python", "../main.py", true), "Validation Error"),
            (request("cobol", "main.cob", true), "'cobol'"),
        ];
        for (request, reason) in cases {
            let error = command(&request).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }
}
