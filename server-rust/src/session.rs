//! One user's connection: its network, its containers and its runs.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use anyhow::Result;
use tokio::{
    sync::{OnceCell, mpsc},
    time::timeout,
};
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

use crate::{
    config::Limits,
    language::{Job, Language},
    queue::{Place, Slot},
    rate::RateLimit,
    runner::{self, Chunk, End, Source},
    server::Server,
};

/// How many programs one user can run at the same time.
const MAX_RUNS: usize = 5;

/// A script cannot type or press Stop, so its programs may not take as long.
const SCRIPT_TIME_LIMIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visitor {
    /// Someone in the browser, who may type input and run more programs later.
    Browser,
    /// A single request over HTTP.
    Script,
}

/// What to tell the user once a run is over and its program is gone.
#[derive(Debug)]
pub struct Outcome {
    pub code: i64,
    pub message: Option<String>,
    pub time: Duration,
}

/// Why a run did not get its turn. The text is for the user.
#[derive(Debug)]
pub struct Busy(&'static str);

impl fmt::Display for Busy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

pub struct Session {
    id: String,
    visitor: Visitor,
    server: Arc<Server>,
    limits: Limits,
    rate: RateLimit<()>,
    /// Created with the first container, so that merely opening the page costs nothing.
    network: OnceCell<String>,
    /// One clean container per language, kept for the next run.
    idle: Mutex<HashMap<Language, Container>>,
    runs: Mutex<Vec<ActiveRun>>,
    closing: CancellationToken,
    unfinished: TaskTracker,
}

struct Container {
    id: String,
    created: Instant,
    last_used: Instant,
}

struct ActiveRun {
    id: String,
    stop: CancellationToken,
    /// `None` if nobody can type.
    input: Option<mpsc::Sender<String>>,
}

/// A run that `input` and `stop` can already reach, though it has not started yet.
pub struct RegisteredRun {
    id: String,
    job: Job,
    stop: CancellationToken,
    input: mpsc::Receiver<String>,
    /// Makes `close` wait until the run has cleaned up.
    _unfinished: TaskTrackerToken,
}

impl RegisteredRun {
    pub fn stop_handle(&self) -> CancellationToken {
        self.stop.clone()
    }
}

/// Lock a mutex, even if a thread panicked while holding it. That is safe here, as
/// every critical section makes a single change.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// For example `5 minutes` or `90 seconds`.
fn in_words(time: Duration) -> String {
    let (amount, unit) = match time.as_secs() {
        seconds if seconds >= 60 && seconds.is_multiple_of(60) => (seconds / 60, "minute"),
        seconds => (seconds, "second"),
    };
    format!("{amount} {unit}{}", if amount == 1 { "" } else { "s" })
}

impl Session {
    pub fn new(id: String, visitor: Visitor, server: Arc<Server>) -> Self {
        let mut limits = server.config.limits;
        if visitor == Visitor::Script {
            limits.time = limits.time.min(SCRIPT_TIME_LIMIT);
        }
        Self {
            id,
            visitor,
            limits,
            rate: RateLimit::new(server.config.browser_rate, Duration::from_secs(10)),
            server,
            network: OnceCell::new(),
            idle: Mutex::default(),
            runs: Mutex::default(),
            closing: CancellationToken::new(),
            unfinished: TaskTracker::new(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Whether the user may start another program now, as far as their pace goes.
    pub fn may_run(&self) -> bool {
        self.rate.allows(())
    }

    /// Announce a run. `id` is what `stop` will refer to.
    pub fn register(&self, id: String, job: Job) -> Result<RegisteredRun, Busy> {
        let mut runs = lock(&self.runs);
        if self.closing.is_cancelled() {
            return Err(Busy("The connection is closing."));
        }
        if runs.len() >= MAX_RUNS {
            return Err(Busy(
                "Too many of your programs are running. Stop one first.",
            ));
        }
        let (sender, input) = mpsc::channel(1024);
        let stop = self.closing.child_token();
        runs.push(ActiveRun {
            id: id.clone(),
            stop: stop.clone(),
            input: (self.visitor == Visitor::Browser).then_some(sender),
        });
        Ok(RegisteredRun {
            id,
            job,
            stop,
            input,
            _unfinished: self.unfinished.token(),
        })
    }

    /// Carry out a run once it is its turn. When this returns, the program and anything
    /// it started are gone.
    pub async fn run(
        &self,
        run: RegisteredRun,
        output: mpsc::Sender<Chunk>,
    ) -> Result<Outcome, Busy> {
        let RegisteredRun {
            id,
            job,
            stop,
            input,
            _unfinished,
        } = run;
        let turn = tokio::select! {
            () = stop.cancelled() => None,
            slot = self.wait_for_turn(&output) => Some(slot),
        };
        let started = Instant::now();
        let result = match turn {
            None => Ok(Ok((End::Stopped, Duration::ZERO))),
            Some(Err(busy)) => Err(busy),
            Some(Ok(_slot)) => Ok(self.run_in_container(&job, &stop, input, output).await),
        };
        lock(&self.runs).retain(|active| active.id != id);

        Ok(match result? {
            Ok((end, time)) => {
                let (code, message) = self.describe(end);
                Outcome {
                    code,
                    message,
                    time,
                }
            }
            Err(error) => {
                tracing::error!("run failed: {error:#}");
                Outcome {
                    code: 1,
                    message: Some(format!("System Error: {error:#}")),
                    time: started.elapsed(),
                }
            }
        })
    }

    async fn wait_for_turn(&self, output: &mpsc::Sender<Chunk>) -> Result<Slot, Busy> {
        let busy = Busy("The server is busy. Please try again in a moment.");
        match self.server.queue.enter(self.visitor == Visitor::Browser) {
            Some(Place::Ready(slot)) => Ok(slot),
            Some(Place::InLine(turn)) => {
                let note = Chunk {
                    source: Source::System,
                    text: "[Waiting for other programs to finish...]\n".to_owned(),
                };
                let _ = output.send(note).await;
                let turn = timeout(self.server.config.max_wait, turn).await;
                turn.ok().and_then(Result::ok).ok_or(busy)
            }
            None => Err(busy),
        }
    }

    async fn run_in_container(
        &self,
        job: &Job,
        stop: &CancellationToken,
        input: mpsc::Receiver<String>,
        output: mpsc::Sender<Chunk>,
    ) -> Result<(End, Duration)> {
        let docker = &self.server.docker;
        let started = Instant::now();
        let container = self.acquire(job.language).await?;
        let result = async {
            docker.upload(&container.id, &job.files).await?;
            let (command, limits) = (&job.command, self.limits);
            runner::run(docker, &container.id, command, limits, stop, input, output).await
        };
        let result = result.await;
        let time = started.elapsed();
        self.release(job.language, container).await;
        Ok((result?, time))
    }

    /// The exit code and an explanation for the user.
    fn describe(&self, end: End) -> (i64, Option<String>) {
        let stopped = |why: String| (-1, Some(format!("Stopped: the program {why}.")));
        let Limits { time, idle, output } = self.limits;
        match end {
            End::Exited(137) => {
                let message =
                    "The program was killed, most likely because it used too much memory.";
                (137, Some(message.to_owned()))
            }
            End::Exited(code) => (code, None),
            End::Stopped => (-1, None),
            End::TimedOut => stopped(format!("ran for more than {}", in_words(time))),
            End::Idle => (
                -1,
                Some(format!(
                    "Stopped: nothing was typed or printed for {}.",
                    in_words(idle)
                )),
            ),
            End::TooMuchOutput => stopped(format!("printed more than {output} bytes")),
        }
    }

    /// Take the idle container, or create one. Runs at the same time never share a
    /// container, because ending one of them would end the others too.
    async fn acquire(&self, language: Language) -> Result<Container> {
        let idle = lock(&self.idle).remove(&language);
        if let Some(container) = idle {
            return Ok(container);
        }
        let docker = &self.server.docker;
        let network = self
            .network
            .get_or_try_init(|| docker.create_network(&self.id))
            .await?;
        let id = docker.create_container(network, language).await?;
        let now = Instant::now();
        Ok(Container {
            id,
            created: now,
            last_used: now,
        })
    }

    /// End whatever still runs in a container, and keep the container if that worked.
    async fn release(&self, language: Language, mut container: Container) {
        let docker = &self.server.docker;
        if self.visitor == Visitor::Browser && !self.closing.is_cancelled() {
            match docker.reset(&container.id).await {
                Ok(()) => {
                    container.last_used = Instant::now();
                    if let Some(surplus) = self.keep(language, container) {
                        docker.remove_container(&surplus.id).await;
                    }
                    return;
                }
                Err(error) => {
                    tracing::warn!("replacing a {} container: {error:#}", language.name())
                }
            }
        }
        docker.remove_container(&container.id).await;
    }

    /// Keep a container for the next run. Of two, returns the newer one, since the
    /// older one may hold database tables that the user has been working with.
    fn keep(&self, language: Language, container: Container) -> Option<Container> {
        let mut idle = lock(&self.idle);
        match idle.get_mut(&language) {
            Some(kept) if kept.created <= container.created => Some(container),
            Some(kept) => Some(std::mem::replace(kept, container)),
            None => idle.insert(language, container),
        }
    }

    /// Remove containers that have not been used for a while.
    pub async fn remove_unused(&self) {
        let (unused, _unfinished) = {
            let _runs = lock(&self.runs);
            if self.closing.is_cancelled() {
                return;
            }
            let ttl = self.server.config.container_ttl;
            let mut idle = lock(&self.idle);
            let unused = idle.extract_if(|_, container| container.last_used.elapsed() >= ttl);
            (unused.collect::<Vec<_>>(), self.unfinished.token())
        };
        for (_, container) in unused {
            self.server.docker.remove_container(&container.id).await;
        }
    }

    /// Send text to the program that was started last, as the client does not say which.
    pub fn input(&self, text: String) {
        if let Some(input) = lock(&self.runs).last().and_then(|run| run.input.as_ref()) {
            let _ = input.try_send(text);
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
            // Under the lock, so that others either see this or are waited for.
            let _runs = lock(&self.runs);
            self.closing.cancel();
            self.unfinished.close();
        }
        self.unfinished.wait().await;

        let idle = std::mem::take(&mut *lock(&self.idle));
        for container in idle.into_values() {
            self.server.docker.remove_container(&container.id).await;
        }
        if let Some(network) = self.network.get() {
            self.server.docker.remove_network(network).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_times_in_words() {
        let words = [1, 30, 60, 90, 300].map(|seconds| in_words(Duration::from_secs(seconds)));
        assert_eq!(
            words,
            [
                "1 second",
                "30 seconds",
                "1 minute",
                "90 seconds",
                "5 minutes"
            ]
        );
    }
}
